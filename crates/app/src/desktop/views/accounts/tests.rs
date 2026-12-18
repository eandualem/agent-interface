use super::words;
use agent_interface_roster::profiles::runtime_accounts::{
    Binding, BindingKind, Quota, QuotaState, Snapshot, Trigger,
};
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
    let badge = super::pane_account(&snapshot, "r1", "codex").unwrap();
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
        super::pane_account(snapshot, registration_id, "codex")
    };
    // Low this week: in the attention colour.
    assert_eq!(
        account(&snapshot, "r1"),
        Some(super::PaneAccount {
            label: "Personal".into(),
            tip: "Runs on Personal · 9% left this week".into(),
            low: true,
        })
    );
    // Pinned to Personal from its next start, it still runs on Work Max.
    let editor = account(&snapshot, "r2").unwrap();
    assert_eq!((editor.label.as_str(), editor.low), ("Work Max", false));
    // Low this session alone: the session is named.
    snapshot.runtimes[0].items[1].quota.session_used_pct = Some(95.0);
    assert_eq!(
        account(&snapshot, "r2").unwrap().tip,
        "Runs on Work Max · 5% left this session"
    );
    // Its row reads the same window beside the warning, the week after it.
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    let work = snapshot.account("b").unwrap();
    let caption = words::caption(work, &snapshot, now);
    assert_eq!(
        (
            words::state_tag(&work.quota),
            words::row_figure(&work.quota).as_str(),
            caption.session.as_deref(),
        ),
        (Some("Low"), "5% left", Some("week 78% left"))
    );
    assert!(caption.text.starts_with("session resets "), "{caption:?}");
    // A session alone is still a reading.
    let mut alone = work.quota.clone();
    (alone.week_used_pct, alone.week_resets_at) = (None, None);
    assert_eq!(words::row_figure(&alone), "5% left");
    // Nothing low: the pane reads the week as the row does, not whichever
    // window has less left.
    snapshot.runtimes[0].items[1].quota.session_used_pct = Some(40.0);
    assert_eq!(
        account(&snapshot, "r2").unwrap().tip,
        "Runs on Work Max · 78% left this week"
    );
    assert_eq!(
        words::row_figure(&snapshot.account("b").unwrap().quota),
        "78% left"
    );
    // Limited marks both windows low: the one used up is named.
    let quota = &mut snapshot.runtimes[0].items[1].quota;
    (quota.state, quota.session_used_pct) = (QuotaState::Limited, Some(100.0));
    assert_eq!(
        account(&snapshot, "r2").unwrap().tip,
        "Runs on Work Max · Used up this session"
    );
    // Another CLI's binding, or none known: no badge.
    assert_eq!(super::pane_account(&snapshot, "r1", "claude"), None);
    snapshot.agents[0].effective_account_id = None;
    assert_eq!(account(&snapshot, "r1"), None);
    // Outside managed accounts: which login isn't claimed.
    snapshot.agents[0].binding = BindingKind::Host;
    assert_eq!(account(&snapshot, "r1").unwrap().label, "Not managed");
}

#[test]
fn resets_read_as_a_countdown_for_the_session_and_a_date_for_the_week() {
    let snapshot = snapshot();
    let quota = &snapshot.account("a").unwrap().quota;
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 20, 0).unwrap();
    assert_eq!(words::session_reset(quota, now), "resets in 1 h 40 min");
    // A reset already past is an old reading: it says nothing.
    let later = now + chrono::Duration::hours(3);
    assert_eq!(words::session_reset(quota, later), "");
    assert_eq!(words::week_reset(quota), "resets Mon 21 Dec, 00:00 UTC");
}

#[test]
fn the_low_card_names_the_next_account_and_its_threshold() {
    let snapshot = snapshot();
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    let policy = words::policy(snapshot.account("a").unwrap(), &snapshot, now);
    assert_eq!(
        policy.title,
        "Agents following the default restart on Work Max"
    );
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
    // Its saved policy can still be turned off, but not on again.
    assert_eq!(policy.switch, Some(true));
    alone.runtimes[0].items[0].low_policy.enabled = false;
    let policy = words::policy(alone.account("a").unwrap(), &alone, now);
    assert_eq!(policy.switch, None);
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
    // On the machine's own login.
    let guest: Binding = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/agent-host-binding.json"
    ))
    .unwrap();
    assert!(
        words::agent_cell(&guest, &snapshot)
            .moves
            .unwrap()
            .contains("Running · Not managed")
    );
    // What it starts with next only as Core reports it for unsandboxed
    // agents; unreported is unknown.
    let mut guest = guest.clone();
    guest.mode = "unsandboxed".into();
    let mut reported = snapshot.clone();
    reported.runtimes[0].runtime = guest.runtime.clone();
    reported.runtimes[0].default_account_id = None;
    assert_eq!(
        words::agent_cell(&guest, &reported).secondary,
        "No managed account selected"
    );
    for (value, said) in [
        ("machine_user", "next start: the machine user's settings"),
        ("profile", "next start: the profile's settings"),
        (
            "account_required",
            "needs a default or its own account to start",
        ),
        ("later_value", "No managed account selected"),
    ] {
        reported.runtimes[0].capabilities.unmanaged_unsandboxed = Some(value.into());
        assert_eq!(words::agent_cell(&guest, &reported).secondary, said);
    }
    // A share is the running account's, in the mode it runs in: none while
    // stopped, whatever it starts on next.
    let mut stopped = writer.clone();
    stopped.effective_account_id = None;
    stopped.binding = BindingKind::Stopped;
    assert_eq!(words::agent_share(&stopped, &snapshot), None);
    let mut other_mode = writer.clone();
    other_mode.mode = "unsandboxed".into();
    assert_eq!(words::agent_share(&other_mode, &snapshot), None);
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
    // While Work Max covers, the group names it and the default it covers.
    let mut covered = snapshot.clone();
    covered.runtimes[0].effective_default_account_id = Some("b".into());
    assert_eq!(
        words::default_note(&covered.runtimes[0], &covered),
        "Default · Personal (covered by Work Max)"
    );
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
    assert_eq!(words::session_reset(&unknown, Utc::now()), "");
    assert_eq!(words::week_reset(&unknown), "");
}

