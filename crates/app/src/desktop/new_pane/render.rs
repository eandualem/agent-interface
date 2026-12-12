//! Rendering and row-building helpers for the new-pane chooser.

use agent_interface_roster::views::Member;
use gpui::{AnyElement, Context, Div, SharedString, StyledText, Window, div, prelude::*, px};

use super::super::{
    agent_groups::{self, MachineHeader},
    components as ui,
    design::{colors, tokens},
    views::{self, Section, peer_rows},
};
use super::{NewPane, Purpose, catalog::*};

impl NewPane {
    /// The prompt over the listing.
    fn listing(&mut self, cx: &mut Context<Self>) -> Div {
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
        for ((child, row), chosen) in (0..).zip(rows).zip(keys) {
            let selectable = Self::selectable(&row);
            let selected = selectable && self.selected.as_deref() == Some(chosen.as_str());
            let numbered = plain && Self::numbered(&row);
            if numbered {
                number += 1;
            }
            let key = if numbered && number <= 9 {
                number.to_string()
            } else {
                String::new()
            };
            if selected && std::mem::take(&mut self.reveal) {
                self.scroll.scroll_to_item(child);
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
                Row::Heading(label, note) => heading(label, note).into_any_element(),
                Row::Terminal => entry_row(
                    id,
                    selected,
                    glyph(">_"),
                    (marked(TERMINAL_NAME, &self.query_lower), None),
                    match &self.folder {
                        Some(folder) => folder.clone().into(),
                        None if self.purpose.tab() => "a shell in the launch directory".into(),
                        None => TERMINAL_DESCRIPTION.into(),
                    },
                    key,
                )
                .into_any_element(),
                Row::More => entry_row(
                    id,
                    selected,
                    glyph("⋯"),
                    (marked(MORE.to_lowercase(), &self.query_lower), None),
                    MORE_DESCRIPTION.into(),
                    key,
                )
                .child(peek(Scope::More, cx))
                .into_any_element(),
                Row::Everything => entry_row(
                    id,
                    selected,
                    glyph("↑"),
                    (
                        StyledText::new(format!("search everything for “{}”", self.query.trim())),
                        None,
                    ),
                    SharedString::default(),
                    key,
                )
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
                Row::Session(name) => entry_row(
                    id,
                    selected,
                    ui::icon("terminal", t.size.icon, c.muted).into_any_element(),
                    (marked(name.clone(), &self.query_lower), None),
                    SharedString::default(),
                    key,
                )
                .into_any_element(),
                Row::View(view) => {
                    let view = &VIEWS[*view];
                    let row = entry_row(
                        id,
                        selected,
                        glyph(view.glyph),
                        (marked(view.label.to_lowercase(), &self.query_lower), None),
                        view.description.into(),
                        key,
                    );
                    if view.asks() {
                        row.child(peek(Scope::Agent, cx)).into_any_element()
                    } else {
                        row.into_any_element()
                    }
                }
                Row::Section(index) => {
                    let section = &SECTIONS[*index];
                    // Documents and sheets say how many there are and the latest.
                    let (mark, live) = match section.section {
                        Section::Documents => (
                            ui::icon("file-text", t.size.icon, c.muted).into_any_element(),
                            shelf_line(self.documents_count.as_deref(), &self.documents),
                        ),
                        Section::Sheets => (
                            ui::icon("sheet", t.size.icon, c.muted).into_any_element(),
                            shelf_line(self.sheets_count.as_deref(), &self.sheets),
                        ),
                        _ => (glyph(section.glyph), section.description.into()),
                    };
                    let row = entry_row(
                        id,
                        selected,
                        mark,
                        (
                            marked(section.label.to_lowercase(), &self.query_lower),
                            None,
                        ),
                        live,
                        key,
                    );
                    // Tab searches inside documents and sheets; the board draws no button.
                    row.into_any_element()
                }
                Row::Item(item) => {
                    let mark = match item.shelf {
                        Scope::Sheets => "sheet",
                        _ => "file-text",
                    };
                    let age = item
                        .at
                        .map(|at| views::ago(agent_interface_roster::views::now() as f64 - at))
                        .unwrap_or_default();
                    entry_row(
                        id,
                        selected,
                        ui::icon(mark, t.size.icon, c.muted).into_any_element(),
                        (marked(item.title.clone(), &self.query_lower), None),
                        format!("by {} · {age}", item.author).into(),
                        key,
                    )
                    .into_any_element()
                }
                Row::Whole(shelf) => {
                    let section = shelf
                        .shelf()
                        .map(|(.., section)| &SECTIONS[section_index(section)]);
                    let (label, description) =
                        section.map_or(("", ""), |section| (section.label, section.description));
                    entry_row(
                        id,
                        selected,
                        glyph("≡"),
                        (
                            StyledText::new(format!("all {}", label.to_lowercase())),
                            None,
                        ),
                        description.into(),
                        key,
                    )
                    .into_any_element()
                }
                Row::Pick(view) => entry_row(
                    id,
                    selected,
                    ui::icon("user", t.size.icon, c.muted).into_any_element(),
                    (
                        marked(view.agent.clone().unwrap_or_default(), &self.query_lower),
                        None,
                    ),
                    SharedString::default(),
                    key,
                )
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
            _ if count == 0 => Some("Nothing by that name.".to_owned()),
            _ if self.loading && plain && !bound => Some("Looking for sessions…".to_owned()),
            _ => None,
        };
        if let Some(status) = status {
            list = list.child(
                ui::text(
                    div()
                        .pl(px(t.space.s6))
                        .pt(px(t.space.s6))
                        .text_color(c.muted),
                    &t.text.row,
                )
                .child(status),
            );
        }
        let placeholder = match self.scope {
            Some(scope) => scope.placeholder(),
            None if bound => "a view, an agent, a document or a sheet",
            None => "a session's name",
        };
        // The pane is the prompt: its mark, a block cursor while nothing is
        // typed, and the text.
        let prompt = ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s8))
                .h(px(t.size.prompt))
                .font_family(t.font.mono.clone())
                .text_color(c.text),
            &t.text.row,
        )
        .child(
            ui::text(
                div().flex_shrink_0().text_color(c.accent_text),
                &t.text.row_selected,
            )
            .child("›"),
        )
        .children(
            self.scope
                .map(|scope| ui::tag(scope.label(), ui::Tone::Tag)),
        )
        .when(self.query.is_empty(), |prompt| {
            prompt.child(
                div()
                    .flex_shrink_0()
                    .w(px(t.space.s8))
                    .h(px(t.space.s16))
                    .bg(c.accent),
            )
        })
        .child(
            peer_rows::hinted(&self.field, placeholder, cx)
                .flex_1()
                .min_w_0()
                .font_family(t.font.mono.clone()),
        );
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(prompt)
            .child(list.mt(px(t.space.s12)).mx(px(-t.space.s6)))
    }
}

