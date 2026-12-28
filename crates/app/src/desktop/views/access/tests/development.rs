//! Development access through the drawn pane and a fake Core.
use super::{
    extras::{RECORD, changes_sent, list_as, own_record},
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
        let row = &mut agents["items"][0];
        list_as(row, record);
        row["mode"] = record["mode"].clone();
        row["execution_access"] = record["execution_access"].clone();
    });
    h.visual.simulate_resize(gpui::size(px(1100.0), px(1600.0)));
    h.core.route("GET", RECORD, FakeReply::ok(record));
    h.settle();
    let cursor = h.core.request_cursor();
    h.click(ROW);
    h.settle();
    assert_eq!(h.reads_of_worker(cursor), 1);
    h
}

fn change(h: &mut AccessHarness, reply: &Value, enabled: bool) {
    h.core.enqueue("PUT", PUT, FakeReply::ok(reply));
    h.core.route("GET", RECORD, FakeReply::ok(reply));
    list_as(&mut h.agents_json["items"][0], reply);
    h.core
        .route("GET", "/api/agents", FakeReply::ok(&h.agents_json));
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
    h.core.route("GET", RECORD, FakeReply::ok(&on));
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
    repeated_lists(cx, false);
    repeated_lists(cx, true);
}

fn repeated_lists(cx: &mut gpui::TestAppContext, protect_grants: bool) {
    let core = FakeCore::start_listing("development-overtaken", &["development_access_v1"]);
    let mut h = AccessHarness::open_on(cx, core, r#"{"items":[]}"#, |_| {});
    h.visual.simulate_resize(gpui::size(px(1100.0), px(1600.0)));
    h.settle();
    let on = own_record(fixture!("agent-access-development-on.json"));
    h.worker_access["development_access"] = on["development_access"].clone();
    h.core.route("GET", RECORD, FakeReply::ok(&h.worker_access));

    // Deliver up to three replies. Keep a fourth, if requested, parked so
    // the test cannot pass just because we stopped sending newer lists.
    let (releases, gates): (Vec<_>, _) =
        (0..4).map(|_| futures::channel::oneshot::channel()).unzip();
    let cursor = h.core.request_cursor();
    let revision = h
        .window
        .update(&mut h.visual, |pane, _, _| {
            let shown = pane.agent_access("worker").unwrap();
            assert!(shown.complete() && shown.development_access.is_none());
            pane.record_gates = gates;
            shown.revision
        })
        .unwrap();
    let mut releases = releases.into_iter();
    h.click(ROW);
    h.visual.run_until_parked();
    for (index, release) in releases.by_ref().take(3).enumerate() {
        if !h
            .window
            .read_with(&h.visual, |pane, _| pane.records_reading.contains("worker"))
            .unwrap()
        {
            break;
        }
        assert_eq!(h.reads_of_worker(cursor), index + 1);
        // The verification still reports both grants active. Its detail-only
        // settings must land without reviving either grant.
        if protect_grants && index == 1 {
            let grants = &mut h.agents_json["items"][0]["execution_access"]["grants"];
            grants[0]["status"] = json!("unknown");
            grants[1]["status"] = json!("revocation_pending");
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
                assert!(pane.model.as_ref().unwrap().overview_fresh && shown.complete());
                assert_eq!(shown.revision, revision);
            })
            .unwrap();
        release.send(()).unwrap();
        h.visual.run_until_parked();
    }
    draw_window(&mut h.visual);
    let shown = h.lines("Saved on. On in the running session.");
    let reads = h.reads_of_worker(cursor);
    if protect_grants {
        h.window
            .read_with(&h.visual, |pane, _| {
                let grants = pane.agent_access("worker").unwrap().execution_access.grants;
                assert_eq!(grants[0].status, GrantStatus::Unknown);
                assert_eq!(grants[1].status, GrantStatus::RevocationPending);
            })
            .unwrap();
    }
    h.finish();
    assert_eq!(
        (reads, shown),
        (2, 1),
        "(detail GETs, lines showing Development Access on)"
    );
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
