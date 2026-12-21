//! Agents section of the navigation panel.

use std::rc::Rc;

use gpui::{
    AnyElement, Context, ListAlignment, ListState, SharedString, Window, div, prelude::*, px,
};

use super::super::{
    Browser, agent_groups, components as ui,
    creation_origin::Target as CreationTarget,
    design::{colors, tokens},
    notes::NoteDrag,
};
use super::section_toggle;
use ui::AgentState;

fn row_agent_name(row: &agent_groups::Row) -> Option<&str> {
    match row {
        agent_groups::Row::Agent { name, .. } | agent_groups::Row::Member { name, .. } => {
            Some(name.as_str())
        }
        _ => None,
    }
}

impl Browser {
    /// Agents from Agent Interface Core, pinned above the switcher.
    pub(super) fn agents_block(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let show = self
            .layout
            .as_ref()
            .is_some_and(|layout| layout.model().show_agents);
        if self.active_agents().is_none() || !show {
            return None;
        }
        let (t, c) = (tokens(), colors());
        let entries = self.agent_states().map(|states| {
            let mut entries: Vec<_> = states
                .iter()
                .map(|(name, state)| (name.clone(), *state))
                .collect();
            if let Some(agents) = self.active_agents() {
                // An offline agent whose reviews go on keeps a row to carry
                // them; other runs have nothing to show under it.
                let active_count = entries.len();
                for name in agents.offline_with_reviews() {
                    if !states.contains_key(&name)
                        && entries[active_count..]
                            .iter()
                            .all(|(listed, _)| *listed != name)
                    {
                        entries.push((name, AgentState::Offline));
                    }
                }
                // Last, so a swarm whose listed members are only the agents
                // added above still keeps the agent that started it.
                let leads = agent_groups::offline_leads(&entries, &agents.swarms(), |name| {
                    agents.get(name).state
                });
                entries.extend(leads.into_iter().map(|name| (name, AgentState::Offline)));
            }
            entries
        });
        let observed = self.active_agents().is_some_and(|roster| roster.observed());
        let not_answering = self
            .active_agents()
            .is_some_and(|roster| roster.not_answering());
        let is_stale = |name: &str| {
            self.active_agents()
                .is_some_and(|agents| agents.get(name).stale)
        };
        let needing = entries.as_ref().map_or(0, |entries| {
            entries
                .iter()
                .filter(|(name, state)| !is_stale(name) && state.needs_you())
                .count()
        });
        let working = entries.as_ref().map_or(0, |entries| {
            entries
                .iter()
                .filter(|(name, state)| !is_stale(name) && state.working())
                .count()
        });
        let stale_count = entries.as_ref().map_or(0, |entries| {
            entries.iter().filter(|(name, _)| is_stale(name)).count()
        });
        let (summary, summary_color) = match &entries {
            None if observed && not_answering => ("not answering".to_owned(), c.attention_text),
            None if observed => ("unavailable".to_owned(), c.attention_text),
            None => (String::new(), c.muted),
            Some(_) if needing > 0 => (format!("{needing} need you"), c.attention_text),
            Some(_) if working > 0 => (format!("{working} active"), c.accent_text),
            Some(_) if stale_count > 0 => (format!("{stale_count} stale"), c.attention_text),
            Some(entries)
                if entries
                    .iter()
                    .any(|(_, state)| *state == AgentState::Unknown) =>
            {
                ("status unknown".to_owned(), c.muted)
            }
            // Quiet agents can still have work running in the background.
            Some(_) => (
                self.active_agents()
                    .and_then(|agents| agents.background())
                    .map_or_else(|| "all quiet".to_owned(), |runs| runs.to_string()),
                c.muted,
            ),
        };
        // A note held over the panel goes to the agent it is dropped on.
        let note = self.note_dragging(cx);
        let heading = section_toggle(
            if note { "DROP ON AN AGENT" } else { "AGENTS" },
            self.agents_collapsed,
        )
        .when(note, |heading| heading.text_color(c.accent_text))
        .child(ui::text(div().text_color(summary_color), &t.text.meta).child(summary))
        .on_click(cx.listener(|browser, _, _, cx| {
            browser.agents_collapsed = !browser.agents_collapsed;
            cx.notify();
        }));
        if self.agents_collapsed {
            return Some(heading.into_any_element());
        }
        let quiet = |label: SharedString, icon: Option<&'static str>| {
            ui::text(
                div()
                    .h(px(t.size.row))
                    .px(px(t.space.s10))
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .text_color(colors().muted),
                &tokens().text.body,
            )
            .children(icon.map(|name| ui::icon(name, tokens().size.icon, colors().muted)))
            .child(label)
        };
        let max_h =
            (window.viewport_size().height * 0.4).min(px(t.size.row * 9.0 + t.size.hairline * 8.0));
        let mut rows = div()
            .id("agents")
            .flex()
            .flex_col()
            .gap(px(t.size.hairline))
            .px(px(t.space.s8))
            .max_h(max_h)
            .overflow_y_scroll()
            .track_scroll(&self.agents_scroll)
            .on_scroll_wheel(cx.listener(|browser, _, _, cx| browser.close_peek(cx)));
        let mut virtual_rows: Option<AnyElement> = None;
        self.agents_list_virtual = false;
        match &entries {
            None if observed && not_answering => {
                let read = self.active_agents().and_then(|agents| agents.observed_at());
                rows = rows.child(quiet(
                    super::super::agent_status::not_answering(read).into(),
                    Some("unplug"),
                ))
            }
            None if observed => {
                rows = rows.child(quiet(
                    "Agent Interface Core unavailable".into(),
                    Some("unplug"),
                ))
            }
            None => rows = rows.child(quiet("Loading agents…".into(), None)),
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
                // Read once for every agent's Browser row.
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
                        browsers: match records.route(name) {
                            // A browser on record is shown as the service
                            // records it, and only from its own machine.
                            Some(super::super::browser_view::BrowserRoute::Clean) => records
                                .link(name)
                                .filter(|link| link.open && self.clean_browser_here(name))
                                .map(|link| self.clean_browser_rows(name, link, cx))
                                .unwrap_or_default(),
                            Some(super::super::browser_view::BrowserRoute::Session) => browsers
                                .get(name)
                                .map(|session| (self.agent_browser_host(session, cx), None))
                                .into_iter()
                                .collect(),
                            None => Vec::new(),
                        },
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
                    &self.expanded_agents,
                    &self.collapsed_swarms,
                );
                self.listed_browsers(&tree, &records, cx);
                if tree.is_empty() {
                    rows = rows.child(quiet("No active agents".into(), None));
                } else {
                    let stage_mask: Vec<bool> = tree
                        .iter()
                        .map(|row| match row {
                            agent_groups::Row::Swarm { name, .. } => self
                                .active_agents()
                                .and_then(|agents| agents.swarm_label(name))
                                .is_some(),
                            _ => false,
                        })
                        .collect();
                    let stage_count = stage_mask.iter().filter(|&&has| has).count();
                    let content_h = px(tree.len() as f32 * t.size.row
                        + tree.len().saturating_sub(1) as f32 * t.size.hairline
                        + stage_count as f32 * t.size.row);
                    if content_h > max_h {
                        let list_state = match self.agents_list.as_ref() {
                            Some(state) => {
                                let old_len = state.item_count();
                                let new_len = tree.len();
                                if old_len < new_len {
                                    state.splice(old_len..old_len, new_len - old_len);
                                } else if old_len > new_len {
                                    state.splice(new_len..old_len, 0);
                                }
                                if self.agents_list_stage_mask != stage_mask {
                                    state.remeasure();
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
                        self.agents_list_stage_mask = stage_mask;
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
                        let list = gpui::list(list_state, move |ix, _window, cx| {
                            let tree = Rc::clone(&tree);
                            let creation = creation.clone();
                            browser_entity.update(cx, |browser, cx| {
                                let Some(row) = tree.get(ix) else {
                                    return div().into_any_element();
                                };
                                let above = ix.checked_sub(1).map_or(0, |prev| tree[prev].depth());
                                let rendered = browser.render_agent_tree_row(
                                    row,
                                    above,
                                    creation.as_ref(),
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
                                .h(max_h)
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
                                .child(list)
                                .into_any_element(),
                        );
                    } else {
                        let creation = self.creation_target();
                        // The depth of the row above: a level's line goes on from it
                        // through the gap only while that row is at that level or deeper.
                        let mut above = 0;
                        for row in &tree {
                            let depth = row.depth();
                            rows = rows.child(self.render_agent_tree_row(
                                row,
                                above,
                                creation.as_ref(),
                                cx,
                            ));
                            above = depth;
                        }
                    }
                }
            }
        }
        let body = virtual_rows.unwrap_or_else(|| rows.into_any_element());
        Some(
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .pt(px(t.space.s4))
                .pb(px(t.space.s8))
                .child(heading)
                .child(body)
                .into_any_element(),
        )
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
        above: usize,
        creation: Option<&CreationTarget>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (t, c) = (tokens(), colors());
        // An agent row; `swarm` marks a member under its swarm, shown by `label`.
        #[allow(clippy::too_many_arguments)]
        let agent = |browser: &Self,
                     cx: &mut Context<Self>,
                     name: &str,
                     label: &str,
                     state: AgentState,
                     swarm: Option<&str>,
                     machine: Option<&agent_groups::MachineHeader>,
                     counts: agent_groups::Counts,
                     chevron: Option<AnyElement>| {
            let target = browser.agent_target(name);
            let status = browser.active_agents().map(|agents| agents.get(name));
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
            let group: SharedString = format!("agent-group-{id}").into();
            let menu_name = name.to_owned();
            let options_name = name.to_owned();
            let click_name = name.to_owned();
            let (note_over, note_to) = (name.to_owned(), name.to_owned());
            let note_through = browser.quick_connection();
            let here = cx.entity_id();
            let peek_name = name.to_owned();
            let tag = machine.map(|machine| {
                let offline = machine.presence.attention();
                // The full "last seen" text is the tag's tooltip.
                let tip = offline.then(|| SharedString::from(machine.presence.label()));
                div()
                    .id(SharedString::from(format!("machine-{id}")))
                    .flex()
                    .min_w_0()
                    .overflow_hidden()
                    .when(offline && runs.is_some(), |tag| {
                        tag.flex_shrink_0().max_w_full()
                    })
                    .child(ui::machine_tag(&machine.name, offline))
                    .when_some(tip, |tag, tip| {
                        tag.tooltip(move |_, cx| {
                            let tip = tip.clone();
                            cx.new(|_| ui::Tip::new(tip)).into()
                        })
                    })
            });
            // Beside the name, what gives way before it does; drawn only when
            // there is something to show. An agent waiting on its runs says so
            // in place of their counts.
            let glance = ui::glance_counts(&counts, runs.filter(|_| waiting.is_none()));
            let glance = match waiting {
                Some(count) => Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s6))
                        .child(
                            ui::text(
                                div().whitespace_nowrap().text_color(c.accent_text),
                                &t.text.meta,
                            )
                            .child(if count == 1 {
                                "waiting on 1 run".to_owned()
                            } else {
                                format!("waiting on {count} runs")
                            }),
                        )
                        .children(glance),
                ),
                None => glance,
            };
            // Its space from the name is inside it, so once the name has
            // squeezed it to nothing it costs the name nothing.
            let beside = (tag.is_some() || glance.is_some()).then(|| {
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(
                        div()
                            .min_w_0()
                            .pl(px(t.space.s10))
                            .flex()
                            .items_center()
                            .justify_end()
                            .children(tag)
                            .children(glance),
                    )
            });
            // On hover the row's options cover the end of what is left of the
            // chevron, so they reserve no width.
            let options_right = t.space.s10
                + if chevron.is_some() {
                    t.size.icon_button + t.space.s10
                } else {
                    0.0
                };
            let options = div()
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(options_right))
                .flex()
                .items_center()
                // Opaque, to hide the row's end: the washed row on the window
                // midway down.
                .bg(ui::over(ui::wash(false), ui::window_at(0.5)))
                .invisible()
                .group_hover(group.clone(), |style| style.visible())
                .child(
                    ui::nav_icon_button(
                        SharedString::from(format!("agent-options-{id}")),
                        "ellipsis",
                        false,
                    )
                    .on_click(cx.listener(
                        move |browser, event: &gpui::ClickEvent, window, cx| {
                            cx.stop_propagation();
                            browser.open_agent_menu(&options_name, event.position(), window, cx);
                        },
                    )),
                );
            let shown = ui::shown_state(state, stale);
            let symbol = if waiting.is_some() {
                ui::waiting_symbol()
            } else {
                ui::agent_symbol(shown)
            };
            let symbol = symbol
                .id(SharedString::from(format!("agent-state-{id}")))
                .when_some(runs, |symbol, counts| {
                    symbol.tooltip(move |_, cx| {
                        let label = format!("{} running, {} queued", counts.running, counts.queued);
                        cx.new(|_| ui::Tip::new(label)).into()
                    })
                });
            ui::nav_row(SharedString::from(id.clone()), false)
                .relative()
                .group(group)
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
                        browser.open_agent_menu(&menu_name, event.position, window, cx);
                    }),
                )
                .child(symbol)
                // The name and what is beside it share one place with no gap
                // between them; the name takes the room it needs.
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(if calm { c.muted } else { c.text })
                                .child(label.to_owned()),
                        )
                        .children(beside),
                )
                .children(chevron)
                .child(options)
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
                            browser.open_agent_menu(&click_name, event.position(), window, cx);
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
                            if !browser.expanded_agents.remove(&toggled) {
                                browser.expanded_agents.insert(toggled.clone());
                            }
                            cx.notify();
                        }))
                        .into_any_element()
                });
                agent(
                    self,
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
                        .id(SharedString::from(id))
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
                agent,
                swarm,
                page,
                named,
                ..
            } => {
                let row_el = ui::nav_row(
                    SharedString::from(format!(
                        "browser-{}/{agent}/{}{}",
                        swarm.as_deref().unwrap_or_default(),
                        page.as_deref().unwrap_or_default(),
                        named
                            .as_ref()
                            .map(|id| format!("/held/{id}"))
                            .unwrap_or_default()
                    )),
                    false,
                )
                .children(symbol)
                .children(label);
                // A signed-in browser is opened in the hold listed here.
                let named = named.as_ref().map(|id| {
                    let held = self.held_browsers(cx).iter().find(|held| &held.id == id);
                    (id.clone(), held.map(|held| held.since.clone()))
                });
                let (agent_name, page) = (agent.clone(), page.clone());
                match self.selected_navigation_origin() {
                    Some(origin) => row_el
                        .on_click(cx.listener(move |browser, _, window, cx| {
                            // The workspace may have changed since.
                            if !browser.selected_origin_is_current(Some(&origin)) {
                                return;
                            }
                            if let Some((id, since)) = &named {
                                if let Some(since) = since {
                                    browser.open_held_browser(
                                        id,
                                        since,
                                        None,
                                        page.as_deref(),
                                        window,
                                        cx,
                                    );
                                }
                                return;
                            }
                            match browser.browser_route(&agent_name) {
                                Some(super::super::browser_view::BrowserRoute::Clean) => browser
                                    .open_clean_browser(
                                        &agent_name,
                                        None,
                                        page.as_deref(),
                                        window,
                                        cx,
                                    ),
                                // A page's row opens only that page.
                                Some(super::super::browser_view::BrowserRoute::Session)
                                    if page.is_none() =>
                                {
                                    // The latest click: a browser still
                                    // asked for from here opens no more.
                                    let asker = super::super::browser_view::asker(None);
                                    *browser.clean_asks.entry(asker).or_default() += 1;
                                    browser.open_agent_browser(&agent_name, window, cx)
                                }
                                _ => {}
                            }
                        }))
                        .into_any_element(),
                    None => row_el.into_any_element(),
                }
            }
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
                let row_el = ui::nav_row(
                    SharedString::from(format!("swarm-{initiator}/{name}")),
                    false,
                )
                .children(symbol);
                let row_el = match stage {
                    Some(stage) => row_el
                        .h_auto()
                        .py(px(t.space.s4))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .children(label.map(|name| name.flex_none()))
                                .child(
                                    ui::text(
                                        div().overflow_hidden().text_ellipsis().text_color(c.muted),
                                        &t.text.meta,
                                    )
                                    .child(stage.clone()),
                                ),
                        )
                        .tooltip(move |_, cx| {
                            cx.new(|_| ui::Tip::new(stage.clone()).max_width(360.0))
                                .into()
                        }),
                    None => row_el.children(label),
                };
                let creation = creation.cloned();
                let initiator = initiator.clone();
                let name = name.clone();
                let members = members.clone();
                row_el
                    .children((*listed > 0).then(|| {
                        ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta)
                            .child(listed.to_string())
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
        ui::nested(depth, line, 0.0, (t.size.hairline, above.min(depth))).into_any_element()
    }
}
