//! Rendering and row-building helpers for the new-pane chooser.

use agent_interface_roster::views::Member;
use gpui::{AnyElement, Context, Div, SharedString, StyledText, Window, div, prelude::*, px};

use super::super::{
    agent_groups::{self, MachineHeader},
    components as ui,
    design::{self, colors, tokens},
    views::{self, Section, peer_rows},
};
use super::{NewPane, Purpose, catalog::*};

impl NewPane {
    /// The finder's card: its prompt, rows and keys, in the colours it is
    /// drawn in.
    fn card(&mut self, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let rows = self.rows();
        let keys: Vec<String> = rows.iter().map(row_key).collect();
        let searching = !self.query_lower.is_empty();
        // The first screen: its rows have number keys, and only its do.
        let plain = self.scope.is_none() && !searching;
        self.presented = presented(&rows, &keys, plain);
        let count = rows.iter().filter(|row| Self::selectable(row)).count();
        let bound = self.origin.has_provider();
        let reading = self.reconcile(&rows, &keys).wait;
        // Each listed member by name, found once for every row that shows one.
        let (_, listed_first, _) = index_members(
            self.team
                .as_ref()
                .map_or(&[][..], |team| team.members.as_slice()),
            &self.sessions,
            &self.origin,
        );
        let mut list = div()
            .id(SharedString::from(format!("new-pane-rows-{}", self.pane)))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(t.space.s2))
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        let connections_by_selection: std::collections::HashMap<
            (u8, &str, &str),
            &peer_rows::Entry,
        > = {
            let mut map = std::collections::HashMap::with_capacity(self.connections.len());
            for entry in &self.connections {
                map.entry(selection_key(&entry.selection)).or_insert(entry);
            }
            map
        };
        let mut number = 0;
        // What Enter does on the selected row, and the group Tab looks inside.
        let mut enter = SharedString::default();
        let mut inside = None;
        for ((child, row), chosen) in (0..).zip(rows).zip(keys) {
            let selectable = Self::selectable(&row);
            let selected = selectable && self.selected.as_deref() == Some(chosen.as_str());
            let numbered = plain && Self::numbered(&row);
            if numbered {
                number += 1;
            }
            let key = if selected {
                "↵".to_owned()
            } else if numbered && number <= 9 {
                number.to_string()
            } else {
                String::new()
            };
            if selected {
                if std::mem::take(&mut self.reveal) {
                    self.scroll.scroll_to_item(child);
                }
                enter = self.enter_label(&row);
                inside = Self::inside(&row);
            }
            let id = SharedString::from(format!("new-pane-{}-{number}-{chosen}", self.pane));
            // The button at a group row's end that searches inside it.
            let peek = |scope: Scope, cx: &mut Context<Self>| {
                ui::choice_peek_slot().child(
                    ui::icon_button(
                        format!("new-pane-peek-{}-{}", self.pane, scope.label()),
                        "chevron-right",
                    )
                    .on_click(cx.listener(move |chooser, _, window, cx| {
                        cx.stop_propagation();
                        let focus = chooser.field.read(cx).focus.clone();
                        window.focus(&focus, cx);
                        chooser.enter(scope, cx);
                    })),
                )
            };
            let element = match &row {
                Row::Heading(label, note) => {
                    ui::view_heading(*label, note.clone()).into_any_element()
                }
                Row::Terminal => ui::choice_frame(id, selected)
                    .child(ui::choice_tile(">_", selected, false))
                    .child(ui::choice_label(marked(TERMINAL, &self.query_lower)))
                    .child(ui::choice_description(if self.purpose.tab() {
                        "a shell in the launch directory"
                    } else {
                        TERMINAL_DESCRIPTION
                    }))
                    .child(ui::key_hint(if cfg!(target_os = "macos") {
                        "⌘↵"
                    } else {
                        "Ctrl+↵"
                    }))
                    .child(ui::choice_key(key))
                    .child(ui::choice_peek_slot())
                    .into_any_element(),
                Row::More => view_row(
                    id,
                    ("⋯", marked(MORE, &self.query_lower), MORE_DESCRIPTION),
                    "10 views",
                    key,
                    selected,
                )
                .child(peek(Scope::More, cx))
                .into_any_element(),
                Row::Everything => view_row(
                    id,
                    (
                        "↑",
                        StyledText::new(format!("Search everything for “{}”", self.query.trim())),
                        "",
                    ),
                    "",
                    key,
                    selected,
                )
                .child(ui::choice_peek_slot())
                .into_any_element(),
                Row::Tree(line, choosable, _) => {
                    let depth = line.depth();
                    // A top-level row's symbol sits in the middle of its tile's column.
                    ui::nested(
                        depth,
                        self.tree_row(
                            id,
                            line,
                            (key, chosen.clone(), *choosable),
                            (selected, &listed_first),
                            cx,
                        ),
                        (t.size.choice_tile - t.size.agent_symbol) / 2.0,
                        // Every level's line goes on through the gap above.
                        (t.space.s2, depth),
                    )
                }
                Row::Connection(selection) => {
                    let entry = selection
                        .as_ref()
                        .and_then(|s| connections_by_selection.get(&selection_key(s)).copied());
                    self.connection_row(id, entry, key, selected)
                        .into_any_element()
                }
                Row::Session(name) => ui::choice_frame(id, selected)
                    .child(tile_slot(ui::icon("terminal", t.size.icon, c.muted)))
                    .child(
                        ui::mono_with(marked(name.clone(), &self.query_lower))
                            .flex_1()
                            .text_color(c.text),
                    )
                    .child(ui::choice_key(key))
                    .child(ui::choice_peek_slot())
                    .into_any_element(),
                Row::View(view) => {
                    let view = &VIEWS[*view];
                    // Among everything, a view says which group it is from.
                    let note = if self.scope.is_none() {
                        view.group()
                    } else {
                        ""
                    };
                    let row = view_row(
                        id,
                        (
                            view.glyph,
                            marked(view.label, &self.query_lower),
                            view.description,
                        ),
                        note,
                        key,
                        selected,
                    );
                    if view.asks() {
                        row.child(peek(Scope::Agent, cx)).into_any_element()
                    } else {
                        row.child(ui::choice_peek_slot()).into_any_element()
                    }
                }
                Row::Section(index) => {
                    let section = &SECTIONS[*index];
                    // What it holds once read; among everything, else its group.
                    let count = match section.section {
                        Section::Documents => self.documents_count.clone(),
                        Section::Sheets => self.sheets_count.clone(),
                        _ => None,
                    };
                    let note = match count {
                        Some(count) => count.into(),
                        None if searching => SharedString::from("Workspace"),
                        None => SharedString::default(),
                    };
                    let row = view_row(
                        id,
                        (
                            section.glyph,
                            marked(section.label, &self.query_lower),
                            section.description,
                        ),
                        note,
                        key,
                        selected,
                    );
                    match Self::inside(&Row::Section(*index)) {
                        Some(shelf) => row.child(peek(shelf, cx)).into_any_element(),
                        None => row.child(ui::choice_peek_slot()).into_any_element(),
                    }
                }
                Row::Item(item) => {
                    let glyph = item
                        .shelf
                        .shelf()
                        .map_or("", |(.., section)| SECTIONS[section_index(section)].glyph);
                    let age = item
                        .at
                        .map(|at| views::ago(agent_interface_roster::views::now() as f64 - at))
                        .unwrap_or_default();
                    ui::choice_frame(id, selected)
                        .child(ui::choice_tile(glyph, selected, false))
                        .child(ui::choice_label(marked(
                            item.title.clone(),
                            &self.query_lower,
                        )))
                        .child(ui::choice_description(format!("by {}", item.author)))
                        .child(meta(age, c.muted))
                        .child(ui::choice_key(key))
                        .child(ui::choice_peek_slot())
                        .into_any_element()
                }
                Row::Whole(shelf) => {
                    let section = shelf
                        .shelf()
                        .map(|(.., section)| &SECTIONS[section_index(section)]);
                    let (glyph, label, description) = section.map_or(("", "", ""), |section| {
                        (section.glyph, section.label, section.description)
                    });
                    view_row(
                        id,
                        (
                            glyph,
                            StyledText::new(format!("Open the {label} view")),
                            description,
                        ),
                        "",
                        key,
                        selected,
                    )
                    .child(ui::choice_peek_slot())
                    .into_any_element()
                }
                Row::Pick(view) => ui::choice_frame(id, selected)
                    .child(tile_slot(ui::icon("user", t.size.icon, c.muted)))
                    .child(
                        ui::mono_with(marked(
                            view.agent.clone().unwrap_or_default(),
                            &self.query_lower,
                        ))
                        .flex_1()
                        .text_color(c.text),
                    )
                    .child(ui::choice_key(key))
                    .child(ui::choice_peek_slot())
                    .into_any_element(),
            };
            list = list.child(if selectable {
                div()
                    .id(SharedString::from(format!(
                        "new-pane-pick-{}-{chosen}",
                        self.pane
                    )))
                    .on_click(cx.listener(move |chooser, _, _, cx| {
                        cx.stop_propagation();
                        chooser.selected = Some(chosen.clone());
                        chooser.activate(cx);
                    }))
                    .child(element)
                    .into_any_element()
            } else {
                element
            });
        }
        let status = match (&self.sessions_error, self.scope) {
            (Some(error), None) => Some(error.clone()),
            _ if count == 0 && reading => Some("Looking…".to_owned()),
            _ if count == 0 && self.scope == Some(Scope::Agent) => {
                Some("No agent to choose. Agent Backbone may not have answered yet.".to_owned())
            }
            _ if count == 0 => Some("Nothing matches.".to_owned()),
            _ if self.loading && plain && !bound => Some("Looking for sessions…".to_owned()),
            _ => None,
        };
        if let Some(status) = status {
            list = list.child(
                ui::text(
                    div()
                        .px(px(t.space.s10))
                        .py(px(t.space.s8))
                        .text_color(c.muted),
                    &t.text.body,
                )
                .child(status),
            );
        }
        let placeholder = match self.scope {
            Some(scope) => scope.placeholder(),
            None if bound => "Type a view, an agent, a document or a sheet",
            None => "Type a session's name",
        };
        // The prompt row heads the card, ruled off from its list.
        let prompt = ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s10))
                .h(px(t.size.prompt))
                .px(px(t.space.s14))
                .border_b(px(t.size.hairline))
                .border_color(c.line)
                .text_color(c.text),
            &t.text.row,
        )
        .child(
            ui::text(
                div()
                    .flex_shrink_0()
                    .font_family(t.font.mono.clone())
                    .text_color(c.accent_text),
                &t.text.row_selected,
            )
            .child("›"),
        )
        .children(
            self.scope
                .map(|scope| ui::tag(scope.label(), ui::Tone::Tag)),
        )
        .child(
            peer_rows::hinted(&self.field, placeholder, cx)
                .flex_basis(px(t.size.prompt_field))
                .font_family(t.font.mono.clone()),
        )
        // Enter does nothing while no row is chosen. In a narrow pane
        // its words give way to the text.
        .when(!enter.is_empty(), |prompt| {
            prompt.child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .child(ui::keycap("↵"))
                    .child(
                        ui::text(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(c.muted),
                            &t.text.meta,
                        )
                        .child(enter),
                    ),
            )
        });
        let mut hints: Vec<(&'static str, SharedString, bool)> =
            vec![("↑↓", "move".into(), false), ("↵", "open".into(), false)];
        if bound {
            hints.push((
                "⇥",
                match inside {
                    Some(scope) => format!("search inside {}", scope.label()).into(),
                    None => "search inside a group".into(),
                },
                inside.is_some(),
            ));
        }
        // Escape clears the text, then leaves the group, then does what the
        // finder is open for, if anything.
        let escape = if searching {
            Some("clear")
        } else if self.scope.is_some() {
            Some("back to everything")
        } else {
            self.purpose.escape()
        };
        let footer = ui::hint_row(&hints, escape.map(|action| ("esc", action.into())));
        // Lifted as a quick view is: a step lighter than the panes in a dark
        // theme; a light theme keeps its field colour.
        div()
            .w_full()
            .max_w(px(t.size.prompt_column))
            .min_h_0()
            .flex()
            .flex_col()
            .rounded(px(t.radius.popover))
            .overflow_hidden()
            .bg(if t.light { c.field } else { c.surface })
            .border(px(t.size.hairline))
            .border_color(if t.light { c.line_strong } else { c.line })
            .shadow(ui::popover_shadow())
            .child(prompt)
            .child(
                list.pt(px(t.space.s6))
                    .px(px(t.space.s8))
                    .pb(px(t.space.s6)),
            )
            .child(footer)
    }
}

