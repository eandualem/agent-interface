//! How the setting stands in the agent's running swarms, from a Core that has
//! it hold for those too. What a member still has is never passed over.
use super::*;
use crate::desktop::views::access::swarm_lines::sentence;
use agent_interface_roster::profiles::access::swarm_states::SwarmState;

const LIVE: [&str; 2] = ["swarm_access_v1", "swarm_access_live"];
const NOT_KNOWN: &str = "What its running swarms have isn't known.";
/// The last text of what is set, above the lines.
const SET: &str = "example/handbook";

/// The worker's record with `swarms` as the list of its running swarms.
fn with(swarms: &Value) -> Value {
    let mut record = record();
    record["swarms"] = swarms.clone();
    record
}

/// A swarm in each state.
fn each_state() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../../../roster/src/profiles/access/fixtures/swarm-states.json"
    ))
    .unwrap()
}

/// A swarm that still has a folder.
fn docs() -> Value {
    json!({"swarm": "docs", "state": "ending", "members": 5, "members_with_it": 2,
           "still_have": {"development_access": false, "grants": [
               {"kind": "folder", "entry": "folder", "path": "/work/docs", "access": "read",
                "external_read_only": false}]}})
}

const DOCS: [&str; 3] = [
    "docs",
    "Revocation pending",
    "2 of 5 members still have /work/docs, until their next pause.",
];

/// The texts of the lines, in the order they are read and copied in.
fn said(h: &AccessHarness) -> Vec<String> {
    let texts = drawn_from(h, SET).into_iter().skip(1);
    texts.map(|(text, _)| text).collect()
}

/// What the closed row warns of.
fn warned(h: &AccessHarness) -> Option<&'static str> {
    h.window
        .read_with(&h.visual, |pane, _| {
            let model = pane.model.as_ref().unwrap();
            pane.swarm_warning(model.agent("worker").unwrap())
        })
        .unwrap()
}

/// Have Core hold `record` for the worker from now on, and read it.
fn read(h: &mut AccessHarness, record: &Value) {
    serve(h, record);
    h.read_worker();
}

#[gpui::test]
fn each_running_swarm_has_a_line_and_what_one_still_has_comes_first(cx: &mut gpui::TestAppContext) {
    let mut h = open_from(cx, "lines-states", &LIVE, &with(&each_state()));
    assert_eq!(
        said(&h),
        [
            "docs",
            "Revocation pending",
            "2 of 5 members still have some of this, until their next pause: \
             Development Access, /home/user/work/docs.",
            "lab",
            "Not known",
            "desk did not answer",
            "site",
            "Refused",
            "the folder is not on the swarm's machine",
            "tools",
            "Partly",
            "3 of 5 members have all of it.",
            "the installed tools could not be read",
            "app",
            "Waiting",
            "3 of 5 members have it, the others get it by their next start.",
            "web",
            "Has it",
        ]
    );
    // The closed row says the first of these that applies.
    let mut swarms = each_state();
    for (state, warning) in [
        ("ending", Some("Revocation pending")),
        ("unknown", Some("Status unknown")),
        ("refused", Some("Not in every swarm")),
        ("partly", Some("Not in every swarm")),
        ("waiting", Some("Waiting for a start")),
        ("has_it", None),
    ] {
        read(&mut h, &with(&swarms));
        assert_eq!(warned(&h), warning, "{state}");
        let left = swarms.as_array_mut().unwrap();
        left.retain(|swarm| swarm["state"] != state);
    }
    // None runs: nothing is said of any.
    read(&mut h, &with(&swarms));
    assert_eq!((said(&h).len(), warned(&h)), (0, None));
    h.finish();
}

#[gpui::test]
fn an_older_core_is_shown_as_before_and_not_asked_again_and_again(cx: &mut gpui::TestAppContext) {
    let mut h = open(cx, "lines-older", &record());
    let whom = "For each member of the swarms worker starts from now on, even if worker runs \
                unsandboxed. The agent itself gets nothing by it, and swarms already running keep \
                what they have.";
    assert_eq!((h.lines(whom), said(&h).len(), warned(&h)), (1, 0, None));
    let cursor = h.core.request_cursor();
    h.read_list();
    h.read_list();
    assert_eq!(h.reads_of_worker(cursor), 0);
    h.finish();
}

