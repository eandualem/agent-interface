//! Open-decision queue rendering, option cards, detail blocks, trace rows, and submit bar.

use agent_interface_roster::views::decisions::{
    self, AnswerDraft, Block, Decision, DecisionPage, DecisionState, Link, Target,
};
use gpui::{AnyElement, Context, Entity, SharedString, Stateful, Window, div, prelude::*, px};

use super::super::{ViewPane, selection::text as selectable};
use super::{
    answer, asked, column, lock, note_field, note_text, open_link, opens, over_limit,
    persist_note_edit, persist_note_metadata, plural, refused_characters, release_unconfirmed,
    routing, submit, submitted_summary, unconfirmed_replay_block, unwanted_note,
};
use crate::desktop::{
    command_requests::{self, CommandRequests},
    components as ui,
    design::{colors, tokens},
    join_requests::{self, Requests},
    name::NameField,
    site_requests::{self, SiteRequests},
};

/// Said while who asks to join or for a site can't be read.
const UNREAD: &str = "Couldn't read who is asking to join or to sign in to a site. Trying again.";
/// The same, over requests read earlier.
const STALE: &str = "Couldn't read again who is asking to join or to sign in to a site, so what shows here may be out of date. Trying again.";

pub(super) fn queue(
    pane: &mut ViewPane,
    page: Option<&DecisionPage>,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let identity = pane.connection.as_ref().map(|c| c.identity().clone());
    if pane
        .reports
        .waiting
        .ensure_restored(identity.as_ref(), page)
    {
        lock(&pane.reports.waiting, cx);
    }
    let (t, c) = (tokens(), colors());
    let open: Vec<&Decision> = page
        .iter()
        .flat_map(|page| &page.items)
        .filter(|d| d.state == DecisionState::Open)
        .collect();
    let joins = joins(pane, cx);
    let joining = joins.as_ref().map_or(0, |(waiting, _)| *waiting);
    let sites = sites(pane, cx);
    let asking = sites.as_ref().map_or(0, |(open, _)| *open);
    if pane.reports.waiting.commands.is_none()
        && let Some(connection) = pane.connection.as_ref()
    {
        let requests = CommandRequests::shared(connection, cx);
        let redraw = cx.observe(&requests, |_, _, cx| cx.notify());
        pane.reports.waiting.commands = Some((requests, redraw));
    }
    let commands = pane
        .reports
        .waiting
        .commands
        .as_ref()
        .map(|(requests, _)| command_requests::cards(requests, cx))
        .unwrap_or_default();
    let has_commands = !commands.is_empty();
    let mut list = column()
        .pt(px(t.space.s18))
        .pb(px(t.space.s24))
        .gap(px(t.space.s12))
        .children(joins.map(|(_, group)| group))
        .children(sites.map(|(_, group)| group))
        .children(commands);
    if let Some(to) = pane.reports.waiting.sent.clone() {
        list = list.child(sent(&to, cx));
    }
    for (question, reason) in &pane.reports.waiting.gone {
        list = list.child(ui::notice_with(
            "triangle-alert",
            selectable(pane, &format!("Not sent: “{question}”. {reason}"), cx),
            None,
        ));
    }
    if let Some(failure) = pane.reports.waiting.failure.clone() {
        list = list.child(ui::notice_with(
            "triangle-alert",
            selectable(pane, &failure, cx),
            None,
        ));
    }
    if let Some(failure) = pane.reports.waiting.link_failure() {
        list = list.child(ui::notice_with(
            "triangle-alert",
            selectable(pane, failure, cx),
            None,
        ));
    }
    if let Some(batch) = &pane.reports.waiting.unconfirmed {
        for pending in &batch.answers {
            if !open.iter().any(|d| d.decision_id == pending.decision_id) {
                list = list.child(ui::notice_with(
                    "triangle-alert",
                    selectable(pane, &submitted_summary(pending, None, page.is_some()), cx),
                    None,
                ));
            }
        }
    }
    // Each is read on its own: what one shows never waits for another, and
    // nothing is said to wait only once all four were read.
    let waiting = &pane.reports.waiting;
    let read = [
        match pane.error {
            Some(_) => Some(false),
            None => page.map(|_| true),
        },
        waiting
            .joins
            .as_ref()
            .map_or(Some(true), |(requests, _)| requests.read(cx).current),
        waiting
            .sites
            .as_ref()
            .map_or(Some(true), |(requests, _)| requests.read(cx).current),
    ];
    let command_read = waiting
        .commands
        .as_ref()
        .map_or(Some(true), |(requests, _)| requests.read(cx).current);
    if command_read == Some(false) {
        list = list.child(ui::notice(
            "triangle-alert",
            "Couldn't read command requests. Trying again.",
            None,
        ));
    }
    // Over a page, the pane itself says that a later read failed.
    if let Some(error) = pane.error.filter(|_| page.is_none()) {
        list = list.child(ui::notice("triangle-alert", error, None));
    }
    if read[1..].contains(&Some(false)) {
        let (name, said) = if joining + asking > 0 {
            ("waiting-stale", STALE)
        } else {
            ("waiting-unread", UNREAD)
        };
        list = list.child(div().debug_selector(|| name.into()).child(ui::notice(
            "triangle-alert",
            said,
            None,
        )));
    }
    if read.contains(&None) || command_read.is_none() {
        list = list.child(
            ui::text(div().text_color(c.muted), &t.text.row).child("Reading Agent Interface Core…"),
        );
    } else if open.is_empty()
        && joining == 0
        && asking == 0
        && !has_commands
        && command_read == Some(true)
        && !read.contains(&Some(false))
    {
        list = list.child(
            div()
                .debug_selector(|| "waiting-none".into())
                .py(px(t.space.s28 * 2.0))
                .px(px(t.space.s16))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(t.space.s6))
                .child(
                    ui::text(div().text_color(c.text), &t.text.empty_title)
                        .child("Nothing is waiting on you"),
                )
                .child(
                    ui::text(
                        div()
                            .max_w(px(t.size.empty_width))
                            .text_center()
                            .text_color(c.muted),
                        &t.text.row,
                    )
                    .child("New decisions appear here the moment an agent raises one."),
                ),
        );
    }
    // What each card shows is what its answer is given on.
    pane.reports.waiting.rendered = open
        .iter()
        .map(|d| (d.decision_id.clone(), d.revision))
        .collect();
    // Each answer, read once for the frame.
    let answers: Vec<Option<AnswerDraft>> = open
        .iter()
        .map(|d| answer(&pane.reports.waiting, d, cx))
        .collect();
    for (decision, drafted) in open.iter().zip(&answers) {
        let field = decision
            .note_accepted
            .then(|| note_field(pane, decision, window, cx));
        list = list.child(card(pane, decision, drafted.is_some(), field, window, cx));
    }
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .id("waiting-queue")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(list),
        )
        // Nothing to submit: no bar, unless answers are on their way or
        // sent before and still unconfirmed.
        .children(
            (!open.is_empty()
                || pane.reports.waiting.sending
                || pane.reports.waiting.unconfirmed.is_some())
            .then(|| submit_bar(pane, &open, &answers, cx)),
        )
        .into_any_element()
}

