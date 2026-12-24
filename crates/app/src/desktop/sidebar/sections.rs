//! Connections and workspace switcher sections of the navigation panel.

use crate::desktop::components::Scrolling as _;
use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};

use super::super::{
    Browser, components as ui,
    design::{colors, tokens},
    icons,
};
use super::{Reorder, WorkspaceDrag, landing_line, section_toggle, start_drag};

impl Browser {
    /// The connections of the current workspace's profile, at the foot of
    /// the tabs' column, with their whole height and the least they keep in
    /// a short panel: the heading and a row, the rest scrolling.
    pub(super) fn connections_block(&self, cx: &mut Context<Self>) -> Option<super::Part> {
        use super::super::views::peer_rows;
        let space = self
            .connections_workspace()
            .filter(|_| self.shows_connections())?;
        let (t, c) = (tokens(), colors());
        let target = self.creation_target();
        let inbox = self.peer_inboxes.get(&space.id).map(|(_, e, _)| e.read(cx));
        let summary = inbox.and_then(|i| i.summary.clone());
        let unavailable = inbox.is_some_and(|i| i.error.is_some());
        let parts: Vec<(String, gpui::Rgba)> = if inbox.is_some_and(|i| i.not_answering()) {
            vec![("not answering".into(), c.attention_text)]
        } else if unavailable {
            vec![("unavailable".into(), c.attention_text)]
        } else {
            summary
                .as_deref()
                .map(super::super::connections::heading)
                .unwrap_or_default()
                .into_iter()
                .map(|(label, badge)| (label, peer_rows::badge_color(badge)))
                .collect()
        };
        // One line that sends a part that does not fit onto a second, hidden
        // line, so whole parts give way, the last first: what waits on the
        // person is kept longest and no part is cut. The empty first item
        // lets the first part go too.
        let line = t.size.keycap;
        let summary_parts = parts
            .into_iter()
            .enumerate()
            .map(|(index, (label, color))| {
                div()
                    .flex_shrink_0()
                    .h(px(line))
                    .flex()
                    .items_center()
                    .gap(px(t.space.s4))
                    .when(index > 0, |part| {
                        part.pl(px(t.space.s4))
                            .child(div().text_color(c.muted).child("·"))
                    })
                    .child(div().text_color(color).child(label))
            });
        let summary_line = ui::text(
            div()
                .min_w_0()
                .h(px(line))
                .overflow_hidden()
                .flex()
                .flex_wrap()
                .justify_end()
                .whitespace_nowrap(),
            &t.text.meta,
        )
        .child(div().w(px(0.)).h(px(line)))
        .children(summary_parts);
        let heading = section_toggle("CONNECTIONS", self.connections_collapsed)
            .child(summary_line)
            .on_click(cx.listener(|b, _, _, cx| {
                b.connections_collapsed = !b.connections_collapsed;
                cx.notify();
            }));
        let head = t.space.s28;
        let error = self.peer_name_error_height();
        let section = |rows: Vec<AnyElement>| {
            let count = rows.len() as f32;
            (
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(heading)
                    .child(
                        div()
                            .id("connection-rows")
                            .debug_selector(|| "connection-rows".into())
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .scrolls_y()
                            .children(rows),
                    )
                    .into_any_element(),
                head + count * t.space.s28 + error,
                head + count.min(1.0) * t.space.s28,
            )
        };
        if self.connections_collapsed {
            return Some(section(Vec::new()));
        }
        let key = self
            .peer_inboxes
            .get(&space.id)
            .map(|(key, _, _)| key.clone());
        // Opening a row: Option-click opens Connections in a new tab.
        let open = |id: SharedString, opening: Option<super::super::peer_inbox::Opening>| {
            let workspace = space.id.clone();
            let key = key.clone();
            let target = target.clone();
            ui::nav_row(id, false)
                .h(px(t.space.s28))
                .mx(px(t.space.s8))
                .on_click(cx.listener(move |b, event: &gpui::ClickEvent, window, cx| {
                    if !b.saving
                        && !b.save_failed
                        && target.as_ref().is_some_and(|t| b.creation_is_current(t))
                    {
                        b.peer_to_open = opening
                            .clone()
                            .zip(key.clone())
                            .map(|(opening, key)| (workspace.clone(), key, opening));
                        let new_tab = event.modifiers().alt;
                        b.open_connections(target.as_ref(), None, new_tab, window, cx);
                    }
                }))
        };
        let entries = summary
            .as_deref()
            .map(peer_rows::entries)
            .unwrap_or_default();
        if entries.is_empty() {
            if !super::super::connections::offers_connect(summary.is_some(), unavailable) {
                return Some(section(Vec::new()));
            }
            return Some(section(vec![
                open(
                    "connect-a-profile".into(),
                    Some(super::super::peer_inbox::Opening::Connect),
                )
                .text_color(c.text_2)
                .child(ui::icon_slot("plus"))
                .child("Connect a profile")
                .into_any_element(),
            ]));
        }
        let (shown, more) = super::super::connections::panel_rows(entries, |entry| entry.needs);
        let mut rows = Vec::new();
        for entry in shown {
            let id = match &entry.selection {
                super::super::peer_inbox::Selection::Peer(g) => {
                    format!("connection-{}", g.generation)
                }
                super::super::peer_inbox::Selection::Request(r) => {
                    format!("connection-request-{r}")
                }
            };
            if let (Some(origin), Some(key)) = (&target, &key) {
                rows.push(self.peer_row(id.into(), origin.clone(), key.clone(), entry, cx));
            }
        }
        if more > 0 {
            rows.push(
                open("connections-more".into(), None)
                    .text_color(c.muted)
                    .child(ui::symbol_slot(div()))
                    .child(format!("{more} more"))
                    .into_any_element(),
            );
        }
        Some(section(rows))
    }

