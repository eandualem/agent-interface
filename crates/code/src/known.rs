//! Serde-serializable last-known repository list for instant first draw
//! before any Git scan completes.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::changes::BEING_CHANGED_WINDOW_SECS;

/// Last-known summary of one repository for instant list drawing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownRepository {
    /// Canonical common Git directory (stable repository identity).
    pub common: PathBuf,
    /// Repository display name.
    pub name: String,
    /// Default branch short name, if resolved.
    #[serde(default)]
    pub default_branch: Option<String>,
    /// Newest work timestamp across this repository's worktrees (Unix seconds).
    #[serde(default)]
    pub last_work: i64,
    /// Subject of the newest commit across this repository's worktrees.
    #[serde(default)]
    pub subject: String,
    /// Last-known non-missing worktrees of this repository.
    #[serde(default)]
    pub worktrees: Vec<KnownWorktree>,
}

/// Last-known summary of one worktree for instant list drawing and tags.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownWorktree {
    /// Canonical working tree top-level path (paired with `common` as identity).
    pub top: PathBuf,
    /// Display name (branch name, else worktree directory name).
    pub name: String,
    /// Attached local branch short name, or `None` when detached.
    #[serde(default)]
    pub branch: Option<String>,
    /// Full `HEAD` commit ID, or `None` when unborn.
    #[serde(default)]
    pub head: Option<String>,
    /// Committer timestamp of `HEAD` in Unix seconds.
    #[serde(default)]
    pub committer_time: i64,
    /// Single-line commit subject of `HEAD`.
    #[serde(default)]
    pub subject: String,
    /// Whether this is the main worktree.
    #[serde(default)]
    pub is_main: bool,
    /// Whether this worktree is checked out on the default branch.
    #[serde(default)]
    pub is_default: bool,
    /// Newest of commit time and changed-file mtime on disk (Unix seconds).
    #[serde(default)]
    pub last_work: i64,
    /// Number of changed files when `counts_known` is true.
    #[serde(default)]
    pub changed_files: u32,
    /// Total added lines when `counts_known` is true.
    #[serde(default)]
    pub total_added: u64,
    /// Total removed lines when `counts_known` is true.
    #[serde(default)]
    pub total_removed: u64,
    /// Whether change counts have been read for this worktree (if `false`, UI
    /// leaves counts empty rather than displaying zeros).
    #[serde(default)]
    pub counts_known: bool,
}

impl KnownWorktree {
    /// Whether this worktree counts as "Being changed" at `now_unix`: it has
    /// known changes from its base and was worked on within the last 14 days.
    pub fn is_being_changed(&self, now_unix: i64) -> bool {
        self.counts_known
            && self.changed_files > 0
            && self.last_work >= now_unix.saturating_sub(BEING_CHANGED_WINDOW_SECS)
    }
}

impl KnownRepository {
    /// Whether any worktree in this repository is currently being changed.
    pub fn is_being_changed(&self, now_unix: i64) -> bool {
        self.worktrees
            .iter()
            .any(|wt| wt.is_being_changed(now_unix))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worktree(
        top: &str,
        counts_known: bool,
        changed_files: u32,
        last_work: i64,
    ) -> KnownWorktree {
        KnownWorktree {
            top: PathBuf::from(top),
            name: top.into(),
            branch: None,
            head: None,
            committer_time: 1_700_000_000,
            subject: String::new(),
            is_main: false,
            is_default: false,
            last_work,
            changed_files,
            total_added: 0,
            total_removed: 0,
            counts_known,
        }
    }

    #[test]
    fn checks_being_changed_window_and_known_counts() {
        let unknown = worktree("/work/demo", false, 2, 1_700_001_000);
        let clean = worktree("/work/demo-clean", true, 0, 1_700_001_000);
        let active = worktree("/work/demo-feat", true, 1, 1_700_001_000);

        assert!(!unknown.is_being_changed(1_700_001_100));
        assert!(!clean.is_being_changed(1_700_001_100));
        assert!(active.is_being_changed(1_700_001_100));
        assert!(!active.is_being_changed(1_700_001_000 + BEING_CHANGED_WINDOW_SECS + 1));

        let known = KnownRepository {
            common: PathBuf::from("/work/demo/.git"),
            name: "demo".into(),
            default_branch: Some("main".into()),
            last_work: 1_700_001_000,
            subject: "newer commit".into(),
            worktrees: vec![unknown, clean, active],
        };
        assert!(known.is_being_changed(1_700_001_100));
        assert!(!known.is_being_changed(1_700_001_000 + BEING_CHANGED_WINDOW_SECS + 1));
    }
}