/// Machines asking to join the pane's profile, oldest first, each answered
/// on its own, with what came of the last answer or why none can be read;
/// and how many wait.
fn joins(pane: &mut ViewPane, cx: &mut Context<ViewPane>) -> Option<(usize, gpui::Div)> {
    if pane.reports.waiting.joins.is_none() {
        let requests = Requests::shared(pane.connection.as_ref()?, cx);
        let redraw = cx.observe(&requests, |_, _, cx| cx.notify());
        pane.reports.waiting.joins = Some((requests, redraw));
    }
    let (entity, _) = pane.reports.waiting.joins.as_ref()?;
    let requests = entity.read(cx);
    if requests.waiting.is_empty() && requests.closed.is_none() && requests.refused.is_none() {
        return None;
    }
    let (t, c) = (tokens(), colors());
    let meta = |text: String| ui::text(div().text_color(c.muted), &t.text.row).child(text);
    let waiting = requests.waiting.len();
    let group = column()
        .debug_selector(|| "waiting-joins".into())
        .gap(px(t.space.s8))
        .when(waiting > 0, |el| {
            el.child(
                ui::text(div().text_color(c.text), &t.text.figure)
                    .text_size(px(t.size.decision_heading))
                    .child(if waiting == 1 {
                        "1 machine is asking to join".to_owned()
                    } else {
                        format!("{waiting} machines are asking to join")
                    }),
            )
        })
        .children(requests.refused.map(|refused| meta(refused.into())))
        .children(
            requests
                .waiting
                .iter()
                .map(|request| join_requests::card(entity, request, cx)),
        )
        .children(requests.closed.clone().map(meta));
    Some((waiting, group))
}

