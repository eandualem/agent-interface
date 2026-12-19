//! Board A: the agents grouped by role, and the chosen agent's place and
//! access, one section per kind, each with its changes.
use super::super::selection;
use super::{
    Adding, Change, Menu, Pane, Placing, SecretForm, Shown, Switching, fold_card, fold_note, line,
    model,
};
use crate::desktop::{
    components::{self as ui, Button, Tone},
    design::{colors, tokens},
    name::{NameEvent, NameField},
    profile_management::secrets::field::{self as masked, Masked},
    views::connections::hinted,
};
use agent_interface_roster::{
    MachineState,
    profiles::{
        access::{
            Access, Agent, Capability, Failure, Grant, GrantEntry, GrantStatus, Mode, NewSecret,
            Reach, RepositoryAccess, Role, ScopeKind, Source,
        },
        github_identity::{self as identity, AgentGitHub},
    },
};
use gpui::{AnyElement, Context, Div, SharedString, Stateful, Window, div, prelude::*, px};

/// How many main agents the list shows before "N more".
const MAIN_SHOWN: usize = 8;

impl Pane {
    pub(super) fn agents_view(&self, cx: &mut Context<Self>) -> Div {
        let Some(model) = &self.model else {
            return div();
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.header("Access", cx))
            .child(self.toolbar(model, cx))
            .child({
                // Too narrow for both side by side, the list goes above
                // the detail, which then has the pane's whole width.
                let width = self.width.get();
                let stacked = width > 0.0 && width < tokens().size.access_stacked;
                let list = self.list(model, cx);
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(stacked, |el| el.flex_col())
                    .child(super::super::listing::measure(&self.width, &cx.entity()))
                    .child(if stacked {
                        list.w_full()
                            .max_h(gpui::relative(0.4))
                            .border_r(px(0.0))
                            .border_b(px(tokens().size.hairline))
                    } else {
                        list
                    })
                    // Stacked, the detail shrinks to the room under the
                    // list, so its own content scrolls.
                    .child(
                        match &self.bulk {
                            Some(bulk) => self.bulk_view(bulk, cx),
                            None => self.detail(model, cx),
                        }
                        .min_h_0(),
                    )
            })
    }

    /// A header of the view: its title, and the tabs between the agents and
    /// the browsers.
    pub(super) fn header(&self, title: &'static str, cx: &mut Context<Self>) -> Div {
        // The new browser sheet keeps the view until Save or Cancel.
        let sheet = self.shown == Shown::Browsers && self.browsing.new.is_some();
        ui::quick_header(title)
            .child(div().flex_1())
            .when(!sheet, |el| el.child(self.tabs(cx)))
    }

