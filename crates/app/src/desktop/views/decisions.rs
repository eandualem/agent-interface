//! Waiting on You: the decisions an orchestrator puts to the owner, read
//! from Agent Interface Core's Decisions routes and answered in one submission,
//! and the history of those answered.

use std::collections::{BTreeMap, HashMap, HashSet};

use agent_interface_roster::views::{
    self as views, content,
    decisions::{
        self, AnswerDraft, Decision, DecisionPage, DecisionQuery, DecisionState, Judged, Link,
        SubmitError, Target,
    },
    epoch_seconds,
};
use gpui::{AnyElement, Context, Entity, Subscription, Window, div, prelude::*, px};

use super::{ViewPane, ago_now, rolls_in};
use crate::desktop::{
    design::tokens,
    name::{NameEvent, NameField},
};

mod history;
mod queue;
#[cfg(test)]
mod tests;

use history::history;
use queue::queue;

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
    /// Why the last link chosen could not be opened.
    link_failure: Option<String>,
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
    /// Whether a linked document's head lookup is in flight; pauses the
    /// Reports list worker so opening a link never reads the documents list.
    pub(super) linking: bool,
    /// Machines asking to join the pane's profile, answered here, and what
    /// redraws the pane when they change.
    joins: Option<(
        Entity<crate::desktop::join_requests::Requests>,
        Subscription,
    )>,
    /// Agents asking the owner for a site, answered here, and what redraws
    /// the pane when they change.
    sites: Option<(
        Entity<crate::desktop::site_requests::SiteRequests>,
        Subscription,
    )>,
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
        self.linking = false;
        self.link_failure = None;
    }

    /// Why a link could not be opened.
    pub(super) fn link_failure(&self) -> Option<&str> {
        self.link_failure.as_deref()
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
            || !self.in_flight.is_empty()
            || !self.written.is_empty()
            || self.picks.values().any(|pick| pick.option.is_some())
    }

    #[cfg(test)]
    pub(super) fn has_unconfirmed(&self) -> bool {
        self.unconfirmed.is_some()
    }

    #[cfg(test)]
    pub(super) fn pick_option_for_test(
        &mut self,
        decision_id: &str,
        revision: u32,
        option_id: &str,
    ) {
        let pick = self
            .touch(decision_id, revision)
            .expect("decision available for picking");
        pick.option = Some(option_id.to_owned());
        self.settle(decision_id);
    }

    #[cfg(test)]
    pub(super) fn picked_option(&self, decision_id: &str) -> Option<String> {
        self.picks
            .get(decision_id)
            .and_then(|pick| pick.option.clone())
    }

    #[cfg(test)]
    pub(super) fn is_sending(&self) -> bool {
        self.sending
    }

    #[cfg(test)]
    pub(super) fn sent_summary(&self) -> Option<&str> {
        self.sent.as_deref()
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

/// Whether `decision`'s note holds characters Agent Interface Core refuses:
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
            // Escape closes what is open over the note, then gives the keys
            // back to the queue.
            if !pane.reports.waiting.escape() {
                cx.emit(super::ViewEvent::Focus);
            }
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

/// Waiting on You, open or answered. With no `page` read, what waits
/// beside the decisions still shows.
pub(super) fn body(
    pane: &mut ViewPane,
    page: Option<&DecisionPage>,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let history_shown = pane.reports.waiting.history;
    let content = match page {
        Some(page) if history_shown => history(pane, page, window, cx),
        _ => queue(pane, page, window, cx),
    };
    let open = page
        .iter()
        .flat_map(|page| &page.items)
        .filter(|d| d.state == DecisionState::Open)
        .count();
    let about =
        (!history_shown && open > 0).then(|| format!("{open} waiting on you, oldest first"));
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(super::reports::controls_saying(pane, &[], false, about, cx))
        .child(content)
        .into_any_element()
}

/// The page's column: as wide as the boards allow, centred.
fn column() -> gpui::Div {
    let t = tokens();
    div()
        .w_full()
        .max_w(px(t.size.list_width))
        .mx_auto()
        .px(px(t.space.s24))
        .flex()
        .flex_col()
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

struct LinkOrigin {
    chosen: u64,
    from: super::Shown,
    query: views::ReportQuery,
    agent: Option<String>,
    open: Option<u64>,
    inbox: super::inbox::Selection,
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
    let query = pane.reports.query.clone();
    let agent = pane.reports.agent.clone();
    let open = pane.reports.open.as_ref().map(|item| item.id);
    let inbox = pane.reports.inbox.selection();
    let waiting = &mut pane.reports.waiting;
    waiting.failure = None;
    waiting.link_failure = None;
    waiting.links += 1;
    let chosen = waiting.links;
    if let Some(url) = web_target(&link.target) {
        if std::mem::take(&mut pane.reports.waiting.linking) {
            pane.pace();
        }
        cx.open_url(&url);
        return;
    }
    // A quick view stays on what it shows: what lives elsewhere opens
    // there, a document or sheet in a pane.
    let home = match link.target {
        Target::Response { .. } => {
            pane.shown == super::Shown::Records
                && matches!(pane.reports.query, views::ReportQuery::Responses(_))
        }
        Target::PlanNode { .. } => pane.shown == super::Shown::Plans,
        _ => false,
    };
    if pane.quick && !home {
        if std::mem::take(&mut pane.reports.waiting.linking) {
            pane.pace();
        }
        cx.emit(super::ViewEvent::OpenLinkBeside(link.clone()));
        return;
    }
    let origin = LinkOrigin {
        chosen,
        from,
        query,
        agent,
        open,
        inbox,
    };
    match link.target.clone() {
        Target::PlanNode { author_id, node_id } => {
            if std::mem::take(&mut pane.reports.waiting.linking) {
                pane.pace();
            }
            pane.show_plan_of(author_id, Some(node_id), cx);
        }
        Target::Sheet { sheet_id } => {
            if std::mem::take(&mut pane.reports.waiting.linking) {
                pane.pace();
            }
            pane.show_sheets(window, cx);
            if pane.shown == super::Shown::Sheets
                && let Some(sheets) = pane.sheets.clone()
            {
                sheets.update(cx, |sheets, cx| sheets.open_sheet(&sheet_id, cx));
            }
        }
        Target::Response { conversation_id } => {
            if std::mem::take(&mut pane.reports.waiting.linking) {
                pane.pace();
            }
            if pane.reports.opening.take().is_some() {
                pane.refetch(false, cx);
            }
            let Some(connection) = pane.connection.clone() else {
                return;
            };
            let read = cx.background_executor().spawn(async move {
                content::read(
                    &connection,
                    &views::Request::Response(conversation_id),
                    &|| true,
                )
                .result
            });
            cx.spawn(async move |pane, cx| {
                let result = read.await;
                let _ = pane.update(cx, |pane, cx| {
                    if !still_waiting(pane, &origin) {
                        return;
                    }
                    let opened = match result {
                        Ok(content::Data::Reports(page)) => pane.open_linked(page, false, cx),
                        _ => false,
                    };
                    if !opened {
                        pane.reports.waiting.link_failure =
                            Some("That response could not be opened.".into());
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        Target::Document { document_id } => {
            let Some(connection) = pane.connection.clone() else {
                if std::mem::take(&mut pane.reports.waiting.linking) {
                    pane.pace();
                }
                return;
            };
            pane.reports.waiting.linking = true;
            pane.pace();
            let title = link.title.clone();
            // Only the newest revision's number is read here; the reader
            // reads the document itself, once.
            let read = cx
                .background_executor()
                .spawn(async move { content::linked_document(&connection, &document_id, &title) });
            cx.spawn(async move |pane, cx| {
                let result = read.await;
                let _ = pane.update(cx, |pane, cx| {
                    if pane.reports.waiting.links == origin.chosen {
                        pane.reports.waiting.linking = false;
                    }
                    if !still_waiting(pane, &origin) {
                        pane.pace();
                        return;
                    }
                    match result {
                        Ok(Some(metadata)) => {
                            pane.select_records(views::ReportQuery::Documents(None, None), cx);
                            super::documents::open(pane, metadata, cx);
                            pane.keep_feed(cx);
                            pane.pace();
                        }
                        Ok(None) => {
                            pane.reports.waiting.link_failure =
                                Some("That document is no longer in Agent Interface Core.".into());
                            pane.pace();
                        }
                        Err(_) => {
                            pane.reports.waiting.link_failure =
                                Some("That document could not be opened.".into());
                            pane.pace();
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        _ => {
            if std::mem::take(&mut pane.reports.waiting.linking) {
                pane.pace();
            }
        }
    }
}

/// Whether the link captured in `origin` still waits to open: the view is
/// still visible, no newer link was chosen, and the section, feed, agent
/// filter, open record and inbox tab/selection remain unchanged.
fn still_waiting(pane: &ViewPane, origin: &LinkOrigin) -> bool {
    pane.visible.get()
        && pane.reports.waiting.links == origin.chosen
        && pane.shown == origin.from
        && (origin.from != super::Shown::Records
            || (pane.reports.open.as_ref().map(|item| item.id) == origin.open
                && pane.reports.query == origin.query
                && pane.reports.agent == origin.agent
                && pane.reports.inbox.selection() == origin.inbox))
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
                "Not sent again: {reason} Agent Interface Core has still not confirmed the earlier submission."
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
