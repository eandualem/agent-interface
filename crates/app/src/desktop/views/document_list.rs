//! The Documents list: pinned documents as cards with room for a picture of
//! the page, every other document in one table the person searches,
//! filters, sorts and archives from. Archiving is at once, with Undo.

use agent_interface_roster::views::{DocumentMetadata, ReportContent, ReportItem, ReportPage};
use gpui::{AnyElement, Context, Div, SharedString, Window, div, prelude::*, px};

use super::{
    ViewPane,
    archive::{self, Kind},
    listing::{self, Column, Entry, Part},
    pictures, pins, seen, views,
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// One document as the list shows it.
struct Document<'a> {
    item: &'a ReportItem,
    metadata: &'a DocumentMetadata,
    /// Some revision of it was opened before, but not this one.
    known: bool,
    /// The picture kept of its page, when it is pinned.
    picture: Option<pictures::Shot>,
    entry: Entry,
}

/// The documents of `page`, and the pinned ones it does not carry, with
/// what this person pinned, archived and opened.
fn documents<'a>(
    pane: &ViewPane,
    page: &'a ReportPage,
    unlisted: &'a [ReportItem],
) -> Vec<Document<'a>> {
    let items: Vec<(&ReportItem, &DocumentMetadata)> = page
        .items
        .iter()
        .chain(unlisted)
        .filter_map(|item| match &item.content {
            ReportContent::Document(metadata) => Some((item, metadata)),
            _ => None,
        })
        .collect();
    let Some(connection) = &pane.connection else {
        return Vec::new();
    };
    let origin = seen::origin_key(connection.identity());
    let flags: Vec<(bool, bool)> = pins::lookup(&origin, |pins| {
        archive::lookup(&origin, |archived| {
            items
                .iter()
                .map(|(_, metadata)| {
                    (
                        pins.document(&metadata.document_id),
                        archived.has(Kind::Document, &metadata.document_id),
                    )
                })
                .collect()
        })
    });
    let opened: Vec<(bool, bool)> = seen::lookup(&origin, |seen| {
        items.iter().map(|(item, _)| seen.item(item)).collect()
    });
    let shots: Vec<Option<pictures::Shot>> = pictures::lookup(&origin, |pictures| {
        items
            .iter()
            .zip(&flags)
            .map(|((_, metadata), (pinned, _))| pinned.then(|| pictures.of(metadata)).flatten())
            .collect()
    });
    items
        .into_iter()
        .zip(flags)
        .zip(opened)
        .zip(shots)
        .map(
            |((((item, metadata), (pinned, archived)), (seen, known)), picture)| Document {
                item,
                metadata,
                known,
                picture,
                entry: Entry {
                    key: metadata.document_id.clone(),
                    title: metadata.title.clone(),
                    who: metadata.author().to_owned(),
                    author: metadata.author_id.clone(),
                    at: agent_interface_roster::views::epoch_seconds(&metadata.created_at)
                        .filter(|at| at.is_finite())
                        .unwrap_or(0.0),
                    tag: (!seen).then_some(if known { "updated" } else { "new" }),
                    pinned,
                    archived,
                    rows: None,
                    about: String::new(),
                    line: listing::one_line(metadata.summary.as_deref()),
                },
            },
        )
        .collect()
}

