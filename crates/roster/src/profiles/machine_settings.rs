//! One machine's own settings of a profile: the folders its launches look
//! for commands in (the ones it found, each on or off, and ones added), the
//! folders outside their workspaces its agents may write, where its new
//! terminals start, and whether OpenCode may run there without a sandbox.
//! `GET` and `PUT /api/config/machines/{machine_id}` read
//! and replace them. A change names
//! the revision it was drawn up at, and one made against a revision that has
//! since moved is refused with the settings Core holds now. Since a change
//! replaces all of them, settings are read only whole, as those of the
//! machine asked for and in the form this version knows: anything else is
//! not something to draw a change up from.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::{Connection, Error, successful};
use crate::{RESPONSE_LIMIT, transport::local, views::encode};

/// What Core holds for one machine.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Settings {
    /// The machine they are of.
    pub machine_id: String,
    /// Raised by every change; a change is made against the one it read.
    pub revision: u64,
    /// Whether this caller may change them.
    #[serde(default, deserialize_with = "super::access::or_default")]
    pub editable: bool,
    /// Where its launches look for commands.
    pub toolchains: Toolchains,
    /// The folders outside their workspaces its agents may write.
    pub writable_dirs: Vec<WritableDir>,
    /// Where its new terminals start; none when Core picks.
    #[serde(deserialize_with = "stated")]
    pub shell_directory: Option<String>,
    /// Whether the owner lets OpenCode run on it without a sandbox, where
    /// it can't be sandboxed; none from a Core that does not say.
    #[serde(default)]
    pub opencode_unconfined: Option<bool>,
}

/// A value that may be `null` but must be given: one left out is not read
/// as none, which a change would then send as the person's own.
fn stated<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::deserialize(deserializer)
}

/// The settings in `body`, when they are all there, those of `machine_id`,
/// and in the form this version reads.
fn whole(body: &[u8], machine_id: &str) -> Result<Settings, Error> {
    #[derive(Deserialize)]
    struct Form {
        scope: String,
        contract_version: u64,
    }
    let form: Form = serde_json::from_slice(body).map_err(|_| Error::Invalid)?;
    let held: Settings = serde_json::from_slice(body).map_err(|_| Error::Invalid)?;
    if form.scope != "machine" || form.contract_version != 1 || held.machine_id != machine_id {
        return Err(Error::Invalid);
    }
    Ok(held)
}

impl Settings {
    /// The change that leaves them as they are, to alter before it is sent.
    pub fn change(&self) -> Change {
        Change {
            expected_revision: self.revision,
            toolchains: ChosenToolchains {
                custom: self.toolchains.custom.clone(),
                disabled: self.toolchains.disabled.clone(),
            },
            writable_dirs: self
                .writable_dirs
                .iter()
                .map(|folder| folder.path.clone())
                .collect(),
            shell_directory: self.shell_directory.clone(),
            opencode_unconfined: None,
        }
    }
}

/// The folders a machine's launches look for commands in.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Toolchains {
    /// The ones its machine found; none while it could not be asked.
    pub detected: Vec<Detected>,
    /// The ones added by hand, as written.
    pub custom: Vec<String>,
    /// The found ones turned off. One its machine no longer finds stays.
    pub disabled: Vec<String>,
    /// Why its machine could not be asked what it finds; none when it
    /// answered.
    #[serde(default)]
    pub unverified: Option<Reason>,
}

/// A folder of tools a machine found.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Detected {
    /// The folder.
    pub path: String,
    /// The tools in it, by name.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub label: String,
    /// Whether it is on: not among the ones turned off.
    pub enabled: bool,
}

/// The command folders of a change. The found ones are not sent, only which
/// of them are off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChosenToolchains {
    /// The ones added by hand, as written.
    pub custom: Vec<String>,
    /// The found ones to turn off, each a full path.
    pub disabled: Vec<String>,
}

/// A folder agents may write, and what its machine said of it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct WritableDir {
    /// As written.
    pub path: String,
    /// Whether its machine takes it.
    #[serde(default)]
    pub validation: Validation,
}

/// What a machine said of a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Validation {
    /// Taken, refused, or not checked.
    #[serde(default)]
    pub state: Checked,
    /// Why it was refused or not checked.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub reason: Option<Reason>,
}

/// Whether a machine takes a folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Checked {
    /// Its machine takes it.
    Ok,
    /// Its machine does not: its agents can't write it.
    Refused,
    /// Its machine could not be asked.
    Unverified,
    /// A state this version does not know, or none was given.
    #[default]
    #[serde(other)]
    Unknown,
}

/// Why a folder is refused or unchecked, or a change not made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Outside the profile's workspace root on that machine.
    OutsideRoot,
    /// Inside Core's own storage.
    InsideCoreStorage,
    /// Inside another profile's workspace root.
    InsideOtherProfileRoot,
    /// Not a path the machine can use.
    InvalidPath,
    /// The machine is offline.
    MachineOffline,
    /// The machine's Core is too old to check folders.
    PeerTooOld,
    /// A reason this version does not know.
    #[serde(other)]
    Unknown,
}

