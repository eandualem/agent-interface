//! Writing one working file, so that nobody's text is lost.
//!
//! An agent may write the same file at any moment, and its tools would honour
//! no lock. So the new text goes into a file of its own beside the old one,
//! and the two exchange their names in one step. What came out is looked at
//! only then: if it is not the text that the person's was made from, the two
//! change back. `ARCHITECTURE.md` says what stays open.
//!
//! This reads and writes the disk and waits for it, so it belongs in the
//! background.

mod anew;
mod late;
mod like;
#[cfg(not(target_os = "macos"))]
mod list;

use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, BufWriter, Write as _},
    os::fd::OwnedFd,
    path::Path,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

use rustix::{
    fs::{
        AtFlags, Mode, OFlags, RenameFlags, Stat, fstat, openat, renameat_with, statat, unlinkat,
    },
    io::Errno,
};

#[cfg(target_os = "macos")]
use agent_interface_native_fs::access_list as list;
pub(crate) use anew::write_anew_with;
use late::holds;
pub use late::{Late, Start};
use like::{Traits, is_unsupported};
use list::List;

use crate::{
    reading::{self, Stamp, Unread, Working},
    text::Text,
};

/// What came of writing a file.
#[derive(Debug)]
pub struct Written {
    /// Only [`Saved`] means that the text is in the file.
    pub result: Result<Saved, Unwritten>,
    /// A file that stood at the path and has no name any more. It can come
    /// with any result.
    pub late: Option<Late>,
    /// A name in the same folder that could not be removed. It is that of the
    /// file we made, or of the old one after the exchange.
    pub left: Option<OsString>,
}

/// The text is in the file. From now on the person's text rests on it, and
/// what the disk holds is to be compared with it, never with what was typed
/// since.
#[derive(Clone, Copy, Debug)]
pub struct Saved {
    /// Which file this is now. Exchanging the names changes it once more, so
    /// the next look at the file finds another stamp and the same text.
    pub stamp: Stamp,
    /// It is also certain to be there after a power failure.
    pub is_synced: bool,
}

/// Why a text was not saved. The person's text still counts as unsaved.
#[derive(Debug, thiserror::Error)]
pub enum Unwritten {
    /// Another program changed the file. This is what it holds now.
    #[error("another program has changed this file")]
    Changed(Working),
    /// The exchange was cut short, by other programs that wrote the file
    /// meanwhile or by the file system. One version is now under this name in
    /// the same folder: it can be the newer one or the older one, or the only
    /// one that another program's text is in.
    #[error("saving was interrupted, and one version of this file is now in {}", .0.display())]
    Kept(OsString),
    /// The file cannot even be read.
    #[error(transparent)]
    Unread(#[from] Unread),
    /// It cannot be written without losing something.
    #[error(transparent)]
    Refused(#[from] Refused),
    /// The system refused, or the file did not hold still.
    #[error(transparent)]
    Failed(#[from] io::Error),
}

/// What about a file would be lost by writing it, or could not be read again.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    /// Without it another program's text could be overwritten unseen.
    #[error("this disk cannot exchange two files in one step, which saving safely needs")]
    Exchange,
    /// The new text would be under one of them only.
    #[error("this file has more than one name on the disk, and saving would part them")]
    Links,
    /// An exchange needs no right to write the file itself, so nothing else
    /// would keep a locked one.
    #[error("this file is read-only")]
    ReadOnly,
    /// It belongs to somebody else, or to a group we are not in.
    #[error("the owner, group or permissions of this file cannot be kept")]
    Owner,
    /// One of its extended attributes, by name.
    #[error("the attribute {0} of this file cannot be kept")]
    Attribute(String),
    /// Who else may use it.
    #[error("the access list of this file cannot be kept")]
    List,
    /// On a Mac: whom a folder shares its files with is on each of them from
    /// the moment it is made.
    #[error(
        "its folder shares new files with others, and this file is not shared like that: \
         save it elsewhere, or give it the folder's sharing"
    )]
    Shared,
    /// Reading stops at [`reading::MOST`], and the text was over that by so many bytes.
    /// These words stay while somebody takes out as much.
    #[error("this text was {} over the {} MB that Code can open", size(.0), reading::MOST >> 20)]
    TooLarge(u64),
}

