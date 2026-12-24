//! A file that is left with something unsaved in it, and is opened again, or
//! comes back from its draft.

use super::*;
use crate::{diff, rows::Row, undo::Unmade};

impl File {
    fn leave(self) -> Option<Unsaved> {
        Unsaved::new(self.open, self.disk)
    }

    fn draft(&self) -> Option<Draft> {
        self.disk.draft(self.open.text(), self.open.selection())
    }
}

fn again(kept: Unsaved) -> File {
    let (open, disk) = kept.open(None, Text::new(""), Mode::Whole);
    File { open, disk }
}

/// The app has gone, and only what was stored is left.
fn restarted(draft: Option<Draft>) -> File {
    let bytes = draft.unwrap().to_bytes();
    again(Draft::from_bytes(&bytes).unwrap().into())
}

/// What the person has, and what it was made from.
fn texts(draft: Option<Draft>) -> Option<(String, String)> {
    draft.map(|draft| (all(&draft.text), all(&draft.shown)))
}

fn pair(text: &str, shown: &str) -> Option<(String, String)> {
    Some((text.to_owned(), shown.to_owned()))
}

/// Whether a read that begins now counts.
fn reads(kept: &mut Unsaved, folder: &Folder) -> bool {
    let number = kept.reading();
    let never = AtomicBool::new(false);
    let read = reading::read(folder.0.path(), Path::new("file"), &never);
    kept.news(number, read.map(|read| OnDisk::new(&read, &[])))
}

#[test]
fn a_file_that_was_left_goes_on_where_it_was() {
    assert!(File::new("a\n").leave().is_none());
    let mut file = File::new("a\n");
    file.type_in("b");
    let selection = Selection { anchor: 3, head: 1 };
    file.open.select(HEIGHTS, selection);
    let kept = file.leave().unwrap();
    assert!(kept.is_unsaved() && !kept.wants_read());
    let mut file = again(kept);
    assert_eq!((&*file.text(), &*file.stand()), ("a\nb", "unsaved"));
    assert_eq!(file.open.selection(), selection);
    file.undo();
    assert_eq!((&*file.text(), &*file.stand()), ("a\n", "even"));
    assert!(file.leave().is_none());
}

/// The first comparison folds away what no change is near.
#[test]
fn the_line_of_the_cursor_is_in_no_fold_once_the_file_is_open_again() {
    let text = numbered("quay");
    let mut file = File::new(&text);
    file.type_in("b");
    let cursor = Selection::at(file.open.text().start_of(50));
    file.open.select(HEIGHTS, cursor);
    let kept = file.leave().unwrap();
    let (mut open, _) = kept.open(None, Text::new(&text), Mode::Changed);
    let changes = diff::compare(open.base(), open.text());
    assert!(open.compared(HEIGHTS, open.text().version(), changes));
    let row = open.rows().row(open.rows().row_of(50));
    assert!(matches!(row, Some(Row::Same { current: 50, .. })));
}

#[test]
fn what_is_unsaved_outlives_a_restart_but_for_its_steps() {
    let mut file = File::new("a\n");
    file.type_in("b");
    let selection = Selection { anchor: 3, head: 1 };
    file.open.select(HEIGHTS, selection);
    let mut file = restarted(file.draft());
    assert_eq!((&*file.text(), &*file.stand()), ("a\nb", "unsaved"));
    assert_eq!(file.open.selection(), selection);
    assert_eq!(file.open.undo(HEIGHTS), Err(Unmade::NoStep));
    file.holds("a\n");
    assert_eq!(file.stand(), "unsaved");
}

#[test]
fn a_draft_is_made_from_the_text_that_is_known_to_be_on_the_disk() {
    let (folder, mut file) = opened("a\n");
    assert!(file.draft().is_none());
    file.type_in("b");
    let save = file.save().unwrap();
    let mut meanwhile = None;
    End::Saved.of(save, &folder, &mut || {
        file.type_in("c");
        meanwhile = file.draft();
    });
    assert_eq!(texts(meanwhile), pair("a\nbc", "a\n"));
    assert_eq!(texts(file.draft()), pair("a\nbc", "a\nb"));
    let save = file.save().unwrap();
    End::Saved.of(save, &folder, &mut || {});
    assert!(file.draft().is_none());
}

