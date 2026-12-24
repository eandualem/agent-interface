//! The caret in the window of the app, where more than the text wants the keyboard.

use std::fs;

use agent_interface_code::place;
use agent_interface_model::{View, ViewKind};
use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};

use crate::desktop::{
    scenarios::{close_browser, open_bound_browser, route_default_core, wait_for_save},
    tests::FakeCore,
    views::{
        Section,
        code::{Code, file::File, test_support::*},
    },
};

fn text(file: &Entity<File>, visual: &VisualTestContext) -> String {
    file.read_with(visual, |file, cx| {
        let [text, _] = file.surface().unwrap().read(cx).texts();
        text.slice(0..text.end()).into_owned()
    })
}

/// A press anywhere in a pane gives the keyboard to the window, and what was clicked
/// gives it back when the button is released.
#[gpui::test]
fn a_letter_goes_in_where_the_caret_was_after_a_click_beside_the_text(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("caret-repo");
    init_repo(&top, "initial");
    fs::write(top.join("a.rs"), "fn a() {}\n").unwrap();
    let top = top.canonicalize().unwrap();
    let common = place::find(&top).unwrap().common;

    let core = FakeCore::start("code-caret");
    route_default_core(&core);
    let (_library, window, mut visual) = open_bound_browser(&core, true, cx);
    let pane = window.update(&mut visual, |browser, window, cx| {
        let pane = browser.layout.as_ref().unwrap().model().pane();
        let pane = pane.unwrap().id.clone();
        let view = View {
            feed: Some(Section::Code),
            ..View::of(ViewKind::Reports)
        };
        assert!(browser.open_view(&pane, view, window, cx));
        pane
    });
    let pane = pane.unwrap();
    wait_for_save(window, &mut visual);
    visual.refresh().unwrap();
    let view = window.read_with(&visual, |browser, _| browser.views[&pane].0.clone());
    let (code, repos, id) = view.unwrap().read_with(&visual, |view, _| {
        let (code, repos) = (view.code.clone(), view.code_repos.clone());
        (code.unwrap(), repos.unwrap(), view.code_pane_id)
    });
    repos.update(&mut visual, |repos, cx| {
        repos.pane_shown(id, vec![top.clone()], Some(Vec::new()), cx);
    });
    wait_for(&mut visual, &repos, |repos| {
        repos.has_openable_worktree(&common)
    });
    code.update(&mut visual, |code, cx| code.open_worktree(common, top, cx));
    let file = code.read_with(&visual, |code, _| code.file.clone());
    let settle = |visual: &mut VisualTestContext| {
        wait_for(visual, &code, |code: &Code| {
            code.open.as_ref().is_some_and(|open| open.is_idle())
        });
        wait_for(visual, &file, |file| {
            file.is_idle() && file.text().is_some()
        });
        visual.refresh().unwrap();
    };
    settle(&mut visual);

    // The row of the open file, which asks for nothing new.
    let row = code.read_with(&visual, |code, _| {
        let selection = code.text_selection.borrow();
        let part = selection.texts().iter().position(|text| text == "a.rs");
        selection.painted_at(part.unwrap()).unwrap().center()
    });
    visual.simulate_click(row, Modifiers::none());
    settle(&mut visual);
    visual.simulate_keystrokes("enter x");
    assert_eq!(text(&file, &visual), "xfn a() {}\n");

    visual.simulate_mouse_down(row, MouseButton::Left, Modifiers::none());
    let is_away = window.update(&mut visual, |_, window, cx| {
        !code.read(cx).is_in_file(window, cx)
    });
    assert!(is_away.unwrap(), "the press takes the keyboard");
    visual.simulate_mouse_up(row, MouseButton::Left, Modifiers::none());
    settle(&mut visual);
    visual.simulate_keystrokes("y");
    assert_eq!(text(&file, &visual), "xyfn a() {}\n");

    // The bar belongs to the pane. Nothing comes after the only change.
    for (button, letter, typed) in [
        ("code-next-change", "z", "xyzfn a() {}\n"),
        ("code-files-button", "w", "xyzwfn a() {}\n"),
    ] {
        let at = visual.debug_bounds(button).expect(button).center();
        visual.simulate_click(at, Modifiers::none());
        settle(&mut visual);
        visual.simulate_keystrokes(letter);
        assert_eq!(text(&file, &visual), typed, "{button}");
    }

    close_browser(window, &mut visual);
}
