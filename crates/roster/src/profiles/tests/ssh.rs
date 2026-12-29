use super::*;
use crate::profiles::{
    access::{BulkEdit, Failure as AccessFailure, Grant, GrantStatus},
    ssh::{AgentState, Destination, Failure, KnownHost, Reason, Request},
};

macro_rules! fixture {
    ($name:literal) => {
        serde_json::from_str::<Value>(include_str!(concat!("../ssh/fixtures/", $name, ".json")))
            .unwrap()
    };
}

#[test]
fn ssh_grant_uses_checked_server_and_destination_specific_key() {
    let (_dir, c, listener) = crate::transport::tests::served_connection();
    let server = crate::views::tests::serve_requests(
        listener,
        vec![
            (
                200,
                include_str!("../ssh/fixtures/ssh-identities-empty.json").into(),
            ),
            (
                200,
                include_str!("../ssh/fixtures/ssh-destination-check.json").into(),
            ),
            (
                200,
                include_str!("../ssh/fixtures/ssh-identities.json").into(),
            ),
            (
                200,
                json!({"profile_id":c.identity().profile_id,"capabilities":["agent_access_registration_v1"]}).to_string(),
            ),
            (
                200,
                include_str!("../access/fixtures/agent-access-ssh.json").into(),
            ),
            (
                200,
                include_str!("../ssh/fixtures/ssh-destination-check-profile-machine.json").into(),
            ),
            (
                404,
                r#"{"detail":{"code":"not_found","message":"the API has no such route"}}"#.into(),
            ),
            (
                409,
                include_str!("../ssh/fixtures/error-ssh-identity-not-loaded.json").into(),
            ),
        ],
    );
    let machine = "5f2c9e0d1b7a4e38";
    let text = "deploy@server.example.com";
    assert_eq!(
        c.ssh_identities(machine, None).unwrap().agent,
        AgentState::Empty
    );
    let check = c.check_ssh_destination(machine, text).unwrap();
    assert_eq!(check.known_host, KnownHost::Known);
    assert!(check.profile_machine.is_none());
    let keys = c.ssh_identities(machine, Some(text)).unwrap();
    assert_eq!(keys.agent, AgentState::Ready);
    let mut request = Request {
        destination: check.requested,
        grant: Destination {
            server: check.server,
            identity: keys.identities.into_iter().next().unwrap(),
        },
        confirm_profile_machine: false,
    };
    let mut expected = fixture!("ssh-grant-request");
    let mut deployer = chosen("deployer");
    deployer.registration_id = Some("reg-deployer".into());
    let record = c.grant_ssh(&deployer, &request).unwrap();
    let other = c.check_ssh_destination(machine, "server-2").unwrap();
    assert_eq!(other.known_host, KnownHost::New);
    assert_eq!(other.profile_machine.unwrap().name, "server-2");
    request.destination = other.requested;
    request.grant.server = other.server;
    request.confirm_profile_machine = true;
    expected["confirm_profile_machine"] = json!(true);
    expected["destination"] = json!("server-2");
    expected["grant"]["host"] = json!("server-2.example.com");
    assert!(
        matches!(c.grant_ssh(&chosen("deployer"), &request), Err(Failure::Refused {code, ..}) if code == "ssh_identity_not_loaded")
    );
    let sent = server.join().unwrap();
    assert!(
        sent[0]
            .0
            .starts_with(&format!("GET /api/ssh-identities?machine={machine} "))
    );
    assert!(sent[1].0.starts_with("POST /api/ssh-destinations/check "));
    let body = |i: usize| serde_json::from_slice::<Value>(&sent[i].2).unwrap();
    assert_eq!(body(1), fixture!("ssh-destination-check-request"));
    assert!(sent[2].0.starts_with(&format!(
        "GET /api/ssh-identities?machine={machine}&destination=deploy%40server.example.com "
    )));
    assert!(
        sent[4]
            .0
            .starts_with("POST /api/agents/deployer/grant?expected_registration_id=reg-deployer ")
    );
    assert_eq!(body(4), fixture!("ssh-grant-request"));
    assert!(sent[7].0.starts_with("POST /api/agents/deployer/grant "));
    assert_eq!(body(7), expected);

    let grants = record.execution_access.grants;
    assert_eq!(
        grants.iter().map(|entry| entry.status).collect::<Vec<_>>(),
        [
            GrantStatus::Active,
            GrantStatus::KeyNotLoaded,
            GrantStatus::RevocationPending,
            GrantStatus::SshAgentUnavailable,
            GrantStatus::ClientUnsupported,
        ]
    );
    assert_eq!(
        record.ssh_last_refusal.unwrap().grant_id.as_deref(),
        Some(grants[0].id.as_str())
    );
    let mut grant = grants[0].grant.clone();
    assert!(grant.readable());
    assert_eq!(
        c.grant(&chosen("worker"), &grant),
        Err(AccessFailure::Connection(Error::Invalid))
    );
    let edit = BulkEdit {
        agents: vec![chosen("worker")],
        add_grants: vec![grant.clone()],
        ..Default::default()
    };
    assert_eq!(
        c.bulk_edit(&edit),
        Err(AccessFailure::Connection(Error::Invalid))
    );
    let Grant::SshDestination(destination) = &mut grant else {
        panic!()
    };
    destination.server.host_keys.clear();
    assert!(!grant.readable());
}

