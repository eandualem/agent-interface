//! Making a file that is gone anew.
//!
//! The text goes into a file of its own here too, and that one gets the name only
//! if nothing has it. So nothing is ever replaced, whatever another program puts
//! there meanwhile. Nor is a folder made. Whom the file that is gone was open to is
//! not known, so the new one is for its owner alone.

use std::{
    ffi::OsStr,
    fs::{File, Permissions},
    io,
    os::unix::fs::PermissionsExt as _,
    path::Path,
};

use rustix::{
    fs::{RenameFlags, renameat_with},
    io::Errno,
};

use super::{
    Save, Saved, Step, Stop, Unwritten, Written, create, fits, is_missing, is_there, like, moved,
    not_renamed,
};
use crate::{
    reading::{self, Stamp, Unread},
    text::Text,
};

/// Make the file at `path` below `worktree`, with this text. Its owner may run it if
/// it `is_executable`.
pub(crate) fn write_anew_with(
    worktree: &Path,
    path: &Path,
    text: &Text,
    is_executable: bool,
    stop: Stop,
) -> Written {
    // No other text is to give way.
    let mut save = Save::new(worktree, path, text, text, stop);
    let result = save.run_anew(is_executable);
    save.written(result)
}

impl Save<'_> {
    fn run_anew(&mut self, is_executable: bool) -> Result<Saved, Unwritten> {
        fits(self.text)?;
        (self.stop)(Step::Read)?;
        let (folder, name) =
            reading::folder(self.worktree, self.path).map_err(|why| match why {
                Unread::Missing => folder_is_gone(),
                why => why.into(),
            })?;
        (self.stop)(Step::Create)?;
        let (short, new) = match create(&folder) {
            Ok(made) => made,
            Err(Errno::NOENT) => return Err(folder_is_gone()),
            Err(error) => return Err(io::Error::from(error).into()),
        };
        let filled = self.fill_anew(&new, is_executable).and_then(|()| {
            // Whatever is wrong with this one is no news of the file at the path.
            let ours = reading::file(&folder, &short).map_err(io::Error::other)?;
            let stamp = Stamp::of(&new)?;
            (self.stop)(Step::Compare)?;
            if self.is_in(&folder) {
                Ok((ours, stamp))
            } else {
                Err(moved())
            }
        });
        let (ours, stamp) = match filled {
            Ok(filled) => filled,
            Err(error) => {
                self.take_away(&folder, &short, &new);
                return Err(error);
            }
        };
        // Closed later, it would tell every watcher of a write to the file.
        drop(new);

        let renamed = (self.stop)(Step::Exchange).and_then(|()| {
            let flags = RenameFlags::NOREPLACE;
            Ok(renameat_with(
                &folder,
                short.as_os_str(),
                &folder,
                name,
                flags,
            )?)
        });
        if let Err(error) = renamed {
            // Interrupted, it can have happened all the same.
            let has = |name: &OsStr| is_there(&folder, name, &ours).ok();
            if (has(&short), has(name)) != (Some(false), Some(true)) {
                self.take_away(&folder, &short, &ours);
                // Systems can differ in the error they give for what is there.
                return Err(if is_missing(&folder, name) {
                    not_renamed(error)
                } else {
                    self.read_there()
                });
            }
        }
        // It is the file now, and others can have it open. So it stays, whatever
        // comes.
        (self.stop)(Step::Look)?;
        if !self.is_in(&folder) {
            return Err(moved());
        }
        Ok(self.saved(folder, stamp))
    }

    /// Write the text into the new file. It is open to nobody else, at no moment.
    fn fill_anew(&mut self, new: &File, is_executable: bool) -> Result<(), Unwritten> {
        (self.stop)(Step::Unshare)?;
        like::unshare(None, new)?;
        (self.stop)(Step::Fill)?;
        self.put_text(new)?;
        (self.stop)(Step::Mode)?;
        if is_executable {
            new.set_permissions(Permissions::from_mode(0o700))?;
        }
        (self.stop)(Step::Settle)?;
        Ok(new.sync_all()?)
    }
}

/// Not [`Unread::Missing`]: that the file is gone is known, and this is why it stays
/// so.
fn folder_is_gone() -> Unwritten {
    io::Error::other("its folder is no longer there").into()
}
