//! How the setting stands in the agent's running swarms, from a Core that has
//! it count for those too. What a member still has is never passed over.
use super::*;
use crate::desktop::views::access::swarm_lines::sentence;
use agent_interface_roster::profiles::access::swarm_states::SwarmState;

const LIVE: [&str; 2] = ["swarm_access_v1", "swarm_access_running_v1"];
const NOT_KNOWN: &str = "What its running swarms have isn't known.";
/// The last text of what is set, above the lines.
const SET: &str = "example/handbook";

/// The worker's record with `swarms` as the list of its running swarms.
fn with(swarms: &Value) -> Value {
    let mut record = record();
    record["swarm_access"]["swarms"] = swarms.clone();
    record
}

/// A swarm in each state.
fn each_state() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../../../roster/src/profiles/access/fixtures/swarm-states.json"
    ))
    .unwrap()
}

/// What two members still have.
fn has(path: &str) -> Value {
    json!({"development_access": false, "members": 2,
           "grants": [{"kind": "folder", "path": path, "access": "read"}]})
}

/// A swarm that still has a folder.
fn docs() -> Value {
    json!({"swarm": "docs", "state": "ending", "members": 5, "members_with_access": 5,
           "still_has": has("/work/docs")})
}

const OLDER: &str =
    "What its members were given at their start or one by one stays, whatever is set here.";
const APPLY: &str = "access-swarm-apply";
const AGAIN: &str = "Some swarms get this only once it is applied again. Their members then get \
                     it at their next pause, restarted with their conversation kept.";
