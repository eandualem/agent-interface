//! Native workspace layout and existing tmux session connections.

use std::{cell::RefCell, collections::HashMap, path::PathBuf, rc::Rc};

use agent_interface_model::{Attachment, AttachmentTarget, Layout, Leaf, NameEdit, Tab, View};
use agent_interface_store::Document;
use gpui::{Bounds, Task, actions};

use crate::library::{Library, WindowLayout};
mod agent_groups;
mod agent_status;
mod browser_orders;
mod browser_view;
mod chooser;
mod chooser_source;
mod creation_origin;
mod draft;
mod drafts;
mod layout_edit;
mod name;
mod new_pane;
mod notes;
mod swarm_stage;
use chooser::{Choice, SessionChooser};
use layout_edit::{Create, Selection};
mod components;
mod connections;
mod core_service;
mod design;
mod earlier_folders;
mod ended_code;
mod find_bar;
mod follow_agent;
pub(crate) use earlier_folders::in_place_library;
mod frame;
mod giving_up;
mod handover_requests;
mod held;
mod held_browsers;
mod home_away;
mod icons;
mod join_requests;
mod jump;
mod menus;
mod model_name;
mod navigation_origin;
mod onboarding;
mod own_browsers;
mod own_tmux;
mod pane_cards;
mod pane_drag;
mod pane_motion;
mod peer_inbox;
mod peer_panel;
mod plan_peek;
mod pro;
mod profile_join;
mod profile_management;
mod profile_picker;
mod profile_reads;
mod profile_shells;
mod quick;
pub(crate) mod reads;
mod recent_agents;
mod sandbox_help;
mod settings;
pub(crate) use settings::path as settings_path;
mod command_requests;
mod settings_pro;
mod settings_profiles;
mod settings_window;
mod shortcuts;
mod sidebar;
mod silence;
mod site_requests;
mod split_resize;
mod status;
mod terminal;
#[cfg(test)]
pub(crate) use terminal::appearance_in as terminal_appearance;
mod terms;
mod theme_editor;
pub(crate) mod themes;
mod turning;
mod views;
mod window_controls;
mod workspace;
mod workspace_profiles;
mod zoom;
use agent_interface_tmux::connection::SessionWindow;
use name::{NameEvent, NameField};
use terminal::{LiveTerminal, Target};

mod launch;
mod lifecycle;
mod menu_actions;
mod pane_open;
#[cfg(test)]
mod perf_pr2;
mod render;
#[cfg(test)]
mod scenarios;
#[cfg(test)]
pub(crate) mod tests;

pub use launch::run;
use launch::{browser_window, configure_menu, edit_key, open_browser_with_status, window_options};
#[doc(hidden)]
pub use views::videos::trial::{Look, Setup, Step, run as videos_trial};

const APP_ID: &str = "io.github.eandualem.agent-interface";

actions!(
    library_browser,
    [
        /// Close the library browser without changing saved layouts or sessions.
        Quit,
        /// Open an independent native window on the current library.
        NewWindow,
        /// Choose another library folder for the active window.
        OpenLibrary,
        /// Show Settings over the active window.
        OpenSettings,
        /// Open New profile's screens in the active window.
        NewProfile,
        /// Close the focused pane; the last pane closes its tab.
        ClosePane,
        /// Close the selected tab, leaving its sessions under tmux's ownership.
        CloseTab,
        /// Return the focused pane to its chooser.
        DetachSession,
        /// Copy selected text in the focused reader, field or terminal.
        Copy,
        /// Select all text in the focused reader or field.
        SelectAll,
        /// Close the active window; its sessions keep running.
        CloseWindow,
        /// Open the Terms of Service on the website.
        TermsOfService,
        /// Open the Privacy Policy on the website.
        PrivacyPolicy,
        /// A view let go of the keys: the window's panel takes them back.
        GiveKeysBack
    ]
);

/// What a pane opened beside another shows.
enum Beside {
    View(View),
    Session(Attachment),
    /// A Documents or Sheets pane opening on this link once its view appears.
    Link(agent_interface_roster::views::decisions::Link),
}

