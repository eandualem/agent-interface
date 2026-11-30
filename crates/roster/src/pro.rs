//! Agent Backbone's Pro status and refusals, as its command line prints
//! them. Agent Backbone holds the licence and enforces every limit; the app
//! only reads these bodies to show the plan and to explain a refusal.

use serde::Deserialize;

/// The plan an account is on. Without sign-up, the plan is `Free`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Plan {
    Free,
    ProTrial,
    Pro,
    Owner,
    #[serde(other)]
    Unknown,
}

/// Where the plan stands: `Expiring` in its last 7 days.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Active,
    Expiring,
    Expired,
    #[serde(other)]
    Unknown,
}

/// What the plan allows. `None` is no limit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Limits {
    #[serde(default, deserialize_with = "crate::lenient")]
    pub profiles: Option<u32>,
    #[serde(default, deserialize_with = "crate::lenient")]
    pub machines: Option<u32>,
    #[serde(default)]
    pub connections: bool,
}

/// The body of `backbone pro status --json`, and of a successful verify.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Status {
    pub plan: Plan,
    #[serde(rename = "state")]
    pub standing: Standing,
    #[serde(default, deserialize_with = "crate::lenient")]
    pub expires_at: Option<String>,
    #[serde(default, deserialize_with = "crate::lenient")]
    pub days_left: Option<u32>,
    #[serde(default, deserialize_with = "crate::lenient")]
    pub email: Option<String>,
    #[serde(default, deserialize_with = "crate::lenient")]
    pub account_id: Option<String>,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default, deserialize_with = "crate::lenient")]
    pub main_profile: Option<String>,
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
    SecondProfile,
    InactiveProfile,
    Machines,
    Connections,
    #[serde(other)]
    Other,
}

/// A refusal's code. The app keys what it shows off the code and feature,
/// never off the message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Code {
    ProRequired,
    InvalidEmail,
    InvalidCode,
    CodeExpired,
    TooManyAttempts,
    SignupUnavailable,
    TermsOutdated,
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
            "terms_outdated" => Code::TermsOutdated,
            other => Code::Other(other.to_owned()),
        }
    }
}

/// A refusal's `{"detail": {...}}` body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub code: Code,
    pub feature: Option<Feature>,
    pub message: Option<String>,
    pub tries_left: Option<u32>,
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