/// The pinned documents the list read does not carry, as last read.
fn unlisted(pane: &ViewPane, page: &ReportPage) -> Vec<ReportItem> {
    let listed: std::collections::HashSet<&str> = page
        .items
        .iter()
        .filter_map(|item| match &item.content {
            ReportContent::Document(metadata) => Some(metadata.document_id.as_str()),
            _ => None,
        })
        .collect();
    let Some(connection) = &pane.connection else {
        return Vec::new();
    };
    let origin = seen::origin_key(connection.identity());
    // Under More from, only that author's.
    let author = match &pane.reports.query {
        views::ReportQuery::Documents(_, author) => author.as_deref(),
        _ => None,
    };
    let mut unlisted: Vec<ReportItem> = pins::lookup(&origin, |pins| {
        pane.reports
            .pinned
            .iter()
            .filter(|metadata| pins.document(&metadata.document_id))
            .filter(|metadata| !listed.contains(metadata.document_id.as_str()))
            .filter(|metadata| author.is_none_or(|author| author == metadata.author_id))
            .map(|metadata| super::documents::item(metadata.clone()))
            .collect()
    });
    // Every other pinned document stays pinned on any page, as it was last
    // read: on an older page the newest ones are not in the read either.
    for metadata in pins::documents(connection.identity()) {
        let shown = unlisted.iter().any(|item| {
            matches!(&item.content, ReportContent::Document(m) if m.document_id == metadata.document_id)
        });
        if !shown
            && !listed.contains(metadata.document_id.as_str())
            && author.is_none_or(|author| author == metadata.author_id)
        {
            unlisted.push(super::documents::item(metadata));
        }
    }
    // An archived document older than the newest the list reads stays in
    // the archived view, as it was when archived, so it can be restored.
    for metadata in archive::kept_documents(&origin) {
        let shown = unlisted.iter().any(|item| {
            matches!(&item.content, ReportContent::Document(m) if m.document_id == metadata.document_id)
        });
        if !shown
            && !listed.contains(metadata.document_id.as_str())
            && author.is_none_or(|author| author == metadata.author_id)
        {
            unlisted.push(super::documents::item(metadata));
        }
    }
    unlisted
}

/// "published 4h ago", or "corrected 4h ago" for a correction.
fn changed(metadata: &DocumentMetadata, at: f64) -> String {
    let verb = if metadata.supersedes_id.is_some() {
        "corrected"
    } else {
        "published"
    };
    format!("{verb} {}", listing::age(at))
}

/// A row's quiet line: what this revision is.
fn version(metadata: &DocumentMetadata, at: f64) -> String {
    let age = listing::age(at);
    if metadata.supersedes_id.is_some() {
        format!("Corrected {age}. Replaces an earlier version.")
    } else {
        format!("Published {age}. Never corrected.")
    }
}

