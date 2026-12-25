//! Jump (Command-K): search tabs, panes, agents and commands across every
//! workspace, and go to the chosen one.

use crate::desktop::components::Scrolling as _;
use gpui::{
    Context, Entity, Pixels, Point, ScrollHandle, SharedString, Subscription, Window, div,
    prelude::*, px,
};

use super::{
    Browser, components as ui,
    design::{colors, tokens},
    layout_edit::Create,
    name::{NameEvent, NameField},
    silence::Silence,
};
use agent_interface_code::finder;
use agent_interface_model::Direction;
use ui::AgentState;

#[cfg(test)]
mod tests;

/// The open jump popover.
pub(super) struct Jump {
    pub(super) field: Entity<NameField>,
    query: String,
    index: usize,
    displayed: Vec<Hit>,
    ticket: std::rc::Rc<()>,
    scroll: ScrollHandle,
    _events: Subscription,
}

impl Jump {
    /// Whether an input method is composing in the search field.
    pub(super) fn composing(&self, cx: &gpui::App) -> bool {
        self.field.read(cx).composing()
    }
}

/// Where a result goes.
#[derive(Clone)]
pub(super) enum Target {
    Tab {
        origin: super::navigation_origin::Origin,
        tab: String,
    },
    Pane {
        origin: super::navigation_origin::Origin,
        tab: String,
        pane: String,
    },
    Agent(super::navigation_origin::AgentTarget),
    Command(Create, Option<super::creation_origin::Target>),
    NewWorkspace,
    Connections(super::creation_origin::Target),
    Access(super::creation_origin::Target),
    Settings,
}

/// One result row.
#[derive(Clone)]
pub(super) struct Hit {
    pub group: &'static str,
    pub label: String,
    pub meta: String,
    pub agent: Option<AgentState>,
    pub target: Target,
}

impl Browser {
    /// Open the jump popover at `at`, or close it if it is open.
    pub(super) fn open_jump(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.jump.is_some() {
            self.close_jump(window, cx);
            return;
        }
        self.close_menus();
        self.menu_at = Some(at);
        let field = cx.new(|cx| NameField::search(window, cx));
        let events = cx.subscribe_in(&field, window, |browser, sender, event, window, cx| {
            if !browser
                .jump
                .as_ref()
                .is_some_and(|jump| jump.field == *sender)
            {
                return;
            }
            match event {
                NameEvent::Changed(query) => {
                    if let Some(jump) = &mut browser.jump {
                        jump.query = query.clone();
                        jump.index = 0;
                        jump.displayed.clear();
                        jump.scroll = ScrollHandle::new();
                    }
                }
                NameEvent::Save => browser.jump_go(window, cx),
                NameEvent::Cancel => browser.close_jump(window, cx),
            }
            cx.notify();
        });
        let focus = field.read(cx).focus.clone();
        window.focus(&focus, cx);
        self.jump = Some(Jump {
            field,
            query: String::new(),
            index: 0,
            displayed: Vec::new(),
            ticket: std::rc::Rc::new(()),
            scroll: ScrollHandle::new(),
            _events: events,
        });
        cx.notify();
    }

    pub(super) fn close_jump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.jump = None;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// Move the highlighted result.
    pub(super) fn jump_move(&mut self, step: isize, cx: &mut Context<Self>) {
        if let Some(jump) = &mut self.jump
            && !jump.displayed.is_empty()
        {
            let hits = &jump.displayed;
            jump.index = (jump.index as isize + step).rem_euclid(hits.len() as isize) as usize;
            // Each group's heading is a row before its results; reveal the
            // highlighted result's row.
            let headings = hits[..=jump.index]
                .iter()
                .enumerate()
                .filter(|(at, hit)| *at == 0 || hits[at - 1].group != hit.group)
                .count();
            jump.scroll.scroll_to_item(jump.index + headings);
            cx.notify();
        }
    }

    /// Every result the query finds, in group order and the best of each group
    /// first.
    pub(super) fn jump_hits(&self) -> Vec<Hit> {
        let query = self
            .jump
            .as_ref()
            .map(|jump| jump.query.to_lowercase())
            .unwrap_or_default();
        self.jump_hits_for(&query)
    }

