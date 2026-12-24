//! The two browsers Agent Interface Core runs for one agent alone: a clean
//! one and a preview one. An agent can have both open at once, each with its
//! own rows and views, and neither says anything of the other. This is what
//! tells them apart; everything else about them is the same.

use agent_interface_roster::{
    AgentBrowserLink, AgentDetails,
    profiles::{Connection, access::Failure, agent_browser::AgentBrowser},
};

/// Which of its own browsers an agent's is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum OwnKind {
    /// Its clean browser, or the agent-browser session shown in its place.
    Clean,
    /// Its preview browser, for the pages it serves itself.
    Preview,
}

impl OwnKind {
    /// Both, in the order their rows stand in.
    pub const ALL: [Self; 2] = [Self::Clean, Self::Preview];

    /// Its word in the IDs of rows.
    pub fn id(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Preview => "preview",
        }
    }

    /// What it is called where none of its pages gives it a name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Clean => "Browser",
            Self::Preview => "Preview browser",
        }
    }

    /// The key a Browser pane holds for `agent`'s in `profile`.
    pub fn key(self, profile: &str, agent: &str) -> String {
        match self {
            Self::Clean => format!("agent-browser:{profile}/{agent}"),
            Self::Preview => format!("preview-browser:{profile}/{agent}"),
        }
    }

    /// The one on an agent's record, if any.
    pub fn link(self, details: &AgentDetails) -> Option<&AgentBrowserLink> {
        match self {
            Self::Clean => details.browser.as_ref(),
            Self::Preview => details.preview_browser.as_ref(),
        }
    }

    /// Read `agent`'s from the service. Runs on an I/O worker.
    pub fn read(self, connection: &Connection, agent: &str) -> Result<AgentBrowser, Failure> {
        match self {
            Self::Clean => connection.agent_browser(agent),
            Self::Preview => connection.preview_browser(agent).map(|read| read.browser),
        }
    }
}
