//! Behavioural GPUI tests for the Access and Named Browsers pane.

use super::*;
use crate::desktop::views::test_backbone::{
    FakeBackbone, FakeReply, TEST_TIMEOUT, close_window, draw_window, drive_until_request,
    open_window, wait_until,
};
use gpui::{Keystroke, VisualTestContext, WindowHandle};
use serde_json::{Value, json};

const AGENTS_FIXTURE: &str =
    include_str!("../../../../../roster/src/profiles/access/fixtures/agents.json");
const SWARMS_FIXTURE: &str =
    include_str!("../../../../../roster/src/profiles/access/fixtures/swarms.json");
const ROLE_COORDINATOR_FIXTURE: &str =
    include_str!("../../../../../roster/src/profiles/access/fixtures/agent-role-coordinator.json");
const BROWSERS_FIXTURE: &str =
    include_str!("../../../../../roster/src/profiles/browsers/fixtures/browsers.json");
const BROWSER_DETAIL_FIXTURE: &str =
    include_str!("../../../../../roster/src/profiles/browsers/fixtures/browser.json");
const BROWSER_SESSIONS_FIXTURE: &str =
    include_str!("../../../../../roster/src/profiles/browsers/fixtures/browser-sessions.json");

fn all_consequences() -> serde_json::Map<String, Value> {
    let mut consequences = serde_json::Map::new();
    for cap in Capability::ALL {
        consequences.insert(
            cap.key().to_owned(),
            Value::String(format!("Controls {} access.", cap.key())),
        );
    }
    consequences
}

fn agent_access_from_fixture(agents_json: &Value, name: &str) -> Value {
    let mut record = agents_json["items"]
        .as_array()
        .expect("agents items array")
        .iter()
        .find(|item| item["name"] == name)
        .cloned()
        .unwrap_or_else(|| panic!("fixture missing agent {name}"));
    record["consequences"] = Value::Object(all_consequences());
    record
}

fn coordinator_defaults_json() -> Value {
    let mut caps = serde_json::Map::new();
    for cap in Capability::ALL {
        let on = matches!(
            cap,
            Capability::Folders | Capability::Repos | Capability::Agents | Capability::Revoke
        );
        caps.insert(cap.key().to_owned(), Value::Bool(on));
    }
    json!({
        "role": "coordinator",
        "target_scope": { "kind": "team" },
        "capabilities": caps,
        "consequences": all_consequences(),
    })
}

fn browser_detail_for(id: &str, name: &str, state: &str, opens_at: &str) -> Value {
    let mut detail: Value =
        serde_json::from_str(BROWSER_DETAIL_FIXTURE).expect("parse browser detail fixture");
    detail["browser"]["id"] = json!(id);
    detail["browser"]["name"] = json!(name);
    detail["browser"]["state"] = json!(state);
    detail["browser"]["opens_at"] = json!(opens_at);
    if state != "in_use" {
        detail["browser"]["holder"] = Value::Null;
        detail["holder"] = Value::Null;
    }
    detail
}

struct AccessHarness {
    agents_json: Value,
    worker_access: Value,
    reviewer_access: Value,
    backbone: FakeBackbone,
    visible: Rc<Cell<bool>>,
    window: WindowHandle<Pane>,
    visual: VisualTestContext,
}

impl AccessHarness {
    fn open(cx: &mut gpui::TestAppContext, label: &str, browsers_body: &str) -> Self {
        let agents_json: Value =
            serde_json::from_str(AGENTS_FIXTURE).expect("parse agents fixture");
        let worker_access = agent_access_from_fixture(&agents_json, "worker");
        let reviewer_access = agent_access_from_fixture(&agents_json, "reviewer");

        let backbone = FakeBackbone::start(label);
        backbone.route("GET", "/api/agents", FakeReply::raw(200, AGENTS_FIXTURE));
        backbone.route("GET", "/api/swarms", FakeReply::raw(200, SWARMS_FIXTURE));
        backbone.route("GET", "/api/browsers", FakeReply::raw(200, browsers_body));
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

        let visible = Rc::new(Cell::new(true));
        let pane_visible = visible.clone();
        let connection = backbone.connection();
        let (window, mut visual) = open_window(cx, |window, cx| {
            Pane::new(
                connection,
                pane_visible,
                crate::desktop::agent_status::LiveAgents::default(),
                window,
                cx,
            )
        });

        drive_until_request(
            &backbone,
            &mut visual,
            0,
            "GET",
            "/api/agents/worker/access",
            TEST_TIMEOUT,
        );
        wait_until(&mut visual, window, TEST_TIMEOUT, |pane, _| {
            pane.model
                .as_ref()
                .and_then(|model| model.agent("worker"))
                .is_some_and(|agent| !agent.access.consequences.is_empty())
        });
        draw_window(&mut visual);

        Self {
            agents_json,
            worker_access,
            reviewer_access,
            backbone,
            visible,
            window,
            visual,
        }
    }

    fn select(&mut self, name: &str) {
        let cursor = self.backbone.request_cursor();
        let expected_path = format!("/api/agents/{name}/access");
        self.window
            .update(&mut self.visual, |pane, window, cx| {
                pane.select_agent(name.to_owned(), window, cx);
            })
            .unwrap();
        drive_until_request(
            &self.backbone,
            &mut self.visual,
            cursor,
            "GET",
            &expected_path,
            TEST_TIMEOUT,
        );
        wait_until(&mut self.visual, self.window, TEST_TIMEOUT, |pane, _| {
            pane.selected.as_deref() == Some(name)
                && pane
                    .model
                    .as_ref()
                    .and_then(|model| model.agent(name))
                    .is_some_and(|agent| !agent.access.consequences.is_empty())
        });
        draw_window(&mut self.visual);
    }