/// So many bytes in words, and never less than there are: somebody goes by it who has
/// to take out as much.
fn size(bytes: &u64) -> String {
    const MB: u64 = 1 << 20;
    if *bytes < MB {
        return format!("{} KB", bytes.div_ceil(1 << 10));
    }
    let tenths = (bytes * 10).div_ceil(MB);
    format!("{}.{} MB", tenths / 10, tenths % 10)
}

/// Whether a file with this text can be read again. A mark at the start and the line
/// endings are in the text as they are written, so they count.
fn fits(text: &Text) -> Result<(), Refused> {
    match (text.end() as u64).saturating_sub(reading::MOST) {
        0 => Ok(()),
        over => Err(Refused::TooLarge(over)),
    }
}

/// Write `text` into the file at `path` below `worktree`, if that still holds
/// `shown`, the text that `text` was made from.
pub fn write(worktree: &Path, path: &Path, shown: &Text, text: &Text) -> Written {
    write_with(worktree, path, shown, text, &mut |_| Ok(()))
}

/// What comes next. Tests stop there to be the other program, or let it fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The file is opened and read.
    Read,
    /// It is asked whether the file may be replaced.
    Ask,
    /// The file beside it is made.
    Create,
    /// What it got from the folder is looked at, while it is empty.
    Unshare,
    /// The text is written into it.
    Fill,
    /// It is given to the owner and the group, with the attributes.
    Own,
    /// It gets the access list.
    List,
    /// It gets the mode.
    Mode,
    /// It is looked at and synced.
    Settle,
    /// The folder is opened again.
    Compare,
    /// The two exchange their names.
    Exchange,
    /// What came out is looked at.
    Look,
    /// The name of a file of ours is removed.
    Remove,
    /// The folder is synced.
    Sync,
    /// The two exchange their names again.
    Back,
    /// What came out of that is looked at.
    LookBack,
    /// The path is read once more, to say what is there.
    Anew,
}

pub(crate) type Stop<'a> = &'a mut dyn FnMut(Step) -> io::Result<()>;

pub(crate) fn write_with(
    worktree: &Path,
    path: &Path,
    shown: &Text,
    text: &Text,
    stop: Stop,
) -> Written {
    let mut save = Save::new(worktree, path, shown, text, stop);
    let result = save.run();
    save.written(result)
}

struct Save<'a> {
    worktree: &'a Path,
    path: &'a Path,
    shown: &'a Text,
    text: &'a Text,
    stop: Stop<'a>,
    late: Option<Late>,
    left: Option<OsString>,
}

/// What is wrong with the file that came out. The first that holds counts: in
/// another folder nothing at the path is ours to speak of, and a program that
/// writes a file anew often changes its mode with it.
enum Other {
    Folder,
    Text,
    Traits,
}

impl<'a> Save<'a> {
    fn new(
        worktree: &'a Path,
        path: &'a Path,
        shown: &'a Text,
        text: &'a Text,
        stop: Stop<'a>,
    ) -> Self {
        Self {
            worktree,
            path,
            shown,
            text,
            stop,
            late: None,
            left: None,
        }
    }

    fn written(self, result: Result<Saved, Unwritten>) -> Written {
        Written {
            result,
            late: self.late,
            left: self.left,
        }
    }

