//! Navigation to the selected workspace's profile connections.

use super::{
    Browser, Selection, creation_origin, peer_inbox, peer_inbox::Summary, views::peer_rows::Badge,
    workspace_profiles::Route,
};
use agent_interface_model::{Layout, View, ViewKind, Workspace};
use agent_interface_roster::{
    StreamCancel,
    profiles::{ConnectionKey, Error},
};
use futures::channel::mpsc;
use gpui::{App, AppContext, Context, Entity, Global, WeakEntity, Window};
use std::{collections::HashMap, time::Duration};

/// Live per-connection entities of type `T`, stored as a GPUI global.
pub(super) struct SharedEntities<T>(HashMap<ConnectionKey, WeakEntity<T>>);
impl<T: 'static> Global for SharedEntities<T> {}

impl<T: 'static> SharedEntities<T> {
    /// Live entities currently cached for `T`.
    pub(super) fn values(&self) -> impl Iterator<Item = Entity<T>> + '_ {
        self.0.values().filter_map(WeakEntity::upgrade)
    }
}

/// Return the live entity cached for `key`, or construct, prune dead entries,
/// and store a new one.
pub(super) fn shared_entity<T: 'static>(
    key: ConnectionKey,
    build: impl FnOnce(&mut Context<T>) -> T,
    cx: &mut App,
) -> Entity<T> {
    if let Some(existing) = cx
        .try_global::<SharedEntities<T>>()
        .and_then(|sources| sources.0.get(&key))
        .and_then(|entity| entity.upgrade())
    {
        return existing;
    }
    let entity = cx.new(build);
    if !cx.has_global::<SharedEntities<T>>() {
        cx.set_global(SharedEntities::<T>(HashMap::new()));
    }
    let entries = &mut cx.global_mut::<SharedEntities<T>>().0;
    entries.retain(|_, existing| existing.upgrade().is_some());
    entries.insert(key, entity.downgrade());
    entity
}

/// Follow a Core event stream on a dedicated thread until the returned token
/// is stopped, reopening after `reopen` unless Core reports unsupported.
pub(super) fn follow_stream<T: Send + 'static>(
    thread_name: &'static str,
    event_name: &'static str,
    reopen: Duration,
    watch: impl Fn(&StreamCancel, &mpsc::UnboundedSender<T>) -> Result<(), Error> + Send + 'static,
) -> (StreamCancel, mpsc::UnboundedReceiver<T>) {
    let live = StreamCancel::new();
    let (sender, changes) = mpsc::unbounded();
    let following = live.clone();
    let started = std::thread::Builder::new()
        .name(thread_name.into())
        .spawn(move || {
            while following.is_live() {
                let ended = watch(&following, &sender);
                if ended == Err(Error::Unsupported) {
                    break;
                }
                if following.is_live() {
                    std::thread::park_timeout(reopen);
                }
            }
        });
    if let Err(error) = started {
        tracing::debug!(event = event_name, %error, "{thread_name} did not start");
    }
    (live, changes)
}

