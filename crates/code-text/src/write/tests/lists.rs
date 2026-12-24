//! Attributes and access lists, each system with its own.

use super::*;

/// What is on the file at a path, by its descriptor.
fn list_at(path: &Path) -> Option<List> {
    List::of(&File::open(path).unwrap()).unwrap()
}

/// The path of the one file of ours beside the file.
fn our_path(disk: &Disk) -> PathBuf {
    disk.at("worktree/src").join(disk.ours().0)
}

/// Save, and see at every step that the new file is open to others only while
/// it has the list of the old one, which may keep some of them out.
fn save_and_watch(disk: &Disk) -> Written {
    let list = list_at(&disk.file());
    let written = disk.save(&mut |step| {
        if BEFORE[1..].contains(&step) && open_to(disk).0 & 0o077 != 0 {
            assert_eq!(list_at(&our_path(disk)), list, "{step:?}");
        }
        Ok(())
    });
    if written.is_saved() {
        assert_eq!(list_at(&disk.file()), list);
        assert_eq!(fs::read_to_string(disk.file()).unwrap(), TYPED);
    } else {
        assert_eq!(disk.texts(), [("file".to_owned(), SHOWN.to_owned())]);
    }
    assert_eq!(written.left, None);
    written
}

/// Somebody is kept out of the file right before the exchange, by its list
/// alone: of the file there is, or of another one with the same text and mode
/// that comes in its place.
fn a_late_list_stays(is_other: bool, keep_out: impl Fn(&Path)) {
    let disk = Disk::new();
    let mut list = None;
    let written = disk.save(&mut |step| {
        if step == Step::Exchange {
            let file = disk.file();
            if is_other {
                let other = disk.at("worktree/src/other");
                fs::write(&other, SHOWN).unwrap();
                fs::set_permissions(&other, Permissions::from_mode(0o640)).unwrap();
                keep_out(&other);
                fs::rename(other, &file).unwrap();
            } else {
                keep_out(&file);
            }
            assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o640);
            list = list_at(&file);
        }
        Ok(())
    });
    assert!(list.is_some());
    assert_eq!(written.word(), "failed", "{:?}", written.result);
    assert_eq!(list_at(&disk.file()), list);
    assert_eq!(disk.texts(), [("file".to_owned(), SHOWN.to_owned())]);
    assert_eq!(written.left, None);
}

#[cfg(not(target_os = "macos"))]
mod linux {
    use std::ffi::CStr;

    use super::*;
    use crate::write::like::{LIST, attribute};
    use rustix::fs::{XattrFlags, fremovexattr, fsetxattr};

    /// What the owner may do, one user by name, who is ourselves, the group,
    /// all but the owner at most, and others. The fourth is what the mode shows
    /// for the group.
    fn list([owner, user, group, most, others]: [u16; 5]) -> Vec<u8> {
        let us = fs::metadata("/proc/self").unwrap().uid();
        let none = u32::MAX;
        let entries = [
            (0x01, owner, none),
            (0x02, user, us),
            (0x04, group, none),
            (0x10, most, none),
            (0x20, others, none),
        ];
        let mut bytes = 2_u32.to_le_bytes().to_vec();
        for (kind, may, id) in entries {
            bytes.extend(u16::to_le_bytes(kind));
            bytes.extend(u16::to_le_bytes(may));
            bytes.extend(u32::to_le_bytes(id));
        }
        bytes
    }

    fn set(path: &Path, name: &CStr, value: &[u8]) {
        fsetxattr(File::open(path).unwrap(), name, value, XattrFlags::empty()).unwrap();
    }

