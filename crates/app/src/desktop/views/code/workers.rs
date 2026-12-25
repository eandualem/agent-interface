//! The two threads that read an open worktree: one its changes, and its
//! repository first if that has moved on, the other its tree. A third has it
//! watched. They only read, and send what they found to the pane that began them.

#[cfg(test)]
use std::path::Path;
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use agent_interface_code::{
    Until,
    changes::{self, ChangeStatus, ChangesError, MergeBaseCache},
    place,
    repository::{self, RepoStamp, Repository},
    tree::{self, FileTree},
    watch::{Touched, Watch},
};
use futures::channel::mpsc;

use super::repositories::{WorktreeRead, repo_error_message, repo_name_fallback};

pub(super) struct OpenReadContext {
    pub(super) repo: Option<Arc<Repository>>,
    pub(super) stamp: Option<RepoStamp>,
    pub(super) merge_base_cache: Arc<MergeBaseCache>,
    pub(super) read_seq: Arc<AtomicU64>,
}

pub(super) enum ReadOutcome {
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
        /// The changes hold everything from before this.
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
    pub(super) token: u64,
    pub(super) outcome: ReadOutcome,
}

pub(super) enum TreeAnswer {
    Ready { token: u64, tree: FileTree },
    Error { token: u64, message: String },
}

pub(super) enum OpenEvent {
    Read(ReadAnswer),
    Tree(TreeAnswer),
    Watching {
        token: u64,
        watch: Watch,
    },
    /// The watch told of a change, at this time.
    Touched {
        token: u64,
        touched: Touched,
        at: Instant,
    },
}

#[cfg(test)]
pub(super) type ReadGate = Arc<dyn Fn(&Path) + Send + Sync>;
#[cfg(test)]
pub(super) type TreeHook = Arc<dyn Fn(&Path) -> Option<String> + Send + Sync>;

/// Says whether the thread is there. If not, no answer comes.
pub(super) fn spawn_read_worker(
    token: u64,
    common: PathBuf,
    top: PathBuf,
    ctx: OpenReadContext,
    cancel: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<OpenEvent>,
    #[cfg(test)] gate: Option<ReadGate>,
) -> bool {
    let thread = std::thread::Builder::new()
        .name(format!("code-read-{token}"))
        .spawn(move || {
            if cancel.load(Ordering::Acquire) {
                return;
            }
            // Not later: the changes are read against what the repository was now.
            let read_at = Instant::now();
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
            #[cfg(test)]
            if let Some(gate) = &gate {
                gate(&top);
            }
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let until = Until::with_cancel(Instant::now() + changes::TIMEOUT, Arc::clone(&cancel));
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
                    let outcome = if err == ChangesError::MissingWorktree {
                        // It went just now. What is new in the repository can wait for
                        // the next read of that.
                        ReadOutcome::FolderGone {
                            read_seq,
                            repo: Some(repo),
                        }
                    } else {
                        ReadOutcome::WorktreeError {
                            repo_update,
                            read_seq,
                            repo,
                            error: err.to_string(),
                        }
                    };
                    let _ = tx.unbounded_send(OpenEvent::Read(ReadAnswer { token, outcome }));
                }
            }
        });
    thread.is_ok()
}

/// Have a worktree watched. Finding it touches the disk, so that takes a thread.
/// Where it is not found any more everything counts as changed, so that a read
/// says what became of it, also if the last one was a moment ago.
pub(super) fn spawn_watch_worker(
    token: u64,
    common: PathBuf,
    top: PathBuf,
    tx: mpsc::UnboundedSender<OpenEvent>,
) {
    let _ = std::thread::Builder::new()
        .name(format!("code-watch-{token}"))
        .spawn(move || {
            let Some(place) = place::find(&top).filter(|p| p.common == common && p.top == top)
            else {
                let touched = Touched {
                    all: true,
                    ..Touched::default()
                };
                let at = Instant::now();
                let _ = tx.unbounded_send(OpenEvent::Touched { token, touched, at });
                return;
            };
            let tell = tx.clone();
            let watch = Watch::start(&place, move |touched| {
                let at = Instant::now();
                let _ = tell.unbounded_send(OpenEvent::Touched { token, touched, at });
            });
            let _ = tx.unbounded_send(OpenEvent::Watching { token, watch });
        });
}

/// Says whether the thread is there. If not, no answer comes.
pub(super) fn spawn_tree_worker(
    token: u64,
    top: PathBuf,
    of: Arc<WorktreeRead>,
    open_dirs: BTreeSet<String>,
    cancel: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<OpenEvent>,
    #[cfg(test)] hook: Option<TreeHook>,
) -> bool {
    let thread = std::thread::Builder::new()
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
    thread.is_ok()
}
