//! Where a profile's work and new terminals live: `GET
//! /api/profile/workspace-root` for the profile's workspace root, and the
//! `shells.default_directory` setting (`GET`, `PUT` and `DELETE
//! /api/config/shells.default_directory`) for where a new terminal of a
//! Flexible profile starts. A Dedicated profile's terminals start in its root.

use serde::Deserialize;
use serde_json::json;

use super::{Connection, Error, access::Failure, successful};
use crate::RESPONSE_LIMIT;

const ROOT: &str = "/api/profile/workspace-root";
const DIRECTORY: &str = "/api/config/shells.default_directory";

/// How the profile places its workspaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Workspaces may be anywhere the owner grants.
    Flexible,
    /// Every workspace is confined beneath one root folder.
    Dedicated,
    /// A mode this version does not know.
    #[serde(other)]
    Unknown,
}

/// The profile's workspace root.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Root {
    /// Flexible or Dedicated.
    pub mode: Mode,
    /// The machine the root is on, when it is bound to one.
    #[serde(default)]
    pub machine: Option<String>,
    /// The root folder, when Dedicated.
    #[serde(default)]
    pub root: Option<String>,
}

#[derive(Deserialize)]
struct Setting {
    value: String,
}

impl Connection {
    /// The profile's workspace root. A service without the route is
    /// `Unsupported`. Runs on an I/O worker.
    pub fn workspace_root(&self) -> Result<Root, Error> {
        let response = self.response(ROOT, None, RESPONSE_LIMIT)?;
        if response.status == 404 {
            return Err(Error::Unsupported);
        }
        successful(&response)?;
        serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)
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
