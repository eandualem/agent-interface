use super::*;
use gpui::ClipboardItem;

impl Sheets {
    /// An open workbook's bar: back to the shelf, its title, the revision
    /// being read, and Copy values and Export on the right. The shelf has
    /// none; the section bar serves it.
    pub(super) fn toolbar(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let open = self.open.as_ref()?;
        let (t, c) = (tokens(), colors());
        let latest = open.record.current_revision_id == open.record.revision_id;
        let revision = open.record.revision_id.to_string();
        let label = format!("rev {}", &revision[..revision.len().min(8)]);
        let mut export = ui::action("sheet-export", "download", "Export")
            .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted))
            .on_click(cx.listener(|s, _, _, cx| {
                s.export_open = !s.export_open;
                cx.notify();
            }));
        if self.export_open {
            let mut menu = ui::menu()
                .absolute()
                .top(px(t.size.action + t.space.s4))
                .right_0()
                .id("sheet-export-menu")
                .occlude()
                .on_mouse_down_out(cx.listener(|s, _, _, cx| {
                    // Dismiss this menu without activating the underlying trigger.
                    cx.stop_propagation();
                    s.export_open = false;
                    cx.notify();
                }));
            for format in [Format::Json, Format::Xlsx, Format::Csv, Format::Tsv] {
                menu = menu.child(
                    ui::menu_item(
                        SharedString::from(format!("sheet-export-{}", format.name())),
                        None,
                        format.name(),
                        None,
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        cx.stop_propagation();
                        s.export_open = false;
                        s.export(format, cx);
                        cx.notify();
                    })),
                );
            }
            export = export
                .relative()
                .child(gpui::deferred(menu).with_priority(1));
        }
        Some(
            ui::view_toolbar()
                .child(
                    ui::back_button("sheets-back", "Sheets").on_click(cx.listener(
                        |s, _, _, cx| {
                            s.export_open = false;
                            if s.clean(cx) {
                                s.catalog(cx);
                            }
                        },
                    )),
                )
                .child(
                    ui::text(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c.text)
                            .font_weight(t.text.row_selected.weight()),
                        &t.text.row,
                    )
                    .child(open.record.title.clone()),
                )
                .child(ui::revision_stepper(
                    ui::revision_step("sheet-older", "chevron-left", true)
                        .on_click(cx.listener(|s, _, _, cx| s.load_history(None, cx))),
                    label,
                    latest,
                    ui::revision_step("sheet-newer", "chevron-right", !latest).on_click(
                        cx.listener(move |s, _, _, cx| {
                            if !latest {
                                s.latest(cx);
                            }
                        }),
                    ),
                ))
                .child(div().flex_1())
                .child(
                    ui::action(
                        "sheet-copy",
                        "copy",
                        if self.selection.is_some() {
                            "Copy selected values"
                        } else {
                            "Copy displayed values"
                        },
                    )
                    .on_click(cx.listener(|s, _, _, cx| s.copy(cx))),
                )
                .child(export),
        )
    }

    /// Bring the shelf or the open workbook up to date.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.open.is_some() {
            self.latest(cx);
        } else {
            self.catalog(cx);
        }
    }

    /// Whether a workbook is open rather than the shelf.
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub(super) fn catalog_body(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (t, c) = (tokens(), colors());
        let body = div().flex_1().min_h_0().flex().flex_col();
        let origin_key = super::super::seen::origin_key(self.source.identity());
        let pinned_flags: Vec<bool> = super::super::pins::lookup(&origin_key, |pins| {
            self.catalog
                .iter()
                .map(|record| pins.sheet(&record.sheet_id))
                .collect()
        });
        let seen_flags: Vec<(bool, bool)> = super::super::seen::lookup(&origin_key, |seen| {
            self.catalog
                .iter()
                .map(|record| seen.sheet(&record.revision_id, &record.sheet_id))
                .collect()
        });
        let mut records: Vec<_> = self
            .catalog
            .iter()
            .zip(pinned_flags)
            .zip(seen_flags)
            .map(|((record, pinned), (seen_revision, known_thing))| {
                let id = record.sheet_id.to_string();
                let order = shelf_order(pinned, seen_revision, &record.updated_at, &id);
                (order, seen_revision, known_thing, record)
            })
            .collect();
        records.sort_by(|(a, ..), (b, ..)| compare_shelf_order(a, b));
        let pinned = records.iter().take_while(|(order, ..)| order.0).count();
        let mut page = div();
        for (name, note, group) in [
            (
                "Pinned",
                "kept at the top until you unpin them",
                &records[..pinned],
            ),
            (
                "Workbooks",
                "unread first · newest updates first · read-only",
                &records[pinned..],
            ),
        ] {
            // Workbooks is drawn when empty only to say the shelf is.
            if group.is_empty() && (name == "Pinned" || pinned > 0) {
                continue;
            }
            let mut shelf = ui::shelf();
            for ((pinned, ..), seen_revision, known_thing, record) in group {
                shelf =
                    shelf.child(self.shelf_card(record, *pinned, *seen_revision, *known_thing, cx));
            }
            page = page
                .child(ui::group_label(
                    div()
                        .text_color(c.text_2)
                        .font_weight(t.text.row_selected.weight())
                        .child(name),
                    note,
                ))
                .child(shelf);
        }
        let mut list = ui::grouped_page("sheet-catalog", page);
        if self.catalog.is_empty() && !self.busy {
            list = list.child(
                ui::text(div().p(px(t.space.s12)).text_color(c.muted), &t.text.body)
                    .child("No Sheets yet. Ask an agent to publish a workbook."),
            );
        }
        body.child(list).into_any_element()
    }

    fn shelf_card(
        &self,
        record: &Record,
        pinned: bool,
        seen_revision: bool,
        known_thing: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let mut tags = Vec::new();
        if !seen_revision {
            let label = if known_thing { "updated" } else { "new" };
            tags.push(ui::tag(label, ui::Tone::Tag).into_any_element());
        }
        let tabs = record.tabs.len();
        let id = record.sheet_id.to_string();
        let record = record.clone();
        let card = SharedString::from(format!("sheet-{id}"));
        tags.push(
            ui::pin_button(SharedString::from(format!("sheet-pin-{id}")), pinned)
                .on_click(cx.listener(move |s, _, _, cx| {
                    cx.stop_propagation();
                    super::super::pins::toggle_sheet(s.source.identity(), &id, cx);
                }))
                .into_any_element(),
        );
        ui::shelf_card(
            card,
            "sheet",
            tags,
            record.title.clone(),
            record
                .agent_name
                .clone()
                .unwrap_or_else(|| record.author_name.clone()),
            format!(
                "{} ago",
                super::super::since(agent_interface_roster::views::epoch_seconds(
                    &record.updated_at
                ))
            ),
            format!("{tabs} {}", if tabs == 1 { "tab" } else { "tabs" }),
        )
        .on_click(cx.listener(move |s, _, _, cx| s.open_record(record.clone(), None, 0, 0, cx)))
    }

    fn load_history(&mut self, cursor: Option<String>, cx: &mut Context<Self>) {
        if !self.clean(cx) {
            return;
        }
        let Some((client, open)) = self.client.clone().zip(self.open.as_ref()) else {
            return;
        };
        let sheet = open.record.sheet_id.clone();
        let requested = cursor.clone();
        self.begin(cx);
        let work = cx
            .background_executor()
            .spawn(async move { client.history(&sheet, requested.as_deref()) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = false;
                match result {
                    Ok(page) => {
                        commit_cursor(&mut s.history_cursors, &s.history_cursor, &cursor);
                        s.history = Some(page);
                        s.history_cursor = cursor;
                    }
                    Err(e) => s.error = Some(e.message().into()),
                }
                if s.shown && s.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub(super) fn history_controls(&self, cx: &mut Context<Self>) -> gpui::Div {
        ui::view_toolbar()
            .child(
                ui::chip("sheet-history-back", "Back to cells", false).on_click(cx.listener(
                    |s, _, _, cx| {
                        if !s.busy {
                            s.history = None;
                            cx.notify();
                        }
                    },
                )),
            )
            .child(
                ui::chip("sheet-history-prev", "Previous", false).on_click(cx.listener(
                    |s, _, _, cx| {
                        if s.clean(cx)
                            && let Some(cursor) = s.history_cursors.last().cloned()
                        {
                            s.load_history(cursor, cx);
                        }
                    },
                )),
            )
            .child(
                ui::chip("sheet-history-next", "Next", false).on_click(cx.listener(
                    |s, _, _, cx| {
                        if s.clean(cx)
                            && let Some(next) =
                                s.history.as_ref().and_then(|p| p.next_cursor.clone())
                        {
                            s.load_history(Some(next), cx);
                        }
                    },
                )),
            )
    }
    pub(super) fn feedback_receipt_controls(
        &self,
        receipt: &FeedbackReceipt,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let receipt = receipt.clone();
        ui::view_toolbar()
            .h_auto()
            .flex_wrap()
            .child(format!("Last feedback: {}", receipt.delivery.message()))
            .child(
                ui::chip("sheet-feedback-receipt", "Copy feedback receipt", false).on_click(
                    cx.listener(move |_, _, _, cx| {
                        if let Ok(text) = serde_json::to_string_pretty(&receipt) {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                    }),
                ),
            )
    }
    pub(super) fn send_feedback(
        &mut self,
        conversation: Entity<Conversation>,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.pending.is_some() {
            conversation.update(cx, |c, cx| {
                c.complete(
                    index,
                    Outcome::Refused("Wait for the earlier message to finish.".into()),
                    cx,
                )
            });
            return;
        }
        let Some((client, open)) = self.client.as_ref().zip(self.open.as_ref()) else {
            conversation.update(cx, |c, cx| {
                c.complete(index, Outcome::Refused("No workbook is open.".into()), cx)
            });
            return;
        };
        match prepare_feedback(
            client,
            &open.record,
            &open.grid,
            self.selection,
            conversation.read(cx).text(index),
        ) {
            Ok(request) => self.submit(request, conversation.clone(), index, cx),
            Err(e) => conversation.update(cx, |c, cx| {
                c.complete(index, Outcome::Refused(e.message().into()), cx)
            }),
        }
    }
    fn export(&mut self, format: Format, cx: &mut Context<Self>) {
        if !self.clean(cx) {
            return;
        }
        let Some((client, open)) = self.client.clone().zip(self.open.as_ref()) else {
            return;
        };
        let sheet = open.record.sheet_id.clone();
        let revision = open.record.revision_id.clone();
        let tab = open.grid.tab_id.clone();
        let directory = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let picker =
            cx.prompt_for_new_path(&directory, Some(&format!("workbook.{}", format.name())));
        self.begin(cx);
        cx.spawn(async move |this, cx| {
            let path = match picker.await {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) => {
                    let _ = this.update(cx, |s, cx| {
                        s.busy = false;
                        if s.shown && s.visible.get() {
                            cx.notify();
                        }
                    });
                    return;
                }
                _ => {
                    let _ = this.update(cx, |s, cx| {
                        s.busy = false;
                        s.fail("Could not open the save dialog.", cx);
                    });
                    return;
                }
            };
            let worker = cx.background_executor().spawn(async move {
                use std::io::Write;
                let bytes = client
                    .export(&sheet, &revision, format, Some(&tab))
                    .map_err(|e| e.message())?;
                let mut file =
                    tempfile::NamedTempFile::new_in(path.parent().ok_or("Invalid destination.")?)
                        .map_err(|_| "Could not create export file.")?;
                file.write_all(&bytes.bytes)
                    .map_err(|_| "Could not write export file.")?;
                file.persist(&path)
                    .map_err(|_| "Could not finish saving export file.")?;
                Ok::<_, &str>(bytes.warnings)
            });
            let result = worker.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = false;
                match result {
                    Ok(warnings) => {
                        s.notice = Some(if !warnings.is_empty() {
                            format!("Exported with warnings: {}", warnings.join("; "))
                        } else if matches!(format, Format::Csv | Format::Tsv) {
                            "Exported one tab as values only.".into()
                        } else {
                            "Exported the displayed immutable revision.".into()
                        });
                    }
                    Err(e) => s.error = Some(e.into()),
                }
                if s.shown && s.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// Pinned workbooks lead, newest update first; then unread revisions, with
/// the newest update first in each group.
fn shelf_order(pinned: bool, seen: bool, updated: &str, id: &str) -> (bool, bool, f64, String) {
    (
        pinned,
        seen && !pinned,
        agent_interface_roster::views::epoch_seconds(updated)
            .filter(|time| time.is_finite())
            .unwrap_or(0.0),
        id.into(),
    )
}

fn compare_shelf_order(
    a: &(bool, bool, f64, String),
    b: &(bool, bool, f64, String),
) -> std::cmp::Ordering {
    b.0.cmp(&a.0)
        .then_with(|| a.1.cmp(&b.1))
        .then_with(|| b.2.total_cmp(&a.2))
        .then_with(|| a.3.cmp(&b.3))
}

pub(super) fn prepare_feedback(
    client: &Client,
    record: &Record,
    grid: &Grid,
    selection: Option<Selection>,
    text: &str,
) -> Result<Prepared, api::Error> {
    let anchor = selection.map(|selection| {
        let (rows, columns) = selection.bounds();
        Anchor {
            tab_id: grid.tab_id.clone(),
            row_ids: rows.map(|r| grid.rows[r].row_id.clone()).collect(),
            column_ids: columns.map(|c| grid.columns[c].column_id.clone()).collect(),
        }
    });
    let feedback = api::Feedback::operator(
        new_id(),
        record.revision_id.clone(),
        FeedbackKind::Feedback,
        text.into(),
        anchor,
    );
    client.prepare_feedback(&record.sheet_id, &feedback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unread_workbooks_lead_and_each_group_is_newest_first() {
        let mut rows = [
            shelf_order(false, true, "2026-10-28T12:00:00Z", "seen"),
            shelf_order(false, false, "2026-10-28T10:00:00Z", "older unread"),
            shelf_order(false, false, "2026-10-28T11:00:00Z", "newer unread"),
        ];
        rows.sort_by(compare_shelf_order);
        assert_eq!(
            rows.map(|row| row.3),
            ["newer unread", "older unread", "seen"]
        );
    }

    #[test]
    fn same_second_updates_preserve_fractional_order_before_id() {
        let mut rows = [
            shelf_order(false, false, "2026-10-28T12:00:00.123456Z", "a-older"),
            shelf_order(false, false, "2026-10-28T12:00:00.123457Z", "z-newer"),
            shelf_order(false, false, "2026-10-28T12:00:00.123457Z", "b-same-time"),
        ];
        rows.sort_by(compare_shelf_order);
        assert_eq!(rows.map(|row| row.3), ["b-same-time", "z-newer", "a-older"]);
    }

    #[test]
    fn pinned_workbooks_lead_newest_first_whether_read_or_not() {
        let mut rows = [
            shelf_order(false, false, "2026-10-28T13:00:00Z", "unread"),
            shelf_order(true, true, "2026-10-28T10:00:00Z", "older pinned read"),
            shelf_order(true, false, "2026-10-28T09:00:00Z", "oldest pinned unread"),
            shelf_order(true, true, "2026-10-28T11:00:00Z", "newer pinned read"),
            shelf_order(false, true, "2026-10-28T12:00:00Z", "read"),
        ];
        rows.sort_by(compare_shelf_order);
        assert_eq!(
            rows.map(|row| row.3),
            [
                "newer pinned read",
                "older pinned read",
                "oldest pinned unread",
                "unread",
                "read"
            ]
        );
    }
}
