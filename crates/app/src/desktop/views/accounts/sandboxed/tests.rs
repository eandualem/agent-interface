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
    let sandboxed = "/api/profile/accounts/status?runtime=claude&sandboxed=true";
    server.route(
        "GET",
        sandboxed,
        FakeReply::ok(json!({
            "schema_version": 1, "profile_id": server.profile_id(),
            "instance_id": "instance-switch", "runtime": "claude", "storage": "present",
            "sandboxed": true, "replace_available": true
        })),
    );
    // Another client removed the login after the row read it.
    let missing =
        json!({"detail": {"code": "conflict", "reason": "login_missing", "message": "gone"}});
    server.route(
        "POST",
        "/api/profile/accounts/sign-in",
        FakeReply::json(409, missing),
    );
    let connection = server.connection();
    let (login, cx) = cx.add_window_view(|_, cx| Login::new(connection, cx));
    cx.run_until_parked();
    server.wait_for_request(0, "GET", sandboxed);
    cx.run_until_parked();

    // The login is switched only once confirmed.
    login.update(cx, |login, cx| {
        assert!(login.row.replaceable);
        login.confirm(true, cx);
        assert!(login.row.confirming);
        // A read of the login withdraws the confirmation and, until it
        // answers, the switch.
        login.row.start_read();
        assert!(!login.row.confirming);
        let cursor = login.row.reads;
        login.sign_in(true, cx);
        assert!(!login.row.starting);
        login
            .row
            .finish_read(cursor, (("Signed in (login stored)".into(), None), true));
        // Nor does its answer bring the switch back before it is confirmed again.
        login.sign_in(true, cx);
        assert!(!login.row.starting);
        login.confirm(true, cx);
    });
    let cursor = server.request_cursor();
    login.update(cx, |login, cx| login.sign_in(true, cx));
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
    login.read_with(cx, |login, _| {
        assert!(!login.row.confirming);
        assert_eq!(
            login.row.refused.as_deref(),
            Some("There was no login to switch from, so the switch didn't start.")
        );
        assert_eq!(
            login.row.stored.as_ref().map(|(label, _)| label.as_str()),
            Some("Signed in (login stored)")
        );
    });

    // Its sign-in pane closing reads the store again, and the refusal no
    // longer holds.
    let cursor = server.request_cursor();
    login.update(cx, |login, cx| {
        login.sign_in_ended(cx);
        assert_eq!(login.row.refused, None);
    });
    cx.run_until_parked();
    server.wait_for_request(cursor, "GET", sandboxed);
}
