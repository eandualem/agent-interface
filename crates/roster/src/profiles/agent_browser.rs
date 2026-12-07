//! An agent's clean browser: a headless Chrome on a fresh, empty profile
//! that Agent Backbone opens for the agent itself, for public websites. It
//! holds none of the owner's sign-ins and is removed once it is closed.
//!
//! It is read with `GET /api/agents/{name}/browser` and closed, by the
//! owner, with `DELETE /api/agents/{name}/browser`, which answers as the
//! read does. Only the agent may open it. The agent's record in the agents
//! list carries it in short ([`crate::AgentBrowserLink`]) while it has one,
//! and each open and close is pushed on the stream as
//! `agent.browser.changed`.
//!
//! The agent drives it in the agent-browser session the service names,
//! which is never derived here from the agent's name.

use serde::Deserialize;

use super::{
    Connection, Error,
    access::{Failure, refusal},
    successful,
};
use crate::{RESPONSE_LIMIT, lenient, views::encode};

/// An agent's clean browser, as `GET /api/agents/{name}/browser` reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct AgentBrowser {
    /// The agent.
    pub agent: String,
    /// The agent-browser session it is driven in.
    pub session: String,
    /// Whether it is open.
    pub open: bool,
    /// Whether it shows a window; `false` while it runs headless.
    #[serde(default)]
    pub window: bool,
    /// When its machine started it, in RFC 3339, while it is open.
    #[serde(default, deserialize_with = "lenient")]
    pub started_at: Option<String>,
    /// How many tabs are open, while it is open and its machine answers.
    #[serde(default, deserialize_with = "lenient")]
    pub tabs: Option<u32>,
    /// The owner's own DevTools endpoint for it, on the agent's machine,
    /// while it is open.
    #[serde(default, deserialize_with = "lenient")]
    pub devtools: Option<String>,
    /// The DevTools target the agent last attached to: a hint for which page
    /// to show, which may have closed since.
    #[serde(default, deserialize_with = "lenient")]
    pub target: Option<String>,
}

fn path(agent: &str) -> Result<String, Error> {
    if !crate::valid_agent(agent) {
        return Err(Error::Invalid);
    }
    Ok(format!("/api/agents/{}/browser", encode(agent)))
}

fn decode(body: &[u8]) -> Result<AgentBrowser, Error> {
    let browser: AgentBrowser = serde_json::from_slice(body).map_err(|_| Error::Invalid)?;
    if browser.session.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(browser)
}

impl Connection {
    /// Read `agent`'s clean browser, open or not. Runs on an I/O worker.
    pub fn agent_browser(&self, agent: &str) -> Result<AgentBrowser, Error> {
        let response = self.response(&path(agent)?, None, RESPONSE_LIMIT)?;
        successful(&response)?;
        decode(&response.body)
    }

    /// Close `agent`'s clean browser and answer it as it is now. A browser
    /// that is not open is refused with Backbone's `conflict`. Runs on an
    /// I/O worker.
    pub fn close_agent_browser(&self, agent: &str) -> Result<AgentBrowser, Failure> {
        let response = self.write("DELETE", &path(agent)?, None, None)?;
        refusal(&response)?;
        Ok(decode(&response.body)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> AgentBrowser {
        decode(text.as_bytes()).unwrap()
    }

    #[test]
    fn an_open_browser_carries_what_the_owner_needs_to_watch_it() {
        let open = read(include_str!(
            "agent_browser/fixtures/agent-browser-open.json"
        ));
        assert_eq!(
            (open.agent.as_str(), open.session.as_str()),
            ("web.reader", "web_reader")
        );
        assert!(open.open && !open.window);
        assert_eq!(open.tabs, Some(2));
        assert_eq!(open.started_at.as_deref(), Some("2026-12-06T10:12:00Z"));
        assert!(
            open.devtools
                .as_deref()
                .is_some_and(|d| d.starts_with("ws://127.0.0.1:53188/devtools/browser/"))
        );
        assert_eq!(
            open.target.as_deref(),
            Some("8E2C1F0B7A94D3E56C0B1A2F3E4D5C6B")
        );
        // The agent's own read has no owner's endpoint.
        let agent = read(include_str!(
            "agent_browser/fixtures/agent-browser-open-agent.json"
        ));
        assert_eq!(agent.devtools, None);
    }

    #[test]
    fn a_closed_browser_carries_only_its_session() {
        let closed = read(include_str!(
            "agent_browser/fixtures/agent-browser-closed.json"
        ));
        assert_eq!(
            closed,
            AgentBrowser {
                agent: "web.reader".into(),
                session: "web_reader".into(),
                ..AgentBrowser::default()
            }
        );
    }

    #[test]
    fn a_reply_without_a_session_is_not_read() {
        assert_eq!(
            decode(br#"{"agent":"a","session":"","open":false}"#),
            Err(Error::Invalid)
        );
        assert_eq!(decode(b"[]"), Err(Error::Invalid));
    }
}
