//! Behavioural GPUI tests for the Access and Named Browsers pane.

#[cfg(debug_assertions)]
mod answers;
#[cfg(debug_assertions)]
mod development;
#[cfg(debug_assertions)]
mod extras;
mod idle;
#[cfg(debug_assertions)]
mod orders;
#[cfg(debug_assertions)]
mod registration;
#[cfg(debug_assertions)]
mod swarms;
#[cfg(debug_assertions)]
mod tools;

use super::browsers::BrowserChange;
use super::*;
use crate::desktop::tests::{HeldReply, is_filled};
use crate::desktop::views::test_core::{
    FakeCore, FakeReply, TEST_TIMEOUT, close_window, draw_window, drive_until_request, open_window,
    wait_until,
};
use agent_interface_roster::profiles::{
    access::{Access, RepositoryAccess},
    browsers::{Policies, Site},
};
use gpui::{Keystroke, VisualTestContext, WindowHandle};
use serde_json::{Value, json};

const AGENTS_FIXTURE: &str =
    include_str!("../../../../../roster/src/profiles/access/fixtures/agents.json");
const GRANTS_REGISTRATION: &str = "browser_grants_registration_v1";
const ROLE_COORDINATOR_FIXTURE: &str =
    include_str!("../../../../../roster/src/profiles/access/fixtures/agent-role-coordinator.json");
const BROWSERS_FIXTURE: &str =
    include_str!("../../../../../roster/src/profiles/browsers/fixtures/browsers.json");
const BROWSER_DETAIL_FIXTURE: &str =
    include_str!("../../../../../roster/src/profiles/browsers/fixtures/browser.json");
const STALE_POLICIES_FIXTURE: &str = include_str!(
    "../../../../../roster/src/profiles/browsers/fixtures/error-browser-policies-stale.json"
);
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

/// A roster read can follow any detail reply at the same revision. Keep
/// their shared fields in step without putting detail-only settings on the list.
fn list_as(row: &mut Value, record: &Value) {
    row["registration_id"] = record["restart_context"]["registration_id"].clone();
    row["access_schema_version"] = record["schema_version"].clone();
    row["access_revision"] = record["revision"].clone();
    for field in [
        "mode",
        "live_mode",
        "mode_pending_until_restart",
        "unsandboxed_skip_prompts",
        "target_scope",
        "capabilities",
        "execution_access",
    ] {
        row[field] = record[field].clone();
    }
    if let Some(grants) = row["execution_access"]["grants"].as_array_mut() {
        grants.retain(|entry| entry["grant"]["kind"] != "ssh_destination");
    }
}

/// Core's refusal of Save or Done because `agent` was replaced.
fn registration_changed(agent: &str) -> FakeReply {
    let detail = json!({
        "code": "registration_changed", "message": "Registered again.", "agents": [agent],
    });
    FakeReply::raw(409, json!({ "detail": detail }).to_string())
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

/// Core's refusal of `path`, a folder outside the Dedicated Workspace Root.
fn outside_root(path: &str) -> FakeReply {
    FakeReply::refused(403, "outside_workspace_root", &outside_root_message(path))
}

fn outside_root_message(path: &str) -> String {
    format!(
        "path '{path}' is outside the profile's Dedicated Workspace Root '/home/user/work'; set \
         external_read_only=true for an owner read-only grant"
    )
}

const OUTSIDE: &str = "That file or folder is not inside the profile's Dedicated Workspace Root.";

struct AccessHarness {
    agents_json: Value,
    worker_access: Value,
    reviewer_access: Value,
    core: FakeCore,
    visible: Rc<Cell<bool>>,
    window: WindowHandle<Pane>,
    visual: VisualTestContext,
}

impl Pane {
    fn is_reading(&self) -> bool {
        self.reading || self.listing_seq < self.min_listing_seq
    }
}

impl AccessHarness {
    fn open(cx: &mut gpui::TestAppContext, label: &str, browsers_body: &str) -> Self {
        Self::open_with(cx, label, browsers_body, |_| {})
    }

    fn open_with(
        cx: &mut gpui::TestAppContext,
        label: &str,
        browsers_body: &str,
        mutate_agents: impl FnOnce(&mut Value),
    ) -> Self {
        Self::open_on(cx, FakeCore::start(label), browsers_body, mutate_agents)
    }

    fn open_on(
        cx: &mut gpui::TestAppContext,
        core: FakeCore,
        browsers_body: &str,
        mutate_agents: impl FnOnce(&mut Value),
    ) -> Self {
        let mut agents_json: Value =
            serde_json::from_str(AGENTS_FIXTURE).expect("parse agents fixture");
        mutate_agents(&mut agents_json);
        let worker_access = agent_access_from_fixture(&agents_json, "worker");
        let reviewer_access = agent_access_from_fixture(&agents_json, "reviewer");

        core.route("GET", "/api/agents", FakeReply::ok(&agents_json));
        core.route("GET", "/api/browsers", FakeReply::raw(200, browsers_body));
        core.route(
            "GET",
            "/api/agents/worker/access",
            FakeReply::ok(&worker_access),
        );
        core.route(
            "GET",
            "/api/agents/reviewer/access",
            FakeReply::ok(&reviewer_access),
        );

        let visible = Rc::new(Cell::new(true));
        let pane_visible = visible.clone();
        let connection = core.connection();
        let (window, mut visual) = open_window(cx, |window, cx| {
            let agents = crate::desktop::agent_status::start_bound(connection.clone(), cx).unwrap();
            Pane::new(connection, pane_visible, agents, window, cx)
        });

        drive_until_request(
            &core,
            &mut visual,
            0,
            "GET",
            "/api/agents/worker/access",
            TEST_TIMEOUT,
        );
        wait_until(&mut visual, window, TEST_TIMEOUT, |pane, _| {
            !pane.is_reading()
                && pane
                    .model
                    .as_ref()
                    .and_then(|model| model.agent("worker"))
                    .is_some_and(|agent| !agent.access.consequences.is_empty())
        });
        draw_window(&mut visual);

        Self {
            agents_json,
            worker_access,
            reviewer_access,
            core,
            visible,
            window,
            visual,
        }
    }

    fn select(&mut self, name: &str) {
        let cursor = self.core.request_cursor();
        let expected_path = format!("/api/agents/{name}/access");
        self.window
            .update(&mut self.visual, |pane, window, cx| {
                pane.select_agent(name.to_owned(), window, cx);
            })
            .unwrap();
        drive_until_request(
            &self.core,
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

    /// Wait until the pane neither reads nor sends.
    fn settle(&mut self) {
        wait_until(&mut self.visual, self.window, TEST_TIMEOUT, |pane, _| {
            !pane.is_reading()
                && !pane.again
                && !pane.is_sending()
                && pane.records_reading.is_empty()
        });
        draw_window(&mut self.visual);
    }

    /// Hold the roster worker at its first request while counting requests
    /// made by the pane. The fake server still answers other requests. The pane
    /// has taken in the list from the read before it.
    fn hold_roster(&mut self) -> HeldReply {
        let held = self
            .core
            .enqueue_held("GET", "/api/agents", FakeReply::ok(&self.agents_json));
        self.window
            .read_with(&self.visual, |pane, _| pane.agents.read_now())
            .unwrap();
        held.wait_arrived();
        // Left waiting, that list would arrive in the middle of the test's next step.
        self.visual.run_until_parked();
        held
    }

    /// Open the chosen agent's row `fold`, so its controls are drawn.
    fn open_fold(&mut self, fold: agents::Fold) {
        self.window
            .update(&mut self.visual, |pane, _, cx| {
                pane.fold = Some(fold);
                cx.notify();
            })
            .unwrap();
        draw_window(&mut self.visual);
    }

    fn open_browsers_on_youtube(cx: &mut gpui::TestAppContext, label: &str) -> Self {
        Self::open_on_youtube_with(cx, label, |_| {})
    }

    fn open_on_youtube_with(
        cx: &mut gpui::TestAppContext,
        label: &str,
        mutate_agents: impl FnOnce(&mut Value),
    ) -> Self {
        let mut harness = Self::open_with(cx, label, BROWSERS_FIXTURE, mutate_agents);
        let instagram =
            browser_detail_for("instagram", "Instagram", "in_use", "https://instagram.com/");
        harness
            .core
            .route("GET", "/api/browsers/instagram", FakeReply::ok(&instagram));
        harness.core.route(
            "GET",
            "/api/browsers/youtube",
            FakeReply::raw(200, BROWSER_DETAIL_FIXTURE),
        );

        let cursor = harness.core.request_cursor();
        harness
            .window
            .update(&mut harness.visual, |pane, window, cx| {
                pane.show(Shown::Browsers, window, cx);
                pane.choose_browser(Some("youtube".into()), cx);
            })
            .unwrap();
        drive_until_request(
            &harness.core,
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
        drop(self.core);
    }
}

#[gpui::test]
fn selecting_an_agent_resets_open_menus_draft_state_and_notice(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "select-agent", r#"{"items":[]}"#);

    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.menu = Some(Menu::Role);
            pane.start_add(Adding::Repository(RepositoryAccess::Write), window, cx);
            pane.add_error = Some("stale error".into());
            pane.notice = Some(Notice {
                text: "stale notice".into(),
                refused: true,
                revocation_for: None,
            });
        })
        .unwrap();

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.select_agent("reviewer".into(), window, cx);
        })
        .unwrap();
    let req = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "GET",
        "/api/agents/reviewer/access",
        TEST_TIMEOUT,
    );
    assert_eq!(
        req.header("x-agent-interface-profile-id"),
        Some(h.core.profile_id())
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

    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(pane.menu.is_none());
            assert!(pane.adding.is_none());
            assert!(pane.add_error.is_none());
            assert!(pane.notice.is_none());
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn the_detail_opens_only_an_agent_the_list_draws(cx: &mut gpui::TestAppContext) {
    // The reviewer alone is unsandboxed, and no agent uses a browser.
    let mut h = AccessHarness::open_with(cx, "listed-detail", r#"{"items":[]}"#, |agents| {
        for agent in agents["items"].as_array_mut().unwrap() {
            if agent["name"] == "reviewer" {
                agent["mode"] = json!("unsandboxed");
            }
        }
    });
    let selected = |h: &mut AccessHarness| {
        h.window
            .read_with(&h.visual, |pane, _| pane.selected.clone())
            .unwrap()
    };
    let filter = |h: &mut AccessHarness, chosen: model::Filter| {
        h.window
            .update(&mut h.visual, |pane, _, cx| pane.set_filter(chosen, cx))
            .unwrap();
    };
    let bulk = |h: &mut AccessHarness| {
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                pane.switch_bulk(window, cx)
            })
            .unwrap();
    };
    assert_eq!(selected(&mut h).as_deref(), Some("worker"));

    // A filter that leaves out the open agent opens the first it draws.
    filter(&mut h, model::Filter::Unsandboxed);
    assert_eq!(selected(&mut h).as_deref(), Some("reviewer"));

    // One that keeps none opens none, nor does a read after it.
    filter(&mut h, model::Filter::Browser);
    assert_eq!(selected(&mut h), None);
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_reading()
    });
    assert_eq!(selected(&mut h), None);

    // A filter chosen during a bulk edit applies once it is done.
    filter(&mut h, model::Filter::All);
    assert_eq!(selected(&mut h).as_deref(), Some("worker"));
    bulk(&mut h);
    filter(&mut h, model::Filter::Unsandboxed);
    assert_eq!(selected(&mut h).as_deref(), Some("worker"));
    bulk(&mut h);
    assert_eq!(selected(&mut h).as_deref(), Some("reviewer"));

    h.finish();
}

/// The list of browsers can be older than the agent's record.
#[gpui::test]
fn no_browsers_is_not_said_while_an_agent_has_one_not_read_yet(cx: &mut gpui::TestAppContext) {
    fn said(h: &AccessHarness) -> Vec<String> {
        let texts = h
            .window
            .read_with(&h.visual, |pane, _| pane.selection.borrow().texts())
            .unwrap();
        let about = |text: &String| text == "No browsers yet." || text == "A browser not read yet.";
        texts.into_iter().filter(about).collect()
    }
    let mut h = AccessHarness::open_with(cx, "unlisted-browser", r#"{"items":[]}"#, |agents| {
        agents["items"][0]["execution_access"]["grants"] = json!([{
            "id": "019c0000000070008000000000000021",
            "grant": {
                "kind": "browser",
                "machine": "5f2c9e0d1b7a4e38",
                "machine_name": "laptop",
                "browser": "new"
            },
            "status": "active_in_launch",
            "agent_machine": "5f2c9e0d1b7a4e38",
            "agent_machine_name": "laptop",
            "granted_at": "2026-11-21T09:05:00Z",
            "granted_by": null,
            "status_detail": null
        }]);
    });
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.model.as_ref().is_some_and(|model| model.browsers_read)
    });
    h.open_fold(agents::Fold::Browsers);
    assert_eq!(said(&h), ["A browser not read yet."]);
    h.select("reviewer");
    h.open_fold(agents::Fold::Browsers);
    assert_eq!(said(&h), ["No browsers yet."]);

    // The Browsers tab stands for every agent.
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.show(Shown::Browsers, window, cx);
        })
        .unwrap();
    draw_window(&mut h.visual);
    assert_eq!(said(&h), ["A browser not read yet."]);
    h.finish();
}

#[gpui::test]
fn outside_authority_refusal_shows_notice_keeping_record_writable(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "cap-refused", r#"{"items":[]}"#);
    h.select("reviewer");

    h.core.enqueue(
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

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-capability-docker".into(),
                Change::Capability(pane.chosen("reviewer"), Capability::Docker, true),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.core,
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
                    revocation_for: None,
                })
            );
            let reviewer = pane
                .model
                .as_ref()
                .and_then(|model| model.agent("reviewer"))
                .expect("reviewer present");
            assert!(reviewer.access.writable());
        })
        .unwrap();

    h.finish();
}

/// What a role starts with is only read, and no refusal shows a code.
#[gpui::test]
fn a_role_weighed_while_the_home_moves_says_so_in_words(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "role-moves", r#"{"items":[]}"#);
    h.select("reviewer");
    h.open_fold(agents::Fold::Role);
    let moving = FakeReply::refused(503, "home_moving", "The home is moving.");
    let defaults = "/api/roles/coordinator/defaults";
    h.core.route("GET", defaults, moving);
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.start_place(pane.chosen("reviewer"), Role::Coordinator, cx);
        })
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        let placing = pane.placing.as_ref();
        placing.is_some_and(|placing| placing.defaults.is_some())
    });
    let error = Error::HomeMoving { retry_after: 1 };
    h.window
        .update(&mut h.visual, |pane, _, _| {
            let read = pane.placing.as_ref().unwrap().defaults.as_ref().unwrap();
            let said = read.as_ref().err().map(String::as_str);
            assert_eq!(said, error.home_unread());
        })
        .unwrap();
    let changed = super::refusal(Failure::Connection(error));
    assert_eq!(Some(changed.as_str()), error.home_refusal());
    h.finish();
}

/// Nothing is changed before the role is confirmed, so a failed read of what it
/// starts with is not called a change.
#[gpui::test]
fn a_role_whose_start_cannot_be_read_is_not_called_a_change(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "role-unread", r#"{"items":[]}"#);
    h.select("reviewer");
    h.open_fold(agents::Fold::Role);
    let defaults = "/api/roles/coordinator/defaults";
    h.core
        .route("GET", defaults, FakeReply::raw(200, "not json"));
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.start_place(pane.chosen("reviewer"), Role::Coordinator, cx);
        })
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        let placing = pane.placing.as_ref();
        placing.is_some_and(|placing| placing.defaults.is_some())
    });
    h.window
        .read_with(&h.visual, |pane, _| {
            let read = pane.placing.as_ref().unwrap().defaults.as_ref().unwrap();
            let said = read.as_ref().unwrap_err();
            assert!(said.contains("could not be read"), "{said}");
            assert!(said.contains("The role was not changed"), "{said}");
        })
        .unwrap();
    h.finish();
}

#[gpui::test]
fn role_placement_closes_panel_after_confirming_put_place(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "role-place", r#"{"items":[]}"#);
    h.select("reviewer");
    h.open_fold(agents::Fold::Role);

    let defaults = coordinator_defaults_json();
    h.core.route(
        "GET",
        "/api/roles/coordinator/defaults",
        FakeReply::ok(&defaults),
    );

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.start_place(pane.chosen("reviewer"), Role::Coordinator, cx);
        })
        .unwrap();
    drive_until_request(
        &h.core,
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
    placed["superior"] = Value::Null;
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][1]["role"] = json!("coordinator");
    updated_agents["items"][1]["superior"] = Value::Null;

    // A read started before the edit is still in flight when it settles.
    let held = h
        .core
        .enqueue_held("GET", "/api/agents", FakeReply::ok(&h.agents_json));
    h.window
        .update(&mut h.visual, |pane, _, _| pane.agents.read_now())
        .unwrap();
    held.wait_arrived();
    h.core
        .enqueue("PUT", "/api/agents/reviewer/place", FakeReply::ok(&placed));
    h.core
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-role".into(),
                Change::Place(pane.chosen("reviewer"), Role::Coordinator, None),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/agents/reviewer/place",
        TEST_TIMEOUT,
    );
    assert_eq!(
        req.json(),
        json!({ "role": "coordinator", "superior": null })
    );

    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && pane.placing.is_none()
    });
    held.release();
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "GET",
        "/api/agents",
        TEST_TIMEOUT,
    );
    h.settle();

    h.window
        .read_with(&h.visual, |pane, _| {
            let reviewer = pane
                .model
                .as_ref()
                .and_then(|model| model.agent("reviewer"))
                .expect("reviewer present");
            assert_eq!(reviewer.role, Some(Role::Coordinator));
            assert!(reviewer.superior.is_none());
            assert!(pane.notice.is_none());
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn role_placement_refusal_keeps_panel_open_with_refusal_notice(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "role-refused", r#"{"items":[]}"#);
    h.select("reviewer");
    h.open_fold(agents::Fold::Role);

    let defaults = coordinator_defaults_json();
    h.core.route(
        "GET",
        "/api/roles/coordinator/defaults",
        FakeReply::ok(&defaults),
    );

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.start_place(pane.chosen("reviewer"), Role::Coordinator, cx);
        })
        .unwrap();
    drive_until_request(
        &h.core,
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

    h.core.enqueue(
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

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-role".into(),
                Change::Place(pane.chosen("reviewer"), Role::Coordinator, None),
                cx,
            );
        })
        .unwrap();
    drive_until_request(
        &h.core,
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
                    revocation_for: None,
                })
            );
        })
        .unwrap();

    h.finish();
}

/// Nothing is switched before it is confirmed, so a failed read of what the
/// switch does is not called a change, nor is one that a moving home refused.
/// Core's own reason stays.
#[gpui::test]
fn a_switch_whose_effect_cannot_be_read_is_not_called_a_change(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "mode-unread", r#"{"items":[]}"#);
    h.select("reviewer");
    h.open_fold(agents::Fold::Runs);
    let preflight = "/api/agents/reviewer/mode/preflight?mode=unsandboxed";
    let refused = FakeReply::refused(403, "forbidden", "Only the owner may ask.");
    let moving = FakeReply::refused(503, "home_moving", "The home is moving.");
    let unread = Error::HomeMoving { retry_after: 1 }.home_unread().unwrap();
    for (reply, expected) in [
        (FakeReply::raw(200, "not json"), "The mode was not changed"),
        (refused, "Only the owner may ask."),
        (moving, unread),
    ] {
        h.core.route("GET", preflight, reply);
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.start_switch(pane.chosen("reviewer"), Mode::Unsandboxed, cx);
            })
            .unwrap();
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            let switching = pane.switching.as_ref();
            switching.is_some_and(|switching| switching.preflight.is_some())
        });
        h.window
            .read_with(&h.visual, |pane, _| {
                let read = pane.switching.as_ref().unwrap().preflight.as_ref().unwrap();
                let said = read.as_ref().unwrap_err();
                assert!(said.contains(expected), "{said}");
            })
            .unwrap();
    }
    h.finish();
}

#[gpui::test]
fn mode_switch_clears_panel_with_session_reset_notice(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "mode-switch", r#"{"items":[]}"#);
    h.select("reviewer");
    h.open_fold(agents::Fold::Runs);

    h.core.route(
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

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.start_switch(pane.chosen("reviewer"), Mode::Unsandboxed, cx);
        })
        .unwrap();
    drive_until_request(
        &h.core,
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

    h.core.enqueue(
        "PUT",
        "/api/agents/reviewer/mode",
        FakeReply::ok(json!({
            "access": unsandboxed,
            "native_session_resets": true,
            "session_reset_notice": "CLI session reset for unsandboxed launch."
        })),
    );
    h.core
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.core.route(
        "GET",
        "/api/agents/reviewer/access",
        FakeReply::ok(&unsandboxed),
    );

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-mode".into(),
                Change::Mode(pane.chosen("reviewer"), Mode::Unsandboxed),
                cx,
            );
        })
        .unwrap();

    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/agents/reviewer/mode",
        TEST_TIMEOUT,
    );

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
                    revocation_for: None,
                })
            );
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn skip_prompts_toggle_sends_put_with_warning_notice(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_with(cx, "skip-prompts", r#"{"items":[]}"#, |agents| {
        agents["items"][1]["mode"] = json!("unsandboxed");
        agents["items"][1]["unsandboxed_skip_prompts"] = json!(false);
    });
    h.select("reviewer");
    h.open_fold(agents::Fold::Runs);
    h.window
        .read_with(&h.visual, |pane, _| {
            let reviewer = pane.model.as_ref().unwrap().agent("reviewer").unwrap();
            assert_eq!(reviewer.access.mode, Mode::Unsandboxed);
            assert!(!reviewer.access.unsandboxed_skip_prompts);
        })
        .unwrap();

    let mut updated = h.reviewer_access.clone();
    updated["access_revision"] = json!(2);
    updated["unsandboxed_skip_prompts"] = json!(true);
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][1]["access_revision"] = json!(2);
    updated_agents["items"][1]["unsandboxed_skip_prompts"] = json!(true);

    h.core.enqueue(
        "PUT",
        "/api/agents/reviewer/unsandboxed-skip-prompts",
        FakeReply::ok(json!({
            "access": updated,
            "warning": "Permission prompts are disabled for reviewer."
        })),
    );
    h.core
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.core.route(
        "GET",
        "/api/agents/reviewer/access",
        FakeReply::ok(&updated),
    );

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-skip-prompts".into(),
                Change::SkipPrompts(pane.chosen("reviewer"), true),
                cx,
            );
        })
        .unwrap();

    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/agents/reviewer/unsandboxed-skip-prompts",
        TEST_TIMEOUT,
    );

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
                    revocation_for: None,
                })
            );
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn refused_grant_add_keeps_inline_error_across_agent_switches(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "grant-refused", r#"{"items":[]}"#);

    h.core.enqueue(
        "POST",
        "/api/agents/worker/grant",
        FakeReply::refused(409, "invalid_request", "Unknown repository slug"),
    );

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_add(Adding::Repository(RepositoryAccess::Write), window, cx);
            pane.add_field
                .update(cx, |field, cx| field.set_value("example/missing", cx));
            assert!(pane.submit_add(cx));
        })
        .unwrap();

    let req = drive_until_request(
        &h.core,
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
                Some("Agent Interface Core can't take this change: Unknown repository slug.")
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
                Some("Agent Interface Core can't take this change: Unknown repository slug.")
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
            assert!(
                !pane
                    .add_drafts
                    .contains_key(&("worker".into(), Slot::Folder))
            );
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn escape_keeps_an_add_draft_whose_row_is_closed(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "grant-closed-row", r#"{"items":[]}"#);

    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_add(Adding::Folder(Access::Read), window, cx);
            pane.add_field
                .update(cx, |field, cx| field.set_value("/home/user/scratch", cx));
        })
        .unwrap();
    h.open_fold(agents::Fold::Runs);

    h.window
        .update(&mut h.visual, |pane, window, cx| {
            assert!(!pane.key(&Keystroke::parse("escape").unwrap(), window, cx));
            assert!(pane.adding.is_some());
            assert_eq!(pane.add_draft_value(cx), "/home/user/scratch");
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
        .push(new_grant);

    // Keep standing GET /api/agents and GET /api/agents/worker/access stale at
    // revision 1 so only the POST mutation reply installs the new grant & rev 2.
    h.core.enqueue(
        "POST",
        "/api/agents/worker/grant",
        FakeReply::ok(&updated_worker),
    );

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_add(Adding::Repository(RepositoryAccess::Write), window, cx);
            pane.add_field
                .update(cx, |field, cx| field.set_value("example/extra", cx));
            assert!(pane.submit_add(cx));
        })
        .unwrap();

    let req = drive_until_request(
        &h.core,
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
        .read_with(&h.visual, |pane, cx| {
            assert!(pane.add_field.read(cx).value().is_empty());
            assert!(
                !pane
                    .add_drafts
                    .contains_key(&("worker".into(), Slot::Repository))
            );
            assert!(pane.add_error.is_none());
            assert!(pane.notice.is_none());
            let worker = pane
                .model
                .as_ref()
                .and_then(|model| model.agent("worker"))
                .expect("worker present");
            assert_eq!(worker.access.revision, 2);
            assert!(worker.access.execution_access.grants.iter().any(|entry| {
                matches!(
                    &entry.grant,
                    Grant::Repository { repo, access }
                        if repo == "example/extra" && *access == RepositoryAccess::Write
                )
            }));
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn a_grant_reply_for_a_name_registered_again_since_is_not_shown(cx: &mut gpui::TestAppContext) {
    let registered = |agents: &mut Value, id: &str| {
        let items = agents["items"].as_array_mut().unwrap();
        let worker = items.iter_mut().find(|a| a["name"] == "worker").unwrap();
        worker["registration_id"] = json!(id);
    };
    let mut h = AccessHarness::open_with(cx, "grant-registered-again", r#"{"items":[]}"#, |a| {
        registered(a, "reg-worker-1")
    });
    // A list read that lands before the reply would undo the swap below.
    let held = h.hold_roster();
    // From now on the list names the new registration.
    let mut again = h.agents_json.clone();
    registered(&mut again, "reg-worker-2");
    h.core.route("GET", "/api/agents", FakeReply::ok(&again));
    let mut updated_worker = h.worker_access.clone();
    updated_worker["access_revision"] = json!(21);
    h.core.enqueue(
        "POST",
        "/api/agents/worker/grant",
        FakeReply::ok(&updated_worker),
    );

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_add(Adding::Repository(RepositoryAccess::Write), window, cx);
            pane.add_field
                .update(cx, |field, cx| field.set_value("example/extra", cx));
            assert!(pane.submit_add(cx));
            // Forgotten and registered again under its name while it is
            // sent: a list read meanwhile shows the new registration.
            let model = pane.model.as_mut().unwrap();
            let worker = model
                .overview
                .agents
                .iter_mut()
                .find(|a| a.name == "worker");
            worker.unwrap().registration_id = Some("reg-worker-2".into());
        })
        .unwrap();
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        "/api/agents/worker/grant",
        TEST_TIMEOUT,
    );
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "GET",
        "/api/agents/worker/access",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
    });
    h.window
        .read_with(&h.visual, |pane, _| {
            let worker = pane.model.as_ref().and_then(|m| m.agent("worker")).unwrap();
            assert_ne!(worker.access.revision, 21);
            let said = [
                pane.add_error.clone(),
                pane.notice.as_ref().map(|n| n.text.clone()),
                pane.add_drafts.values().find_map(|d| d.error.clone()),
            ];
            assert!(
                said.iter()
                    .flatten()
                    .any(|e| e.contains("registered again")),
                "{said:?}"
            );
        })
        .unwrap();
    held.release();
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
    h.core.enqueue(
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
    h.core
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.core.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&updated_worker),
    );

    let cursor = h.core.request_cursor();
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
        &h.core,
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
                    revocation_for: Some("worker".into()),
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

/// A swarm's agent is not managed here, but a browser it was given is the
/// person's to take back.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_swarms_agent_is_not_listed_and_its_browser_can_still_be_taken_away(
    cx: &mut gpui::TestAppContext,
) {
    let grant = "019c0000000070008000000000000021";
    let mut h = AccessHarness::open_on_youtube_with(cx, "swarm-browser", |agents| {
        // The agent the browser's own record says may use it.
        let mut member = agents["items"][1].clone();
        member["name"] = json!("poster");
        member["registration_id"] = json!("abcdef1234567890abcdef1234567891");
        member["role"] = json!("swarm_member");
        member["tags"] = json!(["swarm:research"]);
        member["execution_access"]["grants"] = json!([{
            "id": grant,
            "grant": {
                "kind": "browser",
                "machine": "5f2c9e0d1b7a4e38",
                "machine_name": "laptop",
                "browser": "youtube"
            },
            "status": "active_in_launch",
            "agent_machine": "5f2c9e0d1b7a4e38",
            "agent_machine_name": "laptop",
            "granted_at": "2026-11-21T09:05:00Z",
            "granted_by": null,
            "status_detail": null
        }]);
        agents["items"].as_array_mut().unwrap().push(member);
    });
    h.window
        .read_with(&h.visual, |pane, cx| {
            let model = pane.model.as_ref().unwrap();
            assert!(model.agent("poster").is_some());
            let listing = pane.listing(model, cx);
            let rows: Vec<_> = listing.rows().map(|agent| agent.name.as_str()).collect();
            assert_eq!(rows, ["worker", "reviewer"]);
            assert!(browsers::offered(model).is_empty());
        })
        .unwrap();

    h.visual.simulate_resize(gpui::size(px(1000.0), px(2400.0)));
    draw_window(&mut h.visual);
    let remove = h
        .visual
        .debug_bounds("access-browser-grant-poster-remove")
        .expect("the browser can be taken from it");
    let cursor = h.core.request_cursor();
    h.visual
        .simulate_click(remove.center(), gpui::Modifiers::none());
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "DELETE",
        &format!("/api/agents/poster/grants/{grant}"),
        TEST_TIMEOUT,
    );
    h.finish();
}

/// Taking a folder from the running launch that uses it asks first, and Escape
/// keeps it; a grant that applies live, or whose agent isn't using it, is
/// revoked at once.
#[gpui::test]
fn revoking_asks_first_only_where_it_stops_the_agent(cx: &mut gpui::TestAppContext) {
    const FOLDER: &str = "019c0000000070008000000000000001";
    const REPOSITORY: &str = "019c0000000070008000000000000002";
    let mut h = AccessHarness::open(cx, "grant-revoke-asks", r#"{"items":[]}"#);
    h.open_fold(agents::Fold::Folders);
    let revoke = |pane: &mut Pane, id: &str, cx: &mut gpui::Context<Pane>| {
        pane.revoke("revoke".into(), "worker".into(), id.into(), cx);
    };

    h.window
        .update(&mut h.visual, |pane, _, cx| revoke(pane, FOLDER, cx))
        .unwrap();
    draw_window(&mut h.visual);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            assert_eq!(pane.revoking.as_deref(), Some(FOLDER));
            assert!(pane.sending.is_none());
            assert!(pane.key(&Keystroke::parse("escape").unwrap(), window, cx));
            assert!(pane.revoking.is_none() && pane.sending.is_none());

            // Nothing is asked while another change is being sent.
            pane.sending = Some("other".into());
            revoke(pane, FOLDER, cx);
            assert!(pane.revoking.is_none());
            pane.sending = None;

            // The question goes once the launch no longer uses the grant.
            revoke(pane, FOLDER, cx);
            let access = &mut pane.model.as_mut().unwrap().overview.agents[0].access;
            access.execution_access.grants[0].status = GrantStatus::Configured;
            pane.sync_revoking();
            assert!(pane.revoking.is_none());
            for id in [FOLDER, REPOSITORY] {
                revoke(pane, id, cx);
                assert!(pane.revoking.is_none());
                assert!(pane.sending.take().is_some());
            }
        })
        .unwrap();
    h.finish();
}

