use std::{
    fs::{self, OpenOptions, Permissions},
    os::unix::fs::{MetadataExt as _, PermissionsExt as _, chown, symlink},
    path::PathBuf,
    process::Command,
};

use super::*;

mod anew;
mod lists;

const SHOWN: &str = "shown\n";
const TYPED: &str = "typed by the person\n";
const AGENT: &str = "by an agent\n";
const SECOND: &str = "by a second agent\n";

/// A worktree with one file, in a folder with room for more beside it.
struct Disk {
    folder: tempfile::TempDir,
}

impl Disk {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir_all(folder.path().join("worktree/src")).unwrap();
        let disk = Self { folder };
        fs::write(disk.file(), SHOWN).unwrap();
        fs::set_permissions(disk.file(), Permissions::from_mode(0o640)).unwrap();
        disk
    }

    fn at(&self, path: &str) -> PathBuf {
        self.folder.path().join(path)
    }

    fn file(&self) -> PathBuf {
        self.at("worktree/src/file")
    }

    fn save(&self, stop: Stop) -> Written {
        let (shown, text) = (Text::new(SHOWN), Text::new(TYPED));
        let path = Path::new("src/file");
        write_with(&self.at("worktree"), path, &shown, &text, stop)
    }

    /// Save, with something done by others right before some of the steps.
    fn save_while(&self, others: &[(Step, Deed, &str)]) -> Written {
        self.save(&mut |step| {
            for (_, deed, text) in others.iter().filter(|(when, ..)| *when == step) {
                deed.by(self, text);
            }
            Ok(())
        })
    }

    /// The name of everything there is, wherever it was moved, and what the
    /// files hold.
    fn texts(&self) -> Vec<(String, String)> {
        let mut texts = Vec::new();
        let mut folders = vec![self.folder.path().to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                let kind = entry.file_type().unwrap();
                let name = entry.file_name().into_string().unwrap();
                if kind.is_file() {
                    texts.push((name, fs::read_to_string(entry.path()).unwrap()));
                } else if !kind.is_dir() || name.starts_with(".saving") {
                    texts.push((name, String::new()));
                } else {
                    folders.push(entry.path());
                }
            }
        }
        texts
    }

    /// The one file beside the file that is not theirs, by name.
    fn ours(&self) -> (String, String) {
        let mut texts = self.texts().into_iter();
        texts.find(|(name, _)| name.starts_with(".saving")).unwrap()
    }

    /// Nobody's text is lost, and nothing of ours lies about unsaid.
    fn check(&self, written: &mut Written, others: &[(Step, Deed, &str)]) {
        let texts = self.texts();
        let said = match &written.result {
            Err(Unwritten::Changed(now)) => Some(now.text.clone()),
            _ => None,
        };
        let late = written.late.as_mut().and_then(|late| late.look().unwrap());
        let late = late.map(|start| String::from_utf8(start.bytes).unwrap());
        for (_, deed, text) in others {
            let is_there = texts.iter().any(|(_, there)| there == text)
                || said.as_deref() == Some(*text)
                || late.as_deref() == Some(*text);
            assert!(!deed.writes() || is_there, "{text:?} is lost: {others:?}");
        }
        let kept = match &written.result {
            Err(Unwritten::Kept(name)) => name.to_str(),
            _ => None,
        };
        let ours = texts.iter().map(|(name, _)| name.as_str());
        let ours: Vec<_> = ours.filter(|name| name.starts_with(".saving")).collect();
        assert_eq!(ours, Vec::from_iter(kept), "{others:?}");
        assert_eq!(written.left, None);
        if !written.is_saved() {
            assert!(
                !texts.iter().any(|(_, text)| text == TYPED),
                "not saved, but there: {others:?}"
            );
        }
    }
}

impl Written {
    fn is_saved(&self) -> bool {
        self.result.is_ok()
    }