    fn run(&mut self) -> Result<Saved, Unwritten> {
        (self.stop)(Step::Read)?;
        let (folder, name) = reading::folder(self.worktree, self.path)?;
        let old = reading::file(&folder, name)?;
        let was = Traits::of(&old)?;
        if was.links == 0 || !holds(&old, self.shown)? {
            return Err(self.read_anew());
        }
        fits(self.text)?;
        (self.stop)(Step::Ask)?;
        like::may_go(&folder, name, &was).map_err(|why| self.or_anew(why))?;

        (self.stop)(Step::Create)?;
        let (short, new) = match create(&folder) {
            Ok(made) => made,
            // The folder itself was removed.
            Err(Errno::NOENT) => return Err(self.read_anew()),
            Err(error) => return Err(io::Error::from(error).into()),
        };
        let filled = self.fill(&folder, name, &old, &was, &new).and_then(|list| {
            // Taken after the exchange, the stamp could be that of a write by
            // somebody else.
            let ours = (reading::file(&folder, &short)?, Stamp::of(&new)?, list);
            (self.stop)(Step::Compare)?;
            if self.is_in(&folder) {
                Ok(ours)
            } else {
                Err(moved())
            }
        });
        let (ours, stamp, list) = match filled {
            Ok(filled) => filled,
            Err(error) => {
                self.take_away(&folder, &short, &new);
                return Err(self.or_anew(error));
            }
        };
        // Closed later, it would tell every watcher of a write to the file.
        drop(new);

        if let Err(error) = self.exchange(Step::Exchange, &folder, name, &short) {
            // Interrupted, it can have happened all the same: a file system
            // that is a program of its own does not always know. Then the only
            // copy of what another program wrote can be under the short name.
            if is_there(&folder, &short, &ours).is_err() {
                return Err(Unwritten::Kept(short));
            }
            self.take_away(&folder, &short, &ours);
            return Err(match Errno::from_io_error(&error) {
                Some(Errno::NOENT) if is_missing(&folder, name) => self.read_anew(),
                _ => not_renamed(error),
            });
        }
        match self.look(&folder, &short, &was, list.as_ref()) {
            Ok(old) => {
                self.take_away(&folder, &short, &old);
                self.late = Some(Late::new(old, self.shown));
                Ok(self.saved(folder, stamp))
            }
            Err(other) => Err(self.back(&folder, name, short, stamp, other)),
        }
    }

    /// The text is in the file, which is this one now.
    fn saved(&mut self, folder: OwnedFd, stamp: Stamp) -> Saved {
        let synced = (self.stop)(Step::Sync).and_then(|()| File::from(folder).sync_all());
        Saved {
            stamp,
            is_synced: synced.is_ok(),
        }
    }

    /// Write the text into the new file and make it like the old one. Nobody
    /// who may not read or write that one may do so with this one, at no
    /// moment. So the order counts, and each step only follows if the one
    /// before it went. Gives back the access list that both have now.
    fn fill(
        &mut self,
        folder: &OwnedFd,
        name: &OsStr,
        old: &File,
        was: &Traits,
        new: &File,
    ) -> Result<Option<List>, Unwritten> {
        (self.stop)(Step::Unshare)?;
        like::unshare(Some(old), new)?;
        (self.stop)(Step::Fill)?;
        self.put_text(new)?;
        (self.stop)(Step::Own)?;
        like::own(old, was, new)?;
        (self.stop)(Step::List)?;
        // Nothing goes onto the new file before it is known to belong together.
        // The list is the same before and after the look at the mode and the
        // group, so they stood side by side. Of two moments they could let in
        // somebody whom the file let in at neither.
        let list = List::of(old)?;
        if Traits::of(old)? != *was || List::of(old)? != list {
            return Err(self.unlike(folder, name));
        }
        like::share(list.as_ref(), new)?;
        (self.stop)(Step::Mode)?;
        like::open_up(was, new)?;
        (self.stop)(Step::Settle)?;
        like::check(old, was, new)?;
        new.sync_all()?;
        Ok(list)
    }

