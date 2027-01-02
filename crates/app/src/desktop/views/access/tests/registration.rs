//! A name changes hands at Core while Access still shows the original agent.
use super::*;
use crate::desktop::views::test_core::drive_until_request_prefix;

const WORKER: &str = "1234567890abcdef1234567890abcdef";
const REVIEWER: &str = "abcdef1234567890abcdef1234567890";
const NEW: &str = "22222222222222222222222222222222";

fn open(cx: &mut gpui::TestAppContext) -> AccessHarness {
    let h = AccessHarness::open_with(cx, "access-replaced", r#"{"items":[]}"#, |list| {
        list["items"][0]["target_scope"]["agents"] = json!(["reviewer"]);
    });
    home_checks_access(&h);
    h
}

fn home_checks_access(h: &AccessHarness) {
    let mut home = h.core.identity_json();
    home["machine"] = json!({"id":"elsewhere","name":"home"});
    home["capabilities"] = json!(["agent_access_registration_v1"]);
    h.core
        .route("GET", "/api/profile/home", FakeReply::ok(home));
}

fn replace_at_core(h: &AccessHarness, name: &str) {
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
}

// Keep a background poll from revealing the replacement before submission.
fn replace_unseen(h: &mut AccessHarness, name: &str) -> HeldReply {
    let held = h.hold_roster();
    replace_at_core(h, name);
    held
}

fn choose_bulk(pane: &mut Pane, window: &mut Window, cx: &mut Context<Pane>) {
    pane.open_bulk(window, cx);
    pane.select_agent("worker".into(), window, cx);
    pane.select_agent("reviewer".into(), window, cx);
    let bulk = pane.bulk.as_mut().unwrap();
    bulk.edit = bulk::Edit::Capability;
    bulk.capability = Capability::NamedBrowsers;
}

fn check_replacement(h: &mut AccessHarness, name: &str, bulk: bool) {
    h.window
        .read_with(&h.visual, |pane, _| {
            let said = if bulk {
                let results = &pane.bulk.as_ref().unwrap().results;
                assert!(results[0].ok);
                assert!(
                    pane.agent_access("worker")
                        .unwrap()
                        .has(Capability::NamedBrowsers)
                );
                assert!(
                    !pane
                        .agent_access("reviewer")
                        .unwrap()
                        .has(Capability::NamedBrowsers)
                );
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
    let mut h = open(cx);
    let held = replace_unseen(&mut h, "worker");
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
                Change::Capability(pane.chosen("worker"), Capability::Docker, true),
                cx,
            );
        })
        .unwrap();
    let sent = drive_until_request_prefix(&h.core, &mut h.visual, 0, "PUT", path, TEST_TIMEOUT);
    held.release();
    h.settle();
    assert_eq!(sent.path, guarded);
    check_replacement(&mut h, "worker", false);
    h.finish();
}

#[gpui::test]
fn clearing_an_old_revocation_keeps_the_replacement_notice(cx: &mut gpui::TestAppContext) {
    let mut record = worker_access_with_restart_context();
    record["restart_context"]["revocation_pending"] = json!(true);
    let mut h = open_restart_harness(cx, "replaced-revocation", &record);
    home_checks_access(&h);
    let held = h.hold_roster();
    record["restart_context"]["registration_id"] = json!(NEW);
    record["restart_context"]["revocation_pending"] = json!(false);
    extras::serve(&mut h, &record);
    h.core.route(
        "PUT",
        &format!(
            "/api/agents/worker/capabilities/docker?expected_registration_id={RESTART_REG_ID}"
        ),
        FakeReply::refused(409, "registration_changed", "Registered again."),
    );
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.notice = Some(Notice {
                text: "Revocation pending.".into(),
                refused: false,
                revocation_for: Some("worker".into()),
            });
            pane.send(
                "access-capability-docker".into(),
                Change::Capability(pane.chosen("worker"), Capability::Docker, true),
                cx,
            );
        })
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_sending()
    });
    draw_window(&mut h.visual);
    let refused = replacement(&["worker".into()]);
    assert_eq!(h.lines(&refused), 1);
    held.release();
    h.settle();
    assert_listed(&h, "worker", NEW);
    h.window
        .read_with(&h.visual, |pane, _| {
            let access = pane.agent_access("worker").unwrap();
            assert_eq!(
                access.restart_context.unwrap().revocation_pending,
                Some(false)
            );
        })
        .unwrap();
    assert_eq!(h.lines(&refused), 1);
    h.finish();
}

