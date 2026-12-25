//! A handover: a held browser given to the person for a while, because its
//! agent asks for them or because they take it, and then back to the agent.
//!
//! The hold stays the same throughout. Its Chrome starts again twice: with a
//! window on the browser's own machine for the person, and without one once
//! the agent goes on. In between the browser has no DevTools endpoint, and it
//! has a new one after. Core lists `browser_handover_v1` when it can; without
//! that no handover is asked for or taken from a record.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Detail, browser_path};
use crate::profiles::{Connection, Error, access::Failure};

// Each outlasts Core, so that a slow success is not read as a failure: Chrome
// starts first in the one, as for a sign-in, and stops in the other, as when
// one is finished.
const TAKE: Duration = Duration::from_secs(90);
const GIVE_BACK: Duration = Duration::from_secs(135);

/// Where a handover stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoverState {
    /// The agent asks for the person.
    Asked,
    /// The person has the browser's window.
    WithPerson,
}

/// A held browser's handover. One in a state this version does not know is
/// read as none.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Handover {
    /// Where it stands.
    pub state: HandoverState,
    /// Since when it stands there, in RFC 3339.
    pub since: String,
}

impl Connection {
    /// Whether the connected Core listed `browser_handover_v1`. Set and kept
    /// as [`Self::document_streams_listed`] is.
    pub fn browser_handovers_listed(&self) -> bool {
        self.answers.said().browser_handovers_listed
    }

    /// Give the person the browser `id`, in the hold begun at `holder_since`:
    /// its Chrome starts again with a window on its own machine, also when
    /// its agent has not asked. Core refuses it for any other hold. Runs on
    /// an I/O worker.
    pub fn take_browser_window(&self, id: &str, holder_since: &str) -> Result<Detail, Failure> {
        let expected = json!({ "expected_holder_since": holder_since });
        self.hand_over(id, "/handover", expected, TAKE)
    }

    /// Give the browser `id` back to the agent that holds it, ending the
    /// handover that stands since `handover_since`: the window closes. Core
    /// refuses it for any other handover. Runs on an I/O worker.
    pub fn give_browser_back(&self, id: &str, handover_since: &str) -> Result<Detail, Failure> {
        let expected = json!({ "expected_handover_since": handover_since });
        self.hand_over(id, "/handover/done", expected, GIVE_BACK)
    }

    // What is `expected` is Core's own text as it was read, never a time
    // written anew: Core compares it whole.
    fn hand_over(
        &self,
        id: &str,
        step: &str,
        expected: Value,
        wait: Duration,
    ) -> Result<Detail, Failure> {
        if !self.browser_handovers_listed() {
            return Err(Error::Unsupported.into());
        }
        self.browser_change_within("POST", browser_path(id, step)?, Some(expected), wait)
    }
}
