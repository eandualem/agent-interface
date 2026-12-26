//! Pro's words, by state and by feature. Dates and counts come from Agent
//! Core as they are; the app formats them and never works one out.
use crate::profiles::{Error, ProFailure};
use agent_interface_roster::pro::{Code, Feature, Lapsed, Offer, OfferKind, Plan, Refusal, Status};
use gpui::SharedString;

/// A feature's title and line on the card.
pub(in crate::desktop) struct Topic {
    pub title: &'static str,
    pub line: &'static str,
}

/// What the card says about `feature`, as `pro_required` names it.
pub(in crate::desktop) fn topic(feature: Feature) -> Topic {
    let (title, line) = match feature {
        Feature::Connections => (
            "Connections are part of Pro",
            "Message people on other profiles and share Documents and Sheets with them.",
        ),
        Feature::SecondProfile => (
            "Another profile is part of Pro",
            "A separate home for agents, accounts and skills.",
        ),
        Feature::InactiveProfile => (
            "This profile is locked",
            "It can't be used without Pro. Nothing in it was deleted.",
        ),
        Feature::Machines => (
            "More machines are part of Pro",
            "Run this profile on another computer or a server. Agents, plans and Documents stay \
             in step.",
        ),
        Feature::Other => (
            "This is part of Pro",
            "You can carry on as soon as you are signed in.",
        ),
    };
    Topic { title, line }
}

/// The tinted note on a Free person's way into `feature`, before anything
/// is pressed: what needs Pro, and Agent Interface Core's offer.
pub(in crate::desktop) fn note(feature: Feature, offer: Option<&Offer>) -> String {
    let title = topic(feature).title;
    let Some(offer) = offer else {
        return format!("{title}.");
    };
    if offer.kind != OfferKind::Founding {
        return format!("{title}. {}", offer_line(offer));
    }
    let left = match offer.days_left {
        Some(0) => " Last day.".to_owned(),
        Some(1) => " 1 day left.".to_owned(),
        Some(days) => format!(" {days} days left."),
        None => String::new(),
    };
    format!("{title}. Founding Members: first month free, no credit card.{left}")
}

/// The same, as a sentence of a view that is empty for want of Pro.
pub(in crate::desktop) fn invitation(feature: Feature, offer: Option<&Offer>) -> String {
    let title = topic(feature).title;
    match offer {
        Some(offer) if offer.kind == OfferKind::Founding => {
            let left = match offer.days_left {
                Some(0) => ", and today is the last day to join".to_owned(),
                Some(1) => ", and there is 1 day left to join".to_owned(),
                Some(days) => format!(", and there are {days} days left to join"),
                None => String::new(),
            };
            format!("{title}. Founding Members get the first month free{left}. No credit card.")
        }
        _ => note(feature, offer),
    }
}

/// The line under every invitation and every ending.
pub(in crate::desktop) const KEEP: &str = "When the trial ends, a main profile created on this \
     computer stays usable here. Nothing is deleted.";

/// What stops when Pro ends, said before it does.
pub(in crate::desktop) const WHEN_ENDS: &str = "Then a main profile created on this computer stays \
     usable here. Other profiles can lock, and machines and Connections can stop. Nothing is deleted.";

/// What stops when Pro ends, said to a person on Free.
pub(in crate::desktop) const WHEN_ENDS_FREE: &str = "When Pro ends, a main profile created on this \
     computer stays usable here. Other profiles can lock, and machines and Connections can stop. \
     Nothing is deleted.";

/// What Pro adds, on Settings › Pro.
pub(in crate::desktop) const TRY_PRO: &str = "Keep separate profiles for separate work, run one \
     profile across your machines, and connect with other people to message and share Documents \
     and Sheets.";

/// What stopped when Pro ended.
pub(in crate::desktop) const ENDED: &str = "Locked profiles can't be used. Nothing was deleted.";

/// Only what Core counted when Pro ended. The main profile can itself be locked.
pub(super) fn lapsed(counts: Option<&Lapsed>) -> String {
    let mut parts = Vec::new();
    if let Some(counts) = counts {
        for (n, item, state) in [
            (counts.locked_profiles, "profile", "locked"),
            (counts.stopped_machines, "machine", "stopped"),
            (counts.paused_connections, "Connection", "paused"),
        ] {
            match n {
                0 => (),
                1 => parts.push(format!("1 {item} is {state}.")),
                _ => parts.push(format!("{n} {item}s are {state}.")),
            }
        }
    }
    parts.push("Nothing was deleted.".to_owned());
    parts.join(" ")
}

/// An offer's headline and its count, for the tinted block; `None` for a
/// plain offer, which is one line.
pub(in crate::desktop) fn offer_head(offer: &Offer) -> Option<(&'static str, Option<String>)> {
    (offer.kind == OfferKind::Founding).then(|| {
        let left = offer.days_left.map(|days| match days {
            0 => "Last day".to_owned(),
            1 => "1 day left".to_owned(),
            days => format!("{days} days left"),
        });
        ("Become a Founding Member", left)
    })
}

