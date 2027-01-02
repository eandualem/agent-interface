use super::*;
use crate::profiles::access::Failure;
use crate::profiles::secrets::tests::served;
use serde_json::{Value as Json, json};

/// The service's own fixtures, copied byte for byte.
fn fixture(name: &str) -> Json {
    serde_json::from_str(match name {
        "runs" => include_str!("fixtures/runs.json"),
        "run" => include_str!("fixtures/run.json"),
        "run-stop-pending" => include_str!("fixtures/run-stop-pending.json"),
        "run-stop-confirmed" => include_str!("fixtures/run-stop-confirmed.json"),
        "run-stop-unconfirmed" => include_str!("fixtures/run-stop-unconfirmed.json"),
        "run-stop-withdrawn" => include_str!("fixtures/run-stop-withdrawn.json"),
        "error-run-ended" => include_str!("fixtures/error-run-ended.json"),
        "error-run-not-found" => include_str!("fixtures/error-run-not-found.json"),
        _ => panic!("no fixture {name}"),
    })
    .unwrap()
}

const REVIEW: &str = "0193a1b2c3d47e5f8a9b0c1d2e3f4a60";
const BUILD: &str = "0193a1b2c3d47e5f8a9b0c1d2e3f4a61";
const THIRD: &str = "0193a1b2c3d47e5f8a9b0c1d2e3f4a62";

fn ids(runs: &[Run]) -> Vec<String> {
    runs.iter().map(|run| run.run_id.clone()).collect()
}

#[test]
fn active_runs_and_one_run_decode_from_the_services_fixtures() {
    let (connection, server) = served(vec![(200, fixture("runs")), (200, fixture("run"))]);
    let runs = connection.runs().unwrap();
    assert_eq!(runs.len(), 2);
    let build = &runs[1];
    assert_eq!(
        (
            build.kind.as_str(),
            build.label.as_str(),
            build.state.as_str()
        ),
        ("build", "cargo build --workspace", "queued")
    );
    assert_eq!(build.waiting_on.as_deref(), Some("build slot"));
    assert_eq!(build.queued_at.as_deref(), Some("2026-11-10T10:13:05Z"));
    assert_eq!((&build.started_at, build.exit_code), (&None, None));
    let run = connection.run(REVIEW).unwrap();
    assert_eq!(run, runs[0]);
    assert_eq!(
        run.agent_id.as_deref(),
        Some("0193a1b2c3d47e5f8a9b0c1d2e3f4a5b")
    );
    assert_eq!(
        run.progress.as_deref(),
        Some("Reviewing crates/protocol/src/runs.rs")
    );
    assert_eq!(run.agent.as_deref(), Some("builder"));
    assert_eq!(
        run.review,
        Some(Review {
            runtime: Some("codex".into()),
            model: Some("gpt-example".into()),
            effort: Some("high".into()),
        })
    );
    assert_eq!(build.review, None);
    // Only a 32-digit lowercase ID is put in a path.
    for refused in [
        "../agents",
        "0193A1B2C3D47E5F8A9B0C1D2E3F4A60",
        "0193a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a60",
    ] {
        assert_eq!(connection.run(refused), Err(Error::Invalid));
    }
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("GET /api/runs HTTP/1.1\r\n"));
    assert!(requests[2].starts_with(&format!("GET /api/runs/{REVIEW} HTTP/1.1\r\n")));
    assert_eq!(requests.len(), 3);
}

