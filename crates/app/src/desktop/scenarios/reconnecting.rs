//! What a workspace and its remote panes do while their session, or the
//! service on this machine, is out of reach, and how each comes back.

use agent_interface_roster::profiles::ConnectionKey;
use gpui::{Modifiers, TestAppContext, VisualTestContext, WindowHandle, point, px};
use serde_json::json;

use super::core_terminals::Beside;
use super::moved_agents::place_worker;
use super::{
    close_browser, open_browser, route_default_core, seed_library, wait_for_browser_loaded,
    wait_for_save, wait_for_terminal_text, wait_until,
};
use crate::desktop::{
    Browser,
    tests::{FakeCore, write_test_script},
    workspace_profiles::Route,
};

/// Let `window` ask a command line that names the profile `core` serves. Its
/// files last as long as the folder returned.
fn find_profile_at(
    core: &FakeCore,
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
) -> tempfile::TempDir {
    let mut entry = core.identity_json();
    entry["state"] = json!("serving");
    entry["socket"] = json!(core.socket_path());
    entry["tmux_socket"] = json!(core.connection().tmux_socket());
    entry["credential_reference"] = json!({"type": "socket"});
    let dir = tempfile::tempdir().unwrap();
    let (list, show) = (dir.path().join("list.json"), dir.path().join("show.json"));
    std::fs::write(&list, json!({"profiles": [entry]}).to_string()).unwrap();
    std::fs::write(&show, entry.to_string()).unwrap();
    let script = format!(
        "#!/bin/sh\ncase \"$1 $2\" in\n'profiles list') exec /bin/cat '{}' ;;\n'profiles show') exec /bin/cat '{}' ;;\nesac\nexit 2\n",
        list.display(),
        show.display(),
    );
    let client = crate::profiles::Client::for_test(
        write_test_script(dir.path(), "agent-interface", &script),
        dir.path().to_owned(),
        vec![("PATH".into(), "/usr/bin:/bin".into())],
    );
    window
        .update(vcx, |browser, _, cx| {
            browser.use_profile_client(client);
            cx.notify();
        })
        .unwrap();
    dir
}

/// Choose the only profile in the picker asked for, and wait until the
/// workspace has it.
fn choose_the_profile(window: WindowHandle<Browser>, vcx: &mut VisualTestContext) {
    wait_until(vcx, window, |browser, _| browser.profile_picker.is_some());
    // Once the list has been read, its first profile takes Enter.
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    vcx.simulate_keystrokes("enter");
    wait_until(vcx, window, |browser, _| {
        browser.profile_picker.is_none() && !browser.profile_content_unavailable()
    });
}

/// The connection the only workspace is bound to.
fn binding(window: WindowHandle<Browser>, vcx: &VisualTestContext) -> Option<ConnectionKey> {
    window
        .read_with(vcx, |browser, _| {
            let space = browser.layout.as_ref().unwrap().model().workspace()?;
            match browser.workspace_profiles.route(space) {
                Route::Bound(connection) => Some(connection.connection_key()),
                _ => None,
            }
        })
        .unwrap()
}

/// A profile's service can come back on another socket. The workspace goes on
/// asking the one it was bound to, where nobody answers any more, and its menu
/// is the way back in.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_profile_served_from_another_socket_is_chosen_again_in_the_menu(cx: &mut TestAppContext) {
    let gone = FakeCore::start("core-moved");
    let (connection, profile) = (gone.connection(), gone.profile_id().to_owned());
    // Its socket goes with it.
    drop(gone);
    let library = tempfile::tempdir().unwrap();
    seed_library(library.path(), &[("Workspace", Some(&profile), true)]);
    let (window, mut vcx) = open_browser(
        Some(library.path().to_owned()),
        Err("no standalone tmux source".into()),
        None,
        cx,
    );
    wait_for_browser_loaded(window, &mut vcx);
    let pane = window
        .update(&mut vcx, |browser, window, cx| {
            let model = browser.layout.as_ref().unwrap().model();
            let space = model.workspaces[0].clone();
            let pane = model.pane().unwrap().id.clone();
            assert!(browser.workspace_profiles.bind(&space, connection));
            assert!(browser.attach_into(&pane, "worker", Some(profile), window, cx));
            pane
        })
        .unwrap();
    wait_for_save(window, &mut vcx);
    wait_until(&mut vcx, window, |browser, _| {
        let agents = browser.active_agents();
        agents.is_some_and(|agents| agents.not_answering())
    });

    let moved = FakeCore::start("core-moved");
    route_default_core(&moved);
    place_worker(&moved, "other-machine", "busy");
    moved.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    let _cli = find_profile_at(&moved, window, &mut vcx);
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_workspace_menu(point(px(600.0), px(400.0)), window, cx);
            cx.notify();
        })
        .unwrap();
    vcx.refresh().unwrap();
    let change = vcx.debug_bounds("change-profile");
    let change = change.expect("Change profile… in the workspace's menu");
    vcx.simulate_click(change.center(), Modifiers::none());
    choose_the_profile(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    close_browser(window, &mut vcx);
}

/// The service may answer again, where it was, before the person has chosen.
/// The binding was right all along, and so is every pane on it.
#[gpui::test]
fn choosing_a_workspaces_own_profile_again_closes_no_pane(cx: &mut TestAppContext) {
    let mut panes = Beside::new("core-same", cx);
    let (window, remote) = (panes.window, panes.remote.clone());
    let core = &panes.core;
    core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    panes.attach_worker();
    wait_for_terminal_text(window, &mut panes.vcx, &remote, "FIRST_SCREEN");
    let before = (panes.terminals(), binding(window, &panes.vcx));

    let _cli = find_profile_at(&panes.core, window, &mut panes.vcx);
    window
        .update(&mut panes.vcx, |browser, _, cx| {
            let origin = browser.selected_navigation_origin();
            browser.request_profile_change(origin.as_ref(), cx);
        })
        .unwrap();
    choose_the_profile(window, &mut panes.vcx);
    let after = (panes.terminals(), binding(window, &panes.vcx));
    assert!(after == before, "the panes and their connection stay");
    assert_eq!(panes.notice(), None);
    close_browser(window, &mut panes.vcx);
}
