//! The CLI extras row, through the drawn pane and a fake Core.
use super::*;
use crate::desktop::agent_status::LiveAgents;
use agent_interface_roster::{ProfileMachine, Snapshot};

pub(super) const RECORD: &str = "/api/agents/worker/access";
const MACHINE: &str = "5f2c9e0d1b7a4e38";
const LACKS: &str = "The running session does not have them.";
const HAS: &str = "The running session has them.";
const UNKNOWN: &str = "Whether the running session has them is not known.";
const NEXT: &str = "The saved choice applies at the next start.";
const MAY_NOT_HOLD: &str = "The next start uses the saved choice, but it may not hold.";

macro_rules! extras_fixture {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../../roster/src/profiles/access/fixtures/",
            $name
        ))
    };
}

/// A fixture's record as the worker's own.
pub(super) fn own_record(fixture: &str) -> Value {
    let mut record: Value = serde_json::from_str(fixture).unwrap();
    record["name"] = json!("worker");
    record["consequences"] = Value::Object(all_consequences());
    record
}

/// Nothing is allowed, all of it holds, and the session has none.
fn default_record() -> Value {
    own_record(extras_fixture!("agent-access-extras-default.json"))
}

/// The worker chosen with the row open, its own record being `record`, from a
/// Core that lists the extras and whose events reach the pane.
fn open(cx: &mut gpui::TestAppContext, label: &str, record: &Value) -> AccessHarness {
    let core = FakeCore::start_listing(label, &["runtime_extras_v1"]);
    core.enable_peer_stream();
    let mut h = AccessHarness::open_on(cx, core, r#"{"items":[]}"#, |agents| {
        list_as(&mut agents["items"][0], record);
    });
    h.visual.simulate_resize(gpui::size(px(1100.0), px(1600.0)));
    h.core.route("GET", RECORD, FakeReply::ok(record));
    h.events_settled();
    h.read_worker();
    h.open_fold(agents::Fold::Extras);
    h
}

/// Every request but reads since `cursor`: its method, path and body.
pub(super) fn changes_sent(h: &AccessHarness, cursor: usize) -> Vec<(String, String, Value)> {
    h.core.requests()[cursor..]
        .iter()
        .filter(|request| request.method != "GET")
        .map(|request| (request.method.clone(), request.path.clone(), request.json()))
        .collect()
}

/// Make the list's `row` say what it would beside the agent's own `record`.
pub(super) fn list_as(row: &mut Value, record: &Value) {
    row["registration_id"] = record["restart_context"]["registration_id"].clone();
    row["access_revision"] = record["revision"].clone();
    row["live_mode"] = record["live_mode"].clone();
    row["mode_pending_until_restart"] = record["mode_pending_until_restart"].clone();
}

/// The profile's machines as read, with the worker's in `state`, or that they
/// were not read.
fn agents_on(h: &AccessHarness, state: Option<MachineState>) -> LiveAgents {
    let listed = state.map(|state| ProfileMachine {
        id: MACHINE.into(),
        name: "laptop".into(),
        home: Some(true),
        state,
        joined_at: None,
        last_seen: None,
        version: None,
    });
    LiveAgents::for_identity(
        h.core.connection().identity().clone(),
        Snapshot {
            machines_read: listed.is_some(),
            machines: listed.into_iter().collect(),
            ..Default::default()
        },
    )
}

impl AccessHarness {
    pub(super) fn settle(&mut self) {
        wait_until(&mut self.visual, self.window, TEST_TIMEOUT, |pane, _| {
            !pane.reading
                && !pane.again
                && pane.sending.is_none()
                && pane.records_reading.is_empty()
        });
        draw_window(&mut self.visual);
    }

