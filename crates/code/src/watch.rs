//! What changed on disk in one worktree, said while it is open.
//!
//! A [`Watch`] says that something changed, never what a file now holds: it
//! reads no text and no difference, and knows nothing of what is on screen.
//! What Git ignores is not watched and wakes nobody.

mod desk;
mod linux;
mod records;
mod rules;
#[cfg(test)]
mod tests;

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
};

use crate::place::Place;
use desk::Shared;
use linux::{HOME, Home};

/// The most paths one call names. Past it, everything counts as changed.
const MOST: usize = 4_096;

/// What changed since the last call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Touched {
    /// Files and folders, relative to the top of the worktree. A folder stands
    /// for everything in it.
    pub paths: BTreeSet<PathBuf>,
    /// Git's own records changed: a commit, a branch, the index, or the rules
    /// that say what is ignored.
    pub git: bool,
    /// Track was lost: every file and Git's records count as changed.
    pub all: bool,
}

impl Touched {
    /// Whether the file or folder at `path` may have changed.
    pub fn has(&self, path: &Path) -> bool {
        self.all || path.ancestors().any(|above| self.paths.contains(above))
    }

    /// Add what `later` says.
    pub fn merge(&mut self, later: Self) {
        self.git |= later.git;
        if later.all {
            self.lose();
        }
        for path in later.paths {
            self.add(path);
        }
    }

    fn add(&mut self, path: PathBuf) {
        if self.all {
            return;
        }
        self.paths.insert(path);
        if self.paths.len() > MOST {
            self.lose();
        }
    }

    fn lose(&mut self) {
        self.all = true;
        self.paths.clear();
    }

    fn is_empty(&self) -> bool {
        !self.all && !self.git && self.paths.is_empty()
    }
}

/// Watches one worktree until it is dropped.
///
/// The first call comes once every folder is watched, and has `all` set. From
/// then on each change is followed by a call that comes after it, so a read
/// begun on that call sees the change. Calls are at least 40 ms apart, and
/// changes that go on without a pause do not hold them back.
pub struct Watch {
    shared: Arc<Shared>,
    home: &'static Home,
}

impl Watch {
    /// Watch the worktree at `place`. This returns at once. `changed` runs on a
    /// thread that serves every `Watch`, so it must not block; one call may
    /// still be under way when the `Watch` is dropped.
    pub fn start(place: &Place, changed: impl Fn(Touched) + Send + 'static) -> Self {
        Self::start_in(&HOME, place, changed)
    }

    fn start_in(
        home: &'static Home,
        place: &Place,
        changed: impl Fn(Touched) + Send + 'static,
    ) -> Self {
        let watch = Self {
            shared: Arc::new(Shared::new(place.clone(), Box::new(changed))),
            home,
        };
        watch.set_active(true);
        watch
    }

    /// Whether every change is told. If not, the caller has to look by itself:
    /// the first look at the worktree has not ended, the system watches no more
    /// folders, or the worktree is gone. Setting it active tries once more.
    pub fn complete(&self) -> bool {
        self.shared.complete()
    }

    /// Pause, or go on. A paused `Watch` calls nobody and costs nothing; what
    /// changed meanwhile is told when it goes on.
    pub fn set_active(&self, active: bool) {
        if !self.shared.set_active(active) {
            return;
        }
        let shared = Arc::clone(&self.shared);
        let home = self.home;
        let started = thread::Builder::new()
            .name("code-watch git".into())
            .spawn(move || linux::run(home, &shared));
        if started.is_err() {
            self.shared.leave();
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.shared.end();
    }
}
