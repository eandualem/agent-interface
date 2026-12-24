//! The two browsers Agent Interface Core runs for one agent alone: a clean
//! one and a preview one. An agent can have both open at once, each with its
//! own rows and views, and neither says anything of the other: [`OwnKind`] is
//! what tells them apart. Here are those on record, their rows in the agents
//! panel and the new-pane chooser, and opening one of this machine in a
//! Browser view until the service records it closed.

use std::collections::{HashMap, HashSet};

use agent_interface_roster::{
    AgentBrowserLink, AgentDetails,
    profiles::{Connection, access::Failure, agent_browser::AgentBrowser},
};
use gpui::{Context, Window};

use super::{
    Browser,
    agent_groups::OwnRow,
    browser_view::{Watched, asker, page_label},
};
use crate::agent_browser;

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

/// An agent's own browser, as the service last read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OwnBrowser {
    /// Which of them.
    pub kind: OwnKind,
    /// The profile the agent is in.
    pub profile: String,
    /// The agent.
    pub agent: String,
    /// When it opened, in RFC 3339.
    pub started_at: Option<String>,
}

/// A workspace's browsers on record by agent: no clean ones while a
/// profile's roster is unread; `bound` when the workspace has a profile.
pub(super) struct BrowserRecords {
    recorded: Option<HashMap<String, agent_interface_roster::AgentBrowserLink>>,
    previews: HashMap<String, agent_interface_roster::AgentBrowserLink>,
    bound: bool,
}

impl BrowserRecords {
    /// `agent`'s own browser of `kind` on record.
    pub(super) fn link(
        &self,
        kind: OwnKind,
        agent: &str,
    ) -> Option<&agent_interface_roster::AgentBrowserLink> {
        match kind {
            OwnKind::Clean => self.recorded.as_ref()?.get(agent),
            OwnKind::Preview => self.previews.get(agent),
        }
    }

    /// How `agent`'s own browser of `kind` opens. A preview browser: only
    /// as on record for it. The clean one: as on record for it; from the
    /// sessions found here when the roster is read and records none for the
    /// agent or under its name, or when the workspace has no profile; and
    /// not at all while a profile's roster is unread.
    pub(super) fn route(&self, kind: OwnKind, agent: &str) -> Option<BrowserRoute> {
        if kind == OwnKind::Preview {
            return self.link(kind, agent).map(|_| BrowserRoute::Recorded);
        }
        match &self.recorded {
            Some(recorded) if recorded.contains_key(agent) => Some(BrowserRoute::Recorded),
            // Another agent's clean browser holds that session.
            Some(recorded) if recorded.values().any(|link| link.session == agent) => None,
            Some(_) => Some(BrowserRoute::Session),
            None if self.bound => None,
            None => Some(BrowserRoute::Session),
        }
    }
}

/// Where an agent's own browser opens from: see [`BrowserRecords::route`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BrowserRoute {
    /// The browser the service records.
    Recorded,
    /// An agent-browser session found on this machine.
    Session,
}

impl Browser {
    /// What `agent`'s own browser of `kind`, recorded as `link`, is called
    /// while its pages are unknown: for a clean one, the host its session is
    /// at when that is found here.
    fn own_browser_label(
        &self,
        kind: OwnKind,
        link: &agent_interface_roster::AgentBrowserLink,
        cx: &gpui::App,
    ) -> String {
        let session = match kind {
            OwnKind::Clean => self.agent_browser(&link.session),
            OwnKind::Preview => None,
        };
        session.map_or_else(
            || kind.label().to_owned(),
            |session| self.agent_browser_host(session, cx),
        )
    }

    /// The rows of `agent`'s own browser of `kind`, open on this machine as
    /// `link` records it: one for each page as last read, else one for the
    /// browser.
    pub(super) fn own_browser_rows(
        &self,
        kind: OwnKind,
        agent: &str,
        link: &agent_interface_roster::AgentBrowserLink,
        cx: &gpui::App,
    ) -> Vec<OwnRow> {
        let pages = self
            .active_agents()
            .and_then(|agents| agents.profile_id())
            .and_then(|profile| self.browser_pages.get(&kind.key(profile, agent)))
            .and_then(Option::as_deref);
        let row = |label: String, page: Option<String>| OwnRow { kind, label, page };
        match pages {
            Some([]) => vec![row(kind.label().to_owned(), None)],
            Some(pages) => pages
                .iter()
                .map(|page| row(page_label(page), Some(page.id.clone())))
                .collect(),
            None => vec![row(self.own_browser_label(kind, link, cx), None)],
        }
    }

