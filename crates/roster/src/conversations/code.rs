//! Conversations about code. Each belongs to a worktree of a Git repository, which
//! Core learns of when somebody first asks there, and a message can name a file of
//! it, or lines. No text of a file is ever part of one.

use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};

use super::{Error, LIMIT, token};
use crate::profiles::Connection;

const WORKTREES: &str = "/api/code/worktrees";

/// The most characters Core takes for the name of a worktree.
const NAME: usize = 120;

/// The file, or the lines of it, that a message is about.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Place {
    /// Relative to the worktree, with `/` between its parts.
    pub path: String,
    /// The first line, counted from 1. Without it the whole file is meant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_line: Option<usize>,
    /// The last line, there whenever the first is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_line: Option<usize>,
    /// The text that the lines are counted in.
    #[serde(default)]
    pub side: Side,
    /// For [`Side::Base`] the commit with that text, else the `HEAD` that the
    /// person had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// One of the two texts of a file that has changed.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// The file on disk.
    #[default]
    Current,
    /// The one before the changes, in which a line taken out has its number.
    Base,
}

/// A place or a moment that this app can read, or none, so that one of another form does
/// not hide what stands around it. Not from raw JSON, as what is not sent yet is kept in
/// tagged values, which have none.
pub(super) fn known<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    place: D,
) -> Result<Option<T>, D::Error> {
    let place = serde_json::Value::deserialize(place)?;
    Ok(serde_json::from_value(place).ok())
}

/// A worktree on this machine, as Core is told of it.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Worktree {
    common_dir: String,
    path: String,
    branch: Option<String>,
    name: String,
}

impl Worktree {
    /// The worktree at `path` of the repository with the Git directory `common`, both
    /// absolute and without links. None where one of them is no UTF-8, as Core could
    /// not be told of it.
    pub fn new(common: &Path, path: &Path, branch: Option<&str>, name: &str) -> Option<Self> {
        let name = if name.chars().count() > NAME {
            name.chars().take(NAME - 1).chain(['…']).collect()
        } else {
            name.to_owned()
        };
        Some(Self {
            common_dir: common.to_str()?.to_owned(),
            path: path.to_str()?.to_owned(),
            branch: branch.map(str::to_owned),
            name,
        })
    }

    /// Its Git directory and its folder, which tell it from the others on a machine.
    pub fn folders(&self) -> (&str, &str) {
        (&self.common_dir, &self.path)
    }

    /// Tell Core of this worktree. The ID of its conversation, which is always the
    /// same one, also after the worktree was removed; None where the profile's Core
    /// keeps no conversations about code. Runs on an I/O worker.
    pub fn register(&self, connection: &Connection) -> Result<Option<String>, Error> {
        #[derive(Serialize)]
        struct Registration<'a> {
            machine_id: &'a str,
            #[serde(flatten)]
            worktree: &'a Worktree,
        }
        #[derive(Deserialize)]
        struct Registered {
            worktree_id: String,
        }
        let is_kept = match connection.keeps_code_conversations() {
            Some(is_kept) => is_kept,
            None => lists_worktrees(connection)?,
        };
        if !is_kept {
            return Ok(None);
        }
        let body = serde_json::to_vec(&Registration {
            machine_id: &connection.identity().installation_id,
            worktree: self,
        })
        .map_err(|_| Error::Unreadable)?;
        let response = connection
            .write("PUT", WORKTREES, Some(body), None)
            .map_err(Error::Connection)?;
        match response.status {
            200 => serde_json::from_slice(&response.body)
                .ok()
                .map(|Registered { worktree_id }| worktree_id)
                .filter(|id| token(id))
                .map(Some)
                .ok_or(Error::Unreadable),
            400..=499 => Err(Error::Forbidden),
            _ => Err(Error::Unavailable),
        }
    }
}

/// Tell Core that the worktree with the conversation `id` is gone. What was said there can
/// still be read, and [`Worktree::register`] takes this back. A Core that does not know
/// the worktree has nothing left to do. Runs on an I/O worker.
pub fn remove(connection: &Connection, id: &str) -> Result<(), Error> {
    let path = format!("{WORKTREES}/{id}");
    let response = connection
        .write("DELETE", &path, None, None)
        .map_err(Error::Connection)?;
    match response.status {
        200 | 404 => Ok(()),
        400..=499 => Err(Error::Forbidden),
        _ => Err(Error::Unavailable),
    }
}

/// Whether the profile's Core keeps conversations about code, asked through a machine
/// that cannot say it itself: one without them does not know the list.
fn lists_worktrees(connection: &Connection) -> Result<bool, Error> {
    let path = format!("{WORKTREES}?limit=1");
    let response = connection
        .response(&path, None, LIMIT)
        .map_err(Error::Connection)?;
    match response.status {
        200 => Ok(true),
        404 => Ok(false),
        401 | 403 => Err(Error::Forbidden),
        _ => Err(Error::Unavailable),
    }
}

#[cfg(test)]
mod tests;
