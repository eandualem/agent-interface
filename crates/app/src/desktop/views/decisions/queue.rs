//! Open-decision queue rendering, option cards, detail blocks, trace rows, and submit bar.

use crate::desktop::components::Scrolling as _;
use agent_interface_roster::views::decisions::{
    self, AnswerDraft, Block, Decision, DecisionPage, DecisionState, Link, Target,
};
use gpui::{AnyElement, Context, Entity, SharedString, Stateful, Window, div, prelude::*, px};

use super::super::{
    ViewPane,
    selection::{row_text, text as selectable},
};
use super::{
    answer, column, head, lock, note_field, note_text, open_link, opens, over_limit,
    persist_note_edit, persist_note_metadata, pictures, plural, refused_characters,
    release_unconfirmed, routing, submit, submitted_summary, unconfirmed_replay_block,
    unwanted_note,
};
use crate::desktop::{
    command_requests::{self, CommandRequests},
    components as ui,
    design::{colors, tokens},
    handover_requests,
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
    // Held browsers come with the requests for sites, from the same source.
    let source = pane.reports.waiting.sites.as_ref();
    let handovers = source
        .map(|(requests, _)| handover_requests::cards(requests, cx))
        .unwrap_or_default();
    let has_handovers = !handovers.is_empty();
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
        .children(handovers)
        .children(commands);
    if let Some(to) = pane.reports.waiting.sent.clone() {
        list = list.child(sent(pane, &to, cx));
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
    // nothing is said to wait only once all were read.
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
    // While the profile's home is away its own line says so. Nothing is said to wait
    // or not to wait then.
    let away = pane.agents.away().is_some();
    if command_read == Some(false) && !away {
        list = list.child(ui::notice_with(
            "triangle-alert",
            selectable(pane, "Couldn't read command requests. Trying again.", cx),
            None,
        ));
    }
    let held_read = pane
        .reports
        .waiting
        .sites
        .as_ref()
        .map_or(Some(true), |(requests, _)| {
            requests.read(cx).handovers_current()
        });
    if held_read == Some(false) && !away {
        let said = "Couldn't read whether an agent asks for you in a browser. Trying again.";
        list = list.child(ui::notice_with(
            "triangle-alert",
            selectable(pane, said, cx),
            None,
        ));
    }
    // Over a page, the pane itself says that a later read failed.
    if let Some(error) = pane.error.filter(|_| page.is_none()) {
        list = list.child(ui::notice_with(
            "triangle-alert",
            selectable(pane, error, cx),
            None,
        ));
    }
    if read[1..].contains(&Some(false)) && !away {
        let (name, said) = if joining + asking > 0 {
            ("waiting-stale", STALE)
        } else {
            ("waiting-unread", UNREAD)
        };
        list = list.child(div().debug_selector(|| name.into()).child(ui::notice_with(
            "triangle-alert",
            selectable(pane, said, cx),
            None,
        )));
    }
    if read.contains(&None) || command_read.is_none() || held_read.is_none() {
        list = list.child(
            ui::text(div().text_color(c.muted), &t.text.row).child("Reading Agent Interface Core…"),
        );
    } else if open.is_empty()
        && joining == 0
        && asking == 0
        && !has_commands
        && !has_handovers
        && command_read == Some(true)
        && held_read == Some(true)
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
    for (at, (decision, drafted)) in open.iter().zip(&answers).enumerate() {
        let field = decision
            .note_accepted
            .then(|| note_field(pane, decision, window, cx));
        let unfolded = pane.reports.waiting.unfolded(&decision.decision_id, at);
        list = list.child(card(
            pane,
            decision,
            drafted.is_some(),
            unfolded,
            field,
            window,
            cx,
        ));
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
                .scrolls_y()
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
    let meta = |text: &str| {
        ui::text(div().text_color(c.muted), &t.text.row).child(selectable(pane, text, cx))
    };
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
        .children(requests.refused.map(meta))
        .children(
            requests
                .waiting
                .iter()
                .map(|request| join_requests::card(entity, request, cx)),
        )
        .children(requests.closed.as_deref().map(meta));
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
fn sent(pane: &ViewPane, to: &str, cx: &mut Context<ViewPane>) -> gpui::Div {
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
    .child(
        div()
            .flex_1()
            .min_w_0()
            .text_color(c.text)
            .child(selectable(pane, &line, cx)),
    )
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

/// A decision's card: who asks and about what, the question and what the
/// agent wrote under it, its options, each with the agent's explanation, and
/// a note. Folded, it keeps the question and one line of the outline.
fn card(
    pane: &ViewPane,
    decision: &Decision,
    ready: bool,
    open: bool,
    note: Option<Entity<NameField>>,
    window: &Window,
    cx: &mut Context<ViewPane>,
) -> Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let waiting = &pane.reports.waiting;
    let id = decision.decision_id.clone();
    // Said beside a note that can be written alone: not once the decision
    // takes none, nor while an answer is on its way, from any window.
    let pictured = open
        && note.is_some()
        && !waiting.in_flight.contains(&id)
        && waiting.pictured.as_ref() == Some(&id);
    let submitted = waiting.submitted_answer(&id);
    let over = over_limit(waiting, decision, cx);
    let stale = waiting.stale.contains(&id);
    let mut card = div()
        .id(SharedString::from(format!("waiting-card-{id}")))
        .flex()
        .flex_col()
        .gap(px(t.space.s10))
        .px(px(t.space.s16))
        .pt(px(t.space.s14))
        .pb(px(t.space.s14))
        .rounded(px(t.radius.popover))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(ui::rule())
        .child(head(pane, decision, ready, open, window, cx))
        .child(
            ui::text(div().text_color(c.text), &t.text.card_title).child(selectable(
                pane,
                &decision.question,
                cx,
            )),
        );
    if open {
        card = card
            .child(
                ui::text(
                    div().max_w(px(t.size.decision_prose)).text_color(c.text_2),
                    &t.text.doc_body,
                )
                .child(selectable(pane, &decision.outline, cx)),
            )
            .children(documents(pane, decision, cx))
            .children(context(pane, decision, cx))
            .child(choices(pane, decision, submitted, cx))
            .children(note.map(|field| {
                let focused = field.read(cx).focus.is_focused(window);
                ui::field_frame(focused)
                    .h_auto()
                    .min_h(px(t.size.decision_note))
                    .py(px(t.space.s4))
                    .child(super::super::connections::hinted(
                        &field,
                        "Add a note, or say what to do instead",
                        cx,
                    ))
            }));
    } else {
        card = card.child(
            ui::text(
                div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(c.muted),
                &t.text.row,
            )
            .child(selectable(pane, &decision.outline, cx)),
        );
    }
    if pictured {
        card = card.child(
            ui::text(div().text_color(c.attention_text), &t.text.status)
                .debug_selector(|| "waiting-picture".into())
                .child(selectable(
                    pane,
                    "The picture was not added: a note takes text only.",
                    cx,
                )),
        );
    }
    if let Some(count) = over {
        card = card.child(
            ui::text(div().text_color(c.attention_text), &t.text.status).child(selectable(
                pane,
                &format!(
                    "The note is {} characters over the limit of 2,000.",
                    count - decisions::NOTE_LIMIT
                ),
                cx,
            )),
        );
    }
    if refused_characters(waiting, decision, cx) {
        card = card.child(
            ui::text(div().text_color(c.attention_text), &t.text.status).child(selectable(
                pane,
                "The note holds hidden characters Agent Interface Core does not take, such as \
                 ones that turn the direction of writing. Remove them to send it.",
                cx,
            )),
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
            ui::text(div().text_color(c.attention_text), &t.text.status).child(selectable(
                pane,
                "An earlier submission for this note may have been sent. Check History before submitting again.",
                cx,
            )),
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
            // A long word wraps inside the row rather than widening it.
            .child(
                selectable(
                    pane,
                    "The question changed since you answered it, so your answer is not sent. \
                     Read it again, then change your answer or keep it.",
                    cx,
                )
                .min_w_0()
                .max_w_full(),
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
            // The note may hold a long unbroken word: it wraps in the row.
            .child(
                selectable(
                    pane,
                    &format!(
                        "This question no longer takes a note, so your answer is not sent. Your note: “{}”",
                        clip(&note, 160)
                    ),
                    cx,
                )
                .min_w_0()
                .max_w_full(),
            )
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
    card
}

/// What explains `option_id` among a decision's details, in the agent's
/// words.
fn explanation<'a>(decision: &'a Decision, option_id: &str) -> Option<&'a str> {
    decision.details.iter().find_map(|block| match block {
        Block::Option {
            option_id: of,
            text,
            ..
        } if of == option_id => Some(text.as_str()),
        _ => None,
    })
}

/// The options, one under another in a well: each with what the agent says
/// it sets in motion, the recommended one tagged, the chosen one marked.
fn choices(
    pane: &ViewPane,
    decision: &Decision,
    submitted: Option<&AnswerDraft>,
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    let t = tokens();
    let waiting = &pane.reports.waiting;
    let chosen = submitted.map_or_else(
        || {
            waiting
                .picks
                .get(&decision.decision_id)
                .and_then(|pick| pick.option.as_deref())
        },
        |answer| answer.option_id.as_deref(),
    );
    let mut well = div()
        .flex()
        .flex_col()
        .rounded(px(t.radius.slot))
        .bg(colors().field)
        .border(px(t.size.hairline))
        .border_color(ui::rule())
        .overflow_hidden();
    for (at, choice) in decision.options.iter().enumerate() {
        if at > 0 {
            well = well.child(div().h(px(t.size.hairline)).bg(ui::rule()));
        }
        well = well.child(option(
            pane,
            decision,
            choice,
            chosen == Some(choice.option_id.as_str()),
            cx,
        ));
    }
    well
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

/// One option: its mark, its label over the agent's explanation, and
/// **Recommended** where the agent says so. Choosing it again clears it.
fn option(
    pane: &ViewPane,
    decision: &Decision,
    choice: &decisions::Choice,
    chosen: bool,
    cx: &mut Context<ViewPane>,
) -> Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let id = decision.decision_id.clone();
    let revision = decision.revision;
    let option_id = choice.option_id.clone();
    let mark = div()
        .flex_shrink_0()
        .mt(px(t.space.s2))
        .size(px(t.size.decision_radio))
        .rounded_full()
        .border(px(t.size.focus_ring))
        .border_color(if chosen { c.accent } else { c.muted })
        .flex()
        .items_center()
        .justify_center()
        .when(chosen, |mark| {
            mark.child(
                div()
                    .size(px(t.size.decision_radio_dot))
                    .rounded_full()
                    .bg(c.accent),
            )
        });
    ui::text(
        div()
            .id(SharedString::from(format!(
                "waiting-option-{id}-{option_id}"
            )))
            .debug_selector(|| format!("waiting-option-{id}-{option_id}"))
            .min_h(px(t.size.decision_option))
            .flex()
            .items_start()
            .gap(px(t.space.s10))
            .px(px(t.space.s12))
            .py(px(t.space.s10))
            .cursor_pointer()
            .text_color(c.text),
        &t.text.row,
    )
    .when(chosen, |row| row.bg(c.accent.opacity(0.1)))
    .when(!chosen, |row| row.hover(|el| el.bg(c.hover)))
    .child(mark)
    .child(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(t.space.s2))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(row_text(pane, &choice.label, cx)),
            )
            .children(explanation(decision, &choice.option_id).map(|text| {
                ui::text(div().text_color(c.text_2), &t.text.status).child(row_text(pane, text, cx))
            }))
            .children(option_media(pane, decision, &choice.option_id, cx)),
    )
    .children(
        choice
            .recommended
            .then(|| ui::tag("Recommended", ui::Tone::Tag)),
    )
    .on_click(cx.listener(move |pane, event: &gpui::ClickEvent, _, cx| {
        if pane.selection.borrow().dragged(event) {
            return;
        }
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

/// The pictures and Videos that belong to an option, in the agent's order,
/// under its words. A press on one opens it and leaves the choice as it is.
fn option_media(
    pane: &ViewPane,
    decision: &Decision,
    option_id: &str,
    cx: &Context<ViewPane>,
) -> Option<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let mut own = decision
        .details
        .iter()
        .filter(|block| matches!(block, Block::Image { .. } | Block::Video { .. }))
        .filter(|block| {
            decision
                .option_of(block)
                .is_some_and(|o| o.option_id == option_id)
        })
        .enumerate()
        .peekable();
    own.peek()?;
    Some(
        ui::text(
            div()
                .max_w(px(t.size.decision_prose))
                .mt(px(t.space.s8))
                .flex()
                .flex_col()
                .gap(px(t.space.s12))
                .text_color(c.text_2),
            &t.text.status,
        )
        .children(own.map(|(at, block)| {
            let key = format!("{}-{option_id}-{at}", decision.decision_id);
            block_element(pane, &key, block, cx)
        })),
    )
}

/// The prose blocks of a decision's details. A picture or a Video of an
/// option, which stands here only in History, has the option's label over it.
pub(super) fn detail_prose<'a>(
    pane: &ViewPane,
    decision: &Decision,
    details: impl IntoIterator<Item = &'a Block>,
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
    for (at, block) in details.into_iter().enumerate() {
        let key = format!("{}-{at}", decision.decision_id);
        let of = match block {
            Block::Image { .. } | Block::Video { .. } => decision.option_of(block),
            _ => None,
        };
        // Made before its block: text is selected and copied in that order.
        let label = of.map(|option| {
            div()
                .text_color(c.text)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(selectable(pane, &option.label, cx))
        });
        let element = block_element(pane, &key, block, cx);
        prose = match label {
            Some(label) => prose.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s4))
                    .child(label)
                    .child(element),
            ),
            None => prose.child(element),
        };
    }
    prose
}

/// The Documents and Videos the agent links to as its context, each opening
/// from the question: what the person is to judge by stands neither behind the
/// context nor among its sources. Nothing without one that is still there.
fn documents(pane: &ViewPane, decision: &Decision, cx: &Context<ViewPane>) -> Option<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let links: Vec<&Link> = decision
        .context
        .iter()
        .filter(|link| {
            matches!(link.target, Target::Document { .. } | Target::Video { .. })
                && link.state != decisions::LinkState::Missing
        })
        .collect();
    if links.is_empty() {
        return None;
    }
    let rows = ui::text(
        div().flex().flex_col().items_start().gap(px(t.space.s6)),
        &t.text.row,
    );
    Some(
        rows.children(links.into_iter().enumerate().map(|(i, link)| {
            let id = &decision.decision_id;
            let title = row_text(pane, &link_text(link), cx);
            let link = link.clone();
            let icon = match link.target {
                Target::Video { .. } => "film",
                _ => "file-text",
            };
            div()
                .id(SharedString::from(format!("waiting-document-{id}-{i}")))
                .debug_selector(|| format!("waiting-document-{id}-{i}"))
                .flex()
                .max_w_full()
                .gap(px(t.space.s6))
                .text_color(c.info)
                // On the first line of a title that wraps.
                .child(ui::icon(icon, t.size.icon - 1.0, c.info).mt(px(t.space.s4)))
                .child(title.min_w_0())
                .cursor_pointer()
                .hover(|el| el.underline())
                .on_click(
                    cx.listener(move |pane, event: &gpui::ClickEvent, window, cx| {
                        if pane.selection.borrow().dragged(event) {
                            return;
                        }
                        open_link(pane, &link, window, cx);
                    }),
                )
        })),
    )
}

