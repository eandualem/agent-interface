use super::*;
use crate::profiles::{
    access::{BulkEdit, Failure as AccessFailure, Grant, GrantStatus},
    commands::{Approval, Change, Failure, Reason, RequestState, RunState},
};

macro_rules! fixture {
    ($name:literal) => {
        serde_json::from_str::<Value>(include_str!(concat!(
            "../commands/fixtures/",
            $name,
            ".json"
        )))
        .unwrap()
    };
}

#[test]
fn commands_are_approved_only_as_a_whole_request() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let mut open = fixture!("command-requests");
    let mut bad = open["items"][0].clone();
    bad["commands"]
        .as_array_mut()
        .unwrap()
        .insert(1, json!({"executable":"missing arguments"}));
    let mut future = open["items"][0].clone();
    future["state"] = json!("future");
    open["items"].as_array_mut().unwrap().extend([bad, future]);
    let approved = fixture!("command-request-approved");
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, open),
            (200, approved.clone()),
            (200, approved.clone()),
            (200, approved),
            (409, fixture!("error-command-request-closed")),
            (409, fixture!("error-command-executable-changed")),
            (422, fixture!("error-command-refused")),
            (404, Value::Null),
        ],
    );
    let c = profile.connect().unwrap();
    let requests = c.command_requests().unwrap();
    let request = requests[0].as_ref().unwrap();
    assert_eq!(request.commands.len(), 2);
    assert!(requests[1].is_none());
    assert_eq!(requests[2].as_ref().unwrap().state, RequestState::Unknown);
    let id = &request.id;
    let choices = [
        (Approval::Once, fixture!("command-request-approve-once")),
        (
            Approval::CommandSet,
            fixture!("command-request-approve-command-set"),
        ),
        (
            Approval::ToolFamily {
                commands: vec![1],
                run_remaining_once: true,
            },
            fixture!("command-request-approve-tool-family"),
        ),
    ];
    for (approval, _) in &choices {
        let reply = c.approve_command(id, approval).unwrap();
        assert_eq!(reply.access_revision, 12);
        assert_eq!(reply.request.run_ids.len(), 2);
    }
    assert!(matches!(c.deny_command(id), Err(Failure::Closed(text)) if text.contains("withdrawn")));
    assert!(
        matches!(c.approve_command(id, &Approval::Once), Err(Failure::Refused(Reason::Unknown, text)) if text.contains("heroku"))
    );
    assert!(
        matches!(c.approve_command(id, &Approval::Once), Err(Failure::Refused(Reason::GithubTarget, text)) if text.contains("repository access"))
    );
    assert!(c.command_requests().unwrap().is_empty());
    let sent = server.join().unwrap();
    assert!(sent[1].starts_with("get /api/command-requests?state=open "));
    for (request, (_, expected)) in sent[2..5].iter().zip(choices) {
        assert!(request.starts_with(&format!("post /api/command-requests/{id}/approve ")));
        assert_eq!(
            serde_json::from_str::<Value>(request.split_once("\r\n\r\n").unwrap().1).unwrap(),
            expected
        );
    }
    assert!(sent[5].starts_with(&format!("delete /api/command-requests/{id} ")));
}

#[test]
fn runs_keep_their_cursor_and_a_pending_stop_is_not_a_cancellation() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let mut runs = fixture!("command-runs");
    runs["next_before"] = json!("older");
    runs["items"][1]["request_id"] = json!("another");
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, runs.clone()),
            (202, Value::Null),
            (404, Value::Null),
            (200, runs),
            (404, Value::Null),
        ],
    );
    let c = profile.connect().unwrap();
    let page = c.command_runs("deployer", None, 6).unwrap();
    assert_eq!(
        page.items
            .iter()
            .flatten()
            .map(|r| r.state)
            .collect::<Vec<_>>(),
        [
            RunState::Running,
            RunState::Exited,
            RunState::Cancelled,
            RunState::TimedOut,
            RunState::NotStarted,
            RunState::Unknown,
        ]
    );
    let id = &page.items[0].as_ref().unwrap().id;
    assert_eq!(c.cancel_command(id), Ok(()));
    assert!(
        c.command_runs("deployer", page.next_before.as_deref(), 6)
            .unwrap()
            .items
            .is_empty()
    );
    let request = page.items[0].as_ref().unwrap().request_id.clone().unwrap();
    let matching = c.request_runs("deployer", &request).unwrap();
    assert_eq!(matching.len(), page.items.len() - 1);
    assert!(c.request_runs("deployer", &request).is_err());
    let sent = server.join().unwrap();
    assert!(sent[2].starts_with(&format!("post /api/command-runs/{id}/cancel ")));
    assert!(sent[3].starts_with("get /api/command-runs?agent=deployer&before=older&limit=6 "));
    assert!(sent[4].starts_with("get /api/command-runs?agent=deployer&limit=50 "));
}

