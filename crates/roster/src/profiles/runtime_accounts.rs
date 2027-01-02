//! Agent Interface Core's runtime accounts: the subscription logins each CLI
//! keeps on a machine, which agent uses which, and what is left on each.
//!
//! One machine is read at a time with `GET /api/runtime-accounts?machine={id}`.
//! The owner changes it with the routes under that prefix: renaming an
//! account (`PATCH /{id}`), making it the default (`POST /{id}/make-default`),
//! pinning an agent to one (`PUT /bindings/{registration_id}`), removing it
//! (`DELETE /{id}`), signing in (`/sign-ins`) and installing a CLI the
//! machine lacks (`POST /install`).
//!
//! Every change but a sign-in names the `config_revision` it was drawn up
//! against, and Core refuses it once that has moved on. The stream says only
//! that a machine's accounts changed (`account.changed`); the snapshot is read
//! again for what changed. A top-level orchestrator can also read accounts
//! and choose the default. Only the owner can set automatic switching.
//!
//! Alerts tell the owner which accounts need attention.
use super::{Connection, Error, access::agent_path, parse, successful};
use crate::{RESPONSE_LIMIT, transport::local, views::encode};
use serde::{Deserialize, Serialize};
use serde_json::Value;

mod alerts;
mod plans;
mod switching;
pub use alerts::{Alert, AlertKind, AlertState, Alerts, Attention, Dependent, MachineAttention};
pub use plans::Plan;
pub use switching::{AutoSwitch, DefaultSwitching, LastDefaultSwitch, SwitchBy};

/// The push-stream subscription for runtime accounts and alerts.
pub const ACCOUNTS_STREAM_PATH: &str = "/api/stream?kinds=account.changed,account.alert,resync";

/// A machine's accounts and agents.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Snapshot {
    /// The machine, by ID.
    pub machine: String,
    /// Its name for people.
    #[serde(default)]
    pub machine_name: Option<String>,
    /// Moves on with every change on the machine that shows.
    pub revision: u64,
    /// Moves on with every change of the owner's choices, which each change
    /// names as its `expected_revision`.
    pub config_revision: u64,
    /// Each CLI's accounts; required, since a missing list would read as
    /// accounts removed.
    pub runtimes: Vec<Pool>,
    /// Which account each agent uses now and next.
    #[serde(default)]
    pub agents: Vec<Binding>,
    /// How many things need the owner, for the status bar's dot.
    #[serde(default)]
    pub attention_count: u32,
}

impl Snapshot {
    /// The account `id`, of any CLI.
    pub fn account(&self, id: &str) -> Option<&Account> {
        self.runtimes
            .iter()
            .flat_map(|pool| &pool.items)
            .find(|account| account.id == id)
    }

    /// Whether an account of `runtime` already kept can be signed in to
    /// again from the app on this (`local`) or a remote machine.
    pub fn renewable(&self, runtime: &str, local: bool) -> bool {
        self.runtimes
            .iter()
            .any(|pool| pool.runtime == runtime && pool.can_renew(local))
    }
}

/// One CLI's accounts on the machine.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Pool {
    /// The CLI, such as `claude` or `codex`.
    pub runtime: String,
    /// The account its agents follow unless pinned or inheriting another account.
    #[serde(default)]
    pub default_account_id: Option<String>,
    /// Both fields must be present, even when their values are null.
    #[serde(flatten)]
    pub switching: Option<DefaultSwitching>,
    /// What Core can do for this CLI.
    #[serde(default)]
    pub capabilities: Capabilities,
    /// Core installing the CLI on the machine: under way, or failed when last
    /// tried. Nothing otherwise, and for a state this version doesn't know.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub install: Option<Install>,
    /// Its accounts; required, like `runtimes`.
    pub items: Vec<Account>,
}

impl Pool {
    /// Remote sign-in also requires the machine's explicit support.
    pub fn can_sign_in(&self, local: bool) -> bool {
        self.capabilities.sign_in && (local || self.capabilities.remote_sign_in == Some(true))
    }

    /// Whether no agent can start in this CLI on the machine, sandboxed or
    /// not. One without an account can: it signs in in its terminal.
    pub fn cannot_start(&self) -> bool {
        self.capabilities.managed_modes.is_empty()
    }

    /// Whether an existing account of this CLI can be renewed from the app.
    pub fn can_renew(&self, local: bool) -> bool {
        self.can_sign_in(local) && self.capabilities.renew.supported
    }

    /// Whether the CLI is missing on the machine and Core can install it
    /// there, or is doing so now.
    pub fn can_install(&self) -> bool {
        self.install == Some(Install::Running)
            || self
                .capabilities
                .install
                .as_ref()
                .is_some_and(|install| install.supported)
    }

    /// Whether an account of this CLI can be added from this (`local`) or
    /// another machine, where it is missing once it is installed.
    pub fn can_add(&self, local: bool) -> bool {
        self.can_sign_in(local) || self.can_install()
    }

    /// Whether a sign-in to this CLI may say that the owner can choose a
    /// plan in it. Core offers that for Antigravity alone, and one that
    /// doesn't list it refuses a start that says so.
    pub fn can_choose_plan(&self) -> bool {
        self.runtime == "antigravity" && self.capabilities.plan_choice == Some(true)
    }
}

/// Where Core stands with installing a CLI on a machine.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Install {
    /// Its official installer is being fetched or runs.
    Running,
    /// The last try failed.
    Failed {
        /// Why, such as `download_failed` or `not_found_after`.
        #[serde(default)]
        reason: Option<String>,
        /// The last lines its installer wrote, when it wrote any.
        #[serde(default)]
        detail: Option<String>,
    },
}

