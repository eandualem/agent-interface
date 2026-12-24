//! Reading one working file.
//!
//! An agent may own the checkout, so a path is not trusted to stay in it. It
//! is opened folder by folder below the worktree, never through a link and
//! never into Git's own folder, and only a regular file is read. Git is not
//! asked: comparing a working file would run the repository's own filters.

use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read as _},
    os::{fd::OwnedFd, unix::fs::MetadataExt as _},
    path::{Component, Path},
    sync::atomic::{AtomicBool, Ordering},
};

use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags, open, openat, statat},
    io::Errno,
};

/// A file as it was read.
#[derive(Debug)]
pub struct Working {
    /// Every byte as it was, with its line endings and any mark at the start.
    pub text: String,
    /// The file was not UTF-8, so `text` shows some bytes as `U+FFFD` and must
    /// never be written back.
    pub damaged: bool,
    /// Its owner may run it.
    pub is_executable: bool,
    /// Which file this was, and when.
    pub stamp: Stamp,
}

/// What tells one version of a file from another without reading it. The same
/// stamp does not prove the same text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    pub(crate) fn of(file: &File) -> io::Result<Self> {
        let data = file.metadata()?;
        Ok(Self {
            device: data.dev(),
            inode: data.ino(),
            size: data.size(),
            modified: (data.mtime(), data.mtime_nsec()),
            changed: (data.ctime(), data.ctime_nsec()),
        })
    }

    pub(crate) fn is_same_file(&self, other: &Self) -> bool {
        (self.device, self.inode) == (other.device, other.inode)
    }
}

/// Why a file is not shown.
#[derive(Debug, thiserror::Error)]
pub enum Unread {
    /// The path does not lead to a place below the worktree.
    #[error("this path leads out of the worktree")]
    Outside,
    /// The path leads into Git's own folder.
    #[error("this belongs to Git")]
    Git,
    /// The file, or a folder on the way to it, is a symbolic link.
    #[error("this is a link")]
    Link,
    /// There is no such file, or no such worktree.
    #[error("this file is gone")]
    Missing,
    /// A folder, pipe, socket or device.
    #[error("this is not a file")]
    NotAFile,
    /// Not text.
    #[error("this is not text")]
    Binary,
    /// Larger than [`MOST`].
    #[error("this file is too large")]
    TooLarge,
    /// It was no longer wanted.
    #[error("cancelled")]
    Cancelled,
    /// The system refused.
    #[error(transparent)]
    Failed(#[from] io::Error),
}

/// The most bytes of a file that are read. Asked of the file once it is open and
/// while it is read, as it can be another one by then, or grow.
pub const MOST: u64 = 16 << 20;

/// How much is read between two looks at whether it is still wanted.
const STEP: u64 = 1 << 20;

/// Git's own measure: a NUL this near the start makes a file binary.
const BINARY: usize = 8000;

/// Read the file at `path` below `worktree`, unless `cancel` is set first.
/// The stamp is taken before the text, so a write in between shows as a newer
/// stamp later and is never missed.
pub fn read(worktree: &Path, path: &Path, cancel: &AtomicBool) -> Result<Working, Unread> {
    let (folder, name) = folder(worktree, path)?;
    let mut file = file(&folder, name)?;
    let stamp = Stamp::of(&file)?;
    let is_executable = file.metadata()?.mode() & 0o100 != 0;
    if stamp.size > MOST {
        return Err(Unread::TooLarge);
    }
    let mut bytes = Vec::new();
    // One byte more, so the end is found without growing.
    bytes
        .try_reserve_exact(
            usize::try_from(stamp.size)
                .unwrap_or(usize::MAX)
                .saturating_add(1),
        )
        .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Unread::Cancelled);
        }
        let first = bytes.is_empty();
        if (&mut file).take(STEP).read_to_end(&mut bytes)? == 0 {
            break;
        }
        if bytes.len() as u64 > MOST {
            return Err(Unread::TooLarge);
        }
        if first && memchr::memchr(0, &bytes[..bytes.len().min(BINARY)]).is_some() {
            return Err(Unread::Binary);
        }
    }
    let (text, damaged) = match String::from_utf8(bytes) {
        Ok(text) => (text, false),
        Err(error) => (String::from_utf8_lossy(error.as_bytes()).into_owned(), true),
    };
    Ok(Working {
        text,
        damaged,
        is_executable,
        stamp,
    })
}

/// Open the folder below `worktree` that `path` leads into, and give the name
/// of the file in it.
pub(crate) fn folder<'a>(worktree: &Path, path: &'a Path) -> Result<(OwnedFd, &'a OsStr), Unread> {
    let mut names = Vec::new();
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(Unread::Outside);
        };
        // Also as a disk that ignores case would find it.
        if name.eq_ignore_ascii_case(".git") {
            return Err(Unread::Git);
        }
        names.push(name);
    }
    let name = names.pop().ok_or(Unread::Outside)?;
    let folder = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    // The worktree itself was chosen by the person, by a link or not.
    let mut parent = match open(worktree, folder, Mode::empty()) {
        Ok(parent) => parent,
        Err(Errno::NOENT | Errno::NOTDIR) => return Err(Unread::Missing),
        Err(error) => return Err(io::Error::from(error).into()),
    };
    for name in names {
        parent = openat(&parent, name, folder | OFlags::NOFOLLOW, Mode::empty())
            .map_err(|error| refused(&parent, name, error))?;
    }
    Ok((parent, name))
}

