//! The secrets one machine keeps for its agents' programs, by name:
//! `GET /api/program-secrets?machine=ID`, and `PUT` and `DELETE
//! /api/program-secrets/{name}?machine=ID`. They are not the profile's own
//! secrets ([`super::secrets`]), which its home keeps for everyone.
//!
//! A Core from before `machine` was read ignores it and answers for itself,
//! so every answer must name the machine asked for. A caller changes
//! nothing on a machine until [`Connection::program_secrets`] has answered
//! for it. As there, only names are read back, and a value goes out once.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::{
    Connection, Error,
    access::{self, Grant, GrantStatus},
    secrets, successful,
};
use crate::{RESPONSE_LIMIT, transport::local, views::encode};

const SECRETS: &str = "/api/program-secrets";

/// The secrets of one machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Secrets {
    /// Every name it has kept, then, without a value, the ones agents are
    /// granted there that it never has.
    pub names: Vec<Secret>,
    /// Whether the grants were read. When not, a granted name the machine
    /// never kept is missing from `names`.
    pub grants_read: bool,
}

/// A secret's name on a machine, and whether it has a value there.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Secret {
    /// The variable its programs read, such as `API_KEY`.
    pub name: String,
    /// Whether it has a value; one removed stays listed without.
    pub set: bool,
}

/// What a `PUT` or a `DELETE` did.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Change {
    /// The secret's name.
    pub name: String,
    /// Whether it has a value now.
    pub set: bool,
    /// Whether it had one before.
    pub was_set: bool,
}

/// Why a machine's secrets were not read or changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Only the profile's owner reads or changes them.
    Forbidden,
    /// The machine is not one of the profile's.
    NotMember,
    /// The machine is offline; nothing was changed.
    Offline,
    /// The machine's Core is too old to share them; nothing was changed.
    PeerTooOld,
    /// The machine wasn't reached, for a reason this version does not know;
    /// nothing was changed.
    Unreachable,
    /// The machine did not confirm the change, which may have been made.
    Unconfirmed,
    /// Core has no such route: for a third machine, the home's Core.
    Unsupported,
    /// Core answered for another machine than the one asked for.
    OtherMachine,
    /// Core refused it, in its own words, which never quote a value.
    Refused(String),
    /// The connection failed, or Core gave no reason.
    Connection(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Connection(error)
    }
}

/// An answer, and the machine it is for; none from a Core that names none.
#[derive(Deserialize)]
struct Answer<T> {
    #[serde(default, deserialize_with = "crate::lenient_string")]
    machine_id: String,
    #[serde(flatten)]
    body: T,
}

#[derive(Deserialize)]
struct List {
    secrets: Vec<Secret>,
}

/// The body of a `PUT`, borrowing the value so no copy of it is made.
#[derive(Serialize)]
struct Value<'a> {
    value: &'a str,
}

