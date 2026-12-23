//! Shared per-profile repository discovery and scanning for the Code section.
//!
//! One [`Repositories`] GPUI entity per profile (held strongly in a global map
//! keyed by [`super::seen::origin_key`]) owns all repository state, worker
//! threads, last-known persistence (`code.json`), and prebuilt
//! [`super::listing::Entry`] rows. Panes observe it; a second pane joins a
//! scan that is already running, and the UI thread never runs Git, `stat`,
//! file reads, JSON decoding, or path canonicalization.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Condvar, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc as std_mpsc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use agent_interface_code::{
    Until,
    changes::{self, ChangeStatus, ChangedFile, ChangesError, MergeBaseCache, WorktreeChanges},
    git::ReadError,
    known::{KnownRepository, KnownWorktree},
    place::{self, Place},
    repository::{self, RepoStamp, Repository, Worktree},
    tree::{self, FileTree},
};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, Context, Entity, FocusHandle, Global, KeyDownEvent, ScrollHandle, Subscription, Task,
    Window, div, point, prelude::*, px,
};

use super::listing;
use crate::desktop::{
    agent_status::LocalAgent,
    design::colors,
    name::{NameEvent, NameField},
};

mod files;
mod list;

use list::format_count;

const KNOWN_FILE: &str = "code.json";

/// Maximum concurrent worker threads per scan.
const WORKERS: usize = 4;

/// How long a worktree's on-disk change read stays fresh before a reopen or
/// wake reads it again when the repository stamp has not changed.
const WORKTREE_FRESH: Duration = Duration::from_secs(30);

/// Maximum rate at which streaming scan answers notify observing panes.
const NOTIFY_EVERY: Duration = Duration::from_millis(50);

// ---------------------------------------------------------------- known store

type KnownMap = BTreeMap<String, Vec<KnownRepository>>;

#[derive(Default)]
struct KnownCache {
    loaded: bool,
    by_profile: KnownMap,
    /// Profiles updated in memory before the first disk load finished, so
    /// merging disk state never overwrites fresher scan results.
    dirty: HashSet<String>,
}

static KNOWN_CACHE: LazyLock<Mutex<KnownCache>> = LazyLock::new(Mutex::default);
static KNOWN_WRITE: Mutex<()> = Mutex::new(());

/// Read `code.json` once for the app on a worker thread, merging every profile
/// not already updated in memory.
fn ensure_known_loaded() {
    {
        let cache = KNOWN_CACHE.lock().unwrap_or_else(|p| p.into_inner());
        if cache.loaded {
            return;
        }
    }
    let disk: KnownMap = super::seen::load_beside_settings(KNOWN_FILE);
    let mut cache = KNOWN_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    if !cache.loaded {
        for (profile, repos) in disk {
            if !cache.dirty.contains(&profile) {
                cache.by_profile.insert(profile, repos);
            }
        }
        cache.loaded = true;
    }
}

fn load_profile_known(origin: &str) -> Vec<KnownRepository> {
    ensure_known_loaded();
    let cache = KNOWN_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    cache.by_profile.get(origin).cloned().unwrap_or_default()
}

fn save_profile_known(origin: String, repos: Vec<KnownRepository>) {
    {
        let mut cache = KNOWN_CACHE.lock().unwrap_or_else(|p| p.into_inner());
        if cache.loaded
            && cache
                .by_profile
                .get(&origin)
                .map(Vec::as_slice)
                .unwrap_or(&[])
                == repos.as_slice()
        {
            return;
        }
        cache.dirty.insert(origin.clone());
        cache.by_profile.insert(origin, repos);
    }
    super::seen::save_beside_settings(KNOWN_FILE, &KNOWN_WRITE, || {
        // Ensure disk was loaded before saving so other profiles are preserved.
        ensure_known_loaded();
        let snapshot = KNOWN_CACHE
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .by_profile
            .clone();
        serde_json::to_vec(&snapshot)
    });
}

#[derive(Clone)]
enum KnownBackend {
    Settings,
    #[cfg(test)]
    Memory {
        map: Arc<Mutex<KnownMap>>,
        gate: Option<Arc<(Mutex<bool>, Condvar)>>,
    },
}

impl KnownBackend {
    fn load(&self, origin: &str) -> Vec<KnownRepository> {
        match self {
            Self::Settings => load_profile_known(origin),
            #[cfg(test)]
            Self::Memory { map, gate } => {
                if let Some(gate) = gate {
                    let (lock, cvar) = &**gate;
                    let mut ready = lock.lock().unwrap_or_else(|p| p.into_inner());
                    while !*ready {
                        ready = cvar.wait(ready).unwrap_or_else(|p| p.into_inner());
                    }
                }
                map.lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(origin)
                    .cloned()
                    .unwrap_or_default()
            }
        }
    }

    fn save(&self, origin: String, repos: Vec<KnownRepository>) {
        match self {
            Self::Settings => save_profile_known(origin, repos),
            #[cfg(test)]
            Self::Memory { map, .. } => {
                map.lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(origin, repos);
            }
        }
    }
}

// ---------------------------------------------------------------- global map

#[derive(Default)]
struct ByProfile(HashMap<String, Entity<Repositories>>);
impl Global for ByProfile {}

/// Return the shared [`Repositories`] entity for `origin`, creating it on
/// first access and keeping it strongly held so reopening Code is instant.
pub(super) fn shared(origin: String, cx: &mut App) -> Entity<Repositories> {
    if let Some(existing) = cx
        .try_global::<ByProfile>()
        .and_then(|map| map.0.get(&origin).cloned())
    {
        return existing;
    }
    let entity = cx.new(|cx| Repositories::new(origin.clone(), KnownBackend::Settings, cx));
    cx.default_global::<ByProfile>()
        .0
        .insert(origin, entity.clone());
    entity
}

// ---------------------------------------------------------------- state types

/// A worktree currently being changed, shown as a small neutral tag on its
/// repository's row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WorktreeTag {
    top: PathBuf,
    name: String,
    total_added: u64,
    total_removed: u64,
}

/// A local agent currently located inside a worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WorktreeAgent {
    name: String,
    working: bool,
}

/// What the Code list shows while waiting for `code.json` or the first scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoadingState {
    /// Before `code.json` has been checked and no repositories have arrived.
    Empty,
    /// No known repositories exist and a scan is running.
    Reading,
    /// Checked and no repositories were found.
    Nothing,
    /// At least one repository is ready to draw.
    Ready,
}

/// Precomputed worktree read snapshot shared between the store and open panes.
/// Built off the UI thread so the UI thread builds no rows, counts and rows
/// always agree, and renamed-file lookups stay O(1) per frame.
#[derive(Clone, Debug)]
struct WorktreeRead {
    changes: WorktreeChanges,
    rows: Vec<ChangedRow>,
    renamed: HashMap<String, String>,
}

impl WorktreeRead {
    fn from_changes(changes: WorktreeChanges) -> Self {
        let rows = build_changed_rows(&changes.files);
        let renamed = changes
            .files
            .iter()
            .filter_map(|f| Some((f.path.clone(), f.from.clone()?)))
            .collect();
        Self {
            changes,
            rows,
            renamed,
        }
    }

    fn same_changes(a: &Arc<Self>, b: &Arc<Self>) -> bool {
        Arc::ptr_eq(a, b) || a.changes == b.changes
    }
}

/// Whether `answer` was read against the same diff-base inputs for `top` as
/// `store`, so a commit in another worktree does not discard this worktree's
/// counts while a commit on `top` or the default branch rejects stale diffs.
fn worktree_base_matches(store: &Arc<Repository>, answer: &Arc<Repository>, top: &Path) -> bool {
    if Arc::ptr_eq(store, answer) {
        return true;
    }
    if store.default_branch != answer.default_branch
        || store.default_local_oid != answer.default_local_oid
        || store.default_remote_oid != answer.default_remote_oid
    {
        return false;
    }
    let Some(store_wt) = store
        .worktrees
        .iter()
        .find(|wt| wt.top == top && !wt.missing)
    else {
        return false;
    };
    let Some(answer_wt) = answer
        .worktrees
        .iter()
        .find(|wt| wt.top == top && !wt.missing)
    else {
        return false;
    };
    store_wt.head == answer_wt.head && store_wt.is_default == answer_wt.is_default
}

#[derive(Clone, Debug)]
struct RepoState {
    known: KnownRepository,
    repo: Option<Arc<Repository>>,
    stamp: Option<RepoStamp>,
    /// Last repository read/error sequence number applied for this repository.
    repo_applied_seq: u64,
    /// Top folder discovered via `place::find` when the repository could not be
    /// read yet (`known.worktrees` is empty), used only for agent mapping.
    discovered_top: Option<PathBuf>,
    changes: HashMap<PathBuf, Arc<WorktreeRead>>,
    worktree_read_at: HashMap<PathBuf, Instant>,
    /// Last worktree read sequence number applied per worktree top. Kept apart
    /// from `worktree_read_at`, which `apply_repository` clears for freshness only.
    worktree_applied_seq: HashMap<PathBuf, u64>,
    repo_error: Option<String>,
    worktree_errors: BTreeMap<PathBuf, String>,
}

impl RepoState {
    fn from_known(known: KnownRepository) -> Self {
        Self {
            known,
            repo: None,
            stamp: None,
            repo_applied_seq: 0,
            discovered_top: None,
            changes: HashMap::new(),
            worktree_read_at: HashMap::new(),
            worktree_applied_seq: HashMap::new(),
            repo_error: None,
            worktree_errors: BTreeMap::new(),
        }
    }

    fn display_error(&self) -> Option<&str> {
        self.repo_error
            .as_deref()
            .or_else(|| self.worktree_errors.values().next().map(String::as_str))
    }

