//! Serde-serializable last-known repository list for instant first draw
//! before any Git scan completes.

use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};

use crate::{
    changes::{BEING_CHANGED_WINDOW_SECS, WorktreeChanges},
    repository::Repository,
};

/// Schema version of [`KnownStore`].
pub const VERSION: u32 = 1;

/// Persisted last-known repositories grouped by profile origin key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownStore {
    /// Format version (`VERSION`).
    #[serde(default = "default_version")]
    pub version: u32,
    /// Last-known repositories per profile origin key.
    #[serde(default)]
    pub profiles: BTreeMap<String, Vec<KnownRepository>>,
}

fn default_version() -> u32 {
    VERSION
}

impl Default for KnownStore {
    fn default() -> Self {
        Self::new()
    }
}

impl KnownStore {
    /// Create an empty store at the current schema version.
    pub fn new() -> Self {
        Self {
            version: VERSION,
            profiles: BTreeMap::new(),
        }
    }

    /// Whether this loaded store matches the current schema version.
    pub fn is_compatible(&self) -> bool {
        self.version == VERSION
    }

    /// Last-known repositories for `profile_key` (empty slice if absent or incompatible).
    pub fn for_profile(&self, profile_key: &str) -> &[KnownRepository] {
        if !self.is_compatible() {
            return &[];
        }
        self.profiles
            .get(profile_key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Replace the stored list for `profile_key`, resetting version to [`VERSION`].
    pub fn set_profile(&mut self, profile_key: String, repos: Vec<KnownRepository>) {
        if !self.is_compatible() {
            self.profiles.clear();
            self.version = VERSION;
        }
        self.profiles.insert(profile_key, repos);
    }

    /// Remove stored repositories for `profile_key`.
    pub fn remove_profile(&mut self, profile_key: &str) -> bool {
        self.profiles.remove(profile_key).is_some()
    }
}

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
    /// Build a [`KnownRepository`] snapshot from a scanned [`Repository`] and
    /// any available [`WorktreeChanges`] keyed by canonical worktree `top`.
    pub fn from_scan(repo: &Repository, changes: &HashMap<PathBuf, WorktreeChanges>) -> Self {
        let mut worktrees = Vec::with_capacity(repo.worktrees.len());
        let mut repo_last_work = 0i64;
        let mut newest_commit_time = i64::MIN;
        let mut newest_subject = String::new();

        for wt in &repo.worktrees {
            if wt.missing {
                continue;
            }
            let ch = changes.get(&wt.top);
            let (last_work, changed_files, total_added, total_removed, counts_known) =
                if let Some(ch) = ch {
                    (
                        ch.last_work,
                        u32::try_from(ch.files.len()).unwrap_or(u32::MAX),
                        ch.total_added,
                        ch.total_removed,
                        true,
                    )
                } else {
                    (wt.committer_time, 0, 0, 0, false)
                };
            repo_last_work = repo_last_work.max(last_work);
            if wt.committer_time > newest_commit_time && !wt.subject.is_empty() {
                newest_commit_time = wt.committer_time;
                newest_subject = wt.subject.clone();
            }
            worktrees.push(KnownWorktree {
                top: wt.top.clone(),
                name: wt.name.clone(),
                branch: wt.branch.clone(),
                head: wt.head.clone(),
                committer_time: wt.committer_time,
                subject: wt.subject.clone(),
                is_main: wt.is_main,
                is_default: wt.is_default,
                last_work,
                changed_files,
                total_added,
                total_removed,
                counts_known,
            });
        }

        Self {
            common: repo.common.clone(),
            name: repo.name.clone(),
            default_branch: repo.default_branch.clone(),
            last_work: repo_last_work,
            subject: newest_subject,
            worktrees,
        }
    }

    /// Whether any worktree in this repository is currently being changed.
    pub fn is_being_changed(&self, now_unix: i64) -> bool {
        self.worktrees.iter().any(|wt| wt.is_being_changed(now_unix))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        changes::{ChangeStatus, ChangedFile},
        repository::Worktree,
    };

    fn assert_serde<T: Serialize + for<'de> Deserialize<'de>>() {}

    #[test]
    fn builds_known_snapshot_and_handles_store_profiles_and_versions() {
        assert_serde::<KnownStore>();
        assert_serde::<KnownRepository>();
        assert_serde::<KnownWorktree>();

        let repo = Repository {
            common: PathBuf::from("/work/demo/.git"),
            name: "demo".into(),
            default_branch: Some("main".into()),
            default_local_oid: Some("1".repeat(40)),
            default_remote_oid: None,
            branches: Vec::new(),
            worktrees: vec![
                Worktree {
                    top: PathBuf::from("/work/demo"),
                    name: "main".into(),
                    branch: Some("main".into()),
                    head: Some("1".repeat(40)),
                    sha256: false,
                    committer_time: 1_700_000_000,
                    subject: "older commit".into(),
                    is_main: true,
                    is_default: true,
                    missing: false,
                },
                Worktree {
                    top: PathBuf::from("/work/demo-feat"),
                    name: "feat/ui".into(),
                    branch: Some("feat/ui".into()),
                    head: Some("2".repeat(40)),
                    sha256: false,
                    committer_time: 1_700_000_500,
                    subject: "newer commit".into(),
                    is_main: false,
                    is_default: false,
                    missing: false,
                },
            ],
        };

        let mut changes = HashMap::new();
        changes.insert(
            PathBuf::from("/work/demo-feat"),
            WorktreeChanges {
                base: Some("1".repeat(40)),
                no_common_ancestor: false,
                files: vec![ChangedFile {
                    path: "src/lib.rs".into(),
                    from: None,
                    status: ChangeStatus::Modified,
                    added: Some(12),
                    removed: Some(3),
                    binary: false,
                }],
                total_added: 12,
                total_removed: 3,
                last_work: 1_700_001_000,
            },
        );

        let known = KnownRepository::from_scan(&repo, &changes);
        assert_eq!(known.subject, "newer commit");
        assert_eq!(known.last_work, 1_700_001_000);
        assert!(!known.worktrees[0].counts_known);
        assert!(known.worktrees[1].counts_known);
        assert_eq!(known.worktrees[1].changed_files, 1);
        assert_eq!(known.worktrees[1].total_added, 12);
        assert_eq!(known.worktrees[1].total_removed, 3);
        assert!(known.is_being_changed(1_700_001_100));
        assert!(!known.is_being_changed(1_700_001_000 + BEING_CHANGED_WINDOW_SECS + 1));

        let mut store = KnownStore::new();
        assert!(store.is_compatible());
        store.set_profile("profile-a".into(), vec![known.clone()]);
        assert_eq!(store.for_profile("profile-a"), &[known]);
        assert!(store.for_profile("profile-b").is_empty());

        store.version = VERSION + 1;
        assert!(!store.is_compatible());
        assert!(store.for_profile("profile-a").is_empty());
        store.set_profile("profile-b".into(), Vec::new());
        assert!(store.is_compatible());
        assert!(store.for_profile("profile-a").is_empty());
    }
}
