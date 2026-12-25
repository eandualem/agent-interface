//! What another program wrote into a file that had just given way to a saved one. It
//! stands nowhere else, and only a look through that file finds it.
//!
//! All looks run here, one after the other, on a thread of their own. What one finds is
//! kept in the store before the next one begins, and nothing breaks that off. Nothing
//! here waits for the thread of the interface, which waits for this one when the app
//! ends. It is only told what came of it.
//!
//! Nobody has to know when the last look is due. A [`Ticket`] goes with what is known of
//! a file, and with each save until that has run, and when it is dropped one more look
//! is asked for, which is the last.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    io, mem,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

use agent_interface_code_text::unsaved::{Look, Reading};
use futures::channel::mpsc;

use super::{
    now,
    store::{Kept, Store, Whose},
};
use crate::desktop::views::code::file::Target;

pub(super) struct Looks {
    queue: Arc<Queue>,
}

/// Something was found for this file, and this came of keeping it.
#[derive(Debug)]
pub(super) struct Told {
    pub(super) target: Target,
    pub(super) result: io::Result<Kept>,
    /// What was kept of it before and is all in there. It is deleted, or was to be.
    pub(super) before: Option<Kept>,
}

/// See the head of this file.
pub(super) struct Ticket {
    queue: Arc<Queue>,
    number: u64,
}

impl Looks {
    /// Also gives what is told. Nobody has to listen.
    pub(super) fn new() -> io::Result<(Self, mpsc::UnboundedReceiver<Told>)> {
        let queue = Arc::new(Queue::default());
        let (tell, told) = mpsc::unbounded();
        let looking = queue.clone();
        thread::Builder::new()
            .name("code-looks".to_owned())
            .spawn(move || run_looks(&looking, &tell))?;
        Ok((Self { queue }, told))
    }

    /// Have `look` run for this file from now on when that is asked for. What it finds
    /// goes into this store.
    pub(super) fn ticket(&self, target: Target, look: Look, store: Arc<Store>) -> Ticket {
        let mut state = self.queue.lock();
        state.last += 1;
        let number = state.last;
        let entry = Entry {
            target,
            look,
            store,
            is_over: false,
            past: Past::default(),
        };
        state.entries.insert(number, entry);
        Ticket {
            queue: self.queue.clone(),
            number,
        }
    }

    /// Look once more for this file, after a look that runs. Nothing follows where no
    /// file has given way.
    pub(super) fn ask(&self, target: &Target) {
        self.ask_where(|entry| entry.target == *target);
    }

    /// The same for all files.
    pub(super) fn ask_all(&self) {
        self.ask_where(|_| true);
    }

    fn ask_where(&self, is_meant: impl Fn(&Entry) -> bool) {
        let mut state = self.queue.lock();
        let entries = state.entries.iter();
        let meant = entries.filter(|(_, entry)| is_meant(entry));
        let meant: Vec<u64> = meant.map(|(number, _)| *number).collect();
        for number in meant {
            state.ask(number);
        }
        drop(state);
        self.queue.changed.notify_all();
    }

    /// Wait until no look runs or is asked for, but not longer than this. Returns
    /// `false` if one still is.
    pub(super) fn wait(&self, at_most: Duration) -> bool {
        let changed = &self.queue.changed;
        let (state, _) = changed
            .wait_timeout_while(self.queue.lock(), at_most, |state| !state.is_idle())
            .unwrap_or_else(PoisonError::into_inner);
        state.is_idle()
    }
}

impl Drop for Looks {
    /// The thread runs what was asked for and ends.
    fn drop(&mut self) {
        self.queue.lock().is_closed = true;
        self.queue.changed.notify_all();
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut state = self.queue.lock();
        if let Some(entry) = state.entries.get_mut(&self.number) {
            entry.is_over = true;
        }
        state.ask(self.number);
        drop(state);
        self.queue.changed.notify_all();
    }
}

