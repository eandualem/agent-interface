use std::{thread, time::Duration};

use agent_interface_roster::{
    MachineState, ProfileMachine,
    joining::Machine,
    profiles::{
        Error,
        machines::{
            ActionError, LeaveOutcome, LeaveResult, LeaveSync, MachineEntry, MachineRemoved,
            OfflineState, OfflineStatus, ProfileUpgradePlan, ReplaceReply, UpgradePhase,
        },
    },
};
use agent_interface_test_support::unix_http;
use serde_json::{Value as Json, json};

use super::{
    Section, Unanswered, Way, copy, replace::destination_generation_matches,
    upgrade::UpgradeProgress,
};
use crate::desktop::tests::{FakeCore, FakeReply};

const HOME_ID: &str = "8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e1f2a";
pub(super) const MEMBER_ID: &str =
    "1b2c3d4e5f6a7b8c9d0e1f2a8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a";
pub(super) const DEST_MEMBER_ID: &str =
    "2c3d4e5f6a7b8c9d0e1f2a8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a1b";
pub(super) const GEN_1: &str = "019a7e1f4c207b118a203c40d5e6f701";
const GEN_4: &str = "019a7e1f4c207b118a203c40d5e6f704";

fn parse_json(text: &str) -> Json {
    serde_json::from_str(text).unwrap()
}

/// Each request the test service received: its headers and its body.
type Requests = Vec<(String, Vec<u8>)>;

pub(super) fn serve_local_service(
    replies: Vec<(u16, Json)>,
) -> (tempfile::TempDir, Machine, thread::JoinHandle<Requests>) {
    let dir = tempfile::tempdir().unwrap();
    let (_path, listener) = unix_http::bind_private(dir.path(), "service.sock").unwrap();
    let machine = Machine::at(dir.path());
    let server = thread::spawn(move || {
        let mut received = Vec::new();
        for (status, body) in replies {
            let mut stream =
                unix_http::accept(&listener, Duration::from_secs(5), "service.sock request")
                    .unwrap();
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
fn copy_reports_disconnect_leave_offline_and_upgrade_honestly() {
    let removed: MachineRemoved = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/machine-removed.json"
    ))
    .unwrap();
    let lines = copy::disconnect_result_lines(&removed).join("\n");
    assert!(lines.contains("Disconnected desktop from this profile."));
    assert!(lines.contains("was not confirmed"));
    assert!(!lines.contains("NOT confirmed"));
    assert!(lines.contains("Home launch request"));
    assert!(lines.contains("User files on desktop stay on disk"));

    // Unknown leave with empty remaining_agents must NOT claim agents stopped.
    let unknown_leave: LeaveResult = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/profile-leave-unknown.json"
    ))
    .unwrap();
    let unknown_lines = copy::leave_result_lines(&unknown_leave, "desktop").join("\n");
    assert!(unknown_lines.contains("is unknown"));
    assert!(unknown_lines.contains("do not assume local agents stopped"));
    assert!(unknown_lines.contains("Your files on disk always stay."));

    // Unrecognized leave outcome is also treated as uncertain.
    let mut other_leave = unknown_leave.clone();
    other_leave.outcome = LeaveOutcome::Other("draining".into());
    other_leave.sync = LeaveSync::Unknown;
    let other_lines = copy::leave_result_lines(&other_leave, "desktop").join("\n");
    assert!(other_lines.contains("treating outcome as uncertain"));

    // Offline connected vs continuing copy.
    let connected: OfflineStatus = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/profile-offline-connected.json"
    ))
    .unwrap();
    assert!(copy::offline_state_summary(&connected).contains("Connected to laptop"));

    // Distinct plain messages for every conflict refusal.
    assert!(
        copy::action_error(&ActionError::MembershipChanged(String::new()), "disconnect")
            .contains("Membership changed")
    );
    assert!(
        copy::action_error(&ActionError::WrongRole(String::new()), "disconnect")
            .contains("role in the profile")
    );
    assert!(
        copy::action_error(&ActionError::RequestConflict(String::new()), "disconnect")
            .contains("conflicted")
    );
    assert!(
        copy::action_error(&ActionError::HomeUnreachable(String::new()), "replace")
            .contains("nothing was changed")
    );
}

#[test]
fn replace_completed_start_line_handles_confirmed_verbatim_and_unknown() {
    let unconfirmed: ReplaceReply = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/agent-replace-completed-start-unconfirmed.json"
    ))
    .unwrap();
    assert_eq!(
        copy::replace_completed_start_line(&unconfirmed, "laptop"),
        "The workspace moved, but Core could not confirm whether builder started on laptop. Check its status on laptop before starting it again."
    );

    let mut unconfirmed_no_error = unconfirmed;
    unconfirmed_no_error.start_error = None;
    let fallback = copy::replace_completed_start_line(&unconfirmed_no_error, "laptop");
    assert_eq!(
        fallback,
        "Core couldn\u{2019}t confirm whether builder started on laptop. Check its status before starting it again."
    );
    assert!(!fallback.contains("did not start"));

    let confirmed: ReplaceReply = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/agent-replace-completed.json"
    ))
    .unwrap();
    assert_eq!(
        copy::replace_completed_start_line(&confirmed, "laptop"),
        "builder started on laptop. Other affected agents moved and stayed stopped."
    );
}

#[test]
fn destination_generation_validation_and_upgrade_attempt_tracking() {
    let home = MachineEntry {
        machine: ProfileMachine {
            id: HOME_ID.into(),
            name: "laptop".into(),
            home: Some(true),
            state: MachineState::Online,
            joined_at: None,
            last_seen: None,
            version: Some("0.1.0".into()),
        },
        membership_generation: None,
        home_copies: None,
    };
    let member = MachineEntry {
        machine: ProfileMachine {
            id: DEST_MEMBER_ID.into(),
            name: "studio".into(),
            home: Some(false),
            state: MachineState::Online,
            joined_at: None,
            last_seen: None,
            version: Some("0.1.0".into()),
        },
        membership_generation: Some(GEN_4.into()),
        home_copies: None,
    };
    let mut unknown = member.clone();
    unknown.machine.home = None;
    let mut unlisted = member.clone();
    unlisted.membership_generation = None;
    assert!(!destination_generation_matches(&unlisted, Some(GEN_4)));
    assert!(!destination_generation_matches(&unlisted, None));

    assert!(destination_generation_matches(&home, None));
    assert!(!destination_generation_matches(&home, Some(GEN_4)));
    assert!(destination_generation_matches(&member, Some(GEN_4)));
    assert!(!destination_generation_matches(&member, Some(GEN_1)));
    assert!(!destination_generation_matches(&member, None));
    assert!(!destination_generation_matches(&unknown, Some(GEN_4)));
    assert!(!destination_generation_matches(&unknown, None));

    // Upgrade progress tracks changed state.id as a new attempt and preserves
    // last reported plan when contact is lost.
    let plan_v1 = ProfileUpgradePlan::decode(include_bytes!(
        "../../../../../roster/src/profiles/machines/fixtures/profile-upgrade.json"
    ))
    .unwrap();
    let mut progress = UpgradeProgress::default();
    progress.apply(plan_v1.clone());
    assert!(progress.has_active_rollout());
    assert!(!progress.is_new_attempt(HOME_ID));

    progress.mark_connection_lost();
    assert!(progress.connection_lost);
    assert_eq!(
        progress
            .for_machine(HOME_ID)
            .unwrap()
            .state
            .as_ref()
            .unwrap()
            .phase,
        UpgradePhase::Holding,
        "lost connection must never mark an in-progress upgrade failed"
    );

    let mut plan_v2 = plan_v1.clone();
    let next_state = plan_v2.machines[0].state.as_mut().unwrap();
    next_state.id = "019a8c7e5f2b7c3d9e1f2a3b4c5d6e99".into();
    progress.apply(plan_v2);
    assert!(!progress.connection_lost);
    assert!(progress.is_new_attempt(HOME_ID));
}

