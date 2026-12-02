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
        after(event(Some(Outcome::ConfirmNumber(pending())), None), "Team"),
        Ok(Stage::Confirm(p)) if p.number == "042137"
    ));
    assert!(matches!(
        after(event(Some(Outcome::AwaitApproval(pending())), None), "Team"),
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
            ended(after(event(Some(outcome), None), "Team")),
            (title.into(), joined)
        );
    }
}

#[test]
fn any_other_result_keeps_the_stage_and_says_what_setup_said() {
    assert_eq!(
        after(
            event(Some(Outcome::Other), Some("the service is starting")),
            "Team"
        )
        .err(),
        Some("the service is starting".into())
    );
}
