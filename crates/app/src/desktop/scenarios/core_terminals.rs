//! Bound Core terminal, watch-only remote stream, swarm tiling, and outage
//! black-box scenarios (8-10; former #7 folded into #10).
//!
//! Fixtures & contracts:
//! - `crates/roster/src/profiles/access/fixtures/agents.json`
//! - `crates/roster/src/profiles/access/fixtures/swarms.json`
//! - `crates/roster/src/profiles/terminal/wire.json`
//! - `crates/roster/src/profiles/terminal.rs` (`agent-interface-terminal-v1` upgrade)

use std::sync::Mutex;
use std::time::Instant;

use agent_interface_model::{Attachment, Direction, Tab};
use agent_interface_roster::profiles::terminal::Access;
use agent_interface_test_support::TmuxServer;
use gpui::{
    ClipboardItem, Modifiers, MouseButton, ScrollDelta, ScrollWheelEvent, TestAppContext,
    TouchPhase, VisualTestContext, WindowHandle, point,
};
use serde_json::{Value, json};

use super::moved_agents::{open_worker, place_worker};
use super::reconnecting::{lose_the_session, worker_on_another_machine};
use super::{
    SCENARIO_TIMEOUT, close_browser, copy_chord, end_session, focus_terminal_pane,
    open_bound_browser, paste_chord, reload_layout, route_default_core, split_current_pane,
    start_tmux_session, terminal_screen_text, type_terminal_command, type_terminal_text,
    wait_for_save, wait_for_sh_prompt_ready, wait_for_terminal_ready, wait_for_terminal_text,
    wait_until,
};
use crate::desktop::{
    Browser,
    agent_status::AgentState,
    tests::{FakeCore, FakeReply},
};

const AGENTS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/access/fixtures/agents.json");
const SWARMS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/access/fixtures/swarms.json");

fn local_agents_fixture(core: &FakeCore, state: &str) -> Value {
    let mut parsed: Value = serde_json::from_str(AGENTS_FIXTURE).expect("parse agents fixture");
    let local_machine_id = core.connection().identity().installation_id.clone();
    for item in parsed["items"].as_array_mut().unwrap() {
        item["machine"]["id"] = json!(local_machine_id);
        if item["name"] == "worker" {
            item["state"] = json!(state);
        }
    }
    parsed
}

/// Keep a finished run's output at `core`, and give the path that looks it up and
/// the session of its view.
pub(super) fn retained_run(core: &FakeCore) -> (String, String) {
    let run: Value = serde_json::from_str(include_str!(
        "../../../../roster/src/profiles/runs/fixtures/run-stop-confirmed.json"
    ))
    .unwrap();
    let path = format!("/api/runs/{}", run["run_id"].as_str().unwrap());
    let session = run["session"].as_str().unwrap().to_owned();
    core.route("GET", &path, FakeReply::ok(run));
    (path, session)
}

/// Refuse every later open of `agent`'s terminal, and give what a pane then says.
fn refuse_remote_terminal(core: &FakeCore, agent: &str) -> &'static str {
    core.withdraw_remote_terminal(agent);
    core.route(
        "POST",
        "/api/terminals/open",
        FakeReply::refused(403, "forbidden", "This terminal is not shared with you."),
    );
    "This terminal is not shared with you."
}

/// Let a minute pass: longer than a shown pane waits between two tries.
pub(super) fn pass_a_minute(vcx: &mut VisualTestContext) {
    for _ in 0..30 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        vcx.run_until_parked();
    }
}

/// Why `pane` does not show its session, if it says so.
pub(super) fn pane_error(
    window: WindowHandle<Browser>,
    vcx: &VisualTestContext,
    pane: &str,
) -> Option<String> {
    window
        .read_with(vcx, |browser, cx| {
            let terminal = browser.terminals[pane].read(cx);
            terminal.error().map(str::to_owned)
        })
        .unwrap()
}

#[gpui::test]
fn remote_run_rechecks_retained_output_on_each_reconnect_and_stops_when_core_refuses(
    cx: &mut TestAppContext,
) {
    let core = FakeCore::start("remote-run");
    route_default_core(&core);
    let mut agents = local_agents_fixture(&core, "busy");
    agents["items"][0]["machine"]["id"] = json!("other-machine");
    core.route("GET", "/api/agents", FakeReply::ok(agents));
    let (path, session) = retained_run(&core);
    core.enable_remote_terminal(&session, "watch", 100, 24, b"FIRST_SCREEN".to_vec());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .agent_target("worker")
            .is_some_and(|a| a.remote_profile.is_some())
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            let target = browser.agent_target("worker").unwrap();
            browser.open_run_view(&target, &session, "Review", window, cx);
        })
        .unwrap();
    wait_for_save(window, &mut vcx);
    let pane = window
        .read_with(&vcx, |browser, _| {
            let leaf = browser.layout.as_ref().unwrap().model().pane().unwrap();
            let saved = leaf.attachment.as_ref().unwrap();
            assert_eq!(saved.remote_profile.as_deref(), Some(core.profile_id()));
            assert_eq!(saved.session, session);
            assert!(saved.source_socket.is_none());
            leaf.id.clone()
        })
        .unwrap();
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");

    let end = |vcx: &mut gpui::VisualTestContext, reason| {
        end_session(window, vcx, &pane, || core.end_remote_terminal(reason));
        let access = window
            .read_with(vcx, |browser, cx| {
                browser.terminals[&pane].read(cx).access()
            })
            .unwrap();
        assert_eq!(access, Some(Access::Watch));
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(4));
        vcx.run_until_parked();
    };
    // No roster lists a run view, which says nothing of its session: the last
    // screen stays until the new one is there.
    core.enable_remote_terminal(&session, "watch", 100, 24, Vec::new());
    end(&mut vcx, "connection_lost");
    wait_until(&mut vcx, window, |browser, cx| {
        let terminal = browser.terminals[&pane].read(cx);
        terminal.error().is_none() && !terminal.is_connecting()
    });
    let shown = terminal_screen_text(window, &vcx, &pane);
    assert!(
        shown.contains("FIRST_SCREEN"),
        "once reconnected: {shown:?}"
    );
    core.repaint_remote_terminal(b"RECONNECTED");
    wait_for_terminal_text(window, &mut vcx, &pane, "RECONNECTED");
    core.enable_remote_terminal(&session, "watch", 100, 24, b"ALLOWED_AGAIN".to_vec());
    end(&mut vcx, "access_ended");
    wait_for_terminal_text(window, &mut vcx, &pane, "ALLOWED_AGAIN");
    let refused = refuse_remote_terminal(&core, &session);
    end(&mut vcx, "access_ended");
    pass_a_minute(&mut vcx);
    assert_eq!(pane_error(window, &vcx, &pane).as_deref(), Some(refused));
    close_browser(window, &mut vcx);
    let requests = core
        .requests()
        .into_iter()
        .map(|r| r.path)
        .filter(|p| p == &path || p == "/api/terminals/open")
        .collect::<Vec<_>>();
    // The first open, two that brought it back, and the one refused.
    assert_eq!(requests, [path.as_str(), "/api/terminals/open"].repeat(4));
}

/// How often `core` was asked to open a terminal.
pub(super) fn terminal_opens(core: &FakeCore) -> usize {
    let asked = core.requests();
    let opens = asked.iter().filter(|r| r.path == "/api/terminals/open");
    opens.count()
}

/// What a home that is too old to say that it is stopping says of itself.
fn old_home() -> FakeReply {
    let home = json!({"id": "home", "name": "home", "home": true, "version": "0.5.5"});
    FakeReply::ok(json!({"machines": [home]}))
}

/// A window at the service of a machine that joined the profile, whose home is
/// another and [old](old_home) one, and its pane with `worker`'s first screen.
pub(super) fn worker_away_from_the_home(
    core: &FakeCore,
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    WindowHandle<Browser>,
    VisualTestContext,
    String,
) {
    let mut profile = core.identity_json();
    profile["home"] = json!(false);
    core.route("GET", "/api/profile", FakeReply::ok(profile));
    route_default_core(core);
    core.route("GET", "/api/status/services", old_home());
    place_worker(core, "other-machine", "busy");
    core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    let (dir, window, mut vcx) = open_bound_browser(core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    core.enable_remote_terminal("worker", "type", 80, 20, b"SECOND_SCREEN".to_vec());
    (dir, window, vcx, pane)
}

pub(super) fn press_open_again(vcx: &mut VisualTestContext) {
    vcx.refresh().unwrap();
    let again = vcx.debug_bounds("reopen-remote").expect("Open again");
    vcx.simulate_click(again.center(), Modifiers::none());
}

/// The machine an agent runs on ends its terminals when it stops, as for an
/// update, and refuses the next opens as if the one that asks had been removed.
/// The home knows better, and its pane goes on trying.
#[gpui::test]
fn a_pane_at_the_home_outlasts_a_restart_of_its_agents_machine(cx: &mut TestAppContext) {
    let core = FakeCore::start("machine-restarts");
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    let before = terminal_opens(&core);

    core.withdraw_remote_terminal("worker");
    core.route(
        "POST",
        "/api/terminals/open",
        FakeReply::refused(403, "machine_removed", "This machine was removed."),
    );
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("access_ended");
    });
    pass_a_minute(&mut vcx);
    assert_eq!(
        pane_error(window, &vcx, &pane).as_deref(),
        Some("The agent's machine is not answering.")
    );
    assert!(terminal_opens(&core) > before + 1, "it goes on trying");

    core.enable_remote_terminal("worker", "type", 80, 20, b"SECOND_SCREEN".to_vec());
    pass_a_minute(&mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    close_browser(window, &mut vcx);
}

/// An old home that is stopping ends every terminal and takes a machine that asks
/// for one then for a machine that was removed from the profile, which costs that
/// machine all its agents. So a pane asks for nothing while the home does not
/// answer, not even when it is shown again.
#[gpui::test]
fn a_pane_away_from_the_home_asks_for_its_terminal_once_the_home_answers(cx: &mut TestAppContext) {
    let core = FakeCore::start("home-stops");
    let (_dir, window, mut vcx, pane) = worker_away_from_the_home(&core, cx);
    let before = terminal_opens(&core);
    for read in ["/api/agents", "/api/status/services"] {
        let away = FakeReply::refused(503, "home_unreachable", "The home cannot be reached.");
        core.route("GET", read, away);
    }
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    pass_a_minute(&mut vcx);
    window
        .update(&mut vcx, |browser, _, cx| {
            // The next frame shows it again.
            browser.terminals[&pane].update(cx, |terminal, cx| terminal.hide(cx));
        })
        .unwrap();
    vcx.refresh().unwrap();
    pass_a_minute(&mut vcx);
    assert_eq!(terminal_opens(&core), before, "while the home is away");
    assert_eq!(
        pane_error(window, &vcx, &pane).as_deref(),
        Some("Cannot reach the profile's home.")
    );

    place_worker(&core, "other-machine", "busy");
    core.route("GET", "/api/status/services", old_home());
    pass_a_minute(&mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    assert_eq!(terminal_opens(&core), before + 1, "once it is back");
    close_browser(window, &mut vcx);
}

/// Away from the home, that its access ended may also mean that the home is
/// stopping. The pane leaves the next open to a person.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_away_from_the_home_waits_for_a_person_after_its_access_ended(cx: &mut TestAppContext) {
    let core = FakeCore::start("access-ended-away");
    let (_dir, window, mut vcx, pane) = worker_away_from_the_home(&core, cx);
    let before = terminal_opens(&core);
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("access_ended");
    });
    pass_a_minute(&mut vcx);
    assert_eq!(terminal_opens(&core), before, "by itself");
    assert_eq!(
        pane_error(window, &vcx, &pane).as_deref(),
        Some(crate::view::remote::ACCESS_ENDED)
    );

    // The agent's program was never over, so its last screen stays until the
    // new one has arrived.
    core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    press_open_again(&mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        let terminal = browser.terminals[&pane].read(cx);
        terminal.error().is_none() && !terminal.is_connecting()
    });
    let shown = terminal_screen_text(window, &vcx, &pane);
    assert!(shown.contains("FIRST_SCREEN"), "once opened: {shown:?}");
    core.repaint_remote_terminal(b"SECOND_SCREEN");
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    assert_eq!(terminal_opens(&core), before + 1);
    close_browser(window, &mut vcx);
}

