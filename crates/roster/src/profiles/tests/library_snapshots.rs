use super::*;
use crate::library_snapshots::{self as library, Error as ReadError, Kind};
use sha2::{Digest, Sha256};

fn listing() -> Value {
    json!({"items":[{"name":"example","path":"/display/only/example","artifact_id":"artifact-1"}]})
}
fn versions() -> Value {
    json!({"items":[{"revision_id":"7"}],"has_more":false,"next_before_id":null})
}
fn snapshot(text: &str) -> Value {
    json!({"revision_id":"7","label":"version 1","created_at":"2026-01-01T00:00:00Z", "sha256":format!("{:x}",Sha256::digest(text.as_bytes())), "content":text})
}

#[test]
fn malformed_snapshots_cannot_be_returned_as_selected_content() {
    let mut bad = Vec::new();
    let mut wrong = snapshot("text");
    wrong["revision_id"] = json!("8");
    bad.push(wrong);
    let mut wrong = snapshot("text");
    wrong["sha256"] = json!("0".repeat(64));
    bad.push(wrong);
    let mut wrong = snapshot("text");
    wrong.as_object_mut().unwrap().remove("content");
    bad.push(wrong);
    bad.push(json!(["7", "label", "date", null, null]));
    for body in bad {
        let (dir, listener, socket) = crate::transport::tests::local_listener();
        let (profile, identity) = profile_at(dir.path(), &socket);
        let server = serve(
            listener,
            vec![
                (200, identity),
                (200, listing()),
                (200, versions()),
                (200, body),
            ],
        );
        let connection = profile.connect().unwrap();
        let target = library::list(&connection, Kind::Skill, &|| true)
            .unwrap()
            .remove(0)
            .artifact
            .unwrap();
        assert_eq!(target.latest(&|| true).err(), Some(ReadError::Invalid));
        assert_eq!(server.join().unwrap().len(), 4);
    }
}

#[test]
fn policy_history_and_writes_use_the_catalog_artifact_and_displayed_revision() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let fixture = |body: &str| serde_json::from_str::<Value>(body).unwrap();
    let edit = fixture(include_str!("../../views/fixtures/policy-text.json"));
    let server = serve(
        listener,
        vec![
            (200, identity),
            (
                200,
                fixture(include_str!("../../views/fixtures/policies.json")),
            ),
            (
                200,
                fixture(include_str!("../../views/fixtures/snapshots.json")),
            ),
            (
                200,
                fixture(include_str!("../../views/fixtures/snapshot.json")),
            ),
            (200, json!({"items":[], "has_more":false})),
            (
                200,
                fixture(include_str!("../../views/fixtures/policy.json")),
            ),
            (
                200,
                fixture(include_str!("../../views/fixtures/policy-restored.json")),
            ),
        ],
    );
    let connection = profile.connect().unwrap();
    let catalog = library::list(&connection, Kind::Policy, &|| true).unwrap();
    let target = catalog[0].artifact.as_ref().unwrap();
    let page = target.policy_versions(None, &|| true).unwrap();
    assert_eq!(page.items[0].changed_by.as_deref(), Some("lead"));
    let snapshot = target
        .snapshot(&page.items[0].revision_id, &|| true)
        .unwrap();
    assert_eq!(
        Some(&snapshot.revision_id),
        catalog[0].latest_revision_id.as_ref()
    );
    assert_eq!(
        snapshot.content.as_deref(),
        Some("Review every change before it merges.\n")
    );
    assert!(
        target
            .policy_versions(page.before, &|| true)
            .unwrap()
            .items
            .is_empty()
    );
    let saved = target
        .save_policy(edit["text"].as_str().unwrap(), &snapshot.revision_id)
        .unwrap();
    assert_eq!(saved.latest_revision_id, "13");
    let other = catalog[1].artifact.as_ref().unwrap();
    assert!(matches!(
        other.delete_policy(),
        Ok(library::Deleted::Restored(..))
    ));
    let requests = server.join().unwrap();
    let path = format!("/api/policies/{}", target.id());
    assert!(requests[2].starts_with(&format!("get {path}/versions?limit=25 ")));
    assert!(requests[3].starts_with(&format!("get {path}/versions/12 ")));
    assert!(requests[4].starts_with(&format!("get {path}/versions?limit=25&before=12 ")));
    assert!(requests[5].starts_with(&format!("put {path} ")));
    assert!(requests[5].ends_with(&edit.to_string().to_ascii_lowercase()));
    assert!(requests[6].starts_with(&format!("delete /api/policies/{} ", other.id())));
}

#[test]
fn policy_save_distinguishes_refusal_conflict_and_unconfirmed_success() {
    use library::SaveError;
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let server = serve(
        listener,
        vec![
            (200, identity),
            (
                403,
                json!({"detail":{"code":"forbidden","message":"Cannot change policy."}}),
            ),
            (
                409,
                json!({"detail":{"code":"stale_revision","message":"Already changed."}}),
            ),
            (
                200,
                serde_json::from_str(include_str!("../../views/fixtures/policy.json")).unwrap(),
            ),
            (200, Value::Null),
            (
                504,
                json!({"detail":{"code":"outcome_unknown","message":"The outcome is unknown."}}),
            ),
        ],
    );
    let target =
        library::Artifact::from_catalog(profile.connect().unwrap(), Kind::Policy, "another".into())
            .unwrap();
    let save = || target.save_policy("draft", "4");
    assert!(
        matches!(save(), Err(SaveError::Refused(crate::profiles::access::Failure::Refused(reason))) if reason.message == "Cannot change policy.")
    );
    assert_eq!(
        save(),
        Err(SaveError::Conflict(Some("Already changed.".into())))
    );
    assert_eq!(save(), Err(SaveError::Unknown));
    assert_eq!(save(), Err(SaveError::Unknown));
    assert_eq!(save(), Err(SaveError::Unknown));
    server.join().unwrap();
}
