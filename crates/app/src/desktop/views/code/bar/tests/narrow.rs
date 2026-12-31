//! The files column in a pane under 900 px, over the code.

use super::*;
use crate::desktop::held;

/// A place on the code that the column leaves free in a pane of 600 px.
const BESIDE: gpui::Point<Pixels> = gpui::Point {
    x: px(500.0),
    y: px(200.0),
};

/// A pane with the files `a` and `b` changed, which begins as wide as is said.
fn changed(
    width: f32,
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    Entity<Code>,
    WindowHandle<Pane>,
    VisualTestContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("narrow-repo");
    init_repo(&top, "initial");
    for file in ["a", "b"] {
        fs::write(top.join(file), "new\n".repeat(40)).unwrap();
    }
    let (code, window, mut visual) = pane(&top, cx);
    resize(width, &code, &mut visual);
    (dir, code, window, visual)
}

fn resize(width: f32, code: &Entity<Code>, visual: &mut VisualTestContext) {
    visual.simulate_resize(size(px(width), px(320.0)));
    // What the pane does once it knows its new width comes with the next frame.
    visual.update(|window, cx| window.simulate_next_frame(cx));
    settle(code, visual);
}

/// Where the column is, if it is drawn, and where the code.
fn drawn(visual: &mut VisualTestContext) -> (Option<Bounds<Pixels>>, Bounds<Pixels>) {
    let column = visual.debug_bounds("code-files-column");
    (column, visual.debug_bounds("code-file-area").unwrap())
}

fn is_there(visual: &mut VisualTestContext) -> bool {
    drawn(visual).0.is_some()
}

fn press(at: gpui::Point<Pixels>, code: &Entity<Code>, visual: &mut VisualTestContext) {
    visual.simulate_click(at, Modifiers::none());
    settle(code, visual);
}

fn escape(is_held: bool, code: &Entity<Code>, visual: &mut VisualTestContext) {
    visual.simulate_event(gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("escape").unwrap(),
        is_held,
        prefer_character_input: false,
    });
    settle(code, visual);
}

/// The open file, and whether it has the keyboard.
fn open(code: &Entity<Code>, visual: &mut VisualTestContext) -> (String, bool) {
    visual.update(|window, cx| {
        let code = code.read(cx);
        let file = code.open.as_ref().unwrap().file.clone();
        (file.unwrap(), code.is_in_file(window, cx))
    })
}

