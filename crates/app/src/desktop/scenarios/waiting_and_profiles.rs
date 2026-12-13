//! Waiting on You, machine join requests, Settings Profiles join, multi-profile
//! isolation, and presence black-box scenarios (13-17).
//!
//! Fixtures & contracts:
//! - `crates/roster/src/profiles/setup/fixtures/join-requests.json`
//! - `crates/roster/src/profiles/setup/fixtures/join-request-closed.json`
//! - `crates/roster/src/profiles/setup/fixtures/setup-event-discovered.json`
//! - `crates/roster/src/profiles/setup/fixtures/setup-event-joined.json`
//! - `crates/roster/src/views/fixtures/decisions.json`
//! - `crates/roster/src/views/fixtures/decision-actions.json`
//! - `crates/roster/src/views/fixtures/document-summary.json`
//! - `crates/roster/src/profiles/presence/fixtures/presence.json`
//! - `crates/roster/src/profiles/access/fixtures/agents.json`

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use agent_interface_roster::{
    profiles::presence::PresenceState, views::decisions::Target as DecisionTarget,
};
use gpui::{TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value, json};

use super::{
    TwoProfileBrowser, close_browser, focus_terminal_pane, open_bound_browser,
    route_default_backbone, terminal_screen_text, type_terminal_command, wait_for_request,
    wait_for_save, wait_for_sh_prompt_ready, wait_for_terminal_text, wait_until,
};
use crate::desktop::{
    agent_status::AgentState,
    join_requests,
    quick::Quick,
    settings_window::SettingsWindow,
    tests::{FakeBackbone, FakeReply, write_test_script},
    workspace_profiles::Route,
};

const JOIN_REQUESTS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/setup/fixtures/join-requests.json");
const JOIN_REQUEST_CLOSED_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/setup/fixtures/join-request-closed.json");
const SETUP_EVENT_DISCOVERED_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/setup/fixtures/setup-event-discovered.json");
const SETUP_EVENT_JOINED_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/setup/fixtures/setup-event-joined.json");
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

fn submit_shortcut_text() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-enter"
    } else {
        "ctrl-enter"
    }
}