#[test]
fn command_events_invalidate_the_right_list() {
    for (frame, expected) in [
        (fixture!("stream-command-request-changed"), Change::Requests),
        (
            fixture!("stream-command-run-changed"),
            Change::Runs("deployer".into()),
        ),
    ] {
        assert_eq!(
            crate::profiles::commands::change(
                frame["event"].as_str().unwrap().as_bytes(),
                &serde_json::to_vec(&frame["data"]).unwrap()
            ),
            Some(expected)
        );
    }
}

#[test]
fn command_grants_are_readable_but_cannot_be_given_to_another_agent() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let access = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-commands.json"
    ))
    .unwrap();
    let server = serve(listener, vec![(200, identity), (200, access)]);
    let c = profile.connect().unwrap();
    let grants = c.agent_access("deployer").unwrap().execution_access.grants;
    server.join().unwrap();
    assert!(matches!(&grants[0].grant, Grant::CommandSet { entries, .. } if entries.len() == 2));
    assert!(matches!(&grants[1].grant, Grant::ToolFamily { label, .. } if label == "heroku"));
    assert_eq!(grants[0].status, GrantStatus::Active);
    assert_eq!(grants[2].status, GrantStatus::ExecutableChanged);
    for entry in grants {
        assert!(entry.grant.readable());
        assert_eq!(
            c.grant(&chosen("worker"), &entry.grant),
            Err(AccessFailure::Connection(Error::Invalid))
        );
        let edit = BulkEdit {
            agents: vec![chosen("worker")],
            add_grants: vec![entry.grant],
            ..Default::default()
        };
        assert_eq!(
            c.bulk_edit(&edit),
            Err(AccessFailure::Connection(Error::Invalid))
        );
    }
}

#[test]
fn missing_machine_labels_and_null_prefixes_keep_commands_readable() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let mut open = fixture!("command-requests");
    let request = &mut open["items"][0];
    request.as_object_mut().unwrap().remove("machine_name");
    request["commands"][0]["subcommand"] = Value::Null;
    let mut runs = fixture!("command-runs");
    runs["items"][0]
        .as_object_mut()
        .unwrap()
        .remove("machine_name");
    let mut access: Value = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-commands.json"
    ))
    .unwrap();
    for item in access["execution_access"]["grants"].as_array_mut().unwrap() {
        let grant = item["grant"].as_object_mut().unwrap();
        grant.remove("machine_name");
        grant.remove("machine");
    }
    let server = serve(
        listener,
        vec![(200, identity), (200, open), (200, runs), (200, access)],
    );
    let c = profile.connect().unwrap();
    let requests = c.command_requests().unwrap();
    let request = requests[0].as_ref().unwrap();
    assert!(request.commands[0].subcommand.is_empty());
    let page = c.command_runs("deployer", None, 6).unwrap();
    assert_eq!(page.items[0].as_ref().unwrap().machine, request.machine);
    let grants = c.agent_access("deployer").unwrap().execution_access.grants;
    assert!(
        grants
            .iter()
            .all(|g| g.grant.is_command() && g.grant.readable())
    );
    server.join().unwrap();
}

#[test]
fn command_requests_follows_next_before_pagination() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let mut first = fixture!("command-requests");
    let first_id = first["items"][0]["id"].as_str().unwrap().to_owned();
    first["next_before"] = json!(first_id);
    let mut second = fixture!("command-requests");
    let second_id = "019c0000000070008000000000000002";
    second["items"][0]["id"] = json!(second_id);
    second["next_before"] = Value::Null;
    let server = serve(listener, vec![(200, identity), (200, first), (200, second)]);
    let c = profile.connect().unwrap();
    let requests = c.command_requests().unwrap();
    let ids: Vec<&str> = requests
        .iter()
        .flatten()
        .map(|request| request.id.as_str())
        .collect();
    assert_eq!(ids, vec![first_id.as_str(), second_id]);
    let sent = server.join().unwrap();
    assert!(sent[1].starts_with("get /api/command-requests?state=open "));
    assert!(sent[2].starts_with(&format!(
        "get /api/command-requests?state=open&before={first_id} "
    )));
}
