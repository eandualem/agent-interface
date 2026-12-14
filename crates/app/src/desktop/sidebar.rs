//! The navigation panel: workspace block, tabs, agents and the
//! workspace switcher. Layout and colours come from the design tokens.

use std::{collections::HashMap, rc::Rc};

use gpui::{AnyElement, Context, EntityId, SharedString, Window, div, prelude::*, px};

use super::{
    Browser, components as ui,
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
struct TabDrag {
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
    /// A tab dropped on the pin row under the pinned tabs: pin it, or unpin
    /// a pinned one.
    Pin {
        origin: Option<super::navigation_origin::Origin>,
        workspace: String,
        tab: String,
    },
}

/// What the tab list's pin row, under the pinned tabs, is called while a
/// drag would land on it.
const PIN_LINE: &str = "pin-line";

/// Where tab `index` of `tabs` sits among the tab list's children: the pin
/// row comes before the first tab that is not pinned.
pub(super) fn tab_row(tabs: &[agent_interface_model::Tab], index: usize) -> usize {
    index + usize::from(index >= tabs.iter().take_while(|tab| tab.pinned).count())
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
) -> Option<(
    agent_interface_store::Document,
    agent_interface_model::Layout,
)> {
    let (base, mut proposed) = layout.save_snapshot();
    // Onto the pin row, an unpinned tab joins the pinned ones above it and a
    // pinned tab leaves them for the first place below it.
    let pinned = proposed
        .workspace()
        .filter(|space| space.id == workspace)?
        .tabs
        .iter()
        .find(|candidate| candidate.id == tab)?
        .pinned;
    proposed
        .set_tab_pinned(tab, !pinned)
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
            .px(px(t.space.s10))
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
            } => self
                .selected_origin_is_current(origin.as_ref())
                .then(|| pin_tab_proposal(layout, workspace, tab))
                .flatten(),
        }
    }

    /// When a save finishes, the drop made during it: applied after a save
    /// that was stored, discarded after one that failed (`None`) or
    /// conflicted, so its notice that the edit was not saved stays shown.
    pub(super) fn finish_queued_reorder(
        &mut self,
        saved: Option<&agent_interface_store::Reconciliation>,
    ) -> Option<Reorder> {
        self.queued_reorder
            .take()
            .filter(|_| saved.is_some_and(|result| !result.conflict))
    }

    /// Where a drag over `target` would land: before it, or after it when the
    /// pointer is past its middle. Shown only while the pointer is over it
    /// and over the tabs (or, for a workspace `slot`, the slots) shown;
    /// `vertical` for items side by side, whose middle is across.
    fn track_landing(
        &mut self,
        target: &str,
        bounds: gpui::Bounds<gpui::Pixels>,
        position: gpui::Point<gpui::Pixels>,
        slot: bool,
        vertical: bool,
        cx: &mut Context<Self>,
    ) {
        let visible = if slot {
            self.workspaces_scroll.bounds()
        } else {
            self.tabs_scroll.bounds()
        };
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
        if self.railed() {
            return self.rail(window, cx);
        }
        let t = tokens();
        let width = self.sidebar_width(window);
        self.panel_card(width, window)
            .child(self.workspace_block(cx))
            .child(self.tab_list(cx))
            .children(self.agents_block(window, cx))
            .children(self.connections_block(cx))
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
            .m(px(t.size.window_inset))
            .mr_0()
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

    /// Where the pinned tabs end: a quiet pin, with the plus for a new tab
    /// at the other end. An unpinned tab dropped on it is pinned, a pinned
    /// one unpinned.
    fn pin_line(&self, workspace: &str, cx: &mut Context<Self>) -> AnyElement {
        let creation = self.creation_target();
        let (t, c) = (tokens(), colors());
        let workspace = workspace.to_owned();
        div()
            .id(PIN_LINE)
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .h(px(t.size.icon_button))
            .pl(px(t.space.s8))
            .child(ui::icon("pin", t.size.icon - t.space.s4, c.faint))
            .child(
                ui::nav_icon_button("new-tab", "plus", false)
                    .tooltip(|_, cx| cx.new(|_| ui::Tip::new("New tab")).into())
                    .on_click(cx.listener(move |browser, _, window, cx| {
                        browser.begin_draft(None, creation.as_ref(), window, cx)
                    })),
            )
            .children(
                self.landing(PIN_LINE, cx)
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
                    {
                        let position = event.event.position;
                        browser.track_landing(PIN_LINE, event.bounds, position, false, false, cx);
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
                    },
                    cx,
                );
            }))
            .into_any_element()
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

    /// The current workspace's tabs.
    fn tab_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let creation = self.creation_target();
        let (t, c) = (tokens(), colors());
        let mut list = div()
            .id("tabs")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(t.size.hairline))
            .px(px(t.space.s8))
            .overflow_y_scroll()
            .track_scroll(&self.tabs_scroll);
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return list.into_any_element();
        };
        let origin = self.navigation_origin(&space.id);
        let attention = self.workspace_attention_context(space);
        let pinned_count = space.tabs.iter().take_while(|tab| tab.pinned).count();
        // A new tab's draft stands at the list's end, selected in place of
        // the tab it was begun from.
        let drafting = !space.tabs.is_empty()
            && self
                .draft
                .as_ref()
                .is_some_and(|draft| draft.split.is_none());
        for (index, tab) in space.tabs.iter().enumerate() {
            if index == pinned_count {
                list = list.child(self.pin_line(&space.id, cx));
            }
            let origin = origin.clone();
            let id = tab.id.clone();
            let selected = space.selected == id && !drafting;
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
                        } else if let Some(focus) = &browser.navigation {
                            window.focus(focus, cx);
                        }
                        cx.notify();
                    }),
                )
                .into_any_element()
            };
            let dragged = TabDrag {
                origin: origin.clone(),
                browser: cx.entity_id(),
                workspace: space.id.clone(),
                tab: id.clone(),
                name: tab.name.clone(),
            };
            let destination = id.clone();
            let target = id.clone();
            let landing = self.landing(&id, cx);
            list = list.child(
                ui::nav_row(SharedString::from(format!("tab-{id}")), selected)
                    .relative()
                    .group(group.clone())
                    .when(tab_row_draggable(editing, self.save_failed), |el| {
                        el.on_drag(dragged, start_drag(cx))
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
                                        browser.track_landing(
                                            &target,
                                            event.bounds,
                                            position,
                                            false,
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
                                browser.open_tab_menu(
                                    origin.as_ref(),
                                    &id,
                                    event.position,
                                    window,
                                    cx,
                                )
                            }
                        }),
                    )
                    .child(
                        ui::text(
                            div()
                                .w(px(t.size.pane_number_width))
                                .flex_shrink_0()
                                .font_family(t.font.mono.clone())
                                .text_color(if selected { c.accent_text } else { c.muted }),
                            &t.text.key,
                        )
                        .child((index + 1).to_string()),
                    )
                    .child(name)
                    .when(
                        attention.as_ref().is_some_and(|(states, connection)| {
                            tab_needs_you_in(tab, states, connection)
                        }),
                        |el| el.child(ui::dot(c.attention)),
                    )
                    .when(!editing, |el| {
                        // On hover a pinned tab offers to unpin, any other to close.
                        let hover_id = id.clone();
                        let pinned = tab.pinned;
                        let button = if pinned {
                            ui::nav_icon_button(
                                SharedString::from(format!("tab-unpin-{id}")),
                                "pin",
                                false,
                            )
                        } else {
                            ui::nav_icon_button(
                                SharedString::from(format!("tab-close-{id}")),
                                "x",
                                false,
                            )
                        };
                        el.child(
                            button
                                .invisible()
                                .group_hover(group.clone(), |style| style.visible())
                                .tooltip(move |_, cx| {
                                    cx.new(|_| {
                                        ui::Tip::new(if pinned { "Unpin tab" } else { "Close tab" })
                                    })
                                    .into()
                                })
                                .on_click(cx.listener(
                                    move |browser, event: &gpui::ClickEvent, window, cx| {
                                        cx.stop_propagation();
                                        if click_ends_drag(browser.dragged_since_press, event) {
                                            return;
                                        }
                                        if pinned {
                                            browser.set_tab_pinned(&hover_id, false, cx);
                                        } else {
                                            browser.close_tab_id(
                                                Some(hover_id.clone()),
                                                window,
                                                cx,
                                            );
                                        }
                                    },
                                )),
                        )
                    })
                    .on_click(cx.listener(move |browser, _, window, cx| {
                        if !origin
                            .as_ref()
                            .is_some_and(|origin| browser.select_navigation(origin, &id, None))
                        {
                            return;
                        }
                        if let Some(focus) = &browser.navigation {
                            window.focus(focus, cx);
                        }
                        cx.notify();
                    })),
            );
        }
        if pinned_count == space.tabs.len() {
            list = list.child(self.pin_line(&space.id, cx));
        }
        if drafting {
            list = list.child(
                ui::nav_row("draft-tab", false)
                    .border(px(t.size.hairline))
                    .border_dashed()
                    .border_color(ui::rule_strong())
                    .child(
                        ui::text(
                            div()
                                .w(px(t.size.pane_number_width))
                                .flex_shrink_0()
                                .font_family(t.font.mono.clone())
                                .text_color(c.muted),
                            &t.text.key,
                        )
                        .child((space.tabs.len() + 1).to_string()),
                    )
                    .child(
                        ui::text(div().flex_1().min_w_0().text_color(c.text), &t.text.row)
                            .child("New tab"),
                    )
                    .child(
                        ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta)
                            .child("choosing"),
                    ),
            );
        }
        if space.tabs.is_empty() {
            list = list.child(
                ui::nav_row("no-tabs", false)
                    .border(px(t.size.hairline))
                    .border_dashed()
                    .border_color(ui::rule_strong())
                    .text_color(c.muted)
                    .child(div().flex_1().child("No tabs yet"))
                    .child(ui::key_hint(super::shortcuts::label(
                        super::shortcuts::Command::NewTab,
                    )))
                    .on_click(cx.listener(move |browser, _, window, cx| {
                        browser.begin_draft(None, creation.as_ref(), window, cx)
                    })),
            );
        }
        list.into_any_element()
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
