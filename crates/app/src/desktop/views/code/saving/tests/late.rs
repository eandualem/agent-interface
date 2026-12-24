//! A program has the file open since before it was saved here, and writes into the one
//! that gave way.

use std::io::Write as _;

use super::{holders::Holder, *};

const LATE: &str = "Another program wrote into this file while it was saved. What it wrote ";

/// The program, which writes behind all that is there.
fn program(desk: &Desk) -> fs::File {
    let file = desk.folder.path().join("a");
    fs::OpenOptions::new().append(true).open(file).unwrap()
}

/// Wait until no look runs, and hear what came of them.
fn look(desk: &mut Desk) {
    let looks = desk.cx.update(|_, cx| holders::opened_looks(cx));
    assert!(looks.unwrap().wait(LONG));
    desk.settle();
}

/// The file is read again, as after any change in its worktree.
fn read_and_look(desk: &mut Desk) {
    desk.refresh(&Base::Same);
    look(desk);
}

/// How the line about it goes on after its first words, if it is there.
fn said(desk: &mut Desk, pane: usize) -> Option<String> {
    let (words, buttons) = desk.says(pane)?;
    assert!(buttons.is_empty(), "{buttons:?}");
    Some(words.strip_prefix(LATE).expect(&words).to_owned())
}

fn is_kept(said: Option<String>) -> bool {
    said.is_some_and(|said| said.starts_with("is in \"Not saved\" until "))
}

fn close_line(desk: &mut Desk) {
    let Some(Act::CloseLate(number)) = desk.strip(0).unwrap().closes else {
        panic!("it has no cross");
    };
    let target = desk.target();
    desk.cx
        .update(|_, cx| holders::close_late(&target, number, cx));
    assert_eq!(desk.says(0), None);
}

/// How many rows "Not saved" has for it.
fn rows(desk: &mut Desk) -> usize {
    desk.cx.update(|_, cx| holders::kept(cx).len())
}

fn desk(cx: &mut TestAppContext) -> Desk<'_> {
    let mut desk = Desk::new(cx);
    let folder = desk.folder.path().join(DRAFTS);
    desk.store_in(folder);
    desk
}

#[gpui::test]
fn what_another_program_wrote_late_is_kept_and_said_once(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let mut program = program(&desk);
    desk.keys(0, "enter x secondary-s");
    look(&mut desk);
    assert_eq!((desk.says(0), rows(&mut desk)), (None, 0));

    program.write_all(b"late\n").unwrap();
    read_and_look(&mut desk);
    assert!(is_kept(said(&mut desk, 0)));
    assert_eq!(
        (desk.kept(), rows(&mut desk)),
        (vec!["one\nlate\n".into()], 1)
    );
    assert_eq!(desk.disk(), "xone\n", "the file is the saved one");
    close_line(&mut desk);
    read_and_look(&mut desk);
    assert_eq!((desk.says(0), rows(&mut desk)), (None, 1));
}

/// A log goes on like this for as long as the program runs.
#[gpui::test]
fn a_program_that_writes_on_has_one_row_and_is_not_said_again(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let mut program = program(&desk);
    desk.keys(0, "enter x secondary-s");
    let target = desk.target();
    // The text that the line is about, and the only one in the list.
    let both = |desk: &mut Desk| {
        desk.cx.update(|_, cx| {
            let (_, late) = holders::late(&target, cx).unwrap();
            let [kept] = holders::kept(cx) else {
                panic!("one row");
            };
            (late.clone().unwrap().file, kept.file.clone())
        })
    };
    let mut before = None;
    for _ in 0..3 {
        program.write_all(b"late\n").unwrap();
        read_and_look(&mut desk);
        let (said, listed) = both(&mut desk);
        assert_eq!(said, listed);
        assert_ne!(before.replace(said), Some(listed), "with all of it");
    }
    close_line(&mut desk);
    program.write_all(b"more\n").unwrap();
    read_and_look(&mut desk);
    assert_eq!((desk.says(0), rows(&mut desk)), (None, 1));
    assert_eq!(desk.kept(), ["one\nlate\nlate\nlate\nmore\n"]);
}

/// What the view had waits for the end of the save, and nobody shows the file then.
#[gpui::test]
fn it_is_found_also_if_the_view_goes_during_the_first_save(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let mut program = program(&desk);
    desk.keys(0, "enter x");
    desk.files[0].update(desk.cx, |file, cx| {
        let view = file.surface().unwrap().clone();
        view.update(cx, |view, cx| view.act(Act::TryAgain, cx));
        file.clear(cx);
    });
    // The last frame holds the view until there is another one.
    desk.cx.update(|window, _| window.refresh());
    while desk.disk() == "one\n" {
        assert!(desk.cx.executor().tick(), "the file was not saved");
    }
    let target = desk.target();
    desk.cx.update(|_, cx| {
        let known = holders::known(&target, cx).unwrap();
        assert!(matches!(known.holder, Some(Holder::Left(_))));
    });
    program.write_all(b"late\n").unwrap();
    desk.settle();
    look(&mut desk);
    assert!(!desk.is_unsaved());
    assert_eq!(desk.kept(), ["one\nlate\n"]);
    desk.open(0);
    assert!(is_kept(said(&mut desk, 0)));
}

#[gpui::test]
fn that_it_could_not_be_kept_is_said_once_until_it_is(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    // Below a file nothing can be stored.
    let above = desk.folder.path().join("above");
    fs::write(&above, "").unwrap();
    desk.store_in(above.join(DRAFTS));
    let mut program = program(&desk);
    desk.keys(0, "enter x secondary-s");
    program.write_all(b"late\n").unwrap();
    read_and_look(&mut desk);
    let words = said(&mut desk, 0).unwrap();
    assert!(words.starts_with("could not be kept: "), "{words}");
    close_line(&mut desk);
    read_and_look(&mut desk);
    assert_eq!(desk.says(0), None);

    fs::remove_file(&above).unwrap();
    fs::create_dir(&above).unwrap();
    read_and_look(&mut desk);
    assert!(is_kept(said(&mut desk, 0)));
    assert_eq!(desk.kept(), ["one\nlate\n"]);
}

/// What is known of the files that gave way goes along with the text.
#[gpui::test]
fn it_is_found_once_by_the_pane_that_took_the_text_over(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let mut program = program(&desk);
    desk.open(1);
    desk.keys(0, "enter x secondary-s y");
    program.write_all(b"late\n").unwrap();
    desk.click(1, BRING);
    read_and_look(&mut desk);
    assert!(is_kept(said(&mut desk, 1)));
    read_and_look(&mut desk);
    assert_eq!((desk.kept().len(), rows(&mut desk)), (1, 1));
}

#[gpui::test]
fn the_last_look_comes_when_the_file_is_closed(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let mut program = program(&desk);
    desk.keys(0, "enter x secondary-s");
    look(&mut desk);
    program.write_all(b"late\n").unwrap();
    desk.close(0);
    look(&mut desk);
    assert_eq!(desk.kept(), ["one\nlate\n"]);
    desk.open(0);
    assert!(is_kept(said(&mut desk, 0)));
}

/// Nothing is unsaved then, and the view that would ask at its end is still there.
#[gpui::test]
fn the_end_of_the_app_looks_once_more_for_a_file_that_is_open(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let mut program = program(&desk);
    desk.keys(0, "enter x secondary-s");
    look(&mut desk);
    program.write_all(b"late\n").unwrap();
    assert!(!desk.is_unsaved());
    desk.cx
        .update(|_, cx| super::super::closing::finish_saves(LONG, cx));
    assert_eq!(desk.kept(), ["one\nlate\n"]);
}