/// Cleanup notices are read once, not with every poll; dismissing one asks
/// Core, hides it and reads them again.
#[gpui::test]
fn dismissing_a_cleanup_notice_asks_core_and_hides_it(cx: &mut gpui::TestAppContext) {
    const NOTICES: &str =
        include_str!("../../../../../roster/src/profiles/access/fixtures/cleanup-notices.json");
    const ROUTE: &str = "/api/cleanup-notices";
    let mut h = AccessHarness::open(cx, "cleanup", r#"{"items":[]}"#);
    let mut notices: Value = serde_json::from_str(NOTICES).unwrap();
    h.core.route("GET", ROUTE, FakeReply::ok(&notices));
    let wake = |h: &mut AccessHarness| {
        h.window
            .update(&mut h.visual, |pane, _, cx| pane.wake(cx))
            .unwrap()
    };
    wake(&mut h);
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.cleanup.len() == 2 && !pane.is_reading()
    });
    draw_window(&mut h.visual);
    let words = h
        .window
        .read_with(&h.visual, |pane, _| cleanup_words(&pane.cleanup[0]))
        .unwrap();
    assert_eq!(
        words,
        "An old program secrets file is still on disk on laptop, and Agent Interface Core no \
         longer uses it: /home/user/.local/share/example/program-secrets.env. It names API_KEY. \
         Used before by deployer. Dismissing this notice does not delete it."
    );

    // A poll does not read them again.
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_reading()
    });
    assert!(
        h.core.requests()[cursor..]
            .iter()
            .all(|request| request.path != ROUTE)
    );

    let id = "019c0000000070008000000000000041";
    let gone = format!("{ROUTE}/{id}");
    h.core.enqueue("DELETE", &gone, FakeReply::raw(204, ""));
    notices["items"].as_array_mut().unwrap().remove(0);
    h.core.route("GET", ROUTE, FakeReply::ok(&notices));
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                format!("access-cleanup-{id}"),
                Change::DismissCleanup(id.into()),
                cx,
            );
        })
        .unwrap();
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "DELETE",
        &gone,
        TEST_TIMEOUT,
    );
    drive_until_request(&h.core, &mut h.visual, cursor, "GET", ROUTE, TEST_TIMEOUT);
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && !pane.reading_cleanup
    });
    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(pane.cleanup.len(), 1);
            assert_eq!(pane.notice, None);
        })
        .unwrap();

    // A refused dismissal keeps its notice, and says so with no agent chosen.
    let id = "019c0000000070008000000000000042";
    h.core.enqueue(
        "DELETE",
        &format!("{ROUTE}/{id}"),
        FakeReply::raw(500, "{}"),
    );
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                format!("access-cleanup-{id}"),
                Change::DismissCleanup(id.into()),
                cx,
            );
        })
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.notice.is_some() && !pane.reading_cleanup
    });
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            assert_eq!(pane.cleanup.len(), 1);
            pane.selected = None;
            cx.notify();
        })
        .unwrap();
    draw_window(&mut h.visual);
    assert!(h.visual.debug_bounds("access-notice").is_some());
    h.finish();
}

#[gpui::test]
fn team_scope_agent_removal_sends_delete_updating_members(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_with(cx, "scope-remove", r#"{"items":[]}"#, |agents| {
        agents["items"][0]["target_scope"]["agents"] = json!(["reviewer"]);
    });
    h.open_fold(agents::Fold::Manages);
    h.window
        .read_with(&h.visual, |pane, _| {
            let worker = pane.model.as_ref().unwrap().agent("worker").unwrap();
            assert_eq!(worker.access.target_scope.agents, vec!["reviewer"]);
        })
        .unwrap();

    let mut updated_worker = h.worker_access.clone();
    updated_worker["access_revision"] = json!(2);
    updated_worker["target_scope"]["agents"] = json!([]);
    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][0]["access_revision"] = json!(2);
    updated_agents["items"][0]["target_scope"]["agents"] = json!([]);

    h.core.enqueue(
        "DELETE",
        "/api/agents/worker/scope/agents/reviewer",
        FakeReply::ok(&updated_worker),
    );
    h.core
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));
    h.core.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&updated_worker),
    );

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-scope-agent-remove-reviewer".into(),
                Change::ScopeAgent(pane.chosen("worker"), pane.chosen("reviewer"), false),
                cx,
            );
        })
        .unwrap();

    drive_until_request(
        &h.core,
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
fn an_agent_in_a_team_by_its_place_has_no_way_out_there(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_with(cx, "scope-placed", r#"{"items":[]}"#, |agents| {
        let mut add = |name: &str, role: &str, tags: Value| {
            let mut agent = agents["items"][1].clone();
            agent["name"] = json!(name);
            agent["registration_id"] = json!(format!("reg-{name}"));
            agent["role"] = json!(role);
            agent["tags"] = tags;
            agents["items"].as_array_mut().unwrap().push(agent);
        };
        add("helper", "main", json!([]));
        add("fix-coder", "swarm_member", json!(["swarm:fix"]));
        add("fix-lead", "swarm_coordinator", json!(["swarm:fix"]));
        // One that the list of agents doesn't have (yet) is shown by its name.
        agents["items"][0]["target_scope"] = json!({
            "kind": "team",
            "agents": ["helper", "fix-coder", "reviewer", "fix-lead", "new"],
            "placed": ["helper", "fix-coder", "fix-lead", "new"],
        });
    });
    h.open_fold(agents::Fold::Manages);
    h.window
        .read_with(&h.visual, |pane, _| {
            use scope::Member::{Added, Placed, Swarm};
            let model = pane.model.as_ref().unwrap();
            let worker = model.agent("worker").unwrap();
            assert_eq!(
                scope::team(&worker.access.target_scope, model),
                [
                    Added("reviewer"),
                    Placed("helper"),
                    Placed("new"),
                    Swarm("fix", 2)
                ]
            );
        })
        .unwrap();
    let mut drawn = |line: &'static str| h.visual.debug_bounds(line).is_some();
    assert!(drawn("access-scope-agent-reviewer-remove"));
    assert!(drawn("access-scope-placed-helper") && drawn("access-scope-swarm-fix"));
    assert!(!drawn("access-scope-agent-helper-remove"));
    h.finish();
}

#[gpui::test]
fn a_github_reply_for_a_name_registered_again_since_is_not_shown(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_with(cx, "gh-registered-again", r#"{"items":[]}"#, |agents| {
        agents["items"][0]["registration_id"] = json!("reg-worker-1");
        agents["items"][0]["github"]["mode"] = json!("personal");
        agents["items"][0]["github"]["source"] = json!("override");
    });
    h.open_fold(agents::Fold::GitHub);
    // A list read that lands before the reply would undo the swap below.
    let held = h.hold_roster();
    h.core.enqueue(
        "DELETE",
        "/api/agents/worker/github-identity",
        FakeReply::ok(json!({ "mode": "bot", "source": "default" })),
    );
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-github-default".into(),
                Change::GitHub(pane.chosen("worker"), None),
                cx,
            );
            // Registered again under its name while the change is sent.
            let model = pane.model.as_mut().unwrap();
            let worker = model
                .overview
                .agents
                .iter_mut()
                .find(|a| a.name == "worker");
            worker.unwrap().registration_id = Some("reg-worker-2".into());
        })
        .unwrap();
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "DELETE",
        "/api/agents/worker/github-identity",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
    });
    h.window
        .read_with(&h.visual, |pane, _| {
            let worker = pane.model.as_ref().unwrap().agent("worker").unwrap();
            assert_eq!(worker.github.as_ref().unwrap().mode, GitHubMode::Personal);
            let notice = pane.notice.as_ref().map(|n| n.text.clone());
            assert!(
                notice
                    .as_deref()
                    .is_some_and(|n| n.contains("registered again")),
                "{notice:?}"
            );
        })
        .unwrap();
    held.release();
    h.finish();
}

#[gpui::test]
fn clearing_github_identity_override_sends_delete_restoring_default(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_with(cx, "gh-delete", r#"{"items":[]}"#, |agents| {
        agents["items"][0]["github"]["mode"] = json!("personal");
        agents["items"][0]["github"]["source"] = json!("override");
    });
    h.open_fold(agents::Fold::GitHub);
    h.window
        .read_with(&h.visual, |pane, _| {
            let worker = pane.model.as_ref().unwrap().agent("worker").unwrap();
            assert_eq!(worker.github.as_ref().unwrap().mode, GitHubMode::Personal);
        })
        .unwrap();

    let mut updated_agents = h.agents_json.clone();
    updated_agents["items"][0]["github"]["mode"] = json!("bot");
    updated_agents["items"][0]["github"]["source"] = json!("default");

    h.core.enqueue(
        "DELETE",
        "/api/agents/worker/github-identity",
        FakeReply::ok(json!({ "mode": "bot", "source": "default" })),
    );
    h.core
        .route("GET", "/api/agents", FakeReply::ok(&updated_agents));

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-github-default".into(),
                Change::GitHub(pane.chosen("worker"), None),
                cx,
            );
        })
        .unwrap();

    drive_until_request(
        &h.core,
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
    updated_worker["capabilities"]["named_browsers"] = json!(true);

    h.core.enqueue(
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

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.open_bulk(window, cx);
            pane.select_agent("worker".into(), window, cx);
            pane.select_agent("reviewer".into(), window, cx);
            let bulk = pane.bulk.as_mut().expect("bulk form open");
            bulk.edit = bulk::Edit::Capability;
            bulk.capability = Capability::NamedBrowsers;
            bulk.enable = true;
            pane.apply_bulk(cx);
        })
        .unwrap();

    let req = drive_until_request(
        &h.core,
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
            "set_capabilities": { "named_browsers": true }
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
            assert!(worker.access.has(Capability::NamedBrowsers));
            assert_eq!(worker.access.revision, 2);
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn only_a_form_that_offers_external_names_it_for_a_folder_outside_the_root(
    cx: &mut gpui::TestAppContext,
) {
    const PATH: &str = "/srv/handbook";
    let mut h = AccessHarness::open(cx, "outside-root", r#"{"items":[]}"#);
    h.core
        .enqueue("POST", "/api/agents/worker/grant", outside_root(PATH));
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_add(Adding::Folder(Access::Read), window, cx);
            pane.set_add_field(PATH, cx);
            assert!(pane.submit_add(cx));
        })
        .unwrap();
    h.settle();
    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(pane.add_error, Some(format!("{OUTSIDE}{WITH_EXTERNAL}")));
        })
        .unwrap();

    // A bulk edit offers Read and Write alone.
    let error = json!({"code": "outside_workspace_root", "message": outside_root_message(PATH)});
    h.core.enqueue(
        "POST",
        "/api/access/bulk",
        FakeReply::ok(json!({"results": [{"agent": "worker", "ok": false, "error": error}]})),
    );
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.open_bulk(window, cx);
            pane.select_agent("worker".into(), window, cx);
            let bulk = pane.bulk.as_mut().unwrap();
            bulk.kind = bulk::Kind::Folder;
            bulk.target
                .update(cx, |field, cx| field.set_value(PATH, cx));
            pane.apply_bulk(cx);
        })
        .unwrap();
    h.settle();
    h.window
        .read_with(&h.visual, |pane, _| {
            let refused = pane.bulk.as_ref().unwrap().results[0].error.clone();
            assert_eq!(refused_words(refused.unwrap()), OUTSIDE);
        })
        .unwrap();
    h.finish();
}

#[gpui::test]
fn bulk_edit_says_how_it_went_for_agents_the_reply_has_no_single_row_for(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = AccessHarness::open(cx, "bulk-unanswered", r#"{"items":[]}"#);
    // No later read says what Core holds while verifying the read-only state.
    h.core.route("GET", "/api/agents", FakeReply::raw(500, ""));
    h.core
        .route("GET", "/api/agents/worker/access", FakeReply::raw(500, ""));
    h.core.route(
        "GET",
        "/api/agents/reviewer/access",
        FakeReply::raw(500, ""),
    );
    let mut updated_worker = h.worker_access.clone();
    updated_worker["access_revision"] = json!(2);
    // Two rows for worker, none for reviewer.
    h.core.enqueue(
        "POST",
        "/api/access/bulk",
        FakeReply::ok(json!({
            "results": [
                { "agent": "worker", "ok": true, "access": updated_worker },
                { "agent": "worker", "ok": true, "access": updated_worker }
            ]
        })),
    );
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.open_bulk(window, cx);
            pane.select_agent("worker".into(), window, cx);
            pane.select_agent("reviewer".into(), window, cx);
            let bulk = pane.bulk.as_mut().expect("bulk form open");
            bulk.edit = bulk::Edit::Capability;
            bulk.capability = Capability::NamedBrowsers;
            bulk.enable = true;
            pane.apply_bulk(cx);
        })
        .unwrap();
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        "/api/access/bulk",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
    });
    draw_window(&mut h.visual);
    h.window
        .read_with(&h.visual, |pane, _| {
            let bulk = pane.bulk.as_ref().expect("bulk form stays open");
            let agents: Vec<&str> = bulk.results.iter().map(|r| r.agent.as_str()).collect();
            assert_eq!(agents, ["worker", "reviewer"]);
            assert!(bulk.results.iter().all(|r| !r.ok && r.error.is_some()));
            let model = pane.model.as_ref().unwrap();
            for name in agents {
                assert!(!model.agent(name).unwrap().access.writable(), "{name}");
            }
        })
        .unwrap();
    h.finish();
}

#[gpui::test]
fn closed_bulk_form_says_which_edits_were_refused_and_which_are_unknown(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = AccessHarness::open(cx, "bulk-closed-unknown", r#"{"items":[]}"#);
    // Worker is refused; reviewer has no row of its own.
    h.core.enqueue(
        "POST",
        "/api/access/bulk",
        FakeReply::ok(json!({
            "results": [{
                "agent": "worker",
                "ok": false,
                "error": { "code": "outside_authority", "reason": "root_owner_only", "message": "Owner only." }
            }]
        })),
    );
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.open_bulk(window, cx);
            pane.select_agent("worker".into(), window, cx);
            pane.select_agent("reviewer".into(), window, cx);
            let bulk = pane.bulk.as_mut().expect("bulk form open");
            bulk.edit = bulk::Edit::Capability;
            bulk.capability = Capability::NamedBrowsers;
            bulk.enable = true;
            pane.apply_bulk(cx);
            pane.bulk = None;
        })
        .unwrap();
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        "/api/access/bulk",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
    });
    h.window
        .read_with(&h.visual, |pane, _| {
            let notice = pane.notice.as_ref().expect("closed form's outcome said");
            assert_eq!(
                notice.text,
                "The bulk edit was not done for worker. Whether the bulk edit was made for \
                 reviewer is not known; their access is shown read-only until it is read again."
            );
        })
        .unwrap();
    h.finish();
}

#[gpui::test]
fn bulk_docker_add_waits_while_the_agents_docker_row_is_read_only(cx: &mut gpui::TestAppContext) {
    use agent_interface_roster::profiles::access::{GrantEntry, GrantStatus};
    let mut h = AccessHarness::open(cx, "bulk-docker-held", r#"{"items":[]}"#);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            let worker = pane
                .model
                .as_mut()
                .and_then(|model| {
                    model
                        .overview
                        .agents
                        .iter_mut()
                        .find(|a| a.name == "worker")
                })
                .expect("worker listed");
            worker.access.execution_access.grants.push(GrantEntry {
                id: "g-docker".into(),
                grant: Grant::Docker {
                    machine: None,
                    machine_name: None,
                },
                status: GrantStatus::RevocationPending,
                ..GrantEntry::default()
            });
            pane.open_bulk(window, cx);
            pane.select_agent("worker".into(), window, cx);
            let bulk = pane.bulk.as_mut().expect("bulk form open");
            bulk.edit = bulk::Edit::Add;
            bulk.kind = bulk::Kind::Docker;
            pane.apply_bulk(cx);
            let bulk = pane.bulk.as_ref().unwrap();
            assert_eq!(
                bulk.skipped,
                vec![("worker".to_owned(), "Waiting for its revocation to finish.")]
            );
            assert!(pane.sending.is_none(), "nothing is sent");
        })
        .unwrap();
    draw_window(&mut h.visual);
    h.finish();
}

#[gpui::test]
fn browser_older_sessions_paginates_without_duplicating_recent_entries(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browsers-sessions");

    h.core.route(
        "GET",
        "/api/browsers/youtube/sessions?before=39",
        FakeReply::raw(200, BROWSER_SESSIONS_FIXTURE),
    );

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            assert_eq!(pane.browsing.older_from(), Some(39));
            pane.read_older("youtube", 39, cx);
        })
        .unwrap();

    drive_until_request(
        &h.core,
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
    h.core
        .enqueue("POST", "/api/browsers", FakeReply::ok(&signing_in));
    h.core
        .route("GET", "/api/browsers/billing", FakeReply::ok(&signing_in));
    let mut list: Value = serde_json::from_str(BROWSERS_FIXTURE).expect("parse browsers");
    list["items"]
        .as_array_mut()
        .unwrap()
        .push(signing_in["browser"].clone());
    h.core.route("GET", "/api/browsers", FakeReply::ok(&list));

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_new(window, cx);
            pane.set_browser_name_field("Billing", cx);
            pane.set_browser_opens_field("https://billing.example/", cx);
            pane.create_browser(cx);
        })
        .unwrap();
    let create_req = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        "/api/browsers",
        TEST_TIMEOUT,
    );
    assert_eq!(
        create_req.json(),
        json!({
            "name": "Billing",
            "opens_at": "https://billing.example/"
        })
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_sending()
            && pane.browsing.detail_fresh
            && pane.browsing.chosen.as_deref() == Some("billing")
            && pane.browsing.new.as_ref().and_then(|n| n.id.as_deref()) == Some("billing")
    });

    h.core
        .enqueue("POST", "/api/browsers/billing/save", FakeReply::ok(&saved));
    h.core
        .route("GET", "/api/browsers/billing", FakeReply::ok(&saved));
    list["items"].as_array_mut().unwrap().pop();
    list["items"]
        .as_array_mut()
        .unwrap()
        .push(saved["browser"].clone());
    h.core.route("GET", "/api/browsers", FakeReply::ok(&list));

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.set_browser_name_field("Billing Portal", cx);
            let new = pane.browsing.new.as_mut().expect("sheet open");
            new.offered.push("reviewer".into());
            new.chosen.extend(["worker".into(), "reviewer".into()]);
            // The overview lists no agent, or another one, under this name. Its
            // chip could be chosen again before a replacement is listed.
            pane.forget_forms("reviewer");
            let new = pane.browsing.new.as_mut().expect("sheet open");
            assert!(!new.offered.contains(&"reviewer".into()));
            // A press that began on the chip can end after it has gone.
            new.toggle("reviewer");
            pane.save_new(window, cx);
        })
        .unwrap();

    let req = drive_until_request(
        &h.core,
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
        !pane.is_sending() && pane.browsing.new.is_none()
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

/// As for Done: the sheet stays open without the agent replaced, says who, and
/// Save goes again at once.
#[gpui::test]
fn save_refused_for_a_replaced_agent_keeps_the_sheet_and_names_it(cx: &mut gpui::TestAppContext) {
    const SAVE: &str = "/api/browsers/billing/save";
    let address = "https://billing.example/";
    let signing_in = browser_detail_for("billing", "Billing", "signing_in", address);
    let core = FakeCore::start_listing("save-replaced", &[GRANTS_REGISTRATION]);
    core.route("GET", "/api/browsers/billing", FakeReply::ok(&signing_in));
    let list = json!({ "items": [signing_in["browser"]] }).to_string();
    let mut h = AccessHarness::open_on(cx, core, &list, |agents| {
        agents["items"][0]["registration_id"] = json!("reg-worker");
    });
    h.core
        .enqueue("POST", "/api/browsers", FakeReply::ok(&signing_in));
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.show(Shown::Browsers, window, cx);
            pane.start_new(window, cx);
            pane.set_browser_name_field("Billing", cx);
            pane.set_browser_opens_field(address, cx);
            pane.create_browser(cx);
        })
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_sending()
            && pane.browsing.detail_fresh
            && pane.browsing.new.as_ref().and_then(|n| n.id.as_deref()) == Some("billing")
    });

    h.core.enqueue("POST", SAVE, registration_changed("worker"));
    let press = |h: &mut AccessHarness, chosen: &[&str]| {
        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                let new = pane.browsing.new.as_mut().expect("sheet open");
                new.chosen = chosen.iter().map(|&name| name.to_owned()).collect();
                pane.save_new(window, cx);
            })
            .unwrap();
        let sent = drive_until_request(&h.core, &mut h.visual, cursor, "POST", SAVE, TEST_TIMEOUT);
        h.settled();
        sent.json()
    };
    let sent = press(&mut h, &["worker"]);
    assert_eq!(sent["grants"], json!(["worker"]));
    assert_eq!(
        sent["expected_registration_ids"],
        json!({ "worker": "reg-worker" })
    );
    h.window
        .read_with(&h.visual, |pane, cx| {
            let new = pane.browsing.new.as_ref().expect("the sheet stays open");
            assert!(new.chosen.is_empty());
            let about = browsers::About::Browser("billing".into());
            assert_eq!(
                pane.orders.read(cx).said(&about),
                Some("worker was replaced. Choose again and save.")
            );
        })
        .unwrap();

    let saved = browser_detail_for("billing", "Billing", "nobody", address);
    h.core.enqueue("POST", SAVE, FakeReply::ok(&saved));
    let sent = press(&mut h, &[]);
    assert!(sent.get("expected_registration_ids").is_none());
    h.window
        .read_with(&h.visual, |pane, _| assert!(pane.browsing.new.is_none()))
        .unwrap();
    h.finish();
}

/// Retry sends an add again by the agent's name, which another has now.
#[gpui::test]
fn a_replaced_agent_leaves_no_add_to_retry(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "add-replaced");
    h.window
        .update(&mut h.visual, |pane, _, _| {
            for list in browsers::AddTo::ALL {
                *pane.browsing.pending_add(list) = Some(("youtube".into(), "worker".into()));
                let errors = pane.browsing.add_errors(list);
                errors.insert("youtube".into(), ("worker".into(), "Refused.".into()));
                errors.insert("other".into(), ("reviewer".into(), "Refused.".into()));
            }
            pane.forget_forms("worker");
            for list in browsers::AddTo::ALL {
                assert!(pane.browsing.pending_add(list).is_none());
                let left: Vec<_> = pane.browsing.add_errors(list).keys().cloned().collect();
                assert_eq!(left, ["other"]);
            }
        })
        .unwrap();
    h.finish();
}

#[gpui::test]
fn refused_browser_user_grant_stays_inline_on_open_browser(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-user-refused");

    h.core.enqueue(
        "POST",
        "/api/agents/reviewer/grant",
        FakeReply::refused(409, "invalid_request", "Agent lacks browser access"),
    );

    let grant = Grant::Browser {
        machine: Some("5f2c9e0d1b7a4e38".into()),
        machine_name: None,
        browser: "youtube".into(),
    };

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.browsing.pending_browser_user = Some(("youtube".into(), "reviewer".into()));
            pane.send(
                "access-browser-user-add-reviewer".into(),
                Change::Grant(pane.chosen("reviewer"), grant),
                cx,
            );
        })
        .unwrap();

    let req = drive_until_request(
        &h.core,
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
                "Agent Interface Core can't take this change: Agent lacks browser access."
            );
        })
        .unwrap();

    h.finish();
}

/// While the overview is not fresh every agent is held: the menu then shows
/// only items that can't be chosen.
#[gpui::test]
fn the_menu_of_who_may_give_browsers_opens_with_held_agents(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-givers-held");
    h.core
        .route("GET", "/api/agents", FakeReply::raw(500, "{}"));
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    h.settle();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            assert!(!pane.model.as_ref().unwrap().overview_fresh);
            pane.menu = Some(Menu::BrowserGiver);
            cx.notify();
        })
        .unwrap();
    draw_window(&mut h.visual);
    assert!(
        h.visual
            .debug_bounds("access-browser-may-give-worker")
            .is_some()
    );
    h.finish();
}

/// Why the last order to the browser `id` was refused, as its card says it.
fn refused<'a>(pane: &Pane, id: &str, cx: &'a gpui::App) -> Option<&'a str> {
    let about = browsers::About::Browser(id.to_owned());
    pane.orders.read(cx).said(&about)
}

#[gpui::test]
fn checking_a_browser_preserves_existing_devtools_when_reply_omits_them(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-check");

    let existing_devtools = h
        .window
        .read_with(&h.visual, |pane, _| {
            pane.browsing
                .detail
                .as_ref()
                .expect("youtube detail loaded")
                .devtools
                .clone()
        })
        .unwrap();
    assert!(existing_devtools.is_some());

    let mut checked = browser_detail_for("youtube", "YouTube", "nobody", "https://youtube.com/");
    checked["devtools"] = Value::Null;
    // Fail any follow-up GET so the updated detail comes only from browsed()
    // handling the POST /check reply (which omits devtools).
    h.core
        .route("GET", "/api/browsers/youtube", FakeReply::raw(500, ""));
    h.core.enqueue(
        "POST",
        "/api/browsers/youtube/check",
        FakeReply::ok(&checked),
    );

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.order(BrowserChange::Check("youtube".into()), None, cx);
        })
        .unwrap();

    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        "/api/browsers/youtube/check",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_sending()
            && pane
                .browsing
                .detail
                .as_ref()
                .is_some_and(|d| d.browser.state == served::State::Nobody)
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(
                pane.browsing
                    .detail
                    .as_ref()
                    .and_then(|d| d.devtools.clone()),
                existing_devtools
            );
        })
        .unwrap();

    h.finish();
}

/// A change's reply has no endpoint. The one read before it is that hold's
/// alone, so the reply of the next hold does not take it over.
#[gpui::test]
fn a_changes_reply_keeps_no_endpoint_of_an_earlier_hold(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-next-hold");
    let endpoint = |h: &AccessHarness| {
        h.window
            .read_with(&h.visual, |pane, _| {
                let detail = pane.browsing.detail.as_ref().expect("its detail");
                detail.devtools.clone()
            })
            .unwrap()
    };
    let read = endpoint(&h);
    assert!(read.is_some());
    let mut reply: Value = serde_json::from_str(BROWSER_DETAIL_FIXTURE).unwrap();
    reply["devtools"] = Value::Null;
    let replied = |h: &mut AccessHarness, reply: &Value| {
        let detail = serde_json::from_value(reply.clone()).unwrap();
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                let change = BrowserChange::Check("youtube".into());
                pane.browsed(&change, crate::roster::next_read_seq(), None, detail, cx);
            })
            .unwrap();
    };
    replied(&mut h, &reply);
    assert_eq!(endpoint(&h), read, "in the same hold");
    for holder in ["/browser/holder/since", "/holder/since"] {
        *reply.pointer_mut(holder).unwrap() = json!("2026-11-27T10:20:00Z");
    }
    replied(&mut h, &reply);
    assert_eq!(endpoint(&h), None, "in the next hold");
    h.finish();
}

#[gpui::test]
fn refused_browser_delete_keeps_inline_confirmation_error(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-del-refused");

    h.core.enqueue(
        "DELETE",
        "/api/browsers/youtube",
        FakeReply::refused(409, "machine_unreachable", "Machine offline."),
    );

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.browsing.deleting.insert("youtube".into(), None);
            pane.order(BrowserChange::Delete("youtube".into()), None, cx);
        })
        .unwrap();

    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "DELETE",
        "/api/browsers/youtube",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_sending()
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
fn a_folded_cards_delete_refusal_stands_on_it(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-del-closed");

    h.core.enqueue(
        "DELETE",
        "/api/browsers/youtube",
        FakeReply::refused(409, "machine_unreachable", "Machine offline."),
    );

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.browsing.deleting.insert("youtube".into(), None);
            pane.order(BrowserChange::Delete("youtube".into()), None, cx);
            pane.toggle_browser("youtube", cx);
            assert!(!pane.browsing.confirming());
        })
        .unwrap();
    // Drawn before what was sent is run: Core can take a minute. The card is
    // left folded, for the refusal.
    #[cfg(debug_assertions)]
    for card in ["folded", "open"] {
        h.visual.update(|window, _| window.refresh());
        assert!(
            h.visual
                .debug_bounds("access-browser-under-way-youtube")
                .is_some(),
            "the {card} card says that it is being removed"
        );
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.toggle_browser("youtube", cx);
            })
            .unwrap();
    }
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "DELETE",
        "/api/browsers/youtube",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_sending()
    });
    draw_window(&mut h.visual);

    h.window
        .update(&mut h.visual, |pane, window, cx| {
            let said = refused(pane, "youtube", cx).expect("said on its card");
            assert!(said.contains("can't be reached"), "{said}");
            assert!(pane.notice.is_none());
            assert!(pane.key(&Keystroke::parse("escape").unwrap(), window, cx));
            assert!(pane.shown == Shown::Agents);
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
    h.core
        .enqueue("DELETE", "/api/browsers/youtube", FakeReply::raw(200, ""));
    h.core
        .route("GET", "/api/browsers", FakeReply::ok(&remaining));

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.browsing.deleting.insert("youtube".into(), None);
            pane.order(BrowserChange::Delete("youtube".into()), None, cx);
        })
        .unwrap();

    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "DELETE",
        "/api/browsers/youtube",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_sending()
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

#[cfg(debug_assertions)]
#[gpui::test]
fn a_double_click_on_remove_browser_only_asks(cx: &mut gpui::TestAppContext) {
    use crate::desktop::scenarios::press;
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-delete-twice");
    // As wide as at the default window size, and tall enough for the card.
    h.visual.simulate_resize(gpui::size(px(750.0), px(3000.0)));
    draw_window(&mut h.visual);
    let cursor = h.core.request_cursor();

    let at = h.visual.debug_bounds("access-browser-remove").unwrap();
    let at = at.center();
    press(&mut h.visual, at, 1);
    let answer = h.visual.debug_bounds("access-browser-delete-it").unwrap();
    assert!(answer.contains(&at), "the answer stands under the press");
    press(&mut h.visual, at, 2);

    let sent = h.core.requests().split_off(cursor);
    assert!(
        sent.iter().all(|request| request.method != "DELETE"),
        "the browser was removed: {sent:?}"
    );
    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(!pane.is_sending());
            assert!(pane.browsing.deleting.contains_key("youtube"));
        })
        .unwrap();
    h.finish();
}

