//! What the Accounts and Agents tabs say, worked out from the snapshot alone
//! so it can be checked without drawing.
use agent_interface_roster::profiles::{
    Error,
    runtime_accounts::{
        Account, Binding, BindingKind, CodeFormat, Failure, NextAction, Phase, Pool, Quota,
        QuotaState, SignIn, SignInState, Snapshot, TransitionState, Trigger,
    },
};
use chrono::{DateTime, Utc};

/// The CLIs in the order the tabs list them, whatever order Core sends.
const ORDER: [&str; 4] = ["antigravity", "claude", "codex", "opencode"];

/// Below this much left, an account reads as running low.
pub(super) const LOW_LEFT: f64 = 20.0;

/// The snapshot's CLIs in the tabs' order; ones this version doesn't know
/// follow in Core's order.
pub(super) fn ordered(snapshot: &Snapshot) -> impl Iterator<Item = &Pool> {
    let rank = |runtime: &str| {
        ORDER
            .iter()
            .position(|known| *known == runtime)
            .unwrap_or(ORDER.len())
    };
    let mut pools: Vec<&Pool> = snapshot.runtimes.iter().collect();
    pools.sort_by_key(|pool| rank(&pool.runtime));
    pools.into_iter()
}

/// A CLI's name as the person knows it.
pub(super) fn runtime_label(runtime: &str) -> &str {
    match runtime {
        "antigravity" => "Antigravity",
        "claude" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        other => other,
    }
}

/// What is left in one window, as a figure and a bar.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Left {
    pub text: String,
    /// The part of the window left, when known; no bar otherwise.
    pub fraction: Option<f32>,
    /// Drawn in the attention colour.
    pub low: bool,
}

fn left(quota: &Quota, left: Option<f64>) -> Left {
    match (quota.state, left) {
        (QuotaState::SignedOut, _) => Left {
            text: "Signed out".into(),
            fraction: None,
            low: true,
        },
        // The provider stopped work on it; each window keeps its own
        // reading, which may be unknown.
        (QuotaState::Limited, None) => Left {
            text: "Limited".into(),
            fraction: None,
            low: true,
        },
        (QuotaState::Limited, Some(pct)) => Left {
            text: if pct < 0.5 {
                "Used up".into()
            } else {
                format!("{}% left", pct.round() as i64)
            },
            fraction: Some((pct / 100.0) as f32),
            low: true,
        },
        // Never 0%: an unknown figure is said to be unknown. A reading
        // stands even while the account's state is not known.
        (_, None) => Left {
            text: "Not reported".into(),
            fraction: None,
            low: false,
        },
        (_, Some(pct)) if !quota.fresh => Left {
            text: format!("Last known {}% left", pct.round() as i64),
            fraction: Some((pct / 100.0) as f32),
            low: false,
        },
        (_, Some(pct)) => Left {
            text: format!("{}% left", pct.round() as i64),
            fraction: Some((pct / 100.0) as f32),
            low: pct < LOW_LEFT,
        },
    }
}

/// What is left this week, as an account's row shows it.
pub(super) fn week_left(quota: &Quota) -> Left {
    left(quota, quota.week_left())
}

/// What is left this session.
pub(super) fn session_left(quota: &Quota) -> Left {
    left(quota, quota.session_left())
}

/// Whether the account needs the owner: signed out, used up or low.
pub(super) fn needs_attention(quota: &Quota) -> bool {
    week_left(quota).low || session_left(quota).low
}

pub(super) fn parse(at: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// When the session's window resets, from `now`: "resets in 1 h 40 min",
/// or nothing when not known or already past.
pub(super) fn session_reset(quota: &Quota, now: DateTime<Utc>) -> String {
    let Some(at) = quota.session_resets_at.as_deref().and_then(parse) else {
        return String::new();
    };
    // A reset already past is an old reading, not one about to happen.
    if at < now {
        return String::new();
    }
    let minutes = (at - now).num_minutes();
    match (minutes / 60, minutes % 60) {
        (0, 0) => "resets now".into(),
        (0, m) => format!("resets in {m} min"),
        (h, 0) if h < 24 => format!("resets in {h} h"),
        (h, m) if h < 24 => format!("resets in {h} h {m} min"),
        _ => format!("resets {}", at.format("%a %-d %b, %H:%M UTC")),
    }
}

/// When the week resets: "resets Wed 16 Dec, 16:00 UTC", or nothing when
/// not known.
pub(super) fn week_reset(quota: &Quota) -> String {
    reset_at(quota.week_resets_at.as_deref()).map_or_else(String::new, |at| format!("resets {at}"))
}

/// The RFC 3339 time `at` as a reset says it: "Wed 16 Dec, 16:00 UTC".
pub(super) fn reset_at(at: Option<&str>) -> Option<String> {
    at.and_then(parse)
        .map(|at| at.format("%a %-d %b, %H:%M UTC").to_string())
}

/// The account its CLI's agents on Automatic start on now: the default, or
/// another while it covers for the default.
fn in_use(pool: &Pool) -> Option<&str> {
    pool.effective_default_account_id
        .as_deref()
        .or(pool.default_account_id.as_deref())
}

/// What an account is to its CLI's agents on Automatic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    /// They start on it now.
    InUse,
    /// They move to it when the one in use runs low.
    Next,
}