    fn open_browsers_on_youtube(cx: &mut gpui::TestAppContext, label: &str) -> Self {
        let mut harness = Self::open(cx, label, BROWSERS_FIXTURE);
        let instagram =
            browser_detail_for("instagram", "Instagram", "in_use", "https://instagram.com/");
        harness
            .backbone
            .route("GET", "/api/browsers/instagram", FakeReply::ok(&instagram));
        harness.backbone.route(
            "GET",
            "/api/browsers/youtube",
            FakeReply::raw(200, BROWSER_DETAIL_FIXTURE),
        );

        let cursor = harness.backbone.request_cursor();
        harness
            .window
            .update(&mut harness.visual, |pane, window, cx| {
                pane.show(Shown::Browsers, window, cx);
                pane.choose_browser(Some("youtube".into()), cx);
            })
            .unwrap();
        drive_until_request(
            &harness.backbone,
            &mut harness.visual,
            cursor,
            "GET",
            "/api/browsers/youtube",
            TEST_TIMEOUT,
        );
        wait_until(
            &mut harness.visual,
            harness.window,
            TEST_TIMEOUT,
            |pane, _| {
                pane.shown == Shown::Browsers
                    && pane.browsing.detail_fresh
                    && pane
                        .browsing
                        .detail
                        .as_ref()
                        .is_some_and(|d| d.browser.id == "youtube")
            },
        );
        draw_window(&mut harness.visual);
        harness
    }

    fn finish(mut self) {
        self.visible.set(false);
        close_window(&mut self.visual, self.window);
        drop(self.backbone);
    }
}

#[gpui::test]
fn selecting_an_agent_reads_its_access_record_with_consequences(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "select-agent", r#"{"items":[]}"#);

    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(pane.selected.as_deref(), Some("worker"));
            let model = pane.model.as_ref().expect("access model loaded");
            assert_eq!(model.overview.agents.len(), 2);
            assert_eq!(model.overview.swarms[0].name, "app-squad");
        })
        .unwrap();

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.select_agent("reviewer".into(), window, cx);
        })
        .unwrap();
    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "GET",
        "/api/agents/reviewer/access",
        TEST_TIMEOUT,
    );
    assert_eq!(
        req.header("x-backbone-profile-id"),
        Some(h.backbone.profile_id())
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.selected.as_deref() == Some("reviewer")
            && pane
                .model
                .as_ref()
                .and_then(|model| model.agent("reviewer"))
                .is_some_and(|agent| !agent.access.consequences.is_empty())
    });
    draw_window(&mut h.visual);

    h.finish();
}

