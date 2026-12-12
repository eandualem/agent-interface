//! The status row under the panes: the profile's presence, the agents
//! switch and the quick views Settings chooses, and what its agents run in
//! the background, or the mode you are in; the keys for the current mode and
//! the saved state.

use agent_interface_roster::profiles::{AddError, presence::PresenceState};
use gpui::{AnyElement, Context, IntoElement, SharedString, Window, div, prelude::*, px};

use super::{
    Browser, components as ui,
    design::{colors, tokens},
    quick::Quick,
    workspace_profiles::Route,
};

/// Why a presence choice failed, shown while its workspace is bound over the
/// connection it was made on.
pub(super) struct PresenceNotice {
    workspace: String,
    connection: agent_interface_roster::profiles::ConnectionKey,
    text: String,
}

/// A presence's name, and what it tells Agent Backbone, as the picker says it.
fn presence_words(state: PresenceState) -> (&'static str, &'static str) {
    match state {
        PresenceState::Active => ("Active", "At the desk, in Agent Interface"),
        PresenceState::Reachable => (
            "Reachable",
            "Away from the app, reachable through Telegram or another channel",
        ),
        PresenceState::Dnd => ("Do not disturb", "Unavailable: hold alerts and messages"),
    }
}

/// A presence's mark: a green or amber dot, or a moon.
fn presence_mark(state: PresenceState) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let mark = div()
        .w(px(t.size.icon))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center();
    match state {
        PresenceState::Active => mark.child(ui::dot(c.ok)),
        PresenceState::Reachable => mark.child(ui::dot(c.accent)),
        PresenceState::Dnd => mark.child(ui::icon("moon", t.size.icon - t.space.s4, c.muted)),
    }
    .into_any_element()
}

/// A quick view in the status row: its name and what waits there, lifted
/// while it is open.
fn quick_item(kind: Quick, open: bool, count: usize, cx: &mut Context<Browser>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let count = (count > 0).then(|| {
        ui::text(
            div()
                .font_family(t.font.mono.clone())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(match kind {
                    Quick::Decisions => c.attention_text,
                    _ => c.muted,
                }),
            &t.text.key,
        )
        .child(count.to_string())
    });
    div()
        .id(SharedString::from(format!("quick-{}", kind.label())))
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s4))
        .px(px(t.space.s6))
        .rounded(px(t.radius.menu_item))
        .cursor_pointer()
        .when(open, |el| el.bg(c.accent_soft).text_color(c.accent_text))
        .when(!open, |el| {
            el.text_color(c.text_2)
                .hover(|el| el.bg(ui::wash(true)).text_color(colors().text))
        })
        .child(kind.label())
        .children(count)
        .on_click(cx.listener(move |browser, _, window, cx| browser.toggle_quick(kind, window, cx)))
        .into_any_element()
}

