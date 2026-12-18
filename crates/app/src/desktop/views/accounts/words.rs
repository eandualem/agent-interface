//! What the Accounts and Agents tabs say, worked out from the snapshot alone
//! so it can be checked without drawing.
use agent_interface_roster::profiles::{
    Error,
    runtime_accounts::{
        Account, Binding, BindingKind, CodeFormat, Failure, Group, NextAction, Phase, Pool, Quota,
        QuotaState, SignIn, SignInState, Snapshot, TransitionState, Trigger, Window,
    },
};
use chrono::{DateTime, Utc};
use std::borrow::Cow;

/// The CLIs in the order the tabs list them, whatever order Core sends.
const ORDER: [&str; 4] = ["antigravity", "claude", "codex", "opencode"];

/// With this much left or less in a window just read, an account reads as
/// running low: the line Core counts accounts needing attention by.
pub(super) const LOW_LEFT: f64 = 10.0;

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
            // By its own level: the row's tag says the account waits.
            low: pct <= LOW_LEFT,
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
            low: pct <= LOW_LEFT,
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
    state_tag(quota).is_some()
}

pub(super) fn parse(at: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// When the session's window resets, from `now`: "resets in 1 h 40 min",
/// or nothing when not known or already past.
pub(super) fn session_reset(quota: &Quota, now: DateTime<Utc>) -> String {
    reset_in(quota.session_resets_at.as_deref(), now)
}

fn reset_in(at: Option<&str>, now: DateTime<Utc>) -> String {
    let Some(at) = at.and_then(parse) else {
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

/// One window of an allowance, as its tile shows it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Tile {
    pub label: String,
    pub left: Left,
    pub reset: String,
}

/// The windows a provider reports together, under its name for them.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Tiles {
    pub label: Option<String>,
    pub tiles: Vec<Tile>,
}

/// Every window Core reports of an account, group by group; none from a
/// Core that sends the week and the session alone.
pub(super) fn groups(quota: &Quota, now: DateTime<Utc>) -> Option<Vec<Tiles>> {
    let groups = quota.groups.as_ref()?;
    let tile = |window: &Window| {
        let label = match &*period(window) {
            named @ ("session" | "week" | "month") => format!("This {named}"),
            other => other.to_owned(),
        };
        // Switched off by the provider for this account: nothing in it
        // counts, whatever figure came with it.
        let left = if window.disabled && quota.state != QuotaState::SignedOut {
            Left {
                text: "Switched off".into(),
                fraction: None,
                low: false,
            }
        } else {
            left(quota, window.left())
        };
        let reset = match window.minutes {
            Some(minutes) if minutes < 1440 => reset_in(window.resets_at.as_deref(), now),
            _ => reset_at(window.resets_at.as_deref())
                .map_or_else(String::new, |at| format!("resets {at}")),
        };
        Tile { label, left, reset }
    };
    Some(
        groups
            .iter()
            .filter(|group| !group.windows.is_empty())
            .map(|group| Tiles {
                label: group.label.clone(),
                tiles: group.windows.iter().map(tile).collect(),
            })
            .collect(),
    )
}

/// What a window is called by its length: "week", "14 days", "90 minutes".
fn period(window: &Window) -> Cow<'_, str> {
    let count = |n: u32, unit: &str| {
        if n == 1 {
            format!("1 {unit}")
        } else {
            format!("{n} {unit}s")
        }
    };
    match (window.id.as_str(), window.minutes) {
        (id @ ("session" | "week" | "month"), _) => id.into(),
        (_, Some(minutes)) if minutes >= 1440 && minutes % 1440 == 0 => {
            count(minutes / 1440, "day").into()
        }
        (_, Some(minutes)) if minutes >= 60 && minutes % 60 == 0 => {
            count(minutes / 60, "hour").into()
        }
        (_, Some(minutes)) => count(minutes, "minute").into(),
        (id, None) => id.into(),
    }
}

