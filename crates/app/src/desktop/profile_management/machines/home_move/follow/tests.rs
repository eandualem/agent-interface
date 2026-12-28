use agent_interface_roster::MachineState;
use gpui::{Entity, TestAppContext, VisualTestContext, px};
use serde_json::{Value, json};

use super::super::tests::{
    CHECK, DESKTOP, MOVE, drawn, fixture, page, press, request_id, sent, two_machines,
};
use super::*;
use crate::desktop::{
    profile_management::{
        Management,
        machines::flow_tests::{GEN_1, serve_local_service},
        tests::{fake_show_cli, serving_profile_json},
    },
    tests::{FakeCore, FakeReply},
};

const CANCEL: &str = "/api/profile/home/move/cancel";
const PROFILE: &str = "/api/profile";
const MACHINES: &str = "/api/profile/machines";
/// What the profile's agents are read from, and the machines beside them.
const AGENTS: &str = "/api/agents";
const SERVICES: &str = "/api/status/services";

/// `reply` for a move that began on this computer.
fn from_here(label: &str, mut reply: Value) -> Value {
    let here = json!(format!("machine-{label}"));
    reply["move"]["from"]["id"] = here.clone();
    if !reply["move"]["failure"].is_null() {
        reply["move"]["failure"]["home"]["id"] = here;
    }
    reply
}

/// `reply` for a move that goes to this computer.
fn to_here(label: &str, mut reply: Value) -> Value {
    reply["move"]["to"]["id"] = json!(format!("machine-{label}"));
    reply
}

/// `reply` for a move that ended just now, so the page still shows it.
fn just_ended(reply: Value) -> Value {
    ended_before(0, reply)
}

/// `reply` for a move that ended `minutes` ago.
fn ended_before(minutes: i64, mut reply: Value) -> Value {
    let at = chrono::Utc::now() - chrono::Duration::minutes(minutes);
    reply["move"]["ended_at"] = json!(at.format("%Y-%m-%dT%H:%M:%SZ").to_string());
    reply
}

/// The machines once the home moved from this computer to `desktop`.
fn now_at_desktop(label: &str) -> FakeReply {
    FakeReply::ok(json!({"machines": [
        {"id": format!("machine-{label}"), "name": "laptop", "home": false, "state": "online",
         "home_copies": []},
        {"id": DESKTOP, "name": "desktop", "home": true, "state": "online"}
    ]}))
}

fn in_the_pause(server: &FakeCore) {
    let refused = FakeReply::json(503, fixture!("error-home-moving-pause"));
    server.route("GET", PROFILE, refused);
}

fn after(seconds: u64, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(seconds));
    drawn(cx);
}

fn under_way(section: &Entity<Section>, cx: &mut VisualTestContext) -> bool {
    section.read_with(cx, |section, _| section.home_move.under_way().is_some())
}

#[gpui::test]
fn a_move_is_followed_until_the_page_knows_its_new_home(cx: &mut TestAppContext) {
    let label = "follow";
    let server = two_machines(label, &["home_moves_v1"]);
    let going = from_here(label, fixture!("home-move"));
    server.route("GET", MOVE, FakeReply::ok(going));
    let (section, vcx) = page(&server, cx);
    let reads = || sent(&server, "GET", MOVE).len();
    assert_eq!(reads(), 1);

    // Closed for the pause: what is shown stays, and Core says when to ask.
    let moving = FakeReply::json(503, fixture!("error-home-moving"));
    server.enqueue("GET", MOVE, moving);
    after(3, vcx);
    assert_eq!(reads(), 2);
    assert!(under_way(&section, vcx));
    after(27, vcx);
    assert_eq!(reads(), 2, "not before Core said");

    // The move is done before this machine's Core has restarted.
    let done = just_ended(from_here(label, fixture!("home-move-done")));
    server.route("GET", MOVE, FakeReply::ok(done));
    after(3, vcx);
    let lists = sent(&server, "GET", MACHINES).len();
    section.read_with(vcx, |section, cx| {
        assert!(section.home_move.following);
        assert!(!section.offers_home_move(&section.machine_entries()[1].machine.id, cx));
    });

    let mut restarted = server.identity_json();
    restarted["instance_id"] = json!("instance-after");
    restarted["home"] = json!(false);
    server.route("GET", PROFILE, FakeReply::ok(restarted));
    server.route("GET", MACHINES, now_at_desktop(label));
    after(3, vcx);
    section.read_with(vcx, |section, _| {
        assert!(!section.connection.as_ref().unwrap().home());
    });
    assert_eq!(sent(&server, "GET", MACHINES).len(), lists + 1);
    let settled = reads();
    after(60, vcx);
    assert_eq!(reads(), settled, "nothing is still to come");

    // Seen once is seen on every page of this run.
    press("home-move-dismiss", vcx);
    assert!(vcx.debug_bounds("home-move-dismiss").is_none());
    let (_, vcx) = page(&server, cx);
    assert!(vcx.debug_bounds("home-move-dismiss").is_none());
}

/// The old home is a member once the move is done, so whether it may replace an
/// agent's machine is for its own service to say anew. Nobody presses Refresh.
#[gpui::test]
fn after_a_move_the_open_page_of_the_old_home_can_still_replace(cx: &mut TestAppContext) {
    let label = "moved-offline";
    let server = two_machines(label, &["home_moves_v1"]);
    let going = from_here(label, fixture!("home-move"));
    server.route("GET", MOVE, FakeReply::ok(going));
    let here = format!("machine-{label}");
    let mut member: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../roster/src/profiles/machines/fixtures/profile-offline-connected.json"
    )))
    .unwrap();
    member["profile_id"] = json!(server.profile_id());
    member["machine_id"] = json!(here);
    let mut home = member.clone();
    home["home"] = json!(true);
    home["membership_generation"] = json!(null);
    let (_dir, service, _served) = serve_local_service(vec![(200, home), (200, member)]);
    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), Some(service), cx));
    drawn(cx);
    assert!(under_way(&section, cx));

    let mut restarted = server.identity_json();
    restarted["instance_id"] = json!("instance-after");
    restarted["home"] = json!(false);
    server.route("GET", PROFILE, FakeReply::ok(restarted));
    let machines = json!({"machines": [
        {"id": here, "name": "laptop", "home": false, "state": "online",
         "membership_generation": GEN_1},
        {"id": DESKTOP, "name": "desktop", "home": true, "state": "online"}
    ]});
    server.route("GET", MACHINES, FakeReply::ok(machines));
    let done = from_here(label, fixture!("home-move-done"));
    server.route("GET", MOVE, FakeReply::ok(done));
    after(3, cx);
    section.read_with(cx, |section, _| {
        let local = section.local_machine_record().unwrap();
        assert_eq!(local.machine.home, Some(false));
        assert_eq!(section.replace_availability(), Some(true));
        assert_eq!(section.offline.note, None);
    });
}