#[test]
fn the_low_card_says_done_only_while_covered_and_says_when_a_move_went_wrong() {
    let mut snapshot = snapshot();
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    snapshot.runtimes[0].items[0].low_policy.last_fired_at = Some("2026-12-14T09:00:00Z".into());
    // Fired once, but Work Max covers for nobody now.
    let meta =
        |snapshot: &Snapshot| words::policy(snapshot.account("a").unwrap(), snapshot, now).meta;
    assert!(!meta(&snapshot).starts_with("Done"));
    snapshot.runtimes[0].items[1].covering_for = vec!["a".into()];
    assert_eq!(
        meta(&snapshot),
        "Done today at 09:00. Agents following the default stay on Work Max until it resets."
    );
    snapshot.transitions[0] = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/transition-partial.json"
    ))
    .unwrap();
    assert_eq!(
        meta(&snapshot),
        "Only some of its agents moved to Work Max. Not moved: helper."
    );
    // Still said once no other account can take its agents.
    snapshot.runtimes[0].items[0].low_policy.available = false;
    assert_eq!(
        meta(&snapshot),
        "Only some of its agents moved to Work Max. Not moved: helper."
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
/// is managed in both, and a kept login is promised to no more than its
/// CLI's agents on its machine.
#[test]
fn shared_modes_and_a_kept_login_claim_no_more_than_holds() {
    const REST: &str =
        "Choose a name to keep it fixed, or Use default to reset. Changes apply at the next start.";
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
        words::agents_lead([&snapshot], false),
        format!("Both modes use the same accounts. {REST}")
    );
    assert_eq!(
        words::agents_lead([&snapshot], true),
        format!("On each machine, both modes use the same accounts. {REST}")
    );
    snapshot.runtimes[with_agents].capabilities.managed_modes = vec!["sandboxed".into()];
    assert_eq!(words::agents_lead([&snapshot], true), REST);

    assert_eq!(
        words::capture_body("codex", "worker", "srv1"),
        "You just signed in to Codex in worker's terminal, with an account that isn't here yet. \
         Keep it and Codex agents on srv1 can use it, with no second sign-in."
    );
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
    let mut snapshot = snapshot();
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    let policy = &mut snapshot.runtimes[0].items[0].low_policy;
    policy.available = false;
    policy.reason = Some("quota_unavailable".into());
    assert_eq!(
        words::policy(snapshot.account("a").unwrap(), &snapshot, now).meta,
        "No verified usage limit is available."
    );
    // Nothing is promised, nor offered, where Core can't restart agents.
    snapshot.runtimes[0].capabilities.auto_restart = false;
    snapshot.runtimes[0].items[0].low_policy.available = true;
    snapshot.runtimes[0].items[0].low_policy.enabled = false;
    let policy = words::policy(snapshot.account("a").unwrap(), &snapshot, now);
    assert_eq!(
        policy.meta,
        "Codex agents can't restart on another account by themselves yet."
    );
    assert_eq!(policy.switch, None);
    // A trigger this version doesn't know is never offered to turn on.
    snapshot.runtimes[0].capabilities.auto_restart = true;
    snapshot.runtimes[0].items[0].low_policy.trigger_mode = Some(Trigger::Unknown);
    let policy = words::policy(snapshot.account("a").unwrap(), &snapshot, now);
    assert_eq!(policy.switch, None);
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
}

