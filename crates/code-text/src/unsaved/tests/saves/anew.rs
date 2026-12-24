//! The file is gone, and the person has it saved again.

use std::os::unix::fs::PermissionsExt as _;

use super::*;

/// Something is typed, and then the file is deleted.
fn gone() -> (Folder, File) {
    let (folder, mut file) = opened("a\n");
    file.type_in("b");
    file.loses(&folder);
    (folder, file)
}

impl File {
    fn loses(&mut self, folder: &Folder) {
        fs::remove_file(folder.file()).unwrap();
        assert!(self.reads(folder));
        assert_eq!(self.stand(), "ask: gone");
    }

    fn save_anew(&mut self) -> Option<Save> {
        self.disk.save_anew(self.open.text())
    }
}

#[test]
fn a_file_that_is_gone_is_there_again_once_the_person_wants_that() {
    let (folder, mut file) = gone();
    // The key that saves is no answer.
    assert!(file.save().is_none());
    let save = file.save_anew().unwrap();
    assert!(file.save_anew().is_none(), "it runs");
    folder.run(save, &mut |step| {
        assert_eq!(file.stand(), "unsaved", "{step:?}");
        let draft = file.disk.draft(file.open.text(), file.open.selection());
        let draft = draft.expect("it is stored until this has ended");
        assert_eq!((&*all(&draft.text), &*all(&draft.shown)), ("a\nb", "a\n"));
        Ok(())
    });
    assert_eq!((&*folder.text(), &*file.stand()), ("a\nb", "even"));
    assert!(file.disk.wants_read() && file.reads(&folder));
    assert_eq!(file.stand(), "even");
    // Undo takes back what was typed and not the file.
    file.undo();
    assert_eq!((&*folder.text(), &*file.stand()), ("a\nb", "unsaved"));
    let save = file.save().unwrap();
    End::Saved.of(save, &folder, &mut || {});
    assert_eq!((&*folder.text(), &*file.stand()), ("a\n", "even"));
}

#[test]
fn nothing_is_saved_anew_unless_the_file_is_gone() {
    let (folder, mut file) = opened("a\n");
    assert!(file.save_anew().is_none());
    file.type_in("b");
    assert!(file.save_anew().is_none());
    folder.write("x\n");
    assert!(file.reads(&folder));
    assert!(file.save_anew().is_none());
    // It is back before the click.
    let (folder, mut file) = gone();
    folder.write("a\n");
    assert!(file.reads(&folder));
    assert!(file.save_anew().is_none());
    assert_eq!(file.stand(), "unsaved");
}

#[test]
fn what_another_program_puts_there_first_is_news_like_any_other() {
    for (text, stand) in [("x\n", "ask x\n"), ("a\nb", "even"), ("a\n", "unsaved")] {
        let (folder, mut file) = gone();
        let save = file.save_anew().unwrap();
        folder.run(save, &mut |step| {
            if step == Step::Exchange {
                folder.write(text);
            }
            Ok(())
        });
        assert_eq!((&*folder.text(), &*file.stand()), (text, stand));
        assert!(file.disk.take_failures().is_empty());
        assert!(file.reads(&folder));
        assert_eq!((&*file.text(), &*file.stand()), ("a\nb", stand));
    }
}

#[test]
fn a_file_that_could_not_be_saved_anew_asks_again_and_says_why() {
    let (folder, mut file) = gone();
    let nowhere = folder.0.path().join("none");
    let save = file.save_anew().unwrap();
    save.run(&nowhere, Path::new("file"));
    assert!(!nowhere.exists());
    let told = file.disk.take_failures();
    assert!(matches!(&*told, [Unwritten::Failed(_)]), "{told:?}");
    assert!(file.disk.wants_read() && file.reads(&folder));
    assert_eq!((&*file.text(), &*file.stand()), ("a\nb", "ask: gone"));
    let save = file.save_anew().unwrap();
    End::Saved.of(save, &folder, &mut || {});
    assert_eq!((&*folder.text(), &*file.stand()), ("a\nb", "even"));
}

#[test]
fn a_text_to_be_saved_while_the_file_is_made_anew_is_written_right_after_it() {
    let (folder, mut file) = gone();
    let save = file.save_anew().unwrap();
    let mut writes = 0;
    End::Saved.of(save, &folder, &mut || {
        writes += 1;
        if writes == 1 {
            file.type_in("c");
            assert!(file.save().is_none());
        }
    });
    assert_eq!(writes, 2);
    assert_eq!((&*folder.text(), &*file.stand()), ("a\nbc", "even"));
}

/// As it was read last, whatever became of that text.
#[test]
fn a_file_made_anew_can_be_run_by_its_owner_if_it_could_be_before() {
    for (opened_with, read_since, mode) in [
        (0o755, None, 0o700),
        (0o644, None, 0o600),
        (0o644, Some(("a\n", 0o755)), 0o700),
        (0o644, Some(("x\n", 0o755)), 0o700),
        (0o755, Some(("x\n", 0o644)), 0o600),
        // For the group alone.
        (0o644, Some(("a\n", 0o654)), 0o600),
    ] {
        let (folder, _) = opened("a\n");
        let set = |mode| {
            fs::set_permissions(folder.file(), fs::Permissions::from_mode(mode)).unwrap();
        };
        set(opened_with);
        let never = AtomicBool::new(false);
        let read = reading::read(folder.0.path(), Path::new("file"), &never);
        let mut file = File::with(OnDisk::new(&read.unwrap(), &[]));
        file.type_in("b");
        if let Some((text, mode)) = read_since {
            folder.write(text);
            set(mode);
            assert!(file.reads(&folder));
        }
        file.loses(&folder);
        let save = file.save_anew().unwrap();
        End::Saved.of(save, &folder, &mut || {});
        let is = fs::metadata(folder.file()).unwrap().permissions().mode();
        assert_eq!(is & 0o7777, mode, "{opened_with:o}, {read_since:?}");
    }
}
