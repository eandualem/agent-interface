//! A name changes hands at Core while Access still shows the original agent.
use super::*;

const WORKER: &str = "1234567890abcdef1234567890abcdef";
const REVIEWER: &str = "abcdef1234567890abcdef1234567890";
const NEW: &str = "22222222222222222222222222222222";

fn replaced(cx: &mut gpui::TestAppContext, name: &str) -> AccessHarness {
    let h = AccessHarness::open_with(cx, "access-replaced", r#"{"items":[]}"#, |list| {
        list["items"][0]["target_scope"]["agents"] = json!(["reviewer"]);
    });
    let mut home = h.core.identity_json();
    home["capabilities"] = json!(["agent_access_registration_v1"]);
    h.core
        .route("GET", "/api/profile/home", FakeReply::ok(home));

    let mut list = h.agents_json.clone();
    let row = list["items"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|item| item["name"] == name)
        .unwrap();
    row["registration_id"] = json!(NEW);
    h.core.route("GET", "/api/agents", FakeReply::ok(&list));
    h.core.route(
        "GET",
        &format!("/api/agents/{name}/access"),
        FakeReply::ok(agent_access_from_fixture(&list, name)),
    );
    h
}

fn check_replacement(h: &mut AccessHarness, name: &str, bulk: bool) {
    h.window
        .read_with(&h.visual, |pane, _| {
            let said = if bulk {
                let results = &pane.bulk.as_ref().unwrap().results;
                assert!(results[0].ok);
                assert!(!results[1].ok);
                refused_words(results[1].error.clone().unwrap())
            } else {
                pane.notice.as_ref().unwrap().text.clone()
            };
            assert!(
                said.contains(name)
                    && said.contains("replaced")
                    && said.contains("Nothing")
                    && said.contains("Choose again"),
                "{said}"
            );
            assert_eq!(
                pane.model
                    .as_ref()
                    .unwrap()
                    .agent(name)
                    .unwrap()
                    .registration_id
                    .as_deref(),
                Some(NEW)
            );
        })
        .unwrap();
}

#[gpui::test]
fn capability_stays_with_the_agent_shown(cx: &mut gpui::TestAppContext) {
    let mut h = replaced(cx, "worker");
    let path = "/api/agents/worker/capabilities/docker";
    let guarded = format!("{path}?expected_registration_id={WORKER}");
    let mut granted = h.worker_access.clone();
    granted["registration_id"] = json!(NEW);
    granted["capabilities"]["docker"] = json!(true);
    h.core.route("PUT", path, FakeReply::ok(granted));
    h.core.route(
        "PUT",
        &guarded,
        FakeReply::refused(409, "registration_changed", "Registered again."),
    );
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-capability-docker".into(),
                Change::Capability("worker".into(), Capability::Docker, true),
                cx,
            );
        })
        .unwrap();
    h.settle();
    let sent = h
        .core
        .requests()
        .into_iter()
        .find(|r| r.method == "PUT")
        .unwrap();
    assert_eq!(sent.path, guarded);
    check_replacement(&mut h, "worker", false);
    h.finish();
}

#[gpui::test]
fn scope_removal_checks_the_other_agent_too(cx: &mut gpui::TestAppContext) {
    let mut h = replaced(cx, "reviewer");
    let path = "/api/agents/worker/scope/agents/reviewer";
    let guarded = format!(
        "{path}?expected_registration_id={WORKER}&expected_target_registration_id={REVIEWER}"
    );
    let mut removed = h.worker_access.clone();
    removed["target_scope"]["agents"] = json!([]);
    h.core.route("DELETE", path, FakeReply::ok(removed));
    h.core
        .route("DELETE", &guarded, registration_changed("reviewer"));
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-scope-agent-remove-reviewer".into(),
                Change::ScopeAgent("worker".into(), "reviewer".into(), false),
                cx,
            );
        })
        .unwrap();
    h.settle();
    let sent = h
        .core
        .requests()
        .into_iter()
        .find(|r| r.method == "DELETE")
        .unwrap();
    assert_eq!(sent.path, guarded);
    check_replacement(&mut h, "reviewer", false);
    h.finish();
}

#[gpui::test]
fn bulk_only_changes_the_agent_still_registered(cx: &mut gpui::TestAppContext) {
    let mut h = replaced(cx, "reviewer");
    let mut worker = h.worker_access.clone();
    worker["access_revision"] = json!(2);
    worker["capabilities"]["named_browsers"] = json!(true);
    let mut reviewer = h.reviewer_access.clone();
    reviewer["registration_id"] = json!(NEW);
    reviewer["capabilities"]["named_browsers"] = json!(true);
    h.core.route_fn("POST", "/api/access/bulk", move |req| {
        let second = if req.json()["expected_registration_ids"]["reviewer"] == REVIEWER {
            json!({"agent":"reviewer","ok":false,"error":{
                "code":"registration_changed","message":"Registered again.","agents":["reviewer"]
            }})
        } else {
            json!({"agent":"reviewer","ok":true,"access":reviewer})
        };
        FakeReply::ok(json!({"results":[{"agent":"worker","ok":true,"access":worker},second]}))
    });
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.open_bulk(window, cx);
            pane.select_agent("worker".into(), window, cx);
            pane.select_agent("reviewer".into(), window, cx);
            let bulk = pane.bulk.as_mut().unwrap();
            bulk.edit = bulk::Edit::Capability;
            bulk.capability = Capability::NamedBrowsers;
            pane.apply_bulk(cx);
        })
        .unwrap();
    h.settle();
    let sent = h
        .core
        .requests()
        .into_iter()
        .find(|r| r.path == "/api/access/bulk")
        .unwrap();
    assert_eq!(
        sent.json()["expected_registration_ids"],
        json!({"worker":WORKER,"reviewer":REVIEWER})
    );
    check_replacement(&mut h, "reviewer", true);
    h.finish();
}
