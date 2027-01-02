//! Board A: the agents grouped by role, and the chosen agent's place and
//! access, one section per kind, each with its changes.
use super::super::selection;
use super::{
    Adding, Change, Menu, Pane, Placing, Shown, Slot, Switching, fold_card, fold_note, line, model,
};
use crate::desktop::components::Scrolling as _;
use crate::desktop::{
    components::{self as ui, Button, Tone},
    design::{colors, tokens},
    views::{connections::hinted, reader},
};
use agent_interface_roster::profiles::{
    access::{
        Access, Agent, Capability, Entry, Failure, Grant, GrantEntry, GrantStatus, Mode, Reach,
        RepositoryAccess, Role, ScopeKind, Source,
    },
    github_identity::{self as identity, AgentGitHub},
};
use gpui::{AnyElement, Context, Div, SharedString, Stateful, Window, div, prelude::*, px};

/// How many main agents the list shows before "N more".
const MAIN_SHOWN: usize = 8;

/// The agent list as it is drawn: what the list shows and what the detail
/// may open both come from it.
pub(super) struct Listing<'a> {
    pub groups: model::Groups<'a>,
    /// The main agents in the list's order, those running first.
    pub main: Vec<&'a Agent>,
    /// How many of `main` are drawn before "N more".
    pub main_shown: usize,
    pub finding: bool,
}

impl<'a> Listing<'a> {
    /// Every listed agent in the list's order. "N more" never folds the
    /// chosen agent away, nor the first one drawn.
    pub(super) fn rows(&self) -> impl Iterator<Item = &'a Agent> {
        let groups = &self.groups;
        let leads = groups.orchestrators.iter().chain(&groups.coordinators);
        leads.chain(&self.main).chain(&groups.reviewers).copied()
    }
}

impl Pane {
    pub(super) fn agents_view(&self, cx: &mut Context<Self>) -> Div {
        let Some(model) = &self.model else {
            return div();
        };
        // Too narrow for both side by side, the list and the chosen agent
        // take turns, each with the pane's whole width. A bulk edit keeps
        // its list above the changes.
        let stacked = self.stacked();
        let narrow = stacked && self.bulk.is_none();
        let alone = self.alone();
        let list = (!alone).then(|| {
            let list = self.list(model, cx);
            if narrow {
                list.w_full().flex_1().min_h_0().border_r(px(0.0))
            } else if stacked {
                list.w_full()
                    .max_h(gpui::relative(0.4))
                    .border_r(px(0.0))
                    .border_b(px(tokens().size.hairline))
            } else {
                list
            }
        });
        // Under the list, the detail shrinks to the room left, so its own
        // content scrolls.
        let detail = (!narrow || alone).then(|| {
            match &self.bulk {
                Some(bulk) => self.bulk_view(bulk, cx),
                None => self.detail(model, cx),
            }
            .min_h_0()
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.header("Access", cx))
            .when(!alone, |el| el.child(self.toolbar(model, cx)))
            .children(self.cleanup_bands(cx))
            // With the detail away, its notice is said over the list.
            .when(narrow && !alone, |el| el.children(self.notice_band(cx)))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(stacked, |el| el.flex_col())
                    .child(super::super::listing::measure(&self.width, &cx.entity()))
                    .children(list)
                    .children(detail),
            )
    }

    /// The title and tabs shared by all three Access pages.
    pub(super) fn header(&self, title: &'static str, cx: &mut Context<Self>) -> Div {
        // The new browser sheet keeps the view until Save or Cancel.
        let sheet = self.shown == Shown::Browsers && self.browsing.new.is_some();
        ui::quick_header(title)
            .debug_selector(|| "access-header".into())
            .child(div().flex_1())
            .when(!sheet, |el| el.child(self.tabs(cx)))
    }