/// The role of this machine stays the same, but its status names the home. It
/// is read again too where the machines couldn't be listed in the pause.
#[gpui::test]
fn a_member_names_the_new_home_after_a_move_between_two_others(cx: &mut TestAppContext) {
    for (label, listed) in [("watching", true), ("watching-unlisted", false)] {
        let server = two_machines(label, &["home_moves_v1"]);
        let mut joined = server.identity_json();
        joined["home"] = json!(false);
        server.route("GET", PROFILE, FakeReply::ok(joined));
        let here = format!("machine-{label}");
        let going = fixture!("home-move");
        let old = going["move"]["from"]["id"].clone();
        let machines = |moved: bool| {
            FakeReply::ok(json!({"machines": [
                {"id": here, "name": "tower", "home": false, "state": "online",
                 "membership_generation": GEN_1},
                {"id": old, "name": "laptop", "home": !moved, "state": "online"},
                {"id": DESKTOP, "name": "desktop", "home": moved, "state": "online"}
            ]}))
        };
        if listed {
            server.route("GET", MACHINES, machines(false));
            server.route("GET", MOVE, FakeReply::ok(going));
        } else {
            let moving = || FakeReply::json(503, fixture!("error-home-moving"));
            server.route("GET", MACHINES, moving());
            server.route("GET", MOVE, moving());
        }
        let mut before: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../roster/src/profiles/machines/fixtures/profile-offline-connected.json"
        )))
        .unwrap();
        before["profile_id"] = json!(server.profile_id());
        before["machine_id"] = json!(here);
        let mut moved = before.clone();
        moved["home_name"] = json!("desktop");
        moved["home_machine_id"] = json!(DESKTOP);
        let (_dir, service, _served) = serve_local_service(vec![(200, before), (200, moved)]);
        let (section, cx) =
            cx.add_window_view(|_, cx| Section::with_service(server.profile(), Some(service), cx));
        drawn(cx);
        let home = |cx: &mut VisualTestContext| {
            section.read_with(cx, |section, _| {
                section.offline.status.as_ref()?.home_name.clone()
            })
        };
        assert_eq!(home(cx).as_deref(), Some("laptop"), "{label}");

        server.route("GET", MACHINES, machines(true));
        server.route("GET", MOVE, FakeReply::ok(fixture!("home-move-done")));
        after(30, cx);
        assert_eq!(home(cx).as_deref(), Some("desktop"), "{label}");
    }
}

/// The page has no connection: it cancels through what still answers, and has a
/// true connection once the profile is back.
#[gpui::test]
fn a_page_opened_in_the_pause_cancels_the_move_and_connects_afterwards(cx: &mut TestAppContext) {
    let label = "pause-cancel";
    let server = two_machines(label, &["home_moves_v1"]);
    in_the_pause(&server);
    let pause = from_here(label, fixture!("home-move-pause"));
    server.route("GET", MOVE, FakeReply::ok(pause));
    let dir = tempfile::tempdir().unwrap();
    let client = fake_show_cli(dir.path(), &serving_profile_json(&server, label));
    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_client(server.profile(), Some(client), cx));
    cx.simulate_resize(gpui::size(px(1000.), px(2000.)));
    drawn(cx);
    assert!(under_way(&section, cx));

    let lost = FakeReply::json(500, json!({"detail": {"code": "internal", "message": ""}}));
    server.enqueue("POST", CANCEL, lost);
    press("home-move-cancel", cx);
    assert!(cx.debug_bounds("home-move-cancel").is_none());
    section.read_with(cx, |section, _| assert!(section.connection.is_none()));

    let cancelled = from_here(label, fixture!("home-move-cancelled"));
    server.route("POST", CANCEL, FakeReply::ok(cancelled.clone()));
    server.route("GET", MOVE, FakeReply::ok(cancelled));
    server.unroute("GET", PROFILE);
    // Core restarts, and doesn't serve the profile again at once.
    let serving = serving_profile_json(&server, label);
    let mut stopped = serving.clone();
    stopped["state"] = json!("failed");
    stopped["reason"] = json!("The service is starting.");
    let shown = dir.path().join("show.json");
    std::fs::write(&shown, stopped.to_string()).unwrap();
    press("home-move-cancel-again", cx);
    section.read_with(cx, |section, _| {
        assert!(section.connection.is_none());
        assert!(section.home_move.ended().is_some());
    });
    std::fs::write(&shown, serving.to_string()).unwrap();
    after(3, cx);

    let asked = sent(&server, "POST", CANCEL);
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].json(), fixture!("home-move-cancel"));
    assert_eq!(asked[1].json(), asked[0].json());
    assert_eq!(request_id(&asked[1]), request_id(&asked[0]));
    section.read_with(cx, |section, cx| {
        assert!(section.connection.as_ref().unwrap().home());
        assert_eq!(section.machine_entries().len(), 2);
        assert!(section.home_move.paused.is_none());
        assert!(!section.home_move.following);
        assert!(section.pending_cancel(cx).is_none());
    });
}

/// Only a read can tell what became of the start: nothing more is sent.
#[gpui::test]
fn a_page_opened_in_the_pause_settles_a_start_by_what_it_reads(cx: &mut TestAppContext) {
    let label = "pause-start";
    let server = two_machines(label, &["home_moves_v1"]);
    in_the_pause(&server);
    let start = Sent {
        in_flight: false,
        unsure: true,
        ..Sent::first(super::super::Start {
            machine: DESKTOP.into(),
            check_id: "019a7e1f4c207b118a203c40d5e6f702".into(),
            before: None,
        })
    };
    cx.update(|cx| keep(cx, |kept| &mut kept.starts, server.profile_id(), &start));
    let unread = FakeReply::json(503, fixture!("error-home-moving"));
    server.route("GET", MOVE, unread);
    let (section, cx) = page(&server, cx);
    section.read_with(cx, |section, cx| {
        assert!(section.pending_start(cx).is_some())
    });
    assert!(cx.debug_bounds("home-move-start-again").is_none());
    assert!(cx.debug_bounds("home-start-dismiss").is_some());

    let pause = from_here(label, fixture!("home-move-pause"));
    server.route("GET", MOVE, FakeReply::ok(pause));
    after(30, cx);
    assert!(under_way(&section, cx));
    section.read_with(cx, |section, cx| {
        assert!(section.pending_start(cx).is_none())
    });
    assert!(sent(&server, "POST", MOVE).is_empty());
}