    /// Wait until the pane has taken every event sent before this: it reads
    /// the reviewer's record for one sent after them.
    fn events_settled(&mut self) {
        let cursor = self.core.request_cursor();
        self.core.push_event(
            "agent.access",
            &json!({"agent": "reviewer", "revision": 99}),
        );
        drive_until_request(
            &self.core,
            &mut self.visual,
            cursor,
            "GET",
            "/api/agents/reviewer/access",
            TEST_TIMEOUT,
        );
        wait_until(&mut self.visual, self.window, TEST_TIMEOUT, |pane, _| {
            !pane.reading && !pane.records_reading.contains("reviewer")
        });
    }

    pub(super) fn read_worker(&mut self) {
        self.window
            .update(&mut self.visual, |pane, _, cx| {
                pane.read_record_again("worker".into(), cx);
            })
            .unwrap();
        self.settle();
    }

    /// One read of the agents list, as the poll makes it.
    pub(super) fn read_list(&mut self) {
        self.window
            .update(&mut self.visual, |pane, _, cx| pane.read(cx))
            .unwrap();
        self.settle();
    }

    pub(super) fn reads_of_worker(&self, since: usize) -> usize {
        self.core.requests()[since..]
            .iter()
            .filter(|request| request.method == "GET" && request.path == RECORD)
            .count()
    }

    pub(super) fn click(&mut self, selector: &'static str) {
        let at = self.visual.debug_bounds(selector).expect(selector).center();
        self.visual.simulate_click(at, gpui::Modifiers::none());
    }

    pub(super) fn drawn(&mut self, selector: &'static str) -> bool {
        self.visual.debug_bounds(selector).is_some()
    }

    /// How often `text` is drawn as a whole line.
    pub(super) fn lines(&self, text: &str) -> usize {
        self.window
            .read_with(&self.visual, |pane, _| {
                let texts = pane.selection.borrow().texts();
                texts.iter().filter(|line| *line == text).count()
            })
            .unwrap()
    }

    fn choices(&self) -> Vec<(Extra, bool)> {
        self.window
            .read_with(&self.visual, |pane, _| {
                let access = pane.agent_access("worker").unwrap();
                let extras = access.extras.iter();
                extras
                    .map(|(extra, state)| (*extra, state.enabled))
                    .collect()
            })
            .unwrap()
    }
}

#[gpui::test]
fn a_switch_changes_its_own_extra_and_says_that_it_waits_for_the_next_start(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = open(cx, "extras-switch", &default_record());
    assert_eq!(h.lines(LACKS), 4);
    assert_eq!(h.lines(NEXT), 0);

    // Refused: the switch keeps what Core holds.
    let route = "/api/agents/worker/extras/synced_skills";
    h.core.enqueue(
        "PUT",
        route,
        FakeReply::raw(
            403,
            extras_fixture!("error-outside-authority-runtime-extra.json"),
        ),
    );
    h.click("access-extra-synced_skills");
    h.settle();
    h.window
        .read_with(&h.visual, |pane, _| {
            assert_eq!(
                pane.notice_text(),
                Some(("Only the profile's owner can change this.", true))
            );
        })
        .unwrap();
    assert!(h.choices().iter().all(|(_, on)| !on));

    let mut saved = default_record();
    saved["revision"] = json!(6);
    saved["restart_context"]["access_revision"] = json!(6);
    saved["restart_context"]["pending_changes"] =
        json!([{"kind": "runtime_extra", "category": "synced_skills"}]);
    saved["extras"]["synced_skills"]["enabled"] = json!(true);
    h.core.enqueue("PUT", route, FakeReply::ok(&saved));
    h.core.route("GET", RECORD, FakeReply::ok(&saved));
    let mut agents = h.agents_json.clone();
    list_as(&mut agents["items"][0], &saved);
    h.core.route("GET", "/api/agents", FakeReply::ok(&agents));
    let cursor = h.core.request_cursor();
    h.click("access-extra-synced_skills");
    h.settle();

    assert_eq!(
        changes_sent(&h, cursor),
        [("PUT".to_owned(), route.to_owned(), json!({"enabled": true}))]
    );
    assert_eq!(
        h.choices(),
        Extra::ALL.map(|extra| (extra, extra == Extra::SyncedSkills))
    );
    assert_eq!(h.lines(LACKS), 3);
    assert_eq!(h.lines(&format!("{LACKS} {NEXT}")), 1);
    assert_eq!(h.lines("• Account-synced skills will turn on"), 1);

    // The same switch turns it off again.
    let mut off = default_record();
    off["revision"] = json!(7);
    off["restart_context"]["access_revision"] = json!(7);
    h.core.enqueue("PUT", route, FakeReply::ok(&off));
    h.core.route("GET", RECORD, FakeReply::ok(&off));
    list_as(&mut agents["items"][0], &off);
    h.core.route("GET", "/api/agents", FakeReply::ok(&agents));
    let cursor = h.core.request_cursor();
    h.click("access-extra-synced_skills");
    h.settle();
    assert_eq!(
        changes_sent(&h, cursor),
        [(
            "PUT".to_owned(),
            route.to_owned(),
            json!({"enabled": false})
        )]
    );
    assert_eq!(h.choices(), Extra::ALL.map(|extra| (extra, false)));
    h.finish();
}