/// Open the regular file of that name in a folder.
pub(crate) fn file(folder: &OwnedFd, name: &OsStr) -> Result<File, Unread> {
    // A pipe without a writer would otherwise hold the open for good.
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file =
        openat(folder, name, flags, Mode::empty()).map_err(|error| refused(folder, name, error))?;
    let file = File::from(file);
    if !file.metadata()?.is_file() {
        return Err(Unread::NotAFile);
    }
    Ok(file)
}

/// Say what stood in the way at `name`. Systems differ in the error they give
/// for a link, so look at what is there.
fn refused(parent: &OwnedFd, name: &OsStr, error: Errno) -> Unread {
    if error == Errno::NOENT {
        return Unread::Missing;
    }
    match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => match FileType::from_raw_mode(stat.st_mode) {
            FileType::Symlink => Unread::Link,
            // Where a folder of the path should be.
            FileType::RegularFile if error == Errno::NOTDIR => Unread::Missing,
            FileType::RegularFile | FileType::Directory => io::Error::from(error).into(),
            _ => Unread::NotAFile,
        },
        Err(Errno::NOENT) => Unread::Missing,
        Err(_) => io::Error::from(error).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, process::Command};

    fn read_at(worktree: &Path, path: &str) -> Result<Working, Unread> {
        read(worktree, Path::new(path), &AtomicBool::new(false))
    }

    #[test]
    fn text_comes_as_it_is_on_disk_and_other_encodings_are_marked() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        fs::create_dir(root.join("src")).unwrap();
        let mixed = "\u{feff}one\r\ntwo\nthree\rfour";
        fs::write(root.join("src/a.rs"), mixed).unwrap();
        fs::write(root.join("latin"), b"caf\xe9\n").unwrap();
        fs::write(root.join("empty"), "").unwrap();
        fs::write(root.join("image"), b"\x89PNG\0\0").unwrap();

        let source = read_at(root, "src/a.rs").unwrap();
        assert_eq!((source.text.as_str(), source.damaged), (mixed, false));
        let latin = read_at(root, "latin").unwrap();
        assert_eq!(
            (latin.text.as_str(), latin.damaged),
            ("caf\u{fffd}\n", true)
        );
        assert_eq!(read_at(root, "empty").unwrap().text, "");
        assert!(matches!(read_at(root, "image"), Err(Unread::Binary)));

        let cancelled = read(root, Path::new("empty"), &AtomicBool::new(true));
        assert!(matches!(cancelled, Err(Unread::Cancelled)));
    }

    #[test]
    fn a_write_changes_the_stamp() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a");
        fs::write(&file, "one").unwrap();
        let before = read_at(folder.path(), "a").unwrap().stamp;
        assert_eq!(read_at(folder.path(), "a").unwrap().stamp, before);
        fs::write(&file, "three").unwrap();
        assert_ne!(read_at(folder.path(), "a").unwrap().stamp, before);
    }

    /// Whoever asks can have seen it while it was smaller.
    #[test]
    fn a_file_that_is_too_large_is_not_read() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("log");
        // Its start is text, and the rest a hole.
        fs::write(&path, "x".repeat(BINARY)).unwrap();
        let file = File::options().write(true).open(&path).unwrap();
        file.set_len(MOST).unwrap();
        assert!(read_at(folder.path(), "log").is_ok());
        file.set_len(MOST + 1).unwrap();
        let read = read_at(folder.path(), "log");
        assert!(matches!(read, Err(Unread::TooLarge)));
    }

    #[test]
    fn nothing_is_read_through_a_link_or_outside_the_worktree_or_from_git() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("worktree");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/config"), "x").unwrap();
        fs::write(root.join("a"), "x").unwrap();
        fs::write(folder.path().join("secret"), "x").unwrap();
        symlink(folder.path().join("secret"), root.join("file-link")).unwrap();
        symlink(folder.path(), root.join("folder-link")).unwrap();

        assert!(matches!(read_at(&root, "../secret"), Err(Unread::Outside)));
        assert!(matches!(read_at(&root, "/etc/hosts"), Err(Unread::Outside)));
        assert!(matches!(read_at(&root, ""), Err(Unread::Outside)));
        assert!(matches!(read_at(&root, ".git/config"), Err(Unread::Git)));
        assert!(matches!(read_at(&root, "a/.GIT/config"), Err(Unread::Git)));
        assert!(matches!(read_at(&root, "file-link"), Err(Unread::Link)));
        assert!(matches!(
            read_at(&root, "folder-link/secret"),
            Err(Unread::Link)
        ));

        // The worktree itself may be reached by one.
        let link = folder.path().join("link");
        symlink(&root, &link).unwrap();
        assert_eq!(read_at(&link, "a").unwrap().text, "x");
    }

    #[test]
    fn what_is_no_file_says_so_and_a_pipe_does_not_hold_the_reader() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("a"), "x").unwrap();
        let made = Command::new("mkfifo").arg(root.join("pipe")).status();
        assert!(made.unwrap().success());

        assert!(matches!(read_at(root, "pipe"), Err(Unread::NotAFile)));
        assert!(matches!(read_at(root, "src"), Err(Unread::NotAFile)));
        assert!(matches!(read_at(root, "gone"), Err(Unread::Missing)));
        assert!(matches!(read_at(root, "gone/b"), Err(Unread::Missing)));
        assert!(matches!(read_at(root, "a/b"), Err(Unread::Missing)));
        assert!(matches!(
            read_at(&root.join("gone"), "a"),
            Err(Unread::Missing)
        ));
    }
}
