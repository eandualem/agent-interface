use super::*;
use crate::profiles::access::{
    Access, Capability, Entry, Grant, GrantStatus, Mode, Placed, Reach, Reached, RepositoryAccess,
    Role, ScopeKind, Source,
};

fn fixture(name: &str) -> Value {
    let text = match name {
        "agents" => include_str!("../access/fixtures/agents.json"),
        _ => unreachable!("no fixture {name}"),
    };
    serde_json::from_str(text).unwrap()
}

#[test]
fn the_overview_lists_registered_agents_with_their_place_and_access() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let missing = || (404, json!({}));
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, fixture("agents")),
            missing(),
            missing(),
            missing(),
        ],
    );
    let overview = profile
        .connect()
        .unwrap()
        .roster_with_views()
        .unwrap()
        .1
        .access
        .unwrap();
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("get /api/agents "));
    let names: Vec<_> = overview.agents.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["worker", "reviewer"]);
    let worker = &overview.agents[0];
    assert_eq!(
        (worker.role, worker.superior.as_deref()),
        (Some(Role::Coordinator), Some("lead"))
    );
    let access = &worker.access;
    assert!(access.writable());
    assert_eq!((access.schema_version, access.revision), (2, 1));
    assert_eq!(access.mode, Mode::Sandboxed);
    assert_eq!(access.live_mode, Some(Mode::Sandboxed));
    assert_eq!(overview.agents[1].access.live_mode, None);
    assert_eq!(access.target_scope.kind, ScopeKind::Team);
    assert!(access.has(Capability::Revoke) && !access.has(Capability::Machines));
    // The list carries no consequence sentences: the agent's own read does.
    assert!(access.consequences.is_empty());
    let grants = &access.execution_access.grants;
    assert_eq!(grants[0].id, "019c0000000070008000000000000001");
    assert_eq!(grants[0].status, GrantStatus::ActiveInLaunch);
    assert!(matches!(
        &grants[0].grant,
        Grant::Folder { access: Access::Read, external_read_only: false, machine_name: Some(machine), .. }
            if machine == "laptop"
    ));
    assert_eq!(
        grants[1].grant,
        Grant::Repository {
            repo: "example/library".into(),
            access: RepositoryAccess::Write,
        }
    );
    let Reach::Repositories { items } = &access.execution_access.reach else {
        panic!("reach is a list of repositories");
    };
    assert_eq!(
        items[1],
        Reached {
            repo: "example/site".into(),
            access: RepositoryAccess::Read,
            source: Source::Role,
        }
    );
    let reviewer = &overview.agents[1];
    assert_eq!(
        (reviewer.role, reviewer.superior.as_deref()),
        (Some(Role::Main), None)
    );
    assert!(reviewer.access.execution_access.grants.is_empty());
    // Every role Core places an agent in, as its placing reply says it.
    let placed = [
        (
            include_str!("../access/fixtures/agent-role-orchestrator.json"),
            Role::Orchestrator,
        ),
        (
            include_str!("../access/fixtures/agent-role-coordinator.json"),
            Role::Coordinator,
        ),
        (
            include_str!("../access/fixtures/agent-role-main.json"),
            Role::Main,
        ),
        (
            include_str!("../access/fixtures/agent-role-reviewer.json"),
            Role::Reviewer,
        ),
        (
            include_str!("../access/fixtures/agent-role-swarm-coordinator.json"),
            Role::SwarmCoordinator,
        ),
        (
            include_str!("../access/fixtures/agent-role-swarm-member.json"),
            Role::SwarmMember,
        ),
    ];
    for (text, role) in placed {
        assert_eq!(serde_json::from_str::<Placed>(text).unwrap().role, role);
    }
    let later: Placed =
        serde_json::from_str(r#"{"name":"a","role":"auditor","superior":null}"#).unwrap();
    assert_eq!(later.role, Role::Unknown);
}

#[test]
fn a_team_tells_all_who_are_in_it_by_their_place() {
    use crate::profiles::access::TargetScope;
    let read = |scope| serde_json::from_value::<TargetScope>(scope).unwrap();
    // The members of a few swarms are more than any other list of names has.
    let names: Vec<String> = (0..80).map(|n| format!("agent-{n}")).collect();
    let team = read(json!({"kind": "team", "agents": names, "placed": names[1..]}));
    assert_eq!((&team.agents, &team.placed[..]), (&names, &names[1..]));
    // An older Core doesn't tell, and what can't be read is nobody.
    for scope in [
        json!({"kind": "team", "agents": ["a"]}),
        json!({"kind": "team", "agents": ["a"], "placed": "a"}),
        json!({"kind": "team", "agents": ["a"], "placed": null}),
    ] {
        let team = read(scope);
        assert_eq!((team.agents, team.placed), (vec!["a".to_owned()], vec![]));
    }
}