impl Render for NewPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let card = design::Lifted(design::with_lifted(|| self.card(cx)).into_any_element());
        let caption = ui::text(
            div()
                .flex_shrink_0()
                .pt(px(t.space.s12))
                .text_center()
                .text_color(c.muted),
            &t.text.meta,
        )
        .child(self.purpose.caption());
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .px(px(t.space.s24))
            .pb(px(t.space.s24))
            // Room above the card, which a short pane takes back first.
            .child(
                div()
                    .flex_basis(px(t.size.finder_top))
                    .flex_shrink(4.0)
                    .min_h(px(t.space.s12)),
            )
            // A saved pane's finder fills it; a draft's shows what is behind.
            .when(self.purpose == Purpose::Pane, |el| el.bg(c.surface))
            .when_some(self.purpose.first_tab(), |el, name| {
                el.child(
                    ui::text(
                        div().flex_shrink_0().text_color(c.text),
                        &t.text.empty_title,
                    )
                    .child(format!("{name} has no tabs")),
                )
                .child(
                    ui::text(
                        div()
                            .flex_shrink_0()
                            .pt(px(t.space.s6))
                            .pb(px(t.space.s20))
                            .text_color(c.muted),
                        &t.text.body,
                    )
                    .child(
                        "Choose what the first tab opens with. \
                         New tabs start in the launch directory.",
                    ),
                )
            })
            .child(card)
            .child(caption)
            .capture_key_down(cx.listener(|chooser, event: &gpui::KeyDownEvent, _, cx| {
                if chooser.field.read(cx).composing() {
                    return;
                }
                if chooser.key(&event.keystroke, cx) {
                    cx.stop_propagation();
                }
            }))
    }
}