impl Render for NewPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        div()
            .size_full()
            .flex()
            .flex_col()
            .pt(px(t.space.s10))
            .px(px(t.space.s16))
            .pb(px(t.space.s12))
            // A saved pane's finder fills it; a draft's shows what is behind.
            .when(self.purpose == Purpose::Pane, |el| el.bg(c.surface))
            .when_some(self.purpose.first_tab(), |el, name| {
                el.child(
                    ui::text(
                        div()
                            .flex_shrink_0()
                            .pb(px(t.space.s12))
                            .text_color(c.muted),
                        &t.text.body,
                    )
                    .child(format!(
                        "{name} has no tabs. Choose what the first one opens with."
                    )),
                )
            })
            .child(self.listing(cx))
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

/// A small-caps group label over the listing, on the names' line.
fn heading(label: &str, note: &str) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .flex_shrink_0()
            .items_end()
            .gap(px(t.space.s8))
            .h(px(t.space.s24))
            .pb(px(t.space.s2))
            .pl(px(t.space.s12 + t.space.s16))
            .text_color(c.muted),
        &t.text.label,
    )
    .child(label.to_owned())
    .when(!note.is_empty(), |el| el.child(note.to_owned()))
}

/// A mark drawn in the mono face.
fn glyph(mark: &'static str) -> AnyElement {
    let c = colors();
    ui::text(
        div()
            .font_family(tokens().font.mono.clone())
            .text_color(c.muted),
        &tokens().text.key,
    )
    .child(mark)
    .into_any_element()
}