/// Begun by another client and ended before this page read again, so the page
/// never saw it go on. The profile itself says that the home is elsewhere now,
/// and a check that is still open was of before.
#[gpui::test]
fn a_move_this_page_never_saw_leaves_no_offer_on_the_old_home(cx: &mut TestAppContext) {
    let label = "unseen";
    let server = two_machines(label, &["home_moves_v1"]);
    let (section, cx) = page(&server, cx);
    press("machine-move-home-1", cx);
    assert!(cx.debug_bounds("home-move-start").is_some());

    let mut restarted = server.identity_json();
    restarted["instance_id"] = json!("instance-after");
    restarted["home"] = json!(false);
    server.route("GET", PROFILE, FakeReply::ok(restarted));
    let machines = json!({"machines": [
        {"id": format!("machine-{label}"), "name": "laptop", "home": false, "state": "online"},
        {"id": DESKTOP, "name": "desktop", "home": true, "state": "online"}
    ]});
    server.route("GET", MACHINES, FakeReply::ok(machines));
    let done = just_ended(from_here(label, fixture!("home-move-done")));
    server.route("GET", MOVE, FakeReply::ok(done));
    section.update(cx, |section, cx| section.reload(cx));
    drawn(cx);
    section.read_with(cx, |section, _| {
        assert_eq!(section.machine_entries()[1].machine.home, Some(true));
    });
    assert!(cx.debug_bounds("machine-move-home-0").is_none());
    assert!(cx.debug_bounds("machine-move-home-1").is_none());
    assert!(cx.debug_bounds("home-move-start").is_none());
    assert!(cx.debug_bounds("home-move-dismiss").is_some());
}

/// The page at rest doesn't ask, so a move that another client began and gave up
/// meanwhile is read only after a start whose reply was lost. It says nothing of
/// that start, which is kept until Core's answer to the same request; nor does one
/// that brought the home here. One that took the home away leaves nothing to start.
#[gpui::test]
fn an_ended_move_settles_a_start_not_known_only_if_the_home_left(cx: &mut TestAppContext) {
    for (label, name, settles) in [
        ("others-failed", "failed", false),
        ("others-came", "came", false),
        ("others-left", "left", true),
        ("known-before", "before", false),
    ] {
        let server = two_machines(label, &["home_moves_v1"]);
        let lost = FakeReply::json(500, json!({"detail": {"code": "internal", "message": ""}}));
        server.enqueue("POST", MOVE, lost);
        let ended = match name {
            "failed" => from_here(label, fixture!("home-move-failed")),
            "came" => {
                let mut came = fixture!("home-move-done");
                came["move"]["to"]["id"] = json!(format!("machine-{label}"));
                came
            }
            _ => from_here(label, fixture!("home-move-done")),
        };
        let minutes = if name == "before" { 60 } else { 0 };
        let ended = FakeReply::ok(ended_before(minutes, ended));
        if name == "before" {
            server.route("GET", MOVE, ended.clone());
        }
        let (section, cx) = page(&server, cx);
        press("machine-move-home-1", cx);
        server.route("GET", MOVE, ended);
        press("home-move-start", cx);
        after(3, cx);
        let kept = section.read_with(cx, |section, cx| section.pending_start(cx));
        assert_eq!(kept.is_none(), settles, "{name}");
        let again = cx.debug_bounds("home-move-start-again");
        assert_eq!(again.is_none(), settles, "{name}");
        // How it ended is told either way, below the start, unless it was before.
        let told = cx.debug_bounds("home-move-dismiss");
        assert_eq!(told.is_none(), name == "before", "{name}");
        if let (Some(again), Some(told)) = (again, told) {
            assert!(again.bottom() < told.top(), "{name}");
        }
        if let Some(kept) = kept {
            server.route("POST", MOVE, FakeReply::json(202, fixture!("home-move")));
            server.route("GET", MOVE, FakeReply::ok(fixture!("home-move")));
            press("home-move-start-again", cx);
            let started = sent(&server, "POST", MOVE);
            assert_eq!(request_id(&started[1]), kept.request_id);
            assert!(under_way(&section, cx));
        }
        cx.update(|window, _| window.remove_window());
    }
}

/// The start's reply is lost, and so is every read until its move is done: the page
/// never saw it go on, and still reads which machine is the home now.
#[gpui::test]
fn a_move_first_read_once_it_is_done_brings_the_new_home(cx: &mut TestAppContext) {
    let label = "unseen-start";
    let server = two_machines(label, &["home_moves_v1"]);
    let (section, cx) = page(&server, cx);
    press("machine-move-home-1", cx);
    let lost = FakeReply::json(500, json!({"detail": {"code": "internal", "message": ""}}));
    server.route("POST", MOVE, lost.clone());
    server.route("GET", MOVE, lost);
    press("home-move-start", cx);
    after(3, cx);

    let mut restarted = server.identity_json();
    restarted["instance_id"] = json!("instance-after");
    restarted["home"] = json!(false);
    server.route("GET", PROFILE, FakeReply::ok(restarted));
    server.route("GET", MACHINES, now_at_desktop(label));
    let done = just_ended(from_here(label, fixture!("home-move-done")));
    server.route("GET", MOVE, FakeReply::ok(done));
    after(3, cx);
    section.read_with(cx, |section, cx| {
        assert!(section.pending_start(cx).is_none());
        assert_eq!(section.listed_home(), Some(DESKTOP));
        assert!(!section.home_move.following);
    });
}

/// This machine is the home neither before nor after, so its own answer tells
/// nothing: the page asks until the list names the new home, but not for ever.
#[gpui::test]
fn a_member_asks_until_the_list_names_the_new_home(cx: &mut TestAppContext) {
    for (label, told) in [("member-told", true), ("member-untold", false)] {
        let server = two_machines(label, &["home_moves_v1"]);
        let mut joined = server.identity_json();
        joined["home"] = json!(false);
        server.route("GET", PROFILE, FakeReply::ok(joined));
        let going = fixture!("home-move");
        let old = going["move"]["from"]["id"].clone();
        let machines = |moved: bool| {
            FakeReply::ok(json!({"machines": [
                {"id": format!("machine-{label}"), "name": "tower", "home": false,
                 "state": "online"},
                {"id": old, "name": "laptop", "home": !moved, "state": "online",
                 "home_copies": []},
                {"id": DESKTOP, "name": "desktop", "home": moved, "state": "online"}
            ]}))
        };
        server.route("GET", MACHINES, machines(false));
        server.route("GET", MOVE, FakeReply::ok(going));
        let (section, cx) = page(&server, cx);
        server.route("GET", MOVE, FakeReply::ok(fixture!("home-move-done")));
        // Read before Core has restarted here: refused, then still of before.
        let moving = FakeReply::json(503, fixture!("error-home-moving"));
        server.enqueue("GET", MACHINES, moving);
        after(3, cx);
        after(3, cx);
        section.read_with(cx, |section, _| {
            assert!(section.home_move.following);
            assert_eq!(section.listed_home(), old.as_str());
        });
        let reads = || sent(&server, "GET", MOVE).len();
        if told {
            server.route("GET", MACHINES, machines(true));
            after(3, cx);
            section.read_with(cx, |section, _| {
                assert_eq!(section.listed_home(), Some(DESKTOP));
            });
        } else {
            for _ in 0..40 {
                after(3, cx);
            }
        }
        section.read_with(cx, |section, _| assert!(!section.home_move.following));
        let settled = reads();
        after(60, cx);
        assert_eq!(reads(), settled, "{label}");
        // Refresh reads once more, and that is all.
        section.update(cx, |section, cx| section.reload(cx));
        drawn(cx);
        after(60, cx);
        assert_eq!(reads(), settled + 1, "{label}");
        cx.update(|window, _| window.remove_window());
    }
}