/// An agent's runtime beside its name; none while it is not known.
fn runtime_badge(member: &Member) -> Option<Div> {
    (!member.runtime.is_empty()).then(|| ui::badge(member.runtime.clone()))
}

/// What Enter does on a selected row under an agent.
fn attach_hint(label: &'static str) -> Div {
    let t = tokens();
    ui::text(
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .text_color(colors().muted),
        &t.text.meta,
    )
    .child(ui::key_hint("↵"))
    .child(label)
}

/// Text in `meta` that gives way first.
fn meta(text: impl Into<SharedString>, color: gpui::Rgba) -> Div {
    ui::text(
        div().flex_shrink_0().whitespace_nowrap().text_color(color),
        &tokens().text.meta,
    )
    .child(text.into())
}

/// A child row's frame that cannot be chosen: a `choice_frame`'s layout,
/// without its pointer, hover or selection.
fn quiet_frame(id: SharedString) -> gpui::Stateful<Div> {
    let t = tokens();
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s10))
        .h(px(t.size.row))
        .px(px(t.space.s10))
        .rounded(px(t.radius.row))
        .relative()
}

/// The column a row's symbol sits in, as wide as a view's tile, so every
/// label starts on one line.
fn tile_slot(symbol: impl IntoElement) -> Div {
    div()
        .flex_shrink_0()
        .size(px(tokens().size.choice_tile))
        .flex()
        .items_center()
        .justify_center()
        .child(symbol)
}