/// Sleep for `wait` quarter-seconds in 250 ms steps while `running` stays live,
/// doubling `wait` up to `max` after refusals and returning `false` if cancelled.
pub(super) fn sleep_backoff(
    running: &agent_interface_roster::StreamCancel,
    wait: &mut u32,
    refused: bool,
    max: u32,
) -> bool {
    let quarters = *wait;
    if refused {
        *wait = (*wait * 2).min(max);
    }
    for _ in 0..quarters {
        if !running.is_live() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    true
}

fn existing_connections_pane(space: &Workspace) -> Option<(&str, &str)> {
    space.tabs.iter().find_map(|tab| {
        tab.tree
            .leaves()
            .into_iter()
            .find(|leaf| {
                leaf.view
                    .as_ref()
                    .is_some_and(|view| view.kind == ViewKind::Connections)
            })
            .map(|leaf| (tab.id.as_str(), leaf.id.as_str()))
    })
}

fn visible_empty(model: &Layout) -> Option<&str> {
    let tab = model.tab()?;
    model
        .pane()
        .filter(|pane| pane.empty)
        .or_else(|| {
            (!model.focus_mode())
                .then(|| tab.tree.leaves().into_iter().find(|pane| pane.empty))
                .flatten()
        })
        .map(|leaf| leaf.id.as_str())
}

/// Where a sidebar, Jump or chooser action opens Connections.
#[derive(Debug, PartialEq, Eq)]
enum Place {
    /// The workspace's pane of the view, by tab and pane.
    Existing(String, String),
    /// An empty pane: the chooser's, else a visible one in the current tab.
    Here(String),
    /// A new pane split to the right of the focused one.
    Beside,
    /// A new tab, as Option-click asks.
    NewTab,
}

/// Choose where Connections opens: the workspace's pane of it, else
/// the chooser's pane, else (unless `new_tab`) a visible empty pane, else
/// beside the focused pane. A running terminal is never replaced.
fn place(model: &Layout, chooser: Option<&str>, new_tab: bool) -> Option<Place> {
    let space = model.workspace()?;
    if let Some((tab, leaf)) = existing_connections_pane(space) {
        return Some(Place::Existing(tab.to_owned(), leaf.to_owned()));
    }
    if let Some(pane) = chooser {
        return Some(Place::Here(pane.to_owned()));
    }
    if new_tab {
        return Some(Place::NewTab);
    }
    Some(match visible_empty(model) {
        Some(leaf) => Place::Here(leaf.to_owned()),
        None => Place::Beside,
    })
}

/// Show `kind` in the selected workspace's visible empty pane, else in a new
/// tab named after it.
fn show_in_new_pane(model: &mut Layout, kind: ViewKind) -> bool {
    if let Some(leaf) = visible_empty(model).map(str::to_owned) {
        let Some(tab) = model.tab() else {
            return false;
        };
        let tab = tab.id.clone();
        model.choose_pane(&leaf);
        return model.show_view(&tab, &leaf, View::of(kind));
    }
    add_view_tab(model, kind)
}

/// Add a tab, named after `kind`, that shows that view.
fn add_view_tab(model: &mut Layout, kind: ViewKind) -> bool {
    let name = super::views::about(kind).label;
    if !model.add_tab(Some(name.into()), "/".into(), true) {
        return false;
    }
    let tab = model.tab().expect("added tab").id.clone();
    let pane = model.pane().expect("new tab has a pane").id.clone();
    model.show_view(&tab, &pane, View::of(kind))
}

/// How many connection rows the panel shows before "N more".
const PANEL_ROWS: usize = 5;

/// The panel's connection rows: every one up to [`PANEL_ROWS`]; past that,
/// those waiting on the person first, cut to [`PANEL_ROWS`], with how many
/// more there are.
pub(super) fn panel_rows<T>(mut rows: Vec<T>, waits: impl Fn(&T) -> bool) -> (Vec<T>, usize) {
    if rows.len() <= PANEL_ROWS {
        return (rows, 0);
    }
    // Stable, so rows keep their order within each group.
    rows.sort_by_key(|row| !waits(row));
    let more = rows.len() - PANEL_ROWS;
    rows.truncate(PANEL_ROWS);
    (rows, more)
}

/// Whether the panel offers "Connect a profile" when it lists no
/// connection: only once a read found none and the newest read did not fail,
/// since a failed read keeps the last overview and the heading then says so.
pub(super) fn offers_connect(read: bool, unavailable: bool) -> bool {
    read && !unavailable
}

/// The CONNECTIONS heading's summary, each part with its colour: what waits
/// on the person in accent, refusals in attention, else how many are
/// connected.
pub(super) fn heading(summary: &Summary) -> Vec<(String, Badge)> {
    let counted = |count: usize, one: &str, many: &str| match count {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    let overview = &summary.overview;
    // A connection that ended for a reason the service gives is not counted:
    // it stays listed after the owners pair again, and the service tells the
    // owner once; its own row says it ended.
    let refused = overview
        .connections
        .iter()
        .filter(|p| p.state == "revocation_pending" && p.revocation_failure.is_some())
        .count();
    let parts = [
        (summary.reviews(), "to review", "to review", Badge::Waiting),
        (summary.requests(), "request", "requests", Badge::Waiting),
        (
            summary.declined_outgoing(),
            "declined",
            "declined",
            Badge::Failed,
        ),
        (refused, "refused", "refused", Badge::Failed),
    ];
    let mut heading: Vec<_> = parts
        .into_iter()
        .filter(|(count, ..)| *count > 0)
        .map(|(count, one, many, badge)| (counted(count, one, many), badge))
        .collect();
    if heading.is_empty() {
        let connected = overview
            .connections
            .iter()
            .filter(|p| p.state == "connected")
            .count();
        heading.push((format!("{connected} connected"), Badge::Quiet));
    }
    heading
}

impl Browser {
    pub(super) fn connections_workspace(&self) -> Option<&Workspace> {
        let space = self.layout.as_ref()?.model().workspace()?;
        matches!(self.workspace_profiles.route(space), Route::Bound(_)).then_some(space)
    }

    /// Whether the shown workspace already has its Connections pane.
    pub(super) fn has_connections(&self) -> bool {
        self.connections_workspace()
            .is_some_and(|space| existing_connections_pane(space).is_some())
    }

    /// Connections as a finder chose it, in the finder's pane `chooser` or
    /// where [`place`] says; once it shows, it selects the chosen row.
    pub(super) fn open_connections_choice(
        &mut self,
        selection: &Option<peer_inbox::Selection>,
        chooser: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Select the row's peer only if it took the request.
        let peer = selection.clone().and_then(|selection| {
            let space = self.connections_workspace()?;
            let (key, _, _) = self.peer_inboxes.get(&space.id)?;
            Some((
                space.id.clone(),
                key.clone(),
                peer_inbox::Opening::Peer(selection),
            ))
        });
        let target = self.creation_target();
        if self.open_connections(target.as_ref(), chooser, false, window, cx) && peer.is_some() {
            self.peer_to_open = peer;
        }
    }

    pub(super) fn open_profile_connections(
        &mut self,
        profile: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(update) = self
            .library
            .as_ref()
            .and_then(crate::library::Library::take_update)
        {
            self.apply(update);
        }
        if self.saving || self.save_failed {
            return;
        }
        let Some(layout) = &self.layout else {
            return;
        };
        self.draft = None;
        let existing = layout
            .model()
            .workspace()
            .filter(|s| s.profile_id.as_deref() == Some(profile))
            .or_else(|| {
                layout
                    .model()
                    .workspaces
                    .iter()
                    .find(|s| s.profile_id.as_deref() == Some(profile))
            });
        if let Some(space) = existing
            && let Some((tab, pane)) = existing_connections_pane(space)
        {
            let (id, t, p) = (space.id.clone(), tab.to_owned(), pane.to_owned());
            let model = self.layout.as_mut().unwrap().model_mut();
            model.choose_workspace(&id);
            model.choose_tab(&t);
            model.choose_pane(&p);
        } else if let Some(space) = existing {
            let (base, mut proposed) = layout.save_snapshot();
            proposed.choose_workspace(&space.id);
            if !show_in_new_pane(&mut proposed, ViewKind::Connections) {
                return;
            }
            self.creation_from = Some(Selection::capture(layout.model()));
            self.pending_save = Some((base, proposed));
            self.save(cx);
        } else if self
            .create_profile_workspace(profile, name, Some(ViewKind::Connections), cx)
            .is_none()
        {
            return;
        }
        window.activate_window();
        self.reset_focus = true;
        cx.notify();
    }

    /// Show the workspace of `profile`, one made for it now and named `name`
    /// if there is none: without a tab, it offers what to open first. One
    /// that could not reach the profile, as after it was left, tries again.
    pub(super) fn open_profile_workspace(
        &mut self,
        profile: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(update) = self
            .library
            .as_ref()
            .and_then(crate::library::Library::take_update)
        {
            self.apply(update);
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        let of = |space: &&agent_interface_model::Workspace| {
            space.profile_id.as_deref() == Some(profile)
        };
        let model = layout.model();
        let existing = model
            .workspace()
            .filter(of)
            .or_else(|| model.workspaces.iter().find(of))
            .cloned();
        if existing.is_none() && (self.saving || self.save_failed) {
            self.save_notice = Some(format!(
                "{name} is joined, but its workspace can't be made while another change is being saved. Add it with New workspace."
            ));
            cx.notify();
            return;
        }
        self.draft = None;
        match existing {
            Some(space) => {
                layout.model_mut().choose_workspace(&space.id);
                if self.workspace_profiles.failure(&space).is_some() {
                    self.workspace_profiles.retry(&space);
                }
            }
            None => {
                if self
                    .create_profile_workspace(profile, name, None, cx)
                    .is_none()
                {
                    return;
                }
            }
        }
        window.activate_window();
        self.reset_focus = true;
        cx.notify();
    }

    /// Make a workspace for `profile`, named `name`, showing `kind` in its
    /// pane (with none, it has no tab yet), and save it. Starts no agent.
    /// Returns its ID once the save has started.
    pub(super) fn create_profile_workspace(
        &mut self,
        profile: &str,
        name: &str,
        kind: Option<ViewKind>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let layout = self.layout.as_ref()?;
        let (base, mut proposed) = super::workspace::create_profile(layout, name)?;
        let id = proposed.selected.clone();
        let space = proposed.workspaces.iter_mut().find(|s| s.id == id)?;
        space.profile_id = Some(profile.to_owned());
        if let Some(kind) = kind
            && !show_in_new_pane(&mut proposed, kind)
        {
            return None;
        }
        self.creation_from = Some(Selection::capture(layout.model()));
        self.pending_save = Some((base, proposed));
        self.save(cx);
        Some(id)
    }

    /// Open Connections where [`place`] says; `new_tab` is Option-click.
    /// Returns whether it took the request.
    pub(super) fn open_connections(
        &mut self,
        target: Option<&creation_origin::Target>,
        chooser: Option<&str>,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(update) = self
            .library
            .as_ref()
            .and_then(crate::library::Library::take_update)
        {
            self.apply(update);
        }
        if self.saving || self.save_failed || !target.is_some_and(|t| self.creation_is_current(t)) {
            return false;
        }
        let Some(space) = self.connections_workspace() else {
            return false;
        };
        if let Some(pane) = chooser
            && !space
                .tabs
                .iter()
                .find(|tab| tab.id == space.selected)
                .is_some_and(|tab| {
                    tab.tree
                        .leaves()
                        .iter()
                        .any(|leaf| leaf.id == pane && leaf.empty)
                })
        {
            return false;
        }
        let Some(place) = place(self.layout.as_ref().unwrap().model(), chooser, new_tab) else {
            return false;
        };
        self.editing = None;
        self.chooser = None;
        self.tab_menu = None;
        self.workspace_menu = false;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        // Even to the pane it was begun from: opening a view leaves a draft.
        self.draft = None;
        match place {
            Place::Existing(tab, leaf) => {
                let model = self.layout.as_mut().unwrap().model_mut();
                model.choose_tab(&tab);
                model.choose_pane(&leaf);
                self.reset_focus = true;
                cx.notify();
                return true;
            }
            Place::Here(pane) => {
                return self.open_view(&pane, View::of(ViewKind::Connections), window, cx);
            }
            Place::Beside => {
                // Split the focused pane as any view opened beside it is.
                if let Some(pane) = self
                    .layout
                    .as_ref()
                    .and_then(|layout| layout.model().pane())
                    .map(|pane| pane.id.clone())
                {
                    self.open_beside(
                        &pane,
                        super::Beside::View(View::of(ViewKind::Connections)),
                        window,
                        cx,
                    );
                    return true;
                }
            }
            Place::NewTab => {}
        }
        let layout = self.layout.as_ref().unwrap();
        let (base, mut proposed) = layout.save_snapshot();
        if !add_view_tab(&mut proposed, ViewKind::Connections) {
            return false;
        }
        self.creation_from = Some(Selection::capture(layout.model()));
        self.pending_save = Some((base, proposed));
        self.save(cx);
        true
    }
}