/// Whether Core can install a CLI on a machine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Installable {
    /// It is missing there, and Core can.
    pub supported: bool,
}

/// What Core can do for a CLI's accounts; a missing one cannot be done.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Capabilities {
    /// Its agents can run on an account Core keeps.
    pub managed: bool,
    /// The launch modes proven to keep one login per account.
    pub managed_modes: Vec<String>,
    /// Why its agents can't start sandboxed there; none where they can.
    pub confinement_reason: Option<String>,
    /// How OpenCode stands on a machine that can't sandbox it; none for
    /// any other CLI.
    pub opencode_unconfined: Option<Unconfined>,
    /// What the owner should know of this CLI there, by Core's names, such
    /// as `quota_provider_unsupported`.
    pub caveats: Vec<String>,
    /// An account can be signed in to from the app.
    pub sign_in: bool,
    /// Explicit support for new operator sign-ins from another machine.
    #[serde(deserialize_with = "crate::lenient")]
    pub remote_sign_in: Option<bool>,
    /// Explicit support for choosing the account's plan in a sign-in.
    #[serde(deserialize_with = "crate::lenient")]
    pub plan_choice: Option<bool>,
    /// Whether an account already kept can be signed in to again.
    #[serde(deserialize_with = "renew")]
    pub renew: Renew,
    /// Whether the CLI can be installed there; none from a Core that can't.
    #[serde(deserialize_with = "crate::lenient")]
    pub install: Option<Installable>,
    /// An agent can be pinned to an account.
    pub pin: bool,
    /// What is left can be read.
    pub quota: bool,
    /// Why some of these can't be done, such as `not_installed` or
    /// `unsupported_version`; `runtime_unsupported` from a Core that names
    /// no cause.
    pub reason: Option<String>,
    /// The CLI's version on the machine, when Core read one.
    pub installed_version: Option<String>,
    /// The oldest version of the CLI Core keeps accounts for there.
    pub minimum_version: Option<String>,
    /// Why an account can't be added from another machine, such as
    /// `peer_too_old`.
    pub remote_sign_in_reason: Option<String>,
}

/// OpenCode on a machine that can't sandbox it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Unconfined {
    /// `off`, `opted_in`, or `unverified` when Core could not check the
    /// listener it opens.
    pub state: String,
    /// What running it so exposes, such as `loopback_listener`.
    pub warning: Option<String>,
}

/// Whether a CLI's accounts can be signed in to again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Renew {
    /// They can.
    pub supported: bool,
    /// Why not, such as `renew_unsupported`.
    pub reason: Option<String>,
}

/// Core's `renew` is an object; serde's derive alone would also take an
/// array of its fields in order.
fn renew<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Renew, D::Error> {
    let object = serde_json::Map::deserialize(deserializer)?;
    Renew::deserialize(Value::Object(object)).map_err(serde::de::Error::custom)
}

/// Where an account was first signed in to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The Usage view.
    Usage,
    /// The command line.
    Terminal,
    /// An agent's pane.
    Pane,
    /// A login the machine had before Core kept accounts.
    Migrated,
    /// An origin this version does not know, or none given.
    #[default]
    #[serde(other)]
    Unknown,
}

/// What became of an account in an `account.changed` event about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotChange {
    /// It is new.
    Added,
    /// It was signed in to again.
    Renewed,
    /// It has another name.
    Renamed,
    /// It is gone.
    Removed,
    /// Core chose a different default for this CLI.
    DefaultSwitched,
    /// A change this version does not know.
    #[serde(other)]
    Unknown,
}

/// An account Core keeps for a CLI.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Account {
    /// Its ID.
    pub id: String,
    /// Its CLI.
    pub runtime: String,
    /// The owner's name for it, which only the owner sees.
    pub label: String,
    /// Where it was first signed in to.
    #[serde(default)]
    pub origin: Origin,
    /// Who it is signed in as, as its CLI reports it, when Core knows; none
    /// says nothing about whether it is signed in.
    #[serde(default)]
    pub hint: Option<String>,
    /// Whether its CLI's agents follow it.
    #[serde(default)]
    pub is_default: bool,
    /// What is left on it.
    #[serde(default)]
    pub quota: Quota,
    /// Since when its use this week is counted, in RFC 3339.
    #[serde(default)]
    pub week_start: Option<String>,
    /// How much of its use this week could be told apart by agent.
    #[serde(default)]
    pub usage_coverage: Coverage,
    /// Each agent's share of its use this week.
    #[serde(default)]
    pub usage_by_agent: Vec<Share>,
}

/// Where an account stands with its provider.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaState {
    /// Usable.
    Healthy,
    /// The provider has stopped work on it until a reset.
    Limited,
    /// Its login has ended.
    SignedOut,
    /// Not known, or a state this version does not know.
    #[default]
    #[serde(other)]
    Unknown,
}

/// What is used of an account in each of its provider's windows, as
/// percentages; each reading and reset is none when not known.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Quota {
    /// Where it stands.
    pub state: QuotaState,
    /// How much of this week's allowance is used.
    pub week_used_pct: Option<f64>,
    /// When the week starts again, in RFC 3339.
    pub week_resets_at: Option<String>,
    /// How much of this session's allowance is used.
    pub session_used_pct: Option<f64>,
    /// When the session starts again, in RFC 3339.
    pub session_resets_at: Option<String>,
    /// When it was read, in RFC 3339.
    pub observed_at: Option<String>,
    /// Whether the reading is recent enough to act on.
    pub fresh: bool,
    /// Core is asking the provider now.
    pub checking: bool,
    /// Why the provider gave no reading, such as `provider_error`.
    pub unavailable_reason: Option<String>,
    /// When Core asks the provider again, in RFC 3339, when it is waiting.
    pub next_check_after: Option<String>,
    /// Every window the provider reports, by the groups it reports them
    /// in. A missing list is unknown. An empty list with an observation
    /// time means the provider reported no windows.
    pub groups: Option<Vec<Group>>,
}