/// The question open under the grant above closes with the first press, so
/// the row pressed moves up and its own question comes to stand there.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_double_click_on_a_grants_mark_only_asks(cx: &mut gpui::TestAppContext) {
    use crate::desktop::scenarios::press;
    let mut h = AccessHarness::open_with(cx, "revoke-twice", r#"{"items":[]}"#, |agents| {
        let grants = agents["items"][0]["execution_access"]["grants"]
            .as_array_mut()
            .unwrap();
        let mut lower = grants[0].clone();
        lower["id"] = json!("019c0000000070008000000000000009");
        lower["grant"]["path"] = json!("/home/user/notes");
        grants.insert(1, lower);
    });
    h.open_fold(agents::Fold::Folders);
    let upper = h
        .visual
        .debug_bounds("access-folder-5f2c9e0d1b7a4e38-/home/user/data-remove")
        .unwrap();
    h.visual
        .simulate_click(upper.center(), gpui::Modifiers::none());
    draw_window(&mut h.visual);
    let cursor = h.core.request_cursor();

    let at = h
        .visual
        .debug_bounds("access-folder-5f2c9e0d1b7a4e38-/home/user/notes-remove")
        .unwrap()
        .center();
    press(&mut h.visual, at, 1);
    let answer = h.visual.debug_bounds("access-revoke-confirm").unwrap();
    assert!(answer.contains(&at), "the answer stands under the press");
    press(&mut h.visual, at, 2);

    let sent = h.core.requests().split_off(cursor);
    assert!(
        sent.iter().all(|request| request.method != "DELETE"),
        "the grant was revoked: {sent:?}"
    );
    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(pane.sending, None);
            assert_eq!(
                pane.revoking.as_deref(),
                Some("019c0000000070008000000000000009")
            );
        })
        .unwrap();
    h.finish();
}

#[gpui::test]
fn taking_a_browser_back_says_when_its_machine_has_not_confirmed(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-take-back-pending");
    h.core.enqueue(
        "DELETE",
        "/api/browsers/youtube/hold",
        FakeReply::ok(json!({"revocation": "pending"})),
    );

    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.order(
                BrowserChange::TakeBack("youtube".into(), "2026-11-27T10:12:00Z".into()),
                None,
                cx,
            );
        })
        .unwrap();
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "DELETE",
        "/api/browsers/youtube/hold",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_sending()
    });
    draw_window(&mut h.visual);

    h.window
        .read_with(&h.visual, |pane, cx| {
            let said = refused(pane, "youtube", cx).expect("said on its card");
            assert!(said.contains("hasn't confirmed"), "{said}");
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn a_browsers_limits_name_their_revision_and_a_change_elsewhere_is_shown(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "browser-limits-stale");
    // Another client changed the limits: the PUT is refused with what they
    // are now, and a read gives the same.
    h.core.enqueue(
        "PUT",
        "/api/browsers/youtube/policies",
        FakeReply::raw(409, STALE_POLICIES_FIXTURE),
    );
    let mut now: Value = serde_json::from_str(BROWSER_DETAIL_FIXTURE).unwrap();
    now["policies_revision"] = json!(4);
    h.core
        .route("GET", "/api/browsers/youtube", FakeReply::ok(&now));
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            let detail = pane.browsing.detail.as_ref().unwrap();
            let revision = detail.policies_revision;
            assert_eq!(revision, Some(3));
            let mut policies = detail.policies.clone();
            policies.keep_on_sites = !policies.keep_on_sites;
            pane.browsing.detail_fresh = false;
            pane.set_policies("youtube".into(), policies.clone(), revision, cx);
            assert!(!pane.is_sending(), "a stale read sent its limits");
            pane.browsing.detail_fresh = true;
            pane.set_policies("youtube".into(), policies, revision, cx);
            assert!(pane.is_sending());
        })
        .unwrap();
    let put = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/browsers/youtube/policies",
        TEST_TIMEOUT,
    );
    assert_eq!(put.json()["expected_revision"], json!(3));
    assert_eq!(put.json()["keep_on_sites"], json!(false));
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, cx| {
        !pane.is_sending() && refused(pane, "youtube", cx).is_some()
    });
    draw_window(&mut h.visual);
    h.window
        .read_with(&h.visual, |pane, cx| {
            let said = refused(pane, "youtube", cx).unwrap();
            assert!(said.contains("changed elsewhere"), "{said}");
            let detail = pane.browsing.detail.as_ref().unwrap();
            assert!(detail.policies.keep_on_sites);
            assert_eq!(detail.policies_revision, Some(4));
        })
        .unwrap();
    h.finish();
}

#[test]
fn stale_limits_show_what_core_holds_unless_a_newer_read_is_shown() {
    use agent_interface_roster::profiles::browsers::CurrentPolicies;
    let detail: Detail = serde_json::from_str(BROWSER_DETAIL_FIXTURE).unwrap();
    let mut browsing = browsers::Browsing {
        detail: Some(detail),
        detail_fresh: true,
        ..Default::default()
    };
    let now = |revision, stop| CurrentPolicies {
        revision,
        policies: Policies {
            stop_before_last_button: stop,
            ..browsing_policies()
        },
    };
    let shown = |b: &browsers::Browsing| {
        let d = b.detail.as_ref().unwrap();
        (d.policies.stop_before_last_button, d.policies_revision)
    };
    // Another browser's refusal changes nothing here.
    assert!(!browsing.policies_now("instagram", Some(&now(4, false))));
    assert_eq!(shown(&browsing), (true, Some(3)));
    assert!(browsing.policies_now("youtube", Some(&now(4, false))));
    assert_eq!(shown(&browsing), (false, Some(4)));
    // An older refusal settling after a newer read keeps the newer one.
    browsing.detail.as_mut().unwrap().policies_revision = Some(5);
    assert!(browsing.policies_now("youtube", Some(&now(4, true))));
    assert_eq!(shown(&browsing), (false, Some(5)));
    // Without them, its limits wait for a fresh read.
    assert!(!browsing.policies_now("youtube", None));
    assert!(!browsing.detail_fresh);
}

fn browsing_policies() -> Policies {
    let detail: Detail = serde_json::from_str(BROWSER_DETAIL_FIXTURE).unwrap();
    detail.policies
}

#[gpui::test]
fn a_grant_whose_outcome_is_unknown_is_said_even_with_its_form_gone(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "grant-unknown", r#"{"items":[]}"#);
    h.core.enqueue(
        "POST",
        "/api/agents/worker/grant",
        FakeReply::refused(503, "outcome_unknown", "Lost track of it"),
    );
    // The read after it fails too, so worker stays read-only and its form
    // is not drawn.
    h.core.route("GET", "/api/agents", FakeReply::raw(500, ""));
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_add(Adding::Repository(RepositoryAccess::Write), window, cx);
            pane.add_field
                .update(cx, |field, cx| field.set_value("example/repo", cx));
            assert!(pane.submit_add(cx));
        })
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && pane.add_pending.is_none()
    });
    draw_window(&mut h.visual);
    h.window
        .read_with(&h.visual, |pane, _| {
            let notice = pane.notice.as_ref().expect("the outcome is said somewhere");
            assert!(notice.text.contains("Lost track of it"), "{}", notice.text);
        })
        .unwrap();
    h.finish();
}

/// Core took the change, and only its answer can't be read.
#[gpui::test]
fn a_change_whose_answer_cannot_be_read_is_not_said_to_be_unsent(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "change-unread", r#"{"items":[]}"#);
    h.core.enqueue(
        "PUT",
        "/api/agents/worker/capabilities/docker",
        FakeReply::raw(200, "not json"),
    );
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-capability-docker".into(),
                Change::Capability(pane.chosen("worker"), Capability::Docker, true),
                cx,
            );
        })
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none() && pane.notice.is_some()
    });
    h.window
        .read_with(&h.visual, |pane, _| {
            let said = &pane.notice.as_ref().unwrap().text;
            assert!(said.contains("may not have been made"), "{said}");
        })
        .unwrap();
    h.finish();
}

/// A status line no HTTP client can read: the change was sent, and its
/// answer is lost.
fn unanswered() -> FakeReply {
    FakeReply::raw(0, "")
}

fn writable(pane: &Pane, agent: &str) -> bool {
    let model = pane.model.as_ref().unwrap();
    model.agent(agent).unwrap().access.writable()
}

#[gpui::test]
fn a_change_core_never_answered_leaves_its_agents_read_only(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "change-unanswered", r#"{"items":[]}"#);
    h.core.enqueue(
        "PUT",
        "/api/agents/worker/capabilities/docker",
        unanswered(),
    );
    h.core.enqueue("POST", "/api/access/bulk", unanswered());
    // No later read says what Core holds.
    h.core.route("GET", "/api/agents", FakeReply::raw(500, ""));
    h.core
        .route("GET", "/api/agents/worker/access", FakeReply::raw(500, ""));
    h.core.route(
        "GET",
        "/api/agents/reviewer/access",
        FakeReply::raw(500, ""),
    );
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            assert!(writable(pane, "worker") && writable(pane, "reviewer"));
            pane.send(
                "access-capability-docker".into(),
                Change::Capability(pane.chosen("worker"), Capability::Docker, true),
                cx,
            );
            // Nothing else is sent meanwhile, and every control shows it.
            assert!(pane.busy(div()).style().opacity.is_some());
        })
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
    });
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            assert!(pane.busy(div()).style().opacity.is_none());
            assert!(!writable(pane, "worker") && writable(pane, "reviewer"));
            pane.open_bulk(window, cx);
            pane.select_agent("reviewer".into(), window, cx);
            let bulk = pane.bulk.as_mut().expect("bulk form open");
            bulk.edit = bulk::Edit::Capability;
            bulk.capability = Capability::NamedBrowsers;
            bulk.enable = true;
            pane.apply_bulk(cx);
            assert!(pane.sending.is_some());
        })
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
    });
    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(pane.bulk.as_ref().unwrap().error.is_some());
            assert!(!writable(pane, "reviewer"));
        })
        .unwrap();
    // Wait for any in-flight 500 reads to settle, then verify a later good read restores writability.
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_reading() && pane.records_reading.is_empty()
    });
    h.core
        .route("GET", "/api/agents", FakeReply::ok(&h.agents_json));
    h.core.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&h.worker_access),
    );
    h.core.route(
        "GET",
        "/api/agents/reviewer/access",
        FakeReply::ok(&h.reviewer_access),
    );
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_reading()
            && pane.records_reading.is_empty()
            && writable(pane, "worker")
            && writable(pane, "reviewer")
    });
    h.finish();
}

#[gpui::test]
fn a_record_overtaken_by_a_list_read_is_read_again(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "record-overtaken", r#"{"items":[]}"#);
    // With its sentences never read, and with those of an earlier read kept.
    for unread in [true, false] {
        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                // As a list read leaves it: the record is there, its sentences not.
                let mut listed = pane.model.as_ref().unwrap().overview.clone();
                for agent in &mut listed.agents {
                    agent.access.consequences.clear();
                }
                if unread {
                    pane.model.as_mut().unwrap().overview = listed.clone();
                }
                pane.read_record("worker".into(), cx);
                // A list read that began after the record's lands before it.
                let later = pane.next_fetch_seq();
                let model = pane.model.as_mut().unwrap();
                let _ = model.read_overview_seq(listed, later);
            })
            .unwrap();
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            let agent = pane.model.as_ref().and_then(|model| model.agent("worker"));
            pane.records_reading.is_empty()
                && agent.is_some_and(|agent| !agent.access.consequences.is_empty())
        });
        let reads = h.core.requests()[cursor..]
            .iter()
            .filter(|request| request.path == "/api/agents/worker/access")
            .count();
        assert_eq!(reads, 2);
    }
    h.finish();
}

/// The list is not polled while an agent's record is still being read, and a
/// record whose read failed is read again after the next list.
#[gpui::test]
fn a_slow_record_holds_the_poll_and_a_failed_one_is_read_again(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "record-slow", r#"{"items":[]}"#);
    let idle = |pane: &Pane| !pane.is_reading() && pane.records_reading.is_empty();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| idle(pane));
    for held in [true, false] {
        h.window
            .update(&mut h.visual, |pane, _, _| {
                if held {
                    pane.records_reading.insert("worker".into());
                } else {
                    pane.records_reading.clear();
                }
            })
            .unwrap();
        let before = h.window.read_with(&h.visual, |p, _| p.fetch_seq).unwrap();
        h.visual.executor().advance_clock(super::EVERY);
        h.visual.run_until_parked();
        let after = h.window.read_with(&h.visual, |p, _| p.fetch_seq).unwrap();
        assert_eq!(after == before, held);
    }
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| idle(pane));

    let path = "/api/agents/worker/access";
    h.core.enqueue("GET", path, FakeReply::raw(500, ""));
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.read_record("worker".into(), cx)
        })
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        idle(pane) && pane.record_retry.is_some()
    });
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    drive_until_request(&h.core, &mut h.visual, cursor, "GET", path, TEST_TIMEOUT);
    h.finish();
}

/// What the closed row Docker and SSH says of `name`.
fn docker_row(model: &model::Model, name: &str) -> String {
    let agent = model.agent(name).expect("a listed agent");
    let said = agents::fold_summary(agents::Fold::Docker, agent, model, false).unwrap();
    // A narrow pane cuts a note away first.
    assert_eq!(said.note, None);
    said.value
}

/// The list names no SSH sign-in, so none is claimed from it alone: not while
/// the agent's own record is being read, nor once that read failed.
#[gpui::test]
fn no_ssh_sign_in_is_claimed_until_the_agents_own_record_was_read(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "ssh-unread", r#"{"items":[]}"#);
    h.settle();
    let path = "/api/agents/reviewer/access";
    let said = |h: &AccessHarness| {
        h.window
            .read_with(&h.visual, |pane, _| {
                docker_row(pane.model.as_ref().unwrap(), "reviewer")
            })
            .unwrap()
    };
    let unread = "SSH not read yet";

    h.core.route("GET", path, FakeReply::raw(500, ""));
    let (answer, gate) = futures::channel::oneshot::channel();
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.record_gates.push_back(gate);
            pane.select_agent("reviewer".into(), window, cx)
        })
        .unwrap();
    drive_until_request(&h.core, &mut h.visual, cursor, "GET", path, TEST_TIMEOUT);
    let reading = |pane: &Pane, _: &gpui::App| pane.records_reading.contains("reviewer");
    assert!(h.window.read_with(&h.visual, reading).unwrap());
    assert_eq!(said(&h), unread, "while it is read");
    answer.send(()).unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_reading() && pane.records_reading.is_empty() && pane.record_retry.is_some()
    });
    assert_eq!(said(&h), unread, "after the read failed");

    h.core.route("GET", path, FakeReply::ok(&h.reviewer_access));
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.model
            .as_ref()
            .and_then(|model| model.agent("reviewer"))
            .is_some_and(|agent| !agent.access.consequences.is_empty())
    });
    assert_eq!(said(&h), "None", "once it was read");
    h.finish();
}

#[test]
fn what_docker_and_ssh_says_follows_the_record_it_was_read_from() {
    use agent_interface_roster::profiles::access::{Agent, Overview};

    let detail: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/access/fixtures/agent-access-ssh.json"
    ))
    .unwrap();
    // The record with these grants, at this revision.
    let record = |grants: Value, revision: u64| -> AgentAccess {
        let mut record = detail.clone();
        record["execution_access"]["grants"] = grants;
        record["revision"] = json!(revision);
        serde_json::from_value(record).unwrap()
    };
    let list = |registration: &str, grants: Value, revision: u64| {
        let mut access = record(grants, revision);
        access.consequences.clear();
        access.ssh_last_refusal = None;
        Overview {
            agents: vec![Agent {
                name: "deployer".into(),
                registration_id: Some(registration.into()),
                access,
                ..Agent::default()
            }],
        }
    };
    let docker = json!([{
        "id": "g-docker",
        "grant": { "kind": "docker" },
        "status": "active_in_launch",
        "agent_machine": null,
        "agent_machine_name": null,
        "granted_at": "2026-12-19T10:00:00Z",
        "granted_by": null,
        "status_detail": null
    }]);
    let ssh = detail["execution_access"]["grants"].clone();
    let none = || json!([]);
    let said = |model: &model::Model| docker_row(model, "deployer");

    let mut model = model::Model::default();
    model.read_overview(list("first", none(), 1));
    assert_eq!(said(&model), "SSH not read yet");
    // What the list does name is said, and what it leaves out beside it.
    model.read_overview(list("first", docker.clone(), 2));
    assert_eq!(said(&model), "Docker, SSH not read yet");
    // A reply that can't be read, whole or in its grants, tells nothing of them.
    assert!(model.apply_for("deployer", None));
    assert_eq!(said(&model), "Docker, SSH not read yet");
    assert!(model.apply_access(record(json!("unreadable"), 2)));
    assert_eq!(said(&model), "SSH not read yet");

    assert!(model.apply_access(record(docker.clone(), 2)));
    assert_eq!(said(&model), "Docker");
    assert!(model.apply_access(record(none(), 3)));
    assert_eq!(said(&model), "None");
    // A later list leaves it as read, but one with a change since may have a
    // sign-in to tell of.
    model.read_overview(list("first", none(), 3));
    assert_eq!(said(&model), "None");
    model.read_overview(list("first", none(), 4));
    assert_eq!(said(&model), "SSH not read yet");
    // Nor does it outlast a change whose outcome isn't known.
    assert!(model.apply_access(record(none(), 4)));
    assert_eq!(said(&model), "None");
    assert!(model.apply_for("deployer", None));
    assert_eq!(said(&model), "SSH not read yet");
    // Those that were read stay until the record is read again.
    assert!(model.apply_access(record(ssh, 5)));
    assert_eq!(said(&model), "5 SSH sign-ins");
    model.read_overview(list("first", none(), 6));
    assert_eq!(said(&model), "5 SSH sign-ins");
    // Another agent under the same name is not the one that was read, whether
    // the list tells of it or, before the list, a record.
    model.read_overview(list("second", none(), 1));
    assert_eq!(said(&model), "SSH not read yet");
    assert!(model.apply_access(record(none(), 1)));
    assert_eq!(said(&model), "None");
    model.mark_registration_mismatched("deployer", "second".into(), 0);
    assert_eq!(said(&model), "SSH not read yet");
    model.read_overview(list("second", none(), 1));
    assert_eq!(said(&model), "SSH not read yet");
}

#[test]
fn a_docker_grant_says_what_core_says_of_it_before_its_risk() {
    let entry = |detail: Value| -> agent_interface_roster::profiles::access::GrantEntry {
        serde_json::from_value(json!({
            "id": "g-1",
            "grant": { "kind": "docker" },
            "status": "revocation_pending",
            "agent_machine": null,
            "agent_machine_name": null,
            "granted_at": "2026-12-19T10:00:00Z",
            "granted_by": null,
            "status_detail": detail
        }))
        .unwrap()
    };
    let risk = agents::docker_note(None);
    assert_eq!(agents::docker_note(Some(&entry(Value::Null))), risk);
    assert_eq!(
        agents::docker_note(Some(&entry(json!("Stops when worker does.")))),
        format!("Stops when worker does. {risk}")
    );
}

use agent_interface_roster::profiles::github_setup::{SignInState, Source};

const GITHUB_IDENTITY_FIXTURE: &str = include_str!(
    "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-none.json"
);

/// One of Core's GitHub setup fixtures.
macro_rules! github_fixture {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../roster/src/profiles/github_setup/fixtures/",
            $name
        ))
    };
}

#[gpui::test]
fn access_and_github_stay_without_an_error_while_the_home_moves(cx: &mut gpui::TestAppContext) {
    let setup = FakeReply::raw(404, "");
    let mut h = AccessHarness::open_github(cx, "access-home-moves", setup);
    h.settle();
    h.core.set_away(true);
    let since = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.read(cx);
            pane.read_record("worker".into(), cx);
        })
        .unwrap();
    h.github(|github, cx| github.read(cx));
    for path in ["/api/agents", "/api/github/identity"] {
        drive_until_request(&h.core, &mut h.visual, since, "GET", path, TEST_TIMEOUT);
    }
    h.settle();
    h.wait_github(|github| !github.reading);
    h.window
        .read_with(&h.visual, |pane, cx| {
            assert_eq!(pane.error, None);
            assert!(!pane.model.as_ref().unwrap().overview_fresh);
            let worker = pane.model.as_ref().unwrap().agent("worker").unwrap();
            assert!(!worker.access.consequences.is_empty());
            let read = pane.github.read(cx).read.as_ref().unwrap();
            assert!(read.identity.is_some() && read.unread.is_none());
            assert!(read.blocked.is_none());
        })
        .unwrap();
}

impl AccessHarness {
    /// Open Access on its GitHub tab, with `setup` as the App's setup reply.
    fn open_github(cx: &mut gpui::TestAppContext, label: &str, setup: FakeReply) -> Self {
        let mut h = Self::open(cx, label, r#"{"items":[]}"#);
        let mut identity: Value = serde_json::from_str(GITHUB_IDENTITY_FIXTURE).unwrap();
        identity["sign_in_available"] = json!(true);
        h.core
            .route("GET", "/api/github/identity", FakeReply::ok(identity));
        h.core.route("GET", "/api/github/bot-setup", setup);
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                pane.show(Shown::GitHub, window, cx)
            })
            .unwrap();
        h.wait_github(|github| github.read.is_some());
        h
    }

    /// Wait until the GitHub view settles into `ready`, then draw it.
    fn wait_github(&mut self, mut ready: impl FnMut(&github::GitHub) -> bool) {
        wait_until(&mut self.visual, self.window, TEST_TIMEOUT, |pane, cx| {
            let github = pane.github.read(cx);
            !github.sending && ready(github)
        });
        draw_window(&mut self.visual);
    }

    /// As `github`, with the window its forms' fields are made in.
    fn github_in<R>(
        &mut self,
        f: impl FnOnce(&mut github::GitHub, &mut gpui::Window, &mut Context<github::GitHub>) -> R,
    ) -> R {
        self.window
            .update(&mut self.visual, |pane, window, cx| {
                pane.github.update(cx, |github, cx| f(github, window, cx))
            })
            .unwrap()
    }

    fn github<R>(
        &mut self,
        f: impl FnOnce(&mut github::GitHub, &mut Context<github::GitHub>) -> R,
    ) -> R {
        self.window
            .update(&mut self.visual, |pane, _, cx| pane.github.update(cx, f))
            .unwrap()
    }
}

#[test]
fn github_shows_a_shared_verification_failure_once_and_keeps_distinct_guidance() {
    let mut read = github::Read {
        identity: Some(serde_json::from_str(include_str!(
            "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-unknown.json"
        )).unwrap()),
        setup: Some(serde_json::from_str(github_fixture!("github-bot-setup-failed.json")).unwrap()),
        ..Default::default()
    };
    let mut problem = read.identity.as_ref().unwrap().problem.clone().unwrap();
    let detail = problem.message.clone();
    assert!(github::app_messages(&read).1.is_some());
    read.setup.as_mut().unwrap().problem = Some(problem.clone());
    assert_eq!(github::app_messages(&read), (Some(detail.clone()), None));
    problem.message.clear();
    read.identity.as_mut().unwrap().problem = Some(problem.clone());
    // A replacement's failure belongs to its own attempt.
    assert_eq!(github::app_messages(&read).1, Some(detail.clone()));
    read.setup.as_mut().unwrap().source = Source::Configured;
    assert_eq!(github::app_messages(&read), (Some(detail), None));
    read.setup.as_mut().unwrap().problem = Some(problem);
    assert_eq!(
        github::app_messages(&read),
        (
            Some("Verification could not finish. Try again.".into()),
            None
        )
    );
}

#[test]
fn github_says_what_is_wrong_with_the_app() {
    use agent_interface_roster::profiles::github_identity::Identity;
    let fixtures = [
        (
            include_str!(
                "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-connected.json"
            ),
            None,
        ),
        (
            include_str!(
                "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-suspended.json"
            ),
            Some("GitHub suspended this App."),
        ),
    ];
    for (text, problem) in fixtures {
        let identity: Identity = serde_json::from_str(text).unwrap();
        assert_eq!(
            identity
                .problem
                .as_ref()
                .and_then(github::problem_words)
                .as_deref(),
            problem
        );
    }
    // A code the app doesn't know shows Core's own message.
    let unknown = agent_interface_roster::profiles::github_setup::Problem {
        code: "rate_limited".into(),
        message: "GitHub is rate limiting. Try later.".into(),
    };
    assert_eq!(
        github::problem_words(&unknown).as_deref(),
        Some("GitHub is rate limiting. Try later.")
    );
}

/// The list says whom each agent acts as, so one opened later must not be of
/// before the change.
#[gpui::test]
fn choosing_who_agents_act_as_outdates_the_list_without_its_pane(cx: &mut gpui::TestAppContext) {
    use agent_interface_roster::profiles::github_identity::Choice;
    let mut h = AccessHarness::open_github(cx, "github-outlives", FakeReply::raw(404, ""));
    let personal = include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-personal.json"
    );
    for method in ["GET", "PUT"] {
        let reply = FakeReply::raw(200, personal);
        h.core.route(method, "/api/github/identity", reply);
    }
    h.github(|github, cx| github.read(cx));
    h.wait_github(|github| github.read.as_ref().is_some_and(github::default_choosable));
    let live = h
        .window
        .read_with(&h.visual, |pane, _| pane.agents.clone())
        .unwrap();
    let before = live.listing_cutoff();
    h.github(|github, cx| github.choose(Choice::Personal, cx));
    h.visible.set(false);
    close_window(&mut h.visual, h.window);
    h.visual.run_until_parked();
    assert!(live.listing_cutoff() > before);
}

/// A sign-in to GitHub ends in a read, not in the answer to a change.
#[gpui::test]
fn another_identity_read_outdates_the_list(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_github(cx, "github-read-anew", FakeReply::raw(404, ""));
    let cutoff = |h: &AccessHarness| {
        h.window
            .read_with(&h.visual, |pane, _| pane.agents.listing_cutoff())
            .unwrap()
    };
    let before = cutoff(&h);
    let personal = include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-personal.json"
    );
    let reply = FakeReply::raw(200, personal);
    h.core.route("GET", "/api/github/identity", reply);
    h.github(|github, cx| github.read(cx));
    h.wait_github(|github| github.read.as_ref().is_some_and(github::default_choosable));
    assert!(cutoff(&h) > before);
    h.finish();
}

/// It can end while another tab is shown, which keeps no earlier read.
#[gpui::test]
fn a_sign_in_finished_between_visits_outdates_the_list(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_github(cx, "github-between", FakeReply::raw(404, ""));
    let pending = github_fixture!("github-signin-pending.json");
    let path = "/api/github/sign-in/019a8880000070008000000000000001";
    h.core
        .enqueue("POST", "/api/github/sign-in", FakeReply::raw(200, pending));
    h.core.route("GET", path, FakeReply::raw(200, pending));
    h.github(|github, cx| github.sign_in(false, cx));
    h.wait_github(|github| github.sign_in.is_some() && !github.reading());
    let show = |h: &mut AccessHarness, shown| {
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                pane.show(shown, window, cx);
            })
            .unwrap();
    };
    show(&mut h, Shown::Agents);
    let connected = github_fixture!("github-signin-connected.json");
    h.core.route("GET", path, FakeReply::raw(200, connected));
    // The sign-in stored a token.
    let stored = include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity.json"
    );
    h.core
        .route("GET", "/api/github/identity", FakeReply::raw(200, stored));
    let cutoff = |h: &AccessHarness| {
        h.window
            .read_with(&h.visual, |pane, _| pane.agents.listing_cutoff())
            .unwrap()
    };
    let before = cutoff(&h);
    show(&mut h, Shown::GitHub);
    h.wait_github(|github| {
        let sign_in = github.sign_in.as_ref();
        sign_in.is_some_and(|sign_in| sign_in.state == SignInState::Connected)
    });
    assert!(cutoff(&h) > before);
    h.finish();
}

#[gpui::test]
fn choosing_who_agents_act_as_sets_the_profiles_default(cx: &mut gpui::TestAppContext) {
    use agent_interface_roster::profiles::github_identity::Choice;
    let mut h = AccessHarness::open_github(cx, "github-default", FakeReply::raw(404, ""));
    let personal = include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-personal.json"
    );
    h.core
        .route("GET", "/api/github/identity", FakeReply::raw(200, personal));
    h.core
        .enqueue("PUT", "/api/github/identity", FakeReply::raw(200, personal));
    // The choice is offered once a read says this caller may make it.
    h.github(|github, cx| github.read(cx));
    h.wait_github(|github| github.read.as_ref().is_some_and(github::default_choosable));
    let cursor = h.core.request_cursor();
    h.github(|github, cx| github.choose(Choice::Personal, cx));
    let req = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "PUT",
        "/api/github/identity",
        TEST_TIMEOUT,
    );
    assert_eq!(req.json(), json!({"default": "personal"}));
    h.wait_github(|github| {
        github
            .read
            .as_ref()
            .and_then(|read| read.identity.as_ref())
            .is_some_and(|identity| identity.default_choice == Choice::Personal)
    });
    h.github(|github, _| assert!(github.note.is_none()));
    // Core made the change but its reply can't be read: nothing is said to
    // have failed, and the read that follows shows what Core holds.
    let bot = include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-connected.json"
    )
    .replace(r#""default_choice": "auto""#, r#""default_choice": "bot""#);
    h.core
        .route("GET", "/api/github/identity", FakeReply::raw(200, bot));
    h.core.enqueue(
        "PUT",
        "/api/github/identity",
        FakeReply::raw(200, "not json"),
    );
    h.github(|github, cx| github.choose(Choice::Bot, cx));
    h.wait_github(|github| {
        github
            .read
            .as_ref()
            .and_then(|read| read.identity.as_ref())
            .is_some_and(|identity| identity.default_choice == Choice::Bot)
    });
    h.github(|github, _| assert!(github.note.is_none()));
    h.finish();
}

/// A setup that ends while another row is chosen opens the App's row, so
/// how it ended is read.
#[cfg(debug_assertions)]
#[gpui::test]
fn github_opens_the_app_row_when_a_setup_ends(cx: &mut gpui::TestAppContext) {
    use agent_interface_roster::profiles::github_setup::SetupState::Failed;
    let under_way = github_fixture!("github-bot-setup-awaiting-installation.json");
    let mut h = AccessHarness::open_github(cx, "github-ends", FakeReply::raw(200, under_way));
    // The account is chosen while the setup goes on in the browser.
    let account = h.visual.debug_bounds("access-github-row-account").unwrap();
    h.visual
        .simulate_click(account.center(), gpui::Modifiers::none());
    draw_window(&mut h.visual);
    assert!(h.visual.debug_bounds("access-github-token-paste").is_some());
    let failed = github_fixture!("github-bot-setup-failed.json");
    h.core
        .route("GET", "/api/github/bot-setup", FakeReply::raw(200, failed));
    h.github(|github, cx| github.read(cx));
    h.wait_github(|github| {
        github
            .read
            .as_ref()
            .and_then(|read| read.setup.as_ref())
            .is_some_and(|setup| setup.state == Failed)
    });
    assert!(h.visual.debug_bounds("access-github-ended").is_some());
    h.finish();
}