    /// The tabs between the agents and the browsers, with how many there
    /// are.
    fn tabs(&self, cx: &mut Context<Self>) -> Div {
        let browsers = self
            .model
            .as_ref()
            .map_or(0, |model| model.browsers.items.len());
        let tab = |shown: Shown, label: &'static str, count: usize| {
            let text = match count {
                0 => label.to_owned(),
                n => format!("{label} · {n}"),
            };
            ui::segment(
                SharedString::from(format!("access-view-{label}")),
                text,
                self.shown == shown,
            )
            .on_click(cx.listener(move |pane, _, window, cx| pane.show(shown, window, cx)))
        };
        ui::segments()
            .child(tab(Shown::Agents, "Agents", 0))
            .child(tab(Shown::Browsers, "Browsers", browsers))
            .child(tab(Shown::GitHub, "GitHub", 0))
    }

    fn toolbar(&self, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let chips = model::Filter::ALL.into_iter().map(|filter| {
            let label = match filter {
                model::Filter::All => "All",
                model::Filter::AboveOthers => "Above others",
                model::Filter::Browser => "Uses a browser",
                model::Filter::Unsandboxed => "Unsandboxed",
            };
            ui::chip(
                SharedString::from(format!("access-filter-{label}")),
                format!("{label} · {}", filter.count(model)),
                self.filter == filter,
            )
            .on_click(cx.listener(move |pane, _, _, cx| {
                pane.filter = filter;
                cx.notify();
            }))
        });
        ui::wrapping_view_toolbar()
            .children(chips)
            .child(div().flex_1())
            .child(
                ui::chip("access-bulk-open", "Bulk edit", self.bulk.is_some()).on_click(
                    cx.listener(|pane, _, window, cx| {
                        if pane.bulk.take().is_none() {
                            pane.restart.clear_draft();
                            pane.open_bulk(window, cx);
                        }
                        cx.notify();
                    }),
                ),
            )
    }

    /// The agents by role, under the field that finds one.
    fn list(&self, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        div()
            .w(px(t.size.access_list))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_r(px(t.size.hairline))
            .border_color(c.line)
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(t.space.s10))
                    .pt(px(t.space.s10))
                    .child(
                        ui::field_frame(false)
                            .h(px(t.size.chip + t.space.s4))
                            .child(ui::icon("search", t.size.icon - 1.0, c.muted))
                            .child(hinted(&self.query, "Find an agent", cx)),
                    ),
            )
            .child(self.agent_groups(model, cx))
    }

    fn agent_groups(&self, model: &model::Model, cx: &mut Context<Self>) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let query = self.query.read(cx).value().to_owned();
        let groups = model::matching(model, self.filter, &query);
        let heading = |label: &'static str, note: String, first: bool| {
            ui::text(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s6))
                    .h(px(t.size.row))
                    .px(px(t.space.s8))
                    .when(!first, |el| el.mt(px(t.space.s4)))
                    .text_color(c.muted),
                &t.text.label,
            )
            .child(label)
            .child(ui::text(div(), &t.text.meta).child(note))
        };
        let mut list = div()
            .id("access-agents")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(t.size.hairline))
            .px(px(t.space.s6))
            .py(px(t.space.s6))
            .overflow_y_scroll();
        let mut first = true;
        if !groups.orchestrators.is_empty() {
            list = list.child(heading(
                "ORCHESTRATORS",
                groups.orchestrators.len().to_string(),
                first,
            ));
            first = false;
            list = list.children(groups.orchestrators.iter().map(|a| self.agent_row(a, cx)));
        }
        if !groups.coordinators.is_empty() {
            list = list.child(heading(
                "COORDINATORS",
                groups.coordinators.len().to_string(),
                first,
            ));
            first = false;
            list = list.children(groups.coordinators.iter().map(|a| self.agent_row(a, cx)));
        }
        if !groups.main.is_empty() {
            list = list.child(heading("MAIN AGENTS", groups.main.len().to_string(), first));
            first = false;
            let (main, running) =
                model::by_attention(&groups.main, |name| self.agents.get(name).online);
            // Only agents that don't run are folded away, and never while
            // filtering or the chosen one.
            let chosen = self
                .selected
                .as_deref()
                .and_then(|name| main.iter().position(|a| a.name == name))
                .map_or(0, |at| at + 1);
            let shown = if self.all_main || !query.trim().is_empty() {
                main.len()
            } else {
                MAIN_SHOWN.max(running).max(chosen)
            };
            list = list.children(main.iter().take(shown).map(|a| self.agent_row(a, cx)));
            let more = main.len().saturating_sub(shown);
            if more > 0 {
                list = list.child(
                    ui::row("access-more-main", false)
                        .h(px(t.size.row))
                        .px(px(t.space.s10))
                        .text_color(c.muted)
                        .child(
                            ui::text(div().flex_1(), &t.text.meta)
                                .child(format!("and {more} more")),
                        )
                        .on_click(cx.listener(|pane, _, _, cx| {
                            pane.all_main = true;
                            cx.notify();
                        })),
                );
            }
        }
        if !groups.reviewers.is_empty() {
            list = list.child(heading(
                "REVIEWERS",
                groups.reviewers.len().to_string(),
                first,
            ));
            first = false;
            list = list.children(groups.reviewers.iter().map(|a| self.agent_row(a, cx)));
        }
        if !groups.swarms.is_empty() {
            let agents = groups.swarm_agents();
            list = list.child(heading(
                "SWARMS",
                format!(
                    "{} · {agents} agent{}",
                    groups.swarms.len(),
                    if agents == 1 { "" } else { "s" }
                ),
                first,
            ));
            for swarm in &groups.swarms {
                let open = self.open_swarms.contains(&swarm.name);
                let name = swarm.name.clone();
                let members = swarm.members.len();
                let count = format!("{members} agent{}", if members == 1 { "" } else { "s" });
                let note = match &swarm.initiator {
                    Some(by) => format!("{count} · started by {by}"),
                    None => count,
                };
                list = list.child(
                    self.row_frame(SharedString::from(format!("access-swarm-{name}")), false)
                        .child(
                            div()
                                .flex_shrink_0()
                                .size(px(t.size.access_mark))
                                .rounded(px(t.radius.icon_button))
                                .bg(c.selected)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(ui::icon("users", t.size.icon - 1.0, c.muted)),
                        )
                        .child(two_lines(&swarm.name, note, false))
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            if !pane.open_swarms.remove(&name) {
                                pane.open_swarms.insert(name.clone());
                            }
                            cx.notify();
                        })),
                );
                if open {
                    list = list.children(swarm.members.iter().map(|a| self.agent_row(a, cx)));
                }
            }
            first = false;
        }
        if first {
            // An empty column would read as still loading.
            list = list.child(div().px(px(t.space.s8)).py(px(t.space.s6)).child(meta(
                if query.trim().is_empty() && self.filter == model::Filter::All {
                    "No agents in this profile yet.".to_owned()
                } else {
                    "No agent matches.".to_owned()
                },
            )));
        }
        list
    }

    fn row_frame(&self, id: SharedString, selected: bool) -> Stateful<Div> {
        let t = tokens();
        ui::row(id, selected)
            .h(px(t.size.access_row))
            .px(px(t.space.s8))
    }

    fn agent_row(&self, agent: &Agent, cx: &mut Context<Self>) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        // While a bulk edit is open, a row is chosen for it instead.
        let selected = match &self.bulk {
            Some(bulk) => bulk.agents.contains(&agent.name),
            None => self.selected.as_deref() == Some(agent.name.as_str()),
        };
        let unchoosable = self.bulk.is_some() && !agent.access.writable();
        let name = agent.name.clone();
        ui::row(
            SharedString::from(format!("access-agent-{}", agent.name)),
            selected,
        )
        .h(px(t.size.row))
        .px(px(t.space.s10))
        .gap(px(t.space.s8))
        .child(
            ui::text(
                ui::mono(agent.name.clone())
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis(),
                &t.text.status,
            )
            .text_color(if selected { c.text } else { c.text_2 })
            .when(selected, |el| el.font_weight(t.text.row_selected.weight())),
        )
        .when_some(row_mode(agent.access.confinement()), |row, mode| {
            row.child(ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta).child(mode))
        })
        .when(unchoosable, |row| row.opacity(c.pane_dim))
        .on_click(cx.listener(move |pane, _, window, cx| {
            pane.select_agent(name.clone(), window, cx);
        }))
    }

    pub(super) fn select_agent(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bulk.is_some() {
            self.toggle_bulk(&name, cx);
            return;
        }
        if self.selected.as_deref() != Some(name.as_str()) {
            self.save_add_draft(cx);
            self.selected = Some(name.clone());
            self.restart.clear_draft();
            self.read_record(name, cx);
            self.newest_due = true;
            self.read_newest(cx);
            self.menu = None;
            self.adding = None;
            self.active_add_gen = 0;
            self.add_error = None;
            self.notice = None;
            self.restore_add_draft_for_agent(cx);
            self.fold = self.draft_fold();
            self.leave_field(window, cx);
        }
        cx.notify();
    }

    fn detail(&self, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let Some(agent) = self.selected.as_deref().and_then(|name| model.agent(name)) else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .when(!model.overview.agents.is_empty(), |el| {
                    el.child(meta("Choose an agent to see what it may reach.".to_owned()))
                });
        };
        let chain = model::chain(&model.overview.agents, &agent.name);
        // In a narrow pane the chain is cut at its end; the name keeps its
        // width.
        let mut above = div()
            .flex()
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .gap(px(t.space.s4 + 1.0))
            .text_color(c.muted)
            .child(format!(
                "{} · answers to",
                agent.role.map_or("No role", model::role_label)
            ));
        for name in &chain {
            above = above
                .child(div().text_color(c.text_2).child(name.clone()))
                .child(ui::icon("chevron-right", t.size.icon - 3.0, c.muted));
        }
        above = above.child(div().text_color(c.text_2).child("you"));
        let header = ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s10))
                .h(px(t.size.access_header))
                .overflow_hidden()
                .whitespace_nowrap(),
            &t.text.meta,
        )
        .child(ui::text(
            ui::mono_with(selection::text(self, &agent.name, cx))
                .flex_shrink_0()
                .text_color(c.text),
            &t.text.empty_title,
        ))
        .child(above)
        .children(model::agent_machine_label(agent).map(ui::machine_chip));
        let open = self.fold;
        let mut folds = div().flex().flex_shrink_0().flex_col();
        for fold in Fold::ALL {
            let refreshing = self.restart.is_refreshing(agent);
            let Some((summary, tone)) = fold_summary(fold, agent, model, refreshing) else {
                continue;
            };
            let is_open = open == Some(fold);
            let body = is_open.then(|| match fold {
                Fold::Runs => self.confinement(agent, cx),
                Fold::GitHub => self.github(agent, cx),
                Fold::Folders => self.folders(agent, cx),
                Fold::Browsers => self.browsers_section(agent, model, cx),
                Fold::Secrets => self.secrets_and_docker(agent, model, cx),
                Fold::Other => self.other_access(agent, model, cx).unwrap_or_else(div),
                Fold::Manages => div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s16))
                    .child(self.scope(agent, model, cx))
                    .child(self.capabilities(agent, cx)),
                Fold::Role => self.role_and_place(agent, model, cx),
            });
            folds = folds.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .flex_col()
                    .border_b(px(t.size.hairline))
                    .border_color(c.line)
                    .child(self.fold_head(fold, summary, tone, is_open, cx))
                    .children(body.map(|body| {
                        div()
                            .pl(px(t.size.access_label - t.space.s12))
                            .pb(px(t.space.s14))
                            .child(body)
                    })),
            );
        }
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .children(self.notice_band(cx))
            .child(
                div()
                    .id(SharedString::from(format!("access-detail-{}", agent.name)))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .px(px(t.space.s24))
                    .pt(px(t.space.s8))
                    .pb(px(t.space.s20))
                    .child(header)
                    .child(div().border_t(px(t.size.hairline)).border_color(c.line))
                    .children(self.restart_card(agent, cx))
                    .child(folds)
                    .when(!agent.access.writable(), |el| {
                        el.child(
                            ui::text(div().pt(px(t.space.s12)).text_color(c.muted), &t.text.meta)
                                .child("This version can't change this agent's access."),
                        )
                    }),
            )
    }

    /// An agent's row as it is closed: its label, what it holds in one
    /// line, and the chevron that opens it in place, closing any other.
    fn fold_head(
        &self,
        fold: Fold,
        summary: String,
        tone: Summary,
        open: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        ui::text(
            div()
                .id(SharedString::from(format!("access-fold-{}", fold.label())))
                .role(gpui::accesskit::Role::Button)
                .aria_label(fold.label())
                .aria_expanded(open)
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s10))
                .h(px(t.size.group_row + t.space.s2))
                .px(px(t.space.s8))
                .cursor_pointer()
                .hover(|el| el.bg(colors().hover))
                .whitespace_nowrap(),
            &t.text.row,
        )
        .child(
            div()
                .w(px(t.size.access_label - t.space.s20))
                .flex_shrink_0()
                .text_color(c.text_2)
                .child(fold.label()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(match tone {
                    Summary::Plain => c.text,
                    Summary::Quiet => c.muted,
                    Summary::Warm => c.accent_text,
                })
                .child(summary),
        )
        .child(ui::icon(
            if open {
                "chevron-down"
            } else {
                "chevron-right"
            },
            t.size.icon - 2.0,
            c.muted,
        ))
        .on_click(cx.listener(move |pane, _, window, cx| {
            pane.fold = if pane.fold == Some(fold) {
                None
            } else {
                Some(fold)
            };
            pane.menu = None;
            // A field in the row that closed is no longer drawn.
            pane.leave_field(window, cx);
        }))
    }

    /// A control that sends a change, dimmed while any change is under way:
    /// until it settles, another is not sent.
    pub(super) fn busy<E: Styled>(&self, element: E) -> E {
        if self.sending.is_some() {
            element.opacity(colors().pane_dim).cursor_default()
        } else {
            element
        }
    }

    /// A menu's button and, while it is open, the menu below it.
    /// `build_items` runs only when `has_items` is true and this menu is open.
    pub(super) fn with_menu(
        &self,
        menu: Menu,
        button: Stateful<Div>,
        has_items: bool,
        build_items: impl FnOnce(&mut Context<Self>) -> Vec<Stateful<Div>>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = tokens();
        // A menu with nothing to choose is not opened.
        if !has_items {
            return div()
                .relative()
                .flex_shrink_0()
                .child(button.opacity(colors().pane_dim).cursor_default());
        }
        let open = self.menu == Some(menu);
        let items = if open {
            let built = build_items(cx);
            if built.is_empty() {
                return div()
                    .relative()
                    .flex_shrink_0()
                    .child(button.opacity(colors().pane_dim).cursor_default());
            }
            Some(built)
        } else {
            None
        };
        div()
            .relative()
            .flex_shrink_0()
            .child(button.on_click(cx.listener(move |pane, _, _, cx| {
                // A press on the button of the menu it just closed only closes it.
                let dismissed = ui::just_dismissed(&mut pane.dismissed, menu);
                pane.menu = if pane.menu == Some(menu) || dismissed {
                    None
                } else {
                    Some(menu)
                };
                cx.notify();
            })))
            .when_some(items, |el, items| {
                el.child(
                    gpui::deferred(
                        ui::menu()
                            .occlude()
                            .id(SharedString::from(format!("access-menu-{menu:?}")))
                            .absolute()
                            .top(px(t.size.icon_button + t.space.s4))
                            .left_0()
                            .max_h(px(t.size.access_menu))
                            .overflow_y_scroll()
                            .on_mouse_down_out(cx.listener(move |pane, _, _, cx| {
                                pane.menu = None;
                                pane.dismissed = Some((menu, std::time::Instant::now()));
                                cx.notify();
                            }))
                            .children(items),
                    )
                    .with_priority(1),
                )
            })
    }

    /// The agent's role and the agent above it. Placing sends both, so
    /// neither is offered for change unless both come from the latest read.
    fn role_and_place(&self, agent: &Agent, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let superior = agent.superior.clone();
        let held = if agent.role == Some(Role::Unknown) || !agent.access.writable() {
            Some("This version can't change this.")
        } else if !model.overview_fresh {
            Some("Waiting for a fresh read.")
        } else {
            None
        };
        if let Some(held) = held {
            let superior_value = match &superior {
                Some(name) => ui::text(ui::mono(name.clone()).text_color(c.text), &t.text.status),
                None => ui::text(div().text_color(c.text).child("you"), &t.text.status),
            };
            return fold_card()
                .child(
                    labelled(true, "Role")
                        .child(ui::tag(
                            agent.role.map_or("No role", model::role_label),
                            Tone::Quiet,
                        ))
                        .child(
                            ui::text(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .flex()
                                    .justify_end()
                                    .text_color(c.muted),
                                &t.text.meta,
                            )
                            .child(held),
                        ),
                )
                .child(
                    labelled(false, "Answers to").child(superior_value).child(
                        ui::text(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .flex()
                                .justify_end()
                                .text_color(c.muted),
                            &t.text.meta,
                        )
                        .child(held),
                    ),
                );
        }
        let role_text = match agent.role {
            Some(role) => model::role_label(role),
            None => "No role",
        };
        let role_row = labelled(true, "Role").child(self.with_menu(
            Menu::Role,
            self.busy(dropdown("access-role".into(), role_text.into(), false)),
            true,
            |cx| {
                Role::ALL
                    .into_iter()
                    .map(|choice| {
                        let name = agent.name.clone();
                        let current = agent.role == Some(choice);
                        ui::menu_item(
                            SharedString::from(format!("access-role-{choice:?}")),
                            current.then(|| ui::icon("check", t.size.icon, c.accent)),
                            model::role_label(choice),
                            None,
                        )
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.menu = None;
                            if !current {
                                pane.start_place(name.clone(), choice, cx);
                            }
                            cx.notify();
                        }))
                    })
                    .collect()
            },
            cx,
        ));
        let superior_row = labelled(false, "Answers to")
            .child(self.with_menu(
                Menu::Superior,
                self.busy(dropdown(
                    "access-superior".into(),
                    superior.clone().unwrap_or_else(|| "you".into()),
                    superior.is_some(),
                )),
                agent.role.is_some(),
                |cx| {
                    let Some(role) = agent.role else {
                        return Vec::new();
                    };
                    std::iter::once(None)
                        .chain(
                            model
                                .overview
                                .agents
                                .iter()
                                .filter(|other| other.name != agent.name)
                                .map(|other| Some(other.name.clone())),
                        )
                        .map(|choice| {
                            let name = agent.name.clone();
                            let current = choice == superior;
                            let label = choice.clone().unwrap_or_else(|| "you".into());
                            ui::menu_item(
                                SharedString::from(format!("access-superior-{label}")),
                                current.then(|| ui::icon("check", t.size.icon, c.accent)),
                                label,
                                None,
                            )
                            .when(choice.is_some(), |el| el.font_family(t.font.mono.clone()))
                            .on_click(cx.listener(
                                move |pane, _, _, cx| {
                                    pane.menu = None;
                                    if !current {
                                        pane.send(
                                            "access-superior".into(),
                                            Change::Place(name.clone(), role, choice.clone()),
                                            cx,
                                        );
                                    }
                                    cx.notify();
                                },
                            ))
                        })
                        .collect()
                },
                cx,
            ))
            .when(agent.role.is_none(), |el| {
                el.child(
                    ui::text(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .flex()
                            .justify_end()
                            .text_color(c.muted),
                        &t.text.meta,
                    )
                    .child("Choose a role first."),
                )
            });
        let placing = self
            .placing
            .as_ref()
            .filter(|placing| placing.agent == agent.name)
            .map(|placing| self.placing_panel(placing, superior, cx));
        fold_card()
            .child(role_row)
            .children(placing)
            .child(superior_row)
    }

    /// Weigh the role `role` for the agent `name`: read what it starts with,
    /// which shows before it is confirmed.
    pub(super) fn start_place(&mut self, name: String, role: Role, cx: &mut Context<Self>) {
        self.placing = Some(Placing {
            agent: name.clone(),
            role,
            defaults: None,
        });
        let connection = self.connection.clone();
        let read = cx
            .background_executor()
            .spawn(async move { connection.role_defaults(role) });
        cx.spawn(async move |this, cx| {
            let defaults = read
                .await
                .map_err(|error| super::refusal(Failure::Connection(error)));
            let _ = this.update(cx, |pane, cx| {
                if let Some(placing) = pane
                    .placing
                    .as_mut()
                    .filter(|placing| placing.agent == name && placing.role == role)
                {
                    placing.defaults = Some(defaults);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// What the role being weighed starts with, and the way to confirm it,
    /// which places the agent under the superior read last.
    fn placing_panel(
        &self,
        placing: &Placing,
        superior: Option<String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let role = model::role_label(placing.role);
        let mut panel = panel();
        let mut confirm = None;
        match &placing.defaults {
            None => panel = panel.child(meta(format!("Reading what a {role} starts with…"))),
            Some(Err(message)) => {
                panel = panel.child(super::inline_error(selection::text(self, message, cx)))
            }
            // Confirmed only on what it shows in full.
            Some(Ok(defaults))
                if defaults.target_scope == ScopeKind::Unknown
                    || !Capability::ALL
                        .iter()
                        .all(|capability| defaults.capabilities.contains_key(capability.key())) =>
            {
                panel = panel.child(meta(format!(
                    "This version can't show what a {role} starts with, so it can't be set here."
                )));
            }
            Some(Ok(defaults)) => {
                panel = panel.child(meta(format!(
                    "As {role}, it manages {} and starts with these capabilities:",
                    model::scope_note(defaults.target_scope)
                )));
                let mut any = false;
                for (key, _) in defaults.capabilities.iter().filter(|(_, on)| **on) {
                    any = true;
                    let label = model::capability(key)
                        .map_or_else(|| key.clone(), |c| model::capability_label(c).to_owned());
                    panel = panel.child(
                        ui::text(div().text_color(c.text_2), &t.text.meta)
                            .child(label)
                            .children(defaults.consequences.get(key).map(|sentence| {
                                div()
                                    .text_color(c.muted)
                                    .child(selection::text(self, sentence, cx))
                            })),
                    );
                }
                if !any {
                    panel = panel.child(meta("none".into()));
                }
                let label = format!("Make it {role}");
                let (name, role) = (placing.agent.clone(), placing.role);
                confirm = Some(
                    self.busy(
                        ui::button("access-role-confirm", label, Button::Primary)
                            .h(px(t.size.icon_button))
                            .on_click(cx.listener(move |pane, _, _, cx| {
                                pane.send(
                                    "access-role".into(),
                                    Change::Place(name.clone(), role, superior.clone()),
                                    cx,
                                );
                            })),
                    ),
                );
            }
        }
        panel.child(buttons().children(confirm).child(
            ui::text_action("access-role-cancel", "Cancel").on_click(cx.listener(
                |pane, _, _, cx| {
                    pane.placing = None;
                    cx.notify();
                },
            )),
        ))
    }

    /// Whether the OS confines the agent, the way to switch it once
    /// Core has said what switching does, and whether an unsandboxed
    /// agent skips its CLI's permission prompts.
    fn confinement(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let access = &agent.access;
        let mode = access.mode;
        let refreshing = self.restart.is_refreshing(agent);
        let (mode_row_label, reaches) = confinement_mode_copy(agent, refreshing);
        let switchable = mode != Mode::Unknown && access.writable();
        let control: AnyElement = if !switchable {
            ui::tag(mode_label(mode), Tone::Quiet).into_any_element()
        } else {
            let segment = |choice: Mode| {
                let name = agent.name.clone();
                let on = mode == choice;
                ui::segment(
                    SharedString::from(format!("access-mode-{}", mode_label(choice))),
                    mode_label(choice),
                    on,
                )
                .on_click(cx.listener(move |pane, _, _, cx| {
                    if !on {
                        pane.start_switch(name.clone(), choice, cx);
                    }
                }))
            };
            self.busy(
                ui::segments()
                    .child(segment(Mode::Sandboxed))
                    .child(segment(Mode::Unsandboxed)),
            )
            .into_any_element()
        };
        let mut card = fold_card().child(
            labelled(true, mode_row_label)
                .child(control)
                .child(end_meta(reaches)),
        );
        if let Some(switching) = self.switching.as_ref().filter(|switching| {
            switchable && switching.agent == agent.name && switching.mode != mode
        }) {
            card = card.child(self.switch_panel(switching, cx));
        }
        if offers_skip_prompts(mode) {
            let on = access.unsandboxed_skip_prompts;
            let control: AnyElement = if access.writable() {
                let name = agent.name.clone();
                self.busy(ui::switch("access-skip-prompts", on).on_click(cx.listener(
                    move |pane, _, _, cx| {
                        pane.send(
                            "access-skip-prompts".into(),
                            Change::SkipPrompts(name.clone(), !on),
                            cx,
                        );
                    },
                )))
                .into_any_element()
            } else {
                ui::tag(if on { "On" } else { "Off" }, Tone::Quiet).into_any_element()
            };
            let skip_label = match (
                access.restart_context.as_deref(),
                access.skip_prompts_pending_until_restart,
            ) {
                (Some(ctx), _)
                    if ctx.launch_state
                        == agent_interface_roster::profiles::access::LaunchState::Stopped =>
                {
                    "Skip prompts (next start)"
                }
                (_, Some(true)) => "Skip prompts (next start)",
                _ if refreshing => "Skip prompts (next start)",
                _ => "Skip prompts",
            };
            card = card
                .child(labelled(false, skip_label).child(control))
                .child(attention(match model::agent_machine_label(agent) {
                    Some(machine) => format!(
                        "With it on, its CLI runs commands without asking, and neither OS \
                         confinement nor permission prompts protect {machine}."
                    ),
                    None => "With it on, its CLI runs commands without asking, and neither \
                             OS confinement nor permission prompts protect its machine."
                        .to_owned(),
                }));
            if let Some(note) = skip_prompts_state_note(access, refreshing) {
                card = card.child(attention(note));
            }
        }
        if let Some(waiting) = crate::desktop::agent_status::waiting_mode(access.confinement()) {
            card = card.child(attention(format!("{waiting}.")));
        } else if let Some(ctx) = access.restart_context.as_deref()
            && ctx.launch_state != agent_interface_roster::profiles::access::LaunchState::Stopped
            && access.mode_pending_until_restart.is_none()
        {
            card = card.child(attention(
                "Whether the running launch matches this execution mode is not known.",
            ));
        }
        if let Some(warning) = &access.warning {
            card = card.child(attention(selection::text(self, warning, cx)));
        }
        card.child(fold_note(
            "A switch takes effect when the agent next starts, in a fresh CLI session: a session that runs keeps its mode until then.",
        ))
    }

    /// Weigh switching the agent `name` to `mode`: ask Core what the
    /// switch would do, which shows before it is confirmed.
    pub(super) fn start_switch(&mut self, name: String, mode: Mode, cx: &mut Context<Self>) {
        self.switching = Some(Switching {
            agent: name.clone(),
            mode,
            preflight: None,
        });
        let connection = self.connection.clone();
        let asked = name.clone();
        let read = cx
            .background_executor()
            .spawn(async move { connection.mode_preflight(&asked, mode) });
        cx.spawn(async move |this, cx| {
            let preflight = read.await.map_err(super::refusal);
            let _ = this.update(cx, |pane, cx| {
                if let Some(switching) = pane
                    .switching
                    .as_mut()
                    .filter(|switching| switching.agent == name && switching.mode == mode)
                {
                    switching.preflight = Some(preflight);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// What switching to the mode being weighed does, and the way to
    /// confirm it unless it can't be made.
    fn switch_panel(&self, switching: &Switching, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let label = mode_label(switching.mode);
        let mut panel = panel();
        let mut confirm = None;
        match &switching.preflight {
            None => panel = panel.child(meta(format!("Checking what switching to {label} does…"))),
            Some(Err(message)) => {
                panel = panel.child(super::inline_error(selection::text(self, message, cx)))
            }
            Some(Ok(preflight)) if !preflight.compatible => {
                panel = panel
                    .child(super::inline_error(format!("It can't switch to {label}:")))
                    .children(preflight.reasons.iter().map(|reason| meta(reason.clone())));
            }
            Some(Ok(preflight)) => {
                if let Some(notice) = &preflight.session_reset_notice {
                    panel = panel.child(meta(notice.clone()));
                } else if preflight.native_session_resets {
                    panel = panel.child(meta("Its next start begins a fresh CLI session.".into()));
                }
                if preflight.unsandboxed_skip_prompts_cleared {
                    panel = panel.child(meta("Skip prompts will be turned off.".into()));
                }
                if let Some(warning) = &preflight.warning {
                    panel = panel.child(
                        ui::text(div().text_color(c.attention_text), &t.text.meta)
                            .child(selection::text(self, warning, cx)),
                    );
                }
                let (name, mode) = (switching.agent.clone(), switching.mode);
                confirm = Some(
                    self.busy(
                        ui::button(
                            "access-mode-confirm",
                            format!("Switch to {label}"),
                            Button::Primary,
                        )
                        .h(px(t.size.icon_button))
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.confirm_switch(name.clone(), mode, cx);
                        })),
                    ),
                );
            }
        }
        panel.child(buttons().children(confirm).child(
            ui::text_action("access-mode-cancel", "Cancel").on_click(cx.listener(
                |pane, _, _, cx| {
                    pane.switching = None;
                    cx.notify();
                },
            )),
        ))
    }

    /// Send the confirmed mode switch for `(name, mode)` captured when the Confirm
    /// button was drawn.
    pub(super) fn confirm_switch(&mut self, name: String, mode: Mode, cx: &mut Context<Self>) {
        self.send("access-mode".into(), Change::Mode(name, mode), cx);
    }

    /// A folder's Read and Write as a segmented control. With `grant`,
    /// choosing the other access grants it again at that access, which
    /// replaces it.
    fn access_segments(
        &self,
        id: &str,
        access: Access,
        grant: Option<(String, Grant)>,
        cx: &mut Context<Self>,
    ) -> Div {
        if access == Access::Unknown {
            return unknown_access();
        }
        let segment = |choice: Access, label: &'static str| {
            let segment = ui::segment(
                SharedString::from(format!("{id}-{label}")),
                label,
                access == choice,
            );
            match grant.clone().filter(|_| access != choice) {
                Some((name, grant)) => {
                    let key = id.to_owned();
                    segment.on_click(cx.listener(move |pane, _, _, cx| {
                        let regranted = match grant.clone() {
                            Grant::Folder {
                                machine,
                                path,
                                external_read_only,
                                ..
                            } => Grant::Folder {
                                machine,
                                machine_name: None,
                                path,
                                access: choice,
                                external_read_only,
                            },
                            other => other,
                        };
                        pane.send(key.clone(), Change::Grant(name.clone(), regranted), cx);
                    }))
                }
                // Not changeable here: its own repository or its role.
                None => segment.cursor_default(),
            }
        };
        self.busy(
            ui::segments()
                .child(segment(Access::Read, "Read"))
                .child(segment(Access::Write, "Write")),
        )
    }

    /// A repository's access as a segmented control. With `repo`, the
    /// repository the agent `name` was granted, choosing another access
    /// grants it again at that access, which replaces it.
    fn repository_segments(
        &self,
        id: &str,
        access: RepositoryAccess,
        repo: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) -> Div {
        if access == RepositoryAccess::Unknown {
            return unknown_access();
        }
        let segment = |choice: RepositoryAccess, label: &'static str| {
            let segment = ui::segment(
                SharedString::from(format!("{id}-{label}")),
                label,
                access == choice,
            );
            match repo.clone().filter(|_| access != choice) {
                Some((name, repo)) => {
                    let key = id.to_owned();
                    segment.on_click(cx.listener(move |pane, _, _, cx| {
                        let grant = Grant::Repository {
                            repo: repo.clone(),
                            access: choice,
                        };
                        pane.send(key.clone(), Change::Grant(name.clone(), grant), cx);
                    }))
                }
                // Not changeable here: its own repository or its role.
                None => segment.cursor_default(),
            }
        };
        self.busy(
            ui::segments()
                .child(segment(RepositoryAccess::Read, "Read"))
                .child(segment(RepositoryAccess::ReadIssues, "Read + issues"))
                .child(segment(RepositoryAccess::Write, "Write")),
        )
    }

    /// The mark that takes the grant `entry` away from `agent`; one that
    /// can't be taken away from here keeps the mark's space.
    fn remove(
        &self,
        key: String,
        agent: &Agent,
        entry: &GrantEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !model::changeable(agent, entry) {
            return no_remove().into_any_element();
        }
        let (name, grant) = (agent.name.clone(), entry.id.clone());
        let id = format!("{key}-remove");
        self.busy(
            ui::icon_button(SharedString::from(id), "x").on_click(cx.listener(
                move |pane, _, _, cx| {
                    pane.send(key.clone(), Change::Revoke(name.clone(), grant.clone()), cx);
                },
            )),
        )
        .into_any_element()
    }

    /// A card's last line: "Add a …", or while adding, the field, the access
    /// it will have, the Add button, and any inline refusal below it.
    fn add_line(&self, first: bool, repository: bool, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let (label, hint, id) = if repository {
            ("Add a repository", "owner/name", "access-add-repo")
        } else {
            ("Add a folder", "/absolute/path", "access-add-folder")
        };
        let adding = self
            .adding
            .filter(|adding| matches!(adding, Adding::Repository(_)) == repository);
        let line = ui::text(
            div()
                .id(SharedString::from(id))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s10))
                .h(px(t.size.group_row))
                .pl(px(t.space.s12))
                .pr(px(t.space.s8))
                .when(!first, |el| {
                    el.border_t(px(t.size.hairline)).border_color(c.line)
                })
                .text_color(c.muted),
            &t.text.row,
        )
        .child(ui::icon("plus", t.size.icon, c.muted));
        let row = match adding {
            None => line
                .child(label)
                .cursor_pointer()
                .hover(|el| el.bg(colors().hover))
                .on_click(cx.listener(move |pane, _, window, cx| {
                    // Read + issues is what collaborating on a repository needs.
                    let adding = if repository {
                        Adding::Repository(RepositoryAccess::ReadIssues)
                    } else {
                        Adding::Folder(Access::Read)
                    };
                    pane.start_add(adding, window, cx);
                })),
            Some(adding) => {
                let segment = |choice: Adding, label: &'static str| {
                    ui::segment(
                        SharedString::from(format!("{id}-{label}")),
                        label,
                        adding == choice,
                    )
                    .on_click(cx.listener(move |pane, _, window, cx| {
                        pane.start_add(choice, window, cx);
                    }))
                };
                let segments = if repository {
                    ui::segments()
                        .child(segment(Adding::Repository(RepositoryAccess::Read), "Read"))
                        .child(segment(
                            Adding::Repository(RepositoryAccess::ReadIssues),
                            "Read + issues",
                        ))
                        .child(segment(
                            Adding::Repository(RepositoryAccess::Write),
                            "Write",
                        ))
                } else {
                    ui::segments()
                        .child(segment(Adding::Folder(Access::Read), "Read"))
                        .child(segment(Adding::Folder(Access::Write), "Write"))
                        .child(segment(Adding::ExternalFolder, "External, read-only"))
                };
                line.child(
                    ui::field_frame(true)
                        .flex_1()
                        .h(px(t.size.chip + t.space.s2))
                        .child(hinted(&self.add_field, hint, cx)),
                )
                .child(segments)
                .when(repository, |el| {
                    el.child(
                        ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta)
                            .child("Recommended for collaboration"),
                    )
                })
                .child(
                    self.busy(
                        ui::button(
                            SharedString::from(format!("{id}-submit")),
                            "Add",
                            Button::Secondary,
                        )
                        .h(px(t.size.icon_button))
                        .on_click(cx.listener(|pane, _, window, cx| {
                            if pane.submit_add(cx) {
                                pane.leave_field(window, cx);
                            }
                        })),
                    ),
                )
            }
        };
        let error = adding.and(self.add_error.clone()).map(|message| {
            super::inline_error(message)
                .pl(px(t.space.s12 + t.size.icon + t.space.s10))
                .pr(px(t.space.s12))
                .pb(px(t.space.s8))
        });
        div().flex().flex_col().child(row).children(error)
    }

    /// Whether a grant is on this app's own machine, or names none.
    pub(super) fn on_this_machine(&self, id: Option<&String>) -> bool {
        id.is_none_or(|id| id == &self.connection.identity().installation_id)
    }

    /// Look up this installation's machine name from Core's reported records.
    pub(super) fn local_machine_name<'a>(&self, model: &'a model::Model) -> Option<&'a str> {
        model::machine_name(model, &self.connection.identity().installation_id)
    }

    fn github(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let rows = model::github_rows(agent);
        let mut card = fold_card();
        let reach_unknown = !offers_add_repo(agent);
        let acts_as = agent
            .github
            .map(|github| self.acts_as(&agent.name, github, reach_unknown, cx));
        let mut has_rows = acts_as.is_some();
        card = card.children(acts_as).children(
            agent
                .github
                .filter(|g| {
                    !reach_unknown
                        && g.mode != identity::Mode::Unknown
                        && g.source != identity::Source::Unknown
                })
                .map(personal_note),
        );
        if reach_unknown {
            card = card.child(
                line(!has_rows)
                    .pr(px(t.space.s12))
                    .child(ui::icon("git-branch", t.size.icon, c.muted))
                    .child(
                        div()
                            .text_color(c.text_2)
                            .child("Repository access isn't readable by this version."),
                    )
                    .child(div().flex_1())
                    .child(
                        ui::text(div().text_color(c.muted), &t.text.meta)
                            .child("This version can't change this."),
                    ),
            );
            has_rows = true;
        }
        for row in &rows {
            let model::GithubRow {
                repo,
                access,
                source,
                grant,
                beyond,
            } = row;
            let key = format!("access-repo-{repo}");
            // A grant's segments show and set the grant's own level; without
            // one, they show what the agent reaches, which follows from what
            // it is.
            let shown = match grant.as_ref().map(|entry| &entry.grant) {
                Some(Grant::Repository { access, .. }) => *access,
                Some(_) => RepositoryAccess::Unknown,
                None => *access,
            };
            let unknown_access = shown == RepositoryAccess::Unknown
                || grant.as_ref().is_some_and(|g| !g.grant.readable());
            let unknown_source = grant.is_none() && *source == Source::Unknown;
            let read_only = reach_unknown || unknown_access || unknown_source;
            let changeable = (!read_only
                && grant
                    .as_ref()
                    .is_some_and(|entry| model::changeable(agent, entry)))
            .then(|| (agent.name.clone(), repo.clone()));
            card = card.child(
                line(!has_rows)
                    .child(ui::icon("git-branch", t.size.icon, c.muted))
                    .child(ui::text(
                        ui::mono_with(selection::text(self, repo, cx)).text_color(c.text),
                        &t.text.status,
                    ))
                    .when(*source == Source::OwnRepository, |el| {
                        el.child(ui::tag("its own repository", Tone::Quiet))
                    })
                    .children(grant.as_ref().map(status_tag))
                    .child(status_detail(self, cx, grant.as_ref()))
                    .child(self.repository_segments(
                        &key,
                        if unknown_access {
                            RepositoryAccess::Unknown
                        } else {
                            shown
                        },
                        changeable,
                        cx,
                    ))
                    .children(beyond.filter(|_| !read_only).map(|(access, through)| {
                        ui::text(div().text_color(c.muted), &t.text.meta)
                            .child(format!("Reaches {} {through}", repository_label(access)))
                    }))
                    .when(!unknown_access && (reach_unknown || unknown_source), |el| {
                        el.child(
                            ui::text(div().text_color(c.muted), &t.text.meta)
                                .child("This version can't change this."),
                        )
                    })
                    .child(match grant {
                        Some(grant) if !read_only => self.remove(key.clone(), agent, grant, cx),
                        _ => no_remove().into_any_element(),
                    }),
            );
            has_rows = true;
        }
        if reach_unknown {
            card
        } else {
            card.child(self.add_line(!has_rows, true, cx))
        }
    }

    /// Who the agent `name` acts as on GitHub: the profile's default, or
    /// set apart from it as the bot or as you. What Core refuses shows
    /// above.
    fn acts_as(
        &self,
        name: &str,
        github: AgentGitHub,
        read_only: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        if read_only
            || github.mode == identity::Mode::Unknown
            || github.source == identity::Source::Unknown
        {
            let label = match (github.source, github.mode) {
                (identity::Source::Default, identity::Mode::Bot) => "Default (Bot)",
                (identity::Source::Default, identity::Mode::Personal) => "Default (You)",
                (_, identity::Mode::Bot) => "Bot",
                (_, identity::Mode::Personal) => "You",
                (_, identity::Mode::Unknown) => "Unknown",
            };
            return labelled(true, "Acts as")
                .child(ui::tag(label, Tone::Quiet))
                .child(trailing_meta("This version can't change this."));
        }
        let segment = |mode: Option<identity::Mode>, label: &'static str| {
            let on = match mode {
                None => github.source == identity::Source::Default,
                Some(mode) => github.source == identity::Source::Override && github.mode == mode,
            };
            let name = name.to_owned();
            ui::segment(
                SharedString::from(format!("access-github-identity-{label}")),
                label,
                on,
            )
            .on_click(cx.listener(move |pane, _, _, cx| {
                if !on {
                    pane.send(
                        "access-github-identity".into(),
                        Change::GitHub(name.clone(), mode),
                        cx,
                    );
                }
            }))
        };
        labelled(true, "Acts as")
            .child(
                self.busy(
                    ui::segments()
                        .child(segment(None, "Default"))
                        .child(segment(Some(identity::Mode::Bot), "Bot"))
                        .child(segment(Some(identity::Mode::Personal), "You")),
                ),
            )
            .child(trailing_meta(model::acts_as_label(github)))
    }

    /// One row per named browser, its switch giving it to the agent or
    /// taking it away; with none, the way to make one.
    fn browsers_section(&self, agent: &Agent, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let items = &model.browsers.items;
        let now = chrono::Local::now().fixed_offset();
        let mut card = fold_card();
        if items.is_empty() {
            // Until the browsers are read, none listed does not mean none.
            if !model.browsers_read {
                card = card.child(
                    line(true)
                        .text_color(c.muted)
                        .child("The browsers have not been read yet."),
                );
                return card;
            }
            card = card.child(
                line(true)
                    .pr(px(t.space.s12))
                    .child(ui::icon("globe", t.size.icon, c.muted))
                    .child(div().flex_1().text_color(c.muted).child("No browsers yet."))
                    .child(
                        ui::button("access-browser-first", "New browser", Button::Secondary)
                            .h(px(t.size.icon_button))
                            .on_click(cx.listener(|pane, _, window, cx| {
                                pane.start_new(window, cx);
                            })),
                    ),
            );
            return card;
        }
        for (at, browser) in items.iter().enumerate() {
            let granted = super::browsers::browser_entry(agent, &browser.id);
            let note = super::browsers::row_note(
                model.newest.get(&browser.id),
                &agent.name,
                browser,
                &now,
            );
            let key = format!("access-browser-switch-{}", browser.id);
            let change = match granted {
                Some(entry) if !model::changeable(agent, entry) => None,
                Some(entry) => Some(Change::Revoke(agent.name.clone(), entry.id.clone())),
                None if !agent.access.writable() => None,
                None => Some(Change::Grant(
                    agent.name.clone(),
                    super::browsers::browser_grant(browser),
                )),
            };
            let switch_key = key.clone();
            let (effective_id, effective_name) = match granted.map(|entry| &entry.grant) {
                Some(Grant::Browser {
                    machine,
                    machine_name,
                    ..
                }) => {
                    let id = machine
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(browser.machine.as_str());
                    let name = machine_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            (id == browser.machine.trim())
                                .then_some(browser.machine_name.as_deref())
                                .flatten()
                        });
                    (id, name)
                }
                _ => (browser.machine.as_str(), browser.machine_name.as_deref()),
            };
            let browser_machine =
                model::grant_machine_chip_label(Some(effective_id), effective_name, agent);
            let by_site = model::site_by_site(browser);
            let site_note = match model::site_hosts(model, agent, browser) {
                Some(hosts) if !hosts.is_empty() => {
                    format!("{}, under Browsers", hosts.join(", "))
                }
                Some(_) => "no site, under Browsers".to_owned(),
                None => "site by site, under Browsers".to_owned(),
            };
            card = card.child(
                line(at == 0)
                    .pr(px(t.space.s12))
                    .child(super::browsers::letter_mark(
                        &browser.name,
                        t.space.s20,
                        true,
                    ))
                    .child(div().text_color(c.text).child(browser.name.clone()))
                    .child(ui::text(
                        ui::mono(super::browsers::sites(browser)).text_color(c.muted),
                        &t.text.key,
                    ))
                    .children(browser_machine.map(ui::machine_chip))
                    .children(granted.map(status_tag))
                    .child(status_detail(self, cx, granted))
                    .child(ui::text(div().text_color(c.muted), &t.text.meta).child(note))
                    // A browser given site by site is given in its card.
                    // Every site it may use, wrapping as the pane narrows.
                    .when(by_site && granted.is_none(), |el| {
                        el.h_auto().min_h(px(t.size.group_row)).child(
                            ui::text(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_color(c.muted),
                                &t.text.meta,
                            )
                            .child(site_note.clone()),
                        )
                    })
                    .when(!by_site || granted.is_some(), |el| {
                        el.child(self.busy({
                            let switch =
                                ui::switch(SharedString::from(key.clone()), granted.is_some());
                            match change {
                                Some(change) => {
                                    switch.on_click(cx.listener(move |pane, _, _, cx| {
                                        pane.send(switch_key.clone(), change.clone(), cx);
                                    }))
                                }
                                None => switch.opacity(c.pane_dim).cursor_default(),
                            }
                        }))
                    }),
            );
        }
        card.child(fold_note(
            "Lets this agent use these signed-in Chrome profiles. An agent holding a browser \
             can act in its signed-in sessions.",
        ))
    }

    fn folders(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let mut card = fold_card();
        let mut first = true;
        for entry in model::grants(agent) {
            let Grant::Folder {
                machine,
                machine_name,
                path,
                access,
                external_read_only,
            } = &entry.grant
            else {
                continue;
            };
            let key = format!(
                "access-folder-{}-{path}",
                machine.as_deref().unwrap_or_default()
            );
            let unknown_access = *access == Access::Unknown;
            card = card.child(
                line(first)
                    .child(ui::icon("folder", t.size.icon, c.muted))
                    .child(ui::text(
                        ui::mono_with(selection::text(self, path, cx)).text_color(c.text),
                        &t.text.status,
                    ))
                    .children(
                        model::machine_label(
                            machine.as_deref(),
                            machine_name.as_deref(),
                            agent.machine.as_ref(),
                        )
                        .map(ui::machine_chip),
                    )
                    .child(status_tag(entry))
                    .child(status_detail(self, cx, Some(entry)))
                    // An external folder is read-only, whatever is chosen.
                    .child(if *external_read_only {
                        ui::tag("External, read-only", Tone::Quiet)
                    } else {
                        self.access_segments(
                            &key,
                            *access,
                            (!unknown_access && model::changeable(agent, entry))
                                .then(|| (agent.name.clone(), entry.grant.clone())),
                            cx,
                        )
                    })
                    .child(self.remove(key.clone(), agent, entry, cx)),
            );
            first = false;
        }
        if agent.access.writable() {
            card.child(self.add_line(first, false, cx))
        } else {
            card
        }
    }

    fn secrets_and_docker(
        &self,
        agent: &Agent,
        model: &model::Model,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let mut rows: Vec<AnyElement> = Vec::new();
        for entry in model::grants(agent) {
            let (label, id, name) = match &entry.grant {
                Grant::SecretVariable {
                    machine,
                    machine_name,
                    name,
                } => (name, machine, machine_name),
                Grant::SecretFile {
                    machine,
                    machine_name,
                    path,
                    ..
                } => (path, machine, machine_name),
                _ => continue,
            };
            let key = format!(
                "access-secret-{}-{label}",
                id.as_deref().unwrap_or_default()
            );
            let (agent_name, revoked) = (agent.name.clone(), entry.id.clone());
            let switch_key = key.clone();
            let changeable = model::changeable(agent, entry);
            let machine_chip =
                model::grant_machine_chip_label(id.as_deref(), name.as_deref(), agent)
                    .map(ui::machine_chip);
            rows.push(
                line(rows.is_empty())
                    .pr(px(t.space.s12))
                    .child(ui::icon("lock", t.size.icon, c.muted))
                    .child(ui::text(
                        ui::mono_with(selection::text(self, label, cx)).text_color(c.text),
                        &t.text.status,
                    ))
                    // The section names the agent's machine; other machines carry their chip.
                    .children(machine_chip)
                    .child(status_tag(entry))
                    .child(status_detail(self, cx, Some(entry)))
                    .child(self.busy({
                        let switch = ui::switch(SharedString::from(key.clone()), true);
                        if changeable {
                            switch.on_click(cx.listener(move |pane, _, _, cx| {
                                pane.send(
                                    switch_key.clone(),
                                    Change::Revoke(agent_name.clone(), revoked.clone()),
                                    cx,
                                );
                            }))
                        } else {
                            switch.opacity(c.pane_dim).cursor_default()
                        }
                    }))
                    .into_any_element(),
            );
        }
        // One row per Docker grant, each taken away by its switch; with none,
        // one row whose switch grants it on the agent's own machine.
        let dockers: Vec<Option<&GrantEntry>> = {
            let granted: Vec<Option<&GrantEntry>> = model::grants(agent)
                .iter()
                .filter(|entry| matches!(entry.grant, Grant::Docker { .. }))
                .map(Some)
                .collect();
            if granted.is_empty() {
                vec![None]
            } else {
                granted
            }
        };
        for docker in dockers {
            let (id, name) = match docker.map(|entry| &entry.grant) {
                Some(Grant::Docker {
                    machine,
                    machine_name,
                }) => (machine.clone(), machine_name.clone()),
                _ => (None, None),
            };
            let revoked = docker.map(|entry| entry.id.clone());
            let changeable = match docker {
                Some(entry) => model::changeable(agent, entry),
                None => agent.access.writable(),
            };
            let key = format!("access-docker-{}", id.as_deref().unwrap_or_default());
            let (agent_name, switch_key) = (agent.name.clone(), key.clone());
            let on = docker.is_some();
            let machine_chip =
                model::grant_machine_chip_label(id.as_deref(), name.as_deref(), agent)
                    .map(ui::machine_chip);
            rows.push(
                line(rows.is_empty())
                    .pr(px(t.space.s12))
                    .child(ui::icon("package", t.size.icon, c.muted))
                    .child("Docker")
                    .children(machine_chip)
                    .children(docker.map(status_tag))
                    .child(
                        ui::text(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(c.muted),
                            &t.text.meta,
                        )
                        .child(selection::text(
                            self,
                            &docker_note(docker),
                            cx,
                        )),
                    )
                    .child(self.busy({
                        let switch = ui::switch(SharedString::from(key.clone()), on);
                        if !changeable {
                            switch.opacity(c.pane_dim).cursor_default()
                        } else {
                            switch.on_click(cx.listener(move |pane, _, _, cx| {
                                let change = match revoked.clone() {
                                    Some(id) => Change::Revoke(agent_name.clone(), id),
                                    None => Change::Grant(
                                        agent_name.clone(),
                                        Grant::Docker {
                                            machine: None,
                                            machine_name: None,
                                        },
                                    ),
                                };
                                pane.send(switch_key.clone(), change, cx);
                            }))
                        }
                    }))
                    .into_any_element(),
            );
        }
        let mut card = fold_card().children(rows);
        if agent.access.writable() {
            card = card.child(
                match self.secret.as_ref().filter(|form| form.agent == agent.name) {
                    Some(form) => self.secret_form(form, agent, cx),
                    None => {
                        let agent = agent.clone();
                        ui::text(
                            div()
                                .id("access-add-secret")
                                .flex()
                                .items_center()
                                .gap(px(t.space.s10))
                                .h(px(t.size.group_row))
                                .pl(px(t.space.s12))
                                .border_t(px(t.size.hairline))
                                .border_color(c.line)
                                .text_color(c.muted)
                                .cursor_pointer()
                                .hover(|el| el.bg(colors().hover)),
                            &t.text.row,
                        )
                        .child(ui::icon("plus", t.size.icon, c.muted))
                        .child("Add a secret")
                        .on_click(cx.listener(move |pane, _, window, cx| {
                            pane.open_secret(&agent, window, cx);
                        }))
                        .into_any_element()
                    }
                },
            );
            card = card.child(self.existing_secret(agent, model, cx));
        }
        card
    }

    /// A menu of the secrets other agents hold, each granted to `agent` as
    /// it is chosen; dimmed when there is none to give.
    fn existing_secret(&self, agent: &Agent, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let choices = model::existing_secrets(&model.overview.agents, &model.saved, agent);
        let button = ui::text(
            div()
                .id("access-existing-secret")
                .flex()
                .items_center()
                .gap(px(t.space.s10))
                .h(px(t.size.group_row))
                .pl(px(t.space.s12))
                .text_color(c.muted),
            &t.text.row,
        )
        .child(ui::icon("plus", t.size.icon, c.muted))
        .child("Grant an existing secret");
        let name = agent.name.clone();
        div()
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .child(self.with_menu(
                Menu::ExistingSecret,
                button,
                !choices.is_empty(),
                |cx| {
                    choices
                        .into_iter()
                        .map(|grant| {
                            let (machine, machine_name) = match &grant {
                                Grant::SecretVariable {
                                    machine,
                                    machine_name,
                                    ..
                                }
                                | Grant::SecretFile {
                                    machine,
                                    machine_name,
                                    ..
                                } => (machine.clone(), machine_name.clone()),
                                _ => (None, None),
                            };
                            let label = model::secret_label(&grant).to_owned();
                            // The key of the row the grant becomes, dimmed while it is sent.
                            let key = format!(
                                "access-secret-{}-{label}",
                                machine.as_deref().unwrap_or_default()
                            );
                            let name = name.clone();
                            ui::menu_item(
                                SharedString::from(format!("access-existing-{key}")),
                                None,
                                label,
                                model::machine_label(
                                    machine.as_deref(),
                                    machine_name.as_deref(),
                                    None,
                                ),
                            )
                            .font_family(t.font.mono.clone())
                            .on_click(cx.listener(
                                move |pane, _, _, cx| {
                                    pane.menu = None;
                                    pane.send(
                                        key.clone(),
                                        Change::Grant(name.clone(), grant.clone()),
                                        cx,
                                    );
                                },
                            ))
                        })
                        .collect()
                },
                cx,
            ))
    }

    /// Open the form that stores a secret variable for `agent`, on its own
    /// machine until another is chosen.
    pub(super) fn open_secret(
        &mut self,
        agent: &Agent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The form is drawn in the Secrets row, open while it is.
        self.fold = Some(Fold::Secrets);
        // The value field takes the keys as it is made: what had them
        // before gets them back when the form closes.
        if !self.in_field(window, cx) {
            self.return_focus = window.focused(cx);
        }
        let name = cx.new(|cx| NameField::bare("", window, cx));
        let value = cx.new(|cx| Masked::new(window, cx));
        let named =
            cx.subscribe_in(
                &name,
                window,
                |pane, _, event: &NameEvent, window, cx| match event {
                    NameEvent::Save => pane.submit_secret(window, cx),
                    NameEvent::Cancel => pane.close_secret(window, cx),
                    // Replace was offered for the name Core checked, so
                    // another name is checked anew.
                    NameEvent::Changed(_) => {
                        if let Some(form) = &mut pane.secret {
                            form.error = None;
                            form.sent = false;
                            form.exists = false;
                            form.replace = false;
                        }
                        cx.notify();
                    }
                },
            );
        let valued = cx.subscribe_in(
            &value,
            window,
            |pane, _, event: &masked::Event, window, cx| match event {
                masked::Event::Save => pane.submit_secret(window, cx),
                masked::Event::Cancel => pane.close_secret(window, cx),
            },
        );
        let focus = name.read(cx).focus.clone();
        self.secret = Some(SecretForm {
            agent: agent.name.clone(),
            name,
            value,
            machine: agent.machine.as_ref().map(|machine| machine.id.clone()),
            replace: false,
            exists: false,
            error: None,
            sent: false,
            _events: [named, valued],
        });
        if !matches!(self.machines, Some(Ok(_))) {
            self.read_machines(cx);
        }
        self.enter_field(focus, window, cx);
    }

    /// Read the profile's machines, which a new secret can be stored on.
    fn read_machines(&mut self, cx: &mut Context<Self>) {
        let connection = self.connection.clone();
        let read = cx
            .background_executor()
            .spawn(async move { connection.machines() });
        cx.spawn(async move |this, cx| {
            let machines = read
                .await
                .map_err(|_| "The profile's machines can't be read now.".to_owned());
            let _ = this.update(cx, |pane, cx| {
                pane.machines = Some(machines);
                cx.notify();
            });
        })
        .detach();
    }

    /// Send the secret the form holds. A failure keeps its name and
    /// machine; the value has left the field either way.
    pub(super) fn submit_secret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending.is_some() {
            return;
        }
        let Some(form) = &mut self.secret else { return };
        let name = form.name.read(cx).value().trim().to_owned();
        if name.is_empty() || !form.value.read(cx).takes() {
            form.error = Some("Type the secret's name and its value.".into());
            cx.notify();
            return;
        }
        let value = form.value.update(cx, |field, cx| {
            cx.notify();
            field.take()
        });
        form.error = None;
        form.sent = true;
        let secret = NewSecret {
            name,
            value,
            machine: form.machine.clone(),
            replace: form.replace,
        };
        let agent = form.agent.clone();
        self.leave_field(window, cx);
        self.send(
            "access-secret-add".into(),
            Change::Secret(agent, secret),
            cx,
        );
    }

    fn close_secret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_field(window, cx);
        self.secret = None;
    }

    /// The add-secret form: its name, its value, the machine it is stored
    /// on, Replace once Core said one exists, and why the last add
    /// failed.
    fn secret_form(&self, form: &SecretForm, agent: &Agent, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let machines = self.machines.as_ref().and_then(|read| read.as_ref().ok());
        let chosen = form.machine.as_deref();
        let machine_label = chosen
            .and_then(|id| {
                machines
                    .and_then(|list| list.iter().find(|m| m.id == id))
                    .map(|m| m.name.clone())
                    .or_else(|| model::machine_label(Some(id), None, agent.machine.as_ref()))
            })
            .unwrap_or_else(|| "its own machine".into());
        let machine_menu = self.with_menu(
            Menu::SecretMachine,
            dropdown("access-secret-machine".into(), machine_label, false),
            machines.is_some_and(|list| !list.is_empty()),
            |cx| {
                machines
                    .into_iter()
                    .flatten()
                    .map(|machine| {
                        let id = machine.id.clone();
                        let state = match machine.state {
                            MachineState::Online => "online",
                            MachineState::Offline => "offline",
                            MachineState::Unknown => "state not known",
                        };
                        ui::menu_item(
                            SharedString::from(format!("access-secret-machine-{id}")),
                            (chosen == Some(id.as_str()))
                                .then(|| ui::icon("check", t.size.icon, c.accent)),
                            machine.name.clone(),
                            Some(state.to_owned()),
                        )
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.menu = None;
                            if let Some(form) = &mut pane.secret
                                && form.machine.as_deref() != Some(id.as_str())
                            {
                                form.machine = Some(id.clone());
                                form.error = None;
                                form.sent = false;
                                form.exists = false;
                                form.replace = false;
                            }
                            cx.notify();
                        }))
                    })
                    .collect()
            },
            cx,
        );
        let add_label = if form.replace { "Replace" } else { "Add" };
        let mut panel = panel()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(
                        ui::field_frame(true)
                            .w(px(t.size.access_label * 2.0))
                            .h(px(t.size.chip + t.space.s2))
                            .child(hinted(&form.name, "NAME", cx)),
                    )
                    .child(div().flex_1().child(form.value.clone()))
                    .child(machine_menu),
            )
            .children(
                self.machines
                    .as_ref()
                    .and_then(|read| read.as_ref().err())
                    .map(|why| meta(why.clone())),
            )
            .children(form.error.clone().map(super::inline_error))
            .when(form.replace, |el| {
                el.child(meta(
                    "Replaces the secret of this name on that machine.".into(),
                ))
            });
        let replace = (form.exists && !form.replace).then(|| {
            ui::text_action("access-secret-replace", "Replace").on_click(cx.listener(
                |pane, _, _, cx| {
                    if let Some(form) = &mut pane.secret {
                        form.replace = true;
                        form.error = Some("Type the value again to replace it.".into());
                    }
                    cx.notify();
                },
            ))
        });
        panel = panel.child(
            buttons()
                .child(
                    self.busy(
                        ui::button("access-secret-submit", add_label, Button::Secondary)
                            .h(px(t.size.icon_button))
                            .on_click(cx.listener(|pane, _, window, cx| {
                                pane.submit_secret(window, cx);
                            })),
                    ),
                )
                .children(replace)
                .child(
                    ui::text_action("access-secret-cancel", "Cancel")
                        .on_click(cx.listener(|pane, _, window, cx| pane.close_secret(window, cx))),
                ),
        );
        panel.into_any_element()
    }

    /// Grants this version cannot fully read or change, or browser grants
    /// whose browser is absent from the read list: shown read-only so nothing
    /// on the agent's record is hidden.
    fn other_access(&self, agent: &Agent, model: &model::Model, cx: &Context<Self>) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let items = other_access_entries(agent, model);
        if items.is_empty() {
            return None;
        }
        let mut card = fold_card();
        for (at, entry) in items.iter().enumerate() {
            let (icon, label, machine, why) = match &entry.grant {
                Grant::Browser {
                    machine,
                    machine_name,
                    browser,
                } => (
                    "globe",
                    if browser.trim().is_empty() {
                        "Unnamed browser".to_owned()
                    } else {
                        browser.clone()
                    },
                    model::machine_label(
                        machine.as_deref(),
                        machine_name.as_deref(),
                        agent.machine.as_ref(),
                    ),
                    // Until the browsers are read, an unlisted one may be there.
                    if model.browsers_read {
                        "This version can't change this."
                    } else {
                        "Waiting for a fresh read."
                    },
                ),
                _ => (
                    "circle-help",
                    "Unrecognized grant".to_owned(),
                    None,
                    "This version can't change this.",
                ),
            };
            card = card.child(
                line(at == 0)
                    .pr(px(t.space.s12))
                    .child(ui::icon(icon, t.size.icon, c.muted))
                    .child(div().text_color(c.text).child(label))
                    .children(machine.map(ui::machine_chip))
                    .child(status_tag(entry))
                    .child(status_detail(self, cx, Some(entry)))
                    .child(ui::text(div().text_color(c.muted), &t.text.meta).child(why)),
            );
        }
        Some(card)
    }
}