#[test]
fn a_run_that_is_not_the_one_asked_for_or_does_not_decode_is_refused() {
    let mut other = fixture("run");
    other["run_id"] = json!(BUILD);
    // Mistyped optional fields read as absent and keep the run.
    let mut mistyped = fixture("run");
    for (field, value) in [
        ("exit_code", json!("zero")),
        ("progress", json!(7)),
        ("agent", json!(["builder"])),
    ] {
        mistyped[field] = value;
    }
    mistyped["review"]["model"] = json!(5);
    // An array is not a run or a review, though either would decode from one.
    let positional = json!([BUILD, null, "builder", "build", "cargo build", "running"]);
    let mut listed_review = fixture("run");
    listed_review["run_id"] = json!(THIRD);
    listed_review["review"] = json!(["codex", "gpt-example", "high"]);
    // A body nested deeper than the roster allows is refused before decoding.
    let mut deep = fixture("run");
    deep["progress"] = (0..129).fold(json!(0), |inner, _| json!([inner]));
    let (connection, server) = served(vec![
        (200, other),
        (200, deep),
        (200, positional.clone()),
        (
            200,
            json!({"items": [{"run_id": REVIEW}, mistyped, {"kind": "test"}, positional, listed_review]}),
        ),
        (200, json!({"items": {}})),
    ]);
    assert_eq!(connection.run(REVIEW), Err(Error::Invalid));
    assert_eq!(connection.run(REVIEW), Err(Error::Invalid));
    assert_eq!(connection.run(BUILD), Err(Error::Invalid));
    let listed = connection.runs().unwrap();
    assert_eq!(ids(&listed), [REVIEW, THIRD]);
    assert_eq!(listed[1].review, None);
    assert_eq!((listed[0].exit_code, &listed[0].progress), (None, &None));
    assert_eq!(listed[0].agent, None);
    let review = listed[0].review.as_ref().unwrap();
    assert_eq!(
        (review.model.as_deref(), review.runtime.as_deref()),
        (None, Some("codex"))
    );
    assert_eq!(connection.runs(), Err(Error::Invalid));
    server.join().unwrap();
}

