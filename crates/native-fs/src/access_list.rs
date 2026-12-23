//! The access list that a Mac keeps beside the mode of a file, through the
//! file's open descriptor. What it means is up to the caller.

use std::{
    ffi::{CStr, CString, c_char, c_int, c_uint, c_void},
    fmt,
    fs::File,
    io,
    os::fd::AsRawFd as _,
    ptr,
};

const ACL_TYPE_EXTENDED: c_uint = 0x100;

unsafe extern "C" {
    fn acl_get_fd_np(fd: c_int, kind: c_uint) -> *mut c_void;
    fn acl_set_fd_np(fd: c_int, list: *mut c_void, kind: c_uint) -> c_int;
    fn acl_init(count: c_int) -> *mut c_void;
    fn acl_to_text(list: *mut c_void, length: *mut isize) -> *mut c_char;
    fn acl_free(object: *mut c_void) -> c_int;
}

/// A list that the system has allocated. Never null, and freed once.
struct Allocated(*mut c_void);

impl Allocated {
    /// The list of a file. `None` if it has none, or if its file system knows
    /// none.
    fn of(file: &File) -> io::Result<Option<Self>> {
        // SAFETY: the descriptor is open as long as `file` is borrowed. What
        // comes back is null or a copy that belongs to us.
        let list = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
        if !list.is_null() {
            return Ok(Some(Self(list)));
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ENOENT | libc::ENODATA) => Ok(None),
            // Two numbers on a Mac. The page of `acl_get_fd(3)` names the
            // second for a file system that does not support access lists.
            Some(libc::ENOTSUP | libc::EOPNOTSUPP) => Ok(None),
            _ => Err(error),
        }
    }

    fn empty() -> io::Result<Self> {
        // SAFETY: takes no pointer. What comes back is null or belongs to us.
        let list = unsafe { acl_init(1) };
        if list.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(list))
    }

    fn set(&self, file: &File) -> io::Result<()> {
        // SAFETY: the descriptor is open as long as `file` is borrowed, and
        // the list is only read and lives as long as `self`.
        if unsafe { acl_set_fd_np(file.as_raw_fd(), self.0, ACL_TYPE_EXTENDED) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn text(&self) -> io::Result<CString> {
        // SAFETY: the list lives as long as `self`, and a length that is null
        // is not written. What comes back is null or belongs to us.
        let text = unsafe { acl_to_text(self.0, ptr::null_mut()) };
        if text.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the text ends in a zero and is not freed yet.
        let copy = unsafe { CStr::from_ptr(text) }.to_owned();
        // SAFETY: the system allocated it, it is freed only here and not used
        // after this.
        unsafe { acl_free(text.cast()) };
        Ok(copy)
    }
}

impl Drop for Allocated {
    fn drop(&mut self) {
        // SAFETY: the system allocated it, and only this frees it.
        unsafe { acl_free(self.0) };
    }
}

/// The access list of a file, as it was when it was read. Two are equal if the
/// system words them the same, every entry with its flags.
pub struct List {
    list: Allocated,
    text: CString,
}

impl List {
    /// `None` if the file has none, or its file system knows none.
    pub fn of(file: &File) -> io::Result<Option<Self>> {
        let Some(list) = Allocated::of(file)? else {
            return Ok(None);
        };
        let text = list.text()?;
        Ok(Some(Self { list, text }))
    }

    /// Put it on a file, in the place of the one there.
    pub fn set(&self, file: &File) -> io::Result<()> {
        self.list.set(file)
    }
}

impl PartialEq for List {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl Eq for List {}

impl fmt::Debug for List {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.text.fmt(f)
    }
}

/// Take the access list off a file, if it has one.
pub fn clear(file: &File) -> io::Result<()> {
    match Allocated::of(file)? {
        Some(_) => Allocated::empty()?.set(file),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::has_extended_acl;
    use std::{
        env, fs,
        path::{Path, PathBuf},
        process::{self, Command},
    };

    /// A folder that is removed at the end, also of a test that fails.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let folder = env::temp_dir().join(format!("access-list-{}-{name}", process::id()));
            fs::create_dir(&folder).unwrap();
            Self(folder)
        }

        fn file(&self, name: &str) -> (PathBuf, File) {
            let path = self.0.join(name);
            let file = File::create_new(&path).unwrap();
            (path, file)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            allow_nothing_more(&self.0);
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn chmod(arguments: &[&str], path: &Path) {
        let mut chmod = Command::new("/bin/chmod");
        assert!(chmod.args(arguments).arg(path).status().unwrap().success());
    }

    /// Take the lists off everything below a folder.
    fn allow_nothing_more(folder: &Path) {
        chmod(&["-R", "-N"], folder);
    }

    /// No list, and not an empty one either.
    fn assert_none(file: &File) {
        assert_eq!(List::of(file).unwrap(), None);
        assert!(!has_extended_acl(file).unwrap());
    }

    #[test]
    fn a_file_without_a_list_has_none() {
        let folder = Folder::new("none");
        let (_, one) = folder.file("one");
        assert_none(&one);
        clear(&one).unwrap();
        assert_none(&one);
    }

    #[test]
    fn every_entry_goes_over_and_comes_off_again() {
        let folder = Folder::new("entries");
        let ((path, one), (_, other)) = (folder.file("one"), folder.file("other"));
        chmod(&["+a", "everyone allow read,readattr"], &path);
        let first = List::of(&one).unwrap().unwrap();
        chmod(&["+a", "nobody deny read,write"], &path);
        chmod(&["+a", "staff allow write,append"], &path);
        let all = List::of(&one).unwrap().unwrap();
        assert_ne!(first, all);
        // A line for the version and one for each entry.
        let text = all.text.to_str().unwrap();
        assert_eq!(text.trim().lines().count(), 4, "{all:?}");

        // It is a copy: what becomes of the file it came from is nothing to it.
        clear(&one).unwrap();
        all.set(&other).unwrap();
        assert_eq!(List::of(&other).unwrap(), Some(all));
        clear(&other).unwrap();
        assert_none(&other);
    }

    #[test]
    fn a_file_that_may_not_be_deleted_can_be_once_its_list_is_off() {
        let folder = Folder::new("delete");
        let ((path, one), (other_path, other)) = (folder.file("one"), folder.file("other"));
        chmod(&["+a", "everyone deny delete"], &path);
        let list = List::of(&one).unwrap().unwrap();
        list.set(&other).unwrap();
        assert_eq!(List::of(&other).unwrap(), Some(list));
        assert!(fs::remove_file(&other_path).is_err());
        clear(&other).unwrap();
        assert_none(&other);
        fs::remove_file(other_path).unwrap();
    }

    #[test]
    fn a_list_from_the_folder_is_there_at_once_and_gives_way() {
        let folder = Folder::new("folder");
        let (path, own) = folder.file("own");
        chmod(&["+a", "everyone allow read"], &path);
        chmod(&["+a", "everyone allow read,file_inherit"], &folder.0);
        let (_, handed) = folder.file("handed");
        let own = List::of(&own).unwrap().unwrap();
        // Inherited is one of the flags, so the same rights are not the same.
        assert_ne!(List::of(&handed).unwrap().unwrap(), own);
        own.set(&handed).unwrap();
        assert_eq!(List::of(&handed).unwrap(), Some(own));
        clear(&handed).unwrap();
        assert_none(&handed);
    }
}
