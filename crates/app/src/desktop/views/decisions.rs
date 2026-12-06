//! Waiting on You: the decisions an orchestrator puts to the owner, read
//! from Agent Backbone's Decisions routes and answered in one submission,
//! and the history of those answered.

use std::collections::{BTreeMap, HashMap, HashSet};

use agent_interface_roster::views::{
    self as views, content,
    decisions::{
        self, AnswerDraft, Block, Decision, DecisionPage, DecisionQuery, DecisionState, Event,
        Judged, Link, SubmitError, Target,
    },
    epoch_seconds,
};
use gpui::{
    AnyElement, Context, Entity, SharedString, Stateful, Subscription, Window, div, prelude::*, px,
};

use super::{ViewPane, ago_now, clock::Local, rolls_in};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    name::{NameEvent, NameField},
};

/// What the person chose for one decision before submitting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Pick {
    /// The wording they answered, sent with the answer.
    revision: u32,
    option: Option<String>,
}

/// Answers sent together under one request ID, with the questions they
/// answer, for a refusal whose card has left the queue.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Batch {
    request_id: String,
    answers: Vec<AnswerDraft>,
    questions: Vec<String>,
}

/// Waiting on You's own state: the answers being written and what came of
/// the last submission.
#[derive(Default)]
pub(super) struct State {
    /// History instead of the open queue.
    pub history: bool,
    /// The history's cursors: each page's `before`, the current one last.
    pages: Vec<Option<String>>,
    picks: HashMap<String, Pick>,
    notes: HashMap<String, Entity<NameField>>,
    /// The wording of each open decision as last read: what a first touch
    /// answers.
    revisions: HashMap<String, u32>,
    /// Answers written on an earlier wording: not sent until the person
    /// takes them again on the one shown.
    stale: HashSet<String>,
    /// Decisions whose details are open in place.
    open: HashSet<String>,
    /// Decisions whose sources are shown under their details.
    sources: HashSet<String>,
    /// Why an answer was refused, kept on its card until it changes.
    refused: HashMap<String, &'static str>,
    /// Refusals for decisions no longer in the queue: the question and why.
    gone: Vec<(String, &'static str)>,
    /// Whom the last submission went to, for its confirmation.
    sent: Option<String>,
    /// Decisions whose answers are being sent, or were sent and not
    /// confirmed: locked until their outcome is read.
    in_flight: HashSet<String>,
    /// A submission whose outcome never came back: sent again as it was,
    /// under its request ID, so it is taken once.
    unconfirmed: Option<Batch>,
    sending: bool,
    /// Why the last submission was refused whole.
    failure: Option<String>,
    /// Why the last link chosen could not be opened, said in the section it
    /// was chosen in.
    link_failure: Option<(super::Shown, String)>,
    /// The answered decision open in the history, and whether its trace is.
    shown: Option<String>,
    trace: bool,
    find: Option<Entity<NameField>>,
    query: String,
    agent: Option<String>,
    choosing_agent: bool,
    /// Decisions whose note holds more than spaces.
    written: HashSet<String>,
    /// The wording each card was last drawn with: what the person read.
    rendered: HashMap<String, u32>,
    /// Counts links chosen, so only the last one chosen opens.
    links: u64,
    /// Each note field's subscription, dropped with its field.
    _fields: HashMap<String, Subscription>,
    _find: Option<Subscription>,
}

impl State {
    /// What the pane reads for Waiting on You.
    pub(super) fn request(&self) -> DecisionQuery {
        if self.history {
            DecisionQuery::History(self.pages.last().cloned().flatten())
        } else {
            DecisionQuery::Open
        }
    }

    /// Keep only what still applies to the queue just read: answers for
    /// decisions no longer open go, and one written on an earlier wording
    /// waits to be taken again. Whether that changed anything.
    pub(super) fn observe(&mut self, page: &DecisionPage) -> bool {
        if self.history {
            return false;
        }
        let before = (
            self.picks.len(),
            self.notes.len(),
            self.refused.len(),
            self.stale.len(),
        );
        self.revisions = page
            .items
            .iter()
            .filter(|d| d.state == DecisionState::Open)
            .map(|d| (d.decision_id.clone(), d.revision))
            .collect();
        // Answers being sent keep theirs until they are judged.
        let keep = |id: &String, revisions: &HashMap<String, u32>, in_flight: &HashSet<String>| {
            revisions.contains_key(id) || in_flight.contains(id)
        };
        let (revisions, in_flight) = (&self.revisions, &self.in_flight);
        self.picks.retain(|id, _| keep(id, revisions, in_flight));
        self.notes.retain(|id, _| keep(id, revisions, in_flight));
        self._fields.retain(|id, _| keep(id, revisions, in_flight));
        self.written.retain(|id| keep(id, revisions, in_flight));
        self.refused.retain(|id, _| revisions.contains_key(id));
        let (picks, written) = (&self.picks, &self.written);
        self.stale.retain(|id| {
            revisions.contains_key(id) && (picks.contains_key(id) || written.contains(id))
        });
        // A pick is kept only while it holds an answer: see `settle`.
        for (id, pick) in &self.picks {
            if !in_flight.contains(id) && revisions.get(id).is_some_and(|&r| r != pick.revision) {
                self.stale.insert(id.clone());
            }
        }
        before
            != (
                self.picks.len(),
                self.notes.len(),
                self.refused.len(),
                self.stale.len(),
            )
    }

    /// Back to the newest page of the history, as Refresh asks.
    pub(super) fn newest_page(&mut self) {
        self.pages.clear();
        self.failure = None;
    }

    /// Show the open queue or the history.
    pub(super) fn show_history(&mut self, history: bool) {
        self.history = history;
        self.pages.clear();
        self.shown = None;
        self.trace = false;
        self.choosing_agent = false;
        self.failure = None;
        self.link_failure = None;
        // A link chosen before opens nothing over the other list.
        self.links += 1;
        if !history {
            self.sent = None;
            self.gone.clear();
        }
    }