/// Agents asking the owner for a site, oldest first, each answered on its
/// own; and how many ask.
fn sites(pane: &mut ViewPane, cx: &mut Context<ViewPane>) -> Option<(usize, gpui::Div)> {
    if pane.reports.waiting.sites.is_none() {
        let requests = SiteRequests::shared(pane.connection.as_ref()?, cx);
        let redraw = cx.observe(&requests, |_, _, cx| cx.notify());
        pane.reports.waiting.sites = Some((requests, redraw));
    }
    let (entity, _) = pane.reports.waiting.sites.as_ref()?;
    let requests = entity.read(cx);
    let open = requests.open.len();
    if open == 0 {
        return None;
    }
    let (t, c) = (tokens(), colors());
    let group = column()
        .gap(px(t.space.s8))
        .child(
            ui::text(div().text_color(c.text), &t.text.figure)
                .text_size(px(t.size.decision_heading))
                // By request: one agent may ask for several sites.
                .child(if open == 1 {
                    "An agent is asking you to sign in".to_owned()
                } else {
                    format!("{open} requests to sign in")
                }),
        )
        .children(
            requests
                .open
                .iter()
                .map(|request| site_requests::card(entity, request, cx)),
        );
    Some((open, group))
}

/// The confirmation after a submission.
fn sent(to: &str, cx: &mut Context<ViewPane>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let line = format!("Sent to {to}.");
    ui::text(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(t.space.s12))
            .gap_y(px(t.space.s6))
            .px(px(t.space.s14))
            .py(px(t.space.s10))
            .rounded(px(t.radius.popover))
            .bg(c.ok.opacity(0.1))
            .border(px(t.size.hairline))
            .border_color(c.ok.opacity(0.35)),
        &t.text.row,
    )
    .child(ui::icon("check", t.size.icon, c.ok))
    .child(div().flex_1().text_color(c.text).child(line))
    .child(
        ui::text(
            div()
                .id("waiting-see-history")
                .cursor_pointer()
                .underline()
                .text_color(c.text_2),
            &t.text.status,
        )
        .child("See them in History")
        .on_click(cx.listener(|pane, _, _, cx| {
            pane.reports.waiting.show_history(true);
            pane.refetch(true, cx);
        })),
    )
}

