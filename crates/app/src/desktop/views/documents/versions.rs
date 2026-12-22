//! The Versions menu over an opened document: its history, newest first,
//! read a page at a time once the menu opens. A document whose history
//! cannot be read keeps the older and newer arrows for that visit instead.

use agent_interface_roster::views::{DocumentMetadata, DocumentVersion, content};
use gpui::{Context, SharedString, Task, div, prelude::*};

use super::{ViewPane, open, revision_at};
use crate::desktop::{components as ui, design::tokens};

/// The menu while it is open: the history read so far and where the next,
/// older page starts.
pub(super) struct Menu {
    document_id: String,
    items: Vec<DocumentVersion>,
    older: Option<u64>,
    reading: Option<Task<()>>,
}

/// When the version shown was kept, as the bar says it.
pub(super) fn stamp(metadata: &DocumentMetadata) -> String {
    use super::super::listing;
    let at = agent_interface_roster::views::epoch_seconds(&metadata.created_at)
        .filter(|at| at.is_finite())
        .unwrap_or(0.0);
    listing::version_stamp(at, listing::today())
}

/// The bar's control: when the version shown was kept, opening the menu,
/// with the menu under it while it is open.
pub(super) fn control(
    pane: &ViewPane,
    metadata: &DocumentMetadata,
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    let button = super::super::reader_bar::version_button("document-versions", stamp(metadata))
        .on_click(cx.listener(|pane, _, _, cx| toggle(pane, cx)));
    div()
        .relative()
        .flex_shrink_0()
        .child(button)
        .children(menu(pane, metadata, cx))
}

/// The menu while it is open, under the right edge of what holds it.
pub(super) fn menu(
    pane: &ViewPane,
    metadata: &DocumentMetadata,
    cx: &mut Context<ViewPane>,
) -> Option<gpui::AnyElement> {
    use super::super::{listing, reader_bar};
    pane.documents.versions.as_ref().map(|menu| {
        let mut list = reader_bar::bar_menu(
            "document-versions-menu",
            tokens().size.versions_menu,
            pane.documents.room.menu_height(),
        )
        .on_mouse_down_out(cx.listener(|pane, _, _, cx| {
            close(pane, cx);
            pane.documents.versions_dismissed = Some(((), std::time::Instant::now()));
        }));
        for version in &menu.items {
            let to = revision_at(metadata, version);
            let shown = version.id == metadata.id;
            let at = agent_interface_roster::views::epoch_seconds(&version.created_at)
                .filter(|at| at.is_finite())
                .unwrap_or(0.0);
            list = list.child(
                reader_bar::version_row(
                    SharedString::from(format!("document-version-{}", version.id)),
                    listing::version_stamp(at, listing::today()),
                    version
                        .agent_name
                        .clone()
                        .unwrap_or_else(|| version.author_name.clone()),
                    format!("{} · rev #{}", listing::exact(at), version.id),
                    shown,
                )
                .on_click(cx.listener(move |pane, _, _, cx| {
                    cx.stop_propagation();
                    close(pane, cx);
                    if !shown {
                        open(pane, to.clone(), cx);
                    }
                })),
            );
        }
        if menu.reading.is_some() {
            list = list.child(reader_bar::menu_note(
                "document-versions-reading",
                "Reading…",
            ));
        } else if let Some(before) = menu.older {
            list = list.child(
                reader_bar::menu_note("document-versions-older", "Older versions")
                    .cursor_pointer()
                    .hover(|el| el.bg(ui::wash(true)))
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        cx.stop_propagation();
                        read(pane, Some(before), cx);
                        cx.notify();
                    })),
            );
        }
        gpui::deferred(list).with_priority(1).into_any_element()
    })
}

/// Open the menu and read the newest page of the history, or close it.
pub(super) fn toggle(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    // A press on the button of the menu it just closed only closes it.
    let dismissed = ui::just_dismissed(&mut pane.documents.versions_dismissed, ());
    if pane.documents.versions.is_some() || dismissed || pane.connection.is_none() {
        close(pane, cx);
        return;
    }
    let Some(document_id) = super::selected(pane).map(|shown| shown.document_id.clone()) else {
        return;
    };
    pane.documents.versions = Some(Menu {
        document_id,
        items: Vec::new(),
        older: None,
        reading: None,
    });
    read(pane, None, cx);
    let _ = pane.occlude_web(pane.web_occluded.get(), cx);
    cx.notify();
}

/// Close the menu, showing the page under it again. Whether it was open.
pub(super) fn close(pane: &mut ViewPane, cx: &mut Context<ViewPane>) -> bool {
    if pane.documents.versions.take().is_none() {
        return false;
    }
    let _ = pane.occlude_web(pane.web_occluded.get(), cx);
    cx.notify();
    true
}

/// Read the page of the history before `before`, or its newest, into the
/// open menu. A history whose newest page cannot be read closes it and
/// leaves the document its arrows for this visit; an older page that cannot
/// be read leaves the menu as it was, to be asked for again.
fn read(pane: &mut ViewPane, before: Option<u64>, cx: &mut Context<ViewPane>) {
    let Some(connection) = pane.connection.clone() else {
        return;
    };
    let Some(menu) = pane.documents.versions.as_mut() else {
        return;
    };
    let document_id = menu.document_id.clone();
    menu.reading = Some(cx.spawn(async move |pane, cx| {
        let id = document_id.clone();
        let read = cx
            .background_executor()
            .spawn(async move { content::document_versions(&connection, &id, before) })
            .await;
        let _ = pane.update(cx, |pane, cx| {
            let Some(menu) = pane
                .documents
                .versions
                .as_mut()
                .filter(|menu| menu.document_id == document_id)
            else {
                return;
            };
            menu.reading = None;
            match read {
                Ok(Some(page)) => {
                    let head = page.items.first().cloned();
                    menu.items.extend(page.items);
                    menu.older = page.older;
                    if let Some(head) = head.filter(|_| before.is_none()) {
                        pane.documents.know_head(&document_id, head);
                    }
                    cx.notify();
                }
                _ if before.is_some() => cx.notify(),
                _ => {
                    pane.documents.unversioned = Some(document_id);
                    close(pane, cx);
                }
            }
        });
    }));
}
