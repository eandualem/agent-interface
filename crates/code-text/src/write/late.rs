//! A file that was taken from its path, while a program may still have it
//! open.

use std::{
    fs::File,
    io::{self, BufReader, ErrorKind, Read, Seek as _},
};

use crate::{reading::MOST, text::Text};

/// A file that stood at the path of a saved one and has no name any more. A
/// program that had opened it can still write into it, and only this finds
/// what it wrote, up to 16 MiB from the start of the file.
///
/// Look through it shortly after the save, and then when something happens
/// anyway: a change on the disk, the next save, closing the file. It may go
/// only after a look that found nothing.
#[derive(Debug)]
pub struct Late {
    file: File,
    held: Text,
    /// What was found in it and stored last.
    stored: Option<Start>,
}

/// What a file holds, up to 16 MiB.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Start {
    /// They need not be text.
    pub bytes: Vec<u8>,
    /// Whether the file goes on behind them.
    pub is_cut: bool,
}

impl Late {
    pub(super) fn new(file: File, held: &Text) -> Self {
        Self {
            file,
            held: held.clone(),
            stored: None,
        }
    }

    /// What the file holds, if another program has written into it since and
    /// this was not [stored](Self::stored) last. It may still be writing then,
    /// so another look can find more. Only one at a time: two would share the
    /// place in the file and each miss a part.
    ///
    /// Behind a start that is cut and stored nothing is found any more, or a log
    /// would be found again at each look.
    pub fn look(&mut self) -> io::Result<Option<Start>> {
        if holds(&self.file, &self.held)? {
            return Ok(None);
        }
        let mut file = &self.file;
        file.rewind()?;
        let mut bytes = Vec::new();
        // One more, to see whether the file goes on.
        file.take(MOST + 1).read_to_end(&mut bytes)?;
        let is_cut = bytes.len() as u64 > MOST;
        if is_cut {
            bytes.pop();
        } else if is_same(bytes.as_slice(), &self.held)? {
            return Ok(None);
        }
        let start = Start { bytes, is_cut };
        Ok((self.stored.as_ref() != Some(&start)).then_some(start))
    }

    /// Whether this begins with all that was stored last, so that the program has only
    /// written on.
    pub fn goes_on(&self, start: &Start) -> bool {
        let stored = self.stored.as_ref();
        stored.is_some_and(|stored| start.bytes.starts_with(&stored.bytes))
    }

    /// Say that this is in a file of its own by now.
    pub fn stored(&mut self, start: Start) {
        self.stored = Some(start);
    }
}

/// Whether a file holds this text and nothing else, byte for byte. The file is
/// never in memory as a whole.
pub(super) fn holds(mut file: &File, text: &Text) -> io::Result<bool> {
    file.rewind()?;
    is_same(BufReader::with_capacity(1 << 16, file), text)
}

fn is_same(mut from: impl Read, text: &Text) -> io::Result<bool> {
    let mut bytes = Vec::new();
    for chunk in text.chunks() {
        bytes.resize(chunk.len(), 0);
        if !fills(&mut from, &mut bytes)? || bytes != chunk.as_bytes() {
            return Ok(false);
        }
    }
    Ok(!fills(&mut from, &mut [0])?)
}

/// Whether there were enough bytes left to fill these.
fn fills(from: &mut impl Read, bytes: &mut [u8]) -> io::Result<bool> {
    match from.read_exact(bytes) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}
