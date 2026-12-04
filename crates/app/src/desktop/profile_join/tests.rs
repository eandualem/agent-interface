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
    let cases: &[(Outcome, bool, &str, &[&str])] = &[
        (
            Outcome::Joined { served: true },
            true,
            "joined",
            &["team", "agents"],
        ),
        (Outcome::Denied, false, "not approved", &["owner", "team"]),
        (Outcome::Expired, false, "lapsed", &["lapsed", "new"]),
        (Outcome::Cancelled, false, "cancelled", &["nothing changed"]),
        (
            Outcome::ProRequired {
                feature: "machines".into(),
            },
            false,
            "pro",
            &["pro", "machine"],
        ),
        (
            Outcome::Failed {
                reason: "home_unreachable".into(),
            },
            false,
            "couldn't join",
            &["team", "reached"],
        ),
    ];
    let mut titles = std::collections::BTreeSet::new();
    for (outcome, expected_joined, title_term, note_terms) in cases {
        let Ok(Stage::Ended {
            title,
            note,
            joined,
        }) = after(event(Some(outcome.clone()), None), "Team", false)
        else {
            panic!("not an ending");
        };
        assert_eq!(joined, *expected_joined);
        assert!(titles.insert(title.to_string()), "duplicate ending title");
        let title_lower = title.to_lowercase();
        assert!(
            title_lower.contains(title_term),
            "expected {title_term:?} in ending title {title:?}"
        );
        let note_lower = note.to_lowercase();
        for term in *note_terms {
            assert!(
                note_lower.contains(term),
                "expected {term:?} in ending note {note:?}"
            );
        }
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

/// This machine's service on a private socket that answers each request
/// with the next of `replies`, and the requests it got.
fn service(
    replies: Vec<String>,
) -> (
    tempfile::TempDir,
    Machine,
    std::thread::JoinHandle<Vec<String>>,
) {
    use std::{
        io::{Read, Write},
        os::unix::{fs::PermissionsExt, net::UnixListener},
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.path().join("service.sock");
    let listener = UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let served = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for reply in replies {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                if socket.read(&mut byte).unwrap() == 0 {
                    break;
                }
                request.push(byte[0]);
            }
            requests.push(String::from_utf8(request).unwrap());
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                        reply.len()
                    )
                    .as_bytes(),
                )
                .unwrap();
        }
        requests
    });
    let machine = Machine::at(dir_path(&path));
    (dir, machine, served)
}

fn dir_path(socket: &std::path::Path) -> &std::path::Path {
    socket.parent().unwrap()
}

/// Where the join stands on the service, as `step` with these values.
fn progress(step: &str, profile_id: &str, number: &str, exchange: &str) -> String {
    serde_json::json!({
        "join_id": "019a8f3e7c2b7d4e9a1f2b3c4d5e6f72", "profile_id": profile_id,
        "profile_name": "Team", "step": step, "number": number, "exchange": exchange,
        "expires_at": "2026-11-17T12:05:00Z", "message": null, "reason": null,
    })
    .to_string()
}

const EXCHANGE: &str = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f90";

#[test]
fn confirms_the_number_the_service_still_waits_for() {
    let (_dir, machine, served) = service(vec![
        progress("awaiting_confirmation", "1a2b3c4d5e6f", "042137", EXCHANGE),
        progress("waiting_for_approval", "1a2b3c4d5e6f", "042137", EXCHANGE),
    ]);
    assert_eq!(confirm(&machine, &pending(), &|| true), Ok(()));
    let requests = served.join().unwrap();
    assert!(requests[1].starts_with(&format!(
        "POST /api/machine/joins/019a8f3e7c2b7d4e9a1f2b3c4d5e6f72/confirm?exchange={EXCHANGE} "
    )));
}

#[test]
fn confirms_nothing_once_cancelled_or_for_another_number_exchange_profile_or_step() {
    let cases = [
        (
            progress("awaiting_confirmation", "1a2b3c4d5e6f", "042137", EXCHANGE),
            false,
        ),
        (
            progress("waiting_for_approval", "1a2b3c4d5e6f", "042137", EXCHANGE),
            true,
        ),
        (
            progress("awaiting_confirmation", "0a0b0c0d0e0f", "042137", EXCHANGE),
            true,
        ),
        (
            progress("awaiting_confirmation", "1a2b3c4d5e6f", "999999", EXCHANGE),
            true,
        ),
        (
            progress(
                "awaiting_confirmation",
                "1a2b3c4d5e6f",
                "042137",
                "019a8f3e7c2b7d4e9a1f2b3c4d5e6f91",
            ),
            true,
        ),
    ];
    for (reply, confirmable) in cases {
        let (_dir, machine, served) = service(vec![reply]);
        assert_eq!(
            confirm(&machine, &pending(), &|| confirmable),
            Err(joining::Error::NotAwaitingConfirmation)
        );
        // Only the read was sent.
        assert_eq!(served.join().unwrap().len(), 1);
    }
}

#[test]
fn pro_for_a_second_profile_says_this_machine_needs_it() {
    let stage = after(
        event(
            Some(Outcome::ProRequired {
                feature: "second_profile".into(),
            }),
            None,
        ),
        "Team",
        false,
    );
    assert!(
        matches!(stage, Ok(Stage::Ended { note, .. }) if note.contains("serves a profile already"))
    );
}

#[test]
fn a_code_is_entered_only_before_a_join_starts() {
    assert!(code_allowed(&Stage::Looking));
    assert!(code_allowed(&Stage::Found(Vec::new())));
    assert!(code_allowed(&Stage::LookFailed("no".into())));
    assert!(!code_allowed(&Stage::Joining {
        name: "Team".into()
    }));
}

#[test]
fn a_used_or_lapsed_code_says_to_get_a_new_one() {
    for reason in ["code_used", "code_expired"] {
        let stage = after(
            event(
                Some(Outcome::Failed {
                    reason: reason.into(),
                }),
                None,
            ),
            "the profile",
            false,
        );
        assert!(
            matches!(&stage, Ok(Stage::Ended { note, .. }) if note.contains("Get a new one")),
            "{reason}"
        );
    }
    assert!(!code_allowed(&Stage::Ended {
        title: "Joined".into(),
        note: "".into(),
        joined: true
    }));
}