/// A decision's card: who asks and about what, the question, its options
/// and a note, then its details in place.
fn card(
    pane: &ViewPane,
    decision: &Decision,
    ready: bool,
    note: Option<Entity<NameField>>,
    window: &Window,
    cx: &mut Context<ViewPane>,
) -> Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let waiting = &pane.reports.waiting;
    let id = decision.decision_id.clone();
    let who = decision.asked_by.name().to_owned();
    let open = waiting.open.contains(&id);
    let head = ui::text(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(t.space.s8))
            .gap_y(px(t.space.s6))
            .text_color(c.muted),
        &t.text.status,
    )
    .child(ui::agent_tile(&who, t.size.decision_mark))
    .child(
        div()
            .text_color(c.text)
            .font_weight(t.text.row_selected.weight())
            .child(selectable(pane, &who, cx)),
    )
    // Only an orchestrator directly under the owner puts a decision.
    .child(
        ui::text(
            div()
                .px(px(t.space.s6))
                .rounded(px(t.radius.key))
                .border(px(t.size.hairline))
                .border_color(ui::rule_strong()),
            &t.text.meta,
        )
        .child("orchestrator"),
    )
    .child(
        div()
            .flex_1()
            .child(selectable(pane, &format!("about {}", decision.about), cx)),
    )
    .child(if ready {
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s4 + 1.0))
            .text_color(c.accent_text)
            .child(ui::icon("check", t.size.icon - 2.0, c.accent_text))
            .child("Ready to send")
    } else {
        div().child(asked(&decision.asked_at))
    });
    let mut options = div().flex().flex_wrap().gap(px(t.space.s8));
    let submitted = waiting.submitted_answer(&id);
    let chosen = submitted.map_or_else(
        || {
            waiting
                .picks
                .get(&id)
                .and_then(|pick| pick.option.as_deref())
        },
        |answer| answer.option_id.as_deref(),
    );
    for choice in &decision.options {
        options = options.child(option(
            decision,
            &choice.option_id,
            &choice.label,
            choice.recommended,
            chosen == Some(choice.option_id.as_str()),
            cx,
        ));
    }
    let toggle = {
        let id = id.clone();
        cx.listener(move |pane, _, _, cx| {
            let open = &mut pane.reports.waiting.open;
            if !open.remove(&id) {
                open.insert(id.clone());
            }
            cx.notify();
        })
    };
    let author_id = decision.asked_by.author_id.clone();
    let over = over_limit(waiting, decision, cx);
    let stale = waiting.stale.contains(&id);
    let actions = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(t.space.s6))
        .children(note.map(|field| {
            let focused = field.read(cx).focus.is_focused(window);
            ui::field_frame(focused)
                .flex_1()
                .min_w(px(t.size.decision_note_min))
                .min_h(px(t.size.decision_note))
                .child(super::super::connections::hinted(
                    &field,
                    "Add a note, or say what to do instead",
                    cx,
                ))
        }))
        .when(!decision.note_accepted, |row| row.child(div().flex_1()))
        .child(
            act(SharedString::from(format!("waiting-details-{id}")))
                .child(ui::icon(
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    t.size.icon - 2.0,
                    c.text_2,
                ))
                .child("Details")
                .on_click(toggle),
        )
        .child(
            act(SharedString::from(format!("waiting-chat-{id}")))
                .child(ui::icon("message-square", t.size.icon - 1.0, c.text_2))
                .child(format!("Chat with {who}"))
                .on_click(cx.listener(move |pane, _, window, cx| {
                    pane.chat_with(author_id.clone(), window, cx);
                })),
        );
    let mut card = div()
        .id(SharedString::from(format!("waiting-card-{id}")))
        .flex()
        .flex_col()
        .gap(px(t.space.s10))
        .px(px(t.space.s16))
        .pt(px(t.space.s14))
        .pb(px(t.space.s12))
        .rounded(px(t.radius.popover))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(ui::rule())
        .child(head)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s4))
                .child(
                    ui::text(div().text_color(c.text), &t.text.card_title).child(selectable(
                        pane,
                        &decision.question,
                        cx,
                    )),
                )
                .child(
                    ui::text(div().text_color(c.text_2).line_clamp(2), &t.text.row)
                        .child(selectable(pane, &decision.outline, cx)),
                ),
        )
        .child(options)
        .child(actions);
    if let Some(count) = over {
        card = card.child(
            ui::text(div().text_color(c.attention_text), &t.text.status).child(format!(
                "The note is {} characters over the limit of 2,000.",
                count - decisions::NOTE_LIMIT
            )),
        );
    }
    if refused_characters(waiting, decision, cx) {
        card = card.child(
            ui::text(div().text_color(c.attention_text), &t.text.status).child(
                "The note holds hidden characters Agent Interface Core does not take, such as \
                 ones that turn the direction of writing. Remove them to send it.",
            ),
        );
    }
    if let Some(submitted) = submitted {
        let mut line = submitted_summary(submitted, Some(decision), true);
        if waiting.written.contains(&id)
            && note_text(waiting, &id, cx)
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                != submitted
                    .note
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
        {
            line.push_str(" Your newer draft note is kept if you choose Change answers.");
        }
        card = card.child(
            ui::text(div().text_color(c.attention_text), &t.text.status)
                .child(selectable(pane, &line, cx)),
        );
    }
    if waiting.prior_may_have_arrived.contains(&id) {
        card = card.child(
            ui::text(div().text_color(c.attention_text), &t.text.status).child(
                "An earlier submission for this note may have been sent. Check History before submitting again.",
            ),
        );
    }
    if let Some(reason) = waiting.refused.get(&id) {
        card = card.child(
            ui::text(div().text_color(c.attention_text), &t.text.status)
                .child(selectable(pane, reason, cx)),
        );
    }
    if stale {
        let (id, revision) = (id.clone(), decision.revision);
        let offered: Vec<String> = decision
            .options
            .iter()
            .map(|o| o.option_id.clone())
            .collect();
        card = card.child(
            ui::text(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(t.space.s10))
                    .text_color(c.attention_text),
                &t.text.status,
            )
            .child(
                "The question changed since you answered it, so your answer is not sent. \
                 Read it again, then change your answer or keep it.",
            )
            .child(
                act(SharedString::from(format!("waiting-keep-{id}")))
                    .text_color(c.text)
                    .child("Keep my answer")
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        // An option the new wording no longer offers goes.
                        if let Some(pick) = pane.reports.waiting.touch(&id, revision)
                            && pick
                                .option
                                .as_ref()
                                .is_some_and(|option| !offered.contains(option))
                        {
                            pick.option = None;
                        }
                        pane.reports.waiting.settle(&id);
                        persist_note_metadata(pane, &id, cx);
                        cx.notify();
                    })),
            ),
        );
    }
    if unwanted_note(waiting, decision)
        && let Some(raw_note) = note_text(waiting, &id, cx)
    {
        let note = raw_note.trim().to_owned();
        let id = id.clone();
        card = card.child(
            ui::text(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(t.space.s10))
                    .text_color(c.attention_text),
                &t.text.status,
            )
            .child(format!(
                "This question no longer takes a note, so your answer is not sent. Your note: “{}”",
                clip(&note, 160)
            ))
            .child(
                act(SharedString::from(format!("waiting-discard-{id}")))
                    .text_color(c.text)
                    .child("Discard note")
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        let waiting = &mut pane.reports.waiting;
                        if waiting.in_flight.contains(&id) {
                            return;
                        }
                        if let Some(field) = waiting.notes.get(&id) {
                            field.update(cx, |field, cx| field.clear(cx));
                        }
                        waiting.note_drafts.remove(&id);
                        waiting.restored_text.remove(&id);
                        waiting.written.remove(&id);
                        waiting.settle(&id);
                        persist_note_edit(pane, &id, cx);
                        cx.notify();
                    })),
            ),
        );
    }
    if open {
        card = card.child(details(pane, decision, cx));
    }
    card
}

