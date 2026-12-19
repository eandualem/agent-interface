//! What each agent may reach and what it may manage, on Core's
//! per-agent access record: `GET /api/agents` (each agent's record without
//! its consequence sentences), `GET /api/agents/{name}/access`, the atomic
//! changes `PUT .../capabilities/{capability}`, `PUT .../scope/kind`,
//! `POST .../scope/agents`, `DELETE .../scope/agents/{agent}`,
//! `POST .../grant`, `DELETE .../grants/{id}`, `POST .../secrets`,
//! `PUT .../mode` after `GET .../mode/preflight`,
//! `PUT .../unsandboxed-skip-prompts`, `POST /api/access/bulk`, and the role
//! with `GET /api/roles/{role}/defaults` and `PUT /api/agents/{name}/place`.
//!
//! Core judges every change and replies with the record as it holds it
//! now, or a refusal whose message is written for the person. A record this
//! version cannot fully read is shown, never changed: see
//! [`AgentAccess::writable`].
use super::{Connection, Error, successful};
use crate::{RESPONSE_LIMIT, Swarm, transport::local, views::encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json, value::RawValue};
use std::collections::BTreeMap;

/// The access record's schema this version reads and writes; a record of
/// another schema is shown read-only.
const SCHEMA_VERSION: u32 = 1;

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
    /// Every role an agent can be placed in, in the order a person picks one.
    pub const ALL: [Self; 6] = [
        Self::Orchestrator,
        Self::Coordinator,
        Self::Main,
        Self::Reviewer,
        Self::SwarmCoordinator,
        Self::SwarmMember,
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

/// Something outside its own workspace an agent may reach. Folders and
/// secrets are on one machine, named by ID with its name beside it in a
/// reply; a browser and Docker belong to the profile, their machine only
/// informative. A grant from a reply is sent back as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Grant {
    /// A folder and everything below it.
    Folder {
        /// The machine it is on, by ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        /// That machine's name, in a reply.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine_name: Option<String>,
        /// Its absolute path.
        path: String,
        /// What the agent may do there.
        #[serde(default = "unknown_access", deserialize_with = "access")]
        access: Access,
        /// A read-only folder outside the profile's workspace root, which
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
    /// A secret a program reads as a file.
    SecretFile {
        /// The machine it is on, by ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        /// That machine's name, in a reply.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine_name: Option<String>,
        /// Its absolute path.
        path: String,
        /// A file outside the profile's workspace root, which only the
        /// owner grants; sent back as read, or Core refuses the grant.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        external_read_only: bool,
    },
    /// A secret a program reads as an environment variable.
    SecretVariable {
        /// The machine it is placed on, by ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        /// That machine's name, in a reply.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine_name: Option<String>,
        /// The variable's name.
        name: String,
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
    /// Whether this version understands the grant fully, so it can be sent
    /// back as the same grant: not one it could not read, nor one with an
    /// access level it does not know.
    pub fn readable(&self) -> bool {
        !matches!(
            self,
            Self::Unknown
                | Self::Folder {
                    access: Access::Unknown,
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
    /// Enforced in the agent's running launch.
    ActiveInLaunch,
    /// Recorded, and enforced from its next launch.
    Configured,
    /// Its path does not exist on its machine now.
    PathMissing,
    /// Taken away, while a live launch still holds it.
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
    /// The agents, by name, of a team.
    #[serde(deserialize_with = "crate::lenient_strings")]
    pub agents: Vec<String>,
}

/// One of the eleven things an agent may manage.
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
    /// Granting secrets.
    Secrets,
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
    pub const ALL: [Self; 11] = [
        Self::Folders,
        Self::Repos,
        Self::Agents,
        Self::Revoke,
        Self::ProfileSettings,
        Self::Secrets,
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
            Self::Secrets => "secrets",
            Self::NamedBrowsers => "named_browsers",
            Self::Docker => "docker",
            Self::UnsandboxSubordinates => "unsandbox_subordinates",
            Self::UnsandboxedPrompts => "unsandboxed_prompts",
            Self::Machines => "machines",
        }
    }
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
    /// Whether `mode` applies only once it restarts.
    #[serde(deserialize_with = "or_default")]
    pub mode_pending_until_restart: bool,
    /// Whether its unsandboxed launches skip its CLI's permission prompts.
    #[serde(deserialize_with = "or_default")]
    pub unsandboxed_skip_prompts: bool,
    /// What it reaches when it runs.
    #[serde(deserialize_with = "or_default")]
    pub execution_access: ExecutionAccess,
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
        let mut access = AgentAccess::deserialize(value).map_err(serde::de::Error::custom)?;
        access.complete = complete;
        Ok(access)
    }
}

impl AgentAccess {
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
            pending: self.mode_pending_until_restart,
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

/// The agents whose access is recorded, and the running swarms.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overview {
    /// Registered agents in Core's order.
    pub agents: Vec<Agent>,
    /// Running swarms; empty when their read failed, as they only group agents.
    pub swarms: Vec<Swarm>,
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

/// A secret variable to store on a machine and grant to an agent.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct NewSecret {
    /// The variable's name.
    pub name: String,
    /// Its value, never shown.
    pub value: String,
    /// The machine to store it on, by ID; the agent's own when none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// Whether to overwrite a variable of the same name there.
    pub replace: bool,
}

impl std::fmt::Debug for NewSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewSecret")
            .field("name", &self.name)
            .field("value", &"<redacted>")
            .field("machine", &self.machine)
            .field("replace", &self.replace)
            .finish()
    }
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
    /// The agents, by name.
    pub agents: Vec<String>,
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
        Self::Connection(error)
    }
}