/// The machines on the page of this computer, to which the home moves from the one
/// that the fixtures move from. That one has `copies` as far as Core says.
fn seen_from_the_new_home(label: &str, moved: bool, copies: Option<Value>) -> FakeReply {
    let old = fixture!("home-move")["move"]["from"]["id"].clone();
    let mut laptop = json!({"id": old, "name": "laptop", "home": !moved, "state": "online"});
    if let Some(copies) = copies {
        laptop["home_copies"] = copies;
    }
    FakeReply::ok(json!({"machines": [
        {"id": format!("machine-{label}"), "name": "desktop", "home": moved, "state": "online"},
        laptop
    ]}))
}

/// Core says nothing of the copies on the old home until that machine has reported.
/// The new home offers the rest meanwhile and asks on by itself, but not for ever.
#[gpui::test]
fn the_new_home_asks_until_the_old_one_has_reported_its_copies(cx: &mut TestAppContext) {
    for (label, reports) in [("copy-late", true), ("copy-never", false)] {
        let server = two_machines(label, &["home_moves_v1"]);
        let mut joined = server.identity_json();
        joined["home"] = json!(false);
        server.route("GET", PROFILE, FakeReply::ok(joined));
        let going = to_here(label, fixture!("home-move"));
        let machines = |moved, copies| seen_from_the_new_home(label, moved, copies);
        server.route("GET", MACHINES, machines(false, None));
        server.route("GET", MOVE, FakeReply::ok(going));
        let (section, cx) = page(&server, cx);

        let mut restarted = server.identity_json();
        restarted["instance_id"] = json!("instance-after");
        server.route("GET", PROFILE, FakeReply::ok(restarted));
        server.route("GET", MACHINES, machines(true, None));
        let done = to_here(label, fixture!("home-move-done"));
        let copy = json!({"move_id": done["move"]["move_id"], "kind": "before_move", "bytes": 5});
        server.route("GET", MOVE, FakeReply::ok(done));
        after(3, cx);
        section.read_with(cx, |section, _| assert!(!section.home_move.following));
        assert!(cx.debug_bounds("machine-move-home-1").is_some(), "{label}");
        assert!(cx.debug_bounds("machine-copy-delete-1-0").is_none());

        if reports {
            server.route("GET", MACHINES, machines(true, Some(json!([copy]))));
            after(3, cx);
            assert!(cx.debug_bounds("machine-copy-delete-1-0").is_some());
        } else {
            for _ in 0..ENDED_READS {
                after(3, cx);
            }
        }
        let settled = sent(&server, "GET", MOVE).len();
        after(60, cx);
        assert_eq!(sent(&server, "GET", MOVE).len(), settled, "{label}");
        cx.update(|window, _| window.remove_window());
    }
}

/// Opened after the move, the page never saw it go on, and the machines it first
/// lists can be of before it or without a report of the old home. Nobody presses
/// Refresh.
#[gpui::test]
fn a_page_opened_just_after_a_move_catches_up_by_itself(cx: &mut TestAppContext) {
    let mut caught_up = Vec::new();
    for (label, moved, minutes) in [
        ("opened-unreported", true, 0),
        ("opened-behind", false, 0),
        ("opened-ahead", true, -1),
    ] {
        let server = two_machines(label, &["home_moves_v1"]);
        let done = ended_before(minutes, to_here(label, fixture!("home-move-done")));
        let copy = json!({"move_id": done["move"]["move_id"], "kind": "before_move", "bytes": 5});
        server.route("GET", MOVE, FakeReply::ok(done));
        let first = seen_from_the_new_home(label, moved, None);
        server.route("GET", MACHINES, first);
        let (_section, cx) = page(&server, cx);
        assert!(cx.debug_bounds("machine-copy-delete-1-0").is_none());
        let then = seen_from_the_new_home(label, true, Some(json!([copy])));
        server.route("GET", MACHINES, then);
        after(3, cx);
        caught_up.push((label, cx.debug_bounds("machine-copy-delete-1-0").is_some()));
        cx.update(|window, _| window.remove_window());
    }
    let expected = ["opened-unreported", "opened-behind", "opened-ahead"];
    assert_eq!(caught_up, expected.map(|label| (label, true)));
}

/// The other machine has reported, or is switched off long after the move: then the
/// page reads the move once as it opens.
#[gpui::test]
fn a_page_opened_after_a_move_with_nothing_to_come_is_at_rest(cx: &mut TestAppContext) {
    for (label, minutes, copies) in [
        ("opened-reported", 0, Some(json!([]))),
        ("opened-later", 60, None),
    ] {
        let server = two_machines(label, &["home_moves_v1"]);
        let done = to_here(label, fixture!("home-move-done"));
        server.route("GET", MOVE, FakeReply::ok(ended_before(minutes, done)));
        let machines = seen_from_the_new_home(label, true, copies);
        server.route("GET", MACHINES, machines);
        let (_section, cx) = page(&server, cx);
        after(60, cx);
        assert_eq!(sent(&server, "GET", MOVE).len(), 1, "{label}");
        assert!(cx.debug_bounds("machine-move-home-1").is_some(), "{label}");
        cx.update(|window, _| window.remove_window());
    }
}

/// The home lists the machine that a failed move was going to as offline until that
/// one has reported again, on its own page too.
#[gpui::test]
fn a_failed_move_leaves_no_machine_listed_as_offline(cx: &mut TestAppContext) {
    let label = "failed-here";
    let server = two_machines(label, &["home_moves_v1"]);
    let mut joined = server.identity_json();
    joined["home"] = json!(false);
    server.route("GET", PROFILE, FakeReply::ok(joined));
    let going = to_here(label, fixture!("home-move"));
    let home = going["move"]["from"]["id"].clone();
    let machines = |reported: bool| {
        let mut here = json!({"id": format!("machine-{label}"), "name": "desktop",
                              "home": false, "state": "offline"});
        if reported {
            here["state"] = json!("online");
            here["home_copies"] = json!([]);
        }
        FakeReply::ok(json!({"machines": [
            {"id": home, "name": "laptop", "home": true, "state": "online", "home_copies": []},
            here
        ]}))
    };
    server.route("GET", MACHINES, machines(true));
    server.route("GET", MOVE, FakeReply::ok(going));
    let (section, cx) = page(&server, cx);
    let state = |cx: &mut VisualTestContext| {
        section.read_with(cx, |section, _| section.machine_entries()[1].machine.state)
    };

    server.route("GET", MACHINES, machines(false));
    let failed = to_here(label, fixture!("home-move-failed"));
    server.route("GET", MOVE, FakeReply::ok(failed));
    after(3, cx);
    assert_eq!(state(cx), MachineState::Offline);
    server.route("GET", MACHINES, machines(true));
    after(3, cx);
    assert_eq!(state(cx), MachineState::Online);
    let settled = sent(&server, "GET", MOVE).len();
    after(60, cx);
    assert_eq!(sent(&server, "GET", MOVE).len(), settled);
}