/// Core's answer to being asked to read a machine's accounts again, or to
/// install a CLI there.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Refreshing {
    /// The snapshot revision that shows what was begun.
    pub revision: u64,
}

/// The windows a provider reports together, such as one family of models'.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Group {
    /// Its ID, `default` for the account's own.
    pub id: String,
    /// The provider's name for it; none for the account's own.
    pub label: Option<String>,
    /// Its windows, the shortest first.
    pub windows: Vec<Window>,
}

/// One window of an allowance.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Window {
    /// `session`, `week`, `month`, or one this version does not know.
    pub id: String,
    /// How long it is, in minutes.
    pub minutes: Option<u32>,
    /// How much of it is used.
    pub used_pct: Option<f64>,
    /// When it starts again, in RFC 3339.
    pub resets_at: Option<String>,
    /// The provider has switched it off for this account: it is not in
    /// force and nothing in it counts.
    pub disabled: bool,
}

impl Window {
    /// What is left of it, from 0 to 100, when known.
    pub fn left(&self) -> Option<f64> {
        left(self.used_pct)
    }
}

impl Quota {
    /// What is left this week, from 0 to 100, when known.
    pub fn week_left(&self) -> Option<f64> {
        left(self.week_used_pct)
    }

    /// What is left this session, from 0 to 100, when known.
    pub fn session_left(&self) -> Option<f64> {
        left(self.session_used_pct)
    }
}

fn left(used: Option<f64>) -> Option<f64> {
    used.filter(|used| used.is_finite())
        .map(|used| 100.0 - used.clamp(0.0, 100.0))
}

/// How much of an account's use could be told apart by agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    /// All of it.
    Measured,
    /// Some of it.
    Partial,
    /// None of it, or a coverage this version does not know.
    #[default]
    #[serde(other)]
    Unavailable,
}

/// An agent's share of an account's use this week.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Share {
    /// The agent's name.
    pub agent: String,
    /// The agent's registration.
    pub registration_id: String,
    /// The mode it ran in.
    pub mode: String,
    /// Its share, as a percentage; none when it can't be told.
    #[serde(default)]
    pub share_pct: Option<f64>,
}

/// How an agent's launch is bound to an account.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingKind {
    /// On an account Core keeps.
    Managed,
    /// Not running.
    Stopped,
    /// Running with no account confirmed, or a binding this version does
    /// not know.
    #[default]
    #[serde(other)]
    Unknown,
}

/// How Core chose the account for the next start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NextAccountSource {
    /// An account fixed for this agent.
    Pin,
    /// The account of the agent that started the swarm.
    SwarmInitiator,
    /// The CLI's default.
    Default,
}

/// The agent whose account a swarm member inherits.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct NextAccountFrom {
    /// Its registration.
    pub registration_id: String,
    /// Its name.
    pub agent: String,
}

/// Which account an agent uses now and will use next.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Binding {
    /// The agent's name.
    pub agent: String,
    /// Its registration, which pins name.
    pub registration_id: String,
    /// Its CLI.
    pub runtime: String,
    /// The mode it starts in next.
    #[serde(default)]
    pub mode: String,
    /// The mode of its running session; none while it does not run.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub live_mode: Option<String>,
    /// Whether `mode` applies only once it restarts.
    #[serde(default)]
    pub mode_pending_until_restart: bool,
    /// The account fixed for this agent, if any.
    #[serde(default)]
    pub pinned_account_id: Option<String>,
    /// The account its running launch is verified on.
    #[serde(default)]
    pub effective_account_id: Option<String>,
    /// The account it will start on next.
    #[serde(default)]
    pub next_account_id: Option<String>,
    /// Unknown when missing or unrecognized.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub next_account_source: Option<NextAccountSource>,
    /// Who started the swarm, when Core reports inheritance.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub next_account_from: Option<NextAccountFrom>,
    /// Whether it moves to that account only when it restarts.
    #[serde(default)]
    pub pending_until_restart: bool,
    /// How its launch is bound.
    #[serde(default)]
    pub binding: BindingKind,
}

/// What the owner does next in a sign-in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NextAction {
    /// Open the page.
    OpenUrl,
    /// Enter the code shown on the page.
    EnterOnSite,
    /// Bring the code the page shows back into the app.
    PasteIntoApp,
    /// Choose one of the sign-in's plans.
    ChoosePlan,
    /// Nothing, or an action this version does not know.
    #[default]
    #[serde(other)]
    None,
}

/// Where a sign-in stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInState {
    /// Waiting on the owner, as its next action says.
    Waiting,
    /// The code the owner gave is with the CLI.
    CodeReceived,
    /// The CLI is finishing.
    SigningIn,
    /// The account is kept.
    SignedIn,
    /// It failed; its error says why.
    Failed,
    /// It took too long.
    Expired,
    /// It was cancelled.
    Cancelled,
    /// A state this version does not know.
    #[serde(other)]
    Unknown,
}

impl SignInState {
    /// Whether it is over.
    pub fn ended(self) -> bool {
        matches!(
            self,
            Self::SignedIn | Self::Failed | Self::Expired | Self::Cancelled
        )
    }
}

