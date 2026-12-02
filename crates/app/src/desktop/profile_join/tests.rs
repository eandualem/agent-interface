use super::*;

fn event(outcome: Option<Outcome>, message: Option<&str>) -> Event {
    Event {
        sequence: 1,
        step: None,
        status: "failed".into(),
        code: Some("code".into()),
        retry: Some("same_request".into()),
        message: message.map(str::to_owned),
        outcome,
    }
}

fn pending() -> Pending {
    Pending {
        join_id: "019a8f3e7c2b7d4e9a1f2b3c4d5e6f72".into(),
        profile_id: "1a2b3c4d5e6f".into(),
        profile_name: "Team".into(),
        number: "042137".into(),
        exchange: "019a8f3e7c2b7d4e9a1f2b3c4d5e6f90".into(),
        expires_at: "2026-11-17T12:05:00Z".into(),
    }
}

fn ended(stage: Result<Stage, SharedString>) -> (String, bool) {
    match stage {
        Ok(Stage::Ended { title, joined, .. }) => (title.to_string(), joined),
        _ => panic!("not an ending"),
    }
}

#[test]
fn a_number_is_confirmed_first_then_waits_for_the_owner() {
    assert!(matches!(
        after(event(Some(Outcome::ConfirmNumber(pending())), None), "Team", false),
        Ok(Stage::Confirm(p)) if p.number == "042137"
    ));
    assert!(matches!(
        after(
            event(Some(Outcome::AwaitApproval(pending())), None),
            "Team",
            false
        ),
        Ok(Stage::Waiting(_))
    ));
}

#[test]
fn every_ending_says_how_the_join_ended() {
    let cases = [
        (Outcome::Joined { served: true }, "Joined", true),
        (Outcome::Denied, "Not approved", false),
        (Outcome::Expired, "The request lapsed", false),
        (Outcome::Cancelled, "Join cancelled", false),
        (Outcome::ProRequired, "Needs Pro", false),
        (
            Outcome::Failed {
                reason: "home_unreachable".into(),
            },
            "Couldn't join",
            false,
        ),
    ];
    for (outcome, title, joined) in cases {
        assert_eq!(
            ended(after(event(Some(outcome), None), "Team", false)),
            (title.into(), joined)
        );
    }
}

#[test]
fn any_other_result_keeps_the_stage_and_says_what_setup_said() {
    assert_eq!(
        after(
            event(Some(Outcome::Other), Some("the service is starting")),
            "Team",
            false
        )
        .err(),
        Some("the service is starting".into())
    );
}

#[test]
fn a_result_that_rules_out_a_retry_ends_the_join_but_a_cancellation_keeps_asking() {
    let mut final_result = event(Some(Outcome::Other), Some("only the operator can do this"));
    final_result.retry = Some("none".into());
    assert_eq!(
        ended(after(final_result.clone(), "Team", false)),
        ("Couldn't join".into(), false)
    );
    assert!(after(final_result, "Team", true).is_err());
}

#[test]
fn joined_without_serving_here_does_not_promise_agents_here() {
    let Ok(Stage::Ended { note, .. }) = after(
        event(Some(Outcome::Joined { served: false }), None),
        "Team",
        false,
    ) else {
        panic!("not an ending");
    };
    assert!(!note.contains("agents"));
}

#[test]
fn a_result_that_says_nothing_yet_keeps_the_join_going() {
    for (status, code, retry) in [
        ("failed", "service_unavailable", "same_request"),
        ("action_required", "outcome_unknown", "same_request"),
        ("unheard_of", "something_new", "none"),
        ("failed", "something_new", "later"),
    ] {
        let mut result = event(Some(Outcome::Other), Some("not yet"));
        result.status = status.into();
        result.code = Some(code.into());
        result.retry = Some(retry.into());
        assert!(
            after(result, "Team", false).is_err(),
            "{status} {code} {retry}"
        );
    }
}
