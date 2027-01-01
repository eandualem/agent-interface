//! Responses as an inbox: the answers to the person's questions in a list on
//! the left, the one chosen open beside it. Each response is its correction
//! chain, shown at its newest answer and kept by its first: pins and the
//! archive are this app's own and follow the chain, and a correction is read
//! again. Nothing leaves the list but by the person's hand.

use crate::desktop::components::Scrolling as _;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};

use agent_interface_roster::views::{
    ReportContent, ReportItem, ReportPage, ReportQuery, decisions::Block,
};
use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ListAlignment, ListOffset,
    ListState, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};

use super::{
    ViewPane,
    archive::{self, Kind},
    listing, markdown, pins, seen,
};
use crate::desktop::{
    components as ui,
    design::{TextStyle, colors, tokens},
};

/// Which responses the list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    /// Pinned and unread, and those opened this visit.
    #[default]
    Unread,
    /// Every response not archived.
    All,
    /// The archived ones.
    Archived,
}

/// The inbox's place: which list, which response is open, and what Undo
/// brings back.
#[derive(Default)]
pub(super) struct State {
    pub(super) tab: Tab,
    /// The open response, by its chain's first answer.
    selected: Option<String>,
    /// That response as it was opened, shown while a refresh no longer
    /// brings it, as when a correction moves it off an older page.
    opened: Option<ReportItem>,
    /// The open response's question shown whole.
    full: bool,
    /// Responses opened since the inbox was entered: Unread keeps them.
    visit: HashSet<String>,
    /// The find field over the list is shown.
    pub(super) finding: bool,
    /// The response archived last and its question, while Undo is offered.
    undo: Option<(String, String)>,
    undo_serial: u64,
    /// Keeps the row the keyboard reached, or the search, in sight.
    reveal: listing::Reveal,
    /// Virtualized list state for the responses column (variable-height rows).
    list_state: RefCell<Option<ListState>>,
    list_keys: RefCell<Vec<SharedString>>,
    reveal_list: Cell<bool>,
    /// The width the list and reader share, to show one at a time when
    /// both do not fit.
    width: listing::Width,
    /// Each answer's question and text in lower case, by its ID, with the
    /// time it was published, for the search. Authored text never changes,
    /// but the service can begin its numbering again, so an ID published at
    /// another time is folded again.
    folded: RefCell<HashMap<u64, (String, String)>>,
    /// When each answer's chain began, by the answer's number, with the
    /// time the answer was published, as a read last learned it: a later
    /// read that cannot learn it again still names the same chain.
    chains: HashMap<u64, (String, String)>,
}

/// The most answers whose chain is remembered beyond the page read.
const CHAINS: usize = 4096;

/// The inbox's current tab and open-response selection, used to detect user
/// navigation while an async linked-response read is in flight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    tab: Tab,
    selected: Option<String>,
    opened: Option<u64>,
}

impl State {
    /// Entered again: Unread lists only what is unread now.
    pub(super) fn enter(&mut self) {
        self.visit.clear();
        self.undo = None;
        self.close();
    }

    /// Another page of responses, or another agent's: nothing open, and
    /// what was archived on the last one is no longer offered back.
    pub(super) fn leave_page(&mut self) {
        self.undo = None;
        self.close();
        self.to_top();
    }

    pub(super) fn to_top(&self) {
        self.reveal.to_top();
        if let Some(list) = self.list_state.borrow().as_ref() {
            list.scroll_to(ListOffset::default());
        }
    }

    /// What tab and response are currently selected in the inbox.
    pub(super) fn selection(&self) -> Selection {
        Selection {
            tab: self.tab,
            selected: self.selected.clone(),
            opened: self.opened.as_ref().map(|item| item.id),
        }
    }

    /// Nothing open: for another agent, another page or another tab.
    pub(super) fn close(&mut self) {
        self.selected = None;
        self.opened = None;
        self.full = false;
    }

    /// As a read arrives: an answer whose chain this read could not name
    /// keeps the name an earlier read learned, and what this read learned
    /// is kept for the next. An answer is the same one only by its number
    /// and the time it was published.
    pub(super) fn keep_chains(&mut self, page: &mut ReportPage) {
        for item in &mut page.items {
            let ReportContent::Response { began, .. } = &mut item.content else {
                continue;
            };
            match began {
                Some(time) => {
                    self.chains
                        .insert(item.id, (item.created_at.clone(), time.clone()));
                }
                None => {
                    *began = self
                        .chains
                        .get(&item.id)
                        .filter(|(published, _)| *published == item.created_at)
                        .map(|(_, time)| time.clone());
                }
            }
        }
        if self.chains.len() > CHAINS {
            let held: HashSet<u64> = page.items.iter().map(|item| item.id).collect();
            self.chains.retain(|id, _| held.contains(id));
        }
    }
}

/// One response as the list draws it.
struct Entry<'a> {
    key: String,
    item: &'a ReportItem,
    question: &'a str,
    unread: bool,
    pinned: bool,
    archived: bool,
}

/// A response chain's key: the number of its first answer and, where a
/// read learned it, when that answer was published. The number alone does
/// not name a chain: the service has begun its numbering again within one
/// profile, and a pin or an archive kept for the old number is not the new
/// response's. So a key of the number alone tells the list's rows apart
/// and nothing more: no pin or archive is read or kept under it
/// ([`named`]).
fn chain(item: &ReportItem) -> String {
    let first = item
        .conversation_id
        .clone()
        .unwrap_or_else(|| item.id.to_string());
    match &item.content {
        ReportContent::Response {
            began: Some(began), ..
        } => format!("{first}@{began}"),
        _ => first,
    }
}

/// Whether `key` names a chain by its first answer's number and time, so
/// a pin or an archive can be kept for it.
fn named(key: &str) -> bool {
    key.contains('@')
}

/// How many responses on `page` are unread and not archived, under the
/// marks kept for the profile `origin` keys.
pub(super) fn unread(origin: String, page: &ReportPage) -> usize {
    unread_of(&entries(Some(origin), page))
}

/// How many of `entries` are unread and not archived.
fn unread_of(entries: &[Entry<'_>]) -> usize {
    entries
        .iter()
        .filter(|entry| entry.unread && !entry.archived)
        .count()
}

/// Each response once, at its newest answer, as the page has it, with the
/// marks kept for the profile `origin` keys.
fn entries(origin: Option<String>, page: &ReportPage) -> Vec<Entry<'_>> {
    let mut keys = HashSet::new();
    let newest: Vec<(&ReportItem, String, &str)> = page
        .items
        .iter()
        .filter_map(|item| match &item.content {
            ReportContent::Response {
                question,
                superseded_by: None,
                ..
            } => Some((item, chain(item), question.as_str())),
            _ => None,
        })
        .filter(|(_, key, _)| keys.insert(key.clone()))
        .collect();
    let Some(origin) = origin else {
        return newest
            .into_iter()
            .map(|(item, key, question)| Entry {
                key,
                item,
                question,
                unread: true,
                pinned: false,
                archived: false,
            })
            .collect();
    };
    let read: Vec<bool> = seen::lookup(&origin, |seen| {
        newest.iter().map(|(item, ..)| seen.item(item).0).collect()
    });
    let pinned: Vec<bool> = pins::lookup(&origin, |pins| {
        newest
            .iter()
            .map(|(_, key, _)| named(key) && pins.response(key))
            .collect()
    });
    let archived: Vec<bool> = archive::lookup(&origin, |archive| {
        newest
            .iter()
            .map(|(_, key, _)| named(key) && archive.has(Kind::Response, key))
            .collect()
    });
    newest
        .into_iter()
        .enumerate()
        .map(|(at, (item, key, question))| Entry {
            key,
            item,
            question,
            unread: !read[at],
            pinned: pinned[at],
            archived: archived[at],
        })
        .collect()
}

/// The key the pane's Core keeps app-local marks under.
fn origin(pane: &ViewPane) -> Option<String> {
    pane.connection
        .as_ref()
        .map(|connection| seen::origin_key(connection.identity()))
}

/// The find text as it is matched: trimmed, in lower case.
fn folded_query(query: &str) -> String {
    query.trim().to_lowercase()
}