#[gpui::test]
fn turning_a_capability_on_sends_put_for_the_chosen_agent(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "cap-on", r#"{"items":[]}"#);
    h.select("reviewer");

    let mut updated = h.reviewer_access.clone();
    updated["access_revision"] = json!(2);
    updated["capabilities"]["secrets"] = json!(true);
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][1]["access_revision"] = json!(2);
    updated_agents["items"][1]["capabilities"]["secrets"] = json!(true);

    h.backbone.enqueue(
        "PUT",
        "/api/agents/reviewer/capabilities/secrets",
        FakeReply::ok(&updated),
    );
    h.backbone
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.backbone.route(
        "GET",
        "/api/agents/reviewer/access",
        FakeReply::ok(&updated),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-capability-secrets".into(),
                Change::Capability("reviewer".into(), Capability::Secrets, true),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/agents/reviewer/capabilities/secrets",
        TEST_TIMEOUT,
    );
    assert_eq!(
        req.header("x-backbone-profile-id"),
        Some(h.backbone.profile_id())
    );
    assert_eq!(req.json(), json!({ "enabled": true }));

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane
                .model
                .as_ref()
                .and_then(|model| model.agent("reviewer"))
                .is_some_and(|agent| {
                    agent.access.revision == 2 && agent.access.has(Capability::Secrets)
                })
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(pane.notice.is_none());
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn outside_authority_refusal_shows_notice_keeping_capability_off(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "cap-refused", r#"{"items":[]}"#);
    h.select("reviewer");

    h.backbone.enqueue(
        "PUT",
        "/api/agents/reviewer/capabilities/docker",
        FakeReply::json(
            409,
            json!({
                "detail": {
                    "code": "outside_authority",
                    "reason": "root_owner_only",
                    "message": "Only the owner may grant docker."
                }
            }),
        ),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-capability-docker".into(),
                Change::Capability("reviewer".into(), Capability::Docker, true),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/agents/reviewer/capabilities/docker",
        TEST_TIMEOUT,
    );
    assert_eq!(req.json(), json!({ "enabled": true }));

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && pane.notice.is_some()
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(
                pane.notice,
                Some(Notice {
                    text: "Only the profile's owner can change this.".into(),
                    refused: true,
                })
            );
            let reviewer = pane
                .model
                .as_ref()
                .and_then(|model| model.agent("reviewer"))
                .expect("reviewer present");
            assert!(!reviewer.access.has(Capability::Docker));
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn role_placement_reads_defaults_before_confirming_put_place(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "role-place", r#"{"items":[]}"#);
    h.select("reviewer");

    let defaults = coordinator_defaults_json();
    h.backbone.route(
        "GET",
        "/api/roles/coordinator/defaults",
        FakeReply::ok(&defaults),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.start_place("reviewer".into(), Role::Coordinator, cx);
        })
        .unwrap();
    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "GET",
        "/api/roles/coordinator/defaults",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.placing
            .as_ref()
            .is_some_and(|p| matches!(p.defaults, Some(Ok(_))))
    });
    draw_window(&mut h.visual);

    let mut placed: Value =
        serde_json::from_str(ROLE_COORDINATOR_FIXTURE).expect("parse role coordinator fixture");
    placed["name"] = json!("reviewer");
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][1]["role"] = json!("coordinator");
    updated_agents["items"][1]["superior"] = json!("lead");

    h.backbone
        .enqueue("PUT", "/api/agents/reviewer/place", FakeReply::ok(&placed));
    h.backbone
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-role".into(),
                Change::Place("reviewer".into(), Role::Coordinator, Some("lead".into())),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/agents/reviewer/place",
        TEST_TIMEOUT,
    );
    assert_eq!(
        req.json(),
        json!({ "role": "coordinator", "superior": "lead" })
    );

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && pane.placing.is_none()
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            let reviewer = pane
                .model
                .as_ref()
                .and_then(|model| model.agent("reviewer"))
                .expect("reviewer present");
            assert_eq!(reviewer.role, Some(Role::Coordinator));
            assert_eq!(reviewer.superior.as_deref(), Some("lead"));
            assert!(pane.notice.is_none());
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn role_placement_refusal_keeps_panel_open_with_refusal_notice(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "role-refused", r#"{"items":[]}"#);
    h.select("reviewer");

    let defaults = coordinator_defaults_json();
    h.backbone.route(
        "GET",
        "/api/roles/coordinator/defaults",
        FakeReply::ok(&defaults),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.start_place("reviewer".into(), Role::Coordinator, cx);
        })
        .unwrap();
    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "GET",
        "/api/roles/coordinator/defaults",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.placing
            .as_ref()
            .is_some_and(|p| matches!(p.defaults, Some(Ok(_))))
    });

    h.backbone.enqueue(
        "PUT",
        "/api/agents/reviewer/place",
        FakeReply::json(
            409,
            json!({
                "detail": {
                    "code": "outside_authority",
                    "reason": "peer_or_higher_role",
                    "message": "Peer role refused."
                }
            }),
        ),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-role".into(),
                Change::Place("reviewer".into(), Role::Coordinator, Some("lead".into())),
                cx,
            );
        })
        .unwrap();
    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/agents/reviewer/place",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && pane.notice.is_some()
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(pane.placing.is_some());
            assert_eq!(
                pane.notice,
                Some(Notice {
                    text: "Not allowed: an agent can't appoint or manage an agent of its own role or above.".into(),
                    refused: true,
                })
            );
            let reviewer = pane
                .model
                .as_ref()
                .and_then(|model| model.agent("reviewer"))
                .expect("reviewer present");
            assert_eq!(reviewer.role, Some(Role::Main));
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn mode_switch_preflights_before_confirming_put_mode(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "mode-switch", r#"{"items":[]}"#);
    h.select("reviewer");

    h.backbone.route(
        "GET",
        "/api/agents/reviewer/mode/preflight?mode=unsandboxed",
        FakeReply::ok(json!({
            "compatible": true,
            "reasons": [],
            "native_session_resets": true,
            "session_reset_notice": "Switching starts a fresh CLI session on laptop.",
            "running": false,
            "unsandboxed_skip_prompts_cleared": false,
            "warning": "No OS sandbox confines this agent."
        })),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.start_switch("reviewer".into(), Mode::Unsandboxed, cx);
        })
        .unwrap();
    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "GET",
        "/api/agents/reviewer/mode/preflight?mode=unsandboxed",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.switching
            .as_ref()
            .is_some_and(|s| matches!(s.preflight, Some(Ok(ref p)) if p.compatible))
    });
    draw_window(&mut h.visual);

    let mut unsandboxed = h.reviewer_access.clone();
    unsandboxed["access_revision"] = json!(2);
    unsandboxed["mode"] = json!("unsandboxed");
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][1]["access_revision"] = json!(2);
    updated_agents["items"][1]["mode"] = json!("unsandboxed");

    h.backbone.enqueue(
        "PUT",
        "/api/agents/reviewer/mode",
        FakeReply::ok(json!({
            "access": unsandboxed,
            "native_session_resets": true,
            "session_reset_notice": "CLI session reset for unsandboxed launch."
        })),
    );
    h.backbone
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.backbone.route(
        "GET",
        "/api/agents/reviewer/access",
        FakeReply::ok(&unsandboxed),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-mode".into(),
                Change::Mode("reviewer".into(), Mode::Unsandboxed),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/agents/reviewer/mode",
        TEST_TIMEOUT,
    );
    assert_eq!(req.json(), json!({ "mode": "unsandboxed" }));

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane.switching.is_none()
            && pane
                .model
                .as_ref()
                .and_then(|model| model.agent("reviewer"))
                .is_some_and(|agent| agent.access.mode == Mode::Unsandboxed)
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(
                pane.notice,
                Some(Notice {
                    text: "CLI session reset for unsandboxed launch.".into(),
                    refused: false,
                })
            );
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn skip_prompts_toggle_sends_put_with_warning_notice(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "skip-prompts", r#"{"items":[]}"#);
    h.select("reviewer");

    let mut updated = h.reviewer_access.clone();
    updated["access_revision"] = json!(2);
    updated["mode"] = json!("unsandboxed");
    updated["unsandboxed_skip_prompts"] = json!(true);
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][1]["access_revision"] = json!(2);
    updated_agents["items"][1]["mode"] = json!("unsandboxed");
    updated_agents["items"][1]["unsandboxed_skip_prompts"] = json!(true);

    h.backbone.enqueue(
        "PUT",
        "/api/agents/reviewer/unsandboxed-skip-prompts",
        FakeReply::ok(json!({
            "access": updated,
            "warning": "Permission prompts are disabled for reviewer."
        })),
    );
    h.backbone
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.backbone.route(
        "GET",
        "/api/agents/reviewer/access",
        FakeReply::ok(&updated),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-skip-prompts".into(),
                Change::SkipPrompts("reviewer".into(), true),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/agents/reviewer/unsandboxed-skip-prompts",
        TEST_TIMEOUT,
    );
    assert_eq!(req.json(), json!({ "enabled": true }));

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane
                .model
                .as_ref()
                .and_then(|model| model.agent("reviewer"))
                .is_some_and(|agent| agent.access.unsandboxed_skip_prompts)
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(
                pane.notice,
                Some(Notice {
                    text: "Permission prompts are disabled for reviewer.".into(),
                    refused: false,
                })
            );
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn refused_grant_add_keeps_inline_error_across_agent_switches(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "grant-refused", r#"{"items":[]}"#);

    h.backbone.enqueue(
        "POST",
        "/api/agents/worker/grant",
        FakeReply::refused(409, "invalid_request", "Unknown repository slug"),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_add(Adding::Repository(RepositoryAccess::Write), window, cx);
            pane.add_field
                .update(cx, |field, cx| field.set_value("example/missing", cx));
            assert!(pane.submit_add(cx));
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "POST",
        "/api/agents/worker/grant",
        TEST_TIMEOUT,
    );
    assert_eq!(
        req.json(),
        json!({
            "grant": {
                "kind": "repository",
                "repo": "example/missing",
                "access": "write"
            }
        })
    );

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && pane.add_error.is_some()
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, cx| {
            assert!(pane.notice.is_none());
            assert_eq!(
                pane.add_error.as_deref(),
                Some("Agent Backbone can't take this change: Unknown repository slug.")
            );
            assert_eq!(pane.add_field.read(cx).value(), "example/missing");
        })
        .unwrap();

    // Switching away and returning restores both the unsent draft and its inline error.
    h.select("reviewer");
    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(pane.adding.is_none());
            assert!(pane.add_error.is_none());
        })
        .unwrap();

    h.select("worker");
    h.window
        .read_with(&h.visual, |pane, cx| {
            assert_eq!(
                pane.adding,
                Some(Adding::Repository(RepositoryAccess::Write))
            );
            assert_eq!(pane.add_field.read(cx).value(), "example/missing");
            assert_eq!(
                pane.add_error.as_deref(),
                Some("Agent Backbone can't take this change: Unknown repository slug.")
            );
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn cancelling_add_form_with_escape_discards_saved_folder_draft(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "grant-cancel", r#"{"items":[]}"#);

    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_add(Adding::Folder(Access::Read), window, cx);
            pane.add_field
                .update(cx, |field, cx| field.set_value("/home/user/scratch", cx));
        })
        .unwrap();
    draw_window(&mut h.visual);

    h.window
        .update(&mut h.visual, |pane, window, cx| {
            assert!(pane.key(&Keystroke::parse("escape").unwrap(), window, cx));
        })
        .unwrap();
    draw_window(&mut h.visual);

    // Switching away and back does not restore an explicitly cancelled draft.
    h.select("reviewer");
    h.select("worker");
    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(pane.adding.is_none());
            assert!(!pane.add_drafts.contains_key(&("worker".into(), false)));
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn successful_grant_add_closes_form_with_updated_grants(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "grant-add-ok", r#"{"items":[]}"#);

    let new_grant = json!({
        "id": "019c0000000070008000000000000003",
        "grant": {
            "kind": "repository",
            "repo": "example/extra",
            "access": "write"
        },
        "status": "active_in_launch",
        "agent_machine": "5f2c9e0d1b7a4e38",
        "agent_machine_name": "laptop",
        "granted_at": "2026-11-10T09:10:00Z",
        "granted_by": null,
        "status_detail": null
    });
    let mut updated_worker = h.worker_access.clone();
    updated_worker["access_revision"] = json!(2);
    updated_worker["execution_access"]["grants"]
        .as_array_mut()
        .unwrap()
        .push(new_grant.clone());
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][0]["access_revision"] = json!(2);
    updated_agents["items"][0]["execution_access"]["grants"]
        .as_array_mut()
        .unwrap()
        .push(new_grant);

    h.backbone.enqueue(
        "POST",
        "/api/agents/worker/grant",
        FakeReply::ok(&updated_worker),
    );
    h.backbone
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.backbone.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&updated_worker),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_add(Adding::Repository(RepositoryAccess::Write), window, cx);
            pane.add_field
                .update(cx, |field, cx| field.set_value("example/extra", cx));
            assert!(pane.submit_add(cx));
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "POST",
        "/api/agents/worker/grant",
        TEST_TIMEOUT,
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

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && pane.adding.is_none()
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            let worker = pane
                .model
                .as_ref()
                .and_then(|model| model.agent("worker"))
                .expect("worker present");
            assert_eq!(worker.access.execution_access.grants.len(), 3);
            assert!(pane.add_error.is_none());
            assert!(pane.notice.is_none());
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn revoking_a_grant_surfaces_pending_revocation_notice(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "grant-revoke", r#"{"items":[]}"#);
    let grant_id = "019c0000000070008000000000000002";

    let mut updated_worker = h.worker_access.clone();
    updated_worker["access_revision"] = json!(2);
    updated_worker["execution_access"]["grants"]
        .as_array_mut()
        .unwrap()
        .retain(|g| g["id"] != grant_id);
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][0]["access_revision"] = json!(2);
    updated_agents["items"][0]["execution_access"]["grants"]
        .as_array_mut()
        .unwrap()
        .retain(|g| g["id"] != grant_id);

    let revoke_path = format!("/api/agents/worker/grants/{grant_id}");
    h.backbone.enqueue(
        "DELETE",
        &revoke_path,
        FakeReply::ok(json!({
            "access": updated_worker,
            "revocation": {
                "status": "pending",
                "reason": "Active launch holds this grant."
            }
        })),
    );
    h.backbone
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.backbone.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&updated_worker),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                format!("access-revoke-{grant_id}"),
                Change::Revoke("worker".into(), grant_id.into()),
                cx,
            );
        })
        .unwrap();

    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "DELETE",
        &revoke_path,
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && pane.notice.is_some()
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(
                pane.notice,
                Some(Notice {
                    text: "Revocation pending: Active launch holds this grant.".into(),
                    refused: false,
                })
            );
            let worker = pane
                .model
                .as_ref()
                .and_then(|model| model.agent("worker"))
                .expect("worker present");
            assert_eq!(worker.access.execution_access.grants.len(), 1);
            assert!(
                worker
                    .access
                    .execution_access
                    .grants
                    .iter()
                    .all(|g| g.id != grant_id)
            );
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn secret_form_exists_conflict_wipes_value_offering_replace(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "secret-exists", r#"{"items":[]}"#);
    h.backbone.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(json!({
            "machines": [{
                "id": "5f2c9e0d1b7a4e38",
                "name": "laptop",
                "home": true,
                "state": "online"
            }]
        })),
    );
    h.backbone.enqueue(
        "POST",
        "/api/agents/worker/secrets",
        FakeReply::refused(409, "secret_exists", "Secret already exists."),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            let worker = pane
                .model
                .as_ref()
                .unwrap()
                .agent("worker")
                .unwrap()
                .clone();
            pane.open_secret(&worker, window, cx);
        })
        .unwrap();
    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "GET",
        "/api/profile/machines",
        TEST_TIMEOUT,
    );
    wait_until(
        &mut h.visual,
        h.window,
        TEST_TIMEOUT,
        |pane, _| matches!(pane.machines, Some(Ok(ref list)) if list.len() == 1),
    );
    draw_window(&mut h.visual);

    h.window
        .update(&mut h.visual, |pane, window, cx| {
            let form = pane.secret.as_ref().expect("secret form open");
            form.name
                .update(cx, |field, cx| field.set_value("DEPLOY_TOKEN", cx));
            let focus = form.value.read(cx).focus.clone();
            window.focus(&focus, cx);
        })
        .unwrap();
    h.visual.simulate_keystrokes("t o k e n 1 2 3");

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.submit_secret(window, cx);
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "POST",
        "/api/agents/worker/secrets",
        TEST_TIMEOUT,
    );
    assert_eq!(
        req.json(),
        json!({
            "name": "DEPLOY_TOKEN",
            "value": "token123",
            "machine": "5f2c9e0d1b7a4e38",
            "replace": false
        })
    );

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && pane.secret.as_ref().is_some_and(|form| form.exists)
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, cx| {
            let form = pane.secret.as_ref().expect("secret form stays open");
            assert!(form.exists);
            assert!(!form.value.read(cx).takes());
            assert!(
                form.error
                    .as_deref()
                    .is_some_and(|msg| msg.contains("Choose Replace"))
            );
            assert!(pane.notice.is_none());
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn secret_form_replace_overwrites_existing_secret_closing_form(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "secret-replace", r#"{"items":[]}"#);
    h.backbone.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(json!({
            "machines": [{
                "id": "5f2c9e0d1b7a4e38",
                "name": "laptop",
                "home": true,
                "state": "online"
            }]
        })),
    );

    let secret_grant = json!({
        "id": "019c0000000070008000000000000099",
        "grant": {
            "kind": "secret_variable",
            "machine": "5f2c9e0d1b7a4e38",
            "machine_name": "laptop",
            "name": "DEPLOY_TOKEN"
        },
        "status": "active_in_launch",
        "agent_machine": "5f2c9e0d1b7a4e38",
        "agent_machine_name": "laptop",
        "granted_at": "2026-11-10T09:15:00Z",
        "granted_by": null,
        "status_detail": null
    });
    let mut updated_worker = h.worker_access.clone();
    updated_worker["access_revision"] = json!(2);
    updated_worker["execution_access"]["grants"]
        .as_array_mut()
        .unwrap()
        .push(secret_grant.clone());
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][0]["access_revision"] = json!(2);
    updated_agents["items"][0]["execution_access"]["grants"]
        .as_array_mut()
        .unwrap()
        .push(secret_grant);

    h.backbone.enqueue(
        "POST",
        "/api/agents/worker/secrets",
        FakeReply::ok(json!({ "access": updated_worker })),
    );
    h.backbone
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.backbone.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&updated_worker),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            let worker = pane
                .model
                .as_ref()
                .unwrap()
                .agent("worker")
                .unwrap()
                .clone();
            pane.open_secret(&worker, window, cx);
        })
        .unwrap();
    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "GET",
        "/api/profile/machines",
        TEST_TIMEOUT,
    );

    h.window
        .update(&mut h.visual, |pane, window, cx| {
            let form = pane.secret.as_mut().expect("secret form open");
            form.name
                .update(cx, |field, cx| field.set_value("DEPLOY_TOKEN", cx));
            let focus = form.value.read(cx).focus.clone();
            window.focus(&focus, cx);
        })
        .unwrap();
    // Let NameEvent::Changed settle before ticking Replace, matching user flow.
    h.visual.run_until_parked();
    h.window
        .update(&mut h.visual, |pane, _, _| {
            pane.secret.as_mut().expect("secret form open").replace = true;
        })
        .unwrap();
    h.visual.simulate_keystrokes("n e w 4 5 6");

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.submit_secret(window, cx);
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "POST",
        "/api/agents/worker/secrets",
        TEST_TIMEOUT,
    );
    assert_eq!(
        req.json(),
        json!({
            "name": "DEPLOY_TOKEN",
            "value": "new456",
            "machine": "5f2c9e0d1b7a4e38",
            "replace": true
        })
    );

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && pane.secret.is_none()
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            let worker = pane
                .model
                .as_ref()
                .and_then(|model| model.agent("worker"))
                .expect("worker present");
            assert_eq!(model::secrets(worker), 1);
            assert!(pane.notice.is_none());
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn scope_kind_change_sends_put_for_target_scope(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "scope-kind", r#"{"items":[]}"#);

    let mut updated_worker = h.worker_access.clone();
    updated_worker["access_revision"] = json!(2);
    updated_worker["target_scope"]["kind"] = json!("profile");
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][0]["access_revision"] = json!(2);
    updated_agents["items"][0]["target_scope"]["kind"] = json!("profile");

    h.backbone.enqueue(
        "PUT",
        "/api/agents/worker/scope/kind",
        FakeReply::ok(&updated_worker),
    );
    h.backbone
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.backbone.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&updated_worker),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-scope-kind".into(),
                Change::Scope("worker".into(), ScopeKind::Profile),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/agents/worker/scope/kind",
        TEST_TIMEOUT,
    );
    assert_eq!(req.json(), json!({ "kind": "profile" }));

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane
                .model
                .as_ref()
                .and_then(|model| model.agent("worker"))
                .is_some_and(|agent| agent.access.target_scope.kind == ScopeKind::Profile)
    });
    draw_window(&mut h.visual);

    h.finish();
}