#[gpui::test]
fn a_late_browser_grant_warning_survives_the_new_agents_detail(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_browsers_on_youtube(cx, "late-browser-grant");
    home_checks_access(&h);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.show(Shown::Agents, window, cx);
            pane.notice = Some(Notice {
                text: "Revocation pending.".into(),
                refused: false,
                revocation_for: Some("worker".into()),
            });
        })
        .unwrap();
    h.select("reviewer");
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.show(Shown::Browsers, window, cx)
        })
        .unwrap();
    h.settle();

    let path = format!("/api/agents/worker/grant?expected_registration_id={WORKER}");
    h.core.route("POST", &path, FakeReply::ok(&h.worker_access));
    let (reply, gate) = futures::channel::oneshot::channel();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.change_gate = Some(gate);
            let browser = &pane.browsing.detail.as_ref().unwrap().browser;
            let grant = browsers::browser_grant(browser);
            pane.browsing.pending_browser_user = Some((browser.id.clone(), "worker".into()));
            pane.send(
                "access-browser-user-add-worker".into(),
                Change::Grant(pane.chosen("worker"), grant),
                cx,
            );
        })
        .unwrap();
    drive_until_request(&h.core, &mut h.visual, 0, "POST", &path, TEST_TIMEOUT);

    let mut fresh = worker_access_with_restart_context();
    fresh["restart_context"]["registration_id"] = json!(NEW);
    extras::serve(&mut h, &fresh);
    h.window
        .read_with(&h.visual, |pane, _| pane.agents.read_now())
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.chosen("worker").registration_id.as_deref() == Some(NEW)
    });

    // Keep the next poll from overtaking the detail triggered by the old
    // success. Deliver that detail once the warning has been drawn.
    let roster = h.hold_roster();
    let (detail, gate) = futures::channel::oneshot::channel();
    h.window
        .update(&mut h.visual, |pane, _, _| {
            pane.record_gates.push_back(gate)
        })
        .unwrap();
    let cursor = h.core.request_cursor();
    reply.send(()).unwrap();
    drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "GET",
        extras::RECORD,
        TEST_TIMEOUT,
    );
    draw_window(&mut h.visual);
    let warning = registered_again("worker").message;
    assert_eq!(h.lines(&warning), 1);
    detail.send(()).unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.records_reading.contains("worker")
    });
    roster.release();
    h.settle();
    h.window
        .read_with(&h.visual, |pane, _| {
            let access = pane.agent_access("worker").unwrap();
            let context = access.restart_context.unwrap();
            assert_eq!(context.registration_id, NEW);
            assert_eq!(context.revocation_pending, Some(false));
        })
        .unwrap();
    assert_eq!(h.lines(&warning), 1);
    h.finish();
}

#[gpui::test]
fn scope_removal_checks_the_other_agent_too(cx: &mut gpui::TestAppContext) {
    let mut h = open(cx);
    let path = "/api/agents/worker/scope/agents/reviewer";
    let guarded = format!(
        "{path}?expected_registration_id={WORKER}&expected_target_registration_id={REVIEWER}"
    );
    let mut removed = h.worker_access.clone();
    removed["target_scope"]["agents"] = json!([]);
    h.core.route("DELETE", path, FakeReply::ok(removed));
    h.core
        .route("DELETE", &guarded, registration_changed("reviewer"));
    h.visual.simulate_resize(gpui::size(px(1000.0), px(2400.0)));
    h.open_fold(agents::Fold::Manages);
    let held = replace_unseen(&mut h, "reviewer");
    h.click("access-scope-agent-reviewer-remove");
    let sent = drive_until_request_prefix(&h.core, &mut h.visual, 0, "DELETE", path, TEST_TIMEOUT);
    held.release();
    h.settle();
    assert_eq!(sent.path, guarded);
    check_replacement(&mut h, "reviewer", false);
    h.finish();
}

