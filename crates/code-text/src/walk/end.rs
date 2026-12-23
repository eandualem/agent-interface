//! The last place of a file, kept until it can be another one.
//!
//! Where lines are broken, it is looked for from the end up, which costs as
//! much as a view and the space below it. A step and the frame after it ask
//! for it many times, and find it once.

use std::cell::RefCell;

use super::{Spot, Walk};
use crate::{place::Heights, wraps::Room};

/// The last place that was found in one file, with all it was found from. So
/// nobody has to say when it is out of date.
#[derive(Debug, Default)]
pub(crate) struct End {
    found: RefCell<Option<Found>>,
    #[cfg(test)]
    pub(crate) searches: std::cell::Cell<usize>,
}

#[derive(Debug)]
struct Found {
    /// The versions of the base text, the text and the rows.
    versions: [u64; 3],
    room: Room,
    heights: Heights,
    /// `None` in a file without a row.
    last: Option<Spot>,
}

impl End {
    /// The last place of a walk whose lines are broken for `room`.
    pub(super) fn of(&self, walk: &Walk, room: &Room) -> Option<Spot> {
        let versions = [
            walk.base.version(),
            walk.text.version(),
            walk.rows.version(),
        ];
        if let Some(found) = &*self.found.borrow()
            && found.versions == versions
            && found.heights == walk.heights
            && found.room.is(room)
        {
            return found.last.clone();
        }
        #[cfg(test)]
        self.searches.update(|searches| searches + 1);
        let last = walk.searched();
        self.found.replace(Some(Found {
            versions,
            room: room.clone(),
            heights: walk.heights,
            last: last.clone(),
        }));
        last
    }
}
