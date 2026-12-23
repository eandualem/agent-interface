//! Opened-repository state, off-UI-thread worktree and tree workers, and
//! per-worktree pane memory for [`Code`].

use std::{
    cell::Cell,
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use agent_interface_code::{
    Until,
    changes::{self, ChangeStatus, ChangedFile, ChangesError, MergeBaseCache, WorktreeChanges},
    place,
    repository::{self, RepoStamp, Repository},
    tree::{self, FileTree},
};
use agent_interface_code_text::rows::Mode;
use futures::channel::mpsc;
use gpui::{App, Context, ScrollHandle, point, px};

use super::{
    file::{Begin, Target},
    reading::Base,
    *,
};

// ---------------------------------------------------------------- open state

/// Which file listing mode is shown in the opened repository's files column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FilesMode {
    Changed,
    AllFiles,
}

/// Precomputed row for the Changed list (built off the UI thread).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ChangedRow {
    pub(super) path: String,
    pub(super) name: String,
    /// Immediate parent folder name, set ONLY when two changed files share the
    /// same file name.
    pub(super) folder: Option<String>,
    pub(super) from: Option<String>,
    pub(super) status: ChangeStatus,
    pub(super) added: Option<u64>,
    pub(super) removed: Option<u64>,
    pub(super) binary: bool,
}

/// Per-worktree state remembered while the pane lives, keyed by `(common, top)`.
#[derive(Clone, Debug)]
pub(super) struct WorktreeMemory {
    mode: FilesMode,
    file: Option<String>,
    first_line: usize,
    open_dirs: BTreeSet<String>,
}

/// Frozen display order for the Worktrees section, refreshed only when a
/// repository is opened or when a worktree comes or goes (never reordered
/// while looking).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct WorktreeOrder {
    pub(super) tops: Vec<PathBuf>,
    pub(super) known_set: BTreeSet<PathBuf>,
}