#[test]
fn runs_indexing_staleness_and_book_lifecycle_track_departed_and_recalled_runs() {
    let make_run = |id: &str,
                    agent_id: &str,
                    state: &str,
                    finished_at: Option<&str>,
                    session: Option<&str>| Run {
        run_id: id.into(),
        agent_id: Some(agent_id.into()),
        agent: Some("worker".into()),
        kind: "build".into(),
        label: "cargo test".into(),
        state: state.into(),
        waiting_on: None,
        queued_at: None,
        started_at: None,
        finished_at: finished_at.map(str::to_owned),
        exit_code: (state == "finished").then_some(0),
        progress: None,
        session: session.map(str::to_owned),
        review: None,
        stop_requested_by: None,
        stop_requested_at: None,
        stop_confirmed_at: None,
    };

    // Run::view only accepts `run-<own_run_id>` (rejecting other IDs or non-view sessions).
    let own_view = make_run(
        REVIEW,
        "reg-a",
        "running",
        None,
        Some(&format!("run-{REVIEW}")),
    );
    let other_view = make_run(
        REVIEW,
        "reg-a",
        "running",
        None,
        Some(&format!("run-{BUILD}")),
    );
    assert_eq!(own_view.view(), Some(format!("run-{REVIEW}")).as_deref());
    assert_eq!(other_view.view(), None);

    // Runs::of uses lazy registration index above LINEAR_DIFF_LIMIT, invalidates on clear_active,
    // and hides active runs while keeping finished runs when stale.
    let mut many_active = Vec::new();
    for i in 0..40u32 {
        let id = format!("{i:032x}");
        let reg = if i % 2 == 0 { "reg-a" } else { "reg-b" };
        many_active.push(make_run(&id, reg, "running", None, None));
    }
    let finished_a = make_run(
        THIRD,
        "reg-a",
        "finished",
        Some("2026-11-10T10:15:00Z"),
        None,
    );
    let mut runs = Runs::new(many_active, vec![finished_a], false);
    let expected_reg_a: Vec<String> = (0..40u32)
        .filter(|i| i % 2 == 0)
        .map(|i| format!("{i:032x}"))
        .collect();
    assert_eq!(
        runs.of("reg-a")
            .active()
            .iter()
            .map(|r| r.run_id.as_str())
            .collect::<Vec<_>>(),
        expected_reg_a
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
    );
    assert_eq!(ids(runs.of("reg-a").finished()), vec![THIRD]);
    runs.stale = true;
    assert!(runs.of("reg-a").active().is_empty());
    assert_eq!(runs.of("reg-a").finished().len(), 1);

    runs.stale = false;
    runs.clear_active();
    assert!(runs.of("reg-a").active().is_empty());
    assert_eq!(runs.of("reg-a").finished().len(), 1);

    // Book::recalling filters invalid/duplicate IDs and preserves recall order in finished_ids.
    let mut book = Book::recalling(vec![
        BUILD.into(),
        "not-a-uuid".into(),
        BUILD.into(),
        THIRD.into(),
    ]);
    assert_eq!(book.finished_ids(), vec![BUILD, THIRD]);

    // Book lifecycle:
    // 1. list_for_at records active REVIEW;
    // 2. second list_for_at sees REVIEW depart -> Gone contains REVIEW;
    // 3. settle reads REVIEW (now finished), recalls BUILD (finished with view) and THIRD (404 -> dropped);
    // 4. failed list_for_at after STALE marks missed=true and runs.stale=true;
    // 5. review_views drops BUILD's session on 404 once VIEWS interval has passed.
    let mut active_review = fixture("run");
    active_review["state"] = json!("running");
    let mut ended_review = fixture("run");
    ended_review["state"] = json!("finished");
    ended_review["finished_at"] = json!("2026-11-10T10:20:00Z");
    let mut ended_build = fixture("run");
    ended_build["run_id"] = json!(BUILD);
    ended_build["state"] = json!("finished");
    ended_build["finished_at"] = json!("2026-11-10T10:10:00Z");
    ended_build["session"] = json!(format!("run-{BUILD}"));

    let (connection, server) = served(vec![
        // 1. list_for_at -> [REVIEW]
        (200, json!({"items": [active_review.clone()]})),
        // 2. list_for_at -> [] (REVIEW departed)
        (200, json!({"items": []})),
        // 3. settle: lookup departed REVIEW -> finished
        (200, ended_review),
        // 4. settle: recall BUILD -> finished with view
        (200, ended_build),
        // 5. settle: recall THIRD -> 404 (dropped permanently)
        (404, json!({})),
        // 6. list_for_at -> [active_review]
        (200, json!({"items": [active_review]})),
        // 7. failed list_for_at -> 500 (missed=true, stale=true once STALE elapsed)
        (500, json!({})),
        // 8. review_views: BUILD -> 404 (clears session)
        (404, json!({})),
    ]);

    let t0 = Instant::now();
    let gone1 = book.list_for_at(&connection, Some(t0), true, t0);
    assert!(!gone1.missed());
    assert_eq!(ids(book.runs().active()), vec![REVIEW]);

    // Anchor list_for_at's deadline well ahead of wall-clock Instant::now() so settle()
    // never races the LOOKING budget under CI load.
    let settle_now = Instant::now() + Duration::from_secs(60);
    let gone2 = book.list_for_at(&connection, Some(t0), false, settle_now);
    assert!(!gone2.missed());
    assert!(book.runs().active().is_empty());
    book.settle(&connection, gone2, &|| true);
    // REVIEW (newest finished_at) precedes recalled BUILD; THIRD was dropped on 404.
    assert_eq!(ids(book.runs().finished()), vec![REVIEW, BUILD]);
    assert_eq!(book.finished_ids(), vec![REVIEW, BUILD]);

    let t1 = Instant::now();
    let _ = book.list_for_at(&connection, Some(t1), true, t1);
    let missed = book.list_for_at(&connection, Some(t1), true, t1 + STALE);
    assert!(missed.missed());
    assert!(book.runs().stale);

    // review_views clears BUILD's session when 404 arrives after VIEWS elapsed.
    assert!(book.runs().finished()[1].view().is_some());
    book.review_views(
        &connection,
        Instant::now() + VIEWS + Duration::from_secs(60),
        &|| true,
    );
    assert_eq!(book.runs().finished()[1].view(), None);

    let requests = server.join().unwrap();
    assert!(requests[3].starts_with(&format!("GET /api/runs/{REVIEW} HTTP/1.1\r\n")));
    assert!(requests[4].starts_with(&format!("GET /api/runs/{BUILD} HTTP/1.1\r\n")));
    assert!(requests[5].starts_with(&format!("GET /api/runs/{THIRD} HTTP/1.1\r\n")));
    assert!(requests[8].starts_with(&format!("GET /api/runs/{BUILD} HTTP/1.1\r\n")));
}