fn assert_listed(h: &AccessHarness, name: &str, registration: &str) {
    let shown = h
        .window
        .read_with(&h.visual, |pane, _| pane.chosen(name).registration_id)
        .unwrap();
    assert_eq!(shown.as_deref(), Some(registration));
}

fn press_remove_across_replacement(cx: &mut gpui::TestAppContext, name: &str, original: &str) {
    const REMOVE: &str = "access-scope-agent-reviewer-remove";
    let mut h = open(cx);
    h.visual.simulate_resize(gpui::size(px(1000.0), px(2400.0)));
    h.open_fold(agents::Fold::Manages);
    assert_listed(&h, name, original);
    let at = h.visual.debug_bounds(REMOVE).unwrap().center();
    let left = gpui::MouseButton::Left;
    h.visual
        .simulate_mouse_down(at, left, gpui::Modifiers::none());
    replace_at_core(&h, name);
    h.read_list();
    assert_listed(&h, name, NEW);
    let now = h.visual.debug_bounds(REMOVE).expect("Remove stays visible");
    assert!(now.contains(&at), "{now:?} is not where the press began");
    h.visual
        .simulate_mouse_up(at, left, gpui::Modifiers::none());
    h.settle();
    for request in h.core.requests() {
        assert_ne!(request.method, "DELETE", "{}", request.path);
    }
    h.finish();
}

#[gpui::test]
fn scope_removal_cancels_a_press_when_the_member_changes(cx: &mut gpui::TestAppContext) {
    press_remove_across_replacement(cx, "reviewer", REVIEWER);
}

#[gpui::test]
fn scope_removal_cancels_a_press_when_the_owner_changes(cx: &mut gpui::TestAppContext) {
    press_remove_across_replacement(cx, "worker", WORKER);
}

#[gpui::test]
fn replacing_the_page_agent_closes_its_superior_menu(cx: &mut gpui::TestAppContext) {
    let mut h = open(cx);
    h.visual.simulate_resize(gpui::size(px(1100.0), px(1600.0)));
    h.open_fold(agents::Fold::Role);
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.menu = Some(Menu::Superior);
            cx.notify();
        })
        .unwrap();
    h.read_list();
    assert_listed(&h, "worker", WORKER);
    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(pane.menu, Some(Menu::Superior));
        })
        .unwrap();
    replace_at_core(&h, "worker");
    h.read_list();
    assert_listed(&h, "worker", NEW);
    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(pane.selected.as_deref(), Some("worker"));
            assert_eq!(pane.menu, None, "the replacement inherited the open menu");
        })
        .unwrap();
    assert_eq!(h.lines("worker was replaced. Choose again."), 1);
    h.finish();
}

#[gpui::test]
fn replacing_an_agent_explains_the_loss_of_its_saved_add_draft(cx: &mut gpui::TestAppContext) {
    let mut h = open(cx);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_add(Adding::Repository(RepositoryAccess::Write), window, cx);
            pane.set_add_field("example/docs", cx);
        })
        .unwrap();
    h.select("reviewer");
    let draft = ("worker".to_owned(), Slot::Repository);
    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(pane.add_drafts[&draft].text, "example/docs");
        })
        .unwrap();
    replace_at_core(&h, "worker");
    h.read_list();
    assert_listed(&h, "worker", NEW);
    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(pane.selected.as_deref(), Some("reviewer"));
            assert!(!pane.add_drafts.contains_key(&draft));
        })
        .unwrap();
    assert_eq!(h.lines("worker was replaced. Choose again."), 1);
    h.finish();
}

fn open_role_confirmation(h: &mut AccessHarness, name: &str) {
    h.core.route(
        "GET",
        "/api/roles/coordinator/defaults",
        FakeReply::ok(coordinator_defaults_json()),
    );
    h.open_fold(agents::Fold::Role);
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.start_place(pane.chosen(name), Role::Coordinator, cx);
        })
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.placing
            .as_ref()
            .is_some_and(|p| p.agent.name == name && matches!(p.defaults, Some(Ok(_))))
    });
    draw_window(&mut h.visual);
}

