//! The owner's presence on the profile: `GET` and `PUT /api/presence`, and
//! the stream's `presence` event. Presence is only what the person chose:
//! at the desk, reachable elsewhere, or not to be disturbed. What Agent
//! Backbone does in each state is its own behaviour.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{AddError, Connection, Error};
use crate::{RESPONSE_LIMIT, transport::local};

const PRESENCE: &str = "/api/presence";
/// How long a read waits for the local service.
const READ_WAIT: Duration = Duration::from_secs(2);

/// Where the person is, as they chose it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PresenceState {
    /// At the desk, in Agent Interface.
    Active,
    /// Away from the app: supervisors may send a decision that needs the
    /// person through configured channels.
    Reachable,
    /// Unavailable: do not disturb.
    Dnd,
}

impl PresenceState {
    /// Every state, in the order a picker lists them.
    pub const ALL: [Self; 3] = [Self::Active, Self::Reachable, Self::Dnd];
}

/// The profile's presence and when it was last chosen.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Presence {
    /// The chosen state; `Active` when it was never chosen.
    pub state: PresenceState,
    /// When it was chosen, as the service writes it; none when never chosen.
    #[serde(default)]
    pub set_at: Option<String>,
}

#[derive(Serialize)]
struct Set {
    state: PresenceState,
}

impl Connection {
    /// The profile's presence; none from a service without presence. Runs
    /// on an I/O worker.
    pub fn presence(&self) -> Result<Option<Presence>, Error> {
        // Read with every roster, so a slow answer must not hold the agents.
        let response = self.response_within(PRESENCE, None, RESPONSE_LIMIT, READ_WAIT)?;
        if response.status == 404 {
            return Ok(None);
        }
        super::successful(&response)?;
        Presence::read(&response.body).map(Some)
    }

    /// Choose the profile's presence; choosing the state it has changes
    /// nothing. Only the owner may. Runs on an I/O worker.
    pub fn set_presence(&self, state: PresenceState) -> Result<Presence, AddError> {
        let body = serde_json::to_vec(&Set { state }).map_err(|_| Error::Invalid)?;
        let response: local::Response = self.write("PUT", PRESENCE, Some(body), None)?;
        super::added(&response)?;
        Ok(Presence::read(&response.body)?)
    }
}

impl Presence {
    /// A presence from the service; a state this app does not know is invalid.
    pub(crate) fn read(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > RESPONSE_LIMIT {
            return Err(Error::Invalid);
        }
        serde_json::from_slice(bytes).map_err(|_| Error::Invalid)
    }
}

#[cfg(test)]
mod tests;
