//! Access fail-closed, partial lock, stale revision, and confinement mode
//! black-box scenarios (11-12).
//!
//! Fixtures & contracts:
//! - `crates/roster/src/profiles/access/fixtures/agents.json`
//! - `SECURITY.md` (fail-closed access schema/mode/capability checks and
//!   skip-prompts clearing on confinement switch)

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use agent_interface_roster::profiles::access::{Capability, Grant, Mode, RepositoryAccess};
use agent_interface_test_support::TmuxServer;
use gpui::{Entity, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value, json};

use super::{
    TwoProfileBrowser, close_browser, open_bound_browser, route_default_core, start_tmux_session,
    wait_for_request, wait_for_save, wait_for_terminal_text, wait_until,
};
#[cfg(debug_assertions)]
use super::{assert_free_part_expands, is_expanded, press};
use crate::desktop::{
    Browser,
    agent_groups::HeldRow,
    quick::Quick,
    tests::{FakeCore, FakeReply},
    views::ViewPane,
};

const AGENTS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/access/fixtures/agents.json");

const UNKNOWN_GRANT_ID: &str = "019c0000000070008000000000009999";

fn all_consequences() -> serde_json::Map<String, Value> {
    let mut map = serde_json::Map::new();
    for cap in Capability::ALL {
        map.insert(
            cap.key().to_owned(),
            Value::String(format!("Controls {} access.", cap.key())),
        );
    }
    map
}

pub(super) fn access_record_from_fixture(agents_json: &Value, name: &str) -> Value {
    let mut record = agents_json["items"]
        .as_array()
        .expect("agents items")
        .iter()
        .find(|item| item["name"] == name)
        .cloned()
        .unwrap_or_else(|| panic!("fixture missing {name}"));
    record["consequences"] = Value::Object(all_consequences());
    record
}

fn find_access_view(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
) -> Entity<ViewPane> {
    wait_until(vcx, window, |browser, cx| {
        browser
            .quick
            .shown()
            .is_some_and(|vp| vp.read(cx).has_access_pane())
    });
    window
        .read_with(vcx, |browser, _| {
            browser.quick.shown().expect("Access quick view mounted")
        })
        .expect("read Access quick view")
}

/// Scenario 11:
/// Open Access from bound Browser.
/// - Three distinct fail-closed agents (`agent-bad-schema` with schema_version 99,
///   `agent-bad-mode` with unknown mode `"container"`, `agent-missing-cap` missing
///   the `docker` capability key) each lock read-only as a whole, omit the
///   add-repository affordance, and send zero write requests.
/// - Switch to Agent Y with an unknown grant -> only that grant row is partitioned
///   under OTHER ACCESS with no revoke/change control, while adding a valid grant
///   sends the atomic mutation (`POST /api/agents/agent-y/grant`).
/// - FakeCore replies `409 stale_revision` carrying rev 2 -> open draft stays
///   intact, refusal names what changed, and record refreshes to rev 2.
#[gpui::test]
fn access_fail_closed_partial_lock_and_stale_revision_refusal(cx: &mut TestAppContext) {
    let tmux_dir = tempfile::tempdir().expect("dummy tmux dir");
    let tmux_socket = tmux_dir.path().join("tmux.sock");

    let core = FakeCore::start_with_tmux("acc-lock", Some(tmux_socket));
    route_default_core(&core);

    let mut agents_json: Value = serde_json::from_str(AGENTS_FIXTURE).expect("parse agents");
    let local_machine = core.connection().identity().installation_id.clone();

    let template = agents_json["items"][0].clone();

    // 1. Unsupported schema_version (valid mode, all capability keys present).
    let mut bad_schema = template.clone();
    bad_schema["name"] = json!("agent-bad-schema");
    bad_schema["session"] = json!("agent-bad-schema");
    bad_schema["machine"]["id"] = json!(local_machine);
    bad_schema["access_schema_version"] = json!(99);

    // 2. Unknown mode (valid schema_version, all capability keys present).
    let mut bad_mode = template.clone();
    bad_mode["name"] = json!("agent-bad-mode");
    bad_mode["session"] = json!("agent-bad-mode");
    bad_mode["machine"]["id"] = json!(local_machine);
    bad_mode["mode"] = json!("container");

    // 3. Missing required capability key (valid schema_version and mode).
    let mut missing_cap = template;
    missing_cap["name"] = json!("agent-missing-cap");
    missing_cap["session"] = json!("agent-missing-cap");
    missing_cap["machine"]["id"] = json!(local_machine);
    missing_cap["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("docker");

    // 4. Agent Y: valid schema/mode/capabilities, plus one unknown grant row.
    let mut agent_y = agents_json["items"][1].clone();
    agent_y["name"] = json!("agent-y");
    agent_y["session"] = json!("agent-y");
    agent_y["machine"]["id"] = json!(local_machine);
    agent_y["access_revision"] = json!(1);
    agent_y["execution_access"]["grants"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id": UNKNOWN_GRANT_ID,
            "grant": {
                "kind": "cloud_bucket",
                "bucket": "prod-secrets",
                "access": "read"
            },
            "status": "active_in_launch",
            "agent_machine": local_machine,
            "agent_machine_name": "laptop",
            "granted_at": "2026-11-10T09:05:00Z",
            "granted_by": null,
            "status_detail": null
        }));

    agents_json["items"] = json!([bad_schema, bad_mode, missing_cap, agent_y]);
    let bad_schema_access = access_record_from_fixture(&agents_json, "agent-bad-schema");
    let bad_mode_access = access_record_from_fixture(&agents_json, "agent-bad-mode");
    let missing_cap_access = access_record_from_fixture(&agents_json, "agent-missing-cap");
    let agent_y_access = access_record_from_fixture(&agents_json, "agent-y");

    core.route("GET", "/api/agents", FakeReply::ok(&agents_json));
    core.route(
        "GET",
        "/api/agents/agent-bad-schema/access",
        FakeReply::ok(&bad_schema_access),
    );
    core.route(
        "GET",
        "/api/agents/agent-bad-mode/access",
        FakeReply::ok(&bad_mode_access),
    );
    core.route(
        "GET",
        "/api/agents/agent-missing-cap/access",
        FakeReply::ok(&missing_cap_access),
    );
    core.route(
        "GET",
        "/api/agents/agent-y/access",
        FakeReply::ok(&agent_y_access),
    );

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);

    // Open Access from bound Browser.
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Access, window, cx);
        })
        .expect("open Access from Browser");

    let view_pane = find_access_view(window, &mut vcx);

    // Check each of the three fail-closed guards independently so no guard masks another.
    let write_cursor = core.request_cursor();
    for (idx, name) in ["agent-bad-schema", "agent-bad-mode", "agent-missing-cap"]
        .into_iter()
        .enumerate()
    {
        if idx > 0 {
            let sel_cursor = core.request_cursor();
            view_pane.update_in(&mut vcx, |pane, window, cx| {
                pane.access_select_agent_for_test(name, window, cx);
            });
            wait_for_request(
                &core,
                &mut vcx,
                sel_cursor,
                "GET",
                &format!("/api/agents/{name}/access"),
            );
        }
        wait_until(&mut vcx, window, |_, cx| {
            let p = view_pane.read(cx);
            p.access_selected_agent(cx).as_deref() == Some(name)
                && p.access_agent(name, cx)
                    .is_some_and(|a| !a.consequences.is_empty())
        });
        view_pane.read_with(&vcx, |pane, cx| {
            assert_eq!(pane.access_selected_agent(cx).as_deref(), Some(name));
            let record = pane
                .access_agent(name, cx)
                .expect("fail-closed agent loaded");
            assert!(
                !record.writable(),
                "{name} must fail closed (read-only as a whole)"
            );
            assert!(
                !pane.access_offers_add_repo(name, cx),
                "read-only fail-closed {name} must not offer the add-repository affordance"
            );
            if name == "agent-bad-mode" {
                assert_eq!(record.mode, Mode::Unknown);
            }
        });
        // Exercise real write handlers on the read-only record so the fenced
        // zero-writes check below proves mutations are genuinely refused.
        view_pane.update_in(&mut vcx, |pane, window, cx| {
            assert!(
                !pane.access_confirm_switch_for_test(cx),
                "confirm_switch on read-only {name} must return false"
            );
            pane.access_start_add_repo_for_test(
                RepositoryAccess::Write,
                "example/nope",
                window,
                cx,
            );
            assert!(
                !pane.access_submit_add_for_test(cx),
                "submit_add on fail-closed {name} must return false"
            );
        });
        vcx.refresh().expect("draw fail-closed refusal");
        view_pane.read_with(&vcx, |pane, cx| {
            let err = pane
                .access_add_error_text(cx)
                .expect("read-only agent must show inline refusal");
            assert!(
                err.contains("can't change this"),
                "{name} refusal must explain read-only lock; got: {err:?}"
            );
        });
    }

    // Switch to Agent Y and wait for its GET /access to fence any prior async work.
    let y_cursor = core.request_cursor();
    view_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.access_select_agent_for_test("agent-y", window, cx);
    });
    wait_for_request(
        &core,
        &mut vcx,
        y_cursor,
        "GET",
        "/api/agents/agent-y/access",
    );
    wait_until(&mut vcx, window, |_, cx| {
        let p = view_pane.read(cx);
        p.access_selected_agent(cx).as_deref() == Some("agent-y")
            && p.access_agent("agent-y", cx)
                .is_some_and(|a| !a.consequences.is_empty())
    });

    // Fenced zero-writes check covering all three fail-closed agents.
    let mutations_before_y: Vec<_> = core
        .requests()
        .into_iter()
        .skip(write_cursor)
        .filter(|req| matches!(req.method.as_str(), "POST" | "PUT" | "DELETE"))
        .collect();
    assert!(
        mutations_before_y.is_empty(),
        "fail-closed agents must send zero write requests; saw: {mutations_before_y:?}"
    );

    // Agent Y: writable overall (offers add-repository affordance), while its
    // unknown grant is partitioned into OTHER ACCESS with no change/revoke control.
    view_pane.read_with(&vcx, |pane, cx| {
        let y = pane.access_agent("agent-y", cx).expect("agent-y loaded");
        assert!(
            y.writable(),
            "agent-y with an unknown grant must remain writable for known fields"
        );
        assert!(
            pane.access_offers_add_repo("agent-y", cx),
            "writable agent-y must offer the add-repository affordance"
        );
        assert_eq!(y.revision, 1);
        let unknown_grants = y
            .execution_access
            .grants
            .iter()
            .filter(|g| matches!(g.grant, Grant::Unknown))
            .count();
        assert_eq!(unknown_grants, 1);
        assert_eq!(
            pane.access_other_grant_ids("agent-y", cx),
            vec![UNKNOWN_GRANT_ID.to_owned()],
            "unknown grant must be partitioned into OTHER ACCESS"
        );
        assert!(
            !pane.access_is_grant_changeable("agent-y", UNKNOWN_GRANT_ID, cx),
            "unknown grant under OTHER ACCESS must not be changeable or revocable"
        );
    });

    // Enqueue 409 stale_revision carrying rev 2 with a capability change.
    let mut rev2_y = agent_y_access.clone();
    rev2_y["access_revision"] = json!(2);
    rev2_y["capabilities"]["docker"] = json!(true);
    core.enqueue(
        "POST",
        "/api/agents/agent-y/grant",
        FakeReply::json(
            409,
            json!({
                "detail": {
                    "code": "stale_revision",
                    "message": "Agent access revision changed.",
                    "current_access": rev2_y,
                }
            }),
        ),
    );

    // Add a valid repository grant on Agent Y -> sends atomic POST /api/agents/agent-y/grant.
    let grant_cursor = core.request_cursor();
    view_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.access_start_add_repo_for_test(RepositoryAccess::Write, "example/extra", window, cx);
        assert!(
            pane.access_submit_add_for_test(cx),
            "valid grant on writable agent-y must submit"
        );
    });
    let req = wait_for_request(
        &core,
        &mut vcx,
        grant_cursor,
        "POST",
        "/api/agents/agent-y/grant",
    );
    assert_eq!(
        req.json(),
        json!({
            "grant": {
                "kind": "repository",
                "repo": "example/extra",
                "access": "write"
            }
        })
    );

    // Wait for 409 stale_revision to settle.
    wait_until(&mut vcx, window, |_, cx| {
        let p = view_pane.read(cx);
        !p.access_is_sending(cx)
            && p.access_agent("agent-y", cx)
                .is_some_and(|a| a.revision == 2)
    });

    // Verify open draft stays intact, refusal names what changed, and record refreshed to rev 2.
    view_pane.read_with(&vcx, |pane, cx| {
        assert!(
            pane.access_add_form_open(cx),
            "stale_revision must keep the add-grant form open"
        );
        assert_eq!(
            pane.access_add_draft_value(cx),
            "example/extra",
            "stale_revision must preserve what the user typed"
        );
        let refusal = pane
            .access_add_error_text(cx)
            .or_else(|| pane.access_notice_text(cx).map(|(t, _)| t))
            .expect("stale_revision must surface a refusal message");
        assert!(
            refusal.to_ascii_lowercase().contains("capabilities"),
            "refusal must name what changed (capabilities); got: {refusal:?}"
        );
        assert!(
            refusal.contains("nothing typed was lost"),
            "refusal must reassure draft was preserved; got: {refusal:?}"
        );
        let y = pane.access_agent("agent-y", cx).unwrap();
        assert_eq!(y.revision, 2);
        assert_eq!(y.capabilities.get(Capability::Docker.key()), Some(&true));
    });

    close_browser(window, &mut vcx);
    drop(core);
    drop(tmux_dir);
    drop(dir);
}