    /// The tabs between the agents, the browsers and GitHub.
    fn tabs(&self, cx: &mut Context<Self>) -> Div {
        let tab = |shown: Shown, label: &'static str| {
            ui::segment(
                SharedString::from(format!("access-view-{label}")),
                label,
                self.shown == shown,
            )
            .flex_shrink_0()
            .debug_selector(move || format!("access-view-{label}"))
            .on_click(cx.listener(move |pane, _, window, cx| pane.show(shown, window, cx)))
        };
        // Even on a line of their own, the tabs may need to wrap.
        ui::segments()
            .max_w_full()
            .flex_wrap()
            .child(tab(Shown::Agents, "Agents"))
            .child(tab(Shown::Browsers, "Browsers"))
            .child(tab(Shown::GitHub, "GitHub"))
    }

    fn toolbar(&self, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let chips = model::Filter::ALL.into_iter().map(|filter| {
            let label = match filter {
                model::Filter::All => "All",
                model::Filter::ManageOthers => "Manage others",
                model::Filter::Unsandboxed => "Unsandboxed",
                model::Filter::Browser => "Uses a browser",
            };
            let on = self.filter == filter;
            // The count is quieter than the name, and part of its button.
            ui::chip(
                SharedString::from(format!("access-filter-{label}")),
                label,
                on,
            )
            .gap(px(t.space.s6))
            .aria_label(format!("{label}, {}", filter.count(model)))
            .child(
                div()
                    .text_color(if on { c.text_2 } else { c.muted })
                    .child(filter.count(model).to_string()),
            )
            .on_click(cx.listener(move |pane, _, _, cx| pane.set_filter(filter, cx)))
        });
        let editing = self.bulk.is_some();
        ui::wrapping_view_toolbar()
            .min_h(px(t.size.quick_header))
            .pr(px(t.space.s16))
            .children(chips)
            .child(div().flex_1())
            .child(
                ui::button(
                    "access-bulk-open",
                    if editing { "Done" } else { "Bulk edit" },
                    Button::Quiet,
                )
                .on_click(cx.listener(|pane, _, window, cx| pane.switch_bulk(window, cx))),
            )
    }

    /// Narrow the list to `filter`. The detail shows an agent the list
    /// draws, once a bulk edit is done.
    pub(super) fn set_filter(&mut self, filter: model::Filter, cx: &mut Context<Self>) {
        self.filter = filter;
        if self.bulk.is_none() {
            self.keep_listed(cx);
        }
        cx.notify();
    }

    /// Open a bulk edit, or leave the one open.
    pub(super) fn switch_bulk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bulk.take().is_none() {
            self.restart.clear_draft();
            self.open_bulk(window, cx);
        } else {
            // A filter chosen during it applies to the detail now.
            self.keep_listed(cx);
        }
        cx.notify();
    }

    /// The list as it is drawn for the pane's filter and query.
    pub(super) fn listing<'a>(&self, model: &'a model::Model, cx: &gpui::App) -> Listing<'a> {
        let query = self.query.read(cx).value().to_owned();
        let finding = !query.trim().is_empty();
        let groups = model::matching(model, self.filter, &query);
        let (main, running) =
            model::by_attention(&groups.main, |name| self.agents.get(name).online);
        // Only agents that don't run are folded away, and never while
        // finding or the chosen one.
        let chosen = self
            .selected
            .as_deref()
            .and_then(|name| main.iter().position(|a| a.name == name))
            .map_or(0, |at| at + 1);
        let main_shown = if self.all_main || finding {
            main.len()
        } else {
            MAIN_SHOWN.max(running).max(chosen)
        };
        Listing {
            groups,
            main,
            main_shown,
            finding,
        }
    }

    /// The agents by role, under the field that finds one.
    fn list(&self, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let t = tokens();
        div()
            .w(px(t.size.quick_list))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_r(px(t.size.hairline))
            .border_color(ui::rule())
            .debug_selector(|| "access-list".into())
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(t.space.s12))
                    .pt(px(t.space.s12))
                    .pb(px(t.space.s4))
                    .child(reader::search(&self.query, "Find an agent", cx)),
            )
            .child(self.agent_groups(model, cx))
    }

    fn agent_groups(
        &self,
        model: &model::Model,
        cx: &mut Context<Self>,
    ) -> crate::desktop::components::Scrolls {
        let (t, c) = (tokens(), colors());
        let listing = self.listing(model, cx);
        let (groups, finding) = (&listing.groups, listing.finding);
        let heading = |label: &'static str| {
            reader::list_heading(
                SharedString::from(format!("access-group-{label}")),
                label,
                None,
            )
        };
        let mut list = div()
            .id("access-agents")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px(px(t.space.s12))
            .pb(px(t.space.s20))
            .scrolls_y();
        let mut first = true;
        if !groups.orchestrators.is_empty() {
            list = list.child(heading(if groups.orchestrators.len() == 1 {
                "Orchestrator"
            } else {
                "Orchestrators"
            }));
            first = false;
            list = list.children(groups.orchestrators.iter().map(|a| self.agent_row(a, cx)));
        }
        if !groups.coordinators.is_empty() {
            list = list.child(heading("Coordinators"));
            first = false;
            list = list.children(groups.coordinators.iter().map(|a| self.agent_row(a, cx)));
        }
        if !listing.main.is_empty() {
            list = list.child(heading("Main agents"));
            first = false;
            list = list.children(
                listing
                    .main
                    .iter()
                    .take(listing.main_shown)
                    .map(|a| self.agent_row(a, cx)),
            );
            let more = listing.main.len().saturating_sub(listing.main_shown);
            if more > 0 {
                list = list.child(
                    ui::text(ui::row("access-more-main", false), &t.text.row)
                        .h(px(t.size.row))
                        .px(px(t.space.s10))
                        .text_color(c.muted)
                        .child(format!("{more} more"))
                        .on_click(cx.listener(|pane, _, _, cx| {
                            pane.all_main = true;
                            cx.notify();
                        })),
                );
            }
        }
        if !groups.reviewers.is_empty() {
            list = list.child(heading("Reviewers"));
            first = false;
            list = list.children(groups.reviewers.iter().map(|a| self.agent_row(a, cx)));
        }
        if first {
            // An empty column would read as still loading.
            let note = if finding {
                "Nothing by that name."
            } else if self.filter == model::Filter::All {
                "No agents in this profile yet."
            } else {
                "None found."
            };
            list = list.child(ui::group_note(selection::text(self, note, cx)));
        }
        list
    }

    /// An agent's row: in a bulk edit, its box ticked when it is chosen
    /// for it.
    fn agent_row(&self, agent: &Agent, cx: &mut Context<Self>) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        // While a bulk edit is open, a row is chosen for it instead.
        let selected = match &self.bulk {
            Some(bulk) => bulk.agents.iter().any(|a| a.name == agent.name),
            None => self.selected.as_deref() == Some(agent.name.as_str()),
        };
        let unchoosable = self.bulk.is_some() && !agent.access.writable();
        let chosen = super::Chosen::from(agent);
        let id = super::choice_id("access-agent", &chosen);
        let row = match &self.bulk {
            Some(_) => reader::list_row_led(id, tick(selected), agent.name.clone(), selected)
                .role(gpui::accesskit::Role::CheckBox)
                .aria_toggled(if selected {
                    gpui::accesskit::Toggled::True
                } else {
                    gpui::accesskit::Toggled::False
                }),
            None => reader::list_row(id, agent.name.clone(), selected, false),
        };
        // Words for how it runs are on hover; the mark says it is not
        // sandboxed now or from its next start.
        row.when_some(row_mode(agent.access.confinement()), |row, mode| {
            let tip = SharedString::from(capitalized(mode));
            row.child(
                div()
                    .id(SharedString::from(format!(
                        "access-unsandboxed-{}",
                        agent.name
                    )))
                    .flex_shrink_0()
                    .flex()
                    .aria_label(tip.clone())
                    .child(ui::icon("shield-x", t.size.icon, c.muted))
                    .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into()),
            )
        })
        .when(unchoosable, |row| row.opacity(c.off_dim))
        .on_click(cx.listener(move |pane, _, window, cx| {
            if pane.bulk.is_some() {
                pane.toggle_bulk(chosen.clone(), cx);
            } else {
                pane.select_agent(chosen.name.clone(), window, cx);
            }
        }))
    }

    pub(super) fn select_agent(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bulk.is_some() {
            self.toggle_bulk(self.chosen(&name), cx);
            return;
        }
        self.narrow_detail = true;
        if self.selected.as_deref() != Some(name.as_str()) {
            self.save_add_draft(cx);
            self.selected = Some(name.clone());
            self.restart.clear_draft();
            self.forget_launch_settings(&name);
            // Its machine as it is before this read, so that a change after
            // it has the record read again.
            self.machine_moved();
            self.read_record_again(name, cx);
            self.newest_due = true;
            self.read_newest(cx);
            self.menu = None;
            self.revoking = None;
            self.adding = None;
            self.active_add_gen = 0;
            self.add_error = None;
            self.notice = None;
            self.cancelled_choices.clear();
            self.swarm_error = None;
            self.restore_add_draft_for_agent(cx);
            self.fold = self.draft_fold();
            self.sync_commands(cx);
            self.sync_ssh();
        }
        // The find field may be gone with the list, so it gives up the keys
        // even when the agent was already chosen.
        self.leave_field(window, cx);
    }

    /// Whether the pane is too narrow for the list beside the detail.
    pub(super) fn stacked(&self) -> bool {
        let width = self.width.get();
        width > 0.0 && width < tokens().size.access_stacked
    }

    /// Whether a narrow pane shows the chosen agent alone, in place of the
    /// list.
    pub(super) fn alone(&self) -> bool {
        self.stacked()
            && self.bulk.is_none()
            && self.narrow_detail
            && self
                .selected
                .as_deref()
                .and_then(|name| self.model.as_ref()?.agent(name))
                .is_some()
    }

    /// From a narrow pane's chosen agent back to the list. What was open
    /// over the agent closes, as it is no longer drawn; a form keeps its
    /// draft, as a closed row does.
    pub(super) fn back_to_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.narrow_detail = false;
        self.menu = None;
        self.revoking = None;
        if self.restart.confirming.is_some() {
            self.cancel_restart_now(window, cx);
        }
        self.leave_field(window, cx);
    }

    fn detail(&self, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let Some(agent) = self.selected.as_deref().and_then(|name| model.agent(name)) else {
            // A profile without agents may still hold a cleanup notice, whose
            // failed dismissal is said here.
            return div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .children(self.notice_band(cx))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(model.listed().next().is_some(), |el| {
                            el.child(meta("Choose an agent to see what it may reach.".to_owned()))
                        }),
                );
        };
        // The machine it runs on: this one by its name for the person.
        let here = agent
            .machine
            .as_ref()
            .is_some_and(|machine| self.on_this_machine(Some(&machine.id)));
        let machine = if !here {
            model::agent_machine_label(agent)
        } else if cfg!(target_os = "macos") {
            Some("This Mac".to_owned())
        } else {
            Some("This machine".to_owned())
        };
        let mark = if here { "laptop" } else { "server" };
        // Saved changes a restart would apply, through the restart card's
        // own confirmation.
        let restart = self.restart_offer(agent).map(|registration| {
            let name = agent.name.clone();
            ui::button("access-restart-apply", "Restart to apply", Button::Primary)
                .debug_selector(|| "access-restart-apply".into())
                .on_click(cx.listener(move |pane, _, window, cx| {
                    pane.open_restart_now(&name, Some(&registration), window, cx);
                }))
        });
        // In a narrow pane, the way back to the list it took the place of.
        let back = (self.stacked() && self.narrow_detail).then(|| {
            ui::back_button("access-back", "Agents")
                .debug_selector(|| "access-back".into())
                .on_click(cx.listener(|pane, _, window, cx| pane.back_to_list(window, cx)))
        });
        // A widened sidebar can leave less room than the smallest window
        // normally gives the quick view, inside its margins and border.
        let usual =
            t.size.window_min_width - t.size.panel_width - 2. * (t.space.s24 + t.size.hairline);
        let compact = self.width.get() > 0. && self.width.get() < usual;
        let header = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .when(compact, |el| el.flex_wrap().gap_y(px(t.space.s4)))
            .min_h(px(t.size.row))
            .children(back)
            .child(ui::text(
                selection::text(self, &agent.name, cx)
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .when(compact, |el| {
                        let name = SharedString::from(agent.name.clone());
                        el.flex_shrink_0().max_w_full().tooltip(move |_, cx| {
                            cx.new(|_| ui::Tip::new(name.clone()).max_width(tokens().size.list_tip))
                                .into()
                        })
                    })
                    .text_color(c.text),
                &t.text.group_title,
            ))
            .when(!compact, |el| el.child(div().flex_1()))
            .children(restart)
            .children(machine.map(|machine| {
                ui::text(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s6))
                        .text_color(c.muted)
                        .when(compact, |el| el.max_w_full())
                        .when(!compact, |el| el.ml(px(t.space.s4)).whitespace_nowrap()),
                    &t.text.status,
                )
                .child(ui::icon(mark, t.size.icon, c.muted))
                .child(selection::text(self, &machine, cx).when(compact, |el| el.min_w_0()))
            }));
        let open = self.fold;
        let stacked = self.stacked();
        // A failed read leaves missing settings unknown even during a retry.
        let first_read = self.records_reading.contains(&agent.name)
            && !self
                .record_retry
                .as_ref()
                .is_some_and(|(name, reg)| agent.name == *name && agent.registration_id == *reg);
        let mut cards = div().flex().flex_shrink_0().flex_col();
        for (heading, folds) in Fold::CARDS {
            // Then the running ones have it too.
            let heading = match folds {
                [Fold::Swarms] if self.follows_swarms(agent) => "ITS SWARMS",
                _ => heading,
            };
            let mut card = ui::group_card();
            let mut first = true;
            for &fold in folds {
                if (fold == Fold::Extras && !self.connection.runtime_extras_listed())
                    || (fold == Fold::Development && !self.connection.development_access_listed())
                    || (fold == Fold::Swarms && !self.swarm_access_shown(agent))
                {
                    continue;
                }
                // Without Development Access read, what its sandbox opens isn't known.
                let unread = fold == Fold::Folders
                    && self.connection.development_access_listed()
                    && agent.access.development_access.is_none();
                let refreshing = unread || self.restart.is_refreshing(agent);
                let Some(mut said) = fold_summary(fold, agent, model, refreshing) else {
                    continue;
                };
                let reading = first_read
                    && match fold {
                        Fold::Extras => agent.access.extras.is_empty(),
                        Fold::Development => agent.access.development_access.is_none(),
                        Fold::Swarms => agent.access.swarm_access.is_none(),
                        _ => false,
                    };
                if reading {
                    said = Said::new("Reading…", Summary::Quiet);
                }
                // What its running swarms still have, or may have, comes before
                // what is set. Stacked there is too little room for both beside
                // the label.
                let mut warning = match fold {
                    Fold::Swarms => self.swarm_warning(agent),
                    _ => None,
                };
                if !stacked && let Some(warning) = warning.take() {
                    said = Said::noted(warning, Summary::Warm, said.value, Summary::Quiet);
                }
                let is_open = open == Some(fold);
                let body = is_open.then(|| match fold {
                    Fold::Runs => self.confinement(agent, cx),
                    Fold::GitHub => self.github(agent, cx),
                    Fold::Folders => self.folders(agent, cx),
                    Fold::Browsers => self.browsers_section(agent, model, cx),
                    Fold::Docker => self.docker(agent, cx).child(self.ssh_section(agent, cx)),
                    Fold::Commands => self.approved_commands(agent, cx),
                    Fold::Development => self.development_access(agent, reading, cx),
                    Fold::Extras => self.extras(agent, reading, cx),
                    Fold::Swarms => self.swarm_access(agent, reading, cx),
                    Fold::Other => self.other_access(agent, model, cx).unwrap_or_else(div),
                    Fold::Manages => div()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s16))
                        .child(self.scope(agent, model, cx))
                        .child(self.capabilities(agent, cx)),
                    Fold::Role => self.role_and_place(agent, model, cx),
                });
                card = card.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .flex_col()
                        .when(!first, |el| {
                            el.border_t(px(t.size.hairline)).border_color(c.line)
                        })
                        .child(self.fold_head(fold, said, warning, is_open, compact, cx))
                        .children(body.map(|body| {
                            // Under the labels too where the pane is too narrow
                            // to spare their column.
                            let lead = if stacked {
                                t.space.s16
                            } else {
                                t.space.s16 + t.size.access_label + t.space.s12
                            };
                            div()
                                .pl(px(lead))
                                .pr(px(t.space.s14))
                                .pt(px(t.space.s2))
                                .pb(px(t.space.s12))
                                .child(body)
                        })),
                );
                first = false;
            }
            // None of its rows is one this agent has.
            if first {
                continue;
            }
            cards = cards.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .flex_col()
                    .pt(px(t.space.s14))
                    .child(
                        ui::text(div().pb(px(t.space.s8)).text_color(c.muted), &t.text.label)
                            .child(heading),
                    )
                    .child(card),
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
                    .id(super::choice_id(
                        "access-detail",
                        &super::Chosen::from(agent),
                    ))
                    .flex_1()
                    .min_h_0()
                    .scrolls_y()
                    .flex()
                    .flex_col()
                    .px(px(t.space.s24))
                    .pt(px(t.space.s8))
                    .pb(px(t.space.s20))
                    .child(header)
                    .children(self.restart_card(agent, cx))
                    .child(cards)
                    .when(!agent.access.writable(), |el| {
                        el.child(
                            ui::text(div().pt(px(t.space.s12)).text_color(c.muted), &t.text.meta)
                                .child("This version can't change this agent's access."),
                        )
                    }),
            )
    }

    /// An agent's row as it is closed: its label, what it holds and a note
    /// on it, and the chevron that opens it in place, closing any other. A
    /// `warning` stands below them, over the whole width.
    fn fold_head(
        &self,
        fold: Fold,
        said: Said,
        warning: Option<&'static str>,
        open: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let color = |tone: Summary| match tone {
            Summary::Plain => c.text_2,
            Summary::Quiet => c.muted,
            Summary::Warm => c.accent_text,
        };
        let label = ui::text(div().text_color(c.text), &t.text.row_selected).child(fold.label());
        let value = div()
            .min_w_0()
            .debug_selector(move || format!("access-value-{}", fold.label()))
            .when(said.mono, |el| el.font_family(t.font.mono.clone()))
            .text_color(color(said.tone))
            .child(said.value);
        let note = said.note.map(|(note, tone)| {
            ui::text(div().min_w_0().text_color(color(tone)), &t.text.status).child(note)
        });
        let chevron = ui::icon(
            if open {
                "chevron-down"
            } else {
                "chevron-right"
            },
            t.size.icon - 2.0,
            c.muted,
        );
        let line = div().flex().min_h(px(t.size.card_row));
        let line = if compact {
            // The label column alone can be wider than the card. Give the
            // value and its note the whole width below the label instead.
            line.flex_col()
                .py(px(t.space.s6))
                .gap(px(t.space.s2))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(label.flex_1().min_w_0())
                        .child(chevron),
                )
                .child(value)
                .children(note)
        } else {
            line.items_center()
                .gap(px(t.space.s12))
                .whitespace_nowrap()
                .child(label.w(px(t.size.access_label)).flex_shrink_0())
                .child(value.overflow_hidden().text_ellipsis())
                // A note gives way to what it notes.
                .children(note.map(|el| el.flex_shrink(100.).overflow_hidden().text_ellipsis()))
                .child(div().flex_1())
                .child(chevron)
        };
        ui::text(
            div()
                .id(SharedString::from(format!("access-fold-{}", fold.label())))
                .debug_selector(move || format!("access-fold-{}", fold.label()))
                .role(gpui::accesskit::Role::Button)
                .aria_label(fold.label())
                .aria_expanded(open)
                .flex()
                .flex_shrink_0()
                .flex_col()
                .pl(px(t.space.s16))
                .pr(px(t.space.s14))
                .cursor_pointer()
                .hover(|el| el.bg(colors().hover)),
            &t.text.row,
        )
        .child(line)
        .children(warning.map(|warning| {
            div()
                .pb(px(t.space.s8))
                .whitespace_normal()
                .text_color(color(Summary::Warm))
                .debug_selector(|| "access-fold-warning".to_owned())
                .child(warning)
        }))
        .on_click(cx.listener(move |pane, _, window, cx| {
            pane.fold = if pane.fold == Some(fold) {
                None
            } else {
                Some(fold)
            };
            pane.menu = None;
            pane.revoking = None;
            pane.sync_commands(cx);
            if pane.fold == Some(Fold::Docker) {
                pane.read_ssh_platforms(cx);
            }
            if matches!(
                pane.fold,
                Some(Fold::Extras | Fold::Development | Fold::Swarms)
            ) && let Some(name) = pane.selected.clone()
            {
                pane.read_record(name, cx);
            }
            // A field in the row that closed is no longer drawn.
            pane.leave_field(window, cx);
        }))
    }

    /// A control that sends a change, dimmed while any change is under way:
    /// until it settles, another is not sent.
    pub(super) fn busy<E: Styled>(&self, element: E) -> E {
        resting_unless(self.sending.is_none(), element)
    }

    /// A grant revocation switch, clickable when revocable and dimmed otherwise.
    pub(super) fn revoke_switch(
        &self,
        key: String,
        on: bool,
        agent: &Agent,
        entry: &GrantEntry,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let switch = ui::switch(SharedString::from(key.clone()), on);
        if model::revocable(agent, entry) {
            let change = Change::Revoke(agent.name.clone(), entry.id.clone());
            self.busy(switch.on_click(cx.listener(move |pane, _, _, cx| {
                pane.send(key.clone(), change.clone(), cx);
            })))
        } else {
            switch.opacity(colors().off_dim).cursor_default()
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
                .child(button.opacity(colors().off_dim).cursor_default());
        }
        let open = self.menu == Some(menu);
        let items = if open {
            let built = build_items(cx);
            if built.is_empty() {
                return div()
                    .relative()
                    .flex_shrink_0()
                    .child(button.opacity(colors().off_dim).cursor_default());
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
                            .scrolls_y()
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
                Role::CHOICES
                    .into_iter()
                    .map(|choice| {
                        let name = super::Chosen::from(agent);
                        let current = agent.role == Some(choice);
                        ui::menu_item(
                            SharedString::from(format!("access-role-{choice:?}")),
                            current.then(|| ui::tick(t.size.icon)),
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
                                .listed()
                                .filter(|other| other.name != agent.name)
                                .map(|other| Some(other.name.clone())),
                        )
                        .map(|choice| {
                            let name = super::Chosen::from(agent);
                            let current = choice == superior;
                            let label = choice.clone().unwrap_or_else(|| "you".into());
                            let choice = choice.as_deref().map(|n| self.chosen(n));
                            ui::menu_item(
                                choice.as_ref().map_or_else(
                                    || SharedString::from("access-superior-you"),
                                    |agent| super::choice_id("access-superior", agent),
                                ),
                                current.then(|| ui::tick(t.size.icon)),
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
            .filter(|placing| placing.agent.name == agent.name)
            .map(|placing| self.placing_panel(placing, superior, cx));
        fold_card()
            .child(role_row)
            .children(placing)
            .child(superior_row)
    }

    /// Weigh the role `role` for the agent `name`: read what it starts with,
    /// which shows before it is confirmed.
    pub(super) fn start_place(&mut self, name: super::Chosen, role: Role, cx: &mut Context<Self>) {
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
            let defaults = read.await.map_err(|error| match error.home_unread() {
                Some(said) => said.to_owned(),
                None => format!(
                    "What the role {} starts with could not be read. The role was not changed.",
                    model::role_label(role)
                ),
            });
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
                let superior = superior.as_deref().map(|n| self.chosen(n));
                confirm = Some(
                    ui::button_if(
                        self.sending.is_none(),
                        superior.as_ref().map_or_else(
                            || SharedString::from("access-role-confirm"),
                            |agent| super::choice_id("access-role-confirm", agent),
                        ),
                        label,
                        Button::Primary,
                    )
                    .h(px(t.size.icon_button))
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        pane.send(
                            "access-role".into(),
                            Change::Place(name.clone(), role, superior.clone()),
                            cx,
                        );
                    })),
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
                let name = super::Chosen::from(agent);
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
            switchable && switching.agent.name == agent.name && switching.mode != mode
        }) {
            card = card.child(self.switch_panel(switching, cx));
        }
        if offers_skip_prompts(mode) {
            let on = access.unsandboxed_skip_prompts;
            let control: AnyElement = if access.writable() {
                let name = super::Chosen::from(agent);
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
                (None, _) => "Skip prompts (next start)",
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
        if let Some(note) = mode_state_note(access, refreshing) {
            card = card.child(attention(note));
        }
        if let Some(warning) = &access.warning {
            card = card.child(attention(selection::text(self, warning, cx)));
        }
        card.child(fold_note("A switch applies from the agent's next start."))
    }

    /// Weigh switching the agent `name` to `mode`: ask Core what the
    /// switch would do, which shows before it is confirmed.
    pub(super) fn start_switch(&mut self, name: super::Chosen, mode: Mode, cx: &mut Context<Self>) {
        self.switching = Some(Switching {
            agent: name.clone(),
            mode,
            preflight: None,
        });
        let connection = self.connection.clone();
        let asked = name.name.clone();
        let read = cx
            .background_executor()
            .spawn(async move { connection.mode_preflight(&asked, mode) });
        cx.spawn(async move |this, cx| {
            let preflight = read.await.map_err(|failure| match failure {
                Failure::Refused(refused) => super::refused_words(refused),
                _ => format!(
                    "What switching to {} does could not be read. The mode was not changed.",
                    mode_label(mode)
                ),
            });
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
                    ui::button_if(
                        self.sending.is_none(),
                        "access-mode-confirm",
                        format!("Switch to {label}"),
                        Button::Primary,
                    )
                    .h(px(t.size.icon_button))
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        pane.confirm_switch(name.clone(), mode, cx);
                    })),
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
    pub(super) fn confirm_switch(
        &mut self,
        name: super::Chosen,
        mode: Mode,
        cx: &mut Context<Self>,
    ) {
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
            let grant = grant.clone().filter(|_| access != choice);
            let segment = ui::segment_if(
                self.sending.is_none() && grant.is_some(),
                SharedString::from(format!("{id}-{label}")),
                label,
                access == choice,
            );
            match grant {
                Some((name, grant)) => {
                    let name = self.chosen(&name);
                    let key = id.to_owned();
                    segment.on_click(cx.listener(move |pane, _, _, cx| {
                        let regranted = match grant.clone() {
                            Grant::Folder {
                                entry,
                                machine,
                                path,
                                external_read_only,
                                ..
                            } => Grant::Folder {
                                entry,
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
                None => segment,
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
            let repo = repo.clone().filter(|_| access != choice);
            let segment = ui::segment_if(
                self.sending.is_none() && repo.is_some(),
                SharedString::from(format!("{id}-{label}")),
                label,
                access == choice,
            );
            match repo {
                Some((name, repo)) => {
                    let name = self.chosen(&name);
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
                None => segment,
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
        if !model::revocable(agent, entry) {
            return no_remove().into_any_element();
        }
        let (name, grant) = (agent.name.clone(), entry.id.clone());
        let id = format!("{key}-remove");
        self.busy(
            ui::icon_button_if(self.sending.is_none(), SharedString::from(id.clone()), "x")
                .debug_selector(move || id)
                .on_click(cx.listener(move |pane, _, _, cx| {
                    pane.revoke(key.clone(), name.clone(), grant.clone(), cx);
                })),
        )
        .into_any_element()
    }

    /// Take `agent`'s grant `id` away, asking first where that stops it.
    pub(super) fn revoke(
        &mut self,
        key: String,
        agent: String,
        id: String,
        cx: &mut Context<Self>,
    ) {
        // A dimmed control still takes the click.
        if self.sending.is_some() {
            return;
        }
        if self.revoke_stops(&agent, &id) {
            self.revoking = Some(id);
            cx.notify();
        } else {
            self.send(key, Change::Revoke(agent, id), cx);
        }
    }

    /// Whether taking the grant `id` away from `agent` stops it, as last read.
    pub(super) fn revoke_stops(&self, agent: &str, id: &str) -> bool {
        self.model
            .as_ref()
            .and_then(|model| model.agent(agent))
            .is_some_and(|agent| {
                model::grants(agent)
                    .iter()
                    .any(|entry| entry.id == id && model::revoke_stops_agent(agent, entry))
            })
    }

    /// "Revoking this stops <agent>" with Keep and Revoke, under the row of
    /// the grant `entry` while the person decides.
    fn confirm_revoke(
        &self,
        key: String,
        agent: &Agent,
        entry: &GrantEntry,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.revoking.as_ref() != Some(&entry.id) || !model::revoke_stops_agent(agent, entry) {
            return None;
        }
        let (t, c) = (tokens(), colors());
        let (name, id) = (agent.name.clone(), entry.id.clone());
        Some(
            ui::text(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .px(px(t.space.s12))
                    .py(px(t.space.s8))
                    .bg(c.attention_soft)
                    .text_color(c.text),
                &t.text.meta,
            )
            .child(div().flex_1().min_w_0().child(format!(
                "{name} is running with this access. Revoking it stops {name}."
            )))
            .child(
                ui::button("access-revoke-keep", "Keep", Button::Secondary)
                    .h(px(t.size.chip + t.space.s4))
                    .on_click(cx.listener(|pane, _, _, cx| {
                        pane.revoking = None;
                        cx.notify();
                    })),
            )
            .child(
                ui::button_if(
                    self.sending.is_none(),
                    "access-revoke-confirm",
                    "Revoke",
                    Button::Danger,
                )
                .debug_selector(|| "access-revoke-confirm".into())
                .h(px(t.size.chip + t.space.s4))
                .on_click(ui::fresh_click(cx.listener(move |pane, _, _, cx| {
                    pane.send(key.clone(), Change::Revoke(name.clone(), id.clone()), cx);
                }))),
            ),
        )
    }

    /// A card's last line: "Add a …", or while adding, the field, the access
    /// it will have, the Add button, and any inline refusal below it.
    pub(super) fn add_line(&self, first: bool, slot: Slot, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let (label, hint, id) = slot.words();
        let adding = self.adding.filter(|adding| adding.slot() == slot);
        let line = ui::text(
            div()
                .id(SharedString::from(id))
                .flex()
                .flex_shrink_0()
                .flex_wrap()
                .items_center()
                .gap_x(px(t.space.s10))
                .gap_y(px(t.space.s6))
                .min_h(px(t.size.group_row))
                .py(px(t.space.s4))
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
                    pane.start_add(slot.first(), window, cx);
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
                let choices = slot.choices().iter();
                let segments =
                    ui::segments().children(choices.map(|&(choice, label)| segment(choice, label)));
                line.child(
                    ui::field_frame(true)
                        .flex_1()
                        .min_w(px(t.size.access_label))
                        .h(px(t.size.chip + t.space.s2))
                        .debug_selector(move || format!("{id}-field"))
                        .child(hinted(&self.add_field, hint, cx)),
                )
                .child(segments)
                .when(slot == Slot::Repository, |el| {
                    el.child(
                        ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta)
                            .child("Recommended for collaboration"),
                    )
                })
                .child(
                    ui::button_if(
                        self.sending.is_none()
                            && !self.add_field.read(cx).value().trim().is_empty(),
                        SharedString::from(format!("{id}-submit")),
                        "Add",
                        Button::Secondary,
                    )
                    .h(px(t.size.icon_button))
                    .debug_selector(move || format!("{id}-submit"))
                    .on_click(cx.listener(|pane, _, window, cx| {
                        if pane.submit_add(cx) {
                            pane.leave_field(window, cx);
                        }
                    })),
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
                            .max_w_full()
                            .whitespace_normal()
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
                    .child(target("git-branch", &key, selection::text(self, repo, cx)))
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
                            .max_w_full()
                            .whitespace_normal()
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
            card.child(self.add_line(!has_rows, Slot::Repository, cx))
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
            let name = self.chosen(name);
            ui::segment_if(
                self.sending.is_none(),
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
                Some(entry) if !model::revocable(agent, entry) => None,
                Some(entry) => Some(Change::Revoke(agent.name.clone(), entry.id.clone())),
                None if !agent.access.writable() => None,
                None => Some(Change::Grant(
                    agent.into(),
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
                    .child(super::browsers::letter_mark(&browser.name, t.space.s20))
                    .child(div().text_color(c.text).child(browser.name.clone()))
                    .child(ui::text(
                        ui::mono(super::browsers::sites(browser)).text_color(c.muted),
                        &t.text.key,
                    ))
                    .children(
                        browser_machine
                            .map(|label| super::machine_chip(&browser.id, effective_id, label)),
                    )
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
                                None => switch.opacity(c.off_dim).cursor_default(),
                            }
                        }))
                    }),
            );
        }
        card.child(fold_note(
            "An agent holding a browser can act in its signed-in sessions.",
        ))
    }

    fn folders(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let t = tokens();
        let mut card = fold_card();
        let mut first = true;
        for entry in model::grants(agent) {
            let Grant::Folder {
                entry: kind,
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
            let file = *kind == Entry::File;
            let unknown = !entry.grant.readable();
            card = card.child(
                line(first)
                    .child(target(
                        match kind {
                            Entry::Folder => "folder",
                            Entry::File => "file-text",
                            Entry::Unknown => "circle-help",
                        },
                        &key,
                        selection::text(self, path, cx),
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
                    .child(div().flex_1())
                    // A file, and any external path, is only ever read.
                    .child(if unknown {
                        unknown_access()
                    } else if *external_read_only {
                        let tag = if file {
                            "External file, read-only"
                        } else {
                            "External, read-only"
                        };
                        ui::tag(tag, Tone::Quiet)
                    } else if file {
                        ui::tag("File, read-only", Tone::Quiet)
                    } else {
                        self.access_segments(
                            &key,
                            *access,
                            model::changeable(agent, entry)
                                .then(|| (agent.name.clone(), entry.grant.clone())),
                            cx,
                        )
                    })
                    .child(self.remove(key.clone(), agent, entry, cx)),
            );
            // Below the row, which the path and its level can fill.
            if entry.status_detail.is_some() {
                card = card.child(
                    div().px(px(t.space.s12)).pb(px(t.space.s8)).child(
                        status_detail(self, cx, Some(entry))
                            .whitespace_normal()
                            .line_clamp(3),
                    ),
                );
            }
            card = card.children(self.confirm_revoke(key, agent, entry, cx));
            first = false;
        }
        if offers_add(agent, Slot::Folder) {
            card.child(self.add_line(first, Slot::Folder, cx))
        } else {
            card
        }
    }

    fn docker(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let mut rows: Vec<AnyElement> = Vec::new();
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
                Some(entry) => model::revocable(agent, entry),
                None => agent.access.writable(),
            };
            let key = format!("access-docker-{}", id.as_deref().unwrap_or_default());
            let (agent_name, switch_key) = (super::Chosen::from(agent), key.clone());
            let on = docker.is_some();
            let confirm =
                docker.and_then(|entry| self.confirm_revoke(key.clone(), agent, entry, cx));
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
                        let switch = ui::switch(SharedString::from(key), on);
                        if !changeable {
                            switch.opacity(c.off_dim).cursor_default()
                        } else {
                            switch.on_click(cx.listener(move |pane, _, _, cx| {
                                let (key, agent) = (switch_key.clone(), agent_name.clone());
                                match revoked.clone() {
                                    Some(id) => pane.revoke(key, agent.name, id, cx),
                                    None => {
                                        let grant = Grant::Docker {
                                            machine: None,
                                            machine_name: None,
                                        };
                                        pane.send(key, Change::Grant(agent, grant), cx);
                                    }
                                }
                            }))
                        }
                    }))
                    .into_any_element(),
            );
            rows.extend(confirm.map(IntoElement::into_any_element));
        }
        fold_card().children(rows)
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
pub(super) fn status_tag(entry: &GrantEntry) -> Div {
    let tone = match entry.status {
        GrantStatus::Active | GrantStatus::ActiveInLaunch => Tone::Done,
        GrantStatus::PathMissing
        | GrantStatus::RevocationPending
        | GrantStatus::KeyNotLoaded
        | GrantStatus::SshAgentUnavailable
        | GrantStatus::ClientUnsupported
        | GrantStatus::ExecutableChanged => Tone::Attention,
        GrantStatus::Configured | GrantStatus::RecordedOnly | GrantStatus::Unknown => Tone::Quiet,
    };
    ui::tag(model::status_label(entry.status), tone).flex_shrink_0()
}

/// What Core says of a grant's status, filling the row's free space.
fn status_detail(pane: &Pane, cx: &Context<Pane>, entry: Option<&GrantEntry>) -> Div {
    let (t, c) = (tokens(), colors());
    let said = entry.is_some_and(|entry| entry.status_detail.is_some());
    ui::text(
        div()
            .flex_1()
            .min_w_0()
            // Room to be read: a full row puts it on the next line.
            .when(said, |el| el.min_w(px(t.size.access_label)))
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
pub(super) fn unknown_access() -> Div {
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

/// The box a bulk edit ticks on an agent's row.
fn tick(on: bool) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex_shrink_0()
        .size(px(t.size.icon))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.radius.key))
        .border_1()
        .border_color(if on { c.accent } else { c.muted })
        .when(on, |el| el.bg(c.accent))
        .children(on.then(|| ui::icon("check", t.size.icon - 4.0, c.on_accent)))
}

/// `words` with a capital first letter.
fn capitalized(words: &str) -> String {
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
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

/// `element` as it is while its change can be sent, else dimmed.
pub(super) fn resting_unless<E: Styled>(ready: bool, element: E) -> E {
    if ready {
        element
    } else {
        element.opacity(colors().off_dim).cursor_default()
    }
}

/// A repository access level in words.
pub(super) fn repository_label(access: RepositoryAccess) -> &'static str {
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

/// Whether the form `slot` is offered for `agent`.
pub(super) fn offers_add(agent: &Agent, slot: Slot) -> bool {
    match slot {
        Slot::Repository => offers_add_repo(agent),
        Slot::Folder => agent.access.writable(),
        Slot::SwarmFolder | Slot::SwarmRepository => {
            agent.access.writable() && agent.access.swarm_access.is_some()
        }
    }
}

/// Whether the GitHub card offers "Add a repository" for `agent`.
pub(super) fn offers_add_repo(agent: &Agent) -> bool {
    agent.access.execution_access.reach != Reach::Unknown && agent.access.writable()
}

/// What a grant's row is for, a path or a repository: its icon and its name,
/// which wraps rather than being cut short.
pub(super) fn target(icon: &'static str, key: &str, name: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    let selector = format!("{key}-target");
    div()
        .flex()
        .items_center()
        .gap(px(t.space.s10))
        .max_w_full()
        .child(ui::icon(icon, t.size.icon, c.muted))
        .child(
            ui::text(div(), &t.text.status)
                .min_w_0()
                .whitespace_normal()
                .font_family(t.font.mono.clone())
                .text_color(c.text)
                .child(name)
                .debug_selector(move || selector),
        )
}

/// The space a row without a remove mark keeps, so access controls line up.
pub(super) fn no_remove() -> Div {
    div().w(px(tokens().size.icon_button)).flex_shrink_0()
}

/// One row of the chosen agent's access, which opens in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fold {
    Runs,
    GitHub,
    Folders,
    Browsers,
    Docker,
    Commands,
    Development,
    /// What its CLI brings along, shown only from a Core that says so.
    Extras,
    /// Grants this version does not change, shown only when there are any.
    Other,
    Manages,
    Role,
    /// What its swarms get.
    Swarms,
}

impl Fold {
    /// An agent's rows on their cards: what it may do as itself and for
    /// others, what it can reach, and what its swarms get, which gives
    /// the agent itself nothing.
    const CARDS: [(&'static str, &'static [Self]); 3] = [
        ("AUTHORITY", &[Self::Role, Self::Manages, Self::Runs]),
        (
            "CAN REACH",
            &[
                Self::GitHub,
                Self::Folders,
                Self::Browsers,
                Self::Docker,
                Self::Commands,
                Self::Development,
                Self::Extras,
                Self::Other,
            ],
        ),
        ("ITS NEW SWARMS", &[Self::Swarms]),
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Runs => "Sandbox",
            Self::GitHub => "GitHub",
            Self::Folders => "Folders",
            Self::Browsers => "Browsers",
            Self::Docker => "Docker and SSH",
            Self::Commands => "Approved commands",
            Self::Development => "Development Access",
            Self::Extras => "CLI extras",
            Self::Other => "Other",
            Self::Manages => "Manages",
            Self::Role => "Role",
            Self::Swarms => "Swarm access",
        }
    }

    /// The row an add form for `adding` sits in.
    pub(super) fn of(adding: Adding) -> Self {
        match adding.slot() {
            Slot::Repository => Self::GitHub,
            Slot::Folder => Self::Folders,
            Slot::SwarmFolder | Slot::SwarmRepository => Self::Swarms,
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

/// What a closed row says: what the agent holds, in mono for a path, and
/// apart from it a note on it, each in the tone it carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Said {
    pub(super) value: String,
    pub(super) tone: Summary,
    pub(super) mono: bool,
    pub(super) note: Option<(String, Summary)>,
}

impl Said {
    pub(super) fn new(value: impl Into<String>, tone: Summary) -> Self {
        Self {
            value: value.into(),
            tone,
            mono: false,
            note: None,
        }
    }

    pub(super) fn noted(
        value: impl Into<String>,
        tone: Summary,
        note: impl Into<String>,
        note_tone: Summary,
    ) -> Self {
        Self {
            note: Some((note.into(), note_tone)),
            ..Self::new(value, tone)
        }
    }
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

/// What a closed row says the agent holds; none for a row with nothing to show.
pub(super) fn fold_summary(
    fold: Fold,
    agent: &Agent,
    model: &model::Model,
    refreshing: bool,
) -> Option<Said> {
    let access = &agent.access;
    let grants = model::grants(agent);
    Some(match fold {
        Fold::Runs => runs_summary(agent, refreshing),
        Fold::GitHub => {
            let mut said = match &access.execution_access.reach {
                Reach::Profile { .. } => Said::new("Every repository", Summary::Plain),
                // The grants its reach leaves out are counted too.
                Reach::Repositories { .. } => {
                    let rows: Vec<String> = model::github_rows(agent)
                        .iter()
                        .map(|row| {
                            format!(
                                "{} ({})",
                                row.repo,
                                repository_label(row.access).to_lowercase()
                            )
                        })
                        .collect();
                    if rows.is_empty() {
                        Said::new("No repository", Summary::Quiet)
                    } else {
                        Said::new(rows.join(", "), Summary::Plain)
                    }
                }
                Reach::Unknown => Said::new("Not known", Summary::Quiet),
            };
            said.note = match agent.github.map(|github| github.mode) {
                Some(identity::Mode::Bot) => Some(("as the bot".into(), Summary::Quiet)),
                Some(identity::Mode::Personal) => Some(("as you".into(), Summary::Quiet)),
                _ => None,
            };
            said
        }
        Fold::Folders => {
            let mut folders: Vec<(&str, Option<&str>, Option<&str>)> = grants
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
                            GrantStatus::Unknown
                            | GrantStatus::KeyNotLoaded
                            | GrantStatus::SshAgentUnavailable
                            | GrantStatus::ClientUnsupported
                            | GrantStatus::Active
                            | GrantStatus::ExecutableChanged => Some("status unknown"),
                        };
                        let access = match access {
                            _ if !entry.grant.readable() => None,
                            Access::Read => Some("read"),
                            Access::Write => Some("write"),
                            Access::Unknown => None,
                        };
                        Some((path.as_str(), access, unenforced))
                    }
                    _ => None,
                })
                .collect();
            // One that doesn't hold comes first, so that its note says why.
            folders.sort_by_key(|(_, _, unenforced)| unenforced.is_none());
            // The first folder by its path, its level and whether it holds
            // in the note, with how many more there are.
            if let Some(((path, access, unenforced), more)) = folders.split_first() {
                let notes = [*access, *unenforced].into_iter().flatten();
                let tone = if unenforced.is_some() {
                    Summary::Warm
                } else {
                    Summary::Quiet
                };
                let mut said = Said::new(*path, Summary::Plain);
                said.mono = true;
                said.note =
                    note_on_first(notes.map(str::to_owned), more.len()).map(|note| (note, tone));
                said
            } else {
                // Only a sandbox keeps an agent to its own folder. While what
                // it runs as is not known, the Runs row warns and this claims
                // nothing.
                let runs = runs_summary(agent, refreshing);
                let sure = runs.tone == Summary::Plain
                    && runs.note.is_none_or(|(_, tone)| tone != Summary::Warm);
                use agent_interface_roster::profiles::access::LaunchState;
                let stopped = access
                    .restart_context
                    .as_deref()
                    .is_some_and(|ctx| ctx.launch_state == LaunchState::Stopped);
                // Development Access opens the folders of the tools too.
                let tools = access.development_access.as_deref().is_some_and(|tools| {
                    if stopped {
                        tools.enabled
                    } else {
                        tools.live != Some(false)
                    }
                });
                let own =
                    sure && !tools && access.live_mode.unwrap_or(access.mode) == Mode::Sandboxed;
                let none = if own {
                    "Only its own folder"
                } else {
                    "No folder grants"
                };
                Said::new(none, Summary::Quiet)
            }
        }
        Fold::Browsers if !model.browsers_read && model.browsers.items.is_empty() => {
            Said::new("Not read yet", Summary::Quiet)
        }
        Fold::Browsers => {
            // Each browser it may use: one given whole by its name alone, one
            // site by site with how many of its sites.
            let browsers: Vec<(&str, Option<String>)> = grants
                .iter()
                .filter_map(|entry| match &entry.grant {
                    Grant::Browser { browser, .. } => model
                        .browsers
                        .items
                        .iter()
                        .find(|b| &b.id == browser)
                        .map(|b| (b.name.as_str(), None)),
                    _ => None,
                })
                .chain(model.browsers.items.iter().filter_map(|browser| {
                    let name = browser.name.as_str();
                    // Sites not read yet are not known to be none.
                    let Some(hosts) = model::site_hosts(model, agent, browser) else {
                        return model::site_by_site(browser)
                            .then(|| (name, Some("site by site".to_owned())));
                    };
                    match hosts.len() {
                        0 => None,
                        1 => Some((name, Some("1 site".to_owned()))),
                        n => Some((name, Some(format!("{n} sites")))),
                    }
                }))
                .collect();
            if let Some(((name, sites), more)) = browsers.split_first() {
                let mut said = Said::new(*name, Summary::Plain);
                said.note = note_on_first(sites.iter().cloned(), more.len())
                    .map(|note| (note, Summary::Quiet));
                said
            } else {
                Said::new("None", Summary::Quiet)
            }
        }
        Fold::Docker => {
            let docker = grants
                .iter()
                .any(|entry| matches!(entry.grant, Grant::Docker { .. }));
            let count = grants
                .iter()
                .filter(|g| matches!(g.grant, Grant::SshDestination(_)))
                .count();
            let mut parts = Vec::new();
            if docker {
                parts.push("Docker".to_owned());
            }
            match count {
                0 => {}
                1 => parts.push("1 SSH sign-in".to_owned()),
                n => parts.push(format!("{n} SSH sign-ins")),
            }
            if parts.is_empty() {
                Said::new("None", Summary::Quiet)
            } else {
                Said::new(parts.join(", "), Summary::Plain)
            }
        }
        Fold::Commands => match grants.iter().filter(|g| g.grant.is_command()).count() {
            0 => Said::new("None", Summary::Quiet),
            1 => Said::new("1 grant", Summary::Plain),
            count => Said::new(format!("{count} grants"), Summary::Plain),
        },
        Fold::Extras => super::extras::summary(access, refreshing),
        Fold::Development => super::development::summary(access, refreshing),
        Fold::Swarms => super::swarms::summary(access),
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
            Said::new(
                format!("{n} grant{} {what}", if n == 1 { "" } else { "s" }),
                Summary::Quiet,
            )
        }
        Fold::Manages => {
            let mut said = match access.target_scope.kind {
                ScopeKind::None => Said::new("No one", Summary::Quiet),
                ScopeKind::Team => Said::new("Its team", Summary::Plain),
                ScopeKind::Profile => Said::new("Every agent", Summary::Plain),
                ScopeKind::Unknown => return Some(Said::new("Not known", Summary::Quiet)),
            };
            let on = access.capabilities.values().filter(|on| **on).count();
            if on > 0 {
                let ending = if on == 1 { "y" } else { "ies" };
                said.note = Some((format!("{on} capabilit{ending}"), Summary::Quiet));
            }
            said
        }
        Fold::Role => {
            let mut said = match agent.role {
                Some(role) => Said::new(model::role_label(role), Summary::Plain),
                None => Said::new("No role", Summary::Quiet),
            };
            let superior = agent.superior.as_deref().unwrap_or("you");
            said.note = Some((format!("answers to {superior}"), Summary::Quiet));
            said
        }
    })
}

/// A row's note on the first of its items: that item's own notes, then how
/// many more there are; none when there is nothing to say.
fn note_on_first(notes: impl Iterator<Item = String>, more: usize) -> Option<String> {
    let notes: Vec<String> = notes
        .chain((more > 0).then(|| format!("{more} more")))
        .collect();
    (!notes.is_empty()).then(|| notes.join(", "))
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
    let next_start_only = waiting
        || refreshing
        || access.restart_context.as_deref().is_none_or(|ctx| {
            ctx.launch_state != LaunchState::Running
                || !ctx.has_identifiable_running_launch()
                || access.mode_pending_until_restart != Some(false)
                || access.live_mode != Some(mode)
        });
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
) -> Said {
    let (live, saved, pending) = (
        access.live_unsandboxed_skip_prompts,
        access.unsandboxed_skip_prompts,
        access.skip_prompts_pending_until_restart,
    );
    let note = match (live, saved, pending) {
        (Some(false), true, Some(true)) => "asks now, skips prompts on next start",
        (Some(true), false, Some(true)) => "runs commands without asking now, asks on next start",
        (Some(true), true, Some(false)) => "runs commands without asking",
        (Some(false), false, Some(false)) => "asks before running commands",
        (Some(false), false, Some(true)) => "asks now, change pending",
        (Some(true), true, Some(true)) => "runs commands without asking, change pending",
        _ => "live skip-prompts state unknown",
    };
    // Only a launch known to run as saved has nothing waiting or unknown.
    let tone = if pending == Some(false) && live == Some(saved) {
        Summary::Quiet
    } else {
        Summary::Warm
    };
    Said::noted("Unsandboxed", Summary::Plain, note, tone)
}

/// Summary line for the Runs row. Displays live state only from `live_mode`
/// and `live_unsandboxed_skip_prompts` when confirmed by `restart_context`,
/// and next-start settings only from top-level `mode` and
/// `unsandboxed_skip_prompts` (never from `restart_context.mode`). Missing
/// `restart_context` or an active refresh hold fails closed as unknown.
fn live_unknown_summary(access: &agent_interface_roster::profiles::access::AgentAccess) -> Said {
    match access.mode {
        Mode::Sandboxed => Said::noted(
            "Sandboxed on next start",
            Summary::Plain,
            "live state unknown",
            Summary::Warm,
        ),
        Mode::Unsandboxed if access.unsandboxed_skip_prompts => Said::noted(
            "Unsandboxed",
            Summary::Plain,
            "skips prompts on next start, live state unknown",
            Summary::Warm,
        ),
        Mode::Unsandboxed => Said::noted(
            "Unsandboxed",
            Summary::Plain,
            "asks on next start, live state unknown",
            Summary::Warm,
        ),
        Mode::Unknown => Said::new("Live state unknown", Summary::Warm),
    }
}

pub(super) fn runs_summary(agent: &Agent, refreshing: bool) -> Said {
    use agent_interface_roster::profiles::access::LaunchState;

    let access = &agent.access;
    if refreshing {
        return live_unknown_summary(access);
    }
    let Some(ctx) = access.restart_context.as_deref() else {
        return live_unknown_summary(access);
    };
    if ctx.launch_state == LaunchState::Unknown
        || (ctx.launch_state == LaunchState::Running && !ctx.has_identifiable_running_launch())
    {
        return live_unknown_summary(access);
    }
    if ctx.launch_state == LaunchState::Stopped {
        return match access.mode {
            Mode::Sandboxed => {
                Said::noted("Sandboxed", Summary::Plain, "next start", Summary::Quiet)
            }
            Mode::Unsandboxed if access.unsandboxed_skip_prompts => Said::noted(
                "Unsandboxed",
                Summary::Plain,
                "skips prompts on next start",
                Summary::Quiet,
            ),
            Mode::Unsandboxed => Said::noted(
                "Unsandboxed",
                Summary::Plain,
                "asks on next start",
                Summary::Quiet,
            ),
            Mode::Unknown => Said::new("Not known", Summary::Quiet),
        };
    }
    if let Some(waiting) = crate::desktop::agent_status::waiting_mode(access.confinement()) {
        return Said::new(waiting, Summary::Warm);
    }
    if access.mode_pending_until_restart.is_none() {
        return match access.mode {
            Mode::Sandboxed => Said::noted(
                "Sandboxed on next start",
                Summary::Plain,
                "live mode unknown",
                Summary::Warm,
            ),
            Mode::Unsandboxed => Said::noted(
                "Unsandboxed on next start",
                Summary::Plain,
                "live mode unknown",
                Summary::Warm,
            ),
            Mode::Unknown => Said::new("Live mode unknown", Summary::Warm),
        };
    }
    match access.live_mode {
        Some(Mode::Sandboxed) => Said::new("Sandboxed", Summary::Plain),
        Some(Mode::Unsandboxed) => live_skip_prompts_summary(access),
        Some(Mode::Unknown) | None => match access.mode {
            Mode::Sandboxed => Said::noted(
                "Sandboxed on next start",
                Summary::Plain,
                "live mode unknown",
                Summary::Warm,
            ),
            Mode::Unsandboxed => Said::noted(
                "Unsandboxed on next start",
                Summary::Plain,
                "live mode unknown",
                Summary::Warm,
            ),
            Mode::Unknown => Said::new("Live mode unknown", Summary::Warm),
        },
    }
}

/// Inline confinement mode live-vs-next-start note inside the Runs fold.
pub(super) fn mode_state_note(
    access: &agent_interface_roster::profiles::access::AgentAccess,
    refreshing: bool,
) -> Option<String> {
    use agent_interface_roster::profiles::access::LaunchState;

    const UNKNOWN: &str = "Whether the running launch has this mode is not known.";
    if refreshing {
        return Some(UNKNOWN.to_owned());
    }
    let Some(ctx) = access.restart_context.as_deref() else {
        return Some(UNKNOWN.to_owned());
    };
    if ctx.launch_state == LaunchState::Stopped {
        return None;
    }
    if ctx.launch_state == LaunchState::Unknown
        || (ctx.launch_state == LaunchState::Running && !ctx.has_identifiable_running_launch())
    {
        return Some(UNKNOWN.to_owned());
    }
    if let Some(waiting) = crate::desktop::agent_status::waiting_mode(access.confinement()) {
        Some(format!("{waiting}."))
    } else if access.mode_pending_until_restart.is_none() {
        Some(UNKNOWN.to_owned())
    } else {
        None
    }
}

/// Inline Skip prompts live-vs-next-start note inside the Runs fold.
pub(super) fn skip_prompts_state_note(
    access: &agent_interface_roster::profiles::access::AgentAccess,
    refreshing: bool,
) -> Option<&'static str> {
    use agent_interface_roster::profiles::access::LaunchState;

    if refreshing {
        return Some("Whether the running launch has this setting is not known.");
    }
    let Some(ctx) = access.restart_context.as_deref() else {
        return Some("Whether the running launch has this setting is not known.");
    };
    if ctx.launch_state == LaunchState::Stopped {
        return Some("Saved for the agent's next start.");
    }
    if ctx.launch_state == LaunchState::Unknown
        || (ctx.launch_state == LaunchState::Running && !ctx.has_identifiable_running_launch())
    {
        return Some("Whether the running launch has this setting is not known.");
    }
    match (
        access.live_unsandboxed_skip_prompts,
        access.unsandboxed_skip_prompts,
        access.skip_prompts_pending_until_restart,
    ) {
        (Some(false), true, Some(true)) => {
            Some("Still asks until the next restart, when Skip prompts will turn on.")
        }
        (Some(true), false, Some(true)) => Some(
            "Still runs commands without asking until the next restart, when Skip prompts will \
             turn off.",
        ),
        (None, _, Some(true)) => {
            Some("Waits for a restart; whether the running launch has it is not known.")
        }
        (_, _, Some(true)) => Some("Waits for the agent to restart."),
        (None, _, _) | (_, _, None) => {
            Some("Whether the running launch has this setting is not known.")
        }
        _ => None,
    }
}
