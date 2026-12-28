//! What the Accounts and Agents tabs say, worked out from the snapshot alone
//! so it can be checked without drawing.
use agent_interface_roster::profiles::{
    Error,
    runtime_accounts::{
        Account, AgentStrategy, Alert, AlertKind, Binding, BindingKind, CliStrategy, CodeFormat,
        Failure, Group, HandoffState, Migration, MigrationAction, MigrationState,
        NextAccountSource, NextAction, Origin, Outcome, Pool, Quota, QuotaState, SaveSkipped,
        Share, SignIn, SignInSession, SignInState, Snapshot, Strategy, StrategyOrigin, Target,
        Trigger, Unavailable, Window,
    },
};
use chrono::{DateTime, Utc};
use std::borrow::Cow;

/// The CLIs in the order the tabs list them, whatever order Core sends.
const ORDER: [&str; 4] = ["antigravity", "claude", "codex", "opencode"];

/// With this much left or less in a window just read, an account reads as
/// running low: the line Core counts accounts needing attention by.
pub(super) const LOW_LEFT: f64 = 10.0;

/// The ID of the quota group that is the account's own, over every model.
const OWN_GROUP: &str = "default";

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
pub(in crate::desktop::views) fn runtime_label(runtime: &str) -> &str {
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

/// The session and week of the group an account is read by, with what is
/// left of each and when it resets; a window switched off is left out.
pub(super) fn windows(quota: &Quota) -> Vec<(&'static str, Left, Option<&str>)> {
    let Some(groups) = &quota.groups else {
        return vec![
            (
                "Session",
                session_left(quota),
                quota.session_resets_at.as_deref(),
            ),
            ("Week", week_left(quota), quota.week_resets_at.as_deref()),
        ];
    };
    let Some(at) = tightest(quota).at else {
        return Vec::new();
    };
    [("Session", "session"), ("Week", "week")]
        .into_iter()
        .filter_map(|(name, id)| {
            let window = groups[at]
                .windows
                .iter()
                .find(|window| window.id == id && !window.disabled)?;
            Some((
                name,
                left(quota, window.left()),
                window.resets_at.as_deref(),
            ))
        })
        .collect()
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
    /// The provider's name for the window's group, when it has one.
    pub group: Option<&'a str>,
    /// That group's place among the reported ones; none when no window
    /// with a figure was read.
    at: Option<usize>,
    /// What the window is called: "week", "session", "14 days".
    pub period: Cow<'a, str>,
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

/// The groups an account as a whole is judged by. Its own allowance
/// covers every model, so it alone counts where the provider reports one:
/// a model's separate limit, used up, leaves the other models working.
/// Without one every group is some models' limit, and the account works
/// while any of them does: the first not low is read, or the one with the
/// most left. Once the provider has stopped work, all of them count.
fn counted(quota: &Quota, groups: &[Group]) -> Vec<usize> {
    let known: Vec<(usize, f64)> = groups
        .iter()
        .enumerate()
        .filter_map(|(at, group)| Some((at, least(group)?.1)))
        .collect();
    if let Some((own, _)) = known.iter().find(|(at, _)| groups[*at].id == OWN_GROUP) {
        return vec![*own];
    }
    if quota.state == QuotaState::Limited {
        return known.into_iter().map(|(at, _)| at).collect();
    }
    // Its own allowance without a figure yet: no model's limit stands in.
    if groups
        .iter()
        .any(|group| group.id == OWN_GROUP && group.windows.iter().any(|w| !w.disabled))
    {
        return Vec::new();
    }
    known
        .iter()
        .find(|(_, left)| !quota.fresh || *left > LOW_LEFT)
        // The first of equals.
        .or_else(|| known.iter().rev().max_by(|a, b| a.1.total_cmp(&b.1)))
        .map(|(at, _)| *at)
        .into_iter()
        .collect()
}

/// The group's window in force with the least left, and how much that is.
fn least(group: &Group) -> Option<(&Window, f64)> {
    group
        .windows
        .iter()
        .filter(|window| !window.disabled)
        .filter_map(|window| Some((window, window.left()?)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

/// The limits of some models alone that are low or used up while the
/// account still works, each said apart from what is left on the account:
/// "Opus 0% left · week resets Sun 20 Dec".
pub(super) fn scoped(quota: &Quota, now: DateTime<Utc>) -> Vec<String> {
    scoped_limits(quota, now)
        .into_iter()
        .map(|(_, line)| line)
        .collect()
}

/// [`scoped`], each line with its group's ID, which an alert names.
pub(super) fn scoped_limits(quota: &Quota, now: DateTime<Utc>) -> Vec<(&str, String)> {
    let Some(groups) = &quota.groups else {
        return Vec::new();
    };
    let read = tightest(quota).at;
    if !quota.fresh || matches!(quota.state, QuotaState::SignedOut | QuotaState::Limited) {
        return Vec::new();
    }
    groups
        .iter()
        .enumerate()
        .filter(|(at, _)| Some(*at) != read)
        .filter_map(|(_, group)| {
            let (window, left) = least(group).filter(|(_, left)| *left <= LOW_LEFT)?;
            let name = group.label.as_deref().unwrap_or(&group.id);
            let at = window.resets_at.as_deref();
            let reset = if window.minutes.is_some_and(|minutes| minutes < 1440) {
                reset_in(at, now)
            } else {
                at.and_then(parse).map_or_else(String::new, |at| {
                    format!("resets {}", at.format("%a %-d %b"))
                })
            };
            let when = format!("{} {reset}", period(window));
            Some((
                group.id.as_str(),
                format!("{name} {}% left · {}", left.round() as i64, when.trim_end()),
            ))
        })
        .collect()
}

/// Whether one of `alerts`, those that stand, is about the limit of
/// `group` on `account` on `machine`. Core raises it only while an agent is
/// set to use those models, which the account's figures do not say.
pub(super) fn limit_alerted(
    alerts: &[Alert],
    machine: &str,
    account: &Account,
    group: &str,
) -> bool {
    alerts.iter().any(|alert| {
        alert.machine_id == machine
            && alert.account_id == account.id
            && alert.group_id.as_deref() == Some(group)
    })
}

/// The window an account is read by, in the groups it is judged by: the
/// open window with the least left once it is low or the provider has
/// stopped work, since that is what the warning is about, and of spent
/// windows the one whose reset frees the account first; otherwise the
/// week, or the longest open window without one. A window the provider has
/// switched off is never read: nothing in it counts. A Core that sends
/// the week and the session alone is read the same way, as one group of
/// the two.
pub(super) fn tightest(quota: &Quota) -> Tight<'_> {
    fn own(quota: Cow<'_, Quota>) -> Tight<'_> {
        Tight {
            quota,
            group: None,
            at: None,
            period: "week".into(),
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
    let counted = counted(quota, groups);
    let judged = || counted.iter().map(move |at| (*at, &groups[*at]));
    let worst = judged()
        .flat_map(|(at, group)| group.windows.iter().filter(open).map(move |w| (at, w)))
        // The first of equals.
        .min_by(|a, b| left(a.1).total_cmp(&left(b.1)))
        .filter(|(_, window)| {
            quota.state == QuotaState::Limited || (quota.fresh && left(window) <= LOW_LEFT)
        });
    // Waiting for a reset: a group works again when the last of its spent
    // windows resets, and the account when the first such group does.
    let freed = || {
        let reset = |window: &Window| window.resets_at.as_deref().and_then(parse);
        judged()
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
        let (at, group) = judged().next()?;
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
        group: quota
            .groups
            .as_ref()
            .and_then(|groups| groups[at].label.as_deref()),
        at: Some(at),
        period: period(window).into_owned().into(),
    }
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

/// The RFC 3339 time `at` as a reset says it: "Wed 16 Dec, 16:00 UTC".
pub(super) fn reset_at(at: Option<&str>) -> Option<String> {
    at.and_then(parse)
        .map(|at| at.format("%a %-d %b, %H:%M UTC").to_string())
}

/// When a window is full again, as a pane's account says it beside the
/// window: "2h 36m" within a day, else the day in `now`'s time zone, "Sat";
/// nothing once past or unknown.
pub(super) fn again<Tz: chrono::TimeZone>(at: Option<&str>, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    until(at, now).map(|(said, _)| said).unwrap_or_default()
}

/// The same as a sentence, as an account in a pane's account menu says it
/// on hover: "Full again in 2h 36m", "Full again Sat"; nothing once past or
/// unknown.
pub(super) fn full_again<Tz: chrono::TimeZone>(at: Option<&str>, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    match until(at, now) {
        Some((day, true)) => format!("Full again {day}"),
        Some((time, false)) => format!("Full again in {time}"),
        None => String::new(),
    }
}

/// When a window is full again, and whether that is said as a day rather
/// than a time from now.
fn until<Tz: chrono::TimeZone>(at: Option<&str>, now: &DateTime<Tz>) -> Option<(String, bool)>
where
    Tz::Offset: std::fmt::Display,
{
    let at = at
        .and_then(parse)
        .map(|at| at.with_timezone(&now.timezone()))
        .filter(|at| at >= now)?;
    let minutes = at.clone().signed_duration_since(now).num_minutes();
    Some(match (minutes / 60, minutes % 60) {
        (hours, _) if hours >= 24 => (at.format("%a").to_string(), true),
        (0, minutes) => (format!("{minutes}m"), false),
        (hours, 0) => (format!("{hours}h"), false),
        (hours, minutes) => (format!("{hours}h {minutes}m"), false),
    })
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

/// The callout over a signed-out account: its title and what to do.
/// `why` is why it can't be signed in to again from here, when it can't
/// and Core says.
pub(super) fn signed_out(
    account: &Account,
    machine: &str,
    local: bool,
    renewable: bool,
    can_add: bool,
    why: Option<&str>,
) -> (String, String) {
    let on = on_machine(machine, local);
    let title = format!("Its login on {on} has ended");
    let cli = runtime_label(&account.runtime);
    let body = if renewable {
        format!("Sign in again from here; the login is saved on {on}.")
    } else if can_add {
        let add = format!(
            "Add a replacement {cli} account on {on}, then switch default or assigned agents to it."
        );
        match why {
            Some(why) => format!("{why} {add}"),
            None => add,
        }
    } else {
        why.map_or_else(
            || format!("Sign in to {cli} again on {on} to use it."),
            str::to_owned,
        )
    };
    (title, body)
}

/// Why an account of a CLI can't be signed in to again from the app on a
/// machine: Core's reason for that, else its reason an account can't be
/// signed in to there at all. Nothing when it can, or Core gives none.
pub(super) fn renew_reason(pool: &Pool, name: &str, local: bool) -> Option<String> {
    let renew = &pool.capabilities.renew;
    if renew.supported {
        return sign_in_reason(pool, name, local).filter(|_| !pool.can_sign_in(local));
    }
    let code = renew.reason.as_deref()?;
    Some(if code == "renew_unsupported" {
        format!(
            "{} can’t renew a login in place.",
            runtime_label(&pool.runtime)
        )
    } else if code == "confinement_unavailable" {
        let machine = if local { this_machine() } else { name };
        format!("{machine} can’t isolate this sign-in.")
    } else {
        reason_words(code, pool, &on_machine(name, local))
    })
}

/// Where an account came from, when not from Usage itself.
pub(super) fn added_from(origin: Origin) -> Option<&'static str> {
    match origin {
        Origin::Terminal => Some("Added from the terminal"),
        Origin::Pane => Some("Added from an agent’s pane"),
        Origin::Migrated => Some("Migrated"),
        Origin::Usage | Origin::Unknown => None,
    }
}

/// Who the account is signed in as, when Core knows a name to show.
pub(in crate::desktop) fn signed_in_as(account: &Account) -> Option<&str> {
    let hint = account.hint.as_deref().map(str::trim);
    hint.filter(|hint| !hint.is_empty())
}

/// [`signed_in_as`], else whether the account is signed in. Nothing while
/// neither is known: an account exists only once its login was verified, so no
/// name is not no login.
pub(super) fn login(account: &Account) -> Option<&str> {
    signed_in_as(account).or(match account.quota.state {
        QuotaState::Healthy | QuotaState::Limited => Some("Signed in"),
        QuotaState::SignedOut => Some("Signed out"),
        QuotaState::Unknown => None,
    })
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

/// Where the login is kept, for the shown account's footer.
pub(super) fn kept_on(snapshot: &Snapshot, local: bool) -> String {
    match (local, snapshot.machine_name.as_deref()) {
        (true, _) if cfg!(target_os = "macos") => "The login is kept on this Mac only.".into(),
        (true, _) | (false, None) => "The login is kept on this machine only.".into(),
        (false, Some(name)) => format!("The login is kept on {name} only."),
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

/// Each agent's share of the account this week, once each, the largest
/// first. Core counts each mode an agent ran in apart, so one whose mode
/// changed in the week has a share for each: they are summed, and one that
/// can't be told leaves the whole unknown.
pub(super) fn shares(account: &Account) -> Vec<(&Share, Option<f64>)> {
    let mut shares: Vec<(&Share, Option<f64>)> = Vec::new();
    for share in &account.usage_by_agent {
        match shares
            .iter_mut()
            .find(|(held, _)| held.registration_id == share.registration_id)
        {
            Some((_, sum)) => *sum = sum.zip(share.share_pct).map(|(a, b)| a + b),
            None => shares.push((share, share.share_pct)),
        }
    }
    shares.sort_by(|a, b| b.1.unwrap_or(-1.0).total_cmp(&a.1.unwrap_or(-1.0)));
    shares
}

/// Told beside a share whose agent's name another share has too: it was
/// registered apart, and that registration is not one the machine has now.
pub(super) fn share_note(
    share: &Share,
    account: &Account,
    snapshot: &Snapshot,
) -> Option<&'static str> {
    let twice = account
        .usage_by_agent
        .iter()
        .any(|other| other.agent == share.agent && other.registration_id != share.registration_id);
    let here = snapshot
        .agents
        .iter()
        .any(|binding| binding.registration_id == share.registration_id);
    (twice && !here).then_some("no longer registered here")
}

/// Whether an agent's own rule is said on its row rather than left to its
/// account's menu: one set for it alone, one that needs the person (its
/// target can't be moved to, or an automatic action is under way, failed or
/// skipped saving), and, from a Core that names no origin, any rule that
/// acts, since nothing says it is only its CLI's.
pub(super) fn own_rule_shown(own: &AgentStrategy) -> bool {
    let acting = own.handoff.as_ref().is_some_and(|handoff| {
        matches!(
            handoff.state,
            HandoffState::Saving | HandoffState::Starting | HandoffState::Failed
        ) || handoff.save_skipped.is_some()
    });
    match own.origin {
        Some(StrategyOrigin::Agent) => true,
        Some(StrategyOrigin::Cli | StrategyOrigin::Default) => {
            own.target_unavailable.is_some() || acting
        }
        Some(StrategyOrigin::Unknown) | None => {
            own.strategy != Strategy::NotifyOnly || own.target_unavailable.is_some() || acting
        }
    }
}

/// Whether Core recorded no use this week by the agent on any account of
/// its CLI. A share Core could not measure is use, of an unknown size.
pub(super) fn unused_this_week(binding: &Binding, pool: &Pool) -> bool {
    !pool
        .items
        .iter()
        .flat_map(|account| &account.usage_by_agent)
        .any(|share| {
            share.registration_id == binding.registration_id && share.share_pct != Some(0.0)
        })
}

/// The agent's share this week of the account it is verified running on,
/// if measured.
pub(super) fn agent_share(binding: &Binding, snapshot: &Snapshot) -> Option<f64> {
    let account = snapshot.account(binding.effective_account_id.as_deref()?)?;
    let mut own = account
        .usage_by_agent
        .iter()
        .filter(|share| share.registration_id == binding.registration_id)
        .map(|share| share.share_pct)
        .peekable();
    own.peek()?;
    own.sum()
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

/// Said once, with Retry, when Core didn't answer which CLIs still need a
/// sign-in: nothing it said before is shown meanwhile.
pub(super) const SIGN_INS_UNREAD: &str = "Agent Interface Core didn\u{2019}t say which CLIs \
     still need a sign-in on each machine, so none is asked for here.";

/// What a CLI still needs on a machine before Core keeps an account for
/// all its agents there, above its other notes. Core takes over no login a
/// CLI had on the machine: where the CLI's agents have no account of
/// Core's, the owner signs in once; where Core has not confirmed who
/// every account is signed in as, because older ones lack it or the
/// machine has not reported, a command on that machine records what is
/// missing. Nothing once settled.
pub(super) fn migration_note(entry: &Migration, name: &str, local: bool) -> Option<String> {
    let (cli, on) = (runtime_label(&entry.runtime), on_machine(name, local));
    if entry.user_action == MigrationAction::SignInOnce {
        let agents = if entry.agents_keep_working {
            ""
        } else {
            " They won\u{2019}t keep working until you do."
        };
        return Some(format!(
            "Sign in to {cli} once on {on}: its agents there have no account that Agent \
             Interface Core keeps yet.{agents}"
        ));
    }
    (entry.state == MigrationState::Pending).then(|| {
        let agents = if entry.agents_keep_working {
            " They keep working as they are."
        } else {
            ""
        };
        format!(
            "Agent Interface Core hasn\u{2019}t confirmed who every {cli} account on {on} is \
             signed in as.{agents} If some were added before it recorded that, run \
             \u{201c}agent-interface runtimes migrate-sign-ins --apply\u{201d} there; waiting \
             doesn\u{2019}t record them."
        )
    })
}

/// What to know of a CLI on a machine, under its accounts: why they are
/// limited, then what Core says of running it there without a sandbox, of
/// what it doesn't report, and of the logins it no longer borrows.
pub(super) fn pool_notes(pool: &Pool, name: &str, local: bool) -> Vec<String> {
    let caps = &pool.capabilities;
    let (cli, on) = (runtime_label(&pool.runtime), on_machine(name, local));
    let has = |caveat: &str| caps.caveats.iter().any(|c| c == caveat);
    let mut notes: Vec<String> = pool_reason(pool, name, local).into_iter().collect();
    // Whatever keeps the sandbox away, and whether or not it is also why
    // accounts are limited: that sentence says another thing.
    let unsandboxed_only = caps.confinement_reason.is_some()
        && caps.managed_modes.iter().any(|mode| mode == "unsandboxed");
    let sandboxed = caps.managed_modes.iter().any(|mode| mode == "sandboxed");
    match &caps.opencode_unconfined {
        // Core says `off` where OpenCode starts sandboxed too, and where
        // it isn't installed: it is off only where the sandbox is what's
        // missing.
        Some(unconfined)
            if unconfined.state == "off"
                && caps.confinement_reason.as_deref() == Some("confinement_unavailable")
                && !sandboxed =>
        {
            notes.push(format!(
                "{cli} is off on {on}: it can’t be sandboxed there, and running it without a sandbox hasn’t been turned on."
            ))
        }
        Some(unconfined) if unconfined.warning.as_deref() == Some("loopback_listener") => {
            let unverified = if unconfined.state == "unverified" || has("listener_unverified") {
                " Agent Interface Core couldn’t check that listener."
            } else {
                ""
            };
            notes.push(format!(
                "{cli} agents run without a sandbox on {on} and open a listener that other programs on that machine can reach.{unverified}"
            ));
        }
        _ if unsandboxed_only => notes.push(format!(
            "{cli} agents start unsandboxed only on {on}: sandboxed launches aren’t available there."
        )),
        _ => {}
    }
    if has("quota_provider_unsupported") {
        notes.push(format!("{cli} doesn’t report usage limits."));
    }
    if has("host_fallback_retired") && caps.managed && pool.items.is_empty() {
        notes.push(format!(
            "{cli} agents need an account added on {on}: logins already there aren’t reused."
        ));
    }
    notes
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

/// Why no agent can start in a CLI that the app finds on this machine: Core's
/// reason, or that the machine hasn't reported the CLI yet, which is all
/// `runtime_unsupported` says. The app `updates` the CLI where its official
/// installer puts that right.
pub(in crate::desktop) fn start_blocked(pool: &Pool, updates: bool) -> String {
    let (cli, on) = (runtime_label(&pool.runtime), on_machine("", true));
    let caps = &pool.capabilities;
    match (caps.reason.as_deref(), caps.minimum_version.as_deref()) {
        (None | Some("runtime_unsupported"), _) => {
            format!("{cli} hasn’t been checked on {on} yet. Check again in a minute.")
        }
        (Some("not_installed"), _) => format!(
            "{cli} is installed on {on}, but Agent Interface Core’s service doesn’t find it."
        ),
        (Some("unsupported_version"), Some(minimum)) => {
            let installed = caps.installed_version.as_deref().unwrap_or("too old");
            format!("{cli} on {on} is {installed}. An agent needs {minimum} or later.")
        }
        (Some("native_executable_required"), _) if updates => format!(
            "The {cli} on {on} can’t run in the sandbox the way it was installed. Update {cli} adds the official one beside it."
        ),
        (Some(code), _) => reason_words(code, pool, &on),
    }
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
        // Core starts the program itself; a script in its place can't be
        // checked or kept to one account.
        "native_executable_required" => format!(
            "The {cli} on {on} is a script that starts another program. Install {cli} with its own installer."
        ),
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
            if holders.is_empty() {
                return refused.message;
            }
            format!("{} Still used by: {}.", refused.message, named(&holders))
        }
        // No answer, an answer this version can't read, or a failure on
        // Core's side: the change may have been made.
        Failure::Connection(Error::Unavailable | Error::Invalid)
        | Failure::Connection(Error::Refused(500..)) => {
            "Whether that change was made isn't known yet. Showing what Agent Interface Core \
             holds now."
                .into()
        }
        Failure::Connection(error) => error
            .home_refusal()
            .unwrap_or("Agent Interface Core didn't make that change.")
            .into(),
    }
}

/// What a sign-in dialog says for a refusal on `machine`: names the machine
/// when the CLI can't sign in remotely, else Core's message.
pub(super) fn sign_in_refusal(failure: Failure, machine: &str, local: bool) -> String {
    match failure {
        Failure::Refused(refused)
            if refused.reason.as_deref() == Some("out_of_band_unsupported") =>
        {
            format!(
                "Sign in on {}. This CLI can\u{2019}t sign in remotely.",
                on_machine(machine, local)
            )
        }
        other => refusal(other, None),
    }
}

/// The provider's name for the models an alert's limit covers, from the
/// account as last read; none when it is the account's own or not known.
pub(super) fn alert_group<'a>(alert: &Alert, snapshot: Option<&'a Snapshot>) -> Option<&'a str> {
    snapshot?
        .account(&alert.account_id)?
        .quota
        .groups
        .as_ref()?
        .iter()
        .find(|group| Some(&group.id) == alert.group_id.as_ref())?
        .label
        .as_deref()
}

/// What an alert says: the account, where it is and what is the matter
/// with it, whether that is only as last known, and the agents that use
/// the account. One about some models' limit says so, by `group`, their
/// name, when known: the account itself may still have plenty left.
pub(super) fn alert(alert: &Alert, group: Option<&str>, machine: &str, local: bool) -> String {
    let cli = runtime_label(&alert.runtime);
    let account = match alert.account_label.as_deref().map(str::trim) {
        Some(label) if !label.is_empty() => format!("{label} ({cli})"),
        _ => format!("{} {cli} account", article(cli).replacen('a', "A", 1)),
    };
    let window = match alert.window_id.as_deref() {
        Some(named @ ("session" | "week" | "month")) => format!(" this {named}"),
        Some(other) => format!(" in its {other} window"),
        None => String::new(),
    };
    let scoped = alert.group_id.as_deref().is_some_and(|id| id != OWN_GROUP);
    let models = match group {
        _ if !scoped => String::new(),
        Some(group) => format!(" for {group}"),
        None => " for some of its models".into(),
    };
    let trouble = match alert.kind {
        AlertKind::Low => format!("is running low{models}{window}"),
        AlertKind::Exhausted => format!("has nothing left{models}{window}"),
        AlertKind::SignedOut => "is signed out".into(),
        AlertKind::CheckFailed => "couldn\u{2019}t be checked".into(),
        AlertKind::Unknown => "needs a look".into(),
    };
    let mut text = format!("{account} on {} {trouble}.", on_machine(machine, local));
    if alert.stale {
        text.push_str(" As last known: the machine is away.");
    }
    if !alert.dependents.is_empty() {
        let agents: Vec<&str> = alert
            .dependents
            .iter()
            .map(|dependent| dependent.agent.as_str())
            .collect();
        // For some models' limit Core names only the agents set to use
        // those models.
        text.push_str(&format!(" Used by {}.", named(&agents)));
    }
    text
}

/// What the Agents tab says when the agents' strategies couldn't be read.
pub(super) const STRATEGIES_UNREAD: &str = "Agent Interface Core didn\u{2019}t say what each agent \
     does when its account gives out, so none is shown here.";

/// When a strategy acts: "at 90% used or when nothing is left", or that
/// it never does, with no condition set.
pub(super) fn strategy_when(trigger: &Trigger) -> String {
    let conditions: Vec<String> = [
        trigger.used_pct.map(|pct| format!("at {pct}% used")),
        trigger.exhausted.then(|| "when nothing is left".to_owned()),
        trigger
            .expired_login
            .then(|| "when its login has ended".to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect();
    if conditions.is_empty() {
        "never: no condition is set".into()
    } else {
        conditions.join(" or ")
    }
}

/// A grace as the strategy menu says it.
pub(super) fn grace(seconds: u32) -> String {
    match seconds {
        0 => "None".into(),
        60 => "1 minute".into(),
        seconds if seconds % 60 == 0 => format!("{} minutes", seconds / 60),
        seconds => format!("{seconds} seconds"),
    }
}

/// The strategy menu's choice of a model Core does not list for a move to
/// another CLI's account: the one in force, when the strategy names one.
pub(super) fn other_model(runtime: &str, label: &str, model: Option<&str>) -> String {
    let place = format!("Move to {} \u{b7} {label}", runtime_label(runtime));
    match model {
        Some(model) => format!("{place} (other model: {model})"),
        None => format!("{place} (other model\u{2026})"),
    }
}

/// The line over the field naming that model.
pub(super) fn model_prompt(runtime: &str, label: &str) -> String {
    format!(
        "Model to run on {} \u{b7} {label}, as its CLI names it",
        runtime_label(runtime)
    )
}

/// The most characters a model typed for a move may have.
pub(super) const MODEL_LIMIT: usize = 1024;

/// What the pane says of a longer one, which is not saved.
pub(super) const MODEL_LONG: &str = "That model name is too long. Check what was pasted.";

/// What the pane says while a model typed can't be saved yet.
pub(super) const MODEL_WAITS: &str =
    "The strategies are updating. Save the model again in a moment.";

/// What the pane says when the account a typed model is for can't take the
/// move any more.
pub(super) const MODEL_TARGET_GONE: &str =
    "That account can't take the move now. The model you typed is still here.";

fn strategy_target(strategy: &Strategy, target: Option<&Target>) -> String {
    target.map_or_else(
        || "another account".to_owned(),
        |target| match (strategy, target.model.as_deref()) {
            (Strategy::SwitchCli { .. }, Some(model)) => format!(
                "{} \u{b7} {} ({model})",
                runtime_label(&target.runtime),
                target.label
            ),
            (Strategy::SwitchCli { .. }, None) => {
                format!("{} \u{b7} {}", runtime_label(&target.runtime), target.label)
            }
            _ => target.label.clone(),
        },
    )
}

fn unavailable_note(why: Unavailable) -> &'static str {
    match why {
        Unavailable::SignedOut => " \u{b7} can\u{2019}t move there now: it is signed out",
        Unavailable::Retiring => " \u{b7} can\u{2019}t move there now: it is being removed",
        Unavailable::NotManaged => {
            " \u{b7} can\u{2019}t move there now: Agent Interface Core doesn\u{2019}t keep it"
        }
        Unavailable::Removed => " \u{b7} can\u{2019}t move there: it was removed",
        Unavailable::CliChanged => {
            " \u{b7} can\u{2019}t move there: it runs another CLI now, so choose again"
        }
        Unavailable::CurrentAccount => {
            " \u{b7} can\u{2019}t move there: it is on that account already"
        }
        Unavailable::Exhausted => " \u{b7} can\u{2019}t move there now: it has nothing left",
        Unavailable::Unknown => " \u{b7} can\u{2019}t move there now",
    }
}

/// What an agent does when its account gives out, on its row: what, where
/// to and when, its effective origin when Core names one, then why it can't
/// move there now and how a move, or a stop, under way or last made stands.
/// One done says nothing, unless the agent's work was not saved first: it
/// stays the last made after the agent is started again.
pub(super) fn strategy_line(entry: &AgentStrategy) -> String {
    let mut text = match &entry.strategy {
        Strategy::NotifyOnly => "If its account gives out: only tells you".into(),
        Strategy::StopAndWait => format!("Stops and waits {}", strategy_when(&entry.trigger)),
        Strategy::SwitchAccount { .. } | Strategy::SwitchCli { .. } => {
            format!(
                "Moves to {} {}",
                strategy_target(&entry.strategy, entry.target.as_ref()),
                strategy_when(&entry.trigger)
            )
        }
    };
    text.push_str(match entry.origin {
        Some(StrategyOrigin::Agent) => " \u{b7} set for this agent",
        Some(StrategyOrigin::Cli) => " \u{b7} from CLI setting",
        Some(StrategyOrigin::Default) => " \u{b7} default",
        Some(StrategyOrigin::Unknown) | None => "",
    });
    if let Some(why) = entry.target_unavailable {
        text.push_str(unavailable_note(why));
    }
    // Core gives a stop the states of a move and doesn't say which it is.
    // Changing the strategy ends one still saving but not one starting, so
    // from there on it may be the strategy before this one that acts.
    let stops = entry.strategy == Strategy::StopAndWait;
    let skipped = entry.handoff.as_ref().and_then(|handoff| {
        let acted = matches!(
            handoff.state,
            HandoffState::Starting | HandoffState::Done | HandoffState::Failed
        );
        handoff.save_skipped.filter(|_| acted)
    });
    text.push_str(match entry.handoff.as_ref().map(|handoff| handoff.state) {
        Some(HandoffState::Saving) if stops => " \u{b7} saving its work to stop now",
        Some(HandoffState::Saving) => " \u{b7} saving its work to move now",
        Some(HandoffState::Starting) => " \u{b7} taking action now",
        Some(HandoffState::Failed) => " \u{b7} its last automatic action failed",
        // Done says nothing, unless the agent's work was not saved first.
        Some(HandoffState::Done) if skipped.is_some() => {
            " \u{b7} its last automatic action was made"
        }
        Some(HandoffState::Done | HandoffState::Unknown) | None => "",
    });
    if let Some(why) = skipped {
        text.push_str(" without saving its work first");
        if why == SaveSkipped::ProviderBlocked {
            text.push_str(", as its provider had already blocked it");
        }
    }
    text
}

/// What a CLI does on a machine when an account gives out: action, target/model,
/// conditions, grace, and unavailability. Never infers or prints a "default"
/// label, because an unset/cleared managed CLI row and an explicit notify row
/// can look identical on the wire.
pub(super) fn cli_strategy_line(entry: &CliStrategy) -> String {
    let mut text = match &entry.strategy {
        Strategy::NotifyOnly => "If an account gives out: only tells you".into(),
        Strategy::StopAndWait => format!("Stops and waits {}", strategy_when(&entry.trigger)),
        Strategy::SwitchAccount { .. } | Strategy::SwitchCli { .. } => {
            format!(
                "Moves to {} {}",
                strategy_target(&entry.strategy, entry.target.as_ref()),
                strategy_when(&entry.trigger)
            )
        }
    };
    if entry.strategy != Strategy::NotifyOnly {
        if entry.grace_seconds == 0 {
            text.push_str(" \u{b7} no time to save work first");
        } else {
            text.push_str(&format!(
                " \u{b7} {} to save work first",
                grace(entry.grace_seconds)
            ));
        }
    }
    if let Some(why) = entry.target_unavailable {
        text.push_str(unavailable_note(why));
    }
    text
}

/// Why a CLI strategy row on an offline machine is read-only.
pub(super) fn cli_offline_readonly(machine: &str) -> String {
    format!("Read-only while {machine} is offline.")
}

/// What the pane says for a strategy Core did not save. Core's refusals
/// are answered from what each carries: the strategy as it stands, the
/// bounds of what was out of range, or where the agent can move. Core
/// refuses a model the CLI can't start with as it does an account the
/// agent can't move to: with the account `asked` for still among those,
/// it is most likely the model that was refused. Not for certain: an agent
/// that came to run that CLI itself (`moved_cli`, when its row says so and
/// the move asked for is the one it had)
/// can't move there as to another CLI whatever the model, so that is said
/// instead, and the model's sentence still offers choosing the move
/// again.
pub(super) fn strategy_refusal(
    failure: Failure,
    agent: &str,
    asked: &Strategy,
    moved_cli: bool,
) -> String {
    strategy_refusal_inner(failure, agent, asked, moved_cli, None)
}

/// What the pane says for a per-CLI strategy Core did not save.
pub(super) fn cli_strategy_refusal(
    failure: Failure,
    source_runtime: &str,
    asked: &Strategy,
) -> String {
    strategy_refusal_inner(
        failure,
        runtime_label(source_runtime),
        asked,
        false,
        Some(source_runtime),
    )
}

fn strategy_refusal_inner(
    failure: Failure,
    subject: &str,
    asked: &Strategy,
    moved_cli: bool,
    source_runtime: Option<&str>,
) -> String {
    let refused = match failure {
        Failure::Refused(refused) => refused,
        other => return refusal(other, None),
    };
    let said = match refused.reason.as_deref() {
        Some("stale_revision") => Some(format!(
            "{subject}\u{2019}s strategy changed since it was shown, so nothing was saved. Showing \
             it as it is now."
        )),
        Some("out_of_range") => match (refused.field.as_deref(), refused.min, refused.max) {
            (Some("grace_seconds"), Some(min), Some(max)) => Some(format!(
                "The time {subject} gets to save its work must be from {min} to {max} seconds. \
                 Nothing was saved."
            )),
            (Some("trigger.used_pct"), Some(min), Some(max)) => Some(format!(
                "The percentage used must be from {min} to {max}. Nothing was saved."
            )),
            _ => None,
        },
        Some("target_not_valid") => {
            let names: Vec<&str> = refused
                .valid_targets
                .iter()
                .map(|target| target.label.as_str())
                .collect();
            let model = match asked {
                Strategy::SwitchCli {
                    runtime,
                    model,
                    target_account_id,
                } if source_runtime.is_none_or(|source| source != runtime) => refused
                    .valid_targets
                    .iter()
                    .find(|target| target.account_id == *target_account_id)
                    .map(|target| (model, target)),
                _ => None,
            };
            Some(if moved_cli {
                format!(
                    "{subject} runs another CLI now than its move was set for, so nothing was \
                     saved. Choose where it moves again."
                )
            } else if let Some((model, target)) = model {
                format!(
                    "{subject} can\u{2019}t run the model {model} on {} \u{b7} {}, so nothing was \
                     saved. Choose another model, or choose where it moves again.",
                    runtime_label(&target.runtime),
                    target.label
                )
            } else if names.is_empty() {
                format!("{subject} has no account it can move to now. Nothing was saved.")
            } else {
                format!(
                    "{subject} can\u{2019}t move to that account now, so nothing was saved. It can \
                     move to: {}.",
                    names.join(", ")
                )
            })
        }
        _ => None,
    };
    said.unwrap_or_else(|| refusal(Failure::Refused(refused), None))
}

/// A few names, so a notice stays short enough to leave the controls in
/// view.
fn named(names: &[&str]) -> String {
    match names.len() {
        0..=HOLDERS_NAMED => names.join(", "),
        n => format!(
            "{} and {} more",
            names[..HOLDERS_NAMED].join(", "),
            n - HOLDERS_NAMED
        ),
    }
}

/// Where an agent pinned to an account its machine lacks is put right.
const PIN_IN_USAGE: &str = "Change its pin in Usage › Agents.";

/// What the dialog says when Core's answer for an agent's sign-in is no
/// longer for the account or the agents it showed.
pub(super) const AGENT_TARGET_MOVED: &str = "The agent\u{2019}s account, or who shares its login, \
    changed since it was shown. Nothing was started for it; check what is shown now.";

/// What the dialog says when the sign-in Core began for an agent was for
/// another account or other agents, and Core confirmed cancelling it.
pub(super) const AGENT_SIGN_IN_CANCELLED: &str = "The agent\u{2019}s account, or who shares its \
    login, changed as the sign-in started. The one Agent Interface Core began was cancelled \
    before its page or code was shown; close and try again.";

/// The same, when Core didn't confirm cancelling it or didn't say which
/// machine it began on.
pub(super) const AGENT_SIGN_IN_LEFT: &str = "The agent\u{2019}s account, or who shares its login, \
    changed as the sign-in started. The one Agent Interface Core began isn\u{2019}t followed \
    here, and cancelling it wasn\u{2019}t confirmed: it may run until it expires, and a new \
    sign-in can be refused until then.";

/// Why an agent's sign-in went no further: reading its account (`read`),
/// which changes nothing, or starting it. An unavailable pin says where to
/// change it either way.
pub(super) fn agent_refusal(failure: Failure, read: bool, machine: &str, local: bool) -> String {
    match failure {
        Failure::Refused(refused) if refused.reason.as_deref() == Some("pin_unavailable") => {
            format!("{} {PIN_IN_USAGE}", refused.message)
        }
        Failure::Connection(_) if read => {
            "Couldn\u{2019}t read the agent\u{2019}s account from Agent Interface Core. Nothing \
             was changed; close and try again."
                .into()
        }
        failure => sign_in_refusal(failure, machine, local),
    }
}

/// Who else shares the login `agent` is signing in from its pane on, every
/// one of them.
pub(super) fn shared_login(agent: &str, others: &[String]) -> String {
    format!(
        "{agent} shares this login with {}. If you sign in to a different account, only {agent} moves.",
        others.join(", ")
    )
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

/// Why an agent's row has no Restart now while a change of its mode waits,
/// and what applies both.
pub(super) fn mode_holds_restart(agent: &str) -> String {
    let restart = crate::desktop::components::RESTART_NEW;
    format!(
        "A mode change is waiting too. Choose {restart} in {agent}'s own menu to apply both, or \
         undo the mode change."
    )
}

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

/// A sign-in dialog's title.
pub(super) fn sign_in_title(action: &SignIn) -> &'static str {
    match action.state {
        SignInState::Waiting if action.next_action == NextAction::ChoosePlan => "Choose a plan",
        SignInState::Waiting if action.url.is_some() => "Finish in your browser",
        SignInState::SignedIn => "Signed in",
        SignInState::Failed => "The sign-in failed",
        SignInState::Expired => "The sign-in expired",
        SignInState::Cancelled => "The sign-in was cancelled",
        _ => "Signing in",
    }
}

/// What a sign-in asks of the owner now, from its state and next action
/// alone. Whether its page opened isn't known, so nothing says it did.
pub(super) fn sign_in_body(action: &SignIn, runtime: &str) -> String {
    match (action.state, action.next_action) {
        (SignInState::Waiting, NextAction::ChoosePlan) => which_plan("This account"),
        (SignInState::Waiting, _) if action.url.is_none() => {
            format!("Starting {runtime}'s sign-in…")
        }
        (SignInState::Waiting, NextAction::OpenUrl) => {
            format!("Approve the sign-in on {runtime}'s page in your browser.")
        }
        (SignInState::Waiting, NextAction::EnterOnSite) => {
            format!("Enter this code on {runtime}'s sign-in page in your browser.")
        }
        (SignInState::Waiting, NextAction::PasteIntoApp) => match action.code_format {
            Some(CodeFormat::CodeWithState) => format!(
                "Approve the sign-in on {runtime}'s page in your browser, then copy the whole \
                 code it shows you, including the # in the middle, and bring it back here."
            ),
            Some(CodeFormat::CodeOrCallbackUrl) => format!(
                "Approve the sign-in on {runtime}'s page in your browser, then copy the code it \
                 shows you, or the whole address the browser ends on, and bring it back here."
            ),
            _ => format!(
                "Approve the sign-in on {runtime}'s page in your browser, then bring the code \
                 it shows you back here."
            ),
        },
        (SignInState::Waiting, NextAction::None) => {
            format!("Waiting for {runtime}…")
        }
        (SignInState::CodeReceived, _) => "Code received. Signing in…".into(),
        (SignInState::SignedIn, _) => "Signed in.".into(),
        (SignInState::Failed, _) => sign_in_failed(action, action.account_id.is_some()),
        (SignInState::Expired, _) => {
            "The sign-in took too long. Close this, then sign in again.".into()
        }
        (SignInState::Cancelled, _) => "Nothing was kept.".into(),
        (SignInState::SigningIn | SignInState::Unknown, _) => "Signing in…".into(),
    }
}

/// Asks which of `account`'s plans to sign in with.
pub(super) fn which_plan(account: &str) -> String {
    format!("{account} has more than one plan. Choose the one to sign in with.")
}

/// Said while whether Core has the plan chosen isn't known.
pub(super) const PLAN_UNANSWERED: &str = "Checking whether your choice arrived\u{2026}";

/// Said when Core can't take the plan chosen, and asks on.
pub(super) const PLAN_REFUSED: &str = "That plan can't be used here. Choose another one.";

/// Said when a renewal or existing-account sign-in fails verification and
/// Core gives no message.
pub(super) const VERIFICATION_FAILED_RENEW: &str = "Couldn\u{2019}t verify this sign-in. Nothing \
    was replaced. Your previous login is still saved.";

/// Failure message for a sign-in, Core's own where it gives one; `replacing`
/// is true when renewing an existing account, so `verification_failed` then
/// says that the login it had is kept.
pub(super) fn sign_in_failed(action: &SignIn, replacing: bool) -> String {
    match action.error.as_ref() {
        Some(error) if error.code == "verification_failed" && replacing => {
            let message = error.message.trim();
            if message.is_empty() {
                return VERIFICATION_FAILED_RENEW.into();
            }
            let ended = message.ends_with(['.', '!', '?', '\u{2026}']);
            let stop = if ended { "" } else { "." };
            format!("{message}{stop} Your previous login is still saved.")
        }
        Some(error) if !error.message.trim().is_empty() => error.message.trim().to_owned(),
        Some(error) if error.code == "identity_unrecorded" => {
            "This account can\u{2019}t be signed in to again. Add the login as a new account."
                .into()
        }
        Some(error) if error.code == "verification_failed" => {
            "Couldn\u{2019}t verify this sign-in.".into()
        }
        _ => "The sign-in failed.".into(),
    }
}

/// Plain result lines for a finished sign-in that stays in the result view
/// (renewals, pane first accounts, and identity mismatches).
pub(super) fn sign_in_result(
    action: &SignIn,
    runtime: &str,
    on: &str,
    agent: Option<&str>,
    renewal_account: Option<&str>,
    account: &str,
    old: Option<&str>,
) -> Vec<String> {
    match action.outcome {
        Some(Outcome::Renewed) => vec![format!("Login renewed for {account}.")],
        Some(Outcome::Added) if agent.is_some() && renewal_account.is_none() => vec![format!(
            "Signed in to {account}. It\u{2019}s the default for {runtime} on {on}."
        )],
        Some(Outcome::DifferentIdentity) if renewal_account.is_some() => match agent {
            None => {
                let old = old.unwrap_or("another account");
                vec![format!(
                    "Signed in to {account}. {old} is unchanged. No agents moved."
                )]
            }
            Some(agent) => {
                let first = match old {
                    Some(old) => format!(
                        "Only {agent} changed from {old} to {account}. The CLI default is unchanged."
                    ),
                    None => {
                        format!("Only {agent} changed to {account}. The CLI default is unchanged.")
                    }
                };
                let second = match action.session {
                    Some(SignInSession::Restarted) => {
                        format!("{agent} is running in a fresh session on {account}.")
                    }
                    Some(SignInSession::Waiting) => {
                        "The account is assigned. The session hasn\u{2019}t restarted yet.".into()
                    }
                    Some(SignInSession::Failed) => action
                        .session_reason
                        .as_deref()
                        .map(str::trim)
                        .filter(|reason| !reason.is_empty())
                        .map_or_else(
                            || {
                                "The account was saved. The session didn\u{2019}t restart."
                                    .to_owned()
                            },
                            str::to_owned,
                        ),
                    None | Some(SignInSession::Unknown) => {
                        "We couldn't confirm whether the session restarted.".into()
                    }
                };
                vec![first, second]
            }
        },
        _ => vec!["We couldn't confirm the result.".into()],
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

/// The step a sign-in is at, from 0, or 3 once signed in. While it waits,
/// only a code `brought` back shows that its page was reached.
pub(super) fn sign_in_step(action: &SignIn, brought: bool) -> usize {
    match action.state {
        SignInState::Waiting if !brought => 0,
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

/// What the Agents tab says of its account column, from what the machine
/// shown last answered, none when it never did. That both modes share
/// accounts is said only when every CLI with agents starts with a managed
/// account in both; otherwise each agent's mode line says what holds for it.
pub(super) fn agents_lead(snapshot: Option<&Snapshot>) -> String {
    let shared = snapshot.is_some_and(|snapshot| {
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
    let modes = if shared {
        "Both modes use the same accounts. "
    } else {
        ""
    };
    format!("{modes}Changes apply at the next start.")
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

/// How an agent's account control reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Cell {
    /// Saved policy, independent of the current session.
    pub primary: String,
    /// The default or inherited account name, or an explicit assignment marker.
    pub secondary: String,
    /// It always uses one account.
    pub pinned: bool,
    /// It follows the agent that started its swarm.
    pub inherited: bool,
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
    let target = next.map_or("No managed account", |id| label(snapshot, id));
    let inherited = binding.next_account_source == Some(NextAccountSource::SwarmInitiator);
    let (primary, secondary) = if inherited {
        let agent = binding
            .next_account_from
            .as_ref()
            .map_or("swarm initiator", |from| from.agent.as_str());
        (format!("Same as {agent}"), target.to_owned())
    } else if let Some(id) = pinned {
        (label(snapshot, id).to_owned(), "Fixed".to_owned())
    } else if let Some(id) = default {
        ("Use default".to_owned(), label(snapshot, id).to_owned())
    } else {
        (
            "No default".to_owned(),
            "No managed account selected".to_owned(),
        )
    };
    let running = binding.effective_account_id.as_deref();
    let moves = match binding.binding {
        BindingKind::Stopped => Some(format!("Stopped · Next start · {target}")),
        BindingKind::Managed if running.is_some() => {
            (running != next || (!inherited && next != pinned.or(default))).then(|| {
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
        inherited,
        moves,
    }
}

/// The menu choice that clears a pin. While pinned, Core need not say
/// whether the agent would inherit an account or follow the CLI default.
pub(super) fn follow_choice(binding: &Binding, pool: &Pool, snapshot: &Snapshot) -> String {
    match binding.next_account_source {
        Some(NextAccountSource::Pin) => "No fixed account".to_owned(),
        Some(NextAccountSource::SwarmInitiator) => {
            let cell = agent_cell(binding, snapshot);
            format!("{} · {}", cell.primary, cell.secondary)
        }
        _ => pool.default_account_id.as_deref().map_or_else(
            || "Use default (none set)".to_owned(),
            |id| format!("Use default · {}", label(snapshot, id)),
        ),
    }
}

/// The note at the foot of an agent's account menu.
pub(super) fn pin_note(agent: &str) -> String {
    format!("A named account stays fixed. Changes apply at {agent}'s next start.")
}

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

/// How a "left" cell of an account's line is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Level {
    /// Enough left: neutral.
    Fine,
    /// Running low: the accent.
    Low,
    /// Nothing left: the attention colour.
    Out,
    /// A reading no longer fresh, or a signed-out account's: faint.
    Stale,
    /// Switched off by the provider for this account.
    Off,
}

/// What is left in one window, as a cell of an account's line.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Reading {
    /// "95%", "Off", or nothing where the window has no figure.
    pub figure: String,
    /// The part of the window left, when known; a dashed track otherwise.
    pub fraction: Option<f32>,
    pub level: Level,
    /// The whole of it: the window, what is left and its exact reset.
    pub tip: String,
}

/// One line of an account on the Accounts tab: a quota group's short and
/// long window side by side, and when it resets.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Line {
    /// The quota group's ID, which an alert names.
    pub id: Option<String>,
    /// The group column: the provider's name for the group, a long window
    /// that is not a week, or why there is no figure.
    pub group: String,
    /// What the group column's tooltip says, when it has more to say.
    pub group_tip: Option<String>,
    pub session: Option<Reading>,
    pub week: Option<Reading>,
    /// "Sat 26 Dec", or "in 2 h 59 min" for a window under a day.
    pub resets: String,
    pub resets_tip: String,
}

/// Under a day long: its reset is said from now, and it reads in the
/// session column.
fn short(window: &Window) -> bool {
    window.id == "session" || window.minutes.is_some_and(|minutes| minutes < 1440)
}

fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// A window's name over a cell: "This week", "14 days".
fn window_name(window: &Window) -> String {
    match &*period(window) {
        named @ ("session" | "week" | "month") => format!("This {named}"),
        other => sentence(other),
    }
}

fn reading(quota: &Quota, window: &Window, now: DateTime<Utc>) -> Reading {
    let name = window_name(window);
    if window.disabled {
        return Reading {
            figure: "Off".into(),
            fraction: None,
            level: Level::Off,
            tip: format!("{name} \u{b7} switched off for this account"),
        };
    }
    let left = left(quota, window.left());
    let level = if !quota.fresh && quota.state != QuotaState::Limited {
        Level::Stale
    } else if window.left().is_some_and(|left| left < 0.5) {
        Level::Out
    } else if left.low && left.fraction.is_some() {
        Level::Low
    } else {
        Level::Fine
    };
    let reset = if short(window) {
        reset_in(window.resets_at.as_deref(), now)
    } else {
        reset_at(window.resets_at.as_deref()).map_or_else(String::new, |at| format!("resets {at}"))
    };
    let tip = [name, left.text, reset]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
    Reading {
        figure: window
            .left()
            .map_or_else(String::new, |left| format!("{}%", left.round() as i64)),
        fraction: left.fraction,
        level,
        tip,
    }
}

/// When a window resets, as the RESETS column says it; nothing once past.
fn resets(window: &Window, now: DateTime<Utc>) -> String {
    let Some(at) = window.resets_at.as_deref().and_then(parse) else {
        return String::new();
    };
    if at < now {
        return String::new();
    }
    if short(window) {
        reset_in(window.resets_at.as_deref(), now)
            .trim_start_matches("resets ")
            .to_owned()
    } else {
        at.format("%a %-d %b").to_string()
    }
}

/// Why an account has no window to show, in a few words.
fn no_figure(account: &Account) -> &'static str {
    let quota = &account.quota;
    if quota.checking {
        "Checking\u{2026}"
    } else if failed(quota) {
        "Not read"
    } else if quota.observed_at.is_none() && !unreported(quota) {
        "Not read yet"
    } else {
        "No limits reported"
    }
}

/// An account's lines on the Accounts tab: one for each quota group Core
/// reports, more where a group has several windows of a kind; one line
/// saying why where there is no window. A Core that sends the week and the
/// session alone gives one line of the two.
pub(super) fn lines(account: &Account, now: DateTime<Utc>) -> Vec<Line> {
    let quota = &account.quota;
    if quota.state == QuotaState::SignedOut {
        // Only the week as last known, faded.
        let week = quota.week_left().map(|left| Reading {
            figure: format!("{}%", left.round() as i64),
            fraction: Some((left / 100.0) as f32),
            level: Level::Stale,
            tip: format!(
                "This week \u{b7} {}% left \u{b7} {}",
                left.round() as i64,
                last_known(quota)
            ),
        });
        return vec![Line {
            group: "Signed out".into(),
            week,
            ..Line::default()
        }];
    }
    let alone;
    let groups = match &quota.groups {
        Some(groups) => groups.as_slice(),
        None => {
            let own = |id: &str, minutes, used_pct, resets_at: &Option<String>| Window {
                id: id.into(),
                minutes,
                used_pct,
                resets_at: resets_at.clone(),
                ..Window::default()
            };
            alone = [Group {
                windows: [
                    own(
                        "session",
                        None,
                        quota.session_used_pct,
                        &quota.session_resets_at,
                    ),
                    own(
                        "week",
                        Some(10080),
                        quota.week_used_pct,
                        &quota.week_resets_at,
                    ),
                ]
                .into_iter()
                .filter(|window| window.used_pct.is_some() || window.resets_at.is_some())
                .collect(),
                ..Group::default()
            }];
            alone.as_slice()
        }
    };
    let mut lines = Vec::new();
    for group in groups {
        let shorts: Vec<&Window> = group.windows.iter().filter(|w| short(w)).collect();
        let longs: Vec<&Window> = group.windows.iter().filter(|w| !short(w)).collect();
        for at in 0..shorts.len().max(longs.len()) {
            let (session, week) = (shorts.get(at).copied(), longs.get(at).copied());
            // A long window that is not a week is named: the column over
            // it says week.
            let named = week
                .map(period)
                .filter(|period| period != "week")
                .map(|period| period.into_owned());
            let label = group.label.clone().filter(|_| at == 0);
            let group_name = match (label, named) {
                (Some(label), Some(named)) => format!("{label} \u{b7} {named}"),
                (Some(text), None) | (None, Some(text)) => text,
                (None, None) if at == 0 && quota.state == QuotaState::Limited => {
                    "Waiting for reset".into()
                }
                (None, None) => String::new(),
            };
            // The line works again when the last of its spent windows
            // resets, which isn't known while one of them has no reset;
            // otherwise the long window's date, else the short's. Stopped
            // by the provider with nothing spent here, no date is when
            // the account works again.
            let reset = |window: &&Window| window.resets_at.as_deref().and_then(parse);
            let spent: Vec<&Window> = [session, week]
                .into_iter()
                .flatten()
                .filter(|window| !window.disabled && window.left().is_some_and(|left| left < 0.5))
                .collect();
            let read = if !spent.is_empty() {
                spent
                    .iter()
                    .all(|window| reset(window).is_some())
                    .then(|| spent.iter().copied().max_by_key(reset))
                    .flatten()
            } else if quota.state == QuotaState::Limited {
                None
            } else {
                week.or(session)
            };
            let resets_tip = [week, session]
                .into_iter()
                .flatten()
                .filter(|window| !window.disabled)
                .filter_map(|window| {
                    let at = window.resets_at.as_deref().and_then(parse)?;
                    (at >= now).then(|| {
                        format!(
                            "{} resets {}",
                            sentence(&period(window)),
                            at.format("%a %-d %b, %H:%M UTC")
                        )
                    })
                })
                .collect::<Vec<_>>()
                .join(" \u{b7} ");
            lines.push(Line {
                id: quota.groups.is_some().then(|| group.id.clone()),
                group: group_name,
                group_tip: None,
                session: session.map(|window| reading(quota, window, now)),
                week: week.map(|window| reading(quota, window, now)),
                resets: read
                    .filter(|window| !window.disabled)
                    .map_or_else(String::new, |window| resets(window, now)),
                resets_tip,
            });
        }
    }
    if lines.is_empty() {
        lines.push(Line {
            group: no_figure(account).into(),
            group_tip: Some(nothing_reported(account)),
            ..Line::default()
        });
    }
    lines
}

/// [`strategy_short`] for an agent's row, after how an automatic action under
/// way or last made stands, so a narrow row cuts the rule before the news; and
/// whether that needs the person. [`strategy_line`] says the whole of it.
pub(super) fn strategy_row(entry: &AgentStrategy) -> (String, bool) {
    let rule = strategy_short(&entry.strategy, entry.target.as_ref());
    let handoff = entry.handoff.as_ref();
    let state = handoff.map(|handoff| handoff.state);
    let news = match state {
        Some(HandoffState::Saving) => "Saving its work",
        Some(HandoffState::Starting) => "Taking action",
        Some(HandoffState::Failed) => "Last action failed",
        Some(HandoffState::Done)
            if handoff.is_some_and(|handoff| handoff.save_skipped.is_some()) =>
        {
            "Work not saved"
        }
        Some(HandoffState::Done | HandoffState::Unknown) | None => "",
    };
    let attention = entry.target_unavailable.is_some() || state == Some(HandoffState::Failed);
    if news.is_empty() {
        (rule, attention)
    } else {
        (format!("{news} \u{b7} {rule}"), attention)
    }
}

/// What a CLI or an agent does when its account runs out, in a few words
/// for a select: "Tell me", "Stop and wait", "Move to Claude Code 3".
pub(super) fn strategy_short(strategy: &Strategy, target: Option<&Target>) -> String {
    match strategy {
        Strategy::NotifyOnly => "Tell me".into(),
        Strategy::StopAndWait => "Stop and wait".into(),
        Strategy::SwitchAccount { .. } | Strategy::SwitchCli { .. } => {
            format!("Move to {}", strategy_target(strategy, target))
        }
    }
}