/// Scenario 12:
/// With an agent running unsandboxed in a terminal pane (`Running unsandboxed`)
/// alongside Access in Browser:
/// - Verify `Skip prompts` is absent on sandboxed agents.
/// - Switch the unsandboxed agent (with `Skip prompts` ON) to `Sandboxed`
///   through preflight (reset + `Skip prompts` cleared notices) via the shared
///   `confirm_switch` handler.
/// - Observe the terminal pane header shield (via the shared `tab_leaf_agents`
///   -> `mode_shield` path) stay with the running session while naming the mode
///   of its next start, and `Skip prompts` disappear.
#[gpui::test]
fn access_mode_switch_clears_skip_prompts_and_pane_shield_names_the_next_mode(
    cx: &mut TestAppContext,
) {
    let tmux = TmuxServer::start().expect("start tmux server");
    start_tmux_session(&tmux, "worker", "MODE_AGENT_READY");
    let tmux_socket = tmux.socket().expect("tmux socket");

    let core = FakeCore::start_with_tmux("acc-mode", Some(tmux_socket));
    route_default_core(&core);

    let local_machine = core.connection().identity().installation_id.clone();
    let mut agents_json: Value = serde_json::from_str(AGENTS_FIXTURE).expect("parse agents");
    for item in agents_json["items"].as_array_mut().unwrap() {
        item["machine"]["id"] = json!(local_machine);
    }
    // worker runs unsandboxed with Skip prompts ON; reviewer starts sandboxed.
    agents_json["items"][0]["state"] = json!("busy");
    agents_json["items"][0]["mode"] = json!("unsandboxed");
    agents_json["items"][0]["live_mode"] = json!("unsandboxed");
    agents_json["items"][0]["unsandboxed_skip_prompts"] = json!(true);
    agents_json["items"][1]["state"] = json!("idle");
    agents_json["items"][1]["mode"] = json!("sandboxed");
    agents_json["items"][1]["unsandboxed_skip_prompts"] = json!(false);

    let worker_access = access_record_from_fixture(&agents_json, "worker");
    let reviewer_access = access_record_from_fixture(&agents_json, "reviewer");

    let mut sandboxed_worker = worker_access.clone();
    sandboxed_worker["access_revision"] = json!(2);
    sandboxed_worker["mode"] = json!("sandboxed");
    // Its session keeps running as it started until it restarts.
    sandboxed_worker["mode_pending_until_restart"] = json!(true);
    sandboxed_worker["unsandboxed_skip_prompts"] = json!(false);
    let mut updated_agents = agents_json.clone();
    updated_agents["items"][0]["access_revision"] = json!(2);
    updated_agents["items"][0]["mode"] = json!("sandboxed");
    updated_agents["items"][0]["mode_pending_until_restart"] = json!(true);
    updated_agents["items"][0]["unsandboxed_skip_prompts"] = json!(false);

    // Serve GET /api/agents and GET /api/agents/worker/access from shared atomic
    // state that transitions to `sandboxed` ONLY inside PUT /api/agents/worker/mode.
    let switched = Arc::new(AtomicBool::new(false));
    {
        let switched = Arc::clone(&switched);
        let before = agents_json.clone();
        let after = updated_agents.clone();
        core.route_fn("GET", "/api/agents", move |_| {
            if switched.load(Ordering::Acquire) {
                FakeReply::ok(&after)
            } else {
                FakeReply::ok(&before)
            }
        });
    }
    {
        let switched = Arc::clone(&switched);
        let before = worker_access.clone();
        let after = sandboxed_worker.clone();
        core.route_fn("GET", "/api/agents/worker/access", move |_| {
            if switched.load(Ordering::Acquire) {
                FakeReply::ok(&after)
            } else {
                FakeReply::ok(&before)
            }
        });
    }
    core.route(
        "GET",
        "/api/agents/reviewer/access",
        FakeReply::ok(&reviewer_access),
    );
    {
        let switched = Arc::clone(&switched);
        let after = sandboxed_worker.clone();
        core.route_fn("PUT", "/api/agents/worker/mode", move |req| {
            if serde_json::from_slice::<Value>(&req.body).ok()
                != Some(json!({ "mode": "sandboxed" }))
            {
                return FakeReply::raw(400, "unexpected mode switch payload");
            }
            switched.store(true, Ordering::Release);
            FakeReply::ok(json!({
                "access": after,
                "native_session_resets": true,
                "session_reset_notice": "CLI session reset for sandboxed launch."
            }))
        });
    }

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);

    // Wait for roster to report worker as Unsandboxed.
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.get("worker").confinement.next == Some(Mode::Unsandboxed))
    });

    // Open worker's terminal in pane 1.
    let term_pane_id = window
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
        .expect("attach worker terminal");
    wait_for_save(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &term_pane_id, "MODE_AGENT_READY");

    // Verify terminal pane header shield (through Browser's real leaf_agents path) reports "Running unsandboxed".
    window
        .read_with(&vcx, |browser, _| {
            assert_eq!(
                browser.pane_header_shield(&term_pane_id),
                Some(("shield-x", "Running unsandboxed"))
            );
        })
        .expect("check initial unsandboxed shield");

    // Open the Access quick view over the terminal.
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Access, window, cx);
        })
        .expect("open Access over the terminal");

    let view_pane = find_access_view(window, &mut vcx);
    wait_until(&mut vcx, window, |_, cx| {
        view_pane
            .read(cx)
            .access_agent("worker", cx)
            .is_some_and(|a| !a.consequences.is_empty())
    });

    // Verify Skip prompts is absent on sandboxed agent ("reviewer").
    let cursor = core.request_cursor();
    view_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.access_select_agent_for_test("reviewer", window, cx);
    });
    wait_for_request(
        &core,
        &mut vcx,
        cursor,
        "GET",
        "/api/agents/reviewer/access",
    );
    wait_until(&mut vcx, window, |_, cx| {
        let p = view_pane.read(cx);
        p.access_selected_agent(cx).as_deref() == Some("reviewer")
            && p.access_agent("reviewer", cx)
                .is_some_and(|a| !a.consequences.is_empty())
    });
    view_pane.read_with(&vcx, |pane, cx| {
        assert_eq!(
            pane.access_agent("reviewer", cx).unwrap().mode,
            Mode::Sandboxed
        );
        assert!(
            !pane.access_shows_skip_prompts("reviewer", cx),
            "Skip prompts must be absent on sandboxed agents"
        );
    });

    // Select unsandboxed "worker" (Skip prompts ON) and run preflight to Sandboxed.
    let cursor = core.request_cursor();
    view_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.access_select_agent_for_test("worker", window, cx);
    });
    wait_for_request(&core, &mut vcx, cursor, "GET", "/api/agents/worker/access");
    wait_until(&mut vcx, window, |_, cx| {
        view_pane.read(cx).access_selected_agent(cx).as_deref() == Some("worker")
    });
    view_pane.read_with(&vcx, |pane, cx| {
        let w = pane.access_agent("worker", cx).unwrap();
        assert_eq!(w.mode, Mode::Unsandboxed);
        assert!(w.unsandboxed_skip_prompts);
        assert!(pane.access_shows_skip_prompts("worker", cx));
    });

    core.route(
        "GET",
        "/api/agents/worker/mode/preflight?mode=sandboxed",
        FakeReply::ok(json!({
            "compatible": true,
            "reasons": [],
            "native_session_resets": true,
            "session_reset_notice": "Switching starts a fresh CLI session on laptop.",
            "running": true,
            "unsandboxed_skip_prompts_cleared": true,
            "warning": null
        })),
    );

    let preflight_cursor = core.request_cursor();
    view_pane.update(&mut vcx, |pane, cx| {
        pane.access_start_switch_for_test("worker", Mode::Sandboxed, cx);
    });
    wait_for_request(
        &core,
        &mut vcx,
        preflight_cursor,
        "GET",
        "/api/agents/worker/mode/preflight?mode=sandboxed",
    );
    wait_until(&mut vcx, window, |_, cx| {
        matches!(view_pane.read(cx).access_preflight_result(cx), Some(Ok(_)))
    });
    view_pane.read_with(&vcx, |pane, cx| {
        let preflight = pane.access_preflight_result(cx).unwrap().unwrap();
        assert!(preflight.compatible);
        assert!(preflight.native_session_resets);
        assert!(preflight.session_reset_notice.is_some());
        assert!(
            preflight.unsandboxed_skip_prompts_cleared,
            "preflight must report Skip prompts cleared when switching from unsandboxed"
        );
    });

    // Confirm mode switch to Sandboxed through the real Confirm button handler (`confirm_switch`).
    // GET /api/agents and GET /api/agents/worker/access flip to `sandboxed` atomically
    // inside the PUT /api/agents/worker/mode handler above.
    let put_cursor = core.request_cursor();
    view_pane.update(&mut vcx, |pane, cx| {
        assert!(
            pane.access_confirm_switch_for_test(cx),
            "confirm_switch must send PUT /mode when preflight passed as compatible"
        );
    });
    let put_req = wait_for_request(
        &core,
        &mut vcx,
        put_cursor,
        "PUT",
        "/api/agents/worker/mode",
    );
    assert_eq!(put_req.json(), json!({ "mode": "sandboxed" }));
    assert!(switched.load(Ordering::Acquire));

    // Wait for Access pane to reflect Sandboxed & Skip prompts cleared.
    wait_until(&mut vcx, window, |_, cx| {
        let p = view_pane.read(cx);
        !p.access_is_sending(cx)
            && !p.access_is_switching(cx)
            && p.access_agent("worker", cx)
                .is_some_and(|a| a.mode == Mode::Sandboxed && !a.unsandboxed_skip_prompts)
    });
    view_pane.read_with(&vcx, |pane, cx| {
        assert!(
            !pane.access_shows_skip_prompts("worker", cx),
            "Skip prompts must disappear after switching to Sandboxed"
        );
        let (notice, refused) = pane
            .access_notice_text(cx)
            .expect("session reset notice shown");
        assert!(!refused);
        assert!(notice.contains("sandboxed"));
    });

    // Wait for Browser's live roster to observe the updated mode: the shield stays with the
    // running session and names the mode of its next start.
    wait_until(&mut vcx, window, |browser, _| {
        browser.pane_header_shield(&term_pane_id)
            == Some(("shield-x", "Running unsandboxed, sandboxed from next start"))
    });

    close_browser(window, &mut vcx);
    drop(core);
    drop(tmux);
    drop(dir);
}