#[gpui::test]
fn home_disconnect_enforces_generation_and_never_auto_resends_on_unknown(
    cx: &mut gpui::TestAppContext,
) {
    let server = FakeCore::start("disc-home");
    let local_id = server.connection().identity().installation_id.clone();
    server.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(json!({
            "machines": [
                {"id": local_id, "name": "laptop", "home": true, "state": "online", "version": "0.1.0"},
                {"id": MEMBER_ID, "name": "desktop", "home": false, "state": "offline", "membership_generation": GEN_1}
            ]
        })),
    );
    server.route(
        "GET",
        "/api/profile/upgrade",
        FakeReply::ok(json!({"machines": []})),
    );
    server.route("GET", "/api/agents", FakeReply::ok(json!({"items": []})));
    server.route(
        "POST",
        &format!("/api/profile/machines/{MEMBER_ID}/remove"),
        FakeReply::json(
            500,
            json!({"detail": {"code": "internal", "message": "boom"}}),
        ),
    );

    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), None, cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    section.update(cx, |s, cx| {
        s.begin_disconnect(MEMBER_ID.into(), cx);
        let pending = s.disconnect.pending.as_ref().unwrap();
        assert_eq!(
            pending.confirmation_title,
            "Disconnect desktop from this profile"
        );
        assert_eq!(pending.membership_generation, GEN_1);
        s.confirm_disconnect(cx);
    });
    cx.run_until_parked();

    let remove_posts = server
        .requests()
        .iter()
        .filter(|r| {
            r.method == "POST" && r.path == format!("/api/profile/machines/{MEMBER_ID}/remove")
        })
        .count();
    assert_eq!(remove_posts, 1, "unknown disconnect must never auto-resend");
    section.read_with(cx, |s, _| {
        assert!(s.disconnect.pending.is_none());
        assert!(
            s.disconnect
                .note
                .as_deref()
                .is_some_and(|n| n.contains("unknown") && n.contains("nothing was sent again"))
        );
    });

    // Now return 409 membership_changed: clears pending and refreshes.
    server.route(
        "POST",
        &format!("/api/profile/machines/{MEMBER_ID}/remove"),
        FakeReply::json(
            409,
            parse_json(include_str!(
                "../../../../../roster/src/profiles/machines/fixtures/error-membership-changed.json"
            )),
        ),
    );
    section.update(cx, |s, cx| {
        s.begin_disconnect(MEMBER_ID.into(), cx);
        s.confirm_disconnect(cx);
    });
    cx.run_until_parked();
    section.read_with(cx, |s, _| {
        assert!(s.disconnect.pending.is_none());
        assert!(
            s.disconnect
                .note
                .as_deref()
                .is_some_and(|n| n.contains("membership changed"))
        );
    });

    // If a refresh updates the member's generation while confirmation is open,
    // confirm_disconnect revalidates and refuses without sending a stale POST.
    let before_stale_confirm = server
        .requests()
        .iter()
        .filter(|r| {
            r.method == "POST" && r.path == format!("/api/profile/machines/{MEMBER_ID}/remove")
        })
        .count();
    section.update(cx, |s, cx| s.begin_disconnect(MEMBER_ID.into(), cx));
    server.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(json!({
            "machines": [
                {"id": local_id, "name": "laptop", "home": true, "state": "online", "version": "0.1.0"},
                {"id": MEMBER_ID, "name": "desktop", "home": false, "state": "unknown", "membership_generation": GEN_4}
            ]
        })),
    );
    section.update(cx, |s, cx| s.reload_machines_only(cx));
    cx.run_until_parked();
    section.update(cx, |s, cx| s.confirm_disconnect(cx));
    cx.run_until_parked();
    let after_stale_confirm = server
        .requests()
        .iter()
        .filter(|r| {
            r.method == "POST" && r.path == format!("/api/profile/machines/{MEMBER_ID}/remove")
        })
        .count();
    assert_eq!(
        after_stale_confirm, before_stale_confirm,
        "stale Disconnect confirmation must not send after generation changed on refresh"
    );
    section.read_with(cx, |s, _| {
        assert!(s.disconnect.pending.is_none());
        assert!(
            s.disconnect
                .note
                .as_deref()
                .is_some_and(|n| n.contains("Membership changed"))
        );
    });
}

#[gpui::test]
fn member_leave_and_offline_work_independent_of_home_and_poll_unknown_to_404(
    cx: &mut gpui::TestAppContext,
) {
    let server = FakeCore::start("member-off");
    let profile_id = server.profile_id().to_owned();
    let local_id = server.connection().identity().installation_id.clone();

    // Home machine list fails (503) to prove local service.sock works independently.
    server.route(
        "GET",
        "/api/profile/machines",
        FakeReply::json(
            503,
            json!({"detail": {"code": "unavailable", "message": "home offline"}}),
        ),
    );
    server.route(
        "GET",
        "/api/profile/upgrade",
        FakeReply::json(503, json!({"detail": {"code": "unavailable"}})),
    );
    server.route("GET", "/api/agents", FakeReply::ok(json!({"items": []})));

    let mut offline_disconnected = parse_json(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/profile-offline-disconnected.json"
    ));
    offline_disconnected["profile_id"] = json!(profile_id);
    offline_disconnected["machine_id"] = json!(local_id);

    let mut offline_continuing = parse_json(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/profile-offline-continuing.json"
    ));
    offline_continuing["profile_id"] = json!(profile_id);
    offline_continuing["machine_id"] = json!(local_id);

    let mut leave_preflight = parse_json(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/profile-leave-preflight.json"
    ));
    leave_preflight["profile_id"] = json!(profile_id);
    leave_preflight["machine_id"] = json!(local_id);

    let (_dir, service, service_thread) = serve_local_service(vec![
        (200, offline_disconnected),
        (200, offline_continuing),
        (200, leave_preflight),
        // Leave POST returns 500 -> Unknown outcome persisted in UnansweredLeaves.
        (500, json!({"detail": {"code": "internal"}})),
        // Status lookup returns 404 -> "no longer known".
        (404, json!({"detail": {"code": "not_found"}})),
    ]);

    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), Some(service), cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    // Offline status loaded independently even though Home's machines returned 503.
    section.read_with(cx, |s, _| {
        assert!(s.list_unavailable() && s.leave_needs_card());
        let status = s.offline.status.as_ref().unwrap();
        assert_eq!(status.state, OfflineState::Disconnected);
        assert!(status.can_continue_offline());
    });

    // Continue offline sends POST /api/profiles/{id}/offline.
    section.update(cx, |s, cx| s.confirm_continue_offline(cx));
    cx.run_until_parked();
    section.read_with(cx, |s, _| {
        assert_eq!(
            s.offline.status.as_ref().unwrap().state,
            OfflineState::ContinuingOffline
        );
        assert!(!s.offline.status.as_ref().unwrap().can_continue_offline());
    });

    // Member can still Leave via local service.sock even with Home unavailable.
    section.update(cx, |s, cx| s.begin_leave(cx));
    cx.run_until_parked();
    section.read_with(cx, |s, _| {
        assert!(s.leave.preflight.is_some());
    });

    // Execute Leave -> 500 -> stays persisted in UnansweredLeaves.
    section.update(cx, |s, cx| s.confirm_leave(cx));
    cx.run_until_parked();
    let op_id = section.read_with(cx, |s, cx| {
        let pending = s.pending_leave(cx).expect("uncertain leave must persist");
        assert_eq!(pending.machine_id, local_id);
        assert_eq!(pending.expected_membership_generation, GEN_1);
        pending.operation_id
    });

    // Polling GET /api/machine/leaves/{op_id} returns 404 -> "no longer known".
    section.update(cx, |s, cx| s.check_leave_status(cx));
    cx.run_until_parked();
    section.read_with(cx, |s, cx| {
        assert!(s.pending_leave(cx).is_none());
        assert!(
            s.leave
                .not_known
                .as_deref()
                .is_some_and(|n| n.contains("no longer known") && n.contains(&op_id))
        );
    });

    let reqs = service_thread.join().unwrap();
    assert_eq!(reqs.len(), 5);
    assert!(
        reqs[4]
            .0
            .starts_with(&format!("GET /api/machine/leaves/{op_id} "))
    );
    for (headers, _) in &reqs {
        assert!(
            !headers
                .to_ascii_lowercase()
                .contains("x-agent-interface-profile-id:")
        );
    }
}