    /// Show the open queue with `id`'s details open, as a plan item waiting
    /// on it asks.
    pub(super) fn point_at(&mut self, id: &str) {
        if self.history {
            self.show_history(false);
        }
        self.open.insert(id.to_owned());
    }

    /// The person took `id`'s answer up on the wording its card shows,
    /// `shown` when it was never drawn: a new answer, or one written on an
    /// earlier wording, answers that one. A wording read since it was drawn
    /// leaves the answer waiting to be taken again.
    fn touch(&mut self, id: &str, shown: u32) -> Option<&mut Pick> {
        if self.in_flight.contains(id) {
            return None;
        }
        let shown = self.rendered.get(id).copied().unwrap_or(shown);
        self.refused.remove(id);
        if self
            .revisions
            .get(id)
            .is_some_and(|&latest| latest != shown)
        {
            self.stale.insert(id.to_owned());
        } else {
            self.stale.remove(id);
        }
        let pick = self.picks.entry(id.to_owned()).or_insert(Pick {
            revision: shown,
            option: None,
        });
        pick.revision = shown;
        Some(pick)
    }

    /// A note written or emptied for `id`. Typing never takes a changed
    /// wording for the answer: only Keep my answer or an option does.
    fn write(&mut self, id: &str, shown: u32, written: bool) {
        if self.in_flight.contains(id) {
            return;
        }
        if !self.stale.contains(id) {
            self.touch(id, shown);
        }
        if written {
            self.written.insert(id.to_owned());
        } else {
            self.written.remove(id);
        }
        self.settle(id);
    }

    /// A link chosen and not yet open opens nothing: the pane has moved on.
    pub(super) fn drop_links(&mut self) {
        self.links += 1;
        self.link_failure = None;
    }

    /// Why a link chosen in `shown` could not be opened.
    pub(super) fn link_failure(&self, shown: super::Shown) -> Option<&str> {
        self.link_failure
            .as_ref()
            .filter(|(from, _)| *from == shown)
            .map(|(_, failure)| failure.as_str())
    }

    /// After a change to `id`'s answer: one emptied is no answer at all, so
    /// a later wording does not hold it.
    fn settle(&mut self, id: &str) {
        if !self.written.contains(id) && self.picks.get(id).is_none_or(|pick| pick.option.is_none())
        {
            self.picks.remove(id);
            // Nothing is held, so nothing waits on the wording or a refusal.
            self.stale.remove(id);
            self.refused.remove(id);
        }
    }

    /// Whether answers would be lost with the pane: written and not sent,
    /// being sent, or sent and not confirmed.
    pub(super) fn unsent(&self) -> bool {
        self.sending
            || self.unconfirmed.is_some()
            || !self.written.is_empty()
            || self.picks.values().any(|pick| pick.option.is_some())
    }

    /// Escape in Waiting on You: close what is open over the list. Whether
    /// anything was.
    pub(super) fn escape(&mut self) -> bool {
        if std::mem::take(&mut self.choosing_agent) {
            return true;
        }
        if self.history && self.shown.is_some() {
            self.shown = None;
            self.trace = false;
            return true;
        }
        false
    }

    /// Give up on a submission whose outcome never came back: its answers
    /// can change again. Whatever was taken is refused as already answered.
    fn release(&mut self) {
        self.unconfirmed = None;
        self.in_flight.clear();
    }