/// An agent attached in the only pane of a bound browser, with this
/// machine's accounts as `accounts` gives them, the agent's registration in
/// place of `r1`, read for the status row.
struct AgentPane {
    tmux: TmuxServer,
    core: FakeCore,
    dir: tempfile::TempDir,
    window: WindowHandle<Browser>,
    vcx: VisualTestContext,
    pane_id: String,
    /// The accounts' route, on this machine.
    accounts_path: String,
    /// `accounts` with the machine and the agent's registration.
    accounts: Value,
}

impl AgentPane {
    fn open(label: &str, accounts: &str, cx: &mut TestAppContext) -> Self {
        let tmux = TmuxServer::start().expect("start tmux server");
        start_tmux_session(&tmux, "worker", "ACCOUNT_AGENT_READY");
        let core = FakeCore::start_with_tmux(label, Some(tmux.socket().expect("tmux socket")));
        route_default_core(&core);
        let machine = core.connection().identity().installation_id.clone();
        let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).expect("parse agents");
        for item in agents["items"].as_array_mut().unwrap() {
            item["machine"]["id"] = json!(machine);
        }
        core.route("GET", "/api/agents", FakeReply::ok(&agents));
        let registration = agents["items"][0]["registration_id"].clone();
        let accounts = accounts.replace("\"r1\"", &registration.to_string());
        let mut accounts: Value = serde_json::from_str(&accounts).expect("parse accounts");
        accounts["machine"] = json!(machine);
        let accounts_path = format!("/api/runtime-accounts?machine={machine}");
        core.route("GET", &accounts_path, FakeReply::ok(&accounts));
        // Core's stream, saying nothing yet: one without it is never
        // followed.
        core.route("GET", ACCOUNTS_STREAM, FakeReply::raw(200, ""));

