use super::*;
use crate::roster::content::tests::{Reply, provider_with_tmux};
use agent_interface_test_support::TmuxServer;
use serde_json::json;
fn identity(label: &str) -> Reply {
    Reply::ok(
        "/api/profile",
        json!({"protocol_version":2,"profile_id":format!("profile-{label}"),
        "instance_id":format!("instance-{label}"),"machine":{"id":format!("machine-{label}")}}),
    )
}
fn take(source: &SessionSource, ready: &mpsc::Receiver<()>) -> Observation {
    ready.recv_timeout(Duration::from_secs(10)).unwrap();
    source.take_update().unwrap()
}

#[test]
fn bound_session_polling_keeps_same_names_on_original_sockets() {
    let tmux_a = TmuxServer::start().unwrap();
    let tmux_b = TmuxServer::start().unwrap();
    tmux_a.run(&["new-session", "-d", "-s", "only-a"]).unwrap();
    tmux_b.run(&["new-session", "-d", "-s", "only-b"]).unwrap();
    let sa = tmux_a.socket().unwrap();
    let sb = tmux_b.socket().unwrap();
    let (arrived, waiting) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let (_dir_a, a, server_a) = provider_with_tmux(
        "a",
        vec![
            Reply {
                delay: Some((arrived, held)),
                ..identity("a")
            },
            identity("a"),
            identity("a"),
            identity("a"),
        ],
        Some(sa),
    );
    let (_dir_b, b, server_b) =
        provider_with_tmux("b", vec![identity("b"), identity("b")], Some(sb));
    let (wake_a, ready_a) = mpsc::channel();
    let (wake_b, ready_b) = mpsc::channel();
    let source_a = SessionSource::start_bound(a.clone(), move || {
        let _ = wake_a.send(());
    })
    .unwrap();
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    let source_b = SessionSource::start_bound(b.clone(), move || {
        let _ = wake_b.send(());
    })
    .unwrap();
    let observed_b = take(&source_b, &ready_b);
    assert_eq!(observed_b.identity.as_ref(), Some(b.identity()));
    assert_eq!(observed_b.sessions, ["fixture", "only-b"]);
    assert!(observed_b.error.is_none());
    release.send(()).unwrap();
    let observed_a = take(&source_a, &ready_a);
    assert_eq!(observed_a.identity.as_ref(), Some(a.identity()));
    assert_eq!(observed_a.sessions, ["fixture", "only-a"]);
    assert!(observed_a.error.is_none());
    source_a.set_active(false);
    assert!(source_a.take_update().is_none());
    source_a.set_active(true);
    let observed = take(&source_a, &ready_a);
    assert_eq!(observed.sessions, ["fixture", "only-a"]);
    assert_eq!(observed.identity.as_ref(), Some(a.identity()));
    drop(source_a);
    drop(source_b);
    server_a.join().unwrap();
    server_b.join().unwrap();
}

#[test]
fn a_lost_profile_reply_explains_the_automatic_retry_and_sessions_return() {
    let tmux = TmuxServer::start().unwrap();
    let (_dir, connection, server) = provider_with_tmux(
        "a",
        vec![
            Reply {
                drop_reply: true,
                ..identity("a")
            },
            identity("a"),
            identity("a"),
        ],
        Some(tmux.socket().unwrap()),
    );
    let (wake, ready) = mpsc::channel();
    let source = SessionSource::start_bound(connection, move || {
        let _ = wake.send(());
    })
    .unwrap();
    let lost = take(&source, &ready);
    assert_eq!(lost.profile_error, Some(ProfileError::Unavailable));
    assert!(lost.sessions.is_empty());

    // Leave the chooser open. The next poll alone must bring the list back.
    let back = take(&source, &ready);
    assert_eq!(back.sessions, ["fixture"]);
    assert!(back.error.is_none());
    server.join().unwrap();
    assert_eq!(
        lost.error.as_deref(),
        Some(
            "Agent Interface Core is not answering. This profile’s terminals are hidden while the app retries automatically."
        )
    );
}

#[test]
fn post_query_binding_refusal_discards_even_successful_private_session_data() {
    let tmux = TmuxServer::start().unwrap();
    let socket = tmux.socket().unwrap();
    let (_dir, connection, server) = provider_with_tmux(
        "a",
        vec![
            identity("a"),
            Reply {
                status: 409,
                replace: true,
                ..Reply::ok(
                    "/api/profile",
                    json!({"detail":{"code":"binding_mismatch"}}),
                )
            },
        ],
        Some(socket),
    );
    let source = Source::Bound(connection.clone());
    let observed = source.observe(&|| true).unwrap();
    assert_eq!(observed.identity.as_ref(), Some(connection.identity()));
    assert_eq!(observed.profile_error, Some(ProfileError::BindingMismatch));
    assert!(observed.sessions.is_empty());
    server.join().unwrap();
    assert_eq!(
        observed.error.as_deref(),
        Some("The profile or machine has changed. Check this profile in Settings → Profiles.")
    );
}
