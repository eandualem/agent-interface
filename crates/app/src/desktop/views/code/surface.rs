//! The code of one file, drawn natively and only as far as it is in sight.
//!
//! The text, its rows and the reader's place are kept by
//! `agent-interface-code-text`, which knows nothing of how it looks. Here they
//! are drawn, as one element, and the wheel moves them.

use std::{cell::Cell, mem, ops::Range, sync::Arc, time::Instant};

use agent_interface_code_text::{
    open::Open,
    place::Heights,
    rows::Mode,
    text::Text,
    unsaved::{Disk, Unsaved},
    walk::{Walk, sight::Sight},
};
use gpui::{
    App, Bounds, Context, CursorStyle, ElementInputHandler, EventEmitter, FocusHandle, Focusable,
    HitboxBehavior, IntoElement, MouseButton, Pixels, Render, ScrollWheelEvent, Window, canvas,
    div, prelude::*, px,
};

use super::{file::Target, saving::Saving};
use crate::desktop::{Copy, SelectAll, design::tokens, zoom};

mod back;
#[cfg(all(test, not(feature = "skip-views-tests")))]
mod bench;
mod caret;
mod element;
mod fold;
mod found;
mod input;
mod jobs;
mod lines;
mod next;
#[cfg(all(test, not(feature = "skip-views-tests"), target_os = "macos"))]
mod pictures;
mod seen;
mod select;
mod steps;
mod switch;
#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests;
mod typing;
mod widths;
mod wrap;

pub(super) use found::Asked;
pub(super) use next::Next;

/// What the view of a file tells the one that holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SurfaceEvent {
    /// The reader is at another change, or there are more or fewer of them.
    Moved {
        /// Its number, from 0. Also 0 in a file without changes.
        change: usize,
        /// How many there are.
        of: usize,
    },
    /// A step went past the last change, or the row below it was clicked.
    NextFile,
    /// A step went back past the first change.
    PreviousFile,
    /// The last change was in the view for a moment. Said only where the
    /// changes are shown, once for each text from the disk.
    Seen,
    /// What was typed is kept elsewhere, and this view is over.
    GivenUp,
    /// The same, as another pane has what was typed. This view is empty.
    GaveUp,
}

/// Where to begin in a file that was just opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GoTo {
    First,
    Last,
}

/// What waits for the first comparison and the first frame.
#[derive(Clone, Copy, Debug)]
enum Wanted {
    Change(GoTo),
    /// A line of the current text, and the byte of it that the view is to start
    /// at where the line is broken.
    Line(usize, usize),
    /// A line that somebody asked to see, also if it is folded away.
    Pointed {
        line: usize,
        /// Of the base text.
        is_old: bool,
    },
    /// Where somebody has typed last.
    Cursor,
}

/// One open file as it is shown.
pub(super) struct Surface {
    /// Only [`Surface::change`] and the wheel change it.
    open: Open,
    /// What the disk has beside that.
    pub(super) saving: Saving,
    /// The columns of the longest line of both texts, once the background has
    /// found it.
    widest: usize,
    jobs: jobs::Jobs,
    /// How far the text is scrolled sideways, in pixels. Numbers and marks
    /// stay where they are.
    across: f64,
    /// `None` in a file whose lines go on past the edge.
    wrap: Option<wrap::Wrap>,
    /// `None` until the first frame, which knows the font.
    lines: Option<lines::Lines>,
    last: Frame,
    /// What is selected in the base text, of lines taken out. A selection in
    /// the current text is kept by `open`.
    removed: Option<Range<usize>>,
    /// `None` for a reader.
    caret: Option<caret::Caret>,
    /// What is selected was found, and each frame has it in sight and in no fold until
    /// the person scrolls or does something else. This is how far sideways the view was
    /// as it was found: where a pane is narrow for a moment, it goes back to that.
    found: Option<f64>,
    /// See [`Surface::touched`].
    touched: usize,
    drag: Option<select::Drag>,
    /// The file after this one.
    next: Option<Next>,
    /// Since when the next frame is waited for, to scroll on under a pointer
    /// held past an edge.
    past_edge: Option<Instant>,
    /// Drawn since the last step past an edge.
    drawn: bool,
    /// Where to go once that is possible.
    wanted: Option<Wanted>,
    /// The line and the byte that the view starts at which this one is to
    /// replace.
    beside: Option<(usize, usize)>,
    /// What the reader was led to last, until they scroll.
    stepped: Option<steps::Stepped>,
    /// Whether the lines of a change in the base text are what they were, for the one
    /// that the pointer was over last.
    has_whole_base: Cell<Option<(back::Named, bool)>>,
    /// Until the reader scrolls, takes a step or opens a fold.
    switched: Option<switch::Switched>,
    /// The change the reader was last said to be at, and of how many.
    told: Option<(usize, usize)>,
    seen: seen::Seen,
    focus: FocusHandle,
}

