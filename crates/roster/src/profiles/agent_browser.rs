//! An agent's clean browser: a headless Chrome on a fresh, empty profile
//! that Agent Interface Core opens for the agent itself, for public websites. It
//! holds none of the owner's sign-ins and is removed once it is closed.
//!
//! It is read with `GET /api/agents/{name}/browser`. Only the agent opens
//! and closes it. The agent's record in the agents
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
    /// Its open pages, in Chrome's order, to the owner while it is open and
    /// its machine answers: none while unknown, empty when it has none.
    #[serde(default, deserialize_with = "lenient")]
    pub pages: Option<Vec<BrowserPage>>,
    /// The owner's own DevTools endpoint for it, on the agent's machine,
    /// while it is open.
    #[serde(default, deserialize_with = "lenient")]
    pub devtools: Option<String>,
    /// The DevTools target the agent last attached to: a hint for which page
    /// to show, which may have closed since.
    #[serde(default, deserialize_with = "lenient")]
    pub target: Option<String>,
}

/// One open page of an agent's clean browser.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct BrowserPage {
    /// Its DevTools target id.
    pub id: String,
    /// Its address, empty while it has none.
    #[serde(default)]
    pub url: String,
    /// Its title, empty while it has none.
    #[serde(default)]
    pub title: String,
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
    /// Read `agent`'s clean browser, open or not. A refusal carries
    /// Core's reason. Runs on an I/O worker.
    pub fn agent_browser(&self, agent: &str) -> Result<AgentBrowser, Failure> {
        let response = self.response(&path(agent)?, None, RESPONSE_LIMIT)?;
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
        let pages = open.pages.as_deref().unwrap_or_default();
        assert_eq!(
            pages
                .iter()
                .map(|page| (page.url.as_str(), page.title.as_str()))
                .collect::<Vec<_>>(),
            [("https://example.com/", "Example"), ("about:blank", "")]
        );
        assert_eq!(open.target.as_deref(), Some(pages[0].id.as_str()));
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
        // The agent's own read has no owner's endpoint, and an older
        // service lists no pages.
        let agent = read(include_str!(
            "agent_browser/fixtures/agent-browser-open-agent.json"
        ));
        assert_eq!((agent.devtools, agent.pages), (None, None));
    }
}