/// Scenario 13:
/// `FakeBackbone` serves pending machine join requests (from `join-requests.json`
/// fixture) -> Browser marks bound workspace slot as needing attention ->
/// the Waiting on You quick view renders join-request cards via
/// `join_requests::card_summary` (shared with `join_requests::card()`) showing
/// machine name, expiry, and SHA256 fingerprint -> Approve and Deny send matching
/// POSTs with distinct `X-Backbone-Request-ID` headers, remove cards atomically,
/// and clear sidebar attention.
#[gpui::test]
fn machine_join_request_marks_workspace_and_approve_deny_send_requests(cx: &mut TestAppContext) {
    let tmux_dir = tempfile::tempdir().expect("dummy tmux dir");
    let tmux_socket = tmux_dir.path().join("tmux.sock");

    let backbone = FakeBackbone::start_with_tmux("jr-flow", Some(tmux_socket));
    route_default_backbone(&backbone);

    let reqs_json: Value =
        serde_json::from_str(JOIN_REQUESTS_FIXTURE).expect("parse join-requests fixture");
    let first = reqs_json["requests"][0].clone();
    let approve_id = first["id"].as_str().unwrap().to_owned();
    let approve_name = first["machine_name"].as_str().unwrap().to_owned();
    let approve_fp = first["fingerprint"].as_str().unwrap().to_owned();

    let mut second = first.clone();
    let deny_id = "0190c3a2c1107a3b8c9d0e1f2a3b9999".to_owned();
    second["id"] = json!(deny_id);
    second["machine_id"] =
        json!("9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e2f1a0b9c8d7e6f5a4b3c2d1e0f9a8b");
    second["machine_name"] = json!("vps-us-2");
    second["fingerprint"] = json!("SHA256:1122:3344:5566:7788:99AA:BBCC:DDEE:FF00");

    let mut approved_reply: Value = serde_json::from_str(JOIN_REQUEST_CLOSED_FIXTURE)
        .expect("parse join-request-closed fixture");
    approved_reply["id"] = json!(approve_id);
    approved_reply["outcome"] = json!("approved");
    let mut denied_reply = approved_reply.clone();
    denied_reply["id"] = json!(deny_id);
    denied_reply["outcome"] = json!("denied");

    let approve_path = format!("/api/profile/join-requests/{approve_id}/approve");
    let deny_path = format!("/api/profile/join-requests/{deny_id}/deny");

    // Hold pending requests in shared state so GET /api/profile/join-requests
    // transitions atomically ONLY when POST .../approve or POST .../deny runs.
    let pending = Arc::new(Mutex::new(vec![first, second]));
    {
        let pending = Arc::clone(&pending);
        backbone.route_fn("GET", "/api/profile/join-requests", move |_| {
            let items = pending.lock().unwrap().clone();
            FakeReply::ok(json!({ "requests": items }))
        });
    }
    {
        let pending = Arc::clone(&pending);
        let id = approve_id.clone();
        let reply = approved_reply.clone();
        backbone.route_fn("POST", &approve_path, move |req| {
            if !req
                .header("x-backbone-request-id")
                .is_some_and(|v| !v.is_empty())
            {
                return FakeReply::raw(400, "missing X-Backbone-Request-ID");
            }
            pending.lock().unwrap().retain(|item| item["id"] != id);
            FakeReply::ok(&reply)
        });
    }
    {
        let pending = Arc::clone(&pending);
        let id = deny_id.clone();
        let reply = denied_reply.clone();
        backbone.route_fn("POST", &deny_path, move |req| {
            if !req
                .header("x-backbone-request-id")
                .is_some_and(|v| !v.is_empty())
            {
                return FakeReply::raw(400, "missing X-Backbone-Request-ID");
            }
            pending.lock().unwrap().retain(|item| item["id"] != id);
            FakeReply::ok(&reply)
        });
    }

    let (dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);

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
            && browser.workspace_slot_needs_you_for_test(&ws_id, cx)
    });

    // Open Waiting on You in Browser so cards render with machine name, expiry, and SHA256 fingerprint.
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Decisions, window, cx);
        })
        .expect("open Waiting on You");
    vcx.refresh()
        .expect("draw Waiting on You with join requests");

    let requests_entity = window
        .read_with(&vcx, |browser, cx| {
            assert!(
                browser.workspace_slot_needs_you_for_test(&ws_id, cx),
                "bound workspace slot must show attention while join requests wait"
            );
            let (_, reqs, _) = browser.join_requests.get(&ws_id).expect("join requests");
            let waiting = &reqs.read(cx).waiting;
            assert_eq!(waiting.len(), 2);

            let (heading_0, until_0, fp_0) = join_requests::card_summary(&waiting[0]);
            assert_eq!(heading_0, format!("{approve_name} wants to join"));
            assert!(
                until_0.starts_with("until ") && until_0.contains(':'),
                "card expiry must format as 'until HH:MM'; got {until_0:?}"
            );
            assert_eq!(fp_0, approve_fp);
            assert!(fp_0.starts_with("SHA256:"));

            let (heading_1, until_1, fp_1) = join_requests::card_summary(&waiting[1]);
            assert_eq!(heading_1, "vps-us-2 wants to join");
            assert!(
                until_1.starts_with("until ") && until_1.contains(':'),
                "second card expiry must format as 'until HH:MM'; got {until_1:?}"
            );
            assert!(fp_1.starts_with("SHA256:"));
            assert_ne!(waiting[0].machine_id, waiting[1].machine_id);
            reqs.clone()
        })
        .expect("verify pending join request card formatting");

    // Approve first request -> POST .../approve with X-Backbone-Request-ID removes
    // only the approved card atomically inside the POST handler.
    let cursor = backbone.request_cursor();
    requests_entity.update(&mut vcx, |reqs, cx| {
        reqs.answer(&approve_id, true, cx);
    });
    let approve_req = wait_for_request(&backbone, &mut vcx, cursor, "POST", &approve_path);
    let approve_rid = approve_req
        .header("x-backbone-request-id")
        .filter(|v| !v.is_empty())
        .expect("Approve POST must include non-empty X-Backbone-Request-ID")
        .to_owned();
    wait_until(&mut vcx, window, |browser, cx| {
        let waiting = &requests_entity.read(cx).waiting;
        waiting.len() == 1
            && waiting[0].id == deny_id
            && browser.workspace_slot_needs_you_for_test(&ws_id, cx)
    });

    // Deny second request -> POST .../deny with a distinct X-Backbone-Request-ID,
    // clearing the queue atomically and removing sidebar attention.
    let cursor = backbone.request_cursor();
    requests_entity.update(&mut vcx, |reqs, cx| {
        reqs.answer(&deny_id, false, cx);
    });
    let deny_req = wait_for_request(&backbone, &mut vcx, cursor, "POST", &deny_path);
    let deny_rid = deny_req
        .header("x-backbone-request-id")
        .filter(|v| !v.is_empty())
        .expect("Deny POST must include non-empty X-Backbone-Request-ID")
        .to_owned();
    assert_ne!(
        approve_rid, deny_rid,
        "Approve and Deny must send distinct X-Backbone-Request-ID headers"
    );
    wait_until(&mut vcx, window, |browser, cx| {
        requests_entity.read(cx).waiting.is_empty()
            && !browser.workspace_slot_needs_you_for_test(&ws_id, cx)
    });

    close_browser(window, &mut vcx);
    drop(backbone);
    drop(tmux_dir);
    drop(dir);
}

