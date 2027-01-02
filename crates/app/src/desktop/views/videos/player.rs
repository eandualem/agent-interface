//! An opened video, in the place of the list or of the Document that names
//! it: its file is looked for in Agent Interface Core, then a page plays it
//! ([`page`]).
//!
//! At most one plays in the whole app, and it is claimed before anything is
//! asked for. Each opening has a channel of its own, on which the thread that
//! reads the file and the page tell what happened. It goes with the player,
//! so nothing told late reaches the one after it.

use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, mpsc},
    time::Duration,
};

use agent_interface_roster::{
    StreamCancel, media,
    videos::{Error, Record, Source},
};
use futures::{
    StreamExt as _,
    channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded},
};
use gpui::{Context, SharedString, Task, WeakEntity, Window, prelude::*};

use super::{Placing, Videos, apart, listing, selection};

mod page;
pub(super) use page::lacks;

/// Who has the one player of the app.
#[derive(Default)]
struct Playing(Option<WeakEntity<Videos>>);

impl gpui::Global for Playing {}

/// The page was pressed, so it has the keyboard and its pane is to be the
/// selected one.
pub(in crate::desktop::views) struct Pressed;

impl gpui::EventEmitter<Pressed> for Videos {}

/// The video opened in the list's place.
pub(super) struct Open {
    /// None while it is sought, and when it was not found.
    record: Option<Arc<Record>>,
    /// The version that was open before, whose title stands in the bar meanwhile.
    before: Option<Arc<Record>>,
    /// Whether the list opened it, not a Document.
    listed: bool,
    state: State,
}

enum State {
    /// Its record is read, or there and not seen by anybody yet.
    Sought(Sought),
    Plays(Player),
    /// Why it isn't shown.
    Refused(SharedString),
}

struct Sought {
    /// Whether it starts by itself: not when it was put away before.
    starts: Cell<bool>,
    /// The millisecond that it is to stand at, paused.
    at_ms: Option<u64>,
    _reads: Reads,
    _hears: Task<()>,
}

struct Player {
    page: Rc<page::Page>,
    /// Whether the file is there, so that its page can be made.
    found: bool,
    /// Whether it starts by itself once loaded: not when a Document opened it
    /// or it was put away before.
    starts: Cell<bool>,
    /// Whether the page can start the video and move it.
    ready: bool,
    /// The second it stands at, or is to stand at once `ready`.
    at: f64,
    _reads: Reads,
    /// Hears what is [`Told`].
    _hears: Task<()>,
    /// Waits for the page to be back from filling the screen.
    lands: Task<()>,
}

impl Player {
    /// What the page is to do once it is ready.
    fn begins(&self) -> Option<String> {
        if self.starts.get() {
            return Some(page::PLAY.into());
        }
        (self.at > 0.).then(|| page::stand_at(self.at))
    }
}

/// What a player hears.
enum Told {
    /// The file is there.
    Found,
    /// The bytes the page asked for under this number, and their range.
    #[cfg(target_os = "macos")]
    Bytes(u64, std::ops::Range<u64>, Vec<u8>),
    /// The file could not be read.
    Unread(media::Error),
    /// The page is loaded.
    Loaded,
    /// The page said something.
    Said(page::Word),
    /// The page could not be made, or its process ended.
    Gone,
}

/// The thread that reads the file; it stops when this goes.
pub(super) struct Reads(pub(super) StreamCancel);

impl Reads {
    fn start(
        source: Arc<dyn Source>,
        record: Arc<Record>,
        asks: mpsc::Receiver<page::Ask>,
        tell: UnboundedSender<Told>,
    ) -> Self {
        let cancel = StreamCancel::new();
        let (stopped, unstarted) = (cancel.clone(), tell.clone());
        let started = std::thread::Builder::new()
            .name("video-read".into())
            .spawn(move || {
                if let Err(error) = read(&*source, &record, &asks, &stopped, &tell) {
                    let _ = tell.unbounded_send(Told::Unread(error));
                }
            });
        if let Err(error) = started {
            tracing::warn!(%error, "Could not start the reads of a video");
            let _ = unstarted.unbounded_send(Told::Gone);
        }
        Self(cancel)
    }
}