/// Core says that access ended also when a grant was renewed too late, so the
/// pane asks again. Only a refusal leaves it to a person.
#[gpui::test]
fn an_agents_pane_opens_again_after_its_access_ended_until_core_refuses(cx: &mut TestAppContext) {
    let core = FakeCore::start("access-ended");
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");

    core.enable_remote_terminal("worker", "type", 80, 20, b"SECOND_SCREEN".to_vec());
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("access_ended");
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_secs(4));
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    assert_eq!(pane_error(window, &vcx, &pane), None);

    let before = terminal_opens(&core);
    let refused = refuse_remote_terminal(&core, "worker");
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("access_ended");
    });
    pass_a_minute(&mut vcx);
    assert_eq!(pane_error(window, &vcx, &pane).as_deref(), Some(refused));
    // The roster goes on listing the agent running, which opens nothing.
    let read = |browser: &Browser| browser.active_agents().unwrap().observed_at();
    let last = window.read_with(&vcx, |browser, _| read(browser)).unwrap();
    wait_until(&mut vcx, window, |browser, _| read(browser) > last);
    pass_a_minute(&mut vcx);
    let opens = terminal_opens(&core) - before;
    assert_eq!(opens, 1, "one open, refused, and no other");
    assert_eq!(pane_error(window, &vcx, &pane).as_deref(), Some(refused));
    close_browser(window, &mut vcx);
}

/// A tab with a session of this machine in one pane, and beside it a pane for
/// `worker`, which runs on another machine.
pub(super) struct Beside {
    pub(super) core: FakeCore,
    _tmux: TmuxServer,
    _dir: tempfile::TempDir,
    pub(super) window: WindowHandle<Browser>,
    pub(super) vcx: VisualTestContext,
    local: String,
    pub(super) remote: String,
}

impl Beside {
    /// The local session is shown, the other pane still empty.
    pub(super) fn new(label: &str, cx: &mut TestAppContext) -> Self {
        let tmux = TmuxServer::start().expect("start tmux server");
        start_tmux_session(&tmux, "local-session", "LOCAL_SCREEN");
        let core = FakeCore::start_with_tmux(label, Some(tmux.socket().expect("tmux socket")));
        route_default_core(&core);
        place_worker(&core, "other-machine", "busy");
        let (dir, window, vcx) = open_bound_browser(&core, true, cx);
        let local = window
            .read_with(&vcx, |browser, _| {
                let model = browser.layout.as_ref().unwrap().model();
                model.pane().unwrap().id.clone()
            })
            .unwrap();
        let mut beside = Self {
            core,
            _tmux: tmux,
            _dir: dir,
            window,
            vcx,
            remote: String::new(),
            local: local.clone(),
        };
        beside.attach(&local, "local-session", None);
        wait_for_terminal_text(window, &mut beside.vcx, &local, "LOCAL_SCREEN");
        beside.remote = split_current_pane(window, &mut beside.vcx, Direction::Below, true);
        beside
    }

    fn attach(&mut self, pane: &str, session: &str, remote: Option<String>) {
        self.window
            .update(&mut self.vcx, |browser, window, cx| {
                assert!(browser.attach_into(pane, session, remote, window, cx));
            })
            .unwrap();
        wait_for_save(self.window, &mut self.vcx);
    }

    pub(super) fn attach_worker(&mut self) {
        let (pane, profile) = (self.remote.clone(), self.core.profile_id().to_owned());
        self.attach(&pane, "worker", Some(profile));
    }

    /// The terminals of both panes, each the same for as long as its pane stays.
    pub(super) fn terminals(&self) -> [Option<gpui::EntityId>; 2] {
        self.window
            .read_with(&self.vcx, |browser, _| {
                [&self.local, &self.remote].map(|pane| {
                    let terminal = browser.terminals.get(pane);
                    terminal.map(|terminal| terminal.entity_id())
                })
            })
            .unwrap()
    }

    /// What the status bar says, as when panes were closed.
    pub(super) fn notice(&self) -> Option<String> {
        self.window
            .read_with(&self.vcx, |browser, _| browser.save_notice.clone())
            .unwrap()
    }
}

/// Core on this machine names a new run of itself once it has restarted, as for
/// an update. It serves the same profile, so the remote session it relayed is
/// opened again and no pane of the workspace is closed.
#[gpui::test]
fn a_restart_of_core_closes_no_pane_and_opens_the_remote_one_again(cx: &mut TestAppContext) {
    let mut panes = Beside::new("core-restart", cx);
    let (window, remote) = (panes.window, panes.remote.clone());
    let core = &panes.core;
    core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    panes.attach_worker();
    wait_for_terminal_text(window, &mut panes.vcx, &remote, "FIRST_SCREEN");
    focus_terminal_pane(window, &mut panes.vcx, &remote);
    let before = panes.terminals();

    let core = &panes.core;
    let mut restarted = core.identity_json();
    restarted["instance_id"] = json!("instance-after-the-restart");
    core.route("GET", "/api/profile", FakeReply::ok(restarted));
    core.enable_remote_terminal("worker", "type", 80, 20, b"SECOND_SCREEN".to_vec());
    end_session(window, &mut panes.vcx, &remote, || {
        core.end_remote_terminal("connection_lost");
    });
    let clock = panes.vcx.executor();
    clock.advance_clock(std::time::Duration::from_secs(4));
    wait_until(&mut panes.vcx, window, |browser, cx| {
        browser.terminals.get(&remote).is_none_or(|terminal| {
            let view = terminal.read(cx).terminal_view();
            view.is_some_and(|view| view.read(cx).screen_text().contains("SECOND_SCREEN"))
        })
    });
    assert_eq!(panes.terminals(), before, "the same two panes stay open");
    assert_eq!(panes.notice(), None);
    window
        .update(&mut panes.vcx, |browser, window, cx| {
            let terminal = browser.terminals[&remote].read(cx);
            assert!(terminal.has_focus(window, cx), "the pane keeps the keys");
        })
        .unwrap();
    close_browser(window, &mut panes.vcx);
}

/// Open again asks once more for the one session, also while Core on this
/// machine is down. It gives up no pane that still works.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn open_again_while_core_is_down_closes_no_pane(cx: &mut TestAppContext) {
    let mut panes = Beside::new("core-down", cx);
    let (window, remote) = (panes.window, panes.remote.clone());
    let down = FakeReply::raw(503, "");
    panes.core.route("GET", "/api/profile", down);
    panes.attach_worker();
    wait_until(&mut panes.vcx, window, |browser, cx| {
        let terminal = browser.terminals.get(&remote);
        terminal.is_some_and(|terminal| terminal.read(cx).error().is_some())
    });
    let before = panes.terminals();

    let again = panes.vcx.debug_bounds("reopen-remote").expect("Open again");
    panes.vcx.simulate_click(again.center(), Modifiers::none());
    wait_until(&mut panes.vcx, window, |browser, cx| {
        let terminal = browser.terminals.get(&remote);
        terminal.is_none_or(|terminal| !terminal.read(cx).is_connecting())
    });
    assert_eq!(panes.terminals(), before, "the same two panes stay open");
    assert_eq!(panes.notice(), None);

    // Core is back, and nobody has to click.
    let core = &panes.core;
    core.route("GET", "/api/profile", FakeReply::ok(core.identity_json()));
    core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    let clock = panes.vcx.executor();
    clock.advance_clock(std::time::Duration::from_secs(4));
    wait_for_terminal_text(window, &mut panes.vcx, &remote, "FIRST_SCREEN");
    close_browser(window, &mut panes.vcx);
}

/// What a pane shows, says and sends when its stream ends for `reason` and
/// opens again with no screen yet: its text and what it says of a "z" typed
/// then, and what has arrived once the new screen is there and "y" is typed.
/// With `moved_to`, no open succeeds before the roster lists the agent there,
/// and the roster never knows its state.
fn typed_before_the_new_screen(
    label: &str,
    reason: &str,
    moved_to: Option<&str>,
    cx: &mut TestAppContext,
) -> (String, Option<String>, Vec<String>) {
    let core = FakeCore::start(label);
    route_default_core(&core);
    let state = moved_to.map_or("busy", |_| "unknown");
    place_worker(&core, "other-machine", state);
    core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    focus_terminal_pane(window, &mut vcx, &pane);

    let end = |vcx: &mut VisualTestContext| {
        end_session(window, vcx, &pane, || core.end_remote_terminal(reason));
    };
    if let Some(machine) = moved_to {
        core.withdraw_remote_terminal("worker");
        core.route("POST", "/api/terminals/open", FakeReply::raw(503, ""));
        end(&mut vcx);
        place_worker(&core, machine, state);
        wait_until(&mut vcx, window, |browser, _| {
            let agents = browser.active_agents();
            let listed = agents.and_then(|agents| agents.machine("worker"));
            listed.is_some_and(|listed| listed.id == machine)
        });
    }
    let received = core.enable_remote_terminal("worker", "type", 80, 24, Vec::new());
    if moved_to.is_none() {
        end(&mut vcx);
    }
    vcx.executor()
        .advance_clock(std::time::Duration::from_secs(4));
    wait_until(&mut vcx, window, |browser, cx| {
        let terminal = browser.terminals[&pane].read(cx);
        terminal.error().is_none() && !terminal.is_connecting()
    });
    let shown = terminal_screen_text(window, &vcx, &pane);
    type_terminal_text(&mut vcx, "z");
    let said = window
        .read_with(&vcx, |browser, cx| {
            let view = browser.terminals[&pane].read(cx).terminal_view();
            view.unwrap().read(cx).input_error()
        })
        .unwrap();
    core.repaint_remote_terminal(b"SECOND_SCREEN");
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    assert!(!terminal_screen_text(window, &vcx, &pane).contains("FIRST_SCREEN"));
    focus_terminal_pane(window, &mut vcx, &pane);
    type_terminal_text(&mut vcx, "y");
    wait_until(&mut vcx, window, |_, _| {
        typed(&received).last().is_some_and(|last| last == "y")
    });
    close_browser(window, &mut vcx);
    (shown, said, typed(&received))
}

/// Every input a remote session `received`.
pub(super) fn typed(received: &Mutex<Vec<Value>>) -> Vec<String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let frames = received.lock().unwrap();
    let inputs = frames.iter().filter_map(|frame| frame["data_b64"].as_str());
    inputs
        .map(|data| String::from_utf8(STANDARD.decode(data).unwrap()).unwrap())
        .collect()
}

/// A stream that opens says nothing until the whole screen has been sent again.
/// Until then the pane keeps the last one, and what is typed waits for it.
#[gpui::test]
fn a_reconnected_pane_keeps_its_last_screen_and_its_keys_until_the_new_one(
    cx: &mut TestAppContext,
) {
    let (shown, said, typed) =
        typed_before_the_new_screen("last-screen", "connection_lost", None, cx);
    assert!(
        shown.contains("FIRST_SCREEN"),
        "once reconnected: {shown:?}"
    );
    assert_eq!(said, None, "typed before the new screen");
    assert_eq!(typed, ["z", "y"]);
}

