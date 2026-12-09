//! Access fail-closed, partial lock, stale revision, and confinement mode
//! black-box scenarios (11-12).
//!
//! Fixtures & contracts:
//! - `crates/roster/src/profiles/access/fixtures/agents.json`
//! - `crates/roster/src/profiles/access/fixtures/swarms.json`
//! - `SECURITY.md` (fail-closed access schema/mode/capability checks and
//!   skip-prompts clearing on confinement switch)

use agent_interface_core::{Direction, View, ViewKind};
use agent_interface_roster::profiles::access::{Capability, Grant, Mode, RepositoryAccess};
use agent_interface_test_support::TmuxServer;
use gpui::{Entity, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value, json};

use super::{
    close_browser, open_bound_browser, route_default_backbone, split_current_pane,
    start_tmux_session, wait_for_request, wait_for_save, wait_for_terminal_text, wait_until,
};
use crate::desktop::{
    Browser, pane_cards,
    tests::{FakeBackbone, FakeReply},
    views::access,
};

const AGENTS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/access/fixtures/agents.json");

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

fn find_access_pane(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
) -> Entity<access::Pane> {
    wait_until(vcx, window, |browser, cx| {
        browser
            .views
            .values()
            .any(|(vp, _)| vp.read(cx).access_pane().is_some())
    });
    window
        .read_with(vcx, |browser, cx| {
            browser
                .views
                .values()
                .find_map(|(vp, _)| vp.read(cx).access_pane())
                .expect("Access pane mounted")
        })
        .expect("read Access pane")
}

