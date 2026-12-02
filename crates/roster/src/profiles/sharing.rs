//! Letting another machine join the profile, on the profile's socket: open
//! the profile for joining by number on the local network, or issue a join
//! code, usable once. Either lasts 15 minutes. The service answers only the
//! operator, outside an agent's terminal.

use serde::Deserialize;

use super::{AddError, Connection, Error, added, successful, valid_id};

/// The reply to opening the profile for joining.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Window {
    /// Until when machines on the local network may ask to join.
    pub open_until: String,
}

/// A join code, usable once.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Code {
    /// The code the new machine joins with.
    pub code: String,
    /// When it lapses.
    pub expires_at: String,
}

impl Connection {
    /// Open the profile for joining by number, under `key`.
    pub fn open_for_joining(&self, key: &str) -> Result<Window, AddError> {
        let window: Window = self.share("/api/profile/join-window", key)?;
        if crate::views::epoch_seconds(&window.open_until).is_none() {
            return Err(Error::Unavailable.into());
        }
        Ok(window)
    }

    /// Issue a join code, under `key`. It also opens the profile for joining.
    pub fn issue_join_code(&self, key: &str) -> Result<Code, AddError> {
        let code: Code = self.share("/api/profile/join-codes", key)?;
        // A reply without a usable code or deadline is read as lost: a
        // repeat under the same key reads the first answer again.
        if !valid_id(&code.code)
            || code.code.len() > 256
            || crate::views::epoch_seconds(&code.expires_at).is_none()
        {
            return Err(Error::Unavailable.into());
        }
        Ok(code)
    }

    /// Post an empty body to `path` under `key`, kept by the caller so a
    /// repeat after a lost reply gets the first answer. A refusal keeps the
    /// service's reason; a missing route keeps its status.
    fn share<T: serde::de::DeserializeOwned>(&self, path: &str, key: &str) -> Result<T, AddError> {
        if !valid_id(key) || key.len() > 1024 {
            return Err(Error::Invalid.into());
        }
        let response = self.write("POST", path, None, Some(key))?;
        if (400..500).contains(&response.status) && response.status != 404 {
            added(&response)?;
        }
        successful(&response)?;
        // A reply that can't be read leaves the outcome unknown, as a lost
        // one does: a repeat under the same key reads it again.
        Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Unavailable)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_replies_read() {
        let window: Window =
            serde_json::from_str(include_str!("setup/fixtures/join-window.json")).unwrap();
        assert_eq!(window.open_until, "2026-11-10T12:15:00Z");
        let code: Code =
            serde_json::from_str(include_str!("setup/fixtures/join-code.json")).unwrap();
        assert_eq!(code.expires_at, "2026-11-10T12:15:00Z");
        assert!(valid_id(&code.code));
    }
}