    /// Update `known` from a freshly read `Repository`, keeping last-known
    /// counts for worktrees whose fresh change read has not yet landed while
    /// clearing read timestamps so a cancelled scan never leaves stale counts
    /// treated as fresh under the new stamp.
    fn apply_repository(&mut self, repo: Arc<Repository>, stamp: RepoStamp) {
        let prev_by_top: HashMap<PathBuf, KnownWorktree> = self
            .known
            .worktrees
            .iter()
            .map(|wt| (wt.top.clone(), wt.clone()))
            .collect();
        let active_tops: HashSet<&PathBuf> = repo
            .worktrees
            .iter()
            .filter(|wt| !wt.missing)
            .map(|wt| &wt.top)
            .collect();
        self.changes.retain(|top, _| active_tops.contains(top));
        self.worktree_applied_seq
            .retain(|top, _| active_tops.contains(top));
        self.worktree_read_at.clear();
        self.worktree_errors
            .retain(|top, _| active_tops.contains(top));

        let mut worktrees = Vec::with_capacity(repo.worktrees.len());
        let mut repo_last_work = 0i64;
        let mut newest_commit_time = i64::MIN;
        let mut newest_subject = String::new();

        for wt in &repo.worktrees {
            if wt.missing {
                continue;
            }
            let (last_work, changed_files, total_added, total_removed, counts_known) =
                if let Some(read) = self.changes.get(&wt.top) {
                    let ch = &read.changes;
                    (
                        ch.last_work.max(wt.committer_time),
                        u32::try_from(ch.files.len()).unwrap_or(u32::MAX),
                        ch.total_added,
                        ch.total_removed,
                        true,
                    )
                } else if let Some(prev) = prev_by_top.get(&wt.top).filter(|p| p.counts_known) {
                    (
                        prev.last_work.max(wt.committer_time),
                        prev.changed_files,
                        prev.total_added,
                        prev.total_removed,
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

        self.known = KnownRepository {
            common: repo.common.clone(),
            name: repo.name.clone(),
            default_branch: repo.default_branch.clone(),
            last_work: repo_last_work,
            subject: newest_subject,
            worktrees,
        };
        self.repo = Some(repo);
        self.stamp = Some(stamp);
        self.repo_error = None;
    }

    fn apply_worktree_read(&mut self, top: PathBuf, read: Arc<WorktreeRead>, read_at: Instant) {
        let ch = &read.changes;
        let changed_files = u32::try_from(ch.files.len()).unwrap_or(u32::MAX);
        if let Some(wt) = self.known.worktrees.iter_mut().find(|wt| wt.top == top) {
            wt.last_work = ch.last_work.max(wt.committer_time);
            wt.changed_files = changed_files;
            wt.total_added = ch.total_added;
            wt.total_removed = ch.total_removed;
            wt.counts_known = true;
        }
        self.known.last_work = self
            .known
            .worktrees
            .iter()
            .map(|wt| wt.last_work)
            .max()
            .unwrap_or(self.known.last_work);
        self.worktree_errors.remove(&top);
        self.changes.insert(top.clone(), read);
        self.worktree_read_at.insert(top, read_at);
    }
}

/// Snapshot of previously read repository state handed to scan workers so
/// unchanged repositories skip `repository::read` and fresh worktrees skip
/// `changes::read`.
struct CachedRepo {
    stamp: RepoStamp,
    repo: Arc<Repository>,
    worktree_read_at: HashMap<PathBuf, Instant>,
}

enum Answer {
    KnownLoaded(Vec<KnownRepository>),
    Discovered {
        scan_id: u64,
        canonical_folders: Vec<(PathBuf, Option<PathBuf>)>,
        commons: Vec<PathBuf>,
    },
    RepositoryRead {
        scan_id: Option<u64>,
        read_seq: u64,
        repo: Arc<Repository>,
        stamp: RepoStamp,
    },
    RepositoryError {
        scan_id: Option<u64>,
        read_seq: u64,
        common: PathBuf,
        top: PathBuf,
        name: String,
        error: String,
    },
    WorktreeChanges {
        scan_id: Option<u64>,
        read_seq: u64,
        common: PathBuf,
        top: PathBuf,
        repo: Arc<Repository>,
        read: Arc<WorktreeRead>,
        read_at: Instant,
    },
    WorktreeError {
        scan_id: Option<u64>,
        read_seq: u64,
        common: PathBuf,
        top: PathBuf,
        repo: Option<Arc<Repository>>,
        error: String,
    },
    ScanFinished {
        scan_id: u64,
    },
}

#[derive(Clone)]
struct AnswerSink {
    tx: std_mpsc::Sender<Answer>,
    wake_tx: mpsc::UnboundedSender<()>,
    wake_pending: Arc<AtomicBool>,
}

impl AnswerSink {
    fn send(&self, answer: Answer) {
        if self.tx.send(answer).is_ok() && !self.wake_pending.swap(true, Ordering::AcqRel) {
            let _ = self.wake_tx.unbounded_send(());
        }
    }
}

// ---------------------------------------------------------------- worker scan

enum Phase {
    Repos,
    Worktrees,
}

struct ScanQueue {
    phase: Phase,
    repo_jobs: VecDeque<Place>,
    active_repo_workers: usize,
    ready_repos: Vec<(Arc<Repository>, bool)>,
    worktree_jobs: VecDeque<(Arc<Repository>, Worktree)>,
}

struct ScanShared {
    scan_id: u64,
    cancel: Arc<AtomicBool>,
    cached: HashMap<PathBuf, CachedRepo>,
    merge_base_cache: Arc<MergeBaseCache>,
    read_seq: Arc<AtomicU64>,
    sink: AnswerSink,
    #[cfg(test)]
    worktree_gate: Option<Arc<dyn Fn(&Path) + Send + Sync>>,
    queue: Mutex<ScanQueue>,
    phase_ready: Condvar,
}

impl ScanShared {
    fn worker_loop(&self) {
        // Phase 1: repositories first (sequence & stamp before read, deadline at job start).
        loop {
            if self.cancel.load(Ordering::Acquire) {
                break;
            }
            let place = {
                let mut q = self.queue.lock().unwrap_or_else(|p| p.into_inner());
                match q.repo_jobs.pop_front() {
                    Some(place) => place,
                    None => break,
                }
            };
            let repo_seq = self.read_seq.fetch_add(1, Ordering::SeqCst);
            let stamp = repository::stamp(&place);
            let unchanged = self.cached.get(&place.common).and_then(|cached| {
                (cached.stamp == stamp && cached.repo.worktree_dirs_match())
                    .then(|| Arc::clone(&cached.repo))
            });
            if let Some(repo) = unchanged {
                let mut q = self.queue.lock().unwrap_or_else(|p| p.into_inner());
                q.ready_repos.push((repo, false));
            } else {
                let until = Until::with_cancel(
                    Instant::now() + repository::TIMEOUT,
                    Arc::clone(&self.cancel),
                );
                match repository::read(&place, &until) {
                    Ok(repo) => {
                        let repo = Arc::new(repo);
                        self.sink.send(Answer::RepositoryRead {
                            scan_id: Some(self.scan_id),
                            read_seq: repo_seq,
                            repo: Arc::clone(&repo),
                            stamp,
                        });
                        let mut q = self.queue.lock().unwrap_or_else(|p| p.into_inner());
                        q.ready_repos.push((repo, true));
                    }
                    Err(err) => {
                        if self.cancel.load(Ordering::Acquire) {
                            break;
                        }
                        let name = repo_name_fallback(&place);
                        self.sink.send(Answer::RepositoryError {
                            scan_id: Some(self.scan_id),
                            read_seq: repo_seq,
                            common: place.common.clone(),
                            top: place.top.clone(),
                            name,
                            error: repo_error_message(err),
                        });
                    }
                }
            }
        }

        // Transition to Phase 2: once all repo workers finish, queue worktrees
        // newest commit first.
        {
            let mut q = self.queue.lock().unwrap_or_else(|p| p.into_inner());
            q.active_repo_workers = q.active_repo_workers.saturating_sub(1);
            if q.active_repo_workers == 0 {
                if !self.cancel.load(Ordering::Acquire) {
                    let now = Instant::now();
                    let mut wt_jobs: Vec<(Arc<Repository>, Worktree)> = Vec::new();
                    for (repo, stamp_changed) in std::mem::take(&mut q.ready_repos) {
                        let cached_times =
                            self.cached.get(&repo.common).map(|c| &c.worktree_read_at);
                        for wt in &repo.worktrees {
                            if wt.missing {
                                continue;
                            }
                            let fresh = !stamp_changed
                                && cached_times.and_then(|m| m.get(&wt.top)).is_some_and(|at| {
                                    now.saturating_duration_since(*at) < WORKTREE_FRESH
                                });
                            if !fresh {
                                wt_jobs.push((Arc::clone(&repo), wt.clone()));
                            }
                        }
                    }
                    wt_jobs.sort_by(|a, b| {
                        b.1.committer_time
                            .cmp(&a.1.committer_time)
                            .then_with(|| a.1.top.cmp(&b.1.top))
                    });
                    q.worktree_jobs = wt_jobs.into();
                }
                q.phase = Phase::Worktrees;
                self.phase_ready.notify_all();
            } else {
                while !matches!(q.phase, Phase::Worktrees) && !self.cancel.load(Ordering::Acquire) {
                    let (guard, _) = self
                        .phase_ready
                        .wait_timeout(q, Duration::from_millis(25))
                        .unwrap_or_else(|p| p.into_inner());
                    q = guard;
                }
            }
        }

        // Phase 2: worktree changes (deadline at job start).
        loop {
            if self.cancel.load(Ordering::Acquire) {
                break;
            }
            let (repo, wt) = {
                let mut q = self.queue.lock().unwrap_or_else(|p| p.into_inner());
                match q.worktree_jobs.pop_front() {
                    Some(job) => job,
                    None => break,
                }
            };
            let read_seq = self.read_seq.fetch_add(1, Ordering::SeqCst);
            let read_at = Instant::now();
            #[cfg(test)]
            if let Some(gate) = &self.worktree_gate {
                gate(&wt.top);
            }
            let until = Until::with_cancel(read_at + changes::TIMEOUT, Arc::clone(&self.cancel));
            match changes::read(&repo, &wt, Some(&self.merge_base_cache), &until) {
                Ok(ch) => {
                    let read = Arc::new(WorktreeRead::from_changes(ch));
                    self.sink.send(Answer::WorktreeChanges {
                        scan_id: Some(self.scan_id),
                        read_seq,
                        common: repo.common.clone(),
                        top: wt.top.clone(),
                        repo: Arc::clone(&repo),
                        read,
                        read_at,
                    });
                }
                Err(ChangesError::Cancelled) => break,
                Err(err) => {
                    if self.cancel.load(Ordering::Acquire) {
                        break;
                    }
                    self.sink.send(Answer::WorktreeError {
                        scan_id: Some(self.scan_id),
                        read_seq,
                        common: repo.common.clone(),
                        top: wt.top.clone(),
                        repo: Some(Arc::clone(&repo)),
                        error: err.to_string(),
                    });
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_scan(
    scan_id: u64,
    folders: Vec<PathBuf>,
    cached: HashMap<PathBuf, CachedRepo>,
    merge_base_cache: Arc<MergeBaseCache>,
    read_seq: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    sink: AnswerSink,
    #[cfg(test)] worktree_gate: Option<Arc<dyn Fn(&Path) + Send + Sync>>,
) {
    let _ = std::thread::Builder::new()
        .name(format!("code-scan-{scan_id}"))
        .spawn(move || {
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let mut canonical_folders = Vec::with_capacity(folders.len());
            let mut by_common: BTreeMap<PathBuf, Place> = BTreeMap::new();
            for folder in &folders {
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                canonical_folders.push((folder.clone(), std::fs::canonicalize(folder).ok()));
                if let Some(place) = place::find(folder) {
                    // Prefer the main worktree place (git_dir == common) when
                    // several places share one common Git directory.
                    match by_common.get(&place.common) {
                        Some(existing)
                            if existing.git_dir == existing.common
                                || place.git_dir != place.common => {}
                        _ => {
                            by_common.insert(place.common.clone(), place);
                        }
                    }
                }
            }
            let commons: Vec<PathBuf> = by_common.keys().cloned().collect();
            sink.send(Answer::Discovered {
                scan_id,
                canonical_folders,
                commons,
            });
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let places: Vec<Place> = by_common.into_values().collect();
            if places.is_empty() {
                sink.send(Answer::ScanFinished { scan_id });
                return;
            }
            let worker_count = WORKERS;
            let shared = Arc::new(ScanShared {
                scan_id,
                cancel: Arc::clone(&cancel),
                cached,
                merge_base_cache,
                read_seq,
                sink: sink.clone(),
                #[cfg(test)]
                worktree_gate,
                queue: Mutex::new(ScanQueue {
                    phase: Phase::Repos,
                    repo_jobs: places.into(),
                    active_repo_workers: worker_count,
                    ready_repos: Vec::new(),
                    worktree_jobs: VecDeque::new(),
                }),
                phase_ready: Condvar::new(),
            });
            let mut siblings = Vec::with_capacity(worker_count.saturating_sub(1));
            for i in 1..worker_count {
                let worker_shared = Arc::clone(&shared);
                match std::thread::Builder::new()
                    .name(format!("code-scan-{scan_id}-{i}"))
                    .spawn(move || worker_shared.worker_loop())
                {
                    Ok(handle) => siblings.push(handle),
                    Err(_) => {
                        let mut q = shared.queue.lock().unwrap_or_else(|p| p.into_inner());
                        q.active_repo_workers = q.active_repo_workers.saturating_sub(1);
                    }
                }
            }
            shared.worker_loop();
            for handle in siblings {
                let _ = handle.join();
            }
            if !cancel.load(Ordering::Acquire) {
                sink.send(Answer::ScanFinished { scan_id });
            }
        });
}

fn repo_name_fallback(place: &Place) -> String {
    place
        .top
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| place.top.to_string_lossy().into_owned())
}

fn repo_error_message(err: ReadError) -> String {
    match err {
        ReadError::Unchanged => "Could not read repository".into(),
        ReadError::TimedOut => "Reading repository timed out".into(),
        ReadError::OutputLimit => "Repository output exceeded limit".into(),
        ReadError::ChangeLimit => "Repository has too many changes".into(),
        ReadError::BigBlob => "Repository contains a file too large to read".into(),
        ReadError::RowLimit => "Repository diff exceeded row limit".into(),
    }
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

// ---------------------------------------------------------------- Repositories

/// Shared per-profile repository discovery, scanning, and prebuilt list entries.
pub(super) struct Repositories {
    origin: String,
    known_backend: KnownBackend,
    /// Workspace folders registered by each open pane (by pane ID).
    pane_folders: HashMap<u64, Vec<PathBuf>>,
    /// Local agents from the profile's live roster.
    local_agents: Vec<LocalAgent>,
    /// Whether the profile's local agents have been observed at least once
    /// (always true when the pane has no Core connection). Until true, scans do
    /// not prune absent repositories or overwrite `code.json`.
    agents_known: bool,
    /// Canonicalized paths resolved on worker threads (never on UI thread).
    canonical_folders: HashMap<PathBuf, Option<PathBuf>>,
    /// Repositories keyed by canonical common Git directory.
    repos: BTreeMap<PathBuf, RepoState>,
    /// Index from each known worktree's top folder to its repository's common
    /// Git directory, rebuilt only when worktrees change or repositories leave.
    worktree_index: HashMap<PathBuf, PathBuf>,
    /// Whether `worktree_index` must be rebuilt at the start of the next
    /// [`Self::rebuild_entries`] call.
    index_stale: bool,
    /// Local agents mapped to their deepest worktree, sorted by agent name.
    worktree_agents: HashMap<PathBuf, Vec<WorktreeAgent>>,
    /// Prebuilt list entries rebuilt only when repository or agent data changes.
    entries: Vec<listing::Entry>,
    /// Canonical common directory parallel to `entries` (avoids lossy path
    /// reconstruction from `entry.key`).
    row_commons: Vec<PathBuf>,
    /// Up to two being-changed worktree tags per repository, parallel to `entries`.
    row_tags: Vec<Vec<WorktreeTag>>,
    /// Shared monotonic counter for repository and worktree reads (scan and open).
    read_seq: Arc<AtomicU64>,
    #[cfg(test)]
    scan_worktree_gate: Option<Arc<dyn Fn(&Path) + Send + Sync>>,
    /// Sorted union of folders for the active or last completed scan.
    scanned_union: Vec<PathBuf>,
    active_gen: u64,
    active_cancel: Option<Arc<AtomicBool>>,
    scanning: bool,
    scanned_once: bool,
    known_loaded: bool,
    /// A pane requested a scan before `code.json` finished loading; start ONE
    /// scan with the newest folder union once `KnownLoaded` is applied.
    pending_scan: bool,
    /// Common directories discovered in the active scan; absent repositories
    /// are pruned only once `ScanFinished` arrives for `active_gen`.
    discovered_commons: HashSet<PathBuf>,
    merge_base_cache: Arc<MergeBaseCache>,
    sink: AnswerSink,
    _pump: Task<()>,
}

impl Drop for Repositories {
    fn drop(&mut self) {
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
    }
}

impl Repositories {
    fn new(origin: String, known_backend: KnownBackend, cx: &mut Context<Self>) -> Self {
        let (answer_tx, answer_rx) = std_mpsc::channel::<Answer>();
        let (wake_tx, mut wake_rx) = mpsc::unbounded::<()>();
        let wake_pending = Arc::new(AtomicBool::new(false));
        let sink = AnswerSink {
            tx: answer_tx,
            wake_tx,
            wake_pending: Arc::clone(&wake_pending),
        };

        // Load `code.json` off the UI thread immediately so the known list can
        // be drawn before any Git command runs.
        let load_sink = sink.clone();
        let load_origin = origin.clone();
        let load_backend = known_backend.clone();
        let _ = std::thread::Builder::new()
            .name("code-known-load".into())
            .spawn(move || {
                let items = load_backend.load(&load_origin);
                load_sink.send(Answer::KnownLoaded(items));
            });

        let pump = cx.spawn(async move |this, cx| {
            let mut last_notify: Option<Instant> = None;
            while wake_rx.next().await.is_some() {
                if let Some(last) = last_notify {
                    let elapsed = last.elapsed();
                    if elapsed < NOTIFY_EVERY {
                        cx.background_executor().timer(NOTIFY_EVERY - elapsed).await;
                    }
                }
                wake_pending.store(false, Ordering::Release);
                let mut batch = Vec::new();
                while let Ok(answer) = answer_rx.try_recv() {
                    batch.push(answer);
                }
                if batch.is_empty() {
                    continue;
                }
                let updated = this.update(cx, |repos, cx| {
                    let mut changed = false;
                    let mut save = false;
                    let mut start_pending = false;
                    for answer in batch {
                        let (did_change, did_save, did_load_known) = repos.apply_answer(answer);
                        changed |= did_change;
                        save |= did_save;
                        start_pending |= did_load_known;
                    }
                    if start_pending && repos.pending_scan {
                        repos.pending_scan = false;
                        let union = repos.folder_union();
                        repos.start_scan(union);
                        changed = true;
                    }
                    if changed {
                        repos.rebuild_entries();
                    }
                    if save {
                        repos.save_known();
                    }
                    if changed {
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
                last_notify = Some(Instant::now());
            }
        });

        Self {
            origin,
            known_backend,
            pane_folders: HashMap::new(),
            local_agents: Vec::new(),
            agents_known: false,
            canonical_folders: HashMap::new(),
            repos: BTreeMap::new(),
            worktree_index: HashMap::new(),
            index_stale: false,
            worktree_agents: HashMap::new(),
            entries: Vec::new(),
            row_commons: Vec::new(),
            row_tags: Vec::new(),
            read_seq: Arc::new(AtomicU64::new(1)),
            #[cfg(test)]
            scan_worktree_gate: None,
            scanned_union: Vec::new(),
            active_gen: 0,
            active_cancel: None,
            scanning: false,
            scanned_once: false,
            known_loaded: false,
            pending_scan: false,
            discovered_commons: HashSet::new(),
            merge_base_cache: Arc::new(MergeBaseCache::new()),
            sink,
            _pump: pump,
        }
    }

    /// Prebuilt list entries (rebuilt only when repository or agent data changes).
    fn entries(&self) -> &[listing::Entry] {
        &self.entries
    }

    /// Canonical common directory for the entry at `index`.
    fn repo_common(&self, index: usize) -> Option<&Path> {
        self.row_commons.get(index).map(PathBuf::as_path)
    }

    /// Up to two being-changed worktree tags for the entry at `index`.
    fn worktree_tags(&self, index: usize) -> &[WorktreeTag] {
        self.row_tags.get(index).map_or(&[], Vec::as_slice)
    }

    fn repo_state(&self, common: &Path) -> Option<&RepoState> {
        self.repos.get(common)
    }

    /// Whether the repository has at least one non-missing worktree to open.
    pub(super) fn has_openable_worktree(&self, common: &Path) -> bool {
        self.repos
            .get(common)
            .is_some_and(|state| !state.known.worktrees.is_empty())
    }

    fn has_worktree(&self, common: &Path, top: &Path) -> bool {
        self.repos
            .get(common)
            .is_some_and(|state| state.known.worktrees.iter().any(|wt| wt.top == top))
    }

    /// Worktree with the newest work for `common`, excluding missing ones.
    fn newest_worktree_top(&self, common: &Path) -> Option<PathBuf> {
        let state = self.repos.get(common)?;
        state
            .known
            .worktrees
            .iter()
            .max_by(|a, b| {
                a.last_work
                    .cmp(&b.last_work)
                    .then_with(|| a.committer_time.cmp(&b.committer_time))
                    .then_with(|| a.is_main.cmp(&b.is_main))
                    .then_with(|| b.top.cmp(&a.top))
            })
            .map(|wt| wt.top.clone())
    }

    /// Whether any local agent is currently working inside `top`.
    fn is_worktree_working(&self, top: &Path) -> bool {
        self.worktree_agents
            .get(top)
            .is_some_and(|agents| agents.iter().any(|agent| agent.working))
    }

    /// Current precomputed worktree read snapshot for `(common, top)`.
    fn worktree_read(&self, common: &Path, top: &Path) -> Option<Arc<WorktreeRead>> {
        self.repos.get(common)?.changes.get(top).cloned()
    }

    /// Whether `(common, top)` has a full `Repository` and a worktree change
    /// read younger than [`WORKTREE_FRESH`].
    fn worktree_is_fresh(&self, common: &Path, top: &Path) -> bool {
        self.repos.get(common).is_some_and(|state| {
            state.repo.is_some()
                && state
                    .worktree_read_at
                    .get(top)
                    .is_some_and(|at| at.elapsed() < WORKTREE_FRESH)
        })
    }

    fn worktree_error(&self, common: &Path, top: &Path) -> Option<&str> {
        self.repos
            .get(common)?
            .worktree_errors
            .get(top)
            .map(String::as_str)
    }

    /// Error for an open worktree: its own worktree error, or the repository's
    /// error when this worktree has no fresh read.
    fn open_worktree_error(&self, common: &Path, top: &Path) -> Option<&str> {
        let state = self.repos.get(common)?;
        if let Some(err) = state.worktree_errors.get(top) {
            return Some(err.as_str());
        }
        if !self.worktree_is_fresh(common, top) {
            return state.repo_error.as_deref();
        }
        None
    }

    fn open_read_context(&self, common: &Path) -> OpenReadContext {
        let state = self.repos.get(common);
        OpenReadContext {
            repo: state.and_then(|s| s.repo.clone()),
            stamp: state.and_then(|s| s.stamp.clone()),
            merge_base_cache: Arc::clone(&self.merge_base_cache),
            read_seq: Arc::clone(&self.read_seq),
        }
    }

    #[cfg(test)]
    fn next_read_seq(&self) -> u64 {
        self.read_seq.fetch_add(1, Ordering::SeqCst)
    }

    /// Snapshot the ordered non-missing worktrees of `common`: one being
    /// written in first, then those with changes, then by newest work.
    fn compute_worktree_order(&self, common: &Path) -> WorktreeOrder {
        let Some(state) = self.repos.get(common) else {
            return WorktreeOrder::default();
        };
        let mut ranked: Vec<&KnownWorktree> = state.known.worktrees.iter().collect();
        ranked.sort_by(|a, b| {
            let a_working = self.is_worktree_working(&a.top);
            let b_working = self.is_worktree_working(&b.top);
            let a_changed = a.counts_known && a.changed_files > 0;
            let b_changed = b.counts_known && b.changed_files > 0;
            b_working
                .cmp(&a_working)
                .then_with(|| b_changed.cmp(&a_changed))
                .then_with(|| b.last_work.cmp(&a.last_work))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.top.cmp(&b.top))
        });
        let tops: Vec<PathBuf> = ranked.iter().map(|wt| wt.top.clone()).collect();
        let known_set: BTreeSet<PathBuf> = tops.iter().cloned().collect();
        WorktreeOrder { tops, known_set }
    }

    /// Whether the named local agent is currently working in any listed worktree.
    fn is_agent_working(&self, agent_id: &str) -> bool {
        self.worktree_agents.values().any(|agents| {
            agents
                .iter()
                .any(|agent| agent.working && agent.name == agent_id)
        })
    }

    /// Current loading / empty state for the Code section.
    fn loading_state(&self) -> LoadingState {
        if !self.repos.is_empty() {
            LoadingState::Ready
        } else if !self.known_loaded {
            LoadingState::Empty
        } else if self.scanning || self.pending_scan {
            LoadingState::Reading
        } else {
            LoadingState::Nothing
        }
    }

    /// Called when a Code pane is shown or woken: records that pane's workspace
    /// folders and current local agents (`None` when the roster is not yet
    /// known), and starts a scan once `code.json` has been applied if the
    /// folder union changed or no scan for this union is already running.
    pub(super) fn pane_shown(
        &mut self,
        pane_id: u64,
        folders: Vec<PathBuf>,
        agents: Option<Vec<LocalAgent>>,
        cx: &mut Context<Self>,
    ) {
        self.pane_folders.insert(pane_id, folders);
        let mut agents_changed = false;
        if let Some(agents) = agents {
            self.agents_known = true;
            if self.local_agents != agents {
                self.local_agents = agents;
                agents_changed = true;
            }
        }
        if !self.known_loaded {
            self.pending_scan = true;
            if agents_changed {
                self.rebuild_entries();
                cx.notify();
            }
            return;
        }
        let union = self.folder_union();
        let union_changed = union != self.scanned_union;
        if union_changed || !self.scanning {
            self.start_scan(union);
            if agents_changed {
                self.rebuild_entries();
            }
            cx.notify();
        } else if agents_changed {
            self.rebuild_entries();
            cx.notify();
        }
    }

    /// Called when the live roster updates: keeps existing agents when `None`,
    /// rescans only when replacing `local_agents` changes [`Self::folder_union`]
    /// (so an agent appearing in an already-open folder or toggling working
    /// state after closing another pane never starts a scan), and prunes/saves
    /// once agents become known for the first time after an earlier scan.
    pub(super) fn update_agents(
        &mut self,
        agents: Option<Vec<LocalAgent>>,
        cx: &mut Context<Self>,
    ) {
        let Some(agents) = agents else {
            return;
        };
        let was_known = self.agents_known;
        let old_union = self.folder_union();
        let agents_changed = self.local_agents != agents;
        self.agents_known = true;
        self.local_agents = agents;
        let new_union = self.folder_union();
        let union_changed = old_union != new_union;

        if !agents_changed && was_known {
            return;
        }

        if !self.known_loaded {
            if agents_changed {
                self.rebuild_entries();
                cx.notify();
            }
            return;
        }

        if union_changed {
            if self.scanned_once || self.scanning || !self.pane_folders.is_empty() {
                self.start_scan(new_union);
            }
            self.rebuild_entries();
            cx.notify();
            return;
        }

        if !was_known && self.scanned_once && !self.scanning {
            if new_union == self.scanned_union {
                self.repos
                    .retain(|common, _| self.discovered_commons.contains(common));
                self.index_stale = true;
                self.rebuild_entries();
                self.save_known();
                cx.notify();
            } else {
                self.start_scan(new_union);
                if agents_changed {
                    self.rebuild_entries();
                }
                cx.notify();
            }
            return;
        }

        if agents_changed {
            self.rebuild_entries();
            cx.notify();
        }
    }

    /// Remove a closed pane's registered folders without starting a scan.
    pub(super) fn unregister_pane(&mut self, pane_id: u64) {
        self.pane_folders.remove(&pane_id);
    }

    fn folder_union(&self) -> Vec<PathBuf> {
        let mut union: BTreeSet<PathBuf> = BTreeSet::new();
        for folders in self.pane_folders.values() {
            for folder in folders {
                if !folder.as_os_str().is_empty() {
                    union.insert(folder.clone());
                }
            }
        }
        for agent in &self.local_agents {
            if !agent.folder.as_os_str().is_empty() {
                union.insert(agent.folder.clone());
            }
        }
        union.into_iter().collect()
    }

    fn start_scan(&mut self, union: Vec<PathBuf>) {
        if let Some(prev) = self.active_cancel.take() {
            prev.store(true, Ordering::Release);
        }
        self.active_gen = self.active_gen.wrapping_add(1).max(1);
        let scan_id = self.active_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(Arc::clone(&cancel));
        self.scanned_union = union.clone();
        self.scanning = true;
        self.discovered_commons.clear();

        let cached: HashMap<PathBuf, CachedRepo> = self
            .repos
            .iter()
            .filter_map(|(common, state)| {
                let (Some(stamp), Some(repo)) = (&state.stamp, &state.repo) else {
                    return None;
                };
                Some((
                    common.clone(),
                    CachedRepo {
                        stamp: stamp.clone(),
                        repo: Arc::clone(repo),
                        worktree_read_at: state.worktree_read_at.clone(),
                    },
                ))
            })
            .collect();

        spawn_scan(
            scan_id,
            union,
            cached,
            Arc::clone(&self.merge_base_cache),
            Arc::clone(&self.read_seq),
            cancel,
            self.sink.clone(),
            #[cfg(test)]
            self.scan_worktree_gate.clone(),
        );
    }

    /// Apply one worker answer. Returns `(changed, save_known, known_loaded)`.
    fn apply_answer(&mut self, answer: Answer) -> (bool, bool, bool) {
        match answer {
            Answer::KnownLoaded(items) => {
                self.known_loaded = true;
                for known in items {
                    self.repos
                        .entry(known.common.clone())
                        .or_insert_with(|| RepoState::from_known(known));
                }
                self.index_stale = true;
                (true, false, true)
            }
            Answer::Discovered {
                scan_id,
                canonical_folders,
                commons,
            } => {
                if scan_id != self.active_gen {
                    return (false, false, false);
                }
                let mut changed = false;
                for (raw, canonical) in canonical_folders {
                    if self.canonical_folders.get(&raw) != Some(&canonical) {
                        self.canonical_folders.insert(raw, canonical);
                        changed = true;
                    }
                }
                self.discovered_commons = commons.into_iter().collect();
                (changed, false, false)
            }
            Answer::RepositoryRead {
                scan_id,
                read_seq,
                repo,
                stamp,
            } => (
                self.apply_repo_read(scan_id, read_seq, repo, stamp),
                false,
                false,
            ),
            Answer::RepositoryError {
                scan_id,
                read_seq,
                common,
                top,
                name,
                error,
            } => (
                self.apply_repo_error(scan_id, read_seq, common, top, name, error),
                false,
                false,
            ),
            Answer::WorktreeChanges {
                scan_id,
                read_seq,
                common,
                top,
                repo,
                read,
                read_at,
            } => (
                self.apply_worktree_changes(scan_id, read_seq, &common, top, repo, read, read_at),
                false,
                false,
            ),
            Answer::WorktreeError {
                scan_id,
                read_seq,
                common,
                top,
                repo,
                error,
            } => (
                self.apply_worktree_error(scan_id, read_seq, &common, top, repo.as_ref(), error),
                false,
                false,
            ),
            Answer::ScanFinished { scan_id } => {
                if scan_id != self.active_gen {
                    return (false, false, false);
                }
                self.scanning = false;
                self.scanned_once = true;
                if self.agents_known {
                    self.repos
                        .retain(|common, _| self.discovered_commons.contains(common));
                    self.index_stale = true;
                    (true, true, false)
                } else {
                    (true, false, false)
                }
            }
        }
    }

    fn apply_repo_read(
        &mut self,
        scan_id: Option<u64>,
        read_seq: u64,
        repo: Arc<Repository>,
        stamp: RepoStamp,
    ) -> bool {
        if scan_id.is_some_and(|id| id != self.active_gen) {
            return false;
        }
        let common = repo.common.clone();
        let state = if scan_id.is_some() {
            self.repos.entry(common.clone()).or_insert_with(|| {
                RepoState::from_known(KnownRepository {
                    common,
                    name: repo.name.clone(),
                    default_branch: repo.default_branch.clone(),
                    last_work: 0,
                    subject: String::new(),
                    worktrees: Vec::new(),
                })
            })
        } else {
            // An answer without a scan_id never resurrects a pruned repository.
            let Some(state) = self.repos.get_mut(&common) else {
                return false;
            };
            state
        };
        if read_seq < state.repo_applied_seq {
            return false;
        }
        state.repo_applied_seq = read_seq;
        state.apply_repository(repo, stamp);
        self.index_stale = true;
        true
    }

    fn apply_repo_error(
        &mut self,
        scan_id: Option<u64>,
        read_seq: u64,
        common: PathBuf,
        top: PathBuf,
        name: String,
        error: String,
    ) -> bool {
        if scan_id.is_some_and(|id| id != self.active_gen) {
            return false;
        }
        let state = if scan_id.is_some() {
            self.repos.entry(common.clone()).or_insert_with(|| {
                RepoState::from_known(KnownRepository {
                    common,
                    name,
                    default_branch: None,
                    last_work: 0,
                    subject: String::new(),
                    worktrees: Vec::new(),
                })
            })
        } else {
            let Some(state) = self.repos.get_mut(&common) else {
                return false;
            };
            state
        };
        if read_seq < state.repo_applied_seq {
            return false;
        }
        state.repo_applied_seq = read_seq;
        if state.known.worktrees.is_empty() && state.discovered_top.as_ref() != Some(&top) {
            state.discovered_top = Some(top);
            self.index_stale = true;
        }
        state.repo_error = Some(error);
        true
    }

    /// Common gate for worktree change and error answers: checks scan
    /// generation, verifies the repository and worktree are still listed,
    /// verifies the answer's repository base inputs still match the store's
    /// repository (or neither has a repository yet for a gone-folder error),
    /// and drops any answer whose sequence number is lower than the last
    /// applied one for `top`.
    fn accept_worktree_answer(
        &mut self,
        scan_id: Option<u64>,
        read_seq: u64,
        common: &Path,
        top: &Path,
        answer_repo: Option<&Arc<Repository>>,
    ) -> Option<&mut RepoState> {
        if scan_id.is_some_and(|id| id != self.active_gen) {
            return None;
        }
        let state = self.repos.get_mut(common)?;
        if !state.known.worktrees.iter().any(|wt| wt.top == top) {
            return None;
        }
        match (&state.repo, answer_repo) {
            (Some(store_repo), Some(ans_repo)) => {
                if !worktree_base_matches(store_repo, ans_repo, top) {
                    return None;
                }
            }
            (Some(_), None) => return None,
            (None, _) => {}
        }
        if state
            .worktree_applied_seq
            .get(top)
            .is_some_and(|&last| read_seq < last)
        {
            return None;
        }
        state
            .worktree_applied_seq
            .insert(top.to_path_buf(), read_seq);
        Some(state)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_worktree_changes(
        &mut self,
        scan_id: Option<u64>,
        read_seq: u64,
        common: &Path,
        top: PathBuf,
        repo: Arc<Repository>,
        read: Arc<WorktreeRead>,
        read_at: Instant,
    ) -> bool {
        if let Some(state) =
            self.accept_worktree_answer(scan_id, read_seq, common, &top, Some(&repo))
        {
            state.apply_worktree_read(top, read, read_at);
            return true;
        }
        false
    }

    fn apply_worktree_error(
        &mut self,
        scan_id: Option<u64>,
        read_seq: u64,
        common: &Path,
        top: PathBuf,
        repo: Option<&Arc<Repository>>,
        error: String,
    ) -> bool {
        if let Some(state) = self.accept_worktree_answer(scan_id, read_seq, common, &top, repo) {
            state.worktree_read_at.remove(&top);
            state.worktree_errors.insert(top, error);
            return true;
        }
        false
    }

    fn save_known(&self) {
        let list: Vec<KnownRepository> = self
            .repos
            .values()
            .map(|state| state.known.clone())
            .collect();
        self.known_backend.save(self.origin.clone(), list);
    }

    /// Rebuild `self.worktree_index` from all currently known worktrees (and
    /// the discovered top folder for repositories whose worktrees could not be
    /// read yet, so their agents still appear on the row and in Agents).
    fn rebuild_worktree_index(&mut self) {
        self.worktree_index.clear();
        for (common, state) in &self.repos {
            if state.known.worktrees.is_empty() {
                if let Some(top) = &state.discovered_top {
                    self.worktree_index
                        .entry(top.clone())
                        .or_insert_with(|| common.clone());
                }
            } else {
                for wt in &state.known.worktrees {
                    self.worktree_index
                        .entry(wt.top.clone())
                        .or_insert_with(|| common.clone());
                }
            }
        }
    }

    /// Rebuild `self.entries` from current repository states and local agents.
    fn rebuild_entries(&mut self) {
        if self.index_stale {
            self.rebuild_worktree_index();
            self.index_stale = false;
        }
        let now = now_unix_secs();

        // Map each local agent to the deepest non-missing worktree containing
        // its canonical folder (all canonicalization already done off-UI).
        let mut worktree_agents: HashMap<PathBuf, Vec<WorktreeAgent>> = HashMap::new();
        for agent in &self.local_agents {
            let Some(canonical) = self
                .canonical_folders
                .get(&agent.folder)
                .and_then(|opt| opt.as_ref())
            else {
                continue;
            };
            if let Some(top) = canonical
                .ancestors()
                .find(|anc| self.worktree_index.contains_key(*anc))
            {
                let entry = WorktreeAgent {
                    name: agent.name.clone(),
                    working: agent.working,
                };
                if let Some(list) = worktree_agents.get_mut(top) {
                    list.push(entry);
                } else {
                    worktree_agents.insert(top.to_path_buf(), vec![entry]);
                }
            }
        }
        for agents in worktree_agents.values_mut() {
            agents.sort_by(|a, b| a.name.cmp(&b.name));
        }

        let mut entries = Vec::with_capacity(self.repos.len());
        let mut row_commons = Vec::with_capacity(self.repos.len());
        let mut row_tags = Vec::with_capacity(self.repos.len());
        for (common, state) in &self.repos {
            let mut agents: Vec<(&str, i64)> = Vec::new();
            if state.known.worktrees.is_empty() {
                if let Some(top) = &state.discovered_top
                    && let Some(wt_agents) = worktree_agents
                        .get(top)
                        .filter(|_| self.worktree_index.get(top) == Some(common))
                {
                    for agent in wt_agents {
                        agents.push((agent.name.as_str(), 0));
                    }
                }
            } else {
                for wt in &state.known.worktrees {
                    if let Some(wt_agents) = worktree_agents
                        .get(&wt.top)
                        .filter(|_| self.worktree_index.get(&wt.top) == Some(common))
                    {
                        for agent in wt_agents {
                            agents.push((agent.name.as_str(), wt.last_work));
                        }
                    }
                }
            }
            agents.sort_by(|a, b| a.0.cmp(b.0));

            let who = agents
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
                .join(", ");
            let others: Vec<(listing::Agent, f64)> = agents
                .iter()
                .map(|(name, last_work)| {
                    (
                        listing::Agent {
                            name: (*name).to_owned(),
                            id: (*name).to_owned(),
                        },
                        (*last_work).max(0) as f64,
                    )
                })
                .collect();

            let mut about_parts: Vec<&str> = state
                .known
                .worktrees
                .iter()
                .map(|wt| wt.name.as_str())
                .filter(|name| !name.is_empty())
                .collect();
            about_parts.extend(agents.iter().map(|(name, _)| *name));

            let mut changed_worktrees: Vec<&KnownWorktree> = state
                .known
                .worktrees
                .iter()
                .filter(|wt| wt.is_being_changed(now))
                .collect();
            changed_worktrees.sort_by(|a, b| {
                b.last_work
                    .cmp(&a.last_work)
                    .then_with(|| a.name.cmp(&b.name))
                    .then_with(|| a.top.cmp(&b.top))
            });
            let tags: Vec<WorktreeTag> = changed_worktrees
                .into_iter()
                .take(2)
                .map(|wt| WorktreeTag {
                    top: wt.top.clone(),
                    name: wt.name.clone(),
                    total_added: wt.total_added,
                    total_removed: wt.total_removed,
                })
                .collect();

            let line = state
                .display_error()
                .map(str::to_owned)
                .or_else(|| listing::one_line(Some(state.known.subject.as_str())));

            entries.push(listing::Entry {
                key: common.to_string_lossy().into_owned(),
                title: state.known.name.clone(),
                who,
                author: String::new(),
                others,
                at: state.known.last_work.max(0) as f64,
                tag: None,
                active: state.known.is_being_changed(now),
                pinned: false,
                archived: false,
                rows: None,
                about: about_parts.join(" "),
                line,
                detail: String::new(),
            });
            row_commons.push(common.clone());
            row_tags.push(tags);
        }

        self.worktree_agents = worktree_agents;
        self.entries = entries;
        self.row_commons = row_commons;
        self.row_tags = row_tags;
    }
}

// ---------------------------------------------------------------- open state

/// Which file listing mode is shown in the opened repository's files column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FilesMode {
    Changed,
    AllFiles,
}

/// Precomputed row for the Changed list (built off the UI thread).
#[derive(Clone, Debug, PartialEq, Eq)]
struct ChangedRow {
    path: String,
    name: String,
    /// Immediate parent folder name, set ONLY when two changed files share the
    /// same file name.
    folder: Option<String>,
    from: Option<String>,
    status: ChangeStatus,
    added: Option<u64>,
    removed: Option<u64>,
    binary: bool,
}

/// Per-worktree state remembered while the pane lives, keyed by `(common, top)`.
#[derive(Clone, Debug)]
struct WorktreeMemory {
    mode: FilesMode,
    file: Option<String>,
    first_line: usize,
    open_dirs: BTreeSet<String>,
}

/// Frozen display order for the Worktrees section, refreshed only when a
/// repository is opened or when a worktree comes or goes (never reordered
/// while looking).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct WorktreeOrder {
    tops: Vec<PathBuf>,
    known_set: BTreeSet<PathBuf>,
}

/// Cancellation flag set automatically when dropped (switching worktrees,
/// going back to the list, replacing an in-flight read, or closing the pane).
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

struct OpenReadContext {
    repo: Option<Arc<Repository>>,
    stamp: Option<RepoStamp>,
    merge_base_cache: Arc<MergeBaseCache>,
    read_seq: Arc<AtomicU64>,
}

#[derive(Clone)]
enum OpenIntent {
    Keep {
        mode: FilesMode,
        file: Option<String>,
        first_line: usize,
    },
    FirstVisit {
        carry: Option<(String, usize)>,
    },
}

enum ReadOutcome {
    FolderGone {
        read_seq: u64,
        repo: Option<Arc<Repository>>,
    },
    RepoError {
        repo_seq: u64,
        name: String,
        error: String,
    },
    WorktreeMissing {
        repo_update: (u64, Arc<Repository>, RepoStamp),
    },
    Changes {
        repo_update: Option<(u64, Arc<Repository>, RepoStamp)>,
        read_seq: u64,
        repo: Arc<Repository>,
        read: Arc<WorktreeRead>,
        read_at: Instant,
    },
    WorktreeError {
        repo_update: Option<(u64, Arc<Repository>, RepoStamp)>,
        read_seq: u64,
        repo: Arc<Repository>,
        error: String,
    },
}

struct ReadAnswer {
    token: u64,
    outcome: ReadOutcome,
}

enum TreeAnswer {
    Ready { token: u64, tree: FileTree },
    Error { token: u64, message: String },
}

enum OpenEvent {
    Read(ReadAnswer),
    Tree(TreeAnswer),
}

struct ReadJob {
    token: u64,
    _cancel: CancelOnDrop,
}

struct TreeJob {
    token: u64,
    of: Arc<WorktreeRead>,
    dirs_rev: u64,
    snapshot_dirs: BTreeSet<String>,
    _cancel: CancelOnDrop,
}

struct TreeStanding {
    of: Arc<WorktreeRead>,
    tree: FileTree,
}

struct Opened {
    common: PathBuf,
    top: PathBuf,
    mode: FilesMode,
    file: Option<String>,
    first_line: usize,
    file_gone: bool,
    /// Set when a refused read finds that the store no longer lists this worktree.
    worktree_gone: bool,
    /// Kept until the first tree is applied (through errors and replaced jobs),
    /// then resolved and cleared.
    pending_intent: Option<OpenIntent>,
    /// True once the user explicitly picked a mode or file.
    user_picked_mode: bool,
    user_picked_file: bool,
    /// True once the user explicitly changed mode, file, or open folders so
    /// leaving before the first tree still preserves their choice.
    user_touched: bool,
    /// Current changes/rows/renamed snapshot taken from the store.
    read: Option<Arc<WorktreeRead>>,
    /// Standing file tree and the `WorktreeRead` it was built for.
    tree: Option<TreeStanding>,
    /// Changes snapshot for which the last tree job failed (prevents retrying
    /// on store notifies until `wake`).
    failed_tree_of: Option<Arc<WorktreeRead>>,
    /// Active read job (repository if needed + worktree changes).
    read_job: Option<ReadJob>,
    /// Active tree job (`ls-files` + tree build).
    tree_job: Option<TreeJob>,
    /// Tree's own error; cleared when a tree arrives.
    error: Option<String>,
    /// Store error currently shown for this worktree (worktree error, or
    /// repository error while this worktree has no fresh read).
    store_error: Option<String>,
    open_dirs: BTreeSet<String>,
    /// Incremented whenever `open_dirs` changes so a late-arriving tree closes
    /// folders removed while the job ran and expands folders added since.
    dirs_rev: u64,
    files_scroll: ScrollHandle,
    files_height: Rc<Cell<f32>>,
    /// One-shot target row index in All files to scroll into sight once the
    /// viewport height is measured (never set on rereads).
    scroll_file_row: Rc<Cell<Option<usize>>>,
    worktrees_scroll: ScrollHandle,
    scroll_open_worktree: Rc<Cell<bool>>,
    worktree_order: WorktreeOrder,
}

impl Opened {
    fn renamed_from(&self, path: &str) -> Option<&str> {
        self.read.as_ref()?.renamed.get(path).map(String::as_str)
    }

    #[cfg(test)]
    fn is_idle(&self) -> bool {
        self.read_job.is_none() && self.tree_job.is_none()
    }
}

fn record_ancestor_dirs(path: &str, open_dirs: &mut BTreeSet<String>) {
    let mut prefix = path;
    while let Some((dir, _)) = prefix.rsplit_once('/') {
        open_dirs.insert(dir.to_owned());
        prefix = dir;
    }
}

fn build_changed_rows(files: &[ChangedFile]) -> Vec<ChangedRow> {
    let mut name_counts: HashMap<&str, usize> = HashMap::with_capacity(files.len());
    for f in files {
        let name = f.path.rsplit('/').next().unwrap_or(f.path.as_str());
        *name_counts.entry(name).or_insert(0) += 1;
    }
    files
        .iter()
        .map(|f| {
            let (dir, name) = match f.path.rsplit_once('/') {
                Some((dir, name)) => (Some(dir), name),
                None => (None, f.path.as_str()),
            };
            let folder = if name_counts.get(name).copied().unwrap_or(0) > 1 {
                dir.map(|d| d.rsplit('/').next().unwrap_or(d).to_owned())
            } else {
                None
            };
            ChangedRow {
                path: f.path.clone(),
                name: name.to_owned(),
                folder,
                from: f.from.clone(),
                status: f.status,
                added: f.added,
                removed: f.removed,
                binary: f.binary,
            }
        })
        .collect()
}

fn resolve_open_selection(
    intent: OpenIntent,
    changes: &WorktreeChanges,
    tree: &FileTree,
) -> (FilesMode, Option<String>, usize, bool) {
    let has_changes = !changes.files.is_empty();
    match intent {
        OpenIntent::Keep {
            mode,
            mut file,
            first_line,
        } => {
            let mode = if has_changes {
                mode
            } else {
                FilesMode::AllFiles
            };
            let file_gone = file
                .as_deref()
                .is_some_and(|path| tree.find_file(path).is_none());
            if file.is_none() && mode == FilesMode::Changed && has_changes {
                file = changes.files.first().map(|f| f.path.clone());
            }
            (mode, file, first_line, file_gone)
        }
        OpenIntent::FirstVisit { carry } => {
            if !has_changes {
                let (file, line) = match carry {
                    Some((path, line)) if tree.has_live_file(&path) => (Some(path), line),
                    _ => (None, 0),
                };
                (FilesMode::AllFiles, file, line, false)
            } else {
                let carried = carry.and_then(|(path, line)| {
                    let changed_and_live = tree.has_live_file(&path)
                        && changes
                            .files
                            .iter()
                            .any(|f| f.path == path && f.status != ChangeStatus::Deleted);
                    changed_and_live.then_some((Some(path), line))
                });
                let (file, line) =
                    carried.unwrap_or_else(|| (changes.files.first().map(|f| f.path.clone()), 0));
                (FilesMode::Changed, file, line, false)
            }
        }
    }
}

#[cfg(test)]
type ReadGate = Arc<dyn Fn(&Path) + Send + Sync>;
#[cfg(test)]
type TreeHook = Arc<dyn Fn(&Path) -> Option<String> + Send + Sync>;

fn spawn_read_worker(
    token: u64,
    common: PathBuf,
    top: PathBuf,
    ctx: OpenReadContext,
    cancel: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<OpenEvent>,
    #[cfg(test)] gate: Option<ReadGate>,
) {
    let _ = std::thread::Builder::new()
        .name(format!("code-read-{token}"))
        .spawn(move || {
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let repo_seq = ctx.read_seq.fetch_add(1, Ordering::SeqCst);
            let Some(place) = place::find(&top).filter(|p| p.common == common && p.top == top)
            else {
                let wt_seq = ctx.read_seq.fetch_add(1, Ordering::SeqCst);
                let _ = tx.unbounded_send(OpenEvent::Read(ReadAnswer {
                    token,
                    outcome: ReadOutcome::FolderGone {
                        read_seq: wt_seq,
                        repo: ctx.repo,
                    },
                }));
                return;
            };
            let current_stamp = repository::stamp(&place);
            let unchanged = match (&ctx.repo, &ctx.stamp) {
                (Some(cached_repo), Some(cached_stamp))
                    if *cached_stamp == current_stamp && cached_repo.worktree_dirs_match() =>
                {
                    Some(Arc::clone(cached_repo))
                }
                _ => None,
            };
            let (repo, repo_update) = match unchanged {
                Some(repo) => (repo, None),
                None => {
                    let until = Until::with_cancel(
                        Instant::now() + repository::TIMEOUT,
                        Arc::clone(&cancel),
                    );
                    match repository::read(&place, &until) {
                        Ok(repo) => {
                            let repo = Arc::new(repo);
                            let update = (repo_seq, Arc::clone(&repo), current_stamp);
                            (repo, Some(update))
                        }
                        Err(_) if cancel.load(Ordering::Acquire) => return,
                        Err(err) => {
                            let _ = tx.unbounded_send(OpenEvent::Read(ReadAnswer {
                                token,
                                outcome: ReadOutcome::RepoError {
                                    repo_seq,
                                    name: repo_name_fallback(&place),
                                    error: repo_error_message(err),
                                },
                            }));
                            return;
                        }
                    }
                }
            };
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let Some(wt) = repo
                .worktrees
                .iter()
                .find(|wt| wt.top == top && !wt.missing)
            else {
                let outcome = match repo_update {
                    Some(repo_update) => ReadOutcome::WorktreeMissing { repo_update },
                    None => {
                        let wt_seq = ctx.read_seq.fetch_add(1, Ordering::SeqCst);
                        ReadOutcome::FolderGone {
                            read_seq: wt_seq,
                            repo: Some(repo),
                        }
                    }
                };
                let _ = tx.unbounded_send(OpenEvent::Read(ReadAnswer { token, outcome }));
                return;
            };

            let read_seq = ctx.read_seq.fetch_add(1, Ordering::SeqCst);
            let read_at = Instant::now();
            #[cfg(test)]
            if let Some(gate) = &gate {
                gate(&top);
            }
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let until = Until::with_cancel(read_at + changes::TIMEOUT, Arc::clone(&cancel));
            match changes::read(&repo, wt, Some(&ctx.merge_base_cache), &until) {
                Ok(ch) => {
                    if cancel.load(Ordering::Acquire) {
                        return;
                    }
                    let read = Arc::new(WorktreeRead::from_changes(ch));
                    let _ = tx.unbounded_send(OpenEvent::Read(ReadAnswer {
                        token,
                        outcome: ReadOutcome::Changes {
                            repo_update,
                            read_seq,
                            repo,
                            read,
                            read_at,
                        },
                    }));
                }
                Err(ChangesError::Cancelled) => {}
                Err(err) => {
                    if cancel.load(Ordering::Acquire) {
                        return;
                    }
                    let error = if err == ChangesError::MissingWorktree {
                        "This worktree is no longer there".to_owned()
                    } else {
                        err.to_string()
                    };
                    let _ = tx.unbounded_send(OpenEvent::Read(ReadAnswer {
                        token,
                        outcome: ReadOutcome::WorktreeError {
                            repo_update,
                            read_seq,
                            repo,
                            error,
                        },
                    }));
                }
            }
        });
}

fn spawn_tree_worker(
    token: u64,
    top: PathBuf,
    of: Arc<WorktreeRead>,
    open_dirs: BTreeSet<String>,
    cancel: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<OpenEvent>,
    #[cfg(test)] hook: Option<TreeHook>,
) {
    let _ = std::thread::Builder::new()
        .name(format!("code-tree-{token}"))
        .spawn(move || {
            if cancel.load(Ordering::Acquire) {
                return;
            }
            #[cfg(test)]
            if let Some(hook) = &hook
                && let Some(message) = hook(&top)
            {
                if !cancel.load(Ordering::Acquire) {
                    let _ =
                        tx.unbounded_send(OpenEvent::Tree(TreeAnswer::Error { token, message }));
                }
                return;
            }
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let deleted_paths: Vec<String> = of
                .changes
                .files
                .iter()
                .filter(|f| f.status == ChangeStatus::Deleted)
                .map(|f| f.path.clone())
                .collect();
            let until = Until::with_cancel(Instant::now() + tree::TIMEOUT, Arc::clone(&cancel));
            let mut tree = match tree::read_with_extra(&top, &deleted_paths, tree::TIMEOUT, &until)
            {
                Ok(tree) => tree,
                Err(_) if cancel.load(Ordering::Acquire) => return,
                Err(err) => {
                    let _ = tx.unbounded_send(OpenEvent::Tree(TreeAnswer::Error {
                        token,
                        message: repo_error_message(err),
                    }));
                    return;
                }
            };
            if cancel.load(Ordering::Acquire) {
                return;
            }
            tree.apply_changes(&of.changes.files);
            for dir in &open_dirs {
                tree.expand_dir(dir);
            }
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let _ = tx.unbounded_send(OpenEvent::Tree(TreeAnswer::Ready { token, tree }));
        });
}

// ---------------------------------------------------------------- Code pane

impl gpui::EventEmitter<super::Leave> for Code {}

/// Per-pane Code view over the shared per-profile [`Repositories`] store.
pub(super) struct Code {
    repos: Entity<Repositories>,
    text_selection: RefCell<super::selection::Selection>,
    focus: FocusHandle,
    visible: Rc<Cell<bool>>,
    shown: bool,
    clock: super::Clock,
    list: listing::Filter,
    search: Entity<NameField>,
    width: listing::Width,
    reveal: listing::Reveal,
    open: Option<Opened>,
    /// Last opened worktree per repository (common -> top) while the pane lives.
    last_worktree: HashMap<PathBuf, PathBuf>,
    /// Remembered per-worktree state ((common, top) -> mode, file, line, open dirs).
    worktree_memory: HashMap<(PathBuf, PathBuf), WorktreeMemory>,
    next_job_token: u64,
    open_tx: mpsc::UnboundedSender<OpenEvent>,
    #[cfg(test)]
    read_gate: Option<ReadGate>,
    #[cfg(test)]
    tree_hook: Option<TreeHook>,
    _open_pump: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Code {
    pub(super) fn new(
        repos: Entity<Repositories>,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let search = cx.new(|cx| NameField::bare_filter(window, cx));
        let searched = cx.subscribe_in(
            &search,
            window,
            |code: &mut Self, _, event: &NameEvent, window, cx| match event {
                NameEvent::Changed(query) => {
                    code.list.query = query.clone();
                    code.list.cursor = None;
                    code.reveal.to_top();
                    cx.notify();
                }
                NameEvent::Cancel => {
                    window.focus(&code.focus, cx);
                    cx.notify();
                }
                _ => {}
            },
        );
        let observed = cx.observe(&repos, |code: &mut Self, _, cx| {
            code.sync_from_repos(cx);
            if code.shown && code.visible.get() {
                cx.notify();
            }
        });
        let (open_tx, mut open_rx) = mpsc::unbounded::<OpenEvent>();
        let open_pump = cx.spawn(async move |this, cx| {
            while let Some(event) = open_rx.next().await {
                let res = this.update(cx, |code, cx| match event {
                    OpenEvent::Read(answer) => code.apply_read_answer(answer, cx),
                    OpenEvent::Tree(answer) => code.apply_tree_answer(answer, cx),
                });
                if res.is_err() {
                    break;
                }
            }
        });
        Self {
            repos,
            text_selection: RefCell::new(super::selection::Selection::default()),
            focus,
            visible,
            shown: false,
            clock: super::Clock::default(),
            list: listing::Filter::default(),
            search,
            width: listing::Width::default(),
            reveal: listing::Reveal::default(),
            open: None,
            last_worktree: HashMap::new(),
            worktree_memory: HashMap::new(),
            next_job_token: 0,
            open_tx,
            #[cfg(test)]
            read_gate: None,
            #[cfg(test)]
            tree_hook: None,
            _open_pump: open_pump,
            _subscriptions: vec![searched, observed],
        }
    }

    fn alloc_token(&mut self) -> u64 {
        self.next_job_token = self.next_job_token.wrapping_add(1).max(1);
        self.next_job_token
    }

    /// Whether a repository is currently open in this pane.
    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// `(repository, worktree)` names for the shared reader bar while a
    /// repository is open.
    pub(super) fn opened(&self, cx: &App) -> Option<(String, String)> {
        let open = self.open.as_ref()?;
        let repos = self.repos.read(cx);
        if let Some(state) = repos.repo_state(&open.common) {
            let repo_name = state.known.name.clone();
            let wt_name = state
                .known
                .worktrees
                .iter()
                .find(|wt| wt.top == open.top)
                .map(|wt| wt.name.clone())
                .unwrap_or_else(|| folder_fallback(&open.top));
            return Some((repo_name, wt_name));
        }
        Some((
            folder_fallback(open.common.parent().unwrap_or(&open.common)),
            folder_fallback(&open.top),
        ))
    }

    /// Restore keyboard focus to the Code view (for top-bar Back and tab clicks).
    pub(super) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    /// Close the open repository and return to the list, keeping the list's
    /// search, choice, order, and scroll position.
    pub(super) fn back(&mut self, cx: &mut Context<Self>) {
        self.save_open_memory();
        if self.open.take().is_some() {
            self.text_selection.borrow_mut().forget();
            cx.notify();
        }
    }

    /// Up one level: close an open list menu, or close the open repository back
    /// to the list. Returns `false` on the plain list.
    pub(super) fn escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.list.menu.take().is_some() {
            cx.notify();
            return true;
        }
        if self.open.is_some() {
            self.back(cx);
            return true;
        }
        false
    }

    /// Pane was shown or woken: retry a failed tree job, reread the open
    /// worktree if its last read is older than [`WORKTREE_FRESH`], and sync
    /// with the store while keeping file, scrolls, and open folders.
    pub(super) fn wake(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.open.as_mut() {
            open.failed_tree_of = None;
        }
        self.start_read_if_stale(cx);
        self.sync_from_repos(cx);
        cx.notify();
    }

    /// Whether the Code section is selected in its pane; leaving clears
    /// pane-local list filters, search, menus, and midnight clock while keeping
    /// the sort order and any open repository (like a workbook in Sheets).
    pub(super) fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        let was_shown = std::mem::replace(&mut self.shown, shown);
        if !shown {
            if was_shown {
                self.list.reset();
                self.search.update(cx, |field, cx| field.clear(cx));
                self.clock = super::Clock::default();
                cx.notify();
            }
        } else if !was_shown {
            self.wake(cx);
        }
    }

    /// Open `common` at its last opened worktree in this pane, else the
    /// worktree with the newest work.
    pub(super) fn open_repo(&mut self, common: PathBuf, cx: &mut Context<Self>) {
        let top = {
            let repos = self.repos.read(cx);
            self.last_worktree
                .get(&common)
                .filter(|top| repos.has_worktree(&common, top))
                .cloned()
                .or_else(|| repos.newest_worktree_top(&common))
        };
        let Some(top) = top else {
            return;
        };
        self.open_worktree(common, top, cx);
    }

    /// Open a specific non-missing worktree `(common, top)` in this pane.
    pub(super) fn open_worktree(&mut self, common: PathBuf, top: PathBuf, cx: &mut Context<Self>) {
        if !self.repos.read(cx).has_worktree(&common, &top) {
            return;
        }
        if let Some(open) = self.open.as_ref()
            && open.common == common
            && open.top == top
        {
            self.wake(cx);
            return;
        }

        self.save_open_memory();
        let prev = self.open.take();
        let same_repo = prev.as_ref().is_some_and(|p| p.common == common);
        let carry = prev
            .as_ref()
            .filter(|p| p.common == common && p.top != top)
            .and_then(|p| {
                if p.pending_intent.is_none() || p.user_picked_file {
                    p.file.clone().map(|f| (f, p.first_line))
                } else {
                    match &p.pending_intent {
                        Some(OpenIntent::FirstVisit { carry }) => carry.clone(),
                        Some(OpenIntent::Keep {
                            file, first_line, ..
                        }) => file.clone().map(|f| (f, *first_line)),
                        None => p.file.clone().map(|f| (f, p.first_line)),
                    }
                }
            });

        let worktree_order = match prev.as_ref().filter(|_| same_repo) {
            Some(prev) => {
                let current_set = self.current_worktree_set(&common, cx);
                if current_set == prev.worktree_order.known_set {
                    prev.worktree_order.clone()
                } else {
                    self.repos.read(cx).compute_worktree_order(&common)
                }
            }
            None => self.repos.read(cx).compute_worktree_order(&common),
        };
        let worktrees_scroll = if same_repo {
            prev.as_ref()
                .map(|p| p.worktrees_scroll.clone())
                .unwrap_or_default()
        } else {
            ScrollHandle::new()
        };

        let memory = self
            .worktree_memory
            .get(&(common.clone(), top.clone()))
            .cloned();
        let (store_read, store_fresh, store_error, known_clean) = {
            let repos = self.repos.read(cx);
            let known_clean = repos
                .repo_state(&common)
                .and_then(|s| s.known.worktrees.iter().find(|wt| wt.top == top))
                .is_some_and(|wt| wt.counts_known && wt.changed_files == 0);
            (
                repos.worktree_read(&common, &top),
                repos.worktree_is_fresh(&common, &top),
                repos.open_worktree_error(&common, &top).map(str::to_owned),
                known_clean,
            )
        };

        // Initial immediate display from what the store already has; the tree
        // stays `None` until `sync_from_repos` delivers it.
        let (mut mode, mut file, first_line, open_dirs, intent) = match memory {
            Some(mem) => {
                let intent = OpenIntent::Keep {
                    mode: mem.mode,
                    file: mem.file.clone(),
                    first_line: mem.first_line,
                };
                (mem.mode, mem.file, mem.first_line, mem.open_dirs, intent)
            }
            None => {
                let intent = OpenIntent::FirstVisit {
                    carry: carry.clone(),
                };
                (FilesMode::Changed, None, 0, BTreeSet::new(), intent)
            }
        };

        if let Some(read) = &store_read {
            if read.changes.files.is_empty() {
                mode = FilesMode::AllFiles;
            } else if file.is_none() {
                file = carry
                    .as_ref()
                    .and_then(|(p, _)| {
                        read.changes
                            .files
                            .iter()
                            .any(|f| &f.path == p && f.status != ChangeStatus::Deleted)
                            .then(|| p.clone())
                    })
                    .or_else(|| read.changes.files.first().map(|f| f.path.clone()));
            }
        } else if known_clean {
            mode = FilesMode::AllFiles;
        }

        self.last_worktree.insert(common.clone(), top.clone());
        self.open = Some(Opened {
            common,
            top,
            mode,
            file,
            first_line,
            file_gone: false,
            worktree_gone: false,
            pending_intent: Some(intent),
            user_picked_mode: false,
            user_picked_file: false,
            user_touched: false,
            read: store_read,
            tree: None,
            failed_tree_of: None,
            read_job: None,
            tree_job: None,
            error: None,
            store_error,
            open_dirs,
            dirs_rev: 0,
            files_scroll: ScrollHandle::new(),
            files_height: Rc::new(Cell::new(0.0)),
            scroll_file_row: Rc::new(Cell::new(None)),
            worktrees_scroll,
            scroll_open_worktree: Rc::new(Cell::new(true)),
            worktree_order,
        });
        if !store_fresh {
            self.start_read_job(cx);
        }
        self.sync_from_repos(cx);
        self.text_selection.borrow_mut().forget();
        cx.notify();
    }

    fn current_worktree_set(&self, common: &Path, cx: &App) -> BTreeSet<PathBuf> {
        self.repos
            .read(cx)
            .repo_state(common)
            .map(|state| {
                state
                    .known
                    .worktrees
                    .iter()
                    .map(|wt| wt.top.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn save_open_memory(&mut self) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        self.last_worktree
            .insert(open.common.clone(), open.top.clone());
        if open.pending_intent.is_some() && !open.user_touched {
            return;
        }
        self.worktree_memory.insert(
            (open.common.clone(), open.top.clone()),
            WorktreeMemory {
                mode: open.mode,
                file: open.file.clone(),
                first_line: open.first_line,
                open_dirs: open.open_dirs.clone(),
            },
        );
    }

    /// Select a file in the open worktree without cancelling any worktree read
    /// or tree job.
    fn select_file(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        open.file = Some(path);
        open.first_line = 0;
        open.file_gone = false;
        open.user_picked_file = true;
        open.user_touched = true;
        self.save_open_memory();
        cx.notify();
    }

    fn set_files_mode(&mut self, mode: FilesMode, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        if open.mode == mode {
            return;
        }
        if mode == FilesMode::Changed && self.open_changed_count(open, cx) == Some(0) {
            return;
        }
        if let Some(open) = self.open.as_mut() {
            open.mode = mode;
            open.user_picked_mode = true;
            open.user_touched = true;
            if mode == FilesMode::AllFiles
                && let Some(path) = open.file.clone()
                && let Some(standing) = open.tree.as_mut()
                && let Some(row_idx) = standing.tree.reveal(&path)
            {
                record_ancestor_dirs(&path, &mut open.open_dirs);
                open.dirs_rev = open.dirs_rev.wrapping_add(1);
                let total = standing.tree.visible_len();
                let viewport_h = open.files_height.get();
                if viewport_h > 0.0 {
                    let y = files::scroll_offset_for_row(row_idx, total, viewport_h);
                    open.files_scroll.set_offset(point(px(0.0), px(-y)));
                    open.scroll_file_row.set(None);
                } else {
                    open.files_scroll.set_offset(point(px(0.0), px(0.0)));
                    open.scroll_file_row.set(Some(row_idx));
                }
            } else {
                open.files_scroll.set_offset(point(px(0.0), px(0.0)));
                open.scroll_file_row.set(None);
            }
        }
        self.save_open_memory();
        cx.notify();
    }

    fn toggle_dir(&mut self, vis_idx: usize, dir_path: String, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let Some(standing) = open.tree.as_mut() else {
            return;
        };
        if !standing.tree.toggle_row(vis_idx) {
            return;
        }
        if standing
            .tree
            .visible_row(vis_idx)
            .is_some_and(|row| row.expanded)
        {
            open.open_dirs.insert(dir_path);
        } else {
            open.open_dirs.remove(&dir_path);
        }
        open.dirs_rev = open.dirs_rev.wrapping_add(1);
        open.user_touched = true;
        self.save_open_memory();
        cx.notify();
    }

    /// Start a dedicated Read job (repository if needed + worktree changes) for
    /// the currently open worktree when the pane is shown/visible, the store's
    /// read is not fresh, and no read job is already running.
    fn start_read_if_stale(&mut self, cx: &mut Context<Self>) {
        if !self.shown || !self.visible.get() {
            return;
        }
        let Some((common, top)) = self.open.as_ref().and_then(|open| {
            open.read_job
                .is_none()
                .then(|| (open.common.clone(), open.top.clone()))
        }) else {
            return;
        };
        let fresh = self.repos.read(cx).worktree_is_fresh(&common, &top);
        if !fresh {
            self.start_read_job(cx);
        }
    }

    fn start_read_job(&mut self, cx: &mut Context<Self>) {
        let Some((common, top)) = self
            .open
            .as_ref()
            .map(|open| (open.common.clone(), open.top.clone()))
        else {
            return;
        };
        let ctx = self.repos.read(cx).open_read_context(&common);
        let token = self.alloc_token();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        spawn_read_worker(
            token,
            common,
            top,
            ctx,
            Arc::clone(&cancel_flag),
            self.open_tx.clone(),
            #[cfg(test)]
            self.read_gate.clone(),
        );
        if let Some(open) = self.open.as_mut() {
            open.read_job = Some(ReadJob {
                token,
                _cancel: CancelOnDrop(cancel_flag),
            });
        }
    }

    /// Put an open Read job's answer directly into the shared store (rebuilding
    /// entries and notifying other panes) and call [`Self::sync_from_repos`].
    fn apply_read_answer(&mut self, answer: ReadAnswer, cx: &mut Context<Self>) {
        let Some((common, top)) = self.open.as_ref().and_then(|open| {
            open.read_job
                .as_ref()
                .filter(|job| job.token == answer.token)
                .map(|_| (open.common.clone(), open.top.clone()))
        }) else {
            return;
        };
        if let Some(open) = self.open.as_mut() {
            open.read_job = None;
        }

        let (accepted, listed, fresh, has_error) = self.repos.update(cx, |repos, cx| {
            let (changed, accepted) = match answer.outcome {
                ReadOutcome::FolderGone { read_seq, repo } => {
                    let ok = repos.apply_worktree_error(
                        None,
                        read_seq,
                        &common,
                        top.clone(),
                        repo.as_ref(),
                        "This worktree is no longer there".to_owned(),
                    );
                    (ok, ok)
                }
                ReadOutcome::RepoError {
                    repo_seq,
                    name,
                    error,
                } => {
                    let ok = repos.apply_repo_error(
                        None,
                        repo_seq,
                        common.clone(),
                        top.clone(),
                        name,
                        error,
                    );
                    (ok, ok)
                }
                ReadOutcome::WorktreeMissing {
                    repo_update: (repo_seq, repo, stamp),
                } => {
                    let repo_changed = repos.apply_repo_read(None, repo_seq, repo, stamp);
                    (repo_changed, false)
                }
                ReadOutcome::Changes {
                    repo_update,
                    read_seq,
                    repo,
                    read,
                    read_at,
                } => {
                    let mut changed = false;
                    if let Some((repo_seq, r, stamp)) = repo_update {
                        changed |= repos.apply_repo_read(None, repo_seq, r, stamp);
                    }
                    let ok = repos.apply_worktree_changes(
                        None,
                        read_seq,
                        &common,
                        top.clone(),
                        repo,
                        read,
                        read_at,
                    );
                    changed |= ok;
                    (changed, ok)
                }
                ReadOutcome::WorktreeError {
                    repo_update,
                    read_seq,
                    repo,
                    error,
                } => {
                    let mut changed = false;
                    if let Some((repo_seq, r, stamp)) = repo_update {
                        changed |= repos.apply_repo_read(None, repo_seq, r, stamp);
                    }
                    let ok = repos.apply_worktree_error(
                        None,
                        read_seq,
                        &common,
                        top.clone(),
                        Some(&repo),
                        error,
                    );
                    changed |= ok;
                    (changed, ok)
                }
            };
            if changed {
                repos.rebuild_entries();
                cx.notify();
            }
            let listed = repos.has_worktree(&common, &top);
            let fresh = repos.worktree_is_fresh(&common, &top);
            let has_error = repos.open_worktree_error(&common, &top).is_some();
            (accepted, listed, fresh, has_error)
        });

        if !accepted {
            if !listed {
                if let Some(open) = self.open.as_mut() {
                    open.worktree_gone = true;
                    open.tree_job = None;
                }
            } else if !fresh && !has_error && self.shown && self.visible.get() {
                self.start_read_job(cx);
            }
        }
        self.sync_from_repos(cx);
        cx.notify();
    }

    /// Reconcile the open pane with the shared [`Repositories`] store. This is
    /// the ONLY place that starts a Tree job.
    fn sync_from_repos(&mut self, cx: &mut Context<Self>) {
        if !self.shown || !self.visible.get() {
            return;
        }
        let Some((common, top)) = self
            .open
            .as_ref()
            .map(|open| (open.common.clone(), open.top.clone()))
        else {
            return;
        };
        let current_set = self.current_worktree_set(&common, cx);
        let new_order = self.open.as_ref().and_then(|open| {
            (current_set != open.worktree_order.known_set)
                .then(|| self.repos.read(cx).compute_worktree_order(&common))
        });
        if let (Some(open), Some(order)) = (self.open.as_mut(), new_order) {
            open.worktree_order = order;
        }

        let (store_read, store_error, store_fresh, listed) = {
            let repos = self.repos.read(cx);
            (
                repos.worktree_read(&common, &top),
                repos.open_worktree_error(&common, &top).map(str::to_owned),
                repos.worktree_is_fresh(&common, &top),
                repos.has_worktree(&common, &top),
            )
        };

        let start_for = {
            let Some(open) = self.open.as_mut() else {
                return;
            };
            open.read = store_read.clone();
            open.store_error = store_error.clone();
            open.worktree_gone = !listed;
            if open.worktree_gone {
                open.tree = None;
                open.tree_job = None;
                return;
            }
            if store_error.is_some() {
                return;
            }
            if !store_fresh && open.read_job.is_some() {
                return;
            }
            let Some(target_read) = store_read else {
                return;
            };
            if let Some(job) = open.tree_job.as_ref() {
                if WorktreeRead::same_changes(&job.of, &target_read) {
                    return;
                }
                open.tree_job = None;
            }
            if open
                .tree
                .as_ref()
                .is_some_and(|standing| WorktreeRead::same_changes(&standing.of, &target_read))
            {
                open.error = None;
                open.failed_tree_of = None;
                return;
            }
            if open
                .failed_tree_of
                .as_ref()
                .is_some_and(|failed| WorktreeRead::same_changes(failed, &target_read))
            {
                return;
            }
            (target_read, open.open_dirs.clone(), open.dirs_rev)
        };

        let (target_read, snapshot_dirs, dirs_rev) = start_for;
        let token = self.alloc_token();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        spawn_tree_worker(
            token,
            top,
            Arc::clone(&target_read),
            snapshot_dirs.clone(),
            Arc::clone(&cancel_flag),
            self.open_tx.clone(),
            #[cfg(test)]
            self.tree_hook.clone(),
        );
        if let Some(open) = self.open.as_mut() {
            open.tree_job = Some(TreeJob {
                token,
                of: target_read,
                dirs_rev,
                snapshot_dirs,
                _cancel: CancelOnDrop(cancel_flag),
            });
        }
    }

    fn apply_tree_answer(&mut self, answer: TreeAnswer, cx: &mut Context<Self>) {
        let token = match &answer {
            TreeAnswer::Ready { token, .. } | TreeAnswer::Error { token, .. } => *token,
        };
        let job = {
            let Some(open) = self.open.as_mut() else {
                return;
            };
            if !open.tree_job.as_ref().is_some_and(|j| j.token == token) {
                return;
            }
            let Some(job) = open.tree_job.take() else {
                return;
            };
            job
        };

        let still_current = {
            let Some(open) = self.open.as_ref() else {
                return;
            };
            let repos = self.repos.read(cx);
            repos.open_worktree_error(&open.common, &open.top).is_none()
                && repos
                    .worktree_read(&open.common, &open.top)
                    .as_ref()
                    .is_some_and(|cur| WorktreeRead::same_changes(cur, &job.of))
        };
        if !still_current {
            self.sync_from_repos(cx);
            cx.notify();
            return;
        }

        match answer {
            TreeAnswer::Ready { mut tree, .. } => {
                let Some(open) = self.open.as_mut() else {
                    return;
                };
                if open.dirs_rev != job.dirs_rev {
                    for dir in job
                        .snapshot_dirs
                        .iter()
                        .rev()
                        .filter(|dir| !open.open_dirs.contains(*dir))
                    {
                        tree.collapse_dir(dir);
                    }
                    for dir in &open.open_dirs {
                        tree.expand_dir(dir);
                    }
                }
                if let Some(intent) = open.pending_intent.take() {
                    let (mode, file, first_line, file_gone) =
                        resolve_open_selection(intent, &job.of.changes, &tree);
                    if !open.user_picked_mode || job.of.changes.files.is_empty() {
                        open.mode = mode;
                    }
                    if open.user_picked_file {
                        open.file_gone = open
                            .file
                            .as_deref()
                            .is_some_and(|path| tree.find_file(path).is_none());
                    } else {
                        open.file = file;
                        open.first_line = first_line;
                        open.file_gone = file_gone;
                    }
                    if let Some(path) = open.file.clone()
                        && let Some(row_idx) = tree.reveal(&path)
                    {
                        record_ancestor_dirs(&path, &mut open.open_dirs);
                        if open.mode == FilesMode::AllFiles {
                            let total = tree.visible_len();
                            let viewport_h = open.files_height.get();
                            if viewport_h > 0.0 {
                                let y = files::scroll_offset_for_row(row_idx, total, viewport_h);
                                open.files_scroll.set_offset(point(px(0.0), px(-y)));
                                open.scroll_file_row.set(None);
                            } else {
                                open.scroll_file_row.set(Some(row_idx));
                            }
                        }
                    }
                } else {
                    if job.of.changes.files.is_empty() {
                        open.mode = FilesMode::AllFiles;
                    }
                    open.file_gone = open
                        .file
                        .as_deref()
                        .is_some_and(|path| tree.find_file(path).is_none());
                }
                open.read = Some(Arc::clone(&job.of));
                open.tree = Some(TreeStanding { of: job.of, tree });
                open.failed_tree_of = None;
                open.error = None;
                self.save_open_memory();
                cx.notify();
            }
            TreeAnswer::Error { message, .. } => {
                let Some(open) = self.open.as_mut() else {
                    return;
                };
                open.failed_tree_of = Some(job.of);
                open.error = Some(message);
                cx.notify();
            }
        }
    }

    /// Handle Cmd/Ctrl+C when a drag selected text while the outer pane holds focus.
    pub(super) fn notice_key(&self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let mut selection = self.text_selection.borrow_mut();
        key.key == "c" && selection.has_selection() && selection.key(key, cx)
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let command = if cfg!(target_os = "macos") {
            key.modifiers.platform
        } else {
            key.modifiers.control
        };
        if !self.focus.is_focused(window) {
            return;
        } else if key.key == "escape" && !key.modifiers.modified() {
            if event.is_held {
                return;
            }
            if !self.escape(cx) {
                cx.emit(super::Leave);
            }
        } else if command && key.key == "c" && self.text_selection.borrow().has_selection() {
            self.text_selection.borrow().copy(cx);
        } else if !self.list_key(key, window, cx) {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors();
        let body = if self.is_open() {
            self.open_body(window, cx)
        } else {
            self.catalog_body(window, cx)
        };
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(|code, _: &crate::desktop::Copy, window, cx| {
                if code.focus.is_focused(window) && code.text_selection.borrow().has_selection() {
                    code.text_selection.borrow().copy(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_key_down(cx.listener(|code, event: &KeyDownEvent, window, cx| {
                code.key(event, window, cx);
            }))
            .flex()
            .flex_col()
            .bg(c.surface)
            .child(body)
            .child(super::selection::events(cx))
    }
}

fn folder_fallback(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

impl super::selection::Selectable for Code {
    fn selection(&self) -> &RefCell<super::selection::Selection> {
        &self.text_selection
    }
}

impl Render for Code {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::Clock::begin();
        let drawn = loop {
            self.text_selection.borrow_mut().begin();
            let content = self.draw(window, cx).into_any_element();
            if !self.text_selection.borrow_mut().finish() {
                break content;
            }
        };
        self.clock.end(self.visible.clone(), cx);
        drawn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_code::git::{self, fixtures};
    use std::fs;

    fn init_repo(dir: &std::path::Path, subject: &str) {
        fs::create_dir_all(dir).unwrap();
        fixtures::git(dir, &["init", "-q", "-b", "main"]);
        fs::write(dir.join("README.md"), "# Fixture\n").unwrap();
        fixtures::git(dir, &["add", "-A"]);
        fixtures::git(dir, &["commit", "-qm", subject]);
    }

    /// Synchronizes a background worker thread with a GPUI test thread while
    /// keeping the test executor running (so channels/subscriptions that launch
    /// the worker never deadlock) and bounding every wait by a deadline.
    struct TestGate {
        entered: AtomicBool,
        release: Mutex<bool>,
        cvar: Condvar,
    }

    impl TestGate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                entered: AtomicBool::new(false),
                release: Mutex::new(false),
                cvar: Condvar::new(),
            })
        }

        fn pause(&self) {
            self.entered.store(true, Ordering::Release);
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut go = self.release.lock().unwrap_or_else(|p| p.into_inner());
            while !*go {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                let (guard, _) = self
                    .cvar
                    .wait_timeout(go, rem)
                    .unwrap_or_else(|p| p.into_inner());
                go = guard;
            }
        }

        fn wait_entered(&self, cx: &mut gpui::TestAppContext) {
            let start = Instant::now();
            while !self.entered.load(Ordering::Acquire) {
                cx.run_until_parked();
                if self.entered.load(Ordering::Acquire) {
                    return;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(15),
                    "timed out waiting for worker to enter TestGate"
                );
                cx.executor().advance_clock(NOTIFY_EVERY);
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn release(&self) {
            *self.release.lock().unwrap_or_else(|p| p.into_inner()) = true;
            self.cvar.notify_all();
        }
    }

    fn wait_for(
        cx: &mut gpui::TestAppContext,
        entity: &Entity<Repositories>,
        mut cond: impl FnMut(&Repositories) -> bool,
    ) {
        let start = Instant::now();
        loop {
            cx.run_until_parked();
            if entity.read_with(cx, |repos, _| cond(repos)) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "timed out waiting for Repositories condition"
            );
            cx.executor().advance_clock(NOTIFY_EVERY);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn new_test_repos(
        origin: &str,
        initial_known: KnownMap,
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Repositories>, Arc<Mutex<KnownMap>>) {
        new_test_repos_gated(origin, initial_known, None, cx)
    }

    fn new_test_repos_gated(
        origin: &str,
        initial_known: KnownMap,
        gate: Option<Arc<(Mutex<bool>, Condvar)>>,
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Repositories>, Arc<Mutex<KnownMap>>) {
        let store = Arc::new(Mutex::new(initial_known));
        let backend = KnownBackend::Memory {
            map: Arc::clone(&store),
            gate,
        };
        let entity = cx.new(|cx| Repositories::new(origin.into(), backend, cx));
        (entity, store)
    }

    #[gpui::test]
    fn two_agents_in_one_repository_each_find_it_and_both_are_listed_once(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let root = tempfile::tempdir().unwrap();
        let repo_dir = root.path().join("sample-one");
        init_repo(&repo_dir, "initial fixture commit");
        let sub_dir = repo_dir.join("nested");
        fs::create_dir_all(&sub_dir).unwrap();

        let (repos, _) = new_test_repos("p-two-agents", BTreeMap::new(), cx);
        let agents = vec![
            LocalAgent {
                name: "alpha".into(),
                folder: repo_dir.clone(),
                working: true,
            },
            LocalAgent {
                name: "beta".into(),
                folder: sub_dir,
                working: false,
            },
        ];
        repos.update(cx, |r, cx| {
            r.pane_shown(1, Vec::new(), Some(agents.clone()), cx)
        });
        wait_for(cx, &repos, |r| r.scanned_once && !r.scanning);

        repos.read_with(cx, |r, _| {
            assert_eq!(r.entries().len(), 1);
            let today = listing::today();
            let shown = listing::show(r.entries(), &listing::Filter::default(), today);
            assert_eq!(shown.order().count(), 1);
            let writer_ids: Vec<&str> = shown.writers.iter().map(|(a, _)| a.id.as_str()).collect();
            assert_eq!(writer_ids.len(), 2);
            assert!(writer_ids.contains(&"alpha"));
            assert!(writer_ids.contains(&"beta"));

            for name in ["alpha", "beta"] {
                let mut filter = listing::Filter::default();
                filter.pick(listing::Pick::Writer(listing::Agent {
                    name: name.into(),
                    id: name.into(),
                }));
                assert_eq!(
                    listing::show(r.entries(), &filter, today).order().count(),
                    1,
                    "{name} should find the repository once"
                );
            }
        });

        // Toggling working state without changing folders rebuilds entries with zero Git.
        let before_git = git::spawned_count();
        let before_gen = repos.read_with(cx, |r, _| r.active_gen);
        let mut toggled = agents;
        toggled[0].working = false;
        repos.update(cx, |r, cx| r.update_agents(Some(toggled), cx));
        cx.run_until_parked();
        assert_eq!(git::spawned_count(), before_git);
        assert_eq!(repos.read_with(cx, |r, _| r.active_gen), before_gen);
    }

    #[gpui::test]
    fn repository_appears_once_across_worktrees_and_agents_in_different_worktrees(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let root = tempfile::tempdir().unwrap();
        let main_dir = root.path().join("sample-wt");
        let linked_dir = root.path().join("sample-wt-feature");
        init_repo(&main_dir, "main commit");
        fixtures::git(
            &main_dir,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature-a",
                linked_dir.to_str().unwrap(),
            ],
        );

        let (repos, _) = new_test_repos("p-worktrees", BTreeMap::new(), cx);
        let agents = vec![
            LocalAgent {
                name: "lead".into(),
                folder: main_dir.clone(),
                working: false,
            },
            LocalAgent {
                name: "helper".into(),
                folder: linked_dir.clone(),
                working: true,
            },
        ];
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_dir, linked_dir], Some(agents), cx)
        });
        wait_for(cx, &repos, |r| r.scanned_once && !r.scanning);

        repos.read_with(cx, |r, _| {
            assert_eq!(r.entries().len(), 1);
            let entry = &r.entries()[0];
            assert_eq!(entry.who, "helper, lead");
            let today = listing::today();
            for name in ["lead", "helper"] {
                let mut filter = listing::Filter::default();
                filter.pick(listing::Pick::Writer(listing::Agent {
                    name: name.into(),
                    id: name.into(),
                }));
                assert_eq!(
                    listing::show(r.entries(), &filter, today).order().count(),
                    1
                );
            }
        });
    }

    #[gpui::test]
    fn second_pane_starts_no_second_scan(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let root = tempfile::tempdir().unwrap();
        let repo_dir = root.path().join("sample-shared");
        init_repo(&repo_dir, "shared commit");

        let (repos, _) = new_test_repos("p-second-pane", BTreeMap::new(), cx);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![repo_dir.clone()], Some(Vec::new()), cx)
        });
        wait_for(cx, &repos, |r| r.scanned_once && !r.scanning);
        let after_first = git::spawned_count();
        assert!(after_first > 0, "first scan must read Git");

        // Second pane opening on the same folder set starts zero Git processes.
        repos.update(cx, |r, cx| {
            r.pane_shown(2, vec![repo_dir], Some(Vec::new()), cx)
        });
        wait_for(cx, &repos, |r| !r.scanning);
        assert_eq!(
            git::spawned_count(),
            after_first,
            "second pane must spawn no extra Git processes"
        );
        assert_eq!(repos.read_with(cx, |r, _| r.entries().len()), 1);
    }

    #[gpui::test]
    fn two_panes_with_different_folders_list_both_without_cancelling_each_other(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let root = tempfile::tempdir().unwrap();
        let repo_a = root.path().join("repo-alpha");
        let repo_b = root.path().join("repo-beta");
        init_repo(&repo_a, "alpha commit");
        init_repo(&repo_b, "beta commit");

        let (repos, _) = new_test_repos("p-union", BTreeMap::new(), cx);
        // Pane 1 and Pane 2 bring disjoint folder sets (different windows).
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![repo_a.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| r.scanned_once && !r.scanning);
        assert_eq!(repos.read_with(cx, |r, _| r.entries().len()), 1);

        repos.update(cx, |r, cx| {
            r.pane_shown(2, vec![repo_b.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning);
        let titles: BTreeSet<String> = repos.read_with(cx, |r, _| {
            r.entries().iter().map(|e| e.title.clone()).collect()
        });
        assert_eq!(
            titles,
            BTreeSet::from(["repo-alpha".to_owned(), "repo-beta".to_owned()])
        );

        // Pane 1 waking with its own folders keeps Pane 2's repository and runs zero Git.
        let before_wake = git::spawned_count();
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![repo_a], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning);
        assert_eq!(git::spawned_count(), before_wake);
        assert_eq!(repos.read_with(cx, |r, _| r.entries().len()), 2);

        // Closing Pane 2 removes its folders without starting a scan.
        repos.update(cx, |r, _| r.unregister_pane(2));
        assert!(!repos.read_with(cx, |r, _| r.scanning));
        assert_eq!(git::spawned_count(), before_wake);
    }

    #[gpui::test]
    fn answer_of_a_cancelled_scan_is_dropped(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let (repos, _) = new_test_repos("p-cancel", BTreeMap::new(), cx);
        repos.update(cx, |r, _| {
            r.active_gen = 2;
            let stale_repo = Arc::new(Repository {
                common: PathBuf::from("/fake/stale/.git"),
                name: "stale-repo".into(),
                default_branch: Some("main".into()),
                default_local_oid: None,
                default_remote_oid: None,
                branches: Vec::new(),
                worktrees: Vec::new(),
            });
            let (changed, finished, _) = r.apply_answer(Answer::RepositoryRead {
                scan_id: Some(1),
                read_seq: 1,
                repo: stale_repo,
                stamp: RepoStamp::default(),
            });
            assert!(!changed);
            assert!(!finished);
            assert!(r.repos.is_empty());

            let (changed_fin, finished_fin, _) =
                r.apply_answer(Answer::ScanFinished { scan_id: 1 });
            assert!(!changed_fin);
            assert!(!finished_fin);
        });
    }

    #[gpui::test]
    fn known_list_is_drawn_before_any_git_runs(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-known".to_owned(),
            vec![KnownRepository {
                common: PathBuf::from("/cached/demo/.git"),
                name: "cached-demo".into(),
                default_branch: Some("main".into()),
                last_work: 1_700_000_000,
                subject: "cached subject".into(),
                worktrees: vec![KnownWorktree {
                    top: PathBuf::from("/cached/demo"),
                    name: "main".into(),
                    branch: Some("main".into()),
                    head: Some("1".repeat(40)),
                    committer_time: 1_700_000_000,
                    subject: "cached subject".into(),
                    is_main: true,
                    is_default: true,
                    last_work: 1_700_000_000,
                    changed_files: 2,
                    total_added: 10,
                    total_removed: 3,
                    counts_known: true,
                }],
            }],
        );
        let before_git = git::spawned_count();
        let (repos, _) = new_test_repos("p-known", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        assert_eq!(
            git::spawned_count(),
            before_git,
            "known list must load with zero Git processes"
        );
        repos.read_with(cx, |r, _| {
            assert_eq!(r.loading_state(), LoadingState::Ready);
            assert_eq!(r.entries().len(), 1);
            assert_eq!(r.entries()[0].title, "cached-demo");
            assert_eq!(r.entries()[0].line.as_deref(), Some("cached subject"));
        });
    }

    #[gpui::test]
    fn failed_repository_keeps_last_known_counts_and_shows_error(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let common = PathBuf::from("/cached/broken/.git");
        let top = PathBuf::from("/cached/broken");
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-error".to_owned(),
            vec![KnownRepository {
                common: common.clone(),
                name: "broken-demo".into(),
                default_branch: Some("main".into()),
                last_work: now_unix_secs(),
                subject: "last good subject".into(),
                worktrees: vec![KnownWorktree {
                    top: top.clone(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    head: Some("1".repeat(40)),
                    committer_time: now_unix_secs(),
                    subject: "last good subject".into(),
                    is_main: true,
                    is_default: true,
                    last_work: now_unix_secs(),
                    changed_files: 3,
                    total_added: 42,
                    total_removed: 7,
                    counts_known: true,
                }],
            }],
        );
        let (repos, _) = new_test_repos("p-error", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        repos.update(cx, |r, _| {
            r.active_gen = 1;
            let (changed, _, _) = r.apply_answer(Answer::RepositoryError {
                scan_id: Some(1),
                read_seq: 1,
                common: common.clone(),
                top: top.clone(),
                name: "broken-demo".into(),
                error: "Could not read repository".into(),
            });
            assert!(changed);
            r.rebuild_entries();
            let wt = &r.repos[&common].known.worktrees[0];
            assert!(wt.counts_known);
            assert_eq!(
                (wt.changed_files, wt.total_added, wt.total_removed),
                (3, 42, 7)
            );
            assert_eq!(
                r.entries()[0].line.as_deref(),
                Some("Could not read repository")
            );
            assert!(r.entries()[0].active);
        });
    }

    #[gpui::test]
    fn apply_repository_clears_freshness_timestamps_while_keeping_display_counts(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let root = tempfile::tempdir().unwrap();
        let repo_dir = root.path().join("sample-commit");
        init_repo(&repo_dir, "initial commit");
        fs::write(repo_dir.join("README.md"), "# Changed\nline two\n").unwrap();

        let (repos, store) = new_test_repos("p-stale-counts", BTreeMap::new(), cx);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![repo_dir.clone()], Some(Vec::new()), cx)
        });
        wait_for(cx, &repos, |r| r.scanned_once && !r.scanning);

        let place = place::find(&repo_dir).expect("repo place");
        repos.read_with(cx, |r, _| {
            let state = &r.repos[&place.common];
            assert_eq!(state.known.worktrees[0].changed_files, 1);
            assert!(!state.worktree_read_at.is_empty());
        });

        // Commit the file so the working tree is now clean and the stamp changes.
        fixtures::git(&repo_dir, &["add", "-A"]);
        fixtures::git(&repo_dir, &["commit", "-qm", "commit change"]);
        let new_stamp = repository::stamp(&place);
        let new_repo = repository::read(&place, &Until::new(Instant::now() + repository::TIMEOUT))
            .expect("fresh repository read");

        // Simulate a scan that applied RepositoryRead and then cancelled before
        // WorktreeChanges arrived: display counts stay, read timestamps clear.
        repos.update(cx, |r, _| {
            let gen_id = r.active_gen;
            let seq = r.next_read_seq();
            let (changed, _, _) = r.apply_answer(Answer::RepositoryRead {
                scan_id: Some(gen_id),
                read_seq: seq,
                repo: Arc::new(new_repo),
                stamp: new_stamp,
            });
            assert!(changed);
            let state = &r.repos[&place.common];
            assert!(state.known.worktrees[0].counts_known);
            assert_eq!(state.known.worktrees[0].changed_files, 1);
            assert!(state.worktree_read_at.is_empty());
        });

        // Next scan sees an equal stamp; because read timestamps were cleared,
        // it still reads the worktree and replaces the stale count with 0.
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![repo_dir], Some(Vec::new()), cx)
        });
        wait_for(cx, &repos, |r| !r.scanning);

        repos.read_with(cx, |r, _| {
            let wt = &r.repos[&place.common].known.worktrees[0];
            assert!(wt.counts_known);
            assert_eq!(wt.changed_files, 0);
        });
        let saved = store.lock().unwrap();
        let saved_list = &saved["p-stale-counts"];
        assert_eq!(saved_list.len(), 1);
        assert_eq!(saved_list[0].worktrees[0].changed_files, 0);
    }

    #[gpui::test]
    fn unknown_agents_do_not_prune_or_save_until_roster_is_known(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-unknown-agents".to_owned(),
            vec![KnownRepository {
                common: PathBuf::from("/cached/agent-repo/.git"),
                name: "cached-agent-repo".into(),
                default_branch: Some("main".into()),
                last_work: now_unix_secs(),
                subject: "agent commit".into(),
                worktrees: vec![KnownWorktree {
                    top: PathBuf::from("/cached/agent-repo"),
                    name: "main".into(),
                    branch: Some("main".into()),
                    head: Some("1".repeat(40)),
                    committer_time: now_unix_secs(),
                    subject: "agent commit".into(),
                    is_main: true,
                    is_default: true,
                    last_work: now_unix_secs(),
                    changed_files: 2,
                    total_added: 8,
                    total_removed: 1,
                    counts_known: true,
                }],
            }],
        );
        let (repos, store) = new_test_repos("p-unknown-agents", initial, cx);

        // Scan ends while agents are not yet known: cached agent repo stays listed and saved.
        repos.update(cx, |r, cx| r.pane_shown(1, Vec::new(), None, cx));
        wait_for(cx, &repos, |r| {
            r.known_loaded && r.scanned_once && !r.scanning
        });

        repos.read_with(cx, |r, _| {
            assert_eq!(r.entries().len(), 1);
            assert_eq!(r.entries()[0].title, "cached-agent-repo");
        });
        assert_eq!(store.lock().unwrap()["p-unknown-agents"].len(), 1);

        // Once agents are known and empty, the absent repo is pruned and saved.
        repos.update(cx, |r, cx| r.update_agents(Some(Vec::new()), cx));
        cx.run_until_parked();
        repos.read_with(cx, |r, _| {
            assert!(r.entries().is_empty());
        });
        assert!(store.lock().unwrap()["p-unknown-agents"].is_empty());
    }

    #[gpui::test]
    fn first_scan_waits_for_known_list_preserving_counts_on_failure_and_coalescing_folders(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let root = tempfile::tempdir().unwrap();
        let repo_broken = root.path().join("repo-broken");
        let repo_good = root.path().join("repo-good");
        let repo_unused = root.path().join("repo-unused");
        init_repo(&repo_broken, "broken initial");
        init_repo(&repo_good, "good initial");
        init_repo(&repo_unused, "unused initial");

        let place_broken = place::find(&repo_broken).expect("broken place");
        let place_good = place::find(&repo_good).expect("good place");
        let place_unused = place::find(&repo_unused).expect("unused place");
        // Corrupt Git config so `place::find` still discovers the repository
        // while `repository::read` fails with a Git error.
        fs::write(place_broken.common.join("config"), "[broken\n").unwrap();
        assert_eq!(place::find(&repo_broken), Some(place_broken.clone()));

        let mut initial = BTreeMap::new();
        initial.insert(
            "p-held-known".to_owned(),
            vec![KnownRepository {
                common: place_broken.common.clone(),
                name: "repo-broken".into(),
                default_branch: Some("main".into()),
                last_work: now_unix_secs(),
                subject: "cached before failure".into(),
                worktrees: vec![KnownWorktree {
                    top: place_broken.top.clone(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    head: Some("1".repeat(40)),
                    committer_time: now_unix_secs(),
                    subject: "cached before failure".into(),
                    is_main: true,
                    is_default: true,
                    last_work: now_unix_secs(),
                    changed_files: 3,
                    total_added: 15,
                    total_removed: 4,
                    counts_known: true,
                }],
            }],
        );

        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (repos, store) =
            new_test_repos_gated("p-held-known", initial, Some(Arc::clone(&gate)), cx);

        // Folders change twice while `code.json` load is held back; no scan may start yet.
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![repo_unused], Some(Vec::new()), cx);
        });
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![repo_broken, repo_good], Some(Vec::new()), cx);
        });
        cx.run_until_parked();
        repos.read_with(cx, |r, _| {
            assert!(!r.known_loaded);
            assert_eq!(r.active_gen, 0);
            assert!(!r.scanning);
        });