/// The roster stays as last read while the profile's home is away, and the runs with
/// it, also at the first read after it that comes before their own list. A run that
/// ends just then isn't lost.
#[test]
fn runs_stay_and_none_is_lost_while_the_home_is_away() {
    let moving = || (503, json!({"detail": {"code": "home_moving"}}));
    let mut active = fixture("run");
    active["state"] = json!("running");
    let mut ended = fixture("run");
    ended["state"] = json!("finished");
    ended["finished_at"] = json!("2026-11-10T10:20:00Z");
    let empty = json!({"items": []});
    let (connection, server) = served(vec![
        (200, json!({"items": [active]})),
        moving(),
        // Gone from the list, and refused when it is read by its ID.
        (200, empty.clone()),
        moving(),
        (200, empty),
        (200, ended),
    ]);
    let mut book = Book::default();
    let at = Instant::now();
    let _ = book.list_for_at(&connection, Some(at), true, at);
    assert!(
        book.list_for_at(&connection, None, true, at + STALE)
            .missed()
    );
    assert!(!book.runs().stale, "the runs' own read was refused");
    let away = Some(Error::HomeMoving { retry_after: 10 });
    book.age_at(away, at + 3 * STALE);
    // Core can say to ask again only after as long as the runs are shown.
    book.age_at(None, at + 4 * STALE);
    assert!(!book.runs().stale, "the first good read of the roster");
    book.age_at(Some(Error::Unavailable), at + 5 * STALE);
    assert!(book.runs().stale, "an outage counts as before");

    // The lookups have time enough, however slow the machine is.
    let later = Instant::now() + Duration::from_secs(60);
    let gone = book.list_for_at(&connection, None, true, later);
    book.settle(&connection, gone, &|| true);
    assert!(book.runs().finished().is_empty());
    assert_eq!(book.finished_ids(), vec![REVIEW], "kept for the next start");
    let gone = book.list_for_at(&connection, None, true, later);
    book.settle(&connection, gone, &|| true);
    assert_eq!(ids(book.runs().finished()), vec![REVIEW]);
    assert_eq!(book.finished_ids(), vec![REVIEW]);
    server.join().unwrap();
}

/// However many runs ended in this session, the one that couldn't be read is the first
/// the next start reads back: nothing else holds it.
#[test]
fn a_run_still_to_read_back_is_not_cut_off_behind_the_others() {
    let mut active = fixture("run");
    active["state"] = json!("running");
    let (connection, server) = served(vec![
        (200, json!({"items": [active]})),
        (200, json!({"items": []})),
        (503, json!({"detail": {"code": "home_moving"}})),
    ]);
    let mut book = Book::default();
    let later = Instant::now() + Duration::from_secs(60);
    let _ = book.list_for_at(&connection, None, true, later);
    let run = book.runs().active()[0].clone();
    let ended = (0..FINISHED).map(|at| Run {
        run_id: format!("{at:032x}"),
        state: "finished".into(),
        session: None,
        ..run.clone()
    });
    book.keep_ended(ended.collect());
    let gone = book.list_for_at(&connection, None, true, later);
    book.settle(&connection, gone, &|| true);
    let kept = book.finished_ids();
    assert_eq!(kept.first().map(String::as_str), Some(REVIEW));
    assert_eq!(kept.len(), FINISHED);
    assert_eq!(kept.iter().collect::<HashSet<_>>().len(), FINISHED);
    server.join().unwrap();
}

const AGENT: &str = "0193a1b2c3d47e5f8a9b0c1d2e3f4a5b";

