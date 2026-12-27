//! The navigation panel collapsed to a rail as wide as the window controls:
//! the workspace tile, tab numbers, the agents at work, Connections and the
//! workspace switcher, in one column.

use std::collections::HashMap;

use gpui::{AnyElement, Context, SharedString, Window, div, prelude::*, px};

use super::super::{
    Browser, components as ui,
    design::{colors, tokens},
};
use super::{AgentState, tab_needs_you_in};
use crate::desktop::components::Scrolling as _;

/// A rail button: a tab's number, an agent or Connections.
fn rail_button(id: impl Into<SharedString>, selected: bool) -> gpui::Stateful<gpui::Div> {
    let t = tokens();
    div()
        .id(id.into())
        .relative()
        .flex_shrink_0()
        .w(px(t.size.rail - t.space.s12 * 2.0))
        .h(px(t.size.row))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.radius.row))
        .cursor_pointer()
        .when(selected, |el| el.bg(ui::wash(true)))
        .when(!selected, |el| el.hover(|el| el.bg(ui::wash(false))))
}

fn tip(label: impl Into<SharedString>) -> impl Fn(&mut Window, &mut gpui::App) -> gpui::AnyView {
    let label = label.into();
    move |_, cx| {
        let label = label.clone();
        cx.new(|_| ui::Tip::new(label)).into()
    }
}

impl Browser {
    pub(super) fn rail(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let width = self.sidebar_width(window);
        let origin = self.selected_navigation_origin();
        let name = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .map_or("Workspaces".to_owned(), |space| space.name.clone());
        let tile = self
            .workspace_tile()
            .id("rail-workspace")
            .mt(px(t.space.s8))
            .mb(px(t.space.s6))
            .cursor_pointer()
            .tooltip(tip(name))
            .on_click(
                cx.listener(move |browser, event: &gpui::ClickEvent, window, cx| {
                    if !browser.selected_origin_is_current(origin.as_ref()) {
                        return;
                    }
                    if browser.workspace_menu {
                        browser.close_menus();
                    } else {
                        browser.open_workspace_menu(event.position(), window, cx);
                    }
                    cx.notify();
                }),
            );
        let expand = ui::nav_icon_button("expand-navigation", "panel-left-open", false)
            .mb(px(t.space.s8))
            .tooltip(tip("Expand navigation"))
            .on_click(cx.listener(|browser, _, _, cx| browser.toggle_sidebar(cx)));
        // Flush with the window's top, as the panel is, so the window
        // controls sit in the same row either way.
        self.panel_card(width, window)
            .ml(px(t.size.window_inset))
            .mb(px(t.size.window_inset))
            .items_center()
            .child(tile)
            .child(expand)
            .child(self.rail_tabs(cx))
            .children(self.rail_agents(cx))
            .children(self.rail_connections(cx))
            .child(self.switcher(width, true, cx))
            .into_any_element()
    }