#[gpui::test]
fn each_limit_is_named_and_only_an_enforced_choice_says_the_session_lacks_them(
    cx: &mut gpui::TestAppContext,
) {
    let mut record = own_record(extras_fixture!("agent-access-extras-controls.json"));
    record["restart_context"]["pending_changes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind": "runtime_extra", "category": "builtin_skills"}));
    let mut h = open(cx, "extras-limits", &record);
    assert_eq!(h.lines(&format!("{LACKS} {NEXT}")), 1);
    assert_eq!(
        h.lines("Not confirmed: the running session may still have them."),
        1
    );
    assert_eq!(h.lines(UNKNOWN), 1);
    assert_eq!(h.lines(&format!("{UNKNOWN} {MAY_NOT_HOLD}")), 1);
    assert_eq!(h.lines(LACKS), 0);
    for extra in ["synced_skills", "builtin_skills", "plugin_tools"] {
        let note = record["extras"][extra]["note"].as_str().unwrap();
        assert_eq!(h.lines(note), 1, "{extra}");
    }
    assert!(h.drawn("access-extra-synced_skills-Partly supported"));
    assert!(h.drawn("access-extra-builtin_skills-Not supported"));
    assert!(h.drawn("access-extra-plugin_tools-Not verified"));
    assert_eq!(h.lines("• Hosted connectors will turn on"), 1);
    // Only the extras token was advertised, even though the fixture carries both.
    assert_eq!(h.lines("• Pending change: development_access"), 1);
    assert!(!h.drawn("access-fold-Development access"));

    // Stopped, with two that this CLI does not have.
    h.finish();
    let record = own_record(extras_fixture!("agent-access-extras-not-present.json"));
    let mut h = open(cx, "extras-absent", &record);
    assert_eq!(h.lines("This CLI has none of them."), 2);
    assert_eq!(h.lines(NEXT), 2);
    for said in [LACKS, HAS, UNKNOWN] {
        assert_eq!(h.lines(said), 0, "{said}");
    }
    assert!(h.drawn("access-extra-hosted_connectors"));
    h.finish();
}

#[gpui::test]
fn a_core_without_the_token_shows_no_row_for_them(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "extras-older", r#"{"items":[]}"#);
    h.visual.simulate_resize(gpui::size(px(1100.0), px(1600.0)));
    h.open_fold(agents::Fold::Extras);
    assert!(h.drawn("access-fold-Approved commands"));
    assert!(!h.drawn("access-fold-CLI extras"));
    assert!(!h.drawn("access-extra-hosted_connectors"));
    let requests = h.core.requests();
    assert!(!requests.iter().any(|sent| sent.path.contains("/extras/")));
    h.finish();
}