/// The next session is another program: an answer typed to the last one's
/// question must not reach it.
fn takes_no_keys_until_the_next_programs_screen(
    label: &str,
    reason: &str,
    moved_to: Option<&str>,
    cx: &mut TestAppContext,
) {
    let (shown, said, typed) = typed_before_the_new_screen(label, reason, moved_to, cx);
    assert!(!shown.contains("FIRST_SCREEN"), "once opened: {shown:?}");
    assert!(
        said.as_ref()
            .is_some_and(|said| said.contains("was not sent")),
        "typed before the new screen: {said:?}"
    );
    assert_eq!(typed, ["y"]);
}

#[gpui::test]
fn a_pane_whose_agent_exited_takes_no_keys_until_the_next_ones_screen(cx: &mut TestAppContext) {
    takes_no_keys_until_the_next_programs_screen("next-program", "process_exited", None, cx);
}

/// An agent can go from one other machine to a second one while its pane has
/// no session, and the window may never see it stopped.
#[gpui::test]
fn a_pane_whose_agent_moved_while_its_connection_was_lost_takes_no_keys_until_its_screen(
    cx: &mut TestAppContext,
) {
    let third = Some("third-machine");
    takes_no_keys_until_the_next_programs_screen("moved-while-lost", "connection_lost", third, cx);
}

/// Let time pass until `pane` has opened its terminal again.
pub(super) fn wait_for_the_next_open(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    pane: &str,
) {
    let open = |browser: &Browser, cx: &gpui::App| {
        let terminal = browser.terminals[pane].read(cx);
        terminal.error().is_none() && !terminal.is_connecting()
    };
    for _ in 0..30 {
        if window.read_with(vcx, open).unwrap() {
            break;
        }
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        vcx.run_until_parked();
    }
    wait_until(vcx, window, open);
}

/// What reaches the session `pane` has just opened, which has sent no screen
/// yet, when "b" is typed before that and "c" after it.
fn typed_around_the_next_screen(
    core: &FakeCore,
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    pane: &str,
    received: &Mutex<Vec<Value>>,
) -> Vec<String> {
    let view = window
        .read_with(vcx, |browser, cx| {
            browser.terminals[pane].read(cx).terminal_view().unwrap()
        })
        .unwrap();
    type_terminal_text(vcx, "b");
    // Time to be refused. A key that waits for the screen has no answer yet.
    let deadline = Instant::now() + std::time::Duration::from_secs(1);
    while !view.read_with(vcx, |view, _| view.input_answered()) && Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
        vcx.run_until_parked();
    }
    core.repaint_remote_terminal(b"NEXT_SCREEN");
    wait_for_terminal_text(window, vcx, pane, "NEXT_SCREEN");
    type_terminal_text(vcx, "c");
    wait_until(vcx, window, |_, _| {
        typed(received).last().is_some_and(|last| last == "c")
    });
    typed(received)
}

/// A line typed straight through a short loss has lost its beginning. The rest
/// of it, and the Enter behind that, must not reach the agent alone.
#[gpui::test]
fn typing_through_a_loss_reaches_the_agent_only_after_the_new_screen(cx: &mut TestAppContext) {
    let core = FakeCore::start("typed-through");
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    focus_terminal_pane(window, &mut vcx, &pane);
    let away = FakeReply::refused(503, "machine_unreachable", "The machine is away.");
    let away = (away, "The machine is away.");
    lose_the_session(&core, window, &mut vcx, &pane, "connection_lost", away);
    type_terminal_text(&mut vcx, "a");

    let received = core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    wait_for_the_next_open(window, &mut vcx, &pane);
    let typed = typed_around_the_next_screen(&core, window, &mut vcx, &pane, &received);
    assert_eq!(typed, ["c"]);
    close_browser(window, &mut vcx);
}

/// What a note dragged over a terminal says is what letting go of it there does.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_dragged_note_offers_to_be_pasted_only_where_it_will_be(cx: &mut TestAppContext) {
    use crate::desktop::{notes, quick::Quick};
    let core = FakeCore::start("note-hint");
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    focus_terminal_pane(window, &mut vcx, &pane);
    let away = FakeReply::refused(503, "machine_unreachable", "The machine is away.");
    let away = (away, "The machine is away.");
    lose_the_session(&core, window, &mut vcx, &pane, "connection_lost", away);
    // Refused, so what comes next waits for the session's own screen.
    type_terminal_text(&mut vcx, "a");
    let received = core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    wait_for_the_next_open(window, &mut vcx, &pane);
    vcx.refresh().unwrap();
    // A click takes back what is said of the key, not that the next ones wait.
    let view = window
        .read_with(&vcx, |browser, cx| {
            browser.terminals[&pane].read(cx).terminal_view().unwrap()
        })
        .unwrap();
    let grid = view.read_with(&vcx, |view, _| view.grid_bounds_and_cell());
    let over = grid.unwrap().0.origin + point(gpui::px(10.), gpui::px(10.));
    vcx.simulate_click(over, Modifiers::none());
    assert_eq!(view.read_with(&vcx, |view, _| view.message()), None);

    notes::NoteDrag::of_new_note_for_test("", "ship it");
    window
        .update(&mut vcx, |browser, window, cx| {
            notes::NoteDrag::with_image_for_test(&cx.entity());
            browser.open_quick(Quick::Notes, window, cx);
        })
        .unwrap();
    // Drag the note over the terminal and let go: what it says there, and
    // what the terminal says then.
    let drag = |vcx: &mut VisualTestContext, body: &str| {
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        let kept = notes::all_for_test();
        let note = kept.iter().find(|note| note.body == body).unwrap().id;
        let row = vcx.debug_bounds(format!("note-{note}").leak());
        let row = row.expect("the note in the list").center();
        let (left, none) = (MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_down(row, left, none);
        // The first move begins the drag, the next is the first over the pane.
        vcx.simulate_mouse_move(over, left, none);
        vcx.simulate_mouse_move(over, left, none);
        let hint = window
            .read_with(vcx, |browser, cx| {
                assert!(browser.note_dragging(cx), "no note is held");
                let panel = browser.quick_panel_bounds().expect("Notes drawn");
                assert!(!panel.contains(&over), "Notes lies over the terminal");
                browser.note_drop_hint()
            })
            .unwrap();
        vcx.simulate_mouse_up(over, left, none);
        wait_until(vcx, window, |_, cx| view.read(cx).input_answered());
        let said = view.read_with(vcx, |view, _| view.message());
        (hint, said.unwrap_or_default())
    };
    let (held_back, said) = drag(&mut vcx, "ship it");
    assert!(said.contains("was not sent"), "typing held back: {said:?}");
    core.repaint_remote_terminal(b"NEXT_SCREEN");
    wait_for_terminal_text(window, &mut vcx, &pane, "NEXT_SCREEN");
    let (images, said) = drag(&mut vcx, "See [Image #1]");
    assert!(said.contains("Note not pasted"), "with images: {said:?}");
    let (taken, _) = drag(&mut vcx, "ship it");
    wait_until(&mut vcx, window, |_, _| !typed(&received).is_empty());
    assert_eq!(typed(&received), ["ship it"]);

    let elsewhere = ("Drop it on an agent or an input".to_owned(), false);
    let here = ("Release to paste it here".to_owned(), true);
    assert_eq!(
        [held_back, images, taken],
        [elsewhere.clone(), elsewhere, here],
        "typing held back, with images, taken"
    );
    close_browser(window, &mut vcx);
}

/// The same when the beginning waited for a screen that never came, however
/// often the connection is lost before one does.
#[gpui::test]
fn a_key_that_waited_in_vain_keeps_the_next_ones_from_the_agent(cx: &mut TestAppContext) {
    let core = FakeCore::start("waited-in-vain");
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    focus_terminal_pane(window, &mut vcx, &pane);
    let open_again = |vcx: &mut VisualTestContext| {
        let received = core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
        end_session(window, vcx, &pane, || {
            core.end_remote_terminal("connection_lost");
        });
        wait_for_the_next_open(window, vcx, &pane);
        received
    };
    open_again(&mut vcx);
    type_terminal_text(&mut vcx, "a");
    open_again(&mut vcx);
    let received = open_again(&mut vcx);
    let typed = typed_around_the_next_screen(&core, window, &mut vcx, &pane, &received);
    assert_eq!(typed, ["c"]);
    close_browser(window, &mut vcx);
}

/// The message outlives the view it was said in: a pane whose connection is
/// lost has another a moment later.
#[gpui::test]
fn a_half_sent_paste_is_still_said_after_a_reconnect_until_a_click(cx: &mut TestAppContext) {
    let core = FakeCore::start("half-sent");
    route_default_core(&core);
    let mut agents = local_agents_fixture(&core, "busy");
    agents["items"][0]["machine"]["id"] = json!("other-machine");
    core.route("GET", "/api/agents", FakeReply::ok(agents));
    let received = core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .agent_target("worker")
            .is_some_and(|a| a.remote_profile.is_some())
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            let target = browser.agent_target("worker").unwrap();
            browser.go_to_agent_target(&target, window, cx);
        })
        .unwrap();
    wait_for_save(window, &mut vcx);
    let pane = window
        .read_with(&vcx, |browser, _| {
            let model = browser.layout.as_ref().unwrap().model();
            model.pane().unwrap().id.clone()
        })
        .unwrap();
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    focus_terminal_pane(window, &mut vcx, &pane);
    let view = |vcx: &gpui::VisualTestContext| {
        window
            .read_with(vcx, |browser, cx| {
                browser.terminals[&pane].read(cx).terminal_view().unwrap()
            })
            .unwrap()
    };

    // The host reads no further while its frames are locked, so the paste, far
    // larger than a socket buffers, stops part way.
    let mut frames = received.lock().unwrap();
    vcx.write_to_clipboard(ClipboardItem::new_string("x".repeat(8 * 1024 * 1024)));
    vcx.simulate_keystrokes(paste_chord());
    let deadline = Instant::now() + SCENARIO_TIMEOUT;
    while !frames.iter().any(|frame| frame["type"] == "input") {
        drop(frames);
        assert!(Instant::now() < deadline, "the paste did not begin");
        std::thread::sleep(std::time::Duration::from_millis(1));
        frames = received.lock().unwrap();
    }
    // The message crosses each reconnect before the click.
    for screen in ["SECOND_SCREEN", "THIRD_SCREEN"] {
        core.enable_remote_terminal("worker", "type", 80, 20, screen.into());
        end_session(window, &mut vcx, &pane, || {
            core.end_remote_terminal("connection_lost");
        });
        wait_until(&mut vcx, window, |browser, cx| {
            let terminal = browser.terminals[&pane].read(cx);
            let said = terminal.terminal_view().unwrap().read(cx).message();
            said.is_some_and(|said| said.contains("may have arrived"))
        });
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(4));
        wait_for_terminal_text(window, &mut vcx, &pane, screen);
        let said = view(&vcx).read_with(&vcx, |view, _| view.message());
        // Once, also when the kept message is kept again.
        let kept = "may have arrived. Click the terminal to dismiss.";
        assert!(
            said.as_ref().is_some_and(|said| said.ends_with(kept)),
            "after the reconnect the pane says {said:?}"
        );
    }
    drop(frames);

    let view = view(&vcx);
    let bounds = view.read_with(&vcx, |view, _| view.grid_bounds_and_cell().unwrap().0);
    // A file that arrives says nothing of what was typed before it, nor does
    // another that is refused meanwhile.
    let file = dir.path().join("a.txt");
    std::fs::write(&file, b"abc").unwrap();
    let copy = json!({"path": "/copy/a.txt", "bytes": 3, "media_type": "text/plain"});
    let copy = FakeReply::json(201, copy);
    core.route("POST", "/api/agents/worker/files?name=a.txt", copy);
    let position = bounds.center();
    vcx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::none());
    vcx.update(|window, cx| {
        assert!(drop_file(window, cx, position, &file));
        assert!(!drop_file(window, cx, position, &file));
    });
    wait_until(&mut vcx, window, |_, cx| {
        let view = view.read(cx);
        !view.transferring() && view.input_answered()
    });
    let said = view.read_with(&vcx, |view, _| view.message());
    assert!(
        said.as_ref()
            .is_some_and(|said| said.contains("may have arrived")),
        "after the file the pane says {said:?}"
    );
    // One that arrives when the queue is full is said beside it, and so is why
    // a note dropped after it was refused.
    vcx.update(|window, cx| {
        assert!(drop_file(window, cx, position, &file));
        view.update(cx, |view, cx| {
            assert!(view.place_at_pointer("one\ntwo".into(), false, window, cx));
            view.fill_queue();
        });
    });
    wait_until(&mut vcx, window, |_, cx| {
        let view = view.read(cx);
        !view.transferring() && view.input_answered()
    });
    let said = view.read_with(&vcx, |view, _| view.message());
    assert!(
        said.as_ref().is_some_and(|said| {
            said.contains("may have arrived")
                && said.contains("No paths were pasted.")
                && said.contains("The note was not dropped")
        }),
        "after the refused file the pane says {said:?}"
    );
    vcx.simulate_click(bounds.center(), Modifiers::none());
    assert_eq!(view.read_with(&vcx, |view, _| view.message()), None);
    close_browser(window, &mut vcx);
}

