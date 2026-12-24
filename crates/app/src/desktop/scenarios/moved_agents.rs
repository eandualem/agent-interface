//! An open pane stays with its agent when Agent Interface Core starts it on
//! another machine.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use agent_interface_model::Attachment;
use agent_interface_roster::{AgentDetails, Snapshot};
use agent_interface_test_support::TmuxServer;
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value, json};

use super::core_terminals::{pass_a_minute, terminal_opens};
use super::reconnecting::lose_the_session;
use super::{
    bind_workspace, close_browser,
    core_terminals::{drop_file, drop_files},
    end_session, focus_terminal_pane, open_bound_browser, open_browser, reload_layout,
    route_default_core, start_tmux_session, terminal_screen_text, type_terminal_text,
    wait_for_browser_loaded, wait_for_save, wait_for_terminal_text, wait_until,
};
use crate::desktop::{
    Browser,
    agent_status::AgentState,
    tests::{FakeCore, FakeReply},
};

const AGENTS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/access/fixtures/agents.json");

/// Where the file `note.txt` is sent for the worker.
const NOTE: &str = "/api/agents/worker/files?name=note.txt";

/// Serve a roster in which `worker` runs on `machine`, or is offline there.
pub(super) fn place_worker(core: &FakeCore, machine: &str, state: &str) {
    list_worker(core, machine, state, None);
}

/// [`place_worker`], with the name `registered` to another agent since.
fn list_worker(core: &FakeCore, machine: &str, state: &str, registered: Option<&str>) {
    let agents = worker_listed(core, machine, state, registered);
    core.route("GET", "/api/agents", agents);
}

/// The roster [`list_worker`] serves.
pub(super) fn worker_listed(
    core: &FakeCore,
    machine: &str,
    state: &str,
    registered: Option<&str>,
) -> FakeReply {
    let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
    for agent in agents["items"].as_array_mut().unwrap() {
        agent["machine"]["id"] = json!(core.connection().identity().installation_id);
        if agent["name"] == "worker" {
            agent["machine"]["id"] = json!(machine);
            agent["state"] = json!(state);
            if let Some(registered) = registered {
                agent["registration_id"] = json!(registered);
            }
        }
    }
    FakeReply::ok(agents)
}

/// Serve a roster that lists nobody under the worker's name.
pub(super) fn unlist_worker(core: &FakeCore) {
    let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
    let items = agents["items"].as_array_mut().unwrap();
    items.retain(|agent| agent["name"] != "worker");
    core.route("GET", "/api/agents", FakeReply::ok(agents));
}

/// Wait until `window` has read that the worker's name is another agent's.
fn wait_for_another_worker(window: WindowHandle<Browser>, vcx: &mut VisualTestContext) {
    wait_until(vcx, window, |browser, _| {
        let agents = browser.active_agents();
        let listed = agents.and_then(|agents| agents.registration_id("worker"));
        listed.as_deref() == Some("another-registration")
    });
}

/// Move the stopped worker from `from` to `to` as Core's handover does, each
/// step read by the window: offline where it was, then offline where it is
/// placed, with no session to open there yet. An open that an earlier read
/// began is over by then, so the next read that lists it running begins one.
fn hand_over(
    core: &FakeCore,
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    from: &str,
    to: &str,
) {
    for machine in [from, to] {
        place_worker(core, machine, "offline");
        wait_until(vcx, window, |browser, cx| {
            let mut terminals = browser.terminals.values();
            browser.active_agents().is_some_and(|agents| {
                agents.get("worker").state == AgentState::Offline
                    && agents.machine("worker").is_some_and(|at| at.id == machine)
            }) && terminals.all(|terminal| !terminal.read(cx).is_connecting())
        });
    }
}

