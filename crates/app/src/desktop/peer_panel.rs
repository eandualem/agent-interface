//! Connection rows in the navigation panel. Delayed clicks, menu actions
//! and edits belong to the workspace and connection that drew the row.
use super::{
    Browser, NameEvent, NameField, components as ui, creation_origin,
    design::{colors, tokens},
    peer_inbox::{Opening, Selection},
    views::peer_rows,
    workspace_profiles::Route,
};
use agent_interface_roster::profiles::ConnectionKey;
use gpui::{App, ClipboardItem, Context, Div, Entity, SharedString, Window, div, prelude::*, px};
use std::time::Duration;

#[derive(Clone)]
pub(super) struct Target {
    origin: creation_origin::Target,
    key: ConnectionKey,
    selection: Selection,
    peer_id: String,
}

impl Target {
    fn matches(&self, row: &peer_rows::Entry) -> bool {
        self.selection == row.selection && self.peer_id == row.peer_id
    }

    fn current(&self, browser: &Browser, cx: &App) -> Option<peer_rows::Entry> {
        if browser.railed()
            || browser.connections_collapsed
            || !browser.creation_is_current(&self.origin)
        {
            return None;
        }
        let space = browser.connections_workspace()?;
        let (key, inbox, _) = browser.peer_inboxes.get(&space.id)?;
        if key != &self.key
            || !matches!(browser.workspace_profiles.route(space), Route::Bound(c) if c.connection_key() == self.key)
        {
            return None;
        }
        let rows = peer_rows::entries(inbox.read(cx).summary.as_deref()?);
        super::connections::panel_rows(rows, |e| e.needs)
            .0
            .into_iter()
            .find(|row| self.matches(row))
    }
}

pub(super) struct Edit {
    target: Target,
    original: Option<String>,
    pub field: Entity<NameField>,
    saving: bool,
    error: Option<String>,
    _events: gpui::Subscription,
}

#[derive(Clone, Copy)]
enum Action {
    Open(bool),
    Rename,
    Copy,
    Disconnect,
}

/// The most lines a rejected rename's explanation takes under its row.
const ERROR_LINES: usize = 2;

impl Browser {
    /// What a rejected rename's explanation adds under its row, at most.
    pub(super) fn peer_name_error_height(&self) -> f32 {
        let t = tokens();
        if self.peer_edit.as_ref().is_some_and(|e| e.error.is_some()) {
            t.space.s4 + ERROR_LINES as f32 * t.size.keycap
        } else {
            0.0
        }
    }