    /// Drop everything written for `id`.
    fn forget(&mut self, id: &str) {
        self.picks.remove(id);
        self.notes.remove(id);
        self._fields.remove(id);
        self.written.remove(id);
        self.stale.remove(id);
        self.refused.remove(id);
        self.open.remove(id);
    }
}

/// One answer as the person wrote it, if they wrote one for the wording
/// shown. A note goes as it was written.
fn answer(state: &State, decision: &Decision, cx: &gpui::App) -> Option<AnswerDraft> {
    if state.stale.contains(&decision.decision_id)
        || over_limit(state, decision, cx).is_some()
        || unwanted_note(state, decision)
        || refused_characters(state, decision, cx)
        || state
            .notes
            .get(&decision.decision_id)
            .is_some_and(|field| field.read(cx).composing())
    {
        return None;
    }
    let pick = state.picks.get(&decision.decision_id);
    let note = state
        .notes
        .get(&decision.decision_id)
        .map(|field| field.read(cx).value().to_owned())
        .filter(|note| !note.trim().is_empty() && decision.note_accepted);
    // An option the wording shown no longer offers is not sent; the card
    // cannot show it to be cleared.
    let option = pick
        .and_then(|pick| pick.option.clone())
        .filter(|option| decision.options.iter().any(|o| &o.option_id == option));
    if option.is_none() && note.is_none() {
        return None;
    }
    Some(AnswerDraft {
        decision_id: decision.decision_id.clone(),
        revision: pick.map_or(decision.revision, |pick| pick.revision),
        option_id: option,
        note,
    })
}

/// Whether a note is written for `decision`, whose wording now takes none:
/// its answer waits until the note is discarded.
fn unwanted_note(state: &State, decision: &Decision) -> bool {
    !decision.note_accepted && state.written.contains(&decision.decision_id)
}

/// How long `decision`'s note is, when longer than the service takes. Such
/// an answer waits until the note is shortened.
fn over_limit(state: &State, decision: &Decision, cx: &gpui::App) -> Option<usize> {
    if !decision.note_accepted || !state.written.contains(&decision.decision_id) {
        return None;
    }
    state
        .notes
        .get(&decision.decision_id)
        .map(|field| field.read(cx).value().chars().count())
        .filter(|&count| count > decisions::NOTE_LIMIT)
}

/// Whether `decision`'s note holds characters Agent Backbone refuses:
/// controls other than line breaks and tabs, or ones that turn the
/// direction of writing. Such an answer waits until they are removed, so
/// it cannot have the whole submission refused.
fn refused_characters(state: &State, decision: &Decision, cx: &gpui::App) -> bool {
    decision.note_accepted
        && state.written.contains(&decision.decision_id)
        && state
            .notes
            .get(&decision.decision_id)
            .is_some_and(|field| field.read(cx).value().chars().any(refused))
}

/// A character a decision's note may not hold.
fn refused(ch: char) -> bool {
    (ch.is_control() && !matches!(ch, '\n' | '\t'))
        || matches!(
            ch,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// "A (2) and B (1)": each agent the answers go to, with how many.
fn routing(decisions: &[&Decision]) -> String {
    let mut per: BTreeMap<String, usize> = BTreeMap::new();
    let mut order = Vec::new();
    for decision in decisions {
        let to: Vec<&str> = if decision.deliver_to.is_empty() {
            vec![decision.asked_by.name()]
        } else {
            decision.deliver_to.iter().map(|a| a.name()).collect()
        };
        for name in to {
            let count = per.entry(name.to_owned()).or_insert(0);
            if *count == 0 {
                order.push(name.to_owned());
            }
            *count += 1;
        }
    }
    let parts: Vec<String> = order
        .iter()
        .map(|name| format!("{name} ({})", per[name]))
        .collect();
    match parts.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// "asked 40 min ago".
fn asked(at: &str) -> String {
    let Some(at) = epoch_seconds(at) else {
        return String::new();
    };
    let seconds = agent_interface_roster::views::now() as f64 - at;
    // Keeps the label moving as it ages; "just now" changes once, at a minute.
    if (0.0..60.0).contains(&seconds) {
        rolls_in(60.0 - seconds);
    } else {
        let _ = ago_now(seconds);
    }
    let seconds = seconds.max(0.0) as u64;
    match seconds {
        0..60 => "asked just now".into(),
        60..3_600 => format!("asked {} min ago", seconds / 60),
        3_600..86_400 => format!("asked {} h ago", seconds / 3_600),
        _ => format!(
            "asked {}",
            plural((seconds / 86_400) as usize, "day ago", "days ago")
        ),
    }
}

/// Make the note field for `decision`, once.
fn note_field(
    pane: &mut ViewPane,
    decision: &Decision,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> Entity<NameField> {
    if let Some(field) = pane.reports.waiting.notes.get(&decision.decision_id) {
        return field.clone();
    }
    // A note keeps its line breaks: Enter starts a line, ⌘↵ submits. It
    // takes any length, so a long paste stays and is said to be too long.
    // One line shows; its lines scroll to the caret.
    let height = tokens().size.decision_note - tokens().space.s12;
    let locked = pane
        .reports
        .waiting
        .in_flight
        .contains(&decision.decision_id);
    let field = cx.new(|cx| {
        let mut field = NameField::feedback(window, cx).with_height(height);
        field.set_read_only(locked);
        field
    });
    let id = decision.decision_id.clone();
    let revision = decision.revision;
    let subscription = cx.subscribe(&field, move |pane, _, event: &NameEvent, cx| {
        if let NameEvent::Save = event {
            submit(pane, cx);
        } else if let NameEvent::Cancel = event {
            pane.reports.waiting.escape();
            cx.notify();
        } else if let NameEvent::Changed(value) = event {
            pane.reports
                .waiting
                .write(&id, revision, !value.trim().is_empty());
            cx.notify();
        }
    });
    let waiting = &mut pane.reports.waiting;
    waiting
        ._fields
        .insert(decision.decision_id.clone(), subscription);
    waiting
        .notes
        .insert(decision.decision_id.clone(), field.clone());
    field
}

/// Waiting on You, open or answered.
pub(super) fn body(
    pane: &mut ViewPane,
    page: &DecisionPage,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let content = if pane.reports.waiting.history {
        history(pane, page, window, cx)
    } else {
        queue(pane, page, window, cx)
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(super::reports::controls(pane, &[], false, cx))
        .child(content)
        .into_any_element()
}

/// The page's column: as wide as the boards allow, centred.
fn column() -> gpui::Div {
    let t = tokens();
    div()
        .w_full()
        .max_w(px(t.size.decision_width))
        .mx_auto()
        .px(px(t.space.s24))
        .flex()
        .flex_col()
}

fn queue(
    pane: &mut ViewPane,
    page: &DecisionPage,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let open: Vec<&Decision> = page
        .items
        .iter()
        .filter(|d| d.state == DecisionState::Open)
        .collect();
    let mut list = column()
        .pt(px(t.space.s18))
        .pb(px(t.space.s24))
        .gap(px(t.space.s12))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_baseline()
                .gap_x(px(t.space.s12))
                .gap_y(px(t.space.s4))
                .child(
                    ui::text(div().text_color(c.text), &t.text.figure)
                        .text_size(px(t.size.decision_heading))
                        .child(if open.len() == 1 {
                            "1 decision is waiting".to_owned()
                        } else {
                            format!("{} decisions are waiting", open.len())
                        }),
                )
                .child(
                    ui::text(div().flex_1().text_color(c.muted), &t.text.row)
                        .child("Oldest first. Answer any, in any order, then submit once."),
                ),
        );
    if let Some(to) = pane.reports.waiting.sent.clone() {
        list = list.child(sent(&to, cx));
    }
    for (question, reason) in &pane.reports.waiting.gone {
        list = list.child(ui::notice(
            "triangle-alert",
            format!("Not sent: “{question}”. {reason}"),
            None,
        ));
    }
    if let Some(failure) = pane.reports.waiting.failure.clone() {
        list = list.child(ui::notice("triangle-alert", failure, None));
    }
    if let Some(failure) = pane.reports.waiting.link_failure(super::Shown::Records) {
        list = list.child(ui::notice("triangle-alert", failure.to_owned(), None));
    }
    if open.is_empty() {
        list = list.child(
            div()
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
        .child(submit_bar(pane, &open, &answers, cx))
        .into_any_element()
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
            .child(who.clone()),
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
    .child(div().flex_1().child(format!("about {}", decision.about)))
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
    let chosen = waiting
        .picks
        .get(&id)
        .and_then(|pick| pick.option.as_deref());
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
                .child(super::connections::hinted(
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
                    ui::text(div().text_color(c.text), &t.text.card_title)
                        .child(decision.question.clone()),
                )
                .child(
                    ui::text(div().text_color(c.text_2).line_clamp(2), &t.text.row)
                        .child(decision.outline.clone()),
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
                "The note holds hidden characters Agent Backbone does not take, such as \
                 ones that turn the direction of writing. Remove them to send it.",
            ),
        );
    }
    if let Some(reason) = waiting.refused.get(&id) {
        card =
            card.child(ui::text(div().text_color(c.attention_text), &t.text.status).child(*reason));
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
                        cx.notify();
                    })),
            ),
        );
    }
    if unwanted_note(waiting, decision)
        && let Some(field) = waiting.notes.get(&id).cloned()
    {
        let note = field.read(cx).value().trim().to_owned();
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
                        waiting.written.remove(&id);
                        waiting.settle(&id);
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
fn act(id: SharedString) -> Stateful<gpui::Div> {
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
        cx.notify();
    }))
}

