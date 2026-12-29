use super::words;
use agent_interface_roster::profiles::runtime_accounts::{
    Account, AlertKind, BindingKind, Pool, Quota, QuotaState, Snapshot,
};
use chrono::{TimeZone, Utc};

/// An account's lines on the Accounts tab at `now`, each as "group |
/// session | week | resets", a cell that is not plain with its level.
fn drawn(account: &Account, now: chrono::DateTime<Utc>) -> Vec<String> {
    let cell = |reading: &Option<words::Reading>| match reading {
        None => "-".to_owned(),
        Some(reading) => match reading.level {
            words::Level::Fine | words::Level::Off => reading.figure.clone(),
            words::Level::Low => format!("{} low", reading.figure),
            words::Level::Out => format!("{} out", reading.figure),
            words::Level::Stale => format!("{} stale", reading.figure),
        },
    };
    words::lines(account, now)
        .iter()
        .map(|line| {
            format!(
                "{} | {} | {} | {}",
                line.group,
                cell(&line.session),
                cell(&line.week),
                line.resets
            )
        })
        .collect()
}

/// Press the Usage header's machine select, which opens its menu of the
/// profile's machines or closes it, and draw.
fn press_machines(harness: &mut super::super::test_core::BoundViewHarness) {
    let at = harness.visual.debug_bounds("usage-machine").unwrap();
    harness
        .visual
        .simulate_click(at.center(), gpui::Modifiers::none());
    harness.draw();
}

fn snapshot() -> Snapshot {
    serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn restart_reply_from_accounts_leaves_linux_workers_available() {
    use super::{Change, Failure, Selection};
    use crate::desktop::{tests::FakeReply, views::dispatch_tests::two_slow_requests};

    let answers = two_slow_requests("restart", |executor, core, name| {
        let mut snapshot: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
        ))
        .unwrap();
        snapshot["agents"][1]["agent"] = name.into();
        core.route(
            "GET",
            "/api/runtime-accounts?machine=m1",
            FakeReply::ok(snapshot),
        );
        let restart = Change::Restart {
            selection: Selection {
                registration_id: "r2".into(),
                runtime: "codex".into(),
                mode: "unsandboxed".into(),
                next_account_id: "a".into(),
            },
        };
        super::Pane::dispatch_change(restart, executor, core.connection(), "m1".into(), 42)
    });
    for answer in answers {
        assert!(matches!(answer, Err(Failure::Refused(_))));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn two_slow_account_removals_leave_linux_workers_available() {
    use super::{Change, Failure};
    use crate::desktop::views::dispatch_tests::two_slow_answers;

    let answers = two_slow_answers(
        "DELETE",
        |name| format!("/api/runtime-accounts/{name}?machine=m1&expected_revision=42"),
        |executor, core, name| {
            let remove = Change::Remove(name.into());
            super::Pane::dispatch_change(remove, executor, core.connection(), "m1".into(), 42)
        },
    );
    for answer in answers {
        assert!(matches!(answer, Err(Failure::Refused(_))));
    }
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
        ("Not reported", None)
    );
    quota.state = QuotaState::SignedOut;
    assert!(words::week_left(quota).low);
}

#[test]
fn a_last_known_allowance_does_not_raise_an_alert_or_erase_attribution() {
    let mut snapshot = snapshot();
    let quota = &mut snapshot.runtimes[0].items[0].quota;
    quota.state = QuotaState::Unknown;
    quota.fresh = false;
    quota.session_used_pct = None;
    assert_eq!(words::session_left(quota).fraction, None);
    assert_eq!(words::week_left(quota).fraction, Some(0.09));
    let badge = super::pane_account(&snapshot, "r1", "codex", true).unwrap();
    assert_eq!(badge.tip, "Runs on Personal · Last known 9% left this week");
    assert!(!badge.low);
    assert_eq!(
        words::agent_share(&snapshot.agents[0], &snapshot),
        Some(75.0)
    );
}

#[test]
fn a_pane_names_the_account_its_agent_runs_on_now_never_the_one_it_moves_to() {
    let mut snapshot = snapshot();
    let account = |snapshot: &Snapshot, registration_id| {
        super::pane_account(snapshot, registration_id, "codex", true)
    };
    // Low this week: in the attention colour.
    assert_eq!(
        account(&snapshot, "r1"),
        Some(super::PaneAccount {
            tag: Some("Personal".into()),
            next: None,
            uses: vec![
                super::PaneUse {
                    name: "Session",
                    left: 0.66,
                    low: false,
                    again: String::new(),
                },
                super::PaneUse {
                    name: "Week",
                    left: 0.09,
                    low: true,
                    again: String::new(),
                },
            ],
            scoped: Vec::new(),
            tip: "Runs on Personal · 9% left this week".into(),
            low: true,
            sign_in: None,
            show: None,
            machine: snapshot.machine.clone(),
            accounts: vec![
                super::PaneChoice {
                    id: "a".into(),
                    name: "Personal".into(),
                    left: Some(0.09),
                    again: String::new(),
                    on: true,
                },
                super::PaneChoice {
                    id: "b".into(),
                    name: "Work Max".into(),
                    left: Some(0.78),
                    again: String::new(),
                    on: false,
                },
            ],
        })
    );
    // Pinned to Personal from its next start, it still runs on Work Max,
    // and says where it moves.
    let editor = account(&snapshot, "r2").unwrap();
    assert_eq!(
        (editor.tag.as_deref(), editor.next.as_deref(), editor.low),
        (Some("Work Max"), Some("Personal"), false)
    );
    // Its menu checks the account it moves to.
    let on: Vec<_> = editor.accounts.iter().map(|choice| choice.on).collect();
    assert_eq!(on, [true, false]);
    // Low this session alone: the session is named.
    snapshot.runtimes[0].items[1].quota.session_used_pct = Some(95.0);
    assert_eq!(
        account(&snapshot, "r2").unwrap().tip,
        "Runs on Work Max · 5% left this session"
    );
    let work = snapshot.account("b").unwrap();
    assert_eq!(words::state_tag(&work.quota), Some("Low"));
    // A session alone is still a reading.
    let mut alone = work.quota.clone();
    (alone.week_used_pct, alone.week_resets_at) = (None, None);
    assert_eq!(words::state_tag(&alone), Some("Low"));
    // Nothing low: the pane reads the week as the row does, not whichever
    // window has less left.
    snapshot.runtimes[0].items[1].quota.session_used_pct = Some(40.0);
    assert_eq!(
        account(&snapshot, "r2").unwrap().tip,
        "Runs on Work Max · 78% left this week"
    );
    // Limited marks both windows low: the one used up is named.
    let quota = &mut snapshot.runtimes[0].items[1].quota;
    (quota.state, quota.session_used_pct) = (QuotaState::Limited, Some(100.0));
    assert_eq!(
        account(&snapshot, "r2").unwrap().tip,
        "Runs on Work Max · Used up this session"
    );
    // Another CLI's binding, or none known: no badge.
    assert_eq!(super::pane_account(&snapshot, "r1", "claude", true), None);
    snapshot.agents[0].effective_account_id = None;
    assert_eq!(account(&snapshot, "r1"), None);
}

/// A signed-out account in a pane's account menu says no time it is full
/// again: it is not, until it is signed in.
#[test]
fn a_signed_out_account_in_a_panes_menu_is_never_full_again() {
    let mut snapshot = snapshot();
    let later = (Utc::now() + chrono::Duration::days(2)).to_rfc3339();
    for item in &mut snapshot.runtimes[0].items {
        item.quota.week_resets_at = Some(later.clone());
    }
    snapshot.runtimes[0].items[1].quota.state = QuotaState::SignedOut;
    let menu = super::pane_account(&snapshot, "r1", "codex", true).unwrap();
    let again: Vec<_> = menu.accounts.iter().map(|choice| &choice.again).collect();
    assert!(again[0].starts_with("Full again"), "{again:?}");
    assert!(again[1].is_empty(), "{again:?}");
}

#[test]
fn a_pane_leaves_out_a_name_its_cli_gave_while_the_cli_has_no_other_account() {
    let mut snapshot = snapshot();
    let tag = |snapshot: &Snapshot| {
        super::pane_account(snapshot, "r1", "codex", true)
            .unwrap()
            .tag
    };
    snapshot.runtimes[0].items[0].label = "Codex 2".into();
    // Beside another account, said without the CLI's name.
    assert_eq!(tag(&snapshot).as_deref(), Some("2"));
    // So is the account it moves to.
    snapshot.runtimes[0].items[1].label = "Codex 3".into();
    snapshot.agents[0].next_account_id = Some("b".into());
    let moves = super::pane_account(&snapshot, "r1", "codex", true).unwrap();
    assert_eq!(moves.next.as_deref(), Some("3"));
    snapshot.agents[0].next_account_id = Some("a".into());
    snapshot.runtimes[0].items.truncate(1);
    // Low, it is said all the same: its colour is the header's warning.
    assert_eq!(tag(&snapshot).as_deref(), Some("2"));
    snapshot.runtimes[0].items[0].quota.week_used_pct = Some(10.0);
    assert_eq!(tag(&snapshot), None);
    // A name its owner gave is always said.
    snapshot.runtimes[0].items[0].label = "Personal".into();
    assert_eq!(tag(&snapshot).as_deref(), Some("Personal"));
}

#[test]
fn a_window_is_full_again_in_hours_within_a_day_and_on_a_day_after() {
    let now = Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap();
    let again = |at: &str| words::again(Some(at), &now);
    assert_eq!(again("2026-12-22T12:36:00Z"), "2h 36m");
    assert_eq!(again("2026-12-22T12:00:00Z"), "2h");
    assert_eq!(again("2026-12-22T10:40:00Z"), "40m");
    assert_eq!(again("2026-12-26T00:00:00Z"), "Sat");
    assert_eq!(again("2026-12-22T09:00:00Z"), "");
    // The day is the person's own: west of UTC, that midnight is Friday.
    let west = now.with_timezone(&chrono::FixedOffset::west_opt(5 * 3600).unwrap());
    assert_eq!(words::again(Some("2026-12-26T00:00:00Z"), &west), "Fri");
    // As a sentence on an account in the menu: a time from now, or a day.
    let full = |at: &str| words::full_again(Some(at), &now);
    assert_eq!(full("2026-12-22T12:36:00Z"), "Full again in 2h 36m");
    assert_eq!(full("2026-12-26T00:00:00Z"), "Full again Sat");
    assert_eq!(full("2026-12-22T09:00:00Z"), "");
}

#[test]
fn a_pane_offers_sign_in_for_a_signed_out_account_or_a_first_one_where_core_can() {
    let mut snapshot = snapshot();
    let offer = |snapshot: &Snapshot, local| {
        super::pane_account(snapshot, "r1", "codex", local).and_then(|account| account.sign_in)
    };
    let capabilities = |snapshot: &mut Snapshot, sign_in, renew| {
        let capabilities = &mut snapshot.runtimes[0].capabilities;
        (capabilities.sign_in, capabilities.renew.supported) = (sign_in, renew);
    };
    capabilities(&mut snapshot, true, true);
    // Signed in: nothing to offer.
    assert_eq!(offer(&snapshot, true), None);
    // Signed out: on its machine, where Core can renew it from the app.
    snapshot.runtimes[0].items[0].quota.state = QuotaState::SignedOut;
    assert_eq!(offer(&snapshot, true), Some(snapshot.machine.clone()));
    // Where it can't, the pane leads to the account in Usage instead.
    let show = |snapshot: &Snapshot, local| {
        super::pane_account(snapshot, "r1", "codex", local).and_then(|account| account.show)
    };
    let account = Some((snapshot.machine.clone(), "a".to_owned()));
    assert_eq!(show(&snapshot, true), None);
    snapshot.runtimes[0].capabilities.remote_sign_in = None;
    assert_eq!(offer(&snapshot, false), None);
    assert_eq!(show(&snapshot, false), account);
    capabilities(&mut snapshot, true, false);
    assert_eq!(offer(&snapshot, true), None);
    assert_eq!(show(&snapshot, true), account);

    // No account yet: only the CLI's first on the machine is offered.
    snapshot.agents[0].effective_account_id = None;
    snapshot.agents[0].next_account_id = None;
    snapshot.agents[0].pinned_account_id = None;
    assert_eq!(offer(&snapshot, true), None);
    snapshot.runtimes[0].items.clear();
    let first = super::pane_account(&snapshot, "r1", "codex", true).unwrap();
    assert_eq!(
        (first.tag.as_deref(), first.tip.as_str(), first.low),
        (
            Some("No account"),
            "Codex has no account on this machine yet",
            true
        )
    );
    assert_eq!(first.sign_in, Some(snapshot.machine.clone()));
    capabilities(&mut snapshot, false, false);
    assert_eq!(offer(&snapshot, true), None);
}

#[test]
fn a_line_says_the_week_by_its_date_and_a_spent_session_by_its_countdown() {
    let mut snapshot = snapshot();
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 20, 0).unwrap();
    let line = |snapshot: &Snapshot, now| words::lines(snapshot.account("a").unwrap(), now);
    assert_eq!(
        drawn(snapshot.account("a").unwrap(), now),
        [" | 66% | 9% low | Mon 21 Dec"]
    );
    let read = line(&snapshot, now).remove(0);
    assert_eq!(
        read.session.unwrap().tip,
        "This session \u{b7} 66% left \u{b7} resets in 1 h 40 min"
    );
    assert_eq!(
        read.resets_tip,
        "Week resets Mon 21 Dec, 00:00 UTC \u{b7} Session resets Mon 14 Dec, 12:00 UTC"
    );
    // A reset already past is an old reading: it says nothing.
    let later = now + chrono::Duration::hours(3);
    let read = line(&snapshot, later).remove(0);
    assert_eq!(read.session.unwrap().tip, "This session \u{b7} 66% left");
    assert_eq!(read.resets_tip, "Week resets Mon 21 Dec, 00:00 UTC");
    // The session spent, the line works again when it resets.
    snapshot.runtimes[0].items[0].quota.session_used_pct = Some(100.0);
    assert_eq!(
        drawn(snapshot.account("a").unwrap(), now),
        [" | 0% out | 9% low | in 1 h 40 min"]
    );
    // Both spent: when the later of the two does.
    snapshot.runtimes[0].items[0].quota.week_used_pct = Some(100.0);
    assert_eq!(
        drawn(snapshot.account("a").unwrap(), now),
        [" | 0% out | 0% out | Mon 21 Dec"]
    );
}

#[test]
fn an_inherited_account_names_the_initiator_and_only_reports_a_real_move() {
    use serde_json::{Value, json};

    let snapshot = snapshot();
    let read = |row: &Value| {
        let member = serde_json::from_value(row.clone()).unwrap();
        words::agent_cell(&member, &snapshot)
    };
    let choice = |row: &Value| {
        let member = serde_json::from_value(row.clone()).unwrap();
        words::follow_choice(&member, &snapshot.runtimes[0], &snapshot)
    };
    let mut row = json!({
        "agent": "member", "registration_id": "r3", "runtime": "codex",
        "binding": "managed", "pinned_account_id": null,
        "effective_account_id": "a", "next_account_id": "a"
    });
    let legacy = read(&row);
    assert_eq!(legacy.primary, "Use default");
    let mut fixed = row.clone();
    fixed["pinned_account_id"] = json!("a");
    let pin = read(&fixed);
    assert_eq!(choice(&fixed), "Use default · Personal");
    fixed["next_account_source"] = json!("pin");
    assert_eq!(read(&fixed), pin);
    assert_eq!(choice(&fixed), "No fixed account");
    assert!(pin.pinned);
    row["next_account_source"] = json!("default");
    assert_eq!(read(&row), legacy);
    assert_eq!(choice(&row), "Use default · Personal");
    row["next_account_from"] = json!({"registration_id": "r2", "agent": "editor"});
    row["next_account_source"] = json!("future_source");
    assert_eq!(read(&row), legacy);
    assert_eq!(choice(&row), "Use default · Personal");

    // The member already runs on the initiator's account. The CLI default differs.
    row["next_account_source"] = json!("swarm_initiator");
    row["effective_account_id"] = json!("b");
    row["next_account_id"] = json!("b");
    let cell = read(&row);
    assert_eq!(cell.primary, "Same as editor");
    assert_eq!(cell.secondary, "Work Max");
    assert!(cell.inherited && !cell.pinned && cell.moves.is_none());
    assert_eq!(choice(&row), "Same as editor · Work Max");

    row["effective_account_id"] = json!("a");
    row["pending_until_restart"] = json!(true);
    assert_eq!(
        read(&row).moves.as_deref(),
        Some("Running · Personal · Next start · Work Max")
    );
    row["next_account_id"] = Value::Null;
    assert_eq!(read(&row).secondary, "No managed account");
    assert_eq!(choice(&row), "Same as editor · No managed account");
}

#[test]
fn agents_read_what_they_run_on_now_and_what_they_move_to() {
    let snapshot = snapshot();
    let writer = &snapshot.agents[0];
    let cell = words::agent_cell(writer, &snapshot);
    assert_eq!(
        (cell.primary.as_str(), cell.secondary.as_str()),
        ("Use default", "Personal")
    );
    assert!(!cell.pinned && cell.moves.is_none());
    assert_eq!(words::agent_share(writer, &snapshot), Some(75.0));
    // Pinned to Personal while still running on Work Max.
    let editor = &snapshot.agents[1];
    assert_eq!(words::agent_share(editor, &snapshot), Some(100.0));
    let cell = words::agent_cell(editor, &snapshot);
    assert!(cell.pinned);
    assert_eq!(
        (cell.primary.as_str(), cell.secondary.as_str()),
        ("Personal", "Fixed")
    );
    assert_eq!(
        cell.moves.as_deref(),
        Some("Running · Work Max · Next start · Personal")
    );
    assert_eq!(words::quota_account(editor), Some("b"));
    // Running with no account confirmed, and none to start on.
    let mut guest = writer.clone();
    (guest.effective_account_id, guest.next_account_id) = (None, None);
    guest.binding = BindingKind::Unknown;
    assert_eq!(
        words::agent_cell(&guest, &snapshot).moves.as_deref(),
        Some("Current account unknown · Next start · No managed account")
    );
    // Its mode is the one it starts in; a running session that keeps
    // another until it restarts is named first.
    assert_eq!(words::agent_mode(&guest), "sandboxed");
    let mut switched = guest.clone();
    switched.live_mode = Some("unsandboxed".into());
    assert_eq!(words::agent_mode(&switched), "sandboxed");
    switched.mode_pending_until_restart = true;
    assert_eq!(
        words::agent_mode(&switched),
        "unsandboxed now, sandboxed from next start"
    );
    // A change that waits with no running mode named is not the mode set.
    switched.live_mode = None;
    assert_eq!(
        words::agent_mode(&switched),
        "running mode not known, sandboxed from next start"
    );
    // Without a default or a pin, no account is selected.
    let mut guest = guest.clone();
    guest.mode = "unsandboxed".into();
    let mut reported = snapshot.clone();
    reported.runtimes[0].runtime = guest.runtime.clone();
    reported.runtimes[0].default_account_id = None;
    assert_eq!(
        words::follow_choice(&guest, &reported.runtimes[0], &reported),
        "Use default (none set)"
    );
    assert_eq!(
        words::agent_cell(&guest, &reported).secondary,
        "No managed account selected"
    );
    // A share is the running account's: none while stopped, whatever it
    // starts on next.
    let mut stopped = writer.clone();
    stopped.effective_account_id = None;
    stopped.binding = BindingKind::Stopped;
    assert_eq!(words::agent_share(&stopped, &snapshot), None);
    // Yet it used the account this week, so it is not folded as unused;
    // one Core lists on no account is.
    assert!(!words::unused_this_week(&stopped, &snapshot.runtimes[0]));
    let mut idle = stopped.clone();
    idle.registration_id = "never-ran".into();
    assert!(words::unused_this_week(&idle, &snapshot.runtimes[0]));
    // Core counts each mode an agent ran in apart: after a switch in the
    // week its share is both, and unknown when either can't be told.
    let mut switched = snapshot.clone();
    let mut earlier = switched.runtimes[0].items[0].usage_by_agent[0].clone();
    (earlier.mode, earlier.share_pct) = ("unsandboxed".into(), Some(5.0));
    switched.runtimes[0].items[0].usage_by_agent.push(earlier);
    assert_eq!(words::agent_share(writer, &switched), Some(80.0));
    // So the account lists it once, by that sum.
    let listed = |snapshot: &Snapshot| -> Vec<_> {
        let account = &snapshot.runtimes[0].items[0];
        words::shares(account)
            .into_iter()
            .map(|(share, pct)| (pct, words::share_note(share, account, snapshot)))
            .collect()
    };
    let others = snapshot.runtimes[0].items[0].usage_by_agent.len() - 1;
    assert_eq!(listed(&switched).len(), others + 1);
    assert_eq!(listed(&switched)[0], (Some(80.0), None));
    // Another registration under the same name is another agent's use: it
    // keeps its own row, which says it isn't one the machine has now.
    let mut again = switched.clone();
    let last = again.runtimes[0].items[0]
        .usage_by_agent
        .last_mut()
        .unwrap();
    last.registration_id = "r1-before".into();
    assert_eq!(listed(&again).len(), others + 2);
    assert_eq!(listed(&again)[0], (Some(75.0), None));
    assert!(listed(&again).contains(&(Some(5.0), Some("no longer registered here"))));
    switched.runtimes[0].items[0]
        .usage_by_agent
        .last_mut()
        .unwrap()
        .share_pct = None;
    assert_eq!(words::agent_share(writer, &switched), None);
    // Running on a login Core hasn't verified: never named by its next.
    let mut unknown = writer.clone();
    (unknown.binding, unknown.effective_account_id) = (BindingKind::Unknown, None);
    assert_eq!(
        words::agent_cell(&unknown, &snapshot).moves.as_deref(),
        Some("Current account unknown · Next start · Personal")
    );
    assert!(super::restartable(&snapshot, &unknown));
    assert!(!super::restartable(&snapshot, &stopped));
    // Restart now only where its CLI runs agents on Core's accounts in
    // the agent's mode.
    assert!(super::restartable(&snapshot, editor));
    // Not while a change of mode waits: Core refuses a restart onto an
    // account then, and the row says so instead.
    let mut switching = editor.clone();
    switching.mode_pending_until_restart = true;
    assert!(!super::restartable(&snapshot, &switching));
    assert!(super::can_move(&snapshot, &switching));
    let mut sandboxed_only = snapshot.clone();
    sandboxed_only.runtimes[0].capabilities.managed_modes = vec!["sandboxed".into()];
    assert!(!super::restartable(&sandboxed_only, editor));
    // The same account can serve both bindings. An unsandboxed launch
    // uses the mode advertised by Core even for a newly managed CLI.
    let mut shared = snapshot.clone();
    shared.runtimes[0].runtime = "opencode".into();
    for account in &mut shared.runtimes[0].items {
        account.runtime = "opencode".into();
    }
    for binding in &mut shared.agents {
        binding.runtime = "opencode".into();
        binding.effective_account_id = Some("a".into());
    }
    assert!(!super::restartable(&shared, &shared.agents[1]));
    shared.agents[1].next_account_id = Some("b".into());
    assert!(super::restartable(&shared, &shared.agents[1]));
    assert_eq!(words::agent_share(&shared.agents[1], &shared), Some(25.0));
    // Nor without an account of its CLI to start on.
    let mut nowhere = editor.clone();
    nowhere.next_account_id = None;
    assert!(!super::restartable(&snapshot, &nowhere));
}

#[test]
fn a_limited_account_keeps_each_windows_reading_and_unknown_resets_say_nothing() {
    let mut snapshot = snapshot();
    let quota = &mut snapshot.runtimes[0].items[1].quota;
    quota.state = QuotaState::Limited;
    quota.session_used_pct = Some(100.0);
    let (session, week) = (words::session_left(quota), words::week_left(quota));
    assert_eq!((session.text.as_str(), session.low), ("Used up", true));
    // Each window by its own level: the tag says the account waits.
    assert_eq!((week.text.as_str(), week.low), ("78% left", false));
    quota.week_used_pct = None;
    assert_eq!(
        (
            words::week_left(quota).text.as_str(),
            words::week_left(quota).fraction
        ),
        ("Limited", None)
    );
    // A reading stands while the account's state isn't known.
    quota.state = QuotaState::Unknown;
    quota.week_used_pct = Some(91.0);
    assert_eq!(words::week_left(quota).text, "9% left");
    let unknown: Quota = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/quota-unknown.json"
    ))
    .unwrap();
    snapshot.runtimes[0].items[1].quota = unknown;
    assert_eq!(
        drawn(snapshot.account("b").unwrap(), Utc::now()),
        ["Not read yet | - | - | "]
    );
}

/// A select says what happens when an account runs out in a few words; the
/// full sentence is its tooltip.
#[test]
fn a_strategy_reads_in_a_few_words_for_its_select() {
    use agent_interface_roster::profiles::runtime_accounts::{Strategy, Target};
    let short = words::strategy_short;
    assert_eq!(short(&Strategy::NotifyOnly, None), "Tell me");
    assert_eq!(short(&Strategy::StopAndWait, None), "Stop and wait");
    let target = Target {
        runtime: "codex".into(),
        account_id: "b".into(),
        label: "Work Max".into(),
        model: Some("gpt-example".into()),
    };
    let account = Strategy::SwitchAccount {
        target_account_id: "b".into(),
    };
    assert_eq!(short(&account, Some(&target)), "Move to Work Max");
    // An account Core no longer names is still said to be one.
    assert_eq!(short(&account, None), "Move to another account");
    let cli = Strategy::SwitchCli {
        runtime: "codex".into(),
        model: "gpt-example".into(),
        target_account_id: "b".into(),
    };
    assert_eq!(
        short(&cli, Some(&target)),
        "Move to Codex \u{b7} Work Max (gpt-example)"
    );
}

/// A CLI that isn't on a machine, or is too old there, is named with the
/// machine, not blamed as unable to launch; the picker on another machine
/// says why not from here before why not at all.
#[test]
fn a_missing_or_old_cli_is_said_by_name_and_machine() {
    let mut snapshot = snapshot();
    let said = |snapshot: &Snapshot| words::pool_reason(&snapshot.runtimes[0], "srv1", false);
    snapshot.runtimes[0].capabilities.reason = Some("not_installed".into());
    assert_eq!(said(&snapshot).unwrap(), "Codex isn’t installed on srv1.");
    let caps = &mut snapshot.runtimes[0].capabilities;
    caps.reason = Some("unsupported_version".into());
    assert_eq!(
        said(&snapshot).unwrap(),
        "The Codex on srv1 is too old for managed accounts."
    );
    let caps = &mut snapshot.runtimes[0].capabilities;
    caps.installed_version = Some("0.176.0".into());
    caps.minimum_version = Some("0.177.4".into());
    assert_eq!(
        said(&snapshot).unwrap(),
        "Codex 0.176.0 is installed on srv1. Managed accounts need 0.177.4 or later."
    );
    // From another machine only Core's reason for that counts; an older
    // Core gives none, and the CLI and the machine are still named.
    let pool = &snapshot.runtimes[0];
    assert_eq!(words::sign_in_reason(pool, "srv1", false), None);
    assert_eq!(
        words::sign_in_blocked(pool, "srv1", false),
        "Codex accounts can’t be added on srv1 from another machine."
    );
    assert!(
        words::sign_in_reason(pool, "srv1", true)
            .unwrap()
            .starts_with("Codex 0.176.0 is installed on this ")
    );
    let too_old =
        "Agent Interface Core on srv1 is too old to add Codex accounts from another machine.";
    snapshot.runtimes[0].capabilities.remote_sign_in_reason = Some("peer_too_old".into());
    assert_eq!(
        words::sign_in_blocked(&snapshot.runtimes[0], "srv1", false),
        too_old
    );
    // With nothing else wrong there, the CLI's accounts say it too, though
    // not on the machine itself, nor once Core can add from here.
    let caps = &mut snapshot.runtimes[0].capabilities;
    caps.reason = None;
    caps.sign_in = true;
    caps.remote_sign_in = Some(false);
    assert_eq!(said(&snapshot).unwrap(), too_old);
    assert_eq!(
        words::pool_reason(&snapshot.runtimes[0], "srv1", true),
        None
    );
    snapshot.runtimes[0].capabilities.remote_sign_in = Some(true);
    assert_eq!(said(&snapshot), None);
}