/// Whether the Confinement card offers the Skip prompts control for `mode`.
pub(super) fn offers_skip_prompts(mode: Mode) -> bool {
    mode == Mode::Unsandboxed
}

/// Partition `agent`'s grants that belong in the read-only `OTHER ACCESS` section.
pub(super) fn other_access_entries<'a>(
    agent: &'a Agent,
    model: &'a model::Model,
) -> Vec<&'a GrantEntry> {
    let listed = |id: &str| model.browsers.items.iter().any(|b| b.id == id);
    model::grants(agent)
        .iter()
        .filter(|entry| match &entry.grant {
            Grant::Unknown => true,
            Grant::Browser { browser, .. } => !listed(browser),
            _ => false,
        })
        .collect()
}

/// A row's name in mono over its note.
fn two_lines(name: &str, note: String, selected: bool) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(t.space.s2 + 1.0))
        .child(
            ui::text(ui::mono(name.to_owned()), &t.text.status)
                .text_color(if selected { c.text } else { c.text_2 })
                .when(selected, |el| el.font_weight(t.text.row_selected.weight())),
        )
        .child(
            ui::text(
                div().overflow_hidden().text_ellipsis().text_color(c.muted),
                &t.text.meta,
            )
            .child(note),
        )
}

/// A labelled line, such as Role or Runs.
pub(super) fn labelled(first: bool, label: &'static str) -> Div {
    let t = tokens();
    line(first).child(
        div()
            .w(px(t.size.access_label))
            .flex_shrink_0()
            .child(label),
    )
}