#[test]
fn access_mutations_validate_inputs_and_surface_refusal_stale_and_incomplete_records() {
    use crate::profiles::access::{AgentAccess, AuthorityReason, BulkEdit, BulkRevoke, Failure};

    let mut caps = serde_json::Map::new();
    for cap in Capability::ALL {
        caps.insert(cap.key().into(), json!(false));
    }
    let record = |rev: u64, mode: &str| {
        json!({
            "schema_version": 2,
            "name": "worker",
            "revision": rev,
            "mode": mode,
            "unsandboxed_skip_prompts": false,
            "execution_access": {
                "grants": [],
                "reach": { "kind": "repositories", "items": [] }
            },
            "target_scope": { "kind": "team", "agents": ["helper"] },
            "capabilities": caps,
        })
    };

    // Completeness & writability: valid schema_version 2 record is writable;
    // missing required fields, unknown schema_version, or mark_incomplete() disables writing.
    let mut good: AgentAccess = serde_json::from_value(record(2, "sandboxed")).unwrap();
    assert!(good.complete());
    assert!(good.writable());
    good.mark_incomplete();
    assert!(!good.complete());
    assert!(!good.writable());

    let mut future_schema = record(2, "sandboxed");
    future_schema["schema_version"] = json!(99);
    let future: AgentAccess = serde_json::from_value(future_schema).unwrap();
    assert!(!future.writable());

    let incomplete: AgentAccess = serde_json::from_value(json!({"name": "worker"})).unwrap();
    assert!(!incomplete.complete());
    assert!(!incomplete.writable());

    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, record(3, "sandboxed")),
            (200, record(4, "sandboxed")),
            (200, record(5, "sandboxed")),
            (200, record(7, "sandboxed")),
            (
                200,
                json!({"access": record(8, "sandboxed"), "revocation": {"status": "done"}}),
            ),
            (
                200,
                json!({"compatible": true, "reasons": [], "native_session_resets": false, "running": false, "unsandboxed_skip_prompts_cleared": false}),
            ),
            (
                200,
                json!({"access": record(10, "unsandboxed"), "native_session_resets": true}),
            ),
            (
                200,
                json!({"access": record(11, "unsandboxed"), "warning": "risky"}),
            ),
            (
                200,
                json!({"results": [{"agent": "worker", "ok": true, "access": record(12, "unsandboxed")}]}),
            ),
            (
                200,
                json!({"role": "coordinator", "target_scope": {"kind": "team"}, "capabilities": {"folders": true}}),
            ),
            (
                200,
                json!({"name": "worker", "role": "coordinator", "superior": "lead"}),
            ),
            // 403 structured refusal with AuthorityReason.
            (
                403,
                json!({"detail": {"code": "outside_authority", "message": "Owner only.", "reason": "root_owner_only", "capability": "machines"}}),
            ),
            // 409 stale_revision returning current_access.
            (
                409,
                json!({"detail": {"code": "stale_revision", "message": "Changed.", "current_access": record(20, "sandboxed")}}),
            ),
            // 500 without message falls back to Connection(Refused(500)).
            (500, json!({})),
        ],
    );

    let c = profile.connect().unwrap();

    // Client-side validation rejects invalid names, unknown enums, empty revoke ID, and unreadable grants without hitting the wire.
    assert_eq!(
        c.set_scope_kind(&chosen("worker"), ScopeKind::Unknown),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        c.add_scope_agent(&chosen("worker"), &chosen("../bad")),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        c.grant(&chosen("worker"), &Grant::Unknown),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        c.bulk_edit(&BulkEdit {
            agents: vec![chosen("worker")],
            add_grants: vec![Grant::Unknown],
            ..BulkEdit::default()
        }),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        c.grant(
            &chosen("worker"),
            &Grant::Folder {
                entry: Entry::Folder,
                machine: None,
                machine_name: None,
                path: "/tmp".into(),
                access: Access::Unknown,
                external_read_only: false,
            }
        ),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        c.revoke("worker", ""),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        c.set_mode(&chosen("worker"), Mode::Unknown),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(c.role_defaults(Role::Unknown), Err(Error::Invalid));
    assert_eq!(
        c.place(&chosen("worker"), Role::Unknown, None),
        Err(Failure::Connection(Error::Invalid))
    );

    // Every valid mutation sends the expected route/payload and decodes its reply.
    c.set_capability(&chosen("worker"), Capability::Folders, true)
        .unwrap();
    c.set_scope_kind(&chosen("worker"), ScopeKind::Team)
        .unwrap();
    c.add_scope_agent(&chosen("worker"), &chosen("helper"))
        .unwrap();
    c.grant(
        &chosen("worker"),
        &Grant::Repository {
            repo: "org/repo".into(),
            access: RepositoryAccess::Read,
        },
    )
    .unwrap();
    assert_eq!(c.revoke("worker", "g-1").unwrap().access.revision, 8);
    assert!(
        c.mode_preflight("worker", Mode::Unsandboxed)
            .unwrap()
            .compatible
    );
    assert!(
        c.set_mode(&chosen("worker"), Mode::Unsandboxed)
            .unwrap()
            .native_session_resets
    );
    assert_eq!(
        c.set_skip_prompts(&chosen("worker"), true)
            .unwrap()
            .warning
            .as_deref(),
        Some("risky")
    );
    let bulk = c
        .bulk_edit(&BulkEdit {
            agents: vec![chosen("worker")],
            revoke: vec![BulkRevoke::All {
                grant_kind: Some("docker".into()),
            }],
            ..BulkEdit::default()
        })
        .unwrap();
    assert_eq!(bulk.len(), 1);
    assert!(bulk[0].ok);
    assert_eq!(
        c.role_defaults(Role::Coordinator).unwrap().target_scope,
        ScopeKind::Team
    );
    assert_eq!(
        c.place(&chosen("worker"), Role::Coordinator, Some(&chosen("lead")))
            .unwrap()
            .role,
        Role::Coordinator
    );

    // Refusal, stale_revision, and bare server error mapping.
    match c
        .set_capability(&chosen("worker"), Capability::Machines, true)
        .unwrap_err()
    {
        Failure::Refused(refusal) => {
            assert_eq!(refusal.code, "outside_authority");
            assert_eq!(refusal.reason, Some(AuthorityReason::RootOwnerOnly));
            assert_eq!(refusal.capability.as_deref(), Some("machines"));
        }
        other => panic!("expected refused, got {other:?}"),
    }
    match c
        .set_capability(&chosen("worker"), Capability::Folders, false)
        .unwrap_err()
    {
        Failure::Stale(current) => assert_eq!(current.revision, 20),
        other => panic!("expected stale, got {other:?}"),
    }
    assert_eq!(
        c.set_capability(&chosen("worker"), Capability::Folders, false)
            .unwrap_err(),
        Failure::Connection(Error::Refused(500))
    );

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 15);
    let body = |at: usize| -> Value {
        serde_json::from_str(requests[at].split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    assert!(requests[1].starts_with("put /api/agents/worker/capabilities/folders "));
    assert_eq!(body(1), json!({"enabled": true}));
    assert!(requests[2].starts_with("put /api/agents/worker/scope/kind "));
    assert_eq!(body(2), json!({"kind": "team"}));
    assert!(requests[3].starts_with("post /api/agents/worker/scope/agents "));
    assert_eq!(body(3), json!({"agent": "helper"}));
    assert!(requests[4].starts_with("post /api/agents/worker/grant "));
    assert_eq!(
        body(4),
        json!({"grant": {"kind": "repository", "repo": "org/repo", "access": "read"}})
    );
    assert!(requests[5].starts_with("delete /api/agents/worker/grants/g-1 "));
    assert!(requests[6].starts_with("get /api/agents/worker/mode/preflight?mode=unsandboxed "));
    assert!(requests[7].starts_with("put /api/agents/worker/mode "));
    assert_eq!(body(7), json!({"mode": "unsandboxed"}));
    assert!(requests[8].starts_with("put /api/agents/worker/unsandboxed-skip-prompts "));
    assert_eq!(body(8), json!({"enabled": true}));
    assert!(requests[9].starts_with("post /api/access/bulk "));
    assert_eq!(
        body(9),
        json!({"agents": ["worker"], "revoke": [{"kind": "all", "grant_kind": "docker"}]})
    );
    assert!(requests[10].starts_with("get /api/roles/coordinator/defaults "));
    assert!(requests[11].starts_with("put /api/agents/worker/place "));
    assert_eq!(body(11), json!({"role": "coordinator", "superior": "lead"}));
}

#[test]
fn preflight_missing_an_answer_fails_closed() {
    let reply = json!({"compatible": true, "reasons": [], "running": false});
    assert!(serde_json::from_value::<crate::profiles::access::Preflight>(reply).is_err());
}

/// A file outside the workspace root is granted again as Core gave it; an
/// entry this version can't read, or a file to write, is never sent.
#[test]
fn a_file_grant_is_sent_back_as_read_and_an_unknown_entry_never_is() {
    let given: Value =
        serde_json::from_str(include_str!("../access/fixtures/agent-grant-file.json")).unwrap();
    let grant: Grant = serde_json::from_value(given["grant"].clone()).unwrap();
    assert!(grant.readable());
    assert_eq!(serde_json::to_value(&grant).unwrap(), given["grant"]);
    for (field, value) in [
        ("entry", json!("socket")),
        ("entry", json!(7)),
        ("entry", Value::Null),
        ("access", json!("write")),
    ] {
        let mut changed = given["grant"].clone();
        changed[field] = value;
        let grant: Grant = serde_json::from_value(changed).unwrap();
        assert!(matches!(grant, Grant::Folder { .. }) && !grant.readable());
    }
    let mut missing = given["grant"].clone();
    missing.as_object_mut().unwrap().remove("entry");
    assert!(!serde_json::from_value::<Grant>(missing).unwrap().readable());
}

/// A record of a later schema is shown with its grants and never changed.
#[test]
fn a_later_schema_is_read_and_never_written() {
    let access: crate::profiles::access::AgentAccess = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-schema-v3.json"
    ))
    .unwrap();
    assert!(access.complete() && !access.writable());
    assert_eq!(access.execution_access.grants.len(), 4);
}

