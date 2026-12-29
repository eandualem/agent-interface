//! What each agent may reach and what it may manage, on Core's
//! per-agent access record: `GET /api/agents` (each agent's record without
//! its consequence sentences), `GET /api/agents/{name}/access`, the atomic
//! changes `PUT .../capabilities/{capability}`, `PUT .../scope/kind`,
//! `POST .../scope/agents`, `DELETE .../scope/agents/{agent}`,
//! `POST .../grant`, `DELETE .../grants/{id}`,
//! `PUT .../mode` after `GET .../mode/preflight`,
//! `PUT .../unsandboxed-skip-prompts`, `PUT .../extras/{category}`,
//! `PUT .../development-access`, `PUT .../swarm-access` ([`SwarmAccess`]),
//! `POST /api/access/bulk`, and the role with
//! `GET /api/roles/{role}/defaults` and `PUT /api/agents/{name}/place`.
//!
//! Core judges every change and replies with the record as it holds it
//! now, or a refusal whose message is written for the person. A record this
//! version cannot fully read is shown, never changed: see
//! [`AgentAccess::writable`].
use super::{Connection, Error, successful};
use crate::{RESPONSE_LIMIT, transport::local, views::encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json, value::RawValue};
use std::collections::BTreeMap;

mod registration;
pub use registration::Chosen;
pub mod swarm_states;
mod swarms;
use swarm_states::SwarmStates;
pub use swarms::{SwarmAccess, SwarmGrant};

/// The access record's schema this version reads and writes; a record of
/// another schema is shown read-only.
const SCHEMA_VERSION: u32 = 2;

/// Maximum character count Core accepts for a guarded restart reason
/// (Core refuses outside `1..=500` with HTTP 422).
pub const RESTART_REASON_MAX_CHARS: usize = 500;

/// Validate a guarded restart reason against Core's `1..=500` character rule,
/// returning the trimmed text to send.
pub fn valid_restart_reason(reason: &str) -> Result<&str, &'static str> {
    let trimmed = reason.trim();
    if trimmed.is_empty() {
        return Err("Enter a reason before restarting (1 to 500 characters).");
    }
    if trimmed.chars().count() > RESTART_REASON_MAX_CHARS {
        return Err("Reason must be 500 characters or fewer.");
    }
    Ok(trimmed)
}

/// Whether the agent's launch is running, stopped, or could not be confirmed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchState {
    /// Core sees an active launch for this agent.
    Running,
    /// Core confirmed no launch is running.
    Stopped,
    /// Core could not confirm whether a launch is running, or reported a state
    /// this version does not know. Never treated as stopped.
    #[default]
    #[serde(other)]
    Unknown,
}

/// One saved permission or setting change waiting for the agent's next launch.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PendingChange {
    /// Execution mode (`sandboxed` / `unsandboxed`).
    Mode,
    /// Unsandboxed skip-prompts switch.
    SkipPrompts,
    /// Next runtime account selection.
    Account,
    /// A launch-carried folder or single-file grant.
    Folder {
        /// The granted entry's ID, when reported.
        grant_id: Option<String>,
    },
    /// A launch-carried Docker grant.
    Docker {
        /// The granted entry's ID, when reported.
        grant_id: Option<String>,
    },
    /// Whether one of its CLI's extras is allowed.
    RuntimeExtra(Extra),
    /// Access to installed tools inside the sandbox.
    DevelopmentAccess,
    /// A pending-change kind this version does not recognize, kept visible so
    /// nothing pending is silently hidden.
    Unknown {
        /// Core's `kind` string, or empty if unreadable.
        kind: String,
        /// Optional `grant_id` carried alongside it.
        grant_id: Option<String>,
    },
}

/// What needs a restart to take effect and the guard Core checks on
/// `POST /api/agents/{name}/restart`. Retains the exact raw JSON object from
/// Core (including unknown `pending_changes` kinds and extra fields) so
/// `expected_restart_context` is sent back verbatim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestartContext {
    raw: Value,
    guard_shape_valid: bool,
    /// The agent's durable registration ID.
    pub registration_id: String,
    /// The access revision this context belongs to.
    pub access_revision: Option<u64>,
    /// The running launch's ID; present only for an identifiable running launch.
    pub launch_id: Option<String>,
    /// The agent's runtime CLI.
    pub runtime: Option<String>,
    /// The execution mode reported in the restart context.
    pub mode: Mode,
    /// Next account ID, when pending.
    pub next_account_id: Option<String>,
    /// All non-revocation changes waiting for restart.
    pub pending_changes: Vec<PendingChange>,
    /// Whether a revocation stop is still pending on a live launch; `None` if
    /// missing or malformed in a present context (fails closed).
    pub revocation_pending: Option<bool>,
    /// Whether the launch is running, stopped, or unknown.
    pub launch_state: LaunchState,
}

impl RestartContext {
    /// The exact raw JSON value received from Core for `restart_context`.
    #[cfg(test)]
    pub(super) fn raw(&self) -> &Value {
        &self.raw
    }

    /// Whether Core reported a pending revocation stop on a live launch.
    pub fn is_revocation_pending(&self) -> bool {
        self.revocation_pending == Some(true)
    }

    /// Whether Core confirmed an identifiable running launch (`running` with a
    /// non-empty `launch_id`).
    pub fn has_identifiable_running_launch(&self) -> bool {
        self.launch_state == LaunchState::Running
            && self
                .launch_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
    }

    /// Single shared guard-field validation used by both the UI and
    /// [`Connection::restart_with_context`]. Validates all known guard fields
    /// (`registration_id`, `access_revision`, `runtime`, `mode`,
    /// `next_account_id`, `launch_state`, `launch_id`, `pending_changes`,
    /// `revocation_pending`) without rejecting future unknown `pending_changes`
    /// kinds.
    pub fn has_valid_guard(&self) -> bool {
        self.raw.is_object()
            && self.guard_shape_valid
            && super::runtime_context::valid_registration(&self.registration_id)
            && self.access_revision.is_some()
            && self.runtime.as_deref().is_some_and(crate::is_one_line)
            && self.mode != Mode::Unknown
            && self.revocation_pending.is_some()
    }

    /// Whether this context has a valid guard shape and matches `access` and
    /// `agent_registration` (when known).
    pub fn is_valid_for(&self, access: &AgentAccess, agent_registration: Option<&str>) -> bool {
        self.has_valid_guard()
            && agent_registration.is_none_or(|reg| reg == self.registration_id)
            && self.access_revision == Some(access.revision)
    }

    /// A restart can apply saved changes or finish an SSH-only revocation.
    pub fn offers_restart_choices(
        &self,
        access: &AgentAccess,
        agent_registration: Option<&str>,
    ) -> bool {
        self.is_valid_for(access, agent_registration)
            && self.has_identifiable_running_launch()
            && match access.pending_revocation() {
                PendingRevocation::Ssh => true,
                PendingRevocation::None => {
                    !self.is_revocation_pending() && !self.pending_changes.is_empty()
                }
                PendingRevocation::Commands | PendingRevocation::Other => false,
            }
    }

