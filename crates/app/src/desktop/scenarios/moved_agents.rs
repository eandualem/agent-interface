//! An open pane stays with its agent when Agent Interface Core starts it on
//! another machine.

use agent_interface_model::Attachment;
use agent_interface_test_support::TmuxServer;
use gpui::{TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value, json};

use super::{
    bind_workspace, close_browser, focus_terminal_pane, open_bound_browser, open_browser,
    reload_layout, route_default_core, start_tmux_session, terminal_screen_text,
    type_terminal_text, wait_for_browser_loaded, wait_for_save, wait_for_terminal_text, wait_until,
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
    assert_eq!(
        (away.session.as_str(), away.source_socket),
        ("worker", None)
    );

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

/// What the terminal in `pane` says of input that was not sent.
fn said(window: WindowHandle<Browser>, vcx: &VisualTestContext, pane: &str) -> Option<String> {
    window
        .read_with(vcx, |browser, cx| {
            let view = browser.terminals[pane].read(cx).terminal_view()?;
            view.read(cx).input_error()
        })
        .unwrap()
}

/// The keys stay in the pane through the move. What is typed while no session
/// is there is said to be unsent and never reaches the next one.
#[gpui::test]
fn keys_typed_while_an_agent_moves_are_unsent_and_the_pane_keeps_them(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start tmux server");
    start_tmux_session(&tmux, "keeper", "KEEPER");
    start_tmux_session(&tmux, "worker", "AT_HOME");
    let core = FakeCore::start_with_tmux("moved-keys", Some(tmux.socket().expect("tmux socket")));
    let here = core.connection().identity().installation_id.clone();
    route_default_core(&core);
    place_worker(&core, &here, "busy");
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "AT_HOME");
    focus_terminal_pane(window, &mut vcx, &pane);

    tmux.run(&["kill-session", "-t", "=worker"]).unwrap();
    wait_until(&mut vcx, window, |browser, cx| {
        browser.terminals[&pane].read(cx).end_handled()
    });
    type_terminal_text(&mut vcx, "before");
    let unsent = |said: Option<String>| said.is_some_and(|said| said.contains("was not sent"));
    assert!(
        unsent(said(window, &vcx, &pane)),
        "typed at the ended session"
    );
    hand_over(&core, window, &mut vcx, &here, "other-machine");
    type_terminal_text(&mut vcx, "between");
    let received = core.enable_remote_terminal("worker", "type", 80, 20, b"MOVED_AWAY".to_vec());
    place_worker(&core, "other-machine", "busy");
    wait_for_terminal_text(window, &mut vcx, &pane, "MOVED_AWAY");
    assert!(
        unsent(said(window, &vcx, &pane)),
        "still said once it moved"
    );

    // No click: the keys never left the pane.
    type_terminal_text(&mut vcx, "z");
    let typed = |frames: &[Value]| -> Vec<Value> {
        let input = frames.iter().filter(|frame| frame["type"] == "input");
        input.cloned().collect()
    };
    wait_until(&mut vcx, window, |_, _| {
        !typed(&received.lock().unwrap()).is_empty()
    });
    assert_eq!(
        typed(&received.lock().unwrap()).len(),
        1,
        "only what was typed after the move arrives"
    );
    close_browser(window, &mut vcx);
}