#[test]
fn cleanup_notices_are_read_dismissed_and_absent_from_a_core_without_them() {
    use crate::profiles::access::{CleanupKind, Failure};
    let mut notices: Value =
        serde_json::from_str(include_str!("../access/fixtures/cleanup-notices.json")).unwrap();
    let items = notices["items"].as_array_mut().unwrap();
    items.push(json!({"id": "n3", "kind": "old_cache", "path": "/old"}));
    items.push(json!({"kind": "old_cache"}));
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let server = serve(
        listener,
        vec![
            (200, notices),
            (404, json!({"detail": "Not Found"})),
            (204, Value::Null),
        ],
    );
    let read = connection.cleanup_notices().unwrap();
    let kinds: Vec<_> = read.iter().map(|notice| notice.kind).collect();
    assert_eq!(
        kinds,
        [
            CleanupKind::ProgramSecretsFile,
            CleanupKind::AwsAccountsFolder,
            CleanupKind::Unknown
        ]
    );
    assert_eq!(
        (&read[0].names[..], &read[0].agents[..]),
        (&["API_KEY".to_owned()][..], &["deployer".to_owned()][..])
    );
    assert_eq!(connection.cleanup_notices(), Ok(Vec::new()));
    assert_eq!(connection.dismiss_cleanup_notice(&read[0].id), Ok(()));
    assert_eq!(
        connection.dismiss_cleanup_notice(""),
        Err(Failure::Connection(Error::Invalid))
    );
    let requests = server.join().unwrap();
    assert!(
        requests
            .last()
            .unwrap()
            .starts_with("delete /api/cleanup-notices/019c0000000070008000000000000041 ")
    );
}