#[test]
fn stopping_a_run_reads_who_asked_and_whether_it_was_confirmed() {
    let (connection, server) = served(vec![
        (200, fixture("run-stop-pending")),
        (409, fixture("error-run-ended")),
        (404, fixture("error-run-not-found")),
    ]);
    let Stopped::Accepted(pending) = connection.stop_run("builder", AGENT, BUILD).unwrap() else {
        panic!("a running run is accepted");
    };
    let by = pending.stop_requested_by.unwrap();
    assert_eq!(
        (by.kind, by.name.as_deref()),
        (RequesterKind::Agent, Some("builder"))
    );
    assert_eq!(
        pending.stop_requested_at.as_deref(),
        Some("2026-11-10T10:16:00Z")
    );
    assert_eq!(pending.stop_confirmed_at, None);
    let Stopped::Ended(ended) = connection.stop_run("builder", AGENT, BUILD).unwrap() else {
        panic!("an ended run comes back as it ended");
    };
    assert_eq!(
        ended.stop_confirmed_at.as_deref(),
        Some("2026-11-10T10:16:06Z")
    );
    let Err(Failure::Refused(refusal)) = connection.stop_run("builder", AGENT, BUILD) else {
        panic!("another agent's run is refused with the service's words");
    };
    assert_eq!(refusal.code, "not_found");
    let requests = server.join().unwrap();
    assert!(requests.iter().all(|request| !request.starts_with("POST ")
        || request.starts_with(&format!(
            "POST /api/agents/builder/runs/{BUILD}/stop?expected_registration_id={AGENT} HTTP/1.1\r\n"
        ))));
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.starts_with("POST "))
            .count(),
        3
    );
}

#[test]
fn an_unconfirmed_stop_and_a_withdrawn_queued_run_read_apart() {
    let unconfirmed: Run = serde_json::from_value(fixture("run-stop-unconfirmed")).unwrap();
    assert!(unconfirmed.stop_requested_at.is_some() && unconfirmed.stop_confirmed_at.is_none());
    let withdrawn: Run = serde_json::from_value(fixture("run-stop-withdrawn")).unwrap();
    let by = withdrawn.stop_requested_by.unwrap();
    assert_eq!((by.kind, by.name), (RequesterKind::Owner, None));
    assert!(withdrawn.stop_confirmed_at.is_some());
    // An unknown kind or a mistyped requester never hides the run.
    let mut odd = fixture("run-stop-pending");
    odd["stop_requested_by"] = json!({"kind": "robot"});
    let odd: Run = serde_json::from_value(odd).unwrap();
    assert_eq!(odd.stop_requested_by.unwrap().kind, RequesterKind::Unknown);
    let mut mistyped = fixture("run-stop-pending");
    mistyped["stop_requested_by"] = json!("builder");
    let mistyped: Run = serde_json::from_value(mistyped).unwrap();
    assert_eq!(mistyped.stop_requested_by, None);
}

