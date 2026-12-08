use super::*;
use crate::profiles::access::{Access, Grant, Mode, Reach, Reached, Role, Source};

fn fixture(name: &str) -> Value {
    let text = match name {
        "agents" => include_str!("../access/fixtures/agents.json"),
        "swarms" => include_str!("../access/fixtures/swarms.json"),
        "requests-pending" => include_str!("../access/fixtures/requests-pending.json"),
        "requests-all" => include_str!("../access/fixtures/requests-all.json"),
        "agent-access" => include_str!("../access/fixtures/agent-access.json"),
        "agent-placed" => include_str!("../access/fixtures/agent-placed.json"),
        "request-approved" => include_str!("../access/fixtures/request-approved.json"),
        "refusal-outside-authority" => {
            include_str!("../access/fixtures/refusal-outside-authority.json")
        }
        "refusal-not-found" => include_str!("../access/fixtures/refusal-not-found.json"),
        "refusal-conflict" => include_str!("../access/fixtures/refusal-conflict.json"),
        "refusal-invalid" => include_str!("../access/fixtures/refusal-invalid.json"),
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
    // Configured agents without a role are kept; one Backbone does not manage is left out.
    let names: Vec<_> = overview.agents.iter().map(|a| a.name.as_str()).collect();
    assert!(names.contains(&"scratch") && !names.contains(&"stray"));
    assert_eq!(names.len(), 11);
    let scratch = overview
        .agents
        .iter()
        .find(|a| a.name == "scratch")
        .unwrap();
    assert_eq!(scratch.role, None);
    let lead = &overview.agents[0];
    assert_eq!(
        (lead.role, lead.superior.as_deref()),
        (Some(Role::Orchestrator), None)
    );
    assert_eq!(
        lead.reach,
        Reach::Profile {
            items: vec![Reached {
                repo: "example/platform".into(),
                access: Access::Write,
                source: Source::Grant,
            }]
        }
    );
    assert_eq!(lead.ceiling.len(), 2);
    let site = overview
        .agents
        .iter()
        .find(|a| a.name == "docs-site")
        .unwrap();
    assert_eq!(site.mode, Mode::Unsandboxed);
    assert_eq!(site.superior.as_deref(), Some("outreach"));
    assert!(matches!(
        &site.grants[..],
        [
            Grant::Folder { access: Access::Write, .. },
            Grant::SecretVariable { name, .. },
            Grant::SecretFile { machine_name: None, .. },
            Grant::Browser { .. },
            Grant::Docker { .. },
            // A kind this version does not know.
            Grant::Unknown,
        ] if name == "SITE_API_KEY"
    ));
    let member = overview
        .agents
        .iter()
        .find(|a| a.name == "app-squad-coder")
        .unwrap();
    assert_eq!(member.role, Some(Role::SwarmMember));
    assert_eq!(overview.swarms[0].name, "app-squad");
    assert_eq!(overview.swarms[0].initiator, "builder");
    assert_eq!(overview.swarms[0].members.len(), 3);
}
