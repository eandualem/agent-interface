//! Reviews: the independent reviews the profile's service keeps, newest
//! first, and one of them in full with its findings. This entity owns what
//! was read and reads only while shown: on show, and when the service's
//! stream says a review changed, some change may have been missed, or the
//! stream ended. It never polls.
//!
//! The list is one read from the top, replaced whole: a refresh reads as many
//! rows as are shown, so a change to a row on an older page is never missed,
//! and nothing is merged. One read of the list runs at a time, and whatever
//! asked for another meanwhile gets a single one after it.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

use agent_interface_roster::{
    StreamCancel,
    profiles::{
        Connection, Error,
        reviews::{Change, Detail, Page, Review, StopFailure},
    },
};
use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
};
use gpui::{Context, Task};

use super::{
    Clock,
    selection::{Selectable, Selection},
};

mod render;
#[cfg(test)]
mod tests;

/// How long after its stream ends it is opened again.
const REOPEN: Duration = Duration::from_secs(2);

/// What the stream's worker says.
enum Heard {
    Changed(Change),
    /// The stream was open and ended, so the service may be gone.
    Ended,
}

/// The review shown in place of the list.
struct Open {
    /// As its row had it, shown until its record is read.
    review: Review,
    detail: Option<Detail>,
    /// Why the latest read of it failed.
    error: Option<&'static str>,
}

impl Open {
    fn id(&self) -> &str {
        &self.review.review_id
    }

    /// The newest read of what the list gives too.
    fn review(&self) -> &Review {
        self.detail
            .as_ref()
            .map_or(&self.review, |detail| &detail.review)
    }
}

/// How far stopping a review has come.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Stopping {
    /// Stop was pressed, and waits for a confirm.
    Confirming,
    /// The service was asked.
    Sending,
    /// The service took it, and still reported the review as not ended.
    Asked,
    /// The service refused, in its own words.
    Refused(String),
    /// No reply settled it.
    Unconfirmed,
}

pub(super) struct Reviews {
    connection: Connection,
    /// Whether the pane can be seen.
    visible: Rc<Cell<bool>>,
    /// Whether the pane shows this section.
    shown: bool,
    /// As last read; none before the first read.
    list: Option<Page>,
    /// Why the latest read from the top failed: what is shown may be old.
    list_error: Option<&'static str>,
    /// Why the older page last asked for is not here.
    older_error: Option<&'static str>,
    list_reading: bool,
    /// Asked for since the read under way began.
    list_wanted: bool,
    older_wanted: bool,
    open: Option<Open>,
    /// The latest read of the open review. An earlier one, begun before
    /// another was opened or a stop was answered, is dropped.
    detail_read: u64,
    detail_reading: bool,
    detail_wanted: bool,
    /// By review ID. Read through [`Self::stopping`], as it counts only
    /// while the review has not ended.
    stops: HashMap<String, Stopping>,
    selection: RefCell<Selection>,
    clock: Clock,
    live: StreamCancel,
    _changes: Task<()>,
    /// What the stream's worker has said, so a test knows it was heard.
    #[cfg(test)]
    heard: usize,
}

impl Selectable for Reviews {
    fn selection(&self) -> &RefCell<Selection> {
        &self.selection
    }
}

impl Drop for Reviews {
    fn drop(&mut self) {
        self.live.stop();
    }
}

/// Run `work`, which waits on the service, on a thread of its own. The
/// reply is cancelled when none could be started.
fn on_worker<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> oneshot::Receiver<T> {
    let (done, reply) = oneshot::channel();
    let started = std::thread::Builder::new()
        .name("reviews read".into())
        .spawn(move || {
            let _ = done.send(work());
        });
    if let Err(error) = started {
        tracing::debug!(event = "reviews_read", %error, "A read of the reviews did not start");
    }
    reply
}

/// The newest reviews, at least `rows` of them when there are as many.
fn from_top(connection: &Connection, rows: usize) -> Result<Page, Error> {
    let mut page = connection.reviews(None)?;
    while page.items.len() < rows
        && let Some(before) = page.next_before.take()
    {
        let older = connection.reviews(Some(&before))?;
        page.items.extend(older.items);
        page.next_before = older.next_before;
    }
    Ok(page)
}

/// Why a read failed, for a person.
fn unread(error: Error) -> &'static str {
    match error {
        Error::Invalid => "Agent Interface Core answered with data this version cannot read.",
        Error::Unavailable => "Agent Interface Core could not be reached.",
        _ => "Agent Interface Core could not provide it.",
    }
}