        let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
        wait_until(&mut vcx, window, |browser, _| {
            browser
                .active_agents()
                .is_some_and(|agents| agents.registration_id("worker").is_some())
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
            .expect("attach worker terminal");
        wait_for_save(window, &mut vcx);
        wait_for_terminal_text(window, &mut vcx, &pane_id, "ACCOUNT_AGENT_READY");
        wait_until(&mut vcx, window, |browser, _| {
            browser.accounts_read().is_some()
        });
        Self {
            tmux,
            core,
            dir,
            window,
            vcx,
            pane_id,
            accounts_path,
            accounts,
        }
    }

    /// Read the accounts again at once, as closing a quick view does.
    fn read_again(&mut self) {
        self.window
            .update(&mut self.vcx, |browser, window, cx| {
                browser.open_quick(Quick::Team, window, cx);
                browser.close_quick(cx);
            })
            .expect("read the accounts again");
    }

    fn close(mut self) {
        close_browser(self.window, &mut self.vcx);
        drop(self.core);
        drop(self.tmux);
        drop(self.dir);
    }
}

const ACCOUNTS_STREAM: &str =
    agent_interface_roster::profiles::runtime_accounts::ACCOUNTS_STREAM_PATH;

const ATTENTION: &str = "/api/runtime-accounts/attention";

const ATTENTION_FIXTURE: &str = include_str!(
    "../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-account-attention.json"
);

const ACCOUNTS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json");

/// An agent's pane header names the account it runs on, in the attention
/// colour while that account is low, from this machine's accounts as read
/// for the status row.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn an_agent_pane_names_the_account_it_runs_on(cx: &mut TestAppContext) {
    // The worker runs on Personal, which has 9% left this week.
    let mut agent = AgentPane::open("acc-badge", ACCOUNTS_FIXTURE, cx);
    let pane_id = agent.pane_id.clone();
    agent
        .window
        .read_with(&agent.vcx, |browser, _| {
            let model = browser.layout.as_ref().unwrap().model();
            let leaves = model.tab().unwrap().tree.leaves();
            let (_, leaf_agents) = browser.tab_leaf_agents(model, &leaves);
            let account = browser.tab_leaf_accounts(&leaves, &leaf_agents);
            let account = account.get(&pane_id).expect("the worker's account");
            assert_eq!(
                (account.tag.as_deref(), account.low),
                (Some("Personal"), true)
            );
        })
        .expect("read the worker's account");
    agent.vcx.refresh().expect("draw the header");
    agent.vcx.run_until_parked();
    let button = agent.vcx.debug_bounds("pane-account").expect("the button");

    // It opens the CLI's accounts; the one picked is shown in Usage.
    agent
        .vcx
        .simulate_click(button.center(), gpui::Modifiers::none());
    agent.vcx.refresh().expect("draw the menu");
    assert!(agent.vcx.debug_bounds("pane-show-account").is_some());
    let work = agent.vcx.debug_bounds("pane-account-pick-b");
    let work = work.expect("Work Max in the menu");
    agent
        .vcx
        .simulate_click(work.center(), gpui::Modifiers::none());
    agent
        .window
        .read_with(&agent.vcx, |browser, _| {
            assert!(browser.account_menu.is_none());
            assert_eq!(browser.quick.open(), Some(Quick::Usage));
        })
        .expect("read the window");

    // Once a read fails, the agent may have moved: no account is named.
    agent.core.route(
        "GET",
        &agent.accounts_path,
        FakeReply::raw(500, "unavailable"),
    );
    agent.read_again();
    wait_until(&mut agent.vcx, agent.window, |browser, _| {
        browser.accounts_read().is_none()
    });
    agent.vcx.refresh().expect("draw the header");
    agent.vcx.run_until_parked();
    assert!(agent.vcx.debug_bounds("pane-account").is_none());
    agent.close();
}

/// An account's bars, shown over its button at the right of an agent's pane,
/// reach into the pane beside it. A web page there lies above all that GPUI
/// draws, so it is cut where they lie, for as long as they show.
#[cfg(debug_assertions)]
#[gpui::test]
fn an_accounts_bars_are_cut_out_of_the_page_beside_its_pane(cx: &mut TestAppContext) {
    use agent_interface_model::{View, ViewKind};

    let mut agent = AgentPane::open("acc-over-page", ACCOUNTS_FIXTURE, cx);
    let (window, vcx) = (agent.window, &mut agent.vcx);
    window
        .update(vcx, |browser, window, cx| {
            let documents = View {
                feed: Some(crate::desktop::views::Section::Documents),
                ..View::of(ViewKind::Reports)
            };
            let beside = crate::desktop::Beside::View(documents);
            browser.open_beside(&agent.pane_id, beside, window, cx);
        })
        .expect("open Documents beside the agent");
    wait_for_save(window, vcx);
    wait_until(vcx, window, |browser, _| {
        let drawn = browser.pane_bounds.borrow();
        browser.views.keys().any(|id| drawn.contains_key(id))
    });
    let (documents, room) = window
        .read_with(vcx, |browser, _| {
            let (id, (view, _)) = browser.views.iter().next().expect("the pane beside");
            (view.clone(), browser.pane_bounds.borrow()[id])
        })
        .expect("read the pane beside");

    let button = vcx.debug_bounds("pane-account").expect("the button");
    vcx.simulate_mouse_move(button.center(), None, gpui::Modifiers::none());
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(500));
    vcx.run_until_parked();
    let bars = vcx.debug_bounds("account-tip").expect("the account's bars");
    assert!(bars.intersects(&room), "{bars:?} beside {room:?}");
    let cut = documents.read_with(vcx, |pane, _| pane.tip_for_test());
    assert_eq!(cut, Some(bars));

    // The page is whole again in the frame that no longer shows them.
    vcx.simulate_mouse_move(room.center(), None, gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("account-tip").is_none());
    let cut = documents.read_with(vcx, |pane, _| pane.tip_for_test());
    assert_eq!(cut, None);
    agent.close();
}

/// A quick second press on a button in a terminal's header is the button's
/// too. Only the free part of the header expands the pane, as well where the
/// header lies over the terminal while the pointer is there.
#[cfg(debug_assertions)]
#[gpui::test]
fn two_quick_presses_on_the_account_button_do_not_expand_the_pane(cx: &mut TestAppContext) {
    use crate::desktop::settings::{PaneHeaders, Settings};

    let mut agent = AgentPane::open("acc-presses", ACCOUNTS_FIXTURE, cx);
    let (window, vcx) = (agent.window, &mut agent.vcx);
    for pane_headers in [PaneHeaders::Hover, PaneHeaders::Always] {
        Settings {
            pane_headers,
            ..Settings::current()
        }
        .apply();
        vcx.refresh().expect("draw the header");
        vcx.run_until_parked();
        let button = vcx.debug_bounds("pane-account").expect("the button");
        let pane = window
            .read_with(vcx, |browser, _| {
                browser.pane_bounds.borrow()[&agent.pane_id]
            })
            .expect("the pane's bounds");
        let name = gpui::point(pane.left() + gpui::px(40.0), button.center().y);
        assert_free_part_expands(window, vcx, name);

        for clicks in [1, 2] {
            // So that each press shows by itself whether the button heard it.
            window
                .update(vcx, |browser, _, cx| {
                    browser.close_menus();
                    cx.notify();
                })
                .expect("close the menu");
            vcx.refresh().expect("draw without the menu");
            press(vcx, button.center(), clicks);
            let is_open = window
                .read_with(vcx, |browser, _| browser.account_menu.is_some())
                .expect("read browser");
            assert!(
                !is_expanded(window, vcx),
                "{pane_headers:?}, press {clicks}"
            );
            assert!(is_open, "{pane_headers:?}, press {clicks}");
        }
    }
    agent.close();
}

/// The only pane's account button, its CLI's mark and the name of the
/// account the agent moves to, drawn in a window `width` wide.
#[cfg(debug_assertions)]
fn account_parts(agent: &mut AgentPane, width: f32) -> [gpui::Bounds<gpui::Pixels>; 3] {
    let vcx = &mut agent.vcx;
    vcx.simulate_resize(gpui::size(gpui::px(width), gpui::px(760.0)));
    vcx.run_until_parked();
    vcx.refresh().expect("draw the header");
    vcx.run_until_parked();
    ["pane-account", "pane-account-mark", "pane-account-next"]
        .map(|name| vcx.debug_bounds(name).expect(name))
}