#[gpui::test]
fn replacing_the_superior_cancels_a_pending_role_change(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_with(cx, "role-superior", r#"{"items":[]}"#, |list| {
        list["items"][0]["role"] = json!("main");
        list["items"][0]["superior"] = json!("reviewer");
    });
    assert_listed(&h, "reviewer", REVIEWER);
    h.window
        .update(&mut h.visual, |pane, _, _| {
            pane.notice = Some(Notice {
                text: "The previous change was refused.".into(),
                refused: true,
                revocation_for: None,
            });
        })
        .unwrap();
    open_role_confirmation(&mut h, "worker");
    replace_at_core(&h, "reviewer");
    h.read_list();
    assert_listed(&h, "reviewer", NEW);
    h.window
        .read_with(&h.visual, |pane, _| {
            let worker = pane.model.as_ref().unwrap().agent("worker").unwrap();
            assert_eq!(worker.superior.as_deref(), Some("reviewer"));
            assert!(pane.placing.is_none(), "the old role confirmation survived");
        })
        .unwrap();
    assert_eq!(h.lines("The previous change was refused."), 1);
    assert_eq!(h.lines("reviewer was replaced. Choose again."), 1);
    h.finish();
}

#[gpui::test]
fn a_late_role_refusal_preserves_another_agents_confirmation(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_with(cx, "late-role", r#"{"items":[]}"#, |list| {
        list["items"][0]["role"] = json!("main");
        list["items"][0]["superior"] = Value::Null;
    });
    home_checks_access(&h);
    open_role_confirmation(&mut h, "worker");
    let path = format!("/api/agents/worker/place?expected_registration_id={WORKER}");
    h.core.route(
        "PUT",
        &path,
        FakeReply::refused(409, "registration_changed", "Registered again."),
    );
    let (release, gate) = futures::channel::oneshot::channel();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.change_gate = Some(gate);
            pane.send(
                "access-role".into(),
                Change::Place(pane.chosen("worker"), Role::Coordinator, None),
                cx,
            );
        })
        .unwrap();
    drive_until_request(&h.core, &mut h.visual, 0, "PUT", &path, TEST_TIMEOUT);
    h.select("reviewer");
    open_role_confirmation(&mut h, "reviewer");
    replace_at_core(&h, "worker");
    release.send(()).unwrap();
    h.settle();
    check_replacement(&mut h, "worker", false);
    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(
                pane.placing.as_ref().map(|p| &p.agent),
                Some(&pane.chosen("reviewer"))
            );
        })
        .unwrap();
    h.finish();
}

#[gpui::test]
fn a_bulk_refresh_distinguishes_removal_from_replacement(cx: &mut gpui::TestAppContext) {
    let mut h = open(cx);
    h.window.update(&mut h.visual, choose_bulk).unwrap();
    h.agents_json["items"].as_array_mut().unwrap().pop();
    replace_at_core(&h, "worker");
    h.read_list();
    assert_listed(&h, "worker", NEW);
    h.window
        .read_with(&h.visual, |pane, _| {
            assert!(pane.model.as_ref().unwrap().agent("reviewer").is_none());
            assert!(pane.bulk.as_ref().unwrap().agents.is_empty());
        })
        .unwrap();
    assert_eq!(h.lines("reviewer is no longer listed."), 1);
    assert_eq!(h.lines("worker was replaced. Choose again."), 1);
    h.finish();
}

#[gpui::test]
fn a_held_apply_never_sends_a_reduced_selection(cx: &mut gpui::TestAppContext) {
    const APPLY: &str = "access-bulk-apply";
    let mut h = open(cx);
    h.visual.simulate_resize(gpui::size(px(1400.0), px(1400.0)));
    h.window.update(&mut h.visual, choose_bulk).unwrap();
    draw_window(&mut h.visual);
    let at = h.visual.debug_bounds(APPLY).unwrap().center();
    let left = gpui::MouseButton::Left;
    h.visual
        .simulate_mouse_down(at, left, gpui::Modifiers::none());
    replace_at_core(&h, "reviewer");
    h.read_list();
    assert_listed(&h, "reviewer", NEW);
    // The notice can move the button. Release over Apply again.
    let now = h.visual.debug_bounds(APPLY).unwrap().center();
    h.visual
        .simulate_mouse_up(now, left, gpui::Modifiers::none());
    h.settle();
    assert!(
        !h.core
            .requests()
            .iter()
            .any(|r| r.path == "/api/access/bulk")
    );
    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(pane.bulk.as_ref().unwrap().agents, [pane.chosen("worker")]);
        })
        .unwrap();
    assert_eq!(h.lines("reviewer was replaced. Choose again."), 1);
    h.finish();
}

