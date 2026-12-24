//! The watch on a system that tells of everything below a folder, as macOS does.
//!
//! Each `Watch` has a stream of its own. What the stream says is noted by
//! [`ear`], told after a moment by the thread of [`teller`], and Git is asked
//! about the rest by [`judge`], on the thread whose life is in here. [`system`]
//! has what is under all of it, so that a test can be the system.
//!
//! The locks are taken in this order: the seat, the desk, the ear, the bell. None
//! is held while Git is asked or a stream starts or ends.

mod ear;
mod judge;
mod system;
mod teller;
#[cfg(all(test, target_os = "linux"))]
mod tests;

use std::{
    fs::{self, FileType},
    io, mem,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::Instant,
};

use super::{
    Touched,
    desk::{Shared, lock},
};
use crate::place::{self, Place};
use ear::Ear;
use judge::Judge;
pub(super) use system::{Event, MOST_EXCLUDED, System, Told};
use system::{Seat, Streams};
use teller::{Bell, Teller};

/// Watches one worktree until it is dropped.
///
/// The first call comes once everything is heard, and has `all` set. From then
/// on each change is followed by a call that comes after it, so a read begun on
/// that call sees the change. Calls are at least 40 ms apart, and changes that
/// go on without a pause do not hold them back.
///
/// A file that is written and kept open may be told only when it is closed.
pub struct Watch {
    pub(super) shared: Arc<Shared>,
    life: Arc<Life>,
}

/// What a `Watch` shares with its thread.
struct Life {
    shared: Arc<Shared>,
    system: Arc<System>,
    /// Taken out by whoever comes first: a start that failed, or the end.
    seat: Mutex<Option<Seat>>,
    refusal: Mutex<Refusal>,
}

/// That nothing could be watched, until it can be again.
#[derive(Default)]
struct Refusal {
    /// Until somebody has asked.
    why: Option<String>,
    told: bool,
}

impl Watch {
    /// Watch the worktree at `place` through `system`.
    pub(super) fn start_in(
        system: &Arc<System>,
        place: &Place,
        changed: impl Fn(Touched) + Send + 'static,
    ) -> Self {
        let shared = Arc::new(Shared::new(place.clone(), Box::new(changed)));
        let life = Life {
            shared: Arc::clone(&shared),
            system: Arc::clone(system),
            seat: Mutex::default(),
            refusal: Mutex::default(),
        };
        let watch = Self {
            shared,
            life: Arc::new(life),
        };
        watch.set_active(true);
        watch
    }

    /// Whether every change is told. If not, the caller has to look by itself:
    /// the first look at the worktree has not ended, the system refuses, or the
    /// worktree is gone. Setting it active tries once more.
    pub fn complete(&self) -> bool {
        self.shared.complete()
    }

    /// Why nothing can be watched. This is there before the call that says so,
    /// and is given once.
    pub fn refused(&self) -> Option<String> {
        lock(&self.life.refusal).why.take()
    }

    /// Pause, or go on. A paused `Watch` calls nobody; what changed meanwhile is
    /// told when it goes on.
    pub fn set_active(&self, active: bool) {
        if !self.shared.set_active(active) {
            return;
        }
        let life = Arc::clone(&self.life);
        let started = thread::Builder::new()
            .name("code-watch git".into())
            .spawn(move || life.run());
        if started.is_err() {
            self.shared.leave();
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.shared.end();
        self.life.give_seat_back();
    }
}

impl Life {
    /// The life of the thread that asks Git.
    fn run(&self) {
        loop {
            if let Err(why) = self.follow() {
                self.give_up(&why);
            }
            if self.shared.leave() {
                return;
            }
        }
    }

    /// Watch until the `Watch` ends. Where a folder a stream begins at went, all
    /// begins anew, and fails if the worktree is there no more.
    fn follow(&self) -> io::Result<()> {
        while self.take_seat()? {
            self.listen()?;
        }
        Ok(())
    }

    fn listen(&self) -> io::Result<()> {
        let shared = &self.shared;
        let bell = Arc::new(Bell::default());
        let ear = Arc::new(Ear::new(Arc::clone(shared), Arc::clone(&bell)));
        let ring = Arc::clone(&bell);
        shared.joined(Box::new(move || ring.tell(Instant::now())));
        is_there(&shared.place)?;
        let _teller = Teller::start(shared, &ear, &bell)?;
        // It runs before Git is asked, so nothing that happens meanwhile is lost.
        let streams = Streams::start(&self.system, &ear, &shared.place)?;
        let mut judge = Judge::new(shared, &ear, streams);
        while let Some(work) = shared.next_work() {
            judge.answer(work)?;
            *lock(&self.refusal) = Refusal::default();
        }
        Ok(())
    }

    /// Say that nothing is watched, once until something is again. Later nobody
    /// is there to say it.
    fn give_up(&self, why: &io::Error) {
        self.give_seat_back();
        {
            let mut refusal = lock(&self.refusal);
            if refusal.told {
                return;
            }
            refusal.why = Some(why.to_string());
        }
        self.shared.give_up();
        while let Some(at) = self.shared.tell() {
            thread::sleep(at.saturating_duration_since(Instant::now()));
        }
        // Paused, it tells nothing. The next try does.
        let told = !self.shared.desk().out.all;
        lock(&self.refusal).told = told;
    }

    /// False if the `Watch` has ended. That is looked at with the seat held, as
    /// the end gives it back and nobody would do so after that.
    fn take_seat(&self) -> io::Result<bool> {
        let mut seat = lock(&self.seat);
        if self.shared.desk().has_ended() {
            return Ok(false);
        }
        if seat.is_none() {
            *seat = Some(self.system.seat()?);
        }
        Ok(true)
    }

    fn give_seat_back(&self) {
        drop(mem::take(&mut *lock(&self.seat)));
    }
}

/// The folders `path` lies in, the nearest first and without the top.
fn above(path: &Path) -> impl Iterator<Item = &Path> {
    let above = path.ancestors().skip(1);
    above.filter(|above| !above.as_os_str().is_empty())
}

/// Fails if the worktree is there no more, or another one is.
fn is_there(place: &Place) -> io::Result<()> {
    if place::find(&place.top).as_ref() == Some(place) {
        return Ok(());
    }
    let why = "the worktree is gone";
    Err(io::Error::new(io::ErrorKind::NotFound, why))
}

/// What is at `path`, which is relative to the top. A link is a link.
fn found(place: &Place, path: &Path) -> Option<FileType> {
    let found = fs::symlink_metadata(place.top.join(path));
    found.ok().map(|found| found.file_type())
}

fn is_folder(place: &Place, path: &Path) -> bool {
    found(place, path).is_some_and(|found| found.is_dir())
}