impl Drop for Reads {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Look for the file of `record`, then read what is asked for until nobody
/// can ask any more.
fn read(
    source: &dyn Source,
    record: &Record,
    asks: &mpsc::Receiver<page::Ask>,
    cancel: &StreamCancel,
    tell: &UnboundedSender<Told>,
) -> Result<(), media::Error> {
    let mut blocks = source.file(record, cancel)?;
    let _ = tell.unbounded_send(Told::Found);
    for (asked, answer) in asks {
        let (given, bytes) = blocks.read(asked, cancel)?;
        answer(given, bytes);
    }
    Ok(())
}

fn run(placing: &Placing, script: &str) {
    if let Some(view) = placing.view()
        && let Err(error) = view.evaluate_script(script)
    {
        tracing::warn!(event = "video_script_failed", %error);
    }
}

/// Why the file could not be read, for the person who opened it.
fn unread(error: media::Error) -> &'static str {
    match error {
        media::Error::Missing => "This video is no longer there",
        media::Error::Offline => "The machine that has this video is offline",
        media::Error::Changed => "This video has changed. Open it again",
        media::Error::Revoked => "You no longer have access to this video",
        media::Error::Connection(error) if let Some(away) = error.home_unread() => away,
        _ => "The video could not be read",
    }
}

impl Videos {
    /// Open `record` in the list's place. `listed`, it was chosen there: it
    /// has the keyboard and starts by itself. From a Document it does neither,
    /// since the page's own code may have asked for it: it stands there
    /// paused, and the keyboard stays where it is.
    pub(in crate::desktop::views) fn open(
        &mut self,
        record: Arc<Record>,
        listed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if listed {
            window.focus(&self.focus, cx);
        }
        self.begin(record, listed, listed, window, cx);
    }

    /// Open the version `revision_id` of `video_id`, or without one its
    /// latest, as its card in the list does, once its record is read. It has
    /// the player and the keyboard from now on: by the time of the answer the
    /// person may type or watch something elsewhere.
    pub(in crate::desktop::views) fn seek(
        &mut self,
        video_id: &str,
        revision_id: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        self.end(None, cx);
        self.look_for(video_id, revision_id, true, None, cx);
    }

    /// Show the version `revision_id` of `video_id`, the video that is open: paused at
    /// `at_ms`, or without that from its start, unless it is there already. The
    /// conversation about it stays, and so does the keyboard.
    pub(super) fn show_version(
        &mut self,
        video_id: &str,
        revision_id: u64,
        at_ms: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &self.open else {
            return;
        };
        let listed = open.listed;
        let is_sought = matches!(open.state, State::Sought(_));
        let here = open.record.clone().filter(|_| !is_sought);
        let Some(record) = here.filter(|record| record.id == revision_id) else {
            return self.look_for(video_id, Some(revision_id), listed, at_ms, cx);
        };
        if self.player().is_none() {
            // As after another pane took it.
            self.begin(record, listed, at_ms.is_none(), window, cx);
        }
        if let Some(at_ms) = at_ms {
            self.stand_at(at_ms);
        }
    }

    /// Play `record`, another version of the open video, in its place.
    pub(super) fn change_to(
        &mut self,
        record: Arc<Record>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(listed) = self.open.as_ref().map(|open| open.listed) {
            self.begin(record, listed, true, window, cx);
        }
    }

    /// Read the record of a version, to open it in place of what is open now: `listed`,
    /// the way back is to the list.
    fn look_for(
        &mut self,
        video_id: &str,
        revision_id: Option<u64>,
        listed: bool,
        at_ms: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.placing.borrow_mut().clear();
        Self::claim(cx);
        let cancel = StreamCancel::new();
        let read = apart({
            let (source, cancel) = (self.source.clone(), cancel.clone());
            let video_id = video_id.to_owned();
            move || source.version(&video_id, revision_id, &cancel)
        });
        let hears = cx.spawn(async move |videos, cx| {
            let read = read.await.unwrap_or(Err(Error::Unavailable));
            let _ = videos.update(cx, |videos, cx| videos.sought(read, cx));
        });
        let before = self.open.take();
        self.open = Some(Open {
            record: None,
            before: before.and_then(|open| open.record.or(open.before)),
            listed,
            state: State::Sought(Sought {
                starts: Cell::new(at_ms.is_none()),
                at_ms,
                _reads: Reads(cancel),
                _hears: hears,
            }),
        });
        cx.notify();
    }