    fn parse_raw(raw: Value) -> Self {
        let Some(map) = raw.as_object() else {
            return Self {
                raw,
                guard_shape_valid: false,
                registration_id: String::new(),
                access_revision: None,
                launch_id: None,
                runtime: None,
                mode: Mode::Unknown,
                next_account_id: None,
                pending_changes: Vec::new(),
                revocation_pending: None,
                launch_state: LaunchState::Unknown,
            };
        };
        let opt_str = |key: &str| {
            map.get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .filter(|s| !s.is_empty())
        };
        let registration_id = map
            .get("registration_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let access_revision = map.get("access_revision").and_then(Value::as_u64);
        let runtime = opt_str("runtime");
        let mode = map
            .get("mode")
            .and_then(|v| serde_json::from_value::<Mode>(v.clone()).ok())
            .unwrap_or(Mode::Unknown);
        let (next_account_id, next_account_valid) = match map.get("next_account_id") {
            Some(Value::Null) => (None, true),
            Some(Value::String(s)) if !s.trim().is_empty() => (Some(s.clone()), true),
            _ => (None, false),
        };
        let revocation_pending = map.get("revocation_pending").and_then(Value::as_bool);
        let (launch_state, launch_state_valid) =
            match map.get("launch_state").and_then(Value::as_str) {
                Some("running") => (LaunchState::Running, true),
                Some("stopped") => (LaunchState::Stopped, true),
                Some("unknown") => (LaunchState::Unknown, true),
                Some(_) => (LaunchState::Unknown, true),
                None => (LaunchState::Unknown, false),
            };
        let (launch_id, launch_id_valid) = match map.get("launch_id") {
            Some(Value::Null) => (None, launch_state != LaunchState::Running),
            Some(Value::String(s)) if !s.trim().is_empty() => {
                (Some(s.clone()), launch_state == LaunchState::Running)
            }
            _ => (None, false),
        };
        let (pending_changes, pending_changes_valid) = match map.get("pending_changes") {
            Some(Value::Array(items)) => {
                let mut valid = true;
                let parsed = items
                    .iter()
                    .filter_map(|item| match parse_pending_change(item) {
                        Some(change) => Some(change),
                        None => {
                            valid = false;
                            None
                        }
                    })
                    .collect();
                (parsed, valid)
            }
            // Missing or non-array pending_changes fails closed (never fabricates a pending change).
            _ => (Vec::new(), false),
        };
        let guard_shape_valid =
            next_account_valid && launch_state_valid && launch_id_valid && pending_changes_valid;
        Self {
            raw,
            guard_shape_valid,
            registration_id,
            access_revision,
            launch_id,
            runtime,
            mode,
            next_account_id,
            pending_changes,
            revocation_pending,
            launch_state,
        }
    }
}

fn parse_pending_change(value: &Value) -> Option<PendingChange> {
    let obj = value.as_object()?;
    let kind = obj.get("kind").and_then(Value::as_str)?.trim();
    if kind.is_empty() {
        return None;
    }
    let grant_id = obj
        .get("grant_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(match kind {
        "mode" => PendingChange::Mode,
        "skip_prompts" => PendingChange::SkipPrompts,
        "account" => PendingChange::Account,
        "folder" => PendingChange::Folder { grant_id },
        "docker" => PendingChange::Docker { grant_id },
        "development_access" => PendingChange::DevelopmentAccess,
        // A category this version does not know stays visible as unknown.
        "runtime_extra"
            if let Some(extra) = obj
                .get("category")
                .and_then(Value::as_str)
                .and_then(Extra::from_key) =>
        {
            PendingChange::RuntimeExtra(extra)
        }
        other => PendingChange::Unknown {
            kind: other.to_owned(),
            grant_id,
        },
    })
}

/// Accepted guarded restart job returned by `POST /api/agents/{name}/restart`.
/// Only a reply with an identifiable `id` for the target agent is returned;
/// follow-up polls use [`Connection::agent_restart`] with that `id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestartJob {
    /// Core's restart job ID.
    pub id: i64,
    /// The agent's name, verified against the requested agent.
    pub session: String,
    /// Job status (`Some(Pending | Completed | Failed)`), or `None` for an
    /// unrecognized status.
    pub status: Option<super::runtime_accounts::RestartStatus>,
    /// Finer-grained phase reported by Core, such as `"stopping"`.
    pub phase: Option<String>,
    /// How the job ended (including `reason` on failure).
    pub result: super::runtime_accounts::RestartResult,
}

/// Why a guarded access restart did not return an identifiable job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestartFailure {
    /// Core refused with 409 `stale_restart_context`: pending changes, launch
    /// state, or revocation state changed since the context was read.
    StaleRestartContext(Refusal),
    /// Core definitely refused the request and did not start a restart
    /// (including 422 validation errors and 401/403/404).
    Refused(Refusal),
    /// Core did not answer, returned `outcome_unknown` / `internal`, or gave
    /// an unreadable reply (including one with no job ID): a restart may have
    /// been accepted; read state again and never auto-resend.
    Unknown(Error),
}

/// An agent's role below the owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Above every other agent.
    Orchestrator,
    /// Above the agents of its team.
    Coordinator,
    /// A main agent of a repository.
    Main,
    /// Reviews a change it is given, outside any swarm.
    Reviewer,
    /// A swarm's coordinator.
    SwarmCoordinator,
    /// A member of a swarm.
    SwarmMember,
    /// A role this version does not know; never sent.
    #[serde(other)]
    Unknown,
}

impl Role {
    /// The roles a person gives an agent, in the order they pick one. A swarm
    /// gives its agents theirs.
    pub const CHOICES: [Self; 4] = [
        Self::Orchestrator,
        Self::Coordinator,
        Self::Main,
        Self::Reviewer,
    ];
}

/// How an agent is confined.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// In the agent sandbox: its launches reach only what it is granted.
    Sandboxed,
    /// With no agent sandbox, under its CLI's own permission settings.
    Unsandboxed,
    /// A mode this version does not know, or none was read; never sent.
    #[default]
    #[serde(other)]
    Unknown,
}

/// A running session's mode as Core gave it: none for `null`, the mode a
/// string names, and a mode not known for anything else, so a value this
/// version can't read is never taken for a session that does not run, nor
/// an object that happens to name a mode for that mode.
pub(crate) fn live_mode(raw: &str) -> Option<Mode> {
    use serde::de::{IntoDeserializer, value};
    match serde_json::from_str::<Option<String>>(raw) {
        Ok(None) => None,
        Ok(Some(named)) => {
            let named: value::StrDeserializer<value::Error> = named.as_str().into_deserializer();
            Some(Mode::deserialize(named).unwrap_or(Mode::Unknown))
        }
        Err(_) => Some(Mode::Unknown),
    }
}

pub(crate) fn lenient_live_mode<'de, D>(deserializer: D) -> Result<Option<Mode>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = <Box<serde_json::value::RawValue> as Deserialize>::deserialize(deserializer)?;
    Ok(live_mode(raw.get()))
}

/// How an agent is confined while it runs and from its next start: the two
/// differ after a change that waits for its restart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Confinement {
    /// The mode it starts in next, as it is configured.
    pub next: Option<Mode>,
    /// The mode of its running session; none while it does not run.
    pub live: Option<Mode>,
    /// Whether Core says the configured mode waits for its restart.
    pub pending: bool,
}

impl Confinement {
    /// The mode of its running session, when Core names one this version
    /// knows.
    pub fn running(self) -> Option<Mode> {
        self.live.filter(|mode| *mode != Mode::Unknown)
    }

    /// The mode that holds now: its running session's, else the one it
    /// starts in.
    pub fn now(self) -> Option<Mode> {
        self.running().or(self.next)
    }

    /// The mode to hand its session files by: the one that holds now, but
    /// sandboxed whenever that is not known for sure, as when Core names a
    /// running mode this version does not know, or says a change waits
    /// without naming the mode that runs. A sandboxed session is handed a
    /// copy it can read; only one known to be unsandboxed is given a path
    /// on this machine.
    pub fn for_files(self) -> Option<Mode> {
        if self.running().is_none() && (self.live.is_some() || self.pending) {
            return Some(Mode::Sandboxed);
        }
        self.now()
    }

    /// The mode it runs in and the one it starts in next, while a change
    /// waits for its restart and both are known.
    pub fn waiting(self) -> Option<(Mode, Mode)> {
        let (live, next) = (self.running()?, self.next?);
        (self.pending && next != Mode::Unknown && live != next).then_some((live, next))
    }

    /// The mode it starts in next, while Core says a change waits for its
    /// restart without naming a running mode this version knows: what runs
    /// now is then not known, and is not the mode configured.
    pub fn waiting_unseen(self) -> Option<Mode> {
        let next = self.next.filter(|next| *next != Mode::Unknown)?;
        (self.pending && self.running().is_none()).then_some(next)
    }
}

/// Reading, or reading and writing, a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Reading only.
    Read,
    /// Reading and writing.
    Write,
    /// An access level this version does not know; never sent.
    #[serde(other)]
    Unknown,
}

/// Whether a path grant names a folder or one file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    /// A folder and everything below it.
    Folder,
    /// One file, which is only ever read.
    File,
    /// An entry this version does not know, or none was read; never sent.
    #[default]
    #[serde(other)]
    Unknown,
}

/// What an agent may do with a repository on GitHub.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepositoryAccess {
    /// Reading only, with no issue writing.
    Read,
    /// Reading, and writing issues, comments, labels, assignees and
    /// milestones; never pushing, opening, merging or reviewing pull
    /// requests.
    ReadIssues,
    /// Full write: code, pull requests, issues and Actions.
    Write,
    /// An access level this version does not know; never sent.
    #[serde(other)]
    Unknown,
}

/// One executable and the leading arguments authorized by a command set.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CommandEntry {
    /// Resolved executable path on the agent's machine.
    pub executable_realpath: String,
    /// Tool name.
    pub label: String,
    /// Arguments which must match, in order.
    pub subcommand: Vec<String>,
}

impl std::fmt::Debug for CommandEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommandEntry")
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

