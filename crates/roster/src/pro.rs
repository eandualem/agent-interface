//! Agent Interface Core's Pro status and refusals, as its command line prints
//! them. Agent Interface Core holds the licence and enforces every limit; the app
//! only reads these bodies to show the plan and to explain a refusal.

use serde::Deserialize;

/// The plan an account is on. Without sign-up, the plan is `Free`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Plan {
    /// No sign-up: one profile on one machine.
    Free,
    /// The free trial of Pro after sign-up.
    ProTrial,
    /// Paid Pro.
    Pro,
    /// The owner's licence, which does not expire.
    Owner,
    /// A plan this app does not know.
    #[serde(other)]
    Unknown,
}

/// Where the plan stands: `Expiring` in its last 7 days.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    /// In force.
    Active,
    /// In force, in its last 7 days.
    Expiring,
    /// Ended.
    Expired,
    /// A standing this app does not know.
    #[serde(other)]
    Unknown,
}

/// Whether Pro sign-up is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signup {
    /// Sign-in on the website is open.
    Open,
    /// Sign-up isn't open yet.
    Closed,
    /// A value this app does not know.
    #[serde(other)]
    Unknown,
}

/// What the plan allows. `None` is no limit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Limits {
    /// The most profiles on a machine.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub profiles: Option<u32>,
    /// The most machines in a profile.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub machines: Option<u32>,
    /// Whether Connections with other people's profiles work.
    #[serde(default)]
    pub connections: bool,
}

/// The body of `agent-interface pro status --json`, and of a completed sign-in.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Status {
    /// The account's plan.
    pub plan: Plan,
    /// Where the plan stands.
    #[serde(rename = "state")]
    pub standing: Standing,
    /// When the plan ends, in RFC 3339 UTC; `None` when it does not.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub expires_at: Option<String>,
    /// Whole days left, rounded up; 0 on the last day.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub days_left: Option<u32>,
    /// The account's email, after sign-up.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub email: Option<String>,
    /// The account's ID, after sign-up.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub account_id: Option<String>,
    /// What the plan allows.
    #[serde(default)]
    pub limits: Limits,
    /// The recorded main profile's ID, even when it is locked.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub main_profile: Option<String>,
    /// Whether sign-up is open; `None` from an Agent Interface Core that doesn't say.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub signup: Option<Signup>,
    /// The offer sign-up starts now; `None` when Agent Interface Core names none.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub offer: Option<Offer>,
    /// Whether the account joined while the Founding Member offer ran;
    /// `None` when Agent Interface Core does not say. For display only.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub founding_member: Option<bool>,
    /// Whether Pro can be bought now; `None` from an Agent Interface Core that
    /// doesn't say, which counts as no.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub billing_open: Option<bool>,
    /// What stopped when Pro ended; `None` unless it has.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub lapsed: Option<Lapsed>,
}

/// What waits for Pro to come back, as Agent Interface Core counts it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Lapsed {
    /// Profiles locked on this machine, including a joined main without coverage.
    #[serde(default)]
    pub locked_profiles: u32,
    /// Machines stopped, still joined.
    #[serde(default)]
    pub stopped_machines: u32,
    /// Connections paused.
    #[serde(default)]
    pub paused_connections: u32,
}

/// Which offer sign-up starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OfferKind {
    /// The Founding Member offer: the first month free, until it closes.
    Founding,
    /// The standard free trial.
    Standard,
    /// An offer this app does not know.
    #[serde(other)]
    Unknown,
}

/// The offer Agent Interface Core reports. The app shows its dates and counts
/// and never works one out.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Offer {
    /// Which offer it is.
    pub kind: OfferKind,
    /// The last day to join, such as `2026-12-31`, for an offer that closes.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub closes_on: Option<String>,
    /// Whole days left to join; 0 on the last day.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub days_left: Option<u32>,
    /// How many days the free trial lasts.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub trial_days: Option<u32>,
}

impl Status {
    /// Whether Agent Interface Core says sign-up isn't open yet.
    pub fn signup_closed(&self) -> bool {
        self.signup == Some(Signup::Closed)
    }
}

impl Status {
    /// Parses a status body, or `None` when it is not one.
    pub fn parse(bytes: &[u8]) -> Option<Status> {
        serde_json::from_slice(bytes).ok()
    }

    /// Whether the account has Pro now: a trial, Pro or the owner's licence
    /// that has not expired.
    pub fn is_pro(&self) -> bool {
        matches!(self.plan, Plan::ProTrial | Plan::Pro | Plan::Owner)
            && self.standing != Standing::Expired
    }

    /// Whether the last-days banner shows: Pro that is about to end.
    pub fn is_expiring(&self) -> bool {
        matches!(self.plan, Plan::ProTrial | Plan::Pro) && self.standing == Standing::Expiring
    }
}