    fn sought(&mut self, read: Result<Record, Error>, cx: &mut Context<Self>) {
        let why = match read {
            Ok(record) => {
                if let Some(open) = &mut self.open {
                    open.record = Some(Arc::new(record));
                }
                return cx.notify();
            }
            Err(Error::Missing) => unread(media::Error::Missing),
            Err(Error::HomeAway(error)) => unread(media::Error::Connection(error)),
            // 503 is a joined machine that can't reach the profile's home.
            Err(Error::Unavailable | Error::Refused(503)) => {
                "This video can't be reached right now"
            }
            Err(_) => "The video could not be read",
        };
        self.end(Some(why), cx);
    }

    /// Play what was sought and found, now that it is drawn; in a pane that
    /// is not on screen it waits until that is.
    pub(super) fn play_sought(&mut self, window: &Window, cx: &mut Context<Self>) {
        let found = self
            .open
            .as_ref()
            .is_some_and(|open| matches!(open.state, State::Sought(_)) && open.record.is_some());
        if !found || !self.is_on_screen() {
            return;
        }
        cx.defer_in(window, |videos, window, cx| {
            if let Some(Open {
                record: Some(record),
                listed,
                state: State::Sought(sought),
                ..
            }) = &videos.open
            {
                let (record, listed) = (record.clone(), *listed);
                let (starts, at_ms) = (sought.starts.get(), sought.at_ms);
                videos.begin(record, listed, starts, window, cx);
                if let Some(at_ms) = at_ms {
                    videos.stand_at(at_ms);
                }
            }
        });
    }

    fn begin(
        &mut self,
        record: Arc<Record>,
        listed: bool,
        starts: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.end(None, cx);
        let state = if let Some(lacks) = &self.lacks {
            State::Refused(lacks.clone())
        } else if record.media_type != "video/mp4" {
            // Without the agent that made it there may be nobody to ask.
            let why = match record.agent_name {
                Some(_) => "Only MP4 videos can be played here. Ask for one with H.264 in Chat",
                None => "Only MP4 videos can be played here",
            };
            State::Refused(why.into())
        } else {
            State::Plays(self.play(&record, starts, window, cx))
        };
        self.open = Some(Open {
            record: Some(record.clone()),
            before: None,
            listed,
            state,
        });
        self.follow_open(&record, window, cx);
        self.follow_versions(cx);
        cx.notify();
    }

    /// Take the one player of the app from the pane that has it, whose video
    /// ends. Why one could not be shown stays there.
    fn claim(cx: &mut Context<Self>) {
        let me = cx.entity();
        let before = cx.default_global::<Playing>().0.replace(me.downgrade());
        let before = before.and_then(|before| before.upgrade());
        if let Some(before) = before.filter(|before| *before != me) {
            before.update(cx, |videos, cx| {
                let state = videos.open.as_ref().map(|open| &open.state);
                if !matches!(state, Some(State::Refused(_))) {
                    // Whoever reads or writes about it goes on doing so.
                    let why = videos.is_chatting(cx).then_some(
                        "Another video was opened, so this one stopped. Open it again to play it",
                    );
                    videos.end(why, cx);
                }
            });
        }
    }

