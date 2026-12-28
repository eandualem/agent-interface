use std::{thread, time::Duration};

use agent_interface_test_support::unix_http;
use serde_json::{Value as Json, json};

use super::*;
use crate::{
    MachineState,
    profiles::{
        home_move::{Conflict, CopyKind},
        secrets::tests::served,
    },
};

const HOME_ID: &str = "8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e1f2a";
const MEMBER_ID: &str = "1b2c3d4e5f6a7b8c9d0e1f2a8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a";
const DEST_MEMBER_ID: &str = "2c3d4e5f6a7b8c9d0e1f2a8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a1b";
const PROFILE_ID: &str = "0a1b2c3d4e5f";
const GEN_1: &str = "019a7e1f4c207b118a203c40d5e6f701";
const GEN_2: &str = "019a7e1f4c207b118a203c40d5e6f702";
const GEN_3: &str = "019a7e1f4c207b118a203c40d5e6f703";
const GEN_4: &str = "019a7e1f4c207b118a203c40d5e6f704";
const OP_ACK: &str = "019a7e2500007a008000000000000001";
const OP_PENDING: &str = "019a7e2500007a008000000000000002";
const OP_PARTIAL: &str = "019a7e2500007a008000000000000003";
const CHECK_REQ_ID: &str = "019a7e2600007a008000000000000000";
const REPLACE_REQ_ID: &str = "019a7e2600007a008000000000000001";

fn parse_json(text: &str) -> Json {
    serde_json::from_str(text).unwrap()
}

/// Each request the test service received: its headers and its body.
type Requests = Vec<(String, Vec<u8>)>;

fn serve_service(
    replies: Vec<(u16, Json)>,
) -> (tempfile::TempDir, Machine, thread::JoinHandle<Requests>) {
    let dir = tempfile::tempdir().unwrap();
    let (_path, listener) = unix_http::bind_private(dir.path(), "service.sock").unwrap();
    let machine = Machine::at(dir.path());
    let server = thread::spawn(move || {
        let mut received = Vec::new();
        for (status, body) in replies {
            let mut stream =
                unix_http::accept(&listener, Duration::from_secs(5), "service request").unwrap();
            let headers = unix_http::read_headers(&mut stream).unwrap();
            let body_bytes =
                unix_http::read_body(&mut stream, &headers.to_ascii_lowercase(), 1024 * 1024)
                    .unwrap();
            received.push((headers, body_bytes));
            unix_http::write_response(&mut stream, status, &body.to_string()).unwrap();
        }
        received
    });
    (dir, machine, server)
}

#[test]
fn machines_with_membership_joins_generation_by_full_id_from_fixture() {
    let fixture = include_str!("fixtures/machines.json");
    let entries = decode_machines_with_membership(fixture.as_bytes()).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].machine.id, HOME_ID);
    assert_eq!(entries[0].machine.home, Some(true));
    assert_eq!(entries[0].machine.state, MachineState::Online);
    assert_eq!(entries[0].machine.version.as_deref(), Some("0.1.0"));
    assert_eq!(entries[0].membership_generation, None);

    assert_eq!(entries[1].machine.id, MEMBER_ID);
    assert_eq!(entries[1].machine.home, Some(false));
    assert_eq!(entries[1].machine.state, MachineState::Offline);
    assert_eq!(entries[1].membership_generation.as_deref(), Some(GEN_1));

    // Role gating for Replace: Home yes, connected member yes, disconnected
    // member no, missing home (unknown role) fails closed.
    assert!(can_replace_from(&entries[0].machine, false));
    assert!(can_replace_from(&entries[1].machine, true));
    assert!(!can_replace_from(&entries[1].machine, false));
    let mut unknown_role = entries[1].machine.clone();
    unknown_role.home = None;
    assert!(!can_replace_from(&unknown_role, true));
}