/// Scenario 14:
/// Open the Waiting on You quick view, pick an option on a decision, follow the
/// linked Document source loaded from `decisions.json` into the empty pane,
/// reopen Waiting on You confirming the unsent draft stayed intact, then submit via simulated
/// Cmd-Enter/Ctrl-Enter so the closed decision leaves the queue.
#[gpui::test]
fn waiting_on_you_keeps_decision_draft_across_source_navigation_then_submits(
    cx: &mut TestAppContext,
) {
    let tmux_dir = tempfile::tempdir().expect("dummy tmux dir");
    let tmux_socket = tmux_dir.path().join("tmux.sock");

    let backbone = FakeBackbone::start_with_tmux("dec-nav", Some(tmux_socket));
    route_default_backbone(&backbone);

    let actions: Value =
        serde_json::from_str(DECISION_ACTIONS_FIXTURE).expect("parse decision actions");
    let accepted = actions["submit"]["response"]["results"][0].clone();
    let mut remaining: Value = serde_json::from_str(DECISIONS_FIXTURE).unwrap();
    remaining["items"]
        .as_array_mut()
        .unwrap()
        .retain(|d| d["decision_id"] != DECISION_BUILDS);

    // Transition GET /api/decisions to the closed queue atomically ONLY when
    // POST /api/decisions/answers validates and accepts the submission.
    let answered = Arc::new(AtomicBool::new(false));
    {
        let answered = Arc::clone(&answered);
        let after = remaining.clone();
        backbone.route_fn("GET", "/api/decisions", move |_| {
            if answered.load(Ordering::Acquire) {
                FakeReply::ok(&after)
            } else {
                FakeReply::raw(200, DECISIONS_FIXTURE)
            }
        });
    }
    {
        let answered = Arc::clone(&answered);
        let accepted = accepted.clone();
        backbone.route_fn("POST", "/api/decisions/answers", move |req| {
            let expected = json!({
                "answers": [{
                    "decision_id": DECISION_BUILDS,
                    "revision": 2,
                    "option_id": OPTION_RESUME
                }]
            });
            if serde_json::from_slice::<Value>(&req.body).ok() != Some(expected) {
                return FakeReply::raw(400, "unexpected decision answer payload");
            }
            answered.store(true, Ordering::Release);
            FakeReply::ok(json!({ "results": [accepted] }))
        });
    }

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

    let (dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);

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
            browser.open_quick(Quick::Decisions, window, cx);
        })
        .expect("open Waiting on You");

    wait_until(&mut vcx, window, |browser, cx| {
        browser.quick.shown().is_some_and(|vp| {
            vp.read(cx)
                .waiting_decision_ids()
                .is_some_and(|ids| ids.iter().any(|id| id == DECISION_BUILDS))
        })
    });
    let view_pane = window
        .read_with(&vcx, |browser, _| {
            browser.quick.shown().expect("quick view")
        })
        .expect("Waiting on You quick view");

    // Pick an option on the first decision.
    view_pane.update(&mut vcx, |pane, cx| {
        pane.pick_decision_option_for_test(DECISION_BUILDS, 2, OPTION_RESUME, cx);
    });
    vcx.refresh().expect("draw picked option");
    assert_eq!(
        view_pane.read_with(&vcx, |p, _| p.waiting_pick_option(DECISION_BUILDS)),
        Some(OPTION_RESUME.to_owned())
    );

    // Read the linked Document source directly from the loaded decision's `sources`
    // (parsed from decisions.json) instead of hand-building a Link.
    let doc_link = view_pane.read_with(&vcx, |pane, _| {
        pane.waiting_decision_sources(DECISION_BUILDS)
            .expect("loaded decision context links")
            .into_iter()
            .find(|link| matches!(link.target, DecisionTarget::Document { .. }))
            .expect("decision must include a Document source link")
    });
    assert!(
        matches!(
            &doc_link.target,
            DecisionTarget::Document { document_id } if document_id == LINKED_DOC_ID
        ),
        "unexpected Document source target: {:?}",
        doc_link.target
    );

    let doc_cursor = backbone.request_cursor();
    view_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.open_decision_link_for_test(&doc_link, window, cx);
    });
    wait_for_request(&backbone, &mut vcx, doc_cursor, "GET", &rev_path);
    wait_for_request(&backbone, &mut vcx, doc_cursor, "GET", "/api/documents/41");

    // The linked Document opens in the empty pane, and the quick view closes.
    wait_for_save(window, &mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.quick.open().is_none()
            && browser.views.get(&pane_id).is_some_and(|(vp, _)| {
                let p = vp.read(cx);
                p.open_document_id() == Some(41) && p.open_document_served_html().is_some()
            })
    });
    let doc_pane = window
        .read_with(&vcx, |browser, _| browser.views[&pane_id].0.clone())
        .expect("Documents pane");
    assert_eq!(
        doc_pane.read_with(&vcx, |p, _| p.open_document_title()),
        Some("How the queue works".to_owned())
    );

    // Return to Waiting on You and confirm the unsent draft stayed intact.
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Decisions, window, cx);
        })
        .expect("reopen Waiting on You");
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .quick
            .shown()
            .is_some_and(|vp| vp == view_pane && vp.read(cx).waiting_decision_ids().is_some())
    });
    assert_eq!(
        view_pane.read_with(&vcx, |p, _| p.waiting_pick_option(DECISION_BUILDS)),
        Some(OPTION_RESUME.to_owned()),
        "unsent decision draft must survive opening the linked Document and coming back"
    );

    // Submit via real simulated shortcut (Cmd-Enter / Ctrl-Enter) through Browser's key router.
    // GET /api/decisions flips to the closed queue atomically inside POST /api/decisions/answers.
    window
        .update(&mut vcx, |browser, window, cx| {
            if let Some(focus) = browser.navigation.clone() {
                window.focus(&focus, cx);
            }
        })
        .expect("focus Browser navigation for shortcut");
    vcx.refresh().expect("draw focused Waiting on You");

    let submit_cursor = backbone.request_cursor();
    vcx.simulate_keystrokes(submit_shortcut_text());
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
    assert!(answered.load(Ordering::Acquire));
    wait_until(&mut vcx, window, |_, cx| {
        let p = view_pane.read(cx);
        !p.waiting_is_sending()
            && p.waiting_sent_summary().is_some()
            && p.waiting_decision_ids()
                .is_some_and(|ids| !ids.iter().any(|id| id == DECISION_BUILDS))
    });

    close_browser(window, &mut vcx);
    drop(backbone);
    drop(tmux_dir);
    drop(dir);
}

