use serde_json::{Value as Json, json};

use super::*;
use crate::profiles::{
    machines::decode_machines_with_membership, secrets::tests::served, tests::swarm_access::connect,
};

const HOME: &str = "8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e1f2a";
const DESKTOP: &str = "1b2c3d4e5f6a7b8c9d0e1f2a8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a";
const MOVE_ID: &str = "019a7e1f4c207b118a203c40d5e6f703";
const CHECK_ID: &str = "019a7e1f4c207b118a203c40d5e6f702";
const REQUEST: &str = "019a7e2600007a008000000000000001";

macro_rules! fixture {
    ($name:literal) => {
        serde_json::from_str::<Json>(include_str!(concat!("fixtures/", $name, ".json"))).unwrap()
    };
}

/// The body of a request, and the request ID it went under.
fn sent(request: &str) -> (Json, Option<&str>) {
    let (head, body) = request.split_once("\r\n\r\n").unwrap();
    let id = head.lines().find_map(|line| {
        let (name, value) = line.split_once(": ")?;
        name.eq_ignore_ascii_case("x-agent-interface-request-id")
            .then_some(value)
    });
    (serde_json::from_str(body).unwrap(), id)
}

fn latest(moves: Result<HomeMoves, Error>) -> HomeMove {
    match moves {
        Ok(HomeMoves::Latest(movement)) => *movement,
        other => panic!("{other:?}"),
    }
}

/// The copies left on each machine of a list, as far as it says.
fn left(machines: &Json) -> Vec<Option<Vec<HomeCopy>>> {
    let listed = decode_machines_with_membership(machines.to_string().as_bytes()).unwrap();
    listed.into_iter().map(|entry| entry.home_copies).collect()
}

#[test]
fn a_home_without_moves_one_that_never_moved_and_a_failure_stay_apart() {
    let (connection, server) = served(vec![
        (
            404,
            json!({"detail": {"code": "not_found", "message": "the API has no such route"}}),
        ),
        (200, fixture!("home-move-none")),
        (404, json!({"detail": "Not Found"})),
        (
            503,
            json!({"detail": {"code": "home_unreachable", "message": "no answer"}}),
        ),
        (200, json!({})),
    ]);
    assert_eq!(connection.home_move(), Ok(HomeMoves::Unsupported));
    assert_eq!(connection.home_move(), Ok(HomeMoves::NoneYet));
    assert_eq!(connection.home_move(), Err(Error::Refused(404)));
    assert_eq!(connection.home_move(), Err(Error::Refused(503)));
    // A reply that leaves the move out does not say that there is none.
    assert_eq!(connection.home_move(), Err(Error::Invalid));
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("GET /api/profile/home/move HTTP/1.1\r\n"));
}

#[test]
fn a_move_reads_in_each_of_its_states_and_in_a_phase_not_known() {
    let mut later = fixture!("home-move");
    later["move"]["phase"] = json!("warming_up");
    let mut failed = fixture!("home-move-failed");
    failed["move"]["failure"]["code"] = json!("power_cut");
    // The phase says that it ended, whether or not Core knows when.
    let mut done = fixture!("home-move-done");
    done["move"]["ended_at"] = Json::Null;
    failed["move"]["ended_at"] = Json::Null;
    let (connection, _server) = served(vec![
        (200, fixture!("home-move")),
        (200, fixture!("home-move-pause")),
        (200, done),
        (200, failed),
        (200, later),
    ]);
    let copying = latest(connection.home_move());
    assert_eq!((copying.phase, copying.under_way()), (Phase::Copying, true));
    assert_eq!(
        (copying.bytes_done, copying.bytes_total),
        (1_280_000_000, None)
    );
    let pause = latest(connection.home_move());
    assert_eq!(pause.phase, Phase::CopyingRest);
    assert_eq!(pause.pause_ends_at.as_deref(), Some("2026-11-11T12:15:00Z"));
    assert!(!latest(connection.home_move()).under_way());
    let failed = latest(connection.home_move());
    assert!(!failed.under_way());
    let failure = failed.failure.unwrap();
    assert_eq!(failure.code, "power_cut");
    assert_eq!(
        failure.message,
        "The connection to desktop was lost during the pause."
    );
    let later = latest(connection.home_move());
    assert_eq!((later.phase, later.under_way()), (Phase::Moving, true));
}