/// What the code brought back into the app looks like, as Core hints
/// while the next action is [`NextAction::PasteIntoApp`]. Core still
/// judges the code: this only says which text is worth offering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeFormat {
    /// The code and its state, joined by one `#`.
    CodeWithState,
    /// The code, or the whole address the browser ended on.
    CodeOrCallbackUrl,
    /// A format this version does not know: no hint.
    #[serde(other)]
    Unknown,
}

impl CodeFormat {
    /// Whether `text`, trimmed, has the shape a code of `format` has; with
    /// no format, any one word does.
    pub fn admits(format: Option<Self>, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() || text.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return false;
        }
        match format {
            Some(Self::CodeWithState) => {
                text.bytes().all(|b| b.is_ascii_graphic())
                    && text.split_once('#').is_some_and(|(code, state)| {
                        !code.is_empty() && !state.is_empty() && !state.contains('#')
                    })
            }
            Some(Self::CodeOrCallbackUrl) => text.bytes().all(|b| b.is_ascii_graphic()),
            Some(Self::Unknown) | None => true,
        }
    }
}

/// Why a sign-in failed.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SignInError {
    /// Its code, such as `callback_unavailable`.
    pub code: String,
    /// Its message, written for the person.
    pub message: String,
}

/// What became of an agent's running session after a pane sign-in ended
/// with [`Outcome::DifferentIdentity`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInSession {
    /// The agent is running in a fresh session on the new account.
    Restarted,
    /// The account is assigned; the session has not restarted yet.
    Waiting,
    /// The account was saved, but the session did not restart.
    Failed,
    /// A session state this version does not know.
    #[serde(other)]
    Unknown,
}

/// A sign-in to an account, new or again.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(remote = "Self")]
pub struct SignIn {
    /// A reply without its machine cannot be matched to a sign-in.
    #[serde(default)]
    pub machine: Option<String>,
    /// Its ID.
    pub id: String,
    /// The CLI.
    pub runtime: String,
    /// The account it signs in to again, or the one it made once signed in.
    #[serde(default)]
    pub account_id: Option<String>,
    /// Where it stands.
    pub state: SignInState,
    /// What the owner does next.
    #[serde(default)]
    pub next_action: NextAction,
    /// The provider's page, while the owner needs it.
    #[serde(default)]
    pub url: Option<String>,
    /// The code to enter there, for [`NextAction::EnterOnSite`].
    #[serde(default)]
    pub user_code: Option<String>,
    /// What the code to bring back looks like, for
    /// [`NextAction::PasteIntoApp`]; none when Core gives no hint.
    #[serde(default)]
    pub code_format: Option<CodeFormat>,
    /// The plans to choose from, for [`NextAction::ChoosePlan`]; empty
    /// otherwise.
    #[serde(default, deserialize_with = "plans::or_none")]
    pub plans: Vec<Plan>,
    /// Until when it can be finished, in RFC 3339.
    #[serde(default)]
    pub expires_at: Option<String>,
    /// Why it failed.
    #[serde(default)]
    pub error: Option<SignInError>,
    /// Where it was started from.
    #[serde(default)]
    pub surface: Option<Surface>,
    /// What signing in did, once signed in.
    #[serde(default)]
    pub outcome: Option<Outcome>,
    /// The account it was started for, when the login turned out to be
    /// another provider account's and went to a new account instead:
    /// [`Outcome::DifferentIdentity`].
    #[serde(default)]
    pub previous_account_id: Option<String>,
    /// The agent's registration, for a sign-in started from an agent's pane.
    #[serde(default)]
    pub registration_id: Option<String>,
    /// What became of the agent's session, when a pane sign-in ended with
    /// [`Outcome::DifferentIdentity`].
    #[serde(default)]
    pub session: Option<SignInSession>,
    /// Why the agent's session did not restart, when `session` is
    /// [`SignInSession::Failed`].
    #[serde(default)]
    pub session_reason: Option<String>,
}

/// The account one agent runs on, read before signing in from its pane.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AgentAccount {
    /// The agent's registration.
    pub registration_id: String,
    /// The agent's name.
    pub agent: String,
    /// Its machine, by ID.
    pub machine: String,
    /// Its CLI.
    pub runtime: String,
    /// The account, none before its first sign-in.
    #[serde(default)]
    pub account_id: Option<String>,
    /// The other agents on the same login, by name: signing in again
    /// changes it for them too.
    #[serde(default)]
    pub other_agents: Vec<String>,
    /// Those on the login that run now, by name, the agent among them;
    /// information only, never blocks a sign-in.
    #[serde(default)]
    pub running_agents: Vec<String>,
    /// Explicit support for choosing the account's plan in this agent's
    /// sign-in.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub plan_choice: Option<bool>,
}

impl AgentAccount {
    /// Whether this agent's sign-in may say that the owner can choose a
    /// plan in it; see [`Pool::can_choose_plan`].
    pub fn can_choose_plan(&self) -> bool {
        self.plan_choice == Some(true)
    }
}

/// A sign-in started for one agent.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AgentSignIn {
    /// The sign-in, followed as any other on its machine. Its
    /// `registration_id` names the agent's registration.
    #[serde(flatten)]
    pub sign_in: SignIn,
    /// The other agents on the same login, by name.
    #[serde(default)]
    pub other_agents: Vec<String>,
}

/// Where a sign-in is started from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    /// The Usage view.
    Usage,
    /// The command line.
    Terminal,
    /// An agent's pane.
    Pane,
    /// A surface this version does not know.
    #[serde(other)]
    Unknown,
}