/// What acting as the owner's account means for the agent: in full while
/// it does, and as one line while You can still be chosen.
fn personal_note(github: AgentGitHub) -> Div {
    use super::github::PERSONAL;
    let (t, c) = (tokens(), colors());
    let text = if github.mode == identity::Mode::Personal {
        PERSONAL.join(" ")
    } else {
        format!("With You: {}", PERSONAL.join(" "))
    };
    ui::text(
        div()
            .pl(px(t.space.s12 + t.size.access_label + t.space.s10))
            .pr(px(t.space.s8))
            .pb(px(t.space.s8))
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(text)
}

/// A choice drawn as the board's dropdown: what is chosen and the up-down
/// chevrons.
pub(super) fn dropdown(id: SharedString, value: String, mono: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.icon_button))
            .px(px(t.space.s8))
            .rounded(px(t.radius.icon_button))
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .text_color(c.text)
            .cursor_pointer()
            .when(mono, |el| el.font_family(t.font.mono.clone())),
        &t.text.status,
    )
    .child(value)
    .child(ui::icon("chevrons-up-down", t.size.icon - 2.0, c.muted))
}

/// A grant's status badge.
fn status_tag(entry: &GrantEntry) -> Div {
    let tone = match entry.status {
        GrantStatus::ActiveInLaunch => Tone::Done,
        GrantStatus::PathMissing | GrantStatus::RevocationPending => Tone::Attention,
        GrantStatus::Configured | GrantStatus::RecordedOnly | GrantStatus::Unknown => Tone::Quiet,
    };
    ui::tag(model::status_label(entry.status), tone).flex_shrink_0()
}