#[gpui::test]
fn bulk_only_changes_the_agent_still_registered(cx: &mut gpui::TestAppContext) {
    let mut h = open(cx);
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
    let (release, gate) = futures::channel::oneshot::channel();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.change_gate = Some(gate);
            choose_bulk(pane, window, cx);
        })
        .unwrap();
    let held = replace_unseen(&mut h, "reviewer");
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.apply_bulk(cx))
        .unwrap();
    let sent = drive_until_request(
        &h.core,
        &mut h.visual,
        0,
        "POST",
        "/api/access/bulk",
        TEST_TIMEOUT,
    );
    // The new agent is already listed when the old choice's refusal arrives.
    held.release();
    h.window
        .read_with(&h.visual, |pane, _| pane.agents.read_now())
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.chosen("reviewer").registration_id.as_deref() == Some(NEW)
    });
    release.send(()).unwrap();
    h.settle();
    assert_eq!(
        sent.json()["expected_registration_ids"],
        json!({"worker":WORKER,"reviewer":REVIEWER})
    );
    check_replacement(&mut h, "reviewer", true);
    h.finish();
}

#[gpui::test]
fn one_missing_registration_withholds_the_whole_bulk_edit(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_with(cx, "missing-id", r#"{"items":[]}"#, |list| {
        list["items"][1]["registration_id"] = Value::Null;
    });
    let mut home = h.core.identity_json();
    home["capabilities"] = json!(["agent_access_registration_v1"]);
    h.core
        .route("GET", "/api/profile/home", FakeReply::ok(home));
    h.window.update(&mut h.visual, choose_bulk).unwrap();
    let held = replace_unseen(&mut h, "reviewer");
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.apply_bulk(cx))
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.is_sending()
    });
    held.release();
    h.settle();
    assert!(
        !h.core
            .requests()
            .iter()
            .any(|r| r.path == "/api/access/bulk")
    );
    h.window
        .read_with(&h.visual, |pane, _| {
            let said = &pane.notice.as_ref().unwrap().text;
            assert!(
                said.contains("reviewer")
                    && said.contains("Nothing was sent")
                    && said.contains("Choose again")
            );
            assert_eq!(
                pane.chosen("reviewer").registration_id.as_deref(),
                Some(NEW)
            );
            let chosen = &pane.bulk.as_ref().unwrap().agents;
            assert_eq!(chosen, &[pane.chosen("worker")]);
        })
        .unwrap();
    h.finish();
}

