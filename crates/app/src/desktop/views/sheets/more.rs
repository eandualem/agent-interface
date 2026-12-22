//! The More menu of an opened sheet's bar: pin it, copy the tab, more by
//! its writer, read it again, archive it; in a narrow pane its Versions
//! first.

use super::super::{archive, listing, pins, reader_bar, seen};
use super::controls::who;
use super::*;

impl Sheets {
    /// The bar's More button, with its menu, in the `room` under the bar, under
    /// it while it is open. In a narrow pane, where the bar has no room for
    /// when the revision was made, the Versions menu opens under it too.
    pub(super) fn more_control(
        &self,
        shown: &Record,
        room: &reader_bar::Room,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let button =
            reader_bar::more_button("sheet-more").on_click(cx.listener(|s, _, window, cx| {
                window.focus(&s.focus, cx);
                s.toggle_more(cx);
            }));
        let menu = self.more.then(|| {
            let origin = seen::origin_key(self.source.identity());
            let pinned = pins::lookup(&origin, |pins| pins.sheet(&shown.sheet_id));
            let archived = archive::lookup(&origin, |archived| {
                archived.has(archive::Kind::Sheet, &shown.sheet_id)
            });
            let mut list = reader_bar::bar_menu("sheet-more-menu", tokens().size.more_menu, room)
                .on_mouse_down_out(cx.listener(|s, _, _, cx| {
                    s.close_more(cx);
                    s.more_dismissed = Some(((), std::time::Instant::now()));
                }));
            if narrow && self.unversioned.as_ref() != Some(&shown.sheet_id) {
                list = list.child(self.more_row(
                    reader_bar::menu_row(
                        "sheet-more-versions",
                        "history",
                        "Versions",
                        Some(versions::stamp(&shown.updated_at)),
                    ),
                    |s, cx| s.toggle_versions(cx),
                    cx,
                ));
            }
            let sheet_id = shown.sheet_id.to_string();
            let pin = sheet_id.clone();
            list = list.child(self.more_row(
                reader_bar::menu_row(
                    "sheet-more-pin",
                    if pinned { "pin-off" } else { "pin" },
                    if pinned { "Unpin" } else { "Pin" },
                    None,
                ),
                move |s, cx| pins::toggle_sheet(s.source.identity(), &pin, cx),
                cx,
            ));
            list = list.child(self.more_row(
                reader_bar::menu_row(
                    "sheet-more-copy",
                    "copy",
                    if self.whole_tab() {
                        "Copy the whole tab"
                    } else {
                        "Copy the shown cells"
                    },
                    None,
                ),
                |s, cx| s.copy_tab(cx),
                cx,
            ));
            let writer = listing::Agent {
                name: who(shown).to_owned(),
                id: shown.author_id.clone(),
            };
            list = list
                .child(self.more_row(
                    reader_bar::menu_row(
                        "sheet-more-author",
                        "layers",
                        format!("More from {}", who(shown)),
                        None,
                    ),
                    move |s, cx| {
                        // Only once the workbook may be left, the list then
                        // shows that writer's workbooks.
                        if !s.clean(cx) {
                            return;
                        }
                        s.list.pick(listing::Pick::Shelf(listing::Shelf::All));
                        s.list.agent = Some(writer.clone());
                        s.back(cx);
                    },
                    cx,
                ))
                .child(self.more_row(
                    reader_bar::menu_row("sheet-more-again", "refresh-cw", "Read it again", None),
                    |s, cx| s.refresh(cx),
                    cx,
                ));
            let ask = (sheet_id.clone(), shown.title.clone());
            list = list.child(self.more_row(
                reader_bar::menu_row(
                    "sheet-more-archive",
                    if archived {
                        "archive-restore"
                    } else {
                        "archive"
                    },
                    if archived { "Restore" } else { "Archive" },
                    None,
                ),
                move |s, cx| {
                    if archived {
                        archive::set(
                            s.source.identity(),
                            archive::Kind::Sheet,
                            &sheet_id,
                            false,
                            cx,
                        );
                    } else {
                        // It asks first, over the sheet.
                        s.asking = Some(ask.clone());
                    }
                },
                cx,
            ));
            gpui::deferred(list).with_priority(1)
        });
        let versions = narrow
            .then(|| self.versions_menu(shown, room, cx))
            .flatten();
        div()
            .relative()
            .flex_shrink_0()
            .child(button)
            .children(menu)
            .children(versions)
    }

    /// A row of the menu that closes it, then does `act` with the sheet
    /// focused.
    fn more_row(
        &self,
        row: gpui::Stateful<gpui::Div>,
        act: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        row.on_click(cx.listener(move |s, _, window, cx| {
            cx.stop_propagation();
            window.focus(&s.focus, cx);
            s.close_more(cx);
            act(s, cx);
            cx.notify();
        }))
    }

    /// Open the menu, or close it.
    fn toggle_more(&mut self, cx: &mut Context<Self>) {
        // A press on the button of the menu it just closed only closes it.
        let dismissed = ui::just_dismissed(&mut self.more_dismissed, ());
        if self.more || dismissed {
            self.close_more(cx);
            return;
        }
        self.more = true;
        cx.notify();
    }

    /// Close the menu. Whether it was open.
    pub(super) fn close_more(&mut self, cx: &mut Context<Self>) -> bool {
        if !std::mem::take(&mut self.more) {
            return false;
        }
        cx.notify();
        true
    }
}