/// An agent whose mode can't start on a kept account is told which modes
/// its CLI can there, else Core's reason, by CLI and machine.
#[test]
fn an_agents_mode_line_names_the_cli_the_machine_and_why() {
    let mut snapshot = snapshot();
    let said = |snapshot: &Snapshot, local| {
        words::mode_reason(&snapshot.runtimes[0], "unsandboxed", "srv1", local)
    };
    let caps = &mut snapshot.runtimes[0].capabilities;
    (caps.managed, caps.managed_modes) = (true, vec!["unsandboxed".into()]);
    assert_eq!(said(&snapshot, false), None);
    snapshot.runtimes[0].capabilities.managed_modes = vec!["sandboxed".into()];
    assert_eq!(
        said(&snapshot, false).unwrap(),
        "Codex starts with a managed account on srv1 only when sandboxed."
    );
    let caps = &mut snapshot.runtimes[0].capabilities;
    caps.managed = false;
    caps.reason = Some("not_installed".into());
    assert_eq!(
        said(&snapshot, false).unwrap(),
        "Codex isn’t installed on srv1."
    );
    // A Core that gives no reason: the CLI and the machine still.
    snapshot.runtimes[0].capabilities.reason = None;
    assert_eq!(
        said(&snapshot, false).unwrap(),
        "Codex can’t launch with a managed account on srv1."
    );
    let here = if cfg!(target_os = "macos") {
        "this Mac"
    } else {
        "this machine"
    };
    assert_eq!(
        said(&snapshot, true).unwrap(),
        format!("Codex can’t launch with a managed account on {here}.")
    );
}

/// That both modes share accounts is said only where every CLI with agents
/// is managed in both.
#[test]
fn shared_modes_claim_no_more_than_holds() {
    const REST: &str = "Changes apply at the next start.";
    let mut snapshot = snapshot();
    let with_agents = snapshot
        .runtimes
        .iter()
        .position(|pool| {
            snapshot
                .agents
                .iter()
                .any(|agent| agent.runtime == pool.runtime)
        })
        .unwrap();
    for pool in &mut snapshot.runtimes {
        pool.capabilities.managed = true;
        pool.capabilities.managed_modes = vec!["sandboxed".into(), "unsandboxed".into()];
    }
    assert_eq!(
        words::agents_lead(Some(&snapshot)),
        format!("Both modes use the same accounts. {REST}")
    );
    // A machine that never answered is no evidence.
    assert_eq!(words::agents_lead(None), REST);
    snapshot.runtimes[with_agents].capabilities.managed_modes = vec!["sandboxed".into()];
    assert_eq!(words::agents_lead(Some(&snapshot)), REST);
}

/// A read under way or failed is said under the windows still drawn, with
/// when they were read once they are no longer fresh.
#[test]
fn the_line_under_an_accounts_windows_says_a_read_under_way_and_how_old_they_are() {
    let mut snapshot = snapshot();
    let account = &mut snapshot.runtimes[0].items[0];
    account.quota.fresh = false;
    account.quota.checking = true;
    account.quota.observed_at = None;
    // Without a usable time the figures are still said to be old.
    for undated in [None, Some("yesterday".to_owned())] {
        account.quota.observed_at = undated;
        assert_eq!(
            words::under(account, true).unwrap(),
            "Checking what is left… What is shown is the last known."
        );
    }
    assert_eq!(
        words::under(account, false).unwrap(),
        "Checking what is left…"
    );
    account.quota.observed_at = Some("2026-12-14T09:59:00Z".into());
    assert_eq!(
        words::under(account, true).unwrap(),
        "Checking what is left… Last checked Mon 14 Dec, 09:59 UTC."
    );
    account.quota.checking = false;
    account.quota.unavailable_reason = Some("provider_error".into());
    assert_eq!(
        words::under(account, true).unwrap(),
        "Codex didn’t answer when asked what is left. Last checked Mon 14 Dec, 09:59 UTC."
    );
    // With no window drawn the line in their place says why.
    assert_eq!(
        words::under(account, false).unwrap(),
        "Last checked Mon 14 Dec, 09:59 UTC."
    );
    account.quota.unavailable_reason = None;
    account.quota.fresh = true;
    account.quota.groups = Some(Vec::new());
    assert_eq!(words::under(account, true), None);
}

/// Core's own account of what each CLI still needs: only one whose agents
/// have no account Core keeps, or whose accounts Core has not confirmed
/// who they are signed in as, is said; neither is said to be moved by Core.
#[test]
fn a_cli_says_what_it_still_needs_before_core_keeps_its_accounts() {
    #[derive(serde::Deserialize)]
    struct Page {
        entries: Vec<agent_interface_roster::profiles::runtime_accounts::Migration>,
    }
    let page: Page = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/auth-migration.json"
    ))
    .unwrap();
    let said: Vec<_> = page
        .entries
        .iter()
        .map(|entry| words::migration_note(entry, "srv1", false))
        .collect();
    // Each machine's four CLIs in turn: only Codex on the first, not yet
    // confirmed, and Claude Code on the second, with no account, speak.
    let record = "Agent Interface Core hasn’t confirmed who every Codex account on srv1 is signed in as. They keep working as they are. If some were added before it recorded that, run “agent-interface runtimes migrate-sign-ins --apply” there; waiting doesn’t record them.";
    let sign_in = "Sign in to Claude Code once on srv1: its agents there have no account that Agent Interface Core keeps yet. They won’t keep working until you do.";
    assert_eq!(
        said,
        [
            None,
            None,
            Some(record.to_owned()),
            None,
            None,
            Some(sign_in.to_owned()),
            None,
            None,
        ]
    );
}

/// One CLI that needs a sign-in on the machine the test app runs on.
fn needs_sign_in() -> serde_json::Value {
    serde_json::json!({"revision": 2, "entries": [{
        "machine_id": "machine-work",
        "runtime": "claude",
        "state": "needs_sign_in",
        "account_label": null,
        "user_action": "sign_in_once",
        "agents_keep_working": false
    }]})
}

/// A read of which CLIs need a sign-in that fails, whether the route is
/// missing, Core fails or it answers with a state this version doesn't
/// know, drops the sign-in asked for and says so, until one succeeds.
#[gpui::test]
fn a_failed_read_of_needed_sign_ins_asks_for_none_and_says_so(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    const ROUTE: &str = "/api/profile/auth-migration";
    let mut unknown = needs_sign_in();
    unknown["entries"][0]["state"] = "compat_keychain".into();
    let mut harness = BoundViewHarness::open("work", View::of(ViewKind::Usage), |_| {}, cx);
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    for failed in [
        FakeReply::raw(404, ""),
        FakeReply::raw(500, ""),
        FakeReply::ok(unknown),
    ] {
        harness
            .core
            .route("GET", ROUTE, FakeReply::ok(needs_sign_in()));
        harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_migration(cx)));
        harness.wait_until(|_, cx| {
            let pane = accounts.read(cx);
            !pane.migration.unread && pane.migration_note("claude").is_some()
        });
        harness.draw();
        assert!(
            harness
                .visual
                .debug_bounds("accounts-retry-migration")
                .is_none()
        );

        harness.core.route("GET", ROUTE, failed);
        harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_migration(cx)));
        harness.wait_until(|_, cx| accounts.read(cx).migration.unread);
        assert!(harness.read(|_, cx| accounts.read(cx).migration_note("claude").is_none()));
        harness.draw();
        assert!(
            harness
                .visual
                .debug_bounds("accounts-retry-migration")
                .is_some()
        );
    }
    harness.finish();
}

/// A poll that comes while a read of needed sign-ins is under way leaves
/// that read to be shown: a read slower than the poll is not thrown away
/// each time, with its prompt or its failure never seen.
#[gpui::test]
fn a_poll_does_not_throw_away_a_read_of_needed_sign_ins_under_way(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    const ROUTE: &str = "/api/profile/auth-migration";
    let mut harness = BoundViewHarness::open(
        "work",
        View::of(ViewKind::Usage),
        |core| core.route("GET", ROUTE, FakeReply::ok(needs_sign_in())),
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.wait_until(|_, cx| accounts.read(cx).migration_note("claude").is_some());
    harness.wait_until(|_, cx| !accounts.read(cx).migration.reading);

    // The next read fails, and the poll comes before it answers.
    harness.core.route("GET", ROUTE, FakeReply::raw(500, ""));
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.read_migration(cx);
            pane.poll(cx);
            assert!(pane.migration.reading && !pane.migration.again);
        })
    });
    harness.wait_until(|_, cx| accounts.read(cx).migration.unread);
    assert!(harness.read(|_, cx| accounts.read(cx).migration_note("claude").is_none()));
    harness.finish();
}

/// A read sent before a sign-in settled, which answers after the read
/// asked for since, is not shown: the sign-in is not asked for again.
#[gpui::test]
fn a_read_of_needed_sign_ins_overtaken_by_a_newer_ask_is_not_shown(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use std::sync::atomic::{AtomicUsize, Ordering};
    // 0 until the sign-in; then one more than the reads answered since.
    let since = std::sync::Arc::new(AtomicUsize::new(0));
    let served = since.clone();
    let mut harness = BoundViewHarness::open(
        "work",
        View::of(ViewKind::Usage),
        move |core| {
            core.route_fn("GET", "/api/profile/auth-migration", move |_| {
                // The first read answered after the sign-in was sent
                // before it, and still asks for one.
                let settled =
                    served.load(Ordering::SeqCst) > 0 && served.fetch_add(1, Ordering::SeqCst) > 1;
                FakeReply::ok(if settled {
                    serde_json::json!({"revision": 3, "entries": []})
                } else {
                    needs_sign_in()
                })
            });
        },
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.wait_until(|_, cx| accounts.read(cx).migration_note("claude").is_some());
    since.store(1, Ordering::SeqCst);
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.read_migration(cx);
            pane.read_migration(cx);
        })
    });
    harness.wait_until(|_, cx| {
        since.load(Ordering::SeqCst) > 2 && !accounts.read(cx).migration.reading
    });
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(!pane.migration.unread && pane.migration_note("claude").is_none());
    });
    harness.finish();
}

/// Core's own alerts, as the strip over both tabs says each: whose
/// account, where, what is the matter with it, and who uses it.
#[test]
fn an_alert_says_whose_account_where_and_what_is_the_matter() {
    let page: agent_interface_roster::profiles::runtime_accounts::Alerts =
        serde_json::from_str(ALERTS).unwrap();
    let said: Vec<_> = page
        .alerts
        .iter()
        .map(|alert| words::alert(alert, None, "srv1", false))
        .collect();
    assert_eq!(
        said,
        [
            "Backup (Claude Code) on srv1 is signed out. As last known: the machine is away.",
            "Work (Claude Code) on srv1 is running low this week. Used by guide.",
            "Default (Codex) on srv1 has nothing left this session. Used by builder.",
            "Personal (Claude Code) on srv1 couldn’t be checked.",
        ]
    );
    // An account never named is said by its CLI.
    let mut unnamed = page.alerts[3].clone();
    unnamed.account_label = None;
    assert!(
        words::alert(&unnamed, None, "srv1", false).starts_with("A Claude Code account on srv1 ")
    );
    // Some models' own limit is said to be theirs, by the name the account
    // last read gives them, and never as the whole account's.
    let mut scoped = page.alerts[1].clone();
    (scoped.kind, scoped.group_id) = (AlertKind::Exhausted, Some("fable".into()));
    let mut held = snapshot();
    let account = &mut held.runtimes[0].items[0];
    account.id = scoped.account_id.clone();
    account.quota = capped_model();
    let name = words::alert_group(&scoped, Some(&held));
    assert_eq!(name, Some("Fable"));
    assert_eq!(
        words::alert(&scoped, name, "srv1", false),
        "Work (Claude Code) on srv1 has nothing left for Fable this week. Used by guide."
    );
    assert_eq!(words::alert_group(&scoped, None), None);
    assert_eq!(
        words::alert(&scoped, None, "srv1", false),
        "Work (Claude Code) on srv1 has nothing left for some of its models this week. Used by guide."
    );
}

/// An account with a quarter of its week left and one model's week spent.
fn capped_model() -> Quota {
    serde_json::from_value(serde_json::json!({
        "state": "healthy", "fresh": true, "observed_at": "2026-12-18T12:00:00Z",
        "groups": [
            {"id": "default", "label": null, "windows": [
                {"id": "session", "minutes": 300, "used_pct": 20.0,
                 "resets_at": "2026-12-18T14:00:00Z"},
                {"id": "week", "minutes": 10080, "used_pct": 75.0,
                 "resets_at": "2026-12-20T16:00:00Z"}]},
            {"id": "fable", "label": "Fable", "windows": [
                {"id": "week", "minutes": 10080, "used_pct": 100.0,
                 "resets_at": "2026-12-20T16:00:00Z"}]}]
    }))
    .unwrap()
}

/// One model's limit used up never reads as the account's: the headline
/// stays the account's own, and the model's limit is said beside it.
#[test]
fn a_spent_model_limit_is_said_apart_from_the_account() {
    let now = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 30).unwrap();
    let mut quota = capped_model();
    assert_eq!(words::state_tag(&quota), None);
    let figure = |quota: &Quota| words::week_left(&words::tightest(quota).quota).text;
    assert_eq!(figure(&quota), "25% left");
    let fable = "Fable 0% left · week resets Sun 20 Dec";
    assert_eq!(words::scoped(&quota, now), [fable]);
    let mut snapshot = snapshot();
    snapshot.runtimes[0].items[0].quota = quota.clone();
    let badge = super::pane_account(&snapshot, "r1", "codex", true).unwrap();
    assert!(!badge.low);
    assert!(
        badge
            .tip
            .starts_with("Runs on Personal · 25% left this week · Fable 0% left"),
        "{}",
        badge.tip
    );
    // On hover, the bars are the account's own group's, the model's limit
    // said under them.
    let bars: Vec<_> = badge
        .uses
        .iter()
        .map(|used| (used.name, used.left))
        .collect();
    assert_eq!(bars, [("Session", 0.8), ("Week", 0.25)]);
    assert_eq!(badge.scoped.len(), 1);
    // The account's own week low is the account's warning, not Fable's.
    quota.groups.as_mut().unwrap()[0].windows[1].used_pct = Some(92.0);
    assert_eq!(words::state_tag(&quota), Some("Low"));
    assert_eq!(figure(&quota), "8% left");
    // Stopped by the provider, it waits for its own reset, though
    // another limit resets first.
    quota.state = QuotaState::Limited;
    let groups = quota.groups.as_mut().unwrap();
    groups[0].windows[1].used_pct = Some(100.0);
    groups[1].windows[0].resets_at = Some("2026-12-19T00:00:00Z".into());
    let read = words::tightest(&quota);
    assert_eq!(
        (read.group, read.quota.week_resets_at.as_deref()),
        (None, Some("2026-12-20T16:00:00Z"))
    );
    assert!(words::scoped(&quota, now).is_empty());
    // Its own figures not read yet, the model's limit still isn't the account's.
    let mut quota = capped_model();
    for window in &mut quota.groups.as_mut().unwrap()[0].windows {
        window.used_pct = None;
    }
    assert_eq!(words::state_tag(&quota), None);
    assert_eq!(words::scoped(&quota, now), [fable]);
}

/// A model's spent limit is a warning only while Core's alert about that
/// limit stands for the account on the machine shown: Core raises it only
/// when an agent is set to use those models.
#[test]
fn a_model_limit_warns_only_while_its_alert_stands() {
    let account = snapshot().account("a").unwrap().clone();
    let mut alert: agent_interface_roster::profiles::runtime_accounts::Alert =
        serde_json::from_value(serde_json::json!({
            "id": "1", "kind": "exhausted", "state": "active", "machine_id": "here",
            "account_id": account.id, "runtime": account.runtime, "account_label": null,
            "window_id": "week", "group_id": "fable", "dependents": [],
            "at": "2026-12-18T12:00:00Z", "dismissible": true, "stale": false
        }))
        .unwrap();
    let alerted = |alerts: &[_], machine| words::limit_alerted(alerts, machine, &account, "fable");
    assert!(!alerted(&[], "here"));
    assert!(alerted(std::slice::from_ref(&alert), "here"));
    assert!(!alerted(std::slice::from_ref(&alert), "elsewhere"));
    // The account's own alert is not the model's.
    alert.group_id = Some("default".into());
    assert!(!alerted(&[alert], "here"));
}

const ALERTS: &str = include_str!(
    "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-account-alerts.json"
);

/// The alerts that stand show over the tabs with Dismiss. One dismissed
/// here is let go once Core says so, and stays when Core's answer is not
/// known; one the stream says began is held, and one it says was dismissed
/// or ended is let go.
#[gpui::test]
fn alerts_show_until_dismissed_or_ended(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::profiles::runtime_accounts::Alert;
    use serde_json::Value;
    const ROUTE: &str = "/api/runtime-accounts/alerts";
    const LOW: &str = "019c2d3e4f5a7b6c8d7e8f90a1b2c301";
    const SIGNED_OUT: &str = "019c2d3e4f5a7b6c8d7e8f90a1b2c303";
    let alerts: Value = serde_json::from_str(ALERTS).unwrap();
    let dismissal: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-account-alert-dismissal.json"
    ))
    .unwrap();
    let frames: Vec<Alert> = serde_json::from_str::<Value>(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/stream-account-alert.json"
    ))
    .unwrap()
    .as_array()
    .unwrap()
    .iter()
    .map(|frame| serde_json::from_value(frame["data"].clone()).unwrap())
    .collect();
    let mut harness = BoundViewHarness::open(
        "work",
        View::of(ViewKind::Usage),
        |core| core.route("GET", ROUTE, FakeReply::ok(&alerts)),
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.wait_until(|_, cx| accounts.read(cx).alerts.list.len() == 4);
    harness.draw();
    assert!(
        harness
            .visual
            .debug_bounds("alert-dismiss-019c2d3e4f5a7b6c8d7e8f90a1b2c301")
            .is_some()
    );

    // Core lists what stands: one dismissed is gone from its list too.
    let mut left = alerts.clone();
    left["alerts"]
        .as_array_mut()
        .unwrap()
        .retain(|alert| alert["id"] != LOW);
    harness.core.route("GET", ROUTE, FakeReply::ok(&left));
    let path = dismissal["path"].as_str().unwrap();
    harness
        .core
        .route("POST", path, FakeReply::ok(&dismissal["reply"]));
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.dismiss_alert(LOW.into(), cx)));
    harness.drive_until_request(since, "POST", path);
    harness.wait_until(|_, cx| {
        let alerts = &accounts.read(cx).alerts;
        alerts.dismissing.is_empty() && alerts.list.iter().all(|alert| alert.id != LOW)
    });

    // Core's answer not known, the alert stays, and the pane says so.
    harness.core.route(
        "POST",
        &format!("{ROUTE}/{SIGNED_OUT}/dismiss"),
        FakeReply::raw(500, ""),
    );
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| pane.dismiss_alert(SIGNED_OUT.into(), cx))
    });
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.alerts.dismissing.is_empty() && pane.notice.is_some()
    });
    assert!(harness.read(|_, cx| {
        let alerts = &accounts.read(cx).alerts.list;
        alerts.iter().any(|alert| alert.id == SIGNED_OUT)
    }));

    // The stream sends an alert whole, under its ID.
    harness.wait_until(|_, cx| !accounts.read(cx).alerts.reading);
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            let held = |pane: &super::Pane| {
                let ids = pane
                    .alerts
                    .list
                    .iter()
                    .map(|alert| alert.id[30..].to_owned());
                ids.collect::<Vec<_>>()
            };
            assert_eq!(held(pane), ["03", "02", "04"]);
            pane.take_alert(frames[0].clone(), cx);
            assert_eq!(held(pane), ["03", "02", "04", "01"]);
            pane.take_alert(frames[1].clone(), cx);
            pane.take_alert(frames[3].clone(), cx);
            assert_eq!(held(pane), ["03", "04"]);
        })
    });
    harness.finish();
}

const COMPAT_052_STRATEGIES: &str = include_str!(
    "../../../../../roster/src/profiles/runtime_accounts/fixtures/compat-052-runtime-account-strategies.json"
);

const COMPAT_052_STRATEGY_REQUESTS: &str = include_str!(
    "../../../../../roster/src/profiles/runtime_accounts/fixtures/compat-052-runtime-account-strategy-requests.json"
);

/// Core's own strategies, as each agent's row says them: what it does,
/// where to and when, why it can't move there now, and how a move stands.
#[test]
fn an_agents_row_says_what_it_does_when_its_account_gives_out() {
    let page: agent_interface_roster::profiles::runtime_accounts::Strategies =
        serde_json::from_str(COMPAT_052_STRATEGIES).unwrap();
    let said: Vec<_> = page.strategies.iter().map(words::strategy_line).collect();
    assert_eq!(
        said,
        [
            "If its account gives out: only tells you",
            "Moves to Claude Code · Personal (opus) at 90% used or when nothing is left · saving its work to move now",
            "Moves to Team when nothing is left · can’t move there now: it is signed out · its last automatic action failed",
            "Stops and waits at 95% used or when its login has ended",
        ]
    );
    // A Core that names no origin: every rule that acts, or whose move
    // needs the person, is said on the agent's row; only-tells-you is not.
    let shown: Vec<_> = page.strategies.iter().map(words::own_rule_shown).collect();
    assert_eq!(shown, [false, true, true, true]);
    // Named as the CLI's, a rule is on the row only while its move fails.
    let mut from_cli = page.strategies[3].clone();
    from_cli.origin = Some(agent_interface_roster::profiles::runtime_accounts::StrategyOrigin::Cli);
    assert!(!words::own_rule_shown(&from_cli));
    from_cli.handoff = page.strategies[2].handoff.clone();
    assert!(words::own_rule_shown(&from_cli));
    // The row itself, not only its tooltip, says how a move stands.
    let rows: Vec<_> = page.strategies.iter().map(words::strategy_row).collect();
    let row = |text: &str, attention| (text.to_owned(), attention);
    assert_eq!(
        rows,
        [
            row("Tell me", false),
            row(
                "Saving its work \u{b7} Move to Claude Code \u{b7} Personal (opus)",
                false
            ),
            row("Last action failed \u{b7} Move to Team", true),
            row("Stop and wait", false),
        ]
    );
    // A failure needs the person though the account could be moved to.
    let mut failed = page.strategies[2].clone();
    failed.target_unavailable = None;
    assert!(words::strategy_row(&failed).1);
    // An agent that changed CLI, or is on the account already, can't move
    // there either.
    let mut stuck = page.strategies[2].clone();
    stuck.handoff = None;
    for (why, said) in [
        ("cli_changed", "it runs another CLI now, so choose again"),
        ("current_account", "it is on that account already"),
    ] {
        stuck.target_unavailable = serde_json::from_value(why.into()).unwrap();
        assert_eq!(
            words::strategy_line(&stuck),
            format!("Moves to Team when nothing is left · can’t move there: {said}")
        );
    }
    stuck.target_unavailable = serde_json::from_value("exhausted".into()).unwrap();
    assert_eq!(
        words::strategy_line(&stuck),
        "Moves to Team when nothing is left · can’t move there now: it has nothing left"
    );
    // Work that was not saved first is said however far the move has come,
    // and why when this version knows.
    stuck.target_unavailable = None;
    for (state, why, said) in [
        (
            "starting",
            "provider_blocked",
            "taking action now without saving its work first, as its provider had already blocked it",
        ),
        (
            "done",
            "provider_blocked",
            "its last automatic action was made without saving its work first, as its provider had already blocked it",
        ),
        (
            "failed",
            "later_reason",
            "its last automatic action failed without saving its work first",
        ),
    ] {
        stuck.handoff =
            serde_json::from_value(serde_json::json!({"state": state, "save_skipped": why}))
                .unwrap();
        assert_eq!(
            words::strategy_line(&stuck),
            format!("Moves to Team when nothing is left · {said}")
        );
    }
    // One read as stopping its agent may have been set while a move was
    // starting, which goes on: from there the row doesn't say which it is.
    let mut stops = page.strategies[3].clone();
    for (state, said) in [
        ("saving", " · saving its work to stop now"),
        ("starting", " · taking action now"),
        ("done", ""),
        ("failed", " · its last automatic action failed"),
    ] {
        stops.handoff.as_mut().unwrap().state = serde_json::from_value(state.into()).unwrap();
        assert_eq!(
            words::strategy_line(&stops),
            format!("Stops and waits at 95% used or when its login has ended{said}")
        );
    }
    // Nor does putting it back to only telling the owner end one starting.
    let mut tells = page.strategies[0].clone();
    for (state, said) in [
        ("starting", " · taking action now"),
        ("done", ""),
        ("failed", " · its last automatic action failed"),
    ] {
        tells.handoff = serde_json::from_value(serde_json::json!({"state": state})).unwrap();
        assert_eq!(
            words::strategy_line(&tells),
            format!("If its account gives out: only tells you{said}")
        );
    }
    // One that acts with no condition set never does, and says so.
    let mut never = page.strategies[3].clone();
    never.trigger = Default::default();
    assert_eq!(
        words::strategy_line(&never),
        "Stops and waits never: no condition is set"
    );
}

/// Core's refusals of a strategy are each answered from what the
/// refusal carries.
#[test]
fn a_refused_strategy_says_what_core_said_of_it() {
    use agent_interface_roster::profiles::runtime_accounts::{Failure, Refusal, Strategy};
    let requests: serde_json::Value = serde_json::from_str(COMPAT_052_STRATEGY_REQUESTS).unwrap();
    let said_as = |name: &str, asked: Strategy, moved: bool| {
        let refusal: Refusal =
            serde_json::from_value(requests[name]["reply"]["detail"].clone()).unwrap();
        words::strategy_refusal(
            Failure::Refused(Box::new(refusal)),
            "builder",
            &asked,
            moved,
        )
    };
    let said_of = |name: &str, asked: Strategy| said_as(name, asked, false);
    let said = |name: &str| said_of(name, Strategy::StopAndWait);
    assert_eq!(
        said("stale_revision"),
        "builder’s strategy changed since it was shown, so nothing was saved. Showing it as it is now."
    );
    assert_eq!(
        said("grace_out_of_range"),
        "The time builder gets to save its work must be from 0 to 900 seconds. Nothing was saved."
    );
    assert_eq!(
        said("used_pct_out_of_range"),
        "The percentage used must be from 1 to 100. Nothing was saved."
    );
    assert_eq!(
        said("target_not_valid"),
        "builder can’t move to that account now, so nothing was saved. It can move to: Work, Personal."
    );
    // Refused with the account asked for still one it can move to: it is
    // the model Core refused.
    let model = Strategy::SwitchCli {
        runtime: "claude".into(),
        model: "nope".into(),
        target_account_id: "019b1c2d3e4f7a5b8c6d7e8f90a1b2c4".into(),
    };
    assert_eq!(
        said_of("target_not_valid", model.clone()),
        "builder can’t run the model nope on Claude Code · Personal, so nothing was saved. Choose another model, or choose where it moves again."
    );
    // The same refusal for an agent that came to run that CLI itself: no
    // model would do, and the model is not blamed.
    assert_eq!(
        said_as("target_not_valid", model, true),
        "builder runs another CLI now than its move was set for, so nothing was saved. Choose where it moves again."
    );
    assert_eq!(
        said("runtime_unsupported"),
        "This agent's CLI has no managed sign-in."
    );
}