/// An offer's sentence: what the person gets, and until when to join.
pub(in crate::desktop) fn offer_line(offer: &Offer) -> String {
    match offer.kind {
        OfferKind::Founding => {
            let closes = offer
                .closes_on
                .as_deref()
                .map(|on| format!(" Closes {}.", day(on)))
                .unwrap_or_default();
            format!("Your first month of Pro is free. No credit card.{closes}")
        }
        _ => match offer.trial_days {
            Some(days) => format!("Free for {days} days. No credit card."),
            None => "Free to try. No credit card.".to_owned(),
        },
    }
}

/// The title and line once signed in with Pro on. A sign-in on another machine
/// finds a plan that has long been running, and nothing tells the two apart:
/// it never says that something started.
pub(in crate::desktop) fn welcome(status: &Status) -> (&'static str, String) {
    if status.plan != Plan::ProTrial {
        return ("Pro is on", String::new());
    }
    let until = status.expires_at.as_deref().map(day);
    if status.founding_member == Some(true) {
        let line = until.map_or_else(
            || "Your first month of Pro is free.".to_owned(),
            |until| format!("Your first month of Pro is free, until {until}."),
        );
        return ("Welcome, Founding Member", line);
    }
    (
        "Pro Trial is on",
        until.map_or_else(String::new, |until| format!("Free until {until}.")),
    )
}

/// A date, such as `2026-12-31` or an RFC 3339 time, as "December 31", with
/// its year only when it is not this one.
pub(in crate::desktop) fn day(at: &str) -> String {
    let date = chrono::DateTime::parse_from_rfc3339(at)
        .map(|at| at.with_timezone(&chrono::Local).date_naive())
        .or_else(|_| chrono::NaiveDate::parse_from_str(at, "%Y-%m-%d"));
    let Ok(date) = date else {
        return at.to_owned();
    };
    if chrono::Datelike::year(&date) == chrono::Datelike::year(&chrono::Local::now()) {
        date.format("%B %-d").to_string()
    } else {
        date.format("%B %-d, %Y").to_string()
    }
}

/// "N days left" for a pill, as Agent Interface Core counts them.
pub(in crate::desktop) fn left(days: u32) -> String {
    match days {
        0 => "Last day".to_owned(),
        1 => "1 day left".to_owned(),
        days => format!("{days} days left"),
    }
}

/// "N days left", as Agent Interface Core counts them.
pub(in crate::desktop) fn days_left(days: u32) -> String {
    match days {
        0 => "Today is the last day.".to_owned(),
        1 => "1 day left.".to_owned(),
        days => format!("{days} days left."),
    }
}

/// Why the plan could not be read.
pub(in crate::desktop) fn unread(failure: &ProFailure) -> SharedString {
    match failure {
        ProFailure::Refused(refusal) => refused(refusal).into(),
        ProFailure::Unreachable => {
            "Can't reach Agent Interface Core, so the plan couldn't be read. Nothing was changed."
                .into()
        }
        ProFailure::Failed(Error::CommandFailed | Error::Profile(_)) => {
            "This Agent Interface Core has no Pro yet. Update it to sign up.".into()
        }
        _ => "Agent Interface Core didn't answer. Check again in a moment.".into(),
    }
}

/// Why a `pro` command did not succeed, when Agent Interface Core did not refuse it.
pub(in crate::desktop) fn unavailable(failure: &ProFailure) -> SharedString {
    match failure {
        ProFailure::Refused(refusal) => refused(refusal).into(),
        ProFailure::Unreachable => {
            "Can't reach Agent Interface Core, so nothing was started or changed.".into()
        }
        ProFailure::Unknown => {
            "Agent Interface Core didn't say whether that worked. Check the plan \
            before trying again."
                .into()
        }
        // The plan was read, so this Agent Interface Core has Pro: the request failed.
        ProFailure::Failed(Error::CommandFailed | Error::Profile(_)) => {
            "Agent Interface Core couldn't do that. Try again.".into()
        }
        // A request that ran out of time may still have been carried out.
        ProFailure::Failed(Error::TimedOut) => unavailable(&ProFailure::Unknown),
        ProFailure::Failed(_) => "Agent Interface Core couldn't be asked. Try again.".into(),
    }
}

/// The sentence a refusal from a `pro` command is shown with.
pub(in crate::desktop) fn refused(refusal: &Refusal) -> String {
    match &refusal.code {
        Code::InvalidCode => "That code didn't match. Check it and try again.".into(),
        Code::RateLimited => "Too many tries. Try again later.".into(),
        Code::SignupClosed => "Pro sign-up isn't open yet.".into(),
        Code::SignupUnavailable => {
            "Agent Interface Core couldn't reach the sign-up service. Check the connection and try again."
                .into()
        }
        Code::ProRequired => refusal.message.clone().unwrap_or_else(|| {
            topic(refusal.feature.unwrap_or(Feature::Other))
                .title
                .into()
        }),
        Code::Other(code) => refusal
            .message
            .clone()
            .unwrap_or_else(|| format!("Agent Interface Core refused this ({code}).")),
    }
}
