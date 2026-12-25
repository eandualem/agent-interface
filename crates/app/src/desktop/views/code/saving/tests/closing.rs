//! When what is typed is stored, and what becomes of it at the end of the app.

use super::*;
use crate::desktop::views::code::saving::closing::{edit_generation, finish_saves, store_unsaved};

/// Nothing can be stored below a file, which stands where the folder is to be.
fn block(desk: &mut Desk) -> PathBuf {
    let above = desk.folder.path().join("above");
    fs::write(&above, "").unwrap();
    desk.store_in(above.join(DRAFTS));
    above
}

fn unblock(above: &Path) {
    fs::remove_file(above).unwrap();
    fs::create_dir(above).unwrap();
}

#[gpui::test]
fn a_draft_is_stored_in_a_pause_or_after_five_seconds(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let milliseconds = Duration::from_millis;
    desk.keys(0, "enter x");
    desk.wait(milliseconds(999));
    assert_eq!(desk.draft(), None);
    desk.wait(milliseconds(1));
    assert_eq!(desk.draft().as_deref(), Some("xone\n"));

    for _ in 0..5 {
        desk.keys(0, "y");
        desk.wait(milliseconds(900));
    }
    desk.keys(0, "y");
    assert_eq!(desk.draft().as_deref(), Some("xone\n"));
    desk.wait(milliseconds(500));
    assert_eq!(desk.draft().as_deref(), Some("xyyyyyyone\n"));
}

#[gpui::test]
fn a_draft_that_failed_is_said_until_a_later_one_is_stored(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let above = block(&mut desk);
    desk.keys(0, "enter x");
    desk.wait(SOON);
    desk.hear_of_the_store();
    let (words, _) = desk.says(0).unwrap();
    let failed = "Your unsaved text could not be stored for a restart";
    assert!(words.starts_with(failed), "{words}");

    unblock(&above);
    desk.keys(0, "y");
    desk.wait(SOON);
    desk.hear_of_the_store();
    assert_eq!(desk.says(0), None);
    assert_eq!(desk.draft().as_deref(), Some("xyone\n"));
}

/// Else they would be asked about the same text again after a crash.
#[gpui::test]
fn keep_mine_alone_is_stored_too(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.store_in(desk.folder.path().join(DRAFTS));
    desk.keys(0, "enter x");
    desk.wait(SOON);
    desk.write("two\n");
    desk.click(0, "Keep mine");
    desk.wait(SOON);
    desk.hear_of_the_store();
    desk.crash();
    desk.open(0);
    assert_eq!((desk.text(0), desk.says(0)), ("xone\n".into(), None));
}

/// Its view is there until the next frame, and here for longer.
#[gpui::test]
fn a_text_that_was_discarded_is_not_stored_again(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.keys(0, "enter x");
    let view = desk.view(0);
    fs::remove_file(desk.folder.path().join("a")).unwrap();
    desk.refresh(&Base::Same);
    desk.click(0, "Discard");
    assert!(!desk.is_unsaved());
    desk.wait(SOON);
    assert_eq!(desk.draft(), None);
    drop(view);
}

/// Nothing runs in the background of this test while the end waits.
#[gpui::test]
fn the_end_does_not_wait_for_ever_for_a_save_that_hangs(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.keys(0, "enter x");
    let view = desk.view(0);
    desk.cx.update(|_, cx| {
        view.update(cx, |view, cx| view.act(Act::TryAgain, cx));
        finish_saves(Duration::from_millis(20), cx);
    });
    assert_eq!(desk.disk(), "one\n");
    assert_eq!(desk.draft().as_deref(), Some("xone\n"));
}

/// The thread of the interface waits, so nobody else tells it what came of it.
#[gpui::test]
fn the_end_waits_for_a_save_and_needs_no_draft_of_it(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.keys(0, "enter x");
    desk.wait(SOON);
    assert!(desk.has_draft());
    let (target, view) = (desk.target(), desk.view(0));
    desk.cx.update(|_, cx| {
        let save = view.update(cx, |view, _| {
            let [typed, _] = view.texts();
            view.saving.disk.save(&typed).unwrap()
        });
        let running = holders::save_begins(&target, cx);
        let saving = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            drop(save.run(&target.worktree, Path::new(&target.path)));
            drop(running);
        });
        finish_saves(LONG, cx);
        saving.join().unwrap();
    });
    assert_eq!((desk.disk(), desk.draft()), ("xone\n".into(), None));
}

#[gpui::test]
fn what_could_not_be_stored_is_tried_again_at_the_end(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let above = block(&mut desk);
    desk.keys(0, "enter x");
    let store = |desk: &mut Desk| {
        let storing = desk.cx.update(|_, cx| store_unsaved(cx));
        storing.wait(LONG)
    };
    assert!(store(&mut desk).is_err());
    unblock(&above);
    store(&mut desk).unwrap();
    assert_eq!(desk.draft().as_deref(), Some("xone\n"));

    // Whoever types on while that goes on is noticed.
    let typed = |desk: &mut Desk| desk.cx.update(|_, cx| edit_generation(cx));
    let before = typed(&mut desk);
    desk.keys(0, "y");
    assert!(typed(&mut desk) > before);
}