#[cfg(debug_assertions)]
#[gpui::test]
fn github_keeps_settings_at_the_right_edge_when_repositories_wrap(cx: &mut gpui::TestAppContext) {
    let mut setup: Value =
        serde_json::from_str(github_fixture!("github-bot-setup-connected.json")).unwrap();
    setup["installations"][0]["repositories"] = json!([
        "example-org/project",
        "example-org/desktop",
        "example-org/service",
        "example-org/docs"
    ]);
    let mut h = AccessHarness::open_github(cx, "github-settings", FakeReply::ok(&setup));
    h.visual.simulate_resize(gpui::size(px(640.0), px(800.0)));
    draw_window(&mut h.visual);
    // The installations are listed under the App's row, once it is open.
    let app = h.visual.debug_bounds("access-github-row-app").unwrap();
    h.visual
        .simulate_click(app.center(), gpui::Modifiers::none());
    draw_window(&mut h.visual);
    let row = h.visual.debug_bounds("github-installation-0").unwrap();
    let gear = h.visual.debug_bounds("github-settings-0").unwrap();
    assert!(row.size.height > px(tokens().size.group_row));
    assert!((row.center().y - gear.center().y).abs() <= px(1.0));
    assert!((row.right() - gear.right() - px(tokens().space.s8)).abs() <= px(1.0));
    h.finish();
}

#[cfg(debug_assertions)]
#[gpui::test]
fn the_github_tab_has_nothing_to_scroll_where_all_of_it_fits(cx: &mut gpui::TestAppContext) {
    let setup = FakeReply::raw(200, github_fixture!("github-bot-setup-connected.json"));
    let mut h = AccessHarness::open_github(cx, "github-fits", setup);
    h.visual.simulate_resize(gpui::size(px(1000.0), px(2000.0)));
    draw_window(&mut h.visual);
    let tab = h.visual.debug_bounds("access-github").unwrap();
    let row = h.visual.debug_bounds("access-github-row-app").unwrap();
    assert!(row.bottom() < tab.center().y, "it doesn't fit by far");
    // Its padding is measured with it.
    assert_eq!(
        h.github(|github, _| github.drawn_width()),
        f32::from(tab.size.width)
    );
    h.visual.simulate_event(gpui::ScrollWheelEvent {
        position: tab.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(-200.0), px(-200.0))),
        ..Default::default()
    });
    draw_window(&mut h.visual);
    let now = h.visual.debug_bounds("access-github-row-app").unwrap();
    assert_eq!(now.origin, row.origin);
    h.finish();
}

/// Its press does nothing with an empty field, nor with blanks alone.
#[gpui::test]
fn add_is_off_until_something_is_typed(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "access-add-empty", r#"{"items":[]}"#);
    h.open_fold(agents::Fold::Folders);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_add(Adding::Folder(Access::Read), window, cx);
        })
        .unwrap();
    draw_window(&mut h.visual);
    for (typed, ready) in [("", false), (" ", false), ("/srv", true)] {
        h.window
            .update(&mut h.visual, |pane, _, cx| pane.set_add_field(typed, cx))
            .unwrap();
        h.visual.run_until_parked();
        assert_eq!(
            is_filled("access-add-folder-submit", &mut h.visual),
            ready,
            "after {typed:?}"
        );
    }
    h.finish();
}

/// At the default window size the pane is 750 wide: a grant's path, its
/// revoke mark, the add form and the scope all have to fit beside the list.
#[cfg(debug_assertions)]
#[gpui::test]
fn access_controls_stay_inside_the_pane_at_the_default_window_size(cx: &mut gpui::TestAppContext) {
    let path = "/home/user/projects/example/research/data/archive";
    let mut h = AccessHarness::open_with(cx, "access-narrow", r#"{"items":[]}"#, |agents| {
        agents["items"][0]["execution_access"]["grants"][0]["grant"]["path"] = json!(path);
    });
    h.visual.simulate_resize(gpui::size(px(750.0), px(634.0)));
    // The detail's padding is what a row may not reach into.
    let edge = px(750.0 - tokens().space.s24);
    let inside = |h: &mut AccessHarness, selector: &'static str, least: f32| {
        let bounds = h.visual.debug_bounds(selector).expect(selector);
        assert!(
            bounds.right() <= edge && bounds.size.width >= px(least),
            "{selector} is cut off: {bounds:?}"
        );
    };

    for (fold, adding, name, remove, field, submit) in [
        (
            agents::Fold::Folders,
            Adding::Folder(Access::Read),
            "access-folder-5f2c9e0d1b7a4e38-/home/user/projects/example/research/data/archive-target",
            "access-folder-5f2c9e0d1b7a4e38-/home/user/projects/example/research/data/archive-remove",
            "access-add-folder-field",
            "access-add-folder-submit",
        ),
        (
            agents::Fold::GitHub,
            Adding::Repository(RepositoryAccess::ReadIssues),
            "access-repo-example/library-target",
            "access-repo-example/library-remove",
            "access-add-repo-field",
            "access-add-repo-submit",
        ),
    ] {
        h.open_fold(fold);
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                pane.start_add(adding, window, cx);
            })
            .unwrap();
        draw_window(&mut h.visual);
        inside(&mut h, name, 100.0);
        if fold == agents::Fold::Folders {
            // The whole path shows, on more than one line.
            let path = h.visual.debug_bounds(name).unwrap();
            assert!(
                path.size.height > px(tokens().text.status.size * 2.0),
                "{path:?}"
            );
        }
        inside(&mut h, remove, 1.0);
        inside(&mut h, field, 150.0);
        inside(&mut h, submit, 1.0);
    }
    h.open_fold(agents::Fold::Manages);
    inside(&mut h, "access-scope", 1.0);
    h.finish();
}

/// In a 640-wide window the sidebar can take 370. The centred quick view
/// has 24 on either side and a one-pixel border, leaving 220 for Access.
#[cfg(debug_assertions)]
#[gpui::test]
fn access_tabs_fit_beside_a_widened_sidebar(cx: &mut gpui::TestAppContext) {
    let setup = FakeReply::raw(200, github_fixture!("github-bot-setup-connected.json"));
    let mut h = AccessHarness::open_github(cx, "access-header", setup);
    let width = px(220.);
    h.visual.simulate_resize(gpui::size(width, px(301.)));
    let measure = |h: &mut AccessHarness| {
        draw_window(&mut h.visual);
        let header = h.visual.debug_bounds("access-header").unwrap();
        let tabs = [
            "access-view-Agents",
            "access-view-Browsers",
            "access-view-GitHub",
        ]
        .map(|tab| (tab, h.visual.debug_bounds(tab)));
        (header, tabs)
    };
    let github = measure(&mut h);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.show(Shown::Agents, window, cx);
            pane.select_agent_for_test("worker", window, cx);
        })
        .unwrap();
    // The first draw measures the width of the Agents view.
    draw_window(&mut h.visual);
    let agents = measure(&mut h);
    assert!(h.visual.debug_bounds("access-back").is_some());
    h.finish();

    let size = &tokens().size;
    for (header, tabs) in [agents, github] {
        let end = header.right() - px(size.quick_actions);
        let close_bottom = header.top() + px((size.quick_header + size.icon_button) / 2.);
        for (name, tab) in tabs {
            assert!(
                tab.is_some_and(|tab| tab.size.width > px(0.)
                    && tab.size.height > px(0.)
                    && tab.left() >= header.left()
                    && tab.right() <= header.right().min(width)
                    && tab.top() >= header.top()
                    && tab.bottom() <= header.bottom()
                    && (tab.right() <= end || tab.top() >= close_bottom)),
                "{name}, panel {width:?}, reserved from {end:?} down to {close_bottom:?}, \
                 Agents {agents:?}, GitHub {github:?}"
            );
        }
    }
}

/// Even beside a widened sidebar the chosen agent, its machine and the
/// values of its authority rows stay in the detail. A restart still opens.
#[cfg(debug_assertions)]
#[gpui::test]
fn access_detail_fits_beside_a_widened_sidebar(cx: &mut gpui::TestAppContext) {
    const APPLY: &str = "access-restart-apply";
    let core = FakeCore::start("access-detail-narrow");
    let local = json!(core.connection().identity().installation_id);
    let mut h = AccessHarness::open_on(cx, core, BROWSERS_FIXTURE, |agents| {
        let worker = &mut agents["items"][0];
        worker["machine"]["id"] = local;
        worker["registration_id"] = json!(RESTART_REG_ID);
        worker["access_revision"] = json!(9);
    });
    let width = px(220.);
    // Tall enough to measure all three authority rows without scrolling.
    h.visual.simulate_resize(gpui::size(width, px(700.)));
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.select_agent_for_test("worker", window, cx);
        })
        .unwrap();
    h.settle();
    let machine = if cfg!(target_os = "macos") {
        "This Mac"
    } else {
        "This machine"
    };
    let header = |h: &AccessHarness| {
        h.window
            .read_with(&h.visual, |pane, _| {
                let selection = pane.selection.borrow();
                let texts = selection.texts();
                ["worker", machine].map(|text| {
                    let part = texts.iter().position(|s| s == text).expect(text);
                    selection.painted_at(part)
                })
            })
            .unwrap()
    };
    let plain = header(&h);
    let values = [
        "access-value-Role",
        "access-value-Manages",
        "access-value-Sandbox",
    ]
    .map(|id| h.visual.debug_bounds(id));
    // The three repository names need more than one line.
    let repos = h.visual.debug_bounds("access-value-GitHub").unwrap();
    assert!(
        repos.size.height > px(2. * tokens().text.row.size),
        "{repos:?}"
    );

    h.visual.simulate_resize(gpui::size(width, px(301.)));
    extras::serve(&mut h, &worker_access_with_restart_context());
    h.read_worker();
    let due = header(&h);
    let apply = h.visual.debug_bounds(APPLY);
    let t = tokens();
    let inset = px(t.space.s24);
    // Each letter in the test font takes 0.6 of its size.
    let whole = |at: Option<gpui::Bounds<gpui::Pixels>>, text: &str, size: f32| {
        at.is_some_and(|at| {
            at.left() >= inset
                && at.right() <= width - inset
                && at.size.width >= px((text.len() as f32 * 0.6 * size).floor())
        })
    };
    assert!(
        [plain, due].into_iter().all(
            |[name, host]| whole(name, "worker", t.text.group_title.size)
                && whole(host, machine, t.text.status.size)
        ) && whole(apply, "Restart to apply", t.text.status.size)
            && values
                .into_iter()
                .zip(["Coordinator", "Its team", "Sandboxed"])
                .all(|(at, text)| whole(at, text, t.text.row.size)),
        "name and machine {plain:?}, Role, Manages and Sandbox {values:?}, with restart {due:?}, button {apply:?}"
    );
    h.click(APPLY);
    h.settle();
    assert!(
        h.window
            .read_with(&h.visual, |pane, _| pane.restart.confirming.is_some())
            .unwrap()
    );
    h.finish();
}

/// Too narrow for the list beside the detail, the two take turns: choosing an
/// agent opens it alone, and Agents or Escape returns to the list.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_narrow_access_view_shows_the_list_and_the_chosen_agent_in_turns(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = AccessHarness::open(cx, "access-turns", r#"{"items":[]}"#);
    h.visual.simulate_resize(gpui::size(px(640.0), px(800.0)));
    draw_window(&mut h.visual);
    let drawn = |h: &mut AccessHarness| {
        let list = h.visual.debug_bounds("access-list").is_some();
        let detail = h.visual.debug_bounds("access-fold-Folders").is_some();
        let back = h.visual.debug_bounds("access-back").is_some();
        assert_eq!(detail, back);
        (list, detail)
    };
    let choose = |h: &mut AccessHarness| {
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                pane.select_agent_for_test("worker", window, cx);
            })
            .unwrap();
        draw_window(&mut h.visual);
    };
    // The agent chosen on opening leaves the list showing.
    assert_eq!(drawn(&mut h), (true, false));
    choose(&mut h);
    assert_eq!(drawn(&mut h), (false, true));
    let back = h.visual.debug_bounds("access-back").unwrap();
    h.visual
        .simulate_click(back.center(), gpui::Modifiers::none());
    draw_window(&mut h.visual);
    assert_eq!(drawn(&mut h), (true, false));
    choose(&mut h);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            assert!(pane.key(&Keystroke::parse("escape").unwrap(), window, cx));
        })
        .unwrap();
    draw_window(&mut h.visual);
    assert_eq!(drawn(&mut h), (true, false));
    // A confirmation open over the agent closes with it, and Escape on the
    // list then leaves Access.
    choose(&mut h);
    h.window
        .update(&mut h.visual, |pane, _, _| {
            pane.revoking = Some("grant".into())
        })
        .unwrap();
    let back = h.visual.debug_bounds("access-back").unwrap();
    h.visual
        .simulate_click(back.center(), gpui::Modifiers::none());
    draw_window(&mut h.visual);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            assert!(pane.revoking.is_none());
            assert!(!pane.key(&Keystroke::parse("escape").unwrap(), window, cx));
        })
        .unwrap();
    h.finish();
}

/// Choosing the agent already chosen on a narrow pane's list opens it, and
/// the find field, gone with the list, gives up the keys.
#[cfg(debug_assertions)]
#[gpui::test]
fn choosing_the_chosen_agent_on_a_narrow_list_leaves_the_find_field(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "access-turns-field", r#"{"items":[]}"#);
    h.visual.simulate_resize(gpui::size(px(640.0), px(800.0)));
    draw_window(&mut h.visual);
    let outside = h
        .window
        .update(&mut h.visual, |pane, window, cx| {
            let outside = cx.focus_handle();
            window.focus(&outside, cx);
            let field = pane.query.read(cx).focus.clone();
            pane.enter_field(field, window, cx);
            outside
        })
        .unwrap();
    draw_window(&mut h.visual);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            assert!(pane.in_field(window, cx));
            let chosen = pane.selected.clone().unwrap();
            pane.select_agent(chosen, window, cx);
        })
        .unwrap();
    draw_window(&mut h.visual);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            assert!(!pane.in_field(window, cx));
            assert!(outside.is_focused(window));
        })
        .unwrap();
    assert!(h.visual.debug_bounds("access-back").is_some());
    h.finish();
}

/// A pane that narrows keeps the side whose field has the keys: were it
/// gone with the other side, Escape and typing would reach what is under
/// Access instead.
#[cfg(debug_assertions)]
#[gpui::test]
fn narrowing_access_keeps_the_field_with_the_keys_drawn(cx: &mut gpui::TestAppContext) {
    let detail = worker_access_with_restart_context();
    let mut h = open_restart_harness(cx, "access-narrowing-field", &detail);
    // Focus is followed only in the active window, the one a person clicks
    // or types in.
    h.window
        .update(&mut h.visual, |_, window, _| window.activate_window())
        .unwrap();
    let (wide, narrow) = (
        gpui::size(px(1280.0), px(800.0)),
        gpui::size(px(640.0), px(800.0)),
    );
    h.visual.simulate_resize(wide);
    draw_window(&mut h.visual);
    // Adding a folder to the agent chosen on opening, beside the list.
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_add(Adding::Folder(Access::Read), window, cx);
        })
        .unwrap();
    draw_window(&mut h.visual);
    h.visual.simulate_resize(narrow);
    draw_window(&mut h.visual);
    assert!(h.visual.debug_bounds("access-add-folder-field").is_some());
    assert!(h.visual.debug_bounds("access-list").is_none());
    // An agent chosen, then Find clicked into: the list stays.
    h.visual.simulate_resize(wide);
    draw_window(&mut h.visual);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.cancel_add(window, cx);
            pane.select_agent_for_test("worker", window, cx);
            let find = pane.query.read(cx).focus.clone();
            window.focus(&find, cx);
        })
        .unwrap();
    draw_window(&mut h.visual);
    h.visual.simulate_resize(narrow);
    draw_window(&mut h.visual);
    assert!(h.visual.debug_bounds("access-list").is_some());
    assert!(h.visual.debug_bounds("access-back").is_none());
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            assert!(pane.query.read(cx).focus.is_focused(window));
        })
        .unwrap();
    // Find, then the reason for restarting now clicked into again, as a
    // click focuses it: the agent stays.
    h.visual.simulate_resize(wide);
    draw_window(&mut h.visual);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.open_restart_now("worker", Some(RESTART_REG_ID), window, cx);
        })
        .unwrap();
    draw_window(&mut h.visual);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            let find = pane.query.read(cx).focus.clone();
            window.focus(&find, cx);
        })
        .unwrap();
    draw_window(&mut h.visual);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            let reason = &pane.restart.confirming.as_ref().unwrap().reason;
            let focus = reason.read(cx).focus.clone();
            window.focus(&focus, cx);
        })
        .unwrap();
    draw_window(&mut h.visual);
    h.visual.simulate_resize(narrow);
    draw_window(&mut h.visual);
    assert!(h.visual.debug_bounds("access-list").is_none());
    assert!(h.visual.debug_bounds("access-back").is_some());
    h.finish();
}

#[gpui::test]
fn copying_a_github_notice_takes_precedence_over_the_child_selection(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = AccessHarness::open_github(
        cx,
        "github-copy",
        FakeReply::raw(
            200,
            github_fixture!("github-bot-setup-choosing-installation.json"),
        ),
    );
    h.github(|github, cx| {
        github.note = Some(("GitHub setup failed".into(), true));
        cx.notify();
    });
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.notice = Some(Notice {
                text: "Check the installation".into(),
                refused: true,
                revocation_for: None,
            });
            cx.notify();
        })
        .unwrap();
    draw_window(&mut h.visual);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            let key = |key: &str| gpui::Keystroke {
                modifiers: gpui::Modifiers::secondary_key(),
                key: key.into(),
                ..Default::default()
            };
            assert!(pane.key(&key("a"), window, cx));
            assert!(pane.github.read(cx).selection.borrow().has_selection());
            assert!(pane.key(&key("c"), window, cx));
            assert!(
                cx.read_from_clipboard()
                    .unwrap()
                    .text()
                    .unwrap()
                    .contains("GitHub setup failed")
            );
            pane.clear_github_selection(cx);
            assert!(!pane.github.read(cx).selection.borrow().has_selection());
            pane.selection.borrow_mut().select_all();
            assert!(pane.key(&key("c"), window, cx));
            assert!(
                cx.read_from_clipboard()
                    .unwrap()
                    .text()
                    .unwrap()
                    .contains("Check the installation")
            );
        })
        .unwrap();
    h.finish();
}

#[gpui::test]
fn confirming_an_installation_sends_the_preview_seen_and_adopts_a_moved_one(
    cx: &mut gpui::TestAppContext,
) {
    let id = "019a8880000070008000000000000002";
    let mut h = AccessHarness::open_github(
        cx,
        "github-confirm",
        FakeReply::raw(
            200,
            github_fixture!("github-bot-setup-choosing-installation.json"),
        ),
    );
    let path = format!("/api/github/bot-setup/{id}/installation");
    h.core.enqueue(
        "PUT",
        &path,
        FakeReply::raw(
            409,
            github_fixture!("github-bot-setup-preview-changed.json"),
        ),
    );
    let cursor = h.core.request_cursor();
    h.github(|github, cx| github.confirm(id.into(), "install-1".into(), 1, cx));
    let req = drive_until_request(&h.core, &mut h.visual, cursor, "PUT", &path, TEST_TIMEOUT);
    assert_eq!(
        req.json(),
        json!({"ref": "install-1", "preview_revision": 1})
    );
    // The moved preview is shown until the next read, with a warning to
    // look again.
    h.wait_github(|github| github.note.is_some());
    h.github(|github, _| {
        let (note, warning) = github.note.clone().unwrap();
        assert!(warning && note.contains("moved"), "{note}");
    });
    h.finish();
}

#[gpui::test]
fn replacing_the_configured_app_asks_first_then_sends_replace(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_github(cx, "github-replace", FakeReply::raw(404, ""));
    // The App the refusal names is the one configured.
    h.core.route(
        "GET",
        "/api/github/identity",
        FakeReply::raw(
            200,
            include_str!(
                "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-connected.json"
            )
            .replace("example-helper[bot]", "previous-helper[bot]"),
        ),
    );
    h.core.enqueue(
        "POST",
        "/api/github/bot-setup",
        FakeReply::raw(
            409,
            github_fixture!("github-bot-setup-credential-exists.json"),
        ),
    );
    h.github(|github, cx| github.start(Source::Create, false, cx));
    h.wait_github(|github| github.replacing.is_some());
    h.github(|github, _| {
        let existing = github.replacing.as_ref().unwrap().existing.clone().unwrap();
        assert_eq!(existing.bot_login.as_deref(), Some("previous-helper[bot]"));
    });
    h.core.enqueue(
        "POST",
        "/api/github/bot-setup",
        FakeReply::raw(200, github_fixture!("github-bot-setup-registering.json")),
    );
    let cursor = h.core.request_cursor();
    h.github(|github, cx| github.start(Source::Create, true, cx));
    let req = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        "/api/github/bot-setup",
        TEST_TIMEOUT,
    );
    assert_eq!(req.json()["replace"], json!(true));
    assert_eq!(req.json()["source"], json!("create"));
    h.wait_github(|github| github.replacing.is_none());
    h.finish();
}

#[gpui::test]
fn the_git_author_and_token_change_on_the_identity_routes(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_github(cx, "github-author", FakeReply::raw(404, ""));
    let author = "/api/github/identity/author";
    let pat = "/api/github/identity/pat";
    h.core.enqueue("PUT", author, FakeReply::raw(200, "{}"));
    let cursor = h.core.request_cursor();
    h.github(|github, cx| {
        github.send_author("Example Person".into(), "person@example.com".into(), cx)
    });
    let req = drive_until_request(&h.core, &mut h.visual, cursor, "PUT", author, TEST_TIMEOUT);
    assert_eq!(
        req.json(),
        json!({"name": "Example Person", "email": "person@example.com"})
    );
    h.wait_github(|github| github.read.is_some());
    h.github(|github, _| assert!(github.form_error.is_none()));
    h.core.enqueue("PUT", pat, FakeReply::raw(200, "{}"));
    let cursor = h.core.request_cursor();
    h.github(|github, cx| github.send_token("example-token".into(), cx));
    let req = drive_until_request(&h.core, &mut h.visual, cursor, "PUT", pat, TEST_TIMEOUT);
    assert_eq!(req.json(), json!({"value": "example-token"}));
    h.wait_github(|github| github.read.is_some());
    // A confirm is for the token it was asked of: without one, or with one
    // asked of a token that is no longer the one stored, nothing is sent.
    let stored = |set_at: &str| {
        let mut identity: Value = serde_json::from_str(include_str!(
            "../../../../../roster/src/profiles/github_identity/fixtures/github-identity.json"
        ))
        .unwrap();
        identity["editable_here"] = json!(true);
        identity["pat"] = json!({"present": true, "set_at": set_at});
        FakeReply::ok(&identity)
    };
    let connected = || -> agent_interface_roster::profiles::github_setup::SignIn {
        serde_json::from_str(github_fixture!("github-signin-connected.json")).unwrap()
    };
    let identity = "/api/github/identity";
    h.core
        .route("GET", identity, stored("2026-12-18T20:00:00Z"));
    h.github(|github, cx| github.read(cx));
    h.wait_github(|github| !github.reading() && github.editable());
    h.github(|github, cx| {
        github.remove_token(cx);
        github.removing_token = Some(Some("2026-12-18T19:00:00Z".into()));
        github.remove_token(cx);
        assert!(!github.sending && github.removing_token.is_none());
    });
    // Core's refusal is what the person reads.
    h.core.enqueue(
        "DELETE",
        pat,
        FakeReply::raw(403, github_fixture!("github-bot-setup-home-only.json")),
    );
    h.github(|github, cx| {
        github.ask_remove_token(cx);
        assert_eq!(
            github.removing_token,
            Some(Some("2026-12-18T20:00:00Z".into()))
        );
        github.remove_token(cx);
    });
    h.wait_github(|github| github.form_error.is_some());
    h.github(|github, _| {
        let (form, error) = github.form_error.clone().unwrap();
        assert!(
            form == github::Form::Token && error.contains("home machine"),
            "{error}"
        );
    });

    // A sign-in connected here tells of the token it was first read with:
    // it stays while that token does, and goes with a confirm asked of it
    // once another is stored, here or elsewhere.
    h.github(|github, cx| {
        github.ask_remove_token(cx);
        github.sign_in = Some(connected());
        github.read(cx);
    });
    h.wait_github(|github| !github.reading());
    h.github(|github, _| assert!(github.sign_in.is_some() && github.removing_token.is_some()));
    h.core
        .route("GET", identity, stored("2026-12-18T21:00:00Z"));
    h.github(|github, cx| github.read(cx));
    h.wait_github(|github| !github.reading());
    h.github(|github, _| assert!(github.sign_in.is_none() && github.removing_token.is_none()));
    h.github(|github, cx| {
        github.ask_remove_token(cx);
        github.sign_in = Some(connected());
    });
    h.core
        .route("GET", identity, stored("2026-12-18T22:00:00Z"));
    h.core.enqueue("PUT", pat, FakeReply::raw(200, "{}"));
    h.github(|github, cx| github.send_token("another-token".into(), cx));
    h.wait_github(|github| !github.reading() && github.removing_token.is_none());
    h.github(|github, _| assert!(github.sign_in.is_none()));
    // One whose token couldn't be read with it is dropped: a token stored
    // before the next read would be shown with its account and scopes.
    h.core.route("GET", identity, FakeReply::raw(500, ""));
    h.github(|github, cx| {
        github.sign_in = Some(connected());
        github.read(cx);
    });
    h.wait_github(|github| !github.reading());
    h.github(|github, _| assert!(github.sign_in.is_none()));
    h.finish();
}

#[gpui::test]
fn a_form_keeps_what_is_typed_while_its_save_is_on_its_way(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_github(cx, "github-forms", FakeReply::raw(404, ""));
    let author = "/api/github/identity/author";
    let pat = "/api/github/identity/pat";
    fn typed(github: &github::GitHub, cx: &gpui::App) -> String {
        let form = github
            .author_form
            .as_ref()
            .expect("the author form is open");
        form.name.read(cx).value().to_owned()
    }
    fn fill(github: &github::GitHub, name: &str, cx: &mut Context<github::GitHub>) {
        let form = github
            .author_form
            .as_ref()
            .expect("the author form is open");
        let (named, emailed) = (form.name.clone(), form.email.clone());
        named.update(cx, |field, cx| field.set_value(name, cx));
        emailed.update(cx, |field, cx| field.set_value("person@example.com", cx));
    }

    // Saved, then typed over before Core answers: a second Save waits, and
    // the form stays with what was typed since.
    h.core.enqueue("PUT", author, FakeReply::raw(200, "{}"));
    let cursor = h.core.request_cursor();
    h.github_in(|github, window, cx| {
        github.open_author(window, cx);
        fill(github, "Example Person", cx);
        github.save_author(window, cx);
        assert!(github.sending);
        fill(github, "Another Person", cx);
        github.save_author(window, cx);
    });
    let req = drive_until_request(&h.core, &mut h.visual, cursor, "PUT", author, TEST_TIMEOUT);
    assert_eq!(req.json()["name"], json!("Example Person"));
    h.wait_github(|github| !github.reading());
    h.github(|github, cx| {
        assert!(github.form_error.is_none(), "{:?}", github.form_error);
        assert_eq!(typed(github, cx), "Another Person");
    });

    // Saved, cancelled and opened again before Core answers: the form opened
    // since stays open.
    h.core.enqueue("PUT", author, FakeReply::raw(200, "{}"));
    h.github_in(|github, window, cx| {
        github.save_author(window, cx);
        github.close_forms(window, cx);
        github.open_author(window, cx);
    });
    h.wait_github(|github| !github.reading());
    h.github(|github, _| assert!(github.author_form.is_some()));
    // Saved and left alone, it closes.
    h.core.enqueue("PUT", author, FakeReply::raw(200, "{}"));
    h.github_in(|github, window, cx| {
        fill(github, "Another Person", cx);
        github.save_author(window, cx);
    });
    h.wait_github(|github| !github.reading());
    h.github(|github, _| assert!(github.author_form.is_none() && github.form_error.is_none()));

    // A form short of something says so itself, until it is put away.
    h.github_in(|github, window, cx| {
        github.open_author(window, cx);
        fill(github, "", cx);
        github.save_author(window, cx);
        assert!(github.note.is_none());
        let at = |github: &github::GitHub| github.form_error.as_ref().map(|(form, _)| *form);
        assert_eq!(at(github), Some(github::Form::Author));
        github.open_token(window, cx);
        assert_eq!(at(github), None);
        github.save_token(window, cx);
        assert_eq!(at(github), Some(github::Form::Token));
        github.close_forms(window, cx);
        assert_eq!(at(github), None);
    });

    // A token typed while the one before is on its way stays in its form.
    h.core.enqueue("PUT", pat, FakeReply::raw(200, "{}"));
    h.github_in(|github, window, cx| github.open_token(window, cx));
    h.visual.simulate_keystrokes("t o k e n 1 2 3");
    let cursor = h.core.request_cursor();
    h.github_in(|github, window, cx| {
        github.save_token(window, cx);
        assert!(github.sending);
        let form = github.token_form.as_ref().expect("the token form is open");
        let focus = form.value.read(cx).focus.clone();
        window.focus(&focus, cx);
    });
    h.visual.simulate_keystrokes("n e w 4 5 6");
    let req = drive_until_request(&h.core, &mut h.visual, cursor, "PUT", pat, TEST_TIMEOUT);
    assert_eq!(req.json(), json!({"value": "token123"}));
    h.wait_github(|github| !github.reading());
    h.github(|github, cx| {
        let form = github.token_form.as_ref().expect("the token form stays");
        assert!(!form.value.read(cx).is_empty());
    });

    // While GitHub can't be read, nothing is saved from a form left open:
    // what it would replace is not known.
    h.core
        .route("GET", "/api/github/identity", FakeReply::raw(500, ""));
    h.github(|github, cx| github.read(cx));
    h.wait_github(|github| !github.reading());
    h.github_in(|github, window, cx| {
        assert!(!github.editable() && github.token_form.is_some());
        github.save_token(window, cx);
        github.send_author("Example Person".into(), "person@example.com".into(), cx);
        github.sign_in(false, cx);
        assert!(!github.sending);
        let (note, warning) = github.note.clone().expect("it says why");
        assert!(warning && note.contains("couldn't be read"), "{note}");
        let form = github.token_form.as_ref().expect("the token form stays");
        assert!(!form.value.read(cx).is_empty());
    });
    h.finish();
}

