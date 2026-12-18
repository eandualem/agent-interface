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
    close_browser, open_bound_browser, route_default_core, start_tmux_session, wait_for_request,
    wait_for_save, wait_for_terminal_text, wait_until,
};
use crate::desktop::{
    Browser,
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

fn access_record_from_fixture(agents_json: &Value, name: &str) -> Value {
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
/// With an unsandboxed agent open in a terminal pane (`Starts unsandboxed`)
/// alongside Access in Browser:
/// - Verify `Skip prompts` is absent on sandboxed agents.
/// - Switch the unsandboxed agent (with `Skip prompts` ON) to `Sandboxed`
///   through preflight (reset + `Skip prompts` cleared notices) via the shared
///   `confirm_switch` handler.
/// - Observe the terminal pane header shield (via the shared `tab_leaf_agents`
///   -> `mode_shield` path) flip to `Starts sandboxed` and `Skip prompts` disappear.
#[gpui::test]
fn access_mode_switch_clears_skip_prompts_and_flips_pane_header_shield(cx: &mut TestAppContext) {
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
    // worker starts unsandboxed with Skip prompts ON; reviewer starts sandboxed.
    agents_json["items"][0]["state"] = json!("busy");
    agents_json["items"][0]["mode"] = json!("unsandboxed");
    agents_json["items"][0]["unsandboxed_skip_prompts"] = json!(true);
    agents_json["items"][1]["state"] = json!("idle");
    agents_json["items"][1]["mode"] = json!("sandboxed");
    agents_json["items"][1]["unsandboxed_skip_prompts"] = json!(false);

    let worker_access = access_record_from_fixture(&agents_json, "worker");
    let reviewer_access = access_record_from_fixture(&agents_json, "reviewer");

    let mut sandboxed_worker = worker_access.clone();
    sandboxed_worker["access_revision"] = json!(2);
    sandboxed_worker["mode"] = json!("sandboxed");
    sandboxed_worker["unsandboxed_skip_prompts"] = json!(false);
    let mut updated_agents = agents_json.clone();
    updated_agents["items"][0]["access_revision"] = json!(2);
    updated_agents["items"][0]["mode"] = json!("sandboxed");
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

    // Verify terminal pane header shield (through Browser's real leaf_agents path) reports "Starts unsandboxed".
    window
        .read_with(&vcx, |browser, _| {
            assert_eq!(
                browser.pane_header_shield(&term_pane_id),
                Some(("shield-x", "Starts unsandboxed"))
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

    // Wait for Browser's live roster to observe the updated mode and flip the terminal pane header shield.
    wait_until(&mut vcx, window, |browser, _| {
        browser.pane_header_shield(&term_pane_id) == Some(("shield-check", "Starts sandboxed"))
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

const ACCOUNTS_STREAM: &str = "/api/stream?kinds=account.changed,resync";

const ACCOUNTS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json");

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
            assert_eq!((account.label.as_str(), account.low), ("Personal", true));
        })
        .expect("read the worker's account");
    agent.vcx.refresh().expect("draw the header");
    agent.vcx.run_until_parked();
    assert!(agent.vcx.debug_bounds("pane-account").is_some());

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

#[gpui::test]
fn a_remote_pane_uses_its_hosts_account_without_moving_actions(cx: &mut TestAppContext) {
    let mut agent = AgentPane::open("acc-remote", ACCOUNTS_FIXTURE, cx);
    let mut remote = agent.accounts.clone();
    remote["machine"] = "member".into();
    remote["attention_count"] = 9.into();
    remote["runtimes"][0]["items"][0]["label"] = "Remote".into();
    let path = "/api/runtime-accounts?machine=member";
    agent.core.route("GET", path, FakeReply::ok(&remote));
    let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
    agents["items"][0]["machine"]["id"] = "member".into();
    let mut snapshot = agent_interface_roster::Snapshot::default();
    snapshot.update(&serde_json::to_vec(&agents).unwrap());
    // The status row counts only machines listed online.
    snapshot.machines = vec![agent_interface_roster::ProfileMachine {
        id: "member".into(),
        name: "Member".into(),
        home: false,
        state: agent_interface_roster::MachineState::Online,
        joined_at: None,
        last_seen: None,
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
        .update(&mut agent.vcx, |browser, _, cx| {
            let model = browser.layout.as_ref().unwrap().model();
            let leaves = model.tab().unwrap().tree.leaves();
            let (_, names) = browser.tab_leaf_agents(model, &leaves);
            let badges = browser.tab_leaf_accounts(&leaves, &names);
            assert_eq!(badges[&agent.pane_id].label, "Remote");
            assert!(browser.tab_leaf_low(&leaves, &names).is_empty());
            assert_eq!(browser.quick_count(Quick::Usage, cx), 10);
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
    // No longer listed online, the member is read only for its pane.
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

#[gpui::test]
fn the_status_row_counts_what_accounts_need_on_every_online_machine(cx: &mut TestAppContext) {
    let mut agent = AgentPane::open("acc-machines", ACCOUNTS_FIXTURE, cx);
    let mut remote = agent.accounts.clone();
    remote["machine"] = "member".into();
    remote["attention_count"] = 9.into();
    let path = "/api/runtime-accounts?machine=member";
    agent.core.route("GET", path, FakeReply::ok(&remote));
    // No pane runs on the member: being listed online is enough.
    let list = |agent: &mut AgentPane, state| {
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update(AGENTS_FIXTURE.as_bytes());
        snapshot.machines = vec![agent_interface_roster::ProfileMachine {
            id: "member".into(),
            name: "Member".into(),
            home: false,
            state,
            joined_at: None,
            last_seen: None,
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
    list(&mut agent, agent_interface_roster::MachineState::Online);
    wait_until(&mut agent.vcx, agent.window, |browser, cx| {
        browser.quick_count(Quick::Usage, cx) == 10
    });
    list(&mut agent, agent_interface_roster::MachineState::Offline);
    wait_until(&mut agent.vcx, agent.window, |browser, cx| {
        browser.quick_count(Quick::Usage, cx) == 1
    });
    agent.close();
}

#[gpui::test]
fn an_offline_machine_is_not_counted_while_its_pane_keeps_its_account(cx: &mut TestAppContext) {
    let mut agent = AgentPane::open("acc-offline", ACCOUNTS_FIXTURE, cx);
    let mut remote = agent.accounts.clone();
    remote["machine"] = "member".into();
    remote["attention_count"] = 9.into();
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
            home: false,
            state,
            joined_at: None,
            last_seen: None,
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
    list(&mut agent, agent_interface_roster::MachineState::Online);
    wait_until(&mut agent.vcx, agent.window, |browser, cx| {
        browser.quick_count(Quick::Usage, cx) == 10
    });
    list(&mut agent, agent_interface_roster::MachineState::Offline);
    wait_until(&mut agent.vcx, agent.window, |browser, cx| {
        browser.quick_count(Quick::Usage, cx) == 1
    });
    agent
        .window
        .update(&mut agent.vcx, |browser, _, _| {
            assert!(browser.remote_accounts("member").is_some());
        })
        .unwrap();
    agent.close();
}

/// While Core moves an agent off an account that runs low, a card over its
/// pane offers Restart now and Keep it here. Each answer goes to Core once,
/// against the owner's choices as read, and a refusal is said, never sent
/// again. Core's stream wakes the read; once the agent restarted on the
/// other account, a notice says so, and See usage shows that account.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_running_low_card_answers_core_once_and_a_notice_follows_the_move(cx: &mut TestAppContext) {
    // The worker saves its place before moving from Personal to Work Max.
    let mut agent = AgentPane::open("acc-low", ACCOUNTS_FIXTURE, cx);
    let (window, pane_id) = (agent.window, agent.pane_id.clone());
    let registration = agent.accounts["agents"][0]["registration_id"].clone();
    let card = |agent: &mut AgentPane| {
        agent
            .window
            .read_with(&agent.vcx, |browser, _| {
                let model = browser.layout.as_ref().unwrap().model();
                let leaves = model.tab().unwrap().tree.leaves();
                let (_, leaf_agents) = browser.tab_leaf_agents(model, &leaves);
                browser.tab_leaf_low(&leaves, &leaf_agents).remove(&pane_id)
            })
            .expect("read the card")
    };
    let shown = card(&mut agent).expect("the worker's card");
    assert_eq!(
        (shown.title.as_str(), shown.body.as_str()),
        (
            "Restarting on Work Max",
            "Personal has 9% left this week. It is saving its place first."
        )
    );
    agent.vcx.refresh().expect("draw the card");
    agent.vcx.run_until_parked();
    assert!(agent.vcx.debug_bounds("low-card").is_some());

    // Core refuses Restart now: its words show and nothing is sent again.
    let machine = agent.accounts["machine"].as_str().unwrap().to_owned();
    let restart = format!("/api/runtime-accounts/transitions/t1/restart-now?machine={machine}");
    agent.core.route(
        "POST",
        &restart,
        FakeReply::json(
            409,
            json!({"detail": {"code": "conflict", "reason": "transition_started", "message": "This restart has begun.", "current_revision": 43}}),
        ),
    );
    let since = agent.core.request_cursor();
    let button = agent.vcx.debug_bounds("low-restart").expect("Restart now");
    agent
        .vcx
        .simulate_click(button.center(), gpui::Modifiers::none());
    let sent = wait_for_request(&agent.core, &mut agent.vcx, since, "POST", &restart);
    assert_eq!(
        sent.json(),
        json!({"registration_id": registration, "expected_revision": 42})
    );
    let worker = registration.as_str().unwrap().to_owned();
    wait_until(&mut agent.vcx, window, |browser, _| {
        browser
            .low_card(&worker, "codex")
            .is_some_and(|card| card.error.is_some())
    });
    let refused = card(&mut agent).expect("the card stays");
    assert_eq!(refused.error.as_deref(), Some("This restart has begun."));
    // Core's choices moved on to 43: the buttons wait for a read of them,
    // then answer against them.
    assert!(refused.busy);
    let mut chosen = agent.accounts.clone();
    chosen["config_revision"] = 43.into();
    agent
        .core
        .route("GET", &agent.accounts_path, FakeReply::ok(&chosen));
    // Read again a second later, not at the half-minute read.
    agent
        .vcx
        .executor()
        .advance_clock(crate::desktop::views::BEHIND_EVERY);
    wait_until(&mut agent.vcx, window, |browser, _| {
        browser
            .low_card(&worker, "codex")
            .is_some_and(|card| !card.busy && card.expected == 43)
    });
    agent.vcx.refresh().expect("draw the card again");
    agent.vcx.run_until_parked();
    let posts = |agent: &AgentPane| {
        agent.core.requests()[since..]
            .iter()
            .filter(|request| request.method == "POST")
            .count()
    };
    assert_eq!(posts(&agent), 1, "a refusal is never sent again");

    // Keep it here is taken: the buttons wait until a read shows it.
    let keep = format!("/api/runtime-accounts/transitions/t1/keep?machine={machine}");
    agent.core.route(
        "POST",
        &keep,
        FakeReply::ok(json!({"revision": 105, "config_revision": 43})),
    );
    let since = agent.core.request_cursor();
    let button = agent.vcx.debug_bounds("low-keep").expect("Keep it here");
    agent
        .vcx
        .simulate_click(button.center(), gpui::Modifiers::none());
    let sent = wait_for_request(&agent.core, &mut agent.vcx, since, "POST", &keep);
    assert_eq!(sent.json()["expected_revision"], 43);
    wait_until(&mut agent.vcx, window, |browser, _| {
        browser
            .low_card(&worker, "codex")
            .is_some_and(|card| card.busy && card.error.is_none())
    });
    // The read Keep it here asked for is done before Core moves on.
    let (core, path) = (&agent.core, agent.accounts_path.clone());
    wait_until(&mut agent.vcx, window, |_, _| {
        let requests = core.requests();
        requests
            .iter()
            .position(|request| request.method == "POST" && request.path == keep)
            .is_some_and(|at| {
                requests[at..]
                    .iter()
                    .any(|request| request.method == "GET" && request.path == path)
            })
    });
    // That read is still behind the revision Core took the answer at, and
    // no stream says so: the read tries again a second later.
    let reads = |core: &FakeCore| {
        let requests = core.requests();
        let at = requests
            .iter()
            .rposition(|request| request.method == "POST" && request.path == keep)
            .unwrap();
        requests[at..]
            .iter()
            .filter(|request| request.method == "GET" && request.path == path)
            .count()
    };
    let read = reads(core);
    agent
        .vcx
        .executor()
        .advance_clock(crate::desktop::views::BEHIND_EVERY);
    wait_until(&mut agent.vcx, window, |_, _| reads(core) > read);

    // Core's stream says the accounts moved on: the read wakes at once
    // (the half-minute timer never runs here) and the notice follows the
    // agent restarted on Work Max.
    let mut moved = agent.accounts.clone();
    moved["revision"] = 106.into();
    moved["transitions"][0]["state"] = "covering".into();
    moved["transitions"][0]["agents"][0]["phase"] = "restarted".into();
    moved["transitions"][0]["restarted_count"] = 1.into();
    agent
        .core
        .route("GET", &agent.accounts_path, FakeReply::ok(&moved));
    agent.core.route(
        "GET",
        ACCOUNTS_STREAM,
        FakeReply::raw(
            200,
            format!(
                "event: account.changed\ndata: {}\n\n",
                json!({"machine": machine, "revision": 106, "kind": "transition"})
            ),
        ),
    );
    wait_until(&mut agent.vcx, window, |browser, _| {
        browser.moved().is_some()
    });
    assert!(card(&mut agent).is_none());
    let notice = agent
        .window
        .read_with(&agent.vcx, |browser, _| browser.moved().unwrap())
        .unwrap();
    assert_eq!(notice.title, "1 agent restarted on Work Max");
    agent.vcx.refresh().expect("draw the notice");
    agent.vcx.run_until_parked();
    let see = agent
        .vcx
        .debug_bounds("moved-see-usage")
        .expect("See usage");
    agent
        .vcx
        .simulate_click(see.center(), gpui::Modifiers::none());
    wait_until(&mut agent.vcx, window, |browser, cx| {
        browser.quick.open() == Some(Quick::Usage)
            && browser
                .quick
                .shown()
                .and_then(|pane| pane.read(cx).usage_account(cx))
                .as_deref()
                == Some("b")
    });
    assert!(
        agent
            .window
            .read_with(&agent.vcx, |browser, _| browser.moved().is_none())
            .unwrap(),
        "See usage dismisses the notice"
    );
    agent.close();
}