#[test]
fn restart_context_fixtures_decode_running_stopped_unknown_and_preserve_raw_json() {
    use crate::profiles::access::{AgentAccess, LaunchState, PendingChange};

    let running: AgentAccess = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-restart-context.json"
    ))
    .unwrap();
    assert!(running.writable());
    assert!(matches!(
        running.execution_access.grants[0].grant,
        Grant::Folder {
            entry: Entry::File,
            ..
        }
    ));
    assert_eq!(running.live_unsandboxed_skip_prompts, Some(false));
    assert_eq!(running.skip_prompts_pending_until_restart, Some(true));
    let ctx = running.restart_context.as_deref().expect("restart_context");
    assert_eq!(ctx.registration_id, "019c0000000070008000000000000101");
    assert_eq!(ctx.access_revision, Some(9));
    assert_eq!(
        ctx.launch_id.as_deref(),
        Some("019c0000000070008000000000000201")
    );
    assert_eq!(ctx.launch_state, LaunchState::Running);
    assert_eq!(ctx.revocation_pending, Some(false));
    assert_eq!(
        ctx.pending_changes,
        vec![
            PendingChange::SkipPrompts,
            PendingChange::Folder {
                grant_id: Some("019c0000000070008000000000000099".into()),
            },
            PendingChange::Account,
        ]
    );
    assert!(ctx.offers_restart_choices(&running, Some("019c0000000070008000000000000101")));
    // Mismatched registration fails validation closed.
    assert!(!ctx.offers_restart_choices(&running, Some("019c0000000070008000000000000999")));

    let stopped: AgentAccess = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-restart-stopped.json"
    ))
    .unwrap();
    assert_eq!(stopped.live_unsandboxed_skip_prompts, None);
    assert_eq!(stopped.skip_prompts_pending_until_restart, None);
    let stopped_ctx = stopped.restart_context.as_deref().expect("stopped context");
    assert_eq!(stopped_ctx.launch_state, LaunchState::Stopped);
    assert_eq!(stopped_ctx.launch_id, None);
    assert!(stopped_ctx.pending_changes.is_empty());
    assert!(!stopped_ctx.offers_restart_choices(&stopped, None));

    let unknown: AgentAccess = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-restart-unknown.json"
    ))
    .unwrap();
    assert_eq!(unknown.live_unsandboxed_skip_prompts, None);
    assert_eq!(unknown.skip_prompts_pending_until_restart, None);
    let unknown_ctx = unknown.restart_context.as_deref().expect("unknown context");
    assert_eq!(unknown_ctx.launch_state, LaunchState::Unknown);
    assert_eq!(unknown_ctx.launch_id, None);
    assert!(!unknown_ctx.offers_restart_choices(&unknown, None));

    // Unknown pending_changes kind and extra fields stay visible and survive verbatim in raw JSON.
    let mut extended: Value = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-restart-context.json"
    ))
    .unwrap();
    extended["restart_context"]["future_guard"] = json!("opaque-token");
    extended["restart_context"]["pending_changes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind": "network_policy", "policy_id": "p-7"}));
    let expected_raw = extended["restart_context"].clone();
    let parsed: AgentAccess = serde_json::from_value(extended).unwrap();
    let parsed_ctx = parsed.restart_context.as_deref().unwrap();
    assert!(
        parsed_ctx
            .pending_changes
            .contains(&PendingChange::Unknown {
                kind: "network_policy".into(),
                grant_id: None,
            })
    );
    assert_eq!(parsed_ctx.raw(), &expected_raw);

    // Missing or malformed pending_changes fails closed and never enables restart choices.
    for bad_pending in [
        None,
        Some(json!("mode")),
        Some(json!([{"kind": ""}])),
        Some(json!([42])),
    ] {
        let mut malformed: Value = serde_json::from_str(include_str!(
            "../access/fixtures/agent-access-restart-context.json"
        ))
        .unwrap();
        match bad_pending {
            None => {
                malformed["restart_context"]
                    .as_object_mut()
                    .unwrap()
                    .remove("pending_changes");
            }
            Some(val) => malformed["restart_context"]["pending_changes"] = val,
        }
        let parsed: AgentAccess = serde_json::from_value(malformed).unwrap();
        let bad_ctx = parsed.restart_context.as_deref().unwrap();
        assert!(!bad_ctx.is_valid_for(&parsed, Some("019c0000000070008000000000000101")));
        assert!(!bad_ctx.offers_restart_choices(&parsed, Some("019c0000000070008000000000000101")));
    }

    // Invalid known guard fields (runtime, mode, next_account_id, launch_id) fail closed.
    for (field, bad_val) in [
        ("runtime", json!("")),
        ("mode", json!("mystery")),
        ("next_account_id", json!(123)),
        ("launch_id", Value::Null),
    ] {
        let mut malformed: Value = serde_json::from_str(include_str!(
            "../access/fixtures/agent-access-restart-context.json"
        ))
        .unwrap();
        malformed["restart_context"][field] = bad_val;
        let parsed: AgentAccess = serde_json::from_value(malformed).unwrap();
        let bad_ctx = parsed.restart_context.as_deref().unwrap();
        assert!(!bad_ctx.has_valid_guard(), "field {field} must fail guard");
        assert!(!bad_ctx.offers_restart_choices(&parsed, Some("019c0000000070008000000000000101")));
    }

    // Mode switch pending (live_mode sandboxed, top-level + context mode unsandboxed)
    // is valid and permits guarded restart.
    let mut mode_pending: Value = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-restart-context.json"
    ))
    .unwrap();
    mode_pending["live_mode"] = json!("sandboxed");
    mode_pending["mode"] = json!("unsandboxed");
    mode_pending["mode_pending_until_restart"] = json!(true);
    mode_pending["restart_context"]["mode"] = json!("unsandboxed");
    mode_pending["restart_context"]["pending_changes"] = json!([{"kind": "mode"}]);
    let mode_access: AgentAccess = serde_json::from_value(mode_pending).unwrap();
    assert_eq!(mode_access.live_mode, Some(Mode::Sandboxed));
    assert_eq!(mode_access.mode, Mode::Unsandboxed);
    assert_eq!(mode_access.mode_pending_until_restart, Some(true));
    assert!(
        mode_access
            .restart_context
            .as_deref()
            .unwrap()
            .offers_restart_choices(&mode_access, Some("019c0000000070008000000000000101"))
    );
}