pub(super) fn role(account: &Account, pool: &Pool, snapshot: &Snapshot) -> Option<Role> {
    let in_use = in_use(pool)?;
    if in_use == account.id {
        return Some(Role::InUse);
    }
    snapshot
        .account(in_use)
        .map(|account| &account.low_policy)
        .filter(|policy| policy.enabled)
        .and_then(|policy| policy.target_account_id.as_deref())
        .filter(|next| *next == account.id)
        .map(|_| Role::Next)
}

/// Where an account stands, when the person should know: "Signed out",
/// "Waiting for reset" or "Low".
pub(super) fn state_tag(quota: &Quota) -> Option<&'static str> {
    match quota.state {
        QuotaState::SignedOut => Some("Signed out"),
        QuotaState::Limited => Some("Waiting for reset"),
        _ if week_left(quota).low => Some("Low"),
        _ => None,
    }
}

/// The one tag on an account's row, and whether it is in the attention
/// tint: where it stands first, else what it is to its CLI's agents.
pub(super) fn row_tag(
    account: &Account,
    pool: &Pool,
    snapshot: &Snapshot,
) -> Option<(&'static str, bool)> {
    if let Some(state) = state_tag(&account.quota) {
        return Some((state, true));
    }
    role(account, pool, snapshot).map(|role| match role {
        Role::InUse => ("In use", false),
        Role::Next => ("Next", false),
    })
}

/// The tag beside the shown account's name: "In use for Claude Code",
/// "Covering for Personal Max" or "Next for Claude Code".
pub(super) fn role_long(account: &Account, pool: &Pool, snapshot: &Snapshot) -> Option<String> {
    if !account.covering_for.is_empty() {
        let names: Vec<&str> = account
            .covering_for
            .iter()
            .map(|id| label(snapshot, id))
            .collect();
        return Some(format!("Covering for {}", names.join(", ")));
    }
    let cli = runtime_label(&account.runtime);
    role(account, pool, snapshot).map(|role| match role {
        Role::InUse => format!("In use for {cli}"),
        Role::Next => format!("Next for {cli}"),
    })
}

/// The session window is drawn: it has a reading or a reset.
pub(super) fn has_session(quota: &Quota) -> bool {
    quota.session_left().is_some() || quota.session_resets_at.is_some()
}

/// The week window is drawn: it has a reading or a reset.
pub(super) fn has_week(quota: &Quota) -> bool {
    quota.week_left().is_some() || quota.week_resets_at.is_some()
}

/// Only the week is reported: it was just read and the session has neither
/// a reading nor a reset. Not a claim about the subscription, whose session
/// reading may have expired while the week's stays fresh.
pub(super) fn week_only_reported(quota: &Quota) -> bool {
    quota.fresh && has_week(quota) && !has_session(quota)
}

/// What is left on an account whose provider reports no window, said once
/// instead of an empty tile.
pub(super) fn nothing_reported(account: &Account) -> String {
    if account.quota.observed_at.is_none() {
        "What is left on this account hasn't been read yet.".into()
    } else {
        format!(
            "{} doesn't say what is left on this account. What its agents used this week \
             is still counted below.",
            runtime_label(&account.runtime)
        )
    }
}

/// The figure at the end of an account's row: the week, never a bare
/// "Unavailable". Nothing while signed out, where the tag says it.
pub(super) fn row_figure(quota: &Quota) -> String {
    if quota.state == QuotaState::SignedOut {
        return String::new();
    }
    if !has_week(quota) && !has_session(quota) {
        return if quota.observed_at.is_none() {
            "Not read yet".into()
        } else {
            "Not reported".into()
        };
    }
    match quota.week_left() {
        // Last known: the caption says so.
        Some(pct) if !quota.fresh && quota.state != QuotaState::Limited => {
            format!("{}% left", pct.round() as i64)
        }
        _ => week_left(quota).text,
    }
}

/// The line under an account's bar: the week's reset, then the session
/// only when the subscription has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Caption {
    pub text: String,
    /// "session 62% left", when the session has a reading.
    pub session: Option<String>,
    /// The session is under `LOW_LEFT`.
    pub session_low: bool,
}