/// A choice in an agent's strategy menu is saved at once, with the rest of
/// the strategy as it stands and the revision drawn; a strategy first made
/// to act gets the two conditions that need no number. A save refused as
/// drawn up against an older revision shows the strategy as Core has it.
#[gpui::test]
fn a_strategy_choice_is_saved_against_the_revision_drawn(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use super::Plan;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::profiles::runtime_accounts::Strategy;
    use serde_json::{Value, json};
    const ROUTE: &str = "/api/runtime-accounts/strategies";
    const GUIDE: &str = "019a7b201f007a528b136c4d2e9f0a17";
    const BUILDER: &str = "019a7b201f007a528b136c4d2e9f0a18";
    let strategies: Value = serde_json::from_str(COMPAT_052_STRATEGIES).unwrap();
    let requests: Value = serde_json::from_str(COMPAT_052_STRATEGY_REQUESTS).unwrap();
    let mut harness = BoundViewHarness::open(
        "work",
        View::of(ViewKind::Usage),
        |core| core.route("GET", ROUTE, FakeReply::ok(&strategies)),
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.update(|pane, _, cx| pane.show_usage_tab(super::Tab::Agents, cx));
    harness.wait_until(|_, cx| accounts.read(cx).strategies.list.len() == 4);
    harness.draw();

    // Core's list after the save, which the pane reads next.
    let saved = &requests["save_defaults"];
    let mut later = strategies.clone();
    later["revision"] = saved["reply"]["revision"].clone();
    later["strategies"][0] = saved["reply"].clone();
    harness.core.route("GET", ROUTE, FakeReply::ok(&later));
    let put = saved["path"].as_str().unwrap();
    harness
        .core
        .route("PUT", put, FakeReply::ok(&saved["reply"]));
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.plan(GUIDE, Plan::Kind(Strategy::StopAndWait), cx)
        })
    });
    let request = harness.drive_until_request(since, "PUT", put);
    assert_eq!(
        request.json(),
        json!({
            "strategy": {"kind": "stop_and_wait"},
            "trigger": {"exhausted": true, "expired_login": true},
            "grace_seconds": 300,
            "expected_revision": 4
        })
    );
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.saving.is_none()
            && !pane.strategies.settling
            && pane.strategy(GUIDE).unwrap().strategy == Strategy::StopAndWait
    });
    assert_eq!(
        harness.read(|_, cx| accounts.read(cx).strategies.revision),
        5
    );
    harness.draw();

    // Another session put the builder back to only telling meanwhile.
    let stale = &requests["stale_revision"];
    later["revision"] = stale["reply"]["detail"]["current_revision"].clone();
    later["strategies"][1] = stale["reply"]["detail"]["current"].clone();
    harness.core.route("GET", ROUTE, FakeReply::ok(&later));
    harness.core.route(
        "PUT",
        stale["path"].as_str().unwrap(),
        FakeReply::json(409, &stale["reply"]),
    );
    harness
        .update(|_, _, cx| accounts.update(cx, |pane, cx| pane.plan(BUILDER, Plan::Grace(0), cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.saving.is_none() && !pane.strategies.settling && pane.notice.is_some()
    });
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert_eq!(
            pane.notice.as_deref(),
            Some(
                "builder’s strategy changed since it was shown, so nothing was saved. Showing it as it is now."
            )
        );
        assert_eq!(pane.strategy(BUILDER).unwrap().strategy, Strategy::NotifyOnly);
        assert_eq!(pane.strategies.revision, 6);
    });
    harness.finish();
}

/// A model Core does not list is typed for a move to another CLI and saved
/// as the strategy's model, with the rest as it stands; an empty one closes
/// the field and saves nothing. The save names the revision drawn as the
/// field opened, whatever was read while it hid the strategy.
#[gpui::test]
fn a_typed_model_is_saved_for_a_move_to_another_cli(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::profiles::runtime_accounts::ValidTarget;
    use serde_json::{Value, json};
    const ROUTE: &str = "/api/runtime-accounts/strategies";
    const GUIDE: &str = "019a7b201f007a528b136c4d2e9f0a17";
    let strategies: Value = serde_json::from_str(COMPAT_052_STRATEGIES).unwrap();
    let requests: Value = serde_json::from_str(COMPAT_052_STRATEGY_REQUESTS).unwrap();
    let mut snapshot: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    snapshot["machine"] = "machine-work".into();
    snapshot["agents"][0]["registration_id"] = GUIDE.into();
    let mut harness = BoundViewHarness::open(
        "work",
        View::of(ViewKind::Usage),
        |core| {
            core.route("GET", ROUTE, FakeReply::ok(&strategies));
            core.route(
                "GET",
                "/api/runtime-accounts?machine=machine-work",
                FakeReply::ok(snapshot),
            );
        },
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.update(|pane, _, cx| pane.show_usage_tab(super::Tab::Agents, cx));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.snapshot().is_some() && pane.strategies.list.len() == 4
    });
    harness.draw();

    let codex: ValidTarget =
        serde_json::from_value(strategies["strategies"][0]["valid_targets"][1].clone()).unwrap();
    assert_eq!(
        words::other_model(&codex.runtime, &codex.label, None),
        "Move to Codex · Default (other model…)"
    );
    assert_eq!(
        words::other_model(&codex.runtime, &codex.label, Some("mine")),
        "Move to Codex · Default (other model: mine)"
    );
    let saved = &requests["save_defaults"];
    let put = saved["path"].as_str().unwrap();
    harness
        .core
        .route("PUT", put, FakeReply::ok(&saved["reply"]));
    let since = harness.core.requests().len();
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            pane.name_model(GUIDE, &codex, "", window, cx);
            assert!(pane.modelling.is_some());
            pane.finish_model(String::new(), cx);
            assert!(pane.modelling.is_none());
            pane.name_model(GUIDE, &codex, "", window, cx);
        })
    });
    harness.draw();
    // One too long pasted into the field keeps its full draft open and shows MODEL_LONG.
    let too_long = "m".repeat(words::MODEL_LIMIT + 500);
    harness
        .visual
        .write_to_clipboard(gpui::ClipboardItem::new_string(too_long.clone()));
    harness.visual.simulate_keystrokes("secondary-v");
    harness.visual.simulate_keystrokes("enter");
    harness.draw();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            let modelling = pane.modelling.as_ref().expect("model field stays open");
            assert_eq!(modelling.field.read(cx).value(), too_long.as_str());
            assert_eq!(pane.notice.take().as_deref(), Some(words::MODEL_LONG));
        })
    });
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.method == "PUT" && request.path == put)
    );
    // A poll shows a newer revision while the field is open.
    let mut later = strategies.clone();
    later["revision"] = json!(7);
    harness.core.route("GET", ROUTE, FakeReply::ok(&later));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_strategies(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).strategies.revision == 7);
    harness.draw();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            assert_eq!(pane.strategies.drawn, 7);
            pane.finish_model("mine".into(), cx)
        })
    });
    let request = harness.drive_until_request(since, "PUT", put);
    assert_eq!(
        request.json(),
        json!({
            "strategy": {
                "kind": "switch_cli",
                "runtime": "codex",
                "model": "mine",
                "target_account_id": "019b1c2d3e4f7a5b8c6d7e8f90a1b2c5"
            },
            "trigger": {"exhausted": true, "expired_login": true},
            "grace_seconds": 300,
            "expected_revision": 4
        })
    );
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.saving.is_none() && !pane.strategies.settling
    });
    harness.finish();
}

/// Core's answer to a save is of one agent. It shows that agent's row,
/// never an older one over a newer read nor another agent's, and leaves
/// the revision to the list: until that is read whole again, no agent's
/// strategy can be changed, so another's row is never sent as drawn
/// against a revision it was not read at. A save in flight keeps the pane
/// through a profile switch.
#[gpui::test]
fn a_strategy_answer_shows_one_row_and_waits_for_the_list(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use super::Plan;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::profiles::runtime_accounts::{
        AgentStrategy, CurrentStrategy, Failure, Refusal, Saved, Strategy, Unavailable,
    };
    use serde_json::Value;
    const ROUTE: &str = "/api/runtime-accounts/strategies";
    const GUIDE: &str = "019a7b201f007a528b136c4d2e9f0a17";
    const BUILDER: &str = "019a7b201f007a528b136c4d2e9f0a18";
    let strategies: Value = serde_json::from_str(COMPAT_052_STRATEGIES).unwrap();
    let requests: Value = serde_json::from_str(COMPAT_052_STRATEGY_REQUESTS).unwrap();
    let mut harness = BoundViewHarness::open(
        "work",
        View::of(ViewKind::Usage),
        |core| core.route("GET", ROUTE, FakeReply::ok(&strategies)),
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.update(|pane, _, cx| pane.show_usage_tab(super::Tab::Agents, cx));
    harness.wait_until(|_, cx| accounts.read(cx).strategies.list.len() == 4);
    harness.draw();

    // Another session changed the builder at 6, and the list read next is
    // at 7. The refusal shows the builder as it stands and nothing else.
    let stale: Refusal =
        serde_json::from_value(requests["stale_revision"]["reply"]["detail"].clone()).unwrap();
    let Some(CurrentStrategy::Agent(theirs)) = stale.current.clone() else {
        panic!("expected agent current strategy");
    };
    let theirs: AgentStrategy = *theirs;
    let mut later = strategies.clone();
    later["revision"] = serde_json::json!(7);
    harness.core.route("GET", ROUTE, FakeReply::ok(&later));
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            let asked = Strategy::StopAndWait;
            let refused = Err(Failure::Refused(Box::new(stale)));
            pane.planned(BUILDER, "builder", &asked, refused, cx);
            assert_eq!(pane.strategy(BUILDER), Some(&theirs));
            assert_eq!(pane.strategies.revision, 4);
            assert!(!pane.plannable(GUIDE) && !pane.plannable(BUILDER));
            // Nothing is sent meanwhile.
            pane.plan(GUIDE, Plan::Kind(Strategy::StopAndWait), cx);
            assert!(pane.strategies.saving.is_none());
        })
    });
    harness.wait_until(|_, cx| !accounts.read(cx).strategies.settling);
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            assert_eq!(pane.strategies.revision, 7);
            assert!(pane.plannable(GUIDE));
            let read = pane.strategy(BUILDER).cloned().unwrap();
            assert_ne!(read, theirs);
            // An answer older than the list read is not shown over it.
            let late = Saved {
                revision: 6,
                entry: theirs.clone(),
            };
            pane.planned(BUILDER, "builder", &Strategy::StopAndWait, Ok(late), cx);
            assert_eq!(pane.strategy(BUILDER), Some(&read));
            // Nor is an answer about another agent.
            let other = Saved {
                revision: 8,
                entry: pane.strategy(GUIDE).cloned().unwrap(),
            };
            pane.planned(BUILDER, "builder", &Strategy::StopAndWait, Ok(other), cx);
            assert_eq!(pane.strategy(BUILDER), Some(&read));
            assert_eq!(pane.strategies.revision, 7);
        })
    });
    harness.wait_until(|_, cx| !accounts.read(cx).strategies.settling);

    // The builder came to run the CLI its move was set for. The same move
    // refused is said to be for that; a move elsewhere refused is not.
    let invalid = || {
        let refused: Refusal =
            serde_json::from_value(requests["target_not_valid"]["reply"]["detail"].clone())
                .unwrap();
        Err(Failure::Refused(Box::new(refused)))
    };
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            let builder = |pane: &mut super::Pane| {
                let mut rows = pane.strategies.list.iter_mut();
                let row = rows.find(|row| row.registration_id == BUILDER).unwrap();
                row.target_unavailable = Some(Unavailable::CliChanged);
                row.strategy.clone()
            };
            let Strategy::SwitchCli {
                runtime,
                target_account_id,
                ..
            } = builder(pane)
            else {
                panic!("the builder moves to another CLI");
            };
            let asked = |runtime: &str, target: &str| Strategy::SwitchCli {
                runtime: runtime.into(),
                model: "nope".into(),
                target_account_id: target.into(),
            };
            let same = asked(&runtime, &target_account_id);
            pane.planned(BUILDER, "builder", &same, invalid(), cx);
            assert!(
                pane.notice
                    .as_ref()
                    .unwrap()
                    .contains("runs another CLI now")
            );
            builder(pane);
            let other = asked("opencode", "019b1c2d3e4f7a5b8c6d7e8f90a1b2c9");
            pane.planned(BUILDER, "builder", &other, invalid(), cx);
            assert!(
                !pane
                    .notice
                    .as_ref()
                    .unwrap()
                    .contains("runs another CLI now")
            );
        })
    });
    harness.wait_until(|_, cx| !accounts.read(cx).strategies.settling);

    // A save in flight is unfinished work.
    let saved = &requests["save_defaults"];
    harness.core.route(
        "PUT",
        saved["path"].as_str().unwrap(),
        FakeReply::ok(&saved["reply"]),
    );
    harness.draw();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            // The refusal above was seen.
            pane.unseen = false;
            assert!(!pane.unfinished());
            pane.plan(GUIDE, Plan::Kind(Strategy::StopAndWait), cx);
            assert!(pane.unfinished());
        })
    });
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.saving.is_none() && !pane.strategies.settling
    });
    harness.finish();
}

/// An alert that ended before it was dismissed is let go with nothing
/// said, as Core's 404 with that reason says; any other 404 is said, and
/// the alert stays. A dismissal in flight keeps the pane through a
/// profile switch.
#[gpui::test]
fn an_alert_already_ended_is_let_go_silently(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use serde_json::{Value, json};
    const ROUTE: &str = "/api/runtime-accounts/alerts";
    const LOW: &str = "019c2d3e4f5a7b6c8d7e8f90a1b2c301";
    const SIGNED_OUT: &str = "019c2d3e4f5a7b6c8d7e8f90a1b2c303";
    let alerts: Value = serde_json::from_str(ALERTS).unwrap();
    let mut harness = BoundViewHarness::open(
        "work",
        View::of(ViewKind::Usage),
        |core| core.route("GET", ROUTE, FakeReply::ok(&alerts)),
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.wait_until(|_, cx| accounts.read(cx).alerts.list.len() == 4);
    harness.draw();

    let gone = |reason: Option<&str>| {
        let mut detail = json!({"code": "not_found", "message": "Not found."});
        if let Some(reason) = reason {
            detail["reason"] = reason.into();
        }
        FakeReply::json(404, json!({"detail": detail}))
    };
    harness.core.route(
        "POST",
        &format!("{ROUTE}/{LOW}/dismiss"),
        gone(Some("alert_missing")),
    );
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            assert!(!pane.unfinished());
            pane.dismiss_alert(LOW.into(), cx);
            assert!(pane.unfinished());
        })
    });
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.alerts.dismissing.is_empty() && pane.alerts.list.iter().all(|alert| alert.id != LOW)
    });
    assert!(harness.read(|_, cx| accounts.read(cx).notice.is_none()));

    harness
        .core
        .route("POST", &format!("{ROUTE}/{SIGNED_OUT}/dismiss"), gone(None));
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| pane.dismiss_alert(SIGNED_OUT.into(), cx))
    });
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.alerts.dismissing.is_empty() && pane.notice.is_some()
    });
    assert!(harness.read(|_, cx| {
        let alerts = &accounts.read(cx).alerts.list;
        alerts.iter().any(|alert| alert.id == SIGNED_OUT)
    }));

    // Core's count of a machine's accounts needing the owner moves with
    // its alerts and not with its accounts' revision, so an alert the
    // stream sends reads its machine again.
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        !pane.held_of(pane.local()).reading
    });
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            let local = pane.local().to_owned();
            let mut began = pane.alerts.list[0].clone();
            began.id = "019c2d3e4f5a7b6c8d7e8f90a1b2c3ff".into();
            began.machine_id = local.clone();
            pane.take_alert(began, cx);
            assert!(pane.held_of(&local).reading);
        })
    });
    harness.finish();
}

/// Core's count of a machine's accounts needing the owner moves with its
/// alerts while its accounts' revision stays. A machine not shown is read
/// again when an alerts read, ahead of the stream, has one of its alerts
/// begun or ended; the stream's late copy changes nothing; and a read that
/// failed is made again on a poll.
#[gpui::test]
fn a_machine_not_shown_is_recounted_when_an_alerts_read_moves_its_alerts(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use serde_json::Value;
    const ROUTE: &str = "/api/runtime-accounts/alerts";
    const LOW: &str = "019c2d3e4f5a7b6c8d7e8f90a1b2c301";
    let local = "machine-usage-recount";
    let devbox = "devbox-recount";
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    // The same accounts at the same revision, with Core's count.
    let on = |machine: &str, count: u32| {
        let mut snapshot = fixture.clone();
        snapshot["machine"] = machine.into();
        snapshot["attention_count"] = count.into();
        FakeReply::ok(snapshot)
    };
    let machines = serde_json::json!({"machines": [
        {"id": local, "name": "macbook", "home": true, "state": "online"},
        {"id": devbox, "name": "devbox", "home": false, "state": "online"},
    ]});
    // Every alert is the devbox's.
    let mut all: Value = serde_json::from_str(ALERTS).unwrap();
    for alert in all["alerts"].as_array_mut().unwrap() {
        alert["machine_id"] = devbox.into();
    }
    let mut left = all.clone();
    left["alerts"]
        .as_array_mut()
        .unwrap()
        .retain(|alert| alert["id"] != LOW);
    let devbox_route = format!("/api/runtime-accounts?machine={devbox}");
    let mut harness = BoundViewHarness::open(
        "usage-recount",
        View::of(ViewKind::Usage),
        |core| {
            core.route("GET", "/api/profile/machines", FakeReply::ok(&machines));
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={local}"),
                on(local, 0),
            );
            core.route("GET", &devbox_route, on(devbox, 2));
            core.route("GET", ROUTE, FakeReply::ok(&all));
        },
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    let count = |pane: &super::Pane| {
        let held = pane.held_of(devbox);
        held.snapshot.as_ref().map(|read| read.attention_count)
    };
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.alerts.list.len() == 4 && count(pane) == Some(2) && !pane.held_of(devbox).reading
    });

    // One ended, and the alerts read says so first.
    harness.core.route("GET", &devbox_route, on(devbox, 1));
    harness.core.route("GET", ROUTE, FakeReply::ok(&left));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_alerts(cx)));
    harness.wait_until(|_, cx| count(accounts.read(cx)) == Some(1));
    // The stream's copy of it, late, finds nothing to let go.
    let low = harness.read(|_, cx| accounts.read(cx).alerts.list[0].clone());
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            let mut ended = low.clone();
            ended.id = LOW.into();
            ended.state = super::AlertState::Dismissed;
            pane.take_alert(ended, cx);
            assert_eq!(pane.alerts.list.len(), 3);
        })
    });

    // It began again, the read first once more, and the devbox's accounts
    // can't be read just then: owed until a poll's read answers.
    harness
        .core
        .route("GET", &devbox_route, FakeReply::raw(500, ""));
    harness.core.route("GET", ROUTE, FakeReply::ok(&all));
    harness.wait_until(|_, cx| !accounts.read(cx).held_of(devbox).reading);
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_alerts(cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.alerts.list.len() == 4 && pane.held_of(devbox).error.is_some()
    });
    assert!(harness.read(|_, cx| {
        let pane = accounts.read(cx);
        pane.held_of(devbox).owed() && count(pane) == Some(1)
    }));
    harness.core.route("GET", &devbox_route, on(devbox, 2));
    harness.wait_until(|_, cx| !accounts.read(cx).held_of(devbox).reading);
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.poll(cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        count(pane) == Some(2) && !pane.held_of(devbox).owed()
    });

    // A snapshot asked for before an alert change says nothing of it: it
    // is shown, and the read is still owed when the one that follows
    // fails, until a poll's read answers.
    harness
        .core
        .route("GET", &devbox_route, FakeReply::raw(500, ""));
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            let before = pane.held_of(devbox).recount;
            let mut earlier = pane.held_of(devbox).snapshot.clone().unwrap();
            earlier.attention_count = 1;
            pane.recount(devbox, cx);
            pane.apply(devbox, Ok(earlier), before);
            assert!(pane.held_of(devbox).owed() && count(pane) == Some(1));
        })
    });
    harness.wait_until(|_, cx| {
        let held = accounts.read(cx).held_of(devbox);
        !held.reading && held.error.is_some()
    });
    assert!(harness.read(|_, cx| accounts.read(cx).held_of(devbox).owed()));

    // The devbox leaves the profile while owed: no poll reads it.
    let alone = serde_json::json!({"machines": [machines["machines"][0]]});
    harness
        .core
        .route("GET", "/api/profile/machines", FakeReply::ok(&alone));
    harness.wait_until(|_, cx| !accounts.read(cx).machines.reading);
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).machines.list.len() == 1);
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.poll(cx);
            let held = pane.held_of(devbox);
            assert!(held.owed() && !held.reading);
        })
    });
    // Listed again, it is read, and no longer owed.
    harness.core.route("GET", &devbox_route, on(devbox, 2));
    harness
        .core
        .route("GET", "/api/profile/machines", FakeReply::ok(&machines));
    harness.wait_until(|_, cx| !accounts.read(cx).machines.reading);
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        count(pane) == Some(2) && !pane.held_of(devbox).owed()
    });
    harness.finish();
}

/// Core's own strategy events, taken as the answer to a save is: the
/// agent's row is shown at once at the revision held or a newer one, the
/// revision is left to the list, nothing can be changed until the list is
/// read whole again, and a list read under way as one arrives is not shown.
/// An answer to a save the stream overtook is not shown over it, and
/// accounts changing all the while don't keep the list from being shown.
#[gpui::test]
fn a_strategy_event_shows_one_row_and_waits_for_the_list(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::profiles::runtime_accounts::{
        AgentStrategy, HandoffState, Saved, Strategies, Strategy,
    };
    use serde_json::Value;
    const ROUTE: &str = "/api/runtime-accounts/strategies";
    const GUIDE: &str = "019a7b201f007a528b136c4d2e9f0a17";
    const BUILDER: &str = "019a7b201f007a528b136c4d2e9f0a18";
    let strategies: Value = serde_json::from_str(COMPAT_052_STRATEGIES).unwrap();
    let frames: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/compat-052-stream-account-strategy.json"
    ))
    .unwrap();
    // A frame as the stream's reader hands it on.
    let sent = |frame: usize| {
        let data = &frames[frame]["data"];
        Saved {
            revision: data["revision"].as_u64().unwrap(),
            entry: serde_json::from_value::<AgentStrategy>(data.clone()).unwrap(),
        }
    };
    let mut harness = BoundViewHarness::open(
        "work",
        View::of(ViewKind::Usage),
        |core| core.route("GET", ROUTE, FakeReply::ok(&strategies)),
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    // While the Accounts tab is shown the list is not held, and stays so.
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.take_strategy(sent(4), cx);
            assert!(!pane.strategies.settling && !pane.strategies.reading);
        })
    });
    harness.update(|pane, _, cx| pane.show_usage_tab(super::Tab::Agents, cx));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.list.len() == 4 && !pane.strategies.reading
    });

    // The builder's move ended, at a revision past the one held (4).
    let done = sent(4);
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.take_strategy(done.clone(), cx);
            assert_eq!(pane.strategy(BUILDER), Some(&done.entry));
            assert_eq!(pane.strategies.revision, 4);
            assert!(!pane.plannable(GUIDE) && !pane.plannable(BUILDER));
        })
    });
    // The list read whole says how things stand, here at 7.
    let mut later = strategies.clone();
    later["revision"] = serde_json::json!(7);
    harness.core.route("GET", ROUTE, FakeReply::ok(&later));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_strategies(cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.revision == 7 && !pane.strategies.settling && !pane.strategies.reading
    });
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            assert!(pane.plannable(GUIDE));
            let read = pane.strategy(BUILDER).cloned().unwrap();
            assert_eq!(
                read.handoff.as_ref().map(|handoff| handoff.state),
                Some(HandoffState::Saving)
            );
            // An event older than the list read is not shown over it, and
            // a read under way as it arrives is made again.
            pane.read_strategies(cx);
            pane.take_strategy(done.clone(), cx);
            assert_eq!(pane.strategy(BUILDER), Some(&read));
            assert!(pane.strategies.stale && pane.strategies.settling);
        })
    });
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        !pane.strategies.settling && !pane.strategies.reading
    });

    // The list is held at 7. The stream shows the builder at 9 before the
    // answer to a save at 8, or to one at 9 its move has since gone on from.
    let mut streamed = done.clone();
    streamed.revision = 9;
    let list = |revision: u64| {
        let mut list: Strategies = serde_json::from_value(strategies.clone()).unwrap();
        list.revision = revision;
        Ok(list)
    };
    harness.core.route("GET", ROUTE, {
        let mut last = strategies.clone();
        last["revision"] = serde_json::json!(10);
        FakeReply::ok(&last)
    });
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            let before = pane.strategy(BUILDER).cloned().unwrap();
            assert_ne!(before, streamed.entry);
            pane.read_strategies(cx);
            pane.take_strategy(streamed.clone(), cx);
            for revision in [8, 9] {
                let late = Saved {
                    revision,
                    entry: before.clone(),
                };
                pane.planned(BUILDER, "builder", &Strategy::StopAndWait, Ok(late), cx);
                assert_eq!(pane.strategy(BUILDER), Some(&streamed.entry));
                assert_eq!(pane.strategies.revision, 7);
            }
            // The read sent before all that is not shown, and is made again.
            pane.take_strategies(list(7), cx);
            assert_eq!(pane.strategy(BUILDER), Some(&streamed.entry));
            assert!(pane.strategies.settling && pane.strategies.reading);
            // Accounts changing during each read after it ask for another,
            // and it is shown all the same.
            for revision in [9, 10] {
                pane.read_strategies(cx);
                pane.take_strategies(list(revision), cx);
                assert_eq!(pane.strategies.revision, revision);
                assert!(pane.plannable(BUILDER) && pane.strategies.reading);
            }
        })
    });
    harness.wait_until(|_, cx| !accounts.read(cx).strategies.reading);
    harness.finish();
}

/// Core's own capability cases, as a CLI's notes under its accounts.
#[test]
fn a_cli_says_what_core_says_of_running_it_without_a_sandbox() {
    let pack: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-account-capabilities.json"
    ))
    .unwrap();
    let pool = |name: &str, runtime: &str| Pool {
        runtime: runtime.into(),
        capabilities: serde_json::from_value(pack[name].clone()).unwrap(),
        ..Pool::default()
    };
    let notes = |name: &str, runtime: &str| words::pool_notes(&pool(name, runtime), "srv1", false);
    assert!(notes("confined_mac_claude", "claude").is_empty());
    assert_eq!(
        notes("sandboxless_codex", "codex"),
        [
            "Codex accounts can’t be added on srv1 because sandboxing isn’t available there.",
            "Codex agents start unsandboxed only on srv1: sandboxed launches aren’t available there.",
        ]
    );
    // The sandbox note doesn't wait for accounts to be limited too.
    let mut unlimited = pool("sandboxless_codex", "codex");
    unlimited.capabilities.reason = None;
    // Nor for one reason by name.
    unlimited.capabilities.confinement_reason = Some("runtime_unsupported".into());
    assert_eq!(
        words::pool_notes(&unlimited, "srv1", false),
        ["Codex agents start unsandboxed only on srv1: sandboxed launches aren’t available there."]
    );
    assert_eq!(
        notes("no_account", "codex"),
        ["Codex agents need an account added on srv1: logins already there aren’t reused."]
    );
    let cant_add =
        "OpenCode accounts can’t be added on srv1 because sandboxing isn’t available there.";
    let no_limits = "OpenCode doesn’t report usage limits.";
    assert_eq!(
        notes("opencode_off", "opencode"),
        [
            cant_add,
            "OpenCode is off on srv1: it can’t be sandboxed there, and running it without a sandbox hasn’t been turned on.",
            no_limits,
        ]
    );
    // Where OpenCode starts sandboxed, running it without one being off
    // is nothing to say; what else Core says of it still is.
    let mut works = pool("opencode_off", "opencode");
    works.capabilities.reason = None;
    works.capabilities.confinement_reason = None;
    works.capabilities.managed_modes = vec!["sandboxed".into()];
    assert_eq!(words::pool_notes(&works, "srv1", false), [no_limits]);
    // Nor where OpenCode isn't installed: that is all that keeps it away.
    let mut absent = pool("opencode_off", "opencode");
    absent.capabilities.reason = Some("not_installed".into());
    absent.capabilities.confinement_reason = Some("not_installed".into());
    assert_eq!(
        words::pool_notes(&absent, "srv1", false),
        ["OpenCode isn’t installed on srv1.", no_limits]
    );
    let listener = "OpenCode agents run without a sandbox on srv1 and open a listener that other programs on that machine can reach.";
    // Turned on, its accounts can be added: only the listener is said.
    assert_eq!(
        notes("opencode_opted_in", "opencode"),
        [listener, no_limits]
    );
    assert_eq!(
        notes("opencode_unverified", "opencode"),
        [
            format!("{listener} Agent Interface Core couldn’t check that listener."),
            no_limits.to_owned(),
        ]
    );
    // An account is not told to be added where one already is.
    let mut kept = pool("no_account", "codex");
    kept.items = snapshot().runtimes[0].items.clone();
    assert!(words::pool_notes(&kept, "srv1", false).is_empty());

    // Why a signed-out account can't be signed in to again leads what to do.
    assert_eq!(
        words::renew_reason(&pool("opencode_opted_in", "opencode"), "srv1", true),
        None
    );
    assert_eq!(
        words::renew_reason(&pool("opencode_off", "opencode"), "srv1", false).as_deref(),
        Some("srv1 can’t isolate this sign-in.")
    );
    assert_eq!(
        words::renew_reason(&pool("sandboxless_codex", "codex"), "srv1", false).as_deref(),
        Some("srv1 can’t isolate this sign-in.")
    );
    assert_eq!(
        words::renew_reason(&pool("sandboxless_codex", "codex"), "mac", true).as_deref(),
        Some(format!("{} can’t isolate this sign-in.", words::this_machine()).as_str())
    );
    let mut no_renew = pool("opencode_opted_in", "opencode");
    no_renew.capabilities.renew.supported = false;
    no_renew.capabilities.renew.reason = Some("renew_unsupported".into());
    let why = words::renew_reason(&no_renew, "srv1", false);
    assert_eq!(
        why.as_deref(),
        Some("OpenCode can’t renew a login in place.")
    );
    let mut account = snapshot().runtimes[0].items[0].clone();
    account.runtime = "opencode".into();
    let said =
        |can_add| words::signed_out(&account, "srv1", false, false, can_add, why.as_deref()).1;
    assert_eq!(
        said(true),
        "OpenCode can’t renew a login in place. Add a replacement OpenCode account on srv1, then switch default or assigned agents to it."
    );
    assert_eq!(said(false), "OpenCode can’t renew a login in place.");
    assert_eq!(
        words::renew_reason(&pool("confined_mac_claude", "claude"), "srv1", true),
        None
    );
}

