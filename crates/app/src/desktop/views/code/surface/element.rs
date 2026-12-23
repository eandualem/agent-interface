//! One frame of the code: the rows in sight, from the top to the lower edge.

use agent_interface_code_text::{
    place::{Heights, Place},
    rows::{Hunk, Mode, Row, Rows},
};
use gpui::{
    App, Bounds, ContentMask, Pixels, ShapedLine, TextAlign, Window, fill, point, px, size,
};

use super::{
    Frame, Surface,
    lines::{Label, Lines, Side, width},
};
use crate::desktop::{
    components::{paint_thumbs, wash},
    design::{colors, tokens},
};

/// A row in sight, and its edges in pixels below the top of the view.
#[derive(Debug, PartialEq)]
pub(super) struct Placed {
    pub(super) row: Row,
    pub(super) top: f64,
    pub(super) bottom: f64,
}

/// The rows any of which is in the view, from the top.
pub(super) fn in_sight(
    rows: &Rows,
    place: Place,
    heights: Heights,
) -> impl Iterator<Item = Placed> {
    let (first, above) = place.at(rows, heights);
    let mut top = -above;
    (first..).map_while(move |row| {
        let row = rows.row(row).filter(|_| top < heights.view)?;
        let height = match row {
            Row::Fold(_) => heights.fold,
            _ => heights.row,
        };
        let placed = Placed {
            row,
            top,
            bottom: top + height,
        };
        top = placed.bottom;
        Some(placed)
    })
}

/// Whether lines were taken out right above a line, and none put in for them.
fn taken_out(changes: &[Hunk], line: usize) -> bool {
    changes
        .binary_search_by_key(&line, |change| change.current.start)
        .is_ok_and(|change| changes[change].current.is_empty())
}

impl Surface {
    pub(super) fn draw(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let (t, c) = (tokens(), colors());
        let kept = self.lines.take().filter(Lines::are_current);
        let mut lines = kept.unwrap_or_else(|| Lines::new(window));

        // The numbers of both texts fit, so the text stays where it is when
        // the file is shown the other way.
        let last = self.open.base().lines().max(self.open.text().lines());
        let digits = last.max(100).ilog10() + 1;
        let gutter = bounds.left() + lines.digit * digits as f32 + px(t.space.s12);
        let left = gutter + px(t.size.code_gutter);
        let text = Bounds::from_corners(
            point(left.min(bounds.right()), bounds.top()),
            bounds.bottom_right(),
        );

        // The columns say how long a line is that was never in sight. One that
        // was can be longer: after an edit, or in a font wider than thought.
        let shown = width(text.size.width);
        let past = f64::from(t.size.code_past);
        let furthest = |longest: f64| (longest + past - shown).max(0.0);
        lines.longest = lines.longest.max(self.widest as f64 * width(lines.advance));
        self.last = Frame {
            height: width(bounds.size.height),
            across: furthest(lines.longest),
        };
        let (heights, across) = (self.heights(), self.across.min(self.last.across));

        // Rows meet on whole pixels of the screen, or a line would show
        // between two washes.
        let scale = f64::from(window.scale_factor());
        let origin = width(bounds.top());
        let edge = |y: f64| px((((origin + y) * scale).round() / scale) as f32);

        let open = &self.open;
        let (rows, changes) = (open.rows(), open.rows().changes());
        let whole = rows.mode() == Mode::Whole;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for Placed { row, top, bottom } in in_sight(rows, *open.place(), heights) {
                let (top, bottom) = (edge(top), edge(bottom));
                let ground =
                    Bounds::from_corners(point(bounds.left(), top), point(bounds.right(), bottom));
                let mark = |y, width, height, colour| {
                    let origin = point(gutter + px(t.space.s6), y);
                    fill(Bounds::new(origin, size(px(width), height)), colour)
                };
                let bar = t.size.code_bar;
                let (side, line, sign) = match row {
                    Row::Fold(_) => {
                        window.paint_quad(fill(ground, wash(false)));
                        continue;
                    }
                    Row::Same { current, .. } => (Side::Current, current, None),
                    Row::Added { change, current } if whole => {
                        let new = changes[change].base.is_empty();
                        let colour = if new { c.ok } else { c.accent };
                        window.paint_quad(mark(top, bar, bottom - top, colour));
                        (Side::Current, current, None)
                    }
                    Row::Added { current, .. } => {
                        window.paint_quad(fill(ground, c.added_wash));
                        (Side::Current, current, Some(Label::Added))
                    }
                    Row::Removed { base, .. } => {
                        window.paint_quad(fill(ground, c.removed_wash));
                        (Side::Base, base, Some(Label::Removed))
                    }
                };
                if whole {
                    let mut taken = |y| {
                        window.paint_quad(mark(y, t.space.s8, px(bar), c.attention_text));
                    };
                    if taken_out(changes, line) {
                        taken(top);
                    }
                    let below = line + 1;
                    if below == open.text().lines() && taken_out(changes, below) {
                        taken(bottom - px(bar));
                    }
                }

                let height = bottom - top;
                let number = lines.label(Label::Number(line + 1), window);
                let x = gutter - number.width;
                paint(&number, x, top, height, window, cx);
                if let Some(sign) = sign {
                    let sign = lines.label(sign, window);
                    let x = gutter + (left - gutter - sign.width) / 2.0;
                    paint(&sign, x, top, height, window, cx);
                }

                let words = lines.line(open, side, line);
                if words.columns.width() == 0 {
                    continue;
                }
                let (mut piece, mut x) = lines.first(open, (side, line), &words, across, window);
                window.with_content_mask(Some(ContentMask { bounds: text }), |window| {
                    while piece < words.columns.pieces() && x < across + shown {
                        let shaped = lines.piece(open, (side, line, piece), &words, x, window);
                        let start = left + px((x - across) as f32);
                        for (x, part) in &shaped.parts {
                            paint(part, start + *x, top, height, window, cx);
                        }
                        x += shaped.width;
                        piece += 1;
                    }
                });
                let rest = words.columns.width() - words.columns.column(piece);
                lines.longest = lines.longest.max(x + rest as f64 * width(lines.advance));
            }
        });

        self.last.across = furthest(lines.longest);
        // Only the text goes sideways, so its thumb has no way over the
        // numbers. Down, both have the same edge.
        let (top, most) = open.place().scrolled(rows, heights);
        let pixels = |x: f64, y: f64| point(px(x as f32), px(y as f32));
        let (at, most) = (pixels(across, top), pixels(self.last.across, most));
        paint_thumbs(text, at, most, window);

        lines.end_frame();
        self.lines = Some(lines);
    }
}

fn paint(
    text: &ShapedLine,
    x: Pixels,
    y: Pixels,
    height: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    // It fails only where the system cannot draw a character, and the others
    // are still worth showing.
    let _ = text.paint(point(x, y), height, TextAlign::Left, None, window, cx);
}
