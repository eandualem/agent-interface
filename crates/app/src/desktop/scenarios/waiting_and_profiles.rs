//! Waiting on You, machine join requests, Settings Profiles join, multi-profile
//! isolation, and presence black-box scenarios (13-17).
//!
//! Fixtures & contracts:
//! - `crates/roster/src/profiles/setup/fixtures/join-requests.json`
//! - `crates/roster/src/profiles/setup/fixtures/join-request-closed.json`
//! - `crates/roster/src/profiles/setup/fixtures/setup-event-joined.json`
//! - `crates/roster/src/views/fixtures/decisions.json`
//! - `crates/roster/src/views/fixtures/decision-actions.json`
//! - `crates/roster/src/views/fixtures/document-summary.json`
//! - `crates/roster/src/profiles/presence/fixtures/presence.json`
//! - `crates/roster/src/profiles/access/fixtures/agents.json`

use agent_interface_core::{View, ViewKind};
use agent_interface_roster::{
    profiles::presence::PresenceState,
    views::decisions::{Link, LinkState, Target as DecisionTarget},
};
use agent_interface_test_support::TmuxServer;
use gpui::{Keystroke, Modifiers, TestAppContext, VisualTestContext, WindowHandle, point, px};
use serde_json::{Value, json};

use super::{
    TwoProfileBrowser, close_browser, focus_terminal_pane, open_bound_browser,
    route_default_backbone, terminal_screen_text, type_terminal_command, wait_for_request,
    wait_for_save, wait_for_terminal_text, wait_until,
};
use crate::desktop::{
    agent_status::AgentState,
    settings_window::SettingsWindow,
    tests::{FakeBackbone, FakeReply, write_test_script},
    views::Section,
};

const JOIN_REQUESTS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/setup/fixtures/join-requests.json");
const JOIN_REQUEST_CLOSED_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/setup/fixtures/join-request-closed.json");
const DECISIONS_FIXTURE: &str =
    include_str!("../../../../roster/src/views/fixtures/decisions.json");
const DECISION_ACTIONS_FIXTURE: &str =
    include_str!("../../../../roster/src/views/fixtures/decision-actions.json");
const DOCUMENT_SUMMARY_FIXTURE: &str =
    include_str!("../../../../roster/src/views/fixtures/document-summary.json");
const PRESENCE_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/presence/fixtures/presence.json");
const AGENTS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/access/fixtures/agents.json");

const DECISION_BUILDS: &str = "019b0d4e000004017a108b203c40d5e6";
const OPTION_RESUME: &str = "019b0d4e000004117a108b203c40d5e6";
const LINKED_DOC_ID: &str = "019a7b2c5d107c3e9a412f6b8c0d1e23";

fn submit_shortcut() -> Keystroke {
    Keystroke {
        modifiers: Modifiers::secondary_key(),
        key: "enter".into(),
        ..Default::default()
    }
}

