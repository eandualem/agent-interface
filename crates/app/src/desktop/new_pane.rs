//! The new-pane chooser: what an empty pane offers before anything runs.
//!
//! One prompt over one list. Without text the list holds terminal and, in a
//! workspace with a profile, Documents, Sheets, and the agents that need you
//! or work. Text searches everything at once, documents, sheets, connections
//! and agents among it, grouped by kind with the best group first; Tab on a
//! group's row searches inside it. Nothing is created until a choice is made,
//! and the owner makes it from the [`NewPaneEvent`] this emits.

use std::{collections::HashSet, path::PathBuf, rc::Rc};

use agent_interface_model::View;
use agent_interface_roster::{
    profiles::Connection,
    sheets,
    views::{Data, Member, Team, decisions::Link},
};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    AppContext, Context, Entity, EventEmitter, ScrollHandle, SharedString, Subscription, Task,
    Window,
};

use super::{
    agent_groups,
    agent_status::AgentState,
    chooser_source::{Origin, Sessions},
    name::{NameEvent, NameField},
    own_browsers::OwnKind,
    peer_inbox::Selection,
    views::{Section, peer_rows, source::Source},
};

mod catalog;
mod render;
#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod tests;

pub(super) use catalog::folder_line;
use catalog::*;

/// What the finder needs the workspace to do.
#[derive(Clone)]
pub(super) enum NewPaneEvent {
    /// The line about the profile's terminals appeared or disappeared.
    ServiceLine,
    OpenTerminal,
    Attach(String),
    /// An agent or a run's view on another machine, through this profile, and the
    /// registration of the agent whose row it was, if the row had one.
    Remote(String, String, Option<String>),
    /// An agent's card, as a quick view asks for its first tab.
    OpenView(View),
    /// The documents or the sheets.
    OpenSection(Section),
    /// The Browser view of this agent's own browser of this kind.
    Browser(OwnKind, String),
    /// The Browser view of the signed-in browser with this ID, which an
    /// agent holds.
    HeldBrowser(String, String),
    /// This swarm's members together, as a tab.
    Swarm {
        initiator: String,
        name: String,
        members: Vec<String>,
    },
    /// Connections here, on this connection or request, or on none.
    Connections(Option<Selection>),
    /// The workspace pane, opening this document or sheet in its section.
    OpenLink(Link),
    /// The guide that starts the first agent of this workspace's profile.
    StartOrchestrator,
    /// Escape with nothing typed: a draft's finder drops its tab or pane.
    Dismiss,
}

/// What the finder is open for: it says where opening a terminal starts and
/// whether Escape with nothing typed dismisses it.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) enum Purpose {
    /// A saved empty pane.
    #[default]
    Pane,
    /// The first tab of the workspace so named, which has no tabs.
    FirstTab(SharedString),
    /// A new tab, made once something is chosen.
    NewTab,
    /// A new pane beside the selected one, made once something is chosen.
    NewPane,
}

impl Purpose {
    fn tab(&self) -> bool {
        matches!(self, Self::FirstTab(_) | Self::NewTab)
    }

    /// The name of the workspace whose first tab it is for.
    fn first_tab(&self) -> Option<&SharedString> {
        match self {
            Self::FirstTab(name) => Some(name),
            _ => None,
        }
    }

    /// Whether Escape with nothing typed dismisses this draft.
    fn dismissable(&self) -> bool {
        matches!(self, Self::NewTab | Self::NewPane)
    }
}

pub(super) struct NewPane {
    pub(super) placement: Option<(super::navigation_origin::Origin, String)>,
    purpose: Purpose,
    agents: super::agent_status::LiveAgents,
    origin: Origin,
    /// The agent last chosen here, for the workspace to count as gone to
    /// once its attach is taken.
    chose_agent: Option<String>,
    pane: String,
    field: Entity<NameField>,
    query: String,
    query_lower: String,
    /// The group the prompt searches inside, if any.
    scope: Option<Scope>,
    /// The chosen row by identity, so refreshes that reorder or remove rows
    /// never move Enter onto another session.
    selected: Option<String>,
    /// Number keys resolve the last rendered list, never newly arrived numbering.
    presented: Vec<String>,
    /// The chosen row disappeared; nothing is chosen until the next move.
    disarmed: bool,
    /// Scroll the chosen row into view at the next frame.
    reveal: bool,
    sessions: Vec<String>,
    sessions_error: Option<String>,
    service_unavailable: bool,
    service_notice: Option<super::core_service::Notice>,
    loading: bool,
    team: Option<Team>,
    team_loading: bool,
    /// Agents' own browsers and running agent-browser sessions, each by the
    /// agent's or session's name with its row.
    browsers: Vec<(String, agent_groups::OwnRow)>,
    /// The signed-in browsers agents hold on this machine.
    held: Vec<super::held_browsers::Held>,
    /// Agents opened in this list, by name: its own folds, apart from the panel's.
    expanded: HashSet<String>,
    /// Swarms folded in this list, by [`agent_groups::swarm_key`]; a swarm is
    /// open once its agent opens.
    collapsed_swarms: HashSet<String>,
    /// The connections of this pane's profile, as the panel lists them.
    connections: Vec<peer_rows::Entry>,
    /// The profile's documents and sheets, newest first, and whether each
    /// is still being read.
    documents: Vec<Rc<Item>>,
    documents_loading: bool,
    sheets: Vec<Rc<Item>>,
    sheets_loading: bool,
    /// What the Documents and Sheets rows count, once each list is read.
    documents_count: Option<String>,
    sheets_count: Option<String>,
    visible: bool,
    scroll: ScrollHandle,
    session_source: Option<Sessions>,
    team_source: Option<Source>,
    documents_source: Option<Source>,
    /// Each agent's direction now, by agent name, once the plans are read.
    directions: std::collections::HashMap<String, String>,
    /// Where Open terminal starts, with its branch, as the terminal's row says.
    folder: Option<String>,
    /// The folder [`Self::folder`] is to be read for.
    folder_of: Option<String>,
    /// Reads the sheets while the chooser shows.
    _sheets: Option<Task<()>>,
    /// Reads the plans once each time the chooser shows.
    _plans: Option<Task<()>>,
    _updates: Task<()>,
    _input: Subscription,
}

