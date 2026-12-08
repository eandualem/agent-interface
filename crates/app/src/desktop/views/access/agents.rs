//! Board A: the agents grouped by role, and the chosen agent's place and
//! access, one section per kind, each with its changes.
use super::{Adding, Change, Menu, Pane, Shown, line, model, section};
use crate::desktop::{
    components::{self as ui, Button, Tone},
    design::{colors, tokens},
    views::connections::hinted,
};
use agent_interface_roster::profiles::{
    access::{Access, Agent, Grant, Mode, Reach, Role, Source},
    github_identity::{self as identity, AgentGitHub},
};
use gpui::{AnyElement, Context, Div, SharedString, Stateful, div, prelude::*, px};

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
            .child(self.header(
                "shield",
                "Access",
                |profile| format!("what each agent in {profile} may reach, and who is above whom"),
                cx,
            ))
            .child(self.toolbar(model, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.list(model, cx))
                    .child(self.detail(model, cx)),
            )
    }

    /// A header of the pane's views: its icon and title, what it shows of
    /// this profile, by the profile's name, when it was read, and the tabs
    /// between the agents, the requests and the browsers.
    pub(super) fn header(
        &self,
        icon: &str,
        title: &'static str,
        subtitle: impl FnOnce(&str) -> String,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = colors();
        let profile = self.profile_name.as_deref().unwrap_or("this profile");
        // The new browser sheet keeps the pane until it is saved or cancelled.
        let sheet = self.shown == Shown::Browsers && self.browsing.new.is_some();
        // The new browser sheet keeps the pane until Save or Cancel.
        let leave = (!sheet).then(|| {
            ui::icon_button("access-leave", "layout-grid")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(super::super::Leave)))
        });
        ui::view_header_led(leave, icon, title)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(c.muted)
                    .child(subtitle(profile)),
            )
            // In a narrow pane the read time gives way before the tabs.
            .children(self.live_note().map(|note| {
                note.flex_shrink(1.0)
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
            }))
            .when(!sheet, |el| el.child(self.tabs(cx)))
    }

    /// The tabs between the agents, the requests, with how many wait, and
    /// the browsers, with how many there are.
    fn tabs(&self, cx: &mut Context<Self>) -> Div {
        let c = colors();
        let (waiting, browsers) = self.model.as_ref().map_or((0, 0), |model| {
            let (on_you, on_agent) = model::waiting(&model.pending);
            (on_you.len() + on_agent.len(), model.browsers.items.len())
        });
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
            // Waiting requests draw the eye from every view.
            .when(shown == Shown::Requests && waiting > 0, |el| {
                el.text_color(c.accent_text)
            })
            .on_click(cx.listener(move |pane, _, window, cx| {
                // The tab lists every agent's requests, whichever one an
                // agent card's Review chose.
                if shown == Shown::Requests {
                    pane.agent_filter = None;
                    pane.card = None;
                    pane.tab = super::requests::Tab::Waiting;
                }
                pane.show(shown, window, cx)
            }))
        };
        ui::segments()
            .child(tab(Shown::Agents, "Agents", 0))
            .child(tab(Shown::Requests, "Requests", waiting))
            .child(tab(Shown::Browsers, "Browsers", browsers))
    }

    fn toolbar(&self, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let agents = &model.overview.agents;
        let chips = model::Filter::ALL.into_iter().map(|filter| {
            let label = match filter {
                model::Filter::All => "All",
                model::Filter::AboveOthers => "Above others",
                model::Filter::Browser => "Uses a browser",
                model::Filter::Unsandboxed => "Unsandboxed",
            };
            ui::chip(
                SharedString::from(format!("access-filter-{label}")),
                format!("{label} · {}", filter.count(agents)),
                self.filter == filter,
            )
            .on_click(cx.listener(move |pane, _, _, cx| {
                pane.filter = filter;
                cx.notify();
            }))
        });
        ui::view_toolbar()
            .child(
                ui::field_frame(false)
                    .w(px(t.size.access_filter))
                    .h(px(t.size.chip + t.space.s2))
                    .child(ui::icon("search", t.size.icon - 1.0, c.muted))
                    .child(hinted(&self.query, "Filter agents", cx)),
            )
            .children(chips)
    }

    fn list(&self, model: &model::Model, cx: &mut Context<Self>) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let query = self.query.read(cx).value().to_owned();
        let groups = model::matching(&model.overview, self.filter, &query);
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
            .w(px(t.size.access_list))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(t.size.hairline))
            .px(px(t.space.s8))
            .py(px(t.space.s6))
            .border_r(px(t.size.hairline))
            .border_color(c.line)
            .overflow_y_scroll();
        let asks_map = model::asks_by_agent(&model.pending);
        let asks_for = |name: &str| asks_map.get(name).copied().unwrap_or(0);
        let mut first = true;
        if !groups.orchestrators.is_empty() {
            list = list.child(heading(
                "ORCHESTRATORS",
                format!("{} · above every other agent", groups.orchestrators.len()),
                first,
            ));
            first = false;
            list = list.children(
                groups
                    .orchestrators
                    .iter()
                    .map(|a| self.agent_row(a, asks_for(&a.name), cx)),
            );
        }
        if !groups.coordinators.is_empty() {
            list = list.child(heading(
                "COORDINATORS",
                format!(
                    "{} · above the agents under them",
                    groups.coordinators.len()
                ),
                first,
            ));
            first = false;
            list = list.children(
                groups
                    .coordinators
                    .iter()
                    .map(|a| self.agent_row(a, asks_for(&a.name), cx)),
            );
        }
        if !groups.main.is_empty() {
            list = list.child(heading("MAIN AGENTS", groups.main.len().to_string(), first));
            first = false;
            let (main, asking_or_running) =
                model::by_attention(&groups.main, &model.pending, |name| {
                    self.agents.get(name).online
                });
            // Only agents that neither ask nor run are folded away, and never
            // while filtering or the chosen one.
            let chosen = self
                .selected
                .as_deref()
                .and_then(|name| main.iter().position(|a| a.name == name))
                .map_or(0, |at| at + 1);
            let shown = if self.all_main || !query.trim().is_empty() {
                main.len()
            } else {
                MAIN_SHOWN.max(asking_or_running).max(chosen)
            };
            list = list.children(
                main.iter()
                    .take(shown)
                    .map(|a| self.agent_row(a, asks_for(&a.name), cx)),
            );
            let more = main.len().saturating_sub(shown);
            if more > 0 {
                list = list.child(
                    ui::row("access-more-main", false)
                        .h(px(t.size.row))
                        .pl(px(t.space.s10 + t.size.access_mark + t.space.s8))
                        .text_color(c.text_2)
                        .child(ui::text(div().flex_1(), &t.text.meta).child(format!(
                            "Show {more} more agent{}",
                            if more == 1 { "" } else { "s" }
                        )))
                        .child(ui::icon("chevron-right", t.size.icon - 1.0, c.muted))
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
            list = list.children(
                groups
                    .reviewers
                    .iter()
                    .map(|a| self.agent_row(a, asks_for(&a.name), cx)),
            );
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
                    list = list.children(
                        swarm
                            .members
                            .iter()
                            .map(|a| self.agent_row(a, asks_for(&a.name), cx)),
                    );
                }
            }
        }
        list
    }

    fn row_frame(&self, id: SharedString, selected: bool) -> Stateful<Div> {
        let t = tokens();
        ui::row(id, selected)
            .h(px(t.size.access_row))
            .px(px(t.space.s8))
    }

    fn agent_row(&self, agent: &Agent, asks: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let selected = self.selected.as_deref() == Some(agent.name.as_str());
        let secrets = model::secrets(agent);
        let browsers = model::browsers(agent);
        let name = agent.name.clone();
        let count = |icon: &'static str, n: usize| {
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s2 + 1.0))
                .child(ui::icon(icon, t.size.icon - 2.0, c.muted))
                .child(n.to_string())
        };
        self.row_frame(
            SharedString::from(format!("access-agent-{}", agent.name)),
            selected,
        )
        .child(ui::agent_mark(&agent.name, t.size.access_mark))
        .child(two_lines(
            &agent.name,
            format!(
                "{} · {}",
                model::answers_to(agent),
                model::reach_label(&agent.reach)
            ),
            selected,
        ))
        .when(asks > 0, |row| {
            row.child(
                ui::text(
                    div().flex_shrink_0().text_color(c.accent_text),
                    &t.text.meta,
                )
                .child(format!("asks {asks}")),
            )
        })
        .when(agent.mode == Mode::Unsandboxed, |row| {
            // Board A's chip on a row: smaller than a tag elsewhere, so the
            // name keeps its room beside the counts.
            row.child(
                ui::tag("unsandboxed", Tone::Quiet)
                    .flex()
                    .items_center()
                    .h(px(t.size.keycap))
                    .px(px(t.space.s6))
                    .text_size(t.text.key.size()),
            )
        })
        .when(browsers + secrets > 0, |row| {
            row.child(
                ui::text(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(t.space.s8))
                        .text_color(c.muted),
                    &t.text.meta,
                )
                .when(browsers > 0, |el| el.child(count("globe", browsers)))
                .when(secrets > 0, |el| el.child(count("lock", secrets))),
            )
        })
        .on_click(cx.listener(move |pane, _, window, cx| {
            if pane.selected.as_deref() != Some(name.as_str()) {
                pane.save_add_draft(cx);
                pane.selected = Some(name.clone());
                pane.newest_due = true;
                pane.read_newest(cx);
                pane.menu = None;
                pane.adding = None;
                pane.active_add_gen = 0;
                pane.add_error = None;
                pane.notice = None;
                pane.restore_add_draft_for_agent(cx);
                pane.leave_field(window, cx);
            }
            cx.notify();
        }))
    }

    fn detail(&self, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let Some(agent) = self.selected.as_deref().and_then(|name| model.agent(name)) else {
            return div().flex_1();
        };
        let chain = model::chain(&model.overview.agents, &agent.name);
        let mut above = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s4 + 1.0))
            .text_color(c.muted)
            .child("answers to");
        for name in &chain {
            above = above
                .child(ui::mono(name.clone()).text_color(c.text_2))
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
                .pl(px(t.space.s24))
                .pr(px(t.space.s16))
                .border_b(px(t.size.hairline))
                .border_color(c.line)
                .overflow_hidden()
                .whitespace_nowrap(),
            &t.text.meta,
        )
        .child(ui::agent_mark(&agent.name, t.size.access_mark_large))
        .child(ui::text(
            ui::mono(agent.name.clone()).text_color(c.text),
            &t.text.empty_title,
        ))
        .children(agent.role.map(|role| ui::pill(model::role_label(role))))
        .children(model::agent_machine_label(agent).map(ui::machine_chip))
        .child(above);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(header)
            .children(self.notice_band(cx))
            .child(
                div()
                    .id(SharedString::from(format!("access-detail-{}", agent.name)))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s16))
                    .px(px(t.space.s24))
                    .pt(px(t.space.s16))
                    .pb(px(t.space.s20))
                    .child(self.role_and_place(agent, model, cx))
                    .child(self.confinement(agent, cx))
                    .child(self.github(agent, cx))
                    .child(self.browsers_section(agent, model, cx))
                    .child(self.folders(agent, cx))
                    .child(self.secrets_and_docker(agent, cx))
                    .children(self.other_access(agent, &model.browsers.items)),
            )
            .child(ui::note_footer(
                "Changes save to Agent Backbone immediately.",
                format!("backbone access show {}", agent.name),
            ))
    }

    /// A control, dimmed while its change is under way.
    pub(super) fn busy<E: Styled>(&self, key: &str, element: E) -> E {
        if self.sending.as_deref() == Some(key) {
            element.opacity(colors().pane_dim)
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
                            .id(SharedString::from(format!("access-menu-{menu:?}")))
                            .absolute()
                            .top(px(t.size.icon_button + t.space.s4))
                            // The More menu's button is at the right edge.
                            .when(menu == Menu::BrowserMore, |el| el.right_0())
                            .when(menu != Menu::BrowserMore, |el| el.left_0())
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

    fn role_and_place(&self, agent: &Agent, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let superior = agent.superior.clone();
        if agent.role == Some(Role::Unknown) {
            let superior_value = match &superior {
                Some(name) => ui::text(ui::mono(name.clone()).text_color(c.text), &t.text.status),
                None => ui::text(div().text_color(c.text).child("you"), &t.text.status),
            };
            return section(
                "ROLE AND PLACE",
                None,
                ui::group_card()
                    .child(
                        labelled(true, "Role")
                            .child(ui::tag(model::role_label(Role::Unknown), Tone::Quiet))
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
                                .child("This version can't change this."),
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
                            .child("This version can't change this."),
                        ),
                    ),
            );
        }
        let role_text = match agent.role {
            Some(role) => model::role_label(role),
            None => "No role",
        };
        let role_row = labelled(true, "Role").child(self.with_menu(
            Menu::Role,
            self.busy(
                "access-role",
                dropdown("access-role".into(), role_text.into(), false),
            ),
            true,
            |cx| {
                Role::ALL
                    .into_iter()
                    .map(|choice| {
                        let (name, superior) = (agent.name.clone(), superior.clone());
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
                                pane.send(
                                    "access-role".into(),
                                    Change::Place(name.clone(), choice, superior.clone()),
                                    cx,
                                );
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
                self.busy(
                    "access-superior",
                    dropdown(
                        "access-superior".into(),
                        superior.clone().unwrap_or_else(|| "you".into()),
                        superior.is_some(),
                    ),
                ),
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
        section(
            "ROLE AND PLACE",
            None,
            ui::group_card().child(role_row).child(superior_row),
        )
    }

    fn confinement(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let c = colors();
        let reaches = match agent.mode {
            Mode::Sandboxed => "OS-confined to its workspace and the grants below.".to_owned(),
            Mode::Unsandboxed => match model::agent_machine_label(agent) {
                Some(machine) => format!("Runs without OS confinement on {machine}."),
                None => "Runs without OS confinement.".to_owned(),
            },
            Mode::Unknown => "This version can't change this.".to_owned(),
        };
        let control: AnyElement = if agent.mode == Mode::Unknown {
            ui::tag("Unknown", Tone::Quiet).into_any_element()
        } else {
            let segment = |mode: Mode, label: &'static str| {
                let name = agent.name.clone();
                let on = agent.mode == mode;
                ui::segment(
                    SharedString::from(format!("access-mode-{label}")),
                    label,
                    on,
                )
                .on_click(cx.listener(move |pane, _, _, cx| {
                    if !on {
                        pane.send("access-mode".into(), Change::Mode(name.clone(), mode), cx);
                    }
                }))
            };
            self.busy(
                "access-mode",
                ui::segments()
                    .child(segment(Mode::Sandboxed, "Sandboxed"))
                    .child(segment(Mode::Unsandboxed, "Unsandboxed")),
            )
            .into_any_element()
        };
        section(
            "CONFINEMENT",
            Some("whether the OS confines this agent".into()),
            ui::group_card().child(
                labelled(true, "Runs").child(control).child(
                    ui::text(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .flex()
                            .justify_end()
                            .text_color(c.muted),
                        &tokens().text.meta,
                    )
                    .child(reaches),
                ),
            ),
        )
    }

    /// Read and Write as a segmented control. With `grant`, choosing the
    /// other access grants it again at that access, which replaces it.
    fn access_segments(
        &self,
        id: &str,
        access: Access,
        grant: Option<(String, Grant)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        if access == Access::Unknown {
            return div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s8))
                .child(ui::tag("Unknown", Tone::Quiet))
                .child(
                    ui::text(div().text_color(c.muted), &t.text.meta)
                        .child("This version can't change this."),
                );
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
                            Grant::Repository { repo, .. } => Grant::Repository {
                                repo,
                                access: choice,
                            },
                            Grant::Folder { machine, path, .. } => Grant::Folder {
                                machine,
                                machine_name: None,
                                path,
                                access: choice,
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
            id,
            ui::segments()
                .child(segment(Access::Read, "Read"))
                .child(segment(Access::Write, "Write")),
        )
    }

    /// The mark that takes `grant` away from the agent `name`.
    fn remove(
        &self,
        key: String,
        name: &str,
        grant: Grant,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let name = name.to_owned();
        let id = format!("{key}-remove");
        let busy = key.clone();
        self.busy(
            &busy,
            ui::icon_button(SharedString::from(id), "x").on_click(cx.listener(
                move |pane, _, _, cx| {
                    pane.send(key.clone(), Change::Revoke(name.clone(), grant.clone()), cx);
                },
            )),
        )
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
        let adding = match self.adding {
            Some(Adding::Repository(access)) if repository => Some(access),
            Some(Adding::Folder(access)) if !repository => Some(access),
            _ => None,
        };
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
        let make = move |access: Access| {
            if repository {
                Adding::Repository(access)
            } else {
                Adding::Folder(access)
            }
        };
        let row = match adding {
            None => line
                .child(label)
                .cursor_pointer()
                .hover(|el| el.bg(colors().hover))
                .on_click(cx.listener(move |pane, _, window, cx| {
                    pane.start_add(make(Access::Read), window, cx);
                })),
            Some(access) => {
                let segment = |choice: Access, label: &'static str| {
                    ui::segment(
                        SharedString::from(format!("{id}-{label}")),
                        label,
                        access == choice,
                    )
                    .on_click(cx.listener(move |pane, _, window, cx| {
                        pane.start_add(make(choice), window, cx);
                    }))
                };
                line.child(
                    ui::field_frame(true)
                        .flex_1()
                        .h(px(t.size.chip + t.space.s2))
                        .child(hinted(&self.add_field, hint, cx)),
                )
                .child(
                    ui::segments()
                        .child(segment(Access::Read, "Read"))
                        .child(segment(Access::Write, "Write")),
                )
                .child(
                    self.busy(
                        "access-add",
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

    /// Look up this installation's machine name from Backbone's reported records.
    pub(super) fn local_machine_name<'a>(&self, model: &'a model::Model) -> Option<&'a str> {
        let local_id = self.connection.identity().installation_id.trim();
        if local_id.is_empty() {
            return None;
        }
        model
            .overview
            .agents
            .iter()
            .filter_map(|a| a.machine.as_ref())
            .find(|m| m.id.trim() == local_id && !m.name.trim().is_empty())
            .map(|m| m.name.trim())
            .or_else(|| {
                model
                    .browsers
                    .items
                    .iter()
                    .find(|b| {
                        b.machine.trim() == local_id
                            && b.machine_name
                                .as_deref()
                                .is_some_and(|n| !n.trim().is_empty())
                    })
                    .and_then(|b| b.machine_name.as_deref().map(str::trim))
            })
    }

    /// Whether a request's effective machine is positively verified by machine
    /// ID to be this installation's own machine: grant machine ID when present,
    /// else false when the grant names only a display name, else agent machine
    /// ID when `overview_fresh`. Never matches display names or assumes omitted
    /// machines are local.
    pub(super) fn request_on_this_machine(
        &self,
        grant_machine: Option<&str>,
        grant_machine_name: Option<&str>,
        agent_machine: Option<&agent_interface_roster::Machine>,
        overview_fresh: bool,
    ) -> bool {
        let local_id = self.connection.identity().installation_id.trim();
        if local_id.is_empty() {
            return false;
        }
        if let Some(id) = grant_machine.map(str::trim).filter(|id| !id.is_empty()) {
            return id == local_id;
        }
        if grant_machine_name
            .map(str::trim)
            .is_some_and(|name| !name.is_empty())
        {
            return false;
        }
        overview_fresh
            && agent_machine.is_some_and(|m| !m.id.trim().is_empty() && m.id.trim() == local_id)
    }

    fn github(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let note = match &agent.reach {
            Reach::Profile { .. } => {
                "every repository, through the profile's GitHub connection".to_owned()
            }
            Reach::Repositories { .. } => format!(
                "{}, through the profile's GitHub connection",
                model::reach_label(&agent.reach)
            ),
            Reach::Unknown => "what it reaches is not known".to_owned(),
        };
        let rows = model::github_rows(agent);
        let mut card = ui::group_card();
        let reach_unknown = agent.reach == Reach::Unknown;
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
            } = row;
            let key = format!("access-repo-{repo}");
            let unknown_access = *access == Access::Unknown
                || grant.as_ref().is_some_and(|g| !model::grant_readable(g));
            let unknown_source = *source == Source::Unknown;
            let read_only = reach_unknown || unknown_access || unknown_source;
            // Only a granted access can be changed here; its own repository's
            // and its role's follow from what the agent is.
            let changeable = (!read_only)
                .then(|| grant.clone().filter(|_| *source == Source::Grant))
                .flatten();
            card = card.child(
                line(!has_rows)
                    .child(ui::icon("git-branch", t.size.icon, c.muted))
                    .child(ui::text(
                        ui::mono(repo.clone()).text_color(c.text),
                        &t.text.status,
                    ))
                    .when(*source == Source::OwnRepository, |el| {
                        el.child(ui::tag("its own repository", Tone::Quiet))
                    })
                    .child(div().flex_1())
                    .child(self.access_segments(
                        &key,
                        if unknown_access {
                            Access::Unknown
                        } else {
                            *access
                        },
                        changeable.map(|grant| (agent.name.clone(), grant)),
                        cx,
                    ))
                    .when(!unknown_access && (reach_unknown || unknown_source), |el| {
                        el.child(
                            ui::text(div().text_color(c.muted), &t.text.meta)
                                .child("This version can't change this."),
                        )
                    })
                    .child(match grant {
                        Some(grant) if !read_only => self
                            .remove(key.clone(), &agent.name, grant.clone(), cx)
                            .into_any_element(),
                        _ => no_remove().into_any_element(),
                    }),
            );
            has_rows = true;
        }
        let card = if reach_unknown {
            card
        } else {
            card.child(self.add_line(!has_rows, true, cx))
        };
        section("GITHUB", Some(note), card)
    }

    /// Who the agent `name` acts as on GitHub: the profile's default, or
    /// set apart from it as the bot or as you. What Backbone refuses shows
    /// above.
    fn acts_as(
        &self,
        name: &str,
        github: AgentGitHub,
        read_only: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = colors();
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
                        &tokens().text.meta,
                    )
                    .child("This version can't change this."),
                );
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
                    "access-github-identity",
                    ui::segments()
                        .child(segment(None, "Default"))
                        .child(segment(Some(identity::Mode::Bot), "Bot"))
                        .child(segment(Some(identity::Mode::Personal), "You")),
                ),
            )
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
                    &tokens().text.meta,
                )
                .child(model::acts_as_label(github)),
            )
    }

    /// The agent's waiting requests for a browser, each with the way to
    /// answer it, then one row per named browser, its switch giving it to
    /// the agent or taking it away; with neither, the way to make one.
    fn browsers_section(&self, agent: &Agent, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let items = &model.browsers.items;
        let asks = model::browser_asks(&model.pending, &agent.name);
        let now = chrono::Local::now().fixed_offset();
        let mut card = ui::group_card();
        for (at, request) in asks.iter().enumerate() {
            let Grant::Browser {
                browser,
                machine,
                machine_name,
            } = &request.grant
            else {
                continue;
            };
            let actionable_req = model::request_actionable(request);
            let actionable = model.pending_fresh && actionable_req;
            let named = browser
                .as_ref()
                .and_then(|id| items.iter().find(|b| &b.id == id));
            let label = named
                .map(|b| b.name.clone())
                .or_else(|| browser.clone())
                .unwrap_or_else(|| "a browser".into());
            let request_machine = model::machine_label(
                machine.as_deref(),
                machine_name.as_deref(),
                agent.machine.as_ref(),
            );
            // A browser asked for on this machine that is not there yet is
            // made from here, as the requests view makes it.
            let missing = browser.clone().filter(|_| {
                actionable
                    && model.browsers_read
                    && named.is_none()
                    && self.request_on_this_machine(
                        machine.as_deref(),
                        machine_name.as_deref(),
                        agent.machine.as_ref(),
                        model.overview_fresh,
                    )
            });
            let key = SharedString::from(format!("access-browser-ask-{}", request.id));
            let name = agent.name.clone();
            let request_id = request.id;
            let trailing: AnyElement = if !actionable_req {
                ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta)
                    .child("This version can't change this.")
                    .into_any_element()
            } else if !model.pending_fresh {
                ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta)
                    .child("Waiting for a fresh read.")
                    .into_any_element()
            } else {
                match missing {
                    Some(id) => ui::button(key, "Make it", Button::Secondary)
                        .h(px(t.size.icon_button))
                        .on_click(cx.listener(move |pane, _, window, cx| {
                            pane.start_new(
                                Some((id.clone(), vec![(name.clone(), request_id)])),
                                window,
                                cx,
                            );
                        })),
                    None => ui::button(key, "Review", Button::Secondary)
                        .h(px(t.size.icon_button))
                        .on_click(cx.listener(move |pane, _, window, cx| {
                            pane.agent_filter = Some(name.clone());
                            pane.tab = super::requests::Tab::Waiting;
                            // The keys act on a card of this agent's, once chosen.
                            pane.card = None;
                            pane.show(Shown::Requests, window, cx);
                        })),
                }
                .flex_shrink_0()
                .into_any_element()
            };
            card = card.child(
                line(at == 0)
                    .pr(px(t.space.s12))
                    .child(ui::icon("clock", t.size.icon, c.accent_text))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(c.text)
                            .child(format!("asks to use {label}")),
                    )
                    .children(request_machine.map(ui::machine_chip))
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
                        .child(request.reason.trim().to_owned()),
                    )
                    .child(trailing),
            );
        }
        if items.is_empty() {
            // Until the browsers are read, none listed does not mean none.
            if !model.browsers_read {
                if asks.is_empty() {
                    card = card.child(
                        line(true)
                            .text_color(c.muted)
                            .child("The browsers have not been read yet."),
                    );
                }
                let note = (!asks.is_empty()).then(|| match asks.len() {
                    1 => "1 request waits".to_owned(),
                    n => format!("{n} requests wait"),
                });
                return section("BROWSERS", note, card);
            }
            card = card.child(
                line(asks.is_empty())
                    .pr(px(t.space.s12))
                    .child(ui::icon("globe", t.size.icon, c.muted))
                    .child(div().flex_1().text_color(c.muted).child("No browsers yet."))
                    .child(
                        ui::button("access-browser-first", "New browser", Button::Secondary)
                            .h(px(t.size.icon_button))
                            .on_click(cx.listener(|pane, _, window, cx| {
                                pane.start_new(None, window, cx);
                            })),
                    ),
            );
            let note = match asks.len() {
                0 => "none yet".to_owned(),
                1 => "1 request waits".to_owned(),
                n => format!("{n} requests wait"),
            };
            return section("BROWSERS", Some(note), card);
        }
        let mut given = 0;
        for (at, browser) in items.iter().enumerate() {
            let granted = agent
                .grants
                .iter()
                .find(|grant| super::browsers::names(grant, &browser.id))
                .cloned();
            given += usize::from(granted.is_some());
            let note = super::browsers::row_note(
                model.newest.get(&browser.id),
                &agent.name,
                browser,
                &now,
            );
            let key = format!("access-browser-switch-{}", browser.id);
            let change = match granted.clone() {
                Some(grant) => Change::Revoke(agent.name.clone(), grant),
                None => Change::Grant(
                    agent.name.clone(),
                    super::browsers::browser_grant(None, browser),
                ),
            };
            let switch_key = key.clone();
            let (effective_id, effective_name) = match &granted {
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
            card = card.child(
                line(at == 0 && asks.is_empty())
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
                    .child(div().flex_1())
                    .child(ui::text(div().text_color(c.muted), &t.text.meta).child(note))
                    .child(self.busy(
                        &key,
                        ui::switch(SharedString::from(key.clone()), granted.is_some()).on_click(
                            cx.listener(move |pane, _, _, cx| {
                                pane.send(switch_key.clone(), change.clone(), cx);
                            }),
                        ),
                    )),
            );
        }
        let note = format!(
            "{given} of {} named browser{}",
            items.len(),
            if items.len() == 1 { "" } else { "s" }
        );
        section("BROWSERS", Some(note), card).child(
            ui::text(div().px(px(t.space.s2)).text_color(c.muted), &t.text.meta).child(
                "Lets this agent use these signed-in Chrome profiles. An agent holding a \
                     browser can act in its signed-in sessions.",
            ),
        )
    }

    fn folders(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let mut card = ui::group_card();
        let mut first = true;
        for grant in &agent.grants {
            let Grant::Folder {
                machine,
                machine_name,
                path,
                access,
            } = grant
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
                        ui::mono(path.clone()).text_color(c.text),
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
                    .child(div().flex_1())
                    .child(self.access_segments(
                        &key,
                        *access,
                        (!unknown_access).then(|| (agent.name.clone(), grant.clone())),
                        cx,
                    ))
                    .child(if unknown_access {
                        no_remove().into_any_element()
                    } else {
                        self.remove(key.clone(), &agent.name, grant.clone(), cx)
                            .into_any_element()
                    }),
            );
            first = false;
        }
        section(
            "FOLDERS",
            Some("beyond its own folder".into()),
            card.child(self.add_line(first, false, cx)),
        )
    }

    fn secrets_and_docker(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let mut rows: Vec<AnyElement> = Vec::new();
        for grant in &agent.grants {
            let (label, id, name) = match grant {
                Grant::SecretVariable {
                    machine,
                    machine_name,
                    name,
                } => (name, machine, machine_name),
                Grant::SecretFile {
                    machine,
                    machine_name,
                    path,
                } => (path, machine, machine_name),
                _ => continue,
            };
            let key = format!(
                "access-secret-{}-{label}",
                id.as_deref().unwrap_or_default()
            );
            let (agent_name, revoked) = (agent.name.clone(), grant.clone());
            let switch_key = key.clone();
            let machine_chip =
                model::grant_machine_chip_label(id.as_deref(), name.as_deref(), agent)
                    .map(ui::machine_chip);
            rows.push(
                line(rows.is_empty())
                    .pr(px(t.space.s12))
                    .child(ui::icon("lock", t.size.icon, c.muted))
                    .child(ui::text(
                        ui::mono(label.clone()).text_color(c.text),
                        &t.text.status,
                    ))
                    // The section names the agent's machine; other machines carry their chip.
                    .children(machine_chip)
                    .child(div().flex_1())
                    .child(self.busy(
                        &key,
                        ui::switch(SharedString::from(key.clone()), true).on_click(cx.listener(
                            move |pane, _, _, cx| {
                                pane.send(
                                    switch_key.clone(),
                                    Change::Revoke(agent_name.clone(), revoked.clone()),
                                    cx,
                                );
                            },
                        )),
                    ))
                    .into_any_element(),
            );
        }
        // One row per Docker grant, each taken away by its switch; with none,
        // one row whose switch grants it on the agent's own machine.
        let dockers: Vec<Option<Grant>> = {
            let granted: Vec<Option<Grant>> = agent
                .grants
                .iter()
                .filter(|grant| matches!(grant, Grant::Docker { .. }))
                .cloned()
                .map(Some)
                .collect();
            if granted.is_empty() {
                vec![None]
            } else {
                granted
            }
        };
        for docker in dockers {
            let (id, name) = match &docker {
                Some(Grant::Docker {
                    machine,
                    machine_name,
                }) => (machine.clone(), machine_name.clone()),
                _ => (None, None),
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
                        .child("Docker daemon access can weaken or bypass OS confinement."),
                    )
                    .child(self.busy(
                        &key,
                        ui::switch(SharedString::from(key.clone()), on).on_click(cx.listener(
                            move |pane, _, _, cx| {
                                let change = match docker.clone() {
                                    Some(grant) => Change::Revoke(agent_name.clone(), grant),
                                    None => Change::Grant(
                                        agent_name.clone(),
                                        Grant::Docker {
                                            machine: None,
                                            machine_name: None,
                                        },
                                    ),
                                };
                                pane.send(switch_key.clone(), change, cx);
                            },
                        )),
                    ))
                    .into_any_element(),
            );
        }
        section(
            "SECRETS AND DOCKER",
            model::agent_machine_label(agent).map(|m| format!("on {m}")),
            ui::group_card().children(rows),
        )
    }

    /// Grants this version cannot fully read or change, or browser grants
    /// whose browser is absent from the read list: shown read-only so nothing
    /// on the agent's record is hidden.
    fn other_access(
        &self,
        agent: &Agent,
        browsers: &[agent_interface_roster::profiles::browsers::Browser],
    ) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let items: Vec<&Grant> = agent
            .grants
            .iter()
            .filter(|grant| match grant {
                Grant::Unknown | Grant::Browser { browser: None, .. } => true,
                Grant::Browser {
                    browser: Some(id), ..
                } => !browsers.iter().any(|b| b.id == *id),
                _ => false,
            })
            .collect();
        if items.is_empty() {
            return None;
        }
        let mut card = ui::group_card();
        for (at, grant) in items.iter().enumerate() {
            let (icon, label, machine) = match grant {
                Grant::Browser {
                    machine,
                    machine_name,
                    browser: None,
                } => (
                    "globe",
                    "Unnamed browser".to_owned(),
                    model::machine_label(
                        machine.as_deref(),
                        machine_name.as_deref(),
                        agent.machine.as_ref(),
                    ),
                ),
                Grant::Browser {
                    machine,
                    machine_name,
                    browser: Some(id),
                } => (
                    "globe",
                    if id.trim().is_empty() {
                        "Unnamed browser".to_owned()
                    } else {
                        id.clone()
                    },
                    model::machine_label(
                        machine.as_deref(),
                        machine_name.as_deref(),
                        agent.machine.as_ref(),
                    ),
                ),
                _ => ("circle-help", "Unrecognized grant".to_owned(), None),
            };
            card = card.child(
                line(at == 0)
                    .pr(px(t.space.s12))
                    .child(ui::icon(icon, t.size.icon, c.muted))
                    .child(div().text_color(c.text).child(label))
                    .children(machine.map(ui::machine_chip))
                    .child(div().flex_1())
                    .child(
                        ui::text(div().text_color(c.muted), &t.text.meta)
                            .child("This version can't change this."),
                    ),
            );
        }
        Some(section("OTHER ACCESS", None, card))
    }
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
fn labelled(first: bool, label: &'static str) -> Div {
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
    use crate::desktop::profile_management::github::PERSONAL;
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
fn dropdown(id: SharedString, value: String, mono: bool) -> Stateful<Div> {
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

/// The space a row without a remove mark keeps, so access controls line up.
fn no_remove() -> Div {
    div().w(px(tokens().size.icon_button)).flex_shrink_0()
}
