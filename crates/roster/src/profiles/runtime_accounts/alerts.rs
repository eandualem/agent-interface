//! What needs the owner's eye on the profile's accounts: how many accounts
//! on each machine (`GET /api/runtime-accounts/attention`), and each one
//! that ran low, ran out, was signed out or could not be checked
//! (`GET /api/runtime-accounts/alerts`).
//!
//! An alert is the home's own record, so one about a machine that is away
//! is still read, marked stale, and can still be dismissed
//! (`POST /api/runtime-accounts/alerts/{id}/dismiss`). The stream sends an
//! alert again under the same ID as it is dismissed or ends
//! (`account.alert`); what begins again is a new alert.
use super::{Connection, Failure, segment};
use serde::Deserialize;

/// How many accounts need the owner's eye, machine by machine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Attention {
    /// The alerts' revision.
    pub revision: u64,
    /// The count over every machine, those away too.
    pub total: u32,
    /// Each machine's count.
    pub by_machine: Vec<MachineAttention>,
}

/// One machine's accounts that need the owner's eye.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MachineAttention {
    /// The machine, by ID.
    pub machine_id: String,
    /// How many of its accounts.
    pub attention_count: u32,
    /// Whether the machine is connected, so the count is current.
    pub online: bool,
}

impl Attention {
    /// The count over the machines that are connected: what is known to
    /// be so now.
    pub fn online(&self) -> u32 {
        self.by_machine
            .iter()
            .filter(|machine| machine.online)
            .map(|machine| machine.attention_count)
            .sum()
    }
}

/// The profile's alerts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Alerts {
    /// Their revision.
    pub revision: u64,
    /// Each alert.
    pub alerts: Vec<Alert>,
}

/// One account's trouble on a machine.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Alert {
    /// Its ID, kept as it is dismissed or ends.
    pub id: String,
    /// What the trouble is.
    pub kind: AlertKind,
    /// Whether it still stands.
    pub state: AlertState,
    /// The machine, by ID.
    pub machine_id: String,
    /// The account.
    pub account_id: String,
    /// The account's CLI.
    pub runtime: String,
    /// The account as last named; none when it never was.
    pub account_label: Option<String>,
    /// The quota window that ran low or out, such as `week`.
    pub window_id: Option<String>,
    /// That window's quota group.
    pub group_id: Option<String>,
    /// The agents that use the account.
    pub dependents: Vec<Dependent>,
    /// When it began, as RFC 3339.
    pub at: String,
    /// Whether the owner can dismiss it.
    pub dismissible: bool,
    /// Whether its machine is away, so it is as last known.
    pub stale: bool,
}

/// What an alert is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    /// Little is left of a quota window.
    Low,
    /// Nothing is left of one.
    Exhausted,
    /// The account's login has ended.
    SignedOut,
    /// The account could not be checked.
    CheckFailed,
    /// A kind this version does not know.
    #[serde(other)]
    Unknown,
}

/// Whether an alert still stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertState {
    /// It stands.
    Active,
    /// The owner dismissed it.
    Dismissed,
    /// The trouble ended.
    Cleared,
    /// A state this version does not know.
    #[serde(other)]
    Unknown,
}

/// An agent that uses an alert's account.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Dependent {
    /// The agent, by name.
    pub agent: String,
    /// Its registration.
    pub registration_id: String,
    /// Whether it is running.
    pub running: bool,
}

impl Connection {
    /// How many accounts need the owner's eye on each of the profile's
    /// machines. Runs on an I/O worker.
    pub fn account_attention(&self) -> Result<Attention, Failure> {
        self.account_read("/api/runtime-accounts/attention")
    }

    /// The profile's alerts, those of machines that are away too. Runs on
    /// an I/O worker.
    pub fn account_alerts(&self) -> Result<Alerts, Failure> {
        self.account_read("/api/runtime-accounts/alerts")
    }

    /// Dismiss the alert `id`, and return it as dismissed. It stays
    /// dismissed until the trouble ends, also for a machine that is away.
    /// Runs on an I/O worker.
    pub fn dismiss_alert(&self, id: &str) -> Result<Alert, Failure> {
        let path = format!("/api/runtime-accounts/alerts/{}/dismiss", segment(id)?);
        self.account_write("POST", &path, None, None)
    }
}
