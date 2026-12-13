use super::*;

#[test]
fn only_the_latest_read_of_a_stored_login_is_shown() {
    let said = |said: &str| ((said.to_owned(), None), false);
    let mut row = Row::default();
    let first = row.start_read();
    let second = row.start_read();
    assert_eq!(row.stored, None, "the row says it is reading");
    // The later read answers first; the earlier one, arriving after, is old.
    row.finish_read(second, said("Signed in (login stored)"));
    row.finish_read(first, said("Not signed in"));
    assert_eq!(row.stored, Some(said("Signed in (login stored)").0));
    // A read that is the latest when it answers is shown.
    let third = row.start_read();
    row.finish_read(third, said("Not signed in"));
    assert_eq!(row.stored, Some(said("Not signed in").0));
}

#[gpui::test]
fn switching_the_sandboxed_claude_account_asks_first_and_words_core_s_reason(
    cx: &mut gpui::TestAppContext,
) {
    use crate::desktop::tests::{FakeCore, FakeReply};
    use serde_json::json;
    crate::desktop::tests::allow_external_wakes(cx);

    let server = FakeCore::start("switch");
    let status = |runtime: &str, extra: serde_json::Value| {
        let mut reply = json!({
            "schema_version": 1, "profile_id": server.profile_id(),
            "instance_id": "instance-switch", "runtime": runtime, "storage": "present"
        });
        reply
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        FakeReply::ok(reply)
    };
    for runtime in ["claude", "codex", "antigravity"] {
        let path = format!("/api/profile/accounts/status?runtime={runtime}");
        server.route("GET", &path, status(runtime, json!({})));
    }
    let sandboxed = "/api/profile/accounts/status?runtime=claude&sandboxed=true";
    server.route(
        "GET",
        sandboxed,
        status(
            "claude",
            json!({"sandboxed": true, "replace_available": true}),
        ),
    );
    // Another client removed the login after the row read it.
    let missing =
        json!({"detail": {"code": "conflict", "reason": "login_missing", "message": "gone"}});
    server.route(
        "POST",
        "/api/profile/accounts/sign-in",
        FakeReply::json(409, missing),
    );
    let tmux = server.connection().tmux_socket().to_path_buf();
    let profile = Profile::parse(
        &serde_json::to_vec(&json!({
            "state": "serving", "protocol_version": 2,
            "core_version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
            "profile_id": server.profile_id(), "display_name": "switch",
            "instance_id": "instance-switch",
            "machine": {"id": "machine-switch", "name": "laptop"}, "home": true,
            "socket": tmux.parent().unwrap().join("api.sock"), "tmux_socket": tmux,
            "credential_reference": {"type": "socket"}, "accounts": "own"
        }))
        .unwrap(),
    )
    .unwrap();
    let (section, cx) = cx.add_window_view(|_, cx| Section::new(profile, cx));
    cx.run_until_parked();
    server.wait_for_request(0, "GET", sandboxed);
    cx.run_until_parked();

    // Only the sandboxed agents' login can be switched, and only once confirmed.
    section.update(cx, |section, cx| {
        assert!(section.rows[1].replaceable);
        assert!(!section.rows[0].replaceable);
        section.confirm(0, true, cx);
        assert!(!section.rows[0].confirming);
        section.confirm(1, true, cx);
        assert!(section.rows[1].confirming);
        // A read of the login withdraws the confirmation and, until it
        // answers, the switch.
        section.rows[1].start_read();
        assert!(!section.rows[1].confirming);
        let cursor = section.rows[1].reads;
        section.sign_in(1, true, cx);
        assert!(!section.rows[1].starting);
        section.rows[1].finish_read(cursor, (("Signed in (login stored)".into(), None), true));
        // Nor does its answer bring the switch back before it is confirmed again.
        section.sign_in(1, true, cx);
        assert!(!section.rows[1].starting);
        section.confirm(1, true, cx);
    });
    let cursor = server.request_cursor();
    section.update(cx, |section, cx| section.sign_in(1, true, cx));
    cx.run_until_parked();
    let asked = server.wait_for_request(cursor, "POST", "/api/profile/accounts/sign-in");
    assert_eq!(
        asked.json(),
        json!({"schema_version": 1, "runtime": "claude", "sandboxed": true, "replace": true})
    );
    // The refusal is worded by the app, in the past, as the row reads its
    // store again and may find the login another client stored since.
    server.wait_for_request(cursor, "GET", sandboxed);
    cx.run_until_parked();
    section.read_with(cx, |section, _| {
        assert!(!section.rows[1].confirming);
        assert_eq!(
            section.rows[1].refused.as_deref(),
            Some("There was no login to switch from, so the switch didn't start.")
        );
        assert_eq!(
            section.rows[1]
                .stored
                .as_ref()
                .map(|(label, _)| label.as_str()),
            Some("Signed in (login stored)")
        );
    });

    // The profile's own Claude Code sign-in ending leaves that refusal,
    // which is about the other store.
    section.update(cx, |section, cx| {
        section.sign_in_ended("claude", cx);
        assert!(section.rows[1].refused.is_some());
    });
    // The sandboxed sign-in pane closing reads that store again, and the
    // refusal no longer holds.
    let cursor = server.request_cursor();
    section.update(cx, |section, cx| {
        section.sign_in_ended("sandboxed-claude", cx);
        assert_eq!(section.rows[1].refused, None);
    });
    cx.run_until_parked();
    server.wait_for_request(cursor, "GET", sandboxed);
    // A refusal because a sign-in was running is told in the past once
    // either Claude Code sign-in ends, as the other may still run.
    section.update(cx, |section, cx| {
        section.rows[1].refused = Some("running".into());
        section.rows[1].refused_running = true;
        section.sign_in_ended("claude", cx);
        assert_eq!(section.rows[1].refused.as_deref(), Some(RAN));
        assert!(!section.rows[1].refused_running);
    });
}