impl EventEmitter<NewPaneEvent> for NewPane {}

impl NewPane {
    /// The chooser in a workspace without a profile, which has no agents.
    pub fn new(
        pane: String,
        socket: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with(
            pane,
            Origin::Standalone { socket },
            Default::default(),
            window,
            cx,
        )
    }

    /// The workspace owner must retain this connection when accepting events.
    pub fn new_bound(
        pane: String,
        connection: Connection,
        agents: super::agent_status::LiveAgents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Self> {
        if !agents.belongs_to(connection.identity()) {
            return None;
        }
        Some(Self::new_with(
            pane,
            Origin::Bound(connection),
            agents,
            window,
            cx,
        ))
    }

    pub fn connection(&self) -> Option<&Connection> {
        self.origin.connection()
    }

    /// The profile and agent to count as gone to once the attach of `name`
    /// is taken: only an agent chosen here, in a profile's workspace.
    pub(super) fn went_to(&self, name: &str) -> Option<(String, String)> {
        let agent = self.chose_agent.as_deref().filter(|agent| *agent == name)?;
        let profile = self.origin.connection()?.identity().profile_id.clone();
        Some((profile, agent.to_owned()))
    }

    fn new_with(
        pane: String,
        origin: Origin,
        agents: super::agent_status::LiveAgents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| NameField::bare_filter(window, cx).without_blank_caret());
        let input = cx.subscribe_in(&field, window, |chooser, _, event, _, cx| {
            match event {
                NameEvent::Changed(query) => {
                    chooser.query = query.clone();
                    chooser.query_lower = query.to_lowercase();
                    chooser.selected = None;
                    chooser.disarmed = false;
                    chooser.scroll.scroll_to_item(0);
                }
                NameEvent::Save => chooser.activate(cx),
                NameEvent::Cancel => {}
            }
            cx.notify();
        });
        let (wake, mut woken) = mpsc::unbounded::<()>();
        let session_wake = wake.clone();
        let (session_source, sessions_error) = match origin.sessions(move || {
            let _ = session_wake.unbounded_send(());
        }) {
            Ok(source) => (source, None),
            Err(_) => (None, Some("Session discovery is unavailable.".into())),
        };
        let documents_wake = wake.clone();
        let documents_source = origin
            .documents(SHELF_EVERY, move || {
                let _ = documents_wake.unbounded_send(());
            })
            .ok()
            .flatten();
        let team_source = origin
            .team(move || {
                let _ = wake.unbounded_send(());
            })
            .ok()
            .flatten();
        let updates = cx.spawn(async move |this, cx| {
            while woken.next().await.is_some() {
                if this.update(cx, |chooser, cx| chooser.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        let mut chooser = Self {
            placement: None,
            purpose: Purpose::default(),
            agents,
            pane,
            field,
            query: String::new(),
            query_lower: String::new(),
            scope: None,
            selected: None,
            presented: Vec::new(),
            disarmed: false,
            reveal: false,
            sessions: Vec::new(),
            sessions_error,
            service_unavailable: false,
            service_notice: None,
            loading: session_source.is_some(),
            team: None,
            team_loading: team_source.is_some(),
            browsers: Vec::new(),
            held: Vec::new(),
            expanded: HashSet::new(),
            collapsed_swarms: HashSet::new(),
            connections: Vec::new(),
            documents: Vec::new(),
            documents_loading: documents_source.is_some(),
            sheets: Vec::new(),
            sheets_loading: origin.has_provider(),
            documents_count: None,
            sheets_count: None,
            visible: true,
            origin,
            chose_agent: None,
            scroll: ScrollHandle::new(),
            session_source,
            team_source,
            documents_source,
            directions: Default::default(),
            folder: None,
            folder_of: None,
            _sheets: None,
            _plans: None,
            _updates: updates,
            _input: input,
        };
        chooser.watch_sheets(cx);
        chooser.read_plans(cx);
        chooser
    }

    /// Read each agent's direction now, for the agents' rows, and every
    /// [`SHELF_EVERY`] after until the chooser is hidden.
    fn read_plans(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.origin.connection().cloned() else {
            return;
        };
        self._plans = Some(cx.spawn(async move |this, cx| {
            loop {
                let source = connection.clone();
                let read =
                    super::profile_reads::read(cx.background_executor(), &connection, move || {
                        agent_interface_roster::views::content::agent_plans(&source, &|| true)
                    })
                    .await;
                // A read that failed keeps what was read before.
                let updated = this.update(cx, |chooser, cx| {
                    if let Ok(Ok(fleet)) = read
                        && chooser.visible
                        && keep(&mut chooser.directions, directions_now(&fleet))
                    {
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
                cx.background_executor().timer(SHELF_EVERY).await;
            }
        }));
    }

    /// Where Open terminal starts: `cwd`, shown on the terminal's row once
    /// its line is read by [`Self::set_folder`]. A line shown for another
    /// folder goes at once.
    pub fn ask_folder(&mut self, cwd: String) {
        if self.folder_of.as_deref() != Some(cwd.as_str()) {
            self.folder = None;
        }
        self.folder_of = Some(cwd);
    }

    /// Show `line` on the terminal's row, read for `cwd`; a line read for a
    /// folder asked before the latest is dropped.
    pub fn set_folder(&mut self, cwd: &str, line: String) {
        if self.folder_of.as_deref() == Some(cwd) {
            self.folder = Some(line);
        }
    }

    /// Read the profile's sheets now and every [`SHELF_EVERY`] after, until
    /// the chooser is hidden. Reading them is no read of the pane's own.
    fn watch_sheets(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.origin.connection().cloned() else {
            return;
        };
        self._sheets = Some(cx.spawn(async move |this, cx| {
            loop {
                let client = sheets::Client::bound(connection.clone());
                let read =
                    super::profile_reads::read(cx.background_executor(), &connection, move || {
                        client.list_all()
                    })
                    .await
                    .unwrap_or(Err(sheets::Error::Unavailable));
                if this
                    .update(cx, |chooser, cx| chooser.take_sheets(read, cx))
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(SHELF_EVERY).await;
            }
        }));
    }

    /// A sheets read: one that failed keeps what was read before.
    fn take_sheets(
        &mut self,
        read: Result<Vec<sheets::Record>, sheets::Error>,
        cx: &mut Context<Self>,
    ) {
        if !self.visible {
            return;
        }
        let mut changed = keep(&mut self.sheets_loading, false);
        if let Ok(records) = read {
            let count = counted(records.len(), false, ("sheet", "sheets"));
            changed |= keep(&mut self.sheets, sheet_items(records))
                | keep(&mut self.sheets_count, Some(count));
        }
        if changed {
            cx.notify();
        }
    }

    pub fn set_purpose(&mut self, purpose: Purpose, cx: &mut Context<Self>) {
        if self.purpose != purpose {
            self.purpose = purpose;
            cx.notify();
        }
    }

    pub(super) fn shows_service_line(&self) -> bool {
        self.visible && self.service_unavailable && self.scope.is_none()
    }

    pub(super) fn set_service_notice(
        &mut self,
        mut notice: Option<super::core_service::Notice>,
        panel: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(notice) = &mut notice {
            notice.under_agents = panel;
            if !panel && notice.selected.is_some() {
                self.scroll.scroll_to_bottom();
            }
        }
        if keep(&mut self.service_notice, notice) {
            cx.notify();
        }
    }

    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        if self.shows_service_line() {
            cx.emit(NewPaneEvent::ServiceLine);
        }
        self.visible = visible;
        if let Some(source) = &self.session_source {
            source.set_active(visible);
        }
        if let Some(source) = &self.team_source {
            source.set_active(visible);
        }
        if let Some(source) = &self.documents_source {
            source.set_active(visible);
        }
        self.sessions.clear();
        if self.session_source.is_some() {
            self.sessions_error = None;
            self.service_unavailable = false;
        }
        self.team = None;
        self.documents.clear();
        self.sheets.clear();
        self.documents_count = None;
        self.sheets_count = None;
        self.loading = self.session_source.is_some();
        self.team_loading = self.team_source.is_some();
        self.documents_loading = self.documents_source.is_some();
        self.sheets_loading = self.origin.has_provider();
        self._sheets = None;
        self._plans = None;
        self.directions.clear();
        if visible {
            self.watch_sheets(cx);
            self.read_plans(cx);
        }
        // Hidden, it is not drawn; shown again, it draws afresh.
        if visible {
            cx.notify();
        }
    }

    /// Agents' own browsers and the running agent-browser sessions, by name
    /// with their rows, and the signed-in browsers agents hold on this
    /// machine.
    pub fn set_browsers(
        &mut self,
        browsers: Vec<(String, agent_groups::OwnRow)>,
        held: Vec<super::held_browsers::Held>,
        cx: &mut Context<Self>,
    ) {
        if self.browsers != browsers || self.held != held {
            self.browsers = browsers;
            self.held = held;
            cx.notify();
        }
    }

    /// The connections of this pane's profile.
    pub fn set_connections(&mut self, connections: Vec<peer_rows::Entry>, cx: &mut Context<Self>) {
        if self.connections != connections {
            self.connections = connections;
            cx.notify();
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        // A read that changes nothing drawn does not redraw the window.
        let mut changed = false;
        if let Some(observation) = self.session_source.as_ref().and_then(Sessions::take_update) {
            let unavailable = observation.profile_error
                == Some(agent_interface_roster::profiles::Error::Unavailable);
            if keep(&mut self.service_unavailable, unavailable) && self.scope.is_none() {
                cx.emit(NewPaneEvent::ServiceLine);
            }
            changed |= keep(&mut self.sessions, observation.sessions)
                | keep(&mut self.sessions_error, observation.error)
                | keep(&mut self.loading, false);
        }
        if let Some((_, update)) = self.team_source.as_ref().and_then(Source::take_update) {
            changed |=
                keep(&mut self.team_loading, false) | keep(&mut self.team, drawn_team(update));
        }
        // A documents read that failed keeps what was read before.
        if let Some((_, update)) = self.documents_source.as_ref().and_then(Source::take_update) {
            changed |= keep(&mut self.documents_loading, false);
            if let Ok(Data::Reports(page)) = update {
                // A list longer than one read holds says so.
                let more = page.next.is_some();
                let documents = document_items(page);
                let count = counted(documents.len(), more, ("document", "documents"));
                changed |= keep(&mut self.documents, documents)
                    | keep(&mut self.documents_count, Some(count));
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Build separate indexes for all team names (to exclude from "other tmux
    /// sessions") and the first listed member per name (preserving served order).
    fn index_team_members(
        &self,
    ) -> (
        HashSet<&str>,
        std::collections::HashMap<&str, &Member>,
        Vec<&Member>,
    ) {
        let members = self
            .team
            .as_ref()
            .map_or(&[][..], |team| team.members.as_slice());
        index_members(
            members,
            &self.sessions,
            &self.searched_offline(),
            &self.origin,
        )
    }

    /// The offline agents that are listed too, without a session here: all of
    /// them once something is typed, else none.
    fn searched_offline(&self) -> Vec<String> {
        if self.query_lower.is_empty() {
            return Vec::new();
        }
        self.agents.offline().unwrap_or_default()
    }

    /// The agents tree in groups, one for each top-level agent with what
    /// shows under it, and how well each answers the prompt: the best of
    /// its rows. Without text, every agent as folded.
    fn agent_groups(&self) -> Vec<(u8, Vec<Row>)> {
        let (_, listed_first, listed_order) = self.index_team_members();
        let entries: Vec<(String, AgentState)> = listed_order
            .iter()
            .map(|member| (member.name.clone(), self.agents.get(&member.name).state))
            .collect();
        let mut browsers_by_agent: std::collections::HashMap<&str, Vec<&agent_groups::OwnRow>> =
            std::collections::HashMap::with_capacity(self.browsers.len());
        for (agent, row) in &self.browsers {
            browsers_by_agent
                .entry(agent.as_str())
                .or_default()
                .push(row);
        }
        let local = |name: &str| {
            listed_first
                .get(name)
                .is_some_and(|member| self.origin.remote_profile(member).is_none())
        };
        let local_machine = self.agents.local_machine_id();
        // This list and the roster the runs go by are read apart: one of them can
        // already have another agent under the name.
        let runs_are_its = |name: &str| {
            let listed = listed_first
                .get(name)
                .and_then(|member| member.registration_id.as_deref());
            let live = self.agents.registration_id(name);
            listed.is_none_or(|listed| live.is_none_or(|live| live == listed))
        };
        let (machines, machines_read) = self.agents.machines();
        let rank = |row: &agent_groups::Row| {
            tree_score(
                row,
                |name| listed_first.get(name).copied(),
                &self.query_lower,
            )
        };
        let matches = |row: &agent_groups::Row| rank(row).is_some();
        let tree = agent_rows(
            &entries,
            &self.agents.swarms(),
            |name| agent_groups::Started {
                reviews: self
                    .agents
                    .activity(name)
                    // A missed run-list read can outlive the registration.
                    .filter(|_| self.agents.registered(name) == Some(true) && runs_are_its(name))
                    .map(|activity| activity.reviews.clone())
                    .unwrap_or_default(),
                // The chooser opens an agent's browsers, not one of their pages.
                browsers: if local(name) {
                    browsers_by_agent
                        .get(name)
                        .into_iter()
                        .flatten()
                        .copied()
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                },
                held: self
                    .held
                    .iter()
                    .filter(|held| held.agent == name && local(name))
                    .map(|held| agent_groups::HeldRow {
                        label: held.name.clone(),
                        hold: (held.id.clone(), held.since.clone()),
                        page: None,
                        elsewhere: held.elsewhere.clone(),
                        handover: None,
                    })
                    .collect(),
            },
            |name| {
                agent_groups::machine_tag(
                    local_machine.as_deref(),
                    &machines,
                    machines_read,
                    listed_first.get(name)?.machine.as_ref(),
                )
            },
            (&self.expanded, &self.collapsed_swarms),
            (!self.query_lower.is_empty())
                .then_some(&matches as &dyn Fn(&agent_groups::Row) -> bool),
        );
        let mut groups: Vec<(u8, Vec<Row>)> = Vec::new();
        for row in tree {
            let score = rank(&row).unwrap_or(u8::MAX);
            let top = row.depth() == 0;
            let choosable = choosable(&row);
            let whose = match &row {
                // Run rows come from the live roster. A move must disarm
                // the selected row even before the next team poll.
                agent_groups::Row::Review { agent, .. } => {
                    let machine = self.agents.machine(agent);
                    Whose {
                        machine: machine.map(|machine| machine.id).unwrap_or_default(),
                        registration: None,
                    }
                }
                agent_groups::Row::Agent { name, .. } | agent_groups::Row::Member { name, .. } => {
                    let member = listed_first.get(name.as_str());
                    let machine = member.and_then(|member| member.machine.as_ref());
                    Whose {
                        machine: machine
                            .map(|machine| machine.id.clone())
                            .unwrap_or_default(),
                        registration: member.and_then(|member| member.registration_id.clone()),
                    }
                }
                _ => Whose::default(),
            };
            let row = Row::Tree(Box::new(row), choosable, whose);
            match groups.last_mut() {
                Some((best, rows)) if !top => {
                    *best = (*best).min(score);
                    rows.push(row);
                }
                _ => groups.push((score, vec![row])),
            }
        }
        groups
    }

    /// The tmux sessions that are no agent's and answer the prompt, best first.
    fn other_sessions(&self) -> Vec<(u8, Row)> {
        let (team_names, ..) = self.index_team_members();
        let mut found: Vec<(u8, Row)> = self
            .sessions
            .iter()
            .filter(|name| !team_names.contains(name.as_str()))
            .filter_map(|name| {
                Some((
                    score(name, &["tmux sessions"], &self.query_lower)?,
                    Row::Session(name.clone()),
                ))
            })
            .collect();
        found.sort_by_key(|(score, _)| *score);
        found
    }

    fn sessions_heading(&self) -> &'static str {
        if self.team.is_some() {
            "OTHER TMUX SESSIONS"
        } else {
            "TMUX SESSIONS"
        }
    }

    /// The list: the first screen, a search of everything, or a group.
    fn rows(&self) -> Vec<Row> {
        match self.scope {
            Some(Scope::Documents) => shelf_rows(
                Scope::Documents,
                &self.documents,
                &self.query_lower,
                self.documents_loading,
            ),
            Some(Scope::Sheets) => shelf_rows(
                Scope::Sheets,
                &self.sheets,
                &self.query_lower,
                self.sheets_loading,
            ),
            None if self.query_lower.is_empty() => self.first_rows(),
            None => self.found_rows(),
        }
    }

    /// Without text: a terminal first, so Enter alone opens one; then
    /// documents and sheets, then the agents that need you or work. Without
    /// a profile, the tmux sessions.
    fn first_rows(&self) -> Vec<Row> {
        let mut rows = vec![Row::Heading("OPEN", String::new()), Row::Terminal];
        if !self.origin.has_provider() {
            let sessions = self.other_sessions();
            if !sessions.is_empty() {
                rows.push(Row::Heading(self.sessions_heading(), String::new()));
                rows.extend(sessions.into_iter().map(|(_, row)| row));
            }
            return rows;
        }
        rows.push(Row::Heading("VIEWS", String::new()));
        rows.extend(
            [
                Section::Documents,
                Section::Sheets,
                Section::Code,
                Section::Videos,
            ]
            .map(|section| Row::Section(section_index(section))),
        );
        let recent = self
            .origin
            .connection()
            .map(|connection| super::recent_agents::of(&connection.identity().profile_id))
            .unwrap_or_default();
        let agents = first_agents(self.agent_groups(), &recent);
        if !agents.is_empty() {
            rows.push(Row::Heading("AGENTS", String::new()));
            rows.extend(agents);
        }
        // Last in the cycle so Up from the terminal reaches the button
        // above the prompt, and Enter alone still opens the terminal.
        if self.purpose.first_tab().is_some() && self.agents.none_registered() {
            rows.push(Row::StartOrchestrator);
        }
        rows
    }

    /// Text searches everything at once: a group for each kind that holds
    /// an answer, the group with the best answer first.
    fn found_rows(&self) -> Vec<Row> {
        let query = &self.query_lower;
        let bound = self.origin.has_provider();
        let mut groups: Vec<Group> = Vec::new();
        group(
            &mut groups,
            "TERMINAL",
            fixed_score(&Row::Terminal, query)
                .map(|score| (score, Row::Terminal))
                .into_iter()
                .collect(),
            GROUP_ROWS,
        );
        if bound {
            group(&mut groups, "VIEWS", found_views(query), GROUP_ROWS);
            group(
                &mut groups,
                "DOCUMENTS",
                found_items(&self.documents, query),
                GROUP_ROWS,
            );
            group(
                &mut groups,
                "SHEETS",
                found_items(&self.sheets, query),
                GROUP_ROWS,
            );
        }
        let agents = self.agent_groups();
        let found = agents.len();
        let agents = found_agents(agents, query);
        // The first one shown places the group, and an offline one may answer
        // better: Enter would then open one that runs and answers worse.
        if let Some((first, _)) = agents.first() {
            let (first, note) = (*first, capped(agents.len(), found));
            let rows = agents.into_iter().flat_map(|(_, rows)| rows).collect();
            groups.push((first, "AGENTS", note, rows));
        }
        if bound {
            group(
                &mut groups,
                "CONNECTIONS",
                connection_rows(&self.connections, query),
                GROUP_ROWS,
            );
        }
        // The last group, so it lists every session that answers.
        group(
            &mut groups,
            self.sessions_heading(),
            self.other_sessions(),
            usize::MAX,
        );
        grouped(groups)
    }

    fn selectable(row: &Row) -> bool {
        !matches!(row, Row::Heading(..) | Row::Tree(_, false, _))
    }

    /// Whether number keys reach the row: top-level rows, the terminal first.
    fn numbered(row: &Row) -> bool {
        Self::selectable(row)
            && !matches!(row, Row::Everything | Row::StartOrchestrator)
            && !matches!(row, Row::Tree(row, ..) if row.depth() > 0)
    }

    /// The group Tab searches inside from this row.
    fn inside(row: &Row) -> Option<Scope> {
        match row {
            Row::Section(index) => match SECTIONS[*index].section {
                Section::Documents => Some(Scope::Documents),
                Section::Sheets => Some(Scope::Sheets),
                _ => None,
            },
            _ => None,
        }
    }

    /// The listed team member of this name.
    fn member(&self, name: &str) -> Option<&Member> {
        self.team
            .iter()
            .flat_map(|team| team.members.iter())
            .find(|member| member.name == name && self.listed(member))
    }

    /// The profile a listed member's remote terminal opens on, when it is
    /// on another machine of the profile.
    fn remote(&self, name: &str) -> Option<String> {
        self.origin.remote_profile(self.member(name)?)
    }

    /// Whether a team member is listed, as [`index_members`] has it: it has a
    /// session here, it is opened from another machine of the profile, or it is
    /// offline and something is typed.
    fn listed(&self, member: &Member) -> bool {
        self.origin.remote_profile(member).is_some()
            || self.sessions.contains(&member.name)
            || self.searched_offline().contains(&member.name)
    }

    /// → or ← on the selected row.
    fn fold(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(selected) = self.selected.clone() else {
            return;
        };
        let step = step(&self.rows(), &selected, open);
        let select = matches!(step, Step::Select(_));
        if !apply(
            step,
            &mut self.expanded,
            &mut self.collapsed_swarms,
            &mut self.selected,
        ) {
            return;
        }
        if select {
            self.disarmed = false;
            self.reveal = true;
        }
        cx.notify();
    }

    fn choices(&self) -> Vec<Row> {
        self.rows().into_iter().filter(Self::selectable).collect()
    }

    /// What the reads still out mean for the selection now.
    fn pending(&self) -> Pending {
        pending(
            self.scope,
            !self.query_lower.is_empty(),
            Unread {
                sessions: self.loading,
                team: self.team_loading,
                roster: self.origin.has_provider() && !self.agents.observed(),
                documents: self.documents_loading,
                sheets: self.sheets_loading,
            },
        )
    }

    /// Bring the selection in line with `rows`, keyed as `keys`: keep it,
    /// drop it once its row is gone, or choose the first row once nothing
    /// better can arrive. What the reads still out mean for it.
    fn reconcile(&mut self, rows: &[Row], keys: &[String]) -> Pending {
        let pending = self.pending();
        // A row kept above another to show its place is not an answer.
        let own_flags: Vec<bool> = if self.query_lower.is_empty() {
            vec![true; rows.len()]
        } else {
            let (_, listed_first, _) = self.index_team_members();
            rows.iter()
                .map(|row| match row {
                    Row::Tree(line, ..) => tree_score(
                        line,
                        |name| listed_first.get(name).copied(),
                        &self.query_lower,
                    )
                    .is_some(),
                    _ => true,
                })
                .collect()
        };
        let (scope, query) = (self.scope, &self.query_lower);
        reconcile_selection_keyed(
            rows,
            keys,
            &mut self.selected,
            &mut self.disarmed,
            pending,
            |idx, _| own_flags[idx],
            |row| settled(row, scope, query),
        );
        pending
    }

    /// The rows that can be chosen, with the first chosen as the next frame
    /// would choose it, so a key pressed before that frame acts on it.
    fn current_choices(&mut self) -> Vec<Row> {
        let rows = self.rows();
        if self.selected.is_none() && !self.disarmed {
            let keys: Vec<String> = rows.iter().map(row_key).collect();
            self.reconcile(&rows, &keys);
        }
        rows.into_iter().filter(Self::selectable).collect()
    }

    fn selected_index(&self, choices: &[Row]) -> Option<usize> {
        let selected = self.selected.as_deref()?;
        choices.iter().position(|row| row_key(row) == selected)
    }

    /// Move the selection by `offset` choices, round the ends, and scroll it
    /// into view.
    pub fn move_by(&mut self, offset: isize, cx: &mut Context<Self>) {
        let choices = self.current_choices();
        if choices.is_empty() {
            return;
        }
        // Past either end it comes round to the other.
        let next = match self.selected_index(&choices) {
            Some(at) => (at as isize + offset).rem_euclid(choices.len() as isize) as usize,
            None => 0,
        };
        self.selected = Some(row_key(&choices[next]));
        self.disarmed = false;
        self.reveal = !matches!(choices[next], Row::StartOrchestrator);
        cx.notify();
    }

    /// Empty the prompt, with the first row chosen again.
    fn clear(&mut self, cx: &mut Context<Self>) {
        self.query.clear();
        self.query_lower.clear();
        self.field.update(cx, |field, cx| field.clear(cx));
        self.restart(cx);
    }

    /// Choose the first row of a list that just changed, at its top.
    fn restart(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.disarmed = false;
        // The numbers drawn were another list's.
        self.presented.clear();
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    /// Search inside `scope`: a text typed for everything means nothing there.
    fn enter(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if self.shows_service_line() {
            cx.emit(NewPaneEvent::ServiceLine);
        }
        self.scope = Some(scope);
        self.clear(cx);
    }

    /// Back to everything, searching it for the text when `keep`.
    fn leave(&mut self, keep: bool, cx: &mut Context<Self>) {
        self.scope = None;
        if self.shows_service_line() {
            cx.emit(NewPaneEvent::ServiceLine);
        }
        if keep {
            self.restart(cx);
        } else {
            self.clear(cx);
        }
    }

    /// Tab: search inside the selected row's group, if it is one.
    fn look_inside(&mut self, cx: &mut Context<Self>) {
        let choices = self.current_choices();
        if let Some(scope) = self
            .selected_index(&choices)
            .and_then(|at| Self::inside(&choices[at]))
        {
            self.enter(scope, cx);
        }
    }

    /// Choose the selected row.
    pub fn activate(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
        let mut choices = self.current_choices();
        if let Some(at) = self.selected_index(&choices) {
            let row = choices.swap_remove(at);
            self.choose(row, cx);
        }
    }

    /// Choose the numbered row, 1 to 9: the first screen's rows have numbers.
    pub fn choose_number(&mut self, number: usize, cx: &mut Context<Self>) {
        if self.scope.is_some() || !self.query.is_empty() {
            return;
        }
        self.refresh(cx);
        if let Some(row) = numbered_row(&self.presented, number, self.choices()) {
            self.choose(row, cx);
        }
    }

    /// Whether its prompt has the keys.
    pub(super) fn has_keys(&self, window: &Window, cx: &gpui::App) -> bool {
        self.field.read(cx).focus.is_focused(window)
    }

    #[cfg(test)]
    pub(super) fn focus_search_for_test(&self, window: &mut Window, cx: &mut gpui::App) {
        let focus = self.field.read(cx).focus.clone();
        window.focus(&focus, cx);
    }

    /// The signed-in browsers it can list, by ID.
    #[cfg(test)]
    pub(super) fn held_ids(&self) -> Vec<&str> {
        self.held.iter().map(|held| held.id.as_str()).collect()
    }

    #[cfg(test)]
    pub(super) fn offers_agent(&self, name: &str) -> bool {
        self.choices().into_iter().any(|row| {
            matches!(
                row,
                Row::Tree(entry, true, _)
                    if matches!(entry.as_ref(), agent_groups::Row::Agent { name: n, .. } if n == name)
            )
        })
    }

    #[cfg(test)]
    pub(super) fn offers_swarm(&self, name: &str) -> bool {
        self.choices().into_iter().any(|row| {
            matches!(
                row,
                Row::Tree(entry, true, _)
                    if matches!(entry.as_ref(), agent_groups::Row::Swarm { name: n, .. } if n == name)
            )
        })
    }

    fn choose(&mut self, row: Row, cx: &mut Context<Self>) {
        match row {
            Row::Heading(..) | Row::Tree(_, false, _) => {}
            Row::StartOrchestrator => cx.emit(NewPaneEvent::StartOrchestrator),
            Row::Tree(row, true, whose) => match *row {
                agent_groups::Row::Agent { name, .. } | agent_groups::Row::Member { name, .. } => {
                    // Counted as gone to only once the workspace takes the
                    // attach: see `chose_agent`.
                    self.chose_agent = Some(name.clone());
                    match self.remote(&name) {
                        Some(remote) => {
                            cx.emit(NewPaneEvent::Remote(name, remote, whose.registration))
                        }
                        None => cx.emit(NewPaneEvent::Attach(name)),
                    }
                }
                // The hold the row listed, which may have ended, or be
                // another's, by the time the pane is ready for it.
                agent_groups::Row::Browser {
                    browser: agent_groups::BrowserOf::Held(id, since),
                    ..
                } => cx.emit(NewPaneEvent::HeldBrowser(id, since)),
                agent_groups::Row::Browser {
                    agent,
                    browser: agent_groups::BrowserOf::Own(kind),
                    ..
                } => cx.emit(NewPaneEvent::Browser(kind, agent)),
                agent_groups::Row::Swarm {
                    initiator,
                    name,
                    members,
                    ..
                } => cx.emit(NewPaneEvent::Swarm {
                    initiator,
                    name,
                    members,
                }),
                agent_groups::Row::Review { agent, review, .. } => {
                    let host = self.agents.machine(&agent);
                    if let Some(view) = review.view
                        && let Some(connection) = self.origin.connection()
                        && host.as_ref().map_or("", |m| m.id.as_str()) == whose.machine
                    {
                        match host.and_then(|m| m.remote_profile(connection.identity())) {
                            Some(profile) => cx.emit(NewPaneEvent::Remote(view, profile, None)),
                            None => cx.emit(NewPaneEvent::Attach(view)),
                        }
                    }
                }
            },
            Row::Connection(selection) => cx.emit(NewPaneEvent::Connections(selection)),
            Row::Session(name) => cx.emit(NewPaneEvent::Attach(name)),
            Row::Terminal => cx.emit(NewPaneEvent::OpenTerminal),
            Row::Everything => self.leave(true, cx),
            Row::Section(index) => cx.emit(NewPaneEvent::OpenSection(SECTIONS[index].section)),
            Row::Item(item) => cx.emit(NewPaneEvent::OpenLink(item.link())),
            Row::Whole(shelf) => cx.emit(NewPaneEvent::OpenSection(shelf.shelf().2)),
        }
    }

    pub fn pane(&self) -> &str {
        &self.pane
    }

    #[cfg(test)]
    pub(super) fn is_visible(&self) -> bool {
        self.visible
    }

    #[cfg(test)]
    pub(super) fn query_for_test(&self) -> &str {
        &self.query
    }
}

impl Drop for NewPane {
    fn drop(&mut self) {
        // Each worker may be inside a bounded read; never wait on the UI thread.
        let sources = (
            self.session_source.take(),
            self.team_source.take(),
            self.documents_source.take(),
        );
        std::thread::spawn(move || drop(sources));
    }
}

impl NewPane {
    /// Handle a chooser key; returns whether it was one. The window also sends
    /// these while navigation has focus and this pane is selected. Number
    /// keys choose a row of the first screen; once the prompt holds text or
    /// searches a group they are text.
    pub fn key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let key = &event.keystroke;
        if key.key == "enter" && super::held::is_held(event) {
            return true;
        }
        let m = &key.modifiers;
        if opens_terminal(key) {
            cx.emit(NewPaneEvent::OpenTerminal);
            return true;
        }
        if m.modified() {
            return false;
        }
        if let Some(open) = folding(self.scope, &self.query, &key.key) {
            self.fold(open, cx);
            return true;
        }
        let empty = self.query.is_empty();
        match key.key.as_str() {
            "up" => self.move_by(-1, cx),
            "down" => self.move_by(1, cx),
            "tab" => self.look_inside(cx),
            "enter" => self.activate(cx),
            "escape" if !empty => self.clear(cx),
            "escape" | "backspace" if empty && self.scope.is_some() => self.leave(false, cx),
            "escape" if empty && self.purpose.dismissable() => cx.emit(NewPaneEvent::Dismiss),
            digit if empty && self.scope.is_none() && digit.len() == 1 => {
                match digit.parse::<usize>() {
                    Ok(number) if number > 0 => self.choose_number(number, cx),
                    _ => return false,
                }
            }
            _ => return false,
        }
        true
    }

    /// Type to search: a printable key that reached the chooser while the
    /// navigation holds the keyboard moves it to the prompt with that
    /// character, so the prompt never looks focused yet ignores letters.
    pub fn type_into(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = &key.modifiers;
        if m.control || m.alt || m.platform || m.function {
            return false;
        }
        let Some(text) = key
            .key_char
            .as_deref()
            .filter(|text| !text.is_empty() && !text.chars().any(char::is_control))
        else {
            return false;
        };
        let query = format!("{}{text}", self.query);
        let focus = self.field.read(cx).focus.clone();
        window.focus(&focus, cx);
        self.field
            .update(cx, |field, cx| field.set_value(&query, cx));
        true
    }
}

/// Whether `key` is Command-Enter, Control-Enter off macOS, as the
/// terminal's row says: with no other modifier, so Shift with it stays
/// another shortcut's.
fn opens_terminal(key: &gpui::Keystroke) -> bool {
    let m = &key.modifiers;
    let (command, other) = if cfg!(target_os = "macos") {
        (m.platform, m.control)
    } else {
        (m.control, m.platform)
    };
    key.key == "enter" && command && !other && !m.alt && !m.shift
}