    /// [`Self::jump_hits`] for a query in small letters. Each group is given to
    /// the finder in the order it has with nothing typed, which stays between
    /// equally good ones.
    fn jump_hits_for(&self, query: &str) -> Vec<Hit> {
        let mut hits = Vec::new();
        let states = self.agent_states();
        if let Some(layout) = &self.layout {
            let spaces = layout.model().workspaces.iter();
            let tabs: Vec<_> = spaces
                .flat_map(|space| space.tabs.iter().map(move |tab| (space, tab)))
                .collect();
            for at in finder::rank(query, tabs.iter().map(|(_, tab)| tab.name.as_str())) {
                let (space, tab) = tabs[at];
                hits.push(Hit {
                    group: "TABS",
                    label: tab.name.clone(),
                    meta: space.name.clone(),
                    agent: None,
                    target: Target::Tab {
                        origin: self.origin_of(space),
                        tab: tab.id.clone(),
                    },
                });
            }
            let mut panes = Vec::new();
            for (space, tab) in tabs {
                for leaf in tab.tree.leaves() {
                    if let Some(attachment) = &leaf.attachment {
                        panes.push((space, tab, leaf, attachment));
                    }
                }
            }
            let sessions = panes.iter().map(|(.., shown)| shown.session.as_str());
            for at in finder::rank(query, sessions) {
                let (space, tab, leaf, attachment) = panes[at];
                hits.push(Hit {
                    group: "PANES",
                    label: attachment.session.clone(),
                    meta: format!("{} · {}", tab.name, space.name),
                    agent: self.attachment_state_in(space, attachment),
                    target: Target::Pane {
                        origin: self.origin_of(space),
                        tab: tab.id.clone(),
                        pane: leaf.id.clone(),
                    },
                });
            }
        }
        if let Some(states) = &states {
            let active = self.active_agents();
            let local_machine = active.and_then(|agents| agents.local_machine_id());
            // The name of the machine an agent runs on, when that is another one.
            let remote_machine = |name: &str| {
                let agents = active?;
                let machine = agents.machine(name)?;
                local_machine
                    .as_deref()
                    .is_some_and(|local| local != machine.id.as_str())
                    .then(|| agents.machine_display_name(&machine))
            };
            let mut agents: Vec<_> = states.iter().collect();
            agents.sort_by_key(|(name, state)| (!state.needs_you(), name.to_lowercase()));
            let agents: Vec<_> = agents
                .into_iter()
                .map(|(name, state)| (name, state, remote_machine(name)))
                .collect();
            let paths: Vec<_> = agents
                .iter()
                .map(|(name, _, machine)| agent_path(name, machine.as_deref()))
                .collect();
            for at in finder::rank(query, paths.iter().map(String::as_str)) {
                let (name, state, remote_machine) = &agents[at];
                let Some(target) = self.agent_target(name) else {
                    continue;
                };
                let stale = active.is_some_and(|agents| agents.get(name).stale);
                let word = if stale {
                    if **state == AgentState::Unknown {
                        "stale".to_owned()
                    } else {
                        format!("{} · stale", state.word())
                    }
                } else {
                    state.word().to_owned()
                };
                let meta = match remote_machine {
                    Some(machine) => format!("{word} · {machine}"),
                    None => word,
                };
                hits.push(Hit {
                    group: "AGENTS",
                    label: (*name).clone(),
                    meta,
                    agent: Some(ui::shown_state(**state, stale)),
                    target: Target::Agent(target),
                });
            }
            // Those that are offline only once something is typed, and after all that
            // run, however well they match.
            let offline = active.filter(|_| !query.trim().is_empty());
            let offline = offline.and_then(|agents| agents.offline());
            let offline: Vec<_> = offline
                .unwrap_or_default()
                .into_iter()
                .map(|name| (remote_machine(&name), name))
                .collect();
            let paths: Vec<_> = offline
                .iter()
                .map(|(machine, name)| agent_path(name, machine.as_deref()))
                .collect();
            for at in finder::rank(query, paths.iter().map(String::as_str)) {
                let (machine, name) = &offline[at];
                let Some((agents, target)) = active.zip(self.agent_target(name)) else {
                    continue;
                };
                let known = agents.known(name);
                // Why nothing is known of it stands for its state, and names a
                // machine that is out of reach itself.
                let away = matches!(agents.silence(name), Some(Silence::Away { .. }));
                let silence = known.silence.clone();
                let word = silence.unwrap_or_else(|| known.state.word().to_owned());
                let meta = match machine.as_ref().filter(|_| !away) {
                    Some(machine) => format!("{word} · {machine}"),
                    None => word,
                };
                hits.push(Hit {
                    group: "AGENTS",
                    label: name.clone(),
                    meta,
                    agent: Some(known.state),
                    target: Target::Agent(target),
                });
            }
        }
        let commands = self.jump_commands();
        let texts = commands.iter().map(|hit| match hit.target {
            // Access holds the named browsers too, so either word finds it.
            Target::Access(_) => "Browsers/Access",
            _ => hit.label.as_str(),
        });
        for at in finder::rank(query, texts) {
            let hit = commands[at].clone();
            let whole = matches!(
                (&hit.target, query),
                (Target::Connections(_), "connections")
                    | (Target::Access(_), "access" | "browsers")
            );
            if whole {
                hits.insert(0, hit);
            } else {
                hits.push(hit);
            }
        }
        hits
    }

