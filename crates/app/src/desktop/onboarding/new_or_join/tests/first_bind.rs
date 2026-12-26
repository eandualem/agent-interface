//! The first profile gets the starting workspace before its agent opens.
use super::{keys::press, *};
use std::{fs, os::unix::fs::PermissionsExt};

#[gpui::test]
fn the_first_agent_opens_in_the_starting_workspace(cx: &mut TestAppContext) {
    start(false, cx);
}

#[gpui::test]
fn the_starting_workspace_can_be_saved_again_after_the_first_binding_failed(
    cx: &mut TestAppContext,
) {
    start(true, cx);
}

fn start(read_only: bool, cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let profile = guide_keys::guide_profile(&machine, true, sandbox::ready(), |_, _| {});
    machine.lists(&[]);
    machine.lists_after("initialize", &[profile]);
    machine.answers(
        "initialize",
        0,
        ("completed", "initialized", "none"),
        &json!({"profile":{"profile_id":WORK}}),
    );
    machine.answers(
        "first_agent",
        0,
        ("completed", "agent_ready", "none"),
        &json!({"agent_name":"orchestrator", "ready":"ready",
            "launch_id":"019a8f3f2c4d7e5f9a0b1c2d3e4f5a6b", "evidence":"starting"}),
    );
    let (library, window, mut cx) = first_run_on(&machine, cx);
    let original = reload_layout(library.path()).workspaces[0].id.clone();
    let allow = |mode| {
        fs::set_permissions(
            library.path().join("layouts.db"),
            fs::Permissions::from_mode(mode),
        )
        .unwrap();
    };
    assert_asked(&mut cx);
    press("enter", &mut cx);
    assert!(shows("profile-flow-continue", &mut cx));
    // Only the workspace save fails. Setup can keep its own journal.
    if read_only {
        allow(0o400);
    }
    press("enter", &mut cx);
    wait_for_save(window, &mut cx);
    settle(&mut cx);
    let mut retried = false;
    if read_only {
        allow(0o600);
        assert!(
            reload_layout(library.path()).workspaces[0]
                .profile_id
                .is_none()
        );
        // If binding stopped the guide, Try again saves that workspace first.
        if !shows("setup-choice-submit", &mut cx) {
            retried = true;
            press("enter", &mut cx);
            wait_for_save(window, &mut cx);
            settle(&mut cx);
        }
    }
    assert!(shows("setup-choice-submit", &mut cx));
    assert_eq!(machine.actions(), ["initialize"]);
    press("enter", &mut cx);
    wait_for_save(window, &mut cx);
    settle(&mut cx);
    assert_eq!(machine.actions(), ["initialize", "first_agent"]);
    if read_only && !retried {
        assert!(shows("open-again", &mut cx));
        press("enter", &mut cx);
        wait_for_save(window, &mut cx);
        settle(&mut cx);
        assert!(
            !shows("open-again", &mut cx),
            "Try again did not open the pane"
        );
    }
    first_run_ends(window, &mut cx);
    let saved = reload_layout(library.path());
    let [only] = saved.workspaces.as_slice() else {
        panic!("another workspace was made")
    };
    assert_eq!(only.id, original);
    assert_eq!(only.profile_id.as_deref(), Some(WORK));
    assert_eq!(only.name, "team");
    assert_eq!(only.tabs.len(), 1);
    assert_eq!(
        saved.pane().unwrap().attachment.as_ref().unwrap().session,
        "orchestrator"
    );
    assert_eq!(machine.actions(), ["initialize", "first_agent"]);
    close_browser(window, &mut cx);
}
