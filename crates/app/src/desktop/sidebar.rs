//! The navigation panel: workspace block, tabs, agents and the
//! workspace switcher. Layout and colours come from the design tokens.

use crate::desktop::components::Scrolling as _;
use std::{collections::HashMap, rc::Rc};

use gpui::{AnyElement, Context, EntityId, SharedString, Window, div, prelude::*, px};

use super::{
    Browser, agent_status, components as ui,
    design::{colors, tokens},
    icons, settings,
};
use ui::AgentState;

mod agents;
mod rail;
mod sections;
#[cfg(test)]
mod tests;

#[derive(Clone)]
pub(super) struct TabDrag {
    origin: Option<super::navigation_origin::Origin>,
    browser: EntityId,
    workspace: String,
    tab: String,
    name: String,
}

impl Render for TabDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        drag_preview("dragged-tab", self.name.clone())
    }
}

#[derive(Clone)]
struct WorkspaceDrag {
    browser: EntityId,
    workspace: String,
    name: String,
}

impl Render for WorkspaceDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // A slot is too small to see a line through the copy: the copy rides
        // a switcher row higher, clear of the strip, so the line at the slot
        // under the pointer shows at full strength. GPUI lays the drag view
        // out as a root, which ignores its own offset, so the copy is a child.
        div().child(
            drag_preview("dragged-workspace", self.name.clone())
                .relative()
                .top(px(-tokens().size.slot_row)),
        )
    }
}

/// What follows the pointer: see-through, so the line under it shows where
/// the item will land.
pub(super) fn drag_preview(id: &'static str, name: String) -> gpui::Stateful<gpui::Div> {
    ui::row(id, true)
        .bg(colors().panel)
        .text_color(colors().text)
        .opacity(colors().pane_dim)
        .child(name)
}

/// A dropped tab or workspace: where it goes, by id, so a drop made while a
/// save runs can be applied to the layout that save leaves.
pub(super) enum Reorder {
    Tab {
        origin: Option<super::navigation_origin::Origin>,
        workspace: String,
        tab: String,
        destination: String,
        after: bool,
    },
    Workspace {
        source: String,
        destination: String,
        after: bool,
    },
    /// A tab dropped where no tab is to drop it on: pinned into the empty
    /// pinned well, or unpinned into the empty list under a full one.
    Pin {
        origin: Option<super::navigation_origin::Origin>,
        workspace: String,
        tab: String,
        pinned: bool,
    },
}

/// What the empty place a dragged tab is pinned or unpinned in is called
/// while the drag would land on it.
const PIN_ZONE: &str = "pin-zone";

/// The panel keeps this many tabs in sight, the pinned ones included, before
/// the rest scroll, and room for at least [`LEAST_LOOSE`] unpinned ones.
const TABS_IN_SIGHT: usize = 12;
const LEAST_LOOSE: usize = 3;

/// How many unpinned tabs are in sight before their list scrolls, with
/// `pinned` tabs above them.
fn loose_room(pinned: usize) -> usize {
    TABS_IN_SIGHT.saturating_sub(pinned).max(LEAST_LOOSE)
}

/// A section at the foot of the tabs' column: its element, which fills the
/// height it is given, and its whole and least height.
type Part = (AnyElement, f32, f32);

/// The tabs' column's height, and the element that measures it as drawn.
struct TabsRoom {
    height: f32,
    measure: AnyElement,
}

/// The heights `room` gives parts that want a whole and a least height,
/// listed in the order they give way: all whole while they fit, else each
/// gives way to its least before the next gives any.
fn share(room: f32, parts: [(f32, f32); 4]) -> [f32; 4] {
    let mut over = parts.iter().map(|(full, _)| full).sum::<f32>() - room;
    parts.map(|(full, least)| {
        let give = over.clamp(0.0, (full - least).max(0.0));
        over -= give;
        full - give
    })
}

/// A length as GPUI lays it out at `scale`: on whole device pixels, a half
/// rounded down.
fn snapped(length: f32, scale: f32) -> f32 {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    (length * scale - 0.5).ceil().max(0.0) / scale
}

/// How tall `count` rows a hairline apart are laid out at `scale`.
fn rows_height(count: usize, scale: f32) -> f32 {
    let t = tokens();
    let count = count as f32;
    count * snapped(t.size.row, scale) + (count - 1.0).max(0.0) * snapped(t.size.hairline, scale)
}

/// The room under the panel's sections for the switcher strip, which
/// stands over the panel's foot with a margin all round.
fn switcher_foot() -> f32 {
    let t = tokens();
    t.size.slot_row + 2.0 * t.space.s8
}

/// Which way an unpinned tab out of sight lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Beyond {
    Above,
    Below,
}

/// Whether `modifiers` are the ones that pick a tab by its number
/// (`shortcuts::numbered`), so the first nine tabs show their keys.
pub(super) fn numbers_held(modifiers: &gpui::Modifiers) -> bool {
    let picks = if cfg!(target_os = "macos") {
        modifiers.platform && !modifiers.alt
    } else {
        modifiers.alt && !modifiers.platform
    };
    picks && !modifiers.control && !modifiers.shift && !modifiers.function
}

/// A pane's place in a tab's layout picture.
#[derive(Debug, PartialEq)]
struct LayoutCell<'a> {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    leaf: &'a agent_interface_model::Leaf,
}

/// Where each pane of `tree` sits in a picture `size` wide and high, in tree
/// order: each split keeps its ratio with `gap` between its sides, and no
/// cell is drawn thinner than `least`, kept inside the picture.
fn layout_cells(
    tree: &agent_interface_model::Node,
    size: (f32, f32),
    gap: f32,
    least: f32,
) -> Vec<LayoutCell<'_>> {
    use agent_interface_model::{Direction, Node};
    fn place<'a>(
        node: &'a Node,
        (x, y, w, h): (f32, f32, f32, f32),
        gap: f32,
        cells: &mut Vec<LayoutCell<'a>>,
    ) {
        match node {
            Node::Leaf(leaf) => cells.push(LayoutCell { x, y, w, h, leaf }),
            Node::Split {
                direction,
                ratio,
                first,
                second,
                ..
            } => {
                let half = gap / 2.0;
                let (one, two) = match direction {
                    Direction::Right => {
                        let at = w * *ratio as f32;
                        ((x, y, at - half, h), (x + at + half, y, w - at - half, h))
                    }
                    Direction::Below => {
                        let at = h * *ratio as f32;
                        ((x, y, w, at - half), (x, y + at + half, w, h - at - half))
                    }
                };
                place(first, one, gap, cells);
                place(second, two, gap, cells);
            }
        }
    }
    let mut cells = Vec::new();
    place(tree, (0.0, 0.0, size.0, size.1), gap, &mut cells);
    for cell in &mut cells {
        cell.w = cell.w.max(least);
        cell.h = cell.h.max(least);
        cell.x = cell.x.min(size.0 - cell.w);
        cell.y = cell.y.min(size.1 - cell.h);
    }
    cells
}

/// The line that shows where a dragged item will land: along the top or
/// bottom edge of a row, or the left or right edge of a workspace slot.
fn landing_line(vertical: bool, after: bool) -> gpui::Div {
    let width = px(tokens().size.focus_ring);
    let line = div().absolute().bg(colors().focus);
    match (vertical, after) {
        (false, false) => line.left_0().right_0().top_0().h(width),
        (false, true) => line.left_0().right_0().bottom_0().h(width),
        (true, false) => line.top_0().bottom_0().left_0().w(width),
        (true, true) => line.top_0().bottom_0().right_0().w(width),
    }
}

