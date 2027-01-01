//! What is selected, and the pointer and the keys that select and scroll.
//!
//! A selection is in one of the two texts, and only what is in it is tinted. As
//! soon as it has a line of the current text, folded away or not, it is of that
//! text, and lines taken out in between are not part of it.

use std::{ops::Range, time::Instant};

use agent_interface_code_text::{
    columns::TAB,
    open::Open,
    rows::{Hunk, Row},
    text::Selection,
    wraps,
};
use gpui::{
    ClipboardItem, Context, DispatchPhase, Entity, Hitbox, Keystroke, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Window,
};

use super::{
    Frame, Heights, Surface,
    fold::{Button, is_drag},
    lines::{Side, Stretch, text, width},
};

/// How many columns a key scrolls sideways.
const ASIDE: usize = 2 * TAB;

/// Some bytes of one of the texts. Empty, it is a place.
type Part = (Side, Range<usize>);

/// Lines that are selected, counted from 1.
pub(in super::super) struct Lines {
    pub(in super::super) first: usize,
    pub(in super::super) last: usize,
    /// They were taken out, and are counted in the text before the changes.
    pub(in super::super) are_old: bool,
}

/// By what a selection grows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum By {
    Character,
    Word,
    Line,
}

/// A selection that is being made with the button held.
#[derive(Clone, Debug)]
pub(super) struct Drag {
    /// Where it was begun: always selected as a whole.
    from: Part,
    by: By,
    /// Where the pointer is.
    at: Point<Pixels>,
    /// What was pressed, as long as this can be a click on it. Nothing is
    /// selected until then.
    pub(super) button: Option<Button>,
    /// Where a line of the current text was pressed, as long as this can be a
    /// click that puts the caret there.
    pub(super) puts_caret: Option<Point<Pixels>>,
}

/// What two parts and all between them select.
#[derive(Debug, PartialEq)]
enum Selected {
    Current(Selection),
    /// Only lines taken out.
    Removed(Range<usize>),
}

/// The change that took a line out of the base text.
fn taken_out_by(changes: &[Hunk], line: usize) -> Option<&Hunk> {
    let change = changes.get(changes.partition_point(|change| change.base.end <= line))?;
    change.base.contains(&line).then_some(change)
}

/// Where a line taken out was in the current text: before the lines put in for
/// it.
fn place_of_removed(open: &Open, line: usize) -> usize {
    let change = taken_out_by(open.rows().changes(), line);
    let line = change.map_or(0, |change| change.current.start);
    open.text().start_of(line)
}

fn between(open: &Open, from: &Part, to: &Part) -> Selected {
    let changes = open.rows().changes();
    let removed_by = |(side, bytes): &Part| match side {
        Side::Base => taken_out_by(changes, open.base().line_of(bytes.start)),
        Side::Current => None,
    };
    let (first, last) = (removed_by(from), removed_by(to));
    if first.is_some() && first == last {
        let (from, to) = (&from.1, &to.1);
        return Selected::Removed(from.start.min(to.start)..from.end.max(to.end));
    }
    let current = |(side, bytes): &Part| match side {
        Side::Current => bytes.clone(),
        Side::Base => {
            let at = place_of_removed(open, open.base().line_of(bytes.start));
            at..at
        }
    };
    let (from, to) = (current(from), current(to));
    Selected::Current(if to.start < from.start {
        Selection {
            anchor: from.end,
            head: to.start,
        }
    } else {
        Selection {
            anchor: from.start,
            head: to.end.max(from.end),
        }
    })
}

impl Surface {
    /// The selected bytes of one of the texts.
    pub(super) fn selected(&self, side: Side) -> Range<usize> {
        match side {
            Side::Current => self.open.selection().bytes(),
            Side::Base => {
                let removed = self.removed.clone();
                removed.filter(|bytes| self.shows(bytes)).unwrap_or(0..0)
            }
        }
    }

    /// The lines that something is selected in. One that is selected as a whole ends
    /// before the next one, which is not among them.
    pub(in super::super) fn selected_lines(&self) -> Option<Lines> {
        let mut sides = [Side::Current, Side::Base].into_iter();
        let side = sides.find(|side| !self.selected(*side).is_empty())?;
        let (text, bytes) = (text(&self.open, side), self.selected(side));
        Some(Lines {
            first: text.line_of(bytes.start) + 1,
            last: text.line_of(bytes.end - 1) + 1,
            are_old: side == Side::Base,
        })
    }

