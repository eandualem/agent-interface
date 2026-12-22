//! The More menu of an opened document's bar: pin it, more by its writer,
//! read it again, archive it; in a narrow pane its Versions first.

use agent_interface_roster::views::{DocumentMetadata, ReportQuery};
use gpui::{Context, div, prelude::*};

use super::{ViewPane, versions, watch_unread};
use crate::desktop::{components as ui, design::tokens};

/// The bar's More button, with its menu under it while it is open. In a
/// narrow pane, where the bar has no room for when the version was kept,
/// the Versions menu opens under it too.
pub(super) fn control(
    pane: &ViewPane,
    metadata: &DocumentMetadata,
    narrow: bool,
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    use super::super::{archive, pins, reader_bar, seen};
    let button = reader_bar::more_button("document-more")
        .on_click(cx.listener(|pane, _, _, cx| toggle(pane, cx)));
    let menu = pane.documents.more.then(|| {
        let document_id = metadata.document_id.clone();
        // Pin and Archive are this profile's, so they need its connection.
        let kept = pane.connection.as_ref().map(|connection| {
            let origin = seen::origin_key(connection.identity());
            (
                pins::lookup(&origin, |pins| pins.document(&document_id)),
                archive::lookup(&origin, |archived| {
                    archived.has(archive::Kind::Document, &document_id)
                }),
            )
        });
        let mut list = reader_bar::bar_menu(
            "document-more-menu",
            tokens().size.more_menu,
            pane.documents.room.menu_height(),
        )
        .on_mouse_down_out(cx.listener(|pane, _, _, cx| {
            close(pane, cx);
            pane.documents.more_dismissed = Some(((), std::time::Instant::now()));
        }));
        if narrow && pane.documents.unversioned.as_ref() != Some(&metadata.document_id) {
            list = list.child(
                reader_bar::menu_row(
                    "document-more-versions",
                    "history",
                    "Versions",
                    Some(versions::stamp(metadata)),
                )
                .on_click(cx.listener(|pane, _, _, cx| {
                    cx.stop_propagation();
                    // Versions opens before the page may show again, so it
                    // never shows between the two menus.
                    pane.documents.more = false;
                    versions::toggle(pane, cx);
                    let _ = pane.occlude_web(pane.web_occluded.get(), cx);
                    cx.notify();
                })),
            );
        }
        if let Some((pinned, _)) = kept {
            let pin = metadata.clone();
            list = list.child(
                reader_bar::menu_row(
                    "document-more-pin",
                    if pinned { "pin-off" } else { "pin" },
                    if pinned { "Unpin" } else { "Pin" },
                    None,
                )
                .on_click(cx.listener(move |pane, _, _, cx| {
                    cx.stop_propagation();
                    close(pane, cx);
                    if let Some(connection) = &pane.connection {
                        pins::toggle_document(connection.identity(), &pin, cx);
                    }
                })),
            );
        }
        let (author_id, author_name) = (metadata.author_id.clone(), metadata.author().to_owned());
        list = list
            .child(
                reader_bar::menu_row(
                    "document-more-author",
                    "layers",
                    format!("More from {}", metadata.author()),
                    None,
                )
                .on_click(cx.listener(move |pane, _, _, cx| {
                    cx.stop_propagation();
                    more_from(pane, &author_id, &author_name, cx);
                })),
            )
            .child(
                reader_bar::menu_row("document-more-again", "refresh-cw", "Read it again", None)
                    .on_click(cx.listener(|pane, _, _, cx| {
                        cx.stop_propagation();
                        close(pane, cx);
                        // Read again from Git as well: commits may have arrived.
                        pane.documents.clear();
                        pane.documents.unversioned = None;
                        pane.refetch(false, cx);
                        watch_unread(pane, cx);
                    })),
            );
        if let Some((_, archived)) = kept {
            let document = metadata.clone();
            list = list.child(
                reader_bar::menu_row(
                    "document-more-archive",
                    if archived {
                        "archive-restore"
                    } else {
                        "archive"
                    },
                    if archived { "Restore" } else { "Archive" },
                    None,
                )
                .on_click(cx.listener(move |pane, _, _, cx| {
                    cx.stop_propagation();
                    close(pane, cx);
                    if archived {
                        if let Some(connection) = &pane.connection {
                            archive::set(
                                connection.identity(),
                                archive::Kind::Document,
                                &document.document_id,
                                false,
                                cx,
                            );
                        }
                    } else {
                        // Back to the list, where Undo is offered.
                        super::super::document_list::archive_now(pane, &document, cx);
                        pane.leave_reader(cx);
                    }
                })),
            );
        }
        gpui::deferred(list).with_priority(1)
    });
    div()
        .relative()
        .flex_shrink_0()
        .child(button)
        .children(menu)
        .children(narrow.then(|| versions::menu(pane, metadata, cx)).flatten())
}

/// The list of what `author_name` wrote, instead of the document.
fn more_from(pane: &mut ViewPane, author_id: &str, author_name: &str, cx: &mut Context<ViewPane>) {
    use super::super::listing;
    pane.documents.clear();
    pane.reports.open = None;
    pane.reports.agent = None;
    // The list then shows that author, chosen among its writers.
    pane.reports
        .list
        .pick(listing::Pick::Shelf(listing::Shelf::All));
    pane.reports.list.agent = Some(listing::Agent {
        name: author_name.to_owned(),
        id: author_id.to_owned(),
    });
    pane.reports.query = ReportQuery::Documents(None, Some(author_id.to_owned()));
    pane.reports.previous.clear();
    pane.refetch(true, cx);
}

/// Open the menu, or close it.
fn toggle(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    // A press on the button of the menu it just closed only closes it.
    let dismissed = ui::just_dismissed(&mut pane.documents.more_dismissed, ());
    if pane.documents.more || dismissed {
        close(pane, cx);
        return;
    }
    pane.documents.more = true;
    let _ = pane.occlude_web(pane.web_occluded.get(), cx);
    cx.notify();
}

/// Close the menu, showing the page under it again. Whether it was open.
pub(super) fn close(pane: &mut ViewPane, cx: &mut Context<ViewPane>) -> bool {
    if !std::mem::take(&mut pane.documents.more) {
        return false;
    }
    let _ = pane.occlude_web(pane.web_occluded.get(), cx);
    cx.notify();
    true
}
