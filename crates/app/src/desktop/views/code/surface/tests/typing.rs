//! A person at the caret, with the keys and an input method.

use agent_interface_code_text::undo::Unmade;
use gpui::EntityInputHandler;

use super::*;

/// A file that has not changed, in a window that has the keyboard, with the caret
/// at its start.
fn typing<'a>(
    text: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<Surface>, &'a mut VisualTestContext) {
    let text = Text::new(text);
    let (surface, cx) = shown(compared(text.clone(), text, Mode::Whole), cx);
    begin(&surface, cx);
    (surface, cx)
}

fn begin(surface: &Entity<Surface>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.focus(&surface.focus_handle(cx), cx));
    cx.simulate_keystrokes("enter");
    assert!(has_caret(surface, cx));
}

fn has_caret(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> bool {
    surface.read_with(cx, |surface, _| surface.has_caret())
}

/// The text with the caret in it. Nothing is selected.
fn now(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> String {
    surface.read_with(cx, |surface, _| {
        let Selection { anchor, head } = surface.open.selection();
        assert_eq!(anchor, head);
        let mut text: String = surface.open.text().chunks().collect();
        text.insert(head, '|');
        text
    })
}

/// Where the last frame drew the caret, from where the text starts.
fn caret(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> (f64, f64) {
    surface.read_with(cx, |surface, _| {
        let at = surface.last.typed_at.unwrap().origin - surface.last.text.origin;
        (width(at.x), width(at.y))
    })
}

/// The pixels above the view.
fn above(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> f64 {
    surface.read_with(cx, |surface, _| {
        surface.open.place().scrolled(&surface.walk()).0
    })
}

/// The base is there, but the text is not compared with it yet.
#[gpui::test]
fn who_begins_to_type_stays_there_when_the_first_base_comes(cx: &mut TestAppContext) {
    let text: String = (0..300).map(|n| format!("line {n}\n")).collect();
    let base = text.replace("line 200\n", "other\n");
    let text = Text::new(&text);
    let (surface, cx) = shown(compared(text.clone(), text, Mode::Whole), cx);
    surface.update_in(cx, |surface, window, cx| {
        let base = Text::new(&base);
        surface.rebase(base, Some(Mode::Changed), Some(GoTo::First), cx);
        assert!(surface.bring_caret_by_key(window, cx));
    });
    cx.run_until_parked();
    surface.read_with(cx, |surface, _| {
        assert_eq!(surface.base(), base);
        assert_eq!((surface.mode(), surface.first_line()), (Mode::Whole, 0));
    });
}

#[gpui::test]
fn words_are_typed_and_taken_back_one_by_one(cx: &mut TestAppContext) {
    let (surface, cx) = typing("\nuse one;\n", cx);
    cx.simulate_keystrokes("a b space c");
    assert_eq!(now(&surface, cx), "ab c|\nuse one;\n");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(now(&surface, cx), "ab|\nuse one;\n");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(now(&surface, cx), "|\nuse one;\n");
    cx.simulate_keystrokes("secondary-shift-z secondary-shift-z");
    assert_eq!(now(&surface, cx), "ab c|\nuse one;\n");
}

/// Neither goes to the next thing in the window, nor comes in twice.
#[gpui::test]
fn enter_and_tab_are_keys_of_the_text(cx: &mut TestAppContext) {
    let (surface, cx) = typing("\n", cx);
    cx.simulate_keystrokes("{ enter x tab y");
    assert_eq!(now(&surface, cx), "{\n    x   y|\n}\n");
    cx.simulate_keystrokes("shift-tab");
    assert_eq!(now(&surface, cx), "{\nx   y|\n}\n");
    assert!(cx.update(|window, cx| surface.focus_handle(cx).is_focused(window)));
}

/// An input method puts these in as they are composed.
fn compose(parts: &[&str], surface: &Entity<Surface>, cx: &mut VisualTestContext) {
    for part in parts {
        surface.update_in(cx, |surface, window, cx| {
            surface.replace_and_mark_text_in_range(None, part, None, window, cx);
        });
        cx.run_until_parked();
    }
}

#[gpui::test]
fn what_is_composed_is_one_step(cx: &mut TestAppContext) {
    let (surface, cx) = typing("\nuse one;\n", cx);
    let start = caret(&surface, cx);
    compose(&["n", "ni", "你"], &surface, cx);
    assert_eq!(now(&surface, cx), "你|\nuse one;\n");
    assert_eq!(caret(&surface, cx), start, "the words to choose from stay");
    surface.update_in(cx, |surface, window, cx| {
        assert_eq!(surface.marked_text_range(window, cx), Some(0..1));
        surface.replace_text_in_range(None, "你好", window, cx);
        assert_eq!(surface.marked_text_range(window, cx), None);
    });
    assert_eq!(now(&surface, cx), "你好|\nuse one;\n");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(now(&surface, cx), "|\nuse one;\n");
    cx.simulate_keystrokes("secondary-z");
    surface.read_with(cx, |surface, _| {
        assert_eq!(surface.saving.unmade, Some((Unmade::NoStep, false)));
    });
}

#[gpui::test]
fn what_is_composed_and_given_up_goes_away(cx: &mut TestAppContext) {
    let (surface, cx) = typing("\nuse one;\n", cx);
    cx.simulate_keystrokes("a");
    compose(&["n", "ni"], &surface, cx);
    // The input method has the keys.
    cx.simulate_keystrokes("backspace escape");
    assert_eq!(now(&surface, cx), "ani|\nuse one;\n");
    compose(&[""], &surface, cx);
    assert_eq!(now(&surface, cx), "a|\nuse one;\n");
    // It can say so once more, and then nothing is to go.
    cx.simulate_keystrokes("secondary-a");
    compose(&[""], &surface, cx);
    let all = "a\nuse one;\n".to_owned();
    assert_eq!(selected(&surface, cx), [String::new(), all]);

    cx.simulate_keystrokes("home");
    compose(&["n", ""], &surface, cx);
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(now(&surface, cx), "|\nuse one;\n", "what was typed before");
}

/// Else the text would leave every key to the input method.
#[gpui::test]
fn nothing_is_composed_after_nothing_was_put_in(cx: &mut TestAppContext) {
    let (surface, cx) = typing("\nuse one;\n", cx);
    for nothing in ["", "\u{8}"] {
        compose(&["n"], &surface, cx);
        surface.update_in(cx, |surface, window, cx| {
            surface.replace_text_in_range(Some(1..1), nothing, window, cx);
            assert_eq!(surface.marked_text_range(window, cx), None);
        });
        assert_eq!(now(&surface, cx), "n|\nuse one;\n");
        cx.simulate_keystrokes("backspace");
        assert_eq!(now(&surface, cx), "|\nuse one;\n");
    }
}

#[gpui::test]
fn the_caret_stands_where_no_line_is(cx: &mut TestAppContext) {
    let (surface, cx) = typing("one\n", cx);
    let (_, first) = caret(&surface, cx);
    cx.simulate_keystrokes("down");
    assert_eq!(now(&surface, cx), "one\n|");
    let row = surface.read_with(cx, |surface, _| surface.heights().row);
    assert_eq!(caret(&surface, cx), (0.0, first + row));

    cx.simulate_keystrokes("secondary-a backspace");
    assert_eq!(now(&surface, cx), "|");
    assert_eq!(caret(&surface, cx), (0.0, first));
    assert!(!surface.read_with(cx, |surface, _| surface.is_blank()));
    cx.simulate_keystrokes("x");
    assert_eq!(now(&surface, cx), "x|");
}

#[gpui::test]
fn an_arrow_at_the_edge_goes_on_by_one_row(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    begin(&surface, cx);
    // One row less than there are in the view.
    cx.simulate_keystrokes("pagedown");
    let (before, (_, lowest)) = (above(&surface, cx), caret(&surface, cx));
    let row = surface.read_with(cx, |surface, _| surface.heights().row);
    for count in 1..4_u32 {
        cx.simulate_keystrokes("down");
        assert_eq!(above(&surface, cx), before + f64::from(count) * row);
        assert_eq!(caret(&surface, cx).1, lowest);
    }
    cx.simulate_keystrokes("up");
    assert_eq!(caret(&surface, cx).1, lowest - row, "that one is in sight");
}

#[gpui::test]
fn the_caret_far_to_the_right_is_in_sight(cx: &mut TestAppContext) {
    let (surface, cx) = typing(&("x".repeat(500) + "\nuse one;\n"), cx);
    let room = |cx: &mut VisualTestContext| {
        let (x, _) = caret(&surface, cx);
        surface.read_with(cx, |surface, _| {
            let advance = width(surface.lines.as_ref().unwrap().advance);
            (
                x / advance,
                (width(surface.last.text.size.width) - x) / advance,
            )
        })
    };
    cx.simulate_keystrokes("end");
    // Also where the line is longer than it was in the last frame.
    for _ in 0..3 {
        let (left, right) = room(cx);
        assert!(left > 3.0 && right > 3.0, "{left} and {right} columns");
        cx.simulate_keystrokes("y y y y y y y y");
    }
    cx.simulate_keystrokes("home");
    assert_eq!((caret(&surface, cx).0, drawn_at(&surface, cx)), (0.0, 0.0));
}

#[gpui::test]
fn who_reads_and_selects_gets_no_caret(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    let (removed, line) = surface.read_with(cx, |surface, _| {
        let rows = surface.open.rows();
        (rows.row_of_removed(20).unwrap(), rows.row_of(19))
    });
    let number = point(px(5.0), spot(&surface, line, 0, cx).y);
    for at in [number, spot(&surface, removed, 4, cx)] {
        press(at, 1, cx);
        release(at, cx);
        assert!(!has_caret(&surface, cx));
    }
    let (from, to) = (spot(&surface, line, 4, cx), spot(&surface, line, 9, cx));
    press(from, 1, cx);
    drag(to, cx);
    release(to, cx);
    assert_eq!(selected(&surface, cx), ["", "value"]);
    let version = |cx: &mut VisualTestContext| {
        surface.read_with(cx, |surface, _| surface.open.text().version())
    };
    let before = (version(cx), above(&surface, cx));
    cx.simulate_keystrokes("x space");
    assert!(!has_caret(&surface, cx));
    assert_eq!(version(cx), before.0);
    assert!(above(&surface, cx) > before.1, "Space scrolls");

    cx.simulate_keystrokes("home");
    let fold = spot(&surface, 0, 4, cx);
    press(fold, 1, cx);
    release(fold, cx);
    assert!(!has_caret(&surface, cx));
    let line = spot(&surface, 2, 4, cx);
    press(line, 1, cx);
    release(line, cx);
    assert!(has_caret(&surface, cx), "a click that selects nothing");
}

/// They are not in the text, and nobody has selected the character beside them.
#[gpui::test]
fn no_key_changes_what_is_beside_lines_taken_out_that_are_selected(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    let (removed, line) = surface.read_with(cx, |surface, _| {
        let rows = surface.open.rows();
        (rows.row_of_removed(20).unwrap(), rows.row_of(19))
    });
    let line = spot(&surface, line, 4, cx);
    press(line, 1, cx);
    release(line, cx);
    let to = spot(&surface, removed, 12, cx);
    press(spot(&surface, removed, 4, cx), 1, cx);
    drag(to, cx);
    release(to, cx);
    assert!(has_caret(&surface, cx));
    let text = |cx: &mut VisualTestContext| {
        surface.read_with(cx, |surface, _| surface.open.text().clone())
    };
    let before = text(cx);
    for key in [
        "backspace",
        "delete",
        "secondary-x",
        "secondary-/",
        "alt-down",
        "shift-alt-down",
    ] {
        cx.simulate_keystrokes(key);
        assert_eq!(text(cx).version(), before.version(), "{key}");
        assert_eq!(selected(&surface, cx), ["value_20", ""], "{key}");
    }
    cx.simulate_keystrokes("x");
    assert_eq!(text(cx).end(), before.end() + 1, "a letter goes in");
    assert_eq!(selected(&surface, cx), ["", ""]);
}

#[gpui::test]
fn the_caret_stays_while_something_else_has_the_keyboard(cx: &mut TestAppContext) {
    let (surface, cx) = typing("use one;\n", cx);
    let marked = |cx: &mut VisualTestContext| surface.read_with(cx, |surface, _| surface.marked());
    compose(&["n", "ni"], &surface, cx);
    // Who comes back to the window goes on composing.
    cx.deactivate_window();
    cx.run_until_parked();
    assert_eq!(marked(cx), Some(0..2));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();

    cx.update(|window, cx| {
        let other = cx.focus_handle();
        window.focus(&other, cx);
    });
    cx.run_until_parked();
    assert_eq!(marked(cx), None);
    cx.simulate_keystrokes("x");
    assert_eq!(now(&surface, cx), "ni|use one;\n", "not for the text");
    cx.update(|window, cx| window.focus(&surface.focus_handle(cx), cx));
    cx.simulate_keystrokes("y");
    assert_eq!(now(&surface, cx), "niy|use one;\n");
}