/// Saved is saved, though a power failure could take it back.
#[test]
fn a_draft_goes_after_a_save_also_if_the_folder_was_not_synced() {
    let mut unsynced = |step: Step| match step {
        Step::Sync => Err(io::Error::other("stopped")),
        _ => Ok(()),
    };
    for leaves in [false, true] {
        let (folder, mut file) = opened("a\n");
        file.type_in("b");
        let save = file.save().unwrap();
        if leaves {
            let kept = file.leave().unwrap();
            assert!(!folder.run(save, &mut unsynced).is_synced);
            assert!(!kept.is_unsaved());
        } else {
            assert!(!folder.run(save, &mut unsynced).is_synced);
            assert!(file.draft().is_none());
        }
    }
}

#[test]
fn a_file_left_during_a_save_is_settled_by_its_end_and_the_read_after_it() {
    for end in ENDS {
        let (folder, mut file) = opened("a\n");
        file.type_in("b");
        let save = file.save().unwrap();
        let mut kept = file.leave().unwrap();
        assert_eq!(texts(kept.draft()), pair("a\nb", "a\n"));
        end.of(save, &folder, &mut || {});
        assert_eq!(kept.is_unsaved(), end != End::Saved, "{end:?}");
        assert!(kept.wants_read(), "{end:?}");
        assert!(reads(&mut kept, &folder));
        assert!(!kept.wants_read(), "{end:?}");
        let stand = match end {
            End::Saved | End::Kept | End::Panic => {
                assert!(!kept.is_unsaved(), "{end:?}");
                if end == End::Kept {
                    // Nobody else knows where the agent's text is.
                    let told = kept.take_failures();
                    let [Unwritten::Kept(name)] = &*told else {
                        panic!("the name is not told: {told:?}");
                    };
                    let beside = fs::read_to_string(folder.0.path().join(name));
                    assert_eq!(beside.unwrap(), "x\n");
                }
                continue;
            }
            End::Changed => "ask x\n",
            End::Gone => "ask: gone",
            End::Refused | End::Failed | End::Never => "unsaved",
        };
        assert_eq!(texts(kept.draft()), pair("a\nb", "a\n"), "{end:?}");
        let mut file = again(kept);
        assert_eq!((&*file.text(), &*file.stand()), ("a\nb", stand), "{end:?}");
        // The person is told only now, but they are told.
        let told = file.disk.take_failures();
        assert_eq!(told.is_empty(), stand != "unsaved", "{end:?}");
    }
}

/// `ab` was shown, `a` was being saved, and by now it is `ab` again. It reads
/// like the text that was shown, but the file holds `a`.
#[test]
fn what_was_typed_back_is_not_lost_if_the_save_of_a_file_that_was_left_breaks_off() {
    for end in [End::Panic, End::Kept] {
        for is_put_back in [false, true] {
            let (folder, mut file) = opened("ab");
            file.take_out();
            let save = file.save().unwrap();
            file.type_in("b");
            let mut kept = file.leave().unwrap();
            assert_eq!(texts(kept.draft()), pair("ab", "ab"));
            end.of(save, &folder, &mut || {});
            assert_eq!(folder.text(), "a");
            assert_eq!(texts(kept.draft()), pair("ab", "ab"), "{end:?}");
            if is_put_back {
                folder.write("ab");
            }
            assert!(reads(&mut kept, &folder));
            assert_eq!(kept.is_unsaved(), !is_put_back, "{end:?}");
            if !is_put_back {
                assert_eq!(again(kept).stand(), "ask a", "{end:?}");
            }
        }
    }
}

/// The same, but the app is gone before the save has ended.
#[test]
fn what_was_typed_back_is_not_lost_if_the_app_dies_in_the_save() {
    for (now, stand) in [("ab", "even"), ("a", "ask a"), ("x", "ask x")] {
        let mut file = File::new("ab");
        file.take_out();
        let _save = file.save().unwrap();
        file.type_in("b");
        let mut file = restarted(file.draft());
        assert_eq!((&*file.text(), &*file.stand()), ("ab", "unsaved"));
        file.holds(now);
        assert_eq!((&*file.text(), &*file.stand()), ("ab", stand));
        assert_eq!(file.draft().is_none(), stand == "even");
    }
}

