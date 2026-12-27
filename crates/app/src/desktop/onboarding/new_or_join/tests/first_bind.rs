//! The first profile gets the starting workspace before its agent opens.
use super::{
    keys::{held, press, tabs},
    *,
};
use std::{fs, os::unix::fs::PermissionsExt};

#[gpui::test]
fn the_first_agent_opens_in_the_starting_workspace(cx: &mut TestAppContext) {
    start(Save::Writable, cx);
}

#[gpui::test]
fn the_starting_workspace_can_be_saved_again_after_the_first_binding_failed(
    cx: &mut TestAppContext,
) {
    start(Save::Retry, cx);
}

#[gpui::test]
fn skipping_a_failed_binding_leaves_the_save_with_the_window(cx: &mut TestAppContext) {
    start(Save::Skip, cx);
}

enum Save {
    Writable,
    Retry,
    Skip,
}

fn ready_profile(machine: &Machine) -> Value {
    machine.answers(
        "first_agent",
        0,
        ("completed", "agent_ready", "none"),
        &json!({"agent_name":"orchestrator", "ready":"ready",
            "launch_id":"019a8f3f2c4d7e5f9a0b1c2d3e4f5a6b", "evidence":"starting"}),
    );
    guide_keys::guide_profile(machine, true, sandbox::ready(), |_, _| {})
}

fn start(save: Save, cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let profile = ready_profile(&machine);
    machine.lists(&[]);
    machine.lists_after("initialize", &[profile]);
    machine.answers(
        "initialize",
        0,
        ("completed", "initialized", "none"),
        &json!({"profile":{"profile_id":WORK}}),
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
    if matches!(save, Save::Writable) {
        // Continue has the keys when the busy button replaces it.
        let add = shows("git-add", &mut cx);
        tabs(1 + usize::from(add), &mut cx);
        // Draw between Continue and the answer to the ordinary workspace save.
        // Name should stay busy, without a stop on a different screen.
        sandbox::press_unanswered("enter", &mut cx);
        while window
            .read_with(&cx, |browser, _| browser.pending_profile.is_none())
            .unwrap()
        {
            assert!(cx.executor().tick(), "the binding never started");
        }
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        assert!(!shows("setup-choice-submit", &mut cx));
        assert!(
            shows("profile-flow-continue", &mut cx),
            "Name disappeared before the save finished"
        );
        window
            .update(&mut cx, |browser, window, cx| {
                let (view, _) = browser.onboarding.as_ref().unwrap();
                let (flow, _) = view.read(cx).flow.as_ref().unwrap();
                assert!(flow.read(cx).has_keys(window, cx));
            })
            .unwrap();
        // Another press while saving must not start anything.
        sandbox::press_unanswered("enter", &mut cx);
    } else {
        // Only the workspace save fails. Setup can keep its own journal.
        allow(0o400);
        if matches!(save, Save::Retry) {
            click("profile-flow-continue", &mut cx);
        } else {
            press("enter", &mut cx);
        }
    }
    wait_for_save(window, &mut cx);
    settle(&mut cx);
    if !matches!(save, Save::Writable) {
        assert!(shows("bind-again", &mut cx));
        assert!(!shows("setup-choice-submit", &mut cx));
        held("enter", &mut cx);
        if matches!(save, Save::Skip) {
            tabs(2, &mut cx);
            press("enter", &mut cx);
            first_run_ends(window, &mut cx);
            settle(&mut cx);
            assert!(shows("retry-save", &mut cx));
            allow(0o600);
            click("retry-save", &mut cx);
            wait_for_save(window, &mut cx);
        } else {
            // Still read-only. The same failure must leave the same way on.
            press("enter", &mut cx);
            wait_for_save(window, &mut cx);
            settle(&mut cx);
            assert!(shows("bind-again", &mut cx));
            assert_eq!(machine.actions(), ["initialize"]);
            allow(0o600);
            assert!(
                reload_layout(library.path()).workspaces[0]
                    .profile_id
                    .is_none()
            );
            press("enter", &mut cx);
            wait_for_save(window, &mut cx);
            settle(&mut cx);
        }
    }
    assert_eq!(machine.actions(), ["initialize"]);
    if !matches!(save, Save::Skip) {
        assert!(shows("setup-choice-submit", &mut cx));
        held("enter", &mut cx);
        assert_eq!(machine.actions(), ["initialize"]);
        press("enter", &mut cx);
        first_run_ends(window, &mut cx);
        assert_eq!(machine.actions(), ["initialize", "first_agent"]);
    }
    assert_workspace(library.path(), &original, matches!(save, Save::Skip));
    close_browser(window, &mut cx);
}

fn assert_workspace(library: &std::path::Path, original: &str, skipped: bool) {
    let saved = reload_layout(library);
    let [only] = saved.workspaces.as_slice() else {
        panic!("another workspace was made")
    };
    assert_eq!(only.id, original);
    assert_eq!(only.profile_id.as_deref(), Some(WORK));
    assert_eq!(only.name, "team");
    if skipped {
        assert!(only.tabs.is_empty());
    } else {
        assert_eq!(only.tabs.len(), 1);
        assert_eq!(
            saved.pane().unwrap().attachment.as_ref().unwrap().session,
            "orchestrator"
        );
    }
}

#[gpui::test]
fn a_profile_found_before_the_library_is_read_waits_to_start(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.starts(&[ready_profile(&machine)]);
    let (library, window, mut cx) = first_run_on(&machine, cx);
    let original = reload_layout(library.path()).workspaces[0].id.clone();
    // Core finds a profile while the window's first read is still pending.
    let layout = window
        .update(&mut cx, |browser, _, _| {
            browser.loading = true;
            browser.layout.take()
        })
        .unwrap();
    assert_asked(&mut cx);
    press("enter", &mut cx);
    wait_until(&mut cx, window, |browser, _| browser.first_bind.is_some());
    settle(&mut cx);
    press("enter", &mut cx);
    assert_eq!(machine.actions(), ["start_service"]);
    assert!(!shows("setup-choice-submit", &mut cx));

    window
        .update(&mut cx, |browser, _, cx| {
            browser.layout = layout;
            browser.loading = false;
            cx.notify();
        })
        .unwrap();
    settle(&mut cx);
    wait_for_save(window, &mut cx);
    settle(&mut cx);
    assert!(shows("setup-choice-submit", &mut cx));
    held("enter", &mut cx);
    assert_eq!(machine.actions(), ["start_service"]);
    press("enter", &mut cx);
    first_run_ends(window, &mut cx);
    assert_eq!(machine.actions(), ["start_service", "first_agent"]);
    assert_workspace(library.path(), &original, false);
    close_browser(window, &mut cx);
}
