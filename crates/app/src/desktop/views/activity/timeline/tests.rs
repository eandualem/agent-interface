use agent_interface_roster::views::{
    Data, Ran, Span,
    bound::{self, Request},
};
use serde_json::json;

use super::*;
use crate::desktop::tests::{FakeCore, FakeReply};

const WINDOW: Window = Window {
    start: 100.0,
    end: 200.0,
    pause: 3.0,
};

fn change(agent: &str, state: &str, at: f64) -> Change {
    Change {
        id: at as i64,
        agent: agent.into(),
        state: state.into(),
        reason: None,
        at: Some(at),
    }
}

fn member(name: &str, role: &str) -> Member {
    Member {
        name: name.into(),
        registration_id: Some(format!("{name}-id")),
        role: Some(role.into()),
        ..Member::default()
    }
}

fn swarm(name: &str, began: f64, ended: Option<f64>) -> SwarmRun {
    SwarmRun {
        name: name.into(),
        initiator: "lead".into(),
        began,
        ended,
        members: Vec::new(),
    }
}

fn activity(members: Vec<Member>, changes: Vec<Change>, ran: Ran) -> Activity {
    Activity {
        members,
        history: History::Observed {
            changes,
            complete: true,
            asked: Vec::new(),
        },
        ran,
    }
}

fn drawn(activity: &Activity) -> Vec<Lane<'_>> {
    lanes(activity, &by_agent(activity), &WINDOW, |_| AgentState::Idle)
}

