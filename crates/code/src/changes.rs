//! Read all changes in a worktree from its base commit to the working tree on
//! disk, with line counts, last-work time, and working-tree Git safety guards.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fmt,
    fs::{self, File, Metadata},
    io::{self, Read},
    os::fd::{AsFd, BorrowedFd},
    path::{Component, Path},
    sync::Mutex,
    time::{Duration, UNIX_EPOCH},
};

use rustix::{
    fs::{AtFlags, CWD, FileType, Mode, OFlags, openat, statat},
    io::Errno,
};
use serde::{Deserialize, Serialize};

use crate::{
    Until,
    git::{self, OwnConfig, ReadError, RunOptions, WorktreeConfig},
    repository::{Repository, Worktree},
};

/// Default per-command timeout for worktree change reads.
pub const TIMEOUT: Duration = Duration::from_secs(15);

/// Well-known empty tree object ID for SHA-1 repositories.
const EMPTY_TREE_SHA1: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// Well-known empty tree object ID for SHA-256 repositories.
const EMPTY_TREE_SHA256: &str = "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321";

/// Window (in seconds) within which a differing worktree counts as "Being changed".
pub const BEING_CHANGED_WINDOW_SECS: i64 = 14 * 86_400;

/// Kind of change for one file in a worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChangeStatus {
    /// Modified relative to base.
    Modified,
    /// Added (tracked/staged) relative to base.
    Added,
    /// Deleted relative to base.
    Deleted,
    /// Renamed relative to base.
    Renamed,
    /// Copied relative to base.
    Copied,
    /// File type changed (for example regular file to symlink).
    TypeChanged,
    /// New untracked file on disk.
    Untracked,
}

/// One changed file in a worktree relative to its base.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    /// Worktree-relative path using `/` separators.
    pub path: String,
    /// Previous worktree-relative path when renamed or copied.
    pub from: Option<String>,
    /// Kind of change.
    pub status: ChangeStatus,
    /// Added lines (`None` when binary or counts are unavailable).
    pub added: Option<u64>,
    /// Removed lines (`None` when binary or counts are unavailable).
    pub removed: Option<u64>,
    /// Whether the file is binary or exceeds [`git::BIG`].
    pub binary: bool,
}

/// All changes in one worktree from its base commit to the working tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeChanges {
    /// Full commit ID of the base commit (`None` when the branch is unborn and
    /// diffed against the empty tree).
    pub base: Option<String>,
    /// True when `git merge-base` exited 1 (no common ancestor) so `base` fell
    /// back to `HEAD`.
    pub no_common_ancestor: bool,
    /// Changed files (tracked differences plus untracked files).
    pub files: Vec<ChangedFile>,
    /// Sum of known added line counts across `files`.
    pub total_added: u64,
    /// Sum of known removed line counts across `files`.
    pub total_removed: u64,
    /// Newest of `HEAD`'s commit time and the newest mtime among changed files
    /// on disk (or nearest existing parent folder when only deletions exist).
    pub last_work: i64,
}

impl WorktreeChanges {
    /// Whether this worktree counts as "Being changed" at `now_unix`: it
    /// differs from its base and was worked on within the last 14 days.
    pub fn is_being_changed(&self, now_unix: i64) -> bool {
        !self.files.is_empty()
            && self.last_work >= now_unix.saturating_sub(BEING_CHANGED_WINDOW_SECS)
    }
}

/// Why reading a worktree's changes failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangesError {
    /// The worktree folder no longer exists on disk.
    MissingWorktree,
    /// The read was explicitly cancelled.
    Cancelled,
    /// A command exceeded its deadline.
    TimedOut,
    /// The repository's configuration could not be read, so there is no diff.
    ConfigFailed,
    /// The folder with the diff's own configuration could not be made.
    FolderFailed,
    /// `git merge-base` exited with a real Git error (e.g. 128).
    MergeBaseFailed,
    /// Another Git command failed.
    GitFailed,
}

impl fmt::Display for ChangesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingWorktree => write!(f, "Worktree folder is missing"),
            Self::Cancelled => write!(f, "Cancelled"),
            Self::TimedOut => write!(f, "Git timed out"),
            Self::ConfigFailed => write!(f, "Could not read repository Git configuration"),
            Self::FolderFailed => write!(f, "Could not make a private folder for Git"),
            Self::MergeBaseFailed => write!(f, "Could not find merge base"),
            Self::GitFailed => write!(f, "Git failed to read changes"),
        }
    }
}

impl std::error::Error for ChangesError {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CachedMergeBase {
    Found(String),
    NoneInCommon,
}

/// Thread-safe cache of `git merge-base` results keyed by `(head_oid, target_oids)`.
#[derive(Debug, Default)]
pub struct MergeBaseCache {
    entries: Mutex<HashMap<(String, Vec<String>), CachedMergeBase>>,
}

impl MergeBaseCache {
    /// Create an empty merge-base cache.
    pub fn new() -> Self {
        Self::default()
    }

    fn get(&self, head: &str, targets: &[String]) -> Option<CachedMergeBase> {
        let guard = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.get(&(head.to_owned(), targets.to_vec())).cloned()
    }

    fn insert(&self, head: String, targets: Vec<String>, value: CachedMergeBase) {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.insert((head, targets), value);
    }
}

/// Result of attempting to resolve or open a relative path safely inside a
/// canonical worktree root.
#[derive(Debug)]
pub enum SafePathError {
    /// The relative path is invalid (absolute, `..`, `.git`, or NUL).
    InvalidPath,
    /// A symlink was encountered in any component of the path.
    Symlink,
    /// The target is not a regular file (or intermediate is not a directory).
    NotRegular,
    /// The path does not exist.
    NotFound,
    /// Underlying filesystem error.
    Io(io::Error),
}

/// The names in `rel`, a worktree-relative path that leads neither out of the
/// worktree nor into `.git`.
fn safe_names(rel: &str) -> Result<Vec<&OsStr>, SafePathError> {
    if rel.is_empty() || rel.contains('\0') {
        return Err(SafePathError::InvalidPath);
    }
    let mut parts = Vec::new();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => {
                if seg == ".git" {
                    return Err(SafePathError::InvalidPath);
                }
                parts.push(seg);
            }
            _ => return Err(SafePathError::InvalidPath),
        }
    }
    if parts.is_empty() {
        return Err(SafePathError::InvalidPath);
    }
    Ok(parts)
}

/// Inspect `rel` inside canonical `top` with `symlink_metadata`, refusing any
/// symlink in any intermediate or final component.
pub fn lstat_inside_worktree(top: &Path, rel: &str) -> Result<Metadata, SafePathError> {
    let parts = safe_names(rel)?;
    let mut cur = top.to_path_buf();
    for (idx, seg) in parts.iter().enumerate() {
        cur.push(seg);
        let meta = match fs::symlink_metadata(&cur) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(SafePathError::NotFound);
            }
            Err(err) => return Err(SafePathError::Io(err)),
        };
        if meta.file_type().is_symlink() {
            return Err(SafePathError::Symlink);
        }
        let is_last = idx + 1 == parts.len();
        if !is_last {
            if !meta.is_dir() {
                return Err(SafePathError::NotRegular);
            }
        } else {
            return Ok(meta);
        }
    }
    Err(SafePathError::InvalidPath)
}

/// Open a regular file at `rel` inside canonical `top`, refusing symlinks in
/// any component, non-regular files, `.git`, and any path escaping `top`. Each
/// folder is opened in the one above it, so one that another program replaces
/// meanwhile leads nowhere else.
pub fn open_inside_worktree(top: &Path, rel: &str) -> Result<(File, Metadata), SafePathError> {
    let mut names = safe_names(rel)?;
    let name = names.pop().ok_or(SafePathError::InvalidPath)?;
    // Going through a folder takes less than the right to list it.
    #[cfg(target_os = "linux")]
    let through = OFlags::PATH;
    #[cfg(not(target_os = "linux"))]
    let through = OFlags::RDONLY;
    let folder = through | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut parent = openat(CWD, top, folder, Mode::empty())
        .map_err(|error| refused(CWD, top.as_os_str(), error))?;
    for name in names {
        parent = openat(&parent, name, folder, Mode::empty())
            .map_err(|error| refused(parent.as_fd(), name, error))?;
    }
    // A pipe without a writer would otherwise hold the open for good.
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = openat(&parent, name, flags, Mode::empty())
        .map_err(|error| refused(parent.as_fd(), name, error))?;
    let file = File::from(file);
    let meta = file.metadata().map_err(SafePathError::Io)?;
    if !meta.is_file() {
        return Err(SafePathError::NotRegular);
    }
    Ok((file, meta))
}