pub(super) fn caption(account: &Account, snapshot: &Snapshot, now: DateTime<Utc>) -> Caption {
    let quota = &account.quota;
    let plain = |text: String| Caption {
        text,
        session: None,
        session_low: false,
    };
    if quota.state == QuotaState::SignedOut {
        return plain("login ended".into());
    }
    if !has_week(quota) && !has_session(quota) {
        return plain(if quota.observed_at.is_none() {
            "not read yet".into()
        } else {
            format!(
                "{} doesn't say what is left",
                runtime_label(&account.runtime)
            )
        });
    }
    let week_reset = quota.week_resets_at.as_deref().and_then(parse);
    // Any reading not fresh says when it was taken, the week's or the
    // session's alone.
    let last_known = || match quota.observed_at.as_deref().and_then(parse) {
        Some(at) => format!("last known {}", ago(at, now)),
        None => "last known".into(),
    };
    let text = if let Some(first) = account.covering_for.first() {
        let until = snapshot
            .account(first)
            .and_then(|covered| covered.quota.week_resets_at.as_deref())
            .and_then(parse)
            .map(|at| format!(" until {}", at.format("%a %-d %b")))
            .unwrap_or_default();
        let covering = format!("covering for {}{until}", label(snapshot, first));
        if quota.fresh {
            covering
        } else {
            format!("{covering} · {}", last_known())
        }
    } else if !quota.fresh {
        last_known()
    } else if let Some(at) = week_reset {
        if quota.state == QuotaState::Limited {
            format!("week resets {}", at.format("%a %-d %b, %H:%M UTC"))
        } else {
            format!("week resets {}", at.format("%a %-d %b"))
        }
    } else if quota.week_left().is_some() {
        "this week".into()
    } else {
        String::new()
    };
    // Last known, the week's words say so once.
    let left = session_left(quota);
    let (session, session_low) = match (left.fraction, quota.session_left()) {
        (Some(_), Some(pct)) if !quota.fresh && quota.state != QuotaState::Limited => {
            (Some(format!("session {}% left", pct.round() as i64)), false)
        }
        (Some(_), _) => (
            Some(format!("session {}", left.text.to_lowercase())),
            left.low,
        ),
        _ => (None, false),
    };
    Caption {
        text,
        session,
        session_low,
    }
}

/// How long ago a reading was taken: "14 min ago", "3 h ago", or the day.
pub(super) fn ago(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let minutes = (now - at).num_minutes().max(0);
    match minutes {
        0 => "just now".into(),
        1..60 => format!("{minutes} min ago"),
        60..1440 => format!("{} h ago", minutes / 60),
        _ => at.format("%a %-d %b").to_string(),
    }
}

/// The callout over a signed-out account: its title and what to do.
pub(super) fn signed_out(
    account: &Account,
    machine: &str,
    local: bool,
    renewable: bool,
) -> (String, String) {
    let on = on_machine(machine, local);
    let title = format!("Its login on {on} has ended");
    // Core signs in again only on the machine the app runs on.
    let body = match renewable && local {
        true => format!("Sign in again from here; the login is saved on {on}."),
        false => format!(
            "Sign in to {} again on {on} to use it.",
            runtime_label(&account.runtime)
        ),
    };
    (title, body)
}

/// When a signed-out account was last read: "last known Wed 16 Dec".
pub(super) fn last_known(quota: &Quota) -> String {
    quota.observed_at.as_deref().and_then(parse).map_or_else(
        || "last known".into(),
        |at| format!("last known {}", at.format("%a %-d %b")),
    )
}

/// An account's name by ID, or a plain word when the snapshot lacks it.
pub(super) fn label<'a>(snapshot: &'a Snapshot, id: &str) -> &'a str {
    snapshot
        .account(id)
        .map_or("another account", |account| account.label.as_str())
}

/// What the "When it runs low" card says and offers.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Policy {
    pub title: String,
    pub meta: String,
    /// The switch, on or off, when the owner can turn it.
    pub switch: Option<bool>,
}