/// Scenario 11:
/// Open Access from bound Browser.
/// - Agent X has unsupported schema / unknown mode / missing capability key ->
///   locked read-only as a whole with zero writes sent.
/// - Switch to Agent Y with an unknown grant -> only that grant row is locked
///   under OTHER ACCESS while adding a valid grant sends the atomic mutation.
/// - FakeBackbone replies `409 stale_revision` carrying rev 2 -> open draft
///   stays intact, refusal names what changed, and record refreshes to rev 2.
#[gpui::test]
fn access_fail_closed_partial_lock_and_stale_revision_refusal(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start tmux");
    let tmux_socket = tmux.socket().expect("tmux socket");

    let backbone = FakeBackbone::start_with_tmux("acc-lock", Some(tmux_socket.clone()));
    route_default_backbone(&backbone);

    let mut agents_json: Value = serde_json::from_str(AGENTS_FIXTURE).expect("parse agents");
    let local_machine = backbone.connection().identity().installation_id.clone();

    // Agent X ("worker" -> renamed "agent-x"): unsupported schema, unknown mode, missing capability key.
    let mut agent_x = agents_json["items"][0].clone();
    agent_x["name"] = json!("agent-x");
    agent_x["session"] = json!("agent-x");
    agent_x["machine"]["id"] = json!(local_machine);
    agent_x["access_schema_version"] = json!(99);
    agent_x["mode"] = json!("quantum_future_mode");
    agent_x["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("docker");

    // Agent Y ("reviewer" -> renamed "agent-y"): valid schema/mode/capabilities, plus an unknown grant.
    let mut agent_y = agents_json["items"][1].clone();
    agent_y["name"] = json!("agent-y");
    agent_y["session"] = json!("agent-y");
    agent_y["machine"]["id"] = json!(local_machine);
    agent_y["access_revision"] = json!(1);
    agent_y["execution_access"]["grants"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id": "019c0000000070008000000000009999",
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

    agents_json["items"] = json!([agent_x, agent_y]);
    let agent_x_access = access_record_from_fixture(&agents_json, "agent-x");
    let agent_y_access = access_record_from_fixture(&agents_json, "agent-y");

    backbone.route("GET", "/api/agents", FakeReply::ok(&agents_json));
    backbone.route(
        "GET",
        "/api/agents/agent-x/access",
        FakeReply::ok(&agent_x_access),
    );
    backbone.route(
        "GET",
        "/api/agents/agent-y/access",
        FakeReply::ok(&agent_y_access),
    );

    let (dir, window, mut vcx) = open_bound_browser(&backbone, tmux_socket, true, cx);

    // Open Access from bound Browser.
    window
        .update(&mut vcx, |browser, window, cx| {
            let target = browser.creation_target().expect("creation target");
            browser.open_access(&target, window, cx);
        })
        .expect("open Access from Browser");
    wait_for_save(window, &mut vcx);

    let access_pane = find_access_pane(window, &mut vcx);

    // Wait for Access to load Agent X's record.
    wait_until(&mut vcx, window, |_, cx| {
        access_pane
            .read(cx)
            .agent_access("agent-x")
            .is_some_and(|a| !a.consequences.is_empty())
    });

    // Agent X must fail closed (read-only as a whole) with zero writes sent.
    let write_cursor = backbone.request_cursor();
    access_pane.read_with(&vcx, |pane, _| {
        let x = pane.agent_access("agent-x").expect("agent-x loaded");
        assert!(
            !x.writable(),
            "unsupported schema / unknown mode / missing capability key must lock agent-x read-only"
        );
        assert_eq!(x.mode, Mode::Unknown);
    });
    // Attempting submit_add on a locked agent must refuse without sending any write.
    access_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.start_add_repo_for_test(RepositoryAccess::Write, "example/nope", window, cx);
        let _ = pane.submit_add_for_test(cx);
    });
    vcx.run_until_parked();
    vcx.refresh().expect("refresh after read-only check");
    let mutations_on_x: Vec<_> = backbone
        .requests()
        .into_iter()
        .skip(write_cursor)
        .filter(|req| matches!(req.method.as_str(), "POST" | "PUT" | "DELETE"))
        .collect();
    assert!(
        mutations_on_x.is_empty(),
        "fail-closed agent-x must send zero write requests; saw: {mutations_on_x:?}"
    );

    // Switch to Agent Y: writable overall, with its unknown grant locked under OTHER ACCESS.
    let cursor = backbone.request_cursor();
    access_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.select_agent_for_test("agent-y", window, cx);
    });
    wait_for_request(
        &backbone,
        &mut vcx,
        cursor,
        "GET",
        "/api/agents/agent-y/access",
    );
    wait_until(&mut vcx, window, |_, cx| {
        let p = access_pane.read(cx);
        p.selected_agent_name() == Some("agent-y")
            && p.agent_access("agent-y")
                .is_some_and(|a| !a.consequences.is_empty())
    });

    access_pane.read_with(&vcx, |pane, _| {
        let y = pane.agent_access("agent-y").expect("agent-y loaded");
        assert!(
            y.writable(),
            "agent-y with an unknown grant must remain writable for known fields"
        );
        assert_eq!(y.revision, 1);
        let unknown_grants = y
            .execution_access
            .grants
            .iter()
            .filter(|g| matches!(g.grant, Grant::Unknown))
            .count();
        assert_eq!(
            unknown_grants, 1,
            "unknown grant row must be preserved as Grant::Unknown (OTHER ACCESS)"
        );
    });

    // Enqueue 409 stale_revision carrying rev 2 with a capability change.
    let mut rev2_y = agent_y_access.clone();
    rev2_y["access_revision"] = json!(2);
    rev2_y["capabilities"]["docker"] = json!(true);
    backbone.enqueue(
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
    let grant_cursor = backbone.request_cursor();
    access_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.start_add_repo_for_test(RepositoryAccess::Write, "example/extra", window, cx);
        assert!(
            pane.submit_add_for_test(cx),
            "valid grant on writable agent-y must submit"
        );
    });
    let req = wait_for_request(
        &backbone,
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
        let p = access_pane.read(cx);
        !p.is_sending() && p.agent_access("agent-y").is_some_and(|a| a.revision == 2)
    });

    // Verify open draft stays intact, refusal names what changed, and record refreshed to rev 2.
    access_pane.read_with(&vcx, |pane, cx| {
        assert!(
            pane.add_form_open(),
            "stale_revision must keep the add-grant form open"
        );
        assert_eq!(
            pane.add_draft_value(cx),
            "example/extra",
            "stale_revision must preserve what the user typed"
        );
        let refusal = pane
            .add_error_text()
            .or_else(|| pane.notice_text().map(|(t, _)| t))
            .expect("stale_revision must surface a refusal message");
        assert!(
            refusal.to_ascii_lowercase().contains("capabilities"),
            "refusal must name what changed (capabilities); got: {refusal:?}"
        );
        assert!(
            refusal.contains("nothing typed was lost"),
            "refusal must reassure draft was preserved; got: {refusal:?}"
        );
        let y = pane.agent_access("agent-y").unwrap();
        assert_eq!(y.revision, 2);
        assert_eq!(y.capabilities.get(Capability::Docker.key()), Some(&true));
    });

    close_browser(window, &mut vcx);
    drop(backbone);
    drop(tmux);
    drop(dir);
}

