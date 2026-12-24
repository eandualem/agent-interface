//! What the swarms an agent starts from now on begin with, and what the running
//! ones have where Core has it count for them (`swarm_lines`). The setting is on
//! the agent that starts them, never on a swarm or its members, which are gone
//! with their work. Core replaces all of it at once, so each control sends the
//! whole setting it is drawn from, with its one part changed.
use super::{
    Change, OUTSIDE_ROOT, Pane, Shown, WITH_EXTERNAL,
    adding::Slot,
    agents::{Fold, Said, Summary, no_remove, offers_add, target, unknown_access},
    fold_card, line, model, refused_words,
};
use crate::desktop::{
    command_requests::core_text,
    components::{self as ui, Button, Tone},
    design::{colors, tokens},
    views::selection,
};
use agent_interface_roster::profiles::access::{
    Access, Agent, AgentAccess, Entry, Grant, Refusal, RepositoryAccess, SwarmAccess, SwarmGrant,
};
use gpui::{App, ClickEvent, Context, Div, SharedString, Window, div, prelude::*, px};

/// What every control of the row begins its key with.
const KEY: &str = "access-swarm-";
const SWITCH: &str = "access-swarm-development";
const CLEAR: &str = "access-swarm-clear";

/// Whether this version can read all that `grant` gives a swarm.
fn known(grant: &Grant) -> bool {
    matches!(
        grant,
        Grant::Folder {
            entry: Entry::Folder | Entry::File,
            access: Access::Read,
            ..
        } | Grant::Repository {
            access: RepositoryAccess::Read | RepositoryAccess::ReadIssues,
            ..
        }
    )
}

