//! The Documents list: its column of search, shelves and writers; pinned
//! documents as cards with a picture of the page; every other document on
//! one line, grouped by day. Archiving is at once, with Undo.

use agent_interface_roster::views::{DocumentMetadata, ReportContent, ReportItem, ReportPage};
use gpui::{AnyElement, Context, SharedString, Window, div, prelude::*, px};

use super::{
    ViewPane,
    archive::{self, Kind},
    listing::{self, Entry, Filter, Pick, Shelf},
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
                picture,
                entry: Entry {
                    key: metadata.document_id.clone(),
                    title: metadata.title.clone(),
                    who: metadata.author().to_owned(),
                    author: metadata.author_id.clone(),
                    others: Vec::new(),
                    at: agent_interface_roster::views::epoch_seconds(&metadata.created_at)
                        .filter(|at| at.is_finite())
                        .unwrap_or(0.0),
                    tag: (!seen).then_some(if known { "updated" } else { "new" }),
                    active: false,
                    pinned,
                    archived,
                    rows: None,
                    about: String::new(),
                    line: listing::one_line(metadata.summary.as_deref()),
                    detail: if metadata.supersedes_id.is_some() {
                        "Corrected, in place of an earlier version".into()
                    } else {
                        "Published".into()
                    },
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

/// The Documents list's filter, for the list's shared controls.
fn list(pane: &mut ViewPane) -> &mut Filter {
    &mut pane.reports.list
}

/// The Documents section: the bar with its sort and Add document, the
/// column, and the list.
pub(super) fn body(
    pane: &ViewPane,
    page: &ReportPage,
    window: &Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let today = listing::today();
    let unlisted = unlisted(pane, page);
    let documents = documents(pane, page, &unlisted);
    let entries: Vec<Entry> = documents.iter().map(|d| d.entry.clone()).collect();
    let filter = &pane.reports.list;
    let shown = listing::show(&entries, filter, today);
    let slim = pane.reports.width.slim();
    let reveal = &pane.reports.reveal;
    let mut scroll = listing::page("reports-rows", reveal, slim);
    if !shown.pinned.is_empty() {
        let cards = shown
            .pinned
            .iter()
            .map(|&i| {
                let focused = filter.cursor.as_deref() == Some(documents[i].entry.key.as_str());
                card(pane, &documents[i], focused, reveal, slim, today, cx).into_any_element()
            })
            .collect();
        scroll = scroll.child(listing::head("Pinned")).child(listing::grid(
            &pane.reports.width,
            4,
            cards,
        ));
    }
    // A writer's own documents need no writer on each line.
    let writer = !slim && filter.agent.is_none();
    for (heading, rows) in &shown.groups {
        let rows = rows
            .iter()
            .enumerate()
            .map(|(n, &i)| {
                let focused = filter.cursor.as_deref() == Some(documents[i].entry.key.as_str());
                row(
                    pane,
                    &documents[i],
                    n == 0,
                    focused.then_some(reveal),
                    writer,
                    today,
                    cx,
                )
                .into_any_element()
            })
            .collect();
        scroll = scroll
            .child(listing::head(heading.clone()))
            .child(listing::rows(rows));
    }
    if shown.is_empty() {
        scroll = scroll.child(listing::nothing(super::selection::text(
            pane,
            shown.nothing(filter, "No documents yet"),
            cx,
        )));
    }
    scroll = scroll.child(paging(pane, page, cx));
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
    let focused = pane
        .find
        .as_ref()
        .is_some_and(|field| field.read(cx).focus.is_focused(window));
    let find = pane
        .find
        .as_ref()
        .map(|field| listing::find(field, "Find a document", focused, cx));
    let choices = choices(pane, &shown, today, cx);
    // A slim list's search and choices are in the bar, before its sort.
    let mut controls = ui::toolbar_end();
    let side = match find {
        Some(find) if slim => {
            let label = choice_label(filter);
            controls = controls
                .child(listing::slim_find(find))
                .child(listing::choices_button(
                    "documents-choices",
                    label,
                    filter,
                    choices,
                    list,
                    cx,
                ));
            None
        }
        Some(find) => Some(listing::side(find, choices)),
        None => None,
    };
    let controls = controls
        .child(listing::sort_button(
            "documents-sort",
            filter,
            false,
            list,
            cx,
        ))
        .children(add(pane, slim, cx));
    let content = div()
        .size_full()
        .flex()
        .flex_col()
        .children(pane.reports.waiting.link_failure().map(|failure| {
            ui::column_strip(ui::notice("triangle-alert", failure.to_owned(), None))
        }))
        .children(
            super::additions::note(pane, super::additions::Kind::Document).map(ui::column_strip),
        )
        .child(listing::body(
            &pane.reports.width,
            &cx.entity(),
            list,
            side,
            listing::over_bottom(scroll, note),
        ));
    super::reports::column_bar_frame(pane, controls, content, cx)
}

/// The shelf or writer a slim list's button names.
fn choice_label(filter: &Filter) -> String {
    match (&filter.agent, filter.shelf) {
        (Some(agent), _) => agent.name.clone(),
        (None, Shelf::All) => "All documents".into(),
        (None, Shelf::Changed) => "New and updated".into(),
        (None, Shelf::Archived) => "Archived".into(),
    }
}

/// The shelves, then the writers.
fn choices(
    pane: &ViewPane,
    shown: &listing::Shown,
    today: chrono::NaiveDate,
    cx: &mut Context<ViewPane>,
) -> Vec<AnyElement> {
    let filter = &pane.reports.list;
    let shelf = |shelf: Shelf| filter.agent.is_none() && filter.shelf == shelf;
    let mut choices: Vec<AnyElement> = [
        ("documents-all", "layers", "All documents", Shelf::All),
        (
            "documents-changed",
            "sparkles",
            "New and updated",
            Shelf::Changed,
        ),
        ("documents-archived", "archive", "Archived", Shelf::Archived),
    ]
    .into_iter()
    .map(|(id, glyph, label, choice)| {
        listing::choice(id, Some(glyph), label, shelf(choice))
            .when(choice == Shelf::Changed && shown.changed, |el| {
                el.child(ui::dot(colors().accent))
            })
            .on_click(cx.listener(move |pane, _, _, cx| pick(pane, Pick::Shelf(choice), cx)))
            .into_any_element()
    })
    .collect();
    if !shown.writers.is_empty() {
        choices.push(listing::side_label("Written by").into_any_element());
    }
    for (agent, at) in &shown.writers {
        let chosen = agent.clone();
        choices.push(
            listing::writer(
                SharedString::from(format!("documents-writer-{}", agent.id)),
                agent,
                *at,
                today,
                filter.chose(agent),
            )
            .on_click(
                cx.listener(move |pane, _, _, cx| pick(pane, Pick::Writer(chosen.clone()), cx)),
            )
            .into_any_element(),
        );
    }
    choices
}

/// Pick a shelf or writer. After More from, the list reads everyone's
/// documents again.
fn pick(pane: &mut ViewPane, pick: Pick, cx: &mut Context<ViewPane>) {
    if matches!(
        pane.reports.query,
        views::ReportQuery::Documents(_, Some(_))
    ) {
        pane.reports.query = views::ReportQuery::Documents(None, None);
        pane.reports.previous.clear();
        pane.refetch(true, cx);
    }
    pane.reports.list.pick(pick);
    pane.reports.reveal.to_top();
    cx.notify();
}

/// After a document is added, the first page of every writer's documents,
/// where it is: the search, shelf, writer and More from go.
pub(super) fn show_added(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    pane.reports.list.reset();
    if let Some(field) = &pane.find {
        field.update(cx, |field, cx| field.clear(cx));
    }
    pane.reports.query = views::ReportQuery::Documents(None, None);
    pane.reports.agent = None;
    pane.reports.previous.clear();
    pane.reports.reveal.to_top();
}

/// Add document, on a profile connection: its icon alone in a slim list.
fn add(
    pane: &ViewPane,
    slim: bool,
    cx: &mut Context<ViewPane>,
) -> Option<gpui::Stateful<gpui::Div>> {
    pane.connection.as_ref()?;
    let button = if slim {
        ui::icon_button("add-document", "plus")
            .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Add document")).into())
    } else {
        ui::icon_label_button("add-document", "plus", "Add document", ui::Button::Quiet)
            .font_weight(tokens().text.row_selected.weight())
    };
    Some(button.on_click(cx.listener(|pane, _, _, cx| {
        super::additions::choose(pane, super::additions::Kind::Document, cx)
    })))
}

/// Newer and Older documents: up to 500 are read at once; older ones are a
/// page further.
fn paging(pane: &ViewPane, page: &ReportPage, cx: &mut Context<ViewPane>) -> gpui::Div {
    let t = tokens();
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
    paging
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

/// A document's line: what `listing::line` shows, its actions over its
/// end, and a click that opens it.
fn row(
    pane: &ViewPane,
    document: &Document<'_>,
    first: bool,
    reveal: Option<&listing::Reveal>,
    writer: bool,
    today: chrono::NaiveDate,
    cx: &mut Context<ViewPane>,
) -> gpui::Stateful<gpui::Div> {
    let focused = reveal.is_some();
    let entry = &document.entry;
    let group = SharedString::from(format!("document-row-{}", entry.key));
    let open = document.item.clone();
    listing::row(group.clone(), focused, first)
        .children(reveal.map(listing::Reveal::mark))
        .children(listing::line(pane, entry, today, writer, cx))
        .child(listing::overlay(
            group,
            focused,
            actions(document, "row", cx),
            false,
        ))
        .on_click(cx.listener(move |pane, event: &gpui::ClickEvent, _, cx| {
            open_unless_dragged(pane, &open, event, cx)
        }))
}

/// Open `item` on a click, unless the press selected its words.
fn open_unless_dragged(
    pane: &mut ViewPane,
    item: &ReportItem,
    event: &gpui::ClickEvent,
    cx: &mut Context<ViewPane>,
) {
    if !pane.selection.borrow().dragged(event) {
        super::reports::open_record(pane, item.clone(), cx);
    }
}

/// Pin or unpin, and archive at once with Undo; Restore once archived.
fn actions(
    document: &Document<'_>,
    place: &'static str,
    cx: &mut Context<ViewPane>,
) -> Vec<gpui::Stateful<gpui::Div>> {
    let entry = &document.entry;
    let id = entry.key.clone();
    if entry.archived {
        return vec![
            listing::restore_action("document", place, &id).on_click(cx.listener(
                move |pane, _, _, cx| {
                    cx.stop_propagation();
                    if let Some(connection) = &pane.connection {
                        archive::set(connection.identity(), Kind::Document, &id, false, cx);
                    }
                },
            )),
        ];
    }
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
            "Archive",
        )
        .on_click(cx.listener(move |pane, _, _, cx| {
            cx.stop_propagation();
            archive_now(pane, &archived, cx);
        })),
    ]
}

/// Archive a document at once, and offer to undo it.
pub(super) fn archive_now(
    pane: &mut ViewPane,
    metadata: &DocumentMetadata,
    cx: &mut Context<ViewPane>,
) {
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

/// What a card's cover shows without a picture: `words`, what the document
/// is about as its author wrote it, else its title; at `scale`, as a card
/// on its side shows the page smaller.
fn about(words: impl IntoElement, scale: f32) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    div()
        .size_full()
        .overflow_hidden()
        .px(px(t.space.s20 * scale))
        .py(px(t.space.s18 * scale))
        .text_color(c.text_2)
        .text_size(px(t.text.body.size * scale))
        .font_weight(t.text.body.weight())
        .child(words)
}

/// What a card's cover says: the document's summary, else its title.
fn cover_words(entry: &Entry) -> &str {
    entry.line.as_deref().unwrap_or(&entry.title)
}

/// A pinned document's card: the picture of its page, kept since it was
/// last opened, else what it is about; its title, who wrote it, its tag and
/// when. On its side in a slim list.
fn card(
    pane: &ViewPane,
    document: &Document<'_>,
    focused: bool,
    reveal: &listing::Reveal,
    slim: bool,
    today: chrono::NaiveDate,
    cx: &mut Context<ViewPane>,
) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let entry = &document.entry;
    let id = SharedString::from(format!("document-card-{}", entry.key));
    let open = document.item.clone();
    // A card on its side shows the page as the boards do: smaller.
    let scale = if slim { listing::SLIM_SCALE } else { 1.0 };
    let bare = pane.reports.width.bare();
    // The cover's outer corners are rounded as the card's inside its
    // border: the top two, or on its side the left two.
    let corner = px(t.radius.card - t.size.hairline);
    let cover = div()
        .relative()
        .flex_shrink_0()
        .overflow_hidden()
        .bg(listing::page_ground())
        .border_color(ui::rule())
        .when(!slim, |el| {
            el.h(px(t.size.list_cover)).border_b(px(t.size.hairline))
        })
        .when(slim, |el| {
            el.w(px(t.size.list_slim_cover))
                .h_full()
                .border_r(px(t.size.hairline))
        })
        .map(|el| {
            if slim {
                el.rounded_l(corner)
            } else {
                el.rounded_t(corner)
            }
        });
    // None when bare, not even built: what is built is selected.
    let cover = (!bare).then(|| match &document.picture {
        // The picture keeps its shape at the card's width, from the top of
        // the page; a wider card shows less of its height.
        Some(shot) => {
            let fallback = SharedString::from(cover_words(entry).to_owned());
            let image = if slim {
                shot.slim.as_ref().unwrap_or(&shot.path)
            } else {
                &shot.path
            };
            cover
                .child(
                    div().w_full().aspect_ratio(1. / pictures::RATIO).child(
                        gpui::img(image.clone())
                            .size_full()
                            // On its side the picture ends above the
                            // card's foot: only its top left is a corner.
                            .map(|el| {
                                if slim {
                                    el.rounded_tl(corner)
                                } else {
                                    el.rounded_t(corner)
                                }
                            })
                            .object_fit(gpui::ObjectFit::Cover)
                            .with_fallback(move || {
                                about(fallback.clone(), scale).into_any_element()
                            }),
                    ),
                )
                .children((!shot.current).then(|| {
                    // Inset on both sides, so the pill is cut short by its
                    // ellipsis inside a slim cover, not by the cover's edge.
                    let pill = ui::text(
                        div()
                            .min_w_0()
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
                    .child("Earlier version");
                    div()
                        .absolute()
                        .left(px(t.space.s8))
                        .right(px(t.space.s8))
                        .bottom(px(t.space.s8))
                        .flex()
                        .child(pill)
                }))
        }
        None => cover.child(about(
            super::selection::row_text(pane, cover_words(entry), cx),
            scale,
        )),
    });
    listing::card(id.clone(), focused)
        .h(px(if slim {
            t.size.list_slim_card
        } else {
            t.size.list_card_height
        }))
        .when(slim, |el| el.flex_row())
        .children(focused.then(|| reveal.mark()))
        .children(cover)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .justify_between()
                .gap(px(t.space.s6))
                .pt(px(if slim { t.space.s10 } else { t.space.s12 }))
                .px(px(if slim { t.space.s12 } else { t.space.s14 }))
                .pb(px(if slim { t.space.s10 } else { t.space.s12 }))
                .child(
                    ui::text(
                        div()
                            .min_w_0()
                            .text_color(c.text)
                            .line_height(gpui::relative(listing::TITLE_LEADING))
                            // On its side the card has room for one line;
                            // a title cut short ends in an ellipsis.
                            .line_clamp(if slim { 1 } else { 2 })
                            .text_ellipsis(),
                        &t.text.row_selected,
                    )
                    .child(super::selection::row_text(pane, &entry.title, cx)),
                )
                .child(listing::footer(pane, entry, today, true, cx)),
        )
        .child(listing::overlay(
            id,
            focused,
            actions(document, "card", cx),
            true,
        ))
        .on_click(cx.listener(move |pane, event: &gpui::ClickEvent, _, cx| {
            open_unless_dragged(pane, &open, event, cx)
        }))
}