/// What Core says of a grant's status, filling the row's free space.
fn status_detail(pane: &Pane, cx: &Context<Pane>, entry: Option<&GrantEntry>) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .text_color(c.muted),
        &t.text.meta,
    )
    .children(
        entry
            .and_then(|entry| entry.status_detail.as_deref())
            .map(|value| selection::text(pane, value, cx)),
    )
}

/// What Core says of a Docker grant's status, then what Docker access risks.
pub(super) fn docker_note(entry: Option<&GrantEntry>) -> String {
    const RISK: &str = "Docker daemon access can weaken or bypass OS confinement.";
    match entry.and_then(|entry| entry.status_detail.as_deref()) {
        Some(detail) => format!("{detail} {RISK}"),
        None => RISK.to_owned(),
    }
}

/// An access this version doesn't know, which can't be changed here.
fn unknown_access() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s8))
        .child(ui::tag("Unknown", Tone::Quiet))
        .child(
            ui::text(div().text_color(c.muted), &t.text.meta)
                .child("This version can't change this."),
        )
}

/// A row's last cell: quiet text at its end, cut short to fit.
fn trailing_meta(text: impl IntoElement) -> Div {
    ui::text(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .flex()
            .justify_end()
            .text_color(colors().muted),
        &tokens().text.meta,
    )
    .child(text)
}