#[gpui::test]
fn an_event_at_the_revision_shown_reads_what_runs_again(cx: &mut gpui::TestAppContext) {
    let record = default_record();
    let mut h = open(cx, "extras-event", &record);
    let event = json!({"agent": "worker", "revision": record["revision"]});

    // The list says nothing of them, and leaves them as they are.
    let cursor = h.core.request_cursor();
    h.read_list();
    assert_eq!(h.lines(LACKS), 4);
    assert_eq!(h.reads_of_worker(cursor), 0);

    let mut running = record.clone();
    running["extras"]["plugin_tools"]["live"] = json!(true);
    h.core.route("GET", RECORD, FakeReply::ok(&running));
    h.core.push_event("agent.access", &event);
    h.events_settled();
    h.settle();
    assert_eq!(h.reads_of_worker(cursor), 1);
    assert_eq!((h.lines(LACKS), h.lines(HAS)), (3, 1));

    // One that comes while a read is under way, which may have begun before
    // it, is followed by another read.
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, _| {
            pane.records_reading.insert("worker".into());
        })
        .unwrap();
    h.core.push_event("agent.access", &event);
    h.events_settled();
    assert_eq!(h.reads_of_worker(cursor), 0);
    h.core.enqueue("GET", RECORD, FakeReply::ok(&running));
    h.core.route("GET", RECORD, FakeReply::ok(&record));
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.records_reading.remove("worker");
            pane.read_record("worker".into(), cx);
        })
        .unwrap();
    h.settle();
    assert_eq!(h.reads_of_worker(cursor), 2);
    assert_eq!((h.lines(LACKS), h.lines(HAS)), (4, 0));

    // Opening the row reads it too.
    h.click("access-fold-CLI extras");
    let cursor = h.core.request_cursor();
    h.click("access-fold-CLI extras");
    h.settle();
    assert_eq!(h.reads_of_worker(cursor), 1);
    h.finish();
}

#[gpui::test]
fn an_agent_chosen_again_during_an_old_read_is_read_once_more(cx: &mut gpui::TestAppContext) {
    let old = default_record();
    let mut h = open(cx, "extras-back", &old);
    let mut new = old.clone();
    new["extras"]["plugin_tools"]["live"] = json!(true);
    h.core.enqueue("GET", RECORD, FakeReply::ok(&old));
    h.core.route("GET", RECORD, FakeReply::ok(&new));
    let cursor = h.core.request_cursor();
    // No read ends before the last choice is made.
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.read_record("worker".into(), cx);
            pane.select_agent("reviewer".into(), window, cx);
            pane.select_agent("worker".into(), window, cx);
        })
        .unwrap();
    h.settle();
    assert_eq!(h.reads_of_worker(cursor), 2);
    h.open_fold(agents::Fold::Extras);
    assert_eq!((h.lines(LACKS), h.lines(HAS)), (3, 1));
    h.finish();
}

#[gpui::test]
fn a_machine_that_goes_offline_before_the_first_list_has_the_record_read_again(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = open(cx, "extras-first-list", &default_record());
    let (online, offline) = (
        agents_on(&h, Some(MachineState::Online)),
        agents_on(&h, Some(MachineState::Offline)),
    );
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.agents = online;
            pane.select_agent("reviewer".into(), window, cx);
            pane.select_agent("worker".into(), window, cx);
            pane.agents = offline;
        })
        .unwrap();
    h.settle();
    h.read_list();
    // As it was chosen, and at the first list read.
    assert_eq!(h.reads_of_worker(cursor), 2);
    h.read_list();
    assert_eq!(h.reads_of_worker(cursor), 2);
    h.finish();
}