#[gpui::test]
fn only_an_older_home_or_an_absent_capability_allows_names(cx: &mut gpui::TestAppContext) {
    let core = FakeCore::start_listing("local", &["agent_access_registration_v1"]);
    let mut h = AccessHarness::open_on(cx, core, r#"{"items":[]}"#, |_| {});
    let path = "/api/agents/worker/capabilities/docker";
    h.core.route("PUT", path, FakeReply::ok(&h.worker_access));
    let mut older = h.core.identity_json();
    older["capabilities"] = json!([]);
    let moving = Error::HomeMoving { retry_after: 1 }.home_refusal().unwrap();
    let moved = Error::HomeMoved.home_refusal().unwrap();
    for (reply, reason) in [
        (FakeReply::ok(older), None),
        (
            FakeReply::refused(404, "not_found", "the API has no such route"),
            None,
        ),
        (
            FakeReply::refused(404, "not_found", "No such browser."),
            Some("No such browser."),
        ),
        (
            FakeReply::refused(503, "home_unreachable", "Home is unreachable."),
            Some("unreachable"),
        ),
        (
            FakeReply::refused(503, "home_moving", "Moving."),
            Some(moving),
        ),
        (FakeReply::refused(409, "home_moved", "Moved."), Some(moved)),
        (
            FakeReply::ok(json!({"profile_id":h.core.profile_id()})),
            Some("capabilities"),
        ),
        (
            FakeReply::ok(json!({"profile_id":"other","capabilities":[]})),
            Some("another profile"),
        ),
        (FakeReply::none(), Some("Nothing was sent")),
    ] {
        h.core.enqueue("GET", "/api/profile/home", reply);
        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.send(
                    "access-capability-docker".into(),
                    Change::Capability(pane.chosen("worker"), Capability::Docker, true),
                    cx,
                );
            })
            .unwrap();
        h.settle();
        let requests = h.core.requests();
        let writes: Vec<_> = requests[cursor..]
            .iter()
            .filter(|r| r.method == "PUT")
            .collect();
        if let Some(reason) = reason {
            assert!(writes.is_empty(), "{reason}");
            h.window
                .read_with(&h.visual, |pane, _| {
                    let said = &pane.notice.as_ref().unwrap().text;
                    assert!(said.contains(reason), "{said}");
                    if reason == moving || reason == moved {
                        assert_eq!(said, reason);
                    }
                    assert!(pane.agent_access("worker").unwrap().writable());
                })
                .unwrap();
        } else {
            assert_eq!(writes.len(), 1);
            assert_eq!(writes[0].path, path);
            assert_eq!(writes[0].body.as_slice(), br#"{"enabled":true}"#);
        }
    }
    h.finish();
}

/// An agent chosen for a site in its menu is the one the menu showed. Once
/// another has its name, Core refuses the change, the card says so, and the one
/// listed then can be chosen.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_site_goes_only_to_the_agent_its_menu_showed(cx: &mut gpui::TestAppContext) {
    const HOST: &str = "docs.example.org";
    const ADD: &str = "access-site-agent-signed-in-browser-docs.example.org-2-add-worker";
    let core = FakeCore::start_listing("site-replaced", &["browser_site_registration_v1"]);
    let mut detail: Value = serde_json::from_str(DEFAULT_HELD_FIXTURE).unwrap();
    detail["browser"]["machine"] = json!("5f2c9e0d1b7a4e38");
    let listed = detail["browser"].clone();
    let mut h = AccessHarness::open_listed_browser_on(cx, core, &detail.to_string(), &listed);
    h.visual.simulate_resize(gpui::size(px(1100.0), px(2400.0)));
    let site = format!("{DEFAULT_PATH}/sites/{HOST}");
    let choose = |h: &mut AccessHarness| {
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                let mut hasher = std::hash::DefaultHasher::new();
                std::hash::Hash::hash(&(DEFAULT_ID, HOST), &mut hasher);
                pane.menu = Some(Menu::SiteAgent(std::hash::Hasher::finish(&hasher)));
                cx.notify();
            })
            .unwrap();
        draw_window(&mut h.visual);
        let at = h.visual.debug_bounds(ADD).expect("the worker is offered");
        let cursor = h.core.request_cursor();
        h.visual
            .simulate_click(at.center(), gpui::Modifiers::none());
        drive_until_request(&h.core, &mut h.visual, cursor, "PUT", &site, TEST_TIMEOUT).json()
    };
    let sent_for = |registration: &str| {
        json!({
            "agents": ["writer", "worker"], "allow_all_agents": true, "expected_revision": 2,
            "expected_registration_ids": { "worker": registration },
        })
    };

    let held = replace_unseen(&mut h, "worker");
    h.core.enqueue("PUT", &site, registration_changed("worker"));
    assert_eq!(choose(&mut h), sent_for(WORKER));
    held.release();
    h.settled();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        let worker = pane.model.as_ref().and_then(|model| model.agent("worker"));
        worker.is_some_and(|worker| worker.registration_id.as_deref() == Some(NEW))
            && pane.browsing.detail_fresh
    });
    h.settle();
    h.window
        .read_with(&h.visual, |pane, cx| {
            assert_eq!(
                refused(pane, DEFAULT_ID, cx),
                Some("worker was removed or replaced. The site was not given. Choose again.")
            );
        })
        .unwrap();

    h.core.enqueue("PUT", &site, FakeReply::ok(&detail));
    assert_eq!(choose(&mut h), sent_for(NEW));
    h.settled();
    h.finish();
}