#[test]
fn guarded_restart_sends_exact_context_handles_stale_409_422_and_lost_reply_without_fallback() {
    use crate::profiles::access::{
        AgentAccess, RESTART_REASON_MAX_CHARS, RestartFailure, valid_restart_reason,
    };
    use crate::profiles::runtime_accounts::RestartStatus;
    use crate::transport::tests::served_connection;
    use crate::views::tests::serve_requests;

    let access_val: Value = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-restart-context.json"
    ))
    .unwrap();
    let access: AgentAccess = serde_json::from_value(access_val.clone()).unwrap();

    // Separate guarded-request fixture (pairing it with the access fixture is the stale case).
    let guarded_req_fixture: Value = serde_json::from_str(include_str!(
        "../access/fixtures/agent-restart-guarded-request.json"
    ))
    .unwrap();
    let mut guarded_access_val = access_val.clone();
    guarded_access_val["restart_context"] = guarded_req_fixture["expected_restart_context"].clone();
    let guarded_access: AgentAccess = serde_json::from_value(guarded_access_val).unwrap();
    let fixture_reason = guarded_req_fixture["reason"].as_str().unwrap();

    let recovery_body = include_str!("../access/fixtures/agent-restart-guarded-recovery.json");
    let stale_body = include_str!("../access/fixtures/error-restart-stale-context.json");

    // Reason bounds: 1..=500 characters, including multi-byte UTF-8 characters.
    assert!(valid_restart_reason("").is_err());
    assert!(valid_restart_reason("   ").is_err());
    assert!(valid_restart_reason(&"a".repeat(RESTART_REASON_MAX_CHARS)).is_ok());
    assert!(valid_restart_reason(&"a".repeat(RESTART_REASON_MAX_CHARS + 1)).is_err());
    assert!(valid_restart_reason(&"é".repeat(RESTART_REASON_MAX_CHARS)).is_ok());
    assert!(valid_restart_reason(&"é".repeat(RESTART_REASON_MAX_CHARS + 1)).is_err());

    // Extended context with unknown kind + extra field must be sent verbatim.
    let mut extra_val = access_val.clone();
    extra_val["restart_context"]["extra_guard"] = json!(true);
    extra_val["restart_context"]["pending_changes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind": "future_kind", "detail": 7}));
    let extra_expected = extra_val["restart_context"].clone();
    let extra_access: AgentAccess = serde_json::from_value(extra_val).unwrap();

    let (_dir, c, listener) = served_connection();
    let server = serve_requests(
        listener,
        vec![
            // 1. Accepted guarded restart returning job fixture.
            (200, recovery_body.to_owned()),
            // 2. Stale context (409 stale_restart_context).
            (409, stale_body.to_owned()),
            // 3. 422 refusal — no fallback to unguarded restart.
            (
                422,
                json!({"detail": {"code": "invalid_request", "message": "reason must be 1..500 chars"}})
                    .to_string(),
            ),
            // 4. 200 without job id -> Unknown (never adopt history).
            (
                200,
                json!({"session": "ops", "status": "pending"}).to_string(),
            ),
            // 5. 500 -> Unknown (never resend).
            (500, "{}".into()),
            // 6. Extended unknown kind + extra field sent verbatim.
            (200, recovery_body.to_owned()),
        ],
    );

    // Client-side checks reject empty/too-long reason and revocation_pending before I/O.
    assert!(matches!(
        c.restart_with_context(&guarded_access, "   "),
        Err(RestartFailure::Refused(_))
    ));
    assert!(matches!(
        c.restart_with_context(&guarded_access, &"é".repeat(501)),
        Err(RestartFailure::Refused(_))
    ));
    let mut revoking_val = access_val.clone();
    revoking_val["restart_context"]["revocation_pending"] = json!(true);
    let revoking: AgentAccess = serde_json::from_value(revoking_val).unwrap();
    assert!(matches!(
        c.restart_with_context(&revoking, "reason"),
        Err(RestartFailure::Refused(_))
    ));

    // 1. Accepted job matches recovery fixture.
    let job = c
        .restart_with_context(&guarded_access, fixture_reason)
        .unwrap();
    assert_eq!(job.id, 12);
    assert_eq!(job.session, "ops");
    assert_eq!(job.status, Some(RestartStatus::Pending));
    assert_eq!(job.phase.as_deref(), Some("stopping"));

    // 2. Pairing access fixture with stale 409 surfaces StaleRestartContext.
    assert!(matches!(
        c.restart_with_context(&access, "Apply pending changes"),
        Err(RestartFailure::StaleRestartContext(r)) if r.code == "stale_restart_context"
    ));

    // 3. 422 stays Refused with no second/fallback request.
    assert!(matches!(
        c.restart_with_context(&access, "Apply pending changes"),
        Err(RestartFailure::Refused(r)) if r.message.contains("1..500")
    ));

    // 4. 200 missing job id returns Unknown.
    assert!(matches!(
        c.restart_with_context(&access, "Apply pending changes"),
        Err(RestartFailure::Unknown(Error::Invalid))
    ));

    // 5. 500 returns Unknown.
    assert!(matches!(
        c.restart_with_context(&access, "Apply pending changes"),
        Err(RestartFailure::Unknown(Error::Refused(500)))
    ));

    // 6. Extra fields & unknown pending_changes kind preserved verbatim on wire.
    c.restart_with_context(&extra_access, "Apply all pending")
        .unwrap();

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 6);
    assert_eq!(requests[0].0, "POST /api/agents/ops/restart HTTP/1.1");
    let body0: Value = serde_json::from_slice(&requests[0].2).unwrap();
    assert_eq!(body0, guarded_req_fixture);
    // Guarded access restart uses expected_restart_context only, never legacy account expected_* fields.
    assert!(body0.get("expected_account_id").is_none());
    assert!(body0.get("expected_runtime").is_none());
    assert!(body0.get("expected_mode").is_none());
    let body5: Value = serde_json::from_slice(&requests[5].2).unwrap();
    assert_eq!(body5["expected_restart_context"], extra_expected);
    assert_eq!(body5["resume"], json!(false));
    assert_eq!(body5["start"], json!(true));
}