    /// The active workspace's browsers on record, read once, to route each
    /// agent's own by.
    pub(super) fn browser_records(&self) -> BrowserRecords {
        let bound = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .is_some_and(|space| space.profile_id.is_some());
        let recorded = |kind| {
            let recorded = self.active_agents()?.browsers(kind)?;
            Some(recorded.into_iter().collect::<HashMap<_, _>>())
        };
        BrowserRecords {
            recorded: recorded(OwnKind::Clean),
            previews: recorded(OwnKind::Preview).unwrap_or_default(),
            bound,
        }
    }

    /// How `agent`'s own browser of `kind` opens in the active workspace:
    /// see [`BrowserRecords::route`].
    pub(super) fn browser_route(&self, kind: OwnKind, agent: &str) -> Option<BrowserRoute> {
        self.browser_records().route(kind, agent)
    }

    /// The browsers a new pane offers, by agent, each with its row. In a
    /// workspace with a profile: the agents' own browsers it records open on
    /// this machine, and the sessions found here in none it records as an
    /// agent's clean browser, but nothing until its roster is read.
    /// Elsewhere: the sessions found here.
    pub(super) fn chooser_browsers(&self, cx: &gpui::App) -> Vec<(String, OwnRow)> {
        let bound = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .is_some_and(|space| space.profile_id.is_some());
        let recorded = |kind| self.active_agents()?.browsers(kind);
        let clean = match recorded(OwnKind::Clean) {
            Some(recorded) => recorded,
            None if bound => return Vec::new(),
            None => Vec::new(),
        };
        let previews = recorded(OwnKind::Preview).unwrap_or_default();
        let held: HashSet<&str> = clean
            .iter()
            .flat_map(|(agent, link)| [agent.as_str(), link.session.as_str()])
            .collect();
        let row = |kind, label| OwnRow {
            kind,
            label,
            page: None,
        };
        let mut shown: Vec<(String, OwnRow)> = Vec::new();
        for (kind, links) in [(OwnKind::Clean, &clean), (OwnKind::Preview, &previews)] {
            shown.extend(
                links
                    .iter()
                    .filter(|(agent, link)| link.open && self.own_browser_here(agent))
                    .map(|(agent, link)| {
                        let label = self.own_browser_label(kind, link, cx);
                        (agent.clone(), row(kind, label))
                    }),
            );
        }
        shown.extend(
            self.agent_browsers
                .iter()
                .filter(|session| !held.contains(session.name.as_str()))
                .map(|session| {
                    let label = self.agent_browser_host(session, cx);
                    (session.name.clone(), row(OwnKind::Clean, label))
                }),
        );
        shown.sort_by(|a, b| (&a.0, a.1.kind).cmp(&(&b.0, b.1.kind)));
        shown
    }

    /// Whether `agent`'s own browsers, which run on its machine, run on this
    /// one as the active workspace's roster records it: the owner's DevTools
    /// endpoint is on that machine's loopback.
    pub(super) fn own_browser_here(&self, agent: &str) -> bool {
        self.active_agents()
            .is_some_and(|agents| agents.runs_here(agent))
    }

    /// Whether the active workspace's roster records `agent`'s own browser
    /// of `kind` open on this machine: what opening it needs, before and
    /// after the service is asked.
    fn own_browser_open_here(&self, kind: OwnKind, agent: &str) -> bool {
        self.own_browser_here(agent)
            && self
                .active_agents()
                .and_then(|agents| agents.browser_open(kind, agent))
                == Some(true)
    }