/// The first read of the move that comes shows it ended already. The page knows from
/// the refusal alone that there was one, and asks until the list names the new home.
#[gpui::test]
fn a_page_opened_in_the_pause_follows_a_move_first_read_as_ended(cx: &mut TestAppContext) {
    let label = "pause-ended";
    let server = two_machines(label, &["home_moves_v1"]);
    in_the_pause(&server);
    let done = from_here(label, fixture!("home-move-done"));
    server.route("GET", MOVE, FakeReply::ok(done));
    let dir = tempfile::tempdir().unwrap();
    let client = fake_show_cli(dir.path(), &serving_profile_json(&server, label));
    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_client(server.profile(), Some(client), cx));
    drawn(cx);
    section.read_with(cx, |section, _| assert!(section.connection.is_none()));

    // Connected, but the list is still of before.
    let mut member = server.identity_json();
    member["home"] = json!(false);
    server.route("GET", PROFILE, FakeReply::ok(member));
    after(10, cx);
    let here = format!("machine-{label}");
    section.read_with(cx, |section, _| {
        assert!(section.connection.is_some());
        assert_eq!(section.listed_home(), Some(here.as_str()));
    });

    server.route("GET", MACHINES, now_at_desktop(label));
    after(3, cx);
    section.read_with(cx, |section, _| {
        assert_eq!(section.listed_home(), Some(DESKTOP));
        assert!(!section.home_move.following);
    });
    let settled = sent(&server, "GET", MOVE).len();
    after(60, cx);
    assert_eq!(sent(&server, "GET", MOVE).len(), settled);
}

/// Core waits for a machine that stays silent, so the list can take longer than the
/// next answer on the move: it is waited for, not thrown away for a new one.
#[gpui::test]
fn a_list_slower_than_the_reads_is_shown(cx: &mut TestAppContext) {
    let label = "slow-list";
    let server = two_machines(label, &["home_moves_v1"]);
    let (section, cx) = page(&server, cx);
    server.route("GET", MACHINES, now_at_desktop(label));
    let lists = || sent(&server, "GET", MACHINES).len();
    let before = lists();
    let failed = from_here(label, fixture!("home-move-failed"));
    let failed = a_move(failed, json!({}));
    section.update(cx, |section, cx| {
        for _ in 0..3 {
            let read = Read {
                moves: Ok(HomeMoves::Latest(Box::new(failed.clone()))),
                verified: Some(true),
                away: None,
            };
            section.home_move_read(read, cx);
            assert!(section.reading);
            assert!(!section.reload_again, "the one on its way is let go");
        }
    });
    drawn(cx);
    assert_eq!(lists(), before + 1);
    section.read_with(cx, |section, _| {
        assert_eq!(section.listed_home(), Some(DESKTOP));
    });
}

/// Core restarts between the read of the profile's entry and the handshake, so
/// another run answers than the entry names. An entry of another machine is no
/// such thing.
#[gpui::test]
fn after_the_pause_a_core_that_restarted_meanwhile_is_asked_again(cx: &mut TestAppContext) {
    for (label, others) in [("raced", false), ("raced-other", true)] {
        let server = two_machines(label, &["home_moves_v1"]);
        in_the_pause(&server);
        let pause = from_here(label, fixture!("home-move-pause"));
        server.route("GET", MOVE, FakeReply::ok(pause));
        let dir = tempfile::tempdir().unwrap();
        let mut entry = serving_profile_json(&server, label);
        let client = fake_show_cli(dir.path(), &entry);
        let (section, cx) =
            cx.add_window_view(|_, cx| Section::with_client(server.profile(), Some(client), cx));
        drawn(cx);
        let paused = |cx: &mut VisualTestContext| {
            section.read_with(cx, |section, _| section.home_move.paused.is_some())
        };
        assert!(paused(cx));

        let cancelled = from_here(label, fixture!("home-move-cancelled"));
        server.route("GET", MOVE, FakeReply::ok(cancelled));
        let mut restarted = server.identity_json();
        restarted["instance_id"] = json!("instance-after");
        server.route("GET", PROFILE, FakeReply::ok(restarted));
        let shown = dir.path().join("show.json");
        if others {
            entry["machine"]["id"] = json!("machine-of-another");
            std::fs::write(&shown, entry.to_string()).unwrap();
            after(10, cx);
            assert!(!paused(cx), "final at once");
        } else {
            after(10, cx);
            assert!(paused(cx), "asked again");
            entry["instance_id"] = json!("instance-after");
            std::fs::write(&shown, entry.to_string()).unwrap();
            after(3, cx);
            section.read_with(cx, |section, _| assert!(section.connection.is_some()));
        }
        cx.update(|window, _| window.remove_window());
    }
}

/// After the pause Core can list the profile as failed for a while, and the page goes
/// on asking. One locked for want of Pro is asked for no more. Core can keep the
/// socket of either, or have none.
#[gpui::test]
fn a_profile_locked_after_the_pause_is_not_waited_for(cx: &mut TestAppContext) {
    for (label, gone) in [("pause-locked", false), ("pause-locked-gone", true)] {
        locked_after_the_pause(label, gone, cx);
    }
}

/// The socket of `server`, away while Core has none for the profile.
fn away_socket(server: &FakeCore) -> std::path::PathBuf {
    server.socket_path().with_file_name("away.sock")
}

fn locked_after_the_pause(label: &str, gone: bool, cx: &mut TestAppContext) {
    let server = two_machines(label, &["home_moves_v1"]);
    in_the_pause(&server);
    let pause = from_here(label, fixture!("home-move-pause"));
    server.route("GET", MOVE, FakeReply::ok(pause));
    let dir = tempfile::tempdir().unwrap();
    let mut entry = serving_profile_json(&server, label);
    let client = fake_show_cli(dir.path(), &entry);
    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_client(server.profile(), Some(client), cx));
    drawn(cx);
    let cancelled = from_here(label, fixture!("home-move-cancelled"));
    server.route("GET", MOVE, FakeReply::ok(cancelled));
    if gone {
        std::fs::rename(server.socket_path(), away_socket(&server)).unwrap();
    }
    let shown = dir.path().join("show.json");
    for (state, waits) in [("failed", true), ("inactive", false)] {
        entry["state"] = json!(state);
        if !waits {
            entry["code"] = json!("pro_required");
        }
        entry["reason"] = json!("It is not served.");
        std::fs::write(&shown, entry.to_string()).unwrap();
        after(10, cx);
        section.read_with(cx, |section, _| {
            assert_eq!(section.home_move.paused.is_some(), waits, "{label} {state}");
            assert_eq!(section.home_move.poll.is_some(), waits, "{label} {state}");
        });
    }
    cx.update(|window, _| window.remove_window());
}