#[gpui::test]
fn team_scope_agent_addition_sends_post_updating_members(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "scope-add", r#"{"items":[]}"#);

    let mut updated_worker = h.worker_access.clone();
    updated_worker["access_revision"] = json!(2);
    updated_worker["target_scope"]["agents"] = json!(["reviewer"]);
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][0]["access_revision"] = json!(2);
    updated_agents["items"][0]["target_scope"]["agents"] = json!(["reviewer"]);

    h.backbone.enqueue(
        "POST",
        "/api/agents/worker/scope/agents",
        FakeReply::ok(&updated_worker),
    );
    h.backbone
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.backbone.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&updated_worker),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-scope-agent-reviewer".into(),
                Change::ScopeAgent("worker".into(), "reviewer".into(), true),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "POST",
        "/api/agents/worker/scope/agents",
        TEST_TIMEOUT,
    );
    assert_eq!(req.json(), json!({ "agent": "reviewer" }));

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane
                .model
                .as_ref()
                .and_then(|model| model.agent("worker"))
                .is_some_and(|agent| agent.access.target_scope.agents == vec!["reviewer"])
    });
    draw_window(&mut h.visual);

    h.finish();
}

#[gpui::test]
fn team_scope_agent_removal_sends_delete_updating_members(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "scope-remove", r#"{"items":[]}"#);

    let mut updated_worker = h.worker_access.clone();
    updated_worker["access_revision"] = json!(2);
    updated_worker["target_scope"]["agents"] = json!([]);
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][0]["access_revision"] = json!(2);
    updated_agents["items"][0]["target_scope"]["agents"] = json!([]);

    h.backbone.enqueue(
        "DELETE",
        "/api/agents/worker/scope/agents/reviewer",
        FakeReply::ok(&updated_worker),
    );
    h.backbone
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.backbone.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&updated_worker),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-scope-agent-remove-reviewer".into(),
                Change::ScopeAgent("worker".into(), "reviewer".into(), false),
                cx,
            );
        })
        .unwrap();

    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "DELETE",
        "/api/agents/worker/scope/agents/reviewer",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane
                .model
                .as_ref()
                .and_then(|model| model.agent("worker"))
                .is_some_and(|agent| {
                    agent.access.revision == 2 && agent.access.target_scope.agents.is_empty()
                })
    });
    draw_window(&mut h.visual);

    h.finish();
}