/// The "When it runs low" card for `account`.
pub(super) fn policy(account: &Account, snapshot: &Snapshot, now: DateTime<Utc>) -> Policy {
    let cli = runtime_label(&account.runtime);
    let policy = &account.low_policy;
    let pool = snapshot
        .runtimes
        .iter()
        .find(|pool| pool.runtime == account.runtime);
    let others = pool.map_or(0, |pool| {
        pool.items.iter().filter(|a| a.id != account.id).count()
    });
    // Only a CLI Core can restart on another account by itself.
    let restarts = pool.is_some_and(|pool| pool.capabilities.auto_restart);
    // A move from it that went wrong says so, whatever can be set up now.
    let troubled = troubled_move(account, snapshot);
    let target = policy.target_account_id.as_deref();
    // Only a trigger this version can describe is offered.
    let known = matches!(
        policy.trigger_mode,
        Some(Trigger::Threshold | Trigger::OnLimit)
    );
    let Some(target) = target.filter(|_| known && restarts && policy.available && others > 0)
    else {
        let meta = if let Some(troubled) = troubled {
            troubled
        } else if !restarts {
            format!("{cli} agents can't restart on another account by themselves yet.")
        } else if others == 0 {
            format!(
                "Add a second {cli} account and they restart on it instead of waiting for the reset."
            )
        } else {
            policy_reason(policy.reason.as_deref()).into()
        };
        return Policy {
            title: "Its agents stop when it runs out".into(),
            meta,
            // A policy still saved can be turned off.
            switch: policy.enabled.then_some(true),
        };
    };
    let name = label(snapshot, target);
    let restart = "A CLI session cannot change accounts, so it is a restart, not a resume. \
                   Agents pinned to it stay.";
    // Only the agents following the default move.
    let title = match policy.trigger_mode {
        Some(Trigger::OnLimit) => {
            format!("When it runs out, agents following the default restart on {name}")
        }
        _ => format!("Agents following the default restart on {name}"),
    };
    // "Done" only while the target covers for it now.
    let covered = snapshot
        .account(target)
        .is_some_and(|to| to.covering_for.contains(&account.id));
    let meta = if let Some(troubled) = troubled {
        troubled
    } else if let Some(at) = policy
        .last_fired_at
        .as_deref()
        .and_then(parse)
        .filter(|_| policy.enabled && covered)
    {
        let when = if at.date_naive() == now.date_naive() {
            format!("today at {}", at.format("%H:%M"))
        } else {
            format!("on {}", at.format("%a %-d %b at %H:%M"))
        };
        format!("Done {when}. Agents following the default stay on {name} until it resets.")
    } else if let Some(covered) = account.covering_for.first() {
        format!(
            "Only once {} has reset. Until then they stop and wait for you.",
            label(snapshot, covered)
        )
    } else {
        match policy.trigger_mode {
            Some(Trigger::OnLimit) => restart.into(),
            _ => {
                let at = policy.threshold_pct.unwrap_or(10.0).round() as i64;
                format!(
                    "At {at}% left they are told to save their place, then start again there. \
                     {restart}"
                )
            }
        }
    };
    Policy {
        title,
        meta,
        switch: Some(policy.enabled),
    }
}

/// What a failed or partial move from `account` says, naming the agents it
/// did not move.
fn troubled_move(account: &Account, snapshot: &Snapshot) -> Option<String> {
    let move_ = snapshot.transitions.iter().find(|move_| {
        move_.from_account_id == account.id
            && matches!(
                move_.state,
                TransitionState::Partial | TransitionState::Failed
            )
    })?;
    let to = label(snapshot, &move_.to_account_id);
    let failed: Vec<&str> = move_
        .agents
        .iter()
        .filter(|moved| moved.phase == Phase::Failed)
        .map(|moved| moved.agent.as_str())
        .collect();
    let who = if failed.is_empty() {
        String::new()
    } else {
        format!(" Not moved: {}.", failed.join(", "))
    };
    Some(if move_.state == TransitionState::Partial {
        format!("Only some of its agents moved to {to}.{who}")
    } else {
        format!("Its agents couldn't move to {to}.{who}")
    })
}

/// Where the login is kept, for the shown account's footer.
pub(super) fn kept_on(snapshot: &Snapshot, local: bool) -> String {
    match (local, snapshot.machine_name.as_deref()) {
        (true, _) if cfg!(target_os = "macos") => "The login is kept on this Mac only.".into(),
        (true, _) | (false, None) => "The login is kept on this machine only.".into(),
        (false, Some(name)) => format!("The login is kept on {name} only."),
    }
}

/// How an agent's account cell reads beside the account's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Follows {
    /// It follows the CLI's default.
    Default,
    /// It follows a default another account is covering for.
    Covering,
    /// It always starts on its own account.
    Own,
    /// It moves to the account named when it next starts.
    NextStart(String),
    /// It runs on its machine's own login, outside Core's accounts.
    Host,
    /// What it runs on now is not verified; the account named is the one
    /// it starts on next.
    Unverified(String),
}

/// What an agent outside managed accounts is called. Which login it runs
/// on isn't reported.
pub(super) const UNMANAGED: &str = "Not managed";

/// What an unmanaged, unsandboxed agent of `pool`'s CLI starts with next,
/// from Core's `unmanaged_unsandboxed`; nothing when Core doesn't say. It
/// does not prove a login is there.
pub(super) fn unmanaged_start(pool: Option<&Pool>) -> Option<&'static str> {
    match pool?.capabilities.unmanaged_unsandboxed.as_deref()? {
        "machine_user" => Some("next start: the machine user's settings"),
        "profile" => Some("next start: the profile's settings"),
        "account_required" => Some("needs a default or its own account to start"),
        _ => None,
    }
}

impl Follows {
    pub(super) fn words(&self) -> String {
        match self {
            Self::Default => "default".into(),
            Self::Covering => "covering".into(),
            Self::Own => "its own".into(),
            Self::NextStart(next) => format!("{next} at next start"),
            Self::Host => "outside managed accounts".into(),
            Self::Unverified(next) => format!("next: {next}"),
        }
    }
}

