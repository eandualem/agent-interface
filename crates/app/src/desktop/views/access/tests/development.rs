//! Development access through the drawn pane and a fake Core.
use super::{
    extras::{RECORD, changes_sent, own_record, serve},
    *,
};

const ROW: &str = "access-fold-Development Access";
const SWITCH: &str = "access-development";
const PUT: &str = "/api/agents/worker/development-access";

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../../roster/src/profiles/access/fixtures/",
            $name
        ))
    };
}

fn open(cx: &mut gpui::TestAppContext, label: &str, record: &Value) -> AccessHarness {
    let core = FakeCore::start_listing(label, &["development_access_v1"]);
    let mut h = AccessHarness::open_on(cx, core, r#"{"items":[]}"#, |agents| {
        list_as(&mut agents["items"][0], record);
    });
    h.visual.simulate_resize(gpui::size(px(1100.0), px(1600.0)));
    h.core.route("GET", RECORD, FakeReply::ok(record));
    h.settle();
    let held = h.hold_roster();
    let cursor = h.core.request_cursor();
    h.click(ROW);
    h.settle();
    assert_eq!(h.reads_of_worker(cursor), 1);
    held.release();
    h
}

fn change(h: &mut AccessHarness, reply: &Value, enabled: bool) {
    h.put_record(PUT, reply, FakeReply::ok(reply));
    let cursor = h.core.request_cursor();
    h.click(SWITCH);
    h.settle();
    assert_eq!(
        changes_sent(h, cursor),
        [(
            "PUT".to_owned(),
            PUT.to_owned(),
            json!({"enabled": enabled})
        )]
    );
}

#[gpui::test]
fn enabling_development_access_waits_for_restart_and_keeps_command_grants(
    cx: &mut gpui::TestAppContext,
) {
    let commands = own_record(fixture!("agent-access-commands.json"));
    let active = &commands["execution_access"]["grants"].as_array().unwrap()[..2];
    let with_commands = |text| {
        let mut record = own_record(text);
        record["execution_access"]["grants"] = json!(active);
        record
    };
    let off = with_commands(fixture!("agent-access-extras-default.json"));
    let mut h = open(cx, "development", &off);
    assert!(!h.drawn("access-fold-CLI extras"));
    assert!(h.drawn("access-fold-Approved commands"));
    assert_eq!(h.lines("Saved off. Off in the running session."), 1);
    for path in off["development_access"]["read_only"].as_array().unwrap() {
        assert_eq!(h.lines(path.as_str().unwrap()), 1);
    }
    assert_eq!(
        h.lines(
            "No extra writable folders: it keeps its workspace, private home and temporary \
             folder."
        ),
        1
    );
    let grants = |h: &AccessHarness| {
        h.window
            .read_with(&h.visual, |pane, _| {
                pane.agent_access("worker").unwrap().execution_access.grants
            })
            .unwrap()
    };
    let before = grants(&h);
    assert_eq!(before.len(), 2);
    for (status, error) in [
        (
            403,
            fixture!("error-outside-authority-development-access.json"),
        ),
        (422, fixture!("error-development-access-unsandboxed.json")),
    ] {
        h.core.enqueue("PUT", PUT, FakeReply::raw(status, error));
        h.click(SWITCH);
        h.settle();
        let body: Value = serde_json::from_str(error).unwrap();
        h.window
            .read_with(&h.visual, |pane, _| {
                assert_eq!(
                    pane.notice_text(),
                    Some((body["detail"]["message"].as_str().unwrap(), true))
                );
            })
            .unwrap();
        assert_eq!(h.lines("Saved off. Off in the running session."), 1);
    }
    let pending = with_commands(fixture!("agent-access-extras-controls.json"));
    change(&mut h, &pending, true);
    assert_eq!(h.lines("Saved on. Off in the running session."), 1);
    assert_eq!(h.lines("• Development Access will turn on"), 1);
    assert_eq!(grants(&h), before);
    let on = with_commands(fixture!("agent-access-development-on.json"));
    serve(&mut h, &on);
    h.read_worker();
    assert_eq!(h.lines("Saved on. On in the running session."), 1);
    assert_eq!(h.lines("• Development Access will turn on"), 0);
    assert_eq!(grants(&h), before);
    h.finish();
}

