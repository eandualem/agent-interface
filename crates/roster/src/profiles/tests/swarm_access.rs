//! What an agent's swarms begin with: read, changed and sent back whole.
use super::*;
use crate::profiles::access::{Access, AgentAccess, Entry, Failure, Grant, RepositoryAccess};

fn read(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

/// The agent's own record as Core serves it, with a setting.
fn record() -> Value {
    read(include_str!(
        "../access/fixtures/agent-access-swarm-access.json"
    ))
}

/// The body that sets exactly what [`record`] holds.
fn set() -> Value {
    read(include_str!(
        "../access/fixtures/agent-swarm-access-set.json"
    ))
}

/// A connection to a Core that lists `capability` and answers with `replies`.
pub(in crate::profiles) fn connect(
    capability: &str,
    replies: Vec<(u16, Value)>,
) -> (
    tempfile::TempDir,
    Connection,
    thread::JoinHandle<Vec<String>>,
) {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, mut identity) = profile_at(dir.path(), &socket);
    identity["capabilities"] = json!([capability]);
    let replies = std::iter::once((200, identity)).chain(replies).collect();
    let server = serve(listener, replies);
    (dir, profile.connect().unwrap(), server)
}

pub(super) fn body(request: &str) -> Value {
    read(request.split_once("\r\n\r\n").unwrap().1)
}

#[test]
fn a_change_sends_the_whole_setting_at_the_revision_it_was_read_at() {
    let mut empty = record();
    empty["swarm_access"] = json!({"development_access": false, "grants": []});
    let saved = record();
    let (_dir, c, server) = connect(
        "swarm_access_v1",
        vec![(200, empty), (200, saved.clone()), (200, saved)],
    );

    let folder = Grant::Folder {
        entry: Entry::Folder,
        machine: None,
        machine_name: None,
        path: "/home/user/work/handbook".into(),
        access: Access::Read,
        external_read_only: false,
    };
    let repository = Grant::Repository {
        repo: "example/handbook".into(),
        access: RepositoryAccess::Read,
    };
    let none = *c.agent_access("lead").unwrap().swarm_access.unwrap();
    assert!(!none.development_access && none.grants.is_empty());
    let drawn_up = none
        .clone()
        .with_development_access(true)
        .with_grant(&folder)
        .with_grant(&repository)
        .with_repository_access(1, RepositoryAccess::ReadIssues);
    assert!(drawn_up.differs(&none));
    let now = c.set_swarm_access(&chosen("lead"), &drawn_up).unwrap();

    // The reply's setting with its switch off: its grants go back as served.
    let now = *now.swarm_access.unwrap();
    assert!(matches!(now.grants[0].grant(), Grant::Folder { .. }));
    c.set_swarm_access(&chosen("lead"), &now.with_development_access(false))
        .unwrap();

    let requests = server.join().unwrap();
    assert!(requests[2].starts_with("put /api/agents/lead/swarm-access "));
    assert_eq!(body(&requests[2]), set());
    let grants = &record()["swarm_access"]["grants"];
    assert_eq!(
        body(&requests[3]),
        json!({"expected_revision": 8, "development_access": false, "grants": grants})
    );
}

#[test]
fn what_this_version_does_not_know_goes_back_as_it_came() {
    let mut newer = record();
    let grants = json!([
        {"kind": "calendar", "machine_name": "laptop", "calendar": {"id": 7}},
        {"kind": "repository", "repo": "example/site", "access": "triage"},
        {"kind": "repository", "repo": "example/app", "access": "read", "until": "2027-01-01"},
        {"kind": "folder", "entry": "folder", "machine": "5f2c9e0d1b7a4e38",
         "machine_name": "laptop", "path": "/work", "access": "read",
         "external_read_only": true, "depth": 2},
    ]);
    newer["swarm_access"]["grants"] = grants.clone();
    let (_dir, c, server) = connect("swarm_access_v1", vec![(200, newer.clone()), (200, newer)]);
    let shown = *c.agent_access("lead").unwrap().swarm_access.unwrap();
    assert!(!shown.grants[0].grant().readable());
    assert!(!shown.grants[1].grant().readable());
    let changed = shown
        .with_development_access(false)
        .with_repository_access(2, RepositoryAccess::ReadIssues);
    c.set_swarm_access(&chosen("lead"), &changed).unwrap();

    let mut sent = grants;
    sent[2]["access"] = json!("read_issues");
    assert_eq!(
        body(&server.join().unwrap()[2]),
        json!({"expected_revision": 8, "development_access": false, "grants": sent})
    );
}

#[test]
fn a_setting_that_is_missing_or_unreadable_is_not_known() {
    for setting in [
        Value::Null,
        json!({"development_access": "yes", "grants": []}),
        json!({"development_access": true, "grants": {}}),
        json!({"development_access": true}),
    ] {
        let mut record = record();
        record["swarm_access"] = setting;
        let access: AgentAccess = serde_json::from_value(record).unwrap();
        assert!(access.swarm_access.is_none());
        // The rest of the record stays one this version writes.
        assert!(access.writable());
    }
}

#[test]
fn a_service_without_the_setting_receives_no_write() {
    let (_dir, c, server) = connect("development_access_v1", Vec::new());
    let access: AgentAccess = serde_json::from_value(record()).unwrap();
    assert!(matches!(
        c.set_swarm_access(&chosen("lead"), &access.swarm_access.unwrap()),
        Err(Failure::Connection(Error::Unsupported))
    ));
    assert_eq!(server.join().unwrap().len(), 1);
}
