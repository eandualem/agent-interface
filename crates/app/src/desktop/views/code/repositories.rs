//! Shared per-profile repository discovery and scanning for the Code section.
//!
//! One [`Repositories`] GPUI entity per profile (held strongly in a global map
//! keyed by [`super::super::seen::origin_key`]) owns all repository state,
//! worker threads, last-known persistence (`code.json`), and prebuilt
//! [`super::super::listing::Entry`] rows. Panes observe it; a second pane joins
//! a scan that is already running, and the UI thread never runs Git, `stat`,
//! file reads, JSON decoding, or path canonicalization.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc as std_mpsc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use agent_interface_code::{
    Until,
    changes::{self, ChangesError, MergeBaseCache, WorktreeChanges},
    git::ReadError,
    known::{KnownRepository, KnownWorktree},
    place::{self, Place},
    repository::{self, RepoStamp, Repository, Worktree},
};
use futures::{StreamExt, channel::mpsc};
use gpui::{App, Context, Entity, Global, Task};

#[cfg(test)]
use super::workers::ReadGate;
use super::*;
use crate::desktop::agent_status::LocalAgent;

const KNOWN_FILE: &str = "code.json";

/// Maximum concurrent worker threads per scan.
const WORKERS: usize = 4;

/// How long a worktree's on-disk change read stays fresh before a reopen or
/// wake reads it again when the repository stamp has not changed.
pub(super) const WORKTREE_FRESH: Duration = Duration::from_secs(30);

/// Maximum rate at which streaming scan answers notify observing panes.
pub(super) const NOTIFY_EVERY: Duration = Duration::from_millis(50);

// ---------------------------------------------------------------- known store

