use super::*;
use crate::profiles::secrets::tests::served;
use serde_json::{Value as Json, json};

const REQUEST: &str = "0190c3a2c1107a3b8c9d0e1f2a3b4c5d";

/// Core's own fixtures, copied byte for byte.
macro_rules! fixture {
    ($name:literal) => {
        serde_json::from_str::<Json>(include_str!(concat!("fixtures/", $name, ".json"))).unwrap()
    };
}

#[test]
fn a_machines_secrets_are_read_and_changed_on_that_machine() {
    let (connection, server) = served(vec![
        (200, fixture!("program-secrets")),
        (503, json!({})),
        (200, fixture!("program-secrets")),
        (200, fixture!("program-secret-changed")),
        (200, fixture!("program-secrets")),
        (200, fixture!("program-secret-removed")),
    ]);
    let secret = |name: &str, set| Secret {
        name: name.into(),
        set,
    };
    assert_eq!(
        connection.program_secrets("machine-2"),
        Ok(Secrets {
            names: vec![secret("API_KEY", true), secret("DEPLOY_KEY", false)],
            grants_read: false,
        })
    );
    let change = |set| Change {
        name: "API_KEY".into(),
        set,
        was_set: !set,
    };
    assert_eq!(
        connection.set_program_secret("machine-2", "API_KEY", " value ", true, REQUEST),
        Ok(change(true))
    );
    assert_eq!(
        connection.remove_program_secret("machine-2", "API_KEY", REQUEST),
        Ok(change(false))
    );
    let requests = server.join().unwrap();
    for (request, line) in requests[1..].iter().zip([
        "GET /api/program-secrets?machine=machine-2 HTTP/1.1\r\n",
        "GET /api/agents HTTP/1.1\r\n",
        "GET /api/program-secrets?machine=machine-2 HTTP/1.1\r\n",
        "PUT /api/program-secrets/API_KEY?machine=machine-2 HTTP/1.1\r\n",
        "GET /api/program-secrets?machine=machine-2 HTTP/1.1\r\n",
        "DELETE /api/program-secrets/API_KEY?machine=machine-2 HTTP/1.1\r\n",
    ]) {
        assert!(request.starts_with(line), "{request}");
    }
    assert!(requests[4].ends_with(r#"{"value":"value"}"#));
}

#[test]
fn a_secret_granted_on_the_machine_but_never_kept_there_is_listed_without_a_value() {
    let mut agents: Json =
        serde_json::from_str(include_str!("../access/fixtures/agents.json")).unwrap();
    let grant = |machine: Option<&str>, name: &str, status: &str| {
        json!({
            "id": name,
            "grant": {"kind": "secret_variable", "machine": machine, "name": name},
            "status": status,
        })
    };
    agents["items"][0]["machine"]["id"] = json!("machine-2");
    agents["items"][0]["execution_access"]["grants"] = json!([
        grant(Some("machine-2"), "NEW_KEY", "configured"),
        // Kept there already.
        grant(Some("machine-2"), "API_KEY", "configured"),
        // On its agent's own machine, as none is named.
        grant(None, "OWN_KEY", "configured"),
        grant(Some("machine-3"), "ELSEWHERE", "configured"),
        grant(Some("machine-2"), "LEAVING", "revocation_pending"),
    ]);
    agents["items"][1]["execution_access"]["grants"] =
        json!([grant(Some("machine-2"), "NEW_KEY", "configured")]);
    let (connection, server) = served(vec![(200, fixture!("program-secrets")), (200, agents)]);
    let secrets = connection.program_secrets("machine-2").unwrap();
    server.join().unwrap();
    assert!(secrets.grants_read);
    let names: Vec<_> = secrets
        .names
        .iter()
        .map(|secret| (secret.name.as_str(), secret.set))
        .collect();
    assert_eq!(
        names,
        [
            ("API_KEY", true),
            ("DEPLOY_KEY", false),
            ("NEW_KEY", false),
            ("OWN_KEY", false),
        ]
    );
}

#[test]
fn grants_that_cannot_all_be_read_say_so_and_keep_the_names_that_can() {
    let agent = |grants: Json| json!({"machine": {"id": "machine-2"}, "execution_access": {"grants": grants}});
    let named = json!({"grant": {"kind": "secret_variable", "name": "NEW_KEY"}});
    let read = |other: Json| {
        let body = json!({"items": [agent(json!([named])), other]});
        let (names, all) = granted_on("machine-2", &serde_json::to_vec(&body).unwrap());
        assert!(names.iter().eq(["NEW_KEY"]), "{body}");
        all
    };
    // A kind this version does not know grants no variable.
    assert!(read(agent(json!([{"grant": {"kind": "newer"}}]))));
    assert!(read(json!({"configured": false})));
    for unread in [
        json!("not an agent"),
        agent(json!("not grants")),
        agent(json!([{"grant": {}}])),
        agent(json!([{"grant": {"kind": "secret_variable", "name": 7}}])),
    ] {
        assert!(!read(unread));
    }
}

#[test]
fn nothing_is_sent_unless_the_list_read_just_before_is_the_machines_own() {
    // A Core that doesn't read `machine` answers for itself.
    let mut unnamed = fixture!("program-secrets");
    unnamed.as_object_mut().unwrap().remove("machine_id");
    let mut mixed = fixture!("program-secrets");
    mixed["secrets"][0]["machine_id"] = json!("machine-3");
    // The connection's own machine is no exception.
    for (machine, list) in [
        ("machine-3", fixture!("program-secrets")),
        ("5f2c9e0d1b7a4e38", unnamed),
        ("machine-2", mixed),
    ] {
        let (connection, server) = served(vec![(200, list); 3]);
        let not_sent = || Err(Failure::NotSent(Box::new(Failure::OtherMachine)));
        assert_eq!(
            connection.program_secrets(machine),
            Err(Failure::OtherMachine)
        );
        assert_eq!(
            connection.set_program_secret(machine, "API_KEY", "value", true, REQUEST),
            not_sent()
        );
        assert_eq!(
            connection.remove_program_secret(machine, "API_KEY", REQUEST),
            not_sent()
        );
        let requests = server.join().unwrap();
        assert!(requests.iter().all(|request| request.starts_with("GET ")));
    }
}

#[test]
fn nothing_is_asked_or_sent_for_a_machine_without_an_id() {
    for machine in ["", " "] {
        // Were it asked, an older Core's empty list would name no machine either.
        let (connection, server) = served(vec![]);
        let invalid = || Failure::Connection(Error::Invalid);
        let not_sent = || Err(Failure::NotSent(Box::new(invalid())));
        assert_eq!(connection.program_secrets(machine), Err(invalid()));
        assert_eq!(
            connection.set_program_secret(machine, "API_KEY", "value", true, REQUEST),
            not_sent()
        );
        assert_eq!(
            connection.remove_program_secret(machine, "API_KEY", REQUEST),
            not_sent()
        );
        let requests = server.join().unwrap();
        assert!(requests.iter().all(|request| !request.contains(SECRETS)));
    }
}

#[test]
fn one_set_since_is_not_written_over_unless_it_is_replaced() {
    let (connection, server) = served(vec![(200, fixture!("program-secrets"))]);
    assert_eq!(
        connection.set_program_secret("machine-2", "API_KEY", "value", false, REQUEST),
        Err(Failure::AlreadySet)
    );
    let requests = server.join().unwrap();
    assert!(requests.iter().all(|request| request.starts_with("GET ")));
}

#[test]
fn each_refusal_is_told_apart_by_its_code_and_reason() {
    let invalid = fixture!("error-program-secrets-invalid-request");
    let words = invalid["detail"]["message"].as_str().unwrap().to_owned();
    let cases = [
        (
            403,
            fixture!("error-program-secrets-forbidden"),
            Failure::Forbidden,
        ),
        (
            404,
            fixture!("error-program-secrets-machine-not-found"),
            Failure::NotMember,
        ),
        (
            503,
            fixture!("error-program-secrets-machine-offline"),
            Failure::Offline,
        ),
        (
            503,
            fixture!("error-program-secrets-peer-too-old"),
            Failure::PeerTooOld,
        ),
        (
            504,
            fixture!("error-program-secrets-outcome-unknown"),
            Failure::Unconfirmed,
        ),
        (422, invalid, Failure::Refused(words)),
        // An older home answers for a third machine as for any unknown path.
        (
            404,
            json!({"detail": {"code": "not_found", "message": "Not found."}}),
            Failure::Unsupported,
        ),
    ];
    let replies = cases
        .iter()
        .flat_map(|(s, b, _)| [(200, fixture!("program-secrets")), (*s, b.clone())])
        .collect();
    let (connection, server) = served(replies);
    for (_, body, failure) in &cases {
        assert_eq!(
            connection
                .remove_program_secret("machine-2", "API_KEY", REQUEST)
                .as_ref(),
            Err(failure),
            "{body}"
        );
    }
    server.join().unwrap();
}