/// Something outside its own workspace an agent may reach. A folder or file
/// is on one machine, named by ID with its name beside it in a reply; a browser and Docker belong to the profile, their machine only
/// informative. Command grants can only be revoked by ID.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Grant {
    /// A folder and everything below it, or one file.
    Folder {
        /// Which of the two it is.
        #[serde(default, deserialize_with = "entry")]
        entry: Entry,
        /// The machine it is on, by ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        /// That machine's name, in a reply.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine_name: Option<String>,
        /// Its absolute path.
        path: String,
        /// What the agent may do there; a file is only ever read.
        #[serde(default = "unknown_access", deserialize_with = "access")]
        access: Access,
        /// A read-only path outside the profile's workspace root, which
        /// only the owner grants.
        #[serde(default)]
        external_read_only: bool,
    },
    /// A repository on GitHub.
    Repository {
        /// `owner/name`.
        repo: String,
        /// What the agent may ask of it.
        #[serde(default = "unknown_repository", deserialize_with = "repository")]
        access: RepositoryAccess,
    },
    /// A named browser (see [`super::browsers`]).
    Browser {
        /// The machine its profile is on, by ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        /// That machine's name, in a reply.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine_name: Option<String>,
        /// The browser's ID.
        browser: String,
    },
    /// Commands approved together, each with its own argument prefix.
    CommandSet {
        /// Machine ID.
        machine: Option<String>,
        /// Machine name.
        machine_name: Option<String>,
        /// Folder in which these commands may run.
        working_directory: String,
        /// Every approved command.
        entries: Vec<CommandEntry>,
    },
    /// Any command for one executable.
    ToolFamily {
        /// Machine ID.
        machine: Option<String>,
        /// Machine name.
        machine_name: Option<String>,
        /// Folder in which the tool may run.
        working_directory: String,
        /// Resolved executable path.
        executable_realpath: String,
        /// Tool name.
        label: String,
    },
    /// One sign-in checked and confirmed in the SSH form.
    SshDestination(Box<super::ssh::Destination>),
    /// Control of Docker.
    Docker {
        /// The machine Docker runs on, by ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        /// That machine's name, in a reply.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine_name: Option<String>,
    },
    /// A kind this version does not know, or one it could not read; never
    /// sent.
    #[default]
    #[serde(other)]
    Unknown,
}

impl Grant {
    /// Only a command request can create these grants.
    pub fn is_command(&self) -> bool {
        matches!(self, Self::CommandSet { .. } | Self::ToolFamily { .. })
    }

    /// Whether this version understands the grant fully: not one it could
    /// not read, nor one with an
    /// entry or access level it does not know, nor a file that is not only
    /// read.
    pub fn readable(&self) -> bool {
        if let Self::SshDestination(destination) = self {
            return destination.readable();
        }
        !matches!(
            self,
            Self::Unknown
                | Self::Folder {
                    entry: Entry::Unknown,
                    ..
                }
                | Self::Folder {
                    access: Access::Unknown,
                    ..
                }
                | Self::Folder {
                    entry: Entry::File,
                    access: Access::Write,
                    ..
                }
                | Self::Repository {
                    access: RepositoryAccess::Unknown,
                    ..
                }
        )
    }
}

/// Whether a recorded grant is enforced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantStatus {
    /// The selected key is no longer loaded.
    KeyNotLoaded,
    /// Core cannot reach the owner's SSH agent.
    SshAgentUnavailable,
    /// The local SSH client cannot bind the session.
    ClientUnsupported,
    /// The grant is effective immediately.
    Active,
    /// The approved executable changed. A new request is needed.
    ExecutableChanged,
    /// Enforced in the agent's running launch.
    ActiveInLaunch,
    /// Recorded, and enforced from its next launch.
    Configured,
    /// Its path does not exist on its machine now.
    PathMissing,
    /// A launch or command is still being stopped.
    RevocationPending,
    /// Recorded on an unsandboxed agent, which no sandbox confines.
    RecordedOnly,
    /// A status this version does not know.
    #[default]
    #[serde(other)]
    Unknown,
}

/// One grant an agent holds, with its ID and whether it is enforced. An
/// entry that cannot be read has an empty ID, an unknown grant and an
/// unknown status: it is shown and never revoked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct GrantEntry {
    /// Its ID, which revoking it names.
    #[serde(deserialize_with = "crate::lenient_string")]
    pub id: String,
    /// What is granted.
    #[serde(deserialize_with = "or_default")]
    pub grant: Grant,
    /// Whether it is enforced.
    #[serde(deserialize_with = "or_default")]
    pub status: GrantStatus,
    /// The machine the agent is placed on, by ID.
    #[serde(deserialize_with = "crate::lenient")]
    pub agent_machine: Option<String>,
    /// That machine's name.
    #[serde(deserialize_with = "crate::lenient")]
    pub agent_machine_name: Option<String>,
    /// When it was granted, in RFC 3339.
    #[serde(deserialize_with = "crate::lenient_string")]
    pub granted_at: String,
    /// Who granted it; none for the owner.
    #[serde(deserialize_with = "crate::lenient")]
    pub granted_by: Option<String>,
    /// Why its status is what it is, written for the person.
    #[serde(deserialize_with = "crate::lenient")]
    pub status_detail: Option<String>,
}

/// What an agent reaches on GitHub, from its role, its place, its own
/// repository and its grants.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reach {
    /// Reading and writing issues on every repository the profile's GitHub
    /// connection reaches; `items` are those it may do more in.
    Profile {
        /// The repositories it may do more in.
        #[serde(default, deserialize_with = "reached")]
        items: Vec<Reached>,
    },
    /// Exactly the repositories listed.
    Repositories {
        /// The repositories, each once.
        #[serde(default, deserialize_with = "reached")]
        items: Vec<Reached>,
    },
    /// A kind this version does not know, or one it could not read.
    #[serde(other)]
    Unknown,
}

impl Default for Reach {
    /// No repository at all, as Core has it for a field left out.
    fn default() -> Self {
        Self::Repositories { items: Vec::new() }
    }
}

/// A repository an agent reaches, at the highest access any source gives.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Reached {
    /// `owner/name`.
    pub repo: String,
    /// What the agent may ask of it.
    #[serde(default = "unknown_repository", deserialize_with = "repository")]
    pub access: RepositoryAccess,
    /// Why it reaches it.
    pub source: Source,
}

/// Why an agent reaches a repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// It is the repository the agent works on.
    OwnRepository,
    /// Its role reaches it.
    Role,
    /// It was granted.
    Grant,
    /// A source this version does not know.
    #[serde(other)]
    Unknown,
}

/// What an agent reaches when it runs: its grants and its GitHub reach.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ExecutionAccess {
    /// Its grants, in the order they were made.
    #[serde(deserialize_with = "grants")]
    pub grants: Vec<GrantEntry>,
    /// What it reaches on GitHub.
    #[serde(deserialize_with = "reach")]
    pub reach: Reach,
}

/// Which agents an agent's capabilities act on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeKind {
    /// No agent.
    None,
    /// The agents listed.
    Team,
    /// Every agent of the profile but itself.
    Profile,
    /// A kind this version does not know, or none was read; never sent.
    #[default]
    #[serde(other)]
    Unknown,
}

/// The agents an agent's capabilities act on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct TargetScope {
    /// No agent, the agents listed, or the whole profile.
    #[serde(deserialize_with = "or_default")]
    pub kind: ScopeKind,
    /// The agents, by name, of a team, those `placed` with them.
    #[serde(deserialize_with = "names")]
    pub agents: Vec<String>,
    /// Those of them who are in the team because they stand below the agent,
    /// the members of swarms too. Core refuses to take one of them out by
    /// hand. Empty from a Core that doesn't tell.
    #[serde(deserialize_with = "names")]
    pub placed: Vec<String>,
}

/// The names in a list, however many: a team holds every member of the swarms
/// below its manager, and one left out here would be missing on the page.
fn names<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let Value::Array(items) = Value::deserialize(deserializer)? else {
        return Ok(Vec::new());
    };
    let name = |item| match item {
        Value::String(name) => Some(name),
        _ => None,
    };
    Ok(items.into_iter().filter_map(name).collect())
}

/// One of the ten things an agent may manage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Capability {
    /// Granting folders inside the workspace root.
    Folders,
    /// Granting repositories.
    Repos,
    /// Creating, placing, starting and stopping agents.
    Agents,
    /// Revoking grants and returning agents to the sandbox.
    Revoke,
    /// Changing profile settings, policies, skills and templates.
    ProfileSettings,
    /// Granting named browsers.
    NamedBrowsers,
    /// Granting Docker.
    Docker,
    /// Taking agents out of the sandbox.
    UnsandboxSubordinates,
    /// Answering unsandboxed agents' permission prompts.
    UnsandboxedPrompts,
    /// Managing machines and approving machines that ask to join.
    Machines,
}