/// Whether `item` matches the find text, already folded, in its question,
/// answer or author.
fn found(state: &State, item: &ReportItem, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let ReportContent::Response {
        question, answer, ..
    } = &item.content
    else {
        return false;
    };
    let mut folded = state.folded.borrow_mut();
    let (published, text) = folded.entry(item.id).or_default();
    if *published != item.created_at || text.is_empty() {
        *published = item.created_at.clone();
        *text = format!("{question}\u{0}{answer}").to_lowercase();
    }
    text.contains(query) || item.author.to_lowercase().contains(query)
}

/// The groups the list shows, each with its label, in order.
fn groups<'e, 'a>(state: &State, entries: &'e [Entry<'a>], query: &str) -> Groups<'e, 'a> {
    let query = folded_query(query);
    let shown = entries
        .iter()
        .filter(|entry| found(state, entry.item, &query));
    if state.tab == Tab::Archived {
        return vec![(None, shown.filter(|entry| entry.archived).collect())];
    }
    let (pinned, rest): (Vec<&Entry>, Vec<&Entry>) = shown
        .filter(|entry| !entry.archived)
        .partition(|entry| entry.pinned);
    let rest: Vec<&Entry> = match state.tab {
        Tab::Unread => rest
            .into_iter()
            .filter(|entry| entry.unread || state.visit.contains(&entry.key))
            .collect(),
        _ => rest,
    };
    if pinned.is_empty() {
        return vec![(None, rest)];
    }
    let label = match state.tab {
        Tab::Unread => "UNREAD",
        _ => "EVERYTHING ELSE",
    };
    vec![(Some("PINNED"), pinned), (Some(label), rest)]
}

/// The groups the list shows, each with its label, in order.
type Groups<'e, 'a> = Vec<(Option<&'static str>, Vec<&'e Entry<'a>>)>;

/// The keys `groups` shows, top to bottom.
fn keys(groups: &Groups<'_, '_>) -> Vec<String> {
    groups
        .iter()
        .flat_map(|(_, group)| group.iter().map(|entry| entry.key.clone()))
        .collect()
}

/// The keys the list shows, top to bottom.
fn order(state: &State, entries: &[Entry<'_>], query: &str) -> Vec<String> {
    keys(&groups(state, entries, query))
}

/// The open response the reader shows, its keys act on: the one chosen
/// while the list shows it, or, when a refresh no longer brings it at all,
/// as it was opened, while its tab and search would still list it.
/// `marks` says whether a response is pinned, and whether archived. One the
/// list leaves out, as on another tab or past a search, is not open.
fn current<'a>(
    state: &'a State,
    entries: &'a [Entry<'a>],
    order: &[String],
    query: &str,
    marks: impl Fn(&str) -> (bool, bool),
) -> Option<(&'a str, &'a ReportItem)> {
    let key = state.selected.as_deref()?;
    if order.iter().any(|k| k == key) {
        return entries
            .iter()
            .find(|entry| entry.key == key)
            .map(|entry| (key, entry.item));
    }
    if entries.iter().any(|entry| entry.key == key) {
        return None;
    }
    state
        .opened
        .as_ref()
        .filter(|item| chain(item) == key)
        .filter(|item| found(state, item, &folded_query(query)))
        .filter(|_| {
            // Opened, so read: on Unread while pinned or opened unread.
            let (pinned, archived) = marks(key);
            match state.tab {
                Tab::Archived => archived,
                Tab::Unread => !archived && (pinned || state.visit.contains(key)),
                _ => !archived,
            }
        })
        .map(|item| (key, item))
}

/// Whether `key` names a pinned response, and whether an archived one, for
/// `pane`'s Core.
fn marks_in(pane: &ViewPane) -> impl Fn(&str) -> (bool, bool) + '_ {
    move |key| marks(pane, key)
}

/// What the keys act on: the list's order and the open response, with its
/// question and marks.
struct Place {
    order: Vec<String>,
    open: Option<Open>,
}

struct Open {
    key: String,
    question: String,
    pinned: bool,
    archived: bool,
}

/// The inbox as shown now, read without copying the page.
fn place(pane: &ViewPane) -> Option<Place> {
    let Some(super::Data::Reports(page)) = &pane.data else {
        return None;
    };
    let entries = entries(origin(pane), page);
    let state = &pane.reports.inbox;
    let query = &pane.reports.list.query;
    let order = order(state, &entries, query);
    let open = current(state, &entries, &order, query, marks_in(pane)).map(|(key, item)| {
        let (pinned, archived) = marks(pane, key);
        Open {
            key: key.to_owned(),
            question: item.title().to_owned(),
            pinned,
            archived,
        }
    });
    Some(Place { order, open })
}

/// Whether the response `key` names is pinned, and whether archived:
/// neither while its chain is not [`named`].
fn marks(pane: &ViewPane, key: &str) -> (bool, bool) {
    let Some(origin) = origin(pane).filter(|_| named(key)) else {
        return (false, false);
    };
    (
        pins::lookup(&origin, |pins| pins.response(key)),
        archive::lookup(&origin, |archive| archive.has(Kind::Response, key)),
    )
}

/// The newest answer in the chain `key` names, as `page` has it.
fn newest<'a>(page: &'a ReportPage, key: &str) -> Option<&'a ReportItem> {
    page.items.iter().find(|item| {
        matches!(
            item.content,
            ReportContent::Response {
                superseded_by: None,
                ..
            }
        ) && chain(item) == key
    })
}

/// Open the response `key` names in the reader, marking it read. One
/// opened while unread stays on Unread for this visit.
/// One the page does not hold leaves nothing open.
fn select(pane: &mut ViewPane, key: Option<String>, cx: &mut Context<ViewPane>) {
    pane.reports.waiting.drop_links();
    pane.reports.inbox.close();
    if let (Some(key), Some(super::Data::Reports(page))) = (key, &pane.data)
        && let Some(item) = newest(page, &key)
    {
        let item = item.clone();
        pane.reports.inbox.selected = Some(key);
        open(pane, item, cx);
    }
    cx.notify();
}

/// Mark `item` read; if it was unread, keep its chain on Unread for this visit.
pub(super) fn mark_seen(pane: &mut ViewPane, item: &ReportItem, cx: &mut Context<ViewPane>) {
    if let Some(connection) = &pane.connection {
        let read = seen::lookup(&seen::origin_key(connection.identity()), |seen| {
            seen.item(item).0
        });
        if !read {
            pane.reports.inbox.visit.insert(chain(item));
        }
        seen::mark(item, connection.identity(), cx);
    }
}

/// Keep `item` as the open response, and mark it read: unread, it stays on
/// Unread for this visit.
fn open(pane: &mut ViewPane, item: ReportItem, cx: &mut Context<ViewPane>) {
    mark_seen(pane, &item, cx);
    pane.reports.inbox.opened = Some(item);
}

/// The open response and visited chains under the key their chain has now,
/// when a read named the chain since it was opened: it stays open, and on Unread.
fn follow_chain(pane: &mut ViewPane) {
    let Some(super::Data::Reports(page)) = &pane.data else {
        return;
    };
    let mut promote = Vec::new();
    for item in &page.items {
        let key = chain(item);
        if let Some((first, _)) = key.split_once('@')
            && pane.reports.inbox.visit.contains(first)
        {
            promote.push(key);
        }
    }
    let inbox = &mut pane.reports.inbox;
    for key in promote {
        inbox.visit.insert(key);
    }
    let (Some(key), Some(opened)) = (&inbox.selected, &inbox.opened) else {
        return;
    };
    if named(key) || chain(opened) != *key {
        return;
    }
    let Some(now) = page
        .items
        .iter()
        .find(|item| item.id == opened.id && item.created_at == opened.created_at)
        .filter(|item| named(&chain(item)))
        .cloned()
    else {
        return;
    };
    let inbox = &mut pane.reports.inbox;
    let (was, key) = (inbox.selected.take(), chain(&now));
    if was.as_ref().is_some_and(|was| inbox.visit.contains(was)) {
        inbox.visit.insert(key.clone());
    }
    inbox.selected = Some(key);
    inbox.opened = Some(now);
}