    pub(super) fn sync_peer_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .peer_menu
            .as_ref()
            .is_some_and(|target| target.current(self, cx).is_none())
        {
            self.peer_menu = None;
        }
        if self.peer_edit.as_ref().is_some_and(|edit| {
            !edit
                .target
                .current(self, cx)
                .is_some_and(|row| row.renamable)
        }) {
            self.finish_peer_name(window, cx);
        }
    }

    pub(super) fn peer_row(
        &self,
        id: SharedString,
        origin: creation_origin::Target,
        key: ConnectionKey,
        entry: peer_rows::Entry,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let (t, c) = (tokens(), colors());
        let name = entry.name.as_deref();
        let unnamed = name.is_none_or(|s| s.trim().is_empty());
        let mark = ui::text(
            peer_rows::peer_mark(name, t.size.agent_symbol),
            &t.text.mark,
        )
        .rounded(px(t.radius.key))
        .when(!unnamed, |mark| mark.bg(c.surface).border_0());
        if let Some(edit) = self.peer_edit.as_ref().filter(|e| e.target.matches(&entry)) {
            let field = edit.field.clone();
            let input = ui::field_frame(true)
                .flex_1()
                .min_w_0()
                .h(px(t.size.icon_button))
                .child(peer_rows::hinted(&field, "Name for this connection", cx));
            return div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .mx(px(t.space.s8))
                .px(px(t.space.s10))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .h(px(t.space.s28))
                        .gap(px(t.space.s10))
                        .child(mark)
                        .child(input)
                        .when(edit.saving, |row| row.child("Saving…")),
                )
                .when_some(edit.error.as_ref(), |container, reason| {
                    // Kept to two lines, and whole in its tooltip.
                    let said = SharedString::from(format!("The name wasn’t saved. {reason}"));
                    let tip = said.clone();
                    container.child(
                        div()
                            .flex()
                            .items_start()
                            .pl(px(t.size.agent_symbol + t.space.s10))
                            .gap(px(t.space.s6))
                            .child(
                                ui::text(
                                    div()
                                        .id("peer-name-error")
                                        .tooltip(move |_, cx| {
                                            cx.new(|_| ui::Tip::new(tip.clone())).into()
                                        })
                                        .flex_1()
                                        .min_w_0()
                                        .text_color(c.attention_text)
                                        .pt(px(t.space.s4))
                                        .line_height(px(t.size.keycap))
                                        .line_clamp(ERROR_LINES),
                                    &t.text.meta,
                                )
                                .child(said),
                            )
                            .when(entry.local_name == edit.original, |row| {
                                row.child(
                                    ui::text_action("retry-peer-name", "Try again")
                                        .debug_selector(|| "retry-peer-name".into())
                                        .flex_shrink_0()
                                        .text_color(c.accent_text)
                                        .on_click(cx.listener(move |b, _, window, cx| {
                                            if b.peer_edit
                                                .as_ref()
                                                .is_some_and(|e| e.field == field)
                                            {
                                                window.focus(&field.read(cx).focus.clone(), cx);
                                                b.save_peer_name(window, cx);
                                            }
                                        })),
                                )
                            }),
                    )
                })
                .into_any_element();
        }
        let target = Target {
            origin,
            key,
            selection: entry.selection.clone(),
            peer_id: entry.peer_id.clone(),
        };
        let context = target.clone();
        let more = target.clone();
        let group = id.clone();
        // Keep the short ID readable on hover. More shares the badge's
        // space, and only the name gives way as the panel narrows.
        let options =
            ui::nav_icon_button(SharedString::from(format!("{id}-more")), "ellipsis", false)
                .absolute()
                .right_0()
                .invisible()
                .group_hover(group.clone(), |style| style.visible())
                .on_click(cx.listener(move |b, e: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    b.open_peer_menu(more.clone(), e.position(), window, cx);
                }));
        let tail = div()
            .flex()
            .relative()
            .items_center()
            .justify_end()
            .min_w(px(t.size.icon_button))
            .flex_shrink_0()
            .children(entry.badge.map(|(label, badge)| {
                peer_rows::badge(&label, badge)
                    .group_hover(group.clone(), |style| style.invisible())
            }))
            .child(options);
        ui::nav_row(id, false)
            .h(px(t.space.s28))
            .mx(px(t.space.s8))
            .group(group)
            .child(mark)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(peer_rows::name_color(name))
                    .child(peer_rows::display_name(name).to_owned()),
            )
            .when(unnamed, |row| {
                row.child(
                    ui::text(
                        div()
                            .flex_shrink_0()
                            .font_family(t.font.mono.clone())
                            .text_color(c.muted),
                        &t.text.key,
                    )
                    .child(peer_rows::short_id(&entry.peer_id, 4)),
                )
            })
            .child(tail)
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |b, e: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    b.open_peer_menu(context.clone(), e.position, window, cx);
                }),
            )
            .on_click(cx.listener(move |b, e: &gpui::ClickEvent, window, cx| {
                if e.modifiers().alt || !entry.renamable {
                    b.peer_action(&target, Action::Open(e.modifiers().alt), window, cx);
                } else if e.click_count() == 2 {
                    b.peer_action(&target, Action::Rename, window, cx);
                } else if e.click_count() == 1 {
                    // Another press cancels the pending open before its click.
                    #[cfg(target_os = "macos")]
                    let delay =
                        Duration::from_secs_f64(objc2_app_kit::NSEvent::doubleClickInterval());
                    #[cfg(not(target_os = "macos"))]
                    let delay = Duration::from_millis(400); // GPUI on X11 and Wayland
                    let target = target.clone();
                    b.peer_click = Some(cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = this.update_in(cx, |b, window, cx| {
                            b.peer_action(&target, Action::Open(false), window, cx)
                        });
                    }));
                }
            }))
            .into_any_element()
    }

    fn open_peer_menu(
        &mut self,
        target: Target,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_menus();
        self.menu_at = Some(at);
        self.peer_menu = Some(target);
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    pub(super) fn peer_options(&self, target: Target, cx: &Context<Self>) -> Option<Div> {
        let row = target.current(self, cx)?;
        let (t, c) = (tokens(), colors());
        let item = |icon: &'static str, label: &'static str, action: Action| {
            let target = target.clone();
            let danger = matches!(action, Action::Disconnect);
            ui::menu_item(
                icon,
                Some(ui::icon(
                    icon,
                    t.size.icon,
                    if danger { c.attention_text } else { c.muted },
                )),
                label,
                None,
            )
            .when(danger, |el| el.text_color(c.attention_text))
            .on_click(cx.listener(move |b, _, window, cx| {
                b.close_menus();
                b.peer_action(&target, action, window, cx);
                cx.notify();
            }))
        };
        Some(
            ui::menu()
                .child(ui::menu_subject(
                    peer_rows::display_name(row.name.as_deref()).to_owned(),
                    ui::mono(peer_rows::fingerprint(&row.peer_id)),
                ))
                .child(ui::menu_rule())
                .when(row.renamable, |m| {
                    m.child(item("pencil", "Rename…", Action::Rename))
                })
                .child(item("copy", "Copy connection ID", Action::Copy))
                .when(row.connected, |m| {
                    m.child(ui::menu_rule()).child(item(
                        "link-2-off",
                        "Disconnect…",
                        Action::Disconnect,
                    ))
                }),
        )
    }

    fn peer_action(
        &mut self,
        target: &Target,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = target.current(self, cx) else {
            return;
        };
        let opening = match action {
            Action::Copy => return cx.write_to_clipboard(ClipboardItem::new_string(row.peer_id)),
            Action::Rename => {
                if row.renamable {
                    self.edit_peer_name(target.clone(), row, window, cx);
                }
                return;
            }
            Action::Disconnect if row.connected => {
                let Selection::Peer(peer) = row.selection else {
                    return;
                };
                Opening::Disconnect(peer)
            }
            Action::Disconnect => return,
            Action::Open(_) => Opening::Peer(row.selection),
        };
        let Some(space) = self.connections_workspace() else {
            return;
        };
        let workspace = space.id.clone();
        if self.open_connections(
            Some(&target.origin),
            None,
            matches!(action, Action::Open(true)),
            window,
            cx,
        ) {
            self.peer_to_open = Some((workspace, target.key.clone(), opening));
        }
    }

    fn edit_peer_name(
        &mut self,
        target: Target,
        row: peer_rows::Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = cx.new(|cx| {
            let mut field = NameField::inline(row.name.as_deref().unwrap_or_default(), window, cx);
            field.select_all(cx);
            field
        });
        let events = cx.subscribe_in(&field, window, |b, field, event, window, cx| {
            if !b
                .peer_edit
                .as_ref()
                .is_some_and(|e| e.field == *field && !e.saving)
            {
                return;
            }
            match event {
                NameEvent::Save => b.save_peer_name(window, cx),
                NameEvent::Cancel => b.finish_peer_name(window, cx),
                NameEvent::Changed(_) => cx.notify(),
            }
        });
        self.peer_edit = Some(Edit {
            target,
            original: row.local_name,
            field,
            saving: false,
            error: None,
            _events: events,
        });
        cx.notify();
    }

    fn finish_peer_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .peer_edit
            .take()
            .is_some_and(|e| e.field.read(cx).focus.is_focused(window))
            && let Some(focus) = &self.navigation
        {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    fn save_peer_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.peer_edit.as_ref().filter(|e| !e.saving) else {
            return;
        };
        let Some(row) = edit.target.current(self, cx).filter(|r| r.renamable) else {
            return;
        };
        let typed = edit.field.read(cx).value().trim().to_owned();
        let name = (!typed.is_empty()).then_some(typed);
        if name == row.name || name == row.local_name {
            return self.finish_peer_name(window, cx);
        }
        if row.local_name != edit.original {
            self.peer_edit.as_mut().unwrap().error =
                Some("The name changed elsewhere. Press Esc and reopen the row.".into());
            cx.notify();
            return;
        }
        let Some((_, inbox, _)) = self
            .connections_workspace()
            .and_then(|s| self.peer_inboxes.get(&s.id))
        else {
            return;
        };
        let inbox = inbox.clone();
        let edit = self.peer_edit.as_mut().unwrap();
        edit.saving = true;
        edit.error = None;
        let field = edit.field.clone();
        field.update(cx, |f, _| f.set_read_only(true));
        let operation = inbox.read(cx).rename(row.peer_id, name, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = operation.await;
            let _ = this.update_in(cx, |b, window, cx| {
                inbox.update(cx, |i, cx| i.refresh(cx));
                let Some(edit) = b.peer_edit.as_mut().filter(|e| e.field == field) else {
                    return;
                };
                let Err(reason) = result else {
                    return b.finish_peer_name(window, cx);
                };
                edit.error = Some(reason);
                edit.saving = false;
                field.update(cx, |f, _| f.set_read_only(false));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{
        scenarios::{close_browser, open_bound_browser, route_default_core, wait_until},
        tests::{FakeCore, FakeReply},
    };
    use serde_json::{Value, json};

    /// The service's Connections overview, with no review waiting: one
    /// waiting is read from a route these tests do not serve, and the
    /// summary would never come.
    fn overview() -> Value {
        let mut overview: Value = serde_json::from_str(include_str!(
            "../../../roster/src/profiles/peers/fixtures/peer-overview.json"
        ))
        .unwrap();
        overview["pending_reviews"] = json!(0);
        overview["pending_share_reviews"] = json!(0);
        overview
    }

    #[gpui::test]
    fn in_a_short_window_the_connections_share_the_panel_above_the_switcher(
        cx: &mut gpui::TestAppContext,
    ) {
        let service = FakeCore::start("sidebar-short");
        route_default_core(&service);
        service.enable_peer_stream();
        let overview = overview();
        service.route("GET", "/api/peer-connections", FakeReply::ok(&overview));
        let (_dir, window, mut vcx) = open_bound_browser(&service, true, cx);
        wait_until(&mut vcx, window, |b, cx| {
            b.peer_inboxes
                .values()
                .any(|(_, i, _)| i.read(cx).summary.is_some())
        });
        for height in [900.0, 360.0] {
            vcx.simulate_resize(gpui::size(px(1200.), px(height)));
            // Drawn, then again once the panel has measured its column.
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            vcx.update(|window, cx| window.simulate_next_frame(cx));
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            let switcher = vcx
                .debug_bounds("workspace-switcher")
                .expect("the switcher is drawn");
            let rows = vcx
                .debug_bounds("connection-rows")
                .expect("the connections are drawn");
            assert!(switcher.bottom() <= px(height), "{height}");
            assert!(rows.bottom() <= switcher.top(), "{height}");
            assert!(rows.size.height >= px(tokens().space.s28), "{height}");
        }
        close_browser(window, &mut vcx);
    }

    #[gpui::test]
    fn in_a_panel_too_short_for_every_section_the_column_scrolls_to_reach_them(
        cx: &mut gpui::TestAppContext,
    ) {
        let service = FakeCore::start("sidebar-cramped");
        route_default_core(&service);
        service.enable_peer_stream();
        let overview = overview();
        service.route("GET", "/api/peer-connections", FakeReply::ok(&overview));
        let (_dir, window, mut vcx) = open_bound_browser(&service, true, cx);
        wait_until(&mut vcx, window, |b, cx| {
            b.peer_inboxes
                .values()
                .any(|(_, i, _)| i.read(cx).summary.is_some())
        });
        // Two pinned tabs, so their well can scroll too, and two more.
        window
            .update(&mut vcx, |b, _, cx| {
                let model = b.layout.as_mut().unwrap().model_mut();
                for index in 1..4 {
                    assert!(model.add_tab(Some(format!("Tab {index}")), "/work".into(), true));
                }
                for index in 0..2 {
                    let tab = model.workspace().unwrap().tabs[index].id.clone();
                    assert!(model.set_tab_pinned(&tab, true));
                }
                cx.notify();
            })
            .unwrap();
        // Drawn, then again once the panel has measured its column.
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            vcx.update(|window, cx| window.simulate_next_frame(cx));
            vcx.run_until_parked();
            vcx.refresh().unwrap();
        };
        vcx.simulate_resize(gpui::size(px(1200.), px(340.)));
        draw(&mut vcx);
        let bounds = |vcx: &mut gpui::VisualTestContext| {
            let switcher = vcx.debug_bounds("workspace-switcher").unwrap();
            (vcx.debug_bounds("connection-rows").unwrap(), switcher)
        };
        // Too short for it all at once: the column scrolls.
        let max = window.read_with(&vcx, |b, _| b.tabs_column_scroll.max_offset());
        assert!(max.unwrap().y > px(0.));
        // The wheel over the row that makes a new tab scrolls the column.
        let new_tab = window
            .read_with(&vcx, |b, _| {
                let list = b.tabs_scroll.bounds();
                gpui::point(list.center().x, list.bottom() + px(tokens().size.row / 2.))
            })
            .unwrap();
        vcx.simulate_event(gpui::ScrollWheelEvent {
            position: new_tab,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-400.))),
            ..Default::default()
        });
        draw(&mut vcx);
        let (rows, switcher) = bounds(&mut vcx);
        assert!(switcher.bottom() <= px(340.));
        assert!(rows.bottom() <= switcher.top());
        assert!(rows.size.height >= px(tokens().space.s28));
        // The pinned tab, scrolled away above, is brought back when it is
        // gone to, as an agent in it is.
        let pinned = |b: &Browser| {
            let row = b.pins_scroll.bounds_for_item(0).unwrap() + b.pins_scroll.offset();
            (row, b.tabs_column_scroll.bounds())
        };
        let (row, column) = window.read_with(&vcx, |b, _| pinned(b)).unwrap();
        assert!(row.top() < column.top(), "scrolled away");
        window
            .update(&mut vcx, |b, _, cx| {
                let model = b.layout.as_mut().unwrap().model_mut();
                let first = model.workspace().unwrap().tabs[0].id.clone();
                assert!(model.choose_tab(&first));
                b.reveal_selected_tab();
                cx.notify();
            })
            .unwrap();
        draw(&mut vcx);
        draw(&mut vcx);
        let (row, column) = window.read_with(&vcx, |b, _| pinned(b)).unwrap();
        assert!(row.top() >= column.top() && row.bottom() <= column.bottom());
        close_browser(window, &mut vcx);
    }

    #[gpui::test]
    fn sidebar_refusal_keeps_the_draft_and_retry_renames_without_opening_a_pane(
        cx: &mut gpui::TestAppContext,
    ) {
        let service = FakeCore::start("sidebar-alias");
        route_default_core(&service);
        service.enable_peer_stream();
        let mut overview = overview();
        let peer = overview["connections"][0]["connection"]["peer_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let path = format!("/api/peer-connections/peers/{}", peer.replace(':', "%3A"));
        service.route("GET", "/api/peer-connections", FakeReply::ok(&overview));
        service.route(
            "PATCH",
            &path,
            FakeReply::refused(422, "invalid_name", "Choose another name."),
        );
        let (_dir, window, mut vcx) = open_bound_browser(&service, true, cx);
        wait_until(&mut vcx, window, |b, cx| {
            b.peer_inboxes
                .values()
                .any(|(_, i, _)| i.read(cx).summary.is_some())
        });
        let target = window
            .read_with(&vcx, |b, cx| {
                let (key, inbox, _) = &b.peer_inboxes[&b.connections_workspace().unwrap().id];
                let row = peer_rows::entries(inbox.read(cx).summary.as_deref().unwrap())
                    .into_iter()
                    .find(|e| e.connected)
                    .unwrap();
                Target {
                    origin: b.creation_target().unwrap(),
                    key: key.clone(),
                    selection: row.selection,
                    peer_id: peer.clone(),
                }
            })
            .unwrap();
        window
            .update(&mut vcx, |b, w, cx| {
                b.open_peer_menu(target.clone(), gpui::point(px(32.), px(64.)), w, cx)
            })
            .unwrap();
        vcx.refresh().unwrap();
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert!(
            window
                .read_with(&vcx, |b, _| b.peer_menu.is_none())
                .unwrap()
        );
        window
            .update(&mut vcx, |b, w, cx| {
                b.peer_action(&target, Action::Rename, w, cx)
            })
            .unwrap();
        vcx.refresh().unwrap();
        window.update(&mut vcx, |_, w, cx| w.blur(cx)).unwrap();
        vcx.run_until_parked();
        assert!(
            window
                .read_with(&vcx, |b, _| b.peer_edit.is_none())
                .unwrap()
        );
        window
            .update(&mut vcx, |b, w, cx| {
                b.peer_action(&target, Action::Rename, w, cx);
                b.peer_edit
                    .as_ref()
                    .unwrap()
                    .field
                    .update(cx, |field, cx| field.set_value("Harbor", cx));
            })
            .unwrap();
        vcx.refresh().unwrap();
        window
            .update(&mut vcx, |b, w, cx| {
                b.save_peer_name(w, cx);
                w.blur(cx);
            })
            .unwrap();
        wait_until(&mut vcx, window, |b, cx| {
            b.peer_edit
                .as_ref()
                .is_some_and(|e| e.error.is_some() && e.field.read(cx).value() == "Harbor")
        });
        // The explanation and its retry are in sight under the row, in a
        // panel with room for them.
        vcx.simulate_resize(gpui::size(px(1200.), px(900.)));
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.update(|window, cx| window.simulate_next_frame(cx));
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        let rows = vcx.debug_bounds("connection-rows").unwrap();
        let retry = vcx.debug_bounds("retry-peer-name").unwrap();
        assert!(retry.top() >= rows.top() && retry.bottom() <= rows.bottom());
        service.route(
            "PATCH",
            &path,
            FakeReply::ok(json!({"peer_id":peer, "local_name":"Harbor"})),
        );
        overview["connections"][0]["local_name"] = json!("Harbor");
        service.route("GET", "/api/peer-connections", FakeReply::ok(overview));
        window
            .update(&mut vcx, |b, w, cx| {
                w.focus(
                    &b.peer_edit.as_ref().unwrap().field.read(cx).focus.clone(),
                    cx,
                )
            })
            .unwrap();
        vcx.simulate_keystrokes("enter");
        wait_until(&mut vcx, window, |b, cx| {
            b.peer_edit.is_none()
                && target
                    .current(b, cx)
                    .is_some_and(|r| r.name.as_deref() == Some("Harbor"))
        });
        assert!(!window.read_with(&vcx, |b, _| b.has_connections()).unwrap());
        // Another window can collapse navigation while the field has focus.
        window
            .update(&mut vcx, |b, w, cx| {
                b.peer_action(&target, Action::Rename, w, cx)
            })
            .unwrap();
        vcx.refresh().unwrap();
        assert!(
            window
                .read_with(&vcx, |b, _| b.peer_edit.is_some())
                .unwrap()
        );
        crate::desktop::settings::set_sidebar_collapsed(true);
        vcx.refresh().unwrap();
        wait_until(&mut vcx, window, |b, _| b.peer_edit.is_none());
        crate::desktop::settings::set_sidebar_collapsed(false);
        close_browser(window, &mut vcx);
    }
}
