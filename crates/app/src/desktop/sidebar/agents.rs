//! Agents section of the navigation panel.

use crate::desktop::components::Scrolling as _;
use std::rc::Rc;

use gpui::{
    AnyElement, Context, Div, ListAlignment, ListState, SharedString, Stateful, Window, div,
    prelude::*, px,
};

use super::super::{
    Browser, agent_groups, components as ui,
    creation_origin::Target as CreationTarget,
    design::{colors, tokens},
    notes::NoteDrag,
    own_browsers::{BrowserRoute, OwnKind},
    quick::Quick,
};
use super::{LabelFit, section_toggle, sections::summary_line};
use agent_interface_roster::swarm_integration::Stage;
use ui::AgentState;

/// The agents in sight before the list scrolls.
const TEAM_MOST: usize = 7;

fn row_agent_name(row: &agent_groups::Row) -> Option<&str> {
    match row {
        agent_groups::Row::Agent { name, .. } | agent_groups::Row::Member { name, .. } => {
            Some(name.as_str())
        }
        _ => None,
    }
}

/// What the list says while nobody is active and `count` agents are offline. In a
/// narrow panel the words give way to the number.
fn offline_line(count: usize) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let words = div()
        .min_w_0()
        .overflow_hidden()
        .text_ellipsis()
        .child("No active agents");
    let number = div()
        .debug_selector(|| format!("agents-offline-{count}"))
        .flex_shrink_0()
        .child(format!(", {count} offline"));
    ui::text(ui::nav_row("agents-offline", false), &t.text.body)
        .debug_selector(|| "agents-offline".into())
        .text_color(c.muted)
        .child(div().flex().min_w_0().child(words).child(number))
}

/// A note drag can take two lines without moving the rows under the pointer.
pub(super) fn note_heading(collapsed: bool) -> Stateful<Div> {
    section_toggle("DROP ON AN AGENT", collapsed, LabelFit::Wrap).text_color(colors().accent_text)
}

