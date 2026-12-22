//! The Versions menu over an opened sheet: its revisions, newest first,
//! read a page at a time once the menu opens. A sheet whose history cannot
//! be read keeps the older and newer arrows for that visit instead.

use super::super::{listing, reader_bar};
use super::*;

/// The menu while it is open: the revisions read so far and where the
/// next, older page starts.
pub(super) struct Menu {
    sheet_id: Id,
    items: Vec<Record>,
    older: Option<String>,
    reading: Option<gpui::Task<()>>,
}

/// The exact time a revision was made, for its row's tip.
fn exact(at: &str) -> String {
    let at = agent_interface_roster::views::epoch_seconds(at)
        .filter(|at| at.is_finite())
        .unwrap_or(0.0);
    listing::exact(at)
}

/// Know the first of the newest page of `sheet`'s history as the open
/// workbook's newest revision when the one known so far is below it, so
/// Show the newest appears; it is never lowered.
fn know_newest(open: Option<&mut Open>, sheet: &Id, page: &[Record]) {
    let Some(open) = open else {
        return;
    };
    let known = &open.record.current_revision_id;
    let below = page
        .iter()
        .skip(1)
        .any(|record| record.revision_id == *known);
    if open.record.sheet_id == *sheet && below {
        open.record.current_revision_id = page[0].revision_id.clone();
    }
}

/// When a revision was made, as the bar and the menu say it.
pub(super) fn stamp(at: &str) -> String {
    let at = agent_interface_roster::views::epoch_seconds(at)
        .filter(|at| at.is_finite())
        .unwrap_or(0.0);
    listing::version_stamp(at, listing::today())
}

impl Sheets {
    /// The bar's control: when the revision shown was made, opening the
    /// menu, with the menu, at most `height` tall, under it while it is open.
    pub(super) fn versions_control(
        &self,
        shown: &Record,
        height: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let button = reader_bar::version_button("sheet-versions", stamp(&shown.updated_at))
            .on_click(cx.listener(|s, _, window, cx| {
                window.focus(&s.focus, cx);
                s.toggle_versions(cx);
            }));
        div()
            .relative()
            .flex_shrink_0()
            .child(button)
            .children(self.versions_menu(shown, height, cx))
    }

    /// The menu while it is open, under the right edge of what holds it.
    pub(super) fn versions_menu(
        &self,
        shown: &Record,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        self.versions.as_ref().map(|menu| {
            let mut list =
                reader_bar::bar_menu("sheet-versions-menu", tokens().size.versions_menu, height)
                    .on_mouse_down_out(cx.listener(|s, _, _, cx| {
                        s.close_versions(cx);
                        s.versions_dismissed = Some(((), std::time::Instant::now()));
                    }));
            for record in &menu.items {
                let current = record.revision_id == shown.revision_id;
                // Who made the revision, by kind when unnamed: not its owner.
                let writer = record
                    .editor_name
                    .clone()
                    .unwrap_or_else(|| record.editor_kind.clone());
                let revision = record.revision_id.to_string();
                let to = record.clone();
                list = list.child(
                    reader_bar::version_row(
                        SharedString::from(format!("sheet-version-{}", record.revision_id)),
                        stamp(&record.updated_at),
                        writer,
                        format!(
                            "{} · rev {}",
                            exact(&record.updated_at),
                            &revision[..revision.len().min(8)]
                        ),
                        current,
                    )
                    .on_click(cx.listener(move |s, _, window, cx| {
                        cx.stop_propagation();
                        window.focus(&s.focus, cx);
                        s.close_versions(cx);
                        if !current {
                            // The tab being read stays open, when it has one.
                            let tab = s.open.as_ref().map(|open| open.grid.tab_id.clone());
                            s.open_record(to.clone(), tab, 0, 0, cx);
                        }
                    })),
                );
            }
            if menu.reading.is_some() {
                list = list.child(reader_bar::menu_note("sheet-versions-reading", "Reading…"));
            } else if let Some(cursor) = menu.older.clone() {
                list = list.child(
                    reader_bar::menu_note("sheet-versions-older", "Older versions")
                        .cursor_pointer()
                        .hover(|el| el.bg(ui::wash(true)))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            cx.stop_propagation();
                            s.read_versions(Some(cursor.clone()), cx);
                            cx.notify();
                        })),
                );
            }
            gpui::deferred(list).with_priority(1).into_any_element()
        })
    }

    /// Open the menu and read the newest page of the history, or close it.
    pub(super) fn toggle_versions(&mut self, cx: &mut Context<Self>) {
        // A press on the button of the menu it just closed only closes it.
        let dismissed = ui::just_dismissed(&mut self.versions_dismissed, ());
        if self.versions.is_some() || dismissed {
            self.close_versions(cx);
            return;
        }
        let Some(open) = self.open.as_ref() else {
            return;
        };
        self.versions = Some(Menu {
            sheet_id: open.record.sheet_id.clone(),
            items: Vec::new(),
            older: None,
            reading: None,
        });
        self.read_versions(None, cx);
        cx.notify();
    }

    /// Close the menu. Whether it was open.
    pub(super) fn close_versions(&mut self, cx: &mut Context<Self>) -> bool {
        if self.versions.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    /// Read the page of the history at `cursor`, or its newest, into the
    /// open menu. A history whose newest page cannot be read closes it and
    /// leaves the sheet its arrows for this visit; an older page that cannot
    /// be read leaves the menu as it was, to be asked for again.
    fn read_versions(&mut self, cursor: Option<String>, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(menu) = self.versions.as_mut() else {
            return;
        };
        let sheet = menu.sheet_id.clone();
        let newest = cursor.is_none();
        menu.reading = Some(cx.spawn(async move |this, cx| {
            let id = sheet.clone();
            let read = cx
                .background_executor()
                .spawn(async move { client.history(&id, cursor.as_deref()) })
                .await;
            let _ = this.update(cx, |s, cx| {
                let Some(menu) = s.versions.as_mut().filter(|menu| menu.sheet_id == sheet) else {
                    return;
                };
                menu.reading = None;
                match read {
                    Ok(page) => {
                        if newest {
                            know_newest(s.open.as_mut(), &sheet, &page.items);
                        }
                        menu.items.extend(page.items);
                        menu.older = page.next_cursor;
                    }
                    Err(_) if !newest => {}
                    Err(_) => {
                        s.versions = None;
                        s.unversioned = Some(sheet);
                    }
                }
                cx.notify();
            });
        }));
    }
}