#[test]
fn disconnect_sends_generation_matches_reply_and_classifies_conflicts() {
    let expected_body = parse_json(include_str!("fixtures/machine-remove-request.json"));
    let (connection, server) = served(vec![
        (
            200,
            parse_json(include_str!("fixtures/machine-removed.json")),
        ),
        (
            409,
            parse_json(include_str!("fixtures/error-membership-changed.json")),
        ),
        (
            409,
            parse_json(include_str!("fixtures/error-wrong-role.json")),
        ),
        (
            409,
            json!({"detail": {"code": "request_conflict", "message": "request ID used for another request"}}),
        ),
        // Wrong generation in 2xx reply fails closed as Unknown.
        (
            200,
            json!({
                "id": MEMBER_ID,
                "name": "desktop",
                "membership_generation": GEN_2,
                "told": true,
                "trust_revoked": true,
                "grants_revoked": true,
                "remote_stop_confirmed": true,
                "workspaces": [],
                "launches_ended": 0
            }),
        ),
        (
            500,
            json!({"detail": {"code": "internal", "message": "boom"}}),
        ),
    ]);

    let removed = connection
        .disconnect_machine(MEMBER_ID, GEN_1, OP_ACK)
        .unwrap();
    assert_eq!(removed.id, MEMBER_ID);
    assert!(!removed.told);
    assert!(removed.trust_revoked && removed.grants_revoked);
    assert!(!removed.remote_stop_confirmed);
    assert_eq!(removed.launches_ended, 1);
    assert_eq!(removed.workspaces.len(), 1);
    assert_eq!(removed.workspaces[0].agents, vec!["builder", "reviewer"]);

    assert!(matches!(
        connection.disconnect_machine(MEMBER_ID, GEN_1, OP_ACK),
        Err(ActionError::MembershipChanged(_))
    ));
    assert!(matches!(
        connection.disconnect_machine(MEMBER_ID, GEN_1, OP_ACK),
        Err(ActionError::WrongRole(_))
    ));
    assert!(matches!(
        connection.disconnect_machine(MEMBER_ID, GEN_1, OP_ACK),
        Err(ActionError::RequestConflict(_))
    ));
    assert_eq!(
        connection.disconnect_machine(MEMBER_ID, GEN_1, OP_ACK),
        Err(ActionError::Unknown)
    );
    assert_eq!(
        connection.disconnect_machine(MEMBER_ID, GEN_1, OP_ACK),
        Err(ActionError::Unknown)
    );

    let requests = server.join().unwrap();
    // requests[0] is /api/profile (/health is excluded by secrets::tests::served).
    let first = &requests[1];
    assert!(first.starts_with(&format!(
        "POST /api/profile/machines/{MEMBER_ID}/remove HTTP/1.1\r\n"
    )));
    assert!(
        first
            .to_ascii_lowercase()
            .contains(&format!("x-agent-interface-request-id: {OP_ACK}"))
    );
    let sent_body: Json = serde_json::from_str(first.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(sent_body, expected_body);
}

#[test]
fn leave_preflight_execute_and_history_omit_profile_header_on_service_socket() {
    let expected_leave_body = parse_json(include_str!("fixtures/profile-leave-request.json"));
    let (_dir, machine, server) = serve_service(vec![
        (
            200,
            parse_json(include_str!("fixtures/profile-leave-preflight.json")),
        ),
        (
            200,
            parse_json(include_str!("fixtures/profile-leave-acknowledged.json")),
        ),
        (
            200,
            parse_json(include_str!("fixtures/profile-leave-pending.json")),
        ),
        (
            200,
            parse_json(include_str!("fixtures/profile-leave-partial-stop.json")),
        ),
        (
            200,
            parse_json(include_str!("fixtures/profile-leave-unknown.json")),
        ),
        (
            200,
            parse_json(include_str!("fixtures/machine-leaves.json")),
        ),
        (
            200,
            parse_json(include_str!("fixtures/profile-leave-unknown.json")),
        ),
        (
            404,
            json!({"detail": {"code": "not_found", "message": "not found"}}),
        ),
        (
            200,
            json!({
                "operation_id": OP_ACK,
                "profile_id": PROFILE_ID,
                "profile_name": "Work",
                "membership_generation": GEN_1,
                "state": "left_home_acknowledged"
            }),
        ),
    ]);

    let preflight = machine.leave_preflight(PROFILE_ID).unwrap();
    assert_eq!(preflight.agents, vec!["builder", "reviewer"]);
    assert!(preflight.home_reachable);
    assert_eq!(preflight.unsynced_count, 1);
    assert_eq!(preflight.membership_generation, GEN_1);

    let ack = machine
        .leave_profile(PROFILE_ID, GEN_1, None, OP_ACK)
        .unwrap();
    assert_eq!(ack.outcome, LeaveOutcome::LeftHomeAcknowledged);
    assert_eq!(ack.sync, LeaveSync::Synced);
    assert!(ack.remaining_agents.is_empty());

    let pending = machine
        .leave_profile("1b2c3d4e5f60", GEN_2, None, OP_PENDING)
        .unwrap();
    assert_eq!(pending.outcome, LeaveOutcome::LeftHomePending);
    assert_eq!(pending.sync, LeaveSync::Unavailable);

    let partial = machine
        .leave_profile("2c3d4e5f6071", GEN_3, None, OP_PARTIAL)
        .unwrap();
    assert_eq!(partial.outcome, LeaveOutcome::PartialStop);
    assert_eq!(partial.sync, LeaveSync::Pending);
    assert_eq!(partial.remaining_agents, vec!["builder"]);

    let unknown = machine
        .leave_profile("1b2c3d4e5f60", GEN_2, None, OP_PENDING)
        .unwrap();
    assert_eq!(unknown.outcome, LeaveOutcome::Unknown);
    assert_eq!(unknown.sync, LeaveSync::Unknown);

    let history = machine.leaves().unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].state, LeaveOutcome::LeftHomePending);
    assert_eq!(history[1].state, LeaveOutcome::LeftHomeAcknowledged);

    // Lookup by ID requires full LeaveResult (including sync); list shape fails closed, 404 -> NotKnown.
    let lookup = machine.leave_status(OP_PENDING).unwrap();
    assert_eq!(lookup, LeaveLookup::Found(unknown));
    assert_eq!(
        machine.leave_status(OP_PARTIAL).unwrap(),
        LeaveLookup::NotKnown
    );
    assert_eq!(
        machine.leave_status(OP_ACK),
        Err(ActionError::Invalid),
        "list-shaped leave entry without sync/remaining_agents must not decode as leave_status"
    );

    let requests = server.join().unwrap();
    for (headers, _) in &requests {
        assert!(
            !headers
                .to_ascii_lowercase()
                .contains("x-agent-interface-profile-id:"),
            "service.sock route must omit profile header: {headers}"
        );
    }
    assert!(
        requests[0]
            .0
            .starts_with(&format!("GET /api/profiles/{PROFILE_ID}/leave "))
    );
    assert!(
        requests[1]
            .0
            .starts_with(&format!("POST /api/profiles/{PROFILE_ID}/leave "))
    );
    assert!(
        requests[1]
            .0
            .to_ascii_lowercase()
            .contains(&format!("x-agent-interface-request-id: {OP_ACK}"))
    );
    let sent_body: Json = serde_json::from_slice(&requests[1].1).unwrap();
    assert_eq!(sent_body, expected_leave_body);
    assert!(requests[5].0.starts_with("GET /api/machine/leaves "));
    assert!(
        requests[6]
            .0
            .starts_with(&format!("GET /api/machine/leaves/{OP_PENDING} "))
    );
}