/// After each read: a correction to the open response, read while it is
/// shown, is kept as the one open and marked read; one the list no longer
/// shows, as archived or unpinned in another pane, is no longer open.
pub(super) fn refreshed(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    follow_chain(pane);
    // The search keeps folded text only for the answers the pane holds.
    if let Some(super::Data::Reports(page)) = &pane.data {
        let held: HashSet<u64> = page
            .items
            .iter()
            .chain(&pane.reports.inbox.opened)
            .map(|item| item.id)
            .collect();
        pane.reports
            .inbox
            .folded
            .get_mut()
            .retain(|id, _| held.contains(id));
    }
    let Some(place) = place(pane) else {
        return;
    };
    // A correction the tab or the search leaves out closes it.
    let Some(shown) = place.open else {
        pane.reports.inbox.close();
        return;
    };
    let Some(super::Data::Reports(page)) = &pane.data else {
        return;
    };
    let Some(item) = newest(page, &shown.key) else {
        return;
    };
    if pane.reports.inbox.opened.as_ref().map(|opened| opened.id) != Some(item.id) {
        let item = item.clone();
        open(pane, item, cx);
    }
}

/// Whether the pane is too narrow for the list and the reader side by side.
fn narrow(state: &State) -> bool {
    let (t, width) = (tokens(), state.width.get());
    width > 0.0 && width < t.size.inbox_list + t.size.inbox_reader
}

/// After the search changed: a response it leaves out is no longer open.
pub(super) fn searched(pane: &mut ViewPane) {
    if pane.reports.inbox.selected.is_some()
        && place(pane).is_some_and(|place| place.open.is_none())
    {
        pane.reports.inbox.close();
    }
}

/// The key beside `key` in `order` once it leaves: the next, or else the one
/// before.
fn beside(order: &[String], key: &str) -> Option<String> {
    let at = order.iter().position(|k| k == key)?;
    order
        .get(at + 1)
        .or_else(|| at.checked_sub(1).and_then(|before| order.get(before)))
        .cloned()
}

/// How long Undo is offered after an archive.
const UNDO_FOR: std::time::Duration = std::time::Duration::from_secs(10);

/// Archive the open response, open the one beside it and offer Undo.
fn archive_open(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    let Some(connection) = pane.connection.clone() else {
        return;
    };
    let Some(Place {
        order,
        open: Some(open),
    }) = place(pane)
    else {
        return;
    };
    if open.archived || !named(&open.key) {
        return;
    }
    let next = beside(&order, &open.key);
    archive::set(connection.identity(), Kind::Response, &open.key, true, cx);
    if open.pinned {
        pins::toggle_response(connection.identity(), &open.key, cx);
    }
    select(pane, next, cx);
    let inbox = &mut pane.reports.inbox;
    inbox.undo = Some((open.key, open.question));
    inbox.undo_serial += 1;
    let serial = inbox.undo_serial;
    cx.spawn(async move |pane, cx| {
        cx.background_executor().timer(UNDO_FOR).await;
        let _ = pane.update(cx, |pane, cx| {
            let inbox = &mut pane.reports.inbox;
            if inbox.undo_serial == serial && inbox.undo.take().is_some() {
                cx.notify();
            }
        });
    })
    .detach();
}

/// Bring back the response archived last, and open it.
fn undo(pane: &mut ViewPane, cx: &mut Context<ViewPane>) -> bool {
    let Some(connection) = pane.connection.clone() else {
        return false;
    };
    let Some((key, _)) = pane.reports.inbox.undo.take() else {
        return false;
    };
    // Restored since, here or in another pane: nothing to undo.
    if !marks(pane, &key).1 {
        cx.notify();
        return false;
    }
    archive::set(connection.identity(), Kind::Response, &key, false, cx);
    // Unread lists it this visit, read or not, since its pin went with it.
    pane.reports.inbox.visit.insert(key.clone());
    // Archived lists it no longer; it opens where it is listed.
    if pane.reports.inbox.tab == Tab::Archived {
        pane.reports.inbox.tab = Tab::All;
    }
    select(pane, Some(key), cx);
    true
}

/// Restore the open archived response, and open the next archived one.
fn restore_open(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    let Some(connection) = pane.connection.clone() else {
        return;
    };
    let Some(Place {
        order,
        open: Some(open),
    }) = place(pane)
    else {
        return;
    };
    if !open.archived {
        return;
    }
    let next = beside(&order, &open.key);
    archive::set(connection.identity(), Kind::Response, &open.key, false, cx);
    select(pane, next, cx);
}

/// Pin or unpin the open response.
fn pin_open(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    let Some(connection) = pane.connection.clone() else {
        return;
    };
    if let Some(Place {
        open: Some(open), ..
    }) = place(pane)
        && !open.archived
        && named(&open.key)
    {
        pins::toggle_response(connection.identity(), &open.key, cx);
        // Unpinned, a read response leaves Unread, and is no longer open.
        if place(pane).is_some_and(|place| place.open.is_none()) {
            pane.reports.inbox.close();
        }
        cx.notify();
    }
}