#[gpui::test]
fn unavailable_explains_why_and_allows_only_turning_off(cx: &mut gpui::TestAppContext) {
    let native = own_record(fixture!("agent-access-development-unavailable.json"));
    let mut h = open(cx, "development-native", &native);
    assert_eq!(
        h.lines(native["development_access"]["note"].as_str().unwrap()),
        1
    );
    assert_eq!(h.lines("Saved off. Current access unknown."), 1);
    let cursor = h.core.request_cursor();
    h.click(SWITCH);
    h.settle();
    assert!(changes_sent(&h, cursor).is_empty());
    h.finish();

    let mut offline = own_record(fixture!("agent-access-machine-offline.json"));
    let mut h = open(cx, "development-offline", &offline);
    assert_eq!(
        h.lines(offline["development_access"]["note"].as_str().unwrap()),
        1
    );
    assert_eq!(h.lines("Saved on. Agent stopped."), 1);
    offline["development_access"]["enabled"] = json!(false);
    offline["revision"] = json!(4);
    offline["restart_context"]["access_revision"] = json!(4);
    change(&mut h, &offline, false);
    assert_eq!(h.lines("Saved off. Agent stopped."), 1);
    h.finish();
}

#[gpui::test]
fn repeated_same_revision_lists_cannot_starve_the_selected_record(cx: &mut gpui::TestAppContext) {
    repeated_lists(cx, DuringVerification::Unchanged);
    repeated_lists(cx, DuringVerification::ProtectGrants);
}

#[gpui::test]
fn repeated_lists_cannot_keep_an_incomplete_record_read_only(cx: &mut gpui::TestAppContext) {
    repeated_lists(cx, DuringVerification::RestoresIncomplete);
}

#[gpui::test]
fn an_overtaken_record_that_names_no_registration_restores_no_incomplete_one(
    cx: &mut gpui::TestAppContext,
) {
    repeated_lists(cx, DuringVerification::NamesNoRegistration);
}

#[gpui::test]
fn a_grant_becoming_unknown_during_verification_refreshes_launch_settings(
    cx: &mut gpui::TestAppContext,
) {
    repeated_lists(cx, DuringVerification::BecomesUnknown);
}

#[gpui::test]
fn a_grant_returning_during_verification_refreshes_launch_settings(cx: &mut gpui::TestAppContext) {
    repeated_lists(cx, DuringVerification::Returns);
}

enum DuringVerification {
    Unchanged,
    RestoresIncomplete,
    NamesNoRegistration,
    ProtectGrants,
    BecomesUnknown,
    Returns,
}

