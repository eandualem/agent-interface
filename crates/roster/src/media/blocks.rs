//! A player's many small ranges out of few reads.
//!
//! A web view asks for a video in hundreds of ranges of some kilobytes, and
//! each [`Media::read`] is a connection of its own that waits for its first
//! byte. So a thread reads the file in blocks, many in one read and ahead of
//! what was asked for last, and the blocks used last are kept.

use std::{
    collections::VecDeque,
    ops::Range,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::{self, JoinHandle},
    time::Duration,
};

use super::{Error, Media};
use crate::{StreamCancel, profiles};

/// The bytes that are given as soon as they are there.
const BLOCK: u64 = 1024 * 1024;
/// The most blocks in one answer.
const GIVEN: u64 = 4;
/// The blocks kept: what is read ahead twice over, so that it never takes the
/// place of what plays, nor of an index at the file's end.
const KEPT: usize = 2 * AHEAD as usize;
/// A read ends at most this many blocks from the one asked for last.
const AHEAD: u64 = 16;
/// While this many blocks after the one asked for last are there, none is read.
const ENOUGH: u64 = 8;
/// A read that is out is waited for when it brings a block among its next ones,
/// this many, and is given up for one further on.
const SOON: u64 = 4;
/// From a read that broke off to the next try.
const AGAIN: Duration = Duration::from_secs(1);
/// How often who waits for a block looks whether it was stopped.
const LOOK: Duration = Duration::from_millis(50);

/// A media object read through blocks. Dropping it stops its reads and frees
/// them.
pub struct Blocks {
    size: u64,
    shared: Arc<Shared>,
    /// None when it could not be started.
    ahead: Option<JoinHandle<()>>,
}

/// What the thread that reads and the one that asks share.
#[derive(Default)]
struct Shared {
    desk: Mutex<Desk>,
    changed: Condvar,
}

#[derive(Default)]
struct Desk {
    /// Each with its number, the one that came or was used last at the back.
    kept: VecDeque<(u64, Vec<u8>)>,
    /// The block asked for last; none before the first.
    wanted: Option<u64>,
    out: Option<Out>,
    /// Why the last read failed. Nothing is read until a block is asked for
    /// that isn't there.
    failure: Option<Error>,
    over: bool,
}

/// The read that is out, or that broke off and is tried again in a moment.
struct Out {
    /// Those still to come.
    blocks: Range<u64>,
    cancel: StreamCancel,
}

impl Blocks {
    /// An object up to this long can be had in one [`Self::read`].
    pub const WHOLE: u64 = GIVEN * BLOCK;

    /// Read `media` through blocks. Nothing is read yet.
    pub fn new(media: Media) -> Self {
        let (size, shared) = (media.size(), Arc::new(Shared::default()));
        let theirs = Arc::clone(&shared);
        let ahead = thread::Builder::new()
            .name("video-ahead".into())
            .spawn(move || theirs.read_ahead(&media))
            .inspect_err(|error| tracing::warn!(%error, "Could not start the reads of a file"))
            .ok();
        Self {
            size,
            shared,
            ahead,
        }
    }

    /// The object's length in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The bytes of `asked`, with the range they are: all of it, or, when it
    /// reaches over more than four blocks, the part in the first of these.
    /// Bytes that could not be read are an error, never a shorter range. A
    /// read that only breaks off is tried once more before that.
    pub fn read(
        &mut self,
        asked: Range<u64>,
        cancel: &StreamCancel,
    ) -> Result<(Range<u64>, Vec<u8>), Error> {
        if asked.start >= asked.end || asked.end > self.size {
            return Err(Error::Unsatisfiable);
        }
        let first = asked.start / BLOCK;
        let end = asked.end.min((first + GIVEN).saturating_mul(BLOCK));
        let mut bytes = Vec::with_capacity((end - asked.start) as usize);
        for number in first..=(end - 1) / BLOCK {
            let from = number * BLOCK;
            let start = asked.start.saturating_sub(from) as usize;
            let mut desk = self.wait_for(number, cancel)?;
            let block = desk.used(number);
            let stop = block.len().min((end - from) as usize);
            bytes.extend_from_slice(&block[start..stop]);
        }
        Ok((asked.start..end, bytes))
    }