impl Capability {
    /// Every capability, in Core's order.
    pub const ALL: [Self; 10] = [
        Self::Folders,
        Self::Repos,
        Self::Agents,
        Self::Revoke,
        Self::ProfileSettings,
        Self::NamedBrowsers,
        Self::Docker,
        Self::UnsandboxSubordinates,
        Self::UnsandboxedPrompts,
        Self::Machines,
    ];

    /// Its key in a record and a route.
    pub fn key(self) -> &'static str {
        match self {
            Self::Folders => "folders",
            Self::Repos => "repos",
            Self::Agents => "agents",
            Self::Revoke => "revoke",
            Self::ProfileSettings => "profile_settings",
            Self::NamedBrowsers => "named_browsers",
            Self::Docker => "docker",
            Self::UnsandboxSubordinates => "unsandbox_subordinates",
            Self::UnsandboxedPrompts => "unsandboxed_prompts",
            Self::Machines => "machines",
        }
    }
}

/// Something an agent's CLI brings along by itself, which is allowed or not
/// for each agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Extra {
    /// Connectors hosted with the CLI's account.
    HostedConnectors,
    /// Skills synced from the CLI's account.
    SyncedSkills,
    /// Skills the CLI ships with.
    BuiltinSkills,
    /// Tools its plugins add.
    PluginTools,
}

impl Extra {
    /// Every extra, in Core's order.
    pub const ALL: [Self; 4] = [
        Self::HostedConnectors,
        Self::SyncedSkills,
        Self::BuiltinSkills,
        Self::PluginTools,
    ];

    /// Its key in a record and a route.
    pub fn key(self) -> &'static str {
        match self {
            Self::HostedConnectors => "hosted_connectors",
            Self::SyncedSkills => "synced_skills",
            Self::BuiltinSkills => "builtin_skills",
            Self::PluginTools => "plugin_tools",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|extra| extra.key() == key)
    }
}

/// How far Core can hold an agent's CLI to the choice saved for an extra.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtraControl {
    /// It holds.
    Enforced,
    /// It holds in part.
    Partial,
    /// This CLI version offers no way to hold it.
    Unsupported,
    /// Whether it holds was not verified for this CLI version.
    Unverified,
    /// This CLI has no such extra.
    NotPresent,
    /// A control this version does not know.
    #[serde(other)]
    Unknown,
}

/// One extra of an agent's CLI: the saved choice and what runs.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ExtraState {
    /// The saved choice, which its next launch starts with.
    pub enabled: bool,
    /// Whether its running session has it; `None` while it does not run or
    /// when that is not known. Only with [`ExtraControl::Enforced`] does
    /// `false` mean that the session does not have it.
    pub live: Option<bool>,
    /// How far the choice holds.
    pub control: ExtraControl,
    /// What limits it, written for the person.
    pub note: Option<String>,
}

/// Core's report for this agent and its execution machine.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DevelopmentAccess {
    /// Saved choice for the next start.
    pub enabled: bool,
    /// Active in the running sandbox, if known.
    pub live: Option<bool>,
    /// Whether the next start can honour this choice.
    pub available: bool,
    /// Reason for unavailability or a platform limit.
    pub note: Option<String>,
    /// Tool folders the next start would open for reading and running.
    pub read_only: Vec<String>,
    /// Only the writable folders this setting would add.
    pub writable: Vec<String>,
}

/// One agent's access record, as Core holds it: the reply to reading it
/// and to every change of it. Read from `GET /api/agents`, it has no
/// consequence sentences and no warning. Each part is read leniently, so a
/// record is always shown; one missing a part it needs, or holding one of
/// the wrong type, is shown and never written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, remote = "Self")]
pub struct AgentAccess {
    /// The record's schema; see `SCHEMA_VERSION`.
    #[serde(alias = "access_schema_version", deserialize_with = "or_default")]
    pub schema_version: u32,
    /// The agent's name.
    #[serde(deserialize_with = "crate::lenient_string")]
    pub name: String,
    /// Raised by every change, so a newer record is told from an older one.
    #[serde(alias = "access_revision", deserialize_with = "or_default")]
    pub revision: u64,
    /// How it is confined.
    #[serde(deserialize_with = "or_default")]
    pub mode: Mode,
    /// How its running session is confined; none while it does not run.
    #[serde(deserialize_with = "lenient_live_mode")]
    pub live_mode: Option<Mode>,
    /// Whether `mode` applies only once it restarts; `None` means unknown
    /// (explicit `null`) or omitted by an older service.
    #[serde(deserialize_with = "crate::lenient")]
    pub mode_pending_until_restart: Option<bool>,
    /// Whether its unsandboxed launches skip its CLI's permission prompts.
    #[serde(deserialize_with = "or_default")]
    pub unsandboxed_skip_prompts: bool,
    /// Whether the running launch skips its CLI's permission prompts; `None`
    /// when stopped, unknown, or omitted by an older service.
    #[serde(deserialize_with = "crate::lenient")]
    pub live_unsandboxed_skip_prompts: Option<bool>,
    /// Whether a skip-prompts change waits for a restart; `None` means unknown
    /// (never "no change"), or omitted by an older service.
    #[serde(deserialize_with = "crate::lenient")]
    pub skip_prompts_pending_until_restart: Option<bool>,
    /// Pending restart changes and the guard Core requires for a guarded
    /// restart; `None` when omitted or null (older service).
    #[serde(deserialize_with = "lenient_restart_context")]
    pub restart_context: Option<Box<RestartContext>>,
    /// What it reaches when it runs.
    #[serde(deserialize_with = "or_default")]
    pub execution_access: ExecutionAccess,
    /// The latest SSH sign-in refusal, when reported.
    #[serde(deserialize_with = "crate::lenient")]
    pub ssh_last_refusal: Option<Box<super::ssh::LastRefusal>>,
    /// The agents its capabilities act on.
    #[serde(deserialize_with = "or_default")]
    pub target_scope: TargetScope,
    /// Each capability by its key, and whether the agent has it.
    #[serde(deserialize_with = "or_default")]
    pub capabilities: BTreeMap<String, bool>,
    /// What each capability lets it do, by its key, written for the person.
    #[serde(deserialize_with = "or_default")]
    pub consequences: BTreeMap<String, String>,
    /// What its configuration leaves it able to reach beyond its sandbox, or
    /// that a change waits for a restart, written for the person.
    #[serde(deserialize_with = "crate::lenient")]
    pub warning: Option<String>,
    /// Its CLI's extras, only in the agent's own record and from a Core that
    /// lists `runtime_extras_v1`. One left out here is not known.
    #[serde(deserialize_with = "extras")]
    pub extras: BTreeMap<Extra, ExtraState>,
    /// Only in the agent's own record. Missing or unreadable means unknown.
    #[serde(deserialize_with = "crate::lenient_object")]
    pub development_access: Option<Box<DevelopmentAccess>>,
    /// What the swarms it starts from now on begin with, and what the running
    /// ones are to have where Core has it count for them; only in the agent's
    /// own record. Missing or unreadable means unknown.
    #[serde(deserialize_with = "crate::lenient_object")]
    pub swarm_access: Option<Box<SwarmAccess>>,
    /// How that stands in each swarm it runs now, only in the agent's own
    /// record and from a Core that lists `swarm_access_running_v1`.
    #[serde(skip)]
    pub swarm_states: SwarmStates,
    /// Whether every part the record needs was read, of its own type.
    #[serde(skip)]
    complete: bool,
}

impl<'de> Deserialize<'de> for AgentAccess {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        /// The parts a record needs, with their types; values of a kind this
        /// version does not know are left to the lenient read.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Required {
            #[serde(alias = "access_schema_version")]
            schema_version: u32,
            #[serde(alias = "access_revision")]
            revision: u64,
            mode: String,
            unsandboxed_skip_prompts: bool,
            execution_access: Execution,
            target_scope: Scope,
            capabilities: BTreeMap<String, bool>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Execution {
            grants: Vec<Value>,
            reach: serde_json::Map<String, Value>,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Scope {
            kind: String,
            agents: Vec<String>,
        }
        let value = Value::deserialize(deserializer)?;
        let complete = Required::deserialize(&value).is_ok();
        let swarm_states = swarm_states::read(&value["swarm_access"]);
        let mut access = AgentAccess::deserialize(value).map_err(serde::de::Error::custom)?;
        access.complete = complete;
        access.swarm_states = swarm_states;
        if let Some(swarms) = &mut access.swarm_access {
            swarms.revision = access.revision;
        }
        Ok(access)
    }
}

/// What a restart would encounter while Core revokes access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingRevocation {
    /// Nothing is being revoked.
    None,
    /// Only SSH connections remain. A restart finishes the revocation.
    Ssh,
    /// Only commands are stopping.
    Commands,
    /// Another grant, a mixture, or a pending flag without grant evidence.
    Other,
}