/// Scenario 13:
/// `FakeBackbone` serves pending machine join requests (from `join-requests.json`
/// fixture) -> Browser marks bound workspace slot as needing attention ->
/// Waiting on You shows machine name, expiry, and SHA256 fingerprint ->
/// Approve and Deny send matching POSTs with `X-Backbone-Request-ID`, remove
/// cards, and clear sidebar attention.
#[gpui::test]
fn machine_join_request_marks_workspace_and_approve_deny_send_requests(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start tmux");
    let tmux_socket = tmux.socket().expect("tmux socket");

    let backbone = FakeBackbone::start_with_tmux("jr-flow", Some(tmux_socket.clone()));
    route_default_backbone(&backbone);

    let mut reqs_json: Value =
        serde_json::from_str(JOIN_REQUESTS_FIXTURE).expect("parse join-requests fixture");
    let first = reqs_json["requests"][0].clone();
    let approve_id = first["id"].as_str().unwrap().to_owned();
    let approve_name = first["machine_name"].as_str().unwrap().to_owned();
    let approve_fp = first["fingerprint"].as_str().unwrap().to_owned();
    let approve_exp = first["expires_at"].as_str().unwrap().to_owned();

    let mut second = first.clone();
    let deny_id = "0190c3a2c1107a3b8c9d0e1f2a3b9999".to_owned();
    second["id"] = json!(deny_id);
    second["machine_name"] = json!("vps-us-2");
    second["fingerprint"] = json!("SHA256:1122:3344:5566:7788:99AA:BBCC:DDEE:FF00");
    reqs_json["requests"]
        .as_array_mut()
        .unwrap()
        .push(second.clone());

    backbone.route(
        "GET",
        "/api/profile/join-requests",
        FakeReply::ok(&reqs_json),
    );

    let (dir, window, mut vcx) = open_bound_browser(&backbone, tmux_socket, true, cx);

    let ws_id = window
        .read_with(&vcx, |browser, _| {
            browser.layout.as_ref().unwrap().model().selected.clone()
        })
        .expect("workspace id");

    // Wait for Browser's join_requests poller to load both pending requests
    // and mark the bound workspace slot as needing attention.
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .join_requests
            .get(&ws_id)
            .is_some_and(|(_, reqs, _)| reqs.read(cx).waiting.len() == 2)
    });

    // Open Waiting on You in Browser so cards render with machine name, expiry, and SHA256 fingerprint.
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
        .expect("pane id");
    window
        .update(&mut vcx, |browser, window, cx| {
            assert!(browser.open_view(&pane_id, View::of(ViewKind::Reports), window, cx));
        })
        .expect("open Waiting on You");
    wait_for_save(window, &mut vcx);
    vcx.refresh()
        .expect("draw Waiting on You with join requests");

    let requests_entity = window
        .read_with(&vcx, |browser, cx| {
            let (_, reqs, _) = browser.join_requests.get(&ws_id).expect("join requests");
            let waiting = &reqs.read(cx).waiting;
            assert_eq!(waiting.len(), 2);
            assert_eq!(waiting[0].machine_name, approve_name);
            assert_eq!(waiting[0].expires_at, approve_exp);
            assert_eq!(waiting[0].fingerprint, approve_fp);
            assert!(waiting[0].fingerprint.starts_with("SHA256:"));
            assert_eq!(waiting[1].machine_name, "vps-us-2");
            assert!(waiting[1].fingerprint.starts_with("SHA256:"));
            reqs.clone()
        })
        .expect("verify pending join request fields");

    // Approve first request -> POST .../approve with X-Backbone-Request-ID.
    let mut approved_reply: Value = serde_json::from_str(JOIN_REQUEST_CLOSED_FIXTURE)
        .expect("parse join-request-closed fixture");
    approved_reply["id"] = json!(approve_id);
    approved_reply["outcome"] = json!("approved");
    let approve_path = format!("/api/profile/join-requests/{approve_id}/approve");
    backbone.enqueue("POST", &approve_path, FakeReply::ok(&approved_reply));
    backbone.route(
        "GET",
        "/api/profile/join-requests",
        FakeReply::ok(json!({ "requests": [second] })),
    );

    let cursor = backbone.request_cursor();
    requests_entity.update(&mut vcx, |reqs, cx| {
        reqs.answer(&approve_id, true, cx);
    });
    let approve_req = wait_for_request(&backbone, &mut vcx, cursor, "POST", &approve_path);
    assert!(
        approve_req
            .header("x-backbone-request-id")
            .is_some_and(|v| !v.is_empty()),
        "Approve POST must include X-Backbone-Request-ID"
    );
    wait_until(&mut vcx, window, |_, cx| {
        let waiting = &requests_entity.read(cx).waiting;
        waiting.len() == 1 && waiting[0].id == deny_id
    });

    // Deny second request -> POST .../deny with X-Backbone-Request-ID, clearing attention.
    let mut denied_reply = approved_reply;
    denied_reply["id"] = json!(deny_id);
    denied_reply["outcome"] = json!("denied");
    let deny_path = format!("/api/profile/join-requests/{deny_id}/deny");
    backbone.enqueue("POST", &deny_path, FakeReply::ok(&denied_reply));
    backbone.route(
        "GET",
        "/api/profile/join-requests",
        FakeReply::ok(json!({ "requests": [] })),
    );

    let cursor = backbone.request_cursor();
    requests_entity.update(&mut vcx, |reqs, cx| {
        reqs.answer(&deny_id, false, cx);
    });
    let deny_req = wait_for_request(&backbone, &mut vcx, cursor, "POST", &deny_path);
    assert!(
        deny_req
            .header("x-backbone-request-id")
            .is_some_and(|v| !v.is_empty()),
        "Deny POST must include X-Backbone-Request-ID"
    );
    wait_until(&mut vcx, window, |browser, cx| {
        requests_entity.read(cx).waiting.is_empty()
            && !browser.workspace_needs_you(
                browser
                    .layout
                    .as_ref()
                    .unwrap()
                    .model()
                    .workspace()
                    .unwrap(),
            )
    });

    close_browser(window, &mut vcx);
    drop(backbone);
    drop(tmux);
    drop(dir);
}