/// The one window an account's row, its tag and a pane's badge all read,
/// so a warning never stands beside another window's figure.
pub(super) struct Tight<'a> {
    /// That window as the week's fields, with one more of its group as
    /// the session's: `beside` names it.
    pub quota: Cow<'a, Quota>,
    /// What the session's fields hold: the group's session, or its week
    /// when the session itself is the window read.
    pub beside: &'static str,
    /// The provider's name for the window's group, when it has one.
    pub group: Option<&'a str>,
    /// What the window is called: "week", "session", "14 days".
    pub period: Cow<'a, str>,
    /// Under a day long, so its reset is said from now.
    short: bool,
}

impl Tight<'_> {
    /// "this week", or the window's length when it has no such name.
    pub(super) fn this(&self) -> String {
        match &*self.period {
            named @ ("session" | "week" | "month") => format!("this {named}"),
            other => format!("of {other}"),
        }
    }
}

/// The window an account is read by: the open window with the least left
/// once it is low or the provider has stopped work, since that is what
/// the warning is about, and of spent windows the one whose reset frees
/// the account first; otherwise the account's own week, or its longest
/// open window without one. A window the provider has switched off is
/// never read: nothing in it counts. A Core that sends the week and the
/// session alone is read the same way, as one group of the two.
pub(super) fn tightest(quota: &Quota) -> Tight<'_> {
    fn own(quota: Cow<'_, Quota>) -> Tight<'_> {
        Tight {
            quota,
            beside: "session",
            group: None,
            period: "week".into(),
            short: false,
        }
    }
    let alone;
    let groups = match &quota.groups {
        Some(groups) => groups.as_slice(),
        None => {
            alone = [Group {
                windows: vec![
                    Window {
                        id: "session".into(),
                        used_pct: quota.session_used_pct,
                        resets_at: quota.session_resets_at.clone(),
                        ..Window::default()
                    },
                    Window {
                        id: "week".into(),
                        minutes: Some(10080),
                        used_pct: quota.week_used_pct,
                        resets_at: quota.week_resets_at.clone(),
                        ..Window::default()
                    },
                ],
                ..Group::default()
            }];
            alone.as_slice()
        }
    };
    let open = |window: &&Window| !window.disabled && window.used_pct.is_some();
    let left = |window: &Window| window.left().unwrap_or(100.0);
    let worst = groups
        .iter()
        .enumerate()
        .flat_map(|(at, group)| group.windows.iter().filter(open).map(move |w| (at, w)))
        // The first of equals: the account's own group wins a tie.
        .min_by(|a, b| left(a.1).total_cmp(&left(b.1)))
        .filter(|(_, window)| {
            quota.state == QuotaState::Limited || (quota.fresh && left(window) <= LOW_LEFT)
        });
    // Waiting for a reset: a group works again when the last of its spent
    // windows resets, and the account when the first such group does.
    let freed = || {
        let reset = |window: &Window| window.resets_at.as_deref().and_then(parse);
        groups
            .iter()
            .enumerate()
            .filter_map(|(at, group)| {
                let spent = || group.windows.iter().filter(open).filter(|w| left(w) <= 0.0);
                // One spent window with no reset known may hold the group
                // past the others, so the group's time isn't known either.
                let known = spent().all(|w| reset(w).is_some());
                spent()
                    .max_by_key(|w| reset(w))
                    .filter(|_| known)
                    .map(|w| (at, w))
            })
            .min_by_key(|(_, window)| reset(window))
    };
    let freed = (quota.state == QuotaState::Limited).then(freed).flatten();
    // Limited with no group's freeing time known: a spent window's own
    // reset isn't shown as when the account works again.
    let unproven = quota.state == QuotaState::Limited && freed.is_none();
    let worst = freed.or(worst);
    let usual = || {
        let (at, group) = groups
            .iter()
            .enumerate()
            .find(|(_, group)| group.windows.iter().any(|window| open(&window)))?;
        let windows = || group.windows.iter().filter(open);
        let window = windows()
            .find(|window| window.id == "week")
            .or_else(|| windows().max_by_key(|window| window.minutes))?;
        Some((at, window))
    };
    let Some((at, window)) = worst.or_else(usual) else {
        // No window with a figure: a week or a session alone keeps its reset.
        if quota.groups.is_none() && !unproven {
            return own(Cow::Borrowed(quota));
        }
        let mut read = quota.clone();
        (read.week_used_pct, read.week_resets_at) = (None, None);
        (read.session_used_pct, read.session_resets_at) = (None, None);
        return own(Cow::Owned(read));
    };
    let mut read = quota.clone();
    read.week_used_pct = window.used_pct;
    read.week_resets_at = window.resets_at.clone().filter(|_| !unproven);
    let beside = if window.id == "session" {
        "week"
    } else {
        "session"
    };
    let other = groups[at]
        .windows
        .iter()
        .filter(open)
        .find(|other| other.id == beside);
    read.session_used_pct = other.and_then(|other| other.used_pct);
    read.session_resets_at = other.and_then(|other| other.resets_at.clone());
    Tight {
        quota: Cow::Owned(read),
        beside,
        group: quota
            .groups
            .as_ref()
            .and_then(|groups| groups[at].label.as_deref()),
        period: period(window).into_owned().into(),
        short: window.minutes.is_some_and(|minutes| minutes < 1440) || window.id == "session",
    }
}