    /// In one word.
    fn word(&self) -> &'static str {
        match &self.result {
            Ok(_) => "saved",
            Err(Unwritten::Changed(_)) => "changed",
            Err(Unwritten::Kept(_)) => "kept",
            Err(Unwritten::Unread(Unread::Missing)) => "missing",
            Err(Unwritten::Unread(Unread::Link)) => "link",
            Err(Unwritten::Unread(Unread::NotAFile)) => "no file",
            Err(Unwritten::Unread(_)) => "unread",
            Err(Unwritten::Refused(_)) => "refused",
            Err(Unwritten::Failed(_)) => "failed",
        }
    }
}

/// What another program does to the file at the path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Deed {
    Write,
    Rename,
    Delete,
    Link,
    Pipe,
    Folder,
    SecondName,
    Mode,
    /// Move the folder of the file out of the worktree.
    Move,
    /// Remove that folder with all that is in it, and make it anew.
    Remake,
}

const DEEDS: [Deed; 10] = [
    Deed::Write,
    Deed::Rename,
    Deed::Delete,
    Deed::Link,
    Deed::Pipe,
    Deed::Folder,
    Deed::SecondName,
    Deed::Mode,
    Deed::Move,
    Deed::Remake,
];

impl Deed {
    fn writes(self) -> bool {
        matches!(self, Self::Write | Self::Rename | Self::Remake)
    }

    fn by(self, disk: &Disk, text: &str) {
        let (file, other) = (disk.file(), disk.at("worktree/src/other"));
        match self {
            Self::Write => fs::write(file, text).unwrap(),
            Self::Rename => {
                fs::write(&other, text).unwrap();
                fs::rename(other, file).unwrap();
            }
            Self::Delete => fs::remove_file(file).unwrap(),
            Self::Link => {
                fs::remove_file(&file).unwrap();
                symlink(disk.at("elsewhere"), file).unwrap();
            }
            Self::Pipe => {
                fs::remove_file(&file).unwrap();
                run("mkfifo", &[file.to_str().unwrap()]);
            }
            Self::Folder => {
                fs::remove_file(&file).unwrap();
                fs::create_dir(file).unwrap();
            }
            Self::SecondName => fs::hard_link(file, other).unwrap(),
            Self::Mode => fs::set_permissions(file, Permissions::from_mode(0o600)).unwrap(),
            Self::Move => fs::rename(disk.at("worktree/src"), disk.at("moved")).unwrap(),
            Self::Remake => {
                fs::remove_dir_all(disk.at("worktree/src")).unwrap();
                fs::create_dir(disk.at("worktree/src")).unwrap();
                fs::write(file, text).unwrap();
            }
        }
    }
}