/// Begin a drag: the copy that follows the pointer, and no landing left
/// over from a drag released away from every row or slot. Until the next
/// press, the press is a drag, not a click (see `dragged_since_press`).
fn start_drag<T: Clone + Render>(
    cx: &Context<Browser>,
) -> impl Fn(&T, gpui::Point<gpui::Pixels>, &mut Window, &mut gpui::App) -> gpui::Entity<T> + 'static
{
    let browser = cx.entity().downgrade();
    move |dragged, _, _, cx| {
        let _ = browser.update(cx, |browser, _| {
            browser.reorder_target = None;
            browser.dragged_since_press = true;
        });
        cx.new(|_| dragged.clone())
    }
}

fn reorder_tab_proposal(
    layout: &crate::library::WindowLayout,
    workspace: &str,
    source: &str,
    destination: &str,
    after: bool,
) -> Option<(
    agent_interface_store::Document,
    agent_interface_model::Layout,
)> {
    let (base, mut proposed) = layout.save_snapshot();
    if proposed.selected != workspace || source == destination {
        return None;
    }
    let space = proposed
        .workspaces
        .iter_mut()
        .find(|space| space.id == workspace)?;
    let from = space.tabs.iter().position(|tab| tab.id == source)?;
    let at = space.tabs.iter().position(|tab| tab.id == destination)?;
    // A tab dropped among the pinned tabs is pinned; among the rest, not.
    let pinned = space.tabs[at].pinned;
    let mut tab = space.tabs.remove(from);
    let repinned = tab.pinned != pinned;
    tab.pinned = pinned;
    let to = space.tabs.iter().position(|tab| tab.id == destination)? + usize::from(after);
    space.tabs.insert(to, tab);
    (to != from || repinned).then_some((base, proposed))
}

fn pin_tab_proposal(
    layout: &crate::library::WindowLayout,
    workspace: &str,
    tab: &str,
    pinned: bool,
) -> Option<(
    agent_interface_store::Document,
    agent_interface_model::Layout,
)> {
    let (base, mut proposed) = layout.save_snapshot();
    proposed.workspace().filter(|space| space.id == workspace)?;
    // Pinned, it joins the pinned ones; unpinned, it leaves them for the
    // first place below. Already so, nothing changes.
    proposed
        .set_tab_pinned(tab, pinned)
        .then_some((base, proposed))
}

fn reorder_workspace_proposal(
    layout: &crate::library::WindowLayout,
    source: &str,
    destination: &str,
    after: bool,
) -> Option<(
    agent_interface_store::Document,
    agent_interface_model::Layout,
)> {
    let (base, mut proposed) = layout.save_snapshot();
    proposed
        .move_workspace(source, destination, after)
        .then_some((base, proposed))
}

fn section_toggle(label: &'static str, collapsed: bool) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(label)
            .role(gpui::accesskit::Role::Button)
            .aria_label(if collapsed {
                format!("Expand {label}")
            } else {
                format!("Collapse {label}")
            })
            .focusable()
            .tab_stop(true)
            .focus_visible(|el| {
                el.border(px(t.size.focus_ring))
                    .border_color(colors().focus)
            })
            .h(px(t.space.s28))
            .mx(px(t.space.s8))
            .rounded(px(t.radius.row))
            .pl(px(t.space.s6))
            .pr(px(t.space.s10))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s4))
            .cursor_pointer()
            .text_color(c.muted)
            .hover(|el| el.bg(ui::wash(false))),
        &t.text.label,
    )
    .child(ui::icon(
        if collapsed {
            "chevron-right"
        } else {
            "chevron-down"
        },
        t.size.icon,
        c.muted,
    ))
    .child(div().flex_1().child(label))
}

/// Whether a tab row can be dragged. A save that is running does not stop
/// it: the drop waits for that save. A failed save still waiting for Retry
/// does, as it stops every other edit, and so does editing the tab's name.
fn tab_row_draggable(editing: bool, save_failed: bool) -> bool {
    !editing && !save_failed
}

/// Whether a click inside a tab row ends a drag rather than activating
/// what it is on. Only a mouse release can end the press that started a
/// drag; Enter, Space and taps always activate.
fn click_ends_drag(dragged_since_press: bool, click: &gpui::ClickEvent) -> bool {
    dragged_since_press && matches!(click, gpui::ClickEvent::Mouse(_))
}

/// Where a drop on `bounds` at `pointer` lands: after it past its middle,
/// across for a workspace slot (`vertical` line) and down for a tab row.
/// None outside the part of it its list shows (`visible`), where a drop
/// cannot land.
fn landing_at(
    bounds: gpui::Bounds<gpui::Pixels>,
    visible: gpui::Bounds<gpui::Pixels>,
    pointer: gpui::Point<gpui::Pixels>,
    vertical: bool,
) -> Option<bool> {
    (bounds.contains(&pointer) && visible.contains(&pointer)).then(|| {
        if vertical {
            pointer.x > bounds.center().x
        } else {
            pointer.y > bounds.center().y
        }
    })
}

impl Browser {
    /// Apply a drop now, or once the save that is running finishes.
    pub(super) fn drop_reorder(&mut self, reorder: Reorder, cx: &mut Context<Self>) {
        let Some(proposal) = self.reorder_proposal(reorder) else {
            return;
        };
        self.pending_save = Some(proposal);
        self.name_click = None;
        self.close_menus();
        self.save(cx);
    }

    /// The layout a drop saves, or none: a drop made while a save runs is
    /// kept for when it finishes; after a failed save, a moved or missing
    /// item or a changed workspace connection, nothing happens.
    fn reorder_proposal(
        &mut self,
        reorder: Reorder,
    ) -> Option<(
        agent_interface_store::Document,
        agent_interface_model::Layout,
    )> {
        self.reorder_target = None;
        if self.save_failed {
            return None;
        }
        if self.saving {
            self.queued_reorder = Some(reorder);
            return None;
        }
        if let Some(update) = self
            .library
            .as_ref()
            .and_then(crate::library::Library::take_update)
        {
            self.apply(update);
        }
        let layout = self.layout.as_ref()?;
        match &reorder {
            Reorder::Tab {
                origin,
                workspace,
                tab,
                destination,
                after,
            } => self
                .selected_origin_is_current(origin.as_ref())
                .then(|| reorder_tab_proposal(layout, workspace, tab, destination, *after))
                .flatten(),
            Reorder::Workspace {
                source,
                destination,
                after,
            } => reorder_workspace_proposal(layout, source, destination, *after),
            Reorder::Pin {
                origin,
                workspace,
                tab,
                pinned,
            } => self
                .selected_origin_is_current(origin.as_ref())
                .then(|| pin_tab_proposal(layout, workspace, tab, *pinned))
                .flatten(),
        }
    }

    /// When a save finishes, the drop made during it: applied after a save
    /// that was stored, retained while a failed save (`None`) waits for Retry,
    /// and discarded after one that conflicted so its notice that the edit was
    /// not saved stays shown.
    pub(super) fn finish_queued_reorder(
        &mut self,
        saved: Option<&agent_interface_store::Reconciliation>,
    ) -> Option<Reorder> {
        let saved = saved?;
        self.queued_reorder.take().filter(|_| !saved.conflict)
    }