struct EditingName {
    origin: Option<navigation_origin::Origin>,
    target: Option<NameEdit>,
    tab: bool,
    field: gpui::Entity<NameField>,
    _events: gpui::Subscription,
}

#[derive(Clone)]
enum TabAction {
    Rename,
    Pin(bool),
    ReturnToShell,
    OpenTerminal,
    Attach,
    Detach,
    Transfer(String),
    Close,
}

#[derive(Clone)]
struct TabMenu {
    origin: Option<navigation_origin::Origin>,
    ticket: Rc<()>,
    workspace: String,
    tab: Tab,
    shell: Option<AttachmentTarget>,
}

impl TabMenu {
    fn shell_proposal(&self, layout: &mut WindowLayout) -> Option<(Document, Layout)> {
        let (base, mut proposed) = layout.save_snapshot();
        if !self.shell.as_ref()?.apply(&mut proposed, None) {
            return None;
        }
        let _ = layout.model_mut().retain_navigation(&proposed);
        Some((base, proposed))
    }

    fn current(&self, layout: &agent_interface_model::Layout) -> bool {
        layout.selected == self.workspace && layout.tab() == Some(&self.tab)
    }
}

struct AttachmentEdit {
    tab: String,
    pane: String,
    empty: bool,
    target: AttachmentTarget,
}

impl AttachmentEdit {
    fn capture(model: &Layout) -> Option<Self> {
        Some(Self {
            tab: model.tab()?.id.clone(),
            pane: model.pane()?.id.clone(),
            empty: model.pane()?.empty,
            target: model.attachment_target()?,
        })
    }

    fn apply(&self, model: &mut Layout, attachment: Attachment) -> bool {
        if self.empty {
            let displayed = model
                .tab()
                .is_some_and(|tab| !model.focus_mode() || tab.focus == self.pane);
            displayed && model.fill_pane(&self.tab, &self.pane, Some(attachment))
        } else {
            self.target.apply(model, Some(attachment))
        }
    }

    fn displayed(&self, model: &Layout) -> bool {
        model.tab().is_some_and(|tab| {
            tab.id == self.tab
                && (!model.focus_mode() || tab.focus == self.pane)
                && tab.tree.leaves().iter().any(|leaf| leaf.id == self.pane)
        })
    }

    fn propose_shell(&self, layout: &mut WindowLayout) -> Option<(Document, Layout)> {
        let (base, mut proposed) = layout.save_snapshot();
        let leaf = proposed
            .tab()?
            .tree
            .leaves()
            .into_iter()
            .find(|leaf| leaf.id == self.pane)?;
        if leaf.attachment.is_some() {
            return None;
        }
        let applied = if self.empty {
            self.displayed(&proposed) && proposed.fill_pane(&self.tab, &self.pane, None)
        } else {
            self.target.apply(&mut proposed, None)
        };
        if !applied {
            return None;
        }
        let _ = layout.model_mut().retain_navigation(&proposed);
        Some((base, proposed))
    }

    fn propose(
        &self,
        layout: &mut WindowLayout,
        attachment: Attachment,
    ) -> Option<(Document, Layout)> {
        let (base, mut proposed) = layout.save_snapshot();
        if !self.apply(&mut proposed, attachment) {
            return None;
        }
        // Confirmation returns selection to the captured destination, but keeps
        // its original terminal until the detached proposal has committed.
        // The caller explicitly returns keyboard focus to navigation on confirmation.
        let _ = layout.model_mut().retain_navigation(&proposed);
        Some((base, proposed))
    }
}

struct Attaching {
    connection: Option<agent_interface_roster::profiles::Connection>,
    destination: AttachmentEdit,
    source: String,
    view: gpui::Entity<SessionChooser>,
    _events: gpui::Subscription,
}