/// What a finished sign-in did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// A new account is kept.
    Added,
    /// The account it was started for is signed in again.
    Renewed,
    /// The login was another provider account's: the account it was
    /// started for is untouched, and a new one holds the login.
    DifferentIdentity,
    /// An outcome this version does not know.
    #[serde(other)]
    Unknown,
}

/// A sign-in under way, as the machine's list names it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Active {
    /// Its ID.
    pub id: String,
    /// The CLI.
    pub runtime: String,
    /// Where it stands.
    pub state: SignInState,
}

/// What a sign-in is for. Each has a route of its own: only a new
/// account's is asked for by CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    /// A new account of `runtime`. Core names it, and the owner can
    /// rename it once it is kept.
    New {
        /// The CLI.
        runtime: String,
        /// Where it is started from.
        surface: Surface,
    },
    /// The account `account_id` again, from the Usage view.
    Renew {
        /// The CLI, which Core knows from the account.
        runtime: String,
        /// The account.
        account_id: String,
    },
}

/// The binding a restart onto another account was drawn up against. Core
/// restarts the agent only while it still holds, and otherwise refuses
/// with `409 stale_selection`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Selection {
    /// The agent's registration.
    #[serde(rename = "expected_registration_id")]
    pub registration_id: String,
    /// Its CLI.
    #[serde(rename = "expected_runtime")]
    pub runtime: String,
    /// Its launch mode.
    #[serde(rename = "expected_mode")]
    pub mode: String,
    /// The account it starts on next.
    #[serde(rename = "expected_next_account_id")]
    pub next_account_id: String,
}

/// Where a restart stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestartStatus {
    /// Under way.
    Pending,
    /// Carried out.
    Completed,
    /// Ended without being carried out.
    Failed,
}

/// A restart as an agent's restart history shows it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Restarted {
    /// Where it stands.
    pub status: RestartStatus,
    /// How it ended.
    #[serde(default)]
    pub result: RestartResult,
}

/// How a restart ended.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct RestartResult {
    /// Why it failed, written for the person.
    #[serde(default)]
    pub reason: Option<String>,
}

/// The revisions a change moved the machine's accounts to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Written {
    /// The snapshot's revision.
    pub revision: u64,
    /// The owner's choices' revision.
    pub config_revision: u64,
}

/// A refusal of a change to the accounts, written for the person.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Refusal {
    /// HTTP status from the response, never from its JSON body.
    #[serde(skip)]
    pub status: u16,
    /// Its code, such as `conflict`.
    #[serde(default)]
    pub code: String,
    /// Why, such as `account_in_use` or `stale_revision`.
    #[serde(default)]
    pub reason: Option<String>,
    /// Its message.
    pub message: String,
    /// The agents that still use the account, by registration.
    #[serde(default)]
    pub registration_ids: Vec<String>,
    /// How they use it, such as `pin`.
    #[serde(default)]
    pub references: Vec<String>,
    /// The owner's choices' revision now.
    #[serde(default)]
    pub current_revision: Option<u64>,
    /// The other agents on the same login, by name.
    #[serde(default)]
    pub other_agents: Vec<String>,
}

/// A change Core did not make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Core refused it and said why.
    Refused(Box<Refusal>),
    /// The connection failed, or Core gave no reason.
    Connection(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Connection(error)
    }
}

impl Failure {
    /// As [`Error::home_is_away`].
    pub fn home_is_away(&self) -> bool {
        matches!(self, Self::Connection(error) if error.home_is_away())
    }
}

/// Whether a CLI on a machine still needs something before Core keeps an
/// account for all its agents there, from `GET /api/profile/auth-migration`.
/// Core takes over no login the CLI had on the machine. The states and
/// actions are Core's closed sets: an answer with any other is not read.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Migration {
    /// The machine, by ID.
    pub machine_id: String,
    /// The CLI.
    pub runtime: String,
    /// How the CLI's accounts stand there.
    pub state: MigrationState,
    /// The account it is about, as named; none without one.
    pub account_label: Option<String>,
    /// What is left for the owner to do.
    pub user_action: MigrationAction,
    /// Whether the CLI's agents there go on working as things stand.
    pub agents_keep_working: bool,
}

/// How a CLI's accounts stand on a machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationState {
    /// Core keeps its accounts, each with who it is signed in as.
    Migrated,
    /// Its accounts work, and Core has not confirmed who each is signed in
    /// as: older ones lack it until a command on that machine records it,
    /// or the machine has not reported yet.
    Pending,
    /// Its agents have no account Core keeps: the owner signs in once.
    NeedsSignIn,
    /// Nothing to settle.
    None,
}

/// What is left for the owner to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationAction {
    /// Nothing.
    None,
    /// Sign in to the CLI once on that machine.
    SignInOnce,
}

/// What the accounts' stream says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountEvent {
    /// A machine's accounts changed.
    Changed(Changed),
    /// An alert began, was dismissed or ended: sent whole, under its ID.
    Alert(Alert),
}

/// What an `account.changed` event says changed on a machine; the snapshot
/// read again says how.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Changed {
    /// The machine, by ID.
    pub machine: String,
    /// The CLI.
    #[serde(default)]
    pub runtime: Option<String>,
    /// The snapshot's revision with the change.
    pub revision: u64,
    /// What changed, such as `slot`, `quota` or `binding`.
    pub kind: String,
    /// The account it is about.
    #[serde(default)]
    pub account_id: Option<String>,
    /// The agent's registration, for a pane sign-in or binding change.
    #[serde(default)]
    pub registration_id: Option<String>,
    /// Where that account was first signed in to, for a `slot` change.
    #[serde(default)]
    pub origin: Option<Origin>,
    /// What became of that account, for a `slot` change.
    #[serde(default)]
    pub change: Option<SlotChange>,
    /// What signing in did, for a `slot` change from a sign-in.
    #[serde(default)]
    pub outcome: Option<Outcome>,
    /// The former default, or the account a sign-in was started for when
    /// `outcome` is [`Outcome::DifferentIdentity`].
    #[serde(default)]
    pub previous_account_id: Option<String>,
    /// The sign-in, for a sign-in's change.
    #[serde(default)]
    pub sign_in_id: Option<String>,
}

