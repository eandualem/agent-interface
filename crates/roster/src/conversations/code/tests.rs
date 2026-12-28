use serde_json::{Value, json};

use super::*;
use crate::{
    conversations::{Anchor, Body, Conversation, Message, Outcome, outcome, parse},
    transport::tests::served_connection_with,
    views::tests::serve_requests,
};

const LISTED: Option<&[&str]> = Some(&["code_conversations_v1"]);

fn worktree(name: &str) -> Worktree {
    let path = "/home/ana/shop/.agent-interface/swarms/checkout";
    let (common, path) = (Path::new("/home/ana/shop/.git"), Path::new(path));
    Worktree::new(common, path, Some("swarm/checkout"), name).unwrap()
}

/// Without the fields that are `null`, which say the same as if they were not there.
fn without_nulls(mut value: Value) -> Value {
    if let Value::Object(fields) = &mut value {
        fields.retain(|_, field| !field.is_null());
        for field in fields.values_mut() {
            *field = without_nulls(field.take());
        }
    }
    value
}

#[test]
fn a_worktree_is_registered_with_its_folder_and_its_name_alone() {
    let (_dir, connection, listener) = served_connection_with(true, LISTED);
    let answer = include_str!("../fixtures/code-worktree.json");
    let server = serve_requests(listener, vec![(200, answer.into()), (200, answer.into())]);
    let id = worktree("shop · checkout").register(&connection);
    assert_eq!(id, Ok(Some("019b4a10c2f07d138e5a6b7c8d9e0f11".into())));
    worktree(&"ü".repeat(121)).register(&connection).unwrap();

    let requests = server.join().unwrap();
    assert_eq!(requests[0].0, "PUT /api/code/worktrees HTTP/1.1");
    let sent = |at: usize| serde_json::from_slice::<Value>(&requests[at].2).unwrap();
    let mut wanted: Value =
        serde_json::from_str(include_str!("../fixtures/code-worktree-register.json")).unwrap();
    wanted["machine_id"] = json!(connection.identity().installation_id);
    assert_eq!(sent(0), wanted);
    assert_eq!(sent(1)["name"], json!("ü".repeat(119) + "…"));
}

#[test]
fn a_worktree_is_removed_by_its_id_and_one_that_core_does_not_know_is_gone_too() {
    let id = "019b4a10c2f07d138e5a6b7c8d9e0f11";
    let answers = [
        (200, Ok(())),
        (404, Ok(())),
        (403, Err(Error::Forbidden)),
        (503, Err(Error::Unavailable)),
    ];
    let (_dir, connection, listener) = served_connection_with(true, LISTED);
    let served = answers.iter().map(|(status, _)| (*status, "{}".into()));
    let server = serve_requests(listener, served.collect());
    for (status, wanted) in answers {
        assert_eq!(remove(&connection, id), wanted, "{status}");
    }
    let asked = server.join().unwrap();
    assert_eq!(asked[0].0, format!("DELETE {WORKTREES}/{id} HTTP/1.1"));
}

/// How the machine answers the list, and what is asked before it is known.
#[test]
fn a_core_without_conversations_about_code_is_told_of_no_worktree() {
    // It says that it is the home and does not list them.
    let (_dir, connection, listener) = served_connection_with(true, None);
    assert_eq!(connection.keeps_code_conversations(), Some(false));
    assert_eq!(worktree("shop").register(&connection), Ok(None));
    listener.set_nonblocking(true).unwrap();
    let asked = listener.accept().unwrap_err().kind();
    assert_eq!(asked, std::io::ErrorKind::WouldBlock);

    // A joined machine lists nothing, whatever the home keeps.
    let kept = include_str!("../fixtures/code-worktree.json");
    let empty = r#"{"items": [], "next_after": null}"#;
    for (answers, is_kept) in [
        (vec![(404, r#"{"detail": "Not Found"}"#)], false),
        (vec![(200, empty), (200, kept)], true),
    ] {
        let (_dir, connection, listener) = served_connection_with(false, None);
        assert_eq!(connection.keeps_code_conversations(), None);
        let count = answers.len();
        let answers = answers
            .into_iter()
            .map(|(status, body)| (status, body.into()));
        let server = serve_requests(listener, answers.collect());
        let id = worktree("shop").register(&connection).unwrap();
        assert_eq!(id.is_some(), is_kept);
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), count);
        assert_eq!(requests[0].0, "GET /api/code/worktrees?limit=1 HTTP/1.1");
    }
}

#[test]
fn a_message_names_lines_as_core_takes_and_returns_them() {
    let page: Conversation = parse(include_bytes!("../fixtures/conversation-code.json")).unwrap();
    let asked = &page.entries[0];
    let place = asked.anchor.as_ref().unwrap().code.as_ref().unwrap();
    assert_eq!((place.first_line, place.last_line), (Some(838), Some(851)));
    let Body::Message { text, .. } = &asked.body else {
        panic!("{asked:?}");
    };

    let message = Message {
        request_id: "request".into(),
        text: text.clone(),
        recipient: None,
        anchor: asked.anchor.clone(),
        attachments: Vec::new(),
    };
    let wanted = include_str!("../fixtures/conversation-message-code.json");
    assert_eq!(
        without_nulls(serde_json::to_value(&message).unwrap()),
        without_nulls(serde_json::from_str(wanted).unwrap())
    );
}

#[test]
fn an_answer_names_the_files_that_the_agent_changed() {
    let page: Conversation = parse(include_bytes!("../fixtures/conversation-code.json")).unwrap();
    let changed = page.entries.iter().map(|entry| match &entry.body {
        Body::Message { changed_files, .. } => changed_files.join(" "),
        body => panic!("{body:?}"),
    });
    let changed: Vec<_> = changed.collect();
    assert_eq!(changed, ["", "src/render.rs tests/render.rs"]);
}

/// The entry is still read, with its label.
#[test]
fn a_place_of_a_form_not_known_yet_hides_no_conversation() {
    let anchor = json!({"label": "render.rs", "code": {"path": "render.rs", "side": "merged"}});
    let anchor: Anchor = serde_json::from_value(anchor).unwrap();
    assert_eq!(
        (anchor.label.as_deref(), anchor.code),
        (Some("render.rs"), None)
    );
}

#[test]
fn a_message_about_a_removed_worktree_is_refused_with_cores_words() {
    let body = include_bytes!("../fixtures/conversation-refused-code-removed.json");
    let refused = outcome(
        Ok(crate::transport::local::Response {
            status: 409,
            body: body.to_vec(),
            sheet_warnings: None,
        }),
        false,
    );
    assert!(
        matches!(&refused, Outcome::Refused { error, message }
            if error == "worktree_removed" && message.contains("can still be read")),
        "{refused:?}"
    );
}