/// The Documents section: the bar, the list and its footer.
pub(super) fn body(
    pane: &ViewPane,
    page: &ReportPage,
    window: &Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let t = tokens();
    let unlisted = unlisted(pane, page);
    let documents = documents(pane, page, &unlisted);
    let entries: Vec<Entry> = documents.iter().map(|d| d.entry.clone()).collect();
    let filter = pane.reports.list.clone();
    let shown = listing::show(&entries, &filter);
    let mut column = div();
    if !shown.pinned.is_empty() {
        let cards = shown
            .pinned
            .iter()
            .map(|&i| {
                let focused = filter.cursor.as_deref() == Some(documents[i].entry.key.as_str());
                card(&documents[i], focused, &pane.reports.reveal, cx).into_any_element()
            })
            .collect();
        column = column
            .child(listing::label(
                "Pinned",
                "kept at the top until you unpin them",
            ))
            .child(listing::grid(&pane.reports.width, cards));
    }
    let (name, note) = if filter.archived {
        (
            "Archived by you",
            "nothing was removed; restore any of them".to_owned(),
        )
    } else if shown.filtered {
        (
            "All documents",
            format!("{} of {} shown", shown.rows.len(), shown.total),
        )
    } else {
        (
            "All documents",
            format!(
                "{} {}, the latest version of each, newest first",
                shown.total,
                if shown.total == 1 {
                    "document"
                } else {
                    "documents"
                }
            ),
        )
    };
    let focused = pane
        .find
        .as_ref()
        .is_some_and(|field| field.read(cx).focus.is_focused(window));
    column = column
        .child(listing::label(name, note))
        .child(table(pane, &documents, &shown, &filter, focused, cx));
    // The note goes once the document is restored, here or elsewhere.
    let still = |id: &str| {
        documents
            .iter()
            .any(|d| d.entry.key == id && d.entry.archived)
    };
    let note = pane
        .reports
        .undo
        .clone()
        .filter(|(id, _)| still(id))
        .map(|(id, title)| {
            listing::archived_note(
                &title,
                div()
                    .id("document-undo")
                    .on_click(cx.listener(move |pane, _, _, cx| undo(pane, &id, cx))),
            )
        });
    // Up to 500 documents are read at once; older ones are a page further.
    let mut paging = div()
        .flex()
        .justify_center()
        .gap(px(t.space.s8))
        .pt(px(t.space.s14));
    if !pane.reports.previous.is_empty() {
        paging = paging.child(
            ui::chip("documents-newer", "Newer documents", false).on_click(cx.listener(
                |pane, _, _, cx| {
                    if let Some(query) = pane.reports.previous.pop() {
                        pane.reports.query = query;
                        pane.reports.list.cursor = None;
                        pane.reports.reveal.to_top();
                        pane.refetch(true, cx);
                    }
                },
            )),
        );
    }
    if let Some(next) = page.next.clone() {
        paging = paging.child(
            ui::chip("documents-older", "Older documents", false).on_click(cx.listener(
                move |pane, _, _, cx| {
                    pane.reports.previous.push(pane.reports.query.clone());
                    pane.reports.query = next.clone();
                    pane.reports.list.cursor = None;
                    pane.reports.reveal.to_top();
                    pane.refetch(true, cx);
                },
            )),
        );
    }
    column = column.child(paging);
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(super::reports::controls(pane, &page.agents, false, cx))
        .children(
            super::additions::note(pane, super::additions::Kind::Document).map(ui::column_strip),
        )
        .child(listing::over_bottom(
            listing::page("reports-rows", column, &pane.reports.reveal),
            note,
        ))
        .child(ui::column_footer(
            &[
                ("↵", "open"),
                ("P", "pin or unpin"),
                ("E", "archive"),
                (
                    if cfg!(target_os = "macos") {
                        "⌘Z"
                    } else {
                        "Ctrl-Z"
                    },
                    "undo",
                ),
                ("esc", "sessions and all views"),
            ],
            "Documents never archive themselves. Age changes nothing; only you move one.",
        ))
        .into_any_element()
}

/// How long Undo is offered after an archive.
const UNDO_FOR: std::time::Duration = std::time::Duration::from_secs(10);

/// Bring back the document archived last.
pub(super) fn undo(pane: &mut ViewPane, id: &str, cx: &mut Context<ViewPane>) {
    pane.reports.undo = None;
    if let Some(connection) = &pane.connection {
        archive::set(connection.identity(), Kind::Document, id, false, cx);
    }
    cx.notify();
}