/// Say what stood in the way at `name`. Systems differ in the error they give
/// for a link, so look at what is there.
fn refused(parent: BorrowedFd<'_>, name: &OsStr, error: Errno) -> SafePathError {
    if error == Errno::NOENT {
        return SafePathError::NotFound;
    }
    match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => match FileType::from_raw_mode(stat.st_mode) {
            FileType::Symlink => SafePathError::Symlink,
            // Where a folder of the path should be.
            FileType::RegularFile if error == Errno::NOTDIR => SafePathError::NotRegular,
            FileType::RegularFile | FileType::Directory => SafePathError::Io(error.into()),
            _ => SafePathError::NotRegular,
        },
        Err(Errno::NOENT) => SafePathError::NotFound,
        Err(_) => SafePathError::Io(error.into()),
    }
}

/// Read all changes in `worktree` of `repo` using [`TIMEOUT`] per Git command.
pub fn read(
    repo: &Repository,
    worktree: &Worktree,
    cache: Option<&MergeBaseCache>,
    until: &Until,
) -> Result<WorktreeChanges, ChangesError> {
    read_with_timeout(repo, worktree, cache, TIMEOUT, until)
}

/// Read all changes in `worktree` of `repo` with an explicit per-command timeout.
pub fn read_with_timeout(
    repo: &Repository,
    worktree: &Worktree,
    cache: Option<&MergeBaseCache>,
    timeout: Duration,
    until: &Until,
) -> Result<WorktreeChanges, ChangesError> {
    if until.is_cancelled() {
        return Err(ChangesError::Cancelled);
    }
    if until.passed() {
        return Err(ChangesError::TimedOut);
    }
    if worktree.missing || !worktree.top.is_dir() {
        return Err(ChangesError::MissingWorktree);
    }

    // 1. Resolve diff base (0 processes when unborn, on default branch, no
    //    default branch, or cached by commit IDs; otherwise 1 merge-base call).
    let (diff_target, base_commit, no_common_ancestor) =
        resolve_base(repo, worktree, cache, timeout, until)?;

    // 2. Read what the diff has to know of THIS worktree's configuration right
    //    before it (never cached). If this fails, refuse to diff.
    let wt_cfg = git::worktree_config(&worktree.top, timeout, until).map_err(|err| {
        if until.is_cancelled() {
            ChangesError::Cancelled
        } else if err == ReadError::TimedOut {
            ChangesError::TimedOut
        } else {
            ChangesError::ConfigFailed
        }
    })?;

    // 3. Tracked diff from base to working tree in one process, unbounded output.
    let diff = diff_tracked(repo, &worktree.top, &diff_target, &wt_cfg, timeout, until)?;
    let mut files = parse_raw_numstat(&diff)?;

    // 4. Untracked files in one process. Preserve personal core.excludesFile
    //    only when the repository/worktree does not set its own (repo wins).
    let global_excludes = (!wt_cfg.has_excludes_file)
        .then(|| git::global_excludes_file(until))
        .flatten();
    let ls_config = git::ls_excludes_config(wt_cfg.has_excludes_file, global_excludes.as_deref());
    let ls_args = untracked_command_args();
    let ls_opts = RunOptions {
        limit: None,
        timeout,
        work_tree: Some(&worktree.top),
        config: &ls_config,
    };
    let ls_out = git::run_status(&worktree.top, &ls_args, &ls_opts, until)
        .map_err(|err| map_git_err(err, until, ChangesError::GitFailed))?;
    if !ls_out.success() {
        return Err(ChangesError::GitFailed);
    }
    let untracked = parse_untracked(&ls_out.stdout);

    // 5. Reconcile `git rm --cached` (Deleted in diff AND present in untracked)
    //    and binary files that may only have been touched, using one batched
    //    `hash-object --no-filters --stdin-paths` across all regular files
    //    (including files over `git::BIG`), refusing symlinks in any path
    //    component.
    let mut untracked_set: HashSet<String> = untracked.iter().cloned().collect();
    let mut to_hash: Vec<(usize, String, String)> = Vec::new();
    let mut reconciled = Vec::with_capacity(files.len() + untracked.len());
    for mut parsed in files.drain(..) {
        if parsed.file.status == ChangeStatus::Deleted && untracked_set.remove(&parsed.file.path) {
            let slot = reconciled.len();
            if let Some(old_oid) = parsed.old_oid.take()
                && base_commit.is_some()
                && lstat_inside_worktree(&worktree.top, &parsed.file.path)
                    .is_ok_and(|meta| meta.is_file())
            {
                to_hash.push((slot, parsed.file.path.clone(), old_oid));
            }
            parsed.file.status = ChangeStatus::Modified;
            parsed.file.added = None;
            parsed.file.removed = None;
            parsed.file.binary = false;
            reconciled.push(Some(parsed.file));
        } else {
            if parsed.maybe_touched
                && parsed.file.binary
                && let Some(old_oid) = parsed.old_oid.take()
                && lstat_inside_worktree(&worktree.top, &parsed.file.path)
                    .is_ok_and(|meta| meta.is_file())
            {
                to_hash.push((reconciled.len(), parsed.file.path.clone(), old_oid));
            }
            reconciled.push(Some(parsed.file));
        }
    }

    if !to_hash.is_empty()
        && let Some(hashed) = hash_worktree_files(&worktree.top, &to_hash, timeout, until)?
    {
        for ((slot, _path, old_oid), disk_oid) in to_hash.iter().zip(hashed.iter()) {
            if disk_oid.eq_ignore_ascii_case(old_oid) {
                // Identical to base blob: not changed.
                reconciled[*slot] = None;
            }
        }
    }

    let mut resolved_files: Vec<ChangedFile> = reconciled.into_iter().flatten().collect();

    let mut untracked_mtimes: Vec<i64> = Vec::new();
    for path in untracked {
        if !untracked_set.contains(&path) {
            continue;
        }
        if until.is_cancelled() {
            return Err(ChangesError::Cancelled);
        }
        if until.passed() {
            return Err(ChangesError::TimedOut);
        }
        let (added, binary, mtime) = count_untracked_file(&worktree.top, &path);
        if let Some(m) = mtime {
            untracked_mtimes.push(m);
        }
        resolved_files.push(ChangedFile {
            path,
            from: None,
            status: ChangeStatus::Untracked,
            added,
            removed: if binary || added.is_none() {
                None
            } else {
                Some(0)
            },
            binary,
        });
    }

    // 6. Compute time of last work: newest of HEAD commit time and mtimes of
    //    all changed files on disk (or nearest existing parent folder when
    //    every change is a deletion).
    let mut last_work = worktree.committer_time;
    let mut any_on_disk = false;
    for m in untracked_mtimes {
        any_on_disk = true;
        last_work = last_work.max(m);
    }
    for entry in &resolved_files {
        if matches!(
            entry.status,
            ChangeStatus::Deleted | ChangeStatus::Untracked
        ) {
            continue;
        }
        if let Ok(meta) = lstat_inside_worktree(&worktree.top, &entry.path) {
            any_on_disk = true;
            last_work = last_work.max(mtime_secs(&meta));
        }
    }
    if !resolved_files.is_empty() && !any_on_disk {
        for entry in &resolved_files {
            if let Some(dir_mtime) = nearest_parent_mtime(&worktree.top, &entry.path) {
                last_work = last_work.max(dir_mtime);
            }
        }
    }

    let mut total_added = 0u64;
    let mut total_removed = 0u64;
    for entry in &resolved_files {
        total_added = total_added.saturating_add(entry.added.unwrap_or(0));
        total_removed = total_removed.saturating_add(entry.removed.unwrap_or(0));
    }

    Ok(WorktreeChanges {
        base: base_commit,
        no_common_ancestor,
        files: resolved_files,
        total_added,
        total_removed,
        last_work,
    })
}