    /// Where a drag over `target` would land: before it, or after it when the
    /// pointer is past its middle. Shown only while the pointer is over it
    /// and over the part of its list shown (`visible`); `vertical` for items
    /// side by side, whose middle is across.
    fn track_landing(
        &mut self,
        target: &str,
        bounds: gpui::Bounds<gpui::Pixels>,
        position: gpui::Point<gpui::Pixels>,
        visible: gpui::Bounds<gpui::Pixels>,
        vertical: bool,
        cx: &mut Context<Self>,
    ) {
        let landing = if let Some(after) = landing_at(bounds, visible, position, vertical) {
            Some((target.to_owned(), after))
        } else if self
            .reorder_target
            .as_ref()
            .is_some_and(|(shown, _)| shown == target)
        {
            None
        } else {
            return;
        };
        if self.reorder_target != landing {
            self.reorder_target = landing;
            cx.notify();
        }
    }

    /// Whether a dragged tab can still land among the tabs shown: they are
    /// its workspace's, on the same connection, and the tab is still there.
    /// After switching workspace mid-drag, no line promises a drop that
    /// `reorder_proposal` would refuse.
    fn tab_drag_lands_here(
        &self,
        origin: Option<&super::navigation_origin::Origin>,
        workspace: &str,
        tab: &str,
    ) -> bool {
        self.selected_origin_is_current(origin)
            && self
                .layout
                .as_ref()
                .and_then(|layout| layout.model().workspace())
                .is_some_and(|space| {
                    space.id == workspace && space.tabs.iter().any(|shown| shown.id == tab)
                })
    }

    /// Whether a dragged workspace is still in the library.
    fn workspace_exists(&self, workspace: &str) -> bool {
        self.layout.as_ref().is_some_and(|layout| {
            layout
                .model()
                .workspaces
                .iter()
                .any(|space| space.id == workspace)
        })
    }

    /// Whether the drop on `target` lands after it. GPUI ends the drag
    /// before it calls a drop listener, so this reads the last landing shown.
    fn dropped_after(&self, target: &str) -> bool {
        self.reorder_target
            .as_ref()
            .is_some_and(|(shown, after)| shown == target && *after)
    }

    /// The landing line for `target`, while a drag is over it.
    fn landing(&self, target: &str, cx: &Context<Self>) -> Option<bool> {
        self.reorder_target
            .as_ref()
            .filter(|(shown, _)| shown == target && cx.has_active_drag())
            .map(|(_, after)| *after)
    }

    /// Each agent's state, or none in a workspace without a profile or while
    /// its profile's roster is unavailable.
    pub(super) fn agent_states(&self) -> Option<std::rc::Rc<HashMap<String, AgentState>>> {
        self.active_agents()?.active()
    }

    /// The state of the agent an attachment shows. A profile's agents run on
    /// its tmux server, so a same-name session on another server is not that
    /// agent.
    pub(super) fn attachment_state(
        &self,
        attachment: &agent_interface_model::Attachment,
        states: Option<&HashMap<String, AgentState>>,
    ) -> Option<AgentState> {
        let state = states?.get(&attachment.session).copied()?;
        let space = self.layout.as_ref()?.model().workspace()?;
        match self.workspace_profiles.route(space) {
            super::workspace_profiles::Route::Bound(connection) => {
                shows_agent_of(attachment, connection).then_some(state)
            }
            _ => None,
        }
    }

    pub(super) fn attachment_state_in(
        &self,
        space: &agent_interface_model::Workspace,
        attachment: &agent_interface_model::Attachment,
    ) -> Option<AgentState> {
        let states = self.workspace_agents(space)?.active()?;
        let matches = match self.workspace_profiles.route(space) {
            super::workspace_profiles::Route::Bound(connection) => {
                shows_agent_of(attachment, connection)
            }
            super::workspace_profiles::Route::Standalone
            | super::workspace_profiles::Route::Unavailable => false,
        };
        matches
            .then(|| states.get(&attachment.session).copied())
            .flatten()
    }

