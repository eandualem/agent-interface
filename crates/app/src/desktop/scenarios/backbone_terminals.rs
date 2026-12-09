//! Bound Backbone terminal, watch-only remote stream, swarm tiling, and outage
//! black-box scenarios (7-10).
//!
//! Fixtures & contracts:
//! - `crates/roster/src/profiles/access/fixtures/agents.json`
//! - `crates/roster/src/profiles/access/fixtures/swarms.json`
//! - `crates/roster/src/profiles/terminal.rs` (`backbone-terminal-v1` upgrade)

use std::time::Instant;

use agent_interface_roster::profiles::terminal::Access;
use agent_interface_test_support::TmuxServer;
use gpui::{
    ClipboardItem, Modifiers, MouseButton, ScrollDelta, ScrollWheelEvent, TestAppContext,
    TouchPhase, point,
};
use serde_json::{Value, json};

use super::{
    SCENARIO_TIMEOUT, close_browser, copy_chord, focus_terminal_pane, open_bound_browser,
    paste_chord, reload_layout, route_default_backbone, start_tmux_session, terminal_screen_text,
    type_terminal_command, type_terminal_text, wait_for_save, wait_for_terminal_ready,
    wait_for_terminal_text, wait_until,
};
use crate::desktop::{
    agent_status::AgentState,
    tests::{FakeBackbone, FakeReply},
};

const AGENTS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/access/fixtures/agents.json");
const SWARMS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/access/fixtures/swarms.json");

fn local_agents_fixture(backbone: &FakeBackbone, state: &str) -> Value {
    let mut parsed: Value = serde_json::from_str(AGENTS_FIXTURE).expect("parse agents fixture");
    let local_machine_id = backbone.connection().identity().installation_id.clone();
    for item in parsed["items"].as_array_mut().unwrap() {
        item["machine"]["id"] = json!(local_machine_id);
        if item["name"] == "worker" {
            item["state"] = json!(state);
        }
    }
    parsed
}

/// Scenario 7:
/// Bound Browser reads agents from `FakeBackbone`, lists them in the sidebar,
/// and opening an agent attaches its live tmux session in a pane displaying its
/// live output.
#[gpui::test]
fn connected_profile_lists_agents_in_sidebar_and_opens_local_terminal(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start tmux server");
    start_tmux_session(&tmux, "worker", "LOCAL_AGENT_LIVE_707");
    let tmux_socket = tmux.socket().expect("tmux socket");

    let backbone = FakeBackbone::start_with_tmux("bt-local", Some(tmux_socket.clone()));
    route_default_backbone(&backbone);
    backbone.route(
        "GET",
        "/api/agents",
        FakeReply::ok(local_agents_fixture(&backbone, "busy")),
    );

    let (dir, window, mut vcx) = open_bound_browser(&backbone, tmux_socket, true, cx);

    // Wait for real LiveAgents polling FakeBackbone to populate the sidebar roster.
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().is_some_and(|agents| {
            agents
                .names()
                .is_some_and(|names| names.iter().any(|name| name == "worker"))
        })
    });

    // Verify sidebar lists "worker" with its live status.
    window
        .read_with(&vcx, |browser, _| {
            let agents = browser.active_agents().expect("active agents");
            assert!(
                agents
                    .names()
                    .is_some_and(|names| names.iter().any(|n| n == "worker"))
            );
            assert_eq!(agents.get("worker").state, AgentState::Working);
        })
        .expect("check sidebar roster");

    // Open "worker" into the empty pane via real attach_into flow.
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
            assert!(
                browser.attach_into(&pane_id, "worker", None, window, cx),
                "opening local worker agent must start layout save"
            );
            pane_id
        })
        .expect("open worker into pane");
    wait_for_save(window, &mut vcx);

    window
        .read_with(&vcx, |browser, _| {
            let leaf = browser.layout.as_ref().unwrap().model().pane().unwrap();
            assert_eq!(leaf.id, pane_id);
            assert_eq!(
                leaf.attachment.as_ref().map(|a| a.session.as_str()),
                Some("worker")
            );
        })
        .expect("verify attached worker leaf");

    wait_for_terminal_text(window, &mut vcx, &pane_id, "LOCAL_AGENT_LIVE_707");

    close_browser(window, &mut vcx);
    drop(backbone);
    drop(tmux);
    drop(dir);
}

/// Scenario 8:
/// Open a remote-machine agent in Browser whose `FakeBackbone`
/// `POST /api/terminals/open` upgrades to `backbone-terminal-v1` with
/// `access = "watch"` -> verify watch-only status, verify `TerminalView`
/// drag-selection/copy and scroll work, and verify keyboard typing/paste send
/// zero input frames to `FakeBackbone`.
#[gpui::test]
fn watch_only_remote_terminal_allows_selection_and_scroll_without_input(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start dummy local tmux");
    let tmux_socket = tmux.socket().expect("tmux socket");

    let backbone = FakeBackbone::start_with_tmux("bt-remote", Some(tmux_socket.clone()));
    route_default_backbone(&backbone);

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
    backbone.route("GET", "/api/agents", FakeReply::ok(agents));

    // Produce > 40 lines so the remote terminal has real scrollback history.
    let mut initial_output = String::new();
    for line in 1..=45 {
        initial_output.push_str(&format!("WATCH_LINE_{line:02}_CONTENT\r\n"));
    }
    let received_frames = backbone.enable_remote_terminal(
        "remote-worker",
        "watch",
        80,
        20,
        initial_output.into_bytes(),
    );

    let (dir, window, mut vcx) = open_bound_browser(&backbone, tmux_socket, true, cx);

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
                Some(backbone.profile_id()),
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

    // Attempt keyboard typing and paste while watch-only -> zero input frames sent to FakeBackbone.
    focus_terminal_pane(window, &mut vcx, &pane_id);
    type_terminal_text(&mut vcx, "WATCH_BLOCKED_KEYS");
    vcx.simulate_keystrokes("enter");
    vcx.write_to_clipboard(ClipboardItem::new_string("WATCH_BLOCKED_PASTE".into()));
    vcx.simulate_keystrokes(paste_chord());
    vcx.run_until_parked();
    vcx.refresh().expect("refresh after blocked watch input");

    let frames = received_frames.lock().unwrap().clone();
    assert!(
        frames.iter().all(|f| f["type"] != "input"),
        "watch-only terminal must send zero input frames; received: {frames:?}"
    );

    close_browser(window, &mut vcx);
    drop(backbone);
    drop(tmux);
    drop(dir);
}

