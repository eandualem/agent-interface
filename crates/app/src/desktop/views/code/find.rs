//! The bar above an open file that finds text in it. Where the text stands is looked
//! for away from the window, in the file as it is shown, with what is unsaved in it;
//! `surface/found.rs` goes there.

use std::{
    ops::Range,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

use agent_interface_code::{
    Until,
    matcher::{Matcher, Query},
};
use agent_interface_code_text::text::Text;
use gpui::{App, Context, Entity, Focusable as _, Subscription, Task, Window};

use super::{
    Code,
    file::Target,
    open::CancelOnDrop,
    surface::{Asked, Surface},
};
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
    found: Option<Last>,
    search: Option<Task<()>>,
    _events: Subscription,
}

/// What the last search came to.
struct Last {
    /// Of the text it was made in.
    version: u64,
    found: Found,
    /// The place shown, as it was found. More is selected where that is only a part of a
    /// character.
    place: Option<Range<usize>>,
}

/// What a search came to: how many places there are, and the one that the step leads to
/// with its number, counted from 1.
#[derive(Debug, Default, PartialEq, Eq)]
struct Seen {
    places: usize,
    shown: Option<(usize, Range<usize>)>,
}

/// Look for `sought`, where capitals make no difference, and take a `step` from the
/// bytes `from`. Past the last place it goes on with the first. No place is kept but
/// that one: of a single letter there can be millions.
fn look(text: &Text, sought: &str, from: &Range<usize>, step: Step, until: &Until) -> Seen {
    let query = Query {
        text: sought.to_owned(),
        ..Query::default()
    };
    let (mut places, mut shown, mut around) = (0, None, None);
    // A text that is not an expression can always be looked for, if it is not too long.
    if let Ok(matcher) = Matcher::new(&query) {
        matcher.marks(text.chunks(), until, |place| {
            places += 1;
            let start = place.start;
            let place = Some((places, place));
            match step {
                Step::Above => {
                    if start < from.start {
                        shown = place.clone();
                    }
                    around = place;
                }
                Step::Here | Step::Below => {
                    let past = if step == Step::Here {
                        from.start
                    } else {
                        from.end
                    };
                    if shown.is_none() && start >= past {
                        shown = place.clone();
                    }
                    if around.is_none() {
                        around = place;
                    }
                }
            }
        });
    }
    let shown = shown.or(around);
    Seen { places, shown }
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

    /// The open file, if that is the one to look in.
    fn sought_in(&self, cx: &App) -> Option<Entity<Surface>> {
        self.bar(cx)?;
        self.file.read(cx).surface().cloned()
    }

    fn look_for(&mut self, step: Step, cx: &mut Context<Self>) {
        let Some(surface) = self.sought_in(cx) else {
            return;
        };
        let touched = surface.read(cx).touched();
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
                let asked = code.update(cx, |code, cx| code.asked(touched, cx));
                let Ok(Some(Asked { text, from })) = asked else {
                    return;
                };
                let version = text.version();
                let (sought, until) = (sought.clone(), until.clone());
                let seen = async move { look(&text, &sought, &from, step, &until) };
                let seen = cx.background_executor().spawn(seen).await;
                let is_over = code.update(cx, |code, cx| code.found(version, touched, seen, cx));
                if is_over.unwrap_or(true) {
                    return;
                }
            }
        }));
    }

    /// What to look through for a search from when the person had `touched` the text so
    /// often. Once they do something else there it is over, or what they type next would
    /// go elsewhere.
    fn asked(&mut self, touched: usize, cx: &mut Context<Self>) -> Option<Asked> {
        let surface = self.sought_in(cx)?.read(cx);
        if surface.touched() == touched {
            let mut asked = surface.asked();
            let last = self.find.as_ref()?.found.as_ref();
            let last = last.filter(|last| last.version == asked.text.version());
            if let Some(place) = last.and_then(|last| last.place.clone())
                && asked.text.whole_characters(place.clone()) == asked.from
            {
                // Another one can begin in what was selected beside it.
                asked.from = place;
            }
            return Some(asked);
        }
        // What is counted can be of another text than the one in the bar.
        self.find.as_mut()?.found = None;
        cx.notify();
        None
    }

    /// Go to the place that was `seen` in the text of this `version`. Returns `false` if
    /// that is to be looked for once more, as the text is another one by now.
    fn found(&mut self, version: u64, touched: usize, seen: Seen, cx: &mut Context<Self>) -> bool {
        if self.asked(touched, cx).is_none() {
            return true;
        }
        let Some(surface) = self.sought_in(cx) else {
            return true;
        };
        let Seen { places, shown } = seen;
        let (number, place) = shown.map_or((0, None), |(number, place)| (number, Some(place)));
        let is_shown = surface.update(cx, |surface, cx| {
            surface.show_found(version, place.clone(), cx)
        });
        if let Some(bar) = self.find.as_mut().filter(|_| is_shown) {
            let found = Found {
                places,
                shown: number,
                covered: false,
            };
            bar.found = Some(Last {
                version,
                found,
                place,
            });
            cx.notify();
        }
        is_shown
    }

    /// What the last search came to, unless the text has changed since.
    fn counted(&self, cx: &App) -> Option<Found> {
        let [text, _] = self.sought_in(cx)?.read(cx).texts();
        let last = self.find.as_ref()?.found.as_ref()?;
        (last.version == text.version()).then_some(last.found)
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