/// The texts of the swarm `lab` of [`each_state`].
const LAB: [&str; 5] = [
    "lab",
    "Not known",
    "All 3 members may still have /work/archive.",
    "Made before the update.",
    OLDER,
];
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
    let docs = [
        "docs",
        "Revocation pending",
        "2 of 5 members still have some of this, until their next pause: \
         Development Access, /work/docs.",
        "docs-coder is working.",
    ];
    let others = [
        "site",
        "Doesn't have it",
        "The machine desk can't give it.",
        "tools",
        "Has a part",
        "3 of 5 members have all of it.",
        "The machine desk has no such folder.",
        "app",
        "Waiting",
        "3 of 5 members have it, the others get it by their next pause or start.",
        "app-coder has no session.",
        "web",
        "Has it",
    ];
    assert_eq!(
        said(&h),
        [&[AGAIN][..], &docs[..], &LAB[..], &others[..]].concat()
    );
    // The closed row says the first of these that applies.
    let mut swarms = each_state();
    for (state, warning) in [
        ("ending", Some("Revocation pending")),
        ("unknown", Some("Status unknown")),
        ("refused", Some("Not in every swarm")),
        ("partly", Some("Not in every swarm")),
        ("waiting", Some("Waiting for members")),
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
    // That stays so for good, and an event says when it doesn't.
    let older = json!([{"swarm": "web", "state": "unknown", "older_copies": true}]);
    read(&mut h, &with(&older));
    let cursor = h.core.request_cursor();
    h.read_list();
    assert_eq!(h.reads_of_worker(cursor), 0);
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
    let mut doubted = DOCS.to_vec();
    doubted.extend(["app", "Not known"]);
    doubted.extend(LAB);
    for name in ["site", "tools", "web"] {
        doubted.extend([name, "Not known"]);
    }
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
    for swarms in [json!(null), json!([7])] {
        read(&mut h, &with(&swarms));
        assert_eq!(said(&h)[..3], DOCS, "{swarms}");
        assert_eq!(warned(&h), Some("Revocation pending"), "{swarms}");
    }

    // Core's own word that nothing is known to be ending any more is believed.
    // What it leaves unknown is still said, without the count of before.
    read(
        &mut h,
        &with(&json!([{"swarm": "docs", "state": "unknown"}])),
    );
    let may = "Some members may still have /work/docs.";
    assert_eq!(said(&h), ["docs", "Not known", may]);
    assert_eq!(warned(&h), Some("Status unknown"));
    read(&mut h, &with(&json!([docs()])));

    // Nor does a change whose reply has no list end it: the record is read then.
    let mut now = record();
    now["revision"] = json!(9);
    now["swarm_access"]["development_access"] = json!(false);
    serve(&mut h, &now);
    let cursor = h.core.request_cursor();
    change(&mut h, SWITCH, FakeReply::ok(&now));
    assert!(h.reads_of_worker(cursor) > 0);
    assert_eq!(said(&h)[..], [&DOCS[..], &[NOT_KNOWN]].concat());

    // Only a list that is whole and doesn't name it, or another state, ends it.
    now["swarm_access"]["swarms"] = json!([]);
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
fn a_setting_that_cannot_be_read_takes_no_line_with_it(cx: &mut gpui::TestAppContext) {
    let mut now = with(&json!([docs(), {"swarm": "web", "state": "has_it"}]));
    let mut h = open_from(cx, "lines-setting", &LIVE, &now);
    now["swarm_access"]["development_access"] = json!("yes");
    read(&mut h, &now);
    // Nothing is set as far as this version can read, and no control drawn.
    assert!(!h.drawn(SWITCH));
    assert_eq!(
        (h.lines("docs"), h.lines(DOCS[2]), h.lines("web")),
        (1, 1, 1)
    );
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
    let old =
        json!({"swarm": "old", "state": "unknown", "members": 5, "still_has": has("/work/old")});
    let mut h = open_from(cx, "lines-chosen", &LIVE, &with(&json!([docs(), old, web])));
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
    let may = [
        "old",
        "Not known",
        "2 of 5 members may still have /work/old.",
    ];
    assert_eq!(said(&h), [DOCS, may].concat());
    assert_eq!(warned(&h), Some("Revocation pending"));
    read(&mut h, &with(&json!([old])));
    chosen(&mut h);
    assert_eq!(
        (said(&h), warned(&h)),
        (may.map(String::from).to_vec(), Some("Status unknown"))
    );

    read(&mut h, &with(&json!([web])));
    assert_eq!(warned(&h), Some("Waiting for members"));
    chosen(&mut h);
    assert_eq!((said(&h).len(), warned(&h)), (0, None));
    h.finish();
}

#[gpui::test]
fn apply_again_sends_the_setting_as_it_is_and_stands_only_where_core_says_it_helps(
    cx: &mut gpui::TestAppContext,
) {
    let swarm = |state: &str, again: Value| {
        with(&json!([{"swarm": "old", "state": state, "save_again": again}]))
    };
    let helps = swarm("unknown", json!(true));
    let mut h = open_from(cx, "lines-apply", &LIVE, &helps);
    assert_eq!((h.drawn(APPLY), h.lines(AGAIN)), (true, 1));

    let mut now = swarm("waiting", json!(null));
    now["revision"] = json!(9);
    serve(&mut h, &now);
    let grants = &helps["swarm_access"]["grants"];
    assert_eq!(
        change(&mut h, APPLY, FakeReply::ok(&now)),
        json!({"expected_revision": 8, "development_access": true, "grants": grants})
    );
    assert_eq!((h.drawn(APPLY), h.lines(AGAIN)), (false, 0));

    // Not by the state, nor for a record that can't be written, nor in doubt.
    let newer = |mut record: Value, revision: u64| {
        record["revision"] = json!(revision);
        record
    };
    read(&mut h, &newer(swarm("refused", json!(null)), 10));
    assert!(!h.drawn(APPLY));
    read(&mut h, &newer(swarm("has_it", json!(true)), 11));
    assert!(h.drawn(APPLY));
    read(&mut h, &newer(with(&json!(null)), 12));
    assert!(!h.drawn(APPLY));
    let mut later = newer(helps, 13);
    later["schema_version"] = json!(3);
    read(&mut h, &later);
    assert_eq!((h.lines("old"), h.drawn(APPLY)), (1, false));
    h.finish();
}

#[gpui::test]
fn a_setting_changed_elsewhere_is_shown_and_not_applied_again(cx: &mut gpui::TestAppContext) {
    let list = json!([{"swarm": "old", "state": "refused", "save_again": true}]);
    let mut h = open_from(cx, "lines-apply-stale", &LIVE, &with(&list));
    let mut current = with(&list);
    current["revision"] = json!(9);
    current["swarm_access"]["grants"] = json!([
        {"kind": "folder", "entry": "folder", "path": "/work/rules", "access": "read",
         "external_read_only": false}]);
    serve(&mut h, &current);
    let refusal = json!({"detail": {
        "code": "stale_revision", "message": "stale",
        "current_revision": 9, "current_access": current
    }});
    let cursor = h.core.request_cursor();
    change(&mut h, APPLY, FakeReply::json(409, refusal));
    assert_eq!((h.lines("/work/rules"), h.lines(SET)), (1, 0));
    h.read_list();
    assert_eq!(changes_sent(&h, cursor).len(), 1);
    h.finish();
}

#[gpui::test]
fn an_event_at_the_same_revision_has_the_lines_read_again(cx: &mut gpui::TestAppContext) {
    let core = FakeCore::start_listing("lines-event", &LIVE);
    core.enable_peer_stream();
    let partly =
        json!([{"swarm": "web", "state": "partly", "members": 5, "members_with_access": 3}]);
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
    assert_eq!(said(&h)[1], "Has a part");
    event(&mut h, "worker", 8, RECORD);
    assert_eq!(said(&h), ["web", "Has it"]);
    h.finish();
}

#[test]
fn a_count_is_said_in_words_and_left_out_when_it_cannot_be() {
    let said = |state: &str, some: Value, all: Value| {
        // As many have what is set as still have what isn't, to try both.
        let still = json!({"development_access": false, "grants": [], "members": some});
        let swarm = json!({"state": state, "members": all, "members_with_access": some,
                           "still_has": still});
        sentence(&serde_json::from_value::<SwarmState>(swarm).unwrap()).unwrap()
    };
    let away = "access that was taken away";
    for (some, all, who) in [
        (json!(2), json!(5), "2 of 5 members"),
        (json!(5), json!(5), "All 5 members"),
        (json!(0), json!(5), "Some members"),
        (json!(6), json!(5), "Some members"),
        (json!(null), json!(5), "Some members"),
    ] {
        let sentence = format!("{who} still have {away}, until their next pause.");
        assert_eq!(said("ending", some.clone(), all.clone()), sentence);
        let sentence = format!("{who} may still have {away}.");
        assert_eq!(said("unknown", some, all), sentence);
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
            "No member has it yet, they get it by their next pause or start.",
        ),
        (
            "waiting",
            0,
            1,
            "Its one member gets it by its next pause or start.",
        ),
        (
            "waiting",
            4,
            5,
            "4 of 5 members have it, the other one gets it by its next pause or start.",
        ),
        (
            "waiting",
            1,
            5,
            "1 of 5 members has it, the others get it by their next pause or start.",
        ),
        (
            "waiting",
            5,
            5,
            "Some members get it by their next pause or start.",
        ),
        ("partly", 0, 5, "No member has all of it."),
        ("partly", 0, 1, "Its one member doesn't have all of it."),
        ("partly", 5, 5, "Some members don't have all of it."),
    ] {
        assert_eq!(said(state, json!(some), json!(all)), sentence);
    }

    // Lowered to Read, its members keep the repository: it is the level that ends.
    let grants = json!([{"kind": "calendar"}, {"kind": "folder", "path": "/work"},
                        {"kind": "repository", "repo": "example/app", "access": "read_issues"}]);
    let swarm = json!({"state": "ending", "members": 5, "still_has": {
        "development_access": true, "grants": grants, "members": "two"}});
    assert_eq!(
        sentence(&serde_json::from_value(swarm).unwrap()).unwrap(),
        "Some members still have some of this, until their next pause: Development Access, \
         something this version can't read, /work, example/app (read + issues)."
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
        assert_eq!(lines.len(), 22);
        for (text, bounds) in lines {
            assert!(
                bounds.size.width > px(0.0) && bounds.right() <= edge,
                "{text} is cut off at {width}: {bounds:?}"
            );
        }
        let apply = h.visual.debug_bounds(APPLY).unwrap();
        assert!(apply.right() <= edge, "{apply:?}");
        // Beside the label while the list is there, on a line of its own else.
        let own = h.visual.debug_bounds("access-fold-warning");
        assert_eq!(own.is_some(), width == 300.0);
        if let Some(own) = own {
            assert!(own.size.width > px(200.0) && own.right() <= edge, "{own:?}");
        }
    }
    h.finish();
}