/// Remember a running swarm's server and sessions. Sessions add up, since a
/// tab opened earlier may still show a member that has left; another server
/// starts over.
fn watch_swarm(
    watched: &mut HashMap<(String, String), (String, std::collections::HashSet<String>)>,
    key: (String, String),
    source: &str,
    initiator: &str,
    members: &[String],
) {
    let (seen, sessions) = watched.entry(key).or_default();
    if seen != source {
        *seen = source.to_owned();
        sessions.clear();
    }
    sessions.extend(members.iter().cloned());
    sessions.insert(initiator.to_owned());
}

fn close_tab_proposal(
    layout: &WindowLayout,
    workspace: &str,
    tab: &str,
) -> Option<(Document, Layout)> {
    let (base, mut proposed) = layout.save_snapshot();
    if proposed.selected != workspace
        || proposed
            .workspace()?
            .tabs
            .iter()
            .any(|shown| shown.id == tab && shown.pinned)
    {
        return None;
    }
    proposed.close_tab_id(tab).then_some((base, proposed))
}

/// The edit returning `shown`, a view's pane as displayed in `workspace`
/// bound to `profile_id`, to the new-pane chooser. None when the workspace
/// or that pane has changed since, such as a view another window replaced,
/// or when the pane no longer holds `view`, the view that asked to leave.
fn leave_view_proposal(
    layout: &WindowLayout,
    workspace: &str,
    profile_id: &Option<String>,
    shown: &Leaf,
    view: &View,
) -> Option<(Document, Layout)> {
    if !shown.view.as_ref().is_some_and(|shown| shown.is_same(view)) {
        return None;
    }
    let (base, mut proposed) = layout.save_snapshot();
    let space = proposed.workspace()?;
    if space.id != workspace || &space.profile_id != profile_id {
        return None;
    }
    let now = proposed
        .tab()?
        .tree
        .leaves()
        .into_iter()
        .find(|pane| pane.id == shown.id);
    if now != Some(shown) {
        return None;
    }
    (proposed.choose_pane(&shown.id) && proposed.detach_pane()).then_some((base, proposed))
}

fn close_pane_proposal(
    layout: &WindowLayout,
    workspace: &str,
    tab: &str,
    pane: &Leaf,
) -> Option<(Document, Layout)> {
    let (base, mut proposed) = layout.save_snapshot();
    if proposed.selected != workspace || proposed.tab()?.id != tab || proposed.pane()? != pane {
        return None;
    }
    // Closing a pinned tab's last pane would close the tab.
    if proposed.tab()?.pinned && proposed.tab()?.tree.leaf_count() == 1 {
        return None;
    }
    proposed.close_pane().then_some((base, proposed))
}

/// `label` as a tab's name: what the library rejects, such as control
/// characters and other spaces, becomes a plain space; empty, "Run".
fn tab_name(label: &str) -> String {
    use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};
    let words: Vec<String> = label
        .split(|ch: char| {
            matches!(
                ch.general_category_group(),
                GeneralCategoryGroup::Other | GeneralCategoryGroup::Separator
            )
        })
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    if words.is_empty() {
        "Run".into()
    } else {
        words.join(" ")
    }
}

/// Frame-local first-match index of every leaf in a layout, avoiding repeated
/// full-layout scans during render reconciliation.
struct LeafIndex<'a> {
    by_id: HashMap<&'a str, (&'a agent_interface_model::Workspace, &'a Leaf)>,
}

impl<'a> LeafIndex<'a> {
    fn from_layout(layout: &'a Layout) -> Self {
        let mut by_id = HashMap::new();
        for space in &layout.workspaces {
            for tab in &space.tabs {
                tab.tree.for_each_leaf(&mut |leaf| {
                    by_id.entry(leaf.id.as_str()).or_insert((space, leaf));
                });
            }
        }
        Self { by_id }
    }

    fn contains_target(&self, target: &terminal::Target) -> bool {
        self.by_id
            .get(target.leaf.id.as_str())
            .is_some_and(|(space, leaf)| target.matches_entry(space, leaf))
    }

    fn has_view(&self, id: &str, view: &View) -> bool {
        self.by_id
            .get(id)
            .is_some_and(|(_, leaf)| leaf.view.as_ref().is_some_and(|shown| shown.is_same(view)))
    }
}