    /// Show `agent`'s own browser of `kind`, which the active workspace's
    /// profile records open, through the DevTools endpoint the service gives
    /// the owner: its `page` only when one is chosen, else the page the
    /// agent last used; in the empty pane `pane` when its chooser asked, else
    /// as an agent's browser is shown. Only one on this machine can be
    /// reached, and nothing is shown once the workspace, its connection or
    /// the library changed while the service was asked.
    pub(super) fn open_own_browser(
        &mut self,
        kind: OwnKind,
        agent: &str,
        pane: Option<&str>,
        page: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(origin) = self.selected_navigation_origin() else {
            return;
        };
        if pane.is_some_and(|pane| !self.pane_origin_is_current(pane, Some(&origin)))
            || !self.own_browser_open_here(kind, agent)
        {
            return;
        }
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return;
        };
        let super::workspace_profiles::Route::Bound(connection) =
            self.workspace_profiles.route(space)
        else {
            return;
        };
        let connection = connection.clone();
        let profile = connection.identity().profile_id.clone();
        let (agent, pane, page) = (
            agent.to_owned(),
            pane.map(str::to_owned),
            page.map(str::to_owned),
        );
        let key = kind.key(&profile, &agent);
        let generation = self.library_generation;
        // A chooser's pane, or the sidebar, asks on its own, for any
        // browser; the browser's own count says which ask of any is the
        // latest.
        let asker = asker(pane.as_deref());
        let [ask, latest] = [asker.clone(), key.clone()].map(|key| {
            let ask = self.clean_asks.entry(key).or_default();
            *ask += 1;
            *ask
        });
        cx.spawn_in(window, async move |this, cx| {
            let asked = agent.clone();
            let read = cx
                .background_executor()
                .spawn(async move { kind.read(&connection, &asked) })
                .await;
            let _ = this.update_in(cx, |browser, window, cx| {
                // The person moved on, or asked again, or the agent did, or
                // its browser closed, while it was read.
                let current = browser.library_generation == generation
                    && browser.clean_asks.get(&asker) == Some(&ask)
                    && browser.selected_origin_is_current(Some(&origin))
                    && pane
                        .as_deref()
                        .is_none_or(|pane| browser.pane_origin_is_current(pane, Some(&origin)))
                    && browser.own_browser_open_here(kind, &agent);
                if !current {
                    return;
                }
                let read = match read {
                    Ok(read) if read.open => read,
                    Ok(_) => return,
                    Err(error) => {
                        tracing::warn!(event = "own_browser_read_failed", kind = kind.id(), ?error);
                        return;
                    }
                };
                let Some(endpoint) = read
                    .devtools
                    .filter(|devtools| agent_browser::watchable(devtools))
                else {
                    return;
                };
                // A chooser's answer read before a later ask changes no
                // choice: it shows the browser as it is now watched.
                let later = page.is_none() && browser.clean_asks.get(&key) != Some(&latest);
                if later
                    && let Some(watched) = browser
                        .watched_browsers
                        .get(&key)
                        .filter(|watched| !watched.ended)
                {
                    let watched = watched.clone();
                    browser.watch(key, watched, pane.as_deref(), window, cx);
                    return;
                }
                // Shown without a page, as a chooser shows it, it keeps the
                // page another pane chose while that page is still open.
                let chosen =
                    page.or_else(|| browser.kept_page(&key, &endpoint, read.pages.as_deref(), cx));
                let watched = Watched {
                    name: agent.clone(),
                    endpoint,
                    // A preview browser is not looked for among session files.
                    session: (kind == OwnKind::Clean).then_some(read.session),
                    strict: chosen.is_some(),
                    target: chosen.or(read.target),
                    own: Some(OwnBrowser {
                        kind,
                        profile: profile.clone(),
                        agent: agent.clone(),
                        started_at: read.started_at,
                    }),
                    ended: false,
                    hold: None,
                    listed_after: 0,
                };
                browser.watch(key, watched, pane.as_deref(), window, cx);
            });
        })
        .detach();
    }

    /// End the agents' own browsers whose profile's roster, read, no longer
    /// records them open. One whose roster is not read here, or not read
    /// yet, or whose last read failed, is left as it is.
    pub(super) fn end_closed_own_browsers(&mut self, cx: &mut Context<Self>) {
        let closed: Vec<String> = self
            .watched_browsers
            .iter()
            .filter_map(|(key, watched)| {
                let own = watched.own.as_ref().filter(|_| !watched.ended)?;
                let mut read = self
                    .workspace_rosters
                    .values()
                    .map(|(_, agents)| agents)
                    .filter(|agents| agents.profile_id() == Some(own.profile.as_str()))
                    .filter_map(|agents| agents.browser_open(own.kind, &own.agent))
                    .peekable();
                read.peek()?;
                let open = read.any(|open| open);
                (!open).then(|| key.clone())
            })
            .collect();
        for key in closed {
            self.end_clean_browser(&key, cx);
        }
    }
}
