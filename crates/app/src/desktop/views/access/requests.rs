//! Board E: the requests for access, waiting first, each card with what it
//! asks for, why, and Backbone's warning; then the decided ones.
use super::{Menu, Pane, model};
use crate::desktop::{
    components::{self as ui, Button},
    design::{colors, tokens},
    views::connections::hinted,
};
use agent_interface_roster::profiles::access::{Grant, Request, RequestState};
use chrono::{DateTime, FixedOffset};
use gpui::{Context, Div, SharedString, Stateful, div, prelude::*, px};

/// Which requests the view lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Waiting,
    Decided,
}

/// What a card's requests are decided with when Backbone's records say
/// approving changes nothing.
const NOT_NEEDED: &str = "Not needed: it already reaches this.";

impl Pane {
    pub(super) fn requests_view(&self, cx: &mut Context<Self>) -> Div {
        let Some(model) = &self.model else {
            return div();
        };
        let t = tokens();
        let now = chrono::Local::now().fixed_offset();
        let mut column = div()
            .id("access-requests")
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(t.space.s12))
            .px(px(t.space.s20))
            .pt(px(t.space.s12))
            .pb(px(t.space.s16));
        match self.tab {
            Tab::Waiting => {
                let pending = self.listed_pending();
                let (on_you, on_agent) = model::waiting_refs(&pending);
                if !on_you.is_empty() {
                    column = column.child(heading("WAITING ON YOU", model::from_agents(&on_you)));
                    for card in model::cards(&on_you) {
                        column = column.child(self.waiting_card(&card, model, true, &now, cx));
                    }
                }
                if !on_agent.is_empty() {
                    column = column.child(heading(
                        "WAITING ON AN AGENT",
                        format!("{} · you can decide these too", on_agent.len()),
                    ));
                    for card in model::cards(&on_agent) {
                        column = column.child(self.waiting_card(&card, model, false, &now, cx));
                    }
                }
                if on_you.is_empty() && on_agent.is_empty() {
                    column = column.child(ui::group_note("Nothing waits for a decision."));
                }
            }
            Tab::Decided => {
                let decided: Vec<&Request> = model
                    .decided
                    .iter()
                    .flatten()
                    .filter(|r| self.agent_filter.as_ref().is_none_or(|a| &r.agent == a))
                    .collect();
                if decided.is_empty() && model.decided.is_some() {
                    column = column.child(ui::group_note("Nothing has been decided yet."));
                }
                for request in decided {
                    let agent_machine =
                        model.agent(&request.agent).and_then(|a| a.machine.as_ref());
                    column = column.child(decided_card(request, agent_machine, &now));
                }
                if let Some(before) = self.decided_before {
                    column = column.child(
                        ui::link(div().id("access-decided-older").child("Show older")).on_click(
                            cx.listener(move |pane, _, _, cx| {
                                pane.read_decided(Some(before), cx);
                            }),
                        ),
                    );
                }
            }
        }
        div()
            .w_full()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.header(
                "shield",
                "Access",
                |profile| format!("what agents in {profile} have asked for"),
                cx,
            ))
            .child(self.requests_toolbar(model, &now, cx))
            .children(self.notice_band(cx))
            .child(column)
            .child(ui::view_footer(
                &[
                    ("↑↓", "move"),
                    ("a", "approve"),
                    ("r", "refuse"),
                    ("n", "note"),
                ],
                "backbone access requests --pending",
            ))
    }

    fn requests_toolbar(
        &self,
        model: &model::Model,
        now: &DateTime<FixedOffset>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let (on_you, on_agent) = model::waiting(&model.pending);
        let count = on_you.len() + on_agent.len();
        let filter_label = match self.agent_filter.as_deref() {
            None => "All agents".to_owned(),
            Some(name) if name.trim().is_empty() => "Unknown agent".to_owned(),
            Some(name) => name.to_owned(),
        };
        let filter = ui::chip("access-agent-filter", filter_label, false)
            .gap(px(t.space.s6))
            .text_color(c.text_2)
            .child(ui::icon("chevron-down", t.size.icon - 3.0, c.muted));
        ui::view_toolbar()
            .child(
                ui::segments()
                    .child(
                        ui::segment(
                            "access-tab-waiting",
                            format!("Waiting · {count}"),
                            self.tab == Tab::Waiting,
                        )
                        .on_click(cx.listener(|pane, _, _, cx| {
                            if pane.tab != Tab::Waiting {
                                pane.tab = Tab::Waiting;
                                pane.restore_note_draft(cx);
                            }
                            cx.notify();
                        })),
                    )
                    .child(
                        ui::segment("access-tab-decided", "Decided", self.tab == Tab::Decided)
                            .on_click(cx.listener(|pane, _, window, cx| {
                                if pane.tab != Tab::Decided {
                                    pane.save_note_draft(cx);
                                    pane.noting = None;
                                    pane.leave_field(window, cx);
                                    pane.tab = Tab::Decided;
                                    pane.read_decided(None, cx);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(self.with_menu(
                Menu::AgentFilter,
                filter,
                true,
                |cx| {
                    let mut asking: Vec<&str> = model
                        .pending
                        .iter()
                        .chain(model.decided.iter().flatten())
                        .map(|r| r.agent.as_str())
                        .collect();
                    asking.sort_unstable();
                    asking.dedup();
                    std::iter::once(None)
                        .chain(asking.into_iter().map(|name| Some(name.to_owned())))
                        .map(|choice| {
                            let (item_id, label, mono) = match choice.as_deref() {
                                None => (
                                    "access-agent-filter-All agents".to_owned(),
                                    "All agents".to_owned(),
                                    false,
                                ),
                                Some("") => (
                                    "access-agent-filter-unknown".to_owned(),
                                    "Unknown agent".to_owned(),
                                    false,
                                ),
                                Some(name) if name.trim().is_empty() => (
                                    format!("access-agent-filter-unknown-{}", name.len()),
                                    "Unknown agent".to_owned(),
                                    false,
                                ),
                                Some(name) => {
                                    (format!("access-agent-filter-{name}"), name.to_owned(), true)
                                }
                            };
                            let current = choice == self.agent_filter;
                            ui::menu_item(
                                SharedString::from(item_id),
                                current.then(|| ui::icon("check", t.size.icon, c.accent)),
                                label,
                                None,
                            )
                            .when(mono, |el| el.font_family(t.font.mono.clone()))
                            .on_click(cx.listener(
                                move |pane, _, window, cx| {
                                    pane.save_note_draft(cx);
                                    pane.noting = None;
                                    pane.leave_field(window, cx);
                                    pane.agent_filter = choice.clone();
                                    pane.menu = None;
                                    pane.card = None;
                                    pane.restore_note_draft(cx);
                                    cx.notify();
                                },
                            ))
                        })
                        .collect()
                },
                cx,
            ))
            .child(div().flex_1())
            .children(model::oldest_wait(&model.pending, now))
    }

    fn waiting_card(
        &self,
        card: &[&Request],
        model: &model::Model,
        on_you: bool,
        now: &DateTime<FixedOffset>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let first = card[0];
        // Requests come newest first; a card says how long its oldest waited.
        let oldest = card.last().copied().unwrap_or(first);
        let ids: Vec<i64> = card.iter().map(|r| r.id).collect();
        let key = model::card_key(&ids);
        let focused = self.card == Some(key);
        let not_needed = model
            .agent(&first.agent)
            .and_then(|agent| model::not_needed(agent, card));
        let frame = div()
            .w_full()
            .flex()
            .flex_shrink_0()
            .flex_col()
            .rounded(px(t.radius.card))
            .bg(c.panel)
            .border(px(t.size.hairline))
            .border_color(match (focused, on_you) {
                (true, _) => c.focus,
                (false, true) => c.accent,
                (false, false) => c.line,
            })
            .overflow_hidden();
        let frame = self.busy(&format!("access-decide-{key}"), frame);
        let strip = on_you.then(|| {
            ui::text(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .h(px(t.size.view_footer))
                    .px(px(t.space.s14))
                    .bg(c.accent_soft)
                    .whitespace_nowrap(),
                &t.text.status,
            )
            .child(ui::icon("clock", t.size.icon - 1.0, c.accent_text))
            .child(
                div()
                    .text_color(c.accent_text)
                    .font_weight(t.text.row_selected.weight())
                    .child("Waiting on you"),
            )
            .child(div().flex_1())
            .child(
                ui::text(div().text_color(c.text_2), &t.text.meta)
                    .child(model::asked(oldest, now, false)),
            )
        });
        let (verb, object) = model::phrase(card);
        let agent_display = if first.agent.trim().is_empty() {
            "Unknown agent".to_owned()
        } else {
            first.agent.clone()
        };
        let who = ui::text(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .px(px(t.space.s14))
                .pt(px(t.space.s12))
                .whitespace_nowrap(),
            &t.text.row,
        )
        .child(ui::agent_mark(
            &agent_display,
            t.size.icon_large + t.space.s4,
        ))
        .child(ui::text(
            ui::mono(agent_display).text_color(c.text),
            &t.text.status,
        ))
        .child(div().text_color(c.muted).child(verb))
        .children(object.map(object_chip))
        .children(grant_machine(
            &first.grant,
            model.agent(&first.agent).and_then(|a| a.machine.as_ref()),
        ))
        .when(!on_you, |el| {
            el.child(div().flex_1())
                .child(
                    ui::text(div().text_color(c.muted), &t.text.meta).child(format!(
                        "waits on {} · {}",
                        first.waits_on.clone().unwrap_or_default(),
                        model::asked(oldest, now, true)
                    )),
                )
        });
        let indent = indent();
        let reasons = if card.len() == 1 {
            quoted(&first.reason).pl(px(indent)).pt(px(t.space.s8))
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(t.space.s8))
                .pl(px(indent))
                .pr(px(t.space.s14))
                .pt(px(t.space.s10))
                .children(card.iter().map(|request| {
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s2 + 1.0))
                        .children(model::thing(&request.grant).map(|thing| {
                            ui::text(ui::mono(thing).text_color(c.text), &t.text.status)
                        }))
                        .child(quoted(&request.reason).pr_0())
                }))
        };
        // Each different warning Backbone served for the card's requests.
        let mut warnings: Vec<String> = Vec::new();
        for warning in card.iter().filter_map(|r| r.warning.clone()) {
            if !warnings.contains(&warning) {
                warnings.push(warning);
            }
        }
        let warnings = warnings
            .into_iter()
            .map(|warning| note_line("triangle-alert", c.accent_text, warning).pl(px(indent)));
        let unreadable = card.iter().any(|r| !model::request_actionable(r));
        let stale = !model.pending_fresh;
        let actionable = !unreadable && !stale;
        let reach = (!unreadable)
            .then_some(not_needed.clone())
            .flatten()
            .map(|note| note_line("info", c.muted, note).pl(px(indent)));
        let local_name = self.local_machine_name(model);
        // A browser asked for on this machine that is not there yet is made
        // from here, as new browsers are made on this machine.
        let missing = match &first.grant {
            Grant::Browser {
                browser: Some(id), ..
            } if actionable
                && model.browsers_read
                && !model.browsers.items.iter().any(|b| &b.id == id)
                && card.iter().all(|r| {
                    matches!(
                        &r.grant,
                        Grant::Browser {
                            machine,
                            machine_name,
                            ..
                        } if self.request_on_this_machine(
                            machine.as_deref(),
                            machine_name.as_deref(),
                            model.agent(&r.agent).and_then(|a| a.machine.as_ref()),
                            local_name,
                        )
                    )
                }) =>
            {
                Some(id.clone())
            }
            _ => None,
        };
        let absent = missing.as_ref().map(|id| {
            note_line(
                "info",
                c.muted,
                format!("There is no browser {id} yet. Saving one made here answers this request."),
            )
            .pl(px(indent))
        });
        let note = (actionable && self.noting == Some(key)).then(|| {
            div()
                .pl(px(indent))
                .pr(px(t.space.s14))
                .pt(px(t.space.s10))
                .child(ui::field_frame(true).h(px(t.size.button)).child(hinted(
                    &self.note_field,
                    "A note for the agent",
                    cx,
                )))
        });
        let error = self
            .note_drafts
            .get(&key)
            .and_then(|draft| draft.error.as_ref())
            .map(|message| {
                super::inline_error(message.clone())
                    .pl(px(indent))
                    .pr(px(t.space.s14))
                    .pt(px(t.space.s8))
            });
        let approve = |label: &'static str, kind: Button| {
            let ids = ids.clone();
            ui::button(
                SharedString::from(format!("access-approve-{key}")),
                label,
                kind,
            )
            .h(px(t.size.button - t.space.s2))
            .on_click(
                cx.listener(move |pane, _, window, cx| pane.decide(ids.clone(), true, window, cx)),
            )
        };
        let refuse = {
            let ids = ids.clone();
            text_button(format!("access-refuse-{key}"), "Refuse").on_click(
                cx.listener(move |pane, _, window, cx| pane.decide(ids.clone(), false, window, cx)),
            )
        };
        let mut actions = ui::text(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .mt(px(t.space.s12))
                .px(px(t.space.s14))
                .py(px(t.space.s10))
                .border_t(px(t.size.hairline))
                .border_color(c.line)
                .whitespace_nowrap(),
            &t.text.row,
        );
        if unreadable {
            actions = actions.child(
                ui::text(div().text_color(c.muted), &t.text.meta)
                    .child("This version can't change this."),
            );
        } else if stale {
            actions = actions.child(
                ui::text(div().text_color(c.muted), &t.text.meta)
                    .child("Waiting for a fresh read before deciding."),
            );
        } else if let Some(id) = missing {
            let agents: Vec<(String, i64)> = card.iter().map(|r| (r.agent.clone(), r.id)).collect();
            actions = actions
                .child(
                    ui::button(
                        SharedString::from(format!("access-make-{key}")),
                        "Make it",
                        Button::Primary,
                    )
                    .h(px(t.size.button - t.space.s2))
                    .on_click(cx.listener(move |pane, _, window, cx| {
                        pane.start_new(Some((id.clone(), agents.clone())), window, cx);
                    })),
                )
                .child(refuse);
        } else if not_needed.is_some() {
            let close = match card.len() {
                1 => "Close as not needed".to_owned(),
                2 => "Close both as not needed".to_owned(),
                n => format!("Close all {n} as not needed"),
            };
            let closed = ids.clone();
            actions = actions
                .child(
                    ui::button(
                        SharedString::from(format!("access-close-{key}")),
                        close,
                        Button::Secondary,
                    )
                    .h(px(t.size.button - t.space.s2))
                    .on_click(cx.listener(move |pane, _, window, cx| {
                        pane.leave_field(window, cx);
                        pane.decide_with(closed.clone(), false, NOT_NEEDED.into(), None, cx);
                    })),
                )
                .child(approve("Approve anyway", Button::Secondary).bg(gpui::transparent_black()))
                .child(refuse);
        } else if on_you {
            let note_label = if self.noting != Some(key)
                && self
                    .note_drafts
                    .get(&key)
                    .is_some_and(|draft| !draft.text.is_empty())
            {
                "Edit note"
            } else {
                "Add a note"
            };
            actions = actions
                .child(approve("Approve", Button::Primary))
                .child(refuse)
                .child(
                    text_button(format!("access-note-{key}"), note_label)
                        .text_color(c.muted)
                        .on_click(cx.listener(move |pane, _, window, cx| {
                            pane.open_note(key, window, cx);
                        })),
                );
        } else {
            actions = actions
                .child(approve("Approve", Button::Secondary))
                .child(refuse);
        }
        frame
            .children(strip)
            .child(who)
            .child(reasons)
            .children(warnings)
            .children(reach)
            .children(absent)
            .children(note)
            .children(error)
            .child(actions)
    }
}

/// The chip for the machine a request's grant is on; none for a repository
/// or when Backbone reported no machine.
fn grant_machine(grant: &Grant, fallback: Option<&agent_interface_roster::Machine>) -> Option<Div> {
    let (id, name) = model::machine(grant)?;
    model::machine_label(id, name, fallback).map(ui::machine_chip)
}

/// Where a card's lines start, under the agent's name.
fn indent() -> f32 {
    let t = tokens();
    t.space.s14 + t.size.icon_large + t.space.s4 + t.space.s8
}

/// A section label over the cards, with its count.
fn heading(label: &'static str, note: String) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .items_baseline()
        .gap(px(t.space.s8))
        .px(px(t.space.s2))
        .child(ui::text(div().text_color(c.muted), &t.text.label).child(label))
        .child(ui::text(div().text_color(c.muted), &t.text.meta).child(note))
}

/// What a request asks for, on a tinted chip, as the board draws a browser.
fn object_chip(object: String) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .h(px(t.size.chip))
            .px(px(t.space.s8))
            .rounded(px(t.radius.icon_button))
            .bg(c.selected)
            .font_family(t.font.mono.clone())
            .text_color(c.text),
        &t.text.status,
    )
    .child(object)
}

