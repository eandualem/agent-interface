//! Responses as an inbox: the answers to the person's questions in a list on
//! the left, the one chosen open beside it. Each response is its correction
//! chain, shown at its newest answer and kept by its first: pins and the
//! archive are this app's own and follow the chain, and a correction is read
//! again. Nothing leaves the list but by the person's hand.

use std::collections::HashSet;

use agent_interface_roster::views::{
    ReportContent, ReportItem, ReportPage,
    decisions::{Link, Target},
};
use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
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
    /// The open response's question shown whole.
    full: bool,
    /// Responses opened since the inbox was entered: Unread keeps them.
    visit: HashSet<String>,
    /// The find field over the list is shown.
    finding: bool,
    /// The response archived last and its question, while Undo is offered.
    undo: Option<(String, String)>,
    undo_serial: u64,
}

impl State {
    /// Entered again: Unread lists only what is unread now.
    pub(super) fn enter(&mut self) {
        self.visit.clear();
        self.undo = None;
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

/// A response chain's key: its first answer.
fn chain(item: &ReportItem) -> String {
    item.conversation_id
        .clone()
        .unwrap_or_else(|| item.id.to_string())
}

/// Each response once, at its newest answer, as the page has it.
fn entries<'a>(pane: &ViewPane, page: &'a ReportPage) -> Vec<Entry<'a>> {
    let origin = pane
        .connection
        .as_ref()
        .map(|connection| seen::origin_key(connection.identity()));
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
            .map(|(_, key, _)| pins.response(key))
            .collect()
    });
    let archived: Vec<bool> = archive::lookup(&origin, |archive| {
        newest
            .iter()
            .map(|(_, key, _)| archive.has(Kind::Response, key))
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

/// Whether `entry` matches the find text, in its question, answer or author.
fn found(entry: &Entry<'_>, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let ReportContent::Response { answer, .. } = &entry.item.content else {
        return false;
    };
    [entry.question, answer.as_str(), entry.item.author.as_str()]
        .iter()
        .any(|text| text.to_lowercase().contains(&query))
}

/// The groups the list shows, each with its label, in order.
fn groups<'e, 'a>(
    state: &State,
    entries: &'e [Entry<'a>],
    query: &str,
) -> Vec<(Option<&'static str>, Vec<&'e Entry<'a>>)> {
    let shown = entries.iter().filter(|entry| found(entry, query));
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

/// The keys the list shows, top to bottom.
fn order(state: &State, entries: &[Entry<'_>], query: &str) -> Vec<String> {
    groups(state, entries, query)
        .into_iter()
        .flat_map(|(_, group)| group.into_iter().map(|entry| entry.key.clone()))
        .collect()
}

/// Open the response `key` names in the reader, marking it read.
fn select(pane: &mut ViewPane, key: Option<String>, cx: &mut Context<ViewPane>) {
    let inbox = &mut pane.reports.inbox;
    inbox.full = false;
    inbox.selected = key.clone();
    if let (Some(key), Some(super::Data::Reports(page)), Some(connection)) =
        (key, &pane.data, &pane.connection)
    {
        pane.reports.inbox.visit.insert(key.clone());
        if let Some(item) = page.items.iter().find(|item| {
            matches!(
                item.content,
                ReportContent::Response {
                    superseded_by: None,
                    ..
                }
            ) && chain(item) == key
        }) {
            seen::mark(item, connection.identity(), cx);
        }
    }
    cx.notify();
}

/// The page the inbox shows, to act on.
fn page(pane: &ViewPane) -> Option<ReportPage> {
    match &pane.data {
        Some(super::Data::Reports(page)) => Some(page.clone()),
        _ => None,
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
fn archive_open(pane: &mut ViewPane, page: &ReportPage, cx: &mut Context<ViewPane>) {
    let Some(connection) = pane.connection.clone() else {
        return;
    };
    let entries = entries(pane, page);
    let query = pane.reports.list.query.clone();
    let state = &pane.reports.inbox;
    let Some(entry) = state
        .selected
        .as_deref()
        .and_then(|key| entries.iter().find(|entry| entry.key == key))
        .filter(|entry| !entry.archived)
    else {
        return;
    };
    let next = beside(&order(state, &entries, &query), &entry.key);
    let (key, question, pinned) = (entry.key.clone(), entry.question.to_owned(), entry.pinned);
    drop(entries);
    archive::set(connection.identity(), Kind::Response, &key, true, cx);
    if pinned {
        pins::toggle_response(connection.identity(), &key, cx);
    }
    select(pane, next, cx);
    let inbox = &mut pane.reports.inbox;
    inbox.undo = Some((key, question));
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
    let Some((key, _)) = pane.reports.inbox.undo.take() else {
        return false;
    };
    let Some(connection) = pane.connection.clone() else {
        return false;
    };
    archive::set(connection.identity(), Kind::Response, &key, false, cx);
    select(pane, Some(key), cx);
    true
}

/// Restore the open archived response, and open the next archived one.
fn restore_open(pane: &mut ViewPane, page: &ReportPage, cx: &mut Context<ViewPane>) {
    let Some(connection) = pane.connection.clone() else {
        return;
    };
    let entries = entries(pane, page);
    let query = pane.reports.list.query.clone();
    let state = &pane.reports.inbox;
    let Some(key) = state.selected.clone() else {
        return;
    };
    let next = beside(&order(state, &entries, &query), &key);
    drop(entries);
    archive::set(connection.identity(), Kind::Response, &key, false, cx);
    select(pane, next, cx);
}

/// Pin or unpin the open response.
fn pin_open(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    if let (Some(key), Some(connection)) = (&pane.reports.inbox.selected, &pane.connection) {
        pins::toggle_response(connection.identity(), key, cx);
        cx.notify();
    }
}

/// The inbox's keys: arrows move through the list, E archives, P pins or
/// unpins, Command-Z (Control-Z) brings back the last archived, `/` finds.
pub(super) fn key(
    pane: &mut ViewPane,
    page: &ReportPage,
    key: &gpui::Keystroke,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> bool {
    let command = if cfg!(target_os = "macos") {
        key.modifiers.platform
    } else {
        key.modifiers.control
    };
    if command && key.key == "z" && !key.modifiers.shift {
        return undo(pane, cx);
    }
    if key.modifiers.modified() {
        return false;
    }
    match key.key.as_str() {
        "up" | "down" => {
            let entries = entries(pane, page);
            let order = order(&pane.reports.inbox, &entries, &pane.reports.list.query);
            drop(entries);
            let at = pane
                .reports
                .inbox
                .selected
                .as_ref()
                .and_then(|key| order.iter().position(|k| k == key));
            let next = match (at, key.key.as_str()) {
                (None, "down") => order.first(),
                (None, _) => order.last(),
                (Some(at), "down") => order.get(at + 1),
                (Some(at), _) => at.checked_sub(1).and_then(|at| order.get(at)),
            };
            if let Some(next) = next.cloned() {
                select(pane, Some(next), cx);
            }
            true
        }
        "e" if pane.reports.inbox.tab != Tab::Archived => {
            archive_open(pane, page, cx);
            true
        }
        "p" if pane.reports.inbox.tab != Tab::Archived => {
            pin_open(pane, cx);
            true
        }
        "/" => {
            find(pane, window, cx);
            true
        }
        _ => false,
    }
}

/// Show the find field over the list and type in it.
fn find(pane: &mut ViewPane, window: &mut Window, cx: &mut Context<ViewPane>) {
    pane.reports.inbox.finding = true;
    if let Some(field) = &pane.find {
        let focus = field.read(cx).focus.clone();
        window.focus(&focus, cx);
    }
    cx.notify();
}

/// The inbox: the list beside the open response.
pub(super) fn body(
    pane: &ViewPane,
    page: &ReportPage,
    window: &Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let t = tokens();
    let entries = entries(pane, page);
    let open = pane
        .reports
        .inbox
        .selected
        .as_deref()
        .and_then(|key| entries.iter().find(|entry| entry.key == key));
    let split = div()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .child(list(pane, page, &entries, window, cx))
        .child(match open {
            Some(entry) => reader(pane, entry, cx).into_any_element(),
            None => empty_reader(pane, &entries).into_any_element(),
        });
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(super::reports::controls(pane, &page.agents, true, cx))
        .child(listing::over_bottom(split, undo_note(pane, &entries, cx)))
        .child(
            ui::view_footer(
                &[
                    ("↑↓", "move"),
                    ("E", "archive"),
                    ("P", "pin or unpin"),
                    ("⌘Z", "undo"),
                    ("esc", "sessions and all views"),
                ],
                "The list and the open response scroll separately",
            )
            .min_h(px(t.size.chip)),
        )
        .into_any_element()
}

/// The note offering Undo, while the response it names stays archived.
fn undo_note(
    pane: &ViewPane,
    entries: &[Entry<'_>],
    cx: &mut Context<ViewPane>,
) -> Option<gpui::Stateful<Div>> {
    let (key, question) = pane.reports.inbox.undo.clone()?;
    entries
        .iter()
        .any(|entry| entry.key == key && entry.archived)
        .then(|| {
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

/// The list: its tabs and find, then its groups, each response a row.
fn list(
    pane: &ViewPane,
    page: &ReportPage,
    entries: &[Entry<'_>],
    window: &Window,
    cx: &mut Context<ViewPane>,
) -> gpui::Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let state = &pane.reports.inbox;
    let unread = entries
        .iter()
        .filter(|entry| entry.unread && !entry.archived)
        .count();
    let tab = |id: &'static str, label: &'static str, which: Tab, count: Option<usize>| {
        ui::segment(id, label, state.tab == which)
            .gap(px(t.space.s6))
            .children(
                count
                    .filter(|count| *count > 0)
                    .map(|count| div().text_color(c.accent_text).child(count.to_string())),
            )
            .on_click(cx.listener(move |pane, _, _, cx| {
                pane.reports.inbox.tab = which;
                cx.notify();
            }))
    };
    let mut head = div()
        .flex()
        .items_center()
        .gap(px(t.space.s8))
        .child(
            ui::segments()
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
    head = div().flex().flex_col().gap(px(t.space.s8)).child(head);
    if (state.finding || !pane.reports.list.query.is_empty())
        && let Some(field) = &pane.find
    {
        let focused = field.read(cx).focus.is_focused(window);
        head = head.child(listing::search(
            field,
            "Find a response",
            focused,
            &pane.reports.reveal,
            cx,
        ));
    }
    let mut rows = div().flex().flex_col().gap(px(t.space.s2));
    let groups = groups(state, entries, &pane.reports.list.query);
    let count: usize = groups.iter().map(|(_, group)| group.len()).sum();
    for (label, group) in groups {
        if let Some(label) = label
            && !group.is_empty()
        {
            rows = rows.child(
                ui::reader_label(label)
                    .px(px(t.space.s8))
                    .pt(px(t.space.s10))
                    .pb(px(t.space.s4)),
            );
        }
        for entry in group {
            rows = rows.child(row(pane, entry, cx));
        }
    }
    let note = match state.tab {
        Tab::Unread => {
            let read = entries
                .iter()
                .filter(|entry| !entry.unread && !entry.archived && !entry.pinned)
                .count();
            format!(
                "Unread and pinned only. {read} read {} under All; nothing is ever removed.",
                if read == 1 {
                    "response is"
                } else {
                    "responses are"
                }
            )
        }
        Tab::All => "Every response that is not archived, newest first.".to_owned(),
        Tab::Archived if count == 0 => "Nothing is archived.".to_owned(),
        Tab::Archived => "Archived responses stay here until you restore them.".to_owned(),
    };
    rows = rows.child(ui::group_note(note));
    if let Some(next) = page.next.clone() {
        rows = rows.child(div().flex().justify_center().pt(px(t.space.s8)).child(
            ui::chip("responses-older", "Older responses", false).on_click(cx.listener(
                move |pane, _, _, cx| {
                    pane.reports.previous.push(pane.reports.query.clone());
                    pane.reports.query = next.clone();
                    pane.refetch(true, cx);
                },
            )),
        ));
    }
    if !pane.reports.previous.is_empty() {
        rows = rows.child(div().flex().justify_center().pt(px(t.space.s8)).child(
            ui::chip("responses-newer", "Newer responses", false).on_click(cx.listener(
                |pane, _, _, cx| {
                    if let Some(query) = pane.reports.previous.pop() {
                        pane.reports.query = query;
                        pane.refetch(true, cx);
                    }
                },
            )),
        ));
    }
    div()
        .id("responses-list")
        .w(px(t.size.inbox_list))
        .flex_shrink_0()
        .h_full()
        .flex()
        .flex_col()
        .gap(px(t.space.s8))
        .p(px(t.space.s12))
        .border_r(px(t.size.hairline))
        .border_color(c.line)
        .overflow_y_scroll()
        .child(head)
        .child(rows)
}

/// One response in the list: a dot while unread, its question, who answered
/// and when.
fn row(pane: &ViewPane, entry: &Entry<'_>, cx: &mut Context<ViewPane>) -> gpui::Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let selected = pane.reports.inbox.selected.as_deref() == Some(entry.key.as_str());
    let mut meta = format!(
        "{} · {}",
        entry.item.author,
        super::reports::when(&entry.item.created_at)
    );
    if selected {
        meta.push_str(" · reading now");
    }
    let key = entry.key.clone();
    ui::text(
        div()
            .id(SharedString::from(format!("response-{}", entry.key)))
            .w_full()
            .flex()
            .gap(px(t.space.s8))
            .px(px(t.space.s8))
            .py(px(t.space.s8))
            .rounded(px(t.radius.row))
            .cursor_pointer()
            .when(selected, |el| el.bg(c.selected))
            .when(!selected, |el| el.hover(|el| el.bg(colors().selected))),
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
                    .when(entry.unread, |el| el.bg(c.accent)),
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
                div()
                    .text_color(if entry.unread { c.text } else { c.text_2 })
                    .when(entry.unread, |el| {
                        el.font_weight(t.text.row_selected.weight())
                    })
                    .line_clamp(2)
                    .child(line(entry.question)),
            )
            .child(ui::text(div().text_color(c.muted), &t.text.meta).child(meta)),
    )
    .on_click(cx.listener(move |pane, _, _, cx| {
        select(pane, Some(key.clone()), cx);
    }))
}

/// The reader with nothing open.
fn empty_reader(pane: &ViewPane, entries: &[Entry<'_>]) -> Div {
    let c = colors();
    let state = &pane.reports.inbox;
    let caught_up =
        state.tab == Tab::Unread && !entries.iter().any(|entry| entry.unread && !entry.archived);
    let (title, body) = if caught_up {
        (
            "You are caught up",
            "New answers appear here the moment an agent finishes one.",
        )
    } else {
        ("Nothing is open", "Pick a response on the left to read it.")
    };
    div().flex_1().min_w_0().h_full().child(ui::empty_state(
        ui::empty_tile(
            if caught_up {
                "check-check"
            } else {
                "message-square"
            },
            c.panel,
            c.muted,
        ),
        title,
        body,
    ))
}

/// The open response: who answered, the question, the answer, the plan it
/// belongs to and what follows.
fn reader(pane: &ViewPane, entry: &Entry<'_>, cx: &mut Context<ViewPane>) -> gpui::Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let ReportContent::Response {
        question,
        answer,
        action,
        blocks,
        part_of,
        ..
    } = &entry.item.content
    else {
        return div().id("response-reader");
    };
    let look = |style, line_height| markdown::Look {
        style,
        color: c.text,
        line_height,
        gap: t.space.s8,
        compact: false,
        quiet_head: true,
    };
    let body = look(&t.text.doc_body, 1.6);
    let mut meta = div()
        .flex()
        .items_center()
        .gap(px(t.space.s8))
        .child(
            ui::text(div().text_color(c.muted), &t.text.meta).child(format!(
                "Answered by {} · {}",
                entry.item.author,
                super::reports::when(&entry.item.created_at)
            )),
        )
        .child(div().flex_1());
    if entry.archived {
        meta = meta
            .child(ui::text(div().text_color(c.muted), &t.text.meta).child("Archived"))
            .child(
                ui::button("response-restore", "Restore", ui::Button::Secondary).on_click(
                    cx.listener(|pane, _, _, cx| {
                        if let Some(page) = self::page(pane) {
                            restore_open(pane, &page, cx);
                        }
                    }),
                ),
            );
    } else {
        let pin = if entry.pinned {
            ui::icon_button("response-pin", "pin")
                .child(div())
                .text_color(c.accent_text)
                .bg(c.accent_soft)
        } else {
            ui::icon_button("response-pin", "pin")
        };
        meta = meta
            .child(pin.on_click(cx.listener(|pane, _, _, cx| pin_open(pane, cx))))
            .child(
                ui::icon_button("response-archive", "archive").on_click(cx.listener(
                    |pane, _, _, cx| {
                        if let Some(page) = self::page(pane) {
                            archive_open(pane, &page, cx);
                        }
                    },
                )),
            );
    }
    // A long question is clamped to three lines until asked for whole.
    let long = question.chars().count() > 240;
    let full = pane.reports.inbox.full;
    let mut asked = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(t.space.s6))
        .px(px(t.space.s14))
        .py(px(t.space.s12))
        .rounded(px(t.radius.popover))
        .bg(c.field)
        .child(ui::reader_label("YOU ASKED"))
        .child(
            ui::text(div().text_color(c.text), &t.text.quote)
                .when(long && !full, |el| el.line_clamp(3))
                .child(question.clone()),
        );
    if long {
        asked = asked.child(
            ui::text(
                div()
                    .id("response-question-whole")
                    .cursor_pointer()
                    .text_color(c.accent_text),
                &t.text.meta,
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
        .child(asked);
    if blocks.is_empty() {
        // A service older than blocks: the answer's own Markdown.
        column = column.child(markdown::render_in(
            &markdown::authored(answer),
            &body,
            pane,
            cx,
        ));
    } else {
        let (lead, rest) = markdown::text_blocks(blocks);
        if let Some(lead) = lead {
            let style = TextStyle {
                size: t.size.inbox_lead,
                weight: t.text.doc_body.weight,
            };
            column = column.child(
                ui::text(
                    div().text_color(c.text).line_height(gpui::relative(1.55)),
                    &style,
                )
                .child(lead),
            );
        }
        column = column.child(markdown::render_in(&rest, &body, pane, cx));
    }
    if let Some(author) = part_of.as_ref().and_then(plan_of) {
        let title = part_of
            .as_ref()
            .map_or_else(String::new, |link| link.title.clone());
        column = column.child(
            ui::text(
                div()
                    .id("response-part-of")
                    .cursor_pointer()
                    .text_color(c.info)
                    .hover(|el| el.underline()),
                &t.text.meta,
            )
            .child(format!("Part of {title}"))
            .on_click(cx.listener(move |pane, _, _, cx| pane.show_plan_of(author.clone(), cx))),
        );
    }
    if !action.trim().is_empty() {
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
    div()
        .id("response-reader")
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_y_scroll()
        .flex()
        .justify_center()
        .items_start()
        .pt(px(t.space.s14))
        .pr(px(t.space.s16))
        .pb(px(t.space.s28))
        .pl(px(t.space.s28))
        .child(column)
}

/// Whose plan a link names, when it names a plan item.
fn plan_of(link: &Link) -> Option<String> {
    match &link.target {
        Target::PlanNode { author_id, .. } => Some(author_id.clone()),
        _ => None,
    }
}

/// Text without line breaks, on one line.
fn line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(id: u64, chain: u64, superseded_by: Option<u64>) -> ReportItem {
        ReportItem {
            id,
            author: "builder".into(),
            author_id: Some("id-builder".into()),
            registered: true,
            created_at: "2026-12-01T10:00:00Z".into(),
            conversation_id: Some(chain.to_string()),
            content: ReportContent::Response {
                question: format!("Question {chain}"),
                answer: "An answer.".into(),
                action: String::new(),
                superseded_by,
                blocks: Vec::new(),
                part_of: None,
            },
        }
    }

    fn entry<'a>(item: &'a ReportItem, unread: bool, pinned: bool, archived: bool) -> Entry<'a> {
        Entry {
            key: chain(item),
            item,
            question: "Question",
            unread,
            pinned,
            archived,
        }
    }

    #[test]
    fn unread_keeps_pins_and_what_was_opened() {
        let items: Vec<_> = (1..=5).map(|n| response(n, n, None)).collect();
        let entries = vec![
            entry(&items[0], true, false, false),
            entry(&items[1], false, true, false),
            entry(&items[2], false, false, false),
            entry(&items[3], true, false, true),
            entry(&items[4], false, false, false),
        ];
        let mut state = State::default();
        state.visit.insert("5".into());
        assert_eq!(order(&state, &entries, ""), ["2", "1", "5"]);
        let groups = groups(&state, &entries, "");
        assert_eq!(groups[0].0, Some("PINNED"));
        assert_eq!(groups[1].0, Some("UNREAD"));
        state.tab = Tab::All;
        assert_eq!(order(&state, &entries, ""), ["2", "1", "3", "5"]);
        state.tab = Tab::Archived;
        assert_eq!(order(&state, &entries, ""), ["4"]);
    }

    #[test]
    fn without_pins_no_group_is_labelled() {
        let items: Vec<_> = (1..=2).map(|n| response(n, n, None)).collect();
        let entries = vec![
            entry(&items[0], true, false, false),
            entry(&items[1], true, false, false),
        ];
        let groups = groups(&State::default(), &entries, "");
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, None);
    }

    #[test]
    fn archiving_opens_the_next_or_else_the_one_before() {
        let order = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
        assert_eq!(beside(&order, "a").as_deref(), Some("b"));
        assert_eq!(beside(&order, "c").as_deref(), Some("b"));
        assert_eq!(beside(&["a".to_owned()], "a"), None);
    }

    #[test]
    fn a_corrected_response_is_its_chain_once() {
        // The newest answer first, as the feed gives them.
        let items = [response(9, 3, None), response(3, 3, Some(9))];
        let newest: Vec<_> = items
            .iter()
            .filter(|item| {
                matches!(
                    item.content,
                    ReportContent::Response {
                        superseded_by: None,
                        ..
                    }
                )
            })
            .map(chain)
            .collect();
        assert_eq!(newest, ["3"]);
    }
}