/// A note in the meta style.
pub(super) fn meta(text: String) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(div().text_color(c.muted), &t.text.meta).child(text)
}

/// A repository access level in words.
fn repository_label(access: RepositoryAccess) -> &'static str {
    match access {
        RepositoryAccess::Read => "Read",
        RepositoryAccess::ReadIssues => "Read + issues",
        RepositoryAccess::Write => "Write",
        RepositoryAccess::Unknown => "Unknown",
    }
}

/// A warning line across a card, in the attention tone.
fn attention(text: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .px(px(t.space.s12))
            .py(px(t.space.s8))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.attention_text),
        &t.text.meta,
    )
    .child(text)
}

/// A note at the end of a labelled line.
pub(super) fn end_meta(text: String) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        // Right-aligned text, so a narrow row cuts its end with an ellipsis.
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_right()
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(text)
}

/// The box under a line where a change is weighed before it is made.
fn panel() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_col()
        .gap(px(t.space.s6))
        .px(px(t.space.s12))
        .py(px(t.space.s8))
        .border_t(px(t.size.hairline))
        .border_color(c.line)
}

/// A panel's row of buttons.
fn buttons() -> Div {
    let t = tokens();
    div()
        .flex()
        .items_center()
        .gap(px(t.space.s8))
        .pt(px(t.space.s2))
}

