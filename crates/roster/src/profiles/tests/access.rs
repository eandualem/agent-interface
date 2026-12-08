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
    // Every role Backbone places an agent in, as its placing reply says it.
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