    /// What a drag over the numbers of these lines does, counted from 1.
    #[cfg(test)]
    pub(in super::super) fn select_lines(
        &mut self,
        (first, last): (usize, usize),
        are_old: bool,
        cx: &mut Context<Self>,
    ) {
        let side = if are_old { Side::Base } else { Side::Current };
        let of = text(&self.open, side);
        let whole = |line: usize| (side, of.start_of(line - 1)..of.start_of(line));
        let selected = between(&self.open, &whole(first), &whole(last));
        self.select(selected, cx);
    }

    /// Whether some lines of the base text are still shown as taken out. An
    /// agent can put one back, and in the whole file none is shown.
    fn shows(&self, bytes: &Range<usize>) -> bool {
        let (rows, base) = (self.open.rows(), self.open.base());
        let first = base.line_of(bytes.start);
        let last = base.line_of(bytes.end.saturating_sub(1).max(bytes.start));
        let change = taken_out_by(rows.changes(), first);
        rows.row_of_removed(first).is_some() && change.is_some_and(|c| c.base.contains(&last))
    }

    /// What is under the pointer. Beside the lines in sight, it is the nearest
    /// place in sight. Right of where a line is broken, that is the end of the
    /// screen line, which has the same byte as the start of the next one: which
    /// of them is meant is said as well.
    fn part_at(
        &mut self,
        at: Point<Pixels>,
        by: By,
        window: &Window,
    ) -> Option<(Part, wraps::Side)> {
        let starts = |part| Some((part, wraps::Side::After));
        let (frame, heights) = (self.last, self.heights());
        let (open, lines) = (&self.open, self.lines.as_mut()?);
        let y = width(at.y - frame.text.top()).clamp(0.0, heights.view);
        let sight = open.sight(heights);
        let Some(shown) = sight.at(y) else {
            return starts((Side::Current, 0..0));
        };

        let (top, bottom) = (shown.top, shown.bottom());
        let (side, line) = match shown.on.clone() {
            Row::Same { current, .. } | Row::Added { current, .. } => (Side::Current, current),
            Row::Removed { base, .. } => (Side::Base, base),
            Row::Fold(hidden) => {
                let text = open.text();
                let (start, end) = (text.start_of(hidden.start), text.start_of(hidden.end));
                // Past its middle, the lines in it are selected as well.
                let bytes = match by {
                    By::Line => start..end,
                    _ if y < (top + bottom) / 2.0 => start..start,
                    _ => end..end,
                };
                return starts((Side::Current, bytes));
            }
        };
        let text = text(open, side);
        if by == By::Line {
            return starts((side, text.start_of(line)..text.start_of(line + 1)));
        }
        let bytes = shown.part.bytes.clone();
        let byte = if y < top {
            bytes.start
        } else if y > bottom {
            bytes.end
        } else {
            let stretch = Stretch::new(side, line, shown);
            // Only as far as it is in sight, where everything is shaped.
            let across = self.across.min(frame.across);
            let shown = (width(frame.text.size.width) - 1.0).max(0.0);
            let x = width(at.x - frame.text.left()).clamp(0.0, shown);
            bytes.start + lines.byte_at(open, stretch, across + x, window)
        };
        let is_break = byte == bytes.end && !shown.ends_line();
        match by {
            // The word in front of the break, not the one that goes on below.
            By::Word if is_break => {
                let words = text.slice(bytes.clone()).trim_end().len();
                starts((side, text.word(bytes.start + words.saturating_sub(1))))
            }
            By::Word => starts((side, text.word(byte))),
            // A line taken out has no cursor.
            _ if is_break && side == Side::Current => {
                Some(((side, byte..byte), wraps::Side::Before))
            }
            _ => starts((side, byte..byte)),
        }
    }

    /// Whether a click there is on the current text, or below it.
    fn is_text_at(&self, at: Point<Pixels>) -> bool {
        let sight = self.sight();
        let line = sight.at(width(at.y - self.last.text.top()));
        line.is_none_or(|line| matches!(line.on, Row::Same { .. } | Row::Added { .. }))
    }