#[test]
fn guarded_restart_posts_unchanged_context_only_for_ssh_revocation() {
    use crate::profiles::access::{AgentAccess, RestartFailure};
    let mut record: Value = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-restart-context.json"
    ))
    .unwrap();
    let context = &mut record["restart_context"];
    context["revocation_pending"] = json!(true);
    context["pending_changes"] = json!([]);
    context["future_field"] = json!({"keep": true});
    let expected = context.clone();
    let mut access: AgentAccess = serde_json::from_value(record).unwrap();
    let ssh: AgentAccess =
        serde_json::from_str(include_str!("../access/fixtures/agent-access-ssh.json")).unwrap();
    let commands: AgentAccess = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-commands.json"
    ))
    .unwrap();
    let (_dir, c, listener) = crate::transport::tests::served_connection();
    let server = crate::views::tests::serve_requests(
        listener,
        vec![(
            200,
            include_str!("../access/fixtures/agent-restart-guarded-recovery.json").into(),
        )],
    );
    let restart = |record: &AgentAccess| c.restart_with_context(record, "Finish revocation");
    assert!(matches!(restart(&access), Err(RestartFailure::Refused(_))));
    access
        .execution_access
        .grants
        .extend(ssh.execution_access.grants);
    for mut blocking in [
        access.execution_access.grants[0].clone(),
        commands.execution_access.grants[0].clone(),
    ] {
        blocking.status = GrantStatus::RevocationPending;
        let mut mixed = access.clone();
        mixed.execution_access.grants.push(blocking);
        assert!(matches!(restart(&mixed), Err(RestartFailure::Refused(_))));
    }
    restart(&access).unwrap();
    let requests = server.join().unwrap();
    assert_eq!(requests[0].0, "POST /api/agents/ops/restart HTTP/1.1");
    let body: Value = serde_json::from_slice(&requests[0].2).unwrap();
    assert_eq!(body["expected_restart_context"], expected);
}

