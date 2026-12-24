//! Making the new file like the one it takes the place of.
//!
//! That a system takes a value says nothing: marks of its own it leaves as
//! they are and says that all went well. So everything that is set here is
//! read again, and only that counts.

use std::{
    collections::BTreeMap,
    ffi::{CStr, CString, OsStr},
    fs::{File, Permissions},
    io,
    os::{
        fd::OwnedFd,
        unix::fs::{MetadataExt as _, PermissionsExt as _, fchown},
    },
};

use rustix::{
    fs::{
        Access, AtFlags, XattrFlags, accessat, fgetxattr, fgetxattr_query, flistxattr,
        flistxattr_query, fremovexattr, fsetxattr,
    },
    io::Errno,
};

use super::{
    Refused, Unwritten,
    list::{self, List},
};
use crate::reading::Unread;

/// The attribute that is the access list on Linux.
pub(super) const LIST: &CStr = c"system.posix_acl_access";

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

/// Whether the file of that name may be replaced.
pub(super) fn may_go(folder: &OwnedFd, name: &OsStr, is: &Traits) -> Result<(), Unwritten> {
    if is.links > 1 {
        return Err(Refused::Links.into());
    }
    // Asked by name: opened for writing and closed again, the file would tell
    // every watcher that it was written.
    match accessat(folder, name, Access::WRITE_OK, AtFlags::EACCESS) {
        Ok(()) => Ok(()),
        Err(Errno::ACCESS | Errno::PERM | Errno::ROFS) => Err(Refused::ReadOnly.into()),
        Err(Errno::NOENT) => Err(Unread::Missing.into()),
        Err(error) => Err(io::Error::from(error).into()),
    }
}

/// See that nobody can open the new file through what its folder hands on to
/// the files in it. It must still be empty. There is not always an `old` one.
pub(super) fn unshare(old: Option<&File>, new: &File) -> Result<(), Unwritten> {
    // On Linux the mode it was made with lets nobody in through such a list.
    if cfg!(not(target_os = "macos")) {
        return Ok(list::clear(new)?);
    }
    // On a Mac somebody can have opened it already. The list of the old file
    // lets in nobody who could not read that one.
    let handed = List::of(new)?;
    if handed.is_some() && handed != old.map_or(Ok(None), List::of)? {
        return Err(Refused::Shared.into());
    }
    Ok(())
}

/// Give the new file to whom the old one belongs, with its attributes.
pub(super) fn own(old: &File, was: &Traits, new: &File) -> Result<(), Unwritten> {
    let is = Traits::of(new)?;
    let owner = (is.owner != was.owner).then_some(was.owner);
    let group = (is.group != was.group).then_some(was.group);
    if owner.is_some() || group.is_some() {
        fchown(new, owner, group).ok();
    }
    let (wanted, given) = (attributes(old)?, attributes(new)?);
    for (name, value) in &wanted {
        if given.get(name) != Some(value) {
            fsetxattr(new, name.as_c_str(), value, XattrFlags::empty()).ok();
        }
    }
    for name in given.keys().filter(|name| !wanted.contains_key(*name)) {
        fremovexattr(new, name.as_c_str()).ok();
    }
    check_owner(was, new)?;
    check_attributes(old, new)
}

/// Give the new file this access list, that of the old one. On Linux it lets
/// in the group as well, so that has to be the right one by now.
pub(super) fn share(list: Option<&List>, new: &File) -> Result<(), Unwritten> {
    if let Some(list) = list
        && List::of(new)?.as_ref() != Some(list)
    {
        list.set(new).ok();
    }
    if List::of(new)?.as_ref() == list {
        Ok(())
    } else {
        Err(Refused::List.into())
    }
}

/// Give the new file the mode of the old one. A list that keeps somebody out
/// has to be there by now.
pub(super) fn open_up(was: &Traits, new: &File) -> io::Result<()> {
    new.set_permissions(Permissions::from_mode(was.mode))
}