/// The agent's reason, in quotes.
fn quoted(reason: &str) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div().pr(px(t.space.s14)).text_color(c.text_2),
        &t.text.status,
    )
    .child(format!("“{}”", reason.trim()))
}

/// A line under the reason with its icon: Backbone's warning, or why
/// approving changes nothing.
fn note_line(icon: &'static str, tint: gpui::Rgba, note: String) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .items_start()
            .gap(px(t.space.s8))
            .pr(px(t.space.s14))
            .pt(px(t.space.s8))
            .text_color(c.text_2),
        &t.text.status,
    )
    .child(ui::icon(icon, t.size.icon - 1.0, tint).mt(px(t.space.s2)))
    .child(div().flex_1().min_w_0().child(note))
}

/// A quiet button that is only its label.
fn text_button(id: String, label: &'static str) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(SharedString::from(id))
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.button - t.space.s2))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .text_color(c.text_2)
            .cursor_pointer()
            .hover(|el| el.bg(colors().hover)),
        &t.text.row,
    )
    .child(label)
}

/// A decided request: who asked for what, how it ended and when.
fn decided_card(
    request: &Request,
    agent_machine: Option<&agent_interface_roster::Machine>,
    now: &DateTime<FixedOffset>,
) -> Div {
    let (t, c) = (tokens(), colors());
    let (verb, object) = model::phrase(&[request]);
    let when = model::decided_at(request, now)
        .map(|at| format!(" · {at}"))
        .unwrap_or_default();
    let tint = if request.state == RequestState::Approved {
        c.ok
    } else {
        c.muted
    };
    let unreadable = !model::request_readable(request);
    let agent_display = if request.agent.trim().is_empty() {
        "Unknown agent".to_owned()
    } else {
        request.agent.clone()
    };
    div()
        .w_full()
        .flex()
        .flex_shrink_0()
        .flex_col()
        .pb(px(t.space.s12))
        .rounded(px(t.radius.card))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(c.line)
        .child(
            ui::text(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .px(px(t.space.s14))
                    .pt(px(t.space.s12))
                    .whitespace_nowrap(),
                &t.text.row,
            )
            .child(ui::agent_mark(
                &agent_display,
                t.size.icon_large + t.space.s4,
            ))
            .child(ui::text(
                ui::mono(agent_display).text_color(c.text),
                &t.text.status,
            ))
            .child(div().text_color(c.muted).child(verb))
            .children(object.map(object_chip))
            .children(grant_machine(&request.grant, agent_machine))
            .child(div().flex_1())
            .child(
                ui::text(div().text_color(tint), &t.text.meta)
                    .child(format!("{}{when}", model::decided_label(request))),
            ),
        )
        .child(quoted(&request.reason).pl(px(indent())).pt(px(t.space.s8)))
        .when(unreadable, |card| {
            card.child(
                note_line("info", c.muted, "This version can't change this.".into())
                    .pl(px(indent())),
            )
        })
        .when(!request.note.trim().is_empty(), |card| {
            card.child(note_line("message-square", c.muted, request.note.clone()).pl(px(indent())))
        })
}