/// The account an agent runs on now (or starts on, while stopped), and how
/// it chose it or what it moves to next.
pub(super) fn agent_account(binding: &Binding, snapshot: &Snapshot) -> (String, Follows) {
    let named = |id: Option<&str>| {
        id.and_then(|id| snapshot.account(id))
            .map_or("No account", |account| account.label.as_str())
            .to_owned()
    };
    let next = binding.next_account_id.as_deref();
    let running = match binding.binding {
        BindingKind::Managed => binding.effective_account_id.as_deref(),
        _ => None,
    };
    let host = binding.binding == BindingKind::Host;
    // Only a stopped agent is named by what it starts on next.
    let unverified = !host && running.is_none() && binding.binding != BindingKind::Stopped;
    let (name, moves) = match running {
        Some(id) => (named(Some(id)), Some(id) != next),
        None if host => (UNMANAGED.to_owned(), true),
        None if unverified => ("Not known yet".to_owned(), true),
        None => (named(next), false),
    };
    let follows = if binding.pending_until_restart && moves {
        Follows::NextStart(named(next))
    } else if host {
        Follows::Host
    } else if unverified {
        Follows::Unverified(named(next))
    } else if binding.pinned_account_id.is_some() {
        Follows::Own
    } else if snapshot
        .runtimes
        .iter()
        .find(|pool| pool.runtime == binding.runtime)
        .is_some_and(|pool| pool.effective_default_account_id != pool.default_account_id)
    {
        Follows::Covering
    } else {
        Follows::Default
    };
    (name, follows)
}

/// The agent's share this week of the account it is verified running on,
/// in the mode it runs in, if measured.
pub(super) fn agent_share(binding: &Binding, snapshot: &Snapshot) -> Option<f64> {
    let account = snapshot.account(binding.effective_account_id.as_deref()?)?;
    account
        .usage_by_agent
        .iter()
        .find(|share| {
            share.registration_id == binding.registration_id && share.mode == binding.mode
        })
        .and_then(|share| share.share_pct)
}

/// Why a CLI's accounts can't be managed here, from Core's reason code.
pub(super) fn pool_reason(code: &str) -> &'static str {
    match code {
        "runtime_unsupported" => "Managed accounts aren't available for this CLI here.",
        "file_store_required" => "This CLI needs file storage for managed accounts.",
        "account_switch_unavailable" => "This CLI keeps using the account it started with.",
        _ => "Accounts can't be managed for this CLI here yet.",
    }
}

/// Why agents can't restart on another account, from Core's reason code.
fn policy_reason(code: Option<&str>) -> &'static str {
    match code {
        Some("no_alternative") => "Add another account first.",
        Some("quota_unavailable") => "No verified usage limit is available.",
        Some("target_unavailable") => "The replacement account isn't ready.",
        _ => "They can't restart on another account yet.",
    }
}

/// The first letter of an agent's name, for its mark.
pub(super) fn initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".into(), |c| c.to_uppercase().collect())
}

/// Why a read failed: Core's reason when it gave one.
pub(super) fn failure(failure: &Failure) -> String {
    let error = match failure {
        Failure::Refused(refused) => return refused.message.clone(),
        Failure::Connection(error) => error,
    };
    match error {
        Error::Unsupported | Error::Refused(404) => {
            "This Agent Interface Core doesn't keep accounts yet.".into()
        }
        Error::Refused(503) => "This machine's accounts can't be read now.".into(),
        Error::Unavailable => "Agent Interface Core is not answering.".into(),
        _ => agent_interface_roster::views::UNAVAILABLE.into(),
    }
}

/// Whether a read failed because the machine can't report its accounts
/// now (Core's 503), rather than because Core is unreachable or too old.
pub(super) fn unreadable_failure(failure: &Failure) -> bool {
    match failure {
        Failure::Connection(error) => *error == Error::Refused(503),
        Failure::Refused(refusal) => {
            matches!(refusal.code.as_str(), "machine_unreachable" | "unavailable")
        }
    }
}

/// How many of the agents holding an account a refusal names.
const HOLDERS_NAMED: usize = 3;

/// What the pane says for a change Core refused, or may not have made;
/// a refusal names the agents that still hold the account.
pub(super) fn refusal(failure: Failure, snapshot: Option<&Snapshot>) -> String {
    match failure {
        Failure::Refused(refused) => {
            let holders: Vec<&str> = refused
                .registration_ids
                .iter()
                .map(|id| {
                    snapshot
                        .and_then(|s| s.agents.iter().find(|b| b.registration_id == *id))
                        .map_or(id.as_str(), |binding| binding.agent.as_str())
                })
                .collect();
            // A few names keep the notice short enough to leave the
            // controls in view.
            let named = match holders.len() {
                0 => return refused.message,
                1..=HOLDERS_NAMED => holders.join(", "),
                n => format!(
                    "{} and {} more",
                    holders[..HOLDERS_NAMED].join(", "),
                    n - HOLDERS_NAMED
                ),
            };
            format!("{} Still used by: {named}.", refused.message)
        }
        // No answer, an answer this version can't read, or a failure on
        // Core's side: the change may have been made.
        Failure::Connection(Error::Unavailable | Error::Invalid)
        | Failure::Connection(Error::Refused(500..)) => {
            "Whether that change was made isn't known yet. Showing what Agent Interface Core \
             holds now."
                .into()
        }
        Failure::Connection(_) => "Agent Interface Core didn't make that change.".into(),
    }
}