/// How long a change that runs nothing long may wait for Core to answer.
const ACCOUNT_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// The same for installing a CLI: Core gives the machine ten seconds to begin
/// and ten more to report it.
const INSTALL_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// How long removing an account may wait: Core checks the login on its
/// machine, then deletes it, each allowed up to 180 seconds for OpenCode.
const REMOVAL_WAIT: std::time::Duration = std::time::Duration::from_secs(370);

impl Connection {
    /// Read the machine `machine`'s accounts, those of `runtime` only when
    /// given. A refusal keeps Core's reason; a snapshot of another schema is
    /// `Unsupported`, and of another machine `Invalid`. Runs on an I/O
    /// worker.
    pub fn runtime_accounts(
        &self,
        machine: &str,
        runtime: Option<&str>,
    ) -> Result<Snapshot, Failure> {
        let mut path = accounts_path(machine, "")?;
        if let Some(runtime) = runtime {
            path = format!("{path}&runtime={}", encode(runtime));
        }
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        refusal(&response)?;
        let snapshot: Snapshot = parse(&response.body)?;
        // Another machine's accounts are never shown, or changed, as these.
        if snapshot.machine != machine {
            return Err(Error::Invalid.into());
        }
        Ok(snapshot)
    }

    /// Rename the account `id` to `label`. Runs on an I/O worker.
    pub fn rename_account(
        &self,
        machine: &str,
        id: &str,
        label: &str,
        expected: u64,
        request_id: &str,
    ) -> Result<Written, Failure> {
        let body = serde_json::json!({ "label": label, "expected_revision": expected });
        let path = accounts_path(machine, &format!("/{}", segment(id)?))?;
        self.account_write("PATCH", &path, Some(body), Some(request_id))
    }

    /// Make the account `id` its CLI's default, for followers' next starts.
    /// Runs on an I/O worker.
    pub fn make_default_account(
        &self,
        machine: &str,
        id: &str,
        expected: u64,
        request_id: &str,
    ) -> Result<Written, Failure> {
        let body = serde_json::json!({ "expected_revision": expected });
        let path = accounts_path(machine, &format!("/{}/make-default", segment(id)?))?;
        self.account_write("POST", &path, Some(body), Some(request_id))
    }

    /// Ask Core to read every account of `machine` from its provider now,
    /// and what CLIs the machine has. Core answers at once, with the
    /// revision that shows what it is checking, and reuses a recent
    /// reading. The readings arrive as changes. Runs on an I/O worker.
    pub fn refresh_accounts(&self, machine: &str) -> Result<Refreshing, Failure> {
        let path = accounts_path(machine, "/refresh")?;
        let response = self.account_send("POST", &path, Some(serde_json::json!({})), None)?;
        decode_object(&response.body)
    }

    /// Ask Core to install `runtime`'s CLI on `machine` with its official
    /// installer, where [`Pool::can_install`]. Core answers once the machine
    /// has reported it, with a snapshot revision that shows the try, under way
    /// or already over; one under way already is not begun again. How it goes
    /// arrives as a change. Runs on an I/O worker.
    pub fn install_cli(&self, machine: &str, runtime: &str) -> Result<u64, Failure> {
        let path = accounts_path(machine, "/install")?;
        let path = format!("{path}&runtime={}", encode(runtime));
        let body = Some(serde_json::json!({}));
        let response = self.account_send_within("POST", &path, body, None, INSTALL_WAIT)?;
        decode_object::<Refreshing>(&response.body).map(|answer| answer.revision)
    }

    /// Pin the agent registered as `registration_id` to the account
    /// `account`, or let it follow the default when none; it moves when it
    /// next starts. Runs on an I/O worker.
    pub fn pin_account(
        &self,
        machine: &str,
        registration_id: &str,
        runtime: &str,
        account: Option<&str>,
        expected: u64,
        request_id: &str,
    ) -> Result<Written, Failure> {
        let body = serde_json::json!({
            "runtime": runtime,
            "pinned_account_id": account,
            "expected_revision": expected,
        });
        let path = accounts_path(machine, &format!("/bindings/{}", segment(registration_id)?))?;
        self.account_write("PUT", &path, Some(body), Some(request_id))
    }

    /// Remove the account `id` and its login. Core refuses while anything
    /// still uses it. Runs on an I/O worker.
    pub fn remove_account(
        &self,
        machine: &str,
        id: &str,
        expected: u64,
        request_id: &str,
    ) -> Result<(), Failure> {
        let path = accounts_path(machine, &format!("/{}", segment(id)?))?;
        let path = format!("{path}&expected_revision={expected}");
        self.account_delete(&path, Some(request_id), REMOVAL_WAIT)
    }