#[gpui::test]
fn a_narrow_pane_begins_without_the_column_and_lays_it_over_the_code(cx: &mut TestAppContext) {
    let (_dir, code, window, mut visual) = changed(1000.0, cx);
    let (column, area) = drawn(&mut visual);
    assert_eq!(column.unwrap().right(), area.left(), "beside in a wide one");

    for (width, wide) in [(899.0, 256.0), (420.0, 256.0), (188.0, 148.0)] {
        resize(width, &code, &mut visual);
        let (column, before) = drawn(&mut visual);
        assert_eq!(column, None, "{width}");
        assert_eq!((before.left(), before.size.width), (px(0.0), px(width)));

        click("code-files-button", &code, &mut visual);
        let (column, area) = drawn(&mut visual);
        let column = column.expect("the column");
        assert_eq!(area, before, "the code stays as it is under it, {width}");
        assert_eq!((column.left(), column.size.width), (px(0.0), px(wide)));
        assert_eq!((column.top(), column.bottom()), (area.top(), area.bottom()));
        click("code-files-all", &code, &mut visual);
        assert!(is_there(&mut visual), "nothing was chosen yet, {width}");
        click("code-files-changed", &code, &mut visual);
        click("code-files-button", &code, &mut visual);
    }
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn the_column_over_the_code_goes_with_a_file_escape_a_press_or_its_button(cx: &mut TestAppContext) {
    let (_dir, code, window, mut visual) = changed(600.0, cx);
    assert_eq!(open(&code, &mut visual).0, "a");

    // The second row.
    click("code-files-button", &code, &mut visual);
    let below = visual.debug_bounds("code-files-all").unwrap().bottom();
    let row = gpui::point(px(60.0), below + px(44.0));
    press(row, &code, &mut visual);
    assert!(!is_there(&mut visual));
    assert_eq!(open(&code, &mut visual), ("b".to_owned(), true));

    click("code-files-button", &code, &mut visual);
    visual.simulate_keystrokes("escape");
    settle(&code, &mut visual);
    assert!(!is_there(&mut visual));
    assert_eq!(open(&code, &mut visual), ("b".to_owned(), true));

    // The window has the keys, and the pane hands Escape on.
    click("code-files-button", &code, &mut visual);
    assert!(code.update(&mut visual, |code, cx| code.escape(cx)));
    settle(&code, &mut visual);
    assert!(!is_there(&mut visual));

    click("code-files-button", &code, &mut visual);
    press(BESIDE, &code, &mut visual);
    assert!(!is_there(&mut visual));
    assert_eq!(open(&code, &mut visual), ("b".to_owned(), true));

    for wanted in [true, false] {
        click("code-files-button", &code, &mut visual);
        assert_eq!(is_there(&mut visual), wanted);
    }
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn the_code_under_the_column_hears_neither_wheel_nor_press(cx: &mut TestAppContext) {
    let (_dir, code, window, mut visual) = changed(600.0, cx);
    let wheel = |at: gpui::Point<Pixels>, visual: &mut VisualTestContext| {
        visual.simulate_event(gpui::ScrollWheelEvent {
            position: at,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-100.0))),
            ..Default::default()
        });
        settle(&code, visual);
        code.read_with(visual, |code, cx| code.file.read(cx).position(cx))
    };
    click("code-files-button", &code, &mut visual);
    for at in [gpui::point(px(60.0), px(200.0)), BESIDE] {
        assert_eq!(wheel(at, &mut visual), 0, "{at:?}");
    }
    // Down two lines, as if to select them, and what is copied then.
    let drag = |visual: &mut VisualTestContext| {
        let (button, none) = (gpui::MouseButton::Left, Modifiers::none());
        let below = BESIDE + gpui::point(px(0.0), px(40.0));
        visual.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        visual.simulate_mouse_down(BESIDE, button, none);
        visual.simulate_mouse_move(below, button, none);
        visual.simulate_mouse_up(below, button, none);
        settle(&code, visual);
        visual.dispatch_action(crate::desktop::Copy);
        visual.read_from_clipboard().and_then(|item| item.text())
    };
    assert_eq!(drag(&mut visual).as_deref(), Some("before"));
    assert!(!is_there(&mut visual), "the press closed the column");

    // Without the column the code hears both.
    let copied = drag(&mut visual).unwrap();
    assert!(copied.contains("new\n"), "{copied:?}");
    assert!(wheel(BESIDE, &mut visual) > 0);
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn the_choice_for_a_wide_pane_is_not_that_for_a_narrow_one(cx: &mut TestAppContext) {
    let (_dir, code, window, mut visual) = changed(600.0, cx);
    click("code-files-button", &code, &mut visual);
    assert!(is_there(&mut visual));
    resize(1000.0, &code, &mut visual);
    let (column, area) = drawn(&mut visual);
    assert_eq!(column.unwrap().right(), area.left());
    resize(600.0, &code, &mut visual);
    assert!(!is_there(&mut visual), "it was left open over the code");

    // Put away in the wide one, and once open in the narrow one.
    resize(1000.0, &code, &mut visual);
    click("code-files-button", &code, &mut visual);
    resize(600.0, &code, &mut visual);
    click("code-files-button", &code, &mut visual);
    assert!(is_there(&mut visual));
    resize(1000.0, &code, &mut visual);
    assert!(!is_there(&mut visual));

    // Another section and back, then the list and back.
    resize(600.0, &code, &mut visual);
    for leaves_the_section in [true, false] {
        click("code-files-button", &code, &mut visual);
        assert!(is_there(&mut visual));
        code.update(&mut visual, |code, cx| {
            if leaves_the_section {
                code.set_shown(false, cx);
                code.set_shown(true, cx);
            } else {
                let open = code.open.as_ref().unwrap();
                let (common, top) = (open.common.clone(), open.top.clone());
                code.back(cx);
                code.open_worktree(common, top, cx);
            }
        });
        settle(&code, &mut visual);
        assert!(!is_there(&mut visual), "{leaves_the_section}");
    }
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn escape_closes_the_menu_and_then_the_column_but_held_only_one(cx: &mut TestAppContext) {
    let (_dir, code, window, mut visual) = changed(600.0, cx);
    let both = |visual: &mut VisualTestContext| {
        ["code-more-menu", "code-files-column"].map(|part| visual.debug_bounds(part).is_some())
    };
    // A press in the bar leaves the column open.
    click("code-files-button", &code, &mut visual);
    click("code-more", &code, &mut visual);
    assert_eq!(both(&mut visual), [true, true]);
    escape(false, &code, &mut visual);
    assert_eq!(both(&mut visual), [false, true]);
    held::repeat_escape(&mut visual);
    settle(&code, &mut visual);
    assert_eq!(both(&mut visual), [false, true]);
    escape(false, &code, &mut visual);
    assert_eq!(both(&mut visual), [false, false]);
    test_core::close_window(&mut visual, window);
}

/// What lies over the text goes first, and nothing that belongs to it goes along.
#[gpui::test]
fn who_types_goes_on_at_the_caret_once_escape_has_closed_the_menu_or_the_column(
    cx: &mut TestAppContext,
) {
    let (_dir, code, window, mut visual) = changed(600.0, cx);
    let text = |visual: &mut VisualTestContext| {
        code.read_with(visual, |code, cx| {
            let [text, _] = code.file.read(cx).surface().unwrap().read(cx).texts();
            text.slice(0..text.end()).into_owned()
        })
    };
    visual.update(|window, cx| code.update(cx, |code, cx| code.focus_file(window, cx)));
    visual.simulate_keystrokes("enter right a");
    assert!(text(&mut visual).starts_with("naew\nnew\n"));

    for (button, over, letter, begins) in [
        ("code-more", "code-more-menu", "b", "nabew\nnew\n"),
        (
            "code-files-button",
            "code-files-column",
            "c",
            "nabcew\nnew\n",
        ),
    ] {
        click(button, &code, &mut visual);
        assert!(visual.debug_bounds(over).is_some(), "{over}");
        for is_held in [false, true] {
            escape(is_held, &code, &mut visual);
            assert!(visual.debug_bounds(over).is_none(), "{over}");
        }
        visual.simulate_keystrokes(letter);
        assert!(text(&mut visual).starts_with(begins), "{over}");
    }
    escape(false, &code, &mut visual);
    let has_caret = code.read_with(&visual, |code, cx| code.file.read(cx).has_caret(cx));
    assert!(!has_caret, "nothing lay over it any more");
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn a_file_is_chosen_beside_the_code_also_in_a_narrow_pane(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("clean-repo");
    init_repo(&top, "initial");
    let (code, window, mut visual) = pane(&top, cx);
    resize(600.0, &code, &mut visual);
    let (column, area) = drawn(&mut visual);
    assert_eq!(column.unwrap().right(), area.left());
    assert_eq!(visual.debug_bounds("code-files-button"), None);

    let below = visual.debug_bounds("code-files-all").unwrap().bottom();
    press(gpui::point(px(60.0), below + px(20.0)), &code, &mut visual);
    assert_eq!(open(&code, &mut visual), ("README.md".to_owned(), true));
    assert!(!is_there(&mut visual), "it is away as in any narrow pane");
    test_core::close_window(&mut visual, window);
}