/// The second tier: what the agent wrote under the question, what the
/// answer unblocks, and the sources it had.
fn details(pane: &ViewPane, decision: &Decision, cx: &mut Context<ViewPane>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let id = decision.decision_id.clone();
    let mut prose = ui::text(
        div()
            .max_w(px(t.size.decision_prose))
            .flex()
            .flex_col()
            .gap(px(t.space.s10))
            .text_color(c.text_2),
        &t.text.doc_body,
    );
    for block in &decision.details {
        prose = prose.child(block_element(block));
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
                .when_some(plan, |el, plan| {
                    el.cursor_pointer()
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.show_plan_of(plan.0.clone(), Some(plan.1.clone()), cx)
                        }))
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
fn plan_of(link: &Link) -> Option<(String, String)> {
    match &link.target {
        Target::PlanNode { author_id, node_id } => Some((author_id.clone(), node_id.clone())),
        _ => None,
    }
}

/// A plan item's title, with whose plan it is when that agent is named.
fn node_title(decision: &Decision, link: &Link) -> String {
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
fn block_element(block: &Block) -> AnyElement {
    let (t, c) = (tokens(), colors());
    match block {
        Block::Heading { text } => ui::text(
            div().pt(px(t.space.s8)).text_color(c.text),
            &t.text.doc_heading,
        )
        .child(text.clone())
        .into_any_element(),
        Block::Lead { text } | Block::Paragraph { text } => {
            div().child(text.clone()).into_any_element()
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
                    .child(div().flex_1().child(item.clone()))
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
                    .child(title.clone()),
            )
            .child(div().child(text.clone()))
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
                            .children(row.iter().map(|cell| div().flex_1().child(cell.clone())))
                    }),
            )
            .into_any_element(),
        Block::Code { text, .. } => ui::text(
            div()
                .p(px(t.space.s10))
                .rounded(px(t.radius.slot))
                .bg(c.field)
                .font_family(t.font.mono.clone()),
            &t.text.status,
        )
        .child(text.clone())
        .into_any_element(),
        Block::Unknown => div()
            .text_color(c.muted)
            .child("A part this version cannot show.")
            .into_any_element(),
    }
}

/// What a link reads as on one line: the title the service gave it.
fn link_text(link: &Link) -> String {
    link.title.clone()
}

/// A link's web address, for an issue or a pull request.
fn web_target(target: &Target) -> Option<String> {
    // `owner/name`, each part GitHub's letters, digits, `.`, `-` and `_`.
    let named = |repository: &str| {
        let part = |part: Option<&str>| {
            part.is_some_and(|part| {
                !part.is_empty()
                    && part != "."
                    && part != ".."
                    && part
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
            })
        };
        let mut parts = repository.split('/');
        part(parts.next()) && part(parts.next()) && parts.next().is_none()
    };
    match target {
        Target::Issue { repository, .. } | Target::PullRequest { repository, .. }
            if !named(repository) =>
        {
            None
        }
        Target::Issue { repository, number } => {
            Some(format!("https://github.com/{repository}/issues/{number}"))
        }
        Target::PullRequest { repository, number } => {
            Some(format!("https://github.com/{repository}/pull/{number}"))
        }
        _ => None,
    }
}

/// Whether a link to `target` opens anything: records in the app, plans,
/// and issues and pull requests on GitHub. Another decision, or a kind this
/// version does not know, shows its title alone.
pub(super) fn opens(target: &Target) -> bool {
    match target {
        Target::Document { .. }
        | Target::Response { .. }
        | Target::Sheet { .. }
        | Target::PlanNode { .. } => true,
        Target::Issue { .. } | Target::PullRequest { .. } => web_target(target).is_some(),
        _ => false,
    }
}