#[gpui::test]
fn setting_github_identity_override_sends_put_updating_agent(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "gh-put", r#"{"items":[]}"#);

    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][0]["github"]["mode"] = json!("personal");
    updated_agents["items"][0]["github"]["source"] = json!("override");

    h.backbone.enqueue(
        "PUT",
        "/api/agents/worker/github-identity",
        FakeReply::ok(json!({ "mode": "personal", "source": "override" })),
    );
    h.backbone
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-github".into(),
                Change::GitHub("worker".into(), Some(GitHubMode::Personal)),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/agents/worker/github-identity",
        TEST_TIMEOUT,
    );
    assert_eq!(req.json(), json!({ "mode": "personal" }));

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane
                .model
                .as_ref()
                .and_then(|model| model.agent("worker"))
                .and_then(|agent| agent.github.as_ref())
                .is_some_and(|gh| gh.mode == GitHubMode::Personal)
    });
    draw_window(&mut h.visual);

    h.finish();
}

#[gpui::test]
fn clearing_github_identity_override_sends_delete_restoring_default(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "gh-delete", r#"{"items":[]}"#);

    h.backbone.enqueue(
        "DELETE",
        "/api/agents/worker/github-identity",
        FakeReply::ok(json!({ "mode": "bot", "source": "default" })),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-github-default".into(),
                Change::GitHub("worker".into(), None),
                cx,
            );
        })
        .unwrap();

    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "DELETE",
        "/api/agents/worker/github-identity",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane
                .model
                .as_ref()
                .and_then(|model| model.agent("worker"))
                .and_then(|agent| agent.github.as_ref())
                .is_some_and(|gh| gh.mode == GitHubMode::Bot)
    });
    draw_window(&mut h.visual);

    h.finish();
}