#[gpui::test]
fn a_failed_read_leaves_no_switch_until_the_next_good_one(cx: &mut gpui::TestAppContext) {
    let record = default_record();
    let mut h = open(cx, "extras-failed", &record);
    let reading = |h: &mut AccessHarness, on: bool| {
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                if on {
                    pane.records_reading.insert("worker".into());
                } else {
                    pane.records_reading.remove("worker");
                }
                cx.notify();
            })
            .unwrap();
        draw_window(&mut h.visual);
    };
    // Not known yet, with no read that failed before this one.
    h.window
        .update(&mut h.visual, |pane, _, _| {
            pane.model
                .as_mut()
                .unwrap()
                .forget_launch_settings("worker");
        })
        .unwrap();
    reading(&mut h, true);
    assert!(h.drawn("access-extra-hosted_connectors-Reading…"));
    assert!(!h.drawn("access-extra-hosted_connectors"));
    reading(&mut h, false);

    // Known again, so that it is the failed read that drops them.
    h.read_worker();
    assert!(h.drawn("access-extra-hosted_connectors"));
    assert_eq!(h.lines(LACKS), 4);
    h.core.route("GET", RECORD, FakeReply::raw(500, "{}"));
    h.read_worker();
    assert!(!h.drawn("access-extra-hosted_connectors"));
    assert!(h.drawn("access-extra-hosted_connectors-Not known"));
    assert_eq!(h.lines(LACKS), 0);

    // It stays so while the read is tried again.
    reading(&mut h, true);
    assert!(h.drawn("access-extra-hosted_connectors-Not known"));
    assert!(!h.drawn("access-extra-hosted_connectors-Reading…"));
    reading(&mut h, false);

    // The next list read asks again.
    h.core.route("GET", RECORD, FakeReply::ok(&record));
    h.read_list();
    assert!(h.drawn("access-extra-hosted_connectors"));
    assert_eq!(h.lines(LACKS), 4);

    // A change's reply without them has the record read.
    let mut reply = record.clone();
    reply.as_object_mut().unwrap().remove("extras");
    h.core.enqueue(
        "PUT",
        "/api/agents/worker/extras/plugin_tools",
        FakeReply::ok(&reply),
    );
    let cursor = h.core.request_cursor();
    h.click("access-extra-plugin_tools");
    h.settle();
    assert!(h.reads_of_worker(cursor) >= 1);
    assert!(h.drawn("access-extra-plugin_tools"));
    h.finish();
}

#[gpui::test]
fn the_record_is_read_again_when_its_machine_or_pending_mode_changes(
    cx: &mut gpui::TestAppContext,
) {
    let record = default_record();
    let mut h = open(cx, "extras-machine", &record);
    let machine = |h: &mut AccessHarness, state: Option<MachineState>| {
        let agents = agents_on(h, state);
        h.window
            .update(&mut h.visual, |pane, _, _| pane.agents = agents)
            .unwrap();
        let cursor = h.core.request_cursor();
        h.read_list();
        h.reads_of_worker(cursor)
    };
    assert_eq!(machine(&mut h, Some(MachineState::Online)), 0);
    let mut away = record.clone();
    for extra in Extra::ALL {
        away["extras"][extra.key()]["live"] = Value::Null;
    }
    h.core.route("GET", RECORD, FakeReply::ok(&away));
    assert_eq!(machine(&mut h, None), 0);
    assert_eq!(machine(&mut h, Some(MachineState::Unknown)), 0);
    assert_eq!(h.lines(LACKS), 4);
    assert_eq!(machine(&mut h, Some(MachineState::Offline)), 1);
    assert_eq!((h.lines(LACKS), h.lines(UNKNOWN)), (0, 4));
    assert_eq!(machine(&mut h, Some(MachineState::Offline)), 0);
    h.core.route("GET", RECORD, FakeReply::ok(&record));
    assert_eq!(machine(&mut h, Some(MachineState::Online)), 1);
    assert_eq!(h.lines(LACKS), 4);

    // A mode set that now waits for a restart, at the same revision.
    let mut waiting = record.clone();
    waiting["mode_pending_until_restart"] = json!(true);
    h.core.route("GET", RECORD, FakeReply::ok(&waiting));
    let mut agents = h.agents_json.clone();
    list_as(&mut agents["items"][0], &waiting);
    h.core.route("GET", "/api/agents", FakeReply::ok(&agents));
    assert_eq!(machine(&mut h, Some(MachineState::Online)), 1);
    assert_eq!(machine(&mut h, Some(MachineState::Online)), 0);
    h.finish();
}