/// Scenario 15:
/// Open Settings in a standalone test window (`Settings -> Profiles`), click `Join a profile`,
/// wait for initial discovery to settle, open the join-code field, type a valid
/// join code via `simulate_input` against a fake `backbone` CLI script serving the
/// `setup-event-joined.json` fixture, verify join completes as `Joined`, and
/// returning to `Profiles` lists the joined profile.
#[gpui::test]
fn settings_profiles_join_with_code_completes_and_refreshes_profiles(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("fake backbone cli dir");
    let state_file = dir.path().join("joined.flag");
    let capture_file = dir.path().join("captured-setup-requests.jsonl");

    let mut discovered_payload: Value = serde_json::from_str(SETUP_EVENT_DISCOVERED_FIXTURE)
        .expect("parse setup-event-discovered fixture");
    discovered_payload["request_id"] = json!("__REQ_ID__");
    discovered_payload["data"]["profiles"] = json!([]);

    let mut joined_payload: Value =
        serde_json::from_str(SETUP_EVENT_JOINED_FIXTURE).expect("parse setup-event-joined fixture");
    joined_payload["request_id"] = json!("__REQ_ID__");
    joined_payload["data"]["backbone_dir"] = json!(dir.path());
    joined_payload["data"]["profile"]["socket"] = json!(dir.path().join("team.sock"));
    joined_payload["data"]["profile"]["tmux_socket"] = json!(dir.path().join("team-tmux.sock"));

    let mut listed_profile = joined_payload["data"]["profile"].clone();
    listed_profile["state"] = json!("serving");
    let joined_profile_list = json!({ "profiles": [listed_profile] });

    std::fs::write(
        dir.path().join("discovered.json"),
        discovered_payload.to_string(),
    )
    .unwrap();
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
    printf '%s\n' "$req" >> "{capture}"
    req_id=$(printf '%s' "$req" | /usr/bin/sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
    case "$req" in
        *'"action":"discover_profiles"'*)
            /usr/bin/sed "s/__REQ_ID__/$req_id/g" "$base/discovered.json"
            printf '\n'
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
        capture = capture_file.display(),
    );
    let executable = write_test_script(dir.path(), "backbone", &script);
    let client = crate::profiles::Client::new(executable, "/usr/bin:/bin".into())
        .expect("fake backbone CLI client");

    // Open Settings in a standalone test window and switch to Settings -> Profiles.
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

    // Wait for initial network discovery to finish before opening the code field.
    wait_until(&mut vcx, window, |_, cx| !join_pane.read(cx).is_looking());

    // Open the join-code field, type the code via simulate_input, and press Enter.
    join_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.ask_for_code_for_test(window, cx);
    });
    vcx.refresh().expect("draw join code input");
    vcx.simulate_input("JOIN-TEAM-2026");
    vcx.refresh().expect("draw typed join code");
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

    // Verify the exact JSON request passed to `backbone setup --file ...` carried
    // `action == "join_profile"` and the exact typed join code.
    let captured: Vec<Value> = std::fs::read_to_string(&capture_file)
        .expect("read captured setup requests")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("parse captured setup JSON"))
        .collect();
    let join_req = captured
        .iter()
        .find(|req| req["action"] == "join_profile")
        .expect("captured join_profile CLI request");
    assert_eq!(join_req["join"]["by"], "code");
    assert_eq!(join_req["join"]["code"], "JOIN-TEAM-2026");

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
/// that profile's tmux server; then Profile A restarts with a new `instance_id`
/// on `GET /api/profile` (keeping `/api/agents` at 200) and reconciles ->
/// Workspace A becomes `Route::Unavailable` (`profile_content_unavailable() == true`)
/// with its terminal pane retired, while Workspace B stays `Route::Bound` with its
/// original `connection_key` unchanged and its roster + live tmux terminal keep working.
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
            let mut remote = agents["items"][0].clone();
            remote["name"] = json!("remote-probe");
            remote["session"] = json!("remote-probe");
            remote["state"] = json!("busy");
            remote["machine"] = json!({
                "id": "machine-remote-iso-a",
                "name": "build-a",
            });
            agents["items"] = json!([w, remote]);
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

    // Install a fake `backbone profiles show --json -- <id>` CLI client that reports
    // Profile A's original `instance_id` so reconciling against a restarted `/api/profile`
    // fails handshake with `BindingMismatch`.
    let cli_dir = tempfile::tempdir().expect("fake profile cli dir");
    let show_a_path = cli_dir
        .path()
        .join(format!("{}.json", two.backbone_a.profile_id()));
    let mut show_a = json!({
        "state": "serving",
        "protocol_version": 2,
        "profile_id": two.backbone_a.profile_id(),
        "display_name": "iso-a",
        "instance_id": two.backbone_a.identity_json()["instance_id"],
        "machine": {"id": two.backbone_a.connection().identity().installation_id},
        "socket": two.backbone_a.socket_path(),
        "tmux_socket": two.tmux_a.as_ref().unwrap().socket().unwrap(),
        "credential_reference": {"type": "socket"},
    });
    std::fs::write(&show_a_path, show_a.to_string()).unwrap();
    let cli_script = format!(
        r#"#!/bin/sh
base="{base}"
if [ "$1" = "profiles" ] && [ "$2" = "show" ] && [ "$3" = "--json" ] && [ "$4" = "--" ]; then
    /bin/cat "$base/$5.json"
    exit 0
fi
exit 9
"#,
        base = cli_dir.path().display()
    );
    let cli_exec = write_test_script(cli_dir.path(), "backbone", &cli_script);
    let profile_client = crate::profiles::Client::new(cli_exec, "/usr/bin:/bin".into())
        .expect("profile discovery client");
    two.window
        .update(&mut two.vcx, |browser, _, _| {
            browser.profile_client = Some(Ok(profile_client));
        })
        .expect("install fake profile client");

    // Workspace A sees Profile A's "worker" as Working.
    let ws_a = two.workspace_a.clone();
    wait_until(&mut two.vcx, two.window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.get("worker").state == AgentState::Working)
    });
    let conn_a_key_before = two
        .window
        .read_with(&two.vcx, |browser, _| {
            let space_a = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .workspaces
                .iter()
                .find(|w| w.id == ws_a)
                .unwrap();
            match browser.workspace_profiles.route(space_a) {
                Route::Bound(conn) => conn.connection_key(),
                _ => panic!("Workspace A must start Bound"),
            }
        })
        .expect("capture Workspace A initial connection key");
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
    wait_for_sh_prompt_ready(two.window, &mut two.vcx, &pane_a);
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
    let conn_b_key = two
        .window
        .read_with(&two.vcx, |browser, _| {
            let space_b = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .workspaces
                .iter()
                .find(|w| w.id == ws_b)
                .unwrap();
            match browser.workspace_profiles.route(space_b) {
                Route::Bound(conn) => conn.connection_key(),
                _ => panic!("Workspace B must be Bound"),
            }
        })
        .expect("capture Workspace B connection key");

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
    wait_for_sh_prompt_ready(two.window, &mut two.vcx, &pane_b);
    type_terminal_command(&mut two.vcx, "printf 'ONLY_IN_%s_222\\n' PROFILE_B");
    wait_for_terminal_text(two.window, &mut two.vcx, &pane_b, "ONLY_IN_PROFILE_B_222");

    // Verify strict tmux isolation between Profile A and Profile B.
    let cap_a = two
        .tmux_a
        .as_ref()
        .unwrap()
        .run(&["capture-pane", "-p", "-t", "=worker:"])
        .unwrap();
    let cap_b = two
        .tmux_b
        .as_ref()
        .unwrap()
        .run(&["capture-pane", "-p", "-t", "=worker:"])
        .unwrap();
    assert!(cap_a.contains("ONLY_IN_PROFILE_A_111") && !cap_a.contains("ONLY_IN_PROFILE_B_222"));
    assert!(cap_b.contains("ONLY_IN_PROFILE_B_222") && !cap_b.contains("ONLY_IN_PROFILE_A_111"));

    // Profile A restarts: derive `/api/profile` directly from baseline identity
    // overriding ONLY `instance_id`, while keeping `/api/agents` returning 200.
    let mut restarted_identity = two.backbone_a.identity_json();
    restarted_identity["instance_id"] = json!("instance-iso-a-restarted");
    let profile_cursor = two.backbone_a.request_cursor();
    two.backbone_a
        .route("GET", "/api/profile", FakeReply::ok(&restarted_identity));

    // Switch to Workspace A and open a remote-machine agent on Profile A.
    // Opening a remote terminal runs `Connection::open_terminal` -> `handshake(Some(instance))`
    // against `/api/profile`, detects the changed `instance_id` as `BindingMismatch` ->
    // `AddrNotAvailable`, and emits `RefreshProfile` naturally through `LiveTerminal` ->
    // `expire_connection` -> `reconcile` -> `Route::Unavailable` & `retire_profile_panes`.
    two.select_workspace(&ws_a);
    two.window
        .update(&mut two.vcx, |browser, window, cx| {
            let target = browser
                .agent_target("remote-probe")
                .expect("Profile A remote-probe target");
            assert_eq!(
                target.remote_profile.as_deref(),
                Some(two.backbone_a.profile_id())
            );
            browser.go_to_agent_target(&target, window, cx);
        })
        .expect("open remote-probe in Workspace A to detect instance restart");
    wait_for_save(two.window, &mut two.vcx);

    wait_for_request(
        &two.backbone_a,
        &mut two.vcx,
        profile_cursor,
        "GET",
        "/api/profile",
    );

    // Wait for Workspace A to become Route::Unavailable (`profile_content_unavailable() == true`)
    // and for its terminal pane to be retired.
    wait_until(&mut two.vcx, two.window, |browser, _| {
        let space_a = browser
            .layout
            .as_ref()
            .unwrap()
            .model()
            .workspaces
            .iter()
            .find(|w| w.id == ws_a)
            .unwrap();
        matches!(
            browser.workspace_profiles.route(space_a),
            Route::Unavailable
        ) && browser.profile_content_unavailable()
            && !browser.terminals.contains_key(&pane_a)
    });

    // Switch back to Workspace B: its route stays Bound with its original connection_key
    // unchanged, and its roster AND live terminal remain completely unaffected.
    two.select_workspace(&ws_b);
    two.window
        .read_with(&two.vcx, |browser, _| {
            let space_b = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .workspaces
                .iter()
                .find(|w| w.id == ws_b)
                .unwrap();
            assert!(
                matches!(
                    browser.workspace_profiles.route(space_b),
                    Route::Bound(conn) if conn.connection_key() == conn_b_key
                ),
                "Workspace B must retain its original Bound connection_key"
            );
            assert!(!browser.profile_content_unavailable());
            let agents = browser.active_agents().expect("Workspace B agents intact");
            assert!(
                agents
                    .names()
                    .is_some_and(|names| names.iter().any(|n| n == "worker"))
            );
            assert_eq!(agents.get("worker").state, AgentState::NeedsYou);
        })
        .expect("verify Workspace B roster and connection unaffected");
    focus_terminal_pane(two.window, &mut two.vcx, &pane_b);
    type_terminal_command(&mut two.vcx, "printf 'STILL_%s_333\\n' ALIVE_B");
    wait_for_terminal_text(two.window, &mut two.vcx, &pane_b, "STILL_ALIVE_B_333");
    assert!(terminal_screen_text(two.window, &two.vcx, &pane_b).contains("STILL_ALIVE_B_333"));

    // Update the fake `backbone profiles show` CLI to report the restarted instance_id,
    // click Retry connection (`retry_profile`) on Workspace A, and verify Workspace A
    // rebinds to `Route::Bound` with a NEW `connection_key` while Workspace B still
    // keeps its original `conn_b_key` unchanged.
    show_a["instance_id"] = json!("instance-iso-a-restarted");
    std::fs::write(&show_a_path, show_a.to_string()).unwrap();

    two.select_workspace(&ws_a);
    let retry_cursor = two.backbone_a.request_cursor();
    two.window
        .update(&mut two.vcx, |browser, _, cx| {
            let origin = browser.selected_navigation_origin();
            browser.retry_profile(origin.as_ref(), cx);
        })
        .expect("retry Profile A connection");
    wait_for_request(
        &two.backbone_a,
        &mut two.vcx,
        retry_cursor,
        "GET",
        "/api/profile",
    );
    wait_until(&mut two.vcx, two.window, |browser, _| {
        let space_a = browser
            .layout
            .as_ref()
            .unwrap()
            .model()
            .workspaces
            .iter()
            .find(|w| w.id == ws_a)
            .unwrap();
        matches!(
            browser.workspace_profiles.route(space_a),
            Route::Bound(conn) if conn.connection_key() != conn_a_key_before
        ) && !browser.profile_content_unavailable()
    });
    two.window
        .read_with(&two.vcx, |browser, _| {
            let space_b = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .workspaces
                .iter()
                .find(|w| w.id == ws_b)
                .unwrap();
            assert!(
                matches!(
                    browser.workspace_profiles.route(space_b),
                    Route::Bound(conn) if conn.connection_key() == conn_b_key
                ),
                "Workspace B must still retain its original Bound connection_key after Workspace A rebinds"
            );
        })
        .expect("verify Workspace B connection_key unchanged after Workspace A retry");

    two.close();
    drop(cli_dir);
}