    fn workspace_attention_context<'a>(
        &'a self,
        space: &agent_interface_model::Workspace,
    ) -> Option<(
        std::rc::Rc<HashMap<String, AgentState>>,
        &'a agent_interface_roster::profiles::Connection,
    )> {
        let states = self.workspace_agents(space)?.active()?;
        let connection = match self.workspace_profiles.route(space) {
            super::workspace_profiles::Route::Bound(connection) => connection,
            super::workspace_profiles::Route::Standalone
            | super::workspace_profiles::Route::Unavailable => return None,
        };
        Some((states, connection))
    }

    pub(super) fn workspace_needs_you(&self, space: &agent_interface_model::Workspace) -> bool {
        let Some((states, connection)) = self.workspace_attention_context(space) else {
            return false;
        };
        space
            .tabs
            .iter()
            .any(|tab| tab_needs_you_in(tab, &states, connection))
    }

    /// The panel's width: the rail's when collapsed, else the dragged
    /// width, else the design's default.
    pub(super) fn sidebar_width(&self, window: &Window) -> gpui::Pixels {
        let t = tokens();
        if self.railed() {
            return px(t.size.rail);
        }
        let width = settings::sidebar_width().map_or(t.size.panel_width, |width| width as f32);
        px(width)
            .min((window.viewport_size().width - px(t.size.panel_width)).max(px(t.size.panel_min)))
    }

    /// Whether the panel shows as its rail: collapsed, and not naming a
    /// workspace or tab, which takes the whole panel until it ends.
    pub(super) fn railed(&self) -> bool {
        settings::sidebar_collapsed() && self.editing.is_none()
    }

    /// One row for macOS's window controls while they are visible; in full
    /// screen, and on Linux, whose window buttons are never in the panel,
    /// only the space above the workspace block.
    pub(super) fn sidebar_top(&self, window: &Window) -> f32 {
        let t = tokens();
        if cfg!(target_os = "macos") && !window.is_fullscreen() {
            t.size.controls_row
        } else {
            t.space.s8
        }
    }

    pub(super) fn sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // The agents block lists them again when it shows.
        self.page_rows.clear();
        self.reveal_after_frame(window, cx);
        if self.railed() {
            return self.rail(window, cx);
        }
        let t = tokens();
        let width = self.sidebar_width(window);
        let agents = self.agents_block(window, cx);
        let connections = self.connections_block(cx);
        self.panel_card(width, window)
            .pb(px(switcher_foot()))
            .child(self.workspace_block(cx))
            .child(self.tab_list(agents, connections, window, cx))
            .child(self.switcher(width, false, cx))
            .when(!settings::sidebar_collapsed(), |el| {
                el.child(
                    // The right edge resizes the panel, unless it is open only
                    // while a name is edited.
                    div()
                        .id("sidebar-resize")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(-t.space.s2))
                        .w(px(t.space.s4))
                        .cursor(gpui::CursorStyle::ResizeLeftRight)
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |browser, event: &gpui::MouseDownEvent, _, cx| {
                                browser.sidebar_drag =
                                    Some((event.position.x, width, settings::sidebar_width()));
                                cx.stop_propagation();
                            }),
                        ),
                )
            })
            .into_any_element()
    }

    /// The panel, straight on the window the whole height of the window,
    /// with the row for the window controls at its top.
    fn panel_card(&self, width: gpui::Pixels, window: &Window) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), colors());
        div()
            .id("sidebar")
            .relative()
            .w(width)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .font_family(t.font.ui.clone())
            .text_color(c.text)
            // The window controls sit here; the strip moves the window.
            .child(
                div()
                    .id("titlebar")
                    .w_full()
                    .h(px(self.sidebar_top(window)))
                    .flex_shrink_0()
                    .on_mouse_down(gpui::MouseButton::Left, |event, window, _| {
                        if event.click_count == 2 {
                            window.titlebar_double_click();
                        } else {
                            window.start_window_move();
                        }
                    }),
            )
    }

    /// Collapse the panel to its rail, or expand it again, and keep that.
    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        settings::set_sidebar_collapsed(!settings::sidebar_collapsed());
        self.close_menus();
        self.save_panel_settings("Navigation panel not saved", cx);
    }

    /// Save the panel's settings, saying so if that fails, and repaint every
    /// window, which share them.
    pub(super) fn save_panel_settings(&self, failed: &'static str, cx: &mut Context<Self>) {
        let (done, saved) = futures::channel::oneshot::channel();
        settings::save_in_background(settings::Settings::current(), move |result| {
            let _ = done.send(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Err(error)) = saved.await {
                let _ = this.update(cx, |browser, cx| {
                    browser.save_notice = Some(format!("{failed}: {error}"));
                    cx.notify();
                });
            }
        })
        .detach();
        cx.refresh_windows();
    }

    /// The current workspace: icon tile, name, tab count and profile, and the
    /// button that collapses the panel.
    fn workspace_block(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let origin = self.selected_navigation_origin();
        let menu_origin = origin.clone();
        let (t, c) = (tokens(), colors());
        let space = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace());
        let name = space.map_or("Workspaces".to_owned(), |space| space.name.clone());
        // The tab count, and the profile the workspace belongs to, which the
        // status row no longer says.
        let detail = space.map(|space| {
            let tabs = match space.tabs.len() {
                0 => "no tabs".to_owned(),
                1 => "1 tab".to_owned(),
                count => format!("{count} tabs"),
            };
            match self.workspace_profiles.profile_name(space) {
                Some(profile) if profile != space.name => format!("{tabs} · {profile}"),
                _ => tabs,
            }
        });
        let editing = self.editing.as_ref().is_some_and(|edit| !edit.tab);
        let tile = self.workspace_tile();
        let bounds = Rc::clone(&self.workspace_block_bounds);
        div()
            .id("workspace-block")
            .relative()
            .child(
                gpui::canvas(|_, _, _| (), move |drawn, (), _, _| bounds.set(Some(drawn)))
                    .absolute()
                    .inset_0(),
            )
            .mx(px(t.space.s8))
            .p(px(t.size.workspace_block_padding))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .rounded(px(t.radius.slot))
            .when(!editing, |el| {
                el.cursor_pointer().hover(|el| el.bg(ui::wash(false)))
            })
            .child(tile)
            .child(if editing {
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.name_editor(cx))
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        ui::text(
                            div().overflow_hidden().whitespace_nowrap().text_ellipsis(),
                            &t.text.workspace,
                        )
                        .child(name),
                    )
                    .children(detail.map(|detail| {
                        ui::text(
                            div()
                                .text_color(c.muted)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis(),
                            &t.text.meta,
                        )
                        .child(detail)
                    }))
                    .into_any_element()
            })
            // Not while a name is edited: the panel may be open only for that.
            .when(self.editing.is_none(), |el| {
                el.pr(px(t.space.s4)).child(
                    ui::nav_icon_button("collapse-navigation", "panel-left-close", true)
                        .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Collapse navigation")).into())
                        .on_click(cx.listener(|browser, _, _, cx| {
                            cx.stop_propagation();
                            browser.toggle_sidebar(cx);
                        })),
                )
            })
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |browser, event: &gpui::MouseDownEvent, window, cx| {
                    if !browser.selected_origin_is_current(menu_origin.as_ref()) {
                        return;
                    }
                    browser.open_workspace_menu(event.position, window, cx);
                    cx.stop_propagation();
                }),
            )
            .on_click(
                cx.listener(move |browser, event: &gpui::ClickEvent, window, cx| {
                    if !browser.selected_origin_is_current(origin.as_ref()) {
                        return;
                    }
                    if browser.editing.is_some() {
                        return;
                    }
                    if event.click_count() == 2 {
                        browser.close_menus();
                        browser.begin_name_from(false, origin.as_ref(), window, cx);
                    } else if browser.workspace_menu {
                        browser.close_menus();
                    } else {
                        // Below the block, aligned with it, so the name stays
                        // in sight; a press at the keyboard has no position.
                        let at = browser
                            .workspace_block_bounds
                            .get()
                            .map_or(event.position(), |drawn| {
                                gpui::point(drawn.left(), drawn.bottom() + px(t.space.s4))
                            });
                        browser.open_workspace_menu(at, window, cx);
                    }
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// The current workspace's tile: its icon, else its number.
    fn workspace_tile(&self) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let space = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace());
        let symbol = space
            .and_then(|space| icons::workspace(space.symbol.as_deref(), space.icon.as_deref()));
        let number = self.layout.as_ref().and_then(|layout| {
            let model = layout.model();
            model
                .workspaces
                .iter()
                .position(|space| space.id == model.selected)
        });
        let tile = div()
            .size(px(t.size.workspace_tile))
            .flex_shrink_0()
            .rounded(px(t.radius.slot))
            .bg(c.accent_soft)
            .flex()
            .items_center()
            .justify_center()
            .text_color(c.accent);
        match symbol {
            Some(symbol) => tile.child(ui::icon(symbol, t.size.icon_large, c.accent)),
            None => ui::text(tile, &t.text.row_selected)
                .child(number.map_or(String::new(), |n| (n + 1).to_string())),
        }
    }

    /// Where a dragged tab is pinned or unpinned while no tab is there to
    /// drop it on: `pins` for the empty well while no tab is pinned, else
    /// the empty list under the well while every tab is. Only a tab that
    /// would cross lands.
    fn pin_zone(
        &self,
        zone: gpui::Stateful<gpui::Div>,
        pins: bool,
        workspace: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let workspace = workspace.to_owned();
        zone.relative()
            .children(
                self.landing(PIN_ZONE, cx)
                    .map(|_| landing_line(false, false)),
            )
            .on_drag_move(cx.listener(
                move |browser, event: &gpui::DragMoveEvent<TabDrag>, _, cx| {
                    let drag = event.drag(cx);
                    if drag.browser == cx.entity_id()
                        && !browser.save_failed
                        && browser.tab_drag_lands_here(
                            drag.origin.as_ref(),
                            &drag.workspace,
                            &drag.tab,
                        )
                        && browser.tab_pinned(&drag.tab) == Some(!pins)
                    {
                        let position = event.event.position;
                        browser.track_landing(
                            PIN_ZONE,
                            event.bounds,
                            position,
                            event.bounds,
                            false,
                            cx,
                        );
                    }
                },
            ))
            .on_drop(cx.listener(move |browser, dragged: &TabDrag, _, cx| {
                if dragged.browser != cx.entity_id() || dragged.workspace != workspace {
                    return;
                }
                browser.drop_reorder(
                    Reorder::Pin {
                        origin: dragged.origin.clone(),
                        workspace: dragged.workspace.clone(),
                        tab: dragged.tab.clone(),
                        pinned: pins,
                    },
                    cx,
                );
            }))
    }

    /// Whether tab `tab` of the current workspace is pinned; none once it is
    /// gone.
    fn tab_pinned(&self, tab: &str) -> Option<bool> {
        self.layout
            .as_ref()?
            .model()
            .workspace()?
            .tabs
            .iter()
            .find(|shown| shown.id == tab)
            .map(|shown| shown.pinned)
    }

    /// The list that shows tab `index` of `tabs`, and its row among that
    /// list's children: the panel keeps the pinned tabs in a well of their
    /// own above the rest; the rail lists every tab, with a child where the
    /// pinned ones end.
    pub(super) fn tab_row(
        &self,
        tabs: &[agent_interface_model::Tab],
        index: usize,
    ) -> (&gpui::ScrollHandle, usize) {
        let pinned = tabs.iter().take_while(|tab| tab.pinned).count();
        if self.railed() {
            (&self.tabs_scroll, index + usize::from(index >= pinned))
        } else if index < pinned {
            (&self.pins_scroll, index)
        } else {
            (&self.tabs_scroll, index - pinned)
        }
    }

    /// The current workspace's tab whose row is under `position`, in its
    /// lists as last drawn; a list's rows out of its sight are not under it.
    pub(super) fn tab_at(
        &self,
        position: gpui::Point<gpui::Pixels>,
    ) -> Option<&agent_interface_model::Tab> {
        let space = self.layout.as_ref()?.model().workspace()?;
        let pinned = space.tabs.iter().take_while(|tab| tab.pinned).count();
        let railed = self.railed();
        // Each list drawn, with the tab its first row shows.
        let lists = [
            (!railed && pinned > 0).then_some((&self.pins_scroll, 0)),
            (railed || pinned < space.tabs.len()).then_some((&self.tabs_scroll, pinned)),
        ];
        let (list, first) = lists
            .into_iter()
            .flatten()
            .find(|(list, _)| list.bounds().contains(&position))?;
        // Rows are measured before the list's scroll is applied.
        let row = (0..)
            .map_while(|row| list.bounds_for_item(row))
            .position(|row| (row + list.offset()).contains(&position))?;
        let index = if railed {
            match row.cmp(&pinned) {
                std::cmp::Ordering::Less => row,
                // The rail's child where the pinned tabs end is no tab.
                std::cmp::Ordering::Equal => return None,
                std::cmp::Ordering::Greater => row - 1,
            }
        } else {
            first + row
        };
        space.tabs.get(index)
    }

    /// Scroll the selected tab into sight, as little as that takes, once an
    /// agent's tab is gone to or a tab is made: after the next frame lays
    /// out its workspace's lists, as GPUI measures the scroll against the
    /// list drawn before.
    pub(super) fn reveal_selected_tab(&mut self) {
        self.tab_reveal = true;
    }

    /// The reveal [`Self::reveal_selected_tab`] asked for, once this frame
    /// is drawn. A column too short for its sections scrolls: the selected
    /// tab's list is brought into the column's sight first, and the list
    /// scrolls to the row only once a frame has drawn it there, as GPUI
    /// measures a list's scroll against where it was last drawn.
    fn reveal_after_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.tab_reveal) {
            return;
        }
        cx.on_next_frame(window, |browser, window, cx| {
            let Some((list, _)) = browser.selected_tab_row() else {
                return;
            };
            let (column, section) = (&browser.tabs_column_scroll, list.bounds());
            let sight = column.bounds();
            let by = if section.top() < sight.top() {
                sight.top() - section.top()
            } else if section.bottom() > sight.bottom() {
                (sight.bottom() - section.bottom()).max(sight.top() - section.top())
            } else {
                px(0.)
            };
            if by == px(0.) {
                browser.scroll_to_selected_tab(cx);
                return;
            }
            let offset = column.offset();
            column.set_offset(gpui::point(offset.x, offset.y + by));
            cx.notify();
            cx.on_next_frame(window, |browser, _, cx| browser.scroll_to_selected_tab(cx));
        });
    }

    /// The list showing the current workspace's selected tab, with its row.
    fn selected_tab_row(&self) -> Option<(gpui::ScrollHandle, usize)> {
        let space = self.layout.as_ref()?.model().workspace()?;
        let index = space.tabs.iter().position(|tab| tab.id == space.selected)?;
        let (list, row) = self.tab_row(&space.tabs, index);
        Some((list.clone(), row))
    }

    /// Scroll the selected tab's list, as little as that takes, to its row.
    fn scroll_to_selected_tab(&self, cx: &mut Context<Self>) {
        if let Some((list, row)) = self.selected_tab_row() {
            list.scroll_to_item(row);
            cx.notify();
        }
    }

    /// Whether a tab of this window is being dragged.
    fn dragging_tab(&self, cx: &gpui::App) -> bool {
        cx.has_active_drag()
            && self
                .tab_drag
                .as_ref()
                .is_some_and(|preview| preview.upgrade().is_some())
    }

    /// The first unpinned tab of `loose` that needs the person, while it is
    /// not wholly in sight in its list as last drawn: its place among them
    /// and where it lies. GPUI lays out the rows, a scroll and a new height
    /// only after this is read, so the panel is drawn again when where it
    /// lies has changed by the next frame, as when another workspace's
    /// rows have just been laid out.
    fn loose_need_hidden(
        &self,
        loose: &[agent_interface_model::Tab],
        rows: &TabRows,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<(usize, Beyond)> {
        let (states, connection) = rows.attention.as_ref()?;
        let index = loose
            .iter()
            .position(|tab| tab_needs_you_in(tab, states, connection))?;
        let beyond = self.loose_beyond(index).map(|(beyond, _)| beyond);
        let browser = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            let _ = browser.update(cx, |browser, cx| {
                if browser.loose_beyond(index).map(|(now, _)| now) != beyond {
                    cx.notify();
                }
            });
        });
        beyond.map(|beyond| (index, beyond))
    }

    /// Where unpinned tab `index` lies while not wholly in sight in its list
    /// as last drawn, and the list's offset that brings it back: to the top
    /// from above, to the foot from below. Read from the rows as laid out,
    /// which a fractional scale draws a little apart from their tokens.
    fn loose_beyond(&self, index: usize) -> Option<(Beyond, gpui::Pixels)> {
        let list = &self.tabs_scroll;
        let sight = list.bounds();
        // Not drawn yet.
        if sight.size.height <= px(0.) {
            return None;
        }
        let offset = list.offset();
        let row = list.bounds_for_item(index)? + offset;
        // Within half a pixel, as a scroll may leave it.
        let slack = px(0.5);
        if row.top() < sight.top() - slack {
            Some((Beyond::Above, offset.y + (sight.top() - row.top())))
        } else if row.bottom() > sight.bottom() + slack {
            Some((Beyond::Below, offset.y - (row.bottom() - sight.bottom())))
        } else {
            None
        }
    }

    /// The current workspace's tabs, then the `agents` and `connections`
    /// sections at the foot, each given with its whole and least height,
    /// sharing the room under the workspace block: the pinned tabs in a
    /// well, the rest under it scrolling once twelve tabs are in sight, and
    /// the row that makes a new one. In a short panel the unpinned tabs give
    /// way first, to two rows, then the agents, then the connections, then
    /// the pinned tabs, each to its least before the next gives any.
    fn tab_list(
        &self,
        agents: Option<Part>,
        connections: Option<Part>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = tokens();
        let scale = window.scale_factor();
        let room = self.tabs_room(window, cx);
        let space = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace());
        let (pinned, loose) = space.map_or((0, 0), |space| {
            let pinned = space.tabs.iter().take_while(|tab| tab.pinned).count();
            (pinned, space.tabs.len() - pinned)
        });
        // While a tab is dragged, an empty well or list still takes it.
        let dragging = space.is_some() && self.dragging_tab(cx) && !self.save_failed;
        let (pin_zone, unpin_zone) = (
            dragging && pinned == 0 && loose > 0,
            dragging && loose == 0 && pinned > 0,
        );
        let pitch = t.size.row + t.size.hairline;
        let well_edges = t.space.s2 + t.space.s8;
        let well_padding = 2.0 * t.space.s4;
        let mut fixed = 0.0;
        if pin_zone {
            fixed += well_edges + pitch;
        }
        if unpin_zone {
            fixed += pitch;
        }
        if space.is_some() {
            fixed += t.size.hairline + t.size.row;
        }
        let want = |part: &Option<Part>, gap: f32| {
            part.as_ref()
                .map_or((0.0, 0.0), |(_, full, least)| (full + gap, least + gap))
        };
        // The agents stand 8 above the connections; the panel's foot keeps
        // the gap above the switcher.
        let agents_gap = if connections.is_some() {
            t.space.s8
        } else {
            0.0
        };
        let parts = [
            if loose > 0 {
                (
                    rows_height(loose_room(pinned).min(loose), scale),
                    rows_height(loose.min(2), scale),
                )
            } else {
                (0.0, 0.0)
            },
            want(&agents, agents_gap),
            want(&connections, 0.0),
            if pinned > 0 {
                (
                    rows_height(pinned, scale) + well_padding + well_edges,
                    rows_height(1, scale) + well_padding + well_edges,
                )
            } else {
                (0.0, 0.0)
            },
        ];
        // Too short for even each part's least: the column scrolls, so
        // nothing is out of reach.
        let cramped = parts.iter().map(|(_, least)| least).sum::<f32>() > room.height - fixed + 0.5;
        let [loose_height, agents_height, connections_height, well_height] =
            share(room.height - fixed, parts);
        let column = div()
            .id("tabs")
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .map(|column| {
                if !cramped {
                    // Unscrolled while all fits, whatever a shorter panel left.
                    self.tabs_column_scroll.set_offset(gpui::Point::default());
                    return column.overflow_hidden().scrolls_when(false);
                }
                column.scrolls_y()
            })
            .track_scroll(&self.tabs_column_scroll)
            .child(room.measure);
        // A section at the foot, at its share.
        let foot = |part: Option<Part>, height: f32, gap: f32| {
            part.map(|(element, _, _)| {
                div()
                    .flex_shrink_0()
                    .h(px(height))
                    .pb(px(gap))
                    .flex()
                    .flex_col()
                    .child(element)
            })
        };
        let Some(space) = space else {
            return column
                .child(div().flex_1())
                .children(foot(agents, agents_height, agents_gap))
                .children(foot(connections, connections_height, 0.0))
                .into_any_element();
        };
        // A new tab's draft is chosen in the row that makes one, in place of
        // the tab it was begun from.
        let drafting = !space.tabs.is_empty()
            && self
                .draft
                .as_ref()
                .is_some_and(|draft| draft.split.is_none());
        let rows = TabRows {
            origin: self.navigation_origin(&space.id),
            workspace: &space.id,
            attention: self.workspace_attention_context(space),
            names: self
                .workspace_agents(space)
                .and_then(agent_status::LiveAgents::names),
            selected: if drafting {
                ""
            } else {
                space.selected.as_str()
            },
            numbers: numbers_held(&window.modifiers()),
        };
        let well = |id: &'static str| {
            div()
                .id(id)
                .flex_shrink_0()
                .mx(px(t.space.s8))
                .mt(px(t.space.s2))
                .mb(px(t.space.s8))
                .p(px(t.space.s4))
                .rounded(px(t.radius.well))
                .bg(colors().well)
                .flex()
                .flex_col()
                .gap(px(t.size.hairline))
        };
        let column = if pinned > 0 {
            column.child(
                // Whole unless the panel is too short for it: then it
                // scrolls.
                well("pinned-tabs")
                    .h(px(well_height - well_edges))
                    .scrolls_y()
                    .track_scroll(&self.pins_scroll)
                    .children(
                        space.tabs[..pinned]
                            .iter()
                            .enumerate()
                            .map(|(index, tab)| self.tab_row_element(&rows, index, tab, cx)),
                    ),
            )
        } else if pin_zone {
            let zone = well("pin-well")
                .h(px(pitch))
                .debug_selector(|| "pin-well".into());
            column.child(self.pin_zone(zone, true, &space.id, cx))
        } else {
            column
        };
        let hidden = self.loose_need_hidden(&space.tabs[pinned..], &rows, window, cx);
        let column = if loose > 0 {
            column.child(
                div()
                    .id("loose-tabs")
                    .mx(px(t.space.s8))
                    .flex_shrink_0()
                    .h(px(loose_height))
                    .flex()
                    .flex_col()
                    .gap(px(t.size.hairline))
                    // The right edge leaves the board's 4px scrollbar gutter.
                    .px(px(t.space.s4))
                    .scrolls_y()
                    .track_scroll(&self.tabs_scroll)
                    .children(
                        space
                            .tabs
                            .iter()
                            .enumerate()
                            .skip(pinned)
                            .map(|(index, tab)| self.tab_row_element(&rows, index, tab, cx)),
                    ),
            )
        } else if unpin_zone {
            column.child(
                self.pin_zone(
                    div()
                        .id("unpin-zone")
                        .flex_shrink_0()
                        .mx(px(t.space.s8))
                        .h(px(pitch)),
                    false,
                    &space.id,
                    cx,
                ),
            )
        } else {
            column
        };
        column
            .child(self.new_tab_row(drafting, hidden, cx))
            .child(div().flex_1())
            .children(foot(agents, agents_height, agents_gap))
            .children(foot(connections, connections_height, 0.0))
            .into_any_element()
    }

    /// The height the tabs' column has, from the window's height and what
    /// the panel's other parts took as last drawn, and the element that
    /// measures it as drawn. Until a frame is drawn, those parts' heights
    /// are taken from their tokens. The panel is drawn again only when what
    /// they take has changed, as when the window goes full screen; never
    /// for a change of the column's own content, which takes no part in its
    /// height.
    fn tabs_room(&self, window: &Window, cx: &Context<Self>) -> TabsRoom {
        let t = tokens();
        let rest = self.beside_tabs.get().unwrap_or_else(|| {
            self.sidebar_top(window)
                + t.size.workspace_tile
                + 2.0 * t.size.workspace_block_padding
                + switcher_foot()
        });
        let beside = Rc::clone(&self.beside_tabs);
        let browser = cx.entity().downgrade();
        let measure = gpui::canvas(
            |_, _, _| (),
            move |drawn, (), window, _| {
                let now = f32::from(window.viewport_size().height - drawn.size.height);
                let changed = (now - rest).abs() > 0.5;
                beside.set(Some(now));
                if changed {
                    window.on_next_frame(move |_, cx| {
                        let _ = browser.update(cx, |_, cx| cx.notify());
                    });
                }
            },
        )
        .absolute()
        .size_full()
        .into_any_element();
        TabsRoom {
            height: (f32::from(window.viewport_size().height) - rest).max(0.0),
            measure,
        }
    }

    /// The row that makes a new tab, dashed while its first pane is chosen.
    /// While the first unpinned tab that needs the person is out of sight,
    /// `hidden` by its place among them, a button at the row's end scrolls
    /// it back, from above or below, without choosing it.
    fn new_tab_row(
        &self,
        drafting: bool,
        hidden: Option<(usize, Beyond)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let creation = self.creation_target();
        let (t, c) = (tokens(), colors());
        let plus = div()
            .w(px(t.size.tab_mark_width))
            .flex_shrink_0()
            .flex()
            .justify_center()
            .child(ui::icon("plus", t.size.icon, c.muted));
        let row = if drafting {
            ui::nav_row("draft-tab", false)
                .border(px(t.size.hairline))
                .border_dashed()
                .border_color(ui::rule_strong())
                .child(plus)
                // One line that sends "choosing" onto a second, hidden line
                // when the row is too narrow for it, so the button beside it
                // keeps its room.
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(t.size.row))
                        .overflow_hidden()
                        .flex()
                        .flex_wrap()
                        .justify_between()
                        .whitespace_nowrap()
                        .child(
                            ui::text(
                                div()
                                    .h(px(t.size.row))
                                    .flex()
                                    .items_center()
                                    .text_color(c.text),
                                &t.text.row,
                            )
                            .child("New tab"),
                        )
                        .child(
                            ui::text(
                                div()
                                    .h(px(t.size.row))
                                    .pl(px(t.space.s10))
                                    .flex()
                                    .items_center()
                                    .text_color(c.muted),
                                &t.text.meta,
                            )
                            .child("choosing"),
                        ),
                )
        } else {
            ui::nav_row("new-tab", false)
                .text_color(c.muted)
                .child(plus)
                .child(div().flex_1().min_w_0().child("New tab"))
                .on_click(cx.listener(move |browser, _, window, cx| {
                    browser.begin_draft(None, creation.as_ref(), window, cx)
                }))
        };
        // Last in the row, so the row makes room for it beside "choosing".
        let show = hidden.map(|(index, beyond)| {
            div()
                .id("show-tab-needing-you")
                .debug_selector(|| "show-tab-needing-you".into())
                .flex_shrink_0()
                .h(px(t.size.chip))
                .px(px(t.space.s4 + t.size.hairline))
                .rounded(px(t.radius.icon_button))
                .flex()
                .items_center()
                .gap(px(t.space.s4))
                .cursor_pointer()
                .hover(|el| el.bg(ui::wash(true)))
                .child(ui::icon(
                    match beyond {
                        Beyond::Above => "chevron-up",
                        Beyond::Below => "chevron-down",
                    },
                    t.size.glance_icon,
                    c.muted,
                ))
                .child(needs_you_mark())
                .tooltip(|_, cx| {
                    cx.new(|_| ui::Tip::new("Show the tab that needs you"))
                        .into()
                })
                .on_click(cx.listener(move |browser, _, _, cx| {
                    cx.stop_propagation();
                    if let Some((_, offset)) = browser.loose_beyond(index) {
                        browser.tabs_scroll.set_offset(gpui::point(px(0.), offset));
                        cx.notify();
                    }
                }))
        });
        div()
            .flex_shrink_0()
            .mx(px(t.space.s8))
            .pt(px(t.size.hairline))
            .px(px(t.space.s4))
            .child(row.children(show))
            .into_any_element()
    }

    /// One tab's row: a picture of its layout, its name, whether it needs
    /// the person and, while they are held, the keys that pick it; on hover,
    /// pin and close, or unpin on a pinned tab.
    fn tab_row_element(
        &self,
        rows: &TabRows,
        index: usize,
        tab: &agent_interface_model::Tab,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let origin = rows.origin.clone();
        let id = tab.id.clone();
        let pinned = tab.pinned;
        let selected = rows.selected == id;
        let editing = selected && self.editing.as_ref().is_some_and(|edit| edit.tab);
        let group: SharedString = format!("tab-group-{id}").into();
        let name: AnyElement = if editing {
            div()
                .flex_1()
                .min_w_0()
                .child(self.name_editor(cx))
                .into_any_element()
        } else {
            let tab_id = id.clone();
            let origin = origin.clone();
            ui::text(
                div()
                    .id(SharedString::from(format!("tab-name-{id}")))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(if selected { c.text } else { c.text_2 }),
                if selected {
                    &t.text.row_selected
                } else {
                    &t.text.row
                },
            )
            .child(tab.name.clone())
            .on_click(
                cx.listener(move |browser, event: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    // The row owns the drag, so GPUI holds back only the
                    // row's click after one, not this name's.
                    if click_ends_drag(browser.dragged_since_press, event) {
                        return;
                    }
                    let active = browser.layout.as_ref().is_some_and(|layout| {
                        layout.model().tab().is_some_and(|tab| tab.id == tab_id)
                    });
                    if !origin
                        .as_ref()
                        .is_some_and(|origin| browser.select_navigation(origin, &tab_id, None))
                    {
                        return;
                    }
                    if event.click_count() == 1 {
                        browser.name_click = Some((tab_id.clone(), active));
                    }
                    let edit = event.click_count() == 2
                        && browser
                            .name_click
                            .as_ref()
                            .is_some_and(|(id, active)| id == &tab_id && *active);
                    if edit {
                        browser.begin_name_from(true, origin.as_ref(), window, cx);
                    } else {
                        browser.focus_selected(window, cx);
                    }
                    cx.notify();
                }),
            )
            .into_any_element()
        };
        let dragged = TabDrag {
            origin: origin.clone(),
            browser: cx.entity_id(),
            workspace: rows.workspace.to_owned(),
            tab: id.clone(),
            name: tab.name.clone(),
        };
        let destination = id.clone();
        let target = id.clone();
        let landing = self.landing(&id, cx);
        let needs = rows
            .attention
            .as_ref()
            .is_some_and(|(states, connection)| tab_needs_you_in(tab, states, connection));
        let key = (rows.numbers && index < 9).then(|| tab_key(index + 1));
        let mark = layout_cells(
            &tab.tree,
            (t.size.tab_mark_width, t.size.tab_mark_height),
            t.size.tab_cell_gap,
            t.size.tab_cell_least,
        )
        .into_iter()
        .map(|cell| {
            div()
                .absolute()
                .left(px(cell.x))
                .top(px(cell.y))
                .w(px(cell.w))
                .h(px(cell.h))
                .rounded(px(t.radius.tab_cell))
                .bg(rows.cell_color(cell.leaf))
        });
        ui::nav_row(SharedString::from(format!("tab-{id}")), selected)
            .relative()
            .group(group.clone())
            .when(tab_row_draggable(editing, self.save_failed), |el| {
                let (start, this) = (start_drag::<TabDrag>(cx), cx.entity().downgrade());
                // Its preview lives only while the drag does.
                let start = move |drag: &TabDrag, at, window: &mut Window, cx: &mut gpui::App| {
                    let preview = start(drag, at, window, cx);
                    let _ = this.update(cx, |browser, _| {
                        browser.tab_drag = Some(preview.downgrade());
                    });
                    preview
                };
                el.on_drag(dragged, start)
                    .on_drag_move(cx.listener(
                        move |browser, event: &gpui::DragMoveEvent<TabDrag>, _, cx| {
                            let drag = event.drag(cx);
                            if drag.browser == cx.entity_id()
                                && browser.tab_drag_lands_here(
                                    drag.origin.as_ref(),
                                    &drag.workspace,
                                    &drag.tab,
                                )
                            {
                                let position = event.event.position;
                                let visible = if pinned {
                                    browser.pins_scroll.bounds()
                                } else {
                                    browser.tabs_scroll.bounds()
                                };
                                browser.track_landing(
                                    &target,
                                    event.bounds,
                                    position,
                                    visible,
                                    false,
                                    cx,
                                );
                            }
                        },
                    ))
                    .on_drop(cx.listener(move |browser, dragged: &TabDrag, _, cx| {
                        if dragged.browser != cx.entity_id() {
                            return;
                        }
                        let after = browser.dropped_after(&destination);
                        browser.drop_reorder(
                            Reorder::Tab {
                                origin: dragged.origin.clone(),
                                workspace: dragged.workspace.clone(),
                                tab: dragged.tab.clone(),
                                destination: destination.clone(),
                                after,
                            },
                            cx,
                        );
                    }))
            })
            .children(landing.map(|after| landing_line(false, after)))
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener({
                    let id = id.clone();
                    let origin = origin.clone();
                    move |browser, event: &gpui::MouseDownEvent, window, cx| {
                        browser.open_tab_menu(origin.as_ref(), &id, event.position, window, cx)
                    }
                }),
            )
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .w(px(t.size.tab_mark_width))
                    .h(px(t.size.tab_mark_height))
                    .children(mark),
            )
            .child(name)
            .when(needs || key.is_some(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(t.space.s8))
                        .when(!editing, |el| {
                            el.group_hover(group.clone(), |style| style.invisible())
                        })
                        .when(needs, |el| el.child(needs_you_mark()))
                        .children(key.map(|key| {
                            ui::text(
                                div().font_family(t.font.mono.clone()).text_color(c.muted),
                                &t.text.key,
                            )
                            .child(key)
                        })),
                )
            })
            .when(!editing, |el| {
                let buttons = div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(t.space.s4))
                    .flex()
                    .items_center()
                    .invisible()
                    .group_hover(group, |style| style.visible());
                el.child(if pinned {
                    buttons.child(self.tab_button(&id, TabAction::Unpin, cx))
                } else {
                    buttons
                        .child(self.tab_button(&id, TabAction::Pin, cx))
                        .child(self.tab_button(&id, TabAction::Close, cx))
                })
            })
            .on_click(cx.listener(move |browser, _, window, cx| {
                if !origin
                    .as_ref()
                    .is_some_and(|origin| browser.select_navigation(origin, &id, None))
                {
                    return;
                }
                browser.focus_selected(window, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    /// A button a tab's row shows on hover.
    fn tab_button(
        &self,
        tab: &str,
        action: TabAction,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (key, icon, tip) = match action {
            TabAction::Pin => ("pin", "pin", "Pin tab"),
            TabAction::Unpin => ("unpin", "pin", "Unpin tab"),
            TabAction::Close => ("close", "x", "Close tab"),
        };
        let tab = tab.to_owned();
        ui::nav_icon_button(SharedString::from(format!("tab-{key}-{tab}")), icon, false)
            .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip)).into())
            .on_click(
                cx.listener(move |browser, event: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if click_ends_drag(browser.dragged_since_press, event) {
                        return;
                    }
                    match action {
                        TabAction::Pin => browser.set_tab_pinned(&tab, true, cx),
                        TabAction::Unpin => browser.set_tab_pinned(&tab, false, cx),
                        TabAction::Close => browser.close_tab_id(Some(tab.clone()), window, cx),
                    }
                }),
            )
    }

    /// Pin or unpin a tab of the current workspace and save it.
    pub(super) fn set_tab_pinned(&mut self, tab: &str, pinned: bool, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self
            .library
            .as_ref()
            .and_then(crate::library::Library::take_update)
        {
            self.apply(update);
        }
        let Some(layout) = self.layout.as_mut() else {
            return;
        };
        if layout.model_mut().set_tab_pinned(tab, pinned) {
            self.save(cx);
        }
    }
}

