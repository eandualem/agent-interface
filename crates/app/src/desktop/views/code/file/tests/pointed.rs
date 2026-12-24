//! A message about lines of a file leads back to them.

use agent_interface_roster::conversations::code::Side;

use super::*;

/// Point at a line of `a`, counted from 1: an old one if it was `counted_in` a commit.
fn point_at(
    line: usize,
    counted_in: Option<&Base>,
    file: &Entity<File>,
    cx: &mut VisualTestContext,
) {
    let (side, commit, path) = match counted_in {
        Some(Base::At { commit, path }) => (Side::Base, Some(commit.clone()), path.as_str()),
        _ => (Side::Current, None, "a"),
    };
    let place = Place {
        path: path.to_owned(),
        first_line: Some(line),
        last_line: Some(line),
        side,
        commit,
    };
    file.update(cx, |file, cx| file.point_at(&place, cx));
    cx.run_until_parked();
}

/// Have another file on screen, so that `a` has to be opened.
fn show_b(file: &Entity<File>, cx: &mut VisualTestContext) {
    let b = lines("b", many);
    let reader = open(file, "b", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&b, &lines("b", |_| false)), cx);
    assert_eq!(position(file, cx), 0);
}

/// `a` without its lines 20 to 29.
fn shorter() -> Text {
    let left = (0..200).filter(|line| !(20..30).contains(line));
    Text::new(&left.map(|line| format!("a {line}\n")).collect::<String>())
}

/// Type a letter in `a`, leave it unsaved, and point at line 100 as the file is opened
/// again. Its view is made of what was typed, before anybody has read a base. Gives the
/// line at the top once that is there.
fn point_after_typing(text: &Text, counted_in: Option<&Base>, cx: &mut TestAppContext) -> usize {
    let (_, file, cx) = pane(cx);
    let answers = || both(text, &lines("a", |_| false));
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    tell(&reader, answers(), cx);
    cx.update(|window, cx| window.focus(&file.focus_handle(cx), cx));
    cx.simulate_keystrokes("enter x");
    show_b(&file, cx);

    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    point_at(100, counted_in, &file, cx);
    let view = surface(&file, cx);
    let [typed, _] = view.read_with(cx, |view, _| view.texts());
    assert!(whole(&typed).contains("xa "), "it was left unsaved");
    assert_eq!(mode(&file, cx), Mode::Whole, "nobody knows a change yet");
    tell(&reader, answers(), cx);
    assert_eq!(surface(&file, cx), view);
    assert_eq!(mode(&file, cx), Mode::Changed);
    position(&file, cx)
}

#[gpui::test]
fn the_fold_that_hides_a_line_opens_for_it(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let (text, base) = (lines("a", |line| line == 0), lines("a", |_| false));
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&text, &base), cx);
    file.update(cx, |file, cx| file.go_to_line(99, cx));
    cx.run_until_parked();
    assert!(position(&file, cx) < 99, "nobody has asked to see it");

    // It had more lines before.
    point_at(500, None, &file, cx);
    let last = position(&file, cx);
    assert!(last > 99);
    point_at(1, None, &file, cx);
    assert_eq!(position(&file, cx), 0);
    point_at(100, None, &file, cx);
    assert_eq!((position(&file, cx), mode(&file, cx)), (99, Mode::Changed));
    point_at(200, None, &file, cx);
    assert_eq!(position(&file, cx), last);
}

#[gpui::test]
fn a_file_that_opens_begins_at_the_line_and_opens_its_fold(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let (text, base) = (lines("a", |line| line == 0), lines("a", |_| false));
    for is_slow in [false, true] {
        show_b(&file, cx);
        let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
        point_at(100, None, &file, cx);
        let [read, compared] = both(&text, &base);
        tell(&reader, [read], cx);
        if is_slow {
            wait(150, cx);
            assert_eq!((position(&file, cx), mode(&file, cx)), (99, Mode::Whole));
        }
        tell(&reader, [compared], cx);
        let there = (position(&file, cx), mode(&file, cx));
        assert_eq!(there, (99, Mode::Changed), "slow: {is_slow}");
    }
}

#[gpui::test]
fn who_went_on_is_not_led_back_by_a_later_read(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let text = lines("a", many);
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    point_at(100, None, &file, cx);
    tell(&reader, [Answer::Text(text.clone().into())], cx);
    wait(150, cx);
    tell(&reader, [Answer::Base(None)], cx);
    assert_eq!(position(&file, cx), 99);

    go_to_line(10, &file, cx);
    let reader = refresh(&file, commit("two"), cx);
    tell(&reader, both(&text, &lines("a", |_| false)), cx);
    assert_eq!((position(&file, cx), mode(&file, cx)), (10, Mode::Changed));

    // Nor in another file, if they went there before this one was read.
    file.update(cx, File::clear);
    open(&file, "a", commit("one"), Begin::Line(0), cx);
    point_at(100, None, &file, cx);
    show_b(&file, cx);
}

#[gpui::test]
fn an_old_line_is_found_only_in_the_text_it_was_counted_in(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let (text, base) = (shorter(), lines("a", |_| false));
    // The name that it had there can be another one.
    let renamed = Base::At {
        commit: "one".to_owned(),
        path: "old".to_owned(),
    };
    for (compared_with, counted_in, line) in [
        (&renamed, &renamed, 89),
        (&commit("one"), &commit("two"), 0),
        (&commit("one"), &commit("one"), 89),
    ] {
        show_b(&file, cx);
        let reader = open(&file, "a", compared_with.clone(), Begin::Line(0), cx);
        point_at(100, Some(counted_in), &file, cx);
        tell(&reader, both(&text, &base), cx);
        assert_eq!(position(&file, cx), line, "{counted_in:?}");
    }

    // On screen by now. The second one was taken out, where line 20 is now.
    for (line, counted_in, at) in [(100, "one", 89), (25, "one", 20), (100, "two", 0)] {
        point_at(line, Some(&commit(counted_in)), &file, cx);
        assert_eq!(position(&file, cx), at, "{line} of {counted_in}");
    }
}

#[gpui::test]
fn a_fold_opens_also_in_a_file_with_something_unsaved(cx: &mut TestAppContext) {
    let text = lines("a", |line| line == 0);
    assert_eq!(point_after_typing(&text, None, cx), 99);
}

#[gpui::test]
fn an_old_line_is_found_also_in_a_file_with_something_unsaved(cx: &mut TestAppContext) {
    let there = point_after_typing(&shorter(), Some(&commit("one")), cx);
    assert_eq!(there, 89);
}