    /// The current workspace's tabs by number, a pin where the pinned ones
    /// end, and a new tab.
    fn rail_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let creation = self.creation_target();
        let (t, c) = (tokens(), colors());
        let mut list = div()
            .id("rail-tabs")
            // Grows into spare room and, when the rail is short, shrinks by
            // its size alongside the agents and the switcher, so none of
            // them takes all the height.
            .flex_grow_1()
            .min_h(px(t.size.row))
            .flex()
            .flex_col()
            .items_center()
            .w_full()
            .scrolls_y()
            .track_scroll(&self.tabs_scroll);
        if let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        {
            let origin = self.navigation_origin(&space.id);
            let attention = self.workspace_attention_context(space);
            let pinned_count = space.tabs.iter().take_while(|tab| tab.pinned).count();
            // Where the pinned tabs end there is always a child, a pin or
            // nothing, which `tab_row` counts to find a tab's row.
            let pin = || {
                div().when(pinned_count > 0, |el| {
                    el.my(px(t.space.s4))
                        .child(ui::icon("pin", t.size.icon - t.space.s4, c.faint))
                })
            };
            for (index, tab) in space.tabs.iter().enumerate() {
                if index == pinned_count {
                    list = list.child(pin());
                }
                let selected = space.selected == tab.id;
                let needs_you = attention
                    .as_ref()
                    .is_some_and(|(states, socket)| tab_needs_you_in(tab, states, socket));
                let (id, menu_id) = (tab.id.clone(), tab.id.clone());
                let (origin, menu_origin) = (origin.clone(), origin.clone());
                list = list.child(
                    ui::text(
                        rail_button(format!("rail-tab-{}", tab.id), selected)
                            .when(index > 0, |el| el.mt(px(t.space.s2)))
                            .font_family(t.font.mono.clone())
                            .text_color(if selected { c.accent_text } else { c.muted }),
                        &t.text.key,
                    )
                    .child((index + 1).to_string())
                    .when(needs_you, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top(px(t.space.s4))
                                .right(px(t.space.s4))
                                .child(ui::dot(c.attention)),
                        )
                    })
                    .tooltip(tip(tab.name.clone()))
                    .on_mouse_down(
                        gpui::MouseButton::Right,
                        cx.listener(move |browser, event: &gpui::MouseDownEvent, window, cx| {
                            browser.open_tab_menu(
                                menu_origin.as_ref(),
                                &menu_id,
                                event.position,
                                window,
                                cx,
                            )
                        }),
                    )
                    .on_click(cx.listener(move |browser, _, window, cx| {
                        if !origin
                            .as_ref()
                            .is_some_and(|origin| browser.select_navigation(origin, &id, None))
                        {
                            return;
                        }
                        browser.focus_selected(window, cx);
                        cx.notify();
                    })),
                );
            }
            if pinned_count == space.tabs.len() {
                list = list.child(pin());
            }
        }
        list.child(
            ui::nav_icon_button("rail-new-tab", "plus", false)
                .mt(px(t.space.s6))
                .tooltip(tip("New tab"))
                .on_click(cx.listener(move |browser, _, window, cx| {
                    browser.begin_draft(None, creation.as_ref(), window, cx)
                })),
        )
        .into_any_element()
    }

    /// The agents that need the person, by their own state or with a browser
    /// they hold, or are at work, then how many others there are, while the
    /// panel shows agents.
    fn rail_agents(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let show = self
            .layout
            .as_ref()
            .is_some_and(|layout| layout.model().show_agents);
        let agents = self.active_agents().filter(|_| show)?;
        let (t, c) = (tokens(), colors());
        let states = self.agent_states()?;
        // The browser each asks with. One of them can be offline, or not in
        // the roster yet, which is read apart; it is then none of `states`.
        let asking: HashMap<&str, &str> = self
            .asking_browsers(cx)
            .map(|held| (held.agent.as_str(), held.name.as_str()))
            .collect();
        let (mut shown, others): (Vec<_>, Vec<_>) = states
            .iter()
            .filter(|(name, _)| !asking.contains_key(name.as_str()))
            .map(|(name, state)| (name.clone(), *state, name.clone()))
            .partition(|(name, state, _)| {
                !agents.get(name).stale && (state.needs_you() || state.working())
            });
        let others = others.len();
        shown.extend(asking.into_iter().map(|(name, browser)| {
            let tip = format!("{name} asks you to take over {browser}");
            (name.to_owned(), AgentState::NeedsYou, tip)
        }));
        shown.sort_by(|a, b| b.1.needs_you().cmp(&a.1.needs_you()).then(a.0.cmp(&b.0)));
        let mut group = div()
            .id("rail-agents")
            .map(|group| {
                if shown.is_empty() {
                    group.flex_shrink_0()
                } else {
                    group.min_h(px(t.size.row + t.space.s4 + t.space.s8))
                }
            })
            .w_full()
            .scrolls_y()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(t.size.hairline))
            .pt(px(t.space.s4))
            .pb(px(t.space.s8));
        for (name, state, says) in shown {
            let target = self.agent_target(&name);
            // No session of it is known to go to.
            let unlisted = !states.contains_key(&name);
            group = group.child(
                rail_button(format!("rail-agent-{name}"), false)
                    .debug_selector(|| format!("rail-{name}-{}", state.word()))
                    .child(ui::agent_symbol(state))
                    .tooltip(tip(says))
                    .on_click(
                        cx.listener(move |browser, event: &gpui::ClickEvent, window, cx| {
                            if unlisted {
                                let shown = target.as_ref();
                                let shown = shown.and_then(|target| target.registration.clone());
                                browser.open_agent_menu(&name, shown, event.position(), window, cx);
                            } else if let Some(target) = &target {
                                browser.go_to_agent_target(target, window, cx);
                            }
                        }),
                    ),
            );
        }
        if others > 0 {
            group = group.child(
                ui::text(div().pt(px(t.space.s2)).text_color(c.muted), &t.text.meta)
                    .debug_selector(|| format!("rail-others-{others}"))
                    .child(format!("+{others}")),
            );
        }
        Some(group.into_any_element())
    }

    /// Connections, for a workspace bound to a profile.
    fn rail_connections(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.connections_workspace()
            .filter(|_| self.shows_connections())?;
        let t = tokens();
        let target = self.creation_target();
        Some(
            div()
                .flex_shrink_0()
                .pb(px(t.space.s8))
                .child(
                    rail_button("rail-connections", false)
                        .child(ui::icon("link-2", t.size.icon, colors().muted))
                        .tooltip(tip("Connections"))
                        .on_click(cx.listener(
                            move |browser, event: &gpui::ClickEvent, window, cx| {
                                if !browser.saving
                                    && !browser.save_failed
                                    && target
                                        .as_ref()
                                        .is_some_and(|t| browser.creation_is_current(t))
                                {
                                    let new_tab = event.modifiers().alt;
                                    browser.open_connections(
                                        target.as_ref(),
                                        None,
                                        new_tab,
                                        window,
                                        cx,
                                    );
                                }
                            },
                        )),
                )
                .into_any_element(),
        )
    }
}