/// A move that ended just then left a copy the question did not name: nothing
/// more is sent until the person has read the question that names it.
#[gpui::test]
fn leaving_asks_again_when_a_copy_appeared_since_the_question(cx: &mut gpui::TestAppContext) {
    let server = FakeCore::start("leave-copy");
    let profile_id = server.profile_id().to_owned();
    let local_id = server.connection().identity().installation_id.clone();
    server.route(
        "GET",
        "/api/profile/machines",
        FakeReply::json(503, json!({"detail": {"code": "unavailable"}})),
    );
    let here = |text: &str| {
        let mut reply = parse_json(text);
        reply["profile_id"] = json!(profile_id);
        reply["machine_id"] = json!(local_id);
        reply
    };
    let (_dir, service, service_thread) = serve_local_service(vec![
        (
            200,
            here(include_str!(
                "../../../../../roster/src/profiles/machines/fixtures/profile-offline-disconnected.json"
            )),
        ),
        (
            200,
            here(include_str!(
                "../../../../../roster/src/profiles/machines/fixtures/profile-leave-preflight.json"
            )),
        ),
        (
            409,
            parse_json(include_str!(
                "../../../../../roster/src/profiles/home_move/fixtures/error-home-copy-changed.json"
            )),
        ),
        (
            200,
            here(include_str!(
                "../../../../../roster/src/profiles/machines/fixtures/profile-leave-preflight-set-aside.json"
            )),
        ),
        (500, json!({"detail": {"code": "internal"}})),
    ]);
    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), Some(service), cx));
    cx.run_until_parked();
    section.update(cx, |s, cx| s.begin_leave(cx));
    cx.run_until_parked();
    section.update(cx, |s, cx| s.confirm_leave(cx));
    cx.run_until_parked();

    section.read_with(cx, |s, cx| {
        assert!(s.pending_leave(cx).is_none(), "nothing has begun");
        let changed = s.leave.copy_changed.as_deref();
        assert!(changed.is_some_and(|why| why.contains("A different move left the copy")));
        let (question, machine, _) = s.leave.preflight.as_ref().expect("asked again");
        assert_eq!(
            copy::leaving_deletes(question.set_aside.as_ref().unwrap(), machine, &[]),
            format!(
                "Leaving also deletes the finished copy that an ended move left on {machine}, 5.3 GB. It may be the only copy of the profile\u{2019}s records. This can\u{2019}t be undone."
            )
        );
    });
    section.update(cx, |s, cx| s.confirm_leave(cx));
    cx.run_until_parked();

    let sent = service_thread.join().unwrap();
    let asked: Vec<_> = sent.iter().map(|(headers, _)| &headers[..4]).collect();
    assert_eq!(asked, ["GET ", "GET ", "POST", "GET ", "POST"]);
    let body = |at: usize| serde_json::from_slice::<Json>(&sent[at].1).unwrap();
    assert_eq!(body(2), json!({"expected_membership_generation": GEN_1}));
    assert_eq!(
        body(4)["expected_set_aside_move_id"],
        json!("019a7e1f4c207b118a203c40d5e6f703")
    );
    let id = |at: usize| {
        let headers = sent[at].0.to_ascii_lowercase();
        let id = headers.split("x-agent-interface-request-id: ").nth(1);
        id.unwrap().lines().next().unwrap().to_owned()
    };
    assert_ne!(id(2), id(4), "a new answer is a new request");
}

/// A check met a moving home: it sent nothing that could fail to go through.
#[test]
fn a_check_that_meets_a_moving_home_has_the_words_of_a_read() {
    let moving = ActionError::Binding(Error::HomeMoving { retry_after: 30 });
    let went = |text: String| text.contains("didn\u{2019}t go through");
    assert!(went(copy::action_error(&moving, "leaving")));
    assert!(!went(copy::check_error(&moving, "checking leave")));
}