impl AgentAccess {
    /// Classify every pending grant, including those absent from pending_changes.
    pub fn pending_revocation(&self) -> PendingRevocation {
        let mut kind = PendingRevocation::None;
        for entry in self
            .execution_access
            .grants
            .iter()
            .filter(|g| g.status == GrantStatus::RevocationPending)
        {
            let next = match &entry.grant {
                Grant::SshDestination(_) if entry.grant.readable() => PendingRevocation::Ssh,
                grant if grant.is_command() => PendingRevocation::Commands,
                _ => return PendingRevocation::Other,
            };
            if kind != PendingRevocation::None && kind != next {
                return PendingRevocation::Other;
            }
            kind = next;
        }
        if kind == PendingRevocation::None
            && self
                .restart_context
                .as_deref()
                .is_some_and(RestartContext::is_revocation_pending)
        {
            return PendingRevocation::Other;
        }
        kind
    }

    /// Whether every part the record needs was read, of its own type.
    pub fn complete(&self) -> bool {
        self.complete
    }

    /// Keep the record shown as it is, but no longer written: a reply for
    /// its agent could not be read.
    pub fn mark_incomplete(&mut self) {
        self.complete = false;
    }

    /// Whether this version may change the record: every part it needs was
    /// read, at a schema and mode it knows, with every capability.
    /// Otherwise it is shown and nothing is sent.
    pub fn writable(&self) -> bool {
        self.complete
            && self.schema_version == SCHEMA_VERSION
            && self.mode != Mode::Unknown
            && Capability::ALL
                .iter()
                .all(|capability| self.capabilities.contains_key(capability.key()))
    }

    /// How it is confined now and from its next start.
    pub fn confinement(&self) -> Confinement {
        Confinement {
            next: Some(self.mode),
            live: self.live_mode,
            pending: self.mode_pending_until_restart.unwrap_or(false),
        }
    }

    /// Whether the agent has `capability`.
    pub fn has(&self, capability: Capability) -> bool {
        self.capabilities
            .get(capability.key())
            .copied()
            .unwrap_or_default()
    }
}

/// One registered agent's place and access, as `GET /api/agents` lists it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Agent {
    /// Its name.
    pub name: String,
    /// The registration it is: an agent forgotten and registered again
    /// under its name is another, whose revisions start again.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub registration_id: Option<String>,
    /// The repository it owns, or empty.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub repo: String,
    /// Its tags.
    #[serde(default, deserialize_with = "crate::lenient_strings")]
    pub tags: Vec<String>,
    /// The machine it runs on, when reported.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub machine: Option<crate::Machine>,
    /// Its role; none when no role is set.
    #[serde(default, deserialize_with = "role")]
    pub role: Option<Role>,
    /// The agent directly above it; none directly under the owner. Read
    /// strictly, as placing the agent sends it back: an item without a
    /// readable one is not listed.
    #[serde(deserialize_with = "Option::deserialize")]
    pub superior: Option<String>,
    /// Who it acts as on GitHub; none while the profile has no GitHub
    /// credential.
    #[serde(default, deserialize_with = "agent_github")]
    pub github: Option<super::github_identity::AgentGitHub>,
    /// Its access record, without consequence sentences or warning.
    #[serde(skip)]
    pub access: AgentAccess,
}

impl Agent {
    /// Whether a swarm brought it ([`crate::is_swarm_agent`]).
    pub fn is_swarm_agent(&self) -> bool {
        self.swarm().is_some()
    }

    /// The swarm that brought it; none for a standing agent.
    pub fn swarm(&self) -> Option<&str> {
        let role = match self.role {
            Some(Role::SwarmCoordinator) => Some("swarm_coordinator"),
            Some(Role::SwarmMember) => Some("swarm_member"),
            _ => None,
        };
        crate::swarm_agents::swarm_of(role, &self.tags)
    }
}

/// The agents whose access is recorded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overview {
    /// Registered agents in Core's order.
    pub agents: Vec<Agent>,
}

/// The reply to placing an agent: where it stands now.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Placed {
    /// The agent's name.
    pub name: String,
    /// Its role.
    pub role: Role,
    /// The agent directly above it; none directly under the owner.
    #[serde(default)]
    pub superior: Option<String>,
}

/// What a role gives an agent when it is set: the reply to
/// `GET /api/roles/{role}/defaults`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RoleDefaults {
    /// The role.
    pub role: Role,
    /// The scope it starts with.
    #[serde(deserialize_with = "default_scope")]
    pub target_scope: ScopeKind,
    /// The capabilities it starts with, by key.
    pub capabilities: BTreeMap<String, bool>,
    /// What each capability lets it do, by its key.
    #[serde(default)]
    pub consequences: BTreeMap<String, String>,
}

/// What switching an agent's mode would do: the reply to
/// `GET /api/agents/{name}/mode/preflight`. A reply missing any yes-or-no
/// answer can't be read, so the switch stays closed.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Preflight {
    /// Whether the switch can be made.
    pub compatible: bool,
    /// Why it cannot, each written for the person.
    #[serde(default)]
    pub reasons: Vec<String>,
    /// Whether it starts the agent's CLI session afresh.
    pub native_session_resets: bool,
    /// What that means, written for the person.
    pub session_reset_notice: Option<String>,
    /// Whether the agent runs now.
    pub running: bool,
    /// Whether it turns skipping permission prompts off.
    pub unsandboxed_skip_prompts_cleared: bool,
    /// What the new mode risks, written for the person.
    pub warning: Option<String>,
}

/// The reply to switching an agent's mode.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ModeChanged {
    /// The record now.
    pub access: AgentAccess,
    /// Whether the switch started its CLI session afresh.
    #[serde(default)]
    pub native_session_resets: bool,
    /// What that means, written for the person.
    #[serde(default)]
    pub session_reset_notice: Option<String>,
}

/// The reply to setting whether an unsandboxed agent skips its CLI's
/// permission prompts.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SkipPromptsChanged {
    /// The record now.
    pub access: AgentAccess,
    /// What skipping them risks, written for the person.
    #[serde(default)]
    pub warning: Option<String>,
}

/// Whether a revocation is complete.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevocationStatus {
    /// No launch keeps the grant.
    Done,
    /// Recorded; a live launch keeps it until it ends or its machine is
    /// reached.
    Pending,
    /// A status this version does not know.
    #[default]
    #[serde(other)]
    Unknown,
}

/// How a revocation went.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Revocation {
    /// Whether it is complete.
    pub status: RevocationStatus,
    /// Why it is pending, written for the person.
    pub reason: Option<String>,
}

/// The reply to revoking a grant.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Revoked {
    /// The record now.
    pub access: AgentAccess,
    /// How the revocation went.
    #[serde(default)]
    pub revocation: Revocation,
}

/// A revocation in a bulk edit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BulkRevoke {
    /// This grant.
    Grant {
        /// The grant.
        grant: Grant,
    },
    /// Every grant, or every grant of one kind, such as `docker`.
    All {
        /// The kind.
        #[serde(skip_serializing_if = "Option::is_none")]
        grant_kind: Option<String>,
    },
}

/// One edit made to several agents: `POST /api/access/bulk`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct BulkEdit {
    /// The agents selected for this edit.
    pub agents: Vec<Chosen>,
    /// Grants to add to each.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub add_grants: Vec<Grant>,
    /// Grants to take from each.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub revoke: Vec<BulkRevoke>,
    /// Capabilities to set on each, by key.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub set_capabilities: BTreeMap<String, bool>,
}

/// How a bulk edit went for one agent.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct BulkResult {
    /// The agent.
    pub agent: String,
    /// Whether every part of the edit was made.
    #[serde(default)]
    pub ok: bool,
    /// Its record now, when it was.
    #[serde(default)]
    pub access: Option<AgentAccess>,
    /// How its revocations went, when there were any.
    #[serde(default)]
    pub revocation: Option<Revocation>,
    /// Why it was not.
    #[serde(default)]
    pub error: Option<Refusal>,
}

/// Why an action was outside the caller's authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorityReason {
    /// The caller lacks the capability it needs.
    MissingCapability,
    /// The agent acted on is outside the caller's scope.
    OutsideTargetScope,
    /// An agent tried to change its own access.
    SelfModification,
    /// The caller tried to appoint or manage a peer or higher role.
    PeerOrHigherRole,
    /// Only the owner may do it.
    RootOwnerOnly,
    /// A reason this version does not know.
    #[serde(other)]
    Unknown,
}

