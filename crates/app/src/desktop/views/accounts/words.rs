//! What the Accounts and Agents tabs say, worked out from the snapshot alone
//! so it can be checked without drawing.
use agent_interface_roster::profiles::{
    Error,
    runtime_accounts::{Account, Binding, Failure, Pool, Quota, QuotaState, Snapshot, Trigger},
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

fn left(state: QuotaState, left: Option<f64>) -> Left {
    match (state, left) {
        (QuotaState::SignedOut, _) => Left {
            text: "Signed out".into(),
            fraction: None,
            low: true,
        },
        (QuotaState::Limited, _) => Left {
            text: "Used up".into(),
            fraction: Some(0.0),
            low: true,
        },
        // Never 0%: an unknown figure is said to be unknown.
        (_, None) | (QuotaState::Unknown, _) => Left {
            text: "Not known yet".into(),
            fraction: None,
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
    left(quota.state, quota.week_left())
}

/// What is left this session.
pub(super) fn session_left(quota: &Quota) -> Left {
    left(quota.state, quota.session_left())
}

/// Whether the account needs the owner: signed out, used up or low.
pub(super) fn needs_attention(quota: &Quota) -> bool {
    week_left(quota).low || session_left(quota).low
}

fn parse(at: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// When the session's window resets, from `now`: "resets in 1 h 40 min",
/// or "not started" before its first use.
pub(super) fn session_reset(quota: &Quota, now: DateTime<Utc>) -> String {
    let Some(at) = quota.session_resets_at.as_deref().and_then(parse) else {
        return if quota.session_used_pct.is_some() {
            String::new()
        } else {
            "not started".into()
        };
    };
    let minutes = (at - now).num_minutes().max(0);
    match (minutes / 60, minutes % 60) {
        (0, 0) => "resets now".into(),
        (0, m) => format!("resets in {m} min"),
        (h, 0) if h < 24 => format!("resets in {h} h"),
        (h, m) if h < 24 => format!("resets in {h} h {m} min"),
        _ => format!("resets {}", at.format("%a %-d %b, %H:%M UTC")),
    }
}

/// When the week resets: "resets Wed 16 Dec, 16:00 UTC", or "starts with
/// its first use" for an account not yet used.
pub(super) fn week_reset(quota: &Quota) -> String {
    match quota.week_resets_at.as_deref().and_then(parse) {
        Some(at) => format!("resets {}", at.format("%a %-d %b, %H:%M UTC")),
        None if quota.week_used_pct.is_none() => "starts with its first use".into(),
        None => String::new(),
    }
}

/// The short tag on an account's row.
pub(super) fn tag(account: &Account) -> Option<&'static str> {
    if !account.covering_for.is_empty() {
        Some("Covering")
    } else if account.is_default {
        Some("Default")
    } else {
        None
    }
}

/// The tag beside the shown account's name: "Default for Claude Code" or
/// "Covering for Personal Max".
pub(super) fn tag_long(account: &Account, snapshot: &Snapshot) -> Option<String> {
    if !account.covering_for.is_empty() {
        let names: Vec<&str> = account
            .covering_for
            .iter()
            .map(|id| label(snapshot, id))
            .collect();
        Some(format!("Covering for {}", names.join(", ")))
    } else if account.is_default {
        Some(format!("Default for {}", runtime_label(&account.runtime)))
    } else {
        None
    }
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
    let others = snapshot
        .runtimes
        .iter()
        .find(|pool| pool.runtime == account.runtime)
        .map_or(0, |pool| {
            pool.items.iter().filter(|a| a.id != account.id).count()
        });
    let target = policy.target_account_id.as_deref();
    let Some(target) = target.filter(|_| policy.available && others > 0) else {
        let meta = if others == 0 {
            format!(
                "Add a second {cli} account and they restart on it instead of waiting for the reset."
            )
        } else {
            policy
                .reason
                .clone()
                .unwrap_or_else(|| "They can't restart on another account yet.".into())
        };
        return Policy {
            title: "Its agents stop when it runs out".into(),
            meta,
            switch: None,
        };
    };
    let name = label(snapshot, target);
    let restart = "A CLI session cannot change accounts, so it is a restart, not a resume.";
    let title = match policy.trigger_mode {
        Some(Trigger::OnLimit) => format!("When it runs out, they restart on {name}"),
        _ => format!("Restart its agents on {name}"),
    };
    let meta = if let Some(at) = policy
        .last_fired_at
        .as_deref()
        .and_then(parse)
        .filter(|_| policy.enabled)
    {
        let when = if at.date_naive() == now.date_naive() {
            format!("today at {}", at.format("%H:%M"))
        } else {
            format!("on {}", at.format("%a %-d %b at %H:%M"))
        };
        format!("Done {when}. Its agents stay on {name} until it resets.")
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

/// Where the login is kept, for the shown account's footer.
pub(super) fn kept_on(snapshot: &Snapshot, local: bool) -> String {
    match (local, snapshot.machine_name.as_deref()) {
        (true, _) if cfg!(target_os = "macos") => "The login is kept on this Mac only.".into(),
        (true, _) | (false, None) => "The login is kept on this machine only.".into(),
        (false, Some(name)) => format!("The login is kept on {name} only."),
    }
}

/// How an agent's account cell reads beside the account's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Follows {
    /// It follows the CLI's default.
    Default,
    /// It follows a default another account is covering for.
    Covering,
    /// It always starts on its own account.
    Own,
    /// A change waits for its next start.
    NextStart,
}

impl Follows {
    pub(super) fn words(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Covering => "covering",
            Self::Own => "its own",
            Self::NextStart => "at next start",
        }
    }
}

/// The account an agent starts on next and how it chose it.
pub(super) fn agent_account<'a>(binding: &Binding, snapshot: &'a Snapshot) -> (&'a str, Follows) {
    let name = binding
        .next_account_id
        .as_deref()
        .and_then(|id| snapshot.account(id))
        .map_or("No account", |account| account.label.as_str());
    let follows = if binding.pending_until_restart {
        Follows::NextStart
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

/// The agent's share of its running account's use this week, if measured.
pub(super) fn agent_share(binding: &Binding, snapshot: &Snapshot) -> Option<f64> {
    let account = binding
        .effective_account_id
        .as_deref()
        .or(binding.next_account_id.as_deref())
        .and_then(|id| snapshot.account(id))?;
    account
        .usage_by_agent
        .iter()
        .find(|share| share.registration_id == binding.registration_id)
        .and_then(|share| share.share_pct)
}

/// The note beside a CLI's heading on the Agents tab: "default: Personal Max".
pub(super) fn default_note(pool: &Pool, snapshot: &Snapshot) -> String {
    match pool
        .effective_default_account_id
        .as_deref()
        .or(pool.default_account_id.as_deref())
    {
        Some(id) => format!("default: {}", label(snapshot, id)),
        None => "no default yet".into(),
    }
}

/// The first letter of an agent's name, for its mark.
pub(super) fn initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".into(), |c| c.to_uppercase().collect())
}

/// What the pane says when a read fails, over the accounts still drawn.
pub(super) fn failure(error: &Error) -> String {
    match error {
        Error::Unsupported | Error::Refused(404) => {
            "This Agent Interface Core doesn't keep accounts yet.".into()
        }
        Error::Refused(503) => "This machine's accounts can't be read now.".into(),
        Error::Unavailable => {
            "Agent Interface Core is not answering. Showing the last accounts read.".into()
        }
        _ => format!(
            "{} Showing the last accounts read.",
            agent_interface_roster::views::UNAVAILABLE
        ),
    }
}

/// What the pane says for a change Core did not make.
pub(super) fn refusal(failure: Failure) -> String {
    match failure {
        Failure::Refused(refused) => refused.message,
        Failure::Connection(Error::Unavailable) => {
            "Whether that change was made isn't known yet. Showing what Agent Interface Core \
             holds now."
                .into()
        }
        Failure::Connection(_) => "Agent Interface Core didn't make that change.".into(),
    }
}