#[test]
fn ssh_check_preserves_refusals_and_rejects_a_different_destination() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let cases = [
        (
            422,
            fixture!("error-ssh-destination-github"),
            Reason::Github,
        ),
        (
            422,
            fixture!("error-ssh-destination-route"),
            Reason::IndirectRoute,
        ),
        (
            422,
            fixture!("error-ssh-destination-this-machine"),
            Reason::ThisMachine,
        ),
        (
            422,
            json!({"detail":{"code":"ssh_destination_refused","reason":"future","message":"Refused"}}),
            Reason::Unknown,
        ),
        (
            404,
            json!({"detail":{"code":"ssh_destination_refused","reason":null,"message":"Refused"}}),
            Reason::Unknown,
        ),
        (
            502,
            fixture!("error-ssh-destination-unreachable"),
            Reason::Unknown,
        ),
        (409, fixture!("error-ssh-host-key-changed"), Reason::Unknown),
    ];
    let mut replies = vec![(200, identity)];
    replies.extend(
        cases
            .iter()
            .map(|(status, body, _)| (*status, body.clone())),
    );
    replies.push((
        404,
        json!({"detail":{"code":"not_found","message":"the API has no such route"}}),
    ));
    replies.push((200, fixture!("ssh-destination-check")));
    let uncertain = [
        (500, "failure"),
        (409, "outcome_unknown"),
        (422, "internal"),
        (409, ""),
    ];
    replies.extend(uncertain.map(|(status, code)| {
        (
            status,
            json!({"detail":{"code":code,"message":"Cannot confirm"}}),
        )
    }));
    replies.push((502, fixture!("error-ssh-destination-unreachable")));
    let server = serve(listener, replies);
    let c = profile.connect().unwrap();
    let check = || c.check_ssh_destination("5f2c9e0d1b7a4e38", "other");
    for (_, body, expected) in cases {
        let Err(Failure::Refused {
            code,
            reason,
            message,
        }) = check()
        else {
            panic!()
        };
        assert_eq!(body["detail"]["code"], code);
        assert_eq!(body["detail"]["message"], message);
        assert_eq!(reason, expected);
    }
    // A Core older than SSH sign-in is told apart from a refusal.
    assert!(matches!(
        check(),
        Err(Failure::Connection(Error::Refused(404)))
    ));
    assert!(matches!(check(), Err(Failure::Connection(Error::Invalid))));
    let request = Request {
        destination: "deploy@server.example.com".into(),
        grant: serde_json::from_value(fixture!("ssh-grant-request")["grant"].clone()).unwrap(),
        confirm_profile_machine: false,
    };
    for _ in uncertain {
        assert!(matches!(
            c.grant_ssh(&chosen("deployer"), &request),
            Err(Failure::Connection(Error::Unavailable))
        ));
    }
    assert!(
        matches!(c.grant_ssh(&chosen("deployer"), &request), Err(Failure::Refused {code, ..}) if code == "ssh_destination_unreachable")
    );
    server.join().unwrap();
}