/// Every window the provider reports is switched off for the account:
/// there is no figure to read, which is not the provider reporting none.
fn all_off(quota: &Quota) -> bool {
    quota.groups.as_ref().is_some_and(|groups| {
        let mut windows = groups.iter().flat_map(|group| &group.windows).peekable();
        windows.peek().is_some() && windows.all(|window| window.disabled)
    })
}

/// Why the provider gave no reading, from Core's reason code; nothing
/// when Core gives none.
pub(super) fn unavailable(account: &Account) -> Option<String> {
    let cli = runtime_label(&account.runtime);
    Some(match account.quota.unavailable_reason.as_deref()? {
        // The tag and the callout say it.
        "signed_out" if account.quota.state == QuotaState::SignedOut => return None,
        "signed_out" => {
            format!("This account is signed out of {cli}, so what is left can’t be read.")
        }
        "provider_unsupported" => format!("{cli} doesn’t say what is left on this account."),
        "rate_limited" => match reset_at(account.quota.next_check_after.as_deref()) {
            Some(at) => format!("{cli} was asked too often. It is asked again after {at}."),
            None => format!("{cli} was asked too often. It will be asked again later."),
        },
        "cli_missing" => format!("{cli} isn’t installed there, so what is left can’t be read."),
        "unsupported_version" => {
            format!("The {cli} there is too old to say what is left.")
        }
        // Core waits before it asks again; when it then does is its call.
        _ => match reset_at(account.quota.next_check_after.as_deref()) {
            Some(at) => format!(
                "{cli} didn’t answer when asked what is left. It isn’t asked again before {at}."
            ),
            None => format!("{cli} didn’t answer when asked what is left."),
        },
    })
}

/// The quiet line under an account's windows: a read under way or failed,
/// then when a reading that is no longer fresh was taken. `reported` says
/// a window is drawn; with none, the line in their place says why.
pub(super) fn under(account: &Account, reported: bool) -> Option<String> {
    let quota = &account.quota;
    if quota.state == QuotaState::SignedOut {
        return Some("Nothing can be read while it is signed out.".into());
    }
    let checked = quota
        .observed_at
        .as_deref()
        .filter(|_| !quota.fresh)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| {
            format!(
                "Last checked {}.",
                at.with_timezone(&Utc).format("%a %-d %b, %H:%M UTC")
            )
        })
        // Figures no longer fresh are said to be, with or without a time.
        .or_else(|| (!quota.fresh && reported).then(|| "What is shown is the last known.".into()));
    let lead = if quota.checking {
        // What is drawn meanwhile is the reading before it.
        Some("Checking what is left…".to_owned())
    } else if let Some(why) = unavailable(account).filter(|_| reported) {
        Some(why)
    } else if quota.groups.is_none() && week_only_reported(quota) {
        return Some("Only weekly data is reported.".into());
    } else {
        None
    };
    match (lead, checked) {
        (Some(lead), Some(checked)) => Some(format!("{lead} {checked}")),
        (lead, checked) => lead.or(checked),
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

/// A temporary substitute never inherits the default badge.
fn role(account: &Account, pool: &Pool, snapshot: &Snapshot) -> Option<&'static str> {
    let default = pool.default_account_id.as_deref()?;
    if default == account.id {
        return Some("Default");
    }
    if pool.effective_default_account_id.as_deref() == Some(&account.id) {
        return Some("Covering");
    }
    let policy = &snapshot.account(default)?.low_policy;
    (policy.enabled && policy.target_account_id.as_deref() == Some(&account.id)).then_some("Next")
}

