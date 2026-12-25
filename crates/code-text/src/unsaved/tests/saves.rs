//! Saving, with real files and with others at work between its steps.

mod anew;
mod left;

use std::{
    fs::OpenOptions,
    io::{self, Seek as _, Write as _},
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    thread,
};

use super::*;
use crate::{
    reading,
    write::{Refused, Step, Stop},
};

/// A worktree with the one file in it.
struct Folder(tempfile::TempDir);

impl Folder {
    fn file(&self) -> PathBuf {
        self.0.path().join("file")
    }

    /// An agent writes the file, in its place.
    fn write(&self, text: &str) {
        fs::write(self.file(), text).unwrap();
    }

    fn text(&self) -> String {
        fs::read_to_string(self.file()).unwrap()
    }

    fn run(&self, save: Save, stop: Stop) -> Ran {
        save.run_with(self.0.path(), Path::new("file"), stop)
    }
}

fn opened(text: &str) -> (Folder, File) {
    let folder = Folder(tempfile::tempdir().unwrap());
    folder.write(text);
    (folder, File::new(text))
}

impl File {
    fn save(&mut self) -> Option<Save> {
        self.disk.save(self.open.text())
    }

    /// A read of the file that begins now and is not handed over yet.
    fn begin_read(&mut self, folder: &Folder) -> (Reading, News) {
        let number = self.disk.reading();
        let never = AtomicBool::new(false);
        let read = reading::read(folder.0.path(), Path::new("file"), &never);
        let shown = self.disk.shown();
        let news = read.map(|read| OnDisk::new(&read, &[self.open.text(), &shown]));
        (number, news)
    }

    /// Whether a read that begins now counts.
    fn reads(&mut self, folder: &Folder) -> bool {
        let (number, news) = self.begin_read(folder);
        self.disk.news(number, news)
    }

    /// One more letter is typed and saved.
    fn save_letter(&mut self, folder: &Folder, letter: &str) {
        self.type_in(letter);
        let save = self.save().unwrap();
        End::Saved.of(save, folder, &mut || {});
    }

    fn look(&self) -> Vec<Found> {
        self.disk.look().run()
    }

    /// The last letter goes.
    fn take_out(&mut self) {
        let end = self.open.text().end();
        let typed = Typed {
            edits: vec![(end - 1..end, String::new())],
            selection: Selection::at(end - 1),
            kind: Kind::DeletingBack,
        };
        self.open.change(HEIGHTS, &typed);
    }
}

/// How a save can end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Saved,
    /// An agent has written `x`.
    Changed,
    Gone,
    Refused,
    Failed,
    /// The new text is in the file, and an agent's is beside it.
    Kept,
    /// The new text is in the file.
    Panic,
    /// It is dropped before it runs.
    Never,
}

const ENDS: [End; 8] = [
    End::Saved,
    End::Changed,
    End::Gone,
    End::Refused,
    End::Failed,
    End::Kept,
    End::Panic,
    End::Never,
];

impl End {
    /// Let a save end so. The person does something in it, each time that a text
    /// is about to be written.
    fn of(self, save: Save, folder: &Folder, person: &mut dyn FnMut()) {
        if self == Self::Never {
            person();
            drop(save);
            return;
        }
        let mut stop = |step: Step| {
            if step == Step::Read {
                person();
            }
            match (self, step) {
                (Self::Changed, Step::Read) | (Self::Kept, Step::Exchange) => folder.write("x\n"),
                (Self::Gone, Step::Read) => fs::remove_file(folder.file()).unwrap(),
                (Self::Refused, Step::Read) => {
                    fs::hard_link(folder.file(), folder.0.path().join("other")).unwrap();
                }
                (Self::Failed, Step::Read) | (Self::Kept, Step::Back) => {
                    return Err(io::Error::other("stopped"));
                }
                (Self::Panic, Step::Sync) => panic!("stopped"),
                _ => {}
            }
            Ok(())
        };
        match panic::catch_unwind(AssertUnwindSafe(|| folder.run(save, &mut stop))) {
            Err(why) if why.downcast_ref::<&str>() != Some(&"stopped") => {
                panic::resume_unwind(why);
            }
            run => assert_eq!(run.is_err(), self == Self::Panic),
        }
    }
}