#[test]
fn extras_are_read_each_on_its_own_and_never_make_a_record_incomplete() {
    use crate::profiles::access::{
        AgentAccess, Extra, ExtraControl, ExtraState, LaunchState, PendingChange,
    };

    let text = include_str!("../access/fixtures/agent-access-extras-controls.json");
    let controls: AgentAccess = serde_json::from_str(text).unwrap();
    assert!(controls.writable());
    let read = |access: &AgentAccess| {
        access
            .extras
            .iter()
            .map(|(extra, state)| (*extra, state.enabled, state.live, state.control))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        read(&controls),
        [
            (
                Extra::HostedConnectors,
                true,
                Some(false),
                ExtraControl::Enforced
            ),
            (
                Extra::SyncedSkills,
                true,
                Some(false),
                ExtraControl::Partial
            ),
            (Extra::BuiltinSkills, false, None, ExtraControl::Unsupported),
            (Extra::PluginTools, false, None, ExtraControl::Unverified),
        ]
    );
    assert_eq!(
        controls.extras[&Extra::PluginTools].note.as_deref(),
        Some("Enforcement for this CLI version has not been verified on this machine.")
    );
    assert_eq!(
        controls.restart_context.as_deref().unwrap().pending_changes,
        [
            PendingChange::RuntimeExtra(Extra::HostedConnectors),
            PendingChange::DevelopmentAccess,
        ]
    );

    let default: AgentAccess = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-extras-default.json"
    ))
    .unwrap();
    assert_eq!(default.extras.len(), 4);
    assert!(default.extras.values().all(|state| *state
        == ExtraState {
            enabled: false,
            live: Some(false),
            control: ExtraControl::Enforced,
            note: None,
        }));
    let absent: AgentAccess = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-extras-not-present.json"
    ))
    .unwrap();
    assert_eq!(
        absent.extras[&Extra::HostedConnectors].control,
        ExtraControl::NotPresent
    );
    let offline: AgentAccess = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-machine-offline.json"
    ))
    .unwrap();
    assert!(
        offline
            .extras
            .values()
            .all(|state| state.control == ExtraControl::Unverified && state.live.is_none())
    );
    assert_eq!(
        offline.restart_context.as_deref().unwrap().launch_state,
        LaunchState::Stopped
    );

    // A category missing or unreadable is not known, and the others are.
    let mut partly: Value = serde_json::from_str(text).unwrap();
    partly["extras"]
        .as_object_mut()
        .unwrap()
        .remove("hosted_connectors");
    partly["extras"]["synced_skills"]["enabled"] = json!("yes");
    partly["extras"]["builtin_skills"]["control"] = json!("advisory");
    partly["restart_context"]["pending_changes"] =
        json!([{"kind": "runtime_extra", "category": "themes"}]);
    let partly: AgentAccess = serde_json::from_value(partly).unwrap();
    assert!(partly.writable());
    assert_eq!(
        read(&partly),
        [
            (Extra::BuiltinSkills, false, None, ExtraControl::Unknown),
            (Extra::PluginTools, false, None, ExtraControl::Unverified),
        ]
    );
    assert_eq!(
        partly.restart_context.as_deref().unwrap().pending_changes,
        [PendingChange::Unknown {
            kind: "runtime_extra".into(),
            grant_id: None,
        }]
    );

    for extras in [None, Some(json!(null)), Some(json!([true]))] {
        let mut record: Value = serde_json::from_str(text).unwrap();
        match extras {
            Some(extras) => record["extras"] = extras,
            None => drop(record.as_object_mut().unwrap().remove("extras")),
        }
        let record: AgentAccess = serde_json::from_value(record).unwrap();
        assert!(record.writable() && record.extras.is_empty());
    }
}