#[gpui::test]
fn unreadable_accounts_do_not_offer_a_separate_sandbox_login(cx: &mut gpui::TestAppContext) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    let mut harness = BoundViewHarness::open(
        "usage-unreadable",
        View::of(ViewKind::Usage),
        |core| {
            let machine = core.connection().identity().installation_id.clone();
            core.route(
                "GET",
                &format!("/api/runtime-accounts?machine={machine}"),
                FakeReply::json(
                    503,
                    serde_json::json!({"detail": {
                        "reason": "runtime_unsupported",
                        "message": "Accounts aren't supported here."
                    }}),
                ),
            );
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts.as_ref().is_some_and(|accounts| {
            let accounts = accounts.read(cx);
            accounts.shown().error.is_some() && accounts.snapshot().is_none()
        })
    });
    harness.draw();
    assert!(harness.visual.debug_bounds("accounts-sandboxed").is_none());
    assert!(
        !harness
            .core
            .requests()
            .iter()
            .any(|request| request.path.starts_with("/api/profile/accounts/"))
    );
    harness.finish();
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
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json"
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

    // Refresh reads the shown machine again and asks Core for no check.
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
        agent: "editor".into(),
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
        assert!(pane.unfinished(cx));
    });
    harness.finish();
}

#[test]
fn a_new_account_is_offered_a_name_none_of_its_cli_has() {
    let taken = |labels: &[&str]| labels.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>();
    assert_eq!(words::suggested_label("codex", &[]), "Codex");
    assert_eq!(
        words::suggested_label("codex", &taken(&["Codex ", "Codex 2"])),
        "Codex 3"
    );
    assert_eq!(
        (words::article("OpenCode"), words::article("Codex")),
        ("an", "a")
    );
}

