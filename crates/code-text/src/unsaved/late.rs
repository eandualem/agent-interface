//! What another program wrote into a file that had just given way to a saved
//! one. It stands nowhere else, and it is never taken for what the file at the
//! path holds.

use std::{
    mem,
    sync::{Arc, Mutex},
};

use super::{Disk, State, lock};
use crate::write::Late;

/// A look through the files that gave way, see [`Disk::look`].
#[derive(Debug)]
pub struct Look {
    state: Arc<Mutex<State>>,
}

/// What a look has found. Once this is dropped the next look finds it again,
/// unless it was [stored](Found::stored).
#[derive(Debug)]
pub struct Found {
    state: Arc<Mutex<State>>,
    late: Option<Late>,
    bytes: Vec<u8>,
}

impl Disk {
    /// Look for what another program wrote into a file after it gave way. To be
    /// asked for with the read after each save, then with all news, and when the
    /// file is closed. `None` if there is no such file.
    pub fn look(&self) -> Option<Look> {
        let is_none = lock(&self.state).lates.is_empty();
        (!is_none).then(|| Look {
            state: self.state.clone(),
        })
    }
}

impl Look {
    /// Read these files, in the background. The last one is kept as long as the
    /// file is open. One that gave way before it goes at the second look that
    /// finds nothing.
    pub fn run(self) -> Vec<Found> {
        // Nobody else looks at them meanwhile, as two would share the place in
        // the file.
        let lates = mem::take(&mut lock(&self.state).lates);
        let last = lates.len().saturating_sub(1);
        let (mut kept, mut found) = (Vec::new(), Vec::new());
        for (n, (mut late, is_looked_through)) in lates.into_iter().enumerate() {
            match late.look() {
                Ok(Some(bytes)) => found.push(Found {
                    state: self.state.clone(),
                    late: Some(late),
                    bytes,
                }),
                Ok(None) if is_looked_through && n < last => {}
                look => kept.push((late, is_looked_through || look.is_ok())),
            }
        }
        let mut state = lock(&self.state);
        // One of a save that has ended meanwhile is the last.
        kept.append(&mut state.lates);
        state.lates = kept;
        found
    }
}

impl Found {
    /// Every byte of that file. They need not be text.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Say that these bytes are in a file of their own by now, so that the one
    /// they were found in can go. It is read once more for that, so this belongs
    /// in the background: a program that was still writing then may have written
    /// more, and the next look finds all of it.
    pub fn stored(mut self) {
        if let Some(late) = &mut self.late
            && let Ok(Some(bytes)) = late.look()
            && bytes == self.bytes
        {
            self.late = None;
        }
    }
}

impl Drop for Found {
    fn drop(&mut self) {
        if let Some(late) = self.late.take() {
            lock(&self.state).lates.insert(0, (late, false));
        }
    }
}