/// What the pane says when a restart Core took ended without starting the
/// agent on its next account.
pub(super) fn restart_failed(agent: &str, reason: Option<&str>) -> String {
    match reason.map(str::trim).filter(|reason| !reason.is_empty()) {
        Some(reason) => format!("{agent} wasn't restarted: {reason}"),
        None => format!("{agent} wasn't restarted."),
    }
}

/// What the pane says while a restart Core took can't be followed.
pub(super) fn restart_untracked(agent: &str) -> String {
    format!("Whether {agent} restarted can't be read yet.")
}

/// What the pane says when a restart Core took is no longer in its
/// history: it ended, but how isn't known.
pub(super) fn restart_lost(agent: &str) -> String {
    format!("How {agent}'s restart ended can't be read; check the agent.")
}

/// Why Restart now did nothing: whether the agent still waits to move
/// couldn't be read.
pub(super) const RESTART_UNCHECKED: &str = "That agent couldn't be checked with Agent Interface \
     Core, so it wasn't restarted. Try again.";

/// Why Restart now did nothing: the agent no longer waits to move as shown.
pub(super) const RESTART_CHANGED: &str =
    "That agent changed or already moved; check it and try again.";

/// Why a new name wasn't sent yet: the accounts are being read again.
pub(super) const RENAME_WAITS: &str = "The accounts are updating. Save the name again in a moment.";

/// Why the agents chosen for an account just added weren't all pinned.
pub(super) const PINNING_STOPPED: &str = "The accounts changed elsewhere before every agent \
     you chose was pinned. Check the Agents tab and pin the rest there.";

/// Whether the RFC 3339 time `at` has passed.
pub(super) fn past(at: Option<&str>) -> bool {
    at.and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .is_some_and(|at| at < Utc::now())
}

/// "a" or "an" before a CLI's name.
pub(super) fn article(name: &str) -> &'static str {
    match name.chars().next().map(|c| c.to_ascii_lowercase()) {
        Some('a' | 'e' | 'i' | 'o' | 'u') => "an",
        _ => "a",
    }
}

/// A name for a new account of `runtime` that none of `labels` has: the
/// CLI's name, then numbered.
pub(super) fn suggested_label(runtime: &str, labels: &[String]) -> String {
    let base = runtime_label(runtime);
    let taken = |name: &str| labels.iter().any(|label| label.trim() == name);
    if !taken(base) {
        return base.to_owned();
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|name| !taken(name))
        .unwrap_or_default()
}

/// A sign-in dialog's title.
pub(super) fn sign_in_title(action: &SignIn) -> &'static str {
    match action.state {
        SignInState::Waiting if action.url.is_some() => "Finish in your browser",
        SignInState::SignedIn => "Signed in",
        SignInState::Failed => "The sign-in failed",
        SignInState::Expired => "The sign-in expired",
        SignInState::Cancelled => "The sign-in was cancelled",
        _ => "Signing in",
    }
}

/// What a sign-in asks of the owner now, from its state and next action
/// alone.
pub(super) fn sign_in_body(action: &SignIn, runtime: &str) -> String {
    match (action.state, action.next_action) {
        (SignInState::Waiting, _) if action.url.is_none() => {
            format!("Starting {runtime}'s sign-in…")
        }
        (SignInState::Waiting, NextAction::OpenUrl) => format!(
            "{runtime}'s sign-in page is open in your browser. Approve it there. This closes by \
             itself as soon as you are signed in."
        ),
        (SignInState::Waiting, NextAction::EnterOnSite) => format!(
            "Enter this code on {runtime}'s sign-in page, open in your browser. This closes by \
             itself as soon as you are signed in."
        ),
        (SignInState::Waiting, NextAction::PasteIntoApp) => match action.code_format {
            Some(CodeFormat::CodeWithState) => format!(
                "{runtime}'s sign-in page is open in your browser. Approve it there, then copy \
                 the whole code it shows you, including the # in the middle, and bring it back \
                 here."
            ),
            Some(CodeFormat::CodeOrCallbackUrl) => format!(
                "{runtime}'s sign-in page is open in your browser. Approve it there, then copy \
                 the code it shows you, or the whole address the browser ends on, and bring it \
                 back here."
            ),
            _ => format!(
                "{runtime}'s sign-in page is open in your browser. Approve it there, then bring \
                 the code it shows you back here."
            ),
        },
        (SignInState::Waiting, NextAction::None) => format!("Waiting for {runtime}…"),
        (SignInState::CodeReceived, _) => "Code received. Signing in…".into(),
        (SignInState::SignedIn, _) => "Signed in.".into(),
        (SignInState::Failed, _) => action
            .error
            .as_ref()
            .map(|error| error.message.trim())
            .filter(|message| !message.is_empty())
            .map_or_else(|| "The sign-in failed.".to_owned(), str::to_owned),
        (SignInState::Expired, _) => "The sign-in took too long. Start again to sign in.".into(),
        (SignInState::Cancelled, _) => "Nothing was kept.".into(),
        (SignInState::SigningIn | SignInState::Unknown, _) => "Signing in…".into(),
    }
}

