//! What changed on disk in one worktree, said while it is open.
//!
//! A [`Watch`] says that something changed, never what a file now holds: it
//! reads no text and no difference, and knows nothing of what is on screen.
//! What Git ignores is not watched and wakes nobody.

mod desk;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
mod records;
mod rules;
#[cfg(test)]
mod tests;
#[cfg(any(target_os = "macos", test))]
mod whole;

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[cfg(target_os = "linux")]
pub use linux::Watch;
#[cfg(target_os = "macos")]
pub use whole::Watch;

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
}