#[test]
fn changing_an_extra_puts_its_category_alone_and_keeps_the_refusal() {
    use crate::profiles::access::{AuthorityReason, Extra, Failure};

    let set: Value = serde_json::from_str(include_str!(
        "../access/fixtures/agent-runtime-extra-set.json"
    ))
    .unwrap();
    let reply: Value = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-extras-controls.json"
    ))
    .unwrap();
    let refused: Value = serde_json::from_str(include_str!(
        "../access/fixtures/error-outside-authority-runtime-extra.json"
    ))
    .unwrap();
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let server = serve(
        listener,
        vec![(200, identity), (200, reply), (403, refused)],
    );
    let c = profile.connect().unwrap();
    let changed = c
        .set_runtime_extra(&chosen("builder"), Extra::HostedConnectors, true)
        .unwrap();
    assert_eq!(changed.revision, 6);
    assert!(changed.extras[&Extra::HostedConnectors].enabled);
    match c
        .set_runtime_extra(&chosen("builder"), Extra::PluginTools, true)
        .unwrap_err()
    {
        Failure::Refused(refusal) => {
            assert_eq!(refusal.reason, Some(AuthorityReason::RootOwnerOnly));
            assert_eq!(
                refusal.message,
                "enabling runtime extras is reserved to the root owner"
            );
        }
        other => panic!("expected refused, got {other:?}"),
    }

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    for (request, category) in requests[1..]
        .iter()
        .zip(["hosted_connectors", "plugin_tools"])
    {
        assert!(request.starts_with(&format!("put /api/agents/builder/extras/{category} ")));
        let body: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body, set);
    }
}

#[test]
fn development_access_changes_only_the_saved_choice_and_preserves_the_restart_guard() {
    use crate::profiles::access::Failure;

    let read = |text| serde_json::from_str::<Value>(text).unwrap();
    let off = read(include_str!(
        "../access/fixtures/agent-access-extras-default.json"
    ));
    let pending = read(include_str!(
        "../access/fixtures/agent-access-extras-controls.json"
    ));
    let on = read(include_str!(
        "../access/fixtures/agent-access-development-on.json"
    ));
    let unavailable = read(include_str!(
        "../access/fixtures/agent-access-development-unavailable.json"
    ));
    let owner = read(include_str!(
        "../access/fixtures/error-outside-authority-development-access.json"
    ));
    let mode = read(include_str!(
        "../access/fixtures/error-development-access-unsandboxed.json"
    ));
    let mut job = read(include_str!(
        "../access/fixtures/agent-restart-guarded-recovery.json"
    ));
    job["session"] = json!("builder");
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, mut identity) = profile_at(dir.path(), &socket);
    identity["capabilities"] = json!(["development_access_v1"]);
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, off),
            (403, owner.clone()),
            (200, pending.clone()),
            (200, job),
            (200, on),
            (200, unavailable),
            (422, mode.clone()),
        ],
    );
    let c = profile.connect().unwrap();
    assert!(!c.runtime_extras_listed());
    let read_state = |name| c.agent_access(name).unwrap().development_access.unwrap();
    let saved = read_state("builder");
    assert!(!saved.enabled && saved.available && saved.live == Some(false));
    let refusal = |name| match c.set_development_access(&chosen(name), true).unwrap_err() {
        Failure::Refused(reason) => reason.message,
        other => panic!("expected a refusal, got {other:?}"),
    };
    assert_eq!(refusal("builder"), owner["detail"]["message"]);
    let changed = c.set_development_access(&chosen("builder"), true).unwrap();
    let state = changed.development_access.as_ref().unwrap();
    assert!(state.enabled && state.live == Some(false));
    assert_eq!(state.read_only, saved.read_only);
    assert!(state.writable.is_empty());
    c.restart_with_context(&changed, "Apply development access")
        .unwrap();
    assert_eq!(read_state("builder").live, Some(true));
    let native = read_state("ops");
    assert!(!native.available && native.live.is_none());
    assert_eq!(refusal("ops"), mode["detail"]["message"]);

    let requests = server.join().unwrap();
    let body = |index: usize| read(requests[index].split_once("\r\n\r\n").unwrap().1);
    assert!(requests[3].starts_with("put /api/agents/builder/development-access "));
    assert_eq!(
        body(3),
        read(include_str!(
            "../access/fixtures/agent-development-access-set.json"
        ))
    );
    assert_eq!(
        body(4)["expected_restart_context"],
        pending["restart_context"]
    );
}

#[test]
fn an_older_service_receives_no_development_access_write() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, mut identity) = profile_at(dir.path(), &socket);
    identity["capabilities"] = json!(["runtime_extras_v1"]);
    let server = serve(listener, vec![(200, identity)]);
    let c = profile.connect().unwrap();
    assert!(matches!(
        c.set_development_access(&chosen("worker"), true),
        Err(crate::profiles::access::Failure::Connection(
            Error::Unsupported
        ))
    ));
    assert_eq!(server.join().unwrap().len(), 1);
}
