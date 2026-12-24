//! A file as its screen lines, one below the other.
//!
//! How many screen lines a line takes is only known once it was broken, and
//! nobody breaks all of a file to draw a part of it. So everything here starts
//! at a screen line that is known and goes on from it, up or down, and costs
//! as much as what it passes.

use std::ops::Range;

use crate::{
    place::{Heights, most, split, top_of},
    rows::{Row, Rows},
    text::Text,
    wraps::{Room, Side, screen_line_of, screen_lines},
};

mod basis;
mod end;
pub mod sight;

pub(crate) use end::End;

/// The views that one step passes at most. Nobody sees what a longer one goes
/// past.
const FAR: f64 = 8.0;

/// The screen lines of a file.
#[derive(Clone, Copy, Debug)]
pub struct Walk<'a> {
    /// Which line stands on which row.
    pub rows: &'a Rows,
    /// The text that the lines taken out are of.
    pub base: &'a Text,
    /// The text that all other lines are of.
    pub text: &'a Text,
    /// `None` where no line is broken.
    pub room: Option<&'a Room>,
    /// How high everything is.
    pub heights: Heights,
    /// The last place, if it is kept from one walk to the next.
    pub(crate) end: Option<&'a End>,
}

/// One screen line.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// The row it is a part of.
    pub row: usize,
    /// What stands on it, in the text its line is of. Nothing for a fold.
    pub bytes: Range<usize>,
    /// In pixels.
    pub height: f64,
}

/// Where the upper edge of a view is.
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    /// The screen line at the edge.
    pub part: Part,
    /// The pixels of it above the edge. Less than 0 where the space above the
    /// first one is in sight.
    pub above: f64,
}