/// How long a change that stops nothing may wait for Core to answer.
const CHANGE_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

impl Connection {
    /// Read every registered agent's place and access, and the running
    /// swarms. Runs on an I/O worker.
    pub fn access_overview(&self) -> Result<Overview, Error> {
        let response = self.response("/api/agents", None, RESPONSE_LIMIT)?;
        successful(&response)?;
        let agents = decode_agents(&response.body).ok_or(Error::Invalid)?;
        // Swarms only group agents, so their own failure leaves them out.
        let swarms = match self.response("/api/swarms", None, RESPONSE_LIMIT) {
            Err(error @ (Error::BindingRequired | Error::BindingMismatch)) => return Err(error),
            Err(_) => None,
            Ok(response) => successful(&response).is_ok().then_some(response),
        };
        let mut snapshot = crate::Snapshot::default();
        snapshot.update_swarms(swarms.as_ref().map(|response| response.body.as_slice()));
        Ok(Overview {
            agents,
            swarms: snapshot.swarms,
        })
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
        name: &str,
        capability: Capability,
        enabled: bool,
    ) -> Result<AgentAccess, Failure> {
        let path = agent_path(name, &format!("capabilities/{}", capability.key()))?;
        self.change_access("PUT", path, Some(json!({ "enabled": enabled })))
    }

    /// Set which agents the agent `name`'s capabilities act on. Runs on an
    /// I/O worker.
    pub fn set_scope_kind(&self, name: &str, kind: ScopeKind) -> Result<AgentAccess, Failure> {
        if kind == ScopeKind::Unknown {
            return Err(Error::Invalid.into());
        }
        let body = json!({ "kind": kind });
        self.change_access("PUT", agent_path(name, "scope/kind")?, Some(body))
    }

    /// Add `agent` to the agent `name`'s team. Runs on an I/O worker.
    pub fn add_scope_agent(&self, name: &str, agent: &str) -> Result<AgentAccess, Failure> {
        if !crate::valid_agent(agent) {
            return Err(Error::Invalid.into());
        }
        let body = json!({ "agent": agent });
        self.change_access("POST", agent_path(name, "scope/agents")?, Some(body))
    }

    /// Take `agent` out of the agent `name`'s team. Runs on an I/O worker.
    pub fn remove_scope_agent(&self, name: &str, agent: &str) -> Result<AgentAccess, Failure> {
        if !crate::valid_agent(agent) {
            return Err(Error::Invalid.into());
        }
        let path = agent_path(name, &format!("scope/agents/{}", encode(agent)))?;
        self.change_access("DELETE", path, None)
    }