    /// Ask for block `number` and wait until it is there.
    fn wait_for(&self, number: u64, cancel: &StreamCancel) -> Result<MutexGuard<'_, Desk>, Error> {
        // One that was stopped before moves no read.
        if !cancel.is_live() {
            return Err(Error::Cancelled);
        }
        let mut desk = self.shared.desk();
        desk.wanted = Some(number);
        // One that is there ends no read: a player can look at two places by turns,
        // and would end the read for each with the other.
        if !desk.has(number) {
            desk.failure = None;
            if let Some(out) = &desk.out
                && !out.brings_soon(number)
            {
                out.cancel.stop();
            }
        }
        self.shared.changed.notify_all();
        loop {
            if !cancel.is_live() {
                return Err(Error::Cancelled);
            }
            if desk.has(number) {
                return Ok(desk);
            }
            if let Some(error) = desk.failure {
                return Err(error);
            }
            if self.ahead.as_ref().is_none_or(JoinHandle::is_finished) {
                return Err(Error::Connection(profiles::Error::Unavailable));
            }
            desk = (self.shared.changed.wait_timeout(desk, LOOK))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl Drop for Blocks {
    fn drop(&mut self) {
        {
            let mut desk = self.shared.desk();
            desk.over = true;
            if let Some(out) = &desk.out {
                out.cancel.stop();
            }
        }
        self.shared.changed.notify_all();
        if let Some(ahead) = self.ahead.take() {
            let _ = ahead.join();
        }
    }
}

impl Out {
    fn brings_soon(&self, number: u64) -> bool {
        self.blocks.contains(&number) && number < self.blocks.start + SOON
    }
}

impl Desk {
    fn has(&self, number: u64) -> bool {
        self.kept.iter().any(|(kept, _)| *kept == number)
    }

    /// Block `number`, which is there, as the one used last.
    fn used(&mut self, number: u64) -> &[u8] {
        if let Some(place) = self.kept.iter().position(|(kept, _)| *kept == number)
            && let Some(block) = self.kept.remove(place)
        {
            self.kept.push_back(block);
        }
        self.kept.back().map_or(&[], |(_, bytes)| bytes)
    }

    /// Block `number` of the read that is out has come.
    fn came(&mut self, number: u64, bytes: Vec<u8>) {
        if self.kept.len() == KEPT {
            self.kept.pop_front();
        }
        self.kept.push_back((number, bytes));
        if let Some(out) = &mut self.out {
            out.blocks.start = number + 1;
        }
    }

    /// The blocks to read next of an object that has `count`; none while enough
    /// are there.
    fn next(&self, count: u64) -> Option<Range<u64>> {
        let wanted = self.wanted.filter(|_| self.failure.is_none())?;
        let end = count.min(wanted + AHEAD);
        let first = (wanted..end).find(|&number| !self.has(number))?;
        if first > wanted + ENOUGH {
            return None;
        }
        let stop = (first..end).find(|&number| self.has(number));
        Some(first..stop.unwrap_or(end))
    }
}

impl Shared {
    fn desk(&self) -> MutexGuard<'_, Desk> {
        self.desk.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Read what [`Desk::next`] names until it is over. A read that broke off is
    /// tried again, unless it was that second try and brought no block.
    fn read_ahead(&self, media: &Media) {
        let count = media.size().div_ceil(BLOCK);
        // The block at which the last read broke off, while it is to be tried again.
        let mut broke = None;
        let mut desk = self.desk();
        while !desk.over {
            let Some(blocks) = desk.next(count) else {
                broke = None;
                desk = (self.changed.wait(desk)).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let (first, cancel) = (blocks.start, StreamCancel::new());
            desk.out = Some(Out {
                blocks: blocks.clone(),
                cancel: cancel.clone(),
            });
            drop(desk);
            let read = self.bring(media, blocks, &cancel);
            desk = self.desk();
            let missing = desk.out.as_ref().map(|out| out.blocks.start);
            match read {
                Err(error) if cancel.is_live() => {
                    if may_pass(error) && (missing != Some(first) || broke != missing) {
                        // Who asks for another place ends this as it ends a read.
                        desk = (self.changed)
                            .wait_timeout_while(desk, AGAIN, |_| cancel.is_live())
                            .unwrap_or_else(PoisonError::into_inner)
                            .0;
                        broke = missing.filter(|_| cancel.is_live());
                    } else {
                        broke = None;
                        desk.failure = Some(error);
                        self.changed.notify_all();
                    }
                }
                // Read, or given up for another place or for good.
                _ => broke = None,
            }
            desk.out = None;
        }
    }

    /// Read `blocks` of `media` in one read, and hand over each as it is whole.
    fn bring(&self, media: &Media, blocks: Range<u64>, cancel: &StreamCancel) -> Result<(), Error> {
        let size = media.size();
        let mut number = blocks.start;
        let mut block = Vec::with_capacity(BLOCK as usize);
        let asked = number * BLOCK..size.min(blocks.end.saturating_mul(BLOCK));
        media.read(asked, cancel, &mut |mut piece| {
            while !piece.is_empty() {
                let length = BLOCK.min(size - number * BLOCK) as usize;
                let (now, later) = piece.split_at(piece.len().min(length - block.len()));
                block.extend_from_slice(now);
                piece = later;
                if block.len() == length {
                    let whole = std::mem::replace(&mut block, Vec::with_capacity(BLOCK as usize));
                    self.desk().came(number, whole);
                    self.changed.notify_all();
                    number += 1;
                }
            }
            true
        })
    }
}

/// Whether the same read may go well in a moment.
fn may_pass(error: Error) -> bool {
    matches!(
        error,
        Error::Stalled | Error::Incomplete | Error::Connection(profiles::Error::Unavailable)
    )
}

#[cfg(test)]
mod tests;