/// `text` cut to `most` characters, with an ellipsis when cut.
fn clip(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

/// A quiet button in a card's action row.
pub(super) fn act(id: SharedString) -> Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.decision_note))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .text_color(c.text_2)
            .cursor_pointer()
            .hover(|el| el.bg(c.hover)),
        &t.text.status,
    )
}

/// One option: plain, recommended, or chosen. Choosing it again clears it.
fn option(
    decision: &Decision,
    option_id: &str,
    label: &str,
    recommended: bool,
    chosen: bool,
    cx: &mut Context<ViewPane>,
) -> Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let id = decision.decision_id.clone();
    let revision = decision.revision;
    let option_id = option_id.to_owned();
    let mut button = ui::text(
        div()
            .id(SharedString::from(format!(
                "waiting-option-{id}-{option_id}"
            )))
            .min_h(px(t.size.decision_option))
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .px(px(t.space.s14))
            .py(px(t.space.s6))
            .rounded(px(t.radius.slot))
            .border(px(t.size.hairline))
            .cursor_pointer(),
        &t.text.row,
    );
    button = if chosen {
        button
            .bg(c.accent)
            .border_color(c.accent)
            .text_color(c.on_accent)
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child(ui::icon("check", t.size.icon - 1.0, c.on_accent))
            .child(label.to_owned())
    } else if recommended {
        button
            .bg(c.accent.opacity(0.08))
            .border_color(c.accent.opacity(0.5))
            .text_color(c.text)
            .hover(|el| el.border_color(c.accent))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(label.to_owned()),
                    )
                    .child(
                        ui::text(div().text_color(c.accent_text), &t.text.meta)
                            .child("Recommended"),
                    ),
            )
    } else {
        button
            .bg(c.field)
            .border_color(ui::rule_strong())
            .text_color(c.text)
            .hover(|el| el.border_color(c.muted))
            .child(label.to_owned())
    };
    button.on_click(cx.listener(move |pane, _, _, cx| {
        // Answers being sent are locked until their outcome is read.
        let Some(pick) = pane.reports.waiting.touch(&id, revision) else {
            return;
        };
        pick.option = if pick.option.as_deref() == Some(option_id.as_str()) {
            None
        } else {
            Some(option_id.clone())
        };
        pane.reports.waiting.settle(&id);
        persist_note_metadata(pane, &id, cx);
        cx.notify();
    }))
}

