//! The first profile's name, Git identity and way out by keyboard.
use super::{
    keys::{held, press},
    *,
};

#[gpui::test]
fn add_and_continue_keep_the_git_identity_for_the_first_profile(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[]);
    // Stop after adoption, before a connection could write Git settings.
    machine.lists_after("initialize", &[unserved(WORK, "failed", Some(CANNOT_OPEN))]);
    machine.answers(
        "initialize",
        0,
        ("completed", "initialized", "none"),
        &json!({"profile":{"profile_id":WORK}}),
    );
    let (view, bound, cx) = alone(&machine, None, cx);
    cx.simulate_resize(gpui::size(px(640.), px(420.)));
    settle(cx);
    press("enter", cx);
    let flow = view.read_with(cx, |view, _| view.flow.as_ref().unwrap().0.clone());
    flow.update(cx, |flow, cx| flow.without_git_identity(cx));
    settle(cx);
    assert!(shows("git-add", cx));
    press("tab", cx);
    let add = cx.debug_bounds("git-add").unwrap();
    assert!(add.top() >= px(0.) && add.bottom() <= px(420.), "{add:?}");
    held("enter", cx);
    assert!(shows("git-add", cx) && machine.sent().is_empty());
    press("enter", cx);
    assert!(!shows("git-add", cx) && machine.sent().is_empty());
    cx.simulate_input("Example");
    press("tab", cx);
    cx.simulate_input("git@example.com");
    press("tab", cx); // Continue
    assert!(!shows("profile-root", cx));
    held("enter", cx);
    assert!(machine.sent().is_empty());
    // Space presses Continue only if Tab really landed on the button.
    press("space", cx);
    assert_eq!(machine.actions(), ["initialize"]);
    assert!(bound.borrow().is_empty());
    let saved = Settings::current();
    assert_eq!(saved.setup_profile.as_deref(), Some(WORK));
    assert_eq!(
        saved.setup_identity,
        Some(("Example".into(), "git@example.com".into()))
    );
}

#[gpui::test]
fn a_click_beside_the_name_still_leaves_enter_with_it(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[]);
    upgrade::updating(&machine, "initialize");
    let (_library, window, mut cx) = first_run_on(&machine, cx);
    press("enter", &mut cx);
    cx.simulate_input("Work");
    settle(&mut cx);
    let button = cx.debug_bounds("profile-flow-continue").unwrap();
    cx.simulate_click(gpui::point(px(8.), button.center().y), Modifiers::default());
    settle(&mut cx);
    press("enter", &mut cx);
    assert_eq!(machine.actions(), ["initialize"]);
    assert_eq!(machine.sent()[0]["profile_name"], "Work");
    close_browser(window, &mut cx);
}

#[gpui::test]
fn a_blank_name_waits_and_an_edited_retry_gets_a_new_request(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[]);
    upgrade::updating(&machine, "initialize");
    let (_view, _bound, cx) = alone(&machine, None, cx);
    press("enter", cx);
    cx.simulate_input(" ");
    press("enter", cx);
    assert!(machine.sent().is_empty());
    for name in ["Work", "Example"] {
        press(select_all_chord(), cx);
        cx.simulate_input(name);
        press("enter", cx);
    }
    assert_eq!(machine.actions(), ["initialize"; 2]);
    let sent = machine.sent();
    assert_eq!(sent[0]["profile_name"], "Work");
    assert_eq!(sent[1]["profile_name"], "Example");
    assert_ne!(sent[0]["request_id"], sent[1]["request_id"]);
}

#[gpui::test]
fn skip_by_key_leaves_the_workspace_without_a_terminal(cx: &mut TestAppContext) {
    leave_name(false, |cx| press("enter", cx), cx);
}

#[gpui::test]
fn after_failure_continue_by_key_opens_a_terminal(cx: &mut TestAppContext) {
    leave_name(true, |cx| press("enter", cx), cx);
}
