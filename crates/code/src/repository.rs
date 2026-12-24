//! Read one local Git repository's worktrees, branches, default branch and
//! detached HEAD metadata in bounded Git invocations (normally 2, or 3 when
//! detached worktrees have commits not referenced by a local branch).

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};

use crate::{
    Until,
    git::{self, ReadError, RunOptions},
    place::Place,
};

/// Default per-command timeout for repository metadata reads.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// Bound on reads of a symbolic reference such as `HEAD` (Git's are far
/// shorter).
const SYMREF_LIMIT: u64 = 4096;

/// One local branch (`refs/heads/*`) in a repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    /// Short branch name without `refs/heads/`.
    pub name: String,
    /// Full Git reference name (`refs/heads/...`).
    pub refname: String,
    /// Full commit object ID.
    pub commit: String,
    /// Committer timestamp in Unix seconds.
    pub committer_time: i64,
    /// Single-line commit subject.
    pub subject: String,
}

/// One non-bare worktree of a repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    /// Canonical working tree top-level path (or Git's recorded path when
    /// `missing` is true).
    pub top: PathBuf,
    /// Display name: attached branch name, else worktree directory name.
    pub name: String,
    /// Attached local branch short name, or `None` when detached.
    pub branch: Option<String>,
    /// Full commit ID of `HEAD`, or `None` when the branch is unborn.
    pub head: Option<String>,
    /// Whether this repository uses SHA-256 object IDs.
    pub sha256: bool,
    /// Committer timestamp of `HEAD` in Unix seconds (`0` when unborn).
    pub committer_time: i64,
    /// Single-line commit subject of `HEAD` (empty when unborn).
    pub subject: String,
    /// Whether this is the main worktree.
    pub is_main: bool,
    /// Whether this worktree is checked out on the repository's default branch.
    pub is_default: bool,
    /// Whether the worktree folder is missing or marked prunable by Git.
    pub missing: bool,
}

/// A local Git repository's structure and metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    /// Canonical common Git directory (stable repository identity).
    pub common: PathBuf,
    /// Repository display name (main worktree folder name).
    pub name: String,
    /// Default branch short name, if resolved.
    pub default_branch: Option<String>,
    /// Full commit ID of `refs/heads/<default_branch>`, if it exists.
    pub default_local_oid: Option<String>,
    /// Full commit ID of `refs/remotes/origin/<default_branch>`, if it exists.
    pub default_remote_oid: Option<String>,
    /// All local branches (`refs/heads/*`).
    pub branches: Vec<Branch>,
    /// All non-bare worktrees of this repository.
    pub worktrees: Vec<Worktree>,
}

/// Cheap filesystem stamp of a repository's refs, HEADs and worktree directory.
///
/// Take this stamp **before** calling [`read`], never after, so a change that
/// happens during the read is not missed. When a later stamp matches, callers
/// must still verify whether each worktree directory exists on disk (see
/// [`Repository::worktree_dirs_match`]), because removing a worktree with `rm`
/// changes nothing inside `.git`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoStamp {
    entries: BTreeMap<PathBuf, Option<(i64, u32, u64)>>,
}

impl Repository {
    /// Whether every worktree's on-disk directory existence still matches its
    /// recorded `missing` flag (zero Git processes).
    pub fn worktree_dirs_match(&self) -> bool {
        self.worktrees
            .iter()
            .all(|wt| wt.missing != wt.top.is_dir())
    }
}

/// Read the filesystem stamp of `place.common` using metadata checks only
/// (zero Git processes).
pub fn stamp(place: &Place) -> RepoStamp {
    let entries = stamped_paths(&place.common)
        .into_iter()
        .map(|path| {
            let meta = stamp_meta(&path);
            (path, meta)
        })
        .collect();
    RepoStamp { entries }
}

