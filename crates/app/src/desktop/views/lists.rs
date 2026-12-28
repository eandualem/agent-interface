//! One connection stream, leased by the lists that are on screen. Events
//! invalidate a read, never the selection or the contents already drawn.

use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use agent_interface_roster::{
    StreamCancel,
    profiles::{Error, ListChange, ResponseAuthors},
    views::{ReportQuery, decisions::Event},
};
use futures::{StreamExt, channel::mpsc};
use gpui::{App, Context, Entity, EventEmitter, Subscription, Task};

use super::{Data, Request, Section, Shown, ViewPane, apart};
use crate::desktop::connections::shared_entity;

/// Whether the current read succeeded, even if no redraw is needed.
pub(super) struct ListRead(pub bool);
impl EventEmitter<ListRead> for super::plans::Plans {}
impl EventEmitter<ListRead> for super::sheets::Sheets {}

struct News {
    connected: bool,
    cancel: StreamCancel,
    _reader: Task<()>,
    #[cfg(test)]
    frames: usize,
    #[cfg(test)]
    attempts: usize,
    #[cfg(test)]
    reopening: bool,
}

impl EventEmitter<Option<ListChange>> for News {}

impl Drop for News {
    fn drop(&mut self) {
        self.cancel.stop();
    }
}

impl News {
    fn new(connection: super::Connection, cx: &mut Context<Self>) -> Self {
        let cancel = StreamCancel::new();
        let live = cancel.clone();
        let reader = cx.spawn(async move |this, cx| {
            let mut delay = 2;
            while live.is_live() {
                #[cfg(test)]
                let _ = this.update(cx, |news, _| {
                    news.attempts += 1;
                    news.reopening = false;
                });
                let (send, mut heard) = mpsc::unbounded();
                let source = connection.clone();
                let token = live.clone();
                let Some(ended) = apart("record lists", move || {
                    source.watch_lists(&token, |change| {
                        let _ = send.unbounded_send(change);
                    })
                }) else {
                    return;
                };
                let mut opened = None;
                while let Some(change) = heard.next().await {
                    if matches!(change, ListChange::Hello) {
                        opened.get_or_insert_with(|| cx.background_executor().now());
                    }
                    if this
                        .update(cx, |news, cx| {
                            #[cfg(test)]
                            {
                                news.frames += 1;
                            }
                            news.connected |= matches!(change, ListChange::Hello);
                            cx.emit(Some(change));
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                if this
                    .update(cx, |news, cx| {
                        if std::mem::take(&mut news.connected) {
                            cx.emit(None);
                        }
                    })
                    .is_err()
                    || matches!(ended.await, Ok(Err(Error::Unsupported)))
                {
                    return;
                }
                // A hello immediately followed by EOF is still a failed
                // connection. Reset only after thirty seconds of service.
                if opened.is_some_and(|at| {
                    cx.background_executor().now().duration_since(at) >= Duration::from_secs(30)
                }) {
                    delay = 2;
                }
                #[cfg(test)]
                let _ = this.update(cx, |news, _| news.reopening = true);
                cx.background_executor()
                    .timer(Duration::from_secs(delay))
                    .await;
                delay = (delay * 2).min(30);
            }
        });
        Self {
            connected: false,
            cancel,
            _reader: reader,
            #[cfg(test)]
            frames: 0,
            #[cfg(test)]
            attempts: 0,
            #[cfg(test)]
            reopening: false,
        }
    }
}

/// A first change reads immediately. Subsequent changes share a single
/// trailing read at a fixed deadline, even under a continuous stream.
#[derive(Default)]
struct Gate {
    next: Option<Instant>,
    pending: Option<Task<()>>,
}

pub(super) struct Watch {
    section: Section,
    news: Entity<News>,
    _subscription: Subscription,
    poll: Option<Task<()>>,
    retry: bool,
    events: Gate,
    links: Gate,
}

impl ViewPane {
    fn list(&self, cx: &App) -> Option<Section> {
        if !self.visible.get() || self.view.kind != super::ViewKind::Reports {
            return None;
        }
        match self.shown {
            Shown::Plans => Some(Section::Plans),
            Shown::Sheets if !self.sheets.as_ref()?.read(cx).is_open() => Some(Section::Sheets),
            Shown::Records if self.feeds_drawn() => match self.request() {
                Request::Reports(ReportQuery::Documents(..), _) => Some(Section::Documents),
                Request::Reports(ReportQuery::Responses(_), _) => Some(Section::Responses),
                Request::Decisions(_) => Some(Section::Waiting),
                _ => None,
            },
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn list_frames(&self, cx: &App) -> usize {
        self.lists.borrow().as_ref().unwrap().news.read(cx).frames
    }

    #[cfg(test)]
    pub(super) fn list_reopening(&self, cx: &App) -> bool {
        self.lists
            .borrow()
            .as_ref()
            .unwrap()
            .news
            .read(cx)
            .reopening
    }

    #[cfg(test)]
    pub(super) fn list_attempts(&self, cx: &App) -> usize {
        self.lists.borrow().as_ref().unwrap().news.read(cx).attempts
    }

    /// Deliver a decoded frame before yielding to the test executor, whose
    /// background jobs run synchronously once polled.
    #[cfg(test)]
    pub(super) fn during_read(&mut self, change: ListChange, cx: &mut Context<Self>) {
        self.list_change(&Some(change), cx);
    }

    /// A read started before subscribing can have missed a change. Section
    /// switches and reads about to start already cover the current stream.
    pub(super) fn follow_list(&mut self, catch_up: bool, cx: &mut Context<Self>) {
        let section = self.list(cx);
        if self.lists.get_mut().as_ref().map(|watch| watch.section) == section {
            return;
        }
        let previous = self.lists.take();
        let (Some(section), Some(connection)) = (section, self.connection.as_ref()) else {
            if let Some(source) = &self.source {
                source.streamed(false);
            }
            return;
        };
        let news = shared_entity(
            connection.connection_key(),
            |cx| News::new(connection.clone(), cx),
            cx,
        );
        let subscription = cx.subscribe(&news, |pane, _, change, cx| pane.list_change(change, cx));
        let joined = catch_up && previous.is_none() && news.read(cx).connected;
        *self.lists.get_mut() = Some(Watch {
            section,
            news,
            _subscription: subscription,
            poll: None,
            retry: false,
            events: Gate::default(),
            links: Gate::default(),
        });
        // Hold the stream across a direct switch between lists.
        drop(previous);
        self.list_timer(cx);
        if joined {
            self.throttle(false, cx);
        }
    }

    pub(super) fn list_result(&mut self, shown: Shown, success: bool, cx: &mut Context<Self>) {
        if self.shown == shown
            && let Some(watch) = self.lists.get_mut()
            && watch.news.read(cx).connected
            && (watch.retry || !success)
        {
            watch.retry = !success;
            self.list_timer(cx);
        }
    }

    fn list_timer(&mut self, cx: &mut Context<Self>) {
        let Some(watch) = self.lists.get_mut() else {
            return;
        };
        let live = watch.news.read(cx).connected;
        let feeds = !matches!(watch.section, Section::Sheets | Section::Plans);
        if let Some(source) = &self.source {
            source.streamed(live && feeds);
        }
        // The feed worker already polls after each reply when disconnected.
        watch.poll = None;
        if !live && feeds {
            return;
        }
        let retry = live && watch.retry;
        let seconds = match (live && !retry, watch.section) {
            (true, _) => 60,
            (false, Section::Plans) => 20,
            (false, _) => 3,
        };
        watch.poll = Some(cx.spawn(async move |pane, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(seconds))
                    .await;
                if pane
                    .update(cx, |pane, cx| pane.read_list(live, cx))
                    .is_err()
                    // The result of a retry sets the next deadline.
                    || retry
                {
                    return;
                }
            }
        }));
    }

    fn list_change(&mut self, change: &Option<ListChange>, cx: &mut Context<Self>) {
        let Some(watch) = self.lists.get_mut() else {
            return;
        };
        let Some(change) = change else {
            return self.list_timer(cx);
        };
        match (watch.section, change) {
            (_, ListChange::Hello | ListChange::Resync) => {
                watch.retry = false;
                self.list_timer(cx);
                self.throttle(false, cx);
            }
            (Section::Plans, ListChange::Plans)
            | (Section::Documents, ListChange::Documents(_))
            | (Section::Responses, ListChange::Responses)
            | (Section::Waiting, ListChange::Decisions(_))
            | (Section::Sheets, ListChange::Sheets) => self.throttle(false, cx),
            (Section::Plans, _)
                if self.plans.as_ref().is_some_and(|plans| {
                    plans.update(cx, |plans, _| plans.changed_links(change))
                }) =>
            {
                self.throttle(true, cx)
            }
            _ => {}
        }
    }

    fn throttle(&mut self, linked: bool, cx: &mut Context<Self>) {
        let Some(watch) = self.lists.get_mut() else {
            return;
        };
        let gate = if linked {
            &mut watch.links
        } else {
            &mut watch.events
        };
        let now = cx.background_executor().now();
        if let Some(next) = gate.next.filter(|next| *next > now) {
            gate.pending.get_or_insert_with(|| {
                cx.spawn(async move |pane, cx| {
                    let wait = next.saturating_duration_since(cx.background_executor().now());
                    cx.background_executor().timer(wait).await;
                    let _ = pane.update(cx, |pane, cx| pane.throttle(linked, cx));
                })
            });
            return;
        }
        // An intervening full read may already have refreshed the link.
        if gate.pending.take().is_some()
            && linked
            && let Some(plans) = &self.plans
            && plans.read(cx).link_change.is_none()
        {
            return;
        }
        gate.next = Some(
            now + Duration::from_secs(if linked {
                20
            } else if watch.section == Section::Plans {
                5
            } else {
                3
            }),
        );
        self.read_list(true, cx);
    }

    fn read_list(&mut self, whole: bool, cx: &mut Context<Self>) {
        match self.list(cx) {
            Some(Section::Plans) => {
                if let Some(plans) = &self.plans {
                    plans.update(cx, |plans, cx| plans.reread(whole, cx));
                }
            }
            Some(Section::Sheets) => {
                if let Some(sheets) = &self.sheets {
                    sheets.update(cx, |sheets, cx| sheets.reread(whole, cx));
                }
            }
            Some(_) => {
                if let Some(source) = &self.source {
                    source.invalidate();
                }
            }
            None => {}
        }
    }

    /// Compare registrations only between complete successful observations.
    pub(super) fn names_changed(&mut self, authors: &ResponseAuthors, cx: &mut Context<Self>) {
        let Some(previous) = &self.reports.authors else {
            return;
        };
        let changed: HashSet<_> = previous
            .registrations
            .iter()
            .filter(|(id, name)| authors.registrations.get(*id) != Some(*name))
            .map(|(id, _)| id.as_str())
            .collect();
        if changed.is_empty() {
            return;
        }
        let named = |id: &str| changed.contains(id);
        let affected = match (self.list(cx), &self.data) {
            (Some(Section::Plans), _) => self
                .plans
                .as_ref()
                .is_some_and(|p| p.read(cx).names(&named)),
            (Some(Section::Sheets), _) => self
                .sheets
                .as_ref()
                .is_some_and(|s| s.read(cx).names(&named)),
            (Some(Section::Waiting), Some(Data::Decisions(page))) => page.items.iter().any(|d| {
                named(&d.asked_by.author_id)
                    || named(&d.concerns.author_id)
                    || d.deliver_to.iter().any(|a| named(&a.author_id))
                    || d.timeline.iter().any(
                        |e| matches!(&e.event, Event::Delivered { to } if named(&to.author_id)),
                    )
            }),
            (Some(section), Some(Data::Reports(page))) => {
                page.items
                    .iter()
                    .any(|item| item.author_id.as_deref().is_some_and(named))
                    || (section == Section::Documents
                        && self.reports.pinned.iter().any(|d| named(&d.author_id)))
            }
            // The first reply may already contain the previous name.
            (Some(_), None) => true,
            _ => false,
        };
        if affected {
            self.read_list(true, cx);
        }
    }
}
