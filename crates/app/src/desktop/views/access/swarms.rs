//! What the swarms an agent starts from now on begin with. The setting is on
//! the agent that starts them, never on a swarm or its members, which are gone
//! with their work. Core replaces all of it at once, so each control sends the
//! whole setting it is drawn from, with its one part changed.
use super::{
    Change, Pane,
    adding::Slot,
    agents::{Said, Summary, no_remove, offers_add, target, unknown_access},
    fold_card, line, model,
};
use crate::desktop::{
    components::{self as ui, Tone},
    design::{colors, tokens},
    views::selection,
};
use agent_interface_roster::profiles::access::{
    Access, Agent, AgentAccess, Entry, Grant, RepositoryAccess, SwarmAccess, SwarmGrant,
};
use gpui::{App, ClickEvent, Context, Div, SharedString, Window, div, prelude::*, px};

pub(super) const SWITCH: &str = "access-swarms-development";

/// What the closed row says they begin with.
pub(super) fn summary(access: &AgentAccess) -> Said {
    let Some(setting) = &access.swarm_access else {
        return Said::new("Not known", Summary::Quiet);
    };
    let (mut folders, mut repositories, mut unknown) = (0, 0, 0);
    for grant in &setting.grants {
        *match grant.grant() {
            Grant::Folder { .. } => &mut folders,
            Grant::Repository { .. } => &mut repositories,
            _ => &mut unknown,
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
            .then(|| "Development tools".to_owned()),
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

impl Pane {
    /// Whether `agent` shows what its swarms begin with: from a Core that
    /// keeps the setting, and not for a member of a swarm.
    pub(super) fn swarm_access_shown(&self, agent: &Agent) -> bool {
        self.connection.swarm_access_listed() && !agent.is_swarm_agent()
    }

    pub(super) fn swarm_access(&self, agent: &Agent, reading: bool, cx: &mut Context<Self>) -> Div {
        let Some(setting) = agent.access.swarm_access.as_deref() else {
            return fold_card().child(super::fold_note(if reading {
                "Reading…"
            } else {
                "What its swarms start with is unknown. Reopen this row to check again."
            }));
        };
        let (t, c) = (tokens(), colors());
        let name = &agent.name;
        let writable = agent.access.writable();
        let on = setting.development_access;
        let switch = ui::switch(SWITCH, on).debug_selector(|| SWITCH.to_owned());
        let mut card = fold_card()
            .child(
                ui::text(div().text_color(c.muted), &t.text.meta)
                    .px(px(t.space.s12))
                    .pb(px(t.space.s8))
                    .child(selection::text(
                        self,
                        &format!(
                            "Each member of a swarm {name} starts from now on begins with this. \
                             {name} itself gets nothing by it, and swarms already running keep \
                             what they have."
                        ),
                        cx,
                    )),
            )
            .child(
                line(false)
                    .pr(px(t.space.s12))
                    .child(div().text_color(c.text).child("Development tools"))
                    .child(div().flex_1())
                    .child(if writable {
                        let to = setting.clone().with_development_access(!on);
                        self.busy(switch.on_click(set(SWITCH.to_owned(), name, to, cx)))
                    } else {
                        switch.opacity(c.pane_dim).cursor_default()
                    }),
            );
        for (index, grant) in setting.grants.iter().enumerate() {
            card = card.child(self.swarm_grant(agent, setting, index, grant, cx));
        }
        for slot in [Slot::SwarmFolder, Slot::SwarmRepository] {
            if offers_add(agent, slot) {
                card = card.child(self.add_line(false, slot, cx));
            }
        }
        card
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
        let key = format!("access-swarms-{index}");
        let writable = agent.access.writable();
        let (row, level) = match grant.grant() {
            Grant::Folder {
                entry,
                machine,
                machine_name,
                path,
                access,
                external_read_only,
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
                let known = *entry != Entry::Unknown && *access == Access::Read;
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
                let known = matches!(access, RepositoryAccess::Read | RepositoryAccess::ReadIssues);
                let segment = |choice: RepositoryAccess, label: &'static str| {
                    let id = format!("{key}-{label}");
                    let segment =
                        ui::segment(SharedString::from(id.clone()), label, *access == choice)
                            .debug_selector(move || id);
                    if writable && *access != choice {
                        let to = setting.clone().with_repository_access(index, choice);
                        segment.on_click(set(key.clone(), &agent.name, to, cx))
                    } else {
                        segment.cursor_default()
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
                let words = selection::text(self, "A grant this version can't read", cx);
                (line(false).child(target("circle-help", &key, words)), None)
            }
        };
        let row = row.child(div().flex_1());
        let Some(level) = level else {
            return row.child(unknown_access()).child(no_remove());
        };
        let row = row.child(level);
        if !writable {
            return row.child(no_remove());
        }
        let id = format!("{key}-remove");
        let to = setting.clone().without_grant(index);
        row.child(
            self.busy(
                ui::icon_button(SharedString::from(id.clone()), "x")
                    .debug_selector(move || id)
                    .on_click(set(key, &agent.name, to, cx)),
            ),
        )
    }
}

/// A click on the control `key` makes `to` what `agent`'s swarms begin with.
fn set(
    key: String,
    agent: &str,
    to: SwarmAccess,
    cx: &Context<Pane>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let change = Change::SwarmAccess(agent.to_owned(), to);
    cx.listener(move |pane, _, _, cx| pane.send(key.clone(), change.clone(), cx))
}