    pub(super) fn press(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        if event.position.y >= self.last.text.bottom() {
            // On the strip of the thumb that goes sideways.
            return;
        }
        let by = match event.click_count {
            _ if event.position.x < self.last.numbers => By::Line,
            0 | 1 => By::Character,
            2 => By::Word,
            _ => By::Line,
        };
        let button = self.button_at(event.position);
        let is_back = matches!(button, Some(Button::Back(_)));
        if (is_back || button == Some(Button::Next)) && event.click_count > 1 {
            // The first click of these has asked for the next file, and this
            // may be the row in that one. Or it has put a change back, and the
            // next one can have come under the pointer.
            return;
        }
        (self.drag, self.wanted) = (None, None);
        self.touched += 1;
        if let Some((from, side)) = self.part_at(event.position, by, window) {
            let mut pressed = from.clone();
            if button.is_some() {
                pressed.1.end = pressed.1.start;
            }
            if is_back {
                // It selects nothing, and what was selected stays until it acts.
                self.mark(None);
            } else {
                self.select(between(&self.open, &pressed, &pressed), cx);
                self.open.set_side(side);
            }
            let is_text = by == By::Character && button.is_none();
            let is_text = is_text && self.is_text_at(event.position);
            self.drag = Some(Drag {
                from,
                by,
                at: event.position,
                button,
                puts_caret: is_text.then_some(event.position),
            });
        }
    }

