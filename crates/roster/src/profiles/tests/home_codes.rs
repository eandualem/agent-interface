//! What each write makes of a home that is moving or has moved: Core took
//! nothing, and the person is told so.
use super::*;
use crate::{
    conversations::{self, Outcome as Sent, Upload},
    feedback,
    library_snapshots::{self as library, SaveError},
    lifecycle::{ActionOutcome, Outcome as Start},
    profiles::{access, commands, files::Bytes, machines::ActionError, reviews::StopFailure},
    transport::tests::served_connection,
};

const ID: &str = "019a7e2600007a008000000000000001";
const MACHINE: &str = "1b2c3d4e5f6a7b8c9d0e1f2a8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a";

/// Each code as Core sends it, and what a connection makes of it.
fn codes() -> [(u16, &'static str, Error); 3] {
    [
        (
            503,
            include_str!("../home_move/fixtures/error-home-moving.json"),
            Error::HomeMoving { retry_after: 30 },
        ),
        (
            503,
            include_str!("../home_move/fixtures/error-home-moving-pause.json"),
            Error::HomeMoving { retry_after: 10 },
        ),
        (
            409,
            include_str!("../home_move/fixtures/error-home-moved.json"),
            Error::HomeMoved,
        ),
    ]
}

/// What `write` says when Core refuses it with each code, which it must send once.
fn refused(name: &str, write: impl Fn(&Connection) -> Option<String>) {
    for (status, body, error) in codes() {
        let (_dir, connection, listener) = served_connection();
        let server = serve(
            listener,
            vec![(status, serde_json::from_str(body).unwrap())],
        );
        assert_eq!(
            write(&connection).as_deref(),
            error.home_refusal(),
            "{name}: {error:?}"
        );
        assert_eq!(server.join().unwrap().len(), 1, "{name}");
    }
}

#[test]
fn any_route_can_say_that_the_home_moves() {
    for (status, body, error) in codes() {
        assert_eq!(binding_refusal_for(status, body.as_bytes()), Some(error));
        assert!(error.nothing_was_taken());
    }
    for (said, retry_after) in [(0, 1), (u64::MAX, 3_600)] {
        let body = json!({"detail": {"code": "home_moving", "retry_after": said}}).to_string();
        let moving = Some(Error::HomeMoving { retry_after });
        assert_eq!(binding_refusal_for(503, body.as_bytes()), moving);
    }
    // The same status with another code is what it was.
    let busy = br#"{"detail":{"code":"unavailable","message":"busy"}}"#;
    assert_eq!(binding_refusal_for(503, busy), None);
    assert!(!Error::Unavailable.nothing_was_taken());
    assert!(!Error::Refused(503).nothing_was_taken());
}

#[test]
fn a_chat_message_and_its_image_are_not_sent() {
    let client = |connection: &Connection| {
        let origin = connection.identity().clone();
        let kind = conversations::Kind::Document;
        conversations::Client::new(connection.clone(), &origin, kind, "doc-1".into()).unwrap()
    };
    let said = |sent: Sent| match sent {
        Sent::Refused { message, .. } => Some(message),
        _ => None,
    };
    refused("message", |connection| {
        said(client(connection).send(&conversations::Message {
            request_id: ID.into(),
            text: "Hello".into(),
            recipient: None,
            anchor: None,
            attachments: Vec::new(),
        }))
    });
    refused("redelivery", |connection| {
        said(client(connection).redeliver(1, ID, false))
    });
    refused("image", |connection| {
        match client(connection).upload("image/png", b"PNG".to_vec(), ID) {
            Upload::Refused(message) => Some(message),
            _ => None,
        }
    });
    refused("note", |connection| {
        match feedback::tell(connection, "worker", "Hello") {
            feedback::Outcome::Refused(message) => Some(message),
            _ => None,
        }
    });
    refused(
        "guarded note",
        |connection| match feedback::tell_registration(connection, "worker", ID, "Hello") {
            feedback::RegistrationTell::Refused(message) => Some(message),
            _ => None,
        },
    );
}

/// A sheet or a page of a chat that the person asks for says that it can't be
/// shown, not that something was not sent.
#[test]
fn what_the_person_asks_to_see_is_said_not_to_be_shown() {
    for (status, body, error) in codes() {
        let (_dir, connection, listener) = served_connection();
        let reply = (status, serde_json::from_str(body).unwrap());
        let server = serve(listener, vec![reply]);
        let sheets = crate::sheets::Client::bound(connection);
        let refused = sheets.list(None, None).unwrap_err();
        assert_eq!(Some(refused.message()), error.home_unread());
        server.join().unwrap();
        let page = conversations::Error::Connection(error);
        assert_eq!(Some(page.unread()), error.home_unread());
        assert_ne!(error.home_unread(), error.home_refusal());
    }
}

/// What the roster adds to the agents is left out when it fails, but a home that
/// is away says nothing of it: read as none, it would take the place of what was
/// read before.
#[test]
fn a_roster_whose_home_goes_away_while_it_is_read_is_not_read_in_part() {
    for refused in ["/api/swarms", "/api/status/services", "/api/presence"] {
        for (status, body, error) in codes() {
            let (_dir, connection, listener) = served_connection();
            let server = thread::spawn(move || {
                for _ in 0..4 {
                    let (mut stream, request) = next_request(&listener);
                    let (status, body) = match request.split(' ').nth(1).unwrap() {
                        path if path.starts_with(refused) => (status, body.to_owned()),
                        "/api/agents" => (200, json!({"items": []}).to_string()),
                        path if path.starts_with("/api/swarms") => {
                            (200, json!({"items": []}).to_string())
                        }
                        "/api/status/services" => (200, json!({"machines": []}).to_string()),
                        _ => (200, json!({"state": "dnd", "set_at": null}).to_string()),
                    };
                    write!(
                        stream,
                        "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                }
            });
            assert_eq!(connection.roster().err(), Some(error), "{refused}");
            server.join().unwrap();
        }
    }
}

#[test]
fn an_agent_is_not_started_stopped_or_restarted() {
    refused("start", |connection| {
        match connection.start_agent("worker", None, true, false) {
            Start::Refused(message) => Some(message),
            _ => None,
        }
    });
    let said = |outcome: ActionOutcome| match outcome {
        ActionOutcome::Refused(message) => Some(message),
        _ => None,
    };
    refused("stop", |connection| {
        said(connection.stop_agent("worker", None))
    });
    refused("restart", |connection| {
        said(connection.restart_agent("worker", None, true))
    });
}

#[test]
fn a_change_with_a_reason_of_its_own_is_refused_and_not_unknown() {
    let kept = |failure: access::Failure| match failure {
        access::Failure::Refused(refusal) => Some(refusal.message),
        _ => None,
    };
    refused("policy", |connection| {
        let kind = library::Kind::Policy;
        let policy = library::Artifact::from_catalog(connection.clone(), kind, "one".into());
        match policy.unwrap().save_policy("text", "4") {
            Err(SaveError::Refused(failure)) => kept(failure),
            _ => None,
        }
    });
    refused("access", |connection| {
        kept(
            connection
                .set_mode(&chosen("worker"), access::Mode::Sandboxed)
                .unwrap_err(),
        )
    });
    refused("review", |connection| match connection.stop_review(ID) {
        Err(StopFailure::Refused(message)) => Some(message),
        _ => None,
    });
    refused("command", |connection| match connection.deny_command(ID) {
        Err(commands::Failure::Refused(_, message)) => Some(message),
        _ => None,
    });
    refused("machine", |connection| {
        match connection.disconnect_machine(MACHINE, ID, ID) {
            Err(ActionError::Binding(error)) => error.home_refusal().map(Into::into),
            _ => None,
        }
    });
    refused("move", |connection| {
        match connection.start_home_move(MACHINE, ID, ID) {
            Err(ActionError::Binding(error)) => error.home_refusal().map(Into::into),
            _ => None,
        }
    });
}

/// As from a busy service, a dropped file goes once more to a home that moves.
#[test]
fn a_dropped_file_is_tried_again_only_while_the_home_moves() {
    for (status, body, error) in codes() {
        let (_dir, connection, listener) = served_connection();
        let server = serve(
            listener,
            vec![(status, serde_json::from_str(body).unwrap())],
        );
        let failed = connection
            .drop_file("worker", "a.txt", Bytes::new(), "text/plain", ID)
            .unwrap_err();
        assert_eq!(failed.again, error != Error::HomeMoved);
        assert_eq!(failed.reason, error.into());
        server.join().unwrap();
    }
}

#[test]
fn in_the_pause_a_profile_answers_for_its_move_alone() {
    let fixture = |text: &str| serde_json::from_str::<Value>(text).unwrap();
    let pause = include_str!("../home_move/fixtures/home-move-pause.json");
    let cancelled = include_str!("../home_move/fixtures/home-move-cancelled.json");
    let (status, moving, error) = codes()[1];
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, _) = profile_at(directory.path(), &socket);
    let server = serve(
        listener,
        vec![
            (status, fixture(moving)),
            (200, fixture(pause)),
            (200, fixture(cancelled)),
        ],
    );
    assert_eq!(profile.connect().err(), Some(error));
    let paused = profile.paused(error).expect("the move can be asked for");
    let Ok(home_move::HomeMoves::Latest(movement)) = paused.home_move() else {
        panic!("the pause answers how the move stands");
    };
    let ended = paused.cancel_home_move(&movement.move_id, ID).unwrap();
    assert!(!ended.under_way());

    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("get /api/profile/home/move "));
    let cancel = &requests[2];
    assert!(cancel.starts_with("post /api/profile/home/move/cancel "));
    assert!(cancel.contains(&format!("x-agent-interface-request-id: {ID}\r\n")));
    let body = cancel.split("\r\n\r\n").nth(1).unwrap();
    assert_eq!(fixture(body), json!({ "move_id": movement.move_id }));

    // Any other failure leaves nothing to ask without knowing who answers.
    for other in [Error::HomeMoved, Error::Unavailable, Error::BindingMismatch] {
        assert!(profile.paused(other).is_none(), "{other:?}");
    }
}
