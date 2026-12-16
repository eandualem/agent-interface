//! Answered, withdrawn, and replaced decision history rendering.

use agent_interface_roster::views::{
    decisions::{Decision, DecisionPage, DecisionState, Event},
    epoch_seconds,
};
use gpui::{AnyElement, Context, SharedString, Stateful, Window, div, prelude::*, px};

use super::super::{
    ViewPane,
    clock::Local,
    selection::{row_text, text as selectable},
};
use super::{
    column,
    queue::{act, block_element, link_text, node_title, plan_of, trace_rows},
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    name::{NameEvent, NameField},
};

/// The answered, withdrawn and replaced decisions, by the day they closed.
pub(super) fn history(
    pane: &mut ViewPane,
    page: &DecisionPage,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let find = match pane.reports.waiting.find.clone() {
        Some(field) => field,
        None => {
            let field = cx.new(|cx| NameField::bare_filter(window, cx));
            let subscription = cx.subscribe(&field, |pane, _, event: &NameEvent, cx| {
                match event {
                    NameEvent::Changed(query) => pane.reports.waiting.query = query.clone(),
                    // Escape closes what is open over the list, then gives
                    // the keys back to it.
                    NameEvent::Cancel => {
                        if !pane.reports.waiting.escape() {
                            cx.emit(super::super::ViewEvent::Focus);
                        }
                    }
                    NameEvent::Save => {}
                }
                cx.notify();
            });
            pane.reports.waiting._find = Some(subscription);
            pane.reports.waiting.find = Some(field.clone());
            field
        }
    };
    let waiting = &pane.reports.waiting;
    let mut agents: Vec<String> = page
        .items
        .iter()
        .map(|d| d.asked_by.name().to_owned())
        .collect();
    agents.sort();
    agents.dedup();
    let query = waiting.query.trim().to_lowercase();
    let items: Vec<&Decision> = page
        .items
        .iter()
        .filter(|d| {
            waiting
                .agent
                .as_deref()
                .is_none_or(|agent| d.asked_by.name() == agent)
        })
        .filter(|d| {
            query.is_empty()
                || [&d.question, &d.outline, &d.about]
                    .iter()
                    .any(|text| text.to_lowercase().contains(&query))
        })
        .collect();
    let focused = find.read(cx).focus.is_focused(window);
    let agent_label = waiting.agent.clone().unwrap_or_else(|| "All agents".into());
    let head = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(t.space.s12))
        .gap_y(px(t.space.s8))
        .pb(px(t.space.s6))
        .child(
            ui::text(
                div().flex_1().min_w(px(200.)).text_color(c.text),
                &t.text.figure,
            )
            .text_size(px(t.size.decision_heading))
            .child("Answered"),
        )
        .child(
            ui::field_frame(focused)
                .w(px(t.size.decision_find))
                .flex_shrink(1.)
                .h(px(t.size.decision_note - 2.0))
                .child(ui::icon("search", t.size.icon - 1.0, c.muted))
                .child(super::super::connections::hinted(
                    &find,
                    "Find a decision",
                    cx,
                )),
        )
        .child(
            act("waiting-agents".into())
                .border(px(t.size.hairline))
                .border_color(ui::rule_strong())
                .h(px(t.size.decision_note - 2.0))
                .child(agent_label)
                .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted))
                .on_click(cx.listener(|pane, _, _, cx| {
                    let waiting = &mut pane.reports.waiting;
                    waiting.choosing_agent = !waiting.choosing_agent;
                    cx.notify();
                })),
        );
    let mut list = column()
        .pt(px(t.space.s18))
        .pb(px(t.space.s24))
        .gap(px(t.space.s6))
        .child(head);
    if let Some(failure) = waiting.failure.clone() {
        list = list.child(ui::notice_with(
            "triangle-alert",
            selectable(pane, &failure, cx),
            None,
        ));
    }
    if let Some(failure) = waiting.link_failure() {
        list = list.child(ui::notice_with(
            "triangle-alert",
            selectable(pane, failure, cx),
            None,
        ));
    }
    if waiting.choosing_agent {
        let mut choices = div().flex().flex_col().pb(px(t.space.s8));
        for agent in std::iter::once(None).chain(agents.iter().cloned().map(Some)) {
            let name = agent.clone().unwrap_or_else(|| "All agents".into());
            choices = choices.child(
                ui::row(
                    SharedString::from(format!("waiting-agent-{name}")),
                    waiting.agent == agent,
                )
                .child(name)
                .on_click(cx.listener(move |pane, _, _, cx| {
                    let waiting = &mut pane.reports.waiting;
                    waiting.agent = agent.clone();
                    waiting.choosing_agent = false;
                    cx.notify();
                })),
            );
        }
        list = list.child(choices);
    }
    if items.is_empty() {
        list = list.child(ui::group_note(if page.items.is_empty() {
            "No decision has been answered yet."
        } else {
            "No answered decision matches."
        }));
    }
    let now = Local::now();
    // The day of the last heading drawn, itself none for "Undated".
    let mut day: Option<Option<Local>> = None;
    for decision in items {
        let closed = decision
            .closed_at()
            .and_then(epoch_seconds)
            .and_then(Local::at);
        let new_day = match (&day, &closed) {
            (None, _) => true,
            (Some(Some(day)), Some(closed)) => !day.same_day(closed),
            (Some(None), None) => false,
            _ => true,
        };
        if new_day {
            let label = match &closed {
                Some(closed) => closed.day_name(&now),
                None => "Undated".into(),
            };
            list = list.child(
                ui::text(
                    div()
                        .pt(px(t.space.s12))
                        .pb(px(t.space.s2))
                        .text_color(c.muted),
                    &t.text.label,
                )
                .child(label.to_uppercase()),
            );
            day = Some(closed);
        }
        list = list.child(answered(pane, decision, closed, cx));
    }
    let mut paging = div()
        .flex()
        .justify_center()
        .gap(px(t.space.s8))
        .pt(px(t.space.s14));
    if !pane.reports.waiting.pages.is_empty() {
        paging = paging.child(
            ui::chip("waiting-newer", "Newer", false).on_click(cx.listener(|pane, _, _, cx| {
                pane.reports.waiting.pages.pop();
                pane.refetch(true, cx);
            })),
        );
    }
    if let Some(older) = page.older.clone() {
        paging = paging.child(ui::chip("waiting-older", "Show older", false).on_click(
            cx.listener(move |pane, _, _, cx| {
                pane.reports.waiting.pages.push(Some(older.clone()));
                pane.refetch(true, cx);
            }),
        ));
    }
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .id("waiting-history")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(list.child(paging)),
        )
        .child(ui::column_footer(
            &[],
            "An answer cannot be edited here. To change your mind, tell the agent; the new decision is recorded beside the old one.",
        ))
        .into_any_element()
}