/// Scenario 14:
/// Open Waiting on You in Browser, pick an option on a decision, follow a
/// linked Document source, return to Waiting on You confirming unsent draft
/// stayed intact, then submit so closed decision leaves queue.
#[gpui::test]
fn waiting_on_you_keeps_decision_draft_across_source_navigation_then_submits(
    cx: &mut TestAppContext,
) {
    let tmux = TmuxServer::start().expect("start tmux");
    let tmux_socket = tmux.socket().expect("tmux socket");

    let backbone = FakeBackbone::start_with_tmux("dec-nav", Some(tmux_socket.clone()));
    route_default_backbone(&backbone);
    backbone.route(
        "GET",
        "/api/decisions",
        FakeReply::raw(200, DECISIONS_FIXTURE),
    );

    let doc_summary: Value =
        serde_json::from_str(DOCUMENT_SUMMARY_FIXTURE).expect("parse document summary");
    let rev_path = format!("/api/documents/{LINKED_DOC_ID}/revisions?limit=1");
    backbone.route(
        "GET",
        &rev_path,
        FakeReply::ok(json!({
            "items": [{
                "revision_id": doc_summary["id"].to_string(),
                "created_at": doc_summary["created_at"],
                "author_id": doc_summary["author_id"],
                "author_name": doc_summary["author_name"],
                "agent_name": doc_summary["agent_name"],
            }]
        })),
    );
    backbone.route(
        "GET",
        "/api/documents/41",
        FakeReply::raw(200, DOCUMENT_SUMMARY_FIXTURE),
    );

    let (dir, window, mut vcx) = open_bound_browser(&backbone, tmux_socket, true, cx);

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
        .expect("pane id");
    window
        .update(&mut vcx, |browser, window, cx| {
            assert!(browser.open_view(&pane_id, View::of(ViewKind::Reports), window, cx));
        })
        .expect("open Waiting on You");
    wait_for_save(window, &mut vcx);

    wait_until(&mut vcx, window, |browser, cx| {
        browser.views.get(&pane_id).is_some_and(|(vp, _)| {
            vp.read(cx)
                .waiting_decision_ids()
                .is_some_and(|ids| ids.iter().any(|id| id == DECISION_BUILDS))
        })
    });
    let view_pane = window
        .read_with(&vcx, |browser, _| browser.views[&pane_id].0.clone())
        .expect("Waiting on You ViewPane");

    // Pick an option on the first decision.
    view_pane.update(&mut vcx, |pane, cx| {
        pane.pick_decision_option_for_test(DECISION_BUILDS, 2, OPTION_RESUME, cx);
    });
    vcx.refresh().expect("draw picked option");
    assert_eq!(
        view_pane.read_with(&vcx, |p, _| p.waiting_pick_option(DECISION_BUILDS)),
        Some(OPTION_RESUME.to_owned())
    );

    // Follow the linked Document source from the decision card.
    let doc_link = Link {
        target: DecisionTarget::Document {
            document_id: LINKED_DOC_ID.to_owned(),
        },
        title: "How the queue works".to_owned(),
        state: LinkState::Found,
    };
    let doc_cursor = backbone.request_cursor();
    view_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.open_decision_link_for_test(&doc_link, window, cx);
    });
    wait_for_request(&backbone, &mut vcx, doc_cursor, "GET", &rev_path);

    // Verify the linked Document opened in Documents.
    wait_until(&mut vcx, window, |_, cx| {
        view_pane.read(cx).open_document_id() == Some(41)
    });
    assert_eq!(
        view_pane.read_with(&vcx, |p, _| p.open_document_title()),
        Some("How the queue works".to_owned())
    );

    // Return to Waiting on You and confirm the unsent draft stayed intact.
    view_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.open_section(Section::Waiting, window, cx);
    });
    wait_until(&mut vcx, window, |_, cx| {
        view_pane
            .read(cx)
            .waiting_decision_ids()
            .is_some_and(|ids| ids.iter().any(|id| id == DECISION_BUILDS))
    });
    assert_eq!(
        view_pane.read_with(&vcx, |p, _| p.waiting_pick_option(DECISION_BUILDS)),
        Some(OPTION_RESUME.to_owned()),
        "unsent decision draft must survive navigating to linked Document and back"
    );

    // Submit via real shortcut (Cmd-Enter / Ctrl-Enter) and verify closed decision leaves queue.
    let actions: Value =
        serde_json::from_str(DECISION_ACTIONS_FIXTURE).expect("parse decision actions");
    let accepted = actions["submit"]["response"]["results"][0].clone();
    let mut remaining: Value = serde_json::from_str(DECISIONS_FIXTURE).unwrap();
    remaining["items"]
        .as_array_mut()
        .unwrap()
        .retain(|d| d["decision_id"] != DECISION_BUILDS);
    backbone.enqueue(
        "POST",
        "/api/decisions/answers",
        FakeReply::ok(json!({ "results": [accepted] })),
    );
    backbone.route("GET", "/api/decisions", FakeReply::ok(&remaining));

    let submit_cursor = backbone.request_cursor();
    view_pane.update_in(&mut vcx, |pane, window, cx| {
        assert!(pane.key(&submit_shortcut(), window, cx));
    });
    let post = wait_for_request(
        &backbone,
        &mut vcx,
        submit_cursor,
        "POST",
        "/api/decisions/answers",
    );
    assert_eq!(
        post.json(),
        json!({
            "answers": [{
                "decision_id": DECISION_BUILDS,
                "revision": 2,
                "option_id": OPTION_RESUME
            }]
        })
    );
    wait_until(&mut vcx, window, |_, cx| {
        let p = view_pane.read(cx);
        !p.waiting_is_sending()
            && p.waiting_sent_summary().is_some()
            && p.waiting_decision_ids()
                .is_some_and(|ids| !ids.iter().any(|id| id == DECISION_BUILDS))
    });

    close_browser(window, &mut vcx);
    drop(backbone);
    drop(tmux);
    drop(dir);
}

