//! The Code repositories list, built over [`super::super::listing`].

use gpui::{SharedString, px};

use super::*;
use crate::desktop::{components as ui, design::tokens};

impl Code {
    /// Controls elevated into the shared workspace bar: slim search and
    /// choices menu under `list_slim`, then the sort button.
    pub(in crate::desktop::views) fn header_controls(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut controls = ui::toolbar_end();
        if self.width.slim() {
            let today = listing::today();
            let shown = listing::show(self.repos.read(cx).entries(), &self.list, today);
            let choices = self.choices(&shown, today, cx);
            let label = match (&self.list.agent, self.list.shelf) {
                (Some(agent), _) => agent.name.clone(),
                (None, listing::Shelf::Changed) => "Being changed".into(),
                (None, listing::Shelf::All | listing::Shelf::Archived) => "All repositories".into(),
            };
            controls = controls
                .child(listing::slim_find(self.find(window, cx)))
                .child(listing::choices_button(
                    "code-choices",
                    label,
                    &self.list,
                    choices,
                    list,
                    cx,
                ));
        }
        controls.child(listing::sort_button(
            "code-sort",
            &self.list,
            false,
            list,
            cx,
        ))
    }

    /// The list body under the bar: left column (when wide enough) and the
    /// scrolling groups of repository rows.
    pub(super) fn catalog_body(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let today = listing::today();
        let slim = self.width.slim();
        let (shown, scroll) = {
            let repos = self.repos.read(cx);
            let loading = repos.loading_state();
            let entries = repos.entries();
            let shown = listing::show(entries, &self.list, today);
            let mut scroll = listing::page("code-catalog", &self.reveal, slim);
            // An agent's own list needs no agent column on each row.
            let writer = !slim && self.list.agent.is_none();
            for (heading, group_rows) in &shown.groups {
                let rows = group_rows
                    .iter()
                    .enumerate()
                    .map(|(n, &i)| {
                        let focused = self.list.cursor.as_deref() == Some(entries[i].key.as_str());
                        self.list_row(
                            &entries[i],
                            repos.worktree_tags(i),
                            n == 0,
                            focused,
                            writer,
                            slim,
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
            match loading {
                LoadingState::Empty => {}
                LoadingState::Reading => {
                    scroll = scroll.child(listing::nothing("Reading…"));
                }
                LoadingState::Nothing | LoadingState::Ready if shown.is_empty() => {
                    scroll = scroll.child(listing::nothing(nothing_line(&shown, &self.list)));
                }
                LoadingState::Nothing | LoadingState::Ready => {}
            }
            (shown, scroll)
        };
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
            .into_any_element()
    }

    /// The list's search field.
    fn find(&self, window: &Window, cx: &gpui::App) -> gpui::Div {
        listing::find(
            &self.search,
            "Find a repository",
            self.search.read(cx).focus.is_focused(window),
            cx,
        )
    }

    /// The shelves, then the local agents (with the working symbol in place of
    /// the time while an agent is working).
    fn choices(
        &self,
        shown: &listing::Shown,
        today: chrono::NaiveDate,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        use listing::{Pick, Shelf};
        let filter = &self.list;
        let shelf = |shelf: Shelf| filter.agent.is_none() && filter.shelf == shelf;
        let mut choices: Vec<gpui::AnyElement> = [
            ("code-all", "layers", "All repositories", Shelf::All),
            ("code-changed", "pencil", "Being changed", Shelf::Changed),
        ]
        .into_iter()
        .map(|(id, glyph, label, choice)| {
            listing::choice(id, Some(glyph), label, shelf(choice))
                .when(choice == Shelf::Changed && shown.changed, |el| {
                    el.child(ui::dot(colors().accent))
                })
                .on_click(cx.listener(move |code, _, _, cx| code.pick(Pick::Shelf(choice), cx)))
                .into_any_element()
        })
        .collect();
        if !shown.writers.is_empty() {
            choices.push(listing::side_label("Agents").into_any_element());
            let working_flags: Vec<bool> = {
                let repos = self.repos.read(cx);
                shown
                    .writers
                    .iter()
                    .map(|(agent, _)| repos.is_agent_working(&agent.id))
                    .collect()
            };
            for ((agent, at), working) in shown.writers.iter().zip(working_flags) {
                let chosen = agent.clone();
                let id = SharedString::from(format!("code-agent-{}", agent.id));
                let selected = filter.chose(agent);
                let row = if working {
                    listing::choice(id, None, agent.name.clone(), selected)
                        .child(ui::agent_symbol(ui::AgentState::Working))
                } else {
                    listing::writer(id, agent, *at, today, selected)
                };
                choices.push(
                    row.on_click(cx.listener(move |code, _, _, cx| {
                        code.pick(Pick::Writer(chosen.clone()), cx)
                    }))
                    .into_any_element(),
                );
            }
        }
        choices
    }

    fn pick(&mut self, pick: listing::Pick, cx: &mut Context<Self>) {
        self.list.pick(pick);
        self.reveal.to_top();
        cx.notify();
    }

    /// List keyboard handling: an open menu takes keys first; `/` focuses the
    /// search; up and down arrows step through visible rows.
    pub(in crate::desktop::views) fn list_key(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if key.modifiers.modified() {
            return false;
        }
        if self.list.menu_key(key) {
            cx.notify();
            return true;
        }
        if self.search.read(cx).focus.is_focused(window) {
            return false;
        }
        if key.key == "/" {
            let focus = self.search.read(cx).focus.clone();
            window.focus(&focus, cx);
            cx.notify();
            return true;
        }
        match key.key.as_str() {
            "down" | "up" => {
                let next = {
                    let repos = self.repos.read(cx);
                    let entries = repos.entries();
                    let shown = listing::show(entries, &self.list, listing::today());
                    let order: Vec<&str> = shown.order().map(|i| entries[i].key.as_str()).collect();
                    listing::step(
                        &order,
                        self.list.cursor.as_deref(),
                        if key.key == "up" { -1 } else { 1 },
                    )
                };
                self.list.cursor = next;
                self.reveal.request();
                cx.notify();
                true
            }
            _ => false,
        }
    }

    /// One repository row: title, up to two being-changed worktree tags (one
    /// in a slim list), then the rest of `listing`'s line. Calling `row_text`
    /// in left-to-right order ensures selection copies title, tags, subject,
    /// and agents in reading order. Drawn plain until S4 adds opening.
    #[allow(clippy::too_many_arguments)]
    fn list_row(
        &self,
        entry: &listing::Entry,
        tags: &[WorktreeTag],
        first: bool,
        focused: bool,
        writer: bool,
        slim: bool,
        today: chrono::NaiveDate,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let group = SharedString::from(format!("code-row-{}", entry.key));
        let visible_tags = &tags[..tags.len().min(if slim { 1 } else { 2 })];
        let mut line = Vec::with_capacity(visible_tags.len() + 5);
        line.push(listing::line_title(self, entry, cx));
        line.extend(
            visible_tags
                .iter()
                .map(|tag| worktree_tag(self, tag, cx).into_any_element()),
        );
        line.extend(listing::line_tail(self, entry, today, writer, cx));
        listing::row(group, focused, first)
            .cursor_default()
            .children(focused.then(|| self.reveal.mark()))
            .children(line)
    }
}

/// The Code list's filter, for `listing`'s shared controls.
fn list(code: &mut Code) -> &mut listing::Filter {
    &mut code.list
}

/// Empty-state wording for the Code list.
fn nothing_line(shown: &listing::Shown, filter: &listing::Filter) -> &'static str {
    if !filter.query.trim().is_empty() || filter.agent.is_some() {
        return "Nothing matches";
    }
    if filter.shelf == listing::Shelf::Changed {
        return "Nothing is being changed";
    }
    shown.nothing(filter, "No repositories yet")
}

/// A small neutral tag for a worktree currently being changed: 20 px high,
/// `radius.key`, `wash_strong` ground, `text_2`, `label` size, and `+n`/`−n`
/// counts when non-zero. Its name shrinks with an ellipsis before the
/// repository title gives way, while its counts stay whole. Plain (not
/// interactive) until S4.
fn worktree_tag(view: &Code, tag: &WorktreeTag, cx: &Context<Code>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let has_added = tag.total_added > 0;
    let has_removed = tag.total_removed > 0;
    let added = has_added.then(|| format!("+{}", format_count(tag.total_added)));
    let removed = has_removed.then(|| format!("\u{2212}{}", format_count(tag.total_removed)));
    ui::text(
        div()
            // Tags give way before the repository title; keeping automatic min
            // width lets the name shrink to an ellipsis while counts stay whole.
            .flex_shrink(100.0)
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.chip - t.space.s2))
            .px(px(t.space.s6))
            .rounded(px(t.radius.key))
            .bg(ui::wash(true))
            .text_color(c.text_2)
            .whitespace_nowrap(),
        &t.text.label,
    )
    .child(
        div()
            .min_w_0()
            .flex_shrink(1.0)
            .max_w(px(t.size.list_who))
            .overflow_hidden()
            .text_ellipsis()
            .child(super::super::selection::row_text(view, &tag.name, cx)),
    )
    .when(has_added || has_removed, |el| {
        el.child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(t.space.s4))
                .font_family(t.font.mono.clone())
                .children(added.map(|text| {
                    div()
                        .text_color(c.ok)
                        .child(super::super::selection::row_text(view, &text, cx))
                }))
                .children(removed.map(|text| {
                    div()
                        .text_color(c.attention_text)
                        .child(super::super::selection::row_text(view, &text, cx))
                })),
        )
    })
}