/// Open what a link names: a document, response or sheet in its section,
/// a plan node in Plans, an issue or pull request on GitHub. Drafts stay;
/// Waiting on You's tab brings them back.
pub(super) fn open_link(
    pane: &mut ViewPane,
    link: &Link,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) {
    let from = pane.shown;
    let moves = plan_moves(pane, cx);
    let waiting = &mut pane.reports.waiting;
    waiting.failure = None;
    waiting.link_failure = None;
    waiting.links += 1;
    let chosen = waiting.links;
    if let Some(url) = web_target(&link.target) {
        cx.open_url(&url);
        return;
    }
    match link.target.clone() {
        Target::PlanNode { author_id, node_id } => pane.show_plan_of(author_id, Some(node_id), cx),
        Target::Sheet { sheet_id } => {
            pane.show_sheets(window, cx);
            if pane.shown == super::Shown::Sheets
                && let Some(sheets) = pane.sheets.clone()
            {
                sheets.update(cx, |sheets, cx| sheets.open_sheet(&sheet_id, cx));
            }
        }
        Target::Response { conversation_id } => {
            let Some(connection) = pane.connection.clone() else {
                return;
            };
            let read = cx.background_executor().spawn(async move {
                content::read(
                    &connection,
                    &content::Request::Response(conversation_id),
                    &|| true,
                )
                .result
            });
            cx.spawn(async move |pane, cx| {
                let result = read.await;
                let _ = pane.update(cx, |pane, cx| {
                    if !still_waiting(pane, chosen, from, moves, cx) {
                        return;
                    }
                    let opened = match result {
                        Ok(content::Data::Reports(page)) => pane.open_linked(page, true, cx),
                        _ => false,
                    };
                    if !opened {
                        pane.reports.waiting.link_failure =
                            Some((from, "That response could not be opened.".into()));
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        Target::Document { document_id } => {
            let Some(connection) = pane.connection.clone() else {
                return;
            };
            let title = link.title.clone();
            // Only the newest revision's number is read here; the reader
            // reads the document itself, once.
            let read = cx
                .background_executor()
                .spawn(async move { content::linked_document(&connection, &document_id, &title) });
            cx.spawn(async move |pane, cx| {
                let result = read.await;
                let _ = pane.update(cx, |pane, cx| {
                    if !still_waiting(pane, chosen, from, moves, cx) {
                        return;
                    }
                    match result {
                        Ok(Some(metadata)) => {
                            pane.select_records(views::ReportQuery::Documents(None, None), cx);
                            super::documents::open(pane, metadata, cx);
                        }
                        Ok(None) => {
                            pane.reports.waiting.link_failure = Some((
                                from,
                                "That document is no longer in Agent Backbone.".into(),
                            ));
                        }
                        Err(_) => {
                            pane.reports.waiting.link_failure =
                                Some((from, "That document could not be opened.".into()));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        _ => {}
    }
}

/// Whether the link `chosen` from the section `from` still waits to open:
/// none chosen since, and the section still shown as it was, Plans still at
/// the place `moves` counts.
fn still_waiting(
    pane: &ViewPane,
    chosen: u64,
    from: super::Shown,
    moves: Option<u64>,
    cx: &Context<ViewPane>,
) -> bool {
    pane.reports.waiting.links == chosen
        && pane.shown == from
        && plan_moves(pane, cx) == moves
        && (from != super::Shown::Records
            || (pane.reports.open.is_none()
                && matches!(pane.reports.query, views::ReportQuery::Latest(_))))
}

/// How often Plans changed focus, while they are shown.
fn plan_moves(pane: &ViewPane, cx: &Context<ViewPane>) -> Option<u64> {
    pane.plans
        .as_ref()
        .filter(|_| pane.shown == super::Shown::Plans)
        .map(|plans| plans.read(cx).moves())
}

/// The links a decision was written with: its context, the work it
/// concerns and the plan items it holds up.
fn trace_rows(decision: &Decision, cx: &mut Context<ViewPane>) -> gpui::Div {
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
        ui::text(div().flex_1().flex().flex_col(), &t.text.row)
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
        // Sent before, its outcome never read: the same answers go again.
        let n = batch.answers.len();
        row = row
            .child(summary(
                format!("{} not confirmed", plural(n, "answer", "answers")),
                if waiting.sending {
                    "Sending…".to_owned()
                } else {
                    "Agent Backbone did not confirm them. Submit again; they are taken once."
                        .to_owned()
                },
            ))
            .when(!waiting.sending, |row| {
                // Answers taken already are refused as answered, so
                // changing them sends nothing twice.
                row.child(
                    act("waiting-release".into())
                        .child("Change answers")
                        .on_click(cx.listener(|pane, _, _, cx| {
                            let waiting = &mut pane.reports.waiting;
                            waiting.release();
                            waiting.failure = None;
                            // Unlocked, they meet the queue as it is now.
                            if let Some(super::Data::Decisions(page)) = &pane.data {
                                pane.reports.waiting.observe(page);
                            }
                            lock(&pane.reports.waiting, cx);
                            cx.notify();
                        })),
                )
            })
            .child(keycap)
            .child(
                submit_button("Submit again", !waiting.sending)
                    .on_click(cx.listener(|pane, _, _, cx| submit(pane, cx))),
            );
    } else if ready.is_empty() {
        row = row
            .child(
                ui::text(div().flex_1().text_color(c.muted), &t.text.row).child(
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

/// Submit every answer written, once; judged per answer. Accepted ones
/// leave the queue, refused ones stay with their reason. A submission whose
/// outcome never came back goes again as it was.
pub(super) fn submit(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    let Some(connection) = pane.connection.clone() else {
        return;
    };
    let waiting = &pane.reports.waiting;
    if waiting.sending || waiting.history {
        return;
    }
    let batch = match &waiting.unconfirmed {
        Some(batch) => batch.clone(),
        None => {
            let Some(super::Data::Decisions(page)) = &pane.data else {
                return;
            };
            let open: Vec<&Decision> = page
                .items
                .iter()
                .filter(|d| d.state == DecisionState::Open)
                .collect();
            let written: Vec<(AnswerDraft, String)> = open
                .iter()
                .filter_map(|d| answer(waiting, d, cx).map(|a| (a, d.question.clone())))
                .collect();
            let answers: Vec<AnswerDraft> = written.iter().map(|(a, _)| a.clone()).collect();
            let count = decisions::fitting(&answers);
            if count == 0 {
                return;
            }
            Batch {
                request_id: uuid::Uuid::now_v7().simple().to_string(),
                answers: answers[..count].to_vec(),
                questions: written[..count].iter().map(|(_, q)| q.clone()).collect(),
            }
        }
    };
    let waiting = &mut pane.reports.waiting;
    waiting.in_flight = batch
        .answers
        .iter()
        .map(|a| a.decision_id.clone())
        .collect();
    lock(waiting, cx);
    waiting.sending = true;
    waiting.failure = None;
    waiting.sent = None;
    waiting.gone.clear();
    cx.notify();
    let worker = cx.background_executor().spawn({
        let (answers, request_id) = (batch.answers.clone(), batch.request_id.clone());
        async move { decisions::submit(&connection, &answers, &request_id) }
    });
    cx.spawn(async move |pane, cx| {
        let result = worker.await;
        let _ =
            pane.update(cx, |pane, cx| {
                let settled = judge(&mut pane.reports.waiting, batch, result);
                // The receipt is the newest word on each decision: a closed one
                // leaves the queue at once, and a refused one shows the wording
                // it brought, so an answer kept is kept on what is shown.
                if !pane.reports.waiting.history
                    && let Some(super::Data::Decisions(page)) = &mut pane.data
                {
                    for (id, now) in settled {
                        match now {
                            Some(decision) => {
                                // A card polled since at a newer wording stays.
                                if let Some(card) = page.items.iter_mut().find(|d| {
                                    d.decision_id == id && d.revision <= decision.revision
                                }) {
                                    *card = decision;
                                }
                            }
                            None => page.items.retain(|d| d.decision_id != id),
                        }
                    }
                    pane.reports.waiting.observe(page);
                }
                lock(&pane.reports.waiting, cx);
                pane.refetch(false, cx);
                cx.notify();
            });
    })
    .detach();
}

/// Lock the note of every answer being sent, and only those.
fn lock(waiting: &State, cx: &mut gpui::App) {
    for (id, field) in &waiting.notes {
        let locked = waiting.in_flight.contains(id);
        field.update(cx, |field, _| field.set_read_only(locked));
    }
}

/// Read a submission's outcome into the queue's state. Returns each
/// decision the receipt settled: as it stands when still open, `None` when
/// it left the queue.
fn judge(
    waiting: &mut State,
    batch: Batch,
    result: Result<Vec<Judged>, SubmitError>,
) -> Vec<(String, Option<Decision>)> {
    waiting.sending = false;
    let mut settled = Vec::new();
    match result {
        Ok(judged) => {
            waiting.unconfirmed = None;
            waiting.in_flight.clear();
            let mut accepted = Vec::new();
            for ((answer, question), judged) in
                batch.answers.iter().zip(&batch.questions).zip(judged)
            {
                let id = &answer.decision_id;
                match judged {
                    Judged::Accepted(decision) => {
                        waiting.forget(id);
                        settled.push((id.clone(), None));
                        accepted.push(*decision);
                    }
                    Judged::Refused { reason, decision } => {
                        let text = decisions::refusal_text(&reason);
                        match decision.filter(|d| d.state == DecisionState::Open) {
                            // No card left to say it on.
                            None => {
                                waiting.forget(id);
                                waiting.gone.push((question.clone(), text));
                                settled.push((id.clone(), None));
                            }
                            // Reworded: the answer waits to be taken again
                            // on the new wording.
                            Some(decision) if decision.revision != answer.revision => {
                                waiting.stale.insert(id.clone());
                                settled.push((id.clone(), Some(*decision)));
                            }
                            Some(decision) => {
                                waiting.refused.insert(id.clone(), text);
                                settled.push((id.clone(), Some(*decision)));
                            }
                        }
                    }
                }
            }
            if !accepted.is_empty() {
                let sent: Vec<&Decision> = accepted.iter().collect();
                waiting.sent = Some(routing(&sent));
            }
        }
        // A retry refused says only that the retry did not run: the first
        // try's outcome is still unknown, and it stays to be sent again.
        Err(SubmitError::Refused(reason)) if waiting.unconfirmed.is_some() => {
            waiting.failure = Some(format!(
                "Not sent again: {reason} Agent Backbone has still not confirmed the earlier submission."
            ));
        }
        // Refused whole: nothing was taken, and the answers can change.
        Err(SubmitError::Refused(reason)) => {
            waiting.release();
            waiting.failure = Some(format!("Nothing was sent: {reason}"));
        }
        // Perhaps taken: the same answers go again under the same ID.
        Err(SubmitError::Unknown) => waiting.unconfirmed = Some(batch),
    }
    settled
}

/// The answered, withdrawn and replaced decisions, by the day they closed.
fn history(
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
                    // The field keeps Escape: it closes what is open over the list.
                    NameEvent::Cancel => {
                        pane.reports.waiting.escape();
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
                .child(super::connections::hinted(&find, "Find a decision", cx)),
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
        list = list.child(ui::notice("triangle-alert", failure, None));
    }
    if let Some(failure) = waiting.link_failure(super::Shown::Records) {
        list = list.child(ui::notice("triangle-alert", failure.to_owned(), None));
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
            let label = match (&closed, &now) {
                (Some(closed), Some(now)) => closed.day_name(now),
                _ => "Undated".into(),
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
fn answer_line(decision: &Decision) -> gpui::Div {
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
            line.child(match reason {
                Some(reason) => format!("Withdrawn by the agent: {reason}"),
                None => "Withdrawn by the agent".into(),
            })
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
                .child(choice.label.clone()),
            );
            match (&answer.note, outcome) {
                (Some(note), _) => line.child(format!("and added a note: {note}")),
                (None, Some(outcome)) => line.child(outcome),
                (None, None) => line,
            }
        }
        (_, Some(answer), None) => line.child(format!(
            "You wrote your own answer: {}",
            answer.note.clone().unwrap_or_default()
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
                    .child(decision.question.clone()),
                )
                .child(answer_line(decision)),
        )
        .child(
            ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta).child(format!(
                "{} · {}",
                decision.asked_by.name(),
                closed.map(|at| at.time()).unwrap_or_default()
            )),
        )
        .on_click(cx.listener(move |pane, _, _, cx| {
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
                .child(choice.label.clone())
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
                .child(choice.label.clone())
                .when(choice.recommended, |el| {
                    el.child(ui::text(div(), &t.text.meta).child("recommended"))
                })
        });
    }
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
            Event::DependencyResolved { node } => plan_of(node),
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
                    .child(when),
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
                        .when_some(unblocked, |el, plan| {
                            el.cursor_pointer()
                                .on_click(cx.listener(move |pane, _, _, cx| {
                                    pane.show_plan_of(plan.0.clone(), Some(plan.1.clone()), cx)
                                }))
                        })
                        .child(text),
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
                    .child(div().child(decision.outline.clone()))
                    .child(options)
                    // What the agent wrote under the question, as it was.
                    .children((!decision.details.is_empty()).then(|| {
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
                            prose = prose.child(block_element(block));
                        }
                        prose
                    })),
            )
            .child(next)
            .child(trace),
        )
}

/// A timeline entry in words; none for one left out.
fn event_text(decision: &Decision, event: &Event) -> Option<String> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_roster::views::decisions::Agent;

    fn decision(id: &str, to: &[&str]) -> Decision {
        let mut decision: Decision = serde_json::from_str(include_str!(
            "../../../../roster/src/views/fixtures/decision.json"
        ))
        .unwrap();
        decision.decision_id = id.into();
        decision.deliver_to = to
            .iter()
            .map(|name| Agent {
                author_id: format!("id-{name}"),
                author_name: (*name).into(),
                agent_name: Some((*name).into()),
            })
            .collect();
        decision
    }

    #[test]
    fn answers_go_to_each_agent_once_counted() {
        let a = decision("a", &["orchestrator", "builder"]);
        let b = decision("b", &["orchestrator"]);
        assert_eq!(routing(&[&a, &b]), "orchestrator (2) and builder (1)");
        let c = decision("c", &["writer"]);
        assert_eq!(
            routing(&[&a, &b, &c]),
            "orchestrator (2), builder (1) and writer (1)"
        );
    }

    #[test]
    fn the_history_reads_from_its_cursor() {
        let mut state = State::default();
        assert_eq!(state.request(), DecisionQuery::Open);
        state.show_history(true);
        assert_eq!(state.request(), DecisionQuery::History(None));
        state.pages.push(Some("older".into()));
        assert_eq!(
            state.request(),
            DecisionQuery::History(Some("older".into()))
        );
        state.show_history(false);
        assert_eq!(state.request(), DecisionQuery::Open);
    }

    #[test]
    fn a_closed_decision_drops_its_answer() {
        let mut state = State::default();
        state.picks.insert(
            "gone".into(),
            Pick {
                revision: 1,
                option: Some("x".into()),
            },
        );
        let page = DecisionPage {
            items: vec![decision("kept", &[])],
            older: None,
        };
        state.picks.insert("kept".into(), Pick::default());
        assert!(state.observe(&page));
        assert!(state.picks.contains_key("kept") && !state.picks.contains_key("gone"));
    }

    fn pick(revision: u32) -> Pick {
        Pick {
            revision,
            option: Some("a".into()),
        }
    }

    fn queue(items: Vec<Decision>) -> DecisionPage {
        DecisionPage { items, older: None }
    }

    #[test]
    fn an_answer_on_an_earlier_wording_waits_to_be_taken_again() {
        let mut state = State::default();
        state.picks.insert("a".into(), pick(1));
        // The fixture is at its second wording.
        assert!(state.observe(&queue(vec![decision("a", &[])])));
        assert!(state.stale.contains("a"));
        // Its card is drawn on the new wording, and the person takes it up.
        state.rendered.insert("a".into(), 2);
        let taken = state.touch("a", 1).unwrap();
        assert_eq!(taken.revision, 2);
        assert!(!state.stale.contains("a"));
    }

    #[test]
    fn an_answer_takes_the_wording_its_card_shows() {
        let mut state = State::default();
        state.observe(&queue(vec![decision("a", &[])]));
        // The card's field was made on the first wording; it now shows the second.
        state.rendered.insert("a".into(), 2);
        assert_eq!(state.touch("a", 1).unwrap().revision, 2);
        assert!(state.stale.is_empty());
        // A new wording read before the card is drawn again: a click on the
        // card still showing the second is not an answer to the third.
        let mut third = decision("a", &[]);
        third.revision = 3;
        state.observe(&queue(vec![third]));
        assert_eq!(state.touch("a", 2).unwrap().revision, 2);
        assert!(state.stale.contains("a"));
    }

    #[test]
    fn a_refused_retry_keeps_the_unconfirmed_submission() {
        let mut state = State {
            unconfirmed: Some(batch(&["a"])),
            ..State::default()
        };
        state.in_flight.insert("a".into());
        judge(
            &mut state,
            batch(&["a"]),
            Err(SubmitError::Refused("Busy.".into())),
        );
        assert!(state.unconfirmed.is_some() && state.in_flight.contains("a"));
        // A first try refused took nothing.
        state.unconfirmed = None;
        judge(
            &mut state,
            batch(&["a"]),
            Err(SubmitError::Refused("Busy.".into())),
        );
        assert!(state.in_flight.is_empty());
    }

    #[test]
    fn a_note_the_wording_no_longer_takes_holds_its_answer() {
        let mut state = State::default();
        let mut d = decision("a", &[]);
        d.note_accepted = false;
        state.observe(&queue(vec![d.clone()]));
        state.written.insert("a".into());
        assert!(unwanted_note(&state, &d));
        d.note_accepted = true;
        assert!(!unwanted_note(&state, &d));
    }

    #[test]
    fn answers_being_sent_are_kept_and_locked() {
        let mut state = State::default();
        state.picks.insert("a".into(), pick(2));
        state.in_flight.insert("a".into());
        state.observe(&queue(Vec::new()));
        assert!(state.picks.contains_key("a"));
        assert!(state.touch("a", 2).is_none());
    }

    fn batch(ids: &[&str]) -> Batch {
        Batch {
            request_id: "r".into(),
            answers: ids
                .iter()
                .map(|id| AnswerDraft {
                    decision_id: (*id).into(),
                    revision: 1,
                    option_id: Some("a".into()),
                    note: None,
                })
                .collect(),
            questions: ids.iter().map(|id| format!("{id}?")).collect(),
        }
    }

    #[test]
    fn an_outcome_never_read_goes_again_as_it_was() {
        let mut state = State::default();
        state.in_flight.insert("a".into());
        judge(&mut state, batch(&["a"]), Err(SubmitError::Unknown));
        assert_eq!(state.unconfirmed, Some(batch(&["a"])));
        assert!(state.in_flight.contains("a"));
    }

    #[test]
    fn each_answer_is_judged_on_its_own() {
        let mut state = State::default();
        for id in ["taken", "gone", "reworded", "refused"] {
            state.picks.insert(id.into(), pick(1));
        }
        let mut reworded = decision("reworded", &[]);
        reworded.revision = 3;
        let mut open = decision("refused", &[]);
        open.revision = 1;
        let current = judge(
            &mut state,
            batch(&["taken", "gone", "reworded", "refused"]),
            Ok(vec![
                Judged::Accepted(Box::new(decision("taken", &["builder"]))),
                Judged::Refused {
                    reason: "withdrawn".into(),
                    decision: None,
                },
                Judged::Refused {
                    reason: "revised".into(),
                    decision: Some(Box::new(reworded)),
                },
                Judged::Refused {
                    reason: "unknown_option".into(),
                    decision: Some(Box::new(open)),
                },
            ]),
        );
        assert!(!state.picks.contains_key("taken") && !state.picks.contains_key("gone"));
        assert_eq!(
            state.gone,
            vec![("gone?".to_owned(), decisions::refusal_text("withdrawn"))]
        );
        assert!(state.stale.contains("reworded") && state.picks.contains_key("reworded"));
        // The refusals bring the decisions as they stand, for their cards.
        let ids: Vec<(&str, bool)> = current
            .iter()
            .map(|(id, now)| (id.as_str(), now.is_some()))
            .collect();
        // Closed ones leave the queue; open ones are as the refusal brought them.
        assert_eq!(
            ids,
            [
                ("taken", false),
                ("gone", false),
                ("reworded", true),
                ("refused", true)
            ]
        );
        state.observe(&queue(current.into_iter().filter_map(|(_, d)| d).collect()));
        assert_eq!(state.revisions["reworded"], 3);
        assert!(state.stale.contains("reworded"));
        assert_eq!(
            state.refused["refused"],
            decisions::refusal_text("unknown_option")
        );
        assert_eq!(state.sent, Some("builder (1)".to_owned()));
        assert!(state.in_flight.is_empty() && state.unconfirmed.is_none());
    }

    #[test]
    fn an_emptied_answer_is_no_answer() {
        let mut state = State::default();
        state.observe(&queue(vec![decision("a", &[])]));
        state.touch("a", 2).unwrap().option = Some("x".into());
        assert!(state.unsent());
        state.touch("a", 2).unwrap().option = None;
        state.settle("a");
        assert!(!state.picks.contains_key("a") && !state.unsent());
        // So a later wording holds nothing on its card.
        let mut reworded = decision("a", &[]);
        reworded.revision = 3;
        state.observe(&queue(vec![reworded.clone()]));
        assert!(state.stale.is_empty());
        // An answer held by a new wording, then emptied, holds nothing.
        state.touch("a", 3).unwrap().option = Some("x".into());
        reworded.revision = 4;
        state.observe(&queue(vec![reworded.clone()]));
        assert!(state.stale.contains("a"));
        state.touch("a", 3).unwrap().option = None;
        state.settle("a");
        assert!(state.stale.is_empty() && state.picks.is_empty());
    }

    #[test]
    fn typing_keeps_a_changed_wording_waiting() {
        let mut state = State::default();
        state.observe(&queue(vec![decision("a", &[])]));
        state.touch("a", 2).unwrap().option = Some("x".into());
        let mut reworded = decision("a", &[]);
        reworded.revision = 3;
        state.observe(&queue(vec![reworded]));
        assert!(state.stale.contains("a"));
        state.write("a", 3, true);
        assert!(state.stale.contains("a"));
        assert_eq!(state.picks["a"].revision, 2);
    }

    #[test]
    fn notes_refuse_what_turns_the_writing() {
        assert!(refused('\u{202E}') && refused('\u{2067}') && refused('\u{0007}'));
        assert!(!refused('\n') && !refused('\t') && !refused('é'));
    }

    #[test]
    fn escape_closes_what_is_open_over_the_list() {
        let mut state = State::default();
        state.show_history(true);
        state.choosing_agent = true;
        state.shown = Some("a".into());
        assert!(state.escape() && !state.choosing_agent);
        assert!(state.escape() && state.shown.is_none());
        assert!(!state.escape());
    }

    #[test]
    fn every_timeline_entry_reads_but_the_unknown() {
        let history: DecisionPage = serde_json::from_str(include_str!(
            "../../../../roster/src/views/fixtures/decisions-history.json"
        ))
        .unwrap();
        for decision in &history.items {
            for entry in &decision.timeline {
                assert!(event_text(decision, &entry.event).is_some());
            }
        }
        assert!(event_text(&history.items[0], &Event::Unknown).is_none());
    }
}