#[test]
fn stop_run_requires_matching_registration_and_confirmed_or_requested_outcome() {
    const WORKER: &str = "1234567890abcdef1234567890abcdef";
    const QUEUED_RUN: &str = "0193a1b2c3d47e5f8a9b0c1d2e3f4a62";

    let mut ended_lost = fixture("error-run-ended");
    ended_lost["detail"]["current"]["state"] = json!("lost");
    let mut wrong_agent = fixture("run-stop-pending");
    wrong_agent["agent_id"] = json!(WORKER);
    let mut unknown_state = fixture("run-stop-pending");
    unknown_state["state"] = json!("paused");
    let mut missing_request_at = fixture("run-stop-pending");
    missing_request_at["stop_requested_at"] = json!(null);
    let mut invalid_request_at = fixture("run-stop-pending");
    invalid_request_at["stop_requested_at"] = json!("invalid");
    let mut impossible_leap_request_at = fixture("run-stop-pending");
    impossible_leap_request_at["stop_requested_at"] = json!("2026-11-10T10:16:60Z");
    let mut invalid_confirm_at = fixture("run-stop-confirmed");
    invalid_confirm_at["stop_confirmed_at"] = json!("invalid");
    let mut ended_still_running = fixture("error-run-ended");
    ended_still_running["detail"]["current"]["state"] = json!("running");

    let (connection, server) = served(vec![
        (200, fixture("run-stop-withdrawn")),
        (409, ended_lost),
        (200, wrong_agent),
        (200, unknown_state),
        (200, fixture("run-stop-unconfirmed")),
        (200, missing_request_at),
        (200, invalid_request_at),
        (200, impossible_leap_request_at),
        (200, invalid_confirm_at),
        (409, ended_still_running),
    ]);

    // A queued run withdrawn with valid RFC 3339 confirmation succeeds.
    let Stopped::Accepted(withdrawn) = connection.stop_run("worker", WORKER, QUEUED_RUN).unwrap()
    else {
        panic!("confirmed withdrawal succeeds");
    };
    assert_eq!(withdrawn.state, "cancelled");
    assert!(withdrawn.stop_confirmed_at.is_some());

    // A lost run is a valid terminal state on 409 run_ended.
    let Stopped::Ended(lost) = connection.stop_run("builder", AGENT, BUILD).unwrap() else {
        panic!("lost run is a valid terminal state");
    };
    assert_eq!(lost.state, "lost");

    // Mismatched registration, unknown state, unconfirmed cancellation,
    // missing/invalid RFC 3339 timestamps (including impossible leap seconds),
    // and 409 run_ended carrying an active state all fail closed as
    // Error::Invalid so retry stays available.
    for _ in 0..8 {
        assert_eq!(
            connection.stop_run("builder", AGENT, BUILD),
            Err(Failure::Connection(Error::Invalid))
        );
    }
    let _ = server.join().unwrap();
}

#[test]
fn roster_and_run_reads_drop_non_rfc3339_stop_timestamps() {
    let mut bad_active = fixture("run-stop-pending");
    bad_active["stop_requested_at"] = json!("invalid");
    let mut bad_leap = fixture("run-stop-pending");
    bad_leap["stop_requested_at"] = json!("2026-11-10T10:16:60Z");
    let mut bad_confirmed = fixture("run-stop-confirmed");
    bad_confirmed["stop_confirmed_at"] = json!("not-a-timestamp");

    let (connection, server) = served(vec![
        (
            200,
            json!({"items": [bad_active.clone(), bad_leap.clone(), bad_confirmed.clone()]}),
        ),
        (200, bad_active),
        (200, bad_leap),
    ]);

    let listed = connection.runs().unwrap();
    assert_eq!(listed.len(), 3);
    assert_eq!(listed[0].stop_requested_at, None);
    assert_eq!(listed[1].stop_requested_at, None);
    assert_eq!(
        listed[2].stop_requested_at.as_deref(),
        Some("2026-11-10T10:16:00Z")
    );
    assert_eq!(listed[2].stop_confirmed_at, None);

    let single = connection.run(BUILD).unwrap();
    assert_eq!(single.stop_requested_at, None);
    let single_leap = connection.run(BUILD).unwrap();
    assert_eq!(single_leap.stop_requested_at, None);
    let _ = server.join().unwrap();

    // Leap second 60 is valid only at 23:59 UTC (including equivalent offsets).
    assert!(valid_rfc3339("2026-12-31T23:59:60Z"));
    assert!(valid_rfc3339("2027-01-01T01:59:60+02:00"));
    assert!(valid_rfc3339("2026-12-31T18:59:60-05:00"));
    assert!(!valid_rfc3339("2026-11-10T10:16:60Z"));
    assert!(!valid_rfc3339("2026-12-31T23:59:60+01:00"));
}

