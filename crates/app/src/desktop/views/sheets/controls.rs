use super::*;
use gpui::ClipboardItem;

impl Sheets {
    /// An open workbook's controls elevated into the shared top bar: revision
    /// stepper, origin, Copy values, Share, Export, and Chat. On the shelf,
    /// the list's sort, with the Share menu cleared.
    pub fn header_controls(&self, window: &Window, cx: &mut Context<Self>) -> Option<gpui::Div> {
        use super::super::listing;
        let Some(open) = self.open.as_ref() else {
            // The shelf shares nothing.
            self.share.update(cx, |share, cx| share.show(None, cx));
            // A slim list's search and choices are in the bar, before its sort.
            let mut controls = ui::toolbar_end();
            if self.width.slim() {
                let today = listing::today();
                let shown = listing::show(&self.entries(), &self.list, today);
                let choices = self.choices(&shown, today, cx);
                let label = match (&self.list.agent, self.list.shelf) {
                    (Some(agent), _) => agent.name.clone(),
                    (None, listing::Shelf::All) => "All sheets".into(),
                    (None, listing::Shelf::Changed) => "New and updated".into(),
                    (None, listing::Shelf::Archived) => "Archived".into(),
                };
                controls = controls
                    .child(listing::slim_find(self.find(window, cx)))
                    .child(listing::choices_button(
                        "sheets-choices",
                        label,
                        &self.list,
                        choices,
                        list,
                        cx,
                    ));
            }
            return Some(controls.child(listing::sort_button(
                "sheets-sort",
                &self.list,
                true,
                list,
                cx,
            )));
        };
        let (t, c) = (tokens(), colors());
        let latest = open.record.current_revision_id == open.record.revision_id;
        let revision = open.record.revision_id.to_string();
        let label = format!("rev {}", &revision[..revision.len().min(8)]);
        let shown = super::super::share_menu::Shown::Sheet {
            sheet_id: open.record.sheet_id.to_string(),
            revision_id: revision.clone(),
        };
        self.share
            .update(cx, |share, cx| share.show(Some(shown), cx));
        let mut export = ui::action("sheet-export", "download", "Export")
            .debug_selector(|| "sheet-export".into())
            .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted))
            .on_click(cx.listener(|s, _, window, cx| {
                window.focus(&s.focus, cx);
                // A press on the button of the menu it just closed only closes it.
                let dismissed = ui::just_dismissed(&mut s.export_dismissed, ());
                s.export_open = !s.export_open && !dismissed;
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
                    s.export_open = false;
                    s.export_dismissed = Some(((), std::time::Instant::now()));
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
                    .on_click(cx.listener(move |s, _, window, cx| {
                        cx.stop_propagation();
                        window.focus(&s.focus, cx);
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
            super::super::reader_bar::controls()
                .debug_selector(|| "sheet-header-controls".into())
                .min_w_0()
                .when(!latest, |end| {
                    end.child(
                        super::super::reader_bar::newest_pill("sheet-newest").on_click(
                            cx.listener(|s, _, window, cx| {
                                window.focus(&s.focus, cx);
                                s.latest(cx);
                            }),
                        ),
                    )
                })
                .child(ui::revision_stepper(
                    ui::revision_step("sheet-older", "chevron-left", true).on_click(cx.listener(
                        |s, _, window, cx| {
                            window.focus(&s.focus, cx);
                            s.load_history(None, cx);
                        },
                    )),
                    label,
                    latest,
                    ui::revision_step("sheet-newer", "chevron-right", !latest).on_click(
                        cx.listener(move |s, _, window, cx| {
                            window.focus(&s.focus, cx);
                            if !latest {
                                s.latest(cx);
                            }
                        }),
                    ),
                ))
                .child(
                    ui::icon_button("sheet-refresh", "refresh-cw")
                        .debug_selector(|| "sheet-refresh".into())
                        .on_click(cx.listener(|s, _, window, cx| {
                            window.focus(&s.focus, cx);
                            s.refresh(cx);
                        })),
                )
                .children(super::super::share_menu::origin_line(
                    open.record.origin.as_ref(),
                ))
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
                    .debug_selector(|| "sheet-copy".into())
                    .on_click(cx.listener(|s, _, window, cx| {
                        window.focus(&s.focus, cx);
                        s.copy(cx);
                    })),
                )
                .child(self.share.clone())
                .child(export)
                // Revision history hides the conversation.
                .when(self.history.is_none(), |end| {
                    end.child(
                        self.conversation
                            .update(cx, |conversation, cx| conversation.toggle_button(cx)),
                    )
                }),
        )
    }

    /// The open workbook's title and writer, for the reader's bar.
    pub fn opened(&self) -> Option<(String, String)> {
        let open = self.open.as_ref()?;
        Some((open.record.title.clone(), who(&open.record).to_owned()))
    }

    /// Bring the shelf or the open workbook up to date.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.open.is_some() {
            self.latest(cx);
        } else {
            // Previews that could not be read are tried again.
            self.previews
                .retain(|_, read| !matches!(read, super::PreviewRead::Failed));
            self.catalog(cx);
        }
    }

    /// Whether a workbook is open rather than the shelf.
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Whether the archive question is showing, which Escape closes first.
    pub fn is_asking(&self) -> bool {
        self.asking.is_some()
    }

    /// Each workbook as the list shows it, with what this person pinned,
    /// archived and opened.
    fn entries(&self) -> Vec<super::super::listing::Entry> {
        use super::super::{archive, listing};
        let origin_key = super::super::seen::origin_key(self.source.identity());
        let flags: Vec<(bool, bool)> = super::super::pins::lookup(&origin_key, |pins| {
            archive::lookup(&origin_key, |archived| {
                self.catalog
                    .iter()
                    .map(|record| {
                        (
                            pins.sheet(&record.sheet_id),
                            archived.has(archive::Kind::Sheet, &record.sheet_id),
                        )
                    })
                    .collect()
            })
        });
        let seen: Vec<(bool, bool)> = super::super::seen::lookup(&origin_key, |seen| {
            self.catalog
                .iter()
                .map(|record| seen.sheet(&record.revision_id, &record.sheet_id))
                .collect()
        });
        self.catalog
            .iter()
            .zip(flags)
            .zip(seen)
            .map(|((record, (pinned, archived)), (seen_revision, known))| {
                let rows: usize = record.tabs.iter().map(|tab| tab.row_count).sum();
                listing::Entry {
                    key: record.sheet_id.to_string(),
                    title: record.title.clone(),
                    who: who(record).to_owned(),
                    author: record.author_id.clone(),
                    at: agent_interface_roster::views::epoch_seconds(&record.updated_at)
                        .filter(|at| at.is_finite())
                        .unwrap_or(0.0),
                    tag: (!seen_revision).then_some(if known { "updated" } else { "new" }),
                    pinned,
                    archived,
                    rows: Some(rows),
                    about: tab_names(record),
                    line: listing::one_line(record.description.as_deref()),
                    detail: [
                        format!("{rows} {}", if rows == 1 { "row" } else { "rows" }),
                        tab_names(record),
                    ]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · "),
                }
            })
            .collect()
    }

    pub(super) fn catalog_body(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use super::super::listing;
        let today = listing::today();
        let entries = self.entries();
        let shown = listing::show(&entries, &self.list, today);
        self.read_previews(&entries, cx);
        let slim = self.width.slim();
        let mut scroll = listing::page("sheet-catalog", &self.reveal, slim);
        if !shown.pinned.is_empty() {
            let cards = shown
                .pinned
                .iter()
                .map(|&i| {
                    let focused = self.list.cursor.as_deref() == Some(entries[i].key.as_str());
                    self.card(&self.catalog[i], &entries[i], focused, slim, today, cx)
                        .into_any_element()
                })
                .collect();
            scroll =
                scroll
                    .child(listing::head("Pinned"))
                    .child(listing::grid(&self.width, 3, cards));
        }
        // A writer's own sheets need no writer on each line.
        let writer = !slim && self.list.agent.is_none();
        for (heading, rows) in &shown.groups {
            let rows = rows
                .iter()
                .enumerate()
                .map(|(n, &i)| {
                    let focused = self.list.cursor.as_deref() == Some(entries[i].key.as_str());
                    self.list_row(
                        &self.catalog[i],
                        &entries[i],
                        n == 0,
                        focused,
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
            scroll = scroll.child(listing::nothing(shown.nothing(&self.list, "No sheets yet")));
        }
        // A slim list's search and choices are in the bar.
        let side = (!slim).then(|| {
            let choices = self.choices(&shown, today, cx);
            listing::side(self.find(window, cx), choices)
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .relative()
            .child(listing::body(&self.width, &cx.entity(), list, side, scroll))
            .children(
                self.asking
                    .clone()
                    .map(|(id, title)| self.question(id, title, cx)),
            )
            .into_any_element()
    }

    /// The list's search field.
    fn find(&self, window: &Window, cx: &gpui::App) -> gpui::Div {
        super::super::listing::find(
            &self.search,
            "Find a sheet",
            self.search.read(cx).focus.is_focused(window),
            cx,
        )
    }

    /// The shelves, then the writers.
    fn choices(
        &self,
        shown: &super::super::listing::Shown,
        today: chrono::NaiveDate,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        use super::super::listing::{self, Pick, Shelf};
        let filter = &self.list;
        let shelf = |shelf: Shelf| filter.agent.is_none() && filter.shelf == shelf;
        let mut choices: Vec<gpui::AnyElement> = [
            ("sheets-all", "layers", "All sheets", Shelf::All),
            (
                "sheets-changed",
                "sparkles",
                "New and updated",
                Shelf::Changed,
            ),
            ("sheets-archived", "archive", "Archived", Shelf::Archived),
        ]
        .into_iter()
        .map(|(id, glyph, label, choice)| {
            listing::choice(id, Some(glyph), label, shelf(choice))
                .when(choice == Shelf::Changed && shown.changed, |el| {
                    el.child(ui::dot(colors().accent))
                })
                .on_click(cx.listener(move |s, _, _, cx| s.pick(Pick::Shelf(choice), cx)))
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
                    SharedString::from(format!("sheets-writer-{}", agent.id)),
                    agent,
                    *at,
                    today,
                    filter.chose(agent),
                )
                .on_click(cx.listener(move |s, _, _, cx| s.pick(Pick::Writer(chosen.clone()), cx)))
                .into_any_element(),
            );
        }
        choices
    }

    fn pick(&mut self, pick: super::super::listing::Pick, cx: &mut Context<Self>) {
        self.list.pick(pick);
        self.asking = None;
        self.reveal.to_top();
        cx.notify();
    }

    /// The list's keys: arrows move over cards then rows, Enter opens,
    /// P pins or unpins and / goes to the search; an open menu has them
    /// first. Whether the key was used.
    pub(in crate::desktop::views) fn list_key(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use super::super::listing;
        if key.modifiers.modified()
            || self.open.is_some()
            || self.history.is_some()
            || self.asking.is_some()
        {
            return false;
        }
        if self.list.menu_key(key) {
            cx.notify();
            return true;
        }
        if key.key == "/" {
            let focus = self.search.read(cx).focus.clone();
            window.focus(&focus, cx);
            cx.notify();
            return true;
        }
        let entries = self.entries();
        let shown = listing::show(&entries, &self.list, listing::today());
        let order: Vec<&str> = shown.order().map(|i| entries[i].key.as_str()).collect();
        let cursor = self.list.cursor.clone();
        // Only an item the list shows takes a key: one filtered or archived
        // out of sight keeps the cursor but nothing acts on it.
        let current = cursor
            .as_deref()
            .filter(|cursor| order.contains(cursor))
            .and_then(|cursor| entries.iter().position(|entry| entry.key == cursor));
        match key.key.as_str() {
            "down" | "up" => {
                self.list.cursor = listing::step(
                    &order,
                    cursor.as_deref(),
                    if key.key == "up" { -1 } else { 1 },
                );
                self.reveal.request();
            }
            "enter" => {
                let Some(i) = current else {
                    return false;
                };
                let record = self.catalog[i].clone();
                self.open_record(record, None, 0, 0, cx);
            }
            "p" => {
                // An archived workbook keeps its pin as it was.
                let Some(i) = current.filter(|&i| !entries[i].archived) else {
                    return false;
                };
                super::super::pins::toggle_sheet(self.source.identity(), &entries[i].key, cx);
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// A workbook's line: what `listing::line` shows, its actions over its
    /// end, and a click that opens it.
    #[allow(clippy::too_many_arguments)]
    fn list_row(
        &self,
        record: &Record,
        entry: &super::super::listing::Entry,
        first: bool,
        focused: bool,
        writer: bool,
        today: chrono::NaiveDate,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        use super::super::listing;
        let group = SharedString::from(format!("sheet-row-{}", entry.key));
        let open = record.clone();
        listing::row(group.clone(), focused, first)
            .children(focused.then(|| self.reveal.mark()))
            .children(listing::line(self, entry, today, writer, cx))
            .child(listing::overlay(
                group,
                focused,
                self.actions(record, entry, "row", cx),
                false,
            ))
            .on_click(cx.listener(move |s, event: &gpui::ClickEvent, _, cx| {
                s.open_unless_dragged(&open, event, cx)
            }))
    }

    /// Open `record` on a click, unless the press selected its words.
    fn open_unless_dragged(
        &mut self,
        record: &Record,
        event: &gpui::ClickEvent,
        cx: &mut Context<Self>,
    ) {
        if !self.text_selection.borrow().dragged(event) {
            self.open_record(record.clone(), None, 0, 0, cx);
        }
    }

    /// Pin or unpin, and archive (which asks first); Restore once archived.
    fn actions(
        &self,
        record: &Record,
        entry: &super::super::listing::Entry,
        place: &'static str,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Stateful<gpui::Div>> {
        use super::super::listing;
        let id = entry.key.clone();
        if entry.archived {
            return vec![
                listing::restore_action("sheet", place, &id).on_click(cx.listener(
                    move |s, _, _, cx| {
                        cx.stop_propagation();
                        super::super::archive::set(
                            s.source.identity(),
                            super::super::archive::Kind::Sheet,
                            &id,
                            false,
                            cx,
                        );
                    },
                )),
            ];
        }
        let (pin, ask) = (id.clone(), (id.clone(), record.title.clone()));
        vec![
            listing::pin_action("sheet", place, &id, entry.pinned).on_click(cx.listener(
                move |s, _, _, cx| {
                    cx.stop_propagation();
                    super::super::pins::toggle_sheet(s.source.identity(), &pin, cx);
                },
            )),
            listing::action(
                SharedString::from(format!("sheet-{place}-archive-{id}")),
                "archive",
                "Archive",
            )
            .on_click(cx.listener(move |s, _, _, cx| {
                cx.stop_propagation();
                s.asking = Some(ask.clone());
                cx.notify();
            })),
        ]
    }

    /// A pinned workbook's card: its title and tag, its first rows, then
    /// who keeps it and when it was written. In a slim list, on its side,
    /// its rows smaller beside the title.
    fn card(
        &self,
        record: &Record,
        entry: &super::super::listing::Entry,
        focused: bool,
        slim: bool,
        today: chrono::NaiveDate,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        use super::super::listing;
        let (t, c) = (tokens(), colors());
        let id = SharedString::from(format!("sheet-card-{}", entry.key));
        let open = record.clone();
        // Its words are selected in the order they are read: on its side
        // the rows come before the title, otherwise between it and the
        // footer.
        let preview = slim.then(|| self.preview(record, listing::SLIM_SCALE, cx));
        let title = div()
            .flex()
            .gap(px(t.space.s8))
            .child(
                ui::text(div().min_w_0().text_color(c.text), &t.text.workspace)
                    // On its side the title has two lines, as a document's has.
                    .when(slim, |el| {
                        el.line_height(gpui::relative(listing::TITLE_LEADING))
                            .line_clamp(2)
                    })
                    .when(!slim, |el| {
                        el.overflow_hidden().text_ellipsis().whitespace_nowrap()
                    })
                    .child(super::super::selection::row_text(self, &entry.title, cx)),
            )
            .children(entry.tag.map(listing::tag));
        let preview = preview.unwrap_or_else(|| self.preview(record, 1.0, cx));
        let footer = listing::footer(self, entry, today, false, cx);
        let card = listing::card(id.clone(), focused).children(focused.then(|| self.reveal.mark()));
        let card = if slim {
            card.h(px(t.size.list_slim_card))
                .flex_row()
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(t.size.list_slim_cover))
                        .h_full()
                        .overflow_hidden()
                        .border_r(px(t.size.hairline))
                        .border_color(ui::rule())
                        .child(preview),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .justify_between()
                        .gap(px(t.space.s6))
                        .pt(px(t.space.s10))
                        .px(px(t.space.s12))
                        .pb(px(t.space.s10))
                        .child(title.items_start())
                        .child(footer),
                )
        } else {
            card.child(
                title
                    .items_center()
                    .pt(px(t.space.s12))
                    .px(px(t.space.s14))
                    .pb(px(t.space.s10)),
            )
            .child(preview)
            .child(footer.h(px(t.size.list_group)).px(px(t.space.s14)))
        };
        card.child(listing::overlay(
            id,
            focused,
            self.actions(record, entry, "card", cx),
            true,
        ))
        .on_click(cx.listener(move |s, event: &gpui::ClickEvent, _, cx| {
            s.open_unless_dragged(&open, event, cx)
        }))
    }

    /// The first tab's header and first rows at `scale`, once they are read:
    /// the first column in the text colour, a column of numbers to the
    /// right; a short column as wide as its words, the room left to the
    /// longer ones.
    fn preview(&self, record: &Record, scale: f32, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let at = |size: f32| px(size * scale);
        let key = (record.sheet_id.to_string(), record.revision_id.to_string());
        let mut frame = div()
            .flex()
            .flex_col()
            .h(at(t.size.list_preview_row * PREVIEW_ROWS as f32));
        // What it says before or instead of the rows is read at its own size.
        let note = |text: &'static str| {
            ui::text(
                div()
                    .flex()
                    .items_center()
                    .min_h(px(t.size.list_preview_row))
                    .py(px(t.space.s4))
                    .px(px(t.space.s14))
                    .text_color(c.faint),
                &t.text.meta,
            )
            .child(text)
        };
        match self.previews.get(&key) {
            Some(super::PreviewRead::Shown(preview)) => {
                let widths = columns(preview, t.text.meta.size);
                let line = |cells: &[String], head: bool| {
                    let mut line = div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(at(t.space.s12))
                        .h(at(t.size.list_preview_row))
                        .px(at(t.space.s14))
                        .border_b(px(t.size.hairline))
                        .border_color(ui::rule())
                        .whitespace_nowrap()
                        .text_size(at(t.text.meta.size))
                        .font_weight(t.text.meta.weight());
                    for (index, cell) in cells.iter().enumerate() {
                        let number = index > 0 && preview.numeric.get(index) == Some(&true);
                        let column = widths.get(index).copied().unwrap_or(Column::LONG);
                        line =
                            line.child(
                                div()
                                    .flex_grow(column.grow)
                                    .flex_shrink(column.shrink)
                                    .flex_basis(at(column.basis))
                                    .min_w(at(column.least))
                                    .flex()
                                    .when(number, |el| el.justify_end())
                                    .text_color(match (head, index) {
                                        (true, _) => c.muted,
                                        (false, 0) => c.text,
                                        (false, _) => c.text_2,
                                    })
                                    .child(
                                        div().min_w_0().overflow_hidden().text_ellipsis().child(
                                            super::super::selection::row_text(self, cell, cx),
                                        ),
                                    ),
                            );
                    }
                    line
                };
                if let Some(header) = &preview.header {
                    frame = frame.child(line(header, true));
                }
                for row in &preview.rows {
                    frame = frame.child(line(row, false));
                }
            }
            Some(super::PreviewRead::Failed) => {
                // The read is never tried again on its own: this line is the way.
                frame = frame.child(
                    note("Could not read. Try again")
                        .id(SharedString::from(format!("sheet-preview-retry-{}", key.0)))
                        .cursor_pointer()
                        .text_color(c.muted)
                        .hover(|el| el.text_color(colors().text))
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|s, _, _, cx| {
                            cx.stop_propagation();
                            s.refresh(cx);
                        })),
                );
            }
            _ => frame = frame.child(note("Reading…")),
        }
        frame
    }

    /// Read the first rows of each pinned workbook not archived whose
    /// revision has none yet, once, whether or not its card shows now: a
    /// search cleared shows it again without reading it again. Only those
    /// workbooks' current revisions are kept.
    fn read_previews(&mut self, entries: &[super::super::listing::Entry], cx: &mut Context<Self>) {
        let pinned: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.pinned && !entry.archived)
            .map(|(i, _)| i)
            .collect();
        let current: std::collections::HashSet<(String, String)> = pinned
            .iter()
            .map(|&i| {
                let record = &self.catalog[i];
                (record.sheet_id.to_string(), record.revision_id.to_string())
            })
            .collect();
        self.previews.retain(|key, _| current.contains(key));
        let Some(client) = self.client.clone() else {
            return;
        };
        let mut jobs = Vec::new();
        for i in pinned {
            let record = &self.catalog[i];
            let key = (record.sheet_id.to_string(), record.revision_id.to_string());
            if self.previews.contains_key(&key) {
                continue;
            }
            // A workbook with no tab has no rows to show.
            let Some(tab) = record.tabs.first() else {
                self.previews
                    .insert(key, super::PreviewRead::Shown(Preview::default()));
                continue;
            };
            self.previews
                .insert(key.clone(), super::PreviewRead::Reading);
            let query = RangeQuery {
                sheet_id: record.sheet_id.clone(),
                revision_id: record.revision_id.clone(),
                tab_id: tab.tab_id.clone(),
                row_offset: 0,
                row_limit: PREVIEW_ROWS,
                column_offset: 0,
                column_limit: 4,
                order: Order::View,
            };
            jobs.push((key, tab.view.header_row_id.clone(), query));
        }
        if jobs.is_empty() {
            return;
        }
        // Previews are read one at a time, so a workbook the person opens
        // never waits behind a crowd of them on the background threads.
        cx.spawn(async move |this, cx| {
            for (key, header_row, query) in jobs {
                let client = client.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move { client.range(&query) })
                    .await;
                let applied = this.update(cx, |s, cx| {
                    // A result for a revision no longer shown is dropped.
                    let Some(entry) = s.previews.get_mut(&key) else {
                        return;
                    };
                    *entry = match result {
                        Ok(grid) => {
                            let line = |row: &Row| {
                                grid.columns
                                    .iter()
                                    .map(|column| {
                                        grid.cell(&row.row_id, &column.column_id)
                                            .map(|cell| cell.display.clone())
                                            .unwrap_or_default()
                                    })
                                    .collect::<Vec<_>>()
                            };
                            let headed = header_row.as_ref().is_some_and(|header| {
                                grid.rows.first().is_some_and(|row| &row.row_id == header)
                            });
                            let header = headed.then(|| line(&grid.rows[0]));
                            let body = &grid.rows[usize::from(headed)..];
                            let body = &body[..body.len().min(PREVIEW_ROWS - 1)];
                            // A column is numbers when each of its cells shown is one.
                            let numeric = grid
                                .columns
                                .iter()
                                .map(|column| {
                                    !body.is_empty()
                                        && body.iter().all(|row| {
                                            grid.cell(&row.row_id, &column.column_id).is_some_and(
                                                |cell| matches!(cell.value, Value::Number(_)),
                                            )
                                        })
                                })
                                .collect();
                            super::PreviewRead::Shown(Preview {
                                header,
                                rows: body.iter().map(line).collect(),
                                numeric,
                            })
                        }
                        Err(_) => super::PreviewRead::Failed,
                    };
                    if s.shown && s.visible.get() {
                        cx.notify();
                    }
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The question before a workbook is archived.
    fn question(
        &self,
        id: String,
        title: String,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        use super::super::listing;
        listing::question(
            format!("Archive “{title}”?"),
            "It keeps every row and its history, and agents can still write to it. Restore it from Archived.",
            ui::button("sheet-archive-cancel", "Cancel", ui::Button::Secondary).on_click(
                cx.listener(|s, _, _, cx| {
                    s.asking = None;
                    cx.notify();
                }),
            ),
            ui::button(
                "sheet-archive-confirm",
                "Archive sheet",
                ui::Button::Primary,
            )
            .on_click(cx.listener(move |s, _, _, cx| {
                s.asking = None;
                super::super::archive::set(
                    s.source.identity(),
                    super::super::archive::Kind::Sheet,
                    &id,
                    true,
                    cx,
                );
                cx.notify();
            })),
        )
    }

    pub(super) fn load_history(&mut self, cursor: Option<String>, cx: &mut Context<Self>) {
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
                if s.follow_link(cx) {
                    return;
                }
                s.sync_conversation(cx);
                if s.shown && s.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub(super) fn history_controls(&self, cx: &mut Context<Self>) -> gpui::Div {
        ui::view_toolbar()
            .px_0()
            .child(
                ui::chip("sheet-history-back", "Back to cells", false).on_click(cx.listener(
                    |s, _, _, cx| {
                        if !s.busy {
                            s.history = None;
                            s.sync_conversation(cx);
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
            .px_0()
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
        let (text, req_id_str, captured_draft_gen, preserved_rev) = {
            let conv = conversation.read(cx);
            (
                conv.text(index).to_owned(),
                conv.request_id(index).to_owned(),
                conv.captured_draft_gen(index),
                conv.preserved_revision(index)
                    .map(|(id, label)| (id.to_owned(), label.map(ToOwned::to_owned))),
            )
        };
        let current_rev = open.record.revision_id.to_string();
        if let Some((orig_rev, orig_label)) = preserved_rev
            && orig_rev != current_rev
        {
            let shown = orig_label.unwrap_or_else(|| short_revision_label(&orig_rev));
            conversation.update(cx, |c, cx| {
                c.complete(
                    index,
                    Outcome::Refused(format!(
                        "This draft was written on {shown}. Open that revision from History, or click Edit to send it on the current revision."
                    )),
                    cx,
                )
            });
            return;
        }
        let Some(request_id) = Id::parse(&req_id_str) else {
            conversation.update(cx, |c, cx| {
                c.complete(
                    index,
                    Outcome::Refused("Invalid feedback request ID.".into()),
                    cx,
                )
            });
            return;
        };
        let anchor_label = self.anchor(open);
        match prepare_feedback_with_id(
            client,
            &open.record,
            &open.grid,
            self.selection,
            &text,
            request_id,
        ) {
            Ok((request, anchor)) => {
                let identity = self.source.identity().clone();
                let sheet_id = open.record.sheet_id.to_string();
                let observed_revision_id = open.record.revision_id.to_string();
                let key = DraftKey::Discussion(DiscussionKey::Artifact {
                    kind: ConversationKind::Sheet,
                    id: sheet_id.clone(),
                });
                self.pending_meta = Some(PendingMeta {
                    profile_id: identity.profile_id.clone(),
                    key,
                    outgoing: Outgoing {
                        request_id: req_id_str,
                        origin: Origin::from_identity(&identity),
                        was_uncertain: false,
                        replay_conflicted: false,
                        refused_reason: None,
                        payload: OutgoingPayload::SheetFeedback {
                            sheet_id,
                            observed_revision_id: observed_revision_id.clone(),
                            text: text.clone(),
                            anchor: anchor.as_ref().map(PersistedSheetAnchor::from_anchor),
                            anchor_label,
                        },
                    },
                    captured_draft_gen,
                });
                self.submit(request, conversation.clone(), index, cx)
            }
            Err(e) => conversation.update(cx, |c, cx| {
                c.complete(index, Outcome::Refused(e.message().into()), cx)
            }),
        }
    }
    pub(super) fn export(&mut self, format: Format, cx: &mut Context<Self>) {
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
                        if !s.follow_link(cx) {
                            s.sync_conversation(cx);
                            if s.shown && s.visible.get() {
                                cx.notify();
                            }
                        }
                    });
                    return;
                }
                _ => {
                    let _ = this.update(cx, |s, cx| {
                        s.busy = false;
                        s.sync_conversation(cx);
                        s.fail("Could not open the save dialog.", cx);
                        s.follow_link(cx);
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
                if s.follow_link(cx) {
                    return;
                }
                s.sync_conversation(cx);
                if s.shown && s.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// How many lines a pinned workbook's card reads: its header and five rows.
const PREVIEW_ROWS: usize = 6;

/// The width of an average character of the interface's font, as a share
/// of its size.
const CHAR_WIDTH: f32 = 0.56;

/// How a column of a card's rows takes the card's width, in points at full
/// size.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Column {
    grow: f32,
    shrink: f32,
    basis: f32,
    /// Its heading's width.
    least: f32,
}

impl Column {
    /// A long column with nothing known of it: an even share of the room.
    const LONG: Self = Self {
        grow: 1.0,
        shrink: 1.0,
        basis: 0.0,
        least: 0.0,
    };
}

/// How each of `preview`'s columns takes the card's width, its words `size`
/// points high: a column of at most 21 characters first or 15 after is as
/// wide as its longest, and only the first gives way on a narrow card; a
/// longer one shares the room left by its length. None is narrower than
/// its heading.
fn columns(preview: &Preview, size: f32) -> Vec<Column> {
    let lines = || preview.header.iter().chain(&preview.rows);
    let chars = |text: &String| text.chars().count() as f32 * size * CHAR_WIDTH;
    let count = lines().map(Vec::len).max().unwrap_or(0);
    (0..count)
        .map(|i| {
            let longest = lines()
                .filter_map(|line| line.get(i))
                .map(|cell| cell.chars().count())
                .max()
                .unwrap_or(0);
            let least = preview
                .header
                .as_ref()
                .and_then(|header| header.get(i))
                .map_or(0.0, chars);
            if longest <= if i == 0 { 21 } else { 15 } {
                Column {
                    grow: 0.0,
                    shrink: if i == 0 { 1.0 } else { 0.0 },
                    basis: longest as f32 * size * CHAR_WIDTH + tokens().space.s6,
                    least,
                }
            } else {
                Column {
                    grow: (longest as f32 / 8.0).min(5.0),
                    shrink: 1.0,
                    basis: 0.0,
                    least,
                }
            }
        })
        .collect()
}

/// The Sheets list's filter, for the list's shared controls.
fn list(sheets: &mut Sheets) -> &mut super::super::listing::Filter {
    &mut sheets.list
}

/// Who keeps a workbook: its owner's current name, or the one it had.
fn who(record: &Record) -> &str {
    record.agent_name.as_deref().unwrap_or(&record.author_name)
}

/// A workbook's tab names, which its search matches and its time's tip says.
fn tab_names(record: &Record) -> String {
    record
        .tabs
        .iter()
        .map(|tab| tab.name.as_str())
        .collect::<Vec<_>>()
        .join(" · ")
}

#[cfg(test)]
pub(super) fn prepare_feedback(
    client: &Client,
    record: &Record,
    grid: &Grid,
    selection: Option<Selection>,
    text: &str,
) -> Result<Prepared, api::Error> {
    prepare_feedback_with_id(client, record, grid, selection, text, new_id()).map(|(req, _)| req)
}

fn prepare_feedback_with_id(
    client: &Client,
    record: &Record,
    grid: &Grid,
    selection: Option<Selection>,
    text: &str,
    request_id: Id,
) -> Result<(Prepared, Option<Anchor>), api::Error> {
    let anchor = selection.map(|selection| {
        let (rows, columns) = selection.bounds();
        Anchor {
            tab_id: grid.tab_id.clone(),
            row_ids: rows.map(|r| grid.rows[r].row_id.clone()).collect(),
            column_ids: columns.map(|c| grid.columns[c].column_id.clone()).collect(),
        }
    });
    let feedback = api::Feedback::operator(
        request_id,
        record.revision_id.clone(),
        FeedbackKind::Feedback,
        text.into(),
        anchor.clone(),
    );
    client
        .prepare_feedback(&record.sheet_id, &feedback)
        .map(|prepared| (prepared, anchor))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_columns_take_their_words_and_long_ones_the_room() {
        let cells = |cells: &[&str]| cells.iter().map(|cell| (*cell).to_owned()).collect();
        let preview = Preview {
            header: Some(cells(&["Name", "Notes", "Count"])),
            rows: vec![cells(&[
                "Alpha project",
                "A longer note that reads as prose",
                "12",
            ])],
            numeric: vec![false, false, true],
        };
        let columns = columns(&preview, 10.0);
        let (name, notes, count) = (columns[0], columns[1], columns[2]);
        // Short ones are as wide as their longest words, the first giving way.
        assert_eq!((name.grow, name.shrink), (0.0, 1.0));
        assert_eq!((count.grow, count.shrink), (0.0, 0.0));
        assert!(name.basis > count.basis);
        // The long one shares the rest, never narrower than its heading.
        assert!(notes.grow > 0.0 && notes.basis == 0.0);
        assert!(notes.least > 0.0);
    }
}