    fn play(
        &mut self,
        record: &Arc<Record>,
        starts: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Player {
        Self::claim(cx);
        let (tell, told) = unbounded();
        let (ask, asks) = mpsc::channel();
        Player {
            page: Rc::new(page::Page::new(record.bytes, ask, tell.clone())),
            found: false,
            starts: Cell::new(starts),
            ready: false,
            at: 0.,
            _reads: Reads::start(self.source.clone(), record.clone(), asks, tell),
            _hears: Self::hear(told, window, cx),
            lands: Task::ready(()),
        }
    }

    fn hear(
        mut told: UnboundedReceiver<Told>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn_in(window, async move |videos, cx| {
            while let Some(told) = told.next().await {
                let plays = videos.update_in(cx, |videos, window, cx| {
                    videos.heard(told, window, cx);
                    videos.player().is_some()
                });
                if !plays.unwrap_or(false) {
                    break;
                }
            }
        })
    }

    fn heard(&mut self, told: Told, window: &mut Window, cx: &mut Context<Self>) {
        let Some(player) = self.player_mut() else {
            return;
        };
        match told {
            Told::Found => {
                player.found = true;
                cx.notify();
            }
            #[cfg(target_os = "macos")]
            Told::Bytes(number, range, bytes) => player.page.answer(number, &range, bytes),
            Told::Unread(error) => self.end(Some(unread(error)), cx),
            // On Linux it starts once its length is known, below: told to
            // play before, WebKitGTK keeps the whole file in memory.
            Told::Loaded => {
                if cfg!(target_os = "macos") {
                    self.ready();
                }
            }
            Told::Said(page::Word::Length(seconds)) => {
                if self.fits(seconds) {
                    self.ready();
                } else {
                    self.end(Some("This system can't play a video stored this way"), cx);
                }
            }
            // Nothing drawn shows it, and it comes a few times a second. Before
            // the page is ready it would undo where the video is to stand.
            Told::Said(page::Word::At(seconds)) => {
                if player.ready {
                    player.at = seconds;
                }
            }
            Told::Said(page::Word::Undecoded) => {
                self.end(Some("This system can't decode H.264 video"), cx);
            }
            #[cfg(target_os = "linux")]
            Told::Said(page::Word::Playback(active)) => {
                crate::desktop::views::web_placing::dispatch::playback(
                    &self.placing.borrow().parked(),
                    active,
                );
            }
            Told::Gone => self.end(Some("The player stopped. Open the video again"), cx),
            Told::Said(page::Word::Failed) => self.end(Some("This video can't be played"), cx),
            Told::Said(page::Word::Escape) => self.back(window, cx),
            Told::Said(page::Word::Pressed) => {
                // Said late, when something hides it, it must not count. On
                // Linux the press itself set `focused`, as for a Document.
                let placing = self.placing.borrow();
                #[cfg(target_os = "macos")]
                if placing.shown() {
                    cx.emit(Pressed);
                }
                #[cfg(target_os = "linux")]
                if placing.shown() && placing.focused().get() {
                    cx.emit(Pressed);
                }
            }
            Told::Said(page::Word::Full) => {
                player.lands = Task::ready(());
                self.placing.borrow_mut().lift();
            }
            Told::Said(page::Word::Inline) => player.lands = Self::land(cx),
        }
    }

    /// Start the video, or have it stand paused where it is to.
    fn ready(&mut self) {
        let Some(player) = self.player_mut() else {
            return;
        };
        player.ready = true;
        if let Some(script) = player.begins() {
            run(&self.placing.borrow(), &script);
        }
    }

    /// The version that is open and the millisecond of it that is on screen.
    pub(in crate::desktop::views) fn moment(&self) -> Option<(u64, u64)> {
        let record = self.open.as_ref()?.record.as_ref()?;
        let at_ms = (self.player()?.at * 1_000.).round() as u64;
        Some((record.id, at_ms.min(record.duration_ms)))
    }

    /// Have the open video stand paused at `at_ms`, as soon as it can.
    pub(in crate::desktop::views) fn stand_at(&mut self, at_ms: u64) {
        let record = self.open.as_ref().and_then(|open| open.record.as_ref());
        let Some(end) = record.map(|record| record.duration_ms) else {
            return;
        };
        let Some(player) = self.player_mut() else {
            return;
        };
        player.starts.set(false);
        player.at = at_ms.min(end) as f64 / 1_000.;
        if player.ready {
            let script = page::stand_at(player.at);
            run(&self.placing.borrow(), &script);
        }
    }

    /// Whether the video open here is `seconds` long, but for a rounding.
    /// WebKitGTK takes some files to be shorter than they are: these can't be
    /// moved through, and stop on the way without a word.
    fn fits(&self, seconds: f64) -> bool {
        let record = self.open.as_ref().and_then(|open| open.record.as_ref());
        record.is_some_and(|record| (seconds - record.duration_ms as f64 / 1_000.).abs() <= 1.)
    }

    /// Once the page is back in its place, draw all that stands around it.
    fn land(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |videos, cx| {
            loop {
                let landed = videos.update(cx, |videos, cx| {
                    let landed = videos.placing.borrow_mut().land();
                    if landed {
                        cx.refresh_windows();
                    }
                    landed
                });
                if landed.unwrap_or(true) {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
        })
    }

    /// The version that is open, once its record is there.
    pub(super) fn record(&self) -> Option<&Arc<Record>> {
        self.open.as_ref()?.record.as_ref()
    }

    fn player(&self) -> Option<&Player> {
        match &self.open.as_ref()?.state {
            State::Plays(player) => Some(player),
            State::Sought(_) | State::Refused(_) => None,
        }
    }

    pub(super) fn plays(&self) -> bool {
        self.player().is_some()
    }

    fn player_mut(&mut self) -> Option<&mut Player> {
        match &mut self.open.as_mut()?.state {
            State::Plays(player) => Some(player),
            State::Sought(_) | State::Refused(_) => None,
        }
    }

    /// The title and the author of the video open here, for the pane's bar;
    /// both empty while they are not known. While another version is sought, those of
    /// the one before.
    pub(in crate::desktop::views) fn opened(&self) -> Option<(String, String)> {
        let open = self.open.as_ref()?;
        let record = open.record.as_ref().or(open.before.as_ref());
        Some(
            record
                .map(|record| (record.title.clone(), record.author().to_owned()))
                .unwrap_or_default(),
        )
    }

    /// The pane cannot be seen any more: it is `gone` from the layout, as in
    /// another tab, or its window cannot. What the person put away pauses,
    /// and does not start by itself: a pane that is gone, or one in a
    /// minimised window. One in a window that another covers plays on, to be
    /// listened to, and so does one that fills the screen. Before a video has a
    /// page there is no window to ask, so a covered one does not start either.
    /// The list hears of no change until it is on screen again.
    pub(in crate::desktop::views) fn hidden(&self, gone: bool) {
        self.news.take();
        self.versions.rest();
        if let Some(State::Sought(sought)) = self.open.as_ref().map(|open| &open.state) {
            sought.starts.set(false);
        }
        let Some(player) = self.player() else {
            return;
        };
        let mut placing = self.placing.borrow_mut();
        if placing.view().is_none() {
            player.starts.set(false);
        }
        if placing.away() || !(gone || placing.minimised()) {
            return;
        }
        player.starts.set(false);
        // Told at every draw while it is gone, it is parked at the first.
        if !placing.parked().get() {
            run(&placing, page::PAUSE);
        }
        if gone {
            placing.park();
        }
    }

    /// The one way out of an opened video: its page goes, and with the player
    /// its reads and all that is still told. In its place stands `why`, or
    /// the list again.
    pub(super) fn end(&mut self, why: Option<&'static str>, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        self.placing.borrow_mut().clear();
        match why {
            Some(why) => {
                // The conversation is still about the one before the one sought.
                if matches!(open.state, State::Sought(_)) && open.before.is_some() {
                    open.record = open.before.take();
                }
                open.state = State::Refused(why.into());
            }
            None => {
                self.open = None;
                self.versions.close();
                self.rest_chat(cx);
            }
        }
        cx.notify();
    }

    /// Back to the list, which has the keyboard again, or to the Document,
    /// whose video never took it: the list isn't drawn there to have it.
    pub(in crate::desktop::views) fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let listed = self.open.as_ref().is_some_and(|open| open.listed);
        // Its message box goes: without the keys the window takes no shortcut.
        if listed || self.is_in_chat(window, cx) {
            self.take_keys(window, cx);
        }
        self.end(None, cx);
    }

    /// Have the keyboard here, or in the pane where a Document opened the video.
    pub(super) fn take_keys(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.as_ref().is_some_and(|open| open.listed) {
            window.focus(&self.focus, cx);
        } else {
            window.dispatch_action(Box::new(crate::desktop::GiveKeysBack), cx);
        }
    }

    /// What stands in the list's place while a video is open.
    pub(super) fn draw_open(&self, cx: &Context<Self>) -> Option<gpui::Div> {
        // Left by a frame that drew no page to take it.
        let cover = self.chat_cover();
        cover.set(None);
        let menu = self.versions.menu_cover();
        let inside = match &self.open.as_ref()?.state {
            State::Refused(why) => {
                listing::nothing(selection::text(self, why, cx)).into_any_element()
            }
            State::Plays(player) if player.found => {
                let (page, placing) = (player.page.clone(), self.placing.clone());
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        let mut placing = placing.borrow_mut();
                        placing.set_menu(match (menu.take(), cover.take()) {
                            (Some(menu), Some(cover)) => Some(menu.union(&cover)),
                            (menu, cover) => menu.or(cover),
                        });
                        page.paint(&mut placing, bounds, window, cx)
                    },
                )
                .size_full()
                .into_any_element()
            }
            State::Sought(_) | State::Plays(_) => {
                listing::nothing("Opening video…").into_any_element()
            }
        };
        Some(self.beside_chat(inside, cx).bg(listing::page_ground()))
    }
}

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests;
