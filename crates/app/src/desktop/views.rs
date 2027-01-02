//! Native information views: pane views (Agent card, Connections, Documents
//! and Sheets) and status-row quick views (Decisions, Responses, Plans,
//! Activity, Interactions, Reviews, Usage, Team, Access, Skills and Policies).
//!
//! A saved pane's [`ViewPane`] exists while its pane is in the layout, shown or
//! not, so it keeps what it shows while hidden; quick views live in
//! [`super::quick`] (Access is dropped on hide so its browser stream stays
//! closed). Each view polls its data on an I/O worker only while visible
//! (`source::Source`) and draws its data in its own module from the shared
//! pieces in `components`, following the design boards. Core supplies
//! record reads; a separate native composer sends explicit feedback.

use crate::desktop::components::Scrolling as _;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

mod bound_agent;

use agent_interface_model::{AgentSection, View, ViewKind};
use agent_interface_roster::views::{self, Data, Request};
use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
};
use gpui::{
    Context, Entity, EventEmitter, SharedString, Subscription, Task, Window, div, prelude::*, px,
};

use super::agent_status;
use super::{
    components::{self as ui, mono},
    design::{colors, tokens},
    menu_actions::stop_stands,
    name::{NameEvent, NameField},
};
pub(super) use access::{not_sent as access_not_sent, refusal as access_refusal};
pub(super) use accounts::{
    AccountTip, BEHIND_EVERY, BEHIND_TRIES, PaneAccount, follow_accounts, pane_account, pane_choice,
};
use agent_interface_roster::profiles::Connection;
use clock::{Clock, rolls_in, settle, settle_agent, since};
pub(super) use clock::{ago, ago_now};
use in_flight::{Asked, InFlight};
use source::Source;
use team_notices::{Notices, Outcome};

mod access;
mod accounts;
pub(super) use accounts::{FirstSignIn, SignInEnded, Tab as UsageTab, signed_in_as, start_blocked};
mod activity;
mod additions;
mod agent;
mod archive;
pub(super) mod artifact_web;
mod bound_snapshot;
mod clock;
pub(super) mod code;
mod connections;
pub(super) use connections::{clock as local_clock, size as byte_size};
mod decisions;
#[cfg(all(test, target_os = "linux"))]
pub(super) mod dispatch_tests;
/// The Connections pieces the panel draws its connection rows with.
pub(super) mod peer_rows {
    pub(in crate::desktop) use super::connections::{
        Badge, Entry, badge, badge_color, display_name, entries, fingerprint, hinted, name_color,
        peer_mark, short_id,
    };
}
mod conversation;
pub(super) use conversation::{
    ImageCover, ImageSource, Lies, ReadCover, THUMBNAIL, image_jpeg, image_sources, image_still,
    load_image, read_image,
};
mod document_list;
mod documents;
pub(super) mod in_flight;
mod inbox;
mod interactions;
mod listing;
mod lists;
mod markdown;
mod pictures;
mod pins;
mod plan_tree;
pub(super) mod plan_words;
mod plans;
mod policies;
mod reader;
mod reader_bar;
pub(super) mod reading;
mod reports;
mod reviews;
pub(super) mod seen;
pub(super) mod selection;
mod share_menu;
mod sheets;
mod skills;
pub(super) mod slow_start;
pub(super) mod source;
mod team;
mod team_notices;
#[cfg(test)]
mod test_core;
mod usage;
pub(super) mod videos;
mod web_placing;

/// Give a blocking request its own thread so it leaves GPUI's shared workers
/// available. None means the request never started.
pub(super) fn apart<T: Send + 'static>(
    thread: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<oneshot::Receiver<T>> {
    let (tell, told) = oneshot::channel();
    let started = std::thread::Builder::new()
        .name(thread.into())
        .spawn(move || {
            let _ = tell.send(work());
        });
    if let Err(error) = started {
        tracing::warn!(thread, %error, "Could not start a request thread");
        return None;
    }
    Some(told)
}

/// What is said of an agent's start, stop, restart or removal, of a change in
/// Access or Usage, or of an order to a browser, when `apart` could not begin it.
pub(super) const NOT_SENT: &str = "Could not send the request. Nothing was changed.";

/// How many of the newest responses on `page`, read through `identity`'s
/// profile, the Responses inbox shows as unread.
pub(super) fn unread_responses(
    identity: &agent_interface_roster::profiles::Identity,
    page: &views::ReportPage,
) -> usize {
    inbox::unread(seen::origin_key(identity), page)
}

/// Run `changed` whenever a response is opened, archived or restored in any
/// pane, as what is unread changes.
pub(super) fn observe_unread<T: 'static>(
    cx: &mut Context<T>,
    changed: fn(&mut T, &mut Context<T>),
) -> [Subscription; 2] {
    [
        cx.observe_global::<seen::Opened>(changed),
        cx.observe_global::<archive::Archived>(changed),
    ]
}

/// A kind of view's icon and name.
pub(super) struct About {
    pub icon: &'static str,
    pub label: &'static str,
}

/// The icon and name of each kind.
pub(super) fn about(kind: ViewKind) -> About {
    let (icon, label) = match kind {
        ViewKind::Skills => ("diamond", "Skills"),
        ViewKind::Agent => ("user", "Agent"),
        ViewKind::Policies => ("align-left", "Policies"),
        ViewKind::Usage => ("chart-line", "Usage"),
        ViewKind::Activity => ("activity", "Activity"),
        ViewKind::Team => ("bot", "Team"),
        ViewKind::Connections => ("link-2", "Connections"),
        ViewKind::Reports => ("message-square", "Workspace"),
        ViewKind::Access => ("shield", "Access"),
    };
    About { icon, label }
}

/// What the pane says when a connection action keeps it open.
const CONNECTION_HELD: &str = "A connection action is still waiting for its answer. \
Wait for it, or retry it, before leaving.";

/// What the pane says when leaving would lose a conversation's work.
const LEAVE_WARNING: &str = "A conversation here has a draft or a message not yet delivered. \
Open it to finish, or leave again to discard it.";

/// A view drawn by its own entity, such as an agent's card or Connections,
/// asks its pane to leave for the new-pane chooser (or a quick view to close).
pub(super) struct Leave;

/// A view drawn by its own entity, such as Access, gives the keys back to
/// its pane, as when Escape leaves a field that had them.
pub(super) struct KeysBack;

/// What a view asks its owner to do.
pub(super) enum ViewEvent {
    /// Open this view in a new pane beside this one.
    OpenBeside(View),
    /// Open a workspace pane beside this one, on this document or sheet.
    OpenLinkBeside(views::decisions::Link),
    /// Show this run's read-only output in a pane beside the card.
    RunView(agent_interface_model::Attachment),
    /// An embedded document received a pointer press; select its owning pane.
    Focus,
    /// Show a browser Agent Interface Core runs in a Browser pane.
    WatchBrowser(WatchBrowser),
    /// Leave the view: its pane returns to the new-pane chooser.
    Leave,
    /// Open Connections on its connect popover, as the panel's Connect a
    /// profile does.
    Connect,
    /// A Workspace pane now shows another feed, kept in its view to save.
    Feed,
    /// From a quick view: show Waiting on You as its own quick view, on
    /// this decision when one is named.
    Decide(Option<String>),
}

/// A browser Agent Interface Core runs, to watch through the DevTools endpoint it
/// gives the owner.
#[derive(Clone, Debug)]
pub(super) struct WatchBrowser {
    /// Its ID.
    pub id: String,
    /// Its name for people.
    pub name: String,
    /// The endpoint, on this machine's loopback.
    pub endpoint: String,
    /// The agent-browser session its holder drives it with, if it named one.
    pub session: Option<String>,
    /// Since when its holder has it, when an agent holds it.
    pub since: Option<String>,
    /// Its open pages, when the service lists them.
    pub pages: Option<Vec<agent_interface_roster::profiles::agent_browser::BrowserPage>>,
    /// The page its holder is on, when the service knows it.
    pub target: Option<String>,
}

/// How the team view groups agents.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Grouping {
    /// By the agent each answers to.
    Lead,
    Tag,
    Machine,
}

/// Lifecycle action triggered from a Team roster row.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TeamAgentAction {
    Start { resume: bool },
    Stop,
    Restart { resume: bool },
}

impl TeamAgentAction {
    fn asked(self) -> Asked {
        match self {
            Self::Start { .. } => Asked::Start,
            Self::Stop => Asked::Stop,
            Self::Restart { .. } => Asked::Restart,
        }
    }

    /// For a start, whether it resumes the agent's conversation.
    fn resumes(self) -> Option<bool> {
        match self {
            Self::Start { resume } => Some(resume),
            Self::Stop | Self::Restart { .. } => None,
        }
    }

    /// What is shown while this action runs for `name`.
    fn pending(self, name: &str) -> String {
        match self {
            Self::Start { resume: true } => format!("Resuming {name}…"),
            Self::Start { resume: false } => format!("Starting {name}…"),
            Self::Stop => format!("Stopping {name}…"),
            Self::Restart { .. } => format!("Restarting {name}…"),
        }
    }

    /// Record when Core answered, before the view picks up the reply. Core can
    /// take minutes over each of these. `asked` is where, for the log.
    fn dispatch(
        self,
        asked: &'static str,
        executor: &gpui::BackgroundExecutor,
        connection: Connection,
        name: String,
        registration: Option<String>,
    ) -> Task<(Outcome, std::time::Instant)> {
        use agent_interface_roster::lifecycle;
        use std::time::Instant;

        let run = move || {
            let outcome = match self {
                Self::Start { resume } => {
                    let expected = registration.as_deref();
                    let since = Instant::now();
                    let outcome = connection.start_agent(&name, expected, resume, true);
                    slow_start::record(asked, since, &outcome);
                    outcome.into()
                }
                Self::Stop => connection.stop_agent(&name, registration.as_deref()).into(),
                Self::Restart { resume } => connection
                    .restart_agent(&name, registration.as_deref(), resume)
                    .into(),
            };
            (outcome, Instant::now())
        };
        let Some(reply) = apart("agent-lifecycle", run) else {
            let failure = lifecycle::ActionOutcome::Refused(NOT_SENT.into());
            return Task::ready((failure.into(), Instant::now()));
        };
        executor.spawn(async move {
            reply
                .await
                .unwrap_or_else(|_| (lifecycle::ActionOutcome::Unknown.into(), Instant::now()))
        })
    }
}

/// A Team row's open menu.
struct TeamMenu {
    row: SharedString,
    /// The agent whose row it is, by name and registration.
    agent: (String, Option<String>),
    /// The agent, by name and registration, whose Stop waits to be confirmed.
    stopping: Option<(String, Option<String>)>,
}

/// Which kind of Workspace section a pane shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shown {
    /// Waiting on You, Responses or Documents.
    Records,
    Plans,
    Interactions,
    Reviews,
    Sheets,
    Code,
    Videos,
}

/// A section of the workspace pane a new pane opens on, which the pane saves
/// as its feed.
pub(super) use agent_interface_model::Feed as Section;

/// What a workspace view shows first: one of its sections, or what a link
/// names open in its own.
#[derive(Clone)]
pub(super) enum Opening {
    Section(Section),
    Link(views::decisions::Link),
}

/// Something a list can open in the reader, by the provider's path for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    /// A skill, whose SKILL.md snapshot is read when opened.
    Skill(String),
    /// A policy, by its listed path. In Policies, a catalog policy's text is read
    /// from its snapshot, an amendment's is read when it is opened, and the base
    /// or setup brief shows its listed text; an agent's brief shows the text
    /// Core listed in it.
    Policy(String),
}

/// What the reader shows in place of a list.
pub(super) struct Open {
    pub target: Target,
    bound: Option<bound_snapshot::Open>,
    /// The text the reader shows: a snapshot's once read, or a policy's listed
    /// text.
    pub text: Option<Result<std::sync::Arc<str>, &'static str>>,
    /// Deleting the open policy, or restoring its default.
    removal: policies::Removal,
    policy_mode: Option<policies::Mode>,
}

/// What a Reports pane reads: its open record, or else its section's feed.
/// Another section, such as Plans, reads the record section it would go back
/// to.
fn reports_request(reports: &reports::State) -> Request {
    match &reports.open {
        // A correction asked for by number reads only that answer.
        _ if let Some(id) = reports.pending_correction() => Request::Response(id),
        // One too large for this app to open is not read; the reader says so,
        // and the pane reads its section as with nothing open.
        Some(item) if matches!(&item.content, views::ReportContent::Document(d) if d.openable()) => {
            Request::Document(item.id)
        }
        Some(item) if matches!(item.content, views::ReportContent::Response { .. }) => {
            Request::Response(item.id)
        }
        // Waiting on You reads the Decisions routes.
        _ if reports.query == views::ReportQuery::Waiting => {
            Request::Decisions(reports.waiting.request())
        }
        // The Documents list reads every document, and filters by agent itself.
        _ if matches!(reports.query, views::ReportQuery::Documents(..)) => {
            Request::Reports(reports.query.clone(), None)
        }
        _ => Request::Reports(reports.query.clone(), reports.agent.clone()),
    }
}

/// Close the open record and drop a Document's page and its work. A read
/// for that record then no longer matches the pane's request and is dropped.
fn leave(documents: &mut documents::State, reports: &mut reports::State) {
    documents.clear();
    reports.open = None;
}

/// The folders of a window's workspaces, read when a Document is opened.
pub(super) type Folders = Rc<dyn Fn(&gpui::App) -> Vec<PathBuf>>;

/// One view in one pane, with its newest data and what the person chose in it.
pub(super) struct ViewPane {
    agents: crate::desktop::agent_status::LiveAgents,
    /// Where a Document's code may be checked out, with the agents' folders.
    folders: Folders,
    pub view: View,
    source: Option<Source>,
    lists: RefCell<Option<lists::Watch>>,
    /// Last full roster applied, independent of sidebar status changes.
    listing_seq: u64,
    connections: Option<Entity<connections::Pane>>,
    access: Option<Entity<access::Pane>>,
    /// The Usage view's Accounts and Agents tabs, with a profile.
    accounts: Option<Entity<accounts::Pane>>,
    usage_tab: accounts::Tab,
    /// Immutable origin for retained content and every operation it opens.
    connection: Option<Connection>,
    /// Shares the open Document with a connected profile.
    share: Option<Entity<share_menu::ShareMenu>>,
    _share: Option<Subscription>,
    data: Option<Data>,
    /// Monotonic counter bumped whenever `data` changes, used by cached view summaries.
    data_rev: u64,
    /// When `data` was read.
    read_at: Option<std::time::Instant>,
    /// Redraws the pane when an age it shows changes.
    clock: Clock,
    error: Option<&'static str>,
    grouping: Grouping,
    /// What Team and Plans say of the starts, stops and restarts asked for here.
    team_notices: Notices,
    /// The Team row whose menu is open, and the one a press outside just
    /// closed.
    team_menu: Option<TeamMenu>,
    team_menu_dismissed: Option<(SharedString, std::time::Instant)>,
    team_actions_in_flight: InFlight<String>,
    /// The Activity view's span and turned rows.
    activity: activity::State,
    /// The width the Activity view's clock row was last drawn at.
    axis: listing::Width,
    /// The shown section of an agent's view.
    section: AgentSection,
    query: String,
    search: Option<Entity<NameField>>,
    /// The Documents list's search, drawn in its table's toolbar.
    find: Option<Entity<NameField>>,
    /// What is open in place of the list, found by its file so a refresh
    /// never swaps it for another.
    open: Option<Open>,
    /// Whether the reader's Markdown was just copied.
    copied: bool,
    /// Where the skills a quick Skills view lists live.
    shelf: skills::Shelf,
    /// The runtime skill a quick Skills view shows beside its Runtime list.
    runtime_skill: Option<skills::RuntimeKey>,
    /// The audience a quick Policies view lists the policies of, whether
    /// its menu is open, and when a press outside it last closed it.
    audience: Option<views::Scope>,
    audience_menu: bool,
    audience_menu_dismissed: Option<((), std::time::Instant)>,
    /// The width a quick view's body was last drawn at: wide enough, it
    /// shows its list and what it opens side by side.
    split: listing::Width,
    selection: RefCell<selection::Selection>,
    reports: reports::State,
    additions: additions::State,
    /// Conversations by provider, author and record, kept while the pane exists.
    /// Each opened record's conversation, LRU-capped to bound memory while
    /// preserving any conversation with an unsent draft or in-flight message.
    conversations: conversation::RetainedConversations,
    /// The open record's conversation, for its reader to place.
    conversation: Option<Entity<conversation::Conversation>>,
    /// Whether this pane is visible; its conversations read Core only then.
    visible: Rc<Cell<bool>>,
    documents: documents::State,
    sheets: Option<Entity<sheets::Sheets>>,
    code_pane_id: u64,
    code_repos: Option<Entity<code::Repositories>>,
    code: Option<Entity<code::Code>>,
    videos: Option<Entity<videos::Videos>>,
    /// Where the page of the video open there stands.
    video: Rc<RefCell<web_placing::Placing>>,
    plans: Option<Entity<plans::Plans>>,
    interactions: Option<Entity<interactions::Interactions>>,
    reviews: Option<Entity<reviews::Reviews>>,
    bound_agent: Option<Entity<bound_agent::Card>>,
    /// The open record was opened from Interactions, where Back returns.
    pub(super) from_interactions: bool,
    /// Leaving was refused while a Connections action waited for its answer.
    held: bool,
    /// Leaving was asked for while a conversation had unfinished work, and
    /// the pane said so; asking again leaves anyway.
    leave_warned: bool,
    /// Which Workspace section the pane shows.
    pub(super) shown: Shown,
    /// Shown as a quick view over the panes, not in a pane: its header has
    /// no way to leave for the new-pane chooser, and leaving keeps it.
    pub(super) quick: bool,
    _updates: Option<Task<()>>,
    _search: Vec<Subscription>,
}