/// What the agent wrote behind its outline, shown until the person hides it:
/// its background, what the answer unblocks, and the sources it had. What
/// explains or shows an option stands on that option instead. Nothing when the agent
/// gave none of them.
fn context(pane: &ViewPane, decision: &Decision, cx: &mut Context<ViewPane>) -> Option<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let id = decision.decision_id.clone();
    let background: Vec<&Block> = decision
        .details
        .iter()
        .filter(|block| decision.option_of(block).is_none())
        .collect();
    let traced = !(decision.context.is_empty() && decision.work.is_empty());
    if background.is_empty() && decision.holds_up.is_empty() && !traced {
        return None;
    }
    let shown = !pane.reports.waiting.context_hidden.contains(&id);
    let toggle = {
        let id = id.clone();
        act(SharedString::from(format!("waiting-context-{id}")))
            .h(px(t.size.row))
            .px(px(t.space.s6))
            .gap(px(t.space.s4))
            .child(ui::icon(
                if shown {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                t.size.icon - 1.0,
                c.muted,
            ))
            .child(if shown {
                "Hide context"
            } else {
                "More context"
            })
            .on_click(cx.listener(move |pane, _, _, cx| {
                let hidden = &mut pane.reports.waiting.context_hidden;
                if !hidden.remove(&id) {
                    hidden.insert(id.clone());
                }
                cx.notify();
            }))
    };
    let mut tier = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s10))
        .child(div().flex().ml(px(-t.space.s6)).child(toggle));
    if !shown {
        return Some(tier);
    }
    if !background.is_empty() {
        tier = tier.child(detail_prose(pane, decision, background, cx));
    }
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
    if traced {
        foot = foot.child(
            act(SharedString::from(format!("waiting-sources-{id}")))
                .text_color(c.muted)
                .child("Sources the agent had")
                .on_click(cx.listener(move |pane, _, _, cx| {
                    let sources = &mut pane.reports.waiting.sources;
                    if !sources.remove(&id) {
                        sources.insert(id.clone());
                    }
                    cx.notify();
                })),
        );
    }
    if !decision.holds_up.is_empty() || traced {
        tier = tier.child(foot);
    }
    if sources && traced {
        tier = tier.child(trace_rows(decision, cx));
    }
    Some(tier)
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