    /// One-click workspace switching, then Settings.
    /// The workspace switcher at the panel's foot: a strip, or a column
    /// on the collapsed panel's `rail`.
    pub(super) fn switcher(
        &mut self,
        width: gpui::Pixels,
        rail: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let row = div().flex().flex_shrink_0().items_center().map(|row| {
            if rail {
                // Shrinks with the tabs and agents, but never below one
                // workspace and Settings.
                row.flex_col()
                    .gap(px(t.space.s2))
                    .w_full()
                    .mb(px(t.space.s6))
                    .flex_shrink(1.)
                    .min_h(px(t.size.slot * 2.0 + t.space.s2 + t.space.s4 * 2.0))
                    .overflow_hidden()
                    .py(px(t.space.s4))
            } else {
                // A strip over the panel's foot, straight on the panel, as
                // wide as its slots up to the panel's width.
                row.absolute()
                    .left(px(t.space.s8))
                    .bottom(px(t.space.s8))
                    .max_w(width - px(2.0 * t.space.s8))
                    .h(px(t.size.slot_row))
                    .p(px(t.space.s4))
                    .gap(px(t.size.slot_gap))
                    .debug_selector(|| "workspace-switcher".into())
            }
        });
        let slot = |id: SharedString| {
            div()
                .id(id)
                .relative()
                .flex_shrink_0()
                .size(px(tokens().size.slot))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(tokens().radius.slot))
                .cursor_pointer()
        };
        let mut slots = div()
            .id("workspace-slots")
            .min_w_0()
            .min_h_0()
            .flex()
            .items_center()
            .map(|slots| {
                if rail {
                    slots.flex_1().gap(px(t.space.s4)).w_full().flex_col()
                } else {
                    slots.gap(px(t.size.slot_gap)).overflow_x_scroll()
                }
            })
            .scrolls_when(rail)
            .track_scroll(&self.workspaces_scroll);
        if let Some(layout) = &self.layout {
            let model = layout.model();
            let selection = (model.selected.clone(), width);
            if self.shown_workspace.as_ref() != Some(&selection) {
                if let Some(index) = model
                    .workspaces
                    .iter()
                    .position(|space| space.id == model.selected)
                {
                    self.workspaces_scroll.scroll_to_item(index);
                }
                self.shown_workspace = Some(selection);
            }
            for (index, space) in model.workspaces.iter().enumerate() {
                let origin = self.navigation_origin(&space.id);
                let id = space.id.clone();
                let current = model.selected == id;
                let needs_you = self.workspace_slot_needs_you(space, cx);
                let glyph = icons::workspace(space.symbol.as_deref(), space.icon.as_deref());
                let color = if current { c.accent } else { c.muted };
                let dragged = WorkspaceDrag {
                    browser: cx.entity_id(),
                    workspace: id.clone(),
                    name: space.name.clone(),
                };
                let (target, destination) = (id.clone(), id.clone());
                let mut element = slot(SharedString::from(format!("workspace-slot-{id}")))
                    .debug_selector(move || format!("workspace-slot-{index}"))
                    .when(current, |el| el.bg(c.accent_soft))
                    .when(!current, |el| el.hover(|el| el.bg(ui::wash(false))))
                    .when(!self.save_failed, |el| {
                        el.on_drag(dragged, start_drag(cx))
                            .on_drag_move(cx.listener(
                                move |browser,
                                      event: &gpui::DragMoveEvent<WorkspaceDrag>,
                                      _,
                                      cx| {
                                    let drag = event.drag(cx);
                                    if drag.browser == cx.entity_id()
                                        && browser.workspace_exists(&drag.workspace)
                                    {
                                        let position = event.event.position;
                                        // Slots side by side land left or
                                        // right; the rail's, above or below.
                                        let visible = browser.workspaces_scroll.bounds();
                                        browser.track_landing(
                                            &target,
                                            event.bounds,
                                            position,
                                            visible,
                                            !rail,
                                            cx,
                                        );
                                    }
                                },
                            ))
                            .on_drop(cx.listener(move |browser, dragged: &WorkspaceDrag, _, cx| {
                                if dragged.browser != cx.entity_id() {
                                    return;
                                }
                                let after = browser.dropped_after(&destination);
                                browser.drop_reorder(
                                    Reorder::Workspace {
                                        source: dragged.workspace.clone(),
                                        destination: destination.clone(),
                                        after,
                                    },
                                    cx,
                                );
                            }))
                    })
                    .children(
                        self.landing(&id, cx)
                            .map(|after| landing_line(!rail, after)),
                    );
                element = match glyph {
                    Some(name) => element.child(ui::icon(name, t.size.icon_large, color)),
                    None => ui::text(element.text_color(color), &t.text.row_selected)
                        .child((index + 1).to_string()),
                };
                slots = slots.child(
                    element
                        .when(needs_you, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .top(px(t.size.slot_dot))
                                    .right(px(t.size.slot_dot))
                                    .size(px(t.size.slot_dot))
                                    .rounded_full()
                                    .bg(c.attention),
                            )
                        })
                        .on_mouse_down(
                            gpui::MouseButton::Right,
                            cx.listener({
                                let origin = origin.clone();
                                move |browser, event: &gpui::MouseDownEvent, window, cx| {
                                    if !origin.as_ref().is_some_and(|origin| {
                                        browser.select_workspace_origin(origin)
                                    }) {
                                        return;
                                    }
                                    browser.open_workspace_menu(event.position, window, cx);
                                    cx.stop_propagation();
                                }
                            }),
                        )
                        .on_click(cx.listener(move |browser, _, window, cx| {
                            if !origin
                                .as_ref()
                                .is_some_and(|origin| browser.select_workspace_origin(origin))
                            {
                                return;
                            }
                            browser.close_menus();
                            if browser.profile_flow_here(cx) {
                                browser.focus_selected(window, cx);
                            } else if let Some(focus) = &browser.navigation {
                                window.focus(focus, cx);
                            }
                            cx.notify();
                        })),
                );
            }
        }
        // A new workspace: at the end of the rail's column, which it moves
        // along; beside the strip's slots, which scroll without it.
        let new = slot("new-workspace-slot".into())
            .debug_selector(|| "new-workspace".into())
            .hover(|el| el.bg(ui::wash(false)))
            .child(ui::icon("plus", t.size.icon_large, c.muted))
            .tooltip(|_, cx| cx.new(|_| ui::Tip::new("New workspace")).into())
            .on_click(
                cx.listener(move |browser, event: &gpui::ClickEvent, window, cx| {
                    browser.close_menus();
                    browser.begin_workspace(window, cx);
                    // From the strip at the panel's foot it opens upward, just
                    // above the strip; named in place, nothing opens.
                    if !rail && browser.profile_picker_requested {
                        let t = tokens();
                        let above = t.size.window_inset + t.size.slot_row + t.space.s6;
                        let foot = window.viewport_size().height - px(above);
                        browser.menu_at = Some(gpui::point(event.position().x, foot));
                        browser.menu_upward = true;
                    }
                }),
            );
        let new = self.layout.is_some().then_some(new);
        // With no workspace the strip holds New workspace and Settings
        // alone; the rail keeps its column, which spaces them.
        let any = self
            .layout
            .as_ref()
            .is_some_and(|layout| !layout.model().workspaces.is_empty());
        let (slots, new) = if rail {
            (Some(slots.children(new)), None)
        } else {
            (any.then_some(slots), new)
        };
        row.children(slots)
            .children(new)
            .child(
                slot("open-settings".into())
                    .hover(|el| el.bg(ui::wash(false)))
                    .child(ui::icon("settings", t.size.icon_large, c.muted))
                    .on_click(cx.listener(|browser, _, _, cx| {
                        browser.close_menus();
                        cx.defer(super::super::settings_window::show);
                    })),
            )
            .into_any_element()
    }

    /// Whether `space`'s workspace slot shows the attention dot: an agent needs
    /// attention, a machine join request or an agent's site or command request is
    /// waiting, or a peer connection needs review.
    fn workspace_slot_needs_you(
        &self,
        space: &agent_interface_model::Workspace,
        cx: &gpui::App,
    ) -> bool {
        self.workspace_needs_you(space)
            || self
                .join_requests
                .get(&space.id)
                .is_some_and(|(_, requests, _)| !requests.read(cx).waiting.is_empty())
            || self
                .command_requests
                .get(&space.id)
                .is_some_and(|(_, requests, _)| requests.read(cx).count() > 0)
            || self
                .site_requests
                .get(&space.id)
                .is_some_and(|(_, requests, _)| !requests.read(cx).open.is_empty())
            || self
                .peer_inboxes
                .get(&space.id)
                .and_then(|(_, inbox, _)| inbox.read(cx).summary.as_deref())
                .is_some_and(|s| s.attention())
    }

    #[cfg(test)]
    pub(in crate::desktop) fn workspace_slot_needs_you_for_test(
        &self,
        workspace_id: &str,
        cx: &gpui::App,
    ) -> bool {
        let Some(space) = self.layout.as_ref().and_then(|layout| {
            layout
                .model()
                .workspaces
                .iter()
                .find(|w| w.id == workspace_id)
        }) else {
            return false;
        };
        self.workspace_slot_needs_you(space, cx)
    }
}
