//! The guide left open while Core on this computer is upgraded.
use super::*;
use crate::desktop::tests::FakeReply;

#[gpui::test]
fn check_again_offers_a_start_without_a_sandbox_once_the_upgraded_core_takes_it(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, profile, connection, client) =
        setup_guide_fixture("choices-upgraded", &root, None, &[]);
    // The computer lacks it before the upgrade and after it.
    let check = json!({
        "ready": false,
        "missing": [{"what": "user_namespaces", "title": "Example title", "why": "Example reason.",
                     "command": null, "needs_password": true}],
        "command": null,
        "then": "nothing"
    });
    std::fs::write(root.join("sandbox.json"), check.to_string()).unwrap();
    let identity = connection.identity().clone();
    let (form, cx) = opened_guide(&root, (profile, connection, client), cx);
    // Press the main button, by its key. What it says then, whether a start
    // without a sandbox is offered, and whether the service was asked anew.
    let check_again = |cx: &mut gpui::VisualTestContext| {
        let cursor = server.request_cursor();
        cx.simulate_keystrokes("enter");
        settle(cx);
        let asked = server.requests()[cursor..]
            .iter()
            .any(|one| one.path == "/health");
        form.read_with(cx, |form, cx| {
            (form.sandbox_button(cx), form.offers_unsandboxed(cx), asked)
        })
    };
    let health = |started: &str| {
        let version = agent_interface_roster::profiles::MINIMUM_CORE.to_string();
        FakeReply::ok(json!({"version": version, "started": started}))
    };
    let missing = Some(("Check again", false));

    server.route("GET", "/health", health("2026-12-24T23:36:30.917857248Z"));
    assert_eq!(
        check_again(cx),
        (missing, false, true),
        "the old Core does not take it"
    );

    // Another run of Core, which names itself in both replies.
    let upgraded = json!({
        "protocol_version": 2,
        "core_version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
        "profile_id": identity.profile_id,
        "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5e",
        "machine": {"id": identity.installation_id, "name": "laptop"},
        "home": true,
        "capabilities": ["setup_agent_mode_v1"]
    });
    server.route("GET", "/api/profile", FakeReply::ok(upgraded));
    server.route("GET", "/health", health("2026-12-24T23:37:12.743784488Z"));
    let (button, offered, asked) = check_again(cx);
    assert_eq!((button, asked), (missing, true), "still no sandbox here");
    assert!(
        offered,
        "setup_agent_mode_v1, listed since the upgrade: Run without a sandbox"
    );
}
