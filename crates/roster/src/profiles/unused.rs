//! A profile nobody used, on the machine that is its home: what this machine's
//! service lists of it, and its removal. Both go over the service's own socket,
//! which names no profile and answers this machine's user alone.

use super::{Item, list};
use crate::{
    DetailBody, RESPONSE_LIMIT,
    joining::Machine,
    transport::local::{service_response, service_write},
};
use serde::Deserialize;
use std::{path::PathBuf, time::Duration};

/// The service looks at each profile for up to a second.
const READ_WAIT: Duration = Duration::from_secs(15);
/// A removal stops the profile and moves its folder, which can take a minute.
const REMOVE_WAIT: Duration = Duration::from_secs(120);

/// What can stand in the way of removing a profile nobody used, and passes by
/// itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InTheWay {
    /// A terminal is open in it.
    Terminal,
    /// The service is busy with it.
    Busy,
}

/// What came of a removal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal {
    /// It is removed, and all of it lies in this folder now.
    SetAside(PathBuf),
    /// No such profile is here, as after a removal whose answer was lost.
    Gone,
    /// It is in use after all, and nothing changed: what the service found,
    /// each as a sentence for a person. Some of it passes by itself.
    InUse(Vec<String>),
    /// What came of it isn't known: read the list again before saying either.
    Unknown,
}

impl Machine {
    /// The profiles of this machine as its service lists them, or none where
    /// it doesn't answer so: an older one, or one that refuses this app.
    /// Blocks its caller, which is an I/O worker.
    pub fn profiles(&self) -> Option<Vec<Item>> {
        self.profiles_within(READ_WAIT)
    }

    /// [`Self::profiles`] after a removal whose answer was lost. While its last
    /// step decides, moving the folder, the service holds this read back, so it
    /// has as long as the removal itself.
    pub fn profiles_after_removal(&self) -> Option<Vec<Item>> {
        self.profiles_within(REMOVE_WAIT)
    }

    fn profiles_within(&self, wait: Duration) -> Option<Vec<Item>> {
        let response = service_response(self.socket().ok()?, "/api/profiles", RESPONSE_LIMIT, wait)
            .ok()
            .filter(|response| response.status == 200)?;
        list(&response.body).ok()
    }

    /// Remove the profile `id`, which the service listed as unused. It checks
    /// that again itself and removes no other. Blocks its caller for up to two
    /// minutes.
    pub fn remove_unused(&self, id: &str) -> Removal {
        let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
        // Nothing was sent, so nothing of it is claimed either.
        let (false, true, Ok(socket)) = (id.is_empty(), id.bytes().all(plain), self.socket())
        else {
            return Removal::Unknown;
        };
        let path = format!("/api/profiles/{id}");
        let sent = service_write(
            socket,
            "DELETE",
            &path,
            None,
            None,
            RESPONSE_LIMIT,
            REMOVE_WAIT,
        );
        match sent {
            Ok(response) => removal(id, response.status, &response.body),
            Err(status) => removal(id, status.unwrap_or_default(), &[]),
        }
    }
}

fn removal(id: &str, status: u16, body: &[u8]) -> Removal {
    #[derive(Deserialize)]
    struct Removed {
        profile_id: String,
        set_aside: PathBuf,
    }
    #[derive(Deserialize)]
    struct Kept {
        #[serde(default, deserialize_with = "crate::lenient")]
        message: Option<String>,
        #[serde(default, deserialize_with = "crate::lenient")]
        found: Option<Vec<Found>>,
    }
    #[derive(Deserialize)]
    struct Found {
        message: String,
    }
    match status {
        200 => match serde_json::from_slice::<Removed>(body) {
            Ok(removed) if removed.profile_id == id && removed.set_aside.is_absolute() => {
                Removal::SetAside(removed.set_aside)
            }
            _ => Removal::Unknown,
        },
        404 => Removal::Gone,
        409 => {
            let kept = serde_json::from_slice::<DetailBody<Kept>>(body).ok();
            let (message, found) = kept
                .map(|kept| (kept.detail.message, kept.detail.found))
                .unwrap_or_default();
            let found: Vec<_> = found
                .unwrap_or_default()
                .into_iter()
                .map(|found| found.message)
                .collect();
            let said = if found.is_empty() {
                message.into_iter().collect()
            } else {
                found
            };
            let plain = |line: String| super::setup::one_line(&line);
            let said = said.into_iter().map(plain);
            Removal::InUse(said.filter(|line| !line.is_empty()).collect())
        }
        _ => Removal::Unknown,
    }
}

#[cfg(test)]
mod tests;