#[gpui::test]
fn replace_enforces_overlap_keeps_unknown_across_home_unreachable_and_rechecks_on_change(
    cx: &mut gpui::TestAppContext,
) {
    let server = FakeCore::start("replace-flow");
    let local_id = server.connection().identity().installation_id.clone();
    server.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(json!({
            "machines": [
                {"id": local_id, "name": "laptop", "home": true, "state": "online", "version": "0.1.0"},
                {"id": DEST_MEMBER_ID, "name": "studio", "home": false, "state": "online", "membership_generation": GEN_4}
            ]
        })),
    );
    server.route(
        "GET",
        "/api/profile/upgrade",
        FakeReply::ok(json!({"machines": []})),
    );
    server.route(
        "GET",
        "/api/agents",
        FakeReply::ok(json!({
            "items": [{
                "name": "builder",
                "state": "running",
                "machine": {"id": MEMBER_ID, "name": "desktop"}
            }]
        })),
    );

    let mut checked = parse_json(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/agent-replace-checked.json"
    ));
    checked["to"]["machine_id"] = json!(DEST_MEMBER_ID);
    checked["to"]["machine"] = json!("studio");
    checked["destination_membership_generation"] = json!(GEN_4);

    let mut updated_checked = checked.clone();
    updated_checked["affected_revision"] =
        json!("9999999999999999999999999999999999999999999999999999999999999999");
    updated_checked["affected_agents"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "name": "tester",
            "registration_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "last_known_state": "stopped",
            "will_start": false
        }));

    let check_invalid = "Destination folder must be an absolute path.";
    let exec_conflict = "studio is currently offline.";

    // 1. Invalid refusal on check shows verbatim without auto-recheck.
    server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::refused(400, "invalid", check_invalid),
    );
    // 2. Initial valid check reply.
    server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::ok(checked.clone()),
    );
    // 3. First execute returns 409 affected_agents_changed -> triggers automatic recheck.
    server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::json(
            409,
            parse_json(include_str!(
                "../../../../../roster/src/profiles/machines/fixtures/error-replace-affected-agents-changed.json"
            )),
        ),
    );
    // 4. Automatic recheck returns updated affected_agents list (with "tester").
    server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::ok(updated_checked.clone()),
    );
    // 5. Ordinary 409 conflict on execute shows verbatim without auto-recheck.
    server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::refused(409, "conflict", exec_conflict),
    );
    // 6. Fresh check before 504 execute.
    server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::ok(updated_checked),
    );
    // 7. Reconfirmed execute returns 504 outcome_unknown -> kept across retries.
    server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::json(
            504,
            parse_json(include_str!(
                "../../../../../roster/src/profiles/machines/fixtures/error-replace-outcome-unknown.json"
            )),
        ),
    );
    // 8. Later retry hits 503 home_unreachable -> must NOT clear earlier unknown.
    server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::json(
            503,
            parse_json(include_str!(
                "../../../../../roster/src/profiles/machines/fixtures/error-replace-home-unreachable.json"
            )),
        ),
    );

    let replace_post_count = || {
        server
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == "/api/agents/builder/replace")
            .count()
    };

    let (section, vcx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), None, cx));
    vcx.refresh().unwrap();
    vcx.run_until_parked();

    section.update(vcx, |s, cx| {
        assert_eq!(s.replace_availability(), Some(true));
        s.open_replace(cx);
        s.select_replace_agent("builder".into(), cx);
        s.select_replace_destination(DEST_MEMBER_ID.into(), cx);
        s.run_replace_check(cx);
    });
    vcx.run_until_parked();
    assert_eq!(replace_post_count(), 1);
    section.read_with(vcx, |s, _| {
        assert!(s.replace.preview.is_none());
        assert_eq!(s.replace.note.as_deref(), Some(check_invalid));
    });

    section.update(vcx, |s, cx| s.run_replace_check(cx));
    vcx.run_until_parked();

    // Execute refused locally until overlap is acknowledged.
    section.update(vcx, |s, cx| {
        assert!(s.replace.preview.is_some());
        s.execute_replace(cx);
        assert!(s.pending_replace(cx).is_none());
        assert!(
            s.replace
                .note
                .as_deref()
                .is_some_and(|n| n.contains("Acknowledge possible overlap"))
        );
    });

    // Acknowledge overlap and execute -> 409 affected_agents_changed triggers
    // fresh check, updates affected list, clears overlap consent, keeps warning.
    section.update(vcx, |s, cx| {
        s.toggle_replace_overlap(cx);
        s.execute_replace(cx);
    });
    vcx.run_until_parked();

    section.read_with(vcx, |s, cx| {
        assert!(s.pending_replace(cx).is_none());
        assert!(!s.replace.overlap_acknowledged);
        assert!(
            s.replace
                .changed_warning
                .as_deref()
                .is_some_and(|w| w.contains("affected agents"))
        );
        let preview = s
            .replace
            .preview
            .as_ref()
            .expect("automatic recheck should install fresh preview");
        assert_eq!(preview.affected_agents.len(), 3);
        assert_eq!(preview.affected_agents[2].name, "tester");
    });

    // Ordinary 409 conflict on execute: verbatim message, clears stale warning, no auto-recheck.
    section.update(vcx, |s, cx| {
        s.toggle_replace_overlap(cx);
        s.execute_replace(cx);
    });
    vcx.run_until_parked();
    assert_eq!(replace_post_count(), 5);
    section.read_with(vcx, |s, cx| {
        assert!(s.pending_replace(cx).is_none());
        assert!(s.replace.preview.is_none());
        assert!(s.replace.changed_warning.is_none());
        assert_eq!(s.replace.note.as_deref(), Some(exec_conflict));
    });

    // Fresh check + confirm overlap -> 504 outcome_unknown persists exact ID + body.
    section.update(vcx, |s, cx| s.run_replace_check(cx));
    vcx.run_until_parked();
    section.update(vcx, |s, cx| {
        s.toggle_replace_overlap(cx);
        s.execute_replace(cx);
    });
    vcx.run_until_parked();

    let first_pending = section.read_with(vcx, |s, cx| {
        let p = s
            .pending_replace(cx)
            .expect("504 must keep pending replace");
        assert!(p.prior_unknown);
        assert_eq!(p.execute.dir, "/Users/owner/workspaces/app");
        assert_eq!(
            p.execute
                .expected_destination_membership_generation
                .as_deref(),
            Some(GEN_4)
        );
        p
    });

    // A later 503 home_unreachable retry MUST NOT clear an earlier unknown outcome.
    section.update(vcx, |s, cx| s.retry_pending_replace(cx));
    vcx.run_until_parked();

    section.read_with(vcx, |s, cx| {
        let still_kept = s
            .pending_replace(cx)
            .expect("later home_unreachable must NOT resolve earlier unknown");
        assert_eq!(still_kept.request_id, first_pending.request_id);
        assert_eq!(still_kept.execute, first_pending.execute);
    });

    server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::refused(503, "home_moving", "Moving."),
    );
    section.update(vcx, |s, cx| s.retry_pending_replace(cx));
    vcx.run_until_parked();
    section.read_with(vcx, |s, cx| {
        let kept = s.pending_replace(cx).unwrap();
        assert_eq!(kept.request_id, first_pending.request_id);
        assert!(kept.prior_unknown);
        let moving = Error::HomeMoving { retry_after: 1 };
        assert_eq!(s.replace.note.as_deref(), moving.home_repeated());
    });

    // Simulate closing and reopening the Machines section on a disconnected
    // member with an explicit destination folder: pending Replace stays visible,
    // retry is blocked while disconnected, and once Connected, 409
    // overlap_acknowledgement_required reconstructs agent/destination/folder,
    // opens Replace, rechecks, and redrawing the restored folder field does not
    // invalidate the updated preview.
    let member_server = FakeCore::start("replace-reopen");
    let member_profile_id = member_server.profile_id().to_owned();
    let member_local_id = member_server
        .connection()
        .identity()
        .installation_id
        .clone();
    member_server.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(json!({
            "machines": [
                {"id": HOME_ID, "name": "laptop", "home": true, "state": "online", "version": "0.1.0"},
                {"id": member_local_id, "name": "desktop", "home": false, "state": "online", "membership_generation": GEN_1}
            ]
        })),
    );
    member_server.route(
        "GET",
        "/api/profile/upgrade",
        FakeReply::ok(json!({"machines": []})),
    );
    member_server.route(
        "GET",
        "/api/agents",
        FakeReply::ok(json!({"items": [{"name": "builder", "state": "running", "machine": {"id": member_local_id, "name": "desktop"}}]})),
    );
    let mut reopen_checked = parse_json(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/agent-replace-checked.json"
    ));
    reopen_checked["to"]["machine_id"] = json!(HOME_ID);
    reopen_checked["destination_membership_generation"] = Json::Null;
    member_server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::json(
            409,
            parse_json(include_str!(
                "../../../../../roster/src/profiles/machines/fixtures/error-replace-overlap-required.json"
            )),
        ),
    );
    member_server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::ok(reopen_checked),
    );

    let mut off_disc = parse_json(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/profile-offline-disconnected.json"
    ));
    off_disc["profile_id"] = json!(member_profile_id);
    off_disc["machine_id"] = json!(member_local_id);
    let mut off_conn = parse_json(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/profile-offline-connected.json"
    ));
    off_conn["profile_id"] = json!(member_profile_id);
    off_conn["machine_id"] = json!(member_local_id);
    let (_svc_dir, svc, svc_thread) = serve_local_service(vec![(200, off_disc), (200, off_conn)]);

    let mut kept_for_reopen = first_pending.clone();
    kept_for_reopen.execute.to_machine = HOME_ID.into();
    kept_for_reopen
        .execute
        .expected_destination_membership_generation = None;
    kept_for_reopen.explicit_dir = Some("/Users/owner/workspaces/app".into());
    cx.update(|cx| {
        cx.default_global::<super::replace::UnansweredReplaces>()
            .0
            .insert(member_profile_id.clone(), kept_for_reopen);
    });
    let (reopened, vcx2) =
        cx.add_window_view(|_, cx| Section::with_service(member_server.profile(), Some(svc), cx));
    vcx2.refresh().unwrap();
    vcx2.run_until_parked();

    // Disconnected member blocks retry and sends zero replace POSTs.
    reopened.update(vcx2, |s, cx| {
        assert_eq!(s.replace_availability(), Some(false));
        assert_eq!(s.replace_blocked_by(), "Home can\u{2019}t be reached");
        assert!(s.pending_replace(cx).is_some());
        s.retry_pending_replace(cx);
    });
    vcx2.run_until_parked();
    assert_eq!(
        member_server
            .requests()
            .iter()
            .filter(|r| r.path == "/api/agents/builder/replace")
            .count(),
        0,
        "disconnected member must block Replace retry"
    );

    // Refresh offline status -> Connected -> retry hits 409 overlap_acknowledgement_required ->
    // reconstructs selections and explicit folder, opens panel, and completes recheck
    // BEFORE the first redraw; redraw still materializes folder field without losing preview.
    reopened.update(vcx2, |s, cx| s.read_offline(cx));
    vcx2.run_until_parked();
    reopened.update(vcx2, |s, cx| {
        assert_eq!(s.replace_availability(), Some(true));
        s.retry_pending_replace(cx);
    });
    vcx2.run_until_parked();
    vcx2.refresh().unwrap();
    reopened.read_with(vcx2, |s, cx| {
        assert!(s.pending_replace(cx).is_none());
        assert!(s.replace.open);
        assert_eq!(s.replace.selected_agent.as_deref(), Some("builder"));
        assert_eq!(s.replace.selected_destination.as_deref(), Some(HOME_ID));
        assert!(!s.replace.overlap_acknowledged);
        assert!(
            s.replace.dir_field.is_some(),
            "redraw should open restored explicit folder field"
        );
        assert!(
            s.replace.preview.is_some(),
            "opening restored folder field must not invalidate recheck preview"
        );
        assert!(
            s.replace
                .changed_warning
                .as_deref()
                .is_some_and(|w| w.contains("overlap"))
        );
    });
    svc_thread.join().unwrap();
    cx.update(|cx| {
        cx.default_global::<super::replace::UnansweredReplaces>()
            .0
            .clear();
    });
}