#[test]
fn offline_status_and_continue_enforce_gating_null_superseded_and_conflicts() {
    let expected_body = parse_json(include_str!("fixtures/profile-offline-request.json"));
    let (_dir, machine, server) = serve_service(vec![
        (
            200,
            parse_json(include_str!("fixtures/profile-offline-connected.json")),
        ),
        (
            200,
            parse_json(include_str!("fixtures/profile-offline-disconnected.json")),
        ),
        (
            200,
            parse_json(include_str!("fixtures/profile-offline-continuing.json")),
        ),
        (
            200,
            parse_json(include_str!("fixtures/profile-offline-mixed.json")),
        ),
        (
            409,
            parse_json(include_str!("fixtures/error-offline-not-allowed.json")),
        ),
    ]);

    let connected = machine.offline_status(PROFILE_ID).unwrap();
    assert_eq!(connected.state, OfflineState::Connected);
    assert!(!connected.can_continue_offline());
    assert_eq!(
        connected.reason_message.as_deref(),
        Some("This machine is connected to the profile's home.")
    );
    assert_eq!(connected.agents[0].superseded, Some(false));

    let disconnected = machine.offline_status(PROFILE_ID).unwrap();
    assert_eq!(disconnected.state, OfflineState::Disconnected);
    assert!(disconnected.can_continue_offline());
    assert_eq!(disconnected.agents[0].superseded, None);

    let continuing = machine.continue_offline(PROFILE_ID, GEN_1, OP_ACK).unwrap();
    assert_eq!(continuing.state, OfflineState::ContinuingOffline);
    assert!(!continuing.can_continue_offline());
    assert_eq!(continuing.agents[0].superseded, None);

    let mixed = machine.offline_status(PROFILE_ID).unwrap();
    assert_eq!(mixed.agents.len(), 2);
    assert_eq!(mixed.agents[1].superseded, Some(true));
    assert_eq!(
        mixed.agents[1].replacement_machine_name.as_deref(),
        Some("workstation")
    );
    assert_eq!(mixed.agents[1].kept_work.len(), 1);
    assert_eq!(
        mixed.agents[1].kept_work[0].path,
        "/home/user/workspaces/reviewer"
    );

    assert!(matches!(
        machine.continue_offline(PROFILE_ID, GEN_1, OP_PENDING),
        Err(ActionError::NotAllowed(_))
    ));

    let requests = server.join().unwrap();
    let sent_body: Json = serde_json::from_slice(&requests[2].1).unwrap();
    assert_eq!(sent_body, expected_body);
    for (headers, _) in &requests {
        assert!(
            !headers
                .to_ascii_lowercase()
                .contains("x-agent-interface-profile-id:")
        );
    }
}

