//! An app left open while Agent Interface Core on this machine is upgraded.
//! What the new Core can do shows in every window, and nothing is closed.

use std::time::Instant;

use agent_interface_roster::profiles::MINIMUM_CORE;
use gpui::{EntityId, TestAppContext, VisualTestContext, WindowHandle, px, size};
use serde_json::{Value, json};

use super::{
    SCENARIO_TIMEOUT, access::access_record_from_fixture, close_browser, core_terminals::Beside,
    reconnecting::binding, wait_for_browser_loaded, wait_for_terminal_text, wait_until,
};
use crate::desktop::{Browser, quick::Quick, tests::FakeReply};

const AGENTS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/access/fixtures/agents.json");
/// The row that Access has only from a Core that lists `swarm_access_v1`.
const ROW: &str = "access-fold-Swarm access";

/// Open another window beside `window`, as New window does.
fn open_beside(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
) -> (WindowHandle<Browser>, VisualTestContext) {
    let had = vcx.windows();
    window
        .update(vcx, |browser, _, cx| browser.open_another(cx))
        .unwrap();
    vcx.run_until_parked();
    let opened = vcx.windows().into_iter().find(|one| !had.contains(one));
    let opened = opened.and_then(|one| one.downcast::<Browser>());
    let opened = opened.expect("another window");
    let mut own = VisualTestContext::from_window(opened.into(), vcx);
    wait_for_browser_loaded(opened, &mut own);
    (opened, own)
}

/// Open Access on the worker, and wait until its own record is there.
fn open_access(window: WindowHandle<Browser>, vcx: &mut VisualTestContext) {
    vcx.simulate_resize(size(px(1400.), px(2000.)));
    window
        .update(vcx, |browser, window, cx| {
            browser.open_quick(Quick::Access, window, cx);
        })
        .unwrap();
    let worker = |browser: &Browser, cx: &gpui::App| {
        let view = browser.quick.shown()?;
        view.read(cx).access_agent("worker", cx)
    };
    wait_until(vcx, window, |browser, cx| worker(browser, cx).is_some());
    let view = window
        .read_with(vcx, |browser, _| browser.quick.shown().unwrap())
        .unwrap();
    view.update_in(vcx, |pane, window, cx| {
        pane.access_select_agent_for_test("worker", window, cx);
    });
    wait_until(vcx, window, |browser, cx| {
        worker(browser, cx).is_some_and(|agent| !agent.consequences.is_empty())
    });
    vcx.refresh().unwrap();
}

/// The terminals of `window` by their panes, once both have settled.
fn terminals(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
) -> Vec<(String, EntityId)> {
    wait_until(vcx, window, |browser, cx| {
        let mut terminals = browser.terminals.values();
        browser.terminals.len() == 2 && terminals.all(|one| !one.read(cx).is_connecting())
    });
    let mut terminals: Vec<_> = window
        .read_with(vcx, |browser, _| {
            let terminals = browser.terminals.iter();
            terminals
                .map(|(pane, terminal)| (pane.clone(), terminal.entity_id()))
                .collect()
        })
        .unwrap();
    terminals.sort_by(|a, b| a.0.cmp(&b.0));
    terminals
}

/// Whether `window` has a good roster that was read after `since`.
fn roster_read(window: WindowHandle<Browser>, vcx: &VisualTestContext, since: Instant) -> bool {
    window
        .read_with(vcx, |browser, _| {
            browser.active_agents().is_some_and(|agents| {
                !agents.not_answering()
                    && agents.machine("worker").is_some()
                    && agents.observed_at().is_some_and(|at| at > since)
            })
        })
        .unwrap()
}

/// Let `vcx`'s window draw what asked for it. A refresh would draw it all, and
/// hide that nothing told the window of the change.
fn frame(vcx: &mut VisualTestContext) {
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    vcx.run_until_parked();
}

#[gpui::test]
fn every_window_shows_what_core_can_do_since_its_upgrade(cx: &mut TestAppContext) {
    let opened = Instant::now();
    let mut panes = Beside::new("core-upgraded", cx);
    let (first, remote) = (panes.window, panes.remote.clone());
    let agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
    let record = access_record_from_fixture(&agents, "worker");
    let core = &panes.core;
    core.route("GET", "/api/agents/worker/access", FakeReply::ok(record));
    core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    panes.attach_worker();
    wait_for_terminal_text(first, &mut panes.vcx, &remote, "FIRST_SCREEN");
    let (second, mut beside) = open_beside(first, &mut panes.vcx);
    open_access(first, &mut panes.vcx);
    open_access(second, &mut beside);

    // The old Core does not list it, so neither window has the row.
    assert!(!panes.core.connection().swarm_access_listed());
    let mut before = Vec::new();
    for (window, vcx) in [(first, &mut panes.vcx), (second, &mut beside)] {
        before.push((terminals(window, vcx), binding(window, vcx)));
        assert!(roster_read(window, vcx, opened), "a good roster");
        assert!(vcx.debug_bounds("access-fold-Sandbox").is_some());
        assert!(vcx.debug_bounds(ROW).is_none(), "the row came too early");
    }
    assert!(before[0].1.is_some() && before[0].1 == before[1].1);

    // Another run of it, which names itself in both replies. The profile comes
    // first: whoever hears of the new run finds what that run lists.
    let core = &panes.core;
    let mut profile = core.identity_json();
    profile["instance_id"] = json!("instance-after-the-upgrade");
    profile["capabilities"] = json!(["swarm_access_v1"]);
    core.route("GET", "/api/profile", FakeReply::ok(profile));
    let health = json!({
        "version": MINIMUM_CORE.to_string(),
        "started": "2026-12-24T23:37:12.743784488Z",
    });
    core.route("GET", "/health", FakeReply::ok(health));
    let (upgraded, cursor) = (Instant::now(), core.request_cursor());

    // Nobody presses anything.
    let (mut read, mut drawn) = ([false; 2], [false; 2]);
    while (read, drawn) != ([true; 2], [true; 2]) && upgraded.elapsed() < SCENARIO_TIMEOUT {
        let windows = [(first, &mut panes.vcx), (second, &mut beside)];
        for (at, (window, vcx)) in windows.into_iter().enumerate() {
            frame(vcx);
            read[at] = roster_read(window, vcx, upgraded);
            drawn[at] = vcx.debug_bounds(ROW).is_some();
        }
        std::thread::yield_now();
    }
    assert_eq!(read, [true; 2], "each window reads the new Core's roster");
    let asked = panes.core.requests();
    assert!(
        asked[cursor..].iter().any(|one| one.path == "/health"),
        "the new Core was asked what it is"
    );
    assert_eq!(
        drawn, [true; 2],
        "swarm_access_v1, listed since the upgrade: Swarm access in each window"
    );

    let mut after = Vec::new();
    for (window, vcx) in [(first, &mut panes.vcx), (second, &mut beside)] {
        after.push((terminals(window, vcx), binding(window, vcx)));
    }
    assert!(after == before, "the terminals and their connection stay");
    assert_eq!(panes.notice(), None);
    close_browser(second, &mut beside);
    close_browser(first, &mut panes.vcx);
}
