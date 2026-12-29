//! The versions of the open video, in its bar: which one is open, a menu of all, newest
//! first and read a page at a time, and the newest once it is known to be another. That
//! one is only offered: nothing by itself takes the place of what plays.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Instant,
};

use agent_interface_roster::{
    StreamCancel,
    videos::{Error, Page, Record, Source},
};
use gpui::{
    AnyElement, Bounds, Context, Entity, Pixels, SharedString, Subscription, Task, Window, div,
    prelude::*,
};

use super::{Videos, apart, news::News, player::Reads, published};
use crate::desktop::{
    components as ui,
    design::tokens,
    views::{
        listing,
        reader_bar::{self, Room},
    },
};

#[derive(Default)]
pub(super) struct Versions {
    /// The room under the bar, where the menu says which part of the page it covers.
    room: Room,
    menu: Option<Menu>,
    dismissed: Option<((), Instant)>,
    /// The newest version that is known, of the video that was open last.
    newest: Option<Arc<Record>>,
    checks: Option<Reading>,
    /// Core's word that videos changed, heard while a video is open and can be seen.
    news: RefCell<Option<(Entity<News>, Subscription)>>,
}

/// The menu while it is open.
#[derive(Default)]
struct Menu {
    items: Vec<Arc<Record>>,
    /// Where the next, older page starts.
    older: Option<u64>,
    reading: Option<Reading>,
    /// Whether the last page asked for could not be read.
    failed: bool,
}

/// A read under way; it stops when this goes, and its answer reaches nobody.
struct Reading {
    _reads: Reads,
    _hears: Task<()>,
}

impl Versions {
    /// Hear of nothing while nobody sees the video.
    pub(super) fn rest(&self) {
        self.news.take();
    }

    #[cfg(test)]
    pub(super) fn hears_news(&self) -> bool {
        self.news.borrow().is_some()
    }

    /// The video was closed.
    pub(super) fn close(&mut self) {
        self.rest();
        self.menu = None;
        self.checks = None;
    }

    pub(super) fn menu_cover(&self) -> Rc<Cell<Option<Bounds<Pixels>>>> {
        self.room.menu()
    }
}

/// When `record` was published, as the bar and the menu say it.
fn stamp(record: &Record) -> String {
    listing::version_stamp(published(record), listing::today())
}

