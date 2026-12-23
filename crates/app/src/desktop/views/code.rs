//! Shared per-profile repository discovery and scanning for the Code section.
//!
//! One [`Repositories`] GPUI entity per profile (held strongly in a global map
//! keyed by [`super::seen::origin_key`]) owns all repository state, worker
//! threads, last-known persistence (`code.json`), and prebuilt
//! [`super::listing::Entry`] rows. Panes observe it; a second pane starts no
//! second scan, and the UI thread never runs Git, `stat`, file reads, JSON
//! decoding, or path canonicalization.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Condvar, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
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

use super::listing;
use crate::desktop::agent_status::LocalAgent;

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
    Memory(Arc<Mutex<KnownMap>>),
}

impl KnownBackend {
    fn load(&self, origin: &str) -> Vec<KnownRepository> {
        match self {
            Self::Settings => load_profile_known(origin),
            #[cfg(test)]
            Self::Memory(map) => map
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(origin)
                .cloned()
                .unwrap_or_default(),
        }
    }

    fn save(&self, origin: String, repos: Vec<KnownRepository>) {
        match self {
            Self::Settings => save_profile_known(origin, repos),
            #[cfg(test)]
            Self::Memory(map) => {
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

#[derive(Clone, Debug)]
struct RepoState {
    known: KnownRepository,
    repo: Option<Repository>,
    stamp: Option<RepoStamp>,
    changes: HashMap<PathBuf, WorktreeChanges>,
    worktree_read_at: HashMap<PathBuf, Instant>,
    repo_error: Option<String>,
    worktree_errors: BTreeMap<PathBuf, String>,
}

impl RepoState {
    fn from_known(known: KnownRepository) -> Self {
        Self {
            known,
            repo: None,
            stamp: None,
            changes: HashMap::new(),
            worktree_read_at: HashMap::new(),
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
    /// counts for worktrees whose fresh change read has not yet landed.
    fn apply_repository(&mut self, repo: Repository, stamp: RepoStamp) {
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
        self.worktree_read_at
            .retain(|top, _| active_tops.contains(top));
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
                if let Some(ch) = self.changes.get(&wt.top) {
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

    fn apply_worktree_changes(&mut self, top: PathBuf, ch: WorktreeChanges, read_at: Instant) {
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
        self.changes.insert(top.clone(), ch);
        self.worktree_read_at.insert(top, read_at);
    }
}

/// Snapshot of previously read repository state handed to scan workers so
/// unchanged repositories skip `repository::read` and fresh worktrees skip
/// `changes::read`.
struct CachedRepo {
    stamp: RepoStamp,
    repo: Repository,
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
        scan_id: u64,
        repo: Repository,
        stamp: RepoStamp,
    },
    RepositoryError {
        scan_id: u64,
        common: PathBuf,
        name: String,
        error: String,
    },
    WorktreeChanges {
        scan_id: u64,
        common: PathBuf,
        top: PathBuf,
        changes: WorktreeChanges,
        read_at: Instant,
    },
    WorktreeError {
        scan_id: u64,
        common: PathBuf,
        top: PathBuf,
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
    ready_repos: Vec<(Repository, bool)>,
    worktree_jobs: VecDeque<(Repository, Worktree)>,
}

struct ScanShared {
    scan_id: u64,
    cancel: Arc<AtomicBool>,
    cached: HashMap<PathBuf, CachedRepo>,
    merge_base_cache: Arc<MergeBaseCache>,
    sink: AnswerSink,
    queue: Mutex<ScanQueue>,
    phase_ready: Condvar,
}

impl ScanShared {
    fn worker_loop(&self) {
        // Phase 1: repositories first (stamp before read, deadline at job start).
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
            let stamp = repository::stamp(&place);
            let unchanged = self.cached.get(&place.common).and_then(|cached| {
                (cached.stamp == stamp && cached.repo.worktree_dirs_match())
                    .then(|| cached.repo.clone())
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
                        self.sink.send(Answer::RepositoryRead {
                            scan_id: self.scan_id,
                            repo: repo.clone(),
                            stamp,
                        });
                        let mut q = self.queue.lock().unwrap_or_else(|p| p.into_inner());
                        q.ready_repos.push((repo, true));
                    }
                    Err(ReadError::Cancelled) => break,
                    Err(err) => {
                        let name = repo_name_fallback(&place);
                        self.sink.send(Answer::RepositoryError {
                            scan_id: self.scan_id,
                            common: place.common.clone(),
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
                    let mut wt_jobs: Vec<(Repository, Worktree)> = Vec::new();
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
                                wt_jobs.push((repo.clone(), wt.clone()));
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
            let until =
                Until::with_cancel(Instant::now() + changes::TIMEOUT, Arc::clone(&self.cancel));
            match changes::read(&repo, &wt, Some(&self.merge_base_cache), &until) {
                Ok(ch) => {
                    self.sink.send(Answer::WorktreeChanges {
                        scan_id: self.scan_id,
                        common: repo.common.clone(),
                        top: wt.top.clone(),
                        changes: ch,
                        read_at: Instant::now(),
                    });
                }
                Err(ChangesError::Cancelled) => break,
                Err(err) => {
                    self.sink.send(Answer::WorktreeError {
                        scan_id: self.scan_id,
                        common: repo.common.clone(),
                        top: wt.top.clone(),
                        error: err.to_string(),
                    });
                }
            }
        }
    }
}

fn spawn_scan(
    scan_id: u64,
    folders: Vec<PathBuf>,
    cached: HashMap<PathBuf, CachedRepo>,
    merge_base_cache: Arc<MergeBaseCache>,
    cancel: Arc<AtomicBool>,
    sink: AnswerSink,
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
            let worker_count = places.len().min(WORKERS).max(1);
            let shared = Arc::new(ScanShared {
                scan_id,
                cancel: Arc::clone(&cancel),
                cached,
                merge_base_cache,
                sink: sink.clone(),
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
                let shared = Arc::clone(&shared);
                match std::thread::Builder::new()
                    .name(format!("code-scan-{scan_id}-{i}"))
                    .spawn(move || shared.worker_loop())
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
        ReadError::Missing => "Git was not found".into(),
        ReadError::TimedOut => "Reading repository timed out".into(),
        ReadError::OutputLimit => "Repository output exceeded limit".into(),
        ReadError::Cancelled => "Cancelled".into(),
        ReadError::Unchanged => "Could not read repository".into(),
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
    /// Canonicalized paths resolved on worker threads (never on UI thread).
    canonical_folders: HashMap<PathBuf, Option<PathBuf>>,
    /// Repositories keyed by canonical common Git directory.
    repos: BTreeMap<PathBuf, RepoState>,
    /// Prebuilt list entries rebuilt only when repository or agent data changes.
    entries: Vec<listing::Entry>,
    /// Sorted union of folders for the active or last completed scan.
    scanned_union: Vec<PathBuf>,
    active_gen: u64,
    active_cancel: Option<Arc<AtomicBool>>,
    scanning: bool,
    scanned_once: bool,
    known_loaded: bool,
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
                    for answer in batch {
                        let (did_change, did_finish) = repos.apply_answer(answer);
                        changed |= did_change;
                        save |= did_finish;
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
            canonical_folders: HashMap::new(),
            repos: BTreeMap::new(),
            entries: Vec::new(),
            scanned_union: Vec::new(),
            active_gen: 0,
            active_cancel: None,
            scanning: false,
            scanned_once: false,
            known_loaded: false,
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

    /// Current loading / empty state for the Code section.
    pub(super) fn loading_state(&self) -> LoadingState {
        if !self.repos.is_empty() {
            LoadingState::Ready
        } else if !self.known_loaded {
            LoadingState::Empty
        } else if self.scanning {
            LoadingState::Reading
        } else {
            LoadingState::Nothing
        }
    }

    /// Called when a Code pane is shown or woken: records that pane's workspace
    /// folders and current local agents, and starts a scan only if the folder
    /// union changed or no scan for this union is already running.
    pub(super) fn pane_shown(
        &mut self,
        pane_id: u64,
        folders: Vec<PathBuf>,
        agents: Vec<LocalAgent>,
        cx: &mut Context<Self>,
    ) {
        self.pane_folders.insert(pane_id, folders);
        let agents_changed = self.local_agents != agents;
        self.local_agents = agents;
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

    /// Called when the live roster updates: rescans only if the folder union
    /// changed; otherwise only rebuilds entries so working/name changes never
    /// cancel a scan or start Git.
    pub(super) fn update_agents(&mut self, agents: Vec<LocalAgent>, cx: &mut Context<Self>) {
        if self.local_agents == agents {
            return;
        }
        self.local_agents = agents;
        let union = self.folder_union();
        if union != self.scanned_union {
            self.start_scan(union);
        }
        self.rebuild_entries();
        cx.notify();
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
                        repo: repo.clone(),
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
            cancel,
            self.sink.clone(),
        );
    }

    /// Apply one worker answer. Returns `(changed, scan_finished)`.
    fn apply_answer(&mut self, answer: Answer) -> (bool, bool) {
        match answer {
            Answer::KnownLoaded(items) => {
                self.known_loaded = true;
                if self.scanned_once {
                    return (true, false);
                }
                for known in items {
                    self.repos
                        .entry(known.common.clone())
                        .or_insert_with(|| RepoState::from_known(known));
                }
                (true, false)
            }
            Answer::Discovered {
                scan_id,
                canonical_folders,
                commons,
            } => {
                if scan_id != self.active_gen {
                    return (false, false);
                }
                let mut changed = false;
                for (raw, canonical) in canonical_folders {
                    if self.canonical_folders.get(&raw) != Some(&canonical) {
                        self.canonical_folders.insert(raw, canonical);
                        changed = true;
                    }
                }
                self.discovered_commons = commons.into_iter().collect();
                (changed, false)
            }
            Answer::RepositoryRead {
                scan_id,
                repo,
                stamp,
            } => {
                if scan_id != self.active_gen {
                    return (false, false);
                }
                let common = repo.common.clone();
                let state = self.repos.entry(common.clone()).or_insert_with(|| {
                    RepoState::from_known(KnownRepository {
                        common,
                        name: repo.name.clone(),
                        default_branch: repo.default_branch.clone(),
                        last_work: 0,
                        subject: String::new(),
                        worktrees: Vec::new(),
                    })
                });
                state.apply_repository(repo, stamp);
                (true, false)
            }
            Answer::RepositoryError {
                scan_id,
                common,
                name,
                error,
            } => {
                if scan_id != self.active_gen {
                    return (false, false);
                }
                let state = self.repos.entry(common.clone()).or_insert_with(|| {
                    RepoState::from_known(KnownRepository {
                        common,
                        name,
                        default_branch: None,
                        last_work: 0,
                        subject: String::new(),
                        worktrees: Vec::new(),
                    })
                });
                state.repo_error = Some(error);
                (true, false)
            }
            Answer::WorktreeChanges {
                scan_id,
                common,
                top,
                changes,
                read_at,
            } => {
                if scan_id != self.active_gen {
                    return (false, false);
                }
                if let Some(state) = self.repos.get_mut(&common) {
                    state.apply_worktree_changes(top, changes, read_at);
                    return (true, false);
                }
                (false, false)
            }
            Answer::WorktreeError {
                scan_id,
                common,
                top,
                error,
            } => {
                if scan_id != self.active_gen {
                    return (false, false);
                }
                if let Some(state) = self.repos.get_mut(&common) {
                    state.worktree_errors.insert(top, error);
                    return (true, false);
                }
                (false, false)
            }
            Answer::ScanFinished { scan_id } => {
                if scan_id != self.active_gen {
                    return (false, false);
                }
                self.scanning = false;
                self.scanned_once = true;
                self.repos
                    .retain(|common, _| self.discovered_commons.contains(common));
                (true, true)
            }
        }
    }

    fn save_known(&self) {
        let list: Vec<KnownRepository> = self
            .repos
            .values()
            .map(|state| state.known.clone())
            .collect();
        self.known_backend.save(self.origin.clone(), list);
    }

    /// Rebuild `self.entries` from current repository states and local agents.
    fn rebuild_entries(&mut self) {
        let now = now_unix_secs();

        // Map each local agent to the deepest non-missing worktree containing
        // its canonical folder (all canonicalization already done off-UI).
        let mut by_repo: HashMap<PathBuf, Vec<(String, i64)>> = HashMap::new();
        for agent in &self.local_agents {
            let Some(canonical) = self
                .canonical_folders
                .get(&agent.folder)
                .and_then(|opt| opt.as_ref())
            else {
                continue;
            };
            let mut best: Option<(usize, &PathBuf, &PathBuf, i64)> = None;
            for (common, state) in &self.repos {
                for wt in &state.known.worktrees {
                    if canonical.starts_with(&wt.top) {
                        let depth = wt.top.components().count();
                        let replace = match best {
                            None => true,
                            Some((best_depth, best_common, best_top, _)) => {
                                depth > best_depth
                                    || (depth == best_depth
                                        && (common, &wt.top) < (best_common, best_top))
                            }
                        };
                        if replace {
                            best = Some((depth, common, &wt.top, wt.last_work));
                        }
                    }
                }
            }
            if let Some((_, common, _, wt_last_work)) = best {
                by_repo
                    .entry(common.clone())
                    .or_default()
                    .push((agent.name.clone(), wt_last_work));
            }
        }

        let mut entries = Vec::with_capacity(self.repos.len());
        for (common, state) in &self.repos {
            let mut agents = by_repo.remove(common).unwrap_or_default();
            agents.sort_by(|a, b| a.0.cmp(&b.0));

            let who = agents
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let others: Vec<(listing::Agent, f64)> = agents
                .iter()
                .map(|(name, last_work)| {
                    (
                        listing::Agent {
                            name: name.clone(),
                            id: name.clone(),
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
            about_parts.extend(agents.iter().map(|(name, _)| name.as_str()));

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
        }

        self.entries = entries;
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
        let store = Arc::new(Mutex::new(initial_known));
        let backend = KnownBackend::Memory(Arc::clone(&store));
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
        repos.update(cx, |r, cx| r.pane_shown(1, Vec::new(), agents.clone(), cx));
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
        repos.update(cx, |r, cx| r.update_agents(toggled, cx));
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
            r.pane_shown(1, vec![main_dir, linked_dir], agents, cx)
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
            r.pane_shown(1, vec![repo_dir.clone()], Vec::new(), cx)
        });
        wait_for(cx, &repos, |r| r.scanned_once && !r.scanning);
        let after_first = git::spawned_count();
        assert!(after_first > 0, "first scan must read Git");

        // Second pane opening on the same folder set starts zero Git processes.
        repos.update(cx, |r, cx| r.pane_shown(2, vec![repo_dir], Vec::new(), cx));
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
            r.pane_shown(1, vec![repo_a.clone()], Vec::new(), cx);
        });
        wait_for(cx, &repos, |r| r.scanned_once && !r.scanning);
        assert_eq!(repos.read_with(cx, |r, _| r.entries().len()), 1);

        repos.update(cx, |r, cx| {
            r.pane_shown(2, vec![repo_b.clone()], Vec::new(), cx);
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
            r.pane_shown(1, vec![repo_a], Vec::new(), cx);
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
            let stale_repo = Repository {
                common: PathBuf::from("/fake/stale/.git"),
                name: "stale-repo".into(),
                default_branch: Some("main".into()),
                default_local_oid: None,
                default_remote_oid: None,
                branches: Vec::new(),
                worktrees: Vec::new(),
            };
            let (changed, finished) = r.apply_answer(Answer::RepositoryRead {
                scan_id: 1,
                repo: stale_repo,
                stamp: RepoStamp::default(),
            });
            assert!(!changed);
            assert!(!finished);
            assert!(r.repos.is_empty());

            let (changed_fin, finished_fin) = r.apply_answer(Answer::ScanFinished { scan_id: 1 });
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
            let (changed, _) = r.apply_answer(Answer::RepositoryError {
                scan_id: 1,
                common: common.clone(),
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
}