fn repeated_lists(cx: &mut gpui::TestAppContext, change: DuringVerification) {
    use DuringVerification::*;
    let core = FakeCore::start_listing("development-overtaken", &["development_access_v1"]);
    let mut h = AccessHarness::open_on(cx, core, r#"{"items":[]}"#, |agents| {
        if matches!(change, Returns) {
            agents["items"][0]["execution_access"]["grants"][0]["status"] = json!("unknown");
        }
    });
    h.visual.simulate_resize(gpui::size(px(1100.0), px(1600.0)));
    h.settle();
    let on = own_record(fixture!("agent-access-development-on.json"));
    h.worker_access["development_access"] = on["development_access"].clone();
    if matches!(change, RestoresIncomplete) {
        let mut context = on["restart_context"].clone();
        context["registration_id"] = h.worker_access["registration_id"].clone();
        context["access_revision"] = h.worker_access["access_revision"].clone();
        h.worker_access["restart_context"] = context;
    }
    h.core.route("GET", RECORD, FakeReply::ok(&h.worker_access));

    let incomplete = matches!(change, RestoresIncomplete | NamesNoRegistration);
    // For the launch change let the fresh detail arrive last. For the
    // starvation cases overtake even the third reply and park any fourth.
    let launch_changed = matches!(change, BecomesUnknown | Returns);
    let held = if launch_changed { 2 } else { 4 };
    let (releases, gates): (Vec<_>, _) = (0..held)
        .map(|_| futures::channel::oneshot::channel())
        .unzip();
    let cursor = h.core.request_cursor();
    let revision = h
        .window
        .update(&mut h.visual, |pane, _, _| {
            let shown = pane.agent_access("worker").unwrap();
            assert!(shown.complete() && shown.development_access.is_none());
            pane.record_gates = gates;
            if incomplete {
                // As after a change whose answer was lost.
                let seq = crate::roster::next_read_seq();
                let model = pane.model.as_mut().unwrap();
                assert!(model.apply_for_seq("worker", None, seq));
            }
            shown.revision
        })
        .unwrap();
    let mut releases = releases.into_iter();
    let mut roster = None;
    h.click(ROW);
    h.visual.run_until_parked();
    // The roster is read again all the time, and any list can start one more
    // read. Its gate stays here, closed: a read nothing overtakes restores the
    // record, whatever it names.
    for index in 0..held.min(3) {
        if !h
            .window
            .read_with(&h.visual, |pane, _| pane.records_reading.contains("worker"))
            .unwrap()
        {
            break;
        }
        assert_eq!(h.reads_of_worker(cursor), index + 1);
        if index == 1 && !incomplete && !matches!(change, Unchanged) {
            let grants = &mut h.agents_json["items"][0]["execution_access"]["grants"];
            if launch_changed {
                let status = if matches!(change, Returns) {
                    "active_in_launch"
                } else {
                    "unknown"
                };
                grants[0]["status"] = json!(status);
                h.worker_access["execution_access"]["grants"][0]["status"] = json!(status);
                h.worker_access["development_access"]["live"] = json!(false);
                h.core.route("GET", RECORD, FakeReply::ok(&h.worker_access));
            } else {
                // Both details still say active. Even the fresh one must
                // respect the newer list without starting a fourth read.
                grants[0]["status"] = json!("unknown");
                grants[1]["status"] = json!("revocation_pending");
            }
            h.core
                .route("GET", "/api/agents", FakeReply::ok(&h.agents_json));
        }
        let after = crate::roster::next_read_seq();
        h.window
            .read_with(&h.visual, |pane, _| pane.agents.read_now())
            .unwrap();
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            pane.listing_seq > after
        });
        h.window
            .read_with(&h.visual, |pane, _| {
                let shown = pane.agent_access("worker").unwrap();
                assert!(pane.model.as_ref().unwrap().overview_fresh);
                assert_eq!(shown.complete(), !incomplete);
                assert_eq!(shown.revision, revision);
            })
            .unwrap();
        if index == 1 && launch_changed {
            // A list that overtakes the fresh detail too keeps the safer
            // status, and the one after it rightly asks once more.
            roster = Some(h.hold_roster());
        }
        releases.next().unwrap().send(()).unwrap();
        h.visual.run_until_parked();
    }
    if launch_changed {
        h.settle();
    }
    draw_window(&mut h.visual);
    let shown = (
        h.lines("Saved on. On in the running session."),
        h.lines("Saved on. Off in the running session."),
    );
    let reads = h.reads_of_worker(cursor);
    drop(roster);
    let writable = h
        .window
        .read_with(&h.visual, |pane, _| {
            pane.agent_access("worker").unwrap().writable()
        })
        .unwrap();
    assert_eq!(writable, !matches!(change, NamesNoRegistration));
    if !writable {
        return h.finish();
    }
    if matches!(change, ProtectGrants) {
        h.window
            .read_with(&h.visual, |pane, _| {
                let grants = pane.agent_access("worker").unwrap().execution_access.grants;
                assert_eq!(grants[0].status, GrantStatus::Unknown);
                assert_eq!(grants[1].status, GrantStatus::RevocationPending);
            })
            .unwrap();
    }
    h.finish();
    assert_eq!(shown, if launch_changed { (0, 1) } else { (1, 0) });
    // Initial read, verification and, only for changed grants, one fresh verification.
    let settled = matches!(change, Unchanged | RestoresIncomplete);
    assert_eq!(reads, if settled { 2 } else { 3 });
}

#[gpui::test]
fn only_the_selected_agents_detail_supplies_the_folders_and_switch(cx: &mut gpui::TestAppContext) {
    let mut record = own_record(fixture!("agent-access-development-on.json"));
    let state = &mut record["development_access"];
    state["read_only"] = json!(["/tools"]);
    state["writable"] = json!(["/build"]);
    state["note"] = json!("Only some tools are available.");
    let mut h = open(cx, "development-detail", &record);
    h.read_list();
    for line in ["/tools", "/build", "Only some tools are available."] {
        assert_eq!(h.lines(line), 1);
    }
    assert_eq!(h.lines("/opt/homebrew"), 0);
    assert!(h.drawn(SWITCH));
    h.core.route("GET", RECORD, FakeReply::raw(500, "{}"));
    h.read_worker();
    assert!(!h.drawn(SWITCH));
    assert_eq!(h.lines("/tools"), 0);
    record["development_access"]
        .as_object_mut()
        .unwrap()
        .remove("writable");
    let missing_writable = record.clone();
    record.as_object_mut().unwrap().remove("development_access");
    let missing = record.clone();
    record["development_access"] = json!({"enabled": true});
    for detail in [missing_writable, missing, record] {
        h.core.route("GET", RECORD, FakeReply::ok(&detail));
        h.read_worker();
        assert!(h.drawn(ROW));
        assert!(!h.drawn(SWITCH));
    }
    h.finish();
}