#[test]
fn all_that_follows_from_a_save_is_settled_when_it_ends() {
    let (folder, mut file) = opened("a\n");
    assert!(file.save().is_none());
    file.type_in("b");
    let save = file.save().unwrap();
    assert_eq!(file.stand(), "unsaved");
    let root = folder.0.path().to_owned();
    let run = thread::spawn(move || save.run(&root, Path::new("file")));
    let ran = run.join().unwrap();
    assert!(ran.left.is_empty() && ran.is_synced);
    assert_eq!((&*folder.text(), &*file.stand()), ("a\nb", "even"));
    assert!(file.save().is_none());
    // The read after it finds our own text.
    assert!(file.reads(&folder));
    assert_eq!(file.stand(), "even");
}

#[test]
fn what_was_typed_during_a_save_is_unsaved_against_the_text_it_wrote() {
    let (folder, mut file) = opened("a\n");
    file.type_in("b");
    let save = file.save().unwrap();
    End::Saved.of(save, &folder, &mut || file.type_in("c"));
    assert_eq!((&*folder.text(), &*file.stand()), ("a\nb", "unsaved"));
    assert_eq!(all(&file.disk.shown()), "a\nb");
    // Our own save is no change by somebody else.
    assert!(file.reads(&folder));
    assert_eq!(file.stand(), "unsaved");
    let save = file.save().unwrap();
    End::Saved.of(save, &folder, &mut || {});
    assert_eq!((&*folder.text(), &*file.stand()), ("a\nbc", "even"));
}

#[test]
fn a_text_to_be_saved_during_a_save_is_written_right_after_it() {
    let (folder, mut file) = opened("a\n");
    file.type_in("b");
    let save = file.save().unwrap();
    let mut writes = 0;
    End::Saved.of(save, &folder, &mut || {
        writes += 1;
        if writes == 1 {
            for letter in ["c", "d"] {
                file.type_in(letter);
                assert!(file.save().is_none());
            }
            // Nobody has asked for this one to be saved.
            file.type_in("e");
        } else {
            assert!(!file.disk.wants_read());
            assert!(!file.reads(&folder));
        }
    });
    assert_eq!(writes, 2);
    assert_eq!((&*folder.text(), &*file.stand()), ("a\nbcd", "unsaved"));
}

#[test]
fn a_key_pressed_twice_writes_once() {
    let (folder, mut file) = opened("a\n");
    file.type_in("b");
    let save = file.save().unwrap();
    let mut writes = 0;
    End::Saved.of(save, &folder, &mut || {
        writes += 1;
        if writes == 1 {
            assert!(file.save().is_none());
        }
    });
    assert_eq!((writes, &*file.stand()), (1, "even"));
}

/// The person has to see first what came of the other.
#[test]
fn a_text_to_be_saved_during_a_save_that_does_not_go_well_is_not_written() {
    for end in ENDS.into_iter().filter(|end| *end != End::Saved) {
        let (folder, mut file) = opened("a\n");
        file.type_in("b");
        let save = file.save().unwrap();
        let mut writes = 0;
        end.of(save, &folder, &mut || {
            writes += 1;
            if writes == 1 {
                file.type_in("c");
                assert!(file.save().is_none());
            }
        });
        assert_eq!((writes, &*file.text()), (1, "a\nbc"), "{end:?}");
        assert!(file.stand() != "even", "{end:?}");
    }
}

#[test]
fn a_read_that_began_before_a_save_ended_does_not_count() {
    let (folder, mut file) = opened("a\n");
    file.type_in("b");
    let mut reads = vec![file.begin_read(&folder), file.begin_read(&folder)];
    let save = file.save().unwrap();
    End::Saved.of(save, &folder, &mut || {
        reads.push(file.begin_read(&folder));
        let (number, news) = reads.remove(0);
        assert!(!file.disk.news(number, news));
        assert!(!file.reads(&folder));
    });
    for (number, news) in reads {
        assert!(!file.disk.news(number, news));
    }
    assert!(file.disk.wants_read());
    assert_eq!((&*file.text(), &*file.stand()), ("a\nb", "even"));
}

/// Our file is at the path until the other program's is put back. A read just
/// then finds what the person has: were it to count, nothing would be unsaved,
/// and the other text would be shown in its place.
#[test]
fn a_read_that_finds_our_file_before_it_is_taken_back_does_not_count() {
    let (folder, mut file) = opened("a\n");
    file.type_in("b");
    let save = file.save().unwrap();
    let mut late = None;
    folder.run(save, &mut |step| {
        if step == Step::Exchange {
            folder.write("x\n");
        } else if step == Step::Look {
            assert_eq!(folder.text(), "a\nb");
            assert!(!file.reads(&folder));
            late = Some(file.begin_read(&folder));
        }
        Ok(())
    });
    let (number, news) = late.unwrap();
    assert!(!file.disk.news(number, news));
    assert_eq!((&*folder.text(), &*file.stand()), ("x\n", "ask x\n"));
    assert!(file.reads(&folder));
    assert_eq!((&*file.text(), &*file.stand()), ("a\nb", "ask x\n"));
}