impl Walk<'_> {
    /// The screen line that holds a byte of the line on a row.
    pub fn part(&self, row: usize, byte: usize, side: Side) -> Part {
        let line = self.line(row);
        Part {
            row,
            bytes: line.text.map_or(0..0, |text| {
                let byte = byte.clamp(line.bytes.start, line.bytes.end);
                screen_line_of(text, self.room, &line.bytes, byte, side)
            }),
            height: line.height,
        }
    }

    /// A screen line and all those below it.
    pub fn down(&self, from: Part) -> impl Iterator<Item = Part> {
        self.down_with_lines(from).map(|(part, _)| part)
    }

    /// The same, each with the line it is a part of.
    pub(crate) fn down_with_lines(&self, from: Part) -> impl Iterator<Item = (Part, Line<'_>)> {
        let mut row = from.row;
        let mut line = self.line(row);
        let mut parts = self.parts(&line, from.bytes.start, Side::After);
        let mut next = parts.partition_point(|part| part.start < from.bytes.start);
        std::iter::from_fn(move || {
            if next == parts.len() {
                let mut start = parts.last()?.end;
                if start == line.bytes.end {
                    if row + 1 >= self.rows.count_rows() {
                        return None;
                    }
                    row += 1;
                    line = self.line(row);
                    start = line.bytes.start;
                }
                parts = self.parts(&line, start, Side::After);
                next = 0;
            }
            next += 1;
            let part = Part {
                row,
                bytes: parts[next - 1].clone(),
                height: line.height,
            };
            Some((part, line.clone()))
        })
    }

    /// The screen lines above one, the nearest first.
    pub fn up(&self, from: Part) -> impl Iterator<Item = Part> {
        let mut row = from.row;
        let mut line = self.line(row);
        let mut parts = self.parts(&line, from.bytes.start, Side::After);
        let mut left = parts.partition_point(|part| part.start < from.bytes.start);
        std::iter::from_fn(move || {
            if left == 0 {
                let mut end = parts.first()?.start;
                if end == line.bytes.start {
                    row = row.checked_sub(1)?;
                    line = self.line(row);
                    end = line.bytes.end;
                }
                parts = self.parts(&line, end, Side::Before);
                left = parts.len();
            }
            left -= 1;
            Some(Part {
                row,
                bytes: parts[left].clone(),
                height: line.height,
            })
        })
    }

    /// The first place, with the space above the text in sight. `None` in a
    /// file without a row.
    pub fn first(&self) -> Option<Spot> {
        (self.rows.count_rows() > 0).then(|| Spot {
            part: self.part(0, 0, Side::After),
            above: -self.heights.head,
        })
    }

    /// The last place. A text that fits in the view has only the first one.
    pub fn last(&self) -> Option<Spot> {
        let first = self.first()?;
        Some(self.scrolled(first, f64::INFINITY))
    }

    /// The last place where lines are broken, as it was found before if nothing
    /// is another one since.
    fn end(&self) -> Option<Spot> {
        match self.end {
            Some(end) => end.of(self),
            None => self.searched(),
        }
    }

    /// The last place, found from the end up.
    fn searched(&self) -> Option<Spot> {
        let Heights {
            head,
            below,
            foot,
            view,
            ..
        } = self.heights;
        let row = self.rows.count_rows().checked_sub(1)?;
        let part = self.part(row, usize::MAX, Side::After);
        let mut height = below + part.height;
        let mut up = self.up(part.clone());
        while height < view + foot {
            let Some(above) = up.next() else {
                let over = (height + head - view).max(0.0);
                if over < foot {
                    return Some(self.moved(self.first()?, 2.0 * over));
                }
                break;
            };
            height += above.height;
        }
        let above = part.height;
        Some(self.moved(Spot { part, above }, below + foot - view))
    }

    /// Scroll by some pixels, down if positive, but not past an end. To go to
    /// one, scroll by infinity: where lines are broken, no other step is longer
    /// than some views.
    ///
    /// Where no line is broken, the heights of the rows add up to every place,
    /// and nothing is walked. Only the room says so, and only here: what `rows`
    /// counted can be older than the text.
    pub fn scrolled(&self, from: Spot, pixels: f64) -> Spot {
        if self.room.is_none() {
            let top = top_of(self.rows, self.heights, from.part.row) + from.above + pixels;
            let top = top.clamp(0.0, most(self.rows, self.heights));
            let (row, above) = split(self.rows, self.heights, top);
            let part = self.part(row, 0, Side::After);
            return Spot { part, above };
        }
        if pixels.is_infinite() {
            let end = if pixels > 0.0 {
                self.end()
            } else {
                self.first()
            };
            return end.unwrap_or(from);
        }
        let far = FAR * self.heights.view;
        let to = self.moved(from, pixels.clamp(-far, far));
        let below = self.rows.count_rows().saturating_sub(to.part.row + 1);
        let least = self.heights.row.min(self.heights.fold);
        if below as f64 * least >= self.heights.view {
            return to;
        }
        let order = |spot: &Spot| (spot.part.row, spot.part.bytes.start, spot.above);
        match self.end() {
            Some(last) if order(&last) < order(&to) => last,
            _ => to,
        }
    }

    /// The same place, by the screen line that is at the edge now, or the last
    /// place where it is past that.
    pub fn held(&self, spot: Spot) -> Spot {
        self.scrolled(spot, 0.0)
    }

    /// The place some pixels further down. Past the last screen line, it stays
    /// on that one.
    fn moved(&self, from: Spot, pixels: f64) -> Spot {
        let Spot { mut part, above } = from;
        let mut above = above + pixels;
        if above < 0.0 {
            let mut up = self.up(part.clone());
            while above < 0.0 {
                let Some(next) = up.next() else {
                    above = above.max(-self.heights.head);
                    break;
                };
                part = next;
                above += part.height;
            }
        } else if above >= part.height {
            let mut down = self.down(part.clone()).skip(1);
            while above >= part.height
                && let Some(next) = down.next()
            {
                above -= part.height;
                part = next;
            }
        }
        Spot { part, above }
    }

    fn parts(&self, line: &Line, byte: usize, side: Side) -> Vec<Range<usize>> {
        match line.text {
            Some(text) => screen_lines(text, self.room, &line.bytes, byte, side),
            None => vec![Range::default()],
        }
    }

    /// The bytes of the line on a row, in the text it is of. None for a fold.
    pub(crate) fn bytes(&self, row: usize) -> Range<usize> {
        self.line(row).bytes
    }

    pub(crate) fn line(&self, row: usize) -> Line<'_> {
        let nothing = |on, height| Line {
            on,
            text: None,
            bytes: 0..0,
            height,
        };
        let on = self.rows.row(row);
        let (text, line) = match on {
            Some(Row::Same { current, .. } | Row::Added { current, .. }) => (self.text, current),
            Some(Row::Removed { base, .. }) => (self.base, base),
            Some(Row::Fold(_)) => return nothing(on, self.heights.fold),
            // A cursor can stand below the last line feed, as on a line.
            None => return nothing(on, self.heights.row),
        };
        Line {
            on,
            text: Some(text),
            bytes: text.line(line),
            height: self.heights.row,
        }
    }
}

/// What stands on a row.
#[derive(Clone)]
pub(crate) struct Line<'a> {
    /// `None` where there is no row.
    pub(crate) on: Option<Row>,
    /// `None` for a fold, and where there is no row.
    text: Option<&'a Text>,
    /// All of its line.
    pub(crate) bytes: Range<usize>,
    /// Of each of its screen lines.
    height: f64,
}

#[cfg(test)]
mod tests;
