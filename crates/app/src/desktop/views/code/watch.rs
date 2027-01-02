//! What is written in the open worktree, followed while a person looks at it:
//! what the watch tells, and when the changes and the tree are to be read again.

use std::{collections::HashSet, path::Path, sync::Arc, time::Instant};

use agent_interface_code::{
    turn::Turn,
    watch::{Touched, Watch},
};
use gpui::{App, Context, Task};

use super::{Code, open::Opened, repositories::WorktreeRead, workers::spawn_watch_worker};

/// The watch on the open worktree, which pauses while nobody looks, and the
/// turns in which its changes and its tree are read.
pub(super) struct Watched {
    /// What comes with another one is of a worktree that was open before.
    token: u64,
    /// `None` until it has begun, and where nothing can be watched.
    watch: Option<Watch>,
    /// What was told while nobody looked, and when the last of it was.
    kept: Option<(Touched, Instant)>,
    /// The turns of the changes.
    pub(super) turn: Turn,
    pub(super) tree_turn: Turn,
    /// Asks at the end of a pause whether to read.
    pub(super) _next_read: Option<Task<()>>,
    pub(super) _next_tree: Option<Task<()>>,
    /// A read failed, told or not, and no good one came since, from here or
    /// from elsewhere.
    pub(super) read_failed: bool,
    /// Stands for the watch in a test.
    #[cfg(test)]
    pub(super) by_hand: Option<ByHand>,
}

#[cfg(test)]
pub(super) struct ByHand {
    pub(super) complete: bool,
    pub(super) active: bool,
}

impl Watched {
    pub(super) fn new(token: u64) -> Self {
        Self {
            token,
            watch: None,
            kept: None,
            turn: Turn::with_git(),
            tree_turn: Turn::with_git(),
            _next_read: None,
            _next_tree: None,
            read_failed: false,
            #[cfg(test)]
            by_hand: None,
        }
    }

    /// Whether every change is told. To be asked each time, as that can end
    /// without a call.
    fn is_complete(&self) -> bool {
        #[cfg(test)]
        if let Some(hand) = &self.by_hand {
            return hand.complete;
        }
        self.watch.as_ref().is_some_and(Watch::complete)
    }

    /// Write down why nothing can be watched, if that is so and new.
    fn log_refusal(&self) {
        #[cfg(target_os = "macos")]
        if let Some(why) = self.watch.as_ref().and_then(Watch::refused) {
            tracing::warn!(event = "code_worktree_not_watched", %why);
        }
    }

    fn set_active(&mut self, active: bool) {
        #[cfg(test)]
        if let Some(hand) = &mut self.by_hand {
            hand.active = active;
        }
        if let Some(watch) = &self.watch {
            watch.set_active(active);
        }
    }

    fn keep(&mut self, touched: Touched, at: Instant) {
        self.set_active(false);
        match &mut self.kept {
            Some((kept, newest)) => {
                kept.merge(touched);
                *newest = at.max(*newest);
            }
            None => self.kept = Some((touched, at)),
        }
    }
}

impl Opened {
    /// Whether the tree may be another one after this, though the changes name the
    /// same files. Git can have gone to another commit, and a file that came and
    /// went between two reads of the changes can have been there for the tree, or
    /// one that went and came back can have been away for it.
    fn alters_tree(&self, touched: &Touched) -> bool {
        if touched.git || touched.all {
            return true;
        }
        let changes = self.read.iter().flat_map(|read| &read.changes.files);
        let changed: HashSet<&str> = changes.map(|file| file.path.as_str()).collect();
        touched.paths.iter().any(|path| {
            let path = path.to_string_lossy();
            // The top folder stands for every file.
            path.is_empty() || (!changed.contains(&*path) && self.may_have(&path))
        }) || self.lacks_new_file(touched)
    }

    /// From when on the tree is to be read, or `None` if the one there can stay.
    /// Every read of it begins with this. `newest` is what the store has.
    pub(super) fn tree_due(&mut self, newest: &Arc<WorktreeRead>) -> Option<Instant> {
        if !self.has_tree_of(newest) {
            self.watched.tree_turn.changed(Instant::now());
        }
        self.watched.tree_turn.due()
    }
}