/// The inbox's keys: arrows move through the list, E archives, P pins or
/// unpins, Command-Z (Control-Z) brings back the last archived, `/` finds.
pub(super) fn key(
    pane: &mut ViewPane,
    key: &gpui::Keystroke,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> bool {
    let command = crate::desktop::shortcuts::command_modifier(key.modifiers);
    if command && key.key == "z" && !key.modifiers.shift {
        return undo(pane, cx);
    }
    if key.modifiers.modified() {
        return false;
    }
    match key.key.as_str() {
        "up" | "down" => {
            let Some(place) = place(pane) else {
                return false;
            };
            let order = place.order;
            let at = place
                .open
                .and_then(|open| order.iter().position(|k| *k == open.key));
            let next = match (at, key.key.as_str()) {
                (None, "down") => order.first(),
                (None, _) => order.last(),
                (Some(at), "down") => order.get(at + 1),
                (Some(at), _) => at.checked_sub(1).and_then(|at| order.get(at)),
            };
            if let Some(next) = next.cloned() {
                pane.reports.inbox.reveal.request();
                pane.reports.inbox.reveal_list.set(true);
                select(pane, Some(next), cx);
            }
            true
        }
        "e" => {
            archive_open(pane, cx);
            true
        }
        "p" => {
            pin_open(pane, cx);
            true
        }
        "/" => {
            find(pane, window, cx);
            true
        }
        // Alone in a narrow pane, the reader goes back to the list.
        "escape"
            if narrow(&pane.reports.inbox)
                && place(pane).is_some_and(|place| place.open.is_some()) =>
        {
            select(pane, None, cx);
            true
        }
        _ => false,
    }
}

/// Show the find field over the list and type in it.
fn find(pane: &mut ViewPane, window: &mut Window, cx: &mut Context<ViewPane>) {
    // In a narrow pane the field is over the list, not the reader.
    if narrow(&pane.reports.inbox) {
        select(pane, None, cx);
    }
    pane.reports.inbox.finding = true;
    pane.reports.inbox.reveal.request_search();
    if let Some(field) = &pane.find {
        let focus = field.read(cx).focus.clone();
        window.focus(&focus, cx);
    }
    cx.notify();
}

/// The inbox: the list beside the open response, or, in a pane too narrow
/// for both, the one or the other.
pub(super) fn body(
    pane: &ViewPane,
    page: &ReportPage,
    window: &Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let t = tokens();
    let state = &pane.reports.inbox;
    let entries = entries(origin(pane), page);
    // Register age-label redraw deadlines during render, before ViewPane::render
    // calls Clock::end (the virtualized list renders its rows later during layout).
    for entry in &entries {
        if let Some(at) = agent_interface_roster::views::epoch_seconds(&entry.item.created_at)
            && at > 0.0
        {
            super::clock::track_since(Some(at));
        }
    }
    let unread = unread_of(&entries);
    let query = &pane.reports.list.query;
    let groups = groups(state, &entries, query);
    let order = keys(&groups);
    let open = current(state, &entries, &order, query, marks_in(pane));
    let narrow = narrow(state);
    // The list and the reader share the views' centred column, so the list
    // starts under the bar's tabs however wide the pane is.
    let mut split = div()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .max_w(px(t.size.list_width))
        .mx_auto()
        .px(px(t.space.s24))
        .flex()
        .child(listing::measure(&state.width, &cx.entity()));
    split = match (narrow, open) {
        (true, Some((key, item))) => split.child(reader(pane, page, key, item, true, cx)),
        (true, None) => split.child(list(pane, page, &entries, &groups, true, window, cx)),
        (false, open) => split
            .child(list(pane, page, &entries, &groups, false, window, cx))
            .child(match open {
                Some((key, item)) => reader(pane, page, key, item, false, cx).into_any_element(),
                None => empty_reader(pane, &entries).into_any_element(),
            }),
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(super::reports::controls_saying(
            pane,
            &pane.reports.agents,
            false,
            (unread > 0)
                .then(|| format!("{} unread", ui::count_label(unread, page.next.is_some()))),
            cx,
        ))
        .children(pane.reports.waiting.link_failure().map(|failure| {
            ui::column_strip(ui::notice_with(
                "triangle-alert",
                super::selection::text(pane, failure, cx),
                None,
            ))
        }))
        .child(listing::over_bottom(split, undo_note(pane, cx)))
        .into_any_element()
}

/// The note offering Undo, while the response it names stays archived.
fn undo_note(pane: &ViewPane, cx: &mut Context<ViewPane>) -> Option<gpui::Stateful<Div>> {
    let (key, question) = pane.reports.inbox.undo.clone()?;
    marks(pane, &key).1.then(|| {
        listing::archived_note(
            &line(&question),
            div()
                .id("response-undo")
                .on_click(cx.listener(|pane, _, _, cx| {
                    undo(pane, cx);
                })),
        )
    })
}

/// The list: its tabs and find, then its groups, each response a row. Alone
/// in a narrow pane it takes the whole width.
fn list(
    pane: &ViewPane,
    page: &ReportPage,
    entries: &[Entry<'_>],
    groups: &Groups<'_, '_>,
    alone: bool,
    window: &Window,
    cx: &mut Context<ViewPane>,
) -> gpui::Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let state = &pane.reports.inbox;
    let unread = unread_of(entries);
    let tab = |id: &'static str, label: &'static str, which: Tab, count: Option<usize>| {
        ui::choice_pill(id, label, state.tab == which)
            .gap(px(t.space.s6))
            .children(count.filter(|count| *count > 0).map(|count| {
                div()
                    .text_color(c.accent_text)
                    .child(ui::count_label(count, page.next.is_some()))
            }))
            .on_click(cx.listener(move |pane, _, _, cx| {
                if pane.reports.inbox.tab != which {
                    pane.reports.waiting.drop_links();
                    pane.reports.inbox.tab = which;
                    pane.reports.inbox.close();
                    pane.reports.inbox.to_top();
                }
                cx.notify();
            }))
    };
    let mut head = div()
        .flex()
        .items_center()
        .gap(px(t.space.s8))
        .pr(px(t.space.s12))
        .child(
            ui::pill_group()
                .child(tab("responses-unread", "Unread", Tab::Unread, Some(unread)))
                .child(tab("responses-all", "All", Tab::All, None))
                .child(tab("responses-archived", "Archived", Tab::Archived, None)),
        )
        .child(div().flex_1())
        .child(
            ui::icon_button("responses-find", "search").on_click(cx.listener(
                |pane, _, window, cx| {
                    if pane.reports.inbox.finding && pane.reports.list.query.is_empty() {
                        pane.reports.inbox.finding = false;
                        cx.notify();
                    } else {
                        find(pane, window, cx);
                    }
                },
            )),
        );
    head = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s8))
        .pl(px(t.space.s10))
        .child(head);
    if (state.finding || !pane.reports.list.query.is_empty())
        && let Some(field) = &pane.find
    {
        let focused = field.read(cx).focus.is_focused(window);
        head = head.child(listing::search(
            field,
            "Find a response",
            focused,
            &state.reveal,
            cx,
        ));
    }
    enum ListRow {
        Header(&'static str),
        Response {
            key: String,
            question: String,
            author: String,
            created_at: String,
            unread: bool,
        },
        Note(String),
        Older(ReportQuery),
        Newer,
    }

    let count: usize = groups.iter().map(|(_, group)| group.len()).sum();
    let mut items = Vec::with_capacity(count + groups.len() + 3);
    let mut keys = Vec::with_capacity(count + groups.len() + 3);
    let mut selected_ix = None;
    for (label, group) in groups {
        if let Some(label) = label
            && !group.is_empty()
        {
            items.push(ListRow::Header(label));
            keys.push(SharedString::from(format!("h:{label}")));
        }
        for entry in group {
            if state.selected.as_deref() == Some(entry.key.as_str()) {
                selected_ix = Some(items.len());
            }
            keys.push(SharedString::from(format!("r:{}", entry.key)));
            items.push(ListRow::Response {
                key: entry.key.clone(),
                question: entry.question.to_owned(),
                author: entry.item.author.clone(),
                created_at: entry.item.created_at.clone(),
                unread: entry.unread,
            });
        }
    }
    // Only where the rest went, or that there is none.
    let note = match state.tab {
        _ if count == 0 && !pane.reports.list.query.is_empty() => Some("No matches.".to_owned()),
        Tab::Unread => {
            let read = entries
                .iter()
                .filter(|entry| !entry.unread && !entry.archived && !entry.pinned)
                .count();
            match read {
                0 if count == 0 => Some("Nothing unread.".to_owned()),
                0 => None,
                1 => Some("1 read response is under All.".to_owned()),
                read => Some(format!("{read} read responses are under All.")),
            }
        }
        Tab::All if count == 0 => Some("No responses.".to_owned()),
        Tab::Archived if count == 0 => Some("Nothing is archived.".to_owned()),
        Tab::All | Tab::Archived => None,
    };
    if let Some(note) = note {
        items.push(ListRow::Note(note));
        keys.push(SharedString::from("note"));
    }
    if let Some(next) = page.next.clone() {
        items.push(ListRow::Older(next));
        keys.push(SharedString::from("older"));
    }
    if !pane.reports.previous.is_empty() {
        items.push(ListRow::Newer);
        keys.push(SharedString::from("newer"));
    }

    let list_state = {
        let mut guard = state.list_state.borrow_mut();
        let mut prev_keys = state.list_keys.borrow_mut();
        let list_state = match guard.as_ref() {
            Some(existing) => {
                let old_len = existing.item_count();
                let new_len = items.len();
                if old_len < new_len {
                    existing.splice(old_len..old_len, new_len - old_len);
                } else if old_len > new_len {
                    existing.splice(new_len..old_len, 0);
                }
                if *prev_keys != keys {
                    existing.remeasure();
                }
                existing.clone()
            }
            None => {
                let created = ListState::new(items.len(), ListAlignment::Top, px(240.0))
                    .with_uniform_item_height(px(56.0));
                *guard = Some(created.clone());
                created
            }
        };
        *prev_keys = keys;
        if state.reveal_list.replace(false)
            && let Some(ix) = selected_ix
        {
            let top = list_state.logical_scroll_top().item_ix;
            let contiguous =
                (top.min(ix)..=top.max(ix)).all(|i| list_state.bounds_for_item(i).is_some());
            if contiguous {
                list_state.scroll_to_reveal_item(ix);
            } else {
                list_state.scroll_to(ListOffset {
                    item_ix: ix,
                    offset_in_item: px(0.),
                });
            }
        }
        list_state
    };

    let items = Rc::new(items);
    let item_count = items.len();
    let pane_entity = cx.entity();
    let thumb = list_state.clone();
    let rows = gpui::list(list_state, move |ix, _window, cx| {
        let items = Rc::clone(&items);
        pane_entity.update(cx, |pane, cx| {
            let t = tokens();
            let Some(item) = items.get(ix) else {
                return div().into_any_element();
            };
            let el = match item {
                ListRow::Header(label) => ui::reader_label(*label)
                    .px(px(t.space.s10))
                    .pt(px(t.space.s10))
                    .pb(px(t.space.s4))
                    .into_any_element(),
                ListRow::Response {
                    key,
                    question,
                    author,
                    created_at,
                    unread,
                } => row(pane, key, question, author, created_at, *unread, cx).into_any_element(),
                ListRow::Note(note) => ui::group_note(note.clone())
                    .px(px(t.space.s10))
                    .pt(px(t.space.s14))
                    .into_any_element(),
                ListRow::Older(next) => {
                    let next = next.clone();
                    div()
                        .flex()
                        .justify_center()
                        .pt(px(t.space.s8))
                        .child(
                            ui::chip("responses-older", "Older responses", false).on_click(
                                cx.listener(move |pane, _, _, cx| {
                                    pane.reports.previous.push(pane.reports.query.clone());
                                    pane.reports.query = next.clone();
                                    pane.reports.inbox.leave_page();
                                    pane.refetch(true, cx);
                                }),
                            ),
                        )
                        .into_any_element()
                }
                ListRow::Newer => div()
                    .flex()
                    .justify_center()
                    .pt(px(t.space.s8))
                    .child(
                        ui::chip("responses-newer", "Newer responses", false).on_click(
                            cx.listener(|pane, _, _, cx| {
                                if let Some(query) = pane.reports.previous.pop() {
                                    pane.reports.query = query;
                                    pane.reports.inbox.leave_page();
                                    pane.refetch(true, cx);
                                }
                            }),
                        ),
                    )
                    .into_any_element(),
            };
            if ix + 1 < item_count {
                div().pb(px(t.size.hairline)).child(el).into_any_element()
            } else {
                el
            }
        })
    })
    .size_full()
    .pr(px(t.space.s8));
    let rows = div()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(rows)
        .child(ui::list_thumb(thumb));
    div()
        .id("responses-list")
        .when(alone, |el| el.flex_1().min_w_0())
        .when(!alone, |el| {
            el.w(px(t.size.inbox_list))
                .flex_shrink_0()
                .border_r(px(t.size.hairline))
                .border_color(ui::rule())
        })
        .h_full()
        .flex()
        .flex_col()
        .gap(px(t.space.s8))
        // A row's ground overhangs the column's edge by its own inset, so
        // its dot and question start on that edge.
        .ml(px(-t.space.s10))
        .pt(px(t.space.s10))
        .pb(px(t.space.s12))
        .child(head)
        .child(rows)
}

/// How long ago a response was written, in the lists' words; its time as
/// served when that does not read as one.
fn asked(created_at: &str) -> String {
    match agent_interface_roster::views::epoch_seconds(created_at) {
        Some(at) if at > 0.0 => listing::age(at),
        _ => created_at.to_owned(),
    }
}

/// One response in the list: a dot while unread, its question, who answered
/// and when.
fn row(
    pane: &ViewPane,
    entry_key: &str,
    question: &str,
    author: &str,
    created_at: &str,
    unread: bool,
    cx: &mut Context<ViewPane>,
) -> gpui::Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let state = &pane.reports.inbox;
    let selected = state.selected.as_deref() == Some(entry_key);
    let mut meta = format!("{author} · {}", asked(created_at));
    if selected {
        meta.push_str(" · reading now");
    }
    let key = entry_key.to_owned();
    ui::text(
        div()
            .id(SharedString::from(format!("response-{entry_key}")))
            .relative()
            .w_full()
            .flex()
            .gap(px(t.space.s10))
            .px(px(t.space.s10))
            .py(px(t.space.s8))
            .rounded(px(t.radius.row))
            .cursor_pointer()
            .when(selected, |el| el.bg(c.selected))
            .when(!selected, |el| el.hover(|el| el.bg(colors().hover))),
        &t.text.row,
    )
    .child(
        div()
            .flex_shrink_0()
            .w(px(t.space.s6))
            .pt(px(t.space.s6))
            .child(
                div()
                    .size(px(t.space.s6))
                    .rounded_full()
                    .when(unread, |el| el.bg(c.accent)),
            ),
    )
    .child(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(t.space.s2))
            .child(
                // Read or not, a question reads the same: the dot alone says
                // which is unread.
                div()
                    .text_color(c.text)
                    .font_weight(t.text.row_selected.weight())
                    // A question cut at two lines ends in an ellipsis.
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(line(question)),
            )
            .child(ui::text(div().text_color(c.muted), &t.text.meta).child(meta)),
    )
    .on_click(cx.listener(move |pane, _, _, cx| {
        select(pane, Some(key.clone()), cx);
    }))
}