/// Core's refusal of a change, with the fields its code carries.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Refusal {
    /// Its code, such as `outside_authority`.
    pub code: String,
    /// Its message, written for the person.
    pub message: String,
    /// Why an `outside_authority` refusal was made.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub reason: Option<AuthorityReason>,
    /// The capability it needed, by key.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub capability: Option<String>,
    /// Why a mode switch cannot be made, each written for the person.
    #[serde(default, deserialize_with = "crate::lenient_strings")]
    pub reasons: Vec<String>,
    /// The agents a `registration_changed` refusal is about: each was replaced
    /// by another under its name. Boxed to keep the results that carry a
    /// refusal small.
    #[serde(default, deserialize_with = "crate::lenient_strings")]
    pub agents: Box<[String]>,
}

/// What a cleanup notice says was left on disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupKind {
    /// The old file of program secrets.
    ProgramSecretsFile,
    /// The old folder of AWS accounts.
    AwsAccountsFolder,
    /// A kind this version does not know.
    #[default]
    #[serde(other)]
    Unknown,
}

/// A file or folder Core no longer uses and left on disk, until the owner
/// dismisses the notice. Dismissing it never touches the file.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CleanupNotice {
    /// Its ID, which dismissing it names.
    pub id: String,
    /// What was left.
    #[serde(default, deserialize_with = "or_default")]
    pub kind: CleanupKind,
    /// The machine it is on, by ID.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub machine: String,
    /// That machine's name, when known.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub machine_name: Option<String>,
    /// Its absolute path.
    pub path: String,
    /// The names of the variables in it, never their values.
    #[serde(default, deserialize_with = "crate::lenient_strings")]
    pub names: Vec<String>,
    /// The agents that used it.
    #[serde(default, deserialize_with = "crate::lenient_strings")]
    pub agents: Vec<String>,
}

/// A change Core did not make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Core refused it and said why, for the person.
    Refused(Refusal),
    /// The record changed since the change was drawn up: what it holds now.
    Stale(Box<AgentAccess>),
    /// A browser's policies changed since the change was drawn up: what
    /// they are now, when the refusal could be read.
    StalePolicies(Option<Box<super::browsers::CurrentPolicies>>),
    /// A browser's sites changed since the change was drawn up.
    StaleSites,
    /// The connection failed, the change could not be sent, or Core
    /// gave no reason; a refusal without one keeps its status.
    Connection(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::said(error, error.home_refusal())
    }
}

impl Failure {
    /// As from an [`Error`], of something only read: a home that is away is
    /// not said to have refused a change.
    fn unread(error: Error) -> Self {
        Self::said(error, error.home_unread())
    }

    /// `error`, with `home` to say of a home that is away.
    fn said(error: Error, home: Option<&'static str>) -> Self {
        match (error.home_code(), home) {
            (Some(code), Some(message)) => Self::Refused(Refusal {
                code: code.into(),
                message: message.into(),
                reason: None,
                capability: None,
                reasons: Vec::new(),
                agents: Box::default(),
            }),
            _ => Self::Connection(error),
        }
    }
}

/// How long a change that stops nothing may wait for Core to answer.
const CHANGE_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

impl Connection {
    /// Read every registered agent's place and access. Runs on an I/O worker.
    pub fn access_overview(&self) -> Result<Overview, Error> {
        let response = self.response("/api/agents", None, RESPONSE_LIMIT)?;
        successful(&response)?;
        overview(&response.body)
    }