/// What the person answered, on one line.
fn answer_line(pane: &ViewPane, decision: &Decision, cx: &Context<ViewPane>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let line = ui::text(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(t.space.s6))
            .text_color(c.muted),
        &t.text.status,
    );
    let outcome = decision.timeline.iter().rev().find_map(|e| match &e.event {
        Event::Outcome { text, .. } => Some(text.clone()),
        _ => None,
    });
    match (decision.state, &decision.answer, decision.chosen()) {
        (DecisionState::Withdrawn, ..) => {
            let reason = decision.timeline.iter().rev().find_map(|e| match &e.event {
                Event::Withdrawn { reason } => Some(reason.clone()),
                _ => None,
            });
            line.child(row_text(
                pane,
                &match reason {
                    Some(reason) => format!("Withdrawn by the agent: {reason}"),
                    None => "Withdrawn by the agent".into(),
                },
                cx,
            ))
        }
        (DecisionState::Superseded, None, _) => {
            line.child("Replaced by a newer question before you answered")
        }
        (_, Some(answer), Some(choice)) => {
            let line = line.child("You chose").child(
                ui::text(
                    div()
                        .px(px(t.space.s6))
                        .rounded(px(t.radius.key))
                        .bg(c.selected)
                        .text_color(c.text),
                    &t.text.status,
                )
                .child(row_text(pane, &choice.label, cx)),
            );
            match (&answer.note, outcome) {
                (Some(note), _) => {
                    line.child(row_text(pane, &format!("and added a note: {note}"), cx))
                }
                (None, Some(outcome)) => line.child(row_text(pane, &outcome, cx)),
                (None, None) => line,
            }
        }
        (_, Some(answer), None) => line.child(row_text(
            pane,
            &format!(
                "You wrote your own answer: {}",
                answer.note.clone().unwrap_or_default()
            ),
            cx,
        )),
        _ => line.child("Closed"),
    }
}