/// An agent that moved while the app was closed: its saved pane follows at the
/// next start, by name. One of the same name on another tmux server does not.
#[gpui::test]
fn a_saved_pane_follows_an_agent_that_moved_while_the_app_was_closed(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start tmux server");
    start_tmux_session(&tmux, "keeper", "KEEPER");
    start_tmux_session(&tmux, "worker", "AT_HOME");
    let core = FakeCore::start_with_tmux("moved-closed", Some(tmux.socket().expect("tmux socket")));
    let here = core.connection().identity().installation_id.clone();
    route_default_core(&core);
    place_worker(&core, &here, "busy");
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "AT_HOME");
    let elsewhere = Attachment {
        source_socket: Some("/tmp/another-tmux/default".into()),
        ..saved(dir.path(), &pane)
    };
    let stranger = window
        .update(&mut vcx, |browser, window, cx| {
            let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
            assert!(proposed.split(agent_interface_model::Direction::Below, "/".into(), true));
            assert!(proposed.attach(Some(elsewhere.clone())));
            let stranger = proposed.pane().unwrap().id.clone();
            browser.save_edit((base, proposed), window, cx);
            stranger
        })
        .unwrap();
    wait_for_save(window, &mut vcx);
    close_browser(window, &mut vcx);

    tmux.run(&["kill-session", "-t", "=worker"]).unwrap();
    core.enable_remote_terminal("worker", "type", 80, 20, b"MOVED_AWAY".to_vec());
    place_worker(&core, "other-machine", "busy");
    let (window, mut vcx) = open_browser(
        Some(dir.path().to_owned()),
        Err("no standalone tmux source".into()),
        None,
        cx,
    );
    wait_for_browser_loaded(window, &mut vcx);
    bind_workspace(window, &mut vcx, 0, &core);
    wait_for_terminal_text(window, &mut vcx, &pane, "MOVED_AWAY");
    let moved = saved(dir.path(), &pane);
    assert_eq!(moved.remote_profile.as_deref(), Some(core.profile_id()));
    assert_eq!(saved(dir.path(), &stranger), elsewhere);
    close_browser(window, &mut vcx);
}

/// A session still shown is never taken away, and another agent registered
/// under the name since is not this pane's.
#[gpui::test]
fn a_pane_stays_with_a_live_session_and_leaves_another_agent_of_its_name(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start tmux server");
    start_tmux_session(&tmux, "keeper", "KEEPER");
    start_tmux_session(&tmux, "worker", "AT_HOME");
    let core = FakeCore::start_with_tmux("moved-other", Some(tmux.socket().expect("tmux socket")));
    let here = core.connection().identity().installation_id.clone();
    route_default_core(&core);
    place_worker(&core, &here, "busy");
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "AT_HOME");
    let home = saved(dir.path(), &pane);

    // Placed elsewhere while its session here still runs.
    core.enable_remote_terminal("worker", "type", 80, 20, b"SOMEONE_ELSE".to_vec());
    place_worker(&core, "other-machine", "busy");
    let placed_away = |browser: &Browser| {
        let agents = browser.active_agents();
        agents.is_some_and(|agents| {
            let machine = agents.machine("worker");
            machine.is_some_and(|at| at.id == "other-machine")
        })
    };
    wait_until(&mut vcx, window, |browser, _| placed_away(browser));
    wait_for_save(window, &mut vcx);
    assert_eq!(saved(dir.path(), &pane), home, "a live session stays");

    // It ends, and the name is another agent's now.
    let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
    for agent in agents["items"].as_array_mut().unwrap() {
        if agent["name"] == "worker" {
            agent["machine"]["id"] = json!("other-machine");
            agent["state"] = json!("busy");
            agent["registration_id"] = json!("another-registration");
        }
    }
    core.route("GET", "/api/agents", FakeReply::ok(agents));
    wait_until(&mut vcx, window, |browser, _| {
        let agents = browser.active_agents();
        agents
            .and_then(|agents| agents.registration_id("worker"))
            .as_deref()
            == Some("another-registration")
    });
    tmux.run(&["kill-session", "-t", "=worker"]).unwrap();
    wait_until(&mut vcx, window, |browser, cx| {
        browser.terminals[&pane].read(cx).end_handled()
    });
    // Past the next roster read.
    let read = window
        .read_with(&vcx, |browser, _| {
            browser.active_agents().unwrap().observed_at()
        })
        .unwrap();
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().unwrap().observed_at() > read
    });
    wait_for_save(window, &mut vcx);
    assert_eq!(
        saved(dir.path(), &pane),
        home,
        "another agent's is not followed"
    );
    assert!(!terminal_screen_text(window, &vcx, &pane).contains("SOMEONE_ELSE"));
    close_browser(window, &mut vcx);
}