    /// Begin signing in, as `start` says. `choose_plan` says that the owner
    /// can choose a plan in it, only where [`Pool::can_choose_plan`]. Never
    /// retried with a request ID: a sign-in is private to the dialog that
    /// began it. Runs on an I/O worker.
    pub fn start_account_sign_in(
        &self,
        machine: &str,
        start: &Start,
        choose_plan: bool,
    ) -> Result<SignIn, Failure> {
        let (rest, mut body) = match start {
            Start::New { runtime, surface } => (
                "/sign-ins".to_owned(),
                serde_json::json!({ "runtime": runtime, "surface": surface }),
            ),
            Start::Renew { account_id, .. } => (
                format!("/{}/renew", segment(account_id)?),
                serde_json::json!({}),
            ),
        };
        if choose_plan {
            body["choose_plan"] = true.into();
        }
        let path = accounts_path(machine, &rest)?;
        self.account_write("POST", &path, Some(body), None)
    }

    /// The sign-ins under way on the machine, to pick one up again after
    /// its dialog lost track of it. Runs on an I/O worker.
    pub fn account_sign_ins(&self, machine: &str) -> Result<Vec<Active>, Failure> {
        #[derive(Deserialize)]
        struct Page {
            items: Vec<Active>,
        }
        let path = accounts_path(machine, "/sign-ins")?;
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        refusal(&response)?;
        decode::<Page>(&response.body).map(|page| page.items)
    }

    /// Read the sign-in `id`: under `renewing`, the account a
    /// [`Start::Renew`] named, when it began as one. Its code and its
    /// cancel go by the ID alone either way. Runs on an I/O worker.
    pub fn account_sign_in(
        &self,
        machine: &str,
        id: &str,
        renewing: Option<&str>,
    ) -> Result<SignIn, Failure> {
        let rest = match renewing {
            Some(account) => format!("/{}/renew/{}", segment(account)?, segment(id)?),
            None => format!("/sign-ins/{}", segment(id)?),
        };
        let path = accounts_path(machine, &rest)?;
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        refusal(&response)?;
        decode(&response.body)
    }

    /// Give the sign-in `id` the code its provider's page showed the owner,
    /// once the owner confirmed it. Runs on an I/O worker.
    pub fn send_sign_in_code(
        &self,
        machine: &str,
        id: &str,
        code: &str,
    ) -> Result<SignIn, Failure> {
        let path = accounts_path(machine, &format!("/sign-ins/{}/code", segment(id)?))?;
        self.account_write(
            "POST",
            &path,
            Some(serde_json::json!({ "code": code })),
            None,
        )
    }

    /// Cancel the sign-in `id`; no part of a new login is kept. Runs on an
    /// I/O worker.
    pub fn cancel_account_sign_in(&self, machine: &str, id: &str) -> Result<(), Failure> {
        let path = accounts_path(machine, &format!("/sign-ins/{}", segment(id)?))?;
        self.account_delete(&path, None, ACCOUNT_WAIT)
    }

    /// Whether each CLI still needs a sign-in on each of the profile's
    /// machines, online or not. Read only. Runs on an I/O worker.
    pub fn auth_migration(&self) -> Result<Vec<Migration>, Failure> {
        #[derive(Deserialize)]
        struct Page {
            entries: Vec<Migration>,
        }
        let response = self.response("/api/profile/auth-migration", None, RESPONSE_LIMIT)?;
        refusal(&response)?;
        decode::<Page>(&response.body).map(|page| page.entries)
    }

    /// The account `agent` runs on and who shares its login. Core refuses
    /// with `pin_unavailable` when the agent is pinned to an account its
    /// machine does not have. Runs on an I/O worker.
    pub fn agent_account(&self, agent: &str) -> Result<AgentAccount, Failure> {
        let response = self.response(&agent_path(agent, "account")?, None, RESPONSE_LIMIT)?;
        refusal(&response)?;
        decode(&response.body)
    }

    /// Begin signing `agent` in from its pane: to its account again, or to
    /// its first. `choose_plan` says that the owner can choose a plan in it,
    /// only where [`AgentAccount::can_choose_plan`]. Never retried, like any
    /// sign-in. Runs on an I/O worker.
    pub fn start_agent_sign_in(
        &self,
        agent: &str,
        choose_plan: bool,
    ) -> Result<AgentSignIn, Failure> {
        let path = agent_path(agent, "sign-in")?;
        let mut body = serde_json::json!({});
        if choose_plan {
            body["choose_plan"] = true.into();
        }
        self.account_write("POST", &path, Some(body), None)
    }

    /// Restart `agent` fresh on its next account, as `selection` shows it,
    /// and return the restart's ID. Only for a CLI whose agents run on
    /// Core's accounts in the agent's mode. Runs on an I/O worker.
    pub fn restart_on_account(&self, agent: &str, selection: &Selection) -> Result<i64, Failure> {
        #[derive(Deserialize)]
        struct Asked {
            id: i64,
        }
        if !crate::valid_agent(agent) {
            return Err(Error::Invalid.into());
        }
        let mut body = serde_json::to_value(selection).map_err(|_| Error::Invalid)?;
        // A CLI session can't move to another account: never resumed.
        body["resume"] = false.into();
        body["start"] = true.into();
        let path = format!("/api/agents/{agent}/restart");
        let response =
            self.account_send_within("POST", &path, Some(body), None, super::LIFECYCLE_WAIT)?;
        decode::<Asked>(&response.body).map(|asked| asked.id)
    }