#[test]
fn a_sign_in_asks_for_what_its_next_action_says_and_a_failure_gives_cores_words() {
    use agent_interface_roster::profiles::runtime_accounts::{SignIn, SignInState};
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

#[gpui::test]
fn a_login_made_in_a_terminal_is_offered_only_where_core_can_keep_it(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    let machine = "machine-usage-capture";
    let accounts_path = |rest: &str| format!("/api/runtime-accounts{rest}?machine={machine}");
    let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json"
    ))
    .unwrap();
    fixture["machine"] = machine.into();
    let mut capture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/capture.json"
    ))
    .unwrap();
    capture["runtime"] = "codex".into();
    fixture["captures"] = serde_json::json!([capture]);
    let mut harness = BoundViewHarness::open(
        "usage-capture",
        View::of(ViewKind::Usage),
        |core| core.route("GET", &accounts_path(""), FakeReply::ok(&fixture)),
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|accounts| accounts.read(cx).snapshot().is_some())
    });
    harness.draw();
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    // Codex can't keep one here: nothing is offered.
    assert!(harness.read(|_, cx| accounts.read(cx).capture.is_none()));

    // Where it can, one past its deadline is not offered either.
    let mut offered = fixture.clone();
    offered["runtimes"][0]["capabilities"]["capture"] = true.into();
    offered["revision"] = 109.into();
    harness
        .core
        .route("GET", &accounts_path(""), FakeReply::ok(&offered));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(pane.machine(), cx)));
    harness.wait_until(|_, cx| accounts.read(cx).snapshot().unwrap().revision == 109);
    assert!(harness.read(|_, cx| accounts.read(cx).offered().is_none()));

    offered["captures"][0]["expires_at"] = "2999-01-01T00:00:00Z".into();
    offered["revision"] = 110.into();
    harness
        .core
        .route("GET", &accounts_path(""), FakeReply::ok(&offered));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(pane.machine(), cx)));
    harness.wait_until(|_, cx| accounts.read(cx).offered().is_some());
    harness.draw();
    let field = harness.read(|_, cx| accounts.read(cx).capture.as_ref().unwrap().1.clone());
    assert_eq!(
        harness.read(|_, cx| field.read(cx).value().to_owned()),
        "Codex"
    );

    // Kept under its name, against the configuration shown; the new
    // account is shown.
    harness.core.route(
        "POST",
        &accounts_path("/captures/k1/keep"),
        FakeReply::json(
            201,
            serde_json::json!({"account_id": "c", "revision": 111, "config_revision": 43}),
        ),
    );
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.keep_capture(cx)));
    let kept = harness.drive_until_request(since, "POST", &accounts_path("/captures/k1/keep"));
    assert_eq!(
        kept.json(),
        serde_json::json!({"label": "Codex", "expected_revision": 42})
    );
    // A read without it yet keeps the account shown; the next with it
    // shows it.
    harness.wait_until(|_, cx| {
        let pane = accounts.read(cx);
        pane.shown().awaiting.is_some() && !pane.shown().reading
    });
    let selected =
        |harness: &BoundViewHarness| harness.read(|_, cx| accounts.read(cx).selected.clone());
    assert_eq!(selected(&harness).as_deref(), Some("a"));
    let mut later = offered.clone();
    (later["revision"], later["config_revision"]) = (111.into(), 43.into());
    let mut kept = later["runtimes"][0]["items"][1].clone();
    (kept["id"], kept["label"]) = ("c".into(), "Codex".into());
    later["runtimes"][0]["items"]
        .as_array_mut()
        .unwrap()
        .push(kept);
    harness
        .core
        .route("GET", &accounts_path(""), FakeReply::ok(&later));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(pane.machine(), cx)));
    harness.wait_until(|_, cx| accounts.read(cx).shown().awaiting.is_none());
    assert_eq!(selected(&harness).as_deref(), Some("c"));

    // Dismissed against the configuration shown.
    let dismiss = format!("{}&expected_revision=43", accounts_path("/captures/k1"));
    harness
        .core
        .route("DELETE", &dismiss, FakeReply::raw(204, ""));
    harness.update(|_, _, cx| accounts.update(cx, |pane, cx| pane.read(pane.machine(), cx)));
    harness.wait_until(|_, cx| accounts.read(cx).writable_here());
    harness.draw();
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.send(pane.machine(), super::Change::Dismiss("k1".into()), cx)
        })
    });
    harness.drive_until_request(since, "DELETE", &dismiss);
    harness.finish();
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
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json"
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

    // Continuing hides the name field, which has the keys: they go back to
    // Usage, so Escape still reaches the dialog.
    let focused = |harness: &BoundViewHarness| {
        harness
            .events
            .borrow()
            .iter()
            .filter(|event| matches!(event, super::super::ViewEvent::Focus))
            .count()
    };
    let before = focused(&harness);
    harness.visual.simulate_keystrokes("enter");
    harness.draw();
    assert_eq!(focused(&harness), before + 1);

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
fn a_card_shows_while_the_agent_saves_its_place_and_names_where_it_goes() {
    use super::low::low_card;
    use agent_interface_roster::profiles::runtime_accounts::{Phase, TransitionState};
    let mut snapshot = snapshot();
    let card = low_card(&snapshot, "r1", "codex").unwrap();
    assert_eq!(
        (
            card.transition.as_str(),
            card.title.as_str(),
            card.body.as_str()
        ),
        (
            "t1",
            "Restarting on Work Max",
            "Personal has 9% left this week. It is saving its place first."
        )
    );
    snapshot.runtimes[0].items[0].quota.fresh = false;
    assert!(
        !low_card(&snapshot, "r1", "codex")
            .unwrap()
            .body
            .contains('%')
    );
    snapshot.runtimes[0].items[0].quota.fresh = true;
    // Another agent, another CLI, or a move past saving: no card.
    assert_eq!(low_card(&snapshot, "r2", "codex"), None);
    assert_eq!(low_card(&snapshot, "r1", "claude"), None);
    snapshot.transitions[0].agents[0].phase = Phase::Restarting;
    assert_eq!(low_card(&snapshot, "r1", "codex"), None);
    snapshot.transitions[0].agents[0].phase = Phase::Notified;
    snapshot.transitions[0].state = TransitionState::Kept;
    assert_eq!(low_card(&snapshot, "r1", "codex"), None);
    // No window named: no figure is given for one.
    snapshot.transitions[0].state = TransitionState::Handoff;
    snapshot.transitions[0].window = None;
    assert!(
        low_card(&snapshot, "r1", "codex")
            .unwrap()
            .body
            .starts_with("Personal is running low.")
    );
    // A session that ran low, then one the provider stopped with no figure.
    snapshot.transitions[0].state = TransitionState::Handoff;
    snapshot.transitions[0].window = Some("session".into());
    assert!(
        low_card(&snapshot, "r1", "codex")
            .unwrap()
            .body
            .starts_with("Personal has 66% left this session.")
    );
    let quota = &mut snapshot.runtimes[0].items[0].quota;
    (quota.state, quota.session_used_pct) = (QuotaState::Limited, None);
    snapshot.transitions[0].reason =
        agent_interface_roster::profiles::runtime_accounts::Reason::Blocked;
    assert!(
        low_card(&snapshot, "r1", "codex")
            .unwrap()
            .body
            .starts_with("Personal's provider stopped work on it.")
    );
}