#[test]
fn core_reason_codes_read_as_words() {
    let mut coded = snapshot();
    let mut reason = |code: &str, local: bool| {
        coded.runtimes[0].capabilities.reason = Some(code.into());
        words::pool_reason(&coded.runtimes[0], "srv1", local).unwrap()
    };
    assert_eq!(
        reason("runtime_unsupported", false),
        "Codex can’t launch with a managed account on srv1."
    );
    assert_eq!(
        reason("confinement_unavailable", false),
        "Codex accounts can’t be added on srv1 because sandboxing isn’t available there."
    );
    assert_eq!(
        reason("account_switch_unavailable", false),
        "Codex on srv1 keeps using the account it started with."
    );
    assert_eq!(
        reason("a_code_from_a_newer_core", false),
        "Some account features are unavailable for Codex on srv1."
    );
}

#[test]
fn a_removal_is_seen_once_the_account_is_gone_from_a_later_configuration() {
    let mut snapshot = snapshot();
    let removal = super::Awaiting::Removal {
        account: "b".into(),
        expected: 42,
    };
    // Other changes move the revision on; the account is still there.
    snapshot.revision = 200;
    assert!(!removal.seen(&snapshot));
    snapshot.runtimes[0].items.truncate(1);
    assert!(!removal.seen(&snapshot));
    snapshot.config_revision = 43;
    assert!(removal.seen(&snapshot));
}

#[test]
fn an_unknown_outcome_is_never_called_a_refusal() {
    use agent_interface_roster::profiles::{Error, runtime_accounts::Failure};
    let unknown = "Whether that change was made isn't known yet.";
    for error in [Error::Unavailable, Error::Invalid, Error::Refused(502)] {
        assert!(words::refusal(Failure::Connection(error), None).starts_with(unknown));
    }
    assert_eq!(
        words::refusal(Failure::Connection(Error::Refused(409)), None),
        "Agent Interface Core didn't make that change."
    );
    // A removal refused while agents hold the account names them.
    let in_use: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/error-account-in-use.json"
    ))
    .unwrap();
    let mut refusal: agent_interface_roster::profiles::runtime_accounts::Refusal =
        serde_json::from_value(in_use["detail"].clone()).unwrap();
    assert_eq!(
        words::refusal(
            Failure::Refused(Box::new(refusal.clone())),
            Some(&snapshot())
        ),
        "Move pinned agents before removal. Still used by: editor."
    );
    // Many holders: a few named, so the notice leaves the controls in view.
    refusal.registration_ids = ["x1", "x2", "x3", "x4", "x5"].map(String::from).to_vec();
    assert_eq!(
        words::refusal(Failure::Refused(Box::new(refusal)), None),
        "Move pinned agents before removal. Still used by: x1, x2, x3 and 2 more."
    );
    // Shared login disclosure names every sharing agent neutrally.
    let others = ["writer", "editor", "reviewer"].map(String::from);
    assert_eq!(
        words::shared_login("guide", &others),
        "guide shares this login with writer, editor, reviewer. If you sign in to a different \
         account, only guide moves."
    );
    // Renewal failure messages from Core's fixtures.
    let renewals: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-account-renewals.json"
    ))
    .unwrap();
    let oob: agent_interface_roster::profiles::runtime_accounts::Refusal =
        serde_json::from_value(renewals["out_of_band_unsupported"]["detail"].clone()).unwrap();
    assert_eq!(
        words::sign_in_refusal(Failure::Refused(Box::new(oob)), "srv1", false),
        "Sign in on srv1. This CLI can’t sign in remotely."
    );
    let unrecorded: agent_interface_roster::profiles::runtime_accounts::SignIn =
        serde_json::from_value(renewals["identity_unrecorded"].clone()).unwrap();
    assert_eq!(
        words::sign_in_body(&unrecorded, "Claude Code"),
        "This account cannot be signed in to again. Add the login as a new account."
    );
}

#[test]
fn a_renewal_that_cannot_be_verified_says_why_and_that_the_login_is_kept() {
    let renewals: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-account-renewals.json"
    ))
    .unwrap();
    let mut action: agent_interface_roster::profiles::runtime_accounts::SignIn =
        serde_json::from_value(renewals["verification_failed"].clone()).unwrap();
    let mut said = |message: &str, account: Option<&str>| {
        action.error.as_mut().unwrap().message = message.into();
        action.account_id = account.map(str::to_owned);
        words::sign_in_body(&action, "Claude Code")
    };
    let core = renewals["verification_failed"]["error"]["message"].as_str();
    let core = core.unwrap();
    assert_eq!(
        said(core, Some("a1")),
        format!("{core} Your previous login is still saved.")
    );
    assert_eq!(
        said(" The code was refused (4)\n", Some("a1")),
        "The code was refused (4). Your previous login is still saved."
    );
    assert_eq!(said(" ", Some("a1")), words::VERIFICATION_FAILED_RENEW);
    // A new account has no login that could be kept.
    assert_eq!(said(core, None), core);
}

/// A name field opened before a rename made elsewhere sends its name against
/// the revision it was opened on, so Core refuses rather than undoes the
/// other; left as opened, it sends nothing.
#[gpui::test]
fn a_rename_is_sent_against_the_revision_it_was_opened_on(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    let machine = "machine-usage-rename";
    let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    fixture["machine"] = machine.into();
    let read = format!("/api/runtime-accounts?machine={machine}");
    let rename = format!("/api/runtime-accounts/b?machine={machine}");
    let first = fixture.clone();
    let mut harness = BoundViewHarness::open(
        "usage-rename",
        View::of(ViewKind::Usage),
        |core| core.route("GET", &read, FakeReply::ok(first)),
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|accounts| accounts.read(cx).writable_here())
    });
    harness.draw();
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    let b = harness.read(|_, cx| {
        accounts
            .read(cx)
            .snapshot()
            .unwrap()
            .account("b")
            .unwrap()
            .clone()
    });
    let renamed_elsewhere = |revision: u64, config_revision: u64, label: &str| {
        let mut snapshot = fixture.clone();
        (snapshot["revision"], snapshot["config_revision"]) =
            (revision.into(), config_revision.into());
        snapshot["runtimes"][0]["items"][1]["label"] = label.into();
        snapshot
    };
    let read_and_draw = |harness: &mut BoundViewHarness, label: &'static str| {
        harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(pane.machine(), cx)));
        harness.wait_until(|_, cx| {
            let pane = accounts.read(cx);
            pane.writable_here() && pane.snapshot().unwrap().account("b").unwrap().label == label
        });
        harness.draw();
    };
    harness.core.route(
        "PATCH",
        &rename,
        FakeReply::json(
            409,
            serde_json::json!({"detail": {
                "reason": "stale_revision",
                "message": "The accounts changed.",
                "current_revision": 44
            }}),
        ),
    );

    // Opened at 42, renamed elsewhere at 43: left as opened, nothing is sent.
    harness.update(|_, window, cx| accounts.update(cx, |pane, cx| pane.rename(&b, window, cx)));
    harness.core.route(
        "GET",
        &read,
        FakeReply::ok(renamed_elsewhere(105, 43, "Theirs")),
    );
    read_and_draw(&mut harness, "Theirs");
    let since = harness.core.requests().len();
    harness
        .update(|_, _, cx| accounts.update(cx, |pane, cx| pane.finish_rename(b.label.clone(), cx)));
    harness.wait_until(|_, cx| accounts.read(cx).renaming.is_none());
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.method == "PATCH")
    );

    // Opened at 43, renamed elsewhere at 44: the new name goes against 43.
    let theirs = harness.read(|_, cx| {
        accounts
            .read(cx)
            .snapshot()
            .unwrap()
            .account("b")
            .unwrap()
            .clone()
    });
    harness
        .update(|_, window, cx| accounts.update(cx, |pane, cx| pane.rename(&theirs, window, cx)));
    harness.core.route(
        "GET",
        &read,
        FakeReply::ok(renamed_elsewhere(106, 44, "Newer")),
    );
    read_and_draw(&mut harness, "Newer");
    let since = harness.core.requests().len();
    harness
        .update(|_, _, cx| accounts.update(cx, |pane, cx| pane.finish_rename("Mine".into(), cx)));
    let patched = harness.drive_until_request(since, "PATCH", &rename);
    assert_eq!(
        patched.json(),
        serde_json::json!({ "label": "Mine", "expected_revision": 43 })
    );
    harness.wait_until(|_, cx| accounts.read(cx).notice.is_some());
    harness.finish();
}

#[gpui::test]
fn the_usage_view_opens_on_accounts_and_pins_against_the_shown_revision(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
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
            .is_some_and(|accounts| accounts.read(cx).snapshot().is_some())
    });
    harness.draw();
    // Opened on Accounts; Usage reads no tokens.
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
                accounts.machine(),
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
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    // Core moved to 105/43; a read still at 104/42 keeps the controls waiting.
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.sending.is_none() && !pane.shown().reading && pane.shown().awaiting.is_some()
    });
    assert!(!harness.read(|_, cx| accounts.read(cx).writable_here()));
    let mut moved = fixture.clone();
    moved["machine"] = machine.into();
    (moved["revision"], moved["config_revision"]) = (105.into(), 43.into());
    harness.core.route(
        "GET",
        &format!("/api/runtime-accounts?machine={machine}"),
        FakeReply::ok(&moved),
    );
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(pane.machine(), cx)));
    harness.wait_until(|_, cx| accounts.read(cx).writable_here());

    // Refresh posts /refresh (never /check) and reads the shown machine again.
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.refresh(cx)));
    harness.drive_until_request(
        since,
        "GET",
        &format!("/api/runtime-accounts?machine={machine}"),
    );
    harness.wait_until(|_, cx| !accounts.read(cx).shown().reading);
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.path.contains("/check"))
    );

    // Rename sends the new name against the revision shown; the same name
    // sends nothing.
    let rename = format!("/api/runtime-accounts/b?machine={machine}");
    harness.core.route(
        "PATCH",
        &rename,
        FakeReply::ok(serde_json::json!({ "revision": 105, "config_revision": 43 })),
    );
    let since = harness.core.requests().len();
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            let b = pane.snapshot().unwrap().account("b").unwrap().clone();
            pane.rename(&b, window, cx);
            pane.finish_rename(b.label.clone(), cx);
            pane.rename(&b, window, cx);
            pane.finish_rename("Work".into(), cx);
        })
    });
    let patched = harness.drive_until_request(since, "PATCH", &rename);
    assert_eq!(
        patched.json(),
        serde_json::json!({ "label": "Work", "expected_revision": 43 })
    );
    assert_eq!(
        harness.core.requests()[since..]
            .iter()
            .filter(|request| request.method == "PATCH")
            .count(),
        1
    );
    harness.wait_until(|_, cx| accounts.read(cx).sending.is_none());
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(pane.machine(), cx)));
    harness.wait_until(|_, cx| accounts.read(cx).writable_here());

    // Restart now names the binding shown; Core refuses it once that moved,
    // in its own words, and the restart is not sent again without them.
    let restart = "/api/agents/editor/restart";
    harness.core.route(
        "POST",
        restart,
        FakeReply::json(
            409,
            serde_json::json!({"detail": {
                "reason": "stale_selection",
                "message": "editor now starts on another account."
            }}),
        ),
    );
    let restart_editor = super::Change::Restart {
        selection: agent_interface_roster::profiles::runtime_accounts::Selection {
            registration_id: "r2".into(),
            runtime: "codex".into(),
            mode: "unsandboxed".into(),
            next_account_id: "a".into(),
        },
    };
    let key = ("r2".to_owned(), "codex".to_owned());
    let snapshot_path = format!("/api/runtime-accounts?machine={machine}");
    // If another window stopped the agent between render and click while its
    // selection (registration/runtime/mode/next) stayed identical, Restart now
    // must not post `start=true` (older peers do not check `running`).
    let mut stopped = moved.clone();
    for binding in stopped["agents"].as_array_mut().unwrap() {
        if binding["registration_id"] == "r2" {
            binding["binding"] = "stopped".into();
            binding["effective_account_id"] = serde_json::Value::Null;
        }
    }
    harness
        .core
        .route("GET", &snapshot_path, FakeReply::ok(&stopped));
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.send(pane.machine(), restart_editor.clone(), cx)
        })
    });
    harness.wait_until(|_, cx| accounts.read(cx).notice.is_some());
    assert_eq!(
        harness
            .read(|_, cx| accounts.read(cx).notice.clone())
            .as_deref(),
        Some(super::words::RESTART_CHANGED)
    );
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.path == restart),
        "stopped agent must not be started by Restart now"
    );

    // Once the live snapshot confirms the agent is still running and pending,
    // Restart now posts Core's atomic Selection guard and surfaces 409 stale_selection.
    harness
        .core
        .route("GET", &snapshot_path, FakeReply::ok(&moved));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(pane.machine(), cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.writable_here()
            && pane
                .binding(&pane.machine(), "r2", "codex")
                .is_some_and(|b| b.binding != BindingKind::Stopped && b.pending_until_restart)
    });
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.send(pane.machine(), restart_editor.clone(), cx)
        })
    });
    let posted = harness.drive_until_request(since, "POST", restart);
    assert_eq!(
        posted.json(),
        serde_json::json!({
            "expected_registration_id": "r2",
            "expected_runtime": "codex",
            "expected_mode": "unsandboxed",
            "expected_next_account_id": "a",
            "resume": false,
            "start": true
        })
    );
    harness.wait_until(|_, cx| accounts.read(cx).notice.is_some());
    assert_eq!(
        harness
            .read(|_, cx| accounts.read(cx).notice.clone())
            .as_deref(),
        Some("editor now starts on another account.")
    );
    assert!(!harness.read(|_, cx| accounts.read(cx).restarts.contains_key(&key)));
    assert_eq!(
        harness.core.requests()[since..]
            .iter()
            .filter(|request| request.path == restart)
            .count(),
        1
    );

    // A restart Core took is held, with no second Restart now, until Core
    // says it ended; a failed one says why.
    let history = "/api/agents/editor/restarts?limit=10&cursor=start";
    harness
        .core
        .route("POST", restart, FakeReply::ok(serde_json::json!({"id": 7})));
    harness.core.route(
        "GET",
        history,
        FakeReply::ok(serde_json::json!({"items": [{"id": 7, "status": "pending", "result": {}}], "next_cursor": null})),
    );
    harness.wait_until(|_, cx| accounts.read(cx).writable_here());
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.send(pane.machine(), restart_editor.clone(), cx)
        })
    });
    harness.wait_until(|_, cx| {
        accounts
            .read(cx)
            .restarts
            .get(&key)
            .map(|(_, agent, id)| (agent.as_str(), *id))
            == Some(("editor", 7))
    });
    harness.wait_until(|_, cx| !accounts.read(cx).shown().reading);
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(pane.machine(), cx)));
    harness.drive_until_request(since, "GET", history);
    harness.wait_until(|_, cx| !accounts.read(cx).shown().reading);
    assert!(harness.read(|_, cx| accounts.read(cx).restarts.contains_key(&key)));
    harness.core.route(
        "GET",
        history,
        FakeReply::ok(serde_json::json!({"items": [
            {"id": 8, "status": "pending", "result": {}},
            {"id": 7, "status": "failed", "result": {"reason": "Its machine went offline."}}
        ], "next_cursor": null})),
    );
    // A refusal shown stays beside it, and while hidden the failure keeps
    // the pane through a profile switch until it is seen.
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.visible.set(false);
            pane.notice = Some("Refused.".into());
            pane.read(pane.machine(), cx)
        })
    });
    harness.wait_until(|_, cx| !accounts.read(cx).restarts.contains_key(&key));
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert_eq!(pane.notice.as_deref(), Some("Refused."));
        assert_eq!(
            pane.failures,
            ["editor wasn't restarted: Its machine went offline."]
        );
        assert!(pane.unfinished());
    });
    harness.finish();
}

#[test]
fn a_cli_takes_the_article_its_name_sounds_like() {
    assert_eq!(
        (words::article("OpenCode"), words::article("Codex")),
        ("an", "a")
    );
}

#[test]
fn a_sign_in_asks_for_what_its_next_action_says_and_a_failure_gives_cores_words() {
    use agent_interface_roster::profiles::runtime_accounts::{
        CodeFormat, NextAction, SignIn, SignInState,
    };
    let fixture = |json: &str| -> SignIn { serde_json::from_str(json).unwrap() };
    let device = fixture(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/sign-in-enter-on-site.json"
    ));
    assert_eq!(words::sign_in_title(&device), "Finish in your browser");
    assert!(words::sign_in_body(&device, "Codex").starts_with("Enter this code"));
    let paste = fixture(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/sign-in-paste-into-app.json"
    ));
    assert!(
        words::sign_in_body(&paste, "Claude")
            .ends_with("including the # in the middle, and bring it back here.")
    );
    let unhinted = SignIn {
        code_format: None,
        ..paste.clone()
    };
    assert!(
        words::sign_in_body(&unhinted, "Claude")
            .ends_with("bring the code it shows you back here.")
    );
    // Whether a browser opened the page isn't known, so none is said to be open.
    let approve = SignIn {
        next_action: NextAction::OpenUrl,
        ..paste.clone()
    };
    let address = SignIn {
        code_format: Some(CodeFormat::CodeOrCallbackUrl),
        ..paste.clone()
    };
    for asked in [&device, &paste, &unhinted, &approve, &address] {
        let said = words::sign_in_body(asked, "Claude");
        assert!(said.contains("in your browser"), "{said}");
        assert!(!said.contains("open"), "{said}");
    }
    // Waiting with no page yet: nothing to approve.
    let mut starting = paste.clone();
    starting.url = None;
    assert_eq!(words::sign_in_title(&starting), "Signing in");
    assert_eq!(
        words::sign_in_body(&starting, "Claude"),
        "Starting Claude's sign-in…"
    );
    let mut failed = paste;
    failed.state = SignInState::Failed;
    assert_eq!(
        words::sign_in_body(&failed, "Claude"),
        "The sign-in failed."
    );
    failed.error = serde_json::from_value(serde_json::json!({
        "code": "callback_unavailable",
        "message": "This provider can't finish signing in here."
    }))
    .ok();
    assert_eq!(
        words::sign_in_body(&failed, "Claude"),
        "This provider can't finish signing in here."
    );
    assert_eq!(words::sign_in_status(&failed, "Claude"), "Claude · failed");
}

// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn an_agents_account_menu_adds_an_account_of_its_cli_only_where_core_can_sign_in(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    let machine = "machine-usage-pin-add";
    let path = format!("/api/runtime-accounts?machine={machine}");
    let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    fixture["machine"] = machine.into();
    let mut harness = BoundViewHarness::open(
        "usage-pin-add",
        View::of(ViewKind::Usage),
        |core| core.route("GET", &path, FakeReply::ok(&fixture)),
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|accounts| accounts.read(cx).writable_here())
    });
    harness.update(|pane, _, cx| pane.show_usage_tab(super::Tab::Agents, cx));
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    let open_menu = |harness: &mut BoundViewHarness| {
        harness.update(|_, _, cx| {
            accounts.update(cx, |pane, cx| {
                pane.menu = Some((pane.machine(), "r1".into(), "codex".into()));
                cx.notify();
            })
        });
        harness.draw();
    };

    open_menu(&mut harness);
    let add = harness
        .visual
        .debug_bounds("pin-add-account")
        .expect("Add a Codex account… in the menu");
    harness
        .visual
        .simulate_click(add.center(), gpui::Modifiers::none());
    harness.draw();
    let (menu, runtime) = harness.read(|_, cx| {
        let pane = accounts.read(cx);
        let runtime = pane.sign_in.as_ref().map(|(dialog, _)| {
            let dialog = dialog.read(cx);
            (dialog.runtime.clone(), dialog.scoped)
        });
        (pane.menu.clone(), runtime)
    });
    assert_eq!(menu, None);
    // Opened for the agent's CLI alone, not the list of every CLI.
    assert_eq!(runtime, Some((Some("codex".to_owned()), true)));

    // Where Core can't sign in to this CLI, the menu offers only pins.
    harness.update(|_, _, cx| accounts.update(cx, |pane, _| pane.sign_in = None));
    let mut refused = fixture.clone();
    refused["runtimes"][0]["capabilities"]["sign_in"] = false.into();
    refused["revision"] = 105.into();
    harness.core.route("GET", &path, FakeReply::ok(&refused));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(pane.machine(), cx)));
    harness.wait_until(|_, cx| accounts.read(cx).snapshot().unwrap().revision == 105);
    open_menu(&mut harness);
    assert!(harness.visual.debug_bounds("pin-add-account").is_none());
    harness.finish();
}

#[test]
fn an_offline_machine_says_when_it_was_seen_in_the_local_day() {
    let now = chrono::FixedOffset::east_opt(3600)
        .unwrap()
        .with_ymd_and_hms(2026, 12, 17, 9, 0, 0)
        .unwrap();
    // 06:52 UTC is 07:52 here, today; the day before reads as its date.
    let today = Some("2026-12-17T06:52:00Z");
    assert_eq!(words::seen(today, &now).as_deref(), Some("07:52"));
    assert_eq!(
        words::offline_row(words::seen(Some("2026-12-14T12:00:00Z"), &now).as_deref()),
        "offline · seen Mon 14 Dec"
    );
    assert_eq!(
        words::last_seen(today, &now, Some(3)),
        "Last seen today at 07:52 · 3 accounts then"
    );
    assert_eq!(words::last_seen(None, &now, Some(1)), "1 account then");
    assert_eq!(words::offline_row(None), "offline");
}

#[gpui::test]
fn usage_stays_without_an_error_while_the_home_moves(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    let mut harness = BoundViewHarness::open(
        "work",
        View::of(ViewKind::Usage),
        |core| {
            let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
                "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
            ))
            .unwrap();
            fixture["machine"] = "machine-work".into();
            let path = "/api/runtime-accounts?machine=machine-work";
            core.route("GET", path, FakeReply::ok(fixture));
            let busy = FakeReply::refused(503, "unavailable", "Busy");
            core.route("GET", "/api/profile/machines", busy);
        },
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    let idle = |pane: &super::Pane| {
        !pane.machines.reading
            && !pane.migration.reading
            && !pane.strategies.reading
            && pane.held.values().all(|held| !held.reading)
    };
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        idle(pane) && pane.machines.error.is_some() && pane.snapshot().is_some()
    });
    harness.core.set_away(true);
    let read = accounts.clone();
    harness.update(|_, _, cx| {
        read.update(cx, |pane, cx| {
            pane.read_machines(cx);
            pane.read_migration(cx);
            pane.read_strategies(cx);
            pane.read("machine-work".into(), cx);
        });
    });
    harness.wait_until(|_, cx| idle(accounts.read(cx)));
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert_eq!(pane.machines.error, None);
        assert!(!pane.migration.unread && !pane.strategies.unread);
        assert!(pane.snapshot().is_some());
        assert_eq!(pane.held["machine-work"].error, None);
    });
    harness.finish();
}

/// What failed as the home went away is not said beside the profile's line, and
/// is still not taken for a list that is empty.
#[gpui::test]
fn reads_that_failed_before_the_home_moves_are_silent_until_it_is_back(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    const ROUTES: [&str; 2] = [
        "/api/profile/auth-migration",
        "/api/runtime-accounts/strategies",
    ];
    let mut harness = BoundViewHarness::open(
        "work",
        View::of(ViewKind::Usage),
        |core| {
            for path in ROUTES {
                core.route("GET", path, FakeReply::raw(500, ""));
            }
        },
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    let agents = harness.read(|pane, _| pane.agents.clone());
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.set_tab(super::Tab::Agents, cx)));
    // Whether each failure is said, and whether each list is held as unread.
    let state = |harness: &mut BoundViewHarness| {
        harness.update(|_, _, cx| {
            accounts.update(cx, |pane, cx| {
                pane.read_migration(cx);
                pane.read_strategies(cx);
            })
        });
        harness.wait_until(|_, cx| {
            let pane = accounts.read(cx);
            !pane.migration.reading && !pane.strategies.reading
        });
        harness.draw();
        let said = ["accounts-retry-migration", "accounts-retry-strategies"]
            .map(|notice| harness.visual.debug_bounds(notice).is_some());
        let unread = harness.read(|_, cx| {
            let pane = accounts.read(cx);
            [pane.migration.unread, pane.strategies.unread]
        });
        (said, unread)
    };
    assert_eq!(state(&mut harness), ([true; 2], [true; 2]));
    harness.core.set_away(true);
    harness.wait_until(|_, _| agents.away().is_some());
    assert_eq!(state(&mut harness), ([false; 2], [true; 2]));

    let entries = serde_json::json!({ "revision": 1, "entries": [], "strategies": [] });
    for path in ROUTES {
        harness.core.route("GET", path, FakeReply::ok(&entries));
    }
    harness.core.set_away(false);
    harness.wait_until(|_, _| agents.away().is_none());
    assert_eq!(state(&mut harness), ([false; 2], [false; 2]));
    harness.finish();
}

#[gpui::test]
fn usage_names_its_profile_and_local_machine_and_retries_only_discovery(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    const MACHINES: &str = "/api/profile/machines";
    let mut harness = BoundViewHarness::open(
        "work",
        View::of(ViewKind::Usage),
        |core| {
            core.route(
                "GET",
                MACHINES,
                FakeReply::refused(503, "unavailable", "Busy"),
            );
            let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
                "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
            ))
            .unwrap();
            fixture["machine"] = "machine-work".into();
            core.route(
                "GET",
                "/api/runtime-accounts?machine=machine-work",
                FakeReply::ok(fixture),
            );
        },
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.machines.error.is_some() && pane.snapshot().is_some()
    });
    harness.draw();
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert_eq!(pane.connection.profile_name(), "work");
        assert_eq!(
            pane.machine_scope(),
            format!("{} (laptop)", words::this_machine())
        );
    });
    // The way to another profile is in the machine menu.
    press_machines(&mut harness);
    assert!(
        harness
            .visual
            .debug_bounds("usage-switch-profile")
            .is_some()
    );
    press_machines(&mut harness);
    let retry = harness
        .visual
        .debug_bounds("accounts-retry-machines")
        .unwrap();
    let since = harness.core.request_cursor();
    harness.core.route(
        "GET",
        MACHINES,
        FakeReply::ok(serde_json::json!({"machines": [
            {"id": "machine-work", "name": "studio", "home": true, "state": "online"}
        ]})),
    );
    harness
        .visual
        .simulate_click(retry.center(), gpui::Modifiers::none());
    harness.wait_until(|_, cx| accounts.read(cx).machines.error.is_none());
    harness.draw();
    assert!(
        harness
            .visual
            .debug_bounds("accounts-retry-machines")
            .is_none()
    );
    press_machines(&mut harness);
    assert!(
        harness
            .visual
            .debug_bounds("accounts-machine-machine-work")
            .is_some()
    );
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert_eq!(
            pane.machine_scope(),
            format!("{} (studio)", words::this_machine())
        );
        assert_eq!(pane.listed().len(), 1);
    });
    let requests = harness.core.requests();
    assert_eq!(
        requests[since..]
            .iter()
            .filter(|r| r.path == MACHINES)
            .count(),
        1
    );
    assert!(
        !requests[since..]
            .iter()
            .any(|r| r.path.starts_with("/api/runtime-accounts?"))
    );
    harness.finish();
}