/// Whether any pane in `tab` attaches to an agent needing attention on
/// `tmux_socket`, using a pre-resolved active state map without scanning
/// workspaces or allocating leaf vectors.
/// Whether `attachment` shows one of `connection`'s agents: a remote
/// attachment names its profile, any other runs on the profile's tmux server
/// (saved without a server, it is on that one).
fn shows_agent_of(
    attachment: &agent_interface_model::Attachment,
    connection: &agent_interface_roster::profiles::Connection,
) -> bool {
    match attachment.remote_profile.as_deref() {
        Some(profile) => profile == connection.identity().profile_id,
        None => attachment
            .source_socket
            .as_deref()
            .is_none_or(|path| std::path::Path::new(path) == connection.tmux_socket()),
    }
}

pub(super) fn tab_needs_you_in(
    tab: &agent_interface_model::Tab,
    states: &HashMap<String, AgentState>,
    connection: &agent_interface_roster::profiles::Connection,
) -> bool {
    tab.tree.any_leaf(&mut |leaf| {
        leaf.attachment.as_ref().is_some_and(|attachment| {
            shows_agent_of(attachment, connection)
                && states
                    .get(&attachment.session)
                    .is_some_and(|state| state.needs_you())
        })
    })
}

/// What every tab row of one render shares.
struct TabRows<'a> {
    origin: Option<super::navigation_origin::Origin>,
    workspace: &'a str,
    attention: Option<(
        Rc<HashMap<String, AgentState>>,
        &'a agent_interface_roster::profiles::Connection,
    )>,
    /// The roster's agents, stopped ones too, sorted.
    names: Option<Rc<[String]>>,
    /// The selected tab; none while a new tab's draft is chosen.
    selected: &'a str,
    /// Whether the keys that pick a tab by its number are held.
    numbers: bool,
}