#[test]
fn replace_check_execute_pins_dir_and_errors_match_fixtures() {
    let expected_check = parse_json(include_str!("fixtures/agent-replace-check-request.json"));
    let expected_home_exec = parse_json(include_str!(
        "fixtures/agent-replace-execute-home-dir-request.json"
    ));
    let expected_member_exec = parse_json(include_str!(
        "fixtures/agent-replace-execute-member-request.json"
    ));

    // Check reply where a second agent also has will_start=true must fail closed.
    let mut bad_will_start = parse_json(include_str!("fixtures/agent-replace-checked.json"));
    bad_will_start["affected_agents"][1]["will_start"] = json!(true);

    // Execute reply with status != "completed", mismatched affected_revision,
    // or extra will_start must fail closed as Unknown.
    let mut bad_status = parse_json(include_str!("fixtures/agent-replace-completed.json"));
    bad_status["status"] = json!("in_progress");
    let mut bad_exec_rev = parse_json(include_str!("fixtures/agent-replace-completed.json"));
    bad_exec_rev["affected_revision"] = json!("other-revision");
    let mut bad_exec_start = parse_json(include_str!("fixtures/agent-replace-completed.json"));
    bad_exec_start["affected_agents"][1]["will_start"] = json!(true);

    let (connection, server) = served(vec![
        (
            200,
            parse_json(include_str!("fixtures/agent-replace-checked.json")),
        ),
        (
            200,
            parse_json(include_str!("fixtures/agent-replace-completed.json")),
        ),
        (
            200,
            parse_json(include_str!(
                "fixtures/agent-replace-completed-start-unconfirmed.json"
            )),
        ),
        (
            409,
            parse_json(include_str!(
                "fixtures/error-replace-affected-agents-changed.json"
            )),
        ),
        (
            409,
            parse_json(include_str!("fixtures/error-replace-overlap-required.json")),
        ),
        (
            409,
            parse_json(include_str!(
                "fixtures/error-replace-destination-dir-required.json"
            )),
        ),
        (
            503,
            parse_json(include_str!("fixtures/error-replace-home-unreachable.json")),
        ),
        (
            504,
            parse_json(include_str!("fixtures/error-replace-outcome-unknown.json")),
        ),
        (200, bad_will_start),
        (200, bad_status),
        (200, bad_exec_rev),
        (200, bad_exec_start),
        // Non-503 home_unreachable is NOT proven undelivered (500 -> Unknown).
        (
            500,
            parse_json(include_str!("fixtures/error-replace-home-unreachable.json")),
        ),
        // 409 without detail.code == "conflict" does not match reason branches.
        (
            409,
            json!({"detail": {"code": "other", "reason": "affected_agents_changed", "message": "other"}}),
        ),
    ]);

    let check_req = ReplaceCheckRequest::new(HOME_ID.to_owned(), None);
    assert_eq!(serde_json::to_value(&check_req).unwrap(), expected_check);

    let checked = connection
        .replace_check("builder", &check_req, CHECK_REQ_ID)
        .unwrap();
    assert_eq!(checked.id, None);
    assert_eq!(checked.affected_agents.len(), 2);
    assert!(checked.affected_agents[0].will_start);
    assert!(!checked.affected_agents[1].will_start);
    assert!(checked.requires_overlap_acknowledgement());
    assert_eq!(checked.destination_membership_generation, None);

    // Home execute ALWAYS sends checked to.dir AND explicit null generation.
    let home_exec = checked.execute_request(true);
    assert_eq!(
        serde_json::to_value(&home_exec).unwrap(),
        expected_home_exec
    );

    // Member execute sends member's generation and checked dir.
    let mut member_checked = checked.clone();
    member_checked.to.machine_id = DEST_MEMBER_ID.to_owned();
    member_checked.to.dir = "/home/user/workspaces/app".to_owned();
    member_checked.destination_membership_generation = Some(GEN_4.to_owned());
    let member_exec = member_checked.execute_request(true);
    assert_eq!(
        serde_json::to_value(&member_exec).unwrap(),
        expected_member_exec
    );

    let completed = connection
        .replace_execute("builder", &home_exec, REPLACE_REQ_ID)
        .unwrap();
    assert_eq!(completed.id.as_deref(), Some(REPLACE_REQ_ID));
    assert_eq!(completed.status, "completed");
    assert!(completed.started);
    assert_eq!(completed.start_error, None);

    let unconfirmed = connection
        .replace_execute("builder", &home_exec, REPLACE_REQ_ID)
        .unwrap();
    assert_eq!(unconfirmed.id.as_deref(), Some(REPLACE_REQ_ID));
    assert_eq!(unconfirmed.status, "completed");
    assert!(!unconfirmed.started);
    assert_eq!(
        unconfirmed.start_error.as_deref(),
        Some(
            "The workspace moved, but Core could not confirm whether builder started on laptop. Check its status on laptop before starting it again."
        )
    );

    assert!(matches!(
        connection.replace_execute("builder", &home_exec, REPLACE_REQ_ID),
        Err(ActionError::AffectedAgentsChanged(_))
    ));
    assert!(matches!(
        connection.replace_execute("builder", &home_exec, REPLACE_REQ_ID),
        Err(ActionError::OverlapAcknowledgementRequired(_))
    ));
    assert!(matches!(
        connection.replace_check("builder", &check_req, CHECK_REQ_ID),
        Err(ActionError::DestinationDirRequired(_))
    ));
    assert!(matches!(
        connection.replace_execute("builder", &home_exec, REPLACE_REQ_ID),
        Err(ActionError::HomeUnreachable(_))
    ));
    assert_eq!(
        connection.replace_execute("builder", &home_exec, REPLACE_REQ_ID),
        Err(ActionError::Unknown)
    );
    assert_eq!(
        connection.replace_check("builder", &check_req, CHECK_REQ_ID),
        Err(ActionError::Invalid)
    );
    assert_eq!(
        connection.replace_execute("builder", &home_exec, REPLACE_REQ_ID),
        Err(ActionError::Unknown)
    );
    assert_eq!(
        connection.replace_execute("builder", &home_exec, REPLACE_REQ_ID),
        Err(ActionError::Unknown)
    );
    assert_eq!(
        connection.replace_execute("builder", &home_exec, REPLACE_REQ_ID),
        Err(ActionError::Unknown)
    );
    assert_eq!(
        connection.replace_execute("builder", &home_exec, REPLACE_REQ_ID),
        Err(ActionError::Unknown),
        "non-503 home_unreachable must be Unknown, not HomeUnreachable"
    );
    assert!(matches!(
        connection.replace_execute("builder", &home_exec, REPLACE_REQ_ID),
        Err(ActionError::Refused { status: 409, .. })
    ));

    let requests = server.join().unwrap();
    // requests[0] is /api/profile; requests[1] is check; requests[2] is execute.
    assert!(requests[1].starts_with("POST /api/agents/builder/replace HTTP/1.1\r\n"));
    assert!(
        requests[1]
            .to_ascii_lowercase()
            .contains(&format!("x-agent-interface-profile-id: {PROFILE_ID}"))
    );
    assert!(
        requests[1]
            .to_ascii_lowercase()
            .contains(&format!("x-agent-interface-request-id: {CHECK_REQ_ID}"))
    );
    assert!(
        requests[2]
            .to_ascii_lowercase()
            .contains(&format!("x-agent-interface-request-id: {REPLACE_REQ_ID}"))
    );
    assert_ne!(CHECK_REQ_ID, REPLACE_REQ_ID);
}