/// The list's keys, while no field has them: arrows move, Enter opens,
/// P pins or unpins, E archives, Command-Z (Control-Z) undoes the archive
/// and / goes to the search; an open menu has them first. Whether the key
/// was used.
pub(super) fn key(
    pane: &mut ViewPane,
    page: &ReportPage,
    key: &gpui::Keystroke,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> bool {
    if pane.reports.list.menu_key(key) {
        cx.notify();
        return true;
    }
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
        cx.notify();
        return true;
    }
    let unlisted = unlisted(pane, page);
    let documents = documents(pane, page, &unlisted);
    let entries: Vec<Entry> = documents.iter().map(|d| d.entry.clone()).collect();
    let filter = pane.reports.list.clone();
    let shown = listing::show(&entries, &filter, listing::today());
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
pub(super) fn list_for_test(pane: &ViewPane) -> (Vec<Entry>, listing::Shown) {
    let Some(super::Data::Reports(page)) = &pane.data else {
        return Default::default();
    };
    let extra = unlisted(pane, page);
    let docs = documents(pane, page, &extra);
    let entries: Vec<Entry> = docs.iter().map(|d| d.entry.clone()).collect();
    let shown = listing::show(&entries, &pane.reports.list, listing::today());
    (entries, shown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::views::{
        Data, Section,
        test_core::{BoundViewHarness, FakeReply},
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
            move |core| {
                core.route(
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
        let (entries, shown) = list_for_test(pane);
        shown.order().map(|i| entries[i].key.clone()).collect()
    }

    #[gpui::test]
    fn list_words_can_be_selected(cx: &mut gpui::TestAppContext) {
        let harness = open_documents_list(
            "docs-select",
            vec![document_fixture(), second_document()],
            cx,
        );
        let texts = harness.read(|pane, _| pane.selection.borrow().texts());
        assert!(
            texts.iter().any(|text| text == "Release checklist"),
            "{texts:?}"
        );
        harness.finish();
    }

    /// The tip is the chosen order's label, which the open menu has as a row
    /// too, so the tip itself is asked for.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn the_open_sort_menu_has_no_tip_over_it(cx: &mut gpui::TestAppContext) {
        let mut harness = open_documents_list(
            "docs-sort-tip",
            vec![document_fixture(), second_document()],
            cx,
        );
        let tip = |harness: &mut BoundViewHarness| {
            harness.rest_on("documents-sort");
            // Only what the next frame draws counts.
            harness.update(|_, window, _| ui::take_tip(window));
            harness.draw();
            harness.update(|_, window, _| ui::take_tip(window))
        };
        assert!(tip(&mut harness).is_some(), "menu closed");

        harness.click("documents-sort");
        assert!(tip(&mut harness).is_none(), "menu open");
        let row = harness.visual.debug_bounds("Newest first");
        assert!(row.is_some(), "the menu is open");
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
