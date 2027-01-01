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
    file::{File, Target},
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
    sought: String,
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
            field.update(cx, |field, _| field.keep_tabs());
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
        self.file.update(cx, File::stay_here);
        bar.search = Some(cx.spawn(async move |code, cx| {
            if let Some(before) = before {
                before.await;
            }
            let cancelled = Arc::new(AtomicBool::new(false));
            let until = Until::with_cancel(Instant::now() + NO_END, Arc::clone(&cancelled));
            let _cancel = CancelOnDrop(cancelled);
            // Once more if the text has changed meanwhile.
            loop {
                let asked = code.update(cx, |code, cx| code.asked(touched, &sought, cx));
                let Ok(Some(Asked { text, from })) = asked else {
                    return;
                };
                let version = text.version();
                let (words, until) = (sought.clone(), until.clone());
                let seen = async move { look(&text, &words, &from, step, &until) };
                let seen = cx.background_executor().spawn(seen).await;
                let is_over = code.update(cx, |code, cx| {
                    code.is_over(touched, cx) || code.found(version, &sought, seen, cx)
                });
                if is_over.unwrap_or(true) {
                    return;
                }
            }
        }));
    }

    /// Whether a search is over from when the person had `touched` the text so often:
    /// they have done something else there, and what they type next would go elsewhere.
    fn is_over(&mut self, touched: usize, cx: &mut Context<Self>) -> bool {
        let surface = self.sought_in(cx);
        let is_over = surface.is_none_or(|surface| surface.read(cx).touched() != touched);
        if let Some(bar) = self.find.as_mut().filter(|_| is_over) {
            // What is counted can be of other words than those in the bar.
            bar.found = None;
            cx.notify();
        }
        is_over
    }

    /// What to look through for `sought`, unless the search [is over](Self::is_over).
    fn asked(&mut self, touched: usize, sought: &str, cx: &mut Context<Self>) -> Option<Asked> {
        if self.is_over(touched, cx) {
            return None;
        }
        let mut asked = self.sought_in(cx)?.read(cx).asked();
        let last = self.find.as_ref()?.found.as_ref();
        let is_last = |last: &&Last| last.sought == sought && last.version == asked.text.version();
        if let Some(place) = last.filter(is_last).and_then(|last| last.place.clone())
            && asked.text.whole_characters(place.clone()) == asked.from
        {
            // The next one can begin in what is selected beside it.
            asked.from = place;
        }
        Some(asked)
    }

    /// Go to the place that was `seen` in the text of this `version`. Returns `false` if
    /// that is to be looked for once more, as the text is another one by now.
    fn found(&mut self, version: u64, sought: &str, seen: Seen, cx: &mut Context<Self>) -> bool {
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
                sought: sought.to_owned(),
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
