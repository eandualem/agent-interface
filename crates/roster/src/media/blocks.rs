//! A player's many small ranges out of few reads.
//!
//! A web view asks for a video in hundreds of ranges of some kilobytes, and
//! each [`Media::read`] is a connection of its own. So the file is read in
//! blocks, and the last ones used are kept.

use std::{collections::VecDeque, ops::Range};

use super::{Error, Media};
use crate::StreamCancel;

/// The bytes one read brings.
const BLOCK: u64 = 1024 * 1024;
/// The blocks kept: a file's index may stand at its end while its pictures
/// are read from the start.
const KEPT: usize = 4;

/// A media object read through blocks. Dropping it frees them.
pub struct Blocks {
    media: Media,
    /// Each with its number, the one used last at the back.
    kept: VecDeque<(u64, Vec<u8>)>,
}

impl Blocks {
    /// An object up to this long can be had in one [`Self::read`].
    pub const WHOLE: u64 = KEPT as u64 * BLOCK;

    /// Read `media` through blocks. Nothing is read yet.
    pub fn new(media: Media) -> Self {
        Self {
            media,
            kept: VecDeque::with_capacity(KEPT),
        }
    }

    /// The object's length in bytes.
    pub fn size(&self) -> u64 {
        self.media.size()
    }

    /// The bytes of `asked`, with the range they are: all of it, or, when it
    /// reaches over more blocks than are kept, the part in the first of
    /// these. Bytes that could not be read are an error, never a shorter
    /// range.
    pub fn read(
        &mut self,
        asked: Range<u64>,
        cancel: &StreamCancel,
    ) -> Result<(Range<u64>, Vec<u8>), Error> {
        // Kept blocks ask nobody who would look.
        if !cancel.is_live() {
            return Err(Error::Cancelled);
        }
        if asked.start >= asked.end || asked.end > self.size() {
            return Err(Error::Unsatisfiable);
        }
        let first = asked.start / BLOCK;
        let end = asked.end.min((first + KEPT as u64).saturating_mul(BLOCK));
        let mut bytes = Vec::with_capacity((end - asked.start) as usize);
        for number in first..=(end - 1) / BLOCK {
            let from = number * BLOCK;
            let block = self.block(number, cancel)?;
            let start = asked.start.saturating_sub(from) as usize;
            let stop = block.len().min((end - from) as usize);
            bytes.extend_from_slice(&block[start..stop]);
        }
        Ok((asked.start..end, bytes))
    }

    /// Block `number`, read when it isn't kept.
    fn block(&mut self, number: u64, cancel: &StreamCancel) -> Result<&[u8], Error> {
        let found = self.kept.iter().position(|(kept, _)| *kept == number);
        let block = match found.and_then(|place| self.kept.remove(place)) {
            Some(block) => block,
            None => {
                let start = number * BLOCK;
                let end = self.size().min(start.saturating_add(BLOCK));
                let mut bytes = Vec::with_capacity((end - start) as usize);
                self.media.read(start..end, cancel, &mut |piece| {
                    bytes.extend_from_slice(piece);
                    true
                })?;
                if self.kept.len() == KEPT {
                    self.kept.pop_front();
                }
                (number, bytes)
            }
        };
        self.kept.push_back(block);
        let (_, bytes) = &self.kept[self.kept.len() - 1];
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests;
