//! Popover menus: tab options, the workspace menu and the icon picker.

use gpui::{Context, Div, SharedString, div, prelude::*, px};

use super::{
    AgentAction, Browser, TabAction,
    agent_status::AgentState,
    components as ui,
    design::{colors, tokens},
    icons,
    shortcuts::{self, Command},
};

impl Browser {
    /// A tab's options, opened from a right-click.
    pub(super) fn tab_options(&self, cx: &mut Context<Self>) -> Div {
        // As wide as its longest row, never narrower than the board's.
        let width = px(tokens().size.tab_menu);
        let mut menu = ui::menu().min_w(width);
        let Some(ticket) = self.tab_menu.as_ref().map(|menu| menu.ticket.clone()) else {
            return menu;
        };
        let (t, c) = (tokens(), colors());
        let mark = |icon: &str| Some(ui::icon(icon, t.size.icon, c.muted));
        let bindings = shortcuts::current();
        let key = |command| bindings.chord(command).map(shortcuts::Chord::label);
        // Naming and pinning; returning to a shell, which nothing else
        // offers; another session for the pane; then moving elsewhere and
        // closing, last.
        let mut items: Vec<(String, TabAction, Option<String>)> = vec![(
            "Rename tab".into(),
            TabAction::Rename,
            key(Command::RenameTab),
        )];
        let mut destinations = Vec::new();
        let mut pinned = false;
        if let (Some(tab_menu), Some(layout)) = (&self.tab_menu, &self.layout) {
            let model = layout.model();
            pinned = tab_menu.tab.pinned;
            items.push(if pinned {
                ("Unpin tab".into(), TabAction::Pin(false), None)
            } else {
                ("Pin tab".into(), TabAction::Pin(true), None)
            });
            if model
                .workspace()
                .is_some_and(|space| space.profile_id.is_none())
            {
                items.push(if tab_menu.shell.is_some() {
                    ("Return to shell".into(), TabAction::ReturnToShell, None)
                } else {
                    ("Open terminal".into(), TabAction::OpenTerminal, None)
                });
            }
            // The session picker for an occupied pane; an empty one offers
            // it in its own chooser.
            if model.pane().is_some_and(|pane| !pane.empty) {
                items.push((
                    "Attach session".into(),
                    TabAction::Attach,
                    key(Command::Attach),
                ));
            }
            // Detach has a shortcut and an application menu item; with no
            // shortcut, where no application menu is drawn, it is offered here.
            if key(Command::Detach).is_none() && model.pane().is_some_and(|pane| !pane.empty) {
                items.push(("Detach".into(), TabAction::Detach, None));
            }
            destinations = model
                .workspaces
                .iter()
                .filter(|space| space.id != tab_menu.workspace)
                .filter(|space| {
                    model
                        .workspace()
                        .is_some_and(|source| self.workspace_profiles.can_transfer(source, space))
                })
                .map(|space| (space.name.clone(), space.id.clone()))
                .collect();
        }
        for (index, (label, action, key)) in items.into_iter().enumerate() {
            let ticket = ticket.clone();
            menu = menu.child(
                ui::menu_item(
                    SharedString::from(format!("tab-action-{index}")),
                    mark(match action {
                        TabAction::Rename => "pencil",
                        TabAction::Pin(true) => "pin",
                        TabAction::Pin(false) => "pin-off",
                        TabAction::ReturnToShell | TabAction::OpenTerminal => "terminal",
                        TabAction::Attach => "link-2",
                        TabAction::Detach => "link-2-off",
                        TabAction::Transfer(_) => "arrow-right",
                        TabAction::Close => "x",
                    }),
                    label,
                    key,
                )
                .on_click(cx.listener(move |browser, _, window, cx| {
                    browser.tab_action(&ticket, action.clone(), window, cx)
                })),
            );
        }
        if !destinations.is_empty() {
            menu = menu.child(ui::menu_heading("MOVE TO"));
            for (name, id) in destinations {
                let ticket = ticket.clone();
                menu = menu.child(
                    named_item(
                        SharedString::from(format!("tab-move-{id}")),
                        mark("arrow-right"),
                        name,
                    )
                    .on_click(cx.listener(move |browser, _, window, cx| {
                        browser.tab_action(&ticket, TabAction::Transfer(id.clone()), window, cx)
                    })),
                );
            }
        }
        // A pinned tab is not closed; unpin it first.
        let close = ui::menu_item_if(
            !pinned,
            "tab-action-close",
            Some(ui::icon(
                "x",
                t.size.icon,
                if pinned { c.faint } else { c.muted },
            )),
            "Close tab",
            key(Command::CloseTab),
        );
        menu = menu.child(ui::menu_rule()).child(if pinned {
            close.text_color(colors().faint)
        } else {
            close.on_click(cx.listener(move |browser, _, window, cx| {
                browser.tab_action(&ticket, TabAction::Close, window, cx)
            }))
        });
        menu
    }

