//! Bound Backbone terminal, watch-only remote stream, swarm tiling, and outage
//! black-box scenarios (8-10; former #7 folded into #10).
//!
//! Fixtures & contracts:
//! - `crates/roster/src/profiles/access/fixtures/agents.json`
//! - `crates/roster/src/profiles/access/fixtures/swarms.json`
//! - `crates/roster/src/profiles/terminal/wire.json`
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
    type_terminal_command, type_terminal_text, wait_for_save, wait_for_sh_prompt_ready,
    wait_for_terminal_ready, wait_for_terminal_text, wait_until,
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

/// Scenario 8:
/// Open a remote-machine agent in Browser whose `FakeBackbone`
/// `POST /api/terminals/open` upgrades to `backbone-terminal-v1` with
/// `access = "watch"` -> verify watch-only status, verify `TerminalView`
/// drag-selection/copy and scroll work, and verify keyboard typing/paste
/// surface the watch-only refusal and send zero input frames to `FakeBackbone`.
#[gpui::test]
fn watch_only_remote_terminal_allows_selection_and_scroll_without_input(cx: &mut TestAppContext) {
    let tmux_dir = tempfile::tempdir().expect("dummy tmux socket dir");
    let tmux_socket = tmux_dir.path().join("tmux.sock");

    let backbone = FakeBackbone::start_with_tmux("bt-remote", Some(tmux_socket));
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

    // Enable remote mouse reporting (DECSET 1000 + 1006) AND produce > 40 lines
    // so drag-selection/copy and scroll prove watch-only local override even when
    // the remote program requests mouse reporting, with real scrollback history.
    let mut initial_output = String::from("\x1b[?1000h\x1b[?1006h");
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

    let (dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);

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

    // Switch to the first tab (hiding the remote pane, which sends `pause` on
    // the remote stream) and wait until FakeBackbone's reader records `pause`,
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
    drop(backbone);
    drop(tmux_dir);
    drop(dir);
}

/// Scenario 9:
/// Choose a running swarm from the empty-pane chooser (`NewPaneEvent::Swarm`) ->
/// Browser tiles initiator and members on real tmux in a saved tab (persisted to
/// `layouts.db`, live output visible); then remove the swarm from `FakeBackbone`'s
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

    let backbone = FakeBackbone::start_with_tmux("bt-swarm", Some(tmux_socket));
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

    let (dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);

    // Wait for real roster poll to load the running swarm and mount the empty-pane chooser.
    let empty_pane_id = window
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
        .expect("empty pane id");
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.swarms().iter().any(|s| s.name == swarm_name))
            && browser.new_panes.contains_key(&empty_pane_id)
    });

    // Search for the running swarm in the empty-pane chooser and press Enter
    // (emits real NewPaneEvent::Swarm -> Browser::open_swarm_tab).
    let chooser = window
        .read_with(&vcx, |browser, _| {
            browser.new_panes[&empty_pane_id].0.clone()
        })
        .expect("empty pane chooser entity");
    chooser.update_in(&mut vcx, |pane, window, cx| {
        pane.focus_search_for_test(window, cx);
    });
    vcx.refresh().expect("draw focused chooser");
    vcx.simulate_input(&swarm_name);
    wait_until(&mut vcx, window, |_, cx| {
        chooser.read(cx).offers_swarm(&swarm_name)
    });
    vcx.simulate_keystrokes("enter");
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

/// Scenario 10 (includes former #7):
/// Bound Browser reads agents from `FakeBackbone`, lists them in the sidebar,
/// opens a local agent's live tmux session (persisting attachment to `layouts.db`),
/// then switches `FakeBackbone` to HTTP 500 mid-session -> sidebar surfaces
/// unavailable/not-answering instead of stale-as-current while typing a new
/// command in the local terminal executes and renders on screen.
#[gpui::test]
fn backbone_5xx_mid_session_surfaces_unavailable_while_local_terminal_works(
    cx: &mut TestAppContext,
) {
    let tmux = TmuxServer::start().expect("start tmux server");
    start_tmux_session(&tmux, "worker", "BEFORE_OUTAGE_101");
    let tmux_socket = tmux.socket().expect("tmux socket");

    let backbone = FakeBackbone::start_with_tmux("bt-5xx", Some(tmux_socket));
    route_default_backbone(&backbone);
    backbone.route(
        "GET",
        "/api/agents",
        FakeReply::ok(local_agents_fixture(&backbone, "busy")),
    );

    let (dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);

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