#[test]
fn profile_upgrade_plan_matches_by_full_id_and_fails_closed_on_bad_state() {
    let fixture = include_str!("fixtures/profile-upgrade.json");
    let plan = ProfileUpgradePlan::decode(fixture.as_bytes()).unwrap();
    assert_eq!(plan.machines.len(), 3);

    let laptop = plan.for_machine(HOME_ID).unwrap();
    let laptop_state = laptop.state.as_ref().unwrap();
    assert_eq!(laptop_state.phase, UpgradePhase::Holding);
    assert!(laptop_state.phase.is_in_progress());
    assert!(!laptop_state.phase.is_final());
    assert_eq!(laptop.version.as_deref(), Some("0.1.0"));

    let desktop = plan.for_machine(MEMBER_ID).unwrap();
    let desktop_state = desktop.state.as_ref().unwrap();
    assert_eq!(desktop_state.phase, UpgradePhase::Failed);
    assert!(desktop_state.phase.is_final());
    assert!(desktop_state.reason.as_deref().is_some());
    assert!(desktop_state.ended_at.as_deref().is_some());

    let studio = plan.for_machine(DEST_MEMBER_ID).unwrap();
    assert!(studio.state.is_none());
    assert!(studio.version.is_none());

    // Profile upgrade GET over profile socket.
    let (connection, server) = served(vec![(
        200,
        parse_json(include_str!("fixtures/profile-upgrade.json")),
    )]);
    let fetched = connection.profile_upgrade().unwrap();
    assert_eq!(fetched, plan);
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("GET /api/profile/upgrade HTTP/1.1\r\n"));

    // Malformed state must fail decode, never masquerade as null ("no upgrade").
    let bad_state = json!({
        "machines": [{
            "machine": HOME_ID,
            "name": "laptop",
            "state": {"phase": "holding"},
            "version": "0.1.0",
            "target": "aarch64-apple-darwin"
        }]
    });
    assert_eq!(
        ProfileUpgradePlan::decode(&serde_json::to_vec(&bad_state).unwrap()),
        Err(Error::Invalid)
    );
}

