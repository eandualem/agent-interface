//! Policies: the policy library, team-wide. Every policy under each scope
//! it is given to: every agent, a role, the agents of a swarm, a tag; the
//! amendments for one runtime or one model; the policies given to no one;
//! and last the base brief they are placed in. Policies never name an
//! agent. Choosing one reads it in this pane.
//!
//! The policy reader here is shared with an agent's Policies section.

use agent_interface_roster::views::{Layer, PolicyLibrary, Scope, Source, SourceKind};
use gpui::{AnyElement, Context, Div, SharedString, div, prelude::*, px};

use super::{Target, ViewPane, markdown, mono, reader, selection};
use crate::desktop::{
    components::{self as ui, Tone},
    design::{colors, tokens},
};

/// A policy's title: its first heading, else its name.
pub(super) fn title(source: &Source) -> String {
    source
        .text
        .as_deref()
        .and_then(|text| {
            markdown::document(text)
                .iter()
                .find_map(|block| match block {
                    markdown::Block::Heading(_, heading) => Some(heading.text.clone()),
                    _ => None,
                })
        })
        .unwrap_or_else(|| source.name.to_string())
}

/// One scope as a pill: everyone on the neutral fill, a tag in the accent
/// tint, a role or a swarm in outline.
fn pill(scope: &Scope) -> Div {
    ui::tag(
        scope.label(),
        match scope {
            Scope::All | Scope::Persistent => Tone::Plain,
            Scope::Tag(_) => Tone::Tag,
            _ => Tone::Quiet,
        },
    )
}

/// Who a source reaches, as the pills on its row: `every agent`,
/// `role main`, `tag X`; for an amendment, its runtime or model.
pub(super) fn scope(source: &Source) -> Div {
    let pills = div().flex().gap(px(tokens().space.s4));
    match source.kind {
        SourceKind::Base => pills.child(ui::tag("every agent", Tone::Plain)),
        SourceKind::Setup => pills.child(ui::tag("a new profile's first agent", Tone::Quiet)),
        // An amendment's runtime or model, and a kind this version does not
        // know, say their scope words as the service wrote them.
        SourceKind::Amendment | SourceKind::Unknown => pills.children(
            source
                .scope
                .split(", ")
                .filter(|part| !part.is_empty())
                .map(|part| ui::tag(part.replacen(':', " ", 1), Tone::Quiet)),
        ),
        SourceKind::Policy => {
            let scopes = Scope::all_of(source);
            if scopes.is_empty() {
                pills.child(ui::tag("no one", Tone::Quiet))
            } else {
                pills.children(scopes.iter().map(pill))
            }
        }
    }
}

pub(super) fn targets(library: &PolicyLibrary) -> Vec<Target> {
    library
        .all()
        .into_iter()
        .map(|source| Target::Policy(source.path.to_string()))
        .collect()
}

pub(super) fn body(
    pane: &ViewPane,
    library: &PolicyLibrary,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let header = super::header("align-left", "Policies", cx).child("who is given what");
    if let Some(open) = &pane.open
        && let Target::Policy(path) = &open.target
    {
        let all = library.all();
        // The briefs open from this list and are not policies: the place
        // counts the policies and amendments alone, and the briefs come
        // last.
        let policies = all
            .iter()
            .filter(|source| !matches!(source.kind, SourceKind::Base | SourceKind::Setup))
            .count();
        let at = all.iter().position(|source| source.path.as_ref() == path);
        let listed = open
            .bound
            .as_ref()
            .and_then(super::bound_snapshot::Open::policy)
            .or_else(|| at.map(|at| all[at]));
        if let Some(source) = listed {
            let sources = [source];
            let mut displayed = page(&sources, 0, "Policies".into(), false);
            displayed.at = at.filter(|at| *at < policies);
            displayed.count = policies;
            if open.bound.is_some() {
                displayed.text = super::skills::text(open);
            }
            return reader::render(pane, header, displayed, cx);
        }
    }
    index(pane, library, header, cx)
}

