//! A view goes with something unsaved in it, or gives it up, and somebody goes on
//! from there.

use super::{holders::Holder, *};
use crate::desktop::views::code::{reading::Answer, surface::GoTo};

/// So many lines that they are not all in sight.
fn long() -> String {
    "one\n".to_owned() + &"line\n".repeat(300)
}

fn has_caret(desk: &mut Desk, pane: usize) -> bool {
    desk.view(pane)
        .read_with(desk.cx, |view, _| view.has_caret())
}

/// Leave the file in the first pane in the same moment in which a save begins.
fn leave_during_a_save(desk: &mut Desk) {
    let target = desk.target();
    desk.files[0].update(desk.cx, |file, cx| {
        let view = file.surface().unwrap().clone();
        view.update(cx, |view, cx| view.act(Act::TryAgain, cx));
        file.clear(cx);
    });
    // The last frame holds the view until there is another one, and nothing runs in
    // the background until it is waited for.
    desk.cx.update(|window, _| window.refresh());
    desk.cx.update(|_, cx| {
        let known = holders::known(&target, cx).unwrap();
        assert!(matches!(known.holder, Some(Holder::Left(_))));
    });
    desk.settle();
}

/// Its next letter would be refused, and there is no other pane to type in.
#[gpui::test]
fn another_pane_takes_what_was_left_and_stays_where_it_is(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.write(long());
    desk.open(1);
    desk.keys(1, "enter x");
    desk.keys(0, "enter");
    desk.go_to_line(100);
    desk.close(1);
    let typed = "x".to_owned() + &long();
    assert_eq!((desk.text(0), desk.first_line()), (typed.clone(), 100));
    assert!(desk.is_unsaved() && !has_caret(&mut desk, 0));
    assert_eq!(desk.says(0), None);
    // Nobody has clicked in this text.
    desk.keys(0, "y");
    assert_eq!(desk.text(0), typed);
    desk.keys(0, "secondary-z");
    assert_eq!((desk.text(0), desk.is_unsaved()), (long(), false));
}

/// All that could be taken back there would go.
#[gpui::test]
fn a_pane_that_was_typed_in_asks_before_it_takes_what_was_left(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.open(1);
    desk.keys(0, "enter x secondary-s");
    desk.keys(1, "enter y");
    desk.close(1);
    assert_eq!(
        (desk.text(0), desk.says(0)),
        ("xone\n".into(), says(ELSEWHERE, &[BRING]))
    );
    desk.click(0, BRING);
    assert!(desk.text(0).contains('y'));
    assert_eq!(desk.says(0), None);
}

#[gpui::test]
fn who_opens_the_file_next_goes_on_where_it_was_left(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.write(long());
    desk.go_to_line(200);
    desk.keys(0, "enter x");
    desk.close(0);
    // Nobody has waited for the timer.
    assert!(desk.is_unsaved() && desk.has_draft());
    desk.open(1);
    assert!(desk.text(1).contains("xline\n"));
    let view = desk.view(1);
    let first = view.read_with(desk.cx, |view, _| view.first_line());
    assert!(first > 100, "{first}");
    drop(view);
    desk.keys(1, "secondary-z");
    assert_eq!((desk.text(1), desk.is_unsaved()), (long(), false));
    assert!(!desk.has_draft());
}

#[gpui::test]
fn what_comes_of_a_save_is_settled_also_where_nobody_shows_the_file(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.keys(0, "enter x");
    leave_during_a_save(&mut desk);
    assert_eq!((desk.disk(), desk.draft()), ("xone\n".into(), None));
    assert!(!desk.is_unsaved());

    desk.open(0);
    desk.keys(0, "enter y");
    desk.set_writable(false);
    leave_during_a_save(&mut desk);
    assert_eq!(desk.disk(), "xone\n");
    assert!(desk.is_unsaved() && desk.draft().unwrap().contains('y'));
    desk.open(0);
    assert_eq!(desk.says(0), says(READ_ONLY, &["Try again"]));
    desk.set_writable(true);
    desk.click(0, "Try again");
    assert!(desk.disk().contains('y') && !desk.is_unsaved());
}

/// "Not saved" does this, and a pane can show the file meanwhile.
#[gpui::test]
fn what_was_deleted_is_not_stored_again_by_the_view_that_had_it(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.keys(0, "enter x");
    let target = desk.target();
    desk.cx.update(|_, cx| {
        let deleted = shelf::delete_unsaved(&target, cx);
        cx.spawn(async move |_| deleted.await.unwrap()).detach();
    });
    desk.wait(2 * AT_LATEST);
    assert_eq!(desk.text(0), "one\n");
    assert!(!desk.is_unsaved() && !desk.has_draft());
    // The file is free, and what comes next counts as any other text.
    desk.keys(0, "enter y");
    assert!(desk.text(0).contains('y') && desk.is_unsaved());
}