impl Code {
    /// Watch the worktree that was just opened. Where that cannot be, nobody
    /// tells of changes, and they are found as without a watch.
    pub(super) fn start_watch(&self) {
        #[cfg(test)]
        if !self.watches {
            return;
        }
        if let Some(open) = &self.open {
            spawn_watch_worker(
                open.watched.token,
                open.common.clone(),
                open.top.clone(),
                self.open_tx.clone(),
            );
        }
    }

    pub(super) fn watch_started(&mut self, token: u64, watch: Watch) {
        let open = self.open.as_mut();
        if let Some(open) = open.filter(|open| open.watched.token == token) {
            open.watched.watch = Some(watch);
            open.watched.log_refusal();
        }
    }

    /// The watch told at `at` what has changed.
    pub(super) fn touched(
        &mut self,
        token: u64,
        touched: Touched,
        at: Instant,
        cx: &mut Context<Self>,
    ) {
        let is_seen = self.shown && self.visible.get();
        let open = self.open.as_mut();
        let Some(open) = open.filter(|open| open.watched.token == token) else {
            return;
        };
        open.watched.log_refusal();
        // Also while nobody looks: a read can still be under way, and if it
        // fails this says why.
        open.watched.turn.changed(at);
        if open.alters_tree(&touched) {
            open.watched.tree_turn.changed(at);
        } else {
            open.look_in_tree_for(&touched);
        }
        if is_seen {
            self.follow(&touched, at, cx);
        } else {
            open.watched.keep(touched, at);
        }
    }

    /// Go on watching now that somebody looks again, and catch up.
    pub(super) fn go_on_watching(&mut self, cx: &mut Context<Self>) {
        if !self.shown || !self.visible.get() {
            return;
        }
        let Some(open) = self.open.as_mut() else {
            return;
        };
        open.watched.set_active(true);
        if let Some((touched, at)) = open.watched.kept.take() {
            self.follow(&touched, at, cx);
        }
    }

    /// Read again what has changed. An open file that is not among the changes
    /// yet waits for them: what it is compared with is only known then, and its
    /// view would be replaced twice.
    fn follow(&mut self, touched: &Touched, at: Instant, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let is_file = open.file.as_deref().is_some_and(|path| {
            let mut changes = open.read.iter().flat_map(|read| &read.changes.files);
            touched.has(Path::new(path)) && changes.any(|file| file.path == path)
        });
        if is_file {
            self.sync_file(Some(at), cx);
        }
        self.start_read_if_stale(cx);
        // A tree that is to be read begins with the answer. None comes if another
        // pane has read the changes already.
        let is_reading = self.open.as_ref().is_some_and(Opened::is_reading);
        if !is_reading && self.changes_due(cx).is_none() {
            self.sync_from_repos(cx);
        }
    }

    /// From when on the changes of the open worktree are to be read, or `None`
    /// if what is there can stay. Every read of them begins with this.
    pub(super) fn changes_due(&mut self, cx: &App) -> Option<Instant> {
        let open = self.open.as_mut()?;
        let repos = self.repos.read(cx);
        let read_at = repos.worktree_read_at(&open.common, &open.top);
        // Another pane, or the scan, may have read them meanwhile.
        if let Some(read_at) = read_at {
            open.watched.turn.seen_from(read_at);
        }
        if open.watched.turn.is_behind() {
            return open.watched.turn.due();
        }
        // Then it does not matter how old they are. An error is tried again. A
        // Mac may tell of a file that a program keeps open only once it is closed.
        let is_told = !cfg!(target_os = "macos")
            && open.watched.is_complete()
            && read_at.is_some()
            && repos.open_worktree_error(&open.common, &open.top).is_none();
        let stays = is_told || repos.worktree_is_fresh(&open.common, &open.top);
        (!stays).then(Instant::now)
    }
}

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests;