fn mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Sandboxed => "Sandboxed",
        Mode::Unsandboxed => "Unsandboxed",
        Mode::Unknown => "Unknown",
    }
}

/// Whether the GitHub card offers "Add a repository" for `agent`.
pub(super) fn offers_add_repo(agent: &Agent) -> bool {
    agent.access.execution_access.reach != Reach::Unknown && agent.access.writable()
}

/// The space a row without a remove mark keeps, so access controls line up.
fn no_remove() -> Div {
    div().w(px(tokens().size.icon_button)).flex_shrink_0()
}

/// One row of the chosen agent's access, which opens in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fold {
    Runs,
    GitHub,
    Folders,
    Browsers,
    Secrets,
    /// Grants this version does not change, shown only when there are any.
    Other,
    Manages,
    Role,
}

impl Fold {
    const ALL: [Self; 8] = [
        Self::Runs,
        Self::GitHub,
        Self::Folders,
        Self::Browsers,
        Self::Secrets,
        Self::Other,
        Self::Manages,
        Self::Role,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Runs => "Runs",
            Self::GitHub => "GitHub",
            Self::Folders => "Folders",
            Self::Browsers => "Browsers",
            Self::Secrets => "Secrets",
            Self::Other => "Other",
            Self::Manages => "Manages",
            Self::Role => "Role",
        }
    }

    /// The row an add form for `adding` sits in.
    pub(super) fn of(adding: Adding) -> Self {
        match adding {
            Adding::Repository(_) => Self::GitHub,
            Adding::Folder(_) | Adding::ExternalFolder => Self::Folders,
        }
    }
}

/// How a closed row's summary reads: as held, as nothing, or as something
/// to keep an eye on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Summary {
    Plain,
    Quiet,
    Warm,
}

/// The words an agent's row in the list gives its mode; none for one that is
/// sandboxed now and from its next start. A session that runs unsandboxed
/// says so whatever is set, and a mode set that waits for a restart is said
/// as that, not as the one that runs.
pub(super) fn row_mode(
    confinement: agent_interface_roster::profiles::access::Confinement,
) -> Option<&'static str> {
    match (
        confinement.waiting(),
        confinement.waiting_unseen(),
        confinement.next,
    ) {
        (Some((Mode::Unsandboxed, _)), _, _) => Some("unsandboxed, sandboxed from next start"),
        (Some(_), _, _) | (None, Some(Mode::Unsandboxed), _) => Some("unsandboxed from next start"),
        (None, Some(_), _) => Some("sandboxed from next start"),
        (None, None, Some(Mode::Unsandboxed)) => Some("unsandboxed"),
        _ => None,
    }
}

/// What a closed row says the agent holds, in one line; none for a row
/// with nothing to show.
pub(super) fn fold_summary(
    fold: Fold,
    agent: &Agent,
    model: &model::Model,
    refreshing: bool,
) -> Option<(String, Summary)> {
    let access = &agent.access;
    let grants = model::grants(agent);
    let joined = |parts: Vec<String>, none: &str| {
        if parts.is_empty() {
            (none.to_owned(), Summary::Quiet)
        } else {
            (parts.join(", "), Summary::Plain)
        }
    };
    Some(match fold {
        Fold::Runs => runs_summary(agent, refreshing),
        Fold::GitHub => {
            let (reach, tone) = match &access.execution_access.reach {
                Reach::Profile { .. } => ("Every repository".to_owned(), Summary::Plain),
                // The grants its reach leaves out are counted too.
                Reach::Repositories { .. } => joined(
                    model::github_rows(agent)
                        .iter()
                        .map(|row| {
                            format!(
                                "{} ({})",
                                row.repo,
                                repository_label(row.access).to_lowercase()
                            )
                        })
                        .collect(),
                    "No repository",
                ),
                Reach::Unknown => ("Not known".to_owned(), Summary::Quiet),
            };
            let acts = match agent.github.map(|github| github.mode) {
                Some(identity::Mode::Bot) => " · acts as the bot",
                Some(identity::Mode::Personal) => " · acts as you",
                _ => "",
            };
            (format!("{reach}{acts}"), tone)
        }
        Fold::Folders => joined(
            grants
                .iter()
                .filter_map(|entry| match &entry.grant {
                    Grant::Folder { path, access, .. } => {
                        // A grant that isn't enforced says so.
                        let unenforced = match entry.status {
                            GrantStatus::ActiveInLaunch => None,
                            GrantStatus::Configured => Some("next launch"),
                            GrantStatus::RecordedOnly => Some("recorded only"),
                            GrantStatus::RevocationPending => Some("revocation pending"),
                            GrantStatus::PathMissing => Some("path missing"),
                            GrantStatus::Unknown => Some("status unknown"),
                        };
                        let access = match access {
                            Access::Read => Some("read"),
                            Access::Write => Some("write"),
                            Access::Unknown => None,
                        };
                        let notes: Vec<&str> = access.into_iter().chain(unenforced).collect();
                        Some(if notes.is_empty() {
                            path.clone()
                        } else {
                            format!("{path} ({})", notes.join(" · "))
                        })
                    }
                    _ => None,
                })
                .collect(),
            // Only a sandbox keeps an agent to its own folder. While what it
            // runs as is not known, the Runs row warns and this claims nothing.
            if access.live_mode == Some(Mode::Sandboxed)
                || (access.live_mode.is_none()
                    && access.mode == Mode::Sandboxed
                    && runs_summary(agent, refreshing).1 == Summary::Plain)
            {
                "Only its own folder"
            } else {
                "No folder grants"
            },
        ),
        Fold::Browsers if !model.browsers_read && model.browsers.items.is_empty() => {
            ("Not read yet".into(), Summary::Quiet)
        }
        Fold::Browsers => joined(
            grants
                .iter()
                .filter_map(|entry| match &entry.grant {
                    Grant::Browser { browser, .. } => model
                        .browsers
                        .items
                        .iter()
                        .find(|b| &b.id == browser)
                        .map(|b| b.name.clone()),
                    _ => None,
                })
                .chain(model.browsers.items.iter().filter_map(|browser| {
                    // Sites not read yet are not known to be none.
                    let Some(hosts) = model::site_hosts(model, agent, browser) else {
                        return model::site_by_site(browser)
                            .then(|| format!("{} · site by site", browser.name));
                    };
                    match hosts.len() {
                        0 => None,
                        1 => Some(format!("{} · 1 site", browser.name)),
                        n => Some(format!("{} · {n} sites", browser.name)),
                    }
                }))
                .collect(),
            "None",
        ),
        Fold::Secrets => {
            let docker = grants
                .iter()
                .any(|entry| matches!(entry.grant, Grant::Docker { .. }));
            let secrets = match model::secrets(agent) {
                0 => "No secret".to_owned(),
                1 => "1 secret".to_owned(),
                n => format!("{n} secrets"),
            };
            let tone = if docker {
                Summary::Warm
            } else if model::secrets(agent) > 0 {
                Summary::Plain
            } else {
                Summary::Quiet
            };
            (
                if docker {
                    format!("{secrets} · Docker")
                } else {
                    secrets
                },
                tone,
            )
        }
        Fold::Other => {
            let entries = other_access_entries(agent, model);
            let n = entries.len();
            if n == 0 {
                return None;
            }
            // Until the browsers are read, an unlisted one may be there.
            let unread = !model.browsers_read
                && entries
                    .iter()
                    .any(|entry| matches!(entry.grant, Grant::Browser { .. }));
            let what = if unread {
                "waiting for a fresh read"
            } else {
                "this version can't change"
            };
            (
                format!("{n} grant{} {what}", if n == 1 { "" } else { "s" }),
                Summary::Quiet,
            )
        }
        Fold::Manages => {
            let on = access.capabilities.values().filter(|on| **on).count();
            let capabilities = format!("{on} capabilit{}", if on == 1 { "y" } else { "ies" });
            match access.target_scope.kind {
                ScopeKind::None if on == 0 => ("No other agent".into(), Summary::Quiet),
                ScopeKind::None => (format!("No other agent · {capabilities}"), Summary::Plain),
                ScopeKind::Team => (
                    format!("The agents of its team · {capabilities}"),
                    Summary::Plain,
                ),
                ScopeKind::Profile => (
                    format!("Every agent in the profile · {capabilities}"),
                    Summary::Plain,
                ),
                ScopeKind::Unknown => ("Not known".into(), Summary::Quiet),
            }
        }
        Fold::Role => (
            format!(
                "{} · answers to {}",
                agent.role.map_or("No role", model::role_label),
                agent.superior.as_deref().unwrap_or("you")
            ),
            Summary::Plain,
        ),
    })
}

