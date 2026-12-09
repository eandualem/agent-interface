use super::*;
use crate::profiles::secrets::tests::served;
use serde_json::{Value as Json, json};

/// The service's own fixtures, copied byte for byte.
fn fixture(name: &str) -> Json {
    serde_json::from_str(match name {
        "runs" => include_str!("fixtures/runs.json"),
        "run" => include_str!("fixtures/run.json"),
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

    // Runs::of uses lazy registration index above LINEAR_DIFF_LIMIT, invalidates on set_active/clear_active,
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
    runs.set_active(vec![make_run(REVIEW, "reg-b", "running", None, None)]);
    assert!(runs.of("reg-a").active().is_empty());
    assert_eq!(runs.of("reg-b").active().len(), 1);
    runs.clear_active();
    assert!(runs.of("reg-b").active().is_empty());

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
