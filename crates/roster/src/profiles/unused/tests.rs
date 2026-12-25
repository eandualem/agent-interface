use super::*;
use agent_interface_test_support::unix_http;
use serde_json::{Value, json};
use std::thread;

const ID: &str = "0a1b2c3d4e5f";

/// This machine's service, which gives `replies` in order and returns the
/// first line of each request.
fn service(
    replies: Vec<(u16, String)>,
) -> (tempfile::TempDir, Machine, thread::JoinHandle<Vec<String>>) {
    let dir = tempfile::tempdir().unwrap();
    let (_path, listener) = unix_http::bind_private(dir.path(), "service.sock").unwrap();
    let machine = Machine::at(dir.path());
    let server = thread::spawn(move || {
        let mut asked = Vec::new();
        for (status, body) in replies {
            let mut stream =
                unix_http::accept(&listener, Duration::from_secs(5), "service request").unwrap();
            let headers = unix_http::read_headers(&mut stream).unwrap();
            asked.push(headers.lines().next().unwrap_or_default().to_owned());
            unix_http::write_response(&mut stream, status, &body).unwrap();
        }
        asked
    });
    (dir, machine, server)
}

/// A profile as the service lists it, with `more` beside what it always says.
fn listed(more: Value) -> String {
    let mut entry = json!({
        "state": "serving", "protocol_version": 2, "core_version": "0.1.0",
        "profile_id": ID, "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"}, "home": true,
        "socket": "/run/work/api.sock", "tmux_socket": "/run/work/tmux.sock",
        "credential_reference": {"type": "socket"}, "accounts": "machine_user",
    });
    for (field, value) in more.as_object().unwrap() {
        entry[field] = value.clone();
    }
    json!({ "profiles": [entry] }).to_string()
}

#[test]
fn only_a_plain_true_says_that_nobody_used_a_profile() {
    let cases = [
        (
            json!({"unused": true, "signed_in": ["claude", "codex"]}),
            true,
            2,
        ),
        // An older service, one in doubt, and what is no plain answer.
        (json!({}), false, 0),
        (json!({"unused": false}), false, 0),
        (json!({"unused": "true", "signed_in": "claude"}), false, 0),
        (
            json!({"unused": true, "signed_in": [1, "claude", "a\nb"]}),
            true,
            1,
        ),
    ];
    let replies = cases.iter().map(|(more, ..)| (200, listed(more.clone())));
    let (_dir, machine, server) = service(replies.collect());
    for (more, unused, signed_in) in &cases {
        let items = machine.profiles().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].unused, *unused, "{more}");
        assert_eq!(items[0].signed_in.len(), *signed_in, "{more}");
    }
    assert!(
        server
            .join()
            .unwrap()
            .iter()
            .all(|line| line.starts_with("GET /api/profiles "))
    );
}

#[test]
fn only_known_codes_say_what_stands_in_the_way() {
    use InTheWay::{Busy, Terminal};
    let cases = [
        (json!(["terminal"]), vec![Terminal]),
        (json!(["busy"]), vec![Busy]),
        (json!(["terminal", "busy"]), vec![Terminal, Busy]),
        // One this app doesn't know may be use, whatever stands beside it.
        (json!(["not_available"]), vec![]),
        (json!(["terminal", "not_available"]), vec![]),
        (json!([]), vec![]),
        // Another form than a list of codes.
        (json!(null), vec![]),
        (json!("terminal"), vec![]),
        (json!({"terminal": true}), vec![]),
        (json!(["terminal", 1]), vec![]),
        (json!([{"terminal": null}]), vec![]),
    ];
    let mut replies: Vec<_> = cases
        .iter()
        .map(|(codes, _)| (200, listed(json!({"unused_but_for": codes}))))
        .collect();
    // An older service, or a used profile.
    replies.push((200, listed(json!({}))));
    let (_dir, machine, server) = service(replies);
    let next = || machine.profiles().unwrap().remove(0);
    for (codes, expected) in cases {
        let item = next();
        assert_eq!(item.in_the_way, expected, "{codes}");
        assert!(!item.unused, "{codes}");
    }
    assert!(next().in_the_way.is_empty());
    server.join().unwrap();
}

#[test]
fn a_list_that_cannot_be_read_says_nothing() {
    let (dir, machine, server) = service(vec![
        (404, "{}".into()),
        (403, "{}".into()),
        (200, "nothing".into()),
    ]);
    for _ in 0..3 {
        assert!(machine.profiles().is_none());
    }
    server.join().unwrap();
    drop(dir);
    assert!(machine.profiles().is_none());
}

#[test]
fn a_removal_claims_only_what_the_service_answered() {
    let aside = "/srv/set-aside/0a1b2c3d4e5f-removed";
    let agent = "it has an agent, or had one";
    let busy = "it is busy, try again";
    let kept = |detail: Value| (409, json!({ "detail": detail }).to_string());
    let removed = |id: &str, aside: &str| {
        let body = json!({"profile_id": id, "set_aside": aside});
        (200, body.to_string())
    };
    let cases = [
        (removed(ID, aside), Removal::SetAside(aside.into())),
        (removed("1a2b3c4d5e6f", aside), Removal::Unknown),
        (removed(ID, "aside"), Removal::Unknown),
        ((404, "{}".into()), Removal::Gone),
        (
            kept(json!({
                "code": "conflict", "message": "the profile is kept",
                "found": [{"code": "agent", "message": agent}, {"code": "new", "message": busy}],
            })),
            Removal::InUse(vec![agent.into(), busy.into()]),
        ),
        (
            kept(json!({"code": "conflict", "message": "the profile is kept"})),
            Removal::InUse(vec!["the profile is kept".into()]),
        ),
        ((409, "nothing".into()), Removal::InUse(Vec::new())),
        ((500, "{}".into()), Removal::Unknown),
        ((405, "{}".into()), Removal::Unknown),
    ];
    let replies = cases.iter().map(|(reply, _)| reply.clone()).collect();
    let (dir, machine, server) = service(replies);
    for (reply, expected) in &cases {
        assert_eq!(machine.remove_unused(ID), *expected, "{reply:?}");
    }
    // No other path is ever asked for, and no answer is no removal.
    assert_eq!(machine.remove_unused("../leave"), Removal::Unknown);
    let asked = server.join().unwrap();
    assert_eq!(asked.len(), cases.len());
    let only = format!("DELETE /api/profiles/{ID} ");
    assert!(
        asked.iter().all(|line| line.starts_with(&only)),
        "{asked:?}"
    );
    drop(dir);
    assert_eq!(machine.remove_unused(ID), Removal::Unknown);
}