/// What the last frame knew, for what happens before the next one.
#[derive(Clone, Copy, Default)]
struct Frame {
    /// Where the text is, without the numbers and marks beside it.
    text: Bounds<Pixels>,
    /// The right edge of the numbers.
    numbers: Pixels,
    /// The most the text can be scrolled sideways.
    across: f64,
    /// What a click at the pointer would have done.
    pointed: Option<fold::Button>,
    /// The change that the pointer was over, and where its button was, if it had one.
    over: Option<back::Named>,
    back: Option<back::Place>,
    /// Where the next letter goes, or what is composed begins, if that is in sight.
    typed_at: Option<Bounds<Pixels>>,
}

impl Surface {
    /// What was not yet found out about the file is left to the background.
    pub(super) fn new(open: Open, cx: &mut Context<Self>) -> Self {
        let mut surface = Self {
            saving: Saving::new(open.text().clone()),
            open,
            widest: 0,
            jobs: jobs::Jobs::default(),
            across: 0.0,
            wrap: None,
            lines: None,
            last: Frame::default(),
            removed: None,
            caret: None,
            found: None,
            touched: 0,
            drag: None,
            next: None,
            past_edge: None,
            drawn: false,
            wanted: None,
            beside: None,
            stepped: None,
            has_whole_base: Cell::new(None),
            switched: None,
            told: None,
            seen: seen::Seen::default(),
            focus: cx.focus_handle(),
        };
        surface.work(cx);
        surface.hold_first_frame(cx);
        surface
    }

    /// Take the focus of the view this one is to replace. The keyboard then
    /// stays in the code when another file or text comes.
    pub(super) fn focused_as(mut self, focus: &FocusHandle) -> Self {
        self.focus = focus.clone();
        self
    }

    /// Say which file this is, so that what is typed can be saved.
    pub(super) fn of(mut self, target: Target) -> Self {
        self.saving.set_target(target);
        self
    }

    /// Go on with what was left unsaved in this file, which `open` is made from. For
    /// a new view that knows its file.
    pub(super) fn resumed(mut self, disk: Disk, cx: &mut Context<Self>) -> Self {
        self.saving.resume(disk, cx);
        self.settle(cx);
        self
    }

    /// Take out what is unsaved, for whoever shows the file next. Nothing is left
    /// here: this is as a view before its first frame, and is never drawn again.
    pub(super) fn give_up(&mut self, cx: &mut App) -> Option<Unsaved> {
        let nothing = Text::new("");
        let empty = Open::new(None, nothing.clone(), nothing.clone(), Mode::Whole);
        let open = mem::replace(&mut self.open, empty);
        let saving = mem::replace(&mut self.saving, Saving::new(nothing));
        // What still runs for it is of no use to anybody.
        self.jobs = jobs::Jobs::default();
        (self.lines, self.last) = (None, Frame::default());
        (self.caret, self.drag, self.removed) = (None, None, None);
        (self.wanted, self.stepped, self.switched) = (None, None, None);
        saving.leave(open, cx)
    }