/// Where an account stands, when the person should know: "Signed out",
/// "Waiting for reset" or "Low".
pub(super) fn state_tag(quota: &Quota) -> Option<&'static str> {
    match quota.state {
        QuotaState::SignedOut => Some("Signed out"),
        QuotaState::Limited => Some("Waiting for reset"),
        _ => {
            // The window the row reads, or its session.
            let read = tightest(quota).quota;
            (week_left(&read).low || session_left(&read).low).then_some("Low")
        }
    }
}

/// Keep the default visible even when its quota needs attention.
pub(super) fn row_tag(
    account: &Account,
    pool: &Pool,
    snapshot: &Snapshot,
) -> Option<(&'static str, bool)> {
    let role = role(account, pool, snapshot);
    let state = state_tag(&account.quota);
    if role == Some("Default") {
        return Some(("Default", state.is_some()));
    }
    state
        .map(|state| (state, true))
        .or_else(|| role.map(|tag| (tag, false)))
}

pub(super) fn role_long(account: &Account, pool: &Pool, snapshot: &Snapshot) -> Option<String> {
    let role = role(account, pool, snapshot);
    if role != Some("Default") && !account.covering_for.is_empty() {
        let names: Vec<_> = account
            .covering_for
            .iter()
            .map(|id| label(snapshot, id))
            .collect();
        return Some(format!("Covering for {}", names.join(", ")));
    }
    role.map(|role| format!("{role} for {}", runtime_label(&account.runtime)))
}

/// Core asked the provider and got no reading, which is not the provider
/// having none to give.
fn failed(quota: &Quota) -> bool {
    !matches!(
        quota.unavailable_reason.as_deref(),
        None | Some("provider_unsupported")
    )
}