/// Scenario 15:
/// Open the real Settings window (`Settings -> Profiles`), click `Join a profile`,
/// submit a valid join code against a fake `backbone` CLI script (`write_test_script`),
/// verify join completes as `Joined`, and returning to `Profiles` lists the joined profile.
#[gpui::test]
fn settings_profiles_join_with_code_completes_and_refreshes_profiles(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("fake backbone cli dir");
    let state_file = dir.path().join("joined.flag");
    let joined_payload = json!({
        "schema_version": 3,
        "request_id": "__REQ_ID__",
        "seq": 2,
        "type": "result",
        "action": "join_profile",
        "status": "completed",
        "code": "joined",
        "message": "joined Team",
        "data": {
            "backbone_dir": dir.path(),
            "profile": {
                "protocol_version": 2,
                "backbone_version": "0.3.0",
                "profile_id": "1a2b3c4d5e6f",
                "display_name": "Team",
                "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c6e",
                "machine": {"id": "7c1d3e5f9a2b4c68", "name": "desktop"},
                "home": false,
                "socket": dir.path().join("team.sock"),
                "tmux_socket": dir.path().join("team-tmux.sock"),
                "credential_reference": {"type": "socket"}
            },
            "service_state": "running",
            "health": "healthy"
        },
        "completed_steps": ["preflight", "service", "join", "profile"],
        "retry": "none"
    });
    let joined_profile_list = json!({
        "profiles": [{
            "state": "serving",
            "protocol_version": 2,
            "backbone_version": "0.3.0",
            "profile_id": "1a2b3c4d5e6f",
            "display_name": "Team",
            "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c6e",
            "machine": {"id": "7c1d3e5f9a2b4c68", "name": "desktop"},
            "home": false,
            "socket": dir.path().join("team.sock"),
            "tmux_socket": dir.path().join("team-tmux.sock"),
            "credential_reference": {"type": "socket"}
        }]
    });
    std::fs::write(dir.path().join("joined.json"), joined_payload.to_string()).unwrap();
    std::fs::write(
        dir.path().join("list-after.json"),
        joined_profile_list.to_string(),
    )
    .unwrap();

    let script = format!(
        r#"#!/bin/sh
base="{base}"
if [ "$1" = "profiles" ] && [ "$2" = "list" ]; then
    if [ -f "{flag}" ]; then
        /bin/cat "$base/list-after.json"
    else
        printf '{{"profiles":[]}}\n'
    fi
    exit 0
fi
if [ "$1" = "setup" ] && [ "$2" = "--file" ] && [ "$4" = "--jsonl" ]; then
    req=$(/bin/cat "$3")
    req_id=$(printf '%s' "$req" | /usr/bin/sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
    case "$req" in
        *'"action":"discover_profiles"'*)
            printf '{{"schema_version":3,"request_id":"%s","seq":1,"type":"result","action":"discover_profiles","status":"completed","code":"discovered","message":"discovered","data":{{"profiles":[]}},"completed_steps":["discover"],"retry":"same_request"}}\n' "$req_id"
            exit 0
            ;;
        *'"action":"join_profile"'*)
            : > "{flag}"
            /usr/bin/sed "s/__REQ_ID__/$req_id/g" "$base/joined.json"
            printf '\n'
            exit 0
            ;;
    esac
fi
exit 2
"#,
        base = dir.path().display(),
        flag = state_file.display(),
    );
    let executable = write_test_script(dir.path(), "backbone", &script);
    let client = crate::profiles::Client::new(executable, "/usr/bin:/bin".into())
        .expect("fake backbone CLI client");

    // Open the real Settings window and switch to Settings -> Profiles.
    let window: WindowHandle<SettingsWindow> = cx.add_window(SettingsWindow::for_test);
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    let _ = window.update(&mut vcx, |_, window, _| window.activate_window());
    let profiles = window
        .update(&mut vcx, |settings, _, cx| {
            settings.open_profiles_with_client(client, cx)
        })
        .expect("open Settings -> Profiles");
    vcx.refresh().expect("draw Settings -> Profiles");

    // Wait for initial empty profile list to finish loading.
    wait_until(&mut vcx, window, |_, cx| {
        profiles.read(cx).profile_names() == Some(Vec::new())
    });

    // Click "Join a profile".
    profiles.update_in(&mut vcx, |page, window, cx| {
        page.start_join_for_test(window, cx);
    });
    vcx.refresh().expect("draw Join pane");

    let join_pane = profiles.read_with(&vcx, |page, _| page.join_pane().expect("join pane open"));

    // Wait for initial discovery to complete, then open code entry and submit a valid join code.
    join_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.ask_for_code_for_test(window, cx);
        pane.set_code_for_test("JOIN-TEAM-2026", cx);
    });
    vcx.refresh().expect("draw join code input");
    vcx.simulate_keystrokes("enter");

    // Verify join completes as Joined.
    wait_until(&mut vcx, window, |_, cx| {
        join_pane.read(cx).joined_title().is_some()
    });
    assert_eq!(
        join_pane.read_with(&vcx, |pane, _| pane.joined_title().map(str::to_owned)),
        Some("Joined".to_owned()),
        "join completion screen must report Joined"
    );

    // Return to Settings -> Profiles and verify the refreshed list includes "Team".
    join_pane.update(&mut vcx, |pane, cx| {
        pane.back_for_test(cx);
    });
    wait_until(&mut vcx, window, |_, cx| {
        profiles.read(cx).join_pane().is_none()
            && profiles
                .read(cx)
                .profile_names()
                .is_some_and(|names| names.iter().any(|n| n == "Team"))
    });

    let _ = window.update(&mut vcx, |_, window, _| window.remove_window());
    vcx.run_until_parked();
    drop(dir);
}