/// Format a non-negative line count with thousands commas.
fn format_count(n: u64) -> String {
    let digits = n.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len.saturating_sub(1) / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_count_adds_thousands_commas() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(38), "38");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_000), "1,000");
        assert_eq!(format_count(1_554), "1,554");
        assert_eq!(format_count(19_885), "19,885");
        assert_eq!(format_count(1_000_000), "1,000,000");
    }

    #[test]
    fn nothing_line_uses_code_wording_for_being_changed_and_empty_states() {
        let shown = listing::Shown::default();

        let all = listing::Filter::default();
        assert_eq!(nothing_line(&shown, &all), "No repositories yet");

        let mut changed = listing::Filter::default();
        changed.pick(listing::Pick::Shelf(listing::Shelf::Changed));
        assert_eq!(nothing_line(&shown, &changed), "Nothing is being changed");

        let mut queried = changed.clone();
        queried.query = "zzz".into();
        assert_eq!(nothing_line(&shown, &queried), "Nothing matches");

        let mut agent = listing::Filter::default();
        agent.pick(listing::Pick::Writer(listing::Agent {
            name: "alpha".into(),
            id: "alpha".into(),
        }));
        assert_eq!(nothing_line(&shown, &agent), "Nothing matches");
    }

    #[gpui::test]
    fn row_tags_keep_at_most_two_newest_being_changed_worktrees(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let now = now_unix_secs();
        let make_wt =
            |name: &str, last_work: i64, changed_files: u32, counts_known: bool| KnownWorktree {
                top: PathBuf::from(format!("/cached/repo-{name}")),
                name: name.into(),
                branch: Some(name.into()),
                head: Some("1".repeat(40)),
                committer_time: last_work,
                subject: format!("commit {name}"),
                is_main: name == "main",
                is_default: name == "main",
                last_work,
                changed_files,
                total_added: 120,
                total_removed: 15,
                counts_known,
            };
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-tags".to_owned(),
            vec![KnownRepository {
                common: PathBuf::from("/cached/repo/.git"),
                name: "sample-tags".into(),
                default_branch: Some("main".into()),
                last_work: now,
                subject: "newest commit".into(),
                worktrees: vec![
                    make_wt("older-change", now - 600, 1, true),
                    make_wt("unknown-counts", now - 10, 4, false),
                    make_wt("clean", now - 5, 0, true),
                    make_wt("newest-change", now - 60, 3, true),
                    make_wt("second-change", now - 120, 2, true),
                    make_wt(
                        "stale-change",
                        now - agent_interface_code::changes::BEING_CHANGED_WINDOW_SECS - 100,
                        5,
                        true,
                    ),
                ],
            }],
        );
        let store = Arc::new(Mutex::new(initial));
        let backend = KnownBackend::Memory {
            map: store,
            gate: None,
        };
        let repos = cx.new(|cx| Repositories::new("p-tags".into(), backend, cx));
        let start = Instant::now();
        loop {
            cx.run_until_parked();
            if repos.read_with(cx, |r, _| r.known_loaded) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            cx.executor().advance_clock(NOTIFY_EVERY);
            std::thread::sleep(Duration::from_millis(5));
        }

        repos.read_with(cx, |r, _| {
            assert_eq!(r.entries().len(), 1);
            assert!(r.entries()[0].active);
            let tags = r.worktree_tags(0);
            let names: Vec<&str> = tags.iter().map(|t| t.name.as_str()).collect();
            assert_eq!(names, vec!["newest-change", "second-change"]);
        });
    }

    fn wait_known(cx: &mut gpui::TestAppContext, repos: &Entity<Repositories>) {
        let start = Instant::now();
        loop {
            cx.run_until_parked();
            if repos.read_with(cx, |r, _| r.known_loaded) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            cx.executor().advance_clock(NOTIFY_EVERY);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[gpui::test]
    fn drawn_row_registers_selection_texts_in_reading_order(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let now = now_unix_secs();
        let wt_top = PathBuf::from("/cached/sample-app");
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-select-order".to_owned(),
            vec![KnownRepository {
                common: PathBuf::from("/cached/sample-app/.git"),
                name: "sample-app".into(),
                default_branch: Some("main".into()),
                last_work: now,
                subject: "ship streaming diff".into(),
                worktrees: vec![KnownWorktree {
                    top: wt_top.clone(),
                    name: "feat/streaming-diff".into(),
                    branch: Some("feat/streaming-diff".into()),
                    head: Some("1".repeat(40)),
                    committer_time: now,
                    subject: "ship streaming diff".into(),
                    is_main: true,
                    is_default: false,
                    last_work: now,
                    changed_files: 3,
                    total_added: 1_554,
                    total_removed: 420,
                    counts_known: true,
                }],
            }],
        );
        let backend = KnownBackend::Memory {
            map: Arc::new(Mutex::new(initial)),
            gate: None,
        };
        let repos = cx.new(|cx| Repositories::new("p-select-order".into(), backend, cx));
        wait_known(cx, &repos);
        repos.update(cx, |r, cx| {
            r.canonical_folders
                .insert(wt_top.clone(), Some(wt_top.clone()));
            r.local_agents = vec![LocalAgent {
                name: "alpha".into(),
                folder: wt_top,
                working: false,
            }];
            r.rebuild_entries();
            cx.notify();
        });

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code
        });
        visual.simulate_resize(gpui::size(px(1200.0), px(600.0)));
        super::super::test_core::draw_window(&mut visual);
        super::super::test_core::draw_window(&mut visual);

        let texts = window
            .read_with(&visual, |code, _| code.text_selection.borrow().texts())
            .unwrap();
        assert_eq!(
            texts,
            vec![
                "sample-app",
                "feat/streaming-diff",
                "+1,554",
                "\u{2212}420",
                "ship streaming diff",
                "alpha",
            ]
        );
        super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn two_long_tags_give_way_in_900px_pane_and_slim_list_shows_one_tag(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let now = now_unix_secs();
        let wt1_top = PathBuf::from("/cached/atlas-platform-service");
        let wt2_top = PathBuf::from("/cached/atlas-platform-service-cache");
        let clean_top = PathBuf::from("/cached/beacon-clean");
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-narrow-tags".to_owned(),
            vec![
                KnownRepository {
                    common: PathBuf::from("/cached/atlas-platform-service/.git"),
                    name: "atlas-platform-service".into(),
                    default_branch: Some("main".into()),
                    last_work: now,
                    subject: "refactor scanner queue".into(),
                    worktrees: vec![
                        KnownWorktree {
                            top: wt1_top.clone(),
                            name: "feat/very-long-branch-name-for-streaming-diff-engine".into(),
                            branch: Some(
                                "feat/very-long-branch-name-for-streaming-diff-engine".into(),
                            ),
                            head: Some("1".repeat(40)),
                            committer_time: now,
                            subject: "refactor scanner queue".into(),
                            is_main: true,
                            is_default: false,
                            last_work: now,
                            changed_files: 12,
                            total_added: 19_885,
                            total_removed: 3_910,
                            counts_known: true,
                        },
                        KnownWorktree {
                            top: wt2_top.clone(),
                            name: "fix/another-very-long-branch-name-for-worktree-cache".into(),
                            branch: Some(
                                "fix/another-very-long-branch-name-for-worktree-cache".into(),
                            ),
                            head: Some("2".repeat(40)),
                            committer_time: now - 60,
                            subject: "worktree cache".into(),
                            is_main: false,
                            is_default: false,
                            last_work: now - 60,
                            changed_files: 6,
                            total_added: 12_480,
                            total_removed: 1_205,
                            counts_known: true,
                        },
                    ],
                },
                KnownRepository {
                    common: PathBuf::from("/cached/beacon-clean/.git"),
                    name: "beacon-clean".into(),
                    default_branch: Some("main".into()),
                    last_work: now - 120,
                    subject: "release prep".into(),
                    worktrees: vec![KnownWorktree {
                        top: clean_top.clone(),
                        name: "main".into(),
                        branch: Some("main".into()),
                        head: Some("3".repeat(40)),
                        committer_time: now - 120,
                        subject: "release prep".into(),
                        is_main: true,
                        is_default: true,
                        last_work: now - 120,
                        changed_files: 0,
                        total_added: 0,
                        total_removed: 0,
                        counts_known: true,
                    }],
                },
            ],
        );
        let backend = KnownBackend::Memory {
            map: Arc::new(Mutex::new(initial)),
            gate: None,
        };
        let repos = cx.new(|cx| Repositories::new("p-narrow-tags".into(), backend, cx));
        wait_known(cx, &repos);
        repos.update(cx, |r, cx| {
            r.canonical_folders
                .insert(wt1_top.clone(), Some(wt1_top.clone()));
            r.canonical_folders
                .insert(wt2_top.clone(), Some(wt2_top.clone()));
            r.canonical_folders
                .insert(clean_top.clone(), Some(clean_top.clone()));
            r.local_agents = vec![
                LocalAgent {
                    name: "alpha".into(),
                    folder: wt1_top,
                    working: true,
                },
                LocalAgent {
                    name: "beta".into(),
                    folder: wt2_top,
                    working: false,
                },
                LocalAgent {
                    name: "gamma".into(),
                    folder: clean_top,
                    working: false,
                },
            ];
            r.rebuild_entries();
            cx.notify();
        });

        let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code
        });
        // 900 px is the narrowest non-slim width (list_slim = 900).
        visual.simulate_resize(gpui::size(px(900.0), px(600.0)));
        super::super::test_core::draw_window(&mut visual);
        super::super::test_core::draw_window(&mut visual);

        window
            .read_with(&visual, |code, _| {
                let sel = code.text_selection.borrow();
                let texts = sel.texts();
                assert_eq!(
                    texts,
                    vec![
                        "atlas-platform-service",
                        "feat/very-long-branch-name-for-streaming-diff-engine",
                        "+19,885",
                        "\u{2212}3,910",
                        "fix/another-very-long-branch-name-for-worktree-cache",
                        "+12,480",
                        "\u{2212}1,205",
                        "refactor scanner queue",
                        "alpha, beta",
                        "beacon-clean",
                        "release prep",
                        "gamma",
                    ]
                );
                let title0 = sel.painted_at(0).expect("title0");
                let tag1_add = sel.painted_at(2).expect("tag1 +");
                let tag1_rem = sel.painted_at(3).expect("tag1 -");
                let tag2_add = sel.painted_at(5).expect("tag2 +");
                let tag2_rem = sel.painted_at(6).expect("tag2 -");
                let who0 = sel.painted_at(8).expect("who0");
                let who1 = sel.painted_at(11).expect("who1");

                assert!(
                    title0.size.width > px(40.0),
                    "title should stay readable at 900px: {title0:?}"
                );
                assert!(tag1_add.size.width > px(0.0) && tag1_rem.size.width > px(0.0));
                assert!(tag2_add.size.width > px(0.0) && tag2_rem.size.width > px(0.0));
                assert!(
                    tag1_rem.right() <= tag2_add.left(),
                    "first tag counts must stay whole before second tag: {tag1_rem:?} vs {tag2_add:?}"
                );
                assert!(
                    tag2_rem.right() <= who0.left(),
                    "second tag counts must not push into agents column: {tag2_rem:?} vs {who0:?}"
                );
                assert!(
                    (who0.left() - who1.left()).abs() <= px(1.0),
                    "agents column must not shift on 2-tag row: {who0:?} vs {who1:?}"
                );
                assert!(
                    who0.right() < px(900.0),
                    "agents column must stay inside 900px pane: {who0:?}"
                );
            })
            .unwrap();

        // Slim pane (< 900 px) shows only the newest worktree tag.
        visual.simulate_resize(gpui::size(px(700.0), px(600.0)));
        super::super::test_core::draw_window(&mut visual);
        super::super::test_core::draw_window(&mut visual);

        let slim_texts = window
            .read_with(&visual, |code, _| code.text_selection.borrow().texts())
            .unwrap();
        assert_eq!(
            slim_texts,
            vec![
                "atlas-platform-service",
                "feat/very-long-branch-name-for-streaming-diff-engine",
                "+19,885",
                "\u{2212}3,910",
                "refactor scanner queue",
                "beacon-clean",
                "release prep",
            ]
        );
        super::super::test_core::close_window(&mut visual, window);
    }
}
