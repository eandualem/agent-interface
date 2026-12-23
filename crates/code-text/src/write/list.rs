//! Who else may use a file, beside its owner and its group. On Linux this list
//! is an attribute and holds the mode as well.

use std::{fs::File, io};

use rustix::{
    fs::{XattrFlags, fremovexattr, fsetxattr},
    io::Errno,
};

use super::like::{LIST, attribute, is_unsupported};

/// The list of a file, as it was when it was read.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct List(Vec<u8>);

impl List {
    /// `None` if the file has none, or its file system knows none.
    pub(super) fn of(file: &File) -> io::Result<Option<Self>> {
        match attribute(file, LIST) {
            Ok(bytes) => Ok(Some(Self(bytes))),
            Err(error) if is_none(error) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Put it on a file, in the place of the one there.
    pub(super) fn set(&self, file: &File) -> io::Result<()> {
        Ok(fsetxattr(file, LIST, &self.0, XattrFlags::empty())?)
    }
}

/// Take the list off a file, if it has one.
pub(super) fn clear(file: &File) -> io::Result<()> {
    match fremovexattr(file, LIST) {
        Err(error) if !is_none(error) => Err(error.into()),
        _ => Ok(()),
    }
}

fn is_none(error: Errno) -> bool {
    error == Errno::NODATA || is_unsupported(error)
}
