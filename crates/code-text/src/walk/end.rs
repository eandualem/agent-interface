//! The last place of a file, kept until it can be another one.
//!
//! Where lines are broken, it is looked for from the end up, which costs as
//! much as a view and the space below it. A step and the frame after it ask
//! for it many times, and find it once.

use std::cell::RefCell;

use super::{Spot, Walk, basis::Basis};

/// The last place that was found in one file.
#[derive(Debug, Default)]
pub(crate) struct End {
    /// The place is `None` in a file without a row.
    found: RefCell<Option<(Basis, Option<Spot>)>>,
    #[cfg(test)]
    pub(crate) searches: std::cell::Cell<usize>,
}

impl End {
    /// The last place of a walk.
    pub(super) fn of(&self, walk: &Walk) -> Option<Spot> {
        if let Some((from, last)) = &*self.found.borrow()
            && from.is(walk)
        {
            return last.clone();
        }
        #[cfg(test)]
        self.searches.update(|searches| searches + 1);
        let last = walk.searched();
        self.found.replace(Some((Basis::of(walk), last.clone())));
        last
    }
}