#[test]
fn a_list_row_says_the_mode_that_runs_apart_from_the_one_set() {
    use agent_interface_roster::profiles::access::{Confinement, Mode};
    let of = |next, live, pending| {
        agents::row_mode(Confinement {
            next: Some(next),
            live,
            pending,
        })
    };
    let (sandboxed, unsandboxed) = (Mode::Sandboxed, Mode::Unsandboxed);
    assert_eq!(of(sandboxed, Some(sandboxed), false), None);
    assert_eq!(of(unsandboxed, None, false), Some("unsandboxed"));
    // A switch that waits: the session that runs is not the mode set.
    assert_eq!(
        of(unsandboxed, Some(sandboxed), true),
        Some("unsandboxed from next start")
    );
    assert_eq!(
        of(sandboxed, Some(unsandboxed), true),
        Some("unsandboxed, sandboxed from next start")
    );
    // What runs is not named, or not known.
    for live in [None, Some(Mode::Unknown)] {
        assert_eq!(
            of(unsandboxed, live, true),
            Some("unsandboxed from next start")
        );
        assert_eq!(of(sandboxed, live, true), Some("sandboxed from next start"));
    }
}

#[test]
fn a_refusal_without_words_says_what_its_reason_and_field_tell() {
    use agent_interface_roster::profiles::github_setup::Refusal;
    let words = |detail: Value| {
        let mut refusal: Refusal = serde_json::from_value(detail).unwrap();
        refusal.status = 422;
        github::refused_words(&refusal)
    };
    assert!(words(json!({"code": "invalid_request", "field": "token"})).contains("the token"));
    let home = words(json!({"code": "forbidden", "reason": "home_only"}));
    assert!(
        home.contains("home machine") && home.contains("that machine"),
        "{home}"
    );
    assert!(words(json!({"code": "invalid_request"})).contains("HTTP 422"));
    assert_eq!(
        words(json!({"message": "Core's own words."})),
        "Core's own words."
    );
}

#[gpui::test]
fn a_member_machine_reads_github_without_changing_it(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_github(cx, "github-member", FakeReply::raw(404, ""));
    let identity: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-member.json"
    ))
    .unwrap();
    h.core
        .route("GET", "/api/github/identity", FakeReply::ok(&identity));
    h.github(|github, cx| github.read(cx));
    h.wait_github(|github| github.read.as_ref().is_some_and(github::member));
    // The fixture says this caller may choose the default, yet nothing is
    // changed from a member: no choice, no form, no removal.
    h.github(|github, cx| {
        use agent_interface_roster::profiles::github_identity::Choice;
        let read = github.read.as_ref().unwrap().identity.as_ref().unwrap();
        assert!(read.author.is_some() && read.pat.as_ref().unwrap().present);
        assert!(!github.editable());
        assert!(!github::default_choosable(github.read.as_ref().unwrap()));
        github.choose(Choice::Personal, cx);
        github.remove_author(cx);
        github.ask_remove_token(cx);
        assert!(!github.sending && github.removing_token.is_none());
    });
    h.finish();
}

#[gpui::test]
fn a_member_machine_is_sent_to_the_home(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_github(
        cx,
        "github-home-only",
        FakeReply::raw(403, github_fixture!("github-bot-setup-home-only.json")),
    );
    h.github(|github, _| {
        let read = github.read.as_ref().unwrap();
        let blocked = read.blocked.as_ref().expect("home_only blocks setup");
        assert_eq!(blocked.reason.as_deref(), Some("home_only"));
        assert!(read.setup.is_none());
    });
    h.finish();
}

#[gpui::test]
fn signing_in_shows_the_code_then_follows_it_to_connected(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_github(cx, "github-sign-in", FakeReply::raw(404, ""));
    // A token is stored, so signing in asks before replacing it.
    let mut stored_identity: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity.json"
    ))
    .unwrap();
    stored_identity["sign_in_available"] = json!(true);
    h.core.route(
        "GET",
        "/api/github/identity",
        FakeReply::ok(stored_identity),
    );
    // A stored token is replaced only once the person says so.
    h.core.enqueue(
        "POST",
        "/api/github/sign-in",
        FakeReply::raw(409, github_fixture!("github-signin-credential-exists.json")),
    );
    h.github(|github, cx| github.sign_in(false, cx));
    h.wait_github(|github| github.replacing_token.is_some());
    h.core.enqueue(
        "POST",
        "/api/github/sign-in",
        FakeReply::raw(200, github_fixture!("github-signin-pending.json")),
    );
    let path = "/api/github/sign-in/019a8880000070008000000000000001";
    h.core.route(
        "GET",
        path,
        FakeReply::raw(200, github_fixture!("github-signin-pending.json")),
    );
    let cursor = h.core.request_cursor();
    h.github(|github, cx| github.sign_in(true, cx));
    let req = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        "/api/github/sign-in",
        TEST_TIMEOUT,
    );
    assert_eq!(req.json()["replace"], json!(true));
    h.wait_github(|github| github.sign_in.is_some());
    h.github(|github, _| {
        let sign_in = github.sign_in.as_ref().unwrap();
        assert_eq!(sign_in.state, SignInState::Pending);
        assert_eq!(sign_in.user_code.as_deref(), Some("ABCD-EFGH"));
        assert!(github.replacing_token.is_none());
    });
    // The pane's next read follows the pending sign-in.
    h.core.route(
        "GET",
        path,
        FakeReply::raw(200, github_fixture!("github-signin-connected.json")),
    );
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    drive_until_request(&h.core, &mut h.visual, cursor, "GET", path, TEST_TIMEOUT);
    h.wait_github(|github| {
        github
            .sign_in
            .as_ref()
            .is_some_and(|sign_in| sign_in.state == SignInState::Connected)
    });
    h.finish();
}

#[gpui::test]
fn a_sign_in_that_did_not_finish_stays_until_the_tab_is_left(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_github(cx, "github-sign-in-expired", FakeReply::raw(404, ""));
    h.core.enqueue(
        "POST",
        "/api/github/sign-in",
        FakeReply::raw(200, github_fixture!("github-signin-pending.json")),
    );
    // Core has already seen the code expire when the view follows it.
    h.core.route(
        "GET",
        "/api/github/sign-in/019a8880000070008000000000000001",
        FakeReply::raw(200, github_fixture!("github-signin-expired.json")),
    );
    h.github(|github, cx| github.sign_in(false, cx));
    h.wait_github(|github| github.sign_in.is_some());
    // No token is stored, yet the reads after it keep saying why it ended.
    for _ in 0..2 {
        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, _, cx| pane.read(cx))
            .unwrap();
        drive_until_request(
            &h.core,
            &mut h.visual,
            cursor,
            "GET",
            "/api/github/bot-setup",
            TEST_TIMEOUT,
        );
        h.wait_github(|github| !github.reading());
        h.github(|github, _| {
            let sign_in = github.sign_in.as_ref().expect("its outcome stays");
            assert_eq!(sign_in.state, SignInState::Expired);
        });
    }
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.show(Shown::Agents, window, cx)
        })
        .unwrap();
    h.github(|github, _| assert!(github.sign_in.is_none()));
    h.finish();
}

#[gpui::test]
fn malformed_preview_and_mismatched_sign_in_poll_fail_closed(cx: &mut gpui::TestAppContext) {
    // A malformed affected_agents list withholds the confirmation preview.
    let mut bad_preview: serde_json::Value = serde_json::from_str(github_fixture!(
        "github-bot-setup-choosing-installation.json"
    ))
    .unwrap();
    bad_preview["preview"]["affected_agents"] = json!({});
    let mut h = AccessHarness::open_github(
        cx,
        "github-fail-closed",
        FakeReply::raw(200, bad_preview.to_string()),
    );
    h.github(|github, _| {
        let setup = github
            .read
            .as_ref()
            .and_then(|read| read.setup.as_ref())
            .expect("setup stays readable");
        assert_eq!(
            setup.state,
            agent_interface_roster::profiles::github_setup::SetupState::ChoosingInstallation
        );
        assert!(setup.preview.is_none());
    });

    // Polling a pending sign-in that returns another attempt's ID clears the
    // pending state and surfaces an error so the owner can sign in again.
    let path = "/api/github/sign-in/019a8880000070008000000000000001";
    h.core.enqueue(
        "POST",
        "/api/github/sign-in",
        FakeReply::raw(200, github_fixture!("github-signin-pending.json")),
    );
    h.core.route(
        "GET",
        path,
        FakeReply::raw(200, github_fixture!("github-signin-pending.json")),
    );
    h.github(|github, cx| github.sign_in(false, cx));
    h.wait_github(|github| github.sign_in.is_some());

    let mut wrong_attempt: serde_json::Value =
        serde_json::from_str(github_fixture!("github-signin-pending.json")).unwrap();
    wrong_attempt["id"] = json!("019a8880000070008000000000000099");
    h.core
        .route("GET", path, FakeReply::raw(200, wrong_attempt.to_string()));
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    drive_until_request(&h.core, &mut h.visual, cursor, "GET", path, TEST_TIMEOUT);
    h.wait_github(|github| !github.reading() && github.sign_in.is_none());
    h.github(|github, _| {
        assert!(github.sign_in.is_none());
        assert!(github.sign_in_note.is_some());
    });

    // An unknown sign-in state never claims nothing was saved, even when a
    // problem such as `expired` is attached.
    for fixture_text in [
        github_fixture!("github-signin-pending.json"),
        github_fixture!("github-signin-expired.json"),
    ] {
        let mut unknown_state: serde_json::Value = serde_json::from_str(fixture_text).unwrap();
        unknown_state["state"] = json!("awaiting_org_approval");
        let unknown: agent_interface_roster::profiles::github_setup::SignIn =
            serde_json::from_value(unknown_state).unwrap();
        assert_eq!(unknown.state, SignInState::Unknown);
        let words = github::sign_in_outcome_words(&unknown);
        assert!(!words.contains("Nothing was saved"), "{words}");
        assert!(words.contains("stored"), "{words}");
    }
    h.finish();

    // A valid preview alongside an incomplete installation inventory withholds
    // confirmation instead of offering Confirm on partial or corrupt entries.
    let mut bad_installs: serde_json::Value = serde_json::from_str(github_fixture!(
        "github-bot-setup-choosing-installation.json"
    ))
    .unwrap();
    let valid_install = bad_installs["installations"][0].clone();
    bad_installs["installations"] = json!([valid_install, { "ref": "install-2", "account": "" }]);
    let mut h = AccessHarness::open_github(
        cx,
        "github-bad-installs",
        FakeReply::raw(200, bad_installs.to_string()),
    );
    h.github(|github, _| {
        let setup = github
            .read
            .as_ref()
            .and_then(|read| read.setup.as_ref())
            .expect("setup stays readable");
        assert_eq!(
            setup.state,
            agent_interface_roster::profiles::github_setup::SetupState::ChoosingInstallation
        );
        assert!(setup.preview.is_some());
        assert!(setup.installations.is_none());
    });
    h.finish();
}

const DEFAULT_HELD_FIXTURE: &str =
    include_str!("../../../../../roster/src/profiles/browsers/fixtures/browser-default-held.json");
const SIGNING_IN_FIXTURE: &str =
    include_str!("../../../../../roster/src/profiles/browsers/fixtures/browser-signing-in.json");
const REQUESTS_FIXTURE: &str =
    include_str!("../../../../../roster/src/profiles/browsers/fixtures/browser-requests.json");
const DEFAULT_ID: &str = "signed-in-browser";

/// A check of days ago must not read like one of today.
#[test]
fn an_old_check_of_the_sign_ins_says_its_day() {
    let mut detail: Detail = serde_json::from_str(SIGNING_IN_FIXTURE).unwrap();
    let at = |text: &str| chrono::DateTime::parse_from_rfc3339(text).unwrap();
    let said = |detail: &Detail, now: &str| browsers::checked(&detail.browser, &at(now));
    assert_eq!(
        said(&detail, "2026-11-27T23:59:00Z"),
        "session checked 10:11"
    );
    assert_eq!(
        said(&detail, "2026-11-28T00:01:00Z"),
        "session checked yesterday 10:11"
    );
    assert_eq!(
        said(&detail, "2026-12-23T19:20:00Z"),
        "session checked 27 Nov 10:11"
    );

    detail.browser.checked_at = None;
    assert_eq!(
        said(&detail, "2026-11-27T12:00:00Z"),
        "check the session now"
    );
}

/// A view left open over midnight says the day of a check from then on.
#[test]
fn a_check_says_its_day_after_midnight_without_a_new_read() {
    let mut detail: Detail = serde_json::from_str(SIGNING_IN_FIXTURE).unwrap();
    // The sessions say their own day.
    detail.recent.clear();
    let at = |text: &str| chrono::DateTime::parse_from_rfc3339(text).unwrap();
    let browsing = browsers::Browsing {
        detail: Some(detail),
        ..Default::default()
    };
    let drawn = |now: &str| age_digest(None, &browsing, &HashMap::new(), &at(now));
    assert_eq!(drawn("2026-11-27T12:00:00Z"), drawn("2026-11-27T23:59:00Z"));
    assert_ne!(drawn("2026-11-27T23:59:00Z"), drawn("2026-11-28T00:01:00Z"));
}
const DEFAULT_PATH: &str = "/api/browsers/signed-in-browser";

impl AccessHarness {
    /// The Browsers view on the machine's default browser, whose detail
    /// Core serves as `detail`, with the agents' requests listed.
    fn open_default_browser(cx: &mut gpui::TestAppContext, label: &str, detail: &str) -> Self {
        let held: Value = serde_json::from_str(DEFAULT_HELD_FIXTURE).unwrap();
        Self::open_listed_browser(cx, label, detail, &held["browser"])
    }

    /// As [`Self::open_default_browser`], with `listed` in Core's list.
    fn open_listed_browser(
        cx: &mut gpui::TestAppContext,
        label: &str,
        detail: &str,
        listed: &Value,
    ) -> Self {
        Self::open_listed_browser_on(cx, FakeCore::start(label), detail, listed)
    }

    fn open_listed_browser_on(
        cx: &mut gpui::TestAppContext,
        core: FakeCore,
        detail: &str,
        listed: &Value,
    ) -> Self {
        let list = json!({ "items": [listed] }).to_string();
        let mut h = Self::open_on(cx, core, &list, |_| {});
        h.core.route(
            "GET",
            "/api/browser-requests?state=open",
            FakeReply::raw(200, REQUESTS_FIXTURE),
        );
        h.core
            .route("GET", DEFAULT_PATH, FakeReply::raw(200, detail));
        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                pane.show(Shown::Browsers, window, cx);
                pane.choose_browser(Some(DEFAULT_ID.into()), cx);
            })
            .unwrap();
        drive_until_request(
            &h.core,
            &mut h.visual,
            cursor,
            "GET",
            DEFAULT_PATH,
            TEST_TIMEOUT,
        );
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            pane.browsing.detail_fresh
                && pane.browsing.is_open(DEFAULT_ID)
                && pane.model.as_ref().is_some_and(|m| m.requests.is_some())
        });
        draw_window(&mut h.visual);
        h
    }

    fn settled(&mut self) {
        wait_until(&mut self.visual, self.window, TEST_TIMEOUT, |pane, _| {
            !pane.is_sending()
        });
        draw_window(&mut self.visual);
    }
}

/// What a browser is signed in to offers opening it, also where Core keeps
/// its sites, but not while an agent is using it.
#[gpui::test]
fn the_signed_in_part_opens_the_browser_unless_an_agent_uses_it(cx: &mut gpui::TestAppContext) {
    let line = "access-browser-sign-in";
    let mut h = AccessHarness::open_default_browser(cx, "browser-held", DEFAULT_HELD_FIXTURE);
    assert!(h.visual.debug_bounds(line).is_none());
    h.finish();

    let mut free: Value = serde_json::from_str(DEFAULT_HELD_FIXTURE).unwrap();
    assert!(free["sites_revision"].is_u64());
    free["browser"]["state"] = json!("given");
    free["browser"]["holder"] = Value::Null;
    // The list says that an agent took it since its detail was read.
    let mut h = AccessHarness::open_default_browser(cx, "browser-taken", &free.to_string());
    assert!(h.visual.debug_bounds(line).is_none());
    h.finish();

    let listed = free["browser"].clone();
    let mut h = AccessHarness::open_listed_browser(cx, "browser-free", &free.to_string(), &listed);
    let opens = format!("{DEFAULT_PATH}/window");
    h.core.enqueue("POST", &opens, FakeReply::ok(&free));
    let at = h.visual.debug_bounds(line).expect("it can be opened here");
    let cursor = h.core.request_cursor();
    h.visual
        .simulate_click(at.center(), gpui::Modifiers::none());
    drive_until_request(&h.core, &mut h.visual, cursor, "POST", &opens, TEST_TIMEOUT);
    h.finish();
}

/// Two browsers taken back one after the other, while the list still shows
/// both holds: neither is offered or sent again, as Core would end whatever
/// hold is there by then. The next hold of one can be taken back.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_browser_taken_back_stays_so_while_another_is(cx: &mut gpui::TestAppContext) {
    const FIRST: &str = "access-browser-take-back-instagram";
    const SECOND: &str = "access-browser-take-back-youtube";
    let mut list: Value = serde_json::from_str(BROWSERS_FIXTURE).unwrap();
    list["items"][1]["holder"] = list["items"][0]["holder"].clone();
    list["items"][1]["state"] = json!("in_use");
    let since = "2026-11-27T10:12:00Z";
    assert_eq!(list["items"][0]["holder"]["since"], since);
    let mut h = AccessHarness::open(cx, "browsers-taken-back", &list.to_string());
    let hold = |id: &str| format!("/api/browsers/{id}/hold");
    for (id, name) in [("instagram", "Instagram"), ("youtube", "YouTube")] {
        let detail = browser_detail_for(id, name, "in_use", "https://example.com/");
        h.core.route(
            "GET",
            &format!("/api/browsers/{id}"),
            FakeReply::ok(&detail),
        );
        h.core.route(
            "DELETE",
            &hold(id),
            FakeReply::ok(json!({"revocation": "confirmed"})),
        );
    }
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.show(Shown::Browsers, window, cx);
        })
        .unwrap();
    h.settle();
    let offered = |h: &mut AccessHarness| {
        [FIRST, SECOND].map(|button| h.visual.debug_bounds(button).is_some())
    };
    assert_eq!(offered(&mut h), [true, true]);
    let take_back = |h: &mut AccessHarness, id: &str, since: &str| {
        h.window
            .update(&mut h.visual, |pane, _, cx| pane.take_back(id, since, cx))
            .unwrap();
        h.settle();
    };
    let sent = |h: &AccessHarness| {
        let asked = h.core.requests().into_iter();
        let ended = asked.filter(|asked| asked.method == "DELETE");
        ended.map(|asked| asked.path).collect::<Vec<_>>()
    };

    take_back(&mut h, "instagram", since);
    take_back(&mut h, "youtube", since);
    assert_eq!(offered(&mut h), [false, false], "offered once more");
    take_back(&mut h, "instagram", since);
    assert_eq!(sent(&h), [hold("instagram"), hold("youtube")]);

    let next = "2026-11-27T10:20:00Z";
    list["items"][0]["holder"]["since"] = json!(next);
    h.core.route("GET", "/api/browsers", FakeReply::ok(&list));
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    h.settle();
    assert_eq!(offered(&mut h), [true, false], "its next hold");
    take_back(&mut h, "instagram", next);
    assert_eq!(sent(&h).len(), 3);
    h.finish();
}

/// Instagram's Take it back.
#[cfg(debug_assertions)]
const TAKE_BACK: &str = "access-browser-take-back-instagram";

/// The browsers as listed, Instagram held on this machine, on a Core that is
/// told which hold a take-back is of; and where Instagram's can be pressed.
#[cfg(debug_assertions)]
fn open_with_a_hold(
    cx: &mut gpui::TestAppContext,
    label: &str,
) -> (AccessHarness, Value, gpui::Bounds<gpui::Pixels>) {
    let core = FakeCore::start_listing(label, &["browser_release_expected_holder_v1"]);
    let machine = json!(core.connection().identity().installation_id);
    let mut list: Value = serde_json::from_str(BROWSERS_FIXTURE).unwrap();
    list["items"][0]["machine"] = machine.clone();
    let mut h = AccessHarness::open_on(cx, core, &list.to_string(), |_| {});
    let mut detail = browser_detail_for("instagram", "Instagram", "in_use", "https://example.com/");
    detail["browser"]["machine"] = machine;
    h.core
        .route("GET", "/api/browsers/instagram", FakeReply::ok(&detail));
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.show(Shown::Browsers, window, cx);
        })
        .unwrap();
    h.settle();
    let button = h.visual.debug_bounds(TAKE_BACK).expect("its hold can end");
    (h, list, button)
}

/// Core can take two minutes to end a hold. The hold says so from the press on
/// and offers nothing meanwhile; refused, it stands as before.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_hold_says_from_the_press_on_that_it_is_taken_back(cx: &mut gpui::TestAppContext) {
    let (mut h, list, _) = open_with_a_hold(cx, "browser-take-back-slow");
    let since = list["items"][0]["holder"]["since"].as_str().unwrap();
    let shown = |h: &mut AccessHarness| {
        // Drawn without running what was sent: no answer is in yet.
        h.visual.update(|window, _| window.refresh());
        [
            TAKE_BACK,
            "access-browser-watch-instagram",
            "access-browser-ending-instagram",
        ]
        .map(|part| h.visual.debug_bounds(part).is_some())
    };
    assert_eq!(shown(&mut h), [true, true, false]);

    h.core.enqueue(
        "DELETE",
        "/api/browsers/instagram/hold",
        FakeReply::refused(409, "conflict", "Not now."),
    );
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.take_back("instagram", since, cx)
        })
        .unwrap();
    assert_eq!(shown(&mut h), [false, false, true]);
    h.settle();
    assert_eq!(shown(&mut h), [true, true, false]);
    h.finish();
}

/// A press begun on one hold's Take it back and let go once the next hold
/// stands there takes back neither.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_press_on_take_it_back_never_ends_the_next_hold(cx: &mut gpui::TestAppContext) {
    let (mut h, mut list, button) = open_with_a_hold(cx, "browser-take-back-pressed");
    let (at, left) = (button.center(), gpui::MouseButton::Left);
    h.visual
        .simulate_mouse_down(at, left, gpui::Modifiers::none());

    list["items"][0]["holder"]["since"] = json!("2026-11-27T10:20:00Z");
    h.core.route("GET", "/api/browsers", FakeReply::ok(&list));
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    h.settle();
    let next = h.visual.debug_bounds(TAKE_BACK).expect("the next hold's");
    assert!(next.contains(&at), "{next:?} is not where the press began");
    h.visual
        .simulate_mouse_up(at, left, gpui::Modifiers::none());
    h.settle();
    let asked = h.core.requests();
    assert!(
        asked.iter().all(|asked| asked.method != "DELETE"),
        "the next hold was taken back"
    );
    h.finish();
}

/// The hold pressed on can be over before Core hears of it, and the next one
/// begun. Core is told which was meant, ends neither and says so; the one that
/// stands is shown with its own button, and nothing is sent for it.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn taking_back_a_hold_that_is_over_ends_no_other(cx: &mut gpui::TestAppContext) {
    const REFUSED: &str = "Another agent holds this browser by now.";
    let (mut h, mut list, button) = open_with_a_hold(cx, "browser-take-back-over");

    // The next agent has it before the press arrives.
    let since = list["items"][0]["holder"]["since"].clone();
    let next = "2026-11-27T10:20:00Z";
    list["items"][0]["holder"] = json!({ "agent": "editor", "since": next, "tabs": 1 });
    h.core.route("GET", "/api/browsers", FakeReply::ok(&list));
    h.core.enqueue(
        "DELETE",
        "/api/browsers/instagram/hold",
        FakeReply::refused(409, "conflict", REFUSED),
    );
    h.visual
        .simulate_click(button.center(), gpui::Modifiers::none());
    h.settle();

    let asked = h.core.requests().into_iter();
    let ended: Vec<Value> = asked
        .filter(|asked| asked.method == "DELETE")
        .map(|asked| serde_json::from_slice(&asked.body).unwrap_or_default())
        .collect();
    assert_eq!(
        ended,
        [json!({ "expected_holder_since": since })],
        "sent once, for the hold pressed on"
    );
    assert!(h.visual.debug_bounds(TAKE_BACK).is_some());
    h.window
        .read_with(&h.visual, |pane, cx| {
            let holder = pane.model.as_ref().unwrap().browsers.items[0]
                .holder
                .as_ref();
            assert_eq!(holder.map(|holder| holder.since.as_str()), Some(next));
            assert_eq!(refused(pane, "instagram", cx), Some(REFUSED));
        })
        .unwrap();
    h.finish();
}

/// The person's own use of a browser is ended on its row, which else would
/// keep it from every agent, and once: Core would end the next agent's.
#[gpui::test]
fn done_ends_the_persons_own_use_of_a_browser(cx: &mut gpui::TestAppContext) {
    let mut mine: Value = serde_json::from_str(DEFAULT_HELD_FIXTURE).unwrap();
    mine["browser"]["holder"]["agent"] = Value::Null;
    let listed = mine["browser"].clone();
    let mut h = AccessHarness::open_listed_browser(cx, "browser-done", &mine.to_string(), &listed);
    let hold = format!("{DEFAULT_PATH}/hold");
    h.core.enqueue(
        "DELETE",
        &hold,
        FakeReply::ok(json!({"revocation": "confirmed"})),
    );
    let button = "access-browser-take-back-signed-in-browser";
    let done = h
        .visual
        .debug_bounds(button)
        .expect("one's own use can be ended");
    let cursor = h.core.request_cursor();
    h.visual
        .simulate_click(done.center(), gpui::Modifiers::none());
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "DELETE",
        &hold,
        TEST_TIMEOUT,
    );
    // Core still lists the hold in the read that follows.
    h.settle();
    assert!(h.visual.debug_bounds(button).is_none());
    let since = listed["holder"]["since"].as_str().unwrap();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.take_back(DEFAULT_ID, since, cx);
            assert!(!pane.is_sending());

            let browser = &mut pane.model.as_mut().unwrap().browsers.items[0];
            let holder = browser.holder.as_mut().unwrap();
            holder.agent = Some("writer".into());
            holder.since = "2026-11-27T10:20:00Z".into();
            pane.keep_browser();
            pane.take_back(DEFAULT_ID, since, cx);
            assert!(!pane.is_sending());
        })
        .unwrap();
    h.finish();
}

/// Core can take "Add a site" and answer with a browser that has no sign-in
/// under way, so no card to open: the field closes all the same.
#[gpui::test]
fn a_site_added_without_a_sign_in_closes_its_field(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_default_browser(cx, "browser-add-site", DEFAULT_HELD_FIXTURE);
    h.core.enqueue(
        "POST",
        "/api/browser-sign-ins",
        FakeReply::raw(201, DEFAULT_HELD_FIXTURE),
    );
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.open_add_site(DEFAULT_ID, window, cx);
            pane.site_field
                .update(cx, |field, cx| field.set_value("https://example.com/", cx));
        })
        .unwrap();
    // The edit is heard before the press on Sign in.
    h.visual.run_until_parked();
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.add_site(cx))
        .unwrap();
    // Drawn before what was sent is run: Core can take three minutes.
    h.visual.update(|window, _| window.refresh());
    #[cfg(debug_assertions)]
    assert!(
        h.visual
            .debug_bounds("access-browser-add-site-opening")
            .is_some()
    );
    let sent = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        "/api/browser-sign-ins",
        TEST_TIMEOUT,
    );
    assert_eq!(sent.json()["url"], "https://example.com/");
    h.settled();
    h.window
        .read_with(&h.visual, |pane, cx| {
            assert_eq!(pane.browsing.adding_site, None);
            assert_eq!(pane.site_field.read(cx).value(), "");
            assert!(pane.browsing.is_open(DEFAULT_ID));
            assert!(pane.notice.is_none());
        })
        .unwrap();
    h.finish();
}

#[gpui::test]
fn signing_in_for_a_request_opens_its_card_and_done_keeps_it_while_refused(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = AccessHarness::open_default_browser(cx, "browser-sign-in", DEFAULT_HELD_FIXTURE);
    let request = "019a7c105c407a108b203c40d5e60002";
    let sign_in = "019a7c105c407a108b203c40d5e60006";

    h.core.enqueue(
        "POST",
        "/api/browser-sign-ins",
        FakeReply::raw(201, SIGNING_IN_FIXTURE),
    );
    h.core
        .route("GET", DEFAULT_PATH, FakeReply::raw(200, SIGNING_IN_FIXTURE));
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            let requests = pane.model.as_mut().unwrap().requests.as_mut().unwrap();
            for request in &mut requests[..2] {
                request.state = agent_interface_roster::profiles::browsers::RequestState::Pending;
            }
            pane.sign_in_request(request, cx)
        })
        .unwrap();
    // Drawn before what was sent is run: Core can take three minutes. Only the
    // request pressed says so.
    h.visual.update(|window, _| window.refresh());
    #[cfg(debug_assertions)]
    assert_eq!(
        [
            "access-request-opening-019a7c105c407a108b203c40d5e60001",
            "access-request-opening-019a7c105c407a108b203c40d5e60002",
        ]
        .map(|opening| h.visual.debug_bounds(opening).is_some()),
        [false, true]
    );
    let sent = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        "/api/browser-sign-ins",
        TEST_TIMEOUT,
    );
    assert_eq!(sent.json(), json!({ "request_id": request }));
    h.settled();
    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(pane.browsing.is_open(DEFAULT_ID));
            let detail = pane.browsing.detail.as_ref().unwrap();
            assert_eq!(
                detail.sign_in.as_ref().map(|s| s.id.as_str()),
                Some(sign_in)
            );
        })
        .unwrap();

    // Core resolves the chosen agents by name, so Done waits for a fresh
    // read of who they are: nothing is sent and the choice stays.
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.model.as_mut().unwrap().overview_fresh = false;
            pane.browsing
                .done_for(DEFAULT_ID, sign_in)
                .agents
                .push("worker".into());
            let detail = pane.browsing.detail.clone().unwrap();
            pane.complete(detail.sign_in.as_ref().unwrap(), false, cx);
            assert!(!pane.is_sending());
            let done = &pane.browsing.done[sign_in];
            assert_eq!(done.agents, ["worker"]);
            assert!(done.error.as_deref().unwrap().contains("fresh read"));
            pane.model.as_mut().unwrap().overview_fresh = true;
            pane.browsing.done_for(DEFAULT_ID, sign_in).agents.clear();
        })
        .unwrap();

    // Done refused: the card stays with Core's message, and the agent
    // chosen is sent besides the requester.
    let complete = format!("/api/browser-sign-ins/{sign_in}/complete");
    h.core.enqueue(
        "POST",
        &complete,
        FakeReply::refused(409, "sign_in_unconfirmed", "Finish signing in first."),
    );
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.browsing
                .done_for(DEFAULT_ID, sign_in)
                .agents
                .push("worker".into());
            let detail = pane.browsing.detail.clone().unwrap();
            pane.complete(detail.sign_in.as_ref().unwrap(), false, cx);
        })
        .unwrap();
    let sent = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        &complete,
        TEST_TIMEOUT,
    );
    // "All agents" is sent as the card shows it: off, as the site has it.
    assert_eq!(
        sent.json(),
        json!({ "agents": ["worker"], "allow_all_agents": false })
    );
    h.settled();
    h.window
        .read_with(&h.visual, |pane, _| {
            let done = pane
                .browsing
                .done
                .get(sign_in)
                .expect("the card keeps its choices");
            assert_eq!(done.error.as_deref(), Some("Finish signing in first."));
            assert_eq!(done.agents, ["worker"]);
            assert!(pane.notice.is_none());
        })
        .unwrap();

    // Done made, signing in again to a site every agent may use: that
    // stays, as the card shows it on. The sign-in is gone and its choices
    // with it.
    h.core
        .enqueue("POST", &complete, FakeReply::raw(200, DEFAULT_HELD_FIXTURE));
    h.core.route(
        "GET",
        DEFAULT_PATH,
        FakeReply::raw(200, DEFAULT_HELD_FIXTURE),
    );
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            let detail = pane.browsing.detail.as_mut().unwrap();
            detail.sign_in.as_mut().unwrap().host = "docs.example.org".into();
            let sign_in = detail.sign_in.clone().unwrap();
            pane.complete(&sign_in, false, cx);
        })
        .unwrap();
    let sent = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        &complete,
        TEST_TIMEOUT,
    );
    assert_eq!(
        sent.json(),
        json!({ "agents": ["worker"], "allow_all_agents": true })
    );
    h.settled();
    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(pane.browsing.done.is_empty());
            assert!(pane.browsing.detail.as_ref().unwrap().sign_in.is_none());
        })
        .unwrap();

    h.finish();
}