#[test]
fn a_check_goes_by_what_blocks_and_leaves_out_what_it_could_not_estimate() {
    let mut unfamiliar = fixture!("home-check");
    unfamiliar["findings"][0] =
        json!({"code": "low_battery", "message": "Plug desktop in.", "blocking": true});
    let mut other = fixture!("home-check");
    other["to"]["id"] = json!(HOME);
    let (connection, server) = served(vec![
        (200, fixture!("home-check")),
        (200, fixture!("home-check-blocked")),
        (200, unfamiliar),
        (200, other),
    ]);
    let check = connection.check_home_move(DESKTOP).unwrap();
    assert!(!check.blocked());
    assert_eq!(check.check_id, CHECK_ID);
    assert_eq!(check.pause_seconds, Some(415));
    let blocked = connection.check_home_move(DESKTOP).unwrap();
    assert!(blocked.blocked());
    assert_eq!((blocked.to, blocked.ahead_bytes), (None, None));
    assert_eq!((blocked.pause_bytes, blocked.pause_seconds), (None, None));
    let unfamiliar = connection.check_home_move(DESKTOP).unwrap();
    assert!(unfamiliar.blocked());
    assert_eq!(unfamiliar.findings[0].message, "Plug desktop in.");
    // What was found of another machine is not what was asked.
    assert_eq!(
        connection.check_home_move(DESKTOP),
        Err(ActionError::Invalid)
    );
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("POST /api/profile/home/check HTTP/1.1\r\n"));
    assert_eq!(sent(&requests[1]), (fixture!("home-check-request"), None));
}

#[test]
fn secrets_that_stay_behind_do_not_block_and_their_path_is_in_no_diagnostic() {
    let mut check = fixture!("home-check");
    let message = "Secrets stay in /srv/example/secrets on laptop.";
    check["findings"] = json!([{"code": "secrets_remain", "message": message, "blocking": false}]);
    let (connection, _server) = served(vec![(200, check)]);
    let check = connection.check_home_move(DESKTOP).unwrap();
    assert!(!check.blocked());
    assert_eq!(check.findings[0].message, message);
    let diagnostic = format!("{check:?}");
    assert!(diagnostic.contains("secrets_remain"), "{diagnostic}");
    assert!(!diagnostic.contains("/srv"), "{diagnostic}");
}

#[test]
fn a_write_without_a_readable_reply_is_unknown_and_goes_again_as_it_was() {
    let mut elsewhere = fixture!("home-move");
    elsewhere["move"]["to"]["id"] = json!(HOME);
    let (connection, server) = served(vec![
        (202, json!("cut off")),
        (202, fixture!("home-move-none")),
        (202, elsewhere),
        (200, fixture!("home-move")),
        (409, json!("cut off")),
        (403, json!("cut off")),
        (
            504,
            json!({"detail": {"code": "outcome_unknown", "message": "no answer"}}),
        ),
        (202, fixture!("home-move")),
    ]);
    let start = || connection.start_home_move(DESKTOP, CHECK_ID, REQUEST);
    for _ in 0..7 {
        assert_eq!(start(), Err(ActionError::Unknown));
    }
    assert_eq!(start().unwrap().move_id, MOVE_ID);
    let requests = server.join().unwrap();
    // Each call went out once, all of them alike.
    assert_eq!(requests.len(), 9);
    for request in &requests[1..] {
        assert!(request.starts_with("POST /api/profile/home/move HTTP/1.1\r\n"));
        assert_eq!(
            sent(request),
            (fixture!("home-move-request"), Some(REQUEST))
        );
    }
    // Nobody answers any more.
    assert_eq!(start(), Err(ActionError::Unknown));
    // Without an ID to send again, nothing goes out.
    assert_eq!(
        connection.start_home_move(DESKTOP, CHECK_ID, "again"),
        Err(ActionError::Invalid)
    );
}

#[test]
fn cancel_and_delete_name_what_they_are_for_and_take_only_its_reply() {
    let listed = left(&fixture!("machines-home-copies")).remove(1).unwrap();
    let copy = listed[0].deletion(DESKTOP).unwrap();
    let mut other_copy = fixture!("home-copy-deleted");
    other_copy["kind"] = json!("set_aside");
    let (connection, server) = served(vec![
        (200, fixture!("home-move-cancelled")),
        (200, fixture!("home-move-cancelled")),
        (200, fixture!("home-copy-deleted")),
        (200, other_copy),
        (
            504,
            json!({"detail": {"code": "outcome_unknown", "message": "desktop didn't answer."}}),
        ),
        (409, fixture!("error-home-copy-offline")),
    ]);
    let cancelled = connection.cancel_home_move(MOVE_ID, REQUEST).unwrap();
    assert_eq!(cancelled.failure.unwrap().code, "cancelled");
    assert_eq!(
        connection.cancel_home_move(CHECK_ID, REQUEST),
        Err(ActionError::Unknown)
    );
    assert_eq!(connection.delete_home_copy(&copy, REQUEST), Ok(()));
    let unknown = |said: &str| Err(Undeleted::Unknown(said.into()));
    assert_eq!(connection.delete_home_copy(&copy, REQUEST), unknown(""));
    assert_eq!(
        connection.delete_home_copy(&copy, REQUEST),
        unknown("desktop didn't answer.")
    );
    let refused = connection.delete_home_copy(&copy, REQUEST);
    assert!(matches!(refused, Err(Undeleted::Refused(error))
        if error.home_move_conflict() == Some(Conflict::MachineOffline)));
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("POST /api/profile/home/move/cancel HTTP/1.1\r\n"));
    assert_eq!(
        sent(&requests[1]),
        (fixture!("home-move-cancel"), Some(REQUEST))
    );
    assert!(requests[3].starts_with("POST /api/profile/home/copies/delete HTTP/1.1\r\n"));
    assert_eq!(
        sent(&requests[3]),
        (fixture!("home-copy-delete"), Some(REQUEST))
    );
}