/// What Git says of the tracked files at `top` against `target`, with no more
/// of the repository's configuration than `config`.
fn diff_tracked(
    repo: &Repository,
    top: &Path,
    target: &str,
    config: &WorktreeConfig,
    timeout: Duration,
    until: &Until,
) -> Result<Vec<u8>, ChangesError> {
    let options = RunOptions {
        limit: None,
        timeout,
        work_tree: Some(top),
        config: &config.settings,
    };
    let own = OwnConfig::new(&repo.common, config).map_err(|error| match error.kind() {
        io::ErrorKind::InvalidData => ChangesError::ConfigFailed,
        _ => ChangesError::FolderFailed,
    })?;
    let output = own
        .run_status(top, &diff_command_args(target), &options, until)
        .map_err(|err| map_git_err(err, until, ChangesError::GitFailed))?;
    if !output.success() {
        return Err(ChangesError::GitFailed);
    }
    Ok(output.stdout)
}

fn diff_command_args(diff_target: &str) -> [&str; 16] {
    [
        "-c",
        "core.fsmonitor=false",
        // Otherwise `git diff` takes the index lock and rewrites the index
        // when a file was only touched, whatever GIT_OPTIONAL_LOCKS says.
        "-c",
        "diff.autoRefreshIndex=false",
        "diff",
        "--raw",
        "--numstat",
        "-z",
        "--no-color",
        "--no-abbrev",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=dirty",
        "-M",
        diff_target,
        "--",
    ]
}

fn untracked_command_args() -> [&'static str; 6] {
    [
        "-c",
        "core.fsmonitor=false",
        "ls-files",
        "-z",
        "--others",
        "--exclude-standard",
    ]
}

fn map_git_err(err: ReadError, until: &Until, fallback: ChangesError) -> ChangesError {
    if until.is_cancelled() {
        ChangesError::Cancelled
    } else if err == ReadError::TimedOut {
        ChangesError::TimedOut
    } else {
        fallback
    }
}

fn resolve_base(
    repo: &Repository,
    worktree: &Worktree,
    cache: Option<&MergeBaseCache>,
    timeout: Duration,
    until: &Until,
) -> Result<(String, Option<String>, bool), ChangesError> {
    let Some(head) = worktree.head.as_deref() else {
        let empty = if worktree.sha256 {
            EMPTY_TREE_SHA256
        } else {
            EMPTY_TREE_SHA1
        };
        return Ok((empty.to_owned(), None, false));
    };

    if worktree.is_default || repo.default_branch.is_none() {
        return Ok((head.to_owned(), Some(head.to_owned()), false));
    }

    let mut targets: Vec<String> = Vec::with_capacity(2);
    if let Some(local) = repo.default_local_oid.as_ref() {
        targets.push(local.clone());
    }
    if let Some(remote) = repo.default_remote_oid.as_ref()
        && !targets.contains(remote)
    {
        targets.push(remote.clone());
    }
    if targets.is_empty() || (targets.len() == 1 && targets[0] == head) {
        return Ok((head.to_owned(), Some(head.to_owned()), false));
    }

    // Deepening a shallow repository can change the merge-base for the exact
    // same commit IDs (found or none in common), so neither read nor populate
    // the cache while `<common>/shallow` exists.
    let cache = (!repo.common.join("shallow").exists())
        .then_some(cache)
        .flatten();

    if let Some(cached) = cache.and_then(|c| c.get(head, &targets)) {
        return Ok(match cached {
            CachedMergeBase::Found(oid) => (oid.clone(), Some(oid), false),
            CachedMergeBase::NoneInCommon => (head.to_owned(), Some(head.to_owned()), true),
        });
    }

    let mut args: Vec<&str> = Vec::with_capacity(targets.len() + 2);
    args.push("merge-base");
    args.push(head);
    for t in &targets {
        args.push(t.as_str());
    }
    let options = RunOptions {
        limit: Some(256),
        timeout,
        work_tree: Some(&worktree.top),
        config: &[],
    };
    let output = git::run_status(&worktree.top, &args, &options, until)
        .map_err(|err| map_git_err(err, until, ChangesError::MergeBaseFailed))?;
    match output.status {
        Some(0) => {
            let oid = std::str::from_utf8(&output.stdout)
                .map_err(|_| ChangesError::MergeBaseFailed)?
                .trim()
                .to_owned();
            if oid.is_empty() {
                return Err(ChangesError::MergeBaseFailed);
            }
            if let Some(cache) = cache {
                cache.insert(
                    head.to_owned(),
                    targets,
                    CachedMergeBase::Found(oid.clone()),
                );
            }
            Ok((oid.clone(), Some(oid), false))
        }
        // Exit 1 means no common ancestor; fall back to HEAD (not an error).
        Some(1) => {
            if let Some(cache) = cache {
                cache.insert(head.to_owned(), targets, CachedMergeBase::NoneInCommon);
            }
            Ok((head.to_owned(), Some(head.to_owned()), true))
        }
        _ => Err(ChangesError::MergeBaseFailed),
    }
}

struct RawEntry {
    status: ChangeStatus,
    from: Option<String>,
    path: String,
    old_oid: Option<String>,
    maybe_touched: bool,
}

struct ParsedDiffEntry {
    file: ChangedFile,
    old_oid: Option<String>,
    /// Whether Git lists this file because its time or size on disk is not the
    /// index's, without saying that its content differs from the base.
    maybe_touched: bool,
}

fn parse_raw_numstat(bytes: &[u8]) -> Result<Vec<ParsedDiffEntry>, ChangesError> {
    let mut fields = bytes.split(|&b| b == 0).peekable();
    let mut raw_entries: Vec<RawEntry> = Vec::new();

    // First section: `--raw -z` records, each starting with `:`.
    while let Some(&field) = fields.peek() {
        if field.is_empty() {
            fields.next();
            continue;
        }
        if !field.starts_with(b":") || field.contains(&b'\t') {
            break;
        }
        let meta =
            std::str::from_utf8(fields.next().unwrap()).map_err(|_| ChangesError::GitFailed)?;
        let parts: Vec<&str> = meta
            .strip_prefix(':')
            .ok_or(ChangesError::GitFailed)?
            .split(' ')
            .collect();
        if parts.len() < 5 {
            return Err(ChangesError::GitFailed);
        }
        let old_oid_raw = parts[2];
        let old_oid = (!old_oid_raw.is_empty() && !old_oid_raw.bytes().all(|b| b == b'0'))
            .then(|| old_oid_raw.to_owned());
        let status_code = parts[4].chars().next().ok_or(ChangesError::GitFailed)?;
        let status = match status_code {
            'A' => ChangeStatus::Added,
            'D' => ChangeStatus::Deleted,
            'R' => ChangeStatus::Renamed,
            'C' => ChangeStatus::Copied,
            'T' => ChangeStatus::TypeChanged,
            _ => ChangeStatus::Modified,
        };
        let maybe_touched =
            status_code == 'M' && parts[0] == parts[1] && parts[3].bytes().all(|b| b == b'0');
        let (from, path) = if matches!(status, ChangeStatus::Renamed | ChangeStatus::Copied) {
            let old =
                String::from_utf8_lossy(fields.next().ok_or(ChangesError::GitFailed)?).into_owned();
            let new =
                String::from_utf8_lossy(fields.next().ok_or(ChangesError::GitFailed)?).into_owned();
            (Some(old), new)
        } else {
            let p =
                String::from_utf8_lossy(fields.next().ok_or(ChangesError::GitFailed)?).into_owned();
            (None, p)
        };
        raw_entries.push(RawEntry {
            status,
            from,
            path,
            old_oid,
            maybe_touched,
        });
    }

    type NumstatKey = (Option<String>, String);
    type NumstatCounts = (Option<u64>, Option<u64>, bool);

    // Second section: `--numstat -z` records.
    let mut counts: HashMap<NumstatKey, NumstatCounts> = HashMap::with_capacity(raw_entries.len());
    while let Some(field) = fields.next() {
        if field.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(field);
        let mut parts = text.splitn(3, '\t');
        let (Some(add_s), Some(del_s), Some(rest)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (added, removed, binary) = if add_s == "-" || del_s == "-" {
            (None, None, true)
        } else {
            (add_s.parse::<u64>().ok(), del_s.parse::<u64>().ok(), false)
        };
        let key = if rest.is_empty() {
            // Rename/copy format in `--numstat -z`: `add\tdel\t\0old\0new\0`.
            let (Some(old), Some(new)) = (fields.next(), fields.next()) else {
                break;
            };
            (
                Some(String::from_utf8_lossy(old).into_owned()),
                String::from_utf8_lossy(new).into_owned(),
            )
        } else {
            (None, rest.to_owned())
        };
        counts.insert(key, (added, removed, binary));
    }

    let mut out = Vec::with_capacity(raw_entries.len());
    for raw in raw_entries {
        let lookup_key = (raw.from.clone(), raw.path.clone());
        let counted = counts
            .get(&lookup_key)
            .or_else(|| counts.get(&(None, raw.path.clone())))
            .copied();
        // Git counts no lines of a text whose content is the base's.
        if counted.is_none() && raw.maybe_touched {
            continue;
        }
        let (added, removed, binary) = counted.unwrap_or((None, None, false));
        out.push(ParsedDiffEntry {
            file: ChangedFile {
                path: raw.path,
                from: raw.from,
                status: raw.status,
                added,
                removed,
                binary,
            },
            old_oid: raw.old_oid,
            maybe_touched: raw.maybe_touched,
        });
    }
    Ok(out)
}

fn parse_untracked(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|&b| b == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
        // Entries ending in `/` are nested repositories: leave them out.
        .filter(|path| !path.ends_with('/'))
        .collect()
}

fn count_untracked_file(top: &Path, rel: &str) -> (Option<u64>, bool, Option<i64>) {
    let (mut file, meta) = match open_inside_worktree(top, rel) {
        Ok(pair) => pair,
        Err(_) => return (None, false, None),
    };
    let mtime = Some(mtime_secs(&meta));
    if meta.len() as usize > git::BIG {
        return (None, true, mtime);
    }
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0usize;
    let mut newlines = 0u64;
    let mut last_byte = 0u8;
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let chunk = &buf[..n];
                if chunk.contains(&0) {
                    return (None, true, mtime);
                }
                total = total.saturating_add(n);
                if total > git::BIG {
                    return (None, true, mtime);
                }
                newlines += chunk.iter().filter(|&&b| b == b'\n').count() as u64;
                last_byte = chunk[n - 1];
            }
            Err(_) => return (None, false, mtime),
        }
    }
    let lines = if total == 0 {
        0
    } else if last_byte == b'\n' {
        newlines
    } else {
        newlines + 1
    };
    (Some(lines), false, mtime)
}