/// What the closed row says is set.
pub(super) fn summary(access: &AgentAccess) -> Said {
    let Some(setting) = &access.swarm_access else {
        return Said::new("Not known", Summary::Quiet);
    };
    let (mut folders, mut repositories, mut unknown) = (0, 0, 0);
    for grant in &setting.grants {
        *match grant.grant() {
            grant if !known(grant) => &mut unknown,
            Grant::Folder { .. } => &mut folders,
            _ => &mut repositories,
        } += 1;
    }
    let counted = |count: usize, one: &str, more: &str| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        count => Some(format!("{count} {more}")),
    };
    let parts: Vec<String> = [
        setting
            .development_access
            .then(|| "Development Access".to_owned()),
        counted(folders, "folder", "folders"),
        counted(repositories, "repository", "repositories"),
        counted(unknown, "unknown grant", "unknown grants"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if parts.is_empty() {
        Said::new("Nothing", Summary::Quiet)
    } else {
        Said::new(parts.join(", "), Summary::Plain)
    }
}

/// Why Core refused `sent` as an agent's Swarm access, in its own
/// words: only they name the grant it refuses the whole setting for. One of
/// them names a field of the request, so a folder outside the Dedicated
/// Workspace Root is said in the pane's words. `typed` is the folder just
/// typed, in the form that can grant such a one.
pub(super) fn refusal(refused: &Refusal, sent: &SwarmAccess, typed: Option<&str>) -> String {
    if refused.code != OUTSIDE_ROOT {
        return core_text(&refused.message);
    }
    // Core checks the saved folders again too, so it may mean one of them. It
    // quotes the folder first, and then the root, which may be a saved folder.
    let quoted = refused
        .message
        .split_once('\'')
        .map_or("", |(_, rest)| rest);
    let named = sent.grants.iter().find_map(|grant| match grant.grant() {
        Grant::Folder { path, .. } => quoted
            .strip_prefix(path.as_str())
            .is_some_and(|rest| rest.starts_with('\''))
            .then_some(path.as_str()),
        _ => None,
    });
    let mut words = match named {
        Some(path) => core_text(&format!(
            "{path} is not inside the profile's Dedicated Workspace Root."
        )),
        None => refused_words(refused.clone()),
    };
    if typed.is_some_and(|typed| named.is_none_or(|path| path == typed)) {
        words.push_str(WITH_EXTERNAL);
    }
    words
}

/// What stands at a line's end: at its right, and below, still at the right,
/// where there is too little room beside the rest.
pub(super) fn at_end() -> Div {
    let t = tokens();
    div()
        .ml_auto()
        .max_w_full()
        .flex()
        .flex_wrap()
        .justify_end()
        .items_center()
        .gap_x(px(t.space.s10))
        .gap_y(px(t.space.s6))
}

impl Pane {
    /// Whether `agent` shows its Swarm access: from a Core that
    /// keeps the setting, and not for a member of a swarm.
    pub(super) fn swarm_access_shown(&self, agent: &Agent) -> bool {
        self.connection.swarm_access_listed() && !agent.is_swarm_agent()
    }

    /// Say why Core did not make a change to `agent`'s Swarm access:
    /// in its row, or as a notice when that is no longer drawn.
    pub(super) fn swarm_refused(&mut self, agent: &str, message: String) {
        let drawn = self.shown == Shown::Agents
            && self.bulk.is_none()
            && self.selected.as_deref() == Some(agent);
        self.swarm_error = drawn.then(|| (agent.to_owned(), message.clone()));
        self.refused_in(Fold::Swarms, drawn, message);
    }

    /// Drop the refusals in `agent`'s two swarm forms and keep what is typed
    /// there. Such a refusal may be of a saved folder, not the typed one, and
    /// the change being sent may take that folder away.
    pub(super) fn forget_swarm_refusals(&mut self, agent: &str) {
        for ((of, slot), draft) in &mut self.add_drafts {
            if of == agent && slot.for_swarms() {
                draft.error = None;
            }
        }
        let open = self.adding.is_some_and(|open| open.slot().for_swarms());
        if open && self.selected.as_deref() == Some(agent) {
            self.add_error = None;
        }
    }

    pub(super) fn swarm_access(&self, agent: &Agent, reading: bool, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let refused = self
            .swarm_error
            .as_ref()
            .filter(|(of, _)| *of == agent.name);
        let refused = refused.map(|(_, message)| {
            super::inline_error(selection::text(self, message, cx))
                .px(px(t.space.s12))
                .py(px(t.space.s8))
        });
        let Some(setting) = agent.access.swarm_access.as_deref() else {
            return fold_card()
                .child(super::fold_note(if reading {
                    "Reading…"
                } else {
                    "What its swarms start with is unknown. Reopen this row to check again."
                }))
                .children(refused)
                .children(self.running_swarms(agent, cx));
        };
        let name = &agent.name;
        let writable = agent.access.writable();
        let on = setting.development_access;
        let switch = ui::switch(SWITCH, on).debug_selector(|| SWITCH.to_owned());
        let whom = if self.follows_swarms(agent) {
            format!(
                "For each member of {name}'s swarms, running and new, even if {name} runs \
                 unsandboxed. The agent itself gets nothing by it. A change reaches a running \
                 member by its next pause, unless its swarm's line below says otherwise."
            )
        } else {
            format!(
                "For each member of the swarms {name} starts from now on, even if {name} runs \
                 unsandboxed. The agent itself gets nothing by it, and swarms already running \
                 keep what they have."
            )
        };
        let mut card = fold_card()
            .child(
                ui::text(div().text_color(c.muted), &t.text.meta)
                    .px(px(t.space.s12))
                    .pb(px(t.space.s8))
                    .child(selection::text(self, &whom, cx)),
            )
            .child(
                line(false)
                    .pr(px(t.space.s12))
                    .child(div().text_color(c.text).child("Development Access"))
                    .child(at_end().child(if writable {
                        let to = setting.clone().with_development_access(!on);
                        self.busy(switch.on_click(set(SWITCH.to_owned(), name, to, cx)))
                    } else {
                        switch.opacity(c.pane_dim).cursor_default()
                    })),
            );
        for (index, grant) in setting.grants.iter().enumerate() {
            card = card.child(self.swarm_grant(agent, setting, index, grant, cx));
        }
        card = card
            .children(
                writable
                    .then(|| self.remove_all(name, setting, cx))
                    .flatten(),
            )
            .children(refused);
        for slot in [Slot::SwarmFolder, Slot::SwarmRepository] {
            if offers_add(agent, slot) {
                card = card.child(self.add_line(false, slot, cx));
            }
        }
        card.children(self.running_swarms(agent, cx))
            .children(self.swarm_check(agent, cx))
    }

    /// The line that takes every grant away at once. Core checks them all on
    /// each change and refuses the whole for one, so with two it refuses, or
    /// with one that has no control here, removing one alone may not do.
    fn remove_all(
        &self,
        agent: &str,
        setting: &SwarmAccess,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let grants = &setting.grants;
        let unknown = grants.iter().filter(|grant| !known(grant.grant())).count();
        if grants.len() < 2 && unknown == 0 {
            return None;
        }
        let too = match unknown {
            0 => None,
            1 => Some("Also removes the grant this version can't read.".to_owned()),
            count => Some(format!(
                "Also removes the {count} grants this version can't read."
            )),
        };
        let to = setting.clone().without_grants();
        let end = at_end()
            .children(too.map(|too| {
                ui::text(div().text_color(c.muted), &t.text.meta)
                    .min_w_0()
                    .whitespace_normal()
                    .child(selection::text(self, &too, cx))
            }))
            .child(
                self.busy(
                    ui::button_if(
                        self.sending.is_none(),
                        CLEAR,
                        "Remove all",
                        Button::Secondary,
                    )
                    .h(px(t.size.icon_button))
                    .debug_selector(|| CLEAR.to_owned())
                    .on_click(set(CLEAR.to_owned(), agent, to, cx)),
                ),
            );
        Some(line(false).child(end))
    }

    /// The grant at `index` of `setting`. One this version can't read has no
    /// control and stays as it is.
    fn swarm_grant(
        &self,
        agent: &Agent,
        setting: &SwarmAccess,
        index: usize,
        grant: &SwarmGrant,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = format!("{KEY}{index}");
        let writable = agent.access.writable();
        let known = known(grant.grant());
        let (row, level) = match grant.grant() {
            Grant::Folder {
                entry,
                machine,
                machine_name,
                path,
                external_read_only,
                ..
            } => {
                let icon = match entry {
                    Entry::Folder => "folder",
                    Entry::File => "file-text",
                    Entry::Unknown => "circle-help",
                };
                let machine = model::machine_label(
                    machine.as_deref(),
                    machine_name.as_deref(),
                    agent.machine.as_ref(),
                );
                let level = known.then(|| {
                    let label = if *external_read_only {
                        "External, read-only"
                    } else {
                        "Read-only"
                    };
                    ui::tag(label, Tone::Quiet)
                });
                let row = line(false)
                    .child(target(icon, &key, selection::text(self, path, cx)))
                    .children(machine.map(ui::machine_chip));
                (row, level)
            }
            Grant::Repository { repo, access } => {
                let segment = |choice: RepositoryAccess, label: &'static str| {
                    let id = format!("{key}-{label}");
                    let sets = writable && *access != choice;
                    let segment = ui::segment_if(
                        sets && self.sending.is_none(),
                        SharedString::from(id.clone()),
                        label,
                        *access == choice,
                    )
                    .debug_selector(move || id);
                    if sets {
                        let to = setting.clone().with_repository_access(index, choice);
                        segment.on_click(set(key.clone(), &agent.name, to, cx))
                    } else {
                        segment
                    }
                };
                let level = known.then(|| {
                    self.busy(
                        ui::segments()
                            .child(segment(RepositoryAccess::Read, "Read"))
                            .child(segment(RepositoryAccess::ReadIssues, "Read + issues")),
                    )
                });
                let name = selection::text(self, repo, cx);
                (line(false).child(target("git-branch", &key, name)), level)
            }
            _ => {
                let (t, c) = (tokens(), colors());
                let words = selection::text(self, "A grant this version can't read", cx);
                return line(false)
                    .child(ui::icon("circle-help", t.size.icon, c.muted))
                    .child(
                        div()
                            .min_w_0()
                            .max_w_full()
                            .whitespace_normal()
                            .text_color(c.text)
                            .child(words),
                    );
            }
        };
        let Some(level) = level else {
            let unknown = unknown_access().max_w_full().flex_wrap();
            return row.child(at_end().child(unknown).child(no_remove()));
        };
        let end = at_end().child(level);
        if !writable {
            return row.child(end.child(no_remove()));
        }
        let id = format!("{key}-remove");
        let to = setting.clone().without_grant(index);
        row.child(
            end.child(
                self.busy(
                    ui::icon_button_if(self.sending.is_none(), SharedString::from(id.clone()), "x")
                        .debug_selector(move || id)
                        .on_click(set(key, &agent.name, to, cx)),
                ),
            ),
        )
    }
}

/// A click on the control `key` makes `to` the Swarm access of `agent`.
pub(super) fn set(
    key: String,
    agent: &str,
    to: SwarmAccess,
    cx: &Context<Pane>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let change = Change::SwarmAccess(agent.to_owned(), to);
    cx.listener(move |pane, _, _, cx| pane.send(key.clone(), change.clone(), cx))
}