/// The prose blocks of a decision's details.
pub(super) fn detail_prose(
    pane: &ViewPane,
    details: &[Block],
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let mut prose = ui::text(
        div()
            .max_w(px(t.size.decision_prose))
            .flex()
            .flex_col()
            .gap(px(t.space.s10))
            .text_color(c.text_2),
        &t.text.doc_body,
    );
    for block in details {
        prose = prose.child(block_element(pane, block, cx));
    }
    prose
}

/// The second tier: what the agent wrote under the question, what the
/// answer unblocks, and the sources it had.
fn details(pane: &ViewPane, decision: &Decision, cx: &mut Context<ViewPane>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let id = decision.decision_id.clone();
    let prose = detail_prose(pane, &decision.details, cx);
    let mut foot = ui::text(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(t.space.s16))
            .gap_y(px(t.space.s6))
            .text_color(c.muted),
        &t.text.status,
    );
    for (i, link) in decision.holds_up.iter().enumerate() {
        // Only a plan item opens anything: a kind this version does not
        // know shows its title alone.
        let plan = plan_of(link);
        let tone = if plan.is_some() { c.info } else { c.text_2 };
        foot = foot.child(
            div()
                .id(SharedString::from(format!("waiting-unblocks-{id}-{i}")))
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .text_color(tone)
                .child(ui::icon("link-2", t.size.icon - 2.0, tone))
                .child(format!("Unblocks {}", node_title(decision, link)))
                .when(plan.is_some(), |el| {
                    let link = link.clone();
                    el.cursor_pointer().on_click(
                        cx.listener(move |pane, _, window, cx| open_link(pane, &link, window, cx)),
                    )
                }),
        );
    }
    let sources = pane.reports.waiting.sources.contains(&id);
    foot = foot.child(div().flex_1()).child(
        act(SharedString::from(format!("waiting-sources-{id}")))
            .text_color(c.muted)
            .child("Sources and context the agent had")
            .on_click(cx.listener(move |pane, _, _, cx| {
                let sources = &mut pane.reports.waiting.sources;
                if !sources.remove(&id) {
                    sources.insert(id.clone());
                }
                cx.notify();
            })),
    );
    let mut tier = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s16))
        .pt(px(t.space.s14))
        .border_t(px(t.size.hairline))
        .border_color(ui::rule())
        .child(prose)
        .child(foot);
    if sources {
        tier = tier.child(trace_rows(decision, cx));
    }
    tier
}

/// Whose plan a link names, when it names a plan item.
pub(super) fn plan_of(link: &Link) -> Option<(String, String)> {
    match &link.target {
        Target::PlanNode { author_id, node_id } => Some((author_id.clone(), node_id.clone())),
        _ => None,
    }
}

/// A plan item's title, with whose plan it is when that agent is named.
pub(super) fn node_title(decision: &Decision, link: &Link) -> String {
    let Target::PlanNode { author_id, .. } = &link.target else {
        return link.title.clone();
    };
    std::iter::once(&decision.concerns)
        .chain(&decision.deliver_to)
        .chain(std::iter::once(&decision.asked_by))
        .find(|agent| agent.author_id == *author_id)
        .map_or_else(
            || link.title.clone(),
            |agent| format!("{} · {}", agent.name(), link.title),
        )
}