/// Label and description for the execution-mode row inside the Runs fold.
/// Uses "Next start" phrasing whenever a mode switch is pending, while
/// refreshing after a restart result, or when live evidence / `restart_context`
/// does not confirm the running mode matches the saved mode.
pub(super) fn confinement_mode_copy(agent: &Agent, refreshing: bool) -> (&'static str, String) {
    use agent_interface_roster::profiles::access::LaunchState;

    let access = &agent.access;
    let mode = access.mode;
    if mode == Mode::Unknown {
        return ("Mode", "This version can't change this.".to_owned());
    }
    let waiting = crate::desktop::agent_status::waiting_mode(access.confinement()).is_some();
    let has_live_fields = access.live_unsandboxed_skip_prompts.is_some()
        || access.skip_prompts_pending_until_restart.is_some();
    let next_start_only = waiting
        || refreshing
        || access.restart_context.as_deref().is_some_and(|ctx| {
            ctx.launch_state != LaunchState::Running
                || !ctx.has_identifiable_running_launch()
                || access.mode_pending_until_restart != Some(false)
                || access.live_mode != Some(mode)
        })
        || (access.restart_context.is_none()
            && has_live_fields
            && (access.mode_pending_until_restart != Some(false)
                || access.live_mode != Some(mode)));
    let reaches = match (mode, next_start_only) {
        (Mode::Sandboxed, false) => "OS-confined to its workspace and the grants below.".to_owned(),
        (Mode::Sandboxed, true) => {
            "From its next start, OS-confined to its workspace and the grants below.".to_owned()
        }
        (Mode::Unsandboxed, _) => {
            let lead = if next_start_only {
                "From its next start, runs"
            } else {
                "Runs"
            };
            match model::agent_machine_label(agent) {
                Some(machine) => format!("{lead} without OS confinement on {machine}."),
                None => format!("{lead} without OS confinement."),
            }
        }
        (Mode::Unknown, _) => "This version can't change this.".to_owned(),
    };
    (
        if next_start_only {
            "Next start"
        } else {
            "Mode"
        },
        reaches,
    )
}

fn live_skip_prompts_summary(
    access: &agent_interface_roster::profiles::access::AgentAccess,
) -> (String, Summary) {
    match (
        access.live_unsandboxed_skip_prompts,
        access.unsandboxed_skip_prompts,
        access.skip_prompts_pending_until_restart,
    ) {
        (Some(false), true, Some(true)) => (
            "Unsandboxed · asks now, skips prompts on next start".into(),
            Summary::Warm,
        ),
        (Some(true), false, Some(true)) => (
            "Unsandboxed · runs commands without asking now, asks on next start".into(),
            Summary::Warm,
        ),
        (Some(true), true, Some(false)) => (
            "Unsandboxed · runs commands without asking".into(),
            Summary::Warm,
        ),
        (Some(false), false, Some(false)) => (
            "Unsandboxed · asks before running commands".into(),
            Summary::Warm,
        ),
        (Some(false), false, Some(true)) => (
            "Unsandboxed · asks now, change pending".into(),
            Summary::Warm,
        ),
        (Some(true), true, Some(true)) => (
            "Unsandboxed · runs commands without asking, change pending".into(),
            Summary::Warm,
        ),
        _ => (
            "Unsandboxed · live skip-prompts state unknown".into(),
            Summary::Warm,
        ),
    }
}

/// Summary line for the Runs row. Displays live state only from `live_mode`
/// and `live_unsandboxed_skip_prompts`, and next-start settings only from
/// top-level `mode` and `unsandboxed_skip_prompts` (never from
/// `restart_context.mode`). Keeps legacy wording only when neither
/// `restart_context`, live skip-prompts fields, nor a refresh hold is active.
pub(super) fn runs_summary(agent: &Agent, refreshing: bool) -> (String, Summary) {
    use agent_interface_roster::profiles::access::LaunchState;

    let access = &agent.access;
    if let Some(waiting) = crate::desktop::agent_status::waiting_mode(access.confinement()) {
        return (waiting.into(), Summary::Warm);
    }
    let has_live_skip = access.live_unsandboxed_skip_prompts.is_some()
        || access.skip_prompts_pending_until_restart.is_some();
    let Some(ctx) = access.restart_context.as_deref() else {
        if has_live_skip && access.live_mode == Some(Mode::Unsandboxed) {
            return live_skip_prompts_summary(access);
        }
        if refreshing {
            return match access.mode {
                Mode::Sandboxed => (
                    "Sandboxed on next start · live state unknown".into(),
                    Summary::Warm,
                ),
                Mode::Unsandboxed if access.unsandboxed_skip_prompts => (
                    "Unsandboxed · skips prompts on next start (live state unknown)".into(),
                    Summary::Warm,
                ),
                Mode::Unsandboxed => (
                    "Unsandboxed · asks on next start (live state unknown)".into(),
                    Summary::Warm,
                ),
                Mode::Unknown => ("Live state unknown".into(), Summary::Quiet),
            };
        }
        return match access.mode {
            Mode::Sandboxed => ("Sandboxed".into(), Summary::Plain),
            Mode::Unsandboxed if access.unsandboxed_skip_prompts => (
                "Unsandboxed · runs commands without asking".into(),
                Summary::Warm,
            ),
            Mode::Unsandboxed => (
                "Unsandboxed · asks before running commands".into(),
                Summary::Warm,
            ),
            Mode::Unknown => ("Not known".into(), Summary::Quiet),
        };
    };
    if ctx.launch_state == LaunchState::Unknown
        || (ctx.launch_state == LaunchState::Running && !ctx.has_identifiable_running_launch())
    {
        return match access.mode {
            Mode::Sandboxed => (
                "Sandboxed on next start · live state unknown".into(),
                Summary::Warm,
            ),
            Mode::Unsandboxed if access.unsandboxed_skip_prompts => (
                "Unsandboxed · skips prompts on next start (live state unknown)".into(),
                Summary::Warm,
            ),
            Mode::Unsandboxed => (
                "Unsandboxed · asks on next start (live state unknown)".into(),
                Summary::Warm,
            ),
            Mode::Unknown => ("Live state unknown".into(), Summary::Quiet),
        };
    }
    if ctx.launch_state == LaunchState::Stopped {
        return match access.mode {
            Mode::Sandboxed => ("Sandboxed · next start".into(), Summary::Plain),
            Mode::Unsandboxed if access.unsandboxed_skip_prompts => (
                "Unsandboxed · skips prompts on next start".into(),
                Summary::Warm,
            ),
            Mode::Unsandboxed => ("Unsandboxed · asks on next start".into(), Summary::Warm),
            Mode::Unknown => ("Not known".into(), Summary::Quiet),
        };
    }
    if access.mode_pending_until_restart.is_none() {
        return match access.mode {
            Mode::Sandboxed => (
                "Sandboxed on next start · live mode unknown".into(),
                Summary::Warm,
            ),
            Mode::Unsandboxed => (
                "Unsandboxed on next start · live mode unknown".into(),
                Summary::Warm,
            ),
            Mode::Unknown => ("Live mode unknown".into(), Summary::Quiet),
        };
    }
    match access.live_mode {
        Some(Mode::Sandboxed) => ("Sandboxed".into(), Summary::Plain),
        Some(Mode::Unsandboxed) => live_skip_prompts_summary(access),
        Some(Mode::Unknown) | None => (
            match access.mode {
                Mode::Sandboxed => "Sandboxed on next start · live mode unknown".into(),
                Mode::Unsandboxed => "Unsandboxed on next start · live mode unknown".into(),
                Mode::Unknown => "Live mode unknown".into(),
            },
            Summary::Warm,
        ),
    }
}

/// Inline Skip prompts live-vs-next-start note inside the Runs fold.
pub(super) fn skip_prompts_state_note(
    access: &agent_interface_roster::profiles::access::AgentAccess,
    refreshing: bool,
) -> Option<&'static str> {
    use agent_interface_roster::profiles::access::LaunchState;

    let has_live_skip = access.live_unsandboxed_skip_prompts.is_some()
        || access.skip_prompts_pending_until_restart.is_some();
    if let Some(ctx) = access.restart_context.as_deref() {
        if ctx.launch_state == LaunchState::Stopped {
            return Some("Saved for the agent's next start.");
        }
        if ctx.launch_state == LaunchState::Unknown
            || (ctx.launch_state == LaunchState::Running && !ctx.has_identifiable_running_launch())
        {
            return Some(
                "Whether the running launch matches this Skip prompts setting is not known.",
            );
        }
    } else if !has_live_skip {
        return refreshing.then_some(
            "Whether the running launch matches this Skip prompts setting is not known.",
        );
    }
    match (
        access.live_unsandboxed_skip_prompts,
        access.unsandboxed_skip_prompts,
        access.skip_prompts_pending_until_restart,
    ) {
        (Some(false), true, Some(true)) => Some(
            "Running launch still asks before running commands. Skip prompts will turn on at next restart.",
        ),
        (Some(true), false, Some(true)) => Some(
            "Running launch still runs commands without asking. Skip prompts will turn off at next restart.",
        ),
        (None, _, Some(true)) => {
            Some("This Skip prompts change waits for a restart; current launch state is not known.")
        }
        (_, _, Some(true)) => Some("This Skip prompts change waits for the agent to restart."),
        (None, _, _) | (_, _, None) => {
            Some("Whether the running launch matches this Skip prompts setting is not known.")
        }
        _ => None,
    }
}