#[gpui::test]
fn bulk_edit_reports_partial_outcomes_without_closing_form(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "bulk-edit", r#"{"items":[]}"#);

    let mut updated_worker = h.worker_access.clone();
    updated_worker["access_revision"] = json!(2);
    updated_worker["capabilities"]["secrets"] = json!(true);

    h.backbone.enqueue(
        "POST",
        "/api/access/bulk",
        FakeReply::ok(json!({
            "results": [
                { "agent": "worker", "ok": true, "access": updated_worker },
                {
                    "agent": "reviewer",
                    "ok": false,
                    "error": {
                        "code": "outside_authority",
                        "reason": "root_owner_only",
                        "message": "Owner only."
                    }
                }
            ]
        })),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.open_bulk(window, cx);
            pane.select_agent("worker".into(), window, cx);
            pane.select_agent("reviewer".into(), window, cx);
            let bulk = pane.bulk.as_mut().expect("bulk form open");
            bulk.edit = bulk::Edit::Capability;
            bulk.capability = Capability::Secrets;
            bulk.enable = true;
            pane.apply_bulk(cx);
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "POST",
        "/api/access/bulk",
        TEST_TIMEOUT,
    );
    assert_eq!(
        req.json(),
        json!({
            "agents": ["worker", "reviewer"],
            "set_capabilities": { "secrets": true }
        })
    );

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane
                .bulk
                .as_ref()
                .is_some_and(|bulk| bulk.results.len() == 2)
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            let bulk = pane.bulk.as_ref().expect("bulk form stays open");
            assert!(bulk.results[0].ok);
            assert!(!bulk.results[1].ok);
            assert!(bulk.results[1].error.is_some());
            let worker = pane
                .model
                .as_ref()
                .and_then(|model| model.agent("worker"))
                .expect("worker present");
            assert!(worker.access.has(Capability::Secrets));
            assert_eq!(worker.access.revision, 2);
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn browser_older_sessions_paginates_without_duplicating_recent_entries(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browsers-sessions");

    h.backbone.route(
        "GET",
        "/api/browsers/youtube/sessions?before=39",
        FakeReply::raw(200, BROWSER_SESSIONS_FIXTURE),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            assert_eq!(pane.browsing.older_from(), Some(39));
            pane.read_older("youtube", 39, cx);
        })
        .unwrap();

    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "GET",
        "/api/browsers/youtube/sessions?before=39",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.browsing.older.is_empty()
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            // Session #39 is already in detail.recent, so only #38 is appended.
            assert_eq!(pane.browsing.older.len(), 1);
            assert_eq!(pane.browsing.older[0].id, 38);
            assert_eq!(pane.browsing.older_before, None);
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn new_browser_sheet_creates_signing_in_browser_with_post(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-create");

    let created = browser_detail_for(
        "billing",
        "Billing",
        "signing_in",
        "https://billing.example/",
    );
    h.backbone
        .enqueue("POST", "/api/browsers", FakeReply::ok(&created));
    h.backbone
        .route("GET", "/api/browsers/billing", FakeReply::ok(&created));
    let mut list: Value = serde_json::from_str(BROWSERS_FIXTURE).expect("parse browsers");
    list["items"]
        .as_array_mut()
        .unwrap()
        .push(created["browser"].clone());
    h.backbone
        .route("GET", "/api/browsers", FakeReply::ok(&list));

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_new(window, cx);
            pane.set_browser_name_field("Billing", cx);
            pane.set_browser_opens_field("https://billing.example/", cx);
            pane.create_browser(cx);
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "POST",
        "/api/browsers",
        TEST_TIMEOUT,
    );
    assert_eq!(
        req.json(),
        json!({
            "name": "Billing",
            "opens_at": "https://billing.example/"
        })
    );

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane.browsing.new.as_ref().and_then(|n| n.id.as_deref()) == Some("billing")
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(pane.browsing.chosen.as_deref(), Some("billing"));
            assert!(pane.browsing.detail_fresh);
            assert!(pane.notice.is_none());
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn saving_new_browser_sends_post_save_closing_sheet(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-save");

    let signing_in = browser_detail_for(
        "billing",
        "Billing",
        "signing_in",
        "https://billing.example/",
    );
    let saved = browser_detail_for(
        "billing",
        "Billing Portal",
        "nobody",
        "https://billing.example/",
    );
    h.backbone
        .enqueue("POST", "/api/browsers", FakeReply::ok(&signing_in));
    h.backbone
        .route("GET", "/api/browsers/billing", FakeReply::ok(&signing_in));
    let mut list: Value = serde_json::from_str(BROWSERS_FIXTURE).expect("parse browsers");
    list["items"]
        .as_array_mut()
        .unwrap()
        .push(signing_in["browser"].clone());
    h.backbone
        .route("GET", "/api/browsers", FakeReply::ok(&list));

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_new(window, cx);
            pane.set_browser_name_field("Billing", cx);
            pane.set_browser_opens_field("https://billing.example/", cx);
            pane.create_browser(cx);
        })
        .unwrap();
    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "POST",
        "/api/browsers",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane.browsing.detail_fresh
            && pane.browsing.new.as_ref().and_then(|n| n.id.as_deref()) == Some("billing")
    });

    h.backbone
        .enqueue("POST", "/api/browsers/billing/save", FakeReply::ok(&saved));
    h.backbone
        .route("GET", "/api/browsers/billing", FakeReply::ok(&saved));
    list["items"].as_array_mut().unwrap().pop();
    list["items"]
        .as_array_mut()
        .unwrap()
        .push(saved["browser"].clone());
    h.backbone
        .route("GET", "/api/browsers", FakeReply::ok(&list));

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.set_browser_name_field("Billing Portal", cx);
            pane.browsing
                .new
                .as_mut()
                .expect("sheet open")
                .chosen
                .push("worker".into());
            pane.save_new(window, cx);
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "POST",
        "/api/browsers/billing/save",
        TEST_TIMEOUT,
    );
    let body = req.json();
    assert_eq!(body["name"], json!("Billing Portal"));
    assert!(body.get("opens_at").is_none());
    assert_eq!(body["grants"], json!(["worker"]));
    assert_eq!(body["policies"]["keep_on_sites"], json!(true));

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && pane.browsing.new.is_none()
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(pane.browsing.chosen.as_deref(), Some("billing"));
            assert_eq!(
                pane.browsing
                    .detail
                    .as_ref()
                    .map(|d| d.browser.name.as_str()),
                Some("Billing Portal")
            );
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn updating_browser_policies_sends_put_for_selected_browser(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-policies");

    let mut updated_detail: Value =
        serde_json::from_str(BROWSER_DETAIL_FIXTURE).expect("parse browser detail");
    updated_detail["policies"]["stop_before_last_button"] = json!(false);
    h.backbone.enqueue(
        "PUT",
        "/api/browsers/youtube/policies",
        FakeReply::ok(&updated_detail),
    );
    h.backbone.route(
        "GET",
        "/api/browsers/youtube",
        FakeReply::ok(&updated_detail),
    );

    let policies = Policies {
        keep_on_sites: true,
        sites: vec!["youtube.com".into(), "studio.youtube.com".into()],
        stop_before_last_button: false,
    };

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-browser-policy-stop".into(),
                Change::Browser(BrowserChange::Policies("youtube".into(), policies)),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/browsers/youtube/policies",
        TEST_TIMEOUT,
    );
    assert_eq!(
        req.json(),
        json!({
            "keep_on_sites": true,
            "sites": ["youtube.com", "studio.youtube.com"],
            "stop_before_last_button": false
        })
    );

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane
                .browsing
                .detail
                .as_ref()
                .is_some_and(|d| !d.policies.stop_before_last_button)
    });
    draw_window(&mut h.visual);

    h.finish();
}