/// The reader with nothing open.
fn empty_reader(pane: &ViewPane, entries: &[Entry<'_>]) -> Div {
    let (t, c) = (tokens(), colors());
    let state = &pane.reports.inbox;
    let caught_up =
        state.tab == Tab::Unread && !entries.iter().any(|entry| entry.unread && !entry.archived);
    let title = if caught_up {
        "You are caught up"
    } else {
        "Nothing is open"
    };
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(t.space.s6))
        .px(px(t.space.s16))
        .child(ui::text(div().text_color(c.text), &t.text.empty_title).child(title))
}

/// How an answer's own text reads: body text a little more open than a
/// record's, and tables with a quiet header.
fn look<'a>(style: &'a TextStyle, color: gpui::Rgba, line_height: f32) -> markdown::Look<'a> {
    let t = tokens();
    markdown::Look {
        style,
        color,
        line_height,
        gap: t.space.s8,
        compact: false,
        quiet_head: true,
    }
}

/// An answer: its text blocks, the first a step larger when it leads, or,
/// from a service older than blocks, its Markdown. All of it selectable.
pub(super) fn answer<V: super::selection::Selectable>(
    view: &V,
    answer: &str,
    blocks: &[Block],
    cx: &mut Context<V>,
) -> Div {
    let (t, c) = (tokens(), colors());
    // The body a step quieter than its headings and its opening.
    let body = look(&t.text.doc_body, c.text_2, 1.6);
    if plain(answer, blocks) {
        return div().w_full().child(markdown::render_in(
            &markdown::authored(answer),
            &body,
            view,
            cx,
        ));
    }
    let (lead, rest) = markdown::text_blocks(blocks);
    let style = TextStyle {
        size: t.size.inbox_lead,
        weight: t.text.doc_body.weight,
    };
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(t.space.s14))
        .children(lead.map(|lead| {
            markdown::render_in(
                &markdown::paragraph(&lead),
                &look(&style, c.text, 1.55),
                view,
                cx,
            )
        }))
        .child(markdown::render_in(&rest, &body, view, cx))
}