/// As its pane narrows, an agent's account button gives up the names of
/// the account and of the one it moves to, never the CLI's mark: the mark
/// stays whole, inside the button and clear of the names.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_narrow_pane_keeps_the_clis_mark_whole(cx: &mut TestAppContext) {
    // The worker runs on Personal and moves to Work Max at its next start.
    let mut accounts: Value = serde_json::from_str(ACCOUNTS_FIXTURE).unwrap();
    accounts["agents"][0]["next_account_id"] = "b".into();
    accounts["agents"][0]["pending_until_restart"] = true.into();
    let mut agent = AgentPane::open("acc-narrow", &accounts.to_string(), cx);
    let [_, whole, wide] = account_parts(&mut agent, 1200.0);
    let mut width = 1200.0;
    loop {
        width -= 20.0;
        assert!(width > 300.0, "the names never gave way");
        let [button, mark, next] = account_parts(&mut agent, width);
        assert_eq!(mark.size, whole.size, "at {width}");
        let inside = button.left() <= mark.left()
            && mark.right() <= button.right()
            && button.top() <= mark.top()
            && mark.bottom() <= button.bottom();
        assert!(inside, "at {width}: {mark:?} outside {button:?}");
        assert!(
            next.right() <= mark.left(),
            "at {width}: {next:?} over {mark:?}"
        );
        // Narrowed until the name it moves to has given up half its width.
        if next.size.width * 2.0 < wide.size.width {
            break;
        }
    }
    agent.close();
}

#[gpui::test]
fn a_remote_pane_uses_its_hosts_account(cx: &mut TestAppContext) {
    let mut agent = AgentPane::open("acc-remote", ACCOUNTS_FIXTURE, cx);
    let mut remote = agent.accounts.clone();
    remote["machine"] = "member".into();
    remote["runtimes"][0]["items"][0]["label"] = "Remote".into();
    let path = "/api/runtime-accounts?machine=member";
    agent.core.route("GET", path, FakeReply::ok(&remote));
    let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
    agents["items"][0]["machine"]["id"] = "member".into();
    let mut snapshot = agent_interface_roster::Snapshot::default();
    snapshot.update(&serde_json::to_vec(&agents).unwrap());
    snapshot.machines = vec![agent_interface_roster::ProfileMachine {
        id: "member".into(),
        name: "Member".into(),
        home: Some(false),
        state: agent_interface_roster::MachineState::Online,
        joined_at: None,
        last_seen: None,
        version: None,
    }];
    snapshot.machines_read = true;
    agent
        .window
        .update(&mut agent.vcx, |browser, _, cx| {
            let live = browser.active_agents().unwrap();
            live.stop_updates();
            live.update(snapshot);
            cx.notify();
        })
        .unwrap();
    wait_until(&mut agent.vcx, agent.window, |browser, _| {
        browser.remote_accounts("member").is_some()
    });
    agent
        .window
        .update(&mut agent.vcx, |browser, _, _| {
            let model = browser.layout.as_ref().unwrap().model();
            let leaves = model.tab().unwrap().tree.leaves();
            let (_, names) = browser.tab_leaf_agents(model, &leaves);
            let badges = browser.tab_leaf_accounts(&leaves, &names);
            assert_eq!(badges[&agent.pane_id].tag.as_deref(), Some("Remote"));
        })
        .unwrap();

    // The event arrives before the new snapshot. The first read still
    // sees 104, so another must follow without the 30-second poll.
    let since = agent.core.request_cursor();
    agent.core.route(
        "GET",
        ACCOUNTS_STREAM,
        FakeReply::raw(
            200,
            format!(
                "event: account.changed\ndata: {}\n\n",
                json!({"machine":"member","revision":105,"kind":"restarted"})
            ),
        ),
    );
    wait_for_request(&agent.core, &mut agent.vcx, since, "GET", path);
    remote["revision"] = 105.into();
    agent.core.route("GET", path, FakeReply::ok(&remote));
    agent.vcx.run_until_parked();
    agent
        .vcx
        .executor()
        .advance_clock(crate::desktop::views::BEHIND_EVERY);
    wait_until(&mut agent.vcx, agent.window, |browser, _| {
        browser
            .remote_accounts("member")
            .is_some_and(|snapshot| snapshot.revision == 105)
    });
    // A stale response leaves a newer badge intact. A failed read clears it.
    remote["revision"] = 104.into();
    agent.core.route("GET", path, FakeReply::ok(&remote));
    let since = agent.core.request_cursor();
    agent
        .vcx
        .executor()
        .advance_clock(std::time::Duration::from_secs(30));
    wait_for_request(&agent.core, &mut agent.vcx, since, "GET", path);
    agent.vcx.run_until_parked();
    agent
        .window
        .read_with(&agent.vcx, |browser, _| {
            assert_eq!(browser.remote_accounts("member").unwrap().revision, 105);
        })
        .unwrap();
    agent
        .core
        .route("GET", path, FakeReply::raw(500, "unavailable"));
    agent
        .vcx
        .executor()
        .advance_clock(std::time::Duration::from_secs(30));
    wait_until(&mut agent.vcx, agent.window, |browser, _| {
        browser.remote_accounts("member").is_none()
    });
    remote["revision"] = 106.into();
    agent.core.route("GET", path, FakeReply::ok(&remote));
    agent
        .vcx
        .executor()
        .advance_clock(std::time::Duration::from_secs(30));
    wait_until(&mut agent.vcx, agent.window, |browser, _| {
        browser.remote_accounts("member").is_some()
    });
    // The member is read only for its pane, listed online or not.
    let mut unlisted = agent_interface_roster::Snapshot::default();
    unlisted.update(&serde_json::to_vec(&agents).unwrap());
    agent
        .window
        .update(&mut agent.vcx, |browser, _, cx| {
            browser.active_agents().unwrap().update(unlisted);
            let drawn = browser.drawn_leaves();
            browser.follow_remote_accounts(&drawn, Some("another-pane"), cx);
            assert!(browser.remote_accounts("member").is_none());
        })
        .unwrap();
    wait_until(&mut agent.vcx, agent.window, |browser, _| {
        browser.remote_accounts("member").is_some()
    });
    agent
        .window
        .update(&mut agent.vcx, |browser, _, cx| {
            browser.pause_quick(cx);
            assert!(browser.remote_accounts("member").is_none());
        })
        .unwrap();
    agent.close();
}

/// A revision Core announced for a profile is still wanted after another
/// profile was shown: the read made on return is behind it, so another
/// follows soon with no further event.
#[gpui::test]
fn an_announced_revision_is_still_wanted_after_another_profile_was_shown(cx: &mut TestAppContext) {
    let mut accounts: Value = serde_json::from_str(ACCOUNTS_FIXTURE).expect("parse accounts");
    let revision = accounts["revision"]
        .as_u64()
        .expect("the fixture's revision");
    let mut path = String::new();
    let mut two = TwoProfileBrowser::start_without_tmux(
        "acc-wanted-a",
        "acc-wanted-b",
        |a| {
            let machine = a.connection().identity().installation_id.clone();
            accounts["machine"] = json!(machine);
            path = format!("/api/runtime-accounts?machine={machine}");
            a.route("GET", &path, FakeReply::ok(&accounts));
            a.route("GET", ACCOUNTS_STREAM, FakeReply::raw(200, ""));
        },
        |_| {},
        cx,
    );
    let at = |browser: &Browser| browser.accounts_read().map(|snapshot| snapshot.revision);
    wait_until(&mut two.vcx, two.window, |browser, _| {
        at(browser) == Some(revision)
    });

    // The event arrives before the new snapshot, and the other profile is
    // shown before a read reaches it.
    let since = two.core_a.request_cursor();
    two.core_a.route(
        "GET",
        ACCOUNTS_STREAM,
        FakeReply::raw(
            200,
            format!(
                "event: account.changed\ndata: {}\n\n",
                json!({"machine": accounts["machine"], "revision": revision + 1, "kind": "restarted"})
            ),
        ),
    );
    wait_for_request(&two.core_a, &mut two.vcx, since, "GET", &path);
    two.core_a
        .route("GET", ACCOUNTS_STREAM, FakeReply::raw(200, ""));
    let (ws_a, ws_b) = (two.workspace_a.clone(), two.workspace_b.clone());
    two.select_workspace(&ws_b);
    wait_until(&mut two.vcx, two.window, |browser, _| at(browser).is_none());

    // Back, the first read is still the older snapshot.
    let since = two.core_a.request_cursor();
    two.select_workspace(&ws_a);
    wait_for_request(&two.core_a, &mut two.vcx, since, "GET", &path);
    wait_until(&mut two.vcx, two.window, |browser, _| {
        at(browser) == Some(revision)
    });
    accounts["revision"] = (revision + 1).into();
    two.core_a.route("GET", &path, FakeReply::ok(&accounts));
    two.vcx.run_until_parked();
    two.vcx
        .executor()
        .advance_clock(crate::desktop::views::BEHIND_EVERY);
    wait_until(&mut two.vcx, two.window, |browser, _| {
        at(browser) == Some(revision + 1)
    });
    two.close();
}

