//! What a remote pane says while nothing is known of its agent: the home has had
//! no report of it since a restart, its machine is out of reach, or it exited
//! and has not been seen since.

use std::time::Duration;

use gpui::{TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value, json};

use super::core_terminals::pass_a_minute;
use super::moved_agents::worker_listed;
use super::reconnecting::{drawn, lose_the_session, worker_on_another_machine};
use super::{
    close_browser, end_session, open_bound_browser, route_default_core, terminal_screen_text,
    wait_for_terminal_text, wait_until,
};
use crate::desktop::{
    Browser,
    agent_status::AgentState,
    tests::{FakeCore, FakeReply},
};

const ELSEWHERE: &str = "other-machine";

/// Serve a roster with `worker` in `state`, which the home has from `source`.
fn list_worker(core: &FakeCore, state: &str, source: &str) {
    let listed = worker_listed(core, ELSEWHERE, state, None);
    let mut agents: Value = serde_json::from_str(&listed.body).unwrap();
    for agent in agents["items"].as_array_mut().unwrap() {
        agent["state_source"] = json!(source);
    }
    core.route("GET", "/api/agents", FakeReply::ok(agents));
}

/// Let the home say that `worker`'s machine is `state`, last seen at `minute`.
fn list_machine(core: &FakeCore, state: &str, minute: u8) {
    let home = core.connection().identity().installation_id.clone();
    let last_seen = format!("2026-12-01T10:{minute:02}:00Z");
    let machines = json!([
        {"id": home, "name": "home", "home": true, "state": "online"},
        {"id": ELSEWHERE, "name": "build-box", "home": false, "state": state, "last_seen": last_seen},
    ]);
    let services = FakeReply::ok(json!({ "machines": machines }));
    core.route("GET", "/api/status/services", services);
}

/// Wait until `window` has read more than once what the home says by now.
fn read_again(window: WindowHandle<Browser>, vcx: &mut VisualTestContext) {
    let reads = |browser: &Browser| {
        let agents = browser.active_agents();
        agents.map_or(0, |agents| agents.observed_seq())
    };
    let before = window.read_with(vcx, |browser, _| reads(browser)).unwrap();
    wait_until(vcx, window, |browser, _| reads(browser) > before + 2);
}

/// `pane`, whose link was lost, says after a moment that its agent's machine is
/// silent, over its last screen, once `window` has read that `worker` is
/// offline. It does not call it stopped.
fn assert_not_called_stopped(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    pane: &str,
) {
    wait_until(vcx, window, |browser, _| {
        let agents = browser.active_agents();
        agents.is_some_and(|agents| agents.get("worker").state == AgentState::Offline)
    });
    read_again(window, vcx);
    assert_eq!(drawn("stopped-card", window, vcx, pane), (false, None));
    assert_eq!(drawn("reopen-remote", window, vcx, pane), (false, None));
    vcx.executor().advance_clock(Duration::from_millis(1_600));
    vcx.run_until_parked();
    assert_eq!(drawn("machine-silent", window, vcx, pane), (true, None));
    // The terminal knows what lies over it: no address behind that opens.
    let tag = window.read_with(vcx, |browser, cx| {
        let view = browser.terminals[pane].read(cx).terminal_view();
        view.expect("a screen").read(cx).tag_place()
    });
    assert_eq!(tag.unwrap(), vcx.debug_bounds("machine-silent"));
    assert!(terminal_screen_text(window, vcx, pane).contains("FIRST_SCREEN"));
}

/// A home that restarted lists each agent of another machine as stopped until
/// that machine has reported it. One that did stop stays listed so, and can be
/// started again once its machine has been heard.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn an_agent_that_its_machine_has_not_reported_is_not_called_stopped(cx: &mut TestAppContext) {
    let core = FakeCore::start("unreported");
    list_machine(&core, "online", 0);
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    let away = FakeReply::refused(503, "machine_unreachable", "The machine is away.");
    let away = (away, "The machine is away.");
    lose_the_session(&core, window, &mut vcx, &pane, "connection_lost", away);
    list_worker(&core, "offline", "default");
    assert_not_called_stopped(window, &mut vcx, &pane);

    list_machine(&core, "online", 1);
    read_again(window, &mut vcx);
    window
        .read_with(&vcx, |browser, _| {
            let agents = browser.active_agents().unwrap();
            agents.read_again_after(Duration::from_secs(120));
        })
        .unwrap();
    wait_until(&mut vcx, window, |browser, cx| {
        browser.terminals[&pane].read(cx).shows_stopped_agent()
    });
    assert_eq!(drawn("stopped-card", window, &mut vcx, &pane), (true, None));
    close_browser(window, &mut vcx);
}