        // Release `code.json`: exactly ONE scan starts, using the newest folder set.
        {
            let (lock, cvar) = &*gate;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        wait_for(cx, &repos, |r| {
            r.known_loaded && r.scanned_once && !r.scanning
        });

        repos.read_with(cx, |r, _| {
            assert_eq!(r.active_gen, 1, "expected exactly one coalesced scan");
            assert!(r.repos.contains_key(&place_broken.common));
            assert!(r.repos.contains_key(&place_good.common));
            assert!(!r.repos.contains_key(&place_unused.common));
            let broken_state = &r.repos[&place_broken.common];
            assert!(broken_state.repo_error.is_some());
            assert!(broken_state.known.worktrees[0].counts_known);
            assert_eq!(broken_state.known.worktrees[0].changed_files, 3);
            let broken_entry = r
                .entries()
                .iter()
                .find(|entry| entry.title == "repo-broken")
                .expect("broken repo entry");
            assert!(broken_entry.active);
        });
        let saved = store.lock().unwrap();
        let saved_broken = saved["p-held-known"]
            .iter()
            .find(|repo| repo.common == place_broken.common)
            .expect("broken repo saved");
        assert_eq!(saved_broken.worktrees[0].changed_files, 3);
    }

    #[gpui::test]
    fn working_state_change_after_closing_pane_starts_no_scan(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let root = tempfile::tempdir().unwrap();
        let repo_a = root.path().join("repo-close-a");
        let repo_b = root.path().join("repo-close-b");
        init_repo(&repo_a, "close-a commit");
        init_repo(&repo_b, "close-b commit");

        let (repos, _) = new_test_repos("p-close-working", BTreeMap::new(), cx);
        let agent_idle = vec![LocalAgent {
            name: "alpha".into(),
            folder: repo_a.clone(),
            working: false,
        }];
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![repo_a.clone()], Some(agent_idle), cx);
        });
        wait_for(cx, &repos, |r| r.scanned_once && !r.scanning);

        repos.update(cx, |r, cx| {
            r.pane_shown(2, vec![repo_b], None, cx);
        });
        wait_for(cx, &repos, |r| !r.scanning);

        // Close Pane 2, leaving scanned_union with repo_b while pane_folders no longer has it.
        repos.update(cx, |r, _| r.unregister_pane(2));
        let gen_before = repos.read_with(cx, |r, _| r.active_gen);
        let git_before = git::spawned_count();

        // Agent begins working with the same folder set: must NOT start a scan.
        let agent_working = vec![LocalAgent {
            name: "alpha".into(),
            folder: repo_a,
            working: true,
        }];
        repos.update(cx, |r, cx| r.update_agents(Some(agent_working), cx));
        cx.run_until_parked();

        assert_eq!(repos.read_with(cx, |r, _| r.active_gen), gen_before);
        assert!(!repos.read_with(cx, |r, _| r.scanning));
        assert_eq!(git::spawned_count(), git_before);
    }

    #[gpui::test]
    fn agent_in_already_open_folder_does_not_restart_running_scan(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let root = tempfile::tempdir().unwrap();
        let repo_a = root.path().join("repo-open-a");
        init_repo(&repo_a, "open-a commit");

        let (repos, store) = new_test_repos("p-open-agent", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![repo_a.clone()], None, cx);
            assert_eq!(r.active_gen, 1);
            assert!(r.scanning);
        });

        // Roster arrives with an agent in the already-open folder while scan 1 runs.
        repos.update(cx, |r, cx| {
            r.update_agents(
                Some(vec![LocalAgent {
                    name: "alpha".into(),
                    folder: repo_a.clone(),
                    working: true,
                }]),
                cx,
            );
            assert_eq!(r.active_gen, 1);
            assert!(r.scanning);
        });

        wait_for(cx, &repos, |r| r.scanned_once && !r.scanning);
        repos.read_with(cx, |r, _| {
            assert_eq!(r.active_gen, 1);
            assert_eq!(r.entries().len(), 1);
            assert_eq!(r.entries()[0].who, "alpha");
        });
        assert_eq!(store.lock().unwrap()["p-open-agent"].len(), 1);
    }

    #[gpui::test]
    fn ancestors_index_maps_agents_to_deepest_worktree_and_stores_working_state(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let now = now_unix_secs();
        let common = PathBuf::from("/cached/nested-repo/.git");
        let main_top = PathBuf::from("/cached/nested-repo");
        let inner_top = PathBuf::from("/cached/nested-repo/.worktrees/swarm-a");
        let outer_sub = main_top.join("crates/app");
        let inner_sub = inner_top.join("crates/app/src");

        let mut initial = BTreeMap::new();
        initial.insert(
            "p-ancestors".to_owned(),
            vec![KnownRepository {
                common: common.clone(),
                name: "nested-repo".into(),
                default_branch: Some("main".into()),
                last_work: now,
                subject: "nested worktree".into(),
                worktrees: vec![
                    KnownWorktree {
                        top: main_top.clone(),
                        name: "main".into(),
                        branch: Some("main".into()),
                        head: Some("1".repeat(40)),
                        committer_time: now - 60,
                        subject: "main commit".into(),
                        is_main: true,
                        is_default: true,
                        last_work: now - 60,
                        changed_files: 0,
                        total_added: 0,
                        total_removed: 0,
                        counts_known: true,
                    },
                    KnownWorktree {
                        top: inner_top.clone(),
                        name: "swarm-a".into(),
                        branch: Some("swarm/a".into()),
                        head: Some("2".repeat(40)),
                        committer_time: now,
                        subject: "swarm commit".into(),
                        is_main: false,
                        is_default: false,
                        last_work: now,
                        changed_files: 2,
                        total_added: 40,
                        total_removed: 5,
                        counts_known: true,
                    },
                ],
            }],
        );
        let (repos, _) = new_test_repos("p-ancestors", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        repos.update(cx, |r, _| {
            assert_eq!(r.worktree_index.get(&main_top), Some(&common));
            assert_eq!(r.worktree_index.get(&inner_top), Some(&common));
            r.canonical_folders
                .insert(outer_sub.clone(), Some(outer_sub.clone()));
            r.canonical_folders
                .insert(inner_sub.clone(), Some(inner_sub.clone()));
            r.local_agents = vec![
                LocalAgent {
                    name: "zeta".into(),
                    folder: inner_sub.clone(),
                    working: true,
                },
                LocalAgent {
                    name: "alpha".into(),
                    folder: inner_sub,
                    working: false,
                },
                LocalAgent {
                    name: "lead".into(),
                    folder: outer_sub,
                    working: false,
                },
            ];
            r.rebuild_entries();

            assert_eq!(
                r.worktree_agents.get(&main_top),
                Some(&vec![WorktreeAgent {
                    name: "lead".into(),
                    working: false,
                }])
            );
            assert_eq!(
                r.worktree_agents.get(&inner_top),
                Some(&vec![
                    WorktreeAgent {
                        name: "alpha".into(),
                        working: false,
                    },
                    WorktreeAgent {
                        name: "zeta".into(),
                        working: true,
                    },
                ])
            );
            assert!(r.is_agent_working("zeta"));
            assert!(!r.is_agent_working("alpha"));
            assert!(!r.is_agent_working("lead"));
            assert_eq!(r.entries()[0].who, "alpha, lead, zeta");
        });
    }

    #[gpui::test]
    fn lower_worktree_read_seq_answers_are_dropped_even_after_apply_repository(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let now = now_unix_secs();
        let common = PathBuf::from("/cached/seq-repo/.git");
        let top = PathBuf::from("/cached/seq-repo");
        let linked_top = PathBuf::from("/cached/seq-repo-linked");
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-seq".to_owned(),
            vec![KnownRepository {
                common: common.clone(),
                name: "seq-repo".into(),
                default_branch: Some("main".into()),
                last_work: now,
                subject: "initial".into(),
                worktrees: vec![
                    KnownWorktree {
                        top: top.clone(),
                        name: "main".into(),
                        branch: Some("main".into()),
                        head: Some("1".repeat(40)),
                        committer_time: now,
                        subject: "initial".into(),
                        is_main: true,
                        is_default: true,
                        last_work: now,
                        changed_files: 0,
                        total_added: 0,
                        total_removed: 0,
                        counts_known: true,
                    },
                    KnownWorktree {
                        top: linked_top.clone(),
                        name: "feat/linked".into(),
                        branch: Some("feat/linked".into()),
                        head: Some("2".repeat(40)),
                        committer_time: now,
                        subject: "linked".into(),
                        is_main: false,
                        is_default: false,
                        last_work: now,
                        changed_files: 0,
                        total_added: 0,
                        total_removed: 0,
                        counts_known: true,
                    },
                ],
            }],
        );
        let (repos, _) = new_test_repos("p-seq", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        let make_read = |added: u64| {
            Arc::new(WorktreeRead::from_changes(WorktreeChanges {
                base: None,
                no_common_ancestor: false,
                files: Vec::new(),
                total_added: added,
                total_removed: 0,
                last_work: now,
            }))
        };
        let repo_snapshot = Arc::new(Repository {
            common: common.clone(),
            name: "seq-repo".into(),
            default_branch: Some("main".into()),
            default_local_oid: None,
            default_remote_oid: None,
            branches: Vec::new(),
            worktrees: vec![
                Worktree {
                    top: top.clone(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    head: Some("1".repeat(40)),
                    sha256: false,
                    committer_time: now,
                    subject: "initial".into(),
                    is_main: true,
                    is_default: true,
                    missing: false,
                },
                Worktree {
                    top: linked_top.clone(),
                    name: "feat/linked".into(),
                    branch: Some("feat/linked".into()),
                    head: Some("2".repeat(40)),
                    sha256: false,
                    committer_time: now,
                    subject: "linked".into(),
                    is_main: false,
                    is_default: false,
                    missing: false,
                },
            ],
        });

        repos.update(cx, |r, _| {
            r.active_gen = 1;
            let t0 = Instant::now();

            // Read 2 arrives first and applies.
            let (changed, _, _) = r.apply_answer(Answer::WorktreeChanges {
                scan_id: None,
                read_seq: 2,
                common: common.clone(),
                top: top.clone(),
                repo: Arc::clone(&repo_snapshot),
                read: make_read(200),
                read_at: t0,
            });
            assert!(changed);
            assert_eq!(r.repos[&common].known.worktrees[0].total_added, 200);
            assert_eq!(r.repos[&common].changes[&top].changes.total_added, 200);

            // Also record a sequence number on `linked_top` before the refresh drops it.
            let (changed_linked, _, _) = r.apply_answer(Answer::WorktreeChanges {
                scan_id: None,
                read_seq: 2,
                common: common.clone(),
                top: linked_top.clone(),
                repo: Arc::clone(&repo_snapshot),
                read: make_read(50),
                read_at: t0,
            });
            assert!(changed_linked);
            assert_eq!(
                r.repos[&common].worktree_applied_seq.get(&linked_top),
                Some(&2)
            );

            // Older read 1 (both success and error) is dropped.
            let (changed_old_ok, _, _) = r.apply_answer(Answer::WorktreeChanges {
                scan_id: Some(1),
                read_seq: 1,
                common: common.clone(),
                top: top.clone(),
                repo: Arc::clone(&repo_snapshot),
                read: make_read(100),
                read_at: t0,
            });
            assert!(!changed_old_ok);
            assert_eq!(r.repos[&common].known.worktrees[0].total_added, 200);

            let (changed_old_err, _, _) = r.apply_answer(Answer::WorktreeError {
                scan_id: Some(1),
                read_seq: 1,
                common: common.clone(),
                top: top.clone(),
                repo: Some(Arc::clone(&repo_snapshot)),
                error: "stale failure".into(),
            });
            assert!(!changed_old_err);
            assert!(r.repos[&common].worktree_errors.is_empty());

            // Newer failure (read 3) applies and blocks an older success (read 2).
            let (changed_err, _, _) = r.apply_answer(Answer::WorktreeError {
                scan_id: None,
                read_seq: 3,
                common: common.clone(),
                top: top.clone(),
                repo: Some(Arc::clone(&repo_snapshot)),
                error: "newer failure".into(),
            });
            assert!(changed_err);
            assert_eq!(
                r.repos[&common]
                    .worktree_errors
                    .get(&top)
                    .map(String::as_str),
                Some("newer failure")
            );

            // apply_repository clears worktree_read_at for freshness, but keeps worktree_applied_seq.
            let refreshed = Arc::new(Repository {
                common: common.clone(),
                name: "seq-repo".into(),
                default_branch: Some("main".into()),
                default_local_oid: None,
                default_remote_oid: None,
                branches: Vec::new(),
                worktrees: vec![Worktree {
                    top: top.clone(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    head: Some("1".repeat(40)),
                    sha256: false,
                    committer_time: now,
                    subject: "initial".into(),
                    is_main: true,
                    is_default: true,
                    missing: false,
                }],
            });
            let (changed_repo, _, _) = r.apply_answer(Answer::RepositoryRead {
                scan_id: Some(1),
                read_seq: 1,
                repo: Arc::clone(&refreshed),
                stamp: RepoStamp::default(),
            });
            assert!(changed_repo);
            assert!(r.repos[&common].worktree_read_at.is_empty());

            // Read 2 is STILL dropped because read 3 was already applied.
            let (changed_stale, _, _) = r.apply_answer(Answer::WorktreeChanges {
                scan_id: None,
                read_seq: 2,
                common: common.clone(),
                top: top.clone(),
                repo: Arc::clone(&refreshed),
                read: make_read(250),
                read_at: t0,
            });
            assert!(!changed_stale);
            assert_eq!(
                r.repos[&common]
                    .worktree_errors
                    .get(&top)
                    .map(String::as_str),
                Some("newer failure")
            );

            // Read 4 applies, updates changes, and clears the error.
            let (changed_new, _, _) = r.apply_answer(Answer::WorktreeChanges {
                scan_id: None,
                read_seq: 4,
                common: common.clone(),
                top: top.clone(),
                repo: Arc::clone(&refreshed),
                read: make_read(400),
                read_at: t0,
            });
            assert!(changed_new);
            assert!(r.repos[&common].worktree_errors.is_empty());
            assert_eq!(r.repos[&common].known.worktrees[0].total_added, 400);
            assert_eq!(r.repos[&common].changes[&top].changes.total_added, 400);

            // The refresh above dropped `linked_top`; a later error and a later
            // success for it (even with scan_id None and higher read_seq) change nothing.
            assert!(
                !r.repos[&common]
                    .worktree_applied_seq
                    .contains_key(&linked_top)
            );
            let (changed_gone_err, _, _) = r.apply_answer(Answer::WorktreeError {
                scan_id: None,
                read_seq: 5,
                common: common.clone(),
                top: linked_top.clone(),
                repo: Some(Arc::clone(&repo_snapshot)),
                error: "removed worktree failed".into(),
            });
            assert!(!changed_gone_err);
            assert!(r.repos[&common].worktree_errors.is_empty());
            assert_eq!(r.repos[&common].display_error(), None);

            let (changed_gone_ok, _, _) = r.apply_answer(Answer::WorktreeChanges {
                scan_id: None,
                read_seq: 6,
                common: common.clone(),
                top: linked_top.clone(),
                repo: Arc::clone(&repo_snapshot),
                read: make_read(600),
                read_at: t0,
            });
            assert!(!changed_gone_ok);
            assert!(!r.repos[&common].changes.contains_key(&linked_top));
            assert!(
                !r.repos[&common]
                    .worktree_applied_seq
                    .contains_key(&linked_top)
            );
        });
    }

    #[gpui::test]
    fn worktree_tags_carry_top_to_distinguish_same_name_detached_worktrees(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let now = now_unix_secs();
        let top_a = PathBuf::from("/cached/a/detached-wt");
        let top_b = PathBuf::from("/cached/b/detached-wt");
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-same-name".to_owned(),
            vec![KnownRepository {
                common: PathBuf::from("/cached/same-name/.git"),
                name: "same-name".into(),
                default_branch: Some("main".into()),
                last_work: now,
                subject: "detached".into(),
                worktrees: vec![
                    KnownWorktree {
                        top: top_a.clone(),
                        name: "detached-wt".into(),
                        branch: None,
                        head: Some("1".repeat(40)),
                        committer_time: now,
                        subject: "detached a".into(),
                        is_main: false,
                        is_default: false,
                        last_work: now,
                        changed_files: 1,
                        total_added: 12,
                        total_removed: 3,
                        counts_known: true,
                    },
                    KnownWorktree {
                        top: top_b.clone(),
                        name: "detached-wt".into(),
                        branch: None,
                        head: Some("2".repeat(40)),
                        committer_time: now - 30,
                        subject: "detached b".into(),
                        is_main: false,
                        is_default: false,
                        last_work: now - 30,
                        changed_files: 2,
                        total_added: 25,
                        total_removed: 4,
                        counts_known: true,
                    },
                ],
            }],
        );
        let (repos, _) = new_test_repos("p-same-name", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        repos.read_with(cx, |r, _| {
            let tags = r.worktree_tags(0);
            assert_eq!(tags.len(), 2);
            assert_eq!(tags[0].name, "detached-wt");
            assert_eq!(tags[1].name, "detached-wt");
            assert_eq!(tags[0].top, top_a);
            assert_eq!(tags[1].top, top_b);
        });
    }

    #[gpui::test]
    #[ignore = "headless --release timing benchmark for Repositories::rebuild_entries"]
    fn perf_rebuild_entries_100_repos_300_worktrees_100_agents(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let now = now_unix_secs();
        let mut known_repos = Vec::with_capacity(100);
        let mut canonical_folders = HashMap::with_capacity(100);
        let mut local_agents = Vec::with_capacity(100);

        for i in 0..100usize {
            let common = PathBuf::from(format!("/bench/workspace/repo-{i:03}/.git"));
            let main_top = PathBuf::from(format!("/bench/workspace/repo-{i:03}"));
            let wt1_top = PathBuf::from(format!("/bench/workspace/repo-{i:03}-wt-1"));
            let wt2_top = PathBuf::from(format!("/bench/workspace/repo-{i:03}-wt-2"));
            let t0 = now - (i as i64) * 60;
            let worktrees = vec![
                KnownWorktree {
                    top: main_top.clone(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    head: Some("1".repeat(40)),
                    committer_time: t0 - 30,
                    subject: format!("commit main {i:03}"),
                    is_main: true,
                    is_default: true,
                    last_work: t0 - 30,
                    changed_files: 0,
                    total_added: 0,
                    total_removed: 0,
                    counts_known: true,
                },
                KnownWorktree {
                    top: wt1_top.clone(),
                    name: format!("feat/work-{i:03}-a"),
                    branch: Some(format!("feat/work-{i:03}-a")),
                    head: Some("2".repeat(40)),
                    committer_time: t0 - 10,
                    subject: format!("commit wt1 {i:03}"),
                    is_main: false,
                    is_default: false,
                    last_work: t0 - 10,
                    changed_files: 3,
                    total_added: 120,
                    total_removed: 24,
                    counts_known: true,
                },
                KnownWorktree {
                    top: wt2_top.clone(),
                    name: format!("fix/work-{i:03}-b"),
                    branch: Some(format!("fix/work-{i:03}-b")),
                    head: Some("3".repeat(40)),
                    committer_time: t0,
                    subject: format!("commit wt2 {i:03}"),
                    is_main: false,
                    is_default: false,
                    last_work: t0,
                    changed_files: 1,
                    total_added: 15,
                    total_removed: 2,
                    counts_known: true,
                },
            ];
            known_repos.push(KnownRepository {
                common,
                name: format!("repo-{i:03}"),
                default_branch: Some("main".into()),
                last_work: t0,
                subject: format!("commit wt2 {i:03}"),
                worktrees,
            });

            let base = match i % 3 {
                0 => &main_top,
                1 => &wt1_top,
                _ => &wt2_top,
            };
            let folder = base.join("crates/core/src/module");
            canonical_folders.insert(folder.clone(), Some(folder.clone()));
            local_agents.push(LocalAgent {
                name: format!("agent-{i:03}"),
                folder,
                working: i.is_multiple_of(2),
            });
        }

        let mut initial = BTreeMap::new();
        initial.insert("p-perf-rebuild".to_owned(), known_repos);
        let (repos, _) = new_test_repos("p-perf-rebuild", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        repos.update(cx, |r, _| {
            r.canonical_folders = canonical_folders;
            r.local_agents = local_agents;
            r.rebuild_entries();
            assert_eq!(r.entries().len(), 100);
            assert!(r.entries().iter().all(|e| !e.who.is_empty()));

            for _ in 0..20 {
                r.rebuild_entries();
                std::hint::black_box(r.entries());
            }

            let mut samples_us = Vec::with_capacity(200);
            let total_start = Instant::now();
            for _ in 0..200 {
                let start = Instant::now();
                r.rebuild_entries();
                std::hint::black_box(r.entries());
                samples_us.push(start.elapsed().as_secs_f64() * 1e6);
            }
            let total_ms = total_start.elapsed().as_secs_f64() * 1e3;
            samples_us.sort_by(f64::total_cmp);
            println!(
                "perf_rebuild_entries repos=100 worktrees=300 agents=100 runs=200 min_us={:.1} median_us={:.1} p95_us={:.1} total_ms={:.2}",
                samples_us[0],
                samples_us[samples_us.len() / 2],
                samples_us[samples_us.len() * 95 / 100],
                total_ms,
            );
        });
    }

    fn wait_code(
        cx: &mut gpui::TestAppContext,
        code: &Entity<Code>,
        mut cond: impl FnMut(&Code) -> bool,
    ) {
        let start = Instant::now();
        loop {
            cx.run_until_parked();
            if code.read_with(cx, |code, _| cond(code)) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "timed out waiting for Code condition"
            );
            cx.executor().advance_clock(NOTIFY_EVERY);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn init_repo_with_worktrees(root: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let main_top = root.join("sample-repo");
        fs::create_dir_all(main_top.join("src")).unwrap();
        fixtures::git(&main_top, &["init", "-q", "-b", "main"]);
        fs::write(main_top.join("README.md"), "# Sample\n").unwrap();
        fs::write(main_top.join("src/shared.rs"), "pub fn shared() {}\n").unwrap();
        fs::write(main_top.join("src/only_a.rs"), "pub fn only_a() {}\n").unwrap();
        fixtures::git(&main_top, &["add", "-A"]);
        fixtures::git(&main_top, &["commit", "-qm", "initial commit"]);

        let wt_a = root.join("wt-a");
        fixtures::git(
            &main_top,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/alpha",
                wt_a.to_str().unwrap(),
            ],
        );
        fs::write(
            wt_a.join("src/shared.rs"),
            "pub fn shared() { let a = 1; }\n",
        )
        .unwrap();
        fs::write(
            wt_a.join("src/only_a.rs"),
            "pub fn only_a() { let a = 2; }\n",
        )
        .unwrap();
        fixtures::git(&wt_a, &["add", "-A"]);
        fixtures::git(&wt_a, &["commit", "-qm", "alpha work"]);

        let wt_b = root.join("wt-b");
        fixtures::git(
            &main_top,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/beta",
                wt_b.to_str().unwrap(),
            ],
        );
        fs::write(
            wt_b.join("src/shared.rs"),
            "pub fn shared() { let b = 1; }\n",
        )
        .unwrap();
        fs::write(wt_b.join("src/beta_only.rs"), "pub fn beta() {}\n").unwrap();
        fixtures::git(&wt_b, &["add", "-A"]);
        fixtures::git(&wt_b, &["commit", "-qm", "beta work"]);

        let main_canon = main_top.canonicalize().unwrap();
        let wt_a_canon = wt_a.canonicalize().unwrap();
        let wt_b_canon = wt_b.canonicalize().unwrap();
        let common = place::find(&main_canon).unwrap().common;
        (common, main_canon, wt_a_canon, wt_b_canon)
    }

    #[gpui::test]
    fn row_opens_newest_worktree_tag_opens_its_own_and_back_keeps_list(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, wt_b) = init_repo_with_worktrees(dir.path());
        // Make wt_b newer than wt_a by touching a changed file in wt_b.
        fs::write(
            wt_b.join("src/beta_only.rs"),
            "pub fn beta() { let x = 1; }\n",
        )
        .unwrap();

        let (repos, _) = new_test_repos("p-open-row-tag", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        // Give wt_b strictly higher last_work than wt_a so newest is unambiguous.
        let now = now_unix_secs();
        repos.update(cx, |r, _| {
            if let Some(state) = r.repos.get_mut(&common) {
                for wt in &mut state.known.worktrees {
                    if wt.top == wt_b {
                        wt.last_work = now;
                    } else if wt.top == wt_a {
                        wt.last_work = now - 120;
                    } else {
                        wt.last_work = now - 300;
                    }
                }
            }
            r.rebuild_entries();
        });

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code
        });
        // Set search query, shelf, and cursor on the list before opening.
        window
            .update(&mut visual, |code, _, cx| {
                code.list.query = "sample".into();
                code.list.sort = (listing::Sort::Title, true);
                code.list.cursor = Some(common.to_string_lossy().into_owned());
                code.open_repo(common.clone(), cx);
            })
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        window
            .read_with(&visual, |code, _| {
                assert_eq!(code.open.as_ref().unwrap().top, wt_b);
            })
            .unwrap();

        // Going back keeps list query, sort, and cursor intact.
        window
            .update(&mut visual, |code, _, cx| code.back(cx))
            .unwrap();
        window
            .read_with(&visual, |code, _| {
                assert!(!code.is_open());
                assert_eq!(code.list.query, "sample");
                assert_eq!(code.list.sort, (listing::Sort::Title, true));
                assert_eq!(
                    code.list.cursor.as_deref(),
                    Some(common.to_string_lossy().as_ref())
                );
            })
            .unwrap();

        // Opening a specific tag opens that exact worktree (wt_a), and then
        // opening the repository row remembers wt_a as last open.
        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(common.clone(), wt_a.clone(), cx);
            })
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        window
            .read_with(&visual, |code, _| {
                assert_eq!(code.open.as_ref().unwrap().top, wt_a);
            })
            .unwrap();

        window
            .update(&mut visual, |code, _, cx| {
                code.back(cx);
                code.open_repo(common.clone(), cx);
            })
            .unwrap();
        window
            .read_with(&visual, |code, _| {
                assert_eq!(code.open.as_ref().unwrap().top, wt_a);
            })
            .unwrap();

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn switching_worktrees_remembers_each_and_carries_file_only_on_first_visit(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, wt_b) = init_repo_with_worktrees(dir.path());
        let wt_c = dir.path().join("wt-c");
        fixtures::git(
            &main_top,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/gamma",
                wt_c.to_str().unwrap(),
            ],
        );
        fs::write(wt_c.join("src/gamma.rs"), "pub fn gamma() {}\n").unwrap();
        fixtures::git(&wt_c, &["add", "-A"]);
        fixtures::git(&wt_c, &["commit", "-qm", "gamma work"]);
        let wt_c = wt_c.canonicalize().unwrap();

        let (repos, _) = new_test_repos("p-switch-memory", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code
        });

        // Open A, select src/shared.rs, set line 42 and AllFiles mode.
        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(common.clone(), wt_a.clone(), cx);
            })
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        window
            .update(&mut visual, |code, _, cx| {
                code.set_files_mode(FilesMode::AllFiles, cx);
                code.select_file("src/shared.rs".into(), cx);
                code.open.as_mut().unwrap().first_line = 42;
                code.save_open_memory();
                // First visit to B where src/shared.rs also changed -> keeps src/shared.rs at line 42.
                code.open_worktree(common.clone(), wt_b.clone(), cx);
            })
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.top, wt_b);
                assert_eq!(open.mode, FilesMode::Changed);
                assert_eq!(open.file.as_deref(), Some("src/shared.rs"));
                assert_eq!(open.first_line, 42);
            })
            .unwrap();

        // First visit to C from src/shared.rs (which did NOT change in C) -> C's first changed file.
        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(common.clone(), wt_c.clone(), cx);
            })
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.top, wt_c);
                assert_eq!(open.file.as_deref(), Some("src/gamma.rs"));
                assert_eq!(open.first_line, 0);
            })
            .unwrap();

        // Returning to A restores A's mode, file, and line exactly as left.
        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(common.clone(), wt_a.clone(), cx);
            })
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.top, wt_a);
                assert_eq!(open.mode, FilesMode::AllFiles);
                assert_eq!(open.file.as_deref(), Some("src/shared.rs"));
                assert_eq!(open.first_line, 42);
            })
            .unwrap();

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn slow_answer_for_previous_worktree_is_dropped_after_switching(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, wt_b) = init_repo_with_worktrees(dir.path());

        let (repos, _) = new_test_repos("p-slow-drop", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let gate_a = TestGate::new();
        let gate_worker = Arc::clone(&gate_a);
        let target_a = wt_a.clone();

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.read_gate = Some(Arc::new(move |top: &Path| {
                if top == target_a {
                    gate_worker.pause();
                }
            }));
            code
        });

        // Expire freshness so opening A runs the Read worker (pausing on gate).
        repos.update(cx, |r, _| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
        });
        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(common.clone(), wt_a.clone(), cx);
            })
            .unwrap();
        gate_a.wait_entered(cx);
        let old_token_a = window
            .read_with(&visual, |code, _| {
                code.open.as_ref().unwrap().read_job.as_ref().unwrap().token
            })
            .unwrap();

        // Switch to B while A is still blocked; B completes cleanly.
        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(common.clone(), wt_b.clone(), cx);
            })
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.top == wt_b && o.is_idle() && o.tree.is_some())
        });

        // Release A's worker AND also deliver late Read and Tree answers with
        // A's old token after B is open: both must be ignored and B stays intact.
        gate_a.release();
        window
            .update(&mut visual, |code, _, cx| {
                code.apply_read_answer(
                    ReadAnswer {
                        token: old_token_a,
                        outcome: ReadOutcome::FolderGone {
                            read_seq: code.repos.read(cx).next_read_seq(),
                            repo: None,
                        },
                    },
                    cx,
                );
                code.apply_tree_answer(
                    TreeAnswer::Error {
                        token: old_token_a,
                        message: "stale tree error from A".into(),
                    },
                    cx,
                );
            })
            .unwrap();
        cx.run_until_parked();
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.top, wt_b);
                assert!(!open.worktree_gone);
                assert_eq!(open.error, None);
                assert_eq!(open.store_error, None);
                assert!(
                    open.tree
                        .as_ref()
                        .unwrap()
                        .tree
                        .find_file("src/beta_only.rs")
                        .is_some()
                );
            })
            .unwrap();

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn clean_worktree_opens_all_files_and_shows_choose_a_file(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, _, _) = init_repo_with_worktrees(dir.path());

        let (repos, _) = new_test_repos("p-clean-wt", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code
        });
        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(common.clone(), main_top.clone(), cx);
            })
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        super::super::test_core::draw_window(&mut visual);
        super::super::test_core::draw_window(&mut visual);

        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.mode, FilesMode::AllFiles);
                assert_eq!(open.file, None);
                assert!(
                    code.text_selection
                        .borrow()
                        .texts()
                        .iter()
                        .any(|t| t == "Choose a file")
                );
            })
            .unwrap();

        // Attempting to switch to Changed on a clean worktree is ignored.
        window
            .update(&mut visual, |code, _, cx| {
                code.set_files_mode(FilesMode::Changed, cx);
            })
            .unwrap();
        window
            .read_with(&visual, |code, _| {
                assert_eq!(code.open.as_ref().unwrap().mode, FilesMode::AllFiles);
            })
            .unwrap();

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn drag_over_file_name_copies_without_opening_and_selection_scales_with_viewport(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let now = now_unix_secs();
        let common = PathBuf::from("/virtual/large-repo/.git");
        let top = PathBuf::from("/virtual/large-repo");
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-virtual-list".to_owned(),
            vec![KnownRepository {
                common: common.clone(),
                name: "large-repo".into(),
                default_branch: Some("main".into()),
                last_work: now,
                subject: "many files".into(),
                worktrees: vec![KnownWorktree {
                    top: top.clone(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    head: Some("1".repeat(40)),
                    committer_time: now,
                    subject: "many files".into(),
                    is_main: true,
                    is_default: true,
                    last_work: now,
                    changed_files: 0,
                    total_added: 0,
                    total_removed: 0,
                    counts_known: true,
                }],
            }],
        );
        let (repos, _) = new_test_repos("p-virtual-list", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        let paths: Vec<String> = (0..5_000).map(|i| format!("file-{i:04}.rs")).collect();
        let mut tree = FileTree::from_paths(paths);
        let read = Arc::new(WorktreeRead::from_changes(WorktreeChanges {
            base: None,
            no_common_ancestor: false,
            files: vec![ChangedFile {
                path: "file-0001.rs".into(),
                from: None,
                status: ChangeStatus::Modified,
                added: Some(3),
                removed: Some(1),
                binary: false,
            }],
            total_added: 3,
            total_removed: 1,
            last_work: now,
        }));
        tree.apply_changes(&read.changes.files);

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.open = Some(Opened {
                common: common.clone(),
                top: top.clone(),
                mode: FilesMode::AllFiles,
                file: None,
                first_line: 0,
                file_gone: false,
                worktree_gone: false,
                pending_intent: None,
                user_picked_mode: false,
                user_picked_file: false,
                user_touched: false,
                read: Some(Arc::clone(&read)),
                tree: Some(TreeStanding {
                    of: Arc::clone(&read),
                    tree,
                }),
                failed_tree_of: None,
                read_job: None,
                tree_job: None,
                error: None,
                store_error: None,
                open_dirs: BTreeSet::new(),
                dirs_rev: 0,
                files_scroll: ScrollHandle::new(),
                files_height: Rc::new(Cell::new(240.0)),
                scroll_file_row: Rc::new(Cell::new(None)),
                worktrees_scroll: ScrollHandle::new(),
                scroll_open_worktree: Rc::new(Cell::new(false)),
                worktree_order: WorktreeOrder::default(),
            });
            code
        });

        visual.simulate_resize(gpui::size(px(1000.0), px(360.0)));
        super::super::test_core::draw_window(&mut visual);
        super::super::test_core::draw_window(&mut visual);

        // Registered selection texts scale with the ~15 visible rows, NOT 5,000 files.
        let (registered_count, name_bounds, badge_bounds) = window
            .read_with(&visual, |code, _| {
                let sel = code.text_selection.borrow();
                let texts = sel.texts();
                let name_idx = texts
                    .iter()
                    .position(|t| t == "file-0001.rs")
                    .expect("file-0001.rs visible");
                let badge_idx = texts
                    .iter()
                    .position(|t| t == "M")
                    .expect("M badge visible");
                assert!(
                    name_idx < badge_idx,
                    "row_text must register file name before its change badge"
                );
                (
                    texts.len(),
                    sel.painted_at(name_idx).expect("name bounds"),
                    sel.painted_at(badge_idx).expect("badge bounds"),
                )
            })
            .unwrap();
        assert!(
            registered_count < 80,
            "registered selection texts must scale with viewport, got {registered_count} for 5,000 files"
        );

        // Drag across the whole changed row ("file-0001.rs" through "M"),
        // trigger a redraw, then Cmd-C copies name BEFORE letter and opens no file.
        let y = name_bounds.center().y;
        let start = point(name_bounds.left() + px(1.0), y);
        let end = point(badge_bounds.right() - px(1.0), y);
        visual.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::default());
        visual.simulate_mouse_move(
            end,
            Some(gpui::MouseButton::Left),
            gpui::Modifiers::default(),
        );
        visual.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::default());
        super::super::test_core::draw_window(&mut visual);

        window
            .update(&mut visual, |code, _, cx| {
                assert_eq!(code.open.as_ref().unwrap().file, None);
                let copy = gpui::Keystroke {
                    modifiers: if cfg!(target_os = "macos") {
                        gpui::Modifiers::platform()
                    } else {
                        gpui::Modifiers::control()
                    },
                    key: "c".into(),
                    key_char: None,
                };
                assert!(code.notice_key(&copy, cx));
            })
            .unwrap();
        let copied = visual
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        let name_pos = copied
            .find("file-0001")
            .unwrap_or_else(|| panic!("expected file-0001 in {copied:?}"));
        let letter_pos = copied
            .rfind('M')
            .unwrap_or_else(|| panic!("expected M badge in {copied:?}"));
        assert!(
            name_pos < letter_pos,
            "expected file name before change letter, got {copied:?}"
        );

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn two_worktrees_with_same_name_each_open_their_own(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let main_top = dir.path().join("repo");
        fs::create_dir_all(&main_top).unwrap();
        fixtures::git(&main_top, &["init", "-q", "-b", "main"]);
        fs::write(main_top.join("base.txt"), "base\n").unwrap();
        fixtures::git(&main_top, &["add", "-A"]);
        fixtures::git(&main_top, &["commit", "-qm", "init"]);

        // Two detached worktrees whose folder basenames are both "shared-name".
        let dir_a = dir.path().join("box-a/shared-name");
        let dir_b = dir.path().join("box-b/shared-name");
        fs::create_dir_all(dir_a.parent().unwrap()).unwrap();
        fs::create_dir_all(dir_b.parent().unwrap()).unwrap();
        fixtures::git(
            &main_top,
            &["worktree", "add", "-q", "--detach", dir_a.to_str().unwrap()],
        );
        fixtures::git(
            &main_top,
            &["worktree", "add", "-q", "--detach", dir_b.to_str().unwrap()],
        );
        fs::write(dir_a.join("only_in_a.rs"), "pub fn a() {}\n").unwrap();
        fs::write(dir_b.join("only_in_b.rs"), "pub fn b() {}\n").unwrap();

        let main_canon = main_top.canonicalize().unwrap();
        let top_a = dir_a.canonicalize().unwrap();
        let top_b = dir_b.canonicalize().unwrap();
        let common = place::find(&main_canon).unwrap().common;

        let (repos, _) = new_test_repos("p-dup-wt-name", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_canon.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code
        });

        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(common.clone(), top_a.clone(), cx);
            })
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.top, top_a);
                assert_eq!(open.file.as_deref(), Some("only_in_a.rs"));
            })
            .unwrap();

        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(common.clone(), top_b.clone(), cx);
            })
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.top, top_b);
                assert_eq!(open.file.as_deref(), Some("only_in_b.rs"));
            })
            .unwrap();

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn scan_and_open_reads_keep_later_started_read_even_when_older_fails(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

        let (repos, _) = new_test_repos("p-scan-vs-open-order", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        // Expire freshness so the next scan reads wt_a again, and gate that scan
        // right after it takes its read_seq (the older read).
        let scan_gate = TestGate::new();
        let sg = Arc::clone(&scan_gate);
        let target = wt_a.clone();
        repos.update(cx, |r, cx| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
            r.scan_worktree_gate = Some(Arc::new(move |top: &Path| {
                if top == target {
                    sg.pause();
                }
            }));
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        scan_gate.wait_entered(cx);

        // Write a new change to wt_a AFTER the scan took its lower read_seq,
        // then start an open read (which takes a higher read_seq) and let it finish.
        fs::write(wt_a.join("src/after_open.rs"), "pub fn fresh() {}\n").unwrap();
        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        wait_for(cx, &repos, |r| {
            r.worktree_read(&common, &wt_a).is_some_and(|rd| {
                rd.changes
                    .files
                    .iter()
                    .any(|f| f.path == "src/after_open.rs")
            })
        });
        let (seq_after_open, repo_arc) = repos.read_with(cx, |r, _| {
            let state = &r.repos[&common];
            (
                state.worktree_applied_seq[&wt_a],
                state.repo.clone().unwrap(),
            )
        });

        // Now release the older scan AND also simulate an older WorktreeError:
        // neither may overwrite the newer open read.
        scan_gate.release();
        wait_for(cx, &repos, |r| !r.scanning);
        repos.update(cx, |r, _| {
            r.apply_answer(Answer::WorktreeError {
                scan_id: None,
                read_seq: seq_after_open.saturating_sub(1),
                common: common.clone(),
                top: wt_a.clone(),
                repo: Some(repo_arc),
                error: "stale failure".into(),
            });
        });

        repos.read_with(cx, |r, _| {
            assert_eq!(r.worktree_error(&common, &wt_a), None);
            let rd = r.worktree_read(&common, &wt_a).unwrap();
            assert_eq!(r.repos[&common].worktree_applied_seq[&wt_a], seq_after_open);
            assert!(
                rd.changes
                    .files
                    .iter()
                    .any(|f| f.path == "src/after_open.rs")
            );
        });

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn new_untracked_file_from_scan_appears_in_all_files_keeping_open_folders_and_file(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());
        fs::create_dir_all(wt_a.join("docs/sub")).unwrap();
        fs::write(wt_a.join("docs/sub/guide.md"), "# Guide\n").unwrap();

        let (repos, _) = new_test_repos("p-scan-untracked", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });

        // Switch to All files, open "docs", select "src/only_a.rs".
        window
            .update(&mut visual, |code, _, cx| {
                code.set_files_mode(FilesMode::AllFiles, cx);
                let docs_idx = {
                    let tree = &code.open.as_ref().unwrap().tree.as_ref().unwrap().tree;
                    tree.visible_index_of(tree.find_dir("docs").unwrap())
                        .unwrap()
                };
                code.toggle_dir(docs_idx, "docs".into(), cx);
                code.select_file("src/only_a.rs".into(), cx);
            })
            .unwrap();

        // Add a brand-new untracked file and trigger a scan (expiring freshness).
        fs::write(wt_a.join("docs/brand_new.txt"), "hello\n").unwrap();
        repos.update(cx, |r, cx| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| {
            r.worktree_read(&common, &wt_a).is_some_and(|rd| {
                rd.changes
                    .files
                    .iter()
                    .any(|f| f.path == "docs/brand_new.txt")
            })
        });
        wait_code(cx, &window, |c| {
            c.open.as_ref().is_some_and(|o| {
                o.is_idle()
                    && o.tree
                        .as_ref()
                        .is_some_and(|t| t.tree.find_file("docs/brand_new.txt").is_some())
            })
        });

        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.file.as_deref(), Some("src/only_a.rs"));
                assert!(open.open_dirs.contains("docs"));
                let tree = &open.tree.as_ref().unwrap().tree;
                assert!(
                    tree.visible_index_of(tree.find_file("docs/brand_new.txt").unwrap())
                        .is_some(),
                    "docs must stay expanded so docs/brand_new.txt is visible"
                );
            })
            .unwrap();

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn choosing_another_file_does_not_cancel_worktree_reads(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

        let (repos, _) = new_test_repos("p-no-cancel-file", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let gate = TestGate::new();
        let g = Arc::clone(&gate);

        // Expire freshness so opening wt_a launches a Read job paused on gate.
        repos.update(cx, |r, _| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
        });
        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.read_gate = Some(Arc::new(move |_| g.pause()));
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });

        gate.wait_entered(cx);

        // Select another file while the worktree read is paused on the gate.
        window
            .update(&mut visual, |code, _, cx| {
                code.select_file("src/only_a.rs".into(), cx);
                assert!(
                    !code
                        .open
                        .as_ref()
                        .unwrap()
                        .read_job
                        .as_ref()
                        .unwrap()
                        ._cancel
                        .0
                        .load(Ordering::Acquire),
                    "choosing another file must not cancel the worktree's read"
                );
            })
            .unwrap();

        gate.release();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.file.as_deref(), Some("src/only_a.rs"));
                assert!(open.tree.is_some());
            })
            .unwrap();

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn worktrees_order_stays_stable_when_agent_starts_working(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

        let (repos, _) = new_test_repos("p-wt-order-stable", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });

        let order_before = window
            .read_with(&visual, |code, _| {
                code.open.as_ref().unwrap().worktree_order.tops.clone()
            })
            .unwrap();
        assert_eq!(order_before.len(), 3);
        let last_top = order_before.last().unwrap().clone();

        // An agent starts working in the last worktree: the symbol updates,
        // while the row order does NOT move under the pointer.
        repos.update(cx, |r, cx| {
            r.canonical_folders
                .insert(last_top.clone(), Some(last_top.clone()));
            r.local_agents = vec![LocalAgent {
                name: "swift".into(),
                folder: last_top.clone(),
                working: true,
            }];
            r.rebuild_entries();
            cx.notify();
        });
        cx.run_until_parked();

        window
            .read_with(&visual, |code, cx| {
                assert!(code.repos.read(cx).is_worktree_working(&last_top));
                assert_eq!(
                    code.open.as_ref().unwrap().worktree_order.tops,
                    order_before,
                    "Worktrees row order must not reorder when an agent starts working"
                );
            })
            .unwrap();

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn counts_read_by_open_repository_show_in_list(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());
        // Seed store with only known metadata (counts_known = false, repo = None),
        // without running a scan, then open wt_a so the open worker reads it.
        let now = now_unix_secs();
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-open-sync-list".to_owned(),
            vec![KnownRepository {
                common: common.clone(),
                name: "sample-repo".into(),
                default_branch: Some("main".into()),
                last_work: now,
                subject: "alpha work".into(),
                worktrees: vec![
                    KnownWorktree {
                        top: main_top.clone(),
                        name: "main".into(),
                        branch: Some("main".into()),
                        head: None,
                        committer_time: now - 10,
                        subject: "initial commit".into(),
                        is_main: true,
                        is_default: true,
                        last_work: now - 10,
                        changed_files: 0,
                        total_added: 0,
                        total_removed: 0,
                        counts_known: false,
                    },
                    KnownWorktree {
                        top: wt_a.clone(),
                        name: "feat/alpha".into(),
                        branch: Some("feat/alpha".into()),
                        head: None,
                        committer_time: now,
                        subject: "alpha work".into(),
                        is_main: false,
                        is_default: false,
                        last_work: now,
                        changed_files: 0,
                        total_added: 0,
                        total_removed: 0,
                        counts_known: false,
                    },
                ],
            }],
        );
        let (repos, _) = new_test_repos("p-open-sync-list", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.read_with(cx, |r, _| {
            assert!(r.worktree_tags(0).is_empty());
        });

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        wait_for(cx, &repos, |r| !r.worktree_tags(0).is_empty());

        repos.read_with(cx, |r, _| {
            let tags = r.worktree_tags(0);
            assert_eq!(tags.len(), 1);
            assert_eq!(tags[0].top, wt_a);
            assert!(tags[0].total_added > 0);
        });

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn unreadable_repository_maps_agent_from_discovered_top(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let top = PathBuf::from("/broken/meadow-bridge");
        let common = PathBuf::from("/broken/meadow-bridge/.git");
        let (repos, _) = new_test_repos("p-broken-agent", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        repos.update(cx, |r, _| {
            r.active_gen = 1;
            r.canonical_folders.insert(top.clone(), Some(top.clone()));
            r.local_agents = vec![LocalAgent {
                name: "plover".into(),
                folder: top.clone(),
                working: false,
            }];
            r.apply_answer(Answer::RepositoryError {
                scan_id: Some(1),
                read_seq: 1,
                common: common.clone(),
                top: top.clone(),
                name: "meadow-bridge".into(),
                error: "Could not read repository".into(),
            });
            r.rebuild_entries();
        });

        repos.read_with(cx, |r, _| {
            assert_eq!(r.entries().len(), 1);
            assert_eq!(r.entries()[0].title, "meadow-bridge");
            assert_eq!(r.entries()[0].who, "plover");
            assert_eq!(r.entries()[0].others.len(), 1);
            assert_eq!(r.entries()[0].others[0].0.name, "plover");
            assert!(
                !r.has_openable_worktree(&common),
                "unreadable repo still has no openable worktree"
            );
        });
    }

    #[test]
    fn visible_window_clamps_offset_beyond_shorter_list() {
        assert_eq!(files::visible_window(0, -500.0, 240.0), 0..0);
        // 20 rows (480 px) inside 240 px viewport with stale offset -10,000 px:
        // clamps to max_top = 240 px (first = 10) instead of returning empty 20..20.
        let r = files::visible_window(20, -10_000.0, 240.0);
        assert!(
            r.start <= 10 && r.end == 20,
            "expected rows near end, got {r:?}"
        );
        // List shorter than viewport (5 rows = 120 px < 240 px) with huge offset:
        assert_eq!(files::visible_window(5, -10_000.0, 240.0), 0..5);
    }

    #[gpui::test]
    fn opened_from_known_with_read_held_takes_scan_changes_and_preserves_carry_on_fast_switch(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, wt_b) = init_repo_with_worktrees(dir.path());
        let wt_c = dir.path().join("wt-c");
        fixtures::git(
            &main_top,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/gamma",
                wt_c.to_str().unwrap(),
            ],
        );
        fs::write(
            wt_c.join("src/shared.rs"),
            "pub fn shared() { let c = 3; }\n",
        )
        .unwrap();
        fixtures::git(&wt_c, &["add", "-A"]);
        fixtures::git(&wt_c, &["commit", "-qm", "gamma work"]);
        let wt_c = wt_c.canonicalize().unwrap();

        let now = now_unix_secs();
        let make_known = |top: &Path, name: &str, is_main: bool| KnownWorktree {
            top: top.to_path_buf(),
            name: name.into(),
            branch: Some(name.into()),
            head: None,
            committer_time: now,
            subject: "known".into(),
            is_main,
            is_default: is_main,
            last_work: now,
            changed_files: 0,
            total_added: 0,
            total_removed: 0,
            counts_known: false,
        };
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-known-held".to_owned(),
            vec![KnownRepository {
                common: common.clone(),
                name: "sample-repo".into(),
                default_branch: Some("main".into()),
                last_work: now,
                subject: "known".into(),
                worktrees: vec![
                    make_known(&main_top, "main", true),
                    make_known(&wt_a, "feat/alpha", false),
                    make_known(&wt_b, "feat/beta", false),
                    make_known(&wt_c, "feat/gamma", false),
                ],
            }],
        );
        let (repos, _) = new_test_repos("p-known-held", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        let gate_a = TestGate::new();
        let ga = Arc::clone(&gate_a);
        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.read_gate = Some(Arc::new(move |_| ga.pause()));
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        gate_a.wait_entered(cx);

        // While open's read is held, a scan delivers changes: the first changed
        // file of wt_a is chosen from the opening intent.
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.tree.is_some() && o.tree_job.is_none())
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.mode, FilesMode::Changed);
                assert!(
                    open.file.is_some(),
                    "first changed file must be chosen when scan arrives during held read"
                );
            })
            .unwrap();

        // Release gate, pick src/shared.rs at line 42 on wt_a, then clear
        // store freshness/changes for wt_b and hold wt_b's read while switching
        // A -> B (fast) -> C, verifying B was not saved as visited and carry
        // reaches C; then test A -> B with scan arriving while B's read is held.
        gate_a.release();
        wait_code(cx, &window, |c| {
            c.open.as_ref().is_some_and(Opened::is_idle)
        });

        let gate_b = TestGate::new();
        let gb = Arc::clone(&gate_b);
        let target_b = wt_b.clone();
        repos.update(cx, |r, _| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.changes.remove(&wt_b);
                state.worktree_read_at.remove(&wt_b);
            }
        });
        window
            .update(&mut visual, |code, _, cx| {
                code.select_file("src/shared.rs".into(), cx);
                code.open.as_mut().unwrap().first_line = 42;
                code.save_open_memory();
                code.read_gate = Some(Arc::new(move |top: &Path| {
                    if top == target_b {
                        gb.pause();
                    }
                }));
                // Switch A -> B (B has no store changes, read held) -> C immediately.
                code.open_worktree(common.clone(), wt_b.clone(), cx);
            })
            .unwrap();
        gate_b.wait_entered(cx);
        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(common.clone(), wt_c.clone(), cx);
            })
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.top == wt_c && o.is_idle() && o.tree.is_some())
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.file.as_deref(), Some("src/shared.rs"));
                assert_eq!(open.first_line, 42);
                assert!(
                    !code
                        .worktree_memory
                        .contains_key(&(common.clone(), wt_b.clone())),
                    "leaving B before its first tree must not save B as visited"
                );
            })
            .unwrap();
        gate_b.release();

        // Now open B from C (carrying src/shared.rs @ 42) with B's read held
        // and let a scan deliver B's changes: carried file and line must win.
        let gate_b2 = TestGate::new();
        let gb2 = Arc::clone(&gate_b2);
        let target_b2 = wt_b.clone();
        window
            .update(&mut visual, |code, _, cx| {
                code.read_gate = Some(Arc::new(move |top: &Path| {
                    if top == target_b2 {
                        gb2.pause();
                    }
                }));
                code.open_worktree(common.clone(), wt_b.clone(), cx);
            })
            .unwrap();
        gate_b2.wait_entered(cx);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.top == wt_b && o.tree.is_some() && o.tree_job.is_none())
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.file.as_deref(), Some("src/shared.rs"));
                assert_eq!(open.first_line, 42);
            })
            .unwrap();
        gate_b2.release();
        wait_code(cx, &window, |c| {
            c.open.as_ref().is_some_and(Opened::is_idle)
        });
        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn scan_read_begun_then_open_read_begun_keeps_newer_open_file_in_changed_and_all_files(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

        let (repos, _) = new_test_repos("p-scan-then-open", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let scan_gate = TestGate::new();
        let sg = Arc::clone(&scan_gate);
        let target = wt_a.clone();
        repos.update(cx, |r, cx| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
            r.scan_worktree_gate = Some(Arc::new(move |top: &Path| {
                if top == target {
                    sg.pause();
                }
            }));
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        scan_gate.wait_entered(cx);

        // Open read starts AFTER scan took its seq, and pauses at its gate.
        let open_gate = TestGate::new();
        let og = Arc::clone(&open_gate);
        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.read_gate = Some(Arc::new(move |_| og.pause()));
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        open_gate.wait_entered(cx);

        // Release scan first (without the new file), then write the new file
        // and release open: scan must not cancel open, and open's file lands in
        // both Changed and All files.
        scan_gate.release();
        wait_for(cx, &repos, |r| !r.scanning);
        fs::write(wt_a.join("src/written_for_open.rs"), "pub fn newly() {}\n").unwrap();
        open_gate.release();
        wait_code(cx, &window, |c| {
            c.open.as_ref().is_some_and(|o| {
                o.is_idle()
                    && o.tree
                        .as_ref()
                        .is_some_and(|t| t.tree.find_file("src/written_for_open.rs").is_some())
            })
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert!(
                    open.read
                        .as_ref()
                        .unwrap()
                        .rows
                        .iter()
                        .any(|r| r.path == "src/written_for_open.rs")
                );
                assert!(
                    open.tree
                        .as_ref()
                        .unwrap()
                        .tree
                        .find_file("src/written_for_open.rs")
                        .is_some()
                );
            })
            .unwrap();
        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn open_read_held_then_newer_scan_failure_shows_error_and_matching_rows(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

        let (repos, _) = new_test_repos("p-held-then-fail", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let expected_rows = repos.read_with(cx, |r, _| {
            r.worktree_read(&common, &wt_a).unwrap().rows.clone()
        });
        let repo_arc = repos.read_with(cx, |r, _| r.repos[&common].repo.clone().unwrap());

        let gate = TestGate::new();
        let g = Arc::clone(&gate);
        let read_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let rc = Arc::clone(&read_calls);

        repos.update(cx, |r, _| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
        });
        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.read_gate = Some(Arc::new(move |_| {
                rc.fetch_add(1, Ordering::SeqCst);
                g.pause();
            }));
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        gate.wait_entered(cx);

        // Write a new file so the held open read WOULD produce different rows
        // if accepted, then apply a newer scan failure (higher seq) to store.
        fs::write(wt_a.join("src/ignored_after_fail.rs"), "pub fn x() {}\n").unwrap();
        repos.update(cx, |r, cx| {
            let fail_seq = r.next_read_seq();
            assert!(r.apply_worktree_error(
                None,
                fail_seq,
                &common,
                wt_a.clone(),
                Some(&repo_arc),
                "Git failed to read changes".into(),
            ));
            r.rebuild_entries();
            cx.notify();
        });

        gate.release();
        wait_code(cx, &window, |c| {
            c.open.as_ref().is_some_and(Opened::is_idle)
        });
        window
            .read_with(&visual, |code, cx| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(
                    open.store_error.as_deref(),
                    Some("Git failed to read changes")
                );
                assert_eq!(open.read.as_ref().unwrap().rows, expected_rows);
                assert_eq!(code.open_changed_count(open, cx), Some(expected_rows.len()));
                assert_eq!(read_calls.load(Ordering::SeqCst), 1);
            })
            .unwrap();
        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn commit_on_main_before_click_and_during_waiting_scan_both_show_no_changed_files(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, _, _) = init_repo_with_worktrees(dir.path());
        fs::write(main_top.join("README.md"), "# Dirty before commit\n").unwrap();

        let (repos, _) = new_test_repos("p-commit-main", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);
        repos.read_with(cx, |r, _| {
            assert_eq!(
                r.worktree_read(&common, &main_top)
                    .unwrap()
                    .changes
                    .files
                    .len(),
                1
            );
        });

        // Part 1: commit on main, expire freshness, click open -> 0 changed files.
        fixtures::git(&main_top, &["add", "-A"]);
        fixtures::git(&main_top, &["commit", "-qm", "commit dirty readme"]);
        repos.update(cx, |r, _| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
        });
        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.open_worktree(common.clone(), main_top.clone(), cx);
            code
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert!(open.read.as_ref().unwrap().changes.files.is_empty());
                assert_eq!(open.mode, FilesMode::AllFiles);
            })
            .unwrap();
        window
            .update(&mut visual, |code, _, cx| code.back(cx))
            .unwrap();

        // Part 2: dirty main again, scan reads repo R0 and waits before worktree,
        // commit on main, open and finish (reads R1 -> 0 changes), release scan
        // AND also deliver a stale-R0 answer with a HIGHER read_seq so
        // `worktree_base_matches` (not just read_seq) is proven to reject it
        // without advancing `worktree_applied_seq`.
        let repo_r0 = repos.read_with(cx, |r, _| r.repos[&common].repo.clone().unwrap());
        fs::write(main_top.join("README.md"), "# Second dirty edit\n").unwrap();
        let scan_gate = TestGate::new();
        let sg = Arc::clone(&scan_gate);
        let target_main = main_top.clone();
        repos.update(cx, |r, cx| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
            r.scan_worktree_gate = Some(Arc::new(move |top: &Path| {
                if top == target_main {
                    sg.pause();
                }
            }));
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        scan_gate.wait_entered(cx);

        fixtures::git(&main_top, &["add", "-A"]);
        fixtures::git(&main_top, &["commit", "-qm", "commit while scan waits"]);
        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(common.clone(), main_top.clone(), cx);
            })
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });

        // Release waiting scan (which holds R0 and sees the committed edit as changed).
        scan_gate.release();
        wait_for(cx, &repos, |r| !r.scanning);
        cx.run_until_parked();

        // Also deliver a stale-base R0 answer with a HIGHER read_seq than the
        // applied R1 read: `worktree_base_matches` must reject it without moving
        // `worktree_applied_seq` forward.
        let seq_after_r1 =
            repos.read_with(cx, |r, _| r.repos[&common].worktree_applied_seq[&main_top]);
        let stale_dirty = Arc::new(WorktreeRead::from_changes(WorktreeChanges {
            base: None,
            no_common_ancestor: false,
            files: vec![ChangedFile {
                path: "README.md".into(),
                from: None,
                status: ChangeStatus::Modified,
                added: Some(1),
                removed: Some(1),
                binary: false,
            }],
            total_added: 1,
            total_removed: 1,
            last_work: now_unix_secs(),
        }));
        repos.update(cx, |r, _| {
            let higher_seq = r.next_read_seq();
            assert!(higher_seq > seq_after_r1);
            assert!(
                !r.apply_worktree_changes(
                    None,
                    higher_seq,
                    &common,
                    main_top.clone(),
                    Arc::clone(&repo_r0),
                    stale_dirty,
                    Instant::now(),
                ),
                "higher-seq answer against stale Repository base R0 must be dropped"
            );
            assert_eq!(
                r.repos[&common].worktree_applied_seq[&main_top], seq_after_r1,
                "rejected stale-base answer must not advance worktree_applied_seq"
            );
        });

        repos.read_with(cx, |r, _| {
            let main_wt = r.repos[&common]
                .known
                .worktrees
                .iter()
                .find(|wt| wt.top == main_top)
                .unwrap();
            assert_eq!(main_wt.changed_files, 0);
            assert!(
                r.worktree_read(&common, &main_top)
                    .unwrap()
                    .changes
                    .files
                    .is_empty()
            );
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert!(open.read.as_ref().unwrap().changes.files.is_empty());
            })
            .unwrap();
        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn tree_job_failure_keeps_rows_ignores_store_notify_and_retries_on_wake(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

        let (repos, _) = new_test_repos("p-tree-fail", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let fail_flag = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ff = Arc::clone(&fail_flag);
        let cc = Arc::clone(&calls);

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.tree_hook = Some(Arc::new(move |_| {
                cc.fetch_add(1, Ordering::SeqCst);
                ff.load(Ordering::Acquire)
                    .then(|| "Could not read tree".to_owned())
            }));
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.error.is_some())
        });

        let token_after_fail = window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.error.as_deref(), Some("Could not read tree"));
                assert!(!open.read.as_ref().unwrap().rows.is_empty());
                assert!(open.pending_intent.is_some());
                code.next_job_token
            })
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // A further store notify must NOT retry the failed tree job (proven on
        // the UI thread by `next_job_token` staying unchanged).
        repos.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        window
            .read_with(&visual, |code, _| {
                assert_eq!(code.next_job_token, token_after_fail);
                assert!(code.open.as_ref().unwrap().tree_job.is_none());
            })
            .unwrap();

        // Wake clears the failure gate, retries even while fresh, and chooses the first file.
        fail_flag.store(false, Ordering::Release);
        window
            .update(&mut visual, |code, _, cx| code.wake(cx))
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.error, None);
                assert!(open.file.is_some());
                assert!(open.pending_intent.is_none());
            })
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Returning to Code (`set_shown(true)`) also clears a failed tree gate
        // and retries even while the worktree read is still fresh.
        fail_flag.store(true, Ordering::Release);
        fs::write(wt_a.join("src/retry_on_show.rs"), "pub fn s() {}\n").unwrap();
        repos.update(cx, |r, cx| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.error.is_some())
        });
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        window
            .update(&mut visual, |code, _, cx| code.set_shown(false, cx))
            .unwrap();
        fail_flag.store(false, Ordering::Release);
        window
            .update(&mut visual, |code, _, cx| code.set_shown(true, cx))
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.error.is_none())
        });
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn equal_changes_and_hidden_pane_start_no_tree_job_and_stale_hidden_tree_is_dropped(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, wt_b) = init_repo_with_worktrees(dir.path());

        let (repos, _) = new_test_repos("p-equal-hidden", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let tree_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tc = Arc::clone(&tree_calls);

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.tree_hook = Some(Arc::new(move |_| {
                tc.fetch_add(1, Ordering::SeqCst);
                None
            }));
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        let token_after_first = window
            .read_with(&visual, |code, _| code.next_job_token)
            .unwrap();
        assert_eq!(tree_calls.load(Ordering::SeqCst), 1);

        // Equal changes from a scan start NO tree job (checked on UI thread).
        repos.update(cx, |r, cx| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning);
        cx.run_until_parked();
        window
            .read_with(&visual, |code, _| {
                assert_eq!(
                    code.next_job_token, token_after_first,
                    "equal changes from scan must not start a tree job"
                );
                assert!(code.open.as_ref().unwrap().tree_job.is_none());
            })
            .unwrap();

        // Hidden pane starts NO tree job when new changes arrive.
        window
            .update(&mut visual, |code, _, cx| code.set_shown(false, cx))
            .unwrap();
        fs::write(wt_a.join("src/hidden_edit.rs"), "pub fn h() {}\n").unwrap();
        repos.update(cx, |r, cx| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| {
            r.worktree_read(&common, &wt_a).is_some_and(|rd| {
                rd.changes
                    .files
                    .iter()
                    .any(|f| f.path == "src/hidden_edit.rs")
            })
        });
        cx.run_until_parked();
        window
            .read_with(&visual, |code, _| {
                assert_eq!(
                    code.next_job_token, token_after_first,
                    "hidden pane must not start a tree job"
                );
                assert!(code.open.as_ref().unwrap().tree_job.is_none());
            })
            .unwrap();

        // First opening of wt_b with tree job held, pane hidden, new changes in
        // store with a new first file (000_first_new.rs), job released, pane shown:
        // stale tree is dropped with intent kept, then new tree chooses 000_first_new.rs.
        let gate = TestGate::new();
        let gate_armed = Arc::new(AtomicBool::new(true));
        let g = Arc::clone(&gate);
        let ga = Arc::clone(&gate_armed);
        window
            .update(&mut visual, |code, _, cx| {
                code.set_shown(true, cx);
                code.tree_hook = Some(Arc::new(move |_| {
                    if ga.swap(false, Ordering::AcqRel) {
                        g.pause();
                    }
                    None
                }));
                code.open_worktree(common.clone(), wt_b.clone(), cx);
            })
            .unwrap();
        gate.wait_entered(cx);
        window
            .update(&mut visual, |code, _, cx| code.set_shown(false, cx))
            .unwrap();
        // Replace wt_b's changes in the store with a single new first file.
        let repo_arc = repos.read_with(cx, |r, _| r.repos[&common].repo.clone().unwrap());
        fs::write(wt_b.join("000_first_new.rs"), "pub fn first() {}\n").unwrap();
        let new_read = Arc::new(WorktreeRead::from_changes(WorktreeChanges {
            base: None,
            no_common_ancestor: false,
            files: vec![ChangedFile {
                path: "000_first_new.rs".into(),
                from: None,
                status: ChangeStatus::Untracked,
                added: Some(1),
                removed: Some(0),
                binary: false,
            }],
            total_added: 1,
            total_removed: 0,
            last_work: now_unix_secs(),
        }));
        repos.update(cx, |r, cx| {
            let seq = r.next_read_seq();
            assert!(r.apply_worktree_changes(
                None,
                seq,
                &common,
                wt_b.clone(),
                repo_arc,
                new_read,
                Instant::now(),
            ));
            r.rebuild_entries();
            cx.notify();
        });
        gate.release();
        wait_code(cx, &window, |c| {
            c.open.as_ref().is_some_and(Opened::is_idle)
        });
        // Stale tree was dropped and intent kept while hidden.
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert!(open.tree.is_none());
                assert!(open.pending_intent.is_some());
            })
            .unwrap();
        // Showing pane starts the tree job for the new changes and chooses 000_first_new.rs.
        window
            .update(&mut visual, |code, _, cx| code.set_shown(true, cx))
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        window
            .read_with(&visual, |code, _| {
                assert_eq!(
                    code.open.as_ref().unwrap().file.as_deref(),
                    Some("000_first_new.rs")
                );
            })
            .unwrap();
        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn tree_a_stays_when_job_b_is_superseded_by_return_to_a(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

        let (repos, _) = new_test_repos("p-tree-a-stays", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let read_a = repos.read_with(cx, |r, _| r.worktree_read(&common, &wt_a).unwrap());
        let repo_arc = repos.read_with(cx, |r, _| r.repos[&common].repo.clone().unwrap());

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });

        let gate = TestGate::new();
        let g = Arc::clone(&gate);
        window
            .update(&mut visual, |code, _, _| {
                code.tree_hook = Some(Arc::new(move |_| {
                    g.pause();
                    None
                }));
            })
            .unwrap();

        // Deliver changes B (starts tree job B, held on gate).
        fs::write(wt_a.join("src/temp_b.rs"), "pub fn b() {}\n").unwrap();
        let mut ch_b = read_a.changes.clone();
        ch_b.files.push(ChangedFile {
            path: "src/temp_b.rs".into(),
            from: None,
            status: ChangeStatus::Untracked,
            added: Some(1),
            removed: Some(0),
            binary: false,
        });
        let read_b = Arc::new(WorktreeRead::from_changes(ch_b));
        repos.update(cx, |r, cx| {
            let seq = r.next_read_seq();
            assert!(r.apply_worktree_changes(
                None,
                seq,
                &common,
                wt_a.clone(),
                Arc::clone(&repo_arc),
                Arc::clone(&read_b),
                Instant::now(),
            ));
            r.rebuild_entries();
            cx.notify();
        });
        gate.wait_entered(cx);

        // Store reverts to changes equal to A: cancels job B, leaves standing tree A.
        let read_a2 = Arc::new(WorktreeRead::from_changes(read_a.changes.clone()));
        repos.update(cx, |r, cx| {
            let seq = r.next_read_seq();
            assert!(r.apply_worktree_changes(
                None,
                seq,
                &common,
                wt_a.clone(),
                Arc::clone(&repo_arc),
                read_a2,
                Instant::now(),
            ));
            r.rebuild_entries();
            cx.notify();
        });
        cx.run_until_parked();
        window
            .read_with(&visual, |code, _| {
                assert!(code.open.as_ref().unwrap().tree_job.is_none());
            })
            .unwrap();

        // Release job B: its cancelled/stale answer is dropped, standing tree A stays.
        gate.release();
        cx.run_until_parked();
        window
            .read_with(&visual, |code, _| {
                let standing = code.open.as_ref().unwrap().tree.as_ref().unwrap();
                assert!(standing.tree.find_file("src/temp_b.rs").is_none());
            })
            .unwrap();

        // Part 2: job for B FAILS while tree A stands, then store returns to A:
        // the standing-tree shortcut must clear B's `error` and `failed_tree_of`.
        window
            .update(&mut visual, |code, _, _| {
                code.tree_hook = Some(Arc::new(|_| Some("Could not read tree B".to_owned())));
            })
            .unwrap();
        repos.update(cx, |r, cx| {
            let seq = r.next_read_seq();
            assert!(r.apply_worktree_changes(
                None,
                seq,
                &common,
                wt_a.clone(),
                Arc::clone(&repo_arc),
                read_b,
                Instant::now(),
            ));
            r.rebuild_entries();
            cx.notify();
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.error.is_some())
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.error.as_deref(), Some("Could not read tree B"));
                assert!(open.failed_tree_of.is_some());
                assert!(open.tree.is_some());
            })
            .unwrap();

        let read_a3 = Arc::new(WorktreeRead::from_changes(read_a.changes.clone()));
        repos.update(cx, |r, cx| {
            let seq = r.next_read_seq();
            assert!(r.apply_worktree_changes(
                None,
                seq,
                &common,
                wt_a.clone(),
                repo_arc,
                read_a3,
                Instant::now(),
            ));
            r.rebuild_entries();
            cx.notify();
        });
        cx.run_until_parked();
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(
                    open.error, None,
                    "returning to standing tree A must clear failed job B's error"
                );
                assert!(open.failed_tree_of.is_none());
                assert!(open.tree_job.is_none());
                assert!(
                    open.tree
                        .as_ref()
                        .unwrap()
                        .tree
                        .find_file("src/temp_b.rs")
                        .is_none()
                );
            })
            .unwrap();
        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn known_only_gone_folder_and_unreadable_repo_report_error_without_looping_until_wake(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common_a, main_a, wt_a, _) = init_repo_with_worktrees(dir.path());
        let missing_wt = dir.path().join("no-such-worktree-folder");
        let broken_dir = dir.path().join("broken-repo");
        init_repo(&broken_dir, "broken");
        let broken_place = place::find(&broken_dir).unwrap();
        fs::write(broken_place.common.join("config"), "[broken\n").unwrap();

        let now = now_unix_secs();
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-known-errors".to_owned(),
            vec![
                KnownRepository {
                    common: common_a.clone(),
                    name: "sample-repo".into(),
                    default_branch: Some("main".into()),
                    last_work: now,
                    subject: "init".into(),
                    worktrees: vec![
                        KnownWorktree {
                            top: missing_wt.clone(),
                            name: "gone-wt".into(),
                            branch: Some("gone-wt".into()),
                            head: None,
                            committer_time: now,
                            subject: "gone".into(),
                            is_main: false,
                            is_default: false,
                            last_work: now,
                            changed_files: 0,
                            total_added: 0,
                            total_removed: 0,
                            counts_known: false,
                        },
                        KnownWorktree {
                            top: main_a.clone(),
                            name: "main".into(),
                            branch: Some("main".into()),
                            head: None,
                            committer_time: now,
                            subject: "main".into(),
                            is_main: true,
                            is_default: true,
                            last_work: now,
                            changed_files: 0,
                            total_added: 0,
                            total_removed: 0,
                            counts_known: false,
                        },
                        KnownWorktree {
                            top: wt_a,
                            name: "feat/alpha".into(),
                            branch: Some("feat/alpha".into()),
                            head: None,
                            committer_time: now,
                            subject: "alpha".into(),
                            is_main: false,
                            is_default: false,
                            last_work: now,
                            changed_files: 0,
                            total_added: 0,
                            total_removed: 0,
                            counts_known: false,
                        },
                    ],
                },
                KnownRepository {
                    common: broken_place.common.clone(),
                    name: "broken-repo".into(),
                    default_branch: Some("main".into()),
                    last_work: now,
                    subject: "broken".into(),
                    worktrees: vec![KnownWorktree {
                        top: broken_place.top.clone(),
                        name: "main".into(),
                        branch: Some("main".into()),
                        head: None,
                        committer_time: now,
                        subject: "broken".into(),
                        is_main: true,
                        is_default: true,
                        last_work: now,
                        changed_files: 0,
                        total_added: 0,
                        total_removed: 0,
                        counts_known: false,
                    }],
                },
            ],
        );
        let (repos, _) = new_test_repos("p-known-errors", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.open_worktree(common_a.clone(), missing_wt.clone(), cx);
            code
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.store_error.is_some())
        });
        let token_after_gone = window
            .read_with(&visual, |code, _| {
                assert_eq!(
                    code.open.as_ref().unwrap().store_error.as_deref(),
                    Some("This worktree is no longer there")
                );
                code.next_job_token
            })
            .unwrap();
        // Gone folder marks ONLY that worktree, NOT the whole repository.
        repos.read_with(cx, |r, _| {
            assert_eq!(r.repos[&common_a].repo_error, None);
            assert_eq!(r.worktree_error(&common_a, &main_a), None);
        });
        repos.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(
            window.read_with(&visual, |c, _| c.next_job_token).unwrap(),
            token_after_gone,
            "must not loop reading gone folder on store notify"
        );

        // Unreadable repository: records numbered RepositoryError, shows it,
        // does not retry until wake.
        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(broken_place.common.clone(), broken_place.top.clone(), cx);
            })
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.store_error.is_some())
        });
        let token_after_broken = window
            .read_with(&visual, |code, _| {
                assert!(code.open.as_ref().unwrap().store_error.is_some());
                code.next_job_token
            })
            .unwrap();
        repos.read_with(cx, |r, _| {
            assert!(r.repos[&broken_place.common].repo_error.is_some());
        });
        repos.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(
            window.read_with(&visual, |c, _| c.next_job_token).unwrap(),
            token_after_broken,
            "must not retry unreadable repository on store notify"
        );
        // Wake tries again.
        window
            .update(&mut visual, |code, _, cx| code.wake(cx))
            .unwrap();
        wait_code(cx, &window, |c| {
            c.open.as_ref().is_some_and(Opened::is_idle)
        });
        assert!(
            window.read_with(&visual, |c, _| c.next_job_token).unwrap() > token_after_broken,
            "wake must retry unreadable repository"
        );
        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn open_read_held_while_worktree_leaves_store_stops_without_retrying(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

        let (repos, _) = new_test_repos("p-wt-leaves", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let gate = TestGate::new();
        let read_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let g = Arc::clone(&gate);
        let rc = Arc::clone(&read_calls);

        repos.update(cx, |r, _| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
        });
        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.read_gate = Some(Arc::new(move |_| {
                rc.fetch_add(1, Ordering::SeqCst);
                g.pause();
            }));
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        gate.wait_entered(cx);
        let token_during_read = window
            .read_with(&visual, |code, _| code.next_job_token)
            .unwrap();

        // Remove wt_a from the store while the open read is held.
        repos.update(cx, |r, cx| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.known.worktrees.retain(|wt| wt.top != wt_a);
                state.changes.remove(&wt_a);
            }
            r.index_stale = true;
            r.rebuild_entries();
            cx.notify();
        });
        gate.release();
        wait_code(cx, &window, |c| {
            c.open.as_ref().is_some_and(Opened::is_idle)
        });
        super::super::test_core::draw_window(&mut visual);
        super::super::test_core::draw_window(&mut visual);

        assert_eq!(
            read_calls.load(Ordering::SeqCst),
            1,
            "refused read for removed worktree must not retry"
        );
        window
            .read_with(&visual, |code, _| {
                assert_eq!(code.next_job_token, token_during_read);
                assert!(code.open.as_ref().unwrap().worktree_gone);
                assert!(
                    code.text_selection
                        .borrow()
                        .texts()
                        .iter()
                        .any(|t| t == "This worktree is no longer there")
                );
            })
            .unwrap();
        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn closed_folders_stay_closed_across_rereads_and_in_flight_jobs_and_all_files_scrolls_file(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());
        // Add 40 files inside `src/` that sort before `only_a.rs` so
        // `src/only_a.rs` is far down in All files and requires scrolling into sight.
        for i in 0..40 {
            fs::write(wt_a.join(format!("src/a_{i:02}.rs")), "pub fn f() {}\n").unwrap();
        }
        fs::create_dir_all(wt_a.join("docs")).unwrap();
        fs::write(wt_a.join("docs/guide.md"), "# Guide\n").unwrap();
        fixtures::git(&wt_a, &["add", "-A"]);
        fixtures::git(&wt_a, &["commit", "-qm", "many files"]);
        fs::write(
            wt_a.join("src/only_a.rs"),
            "pub fn only_a() { let x = 9; }\n",
        )
        .unwrap();

        let (repos, _) = new_test_repos("p-closed-dirs", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        visual.simulate_resize(gpui::size(px(1000.0), px(320.0)));
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        super::super::test_core::draw_window(&mut visual);
        super::super::test_core::draw_window(&mut visual);

        // Select src/only_a.rs, switch to All files: src is revealed (and in
        // open_dirs) and scrolled so the chosen row is in sight.
        window
            .update(&mut visual, |code, _, cx| {
                code.select_file("src/only_a.rs".into(), cx);
                code.set_files_mode(FilesMode::AllFiles, cx);
            })
            .unwrap();
        super::super::test_core::draw_window(&mut visual);
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert!(open.open_dirs.contains("src"));
                let tree = &open.tree.as_ref().unwrap().tree;
                let row_idx = tree
                    .visible_index_of(tree.find_file("src/only_a.rs").unwrap())
                    .unwrap();
                assert!(row_idx >= 40, "expected deep row index, got {row_idx}");
                let scroll_y = f32::from(open.files_scroll.offset().y);
                let viewport_h = open.files_height.get();
                assert!(viewport_h > 0.0);
                assert!(
                    scroll_y < 0.0,
                    "switching to All files must scroll deep chosen file into view, got y={scroll_y}"
                );
                let top = -scroll_y;
                let row_top = row_idx as f32 * files::FILE_ROW_HEIGHT;
                let row_bottom = row_top + files::FILE_ROW_HEIGHT;
                assert!(
                    row_top >= top && row_bottom <= top + viewport_h,
                    "chosen row {row_idx} ({row_top}..{row_bottom}) must be within viewport ({top}..{})",
                    top + viewport_h
                );
            })
            .unwrap();

        // Close `src` (which holds the chosen file), trigger a reread -> `src`
        // MUST stay closed after the reread.
        window
            .update(&mut visual, |code, _, cx| {
                let src_idx = {
                    let tree = &code.open.as_ref().unwrap().tree.as_ref().unwrap().tree;
                    tree.visible_index_of(tree.find_dir("src").unwrap())
                        .unwrap()
                };
                code.toggle_dir(src_idx, "src".into(), cx);
            })
            .unwrap();
        fs::write(wt_a.join("docs/added1.md"), "one\n").unwrap();
        repos.update(cx, |r, cx| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_code(cx, &window, |c| {
            c.open.as_ref().is_some_and(|o| {
                o.is_idle()
                    && o.tree
                        .as_ref()
                        .is_some_and(|t| t.tree.find_file("docs/added1.md").is_some())
            })
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert!(!open.open_dirs.contains("src"));
                let tree = &open.tree.as_ref().unwrap().tree;
                assert!(
                    tree.visible_index_of(tree.find_file("src/only_a.rs").unwrap())
                        .is_none(),
                    "reread must not reopen a folder the user closed"
                );
            })
            .unwrap();

        // Open `docs`, start a reread held at gate, close `docs` WHILE the tree
        // job runs, release gate -> `docs` MUST stay closed after the job finishes.
        let gate = TestGate::new();
        let g = Arc::clone(&gate);
        window
            .update(&mut visual, |code, _, cx| {
                let docs_idx = {
                    let tree = &code.open.as_ref().unwrap().tree.as_ref().unwrap().tree;
                    tree.visible_index_of(tree.find_dir("docs").unwrap())
                        .unwrap()
                };
                code.toggle_dir(docs_idx, "docs".into(), cx);
                code.tree_hook = Some(Arc::new(move |_| {
                    g.pause();
                    None
                }));
            })
            .unwrap();

        fs::write(wt_a.join("docs/added2.md"), "two\n").unwrap();
        repos.update(cx, |r, cx| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        gate.wait_entered(cx);
        window
            .update(&mut visual, |code, _, cx| {
                let docs_idx = {
                    let tree = &code.open.as_ref().unwrap().tree.as_ref().unwrap().tree;
                    tree.visible_index_of(tree.find_dir("docs").unwrap())
                        .unwrap()
                };
                code.toggle_dir(docs_idx, "docs".into(), cx);
            })
            .unwrap();
        gate.release();
        wait_code(cx, &window, |c| {
            c.open.as_ref().is_some_and(|o| {
                o.is_idle()
                    && o.tree
                        .as_ref()
                        .is_some_and(|t| t.tree.find_file("docs/added2.md").is_some())
            })
        });
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert!(!open.open_dirs.contains("docs"));
                let tree = &open.tree.as_ref().unwrap().tree;
                assert!(
                    tree.visible_index_of(tree.find_file("docs/added2.md").unwrap())
                        .is_none(),
                    "folder closed while tree job ran must stay closed"
                );
            })
            .unwrap();
        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn different_repo_at_removed_worktree_path_reports_gone_once_without_looping(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

        let (repos, _) = new_test_repos("p-replaced-repo", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        // Replace wt_a on disk with an unrelated freshly initialized repository
        // while the store still remembers the old worktree at that path.
        fs::remove_dir_all(&wt_a).unwrap();
        init_repo(&wt_a, "unrelated repo");
        repos.update(cx, |r, _| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
            }
        });

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.store_error.is_some())
        });
        let tokens_after = window
            .read_with(&visual, |code, _| {
                assert_eq!(
                    code.open.as_ref().unwrap().store_error.as_deref(),
                    Some("This worktree is no longer there")
                );
                code.next_job_token
            })
            .unwrap();
        assert_eq!(
            tokens_after, 1,
            "replaced worktree path must be read once and stop"
        );
        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn scan_removing_open_worktree_drops_tree_and_shows_gone_while_keeping_memory(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

        let (repos, _) = new_test_repos("p-scan-removes-open", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.open_worktree(common.clone(), wt_a.clone(), cx);
            code
        });
        wait_code(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        window
            .update(&mut visual, |code, _, cx| {
                code.select_file("src/only_a.rs".into(), cx);
                code.set_files_mode(FilesMode::AllFiles, cx);
            })
            .unwrap();

        // Remove wt_a via git and trigger a scan while All files stands.
        fixtures::git(
            &main_top,
            &["worktree", "remove", "--force", wt_a.to_str().unwrap()],
        );
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| {
            !r.scanning && !r.has_worktree(&common, &wt_a)
        });
        cx.run_until_parked();
        super::super::test_core::draw_window(&mut visual);
        super::super::test_core::draw_window(&mut visual);

        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert!(open.worktree_gone);
                assert!(open.tree.is_none());
                assert!(open.tree_job.is_none());
                assert_eq!(open.file.as_deref(), Some("src/only_a.rs"));
                assert!(open.open_dirs.contains("src"));
                assert!(
                    code.text_selection
                        .borrow()
                        .texts()
                        .iter()
                        .any(|t| t == "This worktree is no longer there")
                );
            })
            .unwrap();
        super::super::test_core::close_window(&mut visual, window);
    }

    fn wait_code_fast(
        cx: &mut gpui::TestAppContext,
        code: &Entity<Code>,
        mut cond: impl FnMut(&Code) -> bool,
    ) {
        let start = Instant::now();
        loop {
            cx.run_until_parked();
            if code.read_with(cx, |code, _| cond(code)) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "timed out waiting for Code condition in timing benchmark"
            );
            std::thread::sleep(Duration::from_micros(500));
        }
    }

    fn build_synthetic_worktree_read(count: usize) -> Arc<WorktreeRead> {
        let mut files = Vec::with_capacity(count);
        for i in 0..count {
            let pkg = i / 20;
            let file = i % 20;
            files.push(ChangedFile {
                path: format!("pkg-{pkg:02}/mod-00/file-{file:02}.rs"),
                from: i
                    .is_multiple_of(10)
                    .then(|| format!("pkg-{pkg:02}/mod-00/old-{file:02}.rs")),
                status: if i.is_multiple_of(10) {
                    ChangeStatus::Renamed
                } else {
                    ChangeStatus::Modified
                },
                added: Some(12),
                removed: Some(4),
                binary: false,
            });
        }
        Arc::new(WorktreeRead::from_changes(WorktreeChanges {
            base: None,
            no_common_ancestor: false,
            files,
            total_added: (count as u64) * 12,
            total_removed: (count as u64) * 4,
            last_work: now_unix_secs(),
        }))
    }

    #[gpui::test]
    #[ignore = "headless --release timing benchmark: click to finished column with 50k files and 1k changed"]
    fn perf_open_click_to_column_50k_files_1k_changed(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let repo_dir = dir.path().join("big-repo");
        fs::create_dir_all(&repo_dir).unwrap();
        fixtures::git(&repo_dir, &["init", "-q", "-b", "main"]);

        let base_body = "pub const X: u32 = 1;\n";
        for pkg in 0..50 {
            for m in 0..20 {
                let sub = repo_dir.join(format!("pkg-{pkg:02}/mod-{m:02}"));
                fs::create_dir_all(&sub).unwrap();
                for f in 0..50 {
                    fs::write(sub.join(format!("file-{f:02}.rs")), base_body).unwrap();
                }
            }
        }
        fixtures::git(&repo_dir, &["add", "-A"]);
        fixtures::git(&repo_dir, &["commit", "-qm", "50k files"]);

        // Modify 1,000 files (20 files in each of 50 packages).
        for pkg in 0..50 {
            for f in 0..20 {
                let p = repo_dir.join(format!("pkg-{pkg:02}/mod-00/file-{f:02}.rs"));
                fs::write(
                    p,
                    format!("pub const X: u32 = {pkg};\npub const F: u32 = {f};\n"),
                )
                .unwrap();
            }
        }

        let top = repo_dir.canonicalize().unwrap();
        let common = place::find(&top).unwrap().common;

        let (repos, _) = new_test_repos("p-perf-click-50k", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            r.pane_shown(1, vec![top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);
        repos.read_with(cx, |r, _| {
            assert_eq!(
                r.worktree_read(&common, &top).unwrap().changes.files.len(),
                1_000
            );
        });

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code
        });
        visual.simulate_resize(gpui::size(px(1200.0), px(800.0)));

        // Warm click: changes already fresh in store -> Tree job + UI reveal + draw.
        let mut warm_ms = Vec::with_capacity(7);
        for iter in 0..8 {
            window
                .update(&mut visual, |code, _, cx| {
                    code.back(cx);
                    code.worktree_memory.clear();
                })
                .unwrap();
            cx.run_until_parked();
            let start = Instant::now();
            window
                .update(&mut visual, |code, _, cx| {
                    code.open_worktree(common.clone(), top.clone(), cx);
                })
                .unwrap();
            wait_code_fast(cx, &window, |c| {
                c.open
                    .as_ref()
                    .is_some_and(|o| o.is_idle() && o.tree.is_some())
            });
            super::super::test_core::draw_window(&mut visual);
            let elapsed = start.elapsed().as_secs_f64() * 1e3;
            window
                .read_with(&visual, |code, _| {
                    let open = code.open.as_ref().unwrap();
                    assert_eq!(open.read.as_ref().unwrap().rows.len(), 1_000);
                    assert_eq!(open.tree.as_ref().unwrap().tree.total_files(), 50_000);
                    assert!(open.file.is_some());
                })
                .unwrap();
            if iter > 0 {
                warm_ms.push(elapsed);
            }
        }
        warm_ms.sort_by(f64::total_cmp);
        println!(
            "perf_open_click_warm files=50000 changed=1000 runs={} min_ms={:.2} median_ms={:.2} p95_ms={:.2} max_ms={:.2}",
            warm_ms.len(),
            warm_ms[0],
            warm_ms[warm_ms.len() / 2],
            warm_ms[warm_ms.len() * 95 / 100],
            *warm_ms.last().unwrap(),
        );

        // Cold click: store read stale -> Read job + Tree job + UI reveal + draw.
        let mut cold_ms = Vec::with_capacity(5);
        for iter in 0..6 {
            window
                .update(&mut visual, |code, _, cx| {
                    code.back(cx);
                    code.worktree_memory.clear();
                })
                .unwrap();
            repos.update(cx, |r, _| {
                if let Some(state) = r.repos.get_mut(&common) {
                    state.worktree_read_at.clear();
                    state.changes.remove(&top);
                }
            });
            cx.run_until_parked();
            let start = Instant::now();
            window
                .update(&mut visual, |code, _, cx| {
                    code.open_worktree(common.clone(), top.clone(), cx);
                })
                .unwrap();
            wait_code_fast(cx, &window, |c| {
                c.open
                    .as_ref()
                    .is_some_and(|o| o.is_idle() && o.tree.is_some())
            });
            super::super::test_core::draw_window(&mut visual);
            let elapsed = start.elapsed().as_secs_f64() * 1e3;
            window
                .read_with(&visual, |code, _| {
                    let open = code.open.as_ref().unwrap();
                    assert_eq!(open.read.as_ref().unwrap().rows.len(), 1_000);
                    assert_eq!(open.tree.as_ref().unwrap().tree.total_files(), 50_000);
                })
                .unwrap();
            if iter > 0 {
                cold_ms.push(elapsed);
            }
        }
        cold_ms.sort_by(f64::total_cmp);
        println!(
            "perf_open_click_cold files=50000 changed=1000 runs={} min_ms={:.2} median_ms={:.2} p95_ms={:.2} max_ms={:.2}",
            cold_ms.len(),
            cold_ms[0],
            cold_ms[cold_ms.len() / 2],
            cold_ms[cold_ms.len() * 95 / 100],
            *cold_ms.last().unwrap(),
        );

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    #[ignore = "headless --release timing benchmark: open_worktree on UI thread with 1k changed files in store"]
    fn perf_open_worktree_ui_thread_1k_changed(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let common = PathBuf::from("/bench/open-ui/.git");
        let top_a = PathBuf::from("/bench/open-ui/wt-a");
        let top_b = PathBuf::from("/bench/open-ui/wt-b");
        let now = now_unix_secs();
        let read_1k = build_synthetic_worktree_read(1_000);

        let mut initial = BTreeMap::new();
        initial.insert(
            "p-perf-open-ui".to_owned(),
            vec![KnownRepository {
                common: common.clone(),
                name: "open-ui-bench".into(),
                default_branch: Some("main".into()),
                last_work: now,
                subject: "bench".into(),
                worktrees: vec![
                    KnownWorktree {
                        top: top_a.clone(),
                        name: "main".into(),
                        branch: Some("main".into()),
                        head: Some("1".repeat(40)),
                        committer_time: now,
                        subject: "bench".into(),
                        is_main: true,
                        is_default: true,
                        last_work: now,
                        changed_files: 1_000,
                        total_added: 12_000,
                        total_removed: 4_000,
                        counts_known: true,
                    },
                    KnownWorktree {
                        top: top_b.clone(),
                        name: "feat/b".into(),
                        branch: Some("feat/b".into()),
                        head: Some("2".repeat(40)),
                        committer_time: now - 10,
                        subject: "bench-b".into(),
                        is_main: false,
                        is_default: false,
                        last_work: now - 10,
                        changed_files: 1_000,
                        total_added: 12_000,
                        total_removed: 4_000,
                        counts_known: true,
                    },
                ],
            }],
        );
        let (repos, _) = new_test_repos("p-perf-open-ui", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, _| {
            let state = r.repos.get_mut(&common).unwrap();
            let now_inst = Instant::now();
            state.changes.insert(top_a.clone(), Arc::clone(&read_1k));
            state.changes.insert(top_b.clone(), Arc::clone(&read_1k));
            state.worktree_read_at.insert(top_a.clone(), now_inst);
            state.worktree_read_at.insert(top_b.clone(), now_inst);
        });

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.tree_hook = Some(Arc::new(|_| Some("bench-noop".to_owned())));
            code
        });

        // Case 1: opening from the list (no carry).
        let mut from_list_us = Vec::with_capacity(100);
        for iter in 0..110 {
            window
                .update(&mut visual, |code, _, cx| {
                    code.back(cx);
                    code.worktree_memory.clear();
                })
                .unwrap();
            cx.run_until_parked();
            let elapsed_us = window
                .update(&mut visual, |code, _, cx| {
                    let start = Instant::now();
                    code.open_worktree(common.clone(), top_a.clone(), cx);
                    std::hint::black_box(code.open.as_ref().map(|o| o.file.as_deref()));
                    start.elapsed().as_secs_f64() * 1e6
                })
                .unwrap();
            wait_code_fast(cx, &window, |c| {
                c.open.as_ref().is_some_and(Opened::is_idle)
            });
            if iter >= 10 {
                from_list_us.push(elapsed_us);
            }
        }
        from_list_us.sort_by(f64::total_cmp);
        println!(
            "perf_open_worktree_ui_from_list changed=1000 runs={} min_us={:.1} median_us={:.1} p95_us={:.1} max_us={:.1} median_ms={:.3} p95_ms={:.3}",
            from_list_us.len(),
            from_list_us[0],
            from_list_us[from_list_us.len() / 2],
            from_list_us[from_list_us.len() * 95 / 100],
            *from_list_us.last().unwrap(),
            from_list_us[from_list_us.len() / 2] / 1e3,
            from_list_us[from_list_us.len() * 95 / 100] / 1e3,
        );

        // Case 2: switching worktrees with a carried path missing from the target
        // (worst-case scan of all 1,000 changed files on UI thread).
        let mut switch_us = Vec::with_capacity(100);
        for iter in 0..110 {
            window
                .update(&mut visual, |code, _, cx| {
                    code.worktree_memory.clear();
                    code.open_worktree(common.clone(), top_a.clone(), cx);
                    if let Some(open) = code.open.as_mut() {
                        open.file = Some("zzz/not-in-changed.rs".into());
                        open.user_picked_file = true;
                    }
                })
                .unwrap();
            wait_code_fast(cx, &window, |c| {
                c.open.as_ref().is_some_and(Opened::is_idle)
            });
            let elapsed_us = window
                .update(&mut visual, |code, _, cx| {
                    let start = Instant::now();
                    code.open_worktree(common.clone(), top_b.clone(), cx);
                    std::hint::black_box(code.open.as_ref().map(|o| o.file.as_deref()));
                    start.elapsed().as_secs_f64() * 1e6
                })
                .unwrap();
            wait_code_fast(cx, &window, |c| {
                c.open.as_ref().is_some_and(Opened::is_idle)
            });
            if iter >= 10 {
                switch_us.push(elapsed_us);
            }
        }
        switch_us.sort_by(f64::total_cmp);
        println!(
            "perf_open_worktree_ui_switch_carry changed=1000 runs={} min_us={:.1} median_us={:.1} p95_us={:.1} max_us={:.1} median_ms={:.3} p95_ms={:.3}",
            switch_us.len(),
            switch_us[0],
            switch_us[switch_us.len() / 2],
            switch_us[switch_us.len() * 95 / 100],
            *switch_us.last().unwrap(),
            switch_us[switch_us.len() / 2] / 1e3,
            switch_us[switch_us.len() * 95 / 100] / 1e3,
        );

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    #[ignore = "headless --release timing benchmark: one scroll frame of Changed and All files"]
    fn perf_scroll_frame_changed_and_all_files(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let common = PathBuf::from("/bench/scroll/.git");
        let top = PathBuf::from("/bench/scroll/main");
        let now = now_unix_secs();
        let read_1k = build_synthetic_worktree_read(1_000);

        let mut paths = Vec::with_capacity(50_000);
        for pkg in 0..50 {
            for m in 0..20 {
                for f in 0..50 {
                    paths.push(format!("pkg-{pkg:02}/mod-{m:02}/file-{f:02}.rs"));
                }
            }
        }
        let mut tree = FileTree::from_paths(paths);
        tree.apply_changes(&read_1k.changes.files);
        for pkg in 0..50 {
            tree.expand_dir(&format!("pkg-{pkg:02}"));
            for m in 0..3 {
                tree.expand_dir(&format!("pkg-{pkg:02}/mod-{m:02}"));
            }
        }
        let visible_tree_rows = tree.visible_len();
        assert!(visible_tree_rows > 8_000);

        let mut initial = BTreeMap::new();
        initial.insert(
            "p-perf-scroll".to_owned(),
            vec![KnownRepository {
                common: common.clone(),
                name: "scroll-bench".into(),
                default_branch: Some("main".into()),
                last_work: now,
                subject: "bench".into(),
                worktrees: vec![KnownWorktree {
                    top: top.clone(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    head: Some("1".repeat(40)),
                    committer_time: now,
                    subject: "bench".into(),
                    is_main: true,
                    is_default: true,
                    last_work: now,
                    changed_files: 1_000,
                    total_added: 12_000,
                    total_removed: 4_000,
                    counts_known: true,
                }],
            }],
        );
        let (repos, _) = new_test_repos("p-perf-scroll", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, _| {
            let state = r.repos.get_mut(&common).unwrap();
            state.changes.insert(top.clone(), Arc::clone(&read_1k));
            state.worktree_read_at.insert(top.clone(), Instant::now());
        });

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            let order = code.repos.read(cx).compute_worktree_order(&common);
            code.open = Some(Opened {
                common: common.clone(),
                top: top.clone(),
                mode: FilesMode::Changed,
                file: Some("pkg-00/mod-00/file-00.rs".into()),
                first_line: 0,
                file_gone: false,
                worktree_gone: false,
                pending_intent: None,
                user_picked_mode: false,
                user_picked_file: false,
                user_touched: false,
                read: Some(Arc::clone(&read_1k)),
                store_error: None,
                tree: Some(TreeStanding {
                    of: Arc::clone(&read_1k),
                    tree,
                }),
                failed_tree_of: None,
                error: None,
                open_dirs: BTreeSet::new(),
                dirs_rev: 0,
                read_job: None,
                tree_job: None,
                files_scroll: ScrollHandle::new(),
                files_height: Rc::new(Cell::new(0.0)),
                scroll_file_row: Rc::new(Cell::new(None)),
                worktrees_scroll: ScrollHandle::new(),
                scroll_open_worktree: Rc::new(Cell::new(false)),
                worktree_order: order,
            });
            code
        });
        visual.simulate_resize(gpui::size(px(1200.0), px(800.0)));
        super::super::test_core::draw_window(&mut visual);
        super::super::test_core::draw_window(&mut visual);

        // Changed list scrolling frames (1,000 rows).
        let changed_max_y = (1_000.0 * files::FILE_ROW_HEIGHT - 700.0).max(1.0);
        let mut changed_us = Vec::with_capacity(100);
        for i in 0..110usize {
            let y = ((i * 192) as f32) % changed_max_y;
            let start = Instant::now();
            window
                .update(&mut visual, |code, _, cx| {
                    code.open
                        .as_ref()
                        .unwrap()
                        .files_scroll
                        .set_offset(point(px(0.0), px(-y)));
                    cx.notify();
                })
                .unwrap();
            super::super::test_core::draw_window(&mut visual);
            let elapsed = start.elapsed().as_secs_f64() * 1e6;
            if i >= 10 {
                changed_us.push(elapsed);
            }
        }
        changed_us.sort_by(f64::total_cmp);
        println!(
            "perf_scroll_frame_changed rows=1000 runs={} min_us={:.1} median_us={:.1} p95_us={:.1} max_us={:.1} median_ms={:.3} p95_ms={:.3}",
            changed_us.len(),
            changed_us[0],
            changed_us[changed_us.len() / 2],
            changed_us[changed_us.len() * 95 / 100],
            *changed_us.last().unwrap(),
            changed_us[changed_us.len() / 2] / 1e3,
            changed_us[changed_us.len() * 95 / 100] / 1e3,
        );

        // All files list scrolling frames (50,000 total files, >8,000 visible rows).
        window
            .update(&mut visual, |code, _, cx| {
                let open = code.open.as_mut().unwrap();
                open.mode = FilesMode::AllFiles;
                open.files_scroll.set_offset(point(px(0.0), px(0.0)));
                cx.notify();
            })
            .unwrap();
        super::super::test_core::draw_window(&mut visual);

        let tree_max_y = (visible_tree_rows as f32 * files::FILE_ROW_HEIGHT - 700.0).max(1.0);
        let mut all_us = Vec::with_capacity(100);
        for i in 0..110usize {
            let y = ((i * 512) as f32) % tree_max_y;
            let start = Instant::now();
            window
                .update(&mut visual, |code, _, cx| {
                    code.open
                        .as_ref()
                        .unwrap()
                        .files_scroll
                        .set_offset(point(px(0.0), px(-y)));
                    cx.notify();
                })
                .unwrap();
            super::super::test_core::draw_window(&mut visual);
            let elapsed = start.elapsed().as_secs_f64() * 1e6;
            if i >= 10 {
                all_us.push(elapsed);
            }
        }
        all_us.sort_by(f64::total_cmp);
        println!(
            "perf_scroll_frame_all_files total_files=50000 visible_rows={visible_tree_rows} runs={} min_us={:.1} median_us={:.1} p95_us={:.1} max_us={:.1} median_ms={:.3} p95_ms={:.3}",
            all_us.len(),
            all_us[0],
            all_us[all_us.len() / 2],
            all_us[all_us.len() * 95 / 100],
            *all_us.last().unwrap(),
            all_us[all_us.len() / 2] / 1e3,
            all_us[all_us.len() * 95 / 100] / 1e3,
        );

        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    #[ignore = "headless --release timing benchmark: apply_tree_answer reveal in a 10,000-file folder on UI thread"]
    fn perf_apply_tree_answer_reveal_10k_folder(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let mut paths = Vec::with_capacity(11_000);
        for i in 0..10_000 {
            paths.push(format!("big/file_{i:04}.rs"));
        }
        for d in 0..20 {
            for f in 0..50 {
                paths.push(format!("other_{d:02}/f_{f:02}.rs"));
            }
        }
        let target_path = "big/file_9999.rs";

        // Part 1: FileTree::reveal alone on a freshly built collapsed tree
        // (worst-case last file inside a 10,000-file folder).
        let mut reveal_us = Vec::with_capacity(40);
        for iter in 0..45 {
            let mut tree = FileTree::from_paths(paths.clone());
            let start = Instant::now();
            let row = tree.reveal(target_path);
            let elapsed = start.elapsed().as_secs_f64() * 1e6;
            assert!(row.is_some_and(|idx| idx >= 10_000));
            std::hint::black_box(row);
            if iter >= 5 {
                reveal_us.push(elapsed);
            }
        }
        reveal_us.sort_by(f64::total_cmp);
        println!(
            "perf_tree_reveal_10k_folder files_in_folder=10000 runs={} min_us={:.1} median_us={:.1} p95_us={:.1} max_us={:.1} median_ms={:.3} p95_ms={:.3}",
            reveal_us.len(),
            reveal_us[0],
            reveal_us[reveal_us.len() / 2],
            reveal_us[reveal_us.len() * 95 / 100],
            *reveal_us.last().unwrap(),
            reveal_us[reveal_us.len() / 2] / 1e3,
            reveal_us[reveal_us.len() * 95 / 100] / 1e3,
        );

        // Part 2: full Code::apply_tree_answer on the UI thread (resolving
        // opening intent, revealing big/file_9999.rs, updating open_dirs,
        // scrolling into sight, saving memory, and notifying).
        let common = PathBuf::from("/bench/reveal-10k/.git");
        let top = PathBuf::from("/bench/reveal-10k/main");
        let now = now_unix_secs();
        let read_10k = Arc::new(WorktreeRead::from_changes(WorktreeChanges {
            base: None,
            no_common_ancestor: false,
            files: vec![ChangedFile {
                path: target_path.into(),
                from: None,
                status: ChangeStatus::Modified,
                added: Some(5),
                removed: Some(2),
                binary: false,
            }],
            total_added: 5,
            total_removed: 2,
            last_work: now,
        }));
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-perf-reveal-10k".to_owned(),
            vec![KnownRepository {
                common: common.clone(),
                name: "reveal-10k".into(),
                default_branch: Some("main".into()),
                last_work: now,
                subject: "bench".into(),
                worktrees: vec![KnownWorktree {
                    top: top.clone(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    head: Some("1".repeat(40)),
                    committer_time: now,
                    subject: "bench".into(),
                    is_main: true,
                    is_default: true,
                    last_work: now,
                    changed_files: 1,
                    total_added: 5,
                    total_removed: 2,
                    counts_known: true,
                }],
            }],
        );
        let (repos, _) = new_test_repos("p-perf-reveal-10k", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, _| {
            let state = r.repos.get_mut(&common).unwrap();
            state.changes.insert(top.clone(), Arc::clone(&read_10k));
            state.worktree_read_at.insert(top.clone(), Instant::now());
        });

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code
        });

        let mut apply_us = Vec::with_capacity(40);
        for iter in 0..45u64 {
            let mut tree = FileTree::from_paths(paths.clone());
            tree.apply_changes(&read_10k.changes.files);
            let token = iter + 1;
            let elapsed = window
                .update(&mut visual, |code, _, cx| {
                    let order = code.repos.read(cx).compute_worktree_order(&common);
                    code.open = Some(Opened {
                        common: common.clone(),
                        top: top.clone(),
                        mode: FilesMode::AllFiles,
                        file: None,
                        first_line: 0,
                        file_gone: false,
                        worktree_gone: false,
                        pending_intent: Some(OpenIntent::Keep {
                            mode: FilesMode::AllFiles,
                            file: Some(target_path.into()),
                            first_line: 0,
                        }),
                        user_picked_mode: false,
                        user_picked_file: false,
                        user_touched: false,
                        read: Some(Arc::clone(&read_10k)),
                        store_error: None,
                        tree: None,
                        failed_tree_of: None,
                        error: None,
                        open_dirs: BTreeSet::new(),
                        dirs_rev: 0,
                        read_job: None,
                        tree_job: Some(TreeJob {
                            token,
                            of: Arc::clone(&read_10k),
                            dirs_rev: 0,
                            snapshot_dirs: BTreeSet::new(),
                            _cancel: CancelOnDrop(Arc::new(AtomicBool::new(false))),
                        }),
                        files_scroll: ScrollHandle::new(),
                        files_height: Rc::new(Cell::new(700.0)),
                        scroll_file_row: Rc::new(Cell::new(None)),
                        worktrees_scroll: ScrollHandle::new(),
                        scroll_open_worktree: Rc::new(Cell::new(false)),
                        worktree_order: order,
                    });
                    let start = Instant::now();
                    code.apply_tree_answer(TreeAnswer::Ready { token, tree }, cx);
                    let us = start.elapsed().as_secs_f64() * 1e6;
                    let open = code.open.as_ref().unwrap();
                    assert_eq!(open.file.as_deref(), Some(target_path));
                    assert!(open.open_dirs.contains("big"));
                    assert!(f32::from(open.files_scroll.offset().y) < 0.0);
                    us
                })
                .unwrap();
            if iter >= 5 {
                apply_us.push(elapsed);
            }
        }
        apply_us.sort_by(f64::total_cmp);
        println!(
            "perf_apply_tree_answer_reveal_10k files_in_folder=10000 runs={} min_us={:.1} median_us={:.1} p95_us={:.1} max_us={:.1} median_ms={:.3} p95_ms={:.3}",
            apply_us.len(),
            apply_us[0],
            apply_us[apply_us.len() / 2],
            apply_us[apply_us.len() * 95 / 100],
            *apply_us.last().unwrap(),
            apply_us[apply_us.len() / 2] / 1e3,
            apply_us[apply_us.len() * 95 / 100] / 1e3,
        );

        super::super::test_core::close_window(&mut visual, window);
    }
}