fn names<'a>(lanes: &'a [Lane<'_>]) -> Vec<&'a str> {
    lanes.iter().map(|lane| lane.member.name.as_str()).collect()
}

fn work(began: f64, ended: impl Into<Option<f64>>) -> Mark {
    Mark::new(began, ended.into(), Tone::Work)
}

/// The whole local hour `at` is in.
fn hour(at: f64) -> f64 {
    Local::at(at).expect("a local time").hour_start()
}

#[test]
fn a_line_marks_working_and_waiting_on_you_until_the_next_state_seen() {
    let seen = [
        // Began before the span, and seen again unchanged.
        change("lead", "busy", 50.0),
        change("lead", "busy", 120.0),
        change("lead", "idle", 150.0),
        change("lead", "waiting_for_human", 160.0),
        change("lead", "busy", 180.0),
    ];
    let seen: Vec<&Change> = seen.iter().collect();
    assert_eq!(
        joined(stretches(&seen, &WINDOW), WINDOW.pause),
        [
            work(50.0, 150.0),
            Mark::new(160.0, Some(180.0), Tone::You),
            // The newest state lasts until now.
            work(180.0, None),
        ]
    );
    // What ended before the span is not marked.
    let late = Window {
        start: 155.0,
        ..WINDOW
    };
    assert_eq!(stretches(&seen, &late).len(), 2);
}

#[test]
fn a_pause_too_short_to_see_joins_one_kind_and_never_two() {
    let marks = vec![
        work(10.0, 20.0),
        work(22.0, 30.0),
        // As long as the shortest pause that shows.
        work(33.0, 40.0),
        Mark::new(41.0, Some(42.0), Tone::You),
        work(43.0, None),
        work(50.0, 60.0),
    ];
    assert_eq!(
        joined(marks, 3.0),
        [
            work(10.0, 30.0),
            work(33.0, 40.0),
            Mark::new(41.0, Some(42.0), Tone::You),
            work(43.0, None),
        ]
    );
    // One inside another does not end it sooner.
    assert_eq!(
        joined(vec![work(10.0, 90.0), work(20.0, 30.0)], 3.0),
        [work(10.0, 90.0)]
    );
}

#[test]
fn a_row_is_a_standing_agent_that_worked_waited_or_ran_something_in_the_span() {
    let review = ReviewRun {
        requester_id: "asked-id".into(),
        began: 130.0,
        ended: Some(140.0),
        ..ReviewRun::default()
    };
    let mut activity = activity(
        vec![
            member("quiet", "main"),
            member("early", "main"),
            member("unseen", "main"),
            member("waited", "main"),
            member("asked", "main"),
            member("lead", "main"),
            member("lead-coder", "swarm_member"),
            member("lead-coordinator", "swarm_coordinator"),
        ],
        vec![
            change("early", "busy", 10.0),
            change("early", "idle", 90.0),
            change("quiet", "idle", 120.0),
            change("waited", "waiting_for_human", 130.0),
            change("waited", "idle", 140.0),
            change("lead", "busy", 150.0),
            change("lead-coder", "busy", 150.0),
            change("lead-coordinator", "busy", 150.0),
        ],
        Ran {
            reviews: Ok(vec![review]),
            ..Ran::default()
        },
    );
    // One that only ran something has a row with no line of its own.
    let rows = drawn(&activity);
    assert_eq!(names(&rows), ["lead", "waited", "asked"]);
    assert!(rows[2].line.is_empty());
    // What it ran shows even when the states could not be read.
    activity.history = History::Failed("unavailable");
    assert_eq!(names(&drawn(&activity)), ["asked"]);
}

/// A name can pass to another agent, and an agent can take another name; a
/// review keeps the name its agent had when it asked.
#[test]
fn a_review_stands_with_the_agent_that_asked_whatever_its_name_is_now() {
    let core = FakeCore::start("activity-reviews");
    let agent = |name: &str, registration: &str| {
        json!({"name": name, "registration_id": registration, "runtime": "claude",
               "role": "main", "state": "idle"})
    };
    let review = |name: &str, registration: &str, model: &str| {
        json!({"requester": {"name": name, "agent_id": registration}, "runtime": "codex",
               "model": model, "state": "running", "requested_at": "2027-01-02T10:00:00Z"})
    };
    let none = json!({"items": [], "has_more": false});
    for (path, body) in [
        ("/api/agents/states", none.clone()),
        (
            "/api/agents",
            json!({"items": [agent("lead", "second"), agent("renamed", "third")]}),
        ),
        ("/api/swarms", none.clone()),
        (
            "/api/reviews",
            json!({"items": [
                review("lead", "second", "of the lead there is now"),
                review("lead", "first", "of the lead before it"),
                review("former", "third", "from before it was renamed"),
            ]}),
        ),
        ("/api/command-runs", none.clone()),
        ("/api/browsers", none),
    ] {
        core.route_prefix("GET", path, FakeReply::ok(body));
    }
    let request = Request::Activity(Span::Hour);
    let read = bound::read(&core.connection(), &request, &|| true);
    let Ok(Data::Activity(activity)) = read.result else {
        panic!("{:?}", read.result);
    };
    let rows = drawn(&activity);
    let reviews: Vec<(&str, Vec<&str>)> = rows
        .iter()
        .map(|row| {
            let models = row.reviews.iter().filter_map(|it| it.model.as_deref());
            (row.member.name.as_str(), models.collect())
        })
        .collect();
    assert_eq!(
        reviews,
        [
            ("lead", vec!["of the lead there is now"]),
            ("renamed", vec!["from before it was renamed"]),
        ]
    );
}

/// The end is now in whole seconds, and Core's times keep their fraction.
#[test]
fn an_agent_that_began_within_the_second_shown_has_its_row() {
    let began = WINDOW.end + 0.25;
    let activity = activity(
        vec![member("lead", "main")],
        vec![change("lead", "busy", began)],
        Ran::default(),
    );
    let lanes = drawn(&activity);
    assert_eq!(names(&lanes), ["lead"]);
    assert_eq!(lanes[0].line, [work(began, None)]);
    assert_eq!(length(WINDOW.end - began), "under a minute");
}

#[test]
fn rows_come_by_who_needs_you_then_who_works_then_who_worked_last() {
    let agents = ["a-first", "b-last", "c-works", "d-asks", "e-stuck"];
    let mut changes = vec![
        change("a-first", "busy", 110.0),
        change("a-first", "idle", 120.0),
        change("b-last", "busy", 110.0),
        change("b-last", "idle", 190.0),
        change("c-works", "busy", 115.0),
        change("d-asks", "waiting_for_human", 105.0),
        change("e-stuck", "busy", 105.0),
        change("e-stuck", "blocked", 111.0),
    ];
    changes.sort_by(|a, b| a.at.partial_cmp(&b.at).expect("times"));
    let activity = activity(
        agents.iter().map(|name| member(name, "main")).collect(),
        changes,
        Ran::default(),
    );
    let state = |name: &str| match name {
        "c-works" => AgentState::Working,
        "d-asks" => AgentState::NeedsYou,
        "e-stuck" => AgentState::Blocked,
        _ => AgentState::Idle,
    };
    let rows = lanes(&activity, &by_agent(&activity), &WINDOW, state);
    assert_eq!(
        names(&rows),
        ["d-asks", "e-stuck", "c-works", "b-last", "a-first"]
    );
}

#[test]
fn a_row_holds_what_its_agent_ran_in_the_span() {
    let run = |agent: &str, program: &str, argv: &[&str], began: f64| CommandRun {
        agent: agent.into(),
        program: program.into(),
        argv: argv.iter().map(|argument| (*argument).to_owned()).collect(),
        began,
        ended: Some(began + 5.0),
        ..CommandRun::default()
    };
    let activity = activity(
        vec![member("lead", "main"), member("other", "main")],
        vec![
            change("lead", "busy", 150.0),
            change("other", "busy", 160.0),
        ],
        Ran {
            swarms: Ok(vec![
                swarm("fix", 120.0, None),
                swarm("old", 10.0, Some(90.0)),
            ]),
            // A part that could not be read leaves the others.
            reviews: Err("unavailable"),
            // Newest first, as read.
            commands: Ok(vec![
                run("lead", "git", &["add", "file one"], 180.0),
                run("lead", "cargo", &["test"], 170.0),
                run("other", "cargo", &["test"], 160.0),
                run("lead", "git", &["add", "file", "one"], 150.0),
                run("lead", "cargo", &["test"], 110.0),
            ]),
            holds: Ok(Vec::new()),
        },
    );
    let rows = drawn(&activity);
    let lead = rows
        .iter()
        .find(|lane| lane.member.name == "lead")
        .expect("lead's row");
    assert!(lead.opens());
    assert_eq!(lead.swarms.len(), 1);
    assert_eq!(lead.swarms[0].run.name, "fix");
    assert!(lead.reviews.is_empty());
    // The runs of one command share a line, in the order commands first ran;
    // those whose arguments differ stand apart.
    let commands: Vec<(&str, usize)> = lead
        .commands
        .iter()
        .map(|(typed, runs)| (typed.as_str(), runs.len()))
        .collect();
    assert_eq!(
        commands,
        [
            ("cargo test", 2),
            ("git add file one", 1),
            ("git add \"file one\"", 1),
        ]
    );
    assert_eq!(lead.runs(), 4);
}

#[test]
fn the_strip_is_when_agents_it_ran_worked_and_a_whole_run_once_they_are_gone() {
    let crew = |name: &str, role: &str| SwarmMember {
        name: name.into(),
        role: role.into(),
        ..SwarmMember::default()
    };
    let mut running = swarm("fix", 120.0, None);
    running.members = vec![
        crew("lead-fix-coder", "member"),
        crew("lead-fix-coordinator", "coordinator"),
    ];
    let activity = activity(
        vec![member("lead", "main")],
        vec![
            change("lead", "busy", 100.0),
            // From before the swarm began: not its work.
            change("lead-fix-coder", "busy", 110.0),
            change("lead-fix-coder", "idle", 130.0),
            change("lead-fix-coordinator", "busy", 150.0),
            change("lead-fix-coordinator", "waiting_for_human", 160.0),
        ],
        Ran {
            swarms: Ok(vec![running, swarm("done", 101.0, Some(108.0))]),
            reviews: Ok(vec![ReviewRun {
                requester_id: "lead-id".into(),
                began: 180.0,
                ended: Some(190.0),
                ..ReviewRun::default()
            }]),
            ..Ran::default()
        },
    );
    let rows = drawn(&activity);
    let ran = |began, ended| Mark::new(began, Some(ended), Tone::Ran);
    assert_eq!(
        rows[0].ran,
        [
            ran(101.0, 108.0),
            ran(120.0, 130.0),
            ran(150.0, 160.0),
            ran(180.0, 190.0),
        ]
    );
    let first = &rows[0].swarms[0].crew[0];
    assert_eq!(first.0.name, "lead-fix-coordinator");
    // Its own line still says it waits.
    assert_eq!(first.1[1], Mark::new(160.0, None, Tone::You));
}

#[test]
fn more_than_three_finished_swarms_fold_and_running_ones_never_do() {
    let window = Window {
        start: 0.0,
        ..WINDOW
    };
    // Newest first, as read.
    let runs: Vec<SwarmRun> = vec![
        swarm("new", 90.0, None),
        swarm("d", 80.0, Some(85.0)),
        swarm("c", 70.0, Some(75.0)),
        swarm("long", 60.0, None),
        swarm("b", 50.0, Some(55.0)),
        swarm("a", 40.0, Some(45.0)),
    ];
    let none = Changes::new();
    let swarms: Vec<Swarm<'_>> = runs
        .iter()
        .map(|run| Swarm::new(run, &none, &window))
        .collect();
    let names = |swarms: &[&Swarm<'_>]| -> Vec<String> {
        swarms.iter().map(|swarm| swarm.run.name.clone()).collect()
    };
    let shut = listed(&swarms, false);
    assert_eq!(names(&shut.running), ["long", "new"]);
    assert_eq!(names(&shut.finished), ["d", "c"]);
    assert_eq!(names(&shut.folded), ["b", "a"]);
    assert!(shut.folds);
    let all = listed(&swarms, true);
    assert_eq!(names(&all.finished), ["d", "c", "b", "a"]);
    assert!(all.folded.is_empty() && all.folds);
    // Three are listed as they are.
    let three = listed(&swarms[..5], false);
    assert_eq!(names(&three.finished), ["d", "c", "b"]);
    assert!(!three.folds);
}

#[test]
fn today_starts_with_the_first_work_after_a_quiet_night() {
    let end = 1_800_000_000.0;
    let ago = |hours: f64| end - hours * HOUR;
    // The evening's work, then none for eight hours.
    let night = [
        work(ago(20.0), ago(19.0)),
        work(ago(16.0), ago(15.0)),
        work(ago(7.0), ago(6.0)),
        // Three hours without work is not a night.
        work(ago(3.0), ago(2.0)),
    ];
    assert_eq!(today(night.into_iter(), end), hour(ago(7.0)));
    // Just begun: back to the run of work before it.
    let early = [
        work(ago(20.0), ago(19.0)),
        work(ago(12.0), ago(11.0)),
        work(ago(9.0), ago(8.0)),
        work(ago(1.0), None),
    ];
    assert_eq!(today(early.into_iter(), end), hour(ago(12.0)));
    // With none before it, from there, and an hour at least.
    assert_eq!(
        today([work(ago(2.5), None)].into_iter(), end),
        hour(ago(2.5)).min(hour(end) - HOUR)
    );
    assert_eq!(
        today([work(ago(0.01), None)].into_iter(), end),
        hour(end) - HOUR
    );
    // A day at most, and when nobody worked in one.
    assert_eq!(today([work(ago(40.0), None)].into_iter(), end), end - DAY);
    assert_eq!(today(std::iter::empty(), end), end - DAY);
}

#[test]
fn an_agent_left_waiting_overnight_does_not_keep_the_night_open() {
    let end = 1_800_000_000.0;
    let ago = |hours: f64| end - hours * HOUR;
    let activity = activity(
        vec![member("lead", "main"), member("lead-coder", "swarm_member")],
        vec![
            change("lead", "busy", ago(18.0)),
            change("lead", "waiting_for_human", ago(16.0)),
            // No row of its own, so it does not move the clock either.
            change("lead-coder", "busy", ago(10.0)),
            change("lead-coder", "idle", ago(9.0)),
            change("lead", "busy", ago(5.0)),
        ],
        Ran::default(),
    );
    let changes = by_agent(&activity);
    assert_eq!(
        start(Choice::Today, &activity, &changes, end),
        hour(ago(5.0))
    );
    assert_eq!(start(Choice::Hour, &activity, &changes, end), end - HOUR);
}

#[test]
fn the_clock_says_whole_hours_that_fit_and_each_day_of_a_week() {
    let end = hour(1_800_000_000.0) + 2_400.0;
    let window = |start: f64| Window {
        start,
        end,
        pause: 0.0,
    };
    let said = |choice, window: &Window, width: f32| labels(choice, window, width, 6.6, 8.0);

    let day = window(hour(end) - 5.0 * HOUR);
    let wide = said(Choice::Today, &day, 900.0);
    assert_eq!(wide.len(), 6);
    assert_eq!(wide[0].0, 0.0);
    assert!(
        wide.iter()
            .all(|(_, label)| label.ends_with(&wide[0].1[2..]))
    );
    // Fewer where there is less room, and none into another or into "now".
    let narrow = said(Choice::Today, &day, 160.0);
    assert!(narrow.len() < wide.len() && !narrow.is_empty());
    for pair in narrow.windows(2) {
        assert!(pair[1].0 - pair[0].0 >= 5.0 * 6.6 + 8.0);
    }
    assert!(
        narrow
            .last()
            .is_some_and(|(at, _)| at + 5.0 * 6.6 + 8.0 + 3.0 * 6.6 <= 160.0)
    );

    // The hour just ended leaves no label under "now".
    let sharp = Window {
        end: hour(end) + 30.0,
        ..day
    };
    assert_eq!(said(Choice::Today, &sharp, 900.0).len(), 5);

    let midnight = |back| Local::at(end).and_then(|now| now.midnight(back));
    let week = window(midnight(6).expect("six days ago"));
    let days = said(Choice::Week, &week, 900.0);
    assert!(days.len() >= 6);
    assert_eq!(days[0].0, 0.0);
}

#[test]
fn a_length_is_in_minutes_and_hours() {
    assert_eq!(length(20.0), "under a minute");
    assert_eq!(length(35.0 * 60.0), "35m");
    assert_eq!(length(7_740.0), "2h 09m");
    // Rounded to the hour, not to "1h 60m".
    assert_eq!(length(7_199.0), "2h 00m");
}
