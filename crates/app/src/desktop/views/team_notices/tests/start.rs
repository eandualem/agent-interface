use super::*;

#[gpui::test]
fn a_changed_registration_stays_until_the_next_action_or_dismissal(cx: &mut gpui::TestAppContext) {
    let mut harness = open_still("team-changed", |_| {}, cx);
    for (action, verb, replacement) in [
        (START, "start", HELPER),
        (TeamAgentAction::Stop, "stop", COORD),
        (RESTART, "restart", WORKER),
    ] {
        let why = format!("worker changed before {verb}.");
        let path = format!("/api/agents/worker/{verb}");
        harness.core.enqueue(
            "POST",
            &path,
            FakeReply::refused(409, "registration_changed", &why),
        );
        ask(&mut harness, "worker", action);
        answered(&mut harness, "worker");
        read_on(&mut harness, &[]);
        says(&harness, &[&why], "gone");
        read_on(&mut harness, &[listed("worker", replacement, "idle")]);
        says(&harness, &[&why], "replaced");
    }
    harness.update(|pane, _, _| {
        pane.team_notices.ask("worker2", Some(COORD.into()), START);
        assert_eq!(lines(pane), ["Starting worker2…"]);
        pane.team_notices.dismiss(COORD);
    });
    says(&harness, &[], "dismissed");
    harness.finish();
}

/// After two names changed hands, one press can be about two refusals: about one
/// by the registration, about the other by the name.
#[test]
fn an_action_takes_the_place_of_every_refusal_it_is_about() {
    use super::super::{Notices, Outcome, Went};

    let mut notices = Notices::default();
    for (name, registration) in [("alpha", COORD), ("beta", WORKER)] {
        notices.ask(name, Some(registration.into()), START);
        let outcome = Outcome {
            went: Went::RegistrationChanged,
            text: format!("{name} is another agent now."),
            restart: None,
        };
        notices.answer(name, START, outcome, Instant::now());
    }
    notices.ask("beta", Some(COORD.into()), START);
    let said: Vec<_> = notices.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(said, ["Starting beta…"]);
}

#[gpui::test]
fn team_shows_why_the_cli_exited_before_coming_online(cx: &mut gpui::TestAppContext) {
    const WHY: &str = "The CLI exited with status 17.";
    let mut harness = open_still(
        "team-start-exited",
        |core| {
            core.route_fn("POST", "/api/agents/worker/start", |request| {
                if request.json()["wait"] == true {
                    FakeReply::ok(json!({ "ok": false, "ready": "exited", "reason": WHY }))
                } else {
                    FakeReply::ok(json!({
                        "ok": true, "session": "worker", "already_existed": false,
                        "ready": "not_waited"
                    }))
                }
            });
        },
        cx,
    );

    let notices = [false, true].map(|resume| {
        ask(&mut harness, "worker", TeamAgentAction::Start { resume });
        answered(&mut harness, "worker");
        read_on(&mut harness, &agents());
        harness.read(|pane, _| lines(pane))
    });
    let reason = format!("worker: {WHY}");
    assert_eq!(notices, [vec![reason.clone()], vec![reason]]);
    harness.finish();
}

/// Core can take minutes to answer. The line says that the start goes on, until
/// the answer takes its place.
#[gpui::test]
fn a_start_without_an_answer_says_that_it_goes_on(cx: &mut gpui::TestAppContext) {
    const WHY: &str = "The agent's machine did not prepare the launch.";
    let mut harness = open_still("team-start-slow", |_| {}, cx);
    let refused = FakeReply::ok(json!({ "ok": false, "ready": "not_waited", "reason": WHY }));
    let path = "/api/agents/worker/start";
    let held = harness.core.enqueue_held("POST", path, refused);
    ask(&mut harness, "worker", START);
    held.wait_arrived();
    let pass = |harness: &mut BoundViewHarness, seconds| {
        let clock = harness.visual.executor();
        clock.advance_clock(std::time::Duration::from_secs(seconds));
        harness.visual.run_until_parked();
    };
    pass(&mut harness, 9);
    says(&harness, &["Starting worker…"], "at first");
    pass(&mut harness, 2);
    let still = "Still starting worker. This can take a few minutes.";
    says(&harness, &[still], "without an answer");
    held.release();
    answered(&mut harness, "worker");
    let why = format!("worker: {WHY}");
    says(&harness, &[&why], "answered");
    pass(&mut harness, 20);
    says(&harness, &[&why], "later");
    harness.finish();
}

/// Core refuses at once while the profile's home moves, so nothing goes on.
#[gpui::test]
fn a_start_refused_while_the_home_moves_never_says_that_it_goes_on(cx: &mut gpui::TestAppContext) {
    let moving = FakeReply::refused(503, "home_moving", "The home is moving.");
    let start = |core: &FakeCore| core.enqueue("POST", "/api/agents/worker/start", moving);
    let mut harness = open_still("team-start-home-moves", start, cx);
    ask(&mut harness, "worker", START);
    answered(&mut harness, "worker");
    let error = agent_interface_roster::profiles::Error::HomeMoving { retry_after: 1 };
    let why = format!("worker: {}", error.home_refusal().unwrap());
    says(&harness, &[&why], "refused");
    let clock = harness.visual.executor();
    clock.advance_clock(std::time::Duration::from_secs(20));
    harness.visual.run_until_parked();
    says(&harness, &[&why], "later");
    harness.finish();
}
