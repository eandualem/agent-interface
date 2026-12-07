//! Navigation to the selected workspace's profile connections.

use super::{
    Browser, Selection, creation_origin, peer_inbox::Summary, views::peer_rows::Badge,
    workspace_profiles::Route,
};
use agent_interface_core::{Layout, View, ViewKind, Workspace};
use agent_interface_roster::profiles::ConnectionKey;
use gpui::{App, AppContext, Context, Entity, Global, WeakEntity, Window};
use std::{collections::HashMap, time::Duration};

/// Return the live entity cached in global `G` for `key`, or construct, prune
/// dead entries, and store a new one.
pub(super) fn shared_entity<G, T>(
    key: ConnectionKey,
    map: impl Fn(&G) -> &HashMap<ConnectionKey, WeakEntity<T>>,
    map_mut: impl Fn(&mut G) -> &mut HashMap<ConnectionKey, WeakEntity<T>>,
    build: impl FnOnce(&mut Context<T>) -> T,
    cx: &mut App,
) -> Entity<T>
where
    G: Global + Default,
    T: 'static,
{
    if let Some(existing) = cx
        .try_global::<G>()
        .and_then(|sources| map(sources).get(&key))
        .and_then(|entity| entity.upgrade())
    {
        return existing;
    }
    let entity = cx.new(build);
    if !cx.has_global::<G>() {
        cx.set_global(G::default());
    }
    let entries = map_mut(cx.global_mut::<G>());
    entries.retain(|_, existing| existing.upgrade().is_some());
    entries.insert(key, entity.downgrade());
    entity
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

fn existing_pane(space: &Workspace, kind: ViewKind) -> Option<(&str, &str)> {
    space.tabs.iter().find_map(|tab| {
        tab.tree
            .leaves()
            .into_iter()
            .find(|leaf| leaf.view.as_ref().is_some_and(|view| view.kind == kind))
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

/// Where a sidebar, Jump or chooser action opens Connections or Access.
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

/// Choose where the view `kind` opens: the workspace's pane of it, else
/// the chooser's pane, else (unless `new_tab`) a visible empty pane, else
/// beside the focused pane; Access, a wide board too narrow beside a pane
/// for its list and an agent's card, gets a new tab instead. A running
/// terminal is never replaced.
fn place(model: &Layout, kind: ViewKind, chooser: Option<&str>, new_tab: bool) -> Option<Place> {
    let space = model.workspace()?;
    if let Some((tab, leaf)) = existing_pane(space, kind) {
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
        None if kind == ViewKind::Access => Place::NewTab,
        None => Place::Beside,
    })
}

fn add_connections_tab(model: &mut Layout) -> bool {
    add_view_tab(model, ViewKind::Connections)
}

/// Add a tab, named for the view `kind`, that shows it.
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
            && let Some((tab, pane)) = existing_pane(space, ViewKind::Connections)
        {
            let (id, t, p) = (space.id.clone(), tab.to_owned(), pane.to_owned());
            let model = self.layout.as_mut().unwrap().model_mut();
            model.choose_workspace(&id);
            model.choose_tab(&t);
            model.choose_pane(&p);
        } else {
            let (base, mut proposed) = if let Some(space) = existing {
                let (base, mut proposed) = layout.save_snapshot();
                proposed.choose_workspace(&space.id);
                (base, proposed)
            } else {
                let Some((base, mut proposed)) = super::workspace::create_profile(layout, name)
                else {
                    return;
                };
                let id = proposed.selected.clone();
                let Some(space) = proposed.workspaces.iter_mut().find(|s| s.id == id) else {
                    return;
                };
                space.profile_id = Some(profile.to_owned());
                (base, proposed)
            };
            let added = match visible_empty(&proposed).map(str::to_owned) {
                Some(leaf) => {
                    let Some(tab) = proposed.tab() else {
                        return;
                    };
                    let tab = tab.id.clone();
                    proposed.choose_pane(&leaf);
                    proposed.show_view(&tab, &leaf, View::of(ViewKind::Connections))
                }
                None => add_connections_tab(&mut proposed),
            };
            if !added {
                return;
            }
            self.creation_from = Some(Selection::capture(layout.model()));
            self.pending_save = Some((base, proposed));
            self.save(cx);
        }
        window.activate_window();
        self.reset_focus = true;
        cx.notify();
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
        self.open_profile_view(ViewKind::Connections, target, chooser, new_tab, window, cx)
    }

    /// Open Access where [`place`] says, as Jump does.
    pub(super) fn open_access(
        &mut self,
        target: &creation_origin::Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.open_profile_view(ViewKind::Access, Some(target), None, false, window, cx)
    }

    /// Open the profile's view `kind` where [`place`] says.
    fn open_profile_view(
        &mut self,
        kind: ViewKind,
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
        let Some(place) = place(
            self.layout.as_ref().unwrap().model(),
            kind,
            chooser,
            new_tab,
        ) else {
            return false;
        };
        self.editing = None;
        self.chooser = None;
        self.tab_menu = None;
        self.workspace_menu = false;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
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
                return self.open_view(&pane, View::of(kind), window, cx);
            }
            Place::Beside => {
                // Split the focused pane as any view opened beside it is.
                if let Some(pane) = self
                    .layout
                    .as_ref()
                    .and_then(|layout| layout.model().pane())
                    .map(|pane| pane.id.clone())
                {
                    self.open_beside(&pane, super::Beside::View(View::of(kind)), window, cx);
                    return true;
                }
            }
            Place::NewTab => {}
        }
        let layout = self.layout.as_ref().unwrap();
        let (base, mut proposed) = layout.save_snapshot();
        if !add_view_tab(&mut proposed, kind) {
            return false;
        }
        self.creation_from = Some(Selection::capture(layout.model()));
        self.pending_save = Some((base, proposed));
        self.save(cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_reuses_a_visible_empty_sibling() {
        let mut model = Layout::initial("/".into());
        let terminal = model.pane().unwrap().id.clone();
        assert!(model.split(agent_interface_core::Direction::Right, "/".into(), true));
        let chooser = model.pane().unwrap().id.clone();
        assert!(model.choose_pane(&terminal));
        assert_eq!(visible_empty(&model), Some(chooser.as_str()));
        model.set_focus_mode(true);
        assert_eq!(visible_empty(&model), None);
    }

    #[test]
    fn connections_open_in_its_pane_else_an_empty_one_else_beside_the_focused_one() {
        let mut model = Layout::initial("/".into());
        let terminal = model.pane().unwrap().id.clone();
        let tab = model.tab().unwrap().id.clone();
        // Only a terminal: beside it, or a new tab with Option.
        assert_eq!(
            place(&model, ViewKind::Connections, None, false),
            Some(Place::Beside)
        );
        // Access takes a tab of its own rather than a narrow split.
        assert_eq!(
            place(&model, ViewKind::Access, None, false),
            Some(Place::NewTab)
        );
        assert_eq!(
            place(&model, ViewKind::Connections, None, true),
            Some(Place::NewTab)
        );
        // The chooser names its own pane.
        assert_eq!(
            place(&model, ViewKind::Connections, Some("chooser"), true),
            Some(Place::Here("chooser".into()))
        );

        // Once a Connections pane is open beside it, every way of opening
        // focuses that pane.
        let mut beside = model.clone();
        assert!(beside.split(agent_interface_core::Direction::Right, "/".into(), true));
        let opened = beside.pane().unwrap().id.clone();
        assert!(beside.show_view(&tab, &opened, View::of(ViewKind::Connections)));
        assert!(beside.choose_pane(&terminal));
        for new_tab in [false, true] {
            assert_eq!(
                place(&beside, ViewKind::Connections, None, new_tab),
                Some(Place::Existing(tab.clone(), opened.clone()))
            );
        }

        // A visible empty pane is used, unless Option asks for a new tab.
        assert!(model.split(agent_interface_core::Direction::Below, "/".into(), true));
        let empty = model.pane().unwrap().id.clone();
        assert!(model.choose_pane(&terminal));
        assert_eq!(
            place(&model, ViewKind::Connections, None, false),
            Some(Place::Here(empty))
        );
        assert_eq!(
            place(&model, ViewKind::Connections, None, true),
            Some(Place::NewTab)
        );
    }

    #[test]
    fn past_five_rows_those_waiting_come_first_then_how_many_more() {
        let few: Vec<(u8, bool)> = (0..5).map(|n| (n, n == 4)).collect();
        assert_eq!(panel_rows(few.clone(), |row| row.1), (few, 0));
        let many: Vec<(u8, bool)> = (0..8).map(|n| (n, n % 3 == 2)).collect();
        let (shown, more) = panel_rows(many, |row| row.1);
        assert_eq!(more, 3);
        assert_eq!(
            shown.iter().map(|row| row.0).collect::<Vec<_>>(),
            [2, 5, 0, 1, 3]
        );
        assert_eq!(
            panel_rows(Vec::<(u8, bool)>::new(), |row| row.1),
            (Vec::new(), 0)
        );
    }

    #[test]
    fn connect_a_profile_shows_only_for_a_good_read_that_found_none() {
        assert!(offers_connect(true, false));
        // Not read yet, or the newest read failed with an older one kept.
        assert!(!offers_connect(false, false));
        assert!(!offers_connect(true, true));
        assert!(!offers_connect(false, true));
    }

    #[test]
    fn the_heading_says_what_waits_in_accent_and_refusals_in_attention() {
        use agent_interface_roster::profiles::peers as api;
        let invitation = |id: &str, direction, state: &str| api::Invitation {
            request_id: id.into(),
            peer_id: format!("peer-{id}"),
            display_name: None,
            direction,
            expires_at: "2026-11-30T00:00:00Z".into(),
            state: state.into(),
            generation: None,
        };
        let overview = |pending_reviews, invitations| api::Overview {
            local_id: "local".into(),
            invitations,
            connections: Vec::new(),
            pending_reviews,
            pending_share_reviews: 0,
        };
        let summary = Summary::from_overview(overview(
            2,
            vec![
                invitation("a", api::Direction::Incoming, "pending"),
                invitation("b", api::Direction::Outgoing, "declined"),
                // Neither waits on the person nor failed.
                invitation("c", api::Direction::Outgoing, "pending"),
            ],
        ));
        assert_eq!(
            heading(&summary),
            [
                ("2 to review".to_owned(), Badge::Waiting),
                ("1 request".to_owned(), Badge::Waiting),
                ("1 declined".to_owned(), Badge::Failed),
            ]
        );
        let quiet = Summary::from_overview(overview(0, Vec::new()));
        assert_eq!(heading(&quiet), [("0 connected".to_owned(), Badge::Quiet)]);
    }

    #[test]
    fn navigation_finds_the_saved_view_in_its_own_workspace() {
        let mut model = Layout::initial("/".into());
        let terminal = model.pane().unwrap().clone();
        assert!(add_connections_tab(&mut model));
        assert!(
            model
                .workspace()
                .unwrap()
                .tabs
                .iter()
                .flat_map(|t| t.tree.leaves())
                .any(|leaf| *leaf == terminal)
        );
        let tab = model.tab().unwrap().id.clone();
        let pane = model.pane().unwrap().id.clone();
        assert!(!model.pane().unwrap().runs_terminal());
        model.add_tab(Some("Connections".into()), "/".into(), true);
        assert_eq!(
            existing_pane(model.workspace().unwrap(), ViewKind::Connections),
            Some((tab.as_str(), pane.as_str()))
        );
        // Each view finds only its own pane.
        assert_eq!(
            existing_pane(model.workspace().unwrap(), ViewKind::Access),
            None
        );
        assert!(add_view_tab(&mut model, ViewKind::Access));
        let access = (
            model.tab().unwrap().id.clone(),
            model.pane().unwrap().id.clone(),
        );
        assert_eq!(
            existing_pane(model.workspace().unwrap(), ViewKind::Connections),
            Some((tab.as_str(), pane.as_str()))
        );
        assert_eq!(
            place(&model, ViewKind::Access, None, false),
            Some(Place::Existing(access.0.clone(), access.1.clone()))
        );
        assert_eq!(
            place(&model, ViewKind::Connections, None, false),
            Some(Place::Existing(tab.clone(), pane.clone()))
        );
        model.add_workspace("Other".into());
        assert_eq!(
            existing_pane(model.workspace().unwrap(), ViewKind::Connections),
            None
        );
    }
}