fn hash_worktree_files(
    top: &Path,
    candidates: &[(usize, String, String)],
    timeout: Duration,
    until: &Until,
) -> Result<Option<Vec<String>>, ChangesError> {
    let mut stdin = Vec::with_capacity(candidates.len() * 32);
    for (_, path, _) in candidates {
        write_stdin_path(&mut stdin, path);
    }
    let options = RunOptions {
        limit: None,
        timeout,
        work_tree: Some(top),
        config: &[],
    };
    let output = match git::run_status_with_input(
        top,
        &["hash-object", "--no-filters", "--stdin-paths"],
        stdin,
        &options,
        until,
    ) {
        Ok(output) => output,
        Err(ReadError::TimedOut) => return Err(ChangesError::TimedOut),
        Err(_) if until.is_cancelled() => return Err(ChangesError::Cancelled),
        Err(_) => return Ok(None),
    };
    if !output.success() {
        return Ok(None);
    }
    let Ok(text) = std::str::from_utf8(&output.stdout) else {
        return Ok(None);
    };
    let oids: Vec<String> = text.lines().map(|l| l.trim().to_owned()).collect();
    Ok((oids.len() == candidates.len()).then_some(oids))
}

fn write_stdin_path(out: &mut Vec<u8>, path: &str) {
    let needs_quoting = path.starts_with('"')
        || path
            .bytes()
            .any(|b| b < 0x20 || b == 0x7f || b == b'\\' || b == b'"');
    if !needs_quoting {
        out.extend_from_slice(path.as_bytes());
        out.push(b'\n');
        return;
    }
    out.push(b'"');
    for b in path.bytes() {
        match b {
            b'"' => out.extend_from_slice(br#"\""#),
            b'\\' => out.extend_from_slice(br"\\"),
            b'\n' => out.extend_from_slice(br"\n"),
            b'\r' => out.extend_from_slice(br"\r"),
            b'\t' => out.extend_from_slice(br"\t"),
            0x00..=0x1f | 0x7f => {
                use std::io::Write;
                let _ = write!(out, "\\{b:03o}");
            }
            other => out.push(other),
        }
    }
    out.extend_from_slice(b"\"\n");
}

fn mtime_secs(meta: &Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

fn nearest_parent_mtime(top: &Path, rel: &str) -> Option<i64> {
    let mut parts: Vec<&std::ffi::OsStr> = Path::new(rel)
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) if s != ".git" => Some(s),
            _ => None,
        })
        .collect();
    // Walk ancestors from immediate parent up to `top`.
    while !parts.is_empty() {
        parts.pop();
        let mut cur = top.to_path_buf();
        let mut valid = true;
        for seg in &parts {
            cur.push(seg);
            match fs::symlink_metadata(&cur) {
                Ok(meta) if !meta.file_type().is_symlink() && meta.is_dir() => {}
                _ => {
                    valid = false;
                    break;
                }
            }
        }
        if valid && let Ok(meta) = fs::symlink_metadata(&cur) {
            return Some(mtime_secs(&meta));
        }
    }
    fs::symlink_metadata(top).ok().map(|m| mtime_secs(&m))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{git::fixtures::git as run_git, place, repository};
    use std::path::PathBuf;
    use std::{
        os::unix::fs::{PermissionsExt, symlink},
        sync::atomic::{AtomicBool, Ordering},
        thread,
        time::Instant,
    };

    fn later() -> Until {
        Until::new(Instant::now() + Duration::from_secs(20))
    }

    fn write_marker_script(dir: &Path, name: &str, marker: &Path) -> PathBuf {
        let script = dir.join(name);
        fs::write(
            &script,
            format!("#!/bin/sh\necho ran >> \"{}\"\ncat\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    fn init_repo(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        run_git(dir, &["init", "-q"]);
        fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        run_git(dir, &["add", "-A"]);
        run_git(dir, &["commit", "-qm", "init"]);
    }

    #[test]
    fn filter_clean_and_required_marker_never_run() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("repo");
        init_repo(&dir);

        let marker = root.join("clean-ran");
        let script = write_marker_script(&root, "clean.sh", &marker);
        fs::write(dir.join(".gitattributes"), "*.txt filter=demo\n").unwrap();
        run_git(&dir, &["add", ".gitattributes"]);
        run_git(&dir, &["commit", "-qm", "attrs"]);
        run_git(
            &dir,
            &["config", "filter.demo.clean", script.to_str().unwrap()],
        );
        run_git(&dir, &["config", "filter.demo.required", "true"]);
        fs::write(dir.join("a.txt"), "one\nTWO\nthree\n").unwrap();

        // Control: raw git diff with the repository's configuration DOES run clean.
        let control = std::process::Command::new("git")
            .args(["-C", dir.to_str().unwrap(), "diff", "HEAD"])
            .output()
            .unwrap();
        assert!(control.status.success());
        assert!(
            marker.exists(),
            "control must prove filter.clean runs without guard"
        );
        fs::remove_file(&marker).unwrap();

        // Guarded read must succeed (required=true neutralized) and never run the script.
        let p = place::find(&dir).unwrap();
        let repo = repository::read(&p, &later()).unwrap();
        let ch = read(&repo, &repo.worktrees[0], None, &later()).unwrap();
        assert!(!marker.exists(), "filter.clean must not run");
        assert_eq!(ch.files.len(), 1);
        assert_eq!(ch.files[0].path, "a.txt");
        assert_eq!(ch.files[0].added, Some(1));
        assert_eq!(ch.files[0].removed, Some(1));
    }

    #[test]
    fn filter_process_marker_never_runs() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("repo");
        init_repo(&dir);

        let marker = root.join("process-ran");
        let script = root.join("proc.sh");
        // Exits non-zero after writing marker: control fails or records marker.
        fs::write(
            &script,
            format!("#!/bin/sh\necho ran >> \"{}\"\nexit 1\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join(".gitattributes"), "*.txt filter=proc\n").unwrap();
        run_git(&dir, &["add", ".gitattributes"]);
        run_git(&dir, &["commit", "-qm", "attrs"]);
        run_git(
            &dir,
            &["config", "filter.proc.process", script.to_str().unwrap()],
        );
        run_git(&dir, &["config", "filter.proc.required", "true"]);
        fs::write(dir.join("a.txt"), "changed\n").unwrap();

        // Control proves Git launches filter.proc.process without our guard.
        let _ = std::process::Command::new("git")
            .args(["-C", dir.to_str().unwrap(), "diff", "HEAD"])
            .output()
            .unwrap();
        assert!(
            marker.exists(),
            "control must prove filter.process runs without guard"
        );
        fs::remove_file(&marker).unwrap();

        let p = place::find(&dir).unwrap();
        let repo = repository::read(&p, &later()).unwrap();
        let ch = read(&repo, &repo.worktrees[0], None, &later()).unwrap();
        assert!(!marker.exists(), "filter.process must not run");
        assert_eq!(ch.files.len(), 1);
    }

    #[test]
    fn filter_name_containing_equals_never_runs() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("repo");
        init_repo(&dir);

        let marker = root.join("eq-ran");
        let script = write_marker_script(&root, "eq.sh", &marker);
        fs::write(dir.join(".gitattributes"), "*.txt filter=a=b\n").unwrap();
        run_git(&dir, &["add", ".gitattributes"]);
        run_git(&dir, &["commit", "-qm", "attrs"]);
        run_git(
            &dir,
            &["config", "filter.a=b.clean", script.to_str().unwrap()],
        );
        run_git(&dir, &["config", "filter.a=b.required", "true"]);
        fs::write(dir.join("a.txt"), "edited\n").unwrap();

        let control = std::process::Command::new("git")
            .args(["-C", dir.to_str().unwrap(), "diff", "HEAD"])
            .output()
            .unwrap();
        assert!(control.status.success());
        assert!(
            marker.exists(),
            "control must prove filter a=b runs without guard"
        );
        fs::remove_file(&marker).unwrap();

        let p = place::find(&dir).unwrap();
        let repo = repository::read(&p, &later()).unwrap();
        let ch = read(&repo, &repo.worktrees[0], None, &later()).unwrap();
        assert!(!marker.exists(), "filter named with '=' must not run");
        assert_eq!(ch.files.len(), 1);
    }

    #[test]
    fn external_diff_and_textconv_markers_never_run() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("repo");
        init_repo(&dir);

        let ext_marker = root.join("ext-ran");
        let ext_script = write_marker_script(&root, "ext.sh", &ext_marker);
        let tc_marker = root.join("tc-ran");
        let tc_script = write_marker_script(&root, "tc.sh", &tc_marker);

        fs::write(dir.join(".gitattributes"), "*.txt diff=custom\n").unwrap();
        run_git(&dir, &["add", ".gitattributes"]);
        run_git(&dir, &["commit", "-qm", "attrs"]);
        run_git(
            &dir,
            &["config", "diff.external", ext_script.to_str().unwrap()],
        );
        run_git(
            &dir,
            &[
                "config",
                "diff.custom.textconv",
                tc_script.to_str().unwrap(),
            ],
        );
        fs::write(dir.join("a.txt"), "updated\n").unwrap();

        // Control: git diff without --no-ext-diff triggers diff.external.
        let _ = std::process::Command::new("git")
            .args(["-C", dir.to_str().unwrap(), "diff", "HEAD"])
            .output()
            .unwrap();
        assert!(ext_marker.exists(), "control must prove diff.external runs");
        fs::remove_file(&ext_marker).unwrap();

        // Control: git diff --no-ext-diff without --no-textconv triggers textconv.
        let _ = std::process::Command::new("git")
            .args(["-C", dir.to_str().unwrap(), "diff", "--no-ext-diff", "HEAD"])
            .output()
            .unwrap();
        assert!(tc_marker.exists(), "control must prove textconv runs");
        fs::remove_file(&tc_marker).unwrap();

        let p = place::find(&dir).unwrap();
        let repo = repository::read(&p, &later()).unwrap();
        let ch = read(&repo, &repo.worktrees[0], None, &later()).unwrap();
        assert!(!ext_marker.exists(), "diff.external must not run");
        assert!(!tc_marker.exists(), "textconv must not run");
        assert_eq!(ch.files.len(), 1);
    }

    #[test]
    fn core_worktree_cannot_redirect_reads_outside_top() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("repo");
        let outside = root.join("outside");
        init_repo(&dir);
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "private\n").unwrap();

        run_git(
            &dir,
            &["config", "core.worktree", outside.to_str().unwrap()],
        );

        // Control: without GIT_WORK_TREE, ls-files lists secret.txt from `outside`.
        let control = std::process::Command::new("git")
            .args([
                "-C",
                dir.to_str().unwrap(),
                "ls-files",
                "--others",
                "--exclude-standard",
            ])
            .output()
            .unwrap();
        let listed = String::from_utf8_lossy(&control.stdout);
        assert!(
            listed.contains("secret.txt"),
            "control must prove core.worktree redirects ls-files: {listed:?}"
        );

        let p = place::find(&dir).unwrap();
        let repo = repository::read(&p, &later()).unwrap();
        let ch = read(&repo, &repo.worktrees[0], None, &later()).unwrap();
        assert!(
            !ch.files.iter().any(|f| f.path.contains("secret.txt")),
            "GIT_WORK_TREE must keep reads pinned to top"
        );
    }

    #[test]
    fn command_sets_fsmonitor_false_ignore_submodules_work_tree_and_no_git_dir() {
        use std::ffi::OsStr;
        let top = Path::new("/tmp/fake-wt");
        let args = diff_command_args("HEAD");
        let cfg = vec![("filter.x.clean".into(), String::new())];
        let opts = RunOptions {
            limit: None,
            timeout: TIMEOUT,
            work_tree: Some(top),
            config: &cfg,
        };
        let cmd = git::command_with_options(top, &args, &opts, true, &[]);
        let envs: HashMap<_, _> = cmd.get_envs().collect();
        assert_eq!(
            envs.get(OsStr::new("GIT_WORK_TREE")),
            Some(&Some(top.as_os_str()))
        );
        assert!(!envs.contains_key(OsStr::new("GIT_DIR")));
        assert_eq!(
            envs.get(OsStr::new("GIT_CONFIG_COUNT")),
            Some(&Some(OsStr::new("1")))
        );

        let argv: Vec<_> = cmd.get_args().collect();
        assert!(argv.contains(&OsStr::new("core.fsmonitor=false")));
        assert!(argv.contains(&OsStr::new("--ignore-submodules=dirty")));
        assert!(argv.contains(&OsStr::new("--no-ext-diff")));
        assert!(argv.contains(&OsStr::new("--no-textconv")));

        // Verify untracked ls-files command also disables fsmonitor and pins GIT_WORK_TREE.
        let ls_args = untracked_command_args();
        let ls_opts = RunOptions {
            limit: None,
            timeout: TIMEOUT,
            work_tree: Some(top),
            config: &[],
        };
        let ls_cmd = git::command_with_options(top, &ls_args, &ls_opts, true, &[]);
        let ls_envs: HashMap<_, _> = ls_cmd.get_envs().collect();
        assert_eq!(
            ls_envs.get(OsStr::new("GIT_WORK_TREE")),
            Some(&Some(top.as_os_str()))
        );
        assert!(!ls_envs.contains_key(OsStr::new("GIT_DIR")));
        let ls_argv: Vec<_> = ls_cmd.get_args().collect();
        assert!(ls_argv.contains(&OsStr::new("core.fsmonitor=false")));
    }

    #[test]
    fn filters_are_reread_each_time_including_late_include_path() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("late-filter");
        init_repo(&dir);

        let p = place::find(&dir).unwrap();
        let repo = repository::read(&p, &later()).unwrap();
        // First read observes zero configured filters.
        let first = read(&repo, &repo.worktrees[0], None, &later()).unwrap();
        assert!(first.files.is_empty());

        // Later, an included config file adds a required clean filter and
        // `.gitattributes` binds `*.txt` to it.
        let marker = root.join("late-ran");
        let script = write_marker_script(&root, "late.sh", &marker);
        let inc = root.join("extra.gitconfig");
        fs::write(
            &inc,
            format!(
                "[filter \"late\"]\n\tclean = {}\n\trequired = true\n",
                script.display()
            ),
        )
        .unwrap();
        fs::write(dir.join(".gitattributes"), "*.txt filter=late\n").unwrap();
        run_git(&dir, &["add", ".gitattributes"]);
        run_git(&dir, &["commit", "-qm", "bind late filter"]);
        run_git(&dir, &["config", "include.path", inc.to_str().unwrap()]);
        fs::write(dir.join("a.txt"), "edited after include\n").unwrap();

        // Control proves Git runs the included filter without our fresh config read.
        let control = std::process::Command::new("git")
            .args(["-C", dir.to_str().unwrap(), "diff", "HEAD"])
            .output()
            .unwrap();
        assert!(control.status.success());
        assert!(
            marker.exists(),
            "control must prove late include.path filter runs without guard"
        );
        fs::remove_file(&marker).unwrap();

        let repo2 = repository::read(&p, &later()).unwrap();
        let second = read(&repo2, &repo2.worktrees[0], None, &later()).unwrap();
        assert!(
            !marker.exists(),
            "fresh worktree_config read must neutralize late include.path filter"
        );
        assert_eq!(second.files.len(), 1);
    }

    /// The configuration is read by one Git process and the diff made by the
    /// next. Whoever can write it can do so between the two.
    #[test]
    fn a_filter_set_after_the_configuration_was_read_never_runs() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("repo");
        init_repo(&dir);
        fs::write(dir.join(".gitattributes"), "*.txt filter=late\n").unwrap();
        run_git(&dir, &["add", "-A"]);
        run_git(&dir, &["commit", "-qm", "attrs"]);
        run_git(&dir, &["config", "extensions.worktreeConfig", "true"]);
        let linked = root.join("linked");
        run_git(&dir, &["worktree", "add", "-q", linked.to_str().unwrap()]);
        let head = run_git(&dir, &["rev-parse", "HEAD"]);
        let repo = repository::read(&place::find(&dir).unwrap(), &later()).unwrap();
        let marker = root.join("ran");
        let script = write_marker_script(&root, "late.sh", &marker);
        let script = script.to_str().unwrap();

        // In the configuration all worktrees share, then in the one's own.
        for (top, place) in [(&dir, "--local"), (&linked, "--worktree")] {
            fs::write(top.join("a.txt"), "one\nTWO\nthree\n").unwrap();
            let config = git::worktree_config(top, TIMEOUT, &later()).unwrap();
            run_git(top, &["config", place, "filter.late.clean", script]);
            run_git(top, &["diff", "HEAD"]);
            assert!(marker.exists(), "{place}: Git itself runs the filter");
            fs::remove_file(&marker).unwrap();

            let diff = diff_tracked(&repo, top, head.trim(), &config, TIMEOUT, &later()).unwrap();
            assert!(!marker.exists(), "{place}: the filter ran");
            let files = parse_raw_numstat(&diff).unwrap();
            assert_eq!(files.len(), 1, "{place}");
            assert_eq!(files[0].file.path, "a.txt");
            run_git(top, &["config", place, "--unset", "filter.late.clean"]);
        }
    }

    /// The diff takes its configuration from a folder of our own. What a
    /// repository says about its files still counts, as in Git's own diff.
    #[test]
    fn what_a_repository_sets_about_its_files_counts_in_the_diff() {
        type Settings = &'static [(&'static str, &'static str)];
        type Case = (&'static str, fn(&Path), Settings);
        let set = |top: &Path, key: &str, value: &str| {
            run_git(top, &["config", key, value]);
        };
        // The files as they are on disk, then the setting that says what this means.
        let cases: [Case; 7] = [
            (
                "line ends",
                |top| fs::write(top.join("a.txt"), "one\r\ntwo\r\nthree\r\n").unwrap(),
                &[("core.autocrlf", "true")],
            ),
            (
                "the executable bit",
                |top| {
                    let mode = fs::Permissions::from_mode(0o755);
                    fs::set_permissions(top.join("a.txt"), mode).unwrap();
                },
                &[("core.fileMode", "false")],
            ),
            (
                "links as files",
                |top| {
                    fs::remove_file(top.join("link")).unwrap();
                    fs::write(top.join("link"), "a.txt").unwrap();
                },
                &[("core.symlinks", "false")],
            ),
            (
                "a file that was only written anew",
                |top| {
                    let (file, copy) = (top.join("a.txt"), top.join("copy"));
                    fs::copy(&file, &copy).unwrap();
                    let time = fs::metadata(&file).unwrap().modified().unwrap();
                    let written = fs::File::options().write(true).open(&copy).unwrap();
                    written.set_modified(time).unwrap();
                    fs::rename(copy, file).unwrap();
                },
                &[("core.checkStat", "minimal")],
            ),
            (
                "a driver's kind of file",
                |top| fs::write(top.join("b.own"), "changed\n").unwrap(),
                &[("diff.Own.binary", "true")],
            ),
            (
                "the most renames that are looked for",
                |top| {
                    for name in ["m1", "m2"] {
                        let text = fs::read_to_string(top.join(name)).unwrap();
                        fs::write(top.join(format!("{name}.new")), text + "end\n").unwrap();
                        fs::remove_file(top.join(name)).unwrap();
                    }
                    run_git(top, &["add", "-A"]);
                },
                &[("diff.renameLimit", "1")],
            ),
            (
                "folders that are left out",
                |top| {
                    // Left out, then there again with another text.
                    fs::write(top.join(".git/info/sparse-checkout"), "/*\n!/*/\n").unwrap();
                    let sparse = "core.sparseCheckout=true";
                    let cone = "core.sparseCheckoutCone=true";
                    let args = ["-c", sparse, "-c", cone, "read-tree", "-mu", "HEAD"];
                    run_git(top, &args);
                    fs::create_dir_all(top.join("far")).unwrap();
                    fs::write(top.join("far/f"), "changed\n").unwrap();
                },
                &[
                    ("core.sparseCheckout", "true"),
                    ("core.sparseCheckoutCone", "true"),
                ],
            ),
        ];
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        for (n, (what, change, settings)) in cases.into_iter().enumerate() {
            let top = root.join(format!("repo-{n}"));
            init_repo(&top);
            fs::write(top.join(".gitattributes"), "*.own diff=Own\n").unwrap();
            fs::write(top.join("b.own"), "text\n").unwrap();
            for name in ["m1", "m2"] {
                let lines: String = (0..40).map(|line| format!("{name} {line}\n")).collect();
                fs::write(top.join(name), lines).unwrap();
            }
            symlink("a.txt", top.join("link")).unwrap();
            fs::create_dir(top.join("far")).unwrap();
            fs::write(top.join("far/f"), "far\n").unwrap();
            run_git(&top, &["add", "-A"]);
            run_git(&top, &["commit", "-qm", "files"]);
            let head = run_git(&top, &["rev-parse", "HEAD"]);
            let head = head.trim();
            let repo = repository::read(&place::find(&top).unwrap(), &later()).unwrap();
            let ours = || {
                let config = git::worktree_config(&top, TIMEOUT, &later()).unwrap();
                diff_tracked(&repo, &top, head, &config, TIMEOUT, &later()).unwrap()
            };
            let gits = || {
                let options = RunOptions {
                    limit: None,
                    work_tree: Some(&top),
                    ..RunOptions::default()
                };
                let args = diff_command_args(head);
                git::run_status(&top, &args, &options, &later())
                    .unwrap()
                    .stdout
            };

            change(&top);
            let before = ours();
            assert_eq!(before, gits(), "{what}, not set");
            for (key, value) in settings {
                set(&top, key, value);
            }
            let after = ours();
            assert_eq!(after, gits(), "{what}");
            assert_ne!(after, before, "{what}: the setting changes the answer");
        }
    }

    #[test]
    fn refuses_symlink_in_any_path_component_and_corrupt_config_refuses_diff() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("repo");
        let outside = root.join("outside");
        init_repo(&dir);
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("escape.txt"), "line1\nline2\nline3\n").unwrap();

        // Replace a directory inside worktree with a symlink pointing outside.
        std::os::unix::fs::symlink(&outside, dir.join("linked_dir")).unwrap();
        assert!(matches!(
            open_inside_worktree(&dir, "linked_dir/escape.txt"),
            Err(SafePathError::Symlink)
        ));
        // Direct symlink file is also refused.
        std::os::unix::fs::symlink(outside.join("escape.txt"), dir.join("link.txt")).unwrap();
        assert!(matches!(
            open_inside_worktree(&dir, "link.txt"),
            Err(SafePathError::Symlink)
        ));
        assert!(matches!(
            open_inside_worktree(&dir, ".git/HEAD"),
            Err(SafePathError::InvalidPath)
        ));

        let p = place::find(&dir).unwrap();
        let repo = repository::read(&p, &later()).unwrap();
        let ch = read(&repo, &repo.worktrees[0], None, &later()).unwrap();
        // Neither symlink has line counts read from outside the worktree.
        for f in &ch.files {
            if f.path == "link.txt" || f.path == "linked_dir" {
                assert_eq!(f.added, None);
            }
        }

        // Corrupt repo config makes worktree_config fail -> read must return ConfigFailed.
        fs::write(dir.join(".git/config"), "[broken\n").unwrap();
        assert_eq!(
            read(&repo, &repo.worktrees[0], None, &later()),
            Err(ChangesError::ConfigFailed)
        );
    }

    #[test]
    fn a_folder_that_gives_way_to_a_link_while_a_file_is_opened_leads_nowhere_else() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (dir, outside, aside) = (root.join("repo"), root.join("outside"), root.join("aside"));
        let folder = dir.join("folder");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("file"), "own").unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("file"), "secret").unwrap();

        let done = AtomicBool::new(false);
        let read: HashSet<String> = thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    fs::rename(&folder, &aside).unwrap();
                    symlink(&outside, &folder).unwrap();
                    fs::remove_file(&folder).unwrap();
                    fs::rename(&aside, &folder).unwrap();
                }
            });
            let opened = (0..20_000).filter_map(|_| {
                let (mut file, _) = open_inside_worktree(&dir, "folder/file").ok()?;
                let mut text = String::new();
                file.read_to_string(&mut text).ok()?;
                Some(text)
            });
            let read = opened.collect();
            done.store(true, Ordering::Relaxed);
            read
        });
        assert_eq!(read, HashSet::from(["own".to_owned()]));
    }

    /// The right to list a folder is not needed to open what is in it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_in_a_folder_that_cannot_be_listed_is_opened() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("file"), "text").unwrap();
        let allow = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
        allow(0o100);
        let opened = open_inside_worktree(dir.path(), "folder/file");
        allow(0o700);
        assert!(opened.is_ok());
    }

    #[test]
    fn covers_rm_cached_unborn_orphan_merge_base_nested_repo_and_deletions_mtime() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();

        // 1. Unborn HEAD with staged and untracked files.
        let unborn = root.join("unborn");
        fs::create_dir(&unborn).unwrap();
        run_git(&unborn, &["init", "-q", "-b", "main"]);
        fs::write(unborn.join("staged.txt"), "s1\ns2\n").unwrap();
        run_git(&unborn, &["add", "staged.txt"]);
        fs::write(unborn.join("untracked.txt"), "u1\nu2\nu3").unwrap();
        let p_u = place::find(&unborn).unwrap();
        let r_u = repository::read(&p_u, &later()).unwrap();
        let ch_u = read(&r_u, &r_u.worktrees[0], None, &later()).unwrap();
        assert_eq!(ch_u.base, None);
        assert_eq!(ch_u.total_added, 5);
        assert_eq!(ch_u.total_removed, 0);

        // 2. git rm --cached (identical -> gone; modified -> M without counts),
        //    plus nested git repo excluded from untracked.
        let dir = root.join("cached");
        init_repo(&dir);
        fs::write(dir.join("same.txt"), "same\n").unwrap();
        fs::write(dir.join("diff.txt"), "old\n").unwrap();
        run_git(&dir, &["add", "-A"]);
        run_git(&dir, &["commit", "-qm", "add two"]);
        run_git(&dir, &["rm", "--cached", "-q", "same.txt", "diff.txt"]);
        fs::write(dir.join("diff.txt"), "new\ncontent\n").unwrap();
        let nested = dir.join("nested");
        init_repo(&nested);

        let p_c = place::find(&dir).unwrap();
        let r_c = repository::read(&p_c, &later()).unwrap();
        let ch_c = read(&r_c, &r_c.worktrees[0], None, &later()).unwrap();
        assert!(
            !ch_c.files.iter().any(|f| f.path == "same.txt"),
            "unchanged rm --cached file must disappear"
        );
        let diff_entry = ch_c
            .files
            .iter()
            .find(|f| f.path == "diff.txt")
            .expect("modified rm --cached file must remain as one entry");
        assert_eq!(diff_entry.status, ChangeStatus::Modified);
        assert_eq!(diff_entry.added, None);
        assert_eq!(diff_entry.removed, None);
        assert!(
            !ch_c.files.iter().any(|f| f.path.starts_with("nested")),
            "nested git repo must be left out"
        );

        // 3. Orphan branch (merge-base exits 1 -> no_common_ancestor, not error),
        //    plus merge-base exit 128 -> MergeBaseFailed.
        let orphan_repo = root.join("orphan-repo");
        init_repo(&orphan_repo);
        let orphan_wt = root.join("orphan-wt");
        run_git(&orphan_repo, &["checkout", "-q", "--orphan", "solo"]);
        run_git(&orphan_repo, &["rm", "-rfq", "."]);
        fs::write(orphan_repo.join("solo.txt"), "alone\n").unwrap();
        run_git(&orphan_repo, &["add", "solo.txt"]);
        run_git(&orphan_repo, &["commit", "-qm", "orphan root"]);
        run_git(&orphan_repo, &["checkout", "-q", "main"]);
        run_git(
            &orphan_repo,
            &["worktree", "add", "-q", orphan_wt.to_str().unwrap(), "solo"],
        );
        let p_o = place::find(&orphan_repo).unwrap();
        let mut r_o = repository::read(&p_o, &later()).unwrap();
        let solo_wt = r_o
            .worktrees
            .iter()
            .find(|w| w.top == orphan_wt)
            .unwrap()
            .clone();
        let cache = MergeBaseCache::new();
        let ch_o = read(&r_o, &solo_wt, Some(&cache), &later()).unwrap();
        assert!(ch_o.no_common_ancestor);
        assert_eq!(ch_o.base, solo_wt.head);
        assert!(ch_o.files.is_empty());

        // Corrupt default_local_oid so merge-base exits 128.
        r_o.default_local_oid = Some("deadbeef".repeat(5));
        r_o.default_remote_oid = None;
        assert_eq!(
            read(&r_o, &solo_wt, None, &later()),
            Err(ChangesError::MergeBaseFailed)
        );

        // 4. Deletions-only mtime uses nearest existing parent folder and
        //    is_being_changed respects the 14-day window.
        let del = root.join("del");
        init_repo(&del);
        fs::create_dir(del.join("sub")).unwrap();
        fs::write(del.join("sub/gone.txt"), "bye\n").unwrap();
        run_git(&del, &["add", "-A"]);
        run_git(&del, &["commit", "-qm", "sub"]);
        fs::remove_file(del.join("sub/gone.txt")).unwrap();
        let p_d = place::find(&del).unwrap();
        let r_d = repository::read(&p_d, &later()).unwrap();
        let ch_d = read(&r_d, &r_d.worktrees[0], None, &later()).unwrap();
        assert_eq!(ch_d.files.len(), 1);
        assert_eq!(ch_d.files[0].status, ChangeStatus::Deleted);
        assert!(ch_d.last_work > 0);
        assert!(ch_d.is_being_changed(ch_d.last_work + 100));
        assert!(!ch_d.is_being_changed(ch_d.last_work + BEING_CHANGED_WINDOW_SECS + 1));
    }

    #[test]
    fn merge_base_cache_reuses_result_and_default_branch_uses_head() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("branching");
        init_repo(&dir);
        let feat = root.join("feat-wt");
        run_git(
            &dir,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat",
                feat.to_str().unwrap(),
            ],
        );
        fs::write(feat.join("a.txt"), "one\nTWO\nthree\nfour\n").unwrap();
        run_git(&feat, &["commit", "-qam", "feat commit"]);
        fs::write(feat.join("extra.txt"), "e1\ne2\n").unwrap();

        let p = place::find(&dir).unwrap();
        let repo = repository::read(&p, &later()).unwrap();
        let feat_wt = repo.worktrees.iter().find(|w| w.top == feat).unwrap();
        let cache = MergeBaseCache::new();

        // First read: merge-base (1) + config (1) + diff (1) + ls-files (1) = 4
        // (plus at most 1 global_excludes_file if not already cached in this process).
        let _ = git::global_excludes_file(&later());
        let before1 = git::spawned_count();
        let ch1 = read(&repo, feat_wt, Some(&cache), &later()).unwrap();
        assert_eq!(git::spawned_count() - before1, 4);
        assert_eq!(ch1.total_added, 4); // 2 lines in a.txt + 2 lines in extra.txt
        assert_eq!(ch1.total_removed, 1);
        assert_eq!(ch1.base, repo.default_local_oid);

        // Second read with same commits hits MergeBaseCache: only 3 Git processes!
        let before2 = git::spawned_count();
        let ch2 = read(&repo, feat_wt, Some(&cache), &later()).unwrap();
        assert_eq!(git::spawned_count() - before2, 3);
        assert_eq!(ch1.files, ch2.files);

        // While `<common>/shallow` exists, MergeBaseCache is neither read nor filled.
        let shallow_file = repo.common.join("shallow");
        let default_oid = repo.default_local_oid.as_deref().unwrap();
        fs::write(&shallow_file, format!("{default_oid}\n")).unwrap();
        let fresh_cache = MergeBaseCache::new();
        let before_s1 = git::spawned_count();
        let _ = read(&repo, feat_wt, Some(&cache), &later()).unwrap();
        assert_eq!(
            git::spawned_count() - before_s1,
            4,
            "shallow repository must not read MergeBaseCache"
        );
        let before_s2 = git::spawned_count();
        let _ = read(&repo, feat_wt, Some(&fresh_cache), &later()).unwrap();
        assert_eq!(git::spawned_count() - before_s2, 4);
        fs::remove_file(&shallow_file).unwrap();
        // fresh_cache was not filled while shallow existed, so first read after
        // unshallowing still runs merge-base (4), and the next read hits cache (3).
        let before_u1 = git::spawned_count();
        let _ = read(&repo, feat_wt, Some(&fresh_cache), &later()).unwrap();
        assert_eq!(
            git::spawned_count() - before_u1,
            4,
            "MergeBaseCache must not be populated while shallow existed"
        );
        let before_u2 = git::spawned_count();
        let _ = read(&repo, feat_wt, Some(&fresh_cache), &later()).unwrap();
        assert_eq!(git::spawned_count() - before_u2, 3);
    }

    #[test]
    fn touched_files_are_no_change_and_the_index_is_not_written() {
        use std::os::unix::fs::MetadataExt;

        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("touched");
        init_repo(&dir);
        let mut big = vec![b'x'; git::BIG + 1024];
        for name in ["touched", "changed"] {
            fs::write(dir.join(format!("{name}.bin")), b"\0one\n").unwrap();
            fs::write(dir.join(format!("{name}.big")), &big).unwrap();
        }
        fs::write(dir.join("emptied.txt"), "line\n").unwrap();
        fs::write(dir.join("mode.txt"), "line\n").unwrap();
        run_git(&dir, &["add", "-A"]);
        run_git(&dir, &["commit", "-qm", "files"]);

        fs::write(dir.join("changed.bin"), b"\0two\n").unwrap();
        big[0] = b'y';
        fs::write(dir.join("changed.big"), &big).unwrap();
        fs::write(dir.join("emptied.txt"), "").unwrap();
        fs::set_permissions(dir.join("mode.txt"), fs::Permissions::from_mode(0o755)).unwrap();
        // The same size and another time than the index knows.
        for name in [
            "a.txt",
            "touched.bin",
            "touched.big",
            "changed.bin",
            "changed.big",
        ] {
            let file = File::options().write(true).open(dir.join(name)).unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000))
                .unwrap();
        }

        let index = || {
            let meta = fs::metadata(dir.join(".git/index")).unwrap();
            (meta.ino(), meta.mtime(), meta.mtime_nsec())
        };
        let before = index();
        let p = place::find(&dir).unwrap();
        let repo = repository::read(&p, &later()).unwrap();
        let ch = read(&repo, &repo.worktrees[0], None, &later()).unwrap();
        assert_eq!(index(), before, "reading must not write the index");
        let mut paths: Vec<_> = ch.files.iter().map(|f| f.path.as_str()).collect();
        paths.sort_unstable();
        assert_eq!(
            paths,
            ["changed.big", "changed.bin", "emptied.txt", "mode.txt"]
        );
    }

    #[test]
    fn rm_cached_batches_hash_object_including_files_over_big_and_repo_excludes_wins() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("batch-and-excludes");
        init_repo(&dir);

        // Commit three files: one small identical, one > git::BIG identical, one modified.
        fs::write(dir.join("small.txt"), "same\n").unwrap();
        fs::write(dir.join("edited.txt"), "before\n").unwrap();
        let big_bytes = vec![b'x'; git::BIG + 1024];
        fs::write(dir.join("large.bin"), &big_bytes).unwrap();
        run_git(&dir, &["add", "-A"]);
        run_git(&dir, &["commit", "-qm", "three files"]);

        run_git(
            &dir,
            &[
                "rm",
                "--cached",
                "-q",
                "small.txt",
                "edited.txt",
                "large.bin",
            ],
        );
        fs::write(dir.join("edited.txt"), "after\n").unwrap();

        // Configure a repository-local core.excludesFile ignoring `*.repoignore`.
        let repo_excludes = root.join("repo.excludes");
        fs::write(&repo_excludes, "*.repoignore\n").unwrap();
        run_git(
            &dir,
            &[
                "config",
                "core.excludesFile",
                repo_excludes.to_str().unwrap(),
            ],
        );
        fs::write(dir.join("skip.repoignore"), "ignored by repo\n").unwrap();

        let p = place::find(&dir).unwrap();
        let repo = repository::read(&p, &later()).unwrap();
        let _ = git::global_excludes_file(&later());
        let wt_cfg = git::worktree_config(&dir, TIMEOUT, &later()).unwrap();
        assert!(wt_cfg.has_excludes_file);
        let fake_global = Path::new("/global/gitignore");
        assert!(
            git::ls_excludes_config(wt_cfg.has_excludes_file, Some(fake_global)).is_empty(),
            "repo core.excludesFile must suppress global override"
        );
        assert_eq!(
            git::ls_excludes_config(false, Some(fake_global)),
            vec![("core.excludesFile".into(), "/global/gitignore".into())]
        );

        // Process budget: config (1) + diff (1) + ls-files (1) + ONE batched
        // hash-object for all 3 rm --cached files (1) = 4 total.
        let before = git::spawned_count();
        let ch = read(&repo, &repo.worktrees[0], None, &later()).unwrap();
        assert_eq!(
            git::spawned_count() - before,
            4,
            "all rm --cached files must share one hash-object process"
        );
        assert!(
            !ch.files.iter().any(|f| f.path == "small.txt"),
            "unchanged small rm --cached file must disappear"
        );
        assert!(
            !ch.files.iter().any(|f| f.path == "large.bin"),
            "unchanged file over git::BIG must be hashed and disappear"
        );
        assert!(
            !ch.files.iter().any(|f| f.path == "skip.repoignore"),
            "repository core.excludesFile must win over global excludes"
        );
        let edited = ch
            .files
            .iter()
            .find(|f| f.path == "edited.txt")
            .expect("modified rm --cached file remains as M");
        assert_eq!(edited.status, ChangeStatus::Modified);
        assert_eq!(edited.added, None);
        assert_eq!(edited.removed, None);
    }
}
