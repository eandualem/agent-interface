//! What the screen lines of a file come from.
//!
//! Some of what a walk finds is kept for those who ask next. It is kept with
//! all it was found from, and compared with that. So nobody has to say when it
//! is out of date.

use super::Walk;
use crate::{place::Heights, wraps::Room};

/// All that decides which screen lines there are, and how high each is.
#[derive(Debug)]
pub(super) struct Basis {
    /// The versions of the base text, the text and the rows.
    versions: [u64; 3],
    room: Option<Room>,
    heights: Heights,
}

impl Basis {
    pub(super) fn of(walk: &Walk) -> Self {
        Self {
            versions: versions(walk),
            room: walk.room.cloned(),
            heights: walk.heights,
        }
    }

    /// Whether a walk goes over the same screen lines.
    pub(super) fn is(&self, walk: &Walk) -> bool {
        let is_room = match (&self.room, walk.room) {
            (Some(room), Some(now)) => room.is(now),
            (None, None) => true,
            _ => false,
        };
        is_room && self.versions == versions(walk) && self.heights == walk.heights
    }
}

fn versions(walk: &Walk) -> [u64; 3] {
    [
        walk.base.version(),
        walk.text.version(),
        walk.rows.version(),
    ]
}