/// The feature a `pro_required` refusal is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    /// Making another profile on this machine.
    SecondProfile,
    /// Using a locked profile, which can be the main one if joined here.
    InactiveProfile,
    /// Adding a machine to a profile.
    Machines,
    /// Connections with other people's profiles.
    Connections,
    /// A feature this app does not know.
    #[serde(other)]
    Other,
}

impl Feature {
    /// What needs Pro.
    pub fn needs_pro(self) -> &'static str {
        match self {
            Feature::SecondProfile => "Another profile needs Pro.",
            Feature::InactiveProfile => {
                "This profile is locked without Pro. Nothing in it was deleted."
            }
            Feature::Machines => "Adding a machine to a profile needs Pro.",
            Feature::Connections => "Connections with other people need Pro.",
            Feature::Other => "This needs Pro.",
        }
    }
}

/// A refusal's code. The app keys what it shows off the code and feature,
/// never off the message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Code {
    /// The action needs Pro.
    ProRequired,
    /// The pasted sign-in code was wrong.
    InvalidCode,
    /// Too many tries; wait before the next.
    RateLimited,
    /// Agent Interface Core could not reach the sign-up service.
    SignupUnavailable,
    /// Pro sign-up isn't open yet.
    SignupClosed,
    /// A code this app does not know.
    Other(String),
}

impl Code {
    fn of(code: &str) -> Code {
        match code {
            "pro_required" => Code::ProRequired,
            "invalid_code" => Code::InvalidCode,
            "rate_limited" => Code::RateLimited,
            "signup_unavailable" => Code::SignupUnavailable,
            "signup_closed" => Code::SignupClosed,
            other => Code::Other(other.to_owned()),
        }
    }
}

/// A refusal's `{"detail": {...}}` body, or a failed sign-in's `error`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// What was refused.
    pub code: Code,
    /// For `pro_required`, the feature that needs Pro.
    pub feature: Option<Feature>,
    /// Agent Interface Core's own sentence, when it gave one.
    pub message: Option<String>,
}

#[derive(Deserialize)]
struct Detail {
    code: String,
    #[serde(default, deserialize_with = "crate::lenient")]
    feature: Option<Feature>,
    #[serde(default, deserialize_with = "crate::lenient")]
    message: Option<String>,
}

impl From<Detail> for Refusal {
    fn from(detail: Detail) -> Refusal {
        Refusal {
            code: Code::of(&detail.code),
            feature: detail.feature,
            message: detail.message.filter(|message| !message.trim().is_empty()),
        }
    }
}

impl Refusal {
    /// Parses a refusal body, or `None` when it is not one.
    pub fn parse(bytes: &[u8]) -> Option<Refusal> {
        Some(
            serde_json::from_slice::<crate::DetailBody<Detail>>(bytes)
                .ok()?
                .detail
                .into(),
        )
    }

    /// The feature, when this refusal says the action needs Pro.
    pub fn pro_required(&self) -> Option<Feature> {
        (self.code == Code::ProRequired).then(|| self.feature.unwrap_or(Feature::Other))
    }
}

/// The body of `agent-interface pro login start --json`: a sign-in on the website.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LoginStart {
    /// The sign-in's ID, for its later `login` commands.
    pub login_id: String,
    /// The page to open in the browser.
    pub authorize_url: String,
}

impl LoginStart {
    /// Parses a start body, or `None` when it is not one or its page is not
    /// a web page: the app opens only http and https links.
    pub fn parse(bytes: &[u8]) -> Option<LoginStart> {
        serde_json::from_slice::<LoginStart>(bytes)
            .ok()
            .filter(|start| {
                start.authorize_url.starts_with("https://")
                    || start.authorize_url.starts_with("http://")
            })
    }
}

/// Where a sign-in stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginState {
    /// Waiting for the browser.
    Pending,
    /// Signed in: the status is the new plan.
    Completed,
    /// Ended without signing in.
    Failed,
    /// Cancelled.
    Cancelled,
    /// Ran out of time.
    Expired,
    /// A state this app does not know: still waiting, as far as it can tell.
    #[serde(other)]
    Unknown,
}

/// The body of `agent-interface pro login status --json ID`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginStatus {
    /// Where the sign-in stands.
    pub state: LoginState,
    /// The plan, once signed in.
    pub status: Option<Status>,
    /// Why it ended, when it failed.
    pub error: Option<Refusal>,
}

impl LoginStatus {
    /// Parses a login status body, or `None` when it is not one.
    pub fn parse(bytes: &[u8]) -> Option<LoginStatus> {
        #[derive(Deserialize)]
        struct Body {
            state: LoginState,
            #[serde(default, deserialize_with = "crate::lenient")]
            status: Option<Status>,
            #[serde(default, deserialize_with = "crate::lenient")]
            error: Option<Detail>,
        }
        let body = serde_json::from_slice::<Body>(bytes).ok()?;
        Some(LoginStatus {
            state: body.state,
            status: body.status,
            error: body.error.map(Refusal::from),
        })
    }
}

#[cfg(test)]
mod tests;