/// Cancellation flag set automatically when dropped (switching worktrees,
/// going back to the list, replacing an in-flight read, or closing the pane).
pub(super) struct CancelOnDrop(pub(super) Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

pub(super) struct OpenReadContext {
    pub(super) repo: Option<Arc<Repository>>,
    pub(super) stamp: Option<RepoStamp>,
    pub(super) merge_base_cache: Arc<MergeBaseCache>,
    pub(super) read_seq: Arc<AtomicU64>,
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

pub(super) struct ReadAnswer {
    token: u64,
    outcome: ReadOutcome,
}

pub(super) enum TreeAnswer {
    Ready { token: u64, tree: FileTree },
    Error { token: u64, message: String },
}

pub(super) enum OpenEvent {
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

pub(super) struct TreeStanding {
    of: Arc<WorktreeRead>,
    pub(super) tree: FileTree,
}

pub(super) struct Opened {
    pub(super) common: PathBuf,
    pub(super) top: PathBuf,
    pub(super) mode: FilesMode,
    pub(super) file: Option<String>,
    first_line: usize,
    pub(super) file_gone: bool,
    /// Set when a refused read finds that the store no longer lists this worktree.
    pub(super) worktree_gone: bool,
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
    pub(super) read: Option<Arc<WorktreeRead>>,
    /// Standing file tree and the `WorktreeRead` it was built for.
    pub(super) tree: Option<TreeStanding>,
    /// Changes snapshot for which the last tree job failed (prevents retrying
    /// on store notifies until `wake`).
    pub(super) failed_tree_of: Option<Arc<WorktreeRead>>,
    /// Active read job (repository if needed + worktree changes).
    read_job: Option<ReadJob>,
    /// Active tree job (`ls-files` + tree build).
    tree_job: Option<TreeJob>,
    /// Tree's own error; cleared when a tree arrives.
    pub(super) error: Option<String>,
    /// Store error currently shown for this worktree (worktree error, or
    /// repository error while this worktree has no fresh read).
    pub(super) store_error: Option<String>,
    open_dirs: BTreeSet<String>,
    /// Incremented whenever `open_dirs` changes so a late-arriving tree closes
    /// folders removed while the job ran and expands folders added since.
    dirs_rev: u64,
    pub(super) files_scroll: ScrollHandle,
    pub(super) files_height: Rc<Cell<f32>>,
    /// One-shot target row index in All files to scroll into sight once the
    /// viewport height is measured (never set on rereads).
    pub(super) scroll_file_row: Rc<Cell<Option<usize>>>,
    pub(super) worktrees_scroll: ScrollHandle,
    pub(super) scroll_open_worktree: Rc<Cell<bool>>,
    pub(super) worktree_order: WorktreeOrder,
}

impl Opened {
    pub(super) fn renamed_from(&self, path: &str) -> Option<&str> {
        self.read.as_ref()?.renamed.get(path).map(String::as_str)
    }

    /// The row of a file among all files and how many there are, with the
    /// folders it is in opened.
    pub(super) fn reveal(&mut self, path: &str) -> Option<(usize, usize)> {
        let tree = &mut self.tree.as_mut()?.tree;
        let row = tree.reveal(path)?;
        record_ancestor_dirs(path, &mut self.open_dirs);
        self.dirs_rev = self.dirs_rev.wrapping_add(1);
        Some((row, tree.visible_len()))
    }

    #[cfg(test)]
    pub(super) fn is_idle(&self) -> bool {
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

pub(super) fn build_changed_rows(files: &[ChangedFile]) -> Vec<ChangedRow> {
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
pub(super) type ReadGate = Arc<dyn Fn(&Path) + Send + Sync>;
#[cfg(test)]
pub(super) type TreeHook = Arc<dyn Fn(&Path) -> Option<String> + Send + Sync>;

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

impl Code {
    fn alloc_token(&mut self) -> u64 {
        self.next_job_token = self.next_job_token.wrapping_add(1).max(1);
        self.next_job_token
    }

    /// Open `common` at its last opened worktree in this pane, else the
    /// worktree with the newest work.
    pub(in crate::desktop::views) fn open_repo(&mut self, common: PathBuf, cx: &mut Context<Self>) {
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

        self.save_open_memory(cx);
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
        let (mut mode, mut file, mut first_line, open_dirs, intent) = match memory {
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
                if let Some((p, line)) = carry.as_ref().filter(|(p, _)| {
                    read.changes
                        .files
                        .iter()
                        .any(|f| &f.path == p && f.status != ChangeStatus::Deleted)
                }) {
                    file = Some(p.clone());
                    first_line = *line;
                } else {
                    file = read.changes.files.first().map(|f| f.path.clone());
                }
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
        self.sync_file(false, cx);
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

    fn capture_open_line(&mut self, cx: &App) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if let Some(path) = open.file.as_deref() {
            let file = self.file.read(cx);
            if file.is_showing(&open.top, path) {
                open.first_line = file.position(cx);
            }
        }
    }

    pub(super) fn save_open_memory(&mut self, cx: &App) {
        self.capture_open_line(cx);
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

    /// Synchronize [`File`] with the currently opened worktree, file, and
    /// error/empty states without disturbing unrelated worktree reads. A file
    /// that is open already is only read again if `again` says so.
    fn sync_file(&mut self, again: bool, cx: &mut Context<Self>) {
        self.capture_open_line(cx);
        let Some(open) = self.open.as_ref() else {
            self.file.update(cx, File::clear);
            return;
        };
        if open.worktree_gone {
            self.file.update(cx, |file, cx| {
                file.show_message("This worktree is no longer there", cx);
            });
            return;
        }
        if let Some(err) = open.store_error.as_deref().or(open.error.as_deref()) {
            self.file.update(cx, |file, cx| file.show_message(err, cx));
            return;
        }
        if let Some(path) = open.file.as_deref() {
            let is_deleted = open.read.as_ref().is_some_and(|read| {
                read.changes
                    .files
                    .iter()
                    .any(|f| f.path == path && f.status == ChangeStatus::Deleted)
            });
            if is_deleted {
                self.file.update(cx, |file, cx| {
                    file.show_message("Deleted in this worktree", cx);
                });
                return;
            }
            if open.file_gone {
                let msg = if path.contains('\u{FFFD}') {
                    "This file's name cannot be read"
                } else {
                    "This file is no longer there"
                };
                self.file.update(cx, |file, cx| file.show_message(msg, cx));
                return;
            }
            let base = Base::of(path, open.read.as_ref().map(|read| &read.changes));
            let mode = match open.mode {
                FilesMode::Changed => Mode::Changed,
                FilesMode::AllFiles => Mode::Whole,
            };
            let next = open.next_file();
            self.file.update(cx, |file, cx| {
                if file.is_showing(&open.top, path) {
                    file.set_mode(mode, cx);
                    if again {
                        file.refresh(base, cx);
                    }
                } else {
                    let target = Target {
                        worktree: open.top.clone(),
                        path: path.to_owned(),
                    };
                    file.open(target, base, mode, Begin::Line(open.first_line), cx);
                }
                file.set_next(next, cx);
            });
            return;
        }
        if open.tree.is_some() {
            self.file.update(cx, |file, cx| {
                file.show_message("Choose a file", cx);
            });
        } else {
            self.file.update(cx, File::clear);
        }
    }

    /// Select a file in the open worktree without cancelling any worktree read
    /// or tree job. Clicking the already-open file quietly rereads it in place.
    pub(super) fn select_file(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let same_file = open.file.as_deref() == Some(path.as_str()) && !open.file_gone;
        open.file = Some(path);
        if !same_file {
            open.first_line = 0;
        }
        open.file_gone = false;
        open.user_picked_file = true;
        open.user_touched = true;
        self.sync_file(same_file, cx);
        self.save_open_memory(cx);
        cx.notify();
    }

    pub(super) fn set_files_mode(&mut self, mode: FilesMode, cx: &mut Context<Self>) {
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
                && let Some((row_idx, total)) = open.reveal(&path)
            {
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
        self.sync_file(false, cx);
        self.save_open_memory(cx);
        cx.notify();
    }

    pub(super) fn toggle_dir(&mut self, vis_idx: usize, dir_path: String, cx: &mut Context<Self>) {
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
        self.save_open_memory(cx);
        cx.notify();
    }

    /// Start a dedicated Read job (repository if needed + worktree changes) for
    /// the currently open worktree when the pane is shown/visible, the store's
    /// read is not fresh, and no read job is already running.
    pub(super) fn start_read_if_stale(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn apply_read_answer(&mut self, answer: ReadAnswer, cx: &mut Context<Self>) {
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
    pub(super) fn sync_from_repos(&mut self, cx: &mut Context<Self>) {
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

        let (read_advanced, start_for) = {
            let Some(open) = self.open.as_mut() else {
                return;
            };
            let read_advanced = match (&open.read, &store_read) {
                (_, None) => false,
                (None, Some(_)) => true,
                (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
            };
            open.read = store_read.clone();
            open.store_error = store_error.clone();
            open.worktree_gone = !listed;
            let start =
                if open.worktree_gone {
                    open.tree = None;
                    open.tree_job = None;
                    None
                } else if store_error.is_some() || (!store_fresh && open.read_job.is_some()) {
                    None
                } else if let Some(target_read) = store_read {
                    let already_building = if let Some(job) = open.tree_job.as_ref() {
                        if WorktreeRead::same_changes(&job.of, &target_read) {
                            true
                        } else {
                            open.tree_job = None;
                            false
                        }
                    } else {
                        false
                    };
                    if already_building {
                        None
                    } else if open.tree.as_ref().is_some_and(|standing| {
                        WorktreeRead::same_changes(&standing.of, &target_read)
                    }) {
                        open.error = None;
                        open.failed_tree_of = None;
                        None
                    } else if open
                        .failed_tree_of
                        .as_ref()
                        .is_some_and(|failed| WorktreeRead::same_changes(failed, &target_read))
                    {
                        None
                    } else {
                        Some((target_read, open.open_dirs.clone(), open.dirs_rev))
                    }
                } else {
                    None
                };
            (read_advanced, start)
        };

        if let Some((target_read, snapshot_dirs, dirs_rev)) = start_for {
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
        self.sync_file(read_advanced, cx);
    }

    pub(super) fn apply_tree_answer(&mut self, answer: TreeAnswer, cx: &mut Context<Self>) {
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
                let resolved_line_for_same_file = {
                    let Some(open) = self.open.as_mut() else {
                        return;
                    };
                    let prev_file = open.file.clone();
                    let prev_line = open.first_line;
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
                    let mut resolved_intent = false;
                    if let Some(intent) = open.pending_intent.take() {
                        resolved_intent = true;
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
                                    let y =
                                        files::scroll_offset_for_row(row_idx, total, viewport_h);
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
                    open.tree = Some(TreeStanding { of: job.of, tree });
                    open.failed_tree_of = None;
                    open.error = None;
                    (resolved_intent
                        && open.file == prev_file
                        && open.first_line != prev_line
                        && !open.file_gone)
                        .then_some(open.first_line)
                };
                if let Some(line) = resolved_line_for_same_file {
                    self.file.update(cx, |file, cx| file.go_to_line(line, cx));
                }
                self.sync_file(false, cx);
                self.save_open_memory(cx);
                cx.notify();
            }
            TreeAnswer::Error { message, .. } => {
                let Some(open) = self.open.as_mut() else {
                    return;
                };
                open.failed_tree_of = Some(job.of);
                open.error = Some(message);
                self.sync_file(false, cx);
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests;