/// The open response: who answered, the question, the answer, the plan it
/// belongs to and what follows. Alone in a narrow pane it offers the way
/// back to the list.
fn reader(
    pane: &ViewPane,
    page: &ReportPage,
    key: &str,
    item: &ReportItem,
    alone: bool,
    cx: &mut Context<ViewPane>,
) -> crate::desktop::components::Scrolls {
    let (t, c) = (tokens(), colors());
    let id = SharedString::from(format!("response-reader-{}", item.id));
    let ReportContent::Response {
        question,
        answer,
        action,
        blocks,
        part_of,
        ..
    } = &item.content
    else {
        return div().id(id).scrolls_when(false);
    };
    let (pinned, archived) = marks(pane, key);
    let mut meta = div()
        .flex()
        .items_center()
        .gap(px(t.space.s4))
        .min_h(px(t.size.row));
    if alone {
        meta = meta.child(
            ui::icon_button("response-back", "chevron-left")
                .on_click(cx.listener(|pane, _, _, cx| select(pane, None, cx))),
        );
    }
    meta = meta
        .child(
            ui::text(div().text_color(c.muted), &t.text.status).child(super::selection::text(
                pane,
                &format!("Answered by {} · {}", item.author, asked(&item.created_at)),
                cx,
            )),
        )
        .child(div().flex_1());
    if archived {
        meta = meta
            .child(
                ui::text(div().pr(px(t.space.s6)).text_color(c.muted), &t.text.status)
                    .child("Archived"),
            )
            .child(
                ui::button("response-restore", "Restore", ui::Button::Secondary)
                    .on_click(cx.listener(|pane, _, _, cx| restore_open(pane, cx))),
            );
    } else if !named(key) {
        // Its chain is not named, so no pin or archive can be kept for it.
        meta = meta.child(ui::text(div().text_color(c.muted), &t.text.status).child(
            super::selection::text(
                pane,
                "Its first answer could not be read: no pin or archive yet",
                cx,
            ),
        ));
    } else {
        // Pinned, the pin itself is in the accent: no ground behind it, and
        // the word says so, as Archived does.
        let pin = if pinned {
            ui::icon_button_in("response-pin", "pin", c.accent_text)
        } else {
            ui::icon_button("response-pin", "pin")
        };
        meta = meta
            .when(pinned, |meta| {
                meta.child(
                    ui::text(div().pr(px(t.space.s6)).text_color(c.muted), &t.text.status)
                        .child("Pinned"),
                )
            })
            .child(pin.on_click(cx.listener(|pane, _, _, cx| pin_open(pane, cx))))
            .child(
                ui::icon_button("response-archive", "archive")
                    .on_click(cx.listener(|pane, _, _, cx| archive_open(pane, cx))),
            );
    }
    // A long question is clamped to three lines until asked for whole.
    let long = question.chars().count() > 240 || question.lines().count() > 3;
    let full = pane.reports.inbox.full;
    let question_look = look(&t.text.doc_body, c.text, 1.55);
    let mut asked = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(t.space.s6))
        .px(px(t.space.s14))
        .py(px(t.space.s12))
        .rounded(px(t.radius.popover))
        .bg(c.field)
        .border(px(t.size.hairline))
        .border_color(ui::rule_strong())
        .child(ui::reader_label("YOU ASKED"))
        .child(if long && !full {
            ui::text(
                div()
                    .text_color(c.text)
                    .line_height(gpui::relative(question_look.line_height))
                    .line_clamp(3),
                &t.text.doc_body,
            )
            .child(super::selection::text(pane, question, cx))
            .into_any_element()
        } else {
            markdown::render_in(&markdown::paragraph(question), &question_look, pane, cx)
                .into_any_element()
        });
    if long {
        asked = asked.child(
            ui::text(
                div()
                    .id("response-question-whole")
                    .cursor_pointer()
                    .text_color(c.muted)
                    .hover(|el| el.text_color(colors().text)),
                &t.text.status,
            )
            .child(if full { "Show less" } else { "Show all of it" })
            .on_click(cx.listener(|pane, _, _, cx| {
                pane.reports.inbox.full = !pane.reports.inbox.full;
                cx.notify();
            })),
        );
    }
    let mut column = div()
        .w_full()
        .max_w(px(t.size.decision_prose))
        .flex()
        .flex_col()
        .gap(px(t.space.s14))
        .child(meta)
        .children(
            corrected(page, key)
                .then(|| correction_of(page, key, item))
                .flatten()
                .map(|to| correction_note(pane, item, to, cx)),
        )
        .child(asked)
        .child(self::answer(pane, answer, blocks, cx));
    // The plan item it belongs to, which opens in Plans.
    if let Some(link) = part_of {
        let title = format!("Part of {}", link.title);
        // Its words select, or pass a click to the line when it opens.
        let line = |tone: gpui::Rgba, opens: bool, cx: &mut Context<ViewPane>| {
            ui::text(
                div()
                    .id(SharedString::from(format!("response-part-of-{}", item.id)))
                    // As wide as its words, so only they open the item.
                    .self_start()
                    .max_w_full()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .mt(px(t.space.s6))
                    .text_color(tone),
                &t.text.status,
            )
            .child(ui::icon("link-2", t.size.icon - 2.0, tone))
            .child(div().min_w_0().child(if opens {
                super::selection::row_text(pane, &title, cx)
            } else {
                super::selection::text(pane, &title, cx)
            }))
        };
        use agent_interface_roster::views::decisions::{LinkState, Target};
        // Only a plan item opens: Plans is where its failures show.
        let plan_item = matches!(link.target, Target::PlanNode { .. });
        column = column.child(if link.state == LinkState::Missing || !plan_item {
            line(c.muted, false, cx)
        } else {
            let link = link.clone();
            line(c.info, true, cx)
                .cursor_pointer()
                .hover(|el| el.text_color(colors().text))
                .on_click(cx.listener(move |pane, event, window, cx| {
                    if pane.selection.borrow().dragged(event) {
                        return;
                    }
                    super::decisions::open_link(pane, &link, window, cx);
                }))
        });
    }
    if !action.trim().is_empty() {
        let body = look(&t.text.doc_body, c.text_2, 1.6);
        column = column.child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(t.space.s6))
                .child(ui::reader_label("WHAT FOLLOWS"))
                .child(ui::callout(
                    ui::Callout::Follows,
                    None,
                    markdown::render_in(&markdown::authored(action), &body, pane, cx),
                )),
        );
    }
    // Keyed by the response, so another one opens at its top.
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .h_full()
        .scrolls_y()
        .flex()
        .items_start()
        .pt(px(t.space.s14))
        .pr(px(t.space.s16))
        .pb(px(t.space.s28))
        .pl(px(if alone { t.space.s16 } else { t.space.s28 }))
        .child(column)
}

/// Whether the response `key` names was corrected on a page that does not
/// hold the correction, as an older page does. Given the page drawn: the
/// pane's data is out while it draws.
fn corrected(page: &ReportPage, key: &str) -> bool {
    newest(page, key).is_none()
        && page.items.iter().any(|item| {
            chain(item) == key
                && matches!(
                    item.content,
                    ReportContent::Response {
                        superseded_by: Some(_),
                        ..
                    }
                )
        })
}

/// The correction of the answer shown for `key`: its own, or the one its
/// chain names on this page.
fn correction_of(page: &ReportPage, key: &str, item: &ReportItem) -> Option<u64> {
    let of = |item: &ReportItem| match item.content {
        ReportContent::Response { superseded_by, .. } => superseded_by,
        _ => None,
    };
    of(item).or_else(|| {
        page.items
            .iter()
            .filter(|other| chain(other) == key)
            .find_map(of)
    })
}

/// The note over a corrected answer, with the way to the correction: read
/// by its number, whatever page or search it is on.
fn correction_note(pane: &ViewPane, item: &ReportItem, to: u64, cx: &mut Context<ViewPane>) -> Div {
    let item = item.clone();
    let (t, c) = (tokens(), colors());
    ui::callout(
        ui::Callout::Attention,
        Some("Corrected since"),
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .child(super::selection::text(
                pane,
                "Its author has published a correction to this answer.",
                cx,
            ))
            .child(
                ui::text(
                    div()
                        .id("response-correction")
                        .cursor_pointer()
                        .text_color(c.accent_text),
                    &t.text.meta,
                )
                .child("Read the correction")
                .on_click(cx.listener(move |pane, _, _, cx| {
                    // The reader opens on this answer and turns to the
                    // correction once it is read.
                    pane.reports.open = Some(item.clone());
                    pane.reports.opening = Some((item.id, to));
                    pane.refetch(true, cx);
                })),
            ),
    )
}

/// Whether an answer was written as plain text: from a service older than
/// blocks, or served as the one paragraph of its own text, as every plain
/// answer is. Plain answers were written as Markdown, and drawn as it.
fn plain(answer: &str, blocks: &[Block]) -> bool {
    match blocks {
        [] => true,
        [Block::Paragraph { text }] => text.trim() == answer.trim(),
        _ => false,
    }
}

