//! First run can send the same request once Core is back.

use super::*;
use crate::desktop::tests::{UPDATING, upgrading};

pub(super) fn updating(machine: &Machine, action: &str) {
    let reply = upgrading(action, "__ID__");
    machine.write(&format!("{action}.answer"), &reply.to_string());
    machine.write(&format!("{action}.exit"), "3");
}

#[gpui::test]
fn starting_the_service_during_a_core_upgrade(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    updating(&machine, "start_service");
    let (view, _bound, cx) = alone(&machine, None, cx);
    click("first-new", cx);
    assert_eq!(machine.actions(), ["start_service"]);
    assert!(!shows("profile-flow-continue", cx));
    let (_, line, _) = view.update(cx, |view, cx| view.needs(cx).unwrap());
    // It stands under the title, so nobody has to open the details for it.
    assert!(shows("first-reason-copy", cx), "nothing copies it");
    click("first-reason-copy", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(UPDATING));

    machine.starts(&[]);
    try_again(&view, &machine, cx);
    assert!(shows("profile-flow-continue", cx));
    assert_eq!(machine.actions(), ["start_service"; 2]);
    let sent = machine.sent();
    assert_eq!(sent[0], sent[1]);
    assert_eq!(line.as_ref(), UPDATING);
}

#[gpui::test]
fn why_the_first_profile_was_not_made_is_copied(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[]);
    updating(&machine, "initialize");
    let (_library, window, mut cx) = first_run_on(&machine, cx);
    click("first-new", &mut cx);
    assert!(!shows("profile-reason-copy", &mut cx), "nothing failed yet");
    click("profile-flow-continue", &mut cx);
    assert!(
        shows("profile-reason-copy", &mut cx),
        "nothing copies the reason"
    );
    click("profile-reason-copy", &mut cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(UPDATING));
    assert_eq!(machine.actions(), ["initialize"], "a copy sends nothing");
    close_browser(window, &mut cx);
}

#[gpui::test]
fn making_the_first_profile_during_a_core_upgrade(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[]);
    updating(&machine, "initialize");
    let (_library, window, mut cx) = first_run_on(&machine, cx);
    click("first-new", &mut cx);
    click("profile-flow-continue", &mut cx);
    assert_eq!(machine.actions(), ["initialize"]);
    let message = window
        .read_with(&cx, |browser, cx| {
            let (view, _) = browser.onboarding.as_ref().unwrap();
            let (flow, _) = view.read(cx).flow.as_ref().unwrap();
            flow.read(cx).name_message().unwrap().to_owned()
        })
        .unwrap();

    let profile = guide_keys::guide_profile(&machine, true, sandbox::ready(), |_, _| {});
    machine.lists_after("initialize", &[profile]);
    machine.answers(
        "initialize",
        0,
        ("completed", "initialized", "none"),
        &json!({"profile":{"profile_id":WORK}}),
    );
    click("profile-flow-continue", &mut cx);
    wait_for_save(window, &mut cx);
    settle(&mut cx);
    assert!(shows("setup-choice-submit", &mut cx));
    assert_eq!(machine.actions(), ["initialize"; 2]);
    let sent = machine.sent();
    assert_eq!(sent[0], sent[1]);
    close_browser(window, &mut cx);
    assert_eq!(message, UPDATING);
}
