//! Where a profile's work and new terminals live. `GET
//! /api/profile/workspace-roots` lists the profile's workspace root on each
//! of its machines; `POST /api/profile/workspace-roots/preflight` says what
//! setting one machine's root would leave outside it, and `POST
//! /api/profile/workspace-roots` sets it with an answer for each conflict;
//! `PUT /api/profile/workspace-roots` takes the profile back to Flexible.
//! The `shells.default_directory` setting (`GET`, `PUT` and `DELETE
//! /api/config/shells.default_directory`) is where a new terminal of a
//! Flexible profile starts. A Dedicated profile's terminals start in its root.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Connection, Error, access::Failure, successful};
use crate::RESPONSE_LIMIT;

const ROOTS: &str = "/api/profile/workspace-roots";
const PREFLIGHT: &str = "/api/profile/workspace-roots/preflight";
const DIRECTORY: &str = "/api/config/shells.default_directory";
/// The refusal code of a root set against a revision that has since changed:
/// check it again, then set it with the answers that still apply.
pub const PREFLIGHT_STALE: &str = "preflight_stale";

/// How the profile places its workspaces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Workspaces may be anywhere the owner grants.
    Flexible,
    /// Every workspace is confined beneath one root folder per machine.
    Dedicated,
    /// A mode this version does not know.
    #[default]
    #[serde(other)]
    Unknown,
}

/// The profile's workspace root on each of its machines.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Roots {
    /// Raised by every change; a root is set against the one it was checked at.
    pub revision: u64,
    /// Flexible or Dedicated.
    pub workspace_mode: Mode,
    /// One entry per machine of the profile.
    pub roots: Vec<MachineRoot>,
}

impl Roots {
    /// The entry of the machine `machine_id`, when the profile lists it.
    pub fn on(&self, machine_id: &str) -> Option<&MachineRoot> {
        self.roots.iter().find(|root| root.machine_id == machine_id)
    }
}

/// One machine's workspace root.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MachineRoot {
    /// The machine.
    pub machine_id: String,
    /// Its root folder; none while it has none.
    #[serde(default)]
    pub root: Option<String>,
    /// Whether the machine must have a root.
    #[serde(default)]
    pub root_required: bool,
    /// Why it must.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub reason: Option<Required>,
    /// A folder Core proposes for it; none for a machine it can't look at.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub suggested_root: Option<String>,
}

/// Why a machine must have a workspace root.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Required {
    /// The machine serves another profile too.
    SecondProfile,
    /// The profile runs on another machine too.
    SecondMachine,
    /// A reason this version does not know.
    #[serde(other)]
    Unknown,
}

/// What setting a machine's root would do, before it is set.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Preflight {
    /// Whether it can be set as it is, with nothing to answer.
    pub ok: bool,
    /// The revision it was checked at, which setting the root names.
    pub revision: u64,
    /// Whether the folder exists or can be made; none for a machine Core
    /// can't look at from here.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub directory: Option<Directory>,
    /// What the root would leave outside it, each to be answered.
    #[serde(default)]
    pub conflicts: Vec<Conflict>,
    /// Other profiles whose root this one would hold or lie in.
    #[serde(default)]
    pub overlaps: Vec<Overlap>,
}

/// Whether a root's folder is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Directory {
    /// Whether it exists.
    pub exists: bool,
    /// Whether Core can make it.
    pub creatable: bool,
}

/// Something a root would leave outside it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Conflict {
    /// What names it in the answers a root is set with.
    pub id: String,
    /// What it is.
    pub kind: ConflictKind,
    /// The agent it is or belongs to, or the setting's key.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub name: String,
    /// The folder outside the root.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub path: String,
    /// Why it conflicts, as a code such as `outside_root`.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub reason: String,
    /// The answers Core takes for it.
    #[serde(default)]
    pub resolutions: Vec<Resolution>,
}

/// What a conflict is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    /// An agent whose folder is outside the root.
    Agent,
    /// An agent's grant of a folder outside the root.
    Grant,
    /// A setting that names a folder outside the root.
    Setting,
    /// A kind this version does not know.
    #[serde(other)]
    Unknown,
}