/// The status row counts what Core counts on the machines that are
/// connected, and reads it again when an alert begins, is dismissed or
/// ends, without waiting for the half-minute read.
#[gpui::test]
fn the_status_row_counts_what_core_counts_on_connected_machines(cx: &mut TestAppContext) {
    let mut agent = AgentPane::open("acc-machines", ACCOUNTS_FIXTURE, cx);
    let mut attention: Value = serde_json::from_str(ATTENTION_FIXTURE).unwrap();
    agent
        .core
        .route("GET", ATTENTION, FakeReply::ok(&attention));
    agent.read_again();
    // Two on the machine connected; the one on the machine away is as
    // last known, and not counted.
    wait_until(&mut agent.vcx, agent.window, |browser, cx| {
        browser.quick_count(Quick::Usage, cx) == 2
    });

    attention["by_machine"][1]["online"] = true.into();
    agent
        .core
        .route("GET", ATTENTION, FakeReply::ok(&attention));
    let frames: Value = serde_json::from_str(include_str!(
        "../../../../roster/src/profiles/runtime_accounts/fixtures/stream-account-alert.json"
    ))
    .unwrap();
    let since = agent.core.request_cursor();
    agent.core.route(
        "GET",
        ACCOUNTS_STREAM,
        FakeReply::raw(
            200,
            format!("event: account.alert\ndata: {}\n\n", frames[0]["data"]),
        ),
    );
    wait_for_request(&agent.core, &mut agent.vcx, since, "GET", ATTENTION);
    wait_until(&mut agent.vcx, agent.window, |browser, cx| {
        browser.quick_count(Quick::Usage, cx) == 3
    });

    // A count that can't be read stands as it was.
    let since = agent.core.request_cursor();
    agent
        .core
        .route("GET", ATTENTION, FakeReply::raw(500, "unavailable"));
    agent.read_again();
    wait_for_request(&agent.core, &mut agent.vcx, since, "GET", ATTENTION);
    agent.vcx.run_until_parked();
    agent
        .window
        .update(&mut agent.vcx, |browser, _, cx| {
            assert_eq!(browser.quick_count(Quick::Usage, cx), 3);
        })
        .unwrap();
    agent.close();
}

#[gpui::test]
fn a_pane_keeps_its_account_while_its_host_is_listed_offline(cx: &mut TestAppContext) {
    let mut agent = AgentPane::open("acc-offline", ACCOUNTS_FIXTURE, cx);
    let mut remote = agent.accounts.clone();
    remote["machine"] = "member".into();
    let path = "/api/runtime-accounts?machine=member";
    agent.core.route("GET", path, FakeReply::ok(&remote));
    // The pane's agent runs on the member, whatever the machines list says.
    let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
    agents["items"][0]["machine"]["id"] = "member".into();
    let agents = serde_json::to_vec(&agents).unwrap();
    let list = |agent: &mut AgentPane, state| {
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update(&agents);
        snapshot.machines = vec![agent_interface_roster::ProfileMachine {
            id: "member".into(),
            name: "Member".into(),
            home: Some(false),
            state,
            joined_at: None,
            last_seen: None,
            version: None,
        }];
        snapshot.machines_read = true;
        agent
            .window
            .update(&mut agent.vcx, |browser, _, cx| {
                let live = browser.active_agents().unwrap();
                live.stop_updates();
                live.update(snapshot);
                cx.notify();
            })
            .unwrap();
    };
    list(&mut agent, agent_interface_roster::MachineState::Offline);
    wait_until(&mut agent.vcx, agent.window, |browser, _| {
        browser.remote_accounts("member").is_some()
    });
    agent.close();
}

const HELD_BROWSER_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/browsers/fixtures/browser-default-held.json");