impl EventEmitter<ViewEvent> for ViewPane {}

impl ViewPane {
    /// The quick view gave the keys to what is beside it. What it was still
    /// reading to act on by itself, as Access a browser to watch, would act
    /// over what the person does there now, so it is let be.
    pub(super) fn gave_keys(&mut self, cx: &mut Context<Self>) {
        if let Some(access) = &self.access {
            access.update(cx, |pane, _| pane.end_watch());
        }
    }

    /// Press Watch on the hold of the browser `id`, once Access lists it.
    #[cfg(test)]
    pub(in crate::desktop) fn access_watch_for_test(
        &self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        self.access
            .as_ref()
            .is_some_and(|access| access.update(cx, |pane, cx| pane.watch_for_test(id, cx)))
    }

    #[cfg(test)]
    pub(in crate::desktop) fn has_access_pane(&self) -> bool {
        self.access.is_some()
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_agent(
        &self,
        name: &str,
        cx: &gpui::App,
    ) -> Option<agent_interface_roster::profiles::access::AgentAccess> {
        self.access.as_ref()?.read(cx).agent_access(name)
    }

    #[cfg(test)]
    pub(in crate::desktop) fn selected_usage_tab(&self) -> UsageTab {
        self.usage_tab
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_selected_agent(&self, cx: &gpui::App) -> Option<String> {
        self.access
            .as_ref()?
            .read(cx)
            .selected_agent_name()
            .map(str::to_owned)
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_is_sending(&self, cx: &gpui::App) -> bool {
        self.access
            .as_ref()
            .is_some_and(|a| a.read(cx).is_sending())
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_is_switching(&self, cx: &gpui::App) -> bool {
        self.access
            .as_ref()
            .is_some_and(|a| a.read(cx).is_switching())
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_preflight_result(
        &self,
        cx: &gpui::App,
    ) -> Option<Result<agent_interface_roster::profiles::access::Preflight, String>> {
        self.access.as_ref()?.read(cx).preflight_result()
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_add_form_open(&self, cx: &gpui::App) -> bool {
        self.access
            .as_ref()
            .is_some_and(|a| a.read(cx).add_form_open())
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_add_draft_value(&self, cx: &gpui::App) -> String {
        self.access
            .as_ref()
            .map(|a| a.read(cx).add_draft_value(cx))
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_add_error_text(&self, cx: &gpui::App) -> Option<String> {
        self.access
            .as_ref()?
            .read(cx)
            .add_error_text()
            .map(str::to_owned)
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_notice_text(&self, cx: &gpui::App) -> Option<(String, bool)> {
        self.access
            .as_ref()?
            .read(cx)
            .notice_text()
            .map(|(text, refused)| (text.to_owned(), refused))
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_shows_skip_prompts(&self, name: &str, cx: &gpui::App) -> bool {
        self.access
            .as_ref()
            .is_some_and(|a| a.read(cx).shows_skip_prompts(name))
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_other_grant_ids(
        &self,
        name: &str,
        cx: &gpui::App,
    ) -> Vec<String> {
        self.access
            .as_ref()
            .map(|a| a.read(cx).other_access_grant_ids(name))
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_is_grant_changeable(
        &self,
        name: &str,
        grant_id: &str,
        cx: &gpui::App,
    ) -> bool {
        self.access
            .as_ref()
            .is_some_and(|a| a.read(cx).is_grant_changeable(name, grant_id))
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_offers_add_repo(&self, name: &str, cx: &gpui::App) -> bool {
        self.access
            .as_ref()
            .is_some_and(|a| a.read(cx).offers_add_repo(name))
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_select_agent_for_test(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(access) = self.access.clone() {
            access.update(cx, |p, cx| p.select_agent_for_test(name, window, cx));
        }
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_start_add_repo_for_test(
        &mut self,
        access_level: agent_interface_roster::profiles::access::RepositoryAccess,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(access) = self.access.clone() {
            access.update(cx, |p, cx| {
                p.start_add_repo_for_test(access_level, value, window, cx)
            });
        }
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_submit_add_for_test(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        self.access
            .clone()
            .is_some_and(|a| a.update(cx, |p, cx| p.submit_add_for_test(cx)))
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_start_switch_for_test(
        &mut self,
        agent: &str,
        mode: agent_interface_roster::profiles::access::Mode,
        cx: &mut Context<Self>,
    ) {
        if let Some(access) = self.access.clone() {
            access.update(cx, |p, cx| p.start_switch_for_test(agent, mode, cx));
        }
    }

    #[cfg(test)]
    pub(in crate::desktop) fn access_confirm_switch_for_test(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        self.access
            .clone()
            .is_some_and(|a| a.update(cx, |p, cx| p.confirm_switch_for_test(cx)))
    }

    #[cfg(test)]
    pub(in crate::desktop) fn waiting_decision_ids(&self) -> Option<Vec<String>> {
        match &self.data {
            Some(Data::Decisions(page)) => Some(
                page.items
                    .iter()
                    .map(|item| item.decision_id.clone())
                    .collect(),
            ),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(in crate::desktop) fn waiting_decision_sources(
        &self,
        decision_id: &str,
    ) -> Option<Vec<agent_interface_roster::views::decisions::Link>> {
        match &self.data {
            Some(Data::Decisions(page)) => page
                .items
                .iter()
                .find(|item| item.decision_id == decision_id)
                .map(|item| item.context.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(in crate::desktop) fn pick_decision_option_for_test(
        &mut self,
        decision_id: &str,
        revision: u32,
        option_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.reports
            .waiting
            .pick_option_for_test(decision_id, revision, option_id);
        cx.notify();
    }

    #[cfg(test)]
    pub(in crate::desktop) fn waiting_pick_option(&self, decision_id: &str) -> Option<String> {
        self.reports.waiting.picked_option(decision_id)
    }

    #[cfg(test)]
    pub(in crate::desktop) fn waiting_is_sending(&self) -> bool {
        self.reports.waiting.is_sending()
    }

    #[cfg(test)]
    pub(in crate::desktop) fn waiting_has_unconfirmed(&self) -> bool {
        self.reports.waiting.has_unconfirmed()
    }

    #[cfg(test)]
    pub(in crate::desktop) fn waiting_sent_summary(&self) -> Option<&str> {
        self.reports.waiting.sent_summary()
    }

    #[cfg(test)]
    pub(in crate::desktop) fn open_decision_link_for_test(
        &mut self,
        link: &agent_interface_roster::views::decisions::Link,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        decisions::open_link(self, link, window, cx);
    }

    #[cfg(test)]
    pub(in crate::desktop) fn open_document_id(&self) -> Option<u64> {
        documents::selected(self).map(|doc| doc.id)
    }

    #[cfg(test)]
    pub(in crate::desktop) fn open_document_title(&self) -> Option<String> {
        documents::selected(self).map(|doc| doc.title.clone())
    }

    #[cfg(test)]
    pub(in crate::desktop) fn open_document_served_html(&self) -> Option<String> {
        self.documents.served_html()
    }

    #[cfg(test)]
    pub(in crate::desktop) fn chat_draft_for_test(&self, cx: &gpui::App) -> Option<String> {
        let chat = self.conversation.as_ref()?.read(cx);
        chat.panel_is_open().then(|| chat.draft(cx).to_owned())
    }

    #[cfg(test)]
    pub(in crate::desktop) fn shown_reports_count(&self) -> usize {
        match &self.data {
            Some(Data::Reports(page)) => page.items.len(),
            _ => 0,
        }
    }

    #[cfg(test)]
    pub(in crate::desktop) fn open_interaction_draft_for_test(
        &mut self,
        id: &str,
        draft: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(interactions) = self.interactions.clone() else {
            return false;
        };
        interactions.update(cx, |interactions, cx| {
            interactions.open_draft_for_test(id, draft, window, cx);
        });
        true
    }

    #[cfg(test)]
    pub(in crate::desktop) fn interaction_draft_for_test(&self, cx: &gpui::App) -> Option<String> {
        self.interactions
            .as_ref()
            .and_then(|interactions| interactions.read(cx).draft_for_test(cx))
    }

    #[cfg(test)]
    pub(in crate::desktop) fn open_first_report_for_test(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Data::Reports(page)) = &self.data else {
            return false;
        };
        let Some(first) = page.items.first().cloned() else {
            return false;
        };
        reports::open_record(self, first, cx);
        true
    }

    #[cfg(test)]
    pub(in crate::desktop) fn sheets_catalog_ready(&self, cx: &gpui::App) -> bool {
        self.sheets
            .as_ref()
            .is_some_and(|s| s.read(cx).catalog_ready())
    }

    #[cfg(test)]
    pub(in crate::desktop) fn open_sheet_tab_for_test(
        &mut self,
        sheet_id: &str,
        tab_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.sheets
            .clone()
            .is_some_and(|s| s.update(cx, |s, cx| s.open_sheet_tab_for_test(sheet_id, tab_id, cx)))
    }

    #[cfg(test)]
    pub(in crate::desktop) fn select_open_sheet_tab_for_test(
        &mut self,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        self.sheets
            .clone()
            .is_some_and(|s| s.update(cx, |s, cx| s.select_open_tab_for_test(tab_id, cx)))
    }

    #[cfg(test)]
    pub(in crate::desktop) fn open_sheet_place(&self, cx: &gpui::App) -> Option<(String, String)> {
        self.sheets.as_ref()?.read(cx).open_place()
    }

    #[cfg(test)]
    pub(in crate::desktop) fn open_video_title(&self, cx: &gpui::App) -> Option<String> {
        let (title, _) = self.videos.as_ref()?.read(cx).opened()?;
        Some(title)
    }

    /// Open `record` as a press on its card in the open Document does.
    #[cfg(test)]
    pub(in crate::desktop) fn open_card_for_test(
        &mut self,
        record: agent_interface_roster::videos::Record,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let videos = self.videos(window, cx).expect("a pane with Videos");
        let record = Arc::new(record);
        videos.update(cx, |videos, cx| videos.open(record, false, window, cx));
    }

    #[cfg(test)]
    pub(in crate::desktop) fn leave_for_test(&mut self, cx: &mut Context<Self>) {
        self.leave(cx);
    }

    #[cfg(test)]
    pub(in crate::desktop) fn connections_share_ready(
        &self,
        share_id: &str,
        cx: &gpui::App,
    ) -> bool {
        self.connections
            .as_ref()
            .is_some_and(|c| c.read(cx).share_ready_for_test(share_id))
    }

    #[cfg(test)]
    pub(in crate::desktop) fn connections_keep_share_as_document_for_test(
        &mut self,
        share_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.connections.clone().is_some_and(|c| {
            c.update(cx, |p, cx| {
                p.keep_share_as_document_for_test(share_id, window, cx)
            })
        })
    }

    #[cfg(test)]
    pub(in crate::desktop) fn connections_share_kept_document_id(
        &self,
        share_id: &str,
        cx: &gpui::App,
    ) -> Option<String> {
        self.connections
            .as_ref()?
            .read(cx)
            .share_kept_document_id_for_test(share_id)
    }

    #[cfg(test)]
    pub(in crate::desktop) fn connections_open_kept_document_for_test(
        &mut self,
        share_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        self.connections
            .clone()
            .is_some_and(|c| c.update(cx, |p, cx| p.open_kept_document_for_test(share_id, cx)))
    }

    /// Native child views must repaint when an overlay stops occluding them.
    pub fn paints_webview(&self) -> bool {
        documents::selected(self).is_some() || self.video.borrow().view().is_some()
    }

    /// Whether the pane can be seen; whether it just became visible, for
    /// [`Self::wake`], and whether it just left the layout, for
    /// [`Self::release_images`]. Hidden with `dispose`, as when the layout no
    /// longer shows it, its document page is hidden too, keeping its scroll;
    /// hidden with the window, it only pauses and keeps the page showing,
    /// with its scroll and controls. An open video is told which it is.
    pub fn set_visible(&self, visible: bool, dispose: bool, cx: &gpui::App) -> (bool, bool) {
        let left = dispose && !visible && self.visible.get();
        // Hidden, its agent card no longer wants the read in flight.
        if !visible
            && self.visible.get()
            && let Some(card) = &self.bound_agent
        {
            card.read(cx).invalidate();
        }
        if let Some(interactions) = &self.interactions {
            interactions.read(cx).set_pane_visible(visible);
        }
        if !visible && let Some(access) = &self.access {
            access.read(cx).hide();
        }
        // Reopening a visible list must not reuse the previous visit's
        // answer page. The independent badge worker keeps its own cache.
        if visible
            && !self.visible.get()
            && self.feeds_drawn()
            && self.view.kind == ViewKind::Reports
            && let Some(source) = &self.source
            && let request @ Request::Reports(views::ReportQuery::Responses(_), _) = self.request()
        {
            source.set_request(request);
        }
        let appeared = show_source(
            &self.visible,
            self.source.as_ref(),
            visible,
            self.feeds_drawn(),
        );
        if !visible
            && self.lists.take().is_some()
            && let Some(source) = &self.source
        {
            source.streamed(false);
        }
        if !visible && dispose {
            self.documents.surface.borrow_mut().park();
        }
        if !visible && let Some(videos) = &self.videos {
            videos.read(cx).hidden(dispose);
        }
        (appeared, left)
    }

    /// Let go of its decisions' pictures, as a quick view is hidden.
    pub fn release_pictures(&mut self, cx: &mut Context<Self>) {
        self.reports.waiting.pictures.release(cx);
    }

    /// Let go of its conversations' images and its decisions' pictures, as
    /// the pane leaves the layout; they are read again when it shows.
    pub fn release_images(&mut self, cx: &mut Context<Self>) {
        self.release_pictures(cx);
        for conversation in self.conversations.values() {
            conversation.update(cx, |conversation, cx| conversation.release_hidden(cx));
        }
        if let Some(interactions) = &self.interactions {
            interactions.update(cx, |interactions, cx| interactions.release_images(cx));
        }
        if let Some(sheets) = &self.sheets {
            sheets.update(cx, |sheets, cx| sheets.release_images(cx));
        }
        for conversation in self.other_chats(cx).cloned().collect::<Vec<_>>() {
            conversation.update(cx, |conversation, cx| conversation.release_hidden(cx));
        }
    }

    /// The conversations about code and videos that were opened here.
    fn other_chats<'a>(
        &self,
        cx: &'a gpui::App,
    ) -> impl Iterator<Item = &'a Entity<conversation::Conversation>> + use<'a> {
        let code = self.code.as_ref().map(|code| code.read(cx));
        let videos = self.videos.as_ref().map(|videos| videos.read(cx));
        let about_code = code.into_iter().flat_map(code::Code::chats);
        about_code.chain(videos.into_iter().flat_map(videos::Videos::chats))
    }

    /// Whether this pane holds unfinished user work (unsent decision answers or
    /// unconfirmed submissions, unsent conversation drafts, in-flight/unconfirmed
    /// sends or redeliveries, agent actions or their notices) that must survive
    /// switching to another workspace and returning.
    pub(super) fn has_unfinished_work(&self, cx: &gpui::App) -> bool {
        self.editing_policy()
            || !self.team_actions_in_flight.is_empty()
            || !self.team_notices.is_empty()
            || self.reports.waiting.unsent()
            || self
                .conversation
                .as_ref()
                .is_some_and(|conversation| conversation.read(cx).keep_for_eviction(cx))
            || self
                .conversations
                .values()
                .any(|conversation| conversation.read(cx).keep_for_eviction(cx))
            || self
                .interactions
                .as_ref()
                .is_some_and(|interactions| interactions.read(cx).has_retained_conversations(cx))
            || self
                .sheets
                .as_ref()
                .is_some_and(|sheets| sheets.read(cx).has_retained_conversations(cx))
            || self
                .other_chats(cx)
                .any(|conversation| conversation.read(cx).keep_for_eviction(cx))
            || self
                .accounts
                .as_ref()
                .is_some_and(|accounts| accounts.read(cx).unfinished())
    }

    /// Read the shown section again now that the pane can be seen: plans,
    /// interactions, reviews, an agent card and the open record's
    /// conversation otherwise wait for their next poll.
    /// The view source reads at once by itself. Drawn again, the pane and
    /// its children bring their ages up to date and wake for the next.
    pub fn wake(&mut self, cx: &mut Context<Self>) {
        // Hidden again before this frame came: nothing to read for.
        if !self.visible.get() {
            return;
        }
        cx.notify();
        self.follow_list(self.shown == Shown::Records, cx);
        self.follow_listing(cx);
        // Its chat may have been opened or closed in another pane meanwhile.
        let mut conversation_refreshed = false;
        if let Some(conversation) = &self.conversation {
            conversation_refreshed =
                conversation.update(cx, |conversation, cx| conversation.follow_panel(cx));
        }
        match self.shown {
            Shown::Plans => {
                if let Some(plans) = &self.plans {
                    plans.update(cx, |plans, cx| plans.reread(true, cx));
                }
            }
            Shown::Interactions => {
                if let Some(view) = &self.interactions {
                    view.update(cx, |view, cx| view.wake(cx));
                }
            }
            Shown::Reviews => self.reviews_shown(true, cx),
            Shown::Sheets => {
                if let Some(sheets) = &self.sheets {
                    sheets.update(cx, |sheets, cx| sheets.wake(cx));
                }
            }
            Shown::Code => {
                if let Some(code) = &self.code {
                    code.update(cx, |code, cx| code.wake(cx));
                }
                self.code_shown(true, cx);
            }
            Shown::Videos => self.list_videos(cx),
            Shown::Records => {}
        }
        // An open video's too, also over the Document that opened it.
        if let Some(videos) = &self.videos {
            videos.update(cx, |videos, cx| {
                videos.wake_chat(cx);
                videos.follow_versions(cx);
            });
        }
        // The open record's conversation, which polls every few seconds.
        if let Some(conversation) = &self.conversation
            && !conversation_refreshed
        {
            conversation.update(cx, |conversation, cx| conversation.read_now(cx));
        }
        // A question to stop an agent ends when its view is left.
        if let Some(menu) = &mut self.team_menu {
            menu.stopping = None;
        }
        if let Some(card) = &self.bound_agent {
            card.update(cx, |card, cx| {
                card.keep_running();
                card.refresh(cx);
                if card.shown {
                    cx.notify();
                }
            });
        }
        if let Some(access) = &self.access {
            access.update(cx, |access, cx| access.wake(cx));
        }
        if let Some(accounts) = &self.accounts {
            accounts.update(cx, |accounts, cx| accounts.wake(cx));
        }
        documents::wake(self, cx);
    }

    /// Whether a conversation shown here, the open record's or video's, an
    /// interaction's or a workbook's, or a decision shows an image over the
    /// whole window, above which no native page may draw.
    pub fn covers_window(&self, cx: &gpui::App) -> bool {
        decisions::pictures::cover(self)
            || self
                .conversation
                .as_ref()
                .is_some_and(|conversation| conversation.read(cx).covers_window())
            || self
                .interactions
                .as_ref()
                .is_some_and(|interactions| interactions.read(cx).covers_window(cx))
            || self
                .sheets
                .as_ref()
                .is_some_and(|sheets| sheets.read(cx).covers_window(cx))
            || self
                .videos
                .as_ref()
                .and_then(|videos| videos.read(cx).chat())
                .is_some_and(|conversation| conversation.read(cx).covers_window())
    }

    /// Hide its page while something is over it; returns whether the page
    /// is shown again and so must be drawn.
    pub fn occlude_web(&self, occluded: bool) -> bool {
        let mut surface = self.documents.surface.borrow_mut();
        let document = surface.placing.occlude(occluded);
        self.video.borrow_mut().occlude(occluded) || document
    }

    /// Close any open document bar menu (Versions, Headings, More, or Share).
    pub(super) fn close_bar_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let share = self
            .share
            .clone()
            .is_some_and(|share| share.update(cx, |share, cx| share.dismiss(cx)));
        let versions = self
            .videos
            .clone()
            .is_some_and(|videos| videos.update(cx, |videos, cx| videos.close_versions(cx)));
        documents::close_menu(self, cx) || share || versions
    }

    #[cfg(test)]
    pub(super) fn open_bar_menu_for_test(&mut self, cx: &mut Context<Self>) {
        self.documents.open_more_for_test();
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn has_bar_menu_open_for_test(&self, cx: &gpui::App) -> bool {
        self.documents.menu_open()
            || self
                .share
                .as_ref()
                .is_some_and(|share| share.read(cx).is_open())
    }

    /// A page stands here that answers what it is asked as a test says.
    #[cfg(test)]
    pub(super) fn stand_in_page_for_test(&self) {
        self.documents.surface.borrow_mut().figure_calls = Some(Default::default());
    }

    /// The page is gone, as after its process ended.
    #[cfg(test)]
    pub(super) fn lose_page_for_test(&self, cx: &mut Context<Self>) {
        self.documents.surface.borrow_mut().clear();
        cx.notify();
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn focus_page_for_test(&self) {
        self.documents
            .surface
            .borrow()
            .placing
            .set_focused_for_test(true);
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn page_focused_for_test(&self) -> bool {
        self.documents
            .surface
            .borrow()
            .placing
            .is_focused_for_test()
    }

    /// Whether a menu of its own is open: drawn over everything, it can
    /// reach past the pane or panel it belongs to.
    pub(super) fn menu_open(&self, cx: &gpui::App) -> bool {
        self.access
            .as_ref()
            .is_some_and(|access| access.read(cx).menu_open())
            || self
                .accounts
                .as_ref()
                .is_some_and(|accounts| accounts.read(cx).menu_open())
            || self
                .interactions
                .as_ref()
                .is_some_and(|interactions| interactions.read(cx).menu_open())
            || self.team_menu.is_some()
    }

    /// Whether its page is shown now: not hidden under something nor parked.
    pub(super) fn page_shown(&self) -> bool {
        let video = self.video.borrow();
        // A Document's page is parked while a video opened from it is there.
        if video.view().is_some() {
            return video.shown();
        }
        self.documents.surface.borrow().placing.shown()
    }

    /// Cut what lies `over` part of its page, in the window, out of the page.
    pub(super) fn cut_web(&self, over: Option<gpui::Bounds<gpui::Pixels>>) {
        self.documents.surface.borrow_mut().placing.cut(over);
        self.video.borrow_mut().cut(over);
    }

    /// Cut the `tip` shown over the window in this frame out of its page.
    pub(super) fn cut_tip(&self, tip: Option<gpui::Bounds<gpui::Pixels>>) {
        self.documents.surface.borrow_mut().placing.cut_tip(tip);
        self.video.borrow_mut().cut_tip(tip);
    }

    /// Where the tip its page was last cut for lies in the window.
    #[cfg(test)]
    pub(super) fn tip_for_test(&self) -> Option<gpui::Bounds<gpui::Pixels>> {
        self.documents.surface.borrow().placing.tip
    }

    /// Open the bar that finds text in the Document or the file of Code shown. Whether
    /// one is.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(code) = self.code.clone().filter(|_| self.shown == Shown::Code) {
            return code.update(cx, |code, cx| code.open_find(window, cx));
        }
        documents::find::open(self, window, cx)
    }

    /// Whether what is typed goes into that bar.
    pub fn finds(&self, window: &Window, cx: &gpui::App) -> bool {
        let code = self.code.as_ref().filter(|_| self.shown == Shown::Code);
        documents::find::has_keys(self, window, cx)
            || code.is_some_and(|code| code.read(cx).finds(window, cx))
    }

    pub fn focus_native(&self) {
        self.documents.surface.borrow().placing.focus_parent();
        self.video.borrow().focus_parent();
    }

    /// Whether its page has the keyboard by a press, and is still shown.
    #[cfg(target_os = "linux")]
    pub(super) fn page_pressed(&self) -> bool {
        self.documents.surface.borrow().placing.pressed() || self.video.borrow().pressed()
    }

    /// Give its pressed page the keyboard again.
    #[cfg(target_os = "linux")]
    pub(super) fn refocus_native(&self) {
        let video = self.video.borrow();
        if video.pressed() {
            video.focus_again();
        } else {
            self.documents.surface.borrow().placing.focus_again();
        }
    }

    /// Take the keyboard back from its page if the page has it.
    pub(super) fn release_native(&self) {
        self.documents.surface.borrow().placing.release_focus();
        self.video.borrow().release_focus();
    }

    /// Whether this pane is visible, shared with its conversations.
    pub(super) fn visibility(&self) -> Rc<Cell<bool>> {
        self.visible.clone()
    }

    /// Show this view as a quick view over the panes rather than in a pane.
    pub(super) fn make_quick(&mut self, cx: &mut Context<Self>) {
        self.quick = true;
        cx.notify();
    }

    /// A view in a workspace without a profile, which asks for one.
    pub fn new(view: View, folders: Folders, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_with(view, Default::default(), folders, None, window, cx)
    }

    /// A view in a workspace with a profile, reading through its verified
    /// connection.
    pub(super) fn pick_peer(
        &self,
        selection: super::peer_inbox::Selection,
        cx: &mut Context<Self>,
    ) {
        if let Some(pane) = &self.connections {
            pane.update(cx, |p, cx| p.pick_peer(selection, cx));
        }
    }
    pub(super) fn ask_disconnect(
        &self,
        peer: agent_interface_roster::profiles::peers::Generation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pane) = &self.connections {
            pane.update(cx, |p, cx| p.ask_disconnect(peer, window, cx));
        }
    }

    /// Open a Connections pane's connect popover.
    pub(super) fn open_connect(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pane) = &self.connections {
            pane.update(cx, |p, cx| p.open_connect(window, cx));
        }
    }
    /// Tell a Connections pane its profile's name.
    pub(super) fn place_connections(
        &self,
        name: Option<&str>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        if let Some(pane) = &self.connections {
            // Placed while the window draws, where a notify brings no frame
            // of its own: a change is drawn on the next frame.
            if pane.update(cx, |pane, _| pane.place(name)) {
                let pane = pane.downgrade();
                window.on_next_frame(move |_, cx| {
                    let _ = pane.update(cx, |_, cx| cx.notify());
                });
            }
        }
    }

    pub(super) fn connection_attention(&self, cx: &gpui::App) -> bool {
        self.connections
            .as_ref()
            .is_some_and(|p| p.read(cx).needs_review(cx))
    }

    pub fn new_bound(
        view: View,
        connection: Connection,
        agents: crate::desktop::agent_status::LiveAgents,
        folders: Folders,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with(view, agents, folders, Some(connection), window, cx)
    }

    fn new_with(
        view: View,
        agents: crate::desktop::agent_status::LiveAgents,
        folders: Folders,
        connection: Option<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut reports = reports::State::default();
        if view.kind == ViewKind::Reports && view.feed == Some(Section::Documents) {
            reports.query = views::ReportQuery::Documents(None, None);
        }
        static NEXT_CODE_PANE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let code_pane_id = NEXT_CODE_PANE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut pane = Self {
            agents,
            folders,
            source: None,
            lists: RefCell::default(),
            listing_seq: 0,
            connections: None,
            access: None,
            accounts: None,
            usage_tab: accounts::Tab::Accounts,
            share: connection
                .as_ref()
                .filter(|_| view.kind == ViewKind::Reports)
                .cloned()
                .map(|connection| cx.new(|_| share_menu::ShareMenu::new(connection))),
            _share: None,
            connection,
            data: None,
            data_rev: 0,
            read_at: None,
            clock: Clock::default(),
            error: None,
            grouping: Grouping::Lead,
            team_menu: None,
            team_menu_dismissed: None,
            team_notices: Notices::default(),
            team_actions_in_flight: InFlight::default(),
            activity: activity::State::default(),
            axis: listing::Width::default(),
            // The agent card's Opened event sets the section its reader lists.
            section: AgentSection::default(),
            query: String::new(),
            search: None,
            find: None,
            open: None,
            copied: false,
            shelf: skills::Shelf::default(),
            runtime_skill: None,
            audience: None,
            audience_menu: false,
            audience_menu_dismissed: None,
            split: listing::Width::default(),
            selection: RefCell::default(),
            reports,
            additions: additions::State::default(),
            conversations: conversation::RetainedConversations::new(
                conversation::RETAINED_CONVERSATION_CAP,
            ),
            conversation: None,
            visible: Rc::new(Cell::new(true)),
            documents: documents::State::default(),
            sheets: None,
            code_pane_id,
            code_repos: None,
            code: None,
            videos: None,
            video: Default::default(),
            plans: None,
            interactions: None,
            reviews: None,
            bound_agent: None,
            shown: Shown::Records,
            quick: false,
            from_interactions: false,
            leave_warned: false,
            held: false,
            _updates: None,
            _search: Vec::new(),
            view,
        };
        // Share may open by itself, once a share is refused for want of Pro or
        // Pro turns on: the reader's other bar menus close then, as a press on
        // Share closes them.
        pane._share = pane.share.clone().map(|share| {
            cx.observe(&share, |pane, share, cx| {
                if share.read(cx).is_open() {
                    documents::close_menu(pane, cx);
                }
                cx.notify();
            })
        });
        if let Some(share) = &pane.share {
            pane._search
                .push(cx.subscribe(share, |_, _, _: &share_menu::Connect, cx| {
                    cx.emit(ViewEvent::Connect)
                }));
            pane._search.push(
                cx.subscribe(share, |pane, _, share_menu::Save(format), cx| {
                    if format.is_none() {
                        documents::save(pane, cx);
                    }
                }),
            );
        }
        // Another pane opened a record: a record list marks which were
        // opened, an open record does not.
        pane._search
            .push(cx.observe_global::<seen::Opened>(|pane: &mut Self, cx| {
                if pane.visible.get()
                    && pane.view.kind == ViewKind::Reports
                    && pane.shown == Shown::Records
                    && pane.reports.open.is_none()
                {
                    cx.notify();
                }
            }));
        // Something archived or restored in any pane leaves or rejoins a list.
        pane._search.push(
            cx.observe_global::<archive::Archived>(|pane: &mut Self, cx| {
                if pane.visible.get()
                    && pane.view.kind == ViewKind::Reports
                    && pane.shown == Shown::Records
                    && pane.reports.open.is_none()
                {
                    cx.notify();
                }
            }),
        );
        // A picture taken of a document in any pane goes on its card.
        pane._search
            .push(cx.observe_global::<pictures::Taken>(|pane: &mut Self, cx| {
                if pane.visible.get()
                    && pane.view.kind == ViewKind::Reports
                    && pane.shown == Shown::Records
                    && pane.reports.open.is_none()
                {
                    cx.notify();
                }
            }));
        // A pin added or removed in any pane reorders the lists showing it.
        pane._search
            .push(cx.observe_global::<pins::Pinned>(|pane: &mut Self, cx| {
                if pane.visible.get()
                    && pane.view.kind == ViewKind::Reports
                    && pane.shown == Shown::Records
                    && pane.reports.open.is_none()
                {
                    cx.notify();
                }
            }));
        // An agent that is no longer running ends the question to stop it. A
        // hidden pane draws a changed roster when it shows.
        let mut drawn = pane.agents.revision();
        let mut was_away = pane.agents.away().is_some();
        pane._search
            .push(cx.observe_global::<agent_status::Sources>(move |pane, cx| {
                pane.follow_listing(cx);
                if let Some(card) = &pane.bound_agent {
                    card.update(cx, |card, _| card.follow_stop());
                }
                if let Some(menu) = &mut pane.team_menu
                    && let Some((name, registration)) = &menu.stopping
                    && !stop_stands(&pane.agents, name, registration.as_deref())
                {
                    menu.stopping = None;
                }
                // Also a read that changes nothing says how an agent is now.
                let (went, ended) = pane.with_notices(cx, Notices::read);
                for (name, id) in ended {
                    pane.ask_how_it_ended(name, id, cx);
                }
                if went && pane.visible.get() {
                    cx.notify();
                }
                let now = pane.agents.revision();
                if std::mem::replace(&mut drawn, now) != now {
                    if let Some(repos) = pane.code_repos.clone() {
                        let agents = pane.code_agents();
                        repos.update(cx, |repos, cx| repos.update_agents(agents, cx));
                    }
                    let away = pane.agents.away().is_some();
                    if std::mem::replace(&mut was_away, away)
                        && !away
                        && pane.shown == Shown::Videos
                    {
                        pane.list_videos(cx);
                    }
                    if pane.visible.get() {
                        cx.notify();
                    }
                }
            }));
        // Remove this pane's registered workspace folders from the shared Code
        // store on close without starting a new scan.
        cx.on_release(|pane: &mut Self, cx| {
            pane.reports.waiting.pictures.release(cx);
            if let Some(repos) = &pane.code_repos {
                let id = pane.code_pane_id;
                repos.update(cx, |repos, _| repos.unregister_pane(id));
            }
        })
        .detach();
        if pane.connection.is_none() && pane.view.registration_id.is_some() {
            pane.error = Some("This saved agent view requires its original profile.");
            return pane;
        }
        if let Some(connection) = &pane.connection
            && !pane.agents.belongs_to(connection.identity())
        {
            pane.error = Some("This view is unavailable for the original profile.");
            return pane;
        }
        if pane.view.kind == ViewKind::Agent
            && let Some(connection) = &pane.connection
        {
            if !pane.view.is_valid() || pane.view.registration_id.is_none() {
                pane.error = Some("Reopen this agent from the profile's Team view.");
                return pane;
            }
            let connection = connection.clone();
            let visible = pane.visible.clone();
            let agents = pane.agents.clone();
            let card =
                cx.new(|cx| bound_agent::Card::new(connection, agents, &pane.view, visible, cx));
            // A chosen skill or policy opens in this pane's reader, in place of
            // the card until the person goes back.
            pane._search.push(
                cx.subscribe(&card, |pane, _, opened: &bound_agent::Opened, cx| {
                    pane.section = opened.section;
                    pane.data = Some(Data::Agent(Box::new(opened.agent.clone())));
                    pane.open(opened.target.clone(), cx);
                }),
            );
            pane._search.push(
                cx.subscribe(&card, |_, _, view: &bound_agent::RunView, cx| {
                    cx.emit(ViewEvent::RunView(view.0.clone()))
                }),
            );
            pane._search
                .push(cx.subscribe(&card, |pane, _, _: &Leave, cx| pane.leave(cx)));
            pane.bound_agent = Some(card);
            return pane;
        }
        let Some(connection) = pane.connection.clone() else {
            pane.error = Some("Choose a profile for this workspace to show this view.");
            return pane;
        };
        // A newly opened quick view can already be visible and never get a wake.
        pane.follow_listing(cx);
        if pane.view.kind == ViewKind::Team {
            return pane;
        }
        if pane.view.kind == ViewKind::Connections {
            let visible = pane.visible.clone();
            let agents = pane.agents.clone();
            let connections =
                cx.new(|cx| connections::Pane::new(connection, visible, agents, window, cx));
            pane._search
                .push(cx.subscribe(&connections, |pane, _, _: &Leave, cx| pane.leave(cx)));
            pane._search.push(cx.subscribe(
                &connections,
                |_, _, open: &connections::OpenKept, cx| {
                    cx.emit(ViewEvent::OpenLinkBeside(open.0.clone()))
                },
            ));
            // A refusal to leave clears once its action has its answer.
            pane._search.push(cx.observe(&connections, |pane, _, cx| {
                if pane.held {
                    cx.notify();
                }
            }));
            pane.connections = Some(connections);
            return pane;
        }
        // The Access view reads through its own pane, never the view source.
        if pane.view.kind == ViewKind::Access {
            let visible = pane.visible.clone();
            let agents = pane.agents.clone();
            let access = cx.new(|cx| access::Pane::new(connection, visible, agents, window, cx));
            pane._search
                .push(cx.subscribe(&access, |_, _, watch: &WatchBrowser, cx| {
                    cx.emit(ViewEvent::WatchBrowser(watch.clone()))
                }));
            pane._search
                .push(cx.subscribe(&access, |_, _, _: &KeysBack, cx| cx.emit(ViewEvent::Focus)));
            pane.access = Some(access);
            return pane;
        }
        // So does Usage, through its accounts.
        if pane.view.kind == ViewKind::Usage {
            let visible = pane.visible.clone();
            let agents = pane.agents.clone();
            let accounts = cx.new(|cx| accounts::Pane::new(connection, visible, agents, cx));
            pane._search.push(
                cx.subscribe(&accounts, |pane, _, show: &accounts::ShowTab, cx| {
                    pane.show_usage_tab(show.0, cx)
                }),
            );
            pane._search
                .push(cx.subscribe(&accounts, |_, _, _: &KeysBack, cx| {
                    cx.emit(ViewEvent::Focus)
                }));
            pane.accounts = Some(accounts);
            return pane;
        }
        if matches!(
            pane.view.kind,
            ViewKind::Skills | ViewKind::Policies | ViewKind::Reports
        ) {
            // Skills and Policies draw their search in their own frame.
            let kind = pane.view.kind;
            let field = cx.new(|cx| match kind {
                ViewKind::Reports => NameField::filter(window, cx),
                _ => NameField::bare_filter(window, cx),
            });
            pane._search
                .push(cx.subscribe(&field, move |pane, _, event, cx| {
                    match event {
                        NameEvent::Changed(query) => {
                            pane.query = query.clone();
                            cx.notify();
                        }
                        // Escape in Find agent closes the agent list, and in
                        // any of these fields leaves it: keys go back to the pane.
                        NameEvent::Cancel => {
                            if kind == ViewKind::Reports {
                                pane.reports.dismiss_agents();
                            }
                            cx.emit(ViewEvent::Focus);
                            cx.notify();
                        }
                        _ => {}
                    }
                }));
            pane.search = Some(field);
        }
        if pane.view.kind == ViewKind::Reports {
            let field = cx.new(|cx| NameField::bare_filter(window, cx));
            pane._search
                .push(cx.subscribe(&field, |pane, _, event, cx| match event {
                    NameEvent::Changed(query) => {
                        pane.reports.list.query = query.clone();
                        if matches!(pane.reports.query, views::ReportQuery::Responses(_)) {
                            inbox::searched(pane);
                        }
                        cx.notify();
                    }
                    // Escape in the search gives the keys back to the list.
                    NameEvent::Cancel => {
                        cx.emit(ViewEvent::Focus);
                        cx.notify();
                    }
                    _ => {}
                }));
            pane.find = Some(field);
        }
        // A library gathers many agents' previews and changes rarely;
        // everything else is live.
        let every = Duration::from_secs(match pane.view.kind {
            ViewKind::Skills | ViewKind::Policies => 30,
            // Its lines move a pixel in no less.
            ViewKind::Activity => 10,
            _ => 3,
        });
        let (wake, mut woken) = mpsc::unbounded();
        // Paused until the frame that places the pane says whether it can be
        // seen, and in which section, so a hidden window's pane reads nothing.
        match Source::start_paused(&connection, pane.request(), every, move || {
            let _ = wake.unbounded_send(());
        }) {
            Ok(source) => pane.source = Some(source),
            Err(_) => pane.error = Some(views::UNAVAILABLE),
        }
        pane._updates = Some(cx.spawn(async move |this, cx| {
            while woken.next().await.is_some() {
                let updated = this.update(cx, |pane, cx| {
                    let read = pane.source.as_ref().and_then(Source::take_read);
                    // An error from before the home went away goes: the
                    // profile's line says what holds now.
                    if pane.agents.away().is_some() && pane.error.take().is_some() {
                        cx.notify();
                    }
                    if let Some(read) = read {
                        // A read for an earlier request must not be shown
                        // under the new one.
                        if read.request != pane.request() {
                            return;
                        }
                        pane.list_result(Shown::Records, read.complete(), cx);
                        let Some((request, update)) = Source::display(read) else {
                            return;
                        };
                        let landed = update.is_ok() && pane.activity.landed();
                        let mut served = false;
                        let mut update = update;
                        if let Ok(Data::Document(document)) = &mut update {
                            served = pane.documents.take_error()
                                || pane.documents.loaded.as_ref() != Some(&document.metadata);
                            documents::serve(pane, document, cx);
                            // Drop the duplicate raw HTML/staged handle once `documents::serve`
                            // owns it so `pane.data` retains only metadata.
                            document.html = views::DocumentBody::default();
                        }
                        if matches!(request, Request::Document(_)) {
                            pane.documents.exact_error = update.as_ref().err().copied();
                            pane.documents.history_error = None;
                            pane.documents.pending_reveal_validation = false;
                        }
                        // A feed read under an open Document, kept apart so a
                        // good history check clears only its own error.
                        pane.documents.feed_error = match request {
                            Request::Reports(..) if pane.reports.open.is_some() => {
                                update.as_ref().err().copied()
                            }
                            _ => None,
                        };
                        let kept = pane
                            .documents
                            .history_error
                            .filter(|_| pane.reports.open.is_some());
                        let before_open = pane.reports.open.as_ref().map(|item| item.id);
                        let decisions_read =
                            update.is_ok() && matches!(request, Request::Decisions(_));
                        let queue_read = update.is_ok()
                            && request == Request::Decisions(views::decisions::DecisionQuery::Open);
                        let changed =
                            read_keeping(&mut pane.error, kept, update, |error, update| {
                                apply_read(
                                    &mut pane.data,
                                    error,
                                    &mut pane.read_at,
                                    &mut pane.reports,
                                    update,
                                )
                            });
                        if changed {
                            pane.follow_team_menu();
                            pane.data_rev = pane.data_rev.wrapping_add(1);
                        }
                        if queue_read {
                            decisions::clear_closed_notes(pane, cx);
                        }
                        if decisions_read {
                            decisions::pictures::answered(pane, cx);
                        }
                        if pane.visible.get()
                            && let Some(item) = pane.reports.open.clone()
                            && Some(item.id) != before_open
                            && matches!(item.content, views::ReportContent::Response { .. })
                        {
                            inbox::mark_seen(pane, &item, cx);
                        }
                        // Plans, interactions and sheets draw over a Reports
                        // pane's feed, which is kept and drawn on return.
                        let drawn = pane.feeds_drawn();
                        // A read that lands while hidden is kept and drawn on show.
                        if (served || changed || landed) && drawn && pane.visible.get() {
                            cx.notify();
                        }
                        if pane.visible.get()
                            && pane.shown == Shown::Records
                            && pane.reports.open.is_none()
                            && matches!(pane.reports.query, views::ReportQuery::Responses(_))
                        {
                            inbox::refreshed(pane, cx);
                        }
                        if pane.visible.get()
                            && pane.shown == Shown::Records
                            && pane.reports.open.is_none()
                        {
                            documents::check_pins(pane, cx);
                        }
                        pane.pace(cx);
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        }));
        pane
    }

    fn follow_listing(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.view.kind, ViewKind::Team | ViewKind::Reports) {
            return;
        }
        let Some(listing) = self
            .connection
            .as_ref()
            .and_then(|connection| self.agents.listing(connection))
        else {
            return;
        };
        if self.listing_seq == listing.seq {
            return;
        }
        self.listing_seq = listing.seq;
        if self.view.kind == ViewKind::Reports {
            let authors = match listing.views {
                Ok(views) if views.team.is_ok() => {
                    self.names_changed(&views.authors, cx);
                    Some(views.authors.clone())
                }
                _ => return,
            };
            if self.reports.authors != authors {
                self.reports.authors = authors;
                if matches!(self.reports.query, views::ReportQuery::Responses(_)) {
                    let page = match &self.data {
                        Some(Data::Reports(page)) => Some(page),
                        _ => None,
                    };
                    self.reports.choices(page);
                    if self.visible.get() {
                        cx.notify();
                    }
                }
            }
            return;
        }
        let changed = match listing.views {
            Err(error) if error.home_is_away() => self.error.take().is_some(),
            result => {
                let update = result
                    .map_err(|error| match error {
                        agent_interface_roster::profiles::Error::Invalid => views::UNREADABLE,
                        error => source::message(views::content::Error::Connection(error)),
                    })
                    .and_then(|views| views.team.clone().map(Data::Team));
                apply_read(
                    &mut self.data,
                    &mut self.error,
                    &mut self.read_at,
                    &mut self.reports,
                    update,
                )
            }
        };
        if changed {
            self.follow_team_menu();
            self.data_rev = self.data_rev.wrapping_add(1);
            if self.visible.get() {
                cx.notify();
            }
        }
    }

    fn request(&self) -> Request {
        match self.view.kind {
            ViewKind::Team => Request::Team,
            ViewKind::Activity => Request::Activity(self.activity.span()),
            ViewKind::Skills => Request::Skills,
            ViewKind::Policies => Request::Policies,
            ViewKind::Reports => reports_request(&self.reports),
            ViewKind::Connections => unreachable!("connections do not use the team content source"),
            ViewKind::Access => unreachable!("access reads through its own pane"),
            ViewKind::Usage => unreachable!("usage reads through its accounts pane"),
            // A profile's agent card reads through its own connection.
            ViewKind::Agent => unreachable!("agent cards have no view source"),
        }
    }

    /// Open on `section`, as the new-pane chooser or a saved feed asks.
    pub(super) fn open_section(
        &mut self,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = match section {
            Section::Plans => return self.show_plans(cx),
            Section::Interactions => return self.show_interactions(window, cx),
            Section::Reviews => return self.show_reviews(cx),
            Section::Sheets => return self.show_sheets(window, cx),
            Section::Code => return self.show_code(window, cx),
            Section::Videos => return self.show_videos(window, cx),
            Section::Waiting => views::ReportQuery::Waiting,
            Section::Responses => views::ReportQuery::Responses(None),
            Section::Documents => views::ReportQuery::Documents(None, None),
        };
        self.show_records(query, cx);
    }

    /// Show Waiting on You, on `decision` when one is named.
    pub(super) fn show_waiting(
        &mut self,
        decision: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.reports.waiting;
        match decision {
            Some(id) => state.point_at(id),
            None if state.history => state.show_history(false),
            None => {}
        }
        self.open_section(Section::Waiting, window, cx);
    }

    /// Open on what a new pane chose. A document or sheet opens as a link to
    /// it would from Waiting on You.
    pub(super) fn open_on(
        &mut self,
        opening: Opening,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match opening {
            Opening::Section(section) => self.open_section(section, window, cx),
            Opening::Link(link) => decisions::open_link(self, &link, window, cx),
        }
    }

    /// Show a record feed from its first page.
    fn show_records(&mut self, query: views::ReportQuery, cx: &mut Context<Self>) {
        self.select_records(query, cx);
        self.keep_feed(cx);
        // Asked for while paused, the feed is read once, now.
        self.pace(cx);
    }

    /// [`Self::show_records`], leaving the view source paused and the feed
    /// unkept so callers can finish setting up an opened record before
    /// [`Self::keep_feed`] and [`Self::pace`].
    fn select_records(&mut self, query: views::ReportQuery, cx: &mut Context<Self>) {
        // A link chosen in Waiting on You and not yet open stays closed.
        self.reports.waiting.drop_links();
        self.plans_shown(false, cx);
        self.interactions_shown(false, cx);
        self.reviews_shown(false, cx);
        self.sheets_shown(false, cx);
        self.code_shown(false, cx);
        self.leave_videos(cx);
        let section = std::mem::discriminant(&query);
        let entered =
            self.shown != Shown::Records || std::mem::discriminant(&self.reports.query) != section;
        self.shown = Shown::Records;
        if entered && matches!(query, views::ReportQuery::Responses(_)) {
            self.reports.inbox.enter();
        } else if self.reports.query != query {
            // Back to the newest responses from an older page.
            self.reports.inbox.leave_page();
        }
        // Each list's search, shelf and writer are its own: another list,
        // or the same one entered again, starts without them.
        if entered {
            self.reports.list.reset();
            self.reports.inbox.finding = false;
            if let Some(field) = &self.find {
                field.update(cx, |field, cx| field.clear(cx));
            }
        }
        self.reports.query = query;
        self.reports.previous.clear();
        if let Some(source) = &self.source {
            source.set_active(false);
        }
        self.leave_reader(cx);
    }

    /// Keep the feed shown in a Documents/Sheets pane so it reopens there,
    /// and say so to the window, which saves it.
    fn keep_feed(&mut self, cx: &mut Context<Self>) {
        if self.quick || self.view.kind != ViewKind::Reports {
            return;
        }
        let feed = match self.shown {
            Shown::Records if matches!(self.reports.query, views::ReportQuery::Documents(..)) => {
                Some(Section::Documents)
            }
            Shown::Sheets => Some(Section::Sheets),
            Shown::Code => Some(Section::Code),
            Shown::Videos => Some(Section::Videos),
            _ => return,
        };
        if self.view.feed != feed {
            self.view.feed = feed;
            cx.emit(ViewEvent::Feed);
        }
    }

    /// Show a section other than a record feed, leaving any open record and
    /// asking for the feed again; paused meanwhile, it reads at most once.
    fn switch_section(&mut self, shown: Shown, cx: &mut Context<Self>) {
        // A link chosen in Waiting on You and not yet open stays closed.
        self.reports.waiting.drop_links();
        // Chosen again, Videos keeps its open video; a Document's ends.
        if (self.shown, shown) != (Shown::Videos, Shown::Videos) {
            self.leave_videos(cx);
        }
        self.shown = shown;
        if let Some(source) = &self.source {
            source.set_active(false);
        }
        self.leave_reader(cx);
        self.pace(cx);
        self.keep_feed(cx);
    }

    /// Start a new visit to Responses so previously read items move from
    /// Unread to All on reopen, and drop any in-flight link or correction from
    /// the prior visit.
    pub(super) fn enter_responses(&mut self, cx: &mut Context<Self>) {
        self.reports.waiting.drop_links();
        let cancelled = self.reports.opening.take().is_some();
        self.reports.inbox.enter();
        if cancelled {
            self.refetch(false, cx);
        }
    }

    /// Whether the pane draws its view source's read.
    fn feeds_drawn(&self) -> bool {
        match self.view.kind {
            ViewKind::Reports => self.shown == Shown::Records && !self.reports.waiting.linking,
            _ => true,
        }
    }

    /// Show a tab of the Usage view.
    pub(super) fn show_usage_tab(&mut self, tab: accounts::Tab, cx: &mut Context<Self>) {
        if self.accounts.is_none() || self.usage_tab == tab {
            return;
        }
        self.usage_tab = tab;
        if let Some(accounts) = &self.accounts {
            accounts.update(cx, |accounts, cx| {
                accounts.set_tab(tab, cx);
                accounts.wake(cx);
            });
        }
        cx.notify();
    }

    /// Sign `agent` in on `machine` from its pane, in the Usage view's
    /// sign-in dialog.
    pub(super) fn sign_in_agent(
        &mut self,
        agent: &str,
        machine: &str,
        runtime: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(accounts) = &self.accounts {
            accounts.update(cx, |accounts, cx| {
                accounts.sign_in_agent(agent, machine, runtime, window, cx)
            });
        }
    }

    /// Show the account `id` of `machine` in the Usage view.
    pub(super) fn show_account(&mut self, machine: String, id: String, cx: &mut Context<Self>) {
        if let Some(accounts) = &self.accounts {
            accounts.update(cx, |accounts, cx| accounts.show_account(machine, id, cx));
        }
    }

    /// Read the view source only while the pane can be seen and draws it.
    fn pace(&mut self, cx: &mut Context<Self>) {
        self.follow_list(true, cx);
        if let Some(source) = &self.source {
            source.set_active(self.visible.get() && self.feeds_drawn());
        }
    }

    /// Close the open record, and with it a Document's page and its work,
    /// as every section switch does, and read for the section shown.
    fn leave_reader(&mut self, cx: &mut Context<Self>) {
        if self.shown != Shown::Videos {
            self.leave_videos(cx);
        }
        leave(&mut self.documents, &mut self.reports);
        self.reports.dismiss_agents();
        self.from_interactions = false;
        self.leave_warned = false;
        self.refetch(true, cx);
    }

    /// Plans read Core only while their section is selected.
    fn plans_shown(&self, shown: bool, cx: &mut Context<Self>) {
        if let Some(plans) = &self.plans {
            plans.update(cx, |plans, cx| plans.set_shown(shown, cx));
        }
    }

    /// Whether the Sheets section is selected; only then does its shelf
    /// redraw by itself.
    fn sheets_shown(&self, shown: bool, cx: &mut Context<Self>) {
        if let Some(sheets) = &self.sheets {
            sheets.update(cx, |sheets, cx| sheets.set_shown(shown, cx));
        }
    }

    /// Local agents for the Code store: known and empty when the pane has no
    /// Core connection, otherwise the bound roster's last known local agents
    /// (`None` before any roster read has succeeded).
    fn code_agents(&self) -> Option<Vec<agent_status::LocalAgent>> {
        if self.connection.is_none() {
            Some(Vec::new())
        } else {
            self.agents.local_agents()
        }
    }

    /// Notify the Code list view and shared repository store when this pane
    /// shows or hides its Code section; hiding resets pane-local list state
    /// while leaving registered folders intact until close. Deferred past the
    /// current update so reading workspace folders through `self.folders` never
    /// re-enters `Browser` while it is being updated.
    fn code_shown(&self, shown: bool, cx: &mut Context<Self>) {
        if let Some(code) = &self.code {
            code.update(cx, |code, cx| code.set_shown(shown, cx));
        }
        if !shown || self.code_repos.is_none() {
            return;
        }
        let pane = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = pane.update(cx, |pane, cx| {
                if pane.shown != Shown::Code || !pane.visible.get() {
                    return;
                }
                let Some(repos) = pane.code_repos.clone() else {
                    return;
                };
                let pane_id = pane.code_pane_id;
                let folders = (pane.folders)(cx);
                let agents = pane.code_agents();
                repos.update(cx, |repos, cx| {
                    repos.pane_shown(pane_id, folders, agents, cx);
                });
            });
        });
    }

    fn show_plans(&mut self, cx: &mut Context<Self>) {
        self.interactions_shown(false, cx);
        self.reviews_shown(false, cx);
        self.sheets_shown(false, cx);
        self.code_shown(false, cx);
        let Some(connection) = &self.connection else {
            return;
        };
        let source = plans::Source(connection.clone());
        if !source.belongs_to(&self.agents) {
            return;
        }
        self.switch_section(Shown::Plans, cx);
        match &self.plans {
            Some(_) => self.plans_shown(true, cx),
            None => {
                let visible = self.visible.clone();
                let agents = self.agents.clone();
                let plans = cx.new(|cx| plans::Plans::new(source, agents, visible, cx));
                self._search
                    .push(cx.subscribe(&plans, |pane, _, read: &lists::ListRead, cx| {
                        pane.list_result(Shown::Plans, read.0, cx);
                    }));
                self._search
                    .push(cx.observe(&plans, |_, _, cx| cx.notify()));
                self.plans = Some(plans);
            }
        }
        cx.notify();
    }

    /// Show Plans, on `author`'s plan, at `node` when given.
    pub(super) fn show_plan_of(
        &mut self,
        author: String,
        node: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.show_plans(cx);
        if let Some(plans) = self.plans.clone()
            && self.shown == Shown::Plans
        {
            plans.update(cx, |plans, cx| plans.reveal(author, node, cx));
        }
    }

    fn show_sheets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = &self.connection else {
            return;
        };
        let source = sheets::Source(connection.clone());
        if !source.belongs_to(&self.agents) {
            return;
        }
        self.interactions_shown(false, cx);
        self.reviews_shown(false, cx);
        self.code_shown(false, cx);
        self.plans_shown(false, cx);
        if self.sheets.is_none() {
            let visible = self.visible.clone();
            let agents = self.agents.clone();
            let sheets = cx.new(|cx| sheets::Sheets::new(source, agents, visible, window, cx));
            self._search.push(
                cx.subscribe(&sheets, |pane, _, read: &lists::ListRead, cx| {
                    pane.list_result(Shown::Sheets, read.0, cx);
                }),
            );
            // An opened workbook trades the section bar for its own.
            self._search.push(cx.observe(&sheets, |pane, _, cx| {
                pane.follow_list(true, cx);
                cx.notify();
            }));
            self._search
                .push(cx.subscribe(&sheets, |pane, _, _: &Leave, cx| pane.leave(cx)));
            let share = sheets.read(cx).share.clone();
            self._search
                .push(cx.subscribe(&share, |_, _, _: &share_menu::Connect, cx| {
                    cx.emit(ViewEvent::Connect)
                }));
            self.sheets = Some(sheets);
        }
        self.switch_section(Shown::Sheets, cx);
        self.sheets_shown(true, cx);
        cx.notify();
    }

    fn show_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.interactions_shown(false, cx);
        self.reviews_shown(false, cx);
        self.plans_shown(false, cx);
        self.sheets_shown(false, cx);
        self.switch_section(Shown::Code, cx);
        if self.code.is_none() {
            let origin = self
                .connection
                .as_ref()
                .map(|connection| seen::origin_key(connection.identity()))
                .unwrap_or_default();
            let repos = self
                .code_repos
                .clone()
                .unwrap_or_else(|| code::shared(origin, cx));
            let visible = self.visible.clone();
            let (connection, agents) = (self.connection.clone(), self.agents.clone());
            let code = cx.new(|cx| {
                code::Code::new(repos.clone(), visible, window, cx)
                    .asking_through(connection, agents)
            });
            self._search.push(cx.observe(&code, |pane, _, cx| {
                if pane.visible.get() && pane.shown == Shown::Code {
                    cx.notify();
                }
            }));
            self._search
                .push(cx.subscribe(&code, |pane, _, _: &Leave, cx| pane.leave(cx)));
            self.code_repos = Some(repos);
            self.code = Some(code);
        }
        self.code_shown(true, cx);
        cx.notify();
    }

    /// Its Videos, made when first asked for: the list, and the player that a
    /// Document opens too.
    fn videos(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<videos::Videos>> {
        let connection = self
            .connection
            .clone()
            .filter(|connection| self.agents.belongs_to(connection.identity()))?;
        if self.videos.is_none() {
            let client = agent_interface_roster::videos::Client::bound(connection.clone());
            let (agents, visible) = (self.agents.clone(), self.visible.clone());
            let videos = cx.new(|cx| {
                videos::Videos::new(Arc::new(client), window, cx)
                    .asking_through(connection, agents, visible)
            });
            self.video = videos.read(cx).placing.clone();
            self._search
                .push(cx.observe(&videos, |_, _, cx| cx.notify()));
            self._search
                .push(cx.subscribe(&videos, |pane, _, _: &Leave, cx| pane.leave(cx)));
            self._search
                .push(cx.subscribe(&videos, |_, _, _: &videos::Pressed, cx| {
                    cx.emit(ViewEvent::Focus)
                }));
            self.videos = Some(videos);
        }
        self.videos.clone()
    }

    /// Its Videos while they have the pane: the list, or a video opened from
    /// the Document that is under it.
    fn videos_shown(&self, cx: &gpui::App) -> Option<Entity<videos::Videos>> {
        self.videos
            .clone()
            .filter(|videos| self.shown == Shown::Videos || videos.read(cx).opened().is_some())
    }

    fn show_videos(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.videos(window, cx).is_none() {
            return;
        }
        self.interactions_shown(false, cx);
        self.reviews_shown(false, cx);
        self.plans_shown(false, cx);
        self.sheets_shown(false, cx);
        self.code_shown(false, cx);
        self.switch_section(Shown::Videos, cx);
        self.list_videos(cx);
        cx.notify();
    }

    /// Show Videos with the version `revision_id` of `video_id` open, or
    /// without one its latest.
    fn show_video(
        &mut self,
        video_id: &str,
        revision_id: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(videos) = self.videos(window, cx) else {
            return;
        };
        self.show_videos(window, cx);
        videos.update(cx, |videos, cx| {
            videos.seek(video_id, revision_id, window, cx)
        });
    }

    /// Tell the Videos list that it is on screen, unless the pane cannot be
    /// seen: then [`Self::wake`] does once it can.
    fn list_videos(&self, cx: &mut Context<Self>) {
        if self.visible.get()
            && let (Some(videos), Some(connection)) = (&self.videos, &self.connection)
        {
            videos.update(cx, |videos, cx| videos.shown(connection, cx));
        }
    }

    /// Something else takes the pane from Videos or from the Document that
    /// opened one, or the pane is closed.
    pub(super) fn leave_videos(&self, cx: &mut Context<Self>) {
        if let Some(videos) = &self.videos {
            videos.update(cx, |videos, cx| videos.leave(cx));
        }
    }

    fn interactions_shown(&self, shown: bool, cx: &mut Context<Self>) {
        if let Some(view) = &self.interactions {
            view.update(cx, |view, cx| view.set_shown(shown, cx));
        }
    }

    /// Whether the Reviews section is selected; it reads Core only then.
    fn reviews_shown(&self, shown: bool, cx: &mut Context<Self>) {
        if let Some(reviews) = &self.reviews {
            reviews.update(cx, |reviews, cx| reviews.set_shown(shown, cx));
        }
    }

    /// Show the profile's reviews, when its service keeps them.
    fn show_reviews(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self
            .connection
            .clone()
            .filter(|connection| connection.reviews_listed())
        else {
            return;
        };
        self.switch_section(Shown::Reviews, cx);
        self.plans_shown(false, cx);
        self.interactions_shown(false, cx);
        self.sheets_shown(false, cx);
        self.code_shown(false, cx);
        if self.reviews.is_none() {
            let visible = self.visible.clone();
            self.reviews = Some(cx.new(|cx| reviews::Reviews::new(connection, visible, cx)));
        } else {
            self.reviews_shown(true, cx);
        }
        cx.notify();
    }

    /// Open the messages of the agent whose author ID is `author_id`, in
    /// Interactions, from a past decision: backing out of it comes back.
    fn messages_with(&mut self, author_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.show_interactions(window, cx);
        if let Some(view) = self
            .interactions
            .clone()
            .filter(|_| self.shown == Shown::Interactions)
        {
            view.update(cx, |view, cx| view.open_agent_returning(author_id, cx));
        }
    }

    /// Open the one answer `page` holds over the Responses feed, as a link to
    /// it asks, from Interactions when `from_interactions`; whether it held one.
    fn open_linked(
        &mut self,
        page: views::ReportPage,
        from_interactions: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(item) = page.items.first().cloned() else {
            return false;
        };
        if from_interactions && let Some(view) = &self.interactions {
            view.update(cx, |view, cx| view.hide_for_record(cx));
        }
        // An answer's own list is not shown; it opens over its feed, read once
        // installed.
        self.select_records(views::ReportQuery::Responses(None), cx);
        inbox::mark_seen(self, &item, cx);
        self.reports.open = Some(item);
        // Opened from Interactions, the pane still reopens there.
        self.from_interactions = from_interactions;
        self.keep_feed(cx);
        self.data = Some(Data::Reports(page));
        self.data_rev = self.data_rev.wrapping_add(1);
        self.read_at = Some(std::time::Instant::now());
        // Follow the opened record so its updates are kept.
        self.refetch(false, cx);
        self.pace(cx);
        true
    }

    fn show_interactions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = &self.connection else {
            return;
        };
        let source = interactions::Source(connection.clone());
        if !source.belongs_to(&self.agents) {
            return;
        }
        self.switch_section(Shown::Interactions, cx);
        self.reviews_shown(false, cx);
        self.plans_shown(false, cx);
        self.sheets_shown(false, cx);
        self.code_shown(false, cx);
        if self.interactions.is_none() {
            let visible = self.visible.clone();
            // A linked answer is read through the same connection as the history.
            let answers = source.clone();
            let view = cx.new(|cx| {
                interactions::Interactions::new(source, visible, self.agents.clone(), window, cx)
            });
            self._search.push(cx.observe(&view, |_, _, cx| cx.notify()));
            self._search
                .push(cx.subscribe(&view, |_, _, _: &KeysBack, cx| cx.emit(ViewEvent::Focus)));
            self._search.push(
                cx.subscribe(&view, |pane, _, _: &interactions::Returned, cx| {
                    if pane.shown == Shown::Interactions {
                        pane.show_records(views::ReportQuery::Waiting, cx);
                    }
                }),
            );
            self._search.push(cx.subscribe(
                &view,
                move |_, _, event: &interactions::Answer, cx| {
                    let interactions::Answer {
                        id,
                        request,
                        epoch,
                        verified_seq,
                        anchor,
                    } = event;
                    let source = answers.clone();
                    let id = *id;
                    let request = *request;
                    let epoch = *epoch;
                    let verified_seq = *verified_seq;
                    let anchor = anchor.clone();
                    let worker = cx
                        .background_executor()
                        .spawn(async move { source.answer(id) });
                    cx.spawn(async move |this, cx| {
                        let result = worker.await;
                        let _ = this.update(cx, |pane, cx| match result {
                            Ok(page) => {
                                if pane.visible.get()
                                    && pane.shown == Shown::Interactions
                                    && pane.interactions.as_ref().is_some_and(|view| {
                                        view.read(cx).is_selected(&anchor, request, epoch)
                                    })
                                {
                                    if let Some(view) = &pane.interactions {
                                        view.update(cx, |view, cx| view.link_verified(cx));
                                    }
                                    pane.open_linked(page, true, cx);
                                }
                            }
                            Err(error) => {
                                if let Some(view) = &pane.interactions {
                                    view.update(cx, |view, cx| {
                                        view.link_failed(
                                            error,
                                            request,
                                            epoch,
                                            &anchor,
                                            verified_seq,
                                            cx,
                                        )
                                    });
                                }
                            }
                        });
                    })
                    .detach();
                },
            ));
            self.interactions = Some(view);
        } else {
            self.interactions_shown(true, cx);
        }
        cx.notify();
    }

    /// Ask the worker for the current request now. `clear` drops data that
    /// would be wrong under the new request, such as another range's totals.
    fn refetch(&mut self, clear: bool, cx: &mut Context<Self>) {
        if self.view.kind == ViewKind::Team {
            self.agents.read_now();
            return;
        }
        // A pinned-Document check made before is not for what is read next.
        self.reports.pin_check = None;
        self.reports.pin_check_again = false;
        if clear {
            self.reports.waiting.drop_links();
            self.reports.choices(None);
            self.data = None;
            self.data_rev = self.data_rev.wrapping_add(1);
            // Without a worker nothing will arrive, so keep saying why.
            if self.source.is_some() {
                self.error = None;
                self.documents.exact_error = None;
                self.documents.history_error = None;
                self.documents.feed_error = None;
                self.documents.pending_reveal_validation = false;
            }
        }
        self.follow_list(false, cx);
        if let Some(source) = &self.source {
            source.set_request(self.request());
        }
        // A hidden pane is drawn afresh when shown.
        if self.visible.get() {
            cx.notify();
        }
    }

    /// The documents the shown list can open, in its order.
    fn targets(&self) -> Vec<Target> {
        match &self.data {
            Some(Data::Skills(library)) => skills::targets(self, library),
            Some(Data::Policies(library)) => policies::targets(self, library),
            Some(Data::Agent(agent)) => agent::targets(self, agent),
            _ => Vec::new(),
        }
    }

    /// Open `target` in the reader. A skill's SKILL.md and a catalog policy's
    /// text are read from their snapshots off the UI thread, and so is an
    /// amendment's text in Policies; any other policy shows the text Core
    /// listed with it.
    fn open(&mut self, target: Target, cx: &mut Context<Self>) {
        if self.editing_policy() {
            return;
        }
        if let Target::Policy(path) = &target
            && let Some(Data::Policies(library)) = &self.data
            && let Some(source) = library
                .all()
                .into_iter()
                .find(|source| source.path.as_ref() == path)
        {
            self.open_policy(source.clone(), cx);
            return;
        }
        if let Target::Policy(path) = &target
            && let Some(Data::Agent(agent)) = &self.data
            && let Some(Ok(brief)) = &agent.brief
            && let Some(source) = brief
                .sources
                .iter()
                .find(|source| source.path.as_ref() == path)
        {
            self.open_policy(source.clone(), cx);
            return;
        }
        self.open_with_skill(target, None, cx);
    }

    fn open_policy(&mut self, source: views::Source, cx: &mut Context<Self>) {
        if self.editing_policy() {
            return;
        }
        let Some(connection) = &self.connection else {
            return;
        };
        let bound = bound_snapshot::Open::capture_policy(connection, source);
        let initial = bound
            .policy()
            .and_then(|source| source.text.clone())
            .map(Ok);
        let target = Target::Policy(
            bound
                .policy()
                .map(|source| source.path.to_string())
                .unwrap_or_default(),
        );
        self.open = Some(Open {
            target,
            bound: Some(bound),
            text: initial,
            removal: Default::default(),
            policy_mode: None,
        });
        self.load_bound_snapshot(cx);
    }

    fn open_with_skill(
        &mut self,
        target: Target,
        captured: Option<Option<views::Skill>>,
        cx: &mut Context<Self>,
    ) {
        // Its shelf is listed beside it, whichever list opened it.
        if let (Target::Skill(path), Some(Data::Skills(library))) = (&target, &self.data)
            && let Some(shelf) = skills::shelf_of(self, library, path)
        {
            self.shelf = shelf;
        }
        let bound = self.connection.as_ref().and_then(|connection| {
            let Target::Skill(path) = &target else {
                return None;
            };
            let record = match &captured {
                Some(record) => record.as_ref(),
                None => match &self.data {
                    Some(Data::Skills(library)) => {
                        library.store.items.iter().find(|skill| &skill.path == path)
                    }
                    Some(Data::Agent(agent)) => agent
                        .skills
                        .as_ref()
                        .and_then(|loadout| loadout.as_ref().ok())
                        .and_then(|loadout| {
                            loadout.skills.iter().find(|skill| &skill.path == path)
                        }),
                    _ => None,
                },
            };
            Some(bound_snapshot::Open::capture_skill(connection, record))
        });
        self.open = Some(Open {
            target,
            bound,
            text: None,
            removal: Default::default(),
            policy_mode: None,
        });
        self.load_bound_snapshot(cx);
    }

    fn load_bound_snapshot(&mut self, cx: &mut Context<Self>) {
        // Only Policies lists an amendment without its text; an agent's brief
        // gives the text of each amendment applied to it, and of no other.
        let connection = self
            .connection
            .clone()
            .filter(|_| matches!(self.data, Some(Data::Policies(_))));
        let Some(open) = &mut self.open else {
            cx.notify();
            return;
        };
        let Some(bound) = &open.bound else {
            cx.notify();
            return;
        };
        let kind = bound.kind();
        let artifact = bound.artifact.clone();
        if kind == agent_interface_roster::library_snapshots::Kind::Policy && artifact.is_none() {
            // Only a policy has a snapshot. An amendment is listed without
            // its text, which is read now, off the UI thread.
            let amendment = bound
                .policy()
                .filter(|source| source.kind == views::SourceKind::Amendment)
                .map(|source| source.name.clone());
            match (amendment, connection) {
                (Some(name), Some(connection)) if open.text.is_none() => {
                    let ticket = bound.ticket();
                    let read_ticket = ticket.clone();
                    let read = cx.background_executor().spawn(async move {
                        views::amendment_text(&connection, &name, &|| {
                            read_ticket.load(std::sync::atomic::Ordering::Acquire)
                        })
                    });
                    cx.spawn(async move |this, cx| {
                        let result = read.await;
                        let _ = this.update(cx, |pane, cx| {
                            if let Some(open) = &mut pane.open
                                && open
                                    .bound
                                    .as_ref()
                                    .is_some_and(|bound| bound.accepts(&ticket))
                            {
                                open.text = Some(result.map(Into::into));
                                if pane.visible.get() {
                                    cx.notify();
                                }
                            }
                        });
                    })
                    .detach();
                }
                _ => {
                    open.text
                        .get_or_insert(Err(bound_snapshot::missing_snapshot(kind)));
                }
            }
            cx.notify();
            return;
        }
        let ticket = bound.ticket();
        let read_ticket = ticket.clone();
        let revision = bound
            .policy()
            .and_then(|source| source.latest_revision_id.clone());
        let read = cx.background_executor().spawn(async move {
            bound_snapshot::read(kind, artifact, revision.as_deref(), &read_ticket)
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |pane, cx| {
                if let Some(open) = &mut pane.open
                    && let Some(bound) = &mut open.bound
                    && bound.accepts(&ticket)
                {
                    open.text = Some(match result {
                        Ok(snapshot) => {
                            let text = snapshot
                                .content
                                .clone()
                                .ok_or_else(|| bound_snapshot::missing_source(bound.kind()));
                            bound.snapshot = Some(snapshot);
                            text.map(Into::into)
                        }
                        Err(error) => Err(error),
                    });
                    if pane.visible.get() {
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Leave the view for the new-pane chooser, as its bar's grid button does.
    /// Workbook feedback not yet sent keeps the pane, on Sheets, saying why.
    fn leave(&mut self, cx: &mut Context<Self>) {
        // A quick view is kept when it closes: nothing is lost.
        if self.quick {
            cx.emit(ViewEvent::Leave);
            return;
        }
        // A connection action still waiting for its answer keeps the pane.
        if self
            .connections
            .as_ref()
            .is_some_and(|pane| !pane.read(cx).can_leave())
        {
            self.held = true;
            cx.notify();
            return;
        }
        if let Some(sheets) = self.sheets.clone()
            && !sheets.update(cx, |sheets, cx| sheets.can_leave(cx))
        {
            if self.shown != Shown::Sheets {
                self.code_shown(false, cx);
                self.switch_section(Shown::Sheets, cx);
                self.sheets_shown(true, cx);
            }
            cx.notify();
            return;
        }
        // A conversation's draft or undelivered message is lost with the
        // pane: say so once, and leave when asked again.
        if !std::mem::take(&mut self.leave_warned) && self.unfinished(cx) {
            self.leave_warned = true;
            cx.notify();
            return;
        }
        cx.emit(ViewEvent::Leave);
    }

    /// Whether leaving would lose work: a conversation's draft or message
    /// not yet delivered, a document's, a workbook's or one about code or a video.
    fn unfinished(&self, cx: &gpui::App) -> bool {
        self.conversations
            .values()
            .any(|conversation| conversation.read(cx).unfinished(cx))
            || self
                .sheets
                .as_ref()
                .is_some_and(|sheets| sheets.read(cx).unfinished(cx))
            || self
                .other_chats(cx)
                .any(|conversation| conversation.read(cx).unfinished(cx))
    }

    /// Close the open record, back to the list it came from, or to
    /// Interactions when it was opened from there.
    pub(super) fn close_record(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_warned = false;
        self.documents.clear();
        self.reports.open = None;
        if std::mem::take(&mut self.from_interactions) {
            self.show_interactions(window, cx);
        } else {
            self.refetch(true, cx);
        }
    }

    /// Escape at a view's top level leaves it; returns whether `key` did.
    fn leave_on(&mut self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        if key.key != "escape" || key.modifiers.modified() {
            return false;
        }
        self.leave(cx);
        true
    }

    /// Ask to delete the open policy, or restore its default, or stop
    /// asking.
    fn ask_removal(&mut self, asking: bool, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open
            && open.policy_mode.is_none()
            && !open.removal.sending
        {
            open.removal = policies::Removal {
                asking,
                ..Default::default()
            };
            cx.notify();
        }
    }

    /// Delete the open policy, or restore its default, off the UI thread.
    /// A retired policy closes; a restored one shows the default text
    /// Core answered with. The list is read again either way.
    fn remove_policy(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(bound) = &open.bound else {
            return;
        };
        let Some(artifact) = bound.artifact.clone() else {
            return;
        };
        if open.removal.sending || open.policy_mode.is_some() {
            return;
        }
        open.removal.sending = true;
        open.removal.error = None;
        let ticket = bound.ticket();
        let retiring = open.target.clone();
        let delete = cx
            .background_executor()
            .spawn(async move { artifact.delete_policy() });
        cx.spawn(async move |this, cx| {
            let result = delete.await;
            let _ = this.update(cx, |pane, cx| {
                let accepted = pane
                    .open
                    .as_ref()
                    .and_then(|open| open.bound.as_ref())
                    .is_some_and(|bound| bound.accepts(&ticket));
                match result {
                    Ok(agent_interface_roster::library_snapshots::Deleted::Retired) => {
                        // Still open, even opened again since: side by side,
                        // the policy beside it takes its place.
                        let shown = pane
                            .open
                            .as_ref()
                            .is_some_and(|open| open.target == retiring);
                        let next = (shown && pane.split_shown())
                            .then(|| pane.neighbour())
                            .flatten();
                        // It leaves the list read before at once, or its
                        // first would open it again.
                        if let (Some(Data::Policies(library)), Target::Policy(path)) =
                            (&mut pane.data, &retiring)
                        {
                            let kept =
                                |source: &views::Source| source.path.as_ref() != path.as_str();
                            for category in &mut library.categories {
                                category.sources.retain(kept);
                            }
                            library
                                .categories
                                .retain(|category| !category.sources.is_empty());
                            library.unassigned.retain(kept);
                            library.amendments.retain(kept);
                        }
                        match next {
                            Some(next) => pane.open(next, cx),
                            None if shown => pane.close(cx),
                            None => {}
                        }
                    }
                    // The reply's text is the default, shown as Core
                    // sent it; the snapshot it recorded anchors the
                    // discussion once read.
                    Ok(agent_interface_roster::library_snapshots::Deleted::Restored(
                        policy,
                        text,
                    )) => {
                        if accepted && let Some(open) = &mut pane.open {
                            open.removal = Default::default();
                            open.text = Some(Ok(text.clone().into()));
                            if let Some(bound) = &mut open.bound {
                                bound.policy_changed(&policy, &mut pane.data);
                            }
                            pane.anchor_restored(policy.latest_revision_id, text, cx);
                        }
                    }
                    Err(failure) => {
                        if accepted && let Some(open) = &mut pane.open {
                            open.removal = policies::Removal {
                                asking: true,
                                sending: false,
                                error: Some(access::refusal(failure)),
                            };
                        }
                    }
                }
                // Done or refused, the list may have changed: a refusal
                // can mean it was deleted or restored elsewhere.
                pane.refetch(false, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Read the restored policy's exact snapshot, which Core recorded
    /// before it answered, for its discussion; take it only when it holds
    /// the default `text` the reader shows.
    fn anchor_restored(&mut self, revision: String, text: String, cx: &mut Context<Self>) {
        let Some(bound) = self.open.as_ref().and_then(|open| open.bound.as_ref()) else {
            return;
        };
        let (kind, artifact, ticket) = (bound.kind(), bound.artifact.clone(), bound.ticket());
        let read_ticket = ticket.clone();
        let read = cx.background_executor().spawn(async move {
            bound_snapshot::read(kind, artifact, Some(&revision), &read_ticket)
        });
        cx.spawn(async move |this, cx| {
            let Ok(snapshot) = read.await else {
                return;
            };
            let _ = this.update(cx, |pane, cx| {
                if let Some(bound) = pane.open.as_mut().and_then(|open| open.bound.as_mut())
                    && bound.accepts(&ticket)
                    && snapshot.content.as_deref() == Some(text.as_str())
                {
                    bound.snapshot = Some(snapshot);
                    if pane.visible.get() {
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Whether Skills or Policies shows its list and what it opens side by
    /// side: once it is drawn wide enough for both.
    fn split_shown(&self) -> bool {
        matches!(self.view.kind, ViewKind::Skills | ViewKind::Policies)
            && self.split.get() >= tokens().size.quick_split
    }

    /// List the skills that live in `shelf`, with its first open.
    fn choose_shelf(&mut self, shelf: skills::Shelf, cx: &mut Context<Self>) {
        if self.shelf != shelf {
            self.shelf = shelf;
            self.open = None;
            self.copied = false;
            cx.notify();
        }
    }

    /// List only the policies `audience` is given, with the first open
    /// unless the one open is among them.
    fn choose_audience(&mut self, audience: Option<views::Scope>, cx: &mut Context<Self>) {
        if self.editing_policy() {
            return;
        }
        self.audience = audience;
        self.audience_menu = false;
        let open = self.open.as_ref().map(|open| open.target.clone());
        if open.is_some_and(|open| !self.targets().contains(&open)) {
            self.open = None;
        }
        cx.notify();
    }

    /// Back from the reader to the list.
    fn close(&mut self, cx: &mut Context<Self>) {
        if self.editing_policy() {
            return;
        }
        self.leave_warned = false;
        self.open = None;
        cx.notify();
    }

    /// The documents before and after the open one, in the list that opened it.
    fn beside(&self) -> [Option<Target>; 2] {
        let targets = self.targets();
        let open = self.open.as_ref().map(|open| &open.target);
        let at = targets.iter().position(|target| Some(target) == open);
        [-1, 1].map(|by| targets.get(at?.checked_add_signed(by)?).cloned())
    }

    /// The document after the open one in its list, else the one before.
    fn neighbour(&self) -> Option<Target> {
        let [previous, next] = self.beside();
        next.or(previous)
    }

    /// Open the previous or next document of the list that opened this one.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let [previous, next] = self.beside();
        let target = if by < 0 { previous } else { next };
        if let Some(target) = target {
            self.open(target, cx);
        }
    }

    /// Open the newer (`by < 0`) or older record beside the open answer.
    fn step_record(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(Data::Reports(page)) = self.data.clone() {
            reports::step(self, &page, by, cx);
        }
    }

    /// Keys a view understands while its pane is selected. Returns whether
    /// `key` was one of them.
    pub fn key(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Escape closes a Team row's open menu first.
        if key.key == "escape" && self.team_menu.take().is_some() {
            cx.notify();
            return true;
        }
        if self
            .open
            .as_ref()
            .is_some_and(|open| open.policy_mode.is_some())
            && !key.modifiers.modified()
        {
            match key.key.as_str() {
                "escape" => self.cancel_policy(window, cx),
                "[" | "]" => {}
                _ => return false,
            }
            return true;
        }
        if let Some(pane) = self.access.clone() {
            return pane.update(cx, |pane, cx| pane.key(key, window, cx)) || self.leave_on(key, cx);
        }
        if let Some(card) = self.bound_agent.clone().filter(|_| self.open.is_none())
            && card.update(cx, |card, cx| card.selection.borrow_mut().key(key, cx))
        {
            return true;
        }
        if let Some(pane) = self.accounts.clone()
            && pane.update(cx, |pane, cx| pane.selection_key(key, cx))
        {
            return true;
        }
        // Escape closes an Accounts menu or a removal being confirmed first.
        if key.key == "escape"
            && !key.modifiers.modified()
            && let Some(pane) = self.accounts.clone()
            && pane.update(cx, |pane, cx| pane.escape(cx))
        {
            return true;
        }
        if let Some(pane) = &self.connections
            && key.key == "tab"
            && !key.modifiers.modified()
        {
            pane.update(cx, |pane, cx| pane.focus_entry(window, cx));
            return true;
        }
        // Connections keeps its own Escape for what it has open over its list.
        if let Some(pane) = self.connections.clone() {
            return pane.read(cx).at_top() && self.leave_on(key, cx);
        }
        if key.key == "escape" && !key.modifiers.modified() {
            // An open Share menu closes before the reader does.
            if let Some(share) = self.share.clone()
                && share.update(cx, |share, cx| share.dismiss(cx))
            {
                return true;
            }
            if let Some(card) = self.bound_agent.clone().filter(|_| self.open.is_none())
                && card.update(cx, |card, cx| card.keep_on_escape(cx))
            {
                return true;
            }
        }
        // The agent filter's list, where it shows, closes before anything else.
        let filter_shown = match self.shown {
            Shown::Records => self.reports.open.is_none() && documents::selected(self).is_none(),
            _ => false,
        };
        if key.key == "escape"
            && !key.modifiers.modified()
            && filter_shown
            && self.reports.dismiss_agents()
        {
            cx.notify();
            return true;
        }
        if let Some(view) = self
            .interactions
            .clone()
            .filter(|_| self.shown == Shown::Interactions)
        {
            let handled = view.update(cx, |view, cx| view.key(key, window, cx));
            return handled || self.leave_on(key, cx);
        }
        if let Some(view) = self
            .reviews
            .clone()
            .filter(|_| self.shown == Shown::Reviews)
        {
            return view.update(cx, |view, cx| view.key(key, cx)) || self.leave_on(key, cx);
        }
        if let Some(sheets) = self.sheets.as_ref().filter(|_| self.shown == Shown::Sheets)
            && sheets.update(cx, |sheets, cx| sheets.notice_key(key, cx))
        {
            return true;
        }
        if let Some(code) = self.code.as_ref().filter(|_| self.shown == Shown::Code)
            && code.update(cx, |code, cx| code.notice_key(key, cx))
        {
            return true;
        }
        // Also one opened from the Document that is under it.
        if let Some(videos) = self.videos_shown(cx)
            && videos.update(cx, |videos, cx| videos.notice_key(key, cx))
        {
            return true;
        }
        if self.selection.borrow_mut().key(key, cx) {
            return true;
        }
        // ⌘↵ submits the answers written on Waiting on You.
        if key.key == "enter"
            && key.modifiers.secondary()
            && !key.modifiers.shift
            && !key.modifiers.alt
            && self.view.kind == ViewKind::Reports
            && self.shown == Shown::Records
            && self.reports.open.is_none()
            && self.reports.query == views::ReportQuery::Waiting
            && !self.reports.waiting.history
        {
            decisions::submit(self, cx);
            return true;
        }
        // The Documents list's own keys, unless its search has them.
        if self.shown == Shown::Records
            && self.reports.open.is_none()
            && matches!(self.reports.query, views::ReportQuery::Documents(..))
            && !self
                .find
                .as_ref()
                .is_some_and(|field| field.read(cx).focus.is_focused(window))
            && let Some(Data::Reports(page)) = self.data.clone()
            && document_list::key(self, &page, key, window, cx)
        {
            return true;
        }
        // The Responses inbox's keys, unless its search has them.
        if self.shown == Shown::Records
            && self.reports.open.is_none()
            && matches!(self.reports.query, views::ReportQuery::Responses(_))
            && !self
                .find
                .as_ref()
                .is_some_and(|field| field.read(cx).focus.is_focused(window))
            && inbox::key(self, key, window, cx)
        {
            return true;
        }
        // The Sheets list's keys also work before its body has the focus,
        // as when Sheets has just been chosen from the bar.
        if let Some(sheets) = self.sheets.clone().filter(|_| self.shown == Shown::Sheets)
            && sheets.update(cx, |sheets, cx| sheets.list_key(key, window, cx))
        {
            return true;
        }
        // The Code list's keys also work before its body has the focus,
        // as when Code has just been chosen from the bar.
        if let Some(code) = self.code.clone().filter(|_| self.shown == Shown::Code)
            && code.update(cx, |code, cx| code.list_key(key, window, cx))
        {
            return true;
        }
        // So do those of the Videos list.
        if let Some(videos) = self.videos.clone().filter(|_| self.shown == Shown::Videos)
            && videos.update(cx, |videos, cx| videos.list_key(key, window, cx))
        {
            return true;
        }
        let document = self.shown == Shown::Records && documents::selected(self).is_some();
        let menu = document
            && (self.documents.menu_open()
                || self.share.as_ref().is_some_and(|s| s.read(cx).is_open()));
        // On Linux the reader scrolls a page nobody pressed; a pressed one has the
        // keys and scrolls itself. Shift goes with Space.
        #[cfg(target_os = "linux")]
        if document && !menu && self.documents.surface.borrow().scroll(key) {
            return true;
        }
        if key.modifiers.modified() {
            return false;
        }
        // An open video goes back to the list or its Document first.
        if let Some(videos) = self
            .videos
            .clone()
            .filter(|videos| videos.read(cx).opened().is_some())
        {
            return videos.update(cx, |videos, cx| {
                let used = videos.open_key(key, window, cx);
                if !used && key.key == "escape" {
                    videos.back(window, cx);
                    return true;
                }
                used
            });
        }
        // An open menu of the reader's bar takes the reader's keys: Escape
        // closes it, and the rest wait until it is closed.
        if menu {
            if key.key == "escape" {
                documents::close_menu(self, cx);
            }
            return true;
        }
        if let Some(plans) = self.plans.clone().filter(|_| self.shown == Shown::Plans) {
            return plans::key(&plans, key, cx) || self.leave_on(key, cx);
        }
        if let Some(conversation) = self.conversation.clone().filter(|_| key.key == "c") {
            conversation.update(cx, |conversation, cx| conversation.request_toggle(cx));
            return true;
        }
        if self.reports.open.is_some()
            && documents::selected(self).is_none()
            && !self.from_interactions
        {
            match key.key.as_str() {
                "[" => {
                    return {
                        self.step_record(-1, cx);
                        true
                    };
                }
                "]" => {
                    return {
                        self.step_record(1, cx);
                        true
                    };
                }
                _ => {}
            }
        }
        if key.key == "escape" && documents::find::escape(self, window, cx) {
            return true;
        }
        if self.reports.open.is_some() && key.key == "escape" {
            self.close_record(window, cx);
            return true;
        }
        // Waiting on You closes what is open over its list first.
        if key.key == "escape"
            && self.view.kind == ViewKind::Reports
            && self.shown == Shown::Records
            && self.reports.query == views::ReportQuery::Waiting
            && self.reports.waiting.escape()
        {
            cx.notify();
            return true;
        }
        // The audience menu, drawn only side by side, closes first, with or
        // without a policy open.
        if self.audience_menu && self.split_shown() && key.key == "escape" {
            self.audience_menu = false;
            cx.notify();
            return true;
        }
        if self.open.is_none() {
            // An open workbook goes back to the list, as its Back button
            // does; an open archive question closes.
            if let Some(sheets) = self.sheets.clone().filter(|sheets| {
                self.shown == Shown::Sheets
                    && (sheets.read(cx).is_open() || sheets.read(cx).is_asking())
            }) {
                if key.key != "escape" {
                    return false;
                }
                return sheets.update(cx, |sheets, cx| sheets.escape(cx));
            }
            // An open repository goes back to the Code list first; an open
            // question over that list closes.
            if let Some(code) = self.code.clone().filter(|code| {
                self.shown == Shown::Code && (code.read(cx).is_open() || code.read(cx).is_asking())
            }) {
                if key.key != "escape" {
                    return false;
                }
                return code.update(cx, |code, cx| code.escape(cx));
            }
            return self.leave_on(key, cx);
        }
        // Beside its list, the open document is the list's choice: Escape
        // closes the quick view.
        if self.split_shown() {
            match key.key.as_str() {
                "[" => self.step(-1, cx),
                "]" => self.step(1, cx),
                _ => return self.leave_on(key, cx),
            }
            return true;
        }
        match key.key.as_str() {
            "escape" => self.close(cx),
            "[" => self.step(-1, cx),
            "]" => self.step(1, cx),
            _ => return false,
        }
        true
    }

    /// The title shown for a view.
    fn title(view: &View) -> SharedString {
        match &view.agent {
            Some(agent) => agent.clone().into(),
            None => about(view.kind).label.into(),
        }
    }

    pub(super) fn run_team_action(
        &mut self,
        name: String,
        registration: Option<String>,
        action: TeamAgentAction,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        // Its line goes by the agent listed, where the caller names none.
        let known = registration.clone();
        let known = known.or_else(|| self.agents.registration_id(&name));
        if matches!(action, TeamAgentAction::Restart { .. })
            && self.team_notices.restarting(&name, known.as_deref())
        {
            return;
        }
        let runs = self.agents.runs(&name);
        if !self
            .team_actions_in_flight
            .begin(name.clone(), action.asked(), runs)
        {
            return;
        }
        self.team_notices.ask(&name, known, action);
        let slow = action.resumes().map(|resume| {
            let name = name.clone();
            slow_start::when_slow(cx, move |pane: &mut Self, cx| {
                pane.team_notices.slow(&name, resume);
                if pane.visible.get() {
                    cx.notify();
                }
            })
        });
        let work = action.dispatch(
            "list",
            cx.background_executor(),
            connection,
            name.clone(),
            registration,
        );
        cx.spawn(async move |this, cx| {
            let (outcome, at) = work.await;
            drop(slow);
            let _ = this.update(cx, |pane, cx| {
                pane.team_actions_in_flight.end(&name, action.asked());
                pane.team_notices.answer(&name, action, outcome, at);
                // Its line goes with a read that begins now, and the next one
                // can be 15 seconds away.
                if matches!(action, TeamAgentAction::Start { .. }) {
                    pane.agents.read_now();
                }
                if pane.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// A card follows starts and restarts on the same roster reads as Team and Plans.
    fn with_notices<R>(
        &mut self,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut Notices, &agent_status::LiveAgents) -> R,
    ) -> R {
        if let Some(card) = &self.bound_agent {
            card.update(cx, |card, _| update(&mut card.notices, &self.agents))
        } else {
            update(&mut self.team_notices, &self.agents)
        }
    }

    /// Ask Core how the restart `id` of the agent `name` ended, for its line.
    fn ask_how_it_ended(&mut self, name: String, id: i64, cx: &mut Context<Self>) {
        let Some(source) = self.connection.as_ref() else {
            return;
        };
        let agent = name.clone();
        let connection = source.clone();
        let work = super::profile_reads::owned(cx, source, move || {
            let how = connection.agent_restart(&agent, id).ok();
            (how, std::time::Instant::now())
        });
        cx.spawn(async move |this, cx| {
            let (how, at) = work
                .await
                .unwrap_or_else(|_| (None, std::time::Instant::now()));
            let _ = this.update(cx, |pane, cx| {
                pane.with_notices(cx, |lines, agents| lines.ended(&name, id, how, at, agents));
                if pane.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl Drop for ViewPane {
    // Stopping the worker waits for its current request, which can take
    // seconds; never do that on the UI thread.
    fn drop(&mut self) {
        if let Some(source) = self.source.take() {
            std::thread::spawn(move || drop(source));
        }
    }
}

impl Render for ViewPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        crate::desktop::tests::count_draw(cx.entity_id());
        Clock::begin();
        let drawn = self.draw(window, cx).into_any_element();
        self.clock.end(self.visible.clone(), cx);
        // The warning lasts only while there is still something to lose.
        if self.leave_warned && !self.unfinished(cx) {
            self.leave_warned = false;
        }
        if self.held
            && self
                .connections
                .as_ref()
                .is_none_or(|pane| pane.read(cx).can_leave())
        {
            self.held = false;
        }
        let message = if self.held {
            CONNECTION_HELD
        } else if self.leave_warned {
            LEAVE_WARNING
        } else {
            return drawn;
        };
        let (t, c) = (tokens(), colors());
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().flex().flex_col().child(drawn))
            .child(
                ui::text(
                    div()
                        .flex_shrink_0()
                        .px(px(t.space.s14))
                        .py(px(t.space.s4))
                        .bg(c.attention_soft)
                        .text_color(c.attention_text),
                    &t.text.meta,
                )
                .child(message),
            )
            .into_any_element()
    }
}

impl ViewPane {
    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        decisions::pictures::settle(self, window, cx);
        let videos = self.videos_shown(cx);
        let document = self.shown == Shown::Records && documents::selected(self).is_some();
        // Only the Document reader sets what the Share menu sends; any other
        // section or list closes it before drawing.
        if (!document || videos.is_some())
            && let Some(share) = &self.share
        {
            share.update(cx, |share, cx| share.show(None, cx));
        }
        // A reader opened over the agent card pauses its reads.
        if let Some(card) = &self.bound_agent {
            let shown = self.open.is_none();
            card.update(cx, |card, cx| card.set_shown(shown, cx));
        }
        if let Some(card) = self.bound_agent.clone().filter(|_| self.open.is_none()) {
            // Back from the reader: its conversation stops reading, kept with
            // its draft, and its text can no longer be selected or copied.
            if let Some(conversation) = self.conversation.take() {
                conversation.update(cx, |conversation, cx| conversation.set_active(false, cx));
            }
            let mut selection = self.selection.borrow_mut();
            selection.begin();
            selection.finish();
            return div().size_full().child(card);
        }
        if let Some(connections) = &self.connections {
            return div().size_full().child(connections.clone());
        }
        // A quick view's frame paints its page, round at its corners: a
        // square page of its own would show past them.
        let page = if self.quick {
            gpui::transparent_black()
        } else {
            colors().surface.into()
        };
        if let Some(access) = &self.access {
            return div().size_full().bg(page).child(access.clone());
        }
        if let Some(accounts) = self.accounts.clone() {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .bg(page)
                .child(usage::toolbar(self, cx))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .w_full()
                        .child(accounts),
                );
        }
        if let Some(view) = self
            .interactions
            .clone()
            .filter(|_| self.shown == Shown::Interactions)
        {
            if let Some(conversation) = self.conversation.take() {
                conversation.update(cx, |c, cx| c.set_active(false, cx));
            }
            // It draws its own header.
            return div().size_full().bg(page).child(view);
        }
        if let Some(view) = self
            .reviews
            .clone()
            .filter(|_| self.shown == Shown::Reviews)
        {
            if let Some(conversation) = self.conversation.take() {
                conversation.update(cx, |c, cx| c.set_active(false, cx));
            }
            // It draws its own header.
            return div().size_full().bg(page).child(view);
        }
        let sheets = self.sheets.clone().filter(|_| self.shown == Shown::Sheets);
        let plans = self.plans.clone().filter(|_| self.shown == Shown::Plans);
        if (sheets.is_some() || self.shown == Shown::Code || videos.is_some())
            && let Some(conversation) = self.conversation.take()
        {
            conversation.update(cx, |conversation, cx| conversation.set_active(false, cx));
        }
        if let Some(code) = self.code.clone().filter(|_| self.shown == Shown::Code) {
            self.selection.take();
            let opened = code.read(cx).opened(cx);
            let frame = match opened {
                Some((title, writer)) => {
                    let room = &self.documents.room;
                    let (names, controls) = code.update(cx, |code, cx| {
                        (code.bar_names(room, cx), code.bar_controls(room, cx))
                    });
                    let reader = reader_bar::Reader {
                        title,
                        writer,
                        names,
                        controls,
                    };
                    reader_bar::frame(self, reader, code, cx)
                }
                None => {
                    let controls = code.update(cx, |c, cx| c.header_controls(window, cx));
                    reports::column_bar_frame(self, controls, code, cx)
                }
            };
            return div().size_full().bg(colors().surface).child(frame);
        }
        if let Some(videos) = videos {
            self.selection.take();
            let opened = videos.read(cx).opened();
            let frame = match opened {
                Some((title, writer)) => {
                    let reader = reader_bar::Reader {
                        title,
                        writer,
                        names: None,
                        controls: videos.update(cx, |videos, cx| {
                            videos.bar_controls(&self.documents.room, cx)
                        }),
                    };
                    reader_bar::frame(self, reader, videos, cx)
                }
                None => {
                    let controls = videos.update(cx, |v, cx| v.header_controls(window, cx));
                    reports::column_bar_frame(self, controls, videos, cx)
                }
            };
            return div().size_full().bg(colors().surface).child(frame);
        }
        if let Some(sheets) = sheets {
            // A hidden reader must not handle Copy on the Sheets tab.
            self.selection.take();
            let opened = sheets.read(cx).opened();
            let (room, narrow) = (self.documents.room.clone(), reader_bar::narrow(self));
            let frame = if let Some(controls) =
                sheets.update(cx, |s, cx| s.header_controls(window, &room, narrow, cx))
            {
                match opened {
                    Some((title, writer)) => {
                        let reader = reader_bar::Reader {
                            title,
                            writer,
                            names: None,
                            controls,
                        };
                        reader_bar::frame(self, reader, sheets, cx)
                    }
                    None => reports::column_bar_frame(self, controls, sheets, cx),
                }
            } else {
                reports::section_frame(self, sheets, cx)
            };
            return div().size_full().bg(colors().surface).child(frame);
        }
        if let Some(plans) = plans {
            // Plans show no agent filter; it does not come back open behind them.
            self.reports.dismiss_agents();
            // Plans have no conversation panel of their own.
            if let Some(conversation) = self.conversation.take() {
                conversation.update(cx, |conversation, cx| conversation.set_active(false, cx));
            }
            // Plans render through the pane so their text can be selected.
            let body = loop {
                self.selection.borrow_mut().begin();
                let body = plans::body(self, &plans, window, cx);
                if !self.selection.borrow_mut().finish() {
                    break body;
                }
            };
            return div()
                .relative()
                .size_full()
                .bg(page)
                .child(body)
                .child(selection::events(cx));
        }
        let (t, c) = (tokens(), colors());
        let previous = self.conversation.take();
        self.conversation = self
            .reports
            .open
            .as_ref()
            // A conversation is about a document; an answer has none.
            .filter(|item| matches!(item.content, views::ReportContent::Document(_)))
            .zip(self.connection.as_ref())
            .map(|(item, connection)| {
                let key = format!(
                    "{}\n{}\n{}",
                    seen::origin_key(connection.identity()),
                    item.author_id.as_deref().unwrap_or_default(),
                    agent_interface_roster::feedback::reference(item)
                );
                if let Some(existing) = self.conversations.get(&key, |_| false, cx) {
                    existing
                } else {
                    let created = cx.new(|cx| {
                        conversation::Conversation::new(
                            self.agents.clone(),
                            item.clone(),
                            connection.clone(),
                            self.documents.surface.clone(),
                            self.visible.clone(),
                            window,
                            cx,
                        )
                        .with_document_cover(self.documents.room.chat())
                    });
                    let keep = created.clone();
                    self.conversations.insert(
                        key,
                        created.clone(),
                        None,
                        |entity| *entity == keep,
                        cx,
                    );
                    created
                }
            });
        // Only the shown conversation reads Core.
        if previous != self.conversation {
            for (conversation, active) in [(previous, false), (self.conversation.clone(), true)] {
                if let Some(conversation) = conversation {
                    conversation.update(cx, |conversation, cx| {
                        if active {
                            let _ = conversation.follow_panel(cx);
                        }
                        conversation.set_active(active, cx);
                    });
                }
            }
        }
        let about = about(self.view.kind);
        // Lent to the body for this frame and put back below.
        let data = self.data.take();
        let body = loop {
            self.selection.borrow_mut().begin();
            let body = if documents::selected(self).is_some() {
                documents::reader(self, window, cx)
            } else {
                match &data {
                    None if self.view.kind == ViewKind::Reports
                        && self.reports.query == views::ReportQuery::Waiting
                        && !self.reports.waiting.history =>
                    {
                        decisions::body(self, None, window, cx)
                    }
                    None => {
                        let state = match self.error {
                            Some(error) => ui::empty_state(
                                ui::empty_tile("unplug", c.selected, c.muted),
                                if self.view.kind == ViewKind::Connections {
                                    "Connections unavailable"
                                } else {
                                    "No data"
                                },
                                error,
                            ),
                            None => ui::empty_state(
                                ui::empty_tile(about.icon, c.selected, c.muted),
                                "Reading Agent Interface Core…",
                                "",
                            ),
                        };
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            // The workspace's bar stands in for its header.
                            .when(
                                self.source.is_none() || self.view.kind != ViewKind::Reports,
                                |el| {
                                    el.child(view_header(
                                        self,
                                        about.icon,
                                        ViewPane::title(&self.view),
                                        cx,
                                    ))
                                },
                            )
                            .when(
                                self.source.is_some() && self.view.kind == ViewKind::Reports,
                                |el| {
                                    el.child(reports::controls(
                                        self,
                                        &self.reports.agents,
                                        true,
                                        cx,
                                    ))
                                },
                            )
                            .children(
                                (self.view.kind == ViewKind::Reports)
                                    .then(|| {
                                        self.reports.waiting.link_failure().map(|failure| {
                                            ui::column_strip(ui::notice(
                                                "triangle-alert",
                                                failure.to_owned(),
                                                None,
                                            ))
                                        })
                                    })
                                    .flatten(),
                            )
                            .child(state)
                            .into_any_element()
                    }
                    Some(Data::Team(data)) => team::body(self, data, cx),
                    Some(Data::Activity(data)) => {
                        activity::body(self, data, window.scale_factor(), cx)
                    }
                    Some(Data::Skills(data)) => skills::body(self, data, cx),
                    Some(Data::Agent(data)) => agent::body(self, data, cx),
                    Some(Data::Policies(data)) => policies::body(self, data, cx),
                    Some(Data::Reports(data)) => reports::body(self, data, window, cx),
                    Some(Data::Decisions(page)) => decisions::body(self, Some(page), window, cx),
                    Some(Data::Document(_)) => unreachable!("document data has a selected reader"),
                }
            };
            if !self.selection.borrow_mut().finish() {
                break body;
            }
            // A later block changed after earlier highlights were constructed.
            // Rebuild with the cleared selection before this body can be cached.
        };
        self.data = data;
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(page)
            .when(self.quick, |el| {
                el.child(listing::measure(&self.split, &cx.entity()))
            })
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(body),
            )
            .child(selection::events(cx))
            .children(
                self.data
                    .is_some()
                    .then_some(self.error)
                    .flatten()
                    .map(|error| {
                        ui::text(
                            div()
                                .flex_shrink_0()
                                .px(px(t.space.s14))
                                .py(px(t.space.s4))
                                .bg(c.attention_soft)
                                .text_color(c.attention_text),
                            &t.text.meta,
                        )
                        .child(stale_banner(error, self.read_at))
                    }),
            )
    }
}

/// A view's header led by the button that leaves it for the new-pane
/// chooser, as the workspace views' bar is.
/// [`header`], or a quick view's header when `pane` is one.
pub(super) fn view_header(
    pane: &ViewPane,
    icon: &str,
    title: impl Into<SharedString>,
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    if pane.quick {
        ui::quick_header(title)
    } else {
        header(icon, title, cx)
    }
}

pub(super) fn header(
    icon: &str,
    title: impl Into<SharedString>,
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    let leave = ui::icon_button("view-leave", "layout-grid")
        .on_click(cx.listener(|pane, _, _, cx| pane.leave(cx)));
    ui::view_header_led(Some(leave), icon, title)
}

/// A scrolling list area under a view's toolbar.
fn list(id: &'static str) -> crate::desktop::components::Scrolls {
    let t = tokens();
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .scrolls_y()
        .px(px(t.space.s8))
        .py(px(t.space.s6))
}

/// A token count in a few characters: 4.82M, 312k, 950.
fn count(tokens: u64) -> String {
    match tokens {
        0..1_000 => tokens.to_string(),
        1_000..1_000_000 => format!("{}k", tokens / 1_000),
        1_000_000..1_000_000_000 => format!("{:.2}M", tokens as f64 / 1e6),
        _ => format!("{:.2}B", tokens as f64 / 1e9),
    }
}

/// Set whether a pane can be seen; whether it just became visible, which a
/// pane already shown does not.
fn appears(shown: &Cell<bool>, visible: bool) -> bool {
    !shown.replace(visible) && visible
}

/// Apply whether a pane can be seen to the cell its sections read and to its
/// view source, which pauses while hidden or while the pane `feeds` nothing
/// drawn from it, and reads at once when shown; whether the pane just became
/// visible.
fn show_source(shown: &Cell<bool>, source: Option<&Source>, visible: bool, feeds: bool) -> bool {
    let appeared = appears(shown, visible);
    if let Some(source) = source {
        source.set_active(visible && feeds);
    }
    appeared
}

/// Show a view's read: new data, or why the read failed over the last data,
/// which stays. Whether that changed what the pane shows, so an identical
/// read does not redraw the window ([`Clock`] keeps the ages moving).
/// `read_at` is kept current on every good read.
fn apply_read(
    data: &mut Option<Data>,
    error: &mut Option<&'static str>,
    read_at: &mut Option<std::time::Instant>,
    reports: &mut reports::State,
    update: Result<Data, &'static str>,
) -> bool {
    match update {
        Ok(mut new) => {
            settle(&mut new);
            if let Data::Reports(page) = &mut new {
                reports.inbox.keep_chains(page);
            }
            let observed = match &new {
                Data::Reports(page) => reports.observe(page),
                Data::Decisions(page) => reports.waiting.observe(page),
                _ => false,
            };
            let changed = observed || error.is_some() || data.as_ref() != Some(&new);
            if changed && let Data::Reports(page) = &new {
                reports.choices(Some(page));
            }
            *data = Some(new);
            *error = None;
            *read_at = Some(std::time::Instant::now());
            changed
        }
        Err(failed) => error.replace(failed) != Some(failed),
    }
}

/// Applies a feed `update` with `read` while keeping `kept`, what an open
/// Document's own history check found, such as the Document being gone: a
/// Document too large to open keeps the feed read under it, and a good feed
/// read must not hide that. A failed feed read shows its own error. Whether
/// the data or the error shown changed.
fn read_keeping(
    error: &mut Option<&'static str>,
    kept: Option<&'static str>,
    update: Result<Data, &'static str>,
    read: impl FnOnce(&mut Option<&'static str>, Result<Data, &'static str>) -> bool,
) -> bool {
    match (kept, update) {
        (Some(kept), Ok(data)) => {
            // Read with no error shown, so only the data decides.
            let changed = read(&mut None, Ok(data));
            let shown = error.replace(kept) != Some(kept);
            changed || shown
        }
        (_, update) => read(error, update),
    }
}

/// A view's read that could not be made, unlike a refusal, which keeps
/// [`views::UNAVAILABLE`].
const NOT_ANSWERING: &str = "Agent Interface Core is not answering.";

/// What a view says over the last data it read when a newer read failed.
fn stale_banner(error: &str, read_at: Option<std::time::Instant>) -> String {
    if error == NOT_ANSWERING {
        super::agent_status::not_answering(read_at)
    } else {
        format!("{error} Showing the last data read.")
    }
}

/// A path with the home directory written as `~`.
fn home(path: &str) -> String {
    super::pane_cards::home_relative(path, std::env::var("HOME").ok().as_deref())
}

/// Text without control characters, on one line.
fn line(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaving_the_reader_closes_its_record_so_a_late_read_is_refused() {
        use agent_interface_roster::views::{DocumentMetadata, ReportContent, ReportItem};
        let metadata = DocumentMetadata {
            id: 7,
            document_id: "a".repeat(32),
            author_id: "b".repeat(32),
            author_name: "worker".into(),
            agent_name: None,
            title: "Title".into(),
            created_at: "2026-11-19T00:00:00Z".into(),
            content_bytes: 1,
            content_sha256: "c".repeat(64),
            supersedes_id: None,
            superseded_by: None,
            summary: None,
            origin: None,
        };
        let mut reports = reports::State::default();
        reports.open = Some(ReportItem {
            id: 7,
            author: "worker".into(),
            author_id: Some("b".repeat(32)),
            registered: false,
            created_at: metadata.created_at.clone(),
            conversation_id: None,
            content: ReportContent::Document(metadata.clone()),
        });
        let mut documents = documents::State::default();
        documents.loaded = Some(metadata);
        assert_eq!(reports_request(&reports), Request::Document(7));
        // A large document opens on the streamed route, and stays unread when
        // it is a share.
        if let Some(ReportItem {
            content: ReportContent::Document(large),
            ..
        }) = &mut reports.open
        {
            large.content_bytes = agent_interface_roster::views::DOCUMENT_HTML_LIMIT + 1;
        }
        assert_eq!(reports_request(&reports), Request::Document(7));
        if let Some(ReportItem {
            content: ReportContent::Document(large),
            ..
        }) = &mut reports.open
        {
            large.origin = Some(agent_interface_roster::origin::Origin::Unknown);
        }
        assert_eq!(
            reports_request(&reports),
            Request::Decisions(reports.waiting.request())
        );
        // Over the Documents list, it reads every document, whatever agent
        // another list was filtered by.
        reports.query = views::ReportQuery::Documents(None, None);
        reports.agent = Some("worker".into());
        assert_eq!(
            reports_request(&reports),
            Request::Reports(views::ReportQuery::Documents(None, None), None)
        );
        leave(&mut documents, &mut reports);
        assert!(reports.open.is_none() && documents.loaded.is_none());
        // A read of the Document still in flight no longer matches.
        assert_ne!(reports_request(&reports), Request::Document(7));
    }

    #[gpui::test]
    fn escape_in_reports_agent_search_always_returns_focus(cx: &mut gpui::TestAppContext) {
        let mut harness = test_core::BoundViewHarness::open(
            "reports-search-escape",
            View::of(ViewKind::Reports),
            |_| {},
            cx,
        );
        let focus_events = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let counted = focus_events.clone();
        let _sub = harness.update(|_, _, cx| {
            cx.subscribe(&cx.entity(), move |_, _, event: &ViewEvent, _| {
                if matches!(event, ViewEvent::Focus) {
                    counted.set(counted.get() + 1);
                }
            })
        });
        harness.update(|pane, _, cx| {
            pane.reports.dismiss_agents();
            let search = pane.search.clone().expect("reports agent search field");
            search.update(cx, |_, cx| cx.emit(NameEvent::Cancel));
        });
        harness.visual.run_until_parked();
        assert_eq!(
            focus_events.get(),
            1,
            "Escape in Reports agent search must return focus even when dropdown is closed"
        );
        harness.finish();
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn escape_and_reader_back_return_to_code_list_while_documents_keeps_theirs(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let repo_dir = dir.path().join("sample-nav-repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        agent_interface_code::git::fixtures::git(&repo_dir, &["init", "-q", "-b", "main"]);
        std::fs::write(repo_dir.join("README.md"), "# Nav\n").unwrap();
        agent_interface_code::git::fixtures::git(&repo_dir, &["add", "-A"]);
        agent_interface_code::git::fixtures::git(&repo_dir, &["commit", "-qm", "init"]);
        let repo_canon = repo_dir.canonicalize().unwrap();
        let common = agent_interface_code::place::find(&repo_canon)
            .unwrap()
            .common;

        let mut harness =
            test_core::BoundViewHarness::open_section("code-nav", Section::Code, |_| {}, cx);
        harness.update(|pane, _, cx| {
            let repos = pane.code_repos.clone().expect("code repos");
            let id = pane.code_pane_id;
            repos.update(cx, |r, cx| {
                r.pane_shown(id, vec![repo_canon.clone()], Some(Vec::new()), cx);
            });
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let ready = harness.read(|pane, cx| {
                pane.code_repos
                    .as_ref()
                    .is_some_and(|r| r.read(cx).has_openable_worktree(&common))
            });
            if ready {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for openable worktree"
            );
            harness
                .visual
                .executor()
                .advance_clock(std::time::Duration::from_millis(50));
            harness.visual.run_until_parked();
            std::thread::yield_now();
        }

        // 1. Open repository, verify reader-bar + reader-back, click reader-back -> returns to list.
        harness.update(|pane, _, cx| {
            pane.code
                .clone()
                .unwrap()
                .update(cx, |c, cx| c.open_repo(common.clone(), cx));
        });
        harness.draw();
        harness.draw();
        assert!(harness.read(|pane, cx| pane.code.as_ref().unwrap().read(cx).is_open()));
        assert!(harness.visual.debug_bounds("reader-bar").is_some());
        harness.click("reader-back");
        assert!(!harness.read(|pane, cx| pane.code.as_ref().unwrap().read(cx).is_open()));

        // 2. Open again and press Escape -> returns to list.
        harness.update(|pane, _, cx| {
            pane.code
                .clone()
                .unwrap()
                .update(cx, |c, cx| c.open_repo(common.clone(), cx));
        });
        harness.draw();
        let esc = gpui::Keystroke {
            modifiers: gpui::Modifiers::none(),
            key: "escape".into(),
            key_char: None,
        };
        let handled = harness.update(|pane, window, cx| pane.key(&esc, window, cx));
        assert!(handled);
        assert!(!harness.read(|pane, cx| pane.code.as_ref().unwrap().read(cx).is_open()));

        // 3. Open again, switch to Documents and back to Code -> stays open.
        harness.update(|pane, _, cx| {
            pane.code
                .clone()
                .unwrap()
                .update(cx, |c, cx| c.open_repo(common.clone(), cx));
        });
        harness.draw();
        harness.update(|pane, window, cx| {
            pane.show_records(views::ReportQuery::Documents(None, None), cx);
            pane.show_code(window, cx);
        });
        harness.draw();
        assert!(
            harness.read(|pane, cx| pane.code.as_ref().unwrap().read(cx).is_open()),
            "switching to another section and back must keep Code open"
        );

        // 4. Documents' reader-back still closes the open document.
        harness.update(|pane, _, cx| {
            pane.show_records(views::ReportQuery::Documents(None, None), cx);
            let metadata = views::DocumentMetadata {
                id: 99,
                document_id: "d".repeat(32),
                author_id: "a".repeat(32),
                author_name: "alpha".into(),
                agent_name: None,
                title: "Sample Doc".into(),
                created_at: "2026-12-23T00:00:00Z".into(),
                content_bytes: 128,
                content_sha256: "e".repeat(64),
                supersedes_id: None,
                superseded_by: None,
                summary: None,
                origin: None,
            };
            pane.reports.open = Some(views::ReportItem {
                id: 99,
                author: "alpha".into(),
                author_id: Some("a".repeat(32)),
                registered: true,
                created_at: metadata.created_at.clone(),
                conversation_id: None,
                content: views::ReportContent::Document(metadata.clone()),
            });
            pane.documents.loaded = Some(metadata);
            cx.notify();
        });
        harness.draw();
        assert!(harness.read(|pane, _| pane.reports.open.is_some()));
        harness.click("reader-back");
        assert!(
            harness.read(|pane, _| pane.reports.open.is_none()),
            "Documents reader-back must still close the open document"
        );

        harness.finish();
    }
}
