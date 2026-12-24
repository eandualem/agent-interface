//! What is in the view.
//!
//! A frame is drawn from this, and whoever asks what is under the pointer,
//! which change is read or whether the last one was seen goes by the same
//! screen lines. All of them ask in every frame, and the file is walked once.

use std::{cell::RefCell, ops::Range, sync::Arc};

use super::{Part, Walk, basis::Basis};
use crate::{place::Place, rows::Row};

/// A screen line in the view.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    /// Which one it is.
    pub part: Part,
    /// What stands on its row.
    pub on: Row,
    /// All of the line it is a part of, in the text that is of. Nothing for a
    /// fold.
    pub line: Range<usize>,
    /// How far below the edge of the view it starts, in pixels. Less than 0
    /// where the edge cuts it.
    pub top: f64,
}

impl Shown {
    /// How far below the edge of the view it ends.
    pub fn bottom(&self) -> f64 {
        self.top + self.part.height
    }

    /// Whether it is the first one of its line.
    pub fn starts_line(&self) -> bool {
        self.part.bytes.start == self.line.start
    }

    /// Whether it is the last one of its line.
    pub fn ends_line(&self) -> bool {
        self.part.bytes.end == self.line.end
    }
}

/// All that is in the view.
#[derive(Clone, Debug, PartialEq)]
pub struct Sight {
    /// The screen lines, from the top. A view so low that it can start below
    /// the text still has the last one, as that is where the reader is. There
    /// are none in a file without a row, nor in a view that is no higher than
    /// the space above the first one.
    pub lines: Vec<Shown>,
    /// How far below the edge of the view the text ends, less than 0 where the
    /// view starts below it. `None` where the text goes on below the view.
    pub end: Option<f64>,
}

impl Sight {
    pub(crate) fn new(walk: &Walk, place: &Place) -> Self {
        let (mut lines, mut end) = (Vec::new(), None);
        for (part, line, top) in place.in_sight(walk) {
            let Some(on) = line.on else {
                end = Some(top);
                break;
            };
            lines.push(Shown {
                part,
                on,
                line: line.bytes,
                top,
            });
        }
        Self { lines, end }
    }

    /// The last screen line that starts no further below the edge than this,
    /// or the first one. `None` where there are none.
    pub fn at(&self, y: f64) -> Option<&Shown> {
        let below = self.lines.partition_point(|line| line.top <= y);
        self.lines.get(below.saturating_sub(1))
    }
}

/// What was in the view when somebody asked last.
#[derive(Debug, Default)]
pub(crate) struct Kept(RefCell<Option<(Basis, Place, Arc<Sight>)>>);

impl Kept {
    /// What is in it now.
    pub(crate) fn of(&self, walk: &Walk, place: &Place) -> Arc<Sight> {
        if let Some((from, at, sight)) = &*self.0.borrow()
            && at == place
            && from.is(walk)
        {
            return sight.clone();
        }
        let sight = Arc::new(Sight::new(walk, place));
        self.0
            .replace(Some((Basis::of(walk), *place, sight.clone())));
        sight
    }
}
