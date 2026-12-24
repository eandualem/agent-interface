//! New profile's screens belong to one workspace: the one it was opened from,
//! then the one made for its profile.

use super::*;
use crate::desktop::tests::{BrowserHarness, FakeCore};

/// Another workspace on the same profile shows its own content.
#[gpui::test]
fn the_guide_covers_the_workspace_it_made_and_no_other_of_its_profile(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let server = FakeCore::start("flow-own");
    let tmux = server.connection().tmux_socket().to_path_buf();
    let mut entry = server.identity_json();
    entry["state"] = "serving".into();
    entry["socket"] = serde_json::json!(tmux.parent().unwrap().join("api.sock"));
    entry["tmux_socket"] = serde_json::json!(tmux);
    entry["credential_reference"] = serde_json::json!({"type": "socket"});
    entry["accounts"] = "own".into();
    let client = flow_cli(&root, &entry, Some(&entry));
    let (harness, mut vcx) =
        BrowserHarness::start(Some("flow-own-beside"), true, Default::default(), cx);
    let flow = harness
        .window
        .update(&mut vcx, |browser, window, cx| {
            window.activate_window();
            browser.profile_client = Some(Ok(client));
            browser.open_profile_flow(String::new(), window, cx);
            browser.profile_flow.as_ref().unwrap().0.clone()
        })
        .unwrap();
    settle(&mut vcx);
    // Whatever Git says on the computer that runs this.
    flow.update(&mut vcx, |flow, _| {
        flow.git.computer = Some(Default::default());
        flow.git.open = false;
    });
    vcx.simulate_input("Staging");
    vcx.simulate_keystrokes("enter");
    settle(&mut vcx);
    harness.wait_for_save(&mut vcx);
    settle(&mut vcx);
    let here = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            let flow = flow.read(cx);
            assert!(flow.screen == Screen::Guide);
            (flow.shown.get(), flow.has_keys(window, cx))
        })
    };
    assert_eq!(here(&mut vcx), (true, true));

    // Chosen in the profile picker, the profile gets a second workspace.
    harness
        .window
        .update(&mut vcx, |browser, _, cx| {
            let item = server.profile().item().clone();
            browser.bind_workspace(item, server.connection(), "Second", cx);
        })
        .unwrap();
    settle(&mut vcx);
    harness.wait_for_save(&mut vcx);
    settle(&mut vcx);
    let second = |cx: &mut gpui::VisualTestContext| {
        assert_eq!(here(cx), (false, false));
        harness
            .window
            .read_with(cx, |browser, _| {
                let model = browser.layout.as_ref().unwrap().model();
                let space = model.workspace().unwrap();
                assert_eq!(space.name, "Second");
                assert_eq!(space.profile_id.as_deref(), Some(server.profile_id()));
                // It has no tab yet, and offers its first one.
                assert!(browser.draft.is_some());
            })
            .unwrap();
    };
    second(&mut vcx);
    press_workspace(2, &mut vcx);
    assert_eq!(here(&mut vcx), (true, true));
    press_workspace(3, &mut vcx);
    second(&mut vcx);
    harness.close(&mut vcx);
}

/// New profile opened in an empty second workspace, with a name typed, once
/// `delete` deleted that workspace.
fn goes_on_once_its_workspace_is_deleted(
    label: &str,
    delete: impl FnOnce(&BrowserHarness, &str, &mut gpui::VisualTestContext),
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let client = noop_cli(&root);
    let (harness, mut vcx, flow) = beside_a_workspace(
        label,
        false,
        |window, cx| {
            let git = (String::new(), String::new());
            Flow::for_test(client, Some(root), String::new(), None, git, window, cx)
        },
        cx,
    );
    let cx = &mut vcx;
    cx.simulate_input("Tea");
    let home = flow.read_with(cx, |flow, _| flow.home.clone()).unwrap();
    delete(&harness, &home, cx);
    harness.wait_until(cx, |browser| {
        let model = browser.layout.as_ref().unwrap().model();
        !browser.saving && model.workspaces.iter().all(|space| space.id != home)
    });
    settle(cx);
    assert!(
        flow.read_with(cx, |flow, _| flow.shown.get()),
        "what was typed is out of sight"
    );
    cx.simulate_input("m");
    let name = flow.read_with(cx, |flow, cx| flow.name.read(cx).value().to_owned());
    assert_eq!(name, "Team");
    harness.close(&mut vcx);
}

#[gpui::test]
fn new_profile_goes_on_in_another_workspace_once_its_own_is_deleted(cx: &mut gpui::TestAppContext) {
    goes_on_once_its_workspace_is_deleted(
        "flow-home-deleted",
        |harness, home, cx| {
            harness
                .window
                .update(cx, |browser, window, cx| {
                    let origin = browser.selected_navigation_origin();
                    browser.delete_workspace(home, origin.as_ref(), window, cx);
                    assert!(browser.saving);
                })
                .unwrap();
        },
        cx,
    );
}

#[gpui::test]
fn new_profile_goes_on_once_another_window_deleted_its_workspace(cx: &mut gpui::TestAppContext) {
    goes_on_once_its_workspace_is_deleted(
        "flow-home-deleted-elsewhere",
        |harness, home, _| {
            let mut store =
                agent_interface_store::Store::open_existing_writable(harness.dir.path()).unwrap();
            let mut base = store.load().unwrap();
            let mut model = base.model().clone();
            model.selected = home.to_owned();
            assert!(model.delete_workspace());
            assert!(!store.save(&mut base, &model).unwrap().conflict);
        },
        cx,
    );
}