#[test]
fn strict_decoders_fail_closed_on_missing_security_fields() {
    // Omitted nullable keys (id, destination_membership_generation, upgrade state)
    // must fail decode rather than silently reading as null.
    let mut omitted_id = parse_json(include_str!("fixtures/agent-replace-checked.json"));
    omitted_id.as_object_mut().unwrap().remove("id");
    assert!(serde_json::from_value::<ReplaceReply>(omitted_id).is_err());

    let mut omitted_gen = parse_json(include_str!("fixtures/agent-replace-checked.json"));
    omitted_gen
        .as_object_mut()
        .unwrap()
        .remove("destination_membership_generation");
    assert!(serde_json::from_value::<ReplaceReply>(omitted_gen).is_err());

    let omitted_state = json!({
        "machines": [{
            "machine": HOME_ID,
            "name": "laptop",
            "version": "0.1.0",
            "target": "aarch64-apple-darwin"
        }]
    });
    assert_eq!(
        ProfileUpgradePlan::decode(&serde_json::to_vec(&omitted_state).unwrap()),
        Err(Error::Invalid)
    );

    // Missing possible_overlap or memory on Replace fails closed.
    let mut bad_replace = parse_json(include_str!("fixtures/agent-replace-checked.json"));
    bad_replace
        .as_object_mut()
        .unwrap()
        .remove("possible_overlap");
    assert!(serde_json::from_value::<ReplaceReply>(bad_replace).is_err());

    let mut null_overlap = parse_json(include_str!("fixtures/agent-replace-checked.json"));
    null_overlap["possible_overlap"] = Json::Null;
    assert!(serde_json::from_value::<ReplaceReply>(null_overlap).is_err());

    // Missing unsynced_count or agents on LeavePreflight fails closed.
    let mut bad_preflight = parse_json(include_str!("fixtures/profile-leave-preflight.json"));
    bad_preflight
        .as_object_mut()
        .unwrap()
        .remove("unsynced_count");
    assert!(serde_json::from_value::<LeavePreflight>(bad_preflight).is_err());

    // Null registration_id decodes as None cleanly.
    let mut null_reg = parse_json(include_str!("fixtures/profile-offline-disconnected.json"));
    null_reg["agents"][0]["registration_id"] = Json::Null;
    let decoded_null_reg: OfflineStatus = serde_json::from_value(null_reg).unwrap();
    assert_eq!(decoded_null_reg.agents[0].registration_id, None);

    // Mistyped superseded on OfflineAgent fails closed instead of reading as None.
    let mut bad_offline = parse_json(include_str!("fixtures/profile-offline-connected.json"));
    bad_offline["agents"][0]["superseded"] = json!("no");
    assert!(serde_json::from_value::<OfflineStatus>(bad_offline).is_err());

    // Missing remote_stop_confirmed on MachineRemoved fails closed.
    let mut bad_removed = parse_json(include_str!("fixtures/machine-removed.json"));
    bad_removed
        .as_object_mut()
        .unwrap()
        .remove("remote_stop_confirmed");
    assert!(serde_json::from_value::<MachineRemoved>(bad_removed).is_err());
}