/// Lose the session of a pane while a file is on its way to it, do `then` in
/// the same turn, and wait for the next session. What its two views say.
fn lose_a_file(
    name: &str,
    cx: &mut TestAppContext,
    then: impl FnOnce(&mut gpui::Window, &mut gpui::App),
) -> [Option<String>; 2] {
    let core = FakeCore::start(name);
    let (dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    let file = dir.path().join("Shot.png");
    std::fs::write(&file, b"\x89PNG\r\n\x1a\n").unwrap();
    let view = |vcx: &VisualTestContext| {
        window
            .read_with(vcx, |browser, cx| {
                browser.terminals[&pane].read(cx).terminal_view().unwrap()
            })
            .unwrap()
    };
    let lost = view(&vcx);
    let bounds = lost.read_with(&vcx, |view, _| view.grid_bounds_and_cell().unwrap().0);
    let position = bounds.center();

    core.enable_remote_terminal("worker", "type", 80, 20, b"SECOND_SCREEN".to_vec());
    vcx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::none());
    // Within one turn, so that the session ends before the file has arrived.
    vcx.update(|window, cx| {
        assert!(drop_file(window, cx, position, &file));
        core.end_remote_terminal("connection_lost");
        let deadline = Instant::now() + SCENARIO_TIMEOUT;
        while !lost.read(cx).ended() {
            assert!(Instant::now() < deadline, "the session did not end");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        then(window, cx);
    });
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    let said = [lost, view(&vcx)].map(|view| view.read_with(&vcx, |view, _| view.message()));
    close_browser(window, &mut vcx);
    said
}

/// Files go to the session they were dropped on and to no other. The view that
/// would say so is gone once the pane has opened its terminal again.
#[gpui::test]
fn a_file_on_its_way_when_the_connection_is_lost_is_said_not_to_be_pasted(cx: &mut TestAppContext) {
    let [_, said] = lose_a_file("file-lost", cx, |_, _| {});
    assert!(
        said.as_ref()
            .is_some_and(|said| said.contains("No paths were pasted.")),
        "after the reconnect the pane says {said:?}"
    );
}

/// A pane takes no more input while it changes to another view. The next one says
/// only the whole sentence again.
#[gpui::test]
fn a_file_that_arrives_while_a_pane_takes_no_input_is_said_not_to_be_pasted(
    cx: &mut TestAppContext,
) {
    let core = FakeCore::start("file-while-changing");
    let (dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    let file = dir.path().join("a.txt");
    std::fs::write(&file, b"abc").unwrap();
    let copy = json!({"path": "/copy/a.txt", "bytes": 3, "media_type": "text/plain"});
    let copy = FakeReply::json(201, copy);
    core.route("POST", "/api/agents/worker/files?name=a.txt", copy);
    let view = window
        .read_with(&vcx, |browser, cx| {
            browser.terminals[&pane].read(cx).terminal_view().unwrap()
        })
        .unwrap();
    let bounds = view.read_with(&vcx, |view, _| view.grid_bounds_and_cell().unwrap().0);
    let position = bounds.center();
    vcx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::none());
    vcx.update(|window, cx| {
        assert!(drop_file(window, cx, position, &file));
        view.update(cx, |view, _| view.suspend_input());
    });
    wait_until(&mut vcx, window, |_, cx| !view.read(cx).transferring());
    let said = view.read_with(&vcx, |view, _| view.message());
    let whole = "The agent or pane changed. No paths were pasted. Click the terminal to dismiss.";
    assert_eq!(said.as_deref(), Some(whole));
    close_browser(window, &mut vcx);
}

/// The file is given up after the key was refused, and must not hide that.
#[gpui::test]
fn a_key_refused_while_a_file_is_on_its_way_is_said_beside_it(cx: &mut TestAppContext) {
    let said = lose_a_file("file-and-key-lost", cx, |window, cx| {
        window.dispatch_keystroke(gpui::Keystroke::parse("a").unwrap(), cx);
    });
    for (view, said) in ["lost", "next"].into_iter().zip(said) {
        let said = said.unwrap_or_default();
        assert!(
            said.contains("was not sent") && said.contains("No paths were pasted."),
            "the {view} view says {said:?}"
        );
    }
}

/// Let the session of a pane refuse "a", which waited in vain for a slow screen,
/// then drop a file, which Core answers with `answer`, and then type "c". What
/// reached the session, and what the pane said after the file and after "c".
fn a_file_between_two_keys(
    name: &str,
    answer: FakeReply,
    cx: &mut TestAppContext,
) -> (Vec<String>, [Option<String>; 2]) {
    let core = FakeCore::start(name);
    let (dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    focus_terminal_pane(window, &mut vcx, &pane);
    let received = core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    wait_for_the_next_open(window, &mut vcx, &pane);
    let view = window
        .read_with(&vcx, |browser, cx| {
            browser.terminals[&pane].read(cx).terminal_view().unwrap()
        })
        .unwrap();
    type_terminal_text(&mut vcx, "a");
    wait_until(&mut vcx, window, |_, cx| {
        // The screen goes on coming, so the session stays.
        core.print_to_remote_terminal(b"\r");
        view.read(cx).input_error().is_some()
    });
    core.repaint_remote_terminal(b"SECOND_SCREEN");
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");

    let file = dir.path().join("a.txt");
    std::fs::write(&file, b"abc").unwrap();
    core.route("POST", "/api/agents/worker/files?name=a.txt", answer);
    let bounds = view.read_with(&vcx, |view, _| view.grid_bounds_and_cell().unwrap().0);
    let position = bounds.center();
    vcx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::none());
    vcx.update(|window, cx| assert!(drop_file(window, cx, position, &file)));
    wait_until(&mut vcx, window, |_, cx| {
        let view = view.read(cx);
        !view.transferring() && view.input_answered()
    });
    let after_file = view.read_with(&vcx, |view, _| view.message());

    type_terminal_text(&mut vcx, "c");
    wait_until(&mut vcx, window, |_, cx| {
        let arrived = typed(&received).last().is_some_and(|last| last == "c");
        arrived && view.read(cx).input_answered()
    });
    let after_key = view.read_with(&vcx, |view, _| view.message());
    close_browser(window, &mut vcx);
    (typed(&received), [after_file, after_key])
}

/// A key that waited in vain for a slow screen is said until the next input
/// arrives. That is so for a file too, which would else seem to have failed.
#[gpui::test]
fn a_file_that_was_pasted_ends_what_is_said_of_the_key_before_it(cx: &mut TestAppContext) {
    let copy = json!({"path": "/copy/a.txt", "bytes": 3, "media_type": "text/plain"});
    let copy = FakeReply::json(201, copy);
    let (arrived, said) = a_file_between_two_keys("key-then-file", copy, cx);
    assert_eq!(arrived, ["'/copy/a.txt'", "c"]);
    assert_eq!(said, [None, None], "beside the pasted file, then the key");
}

/// A file that failed is no such input: the key is still said, beside the file,
/// and no longer than until the next one arrives.
#[gpui::test]
fn a_file_that_failed_keeps_nothing_of_the_key_before_it(cx: &mut TestAppContext) {
    let refused = FakeReply::refused(409, "conflict", "Machine unreachable.");
    let (arrived, said) = a_file_between_two_keys("key-then-no-file", refused, cx);
    assert_eq!(arrived, ["c"]);
    let file = "a.txt: Machine unreachable. Click the terminal to dismiss.";
    let both = format!("{} {file}", crate::view::remote::NOT_SENT);
    let [after_file, after_key] = said;
    assert_eq!(after_file, Some(both), "after the file");
    assert_eq!(after_key.as_deref(), Some(file), "after the next key");
}

/// A connected terminal takes the keys when Jump goes to it, and when closing
/// another pane leaves it selected.
#[gpui::test]
fn a_connected_terminal_takes_the_keys_once_selected(cx: &mut TestAppContext) {
    use crate::desktop::Create;
    let core = FakeCore::start("keys-selected");
    route_default_core(&core);
    let mut agents = local_agents_fixture(&core, "busy");
    agents["items"][0]["machine"]["id"] = json!("other-machine");
    core.route("GET", "/api/agents", FakeReply::ok(agents));
    let (_, session) = retained_run(&core);
    core.enable_remote_terminal(&session, "watch", 100, 24, b"FIRST_SCREEN".to_vec());
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .agent_target("worker")
            .is_some_and(|a| a.remote_profile.is_some())
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            let target = browser.agent_target("worker").unwrap();
            browser.open_run_view(&target, &session, "Review", window, cx);
        })
        .unwrap();
    wait_for_save(window, &mut vcx);
    let selected = |vcx: &gpui::VisualTestContext| {
        window
            .read_with(vcx, |browser, _| {
                let model = browser.layout.as_ref().unwrap().model();
                (
                    model.tab().unwrap().id.clone(),
                    model.pane().unwrap().id.clone(),
                )
            })
            .unwrap()
    };
    let (tab, pane) = selected(&vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    let has_keys = |vcx: &mut gpui::VisualTestContext| {
        vcx.refresh().unwrap();
        vcx.run_until_parked();
        window
            .update(vcx, |browser, window, cx| {
                browser.terminals[&pane].read(cx).has_focus(window, cx)
            })
            .unwrap()
    };
    let create = |vcx: &mut gpui::VisualTestContext, what| {
        window
            .update(vcx, |browser, window, cx| browser.create(what, window, cx))
            .unwrap();
        wait_for_save(window, vcx);
    };

    // Closing the pane beside it.
    create(
        &mut vcx,
        Create::Split(agent_interface_model::Direction::Below),
    );
    assert!(!has_keys(&mut vcx));
    window
        .update(&mut vcx, |browser, window, cx| {
            // Past the check for a running command, which needs tmux.
            let origin = browser.selected_navigation_origin().unwrap();
            let model = browser.layout.as_ref().unwrap().model();
            let (tab, pane) = (
                model.tab().unwrap().id.clone(),
                model.pane().unwrap().clone(),
            );
            let closed = browser.close_pane_for(&origin, &tab, &pane).unwrap();
            browser.save_edit(closed, window, cx);
        })
        .unwrap();
    wait_for_save(window, &mut vcx);
    assert_eq!(selected(&vcx), (tab.clone(), pane.clone()));
    assert!(has_keys(&mut vcx), "pane close");

    // Jump, from another tab.
    create(&mut vcx, Create::Tab);
    assert!(!has_keys(&mut vcx));
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_jump(Default::default(), window, cx)
        })
        .unwrap();
    vcx.refresh().unwrap();
    vcx.simulate_input("Review");
    vcx.refresh().unwrap();
    vcx.simulate_keystrokes("enter");
    assert_eq!(selected(&vcx).0, tab);
    assert!(has_keys(&mut vcx), "Jump");

    // Jump already focused before Connected keeps the keys.
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_jump(Default::default(), window, cx);
            browser.terminal_to_focus = Some(pane.clone());
            browser.terminals[&pane].update(cx, |_, cx| {
                cx.emit(crate::desktop::terminal::Connected);
            });
        })
        .unwrap();
    vcx.refresh().unwrap();
    vcx.run_until_parked();
    assert!(
        window
            .update(&mut vcx, |browser, window, cx| {
                browser
                    .jump
                    .as_ref()
                    .is_some_and(|jump| jump.field.read(cx).focus.is_focused(window))
                    && browser.terminal_to_focus.is_none()
            })
            .unwrap(),
        "Jump keeps focus across Connected"
    );

    // So does the banner's code, typed since the terminal was asked for.
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.jump = None;
            let code = gpui::AppContext::new(cx, |cx| {
                crate::desktop::name::NameField::new("", window, cx)
            });
            browser.pro_code = Some(code.clone());
            browser.terminal_to_focus = Some(pane.clone());
            browser.terminals[&pane].update(cx, |_, cx| {
                cx.emit(crate::desktop::terminal::Connected);
            });
            cx.defer_in(window, move |browser, window, cx| {
                assert!(code.read(cx).focus.is_focused(window), "banner's code");
                assert!(browser.terminal_to_focus.is_none());
            });
        })
        .unwrap();
    vcx.run_until_parked();

    // New profile hiding the pane keeps focus_selected and give_keys_back off
    // the underlying terminal.
    let client = crate::profiles::Client::for_test(
        "/usr/bin/false".into(),
        dir.path().to_owned(),
        Vec::new(),
    );
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.profile_client = Some(Ok(client));
            browser.open_profile_flow(String::new(), window, cx);
            assert!(browser.profile_flow_here(cx));
            assert!(!browser.focus_selected(window, cx));
            assert!(!browser.terminals[&pane].read(cx).has_focus(window, cx));
            let flow_focus = cx.focus_handle();
            browser.terminal_to_focus = Some(pane.clone());
            browser.focus_before_overlay = Some((flow_focus.downgrade(), Some(pane.clone())));
            browser.give_keys_back(window, cx);
            assert!(!browser.terminals[&pane].read(cx).has_focus(window, cx));
        })
        .unwrap();
    close_browser(window, &mut vcx);
}