/// Scenario 16:
/// Shared two-profile helper. One Browser with Workspace A (`Profile A + TmuxServer A`)
/// and Workspace B (`Profile B + TmuxServer B`), both having agent `"worker"`:
/// switching workspaces isolates sidebar rosters and routes terminal I/O only to
/// that profile's tmux server; then Profile A restarts with a new `instance_id` ->
/// Workspace A surfaces profile-unavailable while Workspace B's roster and live
/// terminal remain unaffected.
#[gpui::test]
fn two_profiles_in_one_window_isolate_rosters_terminals_and_instance_restart(
    cx: &mut TestAppContext,
) {
    let mut two = TwoProfileBrowser::start(
        "iso-a",
        "iso-b",
        |a| {
            let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
            let local = a.connection().identity().installation_id.clone();
            let mut w = agents["items"][0].clone();
            w["name"] = json!("worker");
            w["session"] = json!("worker");
            w["state"] = json!("busy");
            w["machine"]["id"] = json!(local);
            agents["items"] = json!([w]);
            a.route("GET", "/api/agents", FakeReply::ok(agents));
        },
        |b| {
            let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
            let local = b.connection().identity().installation_id.clone();
            let mut w = agents["items"][0].clone();
            w["name"] = json!("worker");
            w["session"] = json!("worker");
            w["state"] = json!("waiting_for_human");
            w["machine"]["id"] = json!(local);
            agents["items"] = json!([w]);
            b.route("GET", "/api/agents", FakeReply::ok(agents));
        },
        cx,
    );

    // Workspace A sees Profile A's "worker" as Working.
    wait_until(&mut two.vcx, two.window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.get("worker").state == AgentState::Working)
    });
    let pane_a = two
        .window
        .update(&mut two.vcx, |browser, window, cx| {
            let id = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .unwrap()
                .id
                .clone();
            assert!(browser.attach_into(&id, "worker", None, window, cx));
            id
        })
        .expect("attach worker in Workspace A");
    wait_for_save(two.window, &mut two.vcx);
    wait_for_terminal_text(two.window, &mut two.vcx, &pane_a, "WORKER_A_READY");
    focus_terminal_pane(two.window, &mut two.vcx, &pane_a);
    type_terminal_command(&mut two.vcx, "printf 'ONLY_IN_%s_111\\n' PROFILE_A");
    wait_for_terminal_text(two.window, &mut two.vcx, &pane_a, "ONLY_IN_PROFILE_A_111");

    // Switch to Workspace B: sees Profile B's "worker" as NeedsYou and attaches TmuxServer B.
    let ws_b = two.workspace_b.clone();
    two.select_workspace(&ws_b);
    wait_until(&mut two.vcx, two.window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.get("worker").state == AgentState::NeedsYou)
    });
    let pane_b = two
        .window
        .update(&mut two.vcx, |browser, window, cx| {
            let id = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .unwrap()
                .id
                .clone();
            assert!(browser.attach_into(&id, "worker", None, window, cx));
            id
        })
        .expect("attach worker in Workspace B");
    wait_for_save(two.window, &mut two.vcx);
    wait_for_terminal_text(two.window, &mut two.vcx, &pane_b, "WORKER_B_READY");
    focus_terminal_pane(two.window, &mut two.vcx, &pane_b);
    type_terminal_command(&mut two.vcx, "printf 'ONLY_IN_%s_222\\n' PROFILE_B");
    wait_for_terminal_text(two.window, &mut two.vcx, &pane_b, "ONLY_IN_PROFILE_B_222");

    // Verify strict tmux isolation between Profile A and Profile B.
    let cap_a = two
        .tmux_a
        .run(&["capture-pane", "-p", "-t", "=worker:"])
        .unwrap();
    let cap_b = two
        .tmux_b
        .run(&["capture-pane", "-p", "-t", "=worker:"])
        .unwrap();
    assert!(cap_a.contains("ONLY_IN_PROFILE_A_111") && !cap_a.contains("ONLY_IN_PROFILE_B_222"));
    assert!(cap_b.contains("ONLY_IN_PROFILE_B_222") && !cap_b.contains("ONLY_IN_PROFILE_A_111"));

    // Profile A restarts with a new instance_id: its /api/profile now advertises
    // the new instance_id (so old-instance handshakes fail with BindingMismatch)
    // and requests on the superseded binding return 409 binding_mismatch.
    let restarted_identity = json!({
        "protocol_version": 2,
        "backbone_version": agent_interface_roster::profiles::MINIMUM_BACKBONE.to_string(),
        "profile_id": two.backbone_a.profile_id(),
        "display_name": "iso-a",
        "instance_id": "instance-iso-a-restarted",
        "machine": {"id": two.backbone_a.connection().identity().installation_id, "name": "laptop"},
        "home": true,
    });
    two.backbone_a
        .route("GET", "/api/profile", FakeReply::ok(&restarted_identity));
    two.backbone_a.route(
        "GET",
        "/api/agents",
        FakeReply::json(
            409,
            json!({"detail": {"code": "binding_mismatch", "message": "Profile binding does not match."}}),
        ),
    );

    // Switch to Workspace A and verify it surfaces profile-unavailable.
    let ws_a = two.workspace_a.clone();
    two.select_workspace(&ws_a);
    wait_until(&mut two.vcx, two.window, |browser, _| {
        browser.active_agents().is_some_and(|agents| {
            agents.names().is_none() && agents.get("worker").state == AgentState::Unavailable
        })
    });

    // Switch back to Workspace B: its roster AND live terminal remain completely unaffected.
    two.select_workspace(&ws_b);
    two.window
        .read_with(&two.vcx, |browser, _| {
            let agents = browser.active_agents().expect("Workspace B agents intact");
            assert!(
                agents
                    .names()
                    .is_some_and(|names| names.iter().any(|n| n == "worker"))
            );
            assert_eq!(agents.get("worker").state, AgentState::NeedsYou);
        })
        .expect("verify Workspace B roster unaffected");
    focus_terminal_pane(two.window, &mut two.vcx, &pane_b);
    type_terminal_command(&mut two.vcx, "printf 'STILL_%s_333\\n' ALIVE_B");
    wait_for_terminal_text(two.window, &mut two.vcx, &pane_b, "STILL_ALIVE_B_333");
    assert!(terminal_screen_text(two.window, &two.vcx, &pane_b).contains("STILL_ALIVE_B_333"));

    two.close();
}

