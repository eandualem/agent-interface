//! The bar above an open file that finds text in it. Where the text stands is looked
//! for away from the window, in the file as it is shown, with what is unsaved in it;
//! `surface/found.rs` goes there.

use std::{
    ops::{ControlFlow, Range},
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

use agent_interface_code::{
    Until,
    matcher::{Matcher, Query},
};
use agent_interface_code_text::text::Text;
use gpui::{App, Context, Entity, Focusable as _, Subscription, Task, Window};

use super::{Code, file::Target, open::CancelOnDrop};
use crate::{
    desktop::{
        find_bar::{self, FindBar},
        name::{NameEvent, NameField},
    },
    view::find::{Found, Step},
};

/// A search ends with the file, or once it is no longer wanted.
const NO_END: Duration = Duration::from_secs(24 * 60 * 60);

pub(super) struct Bar {
    field: Entity<NameField>,
    /// The file it was opened over. It goes with that file.
    target: Target,
    /// What the last search came to, and in which version of the text.
    found: Option<(u64, Found)>,
    search: Option<Task<()>>,
    _events: Subscription,
}

/// Where `sought` stands in the text, from the top down. Capitals make no difference.
fn places(text: &Text, sought: &str, until: &Until) -> Vec<Range<usize>> {
    let query = Query {
        text: sought.to_owned(),
        ..Query::default()
    };
    let mut places = Vec::new();
    // A text that is not an expression can always be looked for, if it is not too long.
    if let Ok(matcher) = Matcher::new(&query) {
        matcher.lines(text.chunks(), usize::MAX, until, |line| {
            let marks = line.marks.iter();
            places.extend(marks.map(|mark| line.start + mark.start..line.start + mark.end));
            ControlFlow::Continue(())
        });
    }
    places
}

impl Code {
    /// The bar, while the file it was opened over is still on screen.
    fn bar(&self, cx: &App) -> Option<&Bar> {
        let file = self.file.read(cx);
        let target = file.surface().and(file.on_screen());
        let bar = self.find.as_ref();
        bar.filter(|bar| target == Some(&bar.target))
    }

    /// Open the bar over the open file, or give it the keys again. Whether there is a
    /// text to look in.
    pub(in crate::desktop::views) fn open_find(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let file = self.file.read(cx);
        let Some(target) = file.surface().and(file.on_screen()).cloned() else {
            return false;
        };
        self.close_menu(cx);
        self.close_files_over(cx);
        // A conversation over the code would lie over the bar too.
        if let Some(chat) = self.chat_over(cx) {
            // Closed with the keys, it gives them back, but only after the bar has taken them.
            window.blur(cx);
            chat.update(cx, |chat, cx| chat.toggle(window, cx));
        }
        if let Some(bar) = self.bar(cx) {
            find_bar::focus_again(&bar.field, window, cx);
        } else {
            let field = find_bar::field(window, cx);
            let events = cx.subscribe_in(
                &field,
                window,
                |code, _, event: &NameEvent, window, cx| match event {
                    NameEvent::Changed(_) => code.look_for(Step::Here, cx),
                    NameEvent::Save => code.look_for(Step::Below, cx),
                    NameEvent::Cancel => code.close_find(window, cx),
                },
            );
            self.find = Some(Bar {
                field,
                target,
                found: None,
                search: None,
                _events: events,
            });
        }
        cx.notify();
        true
    }

    /// Whether what is typed goes into the bar.
    pub(in crate::desktop::views) fn finds(&self, window: &Window, cx: &App) -> bool {
        self.bar(cx)
            .is_some_and(|bar| bar.field.read(cx).focus.is_focused(window))
    }

    /// The place found stays in sight, and selected.
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.focus_file(window, cx);
        cx.notify();
    }

    /// Put the bar away once its file is no longer on screen. What is typed goes to what
    /// stands there.
    pub(super) fn leave_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bar(cx).is_some() {
            return;
        }
        let Some(bar) = self.find.take() else {
            return;
        };
        if bar.field.read(cx).focus.is_focused(window) {
            let focus = match self.is_open() {
                true => self.file.focus_handle(cx),
                false => self.focus.clone(),
            };
            window.focus(&focus, cx);
        }
    }

    /// The text on screen, if that is the one to look in.
    fn sought_in(&self, cx: &App) -> Option<Text> {
        self.bar(cx)?;
        let [text, _] = self.file.read(cx).surface()?.read(cx).texts();
        Some(text)
    }

    fn look_for(&mut self, step: Step, cx: &mut Context<Self>) {
        let Some(bar) = &mut self.find else {
            return;
        };
        let sought = bar.field.read(cx).value().to_owned();
        // A step goes on from the place that the one before it leads to. Another text
        // needs no answer for the last one.
        let pending = |search: &Task<()>| step != Step::Here && !search.is_ready();
        let before = bar.search.take().filter(pending);
        if sought.is_empty() {
            bar.found = None;
            return cx.notify();
        }
        bar.search = Some(cx.spawn(async move |code, cx| {
            if let Some(before) = before {
                before.await;
            }
            let cancelled = Arc::new(AtomicBool::new(false));
            let until = Until::with_cancel(Instant::now() + NO_END, Arc::clone(&cancelled));
            let _cancel = CancelOnDrop(cancelled);
            // Once more if the text has changed meanwhile.
            loop {
                let text = code.update(cx, |code, cx| code.sought_in(cx));
                let Ok(Some(text)) = text else {
                    return;
                };
                let version = text.version();
                let (sought, until) = (sought.clone(), until.clone());
                let look = async move { places(&text, &sought, &until) };
                let places = cx.background_executor().spawn(look).await;
                let is_shown = code.update(cx, |code, cx| code.found(version, &places, step, cx));
                if is_shown.unwrap_or(true) {
                    return;
                }
            }
        }));
    }

    /// Go to one of the `places` in the text of this `version`. Returns `false` if it is
    /// another one by now.
    fn found(
        &mut self,
        version: u64,
        places: &[Range<usize>],
        step: Step,
        cx: &mut Context<Self>,
    ) -> bool {
        // The bar or its file is gone, so nobody looks for it any more.
        if self.bar(cx).is_none() {
            return true;
        }
        let Some(surface) = self.file.read(cx).surface().cloned() else {
            return true;
        };
        let found = surface.update(cx, |surface, cx| surface.find(version, places, step, cx));
        if let (Some(bar), Some(found)) = (&mut self.find, found) {
            bar.found = Some((version, found));
            cx.notify();
        }
        found.is_some()
    }

    /// What the last search came to, unless the text has changed since.
    fn counted(&self, cx: &App) -> Option<Found> {
        let version = self.sought_in(cx)?.version();
        let (of, found) = self.find.as_ref()?.found?;
        (of == version).then_some(found)
    }

    /// The bar in its row.
    pub(super) fn find_row(&self, window: &Window, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let bar = self.bar(cx)?;
        let counted = self.counted(cx);
        let said = counted.map(|found| match found.places {
            0 => "Not found".to_owned(),
            places => format!("{} of {places}", found.shown),
        });
        let look = FindBar {
            id: "find-in-code",
            hint: "Find in file",
            shift_enter: Step::Above,
            said,
            several: counted.map_or(bar.found.is_some(), |found| found.places > 1),
        };
        let bar = look.draw(&bar.field, window, cx, Self::look_for, Self::close_find);
        Some(find_bar::row(bar))
    }
}

// `debug_bounds` is recorded only with debug assertions.
#[cfg(all(test, not(feature = "skip-views-tests"), debug_assertions))]
mod tests;