    /// Actions for one roster agent: open terminal, start/resume, restart or stop.
    pub(super) fn agent_options(&self, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let width = px(t.size.agent_menu);
        let mut menu = ui::menu().min_w(width);
        let Some(agent) = &self.agent_menu else {
            return menu;
        };
        let ticket = agent.ticket.clone();
        let heading = match &agent.machine {
            Some(machine) => format!("{} · on {machine}", agent.name),
            None => agent.name.clone(),
        };
        let state = ui::shown_state(agent.state, agent.stale);
        menu = menu.child(ui::menu_subject(
            heading,
            div()
                .text_color(if agent.stale {
                    c.attention_text
                } else {
                    ui::agent_color(state)
                })
                .child(if agent.stale { "stale" } else { state.word() }),
        ));
        let note = |said: String, color: gpui::Rgba| {
            ui::text(
                div()
                    .px(px(t.space.s10))
                    .pb(px(t.space.s4))
                    .text_color(color),
                &t.text.meta,
            )
            .child(said)
        };
        if agent.stale {
            let reason = agent
                .stale_reason
                .clone()
                .unwrap_or_else(|| "State report is stale.".into());
            menu = menu.child(note(reason, c.attention_text));
        }
        if let Some(silence) = agent.silence.clone() {
            let why = note(silence, c.muted);
            menu = menu.child(why.debug_selector(|| "agent-menu-silence".into()));
        }
        menu = menu.child(ui::menu_rule());
        let mark = |name: &str, color| Some(ui::icon(name, t.size.icon, color));
        let add = |menu: Div,
                   id: &'static str,
                   icon_name: &str,
                   label: &'static str,
                   danger: bool,
                   action: AgentAction| {
            // Its terminal opens also while Core has yet to answer a request.
            let waits = match action {
                AgentAction::OpenTerminal => false,
                AgentAction::Stop => agent.in_flight.holds_stop(agent.runs),
                AgentAction::Start { .. } | AgentAction::Restart { .. } => agent.in_flight.any(),
            };
            let color = if waits {
                c.faint
            } else if danger {
                c.attention_text
            } else {
                c.muted
            };
            let item = ui::menu_item_if(!waits, id, mark(icon_name, color), label, None)
                .debug_selector(move || id.into());
            if waits {
                menu.child(item.text_color(c.faint))
            } else {
                let ticket = ticket.clone();
                let act = cx.listener(move |browser, _: &gpui::ClickEvent, window, cx| {
                    browser.agent_action(&ticket, action, window, cx)
                });
                menu.child(if danger {
                    // "Stop agent" comes to stand where Stop was.
                    item.text_color(c.attention_text)
                        .on_click(ui::fresh_click(act))
                } else {
                    item.on_click(act)
                })
            }
        };
        let start = |menu: Div| {
            let menu = add(
                menu,
                "agent-action-resume",
                "agent-play",
                "Resume",
                false,
                AgentAction::Start { resume: true },
            );
            add(
                menu,
                "agent-action-start",
                "plus",
                "Start new",
                false,
                AgentAction::Start { resume: false },
            )
        };
        if agent.state == AgentState::Offline {
            menu = start(menu);
        } else {
            let open_label = if agent.target.remote_profile.is_some() {
                "Open remote terminal"
            } else {
                "Open terminal"
            };
            menu = add(
                menu,
                "agent-action-open",
                "terminal",
                open_label,
                false,
                AgentAction::OpenTerminal,
            );
            menu = menu.child(ui::menu_rule());
            menu = add(
                menu,
                "agent-action-restart",
                "refresh-cw",
                ui::RESTART_NEW,
                false,
                AgentAction::Restart { resume: false },
            );
            menu = add(
                menu,
                "agent-action-restart-resume",
                "refresh-cw",
                ui::RESTART_RESUME,
                false,
                AgentAction::Restart { resume: true },
            );
            // Stop asks for a confirm in its place.
            let ask = |ask: bool| {
                let ticket = ticket.clone();
                cx.listener(move |browser, _: &gpui::ClickEvent, _, cx| {
                    browser.ask_agent_stop(&ticket, ask, cx)
                })
            };
            if agent.confirming_stop {
                menu = add(
                    menu,
                    "agent-action-stop-confirm",
                    "square",
                    "Stop agent",
                    true,
                    AgentAction::Stop,
                );
                menu = menu.child(
                    ui::menu_item("agent-action-stop-keep", None, "Keep", None)
                        .on_click(ask(false)),
                );
            } else {
                let waits = agent.in_flight.holds_stop(agent.runs);
                let color = if waits { c.faint } else { c.attention_text };
                let stop = ui::menu_item_if(
                    !waits,
                    "agent-action-stop",
                    mark("square", color),
                    "Stop",
                    None,
                )
                .debug_selector(|| "agent-action-stop".into())
                .text_color(color);
                menu = menu.child(if waits {
                    stop
                } else {
                    stop.on_click(ask(true))
                });
            }
            if agent.may_start_unheard {
                menu = menu
                    .child(ui::menu_rule())
                    .child(start(div().text_color(c.muted)));
            }
        }
        menu
    }