/// The status line under the account's name in a sign-in dialog.
pub(super) fn sign_in_status(action: &SignIn, runtime: &str) -> String {
    let status = match action.state {
        SignInState::Waiting => "waiting for you",
        SignInState::CodeReceived => "code received, signing in…",
        SignInState::SigningIn | SignInState::Unknown => "signing in…",
        SignInState::SignedIn => "signed in",
        SignInState::Failed => "failed",
        SignInState::Expired => "expired",
        SignInState::Cancelled => "cancelled",
    };
    format!("{runtime} · {status}")
}

/// The three steps of a sign-in finished in the browser.
pub(super) fn sign_in_steps(action: &SignIn, runtime: &str, on: &str) -> [String; 3] {
    [
        format!("Open {runtime}'s sign-in page"),
        match action.next_action {
            NextAction::EnterOnSite => "Enter the code there".into(),
            NextAction::PasteIntoApp => "Approve it, then bring the code back here".into(),
            _ => "Approve it in your browser".into(),
        },
        format!("Signed in on {on}"),
    ]
}

/// The step a sign-in is at, from 0, or 3 once signed in; `opened` says
/// whether its page was opened in the browser.
pub(super) fn sign_in_step(action: &SignIn, opened: bool) -> usize {
    match action.state {
        SignInState::Waiting if !opened => 0,
        SignInState::Waiting => 1,
        SignInState::SignedIn => 3,
        _ => 2,
    }
}

/// What a new account that became its CLI's default means.
pub(super) fn new_default(name: &str, runtime: &str, on: &str) -> String {
    format!(
        "{name} is signed in on {on} and is the {runtime} default: agents on Automatic start \
         on it from their next start."
    )
}

/// Why a new account can't be added to another machine from the dialog:
/// Core signs in only on the machine it runs on.
pub(super) fn elsewhere(name: &str) -> String {
    format!(
        "Adding an account to {name} from here isn't available yet. A login made here stays on {}.",
        on_machine("", true)
    )
}

/// The question over a login made in an agent's terminal.
pub(super) fn capture_title(runtime: &str) -> String {
    format!("Keep this {} login?", runtime_label(runtime))
}

/// What keeping a login made in an agent's terminal does.
pub(super) fn capture_body(runtime: &str, agent: &str) -> String {
    format!(
        "You just signed in to {} in {agent}'s terminal, with an account that isn't here \
         yet. Keep it and every agent can use it, with no second sign-in.",
        runtime_label(runtime)
    )
}

/// The machine the app runs on, as the machine column names it.
pub(super) fn this_machine() -> &'static str {
    if cfg!(target_os = "macos") {
        "This Mac"
    } else {
        "This machine"
    }
}

/// "this Mac" or a machine's name, inside a sentence.
pub(super) fn on_machine(name: &str, local: bool) -> String {
    if local {
        this_machine().to_lowercase().replace("mac", "Mac")
    } else {
        name.to_owned()
    }
}

/// A machine with no name, by the start of its ID.
pub(super) fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

/// The icon of a machine: a laptop for the one the app runs on.
pub(super) fn machine_icon(local: bool) -> &'static str {
    if local { "laptop" } else { "server" }
}

/// What the Agents tab says under an offline machine.
pub(super) fn offline_agents(name: &str) -> String {
    format!("{name} is offline. Its agents keep the accounts they started on.")
}

/// What the Agents tab says over an offline machine's agents as last read.
pub(super) fn offline_cached(name: &str) -> String {
    format!("{name} is offline. Its agents as last read; nothing can be changed until it is back.")
}

/// What Automatic means for a CLI's agents on the machine: "Automatic:
/// Personal Max, then Team Max".
pub(super) fn automatic_note(pool: &Pool, snapshot: &Snapshot) -> String {
    let (default, effective) = (
        pool.default_account_id.as_deref(),
        pool.effective_default_account_id.as_deref(),
    );
    match (default, effective) {
        (Some(default), Some(covering)) if covering != default => format!(
            "Automatic: {}, covering for {}",
            label(snapshot, covering),
            label(snapshot, default)
        ),
        (Some(id), _) | (None, Some(id)) => {
            let next = snapshot
                .account(id)
                .map(|account| &account.low_policy)
                .filter(|policy| policy.enabled)
                .and_then(|policy| policy.target_account_id.as_deref())
                .map(|next| format!(", then {}", label(snapshot, next)))
                .unwrap_or_default();
            format!("Automatic: {}{next}", label(snapshot, id))
        }
        (None, None) if pool.items.is_empty() => "no account signed in".into(),
        (None, None) => "no account in use yet".into(),
    }
}