/// A one-line row of a view: its glyph tile, label, a description that
/// gives way first, a note and its key.
fn view_row(
    id: SharedString,
    (glyph, label, description): (&'static str, StyledText, &'static str),
    note: impl Into<SharedString>,
    key: String,
    selected: bool,
) -> gpui::Stateful<Div> {
    ui::choice_frame(id, selected)
        .child(ui::choice_tile(glyph, selected, false))
        .child(ui::choice_label(label))
        .child(ui::choice_description(description))
        .child(meta(note, colors().muted))
        .child(ui::choice_key(key))
}

/// A fold's chevron as a button.
fn chevron(id: String, open: bool) -> gpui::Stateful<Div> {
    chevron_mark(open)
        .id(SharedString::from(id))
        .cursor_pointer()
        .hover(|el| el.bg(colors().selected))
}

/// A fold's chevron showing only its state, as under a filter.
fn chevron_mark(open: bool) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .size(px(t.space.s20))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.radius.icon_button))
        .child(ui::icon(
            if open {
                "chevron-down"
            } else {
                "chevron-right"
            },
            t.size.icon,
            c.muted,
        ))
}

impl NewPane {
    /// A line of the agents tree.
    fn tree_row(
        &self,
        id: SharedString,
        line: &agent_groups::Row,
        (key, chosen, choosable): (String, String, bool),
        (selected, listed): (bool, &std::collections::HashMap<&str, &Member>),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let member = |name: &str| listed.get(name).copied();
        let (t, c) = (tokens(), colors());
        let child = || ui::choice_frame(id.clone(), selected).h(px(t.size.row));
        let tag = |machine: &Option<MachineHeader>| {
            machine
                .as_ref()
                .map(|machine| ui::machine_tag(&machine.name, machine.presence.attention()))
        };
        let fill = || div().flex_1().min_w_0();
        // A review's, browser's or swarm's symbol and label, as the panel's.
        let (symbol, label) = ui::tree_line(line).unzip();
        // A label that takes the room left.
        let filling = |label: Div| {
            label
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
        };
        match line {
            agent_groups::Row::Agent {
                name,
                state,
                machine,
                counts,
                children,
                expanded,
            } => {
                let member = member(name);
                let status = self.agents.get(name);
                let toggled = name.clone();
                let open = *expanded;
                // A filter shows what matches and never folds: there the
                // chevron only shows the state.
                let filtered = !self.query.is_empty();
                let slot = ui::choice_peek_slot()
                    .flex()
                    .justify_center()
                    .when(*children && filtered, |slot| slot.child(chevron_mark(open)));
                let slot = slot.when(*children && !filtered, |slot| {
                    slot.child(
                        chevron(format!("new-pane-fold-{}-{name}", self.pane), open).on_click(
                            cx.listener(move |chooser, _, _, cx| {
                                cx.stop_propagation();
                                if chooser.expanded.remove(&toggled) {
                                    // Closed, it keeps the selection, on itself.
                                    chooser.selected = Some(chosen.clone());
                                    chooser.disarmed = false;
                                } else {
                                    chooser.expanded.insert(toggled.clone());
                                }
                                cx.notify();
                            }),
                        ),
                    )
                });
                ui::choice_frame(id, selected)
                    .child(tile_slot(ui::agent_symbol(ui::shown_state(
                        *state,
                        status.stale,
                    ))))
                    .child(
                        ui::mono_with(marked(name.clone(), &self.query_lower))
                            .flex_shrink_0()
                            .text_color(c.text),
                    )
                    .children(member.and_then(runtime_badge))
                    .child(
                        ui::text(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(c.muted),
                            &t.text.meta,
                        )
                        .child(member.map(folder).unwrap_or_default()),
                    )
                    .children(tag(machine))
                    .children(ui::glance_counts(counts, None))
                    .child(ui::text(
                        ui::agent_status_text(&status).flex_shrink_0(),
                        &t.text.meta,
                    ))
                    .child(ui::choice_key(key))
                    .child(slot)
                    .into_any_element()
            }
            agent_groups::Row::Member {
                name,
                short,
                state,
                machine,
                ..
            } => child()
                // A stale state is not shown as current, as the panel does.
                .child(ui::agent_symbol(ui::shown_state(
                    *state,
                    self.agents.get(name).stale,
                )))
                .child(
                    ui::mono_with(marked(short.clone(), &self.query_lower))
                        .flex_shrink_0()
                        .text_color(c.text),
                )
                .children(member(name).and_then(runtime_badge))
                .children(tag(machine))
                .child(fill())
                // Only a member's row says what Enter does, as the board shows.
                // As the hint bar says it.
                .children(selected.then(|| {
                    let remote = member(name).and_then(|m| self.origin.remote_profile(m));
                    attach_hint(if remote.is_some() {
                        "open remote terminal"
                    } else {
                        "attach here"
                    })
                }))
                .into_any_element(),
            // One that cannot be chosen looks it: no pointer, no hover.
            agent_groups::Row::Review { review, .. } => (if choosable {
                child()
            } else {
                quiet_frame(id.clone())
            })
            .children(symbol)
            .children(label.map(filling))
            .child(meta(
                match (&review.effort, review.review) {
                    (_, false) => "run".to_owned(),
                    (Some(effort), true) => format!("review · {effort}"),
                    (None, true) => "review".to_owned(),
                },
                c.muted,
            ))
            .into_any_element(),
            agent_groups::Row::Browser { .. } => child()
                .children(symbol)
                .children(label.map(filling))
                .child(meta("browser", c.muted))
                .into_any_element(),
            agent_groups::Row::Swarm {
                initiator,
                name,
                members,
                listed,
                expanded,
            } => {
                let key = agent_groups::swarm_key(initiator, name);
                // A filter never folds, so it shows no chevron.
                let right = if *expanded || *listed == 0 || !self.query.is_empty() {
                    meta("open all as a tab", c.muted).into_any_element()
                } else {
                    chevron(format!("new-pane-swarm-{}-{key}", self.pane), false)
                        .on_click(cx.listener(move |chooser, _, _, cx| {
                            cx.stop_propagation();
                            if chooser.query.is_empty() {
                                chooser.collapsed_swarms.remove(&key);
                                cx.notify();
                            }
                        }))
                        .into_any_element()
                };
                child()
                    .children(symbol)
                    .children(label.map(|label| label.flex_shrink_0()))
                    .child(meta(
                        match members.len() {
                            1 => "swarm · 1 agent".to_owned(),
                            count => format!("swarm · {count} agents"),
                        },
                        c.muted,
                    ))
                    .child(fill())
                    .child(right)
                    .into_any_element()
            }
        }
    }