#[test]
fn after_every_save_the_file_is_read_once_more() {
    for end in ENDS {
        let (folder, mut file) = opened("a\n");
        file.type_in("b");
        assert!(!file.disk.wants_read());
        let save = file.save().unwrap();
        end.of(save, &folder, &mut || assert!(!file.disk.wants_read()));
        assert!(file.disk.wants_read(), "{end:?}");
        let cancelled = file.disk.reading();
        assert!(!file.disk.news(cancelled, Err(Unread::Cancelled)));
        assert!(file.disk.wants_read(), "{end:?}");
        assert!(file.reads(&folder), "{end:?}");
        assert!(!file.disk.wants_read(), "{end:?}");
    }
}

/// `ab` was shown, `a` was being saved, and by now it is `ab` again. It reads
/// like the text that was shown, but the file holds `a`.
#[test]
fn what_was_typed_back_is_not_lost_if_the_save_breaks_off_after_the_exchange() {
    for end in [End::Panic, End::Kept] {
        for is_put_back in [false, true] {
            let (folder, mut file) = opened("ab");
            file.take_out();
            let save = file.save().unwrap();
            end.of(save, &folder, &mut || file.type_in("b"));
            assert_eq!((&*folder.text(), &*file.stand()), ("a", "unsaved"));
            if is_put_back {
                folder.write("ab");
                assert!(file.reads(&folder));
                assert_eq!(file.stand(), "even", "{end:?}");
                continue;
            }
            assert!(file.reads(&folder));
            assert_eq!((&*file.text(), &*file.stand()), ("ab", "ask a"), "{end:?}");
            // Nor does the other text go in by a mistake of the caller.
            let (on_disk, reading) = match file.disk.weigh(file.open.text()) {
                Stand::Ask(Question::Changed(on_disk, reading)) => (on_disk, reading),
                other => panic!("nothing is asked: {other:?}"),
            };
            let (base, left) = (file.open.base(), file.open.left());
            let prepared = Prepared::new(base, left, on_disk, reading);
            assert!(!file.take(prepared));
            // The answer is an end to it.
            assert!(file.keep_mine());
            assert_eq!((&*file.text(), &*file.stand()), ("ab", "unsaved"));
            file.take_out();
            assert_eq!(file.stand(), "even");
        }
    }
}

#[test]
fn a_save_that_failed_asks_nothing_if_the_file_is_as_it_was() {
    for end in [End::Refused, End::Failed, End::Never] {
        let (folder, mut file) = opened("a\n");
        file.type_in("b");
        let save = file.save().unwrap();
        end.of(save, &folder, &mut || {});
        assert!(file.reads(&folder));
        assert_eq!((&*file.text(), &*file.stand()), ("a\nb", "unsaved"));
        file.undo();
        assert_eq!(file.stand(), "even", "{end:?}");
    }
}

#[test]
fn a_text_that_is_in_the_file_though_the_save_broke_off_is_saved() {
    for end in [End::Panic, End::Kept] {
        let (folder, mut file) = opened("a\n");
        file.type_in("b");
        let save = file.save().unwrap();
        end.of(save, &folder, &mut || {});
        assert_eq!(file.stand(), "unsaved");
        assert!(file.reads(&folder));
        assert_eq!(file.stand(), "even", "{end:?}");
        file.undo();
        assert_eq!(file.stand(), "unsaved");
    }
}

#[test]
fn a_save_that_found_another_text_alone_leaves_nothing_owed() {
    for (end, asks, without) in [
        (End::Changed, "ask x\n", "show x\n"),
        (End::Gone, "ask: gone", "no text: Missing"),
    ] {
        let (folder, mut file) = opened("a\n");
        file.type_in("b");
        let save = file.save().unwrap();
        end.of(save, &folder, &mut || {});
        assert_eq!((&*file.text(), &*file.stand()), ("a\nb", asks));
        assert!(file.save().is_none());
        file.undo();
        assert_eq!(file.stand(), without);
        if end == End::Changed {
            file.follow();
            assert_eq!((&*file.text(), &*file.stand()), ("x\n", "even"));
        }
    }
}