/// Core restarts at the end of the pause and has no socket meanwhile. However long
/// that takes, it counts as none of the tries after another run answered.
#[gpui::test]
fn after_the_pause_a_core_without_a_socket_is_waited_for(cx: &mut TestAppContext) {
    let label = "pause-restart";
    let server = two_machines(label, &["home_moves_v1"]);
    in_the_pause(&server);
    let pause = from_here(label, fixture!("home-move-pause"));
    server.route("GET", MOVE, FakeReply::ok(pause));
    let dir = tempfile::tempdir().unwrap();
    let client = fake_show_cli(dir.path(), &serving_profile_json(&server, label));
    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_client(server.profile(), Some(client), cx));
    drawn(cx);

    std::fs::rename(server.socket_path(), away_socket(&server)).unwrap();
    for _ in 0..RESTARTS + 2 {
        after(3, cx);
        section.read_with(cx, |section, _| {
            assert!(section.connection.is_none() && section.home_move.paused.is_some());
            assert_eq!(section.home_move.restarts, 0);
        });
    }
    let cancelled = from_here(label, fixture!("home-move-cancelled"));
    server.route("GET", MOVE, FakeReply::ok(cancelled));
    server.unroute("GET", PROFILE);
    std::fs::rename(away_socket(&server), server.socket_path()).unwrap();
    after(3, cx);
    section.read_with(cx, |section, _| assert!(section.connection.is_some()));
}

/// What Core lists on a third machine of a profile whose home goes from the
/// machine that the fixtures move from to `desktop`.
fn seen_from_a_third(label: &str, moved: bool) -> FakeReply {
    let old = fixture!("home-move")["move"]["from"]["id"].clone();
    FakeReply::ok(json!({"machines": [
        {"id": format!("machine-{label}"), "name": "tower", "home": false, "state": "online"},
        {"id": old, "name": "laptop", "home": !moved, "state": "online", "home_copies": []},
        {"id": DESKTOP, "name": "desktop", "home": moved, "state": "online"}
    ]}))
}

/// Wait for what the profile's agents bring: they are read on a thread of their own,
/// in real time.
fn until(
    what: &str,
    cx: &mut VisualTestContext,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let limit = std::time::Instant::now() + Duration::from_secs(10);
    cx.run_until_parked();
    while !done(cx) {
        assert!(std::time::Instant::now() < limit, "{what}");
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
    }
}

/// The page of the third machine at rest: its agents are read all along and name the
/// same home, and it asked for a move once, as it opened.
fn at_rest<'a>(
    label: &str,
    server: &FakeCore,
    dir: &tempfile::TempDir,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Management>,
    Entity<Section>,
    &'a mut VisualTestContext,
) {
    crate::desktop::tests::allow_external_wakes(cx);
    let mut member = server.identity_json();
    member["home"] = json!(false);
    server.route("GET", PROFILE, FakeReply::ok(member));
    server.route("GET", MACHINES, seen_from_a_third(label, false));
    server.route("GET", SERVICES, seen_from_a_third(label, false));
    server.route("GET", AGENTS, no_agents());
    let root = dir.path().canonicalize().unwrap();
    let client = fake_show_cli(&root, &serving_profile_json(server, label));
    let profile = server.profile_id().to_owned();
    let (pane, cx) =
        cx.add_window_view(|_, cx| Management::new(Some(client), Some(root), Some(profile), cx));
    drawn(cx);
    let section = pane.read_with(cx, |pane, _| pane.machines.clone().unwrap());
    after(60, cx);
    until("the agents are read", cx, |_| {
        sent(server, "GET", SERVICES).len() > 3
    });
    pane.read_with(cx, |pane, _| {
        let (agents, _) = pane.agents.as_ref().unwrap();
        assert!(agents.machines().1);
    });
    assert_eq!(sent(server, "GET", MOVE).len(), 1);
    (pane, section, cx)
}

fn no_agents() -> FakeReply {
    FakeReply::ok(json!({"items": [], "total": 0}))
}

/// Another client moves the home between two other machines, and the profile's agents
/// say in the pause that the home is away.
#[gpui::test]
fn a_page_at_rest_learns_of_a_move_begun_elsewhere(cx: &mut TestAppContext) {
    let label = "at-rest";
    let server = two_machines(label, &["home_moves_v1"]);
    let dir = tempfile::tempdir().unwrap();
    let (_pane, section, cx) = at_rest(label, &server, &dir, cx);

    server.route("GET", MOVE, FakeReply::ok(fixture!("home-move-pause")));
    for path in [PROFILE, MACHINES, AGENTS] {
        let refused = FakeReply::json(503, fixture!("error-home-moving-pause"));
        server.route("GET", path, refused);
    }
    until("the page learns of the move", cx, |cx| {
        under_way(&section, cx)
    });

    let mut member = server.identity_json();
    member["home"] = json!(false);
    server.route("GET", MOVE, FakeReply::ok(fixture!("home-move-done")));
    server.route("GET", PROFILE, FakeReply::ok(member));
    server.route("GET", MACHINES, seen_from_a_third(label, true));
    after(3, cx);
    section.read_with(cx, |section, _| {
        assert_eq!(section.listed_home(), Some(DESKTOP));
        assert!(!section.home_move.following);
    });
    let settled = sent(&server, "GET", MOVE).len();
    after(60, cx);
    assert_eq!(sent(&server, "GET", MOVE).len(), settled, "at rest again");
}

/// The pause can be over before the agents are read again, as while every window is
/// hidden or the computer sleeps. Then only the home that they name tells.
#[gpui::test]
fn a_page_at_rest_learns_of_a_move_whose_pause_no_read_met(cx: &mut TestAppContext) {
    let label = "pause-unmet";
    let server = two_machines(label, &["home_moves_v1"]);
    let dir = tempfile::tempdir().unwrap();
    let (pane, section, cx) = at_rest(label, &server, &dir, cx);

    let stopping = "the service is not serving";
    let stopping = FakeReply::refused(503, "unavailable", stopping);
    server.route("GET", AGENTS, stopping);
    let failed = sent(&server, "GET", AGENTS).len() + 1;
    until("a read fails", cx, |_| {
        sent(&server, "GET", AGENTS).len() > failed
    });
    assert_eq!(sent(&server, "GET", MOVE).len(), 1);

    server.route("GET", MOVE, FakeReply::ok(fixture!("home-move-done")));
    server.route("GET", MACHINES, seen_from_a_third(label, true));
    server.route("GET", SERVICES, seen_from_a_third(label, true));
    server.route("GET", AGENTS, no_agents());
    until("the page names the new home", cx, |cx| {
        section.read_with(cx, |section, _| section.listed_home() == Some(DESKTOP))
    });
    pane.read_with(cx, |pane, _| {
        let (agents, _) = pane.agents.as_ref().unwrap();
        assert!(agents.away().is_none());
    });
    section.read_with(cx, |section, _| assert!(!section.home_move.following));
}