/// What a pane opening the workspace pane shows once its view appears, with
/// the workspace and profile connection it was chosen in: it opens there
/// only, never in a pane of another library, workspace or profile that
/// happens to share the pane's ID.
struct Owed {
    workspace: String,
    owner: workspace_profiles::Owner,
    opening: views::Opening,
}

impl Owed {
    /// Whether it still opens in a pane of `workspace`, owned by `owner`,
    /// that shows the workspace pane when `reports`.
    fn fits(
        &self,
        workspace: &str,
        owner: Option<&workspace_profiles::Owner>,
        reports: bool,
    ) -> bool {
        reports && self.workspace == workspace && owner == Some(&self.owner)
    }
}

/// Keep only the openings still owed: the pane's whose save is deciding
/// it, and those whose pane still `fits` them. A pane closed, made
/// something else, moved or rebound drops its opening.
fn keep_owed(
    openings: &mut HashMap<String, Owed>,
    saving: Option<&str>,
    fits: impl Fn(&str, &Owed) -> bool,
) {
    openings.retain(|pane, owed| saving == Some(pane.as_str()) || fits(pane, owed));
}

/// Cached revision keys and pane-to-workspace lookup for `Browser::render()`,
/// keeping steady and tab-switch frames free of full-library walks and
/// `LeafIndex` rebuilds.
#[derive(Default)]
struct ReconcileCache {
    /// `(structure_rev, profiles_rev)` last checked by `retire_profile_panes`.
    retire_key: Option<(Option<u64>, u64)>,
    /// `(structure_rev, profiles_rev)` last reconciled with a `LeafIndex`.
    structure_key: Option<(u64, u64)>,
    /// `(structure_rev, profiles_rev, roster_sig)` last used for hidden terminals.
    hidden_terms_key: Option<(u64, u64, u64)>,
    /// `(structure_rev, profiles_rev, library_generation)` last used to refresh
    /// retained view navigation-origin subscriptions.
    view_origins_key: Option<(u64, u64, u64)>,
    /// Maps each leaf ID in the current layout to its owning workspace ID.
    leaf_workspace: HashMap<String, String>,
}

struct AgentMenu {
    ticket: Rc<()>,
    origin: navigation_origin::Origin,
    connection: agent_interface_roster::profiles::Connection,
    target: navigation_origin::AgentTarget,
    name: String,
    registration_id: Option<String>,
    state: agent_status::AgentState,
    stale: bool,
    stale_reason: Option<String>,
    /// Why nothing is known of the agent, when that is so.
    silence: Option<String>,
    /// Whether it may be started though nobody knows if it runs.
    may_start_unheard: bool,
    machine: Option<String>,
    in_flight: views::in_flight::Out,
    /// Whether the agent was known to run as the menu was opened.
    runs: bool,
    /// Stop was chosen and waits to be confirmed.
    confirming_stop: bool,
}

#[derive(Clone, Copy)]
enum AgentAction {
    OpenTerminal,
    Start { resume: bool },
    Stop,
    Restart { resume: bool },
}

