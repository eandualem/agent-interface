//! The Code repositories list, built over [`super::super::listing`].

use gpui::{SharedString, px};

use super::{saving::shelf, *};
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
                _ if self.shows_not_saved(cx) => shelf::NAME.into(),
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
        if self.shows_not_saved(cx) {
            return controls;
        }
        let (sort, reversed) = self.list.sort;
        let orders = [listing::Sort::Newest, listing::Sort::Title]
            .into_iter()
            .map(|each| (each, each == sort && reversed))
            .collect();
        controls.child(listing::order_button(
            "code-sort",
            &self.list,
            orders,
            list,
            cx,
            |code, (sort, _), _| code.list.order_by(sort),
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
        let width = self.width.get();
        let max_tags = if width > 0.0 && width < tokens().size.list_two_tags {
            1
        } else {
            2
        };
        let mono_digit = mono_digit_advance(window);
        let is_not_saved = self.shows_not_saved(cx);
        let (shown, scroll) = {
            let repos = self.repos.read(cx);
            let loading = repos.loading_state();
            let entries = repos.entries();
            let shown = listing::show(entries, &self.list, today);
            let mut scroll = listing::page("code-catalog", &self.reveal, slim);
            // An agent's own list needs no agent column on each row.
            let writer = !slim && self.list.agent.is_none();
            for (heading, group_rows) in shown.groups.iter().filter(|_| !is_not_saved) {
                let rows = group_rows
                    .iter()
                    .enumerate()
                    .map(|(n, &i)| {
                        let focused = self.list.cursor.as_deref() == Some(entries[i].key.as_str());
                        let common = repos.repo_common(i);
                        let openable =
                            common.is_some_and(|common| repos.has_openable_worktree(common));
                        self.list_row(
                            &entries[i],
                            common,
                            openable,
                            repos.worktree_tags(i),
                            n == 0,
                            focused,
                            writer,
                            max_tags,
                            mono_digit,
                            today,
                            cx,
                        )
                        .into_any_element()
                    })
                    .collect();
                if !heading.is_empty() {
                    scroll = scroll.child(listing::head(heading.clone()));
                } else if self.list.sort.0 == listing::Sort::Newest {
                    scroll = scroll.child(listing::head("No date"));
                }
                scroll = scroll.child(listing::rows(rows));
            }
            match loading {
                _ if is_not_saved => scroll = self.not_saved_page(scroll, cx),
                LoadingState::Empty => {}
                LoadingState::Reading => {
                    scroll = scroll.child(listing::nothing("Reading…"));
                }
                LoadingState::Nothing | LoadingState::Ready if shown.is_empty() => {
                    scroll = scroll.child(listing::nothing(super::super::selection::text(
                        self,
                        nothing_line(&shown, &self.list),
                        cx,
                    )));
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
            .children(self.not_saved_question(cx))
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
        let is_not_saved = self.shows_not_saved(cx);
        let shelf = |shelf: Shelf| filter.agent.is_none() && filter.shelf == shelf && !is_not_saved;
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
        choices.extend(self.not_saved_choice(cx));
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

    pub(super) fn pick(&mut self, pick: listing::Pick, cx: &mut Context<Self>) {
        self.not_saved = NotSaved::default();
        self.list.pick(pick);
        self.reveal.to_top();
        cx.notify();
    }

    /// List keyboard handling, unless a question stands over the list: an open
    /// menu takes keys first; `/` focuses the search; up and down arrows step
    /// through visible rows; Enter opens the focused repository if it has a
    /// worktree to open.
    pub(in crate::desktop::views) fn list_key(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_open() || self.is_asking() || key.modifiers.modified() {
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
            // The repositories are not to be seen.
            "down" | "up" | "enter" if self.shows_not_saved(cx) => false,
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
            "enter" => {
                let Some(cursor) = self.list.cursor.as_deref() else {
                    return false;
                };
                // Only a repository the list shows: one filtered out of sight
                // keeps the cursor but nothing acts on it.
                let target = {
                    let repos = self.repos.read(cx);
                    let entries = repos.entries();
                    listing::show(entries, &self.list, listing::today())
                        .order()
                        .find(|&i| entries[i].key == cursor)
                        .and_then(|i| repos.repo_common(i))
                        .filter(|common| repos.has_openable_worktree(common))
                        .map(Path::to_path_buf)
                };
                let Some(common) = target else {
                    return false;
                };
                self.open_repo(common, cx);
                true
            }
            _ => false,
        }
    }

    /// One repository row: title, up to `max_tags` being-changed worktree
    /// tags (two from `list_two_tags` wide, one below it), then the rest of
    /// `listing`'s line. Calling `row_text` in left-to-right order ensures
    /// selection copies title, tags, subject, and agents in reading order.
    /// A row with no openable worktree stays plain without the pointer.
    #[allow(clippy::too_many_arguments)]
    fn list_row(
        &self,
        entry: &listing::Entry,
        common: Option<&Path>,
        openable: bool,
        tags: &[WorktreeTag],
        first: bool,
        focused: bool,
        writer: bool,
        max_tags: usize,
        mono_digit: f32,
        today: chrono::NaiveDate,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let group = SharedString::from(format!("code-row-{}", entry.key));
        let visible_tags = &tags[..tags.len().min(max_tags)];
        let mut line = Vec::with_capacity(visible_tags.len() + 5);
        line.push(listing::line_title(self, entry, cx));
        line.extend(visible_tags.iter().map(|tag| {
            worktree_tag(self, &entry.key, common, openable, tag, mono_digit, cx).into_any_element()
        }));
        line.extend(listing::line_tail(self, entry, today, writer, cx));
        let row = listing::row(group, focused, first)
            .children(focused.then(|| self.reveal.mark()))
            .children(line);
        if openable && let Some(common) = common {
            let click_common = common.to_path_buf();
            row.cursor_pointer()
                .on_click(cx.listener(move |code, event, _, cx| {
                    if !code.text_selection.borrow().dragged(event) {
                        code.open_repo(click_common.clone(), cx);
                    }
                }))
        } else {
            row.cursor_default()
        }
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

/// Width of one monospace digit at `text.label` size from GPUI's text system,
/// so tag minimums match the active platform font (Menlo, DejaVu Sans Mono).
fn mono_digit_advance(window: &Window) -> f32 {
    let (t, c) = (tokens(), colors());
    let run = gpui::TextRun {
        len: 1,
        font: gpui::Font {
            family: t.font.mono.clone().into(),
            weight: t.text.label.weight(),
            ..window.text_style().font()
        },
        color: c.text_2.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    f32::from(
        window
            .text_system()
            .shape_line("0".into(), t.text.label.size(), &[run], None)
            .width,
    )
}

/// A small neutral tag for a worktree currently being changed: 20 px high,
/// `radius.key`, `wash_strong` ground, `text_2`, `label` size, and `+n`/`−n`
/// counts when non-zero. Its explicit minimum holds padding, gaps, whole
/// counts, and `s24` of name so Taffy shrinks the name with an ellipsis before
/// the repository title gives way without clipping the counts. Clicking opens
/// that specific worktree unless the press was a text drag.
fn worktree_tag(
    view: &Code,
    repo_key: &str,
    common: Option<&Path>,
    openable: bool,
    tag: &WorktreeTag,
    mono_digit: f32,
    cx: &Context<Code>,
) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let has_added = tag.total_added > 0;
    let has_removed = tag.total_removed > 0;
    let added = has_added.then(|| format!("+{}", format_count(tag.total_added)));
    let removed = has_removed.then(|| format!("\u{2212}{}", format_count(tag.total_removed)));
    let counts_width = if has_added || has_removed {
        let chars = added.as_deref().map_or(0, |s| s.chars().count())
            + removed.as_deref().map_or(0, |s| s.chars().count());
        let between = if has_added && has_removed {
            t.space.s4
        } else {
            0.0
        };
        t.space.s6 + (chars as f32 * mono_digit).ceil() + between
    } else {
        0.0
    };
    let min_width = 2.0 * t.space.s6 + t.space.s24 + counts_width;
    let id = SharedString::from(format!(
        "code-tag-{repo_key}\0{}",
        tag.top.to_string_lossy()
    ));
    let el = ui::text(
        div()
            .id(id)
            .min_w(px(min_width))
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
    });
    if openable && let Some(common) = common {
        let click_common = common.to_path_buf();
        let click_top = tag.top.clone();
        el.cursor_pointer()
            .hover(|el| el.bg(ui::wash(true)))
            .on_click(cx.listener(move |code, event, _, cx| {
                cx.stop_propagation();
                if !code.text_selection.borrow().dragged(event) {
                    code.open_worktree(click_common.clone(), click_top.clone(), cx);
                }
            }))
    } else {
        el
    }
}

/// Format a non-negative line count with thousands commas.
pub(super) fn format_count(n: u64) -> String {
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

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests {
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    use agent_interface_code::known::{KnownRepository, KnownWorktree};

    use super::*;
    use crate::desktop::{
        agent_status::LocalAgent,
        views::test_core::{close_window, draw_window, open_window},
    };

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
    fn tags_shrink_at_900_and_1100_and_second_tag_starts_at_1100(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let now = now_unix_secs();
        let wt1_top = PathBuf::from("/cached/atlas-platform-service-gateway");
        let wt2_top = PathBuf::from("/cached/atlas-platform-service-cache");
        let clean_top = PathBuf::from("/cached/beacon-clean");
        let mut initial = BTreeMap::new();
        initial.insert(
            "p-narrow-tags".to_owned(),
            vec![
                KnownRepository {
                    common: PathBuf::from("/cached/atlas-platform-service-gateway/.git"),
                    name: "atlas-platform-service-gateway".into(),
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
                    swarm: false,
                },
                LocalAgent {
                    name: "beta".into(),
                    folder: wt2_top,
                    working: false,
                    swarm: false,
                },
                LocalAgent {
                    name: "gamma".into(),
                    folder: clean_top,
                    working: false,
                    swarm: false,
                },
            ];
            r.rebuild_entries();
            cx.notify();
        });

        let (window, mut visual) = open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code
        });

        let digit = visual.update(|window, _| mono_digit_advance(window));

        // At 1100 px (list_two_tags): two tags show, names cut, counts whole,
        // title >= 100 px, and agents column aligns on every row.
        visual.simulate_resize(gpui::size(px(1100.0), px(600.0)));
        draw_window(&mut visual);
        draw_window(&mut visual);

        window
            .read_with(&visual, |code, _| {
                let sel = code.text_selection.borrow();
                assert_eq!(
                    sel.texts(),
                    vec![
                        "atlas-platform-service-gateway",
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
                let tag1_name = sel.painted_at(1).expect("tag1 name");
                let tag1_add = sel.painted_at(2).expect("tag1 +");
                let tag1_rem = sel.painted_at(3).expect("tag1 -");
                let tag2_name = sel.painted_at(4).expect("tag2 name");
                let tag2_add = sel.painted_at(5).expect("tag2 +");
                let tag2_rem = sel.painted_at(6).expect("tag2 -");
                let who0 = sel.painted_at(8).expect("who0");
                let who1 = sel.painted_at(11).expect("who1");

                assert!(
                    title0.size.width >= px(100.0),
                    "title should be at least 100px wide at 1100px: {title0:?}"
                );
                assert!(
                    tag1_name.size.width > px(0.0)
                        && tag1_name.size.width < px(tokens().size.list_who),
                    "first tag name should shrink at 1100px: {tag1_name:?}"
                );
                assert!(
                    tag2_name.size.width > px(0.0)
                        && tag2_name.size.width < px(tokens().size.list_who),
                    "second tag name should shrink at 1100px: {tag2_name:?}"
                );
                for (label, bounds) in [
                    ("+19,885", tag1_add),
                    ("\u{2212}3,910", tag1_rem),
                    ("+12,480", tag2_add),
                    ("\u{2212}1,205", tag2_rem),
                ] {
                    let expected = px(label.chars().count() as f32 * digit - 1.0);
                    assert!(
                        bounds.size.width >= expected,
                        "count {label:?} must stay whole at 1100px: painted {:?}, expected >= {expected:?} (digit={digit})",
                        bounds.size.width
                    );
                }
                assert!(tag1_add.right() <= tag1_rem.left());
                assert!(tag1_rem.right() <= tag2_name.left());
                assert!(tag2_add.right() <= tag2_rem.left());
                assert!(tag2_rem.right() <= who0.left());
                assert!(
                    (who0.left() - who1.left()).abs() <= px(1.0),
                    "agents column must align on every row at 1100px: {who0:?} vs {who1:?}"
                );
                assert!(who0.right() < px(1100.0));
            })
            .unwrap();

        // At 900 px (list_slim, below list_two_tags): only the newest tag shows,
        // its name cut, counts whole, title >= 100 px, agents column aligned.
        visual.simulate_resize(gpui::size(px(900.0), px(600.0)));
        draw_window(&mut visual);
        draw_window(&mut visual);

        window
            .read_with(&visual, |code, _| {
                let sel = code.text_selection.borrow();
                assert_eq!(
                    sel.texts(),
                    vec![
                        "atlas-platform-service-gateway",
                        "feat/very-long-branch-name-for-streaming-diff-engine",
                        "+19,885",
                        "\u{2212}3,910",
                        "refactor scanner queue",
                        "alpha, beta",
                        "beacon-clean",
                        "release prep",
                        "gamma",
                    ]
                );
                let title0 = sel.painted_at(0).expect("title0");
                let tag1_name = sel.painted_at(1).expect("tag1 name");
                let tag1_add = sel.painted_at(2).expect("tag1 +");
                let tag1_rem = sel.painted_at(3).expect("tag1 -");
                let who0 = sel.painted_at(5).expect("who0");
                let who1 = sel.painted_at(8).expect("who1");

                assert!(
                    title0.size.width >= px(100.0),
                    "title should be at least 100px wide at 900px: {title0:?}"
                );
                assert!(
                    tag1_name.size.width > px(0.0)
                        && tag1_name.size.width < px(tokens().size.list_who),
                    "tag name should shrink at 900px: {tag1_name:?}"
                );
                for (label, bounds) in [("+19,885", tag1_add), ("\u{2212}3,910", tag1_rem)] {
                    let expected = px(label.chars().count() as f32 * digit - 1.0);
                    assert!(
                        bounds.size.width >= expected,
                        "count {label:?} must stay whole at 900px: painted {:?}, expected >= {expected:?} (digit={digit})",
                        bounds.size.width
                    );
                }
                assert!(tag1_add.right() <= tag1_rem.left());
                assert!(tag1_rem.right() <= who0.left());
                assert!(
                    (who0.left() - who1.left()).abs() <= px(1.0),
                    "agents column must align on every row at 900px: {who0:?} vs {who1:?}"
                );
                assert!(who0.right() < px(900.0));
            })
            .unwrap();

        // Below 900 px (slim): one tag (newest) and no agents column.
        visual.simulate_resize(gpui::size(px(700.0), px(600.0)));
        draw_window(&mut visual);
        draw_window(&mut visual);

        let slim_texts = window
            .read_with(&visual, |code, _| code.text_selection.borrow().texts())
            .unwrap();
        assert_eq!(
            slim_texts,
            vec![
                "atlas-platform-service-gateway",
                "feat/very-long-branch-name-for-streaming-diff-engine",
                "+19,885",
                "\u{2212}3,910",
                "refactor scanner queue",
                "beacon-clean",
                "release prep",
            ]
        );
        close_window(&mut visual, window);
    }

    #[gpui::test]
    fn enter_opens_no_repository_that_has_left_the_list(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let bench = test_support::bench_repositories(1);
        let initial = BTreeMap::from([("p-enter".to_owned(), bench.known)]);
        let (repos, _) = test_support::new_test_repos("p-enter", initial, cx);
        test_support::wait_for(cx, &repos, |r| r.known_loaded);
        let (window, mut visual) = open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.pick(listing::Pick::Shelf(listing::Shelf::Changed), cx);
            code.focus(window, cx);
            code
        });
        draw_window(&mut visual);
        visual.simulate_keystrokes("down");

        // Its last change is taken back, and then there is one again.
        for changed_files in [0, 1] {
            repos.update(&mut visual, |r, cx| {
                let states = r.repos.values_mut();
                for worktree in states.flat_map(|state| &mut state.known.worktrees) {
                    worktree.changed_files = changed_files;
                }
                r.rebuild_entries();
                cx.notify();
            });
            draw_window(&mut visual);
            visual.simulate_keystrokes("enter");
            let is_open = window.read_with(&visual, |code, _| code.is_open());
            assert_eq!(is_open.unwrap(), changed_files > 0, "{changed_files}");
        }
        close_window(&mut visual, window);
    }

    // `debug_bounds` is recorded only with debug assertions.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn code_order_menu_offers_newest_and_title_without_writer(cx: &mut gpui::TestAppContext) {
        struct WithHeader {
            code: Entity<Code>,
            _sub: Subscription,
        }
        impl Render for WithHeader {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let controls = self
                    .code
                    .update(cx, |code, cx| code.header_controls(window, cx));
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(crate::desktop::views::reports::bar_frame(
                        div().child(controls),
                        crate::desktop::views::reports::Reach::Column,
                        None,
                    ))
                    .child(div().flex_1().min_h_0().child(self.code.clone()))
            }
        }

        cx.executor().allow_parking();
        let (repos, _) = test_support::new_test_repos("p-order-menu", BTreeMap::new(), cx);
        test_support::wait_for(cx, &repos, |r| r.known_loaded);

        let (window, mut visual) = open_window(cx, |window, cx| {
            let code = cx.new(|cx| {
                let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
                code.set_shown(true, cx);
                code
            });
            let _sub = cx.observe(&code, |_, _, cx| cx.notify());
            WithHeader { code, _sub }
        });
        visual.simulate_resize(gpui::size(px(1100.0), px(600.0)));
        draw_window(&mut visual);

        let click = |selector: &'static str, visual: &mut gpui::VisualTestContext| {
            let at = visual.debug_bounds(selector).expect(selector).center();
            visual.simulate_click(at, gpui::Modifiers::none());
            draw_window(visual);
        };
        let state = |visual: &gpui::VisualTestContext| {
            window
                .read_with(visual, |root, app| {
                    let code = root.code.read(app);
                    (code.list.menu, code.list.sort)
                })
                .unwrap()
        };

        click("code-sort", &mut visual);
        assert_eq!(
            state(&visual),
            (Some(listing::Menu::Sort), (listing::Sort::Newest, false))
        );
        assert!(visual.debug_bounds("Newest first").is_some());
        assert!(visual.debug_bounds("Title A\u{2013}Z").is_some());
        assert!(visual.debug_bounds("Writer A\u{2013}Z").is_none());
        assert!(visual.debug_bounds("Writer Z\u{2013}A").is_none());

        // Picking the order in use turns it around and closes the menu.
        click("Newest first", &mut visual);
        assert_eq!(state(&visual), (None, (listing::Sort::Newest, true)));

        click("code-sort", &mut visual);
        assert!(visual.debug_bounds("Oldest first").is_some());
        assert!(visual.debug_bounds("Title A\u{2013}Z").is_some());
        assert!(visual.debug_bounds("Writer A\u{2013}Z").is_none());
        assert!(visual.debug_bounds("Writer Z\u{2013}A").is_none());

        click("Title A\u{2013}Z", &mut visual);
        assert_eq!(state(&visual), (None, (listing::Sort::Title, false)));

        close_window(&mut visual, window);
    }

    #[gpui::test]
    #[ignore = "headless --release timing benchmark: one scroll frame of the repository list"]
    fn perf_scroll_frame_repository_list(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();

        const WARMUP: usize = 10;
        const TIMED: usize = 100;

        for count in [100usize, 300] {
            let origin = format!("p-perf-repo-list-{count}");
            let bench = test_support::bench_repositories(count);
            let mut initial = BTreeMap::new();
            initial.insert(origin.clone(), bench.known);
            let (repos, _) = test_support::new_test_repos(&origin, initial, cx);
            test_support::wait_for(cx, &repos, |r| r.known_loaded);
            repos.update(cx, |r, cx| {
                r.canonical_folders = bench.canonical_folders;
                r.local_agents = bench.local_agents;
                r.rebuild_entries();
                cx.notify();
            });

            let (window, mut visual) = open_window(cx, |window, cx| {
                let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
                code.set_shown(true, cx);
                code
            });
            visual.simulate_resize(gpui::size(px(1200.0), px(800.0)));
            draw_window(&mut visual);
            draw_window(&mut visual);

            let max_y = window
                .read_with(&visual, |code, app| {
                    assert!(
                        !code.is_open(),
                        "repository list timing must have no open repository"
                    );
                    assert!(
                        code.width.get() >= tokens().size.list_two_tags,
                        "list width {} must be >= list_two_tags {}",
                        code.width.get(),
                        tokens().size.list_two_tags
                    );
                    assert!(!code.width.slim(), "list must not be slim at 1200px");
                    let repos = code.repos.read(app);
                    assert_eq!(repos.entries().len(), count);
                    for (i, entry) in repos.entries().iter().enumerate() {
                        assert_eq!(
                            repos.worktree_tags(i).len(),
                            2,
                            "repo {i} should have two being-changed tags"
                        );
                        assert!(
                            entry.line.as_deref().is_some_and(|s| !s.is_empty()),
                            "repo {i} should have a commit subject"
                        );
                    }
                    f32::from(code.reveal.handle().max_offset().y)
                })
                .unwrap();
            assert!(max_y > 0.0, "repository list must scroll at repos={count}");

            let offsets: Vec<f32> = (0..TIMED)
                .map(|i| {
                    if i == TIMED - 1 {
                        max_y
                    } else {
                        max_y * (i as f32) / ((TIMED - 1) as f32)
                    }
                })
                .collect();
            assert_eq!(offsets.first().copied(), Some(0.0));
            assert_eq!(offsets.last().copied(), Some(max_y));
            assert!(offsets.iter().all(|&y| (0.0..=max_y).contains(&y)));

            for w in 0..WARMUP {
                let y = if w == WARMUP - 1 {
                    max_y
                } else {
                    max_y * (w as f32) / ((WARMUP - 1) as f32)
                };
                window
                    .read_with(&visual, |code, _| {
                        code.reveal
                            .handle()
                            .set_offset(gpui::point(px(0.0), px(-y)));
                    })
                    .unwrap();
                draw_window(&mut visual);
            }

            let mut samples_ms = Vec::with_capacity(TIMED);
            for &y in &offsets {
                window
                    .read_with(&visual, |code, _| {
                        code.reveal
                            .handle()
                            .set_offset(gpui::point(px(0.0), px(-y)));
                    })
                    .unwrap();
                let start = Instant::now();
                draw_window(&mut visual);
                samples_ms.push(start.elapsed().as_secs_f64() * 1e3);
            }
            let end_offset = window
                .read_with(&visual, |code, _| {
                    f32::from(code.reveal.handle().offset().y)
                })
                .unwrap();
            assert!(
                end_offset < 0.0,
                "list should remain scrolled at bottom end (got {end_offset})"
            );

            test_support::print_timing(
                "perf_scroll_frame_repository_list",
                &format!("repos={count}"),
                &mut samples_ms,
            );

            close_window(&mut visual, window);
        }
    }
}
