//! The file is gone, and one click makes it anew with what was typed.

use super::*;

const ANEW: &str = "Save it again";

impl Desk<'_> {
    /// Another program deletes the file.
    fn delete(&mut self) {
        fs::remove_file(self.folder.path().join("a")).unwrap();
        self.refresh(&Base::Same);
    }

    fn set_mode(&self, path: PathBuf, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn mode(&self) -> u32 {
        let data = fs::metadata(self.folder.path().join("a")).unwrap();
        data.permissions().mode() & 0o7777
    }
}

#[gpui::test]
fn a_file_that_is_gone_is_saved_again_by_one_click(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.keys(0, "enter x");
    desk.delete();
    assert_eq!(desk.says(0), says(GONE, &[ANEW, "Copy it", "Discard"]));
    assert_eq!(desk.more(0), "Saved again, it can be read by you alone.");
    // The key that saves is no answer.
    desk.keys(0, "secondary-s");
    assert!(!desk.folder.path().join("a").exists());

    desk.click(0, ANEW);
    assert_eq!((desk.disk(), desk.mode()), ("xone\n".into(), 0o600));
    assert_eq!(desk.says(0), None);
    assert!(!desk.is_unsaved() && !desk.has_draft());
    // Undo takes back what was typed and not the file.
    desk.keys(0, "secondary-z");
    let texts = (desk.text(0), desk.disk());
    assert_eq!(texts, ("one\n".into(), "xone\n".into()));
    assert!(desk.is_unsaved());
}

/// The file was read once, as it was opened.
#[gpui::test]
fn a_script_that_is_saved_again_can_be_run_as_before(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.close(0);
    desk.set_mode(desk.folder.path().join("a"), 0o755);
    desk.open(0);
    desk.keys(0, "enter x");
    desk.delete();
    desk.click(0, ANEW);
    assert_eq!((desk.disk(), desk.mode()), ("xone\n".into(), 0o700));
}

#[gpui::test]
fn why_a_file_could_not_be_saved_again_stands_below_the_question(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.keys(0, "enter x");
    desk.delete();
    // Nothing can be made in the folder.
    let folder = desk.folder.path().to_owned();
    desk.set_mode(folder.clone(), 0o500);
    desk.click(0, ANEW);
    let more = desk.more(0);
    assert!(more.starts_with("It could not be saved: "), "{more}");
    assert_eq!(desk.says(0), says(GONE, &[ANEW, "Copy it", "Discard"]));
    assert!(desk.is_unsaved());

    desk.set_mode(folder, 0o700);
    desk.click(0, ANEW);
    assert_eq!((desk.disk(), desk.says(0)), ("xone\n".into(), None));
}