#[test]
fn the_notice_follows_a_move_seen_under_way_that_restarted_agents() {
    use super::low::moved;
    use agent_interface_roster::profiles::runtime_accounts::TransitionState;
    let before = snapshot();
    let mut after = before.clone();
    after.transitions[0].state = TransitionState::Covering;
    after.transitions[0].restarted_count = 2;
    let notice = moved(&before, &after).unwrap();
    assert_eq!(
        (
            notice.to_account_id.as_str(),
            notice.title.as_str(),
            notice.body.as_str()
        ),
        (
            "b",
            "2 agents restarted on Work Max",
            "Personal has 9% left this week. It resets Mon 21 Dec, 00:00 UTC."
        )
    );
    after.transitions[0].restarted_count = 1;
    assert_eq!(
        moved(&before, &after).unwrap().title,
        "1 agent restarted on Work Max"
    );
    // Of two moves, the later by time, whatever offset Core writes it in.
    let mut other = after.transitions[0].clone();
    (other.id, other.to_account_id) = ("t2".into(), "a".into());
    other.updated_at = Some("2026-12-14T10:00:00+03:00".into());
    after.transitions[0].updated_at = Some("2026-12-14T08:00:00Z".into());
    let mut was = before.transitions[0].clone();
    was.id = "t2".into();
    let mut both = before.clone();
    both.transitions.push(was);
    after.transitions.push(other);
    assert_eq!(moved(&both, &after).unwrap().transition, "t1");
    after.transitions.pop();
    // None restarted, or a move never seen under way: nothing to say.
    after.transitions[0].restarted_count = 0;
    assert_eq!(moved(&before, &after), None);
    after.transitions[0].restarted_count = 1;
    assert_eq!(moved(&after, &after), None);
    let mut unseen = before.clone();
    unseen.transitions.clear();
    assert_eq!(moved(&unseen, &after), None);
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
                "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json"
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
    assert!(
        harness
            .visual
            .debug_bounds("usage-switch-profile")
            .is_some()
    );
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
        assert!(!pane.several());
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
fn several_machines_list_beside_the_accounts_and_one_that_cant_be_read_says_so(
    cx: &mut gpui::TestAppContext,
) {
    use super::super::test_core::BoundViewHarness;
    use crate::desktop::tests::FakeReply;
    use agent_interface_model::{View, ViewKind};
    let local = "machine-usage-machines";
    let (devbox, buildbox) = ("devbox-id", "buildbox-id");
    let mut fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json"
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
            pane.several() && pane.snapshot().is_some() && pane.held_of(devbox).unreadable
        })
    });
    let accounts = accounts(&harness).unwrap();
    harness.draw();
    // This machine heads the column whatever Core's order; the offline one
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
    for machine in [local, devbox, buildbox] {
        assert!(
            harness
                .visual
                .debug_bounds(format!("accounts-machine-{machine}").leak())
                .is_some(),
            "{machine} in the column"
        );
    }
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
    click(&mut harness, format!("accounts-machine-{devbox}"));
    assert_eq!(
        harness.read(|_, cx| accounts.read(cx).chosen.clone()),
        devbox
    );
    assert!(harness.visual.debug_bounds("accounts-try-again").is_some());
    assert!(harness.visual.debug_bounds("accounts-add").is_none());
    let since = harness.core.requests().len();
    click(&mut harness, "accounts-try-again".into());
    harness.drive_until_request(
        since,
        "GET",
        &format!("/api/runtime-accounts?machine={devbox}"),
    );

    // The offline machine says so, and is not read.
    let since = harness.core.requests().len();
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
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json"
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
        assert!(pane.several());
        assert_eq!(pane.chosen, devbox);
        assert_eq!(pane.machine_scope(), "devbox");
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
        assert!(!pane.pinnable(devbox, "r1", "codex"));
    });
    // A move notice's account is this machine's, whichever was shown.
    harness.update(|_, _, cx| {
        accounts.update(cx, |pane, cx| {
            pane.choose_machine(devbox.into(), cx);
            pane.select_here("b".into(), cx);
            assert_eq!(pane.chosen, local);
            assert_eq!(pane.selected.as_deref(), Some("b"));
        })
    });
    harness.finish();
}

#[test]
fn the_default_badge_survives_low_quota_and_temporary_coverage() {
    let mut snapshot = snapshot();
    let tag = |snapshot: &Snapshot, id: &str| {
        words::row_tag(
            snapshot.account(id).unwrap(),
            &snapshot.runtimes[0],
            snapshot,
        )
    };
    // Personal is in use and under 20% left; Work Max is its low target.
    assert_eq!(tag(&snapshot, "a"), Some(("Default", true)));
    snapshot.runtimes[0].effective_default_account_id = Some("b".into());
    assert_eq!(tag(&snapshot, "a"), Some(("Default", true)));
    assert_eq!(tag(&snapshot, "b"), Some(("Covering", false)));
    snapshot.runtimes[0].effective_default_account_id = Some("a".into());
    assert_eq!(tag(&snapshot, "b"), Some(("Next", false)));
    snapshot.runtimes[0].items[0].quota.week_used_pct = Some(40.0);
    assert_eq!(tag(&snapshot, "a"), Some(("Default", false)));
    snapshot.runtimes[0].items[0].low_policy.enabled = false;
    assert_eq!(tag(&snapshot, "b"), None);
    snapshot.runtimes[0].items[1].quota.state = QuotaState::Limited;
    assert_eq!(tag(&snapshot, "b"), Some(("Waiting for reset", true)));
    snapshot.runtimes[0].items[1].quota.state = QuotaState::SignedOut;
    assert_eq!(tag(&snapshot, "b"), Some(("Signed out", true)));
}