/// A run the push stream gives shows at once and ends once: a frame from before its
/// end, which the list had already told of, doesn't bring it back.
#[test]
fn the_streams_runs_enter_and_leave_the_book_between_list_reads() {
    let run = |id: &str, state: &str| Run {
        run_id: id.into(),
        state: state.into(),
        ..serde_json::from_value(fixture("run")).unwrap()
    };
    // BUILD ended before this start of the app and is not read back yet.
    let mut book = Book::recalling(vec![BUILD.into()]);
    let at = Instant::now();
    // The list the book followed before is long past.
    book.listed_at = Some(at);
    let later = at + 2 * STALE;
    book.apply(run(BUILD, "running"), later);
    assert!(book.runs().active().is_empty(), "it has ended");
    book.apply(run(REVIEW, "queued"), later);
    book.apply(run(REVIEW, "running"), later);
    assert_eq!(ids(book.runs().active()), [REVIEW]);
    book.apply(run(REVIEW, "queued"), later);
    assert_eq!(book.runs().active()[0].state, "running");
    book.age_at(None, later);
    assert!(!book.runs().stale, "its age counts from the frame");
    // A list that holds it again has more to say than a lookup that is still due.
    book.recalled.push(REVIEW.into());
    // Nor does a frame from before a stop take back that it was asked for.
    let mut asked = run(REVIEW, "running");
    asked.stop_requested_at = Some("2026-11-10T10:16:00Z".into());
    book.apply(asked.clone(), later);
    book.apply(run(REVIEW, "running"), later);
    assert_eq!(book.runs().active(), [asked]);
    // More frames don't make up for a list that can't be read.
    book.apply(run(THIRD, "running"), later + STALE);
    book.age_at(None, later + STALE);
    assert!(book.runs().stale);

    for id in [REVIEW, THIRD, BUILD] {
        book.apply(run(id, "finished"), later + STALE);
    }
    assert!(!book.runs().stale, "an empty book is never too old");
    book.apply(run(REVIEW, "running"), later + STALE);
    assert!(book.runs().active().is_empty());
    assert_eq!(ids(book.runs().finished()), [THIRD, BUILD, REVIEW]);
    assert!(book.recalled.is_empty(), "BUILD needs no read of its own");
    assert_eq!(book.finished_ids(), [THIRD, REVIEW, BUILD]);
}

/// Runs that can't be listed don't look current for longer because the profile's home
/// was away for a while: their age only stands still meanwhile.
#[test]
fn runs_are_as_old_after_the_home_was_away_as_before() {
    let run = |id: &str, state: &str| Run {
        run_id: id.into(),
        state: state.into(),
        ..serde_json::from_value(fixture("run")).unwrap()
    };
    let second = Duration::from_secs(1);
    let at = Instant::now();
    let (left, back) = (at + 20 * second, at + 80 * second);
    for pushed_meanwhile in [false, true] {
        let mut book = Book::default();
        let away = || Some(Error::HomeMoving { retry_after: 10 });
        book.apply(run(REVIEW, "running"), at);
        if pushed_meanwhile {
            book.apply(run(REVIEW, "finished"), left);
        }
        book.age_at(away(), left);
        for waited in [STALE, STALE + second] {
            book.age_meanwhile_at(left + waited);
            assert!(!book.runs().stale, "no read said that it is back");
        }
        book.age_at(away(), left + STALE + second);
        if pushed_meanwhile {
            // It came during that read, and is taken in after it.
            book.apply(run(BUILD, "running"), left + STALE);
        }
        book.age_at(None, back);
        assert!(!book.runs().stale, "their own list comes after the roster");
        let left_to_show = if pushed_meanwhile { STALE } else { 10 * second };
        book.age_at(Some(Error::Unavailable), back + left_to_show - second);
        assert!(!book.runs().stale, "pushed: {pushed_meanwhile}, too early");
        book.age_at(Some(Error::Unavailable), back + left_to_show);
        assert!(book.runs().stale, "pushed: {pushed_meanwhile}, too late");
    }
}

/// A worker whose source went while it took in what the stream told asks for nothing.
#[test]
fn a_book_reads_no_list_once_its_source_is_gone() {
    let (connection, server) = served(Vec::new());
    let mut book = Book::default();
    let run = serde_json::from_value(fixture("run")).unwrap();
    book.apply(run, Instant::now());
    assert_eq!(ids(book.runs().active()), [REVIEW]);
    let gone = book.list_for(&connection, None, true, &|| false);
    assert!(!gone.missed(), "a request was made");
    assert_eq!(ids(book.runs().active()), [REVIEW]);
    server.join().unwrap();
}