/// One closed decision; opened, the question as it was put, what happened
/// next, and its trace.
fn answered(
    pane: &ViewPane,
    decision: &Decision,
    closed: Option<Local>,
    cx: &mut Context<ViewPane>,
) -> Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let waiting = &pane.reports.waiting;
    let id = decision.decision_id.clone();
    let open = waiting.shown.as_deref() == Some(id.as_str());
    let done = decision.state == DecisionState::Answered;
    let row = div()
        .id(SharedString::from(format!("waiting-answered-{id}")))
        .flex()
        .items_start()
        .gap(px(t.space.s12))
        .px(px(t.space.s14))
        .py(px(t.space.s10))
        .rounded(px(t.radius.slot))
        .cursor_pointer()
        // Closed, its ground overhangs the column by its own inset, so its
        // mark starts on the column's edge, under the heading.
        .when(!open, |el| {
            el.mx(px(-t.space.s14)).hover(|el| el.bg(c.hover))
        })
        .child(div().pt(px(t.space.s2)).child(if done {
            ui::icon("check", t.size.icon, c.ok)
        } else {
            ui::icon("minus", t.size.icon, c.muted)
        }))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(t.space.s4))
                .child(
                    ui::text(
                        div().text_color(c.text),
                        if open {
                            &t.text.card_title
                        } else {
                            &t.text.row
                        },
                    )
                    .child(row_text(pane, &decision.question, cx)),
                )
                .child(answer_line(pane, decision, cx)),
        )
        .child(
            ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta).child(format!(
                "{} · {}",
                decision.asked_by.name(),
                closed.map(|at| at.time()).unwrap_or_default()
            )),
        )
        .on_click(cx.listener(move |pane, event, _, cx| {
            if pane.selection.borrow().dragged(event) {
                return;
            }
            let waiting = &mut pane.reports.waiting;
            waiting.shown = if waiting.shown.as_deref() == Some(id.as_str()) {
                None
            } else {
                Some(id.clone())
            };
            waiting.trace = false;
            cx.notify();
        }));
    if !open {
        return row;
    }
    let label = |text: &'static str| ui::text(div().text_color(c.muted), &t.text.label).child(text);
    let outline = selectable(pane, &decision.outline, cx);
    let mut options = div()
        .flex()
        .flex_wrap()
        .gap(px(t.space.s8))
        .pt(px(t.space.s2));
    for choice in &decision.options {
        let chosen = decision.chosen().map(|c| &c.option_id) == Some(&choice.option_id);
        let chip = ui::text(
            div()
                .min_h(px(t.size.decision_option - 10.0))
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .px(px(t.space.s12))
                .py(px(t.space.s4))
                .rounded(px(t.radius.slot)),
            &t.text.row,
        );
        options = options.child(if chosen {
            chip.bg(c.accent)
                .text_color(c.on_accent)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(ui::icon("check", t.size.icon - 1.0, c.on_accent))
                .child(selectable(pane, &choice.label, cx))
                .when(choice.recommended, |el| {
                    el.child(
                        ui::text(div().font_weight(gpui::FontWeight::NORMAL), &t.text.meta)
                            .child("recommended"),
                    )
                })
        } else {
            chip.border(px(t.size.hairline))
                .border_color(ui::rule_strong())
                .text_color(c.muted)
                .child(selectable(pane, &choice.label, cx))
                .when(choice.recommended, |el| {
                    el.child(ui::text(div(), &t.text.meta).child("recommended"))
                })
        });
    }
    let details = (!decision.details.is_empty()).then(|| {
        let mut prose = ui::text(
            div()
                .pt(px(t.space.s8))
                .max_w(px(t.size.decision_prose))
                .flex()
                .flex_col()
                .gap(px(t.space.s10))
                .text_color(c.text_2),
            &t.text.doc_body,
        );
        for block in &decision.details {
            prose = prose.child(block_element(pane, block, cx));
        }
        prose
    });
    let mut next = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s6))
        .child(label("WHAT HAPPENED NEXT"));
    // What came after the answer; for one never answered, all of it.
    let from = decision
        .timeline
        .iter()
        .position(|e| e.event == Event::Answered)
        .unwrap_or(0);
    for (i, entry) in decision.timeline.iter().enumerate().skip(from) {
        let Some(text) = event_text(decision, &entry.event) else {
            continue;
        };
        let when = epoch_seconds(&entry.at)
            .and_then(Local::at)
            .map(|at| {
                format!(
                    "{} {}",
                    at.date().split(' ').next().unwrap_or_default(),
                    at.time()
                )
            })
            .unwrap_or_default();
        let unblocked = match &entry.event {
            Event::DependencyResolved { node } => plan_of(node).map(|_| node.clone()),
            _ => None,
        };
        next = next.child(
            ui::text(div().flex().gap(px(t.space.s12)), &t.text.row)
                .child(
                    ui::text(
                        div()
                            .flex_shrink_0()
                            .w(px(t.size.decision_when))
                            .text_color(c.muted),
                        &t.text.status,
                    )
                    .child(selectable(pane, &when, cx)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "waiting-event-{}-{i}",
                            decision.decision_id
                        )))
                        .flex_1()
                        .text_color(if unblocked.is_some() {
                            c.info
                        } else {
                            c.text_2
                        })
                        .when_some(unblocked, |el, node| {
                            el.cursor_pointer().on_click(cx.listener(
                                move |pane, event, window, cx| {
                                    if !pane.selection.borrow().dragged(event) {
                                        super::open_link(pane, &node, window, cx)
                                    }
                                },
                            ))
                        })
                        .child(row_text(pane, &text, cx)),
                ),
        );
    }
    let trace_open = waiting.trace;
    let author_id = decision.asked_by.author_id.clone();
    let mut trace = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s6))
        .px(px(t.space.s12))
        .py(px(t.space.s10))
        .rounded(px(t.radius.slot))
        .bg(c.field)
        .border(px(t.size.hairline))
        .border_color(ui::rule())
        .child(
            div()
                .id(SharedString::from(format!(
                    "waiting-trace-{}",
                    decision.decision_id
                )))
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .cursor_pointer()
                .child(ui::icon(
                    if trace_open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    t.size.icon - 2.0,
                    c.muted,
                ))
                .child(div().flex_1().child(label("TRACE")))
                .child(
                    ui::text(div().text_color(c.muted), &t.text.meta)
                        .child("links as they were when it was asked"),
                )
                .on_click(cx.listener(|pane, _, _, cx| {
                    pane.reports.waiting.trace = !pane.reports.waiting.trace;
                    cx.notify();
                })),
        );
    if trace_open {
        trace = trace.child(trace_rows(decision, cx)).child(
            ui::text(div().flex().flex_wrap().gap_x(px(t.space.s12)), &t.text.row)
                .child(
                    ui::text(
                        div()
                            .flex_shrink_0()
                            .w(px(t.size.decision_trace))
                            .text_color(c.muted),
                        &t.text.status,
                    )
                    .child("Messages"),
                )
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "waiting-messages-{}",
                            decision.decision_id
                        )))
                        .cursor_pointer()
                        .underline()
                        .text_color(c.text_2)
                        .child(format!("Open {} in Interactions", decision.asked_by.name()))
                        .on_click(cx.listener(move |pane, _, window, cx| {
                            pane.chat_with(author_id.clone(), window, cx);
                        })),
                ),
        );
    }
    div()
        .id(SharedString::from(format!(
            "waiting-shown-{}",
            decision.decision_id
        )))
        .flex()
        .flex_col()
        .pt(px(t.space.s2))
        .pb(px(t.space.s14))
        .rounded(px(t.radius.popover))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(ui::rule_strong())
        .child(row)
        .child(
            ui::text(
                div()
                    .pl(px(t.space.s28 + t.space.s14))
                    .pr(px(t.space.s16))
                    .pt(px(t.space.s4))
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s16))
                    .text_color(c.text_2),
                &t.text.row,
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s6))
                    .child(label("AS IT WAS PUT TO YOU"))
                    .child(outline)
                    .child(options)
                    .children(details),
            )
            .child(next)
            .child(trace),
        )
}

/// A timeline entry in words; none for one left out.
pub(super) fn event_text(decision: &Decision, event: &Event) -> Option<String> {
    Some(match event {
        Event::Posted => format!("{} asked.", decision.asked_by.name()),
        Event::Revised { revision } => format!("Reworded (wording {revision})."),
        Event::Answered => "You answered.".into(),
        Event::Delivered { to } => format!("Your answer reached {}.", to.name()),
        Event::DependencyResolved { node } => format!("Unblocked {}", node_title(decision, node)),
        Event::Outcome { text, links } if links.is_empty() => text.clone(),
        Event::Outcome { text, links } => format!(
            "{text} ({})",
            links.iter().map(link_text).collect::<Vec<_>>().join(", ")
        ),
        Event::Withdrawn { reason } => format!("Withdrawn: {reason}"),
        Event::Superseded { .. } => "Replaced by a newer question.".into(),
        Event::Unknown => return None,
    })
}