/// How many there are and the latest, as Documents' and Sheets' rows say.
fn shelf_line(count: Option<&str>, items: &[std::rc::Rc<Item>]) -> SharedString {
    match (count, items.first()) {
        (Some(count), Some(latest)) => format!("{count} · latest “{}”", latest.title).into(),
        (Some(count), None) => count.to_owned().into(),
        _ => SharedString::default(),
    }
}

/// One row of the listing: the prompt's mark on the chosen row, the row's
/// mark, its name, an agent's state in words, what is live there, and its
/// number key.
fn entry_row(
    id: SharedString,
    selected: bool,
    mark: AnyElement,
    (name, state): (StyledText, Option<(&'static str, gpui::Rgba)>),
    live: SharedString,
    key: String,
) -> gpui::Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s10))
        .h(px(t.size.entry_row))
        .pl(px(t.space.s6))
        .pr(px(t.space.s8))
        .rounded(px(t.radius.menu_item))
        .cursor_pointer()
        .whitespace_nowrap()
        .when(selected, |el| el.bg(c.selected))
        .when(!selected, |el| el.hover(|el| el.bg(c.hover)))
        .child(
            ui::text(
                div()
                    .flex_shrink_0()
                    .w(px(t.space.s12))
                    .font_family(t.font.mono.clone())
                    .text_color(c.accent_text),
                &t.text.row_selected,
            )
            .when(selected, |el| el.child("›")),
        )
        .child(
            div()
                .flex_shrink_0()
                .w(px(t.space.s14))
                .flex()
                .justify_center()
                .child(mark),
        )
        .child(
            ui::text(
                div()
                    .flex_shrink_0()
                    .w(px(t.size.entry_name))
                    .overflow_hidden()
                    .text_ellipsis()
                    .font_family(t.font.mono.clone())
                    .text_color(if selected { c.text } else { c.text_2 }),
                if selected {
                    &t.text.row_selected
                } else {
                    &t.text.row
                },
            )
            .child(name),
        )
        .when_some(state, |el, (word, color)| {
            el.child(
                ui::text(
                    div()
                        .flex_shrink_0()
                        .min_w(px(t.size.entry_state))
                        .text_color(color),
                    &t.text.status,
                )
                .child(word),
            )
        })
        .child(
            ui::text(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(c.muted),
                &t.text.row,
            )
            .child(live),
        )
        .when(!key.is_empty(), |el| {
            el.child(
                ui::keycap(key)
                    .bg(gpui::transparent_black())
                    .text_color(c.muted),
            )
        })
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
                let shown = ui::shown_state(*state, status.stale);
                let color = if shown.needs_you() {
                    c.attention_text
                } else if shown.working() {
                    c.accent_text
                } else {
                    c.muted
                };
                // What it is on: its direction now, else its folder.
                let live = self
                    .directions
                    .get(name.as_str())
                    .cloned()
                    .or_else(|| member.map(folder))
                    .unwrap_or_default();
                entry_row(
                    id,
                    selected,
                    ui::agent_symbol(shown).into_any_element(),
                    (
                        marked(name.clone(), &self.query_lower),
                        Some((shown.word(), color)),
                    ),
                    live.into(),
                    key,
                )
                .children(tag(machine))
                .children(ui::glance_counts(counts, None))
                .when(*children, |row| row.child(slot))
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
        let Some(peer) = entry else {
            return entry_row(
                id,
                selected,
                ui::icon("link-2", t.size.icon, c.muted).into_any_element(),
                (
                    marked(ALL_CONNECTIONS.to_lowercase(), &self.query_lower),
                    None,
                ),
                ALL_CONNECTIONS_DESCRIPTION.into(),
                key,
            );
        };
        entry_row(
            id,
            selected,
            peer_rows::peer_mark(peer.name.as_deref(), t.size.agent_symbol).into_any_element(),
            (
                marked(
                    peer_rows::display_name(peer.name.as_deref()).to_owned(),
                    &self.query_lower,
                ),
                peer.connected.then_some(("connected", c.ok)),
            ),
            SharedString::default(),
            key,
        )
        .children(
            peer.badge
                .as_ref()
                .map(|(label, badge)| peer_rows::badge(label, *badge)),
        )
    }
}