    fn put_text(&self, new: &File) -> io::Result<()> {
        let mut into = BufWriter::new(new);
        for chunk in self.text.chunks() {
            into.write_all(chunk.as_bytes())?;
        }
        into.flush()
    }

    /// Whether the folder is still the one that the path leads into. An agent
    /// can have moved it, also out of the worktree.
    fn is_in(&self, folder: &OwnedFd) -> bool {
        let Ok((now, _)) = reading::folder(self.worktree, self.path) else {
            return false;
        };
        match (fstat(folder), fstat(&now)) {
            (Ok(one), Ok(other)) => is_same_file(&one, &other),
            _ => false,
        }
    }

    fn exchange(
        &mut self,
        step: Step,
        folder: &OwnedFd,
        name: &OsStr,
        short: &OsStr,
    ) -> io::Result<()> {
        (self.stop)(step)?;
        renameat_with(folder, short, folder, name, RenameFlags::EXCHANGE)?;
        Ok(())
    }

    /// Look at what came out from under the path. Only the file that was read
    /// before, with the text that was shown, may give way. `list` is the one
    /// that ours got from it.
    fn look(
        &mut self,
        folder: &OwnedFd,
        short: &OsStr,
        was: &Traits,
        list: Option<&List>,
    ) -> Result<File, Other> {
        let old = (self.stop)(Step::Look)
            .map_err(Unread::from)
            .and_then(|()| {
                let file = reading::file(folder, short)?;
                let stamp = Stamp::of(&file)?;
                // The same stamp after the read: nobody was writing meanwhile.
                let is_shown = holds(&file, self.shown)? && Stamp::of(&file)? == stamp;
                Ok(is_shown.then_some(file))
            });
        if !self.is_in(folder) {
            return Err(Other::Folder);
        }
        let Ok(Some(old)) = old else {
            return Err(Other::Text);
        };
        // Somebody can be kept out by the list alone, with the mode as it was.
        let is_like =
            Traits::of(&old).and_then(|is| Ok(is == *was && List::of(&old)?.as_ref() == list));
        match is_like {
            Ok(true) => Ok(old),
            _ => Err(Other::Traits),
        }
    }

    /// Put back what came out, once, and say why nothing was saved.
    fn back(
        &mut self,
        folder: &OwnedFd,
        name: &OsStr,
        short: OsString,
        stamp: Stamp,
        other: Other,
    ) -> Unwritten {
        // From here on the short name can hold what another program wrote, or
        // the only copy there is. So whatever goes wrong, it stays.
        let ours = self
            .exchange(Step::Back, folder, name, &short)
            .and_then(|()| (self.stop)(Step::LookBack))
            .map_err(Unread::from)
            .and_then(|()| {
                let file = reading::file(folder, &short)?;
                let is_ours = Stamp::of(&file)?.is_same_file(&stamp) && holds(&file, self.text)?;
                Ok(is_ours.then_some(file))
            });
        let Ok(Some(ours)) = ours else {
            // Removed by others, with the folder for one, it is nothing to name.
            if is_missing(folder, &short) {
                return self.read_anew();
            }
            return Unwritten::Kept(short);
        };
        self.take_away(folder, &short, &ours);
        // It stood at the path for a moment, and a program can have opened it.
        self.late = Some(Late::new(ours, self.text));
        match other {
            Other::Folder => moved(),
            Other::Text => self.read_anew(),
            Other::Traits => self.unlike(folder, name),
        }
    }

    /// Say what is at the path now, if it is no longer as it was when it was
    /// looked at.
    fn unlike(&mut self, folder: &OwnedFd, name: &OsStr) -> Unwritten {
        let why = self.read_anew();
        if !matches!(why, Unwritten::Failed(_)) {
            return why;
        }
        // The same text: somebody has locked it, for one.
        let now = reading::file(folder, name)
            .map_err(Unwritten::from)
            .and_then(|file| like::may_go(folder, name, &Traits::of(&file)?));
        now.err().map_or(why, |now| self.or_anew(now))
    }