fn table(
    pane: &ViewPane,
    documents: &[Document<'_>],
    shown: &listing::Shown,
    filter: &listing::Filter,
    focused: bool,
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    let mut toolbar = listing::toolbar();
    if let Some(field) = &pane.find {
        toolbar = toolbar.child(listing::search(
            field,
            "Find a document",
            focused,
            &pane.reports.reveal,
            cx,
        ));
    }
    // After More from, the list holds one author's documents; All agents
    // returns to everyone's.
    let author = match &pane.reports.query {
        views::ReportQuery::Documents(_, Some(author)) => Some(
            documents
                .iter()
                .find(|d| d.metadata.author_id == *author)
                .map_or_else(|| "this author".into(), |d| d.metadata.author().to_owned()),
        ),
        _ => None,
    };
    let mut chips = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(tokens().space.s6))
        .child(
            listing::filter_chip(
                "documents-all-agents",
                "All agents",
                shown.total,
                filter.agent.is_none() && author.is_none(),
            )
            .on_click(cx.listener(|pane, _, _, cx| {
                pane.reports.list.agent = None;
                if matches!(
                    pane.reports.query,
                    views::ReportQuery::Documents(_, Some(_))
                ) {
                    pane.reports.query = views::ReportQuery::Documents(None, None);
                    pane.reports.previous.clear();
                    pane.refetch(true, cx);
                }
                cx.notify();
            })),
        );
    if let Some(author) = &author {
        chips = chips.child(listing::filter_chip(
            "documents-author",
            format!("More from {author}"),
            shown.total,
            true,
        ));
    }
    // One author's documents need no agent chips.
    let (agents, folded) = shown.chips(filter);
    for (agent, count) in agents.into_iter().filter(|_| author.is_none()) {
        let pick = agent.clone();
        chips = chips.child(
            listing::filter_chip(
                SharedString::from(format!("documents-agent-chip-{}", agent.id)),
                agent.name.clone(),
                *count,
                filter.agent.as_ref() == Some(agent),
            )
            .on_click(cx.listener(move |pane, _, _, cx| {
                pane.reports.list.agent = Some(pick.clone());
                cx.notify();
            })),
        );
    }
    if author.is_none() && (folded > 0 || filter.every_agent) {
        chips = chips.child(
            listing::fold_chip("documents-more-agents", folded).on_click(cx.listener(
                |pane, _, _, cx| {
                    pane.reports.list.every_agent = !pane.reports.list.every_agent;
                    cx.notify();
                },
            )),
        );
    }
    chips = chips.child(
        listing::filter_chip(
            "documents-changed",
            "New or updated",
            shown.changed,
            filter.changed,
        )
        .on_click(cx.listener(|pane, _, _, cx| {
            pane.reports.list.changed = !pane.reports.list.changed;
            cx.notify();
        })),
    );
    toolbar = toolbar
        .child(chips)
        // Adding one is the list's own doing, so it sits with the list.
        .children(super::additions::button(
            pane,
            super::additions::Kind::Document,
            cx,
        ))
        .child(
            listing::archived_button("documents-archived", shown.archived, filter.archived)
                .on_click(cx.listener(|pane, _, _, cx| {
                    pane.reports.list.archived = !pane.reports.list.archived;
                    cx.notify();
                })),
        );
    let mut table = listing::table(&pane.reports.width, &cx.entity()).child(toolbar);
    let compact = pane.reports.width.compact();
    if shown.rows.is_empty() {
        let (title, line) = listing::empty_reason(
            shown,
            filter.archived,
            "document",
            "A document an agent publishes appears here.",
        );
        return table.child(listing::empty(title, line));
    }
    let mut header = listing::header_row();
    for (id, name, column, part) in [
        (
            "documents-sort-title",
            "DOCUMENT",
            Column::Title,
            Part::Name,
        ),
        ("documents-sort-who", "WRITTEN BY", Column::Who, Part::Who),
        ("documents-sort-at", "LAST CHANGED", Column::At, Part::When),
    ] {
        if compact && part == Part::Who {
            continue;
        }
        header = header.child(part.frame().child(
            listing::header(id, name, column, filter.sort).on_click(cx.listener(
                move |pane, _, _, cx| {
                    pane.reports.list.cycle(column);
                    cx.notify();
                },
            )),
        ));
    }
    table = table.child(header.child(Part::Actions.frame()));
    for &i in &shown.rows {
        let focused = filter.cursor.as_deref() == Some(documents[i].entry.key.as_str());
        let reveal = focused.then_some(&pane.reports.reveal);
        table = table.child(row(&documents[i], reveal, compact, cx));
    }
    table
}