#[gpui::test]
fn what_is_not_settled_is_read_again_with_the_list(cx: &mut gpui::TestAppContext) {
    let mut h = open_from(cx, "lines-poll", &LIVE, &with(&json!([])));
    for (state, again) in [
        ("ending", true),
        ("unknown", true),
        ("waiting", true),
        ("refused", false),
        ("partly", false),
        ("has_it", false),
    ] {
        read(&mut h, &with(&json!([{"swarm": "web", "state": state}])));
        let cursor = h.core.request_cursor();
        h.read_list();
        assert_eq!(h.reads_of_worker(cursor) > 0, again, "{state}");
    }
    h.finish();
}

#[gpui::test]
fn a_read_that_fails_leaves_only_what_is_still_there_until_one_succeeds(
    cx: &mut gpui::TestAppContext,
) {
    let mut swarms = each_state();
    swarms[2] = docs();
    let record = with(&swarms);
    let mut h = open_from(cx, "lines-failed", &LIVE, &record);
    let all = said(&h);
    h.core.route("GET", RECORD, FakeReply::raw(500, "{}"));
    h.read_worker();
    let others = ["app", "lab", "site", "tools", "web"];
    let mut doubted = DOCS.to_vec();
    doubted.extend(others.iter().flat_map(|name| [*name, "Not known"]));
    doubted.push(NOT_KNOWN);
    assert_eq!(said(&h), doubted);
    assert_eq!(warned(&h), Some("Revocation pending"));

    // The next list keeps them, and has the record read again.
    h.core.route("GET", RECORD, FakeReply::ok(&record));
    h.read_list();
    assert_eq!(said(&h), all);

    // That none runs isn't known either once a read fails.
    read(&mut h, &with(&json!([])));
    h.core.route("GET", RECORD, FakeReply::raw(500, "{}"));
    h.read_worker();
    assert_eq!(said(&h), [NOT_KNOWN]);
    assert_eq!(warned(&h), Some("Status unknown"));
    h.finish();
}

#[gpui::test]
fn what_is_still_there_outlives_every_answer_that_says_nothing_certain(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = open_from(cx, "lines-kept", &LIVE, &with(&json!([docs()])));
    assert_eq!(said(&h), DOCS);
    for swarms in [
        json!(null),
        json!([7]),
        json!([{"swarm": "docs", "state": "unknown"}]),
        json!([{"swarm": "docs", "state": "resting"}]),
    ] {
        read(&mut h, &with(&swarms));
        assert_eq!(said(&h)[..3], DOCS, "{swarms}");
        assert_eq!(warned(&h), Some("Revocation pending"), "{swarms}");
    }

    // Nor does a change whose reply has no list: the record is read for it.
    let mut now = record();
    now["revision"] = json!(9);
    now["swarm_access"]["development_access"] = json!(false);
    serve(&mut h, &now);
    let cursor = h.core.request_cursor();
    change(&mut h, SWITCH, FakeReply::ok(&now));
    assert!(h.reads_of_worker(cursor) > 0);
    assert_eq!(said(&h)[..], [&DOCS[..], &[NOT_KNOWN]].concat());

    // Only a list that is whole and doesn't name it, or another state, ends it.
    now["swarms"] = json!([]);
    read(&mut h, &now);
    assert_eq!((said(&h).len(), warned(&h)), (0, None));
    h.finish();
}

/// `reply`, whose list is empty, to a read of the worker's record leaves what
/// is still there, and the next right record is taken.
fn says_nothing_certain(cx: &mut gpui::TestAppContext, label: &str, reply: &Value) {
    let right = with(&json!([docs()]));
    let mut h = open_from(cx, label, &LIVE, &right);
    h.core.route("GET", RECORD, FakeReply::ok(reply));
    h.read_worker();
    assert_eq!(said(&h)[..], [&DOCS[..], &[NOT_KNOWN]].concat());
    assert_eq!(warned(&h), Some("Revocation pending"));

    h.core.route("GET", RECORD, FakeReply::ok(&right));
    h.read_worker();
    assert_eq!(said(&h), DOCS);
    h.finish();
}

