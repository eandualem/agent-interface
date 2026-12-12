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