    /// Switch workspaces, then act on the current one.
    pub(super) fn workspace_options(&self, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let width = px(t.size.workspace_menu);
        let mut menu = ui::menu()
            .min_w(width)
            .child(ui::menu_heading("WORKSPACES"));
        let Some(model) = self.layout.as_ref().map(|layout| layout.model()) else {
            return menu;
        };
        let ticket = self.workspace_menu_ticket.clone();
        for (index, space) in model.workspaces.iter().enumerate() {
            let ticket = ticket.clone();
            let origin = self.navigation_origin(&space.id);
            let id = space.id.clone();
            let current = model.selected == id;
            let needs_you = self.workspace_needs_you(space);
            let key = (index < 9).then(|| {
                if cfg!(target_os = "macos") {
                    format!("⌥⌘{}", index + 1)
                } else {
                    format!("Ctrl+Alt+{}", index + 1)
                }
            });
            // Its icon in the slot; the current one checked before its key.
            let glyph = icons::workspace(space.symbol.as_deref(), space.icon.as_deref());
            let check = ui::tick(t.size.menu_icon);
            menu = menu.child(
                named_item(
                    SharedString::from(format!("workspace-{id}")),
                    glyph.map(|glyph| ui::icon(glyph, t.size.icon, c.muted)),
                    space.name.clone(),
                )
                .text_color(if current { c.text } else { c.text_2 })
                .when(needs_you, |el| el.child(ui::dot(c.attention)))
                .when(current, |el| el.child(check))
                .children(key.map(ui::key_hint))
                .on_click(cx.listener(move |browser, _, window, cx| {
                    if !browser.workspace_menu_is_current(&ticket) {
                        return;
                    }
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
        let Some(space) = model.workspace() else {
            return menu;
        };
        let blocked = if !space.tabs.is_empty() {
            Some("Only empty workspaces")
        } else if model.workspaces.len() == 1 {
            Some("The last workspace stays")
        } else {
            None
        };
        let delete_ticket = ticket.clone();
        let rename_ticket = ticket.clone();
        let icon_ticket = ticket.clone();
        let new_ticket = ticket.clone();
        let profile_ticket = ticket.clone();
        let expected = space.id.clone();
        let origin = self.selected_navigation_origin();
        let rename_origin = origin.clone();
        let icon_origin = origin.clone();
        let profile_origin = origin.clone();
        // A workspace without a profile, or whose profile does not answer,
        // can be given one while Agent Interface Core is there. A service that
        // moved leaves the binding as it was: it is found again by choosing
        // the same profile.
        let silent = || {
            let agents = self.active_agents();
            agents.is_some_and(|agents| agents.not_answering())
        };
        let profile = (!matches!(self.profile_client, Some(Err(_))))
            .then(|| match space.profile_id {
                None => Some("Choose profile…"),
                Some(_) if self.profile_going(cx).is_some() => None,
                Some(_) => {
                    (self.profile_failure().is_some() || silent()).then_some("Change profile…")
                }
            })
            .flatten();
        let mark = |name: &str, color| Some(ui::icon(name, t.size.icon, color));
        let delete = ui::menu_item_if(
            blocked.is_none(),
            "delete-workspace",
            mark(
                "x",
                if blocked.is_some() {
                    c.faint
                } else {
                    c.attention_text
                },
            ),
            "Delete",
            None,
        );
        let delete = match blocked {
            Some(reason) => delete
                .text_color(c.faint)
                .child(ui::text(div().text_color(c.muted), &t.text.meta).child(reason)),
            None => delete.text_color(c.attention_text).on_click(cx.listener(
                move |browser, _, window, cx| {
                    if !browser.workspace_menu_is_current(&delete_ticket) {
                        return;
                    }
                    browser.close_menus();
                    browser.delete_workspace(&expected, origin.as_ref(), window, cx);
                },
            )),
        };
        menu.child(ui::menu_heading("THIS WORKSPACE"))
            .child(
                ui::menu_item(
                    "rename-workspace",
                    mark("pencil", c.muted),
                    "Rename",
                    Some(shortcuts::label(Command::RenameWorkspace)),
                )
                .on_click(cx.listener(move |browser, _, window, cx| {
                    if !browser.workspace_menu_is_current(&rename_ticket) {
                        return;
                    }
                    browser.close_menus();
                    browser.begin_name_from(false, rename_origin.as_ref(), window, cx)
                })),
            )
            .child(
                ui::menu_item(
                    "choose-icon",
                    mark("sparkles", c.muted),
                    "Choose icon…",
                    None,
                )
                .on_click(cx.listener(move |browser, _, _, cx| {
                    if !browser.workspace_menu_is_current(&icon_ticket) {
                        return;
                    }
                    if !browser.selected_origin_is_current(icon_origin.as_ref()) {
                        return;
                    }
                    browser.workspace_menu = false;
                    browser.icon_picker = true;
                    browser.icon_ticket = std::rc::Rc::new(());
                    cx.notify();
                })),
            )
            .when_some(profile, |menu, label| {
                menu.child(
                    ui::menu_item("change-profile", mark("users", c.muted), label, None)
                        .debug_selector(|| "change-profile".into())
                        .on_click(cx.listener(move |browser, _, _, cx| {
                            if !browser.workspace_menu_is_current(&profile_ticket) {
                                return;
                            }
                            browser.request_profile_change(profile_origin.as_ref(), cx)
                        })),
                )
            })
            .child(delete)
            .child(ui::menu_rule())
            .child(
                ui::menu_item(
                    "new-workspace",
                    mark("plus", c.muted),
                    "New workspace",
                    Some(shortcuts::label(Command::NewWorkspace)),
                )
                .on_click(cx.listener(move |browser, _, window, cx| {
                    if !browser.workspace_menu_is_current(&new_ticket) {
                        return;
                    }
                    browser.close_menus();
                    browser.begin_workspace(window, cx)
                })),
            )
    }

    /// A grid of icons for the current workspace, and the plain number.
    pub(super) fn icon_picker(&self, cx: &mut Context<Self>) -> Div {
        let ticket = self.icon_ticket.clone();
        let origin = self.selected_navigation_origin();
        let (t, c) = (tokens(), colors());
        let current = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .and_then(|space| icons::workspace(space.symbol.as_deref(), space.icon.as_deref()));
        let columns = 8.0;
        let mut grid = div()
            .flex()
            .flex_wrap()
            .gap(px(t.space.s2))
            .w(px(columns * (t.size.slot + t.space.s2) + t.space.s12))
            .px(px(t.space.s6))
            .pt(px(t.space.s4))
            .pb(px(t.space.s6));
        for name in icons::WORKSPACE {
            let ticket = ticket.clone();
            let origin = origin.clone();
            let chosen = current == Some(*name);
            grid = grid.child(
                div()
                    .id(SharedString::from(format!("icon-{name}")))
                    .size(px(t.size.slot))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(t.radius.row))
                    .cursor_pointer()
                    .when(chosen, |el| el.bg(c.accent_soft))
                    .when(!chosen, |el| el.hover(|el| el.bg(ui::wash(true))))
                    .child(ui::icon(
                        name,
                        t.size.icon_large,
                        if chosen { c.accent_text } else { c.text_2 },
                    ))
                    .on_click(cx.listener(move |browser, _, _, cx| {
                        browser.set_symbol(&ticket, origin.as_ref(), Some(name), cx)
                    })),
            );
        }
        let number = ui::text(
            div().text_color(c.muted).font_family(t.font.mono.clone()),
            &t.text.key,
        )
        .child("1");
        ui::menu()
            .child(ui::menu_heading("CHOOSE ICON"))
            .child(grid)
            .child(ui::menu_rule())
            .child(
                ui::menu_item(
                    "icon-number",
                    Some(ui::icon("hash", t.size.icon, c.muted)),
                    "Show number instead",
                    None,
                )
                .child(number)
                .on_click(cx.listener(move |browser, _, _, cx| {
                    browser.set_symbol(&ticket, origin.as_ref(), None, cx)
                })),
            )
    }
}

/// A menu item named by the owner, as a workspace: a [`ui::menu_item`]
/// whose name is cut at `popover_min_width` rather than widening the menu.
fn named_item(
    id: SharedString,
    mark: Option<gpui::Svg>,
    name: impl Into<SharedString>,
) -> gpui::Stateful<Div> {
    let t = tokens();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(t.space.s10))
        .h(px(t.size.menu_row))
        .px(px(t.space.s8))
        .rounded(px(t.radius.menu_item))
        .cursor_pointer()
        .hover(|el| el.bg(ui::wash(true)))
        .child(
            div()
                .w(px(t.size.icon_large))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .children(mark.map(|mark| mark.size(px(t.size.menu_icon)))),
        )
        .child(
            div().flex_1().min_w_0().overflow_hidden().child(
                div()
                    .max_w(px(t.size.popover_min_width))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(name.into()),
            ),
        )
}