#[gpui::test]
fn the_record_of_another_agent_ends_nothing(cx: &mut gpui::TestAppContext) {
    let mut other = with(&json!([]));
    other["name"] = json!("reviewer");
    other["restart_context"]["registration_id"] = json!("019c0000000070008000000000000999");
    says_nothing_certain(cx, "lines-other-agent", &other);
}

#[gpui::test]
fn a_record_that_cannot_be_read_whole_ends_nothing(cx: &mut gpui::TestAppContext) {
    let mut part = with(&json!([]));
    part["capabilities"] = json!("none");
    says_nothing_certain(cx, "lines-incomplete", &part);
}

#[gpui::test]
fn the_lines_do_not_hang_on_the_setting(cx: &mut gpui::TestAppContext) {
    let mut now = with(&json!([
        docs(),
        {"swarm": "app", "state": "has_it", "reason": "It keeps what it was given at its start."},
        {"swarm": "web", "state": "has_it"},
    ]));
    let mut h = open_from(cx, "lines-setting", &LIVE, &now);
    assert_eq!(h.lines("web"), 1);
    // With nothing set there is nothing that web could have.
    now["swarm_access"] = json!({"development_access": false, "grants": []});
    read(&mut h, &now);
    assert_eq!((h.lines("docs"), h.lines("app"), h.lines("web")), (1, 1, 0));
    // Nor does a setting that can't be read take what is still there away.
    now["swarm_access"] = json!("none");
    read(&mut h, &now);
    assert_eq!((h.lines("docs"), h.lines(DOCS[2])), (1, 1));
    assert_eq!(warned(&h), Some("Revocation pending"));
    h.finish();
}

#[gpui::test]
fn an_entry_that_names_no_swarm_is_not_passed_over(cx: &mut gpui::TestAppContext) {
    let web = json!({"swarm": "web", "state": "has_it"});
    let record = with(&json!([{"state": "has_it"}, web]));
    let mut h = open_from(cx, "lines-nameless", &LIVE, &record);
    assert_eq!(said(&h), ["web", "Has it", NOT_KNOWN]);
    assert_eq!(warned(&h), Some("Status unknown"));

    read(&mut h, &with(&json!([{"state": "ending"}, web])));
    let still = "Some members still have access that was taken away, until their next pause.";
    assert_eq!(
        said(&h),
        [
            "One of its swarms",
            "Revocation pending",
            still,
            "web",
            "Has it",
            NOT_KNOWN
        ]
    );
    assert_eq!(warned(&h), Some("Revocation pending"));
    h.finish();
}

#[gpui::test]
fn until_its_record_is_read_an_agent_just_chosen_shows_only_what_is_still_there(
    cx: &mut gpui::TestAppContext,
) {
    let web = json!({"swarm": "web", "state": "waiting"});
    let mut h = open_from(cx, "lines-chosen", &LIVE, &with(&json!([docs(), web])));
    let chosen = |h: &mut AccessHarness| {
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.forget_launch_settings("worker");
                cx.notify();
            })
            .unwrap();
        draw_window(&mut h.visual);
    };
    chosen(&mut h);
    assert_eq!(said(&h), DOCS);
    assert_eq!(warned(&h), Some("Revocation pending"));

    read(&mut h, &with(&json!([web])));
    assert_eq!(warned(&h), Some("Waiting for a start"));
    chosen(&mut h);
    assert_eq!((said(&h).len(), warned(&h)), (0, None));
    h.finish();
}