#[gpui::test]
fn offline_get_failure_blocks_stale_continue_and_409_preserves_refusal_text(
    cx: &mut gpui::TestAppContext,
) {
    let server = FakeCore::start("off-stale");
    let profile_id = server.profile_id().to_owned();
    let local_id = server.connection().identity().installation_id.clone();
    server.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(json!({
            "machines": [
                {"id": HOME_ID, "name": "laptop", "home": true, "state": "online"},
                {"id": local_id, "name": "desktop", "home": false, "state": "online", "membership_generation": GEN_1}
            ]
        })),
    );
    server.route(
        "GET",
        "/api/profile/upgrade",
        FakeReply::ok(json!({"machines": []})),
    );

    let mut off_disc = parse_json(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/profile-offline-disconnected.json"
    ));
    off_disc["profile_id"] = json!(profile_id);
    off_disc["machine_id"] = json!(local_id);

    let mut off_conn = parse_json(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/profile-offline-connected.json"
    ));
    off_conn["profile_id"] = json!(profile_id);
    off_conn["machine_id"] = json!(local_id);

    let mut off_conn_missing_gen = off_conn.clone();
    off_conn_missing_gen["membership_generation"] = Json::Null;

    let (_dir, service, service_thread) = serve_local_service(vec![
        (200, off_disc),
        (
            409,
            parse_json(include_str!(
                "../../../../../roster/src/profiles/machines/fixtures/error-offline-not-allowed.json"
            )),
        ),
        (200, off_conn),
        (200, off_conn_missing_gen),
        (500, json!({"detail": {"code": "internal"}})),
    ]);

    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), Some(service), cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    // POST returns 409 not_allowed -> refreshes to Connected AND preserves refusal text.
    section.update(cx, |s, cx| s.confirm_continue_offline(cx));
    cx.run_until_parked();
    section.read_with(cx, |s, _| {
        assert_eq!(
            s.offline.status.as_ref().unwrap().state,
            OfflineState::Connected
        );
        assert_eq!(s.replace_availability(), Some(true));
        assert!(
            s.offline
                .note
                .as_deref()
                .is_some_and(|n| n.contains("not allowed"))
        );
    });

    // Missing generation on offline status blocks member Replace even when Connected.
    section.update(cx, |s, cx| s.read_offline(cx));
    cx.run_until_parked();
    section.read_with(cx, |s, _| {
        assert_eq!(s.replace_availability(), Some(false));
        assert!(s.replace_blocked_by().contains("isn\u{2019}t confirmed"));
        assert!(!s.leave_needs_card());
    });

    // Verified departure retires absent generation too until a newer generation rejoins.
    section.update(cx, |s, _| {
        s.leave.departed_generation = Some((local_id.clone(), GEN_1.into()));
        assert!(s.leave.is_departed_or_unverified(&local_id, None));
        assert!(s.leave.is_departed_or_unverified(&local_id, Some(GEN_1)));
        assert!(!s.leave.is_departed_or_unverified(&local_id, Some(GEN_4)));
        s.leave.clear_departed_if_rejoined(&local_id, GEN_4);
        assert!(!s.leave.is_departed_or_unverified(&local_id, None));
    });

    // Subsequent GET failure clears offline status and blocks Replace/Continue.
    section.update(cx, |s, cx| s.read_offline(cx));
    cx.run_until_parked();
    section.read_with(cx, |s, _| {
        assert!(s.offline.status.is_none());
        assert!(s.offline.stale);
        assert_eq!(s.replace_availability(), Some(false));
    });

    service_thread.join().unwrap();
}

