//! Policies: the policy library, team-wide. Every policy once, in one
//! section with all its scopes on its row: the universal base, the core
//! roles, swarms, coding and domains; the amendments for one runtime or one
//! model; the policies given to no one; and last the base brief they are
//! placed in, when it has words of its own. Policies never name an agent.
//! Choosing one reads it in this pane.
//!
//! The policy reader here is shared with an agent's Policies section.

use agent_interface_roster::views::{Category, PolicyLibrary, Scope, Source, SourceKind};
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
/// tint, a role or a swarm in outline. A swarm scope says whom it leaves out
/// or also reaches, wherever its policy is listed.
fn pill(scope: &Scope) -> Div {
    ui::tag(
        match scope {
            Scope::Swarm => "every swarm agent, coordinator too".into(),
            Scope::SwarmMember => "swarm members, not the coordinator".into(),
            Scope::SwarmRole(role) if role == "worker" => {
                "swarm role worker, and any swarm role no policy names".into()
            }
            _ => scope.label(),
        },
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
            // Only a policy read from the library can be deleted.
            if open
                .bound
                .as_ref()
                .is_some_and(|bound| bound.artifact.is_some())
            {
                displayed.card = displayed.card.children(removal(source, &open.removal, cx));
            }
            return reader::render(pane, header, displayed, cx);
        }
    }
    index(pane, library, header, cx)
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
    // A row says every scope that gives its policy, or an amendment's
    // runtime or model, and whether the text is Backbone's own.
    let mut card = |sources: &[Source], cx: &mut Context<ViewPane>| {
        let mut card = ui::group_card();
        for (at, source) in sources.iter().enumerate() {
            number += 1;
            let scopes = match source.kind {
                SourceKind::Policy => Scope::all_of(source),
                _ => Vec::new(),
            };
            let facts = div()
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .when(source.kind == SourceKind::Amendment, |facts| {
                    facts.child("for").child(scope(source))
                })
                .children(scopes.iter().map(|scope| match scope {
                    // A tag says how many agents carry it.
                    Scope::Tag(tag) => {
                        let carried = library.carriers.get(tag).copied().unwrap_or(0);
                        ui::tag(
                            format!(
                                "{} · {carried} agent{}",
                                scope.label(),
                                if carried == 1 { "" } else { "s" }
                            ),
                            Tone::Tag,
                        )
                    }
                    _ => pill(scope),
                }))
                .when(source.built_in, |facts| {
                    facts.child(div().text_color(c.faint).child("built in"))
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
    for category in &library.categories {
        let (heading, note) = match category.category {
            Category::Universal => (
                "Universal",
                "Given to every agent or every agent outside a swarm, or to more than one \
                 role with no tag.",
            ),
            Category::Roles => (
                "Core roles",
                "For one place in the team, with no tag; a row's pills say when swarm agents \
                 get it too.",
            ),
            Category::Swarm => (
                "Swarms",
                "For the agents of a swarm only: all of them, all but its coordinator, or one \
                 role in it.",
            ),
            Category::Domain => (
                "Coding & domains",
                "For the agents that carry a tag, with any role or swarm scope the policy \
                 also names.",
            ),
        };
        column = column
            .child(title(heading, note, cx))
            .child(card(&category.sources, cx));
    }
    if library.categories.is_empty() {
        column = column.child(ui::group_note(said("No policy is given to anyone.", cx)));
    }
    if let Some(unread) = library.amendments_unread {
        column = column
            .child(title("Amendments", AMENDMENTS, cx))
            .child(ui::group_note(said(unread, cx)));
    } else if !library.amendments.is_empty() {
        column = column
            .child(title("Amendments", AMENDMENTS, cx))
            .child(card(&library.amendments, cx));
    }
    if !library.unassigned.is_empty() {
        column = column
            .child(title(
                "Given to no one",
                "In the library and in no brief, until it is given a scope.",
                cx,
            ))
            .child(card(&library.unassigned, cx));
    }
    // A base brief with no words of its own only marks where the policies
    // go, so it is not listed.
    let base: Vec<Source> = library
        .base
        .iter()
        .filter(|source| !source.bare())
        .cloned()
        .collect();
    if library.base.is_empty() {
        column = column
            .child(title("Base brief", BASE, cx))
            .child(ui::group_note(said(
                "Shown once an agent's brief can be read.",
                cx,
            )));
    } else if !base.is_empty() {
        column = column
            .child(title("Base brief", BASE, cx))
            .child(card(&base, cx));
    }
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

/// Deleting the open policy, or restoring its default.
#[derive(Default)]
pub(super) struct Removal {
    /// Whether the person is asked to confirm.
    pub asking: bool,
    /// Whether it was sent and is not answered yet.
    pub sending: bool,
    /// Why Backbone did not do it.
    pub error: Option<String>,
}

/// Delete for a policy of the owner's own, Restore default for a built-in
/// policy the owner changed, and nothing for one already at its default;
/// then Keep, the default, and the change, while the person decides.
fn removal(source: &Source, removal: &Removal, cx: &mut Context<ViewPane>) -> Option<Div> {
    let (t, c) = (tokens(), colors());
    if source.kind != SourceKind::Policy || source.built_in {
        return None;
    }
    let (action, question) = if source.has_default {
        (
            "Restore default",
            "Replace this policy's text with Backbone's default? Earlier versions stay readable.",
        )
    } else {
        (
            "Delete",
            "Delete this policy? It is given to no one and leaves the list; earlier versions \
             stay readable.",
        )
    };
    if !removal.asking {
        return Some(
            div().flex().child(
                ui::button("policy-removal", action, ui::Button::Secondary)
                    .h(px(t.size.chip + t.space.s4))
                    .on_click(cx.listener(|pane, _, _, cx| pane.ask_removal(true, cx))),
            ),
        );
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .px(px(t.space.s14))
            .py(px(t.space.s6))
            .rounded(px(t.radius.row))
            .bg(c.attention_soft)
            .text_color(c.text)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(div().flex_1().min_w_0().child(question))
                    .child(
                        ui::button("policy-removal-keep", "Keep", ui::Button::Secondary)
                            .h(px(t.size.chip + t.space.s4))
                            .on_click(cx.listener(|pane, _, _, cx| pane.ask_removal(false, cx))),
                    )
                    .child(
                        ui::button(
                            "policy-removal-confirm",
                            if removal.sending {
                                "Sending…"
                            } else {
                                action
                            },
                            ui::Button::Danger,
                        )
                        .h(px(t.size.chip + t.space.s4))
                        .on_click(cx.listener(|pane, _, _, cx| pane.remove_policy(cx))),
                    ),
            )
            .children(removal.error.clone().map(super::access::inline_error)),
    )
}

/// What the Base brief section's note says.
const BASE: &str = "The frame of every agent's brief: it marks where the policies above go. \
     Each policy is given to the agents its scopes name; no policy names an agent.";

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
                "Each agent is given the policies whose scopes name it: those for every agent \
                 first, then by role, swarm, swarm role and tag, then any amendment for its \
                 CLI or model."
            },
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::views::{
        Data,
        test_backbone::{BoundViewHarness, FakeReply},
    };
    use agent_interface_core::{View, ViewKind};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    fn policies_fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../../../roster/src/views/fixtures/policies.json"
        ))
        .expect("policies fixture")
    }

    fn amendments_fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../../../roster/src/views/fixtures/amendments.json"
        ))
        .expect("amendments fixture")
    }

    #[gpui::test]
    fn policies_view_opens_listed_policy_in_reader(cx: &mut gpui::TestAppContext) {
        let artifact_id = "019a7a3c5d107c2e9b1f3e8d2c4a6b70";
        let content = "# Review practice\n\nReview every change before it merges.\n";
        let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
        let mut harness = BoundViewHarness::open(
            "policies-reader",
            View::of(ViewKind::Policies),
            move |backbone| {
                backbone.route("GET", "/api/policies", FakeReply::ok(policies_fixture()));
                backbone.route(
                    "GET",
                    "/api/amendments",
                    FakeReply::ok(amendments_fixture()),
                );
                backbone.route(
                    "GET",
                    &format!("/api/policies/{artifact_id}/versions?limit=1"),
                    FakeReply::ok(json!({ "items": [{ "revision_id": "12" }] })),
                );
                backbone.route(
                    "GET",
                    &format!("/api/policies/{artifact_id}/versions/12"),
                    FakeReply::ok(json!({
                        "revision_id": "12",
                        "label": "rev 12",
                        "created_at": "2026-11-10T10:00:00Z",
                        "sha256": digest,
                        "content": content
                    })),
                );
            },
            cx,
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Policies(_))));
        harness.draw();

        let target = harness.read(|pane, _| {
            let Some(Data::Policies(library)) = &pane.data else {
                panic!("expected policy library");
            };
            let source = library
                .all()
                .into_iter()
                .find(|s| s.name.as_ref() == "review-practice")
                .expect("review-practice listed");
            Target::Policy(source.path.to_string())
        });

        let since = harness.backbone.requests().len();
        harness.update(|pane, _, cx| pane.open(target, cx));
        harness.drive_until_request(
            since,
            "GET",
            &format!("/api/policies/{artifact_id}/versions/12"),
        );
        harness.wait_until(|pane, _| {
            pane.open
                .as_ref()
                .and_then(|o| o.text.as_ref())
                .is_some_and(|r| r.is_ok())
        });
        harness.draw();
        assert_eq!(
            harness.read(|pane, _| {
                pane.open
                    .as_ref()
                    .and_then(|o| o.text.as_ref())
                    .and_then(|r| r.as_ref().ok())
                    .map(|s| s.to_string())
            }),
            Some(content.to_owned())
        );

        harness.update(|pane, _, cx| pane.close(cx));
        harness.draw();
        assert!(harness.read(|pane, _| pane.open.is_none()));
        harness.finish();
    }
}
