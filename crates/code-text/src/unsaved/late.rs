//! What another program wrote into a file that had just given way to a saved
//! one. It stands nowhere else, and it is never taken for what the file at the
//! path holds.

use std::{
    mem,
    sync::{Arc, Mutex},
};

use super::{Disk, GaveWay, State, lock};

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
    old: Option<GaveWay>,
    bytes: Vec<u8>,
}

impl Disk {
    /// Look for what another program wrote into a file after it gave way. To be
    /// asked for with the read after each save, then with all news, and when the
    /// file is left or closed.
    ///
    /// It finds what is there when it runs, and nothing while another look or a
    /// [`Found`] has the files. So the last one is asked for before
    /// [`Unsaved::new`](super::Unsaved::new) and run if that gives `None`, once
    /// the look before it is through and what it found is stored. A save can end
    /// between the two calls, and nobody else has the file that gave way to it.
    pub fn look(&self) -> Look {
        Look {
            state: self.state.clone(),
        }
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
        let last = lates.iter().map(|old| old.ended).max();
        let (mut kept, mut found) = (Vec::new(), Vec::new());
        for mut old in lates {
            match old.late.look() {
                Ok(Some(bytes)) => {
                    old.is_looked_through = false;
                    found.push(Found {
                        state: self.state.clone(),
                        old: Some(old),
                        bytes,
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
    /// Every byte of that file. They need not be text.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Say that these bytes are in a file of their own by now, so that the one
    /// they were found in can go. It is read once more for that, so this belongs
    /// in the background: a program that was still writing then may have written
    /// more, and the next look finds all of it.
    pub fn stored(mut self) {
        if let Some(old) = &mut self.old
            && let Ok(Some(bytes)) = old.late.look()
            && bytes == self.bytes
        {
            self.old = None;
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