#[derive(Default)]
struct Browser {
    library: Option<Library>,
    directory: Option<PathBuf>,
    source: Option<Result<PathBuf, String>>,
    terminals: HashMap<String, gpui::Entity<LiveTerminal>>,
    window_choices: HashMap<String, (Target, SessionWindow)>,
    layout: Option<WindowLayout>,
    error: Option<String>,
    loading: bool,
    workspace_menu: bool,
    workspace_menu_ticket: Rc<()>,
    icon_picker: bool,
    icon_ticket: Rc<()>,
    menu_at: Option<gpui::Point<gpui::Pixels>>,
    /// The New workspace popover's foot, not its head, is at `menu_at`.
    menu_upward: bool,
    workspace_profiles: workspace_profiles::Registry,
    /// By profile, when to ask again while its home moves.
    home_timers: HashMap<String, Task<()>>,
    workspace_rosters: HashMap<
        String,
        (
            agent_interface_roster::profiles::ConnectionKey,
            agent_status::LiveAgents,
        ),
    >,
    pane_owners: HashMap<String, workspace_profiles::Owner>,
    profile_client: Option<Result<crate::profiles::Client, ()>>,
    profile_client_loading: bool,
    service_watch: Option<core_service::Watch>,
    service_press: Option<String>,
    /// The last press of Escape went to the terminal with the keys. Only then do
    /// its repeats: an agent takes Escape as the order to stop.
    escape_in_terminal: bool,
    profile_picker_requested: bool,
    /// The requested picker chooses this workspace's profile instead of
    /// making a new workspace.
    profile_change: Option<String>,
    /// The workspace just given a profile, and the shells it left running,
    /// said once its panes close.
    binding_report: Option<(String, String)>,
    profile_picker: Option<(
        gpui::Entity<profile_picker::ProfilePicker>,
        gpui::Subscription,
    )>,
    /// Settings, a layer over the window until it closes.
    settings: Option<(
        gpui::Entity<settings_window::SettingsWindow>,
        gpui::Subscription,
    )>,
    /// What had the keyboard when Settings or a quick view opened, and the
    /// pane then selected: given back on close while that pane is still
    /// selected.
    focus_before_overlay: Option<(gpui::WeakFocusHandle, Option<String>)>,
    /// First run, a layer over the whole window until it fades.
    onboarding: Option<(gpui::Entity<onboarding::Onboarding>, gpui::Subscription)>,
    /// Whether the active onboarding flow is a genuine first run (permitted to
    /// seed a starting tab or claim an untouched `"Workspace 1"`), as opposed
    /// to an upgrade or Settings Core recovery flow.
    onboarding_first_run: bool,
    /// Upgrade setup deferred while Settings or a popover was open, pinned to
    /// its library generation; rechecked afresh once overlays close.
    deferred_upgrade_onboarding: Option<u64>,
    /// First run asked to open its guide's pane and waits to hear how it went.
    first_open: bool,
    /// That pane is in the save now running: first run hears when it ends.
    first_open_saving: bool,
    /// First run's profile, waiting for the library to load to be bound.
    first_bind: Option<onboarding::FirstBind>,
    /// A profile removed from this computer, until it is off its workspaces.
    removed_profile: Option<String>,
    /// The workspace it left, which the profile joined next opens in. Kept by
    /// this window only.
    unbound_workspace: Option<String>,
    /// Counts the libraries this window has opened: work started under an
    /// earlier one is dropped when it ends.
    library_generation: u64,
    /// New profile, across the content area of the workspace it is made for.
    profile_flow: Option<(
        gpui::Entity<profile_management::flow::Flow>,
        gpui::Subscription,
    )>,
    /// The workspace a new profile's binding saved, with what made it, so a
    /// save that loses the workspace can make it again.
    pending_profile: Option<(
        String,
        agent_interface_roster::profiles::Connection,
        agent_interface_roster::profiles::Item,
        String,
    )>,
    /// A new profile's workspace, made once the save in progress finishes.
    bind_after_save: Option<(
        agent_interface_roster::profiles::Item,
        agent_interface_roster::profiles::Connection,
        String,
    )>,
    roster_updates: Option<gpui::Subscription>,
    /// The rosters this window was last drawn with.
    drawn_rosters: HashMap<String, (u64, u64)>,
    jump: Option<jump::Jump>,
    /// A navigation panel drag: where it started and the width then.
    sidebar_drag: Option<(gpui::Pixels, gpui::Pixels, Option<u32>)>,
    agents_collapsed: bool,
    connections_collapsed: bool,
    peer_menu: Option<peer_panel::Target>,
    peer_edit: Option<peer_panel::Edit>,
    peer_click: Option<Task<()>>,
    peer_inboxes: HashMap<
        String,
        (
            agent_interface_roster::profiles::ConnectionKey,
            gpui::Entity<peer_inbox::Inbox>,
            gpui::Subscription,
        ),
    >,
    /// Each bound workspace's machines asking to join its profile.
    join_requests: HashMap<
        String,
        (
            agent_interface_roster::profiles::ConnectionKey,
            gpui::Entity<join_requests::Requests>,
            gpui::Subscription,
        ),
    >,
    /// Requests for commands outside the sandbox, shared by profile.
    command_requests: HashMap<
        String,
        (
            agent_interface_roster::profiles::ConnectionKey,
            gpui::Entity<command_requests::CommandRequests>,
            gpui::Subscription,
        ),
    >,
    /// Each bound workspace's agents asking the owner for a site.
    site_requests: HashMap<
        String,
        (
            agent_interface_roster::profiles::ConnectionKey,
            gpui::Entity<site_requests::SiteRequests>,
            gpui::Subscription,
        ),
    >,
    peer_to_open: Option<(
        String,
        agent_interface_roster::profiles::ConnectionKey,
        peer_inbox::Opening,
    )>,
    /// The workspace Open Usage made: Usage opens over it once it is shown
    /// and bound to its profile.
    usage_to_open: Option<(String, views::UsageTab)>,
    /// Open Usage asked of Settings › Profiles during a save, by profile and
    /// name: done once the save ends.
    profile_usage: Option<(String, String, views::UsageTab)>,
    reset_focus: bool,
    /// A menu or the profile picker closed with nothing chosen in it since the
    /// window was drawn.
    menu_dismissed: bool,
    painted_pane_focus: Option<String>,
    navigation: Option<gpui::FocusHandle>,
    updates: Option<Task<()>>,
    editing: Option<EditingName>,
    saving: bool,
    save_failed: bool,
    save_notice: Option<String>,
    name_click: Option<(String, bool)>,
    tab_menu: Option<TabMenu>,
    agent_menu: Option<AgentMenu>,
    /// The account menu of an agent pane, by its leaf.
    account_menu: Option<String>,
    /// The card of the agent under the pointer.
    peek: plan_peek::PlanPeek,
    /// The presence picker: the workspace it was opened in and the
    /// connection of the profile it sets.
    presence_menu: Option<(String, agent_interface_roster::profiles::Connection)>,
    /// Profiles whose presence choice is on its way; another choice for
    /// one of them, over any connection, is ignored until its answer, so
    /// a late answer never overwrites a newer choice.
    presence_writing: std::collections::HashSet<String>,
    /// Whether the picker was open when the press on the pill began, so
    /// that press closes it rather than opening it again.
    presence_press_closes: bool,
    /// Whether the status row is its own editor.
    row_editing: bool,
    /// A press on a status row group's divider.
    row_grip: Option<status::GripPress>,
    /// The status row group unfolded last, which keeps its room longest.
    row_peek: Option<quick::Group>,
    /// The status row's groups folded only for want of room, as last drawn.
    squeezed: Vec<quick::Group>,
    /// How wide the status row was last drawn.
    row_width: Rc<std::cell::Cell<Option<gpui::Pixels>>>,
    /// Whether the status row cut its words as last drawn: those of a failed save,
    /// then the message in the middle.
    row_cut: [Rc<std::cell::Cell<bool>>; 2],
    /// Where the navigation panel's workspace block was last drawn: its
    /// menu drops below it rather than over it.
    workspace_block_bounds: Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    /// How much of the window's height the navigation panel's parts other
    /// than its tabs' column took as last drawn: the column shares the rest
    /// among the tabs, agents and connections.
    beside_tabs: Rc<std::cell::Cell<Option<f32>>>,
    /// Last drawn height of the agents panel's tmux or connection notice.
    agents_notice_height: Rc<std::cell::Cell<f32>>,
    /// Why a presence choice failed, with the workspace and connection it
    /// was made for.
    presence_notice: Option<status::PresenceNotice>,
    chooser: Option<Attaching>,
    // A failed proposed edit remains detached until its transaction succeeds.
    pending_save: Option<(Document, Layout)>,
    /// Workspace panes whose feed changed in this window and is not saved yet.
    unsaved_feeds: std::collections::HashSet<String>,
    /// Whether the save under way is one the person did not ask for; see
    /// [`Browser::save_in_background`].
    background_saving: bool,
    pending_creation: Option<layout_edit::Creation>,
    creation_from: Option<Selection>,
    /// Agents folded in the navigation panel; every other agent lists its
    /// started work under it.
    folded_agents: std::collections::HashSet<String>,
    /// Swarms, by initiator and name, folded under their open initiator.
    collapsed_swarms: std::collections::HashSet<String>,
    /// Pending menu starts, stops and restarts by profile ID and agent name.
    agent_actions_in_flight: views::in_flight::InFlight<(String, String)>,
    /// What was asked for in the agent menu, the newest last: a start or stop until
    /// Core answers it, a restart until it has ended.
    under_way: Vec<Rc<menu_actions::UnderWay>>,
    /// Swarms seen running, by workspace and swarm name, with their server
    /// and every session seen in them; kept until no tab is left to close
    /// for a finished one.
    watched_swarms: HashMap<(String, String), (String, std::collections::HashSet<String>)>,
    /// The panel's unpinned tabs, which scroll, or the rail's tabs.
    tabs_scroll: gpui::ScrollHandle,
    /// The panel's pinned tabs, which stay in sight; tracked for their rows.
    pins_scroll: gpui::ScrollHandle,
    /// The panel's tabs' column, which scrolls only when too short for its
    /// sections' least heights.
    tabs_column_scroll: gpui::ScrollHandle,
    /// Whether the keys that pick a tab by its number are held, as last seen.
    numbers_held: bool,
    /// Whether the selected tab is to be scrolled into sight once its
    /// workspace's tabs are drawn.
    tab_reveal: bool,
    /// The preview of the last tab drag begun here, alive while it is.
    tab_drag: Option<gpui::WeakEntity<sidebar::TabDrag>>,
    workspaces_scroll: gpui::ScrollHandle,
    agents_scroll: gpui::ScrollHandle,
    /// Virtualized list state for `#agents` when the tree exceeds the visible
    /// viewport cap (`TEAM_MOST`). Preserves scroll position across status updates.
    agents_list: Option<gpui::ListState>,
    agents_list_virtual: bool,
    /// The tab or workspace a drag is over, and whether it lands after it.
    reorder_target: Option<(String, bool)>,
    /// A drop made while a save ran, applied when that save finishes.
    queued_reorder: Option<sidebar::Reorder>,
    /// Whether the current press started a tab or workspace drag. GPUI holds
    /// back only the click of the element that owns a drag, so the clicks
    /// inside a tab row check this; it lasts until the next press.
    dragged_since_press: bool,
    shown_workspace: Option<(String, gpui::Pixels)>,
    shell_environment: Option<Result<agent_interface_tmux::shells::Environment, String>>,
    shell_after_save: Option<Leaf>,
    shell_to_open: Option<Leaf>,
    /// A new tab or pane whose finder is open; nothing of it is saved.
    draft: Option<draft::Draft>,
    /// A choice made in a draft, opened in its pane once that is saved.
    draft_choice: Option<draft::Choice>,
    /// The profile's shells of panes being closed, ended once the close is
    /// saved and no pane holds them.
    shells_after_close: Option<(agent_interface_roster::profiles::Connection, Vec<String>)>,
    /// A close waits for its shells' check, or for the person's answer.
    close_pending: bool,
    /// The pane Open terminal asked for, focused once its shell is attached.
    terminal_to_focus: Option<String>,
    resize: Option<split_resize::Drag>,
    pane_drag: Option<pane_drag::Drag>,
    /// The press going through the window is the second of a double click in
    /// its pane's top strip, and expands the pane if no control there ends it.
    pane_double_click: bool,
    /// Panes easing to their places during and just after a pane drag.
    pane_motion: Option<pane_motion::Motion>,
    pane_bounds: Rc<RefCell<HashMap<String, Bounds<gpui::Pixels>>>>,
    split_bounds: Rc<RefCell<HashMap<String, Bounds<gpui::Pixels>>>>,
    resize_activation: Option<gpui::Subscription>,
    /// Whether the window is hidden, minimised or fully covered; its pane
    /// sources then stop reading.
    window_hidden: bool,
    /// Following the window's visibility, and saying when it closes.
    window_visibility: Option<(gpui::Subscription, gpui::Subscription)>,
    /// The view in each shown view pane, with its event subscription.
    views: HashMap<String, (gpui::Entity<views::ViewPane>, navigation_origin::ViewEvents)>,
    /// The chooser in each shown empty pane, with its event subscription.
    new_panes: HashMap<String, (gpui::Entity<new_pane::NewPane>, gpui::Subscription)>,
    /// The agent-browser sessions running on this machine, read every two seconds.
    agent_browsers: Vec<crate::agent_browser::Session>,
    _agent_browsers: Option<Task<()>>,
    /// The browsers whose rows the agents panel lists, whose pages are read
    /// every two seconds while it does.
    page_rows: Vec<browser_view::Listed>,
    /// The pages of those browsers as last read, by the key a pane
    /// holds for each: none while the service does not list them.
    browser_pages:
        HashMap<String, Option<Vec<agent_interface_roster::profiles::agent_browser::BrowserPage>>>,
    /// The browsers whose pages are being read, by key, each with the number
    /// of its read, or 0 once its row went: one read at a time for each, and
    /// what a read whose row went finds is dropped.
    pages_reading: HashMap<String, u64>,
    /// How many page reads were started.
    pages_asked: u64,
    /// How many times a browser was asked to open from the sidebar or from
    /// each chooser's pane, so only the latest answer for each opens it, and
    /// how many times each browser was in all, by the key a pane holds for
    /// it, so an older chooser's answer changes no page chosen since.
    clean_asks: HashMap<String, u64>,
    _browser_pages: Option<Task<()>>,
    /// Saves the window's size once it stops changing.
    window_save: Option<Task<()>>,
    /// The window opens maximized, as it was left, once it is on screen.
    maximize_when_shown: bool,
    /// The interface size changed while the window filled the screen or was
    /// hidden: it grows to its least size once it is restored and shown.
    least_size_waits: bool,
    /// This window's last unmaximized size, saved with it when maximized.
    unmaximized_size: Option<(u32, u32)>,
    /// The agent whose browser each empty pane shows. Kept only in memory:
    /// the pane is saved as an empty pane.
    browser_panes: HashMap<String, String>,
    /// The browsers Agent Interface Core runs that Browser panes watch, by the key
    /// such a pane holds in place of an agent.
    watched_browsers: HashMap<String, browser_view::Watched>,
    /// What the views of held browsers among them wait for.
    followed_browsers: held_browsers::following::Followed,
    /// The view in each shown Browser pane.
    browser_views: HashMap<String, gpui::Entity<browser_view::BrowserView>>,
    /// The Browser pane last chosen: its view gives its agent's browser the
    /// pane's size.
    browser_chosen: Option<String>,
    /// The viewport last set for each agent's page, shared by the views.
    browser_shapes: browser_view::Shapes,
    /// What each pane opening the Workspace view shows once its view appears
    /// (a section, or a document or sheet in its own), and the pane whose
    /// save is still deciding its choice.
    openings: HashMap<String, Owed>,
    section_saving: Option<String>,
    /// What each remote pane without a terminal is attached to, and the agent that it
    /// is to open there.
    expected_agents: HashMap<String, (agent_interface_model::Attachment, terminal::Expected)>,
    /// Revision-gated reconciliation cache for `Browser::render()`.
    reconcile: ReconcileCache,
    /// Cached shaped text widths for `status_bar()` folding decisions.
    status_measure: status::MeasureCache,
    /// The one-time code field of the Pro banner, once a sign-in waits.
    pro_code: Option<gpui::Entity<name::NameField>>,
    /// What has the keys after that field is gone, once it was needed.
    ended_code: Option<gpui::FocusHandle>,
    /// The quick views the status row opens over the panes.
    quick: quick::QuickViews,
}
