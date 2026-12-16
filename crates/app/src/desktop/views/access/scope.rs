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
use agent_interface_roster::profiles::access::{Agent, Capability, ScopeKind};
use gpui::{AnyElement, Context, Div, SharedString, div, prelude::*, px};
use std::collections::BTreeSet;

impl Pane {
    /// The scope's kind and, for a team, its agents with the ways to add
    /// and remove them.
    pub(super) fn scope(&self, agent: &Agent, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let scope = &agent.access.target_scope;
        let writable = agent.access.writable() && scope.kind != ScopeKind::Unknown;
        let control: AnyElement = if writable {
            let segment = |kind: ScopeKind| {
                let name = agent.name.clone();
                let on = scope.kind == kind;
                ui::segment(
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
                "access-scope",
                ui::segments()
                    .child(segment(ScopeKind::None))
                    .child(segment(ScopeKind::Team))
                    .child(segment(ScopeKind::Profile)),
            )
            .into_any_element()
        } else {
            ui::tag(model::scope_label(scope.kind), Tone::Quiet).into_any_element()
        };
        let note = if scope.kind == ScopeKind::Unknown {
            "This version can't change this.".to_owned()
        } else {
            format!("It manages {}.", model::scope_note(scope.kind))
        };
        let mut card =
            super::fold_card().child(labelled(true, "Scope").child(control).child(end_meta(note)));
        if scope.kind == ScopeKind::Team {
            for member in &scope.agents {
                let key = format!("access-scope-agent-{member}");
                let (name, member_name) = (agent.name.clone(), member.clone());
                card = card.child(
                    line(false)
                        .pr(px(t.space.s12))
                        .child(ui::agent_mark(member, t.space.s20))
                        .child(ui::text(
                            ui::mono(member.clone()).text_color(c.text),
                            &t.text.status,
                        ))
                        .child(div().flex_1())
                        .when(writable, |el| {
                            el.child(
                                self.busy(
                                    &key,
                                    ui::icon_button(
                                        SharedString::from(format!("{key}-remove")),
                                        "x",
                                    )
                                    .on_click(cx.listener({
                                        let key = key.clone();
                                        move |pane, _, _, cx| {
                                            pane.send(
                                                key.clone(),
                                                Change::ScopeAgent(
                                                    name.clone(),
                                                    member_name.clone(),
                                                    false,
                                                ),
                                                cx,
                                            );
                                        }
                                    })),
                                ),
                            )
                        }),
                );
            }
            if writable {
                card = card.child(self.scope_add(agent, model, cx));
            }
        }
        card
    }

    /// The line that adds an agent of the profile to the team.
    fn scope_add(&self, agent: &Agent, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let members = &agent.access.target_scope.agents;
        let choices: Vec<String> = model
            .overview
            .agents
            .iter()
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
        let name = agent.name.clone();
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
                            ui::menu_item(
                                SharedString::from(format!("access-scope-add-{choice}")),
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
                                        Change::ScopeAgent(name.clone(), choice.clone(), true),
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

    /// The eleven capabilities, each with what it lets this agent do, then
    /// any key this version does not know, read-only. A capability is
    /// switched only once its sentence has been read.
    pub(super) fn capabilities(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let access = &agent.access;
        let mut card = super::fold_card();
        for (at, capability) in Capability::ALL.into_iter().enumerate() {
            let key = capability.key();
            let on = access.capabilities.get(key).copied();
            let sentence = access.consequences.get(key).cloned();
            let control: AnyElement = match (on, &sentence) {
                (Some(on), Some(_)) if access.writable() => {
                    let (name, id) = (agent.name.clone(), format!("access-capability-{key}"));
                    let busy = id.clone();
                    self.busy(
                        &busy,
                        ui::switch(SharedString::from(id.clone()), on).on_click(cx.listener(
                            move |pane, _, _, cx| {
                                pane.send(
                                    id.clone(),
                                    Change::Capability(name.clone(), capability, !on),
                                    cx,
                                );
                            },
                        )),
                    )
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