/// Whether all of the old file is on the new one.
pub(super) fn check(old: &File, was: &Traits, new: &File) -> Result<(), Unwritten> {
    if Traits::of(new)?.mode != was.mode {
        return Err(Refused::Owner.into());
    }
    check_owner(was, new)?;
    check_attributes(old, new)?;
    check_list(old, new)
}

fn check_owner(was: &Traits, new: &File) -> Result<(), Unwritten> {
    let is = Traits::of(new)?;
    if (is.owner, is.group) == (was.owner, was.group) {
        Ok(())
    } else {
        Err(Refused::Owner.into())
    }
}

fn check_attributes(old: &File, new: &File) -> Result<(), Unwritten> {
    let (wanted, given) = (attributes(old)?, attributes(new)?);
    let mut names = wanted.keys().chain(given.keys());
    match names.find(|name| !is_mark(name) && wanted.get(*name) != given.get(*name)) {
        Some(name) => Err(Refused::Attribute(name.to_string_lossy().into_owned()).into()),
        None => Ok(()),
    }
}

fn check_list(old: &File, new: &File) -> Result<(), Unwritten> {
    if List::of(old)? == List::of(new)? {
        Ok(())
    } else {
        Err(Refused::List.into())
    }
}

/// Whether the system gives this attribute to files by itself, as it likes.
fn is_mark(name: &CStr) -> bool {
    if cfg!(target_os = "macos") {
        name == c"com.apple.provenance" || name == c"com.apple.macl"
    } else {
        name.to_bytes().starts_with(b"security.")
    }
}

/// Every attribute of a file but the one that is its access list.
fn attributes(file: &File) -> io::Result<BTreeMap<CString, Vec<u8>>> {
    let names = match whole(|| flistxattr_query(file), |bytes| flistxattr(file, bytes)) {
        Ok(names) => names,
        // The file system has none.
        Err(error) if is_unsupported(error) => return Ok(BTreeMap::new()),
        Err(error) => return Err(error.into()),
    };
    let mut attributes = BTreeMap::new();
    for name in names.split_inclusive(|byte| *byte == 0) {
        let name = CStr::from_bytes_with_nul(name).map_err(io::Error::other)?;
        // On a Mac this is a name like any other.
        if cfg!(target_os = "macos") || name != LIST {
            attributes.insert(name.to_owned(), attribute(file, name)?);
        }
    }
    Ok(attributes)
}

pub(super) fn attribute(file: &File, name: &CStr) -> rustix::io::Result<Vec<u8>> {
    whole(
        || fgetxattr_query(file, name),
        |bytes| fgetxattr(file, name, bytes),
    )
}

/// The two are one number on Linux and two on a Mac.
pub(super) fn is_unsupported(error: Errno) -> bool {
    error == Errno::NOTSUP || error == Errno::OPNOTSUPP
}

/// All bytes of something that first says how many they are. It can grow in
/// between.
fn whole(
    size: impl Fn() -> rustix::io::Result<usize>,
    read: impl Fn(&mut [u8]) -> rustix::io::Result<usize>,
) -> rustix::io::Result<Vec<u8>> {
    loop {
        let mut bytes = vec![0; size()?];
        match read(&mut bytes) {
            Err(Errno::RANGE) => {}
            read => {
                bytes.truncate(read?);
                return Ok(bytes);
            }
        }
    }
}

/// Take from a file whatever can forbid to remove its name. One that has got
/// another name meanwhile stays as it is, for whoever has it there.
pub(super) fn unlock(file: &File) -> io::Result<()> {
    if Traits::of(file)?.links > 1 {
        return Err(io::Error::other("this file has another name now"));
    }
    // The mode first: the list can keep out somebody whom the mode lets in.
    file.set_permissions(Permissions::from_mode(0o600))?;
    list::clear(file)
}
