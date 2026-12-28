//! The chosen agent's management scope and capabilities: which agents it
//! may manage, and what it may do for them, each capability with the
//! sentence Core gives for it on this agent's record.
use super::{
    Change, Menu, Pane,
    agents::{end_meta, labelled, meta},
    line, model, section,
};
use crate::desktop::{
    components::{self as ui, Tone},
    design::{colors, tokens},
};
use agent_interface_roster::profiles::access::{Agent, Capability, ScopeKind, TargetScope};
use gpui::{AnyElement, Context, Div, SharedString, div, prelude::*, px};
use std::collections::BTreeSet;

/// Who a line of a team is about, and how they are in it.
#[derive(Debug, PartialEq)]
pub(super) enum Member<'a> {
    /// Added by hand, and taken out here again.
    Added(&'a str),
    /// In because it stands below the agent, so its place takes it out.
    Placed(&'a str),
    /// A swarm below the agent, with how many of the swarm's agents are in the
    /// team. They are in by their place, and gone with their work.
    Swarm(&'a str, usize),
}

/// The lines of a team: those to take out here first, then who is in by its
/// place, then each swarm in one line.
pub(super) fn team<'a>(scope: &'a TargetScope, model: &'a model::Model) -> Vec<Member<'a>> {
    let placed: BTreeSet<&String> = scope.placed.iter().collect();
    let (mut added, mut standing) = (Vec::new(), Vec::new());
    let mut swarms: Vec<(&str, usize)> = Vec::new();
    for name in &scope.agents {
        if !placed.contains(name) {
            added.push(Member::Added(name));
            continue;
        }
        let Some(swarm) = model.agent(name).and_then(Agent::swarm) else {
            standing.push(Member::Placed(name));
            continue;
        };
        match swarms.iter_mut().find(|(known, _)| *known == swarm) {
            Some((_, agents)) => *agents += 1,
            None => swarms.push((swarm, 1)),
        }
    }
    let swarms = swarms.into_iter().map(|(name, n)| Member::Swarm(name, n));
    added.into_iter().chain(standing).chain(swarms).collect()
}

/// Said below a team that somebody is in by its place.
const BY_PLACE: &str = "Agents that stand below it are in its team by their place. To take one \
                        out, change whom it answers to, under Role. A swarm's agents leave when \
                        the swarm ends.";

/// A line of a team, begun with `mark` and the name, which leaves what is said
/// at the line's end the room that needs.
fn named(mark: Div, name: &str) -> Div {
    let (t, c) = (tokens(), colors());
    line(false).pr(px(t.space.s12)).child(mark).child(ui::text(
        ui::mono(name.to_owned())
            .flex_auto()
            .min_w_0()
            .text_color(c.text),
        &t.text.status,
    ))
}

impl Pane {
    /// The scope's kind and, for a team, its agents: those added by hand with
    /// the way to take them out, and those in by their place without one.
    pub(super) fn scope(&self, agent: &Agent, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let scope = &agent.access.target_scope;
        let writable = agent.access.writable() && scope.kind != ScopeKind::Unknown;
        let control: AnyElement = if writable {
            let segment = |kind: ScopeKind| {
                let name = super::Chosen::from(agent);
                let on = scope.kind == kind;
                ui::segment_if(
                    self.sending.is_none(),
                    SharedString::from(format!("access-scope-{}", model::scope_label(kind))),
                    model::scope_label(kind),
                    on,
                )
                .on_click(cx.listener(move |pane, _, _, cx| {
                    if !on {
                        pane.send("access-scope".into(), Change::Scope(name.clone(), kind), cx);
                    }
                }))
            };
            self.busy(
                ui::segments()
                    .child(segment(ScopeKind::None))
                    .child(segment(ScopeKind::Team))
                    .child(segment(ScopeKind::Profile))
                    .debug_selector(|| "access-scope".into()),
            )
            .into_any_element()
        } else {
            ui::tag(model::scope_label(scope.kind), Tone::Quiet).into_any_element()
        };
        // Short enough to stand whole beside the choice, also in a small window.
        let note = match scope.kind {
            ScopeKind::None => "no other agent",
            ScopeKind::Team => "those below",
            ScopeKind::Profile => "every agent",
            ScopeKind::Unknown => "This version can't change this.",
        };
        let mut card = super::fold_card().child(
            labelled(true, "Scope")
                .child(control)
                .child(end_meta(note.into())),
        );
        if scope.kind == ScopeKind::Team {
            let members = team(scope, model);
            for member in &members {
                card = card.child(match *member {
                    Member::Added(name) => self.added(agent, name, writable, cx),
                    Member::Placed(name) => named(ui::agent_mark(name, t.space.s20), name)
                        .debug_selector(|| format!("access-scope-placed-{name}"))
                        .child(end_meta("by its place".into()).flex_initial()),
                    Member::Swarm(name, agents) => named(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .justify_center()
                            .w(px(t.space.s20))
                            .child(ui::icon("users", t.size.icon, c.muted)),
                        name,
                    )
                    .debug_selector(|| format!("access-scope-swarm-{name}"))
                    .child(
                        end_meta(match agents {
                            1 => "swarm, 1 agent by its place".into(),
                            _ => format!("swarm, {agents} agents by their place"),
                        })
                        .flex_initial(),
                    ),
                });
            }
            if writable {
                card = card.child(self.scope_add(agent, model, cx));
            }
            if members
                .iter()
                .any(|member| !matches!(member, Member::Added(_)))
            {
                card = card.child(super::fold_note(BY_PLACE));
            }
        }
        card
    }

    /// The line of an agent added by hand, with the way to take it out.
    fn added(&self, agent: &Agent, member: &str, writable: bool, cx: &mut Context<Self>) -> Div {
        let key = format!("access-scope-agent-{member}");
        let line = named(ui::agent_mark(member, tokens().space.s20), member);
        if !writable {
            return line;
        }
        let (name, member) = (super::Chosen::from(agent), self.chosen(member));
        let id = format!("{key}-remove");
        let remove = super::choice_id("access-scope-remove", &member);
        line.child(
            self.busy(
                ui::icon_button_if(self.sending.is_none(), remove, "x")
                    .debug_selector(move || id)
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        pane.send(
                            key.clone(),
                            Change::ScopeAgent(name.clone(), member.clone(), false),
                            cx,
                        );
                    })),
            ),
        )
    }

    /// The line that adds an agent of the profile to the team.
    fn scope_add(&self, agent: &Agent, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let members = &agent.access.target_scope.agents;
        let choices: Vec<String> = model
            .listed()
            .map(|other| other.name.clone())
            .filter(|other| *other != agent.name && !members.contains(other))
            .collect();
        let button = ui::text(
            div()
                .id("access-scope-add")
                .flex()
                .items_center()
                .gap(px(t.space.s10))
                .h(px(t.size.group_row))
                .pl(px(t.space.s12))
                .text_color(c.muted),
            &t.text.row,
        )
        .child(ui::icon("plus", t.size.icon, c.muted))
        .child("Add an agent");
        let name = super::Chosen::from(agent);
        div()
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .child(self.with_menu(
                Menu::ScopeAgent,
                button,
                !choices.is_empty(),
                |cx| {
                    choices
                        .into_iter()
                        .map(|choice| {
                            let name = name.clone();
                            let target = self.chosen(&choice);
                            ui::menu_item(
                                super::choice_id("access-scope-add", &target),
                                None,
                                choice.clone(),
                                None,
                            )
                            .font_family(t.font.mono.clone())
                            .on_click(cx.listener(
                                move |pane, _, _, cx| {
                                    pane.menu = None;
                                    pane.send(
                                        format!("access-scope-agent-{choice}"),
                                        Change::ScopeAgent(name.clone(), target.clone(), true),
                                        cx,
                                    );
                                },
                            ))
                        })
                        .collect()
                },
                cx,
            ))
    }

    /// The ten capabilities, each with what it lets this agent do, then
    /// any key this version does not know, read-only. A capability is
    /// switched only once its sentence has been read.
    pub(super) fn capabilities(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let access = &agent.access;
        let mut card = super::fold_card();
        for (at, capability) in Capability::ALL.into_iter().enumerate() {
            let key = capability.key();
            let on = access.capabilities.get(key).copied();
            let sentence = access.consequences.get(key).cloned();
            let control: AnyElement =
                match (on, &sentence) {
                    (Some(on), Some(_)) if access.writable() => {
                        let (name, id) = (
                            super::Chosen::from(agent),
                            format!("access-capability-{key}"),
                        );
                        self.busy(ui::switch(SharedString::from(id.clone()), on).on_click(
                            cx.listener(move |pane, _, _, cx| {
                                pane.send(
                                    id.clone(),
                                    Change::Capability(name.clone(), capability, !on),
                                    cx,
                                );
                            }),
                        ))
                        .into_any_element()
                    }
                    (Some(_), None) if access.writable() => {
                        meta("Waiting for a fresh read.".into()).into_any_element()
                    }
                    (on, _) => on_off(on).into_any_element(),
                };
            card = card.child(capability_row(
                self,
                cx,
                at == 0,
                model::capability_label(capability).to_owned(),
                sentence,
                control,
            ));
        }
        let unknown: BTreeSet<&String> = access
            .capabilities
            .keys()
            .chain(access.consequences.keys())
            .filter(|key| model::capability(key).is_none())
            .collect();
        for key in unknown {
            card = card.child(capability_row(
                self,
                cx,
                false,
                key.clone(),
                access.consequences.get(key).cloned(),
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens().space.s8))
                    .child(on_off(access.capabilities.get(key).copied()))
                    .child(meta("This version can't change this.".into()))
                    .into_any_element(),
            ));
        }
        section(
            "CAPABILITIES",
            Some("what it may do for the agents in its scope".into()),
            card,
        )
    }
}

/// A capability's line: its name and control, with its sentence below.
fn capability_row(
    pane: &Pane,
    cx: &Context<Pane>,
    first: bool,
    label: String,
    sentence: Option<String>,
    control: AnyElement,
) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_col()
        .when(!first, |el| {
            el.border_t(px(t.size.hairline)).border_color(c.line)
        })
        .child(
            line(true)
                .pr(px(t.space.s12))
                .child(div().text_color(c.text).child(label))
                .child(div().flex_1())
                .child(control),
        )
        .children(sentence.map(|sentence| {
            ui::text(div().text_color(c.muted), &t.text.meta)
                .child(super::super::selection::text(pane, &sentence, cx))
                .pl(px(t.space.s12))
                .pr(px(t.space.s12))
                .pb(px(t.space.s8))
        }))
}

/// A capability's value where it can't be switched.
fn on_off(on: Option<bool>) -> Div {
    ui::tag(
        match on {
            Some(true) => "On",
            Some(false) => "Off",
            None => "Unknown",
        },
        Tone::Quiet,
    )
}