/// Follow the stream on an I/O worker of its own until the token is stopped,
/// opening it again [`REOPEN`] after it ends. An attempt that opens nothing
/// says nothing: the end before it did.
fn follow(connection: Connection) -> (StreamCancel, mpsc::UnboundedReceiver<Heard>) {
    let live = StreamCancel::new();
    let (sender, heard) = mpsc::unbounded();
    let following = live.clone();
    let started = std::thread::Builder::new()
        .name("reviews stream".into())
        .spawn(move || {
            while following.is_live() {
                let mut opened = false;
                let ended = connection.watch_reviews_with_cancel(&following, &mut |change| {
                    opened = true;
                    let _ = sender.unbounded_send(Heard::Changed(change));
                });
                if opened && following.is_live() {
                    let _ = sender.unbounded_send(Heard::Ended);
                }
                if ended == Err(Error::Unsupported) {
                    break;
                }
                if following.is_live() {
                    std::thread::park_timeout(REOPEN);
                }
            }
        });
    if let Err(error) = started {
        tracing::debug!(event = "reviews_stream", %error, "Reviews stream did not start");
    }
    (live, heard)
}

impl Reviews {
    pub fn new(connection: Connection, visible: Rc<Cell<bool>>, cx: &mut Context<Self>) -> Self {
        let (live, mut heard) = follow(connection.clone());
        let changes = cx.spawn(async move |this, cx| {
            while let Some(heard) = heard.next().await {
                if this.update(cx, |view, cx| view.hear(heard, cx)).is_err() {
                    return;
                }
            }
        });
        let mut view = Self {
            connection,
            visible,
            shown: true,
            list: None,
            list_error: None,
            older_error: None,
            list_reading: false,
            list_wanted: false,
            older_wanted: false,
            open: None,
            detail_read: 0,
            detail_reading: false,
            detail_wanted: false,
            stops: HashMap::new(),
            selection: RefCell::default(),
            clock: Clock::default(),
            live,
            _changes: changes,
            #[cfg(test)]
            heard: 0,
        };
        view.read_all(cx);
        view
    }