/// One text block, as plain text.
pub(super) fn block_element(pane: &ViewPane, block: &Block, cx: &Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    match block {
        Block::Heading { text } => ui::text(
            div().pt(px(t.space.s8)).text_color(c.text),
            &t.text.doc_heading,
        )
        .child(selectable(pane, text, cx))
        .into_any_element(),
        Block::Lead { text } | Block::Paragraph { text } => {
            div().child(selectable(pane, text, cx)).into_any_element()
        }
        Block::List { ordered, items } => div()
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .children(items.iter().enumerate().map(|(i, item)| {
                div()
                    .flex()
                    .gap(px(t.space.s8))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(t.space.s16))
                            .text_color(c.muted)
                            .child(if *ordered {
                                format!("{}.", i + 1)
                            } else {
                                "•".to_owned()
                            }),
                    )
                    .child(div().flex_1().child(selectable(pane, item, cx)))
            }))
            .into_any_element(),
        Block::Option { title, text, .. } => div()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .px(px(t.space.s14))
            .pt(px(t.space.s10))
            .pb(px(t.space.s12))
            .rounded(px(t.radius.slot))
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(ui::rule_strong())
            .child(
                div()
                    .text_color(c.text)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(selectable(pane, title, cx)),
            )
            .child(div().child(selectable(pane, text, cx)))
            .into_any_element(),
        Block::Table { header, rows } => div()
            .flex()
            .flex_col()
            .children(
                std::iter::once((true, header))
                    .chain(rows.iter().map(|r| (false, r)))
                    .map(|(head, row)| {
                        div()
                            .flex()
                            .gap(px(t.space.s12))
                            .when(head, |el| el.text_color(c.text))
                            .children(
                                row.iter()
                                    .map(|cell| div().flex_1().child(selectable(pane, cell, cx))),
                            )
                    }),
            )
            .into_any_element(),
        Block::Code { text, .. } => {
            let look = super::super::reading::look();
            ui::text(
                div()
                    .p(px(t.space.s10))
                    .rounded(px(t.radius.slot))
                    .bg(look.block_fill)
                    .border(px(t.size.hairline))
                    .border_color(look.block_line)
                    .font_family(t.font.mono.clone()),
                &t.text.status,
            )
            .child(selectable(pane, text, cx))
            .into_any_element()
        }
        Block::Unknown => div()
            .text_color(c.muted)
            .child("A part this version cannot show.")
            .into_any_element(),
    }
}

/// What a link reads as on one line: the title the service gave it.
pub(super) fn link_text(link: &Link) -> String {
    link.title.clone()
}

/// The links a decision was written with: its context, the work it
/// concerns and the plan items it holds up.
pub(super) fn trace_rows(decision: &Decision, cx: &mut Context<ViewPane>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let mut rows = ui::text(div().flex().flex_col().gap(px(t.space.s6)), &t.text.row);
    for (label, links) in [
        ("Context the agent had", &decision.context),
        ("Work it concerned", &decision.work),
        ("Plan items it held up", &decision.holds_up),
    ] {
        if links.is_empty() {
            continue;
        }
        let row = div()
            .flex()
            .flex_wrap()
            .gap_x(px(t.space.s12))
            .gap_y(px(t.space.s2))
            .child(
                ui::text(
                    div()
                        .flex_shrink_0()
                        .w(px(t.size.decision_trace))
                        .text_color(c.muted),
                    &t.text.status,
                )
                .child(label),
            );
        let mut items = div().flex_1().flex().flex_col().gap(px(t.space.s2));
        for (i, link) in links.iter().enumerate() {
            let missing = link.state == decisions::LinkState::Missing;
            let mut item = div()
                .id(SharedString::from(format!(
                    "waiting-link-{}-{label}-{i}",
                    decision.decision_id
                )))
                .text_color(if missing { c.muted } else { c.text_2 })
                .child(if missing {
                    format!("{} (no longer found)", link_text(link))
                } else {
                    link_text(link)
                });
            if !missing && opens(&link.target) {
                let link = link.clone();
                item = item.cursor_pointer().underline().on_click(
                    cx.listener(move |pane, _, window, cx| open_link(pane, &link, window, cx)),
                );
            }
            items = items.child(item);
        }
        rows = rows.child(row.child(items));
    }
    rows
}

