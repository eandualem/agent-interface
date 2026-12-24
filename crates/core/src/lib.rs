//! Workspace, tab and split models, independent of storage and rendering.

#![forbid(unsafe_code)]

mod actions;
mod choices;
pub mod merge;
mod navigation;

pub use actions::{AttachmentTarget, NameEdit, RenameOutcome};
pub use choices::SessionChoices;

/// The version of the Terms of Service and Privacy Policy in force, as the
/// website shows it. Changing it asks everyone to accept again at their next
/// start.
pub const TERMS_VERSION: &str = "2026-11-30";

/// An arrangement loaded from a library. Navigation values seed a new window;
/// each window subsequently owns its selection and focus.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// Workspaces in saved order.
    pub workspaces: Vec<Workspace>,
    /// Initially selected workspace identity.
    pub selected: String,
    /// Whether the optional roster is shown.
    pub show_agents: bool,
    /// Whether the panel shows the profile's connections.
    pub show_connections: bool,
}

/// A named group of tabs; it may be empty.
#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    /// Stable 12-character hexadecimal identity.
    pub id: String,
    /// User-assigned name.
    pub name: String,
    /// Optional one- or two-character icon.
    pub icon: Option<String>,
    /// Optional named native icon, which takes precedence over `icon`.
    pub symbol: Option<String>,
    /// Optional stable provider profile ID. None is a workspace without a profile:
    /// terminals only, no Agent Interface Core.
    /// This is a lookup key, never an authenticated connection or credential.
    pub profile_id: Option<String>,
    /// Tabs in saved order.
    pub tabs: Vec<Tab>,
    /// Initially selected tab, or the empty string for an empty workspace.
    pub selected: String,
}

impl Workspace {
    /// Connections panes across all saved tabs in this workspace.
    pub fn connections_panes(&self) -> impl Iterator<Item = (&Tab, &Leaf)> {
        self.tabs
            .iter()
            .flat_map(|tab| tab.connections_panes().map(move |leaf| (tab, leaf)))
    }
}

/// A named split tree.
#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    /// Stable identity.
    pub id: String,
    /// User-assigned name, independent of attached session names.
    pub name: String,
    /// Split arrangement.
    pub tree: Node,
    /// Initially focused leaf identity.
    pub focus: String,
    /// Show only this tab's selected pane in the current window.
    pub expanded: bool,
    /// Kept first in its workspace's list and never closed by Close Tab.
    pub pinned: bool,
}

impl Tab {
    /// Leaves containing this workspace's profile connections view.
    pub(crate) fn connections_panes(&self) -> impl Iterator<Item = &Leaf> {
        self.tree.leaves().into_iter().filter(|leaf| {
            leaf.view
                .as_ref()
                .is_some_and(|view| view.kind == ViewKind::Connections)
        })
    }
}

/// One terminal area or a split between two areas.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    /// An ordinary shell, attachment or empty chooser.
    Leaf(Leaf),
    /// A split with a stable identity of its own.
    Split {
        /// Stable identity.
        id: String,
        /// Position of the second child relative to the first.
        direction: Direction,
        /// Fraction assigned to the first child, from 0.01 through 0.99.
        ratio: f64,
        /// First child in navigation order.
        first: Box<Node>,
        /// Second child in navigation order.
        second: Box<Node>,
    },
}

/// Split orientation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Second child to the right.
    Right,
    /// Second child below.
    Below,
}

/// A stable terminal area. An attachment does not replace its ordinary shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Leaf {
    /// Stable identity, also used by the ordinary shell session.
    pub id: String,
    /// An existing session, or no attachment for an ordinary shell/chooser.
    pub attachment: Option<Attachment>,
    /// Saved absolute working directory, when present.
    pub cwd: Option<String>,
    /// Show the new-pane chooser instead of an ordinary shell.
    pub empty: bool,
    /// Show an Agent Interface Core view instead of a terminal.
    pub view: Option<View>,
}

impl Leaf {
    /// Whether this area shows a terminal: neither the new-pane chooser nor a view.
    pub fn runs_terminal(&self) -> bool {
        !self.empty && self.view.is_none()
    }
}

/// Information shown in a pane in place of a terminal. It starts no process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// What the pane shows.
    pub kind: ViewKind,
    /// The agent an agent view describes; none for every other kind.
    pub agent: Option<String>,
    /// The section an agent view opens on; none for every other kind.
    pub section: Option<AgentSection>,
    /// Durable registration captured for a profile-bound agent view.
    pub registration_id: Option<String>,
    /// The feed a Workspace pane was left on (`Documents`, `Sheets` or `Code`);
    /// none for every other kind (and for quick views).
    pub feed: Option<Feed>,
}

impl View {
    /// A view that describes no agent.
    pub fn of(kind: ViewKind) -> Self {
        Self {
            kind,
            agent: None,
            section: None,
            registration_id: None,
            feed: None,
        }
    }

    /// One agent's view, opening on `section`.
    pub fn agent(name: String, section: Option<AgentSection>) -> Self {
        Self {
            kind: ViewKind::Agent,
            agent: Some(name),
            section,
            registration_id: None,
            feed: None,
        }
    }

    /// Whether `other` is this view, whichever feed it shows.
    pub fn is_same(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.agent == other.agent
            && self.section == other.section
            && self.registration_id == other.registration_id
    }