#[gpui::test]
fn refused_browser_user_grant_stays_inline_on_open_browser(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-user-refused");

    h.backbone.enqueue(
        "POST",
        "/api/agents/reviewer/grant",
        FakeReply::refused(409, "invalid_request", "Agent lacks browser access"),
    );

    let grant = Grant::Browser {
        machine: Some("5f2c9e0d1b7a4e38".into()),
        machine_name: None,
        browser: "youtube".into(),
    };

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.browsing.pending_browser_user = Some(("youtube".into(), "reviewer".into()));
            pane.send(
                "access-browser-user-add-reviewer".into(),
                Change::Grant("reviewer".into(), grant),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "POST",
        "/api/agents/reviewer/grant",
        TEST_TIMEOUT,
    );
    assert_eq!(
        req.json(),
        json!({
            "grant": {
                "kind": "browser",
                "machine": "5f2c9e0d1b7a4e38",
                "browser": "youtube"
            }
        })
    );

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && pane.browsing.user_add_error.contains_key("youtube")
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(pane.notice.is_none());
            let (agent, msg) = pane.browsing.user_add_error.get("youtube").unwrap();
            assert_eq!(agent, "reviewer");
            assert_eq!(
                msg,
                "Agent Backbone can't take this change: Agent lacks browser access."
            );
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn granting_browser_giver_enables_named_browsers_capability(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-giver");

    let mut updated_worker = h.worker_access.clone();
    updated_worker["access_revision"] = json!(2);
    updated_worker["capabilities"]["named_browsers"] = json!(true);
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][0]["access_revision"] = json!(2);
    updated_agents["items"][0]["capabilities"]["named_browsers"] = json!(true);

    h.backbone.enqueue(
        "PUT",
        "/api/agents/worker/capabilities/named_browsers",
        FakeReply::ok(&updated_worker),
    );
    h.backbone
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.backbone.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&updated_worker),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.browsing.pending_browser_giver = Some(("youtube".into(), "worker".into()));
            pane.send(
                "access-browser-giver-add-worker".into(),
                Change::Capability("worker".into(), Capability::NamedBrowsers, true),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/agents/worker/capabilities/named_browsers",
        TEST_TIMEOUT,
    );
    assert_eq!(req.json(), json!({ "enabled": true }));

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane
                .model
                .as_ref()
                .and_then(|model| model.agent("worker"))
                .is_some_and(|agent| agent.access.has(Capability::NamedBrowsers))
    });
    draw_window(&mut h.visual);

    h.finish();
}