/// Limited by the provider with no spent window to wait out: no reset is
/// given as when the account works again, with a figure or without one.
#[test]
fn a_limited_account_with_no_spent_window_names_no_reset() {
    let mut snapshot = snapshot();
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    let said = |snapshot: &Snapshot| {
        let account = snapshot.account("b").unwrap();
        format!(
            "{} | {}",
            words::row_figure(&account.quota),
            words::caption(account, snapshot, now).text
        )
    };
    snapshot.runtimes[0].items[1].quota.state = QuotaState::Limited;
    assert_eq!(said(&snapshot), "78% left | this week");
    let quota = &mut snapshot.runtimes[0].items[1].quota;
    (quota.week_used_pct, quota.session_used_pct) = (None, None);
    assert!(quota.week_resets_at.is_some());
    assert_eq!(
        said(&snapshot),
        "Not reported | Codex doesn't say what is left"
    );
}

#[test]
fn a_caption_names_a_session_only_when_the_subscription_has_one() {
    let mut snapshot = snapshot();
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).unwrap();
    let caption =
        |snapshot: &Snapshot| words::caption(snapshot.account("b").unwrap(), snapshot, now);
    assert_eq!(
        caption(&snapshot),
        words::Caption {
            text: "week resets Mon 21 Dec".into(),
            session: Some("session 88% left".into()),
            session_low: false,
        }
    );
    // Only the week reported: no session anywhere, and the detail says so.
    let quota = &mut snapshot.runtimes[0].items[1].quota;
    (quota.session_used_pct, quota.session_resets_at) = (None, None);
    assert!(words::week_only_reported(quota));
    assert_eq!(caption(&snapshot).session, None);
    // A reading that isn't fresh says when it was taken, once.
    let quota = &mut snapshot.runtimes[0].items[1].quota;
    (quota.fresh, quota.session_used_pct) = (false, Some(9.0));
    assert!(!words::week_only_reported(quota));
    let stale = caption(&snapshot);
    assert_eq!(stale.text, "last known 1 h ago");
    assert_eq!(stale.session.as_deref(), Some("session 91% left"));
    assert_eq!(
        words::row_figure(&snapshot.account("b").unwrap().quota),
        "78% left"
    );
    // So does a session read alone, and an account covering for another.
    snapshot.runtimes[0].items[1].quota.week_used_pct = None;
    assert_eq!(caption(&snapshot).text, "last known 1 h ago");
    snapshot.runtimes[0].items[1].quota.week_used_pct = Some(22.0);
    snapshot.runtimes[0].items[1].covering_for = vec!["a".into()];
    assert!(caption(&snapshot).text.ends_with(" · last known 1 h ago"));
    snapshot.runtimes[0].items[1].covering_for.clear();
    // Nothing reported: no bar, no figure that reads as 0%.
    let quota = &mut snapshot.runtimes[0].items[1].quota;
    (
        quota.week_used_pct,
        quota.week_resets_at,
        quota.session_used_pct,
    ) = (None, None, None);
    assert_eq!(words::row_figure(quota), "Not reported");
    assert_eq!(caption(&snapshot).text, "Codex doesn't say what is left");
    snapshot.runtimes[0].items[1].quota.state = QuotaState::SignedOut;
    assert_eq!(words::row_figure(&snapshot.runtimes[0].items[1].quota), "");
    assert_eq!(caption(&snapshot).text, "login ended");
}