/// The provider has no reading to give, so none is still to come.
fn unreported(quota: &Quota) -> bool {
    quota.unavailable_reason.as_deref() == Some("provider_unsupported")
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
    if let Some(why) = unavailable(account) {
        why
    } else if account.quota.observed_at.is_none() {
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
/// "Not reported". Nothing while signed out, where the tag says it.
pub(super) fn row_figure(quota: &Quota) -> String {
    if quota.state == QuotaState::SignedOut {
        return String::new();
    }
    let read = tightest(quota);
    let quota = &*read.quota;
    if !has_week(quota) && !has_session(quota) {
        return if all_off(quota) {
            "Switched off".into()
        } else if failed(quota) {
            "Not read".into()
        } else if quota.observed_at.is_none() && !unreported(quota) {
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
    let read = tightest(&account.quota);
    let (quota, group, period) = (&*read.quota, read.group, &*read.period);
    let plain = |text: String| Caption {
        text,
        session: None,
        session_low: false,
    };
    if quota.state == QuotaState::SignedOut {
        return plain("login ended".into());
    }
    if !has_week(quota) && !has_session(quota) {
        return plain(if account.quota.checking {
            "checking what is left…".into()
        } else if all_off(quota) {
            "no limit in force".into()
        } else if quota.unavailable_reason.as_deref() == Some("signed_out") {
            "signed out".into()
        } else if failed(&account.quota) {
            "couldn’t be read".into()
        } else if quota.observed_at.is_none() && !unreported(&account.quota) {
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
        let soon = reset_in(quota.week_resets_at.as_deref(), now);
        if read.short && !soon.is_empty() {
            format!("{period} {soon}")
        } else if quota.state == QuotaState::Limited {
            format!("{period} resets {}", at.format("%a %-d %b, %H:%M UTC"))
        } else {
            format!("{period} resets {}", at.format("%a %-d %b"))
        }
    } else if quota.week_left().is_some() {
        read.this().trim_start_matches("of ").to_owned()
    } else {
        String::new()
    };
    // Last known, the week's words say so once.
    let left = session_left(quota);
    let (session, session_low) = match (left.fraction, quota.session_left()) {
        (Some(_), Some(pct)) if !quota.fresh && quota.state != QuotaState::Limited => (
            Some(format!("{} {}% left", read.beside, pct.round() as i64)),
            false,
        ),
        (Some(_), _) => (
            Some(format!("{} {}", read.beside, left.text.to_lowercase())),
            left.low,
        ),
        _ => (None, false),
    };
    // Whose windows these are, when not the account's own.
    let text = match group {
        Some(group) if text.is_empty() => group.to_owned(),
        Some(group) => format!("{group} · {text}"),
        None => text,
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
    can_add: bool,
) -> (String, String) {
    let on = on_machine(machine, local);
    let title = format!("Its login on {on} has ended");
    let body = if renewable {
        format!("Sign in again from here; the login is saved on {on}.")
    } else if can_add {
        format!(
            "Add a replacement {} account on {on}, then switch default or assigned agents to it.",
            runtime_label(&account.runtime)
        )
    } else {
        format!(
            "Sign in to {} again on {on} to use it.",
            runtime_label(&account.runtime)
        )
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

/// An agent's mode, for its row: the one it starts in, after the one its
/// running session keeps while a change waits for its restart. A change
/// that waits with no running mode named is said as that, not as the mode
/// set being the one that runs.
pub(super) fn agent_mode(binding: &Binding) -> String {
    match binding.live_mode.as_deref() {
        Some(live) if binding.mode_pending_until_restart && live != binding.mode => {
            format!("{live} now, {} from next start", binding.mode)
        }
        None if binding.mode_pending_until_restart => {
            format!("running mode not known, {} from next start", binding.mode)
        }
        _ => binding.mode.clone(),
    }
}

/// The agent's share this week of the account it is verified running on,
/// if measured. Core counts each mode it ran in apart, so an agent whose
/// mode changed in the week has a share for each: they are summed, and one
/// that can't be told leaves the whole unknown.
pub(super) fn agent_share(binding: &Binding, snapshot: &Snapshot) -> Option<f64> {
    let account = snapshot.account(binding.effective_account_id.as_deref()?)?;
    let mut shares = account
        .usage_by_agent
        .iter()
        .filter(|share| share.registration_id == binding.registration_id)
        .map(|share| share.share_pct)
        .peekable();
    shares.peek()?;
    shares.sum()
}

/// Why a CLI's accounts are limited on a machine, from Core's reason code
/// and what it read of the CLI there. On another machine with no such
/// reason, why an account can't be added from here; nothing when Core
/// gives neither. `name` is the machine as the person knows it.
pub(super) fn pool_reason(pool: &Pool, name: &str, local: bool) -> Option<String> {
    let caps = &pool.capabilities;
    let code = caps.reason.as_deref().or_else(|| {
        caps.remote_sign_in_reason
            .as_deref()
            .filter(|_| !local && !pool.can_sign_in(false))
    })?;
    Some(reason_words(code, pool, &on_machine(name, local)))
}

/// Why an agent in `mode` can't start on an account Core keeps: the modes
/// its CLI can on that machine, else Core's reason, else the CLI and the
/// machine alone. Nothing when it can.
pub(super) fn mode_reason(pool: &Pool, mode: &str, name: &str, local: bool) -> Option<String> {
    let caps = &pool.capabilities;
    if caps.managed && caps.managed_modes.iter().any(|m| m == mode) {
        return None;
    }
    let (cli, on) = (runtime_label(&pool.runtime), on_machine(name, local));
    Some(if caps.managed && !caps.managed_modes.is_empty() {
        let modes = caps.managed_modes.join(" or ");
        format!("{cli} starts with a managed account on {on} only when {modes}.")
    } else if let Some(code) = caps.reason.as_deref() {
        reason_words(code, pool, &on)
    } else {
        reason_words("runtime_unsupported", pool, &on)
    })
}

/// Why an account of a CLI can't be added from the app on a machine: on
/// another machine, Core's reason for that alone.
pub(super) fn sign_in_reason(pool: &Pool, name: &str, local: bool) -> Option<String> {
    let caps = &pool.capabilities;
    let code = if local {
        caps.reason.as_deref()
    } else {
        caps.remote_sign_in_reason.as_deref()
    }?;
    Some(reason_words(code, pool, &on_machine(name, local)))
}

/// What the Add dialog says of a CLI it can't sign in to on a machine:
/// Core's reason, or the CLI and the machine alone when a Core too old to
/// give one is asked.
pub(super) fn sign_in_blocked(pool: &Pool, name: &str, local: bool) -> String {
    sign_in_reason(pool, name, local)
        .unwrap_or_else(|| no_sign_in(Some(&pool.runtime), name, local))
}

/// An account of `runtime`, or of any CLI, can't be added on a machine,
/// and Core gives no reason.
pub(super) fn no_sign_in(runtime: Option<&str>, name: &str, local: bool) -> String {
    let what = runtime.map_or_else(
        || "Accounts".to_owned(),
        |runtime| format!("{} accounts", runtime_label(runtime)),
    );
    if local {
        format!("{what} can’t be added from the app yet.")
    } else {
        format!("{what} can’t be added on {name} from another machine.")
    }
}

fn reason_words(code: &str, pool: &Pool, on: &str) -> String {
    let cli = runtime_label(&pool.runtime);
    let caps = &pool.capabilities;
    match code {
        "not_installed" => format!("{cli} isn’t installed on {on}."),
        "unsupported_version" => match (
            caps.installed_version.as_deref(),
            caps.minimum_version.as_deref(),
        ) {
            (Some(installed), Some(minimum)) => format!(
                "{cli} {installed} is installed on {on}. Managed accounts need {minimum} or later."
            ),
            (None, Some(minimum)) => {
                format!("The {cli} on {on} is too old. Managed accounts need {minimum} or later.")
            }
            _ => format!("The {cli} on {on} is too old for managed accounts."),
        },
        "platform_unsupported" => format!("{cli} accounts aren’t supported on {on} yet."),
        "confinement_unavailable" => format!(
            "{cli} accounts can’t be added on {on} because sandboxing isn’t available there."
        ),
        "peer_too_old" => format!(
            "Agent Interface Core on {on} is too old to add {cli} accounts from another machine."
        ),
        "remote_sign_in_unsupported" => {
            format!(
                "{cli} accounts can’t be added from another machine yet. Sign in on {on} itself."
            )
        }
        "runtime_unsupported" => format!("{cli} can’t launch with a managed account on {on}."),
        "file_store_required" => {
            format!("{cli} needs file storage for managed accounts on {on}.")
        }
        "account_switch_unavailable" => {
            format!("{cli} on {on} keeps using the account it started with.")
        }
        _ => format!("Some account features are unavailable for {cli} on {on}."),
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
        "{name} is the {runtime} default on {on}. Agents following the default use it at their next start."
    )
}

/// What the Agents tab says over its table, from what each listed machine
/// last answered, none for one that never did. That both modes share
/// accounts is said only when every machine answered and every CLI with
/// agents starts with a managed account in both; otherwise each agent's mode
/// line says what holds for it.
pub(super) fn agents_lead<'a>(
    snapshots: impl IntoIterator<Item = Option<&'a Snapshot>>,
    several: bool,
) -> String {
    let mut answered = false;
    let shared = snapshots.into_iter().all(|snapshot| {
        let Some(snapshot) = snapshot else {
            return false;
        };
        answered = true;
        snapshot
            .runtimes
            .iter()
            .filter(|pool| {
                snapshot
                    .agents
                    .iter()
                    .any(|agent| agent.runtime == pool.runtime)
            })
            .all(|pool| {
                let caps = &pool.capabilities;
                caps.managed
                    && ["sandboxed", "unsandboxed"]
                        .iter()
                        .all(|mode| caps.managed_modes.iter().any(|m| m == mode))
            })
    });
    let modes = match (shared && answered, several) {
        (false, _) => "",
        (true, false) => "Both modes use the same accounts. ",
        (true, true) => "On each machine, both modes use the same accounts. ",
    };
    format!(
        "{modes}Choose a name to keep it fixed, or Use default to reset. Changes apply at the next start."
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
        this_machine().replacen("This", "this", 1)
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

/// The saved default and any temporary substitute.
pub(super) fn default_note(pool: &Pool, snapshot: &Snapshot) -> String {
    let (default, effective) = (
        pool.default_account_id.as_deref(),
        pool.effective_default_account_id.as_deref(),
    );
    match (default, effective) {
        (Some(default), Some(covering)) if covering != default => format!(
            "Default · {} (covered by {})",
            label(snapshot, default),
            label(snapshot, covering)
        ),
        (Some(id), _) => {
            let next = snapshot
                .account(id)
                .map(|account| &account.low_policy)
                .filter(|policy| policy.enabled)
                .and_then(|policy| policy.target_account_id.as_deref())
                .map(|next| format!(" · If low, {}", label(snapshot, next)))
                .unwrap_or_default();
            format!("Default · {}{next}", label(snapshot, id))
        }
        (None, _) if pool.items.is_empty() => "No managed accounts".into(),
        (None, _) => "No default set".into(),
    }
}

/// How an agent's account control reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Cell {
    /// Saved policy, independent of the current session.
    pub primary: String,
    /// The default name or an explicit assignment marker.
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
    let pool = snapshot
        .runtimes
        .iter()
        .find(|pool| pool.runtime == binding.runtime);
    let pinned = binding.pinned_account_id.as_deref();
    let next = binding.next_account_id.as_deref();
    let default = pool.and_then(|pool| pool.default_account_id.as_deref());
    let (primary, secondary) = if let Some(id) = pinned {
        (label(snapshot, id).to_owned(), "Fixed".to_owned())
    } else if let Some(id) = default {
        ("Use default".to_owned(), label(snapshot, id).to_owned())
    } else {
        let hint = if binding.mode == "unsandboxed" {
            unmanaged_start(pool)
        } else {
            None
        };
        (
            "No default".to_owned(),
            hint.unwrap_or("No managed account selected").to_owned(),
        )
    };
    let running = binding.effective_account_id.as_deref();
    let target = next.map_or("No managed account", |id| label(snapshot, id));
    let moves = match binding.binding {
        BindingKind::Stopped => Some(format!("Stopped · Next start · {target}")),
        BindingKind::Host => Some(format!("Running · {UNMANAGED} · Next start · {target}")),
        BindingKind::Managed if running.is_some() => {
            (running != next || next != pinned.or(default)).then(|| {
                let now = running.map_or("Unknown", |id| label(snapshot, id));
                format!("Running · {now} · Next start · {target}")
            })
        }
        _ => Some(format!("Current account unknown · Next start · {target}")),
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
    format!(
        "A named account stays fixed. Choose Use default to reset. Changes apply at {agent}'s next start."
    )
}

/// What the machine column says under the machines.
pub(super) const MACHINES_FOOT: &str =
    "A login stays on the machine you choose. Available sign-in options depend on that machine.";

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