/// Core finds an agent replaced that the app still shows as chosen: the choice
/// loses it, the card says who, and Done goes again with who is left.
#[gpui::test]
fn done_refused_for_a_replaced_agent_names_it_and_can_be_pressed_again(
    cx: &mut gpui::TestAppContext,
) {
    let core = FakeCore::start_listing("done-replaced", &[GRANTS_REGISTRATION]);
    let held: Value = serde_json::from_str(DEFAULT_HELD_FIXTURE).unwrap();
    let mut h =
        AccessHarness::open_listed_browser_on(cx, core, SIGNING_IN_FIXTURE, &held["browser"]);
    let sign_in = "019a7c105c407a108b203c40d5e60006";
    let complete = format!("/api/browser-sign-ins/{sign_in}/complete");
    let id = |name: &str| {
        let agents = h.agents_json["items"].as_array().unwrap();
        let agent = agents.iter().find(|a| a["name"] == name).unwrap();
        agent["registration_id"].clone()
    };
    let (worker, reviewer) = (id("worker"), id("reviewer"));
    assert!(worker.is_string() && reviewer.is_string());
    let press = |h: &mut AccessHarness| {
        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                let detail = pane.browsing.detail.clone().unwrap();
                pane.complete(detail.sign_in.as_ref().unwrap(), false, cx);
            })
            .unwrap();
        let sent = drive_until_request(
            &h.core,
            &mut h.visual,
            cursor,
            "POST",
            &complete,
            TEST_TIMEOUT,
        );
        h.settled();
        sent.json()
    };

    h.core
        .enqueue("POST", &complete, registration_changed("reviewer"));
    h.window
        .update(&mut h.visual, |pane, _, _| {
            let done = pane.browsing.done_for(DEFAULT_ID, sign_in);
            done.agents = vec!["worker".into(), "reviewer".into()];
        })
        .unwrap();
    assert_eq!(
        press(&mut h)["expected_registration_ids"],
        json!({ "worker": worker, "reviewer": reviewer })
    );
    h.window
        .read_with(&h.visual, |pane, _| {
            let done = &pane.browsing.done[sign_in];
            assert_eq!(done.agents, ["worker"]);
            assert_eq!(
                done.error.as_deref(),
                Some("reviewer was replaced. Choose again and press Done.")
            );
        })
        .unwrap();

    h.core
        .enqueue("POST", &complete, FakeReply::raw(200, DEFAULT_HELD_FIXTURE));
    let sent = press(&mut h);
    assert_eq!(sent["agents"], json!(["worker"]));
    assert_eq!(
        sent["expected_registration_ids"],
        json!({ "worker": worker })
    );
    h.finish();
}

const SIGN_IN_ID: &str = "019a7c105c407a108b203c40d5e60006";

/// The card of a sign-in on the machine of the agents listed, over a Core that
/// checks who was chosen, and where Done goes.
fn open_done(cx: &mut gpui::TestAppContext, label: &str) -> (AccessHarness, String) {
    let core = FakeCore::start_listing(label, &[GRANTS_REGISTRATION]);
    let mut detail: Value = serde_json::from_str(SIGNING_IN_FIXTURE).unwrap();
    detail["browser"]["machine"] = json!("5f2c9e0d1b7a4e38");
    let listed = detail["browser"].clone();
    let h = AccessHarness::open_listed_browser_on(cx, core, &detail.to_string(), &listed);
    (h, format!("/api/browser-sign-ins/{SIGN_IN_ID}/complete"))
}

/// The registration `agents` lists the worker as.
fn registered(agents: &Value) -> String {
    let agents = agents["items"].as_array().unwrap();
    let worker = agents.iter().find(|agent| agent["name"] == "worker");
    worker.unwrap()["registration_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// From now on Core lists another agent under the worker's name.
fn register_again(h: &AccessHarness) {
    let mut again = h.agents_json.clone();
    let agents = again["items"].as_array_mut().unwrap();
    let worker = agents.iter_mut().find(|agent| agent["name"] == "worker");
    worker.unwrap()["registration_id"] = json!("reg-worker-2");
    h.core.route("GET", "/api/agents", FakeReply::ok(&again));
}

/// Read the agents in `window` until it lists the worker registered again.
fn read_again(window: WindowHandle<Pane>, visual: &mut VisualTestContext) {
    window.update(visual, |pane, _, cx| pane.read(cx)).unwrap();
    wait_until(visual, window, TEST_TIMEOUT, |pane, _| {
        let worker = pane.model.as_ref().and_then(|model| model.agent("worker"));
        worker.is_some_and(|worker| worker.registration_id.as_deref() == Some("reg-worker-2"))
    });
}

/// A press on an agent in Done's menu that ends once another has its name chooses
/// nobody. The one listed then can be chosen, and Done names it.
#[cfg(debug_assertions)]
#[gpui::test]
fn dones_menu_never_chooses_an_agent_it_did_not_show(cx: &mut gpui::TestAppContext) {
    const WORKER: &str = "access-sign-in-agent-019a7c105c407a108b203c40d5e60006-add-worker";
    let (mut h, complete) = open_done(cx, "browser-done-menu");
    h.visual.simulate_resize(gpui::size(px(1100.0), px(2400.0)));
    let open_menu = |h: &mut AccessHarness| {
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.menu = Some(Menu::SignInAgent);
                cx.notify();
            })
            .unwrap();
        draw_window(&mut h.visual);
        h.visual
            .debug_bounds(WORKER)
            .expect("the worker is offered")
    };
    let chosen = |h: &AccessHarness| {
        h.window
            .read_with(&h.visual, |pane, _| {
                let done = pane.browsing.done.get(SIGN_IN_ID);
                done.map(|done| done.agents.clone()).unwrap_or_default()
            })
            .unwrap()
    };

    let (at, left) = (open_menu(&mut h).center(), gpui::MouseButton::Left);
    h.visual
        .simulate_mouse_down(at, left, gpui::Modifiers::none());
    register_again(&h);
    read_again(h.window, &mut h.visual);
    draw_window(&mut h.visual);
    let now = h.visual.debug_bounds(WORKER).expect("the menu stays open");
    assert!(now.contains(&at), "{now:?} is not where the press began");
    h.visual
        .simulate_mouse_up(at, left, gpui::Modifiers::none());
    assert_eq!(chosen(&h), Vec::<String>::new());

    let at = open_menu(&mut h).center();
    h.visual.simulate_click(at, gpui::Modifiers::none());
    assert_eq!(chosen(&h), ["worker"]);
    h.core
        .enqueue("POST", &complete, FakeReply::raw(200, DEFAULT_HELD_FIXTURE));
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            let detail = pane.browsing.detail.clone().unwrap();
            pane.complete(detail.sign_in.as_ref().unwrap(), false, cx);
        })
        .unwrap();
    let sent = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        &complete,
        TEST_TIMEOUT,
    );
    assert_eq!(
        sent.json()["expected_registration_ids"],
        json!({ "worker": "reg-worker-2" })
    );
    h.settled();
    h.finish();
}

#[gpui::test]
fn dones_choices_drop_an_agent_registered_again_under_its_name(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_default_browser(cx, "browser-done-again", SIGNING_IN_FIXTURE);
    let sign_in = "019a7c105c407a108b203c40d5e60006";
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.browsing
                .done_for(DEFAULT_ID, sign_in)
                .agents
                .push("worker".into());
            // The worker shown is another registration than the one read next.
            let model = pane.model.as_mut().unwrap();
            let worker = model
                .overview
                .agents
                .iter_mut()
                .find(|a| a.name == "worker");
            worker.unwrap().registration_id = Some("reg-worker-old".into());
            pane.read(cx);
        })
        .unwrap();
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "GET",
        "/api/agents",
        TEST_TIMEOUT,
    );
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.browsing
            .done
            .get(sign_in)
            .is_some_and(|d| d.agents.is_empty())
    });
    h.finish();
}

#[gpui::test]
fn renewing_a_sign_in_sends_an_empty_done_and_cancel_grants_nothing(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_default_browser(cx, "browser-reauth", SIGNING_IN_FIXTURE);
    let sign_in = "019a7c105c407a108b203c40d5e60006";
    let complete = format!("/api/browser-sign-ins/{sign_in}/complete");

    h.core
        .enqueue("POST", &complete, FakeReply::raw(200, DEFAULT_HELD_FIXTURE));
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.browsing
                .done_for(DEFAULT_ID, sign_in)
                .agents
                .push("worker".into());
            let detail = pane.browsing.detail.clone().unwrap();
            pane.complete(detail.sign_in.as_ref().unwrap(), true, cx);
        })
        .unwrap();
    let sent = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        &complete,
        TEST_TIMEOUT,
    );
    assert_eq!(sent.json(), json!({}));
    h.settled();

    let cancel = format!("/api/browser-sign-ins/{sign_in}");
    h.core.enqueue("DELETE", &cancel, FakeReply::raw(204, ""));
    // The requests can't be read after Cancel: its request ends anyway.
    h.core.enqueue(
        "GET",
        "/api/browser-requests?state=open",
        FakeReply::raw(500, "{}"),
    );
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.browsing.done_for(DEFAULT_ID, sign_in);
            pane.cancel_sign_in(sign_in, cx);
        })
        .unwrap();
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "DELETE",
        &cancel,
        TEST_TIMEOUT,
    );
    // Cancel reads the requests again.
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "GET",
        "/api/browser-requests?state=open",
        TEST_TIMEOUT,
    );
    h.settled();
    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(pane.browsing.done.is_empty());
            assert!(pane.notice.is_none());
            let requests = pane.model.as_ref().unwrap().requests.as_ref().unwrap();
            assert!(
                requests
                    .iter()
                    .all(|r| r.id != "019a7c105c407a108b203c40d5e60002")
            );
        })
        .unwrap();

    h.finish();
}

#[gpui::test]
fn removing_a_sites_access_names_its_revision_and_a_stale_one_waits_for_a_read(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = AccessHarness::open_default_browser(cx, "browser-site", DEFAULT_HELD_FIXTURE);
    let site = format!("{DEFAULT_PATH}/sites/docs.example.org");

    h.core.enqueue(
        "PUT",
        &site,
        FakeReply::json(
            409,
            json!({"detail": {
                "code": "stale_revision",
                "message": "The sites changed.",
                "current_revision": 3,
                "current_sites": [],
            }}),
        ),
    );
    // The read after the refusal fails, so the sites wait for a fresh one.
    h.core.route("GET", DEFAULT_PATH, FakeReply::raw(500, ""));
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            let removed = Site {
                host: "docs.example.org".into(),
                agents: Vec::new(),
                allow_all_agents: false,
            };
            // Drawn from sites since changed: nothing is sent.
            pane.set_site(DEFAULT_ID, removed.clone(), 1, None, cx);
            assert!(!pane.is_sending());
            pane.set_site(DEFAULT_ID, removed, 2, None, cx);
        })
        .unwrap();
    let sent = drive_until_request(&h.core, &mut h.visual, cursor, "PUT", &site, TEST_TIMEOUT);
    assert_eq!(
        sent.json(),
        json!({ "agents": [], "allow_all_agents": false, "expected_revision": 2 })
    );
    h.settled();
    h.window
        .read_with(&h.visual, |pane, cx| {
            assert!(!pane.browsing.detail_fresh);
            assert!(refused(pane, DEFAULT_ID, cx).is_some());
        })
        .unwrap();

    // Declining a request sends it, and the requests are read again.
    let request = "019a7c105c407a108b203c40d5e60001";
    let decline = format!("/api/browser-requests/{request}");
    h.core.enqueue("DELETE", &decline, FakeReply::raw(204, ""));
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.decline(request, cx))
        .unwrap();
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "DELETE",
        &decline,
        TEST_TIMEOUT,
    );
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "GET",
        "/api/browser-requests?state=open",
        TEST_TIMEOUT,
    );
    h.settled();

    h.finish();
}

#[gpui::test]
fn github_oauth_hides_only_on_missing_client_setting_when_available(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_github(cx, "github-oauth-gating", FakeReply::raw(404, ""));
    h.github(|github, _| assert!(github.sign_in_off.is_none()));
    #[cfg(debug_assertions)]
    {
        // The account's options are drawn under its row, once it is open.
        let account = h.visual.debug_bounds("access-github-row-account").unwrap();
        h.visual
            .simulate_click(account.center(), gpui::Modifiers::none());
        draw_window(&mut h.visual);
        assert!(h.visual.debug_bounds("access-github-token-paste").is_some());
        assert!(h.visual.debug_bounds("access-github-sign-in").is_some());
    }

    // Wrong code with the same setting, or unrelated setting with unavailable, does not hide OAuth.
    for reply in [
        FakeReply::raw(
            503,
            r#"{"detail":{"code":"internal","message":"Transient.","setting":"github.oauth_client_id"}}"#,
        ),
        FakeReply::raw(
            503,
            r#"{"detail":{"code":"unavailable","message":"Other setting.","setting":"other.key"}}"#,
        ),
    ] {
        h.core.enqueue("POST", "/api/github/sign-in", reply);
        h.github(|github, cx| github.sign_in(false, cx));
        h.wait_github(|github| github.sign_in_note.is_some());
        h.github(|github, _| assert!(github.sign_in_off.is_none()));
        #[cfg(debug_assertions)]
        assert!(h.visual.debug_bounds("access-github-sign-in").is_some());
    }

    // Confirmed unavailable + github.oauth_client_id hides OAuth while keeping Paste a token.
    // On Core 0.5.9, missing github.oauth_client_id also makes the follow-up identity read
    // report sign_in_available = false; drain the previous read before switching the route.
    h.wait_github(|github| !github.reading());
    let mut unavailable_identity: Value = serde_json::from_str(GITHUB_IDENTITY_FIXTURE).unwrap();
    unavailable_identity["sign_in_available"] = json!(false);
    h.core.route(
        "GET",
        "/api/github/identity",
        FakeReply::ok(unavailable_identity),
    );
    h.core.enqueue(
        "POST",
        "/api/github/sign-in",
        FakeReply::raw(503, github_fixture!("github-signin-client-missing.json")),
    );
    h.github(|github, cx| github.sign_in(false, cx));
    h.wait_github(|github| {
        !github.reading()
            && github
                .read
                .as_ref()
                .and_then(|read| read.identity.as_ref())
                .is_some_and(|identity| identity.sign_in_available == Some(false))
    });
    h.github(|github, _| assert!(github.sign_in_off.is_some()));
    #[cfg(debug_assertions)]
    {
        assert!(h.visual.debug_bounds("access-github-token-paste").is_some());
        assert!(h.visual.debug_bounds("access-github-sign-in").is_none());
    }

    // Leaving and revisiting clears the session refusal so OAuth is not hidden forever.
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.show(Shown::Agents, window, cx)
        })
        .unwrap();
    h.github(|github, _| assert!(github.sign_in_off.is_none()));
    h.finish();
}

#[gpui::test]
fn github_pat_autofill_requires_visible_active_focused_empty_form_and_paste_replaces(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = AccessHarness::open_github(cx, "github-pat-autofill", FakeReply::raw(404, ""));
    let pat_path = "/api/github/identity/pat";
    let first_pat = "ghp_1234567890abcdef";
    let second_pat = "github_pat_11AABBCCDD_EEFF0011";
    let activate = |h: &mut AccessHarness| {
        h.window
            .update(&mut h.visual, |_, window, _| window.activate_window())
            .unwrap();
        h.visual.run_until_parked();
    };
    let focus_token = |h: &mut AccessHarness| {
        h.github_in(|github, window, cx| {
            let focus = github
                .token_form
                .as_ref()
                .unwrap()
                .value
                .read(cx)
                .focus
                .clone();
            window.focus(&focus, cx);
        });
    };
    let assert_empty = |h: &mut AccessHarness| {
        h.github(|github, cx| {
            assert!(
                github
                    .token_form
                    .as_ref()
                    .unwrap()
                    .value
                    .read(cx)
                    .is_empty()
            );
        });
    };

    assert_eq!(
        github::github_pat_candidate(&format!("  {first_pat}\n")),
        Some(first_pat)
    );
    assert_eq!(github::github_pat_candidate(second_pat), Some(second_pat));
    assert_eq!(github::github_pat_candidate("not a token"), None);
    assert_eq!(github::github_pat_candidate("ghp_"), None);
    assert_eq!(github::github_pat_candidate("ghp_1234 extra"), None);

    // 1. Active visible window: opening PAT form with a token on clipboard fills immediately
    //    and never submits without Save.
    activate(&mut h);
    h.github_in(|github, window, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(first_pat.into()));
        github.open_token(window, cx);
        let field = github.token_form.as_ref().unwrap().value.read(cx);
        assert!(!field.is_empty() && field.is_autofilled());
        github.close_forms(window, cx);
    });

    // 2. Inactive window: opening PAT form does not read clipboard.
    h.visual.deactivate_window();
    h.github_in(|github, window, cx| github.open_token(window, cx));
    h.visual.run_until_parked();
    assert_empty(&mut h);

    // 3. Hidden pane, unfocused field, or blocked view with retained focus do not read clipboard.
    h.visible.set(false);
    activate(&mut h);
    assert_empty(&mut h);

    h.visible.set(true);
    h.visual.deactivate_window();
    h.github_in(|_, window, cx| window.blur(cx));
    activate(&mut h);
    assert_empty(&mut h);

    h.visual.deactivate_window();
    focus_token(&mut h);
    h.github(|github, _| {
        github.read.as_mut().unwrap().blocked = Some(
            serde_json::from_value(json!({"code": "forbidden", "reason": "home_only"})).unwrap(),
        );
    });
    activate(&mut h);
    assert_empty(&mut h);
    h.github(|github, _| github.read.as_mut().unwrap().blocked = None);

    // 4. Clicking "Create token on GitHub" after blur restores focus to Masked,
    //    and after window occlusion (Hidden -> Visible) activation before pane.wake
    //    does not fill on stale identity; once wake refreshes the same credential,
    //    the retained empty form autofills without submitting.
    h.github_in(|_, window, cx| window.blur(cx));
    #[cfg(debug_assertions)]
    {
        h.visual.simulate_resize(gpui::size(px(900.0), px(1200.0)));
        draw_window(&mut h.visual);
        let create = h
            .visual
            .debug_bounds("access-github-token-create")
            .expect("create token button visible");
        h.visual
            .simulate_click(create.center(), gpui::Modifiers::none());
        h.github_in(|github, window, cx| {
            assert!(
                github
                    .token_form
                    .as_ref()
                    .unwrap()
                    .value
                    .read(cx)
                    .focus
                    .is_focused(window)
            );
        });
    }
    #[cfg(not(debug_assertions))]
    focus_token(&mut h);
    h.visual
        .simulate_visibility_change(gpui::WindowVisibility::Hidden);
    h.visible.set(false);
    h.visual.deactivate_window();
    h.visual
        .simulate_visibility_change(gpui::WindowVisibility::Visible);
    h.visible.set(true);
    activate(&mut h);
    assert_empty(&mut h);
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.wake(cx))
        .unwrap();
    h.wait_github(|github| github.read.is_some());
    h.github(|github, cx| {
        let field = github.token_form.as_ref().unwrap().value.read(cx);
        assert!(!field.is_empty() && field.is_autofilled());
    });
    assert!(
        !h.core
            .requests()
            .iter()
            .any(|request| request.method == "PUT" && request.path == pat_path)
    );

    // 5. Manual paste over an autofilled token replaces it instead of appending;
    //    Save sends only the replacement, and reactivation after a failed Save
    //    does not repopulate the emptied field.
    h.github_in(|_, _, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(second_pat.into()));
    });
    h.visual.simulate_keystrokes("secondary-v");
    draw_window(&mut h.visual);
    h.core.enqueue("PUT", pat_path, FakeReply::raw(500, ""));
    let cursor = h.core.request_cursor();
    h.github_in(|github, window, cx| {
        let field = github.token_form.as_ref().unwrap().value.read(cx);
        assert!(!field.is_autofilled());
        github.save_token(window, cx);
    });
    let req = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "PUT",
        pat_path,
        TEST_TIMEOUT,
    );
    assert_eq!(req.json(), json!({"value": second_pat}));
    h.wait_github(|github| !github.reading());
    h.visual.deactivate_window();
    focus_token(&mut h);
    activate(&mut h);
    assert_empty(&mut h);

    // 6. An entered secret is never retained across hide/wake.
    h.visual.simulate_keystrokes("t y p e d");
    h.visible.set(false);
    h.visible.set(true);
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.wake(cx))
        .unwrap();
    h.github(|github, _| assert!(github.token_form.is_none()));

    // 7. A retained empty awaiting-read form is dropped on wake if the stored
    //    credential changed while hidden.
    h.wait_github(|github| github.read.is_some());
    h.visual.deactivate_window();
    h.github_in(|github, window, cx| github.open_token(window, cx));
    h.visual
        .simulate_visibility_change(gpui::WindowVisibility::Hidden);
    h.visible.set(false);
    let mut changed: Value = serde_json::from_str(GITHUB_IDENTITY_FIXTURE).unwrap();
    changed["personal_token_stored"] = json!(true);
    changed["pat"] = json!({"present": true, "set_at": "2026-12-19T14:00:00Z"});
    h.core
        .route("GET", "/api/github/identity", FakeReply::ok(&changed));
    h.visual
        .simulate_visibility_change(gpui::WindowVisibility::Visible);
    h.visible.set(true);
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.wake(cx))
        .unwrap();
    h.wait_github(|github| github.read.is_some());
    h.github(|github, _| assert!(github.token_form.is_none()));
    h.finish();
}

/// When an overview drops a known grant status to unknown, only the selected
/// agent is re-read once; staying unknown does not loop, and unselected agents
/// are not refetched.
#[gpui::test]
fn a_known_grant_turning_unknown_rereads_only_the_selected_agent_once(
    cx: &mut gpui::TestAppContext,
) {
    let mut harness =
        AccessHarness::open_with(cx, "access-unknown-reread", BROWSERS_FIXTURE, |a| {
            let grant = a["items"][0]["execution_access"]["grants"][0].clone();
            a["items"][1]["execution_access"]["grants"] = json!([grant]);
        });
    let grant_id = "019c0000000070008000000000000001";
    harness.agents_json["items"][0]["execution_access"]["grants"][0]["status"] = json!("unknown");
    harness.agents_json["items"][1]["execution_access"]["grants"][0]["status"] = json!("unknown");
    harness.worker_access["execution_access"]["grants"][0]["status"] = json!("unknown");
    harness
        .core
        .route("GET", "/api/agents", FakeReply::ok(&harness.agents_json));
    // First detail read fails (500): no immediate retry, retried on next overview.
    harness
        .core
        .route("GET", "/api/agents/worker/access", FakeReply::raw(500, ""));

    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    drive_until_request(
        &harness.core,
        &mut harness.visual,
        cursor,
        "GET",
        "/api/agents/worker/access",
        TEST_TIMEOUT,
    );
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| !pane.is_reading() && pane.records_reading.is_empty(),
    );
    assert!(
        !harness.core.requests()[cursor..]
            .iter()
            .any(|request| request.path == "/api/agents/reviewer/access")
    );
    assert!(
        !harness
            .window
            .read_with(&harness.visual, |pane, _| {
                pane.is_grant_changeable("worker", grant_id)
            })
            .unwrap()
    );

    // Next overview retries the failed detail read; once it succeeds (even
    // still unknown), the grant stays locked and later overviews stop retrying.
    harness.core.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&harness.worker_access),
    );
    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    drive_until_request(
        &harness.core,
        &mut harness.visual,
        cursor,
        "GET",
        "/api/agents/worker/access",
        TEST_TIMEOUT,
    );
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| !pane.is_reading() && pane.records_reading.is_empty(),
    );
    assert!(
        !harness
            .window
            .read_with(&harness.visual, |pane, _| {
                pane.is_grant_changeable("worker", grant_id)
            })
            .unwrap()
    );

    // Staying unknown after a successful detail read does not trigger another reread.
    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    drive_until_request(
        &harness.core,
        &mut harness.visual,
        cursor,
        "GET",
        "/api/agents",
        TEST_TIMEOUT,
    );
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| !pane.is_reading() && pane.records_reading.is_empty(),
    );
    assert!(
        !harness.core.requests()[cursor..]
            .iter()
            .any(|request| request.path == "/api/agents/worker/access")
    );
    harness.finish();
}

#[test]
fn restart_classify_and_labels_enforce_revocation_unknown_stopped_absent_and_validation() {
    use agent_interface_roster::profiles::access::{Agent, PendingChange};

    const RUNNING: &str = include_str!(
        "../../../../../roster/src/profiles/access/fixtures/agent-access-restart-context.json"
    );
    const STOPPED: &str = include_str!(
        "../../../../../roster/src/profiles/access/fixtures/agent-access-restart-stopped.json"
    );
    const UNKNOWN: &str = include_str!(
        "../../../../../roster/src/profiles/access/fixtures/agent-access-restart-unknown.json"
    );

    let make_agent = |raw: &str, reg: Option<&str>| -> Agent {
        let access: AgentAccess = serde_json::from_str(raw).unwrap();
        Agent {
            name: access.name.clone(),
            registration_id: reg.map(str::to_owned),
            access,
            ..Agent::default()
        }
    };

    // Identifiable running launch with pending changes and no revocation -> Choices.
    let running = make_agent(RUNNING, Some("019c0000000070008000000000000101"));
    // Its file grant is listed with the folders, and not under Other.
    let summary =
        |fold, agent: &Agent| agents::fold_summary(fold, agent, &model::Model::default(), false);
    let folders = summary(agents::Fold::Folders, &running).unwrap();
    assert_eq!(folders.value, "/home/user/keys/service.json");
    assert_eq!(
        folders.note,
        Some(("read, next launch".into(), agents::Summary::Warm))
    );
    assert_eq!(summary(agents::Fold::Other, &running), None);
    let mut unrecognized = running.clone();
    unrecognized.access.execution_access.grants[0].grant = Grant::Unknown;
    let other = summary(agents::Fold::Other, &unrecognized).unwrap();
    assert_eq!(other.value, "1 grant this version can't change");
    assert_eq!(other.tone, agents::Summary::Quiet);
    assert_eq!(
        restart::classify(&running, None, false, false),
        restart::CardKind::Choices
    );
    // Held refreshing after stale/lost/terminal outcome -> Refreshing until fresh detail read.
    assert_eq!(
        restart::classify(&running, None, true, false),
        restart::CardKind::Refreshing
    );

    // Mismatched registration or revision -> ContextInvalid (never offers choices).
    let wrong_reg = make_agent(RUNNING, Some("019c0000000070008000000000000999"));
    assert_eq!(
        restart::classify(&wrong_reg, None, false, false),
        restart::CardKind::ContextInvalid
    );
    let mut wrong_rev_json: Value = serde_json::from_str(RUNNING).unwrap();
    wrong_rev_json["restart_context"]["access_revision"] = json!(8);
    let wrong_rev = make_agent(
        &wrong_rev_json.to_string(),
        Some("019c0000000070008000000000000101"),
    );
    assert_eq!(
        restart::classify(&wrong_rev, None, false, false),
        restart::CardKind::ContextInvalid
    );

    // Revocation pending (via restart_context, pending_revocation hold, OR grant status)
    // hides ALL 3 choices and outranks refreshing even with no RevocationPending grant.
    let mut revoking_json: Value = serde_json::from_str(RUNNING).unwrap();
    revoking_json["restart_context"]["revocation_pending"] = json!(true);
    let revoking = make_agent(
        &revoking_json.to_string(),
        Some("019c0000000070008000000000000101"),
    );
    assert_eq!(
        restart::classify(&revoking, None, false, false),
        restart::CardKind::RevocationPending
    );
    assert_eq!(
        restart::classify(&revoking, None, true, false),
        restart::CardKind::RevocationPending
    );
    assert_eq!(
        restart::classify(&running, None, true, true),
        restart::CardKind::RevocationPending
    );
    let mut revoking_grant = running.clone();
    revoking_grant.access.execution_access.grants[0].status = GrantStatus::RevocationPending;
    assert_eq!(
        restart::classify(&revoking_grant, None, false, false),
        restart::CardKind::RevocationPending
    );

    // Stopped with no pending changes -> Hidden; stopped with pending changes -> StoppedWithPending.
    let stopped = make_agent(STOPPED, Some("019c0000000070008000000000000102"));
    assert_eq!(
        restart::classify(&stopped, None, false, false),
        restart::CardKind::Hidden
    );
    let mut stopped_pending_json: Value = serde_json::from_str(STOPPED).unwrap();
    stopped_pending_json["restart_context"]["pending_changes"] = json!([{"kind": "mode"}]);
    let stopped_pending = make_agent(
        &stopped_pending_json.to_string(),
        Some("019c0000000070008000000000000102"),
    );
    assert_eq!(
        restart::classify(&stopped_pending, None, false, false),
        restart::CardKind::StoppedWithPending
    );

    // Unknown launch state -> LaunchUnknown; Running without launch_id fails guard -> ContextInvalid.
    let unknown = make_agent(UNKNOWN, Some("019c0000000070008000000000000102"));
    assert_eq!(
        restart::classify(&unknown, None, false, false),
        restart::CardKind::LaunchUnknown
    );
    let mut no_launch_id: Value = serde_json::from_str(RUNNING).unwrap();
    no_launch_id["restart_context"]["launch_id"] = Value::Null;
    let unidentifiable = make_agent(
        &no_launch_id.to_string(),
        Some("019c0000000070008000000000000101"),
    );
    assert_eq!(
        restart::classify(&unidentifiable, None, false, false),
        restart::CardKind::ContextInvalid
    );

    // Absent restart_context -> Hidden.
    let mut legacy_json: Value = serde_json::from_str(RUNNING).unwrap();
    legacy_json
        .as_object_mut()
        .unwrap()
        .remove("restart_context");
    let legacy = make_agent(
        &legacy_json.to_string(),
        Some("019c0000000070008000000000000101"),
    );
    assert_eq!(
        restart::classify(&legacy, None, false, false),
        restart::CardKind::Hidden
    );

    // Pending change labels resolve grant names and keep unknown kinds visible in plain words.
    assert_eq!(
        restart::pending_change_label(&PendingChange::SkipPrompts, &running.access),
        "Skip prompts will turn on"
    );
    assert_eq!(
        restart::pending_change_label(
            &PendingChange::Folder {
                grant_id: Some("019c0000000070008000000000000099".into()),
            },
            &running.access
        ),
        "File /home/user/keys/service.json"
    );
    assert_eq!(
        restart::pending_change_label(
            &PendingChange::Unknown {
                kind: "custom_policy".into(),
                grant_id: None,
            },
            &running.access
        ),
        "Pending change: custom_policy"
    );
}