/// The bar under the queue: what is ready, where it goes, and Submit.
fn submit_bar(
    pane: &ViewPane,
    open: &[&Decision],
    answers: &[Option<AnswerDraft>],
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let waiting = &pane.reports.waiting;
    let mut row = column()
        .min_h(px(t.size.decision_submit))
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x(px(t.space.s14))
        .gap_y(px(t.space.s8));
    let keycap = ui::keycap(if cfg!(target_os = "macos") {
        "⌘↵"
    } else {
        "Ctrl↵"
    });
    let summary = |first: String, second: String| {
        // At no narrower than its longest line the text would push Submit
        // below it and run past the pane's edge; it wraps beside Submit.
        ui::text(div().flex_1().min_w_0().flex().flex_col(), &t.text.row)
            .child(
                div()
                    .text_color(c.text)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(first),
            )
            .child(ui::text(div().text_color(c.muted), &t.text.status).child(second))
    };
    let (ready, drafts): (Vec<&Decision>, Vec<AnswerDraft>) = open
        .iter()
        .zip(answers)
        .filter_map(|(d, a)| Some((*d, a.clone()?)))
        .unzip();
    if let Some(batch) = &waiting.unconfirmed {
        // Sent before, its outcome never read: the same answers go again unless
        // past the 7-day idempotency window or on a different origin.
        let n = batch.answers.len();
        let blocked =
            unconfirmed_replay_block(waiting, pane.connection.as_ref().map(|c| c.identity()));
        row = row
            .child(summary(
                format!("{} may have been sent", plural(n, "answer", "answers")),
                if waiting.sending {
                    "Sending…".to_owned()
                } else if let Some(reason) = &blocked {
                    reason.clone()
                } else {
                    "Agent Interface Core did not confirm them. Submit again; they are taken once."
                        .to_owned()
                },
            ))
            .when(blocked.is_some() && !waiting.sending, |row| {
                row.child(
                    act("waiting-check-history".into())
                        .child("Check History")
                        .on_click(cx.listener(|pane, _, _, cx| {
                            pane.reports.waiting.show_history(true);
                            pane.refetch(true, cx);
                        })),
                )
            })
            .when(!waiting.sending, |row| {
                // Answers taken already are refused as answered, so
                // changing them sends nothing twice.
                row.child(
                    act("waiting-release".into())
                        .child("Change answers")
                        .on_click(cx.listener(|pane, _, _, cx| {
                            release_unconfirmed(pane, cx);
                            // Unlocked, they meet the queue as it is now.
                            if let Some(super::super::Data::Decisions(page)) = &pane.data {
                                pane.reports.waiting.observe(page);
                            }
                            lock(&pane.reports.waiting, cx);
                            cx.notify();
                        })),
                )
            })
            .when(blocked.is_none(), |row| {
                row.child(keycap).child(
                    submit_button("Submit again", !waiting.sending)
                        .on_click(cx.listener(|pane, _, _, cx| submit(pane, cx))),
                )
            });
    } else if ready.is_empty() {
        row = row
            .child(
                ui::text(
                    div().flex_1().min_w_0().text_color(c.muted).line_clamp(2),
                    &t.text.row,
                )
                .child(
                    "Nothing is sent until you submit. Pick an option or write a note on any card.",
                ),
            )
            .child(submit_button("Submit", false));
    } else {
        // What one submission takes goes now; the rest stay ready.
        let k = decisions::fitting(&drafts);
        let status = if waiting.sending {
            "Sending…".to_owned()
        } else if k < ready.len() {
            format!(
                "The first {k} go now to {}, the rest with the next Submit.",
                routing(&ready[..k])
            )
        } else {
            format!("Goes to {}, one message each", routing(&ready))
        };
        let enabled = !waiting.sending && k > 0;
        row = row
            .child(summary(
                format!("{} ready", plural(ready.len(), "answer", "answers")),
                status,
            ))
            .child(keycap)
            .child(
                submit_button(
                    format!("Submit {}", plural(k, "answer", "answers")),
                    enabled,
                )
                .on_click(cx.listener(|pane, _, _, cx| submit(pane, cx))),
            );
    }
    div()
        .flex_shrink_0()
        .py(px(t.space.s10))
        .bg(c.panel)
        .border_t(px(t.size.hairline))
        .border_color(ui::rule_strong())
        .child(row)
}

fn submit_button(label: impl Into<SharedString>, enabled: bool) -> Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id("waiting-submit")
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.decision_submit))
            .px(px(t.space.s18))
            .rounded(px(t.radius.slot))
            .font_weight(gpui::FontWeight::SEMIBOLD),
        &t.text.row,
    )
    .when(enabled, |el| {
        el.bg(c.accent).text_color(c.on_accent).cursor_pointer()
    })
    .when(!enabled, |el| el.bg(c.hover).text_color(c.muted))
    .child(label.into())
}