    /// Read the agent `name`'s whole access record. Runs on an I/O worker.
    pub fn agent_access(&self, name: &str) -> Result<AgentAccess, Error> {
        let response = self.response(&agent_path(name, "access")?, None, RESPONSE_LIMIT)?;
        successful(&response)?;
        serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)
    }

    /// Give the agent `name` `capability`, or take it away. Runs on an I/O
    /// worker.
    pub fn set_capability(
        &self,
        chosen: &Chosen,
        capability: Capability,
        enabled: bool,
    ) -> Result<AgentAccess, Failure> {
        let action = format!("capabilities/{}", capability.key());
        let body = json!({ "enabled": enabled });
        self.change_access(chosen, None, "PUT", &action, Some(body))
    }

    /// Allow the agent `name` `extra` of its CLI, or not. Runs on an I/O
    /// worker.
    pub fn set_runtime_extra(
        &self,
        chosen: &Chosen,
        extra: Extra,
        enabled: bool,
    ) -> Result<AgentAccess, Failure> {
        let action = format!("extras/{}", extra.key());
        let body = json!({ "enabled": enabled });
        self.change_access(chosen, None, "PUT", &action, Some(body))
    }

    /// Set the agent's development access for its next start. Runs on an I/O worker.
    pub fn set_development_access(
        &self,
        chosen: &Chosen,
        enabled: bool,
    ) -> Result<AgentAccess, Failure> {
        if !self.development_access_listed() {
            return Err(Error::Unsupported.into());
        }
        let body = json!({ "enabled": enabled });
        self.change_access(chosen, None, "PUT", "development-access", Some(body))
    }

    /// Set which agents the agent `name`'s capabilities act on. Runs on an
    /// I/O worker.
    pub fn set_scope_kind(&self, chosen: &Chosen, kind: ScopeKind) -> Result<AgentAccess, Failure> {
        if kind == ScopeKind::Unknown {
            return Err(Error::Invalid.into());
        }
        let body = json!({ "kind": kind });
        self.change_access(chosen, None, "PUT", "scope/kind", Some(body))
    }

    /// Add `agent` to the agent `name`'s team. Runs on an I/O worker.
    pub fn add_scope_agent(&self, chosen: &Chosen, agent: &Chosen) -> Result<AgentAccess, Failure> {
        if !crate::valid_agent(&agent.name) {
            return Err(Error::Invalid.into());
        }
        let body = json!({ "agent": agent });
        self.change_access(chosen, Some(agent), "POST", "scope/agents", Some(body))
    }

    /// Take `agent` out of the agent `name`'s team. Runs on an I/O worker.
    pub fn remove_scope_agent(
        &self,
        chosen: &Chosen,
        agent: &Chosen,
    ) -> Result<AgentAccess, Failure> {
        if !crate::valid_agent(&agent.name) {
            return Err(Error::Invalid.into());
        }
        let action = format!("scope/agents/{}", encode(&agent.name));
        self.change_access(chosen, Some(agent), "DELETE", &action, None)
    }

    /// Grant `grant` to the agent `name`; granting a repository it already
    /// has sets the new access instead. Runs on an I/O worker.
    pub fn grant(&self, chosen: &Chosen, grant: &Grant) -> Result<AgentAccess, Failure> {
        let body = json!({ "grant": sendable(grant)? });
        self.change_access(chosen, None, "POST", "grant", Some(body))
    }

    /// Take the grant `id` from the agent `name`. Core answers once any
    /// launch that holds it has stopped. Runs on an I/O worker.
    pub fn revoke(&self, name: &str, id: &str) -> Result<Revoked, Failure> {
        if id.is_empty() {
            return Err(Error::Invalid.into());
        }
        let path = agent_path(name, &format!("grants/{}", encode(id)))?;
        let response = self.send_change_within("DELETE", &path, None, super::LIFECYCLE_WAIT)?;
        let mut revoked: Revoked =
            serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        if response.status == 202 {
            revoked.revocation.status = RevocationStatus::Pending;
        }
        Ok(revoked)
    }

    /// Read what Core no longer uses and left on disk; none from a Core
    /// without the route. One that can't be read is left out. Runs on an I/O
    /// worker.
    pub fn cleanup_notices(&self) -> Result<Vec<CleanupNotice>, Error> {
        #[derive(Deserialize)]
        struct Document {
            items: Vec<Value>,
        }
        let response = self.response("/api/cleanup-notices", None, RESPONSE_LIMIT)?;
        if response.status == 404 {
            return Ok(Vec::new());
        }
        successful(&response)?;
        let document: Document =
            serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        Ok(document
            .items
            .into_iter()
            .filter_map(|item| serde_json::from_value(item).ok())
            .collect())
    }

    /// Dismiss the cleanup notice `id`, leaving what it names on disk. Runs
    /// on an I/O worker.
    pub fn dismiss_cleanup_notice(&self, id: &str) -> Result<(), Failure> {
        if id.is_empty() {
            return Err(Error::Invalid.into());
        }
        let path = format!("/api/cleanup-notices/{}", encode(id));
        self.send_change("DELETE", &path, None).map(drop)
    }

    /// What switching the agent `name` to `mode` would do. Runs on an I/O
    /// worker.
    pub fn mode_preflight(&self, name: &str, mode: Mode) -> Result<Preflight, Failure> {
        let mode = match mode {
            Mode::Sandboxed => "sandboxed",
            Mode::Unsandboxed => "unsandboxed",
            Mode::Unknown => return Err(Error::Invalid.into()),
        };
        let path = agent_path(name, &format!("mode/preflight?mode={mode}"))?;
        let response = self
            .response(&path, None, RESPONSE_LIMIT)
            .map_err(Failure::unread)?;
        refusal(&response)?;
        Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?)
    }

    /// Set how the agent `name` is confined. Runs on an I/O worker.
    pub fn set_mode(&self, chosen: &Chosen, mode: Mode) -> Result<ModeChanged, Failure> {
        if mode == Mode::Unknown {
            return Err(Error::Invalid.into());
        }
        let body = json!({ "mode": mode });
        self.change_access(chosen, None, "PUT", "mode", Some(body))
    }

    /// Set whether the unsandboxed agent `name` skips its CLI's permission
    /// prompts. Runs on an I/O worker.
    pub fn set_skip_prompts(
        &self,
        chosen: &Chosen,
        enabled: bool,
    ) -> Result<SkipPromptsChanged, Failure> {
        let body = json!({ "enabled": enabled });
        self.change_access(chosen, None, "PUT", "unsandboxed-skip-prompts", Some(body))
    }

    /// Restart the running agent `name` into a fresh session (`resume: false`,
    /// `start: true`) only while Core's `restart_context` still matches
    /// `access.restart_context` verbatim. Uses `LIFECYCLE_WAIT`, never falls back to an
    /// unguarded restart (including on 422), and never retries on its own.
    /// Runs on an I/O worker.
    pub fn restart_with_context(
        &self,
        access: &AgentAccess,
        reason: &str,
    ) -> Result<RestartJob, RestartFailure> {
        let local_refused = |code: &str, message: &str| {
            RestartFailure::Refused(Refusal {
                code: code.into(),
                message: message.into(),
                reason: None,
                capability: None,
                reasons: Vec::new(),
                agents: Box::default(),
            })
        };
        let name = &access.name;
        if !crate::valid_agent(name) {
            return Err(local_refused(
                "invalid_request",
                "This session is not a registered agent.",
            ));
        }
        let reason = valid_restart_reason(reason)
            .map_err(|message| local_refused("invalid_request", message))?;
        let Some(expected) = access
            .restart_context
            .as_deref()
            .filter(|ctx| access.writable() && ctx.offers_restart_choices(access, None))
        else {
            return Err(local_refused(
                "invalid_request",
                "Restart now requires a running launch with pending changes or an SSH revocation and no other revocation.",
            ));
        };
        let body = serde_json::to_vec(&json!({
            "expected_restart_context": expected.raw,
            "reason": reason,
            "resume": false,
            "start": true,
        }))
        .map_err(|_| local_refused("invalid_request", "Could not encode restart request."))?;
        let path = agent_path(name, "restart")
            .map_err(|_| local_refused("invalid_request", "Invalid agent name."))?;
        let response = match self.write_within(
            "POST",
            &path,
            Some(body),
            None,
            super::LIFECYCLE_WAIT,
        ) {
            Ok(response) => response,
            Err(error) if error.nothing_was_taken() => {
                return Err(local_refused(
                    error.home_code().unwrap_or("binding_mismatch"),
                    error.home_refusal().unwrap_or(
                        "The Agent Interface Core profile binding was refused. No restart was sent.",
                    ),
                ));
            }
            Err(error) => return Err(RestartFailure::Unknown(error)),
        };
        if (200..300).contains(&response.status) {
            return decode_restart_job(&response.body, name)
                .ok_or(RestartFailure::Unknown(Error::Invalid));
        }
        let raw_detail = serde_json::from_slice::<Value>(&response.body)
            .ok()
            .and_then(|v| v.get("detail").cloned());
        if response.status == 409
            && raw_detail.as_ref().is_some_and(|d| {
                d.get("reason").and_then(Value::as_str) == Some("stale_restart_context")
                    || d.get("code").and_then(Value::as_str) == Some("stale_restart_context")
            })
        {
            let message = raw_detail
                .as_ref()
                .and_then(|d| d.get("message").and_then(Value::as_str))
                .filter(|m| !m.trim().is_empty())
                .unwrap_or(
                    "Pending changes or launch state changed. Refresh access before restarting.",
                )
                .to_owned();
            return Err(RestartFailure::StaleRestartContext(Refusal {
                code: "stale_restart_context".into(),
                message,
                reason: None,
                capability: None,
                reasons: Vec::new(),
                agents: Box::default(),
            }));
        }
        match refusal(&response) {
            Err(Failure::Refused(r))
                if matches!(r.code.as_str(), "outcome_unknown" | "internal") =>
            {
                Err(RestartFailure::Unknown(Error::Refused(response.status)))
            }
            Err(Failure::Refused(r)) if (400..500).contains(&response.status) => {
                Err(RestartFailure::Refused(r))
            }
            Err(_) if (400..500).contains(&response.status) => Err(local_refused(
                &format!("http_{}", response.status),
                match response.status {
                    401 | 403 => "Agent Interface Core refused access to restart this agent.",
                    404 => "This agent is not registered.",
                    409 => "This agent cannot be restarted right now.",
                    422 => "Agent Interface Core refused the restart request.",
                    _ => "Agent Interface Core refused the restart request.",
                },
            )),
            _ => Err(RestartFailure::Unknown(Error::Refused(response.status))),
        }
    }

    /// Make `edit` to each of its agents, which succeeds or fails for each
    /// on its own. Its revokes may stop agents, as [`Self::revoke`] does.
    /// Runs on an I/O worker.
    pub fn bulk_edit(&self, edit: &BulkEdit) -> Result<Vec<BulkResult>, Failure> {
        #[derive(Deserialize)]
        struct Results {
            results: Vec<BulkResult>,
        }
        for grant in &edit.add_grants {
            sendable(grant)?;
        }
        for revoke in &edit.revoke {
            match revoke {
                BulkRevoke::Grant { grant } => {
                    sendable(grant)?;
                }
                BulkRevoke::All { grant_kind }
                    if matches!(
                        grant_kind.as_deref(),
                        None | Some("command_set" | "tool_family" | "ssh_destination")
                    ) =>
                {
                    return Err(Error::Invalid.into());
                }
                BulkRevoke::All { .. } => {}
            }
        }
        let body = self.for_registrations(
            serde_json::to_value(edit).map_err(|_| Error::Invalid)?,
            registration::ACCESS,
            edit.agents
                .iter()
                .map(|a| (a.name.as_str(), a.registration_id.as_deref())),
        )?;
        let results: Results = self.change_access_within(
            "POST",
            "/api/access/bulk".to_owned(),
            Some(body),
            super::LIFECYCLE_WAIT,
        )?;
        Ok(results.results)
    }

    /// What setting `role` gives an agent. Runs on an I/O worker.
    pub fn role_defaults(&self, role: Role) -> Result<RoleDefaults, Error> {
        if role == Role::Unknown {
            return Err(Error::Invalid);
        }
        let Ok(Value::String(role)) = serde_json::to_value(role) else {
            return Err(Error::Invalid);
        };
        let path = format!("/api/roles/{role}/defaults");
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        successful(&response)?;
        let defaults: RoleDefaults =
            serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        // Another role's defaults are no answer to this one.
        if serde_json::to_value(defaults.role).ok() != Some(Value::String(role)) {
            return Err(Error::Invalid);
        }
        Ok(defaults)
    }

    /// Give the agent `name` a role and the agent directly above it, none
    /// for directly under the owner: always the superior last read, as a
    /// superior left out places the agent under the owner. Runs on an I/O
    /// worker.
    pub fn place(
        &self,
        chosen: &Chosen,
        role: Role,
        superior: Option<&Chosen>,
    ) -> Result<Placed, Failure> {
        if role == Role::Unknown || superior.is_some_and(|above| !crate::valid_agent(&above.name)) {
            return Err(Error::Invalid.into());
        }
        let body = json!({ "role": role, "superior": superior });
        self.change_access(chosen, superior, "PUT", "place", Some(body))
    }

    pub(super) fn change_access<T: DeserializeOwned>(
        &self,
        chosen: &Chosen,
        other: Option<&Chosen>,
        method: &'static str,
        action: &str,
        mut body: Option<Value>,
    ) -> Result<T, Failure> {
        let path = agent_path(&chosen.name, action)?;
        let path = self
            .access_path(path, chosen, other, body.as_mut())
            .map_err(Failure::Refused)?;
        self.change_access_within(method, path, body, CHANGE_WAIT)
    }

    fn change_access_within<T: DeserializeOwned>(
        &self,
        method: &'static str,
        path: String,
        body: Option<Value>,
        wait: std::time::Duration,
    ) -> Result<T, Failure> {
        let response = self.send_change_within(method, &path, body, wait)?;
        Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?)
    }

    /// Send a change with `body`, if any, and keep Core's refusal.
    pub(super) fn send_change(
        &self,
        method: &'static str,
        path: &str,
        body: Option<Value>,
    ) -> Result<local::Response, Failure> {
        self.send_change_within(method, path, body, CHANGE_WAIT)
    }

    /// [`Self::send_change`], waiting at most `wait` for the reply.
    pub(super) fn send_change_within(
        &self,
        method: &'static str,
        path: &str,
        body: Option<Value>,
        wait: std::time::Duration,
    ) -> Result<local::Response, Failure> {
        let body = body
            .map(|body| serde_json::to_vec(&body))
            .transpose()
            .map_err(|_| Error::Invalid)?;
        // The access routes take no request ID: a repeated change records
        // the same state.
        let response = self.write_within(method, path, body, None, wait)?;
        refusal(&response)?;
        Ok(response)
    }
}

