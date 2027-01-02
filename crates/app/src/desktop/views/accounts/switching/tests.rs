use super::*;
use serde_json::json;

fn snapshot() -> Snapshot {
    serde_json::from_str(include_str!(
        "../../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap()
}

#[test]
fn only_a_pool_with_switch_fields_quota_and_an_alternative_offers_the_rule() {
    let mut pool = snapshot().runtimes.remove(0);
    assert!(available(&pool).is_none());
    pool.switching = Some(DefaultSwitching {
        auto_switch: None,
        last_default_switch: None,
    });
    assert!(available(&pool).is_some());
    pool.capabilities.quota = false;
    assert!(available(&pool).is_none());
    pool.capabilities.quota = true;
    pool.items.pop();
    assert!(available(&pool).is_none());
}

#[test]
fn the_next_account_and_the_last_change_come_from_core() {
    let snapshot = snapshot();
    let mut rule = AutoSwitch {
        used_pct: 95,
        next_account_id: None,
    };
    assert_eq!(next(&snapshot, &rule), "No other account has room");
    rule.next_account_id = Some("b".into());
    assert_eq!(next(&snapshot, &rule), "Next · Work Max");
    for (by, agent, used_pct, expected) in [
        ("agent", Some("Example"), None, "by Example"),
        ("owner", None, None, "by you"),
        ("automatic", None, Some(90), "at 90% used"),
    ] {
        let change = serde_json::from_value(json!({
            "at": "2026-12-19T09:55:00Z",
            "from_account_id": "a", "to_account_id": "b",
            "by": by, "agent": agent, "used_pct": used_pct
        }))
        .unwrap();
        let mut setting = DefaultSwitching {
            auto_switch: Some(rule.clone()),
            last_default_switch: Some(change),
        };
        let line = last(&snapshot, &setting).unwrap();
        assert!(line.starts_with(&format!("Default switched to Work Max {expected}, ")));
        setting.auto_switch = None;
        assert_eq!(last(&snapshot, &setting), (by != "owner").then_some(line));
    }
}

#[test]
fn the_manual_choice_warning_counts_the_fullest_active_account_window() {
    let now = words::parse("2026-12-19T09:55:00Z").unwrap();
    let mut quota: Quota = serde_json::from_value(json!({
        "fresh": true, "groups": [
            {"id": "default", "windows": [
                {"id": "week", "used_pct": 30},
                {"id": "session", "used_pct": 95},
                {"id": "month", "used_pct": 99, "disabled": true},
                {"id": "day", "used_pct": 100, "resets_at": "2026-12-19T09:54:00Z"}
            ]},
            {"id": "models", "windows": [{"id": "week", "used_pct": 98}]}
        ]
    }))
    .unwrap();
    assert!(at_limit(&quota, 95, now));
    assert!(!at_limit(&quota, 96, now));
    quota.groups.as_mut().unwrap().remove(0);
    assert!(at_limit(&quota, 98, now));
    quota.fresh = false;
    assert!(!at_limit(&quota, 98, now));
    quota.fresh = true;
    quota.groups = None;
    quota.week_used_pct = Some(100.0);
    assert!(!at_limit(&quota, 98, now));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn the_switch_saves_rereads_after_a_conflict_and_clears_against_the_new_revision(
    cx: &mut gpui::TestAppContext,
) {
    use crate::desktop::{
        tests::{FakeCore, FakeReply},
        views::test_core::BoundViewHarness,
    };
    use agent_interface_model::{View, ViewKind};
    const GET: &str = "/api/runtime-accounts?machine=machine-switch";
    const SET: &str = "/api/runtime-accounts/auto-switch/codex?machine=machine-switch";
    let read = |revision: u64, rule: serde_json::Value| {
        let mut data: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
        ))
        .unwrap();
        data["machine"] = "machine-switch".into();
        data["revision"] = (revision + 100).into();
        data["config_revision"] = revision.into();
        data["runtimes"][0]["auto_switch"] = rule;
        data["runtimes"][0]["last_default_switch"] = json!(null);
        FakeReply::ok(data)
    };
    let mut harness = BoundViewHarness::open_on(
        FakeCore::start_listing("switch", &["default_account_switch_v1"]),
        View::of(ViewKind::Usage),
        |core| core.route("GET", GET, read(11, json!(null))),
        |pane, _, cx| pane.make_quick(cx),
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    let settled = |h: &mut BoundViewHarness, revision| {
        h.wait_until(|_, cx| {
            let pane = accounts.read(cx);
            let held = pane.shown();
            pane.writable_here()
                && !held.asking
                && !held.reading
                && pane
                    .snapshot()
                    .is_some_and(|s| s.config_revision == revision)
        });
        h.draw();
    };
    settled(&mut harness, 11);
    harness.core.route(
        "PUT",
        SET,
        FakeReply::ok(json!({"revision":112, "config_revision":12})),
    );
    harness.core.route(
        "GET",
        GET,
        read(12, json!({"used_pct":95, "next_account_id":"b"})),
    );
    harness.click("auto-switch-codex");
    assert_eq!(
        harness.drive_until_request(0, "PUT", SET).json(),
        json!({"expected_revision":11,"used_pct":95})
    );
    settled(&mut harness, 12);

    // The owner changed the rule elsewhere while this menu was open.
    harness.click("switch-at-codex");
    let since = harness.core.requests().len();
    harness.core.route(
        "PUT",
        SET,
        FakeReply::json(
            409,
            json!({"detail":{
                "code":"conflict", "reason":"stale_revision", "current_revision":14,
                "message":"Refresh the account list before saving."
            }}),
        ),
    );
    harness.core.route(
        "GET",
        GET,
        read(14, json!({"used_pct":87, "next_account_id":null})),
    );
    harness.click("switch-used-90");
    assert_eq!(
        harness.drive_until_request(since, "PUT", SET).json(),
        json!({"expected_revision":12,"used_pct":90})
    );
    settled(&mut harness, 14);
    assert_eq!(
        harness
            .read(|_, cx| accounts.read(cx).notice.clone())
            .as_deref(),
        Some("Refresh the account list before saving.")
    );
    harness.click("switch-at-codex");
    harness.click("switch-used-87");

    let clear = format!("{SET}&expected_revision=14");
    harness.core.route(
        "DELETE",
        &clear,
        FakeReply::ok(json!({"revision":115,"config_revision":15})),
    );
    harness.core.route("GET", GET, read(15, json!(null)));
    harness.click("auto-switch-codex");
    assert!(
        harness
            .drive_until_request(since, "DELETE", &clear)
            .body
            .is_empty()
    );
    settled(&mut harness, 15);
    assert!(harness.visual.debug_bounds("switch-at-codex").is_none());
    harness.finish();
}
