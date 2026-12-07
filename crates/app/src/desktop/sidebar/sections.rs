//! Join requests, connections, and workspace switcher sections of the navigation panel.

use gpui::{AnyElement, Context, SharedString, Window, div, prelude::*, px};

use super::super::{
    Browser, components as ui,
    design::{colors, tokens},
    icons,
};
use super::{
    JOIN_REQUESTS_SHOWN, Reorder, WorkspaceDrag, landing_line, section_toggle, start_drag,
};

impl Browser {
    /// Machines asking to join the workspace's profile, each with its number
    /// and the owner's Approve and Deny; shown only while one waits or an
    /// answer's outcome is fresh.
    pub(super) fn join_requests_block(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use super::super::join_requests::{lapses, spaced};
        let space = self.connections_workspace()?;
        let (_, entity, _) = self.join_requests.get(&space.id)?;
        let requests = entity.read(cx);
        if requests.waiting.is_empty() && requests.closed.is_none() && requests.refused.is_none() {
            return None;
        }
        let (t, c) = (tokens(), colors());
        // It gives way to the switcher in a short window: the cards scroll.
        let mut section = div()
            .flex_shrink(1.)
            .min_h(px(0.))
            .flex()
            .flex_col()
            .pb(px(t.space.s8))
            .child(ui::section("JOIN REQUESTS"));
        let mut cards = div()
            .id("join-requests-cards")
            .flex_shrink(1.)
            .min_h(px(0.))
            .flex()
            .flex_col()
            .overflow_y_scroll();
        if let Some(refused) = requests.refused {
            section = section.child(
                ui::text(div().px(px(t.space.s18)).text_color(c.muted), &t.text.meta)
                    .child(refused),
            );
        }
        // The oldest first, a few at a time, so the panel keeps its switcher.
        for request in requests.waiting.iter().take(JOIN_REQUESTS_SHOWN) {
            let sending = requests.sending(&request.id);
            let answer = |approve: bool| {
                let (entity, id) = (entity.clone(), request.id.clone());
                move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                    entity.update(cx, |requests, cx| requests.answer(&id, approve, cx));
                }
            };
            let until = lapses(&request.expires_at)
                .map(|at| format!("until {at}"))
                .unwrap_or_default();
            let buttons = div()
                .flex()
                .flex_wrap()
                .gap(px(t.space.s8))
                .when(sending, |el| el.opacity(0.5))
                .child(
                    ui::button(
                        SharedString::from(format!("join-deny-{}", request.id)),
                        "Deny",
                        ui::Button::Secondary,
                    )
                    .when(!sending, |el| el.on_click(answer(false))),
                )
                .child(
                    ui::button(
                        SharedString::from(format!("join-approve-{}", request.id)),
                        "Approve",
                        ui::Button::Primary,
                    )
                    .when(!sending, |el| el.on_click(answer(true))),
                );
            let card = ui::info_card()
                .mx(px(t.space.s8))
                .mb(px(t.space.s4))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(t.space.s8))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_color(c.text)
                                .child(format!("{} wants to join", request.machine_name)),
                        )
                        .child(
                            ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta)
                                .child(until),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(ui::mono(spaced(&request.number)).flex_shrink_0())
                        .child(
                            ui::text(div().text_color(c.muted), &t.text.meta)
                                .child("Approve only if it shows this number."),
                        ),
                )
                .children(requests.notes.get(&request.id).map(|note| {
                    ui::text(div().text_color(c.attention_text), &t.text.meta).child(note.clone())
                }))
                .child(buttons);
            cards = cards.child(card);
        }
        section = section.child(cards);
        let more = requests.waiting.len().saturating_sub(JOIN_REQUESTS_SHOWN);
        if more > 0 {
            section = section.child(
                ui::text(div().px(px(t.space.s18)).text_color(c.muted), &t.text.meta)
                    .child(format!("{more} more waiting")),
            );
        }
        if let Some(closed) = &requests.closed {
            section = section.child(
                ui::text(div().px(px(t.space.s18)).text_color(c.muted), &t.text.meta)
                    .child(closed.clone()),
            );
        }
        Some(section.into_any_element())
    }

    pub(super) fn connections_block(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use super::super::views::peer_rows;
        let space = self.connections_workspace()?;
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
        let mut section = div().flex_shrink_0().child(heading);
        if self.connections_collapsed {
            return Some(section.into_any_element());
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
            ui::row(id, false).mx(px(t.space.s8)).on_click(cx.listener(
                move |b, event: &gpui::ClickEvent, window, cx| {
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
                },
            ))
        };
        let entries = summary
            .as_deref()
            .map(peer_rows::entries)
            .unwrap_or_default();
        if entries.is_empty() {
            if !super::super::connections::offers_connect(summary.is_some(), unavailable) {
                return Some(section.into_any_element());
            }
            section = section.child(
                open(
                    "connect-a-profile".into(),
                    Some(super::super::peer_inbox::Opening::Connect),
                )
                .text_color(c.text_2)
                .child(ui::icon_slot("plus"))
                .child("Connect a profile"),
            );
            return Some(section.into_any_element());
        }
        let (shown, more) = super::super::connections::panel_rows(entries, |entry| entry.needs);
        for entry in shown {
            let id = match &entry.selection {
                super::super::peer_inbox::Selection::Peer(g) => {
                    format!("connection-{}", g.generation)
                }
                super::super::peer_inbox::Selection::Request(r) => {
                    format!("connection-request-{r}")
                }
            };
            let name = peer_rows::display_name(entry.name.as_deref()).to_owned();
            section = section.child(
                open(
                    id.into(),
                    Some(super::super::peer_inbox::Opening::Peer(
                        entry.selection.clone(),
                    )),
                )
                .child(peer_rows::peer_mark(
                    entry.name.as_deref(),
                    t.size.agent_symbol,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(peer_rows::name_color(entry.name.as_deref()))
                        .child(name),
                )
                .children(
                    entry
                        .badge
                        .map(|(label, badge)| peer_rows::badge(&label, badge)),
                ),
            );
        }
        if more > 0 {
            section = section.child(
                open("connections-more".into(), None)
                    .text_color(c.muted)
                    .child(ui::symbol_slot(div()))
                    .child(format!("{more} more")),
            );
        }
        Some(section.into_any_element())
    }

    /// One-click workspace switching, then Settings.
    pub(super) fn switcher(&mut self, width: gpui::Pixels, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let row = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s4))
            .h(px(t.size.slot_row))
            .px(px(t.space.s10))
            .border_t(px(t.size.hairline))
            .border_color(c.line);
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
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .overflow_x_scroll()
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
                let needs_you = self.workspace_needs_you(space)
                    || self
                        .join_requests
                        .get(&id)
                        .is_some_and(|(_, requests, _)| !requests.read(cx).waiting.is_empty())
                    || self
                        .peer_inboxes
                        .get(&id)
                        .and_then(|(_, inbox, _)| inbox.read(cx).summary.as_deref())
                        .is_some_and(|s| s.attention());
                let glyph = icons::workspace(space.symbol.as_deref(), space.icon.as_deref());
                let color = if current { c.accent } else { c.muted };
                let dragged = WorkspaceDrag {
                    browser: cx.entity_id(),
                    workspace: id.clone(),
                    name: space.name.clone(),
                };
                let (target, destination) = (id.clone(), id.clone());
                let mut element = slot(SharedString::from(format!("workspace-slot-{id}")))
                    .when(current, |el| el.bg(c.accent_soft))
                    .when(!current, |el| el.hover(|el| el.bg(colors().hover)))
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
                                        browser.track_landing(
                                            &target,
                                            event.bounds,
                                            position,
                                            true,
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
                    .children(self.landing(&id, cx).map(|after| landing_line(true, after)));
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
                                    .top(px(t.space.s4))
                                    .right(px(t.space.s4))
                                    .child(
                                        ui::dot(c.attention)
                                            .border(px(t.space.s2))
                                            .border_color(c.panel),
                                    ),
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
                            if let Some(focus) = &browser.navigation {
                                window.focus(focus, cx);
                            }
                            cx.notify();
                        })),
                );
            }
            // A new workspace, at the end of the row the plus moves along.
            slots = slots.child(
                slot("new-workspace-slot".into())
                    .border(px(t.size.hairline))
                    .border_dashed()
                    .border_color(c.line_strong)
                    .hover(|el| el.bg(colors().hover))
                    .child(ui::icon("plus", t.size.icon_large, c.muted))
                    .tooltip(|_, cx| cx.new(|_| ui::Tip::new("New workspace")).into())
                    .on_click(cx.listener(|browser, _, window, cx| {
                        browser.close_menus();
                        browser.begin_workspace(window, cx)
                    })),
            );
        }
        row.child(slots)
            .child(
                slot("open-settings".into())
                    .hover(|el| el.bg(colors().hover))
                    .child(ui::icon("sliders-horizontal", t.size.icon_large, c.muted))
                    .on_click(cx.listener(|browser, _, _, cx| {
                        browser.close_menus();
                        cx.defer(super::super::settings_window::show);
                    })),
            )
            .into_any_element()
    }
}