/// Scenario 12:
/// With an unsandboxed agent open in a terminal pane (`Starts unsandboxed`)
/// alongside Access in Browser:
/// - Verify `Skip prompts` is absent on sandboxed agents.
/// - Switch the unsandboxed agent (with `Skip prompts` ON) to `Sandboxed`
///   through preflight (reset + `Skip prompts` cleared notices).
/// - Observe the terminal pane header shield flip to `Starts sandboxed` and
///   `Skip prompts` disappear.
#[gpui::test]
fn access_mode_switch_clears_skip_prompts_and_flips_pane_header_shield(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("start tmux server");
    start_tmux_session(&tmux, "worker", "MODE_AGENT_READY");
    let tmux_socket = tmux.socket().expect("tmux socket");

    let backbone = FakeBackbone::start_with_tmux("acc-mode", Some(tmux_socket.clone()));
    route_default_backbone(&backbone);

    let local_machine = backbone.connection().identity().installation_id.clone();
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

    backbone.route("GET", "/api/agents", FakeReply::ok(&agents_json));
    backbone.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&worker_access),
    );
    backbone.route(
        "GET",
        "/api/agents/reviewer/access",
        FakeReply::ok(&reviewer_access),
    );

    let (dir, window, mut vcx) = open_bound_browser(&backbone, tmux_socket, true, cx);

    // Wait for roster to report worker as Unsandboxed.
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.get("worker").mode == Some(Mode::Unsandboxed))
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

    // Verify terminal pane header shield initially reports "Starts unsandboxed".
    window
        .read_with(&vcx, |browser, _| {
            let mode = browser.active_agents().unwrap().get("worker").mode;
            assert_eq!(
                pane_cards::mode_shield(mode),
                Some(("shield-x", "Starts unsandboxed"))
            );
        })
        .expect("check initial unsandboxed shield");

    // Split beside the terminal and open Access in pane 2.
    let access_leaf_id = split_current_pane(window, &mut vcx, Direction::Right, true);
    window
        .update(&mut vcx, |browser, window, cx| {
            assert!(browser.open_view(&access_leaf_id, View::of(ViewKind::Access), window, cx));
        })
        .expect("open Access alongside terminal");
    wait_for_save(window, &mut vcx);

    let access_pane = find_access_pane(window, &mut vcx);
    wait_until(&mut vcx, window, |_, cx| {
        access_pane
            .read(cx)
            .agent_access("worker")
            .is_some_and(|a| !a.consequences.is_empty())
    });

    // Verify Skip prompts is absent on sandboxed agent ("reviewer").
    let cursor = backbone.request_cursor();
    access_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.select_agent_for_test("reviewer", window, cx);
    });
    wait_for_request(
        &backbone,
        &mut vcx,
        cursor,
        "GET",
        "/api/agents/reviewer/access",
    );
    wait_until(&mut vcx, window, |_, cx| {
        access_pane.read(cx).selected_agent_name() == Some("reviewer")
            && access_pane
                .read(cx)
                .agent_access("reviewer")
                .is_some_and(|a| !a.consequences.is_empty())
    });
    access_pane.read_with(&vcx, |pane, _| {
        assert_eq!(pane.agent_access("reviewer").unwrap().mode, Mode::Sandboxed);
        assert!(
            !pane.shows_skip_prompts("reviewer"),
            "Skip prompts must be absent on sandboxed agents"
        );
    });

    // Select unsandboxed "worker" (Skip prompts ON) and run preflight to Sandboxed.
    let cursor = backbone.request_cursor();
    access_pane.update_in(&mut vcx, |pane, window, cx| {
        pane.select_agent_for_test("worker", window, cx);
    });
    wait_for_request(
        &backbone,
        &mut vcx,
        cursor,
        "GET",
        "/api/agents/worker/access",
    );
    wait_until(&mut vcx, window, |_, cx| {
        access_pane.read(cx).selected_agent_name() == Some("worker")
    });
    access_pane.read_with(&vcx, |pane, _| {
        let w = pane.agent_access("worker").unwrap();
        assert_eq!(w.mode, Mode::Unsandboxed);
        assert!(w.unsandboxed_skip_prompts);
        assert!(pane.shows_skip_prompts("worker"));
    });

    backbone.route(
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

    let preflight_cursor = backbone.request_cursor();
    access_pane.update_in(&mut vcx, |pane, _, cx| {
        pane.start_switch_for_test("worker", Mode::Sandboxed, cx);
    });
    wait_for_request(
        &backbone,
        &mut vcx,
        preflight_cursor,
        "GET",
        "/api/agents/worker/mode/preflight?mode=sandboxed",
    );
    wait_until(&mut vcx, window, |_, cx| {
        matches!(access_pane.read(cx).preflight_result(), Some(Ok(_)))
    });
    access_pane.read_with(&vcx, |pane, _| {
        let preflight = pane.preflight_result().unwrap().unwrap();
        assert!(preflight.compatible);
        assert!(preflight.native_session_resets);
        assert!(preflight.session_reset_notice.is_some());
        assert!(
            preflight.unsandboxed_skip_prompts_cleared,
            "preflight must report Skip prompts cleared when switching from unsandboxed"
        );
    });

    // Confirm mode switch to Sandboxed.
    let mut sandboxed_worker = worker_access.clone();
    sandboxed_worker["access_revision"] = json!(2);
    sandboxed_worker["mode"] = json!("sandboxed");
    sandboxed_worker["unsandboxed_skip_prompts"] = json!(false);
    let mut updated_agents = agents_json.clone();
    updated_agents["items"][0]["access_revision"] = json!(2);
    updated_agents["items"][0]["mode"] = json!("sandboxed");
    updated_agents["items"][0]["unsandboxed_skip_prompts"] = json!(false);

    backbone.enqueue(
        "PUT",
        "/api/agents/worker/mode",
        FakeReply::ok(json!({
            "access": sandboxed_worker,
            "native_session_resets": true,
            "session_reset_notice": "CLI session reset for sandboxed launch."
        })),
    );
    backbone.route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    backbone.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&sandboxed_worker),
    );

    let put_cursor = backbone.request_cursor();
    access_pane.update_in(&mut vcx, |pane, _, cx| {
        pane.confirm_switch_for_test("worker", Mode::Sandboxed, cx);
    });
    wait_for_request(
        &backbone,
        &mut vcx,
        put_cursor,
        "PUT",
        "/api/agents/worker/mode",
    );

    // Wait for Access pane to reflect Sandboxed & Skip prompts cleared.
    wait_until(&mut vcx, window, |_, cx| {
        let p = access_pane.read(cx);
        !p.is_sending()
            && !p.is_switching()
            && p.agent_access("worker")
                .is_some_and(|a| a.mode == Mode::Sandboxed && !a.unsandboxed_skip_prompts)
    });
    access_pane.read_with(&vcx, |pane, _| {
        assert!(
            !pane.shows_skip_prompts("worker"),
            "Skip prompts must disappear after switching to Sandboxed"
        );
        let (notice, refused) = pane.notice_text().expect("session reset notice shown");
        assert!(!refused);
        assert!(notice.contains("sandboxed"));
    });

    // Wait for Browser's live roster to observe the updated mode and flip the terminal pane header shield.
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.get("worker").mode == Some(Mode::Sandboxed))
    });
    window
        .read_with(&vcx, |browser, _| {
            let mode = browser.active_agents().unwrap().get("worker").mode;
            assert_eq!(
                pane_cards::mode_shield(mode),
                Some(("shield-check", "Starts sandboxed"))
            );
        })
        .expect("verify terminal pane header shield flipped to Starts sandboxed");

    close_browser(window, &mut vcx);
    drop(backbone);
    drop(tmux);
    drop(dir);
}