#[test]
fn what_is_owed_stays_so_until_the_disk_has_it_or_the_person_has_answered() {
    for (end, stand) in [
        (End::Changed, "ask x\n"),
        (End::Gone, "ask: gone"),
        (End::Saved, "even"),
    ] {
        let (folder, mut file) = opened("a\n");
        file.type_in("b");
        let save = file.save().unwrap();
        End::Failed.of(save, &folder, &mut || file.undo());
        // As it was shown, and yet it is saved again before anybody has read.
        let save = file.save().unwrap();
        end.of(save, &folder, &mut || assert!(!file.disk.wants_read()));
        assert_eq!((&*file.text(), &*file.stand()), ("a\n", stand));
    }
}

#[test]
fn why_a_save_failed_is_told_once() {
    for end in ENDS {
        let (folder, mut file) = opened("a\n");
        file.type_in("b");
        let save = file.save().unwrap();
        end.of(save, &folder, &mut || {});
        let told = file.disk.take_failures();
        let is_right = match end {
            End::Saved | End::Changed | End::Gone => told.is_empty(),
            End::Refused => matches!(&*told, [Unwritten::Refused(Refused::Links)]),
            End::Kept => matches!(&*told, [Unwritten::Kept(_)]),
            End::Failed | End::Panic | End::Never => matches!(&*told, [Unwritten::Failed(_)]),
        };
        assert!(is_right, "{end:?}: {told:?}");
        assert!(file.disk.take_failures().is_empty());
    }
}

#[test]
fn nothing_is_saved_before_the_question_has_an_answer() {
    let (folder, mut file) = opened("a\n");
    file.type_in("b");
    folder.write("x\n");
    assert!(file.reads(&folder));
    assert!(file.save().is_none());
    assert!(file.keep_mine());
    // News that is no other text stands in nobody's way.
    assert!(file.reads(&folder));
    let save = file.save().unwrap();
    End::Saved.of(save, &folder, &mut || {});
    assert_eq!((&*folder.text(), &*file.stand()), ("a\nb", "even"));
}

#[test]
fn a_name_that_could_not_be_removed_is_handed_back() {
    let (folder, mut file) = opened("a\n");
    file.type_in("b");
    let save = file.save().unwrap();
    let ran = folder.run(save, &mut |step| match step {
        Step::Remove => Err(io::Error::other("stopped")),
        _ => Ok(()),
    });
    assert_eq!(ran.left.len(), 1);
    let old = fs::read_to_string(folder.0.path().join(&ran.left[0])).unwrap();
    assert_eq!((&*old, &*file.stand()), ("a\n", "even"));
}

/// It counts as saved all the same.
#[test]
fn a_save_that_a_power_failure_can_take_back_is_told_also_if_another_follows() {
    let (folder, mut file) = opened("a\n");
    file.type_in("b");
    let save = file.save().unwrap();
    let mut syncs = 0;
    let ran = folder.run(save, &mut |step| {
        if step == Step::Sync {
            syncs += 1;
            if syncs == 1 {
                file.type_in("c");
                assert!(file.save().is_none());
                return Err(io::Error::other("stopped"));
            }
        }
        Ok(())
    });
    assert_eq!((syncs, ran.is_synced), (2, false));
    assert_eq!((&*folder.text(), &*file.stand()), ("a\nbc", "even"));
}

/// A save that runs is one of them: only at its end there is a file that gave way.
#[test]
fn what_goes_along_with_a_file_goes_with_the_last_that_has_a_hand_on_it() {
    let (folder, mut file) = opened("a\n");
    let companion = Arc::new(());
    let here = |companion: &Arc<()>| Arc::strong_count(companion) > 1;
    for _ in 0..2 {
        // Nothing takes the place of the first one.
        file.disk.accompany(|_| Some(companion.clone()));
    }
    assert_eq!(Arc::strong_count(&companion), 2);
    let look = file.disk.look();
    file.type_in("b");
    let save = file.save().unwrap();
    let kept = Unsaved::new(file.open, file.disk).unwrap();
    let (_, disk) = kept.open(None, Text::new("a\n"), Mode::Whole);
    assert!(here(&companion));
    drop(disk);
    let mut agent = OpenOptions::new().append(true).open(folder.file()).unwrap();
    let mut steps = 0;
    folder.run(save, &mut |_| {
        steps += 1;
        assert!(here(&companion), "the save has not ended");
        Ok(())
    });
    assert!(steps > 0 && !here(&companion));
    // A look keeps none of it, and finds what came until then.
    agent.write_all(b"late\n").unwrap();
    let found = look.run();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].bytes(), b"a\nlate\n");
}

