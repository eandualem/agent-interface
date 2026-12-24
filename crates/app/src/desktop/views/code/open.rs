//! Opened-repository state and per-worktree pane memory for [`Code`].

use std::{
    cell::Cell,
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use agent_interface_code::{
    changes::{ChangeStatus, ChangedFile, WorktreeChanges},
    tree::FileTree,
    turn::Turn,
    watch::Touched,
};
use agent_interface_code_text::rows::Mode;
use gpui::{App, Context, ScrollHandle, point, px};

use super::{
    file::{Begin, Target},
    reading::Base,
    saving::holders,
    watch::Watched,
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

impl ChangedRow {
    /// The lines put in and taken out, where they were counted.
    pub(super) fn counts(&self) -> Option<(u64, u64)> {
        let counts = (self.added.unwrap_or(0), self.removed.unwrap_or(0));
        (!self.binary).then_some(counts)
    }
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

struct ReadJob {
    token: u64,
    _cancel: CancelOnDrop,
}

struct TreeJob {
    token: u64,
    of: Arc<WorktreeRead>,
    dirs_rev: u64,
    snapshot_dirs: BTreeSet<String>,
    /// What was told since it began and has nothing else read the tree again.
    touched: Touched,
    _cancel: CancelOnDrop,
}

pub(super) struct TreeStanding {
    of: Arc<WorktreeRead>,
    pub(super) tree: FileTree,
}

impl TreeStanding {
    /// Mark the files as newer changes do, if those name the same ones. With
    /// others, one that was put back as deleted could stand there as if it lived.
    fn count_as(&mut self, newest: &Arc<WorktreeRead>) {
        if !WorktreeRead::same_changes(&self.of, newest)
            && WorktreeRead::same_files(&self.of, newest)
        {
            self.tree.apply_changes(&newest.changes.files);
            self.of = Arc::clone(newest);
        }
    }
}

pub(super) struct Opened {
    pub(super) common: PathBuf,
    pub(super) top: PathBuf,
    pub(super) mode: FilesMode,
    pub(super) file: Option<String>,
    first_line: usize,
    /// Set when a refused read finds that the store no longer lists this worktree.
    pub(super) worktree_gone: bool,
    /// Kept until the first tree is applied (through errors), then resolved and
    /// cleared.
    pending_intent: Option<OpenIntent>,
    /// True once the user explicitly picked a mode or file.
    user_picked_mode: bool,
    user_picked_file: bool,
    /// True once the user explicitly changed mode, file, or open folders so
    /// leaving before the first tree still preserves their choice.
    user_touched: bool,
    /// Current changes/rows/renamed snapshot taken from the store.
    pub(super) read: Option<Arc<WorktreeRead>>,
    /// When that read began, if it is known.
    read_began: Option<Instant>,
    /// Standing file tree and the `WorktreeRead` whose marks it has.
    pub(super) tree: Option<TreeStanding>,
    /// Changes snapshot for which the last tree job failed, shown or not
    /// (prevents retrying on store notifies until `wake`).
    pub(super) failed_tree_of: Option<Arc<WorktreeRead>>,
    /// Active read job (repository if needed + worktree changes).
    read_job: Option<ReadJob>,
    /// What tells of changes, and when they are to be read.
    pub(super) watched: Watched,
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

    /// Whether a read of the changes runs.
    pub(super) fn is_reading(&self) -> bool {
        self.read_job.is_some()
    }

    /// Whether the changes name the open file as deleted.
    fn is_deleted(&self) -> bool {
        let mut changes = self.read.iter().flat_map(|read| &read.changes.files);
        changes.any(|file| {
            file.status == ChangeStatus::Deleted && self.file.as_deref() == Some(&*file.path)
        })
    }

    /// Whether the tree could have this file or folder. Nobody knows yet what
    /// one finds that is being read.
    pub(super) fn may_have(&self, path: &str) -> bool {
        let standing = self.tree.as_ref();
        self.tree_job.is_some()
            || standing.is_some_and(|standing| standing.tree.find_path(path).is_some())
    }

    /// Whether the tree there lacks a new file that was `touched` and that the
    /// changes name. The file was away while Git listed what is there. Not asked
    /// while a tree is read, as that one can have it.
    pub(super) fn lacks_new_file(&self, touched: &Touched) -> bool {
        let (Some(read), Some(standing), None) = (&self.read, &self.tree, &self.tree_job) else {
            return false;
        };
        read.changes.files.iter().any(|file| {
            file.status == ChangeStatus::Untracked
                && touched.has(Path::new(&file.path))
                && standing.tree.find_file(&file.path).is_none()
        })
    }

    /// Have the tree that is being read, if one is, looked at for the new files
    /// that were `touched` meanwhile, once it is there.
    pub(super) fn look_in_tree_for(&mut self, touched: &Touched) {
        if let Some(job) = &mut self.tree_job {
            job.touched.merge(touched.clone());
        }
    }

    /// Whether the tree that is being read, or else the one there, has the files
    /// that these changes name. One that failed is tried again for any new ones.
    pub(super) fn has_tree_of(&self, newest: &Arc<WorktreeRead>) -> bool {
        if let Some(job) = &self.tree_job {
            WorktreeRead::same_files(&job.of, newest)
        } else if let Some(failed) = &self.failed_tree_of {
            WorktreeRead::same_changes(failed, newest)
        } else {
            let standing = self.tree.as_ref();
            standing.is_some_and(|standing| WorktreeRead::same_files(&standing.of, newest))
        }
    }

    /// The worktree is gone. If it comes back, its tree is read anew.
    fn forget_tree(&mut self) {
        (self.tree, self.tree_job, self.failed_tree_of) = (None, None, None);
        self.watched.tree_turn = Turn::with_git();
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
) -> (FilesMode, Option<String>, usize) {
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
            if file.is_none() && mode == FilesMode::Changed && has_changes {
                file = changes.files.first().map(|f| f.path.clone());
            }
            (mode, file, first_line)
        }
        OpenIntent::FirstVisit { carry } => {
            if !has_changes {
                let (file, line) = match carry {
                    Some((path, line)) if tree.has_live_file(&path) => (Some(path), line),
                    _ => (None, 0),
                };
                (FilesMode::AllFiles, file, line)
            } else {
                let carried = carry.and_then(|(path, line)| {
                    // Not asked of the tree, which can be older than the changes.
                    let changed_and_live = changes
                        .files
                        .iter()
                        .any(|f| f.path == path && f.status != ChangeStatus::Deleted);
                    changed_and_live.then_some((Some(path), line))
                });
                let (file, line) =
                    carried.unwrap_or_else(|| (changes.files.first().map(|f| f.path.clone()), 0));
                (FilesMode::Changed, file, line)
            }
        }
    }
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

        self.close_menu(cx);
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
        let (store_read, read_began, store_error, known_clean) = {
            let repos = self.repos.read(cx);
            let known_clean = repos
                .repo_state(&common)
                .and_then(|s| s.known.worktrees.iter().find(|wt| wt.top == top))
                .is_some_and(|wt| wt.counts_known && wt.changed_files == 0);
            (
                repos.worktree_read(&common, &top),
                repos.worktree_read_at(&common, &top),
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
        let watched = Watched::new(self.alloc_token());
        self.open = Some(Opened {
            common,
            top,
            mode,
            file,
            first_line,
            worktree_gone: false,
            pending_intent: Some(intent),
            user_picked_mode: false,
            user_picked_file: false,
            user_touched: false,
            read: store_read,
            read_began,
            tree: None,
            failed_tree_of: None,
            read_job: None,
            watched,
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
        self.follow_open(cx);
        self.start_watch();
        if self.changes_due(cx).is_some() {
            self.start_read_job(cx);
        }
        self.sync_from_repos(cx);
        self.sync_file(None, cx);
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

    /// Whether somebody types in the open file here, or has. Their steps, or the
    /// caret, would go with the view.
    fn is_typed_in(&self, cx: &App) -> bool {
        let file = self.file.read(cx);
        self.open.as_ref().is_some_and(|open| {
            let path = open.file.as_deref();
            path.is_some_and(|path| file.is_showing(&open.top, path)) && file.stays(cx)
        })
    }

    /// Synchronize [`File`] with the currently opened worktree, file, and
    /// error/empty states without disturbing unrelated worktree reads. A file
    /// that is open already is only read again if it may have `changed`. What
    /// somebody typed and has not saved stays, whatever is said of the file, and
    /// for an error, which says nothing of it, so does the view they typed in.
    pub(super) fn sync_file(&mut self, changed: Option<Instant>, cx: &mut Context<Self>) {
        self.capture_open_line(cx);
        let Some(open) = self.open.as_ref() else {
            self.file.update(cx, File::clear);
            return;
        };
        let path = open.file.as_deref();
        let is_unsaved = path.is_some_and(|path| holders::is_unsaved(&open.top, path, cx));
        if open.worktree_gone && !is_unsaved {
            self.file.update(cx, |file, cx| {
                file.show_message("This worktree is no longer there", cx);
            });
            return;
        }
        let error = open.store_error.as_deref().or(open.error.as_deref());
        if let Some(err) = error.filter(|_| !is_unsaved && !self.is_typed_in(cx)) {
            self.file.update(cx, |file, cx| file.show_message(err, cx));
            return;
        }
        if let Some(path) = path {
            let target = Target {
                worktree: open.top.clone(),
                path: path.to_owned(),
            };
            // Git can have been asked before the file was saved here.
            let is_known = holders::knows_last_save(&target, open.read_began, cx);
            if open.is_deleted() && !is_unsaved && is_known {
                self.file.update(cx, |file, cx| {
                    file.show_message("Deleted in this worktree", cx);
                });
                return;
            }
            let base = Base::of(path, open.read.as_ref().map(|read| &read.changes));
            let mode = match open.mode {
                FilesMode::Changed => Mode::Changed,
                FilesMode::AllFiles => Mode::Whole,
            };
            let next = open.next_file();
            self.file.update(cx, |file, cx| {
                file.set_git_asked(open.read_began);
                if file.is_showing(&open.top, path) {
                    file.set_mode(mode, cx);
                    if let Some(changed) = changed {
                        file.refresh(base, changed, cx);
                    }
                } else {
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
    /// or tree job. Clicking the already-open file quietly rereads it in place, or
    /// the changes if they say that it is deleted, as it can be back.
    pub(super) fn select_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.close_menu(cx);
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let same_file = open.file.as_deref() == Some(path.as_str());
        open.file = Some(path);
        if !same_file {
            open.first_line = 0;
        }
        open.user_picked_file = true;
        open.user_touched = true;
        if same_file && open.is_deleted() {
            open.watched.turn.changed(Instant::now());
            self.start_read_if_stale(cx);
        }
        self.sync_file(same_file.then(Instant::now), cx);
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
        self.sync_file(None, cx);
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
    /// the currently open worktree when the pane is shown/visible, the changes
    /// are due, and no read job is already running. If they are due later, ask
    /// again then.
    pub(super) fn start_read_if_stale(&mut self, cx: &mut Context<Self>) {
        if !self.shown || !self.visible.get() {
            return;
        }
        let is_reading = self.open.as_ref().is_some_and(Opened::is_reading);
        let Some(due) = self.changes_due(cx).filter(|_| !is_reading) else {
            return;
        };
        let wait = due.saturating_duration_since(Instant::now());
        if wait.is_zero() {
            self.start_read_job(cx);
        } else if let Some(open) = self.open.as_mut() {
            open.watched._next_read = Some(cx.spawn(async move |code, cx| {
                cx.background_executor().timer(wait).await;
                let _ = code.update(cx, Self::start_read_if_stale);
            }));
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
        // Before the thread looks at anything, so that no later change is missed.
        let began = Instant::now();
        let is_started = spawn_read_worker(
            token,
            common,
            top,
            ctx,
            Arc::clone(&cancel_flag),
            self.open_tx.clone(),
            #[cfg(test)]
            self.read_gate.clone(),
        );
        // Without a thread the next change or the next look tries again.
        if let Some(open) = self.open.as_mut()
            && is_started
            && open.watched.turn.begin(began)
        {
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
        let Some(open) = self.open.as_mut() else {
            return;
        };
        open.read_job = None;
        open.watched.turn.end(Instant::now());
        let is_behind = open.watched.turn.is_behind();
        let failed = matches!(
            answer.outcome,
            ReadOutcome::RepoError { .. } | ReadOutcome::WorktreeError { .. }
        );
        // What was written meanwhile may be why it failed. Then the next read
        // decides, unless that fails as well.
        let failed_before = std::mem::replace(&mut open.watched.read_failed, failed);
        let is_kept_back = failed && is_behind && !failed_before;

        let (accepted, listed, has_error) = self.repos.update(cx, |repos, cx| {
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
                ReadOutcome::RepoError { .. } if is_kept_back => (false, true),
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
                    let ok = !is_kept_back
                        && repos.apply_worktree_error(
                            None,
                            read_seq,
                            &common,
                            top.clone(),
                            Some(&repo),
                            error,
                        );
                    changed |= ok;
                    (changed, ok || is_kept_back)
                }
            };
            if changed {
                repos.rebuild_entries();
                cx.notify();
            }
            let listed = repos.has_worktree(&common, &top);
            let has_error = repos.open_worktree_error(&common, &top).is_some();
            (accepted, listed, has_error)
        });

        if !accepted && !listed {
            if let Some(open) = self.open.as_mut() {
                open.worktree_gone = true;
                open.forget_tree();
            }
        } else if is_behind || (!accepted && !has_error) {
            self.start_read_if_stale(cx);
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

        let (store_read, read_began, store_error, store_fresh, listed) = {
            let repos = self.repos.read(cx);
            (
                repos.worktree_read(&common, &top),
                repos.worktree_read_at(&common, &top),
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
            if read_advanced && let Some(new) = &store_read {
                open.keep_row_of_changes(new);
            }
            open.read = store_read.clone();
            if read_advanced {
                open.watched.read_failed = false;
                // Not asked later, as the store forgets it before the read.
                open.read_began = read_began;
            }
            open.store_error = store_error.clone();
            open.worktree_gone = !listed;
            let mut start = None;
            if open.worktree_gone {
                open.forget_tree();
            } else if let Some(newest) = store_read {
                if let Some(standing) = open.tree.as_mut() {
                    standing.count_as(&newest);
                }
                let due = open.tree_due(&newest);
                // The answer of a read that runs comes here again. Only the first
                // tree does not wait for it, if another read brought the changes.
                let is_read_first =
                    open.read_job.is_some() && (open.tree.is_some() || !store_fresh);
                start = due
                    .filter(|_| store_error.is_none() && !is_read_first)
                    .map(|due| (due, newest));
            }
            (read_advanced, start)
        };
        // Else the menu of a name comes back by itself when its button does, as
        // with the next change after a commit.
        if !self.has_menu(cx) {
            self.menu.leave_names();
        }

        if let Some((due, newest)) = start_for {
            let wait = due.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                self.start_tree_job(top, newest);
            } else if let Some(open) = self.open.as_mut() {
                open.watched._next_tree = Some(cx.spawn(async move |code, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = code.update(cx, Self::sync_from_repos);
                }));
            }
        }
        self.sync_file(read_advanced.then(Instant::now), cx);
        self.follow_open(cx);
    }

    fn start_tree_job(&mut self, top: PathBuf, of: Arc<WorktreeRead>) {
        let token = self.alloc_token();
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let cancel_flag = Arc::new(AtomicBool::new(false));
        // Before the thread looks at anything, so that no later change is missed.
        let began = Instant::now();
        let is_started = spawn_tree_worker(
            token,
            top,
            Arc::clone(&of),
            open.open_dirs.clone(),
            Arc::clone(&cancel_flag),
            self.open_tx.clone(),
            #[cfg(test)]
            self.tree_hook.clone(),
        );
        // Without a thread the next change or the next look tries again.
        if is_started && open.watched.tree_turn.begin(began) {
            open.tree_job = Some(TreeJob {
                token,
                of,
                dirs_rev: open.dirs_rev,
                snapshot_dirs: open.open_dirs.clone(),
                touched: Touched::default(),
                _cancel: CancelOnDrop(cancel_flag),
            });
        }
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

        // The marks on a tree are those of the changes it was read for. What is
        // decided beside it goes by the newest ones.
        let (newest, has_store_error) = {
            let Some(open) = self.open.as_mut() else {
                return;
            };
            open.watched.tree_turn.end(Instant::now());
            let repos = self.repos.read(cx);
            let has_error = repos.open_worktree_error(&open.common, &open.top).is_some();
            let newest = repos.worktree_read(&open.common, &open.top);
            (newest.unwrap_or_else(|| Arc::clone(&job.of)), has_error)
        };
        // Who types in a file has picked it.
        let is_typed_in = self.is_typed_in(cx);

        match answer {
            TreeAnswer::Ready { mut tree, .. } => {
                let (resolved_line_for_same_file, old_tree) = {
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
                    // Under Changed nothing is left to be shown.
                    if open.mode == FilesMode::Changed && newest.changes.files.is_empty() {
                        open.mode = FilesMode::AllFiles;
                        open.files_scroll.set_offset(point(px(0.0), px(0.0)));
                    }
                    let mut resolved_intent = false;
                    if let Some(intent) = open.pending_intent.take() {
                        resolved_intent = true;
                        let (mode, file, first_line) =
                            resolve_open_selection(intent, &newest.changes, &tree);
                        if !open.user_picked_mode {
                            open.mode = mode;
                        }
                        if !open.user_picked_file && !is_typed_in {
                            open.file = file;
                            open.first_line = first_line;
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
                        open.keep_row_of_tree(&tree);
                    }
                    let old_tree = open.tree.replace(TreeStanding { of: job.of, tree });
                    if open.lacks_new_file(&job.touched) {
                        open.watched.tree_turn.changed(Instant::now());
                    }
                    open.failed_tree_of = None;
                    open.error = None;
                    let has_moved =
                        resolved_intent && open.file == prev_file && open.first_line != prev_line;
                    (has_moved.then_some(open.first_line), old_tree)
                };
                // One with many files takes a while to go.
                cx.background_executor()
                    .spawn(async move { drop(old_tree) })
                    .detach();
                if let Some(line) = resolved_line_for_same_file {
                    self.file.update(cx, |file, cx| file.go_to_line(line, cx));
                }
                self.save_open_memory(cx);
            }
            TreeAnswer::Error { message, .. } => {
                let Some(open) = self.open.as_mut() else {
                    return;
                };
                if has_store_error {
                    // The next good read of the changes brings it.
                    open.watched.tree_turn.changed(Instant::now());
                } else {
                    let failed_before = open.failed_tree_of.replace(job.of).is_some();
                    // What came meanwhile may be why it failed. Then the next one
                    // decides, unless that fails as well.
                    if open.tree_due(&newest).is_none() || failed_before {
                        open.error = Some(message);
                    }
                }
            }
        }
        // Newer counts go on it, or the next one begins, and the file follows.
        // Where nobody looks, all of that waits for `wake`.
        self.sync_from_repos(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