    /// Whether two panes hold the same view, or both none, whichever feed
    /// each shows.
    pub(crate) fn same_or_none(a: Option<&Self>, b: Option<&Self>) -> bool {
        match (a, b) {
            (Some(a), Some(b)) => a.is_same(b),
            (a, b) => a.is_none() && b.is_none(),
        }
    }

    /// Whether a pane may show it: an agent's card, Connections, or the
    /// documents, sheets, code or videos. Every other view is a quick view of the
    /// status row alone.
    pub fn opens_in_pane(&self) -> bool {
        match self.kind {
            ViewKind::Agent | ViewKind::Connections => true,
            ViewKind::Reports => self.feed.is_some_and(Feed::opens_in_pane),
            _ => false,
        }
    }

    /// Whether the agent and section fit the kind: only an agent view names an
    /// agent, and it alone may open on a section; only a Workspace view has a
    /// feed.
    pub fn is_valid(&self) -> bool {
        let agent = self.kind == ViewKind::Agent;
        agent == self.agent.is_some()
            && (agent || self.section.is_none())
            && (self.kind == ViewKind::Reports || self.feed.is_none())
            && self.registration_id.as_ref().is_none_or(|id| {
                agent
                    && id.len() == 32
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
    }
}

/// The Core views the app renders: Agent, Connections and Reports
/// (Documents/Sheets/Code) open in panes; the rest open only as status-row
/// quick views.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewKind {
    /// Agents by folder, tag, swarm or machine, with their states.
    Team,
    /// Token usage by agent.
    Usage,
    /// Recent deliveries and inbound events.
    Activity,
    /// Every skill an agent can load, by where it lives, team-wide.
    Skills,
    /// One agent: its state, connections, skills, policies and usage.
    Agent,
    /// The layers a brief is built from, team-wide.
    Policies,
    /// Waiting on You, Responses, Plans, Interactions and Reviews as quick views;
    /// Documents, Sheets, Code and Videos as a pane too.
    Reports,
    /// Conversations with other Core profiles.
    Connections,
    /// What each agent and browser may reach.
    Access,
}

impl ViewKind {
    /// Every kind, for reading a saved name.
    const ALL: [Self; 9] = [
        Self::Skills,
        Self::Policies,
        Self::Team,
        Self::Usage,
        Self::Activity,
        Self::Agent,
        Self::Reports,
        Self::Connections,
        Self::Access,
    ];

    /// The saved name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Team => "team",
            Self::Usage => "usage",
            Self::Activity => "activity",
            Self::Skills => "skills",
            Self::Agent => "agent",
            Self::Policies => "policies",
            Self::Reports => "reports",
            Self::Connections => "connections",
            Self::Access => "access",
        }
    }

    /// The kind with this saved name.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }
}

/// The feeds of the Reports view family: Documents, Sheets, Code and Videos open
/// in panes; Waiting, Responses, Plans, Interactions and Reviews open only as
/// status-row quick views.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feed {
    /// Decisions waiting for the person's answer.
    Waiting,
    /// Answers to questions asked of an agent.
    Responses,
    /// Where each agent is heading.
    Plans,
    /// Authored documents.
    Documents,
    /// Tables agents keep up to date.
    Sheets,
    /// Local Git repositories and worktrees.
    Code,
    /// Videos agents made.
    Videos,
    /// Conversations with each agent.
    Interactions,
    /// Independent reviews, with what each found.
    Reviews,
}

impl Feed {
    /// Every feed, in order.
    const ALL: [Self; 9] = [
        Self::Waiting,
        Self::Responses,
        Self::Plans,
        Self::Documents,
        Self::Sheets,
        Self::Code,
        Self::Videos,
        Self::Interactions,
        Self::Reviews,
    ];

    /// The saved name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Responses => "responses",
            Self::Plans => "plans",
            Self::Documents => "documents",
            Self::Sheets => "sheets",
            Self::Code => "code",
            Self::Videos => "videos",
            Self::Interactions => "interactions",
            Self::Reviews => "reviews",
        }
    }

    /// The feed with this saved name.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|feed| feed.as_str() == name)
    }

    /// Whether a pane may show it: documents, sheets, code and videos alone.
    pub fn opens_in_pane(self) -> bool {
        matches!(
            self,
            Self::Documents | Self::Sheets | Self::Code | Self::Videos
        )
    }
}

/// The sections of one agent's view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentSection {
    /// Its state, work and held messages.
    #[default]
    Overview,
    /// GitHub, sources and other connections.
    Connections,
    /// The skills it loads, and why each reaches it.
    Skills,
    /// What it receives at its next start, in order.
    Policies,
    /// Its token usage.
    Usage,
}

impl AgentSection {
    /// Every section, in tab order.
    pub const ALL: [Self; 5] = [
        Self::Overview,
        Self::Connections,
        Self::Skills,
        Self::Policies,
        Self::Usage,
    ];

    /// The saved name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Connections => "connections",
            Self::Skills => "skills",
            Self::Policies => "policies",
            Self::Usage => "usage",
        }
    }

    /// The section with this saved name.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|section| section.as_str() == name)
    }
}

/// A session name on its original tmux server, even while offline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    /// Open this agent through the named profile. Its home resolves the current machine.
    pub remote_profile: Option<String>,
    /// Raw session name, not a tmux command target.
    pub session: String,
    /// Explicit absolute socket path, or the default source server.
    pub source_socket: Option<String>,
}