#[gpui::test]
fn several_machines_list_in_the_header_menu_and_one_that_cant_be_read_says_so(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    let local = "machine-usage-machines";
    let (devbox, buildbox) = ("devbox-id", "buildbox-id");
    let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    fixture["machine"] = local.into();
    let mut harness = BoundViewHarness::open(
        "usage-machines",
        View::of(ViewKind::Usage),
        |core| {
            core.route(
                "GET",
                "/api/profile/machines",
                FakeReply::ok(serde_json::json!({"machines": [
                    {"id": devbox, "name": "devbox", "home": false, "state": "online"},
                    {"id": local, "name": "macbook", "home": true, "state": "online"},
                    {"id": buildbox, "name": "buildbox", "home": false, "state": "offline",
                     "last_seen": "2026-12-17T07:52:00Z"},
                ]})),
            );
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={local}"),
                FakeReply::ok(&fixture),
            );
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={devbox}"),
                FakeReply::refused(503, "machine_unreachable", "devbox did not answer."),
            );
        },
        cx,
    );
    let accounts = |harness: &BoundViewHarness| harness.read(|pane, _| pane.accounts.clone());
    harness.wait_until(|pane, cx| {
        pane.accounts.as_ref().is_some_and(|accounts| {
            let pane = accounts.read(cx);
            pane.listed().len() > 1 && pane.snapshot().is_some() && pane.held_of(devbox).unreadable
        })
    });
    let accounts = accounts(&harness).unwrap();
    harness.draw();
    // This machine heads the menu whatever Core's order; the offline one
    // is listed but never read.
    let order: Vec<String> = harness.read(|_, cx| {
        accounts
            .read(cx)
            .listed()
            .into_iter()
            .map(|m| m.id)
            .collect()
    });
    assert_eq!(order, [local, devbox, buildbox]);
    assert!(
        !harness
            .core
            .requests()
            .iter()
            .any(|request| request.path.contains(buildbox))
    );
    press_machines(&mut harness);
    for machine in [local, devbox, buildbox] {
        assert!(
            harness
                .visual
                .debug_bounds(format!("accounts-machine-{machine}").leak())
                .is_some(),
            "{machine} in the menu"
        );
    }
    press_machines(&mut harness);
    assert!(harness.visual.debug_bounds("accounts-add").is_some());

    // Choosing devbox shows why its accounts aren't there, with Try again.
    let click = |harness: &mut BoundViewHarness, selector: String| {
        let selector: &'static str = selector.leak();
        let at = harness.visual.debug_bounds(selector).expect(selector);
        harness
            .visual
            .simulate_click(at.center(), gpui::Modifiers::none());
        harness.draw();
    };
    press_machines(&mut harness);
    click(&mut harness, format!("accounts-machine-{devbox}"));
    assert_eq!(
        harness.read(|_, cx| accounts.read(cx).chosen.clone()),
        devbox
    );
    assert!(harness.visual.debug_bounds("accounts-try-again").is_some());
    // Add account stays in the header: its picker names each machine.
    assert!(harness.visual.debug_bounds("accounts-add").is_some());
    let since = harness.core.requests().len();
    click(&mut harness, "accounts-try-again".into());
    harness.drive_until_request(
        since,
        "GET",
        &format!("/api/runtime-accounts?machine={devbox}"),
    );

    // The offline machine says so, and is not read.
    let since = harness.core.requests().len();
    press_machines(&mut harness);
    click(&mut harness, format!("accounts-machine-{buildbox}"));
    assert!(harness.visual.debug_bounds("accounts-try-again").is_some());
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|request| request.path.contains(buildbox))
    );
    harness.finish();
}

/// A machine read before it went offline keeps its accounts as last read,
/// with nothing to change on them.
#[gpui::test]
fn a_machine_gone_offline_keeps_its_last_read_but_takes_no_changes(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    let local = "machine-usage-gone";
    let devbox = "devbox-gone";
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    let on = |machine: &str| {
        let mut snapshot = fixture.clone();
        snapshot["machine"] = machine.into();
        snapshot
    };
    let machines = |state: &str| {
        serde_json::json!({"machines": [
            {"id": local, "name": "macbook", "home": true, "state": "online"},
            {"id": devbox, "name": "devbox", "home": false, "state": state},
        ]})
    };
    let (local_read, devbox_read, online) = (on(local), on(devbox), machines("online"));
    let mut harness = BoundViewHarness::open(
        "usage-gone",
        View::of(ViewKind::Usage),
        |core| {
            core.route("GET", "/api/profile/machines", FakeReply::ok(online));
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={local}"),
                FakeReply::ok(local_read),
            );
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={devbox}"),
                FakeReply::ok(devbox_read),
            );
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|accounts| accounts.read(cx).writable(devbox))
    });
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    // A failed refresh must not look like removal or switch back to local.
    harness
        .update(|_, _, cx| accounts.update(cx, |pane, cx| pane.choose_machine(devbox.into(), cx)));
    harness.core.route(
        "GET",
        "/api/profile/machines",
        FakeReply::refused(404, "missing", "Missing"),
    );
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).machines.error.is_some());
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(pane.listed().len() > 1);
        assert_eq!(pane.chosen, devbox);
        assert_eq!(pane.machine_scope(), "devbox");
        // Nor end a sign-in there: it was online when last read.
        assert!(pane.spots().iter().all(|spot| !spot.unavailable));
    });
    harness.core.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(machines("offline")),
    );
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).offline(devbox));
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(pane.held_of(devbox).snapshot.is_some(), "kept as last read");
        assert!(!pane.writable(devbox));
        assert!(!pane.remote_available(devbox));
        assert!(!pane.pinnable(devbox, "r1", "codex"));
    });
    harness.finish();
}

/// Limited by the provider with no spent window to wait out: no reset is
/// given as when the account works again, with a figure or without one.
#[test]
fn a_limited_account_with_no_spent_window_names_no_reset() {
    let mut snapshot = snapshot();
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    let said = |snapshot: &Snapshot| drawn(snapshot.account("b").unwrap(), now);
    snapshot.runtimes[0].items[1].quota.state = QuotaState::Limited;
    assert_eq!(said(&snapshot), ["Waiting for reset | 88% | 78% | "]);
    let quota = &mut snapshot.runtimes[0].items[1].quota;
    (quota.week_used_pct, quota.session_used_pct) = (None, None);
    assert!(quota.week_resets_at.is_some());
    assert_eq!(said(&snapshot), ["Waiting for reset |  |  | "]);
}

#[test]
fn a_line_has_a_session_only_when_the_subscription_has_one() {
    let mut snapshot = snapshot();
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    let said = |snapshot: &Snapshot| drawn(snapshot.account("b").unwrap(), now);
    assert_eq!(said(&snapshot), [" | 88% | 78% | Mon 21 Dec"]);
    // Only the week reported: no session anywhere, and the detail says so.
    let quota = &mut snapshot.runtimes[0].items[1].quota;
    (quota.session_used_pct, quota.session_resets_at) = (None, None);
    assert!(words::week_only_reported(quota));
    assert_eq!(said(&snapshot), [" | - | 78% | Mon 21 Dec"]);
    // A reading that isn't fresh is drawn as one, and its tooltip says so.
    let quota = &mut snapshot.runtimes[0].items[1].quota;
    (quota.fresh, quota.session_used_pct) = (false, Some(9.0));
    assert!(!words::week_only_reported(quota));
    assert_eq!(said(&snapshot), [" | 91% stale | 78% stale | Mon 21 Dec"]);
    let line = words::lines(snapshot.account("b").unwrap(), now).remove(0);
    assert_eq!(
        line.week.unwrap().tip,
        "This week \u{b7} Last known 78% left \u{b7} resets Mon 21 Dec, 00:00 UTC"
    );
    // Nothing reported: no bar, no figure that reads as 0%.
    let quota = &mut snapshot.runtimes[0].items[1].quota;
    (
        quota.week_used_pct,
        quota.week_resets_at,
        quota.session_used_pct,
    ) = (None, None, None);
    assert_eq!(said(&snapshot), ["No limits reported | - | - | "]);
    // Signed out, the week as last known stays, faded.
    let quota = &mut snapshot.runtimes[0].items[1].quota;
    (quota.state, quota.week_used_pct) = (QuotaState::SignedOut, Some(22.0));
    assert_eq!(said(&snapshot), ["Signed out | - | 78% stale | "]);
}

#[test]
fn running_on_an_unknown_account_can_restart_only_onto_a_supported_saved_target() {
    let mut data = snapshot();
    let mut agent = data.agents[1].clone();
    agent.effective_account_id = None;
    agent.binding = BindingKind::Unknown;
    for pending in [true, false] {
        agent.pending_until_restart = pending;
        agent.next_account_id = Some("a".into());
        data.runtimes[0].capabilities.managed_modes = vec![agent.mode.clone()];
        assert!(super::restartable(&data, &agent));
        assert_eq!(words::quota_account(&agent), None);
        let status = words::agent_cell(&agent, &data).moves.unwrap();
        assert_eq!(status, "Current account unknown · Next start · Personal");
        data.runtimes[0].capabilities.managed_modes = vec!["sandboxed".into()];
        assert!(!super::restartable(&data, &agent));
        data.runtimes[0].capabilities.managed_modes = vec![agent.mode.clone()];
        for id in [Some("missing".into()), None] {
            agent.next_account_id = id;
            assert!(!super::restartable(&data, &agent));
        }
    }
}

#[test]
fn zero_or_one_account_preserves_the_choice_in_either_mode() {
    let mut data = snapshot();
    data.runtimes[0].items.truncate(1);
    data.runtimes[0].capabilities.managed_modes.clear();
    for agent in &data.agents {
        let mut agent = agent.clone();
        agent.binding = BindingKind::Stopped;
        agent.effective_account_id = None;
        agent.pinned_account_id = None;
        let followed = words::agent_cell(&agent, &data);
        assert_eq!(followed.primary, "Use default");
        assert_eq!(followed.secondary, "Personal");
        agent.pinned_account_id = Some("a".into());
        assert!(words::agent_cell(&agent, &data).pinned);
        assert!(!super::restartable(&data, &agent));
    }
    let pool = &mut data.runtimes[0];
    pool.items.clear();
    pool.default_account_id = None;
    for agent in &data.agents {
        let mut agent = agent.clone();
        agent.binding = BindingKind::Stopped;
        agent.effective_account_id = None;
        agent.pinned_account_id = None;
        agent.next_account_id = None;
        let cell = words::agent_cell(&agent, &data);
        assert_eq!(cell.primary, "No default");
        assert!(!cell.pinned);
        assert!(!super::restartable(&data, &agent));
    }
}

// debug_bounds opens a separate GPUI window update per selector. Collect
// all the measured elements in the same prepaint pass after a resize.
type Rect = gpui::Bounds<gpui::Pixels>;
pub(super) type Geometry = std::rc::Rc<std::cell::RefCell<Vec<(String, Rect)>>>;

impl super::Pane {
    pub(super) fn measure(
        &self,
        element: gpui::Stateful<gpui::Div>,
        key: String,
    ) -> gpui::Stateful<gpui::Div> {
        use gpui::prelude::*;
        let Some(geometry) = self.geometry.clone() else {
            return element;
        };
        element.relative().child(
            gpui::canvas(
                move |bounds, _, _| geometry.borrow_mut().push((key.clone(), bounds)),
                |_, _, _, _| {},
            )
            .absolute()
            .left_0()
            .top_0()
            .size_full(),
        )
    }
}

#[gpui::test]
fn claude_names_fit_wide_and_narrow_and_make_default_keeps_the_machine(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::{
        design::{colors, tokens},
        tests::FakeReply,
    };
    use agent_interface_model::{View, ViewKind};
    use gpui::px;
    let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    let machine = "machine-usage-narrow";
    fixture["machine"] = machine.into();
    let pool = &mut fixture["runtimes"][0];
    pool["runtime"] = "claude".into();
    for (index, label) in ["Claude Code", "Claude Code 2"].into_iter().enumerate() {
        pool["items"][index]["label"] = label.into();
        pool["items"][index]["runtime"] = "claude".into();
    }
    pool["capabilities"]["managed_modes"] = serde_json::json!([]);
    for agent in fixture["agents"].as_array_mut().unwrap() {
        agent["runtime"] = "claude".into();
    }
    let make = format!("/api/runtime-accounts/b/make-default?machine={machine}");
    let mut harness = BoundViewHarness::open(
        "usage-narrow",
        View::of(ViewKind::Usage),
        |core| {
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={machine}"),
                FakeReply::ok(&fixture),
            );
            core.route(
                "POST",
                &make,
                FakeReply::ok(serde_json::json!({"revision":105,"config_revision":43})),
            );
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|a| a.read(cx).writable_here())
    });
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.geometry = Some(Default::default());
            cx.notify();
        })
    });
    // Wide, with each line's meters beside the name, and at the sidebar's
    // width, with the figures under it.
    for width in [1100., 288.] {
        let narrow = width < tokens().size.accounts_narrow;
        harness
            .visual
            .simulate_resize(gpui::size(px(width), px(900.)));
        harness.draw();
        // Pane's width tracker schedules a second frame for the new layout.
        harness.update(|_, window, cx| {
            window.simulate_next_frame(cx);
        });
        harness.draw();
        let frame = harness.read(|_, cx| {
            let pane = accounts.read(cx);
            assert_eq!(pane.narrow, narrow);
            pane.geometry.as_ref().unwrap().borrow().clone()
        });
        let rect = |key: String| {
            let mut found = frame.iter().filter(|(id, _)| id == &key);
            let (_, bounds) = found
                .next()
                .unwrap_or_else(|| panic!("missing {key} in {frame:?}"));
            assert!(found.next().is_none(), "duplicate {key}");
            *bounds
        };
        let list = rect(format!("{machine}-list"));
        for (id, label) in [("a", "Claude Code"), ("b", "Claude Code 2")] {
            let key = format!("{machine}-claude-{id}");
            let row = rect(format!("{key}-row"));
            let bounds = rect(format!("{key}-name"));
            let below = narrow.then(|| rect(format!("{key}-status")));
            let contains = |outer: Rect, inner: Rect| {
                outer.left() <= inner.left()
                    && outer.top() <= inner.top()
                    && outer.right() >= inner.right()
                    && outer.bottom() >= inner.bottom()
            };
            assert!(
                contains(list, row)
                    && contains(row, bounds)
                    && below.is_none_or(|below| contains(row, below)),
                "{key} at {width} in {frame:?}"
            );
            let needed = harness.update(|_, window, _| {
                let t = tokens();
                let run = gpui::TextRun {
                    len: label.len(),
                    font: gpui::Font {
                        family: t.font.ui.clone().into(),
                        weight: t.text.row_selected.weight(),
                        ..window.text_style().font()
                    },
                    color: colors().text.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                window
                    .text_system()
                    .shape_line(label.into(), t.text.row_selected.size(), &[run], None)
                    .width
            });
            assert!(
                bounds.size.width >= needed,
                "{label} must fit without ellipsis at {width}"
            );
            assert!(below.is_none_or(|below| bounds.bottom() <= below.top()));
            assert!(
                list.right() <= px(width)
                    && bounds.left() >= list.left()
                    && bounds.right() <= list.right(),
                "{label} at {width}, name {bounds:?}, list {list:?}"
            );
        }
    }
    // Make default is in the row's menu.
    for selector in ["account-more-b", "account-make-default"] {
        let target = harness.visual.debug_bounds(selector).expect(selector);
        harness
            .visual
            .simulate_click(target.center(), gpui::Modifiers::none());
        harness.draw();
    }
    let post = harness.drive_until_request(0, "POST", &make);
    assert_eq!(post.json(), serde_json::json!({"expected_revision":42}));
    harness.finish();
}

#[gpui::test]
fn both_modes_can_fix_todays_default_and_reset_after_it_changes(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use serde_json::json;
    let machine = "machine-usage-follow";
    let path = format!("/api/runtime-accounts?machine={machine}");
    let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    fixture["machine"] = machine.into();
    for agent in fixture["agents"].as_array_mut().unwrap() {
        agent["pinned_account_id"] = json!(null);
        agent["effective_account_id"] = "a".into();
        agent["pending_until_restart"] = false.into();
    }
    let mut harness = BoundViewHarness::open(
        "usage-follow",
        View::of(ViewKind::Usage),
        |core| core.route("GET", &path, FakeReply::ok(&fixture)),
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|a| a.read(cx).writable_here())
    });
    harness.update(|pane, _, cx| pane.show_usage_tab(super::Tab::Agents, cx));
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    let settle = |h: &mut BoundViewHarness, revision| {
        h.wait_until(|_, cx| {
            let a = accounts.read(cx);
            a.writable_here() && !a.shown().reading && a.snapshot().unwrap().revision == revision
        });
        h.draw();
    };
    let click = |h: &mut BoundViewHarness, selector: &'static str| {
        let at = h.visual.debug_bounds(selector).expect(selector);
        h.visual
            .simulate_click(at.center(), gpui::Modifiers::none());
        h.draw();
    };
    harness
        .visual
        .simulate_resize(gpui::size(gpui::px(480.), gpui::px(900.)));
    let mut revision = 104_u64;
    settle(&mut harness, revision);
    for (index, registration, selector) in [
        (0, "r1", "agent-account-machine-usage-follow-r1-codex"),
        (1, "r2", "agent-account-machine-usage-follow-r2-codex"),
    ] {
        let put = format!("/api/runtime-accounts/bindings/{registration}?machine={machine}");
        let (old, new) = if index == 0 { ("a", "b") } else { ("b", "a") };
        for reset in [false, true] {
            let since = harness.core.requests().len();
            click(&mut harness, selector);
            assert!(harness.visual.debug_bounds("pin-follow-default").is_some());
            assert!(harness.visual.debug_bounds("pin-a").is_some());
            assert!(harness.visual.debug_bounds("pin-b").is_some());
            let pin = (!reset).then_some(old);
            let expected = fixture["config_revision"].as_u64().unwrap();
            revision += 1;
            fixture["revision"] = revision.into();
            fixture["config_revision"] = (expected + 1).into();
            let agent = &mut fixture["agents"][index];
            agent["pinned_account_id"] = json!(pin);
            let next = pin.unwrap_or(new);
            agent["next_account_id"] = next.into();
            agent["pending_until_restart"] = (next != "a").into();
            harness.core.route("GET", &path, FakeReply::ok(&fixture));
            harness.core.route(
                "PUT",
                &put,
                FakeReply::ok(json!({"revision":revision,"config_revision":expected+1})),
            );
            click(
                &mut harness,
                if reset {
                    "pin-follow-default"
                } else if index == 0 {
                    "pin-a"
                } else {
                    "pin-b"
                },
            );
            let request = harness.drive_until_request(since, "PUT", &put);
            assert_eq!(
                request.json(),
                json!({"runtime":"codex","pinned_account_id":pin,"expected_revision":expected})
            );
            settle(&mut harness, revision);
            if !reset {
                // Another operator changes the default. Neither session moves.
                revision += 1;
                fixture["revision"] = revision.into();
                fixture["config_revision"] = (expected + 2).into();
                let pool = &mut fixture["runtimes"][0];
                pool["default_account_id"] = new.into();
                for item in pool["items"].as_array_mut().unwrap() {
                    item["is_default"] = (item["id"] == new).into();
                }
                let follower = &mut fixture["agents"][1 - index];
                follower["next_account_id"] = new.into();
                follower["pending_until_restart"] = (new != "a").into();
                harness.core.route("GET", &path, FakeReply::ok(&fixture));
                harness.update(|_, _, cx| {
                    accounts.update(cx, |pane, cx| pane.read(pane.machine(), cx))
                });
                settle(&mut harness, revision);
            }
            harness.read(|_, cx| {
                let data = accounts.read(cx).snapshot().unwrap();
                for (i, binding) in data.agents.iter().enumerate() {
                    let cell = words::agent_cell(binding, data);
                    let fixed = !reset && i == index;
                    assert_eq!(cell.pinned, fixed);
                    assert_eq!(words::quota_account(binding), Some("a"));
                    let chosen = if fixed { old } else { new };
                    let label = words::label(data, chosen);
                    if fixed {
                        assert_eq!(cell.primary, label);
                    } else {
                        assert_eq!(cell.primary, "Use default");
                        assert_eq!(cell.secondary, label);
                    }
                    assert_eq!(
                        cell.moves.as_deref(),
                        (chosen == "b").then_some("Running · Personal · Next start · Work Max")
                    );
                }
            });
        }
    }
    assert!(
        !harness
            .core
            .requests()
            .iter()
            .any(|r| r.path.contains("sign-in") || r.path.contains("restart"))
    );
    harness.finish();
}

#[gpui::test]
fn signed_out_account_offers_add_account_recovery_when_not_renewable(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    let machine = "machine-signed-out-recovery";
    let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    fixture["machine"] = machine.into();
    fixture["runtimes"][0]["capabilities"]["sign_in"] = true.into();
    fixture["runtimes"][0]["capabilities"]["renew"]["supported"] = false.into();
    fixture["runtimes"][0]["items"][0]["quota"]["state"] = "signed_out".into();
    let mut harness = BoundViewHarness::open(
        "signed-out-recovery",
        View::of(ViewKind::Usage),
        |core| {
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={machine}"),
                FakeReply::ok(&fixture),
            )
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|accounts| accounts.read(cx).snapshot().is_some())
    });
    // Its row says Signed out; opened, it says what to do.
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.select("a".into(), cx)));
    harness.draw();
    assert!(
        harness
            .visual
            .debug_bounds("account-callout-sign-in")
            .is_none()
    );
    assert!(
        harness
            .visual
            .debug_bounds("account-callout-add-account")
            .is_some()
    );
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            pane.add_account(Some("codex".into()), window, cx)
        })
    });
    harness.read(|_, cx| {
        let dialog = accounts
            .read(cx)
            .sign_in
            .as_ref()
            .expect("add account dialog should open for recovery")
            .0
            .read(cx);
        assert_eq!(dialog.runtime.as_deref(), Some("codex"));
        assert!(dialog.scoped);
    });
    harness.finish();
}

/// Antigravity's model groups and Claude Code's weeks by model are each
/// drawn under the provider's name, and the least left of them counts.
#[test]
fn every_window_of_every_group_is_shown_and_the_least_left_counts() {
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    let mut quota: Quota = serde_json::from_value(serde_json::json!({
        "state": "healthy", "fresh": true, "observed_at": "2026-12-14T09:59:00Z",
        "week_used_pct": 22.0,
        "groups": [
            {"id": "gemini", "label": "Gemini Models", "windows": [
                {"id": "session", "minutes": 300, "used_pct": 40.0,
                 "resets_at": "2026-12-14T11:40:00Z"},
                {"id": "week", "minutes": 10080, "used_pct": 22.0,
                 "resets_at": "2026-12-16T16:00:00Z"}]},
            {"id": "3p", "label": "Claude and GPT models", "windows": [
                {"id": "session", "minutes": 300, "used_pct": 5.0},
                {"id": "week", "minutes": 10080, "used_pct": 91.0, "disabled": true},
                {"id": "fortnight", "minutes": 20160, "used_pct": 92.0}]},
            {"id": "empty", "label": "Nothing", "windows": []}
        ]
    }))
    .unwrap();
    let lines = |quota: &Quota| {
        let mut snapshot = snapshot();
        snapshot.runtimes[0].items[1].quota = quota.clone();
        drawn(&snapshot.runtimes[0].items[1], now)
    };
    // A second long window of a group takes a line of its own, named.
    assert_eq!(
        lines(&quota),
        [
            "Gemini Models | 60% | 78% | Wed 16 Dec",
            "Claude and GPT models | 95% | Off | ",
            "14 days | - | 8% low | ",
        ]
    );
    // Only some models' window is low: the account works on the others, so
    // it is judged by those and the low one is said apart.
    let said = |quota: &Quota| {
        format!(
            "{} | {}",
            words::state_tag(quota).unwrap_or("-"),
            words::week_left(&words::tightest(quota).quota).text
        )
    };
    assert_eq!(said(&quota), "- | 78% left");
    assert_eq!(
        words::scoped(&quota, now),
        ["Claude and GPT models 8% left · 14 days"]
    );
    // Nothing low: the first group's week, its session beside it.
    quota.groups.as_mut().unwrap()[1].windows.truncate(1);
    assert_eq!(said(&quota), "- | 78% left");
    assert_eq!(lines(&quota)[1], "Claude and GPT models | 95% | - | ");
    let read = words::tightest(&quota);
    assert_eq!(read.group, Some("Gemini Models"));
    assert_eq!(words::session_left(&read.quota).text, "60% left");
    // The session is the low one: it is what the row reads.
    let windows = |windows: serde_json::Value| -> Quota {
        serde_json::from_value(serde_json::json!({
            "state": "healthy", "fresh": true, "observed_at": "2026-12-14T09:59:00Z",
            // The older fields say something else, and are not read.
            "week_used_pct": 1.0, "session_used_pct": 1.0,
            "groups": [{"id": "default", "windows": windows}]
        }))
        .unwrap()
    };
    let session = windows(serde_json::json!([
        {"id": "session", "minutes": 300, "used_pct": 95.0,
         "resets_at": "2026-12-14T11:40:00Z"},
        {"id": "week", "minutes": 10080, "used_pct": 22.0}]));
    assert_eq!(said(&session), "Low | 5% left");
    assert_eq!(lines(&session), [" | 5% low | 78% | "]);
    // A month alone, and a length with no name: a long window that is not
    // a week is named, since the column over it says week.
    let month = windows(serde_json::json!([
        {"id": "month", "minutes": 43200, "used_pct": 95.0}]));
    assert_eq!(said(&month), "Low | 5% left");
    assert_eq!(lines(&month), ["month | - | 5% low | "]);
    let odd = windows(serde_json::json!([
        {"id": "burst", "minutes": 90, "used_pct": 10.0},
        {"id": "long", "minutes": 2160, "used_pct": 10.0},
        {"id": "day", "minutes": 1440, "used_pct": 10.0}]));
    assert_eq!(
        lines(&odd),
        ["36 hours | 90% | 90% | ", "1 day | - | 90% | "]
    );
    let burst = words::lines(
        &Account {
            quota: odd.clone(),
            ..snapshot().runtimes[0].items[1].clone()
        },
        now,
    )
    .remove(0)
    .session
    .unwrap();
    assert_eq!(burst.tip, "90 minutes \u{b7} 90% left");
    assert_eq!(said(&odd), "- | 90% left");
    // Every window switched off: nothing is in force, so no figure and
    // no warning.
    let off = windows(serde_json::json!([
        {"id": "week", "minutes": 10080, "used_pct": 99.0, "disabled": true}]));
    assert_eq!(words::state_tag(&off), None);
    assert_eq!(lines(&off), [" | - | Off | "]);
    // Which is not a provider that reports no window at all.
    let mut none = off.clone();
    none.groups = Some(Vec::new());
    assert_eq!(lines(&none), ["No limits reported | - | - | "]);
    // Low is Core's line: 90 used or more, in a window just read.
    let week = |used: f64| {
        windows(serde_json::json!([{"id": "week", "minutes": 10080, "used_pct": used}]))
    };
    assert_eq!(words::state_tag(&week(89.99)), None);
    assert_eq!(words::state_tag(&week(90.0)), Some("Low"));
    // A stale reading warns of nothing.
    let mut stale = windows(serde_json::json!([
        {"id": "week", "minutes": 10080, "used_pct": 95.0}]));
    stale.fresh = false;
    assert_eq!(words::state_tag(&stale), None);
    // An older Core sends no groups: the week and the session as before,
    // and a session running low alone is said too.
    quota.groups = None;
    assert_eq!(lines(&quota), [" | - | 78% | "]);
    assert_eq!(words::state_tag(&quota), None);
    quota.session_used_pct = Some(95.0);
    assert_eq!(words::state_tag(&quota), Some("Low"));
}