impl Videos {
    fn read_versions<T: Send + 'static>(
        &self,
        read: impl FnOnce(&dyn Source, &StreamCancel) -> Result<T, Error> + Send + 'static,
        take: impl FnOnce(&mut Self, Result<T, Error>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Reading {
        let cancel = StreamCancel::new();
        let read = apart({
            let (source, cancel) = (self.source.clone(), cancel.clone());
            move || read(&*source, &cancel)
        });
        let hears = cx.spawn(async move |videos, cx| {
            let read = read.await.unwrap_or(Err(Error::Unavailable));
            let _ = videos.update(cx, |videos, cx| take(videos, read, cx));
        });
        Reading {
            _reads: Reads(cancel),
            _hears: hears,
        }
    }

    /// Know of a newer version of the open video, now and with each word of Core's, while
    /// the pane can be seen.
    pub(in crate::desktop::views) fn follow_versions(&mut self, cx: &mut Context<Self>) {
        let core = self.asking.core.as_ref();
        let seen = core.filter(|(_, _, visible)| visible.get());
        let Some((connection, _, _)) = seen.filter(|_| self.open.is_some()) else {
            return;
        };
        if self.versions.news.get_mut().is_none() {
            let news = News::shared(connection, cx);
            let heard = cx.observe(&news, |videos, _, cx| videos.look_for_newer(cx));
            *self.versions.news.get_mut() = Some((news, heard));
        }
        self.look_for_newer(cx);
    }

    fn look_for_newer(&mut self, cx: &mut Context<Self>) {
        let Some(video) = self.record().map(|open| open.video_id.clone()) else {
            return;
        };
        // One that fails is made again with the next word.
        self.versions.checks = Some(self.read_versions(
            move |source, cancel| source.version(&video, None, cancel),
            |videos, read, cx| {
                if let Ok(record) = read {
                    videos.know_newest(Arc::new(record), cx);
                }
            },
            cx,
        ));
    }

    fn know_newest(&mut self, record: Arc<Record>, cx: &mut Context<Self>) {
        let known = self.versions.newest.as_ref();
        if known.is_none_or(|known| known.video_id != record.video_id || known.id < record.id) {
            self.versions.newest = Some(record);
            cx.notify();
        }
    }

    /// The end of the bar over the open video, whose menu has this `room`.
    pub(in crate::desktop::views) fn bar_controls(
        &mut self,
        room: &Room,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        self.versions.room = room.clone();
        // Left by a menu that was open over no page to take it.
        room.menu().set(None);
        let controls = reader_bar::controls();
        let controls = match self.record().cloned() {
            Some(open) => controls
                .children(self.newest_pill(&open, cx))
                .child(self.versions_control(&open, cx)),
            None => controls,
        };
        controls.children(self.chat_pill(cx))
    }

    /// "Show the newest", over an earlier version than the newest that is known.
    fn newest_pill(
        &self,
        open: &Record,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let newest = self.versions.newest.clone();
        let newest =
            newest.filter(|newest| newest.video_id == open.video_id && newest.id > open.id)?;
        let pill = reader_bar::newest_pill("video-newest");
        Some(pill.on_click(cx.listener(move |videos, _, window, cx| {
            videos.choose(newest.clone(), window, cx);
        })))
    }

    fn versions_control(&self, open: &Record, cx: &mut Context<Self>) -> gpui::Div {
        let button = reader_bar::version_button("video-versions", stamp(open))
            .on_click(cx.listener(|videos, _, window, cx| videos.toggle_versions(window, cx)));
        div()
            .relative()
            .flex_shrink_0()
            .child(button)
            .children(self.versions_menu(open, cx))
    }

    fn versions_menu(&self, open: &Record, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.versions.menu.as_ref()?;
        let width = tokens().size.versions_menu;
        let mut list = reader_bar::bar_menu("video-versions-menu", width, &self.versions.room)
            .on_mouse_down_out(cx.listener(|videos, _, _, cx| {
                videos.close_versions(cx);
                videos.versions.dismissed = Some(((), Instant::now()));
            }));
        for record in &menu.items {
            let id = SharedString::from(format!("video-version-{}", record.number));
            let selector = id.to_string();
            let exact = listing::exact(published(record));
            let to = record.clone();
            list = list.child(
                reader_bar::version_row(
                    id,
                    stamp(record),
                    record.author().to_owned(),
                    format!("{exact} · rev {}", record.number),
                    record.id == open.id,
                )
                .debug_selector(move || selector)
                .on_click(cx.listener(move |videos, _, window, cx| {
                    cx.stop_propagation();
                    videos.close_versions(cx);
                    videos.choose(to.clone(), window, cx);
                })),
            );
        }
        let more = if menu.failed {
            Some("Couldn't be read. Try again")
        } else {
            menu.older.map(|_| "Older versions")
        };
        if menu.reading.is_some() {
            list = list.child(reader_bar::menu_note("video-versions-reading", "Reading…"));
        } else if let Some(more) = more {
            list = list.child(
                reader_bar::menu_note("video-versions-more", more)
                    .debug_selector(|| "video-versions-more".into())
                    .cursor_pointer()
                    .hover(|el| el.bg(ui::wash(true)))
                    .on_click(cx.listener(|videos, _, _, cx| {
                        cx.stop_propagation();
                        videos.read_history(cx);
                    })),
            );
        }
        Some(gpui::deferred(list).with_priority(1).into_any_element())
    }

    /// Play the version that the person chose, unless it does.
    fn choose(&mut self, record: Arc<Record>, window: &mut Window, cx: &mut Context<Self>) {
        self.make_room(window, cx);
        if !self.plays() || self.record().is_none_or(|open| open.id != record.id) {
            self.change_to(record, window, cx);
        }
    }

    /// Open the menu and read the newest page of the history, or close it.
    fn toggle_versions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A press on the button of the menu it just closed only closes it.
        let dismissed = ui::just_dismissed(&mut self.versions.dismissed, ());
        if self.close_versions(cx) || dismissed {
            return;
        }
        // The menu has the keys while it is open, not the message box.
        if self.is_in_chat(window, cx) {
            self.take_keys(window, cx);
        }
        self.versions.menu = Some(Menu::default());
        self.read_history(cx);
    }

    /// Close the menu. Whether it was open.
    pub(in crate::desktop::views) fn close_versions(&mut self, cx: &mut Context<Self>) -> bool {
        let was_open = self.versions.menu.take().is_some();
        if was_open {
            cx.notify();
        }
        was_open
    }

    /// A key pressed over the open video, whether the pane hears it or the list's view.
    /// An open menu of the bar has it first: Escape closes that, the rest wait.
    pub(in crate::desktop::views) fn open_key(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.versions.menu.is_some() {
            if key.key == "escape" {
                self.close_versions(cx);
            }
            return true;
        }
        key.key == "c" && self.toggle_chat(window, cx)
    }

    /// Read the next page of the history into the open menu, at first its newest.
    fn read_history(&mut self, cx: &mut Context<Self>) {
        let Some(video) = self.record().map(|open| open.video_id.clone()) else {
            return;
        };
        let Some(before) = self.versions.menu.as_ref().map(|menu| menu.older) else {
            return;
        };
        let reading = self.read_versions(
            move |source, cancel| source.versions(&video, before, cancel),
            |videos, read, cx| videos.take_history(read, cx),
            cx,
        );
        if let Some(menu) = &mut self.versions.menu {
            menu.reading = Some(reading);
        }
        cx.notify();
    }

    fn take_history(&mut self, read: Result<Page, Error>, cx: &mut Context<Self>) {
        let Some(menu) = &mut self.versions.menu else {
            return;
        };
        menu.reading = None;
        menu.failed = read.is_err();
        if let Ok(page) = read {
            menu.older = page.next();
            menu.items.extend(page.items.into_iter().map(Arc::new));
            if let Some(newest) = menu.items.first().cloned() {
                self.know_newest(newest, cx);
            }
        }
        cx.notify();
    }
}