    /// Whether the pane shows this section, which is read again as it shows.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        self.read_all(cx);
    }

    fn active(&self) -> bool {
        self.shown && self.visible.get()
    }

    /// Hidden, nothing is read: all of it is as it shows again.
    fn hear(&mut self, heard: Heard, cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.heard += 1;
        }
        match heard {
            Heard::Changed(Change::Review(id)) => {
                self.refresh(cx);
                if self.open.as_ref().is_some_and(|open| open.id() == id) {
                    self.read_open(cx);
                }
            }
            Heard::Changed(Change::Read) | Heard::Ended => self.read_all(cx),
        }
    }

    fn read_all(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
        self.read_open(cx);
    }

    /// Read the list again from the top.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.active() {
            self.list_wanted = true;
            self.read_list(cx);
        }
    }

    /// Read the page after the last row.
    fn read_older(&mut self, cx: &mut Context<Self>) {
        self.older_wanted = true;
        self.read_list(cx);
        cx.notify();
    }

    /// Begin what is wanted of the list, unless a read of it is under way.
    fn read_list(&mut self, cx: &mut Context<Self>) {
        if self.list_reading || !self.active() {
            return;
        }
        let connection = self.connection.clone();
        if std::mem::take(&mut self.list_wanted) {
            let rows = self.list.as_ref().map_or(0, |list| list.items.len());
            let reply = on_worker(move || from_top(&connection, rows));
            self.await_list(reply, Self::take_top, cx);
        } else if std::mem::take(&mut self.older_wanted)
            && let Some(before) = self.list.as_ref().and_then(|list| list.next_before.clone())
        {
            let reply = on_worker(move || connection.reviews(Some(&before)));
            self.await_list(reply, Self::take_older, cx);
        }
    }

    fn await_list(
        &mut self,
        reply: oneshot::Receiver<Result<Page, Error>>,
        take: fn(&mut Self, Result<Page, Error>),
        cx: &mut Context<Self>,
    ) {
        self.list_reading = true;
        cx.spawn(async move |this, cx| {
            let read = reply.await.unwrap_or(Err(Error::Unavailable));
            let _ = this.update(cx, |view, cx| {
                view.list_reading = false;
                take(view, read);
                view.read_list(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// A read that failed keeps what was read before, and says so.
    fn take_top(&mut self, read: Result<Page, Error>) {
        match read {
            Ok(page) => {
                self.list = Some(page);
                self.list_error = None;
                self.older_error = None;
            }
            Err(error) => self.list_error = Some(unread(error)),
        }
    }

    fn take_older(&mut self, read: Result<Page, Error>) {
        match (read, &mut self.list) {
            (Ok(page), Some(list)) => {
                list.items.extend(page.items);
                list.next_before = page.next_before;
                self.older_error = None;
            }
            (Ok(_), None) => {}
            (Err(error), _) => self.older_error = Some(unread(error)),
        }
    }

    /// Show `review` in place of the list, and read it in full.
    fn open(&mut self, review: Review, cx: &mut Context<Self>) {
        self.keep_running();
        self.open = Some(Open {
            review,
            detail: None,
            error: None,
        });
        self.selection.borrow_mut().forget();
        self.drop_detail_read();
        self.read_open(cx);
        cx.notify();
    }

    /// Back to the list.
    fn close(&mut self, cx: &mut Context<Self>) {
        self.keep_running();
        self.open = None;
        self.selection.borrow_mut().forget();
        self.drop_detail_read();
        cx.notify();
    }

    /// Let the read under way come back to nothing.
    fn drop_detail_read(&mut self) {
        self.detail_read += 1;
        self.detail_reading = false;
        self.detail_wanted = false;
    }

    /// Read the open review again, after the read of it under way if any.
    fn read_open(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref().filter(|_| self.active()) else {
            return;
        };
        if self.detail_reading {
            self.detail_wanted = true;
            return;
        }
        let (connection, id) = (self.connection.clone(), open.id().to_owned());
        self.detail_read += 1;
        self.detail_reading = true;
        self.detail_wanted = false;
        let read = self.detail_read;
        let reply = on_worker(move || connection.review(&id));
        cx.spawn(async move |this, cx| {
            let detail = reply.await.unwrap_or(Err(Error::Unavailable));
            let _ = this.update(cx, |view, cx| {
                if view.detail_read != read {
                    return;
                }
                view.detail_reading = false;
                if let Some(open) = &mut view.open {
                    match detail {
                        Ok(detail) => {
                            if !detail.review.state.active() {
                                // Opened again from a row read before it
                                // ended, it must not offer the stop again.
                                view.stops.remove(open.id());
                            }
                            open.detail = Some(detail);
                            open.error = None;
                        }
                        Err(error) => open.error = Some(unread(error)),
                    }
                }
                if view.detail_wanted {
                    view.read_open(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// How far stopping the open review has come; nothing once its record
    /// says it ended.
    fn stopping(&self) -> Option<&Stopping> {
        let open = self.open.as_ref()?;
        self.stops
            .get(open.id())
            .filter(|_| open.review().state.active())
    }

    /// Ask for a confirm before the open review is stopped.
    fn ask_stop(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &self.open {
            self.stops
                .insert(open.id().to_owned(), Stopping::Confirming);
            cx.notify();
        }
    }

    /// The open review's ID, while its stop waits for a confirm.
    fn confirming(&self) -> Option<String> {
        let open = self.open.as_ref()?;
        (self.stopping() == Some(&Stopping::Confirming)).then(|| open.id().to_owned())
    }

    /// Leave a stop that waits for its confirm; whether one did.
    fn keep_running(&mut self) -> bool {
        self.confirming()
            .is_some_and(|id| self.stops.remove(&id).is_some())
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.confirming() else {
            return;
        };
        self.stops.insert(id.clone(), Stopping::Sending);
        let (connection, asked) = (self.connection.clone(), id.clone());
        let reply = on_worker(move || connection.stop_review(&asked));
        cx.spawn(async move |this, cx| {
            let stopped = reply.await.unwrap_or(Err(StopFailure::Unconfirmed));
            let _ = this.update(cx, |view, cx| view.stopped(id, stopped, cx));
        })
        .detach();
        cx.notify();
    }

    /// What the service answers is what is shown. It is read again all the
    /// same: the review may have ended since, with its change heard first.
    fn stopped(
        &mut self,
        id: String,
        stopped: Result<Detail, StopFailure>,
        cx: &mut Context<Self>,
    ) {
        let outcome = match &stopped {
            Ok(detail) if detail.review.state.active() => Some(Stopping::Asked),
            Ok(_) => None,
            Err(StopFailure::Refused(message)) => Some(Stopping::Refused(message.clone())),
            Err(StopFailure::Unconfirmed) => Some(Stopping::Unconfirmed),
        };
        match outcome {
            Some(outcome) => self.stops.insert(id.clone(), outcome),
            None => self.stops.remove(&id),
        };
        if let Some(open) = self.open.as_mut().filter(|open| open.id() == id) {
            if let Ok(detail) = stopped {
                open.detail = Some(detail);
                open.error = None;
            }
            self.drop_detail_read();
        }
        self.read_all(cx);
        cx.notify();
    }

    /// Escape leaves a stop unconfirmed, then goes back to the list; ⌘A and
    /// ⌘C select and copy.
    pub fn key(&mut self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        if self.selection.borrow_mut().key(key, cx) {
            return true;
        }
        if key.key != "escape" || key.modifiers.modified() {
            return false;
        }
        if self.keep_running() {
            cx.notify();
            return true;
        }
        if self.open.is_some() {
            self.close(cx);
            return true;
        }
        false
    }
}