    #[test]
    fn a_file_keeps_its_attributes() {
        let disk = Disk::new();
        set(&disk.file(), c"user.note", "a text, é".as_bytes());
        set(&disk.file(), c"user.empty", b"");
        assert!(disk.save(&mut |_| Ok(())).is_saved());
        let file = File::open(disk.file()).unwrap();
        let note = attribute(&file, c"user.note").unwrap();
        assert_eq!(note, "a text, é".as_bytes());
        assert_eq!(attribute(&file, c"user.empty").unwrap(), b"");

        // One that is not as it should be in the end is named.
        let disk = Disk::new();
        let written = disk.save(&mut |step| {
            if step == Step::Settle {
                set(&our_path(&disk), c"user.more", b"x");
            }
            Ok(())
        });
        let Err(Unwritten::Refused(Refused::Attribute(name))) = written.result else {
            panic!("{:?}", written.result);
        };
        assert_eq!(name, "user.more");
        assert_eq!(disk.texts(), [("file".to_owned(), SHOWN.to_owned())]);
    }

    #[test]
    fn a_file_keeps_its_list_and_takes_none_from_its_folder() {
        for (own, handed) in [(true, false), (false, true), (true, true)] {
            let disk = Disk::new();
            fs::set_permissions(disk.file(), Permissions::from_mode(0o600)).unwrap();
            if own {
                set(&disk.file(), LIST, &list([6, 0, 4, 4, 4]));
            }
            if handed {
                let folder = disk.at("worktree/src");
                set(&folder, c"system.posix_acl_default", &list([7, 0, 7, 7, 7]));
                // A new file in it gets one.
                let new = disk.at("worktree/src/new");
                File::create(&new).unwrap();
                assert!(list_at(&new).is_some());
                fs::remove_file(new).unwrap();
            }
            assert_eq!(list_at(&disk.file()).is_some(), own);
            assert!(save_and_watch(&disk).is_saved());
            let mode = fs::metadata(disk.file()).unwrap().mode() & 0o777;
            assert_eq!(mode, if own { 0o644 } else { 0o600 });
        }
    }

    #[test]
    fn a_file_made_anew_takes_no_list_from_its_folder() {
        let disk = Disk::gone();
        let folder = disk.at("worktree/src");
        set(&folder, c"system.posix_acl_default", &list([7, 0, 7, 7, 7]));
        assert!(disk.save_anew(true, &mut |_| Ok(())).is_saved());
        assert_eq!(list_at(&disk.file()), None);
        assert_eq!(fs::metadata(disk.file()).unwrap().mode() & 0o777, 0o700);
    }

