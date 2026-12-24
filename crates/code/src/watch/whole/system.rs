//! What a watch needs of a system that tells of everything below a folder: a
//! stream of words, and a few folders the system leaves out of it by itself.

use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use super::{ear::Ear, is_folder};
use crate::{
    place::Place,
    watch::{desk::lock, rules::outermost},
};

/// The most worktrees this process watches at a time.
pub(super) const MOST_WATCHES: usize = 16;
/// The most folders a system leaves out of one stream.
pub(in crate::watch) const MOST_EXCLUDED: usize = 8;

/// One word of the system.
#[derive(Clone, Copy, Debug)]
pub(in crate::watch) enum Event<'a> {
    /// What is at this whole path may have changed, or be there no more.
    /// `folder` says that it is or was a folder.
    Changed { path: &'a Path, folder: bool },
    /// Changes went by untold.
    Lost,
    /// A folder the stream begins at was moved, deleted or replaced.
    Root,
}

/// Called with each word, on a thread of the system, maybe before the stream
/// has started and once more after its end.
pub(in crate::watch) type Told = Box<dyn Fn(Event<'_>) + Send>;

/// Starts a stream over everything below some folders but what is below others.
/// It ends when what comes back is dropped.
type Start = dyn Fn(&[&Path], &[&Path], Told) -> io::Result<Box<dyn Send>> + Send + Sync;

pub(in crate::watch) struct System {
    start: Box<Start>,
    /// The least time between two streams of which the second only leaves out
    /// more folders. Each brings an `all`, and folders may come without an end.
    wait: Duration,
    /// How many worktrees are watched.
    taken: Mutex<usize>,
}

impl System {
    pub(in crate::watch) fn new(
        wait: Duration,
        start: impl Fn(&[&Path], &[&Path], Told) -> io::Result<Box<dyn Send>> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            start: Box::new(start),
            wait,
            taken: Mutex::new(0),
        })
    }

    pub(super) fn seat(self: &Arc<Self>) -> io::Result<Seat> {
        let mut taken = lock(&self.taken);
        if *taken == MOST_WATCHES {
            let why = format!("{MOST_WATCHES} worktrees are watched already");
            return Err(io::Error::other(why));
        }
        *taken += 1;
        Ok(Seat(Arc::clone(self)))
    }
}

/// The right to watch one worktree, given back when dropped.
pub(super) struct Seat(Arc<System>);

impl Drop for Seat {
    fn drop(&mut self) {
        *lock(&self.0.taken) -= 1;
    }
}

/// The stream one worktree is heard through. Which folders the system leaves out
/// is fixed when it starts, so for others another one takes its place.
pub(super) struct Streams<'a> {
    system: &'a System,
    ear: &'a Arc<Ear>,
    place: &'a Place,
    running: Option<Box<dyn Send>>,
    /// Counts the streams, so that the words of one can be told from another's.
    number: u64,
    /// The ignored folders the running one leaves out. One that has gone keeps
    /// its place: made again it is left out still, without another stream.
    places: Vec<PathBuf>,
    /// When these were last chosen.
    chosen: Option<Instant>,
}

impl<'a> Streams<'a> {
    pub(super) fn start(
        system: &'a System,
        ear: &'a Arc<Ear>,
        place: &'a Place,
    ) -> io::Result<Self> {
        let mut streams = Self {
            system,
            ear,
            place,
            running: None,
            number: 0,
            places: Vec::new(),
            chosen: None,
        };
        streams.exchange(Vec::new())?;
        Ok(streams)
    }

    /// Have the system leave out of `ignored` what it can, and nothing else. Says
    /// whether another stream took over, which has not heard what was written just
    /// before. An error says that none does.
    pub(super) fn leave_out(&mut self, ignored: &BTreeSet<PathBuf>) -> io::Result<bool> {
        let is_there = |folder: &&PathBuf| is_folder(self.place, folder);
        let stays = |folder: &&PathBuf| ignored.contains(*folder);
        // One for Git's own store.
        let most = MOST_EXCLUDED - 1;
        let mut more: Vec<&PathBuf> = Vec::new();
        let may_grow = self
            .chosen
            .is_none_or(|at| at.elapsed() >= self.system.wait);
        if may_grow && self.places.len() < most {
            more.extend(
                ignored
                    .iter()
                    .filter(|folder| !self.places.contains(folder)),
            );
            more.retain(is_there);
            // The large ones, such as `target/`, are mostly those nearest to the top.
            more.sort_by_key(|folder| folder.components().count());
        }
        let has_to = !self.places.iter().all(|folder| stays(&folder));
        if !has_to && more.is_empty() {
            return Ok(false);
        }
        // What a system does with a folder that is not there is not said.
        let standing = self.places.iter().filter(stays).filter(is_there);
        let places = standing.chain(more).take(most).cloned().collect();
        self.chosen = Some(Instant::now());
        match self.exchange(places) {
            Ok(()) => Ok(true),
            // The one that runs hears all that counts, and the ear drops the rest.
            Err(_) if !has_to => Ok(false),
            // It does not hear what is ignored no more. One without any of these
            // folders does, should the system mind them.
            Err(_) => self.exchange(Vec::new()).map(|()| true),
        }
    }

    fn exchange(&mut self, places: Vec<PathBuf>) -> io::Result<()> {
        let Place {
            top,
            git_dir,
            common,
        } = self.place;
        let roots = outermost(BTreeSet::from([
            top.clone(),
            git_dir.clone(),
            common.clone(),
        ]));
        let mut excluded = vec![common.join("objects")];
        excluded.extend(places.iter().map(|folder| top.join(folder)));
        // Known before the stream starts, as its first word can come before that.
        self.number += 1;
        let (ear, number) = (Arc::clone(self.ear), self.number);
        let next = (self.system.start)(
            &roots.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
            &excluded.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
            Box::new(move |event: Event<'_>| ear.hear(number, event)),
        )?;
        // Both were heard until here. The last one ends with this.
        self.ear.hear_only(number);
        self.running = Some(next);
        self.places = places;
        Ok(())
    }
}