    /// Edit the file, take what the background made for it or go somewhere in
    /// it. All but the wheel goes through here, so that no line is drawn as it
    /// was before.
    fn change<R>(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Open, Heights) -> R,
    ) -> R {
        self.change_by_disk(cx, |open, _, heights| change(open, heights))
    }

    /// The same where what is known of the disk decides on the change.
    fn change_by_disk<R>(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Open, &mut Disk, Heights) -> R,
    ) -> R {
        let (heights, version) = (self.heights(), self.open.text().version());
        let answer = change(&mut self.open, &mut self.saving.disk, heights);
        self.follow_drag(version);
        if version != self.open.text().version() {
            self.mark(None);
        }
        if let Some(lines) = &mut self.lines {
            lines.forget();
        }
        self.work(cx);
        cx.notify();
        answer
    }

    /// Every step counts at once, and the next frame draws the sum of them.
    fn wheel(&mut self, event: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        let step = event.delta.pixel_delta(px(tokens().size.code_row));
        let (across, down) = (f64::from(f32::from(step.x)), f64::from(f32::from(step.y)));
        // A finger never goes quite straight, so a step is only of one way.
        if across.abs() > down.abs() {
            self.scroll_across(-across, cx);
        } else {
            self.scroll(-down, cx);
        }
        // Other text is under the pointer now.
        self.reach(window, cx);
    }

    /// Scroll sideways by some pixels, to the right if positive.
    fn scroll_across(&mut self, right: f64, cx: &mut Context<Self>) {
        let (before, most) = (self.across, self.last.across);
        self.across = (before.min(most) + right).clamp(0.0, most);
        if before != self.across {
            self.leave_found();
            cx.notify();
        }
    }

    /// Stand as far sideways as the view of the same file that this one is to
    /// replace, with the same selected. The first frame then waits for the longest
    /// line as well. Where lines are broken, [`Surface::go_to_line`] then goes to the
    /// screen line that one starts at, and not only to the line.
    pub(super) fn stand_beside(&mut self, before: &Self) {
        self.across = before.across.min(before.last.across);
        self.beside = Some(before.first_place());
        self.select_as(before);
        if let (Some(wrap), Some(before)) = (&mut self.wrap, &before.wrap) {
            wrap.go_on_from(before);
        }
    }

    /// The text the person has, and the one of the disk that it was made from.
    pub(super) fn texts(&self) -> [Text; 2] {
        [self.open.text().clone(), self.saving.disk.shown()]
    }

    /// The text the changes are counted from.
    #[cfg(test)]
    pub(super) fn base(&self) -> String {
        let base = self.open.base();
        base.slice(0..base.end()).into_owned()
    }

    /// How far sideways the last frame was drawn.
    #[cfg(test)]
    pub(super) fn drawn_across(&self) -> Option<f64> {
        self.lines.as_ref().map(|lines| lines.across)
    }

    /// The first screen line that the last frame drew, by its bytes.
    #[cfg(test)]
    pub(super) fn drawn_first(&self) -> Option<Range<usize>> {
        self.lines.as_ref()?.drawn.first().cloned()
    }

    /// Scroll by some pixels, down if positive. Not before the first frame: a
    /// trackpad can still glide from the file that was shown before.
    fn scroll(&mut self, down: f64, cx: &mut Context<Self>) {
        if self.heights().view <= 0.0 {
            return;
        }
        let before = *self.open.place();
        self.open.scroll(self.heights(), down);
        // A trackpad glides on past an end, and a frame draws all around us.
        if before != *self.open.place() {
            (self.wanted, self.stepped, self.switched) = (None, None, None);
            self.leave_found();
            cx.notify();
        }
    }

    /// Whether there is nothing to draw: the text is empty, no line taken out of
    /// it is shown, and nobody types in it or did.
    pub(super) fn is_blank(&self) -> bool {
        self.open.rows().count_rows() == 0 && !self.stays()
    }

    /// Whether no other view may take the place of this one as long as the file is
    /// open. Somebody types in it: their steps, or the caret, would go with it.
    pub(super) fn stays(&self) -> bool {
        self.has_caret() || self.saving.is_typed()
    }

    /// The screen lines of the file as this view has them.
    fn walk(&self) -> Walk<'_> {
        self.open.walk(self.heights())
    }

    /// What is in the view. Everybody asks for it here, those who draw as those
    /// who look for something, and it is found once.
    fn sight(&self) -> Arc<Sight> {
        self.open.sight(self.heights())
    }

    fn heights(&self) -> Heights {
        let (size, view) = (&tokens().size, lines::width(self.last.text.size.height));
        let below = match self.leads_on() {
            Some(_) => f64::from(next::above() + size.code_next),
            None => 0.0,
        };
        let foot = match self.open.rows().mode() {
            // The row to the next file stands in that room.
            Mode::Changed => (f64::from(size.code_foot) - below).max(0.0),
            Mode::Whole => {
                f64::from(size.code_foot_whole).max(f64::from(size.code_foot_share) * view)
            }
        };
        Heights {
            row: size.code_row.into(),
            fold: size.code_fold.into(),
            head: tokens().space.s4.into(),
            below,
            foot,
            view,
        }
    }
}

impl EventEmitter<SurfaceEvent> for Surface {}

impl Focusable for Surface {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Surface {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = cx.entity();
        div()
            .id("code-surface")
            .size_full()
            .cursor_text()
            .track_focus(&self.focus)
            .on_scroll_wheel(cx.listener(Self::wheel))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|surface, _: &Copy, _, cx| surface.copy(cx)))
            .on_action(cx.listener(|surface, _: &SelectAll, _, cx| surface.select_all(cx)))
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |bounds, hitbox, window, cx| {
                        let pointer = hitbox.is_hovered(window).then(|| window.mouse_position());
                        let pointed = surface.update(cx, |surface, cx| {
                            if surface.holds_first_frame() {
                                return None;
                            }
                            surface.draw(bounds, pointer, window, cx);
                            surface.tell_change(cx);
                            surface.tell_seen(cx);
                            surface.last.pointed
                        });
                        if pointed.is_some() {
                            window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
                        }
                        let typing = surface.read(cx);
                        if typing.has_caret() {
                            let focus = typing.focus.clone();
                            let input = ElementInputHandler::new(bounds, surface.clone());
                            // A key that is held writes its letter again.
                            window.handle_input(&focus, zoom::repeating_input(input), cx);
                        }
                        select::follow_pointer(&surface, &hitbox, window);
                    },
                )
                .size_full(),
            )
    }
}
