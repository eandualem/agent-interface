//! Taking a held browser back from whoever holds it.
//!
//! Between what the person saw and Core hearing of their press, that hold can
//! end and the next one begin. A Core that lists
//! `browser_release_expected_holder_v1` is told which hold was meant and ends
//! no other. One before that ends whatever hold the browser has by then.

use std::time::Duration;

use serde_json::{Value, json};

use super::browser_path;
use crate::profiles::{Connection, access::Failure};

/// Outlasts the 125 s Core itself may take, so that a slow success is not read
/// as a failure.
const TAKE_BACK: Duration = Duration::from_secs(130);

impl Connection {
    /// Whether the connected Core listed `browser_release_expected_holder_v1`.
    /// Set and kept as [`Self::document_streams_listed`] is.
    fn browser_release_holders_listed(&self) -> bool {
        self.answers.said().browser_release_holders_listed
    }

    /// Take the browser `id` back in the hold begun at `holder_since`, closing
    /// its holder's tabs. Core refuses it for any other hold, once it can.
    /// False when its machine has not confirmed that their Chrome stopped:
    /// Core answers `pending` and keeps trying, and an answer this version
    /// can't read is never taken for confirmation. A service before that
    /// answer replies with no body, which is taken as before. Runs on an I/O
    /// worker.
    pub fn take_back_browser(&self, id: &str, holder_since: &str) -> Result<bool, Failure> {
        // Core's own text as it was read, never a time written anew: Core
        // compares it whole.
        let expected = self
            .browser_release_holders_listed()
            .then(|| json!({ "expected_holder_since": holder_since }));
        let response =
            self.send_change_within("DELETE", &browser_path(id, "/hold")?, expected, TAKE_BACK)?;
        // A service before the answer replied 204 with no body.
        if response.status == 204 {
            return Ok(true);
        }
        let released: Value = serde_json::from_slice(&response.body).unwrap_or_default();
        Ok(matches!(
            released.get("revocation").and_then(|r| r.as_str()),
            Some("confirmed" | "not_held")
        ))
    }
}