#[test]
fn remote_run_refuses_typing_and_never_opens_an_expired_view() {
    let core = FakeCore::start("run-expiry");
    let (path, session) = retained_run(&core);
    let connection = core.connection();
    let refused = || {
        connection
            .open_terminal(&session, None, None)
            .err()
            .expect("must refuse")
    };
    for (code, transient) in [("machine_unreachable", true), ("unavailable", false)] {
        core.route(
            "POST",
            "/api/terminals/open",
            FakeReply::json(
                503,
                json!({
                    "detail": {"code": code, "message": "cannot open"}
                }),
            ),
        );
        assert_eq!(
            refused().kind() == std::io::ErrorKind::HostUnreachable,
            transient
        );
    }
    core.enable_remote_terminal(&session, "type", 80, 24, Vec::new());
    assert_eq!(refused().kind(), std::io::ErrorKind::InvalidData);
    use std::io::ErrorKind;
    for (status, kind) in [
        (503, ErrorKind::HostUnreachable),
        (403, ErrorKind::Other),
        (500, ErrorKind::Other),
        (200, ErrorKind::InvalidData),
    ] {
        let before = core.request_cursor();
        core.route("GET", &path, FakeReply::json(status, json!({})));
        assert_eq!(refused().kind(), kind, "run lookup returned {status}");
        assert_eq!(core.requests().len(), before + 1);
    }
    let before = core.request_cursor();
    core.route("GET", &path, FakeReply::json(404, json!({})));
    assert_eq!(refused().to_string(), "This run's view has ended.");
    assert_eq!(core.requests().len(), before + 1);
}

/// Scenario 8:
/// Open a remote-machine agent in Browser whose `FakeCore`
/// `POST /api/terminals/open` upgrades to `agent-interface-terminal-v1` with
/// `access = "watch"` -> verify watch-only status, verify `TerminalView`
/// drag-selection/copy and scroll work, and verify keyboard typing/paste
/// surface the watch-only refusal and send zero input frames to `FakeCore`.
#[gpui::test]
fn watch_only_remote_terminal_allows_selection_and_scroll_without_input(cx: &mut TestAppContext) {
    let tmux_dir = tempfile::tempdir().expect("dummy tmux socket dir");
    let tmux_socket = tmux_dir.path().join("tmux.sock");

    let core = FakeCore::start_with_tmux("bt-remote", Some(tmux_socket));
    route_default_core(&core);

    let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).expect("parse agents fixture");
    let remote_agent = agents["items"][0].clone();
    let mut remote_worker = remote_agent;
    remote_worker["name"] = json!("remote-worker");
    remote_worker["session"] = json!("remote-worker");
    remote_worker["state"] = json!("busy");
    remote_worker["machine"] = json!({
        "id": "machine-remote-box",
        "name": "build-box",
    });
    agents["items"] = json!([remote_worker]);
    core.route("GET", "/api/agents", FakeReply::ok(agents));

    // Enable remote mouse reporting (DECSET 1000 + 1006) AND produce > 40 lines
    // so drag-selection/copy and scroll prove watch-only local override even when
    // the remote program requests mouse reporting, with real scrollback history.
    let mut initial_output = String::from("\x1b[?1000h\x1b[?1006h");
    for line in 1..=45 {
        initial_output.push_str(&format!("WATCH_LINE_{line:02}_CONTENT\r\n"));
    }
    let received_frames = core.enable_remote_terminal(
        "remote-worker",
        "watch",
        80,
        20,
        initial_output.into_bytes(),
    );

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);

    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().is_some_and(|agents| {
            agents
                .names()
                .is_some_and(|names| names.iter().any(|n| n == "remote-worker"))
        })
    });

    // Open the remote agent in Browser (creates a remote-profile attachment).
    window
        .update(&mut vcx, |browser, window, cx| {
            let target = browser
                .agent_target("remote-worker")
                .expect("remote-worker target");
            assert_eq!(
                target.remote_profile.as_deref(),
                Some(core.profile_id()),
                "remote machine agent must resolve to remote_profile target"
            );
            browser.go_to_agent_target(&target, window, cx);
        })
        .expect("open remote-worker");
    wait_for_save(window, &mut vcx);

    let pane_id = window
        .read_with(&vcx, |browser, _| {
            browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .unwrap()
                .id
                .clone()
        })
        .expect("read remote pane id");

    // Wait for the upgraded watch-only stream to connect and render its output.
    wait_for_terminal_text(window, &mut vcx, &pane_id, "WATCH_LINE_45_CONTENT");
    window
        .read_with(&vcx, |browser, cx| {
            let live = browser
                .terminals
                .get(&pane_id)
                .expect("remote LiveTerminal")
                .read(cx);
            assert_eq!(
                live.access(),
                Some(Access::Watch),
                "remote terminal must report Watch-only access"
            );
        })
        .expect("verify watch-only access");

    // Verify drag-selection and copy on TerminalView put selected text on the clipboard.
    vcx.write_to_clipboard(ClipboardItem::new_string(String::new()));
    let (bounds, cell, target_row) = window
        .read_with(&vcx, |browser, cx| {
            let view = browser
                .terminals
                .get(&pane_id)
                .unwrap()
                .read(cx)
                .terminal_view()
                .unwrap();
            let v = view.read(cx);
            let (bounds, cell) = v.grid_bounds_and_cell().expect("painted terminal bounds");
            let text = v.screen_text();
            let row = text
                .lines()
                .position(|line| line.contains("WATCH_LINE_45_CONTENT"))
                .expect("visible line 45");
            (bounds, cell, row)
        })
        .expect("compute drag selection geometry");

    let y = bounds.origin.y + cell.height * (target_row as f32 + 0.5);
    let drag_start = point(bounds.origin.x + cell.width * 0.2, y);
    let drag_end = point(bounds.origin.x + cell.width * 12.8, y);

    vcx.simulate_mouse_down(drag_start, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(drag_end, Some(MouseButton::Left), Modifiers::none());
    vcx.simulate_mouse_up(drag_end, MouseButton::Left, Modifiers::none());
    vcx.refresh().expect("draw drag selection");

    vcx.simulate_keystrokes(copy_chord());
    vcx.run_until_parked();
    let copied = vcx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert!(
        copied.contains("WATCH_LINE_45"),
        "drag-selection + copy must work on watch-only remote terminal; clipboard={copied:?}"
    );

    // Verify scrolling into scrollback history works on TerminalView.
    let top_before = window
        .read_with(&vcx, |browser, cx| {
            browser
                .terminals
                .get(&pane_id)
                .unwrap()
                .read(cx)
                .terminal_view()
                .unwrap()
                .read(cx)
                .screen_top()
                .expect("initial screen top")
        })
        .expect("read initial top");
    let inside_grid = point(
        bounds.origin.x + cell.width * 5.0,
        bounds.origin.y + cell.height * 5.0,
    );
    vcx.simulate_event(ScrollWheelEvent {
        position: inside_grid,
        delta: ScrollDelta::Lines(point(0.0, 10.0)),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
    });
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .terminals
            .get(&pane_id)
            .and_then(|t| t.read(cx).terminal_view())
            .and_then(|v| v.read(cx).screen_top())
            .is_some_and(|top| top < top_before)
    });

    // Attempt keyboard typing first -> fence through TerminalView's input worker
    // until watch-only rejection surfaces.
    focus_terminal_pane(window, &mut vcx, &pane_id);
    type_terminal_text(&mut vcx, "WATCH_BLOCKED_KEYS");
    vcx.simulate_keystrokes("enter");
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .terminals
            .get(&pane_id)
            .and_then(|t| t.read(cx).terminal_view())
            .is_some_and(|view| {
                view.read(cx)
                    .input_error()
                    .is_some_and(|msg| msg.to_ascii_lowercase().contains("watch-only"))
            })
    });

    // Clear `input_error` via a valid watch-only wheel scroll through the exact
    // same ordered input worker so the subsequent paste rejection is causally
    // distinct from the keystroke rejection.
    vcx.simulate_event(ScrollWheelEvent {
        position: inside_grid,
        delta: ScrollDelta::Lines(point(0.0, -2.0)),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
    });
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .terminals
            .get(&pane_id)
            .and_then(|t| t.read(cx).terminal_view())
            .is_some_and(|view| view.read(cx).input_error().is_none())
    });

    // Now attempt paste while watch-only -> fence through the input worker until
    // watch-only rejection surfaces again.
    vcx.write_to_clipboard(ClipboardItem::new_string("WATCH_BLOCKED_PASTE".into()));
    vcx.simulate_keystrokes(paste_chord());
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .terminals
            .get(&pane_id)
            .and_then(|t| t.read(cx).terminal_view())
            .is_some_and(|view| {
                view.read(cx)
                    .input_error()
                    .is_some_and(|msg| msg.to_ascii_lowercase().contains("watch-only"))
            })
    });

    let file = dir.path().join("watch.txt");
    std::fs::write(&file, b"watch only").unwrap();
    vcx.simulate_mouse_move(inside_grid, Some(MouseButton::Left), Modifiers::none());
    vcx.update(|w, cx| assert!(!drop_file(w, cx, inside_grid, &file)));
    vcx.write_to_clipboard(ClipboardItem {
        entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
            [file].into_iter().collect(),
        ))],
    });
    vcx.simulate_keystrokes(paste_chord());
    vcx.run_until_parked();
    window
        .read_with(&vcx, |b, cx| {
            let view = b.terminals[&pane_id].read(cx).terminal_view().unwrap();
            assert!(
                view.read(cx)
                    .input_error()
                    .unwrap()
                    .contains("Files cannot be pasted")
            );
        })
        .unwrap();
    assert!(!core.requests().iter().any(|r| r.path.contains("/files?")));

    // Switch to the first tab (hiding the remote pane, which sends `pause` on
    // the remote stream) and wait until FakeCore's reader records `pause`,
    // fencing any bytes on the ordered Unix socket before checking zero inputs.
    window
        .update(&mut vcx, |browser, _, cx| {
            let first_tab = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .workspace()
                .unwrap()
                .tabs[0]
                .id
                .clone();
            assert!(
                browser
                    .layout
                    .as_mut()
                    .unwrap()
                    .navigate_mut(|m| m.choose_tab(&first_tab))
            );
            cx.notify();
        })
        .expect("hide remote pane to flush control stream");
    wait_until(&mut vcx, window, |_, _| {
        received_frames
            .lock()
            .unwrap()
            .iter()
            .any(|f| f["type"] == "pause")
    });

    let frames = received_frames.lock().unwrap().clone();
    assert!(
        frames.iter().all(|f| f["type"] != "input"),
        "watch-only terminal must send zero input frames; received: {frames:?}"
    );

    close_browser(window, &mut vcx);
    drop(core);
    drop(tmux_dir);
    drop(dir);
}