    /// A connection or request of this profile, or with none, all of them.
    fn connection_row(
        &self,
        id: SharedString,
        entry: Option<&peer_rows::Entry>,
        key: String,
        selected: bool,
    ) -> gpui::Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let row = ui::choice_frame(id, selected);
        let Some(entry) = entry else {
            return row
                .child(tile_slot(ui::icon_slot("link-2")))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(c.text)
                        .child(marked(ALL_CONNECTIONS, &self.query_lower)),
                )
                .child(
                    ui::text(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c.text_2),
                        &t.text.meta,
                    )
                    .child(ALL_CONNECTIONS_DESCRIPTION),
                )
                .child(ui::choice_key(key))
                .child(ui::choice_peek_slot());
        };
        row.child(tile_slot(peer_rows::peer_mark(
            entry.name.as_deref(),
            t.size.agent_symbol,
        )))
        .child(
            div()
                .flex_shrink_0()
                .text_color(peer_rows::name_color(entry.name.as_deref()))
                .child(marked(
                    peer_rows::display_name(entry.name.as_deref()).to_owned(),
                    &self.query_lower,
                )),
        )
        .children(entry.connected.then(|| meta("connected", c.ok)))
        .child(div().flex_1().min_w_0())
        .children(
            entry
                .badge
                .as_ref()
                .map(|(label, badge)| peer_rows::badge(label, *badge)),
        )
        .child(ui::choice_key(key))
        .child(ui::choice_peek_slot())
    }
}
