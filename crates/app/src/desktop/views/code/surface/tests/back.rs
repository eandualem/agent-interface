//! "Undo change", by a pointer that goes over the changes.

use agent_interface_code_text::undo::{Kind, Typed};

use super::*;

fn button(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    surface.read_with(cx, |surface, _| surface.last.back.map(|place| place.bounds))
}

fn move_to(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.run_until_parked();
}

/// Go to a line of a change. Gives the middle of the button that comes with that.
fn point_to(change: usize, surface: &Entity<Surface>, cx: &mut VisualTestContext) -> Point<Pixels> {
    let [line, _] = surface.read_with(cx, |surface, _| surface.places_of(change));
    move_to(line.expect("it is in sight"), cx);
    button(surface, cx).expect("a button").center()
}

fn click(at: Point<Pixels>, cx: &mut VisualTestContext) {
    move_to(at, cx);
    press(at, 1, cx);
    release(at, cx);
}

fn put_back(change: usize, surface: &Entity<Surface>, cx: &mut VisualTestContext) {
    let button = point_to(change, surface, cx);
    click(button, cx);
}

fn whole(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> String {
    surface.read_with(cx, |surface, _| surface.open.text().chunks().collect())
}

fn changes(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> usize {
    surface.read_with(cx, |surface, _| surface.open.rows().changes().len())
}

/// The line that the change begins at which was gone to last.
fn stepped_to(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> Option<usize> {
    surface.read_with(cx, |surface, _| {
        let change = surface.stepped_to()?;
        Some(surface.open.rows().changes()[change].current.start)
    })
}

/// How far the text is scrolled down.
fn above(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> f64 {
    surface.read_with(cx, |surface, _| {
        surface.open.place().scrolled(&surface.walk()).0
    })
}

#[gpui::test]
fn a_click_puts_one_change_back_and_undo_brings_it_again(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    let before = whole(&surface, cx);
    assert_eq!(button(&surface, cx), None);
    put_back(0, &surface, cx);
    let after = before.replace("let other_20 = 20;\n", "let value_20 = 20; // of many\n");
    assert_eq!(whole(&surface, cx), after);
    assert_eq!(changes(&surface, cx), 8);
    let cursor = |cx: &mut VisualTestContext| {
        surface.read_with(cx, |surface, _| {
            let start = surface.open.text().start_of(20);
            assert!(!surface.has_caret(), "who reads on does not type");
            surface.open.selection() == Selection::at(start)
        })
    };
    assert!(cursor(cx));
    surface.read_with(cx, |surface, _| {
        assert!(surface.saving.is_unsaved());
        assert!(!surface.open.wants_comparison());
    });

    cx.simulate_keystrokes("secondary-z");
    assert_eq!(whole(&surface, cx), before);
    assert!(cursor(cx));
    let place = above(&surface, cx);
    cx.simulate_keystrokes("space");
    assert!(above(&surface, cx) > place);
    assert_eq!(whole(&surface, cx), before);
}

/// It is held, and then released where another text or another base has come.
#[gpui::test]
fn a_button_is_only_for_the_texts_it_was_drawn_for(cx: &mut TestAppContext) {
    for is_base in [false, true] {
        let (surface, cx) = shown(file(300, Mode::Changed), cx);
        let button = point_to(0, &surface, cx);
        press(button, 1, cx);
        surface.update(cx, |surface, cx| {
            let text = if is_base {
                surface.open.base()
            } else {
                surface.open.text()
            };
            let text = text.chunks().collect::<String>() + "more\n";
            if is_base {
                surface.rebase(Text::new(&text), None, None, cx);
            } else {
                read(&text, surface, cx);
            }
        });
        cx.run_until_parked();
        let before = whole(&surface, cx);
        release(button, cx);
        assert_eq!(whole(&surface, cx), before, "another base: {is_base}");
        // The one that is there now is for these.
        put_back(0, &surface, cx);
        assert_ne!(whole(&surface, cx), before, "another base: {is_base}");
    }
}

/// The text and the base are still the ones it was drawn for, but it is known by then
/// that the base is another one.
#[gpui::test]
fn nothing_is_put_back_while_another_base_is_compared(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    let button = point_to(0, &surface, cx);
    press(button, 1, cx);
    let before = whole(&surface, cx);
    surface.update(cx, |surface, cx| {
        let base = surface.open.base().chunks().collect::<String>() + "more\n";
        surface.rebase(Text::new(&base), None, None, cx);
        assert!(surface.jobs.is_rebasing());
    });
    release(button, cx);
    assert_eq!(whole(&surface, cx), before);
}

/// It is still drawn then, and below it is a line to type in.
#[gpui::test]
fn a_button_that_can_do_nothing_is_no_place_in_the_text(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    let row = surface.read_with(cx, |surface, _| surface.open.rows().row_of(19));
    let (from, to) = (spot(&surface, row, 4, cx), spot(&surface, row, 9, cx));
    press(from, 1, cx);
    drag(to, cx);
    release(to, cx);
    assert_eq!(selected(&surface, cx), ["", "value"]);
    // Lines were only put in there.
    let button = point_to(1, &surface, cx);
    let before = whole(&surface, cx);
    surface.update(cx, |surface, cx| {
        let base = surface.open.base().chunks().collect::<String>() + "more\n";
        surface.rebase(Text::new(&base), None, None, cx);
        assert!(surface.jobs.is_rebasing());
    });
    press(button, 1, cx);
    release(button, cx);
    assert!(!surface.read_with(cx, |surface, _| surface.has_caret()));
    assert_eq!(selected(&surface, cx), ["", "value"]);
    assert_eq!(whole(&surface, cx), before);
}

/// The first line is changed, so it stands at the same height in the whole file.
#[gpui::test]
fn the_button_goes_as_the_file_is_shown_the_other_way(cx: &mut TestAppContext) {
    let line = |n: usize| format!("let value_{n} = {n};\n");
    let base: String = (0..40).map(line).collect();
    let text = base.replace(&line(0), "other();\n");
    let open = compared(Text::new(&base), Text::new(&text), Mode::Changed);
    let (surface, cx) = shown(open, cx);
    let at = point_to(0, &surface, cx);
    move_to(at, cx);
    assert!(button(&surface, cx).is_some());
    switch(&surface, cx);
    assert_eq!(button(&surface, cx), None);
    press(at, 1, cx);
    release(at, cx);
    assert_eq!(whole(&surface, cx), text);
}

/// The next change can have come under the pointer by then.
#[gpui::test]
fn the_second_click_of_two_puts_nothing_back(cx: &mut TestAppContext) {
    let line = |n: usize| format!("let value_{n} = {n};\n");
    let base: String = (0..40).map(line).collect();
    let one = base.replace(&line(14), "other();\n");
    let two = one.replace(&line(10), "other();\n");
    let open = compared(Text::new(&base), Text::new(&two), Mode::Changed);
    let (surface, cx) = shown(open, cx);
    put_back(0, &surface, cx);
    assert_eq!(whole(&surface, cx), one);
    let button = point_to(0, &surface, cx);
    press(button, 2, cx);
    release(button, cx);
    assert_eq!(whole(&surface, cx), one);
    // It is the one of the other change, and a click of its own does it.
    click(button, cx);
    assert_eq!(whole(&surface, cx), base);
}

#[gpui::test]
fn the_button_goes_along_with_the_pointer(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    let (removed, added, same) = surface.read_with(cx, |surface, _| {
        let rows = surface.open.rows();
        (
            rows.row_of_removed(20).unwrap(),
            rows.row_of(20),
            rows.row_of(19),
        )
    });
    let [removed, added, same] = [removed, added, same].map(|row| spot(&surface, row, 4, cx));
    move_to(removed, cx);
    let first = button(&surface, cx).unwrap();
    assert!(first.top() <= removed.y && removed.y < first.bottom());
    // Left of it, on the other line of the change.
    move_to(added, cx);
    assert_eq!(button(&surface, cx), Some(first));
    let next = point_to(1, &surface, cx);
    assert!(next.y > first.bottom());
    move_to(same, cx);
    assert_eq!(button(&surface, cx), None);
    move_to(added, cx);
    move_to(point(px(-5.0), added.y), cx);
    assert_eq!(button(&surface, cx), None, "it has left the code");

    // Not while something is being selected, but beside what is.
    press(same, 1, cx);
    drag(added, cx);
    assert_eq!(button(&surface, cx), None);
    release(added, cx);
    move_to(added, cx);
    assert_eq!(button(&surface, cx), Some(first));
    assert_ne!(selected(&surface, cx), ["", ""]);
    click(first.center(), cx);
    assert_eq!(changes(&surface, cx), 8);

    switch(&surface, cx);
    move_to(first.center(), cx);
    move_to(added, cx);
    assert_eq!(button(&surface, cx), None, "the whole file");
}

#[gpui::test]
fn the_button_of_a_change_longer_than_the_view_is_at_its_edge(cx: &mut TestAppContext) {
    let line = |n: usize| format!("let value_{n} = {n};\n");
    let base: String = (0..40).map(line).collect();
    let text = base.replace(&line(10), &(line(10) + &"call();\n".repeat(60)));
    let open = compared(Text::new(&base), Text::new(&text), Mode::Changed);
    let (surface, cx) = shown(open, cx);
    wheel(0.0, 410.0, cx);
    move_to(point(px(100.0), px(200.0)), cx);
    let bounds = button(&surface, cx).unwrap();
    assert_eq!((bounds.top(), bounds.size.height), (px(0.0), px(20.0)));
    click(bounds.center(), cx);
    assert_eq!(whole(&surface, cx), base);
}

/// On the way to its button the pointer is over the line beside it.
#[gpui::test]
fn a_change_with_two_pixels_in_sight_can_be_put_back(cx: &mut TestAppContext) {
    for is_at_top in [true, false] {
        let (surface, cx) = shown(file(300, Mode::Changed), cx);
        // The line that was put in behind line 150.
        let view = surface.update(cx, |surface, cx| {
            let heights = surface.heights();
            let row = surface.open.rows().row_of_change(4).unwrap();
            let below = if is_at_top { -18.0 } else { heights.view - 2.0 };
            surface.open.scroll_to(heights, row, 0, below);
            cx.notify();
            heights.view as f32
        });
        cx.run_until_parked();
        let edge = if is_at_top { 1.0 } else { view - 1.0 };
        move_to(point(px(100.0), px(edge)), cx);
        let bounds = button(&surface, cx).expect("a button");
        let top = if is_at_top { 0.0 } else { view - 20.0 };
        assert_eq!((bounds.top(), bounds.size.height), (px(top), px(20.0)));
        click(bounds.center(), cx);
        let put_in = whole(&surface, cx).matches("call();\n").count();
        assert_eq!((put_in, changes(&surface, cx)), (2, 8), "{is_at_top}");
    }
}

#[gpui::test]
fn the_line_that_was_put_back_stands_where_its_change_stood(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    for _ in 0..3 {
        key("f7", &surface, cx);
    }
    let line = stepped_to(&surface, cx).unwrap();
    let [at, _] = surface.read_with(cx, |surface, _| surface.places_of(3));
    put_back(3, &surface, cx);
    let height = height_of(line, &surface, cx);
    let middle = f64::from(f32::from(at.unwrap().y));
    assert!((height + 10.0 - middle).abs() < 0.01, "{height}, {middle}");
}

/// The lines put in there are gone, and nothing stands in their place.
#[gpui::test]
fn at_the_end_of_the_file_what_is_above_a_change_stays(cx: &mut TestAppContext) {
    let made = file(300, Mode::Changed);
    let text: String = made.text().chunks().collect();
    let long = Text::new(&(text.clone() + &"new();\n".repeat(5)));
    let open = compared(made.base().clone(), long, Mode::Changed);
    let last = Text::new(&text).lines() - 1;
    let (surface, cx) = shown(open, cx);
    wheel(0.0, 1e6, cx);
    wheel(0.0, -120.0, cx);
    let before = height_of(last, &surface, cx);
    assert!(before > 0.0);
    put_back(9, &surface, cx);
    assert_eq!(whole(&surface, cx), text);
    let after = height_of(last, &surface, cx);
    assert!((after - before).abs() < 0.01, "{after} after {before}");
}

/// Three lines were put in with one line between each two, and others far from these.
#[gpui::test]
fn a_step_after_it_passes_over_no_change(cx: &mut TestAppContext) {
    let line = |n: usize| format!("let value_{n} = {n};\n");
    let base: String = (0..300).map(line).collect();
    let text: String = (0..300)
        .map(|n| match n {
            100..103 => line(n) + "call();\n",
            _ if n % 30 == 0 => format!("let other_{n} = {n};\n"),
            _ => line(n),
        })
        .collect();
    let open = || compared(Text::new(&base), Text::new(&text), Mode::Changed);
    // Changes are at 0, 30, 60, 90, 101, 103, 105 and so on.
    let step_to = |line: usize, surface: &Entity<Surface>, cx: &mut VisualTestContext| {
        for _ in 0..10 {
            if stepped_to(surface, cx) == Some(line) {
                return;
            }
            key("f7", surface, cx);
        }
        panic!("no change at {line}");
    };

    let (surface, cx) = shown(open(), cx);
    step_to(101, &surface, cx);
    put_back(4, &surface, cx);
    key("f7", &surface, cx);
    assert_eq!(stepped_to(&surface, cx), Some(102), "right below");
    put_back(4, &surface, cx);
    key("shift-f7", &surface, cx);
    assert_eq!(stepped_to(&surface, cx), Some(90), "the one above");

    // One above the change that was gone to.
    let (surface, cx) = shown(open(), cx);
    step_to(103, &surface, cx);
    put_back(4, &surface, cx);
    key("f7", &surface, cx);
    assert_eq!(stepped_to(&surface, cx), Some(102), "the same again");

    // An agent takes lines out further up, which moves the cursor along.
    let (surface, cx) = shown(open(), cx);
    step_to(101, &surface, cx);
    put_back(4, &surface, cx);
    surface.update(cx, |surface, cx| {
        let text: String = surface.open.text().chunks().collect();
        let taken: String = (10..20).map(line).collect();
        let text = Text::new(&text.replace(&taken, ""));
        let arrived = Arrived::new(surface.open.base(), surface.open.left(), &text);
        assert!(surface.change(cx, |open, heights| open.arrived(heights, arrived)));
    });
    cx.run_until_parked();
    key("f7", &surface, cx);
    assert_eq!(stepped_to(&surface, cx), Some(92));

    // Whoever puts the cursor elsewhere goes on from where they read.
    let (surface, cx) = shown(open(), cx);
    step_to(101, &surface, cx);
    put_back(4, &surface, cx);
    let row = surface.read_with(cx, |surface, _| surface.open.rows().row_of(99));
    let elsewhere = spot(&surface, row, 4, cx);
    press(elsewhere, 1, cx);
    release(elsewhere, cx);
    surface.read_with(cx, |surface, _| assert_eq!(surface.stepped, None));
}

#[gpui::test]
fn nothing_is_put_back_where_the_lines_there_were_are_not_known(cx: &mut TestAppContext) {
    let all = |surface: &Entity<Surface>, cx: &mut VisualTestContext| {
        (0..changes(surface, cx))
            .map(|change| {
                let [line, _] = surface.read_with(cx, |surface, _| surface.places_of(change));
                move_to(line.unwrap(), cx);
                button(surface, cx).is_some()
            })
            .collect::<Vec<_>>()
    };
    // An empty file is not what was there before a new one.
    let open = compared(Text::new(""), Text::new("a\nb\n"), Mode::Changed);
    let (surface, cx) = shown(open, cx);
    assert_eq!(all(&surface, cx), [false]);
    // The sign stands for a byte that is no text.
    let (base, text) = ("caf\u{fffd}\nb\nc\nd\n", "cafe\nb\nother\nd\n");
    let open = compared(Text::new(base), Text::new(text), Mode::Changed);
    let (surface, cx) = shown(open, cx);
    assert_eq!(all(&surface, cx), [false, true]);
}

#[gpui::test]
fn nothing_is_put_back_while_another_view_has_the_file(cx: &mut TestAppContext) {
    // A thread of its own stores what is typed.
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let target = Target {
        worktree: folder.path().to_owned(),
        path: "a".to_owned(),
    };
    let of_file = target.clone();
    let (surface, cx) =
        cx.add_window_view(|_, cx| Surface::new(file(300, Mode::Changed), cx).of(of_file));
    cx.simulate_resize(size(px(600.0), px(400.0)));
    cx.run_until_parked();
    let other = cx.update(|window, cx| {
        let other = cx.new(|cx| Surface::new(file(300, Mode::Changed), cx).of(target));
        other.update(cx, |other, cx| {
            other.bring_caret(window, cx);
            assert!(other.type_with(cx, |_| Typed {
                edits: vec![(0..0, "x".to_owned())],
                selection: Selection::at(1),
                kind: Kind::Typing,
            }));
        });
        other
    });
    let before = whole(&surface, cx);
    put_back(0, &surface, cx);
    assert_eq!(whole(&surface, cx), before);
    drop(other);
}