/// One block, its text as plain text. `key` names it among all drawn.
fn block_element(pane: &ViewPane, key: &str, block: &Block, cx: &Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    match block {
        // Under the question, never over it: the body's size, in its weight.
        Block::Heading { text } => div()
            .pt(px(t.space.s4))
            .text_color(c.text)
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child(selectable(pane, text, cx))
            .into_any_element(),
        Block::Lead { text } | Block::Paragraph { text } => {
            div().child(selectable(pane, text, cx)).into_any_element()
        }
        Block::Image { .. } => pictures::image(pane, key, block, cx),
        Block::Video { .. } => pictures::video(pane, key, block, cx),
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
    let summary = |first: String, second: Stateful<gpui::Div>| {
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
        let said = if waiting.sending {
            "Sending…"
        } else if let Some(reason) = &blocked {
            reason.as_str()
        } else {
            "Agent Interface Core did not confirm them. Submit again; they are taken once."
        };
        row = row
            .child(summary(
                format!("{} may have been sent", plural(n, "answer", "answers")),
                selectable(pane, said, cx),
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
                ui::text(div().flex_1().min_w_0().text_color(c.muted), &t.text.row)
                    .child("Nothing is sent until you submit"),
            )
            .child(keycap)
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
                selectable(pane, &status, cx),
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
    // Wider than other buttons: the line is taken from its own padding.
    .when(!enabled, |el| {
        ui::button_off(el, ui::Button::Primary).px(px(t.space.s18 - t.size.hairline))
    })
    .child(label.into())
}