/// Search for the running swarm `name` in the selected empty pane's chooser and
/// press Enter (emits real NewPaneEvent::Swarm -> Browser::open_swarm_tab).
pub(super) fn choose_swarm(window: WindowHandle<Browser>, vcx: &mut VisualTestContext, name: &str) {
    let pane = window
        .read_with(vcx, |browser, _| {
            let model = browser.layout.as_ref().unwrap().model();
            model.pane().unwrap().id.clone()
        })
        .expect("empty pane id");
    // Wait for real roster poll to load the running swarm and mount the empty-pane chooser.
    wait_until(vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.swarms().iter().any(|s| s.name == name))
            && browser.new_panes.contains_key(&pane)
    });
    let chooser = window
        .read_with(vcx, |browser, _| browser.new_panes[&pane].0.clone())
        .expect("empty pane chooser entity");
    chooser.update_in(vcx, |chooser, window, cx| {
        chooser.focus_search_for_test(window, cx);
    });
    vcx.refresh().expect("draw focused chooser");
    vcx.simulate_input(name);
    wait_until(vcx, window, |_, cx| chooser.read(cx).offers_swarm(name));
    vcx.simulate_keystrokes("enter");
    wait_for_save(window, vcx);
}

/// Serve the running `research` swarm, its agents and `worker` outside it.
/// Those in `remote` are on another machine and stream `<name>_LIVE`.
pub(super) fn route_research_swarm(core: &FakeCore, remote: &[&str]) {
    let fixture: Value = serde_json::from_str(AGENTS_FIXTURE).expect("parse agents fixture");
    let agents = [
        "builder",
        "research-coordinator",
        "research-coder",
        "worker",
    ]
    .map(|name| {
        let mut entry = fixture["items"][0].clone();
        entry["name"] = json!(name);
        entry["registration_id"] = json!(format!("{name}-registration"));
        entry["session"] = json!(name);
        entry["state"] = json!("busy");
        entry["machine"]["id"] = if remote.contains(&name) {
            core.enable_remote_terminal(name, "watch", 80, 24, format!("{name}_LIVE").into());
            json!("other-machine")
        } else {
            json!(core.connection().identity().installation_id)
        };
        entry
    });
    core.route(
        "GET",
        "/api/agents",
        FakeReply::ok(json!({ "items": agents })),
    );
    core.route("GET", "/api/swarms", FakeReply::raw(200, SWARMS_FIXTURE));
}

fn saved_research_tabs(dir: &std::path::Path) -> Vec<Tab> {
    let mut tabs = reload_layout(dir).workspace().unwrap().tabs.clone();
    tabs.retain(|tab| tab.name == "research");
    tabs
}

fn local_attachment(session: &str, socket: &std::path::Path) -> Attachment {
    Attachment {
        remote_profile: None,
        session: session.into(),
        source_socket: Some(socket.to_str().unwrap().into()),
    }
}

fn remote_attachment(session: &str, core: &FakeCore) -> Attachment {
    Attachment {
        remote_profile: Some(core.profile_id().into()),
        session: session.into(),
        source_socket: None,
    }
}

/// Wait until each of the swarm's panes in `tab` shows its own agent's output,
/// all of them at the same time.
fn wait_for_swarm_output(window: WindowHandle<Browser>, vcx: &mut VisualTestContext, tab: &Tab) {
    let panes: Vec<(String, String)> = tab
        .tree
        .leaves()
        .into_iter()
        .map(|leaf| (leaf.id.clone(), &leaf.attachment.as_ref().unwrap().session))
        .filter(|(_, session)| *session != "worker")
        .map(|(pane, session)| (pane, format!("{session}_LIVE")))
        .collect();
    assert_eq!(panes.len(), 3);
    for (pane, text) in &panes {
        wait_for_terminal_text(window, vcx, pane, text);
    }
    for (pane, text) in &panes {
        let shown = terminal_screen_text(window, vcx, pane);
        assert!(shown.contains(text), "{text} is gone from {shown:?}");
    }
}

/// Scenario 9:
/// Choose a running swarm from the empty-pane chooser (`NewPaneEvent::Swarm`) ->
/// Browser tiles initiator and members on real tmux in a saved tab (persisted to
/// `layouts.db`, live output visible); then remove the swarm from `FakeCore`'s
/// next roster read and verify the swarm tab auto-closes.
#[gpui::test]
fn swarm_opened_from_chooser_tiles_members_then_auto_closes_when_finished(cx: &mut TestAppContext) {
    let swarms_json: Value = serde_json::from_str(SWARMS_FIXTURE).expect("parse swarms fixture");
    let swarm = &swarms_json["items"][0];
    let swarm_name = swarm["name"].as_str().unwrap().to_owned();
    let initiator = swarm["initiator"].as_str().unwrap().to_owned();
    let members: Vec<String> = swarm["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap().to_owned())
        .collect();

    let tmux = TmuxServer::start().expect("start tmux server for swarm");
    start_tmux_session(&tmux, &initiator, "INIT_LIVE");
    for (idx, member) in members.iter().enumerate() {
        start_tmux_session(&tmux, member, &format!("MEM_{idx}_LIVE"));
    }
    let tmux_socket = tmux.socket().expect("tmux socket");

    let core = FakeCore::start_with_tmux("bt-swarm", Some(tmux_socket));
    route_default_core(&core);

    let local_machine_id = core.connection().identity().installation_id.clone();
    let base_agents: Value = serde_json::from_str(AGENTS_FIXTURE).expect("parse agents fixture");
    let template = base_agents["items"][0].clone();
    let mut agent_items = Vec::new();
    for name in std::iter::once(initiator.as_str()).chain(members.iter().map(String::as_str)) {
        let mut entry = template.clone();
        entry["name"] = json!(name);
        entry["session"] = json!(name);
        entry["state"] = json!("busy");
        entry["machine"]["id"] = json!(local_machine_id);
        agent_items.push(entry);
    }
    core.route(
        "GET",
        "/api/agents",
        FakeReply::ok(json!({ "items": agent_items })),
    );
    core.route("GET", "/api/swarms", FakeReply::raw(200, SWARMS_FIXTURE));

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);

    choose_swarm(window, &mut vcx, &swarm_name);

    // Verify saved tab persisted to layouts.db with initiator + all members tiled.
    let saved = reload_layout(dir.path());
    let swarm_tab = saved
        .workspace()
        .unwrap()
        .tabs
        .iter()
        .find(|tab| tab.name == swarm_name)
        .expect("swarm tab persisted to layouts.db");
    let expected_sessions = 1 + members.len();
    assert_eq!(
        swarm_tab.tree.leaf_count(),
        expected_sessions,
        "swarm tab must tile initiator and all members"
    );

    // Verify live tmux output is visible for initiator and every member pane.
    for leaf in swarm_tab.tree.leaves() {
        let session = &leaf
            .attachment
            .as_ref()
            .expect("swarm pane attachment")
            .session;
        let expected_banner = if session == &initiator {
            "INIT_LIVE".to_owned()
        } else {
            let idx = members
                .iter()
                .position(|m| m == session)
                .expect("member session in swarm");
            format!("MEM_{idx}_LIVE")
        };
        wait_for_terminal_text(window, &mut vcx, &leaf.id, &expected_banner);
    }

    // Remove the swarm from FakeCore's next roster read and verify auto-close.
    core.route("GET", "/api/swarms", FakeReply::ok(json!({ "items": [] })));

    let deadline = Instant::now() + SCENARIO_TIMEOUT;
    loop {
        vcx.run_until_parked();
        let _ = vcx.refresh();
        let gone = window
            .read_with(&vcx, |browser, _| {
                !browser.saving
                    && browser
                        .layout
                        .as_ref()
                        .and_then(|l| l.model().workspace())
                        .is_some_and(|space| !space.tabs.iter().any(|t| t.name == swarm_name))
            })
            .unwrap();
        if gone {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "swarm tab {swarm_name:?} did not auto-close after swarm vanished from roster"
        );
        std::thread::yield_now();
    }

    // Verify auto-close persisted to layouts.db as well.
    let after_close = reload_layout(dir.path());
    assert!(
        !after_close
            .workspace()
            .unwrap()
            .tabs
            .iter()
            .any(|t| t.name == swarm_name),
        "finished swarm tab must be removed from layouts.db"
    );

    close_browser(window, &mut vcx);
    drop(core);
    drop(tmux);
    drop(dir);
}