/// Go to the worker as a click on its row does, and give its pane's ID.
pub(super) fn open_worker(window: WindowHandle<Browser>, vcx: &mut VisualTestContext) -> String {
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

    end_session(window, &mut vcx, &pane, || {
        core.stop_remote_terminal("worker");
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

/// How many inputs a remote session received.
fn inputs(received: &Mutex<Vec<Value>>) -> usize {
    let frames = received.lock().unwrap();
    let inputs = frames.iter().filter(|frame| frame["type"] == "input");
    inputs.count()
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

    end_session(window, &mut vcx, &pane, || {
        tmux.run(&["kill-session", "-t", "=worker"]).unwrap();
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
    wait_until(&mut vcx, window, |_, _| inputs(&received) > 0);
    assert_eq!(
        inputs(&received),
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
/// under the name since is not this pane's until a person opens it.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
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
    list_worker(&core, "other-machine", "busy", Some("another-registration"));
    wait_for_another_worker(window, &mut vcx);
    end_session(window, &mut vcx, &pane, || {
        tmux.run(&["kill-session", "-t", "=worker"]).unwrap();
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
    let again = vcx.debug_bounds("reopen-remote").expect("Open again");
    vcx.simulate_click(again.center(), gpui::Modifiers::none());
    wait_for_terminal_text(window, &mut vcx, &pane, "SOMEONE_ELSE");
    close_browser(window, &mut vcx);
}

/// Another window on the same library, on a tab without the pane, neither
/// takes it from its session nor puts it on another agent of the name. Once
/// the agent moved, the pane follows what that window saved and keeps the keys.
#[gpui::test]
fn another_window_moves_a_pane_only_as_the_window_that_shows_it_allows(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start tmux server");
    start_tmux_session(&tmux, "keeper", "KEEPER");
    start_tmux_session(&tmux, "worker", "AT_HOME");
    let core = FakeCore::start_with_tmux("moved-peer", Some(tmux.socket().expect("tmux socket")));
    let here = core.connection().identity().installation_id.clone();
    route_default_core(&core);
    place_worker(&core, &here, "busy");
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "AT_HOME");
    let home = saved(dir.path(), &pane);
    // The other window opens on a tab of its own.
    let shown = window
        .update(&mut vcx, |browser, window, cx| {
            let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
            let shown = proposed.tab().unwrap().id.clone();
            assert!(proposed.add_tab(Some("Other".into()), "/".into(), true));
            browser.save_edit((base, proposed), window, cx);
            shown
        })
        .unwrap();
    wait_for_save(window, &mut vcx);
    let (other, mut other_vcx) = open_browser(
        Some(dir.path().to_owned()),
        Err("no standalone tmux source".into()),
        None,
        cx,
    );
    wait_for_browser_loaded(other, &mut other_vcx);
    bind_workspace(other, &mut other_vcx, 0, &core);
    window
        .update(&mut vcx, |browser, window, cx| {
            let layout = browser.layout.as_mut().unwrap();
            assert!(layout.navigate_mut(|model| model.choose_tab(&shown)));
            // It saves nothing itself, so the other window's save is what it gets.
            browser.save_failed = true;
            window.activate_window();
            cx.notify();
        })
        .unwrap();
    focus_terminal_pane(window, &mut vcx, &pane);

    // The name is another agent's elsewhere, while the session here still runs.
    list_worker(&core, "other-machine", "busy", Some("another-registration"));
    wait_for_another_worker(other, &mut other_vcx);
    wait_for_save(other, &mut other_vcx);
    assert_eq!(saved(dir.path(), &pane), home, "a live session stays");
    // Its session ends, and the name is still another agent's.
    end_session(window, &mut vcx, &pane, || {
        tmux.run(&["kill-session", "-t", "=worker"]).unwrap();
    });
    let read = |browser: &Browser| browser.active_agents().unwrap().observed_at();
    let before = other
        .read_with(&other_vcx, |browser, _| read(browser))
        .unwrap();
    wait_until(&mut other_vcx, other, |browser, _| read(browser) > before);
    wait_for_save(other, &mut other_vcx);
    assert_eq!(saved(dir.path(), &pane), home, "another agent's stays");

    // The pane's own agent moved.
    hand_over(&core, other, &mut other_vcx, &here, "other-machine");
    let received = core.enable_remote_terminal("worker", "type", 80, 20, b"MOVED_AWAY".to_vec());
    place_worker(&core, "other-machine", "busy");
    wait_for_terminal_text(window, &mut vcx, &pane, "MOVED_AWAY");
    let away = saved(dir.path(), &pane);
    assert_eq!(away.remote_profile.as_deref(), Some(core.profile_id()));
    type_terminal_text(&mut vcx, "z");
    wait_until(&mut vcx, window, |_, _| inputs(&received) > 0);
    close_browser(other, &mut other_vcx);
    close_browser(window, &mut vcx);
}

/// A pane that showed the worker's session on another machine.
struct Away {
    tmux: TmuxServer,
    core: FakeCore,
    dir: tempfile::TempDir,
    window: WindowHandle<Browser>,
    vcx: VisualTestContext,
    pane: String,
}

impl Away {
    fn open(label: &str, cx: &mut TestAppContext) -> Self {
        let tmux = TmuxServer::start().expect("start tmux server");
        start_tmux_session(&tmux, "keeper", "KEEPER");
        let core = FakeCore::start_with_tmux(label, Some(tmux.socket().expect("tmux socket")));
        route_default_core(&core);
        place_worker(&core, "first-machine", "busy");
        core.enable_remote_terminal("worker", "type", 80, 20, b"ON_THE_FIRST".to_vec());
        let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
        let pane = open_worker(window, &mut vcx);
        wait_for_terminal_text(window, &mut vcx, &pane, "ON_THE_FIRST");
        Self {
            tmux,
            core,
            dir,
            window,
            vcx,
            pane,
        }
    }

    /// Its session ends, and an open there finds none.
    fn end(&mut self) {
        end_session(self.window, &mut self.vcx, &self.pane, || {
            self.core.stop_remote_terminal("worker");
        });
    }

    /// The name is another agent's, which runs on `machine`.
    fn rename(&mut self, machine: &str) {
        list_worker(&self.core, machine, "busy", Some("another-registration"));
        wait_for_another_worker(self.window, &mut self.vcx);
    }

    /// A remote open by the name now gets the other agent's session.
    fn serve_someone_else(&self) {
        let core = &self.core;
        core.enable_remote_terminal("worker", "type", 80, 20, b"SOMEONE_ELSE".to_vec());
    }

    /// Drop a file on the session, and give whether it was taken, what the pane
    /// says of it and whether Core was sent it.
    fn drop_note(&mut self) -> (bool, Option<String>, bool) {
        let copy = json!({"path": "/copy/note.txt", "bytes": 3, "media_type": "text/plain"});
        self.core.route("POST", NOTE, FakeReply::json(201, copy));
        let taken = self.drop_file_named("note.txt");
        let said = said(self.window, &self.vcx, &self.pane);
        self.wait_for_next_read();
        (taken, said, self.notes_sent() > 0)
    }

    fn drop_file_named(&mut self, name: &str) -> bool {
        let file = self.dir.path().join(name);
        std::fs::write(&file, b"abc").unwrap();
        let position = self
            .window
            .read_with(&self.vcx, |browser, cx| {
                let view = browser.terminals[&self.pane].read(cx).terminal_view();
                let grid = view.unwrap().read(cx).grid_bounds_and_cell();
                grid.unwrap().0.center()
            })
            .unwrap();
        self.vcx
            .simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::none());
        self.vcx
            .update(|window, cx| drop_file(window, cx, position, &file))
    }

    /// How often Core was sent the note.
    fn notes_sent(&self) -> usize {
        let sent = self.core.requests();
        sent.iter().filter(|request| request.path == NOTE).count()
    }

    /// Show another tab in its place.
    fn hide(&mut self) {
        let (window, vcx) = (self.window, &mut self.vcx);
        let other = window
            .update(vcx, |browser, window, cx| {
                let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
                assert!(proposed.add_tab(Some("Other".into()), "/".into(), true));
                let other = proposed.tab().unwrap().id.clone();
                browser.save_edit((base, proposed), window, cx);
                other
            })
            .unwrap();
        wait_for_save(window, vcx);
        window
            .update(vcx, |browser, _, cx| {
                let layout = browser.layout.as_mut().unwrap();
                assert!(layout.navigate_mut(|model| model.choose_tab(&other)));
                cx.notify();
            })
            .unwrap();
        wait_until(vcx, window, |browser, cx| {
            !browser.terminals[&self.pane].read(cx).is_shown()
        });
    }

    /// Hidden, it loses its session, and the next one too before that sent a
    /// screen or a roster was read. After that no session opens, and the roster
    /// says that `worker` runs on `machine`, as the agent `registered`.
    fn lose_two_sessions_unread(&mut self, machine: &str, registered: Option<&str>) {
        self.hide();
        let listed = worker_listed(&self.core, machine, "busy", registered);
        let read = self.core.enqueue_held("GET", "/api/agents", listed);
        list_worker(&self.core, machine, "busy", registered);
        read.wait_arrived();
        self.vcx.run_until_parked();
        let core = &self.core;
        core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
        end_session(self.window, &mut self.vcx, &self.pane, || {
            core.end_remote_terminal("connection_lost");
        });
        wait_until(&mut self.vcx, self.window, |browser, cx| {
            let terminal = browser.terminals[&self.pane].read(cx);
            terminal.error().is_none() && !terminal.is_connecting()
        });
        let refused = FakeReply::refused(503, "machine_unreachable", "The machine is away.");
        lose_the_session(
            core,
            self.window,
            &mut self.vcx,
            &self.pane,
            "connection_lost",
            (refused, "The machine is away."),
        );
        read.release();
        self.wait_for_next_read();
    }

    fn wait_for_next_read(&mut self) {
        let read = |browser: &Browser| browser.active_agents().unwrap().observed_at();
        let before = self
            .window
            .read_with(&self.vcx, |browser, _| read(browser))
            .unwrap();
        wait_until(&mut self.vcx, self.window, |browser, _| {
            read(browser) > before
        });
    }

    /// Past the next roster read and the pane's next try.
    fn shows_no_one_else(&mut self) {
        self.wait_for_next_read();
        self.vcx
            .executor()
            .advance_clock(std::time::Duration::from_secs(4));
        self.wait_for_next_read();
        let ended = self
            .window
            .read_with(&self.vcx, |browser, cx| {
                let view = browser.terminals[&self.pane].read(cx).terminal_view();
                view.is_some_and(|view| view.read(cx).ended())
            })
            .unwrap();
        assert!(ended, "no session opened by itself");
        let screen = terminal_screen_text(self.window, &self.vcx, &self.pane);
        assert!(!screen.contains("SOMEONE_ELSE"));
    }
}

#[gpui::test]
fn a_pane_stops_trying_once_its_agents_name_is_another_agents(cx: &mut TestAppContext) {
    let mut away = Away::open("moved-renamed", cx);
    away.end();
    let core = &away.core;
    hand_over(
        core,
        away.window,
        &mut away.vcx,
        "first-machine",
        "second-machine",
    );
    // It runs on the second machine, with no session there yet.
    let opens = || {
        let asked = core.requests();
        let opens = asked.iter().filter(|r| r.path == "/api/terminals/open");
        opens.count()
    };
    let before = opens();
    place_worker(core, "second-machine", "busy");
    wait_until(&mut away.vcx, away.window, |_, _| opens() > before);
    away.rename("second-machine");
    away.serve_someone_else();
    away.shows_no_one_else();
    close_browser(away.window, &mut away.vcx);
}

#[gpui::test]
fn a_name_that_changed_hands_during_a_session_is_not_followed_after_it(cx: &mut TestAppContext) {
    let mut away = Away::open("moved-renamed-live", cx);
    away.rename("second-machine");
    away.end();
    away.serve_someone_else();
    away.shows_no_one_else();
    close_browser(away.window, &mut away.vcx);
}

/// Here too, where only a person's Open again goes to the other agent.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_pane_moved_here_leaves_another_agent_of_its_name_to_a_person(cx: &mut TestAppContext) {
    let mut away = Away::open("moved-renamed-here", cx);
    let here = away.core.connection().identity().installation_id.clone();
    away.end();
    place_worker(&away.core, &here, "offline");
    // The open here found no session.
    wait_until(&mut away.vcx, away.window, |browser, cx| {
        let terminal = browser.terminals[&away.pane].read(cx);
        let attachment = terminal.target.leaf.attachment.as_ref().unwrap();
        attachment.remote_profile.is_none() && !terminal.is_connecting()
    });
    away.rename(&here);
    start_tmux_session(&away.tmux, "worker", "SOMEONE_ELSE");
    away.shows_no_one_else();
    let again = away.vcx.debug_bounds("reopen-remote").expect("Open again");
    away.vcx
        .simulate_click(again.center(), gpui::Modifiers::none());
    wait_for_terminal_text(away.window, &mut away.vcx, &away.pane, "SOMEONE_ELSE");
    close_browser(away.window, &mut away.vcx);
}

/// What is dropped on a session is for the agent it shows. One registered under
/// its name since never gets it, though an upload goes by the name.
#[gpui::test]
fn a_file_dropped_on_a_live_session_never_goes_to_another_agent_of_its_name(
    cx: &mut TestAppContext,
) {
    let mut away = Away::open("moved-renamed-drop", cx);
    focus_terminal_pane(away.window, &mut away.vcx, &away.pane);
    away.rename("second-machine");
    let (taken, said, sent) = away.drop_note();
    assert!(!sent, "sent to the other agent");
    assert!(!taken, "said to be on its way");
    assert!(said.is_some_and(|said| said.contains("File not sent")));
    close_browser(away.window, &mut away.vcx);
}

/// Nor does it go to the agent itself once that runs on another machine, where
/// the session it was dropped on could not read it.
#[gpui::test]
fn a_file_dropped_on_a_live_session_never_goes_to_another_machine(cx: &mut TestAppContext) {
    let mut away = Away::open("moved-drop", cx);
    focus_terminal_pane(away.window, &mut away.vcx, &away.pane);
    place_worker(&away.core, "second-machine", "busy");
    wait_until(&mut away.vcx, away.window, |browser, _| {
        let machine = browser.active_agents().unwrap().machine("worker");
        machine.is_some_and(|at| at.id == "second-machine")
    });
    let (taken, said, sent) = away.drop_note();
    assert!(!sent, "sent to the other machine");
    assert!(!taken, "said to be on its way");
    assert!(said.is_some_and(|said| said.contains("File not sent")));
    close_browser(away.window, &mut away.vcx);
}

/// Core can be busy with a file for a while. It is sent once more only if the
/// roster still says then what it said when the file was dropped.
#[gpui::test]
fn a_file_is_not_sent_once_more_when_its_agent_changed_meanwhile(cx: &mut TestAppContext) {
    use crate::view::files::Route;
    for changes in [false, true] {
        let mut away = Away::open("moved-renamed-again", cx);
        focus_terminal_pane(away.window, &mut away.vcx, &away.pane);
        let asked = Arc::new(AtomicBool::new(false));
        let seen = asked.clone();
        away.core.route_fn("POST", NOTE, move |_| {
            if seen.swap(true, Ordering::SeqCst) {
                let copy =
                    json!({"path": "/copy/note.txt", "bytes": 3, "media_type": "text/plain"});
                return FakeReply::json(201, copy);
            }
            FakeReply::refused(503, "unavailable", "Busy.")
        });
        let connection = Arc::new(away.core.connection());
        let view = away
            .window
            .read_with(&away.vcx, |browser, cx| {
                let terminal = browser.terminals[&away.pane].read(cx);
                terminal.terminal_view().unwrap()
            })
            .unwrap();
        // The roster names another agent once the file was sent.
        view.update(&mut away.vcx, |view, _| {
            view.route_files(move |_| Route::Upload {
                connection: connection.clone(),
                agent: "worker".into(),
                registration: if changes && asked.load(Ordering::SeqCst) {
                    "another-registration".into()
                } else {
                    "own-registration".into()
                },
                mode: None,
                machine: None,
            });
        });
        assert!(away.drop_file_named("note.txt"));
        wait_until(&mut away.vcx, away.window, |_, cx| {
            !view.read(cx).transferring()
        });
        let said = said(away.window, &away.vcx, &away.pane);
        assert_eq!(away.notes_sent(), if changes { 1 } else { 2 });
        assert_eq!(
            said.is_some_and(|said| said.contains("No paths were pasted")),
            changes
        );
        close_browser(away.window, &mut away.vcx);
    }
}

/// A session found under a name that nobody is listed under may be another
/// agent's, which the roster does not list yet. Only a person opens it.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_pane_leaves_a_session_of_its_name_to_a_person_while_nobody_is_listed(cx: &mut TestAppContext) {
    let mut away = Away::open("moved-unlisted", cx);
    let here = away.core.connection().identity().installation_id.clone();
    away.end();
    place_worker(&away.core, &here, "offline");
    // The open here found no session.
    wait_until(&mut away.vcx, away.window, |browser, cx| {
        let terminal = browser.terminals[&away.pane].read(cx);
        let attachment = terminal.target.leaf.attachment.as_ref().unwrap();
        attachment.remote_profile.is_none() && !terminal.is_connecting()
    });
    unlist_worker(&away.core);
    wait_until(&mut away.vcx, away.window, |browser, _| {
        let agents = browser.active_agents();
        agents.is_some_and(|agents| agents.absent("worker"))
    });
    start_tmux_session(&away.tmux, "worker", "SOMEONE_ELSE");
    away.shows_no_one_else();
    let again = away.vcx.debug_bounds("reopen-remote").expect("Open again");
    away.vcx
        .simulate_click(again.center(), gpui::Modifiers::none());
    wait_for_terminal_text(away.window, &mut away.vcx, &away.pane, "SOMEONE_ELSE");
    close_browser(away.window, &mut away.vcx);
}

/// Each file goes by the name, so none is sent any more once that is another
/// agent's, though the session they were dropped on lives on.
#[gpui::test]
fn dropped_files_are_not_sent_once_another_agent_has_the_name(cx: &mut TestAppContext) {
    let mut away = Away::open("moved-renamed-files", cx);
    focus_terminal_pane(away.window, &mut away.vcx, &away.pane);
    let path = |name: &str| format!("/api/agents/worker/files?name={name}");
    let names = ["first.txt", "second.txt"];
    for name in names {
        std::fs::write(away.dir.path().join(name), b"abc").unwrap();
        let copy = json!({"path": format!("/copy/{name}"), "bytes": 3, "media_type": "text/plain"});
        let reply = FakeReply::json(201, copy);
        away.core.route("POST", &path(name), reply);
    }
    let (view, roster) = away
        .window
        .read_with(&away.vcx, |browser, cx| {
            let view = browser.terminals[&away.pane].read(cx).terminal_view();
            (view.unwrap(), browser.active_agents().unwrap().clone())
        })
        .unwrap();
    let position = view.read_with(&away.vcx, |view, _| {
        view.grid_bounds_and_cell().unwrap().0.center()
    });
    away.vcx
        .simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::none());
    let details = AgentDetails {
        registration_id: Some("another-registration".into()),
        ..Default::default()
    };
    let files = names.map(|name| away.dir.path().join(name));
    away.vcx.update(|window, cx| {
        assert!(drop_files(window, cx, position, &files));
        // Before the first one is on its way, in the same turn.
        roster.stop_updates();
        roster.update(Snapshot {
            states: [("worker".to_owned(), "busy".to_owned())].into(),
            details: [("worker".to_owned(), details)].into(),
            observed_at: Some(Instant::now()),
            ..Default::default()
        });
    });
    wait_until(&mut away.vcx, away.window, |_, cx| {
        let said = view.read(cx).input_error();
        said.is_some_and(|said| said.contains("No paths were pasted"))
    });
    let sent = away.core.requests();
    let sent = |name| sent.iter().any(|request| request.path == path(name));
    assert_eq!(names.map(sent), [false, false]);
    close_browser(away.window, &mut away.vcx);
}

/// That nobody is listed holds until a roster is read again. One that cannot be
/// read says nothing of who has the name.
#[gpui::test]
fn a_pane_leaves_a_session_of_its_name_to_a_person_while_no_roster_is_read(
    cx: &mut TestAppContext,
) {
    let mut away = Away::open("moved-unlisted-unread", cx);
    let here = away.core.connection().identity().installation_id.clone();
    away.end();
    place_worker(&away.core, &here, "offline");
    wait_until(&mut away.vcx, away.window, |browser, cx| {
        let terminal = browser.terminals[&away.pane].read(cx);
        let attachment = terminal.target.leaf.attachment.as_ref().unwrap();
        attachment.remote_profile.is_none() && !terminal.is_connecting()
    });
    unlist_worker(&away.core);
    wait_until(&mut away.vcx, away.window, |browser, _| {
        let agents = browser.active_agents();
        agents.is_some_and(|agents| agents.absent("worker"))
    });
    away.window
        .read_with(&away.vcx, |browser, _| {
            let agents = browser.active_agents().unwrap();
            agents.stop_updates();
            agents.update(Snapshot::default());
            assert!(!agents.absent("worker"));
        })
        .unwrap();
    start_tmux_session(&away.tmux, "worker", "SOMEONE_ELSE");
    for _ in 0..5 {
        away.vcx
            .executor()
            .advance_clock(std::time::Duration::from_secs(4));
        away.vcx.run_until_parked();
        away.vcx.refresh().unwrap();
    }
    let screen = terminal_screen_text(away.window, &away.vcx, &away.pane);
    assert!(!screen.contains("SOMEONE_ELSE"));
    let error = away.window.read_with(&away.vcx, |browser, cx| {
        let terminal = browser.terminals[&away.pane].read(cx);
        terminal.error().map(str::to_owned)
    });
    assert!(error.unwrap().is_some(), "no session opened by itself");
    close_browser(away.window, &mut away.vcx);
}

/// The roster can list a move while the stream from the machine before is still
/// up. Nobody draws a pane in a hidden tab between the loss of that stream and
/// the next open, and it keeps no screen of another machine's program all the
/// same.
#[gpui::test]
fn a_hidden_pane_keeps_no_screen_of_the_machine_its_agent_left(cx: &mut TestAppContext) {
    let mut away = Away::open("moved-hidden", cx);
    away.hide();
    let (core, window, vcx, pane) = (&away.core, away.window, &mut away.vcx, &away.pane);
    place_worker(core, "second-machine", "busy");
    wait_until(vcx, window, |browser, cx| {
        let machine = browser.active_agents().unwrap().machine("worker");
        !browser.terminals[pane].read(cx).is_shown()
            && machine.is_some_and(|at| at.id == "second-machine")
    });
    // No later read tells the pane once more.
    let listed = worker_listed(core, "second-machine", "busy", None);
    let read = core.enqueue_held("GET", "/api/agents", listed);
    read.wait_arrived();
    vcx.run_until_parked();
    vcx.refresh().unwrap();

    core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    end_session(window, vcx, pane, || {
        core.end_remote_terminal("connection_lost");
    });
    wait_until(vcx, window, |browser, cx| {
        let terminal = browser.terminals[pane].read(cx);
        terminal.error().is_none() && !terminal.is_connecting()
    });
    assert!(!terminal_screen_text(window, vcx, pane).contains("ON_THE_FIRST"));
    read.release();
    close_browser(window, vcx);
}

/// A session that ends before it has sent its screen leaves the one before it on
/// the pane. That one is still of the machine it came from.
#[gpui::test]
fn a_pane_knows_the_machine_of_its_last_screen_over_a_session_without_one(cx: &mut TestAppContext) {
    let mut away = Away::open("moved-unread-machine", cx);
    away.lose_two_sessions_unread("second-machine", None);
    let core = &away.core;
    core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    pass_a_minute(&mut away.vcx);
    wait_until(&mut away.vcx, away.window, |browser, cx| {
        let terminal = browser.terminals[&away.pane].read(cx);
        terminal.error().is_none() && !terminal.is_connecting()
    });
    let screen = terminal_screen_text(away.window, &away.vcx, &away.pane);
    assert!(!screen.contains("ON_THE_FIRST"), "over the second's keys");
    close_browser(away.window, &mut away.vcx);
}

/// A session can open on the machine that its agent moved to before a roster says
/// so. Once one has, the pane takes files for it as for any other.
#[gpui::test]
fn a_pane_takes_files_for_a_session_that_opened_before_the_move_was_read(cx: &mut TestAppContext) {
    let mut away = Away::open("moved-ahead", cx);
    focus_terminal_pane(away.window, &mut away.vcx, &away.pane);
    let listed = worker_listed(&away.core, "second-machine", "busy", None);
    let read = away.core.enqueue_held("GET", "/api/agents", listed);
    place_worker(&away.core, "second-machine", "busy");
    read.wait_arrived();
    away.vcx.run_until_parked();
    let core = &away.core;
    core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    end_session(away.window, &mut away.vcx, &away.pane, || {
        core.end_remote_terminal("connection_lost");
    });
    wait_until(&mut away.vcx, away.window, |browser, cx| {
        let terminal = browser.terminals[&away.pane].read(cx);
        terminal.error().is_none() && !terminal.is_connecting()
    });
    core.repaint_remote_terminal(b"ON_THE_SECOND");
    wait_for_terminal_text(away.window, &mut away.vcx, &away.pane, "ON_THE_SECOND");
    read.release();
    away.wait_for_next_read();
    away.wait_for_next_read();
    let (taken, _, sent) = away.drop_note();
    assert!(taken && sent);
    close_browser(away.window, &mut away.vcx);
}

/// But where a roster has placed a session, it stays, however late its screen
/// comes. The agent may have moved meanwhile.
#[gpui::test]
fn a_late_first_screen_is_of_the_machine_that_the_session_opened_on(cx: &mut TestAppContext) {
    let mut away = Away::open("moved-late-screen", cx);
    focus_terminal_pane(away.window, &mut away.vcx, &away.pane);
    away.core
        .enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    end_session(away.window, &mut away.vcx, &away.pane, || {
        away.core.end_remote_terminal("connection_lost");
    });
    wait_until(&mut away.vcx, away.window, |browser, cx| {
        let terminal = browser.terminals[&away.pane].read(cx);
        terminal.error().is_none() && !terminal.is_connecting()
    });
    away.wait_for_next_read();
    away.wait_for_next_read();
    place_worker(&away.core, "second-machine", "busy");
    wait_until(&mut away.vcx, away.window, |browser, _| {
        let machine = browser.active_agents().unwrap().machine("worker");
        machine.is_some_and(|at| at.id == "second-machine")
    });
    away.core.repaint_remote_terminal(b"STILL_THE_FIRST");
    wait_for_terminal_text(away.window, &mut away.vcx, &away.pane, "STILL_THE_FIRST");
    away.wait_for_next_read();
    let (taken, _, sent) = away.drop_note();
    assert!(!sent, "sent to the other machine");
    assert!(!taken, "said to be on its way");
    close_browser(away.window, &mut away.vcx);
}

/// Nor does the pane forget over such a session which agent is its own.
#[gpui::test]
fn a_pane_knows_its_agent_over_a_session_that_ended_before_a_roster_was_read(
    cx: &mut TestAppContext,
) {
    let mut away = Away::open("moved-unread-renamed", cx);
    away.lose_two_sessions_unread("first-machine", Some("another-registration"));
    let before = terminal_opens(&away.core);
    away.serve_someone_else();
    pass_a_minute(&mut away.vcx);
    assert_eq!(terminal_opens(&away.core), before, "by itself");
    let screen = terminal_screen_text(away.window, &away.vcx, &away.pane);
    assert!(!screen.contains("SOMEONE_ELSE"));
    close_browser(away.window, &mut away.vcx);
}

/// The roster says that the name changed hands also while it does not know the
/// other agent's state. The pane remembers it once no roster can be read.
#[gpui::test]
fn a_name_that_changed_hands_is_remembered_while_no_roster_can_be_read(cx: &mut TestAppContext) {
    let mut away = Away::open("moved-renamed-unknown", cx);
    let core = &away.core;
    core.withdraw_remote_terminal("worker");
    let refused = FakeReply::refused(503, "machine_unreachable", "The machine is away.");
    core.route("POST", "/api/terminals/open", refused);
    end_session(away.window, &mut away.vcx, &away.pane, || {
        core.end_remote_terminal("connection_lost");
    });
    wait_until(&mut away.vcx, away.window, |browser, cx| {
        let terminal = browser.terminals[&away.pane].read(cx);
        let refused = terminal.error().is_some_and(|said| said.contains("away"));
        refused && !terminal.is_connecting()
    });
    list_worker(
        core,
        "first-machine",
        "unknown",
        Some("another-registration"),
    );
    wait_for_another_worker(away.window, &mut away.vcx);

    // As after half a minute of failed reads, which only the real clock brings.
    let read = core.enqueue_held("GET", "/api/agents", FakeReply::raw(503, ""));
    read.wait_arrived();
    away.vcx.run_until_parked();
    away.window
        .update(&mut away.vcx, |browser, _, cx| {
            browser.active_agents().unwrap().update(Snapshot {
                error: Some("Agents are unavailable"),
                ..Default::default()
            });
            cx.notify();
        })
        .unwrap();
    let before = terminal_opens(core);
    away.serve_someone_else();
    pass_a_minute(&mut away.vcx);
    assert_eq!(terminal_opens(core), before, "by itself");
    let screen = terminal_screen_text(away.window, &away.vcx, &away.pane);
    assert!(!screen.contains("SOMEONE_ELSE"));
    read.release();
    close_browser(away.window, &mut away.vcx);
}