/// Another client's move begins while this page is at rest. The refusal of what is
/// pressed then says so, also where the read right after it fails.
#[gpui::test]
fn a_refused_press_leads_to_the_move_that_refused_it(cx: &mut TestAppContext) {
    let delete = "/api/profile/home/copies/delete";
    let moving = || FakeReply::json(503, fixture!("error-home-moving"));
    let active = || FakeReply::json(409, fixture!("error-home-move-active"));
    let mut followed = Vec::new();
    for (label, path, refused) in [
        ("check-moving", CHECK, moving()),
        ("delete-moving", delete, moving()),
        ("delete-active", delete, active()),
    ] {
        let server = two_machines(label, &["home_moves_v1"]);
        let copy = json!({"move_id": "019a7e1f4c207b118a203c40d5e6f700",
                          "kind": "before_move", "bytes": 5});
        let here = format!("machine-{label}");
        let machines = json!({"machines": [
            {"id": here, "name": "laptop", "home": true, "state": "online"},
            {"id": DESKTOP, "name": "desktop", "home": false, "state": "online",
             "home_copies": [copy]}
        ]});
        server.route("GET", MACHINES, FakeReply::ok(machines));
        server.route("POST", path, refused);
        let (section, cx) = page(&server, cx);
        let lost = FakeReply::json(500, json!({"detail": {"code": "internal", "message": ""}}));
        server.enqueue("GET", MOVE, lost);
        let going = from_here(label, fixture!("home-move"));
        server.route("GET", MOVE, FakeReply::ok(going));
        if path == CHECK {
            press("machine-move-home-1", cx);
        } else {
            press("machine-copy-delete-1-0", cx);
            press("copy-delete-confirm", cx);
        }
        let offered = cx.debug_bounds("machine-move-home-1").is_some()
            || cx.debug_bounds("machine-copy-delete-1-0").is_some();
        after(3, cx);
        let shown = cx.debug_bounds("home-move-cancel").is_some();

        let mut restarted = server.identity_json();
        restarted["instance_id"] = json!("instance-after");
        restarted["home"] = json!(false);
        server.route("GET", PROFILE, FakeReply::ok(restarted));
        server.route("GET", MACHINES, now_at_desktop(label));
        let done = from_here(label, fixture!("home-move-done"));
        server.route("GET", MOVE, FakeReply::ok(done));
        after(3, cx);
        let home = section.read_with(cx, |section, _| section.listed_home() == Some(DESKTOP));
        followed.push((label, offered, shown, home));
        cx.update(|window, _| window.remove_window());
    }
    let expected = ["check-moving", "delete-moving", "delete-active"];
    assert_eq!(followed, expected.map(|label| (label, false, true, true)));
}

/// Another move can take the place of the one shown before the press arrives.
#[gpui::test]
fn only_the_move_that_was_shown_is_cancelled(cx: &mut TestAppContext) {
    let label = "cancel-other";
    let server = two_machines(label, &["home_moves_v1"]);
    let going = from_here(label, fixture!("home-move"));
    server.route("GET", MOVE, FakeReply::ok(going));
    let (section, cx) = page(&server, cx);
    section.update(cx, |section, cx| {
        section.cancel_home_move("019a7e1f4c207b118a203c40d5e6f700".into(), cx);
        assert!(section.pending_cancel(cx).is_none());
    });
    drawn(cx);
    assert!(sent(&server, "POST", CANCEL).is_empty());
}

/// The profile's own answer says that the home moves, and the read of the move
/// after it fails: a question asked before that isn't left open.
#[gpui::test]
fn a_question_closes_when_only_the_profile_says_that_the_home_moves(cx: &mut TestAppContext) {
    let server = two_machines("said-once", &["home_moves_v1"]);
    let (section, cx) = page(&server, cx);
    press("machine-move-home-1", cx);
    assert!(cx.debug_bounds("home-move-start").is_some());
    in_the_pause(&server);
    let lost = FakeReply::json(500, json!({"detail": {"code": "internal", "message": ""}}));
    server.route("GET", MOVE, lost);
    section.update(cx, |section, cx| section.read_home_move(cx));
    drawn(cx);
    assert!(cx.debug_bounds("home-move-start").is_none());
    section.read_with(cx, |section, _| assert!(section.home_move.following));
}

/// The profile's agents say that the home moves, and the read right after that fails.
#[gpui::test]
fn a_question_closes_when_only_the_agents_say_that_the_home_moves(cx: &mut TestAppContext) {
    let server = two_machines("said-by-agents", &["home_moves_v1"]);
    let (section, cx) = page(&server, cx);
    press("machine-move-home-1", cx);
    assert!(cx.debug_bounds("home-move-start").is_some());
    let lost = FakeReply::json(500, json!({"detail": {"code": "internal", "message": ""}}));
    server.route("GET", MOVE, lost);
    section.update(cx, |section, cx| section.home_moves(cx));
    drawn(cx);
    assert!(cx.debug_bounds("home-move-start").is_none());
}

/// Another client's move is read while the start is on its way: only the start's
/// own answer settles it, and what that says is told.
#[gpui::test]
fn a_start_on_its_way_is_settled_by_its_own_answer_alone(cx: &mut TestAppContext) {
    let label = "on-its-way";
    let server = two_machines(label, &["home_moves_v1"]);
    let (section, cx) = page(&server, cx);
    let start = Sent::first(super::super::Start {
        machine: DESKTOP.into(),
        check_id: "019a7e1f4c207b118a203c40d5e6f702".into(),
        before: None,
    });
    let others = from_here(label, fixture!("home-move"));
    server.route("GET", MOVE, FakeReply::ok(others));
    let pending = |cx: &mut VisualTestContext| {
        section.read_with(cx, |section, cx| section.pending_start(cx).is_some())
    };
    let kept: super::super::Kept<super::super::Start> = |kept| &mut kept.starts;
    let on_its_way = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| keep(cx, kept, server.profile_id(), &start));
        section.update(cx, |section, cx| section.read_home_move(cx));
        drawn(cx);
        assert!(under_way(&section, cx));
        assert!(pending(cx), "a read settled it");
        assert!(cx.debug_bounds("home-move-cancel").is_some());
    };

    // Its reply is lost: a read begun after that tells, none before.
    on_its_way(cx);
    let begun = section.read_with(cx, |section, _| section.home_move.reads);
    cx.update(|_, cx| {
        let lost = Err(ActionError::Unknown);
        assert!(settle(cx, kept, server.profile_id(), &start, &lost));
    });
    assert!(section.read_with(cx, |section, _| section.home_move.reads) > begun);
    drawn(cx);
    assert!(!pending(cx));

    // It is refused because of the other one, which the person is told.
    on_its_way(cx);
    let active = fixture!("error-home-move-active");
    server.enqueue("POST", MOVE, FakeReply::json(409, active.clone()));
    let connection = section.read_with(cx, |section, _| section.connection.clone().unwrap());
    let asked = &start.asked;
    let refused = connection.start_home_move(&asked.machine, &asked.check_id, &start.request_id);
    assert!(cx.update(|_, cx| settle(cx, kept, server.profile_id(), &start, &refused)));
    section.update(cx, |section, cx| {
        section.started(start.clone(), refused, cx)
    });
    drawn(cx);
    assert!(!pending(cx));
    section.read_with(cx, |section, _| {
        let said = section.home_move.note.as_deref();
        assert_eq!(said, active["detail"]["message"].as_str());
    });
}

