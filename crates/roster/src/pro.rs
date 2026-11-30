//! Agent Backbone's Pro status and refusals, as its command line prints
//! them. Agent Backbone holds the licence and enforces every limit; the app
//! only reads these bodies to show the plan and to explain a refusal.

use serde::Deserialize;

/// The plan an account is on. Without sign-up, the plan is `Free`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Plan {
    /// No sign-up: one profile on one machine.
    Free,
    /// The free month of Pro after sign-up.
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
    /// Sign-up takes an email and a code.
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

/// The body of `backbone pro status --json`, and of a successful verify.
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
    /// The main profile's ID, which stays usable without Pro.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub main_profile: Option<String>,
    /// Whether sign-up is open; `None` from an Agent Backbone that doesn't say.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub signup: Option<Signup>,
}

impl Status {
    /// Whether Agent Backbone says sign-up isn't open yet.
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
    /// Using a profile other than the main one.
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
    /// What needs Pro, in one sentence.
    pub fn needs_pro(self) -> &'static str {
        match self {
            Feature::SecondProfile => "Another profile needs Pro.",
            Feature::InactiveProfile => {
                "This profile is locked without Pro. Your main profile stays fully usable."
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
    /// The email address was not accepted.
    InvalidEmail,
    /// The sign-up code was wrong.
    InvalidCode,
    /// The sign-up code is no longer valid.
    CodeExpired,
    /// Too many tries; wait before the next.
    TooManyAttempts,
    /// Agent Backbone could not reach the sign-up service.
    SignupUnavailable,
    /// Pro sign-up isn't open yet.
    SignupClosed,
    /// The accepted terms are older than the ones in force.
    TermsOutdated,
    /// A code this app does not know.
    Other(String),
}

impl Code {
    fn of(code: &str) -> Code {
        match code {
            "pro_required" => Code::ProRequired,
            "invalid_email" => Code::InvalidEmail,
            "invalid_code" => Code::InvalidCode,
            "code_expired" => Code::CodeExpired,
            "too_many_attempts" => Code::TooManyAttempts,
            "signup_unavailable" => Code::SignupUnavailable,
            "signup_closed" => Code::SignupClosed,
            "terms_outdated" => Code::TermsOutdated,
            other => Code::Other(other.to_owned()),
        }
    }
}

/// A refusal's `{"detail": {...}}` body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// What was refused.
    pub code: Code,
    /// For `pro_required`, the feature that needs Pro.
    pub feature: Option<Feature>,
    /// Agent Backbone's own sentence, when it gave one.
    pub message: Option<String>,
    /// For a wrong code, the tries left.
    pub tries_left: Option<u32>,
    /// For too many attempts, the seconds to wait.
    pub retry_after: Option<u64>,
}

impl Refusal {
    /// Parses a refusal body, or `None` when it is not one.
    pub fn parse(bytes: &[u8]) -> Option<Refusal> {
        #[derive(Deserialize)]
        struct Body {
            detail: Detail,
        }
        #[derive(Deserialize)]
        struct Detail {
            code: String,
            #[serde(default, deserialize_with = "crate::lenient")]
            feature: Option<Feature>,
            #[serde(default, deserialize_with = "crate::lenient")]
            message: Option<String>,
            #[serde(default, deserialize_with = "crate::lenient")]
            tries_left: Option<u32>,
            #[serde(default, deserialize_with = "crate::lenient")]
            retry_after: Option<u64>,
        }
        let detail = serde_json::from_slice::<Body>(bytes).ok()?.detail;
        Some(Refusal {
            code: Code::of(&detail.code),
            feature: detail.feature,
            message: detail.message.filter(|message| !message.trim().is_empty()),
            tries_left: detail.tries_left,
            retry_after: detail.retry_after,
        })
    }

    /// The feature, when this refusal says the action needs Pro.
    pub fn pro_required(&self) -> Option<Feature> {
        (self.code == Code::ProRequired).then(|| self.feature.unwrap_or(Feature::Other))
    }
}

#[cfg(test)]
mod tests;
