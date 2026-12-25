//! An agent's preview browser: the one it opens through Agent Interface Core,
//! to look at pages it serves itself. A sandboxed agent's opens only those, on
//! the ports set aside for it. One without a sandbox has a browser of its own,
//! without the person's sign-ins, which can open files and any site. The
//! agent's mode says which of the two it is.
//!
//! It is read with `GET /api/agents/{name}/preview-browser`, from a Core that
//! lists `preview_browsers_v1`; without that it is neither asked for nor
//! taken from a record. Only the agent opens and closes it. The agent's
//! record carries it in short ([`crate::AgentBrowserLink`]) while it has one,
//! and each open and close is pushed on the stream as
//! `agent.preview_browser.changed`. An agent can have a clean browser
//! ([`super::agent_browser`]) as well, and neither says anything of the other.

use serde::Deserialize;

use super::{
    Connection, Error,
    access::{Failure, agent_path, refusal},
    agent_browser::{self, AgentBrowser},
};
use crate::{RESPONSE_LIMIT, lenient};

/// An agent's preview browser, as `GET /api/agents/{name}/preview-browser`
/// reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreviewBrowser {
    /// What it has in common with a clean browser.
    pub browser: AgentBrowser,
    /// The ports set aside for the agent's own pages, open or not; none when
    /// it has none.
    pub port_range: Option<PortRange>,
}

/// Ports next to each other, on the agent's machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct PortRange {
    /// The first one.
    pub start: u16,
    /// The last one, which belongs to the range.
    pub end: u16,
}

fn decode(body: &[u8]) -> Result<PreviewBrowser, Error> {
    // Not one struct with the browser flattened into it: `lenient` reads raw
    // JSON, which a flattened field no longer is.
    #[derive(Deserialize)]
    struct Ports {
        #[serde(default, deserialize_with = "lenient")]
        port_range: Option<PortRange>,
    }
    let browser = agent_browser::decode(body)?;
    let ports: Ports = serde_json::from_slice(body).map_err(|_| Error::Invalid)?;
    Ok(PreviewBrowser {
        browser,
        port_range: ports.port_range,
    })
}

impl Connection {
    /// Whether the connected Core listed `preview_browsers_v1`. Set and kept
    /// as [`Self::document_streams_listed`] is.
    pub fn preview_browsers_listed(&self) -> bool {
        self.answers.said().preview_browsers_listed
    }

    /// Read `agent`'s preview browser, open or not. A refusal carries Core's
    /// reason. Runs on an I/O worker.
    pub fn preview_browser(&self, agent: &str) -> Result<PreviewBrowser, Failure> {
        if !self.preview_browsers_listed() {
            return Err(Error::Unsupported.into());
        }
        let path = agent_path(agent, "preview-browser")?;
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        refusal(&response)?;
        Ok(decode(&response.body)?)
    }
}