/// Scenario 17:
/// Reuses `TwoProfileBrowser`. Initial presence comes from `presence.json` with
/// distinct states per profile (`active` on A, `reachable` on B). Switch Workspace A's
/// status-bar presence to `Do not disturb` through `Browser`'s status-bar presence
/// resolution -> `PUT /api/presence` hits only Profile A, Workspace A shows
/// `Do not disturb`, and Workspace B keeps Profile B's independent `Reachable` state.
#[gpui::test]
fn presence_switcher_updates_only_active_profile(cx: &mut TestAppContext) {
    let base_presence: Value =
        serde_json::from_str(PRESENCE_FIXTURE).expect("parse presence.json fixture");
    let mut active_presence = base_presence.clone();
    active_presence["state"] = json!("active");
    let dnd_presence = base_presence.clone();
    let mut reachable_presence = base_presence;
    reachable_presence["state"] = json!("reachable");

    // Hold Profile A's presence in shared state so GET /api/presence transitions
    // to `dnd` atomically ONLY inside PUT /api/presence.
    let presence_a = Arc::new(Mutex::new(active_presence));
    let mut two = TwoProfileBrowser::start_without_tmux(
        "pres-a",
        "pres-b",
        |a| {
            {
                let presence_a = Arc::clone(&presence_a);
                a.route_fn("GET", "/api/presence", move |_| {
                    FakeReply::ok(presence_a.lock().unwrap().clone())
                });
            }
            {
                let presence_a = Arc::clone(&presence_a);
                let dnd = dnd_presence.clone();
                a.route_fn("PUT", "/api/presence", move |req| {
                    if serde_json::from_slice::<Value>(&req.body).ok()
                        != Some(json!({ "state": "dnd" }))
                    {
                        return FakeReply::raw(400, "unexpected presence payload");
                    }
                    *presence_a.lock().unwrap() = dnd.clone();
                    FakeReply::ok(&dnd)
                });
            }
        },
        |b| {
            b.route("GET", "/api/presence", FakeReply::ok(&reachable_presence));
        },
        cx,
    );

    // Wait for both profiles' distinct initial presence states to load in the status bar.
    wait_until(&mut two.vcx, two.window, |browser, _| {
        browser.status_bar_presence_state() == Some(PresenceState::Active)
    });
    let ws_b = two.workspace_b.clone();
    let ws_a = two.workspace_a.clone();
    two.select_workspace(&ws_b);
    wait_until(&mut two.vcx, two.window, |browser, _| {
        browser.status_bar_presence_state() == Some(PresenceState::Reachable)
    });
    two.select_workspace(&ws_a);
    assert_eq!(
        two.window
            .read_with(&two.vcx, |browser, _| browser.status_bar_presence_state())
            .unwrap(),
        Some(PresenceState::Active)
    );

    let cursor_a = two.backbone_a.request_cursor();
    let cursor_b = two.backbone_b.request_cursor();

    // Open status-bar presence menu via Browser's own `status_bar_presence()` resolution
    // and choose Do not disturb (never hand-passing a Connection).
    two.window
        .update(&mut two.vcx, |browser, window, cx| {
            assert!(
                browser.open_status_presence_menu(window, cx),
                "active bound workspace must open status-bar presence menu"
            );
            browser.choose_status_presence(PresenceState::Dnd, cx);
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
    assert_eq!(presence_a.lock().unwrap()["state"], "dnd");

    // Wait for Workspace A's status bar to reflect Do not disturb.
    wait_until(&mut two.vcx, two.window, |browser, _| {
        browser.status_bar_presence_state() == Some(PresenceState::Dnd)
    });

    // Verify Profile B received ZERO PUT /api/presence requests and retains its independent Reachable state.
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
                browser.status_bar_presence_state(),
                Some(PresenceState::Reachable),
                "Workspace B must keep Profile B's independent Reachable presence"
            );
        })
        .expect("check Workspace B presence");

    two.close();
}

