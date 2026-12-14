use super::words;
use agent_interface_roster::profiles::runtime_accounts::{QuotaState, Snapshot};
use chrono::{TimeZone, Utc};

fn snapshot() -> Snapshot {
    serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json"
    ))
    .unwrap()
}

#[test]
fn rows_say_what_is_left_low_below_twenty_and_unknown_never_as_zero() {
    let mut snapshot = snapshot();
    let personal = snapshot.account("a").unwrap().clone();
    let left = words::week_left(&personal.quota);
    assert_eq!(left.text, "9% left");
    assert!(left.low);
    let work = snapshot.account("b").unwrap();
    assert_eq!(words::week_left(&work.quota).text, "78% left");
    assert!(!words::week_left(&work.quota).low);
    let quota = &mut snapshot.runtimes[0].items[1].quota;
    quota.week_used_pct = None;
    let unknown = words::week_left(quota);
    assert_eq!(
        (unknown.text.as_str(), unknown.fraction),
        ("Not known yet", None)
    );
    quota.state = QuotaState::SignedOut;
    assert!(words::week_left(quota).low);
}

#[test]
fn resets_read_as_a_countdown_for_the_session_and_a_date_for_the_week() {
    let snapshot = snapshot();
    let quota = &snapshot.account("a").unwrap().quota;
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 20, 0).unwrap();
    assert_eq!(words::session_reset(quota, now), "resets in 1 h 40 min");
    assert_eq!(words::week_reset(quota), "resets Mon 21 Dec, 00:00 UTC");
}

#[test]
fn the_low_card_names_the_next_account_and_its_threshold() {
    let snapshot = snapshot();
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    let policy = words::policy(snapshot.account("a").unwrap(), &snapshot, now);
    assert_eq!(policy.title, "Restart its agents on Work Max");
    assert!(
        policy
            .meta
            .starts_with("At 10% left they are told to save their place")
    );
    assert_eq!(policy.switch, Some(true));
    // Alone on its CLI, there is nowhere to restart.
    let mut alone = snapshot.clone();
    alone.runtimes[0].items.truncate(1);
    let policy = words::policy(alone.account("a").unwrap(), &alone, now);
    assert_eq!(policy.title, "Its agents stop when it runs out");
    assert_eq!(policy.switch, None);
}

#[test]
fn agents_read_their_next_account_and_how_they_follow_it() {
    let snapshot = snapshot();
    let writer = &snapshot.agents[0];
    assert_eq!(
        words::agent_account(writer, &snapshot),
        ("Personal", words::Follows::Default)
    );
    assert_eq!(words::agent_share(writer, &snapshot), Some(75.0));
    // Pinned to Personal while still running on Work Max.
    let editor = &snapshot.agents[1];
    assert_eq!(
        words::agent_account(editor, &snapshot),
        ("Personal", words::Follows::NextStart)
    );
    assert_eq!(words::agent_share(editor, &snapshot), Some(100.0));
}

#[gpui::test]
fn the_usage_view_opens_on_accounts_and_pins_against_the_shown_revision(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json"
    ))
    .unwrap();
    let machine = "machine-usage-accounts";
    let mut harness = BoundViewHarness::open(
        "usage-accounts",
        View::of(ViewKind::Usage),
        |core| {
            let mut snapshot = fixture.clone();
            snapshot["machine"] = machine.into();
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={machine}"),
                FakeReply::ok(snapshot),
            );
            core.route(
                "PUT",
                &format!("/api/runtime-accounts/bindings/r1?machine={machine}"),
                FakeReply::ok(serde_json::json!({ "revision": 105, "config_revision": 43 })),
            );
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|accounts| accounts.read(cx).snapshot.is_some())
    });
    harness.draw();
    // Opened on Accounts, the tokens are not read.
    assert_eq!(harness.read(|pane, _| pane.usage_tab), super::Tab::Accounts);
    assert!(
        !harness
            .core
            .requests()
            .iter()
            .any(|request| request.path.starts_with("/api/usage"))
    );
    harness.update(|pane, _, cx| pane.show_usage_tab(super::Tab::Agents, cx));
    harness.draw();
    let since = harness.core.requests().len();
    harness.update(|pane, _, cx| {
        pane.accounts.clone().unwrap().update(cx, |accounts, cx| {
            accounts.send(
                super::Change::Pin {
                    registration_id: "r1".into(),
                    runtime: "codex".into(),
                    account: Some("b".into()),
                },
                cx,
            )
        })
    });
    let put = harness.drive_until_request(
        since,
        "PUT",
        &format!("/api/runtime-accounts/bindings/r1?machine={machine}"),
    );
    assert_eq!(
        put.json(),
        serde_json::json!({
            "runtime": "codex",
            "pinned_account_id": "b",
            "expected_revision": 42,
        })
    );
    harness.finish();
}
