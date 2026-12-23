//! Making the new file like the one it takes the place of.
//!
//! That the system takes a value does not say that it is kept. So everything
//! that is set here is read again, and only that counts.

use std::{
    ffi::OsStr,
    fs::{File, Permissions},
    io,
    os::{
        fd::OwnedFd,
        unix::fs::{MetadataExt as _, PermissionsExt as _, fchown},
    },
};

use rustix::{
    fs::{Access, AtFlags, accessat},
    io::Errno,
};

use super::{Refused, Unwritten};

/// Whom a file belongs to and what they may do with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Traits {
    owner: u32,
    group: u32,
    mode: u32,
    pub(super) links: u64,
}

impl Traits {
    pub(super) fn of(file: &File) -> io::Result<Self> {
        let data = file.metadata()?;
        Ok(Self {
            owner: data.uid(),
            group: data.gid(),
            mode: data.mode() & 0o7777,
            links: data.nlink(),
        })
    }
}

/// Why the file of that name may not be replaced.
pub(super) fn refusal(folder: &OwnedFd, name: &OsStr, is: &Traits) -> io::Result<Option<Refused>> {
    if is.links > 1 {
        return Ok(Some(Refused::Links));
    }
    // Asked by name: opened for writing and closed again, the file would tell
    // every watcher that it was written.
    match accessat(folder, name, Access::WRITE_OK, AtFlags::EACCESS) {
        Err(Errno::ACCESS | Errno::PERM | Errno::ROFS) => Ok(Some(Refused::ReadOnly)),
        // The exchange finds out what became of a file that is gone.
        Ok(()) | Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Give the new file to whom the old one belongs.
pub(super) fn own(was: &Traits, new: &File) -> Result<(), Unwritten> {
    let is = Traits::of(new)?;
    let owner = (is.owner != was.owner).then_some(was.owner);
    let group = (is.group != was.group).then_some(was.group);
    if owner.is_some() || group.is_some() {
        fchown(new, owner, group).ok();
    }
    check_owner(was, new)
}

/// Give the new file the mode of the old one. It lets in the group, so that
/// has to be the right one by now.
pub(super) fn open_up(was: &Traits, new: &File) -> io::Result<()> {
    new.set_permissions(Permissions::from_mode(was.mode))
}

/// Whether all of the old file is on the new one.
pub(super) fn check(was: &Traits, new: &File) -> Result<(), Unwritten> {
    if Traits::of(new)?.mode != was.mode {
        return Err(Refused::Owner.into());
    }
    check_owner(was, new)
}

fn check_owner(was: &Traits, new: &File) -> Result<(), Unwritten> {
    let is = Traits::of(new)?;
    if (is.owner, is.group) == (was.owner, was.group) {
        Ok(())
    } else {
        Err(Refused::Owner.into())
    }
}