#[gpui::test]
fn offline_uncertain_post_requires_matching_membership_and_handles_rejoin(
    cx: &mut gpui::TestAppContext,
) {
    let server = FakeCore::start("off-uncertain");
    let profile_id = server.profile_id().to_owned();
    let local_id = server.connection().identity().installation_id.clone();
    // Home list unavailable: reconciliation must still verify POST membership.
    server.route(
        "GET",
        "/api/profile/machines",
        FakeReply::json(500, json!({"detail": {"code": "internal"}})),
    );
    server.route(
        "GET",
        "/api/profile/upgrade",
        FakeReply::ok(json!({"machines": []})),
    );

    let mut off_disc = parse_json(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/profile-offline-disconnected.json"
    ));
    off_disc["profile_id"] = json!(profile_id);
    off_disc["machine_id"] = json!(local_id);

    let mut off_no_gen = off_disc.clone();
    off_no_gen
        .as_object_mut()
        .unwrap()
        .remove("membership_generation");

    let mut off_rejoin = off_disc.clone();
    off_rejoin["membership_generation"] = json!(GEN_4);

    let (_dir, service, service_thread) = serve_local_service(vec![
        (200, off_disc),
        (500, json!({"detail": {"code": "internal"}})),
        (
            409,
            parse_json(include_str!(
                "../../../../../roster/src/profiles/machines/fixtures/error-wrong-role.json"
            )),
        ),
        (200, off_no_gen),
        (200, off_rejoin),
    ]);

    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), Some(service), cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    section.update(cx, |s, cx| s.confirm_continue_offline(cx));
    cx.run_until_parked();
    section.read_with(cx, |s, _| {
        assert_eq!(
            s.offline.uncertain_membership.as_ref(),
            Some(&(local_id.clone(), GEN_1.into()))
        );
        assert!(s.offline.stale);
        assert!(
            s.offline
                .note
                .as_deref()
                .is_some_and(|n| n.contains("still unknown") && !n.contains("Refreshing"))
        );
    });

    // Absent generation must NOT resolve previous uncertain outcome.
    section.update(cx, |s, cx| s.read_offline(cx));
    cx.run_until_parked();
    section.read_with(cx, |s, _| {
        assert_eq!(
            s.offline.uncertain_membership.as_ref(),
            Some(&(local_id.clone(), GEN_1.into()))
        );
        assert!(s.offline.stale);
        assert!(s.offline.status.is_none());
        assert!(
            s.offline
                .note
                .as_deref()
                .is_some_and(|n| n.contains("still unknown"))
        );
    });

    // Verified new rejoin generation surfaces previous unknown while allowing
    // the new membership to operate normally.
    section.update(cx, |s, cx| s.read_offline(cx));
    cx.run_until_parked();
    section.read_with(cx, |s, _| {
        assert!(s.offline.uncertain_membership.is_none());
        assert!(!s.offline.stale);
        assert_eq!(
            s.offline
                .status
                .as_ref()
                .and_then(|st| st.membership_generation.as_deref()),
            Some(GEN_4)
        );
        assert!(
            s.offline
                .note
                .as_deref()
                .is_some_and(|n| n.contains("previous membership is unknown"))
        );
    });
    service_thread.join().unwrap();
}

#[gpui::test]
fn reopened_section_reconciles_direct_acknowledged_leave_after_drop_and_retires_generation(
    cx: &mut gpui::TestAppContext,
) {
    use super::leave::{PendingLeaveRequest, UnansweredLeaves, apply_leave_global_settlement};

    let server = FakeCore::start("reopen-inflight");
    let profile_id = server.profile_id().to_owned();
    let local_id = server.connection().identity().installation_id.clone();
    server.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(json!({
            "machines": [
                {"id": HOME_ID, "name": "laptop", "home": true, "state": "online"},
                {"id": local_id, "name": "desktop", "home": false, "state": "online", "membership_generation": GEN_1}
            ]
        })),
    );
    server.route(
        "GET",
        "/api/profile/upgrade",
        FakeReply::ok(json!({"machines": []})),
    );

    let op_id = "019a7e2500007a008000000000000077";
    let mut off_conn = parse_json(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/profile-offline-connected.json"
    ));
    off_conn["profile_id"] = json!(profile_id);
    off_conn["machine_id"] = json!(local_id);

    let mut ack_leave = parse_json(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/profile-leave-acknowledged.json"
    ));
    ack_leave["operation_id"] = json!(op_id);
    ack_leave["profile_id"] = json!(profile_id);
    ack_leave["machine_id"] = json!(local_id);

    let (_dir, service, service_thread) =
        serve_local_service(vec![(200, off_conn), (200, ack_leave)]);

    let pending = PendingLeaveRequest {
        profile_id: profile_id.clone(),
        profile_name: "Work".into(),
        machine_id: local_id.clone(),
        machine_name: "desktop".into(),
        operation_id: op_id.into(),
        expected_membership_generation: GEN_1.into(),
        set_aside_move_id: None,
        in_flight: true,
    };
    cx.update(|cx| {
        cx.default_global::<UnansweredLeaves>()
            .0
            .insert(profile_id.clone(), pending.clone());
    });

    // Reopen Section while POST is still in_flight: must NOT send status GET yet.
    let (section, vcx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), Some(service), cx));
    vcx.refresh().unwrap();
    vcx.run_until_parked();
    section.read_with(vcx, |s, cx| {
        assert!(s.pending_leave(cx).is_some_and(|p| p.in_flight));
        assert!(s.leave.result.is_none());
        assert_eq!(s.replace_availability(), Some(true));
    });

    // Original dropped view receives a direct terminal LeftHomeAcknowledged
    // reply -> retained as !in_flight so reopened Section reconciles via GET,
    // settles global, and retires prior generation G1 (blocking stale Replace).
    let ack_reply = LeaveResult {
        operation_id: op_id.into(),
        profile_id: profile_id.clone(),
        machine_id: local_id.clone(),
        membership_generation: GEN_1.into(),
        outcome: LeaveOutcome::LeftHomeAcknowledged,
        sync: LeaveSync::Synced,
        remaining_agents: Vec::new(),
    };
    vcx.update(|_, cx| apply_leave_global_settlement(cx, &pending, &Ok(ack_reply), false));
    vcx.run_until_parked();
    section.read_with(vcx, |s, cx| {
        assert!(s.pending_leave(cx).is_none());
        assert_eq!(
            s.leave.result.as_ref().map(|(r, _)| &r.outcome),
            Some(&LeaveOutcome::LeftHomeAcknowledged)
        );
        assert!(s.leave.is_departed_or_unverified(&local_id, Some(GEN_1)));
        assert_eq!(s.replace_availability(), Some(false));
        assert_eq!(s.replace_blocked_by(), "This machine left the profile");
    });
    service_thread.join().unwrap();
}

