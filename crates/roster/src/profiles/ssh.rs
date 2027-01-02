//! Owner-only SSH sign-in. Only Core contacts the server and the SSH agent.
use super::{
    Connection, Error,
    access::{AgentAccess, Chosen, Grant, agent_path},
};
use crate::{RESPONSE_LIMIT, transport::local, views::encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::time::Duration;

// Checking and granting both contact the destination.
const SERVER_WAIT: Duration = Duration::from_secs(60);

/// A public server key.
#[derive(Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct HostKey {
    /// OpenSSH key type.
    #[serde(rename = "type")]
    pub kind: String,
    /// Public key fingerprint.
    pub fingerprint: String,
}

/// One key loaded in the owner's SSH agent.
#[derive(Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct Identity {
    /// Public key type and fingerprint.
    #[serde(flatten)]
    pub key: HostKey,
    /// Owner's key comment.
    pub label: String,
}

/// The SSH agent on the selected machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    /// Keys are loaded.
    Ready,
    /// No keys are loaded.
    Empty,
    /// No SSH agent is reachable.
    Unavailable,
    /// Unrecognized state.
    #[serde(other)]
    Unknown,
}

/// The identities for this destination, which may select a different SSH agent.
#[derive(Deserialize)]
pub struct Identities {
    /// Machine ID.
    pub machine: String,
    /// Machine display name, when known.
    pub machine_name: Option<String>,
    /// Operating system, when reported.
    pub platform: Option<String>,
    /// Installed OpenSSH version.
    pub client_version: Option<String>,
    /// Whether the client supports session binding.
    pub client_supported: bool,
    /// State of the owner's SSH agent.
    pub agent: AgentState,
    /// Keys to offer.
    pub identities: Vec<Identity>,
}

/// Core's comparison with the owner's known hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnownHost {
    /// Already trusted.
    Known,
    /// The owner must compare keys.
    New,
    /// Also requires comparison.
    #[serde(other)]
    Unknown,
}

/// Another machine of the same profile.
#[derive(Deserialize)]
pub struct ProfileMachine {
    /// Machine ID.
    pub id: String,
    /// Display name.
    pub name: String,
}

/// The resolved values shared by a check and a grant.
#[derive(Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct Server {
    /// Machine where the agent runs.
    pub machine: String,
    /// Name for display only.
    #[serde(skip_serializing)]
    pub machine_name: Option<String>,
    /// Resolved host.
    pub host: String,
    /// Resolved port.
    pub port: u16,
    /// Remote account.
    pub user: String,
    /// Every accepted server key.
    pub host_keys: Vec<HostKey>,
}

impl Server {
    fn readable(&self) -> bool {
        !self.machine.trim().is_empty()
            && !self.host.trim().is_empty()
            && self.port != 0
            && !self.user.trim().is_empty()
            && !self.host_keys.is_empty()
            && self.host_keys.iter().all(HostKey::readable)
    }
}

impl HostKey {
    fn readable(&self) -> bool {
        !self.kind.trim().is_empty() && !self.fingerprint.trim().is_empty()
    }
}

/// A checked destination, before the owner chooses a key.
#[derive(Deserialize)]
pub struct Check {
    /// The owner's exact input.
    pub requested: String,
    /// What Core resolved.
    #[serde(flatten)]
    pub server: Server,
    /// Whether key comparison is needed.
    pub known_host: KnownHost,
    /// Required even when null so a missing warning cannot bypass confirmation.
    #[serde(deserialize_with = "Option::deserialize")]
    pub profile_machine: Option<ProfileMachine>,
}

/// A single sign-in grant.
#[derive(Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct Destination {
    /// Resolved destination.
    #[serde(flatten)]
    pub server: Server,
    /// The one key to use.
    pub identity: Identity,
}

impl Destination {
    pub(super) fn readable(&self) -> bool {
        self.server.readable() && self.identity.key.readable()
    }
}

impl std::fmt::Debug for Destination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Destination(..)")
    }
}

/// Last refused sign-in, as reported on the agent's access record.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct LastRefusal {
    /// Affected grant, if identifiable.
    pub grant_id: Option<String>,
    /// Time of the attempt.
    pub at: String,
    /// Explanation for the owner.
    pub message: String,
    /// Key of the server the agent tried to reach, when Core saw one.
    pub host_key_fingerprint: Option<String>,
}

impl std::fmt::Debug for LastRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LastRefusal(..)")
    }
}

/// Reason for a refused destination.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Repository access applies instead.
    Github,
    /// Same machine as the agent.
    ThisMachine,
    /// A jump host or proxy.
    IndirectRoute,
    /// Missing separate confirmation.
    ProfileMachineUnconfirmed,
    /// Missing or unrecognized reason.
    #[default]
    #[serde(other)]
    Unknown,
}