    fn drag(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Released where nobody told us, such as over another program.
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
        }
        if let Some(drag) = &mut self.drag {
            if drag.button.is_some() && !is_drag(drag.at, event.position) {
                return;
            }
            drag.button = None;
            let is_click = |from: &Point<Pixels>| !is_drag(*from, event.position);
            drag.puts_caret = drag.puts_caret.filter(is_click);
            drag.at = event.position;
            self.reach(window, cx);
            self.go_on_past_edge(window, cx);
        }
    }

    /// Select as far as the pointer is, if a selection is being made.
    pub(super) fn reach(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(Drag {
            from,
            by,
            at,
            button: None,
            ..
        }) = self.drag.clone()
        else {
            return;
        };
        if let Some((to, side)) = self.part_at(at, by, window) {
            self.select(between(&self.open, &from, &to), cx);
            self.open.set_side(side);
        }
    }

    /// How far the pointer is held past an edge, to the right and down, where
    /// there is more to scroll to.
    fn past_edge(&self) -> (f64, f64) {
        let Some(Drag { by, at, .. }) = self.drag else {
            return (0.0, 0.0);
        };
        let past = |at: f64, end: f64, scrolled: f64, most: f64| {
            if at < 0.0 && scrolled > 0.0 {
                at
            } else if at > end && scrolled < most {
                at - end
            } else {
                0.0
            }
        };
        let Frame { text, across, .. } = self.last;
        let (at, heights) = (at - text.origin, self.heights());
        let (top, most) = self.open.place().scrolled(&self.walk());
        (
            match by {
                // Whole lines are selected beside the text.
                By::Line => 0.0,
                _ => past(width(at.x), width(text.size.width), self.across, across),
            },
            past(width(at.y), heights.view, top, most),
        )
    }

    /// Scroll on with the next frame if the pointer is held past an edge.
    fn go_on_past_edge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.past_edge.is_none() && self.past_edge() != (0.0, 0.0) {
            self.past_edge = Some(Instant::now());
            cx.on_next_frame(window, Self::scroll_past_edge);
        }
    }

    fn scroll_past_edge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(since) = self.past_edge.take() else {
            return;
        };
        // Out of sight or behind another window, nobody tells us of a release.
        if !self.drawn || !window.is_window_active() {
            self.drag = None;
            return;
        }
        // After a frame that took long, it does not jump.
        let seconds = since.elapsed().as_secs_f64().min(0.05);
        let Heights { row, view, .. } = self.heights();
        // The further out, the faster: from four rows a second on.
        let step = |past: f64| match past {
            0.0 => 0.0,
            _ => (past.clamp(-view, view) * 12.0 + past.signum() * 4.0 * row) * seconds,
        };
        let (across, down) = self.past_edge();
        let before = (self.across, *self.open.place());
        self.across = (self.across + step(across)).clamp(0.0, self.last.across);
        self.scroll(step(down), cx);
        // Where nothing moves any more, no other frame is asked for.
        if before != (self.across, *self.open.place()) {
            self.drawn = false;
            cx.notify();
            self.reach(window, cx);
            self.go_on_past_edge(window, cx);
        }
    }

    fn select(&mut self, selected: Selected, cx: &mut Context<Self>) {
        let (selection, removed) = match selected {
            Selected::Current(selection) => (selection, None),
            Selected::Removed(bytes) => {
                let line = self.open.base().line_of(bytes.start);
                let at = place_of_removed(&self.open, line);
                let nothing = Selection {
                    anchor: at,
                    head: at,
                };
                (nothing, Some(bytes).filter(|bytes| !bytes.is_empty()))
            }
        };
        if (selection, &removed) != (self.open.selection(), &self.removed) {
            cx.notify();
        }
        let heights = self.heights();
        self.open.select(heights, selection);
        self.removed = removed;
        self.leave_put_back();
        self.mark(None);
    }

    /// The whole file, also what is folded away.
    pub(super) fn select_all(&mut self, cx: &mut Context<Self>) {
        self.drag = None;
        self.touched += 1;
        self.select(
            Selected::Current(Selection {
                anchor: 0,
                head: self.open.text().end(),
            }),
            cx,
        );
    }

    /// Put what is selected on the clipboard, byte for byte as the file has it.
    pub(super) fn copy(&self, cx: &mut Context<Self>) {
        for side in [Side::Current, Side::Base] {
            let bytes = self.selected(side);
            if !bytes.is_empty() {
                let text = text(&self.open, side).slice(bytes).into_owned();
                return cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    /// Go on with a selection after the file has changed under it. `version`
    /// is that of the text before.
    pub(super) fn follow_drag(&mut self, version: u64) {
        let Some(Drag { from, .. }) = &mut self.drag else {
            return;
        };
        match from.0 {
            // The selection was moved along, and its start with it.
            Side::Current if self.open.text().version() != version => {
                let anchor = self.open.selection().anchor;
                from.1 = anchor..anchor;
            }
            Side::Current => {}
            Side::Base => {
                let line = self.open.base().line_of(from.1.start);
                if self.open.rows().row_of_removed(line).is_none() {
                    self.drag = None;
                }
            }
        }
    }

    /// Lines taken out are selected no more, as the base is to be another one.
    pub(super) fn forget_removed(&mut self) {
        self.removed = None;
        self.drag.take_if(|drag| drag.from.0 == Side::Base);
    }

    /// Whether the key does something for a reader.
    pub(in super::super) fn key(&mut self, key: &Keystroke, cx: &mut Context<Self>) -> bool {
        let mods = key.modifiers;
        let command = if cfg!(target_os = "macos") {
            mods.platform && !mods.control
        } else {
            mods.control && !mods.platform
        };
        if command && !mods.alt && !mods.shift {
            match key.key.as_str() {
                "a" => self.select_all(cx),
                "c" => self.copy(cx),
                // What was typed before the caret was put away.
                "s" if self.saving.is_unsaved() => self.save(cx),
                _ => return false,
            }
            return true;
        }
        if mods.control || mods.alt || mods.platform {
            return false;
        }
        if key.key == "f7" {
            if mods.shift {
                self.previous_change(cx);
            } else {
                self.next_change(cx);
            }
            return true;
        }
        if mods.shift && key.key != "space" {
            return false;
        }
        if let "left" | "right" = key.key.as_str() {
            let advance = self.lines.as_ref().map(|lines| width(lines.advance));
            let by = ASIDE as f64 * advance.unwrap_or(0.0);
            self.scroll_across(if key.key == "left" { -by } else { by }, cx);
            return true;
        }
        let (row, view) = (self.heights().row, self.heights().view);
        // One row of the page before stays in sight.
        let page = (view - row).max(row);
        self.scroll(
            match key.key.as_str() {
                "up" => -row,
                "down" => row,
                "space" if mods.shift => -page,
                "pageup" => -page,
                "pagedown" | "space" => page,
                "home" => f64::NEG_INFINITY,
                "end" => f64::INFINITY,
                _ => return false,
            },
            cx,
        );
        true
    }
}

/// Follow the pointer wherever it goes while a selection is made. Always, so
/// that a press and its release before the next frame are both heard.
pub(super) fn follow_pointer(surface: &Entity<Surface>, over: &Hitbox, window: &mut Window) {
    let (moving, code) = (surface.downgrade(), over.clone());
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture {
            let pointer = code.is_hovered(window).then_some(event.position);
            let _ = moving.update(cx, |surface, cx| {
                surface.drag(event, window, cx);
                surface.point(pointer, cx);
            });
        }
    });
    let (released, code) = (surface.downgrade(), over.clone());
    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
            let pointer = code.is_hovered(window).then_some(event.position);
            let _ = released.update(cx, |surface, cx| {
                surface.release(pointer, window, cx);
                surface.point(pointer, cx);
            });
        }
    });
}

/// The part of a line that is selected, from the start of the line, and whether
/// the selection goes on past its end.
pub(super) fn part_of(
    line: &Range<usize>,
    selected: &Range<usize>,
) -> Option<(Range<usize>, bool)> {
    let part = selected.start.max(line.start)..selected.end.min(line.end);
    let goes_on = selected.end > line.end;
    (part.start < part.end || goes_on && part.start == part.end)
        .then(|| (part.start - line.start..part.end - line.start, goes_on))
}