/// The agent has the file open since before the save.
#[test]
fn what_is_written_into_a_file_that_gave_way_is_found_until_it_is_stored() {
    let (folder, mut file) = opened("a\n");
    let mut agent = OpenOptions::new().write(true).open(folder.file()).unwrap();
    for letter in ["b", "c"] {
        file.type_in(letter);
        let save = file.save().unwrap();
        End::Saved.of(save, &folder, &mut || {});
        if letter == "b" {
            assert!(file.look().is_empty());
            agent.write_all(b"by an agent\xff").unwrap();
        }
    }
    for _ in 0..2 {
        let found = file.look();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].bytes(), b"by an agent\xff");
    }
    file.look().into_iter().for_each(Found::stored);
    assert!(file.look().is_empty());
    assert_eq!((&*folder.text(), &*file.stand()), ("a\nbc", "even"));
}

#[test]
fn what_is_written_after_a_look_is_found_though_the_part_before_it_was_stored() {
    let (folder, mut file) = opened("a\n");
    let mut agent = OpenOptions::new().write(true).open(folder.file()).unwrap();
    file.type_in("b");
    let save = file.save().unwrap();
    End::Saved.of(save, &folder, &mut || {});
    agent.write_all(b"one, ").unwrap();
    let found = file.look().remove(0);
    assert_eq!(found.bytes(), b"one, ");
    agent.write_all(b"two").unwrap();
    found.stored();
    let found = file.look().remove(0);
    assert_eq!(found.bytes(), b"one, two");
    assert!(found.goes_on());
    found.stored();
    assert!(file.look().is_empty());
}

/// Two files have given way, and an agent has each of them open.
#[test]
fn what_is_found_tells_its_file_and_whether_all_that_was_stored_is_in_it() {
    let (folder, mut file) = opened("a\n");
    let open = || {
        let mut options = OpenOptions::new();
        options.append(true).open(folder.file()).unwrap()
    };
    let mut first = open();
    file.save_letter(&folder, "b");
    let mut second = open();
    file.save_letter(&folder, "c");
    first.write_all(b"one\n").unwrap();
    second.write_all(b"two\n").unwrap();
    let mut found = file.look();
    found.sort_by_key(Found::of);
    let files: Vec<_> = found.iter().map(Found::of).collect();
    assert!(files[0] < files[1]);
    assert!(found.iter().all(|found| !found.goes_on()), "none is stored");
    found.into_iter().for_each(Found::stored);

    first.write_all(b"more\n").unwrap();
    second.set_len(0).unwrap();
    second.write_all(b"two\n").unwrap();
    let mut found = file.look();
    found.sort_by_key(Found::of);
    assert_eq!(found.iter().map(Found::of).collect::<Vec<_>>(), files);
    assert_eq!(found[0].bytes(), b"a\none\nmore\n");
    assert!(found[0].goes_on());
    assert_eq!(found[1].bytes(), b"two\n");
    assert!(!found[1].goes_on(), "it has begun anew");
}

/// The agent pauses, and what it has written so far is stored meanwhile.
#[test]
fn what_follows_a_stored_part_is_found_in_the_last_file_that_gave_way() {
    let (folder, mut file) = opened("a\n");
    let mut agent = OpenOptions::new().write(true).open(folder.file()).unwrap();
    file.save_letter(&folder, "b");
    agent.write_all(b"one, ").unwrap();
    let found = file.look().remove(0);
    assert_eq!(found.bytes(), b"one, ");
    found.stored();
    assert!(file.look().is_empty());
    agent.write_all(b"two").unwrap();
    let found = file.look();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].bytes(), b"one, two");
}

#[test]
fn what_follows_a_stored_part_is_found_in_a_file_that_gave_way_before_the_last() {
    let (folder, mut file) = opened("a\n");
    let mut agent = OpenOptions::new().write(true).open(folder.file()).unwrap();
    file.save_letter(&folder, "b");
    file.save_letter(&folder, "c");
    agent.write_all(b"one, ").unwrap();
    let found = file.look().remove(0);
    assert_eq!(found.bytes(), b"one, ");
    found.stored();
    assert!(file.look().is_empty());
    agent.write_all(b"two").unwrap();
    let found = file.look();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].bytes(), b"one, two");
}