/// A swarm whose members run on another machine opens each pane through its own
/// agent's machine, and its tab closes when the swarm finishes. A tab of that
/// name showing the same session names on an unrelated tmux server stays.
#[gpui::test]
fn swarm_on_another_machine_streams_every_pane_then_auto_closes(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start tmux server for initiator");
    start_tmux_session(&tmux, "builder", "builder_LIVE");
    let tmux_socket = tmux.socket().expect("tmux socket");
    let core = FakeCore::start_with_tmux("bt-swarm-far", Some(tmux_socket.clone()));
    route_default_core(&core);
    route_research_swarm(&core, &["research-coordinator", "research-coder"]);
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    choose_swarm(window, &mut vcx, "research");

    let tabs = saved_research_tabs(dir.path());
    assert_eq!(tabs.len(), 1);
    let attachments: Vec<Attachment> = tabs[0]
        .tree
        .leaves()
        .into_iter()
        .map(|leaf| leaf.attachment.clone().unwrap())
        .collect();
    assert_eq!(
        attachments,
        [
            local_attachment("builder", &tmux_socket),
            remote_attachment("research-coordinator", &core),
            remote_attachment("research-coder", &core),
        ],
        "each pane opens through its own agent's machine"
    );
    wait_for_swarm_output(window, &mut vcx, &tabs[0]);

    // Added only now, so the click above could not have shown it instead.
    let unrelated = dir.path().join("unrelated.sock");
    window
        .update(&mut vcx, |browser, window, cx| {
            let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
            assert!(proposed.add_group_tab(
                "research".into(),
                local_attachment("builder", &unrelated),
                vec![
                    local_attachment("research-coordinator", &unrelated),
                    local_attachment("research-coder", &unrelated),
                ],
                "/".into(),
            ));
            browser.save_edit((base, proposed), window, cx);
        })
        .expect("add the unrelated tab");
    wait_for_save(window, &mut vcx);
    let mut tabs = saved_research_tabs(dir.path());
    assert_eq!(tabs.len(), 2);

    core.route("GET", "/api/swarms", FakeReply::ok(json!({ "items": [] })));
    let finished = tabs.remove(0).id;
    wait_until(&mut vcx, window, |browser, _| {
        let model = browser.layout.as_ref().unwrap().model();
        let mut tabs = model.workspace().unwrap().tabs.iter();
        !browser.saving && tabs.all(|tab| tab.id != finished)
    });
    assert_eq!(saved_research_tabs(dir.path()), tabs);

    close_browser(window, &mut vcx);
}

/// A saved swarm tab that holds its remote agents as local sessions is put
/// right in place by the roster, with no click, and choosing the swarm then
/// shows that tab.
#[gpui::test]
fn a_saved_swarm_tabs_local_panes_follow_their_remote_agents(cx: &mut TestAppContext) {
    let core = FakeCore::start("bt-swarm-repair");
    route_default_core(&core);
    route_research_swarm(
        &core,
        &[
            "builder",
            "research-coordinator",
            "research-coder",
            "worker",
        ],
    );
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let connection = core.connection();
    let local = |session: &str| local_attachment(session, connection.tmux_socket());
    window
        .update(&mut vcx, |browser, window, cx| {
            let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
            assert!(proposed.add_group_tab(
                "research".into(),
                local("builder"),
                vec![
                    local("research-coordinator"),
                    // As saved with no server named: the workspace's own.
                    Attachment {
                        source_socket: None,
                        ..local("research-coder")
                    },
                ],
                "/".into(),
            ));
            assert!(proposed.split(Direction::Below, "/".into(), true));
            assert!(proposed.attach(Some(local("worker"))));
            let tab = proposed.tab().unwrap().id.clone();
            assert!(proposed.set_tab_pinned(&tab, true));
            browser.save_edit((base, proposed), window, cx);
        })
        .expect("save the wrong tab");
    wait_for_save(window, &mut vcx);
    let before = saved_research_tabs(dir.path()).remove(0);
    let focus = |vcx: &VisualTestContext| {
        window
            .read_with(vcx, |browser, _| {
                let space = browser.layout.as_ref().unwrap().model().workspace();
                let mut tabs = space.unwrap().tabs.iter();
                let tab = tabs.find(|tab| tab.id == before.id).unwrap();
                tab.focus.clone()
            })
            .unwrap()
    };
    let focused = focus(&vcx);

    wait_until(&mut vcx, window, |browser, _| {
        let space = browser.layout.as_ref().unwrap().model().workspace();
        let mut leaves = space.unwrap().tabs.iter().flat_map(|tab| tab.tree.leaves());
        !browser.saving
            && leaves.all(|leaf| {
                let saved = leaf.attachment.as_ref();
                saved.is_none_or(|saved| saved.remote_profile.is_some())
            })
    });
    choose_swarm(window, &mut vcx, "research");

    let tabs = saved_research_tabs(dir.path());
    assert_eq!(tabs.len(), 1);
    assert_eq!((&tabs[0].id, tabs[0].pinned), (&before.id, true));
    let panes = |tab: &Tab| -> Vec<(String, Attachment)> {
        tab.tree
            .leaves()
            .into_iter()
            .map(|leaf| (leaf.id.clone(), leaf.attachment.clone().unwrap()))
            .collect()
    };
    let mut expected = panes(&before);
    for (_, attachment) in &mut expected {
        *attachment = remote_attachment(&attachment.session, &core);
    }
    assert_eq!(panes(&tabs[0]), expected, "each pane keeps its place");
    assert_eq!(focus(&vcx), focused);
    window
        .read_with(&vcx, |browser, _| {
            let model = browser.layout.as_ref().unwrap().model();
            assert_eq!(model.tab().unwrap().id, before.id);
        })
        .unwrap();
    wait_for_swarm_output(window, &mut vcx, &tabs[0]);

    close_browser(window, &mut vcx);
}

/// A local agent's sidebar row opens its session in a new tab named after it
/// when no pane shows it, and attaching an agent from an empty pane's chooser
/// leaves the keys in that pane.
#[gpui::test]
fn local_agent_row_opens_new_tab_and_chooser_attach_keeps_keys(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start tmux server");
    start_tmux_session(&tmux, "worker", "WORKER_READY");
    start_tmux_session(&tmux, "reviewer", "REVIEWER_READY");
    let tmux_socket = tmux.socket().expect("tmux socket");
    let core = FakeCore::start_with_tmux("local-nav", Some(tmux_socket.clone()));
    route_default_core(&core);
    let mut agents = local_agents_fixture(&core, "busy");
    agents["items"][1]["state"] = json!("idle");
    core.route("GET", "/api/agents", FakeReply::ok(agents));
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().is_some_and(|agents| {
            agents
                .names()
                .is_some_and(|names| names.iter().any(|n| n == "reviewer"))
        })
    });

    let pane_id = window
        .update(&mut vcx, |browser, window, cx| {
            let pane_id = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .unwrap()
                .id
                .clone();
            assert!(browser.attach_into(&pane_id, "worker", None, window, cx));
            pane_id
        })
        .expect("attach worker");
    wait_for_save(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane_id, "WORKER_READY");
    wait_for_sh_prompt_ready(window, &mut vcx, &pane_id);
    // Typed without clicking the pane first.
    type_terminal_command(&mut vcx, "printf 'TYPED_%s\\n' UNCLICKED");
    wait_for_terminal_text(window, &mut vcx, &pane_id, "TYPED_UNCLICKED");

    window
        .update(&mut vcx, |browser, window, cx| {
            let target = browser.agent_target("reviewer").expect("reviewer target");
            browser.go_to_agent_target(&target, window, cx);
            assert_eq!(browser.save_notice, None);
        })
        .expect("go to reviewer");
    wait_for_save(window, &mut vcx);
    let persisted = reload_layout(dir.path());
    let tab = persisted
        .workspace()
        .and_then(|space| space.tabs.iter().find(|tab| tab.name == "reviewer"))
        .expect("a tab named after reviewer");
    let attachment = tab.tree.leaves()[0]
        .attachment
        .clone()
        .expect("reviewer attached");
    assert_eq!(attachment.session, "reviewer");
    assert_eq!(attachment.remote_profile, None);
    assert_eq!(attachment.source_socket.as_deref(), tmux_socket.to_str());

    close_browser(window, &mut vcx);
    drop(core);
    drop(tmux);
    drop(dir);
}

/// Scenario 10 (includes former #7):
/// Bound Browser reads agents from `FakeCore`, lists them in the sidebar,
/// opens a local agent's live tmux session (persisting attachment to `layouts.db`),
/// then switches `FakeCore` to HTTP 500 mid-session -> sidebar surfaces
/// unavailable/not-answering instead of stale-as-current while typing a new
/// command in the local terminal executes and renders on screen.
#[gpui::test]
fn core_5xx_mid_session_surfaces_unavailable_while_local_terminal_works(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start tmux server");
    start_tmux_session(&tmux, "worker", "BEFORE_OUTAGE_101");
    let tmux_socket = tmux.socket().expect("tmux socket");

    let core = FakeCore::start_with_tmux("bt-5xx", Some(tmux_socket));
    route_default_core(&core);
    core.route(
        "GET",
        "/api/agents",
        FakeReply::ok(local_agents_fixture(&core, "busy")),
    );

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);

    // Wait for initial healthy roster read listing "worker", then open "worker" local terminal.
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().is_some_and(|agents| {
            agents
                .names()
                .is_some_and(|names| names.iter().any(|n| n == "worker"))
                && agents.get("worker").state == AgentState::Working
        })
    });
    let pane_id = window
        .update(&mut vcx, |browser, window, cx| {
            let pane_id = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .unwrap()
                .id
                .clone();
            assert!(browser.attach_into(&pane_id, "worker", None, window, cx));
            pane_id
        })
        .expect("open worker");
    wait_for_save(window, &mut vcx);

    let persisted = reload_layout(dir.path());
    assert_eq!(
        persisted
            .pane()
            .and_then(|leaf| leaf.attachment.as_ref())
            .map(|a| a.session.as_str()),
        Some("worker"),
        "attached local agent session must persist to layouts.db"
    );

    wait_for_terminal_ready(window, &mut vcx, &pane_id);
    wait_for_terminal_text(window, &mut vcx, &pane_id, "BEFORE_OUTAGE_101");
    wait_for_sh_prompt_ready(window, &mut vcx, &pane_id);

    // Flip FakeCore to HTTP 500 mid-session.
    core.route("GET", "/api/agents", FakeReply::raw(500, "internal error"));
    core.route("GET", "/api/swarms", FakeReply::raw(500, "internal error"));

    // Wait for the next roster poll to surface unavailable instead of stale-as-current.
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().is_some_and(|agents| {
            agents.names().is_none() && agents.get("worker").state == AgentState::Unavailable
        })
    });

    // While Core is returning 500, typing a new command in the local terminal works.
    focus_terminal_pane(window, &mut vcx, &pane_id);
    type_terminal_command(&mut vcx, "printf 'DURING_%s_202\\n' OUTAGE");
    wait_for_terminal_text(window, &mut vcx, &pane_id, "DURING_OUTAGE_202");

    let screen = terminal_screen_text(window, &vcx, &pane_id);
    assert!(screen.contains("DURING_OUTAGE_202"));

    close_browser(window, &mut vcx);
    drop(core);
    drop(tmux);
    drop(dir);
}

pub(super) fn drop_file(
    w: &mut gpui::Window,
    cx: &mut gpui::App,
    position: gpui::Point<gpui::Pixels>,
    file: &std::path::Path,
) -> bool {
    drop_files(w, cx, position, &[file.to_owned()])
}

/// Let go of `files` over `position`. Whether a terminal took them.
pub(super) fn drop_files(
    w: &mut gpui::Window,
    cx: &mut gpui::App,
    position: gpui::Point<gpui::Pixels>,
    files: &[std::path::PathBuf],
) -> bool {
    use gpui::{FileDropEvent, InputEvent};
    let paths = gpui::ExternalPaths(files.iter().cloned().collect());
    w.dispatch_event(
        FileDropEvent::Entered { position, paths }.to_platform_input(),
        cx,
    );
    w.dispatch_event(FileDropEvent::Submit { position }.to_platform_input(), cx)
        .default_prevented
}