#[gpui::test]
fn an_event_at_the_same_revision_has_the_lines_read_again(cx: &mut gpui::TestAppContext) {
    let core = FakeCore::start_listing("lines-event", &LIVE);
    core.enable_peer_stream();
    let partly = json!([{"swarm": "web", "state": "partly", "members": 5, "members_with_it": 3}]);
    let mut h = open_on_core(cx, core, &with(&partly));
    // Every event sent before this one has been taken once it is followed.
    let event = |h: &mut AccessHarness, agent: &str, revision: u64, path: &str| {
        let cursor = h.core.request_cursor();
        let sent = json!({"agent": agent, "revision": revision});
        h.core.push_event("agent.access", &sent);
        drive_until_request(&h.core, &mut h.visual, cursor, "GET", path, TEST_TIMEOUT);
        h.settle();
    };
    event(&mut h, "reviewer", 99, "/api/agents/reviewer/access");
    serve(&mut h, &with(&json!([{"swarm": "web", "state": "has_it"}])));
    assert_eq!(said(&h)[1], "Partly");
    event(&mut h, "worker", 8, RECORD);
    assert_eq!(said(&h), ["web", "Has it"]);
    h.finish();
}

#[test]
fn a_count_is_said_in_words_and_left_out_when_it_cannot_be() {
    let said = |state: &str, some: Value, all: Value| {
        let swarm = json!({"state": state, "members_with_it": some, "members": all});
        sentence(&serde_json::from_value::<SwarmState>(swarm).unwrap()).unwrap()
    };
    let away = "access that was taken away";
    for (some, all, who) in [
        (json!(2), json!(5), "2 of 5 members still have"),
        (json!(5), json!(5), "All 5 members still have"),
        (json!(0), json!(5), "Some members still have"),
        (json!(6), json!(5), "Some members still have"),
        (json!(null), json!(5), "Some members still have"),
    ] {
        let sentence = format!("{who} {away}, until their next pause.");
        assert_eq!(said("ending", some, all), sentence);
    }
    for (all, who) in [(1, "Its one member"), (5, "1 of 5 members")] {
        let sentence = format!("{who} still has {away}, until its next pause.");
        assert_eq!(said("ending", json!(1), json!(all)), sentence);
    }
    for (state, some, all, sentence) in [
        (
            "waiting",
            0,
            5,
            "No member has it yet, they get it by their next start.",
        ),
        ("waiting", 0, 1, "Its one member gets it by its next start."),
        (
            "waiting",
            4,
            5,
            "4 of 5 members have it, the other one gets it by its next start.",
        ),
        (
            "waiting",
            1,
            5,
            "1 of 5 members has it, the others get it by their next start.",
        ),
        ("waiting", 5, 5, "Some members get it by their next start."),
        ("partly", 0, 5, "No member has all of it."),
        ("partly", 0, 1, "Its one member doesn't have all of it."),
        ("partly", 5, 5, "Some members don't have all of it."),
    ] {
        assert_eq!(said(state, json!(some), json!(all)), sentence);
    }

    let grants = json!([{"kind": "calendar"}, {"kind": "repository", "repo": "example/app"}]);
    let swarm = json!({"state": "ending", "members_with_it": 2, "members": 5,
                       "still_have": {"development_access": true, "grants": grants}});
    assert_eq!(
        sentence(&serde_json::from_value(swarm).unwrap()).unwrap(),
        "2 of 5 members still have some of this, until their next pause: Development Access, \
         something this version can't read, example/app."
    );
}

#[gpui::test]
fn the_lines_and_the_warning_stay_inside_where_there_is_little_room(cx: &mut gpui::TestAppContext) {
    let mut h = open_from(cx, "lines-little-room", &LIVE, &with(&each_state()));
    // Chosen by hand, the agent is what a narrow pane shows, not the list.
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.select_agent("worker".into(), window, cx);
        })
        .unwrap();
    for width in [tokens().size.access_stacked, 300.0] {
        h.visual.simulate_resize(gpui::size(px(width), px(2400.0)));
        draw_window(&mut h.visual);
        let edge = px(width - tokens().space.s24);
        let lines = drawn_from(&h, "docs");
        assert_eq!(lines.len(), 18);
        for (text, bounds) in lines {
            assert!(
                bounds.size.width > px(0.0) && bounds.right() <= edge,
                "{text} is cut off at {width}: {bounds:?}"
            );
        }
        // Beside the label while the list is there, on a line of its own else.
        let own = h.visual.debug_bounds("access-fold-warning");
        assert_eq!(own.is_some(), width == 300.0);
        if let Some(own) = own {
            assert!(own.size.width > px(200.0) && own.right() <= edge, "{own:?}");
        }
    }
    h.finish();
}