#[test]
fn a_file_that_gave_way_before_the_last_goes_two_looks_after_it_was_stored() {
    let (folder, mut file) = opened("a\n");
    let mut agent = OpenOptions::new().write(true).open(folder.file()).unwrap();
    file.save_letter(&folder, "b");
    file.save_letter(&folder, "c");
    agent.write_all(b"x").unwrap();
    file.look().remove(0).stored();
    let kept = [(); 3].map(|()| {
        assert!(file.look().is_empty());
        lock(&file.disk.state).lates.len()
    });
    assert_eq!(kept, [2, 1, 1]);
}

/// The most that is handed out of a file that gave way.
const MOST: u64 = 16 << 20;

/// A program can write a log into it for hours.
#[test]
fn a_look_hands_out_the_first_16_mib_and_no_more() {
    let (folder, mut file) = opened("a\n");
    let agent = OpenOptions::new().write(true).open(folder.file()).unwrap();
    file.save_letter(&folder, "b");
    // All of it but the start is a hole.
    agent.set_len(MOST + 1).unwrap();
    let found = file.look().remove(0);
    assert!(found.bytes().starts_with(b"a\n"));
    assert_eq!(found.bytes().len() as u64, MOST);
}

#[test]
fn a_look_says_whether_a_file_goes_on_behind_what_it_hands_out() {
    let (folder, mut file) = opened("a\n");
    let agent = OpenOptions::new().write(true).open(folder.file()).unwrap();
    file.save_letter(&folder, "b");
    agent.set_len(MOST).unwrap();
    assert!(!file.look().remove(0).is_cut());
    agent.set_len(MOST + 1).unwrap();
    assert!(file.look().remove(0).is_cut());
}

/// But once more if it was whole before: the person has not heard yet that the
/// rest is not kept.
#[test]
fn a_file_that_was_cut_and_stored_is_not_found_again_as_it_grows() {
    let (folder, mut file) = opened("a\n");
    let mut agent = OpenOptions::new().write(true).open(folder.file()).unwrap();
    file.save_letter(&folder, "b");
    for size in [MOST, MOST + 1] {
        agent.set_len(size).unwrap();
        let found = file.look();
        assert_eq!(found.len(), 1, "{size}");
        found.into_iter().for_each(Found::stored);
    }
    agent.set_len(MOST + 2).unwrap();
    assert!(file.look().is_empty());
    // It is still kept: its first letter becomes another one.
    agent.write_all(b"x").unwrap();
    let found = file.look();
    assert_eq!(found.len(), 1);
    assert!(found[0].is_cut());
}

/// The agent has the file open since the first save, so it writes into the one
/// that gives way to the second.
#[test]
fn the_last_file_that_gave_way_is_kept_though_something_was_found_in_it() {
    let (folder, mut file) = opened("a\n");
    file.type_in("b");
    let save = file.save().unwrap();
    End::Saved.of(save, &folder, &mut || {});
    let mut agent = OpenOptions::new().write(true).open(folder.file()).unwrap();
    file.type_in("c");
    let save = file.save().unwrap();
    End::Saved.of(save, &folder, &mut || {});
    agent.write_all(b"x").unwrap();
    let found = file.look().remove(0);
    assert_eq!(found.bytes(), b"x\nb");
    // It is taken back before it was stored.
    agent.rewind().unwrap();
    agent.write_all(b"a").unwrap();
    found.stored();
    for _ in 0..2 {
        assert!(file.look().is_empty());
    }
    agent.write_all(b"late").unwrap();
    let found = file.look();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].bytes(), b"alate");
}

/// Each one holds all of an old text on the disk.
#[test]
fn only_the_last_file_that_gave_way_is_kept() {
    let (folder, mut file) = opened("a\n");
    let save = |file: &mut File| {
        file.type_in("b");
        let save = file.save().unwrap();
        End::Saved.of(save, &folder, &mut || {});
    };
    let kept_after_a_look = |file: &File| {
        assert!(file.look().is_empty());
        lock(&file.disk.state).lates.len()
    };
    for _ in 0..3 {
        save(&mut file);
        assert_eq!(kept_after_a_look(&file), 1);
    }
    // One that nobody has looked through yet stays for another look.
    save(&mut file);
    let mut agent = OpenOptions::new().write(true).open(folder.file()).unwrap();
    save(&mut file);
    let kept = [(); 3].map(|()| kept_after_a_look(&file));
    assert_eq!(kept, [2, 1, 1]);
    // It is the one that the agent still has open.
    agent.write_all(b"x").unwrap();
    assert_eq!(file.look().len(), 1);
}