#[test]
fn a_reading_that_could_not_be_had_says_why() {
    let mut snapshot = snapshot();
    let account = &mut snapshot.runtimes[0].items[0];
    assert_eq!(words::unavailable(account), None);
    account.quota.unavailable_reason = Some("provider_error".into());
    assert_eq!(
        words::unavailable(account).unwrap(),
        "Codex didn’t answer when asked what is left."
    );
    // A wait before Core asks again is said, without promising when.
    account.quota.next_check_after = Some("2026-12-14T10:12:00.500Z".into());
    assert_eq!(
        words::unavailable(account).unwrap(),
        "Codex didn’t answer when asked what is left. It isn’t asked again before Mon 14 Dec, 10:12 UTC."
    );
    // Signed out by the reason alone is said; with the state too, the
    // tag and the callout say it.
    account.quota.unavailable_reason = Some("signed_out".into());
    assert_eq!(
        words::unavailable(account).unwrap(),
        "This account is signed out of Codex, so what is left can’t be read."
    );
    account.quota.state = QuotaState::SignedOut;
    assert_eq!(words::unavailable(account), None);
    // With no window to show, the row and the account say the read failed
    // or is under way, not that the provider reports nothing.
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    let mut row = |quota: serde_json::Value| {
        let account = &mut snapshot.runtimes[0].items[0];
        account.quota = serde_json::from_value(quota).unwrap();
        let account = account.clone();
        (
            drawn(&account, now).join(" / "),
            words::nothing_reported(&account),
        )
    };
    assert_eq!(
        row(
            serde_json::json!({"state": "unknown", "observed_at": "2026-12-14T09:59:00Z",
            "unavailable_reason": "provider_error"})
        ),
        (
            "Not read | - | - | ".into(),
            "Codex didn’t answer when asked what is left.".into()
        )
    );
    let (line, _) = row(serde_json::json!({"state": "unknown", "checking": true}));
    assert_eq!(line, "Checking\u{2026} | - | - | ");
}

/// Showing Usage has Core read every online machine's accounts from their
/// providers once each, a machine found later included; asking again while
/// Core is asked adds no request, and a read behind the revision Core
/// answered with is followed by another.
#[gpui::test]
fn each_machine_is_asked_once_and_a_read_behind_the_answer_reads_again(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    let (local, devbox) = ("machine-usage-asked", "devbox-asked");
    let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    let read = |machine: &str| format!("/api/runtime-accounts?machine={machine}");
    let ask = |machine: &str| format!("/api/runtime-accounts/refresh?machine={machine}");
    let at = |fixture: &mut serde_json::Value, machine: &str, revision: u64| {
        fixture["machine"] = machine.into();
        fixture["revision"] = revision.into();
        FakeReply::ok(&*fixture)
    };
    let mut harness = BoundViewHarness::open(
        "usage-asked",
        View::of(ViewKind::Usage),
        |core| {
            core.route(
                "GET",
                "/api/profile/machines",
                FakeReply::ok(serde_json::json!({"machines": [
                    {"id": local, "name": "macbook", "home": true, "state": "online"},
                    {"id": devbox, "name": "devbox", "home": false, "state": "online"},
                ]})),
            );
            core.route("GET", &read(local), at(&mut fixture, local, 104));
            core.route("GET", &read(devbox), at(&mut fixture, devbox, 104));
            for machine in [local, devbox] {
                // Core is checking as of a revision the reads lag behind.
                core.route(
                    "POST",
                    &ask(machine),
                    FakeReply::json(202, serde_json::json!({"revision": 105, "checking": ["a"]})),
                );
            }
        },
        cx,
    );
    let settled = |harness: &mut BoundViewHarness, machine: &'static str, revision: u64| {
        harness.wait_until(move |pane, cx| {
            pane.accounts.as_ref().is_some_and(|accounts| {
                let held = accounts.read(cx).held_of(machine);
                !held.asking
                    && !held.reading
                    && held.wanted == 0
                    && held
                        .snapshot
                        .as_ref()
                        .is_some_and(|snapshot| snapshot.revision == revision)
            })
        })
    };
    // Each read is behind the answer until Core's snapshot reaches it.
    harness.wait_until(|pane, cx| {
        pane.accounts.as_ref().is_some_and(|accounts| {
            [local, devbox]
                .iter()
                .all(|machine| accounts.read(cx).held_of(machine).wanted == 105)
        })
    });
    for machine in [local, devbox] {
        harness
            .core
            .route("GET", &read(machine), at(&mut fixture, machine, 105));
    }
    // The quick tries spent, the next read (the stream's or the poll's)
    // finds Core's snapshot there.
    let accounts = harness.read(|pane, _| pane.accounts.clone()).unwrap();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.read(local.into(), cx);
            pane.read(devbox.into(), cx);
        })
    });
    settled(&mut harness, local, 105);
    settled(&mut harness, devbox, 105);
    let asked = |harness: &BoundViewHarness, machine: &str| {
        let path = ask(machine);
        harness
            .core
            .requests()
            .iter()
            .filter(|request| request.method == "POST" && request.path == path)
            .count()
    };
    assert_eq!((asked(&harness, local), asked(&harness, devbox)), (1, 1));
    // Refresh, pressed again before Core answers, asks once.
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.refresh(cx);
            pane.refresh(cx);
            assert!(pane.held_of(local).asking);
        })
    });
    settled(&mut harness, local, 105);
    assert_eq!(asked(&harness, local), 2);
    // An Add dialog open when Core's answer announces a newer revision
    // starts nothing until a read reaches it, which the pane makes itself.
    harness.core.route(
        "POST",
        &ask(local),
        FakeReply::json(202, serde_json::json!({"revision": 106, "checking": ["a"]})),
    );
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            pane.add_account(None, window, cx);
            pane.refresh(cx);
        })
    });
    let dialog = harness.read(|_, cx| accounts.read(cx).sign_in.as_ref().unwrap().0.clone());
    harness.wait_until(|_, cx| accounts.read(cx).held_of(local).wanted == 106);
    harness.wait_until(|_, cx| !accounts.read(cx).held_of(local).reading);
    harness.read(|_, cx| {
        assert!(dialog.read(cx).held);
        assert_eq!(accounts.read(cx).held_of(local).behind, 1);
    });
    harness
        .core
        .route("GET", &read(local), at(&mut fixture, local, 106));
    harness
        .visual
        .executor()
        .advance_clock(super::super::BEHIND_EVERY);
    settled(&mut harness, local, 106);
    harness.read(|_, cx| assert!(!dialog.read(cx).held));
    harness.update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.close(cx)));
    // A machine that left the profile and is listed again is asked again.
    let machines = |devbox_listed: bool| {
        let mut list = vec![
            serde_json::json!({"id": local, "name": "macbook", "home": true, "state": "online"}),
        ];
        if devbox_listed {
            list.push(serde_json::json!(
                {"id": devbox, "name": "devbox", "home": false, "state": "online"}
            ));
        }
        FakeReply::ok(serde_json::json!({ "machines": list }))
    };
    for listed in [false, true] {
        harness
            .core
            .route("GET", "/api/profile/machines", machines(listed));
        harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
        let accounts = accounts.clone();
        harness.wait_until(move |_, cx| {
            let pane = accounts.read(cx);
            !pane.machines.reading && (pane.machines.list.len() == 2) == listed
        });
    }
    settled(&mut harness, devbox, 105);
    assert_eq!(asked(&harness, devbox), 2);
    // Closed before the list with the machine back in it is read, the view
    // asks nothing of it until it is shown again.
    harness
        .core
        .route("GET", "/api/profile/machines", machines(false));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        !pane.machines.reading && pane.machines.list.len() == 1
    });
    harness
        .core
        .route("GET", "/api/profile/machines", machines(true));
    harness.update(|pane, _, cx| {
        accounts.update(cx, |pane, cx| pane.read_machines(cx));
        pane.set_visible(false, true, cx);
    });
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        !pane.machines.reading && pane.machines.list.len() == 2
    });
    harness.visual.run_until_parked();
    assert_eq!(asked(&harness, devbox), 2);
    harness.update(|pane, _, cx| {
        pane.set_visible(true, false, cx);
        accounts.update(cx, |pane, cx| pane.wake(cx));
    });
    settled(&mut harness, devbox, 105);
    assert_eq!(asked(&harness, devbox), 3);
    harness.finish();
}

/// An account's tag, its lines and why it has no reading, as said of
/// `quota` at `now`.
fn row_said(now: chrono::DateTime<Utc>, runtime: &str, quota: serde_json::Value) -> String {
    let mut snapshot = snapshot();
    let account = &mut snapshot.runtimes[0].items[1];
    account.runtime = runtime.into();
    account.quota = serde_json::from_value(quota).unwrap();
    let account = account.clone();
    format!(
        "{} | {} | {}",
        words::state_tag(&account.quota).unwrap_or("-"),
        drawn(&account, now).join(" / "),
        words::unavailable(&account).unwrap_or_default()
    )
}

/// Core's own examples of what it sends for Antigravity and OpenCode.
#[test]
fn cores_antigravity_and_opencode_readings_read_as_they_should() {
    let now = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 30).unwrap();
    let said = |runtime: &str, quota| row_said(now, runtime, quota);
    // One group spent beside one that isn't: still usable.
    let antigravity = serde_json::json!({"state":"healthy","fresh":true,
        "observed_at":"2026-12-18T12:00:00Z","checking":false,"unavailable_reason":null,
        "next_check_after":"2026-12-18T12:01:00Z","source":"provider",
        "groups":[
          {"id":"gemini","label":"Gemini Models","windows":[
            {"id":"session","minutes":300,"used_pct":25.0,
             "resets_at":"2026-12-18T14:05:02Z","disabled":false},
            {"id":"week","minutes":10080,"used_pct":50.0,
             "resets_at":"2026-12-19T21:51:46Z","disabled":false}]},
          {"id":"3p","label":"Claude and GPT models","windows":[
            {"id":"session","minutes":300,"used_pct":0.0,"resets_at":null,"disabled":true},
            {"id":"week","minutes":10080,"used_pct":100.0,
             "resets_at":"2026-12-19T04:20:37Z","disabled":false}]}],
        "week_used_pct":50.0,"week_resets_at":"2026-12-19T21:51:46Z",
        "session_used_pct":25.0,"session_resets_at":"2026-12-18T14:05:02Z"});
    let (gemini, others) = (
        "Gemini Models | 75% | 50% | Sat 19 Dec",
        "Claude and GPT models | Off | 0% out | Sat 19 Dec",
    );
    assert_eq!(
        said("antigravity", antigravity.clone()),
        format!("- | {gemini} / {others} | ")
    );
    let apart = |quota: &serde_json::Value| {
        words::scoped(&serde_json::from_value(quota.clone()).unwrap(), now)
    };
    let spent_group = "Claude and GPT models 0% left · week resets Sat 19 Dec";
    assert_eq!(apart(&antigravity), [spent_group]);
    // Whichever group comes first in the list, the usable one is read.
    let mut turned = antigravity.clone();
    turned["groups"].as_array_mut().unwrap().reverse();
    assert_eq!(
        said("antigravity", turned.clone()),
        format!("- | {others} / {gemini} | ")
    );
    assert_eq!(apart(&turned), [spent_group]);
    // Neither group low: every window of both is drawn, a full one with
    // no reset included.
    let mut both = antigravity.clone();
    both["groups"][0]["windows"][0]["used_pct"] = 27.49.into();
    both["groups"][0]["windows"][1]["used_pct"] = 58.27.into();
    for window in both["groups"][1]["windows"].as_array_mut().unwrap() {
        window["used_pct"] = 0.0.into();
        window["resets_at"] = serde_json::Value::Null;
        window["disabled"] = false.into();
    }
    assert_eq!(
        said("antigravity", both.clone()),
        "- | Gemini Models | 73% | 42% | Sat 19 Dec / \
         Claude and GPT models | 100% | 100% |  | "
    );
    assert!(apart(&both).is_empty());
    // Every group low: the account is, by the one with the most left.
    let mut low = antigravity.clone();
    low["groups"][0]["windows"][1]["used_pct"] = 95.0.into();
    assert_eq!(
        said("antigravity", low.clone()),
        format!("Low | Gemini Models | 75% | 5% low | Sat 19 Dec / {others} | ")
    );
    assert_eq!(apart(&low), [spent_group]);
    // Every group spent: each line says when it works again.
    let mut spent = antigravity.clone();
    spent["state"] = "limited".into();
    spent["groups"][0]["windows"][1]["used_pct"] = 100.0.into();
    assert_eq!(
        said("antigravity", spent.clone()),
        format!("Waiting for reset | Gemini Models | 75% | 0% out | Sat 19 Dec / {others} | ")
    );
    // A spent window with no reset known may hold its group longest, so
    // that group's line names no date, whichever comes first in the list.
    let mut mixed = spent;
    mixed["groups"][0]["windows"][0]["used_pct"] = 100.0.into();
    mixed["groups"][0]["windows"][0]["resets_at"] = serde_json::Value::Null;
    mixed["groups"][0]["windows"][1]["resets_at"] = "2026-12-19T03:00:00Z".into();
    let unknown = "Gemini Models | 0% out | 0% out | ";
    assert_eq!(
        said("antigravity", mixed.clone()),
        format!("Waiting for reset | {unknown} / {others} | ")
    );
    let mut reversed = mixed.clone();
    reversed["groups"].as_array_mut().unwrap().reverse();
    assert_eq!(
        said("antigravity", reversed),
        format!("Waiting for reset | {others} / {unknown} | ")
    );
    // No group with every reset known: no date is given, though one
    // spent window has one.
    let mut unknown = mixed;
    unknown["groups"][0]["windows"][0]["resets_at"] = "2026-12-18T14:05:02Z".into();
    unknown["groups"][0]["windows"][1]["resets_at"] = serde_json::Value::Null;
    unknown["groups"][1]["windows"][1]["resets_at"] = serde_json::Value::Null;
    assert_eq!(
        said("antigravity", unknown),
        "Waiting for reset | Gemini Models | 0% out | 0% out |  / \
         Claude and GPT models | Off | 0% out |  | "
    );
    let mut eased = antigravity;
    eased["groups"][1]["windows"][1]["used_pct"] = 10.0.into();
    let read: Quota = serde_json::from_value(eased.clone()).unwrap();
    assert_eq!(read.state, QuotaState::Healthy);
    assert_eq!(
        said("antigravity", eased),
        format!("- | {gemini} / Claude and GPT models | Off | 90% | Sat 19 Dec | ")
    );
    assert_eq!(
        said(
            "antigravity",
            serde_json::json!({"state":"signed_out","fresh":false,"observed_at":null,
            "checking":false,"unavailable_reason":"signed_out","next_check_after":null,
            "source":null,"groups":[],"week_used_pct":null,"week_resets_at":null,
            "session_used_pct":null,"session_resets_at":null})
        ),
        "Signed out | Signed out | - | - |  | "
    );
    // OpenCode reports nothing, on any machine: no reading is still to come.
    assert_eq!(
        said(
            "opencode",
            serde_json::json!({"state":"unknown","fresh":false,"observed_at":null,
            "checking":false,"unavailable_reason":"provider_unsupported",
            "next_check_after":null,"source":null,"groups":[],"week_used_pct":null,
            "week_resets_at":null,"session_used_pct":null,"session_resets_at":null})
        ),
        "- | No limits reported | - | - |  | \
         OpenCode doesn’t say what is left on this account."
    );
}

/// Core's own examples of what it sends for an account read on demand.
#[test]
fn cores_readings_on_demand_read_as_they_should() {
    let now = Utc.with_ymd_and_hms(2026, 12, 18, 15, 0, 30).unwrap();
    let said = |runtime: &str, quota| row_said(now, runtime, quota);
    let claude = serde_json::json!({"state":"healthy","fresh":true,
        "observed_at":"2026-12-18T15:00:00.120Z","checking":false,"unavailable_reason":null,
        "next_check_after":"2026-12-18T15:01:00.120Z","source":"provider",
        "groups":[{"id":"default","label":null,"windows":[
            {"id":"session","minutes":300,"used_pct":42.0,
             "resets_at":"2026-12-18T18:00:00Z","disabled":false},
            {"id":"week","minutes":10080,"used_pct":71.0,
             "resets_at":"2026-12-23T16:00:00Z","disabled":false}]},
          {"id":"opus","label":"Opus","windows":[
            {"id":"week","minutes":10080,"used_pct":93.0,
             "resets_at":"2026-12-23T16:00:00Z","disabled":false}]}],
        "week_used_pct":71.0,"week_resets_at":"2026-12-23T16:00:00Z",
        "session_used_pct":42.0,"session_resets_at":"2026-12-18T18:00:00Z"});
    // The Opus week is low; the account's own, which it is judged by, isn't.
    assert_eq!(
        said("claude", claude.clone()),
        "- |  | 58% | 29% | Wed 23 Dec / Opus | - | 7% low | Wed 23 Dec | "
    );
    // The reading kept when a later one fails: not acted on, and why.
    let mut failed = claude;
    failed["fresh"] = false.into();
    failed["state"] = "unknown".into();
    failed["unavailable_reason"] = "provider_error".into();
    failed["next_check_after"] = "2026-12-18T15:12:00.500Z".into();
    assert_eq!(
        said("claude", failed),
        "- |  | 58% stale | 29% stale | Wed 23 Dec / Opus | - | 7% stale | Wed 23 Dec | \
         Claude Code didn’t answer when asked what is left. \
         It isn’t asked again before Fri 18 Dec, 15:12 UTC."
    );
    // Being checked, with a window that has no figure yet.
    assert_eq!(
        said(
            "codex",
            serde_json::json!({"state":"healthy","fresh":true,
            "observed_at":"2026-12-18T15:00:00.120Z","checking":true,
            "unavailable_reason":null,"next_check_after":null,"source":"provider",
            "groups":[{"id":"default","label":null,"windows":[
                {"id":"session","minutes":300,"used_pct":12.0,
                 "resets_at":"2026-12-18T19:30:00Z","disabled":false},
                {"id":"week","minutes":10080,"used_pct":55.0,
                 "resets_at":"2026-12-24T00:00:00Z","disabled":false}]},
              {"id":"codex_other","label":"Other model","windows":[
                {"id":"month","minutes":43200,"used_pct":null,
                 "resets_at":"2027-01-01T00:00:00Z","disabled":false}]}],
            "week_used_pct":55.0,"week_resets_at":"2026-12-24T00:00:00Z",
            "session_used_pct":12.0,"session_resets_at":"2026-12-18T19:30:00Z"})
        ),
        "- |  | 88% | 45% | Thu 24 Dec / Other model \u{b7} month | - |  | Fri 1 Jan | "
    );
    // Signed out, never read: the tag says it.
    let signed_out = serde_json::json!({"state":"signed_out","fresh":false,"observed_at":null,
        "checking":false,"unavailable_reason":"signed_out",
        "next_check_after":"2026-12-18T15:01:00.120Z","source":null,"groups":[],
        "week_used_pct":null,"week_resets_at":null,
        "session_used_pct":null,"session_resets_at":null});
    assert_eq!(
        said("codex", signed_out),
        "Signed out | Signed out | - | - |  | "
    );
    // From a Core that gives the reason alone: no figure is made of
    // nothing, and why.
    assert_eq!(
        said(
            "codex",
            serde_json::json!({"state":"unknown","fresh":false,"observed_at":null,
            "checking":false,"unavailable_reason":"signed_out",
            "next_check_after":"2026-12-18T15:01:00.120Z","source":null,"groups":[],
            "week_used_pct":null,"week_resets_at":null,
            "session_used_pct":null,"session_resets_at":null})
        ),
        "- | Not read | - | - |  | \
         This account is signed out of Codex, so what is left can’t be read."
    );
}

/// What a change came to is said with no accounts read, where the body
/// tells only why there are none.
#[gpui::test]
fn a_changes_outcome_shows_with_no_accounts_read(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use agent_interface_model::{View, ViewKind};
    let mut harness = BoundViewHarness::open("work", View::of(ViewKind::Usage), |_| {}, cx);
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.wait_until(|_, cx| accounts.read(cx).shown().error.is_some());
    harness.draw();
    assert!(harness.visual.debug_bounds("accounts-notice").is_none());
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.failures.push("coder couldn't be restarted.".into());
            cx.notify();
        })
    });
    harness.draw();
    assert!(harness.read(|_, cx| accounts.read(cx).snapshot().is_none()));
    assert!(harness.visual.debug_bounds("accounts-notice").is_some());
    harness.finish();
}

/// An alert leads to its account, on whichever listed machine it is.
#[gpui::test]
fn an_alert_shows_its_account_on_its_machine(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    let (local, devbox) = ("machine-usage-alert", "devbox-alert");
    let mut alerts: serde_json::Value = serde_json::from_str(ALERTS).unwrap();
    alerts["alerts"][1]["machine_id"] = devbox.into();
    alerts["alerts"][1]["account_id"] = "b".into();
    let mut harness = BoundViewHarness::open(
        "usage-alert",
        View::of(ViewKind::Usage),
        |core| {
            core.route(
                "GET",
                "/api/runtime-accounts/alerts",
                FakeReply::ok(&alerts),
            );
            core.route(
                "GET",
                "/api/profile/machines",
                FakeReply::ok(serde_json::json!({"machines": [
                    {"id": local, "name": "macbook", "home": true, "state": "online"},
                    {"id": devbox, "name": "devbox", "home": false, "state": "online"},
                ]})),
            );
            for machine in [local, devbox] {
                let mut snapshot: serde_json::Value = serde_json::from_str(include_str!(
                    "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
                ))
                .unwrap();
                snapshot["machine"] = machine.into();
                core.route(
                    "GET",
                    &format!("/api/runtime-accounts?machine={machine}"),
                    FakeReply::ok(snapshot),
                );
            }
        },
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.alerts.list.len() == 4 && pane.held_of(devbox).snapshot.is_some()
    });
    harness.update(|pane, _, cx| pane.show_usage_tab(super::Tab::Agents, cx));
    harness.draw();
    let (low, unlisted) = (&alerts["alerts"][1]["id"], &alerts["alerts"][0]["id"]);
    let link = |id: &serde_json::Value| -> &'static str {
        format!("alert-account-{}", id.as_str().unwrap()).leak()
    };
    assert!(harness.visual.debug_bounds(link(unlisted)).is_none());
    let show = harness.visual.debug_bounds(link(low)).unwrap();
    harness
        .visual
        .simulate_click(show.center(), gpui::Modifiers::none());
    harness.read(|pane, cx| {
        assert_eq!(pane.selected_usage_tab(), super::Tab::Accounts);
        let pane = accounts.read(cx);
        assert_eq!(
            (pane.chosen.as_str(), pane.selected_id()),
            (devbox, Some("b"))
        );
    });
    // Choosing the account shown ends the wait for one not read yet.
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.show_account(devbox.into(), "not-read".into(), cx);
            assert!(pane.showing.is_some());
            pane.select("b".into(), cx);
            assert!(pane.showing.is_none());
        })
    });
    harness.finish();
}

/// Strategies with no conditions to change, or no longer written, take no
/// timing edit.
#[test]
fn a_timing_edit_never_writes_back_a_retired_strategy() {
    use super::{Plan, Strategy, Trigger, apply_plan_edit};
    for strategy in [Strategy::NotifyOnly, Strategy::StopAndWait] {
        for edit in [Plan::Grace(60), Plan::Exhausted(true)] {
            assert!(apply_plan_edit(&strategy, Trigger::default(), 300, edit).is_none());
        }
    }
}

/// From an agent's pane, Usage opens on the account, on its own machine,
/// even before that machine has been read.
#[gpui::test]
fn a_pane_shows_its_account_in_usage(cx: &mut gpui::TestAppContext) {
    use crate::desktop::{
        scenarios::{TwoProfileBrowser, wait_until},
        tests::{FakeCore, FakeReply},
    };
    let devbox = "devbox-shown";
    let mut snapshot: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    snapshot["machine"] = devbox.into();
    let setup = |core: &FakeCore| {
        core.route(
            "GET",
            "/api/profile/machines",
            FakeReply::ok(serde_json::json!({"machines": [
                {"id": devbox, "name": "devbox", "state": "online"}
            ]})),
        );
        core.route(
            "GET",
            &format!("/api/runtime-accounts?machine={devbox}"),
            FakeReply::ok(&snapshot),
        );
    };
    let mut app = TwoProfileBrowser::start_without_tmux("show-a", "show-b", setup, setup, cx);
    let window = app.window;
    let workspace = app.workspace_a.clone();
    app.select_workspace(&workspace);
    let accounts = window
        .update(&mut app.vcx, |browser, window, cx| {
            browser.show_account(devbox.into(), "b".into(), window, cx);
            let pane = browser.quick.shown().unwrap().read(cx);
            pane.accounts.clone().unwrap()
        })
        .unwrap();
    wait_until(&mut app.vcx, window, |_, cx| {
        let pane = accounts.read(cx);
        pane.chosen == devbox && pane.selected_id() == Some("b")
    });
    drop(accounts);
    app.close();
}

/// Without a name from Core the line says only what the account's state
/// shows, and never that a signed-in account has no login.
#[test]
fn an_account_without_a_login_name_says_whether_it_is_signed_in() {
    let desktop = snapshot();
    let mut account = desktop.account("a").unwrap().clone();
    assert_eq!(words::login(&account), Some("p•••@example.org"));
    account.hint = Some("   ".into());
    assert_eq!(words::login(&account), Some("Signed in"));
    account.hint = None;
    for (state, said) in [
        (QuotaState::Healthy, Some("Signed in")),
        (QuotaState::Limited, Some("Signed in")),
        (QuotaState::SignedOut, Some("Signed out")),
        (QuotaState::Unknown, None),
    ] {
        account.quota.state = state;
        assert_eq!(words::login(&account), said);
    }
}

const CLI_STRATEGIES_FIXTURE: &str = include_str!(
    "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-account-strategies.json"
);

const CLI_AGENT_REQUESTS_FIXTURE: &str = include_str!(
    "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-account-strategy-requests.json"
);

const CLI_STRATEGY_REQUESTS_FIXTURE: &str = include_str!(
    "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-account-cli-strategy-requests.json"
);

fn has_strategy_write(requests: &[crate::desktop::tests::RecordedRequest]) -> bool {
    requests
        .iter()
        .any(|r| matches!(r.method.as_str(), "PUT" | "DELETE"))
}

