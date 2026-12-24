//! What one `Watch` shares with the thread that reads events and with its own
//! thread, which asks Git: the changes to tell, and the questions still open.

use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
    path::PathBuf,
    sync::{
        Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use super::{MOST, Touched, records::Records};
use crate::{Until, place::Place};

/// The time from a first change to the call that tells it, and between calls.
pub(super) const PAUSE: Duration = Duration::from_millis(40);
/// Longer than any `Watch` lives: it is ended, it does not run out.
const NEVER: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

/// Wakes the thread that tells. It is rung with the desk held, so it must
/// neither wait nor ask for the desk.
pub(super) type Bell = Box<dyn Fn() + Send>;

pub(super) struct Shared {
    pub(super) place: Place,
    /// Ends the questions to Git with the `Watch`.
    pub(super) until: Until,
    changed: Mutex<Box<dyn Fn(Touched) + Send>>,
    complete: AtomicBool,
    desk: Mutex<Desk>,
    woken: Condvar,
}

pub(super) struct Desk {
    active: bool,
    ended: bool,
    /// Whether the thread that asks Git runs, and whether it is to begin again
    /// where it would end.
    running: bool,
    again: bool,
    /// Nothing more is heard: the thread that reads events is gone, or a folder
    /// it hears of.
    cut: bool,
    bell: Option<Bell>,
    /// Whether every folder was gone through once. Nothing is told before.
    covered: bool,
    /// The earliest time of the next call.
    next: Instant,
    pub(super) out: Touched,
    pub(super) work: Work,
    pub(super) records: Records,
    /// The names Git was asked about, and whether it ignores them. In order,
    /// so that everything below a folder stands together.
    ignored: BTreeMap<PathBuf, bool>,
    /// Counts the times those answers were thrown away.
    answers: u64,
}

/// What Git has to be asked before more can be told.
#[derive(Debug, Default)]
pub(super) struct Work {
    /// Go through all folders of the worktree.
    pub(super) anew: bool,
    /// Go through Git's own folders.
    pub(super) git: bool,
    /// The index changed: a file in an ignored folder may be tracked now.
    pub(super) index: bool,
    /// Folders that were made or moved here.
    pub(super) folders: BTreeSet<PathBuf>,
    /// Files that changed and may be ignored.
    pub(super) names: BTreeSet<PathBuf>,
    /// Folders that went and were not watched. They may have been ignored.
    pub(super) gone: BTreeSet<PathBuf>,
    answers: u64,
}

impl Touched {
    fn is_empty(&self) -> bool {
        !self.all && !self.git && self.paths.is_empty()
    }
}

impl Work {
    fn all() -> Self {
        Self {
            anew: true,
            git: true,
            ..Self::default()
        }
    }

    fn is_empty(&self) -> bool {
        !self.anew
            && !self.git
            && !self.index
            && self.folders.is_empty()
            && self.names.is_empty()
            && self.gone.is_empty()
    }
}

impl Desk {
    pub(super) fn is_active(&self) -> bool {
        self.active && !self.ended
    }

    pub(super) fn has_ended(&self) -> bool {
        self.ended
    }

    fn has_work(&self) -> bool {
        self.active && !self.work.is_empty()
    }

    fn ring(&self) {
        if let Some(bell) = &self.bell {
            bell();
        }
    }

    /// The file at `path` was written, made, deleted or renamed.
    pub(super) fn file(&mut self, path: PathBuf) {
        if self.out.all {
            return;
        }
        match self.ignored.get(&path) {
            Some(true) => {}
            Some(false) => self.out.add(path),
            None if self.work.names.len() < MOST => {
                self.work.names.insert(path);
            }
            None => {
                self.work.names.clear();
                self.out.lose();
            }
        }
    }

    /// A folder was made at `path` or moved there, or has to be judged again.
    /// False if there are too many to name, and all have to be gone through.
    pub(super) fn folder(&mut self, path: PathBuf) -> bool {
        if self.work.folders.len() < MOST {
            // The rules in a folder that stood there before went with it.
            let known = self.ignored.range(path.clone()..).map(|(name, _)| name);
            let below = known.take_while(|name| name.starts_with(&path));
            for name in below.cloned().collect::<Vec<_>>() {
                self.ignored.remove(&name);
            }
            self.work.folders.insert(path);
            true
        } else {
            self.forget_answers();
            self.work.folders.clear();
            self.work.anew = true;
            false
        }
    }

    /// A folder that was not watched was deleted or moved away.
    #[cfg(target_os = "linux")]
    pub(super) fn folder_gone(&mut self, path: PathBuf) {
        if self.out.all {
            return;
        }
        if self.work.gone.len() < MOST {
            self.work.gone.insert(path);
        } else {
            self.work.gone.clear();
            self.out.lose();
        }
    }

    pub(super) fn rules_changed(&mut self) {
        self.forget_answers();
        self.out.git = true;
        self.work.anew = true;
    }

    pub(super) fn index_changed(&mut self) {
        self.forget_answers();
        self.out.git = true;
        self.work.index = true;
    }

    pub(super) fn records_changed(&mut self) {
        self.out.git = true;
        self.work.git = true;
    }

    /// Events were lost.
    pub(super) fn lost(&mut self) {
        self.forget_answers();
        self.out.lose();
        self.work = Work::all();
    }

    /// Go through everything with `work`, whatever Git has said so far.
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn begin_anew(&mut self, work: &mut Work) {
        self.forget_answers();
        work.answers = self.answers;
        work.anew = true;
    }

    fn forget_answers(&mut self) {
        self.ignored.clear();
        self.answers += 1;
    }

    /// Keep what Git said of the names in `work`, unless the rules or the index
    /// have changed since that work was taken, or a folder above a name has come.
    /// Says whether the answers still hold.
    pub(super) fn answered(&mut self, work: &Work, ignored: impl Fn(&PathBuf) -> bool) -> bool {
        if self.answers != work.answers {
            return false;
        }
        if self.ignored.len() + work.names.len() > 4 * MOST {
            self.ignored.clear();
        }
        let come = &self.work.folders;
        for name in &work.names {
            if !name.ancestors().any(|above| come.contains(above)) {
                self.ignored.insert(name.clone(), ignored(name));
            }
        }
        true
    }
}

impl Shared {
    pub(super) fn new(place: Place, changed: Box<dyn Fn(Touched) + Send>) -> Self {
        let now = Instant::now();
        Self {
            place,
            until: Until::new(now + NEVER),
            changed: Mutex::new(changed),
            complete: AtomicBool::new(false),
            desk: Mutex::new(Desk {
                active: false,
                ended: false,
                running: false,
                again: false,
                cut: false,
                bell: None,
                covered: false,
                next: now,
                out: Touched::default(),
                work: Work::default(),
                records: Records::default(),
                ignored: BTreeMap::new(),
                answers: 0,
            }),
            woken: Condvar::new(),
        }
    }

    pub(super) fn desk(&self) -> MutexGuard<'_, Desk> {
        lock(&self.desk)
    }

    pub(super) fn complete(&self) -> bool {
        self.complete.load(Ordering::Acquire)
    }

    pub(super) fn set_complete(&self, complete: bool) {
        self.complete.store(complete, Ordering::Release);
    }

    /// Whether the caller has to start the thread that asks Git.
    pub(super) fn set_active(&self, active: bool) -> bool {
        let mut desk = self.desk();
        desk.active = active;
        let mut start = false;
        if active && !self.complete() {
            if desk.covered {
                desk.work.anew = true;
                desk.work.git = true;
            }
            start = !mem::replace(&mut desk.running, true);
            desk.again = !start;
        }
        self.woken.notify_all();
        desk.ring();
        start
    }

    pub(super) fn end(&self) {
        self.until.cancel();
        let mut desk = self.desk();
        desk.ended = true;
        self.woken.notify_all();
        desk.ring();
    }

    /// The thread that reads events serves this `Watch` from here on.
    pub(super) fn joined(&self, bell: Bell) {
        let mut desk = self.desk();
        desk.again = false;
        desk.cut = false;
        desk.bell = Some(bell);
        desk.covered = false;
        // Another worktree may stand there now, with rules of its own.
        desk.forget_answers();
        // The first call says `all`, so nothing has to be named before it.
        desk.out.lose();
        desk.work = Work::all();
        if desk.ended {
            // It ended with no bell to ring, and has to be let go of.
            desk.ring();
        }
    }

    /// Nothing more is heard. Nor is anything told until all was gone through
    /// anew, as what is asked now may be of something that is there no more.
    pub(super) fn cut(&self) {
        let mut desk = self.desk();
        desk.cut = true;
        desk.covered = false;
        self.set_complete(false);
        self.woken.notify_all();
    }

    /// Say whether every change is told from here on. If nothing is heard any
    /// more, that stands.
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn settle(&self, complete: bool) {
        let desk = self.desk();
        if !desk.cut {
            self.set_complete(complete);
        }
    }

    /// Nothing can be watched now, so everything counts as changed. This is told
    /// by the next `tell`, which has to come before the thread leaves.
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn give_up(&self) {
        let mut desk = self.desk();
        self.set_complete(false);
        desk.covered = true;
        desk.out.lose();
    }

    /// Whether the thread that asks Git has to end. If not, it begins again.
    pub(super) fn leave(&self) -> bool {
        let mut desk = self.desk();
        desk.bell = None;
        desk.covered = false;
        desk.running = mem::take(&mut desk.again) && !desk.ended;
        !desk.running
    }

    /// Wait for the next questions to Git. None when there will be no more.
    pub(super) fn next_work(&self) -> Option<Work> {
        let mut desk = self.desk();
        loop {
            if desk.ended || desk.cut {
                return None;
            }
            if desk.has_work() {
                let mut work = mem::take(&mut desk.work);
                work.answers = desk.answers;
                return Some(work);
            }
            desk = self
                .woken
                .wait(desk)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Wake the thread that asks Git if there is something to ask.
    pub(super) fn nudge(&self) {
        if self.desk().has_work() {
            self.woken.notify_all();
        }
    }

    /// The questions of one `Work` are answered, and `learned` came of them.
    pub(super) fn finish(&self, learned: Touched) {
        let mut desk = self.desk();
        if desk.cut {
            return;
        }
        desk.covered = true;
        desk.out.merge(learned);
        if !desk.out.is_empty() {
            desk.ring();
        }
    }

    /// Tell what has changed, if anything has. The time to come back at is
    /// given when it is too early.
    pub(super) fn tell(&self) -> Option<Instant> {
        let touched = {
            let mut desk = self.desk();
            if !desk.is_active() || !desk.covered || desk.out.is_empty() {
                return None;
            }
            if Instant::now() < desk.next {
                return Some(desk.next);
            }
            mem::take(&mut desk.out)
        };
        lock(&self.changed)(touched);
        self.desk().next = Instant::now() + PAUSE;
        None
    }
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