/// Scenario 9:
/// Click a running swarm in the bound sidebar -> Browser tiles initiator and
/// members on real tmux in a saved tab (persisted to `layouts.db`, live output
/// visible); then remove the swarm from `FakeBackbone`'s next roster read and
/// verify the swarm tab auto-closes.
#[gpui::test]
fn swarm_opened_from_sidebar_tiles_members_then_auto_closes_when_finished(cx: &mut TestAppContext) {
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
    start_tmux_session(&tmux, &initiator, "SWARM_INITIATOR_LIVE");
    for member in &members {
        start_tmux_session(&tmux, member, &format!("SWARM_MEMBER_{member}_LIVE"));
    }
    let tmux_socket = tmux.socket().expect("tmux socket");

    let backbone = FakeBackbone::start_with_tmux("bt-swarm", Some(tmux_socket.clone()));
    route_default_backbone(&backbone);

    let local_machine_id = backbone.connection().identity().installation_id.clone();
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
    backbone.route(
        "GET",
        "/api/agents",
        FakeReply::ok(json!({ "items": agent_items })),
    );
    backbone.route("GET", "/api/swarms", FakeReply::raw(200, SWARMS_FIXTURE));

    let (dir, window, mut vcx) = open_bound_browser(&backbone, tmux_socket, true, cx);

    // Wait for real roster poll to load the running swarm.
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.swarms().iter().any(|s| s.name == swarm_name))
    });

    // Click the running swarm in the bound sidebar -> opens tiled tab.
    window
        .update(&mut vcx, |browser, window, cx| {
            let target = browser.creation_target();
            browser.open_swarm_tab(
                (&initiator, &swarm_name, &members),
                target.as_ref(),
                window,
                cx,
            );
        })
        .expect("open swarm tab from sidebar");
    wait_for_save(window, &mut vcx);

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
            "SWARM_INITIATOR_LIVE".to_owned()
        } else {
            format!("SWARM_MEMBER_{session}_LIVE")
        };
        wait_for_terminal_text(window, &mut vcx, &leaf.id, &expected_banner);
    }

    // Remove the swarm from FakeBackbone's next roster read and verify auto-close.
    backbone.route("GET", "/api/swarms", FakeReply::ok(json!({ "items": [] })));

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
    drop(backbone);
    drop(tmux);
    drop(dir);
}

/// Scenario 10:
/// Bound Browser with a live local tmux terminal pane -> switch `FakeBackbone`
/// to HTTP 500 mid-session -> sidebar surfaces unavailable/not-answering instead
/// of stale-as-current while typing a new command in the local terminal executes
/// and renders on screen.
#[gpui::test]
fn backbone_5xx_mid_session_surfaces_unavailable_while_local_terminal_works(
    cx: &mut TestAppContext,
) {
    let tmux = TmuxServer::start().expect("start tmux server");
    start_tmux_session(&tmux, "worker", "BEFORE_OUTAGE_101");
    let tmux_socket = tmux.socket().expect("tmux socket");

    let backbone = FakeBackbone::start_with_tmux("bt-5xx", Some(tmux_socket.clone()));
    route_default_backbone(&backbone);
    backbone.route(
        "GET",
        "/api/agents",
        FakeReply::ok(local_agents_fixture(&backbone, "busy")),
    );

    let (dir, window, mut vcx) = open_bound_browser(&backbone, tmux_socket, true, cx);

    // Wait for initial healthy roster read, then open "worker" local terminal.
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.get("worker").state == AgentState::Working)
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
    wait_for_terminal_ready(window, &mut vcx, &pane_id);
    wait_for_terminal_text(window, &mut vcx, &pane_id, "BEFORE_OUTAGE_101");

    // Flip FakeBackbone to HTTP 500 mid-session.
    backbone.route("GET", "/api/agents", FakeReply::raw(500, "internal error"));
    backbone.route("GET", "/api/swarms", FakeReply::raw(500, "internal error"));

    // Wait for the next roster poll to surface unavailable instead of stale-as-current.
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().is_some_and(|agents| {
            agents.names().is_none() && agents.get("worker").state == AgentState::Unavailable
        })
    });

    // While Backbone is returning 500, typing a new command in the local terminal works.
    focus_terminal_pane(window, &mut vcx, &pane_id);
    type_terminal_command(&mut vcx, "printf 'DURING_%s_202\\n' OUTAGE");
    wait_for_terminal_text(window, &mut vcx, &pane_id, "DURING_OUTAGE_202");

    let screen = terminal_screen_text(window, &vcx, &pane_id);
    assert!(screen.contains("DURING_OUTAGE_202"));

    close_browser(window, &mut vcx);
    drop(backbone);
    drop(tmux);
    drop(dir);
}