/// A rejected request or an unreadable outcome.
pub enum Failure {
    /// A Core refusal for display in the form.
    Refused {
        /// Core's error code.
        code: String,
        /// Destination refusal reason.
        reason: Reason,
        /// Message for the owner.
        message: String,
    },
    /// Missing route, transport failure or unreadable reply.
    Connection(Error),
}

impl From<Error> for Failure {
    fn from(value: Error) -> Self {
        match (value.home_code(), value.home_refusal()) {
            (Some(code), Some(message)) => Self::Refused {
                code: code.into(),
                reason: Reason::default(),
                message: message.into(),
            },
            _ => Self::Connection(value),
        }
    }
}

fn decode<T: DeserializeOwned>(response: local::Response) -> Result<T, Failure> {
    #[derive(Deserialize)]
    struct Detail {
        code: String,
        reason: Option<Reason>,
        message: String,
    }
    if let Err(error) = super::successful(&response) {
        if !super::no_such_route(&response)
            && let Ok(crate::DetailBody { detail }) =
                serde_json::from_slice::<crate::DetailBody<Detail>>(&response.body)
            && !detail.message.trim().is_empty()
            && !detail.code.trim().is_empty()
            && !matches!(detail.code.as_str(), "internal" | "outcome_unknown")
            && ((400..500).contains(&response.status)
                || (response.status == 502 && detail.code == "ssh_destination_unreachable"))
        {
            return Err(Failure::Refused {
                code: detail.code,
                reason: detail.reason.unwrap_or_default(),
                message: detail.message,
            });
        }
        return Err(error.into());
    }
    Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?)
}

impl Connection {
    /// Read the owner's loaded keys for this machine and optionally a destination.
    pub fn ssh_identities(
        &self,
        machine: &str,
        destination: Option<&str>,
    ) -> Result<Identities, Failure> {
        let mut path = format!("/api/ssh-identities?machine={}", encode(machine));
        if let Some(destination) = destination {
            path.push_str("&destination=");
            path.push_str(&encode(destination));
        }
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        let keys: Identities = decode(response)?;
        if keys.machine != machine || keys.identities.iter().any(|i| !i.key.readable()) {
            return Err(Error::Invalid.into());
        }
        Ok(keys)
    }

    /// Resolve and check one server without granting access.
    pub fn check_ssh_destination(
        &self,
        machine: &str,
        destination: &str,
    ) -> Result<Check, Failure> {
        let check: Check = self.ssh_post(
            "/api/ssh-destinations/check",
            json!({ "machine": machine, "destination": destination }),
        )?;
        if check.requested != destination
            || check.server.machine != machine
            || !check.server.readable()
            || check
                .profile_machine
                .as_ref()
                .is_some_and(|m| m.name.trim().is_empty() || m.id.trim().is_empty())
        {
            return Err(Error::Invalid.into());
        }
        Ok(check)
    }

    /// Grant exactly the sign-in reviewed by the owner. Never retry a write.
    pub fn grant_ssh(&self, chosen: &Chosen, request: &Request) -> Result<AgentAccess, Failure> {
        let path = self
            .access_path(agent_path(&chosen.name, "grant")?, chosen, None, None)
            .map_err(|why| Failure::Refused {
                code: why.code,
                reason: Reason::default(),
                message: why.message,
            })?;
        match self.ssh_post(&path, request.body()?) {
            Err(Failure::Connection(_)) => Err(Failure::Connection(Error::Unavailable)),
            result => result,
        }
    }

    fn ssh_post<T: DeserializeOwned>(&self, path: &str, body: Value) -> Result<T, Failure> {
        let bytes = serde_json::to_vec(&body).map_err(|_| Error::Invalid)?;
        decode(self.write_within("POST", path, Some(bytes), None, SERVER_WAIT)?)
    }
}

/// A snapshot of the checked sign-in retained until its outcome is known.
#[derive(Clone)]
pub struct Request {
    /// Text entered by the owner.
    pub destination: String,
    /// Checked server and selected key.
    pub grant: Destination,
    /// Only set by explicit confirmation of another profile machine.
    pub confirm_profile_machine: bool,
}

impl Request {
    fn body(&self) -> Result<Value, Error> {
        if !self.grant.readable() || self.destination.trim().is_empty() {
            return Err(Error::Invalid);
        }
        let mut body = json!({
            "grant": Grant::SshDestination(Box::new(self.grant.clone())),
            "destination": self.destination,
        });
        if self.confirm_profile_machine {
            body["confirm_profile_machine"] = json!(true);
        }
        Ok(body)
    }
}

impl std::fmt::Debug for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connection(error) => error.fmt(f),
            Self::Refused { reason, .. } => f.debug_tuple("Refused").field(reason).finish(),
        }
    }
}