#[gpui::test]
fn remote_paste_sends_file_bytes_and_quotes_only_successful_copies(cx: &mut TestAppContext) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let service = FakeCore::start("bt-files");
    route_default_core(&service);
    let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
    let worker = agents["items"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|a| a["name"] == "worker")
        .unwrap();
    worker["machine"]["id"] = json!("remote");
    worker["mode"] = json!("unsandboxed");
    worker["live_mode"] = json!("unsandboxed");
    worker["state"] = json!("busy");
    service.route("GET", "/api/agents", FakeReply::ok(agents));
    let frames = service.enable_remote_terminal("worker", "type", 80, 20, b"FILE_READY".to_vec());
    let (dir, window, mut vcx) = open_bound_browser(&service, true, cx);
    wait_until(&mut vcx, window, |b, _| {
        b.agent_target("worker")
            .is_some_and(|t| t.remote_profile.is_some())
    });
    window
        .update(&mut vcx, |b, w, cx| {
            let target = b.agent_target("worker").unwrap();
            b.go_to_agent_target(&target, w, cx);
        })
        .unwrap();
    wait_for_save(window, &mut vcx);
    let pane = window
        .read_with(&vcx, |b, _| {
            b.layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    wait_for_terminal_text(window, &mut vcx, &pane, "FILE_READY");
    focus_terminal_pane(window, &mut vcx, &pane);

    let path = dir.path().join("a b.txt");
    let refused = dir.path().join("busy.txt");
    let oversized = dir.path().join("large");
    std::fs::write(&path, b"BM\0").unwrap();
    std::fs::write(&refused, b"no").unwrap();
    std::fs::File::create(&oversized)
        .unwrap()
        .set_len(32 * 1024 * 1024 + 1)
        .unwrap();
    let root = "/api/agents/worker/files?name=";
    service.route(
        "POST",
        &format!("{root}a%20b.txt"),
        FakeReply::json(
            201,
            json!({"path":"/copy/a b.txt","bytes":3,"media_type":"text/plain"}),
        ),
    );
    service.route(
        "POST",
        &format!("{root}busy.txt"),
        FakeReply::refused(409, "conflict", "Machine unreachable."),
    );
    let mut item = ClipboardItem::new_string("display names".into());
    item.entries
        .push(gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
            [path, refused, oversized].into_iter().collect(),
        )));
    vcx.write_to_clipboard(item);
    vcx.simulate_keystrokes(paste_chord());
    let received = |expected: &[u8]| {
        frames
            .lock()
            .unwrap()
            .iter()
            .any(|f| f["type"] == "input" && f["data_b64"] == STANDARD.encode(expected))
    };
    wait_until(&mut vcx, window, |_, _| received(b"'/copy/a b.txt'"));
    let notice = window
        .read_with(&vcx, |b, cx| {
            b.terminals[&pane]
                .read(cx)
                .terminal_view()
                .unwrap()
                .read(cx)
                .input_error()
                .unwrap()
        })
        .unwrap();
    assert!(
        notice.contains("busy.txt: Machine unreachable.")
            && notice.contains("large: The file exceeds 32 MiB.")
    );
    let png = b"\x89PNG\r\n\x1a\n";
    service.route(
        "POST",
        &format!("{root}Clipboard.png"),
        FakeReply::json(
            201,
            json!({"path":"/copy/image.png","bytes":png.len(),"media_type":"image/png"}),
        ),
    );
    vcx.write_to_clipboard(ClipboardItem::new_image(&gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        png.to_vec(),
    )));
    vcx.simulate_keystrokes(paste_chord());
    wait_until(&mut vcx, window, |_, _| received(b"'/copy/image.png'"));
    let files: Vec<_> = service
        .requests()
        .into_iter()
        .filter(|r| r.path.starts_with(root))
        .collect();
    assert_eq!(files.len(), 3);
    assert_eq!(files[0].body, b"BM\0");
    assert_eq!(files[0].header("content-type"), Some("text/plain"));
    assert_eq!(files[2].body, png);
    assert_eq!(files[2].header("content-type"), Some("image/png"));
    let ids: std::collections::HashSet<_> = files
        .iter()
        .map(|r| r.header("x-agent-interface-request-id").unwrap())
        .collect();
    assert_eq!(ids.len(), 3);
    assert!(ids.iter().all(|id| {
        id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }));

    // Submit a staged screenshot, then invalidate the roster once it was sent,
    // before the successful reply can paste its path.
    let (view, roster) = window
        .read_with(&vcx, |b, cx| {
            (
                b.terminals[&pane].read(cx).terminal_view().unwrap(),
                b.active_agents().unwrap().clone(),
            )
        })
        .unwrap();
    let position = view.read_with(&vcx, |v, _| v.grid_bounds_and_cell().unwrap().0.center());
    let shot = dir.path().join("Shot.png");
    std::fs::write(&shot, png).unwrap();
    service.route(
        "POST",
        &format!("{root}Shot.png"),
        FakeReply::json(
            201,
            json!({"path":"/copy/shot.png","bytes":png.len(),"media_type":"image/png"}),
        ),
    );
    // Test windows bypass zoom::drop_pointer, which switches GPUI from
    // keyboard to pointer input when a file enters a native window.
    vcx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::none());
    vcx.update(|w, cx| {
        assert!(drop_file(w, cx, position, &shot));
        assert!(!drop_file(w, cx, position, &shot));
        assert!(
            view.read(cx)
                .input_error()
                .unwrap()
                .contains("already in progress")
        );
    });
    let sent = || {
        let requests = service.requests();
        requests.iter().any(|r| r.path.ends_with("name=Shot.png"))
    };
    while !sent() {
        assert!(vcx.executor().tick(), "the screenshot is never sent");
    }
    vcx.update(|w, cx| {
        roster.stop_updates();
        roster.update(agent_interface_roster::Snapshot::default());
        assert!(!drop_file(w, cx, position, &shot));
        assert!(
            view.read(cx)
                .input_error()
                .unwrap()
                .contains("File not sent")
        );
    });
    wait_until(&mut vcx, window, |_, cx| {
        view.read(cx)
            .input_error()
            .is_some_and(|e| e.contains("No paths were pasted"))
    });
    let shots: Vec<_> = service
        .requests()
        .into_iter()
        .filter(|r| r.path.ends_with("name=Shot.png"))
        .collect();
    assert_eq!(shots.len(), 1);
    assert_eq!(shots[0].body, png);
    assert_eq!(shots[0].header("content-type"), Some("image/png"));
    assert!(!received(b"'/copy/shot.png'"));
    close_browser(window, &mut vcx);
}

#[gpui::test]
fn only_sandboxed_local_agents_receive_a_copy(cx: &mut TestAppContext) {
    for mode in ["sandboxed", "unsandboxed"] {
        let tmux = TmuxServer::start().unwrap();
        start_tmux_session(&tmux, "worker", "TRANSFER_READY");
        let service = FakeCore::start_with_tmux("bt-local-file", Some(tmux.socket().unwrap()));
        route_default_core(&service);
        let mut agents = local_agents_fixture(&service, "busy");
        for agent in agents["items"].as_array_mut().unwrap() {
            agent["mode"] = json!(mode);
            agent["live_mode"] = json!(mode);
        }
        service.route("GET", "/api/agents", FakeReply::ok(agents));
        service.route(
            "POST",
            "/api/agents/worker/files?name=local.txt",
            FakeReply::json(
                201,
                json!({"path":"/copy/destination.txt","bytes":3,"media_type":"text/plain"}),
            ),
        );
        service.route(
            "POST",
            "/api/agents/worker/files?name=busy.txt",
            FakeReply::refused(409, "conflict", "Machine unreachable."),
        );
        let (dir, window, mut vcx) = open_bound_browser(&service, true, cx);
        wait_until(&mut vcx, window, |b, _| {
            b.active_agents()
                .is_some_and(|a| a.registered("worker") == Some(true))
        });
        let pane = window
            .update(&mut vcx, |b, w, cx| {
                let id = b
                    .layout
                    .as_ref()
                    .unwrap()
                    .model()
                    .pane()
                    .unwrap()
                    .id
                    .clone();
                assert!(b.attach_into(&id, "worker", None, w, cx));
                id
            })
            .unwrap();
        wait_for_save(window, &mut vcx);
        wait_for_sh_prompt_ready(window, &mut vcx, &pane);
        focus_terminal_pane(window, &mut vcx, &pane);
        let file = dir.path().join("local.txt");
        std::fs::write(&file, b"abc").unwrap();
        let position = window
            .read_with(&vcx, |b, cx| {
                let view = b.terminals[&pane].read(cx).terminal_view().unwrap();
                view.read(cx).grid_bounds_and_cell().unwrap().0.center()
            })
            .unwrap();
        vcx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::none());
        vcx.update(|w, cx| assert!(drop_file(w, cx, position, &file)));
        let sandboxed = mode == "sandboxed";
        wait_for_terminal_text(
            window,
            &mut vcx,
            &pane,
            if sandboxed {
                "'/copy/destination.txt'"
            } else {
                "local.txt'"
            },
        );
        assert_eq!(
            service
                .requests()
                .iter()
                .any(|r| r.path.contains("/files?")),
            sandboxed
        );
        // A note contains local image paths. Its terminal drop must either
        // place it intact or refuse the whole note, without starting a copy.
        window
            .update(&mut vcx, |b, w, cx| {
                let drag = crate::desktop::notes::NoteDrag::with_image_for_test(&cx.entity());
                let terminal = &b.terminals[&pane];
                crate::desktop::terminal::LiveTerminal::drop_note(terminal, &drag, w, cx);
                let view = terminal.read(cx).terminal_view().unwrap();
                // Starting a copy sets this synchronously, before the worker runs.
                assert!(!view.read(cx).transferring());
                assert_eq!(
                    view.read(cx)
                        .input_error()
                        .is_some_and(|e| e.contains("Note not pasted")),
                    sandboxed
                );
            })
            .unwrap();
        if !sandboxed {
            wait_for_terminal_text(window, &mut vcx, &pane, "sample.png");
        }
        // One dropped while files are on their way is still explained once they
        // have arrived or failed.
        if sandboxed {
            let said = ["local.txt", "busy.txt"].map(|name| {
                let file = dir.path().join(name);
                std::fs::write(&file, b"abc").unwrap();
                vcx.update(|w, cx| assert!(drop_file(w, cx, position, &file)));
                let view = window
                    .update(&mut vcx, |b, w, cx| {
                        let drag =
                            crate::desktop::notes::NoteDrag::with_image_for_test(&cx.entity());
                        let terminal = &b.terminals[&pane];
                        let view = terminal.read(cx).terminal_view().unwrap();
                        assert!(view.read(cx).transferring(), "the note came too late");
                        crate::desktop::terminal::LiveTerminal::drop_note(terminal, &drag, w, cx);
                        view
                    })
                    .unwrap();
                wait_until(&mut vcx, window, |_, cx| !view.read(cx).transferring());
                let said = view.read_with(&vcx, |view, _| view.message());
                said.unwrap_or_default()
            });
            let note = "Note not pasted. Paste or drop images directly into the agent’s terminal.";
            let failed = "busy.txt: Machine unreachable. Click the terminal to dismiss.";
            assert_eq!(said, [note.to_owned(), format!("{note} {failed}")]);
        }
        close_browser(window, &mut vcx);
    }
}