fn row(
    document: &Document<'_>,
    reveal: Option<&listing::Reveal>,
    compact: bool,
    cx: &mut Context<ViewPane>,
) -> gpui::Stateful<gpui::Div> {
    let focused = reveal.is_some();
    let t = tokens();
    let entry = &document.entry;
    let group = SharedString::from(format!("document-row-{}", entry.key));
    let open = document.item.clone();
    let actions = if entry.archived {
        let id = entry.key.clone();
        Part::Actions.frame().child(
            listing::restore(SharedString::from(format!(
                "document-restore-{}",
                entry.key
            )))
            .on_click(cx.listener(move |pane, _, _, cx| {
                cx.stop_propagation();
                if let Some(connection) = &pane.connection {
                    archive::set(connection.identity(), Kind::Document, &id, false, cx);
                }
            })),
        )
    } else {
        Part::Actions.frame().child(listing::row_actions(
            group.clone(),
            focused,
            actions(document, "row", cx),
        ))
    };
    listing::row(group, focused)
        .children(reveal.map(listing::Reveal::mark))
        .child(
            Part::Name
                .frame()
                .items_center()
                .gap(px(t.space.s8))
                .child(listing::row_title(entry.title.clone()))
                .children(entry.tag.map(listing::tag))
                // What it is about, else how it was published.
                .child(listing::quiet(
                    entry
                        .line
                        .clone()
                        .unwrap_or_else(|| version(document.metadata, entry.at)),
                )),
        )
        .when(!compact, |row| {
            row.child(listing::who_cell(entry.who.clone()))
        })
        .child(listing::when_cell(entry.at))
        .child(actions)
        .on_click(
            cx.listener(move |pane, _, _, cx| super::reports::open_record(pane, open.clone(), cx)),
        )
}

/// Pin or unpin, and archive at once with Undo.
fn actions(
    document: &Document<'_>,
    place: &'static str,
    cx: &mut Context<ViewPane>,
) -> Vec<gpui::Stateful<gpui::Div>> {
    let entry = &document.entry;
    let id = entry.key.clone();
    let pin = document.metadata.clone();
    let archived = document.metadata.clone();
    vec![
        listing::pin_action("document", place, &id, entry.pinned).on_click(cx.listener(
            move |pane, _, _, cx| {
                cx.stop_propagation();
                if let Some(connection) = &pane.connection {
                    pins::toggle_document(connection.identity(), &pin, cx);
                }
            },
        )),
        listing::action(
            SharedString::from(format!("document-{place}-archive-{id}")),
            "archive",
            "Archive. You can restore it any time",
        )
        .on_click(cx.listener(move |pane, _, _, cx| {
            cx.stop_propagation();
            archive_now(pane, &archived, cx);
        })),
    ]
}

