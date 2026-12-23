//! Who else may use a file, beside its owner and its group. On Linux this list
//! is an attribute and holds the mode as well.

use std::{fs::File, io};

use rustix::{
    fs::{XattrFlags, fremovexattr, fsetxattr},
    io::Errno,
};

use super::like::{LIST, attribute, is_unsupported};

pub(super) fn of(file: &File) -> io::Result<Option<Vec<u8>>> {
    match attribute(file, LIST) {
        Ok(list) => Ok(Some(list)),
        Err(error) if is_none(error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn copy(from: &File, to: &File) -> io::Result<()> {
    let list = attribute(from, LIST)?;
    Ok(fsetxattr(to, LIST, &list, XattrFlags::empty())?)
}

pub(super) fn clear(file: &File) -> io::Result<()> {
    match fremovexattr(file, LIST) {
        Err(error) if !is_none(error) => Err(error.into()),
        _ => Ok(()),
    }
}

fn is_none(error: Errno) -> bool {
    error == Errno::NODATA || is_unsupported(error)
}