    #[test]
    fn a_list_from_another_moment_than_the_mode_is_never_given() {
        let disk = Disk::new();
        let file = disk.file();
        fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
        let mut ours = None;
        let written = disk.save(&mut |step| {
            assert_ne!(step, Step::Exchange);
            if step == Step::List {
                // Still there to be asked when its name is gone.
                ours = Some(File::open(our_path(&disk)).unwrap());
                set(&file, LIST, &list([6, 4, 4, 4, 0]));
            }
            Ok(())
        });
        assert_eq!(written.word(), "failed", "{:?}", written.result);
        let ours = ours.unwrap();
        assert_eq!(List::of(&ours).unwrap(), None);
        assert_eq!(ours.metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(disk.texts(), [("file".to_owned(), SHOWN.to_owned())]);
    }

    /// The group may not read it, though the mode says so.
    fn keep_out(file: &Path) {
        set(file, LIST, &list([6, 4, 0, 4, 0]));
    }

    #[test]
    fn a_list_that_is_set_right_before_the_exchange_stays() {
        a_late_list_stays(false, keep_out);
    }

    #[test]
    fn a_file_that_comes_right_before_the_exchange_keeps_its_list() {
        a_late_list_stays(true, keep_out);
    }

    /// As `setfacl -b` does it, and `setfacl -m m::-`.
    #[test]
    fn a_mode_is_never_set_without_the_list_it_stood_beside() {
        for smaller in [None, Some(list([6, 4, 0, 0, 0]))] {
            let disk = Disk::new();
            let file = disk.file();
            keep_out(&file);
            assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o640);
            let written = disk.save(&mut |step| {
                assert_ne!(step, Step::Exchange);
                if BEFORE[1..].contains(&step) {
                    assert_eq!(open_to(&disk).0 & 0o077, 0, "{step:?}, {smaller:?}");
                }
                if step == Step::List {
                    match &smaller {
                        Some(list) => set(&file, LIST, list),
                        None => fremovexattr(File::open(&file).unwrap(), LIST).unwrap(),
                    }
                    fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
                }
                Ok(())
            });
            assert_eq!(written.word(), "failed", "{:?}", written.result);
            assert_eq!(disk.texts(), [("file".to_owned(), SHOWN.to_owned())]);
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;

    fn allow(what: &str, path: &Path) {
        run("/bin/chmod", &["+a", what, path.to_str().unwrap()]);
    }

    #[test]
    fn a_file_keeps_its_attributes() {
        let disk = Disk::new();
        let file = disk.file();
        let file = file.to_str().unwrap();
        // What the Finder keeps: a colour, here.
        let finder = "0000000000000000000C00000000000000000000000000000000000000000000";
        let given = [
            ("com.apple.FinderInfo", finder),
            ("com.example.note", "6120746578742C20C3A9"),
            // On Linux this is the access list. Here it is a name like any.
            ("system.posix_acl_access", "00"),
            (
                "com.apple.quarantine",
                "303038313B30303030303030303B746573743B",
            ),
        ];
        for (name, value) in given {
            run("/usr/bin/xattr", &["-wx", name, value, file]);
        }
        let read = || given.map(|(name, _)| run("/usr/bin/xattr", &["-px", name, file]));
        let before = read();
        let written = disk.save(&mut |_| Ok(()));
        assert!(written.is_saved(), "{:?}", written.result);
        assert_eq!(read(), before);
    }

    #[test]
    fn a_file_keeps_its_list() {
        for what in ["everyone allow read", "nobody deny read,write"] {
            let disk = Disk::new();
            fs::set_permissions(disk.file(), Permissions::from_mode(0o644)).unwrap();
            allow(what, &disk.file());
            let written = save_and_watch(&disk);
            assert!(written.is_saved(), "{what}: {:?}", written.result);
        }
        // This may keep the file from being replaced, but never leaves one of
        // ours behind.
        let disk = Disk::new();
        allow("everyone deny delete", &disk.file());
        let written = save_and_watch(&disk);
        println!("with a list that forbids deleting: {:?}", written.result);
    }

    /// Somebody else: with everyone kept out, the file could not be looked at.
    fn keep_out(file: &Path) {
        allow("nobody deny read", file);
    }

    #[test]
    fn a_list_that_is_set_right_before_the_exchange_stays() {
        a_late_list_stays(false, keep_out);
    }

    #[test]
    fn a_file_that_comes_right_before_the_exchange_keeps_its_list() {
        a_late_list_stays(true, keep_out);
    }

    #[test]
    fn a_file_that_does_not_share_the_list_of_its_folder_is_refused() {
        let share = |disk: &Disk| {
            let folder = disk.at("worktree/src");
            allow("everyone allow read,file_inherit", &folder);
        };
        // One that was made there has the same list.
        let disk = Disk::new();
        share(&disk);
        fs::remove_file(disk.file()).unwrap();
        fs::write(disk.file(), SHOWN).unwrap();
        assert!(list_at(&disk.file()).is_some());
        let written = save_and_watch(&disk);
        assert!(written.is_saved(), "{:?}", written.result);

        // One that was moved there has none, or its own.
        for own in [None, Some("everyone allow read")] {
            let disk = Disk::new();
            if let Some(own) = own {
                allow(own, &disk.file());
            }
            share(&disk);
            let written = disk.save(&mut |step| {
                assert!(step != Step::Fill, "nothing may be written into it");
                Ok(())
            });
            let is_so = matches!(written.result, Err(Unwritten::Refused(Refused::Shared)));
            assert!(is_so, "{:?}", written.result);
            assert_eq!(disk.texts(), [("file".to_owned(), SHOWN.to_owned())]);
        }

        // Nobody knows what one had that is gone.
        let disk = Disk::gone();
        share(&disk);
        let written = disk.save_anew(false, &mut |step| {
            assert!(step != Step::Fill, "nothing may be written into it");
            Ok(())
        });
        let is_so = matches!(written.result, Err(Unwritten::Refused(Refused::Shared)));
        assert!(is_so, "{:?}", written.result);
        assert!(disk.texts().is_empty());
    }
}