/// A machine's settings as they are to be: all of them, each time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Change {
    /// The revision it was drawn up at.
    pub expected_revision: u64,
    /// Where its launches look for commands.
    pub toolchains: ChosenToolchains,
    /// The folders its agents may write, as written.
    pub writable_dirs: Vec<String>,
    /// Where its new terminals start; none to let Core pick.
    pub shell_directory: Option<String>,
    /// Whether OpenCode may run there without a sandbox. Left out, Core
    /// keeps what it holds: only the owner's own choice sends it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opencode_unconfined: Option<bool>,
}

/// Core's refusal of a change, with the fields its code carries.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Refusal {
    /// Such as `invalid_request` or `machine_unreachable`.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub code: String,
    /// Written for the person.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub message: String,
    /// The folder refused, as it was written.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub path: Option<String>,
    /// Why the folder was refused, or the machine not reached.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub reason: Option<Reason>,
}

/// Why a machine's settings were not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    /// The machine is not one of this profile's.
    NotMember,
    /// The connection failed, or Core's answer was not settings; a service
    /// without machine settings is `Unsupported`.
    Connection(Error),
}

impl From<Error> for Unread {
    fn from(error: Error) -> Self {
        Self::Connection(error)
    }
}

/// A change Core did not make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The settings changed since they were read: what Core holds now, when
    /// the refusal carried them whole.
    Stale(Option<Box<Settings>>),
    /// Core refused it and said why, for the person.
    Refused(Refusal),
    /// The connection failed, or Core gave no reason; a refusal without one
    /// keeps its status.
    Connection(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Connection(error)
    }
}

fn path(machine_id: &str) -> String {
    format!("/api/config/machines/{}", encode(machine_id))
}

/// The `detail` of a refusal as Core wrote it; empty when it gave none.
fn detail(response: &local::Response) -> &str {
    #[derive(Deserialize)]
    struct Body<'a> {
        #[serde(borrow)]
        detail: &'a RawValue,
    }
    serde_json::from_slice::<Body>(&response.body)
        .map(|body| body.detail.get())
        .unwrap_or_default()
}

/// Why Core did not make a change to the machine `machine_id`, from its
/// reply.
fn refused(response: &local::Response, machine_id: &str) -> Failure {
    #[derive(Deserialize)]
    struct Stale {
        #[serde(default, deserialize_with = "crate::lenient_string")]
        code: String,
        #[serde(default)]
        current_settings: Option<Box<RawValue>>,
    }
    let detail = detail(response);
    if let Ok(stale) = serde_json::from_str::<Stale>(detail)
        && stale.code == "stale_revision"
    {
        let current = stale
            .current_settings
            .and_then(|held| whole(held.get().as_bytes(), machine_id).ok());
        return Failure::Stale(current.map(Box::new));
    }
    match serde_json::from_str::<Refusal>(detail) {
        Ok(refusal) if !refusal.message.trim().is_empty() => Failure::Refused(refusal),
        _ => match successful(response) {
            Err(error) => error.into(),
            Ok(()) => Error::Invalid.into(),
        },
    }
}

impl Connection {
    /// The settings of the machine `machine_id`. Core answers for a machine
    /// it can't reach too, with its folders unchecked, and for one never
    /// changed, with none. Its `404` coded `not_found` is a machine that is
    /// not the profile's; any other is a service without machine settings,
    /// which is `Unsupported`. Runs on an I/O worker.
    pub fn machine_settings(&self, machine_id: &str) -> Result<Settings, Unread> {
        let response = self.response(&path(machine_id), None, RESPONSE_LIMIT)?;
        if response.status == 404 {
            let unknown = serde_json::from_str::<Refusal>(detail(&response))
                .is_ok_and(|refusal| refusal.code == "not_found");
            return Err(if unknown {
                Unread::NotMember
            } else {
                Error::Unsupported.into()
            });
        }
        successful(&response)?;
        Ok(whole(&response.body, machine_id)?)
    }

    /// Replace the settings of the machine `machine_id` with `change`, and
    /// read back what Core holds. Core refuses a folder its machine does not
    /// take, and a machine it can't reach, with a message for the person.
    /// Runs on an I/O worker.
    pub fn set_machine_settings(
        &self,
        machine_id: &str,
        change: &Change,
    ) -> Result<Settings, Failure> {
        let body = serde_json::to_vec(change).map_err(|_| Error::Invalid)?;
        let response = self.write_within(
            "PUT",
            &path(machine_id),
            Some(body),
            None,
            Duration::from_secs(15),
        )?;
        if !(200..300).contains(&response.status) {
            return Err(refused(&response, machine_id));
        }
        Ok(whole(&response.body, machine_id)?)
    }
}

#[cfg(test)]
mod tests;