/// The home goes on listing what it last heard from a machine that is out of
/// reach, though its agents may have started or stopped since.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_says_that_its_agents_machine_is_out_of_reach_until_it_is_back(cx: &mut TestAppContext) {
    let core = FakeCore::start("out-of-reach");
    list_machine(&core, "online", 0);
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    let away = FakeReply::refused(503, "machine_unreachable", "The machine is away.");
    let away = (away, "The machine is away.");
    lose_the_session(&core, window, &mut vcx, &pane, "connection_lost", away);
    list_machine(&core, "offline", 1);
    list_worker(&core, "offline", "push");
    assert_not_called_stopped(window, &mut vcx, &pane);

    core.enable_remote_terminal("worker", "type", 80, 20, b"SECOND_SCREEN".to_vec());
    list_worker(&core, "busy", "push");
    list_machine(&core, "online", 2);
    pass_a_minute(&mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    assert_eq!(
        drawn("machine-silent", window, &mut vcx, &pane),
        (false, None)
    );
    let tag = window.read_with(&vcx, |browser, cx| {
        let view = browser.terminals[&pane].read(cx).terminal_view();
        view.expect("a screen").read(cx).tag_place()
    });
    assert_eq!(tag.unwrap(), None);
    close_browser(window, &mut vcx);
}

/// An agent that exited may be about to run elsewhere, or never come back. While
/// the roster cannot say which, its pane says without alarm how it ended, leaves
/// a person the way in, and opens by itself once the agent runs.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_whose_agent_exited_and_is_not_seen_since_says_so_without_alarm(cx: &mut TestAppContext) {
    let core = FakeCore::start("exited-unknown");
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    list_worker(&core, "unknown", "push");
    end_session(window, &mut vcx, &pane, || {
        core.stop_remote_terminal("worker")
    });
    read_again(window, &mut vcx);
    assert_eq!(
        drawn("ended-without-alarm", window, &mut vcx, &pane),
        (true, None)
    );
    assert_eq!(
        drawn("reopen-remote", window, &mut vcx, &pane),
        (true, None)
    );
    assert!(terminal_screen_text(window, &vcx, &pane).contains("FIRST_SCREEN"));

    core.enable_remote_terminal("worker", "type", 80, 20, b"SECOND_SCREEN".to_vec());
    list_worker(&core, "busy", "push");
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    close_browser(window, &mut vcx);
}

/// Serve `worker` and `tester` as stopped on the other machine, which said so
/// itself. Both are of `worker`'s swarm, whose `reviewer` works at the home: so
/// the agents panel keeps a row for `worker`.
fn list_stopped_swarm(core: &FakeCore) {
    let listed = worker_listed(core, ELSEWHERE, "offline", None);
    let mut agents: Value = serde_json::from_str(&listed.body).unwrap();
    let items = agents["items"].as_array_mut().unwrap();
    for agent in items.iter_mut() {
        agent["state_source"] = json!("push");
        if agent["name"] == "reviewer" {
            agent["state"] = json!("busy");
        }
    }
    let worker = items.iter().find(|agent| agent["name"] == "worker");
    let mut tester = worker.unwrap().clone();
    tester["name"] = json!("tester");
    tester["session"] = json!("tester");
    tester["registration_id"] = json!("tester-registration");
    items.push(tester);
    core.route("GET", "/api/agents", FakeReply::ok(agents));
    let swarm = json!({
        "name": "docs", "status": "active", "initiator": "worker",
        "members": ["reviewer", "tester"],
    });
    let swarms = FakeReply::ok(json!({ "items": [swarm] }));
    core.route("GET", "/api/swarms", swarms);
}

/// The home goes on listing an agent as stopped while its machine is out of
/// reach, where it may have been started since. The agents panel and a new
/// pane's list then mark it as unknown, as its card and its menu do. One whose
/// machine is there keeps the mark of a stopped agent.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn the_lists_do_not_mark_an_agent_as_stopped_while_its_machine_is_silent(cx: &mut TestAppContext) {
    let core = FakeCore::start("silent-marks");
    route_default_core(&core);
    list_machine(&core, "online", 0);
    list_stopped_swarm(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        !browser.new_panes.is_empty() && browser.quick_connection().is_some()
    });
    let chooser = window
        .read_with(&vcx, |browser, _| {
            let (chooser, _) = browser.new_panes.values().next().unwrap();
            chooser.clone()
        })
        .unwrap();
    chooser.update_in(&mut vcx, |chooser, window, cx| {
        chooser.focus_search_for_test(window, cx);
    });
    vcx.refresh().unwrap();
    // What is found under an agent keeps that agent's row over it.
    vcx.simulate_input("tester");
    wait_until(&mut vcx, window, |_, cx| {
        chooser.read(cx).offers_agent("worker")
    });

    // Each row's mark: a stopped agent's, and one that nobody can speak for.
    let marks = [
        (
            "agent-state-agent-worker-offline",
            "agent-state-agent-worker-unknown",
        ),
        (
            "new-pane-state-worker-offline",
            "new-pane-state-worker-unknown",
        ),
        (
            "new-pane-state-tester-offline",
            "new-pane-state-tester-unknown",
        ),
    ];
    for (machine, minute, drawn) in [("online", 1, (true, false)), ("offline", 2, (false, true))] {
        list_machine(&core, machine, minute);
        read_again(window, &mut vcx);
        // Drawn before it returns; `vcx.refresh()` leaves it to the next update.
        vcx.update(|window, _| window.refresh());
        let shown = marks.map(|(stopped, unknown)| {
            (
                vcx.debug_bounds(stopped).is_some(),
                vcx.debug_bounds(unknown).is_some(),
            )
        });
        assert_eq!(shown, [drawn; 3], "{marks:?}, its machine {machine}");
    }
    close_browser(window, &mut vcx);
}