#[test]
fn running_host_or_unknown_can_restart_only_onto_a_supported_saved_target() {
    let mut data = snapshot();
    let mut agent = data.agents[1].clone();
    agent.effective_account_id = None;
    for kind in [BindingKind::Host, BindingKind::Unknown] {
        agent.binding = kind;
        for pending in [true, false] {
            agent.pending_until_restart = pending;
            agent.next_account_id = Some("a".into());
            data.runtimes[0].capabilities.managed_modes = vec![agent.mode.clone()];
            assert!(super::restartable(&data, &agent));
            assert_eq!(words::quota_account(&agent), None);
            let status = words::agent_cell(&agent, &data).moves.unwrap();
            assert!(status.contains("Next start · Personal"));
            assert_eq!(status.contains("unknown"), kind == BindingKind::Unknown);
            data.runtimes[0].capabilities.managed_modes = vec!["sandboxed".into()];
            assert!(!super::restartable(&data, &agent));
            data.runtimes[0].capabilities.managed_modes = vec![agent.mode.clone()];
            for id in [Some("missing".into()), None] {
                agent.next_account_id = id;
                assert!(!super::restartable(&data, &agent));
            }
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
    pool.effective_default_account_id = None;
    assert_eq!(
        words::default_note(&data.runtimes[0], &data),
        "No managed accounts"
    );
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
fn narrow_claude_names_have_their_own_line_and_make_default_keeps_the_machine(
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
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json"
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
    // Both the fixed sidebar and a stacked view at the sidebar's width.
    for width in [1100., 288.] {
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
            assert_eq!(pane.narrow, width < 640.);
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
            let below = rect(format!("{key}-status"));
            let contains = |outer: Rect, inner: Rect| {
                outer.left() <= inner.left()
                    && outer.top() <= inner.top()
                    && outer.right() >= inner.right()
                    && outer.bottom() >= inner.bottom()
            };
            assert!(
                contains(list, row) && contains(row, bounds) && contains(row, below),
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
            assert!(bounds.bottom() <= below.top());
            assert!(
                bounds.right() <= px(width),
                "{label} at {width}, name {bounds:?}, list {list:?}, status {below:?}"
            );
            assert!(
                list.right() <= px(width)
                    && bounds.left() >= list.left()
                    && bounds.right() <= list.right(),
                "{label} at {width}, name {bounds:?}, list {list:?}"
            );
        }
    }
    for selector in ["account-row-b", "account-make-default"] {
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
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json"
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
                pool["effective_default_account_id"] = new.into();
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
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json"
    ))
    .unwrap();
    fixture["machine"] = machine.into();
    fixture["runtimes"][0]["capabilities"]["sign_in"] = true.into();
    fixture["runtimes"][0]["capabilities"]["renew"] = false.into();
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
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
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
    let groups = words::groups(&quota, now).unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].label.as_deref(), Some("Gemini Models"));
    let said: Vec<_> = groups
        .iter()
        .flat_map(|group| &group.tiles)
        .map(|tile| {
            (
                tile.label.as_str(),
                tile.left.text.as_str(),
                tile.reset.as_str(),
            )
        })
        .collect();
    assert_eq!(
        said,
        [
            ("This session", "60% left", "resets in 1 h 40 min"),
            ("This week", "78% left", "resets Wed 16 Dec, 16:00 UTC"),
            ("This session", "95% left", ""),
            ("This week", "Switched off", ""),
            ("14 days", "8% left", ""),
        ]
    );
    // A window of another group is low: the row, its tag and its caption
    // all read that window, never the one switched off beside it.
    let account = |quota: &Quota| {
        let mut snapshot = snapshot();
        snapshot.runtimes[0].items[1].quota = quota.clone();
        let account = snapshot.runtimes[0].items[1].clone();
        (
            words::state_tag(quota),
            words::row_figure(quota),
            words::caption(&account, &snapshot, now).text,
        )
    };
    let said = |quota: &Quota| {
        let (tag, figure, caption) = account(quota);
        format!("{} | {figure} | {caption}", tag.unwrap_or("-"))
    };
    assert_eq!(
        said(&quota),
        "Low | 8% left | Claude and GPT models · 14 days"
    );
    // Nothing low: the first group's week, its session beside it.
    quota.groups.as_mut().unwrap()[1].windows.truncate(1);
    assert_eq!(
        said(&quota),
        "- | 78% left | Gemini Models · week resets Wed 16 Dec"
    );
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
    assert_eq!(
        said(&windows(serde_json::json!([
            {"id": "session", "minutes": 300, "used_pct": 95.0,
             "resets_at": "2026-12-14T11:40:00Z"},
            {"id": "week", "minutes": 10080, "used_pct": 22.0}]))),
        "Low | 5% left | session resets in 1 h 40 min"
    );
    // A month alone, and a length with no name.
    assert_eq!(
        said(&windows(serde_json::json!([
            {"id": "month", "minutes": 43200, "used_pct": 95.0}]))),
        "Low | 5% left | this month"
    );
    let odd = windows(serde_json::json!([
        {"id": "burst", "minutes": 90, "used_pct": 10.0},
        {"id": "long", "minutes": 2160, "used_pct": 10.0},
        {"id": "day", "minutes": 1440, "used_pct": 10.0}]));
    let labels: Vec<_> = words::groups(&odd, now).unwrap()[0]
        .tiles
        .iter()
        .map(|tile| tile.label.clone())
        .collect();
    assert_eq!(labels, ["90 minutes", "36 hours", "1 day"]);
    assert_eq!(said(&odd), "- | 90% left | 36 hours");
    // Every window switched off: nothing is in force, so no figure and
    // no warning.
    let off = windows(serde_json::json!([
        {"id": "week", "minutes": 10080, "used_pct": 99.0, "disabled": true}]));
    assert_eq!(said(&off), "- | Switched off | no limit in force");
    // Which is not a provider that reports no window at all.
    let mut none = off.clone();
    none.groups = Some(Vec::new());
    assert_eq!(
        said(&none),
        "- | Not reported | Codex doesn't say what is left"
    );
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
    assert_eq!(words::groups(&quota, now), None);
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
            words::row_figure(&account.quota),
            words::caption(&account, &snapshot, now).text,
            words::nothing_reported(&account),
        )
    };
    assert_eq!(
        row(
            serde_json::json!({"state": "unknown", "observed_at": "2026-12-14T09:59:00Z",
            "unavailable_reason": "provider_error"})
        ),
        (
            "Not read".into(),
            "couldn’t be read".into(),
            "Codex didn’t answer when asked what is left.".into()
        )
    );
    let (figure, caption, _) = row(serde_json::json!({"state": "unknown", "checking": true}));
    assert_eq!(
        (figure.as_str(), caption.as_str()),
        ("Not read yet", "checking what is left…")
    );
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
        "../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json"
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
    harness.finish();
}

