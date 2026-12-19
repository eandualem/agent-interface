//! The secrets one machine keeps for its agents' programs, by name:
//! `GET /api/program-secrets?machine=ID`, and `PUT` and `DELETE
//! /api/program-secrets/{name}?machine=ID`. They are not the profile's own
//! secrets ([`super::secrets`]), which its home keeps for everyone.
//!
//! A Core from before `machine` was read ignores it and answers for itself,
//! so every answer must name the machine asked for, and a change is sent only
//! once the machine's list has just been read that way. As there, only names
//! are read back, and a value goes out once.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::{Connection, Error, secrets, successful};
use crate::{RESPONSE_LIMIT, transport::local, views::encode};

const SECRETS: &str = "/api/program-secrets";

/// The secrets of one machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Secrets {
    /// Every name it has kept, then, without a value, the ones agents are
    /// granted there that it never has.
    pub names: Vec<Secret>,
    /// Whether every grant was read. When not, a granted name the machine
    /// never kept may be missing from `names`.
    pub grants_read: bool,
}

/// A secret's name on a machine, and whether it has a value there.
#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// The secret has a value already and was not to be replaced; nothing
    /// was changed.
    AlreadySet,
    /// The machine's secrets could not be read just before the change, for
    /// this reason, so it was not sent.
    NotSent(Box<Failure>),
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
    secrets: Vec<Row>,
}

/// A secret as listed, and the machine it is on, as its list is.
#[derive(Deserialize)]
struct Row {
    name: String,
    set: bool,
    // Plain: a flattened body is buffered, which raw JSON cannot read.
    #[serde(default)]
    machine_id: String,
}

/// The body of a `PUT`, borrowing the value so no copy of it is made.
#[derive(Serialize)]
struct Value<'a> {
    value: &'a str,
}

impl Connection {
    /// The secrets of the machine `machine_id`, by name: Core lists only
    /// the ones it has kept, so the ones agents are granted there are read
    /// from the agents. Runs on an I/O worker.
    pub fn program_secrets(&self, machine_id: &str) -> Result<Secrets, Failure> {
        let mut names = self.kept_secrets(machine_id)?;
        let (granted, grants_read) = self
            .response("/api/agents", None, RESPONSE_LIMIT)
            .ok()
            .filter(|response| successful(response).is_ok())
            .map(|response| granted_on(machine_id, &response.body))
            .unwrap_or_default();
        for name in granted {
            if !names.iter().any(|kept| kept.name == name) {
                names.push(Secret { name, set: false });
            }
        }
        Ok(Secrets { names, grants_read })
    }

    /// The secrets the machine `machine_id` has kept. A blank ID is not asked
    /// for: an answer that names no machine would pass for its own.
    fn kept_secrets(&self, machine_id: &str) -> Result<Vec<Secret>, Failure> {
        if machine_id.trim().is_empty() {
            return Err(Error::Invalid.into());
        }
        let path = format!("{SECRETS}?machine={}", encode(machine_id));
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        let rows = answer::<List>(&response, machine_id)?.secrets;
        if rows.iter().any(|row| row.machine_id != machine_id) {
            return Err(Failure::OtherMachine);
        }
        Ok(rows
            .into_iter()
            .map(|Row { name, set, .. }| Secret { name, set })
            .collect())
    }

    /// Give the secret `name` on the machine `machine_id` the value `value`
    /// under `request_id`. One that has a value is changed only to `replace`
    /// it, as its list says just before: Core itself lets the last write win,
    /// so one set between the two is still written over. Runs on an I/O
    /// worker.
    pub fn set_program_secret(
        &self,
        machine_id: &str,
        name: &str,
        value: &str,
        replace: bool,
        request_id: &str,
    ) -> Result<Change, Failure> {
        if !secrets::is_value(value) {
            return Err(Error::Invalid.into());
        }
        let value = value.trim();
        let body = serde_json::to_vec(&Value { value }).map_err(|_| Error::Invalid)?;
        self.change_program_secret("PUT", machine_id, name, Some(body), replace, request_id)
    }

    /// Remove the secret `name` from the machine `machine_id` under
    /// `request_id`. Runs on an I/O worker.
    pub fn remove_program_secret(
        &self,
        machine_id: &str,
        name: &str,
        request_id: &str,
    ) -> Result<Change, Failure> {
        self.change_program_secret("DELETE", machine_id, name, None, true, request_id)
    }

    /// Send a change once the machine's list, read now, is its own: an older
    /// Core would make the change on its own machine instead.
    fn change_program_secret(
        &self,
        method: &'static str,
        machine_id: &str,
        name: &str,
        body: Option<Vec<u8>>,
        replace: bool,
        request_id: &str,
    ) -> Result<Change, Failure> {
        if !secrets::is_name(name) {
            return Err(Error::Invalid.into());
        }
        let kept = self
            .kept_secrets(machine_id)
            .map_err(|failure| Failure::NotSent(Box::new(failure)))?;
        if !replace && kept.iter().any(|secret| secret.name == name && secret.set) {
            return Err(Failure::AlreadySet);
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

/// The variables agents are granted on the machine `machine_id`, by name,
/// each once, from an agents reply, and whether every grant was read. A
/// grant that names no machine is on its agent's own; one being taken away
/// no longer asks for a value.
fn granted_on(machine_id: &str, agents: &[u8]) -> (BTreeSet<String>, bool) {
    use serde_json::Value as Json;
    let agents: Json = serde_json::from_slice(agents).unwrap_or_default();
    let Some(agents) = agents["items"].as_array() else {
        return Default::default();
    };
    let (mut names, mut all) = (BTreeSet::new(), true);
    // One Core does not manage has no grants.
    for agent in agents.iter().filter(|agent| agent["configured"] != false) {
        let Some(grants) = agent["execution_access"]["grants"].as_array() else {
            all = false;
            continue;
        };
        for entry in grants {
            let grant = &entry["grant"];
            let machine = match &grant["machine"] {
                Json::Null => &agent["machine"]["id"],
                machine => machine,
            };
            match (&grant["kind"], machine, &grant["name"]) {
                (Json::String(kind), ..) if kind != "secret_variable" => {}
                (Json::String(_), Json::String(machine), Json::String(name)) => {
                    if machine == machine_id && entry["status"] != "revocation_pending" {
                        names.insert(name.clone());
                    }
                }
                _ => all = false,
            }
        }
    }
    (names, all)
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