/// An answer to a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    /// Forget the agent or the grant.
    Forget,
    /// Keep the grant, for reading only.
    UpgradeExternalReadOnly,
    /// Leave the folder out of the setting.
    OmitSetting,
    /// Choose a root that holds it instead: made here, by checking another
    /// root, and never sent.
    AdjustRoot,
    /// An answer this version does not know; never sent.
    #[serde(other)]
    Unknown,
}

/// Another profile whose root the checked one would hold or lie in.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Overlap {
    /// The profile.
    pub profile_id: String,
    /// Its root; none when this machine is not told it.
    #[serde(default)]
    pub root: Option<String>,
}

#[derive(Deserialize)]
struct Setting {
    value: String,
}

impl Connection {
    /// The profile's workspace root on each of its machines. Runs on an I/O
    /// worker.
    pub fn workspace_roots(&self) -> Result<Roots, Error> {
        let response = self.response(ROOTS, None, RESPONSE_LIMIT)?;
        successful(&response)?;
        serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)
    }

    /// What setting the root of `machine_id` to `root` would do; nothing is
    /// changed. Core refuses a root it can't take, such as one inside its
    /// own storage, with a message for the person. Runs on an I/O worker.
    pub fn check_workspace_root(&self, machine_id: &str, root: &str) -> Result<Preflight, Failure> {
        let body = json!({ "machine_id": machine_id, "root": root.trim() });
        let response = self.send_change("POST", PREFLIGHT, Some(body))?;
        Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?)
    }

    /// Set the root of `machine_id` to `root`, as checked at `revision`,
    /// with an answer for each conflict by its ID, and read back every
    /// root. An answer Core does not take is not sent. A refusal coded
    /// [`PREFLIGHT_STALE`] means the profile changed since the check. Core
    /// applies the answers one by one, so after any failure check again.
    /// Runs on an I/O worker.
    pub fn set_workspace_root(
        &self,
        machine_id: &str,
        root: &str,
        revision: u64,
        resolutions: &BTreeMap<String, Resolution>,
    ) -> Result<Roots, Failure> {
        if resolutions
            .values()
            .any(|answer| matches!(answer, Resolution::AdjustRoot | Resolution::Unknown))
        {
            return Err(Error::Invalid.into());
        }
        let body = json!({
            "machine_id": machine_id,
            "root": root.trim(),
            "revision": revision,
            "resolutions": resolutions,
        });
        let response = self.send_change("POST", ROOTS, Some(body))?;
        Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?)
    }

    /// Take the profile back to Flexible, where no machine has a root, and
    /// read back what Core holds. Core refuses while a machine must have
    /// one, with a message for the person. Runs on an I/O worker.
    pub fn use_flexible_workspaces(&self) -> Result<Roots, Failure> {
        let body = json!({ "mode": "flexible", "machine": null, "root": null });
        let response = self.send_change("PUT", ROOTS, Some(body))?;
        Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?)
    }

    /// Where a new Flexible terminal starts, as set: empty when Core picks.
    /// A service without the setting is `Unsupported`. Runs on an I/O worker.
    pub fn terminal_directory(&self) -> Result<String, Error> {
        let response = self.response(DIRECTORY, None, RESPONSE_LIMIT)?;
        if response.status == 404 {
            return Err(Error::Unsupported);
        }
        successful(&response)?;
        let setting: Setting =
            serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        Ok(setting.value)
    }

    /// Set where a new Flexible terminal starts, or with an empty `directory`
    /// let Core pick again, and read back what Core holds now. Core refuses a
    /// relative path with a message for the person. Runs on an I/O worker.
    pub fn set_terminal_directory(&self, directory: &str) -> Result<String, Failure> {
        let directory = directory.trim();
        let response = if directory.is_empty() {
            self.send_change("DELETE", DIRECTORY, None)?
        } else {
            self.send_change("PUT", DIRECTORY, Some(json!({ "value": directory })))?
        };
        let setting: Setting =
            serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        Ok(setting.value)
    }
}

#[cfg(test)]
mod tests;