/// An account's tag, figure, caption and why it has no reading, as its
/// row says them of `quota` at `now`.
fn row_said(now: chrono::DateTime<Utc>, runtime: &str, quota: serde_json::Value) -> String {
    let mut snapshot = snapshot();
    let account = &mut snapshot.runtimes[0].items[1];
    account.runtime = runtime.into();
    account.quota = serde_json::from_value(quota).unwrap();
    let account = account.clone();
    format!(
        "{} | {} | {} | {}",
        words::state_tag(&account.quota).unwrap_or("-"),
        words::row_figure(&account.quota),
        words::caption(&account, &snapshot, now).text,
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
    assert_eq!(
        said("antigravity", antigravity.clone()),
        "Low | 0% left | Claude and GPT models · week resets Sat 19 Dec | "
    );
    // With its other models' week not spent, the switched-off session
    // beside it counts for nothing.
    // Every group spent: the account waits for the reset that comes first.
    let mut spent = antigravity.clone();
    spent["state"] = "limited".into();
    spent["groups"][0]["windows"][1]["used_pct"] = 100.0.into();
    assert_eq!(
        said("antigravity", spent.clone()),
        "Waiting for reset | Used up | Claude and GPT models · week resets Sat 19 Dec, 04:20 UTC | "
    );
    // A spent window with no reset known may hold its group longest, so
    // the group whose every spent window has one is the one waited for,
    // whichever comes first in the list.
    let mut mixed = spent;
    mixed["groups"][0]["windows"][0]["used_pct"] = 100.0.into();
    mixed["groups"][0]["windows"][0]["resets_at"] = serde_json::Value::Null;
    mixed["groups"][0]["windows"][1]["resets_at"] = "2026-12-19T03:00:00Z".into();
    let waits = "Waiting for reset | Used up | \
                 Claude and GPT models · week resets Sat 19 Dec, 04:20 UTC | ";
    assert_eq!(said("antigravity", mixed.clone()), waits);
    let mut reversed = mixed.clone();
    reversed["groups"].as_array_mut().unwrap().reverse();
    assert_eq!(said("antigravity", reversed), waits);
    // No group with every reset known: no time is given, though the
    // window read has one.
    let mut unknown = mixed;
    unknown["groups"][0]["windows"][0]["resets_at"] = "2026-12-18T14:05:02Z".into();
    unknown["groups"][0]["windows"][1]["resets_at"] = serde_json::Value::Null;
    unknown["groups"][1]["windows"][1]["resets_at"] = serde_json::Value::Null;
    assert_eq!(
        said("antigravity", unknown),
        "Waiting for reset | Used up | Gemini Models · this session | "
    );
    let mut eased = antigravity;
    eased["groups"][1]["windows"][1]["used_pct"] = 10.0.into();
    let read: Quota = serde_json::from_value(eased.clone()).unwrap();
    assert_eq!(read.state, QuotaState::Healthy);
    assert_eq!(
        said("antigravity", eased),
        "- | 50% left | Gemini Models · week resets Sat 19 Dec | "
    );
    assert_eq!(
        said(
            "antigravity",
            serde_json::json!({"state":"signed_out","fresh":false,"observed_at":null,
            "checking":false,"unavailable_reason":"signed_out","next_check_after":null,
            "source":null,"groups":[],"week_used_pct":null,"week_resets_at":null,
            "session_used_pct":null,"session_resets_at":null})
        ),
        "Signed out |  | login ended | "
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
        "- | Not reported | OpenCode doesn't say what is left | \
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
    // Low by the Opus week, which is what the row then reads.
    assert_eq!(
        said("claude", claude.clone()),
        "Low | 7% left | Opus · week resets Wed 23 Dec | "
    );
    // The reading kept when a later one fails: not acted on, and why.
    let mut failed = claude;
    failed["fresh"] = false.into();
    failed["state"] = "unknown".into();
    failed["unavailable_reason"] = "provider_error".into();
    failed["next_check_after"] = "2026-12-18T15:12:00.500Z".into();
    assert_eq!(
        said("claude", failed),
        "- | 29% left | last known just now | \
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
        "- | 45% left | week resets Thu 24 Dec | "
    );
    // Signed out, never read: the tag says it.
    let signed_out = serde_json::json!({"state":"signed_out","fresh":false,"observed_at":null,
        "checking":false,"unavailable_reason":"signed_out",
        "next_check_after":"2026-12-18T15:01:00.120Z","source":null,"groups":[],
        "week_used_pct":null,"week_resets_at":null,
        "session_used_pct":null,"session_resets_at":null});
    assert_eq!(said("codex", signed_out), "Signed out |  | login ended | ");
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
        "- | Not read | signed out | \
         This account is signed out of Codex, so what is left can’t be read."
    );
}