pub(super) type KnownMap = BTreeMap<String, Vec<KnownRepository>>;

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
pub(super) enum KnownBackend {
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
pub(in crate::desktop::views) fn shared(origin: String, cx: &mut App) -> Entity<Repositories> {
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
pub(super) struct WorktreeTag {
    pub(super) top: PathBuf,
    pub(super) name: String,
    pub(super) total_added: u64,
    pub(super) total_removed: u64,
}

/// A local agent currently located inside a worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WorktreeAgent {
    name: String,
    working: bool,
    /// Whether a swarm brought it.
    swarm: bool,
}

/// Whether only a swarm's agents work in the worktree at `top`: it is gone
/// with the swarm, so nothing offers it until its repository is open.
fn is_swarms(agents: &HashMap<PathBuf, Vec<WorktreeAgent>>, top: &Path) -> bool {
    agents
        .get(top)
        .is_some_and(|agents| agents.iter().all(|agent| agent.swarm))
}

/// What the Code list shows while waiting for `code.json` or the first scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LoadingState {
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
pub(super) struct WorktreeRead {
    pub(super) changes: WorktreeChanges,
    pub(super) rows: Vec<ChangedRow>,
    pub(super) renamed: HashMap<String, String>,
}

impl WorktreeRead {
    pub(super) fn from_changes(changes: WorktreeChanges) -> Self {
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

    pub(super) fn same_changes(a: &Arc<Self>, b: &Arc<Self>) -> bool {
        Arc::ptr_eq(a, b) || a.changes == b.changes
    }

    /// Whether both name the same files, changed in the same way from the same
    /// commit. How many lines changed does not count.
    pub(super) fn same_files(a: &Arc<Self>, b: &Arc<Self>) -> bool {
        if Arc::ptr_eq(a, b) {
            return true;
        }
        let (a, b) = (&a.changes, &b.changes);
        let mut pairs = a.files.iter().zip(&b.files);
        a.base == b.base
            && a.files.len() == b.files.len()
            && pairs.all(|(a, b)| (&a.path, &a.from, a.status) == (&b.path, &b.from, b.status))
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
pub(super) struct RepoState {
    pub(super) known: KnownRepository,
    pub(super) repo: Option<Arc<Repository>>,
    stamp: Option<RepoStamp>,
    /// Last repository read/error sequence number applied for this repository.
    repo_applied_seq: u64,
    /// Top folder discovered via `place::find` when the repository could not be
    /// read yet (`known.worktrees` is empty), used only for agent mapping.
    discovered_top: Option<PathBuf>,
    pub(super) changes: HashMap<PathBuf, Arc<WorktreeRead>>,
    /// When the last good read of a worktree began, its repository included.
    pub(super) worktree_read_at: HashMap<PathBuf, Instant>,
    /// Last worktree read sequence number applied per worktree top. Kept apart
    /// from `worktree_read_at`, which `apply_repository` clears for freshness only.
    pub(super) worktree_applied_seq: HashMap<PathBuf, u64>,
    pub(super) repo_error: Option<String>,
    worktree_errors: BTreeMap<PathBuf, String>,
    /// The worktrees whose folder was not found, until a read of one succeeds. The
    /// repository can still list them: only a later read of it knows better.
    gone: BTreeSet<PathBuf>,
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
            gone: BTreeSet::new(),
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
        self.gone.retain(|top| active_tops.contains(top));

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
        self.gone.remove(&top);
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

pub(super) enum Answer {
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
    ready_repos: Vec<ReadyRepo>,
    worktree_jobs: VecDeque<WorktreeJob>,
}

struct ReadyRepo {
    repo: Arc<Repository>,
    stamp_changed: bool,
    /// When it was looked at. The changes of its worktrees are read against
    /// what it was then, however much later that is.
    seen_at: Instant,
}

struct WorktreeJob {
    repo: Arc<Repository>,
    worktree: Worktree,
    seen_at: Instant,
}

struct ScanShared {
    scan_id: u64,
    cancel: Arc<AtomicBool>,
    cached: HashMap<PathBuf, CachedRepo>,
    merge_base_cache: Arc<MergeBaseCache>,
    read_seq: Arc<AtomicU64>,
    sink: AnswerSink,
    #[cfg(test)]
    worktree_gate: Option<ReadGate>,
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
            let seen_at = Instant::now();
            let stamp = repository::stamp(&place);
            let unchanged = self.cached.get(&place.common).and_then(|cached| {
                (cached.stamp == stamp && cached.repo.worktree_dirs_match())
                    .then(|| Arc::clone(&cached.repo))
            });
            if let Some(repo) = unchanged {
                let mut q = self.queue.lock().unwrap_or_else(|p| p.into_inner());
                q.ready_repos.push(ReadyRepo {
                    repo,
                    stamp_changed: false,
                    seen_at,
                });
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
                        q.ready_repos.push(ReadyRepo {
                            repo,
                            stamp_changed: true,
                            seen_at,
                        });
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
                    let mut wt_jobs: Vec<WorktreeJob> = Vec::new();
                    for ready in std::mem::take(&mut q.ready_repos) {
                        let ReadyRepo {
                            repo,
                            stamp_changed,
                            seen_at,
                        } = ready;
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
                                wt_jobs.push(WorktreeJob {
                                    repo: Arc::clone(&repo),
                                    worktree: wt.clone(),
                                    seen_at,
                                });
                            }
                        }
                    }
                    wt_jobs.sort_by(|a, b| {
                        let (a, b) = (&a.worktree, &b.worktree);
                        b.committer_time
                            .cmp(&a.committer_time)
                            .then_with(|| a.top.cmp(&b.top))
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
            let WorktreeJob {
                repo,
                worktree: wt,
                seen_at,
            } = {
                let mut q = self.queue.lock().unwrap_or_else(|p| p.into_inner());
                match q.worktree_jobs.pop_front() {
                    Some(job) => job,
                    None => break,
                }
            };
            let read_seq = self.read_seq.fetch_add(1, Ordering::SeqCst);
            #[cfg(test)]
            if let Some(gate) = &self.worktree_gate {
                gate(&wt.top);
            }
            let until =
                Until::with_cancel(Instant::now() + changes::TIMEOUT, Arc::clone(&self.cancel));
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
                        read_at: seen_at,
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
    #[cfg(test)] worktree_gate: Option<ReadGate>,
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

/// What a repository that could not be read is called: the folder of its main
/// worktree, whichever worktree it was found by. Where the common directory
/// is not in that folder, as a submodule's, the folder it was found in.
pub(super) fn repo_name_fallback(place: &Place) -> String {
    let main = place
        .common
        .parent()
        .filter(|_| place.common.ends_with(".git"));
    main.unwrap_or(&place.top)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| place.top.to_string_lossy().into_owned())
}

pub(super) fn repo_error_message(err: ReadError) -> String {
    match err {
        ReadError::Unchanged => "Could not read repository".into(),
        ReadError::TimedOut => "Reading repository timed out".into(),
        ReadError::OutputLimit => "Repository output exceeded limit".into(),
        ReadError::ChangeLimit => "Repository has too many changes".into(),
        ReadError::BigBlob => "Repository contains a file too large to read".into(),
        ReadError::RowLimit => "Repository diff exceeded row limit".into(),
    }
}

pub(super) fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

// ---------------------------------------------------------------- Repositories

/// Shared per-profile repository discovery, scanning, and prebuilt list entries.
pub(in crate::desktop::views) struct Repositories {
    origin: String,
    known_backend: KnownBackend,
    /// Workspace folders registered by each open pane (by pane ID).
    pane_folders: HashMap<u64, Vec<PathBuf>>,
    /// Local agents from the profile's live roster.
    pub(super) local_agents: Vec<LocalAgent>,
    /// Whether the profile's local agents have been observed at least once
    /// (always true when the pane has no Core connection). Until true, scans do
    /// not prune absent repositories or overwrite `code.json`.
    agents_known: bool,
    /// Canonicalized paths resolved on worker threads (never on UI thread):
    /// `None` for a folder that could not be, no entry before a scan has looked.
    pub(super) canonical_folders: HashMap<PathBuf, Option<PathBuf>>,
    /// Repositories keyed by canonical common Git directory.
    pub(super) repos: BTreeMap<PathBuf, RepoState>,
    /// Index from each known worktree's top folder to its repository's common
    /// Git directory, rebuilt only when worktrees change or repositories leave.
    worktree_index: HashMap<PathBuf, PathBuf>,
    /// Whether `worktree_index` must be rebuilt at the start of the next
    /// [`Self::rebuild_entries`] call.
    pub(super) index_stale: bool,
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
    pub(super) scan_worktree_gate: Option<ReadGate>,
    /// Sorted union of folders for the active or last completed scan.
    scanned_union: Vec<PathBuf>,
    active_gen: u64,
    active_cancel: Option<Arc<AtomicBool>>,
    pub(super) scanning: bool,
    pub(super) scanned_once: bool,
    pub(super) known_loaded: bool,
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
    pub(super) fn new(origin: String, known_backend: KnownBackend, cx: &mut Context<Self>) -> Self {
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
    pub(super) fn entries(&self) -> &[listing::Entry] {
        &self.entries
    }

    /// Canonical common directory for the entry at `index`.
    pub(super) fn repo_common(&self, index: usize) -> Option<&Path> {
        self.row_commons.get(index).map(PathBuf::as_path)
    }

    /// Up to two being-changed worktree tags for the entry at `index`.
    pub(super) fn worktree_tags(&self, index: usize) -> &[WorktreeTag] {
        self.row_tags.get(index).map_or(&[], Vec::as_slice)
    }

    pub(super) fn repo_state(&self, common: &Path) -> Option<&RepoState> {
        self.repos.get(common)
    }

    /// Whether the repository has at least one non-missing worktree to open.
    pub(in crate::desktop::views) fn has_openable_worktree(&self, common: &Path) -> bool {
        self.repos
            .get(common)
            .is_some_and(|state| !state.known.worktrees.is_empty())
    }

    pub(super) fn has_worktree(&self, common: &Path, top: &Path) -> bool {
        self.repos
            .get(common)
            .is_some_and(|state| state.known.worktrees.iter().any(|wt| wt.top == top))
    }

    /// Worktree with the newest work for `common`, excluding missing ones. A
    /// swarm's comes only when there is no other, and then the main one first.
    pub(super) fn newest_worktree_top(&self, common: &Path) -> Option<PathBuf> {
        let state = self.repos.get(common)?;
        state
            .known
            .worktrees
            .iter()
            .max_by_key(|&wt| {
                let swarms = is_swarms(&self.worktree_agents, &wt.top);
                (
                    !swarms,
                    swarms && wt.is_main,
                    wt.last_work,
                    wt.committer_time,
                    wt.is_main,
                    Reverse(&wt.top),
                )
            })
            .map(|wt| wt.top.clone())
    }

    /// Whether any local agent is currently working inside `top`.
    pub(super) fn is_worktree_working(&self, top: &Path) -> bool {
        self.worktree_agents
            .get(top)
            .is_some_and(|agents| agents.iter().any(|agent| agent.working))
    }

    /// Current precomputed worktree read snapshot for `(common, top)`.
    pub(super) fn worktree_read(&self, common: &Path, top: &Path) -> Option<Arc<WorktreeRead>> {
        self.repos.get(common)?.changes.get(top).cloned()
    }

    /// Whether `(common, top)` has a full `Repository` and a worktree change
    /// read younger than [`WORKTREE_FRESH`].
    pub(super) fn worktree_is_fresh(&self, common: &Path, top: &Path) -> bool {
        self.repos.get(common).is_some_and(|state| {
            state.repo.is_some()
                && state
                    .worktree_read_at
                    .get(top)
                    .is_some_and(|at| at.elapsed() < WORKTREE_FRESH)
        })
    }

    /// When the last good read of this worktree began.
    pub(super) fn worktree_read_at(&self, common: &Path, top: &Path) -> Option<Instant> {
        self.repos.get(common)?.worktree_read_at.get(top).copied()
    }

    /// Whether the folder of this worktree was not found when it was read last, also if
    /// the repository still lists it.
    pub(super) fn is_worktree_gone(&self, common: &Path, top: &Path) -> bool {
        self.repos
            .get(common)
            .is_some_and(|state| state.gone.contains(top))
    }

    /// What was last read of this repository, if that says that Git has no worktree at
    /// `top` any more. It does not while the folder of any worktree is away, as Git can
    /// list that one under another path, or after a read that failed.
    pub(super) fn read_without(&self, common: &Path, top: &Path) -> Option<&Arc<Repository>> {
        let state = self.repos.get(common)?;
        let repo = state.repo.as_ref().filter(|_| state.repo_error.is_none())?;
        let mut worktrees = repo.worktrees.iter();
        let is_gone = worktrees.all(|worktree| !worktree.missing && worktree.top != top);
        is_gone.then_some(repo)
    }

    pub(super) fn worktree_error(&self, common: &Path, top: &Path) -> Option<&str> {
        self.repos
            .get(common)?
            .worktree_errors
            .get(top)
            .map(String::as_str)
    }

    /// Error for an open worktree: its own worktree error, or the repository's
    /// error when this worktree has no fresh read.
    pub(super) fn open_worktree_error(&self, common: &Path, top: &Path) -> Option<&str> {
        let state = self.repos.get(common)?;
        if let Some(err) = state.worktree_errors.get(top) {
            return Some(err.as_str());
        }
        if !self.worktree_is_fresh(common, top) {
            return state.repo_error.as_deref();
        }
        None
    }

    pub(super) fn open_read_context(&self, common: &Path) -> OpenReadContext {
        let state = self.repos.get(common);
        OpenReadContext {
            repo: state.and_then(|s| s.repo.clone()),
            stamp: state.and_then(|s| s.stamp.clone()),
            merge_base_cache: Arc::clone(&self.merge_base_cache),
            read_seq: Arc::clone(&self.read_seq),
        }
    }

    #[cfg(test)]
    pub(super) fn next_read_seq(&self) -> u64 {
        self.read_seq.fetch_add(1, Ordering::SeqCst)
    }

    /// Snapshot the ordered non-missing worktrees of `common`: one being
    /// written in first, then those with changes, then by newest work.
    pub(super) fn compute_worktree_order(&self, common: &Path) -> WorktreeOrder {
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
    pub(super) fn is_agent_working(&self, agent_id: &str) -> bool {
        self.worktree_agents.values().any(|agents| {
            agents
                .iter()
                .any(|agent| agent.working && agent.name == agent_id)
        })
    }

    /// Current loading / empty state for the Code section.
    pub(super) fn loading_state(&self) -> LoadingState {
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
    pub(in crate::desktop::views) fn pane_shown(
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
    pub(in crate::desktop::views) fn update_agents(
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
    pub(in crate::desktop::views) fn unregister_pane(&mut self, pane_id: u64) {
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
    pub(super) fn apply_answer(&mut self, answer: Answer) -> (bool, bool, bool) {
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

    pub(super) fn apply_repo_read(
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

    pub(super) fn apply_repo_error(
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
    pub(super) fn apply_worktree_changes(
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

    pub(super) fn apply_worktree_error(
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

    /// Take that the folder of an open worktree was not found.
    pub(super) fn apply_worktree_gone(
        &mut self,
        read_seq: u64,
        common: &Path,
        top: PathBuf,
        repo: Option<&Arc<Repository>>,
    ) -> bool {
        let words = "This worktree is no longer there".to_owned();
        let is_taken = self.apply_worktree_error(None, read_seq, common, top.clone(), repo, words);
        if let Some(state) = self.repos.get_mut(common).filter(|_| is_taken) {
            state.gone.insert(top);
        }
        is_taken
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
    pub(super) fn rebuild_entries(&mut self) {
        if self.index_stale {
            self.rebuild_worktree_index();
            self.index_stale = false;
        }
        let now = now_unix_secs();

        // Map each local agent to the deepest non-missing worktree containing
        // its canonical folder (all canonicalization is done off-UI). A folder
        // no scan has looked up yet is taken as it is, so that a list drawn
        // before the first scan has its agents.
        let mut worktree_agents: HashMap<PathBuf, Vec<WorktreeAgent>> = HashMap::new();
        for agent in &self.local_agents {
            let folder = match self.canonical_folders.get(&agent.folder) {
                Some(Some(canonical)) => canonical,
                Some(None) => continue,
                None => &agent.folder,
            };
            if let Some(top) = folder
                .ancestors()
                .find(|anc| self.worktree_index.contains_key(*anc))
            {
                let entry = WorktreeAgent {
                    name: agent.name.clone(),
                    working: agent.working,
                    swarm: agent.swarm,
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
            // An agent whose swarms work here too is named once, at its newest
            // work. A swarm it is not known who started adds no name.
            agents.retain(|(name, _)| !name.is_empty());
            agents.sort_by(|a, b| a.0.cmp(b.0).then_with(|| b.1.cmp(&a.1)));
            agents.dedup_by(|a, b| a.0 == b.0);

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

            // A swarm's worktree has no tag; the opened repository lists it.
            let mut changed_worktrees: Vec<&KnownWorktree> = state
                .known
                .worktrees
                .iter()
                .filter(|wt| wt.is_being_changed(now) && !is_swarms(&worktree_agents, &wt.top))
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

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests {
    use std::fs;

    use super::*;
    use crate::desktop::views::code::test_support::*;

    #[test]
    fn apply_repository_and_worktree_read_aggregate_known_state() {
        let common = PathBuf::from("/work/demo/.git");
        let feat_top = PathBuf::from("/work/demo-feat");
        let mut state = RepoState::from_known(KnownRepository {
            common: common.clone(),
            name: "demo".into(),
            default_branch: None,
            last_work: 0,
            subject: String::new(),
            worktrees: Vec::new(),
        });

        let repo = Arc::new(Repository {
            common,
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
                    top: feat_top.clone(),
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
                Worktree {
                    top: PathBuf::from("/work/demo-gone"),
                    name: "gone".into(),
                    branch: Some("gone".into()),
                    head: Some("3".repeat(40)),
                    sha256: false,
                    committer_time: 1_700_009_000,
                    subject: "missing worktree commit".into(),
                    is_main: false,
                    is_default: false,
                    missing: true,
                },
            ],
        });

        state.apply_repository(repo, RepoStamp::default());
        assert_eq!(state.known.subject, "newer commit");
        assert_eq!(state.known.last_work, 1_700_000_500);
        assert_eq!(state.known.worktrees.len(), 2);
        assert!(!state.known.worktrees[0].counts_known);
        assert!(!state.known.worktrees[1].counts_known);

        let read = Arc::new(WorktreeRead::from_changes(WorktreeChanges {
            base: Some("1".repeat(40)),
            no_common_ancestor: false,
            files: vec![changes::ChangedFile {
                path: "src/lib.rs".into(),
                from: None,
                status: changes::ChangeStatus::Modified,
                added: Some(12),
                removed: Some(3),
                binary: false,
            }],
            total_added: 12,
            total_removed: 3,
            last_work: 1_700_001_000,
        }));
        state.apply_worktree_read(feat_top, read, Instant::now());

        assert_eq!(state.known.last_work, 1_700_001_000);
        assert!(!state.known.worktrees[0].counts_known);
        assert!(state.known.worktrees[1].counts_known);
        assert_eq!(state.known.worktrees[1].last_work, 1_700_001_000);
        assert_eq!(state.known.worktrees[1].changed_files, 1);
        assert_eq!(state.known.worktrees[1].total_added, 12);
        assert_eq!(state.known.worktrees[1].total_removed, 3);
        assert!(state.known.is_being_changed(1_700_001_100));
        assert!(
            !state
                .known
                .is_being_changed(1_700_001_000 + changes::BEING_CHANGED_WINDOW_SECS + 1)
        );
    }

    #[test]
    fn an_unread_repository_is_not_called_after_the_worktree_it_was_found_by() {
        let name = |top: &str, common: &str| {
            repo_name_fallback(&Place {
                top: top.into(),
                git_dir: common.into(),
                common: common.into(),
            })
        };
        let swarm = "/work/atlas/.agent-interface/swarms/fix";
        assert_eq!(name(swarm, "/work/atlas/.git"), "atlas");
        assert_eq!(name("/work/atlas", "/work/atlas/.git"), "atlas");
        // A submodule keeps its own folder's name.
        let module = "/work/atlas/.git/modules/x";
        assert_eq!(name("/work/atlas/parts/x-tools", module), "x-tools");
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
                swarm: false,
            },
            LocalAgent {
                name: "beta".into(),
                folder: sub_dir,
                working: false,
                swarm: false,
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
                swarm: false,
            },
            LocalAgent {
                name: "helper".into(),
                folder: linked_dir.clone(),
                working: true,
                swarm: false,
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
        });
    }

    #[gpui::test]
    fn a_swarms_worktree_alone_lists_its_repository_once_by_its_own_name(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let root = tempfile::tempdir().unwrap();
        let main_dir = root.path().join("atlas");
        let swarm_dir = main_dir.join(".agent-interface/swarms/fix");
        init_repo(&main_dir, "main commit");
        let swarm = swarm_dir.to_str().unwrap();
        fixtures::git(
            &main_dir,
            &["worktree", "add", "-q", "-b", "swarm/fix", swarm],
        );

        let (repos, _) = new_test_repos("p-swarm-alone", BTreeMap::new(), cx);
        let agent = |working| LocalAgent {
            name: "lead".into(),
            folder: swarm_dir.clone(),
            working,
            swarm: true,
        };
        repos.update(cx, |r, cx| {
            r.pane_shown(1, Vec::new(), Some(vec![agent(false), agent(true)]), cx)
        });
        wait_for(cx, &repos, |r| r.scanned_once && !r.scanning);

        repos.read_with(cx, |r, _| {
            assert_eq!(r.entries().len(), 1);
            let entry = &r.entries()[0];
            assert_eq!(entry.title, "atlas");
            assert_eq!(entry.who, "lead");
            assert_eq!(entry.others.len(), 1);
            assert!(r.is_agent_working("lead"));
        });
    }

    /// The worktree `/cached/NAME`, changed at `last_work`.
    fn cached(name: &str, last_work: i64) -> KnownWorktree {
        KnownWorktree {
            top: Path::new("/cached").join(name),
            name: name.into(),
            branch: Some(name.into()),
            head: Some("1".repeat(40)),
            committer_time: last_work,
            subject: name.into(),
            is_main: name == "main",
            is_default: name == "main",
            last_work,
            changed_files: 1,
            total_added: 1,
            total_removed: 0,
            counts_known: true,
        }
    }

    fn tag_names(repos: &Repositories) -> Vec<&str> {
        let tags = repos.worktree_tags(0).iter();
        tags.map(|tag| tag.name.as_str()).collect()
    }

    #[gpui::test]
    fn a_swarms_worktree_has_no_tag_and_leaves_its_place_to_the_next(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let now = now_unix_secs();
        let common = PathBuf::from("/cached/atlas/.git");
        // The swarm's is the newest, so it would have the first tag.
        let worktrees: Vec<KnownWorktree> = [("swarm/fix", 0), ("feature", 10), ("main", 20)]
            .into_iter()
            .map(|(name, ago)| cached(name, now - ago))
            .collect();
        let known = KnownRepository {
            common: common.clone(),
            name: "atlas".into(),
            default_branch: Some("main".into()),
            last_work: now,
            subject: "swarm/fix".into(),
            worktrees,
        };
        let initial = BTreeMap::from([("p-swarm-tag".to_owned(), vec![known])]);
        let (repos, _) = new_test_repos("p-swarm-tag", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        repos.update(cx, |r, _| {
            r.local_agents = [
                ("lead", "/cached/main", false),
                ("lead", "/cached/swarm/fix", true),
                ("", "/cached/swarm/fix", true),
            ]
            .into_iter()
            .map(|(name, folder, swarm)| LocalAgent {
                name: name.into(),
                folder: folder.into(),
                working: false,
                swarm,
            })
            .collect();

            // The same before the first scan has looked the folders up.
            for looked_up in [false, true] {
                if looked_up {
                    for agent in &r.local_agents {
                        let folder = agent.folder.clone();
                        r.canonical_folders.insert(folder.clone(), Some(folder));
                    }
                }
                r.rebuild_entries();
                assert_eq!(tag_names(r), ["feature", "main"], "{looked_up}");
                assert_eq!(
                    r.newest_worktree_top(&common),
                    Some("/cached/feature".into()),
                    "{looked_up}"
                );
                // The row keeps its time and names the starting agent once, and
                // the opened repository still lists the swarm's worktree.
                let entry = &r.entries()[0];
                assert!(entry.active);
                assert_eq!(entry.at, now as f64);
                assert_eq!(entry.who, "lead");
                assert_eq!(r.compute_worktree_order(&common).tops.len(), 3);
            }

            // No agent works in a folder that was looked up and is not there.
            r.canonical_folders.insert("/cached/swarm/fix".into(), None);
            r.rebuild_entries();
            assert_eq!(tag_names(r), ["swarm/fix", "feature"]);
        });
    }

    #[gpui::test]
    fn a_row_opens_a_swarms_worktree_only_when_there_is_no_other(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let common = PathBuf::from("/cached/atlas/.git");
        let (repos, _) = new_test_repos("p-swarm-opens", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        // The worktrees, newest first; those only a swarm works in; the one
        // that opens.
        for (worktrees, swarms, opens) in [
            // The roster is not read yet, so no swarm is known.
            (&["fix", "feature", "main"][..], &[][..], "fix"),
            (&["fix", "feature", "main"], &["fix"], "feature"),
            (&["fix", "main"], &["fix"], "main"),
            (&["fix", "main"], &["fix", "main"], "main"),
            // The main one is bare or its folder is gone.
            (&["fix", "later"], &["fix", "later"], "fix"),
        ] {
            repos.update(cx, |r, _| {
                let known = KnownRepository {
                    common: common.clone(),
                    name: "atlas".into(),
                    default_branch: Some("main".into()),
                    last_work: 100,
                    subject: "work".into(),
                    worktrees: (0..)
                        .zip(worktrees)
                        .map(|(ago, name)| cached(name, 100 - ago))
                        .collect(),
                };
                r.repos.insert(common.clone(), RepoState::from_known(known));
                r.local_agents = swarms
                    .iter()
                    .map(|name| LocalAgent {
                        name: "lead".into(),
                        folder: Path::new("/cached").join(name),
                        working: true,
                        swarm: true,
                    })
                    .collect();
                for agent in &r.local_agents {
                    let folder = agent.folder.clone();
                    r.canonical_folders.insert(folder.clone(), Some(folder));
                }
                r.index_stale = true;
                r.rebuild_entries();
                let top = r.newest_worktree_top(&common);
                assert_eq!(top, Some(Path::new("/cached").join(opens)), "{worktrees:?}");
            });
        }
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

    /// More worktrees than are read at once, and a commit before the last of
    /// them has its turn. It is not in that read, however late it began.
    #[gpui::test]
    fn a_read_counts_from_when_its_repository_was_looked_at(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let root = tempfile::tempdir().unwrap();
        let (common, main_top, ..) = init_repo_with_worktrees(root.path());
        for number in 0..2 {
            let top = root.path().join(format!("more-{number}"));
            let top = top.to_str().unwrap();
            fixtures::git(&main_top, &["worktree", "add", "-q", "--detach", top]);
        }
        let (gate, entered) = (TestGate::new(), Arc::new(AtomicU64::new(0)));
        let (repos, _) = new_test_repos("p-read-at", BTreeMap::new(), cx);
        wait_for(cx, &repos, |r| r.known_loaded);
        repos.update(cx, |r, cx| {
            let (gate, entered) = (Arc::clone(&gate), Arc::clone(&entered));
            r.scan_worktree_gate = Some(Arc::new(move |_: &Path| {
                entered.fetch_add(1, Ordering::SeqCst);
                gate.pause();
            }));
            r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |_| {
            entered.load(Ordering::SeqCst) == WORKERS as u64
        });

        let committed = Instant::now();
        gate.release();
        wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);
        repos.read_with(cx, |r, _| {
            let read_at = &r.repos[&common].worktree_read_at;
            assert_eq!(read_at.len(), WORKERS + 1);
            assert!(read_at.values().all(|at| *at < committed));
        });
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
            swarm: false,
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
            swarm: false,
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
                    swarm: false,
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
                    swarm: false,
                },
                LocalAgent {
                    name: "alpha".into(),
                    folder: inner_sub,
                    working: false,
                    swarm: false,
                },
                LocalAgent {
                    name: "lead".into(),
                    folder: outer_sub,
                    working: false,
                    swarm: false,
                },
            ];
            r.rebuild_entries();

            assert_eq!(
                r.worktree_agents.get(&main_top),
                Some(&vec![WorktreeAgent {
                    name: "lead".into(),
                    working: false,
                    swarm: false,
                }])
            );
            assert_eq!(
                r.worktree_agents.get(&inner_top),
                Some(&vec![
                    WorktreeAgent {
                        name: "alpha".into(),
                        working: false,
                        swarm: false,
                    },
                    WorktreeAgent {
                        name: "zeta".into(),
                        working: true,
                        swarm: false,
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
        let bench = bench_repositories(100);

        let mut initial = BTreeMap::new();
        initial.insert("p-perf-rebuild".to_owned(), bench.known);
        let (repos, _) = new_test_repos("p-perf-rebuild", initial, cx);
        wait_for(cx, &repos, |r| r.known_loaded);

        repos.update(cx, |r, _| {
            r.canonical_folders = bench.canonical_folders;
            r.local_agents = bench.local_agents;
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
                swarm: false,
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
}