#[test]
fn runs_summary_distinguishes_live_next_start_reverse_unknown_stopped_and_mode_pending() {
    use agent_interface_roster::profiles::access::Agent;

    const RUNNING: &str = include_str!(
        "../../../../../roster/src/profiles/access/fixtures/agent-access-restart-context.json"
    );
    const STOPPED: &str = include_str!(
        "../../../../../roster/src/profiles/access/fixtures/agent-access-restart-stopped.json"
    );
    const UNKNOWN: &str = include_str!(
        "../../../../../roster/src/profiles/access/fixtures/agent-access-restart-unknown.json"
    );

    let agent_from = |val: &Value| -> Agent {
        let access: AgentAccess = serde_json::from_value(val.clone()).unwrap();
        Agent {
            name: access.name.clone(),
            registration_id: Some("019c0000000070008000000000000101".into()),
            access,
            ..Agent::default()
        }
    };
    // The row's value and its note in one line.
    let words = |said: agents::Said| match said.note {
        Some((note, _)) => format!("{} · {note}", said.value),
        None => said.value,
    };

    // Actual running fixture: live_unsandboxed_skip_prompts=false, saved=true, pending=true.
    let running_val: Value = serde_json::from_str(RUNNING).unwrap();
    let running = agent_from(&running_val);
    let summary = words(agents::runs_summary(&running, false));
    assert_eq!(
        summary,
        "Unsandboxed · asks now, skips prompts on next start"
    );
    assert_eq!(
        agents::confinement_mode_copy(&running, false),
        ("Mode", "Runs without OS confinement.".into())
    );
    assert!(
        agents::skip_prompts_state_note(&running.access, false)
            .is_some_and(|n| n.contains("Still asks") && n.contains("will turn on"))
    );

    // Reverse: live_unsandboxed_skip_prompts=true, saved=false, pending=true.
    let mut reverse_val = running_val.clone();
    reverse_val["unsandboxed_skip_prompts"] = json!(false);
    reverse_val["live_unsandboxed_skip_prompts"] = json!(true);
    reverse_val["skip_prompts_pending_until_restart"] = json!(true);
    let reverse = agent_from(&reverse_val);
    let summary = words(agents::runs_summary(&reverse, false));
    assert_eq!(
        summary,
        "Unsandboxed · runs commands without asking now, asks on next start"
    );
    assert!(
        agents::skip_prompts_state_note(&reverse.access, false)
            .is_some_and(|n| n.contains("without asking") && n.contains("will turn off"))
    );

    // Cleared restart_context (even when live skip-prompts fields remain) fails closed as unknown.
    let mut cleared_ctx = reverse_val.clone();
    cleared_ctx
        .as_object_mut()
        .unwrap()
        .remove("restart_context");
    let cleared_agent = agent_from(&cleared_ctx);
    assert_eq!(
        words(agents::runs_summary(&cleared_agent, false)),
        "Unsandboxed · asks on next start, live state unknown"
    );
    assert_eq!(
        words(agents::runs_summary(&cleared_agent, true)),
        "Unsandboxed · asks on next start, live state unknown"
    );
    assert_eq!(
        agents::confinement_mode_copy(&cleared_agent, false),
        (
            "Next start",
            "From its next start, runs without OS confinement.".into()
        )
    );
    assert_eq!(
        agents::skip_prompts_state_note(&cleared_agent.access, false),
        Some("Whether the running launch has this setting is not known.")
    );

    // Unknown launch fixture: explicitly unknown, confinement uses Next start phrasing.
    let unknown_val: Value = serde_json::from_str(UNKNOWN).unwrap();
    let unknown = agent_from(&unknown_val);
    let said = agents::runs_summary(&unknown, false);
    // What is not known is said apart, and only it in the warning colour.
    assert_eq!(said.tone, agents::Summary::Plain);
    assert_eq!(said.note.clone().unwrap().1, agents::Summary::Warm);
    assert!(words(said).contains("live state unknown"));
    let (label, desc) = agents::confinement_mode_copy(&unknown, false);
    assert_eq!(label, "Next start");
    assert!(desc.starts_with("From its next start"));
    assert!(
        agents::skip_prompts_state_note(&unknown.access, false)
            .is_some_and(|n| n.contains("not known"))
    );

    // Stopped fixture: labelled as next start.
    let stopped_val: Value = serde_json::from_str(STOPPED).unwrap();
    let stopped = agent_from(&stopped_val);
    let summary = words(agents::runs_summary(&stopped, false));
    assert_eq!(summary, "Sandboxed · next start");
    assert_eq!(agents::mode_state_note(&stopped.access, false), None);
    let (label, desc) = agents::confinement_mode_copy(&stopped, false);
    assert_eq!(label, "Next start");
    assert!(desc.starts_with("From its next start"));

    // Null mode_pending_until_restart and unknown/null live_mode use Next start phrasing.
    let mut null_mode_pending = running_val.clone();
    null_mode_pending["mode_pending_until_restart"] = Value::Null;
    let null_mode = agent_from(&null_mode_pending);
    let summary = words(agents::runs_summary(&null_mode, false));
    assert!(summary.contains("live mode unknown"));
    assert_eq!(
        agents::confinement_mode_copy(&null_mode, false).0,
        "Next start"
    );

    let mut null_live_mode = running_val.clone();
    null_live_mode["live_mode"] = Value::Null;
    let unknown_live = agent_from(&null_live_mode);
    assert_eq!(
        agents::confinement_mode_copy(&unknown_live, false).0,
        "Next start"
    );

    // Sandboxed -> Unsandboxed pending switch: live_mode=sandboxed, top-level & context mode=unsandboxed.
    let mut mode_switch_val = running_val.clone();
    mode_switch_val["live_mode"] = json!("sandboxed");
    mode_switch_val["mode"] = json!("unsandboxed");
    mode_switch_val["mode_pending_until_restart"] = json!(true);
    mode_switch_val["restart_context"]["mode"] = json!("unsandboxed");
    mode_switch_val["restart_context"]["pending_changes"] = json!([{"kind": "mode"}]);
    let mode_switch = agent_from(&mode_switch_val);
    let summary = words(agents::runs_summary(&mode_switch, false));
    assert_eq!(summary, "Running sandboxed, unsandboxed from next start");
    assert_eq!(
        agents::mode_state_note(&mode_switch.access, false).as_deref(),
        Some("Running sandboxed, unsandboxed from next start.")
    );
    assert_eq!(
        agents::confinement_mode_copy(&mode_switch, false).0,
        "Next start"
    );
    assert_eq!(
        restart::classify(&mode_switch, None, false, false),
        restart::CardKind::Choices
    );
    // While refreshing, even a pending mode switch fails closed to unknown.
    assert_eq!(
        words(agents::runs_summary(&mode_switch, true)),
        "Unsandboxed · skips prompts on next start, live state unknown"
    );
    assert_eq!(
        agents::mode_state_note(&mode_switch.access, true).as_deref(),
        Some("Whether the running launch has this mode is not known.")
    );
    // Removing restart_context from a pending mode switch also fails closed to unknown.
    let mut mode_switch_no_ctx_val = mode_switch_val.clone();
    mode_switch_no_ctx_val
        .as_object_mut()
        .unwrap()
        .remove("restart_context");
    let mode_switch_no_ctx = agent_from(&mode_switch_no_ctx_val);
    assert_eq!(
        words(agents::runs_summary(&mode_switch_no_ctx, false)),
        "Unsandboxed · skips prompts on next start, live state unknown"
    );
    assert_eq!(
        agents::mode_state_note(&mode_switch_no_ctx.access, false).as_deref(),
        Some("Whether the running launch has this mode is not known.")
    );

    // Record omitting restart_context and live skip fields fails closed as unknown
    // whether refreshing is false or true.
    let mut missing_ctx_val = running_val;
    let missing_ctx_obj = missing_ctx_val.as_object_mut().unwrap();
    missing_ctx_obj.remove("restart_context");
    missing_ctx_obj.remove("live_unsandboxed_skip_prompts");
    missing_ctx_obj.remove("skip_prompts_pending_until_restart");
    let missing_ctx = agent_from(&missing_ctx_val);
    assert_eq!(
        words(agents::runs_summary(&missing_ctx, false)),
        "Unsandboxed · skips prompts on next start, live state unknown"
    );
    assert_eq!(
        agents::confinement_mode_copy(&missing_ctx, false),
        (
            "Next start",
            "From its next start, runs without OS confinement.".into()
        )
    );
    assert_eq!(
        agents::skip_prompts_state_note(&missing_ctx.access, false),
        Some("Whether the running launch has this setting is not known.")
    );
    assert_eq!(
        words(agents::runs_summary(&missing_ctx, true)),
        "Unsandboxed · skips prompts on next start, live state unknown"
    );
}

const RESTART_REG_ID: &str = "019c0000000070008000000000000101";

fn worker_access_with_restart_context() -> Value {
    let mut val: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/access/fixtures/agent-access-restart-context.json"
    ))
    .unwrap();
    val["name"] = json!("worker");
    val["consequences"] = Value::Object(all_consequences());
    val
}

fn open_restart_harness(
    cx: &mut gpui::TestAppContext,
    label: &str,
    detail: &Value,
) -> AccessHarness {
    let mut harness = AccessHarness::open_with(cx, label, BROWSERS_FIXTURE, |agents| {
        list_as(&mut agents["items"][0], detail);
    });
    harness
        .core
        .route("GET", "/api/agents/worker/access", FakeReply::ok(detail));
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.read_record("worker".into(), cx);
        })
        .unwrap();
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| {
            pane.records_reading.is_empty()
                && pane
                    .model
                    .as_ref()
                    .and_then(|m| m.agent("worker"))
                    .is_some_and(|a| a.access.restart_context.is_some())
        },
    );
    harness
}

/// The header offers Restart to apply only while saved changes wait, and it
/// opens the restart card's own confirmation in its place.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn restart_to_apply_shows_while_changes_wait_and_opens_the_confirmation(
    cx: &mut gpui::TestAppContext,
) {
    const APPLY: &str = "access-restart-apply";
    let due = worker_access_with_restart_context();
    let mut settled = due.clone();
    settled["restart_context"]["pending_changes"] = json!([]);
    let mut h = open_restart_harness(cx, "restart-apply", &settled);
    h.visual.simulate_resize(gpui::size(px(1100.0), px(1600.0)));
    h.settle();
    assert!(!h.drawn(APPLY));
    h.core.route("GET", extras::RECORD, FakeReply::ok(&due));
    h.read_worker();
    assert!(h.drawn(APPLY));
    h.click(APPLY);
    h.settle();
    let confirming = h
        .window
        .read_with(&h.visual, |pane, _| pane.restart.confirming.is_some());
    assert!(confirming.unwrap());
    assert!(!h.drawn(APPLY));

    h.finish();
}

#[gpui::test]
fn restart_choices_apply_next_ask_and_registration_changed_and_unknown_ask(
    cx: &mut gpui::TestAppContext,
) {
    let detail = worker_access_with_restart_context();
    let mut harness = open_restart_harness(cx, "restart-ask", &detail);
    harness.settle();

    // Choice 1: Apply on next restart sends zero requests.
    let held = harness.hold_roster();
    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.apply_on_next_restart("worker", Some(RESTART_REG_ID), cx);
        })
        .unwrap();
    assert_eq!(harness.core.requests()[cursor..].len(), 0);
    held.release();
    assert!(
        harness
            .window
            .read_with(&harness.visual, |pane, _| matches!(
                pane.restart.operations.get("worker").map(|op| &op.status),
                Some(restart::Status::ApplyOnNextRestart)
            ))
            .unwrap()
    );

    // Choice 2: Ask agent to restart -> POST /api/messages with expected_registration_id (no from_entity) -> Asked.
    harness.core.enqueue(
        "POST",
        "/api/messages",
        FakeReply::ok(json!({
            "ok": false,
            "queued": true,
            "outcome": "agent_working",
            "detail": "Queued for worker"
        })),
    );
    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.ask_agent_to_restart("worker", Some(RESTART_REG_ID), cx);
        })
        .unwrap();
    let req = drive_until_request(
        &harness.core,
        &mut harness.visual,
        cursor,
        "POST",
        "/api/messages",
        TEST_TIMEOUT,
    );
    let posted = req.json();
    assert_eq!(posted["target_session"], json!("worker"));
    assert_eq!(posted["expected_registration_id"], json!(RESTART_REG_ID));
    assert_eq!(posted["priority"], json!(false));
    assert!(posted.get("from_entity").is_none());
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| {
            matches!(
                pane.restart.operations.get("worker").map(|op| &op.status),
                Some(restart::Status::Asked(detail)) if detail == "Queued for worker"
            )
        },
    );

    // 409 registration_changed -> distinct plain message ("Nothing was delivered") and triggers refresh.
    harness.core.enqueue(
        "POST",
        "/api/messages",
        FakeReply::raw(
            409,
            include_str!(
                "../../../../../roster/src/profiles/access/fixtures/error-tell-registration-changed.json"
            ),
        ),
    );
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.ask_agent_to_restart("worker", Some(RESTART_REG_ID), cx);
        })
        .unwrap();
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| {
            pane.records_reading.is_empty()
                && matches!(
                    pane.restart.operations.get("worker").map(|op| &op.status),
                    Some(restart::Status::RegistrationChanged(msg)) if msg.contains("Nothing was delivered")
                )
        },
    );

    // 500 -> AskUnknown ("may have arrived"), no auto-retry.
    harness
        .core
        .enqueue("POST", "/api/messages", FakeReply::raw(500, "{}"));
    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.ask_agent_to_restart("worker", Some(RESTART_REG_ID), cx);
        })
        .unwrap();
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| {
            matches!(
                pane.restart.operations.get("worker").map(|op| &op.status),
                Some(restart::Status::AskUnknown(msg)) if msg.contains("may have arrived")
            )
        },
    );
    assert_eq!(
        harness.core.requests()[cursor..]
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/api/messages")
            .count(),
        1
    );
    harness.finish();
}

#[gpui::test]
fn restart_now_validates_reason_handles_stale_409_lost_answer_and_drops_on_selection_change(
    cx: &mut gpui::TestAppContext,
) {
    let detail = worker_access_with_restart_context();
    let mut harness = open_restart_harness(cx, "restart-now", &detail);

    // Empty and >500 char reasons preserve typed text with zero POSTs.
    // Separate typing and confirming into distinct GPUI updates so queued Changed events settle first.
    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, window, cx| {
            pane.open_restart_now("worker", Some(RESTART_REG_ID), window, cx);
        })
        .unwrap();
    harness.visual.run_until_parked();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.confirm_restart_now(cx);
        })
        .unwrap();
    assert!(
        harness
            .window
            .read_with(&harness.visual, |pane, _| {
                pane.restart
                    .confirming
                    .as_ref()
                    .and_then(|c| c.error.as_deref())
                    .is_some_and(|e| e.contains("1 to 500"))
            })
            .unwrap()
    );
    let too_long = "é".repeat(501);
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            let field = pane.restart.confirming.as_ref().unwrap().reason.clone();
            field.update(cx, |f, cx| f.set_value(&too_long, cx));
        })
        .unwrap();
    harness.visual.run_until_parked();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.confirm_restart_now(cx);
        })
        .unwrap();
    assert!(
        harness
            .window
            .read_with(&harness.visual, |pane, cx| {
                let c = pane.restart.confirming.as_ref().unwrap();
                c.reason.read(cx).value() == too_long
                    && c.error.as_deref().is_some_and(|e| e.contains("500"))
            })
            .unwrap()
    );
    assert!(
        !harness.core.requests()[cursor..]
            .iter()
            .any(|r| r.method == "POST" && r.path == "/api/agents/worker/restart")
    );

    // 422 refusal preserves typed reason and sends no fallback POST.
    harness.core.enqueue(
        "POST",
        "/api/agents/worker/restart",
        FakeReply::raw(
            422,
            r#"{"detail":{"code":"invalid_request","message":"reason rejected by Core"}}"#,
        ),
    );
    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            let field = pane.restart.confirming.as_ref().unwrap().reason.clone();
            field.update(cx, |f, cx| f.set_value("Apply pending secret", cx));
        })
        .unwrap();
    harness.visual.run_until_parked();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.confirm_restart_now(cx);
        })
        .unwrap();
    drive_until_request(
        &harness.core,
        &mut harness.visual,
        cursor,
        "POST",
        "/api/agents/worker/restart",
        TEST_TIMEOUT,
    );
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, cx| {
            pane.restart.confirming.as_ref().is_some_and(|c| {
                !c.sending
                    && c.reason.read(cx).value() == "Apply pending secret"
                    && c.error.as_deref() == Some("reason rejected by Core")
            })
        },
    );
    assert_eq!(
        harness.core.requests()[cursor..]
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/api/agents/worker/restart")
            .count(),
        1
    );

    // Selection change drops open confirmation draft & reason.
    harness
        .window
        .update(&mut harness.visual, |pane, window, cx| {
            pane.select_agent("reviewer".into(), window, cx);
        })
        .unwrap();
    assert!(
        harness
            .window
            .read_with(&harness.visual, |pane, _| pane.restart.confirming.is_none())
            .unwrap()
    );

    // Select worker again, hit 409 stale_restart_context -> closes confirmation, refreshes access, no auto-resend.
    harness
        .window
        .update(&mut harness.visual, |pane, window, cx| {
            pane.select_agent("worker".into(), window, cx);
        })
        .unwrap();
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| {
            pane.records_reading.is_empty()
                && pane
                    .model
                    .as_ref()
                    .and_then(|m| m.agent("worker"))
                    .is_some_and(|a| a.access.restart_context.is_some())
        },
    );
    harness.core.enqueue(
        "POST",
        "/api/agents/worker/restart",
        FakeReply::raw(
            409,
            include_str!(
                "../../../../../roster/src/profiles/access/fixtures/error-restart-stale-context.json"
            ),
        ),
    );
    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, window, cx| {
            pane.open_restart_now("worker", Some(RESTART_REG_ID), window, cx);
            let field = pane.restart.confirming.as_ref().unwrap().reason.clone();
            field.update(cx, |f, cx| f.set_value("Apply pending secret", cx));
        })
        .unwrap();
    harness.visual.run_until_parked();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.confirm_restart_now(cx);
        })
        .unwrap();
    drive_until_request(
        &harness.core,
        &mut harness.visual,
        cursor,
        "GET",
        "/api/agents/worker/access",
        TEST_TIMEOUT,
    );
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| {
            pane.records_reading.is_empty()
                && pane.restart.confirming.is_none()
                && matches!(
                    pane.restart.operations.get("worker").map(|op| &op.status),
                    Some(restart::Status::StaleContext(_))
                )
        },
    );
    assert_eq!(
        harness.core.requests()[cursor..]
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/api/agents/worker/restart")
            .count(),
        1
    );

    // 200 without job ID -> RestartUnknown, refreshes access, never adopts /restarts history.
    harness.core.enqueue(
        "POST",
        "/api/agents/worker/restart",
        FakeReply::ok(json!({"session": "worker", "status": "pending"})),
    );
    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, window, cx| {
            pane.open_restart_now("worker", Some(RESTART_REG_ID), window, cx);
            let field = pane.restart.confirming.as_ref().unwrap().reason.clone();
            field.update(cx, |f, cx| f.set_value("Apply pending secret", cx));
        })
        .unwrap();
    harness.visual.run_until_parked();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.confirm_restart_now(cx);
        })
        .unwrap();
    drive_until_request(
        &harness.core,
        &mut harness.visual,
        cursor,
        "GET",
        "/api/agents/worker/access",
        TEST_TIMEOUT,
    );
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| {
            pane.records_reading.is_empty()
                && pane.restart.confirming.is_none()
                && matches!(
                    pane.restart.operations.get("worker").map(|op| &op.status),
                    Some(restart::Status::RestartUnknown(_))
                )
        },
    );
    assert!(
        !harness.core.requests()[cursor..]
            .iter()
            .any(|r| r.path.starts_with("/api/agents/worker/restarts"))
    );
    harness.finish();
}

/// The reason for restarting now takes a line break on Shift+Enter, and
/// Enter confirms the restart with it.
#[gpui::test]
fn restart_reason_breaks_lines_and_confirms_on_enter(cx: &mut gpui::TestAppContext) {
    let detail = worker_access_with_restart_context();
    let mut harness = open_restart_harness(cx, "restart-reason-keys", &detail);
    let restart = "/api/agents/worker/restart";
    let refused = r#"{"detail":{"code":"invalid_request","message":"Refused."}}"#;
    harness
        .core
        .enqueue("POST", restart, FakeReply::raw(422, refused));
    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, window, cx| {
            pane.open_restart_now("worker", Some(RESTART_REG_ID), window, cx);
        })
        .unwrap();
    draw_window(&mut harness.visual);
    harness
        .visual
        .simulate_keystrokes("a p p l y shift-enter n o w");
    let reason = harness
        .window
        .read_with(&harness.visual, |pane, cx| {
            let confirming = pane.restart.confirming.as_ref().unwrap();
            confirming.reason.read(cx).value().to_owned()
        })
        .unwrap();
    assert_eq!(reason, "apply\nnow");
    assert!(
        !harness.core.requests()[cursor..]
            .iter()
            .any(|r| r.method == "POST" && r.path == restart)
    );
    harness.visual.simulate_keystrokes("enter");
    let req = drive_until_request(
        &harness.core,
        &mut harness.visual,
        cursor,
        "POST",
        restart,
        TEST_TIMEOUT,
    );
    assert_eq!(req.json()["reason"], json!("apply\nnow"));
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| {
            pane.restart
                .confirming
                .as_ref()
                .is_some_and(|c| !c.sending && c.error.is_some())
        },
    );
    harness.finish();
}

#[gpui::test]
fn restart_now_retains_accepted_job_across_selection_switch_and_settles_failed_with_reason(
    cx: &mut gpui::TestAppContext,
) {
    let detail = worker_access_with_restart_context();
    let mut harness = open_restart_harness(cx, "restart-job-switch", &detail);

    let mut recovery: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/access/fixtures/agent-restart-guarded-recovery.json"
    ))
    .unwrap();
    recovery["session"] = json!("worker");
    harness.core.enqueue(
        "POST",
        "/api/agents/worker/restart",
        FakeReply::ok(&recovery),
    );
    harness.core.enqueue(
        "GET",
        "/api/agents/worker/restarts?limit=10&cursor=start",
        FakeReply::raw(500, "{}"),
    );
    harness.core.enqueue(
        "GET",
        "/api/agents/worker/restarts?limit=10&cursor=start",
        FakeReply::ok(json!({
            "items": [{
                "id": 12,
                "status": "failed",
                "result": {
                    "reason_code": "stale_restart_context",
                    "reason": "Pending changes moved before restart ran."
                }
            }],
            "next_cursor": null
        })),
    );

    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, window, cx| {
            pane.open_restart_now("worker", Some(RESTART_REG_ID), window, cx);
            let field = pane.restart.confirming.as_ref().unwrap().reason.clone();
            field.update(cx, |f, cx| f.set_value("Apply updated settings", cx));
        })
        .unwrap();
    harness.visual.run_until_parked();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.confirm_restart_now(cx);
        })
        .unwrap();
    drive_until_request(
        &harness.core,
        &mut harness.visual,
        cursor,
        "POST",
        "/api/agents/worker/restart",
        TEST_TIMEOUT,
    );
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| {
            matches!(
                pane.restart.operations.get("worker").map(|op| &op.status),
                Some(restart::Status::Job {
                    id: 12,
                    phase: Some(phase),
                    state: restart::JobState::Accepted
                }) if phase == "stopping"
            )
        },
    );

    // Switch A -> B -> A mid-job: job #12 is retained and busy guard still blocks a second restart or Apply.
    harness
        .window
        .update(&mut harness.visual, |pane, window, cx| {
            pane.select_agent("reviewer".into(), window, cx);
            pane.select_agent("worker".into(), window, cx);
            pane.open_restart_now("worker", Some(RESTART_REG_ID), window, cx);
            pane.apply_on_next_restart("worker", Some(RESTART_REG_ID), cx);
        })
        .unwrap();
    assert!(
        harness
            .window
            .read_with(&harness.visual, |pane, _| {
                pane.restart.confirming.is_none()
                    && matches!(
                        pane.restart.operations.get("worker").map(|op| &op.status),
                        Some(restart::Status::Job {
                            id: 12,
                            state: restart::JobState::Accepted,
                            ..
                        })
                    )
            })
            .unwrap()
    );

    // A status read that fails keeps job #12 and still blocks a second restart.
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.poll_restart_jobs(cx);
        })
        .unwrap();
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| pane.restart.operations["worker"].poll_failed,
    );
    harness
        .window
        .update(&mut harness.visual, |pane, window, cx| {
            assert!(matches!(
                pane.restart.operations["worker"].status,
                restart::Status::Job {
                    id: 12,
                    state: restart::JobState::Accepted,
                    ..
                }
            ));
            pane.open_restart_now("worker", Some(RESTART_REG_ID), window, cx);
            assert!(pane.restart.confirming.is_none());
        })
        .unwrap();

    // Switch away to reviewer while job #12 settles as Failed; returning to worker shows Failed + refreshes access.
    harness
        .window
        .update(&mut harness.visual, |pane, window, cx| {
            pane.select_agent("reviewer".into(), window, cx);
        })
        .unwrap();
    let poll_cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.poll_restart_jobs(cx);
        })
        .unwrap();
    drive_until_request(
        &harness.core,
        &mut harness.visual,
        poll_cursor,
        "GET",
        "/api/agents/worker/access",
        TEST_TIMEOUT,
    );
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| {
            pane.records_reading.is_empty()
                && matches!(
                    pane.restart.operations.get("worker").map(|op| &op.status),
                    Some(restart::Status::Job {
                        id: 12,
                        phase: None,
                        state: restart::JobState::Failed(Some(reason)),
                    }) if reason == "Pending changes moved before restart ran."
                )
        },
    );
    harness.finish();
}

#[gpui::test]
fn a_newer_overview_closes_the_restart_form_and_says_why(cx: &mut gpui::TestAppContext) {
    let detail = worker_access_with_restart_context();
    let mut harness = open_restart_harness(cx, "restart-overview-newer", &detail);
    harness
        .window
        .update(&mut harness.visual, |pane, window, cx| {
            pane.open_restart_now("worker", Some(RESTART_REG_ID), window, cx);
            assert!(pane.restart.confirming.is_some());
        })
        .unwrap();

    // The overview carries the newer revision without its restart context.
    let mut newer = harness.agents_json.clone();
    newer["items"][0]["registration_id"] = json!(RESTART_REG_ID);
    newer["items"][0]["access_revision"] = json!(10);
    harness
        .core
        .route("GET", "/api/agents", FakeReply::ok(&newer));
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| {
            pane.restart.confirming.is_none()
                && matches!(
                    pane.restart.operations.get("worker").map(|op| &op.status),
                    Some(restart::Status::StaleContext(_))
                )
        },
    );
    harness.finish();
}

#[gpui::test]
fn revocation_preserved_across_denied_detail_then_clears_and_drops_stale_notice(
    cx: &mut gpui::TestAppContext,
) {
    let mut revoking = worker_access_with_restart_context();
    revoking["restart_context"]["revocation_pending"] = json!(true);
    let mut harness = open_restart_harness(cx, "restart-revoke-clear", &revoking);
    harness
        .window
        .update(&mut harness.visual, |pane, _, _| {
            pane.notice = Some(Notice {
                text: "Revocation pending: stopping launch.".into(),
                refused: false,
                revocation_for: Some("worker".into()),
            });
        })
        .unwrap();

    // Newer overview at revision 10 omits restart_context AND detail GET is refused (403):
    // known context-only revocation_pending must stay active until explicitly cleared.
    let mut newer_overview = harness.agents_json.clone();
    newer_overview["items"][0]["registration_id"] = json!(RESTART_REG_ID);
    newer_overview["items"][0]["access_revision"] = json!(10);
    harness
        .core
        .route("GET", "/api/agents", FakeReply::ok(&newer_overview));
    harness.core.enqueue(
        "GET",
        "/api/agents/worker/access",
        FakeReply::raw(403, "{}"),
    );
    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    drive_until_request(
        &harness.core,
        &mut harness.visual,
        cursor,
        "GET",
        "/api/agents/worker/access",
        TEST_TIMEOUT,
    );
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| !pane.is_reading() && pane.records_reading.is_empty(),
    );
    assert!(
        harness
            .window
            .read_with(&harness.visual, |pane, _| {
                let model = pane.model.as_ref().unwrap();
                let worker = model.agent("worker").unwrap();
                model.has_pending_revocation(worker)
                    && restart::classify(worker, None, false, true)
                        == restart::CardKind::RevocationPending
            })
            .unwrap()
    );

    // Subsequent detail GET confirms revocation_pending=false at revision 10 ->
    // clears pending revocation AND drops the stale DELETE pending notice.
    let mut cleared = revoking.clone();
    cleared["revision"] = json!(10);
    cleared["restart_context"]["access_revision"] = json!(10);
    cleared["restart_context"]["revocation_pending"] = json!(false);
    harness
        .core
        .route("GET", "/api/agents/worker/access", FakeReply::ok(&cleared));

    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    drive_until_request(
        &harness.core,
        &mut harness.visual,
        cursor,
        "GET",
        "/api/agents/worker/access",
        TEST_TIMEOUT,
    );
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| {
            pane.records_reading.is_empty()
                && pane.notice.is_none()
                && pane.model.as_ref().is_some_and(|m| {
                    let worker = m.agent("worker").unwrap();
                    !m.has_pending_revocation(worker)
                        && restart::classify(worker, None, false, false)
                            == restart::CardKind::Choices
                })
        },
    );
    harness.finish();
}