/// Whether `name` can name a variable: a letter or `_`, then letters, digits
/// and `_`. Core refuses the ones it keeps for itself.
pub fn is_name(name: &str) -> bool {
    !name.starts_with(|first: char| first.is_ascii_digit())
        && !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl Connection {
    /// The secrets of the machine `machine_id`, by name: Core lists only
    /// the ones it has kept, so the ones agents are granted there are read
    /// from the agents. Runs on an I/O worker.
    pub fn program_secrets(&self, machine_id: &str) -> Result<Secrets, Failure> {
        let path = format!("{SECRETS}?machine={}", encode(machine_id));
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        let mut names = answer::<List>(&response, machine_id)?.secrets;
        let granted = self
            .response("/api/agents", None, RESPONSE_LIMIT)
            .ok()
            .filter(|response| successful(response).is_ok())
            .and_then(|response| access::decode_agents(&response.body));
        let grants_read = granted.is_some();
        for name in granted_on(machine_id, &granted.unwrap_or_default()) {
            if !names.iter().any(|kept| kept.name == name) {
                names.push(Secret { name, set: false });
            }
        }
        Ok(Secrets { names, grants_read })
    }

    /// Give the secret `name` on the machine `machine_id` the value `value`,
    /// adding or replacing it, under `request_id`. Runs on an I/O worker.
    pub fn set_program_secret(
        &self,
        machine_id: &str,
        name: &str,
        value: &str,
        request_id: &str,
    ) -> Result<Change, Failure> {
        if !secrets::is_value(value) {
            return Err(Error::Invalid.into());
        }
        let value = value.trim();
        let body = serde_json::to_vec(&Value { value }).map_err(|_| Error::Invalid)?;
        self.change_program_secret("PUT", machine_id, name, Some(body), request_id)
    }

    /// Remove the secret `name` from the machine `machine_id` under
    /// `request_id`. Runs on an I/O worker.
    pub fn remove_program_secret(
        &self,
        machine_id: &str,
        name: &str,
        request_id: &str,
    ) -> Result<Change, Failure> {
        self.change_program_secret("DELETE", machine_id, name, None, request_id)
    }

    fn change_program_secret(
        &self,
        method: &'static str,
        machine_id: &str,
        name: &str,
        body: Option<Vec<u8>>,
        request_id: &str,
    ) -> Result<Change, Failure> {
        if !is_name(name) {
            return Err(Error::Invalid.into());
        }
        let path = format!("{SECRETS}/{name}?machine={}", encode(machine_id));
        let response = self.write(method, &path, body, Some(request_id))?;
        let change = answer::<Change>(&response, machine_id)?;
        if change.name != name {
            return Err(Error::Invalid.into());
        }
        Ok(change)
    }
}

/// The variables `agents` are granted on the machine `machine_id`, by name,
/// each once. A grant that names no machine is on its agent's own; one being
/// taken away no longer asks for a value.
fn granted_on(machine_id: &str, agents: &[access::Agent]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for agent in agents {
        let own = agent.machine.as_ref().map(|machine| machine.id.as_str());
        for entry in &agent.access.execution_access.grants {
            if let Grant::SecretVariable { machine, name, .. } = &entry.grant
                && machine.as_deref().or(own) == Some(machine_id)
                && entry.status != GrantStatus::RevocationPending
            {
                names.insert(name.clone());
            }
        }
    }
    names
}

/// A success's body, when it is for the machine `machine_id`, or why there
/// is none.
fn answer<T: serde::de::DeserializeOwned>(
    response: &local::Response,
    machine_id: &str,
) -> Result<T, Failure> {
    if !(200..300).contains(&response.status) {
        return Err(refusal(response));
    }
    let answer: Answer<T> = serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
    if answer.machine_id != machine_id {
        return Err(Failure::OtherMachine);
    }
    Ok(answer.body)
}

/// Why Core refused, by its code and reason; its words may change.
fn refusal(response: &local::Response) -> Failure {
    #[derive(Default, Deserialize)]
    struct Detail {
        #[serde(default, deserialize_with = "crate::lenient_string")]
        code: String,
        #[serde(default, deserialize_with = "crate::lenient_string")]
        message: String,
        #[serde(default, deserialize_with = "crate::lenient_string")]
        reason: String,
    }
    #[derive(Deserialize)]
    struct Body {
        detail: Detail,
    }
    let detail = serde_json::from_slice::<Body>(&response.body)
        .map(|body| body.detail)
        .unwrap_or_default();
    match (detail.code.as_str(), detail.reason.as_str()) {
        ("forbidden", _) => Failure::Forbidden,
        ("machine_not_found", _) => Failure::NotMember,
        ("machine_unreachable", "machine_offline") => Failure::Offline,
        ("machine_unreachable", "peer_too_old") => Failure::PeerTooOld,
        ("machine_unreachable", _) => Failure::Unreachable,
        ("outcome_unknown", _) => Failure::Unconfirmed,
        _ if response.status == 404 => Failure::Unsupported,
        _ if response.status < 500 && !detail.message.trim().is_empty() => {
            Failure::Refused(detail.message)
        }
        _ => Failure::Connection(
            successful(response)
                .err()
                .unwrap_or(Error::Refused(response.status)),
        ),
    }
}

#[cfg(test)]
mod tests;