/// How an agent's account control reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Cell {
    /// "Automatic", or the account it always uses.
    pub primary: String,
    /// Beside it: the account in use now, or "always".
    pub secondary: String,
    /// It always uses one account.
    pub pinned: bool,
    /// Under it: where it moves at its next start.
    pub moves: Option<String>,
}

/// The account whose allowance an agent draws on: the one it runs on, else,
/// stopped, the one it starts on next. None while that isn't known.
pub(super) fn quota_account(binding: &Binding) -> Option<&str> {
    match binding.binding {
        BindingKind::Managed => binding.effective_account_id.as_deref(),
        BindingKind::Stopped => binding.next_account_id.as_deref(),
        _ => None,
    }
}

/// The account control of an agent on the Agents tab.
pub(super) fn agent_cell(binding: &Binding, snapshot: &Snapshot) -> Cell {
    let (name, follows) = agent_account(binding, snapshot);
    let pinned = binding.pinned_account_id.as_deref();
    let moves = match &follows {
        Follows::NextStart(_) => Some(follows.words()),
        _ => None,
    };
    let (primary, secondary) = match (&follows, pinned) {
        (Follows::Host, _) => {
            let pool = snapshot
                .runtimes
                .iter()
                .find(|pool| pool.runtime == binding.runtime);
            let next = (binding.mode == "unsandboxed")
                .then(|| unmanaged_start(pool))
                .flatten();
            (
                UNMANAGED.to_owned(),
                next.map_or_else(|| follows.words(), str::to_owned),
            )
        }
        // Waiting to move: the account it runs on now; `moves` names the next.
        (Follows::NextStart(_), Some(_)) => (name, "now".to_owned()),
        (_, Some(id)) => (label(snapshot, id).to_owned(), "always".to_owned()),
        (Follows::Unverified(_), None) => ("Automatic".to_owned(), follows.words()),
        (_, None)
            if binding.binding == BindingKind::Stopped && binding.next_account_id.is_none() =>
        {
            ("Automatic".to_owned(), "no account to use".to_owned())
        }
        (_, None) => ("Automatic".to_owned(), format!("{name} now")),
    };
    Cell {
        primary,
        secondary,
        pinned: pinned.is_some(),
        moves,
    }
}

/// The note at the foot of an agent's account menu.
pub(super) fn pin_note(agent: &str) -> String {
    format!("A change applies from {agent}'s next start. Restart it to move now.")
}

/// What the machine column says under the machines.
pub(super) const MACHINES_FOOT: &str = "A login stays on the machine it was made on. To add one, sign in from Agent Interface \
     on that machine.";

/// What an offline machine's page says of it.
pub(super) const OFFLINE_BODY: &str = "Its accounts can't be read or changed until it is back. \
                                       Its agents keep the accounts they started on.";

/// How many accounts a machine keeps: "1 account", "3 accounts".
pub(super) fn accounts_count(n: usize) -> String {
    if n == 1 {
        "1 account".into()
    } else {
        format!("{n} accounts")
    }
}

/// When a machine was last heard from, in `now`'s time zone: the time
/// alone today, else the day. Nothing when not known.
pub(super) fn seen<Tz: chrono::TimeZone>(at: Option<&str>, now: &DateTime<Tz>) -> Option<String>
where
    Tz::Offset: std::fmt::Display,
{
    let at = DateTime::parse_from_rfc3339(at?)
        .ok()?
        .with_timezone(&now.timezone());
    Some(if at.date_naive() == now.date_naive() {
        at.format("%H:%M").to_string()
    } else {
        at.format("%a %-d %b").to_string()
    })
}

/// An offline machine's row in the machine column: "offline · seen 07:52".
pub(super) fn offline_row(seen: Option<&str>) -> String {
    seen.map_or_else(|| "offline".into(), |seen| format!("offline · seen {seen}"))
}

/// When an offline machine was last seen, and how many accounts it kept
/// then: "Last seen today at 07:52 · 3 accounts then".
pub(super) fn last_seen<Tz: chrono::TimeZone>(
    at: Option<&str>,
    now: &DateTime<Tz>,
    accounts: Option<usize>,
) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let when = at
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&now.timezone()))
        .map(|at| {
            let day = if at.date_naive() == now.date_naive() {
                "today".to_owned()
            } else {
                at.format("%a %-d %b").to_string()
            };
            format!("Last seen {day} at {}", at.format("%H:%M"))
        });
    let then = accounts.map(|n| format!("{} then", accounts_count(n)));
    [when, then]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Why a machine's accounts aren't shown: it answers, but can't report
/// them now. A title; a sentence adds its full stop.
pub(super) fn unreadable(name: &str) -> String {
    format!("{name}'s accounts can't be read now")
}