pub(super) fn agent_path(name: &str, action: &str) -> Result<String, Error> {
    if !crate::valid_agent(name) {
        return Err(Error::Invalid);
    }
    Ok(format!("/api/agents/{}/{action}", encode(name)))
}

/// A grant as a body carries it; one this version could not read, or one
/// with an access level it does not know, is never sent, as it would not be
/// the same grant.
fn sendable(grant: &Grant) -> Result<Value, Error> {
    if grant.is_command() || matches!(grant, Grant::SshDestination(_)) || !grant.readable() {
        return Err(Error::Invalid);
    }
    serde_json::to_value(grant).map_err(|_| Error::Invalid)
}

/// A refused change keeps Core's code, message and the fields its code
/// carries; a stale one, the record Core holds now; one without a
/// message keeps its status.
pub(crate) fn refusal(response: &local::Response) -> Result<(), Failure> {
    if (200..300).contains(&response.status) {
        return Ok(());
    }
    #[derive(Deserialize)]
    struct Stale<'a> {
        code: String,
        #[serde(borrow, default)]
        current_access: Option<&'a RawValue>,
        #[serde(borrow, default)]
        current_policies: Option<&'a RawValue>,
    }
    let detail = super::response_detail(response).unwrap_or_default();
    // Stale even without a readable record: an incomplete one, never
    // written.
    if let Ok(stale) = serde_json::from_str::<Stale>(detail)
        && stale.code == "stale_revision"
    {
        // A browser's policies, not an agent's record.
        if stale.current_policies.is_some() {
            let current = serde_json::from_str(detail).ok().map(Box::new);
            return Err(Failure::StalePolicies(current));
        }
        let current = stale
            .current_access
            .and_then(|raw| serde_json::from_str(raw.get()).ok())
            .unwrap_or_default();
        return Err(Failure::Stale(Box::new(current)));
    }
    match serde_json::from_str::<Refusal>(detail) {
        Ok(refusal) if !refusal.message.trim().is_empty() => Err(Failure::Refused(refusal)),
        _ => Err(successful(response).unwrap_err().into()),
    }
}

pub(super) fn overview(body: &[u8]) -> Result<Overview, Error> {
    let agents = decode_agents(body).ok_or(Error::Invalid)?;
    Ok(Overview { agents })
}

/// Configured agents from an agents reply. An item that cannot be read or
/// one Core does not manage is left out; the reply itself must be
/// readable.
fn decode_agents(body: &[u8]) -> Option<Vec<Agent>> {
    #[derive(Deserialize)]
    struct Document<'a> {
        #[serde(borrow)]
        items: Vec<&'a RawValue>,
    }
    let document: Document = serde_json::from_slice(body).ok()?;
    Some(
        document
            .items
            .into_iter()
            .filter_map(|raw| {
                let configured = serde_json::from_str::<Value>(raw.get())
                    .is_ok_and(|item| item["configured"] != Value::Bool(false));
                let mut agent: Agent = serde_json::from_str(raw.get()).ok()?;
                agent.access = serde_json::from_str(raw.get()).ok()?;
                // Only a detail or change reply can report the tool folders.
                agent.access.development_access = None;
                (configured && crate::valid_agent(&agent.name)).then_some(agent)
            })
            .collect(),
    )
}

/// A value read leniently: one that cannot be read is `T`'s default, which
/// for every field it is used on is the value shown read-only.
pub(crate) fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    let raw = <Box<RawValue> as Deserialize>::deserialize(deserializer)?;
    Ok(serde_json::from_str(raw.get()).unwrap_or_default())
}

fn reach<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Reach, D::Error> {
    let raw = <Box<RawValue> as Deserialize>::deserialize(deserializer)?;
    Ok(serde_json::from_str(raw.get()).unwrap_or(Reach::Unknown))
}

fn default_scope<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<ScopeKind, D::Error> {
    #[derive(Deserialize)]
    struct Scope {
        #[serde(default, deserialize_with = "or_default")]
        kind: ScopeKind,
    }
    Ok(Scope::deserialize(deserializer)?.kind)
}

fn role<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Role>, D::Error> {
    let raw = <Box<RawValue> as Deserialize>::deserialize(deserializer)?;
    if raw.get().trim() == "null" {
        return Ok(None);
    }
    Ok(Some(
        serde_json::from_str(raw.get()).unwrap_or(Role::Unknown),
    ))
}

/// Present malformed `Agent.github` fails closed to unknown mode/source so
/// the UI renders it read-only instead of hiding it.
fn agent_github<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<super::github_identity::AgentGitHub>, D::Error> {
    let raw = <Box<RawValue> as Deserialize>::deserialize(deserializer)?;
    if raw.get().trim() == "null" {
        return Ok(None);
    }
    Ok(Some(serde_json::from_str(raw.get()).unwrap_or(
        super::github_identity::AgentGitHub {
            mode: super::github_identity::Mode::Unknown,
            source: super::github_identity::Source::Unknown,
        },
    )))
}

/// Grants, each read on its own: one that cannot be read is an unreadable
/// entry, so none is hidden. A present non-array container fails closed to
/// one unreadable entry.
fn grants<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<GrantEntry>, D::Error> {
    let raw = <Box<RawValue> as Deserialize>::deserialize(deserializer)?;
    let Ok(items) = serde_json::from_str::<Vec<&RawValue>>(raw.get()) else {
        return Ok(vec![GrantEntry::default()]);
    };
    Ok(items
        .into_iter()
        .map(|entry| serde_json::from_str(entry.get()).unwrap_or_default())
        .collect())
}

/// Extras, each read on its own: one that is missing or cannot be read is
/// left out, as not known.
fn extras<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<Extra, ExtraState>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(Extra::ALL
        .into_iter()
        .filter_map(|extra| {
            let state = ExtraState::deserialize(value.get(extra.key())?).ok()?;
            Some((extra, state))
        })
        .collect())
}

fn unknown_access() -> Access {
    Access::Unknown
}

fn unknown_repository() -> RepositoryAccess {
    RepositoryAccess::Unknown
}

fn access<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Access, D::Error> {
    // A tagged enum's fields arrive buffered, which raw JSON cannot borrow.
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or(Access::Unknown))
}

fn entry<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Entry, D::Error> {
    // A tagged enum's fields arrive buffered, which raw JSON cannot borrow.
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

fn repository<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<RepositoryAccess, D::Error> {
    // A tagged enum's fields arrive buffered, which raw JSON cannot borrow.
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or(RepositoryAccess::Unknown))
}

fn lenient_restart_context<'de, D>(deserializer: D) -> Result<Option<Box<RestartContext>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(Box::new(RestartContext::parse_raw(value))))
}

fn decode_restart_job(body: &[u8], expected_agent: &str) -> Option<RestartJob> {
    #[derive(Deserialize)]
    struct Wire {
        id: i64,
        session: String,
        #[serde(default, deserialize_with = "crate::lenient")]
        status: Option<super::runtime_accounts::RestartStatus>,
        #[serde(default, deserialize_with = "crate::lenient")]
        phase: Option<String>,
        #[serde(default)]
        result: super::runtime_accounts::RestartResult,
    }
    let wire: Wire = serde_json::from_slice(body).ok()?;
    if wire.session != expected_agent {
        return None;
    }
    Some(RestartJob {
        id: wire.id,
        session: wire.session,
        status: wire.status,
        phase: wire.phase.filter(|p| !p.trim().is_empty()),
        result: wire.result,
    })
}

fn reached<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Reached>, D::Error> {
    // A tagged enum's fields arrive buffered, which raw JSON cannot borrow.
    let items = Value::deserialize(deserializer)?;
    let Value::Array(items) = items else {
        return Err(serde::de::Error::custom("reach items must be an array"));
    };
    items
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<Vec<Reached>, _>>()
        .map_err(serde::de::Error::custom)
}