/// Switching to a workspace on another profile parks Waiting on You while it
/// holds unsent answers or an unconfirmed submission, restoring both the draft
/// and the original submission `X-Backbone-Request-ID` when returning. Once the
/// retry succeeds and no unsent work remains, leaving again drops the view.
#[gpui::test]
fn switching_profiles_retains_decisions_answers_and_unconfirmed_retry(cx: &mut TestAppContext) {
    let open_decisions: Value =
        serde_json::from_str(DECISIONS_FIXTURE).expect("parse decisions.json");
    let actions: Value =
        serde_json::from_str(DECISION_ACTIONS_FIXTURE).expect("parse decision-actions.json");
    let accepted = actions["submit"]["response"]["results"][0].clone();
    let mut after_submit = open_decisions.clone();
    after_submit["items"]
        .as_array_mut()
        .unwrap()
        .retain(|item| item["decision_id"] != DECISION_BUILDS);
    let answered = Arc::new(AtomicBool::new(false));
    let attempts = Arc::new(AtomicUsize::new(0));

    let mut two = TwoProfileBrowser::start_without_tmux(
        "dec-park-a",
        "dec-park-b",
        |a| {
            let open_decisions = open_decisions.clone();
            let after_submit = after_submit.clone();
            let answered_get = Arc::clone(&answered);
            a.route_fn("GET", "/api/decisions", move |_| {
                if answered_get.load(Ordering::Acquire) {
                    FakeReply::ok(after_submit.clone())
                } else {
                    FakeReply::ok(open_decisions.clone())
                }
            });
            let answered_post = Arc::clone(&answered);
            let attempts_post = Arc::clone(&attempts);
            let accepted = accepted.clone();
            a.route_fn("POST", "/api/decisions/answers", move |_| {
                if attempts_post.fetch_add(1, Ordering::AcqRel) == 0 {
                    FakeReply::json(500, json!({ "detail": { "message": "temporary outage" } }))
                } else {
                    answered_post.store(true, Ordering::Release);
                    FakeReply::ok(json!({ "results": [accepted.clone()] }))
                }
            });
        },
        |_b| {},
        cx,
    );
    let ws_a = two.workspace_a.clone();
    let ws_b = two.workspace_b.clone();

    // Open Waiting on You on Profile A and pick an answer.
    let decisions_pane = two
        .window
        .update(&mut two.vcx, |browser, window, cx| {
            browser.open_quick(Quick::Decisions, window, cx);
            browser.quick.shown().expect("Waiting on You shown")
        })
        .expect("open Waiting on You");
    wait_until(&mut two.vcx, two.window, |_, cx| {
        decisions_pane
            .read(cx)
            .waiting_decision_ids()
            .is_some_and(|ids| ids.iter().any(|id| id == DECISION_BUILDS))
    });
    two.window
        .update(&mut two.vcx, |_, _, cx| {
            decisions_pane.update(cx, |pane, cx| {
                pane.pick_decision_option_for_test(DECISION_BUILDS, 2, OPTION_RESUME, cx);
            });
        })
        .expect("pick decision option");
    two.vcx.refresh().expect("draw picked option");

    // Switch to Profile B: Waiting on You closes and parks hidden with the unsent answer.
    two.select_workspace(&ws_b);
    two.window
        .read_with(&two.vcx, |browser, cx| {
            assert!(browser.quick.open().is_none());
            assert!(!browser.quick.keeps(Quick::Decisions));
            assert_eq!(browser.quick.parked_count(), 1);
            assert!(!decisions_pane.read(cx).visibility().get());
        })
        .expect("verify parked with unsent answer");

    // Return to Profile A: Waiting on You restores the exact pane and picked option.
    two.select_workspace(&ws_a);
    two.window
        .update(&mut two.vcx, |browser, window, cx| {
            browser.open_quick(Quick::Decisions, window, cx);
            let restored = browser.quick.shown().expect("Waiting on You restored");
            assert_eq!(restored, decisions_pane);
            assert_eq!(
                restored.read(cx).waiting_pick_option(DECISION_BUILDS),
                Some(OPTION_RESUME.to_owned())
            );
            if let Some(focus) = browser.navigation.clone() {
                window.focus(&focus, cx);
            }
        })
        .expect("reopen restored Waiting on You");
    two.vcx.refresh().expect("draw focused Waiting on You");

    // First submission returns 500 -> becomes an unconfirmed retry batch.
    let first_cursor = two.backbone_a.request_cursor();
    two.vcx.simulate_keystrokes(submit_shortcut_text());
    let first_post = wait_for_request(
        &two.backbone_a,
        &mut two.vcx,
        first_cursor,
        "POST",
        "/api/decisions/answers",
    );
    let first_request_id = first_post
        .header("x-backbone-request-id")
        .expect("X-Backbone-Request-ID header on first try")
        .to_owned();
    wait_until(&mut two.vcx, two.window, |_, cx| {
        let p = decisions_pane.read(cx);
        !p.waiting_is_sending() && p.waiting_has_unconfirmed()
    });

    // Switch to Profile B and back: the unconfirmed retry batch must survive intact.
    two.select_workspace(&ws_b);
    two.window
        .read_with(&two.vcx, |browser, _| {
            assert_eq!(browser.quick.parked_count(), 1);
        })
        .expect("verify parked with unconfirmed retry");
    two.select_workspace(&ws_a);
    two.window
        .update(&mut two.vcx, |browser, window, cx| {
            browser.open_quick(Quick::Decisions, window, cx);
            let restored = browser.quick.shown().expect("Waiting on You restored");
            assert_eq!(restored, decisions_pane);
            assert!(restored.read(cx).waiting_has_unconfirmed());
            if let Some(focus) = browser.navigation.clone() {
                window.focus(&focus, cx);
            }
        })
        .expect("reopen Waiting on You for retry");
    two.vcx.refresh().expect("draw unconfirmed Waiting on You");

    // Retry submission sends the exact same X-Backbone-Request-ID and payload.
    let retry_cursor = two.backbone_a.request_cursor();
    two.vcx.simulate_keystrokes(submit_shortcut_text());
    let retry_post = wait_for_request(
        &two.backbone_a,
        &mut two.vcx,
        retry_cursor,
        "POST",
        "/api/decisions/answers",
    );
    assert_eq!(
        retry_post.header("x-backbone-request-id"),
        Some(first_request_id.as_str()),
        "retrying after switching profiles must keep the original request ID"
    );
    assert_eq!(retry_post.json(), first_post.json());
    wait_until(&mut two.vcx, two.window, |_, cx| {
        let p = decisions_pane.read(cx);
        !p.waiting_is_sending()
            && !p.waiting_has_unconfirmed()
            && p.waiting_sent_summary().is_some()
    });

    // Once settled with no remaining unsent work, switching profiles drops Waiting on You.
    two.select_workspace(&ws_b);
    two.window
        .read_with(&two.vcx, |browser, _| {
            assert_eq!(browser.quick.parked_count(), 0);
            assert!(!browser.quick.keeps(Quick::Decisions));
        })
        .expect("settled Waiting on You is not parked");

    two.close();
}
