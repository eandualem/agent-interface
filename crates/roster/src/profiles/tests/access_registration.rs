//! Access through a machine whose advertised capabilities differ from the home's.
use super::*;
use crate::profiles::{
    access::{AgentAccess, Capability, Chosen, Extra, Grant, Mode, Role, ScopeKind},
    github_identity,
};

#[test]
fn the_home_checks_the_registration_on_each_access_route() {
    let (_dir, c, listener) = crate::transport::tests::served_connection_with(
        false,
        Some(&["development_access_v1", "swarm_access_v1"]),
    );
    let home = json!({
        "profile_id":c.identity().profile_id, "machine":{"id":"remote","name":"home"},
        "capabilities":["agent_access_registration_v1"]
    });
    let routes = [
        ("PUT", "capabilities/docker"),
        ("PUT", "scope/kind"),
        ("POST", "scope/agents"),
        ("DELETE", "scope/agents/helper"),
        ("POST", "grant"),
        ("PUT", "extras/plugin_tools"),
        ("PUT", "development-access"),
        ("PUT", "swarm-access"),
        ("PUT", "mode"),
        ("PUT", "unsandboxed-skip-prompts"),
        ("PUT", "place"),
        ("PUT", "place"),
        ("PUT", "github-identity"),
        ("DELETE", "github-identity"),
    ];
    let refused = (
        403,
        json!({"detail":{"code":"outside_authority","message":"Owner only."}}).to_string(),
    );
    let mut replies = Vec::new();
    for _ in routes {
        replies.push((200, home.to_string()));
        replies.push(refused.clone());
    }
    replies.push(refused);
    let server = crate::views::tests::serve_requests(listener, replies);
    let agent = Chosen {
        name: "worker".into(),
        registration_id: Some("reg-worker".into()),
    };
    let helper = Chosen {
        name: "helper".into(),
        registration_id: Some("reg-helper".into()),
    };
    let record: AgentAccess = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-swarm-access.json"
    ))
    .unwrap();
    c.set_capability(&agent, Capability::Docker, true)
        .unwrap_err();
    c.set_scope_kind(&agent, ScopeKind::Team).unwrap_err();
    c.add_scope_agent(&agent, &helper).unwrap_err();
    c.remove_scope_agent(&agent, &helper).unwrap_err();
    c.grant(
        &agent,
        &Grant::Docker {
            machine: None,
            machine_name: None,
        },
    )
    .unwrap_err();
    c.set_runtime_extra(&agent, Extra::PluginTools, true)
        .unwrap_err();
    c.set_development_access(&agent, true).unwrap_err();
    c.set_swarm_access(&agent, record.swarm_access.as_deref().unwrap())
        .unwrap_err();
    c.set_mode(&agent, Mode::Sandboxed).unwrap_err();
    c.set_skip_prompts(&agent, false).unwrap_err();
    c.place(&agent, Role::Main, Some(&helper)).unwrap_err();
    c.place(&agent, Role::Main, None).unwrap_err();
    c.set_agent_github(&agent, Some(github_identity::Mode::Bot))
        .unwrap_err();
    c.set_agent_github(&agent, None).unwrap_err();
    c.revoke("worker", "grant-id").unwrap_err();

    let mut sent = server.join().unwrap();
    assert!(
        sent.pop()
            .unwrap()
            .0
            .starts_with("DELETE /api/agents/worker/grants/grant-id ")
    );
    for ((method, action), pair) in routes.into_iter().zip(sent.as_chunks::<2>().0) {
        assert!(pair[0].0.starts_with("GET /api/profile/home "));
        let (line, _, bytes) = &pair[1];
        let target = if action == "scope/agents/helper" {
            "&expected_target_registration_id=reg-helper"
        } else {
            ""
        };
        assert!(
            line.starts_with(&format!(
                "{method} /api/agents/worker/{action}?expected_registration_id=reg-worker{target} "
            )),
            "{line}"
        );
        if method == "DELETE" {
            assert!(bytes.is_empty());
            continue;
        }
        let body: Value = serde_json::from_slice(bytes).unwrap();
        if action == "swarm-access" {
            assert_eq!(body["expected_revision"], record.revision);
        }
        if action == "scope/agents" || body["superior"] == "helper" {
            assert_eq!(
                body["expected_registration_ids"],
                json!({"helper":"reg-helper"})
            );
        } else {
            assert!(body.get("expected_registration_ids").is_none(), "{body}");
        }
    }
}