/// Core has one move at a time, so a new one to anywhere tells that the start
/// without an answer isn't on its way any more.
#[gpui::test]
fn a_move_to_a_third_machine_takes_the_place_of_a_start_not_known(cx: &mut TestAppContext) {
    let label = "third";
    let server = two_machines(label, &["home_moves_v1"]);
    let lost = FakeReply::json(500, json!({"detail": {"code": "internal", "message": ""}}));
    server.enqueue("POST", MOVE, lost);
    let (section, cx) = page(&server, cx);
    press("machine-move-home-1", cx);
    press("home-move-start", cx);
    // Let go by the person alone: nothing is sent, and a start is offered again.
    assert!(cx.debug_bounds("machine-move-home-1").is_none());
    press("home-start-dismiss", cx);
    assert_eq!(sent(&server, "POST", MOVE).len(), 1);
    let lost = FakeReply::json(500, json!({"detail": {"code": "internal", "message": ""}}));
    server.enqueue("POST", MOVE, lost);
    press("machine-move-home-1", cx);
    press("home-move-start", cx);
    section.read_with(cx, |section, cx| {
        assert!(section.pending_start(cx).is_some())
    });

    let mut other = from_here(label, fixture!("home-move"));
    other["move"]["to"] = json!({"id": "machine-third", "name": "studio"});
    server.route("GET", MOVE, FakeReply::ok(other));
    after(3, cx);
    assert!(under_way(&section, cx));
    assert!(cx.debug_bounds("home-move-cancel").is_some());
}

#[gpui::test]
fn another_machine_follows_the_move_and_neither_starts_nor_cancels_one(cx: &mut TestAppContext) {
    let server = two_machines("elsewhere", &["home_moves_v1"]);
    let mut joined = server.identity_json();
    joined["home"] = json!(false);
    server.route("GET", PROFILE, FakeReply::ok(joined));
    let (section, vcx) = page(&server, cx);
    section.read_with(vcx, |section, _| {
        assert_eq!(section.machine_entries().len(), 2)
    });
    assert!(vcx.debug_bounds("machine-move-home-1").is_none());

    in_the_pause(&server);
    server.route("GET", MOVE, FakeReply::ok(fixture!("home-move-pause")));
    let (section, vcx) = page(&server, cx);
    section.read_with(vcx, |section, _| {
        assert!(section.connection.is_none());
        assert!(section.home_move.under_way().unwrap().can_cancel);
    });
    assert!(vcx.debug_bounds("home-move-cancel").is_none());
}

/// Core can take minutes to answer a cancellation, and can answer that it came
/// too late.
#[gpui::test]
fn the_move_is_read_while_it_is_being_cancelled(cx: &mut TestAppContext) {
    let label = "cancelling";
    let server = two_machines(label, &["home_moves_v1"]);
    let going = from_here(label, fixture!("home-move"));
    server.route("GET", MOVE, FakeReply::ok(going.clone()));
    let (section, cx) = page(&server, cx);
    let reads = || sent(&server, "GET", MOVE).len();

    let late = fixture!("error-home-move-too-late");
    server.enqueue("POST", CANCEL, FakeReply::json(409, late.clone()));
    let before = reads();
    press("home-move-cancel", cx);
    assert!(reads() > before, "read again at once");
    section.read_with(cx, |section, cx| {
        assert_eq!(
            section.home_move.note.as_deref(),
            late["detail"]["message"].as_str()
        );
        assert!(section.pending_cancel(cx).is_none());
    });

    let move_id = going["move"]["move_id"].as_str().unwrap().to_owned();
    let cancel = Sent::first(Cancel { move_id });
    cx.update(|_, cx| keep(cx, |kept| &mut kept.cancels, server.profile_id(), &cancel));
    drawn(cx);
    assert!(cx.debug_bounds("home-move-cancelling").is_some());
    let before = reads();
    after(3, cx);
    assert_eq!(reads(), before + 1);

    let done = from_here(label, fixture!("home-move-done"));
    server.route("GET", MOVE, FakeReply::ok(done));
    after(3, cx);
    section.read_with(cx, |section, cx| {
        assert!(section.pending_cancel(cx).is_none());
        assert!(section.home_move.ended().is_some());
    });
}

/// `reply`'s move with `change`.
fn a_move(mut reply: Value, change: Value) -> HomeMove {
    for (name, value) in change.as_object().unwrap() {
        reply["move"][name] = value.clone();
    }
    serde_json::from_value(reply["move"].take()).unwrap()
}

#[test]
fn a_move_says_how_far_it_is_and_how_it_ended() {
    let going = |change| standing(&a_move(fixture!("home-move"), change));
    for (change, said) in [
        (
            json!({}),
            "1.2 GB copied so far. The profile stays open meanwhile.",
        ),
        (
            json!({"phase": "checking", "bytes_done": 0}),
            "The profile stays open meanwhile.",
        ),
        (
            json!({"phase": "pausing", "bytes_done": 0}),
            "The profile is closed meanwhile.",
        ),
        (
            json!({"phase": "handing_over", "bytes_total": 5_304_000_000_u64}),
            "desktop is taking over. The profile is closed meanwhile.",
        ),
    ] {
        assert_eq!(going(change).as_deref(), Some(said));
    }
    assert_eq!(going(json!({"phase": "sealing", "bytes_done": 0})), None);

    let ended = |reply, change| ending(&a_move(reply, change));
    let no_time = json!({"ended_at": null});
    assert_eq!(
        ended(fixture!("home-move-done"), no_time.clone()),
        (
            "This profile\u{2019}s home moved to desktop.".into(),
            vec![]
        )
    );
    let failed = fixture!("home-move-failed");
    let (title, more) = ended(failed.clone(), no_time);
    assert_eq!(
        title,
        "This profile\u{2019}s home didn\u{2019}t move to desktop."
    );
    assert_eq!(
        more,
        [
            "The connection to desktop was lost during the pause.",
            "The home is laptop."
        ]
    );
    let mut failure = failed["move"]["failure"].clone();
    failure["running"] = json!(false);
    let (_, more) = ended(failed.clone(), json!({"failure": failure}));
    assert!(more[1].contains("isn\u{2019}t running again yet"));
    assert_eq!(more.len(), 3);

    let end = epoch_seconds("2026-11-11T12:07:00Z").unwrap();
    let day = 24. * 60. * 60.;
    let shown = |change, days: f64| recent(&a_move(failed.clone(), change), end + days * day);
    assert!(shown(json!({}), 6.9));
    assert!(!shown(json!({}), 7.1));
    for unread in [json!(null), json!("soon")] {
        assert!(shown(json!({"ended_at": unread}), 90.));
    }
}