#[test]
fn a_refusal_is_told_by_its_reason_and_keeps_cores_sentence() {
    let mut unfamiliar = fixture!("error-home-move-active");
    unfamiliar["detail"]["reason"] = json!("on_battery");
    let refusals = [
        (
            fixture!("error-home-check-stale"),
            Some(Conflict::StaleCheck),
        ),
        (
            fixture!("error-home-check-changed"),
            Some(Conflict::CheckChanged),
        ),
        (
            fixture!("error-home-move-active"),
            Some(Conflict::MoveActive),
        ),
        (
            fixture!("error-home-move-not-last"),
            Some(Conflict::NotLastMove),
        ),
        (
            fixture!("error-home-move-too-late"),
            Some(Conflict::TooLate),
        ),
        (
            fixture!("error-home-copy-offline"),
            Some(Conflict::MachineOffline),
        ),
        (
            fixture!("error-home-copy-changed"),
            Some(Conflict::CopyChanged),
        ),
        (unfamiliar, None),
    ];
    let replies = refusals.iter().map(|(body, _)| (409, body.clone()));
    let (connection, _server) = served(replies.collect());
    for (body, conflict) in &refusals {
        let error = connection.cancel_home_move(MOVE_ID, REQUEST).unwrap_err();
        assert_eq!(error.home_move_conflict(), *conflict, "{body}");
        let ActionError::Refused {
            reason, message, ..
        } = error
        else {
            panic!("{body}");
        };
        assert_eq!(json!(reason), body["detail"]["reason"]);
        assert_eq!(json!(message), body["detail"]["message"]);
    }
}

#[test]
fn a_copy_not_known_is_shown_and_never_deleted_and_a_broken_one_is_left_out_alone() {
    let mut machines = fixture!("machines-home-copies");
    // The home was asked and has none.
    assert_eq!(left(&machines)[0], Some(Vec::new()));
    let copies = left(&machines).remove(1).unwrap();
    assert_eq!(copies.len(), 2);
    assert_eq!(copies[1].kind, CopyKind::SetAside);
    assert_eq!(copies[1].bytes, 5_680_000_000);

    let listed = &mut machines["machines"][1]["home_copies"];
    listed[0]["bytes"] = json!("much");
    listed[1]["kind"] = json!("snapshot");
    let copies = left(&machines).remove(1).unwrap();
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].kind, CopyKind::Other("snapshot".into()));
    assert_eq!(copies[0].deletion(DESKTOP), None);

    // No copy, and not told of any.
    machines["machines"][1]["home_copies"] = json!([]);
    assert_eq!(left(&machines)[1], Some(Vec::new()));
    machines["machines"][1]["home_copies"] = json!("none");
    assert_eq!(left(&machines)[1], None);
    let machine = machines["machines"][1].as_object_mut().unwrap();
    assert!(machine.remove("home_copies").is_some());
    assert_eq!(left(&machines), [Some(Vec::new()), None]);
}

#[test]
fn an_older_core_lists_no_moves_and_says_nothing_of_copies() {
    let (_dir, older, _server) = connect("terminal_registration_v1", Vec::new());
    assert!(!older.home_moves_listed());
    let (_dir, current, _server) = connect("home_moves_v1", Vec::new());
    assert!(current.home_moves_listed());
    let machines = include_str!("../machines/fixtures/machines.json");
    assert_eq!(left(&serde_json::from_str(machines).unwrap()), [None, None]);
}

#[test]
fn what_core_says_of_a_home_that_is_away_is_read_and_never_guessed() {
    let (connection, server) = served(vec![
        (503, fixture!("error-home-moving-pause")),
        (503, fixture!("error-home-moving")),
        (409, fixture!("error-home-moved")),
        // Back since: the refusal alone is what is left to say.
        (200, json!({})),
    ]);
    let moving = Error::HomeMoving { retry_after: 10 };
    let Some(HomeAway::Moving {
        message,
        movement: Some(movement),
    }) = connection.home_away(moving)
    else {
        panic!("the pause gives its move");
    };
    assert_eq!(
        message,
        "The profile is paused while its home moves to desktop."
    );
    assert_eq!(
        (movement.phase, movement.to.name.as_str()),
        (Phase::CopyingRest, "desktop")
    );
    assert_eq!(
        connection.home_away(moving),
        Some(HomeAway::Moving {
            message: "the profile's home is moving to another machine: try again in 30 s".into(),
            movement: None
        })
    );
    assert_eq!(
        connection.home_away(Error::HomeMoved),
        Some(HomeAway::Moved {
            home: Some("studio".into())
        })
    );
    assert_eq!(
        connection.home_away(moving),
        Some(HomeAway::Moving {
            message: String::new(),
            movement: None
        })
    );
    // Any other failure is no question of the home, and asks nothing.
    assert_eq!(connection.home_away(Error::Unavailable), None);
    // The first is the connection's own.
    assert_eq!(server.join().unwrap().len(), 1 + 4);
}