/// The files and folders below `common` that tell [`stamp`] whether [`read`]
/// would answer differently. Some of them may not exist yet.
pub(crate) fn stamped_paths(common: &Path) -> Vec<PathBuf> {
    let main_head = common.join("HEAD");
    let origin = common.join("refs/remotes/origin");
    let mut paths = vec![main_head.clone()];
    if let Some(target) = symref_target(&main_head)
        && let Some(branch) = target.strip_prefix("refs/heads/")
    {
        paths.push(origin.join(branch));
    }
    paths.push(common.join("packed-refs"));
    paths.push(common.join("reftable/tables.list"));
    paths.push(common.join("refs"));
    push_dir_tree(&mut paths, common.join("refs/heads"));
    let origin_head = origin.join("HEAD");
    if let Some(target) = symref_target(&origin_head) {
        paths.push(common.join(target));
    }
    paths.push(origin_head);
    for name in ["main", "master", "trunk", "develop"] {
        paths.push(origin.join(name));
    }
    paths.push(origin);
    let worktrees_dir = common.join("worktrees");
    if let Ok(read) = fs::read_dir(&worktrees_dir) {
        for entry in read.flatten() {
            let path = entry.path();
            paths.push(path.join("HEAD"));
            paths.push(path.join("gitdir"));
            paths.push(path.join("reftable/tables.list"));
        }
    }
    paths.push(worktrees_dir);
    paths
}

fn symref_target(path: &Path) -> Option<String> {
    // A pipe without a writer would otherwise hold the open for good.
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = fs::File::from(rustix::fs::open(path, flags, Mode::empty()).ok()?);
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(SYMREF_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > SYMREF_LIMIT {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    let target = text.trim_end_matches(['\r', '\n']).strip_prefix("ref: ")?;
    if target.is_empty()
        || target.starts_with('/')
        || target
            .split('/')
            .any(|part| part.is_empty() || part == "..")
    {
        return None;
    }
    Some(target.to_owned())
}

fn stamp_meta(path: &Path) -> Option<(i64, u32, u64)> {
    let meta = fs::symlink_metadata(path).ok()?;
    let (secs, nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs() as i64, d.subsec_nanos()));
    Some((secs, nanos, meta.len()))
}

fn push_dir_tree(paths: &mut Vec<PathBuf>, dir: PathBuf) {
    if let Ok(read) = fs::read_dir(&dir) {
        for entry in read.flatten() {
            // `DirEntry::file_type` does not follow symlinks, so no cycle is possible.
            if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                push_dir_tree(paths, entry.path());
            } else {
                paths.push(entry.path());
            }
        }
    }
    paths.push(dir);
}

/// Read the repository at `place` using [`TIMEOUT`] per Git command.
///
/// When several [`Place`]s share the same `common` directory, pass the one
/// whose `git_dir == common` (the main worktree, when known) so repositories
/// with a separate Git directory or submodules resolve their main top directly.
pub fn read(place: &Place, until: &Until) -> Result<Repository, ReadError> {
    read_with_timeout(place, TIMEOUT, until)
}