#[gpui::test]
fn dropped_view_settlement_updates_globals_for_replace_and_leave(cx: &mut gpui::TestAppContext) {
    use super::{
        leave::{PendingLeaveRequest, UnansweredLeaves, apply_leave_global_settlement},
        replace::{PendingReplace, UnansweredReplaces, apply_replace_global_settlement},
    };
    use agent_interface_roster::profiles::machines::ReplaceExecuteRequest;

    let profile_id = "prof-drop";
    let pending_replace = PendingReplace {
        agent: "builder".into(),
        request_id: "019a7e2600007a008000000000000001".into(),
        execute: ReplaceExecuteRequest {
            to_machine: HOME_ID.into(),
            dir: "/Users/owner/workspaces/app".into(),
            check: false,
            expected_registration_id: "1234567890abcdef1234567890abcdef".into(),
            expected_placement: 2,
            expected_affected_revision: "rev-1".into(),
            expected_destination_membership_generation: None,
            expected_memory_revision: 7,
            acknowledge_possible_overlap: true,
        },
        explicit_dir: None,
        from_machine: "desktop".into(),
        to_machine: "laptop".into(),
        prior_unknown: false,
        in_flight: true,
    };

    cx.update(|cx| {
        cx.default_global::<UnansweredReplaces>()
            .0
            .insert(profile_id.into(), pending_replace.clone());
        // 504 Unknown while view is dropped marks prior_unknown=true and in_flight=false.
        apply_replace_global_settlement(
            cx,
            profile_id,
            &pending_replace,
            &Err(ActionError::Unknown),
        );
        let stored = cx
            .default_global::<UnansweredReplaces>()
            .0
            .get(profile_id)
            .expect("504 must keep pending replace");
        assert!(stored.prior_unknown);
        assert!(!stored.in_flight);

        // Subsequent 503 HomeUnreachable retry must NOT delete prior_unknown.
        let retry_snapshot = stored.clone();
        apply_replace_global_settlement(
            cx,
            profile_id,
            &retry_snapshot,
            &Err(ActionError::HomeUnreachable("offline".into())),
        );
        assert!(
            cx.default_global::<UnansweredReplaces>()
                .0
                .contains_key(profile_id)
        );

        // Mismatched request_id is ignored (never settles a newer request).
        let mut stale = retry_snapshot.clone();
        stale.request_id = "019a7e2600007a008000000000000099".into();
        apply_replace_global_settlement(
            cx,
            profile_id,
            &stale,
            &Err(ActionError::WrongRole("wrong".into())),
        );
        assert!(
            cx.default_global::<UnansweredReplaces>()
                .0
                .contains_key(profile_id)
        );

        // Definite refusal with matching request_id settles cleanly.
        apply_replace_global_settlement(
            cx,
            profile_id,
            &retry_snapshot,
            &Err(ActionError::AffectedAgentsChanged("changed".into())),
        );
        assert!(
            !cx.default_global::<UnansweredReplaces>()
                .0
                .contains_key(profile_id)
        );
    });

    // Leave global settlement: mismatched identity stays uncertain; terminal match settles.
    let pending_leave = PendingLeaveRequest {
        profile_id: profile_id.into(),
        profile_name: "Work".into(),
        machine_id: MEMBER_ID.into(),
        machine_name: "desktop".into(),
        operation_id: "019a7e2500007a008000000000000001".into(),
        expected_membership_generation: GEN_1.into(),
        set_aside_move_id: None,
        in_flight: true,
    };
    let mismatched_leave = LeaveResult {
        operation_id: pending_leave.operation_id.clone(),
        profile_id: profile_id.into(),
        machine_id: MEMBER_ID.into(),
        membership_generation: GEN_4.into(),
        outcome: LeaveOutcome::LeftHomeAcknowledged,
        sync: LeaveSync::Synced,
        remaining_agents: Vec::new(),
    };
    let matched_leave = LeaveResult {
        membership_generation: GEN_1.into(),
        ..mismatched_leave.clone()
    };

    cx.update(|cx| {
        cx.default_global::<UnansweredLeaves>()
            .0
            .insert(profile_id.into(), pending_leave.clone());
        apply_leave_global_settlement(cx, &pending_leave, &Ok(mismatched_leave), true);
        let stored = cx
            .default_global::<UnansweredLeaves>()
            .0
            .get(profile_id)
            .expect("mismatched generation leave reply must stay uncertain");
        assert!(!stored.in_flight);

        // When original view dropped, matching terminal result is retained as
        // !in_flight so a reopened view reconciles via GET and retires generation.
        apply_leave_global_settlement(cx, &pending_leave, &Ok(matched_leave.clone()), false);
        let stored = cx
            .default_global::<UnansweredLeaves>()
            .0
            .get(profile_id)
            .expect("dropped-view terminal leave must stay retained for reopened view");
        assert!(!stored.in_flight);

        // When view is alive, matching terminal result settles global cleanly.
        apply_leave_global_settlement(cx, &pending_leave, &Ok(matched_leave), true);
        assert!(
            !cx.default_global::<UnansweredLeaves>()
                .0
                .contains_key(profile_id)
        );
    });
}

/// A Home with `builder` on MEMBER_ID and `studio` as another member, and the
/// check Core answers for moving `builder` there.
pub(super) fn replace_home(name: &str, registration: &str) -> (FakeCore, Json) {
    let server = FakeCore::start(name);
    let local_id = server.connection().identity().installation_id.clone();
    server.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(json!({
            "machines": [
                {"id": local_id, "name": "laptop", "home": true, "state": "online"},
                {"id": MEMBER_ID, "name": "desktop", "home": false, "state": "online", "membership_generation": GEN_1},
                {"id": DEST_MEMBER_ID, "name": "studio", "home": false, "state": "online", "membership_generation": GEN_4}
            ]
        })),
    );
    server.route(
        "GET",
        "/api/profile/upgrade",
        FakeReply::ok(json!({"machines": []})),
    );
    server.route(
        "GET",
        "/api/agents",
        FakeReply::ok(json!({"items": [{
            "name": "builder",
            "state": "running",
            "registration_id": registration,
            "machine": {"id": MEMBER_ID, "name": "desktop"}
        }]})),
    );
    let mut checked = parse_json(include_str!(
        "../../../../../roster/src/profiles/machines/fixtures/agent-replace-checked.json"
    ));
    checked["to"]["machine_id"] = json!(DEST_MEMBER_ID);
    checked["to"]["machine"] = json!("studio");
    checked["destination_membership_generation"] = json!(GEN_4);
    server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::ok(checked.clone()),
    );
    (server, checked)
}

pub(super) const REGISTRATION: &str = "1234567890abcdef1234567890abcdef";

#[gpui::test]
fn a_replace_answer_outlives_the_page_that_asked(cx: &mut gpui::TestAppContext) {
    let (server, _) = replace_home("replace-closed", REGISTRATION);
    server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::json(
            409,
            parse_json(include_str!(
                "../../../../../roster/src/profiles/machines/fixtures/error-replace-affected-agents-changed.json"
            )),
        ),
    );
    let (section, vcx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), None, cx));
    vcx.run_until_parked();
    section.update(vcx, |s, cx| s.open_replace(cx));
    vcx.run_until_parked();
    section.update(vcx, |s, cx| {
        s.select_replace_agent("builder".into(), cx);
        s.select_replace_destination(DEST_MEMBER_ID.into(), cx);
        s.run_replace_check(cx);
    });
    vcx.run_until_parked();

    // The page closes while Core still works on the replacement.
    section.update(vcx, |s, cx| {
        assert!(s.replace.preview.is_some());
        s.toggle_replace_overlap(cx);
        s.execute_replace(cx);
        assert!(s.pending_replace(cx).is_some());
    });
    let closed = section.downgrade();
    drop(section);
    vcx.update(|window, _| window.remove_window());
    vcx.run_until_parked();
    assert!(closed.upgrade().is_none());
    let posts = || {
        let requests = server.requests();
        requests.iter().filter(|r| r.method == "POST").count()
    };
    assert_eq!(posts(), 2);

    // A page that can't list the machines can't show the answer, so it waits.
    server.enqueue("GET", "/api/profile/machines", FakeReply::raw(503, ""));
    let (unlisted, vcx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), None, cx));
    vcx.run_until_parked();
    unlisted.read_with(vcx, |s, _| {
        assert!(s.list_unavailable());
        assert!(!s.replace.open);
    });

    for shown in [true, false] {
        let (section, vcx) =
            cx.add_window_view(|_, cx| Section::with_service(server.profile(), None, cx));
        vcx.run_until_parked();
        section.read_with(vcx, |s, cx| {
            assert!(s.pending_replace(cx).is_none());
            assert_eq!(s.replace.open, shown);
            assert_eq!(s.replace.changed_warning.is_some(), shown);
            assert_eq!(
                s.replace.selected_destination.as_deref(),
                shown.then_some(DEST_MEMBER_ID)
            );
        });
    }
    assert_eq!(posts(), 2, "nothing is sent until the person acts");
}