#[gpui::test]
fn checking_a_browser_sends_post_check_updating_detail(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-check");

    let checked = browser_detail_for("youtube", "YouTube", "nobody", "https://youtube.com/");
    h.backbone.enqueue(
        "POST",
        "/api/browsers/youtube/check",
        FakeReply::ok(&checked),
    );
    h.backbone
        .route("GET", "/api/browsers/youtube", FakeReply::ok(&checked));

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-browser-check".into(),
                Change::Browser(BrowserChange::Check("youtube".into())),
                cx,
            );
        })
        .unwrap();

    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "POST",
        "/api/browsers/youtube/check",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane
                .browsing
                .detail
                .as_ref()
                .is_some_and(|d| d.browser.state == served::State::Nobody)
    });
    draw_window(&mut h.visual);

    h.finish();
}

#[gpui::test]
fn taking_back_a_browser_sends_delete_hold_request(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-takeback");

    let released = browser_detail_for("youtube", "YouTube", "nobody", "https://youtube.com/");
    h.backbone.enqueue(
        "DELETE",
        "/api/browsers/youtube/hold",
        FakeReply::raw(200, ""),
    );
    h.backbone
        .route("GET", "/api/browsers/youtube", FakeReply::ok(&released));

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-browser-take-back".into(),
                Change::Browser(BrowserChange::TakeBack("youtube".into())),
                cx,
            );
        })
        .unwrap();

    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "DELETE",
        "/api/browsers/youtube/hold",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane
                .browsing
                .detail
                .as_ref()
                .is_some_and(|d| d.browser.state == served::State::Nobody)
    });
    draw_window(&mut h.visual);

    h.finish();
}

#[gpui::test]
fn refused_browser_delete_keeps_inline_confirmation_error(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-del-refused");

    h.backbone.enqueue(
        "DELETE",
        "/api/browsers/youtube",
        FakeReply::refused(409, "machine_unreachable", "Machine offline."),
    );

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.browsing.deleting.insert("youtube".into(), None);
            pane.browsing.pending_browser_delete = Some("youtube".into());
            pane.send(
                "access-browser-delete".into(),
                Change::Browser(BrowserChange::Delete("youtube".into())),
                cx,
            );
        })
        .unwrap();

    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "DELETE",
        "/api/browsers/youtube",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane
                .browsing
                .deleting
                .get("youtube")
                .is_some_and(Option::is_some)
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(pane.notice.is_none());
            assert_eq!(
                pane.browsing
                    .deleting
                    .get("youtube")
                    .and_then(|err| err.as_deref()),
                Some(
                    "That machine can't be reached now, so nothing was changed. Try again when it is online."
                )
            );
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn deleting_a_browser_sends_delete_removing_it_from_list(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-delete");

    let mut remaining: Value = serde_json::from_str(BROWSERS_FIXTURE).expect("parse browsers");
    remaining["items"]
        .as_array_mut()
        .unwrap()
        .retain(|b| b["id"] != "youtube");
    h.backbone
        .enqueue("DELETE", "/api/browsers/youtube", FakeReply::raw(200, ""));
    h.backbone
        .route("GET", "/api/browsers", FakeReply::ok(&remaining));

    let cursor = h.backbone.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.browsing.deleting.insert("youtube".into(), None);
            pane.browsing.pending_browser_delete = Some("youtube".into());
            pane.send(
                "access-browser-delete".into(),
                Change::Browser(BrowserChange::Delete("youtube".into())),
                cx,
            );
        })
        .unwrap();

    drive_until_request(
        &h.backbone,
        &mut h.visual,
        cursor,
        "DELETE",
        "/api/browsers/youtube",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
            && pane.browsing.chosen.as_deref() == Some("instagram")
            && pane
                .model
                .as_ref()
                .is_some_and(|m| m.browsers.items.iter().all(|b| b.id != "youtube"))
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(!pane.browsing.deleting.contains_key("youtube"));
            assert!(pane.notice.is_none());
        })
        .unwrap();

    h.finish();
}