/// Text without line breaks, on one line.
fn line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests {
    use super::*;
    use crate::desktop::{
        agent_status::{LiveAgents, start_bound},
        views::{
            Data, Section, ViewPane,
            test_core::{
                FakeCore, FakeReply, TEST_TIMEOUT, close_window, draw_window, drive_until_request,
                open_window, test_folders, wait_until,
            },
        },
    };
    use agent_interface_model::{View, ViewKind};
    use gpui::{Keystroke, Modifiers, VisualTestContext, WindowHandle};
    use serde_json::{Value, json};

    const CHAIN_BEGAN: &str = "2026-12-05T10:00:00Z";
    const CHAIN_KEY: &str = "10@2026-12-05T10:00:00Z";
    const OTHER_KEY: &str = "12@2026-12-05T12:00:00Z";

    fn response_record(
        id: u64,
        conversation_id: u64,
        created_at: &str,
        question: &str,
        answer: &str,
        superseded_by: Option<u64>,
    ) -> Value {
        json!({
            "id": id,
            "author_id": "b".repeat(32),
            "author_name": "worker",
            "agent_name": "worker",
            "created_at": created_at,
            "conversation_id": conversation_id.to_string(),
            "superseded_by": superseded_by,
            "response": {
                "question": question,
                "answer": answer,
                "action": "Done"
            }
        })
    }

    #[test]
    fn search_reads_a_reused_response_number_as_the_new_answer() {
        let answer = |created_at: &str, question: &str| ReportItem {
            id: 7,
            author: "worker".into(),
            author_id: None,
            registered: true,
            created_at: created_at.into(),
            conversation_id: None,
            content: ReportContent::Response {
                question: question.into(),
                answer: "Done.".into(),
                action: String::new(),
                superseded_by: None,
                blocks: Vec::new(),
                part_of: None,
                began: None,
            },
        };
        let state = State::default();
        assert!(found(
            &state,
            &answer("2026-12-05T10:00:00Z", "Old question"),
            "old"
        ));

        // The service numbered again: 7 is now another answer.
        let reused = answer("2026-12-09T10:00:00Z", "New question");
        assert!(found(&state, &reused, "new"));
        assert!(!found(&state, &reused, "old"));
    }

    #[gpui::test]
    fn unread_counts_each_response_once_and_not_opened_or_archived(cx: &mut gpui::TestAppContext) {
        let answer = |id: u64, first: u64, began: &str, superseded_by: Option<u64>| ReportItem {
            id,
            author: "worker".into(),
            author_id: None,
            registered: true,
            created_at: format!("2026-12-05T1{id}:00:00Z"),
            conversation_id: Some(first.to_string()),
            content: ReportContent::Response {
                question: "Question".into(),
                answer: "Done.".into(),
                action: String::new(),
                superseded_by,
                blocks: Vec::new(),
                part_of: None,
                began: Some(began.into()),
            },
        };
        // Newest first: one chain of three answers, the oldest corrected,
        // and two chains of one answer each.
        let page = ReportPage {
            items: vec![
                answer(14, 14, "2026-12-05T14:00:00Z", None),
                answer(13, 13, "2026-12-05T13:00:00Z", None),
                answer(12, 10, CHAIN_BEGAN, None),
                answer(11, 10, CHAIN_BEGAN, None),
                answer(10, 10, CHAIN_BEGAN, Some(11)),
            ],
            next: None,
            agents: Vec::new(),
        };
        let origin = agent_interface_roster::profiles::Identity {
            profile_id: "unread-count".into(),
            installation_id: "install".into(),
            lifecycle_id: "life".into(),
        };
        let key = seen::origin_key(&origin);
        assert_eq!(unread(key.clone(), &page), 3);

        cx.update(|cx| {
            seen::mark(&page.items[0], &origin, cx);
            archive::set(&origin, Kind::Response, "13@2026-12-05T13:00:00Z", true, cx);
        });
        assert_eq!(unread(key, &page), 1);
    }

    fn initial_responses_page() -> Value {
        json!({
            "items": [
                response_record(
                    12,
                    12,
                    "2026-12-05T12:00:00Z",
                    "Should we ship the release checklist?",
                    "Yes, the installer checksums verified cleanly.",
                    None,
                ),
                response_record(
                    11,
                    10,
                    "2026-12-05T11:00:00Z",
                    "How did the benchmark run go?",
                    "Updated answer: latency settled at 4ms after warm-up.",
                    None,
                ),
                response_record(
                    10,
                    10,
                    CHAIN_BEGAN,
                    "How did the benchmark run go?",
                    "Initial answer before warm-up.",
                    Some(11),
                )
            ],
            "has_more": false
        })
    }

    struct InboxHarness {
        core: FakeCore,
        agents: LiveAgents,
        window: WindowHandle<ViewPane>,
        visual: VisualTestContext,
    }

    impl InboxHarness {
        fn open(cx: &mut gpui::TestAppContext, label: &str) -> Self {
            let page = initial_responses_page();
            let head = json!({ "items": [page["items"][0].clone()], "has_more": true });
            let core = FakeCore::start(label);
            core.route("GET", "/api/responses?limit=50", FakeReply::ok(&page));
            core.route("GET", "/api/responses?limit=1", FakeReply::ok(&head));
            core.route(
                "GET",
                "/api/agents",
                FakeReply::ok(json!({ "items": [{ "name": "worker", "runtime": "codex" }] })),
            );
            core.route("GET", "/api/swarms", FakeReply::ok(json!({ "items": [] })));

            cx.executor().allow_parking();
            let connection = core.connection();
            let agents = cx
                .update(|cx| start_bound(connection.clone(), cx))
                .expect("start bound live agents");
            let pane_agents = agents.clone();
            let (window, mut visual) = open_window(cx, |window, cx| {
                let mut pane = ViewPane::new_bound(
                    View::of(ViewKind::Reports),
                    connection,
                    pane_agents,
                    test_folders(),
                    window,
                    cx,
                );
                pane.make_quick(cx);
                pane
            });

            let cursor = core.request_cursor();
            window
                .update(&mut visual, |pane, window, cx| {
                    pane.open_section(Section::Responses, window, cx);
                    pane.set_visible(true, false, cx);
                })
                .unwrap();

            drive_until_request(
                &core,
                &mut visual,
                cursor,
                "GET",
                "/api/responses?limit=50",
                TEST_TIMEOUT,
            );
            wait_until(
                &mut visual,
                window,
                TEST_TIMEOUT,
                |pane, _| matches!(&pane.data, Some(Data::Reports(page)) if page.items.len() == 3),
            );
            draw_window(&mut visual);

            Self {
                core,
                agents,
                window,
                visual,
            }
        }

        fn select_key(&mut self, key: &str) {
            self.window
                .update(&mut self.visual, |pane, _, cx| {
                    select(pane, Some(key.to_owned()), cx);
                })
                .unwrap();
            draw_window(&mut self.visual);
        }

        fn visible_order(&self) -> Vec<String> {
            self.window
                .read_with(&self.visual, |pane, _| {
                    place(pane).expect("inbox place").order
                })
                .unwrap()
        }

        fn finish(mut self) {
            self.window
                .update(&mut self.visual, |pane, _, cx| {
                    pane.set_visible(false, true, cx);
                })
                .unwrap();
            close_window(&mut self.visual, self.window);
            drop(self.agents);
            self.visual.run_until_parked();
            drop(self.core);
        }
    }

    #[gpui::test]
    fn opening_unread_response_keeps_it_on_unread_until_reenter(cx: &mut gpui::TestAppContext) {
        let mut h = InboxHarness::open(cx, "inbox-unread");

        // Correction chain collapses #10 and #11 into one newest row under CHAIN_KEY.
        assert_eq!(h.visible_order(), vec![OTHER_KEY, CHAIN_KEY]);

        h.select_key(CHAIN_KEY);
        h.window
            .read_with(&h.visual, |pane, _| {
                assert_eq!(pane.reports.inbox.selected.as_deref(), Some(CHAIN_KEY));
                assert!(pane.reports.inbox.visit.contains(CHAIN_KEY));
                let origin = origin(pane).expect("origin");
                let opened = pane.reports.inbox.opened.as_ref().expect("opened item");
                assert!(seen::lookup(&origin, |s| s.item(opened).0));
            })
            .unwrap();
        // Still listed in Unread during the current visit.
        assert_eq!(h.visible_order(), vec![OTHER_KEY, CHAIN_KEY]);

        // Re-entering Responses drops read items from Unread while keeping them in All.
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.reports.inbox.enter();
                cx.notify();
            })
            .unwrap();
        draw_window(&mut h.visual);
        assert_eq!(h.visible_order(), vec![OTHER_KEY]);

        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.reports.inbox.tab = Tab::All;
                cx.notify();
            })
            .unwrap();
        draw_window(&mut h.visual);
        assert_eq!(h.visible_order(), vec![OTHER_KEY, CHAIN_KEY]);

        h.finish();
    }

    #[gpui::test]
    fn archived_tab_separates_archived_responses_from_all(cx: &mut gpui::TestAppContext) {
        let mut h = InboxHarness::open(cx, "inbox-tabs");

        h.select_key(OTHER_KEY);
        let e_key = Keystroke::parse("e").unwrap();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&e_key, window, cx));
            })
            .unwrap();
        draw_window(&mut h.visual);

        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.reports.inbox.tab = Tab::All;
                pane.reports.inbox.close();
                cx.notify();
            })
            .unwrap();
        draw_window(&mut h.visual);
        assert_eq!(h.visible_order(), vec![CHAIN_KEY]);

        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.reports.inbox.tab = Tab::Archived;
                pane.reports.inbox.close();
                cx.notify();
            })
            .unwrap();
        draw_window(&mut h.visual);
        assert_eq!(h.visible_order(), vec![OTHER_KEY]);

        h.finish();
    }

    #[gpui::test]
    fn searching_inbox_filters_by_question_or_answer_closing_unmatched_open(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut h = InboxHarness::open(cx, "inbox-search");
        h.select_key(CHAIN_KEY);

        // Search by OTHER_KEY's answer text: closes CHAIN_KEY and leaves only OTHER_KEY.
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.find
                    .as_ref()
                    .expect("find field")
                    .update(cx, |field, cx| field.set_value("checksums", cx));
            })
            .unwrap();
        draw_window(&mut h.visual);

        assert_eq!(h.visible_order(), vec![OTHER_KEY]);
        h.window
            .read_with(&h.visual, |pane, _| {
                assert!(pane.reports.inbox.selected.is_none());
            })
            .unwrap();

        // Search by CHAIN_KEY's question text: lists only CHAIN_KEY.
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.find
                    .as_ref()
                    .expect("find field")
                    .update(cx, |field, cx| field.set_value("benchmark", cx));
            })
            .unwrap();
        draw_window(&mut h.visual);
        assert_eq!(h.visible_order(), vec![CHAIN_KEY]);

        h.finish();
    }

    #[gpui::test]
    fn pinning_a_response_survives_a_newer_correction_on_the_same_chain(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut h = InboxHarness::open(cx, "inbox-pin-chain");
        h.select_key(CHAIN_KEY);

        let p_key = Keystroke::parse("p").unwrap();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&p_key, window, cx));
            })
            .unwrap();
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, _| {
                assert_eq!(marks(pane, CHAIN_KEY), (true, false));
            })
            .unwrap();

        // Serve a newer correction #13 on the same chain #10 and refetch.
        let correction_13 = response_record(
            13,
            10,
            "2026-12-05T13:00:00Z",
            "How did the benchmark run go?",
            "Second correction: p99 settled at 3ms.",
            None,
        );
        let updated_page = json!({
            "items": [
                correction_13.clone(),
                response_record(
                    12,
                    12,
                    "2026-12-05T12:00:00Z",
                    "Should we ship the release checklist?",
                    "Yes, the installer checksums verified cleanly.",
                    None,
                ),
                response_record(
                    11,
                    10,
                    "2026-12-05T11:00:00Z",
                    "How did the benchmark run go?",
                    "Updated answer: latency settled at 4ms after warm-up.",
                    Some(13),
                ),
                response_record(
                    10,
                    10,
                    CHAIN_BEGAN,
                    "How did the benchmark run go?",
                    "Initial answer before warm-up.",
                    Some(11),
                )
            ],
            "has_more": false
        });
        h.core.route(
            "GET",
            "/api/responses?limit=1",
            FakeReply::ok(json!({ "items": [correction_13], "has_more": true })),
        );
        h.core.route(
            "GET",
            "/api/responses?limit=50",
            FakeReply::ok(&updated_page),
        );

        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.refetch(false, cx);
            })
            .unwrap();
        drive_until_request(
            &h.core,
            &mut h.visual,
            cursor,
            "GET",
            "/api/responses?limit=50",
            TEST_TIMEOUT,
        );
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            pane.reports
                .inbox
                .opened
                .as_ref()
                .is_some_and(|item| item.id == 13)
        });
        draw_window(&mut h.visual);

        // Pin survived onto #13 and moved the pinned chain above OTHER_KEY.
        assert_eq!(h.visible_order(), vec![CHAIN_KEY, OTHER_KEY]);
        h.window
            .read_with(&h.visual, |pane, _| {
                assert_eq!(marks(pane, CHAIN_KEY), (true, false));
            })
            .unwrap();

        h.finish();
    }

    #[gpui::test]
    fn a_feed_stays_without_an_error_while_the_home_moves(cx: &mut gpui::TestAppContext) {
        let mut h = InboxHarness::open(cx, "inbox-home-moves");
        let read = |h: &mut InboxHarness, failed: bool| {
            h.window
                .update(&mut h.visual, |pane, _, cx| pane.refetch(false, cx))
                .unwrap();
            wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
                pane.error.is_some() == failed
            });
            h.window
                .read_with(&h.visual, |pane, _| {
                    assert!(
                        matches!(&pane.data, Some(Data::Reports(page)) if page.items.len() == 3)
                    );
                })
                .unwrap();
        };
        for path in ["/api/responses?limit=50", "/api/responses?limit=1"] {
            h.core.route("GET", path, FakeReply::raw(500, ""));
        }
        read(&mut h, true);
        // What failed before the home went away is not said beside the line.
        h.core.set_away(true);
        read(&mut h, false);
        h.finish();
    }

    #[gpui::test]
    fn archiving_a_response_offers_undo_that_restores_it(cx: &mut gpui::TestAppContext) {
        let mut h = InboxHarness::open(cx, "inbox-undo");
        h.select_key(CHAIN_KEY);

        let e_key = Keystroke::parse("e").unwrap();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&e_key, window, cx));
            })
            .unwrap();
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, _| {
                assert_eq!(marks(pane, CHAIN_KEY), (false, true));
                assert_eq!(pane.reports.inbox.selected.as_deref(), Some(OTHER_KEY));
                assert!(pane.reports.inbox.undo.is_some());
            })
            .unwrap();

        let undo_key = Keystroke {
            modifiers: Modifiers::secondary_key(),
            key: "z".into(),
            ..Default::default()
        };
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&undo_key, window, cx));
            })
            .unwrap();
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, _| {
                assert_eq!(marks(pane, CHAIN_KEY), (false, false));
                assert_eq!(pane.reports.inbox.selected.as_deref(), Some(CHAIN_KEY));
                assert!(pane.reports.inbox.undo.is_none());
            })
            .unwrap();

        h.finish();
    }

    #[gpui::test]
    fn leaving_responses_page_clears_pending_archive_undo(cx: &mut gpui::TestAppContext) {
        let mut h = InboxHarness::open(cx, "inbox-leave-undo");
        h.select_key(CHAIN_KEY);

        let e_key = Keystroke::parse("e").unwrap();
        let undo_key = Keystroke {
            modifiers: Modifiers::secondary_key(),
            key: "z".into(),
            ..Default::default()
        };
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                // Standing on an older page, returning to the newest Responses page
                // invokes ViewPane::select_records -> inbox.leave_page().
                pane.reports.query =
                    agent_interface_roster::views::ReportQuery::Responses(Some(99));
                assert!(pane.key(&e_key, window, cx));
                assert!(pane.reports.inbox.undo.is_some());
                pane.open_section(Section::Responses, window, cx);
                assert!(pane.reports.inbox.undo.is_none());
                assert!(!pane.key(&undo_key, window, cx));
            })
            .unwrap();
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, _| {
                assert_eq!(marks(pane, CHAIN_KEY), (false, true));
            })
            .unwrap();

        h.finish();
    }

    #[gpui::test]
    fn opening_response_link_in_quick_responses_opens_linked_response(
        cx: &mut gpui::TestAppContext,
    ) {
        use agent_interface_roster::views::decisions::{Link, Target};
        let mut h = InboxHarness::open(cx, "inbox-response-link");
        h.core.route(
            "GET",
            "/api/responses/404",
            FakeReply::ok(response_record(
                404,
                404,
                "2026-12-10T12:00:00Z",
                "Did the build pass?",
                "All checks passed.",
                None,
            )),
        );
        let cursor = h.core.request_cursor();
        let link = Link {
            title: "Did the build pass?".into(),
            target: Target::Response {
                conversation_id: 404,
            },
            state: Default::default(),
        };
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                pane.open_on(super::super::Opening::Link(link), window, cx);
            })
            .unwrap();
        drive_until_request(
            &h.core,
            &mut h.visual,
            cursor,
            "GET",
            "/api/responses/404",
            TEST_TIMEOUT,
        );
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            pane.reports
                .open
                .as_ref()
                .is_some_and(|item| item.id == 404)
        });
        h.window
            .read_with(&h.visual, |pane, _| {
                let origin = origin(pane).expect("origin");
                let opened = pane.reports.open.as_ref().expect("opened linked response");
                assert!(
                    seen::lookup(&origin, |s| s.item(opened).0),
                    "opening a linked response must mark it seen"
                );
            })
            .unwrap();
        h.finish();
    }
}