/// Watch pressed in Access opens the held browser when its endpoint is
/// read. Once the person has gone on to the panes beside Access, by a
/// workspace command or a press there, the answer opens nothing: Access
/// stays open and what they began beside it is kept.
#[gpui::test]
fn a_watch_answered_after_access_gave_the_keys_away_opens_nothing(cx: &mut TestAppContext) {
    let core = FakeCore::start("held-browser-watch-beside");
    route_default_core(&core);
    let machine = core.connection().identity().installation_id.clone();
    let mut held: Value = serde_json::from_str(HELD_BROWSER_FIXTURE).expect("parse held browser");
    held["browser"]["machine"] = json!(machine);
    held["devtools"] = json!("ws://127.0.0.1:9/devtools/browser/held");
    let id = held["browser"]["id"].as_str().unwrap().to_owned();
    let listed = FakeReply::ok(json!({ "items": [held["browser"]] }));
    core.route("GET", "/api/browsers", listed);
    core.route(
        "GET",
        "/api/browser-requests?state=open",
        FakeReply::ok(json!({ "items": [] })),
    );
    core.route("GET", &format!("/api/browsers/{id}"), FakeReply::ok(&held));

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let key = format!("named-browser:{}/{id}", core.profile_id());
    // Access is opened and Watch pressed, its endpoint not read yet.
    let press = |vcx: &mut VisualTestContext| {
        window
            .update(vcx, |browser, window, cx| {
                browser.open_quick(Quick::Access, window, cx);
            })
            .expect("open Access");
        let access = find_access_view(window, vcx);
        let deadline = std::time::Instant::now() + super::SCENARIO_TIMEOUT;
        while !access.update(vcx, |pane, cx| pane.access_watch_for_test(&id, cx)) {
            assert!(
                std::time::Instant::now() < deadline,
                "Access lists the hold"
            );
            vcx.run_until_parked();
        }
    };
    let state = |vcx: &mut VisualTestContext| {
        vcx.run_until_parked();
        window
            .read_with(vcx, |browser, _| {
                (
                    browser.quick.open(),
                    browser.watched_browsers.contains_key(&key),
                )
            })
            .expect("read the window")
    };

    // A workspace command meanwhile: the new tab's draft stays, under Access.
    press(&mut vcx);
    let new_tab = crate::desktop::shortcuts::current()
        .chord(crate::desktop::shortcuts::Command::NewTab)
        .expect("default NewTab binding")
        .to_text();
    vcx.simulate_keystrokes(&new_tab);
    assert_eq!(state(&mut vcx), (Some(Quick::Access), false));
    window
        .read_with(&vcx, |browser, _| assert!(browser.draft.is_some()))
        .expect("read the draft");

    // A press beside Access meanwhile.
    press(&mut vcx);
    vcx.refresh().expect("draw");
    let panel = window
        .read_with(&vcx, |browser, _| browser.quick_panel_bounds())
        .expect("read the window")
        .expect("the panel is drawn");
    vcx.simulate_click(
        gpui::point(panel.left() - gpui::px(4.0), panel.center().y),
        gpui::Modifiers::none(),
    );
    assert_eq!(state(&mut vcx), (Some(Quick::Access), false));

    // Left to be answered, it closes Access and opens the browser.
    press(&mut vcx);
    assert_eq!(state(&mut vcx), (None, true));

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// A signed-in browser an agent holds is listed for the workspace's profile
/// and opens at the endpoint the service gives when asked, read again for
/// every open: the endpoint changes with each hold.
#[gpui::test]
fn a_held_browser_opens_at_the_endpoint_read_when_asked(cx: &mut TestAppContext) {
    let core = FakeCore::start("held-browser");
    route_default_core(&core);
    // The roster's worker, on this machine, is the one that holds it: the
    // agents panel reads the pages of the browsers it lists.
    let machine = core.connection().identity().installation_id.clone();
    let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).expect("parse agents");
    for item in agents["items"].as_array_mut().unwrap() {
        item["machine"]["id"] = json!(machine);
    }
    core.route("GET", "/api/agents", FakeReply::ok(&agents));
    let mut held: Value = serde_json::from_str(HELD_BROWSER_FIXTURE).expect("parse held browser");
    held["browser"]["machine"] = json!(machine);
    held["browser"]["holder"]["agent"] = json!("worker");
    held["holder"]["agent"] = json!("worker");
    let id = held["browser"]["id"].as_str().unwrap().to_owned();
    core.route(
        "GET",
        "/api/browser-requests?state=open",
        FakeReply::ok(json!({ "items": [] })),
    );
    // It holds another, listed after it, which the service does not read.
    let mut other = held["browser"].clone();
    other["id"] = json!("studio");
    other["name"] = json!("Studio");
    core.route(
        "GET",
        "/api/browsers",
        FakeReply::ok(json!({ "items": [held["browser"], other] })),
    );
    // Nothing listens there: the view made for it finds its browser gone.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a free loopback port")
        .port();
    let detail = format!("/api/browsers/{id}");
    // The service lists its pages and the one its holder is on, read as
    // soon as its row is listed, open from the start.
    held["pages"] = json!([
        { "id": "P1", "url": "https://example.com/", "title": "Example" },
        { "id": "P2", "url": "https://mail.example.com/inbox", "title": "" },
    ]);
    held["target"] = json!("P1");
    let hold = |token: &str| {
        let endpoint = format!("ws://127.0.0.1:{port}/devtools/browser/{token}");
        let mut detail = held.clone();
        detail["devtools"] = json!(endpoint);
        (endpoint, FakeReply::ok(&detail))
    };
    let (first, reply) = hold("first");
    core.route("GET", &detail, reply);

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .held_browsers(cx)
            .iter()
            .any(|held| held.id == id && held.agent == "worker")
    });
    let key = format!("named-browser:{}/{id}", core.profile_id());
    let since = held["holder"]["since"].as_str().unwrap();
    let mut open_at = |endpoint: &str| {
        window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_held_browser(&id, since, None, None, window, cx);
            })
            .expect("open the held browser");
        wait_until(&mut vcx, window, |browser, _| {
            browser
                .watched_browsers
                .get(&key)
                .is_some_and(|watched| watched.endpoint == endpoint)
        });
    };
    open_at(&first);
    // The next hold has another endpoint.
    let (second, reply) = hold("second");
    core.route("GET", &detail, reply);
    open_at(&second);

    // The agent gets a row for each of its pages, named with the browser,
    // and a row's page is the only one its view shows.
    let mut paged = held.clone();
    paged["devtools"] = json!(second);
    let rows = |browser: &Browser, cx: &gpui::App| {
        let held = browser.held_browsers(cx).first().cloned()?;
        Some(browser.held_browser_rows(&held))
    };
    wait_until(&mut vcx, window, |browser, cx| {
        rows(browser, cx).is_some_and(|rows| rows.len() == 2)
    });
    window
        .read_with(&vcx, |browser, cx| {
            let name = held["browser"]["name"].as_str().unwrap();
            let since = browser.held_browsers(cx)[0].since.clone();
            let row = |label: String, page: &str| HeldRow {
                label,
                hold: (id.clone(), since.clone()),
                page: Some(page.into()),
                elsewhere: None,
                handover: None,
            };
            assert_eq!(
                rows(browser, cx).unwrap(),
                [
                    row(format!("Example · {name}"), "P1"),
                    row(format!("mail.example.com · {name}"), "P2"),
                ]
            );
        })
        .expect("read the held browser's rows");
    let mut open_page = |page: Option<&str>, shown: (&str, bool)| {
        window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_held_browser(&id, since, None, page, window, cx);
            })
            .expect("open the held browser");
        wait_until(&mut vcx, window, |browser, _| {
            browser.watched_browsers.get(&key).is_some_and(|watched| {
                (watched.target.as_deref(), watched.strict) == (Some(shown.0), shown.1)
            })
        });
    };
    // Opened as a browser, it shows the page its holder is on.
    open_page(None, ("P1", false));
    open_page(Some("P2"), ("P2", true));

    // A press answered after a later press changes nothing, even when the
    // later press is for another browser and is itself turned down.
    core.route("GET", &detail, FakeReply::ok(&paged));
    let seen = |browser: &Browser| {
        let watched = browser.watched_browsers.get(&key)?;
        Some((watched.target.clone()?, watched.ended))
    };
    let press = |vcx: &mut VisualTestContext, page: &str| {
        window
            .update(vcx, |browser, window, cx| {
                browser.open_held_browser(&id, since, None, Some(page), window, cx);
            })
            .expect("open a page of the held browser");
    };
    let cursor = core.request_cursor();
    press(&mut vcx, "P1");
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_held_browser("studio", since, None, None, window, cx);
        })
        .expect("open the other held browser");
    wait_until(&mut vcx, window, |_, _| {
        let asked = core.requests();
        asked[cursor..]
            .iter()
            .filter(|req| req.path.starts_with("/api/browsers/"))
            .count()
            == 2
    });
    vcx.run_until_parked();
    window
        .read_with(&vcx, |browser, _| {
            assert_eq!(seen(browser), Some(("P2".into(), false)));
        })
        .expect("read the watched browser");
    // Nor does another machine's browser, whose endpoint is that machine's
    // loopback, or another hold of this one, when it answers the only press.
    let mut foreign = paged.clone();
    foreign["browser"]["machine"] = json!("another-machine");
    let unchanged = |vcx: &mut VisualTestContext| {
        vcx.run_until_parked();
        window
            .read_with(vcx, |browser, _| {
                assert_eq!(seen(browser), Some(("P2".into(), false)));
            })
            .expect("read the watched browser");
    };
    let later = "2027-01-01T00:00:00Z";
    let mut next = paged.clone();
    next["holder"]["since"] = json!(later);
    for other in [&foreign, &next] {
        core.route("GET", &detail, FakeReply::ok(other));
        let cursor = core.request_cursor();
        press(&mut vcx, "P1");
        wait_for_request(&core, &mut vcx, cursor, "GET", &detail);
        unchanged(&mut vcx);
    }
    // A row of a hold no longer listed asks for nothing.
    let cursor = core.request_cursor();
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_held_browser(&id, later, None, Some("P1"), window, cx);
        })
        .expect("open a hold that is not listed");
    unchanged(&mut vcx);
    // Other reads may run meanwhile; none of them is for a browser.
    let asked: Vec<_> = core.requests()[cursor..]
        .iter()
        .filter(|req| req.path.starts_with("/api/browsers/"))
        .map(|req| req.path.clone())
        .collect();
    assert!(asked.is_empty(), "asked for {asked:?}");
    core.route("GET", &detail, FakeReply::ok(&paged));
    press(&mut vcx, "P1");
    wait_until(&mut vcx, window, |browser, _| {
        seen(browser) == Some(("P1".into(), false))
    });

    // Access reads a later hold before the held browsers are read again
    // here, and that read fails: the list of before does not end its watch.
    let browsers = |items: Option<Value>| {
        let reply = match items {
            Some(items) => FakeReply::ok(json!({ "items": items })),
            None => FakeReply::raw(500, ""),
        };
        core.route("GET", "/api/browsers", reply);
    };
    let read_held = |vcx: &mut VisualTestContext| {
        let read = |browser: &Browser, cx: &gpui::App| {
            let space = browser.layout.as_ref()?.model().workspace()?;
            let (_, requests, _) = browser.site_requests.get(&space.id)?;
            let _ = cx;
            Some(requests.clone())
        };
        let requests = window
            .read_with(vcx, |browser, cx| read(browser, cx))
            .expect("the window")
            .expect("the held browsers' reader");
        let asked = requests.read_with(vcx, |requests, _| requests.asked);
        requests.update(vcx, |requests, cx| requests.refresh(cx));
        wait_until(vcx, window, |browser, cx| {
            read(browser, cx).is_some_and(|requests| requests.read(cx).asked > asked)
        });
    };
    browsers(None);
    let watch = super::super::views::WatchBrowser {
        id: id.clone(),
        name: held["browser"]["name"].as_str().unwrap().to_owned(),
        endpoint: second.clone(),
        session: None,
        since: Some(later.to_owned()),
        pages: None,
        target: None,
    };
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.watch_browser(core.profile_id(), &watch, window, cx);
        })
        .expect("watch the later hold");
    let watching = |vcx: &mut VisualTestContext, ended: bool| {
        vcx.run_until_parked();
        let _ = vcx.refresh();
        window
            .read_with(vcx, |browser, _| {
                assert_eq!(seen(browser), Some(("P1".into(), ended)));
            })
            .expect("read the watched browser");
    };
    watching(&mut vcx, false);
    // Read with it, the list keeps it watched.
    let mut listed = held["browser"].clone();
    listed["holder"]["since"] = json!(later);
    browsers(Some(json!([listed])));
    read_held(&mut vcx);
    watching(&mut vcx, false);

    // The agent lets it go: the view stops watching that hold's endpoint.
    browsers(Some(json!([])));
    read_held(&mut vcx);
    watching(&mut vcx, true);

    // A hold Access read that ends before the list is read again is ended
    // by a list the same as the one before, with nothing drawn.
    let watch = super::super::views::WatchBrowser {
        since: Some("2028-01-01T00:00:00Z".to_owned()),
        target: Some("P2".to_owned()),
        ..watch
    };
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.watch_browser(core.profile_id(), &watch, window, cx);
            assert_eq!(seen(browser), Some(("P2".into(), false)));
        })
        .expect("watch a hold that ends at once");
    vcx.run_until_parked();
    window
        .read_with(&vcx, |browser, _| {
            assert_eq!(seen(browser), Some(("P2".into(), true)));
        })
        .expect("read the watched browser");

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// A browser's row is pressed and, while that is still read, Watch opens
/// another browser: the row's answer does not take the person back.
#[gpui::test]
fn a_row_answered_after_watch_opened_another_browser_changes_nothing(cx: &mut TestAppContext) {
    let core = FakeCore::start("held-browser-watch-after-row");
    route_default_core(&core);
    let machine = core.connection().identity().installation_id.clone();
    let mut held: Value = serde_json::from_str(HELD_BROWSER_FIXTURE).expect("parse held browser");
    held["browser"]["machine"] = json!(machine);
    held["devtools"] = json!("ws://127.0.0.1:9/devtools/browser/held");
    let id = held["browser"]["id"].as_str().unwrap().to_owned();
    let since = held["holder"]["since"].as_str().unwrap().to_owned();
    let mut other = held["browser"].clone();
    other["id"] = json!("studio");
    let listed = json!({ "items": [held["browser"], other] });
    core.route("GET", "/api/browsers", FakeReply::ok(listed));
    core.route(
        "GET",
        "/api/browser-requests?state=open",
        FakeReply::ok(json!({ "items": [] })),
    );
    let detail = format!("/api/browsers/{id}");
    core.route("GET", &detail, FakeReply::ok(&held));

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 2
    });
    let press_row = |vcx: &mut VisualTestContext| {
        window
            .update(vcx, |browser, window, cx| {
                browser.open_held_browser(&id, &since, None, None, window, cx);
            })
            .expect("press the row");
    };
    let watch = super::super::views::WatchBrowser {
        id: "studio".into(),
        name: "Studio".into(),
        endpoint: "ws://127.0.0.1:9/devtools/browser/studio".into(),
        session: None,
        since: Some(since.clone()),
        pages: None,
        target: None,
    };
    let watch_other = |vcx: &mut VisualTestContext| {
        window
            .update(vcx, |browser, window, cx| {
                browser.watch_browser(core.profile_id(), &watch, window, cx);
            })
            .expect("watch the other browser");
    };
    // The browser in the pane the person is in.
    let shown = |vcx: &VisualTestContext| {
        window
            .read_with(vcx, |browser, _| {
                let pane = browser.layout.as_ref()?.model().pane()?;
                browser.browser_panes.get(&pane.id).cloned()
            })
            .expect("read the window")
    };
    let [first, second] =
        [id.as_str(), "studio"].map(|id| Some(format!("named-browser:{}/{id}", core.profile_id())));

    // Each has a pane by now. A row's answer is done with once nothing is
    // left to run: that is how the first one comes to show.
    press_row(&mut vcx);
    vcx.run_until_parked();
    assert_eq!(shown(&vcx), first);
    wait_for_save(window, &mut vcx);
    watch_other(&mut vcx);
    wait_for_save(window, &mut vcx);
    assert_eq!(shown(&vcx), second);

    // Nothing is read before the test lets it run.
    let cursor = core.request_cursor();
    let read = || {
        let asked = core.requests();
        asked[cursor..].iter().any(|asked| asked.path == detail)
    };
    press_row(&mut vcx);
    watch_other(&mut vcx);
    assert!(!read(), "the row is read before Watch");
    assert_eq!(shown(&vcx), second);
    vcx.run_until_parked();
    assert!(read(), "the row was not read");
    assert_eq!(shown(&vcx), second, "the row's answer took the person back");

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// A signed-in browser held on another machine has its row under the agent
/// that holds it, with that machine's name. It is watched there: nothing
/// more is asked about it here, no new pane offers it, and its row goes with
/// the hold.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_browser_held_on_another_machine_has_a_row_and_opens_nothing(cx: &mut TestAppContext) {
    const ROW: &str = "watch-studio-on-build-box";
    let core = FakeCore::start("held-browser-elsewhere");
    route_default_core(&core);
    core.enable_peer_stream();
    let machine = core.connection().identity().installation_id.clone();
    // The worker is on this machine, the helper on another.
    let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).expect("parse agents");
    let mut worker = agents["items"][0].clone();
    let mut helper = worker.clone();
    worker["machine"]["id"] = json!(machine);
    helper["name"] = json!("helper");
    helper["session"] = json!("helper");
    helper["registration_id"] = json!("abcdef1234567890abcdef1234567890");
    helper["machine"] = json!({ "id": "machine-elsewhere", "name": "build-box" });
    agents["items"] = json!([worker, helper]);
    core.route("GET", "/api/agents", FakeReply::ok(&agents));
    // Each holds the browser of its own machine.
    let mut here: Value = serde_json::from_str(HELD_BROWSER_FIXTURE).expect("parse held browser");
    here["browser"]["machine"] = json!(machine);
    here["browser"]["holder"]["agent"] = json!("worker");
    here["holder"]["agent"] = json!("worker");
    let id = here["browser"]["id"].as_str().unwrap().to_owned();
    let since = here["holder"]["since"].as_str().unwrap().to_owned();
    let mut away = here["browser"].clone();
    away["id"] = json!("studio");
    away["name"] = json!("Studio");
    away["machine"] = json!("machine-elsewhere");
    away["machine_name"] = json!("build-box");
    away["holder"]["agent"] = json!("helper");
    let list = |items: Value| FakeReply::ok(json!({ "items": items }));
    core.route("GET", "/api/browsers", list(json!([here["browser"], away])));
    // Asked for one machine, the service lists only that one's.
    core.route_prefix(
        "GET",
        "/api/browsers?machine=",
        list(json!([here["browser"]])),
    );
    core.route(
        "GET",
        "/api/browser-requests?state=open",
        FakeReply::ok(json!({ "items": [] })),
    );
    let detail = format!("/api/browsers/{id}");
    core.route("GET", &detail, FakeReply::ok(&here));

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 2
            && browser
                .agent_states()
                .is_some_and(|states| states.contains_key("helper"))
    });
    vcx.refresh().expect("draw the rows");
    vcx.run_until_parked();
    let row = vcx.debug_bounds(ROW).expect("its row");
    // The pages of the one here are read as the rows are listed.
    wait_for_request(&core, &mut vcx, 0, "GET", &detail);

    // Neither a press on its row nor asking for its hold opens a view.
    vcx.simulate_click(row.center(), gpui::Modifiers::none());
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_held_browser("studio", &since, None, None, window, cx);
        })
        .expect("ask for the browser held elsewhere");
    vcx.run_until_parked();
    window
        .read_with(&vcx, |browser, cx| {
            assert!(browser.browser_panes.is_empty());
            let offered: Vec<&str> = browser
                .new_panes
                .values()
                .flat_map(|(chooser, _)| chooser.read(cx).held_ids())
                .collect();
            assert_eq!(offered, [id.as_str()]);
        })
        .expect("read the window");
    // One list for all machines, and the detail of the one here alone.
    let asked: Vec<String> = core
        .requests()
        .iter()
        .map(|request| request.path.clone())
        .filter(|path| path.starts_with("/api/browsers"))
        .collect();
    assert!(
        asked
            .iter()
            .all(|path| path == "/api/browsers" || *path == detail),
        "asked for {asked:?}"
    );

    // Its agent lets it go, as told of the other machine.
    away["holder"] = Value::Null;
    core.route("GET", "/api/browsers", list(json!([here["browser"], away])));
    core.push_event(
        "browser.changed",
        &json!({
            "id": "studio",
            "machine": "machine-elsewhere",
            "change": "holder",
            "browser": away,
        }),
    );
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 1
    });
    vcx.refresh().expect("draw the rows");
    vcx.run_until_parked();
    assert!(vcx.debug_bounds(ROW).is_none());

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}