impl TabRows<'_> {
    /// A pane's colour in its tab's picture: the attention colour while its
    /// agent needs the person and the accent while it works, as the
    /// profile's roster reports; else the text faded, less for an agent's
    /// pane, stopped or not, than for any other.
    fn cell_color(&self, leaf: &agent_interface_model::Leaf) -> gpui::Rgba {
        let c = colors();
        let agent = leaf
            .attachment
            .as_ref()
            .zip(self.attention.as_ref())
            .filter(|(attachment, (_, connection))| shows_agent_of(attachment, connection));
        let state =
            agent.and_then(|(attachment, (states, _))| states.get(&attachment.session).copied());
        match state {
            Some(state) if state.needs_you() => c.attention,
            Some(state) if state.working() => c.accent,
            _ => {
                let listed = state.is_some()
                    || agent.is_some_and(|(attachment, _)| {
                        self.names
                            .as_ref()
                            .is_some_and(|names| names.binary_search(&attachment.session).is_ok())
                    });
                gpui::Rgba {
                    a: if listed {
                        c.layout_agent
                    } else {
                        c.layout_pane
                    },
                    ..c.text
                }
            }
        }
    }
}

/// What a button on a tab's row does.
#[derive(Clone, Copy)]
enum TabAction {
    Pin,
    Unpin,
    Close,
}

/// The needs-you mark, at the size of a row's icons.
fn needs_you_mark() -> gpui::Div {
    ui::agent_symbol(AgentState::NeedsYou).size(px(tokens().size.icon))
}

/// The keys that pick tab `number`, as the panel shows them.
fn tab_key(number: usize) -> String {
    let macos = cfg!(target_os = "macos");
    super::shortcuts::Chord {
        cmd: macos,
        ctrl: false,
        alt: !macos,
        shift: false,
        key: number.to_string(),
    }
    .label()
}