#[test]
fn a_question_that_is_over_by_then_does_not_come_back_with_the_file() {
    for (now, stand) in [("a\n", "unsaved"), ("x\n", "ask x\n")] {
        let mut file = File::new("a\n");
        file.type_in("b");
        file.holds("x\n");
        assert_eq!(file.stand(), "ask x\n");
        let mut file = again(file.leave().unwrap());
        assert_eq!(file.stand(), "unsaved");
        file.holds(now);
        assert_eq!((&*file.text(), &*file.stand()), ("a\nb", stand));
    }
}

/// Our file is at the path until the other program's is put back. That is news
/// when the save ends, and it goes when the file is left, but no read from
/// before it may take its place: this one has found what the person has.
#[test]
fn a_read_that_finds_our_file_does_not_count_after_the_file_was_left_either() {
    let (folder, mut file) = opened("a\n");
    file.type_in("b");
    let save = file.save().unwrap();
    let mut late = Vec::new();
    folder.run(save, &mut |step| {
        if step == Step::Exchange {
            folder.write("x\n");
        } else if step == Step::Look {
            assert_eq!(folder.text(), "a\nb");
            late.extend([file.begin_read(&folder), file.begin_read(&folder)]);
        }
        Ok(())
    });
    let mut kept = file.leave().unwrap();
    let (number, news) = late.remove(0);
    assert!(!kept.news(number, news));
    assert_eq!(texts(kept.draft()), pair("a\nb", "a\n"));
    // Nor once it is open again.
    let mut file = again(kept);
    let (number, news) = late.remove(0);
    assert!(!file.disk.news(number, news));
    assert_eq!((&*file.text(), &*file.stand()), ("a\nb", "unsaved"));
    assert!(file.reads(&folder));
    assert_eq!(file.stand(), "ask x\n");
}

#[test]
fn a_file_opened_again_while_it_is_saved_is_read_once_more_after_that() {
    for end in ENDS {
        let (folder, mut file) = opened("a\n");
        file.type_in("b");
        let save = file.save().unwrap();
        let (number, news) = file.begin_read(&folder);
        let mut file = again(file.leave().unwrap());
        assert!(!file.reads(&folder) && !file.disk.wants_read());
        end.of(save, &folder, &mut || {});
        assert!(file.disk.wants_read(), "{end:?}");
        assert!(!file.disk.news(number, news), "{end:?}");
        assert!(file.disk.wants_read(), "{end:?}");
        assert!(file.reads(&folder), "{end:?}");
        assert!(!file.disk.wants_read(), "{end:?}");
    }
}

#[test]
fn what_is_written_into_a_file_that_gave_way_is_found_after_the_file_was_left() {
    let (folder, mut file) = opened("a\n");
    let mut agent = OpenOptions::new().write(true).open(folder.file()).unwrap();
    file.type_in("b");
    let save = file.save().unwrap();
    let kept = file.leave().unwrap();
    End::Saved.of(save, &folder, &mut || {});
    agent.write_all(b"x").unwrap();
    let found = kept.look().run();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].bytes(), b"x\n");
}

/// The save ends while the file is being left, and nobody but the look has the
/// file that gave way then.
#[test]
fn a_look_finds_what_a_save_hands_over_after_it_was_asked_for() {
    let (folder, mut file) = opened("a\n");
    let mut agent = OpenOptions::new().write(true).open(folder.file()).unwrap();
    file.type_in("b");
    let save = file.save().unwrap();
    let mut look = None;
    folder.run(save, &mut |step| {
        if step == Step::Sync {
            agent.write_all(b"x").unwrap();
            look = Some(file.disk.look());
        }
        Ok(())
    });
    assert!(file.leave().is_none());
    let found = look.unwrap().run();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].bytes(), b"x\n");
}