// ----------------------------------------------------------------- The thread

#[derive(Default)]
struct Queue {
    state: Mutex<State>,
    changed: Condvar,
}

/// Locked only to move values, never while a file is read or written.
#[derive(Default)]
struct State {
    /// By the number of their tickets.
    entries: HashMap<u64, Entry>,
    /// The number given last.
    last: u64,
    /// The first one is next. Each stands here once at most.
    asked: VecDeque<u64>,
    is_looking: bool,
    is_closed: bool,
}

#[derive(Clone)]
struct Entry {
    target: Target,
    look: Look,
    store: Arc<Store>,
    /// The ticket is gone, so the look that is asked for is the last one.
    is_over: bool,
    past: Past,
}

/// What came of the looks before.
#[derive(Clone, Default)]
struct Past {
    /// That something could not be kept was said, and nothing was kept since.
    is_told: bool,
    /// What was kept last of each file that gave way.
    kept: BTreeMap<Reading, Kept>,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn is_idle(&self) -> bool {
        self.asked.is_empty() && !self.is_looking
    }

    fn ask(&mut self, number: u64) {
        if !self.asked.contains(&number) {
            self.asked.push_back(number);
        }
    }
}

fn run_looks(queue: &Queue, tell: &mpsc::UnboundedSender<Told>) {
    loop {
        let is_early = |state: &mut State| state.asked.is_empty() && !state.is_closed;
        let mut state = queue
            .changed
            .wait_while(queue.lock(), is_early)
            .unwrap_or_else(PoisonError::into_inner);
        let Some(number) = state.asked.pop_front() else {
            return;
        };
        let Some(mut entry) = state.entries.get(&number).cloned() else {
            continue;
        };
        state.is_looking = true;
        drop(state);
        entry.look_through(tell);

        let mut state = queue.lock();
        state.is_looking = false;
        let is_last = !state.asked.contains(&number);
        let over = match state.entries.get_mut(&number) {
            Some(known) if known.is_over && is_last => state.entries.remove(&number),
            Some(known) => {
                known.past = mem::take(&mut entry.past);
                None
            }
            None => None,
        };
        drop(state);
        // The files that gave way are closed with the last of these.
        drop((entry, over));
        queue.changed.notify_all();
    }
}

impl Entry {
    /// Keep all that is found. A program that has only written on has all in there that
    /// was kept of the same file before, and that goes. If it has begun anew, that is
    /// nowhere else and stays. What cannot be kept is found again by the next look, and
    /// said once.
    fn look_through(&mut self, tell: &mpsc::UnboundedSender<Told>) {
        for found in self.look.clone().run() {
            let whose = match found.is_cut() {
                true => Whose::StartOfTheirs,
                false => Whose::Theirs,
            };
            let target = self.target.clone();
            let result = self.store.keep(&target, whose, now(), found.bytes());
            let was_told = mem::replace(&mut self.past.is_told, result.is_err());
            if let Err(error) = &result {
                if !was_told || self.is_over {
                    tracing::warn!(event = "code_late_not_kept", error_kind = ?error.kind(), "What another program wrote into a file that was replaced could not be kept");
                }
                if was_told || self.is_over {
                    continue;
                }
            }
            let mut before = None;
            if let (Ok(kept), Some(of)) = (&result, found.of()) {
                before = self.past.kept.insert(of, kept.clone());
                before.take_if(|_| !found.goes_on());
                found.stored();
            }
            // Not before the new one is on the disk.
            if let Some(Err(error)) = before.as_ref().map(|before| self.store.forget(before)) {
                tracing::warn!(event = "code_kept_not_deleted", error_kind = ?error.kind(), "A kept text was not deleted");
            }
            let told = Told {
                target,
                result,
                before,
            };
            // The app can be about to end.
            let _ = tell.unbounded_send(told);
        }
    }
}

#[cfg(test)]
mod tests;
