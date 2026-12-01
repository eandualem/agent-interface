use super::*;
use crate::profiles::secrets::tests::served;
use serde_json::{Value as Json, json};

/// The service's own fixtures, copied byte for byte.
fn fixture(name: &str) -> Json {
    serde_json::from_str(match name {
        "presence" => include_str!("fixtures/presence.json"),
        "presence-set" => include_str!("fixtures/presence-set.json"),
        _ => include_str!("fixtures/presence-never-set.json"),
    })
    .unwrap()
}

#[test]
fn presence_reads_the_chosen_state_and_a_never_chosen_one() {
    let (connection, server) = served(vec![
        (200, fixture("presence")),
        (200, fixture("presence-never-set")),
    ]);
    assert_eq!(
        connection.presence(),
        Ok(Some(Presence {
            state: PresenceState::Dnd,
            set_at: Some("2026-11-28T22:15:00Z".into()),
        }))
    );
    assert_eq!(
        connection.presence(),
        Ok(Some(Presence {
            state: PresenceState::Active,
            set_at: None,
        }))
    );
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("GET /api/presence HTTP/1.1\r\n"));
}

#[test]
fn a_service_without_presence_has_none_and_an_unknown_state_is_invalid() {
    let (connection, server) = served(vec![
        (404, json!({"detail": {"code": "not_found"}})),
        (200, json!({"state": "away", "set_at": null})),
    ]);
    assert_eq!(connection.presence(), Ok(None));
    assert_eq!(connection.presence(), Err(Error::Invalid));
    server.join().unwrap();
}

#[test]
fn choosing_puts_the_state_and_reads_the_answer() {
    let answer = json!({"state": "reachable", "set_at": "2026-12-01T12:00:00Z"});
    let refusal =
        json!({"detail": {"code": "owner_only", "message": "Only the owner sets presence."}});
    let (connection, server) = served(vec![(200, answer), (403, refusal)]);
    assert_eq!(
        connection.set_presence(PresenceState::Reachable),
        Ok(Presence {
            state: PresenceState::Reachable,
            set_at: Some("2026-12-01T12:00:00Z".into()),
        })
    );
    assert_eq!(
        connection.set_presence(PresenceState::Active),
        Err(AddError::Refused("Only the owner sets presence.".into()))
    );
    let requests = server.join().unwrap();
    let (head, body) = requests[1].split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("PUT /api/presence HTTP/1.1\r\n"));
    assert_eq!(
        serde_json::from_str::<Json>(body).unwrap(),
        fixture("presence-set")
    );
}
