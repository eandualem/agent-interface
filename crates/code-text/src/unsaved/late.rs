//! What another program wrote into a file that had just given way to a saved
//! one. It stands nowhere else, and it is never taken for what the file at the
//! path holds.

use std::{
    mem,
    sync::{Arc, Mutex},
};

use super::{Disk, GaveWay, Reading, State, lock};
use crate::write::Start;

/// A look through the files that gave way, see [`Disk::look`].
#[derive(Clone, Debug)]
pub struct Look {
    state: Arc<Mutex<State>>,
}

/// What a look has found. Once this is dropped the next look finds it again,
/// unless it was [stored](Found::stored).
#[derive(Debug)]
pub struct Found {
    state: Arc<Mutex<State>>,
    old: Option<GaveWay>,
    start: Start,
}

impl Disk {
    /// Look for what another program wrote into a file after it gave way. To be
    /// asked for with the read after each save, then with all news, and when the
    /// file is left or closed.
    ///
    /// It finds what is there when it runs, and nothing while another look or a
    /// [`Found`] has the files. So the last one runs once the look before it is
    /// through and what it found is stored, and not before the last save has ended,
    /// as nobody else has the file that gave way to it. [`Disk::accompany`] tells
    /// when that is.
    pub fn look(&self) -> Look {
        Look {
            state: self.state.clone(),
        }
    }
}

impl Look {
    /// Read these files, in the background. The last one is kept as long as the
    /// file is open. One that gave way before it goes at the second look that
    /// finds nothing. Nothing else lets one go.
    pub fn run(self) -> Vec<Found> {
        // Nobody else looks at them meanwhile, as two would share the place in
        // the file.
        let lates = mem::take(&mut lock(&self.state).lates);
        let last = lates.iter().map(|old| old.ended).max();
        let (mut kept, mut found) = (Vec::new(), Vec::new());
        for mut old in lates {
            match old.late.look() {
                Ok(Some(start)) => {
                    old.is_looked_through = false;
                    found.push(Found {
                        state: self.state.clone(),
                        old: Some(old),
                        start,
                    });
                }
                Ok(None) if old.is_looked_through && Some(old.ended) < last => {}
                look => {
                    old.is_looked_through |= look.is_ok();
                    kept.push(old);
                }
            }
        }
        lock(&self.state).lates.extend(kept);
        found
    }
}

impl Found {
    /// The bytes of that file from its start on, up to 16 MiB. They need not be
    /// text.
    pub fn bytes(&self) -> &[u8] {
        &self.start.bytes
    }

    /// Whether the file goes on behind these bytes. That part is not kept, and
    /// no look tells more of it, so the person has to be told.
    pub fn is_cut(&self) -> bool {
        self.start.is_cut
    }

    /// Which of the files that gave way this was found in: the number that the end of
    /// its save took.
    pub fn of(&self) -> Option<Reading> {
        self.old.as_ref().map(|old| old.ended)
    }

    /// Whether these bytes begin with all that was [stored](Self::stored) of the same
    /// file last. The program has written on then, and what was stored is no longer
    /// needed once these are. Else it can have begun anew, and that is nowhere else.
    pub fn goes_on(&self) -> bool {
        let old = self.old.as_ref();
        old.is_some_and(|old| old.late.goes_on(&self.start))
    }

    /// Say that these bytes are in a file of their own by now, so that no look
    /// finds them again as long as they are all there is. Nothing is read for
    /// that, and the file they were found in stays: the program can write more
    /// into it, and the next look finds that with all that stood before it.
    pub fn stored(mut self) {
        if let Some(old) = &mut self.old {
            old.late.stored(mem::take(&mut self.start));
        }
    }
}

impl Drop for Found {
    fn drop(&mut self) {
        if let Some(old) = self.old.take() {
            lock(&self.state).lates.push(old);
        }
    }
}