impl Browser {
    /// Agents from Agent Interface Core, at the foot of the tabs' column,
    /// with their whole height, seven rows before the list scrolls, and the
    /// least they keep in a short panel, a row.
    pub(super) fn agents_block(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<super::Part> {
        let show = self
            .layout
            .as_ref()
            .is_some_and(|layout| layout.model().show_agents);
        if self.active_agents().is_none() || !show {
            return None;
        }
        let (t, c) = (tokens(), colors());
        let entries = self.listed_agents(cx);
        let observed = self.active_agents().is_some_and(|roster| roster.observed());
        let not_answering = self
            .active_agents()
            .is_some_and(|roster| roster.not_answering());
        let heading = if self.note_dragging(cx) {
            note_heading(self.agents_collapsed)
        } else {
            let (summary, color, needs_you) = self.agents_summary(entries.as_deref(), cx);
            let words = div()
                .debug_selector(|| format!("agents-{summary}"))
                .text_color(color)
                .child(summary);
            // Only the count of agents needing you takes priority over AGENTS.
            let (fit, summary) = if needs_you {
                (
                    LabelFit::Truncate,
                    ui::text(words.flex_shrink_0(), &t.text.meta),
                )
            } else {
                (LabelFit::Whole, summary_line([words]))
            };
            section_toggle("AGENTS", self.agents_collapsed, fit).child(summary)
        }
        .on_click(cx.listener(|browser, _, _, cx| {
            browser.agents_collapsed = !browser.agents_collapsed;
            cx.notify();
        }));
        if self.agents_collapsed {
            return Some((heading.into_any_element(), t.space.s28, t.space.s28));
        }
        let quiet = || {
            ui::text(
                div()
                    .min_h(px(t.size.row))
                    .px(px(t.space.s10))
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .text_color(c.muted),
                &t.text.body,
            )
        };
        let mut rows = div()
            .id("agents")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(px(t.size.hairline))
            // The right edge takes in the board's 4px scrollbar gutter.
            .px(px(t.space.s8))
            .scrolls_y()
            .track_scroll(&self.agents_scroll)
            .on_scroll_wheel(cx.listener(|browser, _, _, cx| browser.close_peek(cx)));
        let mut virtual_rows: Option<AnyElement> = None;
        // How many rows the list holds, a quiet line counting as one.
        let mut count = 1;
        let mut notice_height = 0.0;
        self.agents_list_virtual = false;
        match &entries {
            None if observed => {
                let label = if not_answering {
                    let read = self.active_agents().and_then(|agents| agents.observed_at());
                    super::super::agent_status::not_answering(read)
                } else {
                    "Agent Interface Core unavailable".into()
                };
                let line = match self.service_notice(cx) {
                    Some(notice) => notice.line().px(px(t.space.s10)),
                    None => quiet()
                        .child(ui::icon("unplug", t.size.icon, c.muted))
                        .child(div().flex_1().min_w_0().child(label)),
                };
                let (notice, height) = self.measured_notice(line, cx);
                notice_height = height;
                rows = rows.child(notice);
            }
            None => rows = rows.child(quiet().child("Loading agents…")),
            Some(entries) => {
                let swarms = self
                    .active_agents()
                    .map(|agents| agents.swarms())
                    .unwrap_or_default();
                let local_machine = self
                    .active_agents()
                    .and_then(|agents| agents.local_machine_id());
                let (machines, machines_read) = self
                    .active_agents()
                    .map(|agents| agents.machines())
                    .unwrap_or_default();
                let machine_index = agent_groups::MachineIndex::new(&machines);
                // Each local agent's browser, a session named as it is.
                let browsers = crate::agent_browser::by_agent(
                    &self.agent_browsers,
                    entries
                        .iter()
                        .map(|(name, _)| name.as_str())
                        .filter(|name| {
                            self.agent_target(name)
                                .is_some_and(|target| target.remote_profile.is_none())
                        }),
                );
                // Read once for every agent's browser rows.
                let records = self.browser_records();
                let held = self.held_browsers(cx).to_vec();
                let tree = agent_groups::tree(
                    entries,
                    &swarms,
                    |name| agent_groups::Started {
                        reviews: self
                            .active_agents()
                            .and_then(|agents| agents.activity(name))
                            .map(|activity| activity.reviews.clone())
                            .unwrap_or_default(),
                        browsers: OwnKind::ALL
                            .into_iter()
                            .flat_map(|kind| match records.route(kind, name) {
                                // A browser on record is shown as the service
                                // records it, and only from its own machine.
                                Some(BrowserRoute::Recorded) => records
                                    .link(kind, name)
                                    .filter(|link| link.open && self.own_browser_here(name))
                                    .map(|link| self.own_browser_rows(kind, name, link, cx))
                                    .unwrap_or_default(),
                                Some(BrowserRoute::Session) => browsers
                                    .get(name)
                                    .map(|session| agent_groups::OwnRow {
                                        kind,
                                        label: self.agent_browser_host(session, cx),
                                        page: None,
                                    })
                                    .into_iter()
                                    .collect(),
                                None => Vec::new(),
                            })
                            .collect(),
                        held: held
                            .iter()
                            .filter(|held| held.agent == name)
                            .flat_map(|held| self.held_browser_rows(held))
                            .collect(),
                    },
                    |name| {
                        let machine = self.active_agents()?.machine(name);
                        machine_index.tag(local_machine.as_deref(), machines_read, machine.as_ref())
                    },
                    &entries
                        .iter()
                        .map(|(name, _)| name)
                        .filter(|name| !self.folded_agents.contains(*name))
                        .cloned()
                        .collect(),
                    &self.collapsed_swarms,
                );
                self.listed_browsers(&tree, &records, cx);
                count = tree.len().max(1);
                if tree.is_empty() {
                    let line = match self.offline_count() {
                        0 => quiet().child("No active agents").into_any_element(),
                        offline => offline_line(offline)
                            .on_click(cx.listener(|browser, _, window, cx| {
                                browser.open_quick(Quick::Team, window, cx);
                            }))
                            .into_any_element(),
                    };
                    rows = rows.child(line);
                } else {
                    if tree.len() > TEAM_MOST {
                        let list_state = match self.agents_list.as_ref() {
                            Some(state) => {
                                let old_len = state.item_count();
                                let new_len = tree.len();
                                if old_len < new_len {
                                    state.splice(old_len..old_len, new_len - old_len);
                                } else if old_len > new_len {
                                    state.splice(new_len..old_len, 0);
                                }
                                state.clone()
                            }
                            None => {
                                let state = ListState::new(
                                    tree.len(),
                                    ListAlignment::Top,
                                    px(t.size.row * 4.0),
                                )
                                .with_uniform_item_height(px(t.size.row + t.size.hairline));
                                self.agents_list = Some(state.clone());
                                state
                            }
                        };
                        self.agents_list_virtual = true;
                        let tree = Rc::new(tree);
                        let creation = self.creation_target();
                        let browser_entity = cx.entity();
                        let row_count = tree.len();
                        let scroll_browser = browser_entity.downgrade();
                        list_state.set_scroll_handler(move |_event, _window, cx| {
                            let _ = scroll_browser.update(cx, |browser, cx| {
                                browser.clear_note_agent(cx);
                                browser.close_peek(cx);
                            });
                        });
                        let drag_tree = Rc::clone(&tree);
                        let drag_list = list_state.clone();
                        let thumb_list = list_state.clone();
                        let list = gpui::list(list_state, move |ix, window, cx| {
                            let tree = Rc::clone(&tree);
                            let creation = creation.clone();
                            browser_entity.update(cx, |browser, cx| {
                                let Some(row) = tree.get(ix) else {
                                    return div().into_any_element();
                                };
                                let rendered = browser.render_agent_tree_row(
                                    row,
                                    creation.as_ref(),
                                    window,
                                    cx,
                                );
                                if ix + 1 < row_count {
                                    div()
                                        .pb(px(tokens().size.hairline))
                                        .child(rendered)
                                        .into_any_element()
                                } else {
                                    rendered
                                }
                            })
                        })
                        .size_full();
                        virtual_rows = Some(
                            div()
                                .id("agents")
                                .flex_1()
                                .min_h_0()
                                .px(px(t.space.s8))
                                .on_drag_move(cx.listener(
                                    move |browser, event: &gpui::DragMoveEvent<NoteDrag>, _, cx| {
                                        if event.drag(cx).browser != cx.entity_id() {
                                            return;
                                        }
                                        let Some(target) = browser.note_over_agent() else {
                                            return;
                                        };
                                        let at = event.event.position;
                                        let viewport = drag_list.viewport_bounds();
                                        let still_over = viewport.contains(&at)
                                            && drag_tree.iter().enumerate().any(|(ix, row)| {
                                                row_agent_name(row) == Some(target)
                                                    && drag_list
                                                        .bounds_for_item(ix)
                                                        .is_some_and(|bounds| bounds.contains(&at))
                                            });
                                        if !still_over {
                                            browser.clear_note_agent(cx);
                                        }
                                    },
                                ))
                                .relative()
                                .child(list)
                                .child(ui::list_thumb(thumb_list))
                                .into_any_element(),
                        );
                    } else {
                        let creation = self.creation_target();
                        for row in &tree {
                            rows = rows.child(self.render_agent_tree_row(
                                row,
                                creation.as_ref(),
                                window,
                                cx,
                            ));
                        }
                    }
                }
            }
        }
        let body = virtual_rows.unwrap_or_else(|| rows.into_any_element());
        // While Core does not answer, the list says that alone.
        let said = entries.and_then(|_| self.active_agents()?.tmux_mismatch());
        let (said, tall) = said.map(|said| self.tmux_line(said, cx)).unzip();
        let scale = window.scale_factor();
        let head = t.space.s28 + tall.unwrap_or_default();
        let height = |rows| head + super::rows_height(rows, scale).max(notice_height);
        Some((
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(heading)
                .children(said)
                .child(body)
                .into_any_element(),
            height(count.min(TEAM_MOST)),
            height(1),
        ))
    }

    pub(in crate::desktop) fn agents_viewport_bounds(&self) -> gpui::Bounds<gpui::Pixels> {
        if self.agents_list_virtual {
            self.agents_list
                .as_ref()
                .map_or_else(Default::default, ListState::viewport_bounds)
        } else {
            self.agents_scroll.bounds()
        }
    }

    fn render_agent_tree_row(
        &self,
        row: &agent_groups::Row,
        creation: Option<&CreationTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (t, c) = (tokens(), colors());
        // A fold's target, a little smaller than an icon button, and
        // nearer the row's end than its text.
        let fold_target = t.size.icon_button - t.space.s2;
        // An agent row; `swarm` marks a member under its swarm, shown by `label`.
        // The home's `state` places and dims it; its mark is what is known of it.
        #[allow(clippy::too_many_arguments)]
        let agent = |browser: &Self,
                     window: &mut Window,
                     cx: &mut Context<Self>,
                     name: &str,
                     label: &str,
                     state: AgentState,
                     swarm: Option<&str>,
                     machine: Option<&agent_groups::MachineHeader>,
                     counts: agent_groups::Counts,
                     chevron: Option<AnyElement>| {
            let target = browser.agent_target(name);
            let status = browser.active_agents().map(|agents| agents.known(name));
            let stale = status.as_ref().is_some_and(|status| status.stale);
            let runs = status.as_ref().and_then(|status| status.sidebar_runs);
            let waiting = status.as_ref().and_then(|status| status.waiting_on_runs());
            let calm = matches!(
                state,
                AgentState::Idle | AgentState::Unknown | AgentState::Offline
            ) || stale;
            let id = match swarm {
                // Names never hold a slash, so these cannot collide.
                Some(swarm) => format!("agent-{swarm}/{name}"),
                None => format!("agent-{name}"),
            };
            // Whether the pointer is on the row, kept while the row is drawn.
            let over = window.use_keyed_state(
                SharedString::from(format!("agent-over-{id}")),
                cx,
                |_, _| false,
            );
            let menu_name = name.to_owned();
            let options_name = name.to_owned();
            let shown = target
                .as_ref()
                .and_then(|target| target.registration.clone());
            let (menu_shown, click_shown) = (shown.clone(), shown.clone());
            let click_name = name.to_owned();
            let (note_over, note_to) = (name.to_owned(), name.to_owned());
            let note_through = browser.quick_connection();
            let here = cx.entity_id();
            let peek_name = name.to_owned();
            let tag = machine.map(|machine| {
                // Whole, and when it was last seen, however little shows.
                let tip = format!("{} · {}", machine.name, machine.presence.label());
                let tip = SharedString::from(tip);
                div()
                    .id(SharedString::from(format!("machine-{id}")))
                    .debug_selector(|| format!("machine-{id}"))
                    .flex()
                    .min_w_0()
                    .pl(px(t.space.s10))
                    .child(ui::machine_tag(&machine.name, machine.presence.attention()))
                    .tooltip(move |_, cx| {
                        let tip = tip.clone();
                        cx.new(|_| ui::Tip::new(tip)).into()
                    })
            });
            // The name takes what its machine leaves, and never less than two
            // fifths of the place, or all it needs when that is less: `w` caps
            // its least width, its words. Only past that does the machine
            // shorten. Not `overflow_hidden`, which would allow it no width.
            let named = div()
                .flex_auto()
                .min_w_0()
                .h(px(t.size.row))
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .w(gpui::relative(0.4))
                        .text_ellipsis()
                        .text_color(if calm { c.muted } else { c.text })
                        .child(label.to_owned()),
                )
                .children(tag);
            // An agent waiting on its runs says so in place of their counts.
            let waits = waiting.map(|count| {
                ui::text(
                    div()
                        .flex_shrink_0()
                        .pl(px(t.space.s10))
                        .whitespace_nowrap()
                        .text_color(c.accent_text),
                    &t.text.meta,
                )
                .child(if count == 1 {
                    "waiting on 1 run".to_owned()
                } else {
                    format!("waiting on {count} runs")
                })
            });
            // The row's options take their room from the line, only while the
            // pointer is on the row, so they lie over nothing. They stand
            // nearer their neighbours than the row's gap. Otherwise they are
            // out of sight, not gone, which would end a press on them that
            // leaves the row and comes back.
            let nearer = px(t.space.s4 - t.space.s10);
            let pointed = *over.read(cx);
            let options = ui::nav_icon_button(
                SharedString::from(format!("agent-options-{id}")),
                "ellipsis",
                false,
            )
            .debug_selector(|| format!("agent-options-{id}"))
            .ml(nearer)
            .when(chevron.is_some(), |button| button.mr(nearer))
            .when(!pointed, |button| button.absolute().invisible())
            .on_click(cx.listener(
                move |browser, event: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    browser.open_agent_menu(
                        &options_name,
                        shown.clone(),
                        event.position(),
                        window,
                        cx,
                    );
                },
            ));
            // An element of its own under the row's content: the row takes
            // clicks, and would say the pointer left when it moves in a press.
            // It goes with what it tells, which starts anew when the list
            // changes between its short and its long way of drawing.
            let pointer = div()
                .id(("agent-hover", over.entity_id()))
                .absolute()
                .inset_0()
                .on_hover(move |now, _, cx| {
                    over.update(cx, |over, cx| {
                        *over = *now;
                        cx.notify();
                    });
                });
            let known = status.as_ref().map_or(state, |status| status.state);
            let shown = ui::shown_state(known, stale);
            let symbol = if waiting.is_some() {
                ui::waiting_symbol()
            } else {
                ui::agent_symbol(shown)
            };
            let symbol = symbol
                .id(SharedString::from(format!("agent-state-{id}")))
                .debug_selector(|| format!("agent-state-{id}-{}", shown.word()))
                .when_some(runs, |symbol, counts| {
                    symbol.tooltip(move |_, cx| {
                        let label = format!("{} running, {} queued", counts.running, counts.queued);
                        cx.new(|_| ui::Tip::new(label)).into()
                    })
                });
            ui::nav_row(SharedString::from(id.clone()), false)
                .debug_selector(|| id.clone())
                .relative()
                // Its plan, and why its deliveries are held, beside the list.
                .on_hover(cx.listener(move |browser, over: &bool, window, cx| {
                    let at = browser.peek_beside_list(window);
                    browser.peek_agent(&peek_name, *over, at, cx);
                }))
                .when(stale || state == AgentState::Offline, |row| {
                    row.opacity(0.75)
                })
                .on_mouse_down(
                    gpui::MouseButton::Right,
                    cx.listener(move |browser, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        browser.open_agent_menu(
                            &menu_name,
                            menu_shown.clone(),
                            event.position,
                            window,
                            cx,
                        );
                    }),
                )
                .child(pointer)
                .child(symbol)
                // One line that wraps what does not fit onto a second, hidden
                // line: the counts go first, whole, the last before the others,
                // while the name and its machine still have all their room.
                .child(
                    div()
                        .debug_selector(|| format!("agent-line-{id}"))
                        .flex_1()
                        .min_w_0()
                        .h(px(t.size.row))
                        .overflow_hidden()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .child(named)
                        .children(waits)
                        .children(ui::glance_items(
                            &counts,
                            runs.filter(|_| waiting.is_none()),
                        )),
                )
                // The counts can be out of sight; that one of its browsers is
                // asked for never is.
                .children(
                    counts.browsers_ask.then(|| {
                        super::needs_you_mark().debug_selector(|| format!("agent-asks-{id}"))
                    }),
                )
                .child(options)
                .children(chevron)
                // Only this window's pad's notes land here.
                .drag_over::<NoteDrag>(move |style, drag, _, _| {
                    if drag.browser == here {
                        style.bg(colors().accent_soft)
                    } else {
                        style
                    }
                })
                .on_drag_move(cx.listener(
                    move |browser, event: &gpui::DragMoveEvent<NoteDrag>, _, cx| {
                        // A row scrolled out of the list is not under it.
                        let at = event.event.position;
                        let over = event.drag(cx).browser == cx.entity_id()
                            && event.bounds.contains(&at)
                            && browser.agents_viewport_bounds().contains(&at);
                        browser.note_over(&note_over, over, at, cx);
                    },
                ))
                .on_drop(cx.listener(move |browser, dragged: &NoteDrag, _, cx| {
                    browser.send_note(dragged, &note_to, note_through.clone(), cx)
                }))
                .on_click(
                    cx.listener(move |browser, event: &gpui::ClickEvent, window, cx| {
                        if state == AgentState::Offline {
                            browser.open_agent_menu(
                                &click_name,
                                click_shown.clone(),
                                event.position(),
                                window,
                                cx,
                            );
                        } else if let Some(target) = &target {
                            browser.go_to_agent_target(target, window, cx);
                        }
                    }),
                )
        };
        // Only the chevron folds; a click elsewhere on its row still goes where
        // the row goes.
        let chevron = |id: String, open: bool| {
            ui::nav_icon_button(
                SharedString::from(id),
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                false,
            )
            .size(px(fold_target))
            .mr(px(t.space.s6 - t.space.s10))
        };
        let depth = row.depth();
        // A review's, browser's or swarm's symbol, and its label taking the room left.
        let (symbol, label) = ui::tree_line(row)
            .map(|(symbol, label)| {
                (
                    symbol,
                    label.flex_1().min_w_0().overflow_hidden().text_ellipsis(),
                )
            })
            .unzip();
        let line = match row {
            agent_groups::Row::Agent {
                name,
                state,
                machine,
                counts,
                children,
                expanded,
            } => {
                let toggled = name.clone();
                let fold = (*children).then(|| {
                    chevron(format!("agent-swarms/{name}"), *expanded)
                        .on_click(cx.listener(move |browser, _, _, cx| {
                            cx.stop_propagation();
                            if !browser.folded_agents.remove(&toggled) {
                                browser.folded_agents.insert(toggled.clone());
                            }
                            cx.notify();
                        }))
                        .into_any_element()
                });
                agent(
                    self,
                    window,
                    cx,
                    name,
                    name,
                    *state,
                    None,
                    machine.as_ref(),
                    *counts,
                    fold,
                )
                .into_any_element()
            }
            agent_groups::Row::Review {
                agent,
                swarm,
                index,
                review,
            } => {
                let view = review.view.clone();
                // A row that opens a view is its run's, so a press never
                // carries over to another run.
                let id = match &view {
                    Some(session) => {
                        format!("run-{}/{session}", swarm.as_deref().unwrap_or_default())
                    }
                    None => format!(
                        "review-{}/{agent}/{index}",
                        swarm.as_deref().unwrap_or_default()
                    ),
                };
                let row_el = ui::text(
                    div()
                        .id(SharedString::from(id.clone()))
                        .debug_selector(|| id)
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(t.space.s10))
                        .h(px(t.size.row))
                        .px(px(t.space.s10))
                        .overflow_hidden()
                        .whitespace_nowrap(),
                    &t.text.row,
                )
                .when(view.is_some(), |el| {
                    el.rounded(px(t.radius.row))
                        .cursor_pointer()
                        .hover(|el| el.bg(ui::wash(false)))
                })
                .children(symbol)
                .children(label)
                .children(review.effort.clone().map(|effort| {
                    ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta).child(effort)
                }));
                let reviewer = review.reviewer.clone();
                match view.zip(self.agent_target(agent)) {
                    Some((session, target)) => row_el
                        .on_click(cx.listener(move |browser, _, window, cx| {
                            browser.open_run_view(&target, &session, &reviewer, window, cx);
                        }))
                        .into_any_element(),
                    None => row_el.into_any_element(),
                }
            }
            agent_groups::Row::Browser {
                swarm,
                label: name,
                browser: agent_groups::BrowserOf::Held(id, _),
                elsewhere: Some(machine),
                handover,
                ..
            } => super::browser_rows::elsewhere_row(
                (id, swarm.as_deref()),
                symbol,
                name,
                machine,
                *handover,
            ),
            agent_groups::Row::Browser {
                agent,
                swarm,
                page,
                browser,
                handover,
                ..
            } => self.browser_row(
                (agent, swarm.as_deref()),
                page.as_deref(),
                (browser, *handover),
                (symbol, label),
                cx,
            ),
            agent_groups::Row::Swarm {
                initiator,
                name,
                members,
                listed,
                expanded,
            } => {
                let key = agent_groups::swarm_key(initiator, name);
                // With nobody listed under it there is nothing to count or fold;
                // the row still opens the swarm.
                let fold = (*listed > 0).then(|| {
                    chevron(format!("swarm-fold-{key}"), *expanded).on_click(cx.listener(
                        move |browser, _, _, cx| {
                            cx.stop_propagation();
                            if !browser.collapsed_swarms.remove(&key) {
                                browser.collapsed_swarms.insert(key.clone());
                            }
                            cx.notify();
                        },
                    ))
                });
                let stage = self
                    .active_agents()
                    .and_then(|agents| agents.swarm_label(name));
                let merging = self.active_agents().is_some_and(|agents| {
                    agents.swarms().iter().any(|swarm| {
                        swarm.name == *name
                            && swarm.initiator == *initiator
                            && swarm
                                .integration
                                .as_ref()
                                .is_some_and(|integration| integration.stage == Stage::Merging)
                    })
                });
                let row_el = ui::nav_row(
                    SharedString::from(format!("swarm-{initiator}/{name}")),
                    false,
                )
                .children(symbol);
                // One line, however it was started: its stage is its tip.
                let row_el = row_el.children(label).when_some(stage, |row_el, stage| {
                    row_el.tooltip(move |_, cx| {
                        cx.new(|_| ui::Tip::new(stage.clone()).max_width(360.0))
                            .into()
                    })
                });
                let creation = creation.cloned();
                let initiator = initiator.clone();
                let name = name.clone();
                let members = members.clone();
                // While it merges, a merge glyph before its count.
                row_el
                    .children((merging || *listed > 0).then(|| {
                        ui::text(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(t.space.s4))
                                .text_color(c.muted),
                            &t.text.status,
                        )
                        .children(
                            merging.then(|| ui::icon("git-merge", t.size.glance_icon, c.muted)),
                        )
                        .children((*listed > 0).then(|| listed.to_string()))
                    }))
                    .children(fold)
                    .on_click(cx.listener(move |browser, _, window, cx| {
                        browser.open_swarm_tab(
                            (&initiator, &name, &members),
                            creation.as_ref(),
                            window,
                            cx,
                        );
                    }))
                    .into_any_element()
            }
            agent_groups::Row::Member {
                swarm,
                name,
                short,
                state,
                machine,
            } => agent(
                self,
                window,
                cx,
                name,
                short,
                *state,
                Some(swarm.as_str()),
                machine.as_ref(),
                agent_groups::Counts::default(),
                None,
            )
            .into_any_element(),
        };
        // Each level in by a symbol and its gap, so a row's symbol sits under
        // the name of the row it is under; no lines join them.
        div()
            .flex_shrink_0()
            .pl(px(depth as f32 * (t.size.agent_symbol + t.space.s10)))
            .child(line)
            .into_any_element()
    }
}