/// Strategy wording: agent origins (with no origin claim when missing or
/// unknown), CLI rows (action, target/model, conditions, grace, unavailability,
/// offline read-only, never a "default" label), and CLI refusals including
/// same-source `switch_cli` not blaming the model and 5xx unconfirmed outcomes.
#[test]
fn per_cli_strategy_words_cover_origins_cli_lines_and_refusals() {
    use agent_interface_roster::profiles::{
        Error,
        runtime_accounts::{Failure, Refusal, Strategies, Strategy, StrategyOrigin},
    };
    let mut page: Strategies = serde_json::from_str(CLI_STRATEGIES_FIXTURE).unwrap();
    let agent_lines: Vec<_> = page.strategies.iter().map(words::strategy_line).collect();
    assert_eq!(
        agent_lines,
        [
            "If its account gives out: only tells you · default",
            "Moves to Claude Code · Personal (opus) at 90% used or when nothing is left · set for this agent · saving its work to move now",
            "Moves to Team when nothing is left · from CLI setting · can’t move there now: it is signed out · its last automatic action failed",
        ]
    );
    // Missing or unknown origin makes no origin claim.
    page.strategies[0].origin = Some(StrategyOrigin::Unknown);
    assert_eq!(
        words::strategy_line(&page.strategies[0]),
        "If its account gives out: only tells you"
    );
    page.strategies[0].origin = None;
    assert_eq!(
        words::strategy_line(&page.strategies[0]),
        "If its account gives out: only tells you"
    );

    let cli = page.cli_strategies.as_ref().unwrap();
    let cli_lines: Vec<_> = cli.iter().map(words::cli_strategy_line).collect();
    assert_eq!(
        cli_lines,
        [
            "Moves to Team when nothing is left · 5 minutes to save work first · can’t move there now: it is signed out",
            "If an account gives out: only tells you",
        ]
    );
    assert!(!cli_lines[1].to_ascii_lowercase().contains("default"));
    let mut zero_grace = cli[0].clone();
    zero_grace.grace_seconds = 0;
    zero_grace.target_unavailable = None;
    assert_eq!(
        words::cli_strategy_line(&zero_grace),
        "Moves to Team when nothing is left · no time to save work first"
    );
    assert_eq!(
        words::cli_offline_readonly("devbox"),
        "Read-only while devbox is offline."
    );

    let cli_reqs: serde_json::Value = serde_json::from_str(CLI_STRATEGY_REQUESTS_FIXTURE).unwrap();
    let refused_for = |case: &str, source: &str, asked: Strategy| {
        let refusal: Refusal =
            serde_json::from_value(cli_reqs[case]["reply"]["detail"].clone()).unwrap();
        words::cli_strategy_refusal(Failure::Refused(Box::new(refusal)), source, &asked)
    };
    let notify = Strategy::NotifyOnly;
    assert_eq!(
        refused_for("stale_revision", "codex", notify.clone()),
        "Codex’s strategy changed since it was shown, so nothing was saved. Showing it as it is now."
    );
    assert_eq!(
        refused_for("grace_out_of_range", "codex", notify.clone()),
        "The time Codex gets to save its work must be from 0 to 900 seconds. Nothing was saved."
    );
    assert_eq!(
        refused_for("used_pct_out_of_range", "codex", notify.clone()),
        "The percentage used must be from 1 to 100. Nothing was saved."
    );
    assert_eq!(
        refused_for("runtime_unsupported_opencode", "opencode", notify.clone()),
        "OpenCode has no quota readings for automatic strategies."
    );
    // Same-source switch_cli must not falsely blame the model.
    let same_source = Strategy::SwitchCli {
        runtime: "claude".into(),
        model: "opus".into(),
        target_account_id: "019b1c2d3e4f7a5b8c6d7e8f90a1b2c4".into(),
    };
    let same_source_msg = refused_for("same_source_switch_cli", "claude", same_source);
    assert!(!same_source_msg.contains("model opus"), "{same_source_msg}");
    assert!(
        same_source_msg.contains("Personal, Default"),
        "{same_source_msg}"
    );
    assert_eq!(
        words::cli_strategy_refusal(Failure::Connection(Error::Refused(500)), "codex", &notify),
        "Whether that change was made isn't known yet. Showing what Agent Interface Core holds now."
    );
}

/// Agent override rules vs legacy Core fallback, plus top-level
/// `migration_notices`:
/// - `cli_strategies` present (even `[]`): "Only tell me" PUTs `notify_only`
///   (no triggers/grace) even when effective strategy is already `notify_only`
///   from `cli` or `default`; same choice is a no-op only when `origin` is
///   `agent`; `Plan::Clear` DELETEs only when `origin` is `agent` and shows
///   Core's returned effective row.
/// - `cli_strategies` absent (older Core): preserves legacy DELETE and no-op.
#[gpui::test]
fn agent_override_semantics_legacy_fallback_and_migration_notices(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use super::Plan;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::profiles::runtime_accounts::{Strategy, StrategyOrigin};
    use serde_json::{Value, json};
    const ROUTE: &str = "/api/runtime-accounts/strategies";
    const GUIDE: &str = "019a7b201f007a528b136c4d2e9f0a17";
    const BUILDER: &str = "019a7b201f007a528b136c4d2e9f0a18";

    let mut page: Value = serde_json::from_str(CLI_STRATEGIES_FIXTURE).unwrap();
    // Guide inherits notify_only from CLI; identical choice must still PUT.
    page["strategies"][0]["origin"] = "cli".into();
    let reqs: Value = serde_json::from_str(CLI_AGENT_REQUESTS_FIXTURE).unwrap();

    let mut harness = BoundViewHarness::open(
        "cli-overrides",
        View::of(ViewKind::Usage),
        |core| core.route("GET", ROUTE, FakeReply::ok(&page)),
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.update(|pane, _, cx| pane.show_usage_tab(super::Tab::Agents, cx));
    harness.wait_until(|_, cx| accounts.read(cx).strategies.list.len() == 3);
    harness.draw();

    // Plan::Clear is guarded when origin is not `agent`.
    let before = harness.core.requests().len();
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.plan(GUIDE, Plan::Clear, cx)));
    assert!(harness.read(|_, cx| accounts.read(cx).strategies.saving.is_none()));
    assert!(!has_strategy_write(&harness.core.requests()[before..]));

    // Identical inherited notify_only PUTs save_defaults (no triggers/grace).
    let save_defaults = &reqs["save_defaults"];
    let mut after_put = page.clone();
    after_put["revision"] = save_defaults["reply"]["revision"].clone();
    after_put["strategies"][0] = save_defaults["reply"].clone();
    after_put["strategies"][0]["origin"] = "agent".into();
    after_put["migration_notices"] = json!(["guide now uses notify only. Pending stop canceled."]);
    let put_path = save_defaults["path"].as_str().unwrap();
    harness.core.route("GET", ROUTE, FakeReply::ok(&after_put));
    harness
        .core
        .route("PUT", put_path, FakeReply::ok(&save_defaults["reply"]));
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.plan(GUIDE, Plan::Kind(Strategy::NotifyOnly), cx)
        })
    });
    let req = harness.drive_until_request(since, "PUT", put_path);
    assert_eq!(req.json(), save_defaults["request"]);
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.saving.is_none()
            && !pane.strategies.settling
            && pane.strategies.revision == 5
    });
    harness.draw();
    assert!(
        harness
            .visual
            .debug_bounds("accounts-strategy-migration-notice-0")
            .is_some()
    );
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert_eq!(
            pane.strategy(GUIDE).unwrap().origin,
            Some(StrategyOrigin::Agent)
        );
        assert_eq!(
            pane.strategies.migration_notices,
            ["guide now uses notify only. Pending stop canceled."]
        );
    });

    // Now origin is `agent` + notify_only: clicking NotifyOnly again is a no-op.
    let before = harness.core.requests().len();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.plan(GUIDE, Plan::Kind(Strategy::NotifyOnly), cx)
        })
    });
    assert!(harness.read(|_, cx| accounts.read(cx).strategies.saving.is_none()));
    assert!(!has_strategy_write(&harness.core.requests()[before..]));

    // Plan::Clear sends DELETE and shows Core's returned inherited CLI row.
    let mut cleared_reply = page["strategies"][2].clone();
    cleared_reply["revision"] = json!(6);
    cleared_reply["agent"] = "guide".into();
    cleared_reply["registration_id"] = GUIDE.into();
    cleared_reply["origin"] = "cli".into();
    let mut after_clear = after_put.clone();
    after_clear["revision"] = json!(6);
    after_clear["strategies"][0] = cleared_reply.clone();
    after_clear["cli_strategies"] = json!([]);
    let del_path = "/api/agents/guide/account-strategy?expected_revision=5";
    harness
        .core
        .route("GET", ROUTE, FakeReply::ok(&after_clear));
    harness
        .core
        .route("DELETE", del_path, FakeReply::ok(&cleared_reply));
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.plan(GUIDE, Plan::Clear, cx)));
    let req = harness.drive_until_request(since, "DELETE", del_path);
    assert!(req.body.is_empty());
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.saving.is_none()
            && !pane.strategies.settling
            && pane.strategies.revision == 6
    });
    harness.draw();
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        let guide = pane.strategy(GUIDE).unwrap();
        assert_eq!(guide.origin, Some(StrategyOrigin::Cli));
        assert!(matches!(guide.strategy, Strategy::SwitchAccount { .. }));
        // Empty `cli_strategies: []` still signals per-CLI strategy support.
        assert!(pane.strategies.cli_supported);
    });

    // Empty `cli_strategies: []` still PUTs notify_only (not DELETE).
    let mut put_empty_reply = save_defaults["reply"].clone();
    put_empty_reply["revision"] = json!(7);
    let mut after_empty_put = after_clear.clone();
    after_empty_put["revision"] = json!(7);
    after_empty_put["strategies"][0] = put_empty_reply.clone();
    harness
        .core
        .route("GET", ROUTE, FakeReply::ok(&after_empty_put));
    harness
        .core
        .route("PUT", put_path, FakeReply::ok(&put_empty_reply));
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.plan(GUIDE, Plan::Kind(Strategy::NotifyOnly), cx)
        })
    });
    let req = harness.drive_until_request(since, "PUT", put_path);
    assert_eq!(
        req.json(),
        json!({"strategy": {"kind": "notify_only"}, "expected_revision": 6})
    );
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.saving.is_none()
            && !pane.strategies.settling
            && pane.strategies.revision == 7
    });

    // Legacy Core (`cli_strategies` field absent): Plan::Clear is guarded,
    // and NotifyOnly on a non-notify agent sends DELETE.
    let mut legacy: Value = serde_json::from_str(COMPAT_052_STRATEGIES).unwrap();
    legacy["revision"] = json!(8);
    harness.core.route("GET", ROUTE, FakeReply::ok(&legacy));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_strategies(cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.revision == 8 && !pane.strategies.cli_supported
    });
    harness.draw();
    let legacy_del = "/api/agents/builder/account-strategy?expected_revision=8";
    let mut legacy_cleared = legacy["strategies"][0].clone();
    legacy_cleared["revision"] = json!(9);
    legacy_cleared["agent"] = "builder".into();
    legacy_cleared["registration_id"] = BUILDER.into();
    harness
        .core
        .route("DELETE", legacy_del, FakeReply::ok(&legacy_cleared));
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.plan(BUILDER, Plan::Clear, cx);
            assert!(pane.strategies.saving.is_none());
            pane.plan(GUIDE, Plan::Kind(Strategy::NotifyOnly), cx);
            assert!(pane.strategies.saving.is_none());
            pane.plan(BUILDER, Plan::Kind(Strategy::NotifyOnly), cx);
        })
    });
    let req = harness.drive_until_request(since, "DELETE", legacy_del);
    assert!(req.body.is_empty());
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.saving.is_none() && !pane.strategies.settling
    });
    harness.finish();
}

/// Per-CLI strategy rows render independently of agents/pools/offline state,
/// enforce `(machine_id, source_runtime)` pair isolation, display and guard
/// switch eligibility strictly, and quietly close menus/model fields when a
/// row vanishes or loses a current managed snapshot.
#[gpui::test]
fn cli_strategy_eligibility_pair_isolation_offline_and_disappearance(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use super::{Plan, StrategyTarget};
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::profiles::runtime_accounts::{Strategy, ValidTarget};
    use serde_json::json;
    const ROUTE: &str = "/api/runtime-accounts/strategies";
    let local = "machine-cli-rows";
    let peer = "peer-offline";

    let machines = json!({"machines": [
        {"id": local, "name": "macbook", "home": true, "state": "online"},
        {"id": peer, "name": "devbox", "home": false, "state": "offline"},
    ]});
    let targets = json!([
        {"runtime": "claude", "account_id": "acc-c", "label": "Personal", "models": ["opus"]},
        {"runtime": "codex", "account_id": "acc-x", "label": "Default", "models": ["gpt-example"]},
    ]);
    // Local snapshot has 0 agents, managed claude, unmanaged codex, managed opencode,
    // and NO pool for antigravity.
    let local_snapshot = json!({
        "schema_version": 1,
        "machine": local,
        "machine_name": "macbook",
        "revision": 10,
        "config_revision": 2,
        "runtimes": [
            {
                "runtime": "claude",
                "capabilities": {"managed": true, "managed_modes": ["sandboxed"]},
                "items": []
            },
            {
                "runtime": "codex",
                "capabilities": {"managed": false, "managed_modes": []},
                "items": []
            },
            {
                "runtime": "opencode",
                "capabilities": {"managed": true, "managed_modes": ["unsandboxed"]},
                "items": []
            }
        ],
        "agents": []
    });
    let cli_row = |machine: &str, runtime: &str| {
        json!({
            "machine_id": machine,
            "source_runtime": runtime,
            "strategy": {"kind": "notify_only"},
            "trigger": {"used_pct": null, "exhausted": false, "expired_login": false},
            "grace_seconds": 300,
            "target": null,
            "target_unavailable": null,
            "valid_targets": targets
        })
    };
    let page = json!({
        "revision": 4,
        "strategies": [],
        "cli_strategies": [
            cli_row(local, "claude"),
            cli_row(local, "codex"),
            cli_row(local, "opencode"),
            cli_row(local, "antigravity"),
            cli_row(peer, "claude"),
        ],
        "migration_notices": []
    });

    let mut harness = BoundViewHarness::open(
        "cli-rows",
        View::of(ViewKind::Usage),
        |core| {
            core.route("GET", "/api/profile/machines", FakeReply::ok(&machines));
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={local}"),
                FakeReply::ok(&local_snapshot),
            );
            core.route("GET", ROUTE, FakeReply::ok(&page));
        },
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.update(|pane, _, cx| pane.show_usage_tab(super::Tab::Agents, cx));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.cli_list.len() == 5
            && pane.held_of(local).snapshot.is_some()
            && pane.machines.list.len() == 2
    });
    harness.draw();
    for selector in [
        "cli-strategy-machine-cli-rows-claude",
        "cli-strategy-machine-cli-rows-codex",
        "cli-strategy-machine-cli-rows-opencode",
        "cli-strategy-machine-cli-rows-antigravity",
    ] {
        assert!(
            harness.visual.debug_bounds(selector).is_some(),
            "{selector}"
        );
    }

    // Menu display check on managed claude: notify, clear, same-source account,
    // other-CLI model + other-model entry, and NEVER Stop and wait.
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.planning = Some(StrategyTarget::Cli {
                machine_id: local.into(),
                source_runtime: "claude".into(),
            });
            cx.notify();
        })
    });
    harness.draw();
    assert!(harness.visual.debug_bounds("strategy-notify").is_some());
    assert!(harness.visual.debug_bounds("strategy-clear").is_some());
    assert!(
        harness
            .visual
            .debug_bounds("strategy-account-acc-c")
            .is_some()
    );
    assert!(
        harness
            .visual
            .debug_bounds("strategy-cli-acc-x-gpt-example")
            .is_some()
    );
    assert!(
        harness
            .visual
            .debug_bounds("strategy-model-acc-x")
            .is_some()
    );
    assert!(harness.visual.debug_bounds("strategy-stop").is_none());

    // Menu display check on unmanaged codex WITH valid_targets: notify and clear
    // only, zero switch choices and no Stop and wait.
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.planning = Some(StrategyTarget::Cli {
                machine_id: local.into(),
                source_runtime: "codex".into(),
            });
            cx.notify();
        })
    });
    harness.draw();
    assert!(harness.visual.debug_bounds("strategy-notify").is_some());
    assert!(harness.visual.debug_bounds("strategy-clear").is_some());
    assert!(
        harness
            .visual
            .debug_bounds("strategy-account-acc-x")
            .is_none()
    );
    assert!(
        harness
            .visual
            .debug_bounds("strategy-cli-acc-c-opus")
            .is_none()
    );
    assert!(
        harness
            .visual
            .debug_bounds("strategy-model-acc-c")
            .is_none()
    );
    assert!(harness.visual.debug_bounds("strategy-stop").is_none());

    let codex_target: ValidTarget = serde_json::from_value(targets[1].clone()).unwrap();
    let claude_target: ValidTarget = serde_json::from_value(targets[0].clone()).unwrap();
    let since = harness.core.requests().len();
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            assert!(pane.cli_plannable(local, "claude"));
            assert!(pane.cli_switchable(local, "claude"));
            assert!(!pane.cli_plannable(peer, "claude"));
            assert!(!pane.cli_switchable(peer, "claude"));
            assert!(!pane.cli_switchable(local, "codex"));
            assert!(!pane.cli_switchable(local, "opencode"));
            assert!(!pane.cli_switchable(local, "antigravity"));

            // Guarded disallowed actions send nothing and open no model field.
            let switch_to_claude = Strategy::SwitchAccount {
                target_account_id: "acc-c".into(),
            };
            let switch_to_codex_cli = Strategy::SwitchCli {
                runtime: "codex".into(),
                model: "gpt-example".into(),
                target_account_id: "acc-x".into(),
            };
            let same_source_cli = Strategy::SwitchCli {
                runtime: "claude".into(),
                model: "opus".into(),
                target_account_id: "acc-c".into(),
            };
            pane.plan_cli(local, "claude", Plan::Kind(Strategy::StopAndWait), cx);
            pane.plan_cli(local, "claude", Plan::Kind(same_source_cli), cx);
            pane.plan_cli(local, "codex", Plan::Kind(switch_to_claude), cx);
            pane.plan_cli(
                local,
                "opencode",
                Plan::Kind(switch_to_codex_cli.clone()),
                cx,
            );
            pane.plan_cli(local, "antigravity", Plan::Kind(switch_to_codex_cli), cx);
            pane.plan_cli(peer, "claude", Plan::Clear, cx);
            pane.name_cli_model(local, "codex", &claude_target, "", window, cx);
            pane.name_cli_model(local, "opencode", &codex_target, "", window, cx);
            pane.name_cli_model(local, "claude", &claude_target, "", window, cx);
            assert!(pane.strategies.saving.is_none());
            assert!(pane.modelling.is_none());
        })
    });
    assert!(!has_strategy_write(&harness.core.requests()[since..]));

    // Vanished row on GET closes open menu and model field quietly (no notice).
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            pane.name_cli_model(local, "claude", &codex_target, "", window, cx);
            pane.planning = Some(StrategyTarget::Cli {
                machine_id: local.into(),
                source_runtime: "antigravity".into(),
            });
            assert!(pane.modelling.is_some() && pane.planning.is_some());
        })
    });
    let mut vanished = page.clone();
    vanished["revision"] = json!(5);
    vanished["cli_strategies"]
        .as_array_mut()
        .unwrap()
        .retain(|row| {
            !(row["machine_id"] == local
                && matches!(
                    row["source_runtime"].as_str(),
                    Some("claude" | "antigravity")
                ))
        });
    harness.core.route("GET", ROUTE, FakeReply::ok(&vanished));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_strategies(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).strategies.revision == 5);
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(pane.planning.is_none());
        assert!(pane.modelling.is_none());
        assert!(pane.notice.is_none());
    });

    // DELETE on unmanaged codex replies notify_only, then next GET drops it.
    let del_path = format!("/api/runtime-accounts/strategies/{local}/codex?expected_revision=5");
    let mut del_reply = cli_row(local, "codex");
    del_reply["revision"] = json!(6);
    let mut after_drop = page.clone();
    after_drop["revision"] = json!(6);
    after_drop["cli_strategies"]
        .as_array_mut()
        .unwrap()
        .retain(|row| !(row["machine_id"] == local && row["source_runtime"] == "codex"));
    harness
        .core
        .route("DELETE", &del_path, FakeReply::ok(&del_reply));
    harness.core.route("GET", ROUTE, FakeReply::ok(&after_drop));
    harness.draw();
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.plan_cli(local, "codex", Plan::Clear, cx)
        })
    });
    let req = harness.drive_until_request(since, "DELETE", &del_path);
    assert!(req.body.is_empty());
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.saving.is_none()
            && !pane.strategies.settling
            && pane.cli_strategy(local, "codex").is_none()
            && pane.cli_strategy(local, "claude").is_some()
    });

    // Fixture Claude row has saved Team (...b2c8, signed out, NOT in valid_targets):
    // WHEN/time controls must be suppressed and trigger/grace edits guarded so no
    // stale PUT is sent, while notify_only, clear, and valid replacements stay open.
    let mut unlisted_page: serde_json::Value =
        serde_json::from_str(CLI_STRATEGIES_FIXTURE).unwrap();
    unlisted_page["revision"] = json!(7);
    for entry in unlisted_page["strategies"].as_array_mut().unwrap() {
        entry["machine_id"] = local.into();
    }
    for entry in unlisted_page["cli_strategies"].as_array_mut().unwrap() {
        entry["machine_id"] = local.into();
    }
    harness
        .core
        .route("GET", ROUTE, FakeReply::ok(&unlisted_page));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_strategies(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).strategies.revision == 7);
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.planning = Some(StrategyTarget::Cli {
                machine_id: local.into(),
                source_runtime: "claude".into(),
            });
            cx.notify();
        })
    });
    harness.draw();
    assert!(harness.visual.debug_bounds("strategy-notify").is_some());
    assert!(harness.visual.debug_bounds("strategy-clear").is_some());
    assert!(
        harness
            .visual
            .debug_bounds("strategy-account-019b1c2d3e4f7a5b8c6d7e8f90a1b2c4")
            .is_some()
    );
    assert!(
        harness
            .visual
            .debug_bounds("strategy-cli-019b1c2d3e4f7a5b8c6d7e8f90a1b2c5-gpt-example")
            .is_some()
    );
    assert!(
        harness
            .visual
            .debug_bounds("strategy-model-019b1c2d3e4f7a5b8c6d7e8f90a1b2c5")
            .is_some()
    );
    for suppressed in [
        "strategy-used-80",
        "strategy-exhausted",
        "strategy-expired-login",
        "strategy-grace-0",
        "strategy-grace-300",
    ] {
        assert!(
            harness.visual.debug_bounds(suppressed).is_none(),
            "{suppressed}"
        );
    }
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.plan_cli(local, "claude", Plan::Exhausted(false), cx);
            pane.plan_cli(local, "claude", Plan::UsedPct(Some(90)), cx);
            pane.plan_cli(local, "claude", Plan::Grace(60), cx);
            assert!(pane.strategies.saving.is_none());
        })
    });
    assert!(!has_strategy_write(&harness.core.requests()[since..]));

    // Choosing a valid listed replacement target on that same row still saves.
    let put_claude = format!("/api/runtime-accounts/strategies/{local}/claude");
    let mut replaced_reply = unlisted_page["cli_strategies"][0].clone();
    replaced_reply["revision"] = json!(8);
    replaced_reply["strategy"] = json!({
        "kind": "switch_account",
        "target_account_id": "019b1c2d3e4f7a5b8c6d7e8f90a1b2c4"
    });
    let mut after_replace = unlisted_page.clone();
    after_replace["revision"] = json!(8);
    after_replace["cli_strategies"][0] = replaced_reply.clone();
    harness
        .core
        .route("PUT", &put_claude, FakeReply::ok(&replaced_reply));
    harness
        .core
        .route("GET", ROUTE, FakeReply::ok(&after_replace));
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.plan_cli(
                local,
                "claude",
                Plan::Kind(Strategy::SwitchAccount {
                    target_account_id: "019b1c2d3e4f7a5b8c6d7e8f90a1b2c4".into(),
                }),
                cx,
            )
        })
    });
    let req = harness.drive_until_request(since, "PUT", &put_claude);
    assert_eq!(req.json()["expected_revision"], json!(7));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.saving.is_none()
            && !pane.strategies.settling
            && pane.strategies.revision == 8
    });

    // Failed local snapshot read retains the old snapshot but disables switching
    // and closes any open CLI model field.
    let fixture_codex: ValidTarget =
        serde_json::from_value(unlisted_page["cli_strategies"][0]["valid_targets"][1].clone())
            .unwrap();
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            pane.name_cli_model(local, "claude", &fixture_codex, "", window, cx);
            assert!(pane.modelling.is_some());
        })
    });
    harness.core.route(
        "GET",
        &format!("/api/runtime-accounts?machine={local}"),
        FakeReply::raw(500, ""),
    );
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(local.into(), cx)));
    harness.wait_until(|_, cx| accounts.read(cx).held_of(local).error.is_some());
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(pane.held_of(local).snapshot.is_some());
        assert!(!pane.cli_switchable(local, "claude"));
        assert!(pane.modelling.is_none());
    });

    // Removing a peer from `/api/profile/machines` while stale strategies still
    // hold its pair must close an open CLI menu and model field, clear
    // `menu_open()`, and block CLI writes (even though `offline(peer)` is false).
    let mut peer_snapshot = local_snapshot.clone();
    peer_snapshot["machine"] = peer.into();
    let peer_online = json!({"machines": [
        {"id": local, "name": "macbook", "home": true, "state": "online"},
        {"id": peer, "name": "devbox", "home": false, "state": "online"},
    ]});
    let peer_removed = json!({"machines": [
        {"id": local, "name": "macbook", "home": true, "state": "online"},
    ]});
    let mut peer_strategies = page.clone();
    peer_strategies["revision"] = json!(9);
    harness.core.route(
        "GET",
        &format!("/api/runtime-accounts?machine={peer}"),
        FakeReply::ok(&peer_snapshot),
    );
    harness
        .core
        .route("GET", ROUTE, FakeReply::ok(&peer_strategies));
    harness
        .core
        .route("GET", "/api/profile/machines", FakeReply::ok(&peer_online));
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.read_machines(cx);
            pane.read_strategies(cx);
        })
    });
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.revision == 9 && pane.cli_switchable(peer, "claude")
    });

    // 1. Open CLI menu on peer, then remove peer from machines only.
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.planning = Some(StrategyTarget::Cli {
                machine_id: peer.into(),
                source_runtime: "claude".into(),
            });
            assert!(pane.menu_open());
            cx.notify();
        })
    });
    harness
        .core
        .route("GET", "/api/profile/machines", FakeReply::ok(&peer_removed));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).machines.list.len() == 1);
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            assert!(pane.cli_strategy(peer, "claude").is_some());
            assert!(!pane.menu_open());
            assert!(pane.planning.is_none());
            assert!(!pane.cli_plannable(peer, "claude"));
            assert!(!pane.cli_switchable(peer, "claude"));
            pane.plan_cli(peer, "claude", Plan::Clear, cx);
            pane.plan_cli(peer, "claude", Plan::Kind(Strategy::NotifyOnly), cx);
            assert!(pane.strategies.saving.is_none());
        })
    });
    assert!(!has_strategy_write(&harness.core.requests()[since..]));

    // 2. Bring peer back online, open CLI model field, then remove peer again.
    harness
        .core
        .route("GET", "/api/profile/machines", FakeReply::ok(&peer_online));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).cli_switchable(peer, "claude"));
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            pane.name_cli_model(peer, "claude", &codex_target, "", window, cx);
            assert!(pane.modelling.is_some());
        })
    });
    harness
        .core
        .route("GET", "/api/profile/machines", FakeReply::ok(&peer_removed));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).machines.list.len() == 1);
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(pane.cli_strategy(peer, "claude").is_some());
        assert!(pane.modelling.is_none());
        assert!(!pane.menu_open());
        assert!(!pane.cli_plannable(peer, "claude"));
        assert!(!pane.cli_switchable(peer, "claude"));
    });
    harness.finish();
}