/// Read the repository at `place` with an explicit per-command `timeout`.
///
/// When several [`Place`]s share the same `common` directory, pass the one
/// whose `git_dir == common` (the main worktree, when known).
pub fn read_with_timeout(
    place: &Place,
    timeout: Duration,
    until: &Until,
) -> Result<Repository, ReadError> {
    let options = RunOptions {
        limit: None,
        timeout,
        work_tree: None,
        config: &[],
    };

    // 1. Worktrees (porcelain, NUL-delimited, unbounded listing).
    let wt_out = git::run_status(
        &place.top,
        &["worktree", "list", "--porcelain", "-z"],
        &options,
        until,
    )?;
    if !wt_out.success() {
        return Err(ReadError::Unchanged);
    }
    let raw_worktrees = parse_worktrees(&wt_out.stdout)?;

    // 2. Local branches and origin default ref in one for-each-ref call.
    let main_branch = raw_worktrees.first().and_then(|wt| wt.branch.as_deref());
    let main_origin_ref = main_branch
        .filter(|b| !matches!(*b, "main" | "master" | "trunk" | "develop"))
        .map(|b| format!("refs/remotes/origin/{b}"));
    let mut ref_args = vec![
        "for-each-ref",
        "--format=%(refname)%00%(objectname)%00%(committerdate:unix)%00%(subject)%00%(symref)%00",
        "refs/heads",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
        "refs/remotes/origin/master",
        "refs/remotes/origin/trunk",
        "refs/remotes/origin/develop",
    ];
    if let Some(extra) = main_origin_ref.as_deref() {
        ref_args.push(extra);
    }
    let ref_out = git::run_status(&place.top, &ref_args, &options, until)?;
    if !ref_out.success() {
        return Err(ReadError::Unchanged);
    }
    let parsed_refs = parse_refs(&ref_out.stdout)?;

    // Resolve default branch:
    // 1. refs/remotes/origin/HEAD symref (even if stale: Git's own record).
    // 2. First of main, master, trunk, develop that exists locally.
    // 3. Main worktree's attached branch.
    // 4. None (detached with no known default name).
    let branch_by_name: HashMap<&str, &Branch> = parsed_refs
        .branches
        .iter()
        .map(|b| (b.name.as_str(), b))
        .collect();

    let (default_branch, default_remote_oid) =
        if let Some((sym_short, oid)) = parsed_refs.origin_head.as_ref() {
            let remote_oid = oid
                .clone()
                .or_else(|| parsed_refs.origin_branches.get(sym_short.as_str()).cloned());
            (Some(sym_short.clone()), remote_oid)
        } else if let Some(found) = ["main", "master", "trunk", "develop"]
            .into_iter()
            .find(|name| branch_by_name.contains_key(name))
        {
            let remote_oid = parsed_refs.origin_branches.get(found).cloned();
            (Some(found.to_owned()), remote_oid)
        } else if let Some(main_b) = main_branch {
            let remote_oid = parsed_refs.origin_branches.get(main_b).cloned();
            (Some(main_b.to_owned()), remote_oid)
        } else {
            (None, None)
        };

    let default_local_oid = default_branch
        .as_deref()
        .and_then(|name| branch_by_name.get(name))
        .map(|b| b.commit.clone());

    // Map commit OID -> (committer_time, subject) from already-read branches.
    let mut commit_info: HashMap<String, (i64, String)> = HashMap::new();
    for branch in &parsed_refs.branches {
        commit_info
            .entry(branch.commit.clone())
            .or_insert_with(|| (branch.committer_time, branch.subject.clone()));
    }

    // 3. If any detached worktree points to a commit not already in branches,
    //    fetch all of them in a single `log --no-walk --no-show-signature`.
    let mut missing_commits: Vec<String> = Vec::new();
    for wt in &raw_worktrees {
        if !wt.bare
            && let Some(head) = wt.head.as_ref()
            && !commit_info.contains_key(head)
            && !missing_commits.contains(head)
        {
            missing_commits.push(head.clone());
        }
    }
    if !missing_commits.is_empty() {
        let mut args: Vec<&str> = Vec::with_capacity(missing_commits.len() + 4);
        args.extend([
            "log",
            "--no-walk",
            "--no-show-signature",
            "--format=%H%x00%ct%x00%s%x00",
        ]);
        for oid in &missing_commits {
            args.push(oid.as_str());
        }
        let log_out = git::run_status(&place.top, &args, &options, until)?;
        if log_out.success() {
            for (oid, time, subject) in parse_log(&log_out.stdout) {
                commit_info.insert(oid, (time, subject));
            }
        }
    }

    // Resolve each worktree's canonical top, handling separate git directories
    // (including submodules) where `git worktree list` prints the git directory
    // itself as the first entry.
    let mut worktrees = Vec::with_capacity(raw_worktrees.len());
    let mut resolved_main_top: Option<PathBuf> = None;
    for (idx, raw) in raw_worktrees.into_iter().enumerate() {
        if raw.bare {
            continue;
        }
        let (top, missing) = if idx == 0 {
            if place.git_dir == place.common {
                // We opened the main worktree directly: its top is place.top.
                (place.top.clone(), !place.top.is_dir())
            } else {
                // Opened from a linked worktree: accept the listed main top
                // only when place::find(top) resolves back to the same common
                // directory (rejecting a separate git dir printed by Git).
                let listed = fs::canonicalize(&raw.top).ok();
                let valid_main = listed.as_ref().and_then(|t| {
                    crate::place::find(t)
                        .filter(|found| found.common == place.common)
                        .map(|found| found.top)
                });
                let Some(main_top) = valid_main else {
                    continue;
                };
                (main_top, false)
            }
        } else {
            let canonical_top = fs::canonicalize(&raw.top);
            let missing = raw.prunable || canonical_top.is_err();
            (canonical_top.unwrap_or(raw.top), missing)
        };
        if idx == 0 {
            resolved_main_top = Some(top.clone());
        }
        let is_default = raw
            .branch
            .as_deref()
            .is_some_and(|b| default_branch.as_deref() == Some(b));
        let (committer_time, subject) = raw
            .head
            .as_deref()
            .and_then(|oid| commit_info.get(oid))
            .cloned()
            .unwrap_or_default();
        let wt_name = raw
            .branch
            .clone()
            .or_else(|| {
                top.file_name()
                    .and_then(|n| n.to_str())
                    .filter(|n| !n.is_empty())
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_else(|| "HEAD".into());
        worktrees.push(Worktree {
            top,
            name: wt_name,
            branch: raw.branch,
            head: raw.head,
            sha256: raw.sha256,
            committer_time,
            subject,
            is_main: idx == 0,
            is_default,
            missing,
        });
    }

    // Derive repository name from the resolved main worktree folder name.
    let name_top = resolved_main_top.as_deref().unwrap_or(&place.top);
    let name = name_top
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .or_else(|| {
            place
                .common
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
        })
        .unwrap_or("repository")
        .to_owned();

    Ok(Repository {
        common: place.common.clone(),
        name,
        default_branch,
        default_local_oid,
        default_remote_oid,
        branches: parsed_refs.branches,
        worktrees,
    })
}

struct RawWorktree {
    top: PathBuf,
    head: Option<String>,
    sha256: bool,
    branch: Option<String>,
    bare: bool,
    prunable: bool,
}

fn parse_worktrees(bytes: &[u8]) -> Result<Vec<RawWorktree>, ReadError> {
    let mut worktrees = Vec::new();
    let mut current: Option<RawWorktree> = None;

    for record in bytes.split(|&b| b == 0) {
        if record.is_empty() {
            if let Some(wt) = current.take() {
                worktrees.push(wt);
            }
            continue;
        }
        if let Some(path_bytes) = record.strip_prefix(b"worktree ") {
            if let Some(wt) = current.take() {
                worktrees.push(wt);
            }
            let path = bytes_to_pathbuf(path_bytes)?;
            current = Some(RawWorktree {
                top: path,
                head: None,
                sha256: false,
                branch: None,
                bare: false,
                prunable: false,
            });
            continue;
        }
        let Some(wt) = current.as_mut() else {
            continue;
        };
        if let Some(oid_bytes) = record.strip_prefix(b"HEAD ") {
            let oid = std::str::from_utf8(oid_bytes).map_err(|_| ReadError::Unchanged)?;
            wt.sha256 = oid.len() == 64;
            if !oid.is_empty() && !oid.bytes().all(|b| b == b'0') {
                wt.head = Some(oid.to_owned());
            }
        } else if let Some(ref_bytes) = record.strip_prefix(b"branch ") {
            let full = String::from_utf8_lossy(ref_bytes);
            let short = full.strip_prefix("refs/heads/").unwrap_or(&full);
            wt.branch = Some(short.to_owned());
        } else if record == b"bare" {
            wt.bare = true;
        } else if record == b"prunable" || record.starts_with(b"prunable ") {
            wt.prunable = true;
        }
    }
    if let Some(wt) = current {
        worktrees.push(wt);
    }
    Ok(worktrees)
}

#[cfg(unix)]
fn bytes_to_pathbuf(bytes: &[u8]) -> Result<PathBuf, ReadError> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    Ok(PathBuf::from(OsStr::from_bytes(bytes)))
}

#[cfg(not(unix))]
fn bytes_to_pathbuf(bytes: &[u8]) -> Result<PathBuf, ReadError> {
    let text = std::str::from_utf8(bytes).map_err(|_| ReadError::Unchanged)?;
    Ok(PathBuf::from(text))
}

struct ParsedRefs {
    branches: Vec<Branch>,
    /// `(short_name, resolved_oid)` if `refs/remotes/origin/HEAD` is a symref
    /// pointing under `refs/remotes/origin/`.
    origin_head: Option<(String, Option<String>)>,
    /// `short_name -> oid` for `refs/remotes/origin/<name>`.
    origin_branches: HashMap<String, String>,
}

fn parse_refs(bytes: &[u8]) -> Result<ParsedRefs, ReadError> {
    let mut branches = Vec::new();
    let mut origin_head = None;
    let mut origin_branches = HashMap::new();

    let mut fields = bytes.split(|&b| b == 0);
    while let Some(raw_ref) = fields.next() {
        let raw_ref = raw_ref.strip_prefix(b"\n").unwrap_or(raw_ref);
        if raw_ref.is_empty() {
            continue;
        }
        let (Some(oid), Some(time), Some(subject), Some(symref)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            break;
        };
        let refname = String::from_utf8_lossy(raw_ref).into_owned();
        let oid = String::from_utf8_lossy(oid).into_owned();
        let time = std::str::from_utf8(time)
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let subject = String::from_utf8_lossy(subject).into_owned();
        let symref = String::from_utf8_lossy(symref).into_owned();

        if refname == "refs/remotes/origin/HEAD" {
            if let Some(short) = symref.strip_prefix("refs/remotes/origin/")
                && !short.is_empty()
            {
                let resolved = (!oid.is_empty()).then_some(oid);
                origin_head = Some((short.to_owned(), resolved));
            }
        } else if let Some(short) = refname.strip_prefix("refs/heads/") {
            branches.push(Branch {
                name: short.to_owned(),
                refname,
                commit: oid,
                committer_time: time,
                subject,
            });
        } else if let Some(short) = refname.strip_prefix("refs/remotes/origin/")
            && !oid.is_empty()
        {
            origin_branches.insert(short.to_owned(), oid);
        }
    }

    Ok(ParsedRefs {
        branches,
        origin_head,
        origin_branches,
    })
}

fn parse_log(bytes: &[u8]) -> Vec<(String, i64, String)> {
    let mut out = Vec::new();
    let mut fields = bytes.split(|&b| b == 0);
    while let Some(raw_oid) = fields.next() {
        let raw_oid = raw_oid.strip_prefix(b"\n").unwrap_or(raw_oid);
        if raw_oid.is_empty() {
            continue;
        }
        let (Some(time), Some(subject)) = (fields.next(), fields.next()) else {
            break;
        };
        let oid = String::from_utf8_lossy(raw_oid).into_owned();
        let time = std::str::from_utf8(time)
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let subject = String::from_utf8_lossy(subject).into_owned();
        out.push((oid, time, subject));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{git::fixtures::git as run_git, place};
    use std::{process::Command, sync::mpsc, thread, time::Instant};

    fn later() -> Until {
        Until::new(Instant::now() + Duration::from_secs(15))
    }

    #[test]
    fn reads_worktrees_branches_default_and_detached_with_bounded_processes() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let main = root.join("demo-repo");
        fs::create_dir(&main).unwrap();
        run_git(&main, &["init", "-q"]);
        fs::write(main.join("a.txt"), "one\n").unwrap();
        run_git(&main, &["add", "-A"]);
        run_git(&main, &["commit", "-qm", "initial commit"]);
        let first = run_git(&main, &["rev-parse", "HEAD"]);

        fs::write(main.join("a.txt"), "two\n").unwrap();
        run_git(&main, &["commit", "-qam", "second commit"]);

        let wt_feat = root.join("wt-feat");
        run_git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/alpha",
                wt_feat.to_str().unwrap(),
            ],
        );

        let wt_detached = root.join("wt-detached");
        run_git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                wt_detached.to_str().unwrap(),
                &first,
            ],
        );

        let p = place::find(&main).unwrap();
        let before = git::spawned_count();
        let repo = read(&p, &later()).unwrap();
        // 2 calls (worktree list + for-each-ref) + 1 log --no-walk for detached commit.
        assert_eq!(git::spawned_count() - before, 3);
        assert_eq!(repo.name, "demo-repo");
        assert_eq!(repo.common, p.common);
        assert_eq!(repo.default_branch.as_deref(), Some("main"));
        assert_eq!(repo.branches.len(), 2);
        assert_eq!(repo.worktrees.len(), 3);

        let main_wt = &repo.worktrees[0];
        assert!(main_wt.is_main);
        assert!(main_wt.is_default);
        assert_eq!(main_wt.branch.as_deref(), Some("main"));
        assert_eq!(main_wt.subject, "second commit");

        let detached = repo
            .worktrees
            .iter()
            .find(|w| w.top == wt_detached)
            .unwrap();
        assert_eq!(detached.branch, None);
        assert_eq!(detached.head.as_deref(), Some(first.as_str()));
        assert_eq!(detached.subject, "initial commit");
        assert!(detached.committer_time > 0);
        assert!(!detached.is_default);

        // Stamp stays equal while nothing changes, and changes after a new commit.
        let s1 = stamp(&p);
        let s2 = stamp(&p);
        assert_eq!(s1, s2);
        fs::write(wt_feat.join("b.txt"), "x\n").unwrap();
        run_git(&wt_feat, &["add", "-A"]);
        run_git(&wt_feat, &["commit", "-qm", "feat commit"]);
        assert_ne!(s1, stamp(&p));
    }

    #[test]
    fn follows_origin_head_for_default_branch_and_handles_unborn_repo() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();

        // Unborn repository (no commit yet).
        let unborn = root.join("empty-repo");
        fs::create_dir(&unborn).unwrap();
        run_git(&unborn, &["init", "-q", "-b", "develop"]);
        let p_unborn = place::find(&unborn).unwrap();
        let repo = read(&p_unborn, &later()).unwrap();
        assert_eq!(repo.worktrees.len(), 1);
        assert_eq!(repo.worktrees[0].head, None);
        assert_eq!(repo.worktrees[0].branch.as_deref(), Some("develop"));
        assert_eq!(repo.default_branch.as_deref(), Some("develop"));

        // Repository with origin/HEAD pointing to trunk even though main exists.
        let main = root.join("with-origin");
        fs::create_dir(&main).unwrap();
        run_git(&main, &["init", "-q", "-b", "main"]);
        fs::write(main.join("f.txt"), "1\n").unwrap();
        run_git(&main, &["add", "-A"]);
        run_git(&main, &["commit", "-qm", "root"]);
        let head = run_git(&main, &["rev-parse", "HEAD"]);
        run_git(&main, &["branch", "trunk"]);
        run_git(&main, &["update-ref", "refs/remotes/origin/trunk", &head]);
        run_git(
            &main,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/trunk",
            ],
        );
        let p_origin = place::find(&main).unwrap();
        let before = git::spawned_count();
        let repo = read(&p_origin, &later()).unwrap();
        // No detached worktrees: only 2 Git processes!
        assert_eq!(git::spawned_count() - before, 2);
        assert_eq!(repo.default_branch.as_deref(), Some("trunk"));
        assert_eq!(repo.default_remote_oid.as_deref(), Some(head.as_str()));
        assert_eq!(repo.default_local_oid.as_deref(), Some(head.as_str()));
        assert!(!repo.worktrees[0].is_default);
    }

    #[test]
    fn detached_log_never_runs_gpg_program_even_when_show_signature_is_enabled() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let repo_dir = root.join("signed-repo");
        fs::create_dir(&repo_dir).unwrap();
        run_git(&repo_dir, &["init", "-q"]);
        fs::write(repo_dir.join("a.txt"), "hello\n").unwrap();
        run_git(&repo_dir, &["add", "-A"]);
        run_git(&repo_dir, &["commit", "-qm", "unsigned"]);
        let tree = run_git(&repo_dir, &["rev-parse", "HEAD^{tree}"]);

        // Write a commit object carrying a gpgsig header without requiring gpg.
        let commit_payload = format!(
            "tree {tree}\n\
             author Test <test@example.com> 1700000000 +0000\n\
             committer Test <test@example.com> 1700000000 +0000\n\
             gpgsig -----BEGIN PGP SIGNATURE-----\n \n fake\n -----END PGP SIGNATURE-----\n\n\
             signed commit\n"
        );
        let mut hash = std::process::Command::new("git")
            .args([
                "-C",
                repo_dir.to_str().unwrap(),
                "hash-object",
                "-t",
                "commit",
                "-w",
                "--stdin",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        hash.stdin
            .take()
            .unwrap()
            .write_all(commit_payload.as_bytes())
            .unwrap();
        let out = hash.wait_with_output().unwrap();
        assert!(out.status.success());
        let signed_oid = String::from_utf8(out.stdout).unwrap().trim().to_owned();

        // Detach HEAD onto the signed commit (not pointed to by any branch).
        run_git(&repo_dir, &["checkout", "-q", "--detach", &signed_oid]);

        // Configure a marker gpg.program and enable log.showSignature.
        let marker = root.join("gpg-ran");
        let script = root.join("fake-gpg.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\necho ran > \"{}\"\nexit 0\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        run_git(&repo_dir, &["config", "log.showSignature", "true"]);
        run_git(
            &repo_dir,
            &["config", "gpg.program", script.to_str().unwrap()],
        );

        // Verify the harness itself triggers gpg.program without --no-show-signature.
        let probe = std::process::Command::new("git")
            .args([
                "-C",
                repo_dir.to_str().unwrap(),
                "log",
                "--no-walk",
                &signed_oid,
            ])
            .output()
            .unwrap();
        assert!(probe.status.success());
        assert!(
            marker.exists(),
            "control probe must prove gpg.program runs without --no-show-signature"
        );
        fs::remove_file(&marker).unwrap();

        // Reading through repository::read passes --no-show-signature so gpg.program never runs.
        let p = place::find(&repo_dir).unwrap();
        let repo = read(&p, &later()).unwrap();
        assert!(
            !marker.exists(),
            "gpg.program must not run during repository::read"
        );
        assert_eq!(repo.worktrees[0].subject, "signed commit");
    }

    #[test]
    fn handles_separate_git_dir_from_both_sides_and_submodules() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();

        // 1. Repository with --separate-git-dir and a linked worktree.
        let main_wt = root.join("sep-main");
        let git_store = root.join("sep-store.git");
        fs::create_dir(&main_wt).unwrap();
        run_git(
            &main_wt,
            &[
                "init",
                "-q",
                "--separate-git-dir",
                git_store.to_str().unwrap(),
            ],
        );
        fs::write(main_wt.join("a.txt"), "hi\n").unwrap();
        run_git(&main_wt, &["add", "-A"]);
        run_git(&main_wt, &["commit", "-qm", "sep init"]);

        let linked_wt = root.join("sep-linked");
        run_git(
            &main_wt,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat",
                linked_wt.to_str().unwrap(),
            ],
        );

        // Opened from main worktree (place.git_dir == place.common): main top
        // is main_wt, not git_store.
        let p_main = place::find(&main_wt).unwrap();
        assert_eq!(p_main.top, main_wt);
        assert_eq!(p_main.git_dir, git_store);
        assert_eq!(p_main.common, git_store);
        let r_from_main = read(&p_main, &later()).unwrap();
        assert_eq!(r_from_main.name, "sep-main");
        assert_eq!(r_from_main.worktrees.len(), 2);
        assert_eq!(r_from_main.worktrees[0].top, main_wt);
        assert_eq!(r_from_main.worktrees[1].top, linked_wt);

        // Opened from linked worktree: git_store is NOT accepted as a worktree top.
        let p_linked = place::find(&linked_wt).unwrap();
        assert_ne!(p_linked.git_dir, p_linked.common);
        let r_from_linked = read(&p_linked, &later()).unwrap();
        assert!(
            !r_from_linked.worktrees.iter().any(|w| w.top == git_store),
            "separate git dir must never appear as a worktree"
        );
        assert!(r_from_linked.worktrees.iter().any(|w| w.top == linked_wt));

        // 2. Submodule (uses .git file pointing into parent's .git/modules/sub).
        let sub_src = root.join("sub-src");
        let parent = root.join("parent");
        fs::create_dir(&sub_src).unwrap();
        fs::create_dir(&parent).unwrap();
        run_git(&sub_src, &["init", "-q"]);
        fs::write(sub_src.join("s.txt"), "sub\n").unwrap();
        run_git(&sub_src, &["add", "-A"]);
        run_git(&sub_src, &["commit", "-qm", "sub init"]);

        run_git(&parent, &["init", "-q"]);
        run_git(
            &parent,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                sub_src.to_str().unwrap(),
                "child-mod",
            ],
        );
        run_git(&parent, &["commit", "-qm", "add sub"]);

        let sub_wt = parent.join("child-mod");
        let p_sub = place::find(&sub_wt).unwrap();
        let r_sub = read(&p_sub, &later()).unwrap();
        assert_eq!(r_sub.name, "child-mod");
        assert_eq!(r_sub.worktrees.len(), 1);
        assert_eq!(r_sub.worktrees[0].top, sub_wt);
    }

    #[test]
    fn a_pipe_in_place_of_a_reference_does_not_hold_the_reader() {
        let root = tempfile::tempdir().unwrap();
        run_git(root.path(), &["init", "-q"]);
        let p = place::find(root.path()).unwrap();
        let origin = p.common.join("refs/remotes/origin");
        fs::create_dir_all(&origin).unwrap();
        let made = Command::new("mkfifo").arg(origin.join("HEAD")).status();
        assert!(made.unwrap().success());

        let (tell, told) = mpsc::channel();
        thread::spawn(move || {
            let _ = tell.send(stamped_paths(&p.common));
        });
        let paths = told.recv_timeout(Duration::from_secs(10));
        assert!(paths.expect("an answer").contains(&origin.join("HEAD")));
    }

    #[test]
    fn stamp_detects_origin_head_target_and_reftable_changes_and_non_utf8_branch() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("stamp-repo");
        fs::create_dir(&dir).unwrap();
        run_git(&dir, &["init", "-q"]);
        fs::write(dir.join("a.txt"), "1\n").unwrap();
        run_git(&dir, &["add", "-A"]);
        run_git(&dir, &["commit", "-qm", "c1"]);
        let c1 = run_git(&dir, &["rev-parse", "HEAD"]);
        fs::write(dir.join("a.txt"), "2\n").unwrap();
        run_git(&dir, &["commit", "-qam", "c2"]);
        let c2 = run_git(&dir, &["rev-parse", "HEAD"]);

        run_git(&dir, &["update-ref", "refs/remotes/origin/custom", &c1]);
        run_git(
            &dir,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/custom",
            ],
        );

        let p = place::find(&dir).unwrap();
        let s_before = stamp(&p);
        // Update the target ref pointed to by origin/HEAD (a non-standard name).
        run_git(&dir, &["update-ref", "refs/remotes/origin/custom", &c2]);
        // Write a different length so the stamp changes even within one second.
        let target_ref = p.common.join("refs/remotes/origin/custom");
        fs::write(&target_ref, format!("{c2}\n\n")).unwrap();
        let s_after_origin = stamp(&p);
        assert_ne!(s_before, s_after_origin);

        // Changing reftable/tables.list also changes the stamp.
        let rt_dir = p.common.join("reftable");
        fs::create_dir_all(&rt_dir).unwrap();
        fs::write(rt_dir.join("tables.list"), "0001.ref\n").unwrap();
        let s_rt1 = stamp(&p);
        fs::write(rt_dir.join("tables.list"), "0001.ref\n0002.ref\n").unwrap();
        let s_rt2 = stamp(&p);
        assert_ne!(s_rt1, s_rt2);

        // Non-UTF-8 branch name in parse_worktrees does not fail the repository.
        let raw = b"worktree /tmp/wt\x00\
            HEAD 1111111111111111111111111111111111111111\x00\
            branch refs/heads/feat-\xff\x00\x00";
        let parsed = parse_worktrees(raw).unwrap();
        assert_eq!(parsed.len(), 1);
        assert!(parsed[0].branch.as_deref().unwrap().starts_with("feat-"));
    }

    #[test]
    fn custom_main_branch_reads_and_stamps_its_origin_ref_without_origin_head() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("custom-default");
        fs::create_dir(&dir).unwrap();
        run_git(&dir, &["init", "-q", "-b", "release/stable"]);
        fs::write(dir.join("base.txt"), "v1\n").unwrap();
        run_git(&dir, &["add", "-A"]);
        run_git(&dir, &["commit", "-qm", "v1"]);
        let stale_local = run_git(&dir, &["rev-parse", "HEAD"]);

        // Simulate a newer upstream commit on origin/release/stable while local
        // release/stable stays behind (and no refs/remotes/origin/HEAD exists).
        fs::write(dir.join("other.txt"), "upstream\n").unwrap();
        run_git(&dir, &["add", "-A"]);
        run_git(&dir, &["commit", "-qm", "upstream"]);
        let upstream = run_git(&dir, &["rev-parse", "HEAD"]);
        run_git(
            &dir,
            &[
                "update-ref",
                "refs/remotes/origin/release/stable",
                &upstream,
            ],
        );

        // Create a feature worktree off upstream, then reset local release/stable back.
        let feat = root.join("feat-wt");
        run_git(
            &dir,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/mine",
                feat.to_str().unwrap(),
                &upstream,
            ],
        );
        fs::write(feat.join("mine.txt"), "mine\n").unwrap();
        run_git(&feat, &["add", "-A"]);
        run_git(&feat, &["commit", "-qm", "mine"]);
        run_git(&dir, &["reset", "-q", "--hard", &stale_local]);

        let p = place::find(&dir).unwrap();
        let s1 = stamp(&p);
        let before = git::spawned_count();
        let repo = read(&p, &later()).unwrap();
        assert_eq!(git::spawned_count() - before, 2);
        assert_eq!(repo.default_branch.as_deref(), Some("release/stable"));
        assert_eq!(
            repo.default_local_oid.as_deref(),
            Some(stale_local.as_str())
        );
        assert_eq!(repo.default_remote_oid.as_deref(), Some(upstream.as_str()));

        // Feature worktree diffs against upstream (not stale_local), so
        // other.txt is NOT counted as our change.
        let feat_wt = repo.worktrees.iter().find(|w| w.top == feat).unwrap();
        let ch = crate::changes::read(&repo, feat_wt, None, &later()).unwrap();
        assert_eq!(ch.base.as_deref(), Some(upstream.as_str()));
        assert_eq!(ch.files.len(), 1);
        assert_eq!(ch.files[0].path, "mine.txt");

        // Updating refs/remotes/origin/release/stable changes the stamp.
        let origin_ref = p.common.join("refs/remotes/origin/release/stable");
        fs::write(&origin_ref, format!("{stale_local}\n\n")).unwrap();
        assert_ne!(s1, stamp(&p));
    }
}