impl Browser {
    /// The Agents switch: whether this window shows the agents section.
    fn agents_switch(&self, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let shown = self
            .layout
            .as_ref()
            .is_some_and(|layout| layout.model().show_agents);
        let knob = t.space.s10;
        div()
            .id("toggle-agents")
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .px(px(t.space.s6))
            .rounded(px(t.radius.menu_item))
            .text_color(c.text_2)
            .cursor_pointer()
            .hover(|el| el.bg(ui::wash(true)).text_color(colors().text))
            .child("Agents")
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .w(px(knob * 2.0 + t.space.s4))
                    .h(px(knob + t.space.s4))
                    .p(px(t.space.s2))
                    .rounded_full()
                    .when(shown, |el| el.justify_end().bg(c.accent))
                    .when(!shown, |el| el.bg(c.line_strong))
                    .child(div().size(px(knob)).rounded_full().bg(gpui::white())),
            )
            .on_click(cx.listener(|browser, _, _, cx| browser.toggle_agents(cx)))
            .into_any_element()
    }

    /// Show or hide the agents section; saved with the library.
    pub(super) fn toggle_agents(&mut self, cx: &mut Context<Self>) {
        if let Some(shown) = self
            .layout
            .as_ref()
            .map(|layout| layout.model().show_agents)
        {
            self.set_show_agents(!shown, cx);
        }
    }

    /// Show the agents section or not; saved with the library when it changes.
    pub(super) fn set_show_agents(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(layout) = &mut self.layout
            && layout.model().show_agents != shown
        {
            layout.model_mut().show_agents = shown;
            self.save(cx);
        }
        cx.notify();
    }

    pub(super) fn status_bar(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        // Left: presence and background runs, or the mode you are in.
        // Its end is cut where the right side begins, never drawn under it.
        let mut left = div()
            .flex()
            .items_center()
            .gap(px(t.space.s12))
            .min_w_0()
            .overflow_hidden();
        let mut keys: Vec<(String, &'static str)> = Vec::new();
        let mut background = None;
        let chosen = super::settings::status_row();
        let editing = self
            .editing
            .as_ref()
            .map(|edit| (edit.tab, edit.target.is_none()));
        if self.save_failed {
            left = left
                .child(ui::agent_symbol(ui::AgentState::NeedsYou))
                .child(
                    div()
                        .text_color(c.attention_text)
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(match &self.error {
                            Some(error) => format!("Changes not saved: {error}"),
                            None => "Changes not saved".to_owned(),
                        }),
                );
        } else if self
            .peer_edit
            .as_ref()
            .is_some_and(|e| e.field.read(cx).focus.is_focused(window))
        {
            left = left.child("Only you see this name");
            keys = vec![("↵".into(), "save"), ("esc".into(), "cancel")];
        } else if let Some((tab, new)) = editing {
            let (doing, hint) = match (tab, new) {
                (true, _) => ("Rename tab", "type a new name"),
                (false, true) => ("New workspace", "type a name"),
                (false, false) => ("Rename workspace", "type a new name"),
            };
            left = left
                .child(div().text_color(c.text).child(doing))
                .child(hint);
            keys = vec![
                ("↵".into(), "save"),
                ("esc".into(), "cancel"),
                (
                    if cfg!(target_os = "macos") {
                        "⌃U"
                    } else {
                        "Ctrl+U"
                    }
                    .into(),
                    "clear",
                ),
            ];
        } else if self.chooser.is_some() {
            left = left.child(div().text_color(c.text).child("Attach session"));
            keys = vec![
                ("↑↓".into(), "move"),
                ("↵".into(), "attach"),
                ("esc".into(), "back"),
            ];
        } else if let Some(model) = self.layout.as_ref().map(|layout| layout.model()) {
            if model.workspace().is_some() {
                // The rule before the quick views follows what comes first.
                let mut leading = false;
                // Where you are shows in the panel; this row says what you
                // can set and what runs, as Settings chooses. First the
                // profile's presence, which only the person sets.
                if let Some((state, workspace, connection)) =
                    self.status_bar_presence().filter(|_| chosen.presence)
                {
                    leading = true;
                    left = left.child(
                        div()
                            .id("presence")
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(t.space.s4))
                            .px(px(t.space.s6))
                            .rounded(px(t.radius.menu_item))
                            .text_color(c.text_2)
                            .cursor_pointer()
                            .hover(|el| el.bg(ui::wash(true)).text_color(colors().text))
                            .child(presence_mark(state))
                            .child(presence_words(state).0)
                            // The open picker closes on any press outside it,
                            // before this click arrives: remember it was open.
                            .capture_any_mouse_down(cx.listener(|browser, _, _, _| {
                                browser.presence_press_closes = browser.presence_menu.is_some();
                            }))
                            .on_click(cx.listener(
                                move |browser, event: &gpui::ClickEvent, window, cx| {
                                    if std::mem::take(&mut browser.presence_press_closes) {
                                        browser.close_menus();
                                        cx.notify();
                                    } else {
                                        browser.open_presence_menu(
                                            workspace.clone(),
                                            connection.clone(),
                                            event.position(),
                                            window,
                                            cx,
                                        );
                                    }
                                },
                            )),
                    );
                }
                // Whether this window shows the agents, then the quick
                // views of the profile.
                if chosen.agents_switch && self.active_agents().is_some() {
                    left = left.child(self.agents_switch(cx));
                    leading = true;
                }
                // Notes are this computer's; the other views read the profile.
                let connected = self.quick_connection().is_some();
                let views: Vec<Quick> = chosen
                    .shown()
                    .filter(|kind| connected || *kind == Quick::Notes)
                    .collect();
                if !views.is_empty() {
                    left = left.when(leading, |left| {
                        left.child(
                            div()
                                .flex_shrink_0()
                                .w(px(t.size.hairline))
                                .h(px(t.size.chip - t.space.s8))
                                .bg(ui::rule_strong()),
                        )
                    });
                    let open = self.quick.open();
                    for kind in views {
                        let count = self.quick_count(kind, cx);
                        left = left.child(quick_item(kind, open == Some(kind), count, cx));
                    }
                }
                // What the profile's agents run in the background, when any.
                if let Some(runs) = self.active_agents().and_then(|agents| agents.background()) {
                    background = Some(runs);
                }
            }
        } else if !self.loading {
            left = left.child("No library open");
        }
        let message = self
            .save_notice
            .clone()
            .or_else(|| (!self.save_failed).then(|| self.error.clone()).flatten())
            .or_else(|| {
                self.presence_notice
                    .as_ref()
                    .filter(|notice| self.presence_notice_shown(notice))
                    .map(|notice| notice.text.clone())
            });
        // Keys give way to a message, which they would be drawn over. Those
        // that don't fit wrap onto a second line that is never shown, so
        // whole keys give way, the last first, and none is cut. The empty
        // first item lets the first key go too.
        let row = px(t.size.status_row);
        let mut centre = div()
            .flex_1()
            .min_w_0()
            .h(row)
            .overflow_hidden()
            .whitespace_nowrap()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_center()
            .child(div().w(px(0.)).h(row));
        if message.is_none() {
            for (index, (key, word)) in keys.into_iter().enumerate() {
                centre = centre.child(
                    div()
                        .h(row)
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(t.space.s6))
                        .when(index > 0, |el| el.pl(px(t.space.s18)))
                        .child(
                            ui::keycap(key)
                                .bg(ui::wash(true))
                                .border_color(ui::rule_strong()),
                        )
                        .child(word),
                );
            }
        }
        // Right: what runs in the background, and the saved state or a
        // message.
        let mut right = div()
            .flex()
            .items_center()
            .gap(px(t.space.s18))
            .min_w_0()
            .children(background.map(|runs| div().flex_shrink_0().child(runs)));
        right = if self.save_failed {
            right
                .child(
                    ui::button("retry-save", "Retry saving", ui::Button::Secondary)
                        .h(px(t.size.status_row - t.space.s6))
                        .on_click(cx.listener(|browser, _, _, cx| browser.save(cx))),
                )
                .child(
                    ui::button("discard-save", "Discard", ui::Button::Danger)
                        .h(px(t.size.status_row - t.space.s6))
                        .on_click(cx.listener(|browser, _, _, cx| browser.discard_save(cx))),
                )
        } else if self.saving {
            right.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .child(ui::dot(c.accent))
                    .child("Saving changes…"),
            )
        } else if let Some(message) = message {
            right.child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c.attention_text)
                    .child(message),
            )
        } else if self.loading {
            // Opening is routine, not a problem: say it quietly.
            right.child(div().text_color(c.muted).child("Opening library…"))
        } else if !chosen.saved {
            right
        } else {
            right.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .child(ui::dot(c.ok))
                    .child("Saved"),
            )
        };
        ui::text(
            div()
                .relative()
                .h(px(t.size.status_row))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(t.space.s18))
                .pl(px(t.space.s10))
                .pr(px(t.space.s18))
                .font_family(t.font.ui.clone())
                .text_color(c.muted),
            &t.text.status,
        )
        .child(left)
        .child(centre)
        .child(right)
        .into_any_element()
    }

    fn status_bar_presence(
        &self,
    ) -> Option<(
        PresenceState,
        String,
        agent_interface_roster::profiles::Connection,
    )> {
        let space = self.layout.as_ref()?.model().workspace()?;
        match self.workspace_profiles.route(space) {
            Route::Bound(connection) => self
                .active_agents()
                .and_then(|agents| agents.presence())
                .map(|presence| (presence.state, space.id.clone(), connection.clone())),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn status_bar_presence_state(&self) -> Option<PresenceState> {
        self.status_bar_presence().map(|(state, _, _)| state)
    }

    #[cfg(test)]
    pub(super) fn open_status_presence_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, workspace, connection)) = self.status_bar_presence() else {
            return false;
        };
        self.open_presence_menu(
            workspace,
            connection,
            gpui::point(px(100.0), px(780.0)),
            window,
            cx,
        );
        true
    }

    #[cfg(test)]
    pub(super) fn choose_status_presence(&mut self, state: PresenceState, cx: &mut Context<Self>) {
        self.choose_presence(state, cx);
    }

    fn open_presence_menu(
        &mut self,
        workspace: String,
        connection: agent_interface_roster::profiles::Connection,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_menus();
        // Choosing again says anew whether it worked.
        self.presence_notice = None;
        // Opened upward from the top of the status row, clear of the pill.
        let top = window.viewport_size().height - px(tokens().size.status_row);
        self.menu_at = Some(gpui::point(at.x, top));
        self.presence_menu = Some((workspace, connection));
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// The presence picker: the three states, each with what it means, the
    /// current one checked.
    pub(super) fn presence_options(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let current = self
            .active_agents()
            .and_then(|agents| agents.presence())
            .map(|presence| presence.state);
        let mut menu = ui::menu().child(ui::menu_heading("PRESENCE"));
        for state in PresenceState::ALL {
            let (label, meaning) = presence_words(state);
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("presence-{label}")))
                    .flex()
                    .items_center()
                    .gap(px(t.space.s10))
                    .px(px(t.space.s10))
                    .py(px(t.space.s6))
                    .rounded(px(t.radius.menu_item))
                    .cursor_pointer()
                    .hover(|el| el.bg(colors().selected))
                    .child(presence_mark(state))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_color(c.text).child(label))
                            .child(
                                ui::text(div().text_color(c.muted), &t.text.meta).child(meaning),
                            ),
                    )
                    .children(
                        (current == Some(state)).then(|| ui::icon("check", t.size.icon, c.accent)),
                    )
                    .on_click(cx.listener(move |browser, _, _, cx| {
                        browser.choose_presence(state, cx);
                    })),
            );
        }
        menu
    }

    /// The workspace shown now, when it is bound through `connection` itself:
    /// a connection replaced since, even to the same profile, is not.
    pub(super) fn presence_workspace(
        &self,
        connection: &agent_interface_roster::profiles::Connection,
    ) -> Option<String> {
        let space = self.layout.as_ref()?.model().workspace()?;
        match self.workspace_profiles.route(space) {
            Route::Bound(current) if current.connection_key() == connection.connection_key() => {
                Some(space.id.clone())
            }
            _ => None,
        }
    }

    /// Whether `notice`'s workspace is shown, bound over its connection.
    fn presence_notice_shown(&self, notice: &PresenceNotice) -> bool {
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return false;
        };
        space.id == notice.workspace
            && matches!(
                self.workspace_profiles.route(space),
                Route::Bound(current) if current.connection_key() == notice.connection
            )
    }

    /// Whether `workspace` is shown, bound over `connection`, and its
    /// profile has a presence to show.
    pub(super) fn presence_shown(
        &self,
        workspace: &str,
        connection: &agent_interface_roster::profiles::Connection,
    ) -> bool {
        self.presence_workspace(connection).as_deref() == Some(workspace)
            && self
                .active_agents()
                .is_some_and(|agents| agents.presence().is_some())
    }

    /// Set the presence of the profile the open picker belongs to, unless
    /// the window has moved to another workspace or profile since it
    /// opened, the profile no longer has presence,
    /// or an earlier choice for that profile is still on its way. The stream brings the new
    /// state back to the pill; a refusal is said in the bar whenever that
    /// workspace is shown, until a choice there succeeds.
    fn choose_presence(&mut self, state: PresenceState, cx: &mut Context<Self>) {
        let Some((workspace, connection)) = self.presence_menu.take() else {
            return;
        };
        self.close_menus();
        cx.notify();
        let key = connection.connection_key();
        let profile = connection.identity().profile_id.clone();
        if self.presence_writing.contains(&profile) || !self.presence_shown(&workspace, &connection)
        {
            return;
        }
        self.presence_writing.insert(profile.clone());
        let answered = connection.clone();
        let work = cx
            .background_executor()
            .spawn(async move { connection.set_presence(state) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |browser, cx| {
                browser.presence_writing.remove(&profile);
                match result {
                    Ok(_) => {
                        if browser.presence_notice.as_ref().is_some_and(|notice| {
                            notice.workspace == workspace && notice.connection == key
                        }) {
                            browser.presence_notice = None;
                        }
                    }
                    // Said only while that workspace is still bound over that
                    // connection.
                    Err(_)
                        if browser.presence_workspace(&answered).as_deref()
                            != Some(workspace.as_str()) => {}
                    Err(error) => {
                        let why = match error {
                            AddError::Refused(reason) => reason,
                            AddError::NeedsPro(feature) => feature.needs_pro().to_owned(),
                            AddError::Connection(_) => "Agent Backbone did not answer.".to_owned(),
                        };
                        browser.presence_notice = Some(PresenceNotice {
                            workspace,
                            connection: key,
                            text: format!("Presence not changed: {why}"),
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