    /// What to say in the place of an answer. What was missing in the folder we
    /// hold can be there again: an agent may have made the folder anew.
    fn or_anew(&mut self, why: Unwritten) -> Unwritten {
        match why {
            Unwritten::Unread(Unread::Missing) => self.read_anew(),
            why => why,
        }
    }

    /// Say what is at the path now. What was read from the file before can
    /// have been half written.
    fn read_anew(&mut self) -> Unwritten {
        match self.read_there() {
            // Not called changed, as there is no other text to show.
            Unwritten::Changed(read)
                if !read.damaged && self.shown.is_same(&Text::new(&read.text)) =>
            {
                unsteady()
            }
            why => why,
        }
    }

    /// The same, whatever text it is.
    fn read_there(&mut self) -> Unwritten {
        let read = (self.stop)(Step::Anew)
            .map_err(Unread::from)
            .and_then(|()| reading::read(self.worktree, self.path, &AtomicBool::new(false)));
        read.map_or_else(Unwritten::from, Unwritten::Changed)
    }

    /// Remove the name of a file that is ours, or that was looked at. Nothing
    /// else about it changes: it may have got another name meanwhile, with a
    /// reader of its own.
    fn take_away(&mut self, folder: &OwnedFd, short: &OsStr, file: &File) {
        let gone = (self.stop)(Step::Remove).and_then(|()| remove(folder, short, file));
        if gone.is_err() {
            self.left = Some(short.to_owned());
        }
    }
}

fn moved() -> Unwritten {
    io::Error::other("the folder of this file was moved while it was being saved").into()
}

/// Why the file system did not rename as it was told to.
fn not_renamed(error: io::Error) -> Unwritten {
    match Errno::from_io_error(&error) {
        Some(Errno::INVAL | Errno::NOSYS) => Refused::Exchange.into(),
        Some(error) if is_unsupported(error) => Refused::Exchange.into(),
        _ => error.into(),
    }
}

fn unsteady() -> Unwritten {
    io::Error::other("another program was changing this file while it was being saved").into()
}

fn is_missing(folder: &OwnedFd, name: &OsStr) -> bool {
    statat(folder, name, AtFlags::SYMLINK_NOFOLLOW).err() == Some(Errno::NOENT)
}

/// Whether there is something under a name. It is an error if that is another
/// file than this one, or if nobody can tell.
fn is_there(folder: &OwnedFd, name: &OsStr, file: &File) -> io::Result<bool> {
    match statat(folder, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(there) if is_same_file(&there, &fstat(file)?) => Ok(true),
        Ok(_) => Err(io::Error::other("another file has this name now")),
        Err(Errno::NOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Remove a name, if it is still that of this file.
fn remove(folder: &OwnedFd, name: &OsStr, file: &File) -> io::Result<()> {
    if !is_there(folder, name, file)? || unlinkat(folder, name, AtFlags::empty()).is_ok() {
        return Ok(());
    }
    // On a Mac its list can forbid that.
    like::unlock(file)?;
    if is_there(folder, name, file)? {
        unlinkat(folder, name, AtFlags::empty())?;
    }
    Ok(())
}

fn is_same_file(one: &Stat, other: &Stat) -> bool {
    (one.st_dev, one.st_ino) == (other.st_dev, other.st_ino)
}

/// Make an empty file in a folder, for nobody but us. Its name does not come
/// from the file's, which can be as long as a name may be.
fn create(folder: &OwnedFd) -> rustix::io::Result<(OsString, File)> {
    static NUMBER: AtomicU64 = AtomicU64::new(0);
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    loop {
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let name = format!(".saving-{}-{number}", std::process::id());
        match openat(folder, &name, flags, Mode::RUSR | Mode::WUSR) {
            Ok(file) => return Ok((name.into(), file.into())),
            // One that a crash has left.
            Err(Errno::EXIST) => {}
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests;
