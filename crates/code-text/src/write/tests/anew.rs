//! A file that is gone is made anew.

use std::cell::Cell;

use super::*;

impl Disk {
    /// The file is gone, and its folder is there.
    pub(super) fn gone() -> Self {
        let disk = Self::new();
        fs::remove_file(disk.file()).unwrap();
        disk
    }

    pub(super) fn save_anew(&self, is_executable: bool, stop: Stop) -> Written {
        let (text, path) = (Text::new(TYPED), Path::new("src/file"));
        write_anew_with(&self.at("worktree"), path, &text, is_executable, stop)
    }

    /// The same, with something done by others right before a step.
    fn save_anew_while(&self, when: Step, deed: impl Fn(&Self)) -> Written {
        self.save_anew(false, &mut |step| {
            if step == when {
                deed(self);
            }
            Ok(())
        })
    }
}

/// What another program does.
type Does = fn(&Disk);

/// The steps before the file has its name, but for the first.
const BEFORE: [Step; 7] = [
    Step::Create,
    Step::Unshare,
    Step::Fill,
    Step::Mode,
    Step::Settle,
    Step::Compare,
    Step::Exchange,
];

#[test]
fn a_file_made_anew_has_every_byte_and_is_for_its_owner_alone() {
    let text = Text::new("\u{feff}one\r\ntwo\nthree\rfour");
    for (is_executable, mode) in [(false, 0o600), (true, 0o700)] {
        let disk = Disk::gone();
        let (worktree, path) = (disk.at("worktree"), Path::new("src/file"));
        let written = write_anew_with(&worktree, path, &text, is_executable, &mut |step| {
            if BEFORE[1..].contains(&step) {
                assert_eq!(open_to(&disk).0 & 0o077, 0, "{step:?}");
            }
            Ok(())
        });
        let saved = written.result.unwrap();
        assert!(saved.is_synced);
        let bytes: String = text.chunks().collect();
        assert_eq!(disk.texts(), [("file".to_owned(), bytes)]);
        let now = File::open(disk.file()).unwrap();
        assert_eq!(now.metadata().unwrap().mode() & 0o7777, mode);
        assert!(Stamp::of(&now).unwrap().is_same_file(&saved.stamp));
    }
}

/// Another program makes something at the path, also right before our file gets that
/// name.
#[test]
fn nothing_is_ever_replaced_by_a_file_made_anew() {
    let deeds: [(&str, Does); 3] = [
        ("changed", |disk| fs::write(disk.file(), AGENT).unwrap()),
        ("no file", |disk| fs::create_dir(disk.file()).unwrap()),
        ("link", |disk| {
            fs::write(disk.at("secret"), AGENT).unwrap();
            symlink(disk.at("secret"), disk.file()).unwrap();
        }),
    ];
    let there = |disk: &Disk| {
        let data = fs::symlink_metadata(disk.file()).unwrap();
        (data.ino(), data.mode())
    };
    for step in [Step::Read].into_iter().chain(BEFORE) {
        for (word, deed) in deeds {
            let disk = Disk::gone();
            let made = Cell::new(None);
            let mut written = disk.save_anew_while(step, |disk| {
                deed(disk);
                made.set(Some(there(disk)));
            });
            assert_eq!(written.word(), word, "{step:?}: {:?}", written.result);
            assert_eq!(Some(there(&disk)), made.get(), "{step:?}, {word}");
            if let Err(Unwritten::Changed(now)) = &written.result {
                assert_eq!(now.text, AGENT);
            }
            if word != "no file" {
                assert_eq!(fs::read_to_string(disk.file()).unwrap(), AGENT);
            }
            disk.check(&mut written, &[]);
        }
    }
}

#[test]
fn no_folder_is_made_for_a_file_made_anew() {
    for step in [Step::Read].into_iter().chain(BEFORE) {
        let disk = Disk::gone();
        let mut written = disk.save_anew_while(step, |disk| {
            fs::remove_dir_all(disk.at("worktree/src")).unwrap();
        });
        // Never as news of the file, or nobody would hear why it is not there.
        assert_eq!(written.word(), "failed", "{step:?}: {:?}", written.result);
        if matches!(step, Step::Read | Step::Create) {
            let why = written.result.as_ref().unwrap_err().to_string();
            assert_eq!(why, "its folder is no longer there");
        }
        assert!(!disk.at("worktree/src").exists());
        disk.check(&mut written, &[]);
    }
}

#[test]
fn a_file_made_anew_in_a_folder_that_was_moved_does_not_count_as_saved() {
    let moves = |disk: &Disk| Deed::Move.by(disk, "");
    let disk = Disk::gone();
    let mut written = disk.save_anew_while(Step::Compare, moves);
    assert_eq!(written.word(), "failed", "{:?}", written.result);
    disk.check(&mut written, &[]);

    // It has its name by the time of the last look, and others can have it open.
    for step in [Step::Exchange, Step::Look] {
        let disk = Disk::gone();
        let written = disk.save_anew_while(step, moves);
        assert_eq!(written.word(), "failed", "{step:?}: {:?}", written.result);
        assert_eq!(fs::read_to_string(disk.at("moved/file")).unwrap(), TYPED);
        assert!(!disk.at("worktree/src").exists());
        assert_eq!(written.left, None);
    }
}

#[test]
fn a_file_that_cannot_be_made_anew_leaves_nothing_behind() {
    let fail = |at: Step, error: Errno| {
        let disk = Disk::gone();
        let written = disk.save_anew(false, &mut |step| {
            if step == at {
                return Err(error.into());
            }
            Ok(())
        });
        (disk, written)
    };
    for step in [Step::Read].into_iter().chain(BEFORE) {
        let (disk, mut written) = fail(step, Errno::IO);
        assert_eq!(written.word(), "failed", "{step:?}");
        disk.check(&mut written, &[]);
    }
    for error in [Errno::INVAL, Errno::NOSYS, Errno::NOTSUP] {
        let (disk, mut written) = fail(Step::Exchange, error);
        let is_so = matches!(written.result, Err(Unwritten::Refused(Refused::Exchange)));
        assert!(is_so, "{:?}", written.result);
        disk.check(&mut written, &[]);
    }

    // Saved all the same, but not for certain after a power failure.
    let (disk, written) = fail(Step::Sync, Errno::IO);
    assert!(!written.result.unwrap().is_synced);
    assert_eq!(fs::read_to_string(disk.file()).unwrap(), TYPED);

    // One that could not be opened again is not even begun.
    let disk = Disk::gone();
    let (worktree, path) = (disk.at("worktree"), Path::new("src/file"));
    let text = Text::new(&"x".repeat(reading::MOST as usize + 1));
    let written = write_anew_with(&worktree, path, &text, false, &mut |step| {
        panic!("{step:?}")
    });
    let is_so = matches!(
        written.result,
        Err(Unwritten::Refused(Refused::TooLarge(1)))
    );
    assert!(is_so, "{:?}", written.result);
}

/// A file system in a program of its own does not always know.
#[test]
fn a_file_that_got_its_name_though_that_is_said_to_have_failed_is_saved() {
    let disk = Disk::gone();
    let src = disk.at("worktree/src");
    let written = disk.save_anew(false, &mut |step| {
        if step == Step::Exchange {
            fs::rename(src.join(disk.ours().0), disk.file()).unwrap();
            return Err(Errno::INTR.into());
        }
        Ok(())
    });
    assert!(written.is_saved(), "{:?}", written.result);
    assert_eq!(disk.texts(), [("file".to_owned(), TYPED.to_owned())]);
}
