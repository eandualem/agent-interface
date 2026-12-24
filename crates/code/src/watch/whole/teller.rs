//! The thread that tells. It lets what was heard gather for a moment and then
//! hands it on, so that Git, which is asked on another thread, holds up no call.

use std::{
    io,
    sync::{Arc, Condvar, Mutex, PoisonError},
    thread::{self, JoinHandle},
    time::Instant,
};

use super::ear::Ear;
use crate::watch::desk::{PAUSE, Shared, lock};

/// Wakes the thread that tells. What it is rung for stands until that thread has
/// seen it, so no ring is lost while it is busy. It may be rung with the desk or
/// the ear held, as neither is asked for here.
#[derive(Default)]
pub(super) struct Bell {
    rung: Mutex<Rung>,
    woken: Condvar,
}

#[derive(Default)]
struct Rung {
    /// When what was heard has gathered long enough.
    gathered: Option<Instant>,
    /// When there may be something to tell.
    tell: Option<Instant>,
    ended: bool,
}

/// What the thread that tells was woken for.
enum Woken {
    /// To take what was heard, and tell.
    Take,
    Tell,
    End,
}

impl Bell {
    /// Something was heard. What follows at once is told with it.
    pub(super) fn heard(&self) {
        let mut rung = lock(&self.rung);
        if rung.gathered.is_none() {
            rung.gathered = Some(Instant::now() + PAUSE);
            self.woken.notify_all();
        }
    }

    /// See at this time whether there is something to tell.
    pub(super) fn tell(&self, at: Instant) {
        let mut rung = lock(&self.rung);
        rung.tell = Some(rung.tell.map_or(at, |sooner| sooner.min(at)));
        self.woken.notify_all();
    }

    fn end(&self) {
        lock(&self.rung).ended = true;
        self.woken.notify_all();
    }

    fn wait(&self) -> Woken {
        let mut rung = lock(&self.rung);
        loop {
            if rung.ended {
                return Woken::End;
            }
            let now = Instant::now();
            let tell = rung.tell.take_if(|at| *at <= now).is_some();
            if rung.gathered.take_if(|at| *at <= now).is_some() {
                return Woken::Take;
            }
            if tell {
                return Woken::Tell;
            }
            rung = match rung.gathered.into_iter().chain(rung.tell).min() {
                None => self
                    .woken
                    .wait(rung)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(at) => {
                    let waited = self.woken.wait_timeout(rung, at - now);
                    waited.unwrap_or_else(PoisonError::into_inner).0
                }
            };
        }
    }
}

/// The thread, which ends when this is dropped.
pub(super) struct Teller {
    bell: Arc<Bell>,
    thread: Option<JoinHandle<()>>,
}

impl Teller {
    pub(super) fn start(
        shared: &Arc<Shared>,
        ear: &Arc<Ear>,
        bell: &Arc<Bell>,
    ) -> io::Result<Self> {
        let (shared, ear, rung) = (Arc::clone(shared), Arc::clone(ear), Arc::clone(bell));
        let thread = thread::Builder::new()
            .name("code-watch".into())
            .spawn(move || serve(&shared, &ear, &rung))?;
        Ok(Self {
            bell: Arc::clone(bell),
            thread: Some(thread),
        })
    }
}

impl Drop for Teller {
    /// Waits for a call that is under way, so nobody may hold the desk here.
    fn drop(&mut self) {
        self.bell.end();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(shared: &Shared, ear: &Ear, bell: &Bell) {
    loop {
        let noted = match bell.wait() {
            Woken::Take => Some(ear.take()),
            Woken::Tell => None,
            Woken::End => return,
        };
        let has_lost_root = match &noted {
            Some(noted) => noted.root,
            None => ear.has_lost_root(),
        };
        // Before anything is told, as that would be of a worktree nobody hears.
        // Whatever else was heard, all of it is gone through anew.
        if has_lost_root {
            shared.cut();
            continue;
        }
        if let Some(noted) = noted {
            noted.lay_on(&mut shared.desk());
            shared.nudge();
        }
        if let Some(at) = shared.tell() {
            bell.tell(at);
        }
    }
}