    /// Grant `grant` to the agent `name`; granting a repository it already
    /// has sets the new access instead. Runs on an I/O worker.
    pub fn grant(&self, name: &str, grant: &Grant) -> Result<AgentAccess, Failure> {
        let body = json!({ "grant": sendable(grant)? });
        self.change_access("POST", agent_path(name, "grant")?, Some(body))
    }

    /// Take the grant `id` from the agent `name`. Core answers once any
    /// launch that holds it has stopped. Runs on an I/O worker.
    pub fn revoke(&self, name: &str, id: &str) -> Result<Revoked, Failure> {
        if id.is_empty() {
            return Err(Error::Invalid.into());
        }
        let path = agent_path(name, &format!("grants/{}", encode(id)))?;
        self.change_access_within("DELETE", path, None, super::LIFECYCLE_WAIT)
    }

    /// Store `secret` on its machine and grant it to the agent `name`. Runs
    /// on an I/O worker.
    pub fn add_secret(&self, name: &str, secret: &NewSecret) -> Result<AgentAccess, Failure> {
        #[derive(Deserialize)]
        struct Added {
            access: AgentAccess,
        }
        let body = serde_json::to_value(secret).map_err(|_| Error::Invalid)?;
        let added: Added = self.change_access("POST", agent_path(name, "secrets")?, Some(body))?;
        Ok(added.access)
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
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        refusal(&response)?;
        Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?)
    }

    /// Set how the agent `name` is confined. Runs on an I/O worker.
    pub fn set_mode(&self, name: &str, mode: Mode) -> Result<ModeChanged, Failure> {
        if mode == Mode::Unknown {
            return Err(Error::Invalid.into());
        }
        let body = json!({ "mode": mode });
        self.change_access("PUT", agent_path(name, "mode")?, Some(body))
    }

    /// Set whether the unsandboxed agent `name` skips its CLI's permission
    /// prompts. Runs on an I/O worker.
    pub fn set_skip_prompts(
        &self,
        name: &str,
        enabled: bool,
    ) -> Result<SkipPromptsChanged, Failure> {
        let body = json!({ "enabled": enabled });
        let path = agent_path(name, "unsandboxed-skip-prompts")?;
        self.change_access("PUT", path, Some(body))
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
            if let BulkRevoke::Grant { grant } = revoke {
                sendable(grant)?;
            }
        }
        let body = serde_json::to_value(edit).map_err(|_| Error::Invalid)?;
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
    pub fn place(&self, name: &str, role: Role, superior: Option<&str>) -> Result<Placed, Failure> {
        if role == Role::Unknown || superior.is_some_and(|above| !crate::valid_agent(above)) {
            return Err(Error::Invalid.into());
        }
        let body = json!({ "role": role, "superior": superior });
        self.change_access("PUT", agent_path(name, "place")?, Some(body))
    }

    fn change_access<T: DeserializeOwned>(
        &self,
        method: &'static str,
        path: String,
        body: Option<Value>,
    ) -> Result<T, Failure> {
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

fn agent_path(name: &str, action: &str) -> Result<String, Error> {
    if !crate::valid_agent(name) {
        return Err(Error::Invalid);
    }
    Ok(format!("/api/agents/{}/{action}", encode(name)))
}

/// A grant as a body carries it; one this version could not read, or one
/// with an access level it does not know, is never sent, as it would not be
/// the same grant.
fn sendable(grant: &Grant) -> Result<Value, Error> {
    if !grant.readable() {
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
    struct Body<'a> {
        #[serde(borrow)]
        detail: &'a RawValue,
    }
    #[derive(Deserialize)]
    struct Stale<'a> {
        code: String,
        #[serde(borrow, default)]
        current_access: Option<&'a RawValue>,
        #[serde(borrow, default)]
        current_policies: Option<&'a RawValue>,
    }
    let detail = serde_json::from_slice::<Body>(&response.body)
        .map(|body| body.detail.get())
        .unwrap_or_default();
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

fn repository<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<RepositoryAccess, D::Error> {
    // A tagged enum's fields arrive buffered, which raw JSON cannot borrow.
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or(RepositoryAccess::Unknown))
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