    /// Every command there is now.
    fn jump_commands(&self) -> Vec<Hit> {
        let command = |label: &str, meta: &str, target| Hit {
            group: "COMMANDS",
            label: label.into(),
            meta: meta.into(),
            agent: None,
            target,
        };
        let here = self.creation_target();
        let mut commands = Vec::new();
        if self.connections_workspace().is_some()
            && let Some(here) = &here
        {
            commands.extend([
                command("Connections", "", Target::Connections(here.clone())),
                command(
                    "Access",
                    "agents and browsers",
                    Target::Access(here.clone()),
                ),
            ]);
        }
        let split = |direction| Target::Command(Create::Split(direction), here.clone());
        commands.extend([
            command("New tab", "", Target::Command(Create::Tab, here.clone())),
            command("Split right", "", split(Direction::Right)),
            command("Split below", "", split(Direction::Below)),
            command("New workspace", "", Target::NewWorkspace),
            command("Settings", "", Target::Settings),
        ]);
        commands
    }

    /// Go to the highlighted result.
    pub(super) fn jump_go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.jump.as_ref().map_or(0, |jump| jump.index);
        let Some(target) = self
            .jump
            .as_ref()
            .and_then(|jump| jump.displayed.get(index))
            .map(|hit| hit.target.clone())
        else {
            return;
        };
        self.jump_to(target, window, cx);
    }

    fn jump_to(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if self.jump.is_none() {
            return;
        }
        self.jump = None;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        match target {
            Target::Tab { origin, tab } => {
                if self.select_navigation(&origin, &tab, None) {
                    self.focus_selected(window, cx);
                }
            }
            Target::Pane { origin, tab, pane } => {
                if self.select_navigation(&origin, &tab, Some(&pane)) {
                    self.focus_selected(window, cx);
                }
            }
            Target::Agent(target) => self.go_to_agent_target(&target, window, cx),
            Target::Command(action, target) => {
                let split = match action {
                    Create::Tab => None,
                    Create::Split(direction) => Some(direction),
                };
                self.begin_draft(split, target.as_ref(), window, cx);
            }
            Target::Connections(target) => {
                self.open_connections(Some(&target), None, false, window, cx);
            }
            // Access is the status row's quick view.
            Target::Access(target) => {
                if self.creation_is_current(&target) {
                    self.open_quick(super::quick::Quick::Access, window, cx);
                }
            }
            Target::NewWorkspace => self.begin_workspace(window, cx),
            Target::Settings => cx.defer(super::settings_window::show),
        }
        cx.notify();
    }

    /// The popover's contents.
    pub(super) fn jump_popover(&mut self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let jump = self.jump.as_ref()?;
        let (t, c) = (tokens(), colors());
        let field = jump.field.clone();
        let ticket = jump.ticket.clone();
        let scroll = jump.scroll.clone();
        let hits = self.jump_hits();
        // The results can shrink under the highlight: keep it on the last.
        let jump = self.jump.as_mut()?;
        jump.index = jump.index.min(hits.len().saturating_sub(1));
        let index = jump.index;
        jump.displayed = hits.clone();
        let mut list = div()
            .id("jump-results")
            .p(px(t.size.popover_padding))
            .flex()
            .flex_col()
            .max_h(px(t.size.window_min_height - t.size.titlebar * 2.0))
            .scrolls_y()
            .track_scroll(&scroll);
        let mut group = "";
        for (position, hit) in hits.iter().enumerate() {
            if hit.group != group {
                group = hit.group;
                list = list.child(ui::menu_heading(group));
            }
            let chosen = position == index;
            let target = hit.target.clone();
            let ticket = ticket.clone();
            list = list.child(
                ui::menu_item(
                    SharedString::from(format!("jump-{position}")),
                    // The keys' row; the one under the pointer has the wash too.
                    chosen.then(|| ui::icon("chevron-right", t.size.menu_icon, c.accent_text)),
                    hit.label.clone(),
                    None,
                )
                .when(chosen, |el| el.bg(ui::wash(true)))
                .when_some(hit.agent, |el, state| el.child(ui::agent_symbol(state)))
                .when(!hit.meta.is_empty(), |el| {
                    el.child(
                        ui::text(
                            div().flex_shrink_0().text_color(colors().muted),
                            &tokens().text.meta,
                        )
                        .child(hit.meta.clone()),
                    )
                })
                .on_click(cx.listener(move |browser, _, window, cx| {
                    if browser
                        .jump
                        .as_ref()
                        .is_some_and(|jump| std::rc::Rc::ptr_eq(&jump.ticket, &ticket))
                    {
                        browser.jump_to(target.clone(), window, cx);
                    }
                })),
            );
        }
        if hits.is_empty() {
            list = list.child(
                ui::text(
                    div()
                        .px(px(t.space.s10))
                        .h(px(t.size.row))
                        .flex()
                        .items_center()
                        .text_color(c.muted),
                    &t.text.body,
                )
                .child("Nothing matches"),
            );
        }
        let hint = |key: &'static str, word: &'static str| {
            div()
                .flex()
                .gap(px(tokens().space.s4))
                .child(div().text_color(colors().text_2).child(key))
                .child(word)
        };
        Some(
            ui::menu()
                .p(px(0.0))
                .min_w(px(t.size.popover_min_width * 2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s10))
                        .h(px(t.size.row + t.space.s10))
                        .px(px(t.space.s12))
                        .border_b(px(t.size.hairline))
                        .border_color(c.line)
                        .child(ui::icon("search", t.size.icon_large, c.muted))
                        .child(div().flex_1().min_w_0().child(field))
                        .child(
                            ui::text(div().text_color(c.muted), &t.text.meta)
                                .child("all workspaces"),
                        ),
                )
                .child(list)
                .child(
                    ui::text(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s16))
                            .h(px(t.size.row))
                            .px(px(t.space.s12))
                            .border_t(px(t.size.hairline))
                            .border_color(c.line)
                            .text_color(c.muted),
                        &t.text.meta,
                    )
                    .child(hint("↑↓", "move"))
                    .child(hint("↵", "go"))
                    .child(div().flex_1())
                    .child(hint("esc", "close")),
                ),
        )
    }
}

/// What an agent is found by: its machine if that is another one, as a folder,
/// so that its name counts first. Without a machine it is in one folder all the
/// same, or an agent elsewhere would come after every equally good one here.
fn agent_path(name: &str, machine: Option<&str>) -> String {
    let machine = machine.unwrap_or_default().replace('/', " ");
    format!("{machine}/{name}")
}
