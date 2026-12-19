//! What each agent does when its account runs low, runs out or is signed
//! out: only tell the owner, stop and wait, or move to another account or
//! CLI. Read for the whole profile with
//! `GET /api/runtime-accounts/strategies`; the owner sets one agent's with
//! `PUT /api/agents/{name}/account-strategy` and puts it back to telling
//! only with `DELETE`.
//!
//! A change names the strategies' revision it was drawn up against. Core's
//! refusal of an older one carries the agent's strategy as it stands, and
//! of a target the agent can't move to, the ones it can.
use super::{Connection, Failure, agent_path, decode};
use serde::{Deserialize, Serialize};

/// Every agent's strategy.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Strategies {
    /// Their revision, which a change names.
    pub revision: u64,
    /// Each agent's.
    pub strategies: Vec<AgentStrategy>,
}

/// One agent's strategy, and where it could move.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AgentStrategy {
    /// The agent, by name.
    pub agent: String,
    /// Its registration.
    pub registration_id: String,
    /// Its machine, by ID.
    pub machine_id: String,
    /// What it does.
    pub strategy: Strategy,
    /// When it does it.
    pub trigger: Trigger,
    /// How long it is given to save its work first, in seconds.
    pub grace_seconds: u32,
    /// Where it moves, as named now; none for a strategy that moves
    /// nowhere.
    pub target: Option<Target>,
    /// Why it can't move there now.
    pub target_unavailable: Option<Unavailable>,
    /// Where it could move.
    pub valid_targets: Vec<ValidTarget>,
    /// The move under way or last made.
    pub handoff: Option<Handoff>,
}

/// What an agent does when its account gives out. Core's closed set: a
/// strategy of any other kind is not read as one of these.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Strategy {
    /// Tell the owner, and go on.
    NotifyOnly,
    /// Stop until the owner starts it again.
    StopAndWait,
    /// Start again on another account of its CLI.
    SwitchAccount {
        /// The account.
        target_account_id: String,
    },
    /// Start again on another CLI.
    SwitchCli {
        /// The CLI.
        runtime: String,
        /// The model it runs there.
        model: String,
        /// The account there.
        target_account_id: String,
    },
}

/// When a strategy acts. Sent with only the conditions that are set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Trigger {
    /// At this much of a quota window used, from 1 to 100.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_pct: Option<u8>,
    /// When nothing is left of one.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub exhausted: bool,
    /// When the account's login has ended.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub expired_login: bool,
}

impl Trigger {
    fn unset(&self) -> bool {
        *self == Self::default()
    }
}

/// Where a strategy moves its agent.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Target {
    /// The CLI.
    pub runtime: String,
    /// The account.
    pub account_id: String,
    /// The account's name.
    pub label: String,
    /// The model, when the strategy names one.
    pub model: Option<String>,
}

/// Why an agent can't move to its strategy's account now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unavailable {
    /// Its login has ended.
    SignedOut,
    /// It is being removed.
    Retiring,
    /// Core does not keep it.
    NotManaged,
    /// It is gone.
    Removed,
    /// The agent runs another CLI than the one the strategy was made for.
    CliChanged,
    /// The agent is on that account already.
    CurrentAccount,
    /// Nothing is left of its quota.
    Exhausted,
    /// A reason this version does not know.
    #[serde(other)]
    Unknown,
}

/// An account an agent could move to.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ValidTarget {
    /// The CLI.
    pub runtime: String,
    /// The account.
    pub account_id: String,
    /// The account's name.
    pub label: String,
    /// The models the agent could run there.
    pub models: Vec<String>,
}

/// An agent's move to its strategy's account.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Handoff {
    /// How far it has come.
    pub state: HandoffState,
    /// Why it failed.
    pub reason: Option<String>,
    /// Why the agent was not given time to save its work first; none when
    /// it was.
    pub save_skipped: Option<SaveSkipped>,
}

/// Why an agent's work was not saved before its move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveSkipped {
    /// Its provider already refused it, so it could not have saved.
    ProviderBlocked,
    /// A reason this version does not know.
    #[serde(other)]
    Unknown,
}

/// How far a move has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffState {
    /// The agent is saving its work.
    Saving,
    /// It is starting on the other account.
    Starting,
    /// It moved.
    Done,
    /// It did not.
    Failed,
    /// A state this version does not know.
    #[serde(other)]
    Unknown,
}

/// The strategy the owner sets for an agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Choice {
    /// What it does.
    pub strategy: Strategy,
    /// When; Core takes none set as no condition.
    #[serde(skip_serializing_if = "Trigger::unset")]
    pub trigger: Trigger,
    /// The grace in seconds; Core's own when none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grace_seconds: Option<u32>,
}

/// An agent's strategy as a change left it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    /// The strategies' revision with the change.
    pub revision: u64,
    /// The agent's strategy.
    pub entry: AgentStrategy,
}

impl Saved {
    /// Read one from the answer to a save or an `account.strategy` event:
    /// the entry with the revision beside its fields.
    pub(super) fn read(body: &[u8]) -> Result<Self, Failure> {
        #[derive(Deserialize)]
        struct Revision {
            revision: u64,
        }
        Ok(Self {
            revision: decode::<Revision>(body)?.revision,
            entry: decode(body)?,
        })
    }
}

impl Connection {
    /// Every agent's strategy, over all the profile's machines. Runs on an
    /// I/O worker.
    pub fn account_strategies(&self) -> Result<Strategies, Failure> {
        self.account_read("/api/runtime-accounts/strategies")
    }

    /// Set `agent`'s strategy to `choice`, drawn up against the revision
    /// `expected`. Runs on an I/O worker.
    pub fn save_strategy(
        &self,
        agent: &str,
        choice: &Choice,
        expected: u64,
    ) -> Result<Saved, Failure> {
        let mut body = serde_json::to_value(choice).map_err(|_| super::Error::Invalid)?;
        body["expected_revision"] = expected.into();
        self.strategy_write("PUT", &agent_path(agent, "account-strategy")?, Some(body))
    }

    /// Put `agent`'s strategy back to only telling the owner. Runs on an
    /// I/O worker.
    pub fn clear_strategy(&self, agent: &str, expected: u64) -> Result<Saved, Failure> {
        let path = agent_path(agent, "account-strategy")?;
        let path = format!("{path}?expected_revision={expected}");
        self.strategy_write("DELETE", &path, None)
    }

    fn strategy_write(
        &self,
        method: &'static str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<Saved, Failure> {
        let response = self.account_send(method, path, body, None)?;
        Saved::read(&response.body)
    }
}
