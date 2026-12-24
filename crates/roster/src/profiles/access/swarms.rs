//! What the swarms an agent starts from now on begin with, from a Core that
//! lists `swarm_access_v1`: a part of the agent's own record, replaced whole
//! by `PUT /api/agents/{name}/swarm-access`. With `swarm_access_running_v1` it
//! counts for its running swarms too ([`super::swarm_states`]).
//!
//! As a change replaces everything, each grant keeps the JSON it came as and
//! goes back so: one this version does not know is not lost. The setting also
//! keeps the revision it was read at: the agents list raises an agent's
//! revision without carrying the setting, and an old setting sent at a newer
//! revision would undo somebody's change unseen.
use super::{AgentAccess, Connection, Error, Failure, Grant, RepositoryAccess, agent_path};
use serde::Deserialize;
use serde_json::{Value, json};

/// What each member of a swarm the agent starts begins with. The agent itself
/// gets nothing by it, and a swarm it already started only from a Core that
/// lists `swarm_access_running_v1`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SwarmAccess {
    /// The revision of the record it was read in, which a change names.
    #[serde(skip)]
    pub(super) revision: u64,
    /// Whether they start with the installed tools.
    pub development_access: bool,
    /// The folders and repositories they start with.
    pub grants: Vec<SwarmGrant>,
}

/// One grant of a [`SwarmAccess`], and the JSON it came as.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(from = "Value")]
pub struct SwarmGrant {
    raw: Value,
    grant: Grant,
}

impl From<Value> for SwarmGrant {
    fn from(raw: Value) -> Self {
        let grant = Grant::deserialize(&raw).unwrap_or_default();
        Self { raw, grant }
    }
}

impl SwarmGrant {
    /// What is granted, as far as this version can read it.
    pub fn grant(&self) -> &Grant {
        &self.grant
    }
}

impl SwarmAccess {
    /// The setting with Development access on or off.
    pub fn with_development_access(mut self, enabled: bool) -> Self {
        self.development_access = enabled;
        self
    }

    /// The setting with `grant` too.
    pub fn with_grant(mut self, grant: &Grant) -> Self {
        self.grants.push(json!(grant).into());
        self
    }

    /// The setting without its grant at `index`.
    pub fn without_grant(mut self, index: usize) -> Self {
        self.grants.remove(index);
        self
    }

    /// The setting with no grant.
    pub fn without_grants(mut self) -> Self {
        self.grants.clear();
        self
    }

    /// The setting with `access` to the repository of its grant at `index`.
    pub fn with_repository_access(mut self, index: usize, access: RepositoryAccess) -> Self {
        let mut raw = self.grants[index].raw.clone();
        raw["access"] = json!(access);
        self.grants[index] = raw.into();
        self
    }

    /// Whether `other` gives a swarm something else, at whatever revision.
    pub fn differs(&self, other: &Self) -> bool {
        (self.development_access, &self.grants) != (other.development_access, &other.grants)
    }

    fn body(&self) -> Value {
        json!({
            "expected_revision": self.revision,
            "development_access": self.development_access,
            "grants": self.grants.iter().map(|grant| &grant.raw).collect::<Vec<_>>(),
        })
    }
}

impl Connection {
    /// Give the swarms the agent `name` starts from now on, and the running ones
    /// where Core has it count for them, exactly `access`, drawn up from the
    /// setting last read. Refused as stale when the agent's
    /// record changed since that read. Runs on an I/O worker.
    pub fn set_swarm_access(
        &self,
        name: &str,
        access: &SwarmAccess,
    ) -> Result<AgentAccess, Failure> {
        if !self.swarm_access_listed() {
            return Err(Error::Unsupported.into());
        }
        let path = agent_path(name, "swarm-access")?;
        self.change_access("PUT", path, Some(access.body()))
    }
}