#[gpui::test]
fn a_replace_answer_waits_while_its_open_page_has_no_list(cx: &mut gpui::TestAppContext) {
    // The answer goes to the page that shows the machines first.
    for same_page in [true, false] {
        replace_answer_waits(same_page, cx);
    }
}

fn replace_answer_waits(same_page: bool, cx: &mut gpui::TestAppContext) {
    let label = if same_page {
        "replace-unlisted"
    } else {
        "replace-other"
    };
    let (server, _) = replace_home(label, REGISTRATION);
    server.enqueue(
        "POST",
        "/api/agents/builder/replace",
        FakeReply::json(
            409,
            parse_json(include_str!(
                "../../../../../roster/src/profiles/machines/fixtures/error-replace-affected-agents-changed.json"
            )),
        ),
    );
    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), None, cx));
    cx.run_until_parked();
    section.update(cx, |s, cx| s.open_replace(cx));
    cx.run_until_parked();
    section.update(cx, |s, cx| {
        s.select_replace_agent("builder".into(), cx);
        s.select_replace_destination(DEST_MEMBER_ID.into(), cx);
        s.run_replace_check(cx);
    });
    cx.run_until_parked();
    section.update(cx, |s, cx| {
        s.toggle_replace_overlap(cx);
        s.execute_replace(cx);
        // A refresh fails before the answer comes.
        s.apply_machines_list(Err(agent_interface_roster::profiles::Error::Unavailable));
        assert!(s.list_unavailable());
    });
    cx.run_until_parked();
    section.read_with(cx, |s, cx| {
        assert!(!s.replace.executing);
        assert!(s.pending_replace(cx).is_none());
        assert!(s.replace.changed_warning.is_none(), "nothing could show it");
        // The check was used: it can't be sent again from here.
        assert!(s.replace.preview.is_none());
        assert!(!s.replace.overlap_acknowledged);
    });
    if !same_page {
        let (other, cx) =
            cx.add_window_view(|_, cx| Section::with_service(server.profile(), None, cx));
        cx.run_until_parked();
        other.read_with(cx, |s, _| {
            assert!(s.replace.open);
            assert!(s.replace.changed_warning.is_some());
        });
    }
    section.update(cx, |s, cx| s.reload_machines_only(cx));
    cx.run_until_parked();
    section.read_with(cx, |s, _| {
        assert!(!s.list_unavailable());
        assert_eq!(s.replace.changed_warning.is_some(), same_page);
        assert!(s.replace.preview.is_none());
    });
}

#[gpui::test]
fn replace_asks_again_when_the_chosen_agent_was_registered_anew(cx: &mut gpui::TestAppContext) {
    let (server, _) = replace_home("replace-recreated", "fedcba0987654321fedcba0987654321");
    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), None, cx));
    cx.run_until_parked();
    section.update(cx, |s, cx| s.open_replace(cx));
    cx.run_until_parked();
    section.update(cx, |s, cx| {
        s.select_replace_destination(MEMBER_ID.into(), cx);
        s.select_replace_agent("builder".into(), cx);
        assert_eq!(
            s.replace.selected_destination, None,
            "its own machine is no destination"
        );
        s.select_replace_destination(DEST_MEMBER_ID.into(), cx);
        s.run_replace_check(cx);
    });
    cx.run_until_parked();
    section.read_with(cx, |s, _| {
        assert!(s.replace.preview.is_none());
        assert_eq!(s.replace.selected_agent, None);
        assert!(
            s.replace
                .note
                .as_deref()
                .is_some_and(|note| note.contains("Choose the agent again"))
        );
    });
}

#[gpui::test]
fn a_refresh_asked_for_during_a_read_is_not_lost(cx: &mut gpui::TestAppContext) {
    let server = FakeCore::start("reload-again");
    let local_id = server.connection().identity().installation_id.clone();
    let home = json!({"id": local_id, "name": "laptop", "home": true, "state": "online"});
    let member = json!({"id": MEMBER_ID, "name": "desktop", "home": false, "state": "online", "membership_generation": GEN_1});
    let listed = |machines: Json| FakeReply::ok(json!({"machines": machines}));
    server.route(
        "GET",
        "/api/profile/machines",
        listed(json!([home, member])),
    );
    server.route("GET", "/api/profile/upgrade", listed(json!([])));
    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), None, cx));
    cx.run_until_parked();

    // The read under way still lists the machine that was disconnected.
    server.enqueue(
        "GET",
        "/api/profile/machines",
        listed(json!([home, member])),
    );
    server.route("GET", "/api/profile/machines", listed(json!([home])));
    section.update(cx, |s, cx| {
        s.reload(cx);
        s.reload(cx);
    });
    cx.run_until_parked();
    section.read_with(cx, |s, _| {
        assert_eq!(s.machine_entries().len(), 1);
        assert!(!s.reading);
    });
}

/// A share whose reply was lost keeps its request ID through a home that moves,
/// which took nothing of the repeat; a first share ends there.
#[gpui::test]
fn a_moving_home_settles_only_a_share_never_sent_before(cx: &mut gpui::TestAppContext) {
    let server = FakeCore::start("share-moving");
    let moving = FakeReply::json(
        503,
        json!({"detail": {"code": "home_moving", "message": "moving", "retry_after": 30}}),
    );
    let codes = "/api/profile/join-codes";
    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), None, cx));
    let share = |reply: &FakeReply, cx: &mut gpui::VisualTestContext| {
        server.route("POST", codes, reply.clone());
        section.update(cx, |s, cx| s.send(Way::Code, cx));
        let start = std::time::Instant::now();
        while section.read_with(cx, |s, _| s.busy) {
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let held = &cx.default_global::<Unanswered>().0;
            held.values().next().cloned()
        })
    };
    cx.executor().allow_parking();
    cx.run_until_parked();
    assert_eq!(share(&moving, cx), None);
    let said = |cx: &gpui::VisualTestContext| section.read_with(cx, |s, _| s.note.clone().unwrap());
    assert!(said(cx).contains("didn\u{2019}t go through"));
    let lost = share(&FakeReply::raw(500, ""), cx);
    assert!(lost.is_some());
    assert_eq!(share(&moving, cx), lost);
    let said = said(cx);
    assert!(said.contains("isn\u{2019}t known yet"), "{said}");
}