/// What a scope's label says after its pill, where the section's note has
/// not already said it.
fn reach(scope: &Scope, library: &PolicyLibrary) -> String {
    match scope {
        Scope::All => "swarm agents included".into(),
        Scope::Persistent => "every agent that is not in a swarm".into(),
        Scope::Swarm => "its coordinator included".into(),
        Scope::SwarmMember => "every agent of a swarm but its coordinator".into(),
        Scope::SwarmRole(role) if role == "worker" => "and any swarm role no policy names".into(),
        Scope::Role(_) | Scope::SwarmRole(_) => String::new(),
        Scope::Tag(tag) => {
            let carried = library.carriers.get(tag).copied().unwrap_or(0);
            format!("{carried} agent{}", if carried == 1 { "" } else { "s" })
        }
    }
}

fn index(
    pane: &ViewPane,
    library: &PolicyLibrary,
    header: Div,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let candidates: std::sync::Arc<[String]> = library.members.clone().into();
    let mut number = 0;
    // A row says what else gives its policy, or an amendment's runtime or
    // model, and whether the text is Backbone's own.
    let mut card = |sources: &[Source], within: Option<&Scope>, cx: &mut Context<ViewPane>| {
        let mut card = ui::group_card();
        for (at, source) in sources.iter().enumerate() {
            number += 1;
            let others: Vec<Scope> = Scope::all_of(source)
                .into_iter()
                .filter(|scope| source.kind == SourceKind::Policy && Some(scope) != within)
                .collect();
            let facts = div()
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .when(source.kind == SourceKind::Amendment, |facts| {
                    facts.child("for").child(scope(source))
                })
                .when(source.built_in, |facts| {
                    facts.child(div().text_color(c.faint).child("built in"))
                })
                // A brief of no words of its own says so before it is
                // opened, so it is not taken for an empty library.
                .when(bare(source), |facts| {
                    facts.child(
                        div()
                            .text_color(c.faint)
                            .child("no words of its own: only where the policies go"),
                    )
                })
                .when(!others.is_empty(), |facts| {
                    facts.child("also").children(others.iter().map(pill))
                });
            let source = source.clone();
            let candidates = candidates.clone();
            card = card.child(
                ui::group_row(
                    SharedString::from(format!("policy-{number}")),
                    at == 0,
                    None,
                    source.name.to_string(),
                    facts,
                )
                .on_click(cx.listener(move |pane, _, _, cx| {
                    pane.open_policy(source.clone(), candidates.clone(), cx)
                })),
            );
        }
        card
    };
    // Titles and notes can be selected; a row is a button, so its words
    // cannot be yet.
    let said = |words: &str, cx: &mut Context<ViewPane>| selection::text(pane, words, cx);
    let title = |title: &str, note: &str, cx: &mut Context<ViewPane>| {
        let title = said(title, cx);
        ui::group_heading(title, Some(said(note, cx)))
    };
    // The policies lead; the base brief they are placed in comes last.
    let mut column = div();
    let mut layer = None;
    for group in &library.groups {
        // The two swarm layers read as one section.
        let section = match group.scope.layer() {
            Layer::SwarmRole => Layer::Swarm,
            other => other,
        };
        if layer != Some(section) {
            layer = Some(section);
            column = column.child(match section {
                Layer::Global => title(
                    "Every agent",
                    "Given to all agents, or to all outside a swarm. First in a brief.",
                    cx,
                ),
                Layer::Role => title(
                    "By role",
                    "For agents outside a swarm, by their place in the team. After those \
                     for every agent.",
                    cx,
                ),
                Layer::Swarm | Layer::SwarmRole => title(
                    "Swarm agents",
                    "For the agents of a swarm: all of them, all but its coordinator, or \
                     one role in it.",
                    cx,
                ),
                Layer::Tag => title(
                    "By tag",
                    "For the agents that carry the tag. Last in a brief.",
                    cx,
                ),
            });
        }
        let reach = reach(&group.scope, library);
        let reach = (!reach.is_empty()).then(|| said(&reach, cx));
        column = column
            .child(ui::group_label(pill(&group.scope), div().children(reach)))
            .child(card(&group.sources, Some(&group.scope), cx));
    }
    if library.groups.is_empty() {
        column = column.child(ui::group_note(said("No policy is given to anyone.", cx)));
    }
    if let Some(unread) = library.amendments_unread {
        column = column
            .child(title("Amendments", AMENDMENTS, cx))
            .child(ui::group_note(said(unread, cx)));
    } else if !library.amendments.is_empty() {
        column = column
            .child(title("Amendments", AMENDMENTS, cx))
            .child(card(&library.amendments, None, cx));
    }
    if !library.unassigned.is_empty() {
        column = column
            .child(title(
                "Given to no one",
                "In the library and in no brief, until it is given a scope.",
                cx,
            ))
            .child(card(&library.unassigned, None, cx));
    }
    column = column.child(title(
        "Base brief",
        "The frame of every agent's brief: it marks where the policies above go. Each \
         policy is given to the agents its scopes name; no policy names an agent.",
        cx,
    ));
    column = if library.base.is_empty() {
        column.child(ui::group_note(said(
            "Shown once an agent's brief can be read.",
            cx,
        )))
    } else {
        column.child(card(&library.base, None, cx))
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(ui::grouped_header(header))
        .child(ui::grouped_page("policy-rows", column))
        .child(ui::grouped_strip(ui::view_footer(
            &[("click", "read the policy")],
            "given with backbone templates give POLICY SCOPE",
        )))
        .into_any_element()
}

/// Whether `source` is a brief with no words of its own: it only marks
/// where the policies go.
fn bare(source: &Source) -> bool {
    source
        .frame()
        .is_some_and(|(before, after)| before.trim().is_empty() && after.trim().is_empty())
}

/// What the Amendments section's note says.
const AMENDMENTS: &str = "Not policies: each is added after the policies to the brief of every \
     agent started in one runtime or with one model. Set with backbone templates amend.";

/// The policy at `at` of `sources` as a reader page, returning to `back`.
/// Whether it applies is one agent's fact, so only `one_agent` says it.
pub(super) fn page<'a>(
    sources: &[&'a Source],
    at: usize,
    back: String,
    one_agent: bool,
) -> reader::Page<'a> {
    let (t, c) = (tokens(), colors());
    let source = sources[at];
    let card = ui::info_card().child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(t.space.s14))
            .gap_y(px(t.space.s6))
            .text_color(c.muted)
            // A source without a file carries its name as its path.
            .when(source.file().is_some(), |facts| {
                facts.child(mono(source.path.to_string()).text_color(c.text_2))
            })
            .child(scope(source))
            .when(one_agent, |facts| {
                facts.child(if source.applied {
                    "applied at the next start"
                } else {
                    "not applied"
                })
            })
            .when(source.size.tokens > 0, |facts| {
                facts.child(format!("about {} tokens", super::count(source.size.tokens)))
            }),
    );
    reader::Page {
        back,
        name: source.name.to_string(),
        at: Some(at),
        count: sources.len(),
        card,
        text: match &source.text {
            Some(text) => reader::Text::Ready(text),
            // The service sends no text for an amendment this agent is not
            // given.
            None if !source.applied => reader::Text::Note(
                "Not applied to this agent, so its text is not part of this brief.",
            ),
            None => reader::Text::Failed("Agent Backbone could not read this file."),
        },
        // Among the policies a brief has no number; in an agent's brief it
        // is the first of its texts.
        apart: (!one_agent)
            .then_some(match source.kind {
                SourceKind::Base => Some("the base brief"),
                SourceKind::Setup => Some("the setup brief"),
                _ => None,
            })
            .flatten(),
        frame: source.frame().map(|(before, after)| reader::Frame {
            before,
            after,
            place: if one_agent {
                "This agent's policies go here"
            } else {
                "An agent's policies go here"
            },
            note: if one_agent {
                "The policies and amendments listed after this brief, in that order."
            } else {
                "Each agent is given the policies whose scopes name it, in the order of the \
                 Policies page, then any amendment for its CLI or model."
            },
        }),
    }
}