    /// Find the restart Core accepted in its newest-first history.
    /// Returns `None` if it is no longer retained. Runs on an I/O worker.
    pub fn agent_restart(&self, agent: &str, id: i64) -> Result<Option<Restarted>, Failure> {
        #[derive(Deserialize)]
        struct Item {
            id: i64,
            #[serde(flatten)]
            restarted: Restarted,
        }
        #[derive(Deserialize)]
        struct Page {
            items: Vec<Item>,
            next_cursor: Option<String>,
        }
        if !crate::valid_agent(agent) {
            return Err(Error::Invalid.into());
        }
        let mut limit = 10;
        let mut cursor = String::from("start");
        let mut before = None;
        loop {
            let path = format!(
                "/api/agents/{agent}/restarts?limit={limit}&cursor={}",
                encode(&cursor)
            );
            let response = match self.response(&path, None, RESPONSE_LIMIT) {
                // Messages and evidence can push a page over the byte limit.
                // Retry at the same cursor without dropping any restarts.
                Err(Error::Invalid) if limit > 1 => {
                    limit /= 2;
                    continue;
                }
                response => response?,
            };
            refusal(&response)?;
            let page: Page = decode_object(&response.body)?;
            if page.items.is_empty() && page.next_cursor.is_some() {
                return Err(Error::Invalid.into());
            }
            for item in page.items {
                if before.is_some_and(|previous| item.id >= previous) {
                    return Err(Error::Invalid.into());
                }
                if item.id == id {
                    return Ok(Some(item.restarted));
                }
                if item.id < id {
                    return Ok(None);
                }
                before = Some(item.id);
            }
            let Some(next) = page.next_cursor else {
                return Ok(None);
            };
            cursor = next;
        }
    }

    /// Follow `account.changed` and `account.alert` until `cancel` is stopped.
    /// Call `event` with each one, or with `None` after a reconnect, a resync
    /// or an unreadable event so the snapshot and alerts are read again.
    /// A service without the stream is `Unsupported`. Blocks its caller, an
    /// I/O worker of its own.
    pub fn watch_accounts_with_cancel(
        &self,
        cancel: &crate::StreamCancel,
        event: &mut dyn FnMut(Option<AccountEvent>),
    ) -> Result<(), Error> {
        self.watch_frames(ACCOUNTS_STREAM_PATH, cancel, &mut |kind, data| {
            if let Some(decoded) = decode_account_frame(kind, data) {
                event(decoded);
            }
        })
    }

    fn account_read<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, Failure> {
        let response = self.response(path, None, RESPONSE_LIMIT)?;
        refusal(&response)?;
        decode(&response.body)
    }

    fn account_write<T: serde::de::DeserializeOwned>(
        &self,
        method: &'static str,
        path: &str,
        body: Option<Value>,
        request_id: Option<&str>,
    ) -> Result<T, Failure> {
        let response = self.account_send(method, path, body, request_id)?;
        decode(&response.body)
    }

    /// A DELETE, done only on Core's 204: any other success leaves the
    /// outcome unknown.
    fn account_delete(
        &self,
        path: &str,
        request_id: Option<&str>,
        wait: std::time::Duration,
    ) -> Result<(), Failure> {
        match self.account_send_within("DELETE", path, None, request_id, wait)? {
            response if response.status == 204 => Ok(()),
            _ => Err(Error::Invalid.into()),
        }
    }

    fn account_send(
        &self,
        method: &'static str,
        path: &str,
        body: Option<Value>,
        request_id: Option<&str>,
    ) -> Result<local::Response, Failure> {
        self.account_send_within(method, path, body, request_id, ACCOUNT_WAIT)
    }

    fn account_send_within(
        &self,
        method: &'static str,
        path: &str,
        body: Option<Value>,
        request_id: Option<&str>,
        timeout: std::time::Duration,
    ) -> Result<local::Response, Failure> {
        let body = body
            .map(|body| serde_json::to_vec(&body))
            .transpose()
            .map_err(|_| Error::Invalid)?;
        let response = self.write_within(method, path, body, request_id, timeout)?;
        refusal(&response)?;
        Ok(response)
    }
}

/// `/api/runtime-accounts{rest}` on the machine `machine`.
fn accounts_path(machine: &str, rest: &str) -> Result<String, Error> {
    if machine.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(format!(
        "/api/runtime-accounts{rest}?machine={}",
        encode(machine)
    ))
}

/// An ID as one path segment.
fn segment(id: &str) -> Result<String, Error> {
    if id.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(encode(id))
}

fn decode<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Failure> {
    serde_json::from_slice(body).map_err(|_| Failure::Connection(Error::Invalid))
}

fn decode_object<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Failure> {
    std::str::from_utf8(body)
        .ok()
        .and_then(crate::object)
        .ok_or(Failure::Connection(Error::Invalid))
}

/// Core's refusal with its reason, or the status when it gave none.
/// Structured Core 5xx refusals with a non-empty code (other than
/// `outcome_unknown`) keep their message; empty, unstructured, or
/// `outcome_unknown` 5xx replies remain status-only so callers treat the
/// outcome as uncertain.
fn refusal(response: &local::Response) -> Result<(), Failure> {
    if (200..300).contains(&response.status) {
        return Ok(());
    }
    let structured_5xx = response.status >= 500 && response.status != 503;
    match serde_json::from_slice::<crate::DetailBody<Refusal>>(&response.body) {
        Ok(body)
            if !body.detail.message.trim().is_empty()
                && body.detail.code != "outcome_unknown"
                && (!structured_5xx || !body.detail.code.trim().is_empty()) =>
        {
            Err(Failure::Refused(Box::new(Refusal {
                status: response.status,
                ..body.detail
            })))
        }
        _ => Err(successful(response).unwrap_err().into()),
    }
}

fn decode_account_frame(kind: &[u8], data: &[u8]) -> Option<Option<AccountEvent>> {
    match kind {
        b"hello" | b"resync" => Some(None),
        b"account.changed" => Some(serde_json::from_slice(data).ok().map(AccountEvent::Changed)),
        b"account.alert" => Some(serde_json::from_slice(data).ok().map(AccountEvent::Alert)),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
