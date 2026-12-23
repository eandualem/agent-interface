//! A file that was taken from its path, while a program may still have it
//! open.

use std::{
    fs::File,
    io::{self, BufReader, ErrorKind, Read, Seek as _},
};

use crate::text::Text;

/// A file that stood at the path of a saved one and has no name any more. A
/// program that had opened it can still write into it, and only this finds
/// what it wrote.
///
/// Look through it shortly after the save, and then when something happens
/// anyway: a change on the disk, the next save, closing the file. It may go
/// only after a look that found nothing.
#[derive(Debug)]
pub struct Late {
    file: File,
    held: Text,
}

impl Late {
    pub(super) fn new(file: File, held: &Text) -> Self {
        Self {
            file,
            held: held.clone(),
        }
    }

    /// Every byte of the file, if another program has written into it since.
    /// It may still be writing then, so another look can find more. Only one at
    /// a time: two would share the place in the file and each miss a part.
    pub fn look(&mut self) -> io::Result<Option<Vec<u8>>> {
        if holds(&self.file, &self.held)? {
            return Ok(None);
        }
        let mut file = &self.file;
        file.rewind()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok((!is_same(bytes.as_slice(), &self.held)?).then_some(bytes))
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