/// Archive a document at once, and offer to undo it.
fn archive_now(pane: &mut ViewPane, metadata: &DocumentMetadata, cx: &mut Context<ViewPane>) {
    if let Some(connection) = &pane.connection {
        archive::archive_document(connection.identity(), metadata, cx);
        pane.reports.undo = Some((metadata.document_id.clone(), metadata.title.clone()));
        pane.reports.undo_serial += 1;
        let serial = pane.reports.undo_serial;
        // Undo is offered for a while, then the note goes; a later archive
        // has its own while.
        cx.spawn(async move |pane, cx| {
            cx.background_executor().timer(UNDO_FOR).await;
            let _ = pane.update(cx, |pane, cx| {
                if pane.reports.undo_serial == serial && pane.reports.undo.is_some() {
                    pane.reports.undo = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}

/// What a card's cover says while it has no picture: the document was never
/// opened, or `opened` before pictures were kept or with none taken.
fn no_picture(opened: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let (title, line) = if opened {
        (
            "No picture of this page yet",
            "One is taken the next time you open it.",
        )
    } else {
        (
            "Not opened yet",
            "A picture of the page appears here once you have opened it.",
        )
    };
    ui::text(
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(t.space.s4))
            .px(px(t.space.s28))
            .text_center()
            .text_color(c.muted),
        &t.text.status,
    )
    .child(
        div()
            .text_color(c.text_2)
            .font_weight(t.text.row_selected.weight())
            .child(title),
    )
    .child(line)
}

/// A pinned document's card: the picture of its page at the top, which
/// opens it; its title and tag; who wrote it and when.
fn card(
    document: &Document<'_>,
    focused: bool,
    reveal: &listing::Reveal,
    cx: &mut Context<ViewPane>,
) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let entry = &document.entry;
    let id = SharedString::from(format!("document-card-{}", entry.key));
    let open = document.item.clone();
    let opened = document.known || entry.tag.is_none();
    let cover = div()
        .relative()
        .h(px(t.size.list_cover))
        .flex_shrink_0()
        .overflow_hidden()
        .bg(c.ground)
        .border_b(px(t.size.hairline))
        .border_color(ui::rule());
    let cover = match &document.picture {
        // The picture keeps its shape at the card's width, from the top of
        // the page; a wider card shows less of its height.
        Some(shot) => cover
            .child(
                div().w_full().aspect_ratio(1. / pictures::RATIO).child(
                    gpui::img(shot.path.clone())
                        .size_full()
                        .object_fit(gpui::ObjectFit::Cover)
                        .with_fallback(move || no_picture(opened).into_any_element()),
                ),
            )
            .children((!shot.current).then(|| {
                ui::text(
                    div()
                        .absolute()
                        .left(px(t.space.s8))
                        .bottom(px(t.space.s8))
                        .max_w_full()
                        .flex()
                        .items_center()
                        .h(px(t.size.chip - t.space.s4))
                        .px(px(t.space.s6))
                        .rounded(px(t.radius.key))
                        .bg(ui::over_picture())
                        .text_color(c.text_2)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    &t.text.meta,
                )
                .child("Picture of the version you last opened")
            })),
        None => cover.child(no_picture(opened)),
    };
    listing::card(id.clone(), focused)
        .children(focused.then(|| reveal.mark()))
        .child(cover)
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(t.space.s8))
                .py(px(t.space.s12))
                .px(px(t.space.s14))
                .child(listing::card_head(entry.title.clone(), entry.tag))
                .children(listing::card_line(entry))
                .child(listing::byline(
                    entry.who.clone(),
                    changed(document.metadata, entry.at),
                    [],
                )),
        )
        .child(listing::card_actions(
            id,
            focused,
            actions(document, "card", cx),
        ))
        .on_click(
            cx.listener(move |pane, _, _, cx| super::reports::open_record(pane, open.clone(), cx)),
        )
}

/// The list's keys, while no field has them: arrows move, Enter opens,
/// P pins or unpins, E archives, Command-Z (Control-Z) undoes the archive
/// and / goes to the search. Whether the key was used.
pub(super) fn key(
    pane: &mut ViewPane,
    page: &ReportPage,
    key: &gpui::Keystroke,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> bool {
    let command = crate::desktop::shortcuts::command_modifier(key.modifiers);
    if command && key.key == "z" && !key.modifiers.shift {
        let Some((id, _)) = pane.reports.undo.clone() else {
            return false;
        };
        // Nothing to undo once it was restored another way.
        let origin = pane
            .connection
            .as_ref()
            .map(|connection| seen::origin_key(connection.identity()));
        if !origin.is_some_and(|origin| {
            archive::lookup(&origin, |archived| archived.has(Kind::Document, &id))
        }) {
            pane.reports.undo = None;
            return false;
        }
        undo(pane, &id, cx);
        return true;
    }
    if key.modifiers.modified() {
        return false;
    }
    if key.key == "/" {
        let Some(field) = &pane.find else {
            return false;
        };
        let focus = field.read(cx).focus.clone();
        window.focus(&focus, cx);
        pane.reports.reveal.request_search();
        cx.notify();
        return true;
    }
    let unlisted = unlisted(pane, page);
    let documents = documents(pane, page, &unlisted);
    let entries: Vec<Entry> = documents.iter().map(|d| d.entry.clone()).collect();
    let filter = pane.reports.list.clone();
    let shown = listing::show(&entries, &filter);
    let order: Vec<&str> = shown.order().map(|i| entries[i].key.as_str()).collect();
    let cursor = filter.cursor.as_deref();
    // Only an item the list shows takes a key: one filtered or archived out
    // of sight keeps the cursor but nothing acts on it.
    let current = cursor
        .filter(|cursor| order.contains(cursor))
        .and_then(|cursor| documents.iter().find(|d| d.entry.key == cursor));
    match key.key.as_str() {
        "down" | "up" => {
            pane.reports.list.cursor =
                listing::step(&order, cursor, if key.key == "up" { -1 } else { 1 });
            pane.reports.reveal.request();
        }
        "enter" => {
            let Some(document) = current else {
                return false;
            };
            let item = document.item.clone();
            super::reports::open_record(pane, item, cx);
        }
        "p" => {
            // An archived document keeps its pin as it was.
            let (Some(document), Some(connection)) =
                (current.filter(|d| !d.entry.archived), &pane.connection)
            else {
                return false;
            };
            pins::toggle_document(connection.identity(), document.metadata, cx);
        }
        "e" => {
            let Some(document) = current.filter(|d| !d.entry.archived) else {
                return false;
            };
            let metadata = document.metadata.clone();
            archive_now(pane, &metadata, cx);
        }
        _ => return false,
    }
    cx.notify();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::views::{
        Data, Section,
        test_backbone::{BoundViewHarness, FakeReply},
    };
    use gpui::{Keystroke, Modifiers};
    use serde_json::{Value, json};

    fn document_fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../../../roster/src/views/fixtures/document-summary.json"
        ))
        .expect("parse document-summary fixture")
    }

    fn second_document() -> Value {
        json!({
            "id": 39,
            "document_id": "019a7b2c5d107c3e9a412f6b8c0d1e99",
            "author_id": "019a7b201f007a528b136c4d2e9f0a22",
            "author_name": "reviewer",
            "agent_name": "reviewer",
            "title": "Release checklist",
            "summary": "Checks required before tagging a release.",
            "created_at": "2026-11-08T10:00:00Z",
            "content_bytes": 29,
            "content_sha256": "f0abf8f0f59f96e1228a0f81149e5acb91316c61973d0061629f49b766b678d9",
            "supersedes_id": null,
            "superseded_by": null
        })
    }

    fn catalog_page(items: Vec<Value>) -> Value {
        json!({
            "items": items,
            "has_more": false,
            "next_before_id": null
        })
    }

    fn open_documents_list(
        label: &str,
        items: Vec<Value>,
        cx: &mut gpui::TestAppContext,
    ) -> BoundViewHarness {
        let mut harness = BoundViewHarness::open_section(
            label,
            Section::Documents,
            move |backbone| {
                backbone.route(
                    "GET",
                    "/api/documents?limit=100",
                    FakeReply::ok(catalog_page(items)),
                );
            },
            cx,
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Reports(_))));
        harness.draw();
        harness
    }

    fn visible_doc_ids(pane: &ViewPane) -> Vec<String> {
        let Some(Data::Reports(page)) = &pane.data else {
            return Vec::new();
        };
        let extra = unlisted(pane, page);
        let docs = documents(pane, page, &extra);
        let entries: Vec<Entry> = docs.iter().map(|d| d.entry.clone()).collect();
        let shown = listing::show(&entries, &pane.reports.list);
        shown.order().map(|i| entries[i].key.clone()).collect()
    }

    #[gpui::test]
    fn documents_search_filters_catalog_rows_by_title(cx: &mut gpui::TestAppContext) {
        let mut harness = open_documents_list(
            "docs-search",
            vec![document_fixture(), second_document()],
            cx,
        );
        assert_eq!(harness.read(|pane, _| visible_doc_ids(pane)).len(), 2);

        harness.update(|pane, _, cx| {
            let field = pane.find.clone().expect("documents search field");
            field.update(cx, |field, cx| field.set_value("checklist", cx));
        });
        harness.draw();
        assert_eq!(
            harness.read(|pane, _| visible_doc_ids(pane)),
            vec!["019a7b2c5d107c3e9a412f6b8c0d1e99"]
        );

        harness.update(|pane, _, cx| {
            let field = pane.find.clone().expect("documents search field");
            field.update(cx, |field, cx| field.set_value("", cx));
        });
        harness.draw();
        assert_eq!(harness.read(|pane, _| visible_doc_ids(pane)).len(), 2);

        harness.finish();
    }

    #[gpui::test]
    fn documents_agent_chip_narrows_catalog_to_selected_author(cx: &mut gpui::TestAppContext) {
        let mut harness = open_documents_list(
            "docs-agent-filter",
            vec![document_fixture(), second_document()],
            cx,
        );
        harness.update(|pane, _, cx| {
            pane.reports.list.agent = Some(listing::Agent {
                id: "019a7b201f007a528b136c4d2e9f0a17".into(),
                name: "builder".into(),
            });
            cx.notify();
        });
        harness.draw();
        assert_eq!(
            harness.read(|pane, _| visible_doc_ids(pane)),
            vec!["019a7b2c5d107c3e9a412f6b8c0d1e23"]
        );

        harness.finish();
    }

    #[gpui::test]
    fn toggling_pin_key_updates_document_pin_state(cx: &mut gpui::TestAppContext) {
        let mut harness = open_documents_list(
            "docs-pin-toggle",
            vec![document_fixture(), second_document()],
            cx,
        );
        let doc_id = "019a7b2c5d107c3e9a412f6b8c0d1e23";
        let origin =
            harness.read(|pane, _| seen::origin_key(pane.connection.as_ref().unwrap().identity()));

        let press = |harness: &mut BoundViewHarness, name: &str| {
            harness.update(|pane, window, cx| {
                let page = match pane.data.clone() {
                    Some(Data::Reports(page)) => page,
                    _ => panic!("expected documents page"),
                };
                let stroke = Keystroke {
                    key: name.into(),
                    modifiers: Modifiers::none(),
                    ..Default::default()
                };
                assert!(key(pane, &page, &stroke, window, cx));
            });
            harness.draw();
        };

        press(&mut harness, "down");
        press(&mut harness, "p");
        assert!(pins::lookup(&origin, |pins| pins.document(doc_id)));

        press(&mut harness, "p");
        assert!(!pins::lookup(&origin, |pins| pins.document(doc_id)));

        harness.finish();
    }

    #[gpui::test]
    fn archiving_document_offers_undo_that_restores_it(cx: &mut gpui::TestAppContext) {
        let mut harness = open_documents_list(
            "docs-archive-undo",
            vec![document_fixture(), second_document()],
            cx,
        );
        let doc_id = "019a7b2c5d107c3e9a412f6b8c0d1e23";
        let origin =
            harness.read(|pane, _| seen::origin_key(pane.connection.as_ref().unwrap().identity()));

        let send_key = |harness: &mut BoundViewHarness, name: &str, modifiers: Modifiers| {
            harness.update(|pane, window, cx| {
                let page = match pane.data.clone() {
                    Some(Data::Reports(page)) => page,
                    _ => panic!("expected documents page"),
                };
                let stroke = Keystroke {
                    key: name.into(),
                    modifiers,
                    ..Default::default()
                };
                assert!(key(pane, &page, &stroke, window, cx));
            });
            harness.draw();
        };

        send_key(&mut harness, "down", Modifiers::none());
        send_key(&mut harness, "e", Modifiers::none());
        assert!(archive::lookup(&origin, |a| a.has(Kind::Document, doc_id)));
        assert_eq!(
            harness.read(|pane, _| pane.reports.undo.as_ref().map(|(id, _)| id.clone())),
            Some(doc_id.to_owned())
        );
        assert_eq!(
            harness.read(|pane, _| visible_doc_ids(pane)),
            vec!["019a7b2c5d107c3e9a412f6b8c0d1e99"]
        );

        let undo_modifiers = if cfg!(target_os = "macos") {
            Modifiers {
                platform: true,
                ..Default::default()
            }
        } else {
            Modifiers {
                control: true,
                ..Default::default()
            }
        };
        send_key(&mut harness, "z", undo_modifiers);
        assert!(!archive::lookup(&origin, |a| a.has(Kind::Document, doc_id)));
        assert!(harness.read(|pane, _| pane.reports.undo.is_none()));
        assert_eq!(harness.read(|pane, _| visible_doc_ids(pane)).len(), 2);

        harness.finish();
    }
}