/// Scenario 17:
/// Reuses `TwoProfileBrowser`. Switch Workspace A's status-bar presence to
/// `Do not disturb` -> `PUT /api/presence` hits only Profile A, Workspace A
/// shows `Do not disturb`, and Workspace B keeps Profile B's independent presence.
#[gpui::test]
fn presence_switcher_updates_only_active_profile(cx: &mut TestAppContext) {
    let active_presence = json!({
        "state": "active",
        "set_at": "2026-11-28T22:15:00Z"
    });
    let mut two = TwoProfileBrowser::start(
        "pres-a",
        "pres-b",
        |a| {
            a.route("GET", "/api/presence", FakeReply::ok(&active_presence));
        },
        |b| {
            b.route("GET", "/api/presence", FakeReply::ok(&active_presence));
        },
        cx,
    );

    // Wait for both profiles' initial presence ("active") to load.
    wait_until(&mut two.vcx, two.window, |browser, _| {
        browser
            .active_agents()
            .and_then(|a| a.presence())
            .is_some_and(|p| p.state == PresenceState::Active)
    });
    let ws_b = two.workspace_b.clone();
    let ws_a = two.workspace_a.clone();
    two.select_workspace(&ws_b);
    wait_until(&mut two.vcx, two.window, |browser, _| {
        browser
            .active_agents()
            .and_then(|a| a.presence())
            .is_some_and(|p| p.state == PresenceState::Active)
    });
    two.select_workspace(&ws_a);

    // Configure Profile A to accept PUT /api/presence -> dnd (from presence.json fixture).
    two.backbone_a.route(
        "PUT",
        "/api/presence",
        FakeReply::raw(200, PRESENCE_FIXTURE),
    );
    two.backbone_a.route(
        "GET",
        "/api/presence",
        FakeReply::raw(200, PRESENCE_FIXTURE),
    );
    let cursor_a = two.backbone_a.request_cursor();
    let cursor_b = two.backbone_b.request_cursor();

    // Open status-bar presence menu on Workspace A and choose Do not disturb.
    two.window
        .update(&mut two.vcx, |browser, window, cx| {
            let conn_a = two.backbone_a.connection();
            browser.open_presence_menu(
                ws_a.clone(),
                conn_a,
                point(px(100.0), px(780.0)),
                window,
                cx,
            );
            browser.choose_presence(PresenceState::Dnd, cx);
        })
        .expect("switch Workspace A presence to Dnd");

    let put_req = wait_for_request(
        &two.backbone_a,
        &mut two.vcx,
        cursor_a,
        "PUT",
        "/api/presence",
    );
    assert_eq!(put_req.json(), json!({ "state": "dnd" }));

    // Wait for Workspace A's roster poll to reflect Do not disturb.
    wait_until(&mut two.vcx, two.window, |browser, _| {
        browser
            .active_agents()
            .and_then(|a| a.presence())
            .is_some_and(|p| p.state == PresenceState::Dnd)
    });

    // Verify Profile B received ZERO PUT /api/presence requests and retains its independent Active state.
    let puts_on_b: Vec<_> = two
        .backbone_b
        .requests()
        .into_iter()
        .skip(cursor_b)
        .filter(|req| req.method == "PUT" && req.path == "/api/presence")
        .collect();
    assert!(
        puts_on_b.is_empty(),
        "switching Workspace A presence must never PUT to Profile B; saw {puts_on_b:?}"
    );

    two.select_workspace(&ws_b);
    two.window
        .read_with(&two.vcx, |browser, _| {
            assert_eq!(
                browser
                    .active_agents()
                    .and_then(|a| a.presence())
                    .map(|p| p.state),
                Some(PresenceState::Active),
                "Workspace B must keep Profile B's independent presence"
            );
        })
        .expect("check Workspace B presence");

    two.close();
}
