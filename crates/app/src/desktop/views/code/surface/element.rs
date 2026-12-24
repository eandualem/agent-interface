//! One frame of the code: the rows in sight, from the top to the lower edge.

use std::{ops::Range, rc::Rc};

use agent_interface_code_text::{
    open::Open,
    rows::{Hunk, Mode, Row},
};
use gpui::{
    App, Bounds, ContentMask, Context, Pixels, Point, ShapedLine, TextAlign, Window, fill, point,
    px, size,
};

use super::{
    Frame, Surface, back,
    fold::{self, Button},
    lines::{Label, Lines, Piece, Side, Stretch, text as text_of, width},
    next,
    select::part_of,
};
use crate::desktop::{
    components::{has_thumb, paint_thumbs, wash},
    design::{colors, tokens},
    views::reading::look,
};

/// Whether lines were taken out right above a line, and none put in for them.
fn taken_out(changes: &[Hunk], line: usize) -> bool {
    changes
        .binary_search_by_key(&line, |change| change.current.start)
        .is_ok_and(|change| changes[change].current.is_empty())
}

impl Surface {
    /// Draw what is in sight. `pointer` is where it is if it is over the code.
    pub(super) fn draw(
        &mut self,
        bounds: Bounds<Pixels>,
        pointer: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (t, c) = (tokens(), colors());
        let kept = self.lines.take().filter(Lines::are_current);
        let mut lines = kept.unwrap_or_else(|| Lines::new(window));
        #[cfg(test)]
        lines.drawn.clear();

        // The numbers of both texts fit, so the text stays where it is when
        // the file is shown the other way.
        let last = self.open.base().lines().max(self.open.text().lines());
        let digits = last.max(100).ilog10() + 1;
        // Rows meet on whole pixels of the screen, or a line would show
        // between two washes, and text starts on one.
        let scale = f64::from(window.scale_factor());
        let whole = |at: f64| (at * scale).round() / scale;
        let numbers = bounds.left() + lines.digit * digits as f32 + px(t.space.s12);
        let gutter = px(whole(width(numbers)) as f32);
        let left = px(whole(width(gutter + px(t.size.code_gutter))) as f32);
        let mut text = Bounds::from_corners(
            point(left.min(bounds.right()), bounds.top()),
            bounds.bottom_right(),
        );

        // The columns say how long a line is that was never in sight. One that
        // was can be longer: after an edit, or in a font wider than thought.
        let shown = width(text.size.width);
        let past = f64::from(t.size.code_past);
        // Lines that are broken to fit have no way sideways. One that is drawn a
        // little wider than it was measured runs into the space on the right.
        let is_wrapped = self.fit(shown - past, &lines, cx);
        let furthest = |longest: f64| match is_wrapped {
            true => 0.0,
            false => (longest + past - shown).max(0.0),
        };
        let mut ends = self.widest as f64 * width(lines.advance);
        lines.longest = lines.longest.max(ends);
        // The thumb that goes sideways has a strip of its own, or it would lie
        // on the last row.
        let (pane, mut bounds) = (text, bounds);
        let has_strip = has_thumb(px(furthest(lines.longest) as f32));
        if has_strip {
            let strip = px(t.size.scroll_thumb + t.space.s4).min(bounds.size.height);
            bounds.size.height -= strip;
            text.size.height -= strip;
        }
        let before = self.last;
        self.last = Frame {
            text,
            numbers: gutter,
            across: furthest(lines.longest),
            ..Frame::default()
        };
        self.go_to_wanted();
        self.follow_caret(&mut lines, window);
        self.place_back(&before, pointer, &lines, window);
        self.last.pointed = self.pointed(pointer);
        let (heights, across) = (self.heights(), self.across.min(self.last.across));

        let origin = width(bounds.top());
        let edge = |y: f64| px(whole(origin + y) as f32);
        // Where the lines start, which can be far to the left of the view.
        let start_of_lines = whole(width(left) - across);
        let at = |x: f64| px((start_of_lines + x) as f32);

        let open = &self.open;
        let (rows, changes) = (open.rows(), open.rows().changes());
        let whole = rows.mode() == Mode::Whole;
        let (removed, selected) = (self.selected(Side::Base), self.selected(Side::Current));
        let tint = look().selection;
        // The screen line and the byte that the caret is at.
        let caret = self.has_caret().then(|| self.caret_part());
        let (head, composing) = (open.selection().head, self.marked());
        let has_keys = self.focus.is_focused(window) && window.is_window_active();
        let thin = px(t.size.caret);
        let mut typed_at = None;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for screen_line in &open.sight(heights).lines {
                let (top, bottom) = (edge(screen_line.top), edge(screen_line.bottom()));
                let ground =
                    Bounds::from_corners(point(bounds.left(), top), point(bounds.right(), bottom));
                let mark = |y, width, height, colour| {
                    let origin = point(gutter + px(t.space.s6), y);
                    fill(Bounds::new(origin, size(px(width), height)), colour)
                };
                let bar = t.size.code_bar;
                let (side, line, sign, change) = match screen_line.on.clone() {
                    Row::Fold(hidden) => {
                        let pointed = self.last.pointed == Some(Button::Fold(hidden.start));
                        window.paint_quad(fill(ground, wash(pointed)));
                        // What is hidden is copied too, so it is to be seen.
                        let text = open.text();
                        if !selected.is_empty()
                            && text.start_of(hidden.start) < selected.end
                            && selected.start < text.start_of(hidden.end)
                        {
                            window.paint_quad(fill(ground, tint));
                        }
                        // The one that goes on after the fold: a name above it
                        // can have ended in there.
                        let name = open.colours().and_then(|colours| {
                            let name = colours.around(hidden.end)?;
                            Some(colours.text_of(name))
                        });
                        let words = (hidden.len(), name.as_deref());
                        fold::draw(ground, words, pointed, &lines, window, cx);
                        continue;
                    }
                    Row::Same { current, .. } => (Side::Current, current, None, None),
                    Row::Added { change, current } if whole => {
                        let new = changes[change].base.is_empty();
                        let colour = if new { c.ok } else { c.accent };
                        window.paint_quad(mark(top, bar, bottom - top, colour));
                        (Side::Current, current, None, None)
                    }
                    Row::Added { change, current } => {
                        window.paint_quad(fill(ground, c.added_wash));
                        (Side::Current, current, Some(Label::Added), Some(change))
                    }
                    Row::Removed { change, base } => {
                        window.paint_quad(fill(ground, c.removed_wash));
                        (Side::Base, base, Some(Label::Removed), Some(change))
                    }
                };
                if whole {
                    let mut taken = |y| {
                        window.paint_quad(mark(y, t.space.s8, px(bar), c.attention_text));
                    };
                    if screen_line.starts_line() && taken_out(changes, line) {
                        taken(top);
                    }
                    let below = line + 1;
                    if screen_line.ends_line()
                        && below == open.text().lines()
                        && taken_out(changes, below)
                    {
                        taken(bottom - px(bar));
                    }
                }

                let letters = baseline(&lines.letter, top, bottom - top, window);
                if screen_line.starts_line() {
                    let number = lines.label(Label::Number(line + 1), window);
                    let x = gutter - number.width;
                    paint(&number, x, letters, window, cx);
                    if let Some(sign) = sign {
                        let sign = lines.label(sign, window);
                        let x = gutter + (left - gutter - sign.width) / 2.0;
                        paint(&sign, x, letters, window, cx);
                    }
                }

                let stretch = Stretch::new(side, line, screen_line);
                let words = lines.line(open, stretch);
                // An empty line has no pieces, but its end can be selected.
                let count = match words.columns.width() {
                    0 => 0,
                    _ => words.columns.pieces(),
                };
                let (mut piece, mut x) = match count {
                    0 => (0, 0.0),
                    _ => lines.first(open, stretch, &words, across, window),
                };
                let mut pieces = Vec::new();
                while piece < count && x < across + shown {
                    let shaped = lines.piece(open, (stretch, piece), &words, x, window);
                    let start = x;
                    x += shaped.width;
                    let byte = stretch.before + words.columns.bytes(piece).start;
                    pieces.push((start, byte, shaped));
                    piece += 1;
                }
                #[cfg(test)]
                lines.drawn.push(match (pieces.first(), pieces.last()) {
                    (Some((_, first, _)), Some((_, last, piece))) => {
                        let start = screen_line.line.start;
                        start + first..start + last + piece.length
                    }
                    _ => stretch.start..stretch.start,
                });
                let marks = change.map_or_else(Vec::new, |change| {
                    marked(open, &mut lines, change, stretch, &pieces)
                });
                let strong = match side {
                    Side::Base => c.removed_strong,
                    Side::Current => c.added_strong,
                };
                let selected = match side {
                    Side::Base => &removed,
                    Side::Current => &selected,
                };
                let part = (!selected.is_empty())
                    .then(|| part_of(&screen_line.line, selected))
                    .flatten();
                let caret = caret.as_ref().filter(|part| **part == screen_line.part);
                let caret = caret.and_then(|_| match count {
                    0 => Some(0.0),
                    _ => x_at(&pieces, head - screen_line.line.start),
                });
                let composed = composing.as_ref().filter(|_| side == Side::Current);
                let composed = composed.and_then(|composed| {
                    let (part, _) = part_of(&screen_line.line, composed)?;
                    tinted(&pieces, &part, None)
                });
                if let Some(x) = composed.map(|(from, _)| from).or(caret) {
                    let place = Bounds::new(point(at(x), top), size(thin, bottom - top));
                    typed_at.get_or_insert(place);
                }
                window.with_content_mask(Some(ContentMask { bounds: text }), |window| {
                    let inset = px(t.space.s2);
                    for (from, to) in marks {
                        let corners = (point(at(from), top + inset), point(at(to), bottom - inset));
                        let ground = Bounds::from_corners(corners.0, corners.1);
                        window.paint_quad(fill(ground, strong).corner_radii(inset));
                    }
                    if let Some((part, goes_on)) = part {
                        let end = (goes_on && screen_line.ends_line() && piece == count)
                            .then(|| (x, x + width(lines.advance) / 2.0));
                        if let Some((from, to)) = tinted(&pieces, &part, end) {
                            let corners = (point(at(from), top), point(at(to), bottom));
                            let ground = Bounds::from_corners(corners.0, corners.1);
                            window.paint_quad(fill(ground, tint));
                        }
                    }
                    for (x, _, shaped) in &pieces {
                        for (within, part) in &shaped.parts {
                            paint(part, at(*x) + *within, letters, window, cx);
                        }
                    }
                    if let Some((from, to)) = composed {
                        let corners = (point(at(from), bottom - thin), point(at(to), bottom));
                        let line = Bounds::from_corners(corners.0, corners.1);
                        window.paint_quad(fill(line, c.accent));
                    }
                    if let Some(x) = caret.filter(|_| has_keys) {
                        let place = Bounds::new(point(at(x), top), size(thin, bottom - top));
                        window.paint_quad(fill(place, c.accent));
                    }
                });
                ends = ends.max(x + lines.rest(&words, piece));
            }
            // Below the last line feed, and in an empty text, it is on no row.
            if caret.is_some_and(|part| part.row >= rows.count_rows())
                && let Some(end) = open.sight(heights).end
            {
                let height = edge(end + heights.row) - edge(end);
                let place = Bounds::new(point(at(0.0), edge(end)), size(thin, height));
                typed_at = Some(place);
                if has_keys {
                    let mask = Some(ContentMask { bounds: text });
                    window.with_content_mask(mask, |window| {
                        window.paint_quad(fill(place, c.accent));
                    });
                }
            }
            if let Some((next, row)) = self.leads_on().zip(self.next_row())
                && row.start < heights.view
            {
                let ground = Bounds::from_corners(
                    point(bounds.left(), edge(row.start)),
                    point(bounds.right(), edge(row.end)),
                );
                let pointed = self.last.pointed == Some(Button::Next);
                next::draw(ground, next, pointed, &lines, window, cx);
            }
            if let Some(place) = self.last.back {
                let pointed = matches!(self.last.pointed, Some(Button::Back(_)));
                back::draw(place, pointed, &lines, window, cx);
            }
        });

        // Lines in sight count as they are drawn, which can be more than their
        // columns say, or someone who reads the end of one would be moved.
        lines.longest = if std::mem::take(&mut lines.measured) {
            ends
        } else {
            lines.longest.max(ends)
        };
        self.last.across = furthest(lines.longest);
        self.last.typed_at = typed_at;
        let needs_strip = has_thumb(px(self.last.across as f32));
        if across != self.across.min(self.last.across) || has_strip != needs_strip {
            // Now that the end is known, the text belongs elsewhere. A frame
            // cannot ask for another one before it is done.
            let surface = cx.entity_id();
            cx.defer(move |cx| cx.notify(surface));
        }
        #[cfg(test)]
        {
            lines.across = across;
        }
        // Only the text goes sideways, so its thumb has no way over the
        // numbers. Down, both have the same edge.
        let (top, most) = open.place().scrolled(&open.walk(heights));
        let pixels = |x: f64, y: f64| point(px(x as f32), px(y as f32));
        let (at, most) = (pixels(across, top), pixels(self.last.across, most));
        paint_thumbs(pane, at, most, window);

        lines.end_frame();
        self.lines = Some(lines);
        self.drawn = true;
    }
}