#[gpui::test]
fn detail_registration_mismatch_invalidates_obsolete_record_without_hot_loop(
    cx: &mut gpui::TestAppContext,
) {
    const NEW_REG_ID: &str = "019c0000000070008000000000000999";
    let detail = worker_access_with_restart_context();
    let mut harness = open_restart_harness(cx, "restart-reg-mismatch", &detail);

    // Detail endpoint now returns NEW_REG_ID while overview still holds RESTART_REG_ID.
    let mut moved_detail = detail.clone();
    moved_detail["restart_context"]["registration_id"] = json!(NEW_REG_ID);
    harness.core.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(&moved_detail),
    );

    let cursor = harness.core.request_cursor();
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| {
            pane.read_record("worker".into(), cx);
        })
        .unwrap();
    // Triggers one overview refresh without recursively re-reading detail in a loop.
    drive_until_request(
        &harness.core,
        &mut harness.visual,
        cursor,
        "GET",
        "/api/agents",
        TEST_TIMEOUT,
    );
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| !pane.is_reading() && pane.records_reading.is_empty(),
    );
    harness.visual.run_until_parked();
    assert_eq!(
        harness.core.requests()[cursor..]
            .iter()
            .filter(|r| r.path == "/api/agents/worker/access")
            .count(),
        1
    );
    assert!(
        harness
            .window
            .read_with(&harness.visual, |pane, _| {
                let worker = pane.model.as_ref().unwrap().agent("worker").unwrap();
                !worker.access.writable() && worker.access.restart_context.is_none()
            })
            .unwrap()
    );

    // Once overview updates to NEW_REG_ID, worker recovers cleanly as writable.
    let mut updated_overview = harness.agents_json.clone();
    updated_overview["items"][0]["registration_id"] = json!(NEW_REG_ID);
    updated_overview["items"][0]["access_revision"] = json!(9);
    harness
        .core
        .route("GET", "/api/agents", FakeReply::ok(&updated_overview));
    harness
        .window
        .update(&mut harness.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    wait_until(
        &mut harness.visual,
        harness.window,
        TEST_TIMEOUT,
        |pane, _| {
            pane.records_reading.is_empty()
                && pane
                    .model
                    .as_ref()
                    .and_then(|m| m.agent("worker"))
                    .is_some_and(|w| {
                        w.registration_id.as_deref() == Some(NEW_REG_ID)
                            && w.access.writable()
                            && w.access
                                .restart_context
                                .as_deref()
                                .is_some_and(|ctx| ctx.registration_id == NEW_REG_ID)
                    })
        },
    );
    harness.finish();
}

#[test]
fn github_sign_in_availability_and_token_guidance_follow_core_fixtures() {
    use agent_interface_roster::profiles::github_identity::Identity;

    let available: Identity = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-signin-available.json"
    ))
    .unwrap();
    let unavailable: Identity = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-signin-unavailable.json"
    ))
    .unwrap();
    let legacy: Identity = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity.json"
    ))
    .unwrap();

    assert!(github::offers_sign_in(Some(&available), None));
    assert!(!github::offers_sign_in(Some(&unavailable), None));
    // Missing sign_in_available means unknown: fail closed and do not offer sign-in.
    assert!(!github::offers_sign_in(Some(&legacy), None));
    assert!(!github::offers_sign_in(Some(&legacy), Some("disabled")));
    assert!(!github::offers_sign_in(None, None));

    // Legacy identity without token guidance does not invent hard-coded lists.
    assert!(github::token_guidance_rows(&legacy).is_empty());

    // Classic scopes and fine-grained permissions stay strictly separated by token kind.
    let rows = github::token_guidance_rows(&available);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].heading, "Classic personal access token");
    assert_eq!(
        rows[0].detail.as_deref(),
        Some("Required scopes: repo, read:org, workflow, read:project")
    );
    assert_eq!(rows[0].note, None);

    assert_eq!(rows[1].heading, "Fine-grained personal access token");
    assert_eq!(
        rows[1].detail.as_deref(),
        Some("Repository: issues (write), metadata (read), pull_requests (read), statuses (read)")
    );
    let note = rows[1].note.as_deref().expect("intake-only label rule");
    assert!(note.contains("intake only"));
    assert!(note.contains("does not verify"));
    assert!(note.contains("push code"));
    assert!(note.contains("write pull requests"));
    assert!(note.contains("edit workflows"));

    // Unknown token kind renders by name alone without inventing permissions.
    let mut custom: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-signin-unavailable.json"
    ))
    .unwrap();
    custom["supported_token_kinds"] = json!(["fine_grained", "enterprise_pat"]);
    let custom: Identity = serde_json::from_value(custom).unwrap();
    let custom_rows = github::token_guidance_rows(&custom);
    assert_eq!(custom_rows.len(), 2);
    assert_eq!(custom_rows[0].heading, "Fine-grained personal access token");
    assert_eq!(
        custom_rows[1],
        github::TokenGuidance {
            heading: "enterprise_pat".into(),
            detail: None,
            note: None,
        }
    );
}

#[gpui::test]
fn github_sign_in_false_hides_and_guards_device_flow_while_preserving_paste_flow(
    cx: &mut gpui::TestAppContext,
) {
    let unavailable = include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-signin-unavailable.json"
    );
    let available = include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-signin-available.json"
    );
    let missing = include_str!(
        "../../../../../roster/src/profiles/github_identity/fixtures/github-identity.json"
    );
    let mut h = AccessHarness::open_github(cx, "github-signin-guard", FakeReply::raw(404, ""));
    // Missing sign_in_available (None) also hides and guards device-flow sign-in and clears replacing_token.
    h.core
        .route("GET", "/api/github/identity", FakeReply::raw(200, missing));
    h.github(|github, cx| {
        github.replacing_token = Some("existing".into());
        github.read(cx);
    });
    h.wait_github(|github| {
        github.replacing_token.is_none()
            && github
                .read
                .as_ref()
                .and_then(|r| r.identity.as_ref())
                .is_some_and(|i| i.sign_in_available.is_none())
    });
    let cursor = h.core.request_cursor();
    h.github(|github, cx| {
        let identity = github.read.as_ref().and_then(|r| r.identity.as_ref());
        assert!(!github::offers_sign_in(
            identity,
            github.sign_in_off.as_deref()
        ));
        github.sign_in(false, cx);
        assert!(!github.sending);
    });
    assert!(
        !h.core.requests()[cursor..]
            .iter()
            .any(|r| r.method == "POST" && r.path == "/api/github/sign-in")
    );

    h.core.route(
        "GET",
        "/api/github/identity",
        FakeReply::raw(200, unavailable),
    );
    h.github(|github, cx| github.read(cx));
    h.wait_github(|github| {
        github
            .read
            .as_ref()
            .and_then(|r| r.identity.as_ref())
            .is_some_and(|i| i.sign_in_available == Some(false))
    });

    // Sign-in is hidden AND guarded against POST /api/github/sign-in.
    let cursor = h.core.request_cursor();
    h.github(|github, cx| {
        let identity = github.read.as_ref().and_then(|r| r.identity.as_ref());
        assert!(!github::offers_sign_in(
            identity,
            github.sign_in_off.as_deref()
        ));
        github.replacing_token = Some("existing".into());
        github.sign_in_off = Some("missing client id".into());
        github.sign_in(false, cx);
        assert!(!github.sending);
    });
    // Read with sign_in_available=false clears replacing_token so Paste is unblocked.
    h.github(|github, cx| github.read(cx));
    h.wait_github(|github| github.replacing_token.is_none());
    assert!(
        !h.core.requests()[cursor..]
            .iter()
            .any(|r| r.method == "POST" && r.path == "/api/github/sign-in")
    );

    // Token paste flow stays available and functional on the editable home machine.
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.github.update(cx, |github, cx| {
                github.open_token(window, cx);
                assert!(github.token_form.is_some());
                github.close_forms(window, cx);
            });
        })
        .unwrap();

    // Explicit sign_in_available=true clears stale sign_in_off so sign-in re-enables.
    h.core.route(
        "GET",
        "/api/github/identity",
        FakeReply::raw(200, available),
    );
    h.github(|github, cx| github.read(cx));
    h.wait_github(|github| {
        github.sign_in_off.is_none()
            && github
                .read
                .as_ref()
                .and_then(|r| r.identity.as_ref())
                .is_some_and(|i| i.sign_in_available == Some(true))
    });

    // Absent identity (404 on /api/github/identity while /api/github/bot-setup succeeds)
    // clears replacing_token so the confirmation does not linger with a no-op button.
    h.core.route(
        "GET",
        "/api/github/bot-setup",
        FakeReply::raw(200, github_fixture!("github-bot-setup-failed.json")),
    );
    h.core
        .route("GET", "/api/github/identity", FakeReply::raw(404, ""));
    h.github(|github, cx| {
        github.replacing_token = Some("existing".into());
        github.read(cx);
    });
    h.wait_github(|github| {
        github.replacing_token.is_none()
            && github
                .read
                .as_ref()
                .is_some_and(|r| r.identity.is_none() && r.setup.is_some())
    });
    h.finish();
}

#[test]
fn ssh_revocation_keeps_choices_and_polling_until_another_grant_is_stopping() {
    use agent_interface_roster::profiles::access::Agent;
    let mut record: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/access/fixtures/agent-access-restart-context.json"
    ))
    .unwrap();
    record["restart_context"]["revocation_pending"] = json!(true);
    record["restart_context"]["pending_changes"] = json!([]);
    let mut access: AgentAccess = serde_json::from_value(record).unwrap();
    let mut model = model::Model::default();
    model.overview.agents.push(Agent {
        name: access.name.clone(),
        ..Default::default()
    });
    let card = |model: &model::Model| {
        let agent = &model.overview.agents[0];
        let retained = model.has_pending_revocation(agent);
        assert!(restart::needs_detail_refresh(agent, retained));
        restart::classify(agent, None, false, retained)
    };
    assert!(model.apply_access(access.clone()));
    assert_eq!(card(&model), restart::CardKind::RevocationPending);
    let ssh: AgentAccess = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/access/fixtures/agent-access-ssh.json"
    ))
    .unwrap();
    access
        .execution_access
        .grants
        .extend(ssh.execution_access.grants);
    let mut transient = model.overview.clone();
    transient.agents[0].access = access.clone();
    transient.agents[0].access.restart_context = None;
    model.read_overview(transient);
    assert_eq!(card(&model), restart::CardKind::RevocationPending);
    assert!(model.apply_access(access.clone()));
    assert_eq!(card(&model), restart::CardKind::Choices);
    access.execution_access.grants[0].status = GrantStatus::RevocationPending;
    assert!(model.apply_access(access.clone()));
    assert_eq!(card(&model), restart::CardKind::RevocationPending);
    let commands: AgentAccess = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/access/fixtures/agent-access-commands.json"
    ))
    .unwrap();
    access.execution_access.grants[0].grant = commands.execution_access.grants[0].grant.clone();
    assert!(model.apply_access(access));
    assert_eq!(card(&model), restart::CardKind::RevocationPending);
}

/// Watch is offered on an agent's hold on this machine without its card
/// open, and reads the endpoint at the press. With none to read the hold
/// says so and Watch stays; a hold on another machine says where instead.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn watch_reads_a_holds_endpoint_at_the_press_and_says_why_it_cannot_be_watched(
    cx: &mut gpui::TestAppContext,
) {
    let core = FakeCore::start("browser-watch");
    let machine = core.connection().identity().installation_id.clone();
    let elsewhere: Value = serde_json::from_str(BROWSERS_FIXTURE).unwrap();
    let mut here = elsewhere.clone();
    here["items"][0]["machine"] = json!(machine);
    let since = here["items"][0]["holder"]["since"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut h = AccessHarness::open_on(cx, core, &here.to_string(), |_| {});
    let mut held = browser_detail_for("instagram", "Instagram", "in_use", "https://instagram.com/");
    held["browser"]["machine"] = json!(machine);
    held["browser"]["holder"]["since"] = json!(since);
    held["holder"]["since"] = json!(since);
    let endpoint = held["devtools"].as_str().unwrap().to_owned();
    h.core
        .route("GET", "/api/browsers/instagram", FakeReply::ok(&held));
    h.core.route(
        "GET",
        "/api/browsers/youtube",
        FakeReply::raw(200, BROWSER_DETAIL_FIXTURE),
    );
    let watched = Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = watched.clone();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            let entity = cx.entity();
            cx.subscribe(
                &entity,
                move |_, _, watch: &crate::desktop::views::WatchBrowser, _| {
                    sink.borrow_mut().push(watch.endpoint.clone());
                },
            )
            .detach();
            pane.show(Shown::Browsers, window, cx);
            // The held browser's card is closed: another is the open one.
            pane.choose_browser(Some("youtube".into()), cx);
        })
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.browsing
            .detail
            .as_ref()
            .is_some_and(|d| d.browser.id == "youtube")
    });
    draw_window(&mut h.visual);
    assert!(
        h.visual
            .debug_bounds("access-browser-watch-instagram")
            .is_some()
    );
    assert!(
        h.visual
            .debug_bounds("access-browser-unwatched-instagram")
            .is_none()
    );

    let press = |h: &mut AccessHarness| {
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.watch_browser("instagram", &since, cx);
            })
            .unwrap();
    };
    press(&mut h);
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |_, _| {
        !watched.borrow().is_empty()
    });
    assert_eq!(*watched.borrow(), std::slice::from_ref(&endpoint));
    // Pressed again before it is read, only the latest press is answered.
    press(&mut h);
    press(&mut h);
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |_, _| {
        watched.borrow().len() > 1
    });
    h.visual.run_until_parked();
    assert_eq!(watched.borrow().len(), 2);
    watched.borrow_mut().pop();
    // Nor is a press once the person went elsewhere and came back.
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.watch_browser("instagram", &since, cx);
            pane.show(Shown::Agents, window, cx);
            pane.show(Shown::Browsers, window, cx);
        })
        .unwrap();
    h.visual.run_until_parked();
    assert_eq!(watched.borrow().len(), 1);
    // Nor one whose answer would close Access over a site's address begun
    // since. The next press is answered, and alone.
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.watch_browser("instagram", &since, cx);
            pane.open_add_site("instagram", window, cx);
            pane.close_add_site(window, cx);
        })
        .unwrap();
    h.visual.run_until_parked();
    press(&mut h);
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |_, _| {
        watched.borrow().len() > 1
    });
    h.visual.run_until_parked();
    assert_eq!(watched.borrow().len(), 2);
    watched.borrow_mut().pop();
    // An edit to the address makes a Watch pressed before it stale too.
    let asked = |h: &mut AccessHarness| {
        h.window
            .read_with(&h.visual, |pane, _| pane.browsing.watch_asked)
            .unwrap()
    };
    let before = asked(&mut h);
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.site_field
                .update(cx, |field, cx| field.set_value("example.com", cx));
        })
        .unwrap();
    h.visual.run_until_parked();
    assert!(asked(&mut h) > before);
    // So does any press of the pointer or a key in Access: a choice in a
    // draft is not lost to a Watch pressed before it.
    let before = asked(&mut h);
    h.visual.simulate_mouse_down(
        gpui::point(gpui::px(300.), gpui::px(300.)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    assert!(asked(&mut h) > before);
    let before = asked(&mut h);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.key(&gpui::Keystroke::parse("down").unwrap(), window, cx);
        })
        .unwrap();
    assert!(asked(&mut h) > before);

    // Its Chrome is not up: nothing is watched, the hold says so, and
    // Watch stays to ask again.
    held["devtools"] = Value::Null;
    h.core
        .route("GET", "/api/browsers/instagram", FakeReply::ok(&held));
    press(&mut h);
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.browsing.unwatched.is_some()
    });
    h.window
        .read_with(&h.visual, |pane, _| {
            let (_, _, found) = pane.browsing.unwatched.as_ref().unwrap();
            assert_eq!(*found, browsers::Unwatched::NoEndpoint);
        })
        .unwrap();
    assert_eq!(watched.borrow().len(), 1);
    draw_window(&mut h.visual);
    for shown in [
        "access-browser-watch-instagram",
        "access-browser-unwatched-instagram",
    ] {
        assert!(h.visual.debug_bounds(shown).is_some(), "{shown}");
    }

    // A read begun since finds an endpoint: the hold no longer says so. One
    // begun before Watch found none does not take that back.
    let mut up = held.clone();
    up["devtools"] = json!(endpoint);
    let answered = up.clone();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            let up = serde_json::from_value(up).unwrap();
            let said = pane.browsing.unwatched_at;
            pane.browsing.endpoint_read(&up, said);
            assert!(pane.browsing.unwatched.is_some());
            pane.browsing.endpoint_read(&up, said + 1);
            cx.notify();
        })
        .unwrap();
    draw_window(&mut h.visual);
    assert!(
        h.visual
            .debug_bounds("access-browser-unwatched-instagram")
            .is_none()
    );

    // Held on another machine, it can be watched only there.
    h.core
        .route("GET", "/api/browsers", FakeReply::ok(&elsewhere));
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.model
            .as_ref()
            .is_some_and(|model| model.browsers.items[0].machine != machine)
    });
    draw_window(&mut h.visual);
    assert!(
        h.visual
            .debug_bounds("access-browser-watch-instagram")
            .is_none()
    );
    assert!(
        h.visual
            .debug_bounds("access-browser-unwatched-instagram")
            .is_some()
    );

    // A Watch being read when the browser is taken back opens nothing: the
    // hold it would show is the one being ended.
    h.core
        .route("GET", "/api/browsers/instagram", FakeReply::ok(&answered));
    h.core.enqueue(
        "DELETE",
        "/api/browsers/instagram/hold",
        FakeReply::ok(json!({"revocation": "confirmed"})),
    );
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.watch_browser("instagram", &since, cx);
            pane.take_back("instagram", &since, cx);
        })
        .unwrap();
    for (method, path) in [
        ("GET", "/api/browsers/instagram"),
        ("DELETE", "/api/browsers/instagram/hold"),
    ] {
        drive_until_request(&h.core, &mut h.visual, cursor, method, path, TEST_TIMEOUT);
    }
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_sending()
    });
    h.visual.run_until_parked();
    assert_eq!(watched.borrow().len(), 1);

    // A list read meanwhile that still shows the hold, here as the owner's
    // own, leaves the Watch to be answered.
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            let holder = &mut pane.model.as_mut().unwrap().browsers.items[0].holder;
            holder.as_mut().unwrap().agent = None;
            // The take-back above is over: a hold being taken back is not
            // watched.
            pane.orders
                .update(cx, |orders, _| orders.taken_back.clear());
            pane.watch_browser("instagram", &since, cx);
            pane.keep_browser();
        })
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |_, _| {
        watched.borrow().len() > 1
    });
    watched.borrow_mut().pop();

    // Nor does one whose hold was read as ended while it was read.
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.watch_browser("instagram", &since, cx);
            pane.model.as_mut().unwrap().browsers.items[0].holder = None;
            pane.keep_browser();
        })
        .unwrap();
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "GET",
        "/api/browsers/instagram",
        TEST_TIMEOUT,
    );
    h.visual.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(50));
    h.visual.run_until_parked();
    assert_eq!(watched.borrow().len(), 1);
    h.finish();
}

/// A list read begun before a pushed change of a hold shows the hold as it
/// was. Finished after the push, it does not bring the hold back, so a Watch
/// pressed before the hold ended opens nothing however late it is answered.
#[gpui::test]
fn a_list_read_before_a_pushed_hold_change_does_not_bring_the_hold_back_for_a_watch(
    cx: &mut gpui::TestAppContext,
) {
    let core = FakeCore::start("browser-watch-stale-list");
    let machine = core.connection().identity().installation_id.clone();
    let mut here: Value = serde_json::from_str(BROWSERS_FIXTURE).unwrap();
    here["items"][0]["machine"] = json!(machine);
    let since = here["items"][0]["holder"]["since"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut h = AccessHarness::open_on(cx, core, &here.to_string(), |_| {});
    let mut held = browser_detail_for("instagram", "Instagram", "in_use", "https://instagram.com/");
    held["browser"]["machine"] = json!(machine);
    held["browser"]["holder"]["since"] = json!(since);
    held["holder"]["since"] = json!(since);
    let watched = Rc::new(Cell::new(0));
    let sink = watched.clone();
    h.window
        .update(&mut h.visual, |_, _, cx| {
            let entity = cx.entity();
            cx.subscribe(
                &entity,
                move |_, _, _: &crate::desktop::views::WatchBrowser, _| sink.set(sink.get() + 1),
            )
            .detach();
        })
        .unwrap();
    h.settle();

    // A list read begins and Watch is pressed while the hold stands; the
    // hold then ends, which the service pushes before either is answered.
    h.core
        .route("GET", "/api/browsers/instagram", FakeReply::ok(&held));
    let mut let_go = here.clone();
    let_go["items"][0]["holder"] = Value::Null;
    let pushed = agent_interface_roster::profiles::browsers::Change::Changed {
        id: "instagram".into(),
        machine: machine.clone(),
        kind: serde_json::from_value(json!("holder")).unwrap(),
        browser: Some(serde_json::from_value(let_go["items"][0].clone()).unwrap()),
    };
    let held_again = Rc::new(Cell::new(false));
    let seen = held_again.clone();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.read(cx);
            pane.watch_browser("instagram", &since, cx);
            pane.pushed(pushed, cx);
            let holder = |pane: &Pane| pane.model.as_ref()?.browsers.items[0].holder.clone();
            assert_eq!(holder(pane), None);
            // The list read from before the push never shows the hold again.
            cx.observe_self(move |pane, _| seen.set(seen.get() || holder(pane).is_some()))
                .detach();
        })
        .unwrap();
    // What is read after the push shows the hold ended.
    h.core.enqueue("GET", "/api/browsers", FakeReply::ok(&here));
    h.core.route("GET", "/api/browsers", FakeReply::ok(&let_go));
    h.settle();
    // Nor is the Watch answered into the hold it was pressed for.
    assert_eq!((held_again.get(), watched.get()), (false, 0));
    h.finish();
}

/// A Watch is of one hold. It opens nothing once that hold is being taken
/// back, or was seen ended, whatever shows the hold again before the answer.
#[gpui::test]
fn a_watch_opens_nothing_of_a_hold_taken_back_or_seen_ended(cx: &mut gpui::TestAppContext) {
    let core = FakeCore::start("browser-watch-ended-hold");
    let machine = core.connection().identity().installation_id.clone();
    let mut here: Value = serde_json::from_str(BROWSERS_FIXTURE).unwrap();
    here["items"][0]["machine"] = json!(machine);
    let since = here["items"][0]["holder"]["since"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut h = AccessHarness::open_on(cx, core, &here.to_string(), |_| {});
    let mut held = browser_detail_for("instagram", "Instagram", "in_use", "https://instagram.com/");
    held["browser"]["machine"] = json!(machine);
    held["browser"]["holder"]["since"] = json!(since);
    held["holder"]["since"] = json!(since);
    h.core
        .route("GET", "/api/browsers/instagram", FakeReply::ok(&held));
    let watched = Rc::new(Cell::new(0));
    let sink = watched.clone();
    h.window
        .update(&mut h.visual, |_, _, cx| {
            let entity = cx.entity();
            cx.subscribe(
                &entity,
                move |_, _, _: &crate::desktop::views::WatchBrowser, _| sink.set(sink.get() + 1),
            )
            .detach();
        })
        .unwrap();
    h.settle();
    // The list is not read again meanwhile: what was read last is kept.
    h.core
        .route("GET", "/api/browsers", FakeReply::raw(500, ""));

    // The hold ends, as pushed, while Watch is read. A change sent before
    // it is answered with the browser as it was, hold and all.
    let mut let_go = here.clone();
    let_go["items"][0]["holder"] = Value::Null;
    let pushed = agent_interface_roster::profiles::browsers::Change::Changed {
        id: "instagram".into(),
        machine: machine.clone(),
        kind: serde_json::from_value(json!("holder")).unwrap(),
        browser: Some(serde_json::from_value(let_go["items"][0].clone()).unwrap()),
    };
    let older = serde_json::from_value(held.clone()).unwrap();
    let holds = |pane: &Pane| {
        pane.model
            .as_ref()
            .is_some_and(|model| model.browsers.items[0].holder.is_some())
    };
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.watch_browser("instagram", &since, cx);
            pane.pushed(pushed, cx);
            let change = BrowserChange::Check("instagram".into());
            pane.browsed(&change, crate::roster::next_read_seq(), None, older, cx);
            assert!(holds(pane));
        })
        .unwrap();
    h.settle();
    assert_eq!(watched.get(), 0);

    // Take it back is sent, then Watch pressed on the hold it ends: the
    // list still shows that hold when both are answered.
    h.core.enqueue(
        "DELETE",
        "/api/browsers/instagram/hold",
        FakeReply::ok(json!({"revocation": "confirmed"})),
    );
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.take_back("instagram", &since, cx);
            pane.watch_browser("instagram", &since, cx);
        })
        .unwrap();
    h.settle();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            assert!(holds(pane));
            // Nor once the take-back was accepted.
            pane.watch_browser("instagram", &since, cx);
        })
        .unwrap();
    h.settle();
    assert_eq!(watched.get(), 0);
    h.finish();
}

/// A take-back that Core refused leaves the hold as it was, still listed:
/// it can be watched again.
#[gpui::test]
fn a_hold_whose_take_back_was_refused_can_be_watched_again(cx: &mut gpui::TestAppContext) {
    let core = FakeCore::start("browser-watch-refused-take-back");
    let machine = core.connection().identity().installation_id.clone();
    let mut here: Value = serde_json::from_str(BROWSERS_FIXTURE).unwrap();
    here["items"][0]["machine"] = json!(machine);
    let since = here["items"][0]["holder"]["since"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut h = AccessHarness::open_on(cx, core, &here.to_string(), |_| {});
    let mut held = browser_detail_for("instagram", "Instagram", "in_use", "https://instagram.com/");
    held["browser"]["machine"] = json!(machine);
    held["browser"]["holder"]["since"] = json!(since);
    held["holder"]["since"] = json!(since);
    h.core
        .route("GET", "/api/browsers/instagram", FakeReply::ok(&held));
    let watched = Rc::new(Cell::new(0));
    let sink = watched.clone();
    h.window
        .update(&mut h.visual, |_, _, cx| {
            let entity = cx.entity();
            cx.subscribe(
                &entity,
                move |_, _, _: &crate::desktop::views::WatchBrowser, _| sink.set(sink.get() + 1),
            )
            .detach();
        })
        .unwrap();
    h.settle();
    h.core.enqueue(
        "DELETE",
        "/api/browsers/instagram/hold",
        FakeReply::refused(409, "machine_unreachable", "Machine offline."),
    );
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.take_back("instagram", &since, cx)
        })
        .unwrap();
    h.settle();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            let holder = pane.model.as_ref().unwrap().browsers.items[0]
                .holder
                .as_ref();
            assert_eq!(holder.map(|holder| &holder.since), Some(&since));
            pane.watch_browser("instagram", &since, cx);
        })
        .unwrap();
    h.settle();
    assert_eq!(watched.get(), 1);
    h.finish();
}

#[test]
fn a_watch_that_could_not_be_read_says_so_over_an_older_detail_without_an_endpoint() {
    use browsers::{NOTHING_TO_WATCH, Unwatched, WATCH_NOT_READ, WATCHED_ELSEWHERE, why_unwatched};
    let not_read = Some(Unwatched::NotRead);
    assert_eq!(
        why_unwatched(true, false, true, not_read),
        Some(WATCH_NOT_READ)
    );
    assert_eq!(
        why_unwatched(true, false, true, None),
        Some(NOTHING_TO_WATCH)
    );
    assert_eq!(why_unwatched(true, false, false, None), None);
    assert_eq!(
        why_unwatched(false, false, true, not_read),
        Some(WATCHED_ELSEWHERE)
    );
}

/// What Watch found stays, so its words follow the hold: the person takes the
/// browser's window after the press, or gives it back.
#[test]
fn a_hold_without_an_endpoint_says_whether_the_person_has_its_window_now() {
    use browsers::{NOTHING_TO_WATCH, Unwatched, WITH_THE_PERSON, why_unwatched};
    let said = |with_person| why_unwatched(true, with_person, false, Some(Unwatched::NoEndpoint));
    assert_eq!(said(true), Some(WITH_THE_PERSON));
    assert_eq!(said(false), Some(NOTHING_TO_WATCH));
}

/// Opened for the first time while the profile's home is away, an agent's runs are
/// not known, which is not the same as none.
#[gpui::test]
fn runs_never_read_are_not_said_to_be_none_while_the_home_moves(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "access-runs-home-moves", r#"{"items":[]}"#);
    h.settle();
    let said = |h: &mut AccessHarness| {
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, cx| {
            let history = pane.commands.as_ref();
            history.is_some_and(|(history, _)| !history.read(cx).reading)
        });
        h.window
            .read_with(&h.visual, |pane, cx| {
                pane.commands.as_ref().unwrap().0.read(cx).state()
            })
            .unwrap()
    };
    let read = |h: &mut AccessHarness| {
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                let history = pane.commands.as_ref().unwrap().0.clone();
                history.update(cx, |history, cx| history.read(false, cx));
            })
            .unwrap();
    };
    h.core.set_away(true);
    h.open_fold(agents::Fold::Commands);
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.sync_commands(cx))
        .unwrap();
    assert_eq!(said(&mut h), Some("Reading runs…"));

    h.core.set_away(false);
    read(&mut h);
    assert_eq!(said(&mut h), Some("No recent runs."));
    // Read once, that there were none is as last read.
    h.core.set_away(true);
    read(&mut h);
    assert_eq!(said(&mut h), Some("No recent runs."));
}

/// A setup that couldn't be read before the home went away is not known in the
/// pause: neither that failure nor the offer to set up a first App stands there.
#[gpui::test]
fn github_unread_before_the_home_moves_is_silent_until_it_is_read(cx: &mut gpui::TestAppContext) {
    let failed = FakeReply::raw(500, "");
    let mut h = AccessHarness::open_github(cx, "github-home-moves", failed);
    let connection = h.core.connection();
    let agents = cx
        .update(|cx| crate::desktop::agent_status::start_bound(connection, cx))
        .expect("the profile's agents");
    h.github(|github, _| github.agents = agents.clone());
    let read = |h: &mut AccessHarness| {
        h.github(|github, cx| github.read(cx));
        h.wait_github(|github| !github.reading);
        h.visual.debug_bounds("access-github-row-app").is_some()
    };
    assert!(read(&mut h));
    h.core.set_away(true);
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |_, _| {
        agents.away().is_some()
    });
    assert!(!read(&mut h));
    // What keeps changes back is still held.
    assert!(h.github(|github, _| github.read.as_ref().unwrap().unread.is_some()));

    h.core
        .route("GET", "/api/github/bot-setup", FakeReply::raw(404, ""));
    h.core.set_away(false);
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |_, _| {
        agents.away().is_none()
    });
    assert!(read(&mut h));
    assert!(h.github(|github, _| github.read.as_ref().unwrap().unread.is_none()));
}