/// Shared revision races between agent and CLI editors, `account.cli_strategy`
/// invalidation discarding stale in-flight reads without patching, unknown 5xx
/// outcomes, and failed GET blocking stale edits until Retry succeeds.
#[gpui::test]
fn shared_revision_races_cli_invalidation_and_unknown_outcomes(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use super::{Plan, StrategyTarget};
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::profiles::runtime_accounts::{
        CliStrategyChanged, Strategies, Strategy, ValidTarget,
    };
    use serde_json::{Value, json};
    const ROUTE: &str = "/api/runtime-accounts/strategies";
    const GUIDE: &str = "019a7b201f007a528b136c4d2e9f0a17";
    let local = "machine-cli-races";

    let mut page: Value = serde_json::from_str(CLI_STRATEGIES_FIXTURE).unwrap();
    for entry in page["strategies"].as_array_mut().unwrap() {
        entry["machine_id"] = local.into();
    }
    for entry in page["cli_strategies"].as_array_mut().unwrap() {
        entry["machine_id"] = local.into();
    }
    let snapshot = json!({
        "schema_version": 1,
        "machine": local,
        "machine_name": "macbook",
        "revision": 10,
        "config_revision": 2,
        "runtimes": [
            {
                "runtime": "claude",
                "capabilities": {"managed": true, "managed_modes": ["sandboxed"]},
                "items": []
            },
            {
                "runtime": "codex",
                "capabilities": {"managed": true, "managed_modes": ["sandboxed"]},
                "items": []
            }
        ],
        "agents": []
    });
    let mut harness = BoundViewHarness::open(
        "cli-races",
        View::of(ViewKind::Usage),
        |core| {
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={local}"),
                FakeReply::ok(&snapshot),
            );
            core.route("GET", ROUTE, FakeReply::ok(&page));
        },
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.update(|pane, _, cx| pane.show_usage_tab(super::Tab::Agents, cx));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.revision == 4
            && pane.strategies.cli_list.len() == 2
            && pane.held_of(local).snapshot.is_some()
    });
    harness.draw();

    // Open CLI model field at drawn=4, let a poll move revision to 6, then save:
    // PUT carries expected_revision=4; competing agent edit while CLI saves is
    // rejected; 409 stale_revision decodes CLI current shape and rereads whole.
    let claude_target: ValidTarget =
        serde_json::from_value(page["cli_strategies"][1]["valid_targets"][0].clone()).unwrap();
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| {
            pane.name_cli_model(local, "codex", &claude_target, "", window, cx);
            assert!(pane.modelling.is_some());
        })
    });
    // The account signed out meanwhile: the model typed stays, nothing is sent.
    let mut rev5 = page.clone();
    rev5["revision"] = json!(5);
    rev5["cli_strategies"][1]["valid_targets"] = json!([]);
    harness.core.route("GET", ROUTE, FakeReply::ok(&rev5));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_strategies(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).strategies.revision == 5);
    harness.draw();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.finish_model("opus".into(), cx);
            assert!(pane.modelling.is_some() && pane.strategies.saving.is_none());
            assert_eq!(pane.notice.as_deref(), Some(words::MODEL_TARGET_GONE));
        })
    });
    let mut rev6 = page.clone();
    rev6["revision"] = json!(6);
    harness.core.route("GET", ROUTE, FakeReply::ok(&rev6));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_strategies(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).strategies.revision == 6);
    harness.draw();

    let cli_reqs: Value = serde_json::from_str(CLI_STRATEGY_REQUESTS_FIXTURE).unwrap();
    let mut stale_reply = cli_reqs["stale_revision"]["reply"].clone();
    stale_reply["detail"]["current"]["machine_id"] = local.into();
    let mut rev7 = rev6.clone();
    rev7["revision"] = json!(7);
    let put_codex = format!("/api/runtime-accounts/strategies/{local}/codex");
    harness
        .core
        .route("PUT", &put_codex, FakeReply::json(409, &stale_reply));
    harness.core.route("GET", ROUTE, FakeReply::ok(&rev7));
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            assert_eq!(pane.strategies.drawn, 6);
            pane.finish_model("opus".into(), cx);
            // Competing agent edit while CLI save is in flight is rejected.
            pane.plan(GUIDE, Plan::Kind(Strategy::NotifyOnly), cx);
            assert_eq!(
                pane.strategies.saving,
                Some(StrategyTarget::Cli {
                    machine_id: local.into(),
                    source_runtime: "codex".into(),
                })
            );
            assert!(!pane.plannable(GUIDE));
            assert!(!pane.cli_plannable(local, "codex"));
        })
    });
    let req = harness.drive_until_request(since, "PUT", &put_codex);
    assert_eq!(req.json()["expected_revision"], json!(4));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.saving.is_none()
            && !pane.strategies.settling
            && pane.strategies.revision == 7
    });
    assert!(
        !harness.core.requests()[since..]
            .iter()
            .any(|r| r.path.contains("/api/agents/guide/account-strategy"))
    );
    assert!(harness.read(|_, cx| {
        accounts
            .read(cx)
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("Codex’s strategy changed"))
    }));

    // account.cli_strategy invalidation during an in-flight read discards the
    // stale read without patching cli_list and blocks both editors until fresh.
    let mut rev8 = rev7.clone();
    rev8["revision"] = json!(8);
    rev8["cli_strategies"][1]["strategy"] = json!({
        "kind": "switch_account",
        "target_account_id": "019b1c2d3e4f7a5b8c6d7e8f90a1b2c5"
    });
    harness.core.route("GET", ROUTE, FakeReply::ok(&rev8));
    let stale_page: Strategies = serde_json::from_value(rev6).unwrap();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.strategies.reading = true;
            pane.take_cli_strategy_changed(
                CliStrategyChanged {
                    machine_id: local.into(),
                    source_runtime: "codex".into(),
                    revision: 8,
                },
                cx,
            );
            assert!(pane.strategies.settling);
            assert!(pane.strategies.stale);
            assert!(!pane.plannable(GUIDE));
            assert!(!pane.cli_plannable(local, "codex"));
            // Stale read arriving after invalidation is discarded and queues fresh read.
            pane.take_strategies(Ok(stale_page), cx);
            assert_eq!(pane.strategies.revision, 7);
            assert!(pane.strategies.settling);
            assert_eq!(
                pane.cli_strategy(local, "codex").unwrap().strategy,
                Strategy::NotifyOnly
            );
        })
    });
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        !pane.strategies.settling && pane.strategies.revision == 8
    });
    harness.draw();

    // Unknown 5xx outcome on CLI write shows unconfirmed notice and rereads.
    let del_codex = format!("/api/runtime-accounts/strategies/{local}/codex?expected_revision=8");
    harness
        .core
        .route("DELETE", &del_codex, FakeReply::raw(500, ""));
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.plan_cli(local, "codex", Plan::Clear, cx)
        })
    });
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.strategies.saving.is_none() && !pane.strategies.settling && pane.notice.is_some()
    });
    assert!(harness.read(|_, cx| {
        accounts
            .read(cx)
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("isn't known yet"))
    }));

    // Failed GET drops stale rows/notices, blocks edits, and Retry recovers.
    harness.core.route("GET", ROUTE, FakeReply::raw(500, ""));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_strategies(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).strategies.unread);
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(pane.strategies.list.is_empty());
        assert!(pane.strategies.cli_list.is_empty());
        assert!(!pane.plannable(GUIDE));
        assert!(!pane.cli_plannable(local, "codex"));
    });
    harness.core.route("GET", ROUTE, FakeReply::ok(&rev8));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_strategies(cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        !pane.strategies.unread && pane.strategies.revision == 8
    });

    // Outstanding read, event off-tab, reopen Agents BEFORE old read answers:
    // old answer is discarded and both editors stay blocked until the second
    // (post-event) read completes.
    let mut rev9 = rev8.clone();
    rev9["revision"] = json!(9);
    rev9["cli_strategies"][1]["strategy"] = json!({"kind": "notify_only"});
    harness.core.route("GET", ROUTE, FakeReply::ok(&rev9));
    let old_read: Strategies = serde_json::from_value(rev7).unwrap();
    harness.update(|pane, _, cx| {
        accounts.update(cx, |accounts, _| accounts.strategies.reading = true);
        pane.show_usage_tab(super::Tab::Accounts, cx);
        accounts.update(cx, |accounts, cx| {
            accounts.take_cli_strategy_changed(
                CliStrategyChanged {
                    machine_id: local.into(),
                    source_runtime: "codex".into(),
                    revision: 9,
                },
                cx,
            );
            assert!(accounts.strategies.settling);
            assert!(accounts.strategies.stale);
            assert!(!accounts.strategies.again);
        });
        pane.show_usage_tab(super::Tab::Agents, cx);
        accounts.update(cx, |accounts, cx| {
            assert!(accounts.strategies.again);
            assert!(!accounts.plannable(GUIDE));
            assert!(!accounts.cli_plannable(local, "codex"));
            // Pre-event read answers after returning: discarded, second read queued.
            accounts.take_strategies(Ok(old_read), cx);
            assert_eq!(accounts.strategies.revision, 8);
            assert!(accounts.strategies.settling);
            assert!(!accounts.plannable(GUIDE));
            assert!(!accounts.cli_plannable(local, "codex"));
        });
    });
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        !pane.strategies.settling && pane.strategies.revision == 9
    });
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(pane.plannable(GUIDE));
        assert!(pane.cli_plannable(local, "codex"));
        assert_eq!(
            pane.cli_strategy(local, "codex").unwrap().strategy,
            Strategy::NotifyOnly
        );
    });

    // Off-tab agent strategy event while a list is held also invalidates
    // without patching, and returning to Agents unlocks after a fresh read.
    let mut rev10 = rev9.clone();
    rev10["revision"] = json!(10);
    harness.core.route("GET", ROUTE, FakeReply::ok(&rev10));
    let agent_saved = agent_interface_roster::profiles::runtime_accounts::Saved {
        revision: 10,
        entry: serde_json::from_value(rev10["strategies"][1].clone()).unwrap(),
    };
    harness.update(|pane, _, cx| {
        pane.show_usage_tab(super::Tab::Accounts, cx);
        accounts.update(cx, |accounts, cx| {
            accounts.take_strategy(agent_saved, cx);
            assert!(accounts.strategies.settling);
            assert!(!accounts.strategies.reading);
            assert!(!accounts.plannable(GUIDE));
            assert!(!accounts.cli_plannable(local, "codex"));
        });
        pane.show_usage_tab(super::Tab::Agents, cx);
    });
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        !pane.strategies.settling && pane.strategies.revision == 10
    });
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(pane.plannable(GUIDE));
        assert!(pane.cli_plannable(local, "codex"));
    });

    // Hidden pane (`visible = false`) with an in-flight read also invalidates
    // on CLI event and discards the stale read after wake().
    let mut rev11 = rev10.clone();
    rev11["revision"] = json!(11);
    harness.core.route("GET", ROUTE, FakeReply::ok(&rev11));
    let old_hidden: Strategies = serde_json::from_value(rev9).unwrap();
    harness.update(|_, _, cx| {
        accounts.update(cx, |accounts, cx| {
            accounts.visible.set(false);
            accounts.strategies.reading = true;
            accounts.take_cli_strategy_changed(
                CliStrategyChanged {
                    machine_id: local.into(),
                    source_runtime: "codex".into(),
                    revision: 11,
                },
                cx,
            );
            assert!(accounts.strategies.settling && accounts.strategies.stale);
            accounts.visible.set(true);
            accounts.wake(cx);
            assert!(accounts.strategies.again);
            accounts.take_strategies(Ok(old_hidden), cx);
            assert_eq!(accounts.strategies.revision, 10);
            assert!(accounts.strategies.settling);
            assert!(!accounts.plannable(GUIDE));
            assert!(!accounts.cli_plannable(local, "codex"));
        })
    });
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        !pane.strategies.settling && pane.strategies.revision == 11
    });
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(pane.plannable(GUIDE));
        assert!(pane.cli_plannable(local, "codex"));
    });
    harness.finish();
}

#[gpui::test]
fn tracked_restart_on_offline_remote_machine_still_polls_and_settles_unfinished(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::profiles::runtime_accounts::Selection;
    use serde_json::json;

    let local = "machine-usage-a2";
    let devbox = "devbox-a2";
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    let on = |machine: &str| {
        let mut snapshot = fixture.clone();
        snapshot["machine"] = machine.into();
        snapshot
    };
    let machines = |state: &str| {
        json!({"machines": [
            {"id": local, "name": "macbook", "home": true, "state": "online"},
            {"id": devbox, "name": "devbox", "home": false, "state": state},
        ]})
    };
    let restarts_path = "/api/agents/editor/restarts?limit=10&cursor=start";
    let mut harness = BoundViewHarness::open(
        "usage-a2",
        View::of(ViewKind::Usage),
        |core| {
            core.route(
                "GET",
                "/api/profile/machines",
                FakeReply::ok(machines("online")),
            );
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={local}"),
                FakeReply::ok(on(local)),
            );
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={devbox}"),
                FakeReply::ok(on(devbox)),
            );
            core.route(
                "POST",
                "/api/agents/editor/restart",
                FakeReply::ok(json!({"id": 7})),
            );
            core.route(
                "GET",
                restarts_path,
                FakeReply::ok(json!({
                    "items": [{"id": 7, "status": "pending"}],
                    "next_cursor": null
                })),
            );
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|accounts| accounts.read(cx).writable(devbox))
    });
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.update(|pane, _, cx| pane.show_usage_tab(super::Tab::Agents, cx));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        !pane.held_of(local).reading && !pane.held_of(devbox).reading
    });

    let restart = super::Change::Restart {
        selection: Selection {
            registration_id: "r2".into(),
            runtime: "codex".into(),
            mode: "unsandboxed".into(),
            next_account_id: "a".into(),
        },
    };
    harness
        .update(|_, _, cx| accounts.update(cx, |pane, cx| pane.send(devbox.into(), restart, cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.sending.is_none() && !pane.held_of(devbox).reading && !pane.restarts.is_empty()
    });
    assert!(harness.read(|_, cx| accounts.read(cx).unfinished()));

    // Remote machine goes offline while Core's profile home records the restart failure.
    harness.core.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(machines("offline")),
    );
    harness.core.route(
        "GET",
        restarts_path,
        FakeReply::ok(json!({
            "items": [{
                "id": 7,
                "status": "failed",
                "result": {"reason": "Its machine went offline."}
            }],
            "next_cursor": null
        })),
    );
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).offline(devbox));

    let since = harness.core.requests().len();
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.poll(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).restarts.is_empty());
    harness.draw();
    let hit_restarts = harness.core.requests()[since..]
        .iter()
        .any(|req| req.method == "GET" && req.path == restarts_path);
    let (unfinished, failures) = harness.read(|_, cx| {
        let pane = accounts.read(cx);
        (pane.unfinished(), pane.failures.clone())
    });
    harness.finish();

    assert!(
        hit_restarts,
        "expected poll() to fetch {restarts_path} even while remote machine is offline"
    );
    assert!(
        !unfinished,
        "pane.unfinished() remained true after restart settled on offline remote machine"
    );
    assert!(
        failures
            .iter()
            .any(|msg| msg.contains("Its machine went offline.")),
        "expected failure notice containing 'Its machine went offline.', got {failures:?}"
    );
}

#[gpui::test]
fn restart_preflight_posts_to_renamed_agents_current_name(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::profiles::runtime_accounts::Selection;
    use serde_json::json;

    let local = "machine-usage-a3";
    let mut initial: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    initial["machine"] = local.into();
    let mut renamed = initial.clone();
    renamed["agents"][1]["agent"] = "editor-next".into();

    let snapshot_path = format!("/api/runtime-accounts?machine={local}");
    let mut harness = BoundViewHarness::open(
        "usage-a3",
        View::of(ViewKind::Usage),
        |core| {
            core.route("GET", &snapshot_path, FakeReply::ok(&initial));
            core.route(
                "POST",
                "/api/agents/editor-next/restart",
                FakeReply::ok(json!({"id": 7})),
            );
            core.route(
                "POST",
                "/api/agents/editor/restart",
                FakeReply::refused(404, "not_found", "No agent named editor."),
            );
            core.route(
                "GET",
                "/api/agents/editor-next/restarts?limit=10&cursor=start",
                FakeReply::ok(json!({
                    "items": [{"id": 7, "status": "pending"}],
                    "next_cursor": null
                })),
            );
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|accounts| accounts.read(cx).writable(local))
    });
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());

    // Before the user clicks Restart now, r2 is renamed from "editor" to "editor-next".
    harness
        .core
        .route("GET", &snapshot_path, FakeReply::ok(&renamed));
    let since = harness.core.requests().len();
    let restart = super::Change::Restart {
        selection: Selection {
            registration_id: "r2".into(),
            runtime: "codex".into(),
            mode: "unsandboxed".into(),
            next_account_id: "a".into(),
        },
    };
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.send(local.into(), restart, cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.sending.is_none() && (pane.notice.is_some() || !pane.restarts.is_empty())
    });

    let recorded = harness.core.requests();
    let posted_paths: Vec<&str> = recorded[since..]
        .iter()
        .filter(|req| req.method == "POST")
        .map(|req| req.path.as_str())
        .collect();
    let (notice, tracked) = harness.read(|_, cx| {
        let pane = accounts.read(cx);
        (
            pane.notice.clone(),
            pane.restarts
                .get(&("r2".to_owned(), "codex".to_owned()))
                .cloned(),
        )
    });
    harness.finish();

    assert_eq!(posted_paths, vec!["/api/agents/editor-next/restart"]);
    assert_eq!(notice, None);
    assert_eq!(
        tracked,
        Some((local.to_owned(), "editor-next".to_owned(), 7))
    );
}

#[gpui::test]
fn stale_offline_restart_reply_does_not_clobber_active_retry_or_duplicate_failure(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::profiles::runtime_accounts::Selection;
    use serde_json::json;

    let local = "machine-usage-a2-race";
    let devbox = "devbox-a2-race";
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    let on = |machine: &str| {
        let mut snapshot = fixture.clone();
        snapshot["machine"] = machine.into();
        snapshot
    };
    let machines = |state: &str| {
        json!({"machines": [
            {"id": local, "name": "macbook", "home": true, "state": "online"},
            {"id": devbox, "name": "devbox", "home": false, "state": state},
        ]})
    };
    let restarts_path = "/api/agents/editor/restarts?limit=10&cursor=start";
    let key = ("r2".to_owned(), "codex".to_owned());
    let mut harness = BoundViewHarness::open(
        "usage-a2-race",
        View::of(ViewKind::Usage),
        |core| {
            core.route(
                "GET",
                "/api/profile/machines",
                FakeReply::ok(machines("online")),
            );
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={local}"),
                FakeReply::ok(on(local)),
            );
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={devbox}"),
                FakeReply::ok(on(devbox)),
            );
            core.route(
                "POST",
                "/api/agents/editor/restart",
                FakeReply::ok(json!({"id": 7})),
            );
            core.route(
                "GET",
                restarts_path,
                FakeReply::ok(json!({
                    "items": [{"id": 7, "status": "pending"}],
                    "next_cursor": null
                })),
            );
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|accounts| accounts.read(cx).writable(devbox))
    });
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.update(|pane, _, cx| pane.show_usage_tab(super::Tab::Agents, cx));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        !pane.machines.reading && !pane.held_of(local).reading && !pane.held_of(devbox).reading
    });

    let restart = super::Change::Restart {
        selection: Selection {
            registration_id: "r2".into(),
            runtime: "codex".into(),
            mode: "unsandboxed".into(),
            next_account_id: "a".into(),
        },
    };
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| pane.send(devbox.into(), restart.clone(), cx))
    });
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.sending.is_none()
            && !pane.held_of(devbox).reading
            && pane.restarts.get(&key) == Some(&(devbox.to_owned(), "editor".to_owned(), 7))
    });

    // Remote machine goes offline, then an offline history poll for ID 7 stalls in flight.
    harness.core.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(machines("offline")),
    );
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        !pane.machines.reading && pane.offline(devbox)
    });

    let failed_id_7 = json!({
        "items": [{
            "id": 7,
            "status": "failed",
            "result": {"reason": "Its machine went offline."}
        }],
        "next_cursor": null
    });
    let held = harness
        .core
        .enqueue_held("GET", restarts_path, FakeReply::ok(&failed_id_7));
    harness
        .core
        .route("GET", restarts_path, FakeReply::ok(&failed_id_7));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.poll(cx)));
    held.wait_arrived();
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.polling_offline_restarts
            && !pane.machines.reading
            && !pane.held_of(local).reading
            && !pane.held_of(devbox).reading
    });

    // Machine reconnects while the offline poll is still held; online read settles ID 7 failed.
    harness.core.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(machines("online")),
    );
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read_machines(cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        !pane.machines.reading
            && !pane.offline(devbox)
            && !pane.held_of(devbox).reading
            && pane.restarts.is_empty()
    });
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(pane.polling_offline_restarts);
        assert_eq!(pane.failures.len(), 1);
    });

    // User starts retry ID 8 for the same (registration_id, runtime) key.
    harness.core.route(
        "POST",
        "/api/agents/editor/restart",
        FakeReply::ok(json!({"id": 8})),
    );
    harness.core.route(
        "GET",
        restarts_path,
        FakeReply::ok(json!({
            "items": [
                {"id": 8, "status": "pending"},
                {
                    "id": 7,
                    "status": "failed",
                    "result": {"reason": "Its machine went offline."}
                }
            ],
            "next_cursor": null
        })),
    );
    harness
        .update(|_, _, cx| accounts.update(cx, |pane, cx| pane.send(devbox.into(), restart, cx)));
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.sending.is_none()
            && !pane.held_of(devbox).reading
            && pane.restarts.get(&key) == Some(&(devbox.to_owned(), "editor".to_owned(), 8))
    });
    harness.read(|_, cx| {
        let pane = accounts.read(cx);
        assert!(pane.polling_offline_restarts);
        assert!(pane.failures.is_empty());
    });

    // Releasing the delayed offline failed reply for ID 7 must neither clobber ID 8 nor
    // re-add the stale failure notice cleared when retry 8 started.
    held.release();
    harness.wait_until(|_, cx| !accounts.read(cx).polling_offline_restarts);
    let (tracked, failures, untracked) = harness.read(|_, cx| {
        let pane = accounts.read(cx);
        (
            pane.restarts.get(&key).cloned(),
            pane.failures.clone(),
            pane.untracked.clone(),
        )
    });
    harness.finish();

    assert_eq!(
        tracked,
        Some((devbox.to_owned(), "editor".to_owned(), 8)),
        "stale offline reply for restart 7 must not clear active retry 8"
    );
    assert!(
        failures.is_empty(),
        "stale offline reply for restart 7 must not re-add failure notice: {failures:?}"
    );
    assert!(
        untracked.is_empty(),
        "stale offline reply for restart 7 must not mark retry untracked: {untracked:?}"
    );
}

/// The tip would lie over the menu that the same button opened.
#[cfg(debug_assertions)]
#[gpui::test]
fn an_accounts_open_menu_has_no_tip_over_it(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use gpui::{px, size};

    const TIP: &str = "Account actions";
    let machine = "machine-usage-menu-tip";
    let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    fixture["machine"] = machine.into();
    let path = format!("/api/runtime-accounts?machine={machine}");
    let mut harness = BoundViewHarness::open(
        "usage-menu-tip",
        View::of(ViewKind::Usage),
        |core| core.route("GET", &path, FakeReply::ok(&fixture)),
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.wait_until(|_, cx| accounts.read(cx).writable_here());
    harness.visual.simulate_resize(size(px(1100.), px(500.)));
    harness.draw();
    harness.update(|_, window, cx| window.simulate_next_frame(cx));
    harness.draw();

    harness.rest_on("account-more-b");
    assert!(harness.visual.debug_bounds(TIP).is_some(), "menu closed");

    harness.click("account-more-b");
    harness.rest_on("account-more-b");
    let entry = harness.visual.debug_bounds("account-remove");
    assert!(entry.is_some(), "the menu is open");
    assert!(harness.visual.debug_bounds(TIP).is_none(), "menu open");
    harness.finish();
}

/// Remove, chosen from the menu of an account many agents use, is confirmed
/// right under its row, and a 409 from Core is said there too, inside the
/// visible viewport rather than in the top strip; the top strip takes it if
/// the person navigated away while the removal was in flight.
#[gpui::test]
fn a_remove_is_confirmed_and_refused_under_the_row_it_was_asked_from(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    use gpui::{point, px, size};
    use serde_json::json;

    let machine = "machine-usage-remove-refusal";
    let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    fixture["machine"] = machine.into();
    let usage = fixture["runtimes"][0]["items"][1]["usage_by_agent"]
        .as_array_mut()
        .unwrap();
    for i in 0..25 {
        usage.push(json!({
            "agent": format!("worker-{i:02}"),
            "registration_id": format!("reg-{i:02}"),
            "mode": "sandboxed",
            "share_pct": 1.0,
        }));
    }
    let in_use: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/error-account-in-use.json"
    ))
    .unwrap();
    let read_path = format!("/api/runtime-accounts?machine={machine}");
    let delete_path = format!("/api/runtime-accounts/b?machine={machine}&expected_revision=42");

    let mut harness = BoundViewHarness::open(
        "usage-remove-refusal",
        View::of(ViewKind::Usage),
        |core| {
            core.route("GET", &read_path, FakeReply::ok(&fixture));
            core.route("DELETE", &delete_path, FakeReply::json(409, &in_use));
        },
        cx,
    );
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    harness.wait_until(|_, cx| accounts.read(cx).writable_here());

    let viewport = Rect::new(point(px(0.), px(0.)), size(px(1100.), px(500.)));
    harness.visual.simulate_resize(viewport.size);
    harness.draw();
    harness.update(|_, window, cx| window.simulate_next_frame(cx));
    harness.draw();
    for selector in ["account-more-b", "account-remove"] {
        let at = harness.visual.debug_bounds(selector).expect(selector);
        harness
            .visual
            .simulate_click(at.center(), gpui::Modifiers::none());
        harness.draw();
    }
    let confirm = harness
        .visual
        .debug_bounds("account-remove-confirm")
        .unwrap();
    assert!(confirm.bottom() <= viewport.bottom());
    let since = harness.core.requests().len();
    harness
        .visual
        .simulate_click(confirm.center(), gpui::Modifiers::none());
    harness.drive_until_request(since, "DELETE", &delete_path);
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.sending.is_none() && pane.notice.is_some()
    });
    harness.draw();

    assert_eq!(
        harness
            .read(|_, cx| accounts.read(cx).notice.clone())
            .as_deref(),
        Some("Move pinned agents before removal. Still used by: editor.")
    );
    assert!(harness.visual.debug_bounds("accounts-notice").is_none());
    let notice = harness
        .visual
        .debug_bounds("account-remove-notice")
        .expect("account-remove-notice rendered");
    assert!(notice.top() >= viewport.top() && notice.bottom() <= viewport.bottom());

    // Fallback: switching tabs while DELETE is in flight surfaces the 409 in
    // the top strip so the refusal is not lost.
    let since = harness.core.requests().len();
    harness.update(|pane, _, cx| {
        accounts.update(cx, |a, cx| {
            a.send(machine.into(), super::Change::Remove("b".into()), cx);
        });
        pane.show_usage_tab(super::Tab::Agents, cx);
    });
    harness.drive_until_request(since, "DELETE", &delete_path);
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.sending.is_none() && pane.notice.is_some()
    });
    harness.draw();
    assert!(
        harness
            .visual
            .debug_bounds("account-remove-notice")
            .is_none()
    );
    let fallback = harness
        .visual
        .debug_bounds("accounts-notice")
        .expect("fallback accounts-notice on Agents tab");
    assert!(fallback.top() >= viewport.top() && fallback.bottom() <= viewport.bottom());

    harness.finish();
}

#[gpui::test]
fn idle_roster_accounts_notify_on_changes_and_visible_refresh_completion(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::{BoundViewHarness, FakeReply, notifications};
    use agent_interface_model::{View, ViewKind};

    let mut snapshot: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    snapshot["machine"] = "machine-idle-accounts".into();
    let path = "/api/runtime-accounts?machine=machine-idle-accounts";
    let mut h = BoundViewHarness::open(
        "idle-accounts",
        View::of(ViewKind::Usage),
        |core| core.route("GET", path, FakeReply::ok(&snapshot)),
        cx,
    );
    let accounts = h.read(|pane, _| pane.accounts.clone().unwrap());
    h.wait_until(|_, cx| {
        accounts.read(cx).snapshot().is_some() && !accounts.read(cx).shown().reading
    });
    h.draw();
    let changes = h.update(|_, _, cx| notifications(&accounts, cx));
    for changed in [false, true] {
        if changed {
            snapshot["runtimes"][0]["items"][0]["quota"]["week_used_pct"] = 95.into();
            h.core.route("GET", path, FakeReply::ok(&snapshot));
        }
        h.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(pane.machine(), cx)));
        h.wait_until(|_, cx| !accounts.read(cx).shown().reading);
        assert_eq!(changes.replace(0), usize::from(changed));
    }
    // Build the Usage toolbar during the read, as when Refresh has
    // asked the providers and Core reuses the same snapshot.
    h.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.read(pane.machine(), cx);
            assert!(pane.shown().reading && !pane.shown().asking);
            let actions = pane.header_actions(cx);
            assert_eq!(
                actions.len(),
                1 + usize::from(pane.can_sign_in()),
                "Refresh must be offered"
            );
        });
    });
    changes.set(0);
    h.wait_until(|_, cx| !accounts.read(cx).shown().reading);
    assert_eq!(changes.get(), 1, "clear Refreshing on an unchanged reply");
    h.finish();
}