/// From where to where the selected part of a line reaches, of the pieces in
/// sight: where each starts, in pixels and in bytes of the line. `end` is what
/// is tinted for the end of the line, if that is selected and in sight.
fn tinted(
    pieces: &[(f64, usize, Rc<Piece>)],
    part: &Range<usize>,
    end: Option<(f64, f64)>,
) -> Option<(f64, f64)> {
    pieces
        .iter()
        .filter_map(|(x, byte, piece)| {
            let start = part.start.max(*byte) - byte;
            let end = part.end.min(byte + piece.length).checked_sub(*byte)?;
            // Text that runs from the right has its start on that side.
            let (one, other) = (x + piece.x_of(start), x + piece.x_of(end));
            (start < end).then(|| (one.min(other), one.max(other)))
        })
        .chain(end)
        .reduce(|(from, to), (one, other)| (from.min(one), to.max(other)))
}

/// Where a byte of a line stands, if one of the pieces in sight holds it or ends
/// there.
fn x_at(pieces: &[(f64, usize, Rc<Piece>)], byte: usize) -> Option<f64> {
    pieces.iter().find_map(|(x, start, piece)| {
        let within = byte.checked_sub(*start)?;
        (within <= piece.length).then(|| x + piece.x_of(within))
    })
}

/// From where to where the changed words of a stretch reach, of the pieces in
/// sight.
pub(super) fn marked(
    open: &Open,
    lines: &mut Lines,
    change: usize,
    Stretch { side, line, .. }: Stretch,
    pieces: &[(f64, usize, Rc<Piece>)],
) -> Vec<(f64, f64)> {
    let (Some((_, first, _)), Some((_, last, piece))) = (pieces.first(), pieces.last()) else {
        return Vec::new();
    };
    let (all, change) = (lines.changed(open, change), &open.rows().changes()[change]);
    let (words, top) = match side {
        Side::Base => (&all.removed, change.base.start),
        Side::Current => (&all.added, change.current.start),
    };
    // They are counted from the first line of the change.
    let text = text_of(open, side);
    let start = text.start_of(line) - text.start_of(top);
    let shown = start + first..start + last + piece.length;
    let next = words.partition_point(|word| word.end <= shown.start);
    words[next..]
        .iter()
        .take_while(|word| word.start < shown.end)
        .filter_map(|word| tinted(pieces, &(word.start - start..word.end - start), None))
        .collect()
}

/// Where the letters of a row stand: those of `text` in the middle of it, on a
/// whole pixel of the screen.
pub(super) fn baseline(text: &ShapedLine, top: Pixels, height: Pixels, window: &Window) -> Pixels {
    let scale = window.scale_factor();
    let middle = f32::from(top + (height + text.ascent - text.descent) / 2.0);
    px((middle * scale).round() / scale)
}

/// Paint a text whose letters stand on `baseline`. In a row it would else be
/// centred by itself, and a smaller one or one of another font stand higher or
/// lower than what is beside it.
pub(super) fn paint(
    text: &ShapedLine,
    x: Pixels,
    baseline: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let (origin, height) = (point(x, baseline - text.ascent), text.ascent + text.descent);
    // It fails only where the system cannot draw a character, and the others
    // are still worth showing.
    let _ = text.paint(origin, height, TextAlign::Left, None, window, cx);
}