fn run(program: &str, arguments: &[&str]) -> String {
    let output = Command::new(program).args(arguments).output().unwrap();
    assert!(output.status.success(), "{program} {arguments:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// The mode of the one file of ours beside the file, and its group.
fn open_to(disk: &Disk) -> (u32, u32) {
    let data = fs::metadata(disk.at("worktree/src").join(disk.ours().0)).unwrap();
    (data.mode() & 0o7777, data.gid())
}

/// The steps up to the exchange, but for the first look at the file.
const BEFORE: [Step; 9] = [
    Step::Create,
    Step::Unshare,
    Step::Fill,
    Step::Own,
    Step::List,
    Step::Mode,
    Step::Settle,
    Step::Compare,
    Step::Exchange,
];

#[test]
fn what_another_program_does_before_the_exchange_is_never_undone() {
    for step in [Step::Read, Step::Ask].into_iter().chain(BEFORE) {
        for deed in DEEDS {
            let others = [(step, deed, AGENT)];
            let disk = Disk::new();
            let mut written = disk.save_while(&others);
            let word = match deed {
                // Seen by the look at the folder alone, which does not read.
                Deed::Remake if step == Step::Compare => "failed",
                Deed::Write | Deed::Rename | Deed::Remake => "changed",
                Deed::Delete => "missing",
                Deed::Link => "link",
                Deed::Pipe | Deed::Folder => "no file",
                Deed::SecondName => "refused",
                // Before the file is looked at these are nothing to notice.
                Deed::Mode if step == Step::Read => "saved",
                Deed::Move if step == Step::Read => "missing",
                Deed::Mode | Deed::Move => "failed",
            };
            assert_eq!(written.word(), word, "{others:?}: {:?}", written.result);
            disk.check(&mut written, &others);
            if matches!(deed, Deed::SecondName | Deed::Move) {
                assert!(disk.texts().iter().any(|(_, text)| text == SHOWN));
            }
        }
    }
}

#[test]
fn what_is_seen_in_time_never_comes_to_an_exchange() {
    for (when, deed, never) in [
        (Step::Read, Deed::Write, Step::Create),
        (Step::Read, Deed::SecondName, Step::Create),
        (Step::Ask, Deed::Delete, Step::Create),
        (Step::Compare, Deed::Move, Step::Exchange),
    ] {
        let disk = Disk::new();
        let written = disk.save(&mut |step| {
            assert_ne!(step, never, "{deed:?}");
            if step == when {
                deed.by(&disk, AGENT);
            }
            Ok(())
        });
        assert!(!written.is_saved());
    }
}

#[test]
fn what_another_program_does_after_the_exchange_is_a_later_change() {
    for step in [Step::Look, Step::Remove, Step::Sync] {
        for deed in DEEDS {
            let others = [(step, deed, AGENT)];
            let disk = Disk::new();
            let mut written = disk.save_while(&others);
            // The folder is looked at once more, and then the file goes back.
            let is_back = (step, deed) == (Step::Look, Deed::Move);
            let word = match deed {
                Deed::Move if step == Step::Look => "failed",
                Deed::Remake if step == Step::Look => "changed",
                _ => "saved",
            };
            assert_eq!(written.word(), word, "{others:?}: {:?}", written.result);
            disk.check(&mut written, &others);
            let left = if is_back { SHOWN } else { TYPED };
            let is_there = disk.texts().iter().any(|(_, text)| text == left);
            let stays = matches!(deed, Deed::SecondName | Deed::Mode | Deed::Move);
            assert_eq!(is_there, stays, "{others:?}");
        }
    }
}

#[test]
fn what_a_second_program_does_on_the_way_back_is_not_lost_either() {
    for first in [Deed::Write, Deed::Rename] {
        for step in [Step::Back, Step::LookBack, Step::Remove, Step::Anew] {
            for deed in DEEDS {
                let others = [(Step::Exchange, first, AGENT), (step, deed, SECOND)];
                let disk = Disk::new();
                let mut written = disk.save_while(&others);
                let word = match deed {
                    // It did this to the file of ours.
                    Deed::SecondName | Deed::Mode => "changed",
                    Deed::Move => "missing",
                    Deed::Remake => "changed",
                    _ if step == Step::Back => "kept",
                    Deed::Write | Deed::Rename => "changed",
                    Deed::Delete => "missing",
                    Deed::Link => "link",
                    Deed::Pipe | Deed::Folder => "no file",
                };
                assert_eq!(written.word(), word, "{others:?}: {:?}", written.result);
                if step == Step::Back && deed == Deed::SecondName {
                    // The second name of ours is theirs now, as it was.
                    let second = disk.at("worktree/src/other");
                    assert_eq!(fs::read_to_string(&second).unwrap(), TYPED);
                    assert_eq!(fs::metadata(&second).unwrap().mode() & 0o777, 0o640);
                    fs::remove_file(second).unwrap();
                }
                // The second one wrote over or removed what the first had
                // written, by its own will.
                let is_over = match deed {
                    Deed::Remake => true,
                    Deed::SecondName | Deed::Mode | Deed::Move => false,
                    _ => step != Step::Back,
                };
                let others = if is_over { &others[1..] } else { &others[..] };
                disk.check(&mut written, others);
            }
        }
    }
}

#[test]
fn a_file_in_a_folder_made_anew_is_not_called_missing() {
    let disk = Disk::new();
    let written = disk.save_while(&[(Step::Create, Deed::Remake, AGENT)]);
    let Err(Unwritten::Changed(now)) = written.result else {
        panic!("{:?}", written.result);
    };
    assert_eq!(now.text, AGENT);
    assert_eq!(disk.texts(), [("file".to_owned(), AGENT.to_owned())]);
}

#[test]
fn a_file_of_another_program_is_not_ours_with_the_same_text() {
    let disk = Disk::new();
    let others = [
        (Step::Exchange, Deed::Rename, AGENT),
        (Step::Back, Deed::Rename, TYPED),
    ];
    assert_eq!(disk.save_while(&others).word(), "kept");
}

#[test]
fn a_program_that_still_writes_into_the_file_that_gave_way_is_found() {
    for (opened, first) in [(Step::Read, None), (Step::Back, Some(Deed::Rename))] {
        let disk = Disk::new();
        let mut open = None;
        let written = disk.save(&mut |step| {
            if step == Step::Exchange
                && let Some(deed) = first
            {
                deed.by(&disk, AGENT);
            }
            if step == opened {
                open = Some(OpenOptions::new().append(true).open(disk.file()).unwrap());
            }
            Ok(())
        });
        assert_eq!(written.is_saved(), first.is_none());
        let mut late = written.late.unwrap();
        assert_eq!(late.look().unwrap(), None);
        open.unwrap().write_all(b"late").unwrap();
        let gave_way = if first.is_none() { SHOWN } else { TYPED };
        let found = String::from_utf8(late.look().unwrap().unwrap().bytes).unwrap();
        assert_eq!(found, format!("{gave_way}late"));
    }
    // A look that fails does not say that nothing was written.
    let folder = tempfile::tempdir().unwrap();
    let blind = File::create(folder.path().join("a")).unwrap();
    assert!(Late::new(blind, &Text::new("")).look().is_err());
}

#[test]
fn what_fails_leaves_the_file_as_it_was() {
    let fail = |at: Step, error: Errno| {
        let disk = Disk::new();
        let written = disk.save(&mut |step| {
            if step == at {
                return Err(error.into());
            }
            Ok(())
        });
        (disk, written)
    };
    for step in [Step::Read, Step::Ask, Step::Look]
        .into_iter()
        .chain(BEFORE)
    {
        let (disk, written) = fail(step, Errno::IO);
        assert_eq!(written.word(), "failed", "{step:?}");
        assert_eq!(disk.texts(), [("file".to_owned(), SHOWN.to_owned())]);
        assert_eq!(written.left, None);
    }
    for error in [Errno::INVAL, Errno::NOSYS, Errno::NOTSUP] {
        let (disk, written) = fail(Step::Exchange, error);
        let is_so = matches!(written.result, Err(Unwritten::Refused(Refused::Exchange)));
        assert!(is_so, "{:?}", written.result);
        assert_eq!(disk.texts(), [("file".to_owned(), SHOWN.to_owned())]);
    }

    // Saved all the same, but not for certain after a power failure.
    let (disk, written) = fail(Step::Sync, Errno::IO);
    assert!(!written.result.unwrap().is_synced);
    assert_eq!(fs::read_to_string(disk.file()).unwrap(), TYPED);

    // A name that cannot be removed is told.
    let (disk, written) = fail(Step::Remove, Errno::PERM);
    assert!(written.is_saved());
    let left = disk.at("worktree/src").join(written.left.unwrap());
    assert_eq!(fs::read_to_string(left).unwrap(), SHOWN);

    // It cannot go back: both are there, and nothing is removed.
    for step in [Step::Back, Step::LookBack] {
        let disk = Disk::new();
        let written = disk.save(&mut |now| {
            if now == Step::Exchange {
                Deed::Rename.by(&disk, AGENT);
            }
            if now == step {
                return Err(Errno::IO.into());
            }
            Ok(())
        });
        assert_eq!(written.word(), "kept");
        let mut texts: Vec<_> = disk.texts().into_iter().map(|(_, text)| text).collect();
        texts.sort_unstable();
        assert_eq!(texts, [AGENT, TYPED]);
    }
}

#[test]
fn an_exchange_that_went_though_it_is_said_to_have_failed_tells_what_came_out() {
    let disk = Disk::new();
    let src = disk.at("worktree/src");
    let written = disk.save(&mut |step| {
        if step == Step::Exchange {
            Deed::Rename.by(&disk, AGENT);
            let folder = OwnedFd::from(File::open(&src).unwrap());
            let (ours, _) = disk.ours();
            renameat_with(&folder, &ours, &folder, "file", RenameFlags::EXCHANGE).unwrap();
            return Err(Errno::INTR.into());
        }
        Ok(())
    });
    let Err(Unwritten::Kept(name)) = written.result else {
        panic!("{:?}", written.result);
    };
    // The only copy of what the agent wrote.
    assert_eq!(fs::read_to_string(src.join(name)).unwrap(), AGENT);
    assert_eq!(fs::read_to_string(disk.file()).unwrap(), TYPED);
    assert_eq!(written.left, None);
}

#[test]
fn a_name_that_another_program_has_taken_is_not_removed() {
    let disk = Disk::new();
    let src = disk.at("worktree/src");
    let written = disk.save(&mut |step| {
        if step == Step::Remove {
            fs::write(src.join("other"), AGENT).unwrap();
            fs::rename(src.join("other"), src.join(disk.ours().0)).unwrap();
        }
        Ok(())
    });
    assert!(written.is_saved());
    let left = src.join(written.left.unwrap());
    assert_eq!(fs::read_to_string(left).unwrap(), AGENT);
}

#[test]
fn a_file_whose_name_stays_is_closed_but_not_for_who_has_it_elsewhere() {
    for has_other_name in [false, true] {
        let disk = Disk::new();
        let src = disk.at("worktree/src");
        let set_mode = |mode| fs::set_permissions(&src, Permissions::from_mode(mode)).unwrap();
        let written = disk.save(&mut |step| {
            if step == Step::Remove {
                if has_other_name {
                    let (name, _) = disk.ours();
                    fs::hard_link(src.join(name), src.join("other")).unwrap();
                }
                set_mode(0o555);
            }
            Ok(())
        });
        set_mode(0o755);
        assert!(written.is_saved());
        // Root removes it all the same.
        if let Some(left) = written.left {
            let data = fs::metadata(src.join(left)).unwrap();
            let mode = if has_other_name { 0o640 } else { 0o600 };
            assert_eq!(data.mode() & 0o777, mode);
        }
    }
}

#[test]
fn every_byte_is_written_as_it_is() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("a");
    let path = Path::new("a");
    let long = "ä€😀 and more\r\n".repeat(20_000);
    let texts = [
        "",
        "\u{feff}one\r\ntwo\nthree\rfour",
        "\n",
        &long,
        "no last line feed",
    ];
    let mut shown = Text::new("first\r\n");
    fs::write(&file, "first\r\n").unwrap();
    for text in texts.map(Text::new) {
        let written = write(folder.path(), path, &shown, &text);
        let saved = written.result.unwrap();
        assert!(saved.is_synced);
        let bytes: String = text.chunks().collect();
        assert_eq!(fs::read(&file).unwrap(), bytes.as_bytes());
        // It is another file each time, and this is the one there now.
        let now = Stamp::of(&File::open(&file).unwrap()).unwrap();
        assert!(now.is_same_file(&saved.stamp));
        shown = text;
    }
    // One byte that is not UTF-8 is never taken for the sign that shows it.
    fs::write(&file, b"caf\xe9").unwrap();
    let written = write(folder.path(), path, &Text::new("caf\u{fffd}"), &shown);
    assert!(matches!(written.result, Err(Unwritten::Changed(now)) if now.damaged));
}

/// A mark at the start counts, and both signs at the end of a line.
#[test]
fn a_text_is_saved_up_to_the_size_that_can_be_read_again() {
    let disk = Disk::new();
    let (worktree, path) = (disk.at("worktree"), Path::new("src/file"));
    let save = |text: &str| write(&worktree, path, &Text::new(SHOWN), &Text::new(text));
    // Each line is 1 KiB long.
    let line = |letters| "x".repeat(letters) + "\r\n";
    let most = "\u{feff}".to_owned() + &line(1019) + &line(1022).repeat((16 << 10) - 1);
    assert_eq!(most.len() as u64, reading::MOST);

    let result = save(&(most.clone() + "x")).result;
    let is_refused = matches!(result, Err(Unwritten::Refused(Refused::TooLarge(1))));
    assert!(is_refused, "{result:?}");
    assert_eq!(disk.texts(), [("file".to_owned(), SHOWN.to_owned())]);

    assert!(save(&most).is_saved());
    let read = reading::read(&worktree, path, &AtomicBool::new(false));
    assert!(read.unwrap().text == most);

    let words = Refused::TooLarge((3 << 20) + 1).to_string();
    assert_eq!(
        words,
        "this text was 3.1 MB over the 16 MB that Code can open"
    );
}

#[test]
fn nothing_is_written_through_a_link_or_into_git() {
    let disk = Disk::new();
    fs::create_dir(disk.at("worktree/.git")).unwrap();
    fs::write(disk.at("worktree/.git/config"), SHOWN).unwrap();
    fs::write(disk.at("secret"), SHOWN).unwrap();
    symlink(disk.at("secret"), disk.at("worktree/link")).unwrap();
    symlink(disk.at(""), disk.at("worktree/out")).unwrap();
    for path in [".git/config", "link", "out/secret", "../secret"] {
        let (shown, text) = (Text::new(SHOWN), Text::new(TYPED));
        let written = write(&disk.at("worktree"), Path::new(path), &shown, &text);
        assert!(
            matches!(written.result, Err(Unwritten::Unread(_))),
            "{path}"
        );
    }
    assert!(!disk.texts().iter().any(|(_, text)| text == TYPED));
}

#[test]
fn a_file_keeps_its_mode_and_group_and_is_never_open_to_more() {
    let groups = run("id", &["-G"]);
    let groups: Vec<u32> = groups
        .split_whitespace()
        .map(|id| id.parse().unwrap())
        .collect();
    for mode in [0o600, 0o640, 0o664, 0o755, 0o4755] {
        // The last is another one than a new file gets, if we are in several.
        for group in [groups[0], groups[groups.len() - 1]] {
            let disk = Disk::new();
            // A group can be out of reach in a container.
            if chown(disk.file(), None, Some(group)).is_err() {
                continue;
            }
            fs::set_permissions(disk.file(), Permissions::from_mode(mode)).unwrap();
            let written = disk.save(&mut |step| {
                if BEFORE[1..].contains(&step) {
                    let (now, owner) = open_to(&disk);
                    assert_eq!(now & !mode, 0, "{step:?}: {now:o}");
                    assert!(owner == group || now & 0o070 == 0, "{step:?}: {now:o}");
                }
                Ok(())
            });
            assert!(written.is_saved(), "{:?}", written.result);
            let data = fs::metadata(disk.file()).unwrap();
            assert_eq!((data.mode() & 0o7777, data.gid()), (mode, group));
        }
    }
}

#[test]
fn another_text_is_told_before_the_lock_that_came_with_it() {
    for when in [Step::List, Step::Exchange] {
        let disk = Disk::new();
        let mut written = disk.save(&mut |step| {
            if step == when {
                Deed::Rename.by(&disk, AGENT);
                fs::set_permissions(disk.file(), Permissions::from_mode(0o440)).unwrap();
            }
            Ok(())
        });
        assert_eq!(written.word(), "changed", "{when:?}: {:?}", written.result);
        disk.check(&mut written, &[(when, Deed::Rename, AGENT)]);
    }
}

#[test]
fn a_file_with_two_names_or_a_locked_one_is_refused() {
    let disk = Disk::new();
    Deed::SecondName.by(&disk, "");
    let written = disk.save(&mut |_| Ok(()));
    assert!(matches!(
        written.result,
        Err(Unwritten::Refused(Refused::Links))
    ));

    for when in [Step::Read, Step::Exchange] {
        let disk = Disk::new();
        let lock = || fs::set_permissions(disk.file(), Permissions::from_mode(0o440)).unwrap();
        let written = disk.save(&mut |step| {
            if step == when {
                lock();
            }
            Ok(())
        });
        // Nothing is locked for root.
        if OpenOptions::new().append(true).open(disk.file()).is_err() {
            let is_so = matches!(written.result, Err(Unwritten::Refused(Refused::ReadOnly)));
            assert!(is_so, "{:?}", written.result);
            assert_eq!(disk.texts(), [("file".to_owned(), SHOWN.to_owned())]);
        }
    }
}