/// Else it would be on the disk with nothing that leads to it, until the next start.
#[gpui::test]
fn a_text_that_is_kept_is_listed_also_if_its_view_has_gone(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let folder = desk.folder.path().join(DRAFTS);
    desk.store_in(folder);
    desk.keys(0, "enter x");
    desk.write("new\n");
    desk.files[0].update(desk.cx, |file, cx| {
        let view = file.surface().unwrap().clone();
        view.update(cx, |view, cx| view.act(Act::UseNew, cx));
        file.clear(cx);
    });
    // As in `leave_during_a_save`.
    desk.cx.update(|window, _| window.refresh());
    desk.settle();
    assert_eq!(desk.kept(), ["xone\n"]);
    assert_eq!(desk.cx.update(|_, cx| holders::kept(cx).len()), 1);
}

/// Its view stays, so nothing is handed on by itself.
#[gpui::test]
fn what_a_hidden_pane_has_is_brought_here(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.open(1);
    desk.keys(0, "enter x");
    let view = desk.view(0);
    desk.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.replace_and_mark_text_in_range(None, "ni", None, window, cx);
        });
    });
    drop(view);
    let (target, left) = (desk.target(), Unwritten::Kept(".saving-1-2".into()));
    desk.cx
        .update(|_, cx| holders::failed(&target, vec![left], cx));
    let failure = desk.says(0);
    desk.panes.update(desk.cx, |panes, cx| {
        panes.hides_first = true;
        cx.notify();
    });
    draw_window(desk.cx);
    assert_eq!(desk.text(0), "xnione\n");

    desk.click(1, BRING);
    let texts = (desk.text(0), desk.text(1));
    assert_eq!(texts, ("one\n".into(), "xnione\n".into()));
    assert_eq!(
        (desk.says(0), desk.says(1)),
        (says(ELSEWHERE, &[BRING]), failure)
    );
    assert!(!has_caret(&mut desk, 1) && desk.is_unsaved());
    desk.keys(1, "secondary-z secondary-z");
    assert_eq!((desk.text(1), desk.is_unsaved()), ("one\n".into(), false));
}

#[gpui::test]
fn what_is_brought_here_during_a_save_hears_what_came_of_it(cx: &mut TestAppContext) {
    for is_writable in [true, false] {
        let mut desk = Desk::new(cx);
        desk.open(1);
        desk.keys(0, "enter x");
        desk.set_writable(is_writable);
        let (target, files) = (desk.target(), desk.files.clone());
        desk.cx.update(|_, cx| {
            let view = files[0].read(cx).surface().unwrap().clone();
            view.update(cx, |view, cx| view.act(Act::TryAgain, cx));
            files[1].update(cx, |file, cx| file.bring_here(&target, cx));
        });
        desk.settle();
        assert_eq!(desk.text(1), "xone\n");
        assert_eq!(desk.is_unsaved(), !is_writable);
        let said = says(READ_ONLY, &["Try again"]).filter(|_| !is_writable);
        assert_eq!(desk.says(1), said);
        desk.set_writable(true);
    }
}

#[gpui::test]
fn what_is_unsaved_is_there_again_after_a_restart(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.store_in(desk.folder.path().join(DRAFTS));
    desk.keys(0, "enter x");
    desk.restart();
    assert!(desk.is_unsaved(), "it is marked before anybody opens it");
    desk.open(0);
    let typed = |desk: &mut Desk| (desk.text(0), desk.says(0));
    assert_eq!(typed(&mut desk), ("xone\n".into(), None));

    // Nobody has typed a letter since. Another program writes the file.
    desk.restart();
    fs::write(desk.folder.path().join("a"), "two\n").unwrap();
    desk.open(0);
    let asked = says(CHANGED, &["Keep mine", "Use the new text"]);
    assert_eq!(typed(&mut desk), ("xone\n".into(), asked));

    desk.restart();
    fs::remove_file(desk.folder.path().join("a")).unwrap();
    desk.open(0);
    let gone = says(GONE, &["Save it again", "Copy it", "Discard"]);
    assert_eq!(typed(&mut desk), ("xone\n".into(), gone));

    // Somebody has saved the same elsewhere.
    desk.restart();
    fs::write(desk.folder.path().join("a"), "xone\n").unwrap();
    desk.open(0);
    assert_eq!(typed(&mut desk), ("xone\n".into(), None));
    assert!(!desk.is_unsaved() && !desk.has_draft());
}

