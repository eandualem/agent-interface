use super::*;
use gpui::ClipboardItem;

impl Sheets {
    /// An open workbook's controls elevated into the shared top bar: revision
    /// stepper, origin, Copy values, Share, Export, and Chat. On the shelf this
    /// clears the Share menu and returns `None`.
    pub fn header_controls(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let Some(open) = self.open.as_ref() else {
            // The shelf shares nothing.
            self.share.update(cx, |share, cx| share.show(None, cx));
            return None;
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
            ui::toolbar_end()
                .debug_selector(|| "sheet-header-controls".into())
                .min_w_0()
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
            .map(
                |((record, (pinned, archived)), (seen_revision, known))| listing::Entry {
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
                    rows: Some(record.tabs.iter().map(|tab| tab.row_count).sum()),
                    about: tab_names(record),
                    line: listing::one_line(record.description.as_deref()),
                },
            )
            .collect()
    }

    pub(super) fn catalog_body(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use super::super::listing;
        let entries = self.entries();
        let shown = listing::show(&entries, &self.list);
        self.read_previews(&shown.pinned, cx);
        let mut page = div();
        if !shown.pinned.is_empty() {
            let cards = shown
                .pinned
                .iter()
                .map(|&i| {
                    let focused = self.list.cursor.as_deref() == Some(entries[i].key.as_str());
                    self.card(&self.catalog[i], &entries[i], focused, cx)
                        .into_any_element()
                })
                .collect();
            page = page
                .child(listing::label(
                    "Pinned",
                    "kept at the top until you unpin them",
                ))
                .child(listing::grid(&self.width, cards));
        }
        let (name, note) = if self.list.archived {
            (
                "Archived by you",
                "every row is kept; restore any of them".to_owned(),
            )
        } else if shown.filtered {
            (
                "All sheets",
                format!("{} of {} shown", shown.rows.len(), shown.total),
            )
        } else {
            (
                "All sheets",
                format!(
                    "{} {}, newest writing first",
                    shown.total,
                    if shown.total == 1 { "sheet" } else { "sheets" }
                ),
            )
        };
        page = page.child(listing::label(name, note)).child(self.table(
            &entries,
            &shown,
            self.search.read(cx).focus.is_focused(window),
            cx,
        ));
        let list = listing::page("sheet-catalog", page, &self.reveal).relative();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .relative()
            .child(list)
            .child(ui::column_footer(
                &[
                    ("↵", "open"),
                    ("P", "pin or unpin"),
                    ("/", "find"),
                    ("esc", "sessions and all views"),
                ],
                "A sheet is never hidden or archived because of its age. Archiving always asks first.",
            ))
            .children(self.asking.clone().map(|(id, title)| self.question(id, title, cx)))
            .into_any_element()
    }

    /// The list's keys: arrows move over cards then rows, Enter opens,
    /// P pins or unpins and / goes to the search. Whether the key was used.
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
        if key.key == "/" {
            let focus = self.search.read(cx).focus.clone();
            window.focus(&focus, cx);
            self.reveal.request_search();
            cx.notify();
            return true;
        }
        let entries = self.entries();
        let shown = listing::show(&entries, &self.list);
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

    /// The table under its toolbar: search, a chip per agent, new or
    /// updated, and the archived ones.
    fn table(
        &self,
        entries: &[super::super::listing::Entry],
        shown: &super::super::listing::Shown,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use super::super::listing::{self, Column, Part};
        let toolbar = listing::toolbar().child(listing::toolbar_search(
            &self.search,
            "Find a sheet",
            focused,
            &self.reveal,
            cx,
        ));
        let mut chips = listing::chips().child(
            listing::filter_chip(
                "sheets-all-agents",
                "All agents",
                shown.total,
                self.list.agent.is_none(),
            )
            .on_click(cx.listener(|s, _, _, cx| {
                s.list.agent = None;
                cx.notify();
            })),
        );
        let (agents, folded) = shown.chips(&self.list);
        for (agent, count) in agents {
            let pick = agent.clone();
            chips = chips.child(
                listing::filter_chip(
                    SharedString::from(format!("sheets-agent-chip-{}", agent.id)),
                    agent.name.clone(),
                    *count,
                    self.list.agent.as_ref() == Some(agent),
                )
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.list.agent = Some(pick.clone());
                    cx.notify();
                })),
            );
        }
        if folded > 0 || self.list.every_agent {
            chips = chips.child(listing::fold_chip("sheets-more-agents", folded).on_click(
                cx.listener(|s, _, _, cx| {
                    s.list.every_agent = !s.list.every_agent;
                    cx.notify();
                }),
            ));
        }
        chips = chips.child(
            listing::filter_chip(
                "sheets-changed",
                "New or updated",
                shown.changed,
                self.list.changed,
            )
            .on_click(cx.listener(|s, _, _, cx| {
                s.list.changed = !s.list.changed;
                cx.notify();
            })),
        );
        let buttons = ui::toolbar_end().child(
            listing::archived_button("sheets-archived", shown.archived, self.list.archived)
                .on_click(cx.listener(|s, _, _, cx| {
                    s.list.archived = !s.list.archived;
                    s.asking = None;
                    cx.notify();
                })),
        );
        let compact = self.width.compact();
        let toolbar = listing::filters(toolbar, chips, buttons, compact);
        let mut table = listing::table(&self.width, &cx.entity()).child(toolbar);
        if shown.rows.is_empty() {
            let (title, line) = listing::empty_reason(
                shown,
                self.list.archived,
                "sheet",
                "Ask an agent to publish a workbook.",
            );
            return table.child(listing::empty(title, line));
        }
        let sort = self.list.sort;
        let mut header = listing::header_row();
        for (id, name, column, part) in [
            ("sheets-sort-title", "SHEET", Column::Title, Part::Name),
            ("sheets-sort-who", "KEPT BY", Column::Who, Part::Who),
            ("sheets-sort-rows", "ROWS", Column::Rows, Part::Rows),
            ("sheets-sort-at", "LAST WRITTEN", Column::At, Part::When),
        ] {
            if compact && matches!(part, Part::Who | Part::Rows) {
                continue;
            }
            header = header.child(part.frame().child(
                listing::header(id, name, column, sort).on_click(cx.listener(
                    move |s, _, _, cx| {
                        s.list.cycle(column);
                        cx.notify();
                    },
                )),
            ));
        }
        table = table.child(header.child(Part::Actions.frame()));
        for &i in &shown.rows {
            let focused = self.list.cursor.as_deref() == Some(entries[i].key.as_str());
            table = table.child(self.list_row(&self.catalog[i], &entries[i], focused, compact, cx));
        }
        table
    }

    /// A workbook's row: its title, its tag and its tabs, who keeps it, its
    /// rows and when it was last written; pin and archive, or Restore.
    fn list_row(
        &self,
        record: &Record,
        entry: &super::super::listing::Entry,
        focused: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        use super::super::listing::{self, Part};
        let (t, c) = (tokens(), colors());
        let id = entry.key.clone();
        let group = SharedString::from(format!("sheet-row-{id}"));
        let open = record.clone();
        let actions = if entry.archived {
            let restore = id.clone();
            Part::Actions.frame().child(
                listing::restore(SharedString::from(format!("sheet-restore-{id}"))).on_click(
                    cx.listener(move |s, _, _, cx| {
                        cx.stop_propagation();
                        super::super::archive::set(
                            s.source.identity(),
                            super::super::archive::Kind::Sheet,
                            &restore,
                            false,
                            cx,
                        );
                    }),
                ),
            )
        } else {
            Part::Actions.frame().child(listing::row_actions(
                group.clone(),
                focused,
                self.actions(record, entry, "row", cx),
            ))
        };
        listing::row(group.clone(), focused)
            .children(focused.then(|| self.reveal.mark()))
            .child(
                Part::Name
                    .frame()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(listing::row_title(entry.title.clone()))
                    .children(entry.tag.map(listing::tag))
                    // What it holds, else its tabs.
                    .child(listing::quiet(
                        entry.line.clone().unwrap_or_else(|| entry.about.clone()),
                    )),
            )
            .when(!compact, |row| {
                row.child(listing::who_cell(entry.who.clone())).child(
                    Part::Rows.frame().child(
                        ui::text(
                            div().font_family(t.font.mono.clone()).text_color(c.text),
                            &t.text.status,
                        )
                        .child(entry.rows.unwrap_or(0).to_string()),
                    ),
                )
            })
            .child(listing::when_cell(entry.at))
            .child(actions)
            .on_click(cx.listener(move |s, _, _, cx| s.open_record(open.clone(), None, 0, 0, cx)))
    }

    /// Pin or unpin, and archive (which asks first).
    fn actions(
        &self,
        record: &Record,
        entry: &super::super::listing::Entry,
        place: &'static str,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Stateful<gpui::Div>> {
        use super::super::listing;
        let id = entry.key.clone();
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
                "Archive. It asks first",
            )
            .on_click(cx.listener(move |s, _, _, cx| {
                cx.stop_propagation();
                s.asking = Some(ask.clone());
                cx.notify();
            })),
        ]
    }

    /// A pinned workbook's card: its title and tag, a preview of its first
    /// tab with every tab's name drawn as a tab, then who keeps it, when it
    /// was written and how many rows it has.
    fn card(
        &self,
        record: &Record,
        entry: &super::super::listing::Entry,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        use super::super::listing;
        let (t, c) = (tokens(), colors());
        let id = SharedString::from(format!("sheet-card-{}", entry.key));
        let open = record.clone();
        let rows = entry.rows.unwrap_or(0);
        listing::card(id.clone(), focused)
            .children(focused.then(|| self.reveal.mark()))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s8))
                    .pt(px(t.space.s14))
                    .px(px(t.space.s14))
                    .pb(px(t.space.s12))
                    .child(listing::card_head(entry.title.clone(), entry.tag))
                    .children(listing::card_line(entry))
                    .child(self.preview(record, cx))
                    .child(listing::byline(
                        entry.who.clone(),
                        format!("written {}", listing::age(entry.at)),
                        [div()
                            .child(format!("{rows} {}", if rows == 1 { "row" } else { "rows" }))
                            .into_any_element()],
                    )),
            )
            .child(listing::card_actions(
                id,
                focused,
                self.actions(record, entry, "card", cx),
            ))
            .on_click(cx.listener(move |s, _, _, cx| s.open_record(open.clone(), None, 0, 0, cx)))
            .text_color(c.text_2)
    }

    /// The tabs drawn as tabs, the first one chosen, over its header row and
    /// first three rows, once they are read.
    fn preview(&self, record: &Record, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let mut tabs = div()
            .flex()
            .overflow_hidden()
            .bg(c.panel)
            .border_b(px(t.size.hairline))
            .border_color(ui::rule());
        for (index, tab) in record.tabs.iter().enumerate() {
            tabs = tabs.child(
                ui::text(
                    div()
                        .flex_shrink_0()
                        .px(px(t.space.s10))
                        .py(px(t.space.s4))
                        .border_r(px(t.size.hairline))
                        .border_color(ui::rule())
                        .whitespace_nowrap()
                        .when(index == 0, |el| {
                            el.bg(c.surface)
                                .text_color(c.text)
                                .font_weight(t.text.row_selected.weight())
                        })
                        .when(index > 0, |el| el.text_color(c.muted)),
                    &t.text.meta,
                )
                .child(tab.name.clone()),
            );
        }
        let key = (record.sheet_id.to_string(), record.revision_id.to_string());
        let line = |cells: &[String], head: bool| {
            let mut line = div()
                .flex()
                .gap(px(t.space.s10))
                .px(px(t.space.s10))
                .py(px(t.space.s4))
                .when(!head, |el| {
                    el.border_t(px(t.size.hairline)).border_color(ui::rule())
                });
            for (index, cell) in cells.iter().enumerate() {
                line = line.child(
                    ui::text(
                        div()
                            .flex_1()
                            .when(index == 0, |el| el.flex_grow(1.8))
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(if index == 0 && !head {
                                c.text_2
                            } else {
                                c.muted
                            }),
                        if head { &t.text.label } else { &t.text.key },
                    )
                    .when(!head, |el| el.font_family(t.font.mono.clone()))
                    .child(if head {
                        cell.to_uppercase()
                    } else {
                        cell.clone()
                    }),
                );
            }
            line
        };
        let mut frame = div()
            .flex()
            .flex_col()
            .rounded(px(t.radius.row))
            .border(px(t.size.hairline))
            .border_color(ui::rule())
            .bg(c.surface)
            .overflow_hidden()
            .child(tabs);
        let note = |text: &'static str| {
            ui::text(
                div()
                    .px(px(t.space.s10))
                    .py(px(t.space.s8))
                    .text_color(c.faint),
                &t.text.meta,
            )
            .child(text)
        };
        match self.previews.get(&key) {
            Some(super::PreviewRead::Shown(preview)) => {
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
                    note("The first rows could not be read. Try again")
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
            _ => frame = frame.child(note("Reading the first rows…")),
        }
        frame
    }

    /// Read the first rows of each pinned workbook whose revision has none
    /// yet, once. Only the pinned workbooks' current revisions are kept.
    fn read_previews(&mut self, pinned: &[usize], cx: &mut Context<Self>) {
        // The archived view shows no cards: what was read is kept for them.
        if self.list.archived {
            return;
        }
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
        for &i in pinned {
            let record = &self.catalog[i];
            let key = (record.sheet_id.to_string(), record.revision_id.to_string());
            if self.previews.contains_key(&key) {
                continue;
            }
            // A workbook with no tab has no rows to show.
            let Some(tab) = record.tabs.first() else {
                self.previews.insert(
                    key,
                    super::PreviewRead::Shown(Preview {
                        header: None,
                        rows: Vec::new(),
                    }),
                );
                continue;
            };
            self.previews
                .insert(key.clone(), super::PreviewRead::Reading);
            let query = RangeQuery {
                sheet_id: record.sheet_id.clone(),
                revision_id: record.revision_id.clone(),
                tab_id: tab.tab_id.clone(),
                row_offset: 0,
                row_limit: 4,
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
                            let rows = grid.rows[usize::from(headed)..]
                                .iter()
                                .take(3)
                                .map(line)
                                .collect();
                            super::PreviewRead::Shown(Preview { header, rows })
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
            "It leaves this list and keeps every row and its history. Agents can still write to it. You can restore it from Archived whenever you like.",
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
                let rev_label = short_revision_label(&observed_revision_id);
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
                    restore_draft: DraftData::Discussion {
                        text,
                        revision_id: Some(observed_revision_id),
                        revision_label: Some(rev_label),
                        recipient: None,
                        dropped_images: Vec::new(),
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

/// Who keeps a workbook: its owner's current name, or the one it had.
fn who(record: &Record) -> &str {
    record.agent_name.as_deref().unwrap_or(&record.author_name)
}

/// A workbook's tab names, as its row's quiet line.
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
