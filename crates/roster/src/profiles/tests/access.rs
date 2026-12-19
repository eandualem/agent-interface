use super::*;
use crate::profiles::access::{
    Access, Capability, Grant, GrantStatus, Mode, Placed, Reach, Reached, RepositoryAccess, Role,
    ScopeKind, Source,
};

fn fixture(name: &str) -> Value {
    let text = match name {
        "agents" => include_str!("../access/fixtures/agents.json"),
        "swarms" => include_str!("../access/fixtures/swarms.json"),
        _ => unreachable!("no fixture {name}"),
    };
    serde_json::from_str(text).unwrap()
}

#[test]
fn the_overview_lists_registered_agents_with_their_place_access_and_swarms() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, fixture("agents")),
            (200, fixture("swarms")),
        ],
    );
    let overview = profile.connect().unwrap().access_overview().unwrap();
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("get /api/agents "));
    assert!(requests[2].starts_with("get /api/swarms "));
    let names: Vec<_> = overview.agents.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["worker", "reviewer"]);
    let worker = &overview.agents[0];
    assert_eq!(
        (worker.role, worker.superior.as_deref()),
        (Some(Role::Coordinator), Some("lead"))
    );
    let access = &worker.access;
    assert!(access.writable());
    assert_eq!((access.schema_version, access.revision), (1, 1));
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
    assert_eq!(overview.swarms[0].name, "app-squad");
    assert_eq!(overview.swarms[0].initiator, "builder");
    assert_eq!(overview.swarms[0].members.len(), 3);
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
    assert_eq!(Role::ALL.to_vec(), placed.map(|(_, role)| role).to_vec());
    let later: Placed =
        serde_json::from_str(r#"{"name":"a","role":"auditor","superior":null}"#).unwrap();
    assert_eq!(later.role, Role::Unknown);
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
            "schema_version": 1,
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

    // Completeness & writability: valid schema_version 1 record is writable;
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
        c.set_scope_kind("worker", ScopeKind::Unknown),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        c.add_scope_agent("worker", "../bad"),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        c.grant("worker", &Grant::Unknown),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        c.grant(
            "worker",
            &Grant::Folder {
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
        c.set_mode("worker", Mode::Unknown),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(c.role_defaults(Role::Unknown), Err(Error::Invalid));
    assert_eq!(
        c.place("worker", Role::Unknown, None),
        Err(Failure::Connection(Error::Invalid))
    );

    // Every valid mutation sends the expected route/payload and decodes its reply.
    c.set_capability("worker", Capability::Folders, true)
        .unwrap();
    c.set_scope_kind("worker", ScopeKind::Team).unwrap();
    c.add_scope_agent("worker", "helper").unwrap();
    c.grant(
        "worker",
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
        c.set_mode("worker", Mode::Unsandboxed)
            .unwrap()
            .native_session_resets
    );
    assert_eq!(
        c.set_skip_prompts("worker", true)
            .unwrap()
            .warning
            .as_deref(),
        Some("risky")
    );
    let bulk = c
        .bulk_edit(&BulkEdit {
            agents: vec!["worker".into()],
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
        c.place("worker", Role::Coordinator, Some("lead"))
            .unwrap()
            .role,
        Role::Coordinator
    );

    // Refusal, stale_revision, and bare server error mapping.
    match c
        .set_capability("worker", Capability::Machines, true)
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
        .set_capability("worker", Capability::Folders, false)
        .unwrap_err()
    {
        Failure::Stale(current) => assert_eq!(current.revision, 20),
        other => panic!("expected stale, got {other:?}"),
    }
    assert_eq!(
        c.set_capability("worker", Capability::Folders, false)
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

/// A secret file outside the workspace root is granted again as Core gave
/// it; Core leaves the flag out for any other, and so does the app.
#[test]
fn a_secret_file_keeps_whether_it_is_outside_the_workspace_root() {
    for sent in [
        json!({"kind": "secret_file", "path": "/etc/key.pem", "external_read_only": true}),
        json!({"kind": "secret_file", "path": "/work/key.pem"}),
    ] {
        let grant: Grant = serde_json::from_value(sent.clone()).unwrap();
        assert_eq!(serde_json::to_value(&grant).unwrap(), sent);
    }
}
