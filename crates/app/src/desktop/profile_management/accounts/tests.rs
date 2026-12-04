use super::*;
use crate::desktop::profile_management::setup::tests::{served_identity, served_socket};
use serde_json::json;

const SHARED: &str = "Antigravity CLI keeps its login in the machine user's home, so every profile on this machine shares it";

fn stored_as(storage: Storage, message: Option<&str>) -> (String, Option<String>) {
    stored(Ok(Stored {
        storage,
        message: message.map(str::to_owned),
    }))
}

#[test]
fn a_stored_login_reads_as_the_service_says_it() {
    let present = stored_as(Storage::Present, None);
    let missing = stored_as(Storage::Missing, None);
    let unavailable = stored_as(Storage::Unavailable, None);
    assert!(!present.0.is_empty() && present.1.is_none());
    assert!(!missing.0.is_empty() && missing.1.is_none());
    assert!(!unavailable.0.is_empty() && unavailable.1.is_none());
    assert_ne!(present.0, missing.0);
    assert_ne!(present.0, unavailable.0);
    assert_ne!(missing.0, unavailable.0);
    // An unavailable read with a service message uses it as the row text;
    // present/missing keep their label and pass the note beside it.
    assert_eq!(
        stored_as(Storage::Unavailable, Some(SHARED)),
        (SHARED.into(), None)
    );
    assert_eq!(
        stored_as(Storage::Present, Some(SHARED)),
        (present.0.clone(), Some(SHARED.into()))
    );
    assert_eq!(
        stored_as(Storage::Missing, Some(SHARED)),
        (missing.0.clone(), Some(SHARED.into()))
    );
    // A read that failed says why in the row.
    let refusal = "codex is not installed on this machine";
    assert_eq!(
        stored(Err(Failure::Refused(503, refusal.into()))),
        (refusal.into(), None)
    );
    let err = stored(Err(Error::Unavailable.into()));
    assert!(!err.0.is_empty() && err.1.is_none());
}

#[test]
fn a_check_says_its_result_and_when_in_local_time() {
    let at = "2026-11-17T09:00:00Z";
    let local = chrono::DateTime::parse_from_rfc3339(at)
        .unwrap()
        .with_timezone(&chrono::Local)
        .format("%H:%M:%S")
        .to_string();
    let check = |answer, message: Option<&str>, at: &str| {
        checked(Ok(Checked {
            answer,
            message: message.map(str::to_owned),
            checked_at: at.into(),
        }))
    };
    let signed_in = check(Answer::SignedIn, None, at);
    let signed_out = check(Answer::SignedOut, None, at);
    let unknown = check(Answer::Unknown, None, at);
    for text in [&signed_in, &signed_out, &unknown] {
        assert!(text.contains(&local), "{text}");
    }
    assert_ne!(signed_in, signed_out);
    assert_ne!(signed_in, unknown);
    assert_ne!(signed_out, unknown);
    let late = "Claude Code did not answer within 30 seconds";
    let with_message = check(Answer::Unknown, Some(late), at);
    assert!(with_message.contains(&local) && with_message.contains(late));
    // The service may write fractions of a second.
    assert_eq!(
        check(Answer::SignedIn, None, "2026-11-17T09:00:00.25Z"),
        signed_in
    );
    // A time that isn't RFC 3339 falls back to an unreadable error.
    let bad_time = check(Answer::SignedIn, None, "17 Nov 2026 09:00");
    assert!(!bad_time.is_empty() && !bad_time.contains(&local));
    assert_eq!(checked(Err(Failure::Running)), failed(Failure::Running));
}

#[test]
fn a_failure_shows_the_services_words_or_a_sentence_of_ours() {
    for (status, message) in [
        (503, "codex is not installed on this machine"),
        (422, "Antigravity CLI has no status command to ask"),
    ] {
        assert_eq!(failed(Failure::Refused(status, message.into())), message);
    }
    assert!(failed(Error::Refused(403).into()).contains("403"));
    let running = failed(Failure::Running);
    let unavailable = failed(Error::Unavailable.into());
    let invalid = failed(Error::Invalid.into());
    for text in [&running, &unavailable, &invalid] {
        assert!(!text.is_empty());
    }
    assert_ne!(running, unavailable);
    assert_ne!(unavailable, invalid);
    for changed in [
        Error::BindingRequired,
        Error::BindingMismatch,
        Error::Unsupported,
    ] {
        assert_eq!(failed(changed.into()), CHANGED);
    }
}

#[test]
fn sign_in_opens_the_session_the_service_started_and_a_refusal_stays_in_the_row() {
    let started = |created| {
        json!({
            "schema_version": 1, "profile_id": "0a1b2c3d4e5f",
            "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
            "runtime": "codex", "session": "sign-in-codex", "created": created
        })
    };
    let unstarted = "The terminal session could not be started.";
    let (_directory, profile, server) = served_socket(vec![
        (200, served_identity()),
        (200, started(true)),
        (200, started(false)),
        (
            503,
            json!({"detail": {"code": "shell_unavailable", "message": unstarted}}),
        ),
    ]);
    let connection = profile.connect().unwrap();
    // Started now or already running, the pane shows the service's session.
    for _ in 0..2 {
        let Ok(Open::Shell {
            profile_id,
            session,
        }) = opened(&connection, "codex")
        else {
            panic!("the service's session opens");
        };
        assert_eq!(
            (profile_id.as_str(), session.as_str()),
            ("0a1b2c3d4e5f", "sign-in-codex")
        );
    }
    assert!(matches!(opened(&connection, "codex"), Err(why) if why == unstarted));
    let requests = server.join().unwrap();
    assert!(
        requests[1..]
            .iter()
            .all(|request| request.starts_with("post /api/profile/accounts/sign-in ")),
        "{requests:?}"
    );
}

#[test]
fn a_sign_in_that_ends_while_the_section_opens_is_read_again_once_it_has() {
    let owed = |rows: &[usize]| {
        let mut owed = Owed::default();
        for &index in rows {
            owed.owe(index);
        }
        owed
    };
    // Nothing closed meanwhile: the first answers stand.
    assert!(owed(&[]).rows(true).is_empty());
    // Each closed pane's row is read again after the first answers, once.
    assert_eq!(owed(&[1]).rows(true), [1]);
    assert_eq!(owed(&[2, 0, 2]).rows(true), [0, 2]);
    // An opening that failed has no connection to read them on.
    assert!(owed(&[0, 1]).rows(false).is_empty());
}

#[test]
fn only_the_latest_read_of_a_stored_login_is_shown() {
    let said = |said: &str| (said.to_owned(), None);
    let mut row = Row::default();
    let first = row.start_read();
    let second = row.start_read();
    assert_eq!(row.stored, None, "the row says it is reading");
    // The later read answers first; the earlier one, arriving after, is old.
    row.finish_read(second, said("Signed in (login stored)"));
    row.finish_read(first, said("Not signed in"));
    assert_eq!(row.stored, Some(said("Signed in (login stored)")));
    // A read that is the latest when it answers is shown.
    let third = row.start_read();
    row.finish_read(third, said("Not signed in"));
    assert_eq!(row.stored, Some(said("Not signed in")));
}
