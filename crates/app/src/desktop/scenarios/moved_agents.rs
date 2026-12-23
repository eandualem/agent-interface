//! An open pane stays with its agent when Agent Interface Core starts it on
//! another machine.

use agent_interface_model::Attachment;
use agent_interface_test_support::TmuxServer;
use gpui::{TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value, json};

use super::{
    close_browser, open_bound_browser, reload_layout, route_default_core, start_tmux_session,
    wait_for_save, wait_for_terminal_text, wait_until,
};
use crate::desktop::{
    Browser,
    agent_status::AgentState,
    tests::{FakeCore, FakeReply},
};

const AGENTS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/access/fixtures/agents.json");

/// Serve a roster in which `worker` runs on `machine`, or is offline there.
fn place_worker(core: &FakeCore, machine: &str, state: &str) {
    let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
    for agent in agents["items"].as_array_mut().unwrap() {
        agent["machine"]["id"] = json!(core.connection().identity().installation_id);
        if agent["name"] == "worker" {
            agent["machine"]["id"] = json!(machine);
            agent["state"] = json!(state);
        }
    }
    core.route("GET", "/api/agents", FakeReply::ok(agents));
}

/// Move the stopped worker from `from` to `to` as Core's handover does, each
/// step read by the window: offline where it was, then offline where it is
/// placed, with no session to open there yet.
fn hand_over(
    core: &FakeCore,
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    from: &str,
    to: &str,
) {
    core.route(
        "POST",
        "/api/terminals/open",
        FakeReply::refused(404, "not_found", "The agent has no running session."),
    );
    for machine in [from, to] {
        place_worker(core, machine, "offline");
        wait_until(vcx, window, |browser, _| {
            browser.active_agents().is_some_and(|agents| {
                agents.get("worker").state == AgentState::Offline
                    && agents.machine("worker").is_some_and(|at| at.id == machine)
            })
        });
    }
}

/// Go to the worker as a click on its row does, and give its pane's ID.
fn open_worker(window: WindowHandle<Browser>, vcx: &mut VisualTestContext) -> String {
    wait_until(vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.machine("worker").is_some())
    });
    window
        .update(vcx, |browser, window, cx| {
            let target = browser.agent_target("worker").unwrap();
            browser.go_to_agent_target(&target, window, cx);
        })
        .unwrap();
    wait_for_save(window, vcx);
    window
        .read_with(vcx, |browser, _| {
            let model = browser.layout.as_ref().unwrap().model();
            model.pane().unwrap().id.clone()
        })
        .unwrap()
}

/// The saved attachment of the pane `id`, wherever it stands.
fn saved(dir: &std::path::Path, id: &str) -> Attachment {
    let layout = reload_layout(dir);
    layout
        .workspaces
        .iter()
        .flat_map(|space| &space.tabs)
        .flat_map(|tab| tab.tree.leaves())
        .find(|leaf| leaf.id == id)
        .and_then(|leaf| leaf.attachment.clone())
        .expect("the pane is still attached")
}

#[gpui::test]
fn an_open_pane_follows_its_agent_to_another_machine_and_back(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start tmux server");
    start_tmux_session(&tmux, "keeper", "KEEPER");
    start_tmux_session(&tmux, "worker", "AT_HOME");
    let socket = tmux.socket().expect("tmux socket");
    let core = FakeCore::start_with_tmux("moved-away", Some(socket.clone()));
    let here = core.connection().identity().installation_id.clone();
    route_default_core(&core);
    place_worker(&core, &here, "busy");
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "AT_HOME");

    tmux.run(&["kill-session", "-t", "=worker"]).unwrap();
    hand_over(&core, window, &mut vcx, &here, "other-machine");
    // The pane asked for it there before it ran, and was refused.
    wait_until(&mut vcx, window, |_, _| {
        let asked = core.requests();
        asked.iter().any(|r| r.path == "/api/terminals/open")
    });
    core.enable_remote_terminal("worker", "type", 80, 20, b"MOVED_AWAY".to_vec());
    place_worker(&core, "other-machine", "busy");
    wait_for_terminal_text(window, &mut vcx, &pane, "MOVED_AWAY");
    let away = saved(dir.path(), &pane);
    assert_eq!(away.remote_profile.as_deref(), Some(core.profile_id()));
    assert_eq!((away.session.as_str(), away.source_socket), ("worker", None));

    // And back.
    core.stop_remote_terminal("worker");
    hand_over(&core, window, &mut vcx, "other-machine", &here);
    start_tmux_session(&tmux, "worker", "HOME_AGAIN");
    place_worker(&core, &here, "busy");
    wait_until(&mut vcx, window, |browser, _| {
        let agents = browser.active_agents();
        agents.is_some_and(|agents| agents.get("worker").state == AgentState::Working)
    });
    // A local pane asks tmux again at its next try, which only the clock brings.
    vcx.executor()
        .advance_clock(std::time::Duration::from_secs(4));
    wait_for_terminal_text(window, &mut vcx, &pane, "HOME_AGAIN");
    let home = saved(dir.path(), &pane);
    assert_eq!(home.remote_profile, None);
    assert_eq!(home.source_socket.as_deref(), socket.to_str());
    close_browser(window, &mut vcx);
}

#[gpui::test]
fn an_open_pane_follows_its_agent_from_one_remote_machine_to_a_second(cx: &mut TestAppContext) {
    let core = FakeCore::start("moved-on");
    route_default_core(&core);
    place_worker(&core, "first-machine", "busy");
    core.enable_remote_terminal("worker", "type", 80, 20, b"ON_THE_FIRST".to_vec());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "ON_THE_FIRST");

    core.stop_remote_terminal("worker");
    wait_until(&mut vcx, window, |browser, cx| {
        browser.terminals[&pane].read(cx).end_handled()
    });
    hand_over(&core, window, &mut vcx, "first-machine", "second-machine");
    core.enable_remote_terminal("worker", "type", 80, 20, b"ON_THE_SECOND".to_vec());
    place_worker(&core, "second-machine", "busy");
    wait_for_terminal_text(window, &mut vcx, &pane, "ON_THE_SECOND");
    close_browser(window, &mut vcx);
}
