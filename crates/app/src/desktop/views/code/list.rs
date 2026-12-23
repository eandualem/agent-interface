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
            // Working agents appear first, preserving newest-first order within
            // each group.
            let ordered = shown
                .writers
                .iter()
                .zip(working_flags.iter().copied())
                .filter(|(_, working)| *working)
                .chain(
                    shown
                        .writers
                        .iter()
                        .zip(working_flags.iter().copied())
                        .filter(|(_, working)| !*working),
                );
            for ((agent, at), working) in ordered {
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

    /// One repository row: `listing::line` with up to two being-changed
    /// worktree tags inserted right after the title. Drawn plain until S4
    /// adds repository opening.
    #[allow(clippy::too_many_arguments)]
    fn list_row(
        &self,
        entry: &listing::Entry,
        tags: &[WorktreeTag],
        first: bool,
        focused: bool,
        writer: bool,
        today: chrono::NaiveDate,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let group = SharedString::from(format!("code-row-{}", entry.key));
        let mut line = listing::line(self, entry, today, writer, cx);
        if !tags.is_empty() {
            line.splice(
                1..1,
                tags.iter().map(|tag| worktree_tag(tag).into_any_element()),
            );
        }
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
/// counts when known and non-zero. Plain (not interactive) until S4.
fn worktree_tag(tag: &WorktreeTag) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let has_added = tag.counts_known && tag.total_added > 0;
    let has_removed = tag.counts_known && tag.total_removed > 0;
    ui::text(
        div()
            .flex_shrink_0()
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
            .max_w(px(t.size.list_who))
            .overflow_hidden()
            .text_ellipsis()
            .child(tag.name.clone()),
    )
    .when(has_added || has_removed, |el| {
        el.child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(t.space.s4))
                .font_family(t.font.mono.clone())
                .when(has_added, |counts| {
                    counts.child(
                        div()
                            .text_color(c.ok)
                            .child(format!("+{}", format_count(tag.total_added))),
                    )
                })
                .when(has_removed, |counts| {
                    counts.child(
                        div()
                            .text_color(c.attention_text)
                            .child(format!("\u{2212}{}", format_count(tag.total_removed))),
                    )
                }),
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
}