#[test]
fn leaving_names_the_copy_that_goes_with_it_and_refuses_one_it_cannot_read() {
    let question = parse_json(include_str!(
        "fixtures/profile-leave-preflight-set-aside.json"
    ));
    let mut newer = question.clone();
    newer["set_aside"]["kind"] = json!("snapshot");
    let mut unread = question.clone();
    unread["set_aside"]["bytes"] = json!("much");
    let changed = parse_json(include_str!(
        "../home_move/fixtures/error-home-copy-changed.json"
    ));
    let (_dir, machine, server) = serve_service(vec![
        (200, question),
        (200, newer),
        (200, unread),
        (409, changed),
    ]);

    let copy = machine.leave_preflight(PROFILE_ID).unwrap().set_aside;
    let copy = copy.expect("leaving deletes it too");
    assert_eq!((copy.kind, copy.bytes), (CopyKind::SetAside, 5_680_000_000));
    let newer = machine.leave_preflight(PROFILE_ID).unwrap().set_aside;
    assert_eq!(newer.unwrap().kind, CopyKind::Other("snapshot".into()));
    assert_eq!(
        machine.leave_preflight(PROFILE_ID),
        Err(ActionError::Invalid)
    );

    let refused = machine
        .leave_profile(PROFILE_ID, GEN_1, Some(&copy.move_id), OP_ACK)
        .unwrap_err();
    assert_eq!(refused.home_move_conflict(), Some(Conflict::CopyChanged));
    let sent: Json = serde_json::from_slice(&server.join().unwrap()[3].1).unwrap();
    let request = include_str!("fixtures/profile-leave-request-set-aside.json");
    assert_eq!(sent, parse_json(request));
}

#[test]
fn leave_and_continue_offline_say_that_a_moving_home_took_nothing() {
    let moving = parse_json(include_str!("../home_move/fixtures/error-home-moving.json"));
    let moved = parse_json(include_str!("../home_move/fixtures/error-home-moved.json"));
    let (_dir, machine, server) = serve_service(vec![
        (503, moving.clone()),
        (409, moved.clone()),
        (503, moving),
        (409, moved),
    ]);
    let moving = ActionError::Binding(Error::HomeMoving { retry_after: 30 });
    let moved = ActionError::Binding(Error::HomeMoved);
    for refused in [&moving, &moved] {
        let left = machine.leave_profile(PROFILE_ID, GEN_1, None, OP_ACK);
        assert_eq!(left.as_ref(), Err(refused));
    }
    for refused in [&moving, &moved] {
        let went_on = machine.continue_offline(PROFILE_ID, GEN_1, OP_ACK);
        assert_eq!(went_on.as_ref(), Err(refused));
    }
    server.join().unwrap();
}
