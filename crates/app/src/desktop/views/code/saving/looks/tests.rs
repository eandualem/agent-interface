use std::{
    fs::{self, File, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
};

use agent_interface_code_text::{text::Text, unsaved::Disk};

use super::*;

/// So long that only a thread that hangs is not done by then.
const LONG: Duration = Duration::from_secs(60);

/// The file `a`, which was opened with "one", and a program that has it open too.
struct Case {
    folder: tempfile::TempDir,
    store: Arc<Store>,
    looks: Looks,
    told: mpsc::UnboundedReceiver<Told>,
    disk: Disk,
    program: File,
}

impl Case {
    /// With its store in this folder below that of the file.
    fn new(store: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a");
        fs::write(&file, "one\n").unwrap();
        let (looks, told) = Looks::new().unwrap();
        Self {
            store: Arc::new(Store::new(folder.path().join(store)).unwrap()),
            looks,
            told,
            disk: Disk::new(Text::new("one\n").into()),
            program: OpenOptions::new().append(true).open(file).unwrap(),
            folder,
        }
    }

    fn target(&self) -> Target {
        Target {
            worktree: self.folder.path().canonicalize().unwrap(),
            path: "a".to_owned(),
        }
    }

    fn ticket(&self) -> Ticket {
        let (look, store) = (self.disk.look(), self.store.clone());
        self.looks.ticket(self.target(), look, store)
    }

    /// The file gives way to a saved one. The program still has the old one.
    fn save(&mut self, text: &str) {
        let save = self.disk.save(&Text::new(text)).unwrap();
        let Target { worktree, path } = self.target();
        save.run(&worktree, Path::new(&path));
        assert_eq!(fs::read_to_string(worktree.join(path)).unwrap(), text);
    }

    fn ask(&self) {
        self.looks.ask(&self.target());
        assert!(self.looks.wait(LONG));
    }

    /// What was kept, the shortest first, and whose it is.
    fn kept(&self) -> Vec<(Whose, Vec<u8>)> {
        let (kept, _) = self.store.kept(Some(&self.target())).unwrap();
        let kept = kept.iter();
        let mut kept: Vec<_> = kept
            .map(|kept| (kept.whose, self.store.text(kept).unwrap()))
            .collect();
        kept.sort_by_key(|(_, bytes)| bytes.len());
        kept
    }

    /// Whether each thing that was told since was kept, and in the place of another.
    fn heard(&mut self) -> Vec<(bool, bool)> {
        let told = std::iter::from_fn(|| self.told.try_recv().ok());
        told.map(|told| (told.result.is_ok(), told.before.is_some()))
            .collect()
    }

    /// Another program opens the file that is there now.
    fn open(&self) -> File {
        let Target { worktree, path } = self.target();
        OpenOptions::new()
            .append(true)
            .open(worktree.join(path))
            .unwrap()
    }

    fn entries(&self) -> usize {
        self.looks.queue.lock().entries.len()
    }
}

/// It writes on, as into a log, and there is one text with all of it.
#[test]
fn what_a_program_writes_into_the_old_file_is_kept_once() {
    let mut case = Case::new("drafts");
    let ticket = case.ticket();
    case.save("two\n");
    case.ask();
    assert_eq!((case.kept(), case.heard()), (vec![], vec![]));

    case.program.write_all(b"late\n").unwrap();
    case.ask();
    case.ask();
    assert_eq!(case.kept(), [(Whose::Theirs, b"one\nlate\n".to_vec())]);
    case.program.write_all(b"more\n").unwrap();
    case.looks.ask_all();
    assert!(case.looks.wait(LONG));
    let more = (Whose::Theirs, b"one\nlate\nmore\n".to_vec());
    assert_eq!(case.kept(), [more]);
    assert_eq!(case.heard(), [(true, false), (true, true)]);
    drop(ticket);
}

/// What it wrote before is nowhere else.
#[test]
fn what_was_kept_stays_if_the_program_has_begun_anew() {
    let mut case = Case::new("drafts");
    let _ticket = case.ticket();
    case.save("two\n");
    case.program.write_all(b"late\n").unwrap();
    case.ask();
    case.program.set_len(0).unwrap();
    case.program.write_all(b"new\n").unwrap();
    case.ask();
    let late = (Whose::Theirs, b"one\nlate\n".to_vec());
    let new = (Whose::Theirs, b"new\n".to_vec());
    assert_eq!(case.kept(), [new, late.clone()]);
    // From here on it goes on from there.
    case.program.write_all(b"and more\n").unwrap();
    case.ask();
    let more = (Whose::Theirs, b"new\nand more\n".to_vec());
    assert_eq!(case.kept(), [late, more]);
    assert_eq!(case.heard(), [(true, false), (true, false), (true, true)]);
}

/// Two programs, each with one of the two files that gave way.
#[test]
fn what_was_kept_of_one_file_gives_way_to_nothing_of_another() {
    let mut case = Case::new("drafts");
    let _ticket = case.ticket();
    case.save("two\n");
    let mut other = case.open();
    case.save("three\n");
    case.program.write_all(b"a\n").unwrap();
    other.write_all(b"other\n").unwrap();
    case.ask();
    let first = (Whose::Theirs, b"one\na\n".to_vec());
    let second = (Whose::Theirs, b"two\nother\n".to_vec());
    assert_eq!(case.kept(), [first, second.clone()]);
    case.program.write_all(b"and more of it\n").unwrap();
    case.ask();
    let first = (Whose::Theirs, b"one\na\nand more of it\n".to_vec());
    assert_eq!(case.kept(), [second, first]);
}

#[test]
fn only_the_start_of_a_very_long_file_is_kept_and_called_so() {
    let mut case = Case::new("drafts");
    let _ticket = case.ticket();
    case.save("two\n");
    let most = 16 << 20;
    case.program.set_len(most + 1).unwrap();
    case.ask();
    let kept = case.kept();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].0, Whose::StartOfTheirs);
    assert_eq!(kept[0].1.len() as u64, most);
}

/// It is said once and not with each read of the file, and found again each time.
#[test]
fn what_could_not_be_kept_is_kept_by_a_later_look() {
    let mut case = Case::new("above/drafts");
    let above: PathBuf = case.folder.path().join("above");
    // Below a file nothing can be stored.
    fs::write(&above, "").unwrap();
    let _ticket = case.ticket();
    case.save("two\n");
    case.program.write_all(b"late\n").unwrap();
    case.ask();
    case.ask();
    assert_eq!(case.heard(), [(false, false)]);

    fs::remove_file(&above).unwrap();
    fs::create_dir(&above).unwrap();
    case.ask();
    assert_eq!(case.kept(), [(Whose::Theirs, b"one\nlate\n".to_vec())]);
    assert_eq!(case.heard(), [(true, false)]);
}

/// A save that runs has the ticket as well, and the file that it moves away is there
/// only at its end.
#[test]
fn the_last_look_comes_when_nobody_has_the_ticket_any_more() {
    let mut case = Case::new("drafts");
    let ticket = Arc::new(case.ticket());
    let of_the_save = ticket.clone();
    drop(ticket);
    assert!(case.looks.wait(LONG));
    assert_eq!(case.entries(), 1);
    case.save("two\n");
    case.program.write_all(b"late\n").unwrap();
    assert!(case.kept().is_empty(), "nobody has asked");

    drop(of_the_save);
    assert!(case.looks.wait(LONG));
    assert_eq!(case.kept(), [(Whose::Theirs, b"one\nlate\n".to_vec())]);
    assert_eq!((case.entries(), case.heard()), (0, vec![(true, false)]));
}