#[gpui::test]
fn a_draft_that_cannot_be_read_is_named_and_never_written_over(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.store_in(desk.folder.path().join(DRAFTS));
    desk.keys(0, "enter x");
    desk.restart();
    let draft = desk.stored_files("draft").pop().unwrap();
    fs::write(&draft, "broken").unwrap();
    desk.open(0);
    assert_eq!((desk.text(0), desk.is_unsaved()), ("one\n".into(), false));
    let named = |file: &PathBuf| {
        let words = "An earlier unsaved text of this file could not be read. It is in";
        says(&format!("{words} {}.", file.display()), &[])
    };
    assert_eq!(desk.says(0), named(&draft));

    desk.keys(0, "enter y");
    desk.wait(SOON);
    desk.hear_of_the_store();
    assert_eq!(desk.draft().as_deref(), Some("yone\n"));
    let aside = desk.stored_files("aside").pop().unwrap();
    assert_eq!(fs::read_to_string(&aside).unwrap(), "broken");
    assert_eq!(desk.says(0), named(&aside));
    let target = desk.target();
    desk.cx.update(|_, cx| holders::close_aside(&target, cx));
    assert_eq!(desk.says(0), None);
    assert!(aside.exists());
}

/// The person has it by then, so nothing is to be kept for them any more.
#[gpui::test]
fn a_draft_that_could_be_read_at_last_goes_once_it_is_given_up_or_saved(cx: &mut TestAppContext) {
    for is_gone in [true, false] {
        let mut desk = Desk::new(cx);
        desk.store_in(desk.folder.path().join(DRAFTS));
        desk.keys(0, "enter x");
        desk.restart();
        let draft = desk.stored_files("draft").pop().unwrap();
        let allow = |mode| fs::set_permissions(&draft, fs::Permissions::from_mode(mode)).unwrap();
        allow(0o000);
        desk.open(0);
        assert_eq!(desk.text(0), "one\n");
        let (words, _) = desk.says(0).unwrap();
        assert!(words.starts_with("An earlier unsaved text"), "{words}");
        allow(0o600);
        desk.close(0);
        desk.open(0);
        assert_eq!((desk.text(0), desk.says(0)), ("xone\n".into(), None));

        // Within the second in which it would be stored again.
        if is_gone {
            fs::remove_file(desk.folder.path().join("a")).unwrap();
            desk.refresh(&Base::Same);
            desk.click(0, "Discard");
        } else {
            desk.keys(0, "secondary-s");
            assert_eq!(desk.disk(), "xone\n");
        }
        assert_eq!(desk.draft(), None);
        desk.restart();
        assert!(!desk.is_unsaved(), "it does not come back");
    }
}

/// The read that asked the store is given up for it.
#[gpui::test]
fn a_draft_is_found_also_if_git_answers_before_the_store(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.store_in(desk.folder.path().join(DRAFTS));
    desk.keys(0, "enter x");
    desk.restart();
    let target = desk.target();
    desk.files[0].update(desk.cx, |file, cx| {
        file.open(target, Base::Pending, Mode::Whole, Begin::Line(0), cx);
        file.refresh(Base::Same, Instant::now(), cx);
    });
    desk.settle();
    assert_eq!(
        (desk.text(0), desk.base()),
        ("xone\n".into(), "one\n".into())
    );
}

/// Two panes open the file, and the store answers one of them much later.
#[gpui::test]
fn a_draft_of_a_text_that_was_saved_meanwhile_does_not_come_back(cx: &mut TestAppContext) {
    for is_read in [true, false] {
        let mut desk = Desk::new(cx);
        desk.store_in(desk.folder.path().join(DRAFTS));
        desk.keys(0, "enter x");
        desk.restart();
        let (target, store) = (desk.target(), desk.store());
        // This pane can have been the only one that could not read it.
        let late = match is_read {
            true => Ok(store.read(&target).unwrap()),
            false => Err(PathBuf::from("a.draft")),
        };
        desk.files[1].update(desk.cx, |file, _| file.by_hand = Some(Vec::new()));
        desk.open(1);
        desk.open(0);
        desk.keys(0, "enter y secondary-s");
        let saved = desk.disk();
        assert!(saved.contains('y') && !desk.is_unsaved());

        let readers = desk.files[1].update(desk.cx, |file, _| file.by_hand.take());
        let (reader, _) = &readers.as_ref().unwrap()[0];
        reader.unbounded_send(Answer::Stored(late)).unwrap();
        desk.settle();
        assert_eq!((desk.text(1), desk.is_unsaved()), (saved, false));
        assert_eq!(desk.says(1), None);
    }
}

/// It was opened before Git said what the changes are counted from.
#[gpui::test]
fn the_first_base_brings_the_marks_and_shows_the_file_as_asked(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.write(long());
    desk.go_to_line(200);
    desk.keys(0, "enter x");
    let mode = |desk: &mut Desk| desk.view(0).read_with(desk.cx, |view, _| view.mode());
    for asked in [Mode::Changed, Mode::Whole] {
        desk.close(0);
        let (target, begin) = (desk.target(), Begin::Change(GoTo::First));
        desk.files[0].update(desk.cx, |file, cx| {
            file.open(target, Base::Pending, asked, begin, cx);
        });
        desk.settle();
        assert_eq!((mode(&mut desk), desk.first_line()), (Mode::Whole, 0));
        desk.refresh(&Base::Same);
        assert_eq!((mode(&mut desk), desk.base()), (asked, long()));
    }
    assert!(desk.first_line() > 100, "it begins at the change");
}
