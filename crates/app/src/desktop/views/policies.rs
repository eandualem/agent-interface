//! Policies: the policy library, team-wide. Every policy once, in one
//! section with all its scopes on its row: the universal base, the core
//! roles, swarms, coding and domains; the amendments for one runtime or one
//! model; the policies given to no one; and last the base brief they are
//! placed in, when it has words of its own. Policies never name an agent.
//! Choosing one reads it in this pane.
//!
//! The policy reader here is shared with an agent's Policies section.

mod manage;
pub(super) use manage::Mode;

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
            Scope::Role(role) if role == "reviewer" => "reviewers".into(),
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

pub(super) fn targets(pane: &ViewPane, library: &PolicyLibrary) -> Vec<Target> {
    let all = library.all();
    let listed: Vec<&Source> = if pane.split_shown() {
        listed(pane, library)
            .into_iter()
            .flat_map(|(_, sources)| sources)
            .collect()
    } else {
        all
    };
    listed
        .into_iter()
        .map(|source| Target::Policy(source.path.to_string()))
        .collect()
}

/// Whether a policy that names `scopes` is given to `audience`: an agent
/// of a role also gets what every agent and every agent outside a swarm
/// get; a swarm role also gets what every swarm agent gets and, but for the
/// coordinator, what swarm members get; a tag also gets what every agent
/// gets.
fn given(scopes: &[Scope], audience: &Scope) -> bool {
    scopes.iter().any(|scope| {
        scope == audience
            || *scope == Scope::All
            || match audience {
                Scope::Role(_) => *scope == Scope::Persistent,
                Scope::SwarmMember => *scope == Scope::Swarm,
                Scope::SwarmRole(role) => {
                    *scope == Scope::Swarm
                        || (*scope == Scope::SwarmMember && role != "coordinator")
                }
                _ => false,
            }
    })
}

/// The policies a quick view lists, by section, as its search and audience
/// leave them: with an audience chosen, only the policies given to it.
fn listed<'a>(pane: &ViewPane, library: &'a PolicyLibrary) -> Vec<(&'static str, Vec<&'a Source>)> {
    let query = pane.query.trim().to_lowercase();
    let found = |source: &&Source| query.is_empty() || source.name.to_lowercase().contains(&query);
    let mut groups: Vec<(&'static str, Vec<&Source>)> = library
        .categories
        .iter()
        .map(|category| {
            let label = match category.category {
                Category::Universal => "UNIVERSAL",
                Category::Roles => "CORE ROLES",
                Category::Swarm => "SWARMS",
                Category::Domain => "CODING & DOMAINS",
            };
            let sources = category
                .sources
                .iter()
                .filter(found)
                .filter(|source| {
                    pane.audience
                        .as_ref()
                        .is_none_or(|audience| given(&Scope::all_of(source), audience))
                })
                .collect();
            (label, sources)
        })
        .collect();
    if pane.audience.is_none() {
        let base: Vec<&Source> = library
            .base
            .iter()
            .filter(|source| !source.bare())
            .collect();
        groups.push((
            "AMENDMENTS",
            library.amendments.iter().filter(found).collect(),
        ));
        groups.push((
            "GIVEN TO NO ONE",
            library.unassigned.iter().filter(found).collect(),
        ));
        groups.push(("BASE BRIEF", base.into_iter().filter(found).collect()));
    }
    groups.retain(|(_, sources)| !sources.is_empty());
    groups
}

/// Every audience a policy names, in the menu's sections, each with how
/// many policies it is given.
fn audiences(library: &PolicyLibrary) -> Vec<(&'static str, Vec<(Scope, usize)>)> {
    let policies: Vec<Vec<Scope>> = library
        .categories
        .iter()
        .flat_map(|category| &category.sources)
        .map(Scope::all_of)
        .collect();
    let mut named: Vec<Scope> = policies.iter().flatten().cloned().collect();
    named.extend([
        Scope::All,
        Scope::Persistent,
        Scope::Swarm,
        Scope::SwarmMember,
    ]);
    // Roles in the order the team stands in, then any other by name.
    let rank = |scope: &Scope| match scope {
        Scope::Role(role) => ["orchestrator", "coordinator", "main", "reviewer"]
            .iter()
            .position(|known| known == role)
            .unwrap_or(4),
        _ => 0,
    };
    named.sort_by(|a, b| {
        a.layer()
            .cmp(&b.layer())
            .then_with(|| rank(a).cmp(&rank(b)))
            .then_with(|| a.cmp(b))
    });
    named.dedup();
    let count = |audience: &Scope| {
        policies
            .iter()
            .filter(|scopes| given(scopes, audience))
            .count()
    };
    let mut sections: Vec<(&'static str, Vec<(Scope, usize)>)> = vec![
        ("EVERYONE", Vec::new()),
        ("ROLES", Vec::new()),
        ("SWARM ROLES", Vec::new()),
        ("TAGS", Vec::new()),
    ];
    for scope in named {
        let at = match scope {
            Scope::All | Scope::Persistent => 0,
            Scope::Role(_) => 1,
            Scope::Swarm | Scope::SwarmMember | Scope::SwarmRole(_) => 2,
            Scope::Tag(_) => 3,
        };
        let policies = count(&scope);
        sections[at].1.push((scope, policies));
    }
    sections.retain(|(_, audiences)| !audiences.is_empty());
    sections
}

/// How the menu and the control name an audience.
fn audience_label(scope: &Scope) -> String {
    match scope {
        Scope::Role(role) | Scope::Tag(role) => role.clone(),
        Scope::SwarmRole(role) => format!("swarm {role}"),
        other => other.label(),
    }
}

/// A quick view wide enough for both: every policy once, under its section,
/// with the chosen audience's alone when one is chosen; and the chosen
/// policy beside them.
fn quick(pane: &ViewPane, library: &PolicyLibrary, cx: &mut Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let header = ui::quick_header("Policies").child("who is given what");
    let open = pane.open.as_ref().and_then(|open| match &open.target {
        Target::Policy(path) => Some(path.as_str()),
        Target::Skill(_) => None,
    });
    let candidates: std::sync::Arc<[String]> = library.members.clone().into();
    let mut rows = div();
    let mut first = None;
    let groups = listed(pane, library);
    for (label, sources) in &groups {
        rows = rows.child(
            super::reader::list_heading(
                div()
                    .flex_1()
                    .font_weight(t.text.label.weight())
                    .child(*label),
                sources.len().to_string(),
            )
            .text_size(px(t.text.label.size)),
        );
        for source in sources {
            first.get_or_insert_with(|| Target::Policy(source.path.to_string()));
            let chosen = open == Some(source.path.as_ref());
            let source = (*source).clone();
            let candidates = candidates.clone();
            rows = rows.child(
                super::reader::list_row(
                    SharedString::from(format!("policy-{}", source.path)),
                    source.name.to_string(),
                    chosen,
                    false,
                )
                .on_click(cx.listener(move |pane, _, _, cx| {
                    pane.open_policy(source.clone(), candidates.clone(), cx)
                })),
            );
        }
    }
    if groups.is_empty() {
        rows = rows.child(
            ui::text(
                div()
                    .px(px(t.space.s8))
                    .py(px(t.space.s14))
                    .text_color(c.muted),
                &t.text.status,
            )
            .child("No policy matches."),
        );
    }
    // Amendments that could not be read say so, as the pane does.
    if let Some(unread) = library
        .amendments_unread
        .filter(|_| pane.audience.is_none())
    {
        rows = rows
            .child(
                super::reader::list_heading(
                    div()
                        .flex_1()
                        .font_weight(t.text.label.weight())
                        .child("AMENDMENTS"),
                    String::new(),
                )
                .text_size(px(t.text.label.size)),
            )
            .child(
                ui::text(div().px(px(t.space.s8)).text_color(c.muted), &t.text.status)
                    .child(unread),
            );
    }
    // The first policy is open until another is chosen.
    if pane.open.is_none()
        && let Some(first) = first
    {
        cx.spawn(async move |pane, cx| {
            let _ = pane.update(cx, |pane, cx| {
                if pane.open.is_none() {
                    pane.open(first, cx);
                }
            });
        })
        .detach();
    }
    let filtered = pane.audience.is_some();
    let control = ui::text(
        div()
            .id("policies-given-to")
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.quick_list_row))
            .pl(px(t.space.s10))
            .pr(px(t.space.s8))
            .rounded(px(t.radius.row))
            .border(px(t.size.hairline))
            .cursor_pointer()
            .text_color(c.muted)
            .when(filtered, |el| {
                el.bg(c.accent_soft).border_color(c.accent_soft)
            })
            .when(!filtered, |el| el.border_color(ui::rule_strong())),
        &t.text.status,
    )
    .child("given to")
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(if filtered { c.accent_text } else { c.text_2 })
            .child(
                pane.audience
                    .as_ref()
                    .map_or_else(|| "anyone".into(), audience_label),
            ),
    )
    .child(ui::icon("chevron-down", t.size.icon, c.muted))
    .on_click(cx.listener(|pane, _, _, cx| {
        pane.audience_menu = !pane.audience_menu;
        cx.notify();
    }));
    let top = div()
        .children(
            pane.search
                .as_ref()
                .map(|field| super::reader::search(field, "Find a policy", cx)),
        )
        .child(control);
    let list = div()
        .size_full()
        .child(super::reader::list_column("policy-rows", top, rows))
        .children(pane.audience_menu.then(|| menu(pane, library, cx)));
    let side = match pane.open.as_ref() {
        Some(open) => side(pane, library, open, cx),
        None => div().flex_1().into_any_element(),
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(header)
        .child(super::reader::split(list, t.size.quick_list, side))
        .into_any_element()
}

/// The audiences, over the list under its control: anyone, then each the
/// policies name, by section.
fn menu(pane: &ViewPane, library: &PolicyLibrary, cx: &mut Context<ViewPane>) -> impl IntoElement {
    let (t, c) = (tokens(), colors());
    let total: usize = library
        .categories
        .iter()
        .map(|category| category.sources.len())
        .sum();
    let row = |id: String,
               label: String,
               meta: usize,
               on: bool,
               choice: Option<Scope>,
               cx: &mut Context<ViewPane>| {
        ui::text(
            div()
                .id(SharedString::from(id))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s8))
                .h(px(t.size.chip + t.space.s4))
                .px(px(t.space.s8))
                .rounded(px(t.radius.menu_item))
                .cursor_pointer()
                .text_color(if on { c.text } else { c.text_2 })
                .when(on, |el| el.bg(c.selected))
                .when(!on, |el| el.hover(|el| el.bg(colors().hover))),
            &t.text.row,
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(label),
        )
        .child(
            ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta)
                .child(meta.to_string()),
        )
        .on_click(cx.listener(move |pane, _, _, cx| pane.choose_audience(choice.clone(), cx)))
    };
    let mut list = div().flex().flex_col().child(row(
        "audience-anyone".into(),
        "anyone".into(),
        total,
        pane.audience.is_none(),
        None,
        cx,
    ));
    for (heading, audiences) in audiences(library) {
        list = list.child(
            ui::text(
                div()
                    .px(px(t.space.s8))
                    .pt(px(t.space.s8))
                    .pb(px(t.space.s2))
                    .text_color(c.muted),
                &t.text.label,
            )
            .child(heading),
        );
        for (scope, count) in audiences {
            let on = pane.audience.as_ref() == Some(&scope);
            list = list.child(row(
                format!("audience-{}", scope.label()),
                audience_label(&scope),
                count,
                on,
                Some(scope),
                cx,
            ));
        }
    }
    // Under its control, never past the column's end however short the
    // panel is sized: it scrolls instead.
    let menu = div()
        .id("policies-audiences")
        .max_h_full()
        .overflow_y_scroll()
        .p(px(t.space.s4))
        .rounded(px(t.radius.popover))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(c.line_strong)
        .shadow(ui::popover_shadow())
        .occlude()
        .child(list);
    div()
        .absolute()
        .left(px(t.space.s8))
        .right(px(t.space.s8))
        .top(px(t.space.s10
            + t.size.filter
            + t.space.s6
            + t.size.quick_list_row
            + t.space.s4))
        .bottom(px(t.space.s8))
        .flex()
        .flex_col()
        .child(menu)
}

/// The policy open beside the list: its place, whom it is given to (a pill
/// lists that audience's policies), its file, its text, and Delete or
/// Restore default for one of the owner's own.
fn side(
    pane: &ViewPane,
    library: &PolicyLibrary,
    open: &super::Open,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let Target::Policy(path) = &open.target else {
        return div().into_any_element();
    };
    let all = library.all();
    let listed = open
        .bound
        .as_ref()
        .and_then(super::bound_snapshot::Open::policy)
        .or_else(|| {
            all.iter()
                .copied()
                .find(|source| source.path.as_ref() == path)
        });
    let Some(source) = listed else {
        return div().into_any_element();
    };
    let targets = targets(pane, library);
    let place = match targets.iter().position(|target| *target == open.target) {
        Some(at) => format!("{} of {}", at + 1, targets.len()),
        None => "not in this list".into(),
    };
    let sources = [source];
    let mut page = page(&sources, 0, String::new(), false);
    if open.bound.is_some() {
        page.text = super::skills::text(open);
    }
    let given = match source.kind {
        SourceKind::Policy => {
            let scopes = Scope::all_of(source);
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(t.space.s6))
                .child("given to")
                .when(scopes.is_empty(), |el| {
                    el.child(ui::tag("no one", Tone::Quiet))
                })
                .children(scopes.into_iter().map(|scope| {
                    let label = match &scope {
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
                        _ => pill(&scope),
                    };
                    div()
                        .id(SharedString::from(format!("given-{}", scope.label())))
                        .cursor_pointer()
                        .child(label)
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.choose_audience(Some(scope.clone()), cx)
                        }))
                }))
                .when(source.built_in, |el| el.child("· built in"))
        }
        SourceKind::Amendment | SourceKind::Unknown => div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .child("for")
            .child(scope(source)),
        SourceKind::Base | SourceKind::Setup => div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .child("the frame of")
            .child(scope(source)),
    };
    let card = (source.file().is_some() || source.size.tokens > 0).then(|| {
        ui::info_card().child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(t.space.s14))
                .text_color(c.muted)
                .when(source.file().is_some(), |facts| {
                    facts.child(mono(source.path.to_string()).text_color(c.text_2))
                })
                .when(source.size.tokens > 0, |facts| {
                    facts.child(format!("about {} tokens", super::count(source.size.tokens)))
                }),
        )
    });
    let foot = actions(source, open, cx);
    super::reader::side(
        pane,
        super::reader::Side {
            name: source.name.to_string(),
            place,
            steps: true,
            given,
            card,
            text: page.text,
            frame: page.frame,
            foot,
        },
        cx,
    )
}

pub(super) fn body(
    pane: &ViewPane,
    library: &PolicyLibrary,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    if let Some(open) = &pane.open
        && let Some(mode) = &open.policy_mode
        && let Some(source) = open.bound.as_ref().and_then(|bound| bound.policy())
    {
        return manage::body(pane, mode, &source.name, cx);
    }
    if pane.split_shown() {
        return quick(pane, library, cx);
    }
    let header = ui::quick_header("Policies").child("who is given what");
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
            displayed.card = displayed.card.children(actions(source, open, cx));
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
    // runtime or model, and whether the text is Core's own.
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
        .child(header)
        .child(ui::grouped_page("policy-rows", column))
        .into_any_element()
}

fn actions(source: &Source, open: &super::Open, cx: &mut Context<ViewPane>) -> Option<Div> {
    let bound = open.bound.as_ref()?;
    if source.kind != SourceKind::Policy || bound.artifact.is_none() {
        return None;
    }
    if open.removal.asking {
        return removal(source, &open.removal, cx);
    }
    let mut actions = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(tokens().space.s8));
    if bound.snapshot.as_ref().is_some_and(|s| s.content.is_some()) {
        actions = actions.child(
            ui::button("policy-edit", "Edit", ui::Button::Secondary)
                .debug_selector(|| "policy-edit".into())
                .on_click(cx.listener(|pane, _, window, cx| pane.edit_policy(window, cx))),
        );
    }
    actions = actions
        .child(
            ui::button("policy-versions", "Versions", ui::Button::Secondary)
                .debug_selector(|| "policy-versions".into())
                .on_click(cx.listener(|pane, _, _, cx| pane.policy_versions(None, None, cx))),
        )
        .children(removal(source, &open.removal, cx));
    let mut column = div().flex().flex_col().gap(px(tokens().space.s8));
    if let Some(notice) = standalone_review_notice(source) {
        column = column.child(notice);
    }
    Some(column.child(actions))
}

fn standalone_review_notice(source: &Source) -> Option<&'static str> {
    if source.kind != SourceKind::Policy || source.name.as_ref() != "role-reviewer" {
        return None;
    }
    Some(if source.scope.as_ref() == "role:reviewer" {
        "Reviewers only. Changes apply to independent reviews requested after you save, and to reviewer sessions started after you save."
    } else {
        "Changes apply to independent reviews requested after you save, and to sessions matching this policy's scopes started after you save."
    })
}

/// Deleting the open policy, or restoring its default.
#[derive(Default)]
pub(super) struct Removal {
    /// Whether the person is asked to confirm.
    pub asking: bool,
    /// Whether it was sent and is not answered yet.
    pub sending: bool,
    /// Why Core did not do it.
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
            "Replace this policy's text with Agent Interface Core's default? Earlier versions stay \
             readable.",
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
     agent started in one runtime or with one model. Set with agent-interface templates amend.";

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
            None => reader::Text::Failed("Agent Interface Core could not read this file."),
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
        test_core::{BoundViewHarness, FakeReply},
    };
    use agent_interface_model::{View, ViewKind};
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

    #[test]
    fn an_audience_is_given_what_its_wider_audiences_are() {
        let given_to = |words: &[&str], audience: &str| {
            let scopes: Vec<Scope> = words.iter().map(|word| Scope::of(word)).collect();
            given(&scopes, &Scope::of(audience))
        };
        assert!(given_to(&["persistent"], "role:main"));
        assert!(!given_to(&["persistent"], "swarm"));
        assert!(given_to(&["swarm-member"], "swarm-role:coder"));
        assert!(!given_to(&["swarm-member"], "swarm-role:coordinator"));
        assert!(given_to(&["swarm"], "swarm-role:coordinator"));
        assert!(given_to(&["all"], "security"));
        assert!(!given_to(&["role:main"], "security"));
        assert!(!given_to(&["role:main"], "all"));
    }

    #[gpui::test]
    fn policies_view_opens_listed_policy_in_reader(cx: &mut gpui::TestAppContext) {
        let artifact_id = "019a7a3c5d107c2e9b1f3e8d2c4a6b70";
        let content = "# Review practice\n\nReview every change before it merges.\n";
        let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
        let mut harness = BoundViewHarness::open(
            "policies-reader",
            View::of(ViewKind::Policies),
            move |core| {
                core.route("GET", "/api/policies", FakeReply::ok(policies_fixture()));
                core.route(
                    "GET",
                    "/api/amendments",
                    FakeReply::ok(amendments_fixture()),
                );
                core.route(
                    "GET",
                    &format!("/api/policies/{artifact_id}/versions?limit=1"),
                    FakeReply::ok(json!({ "items": [{ "revision_id": "12" }] })),
                );
                core.route(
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

        let since = harness.core.requests().len();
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
        harness.finish();
    }

    #[gpui::test]
    fn deleting_first_custom_policy_strips_it_and_emptied_category_before_refresh(
        cx: &mut gpui::TestAppContext,
    ) {
        let artifact_id = "019a7a3c5d107c2e9b1f3e8d2c4a6b71";
        let content = "# Custom rule\n\nKeep diffs tight.\n";
        let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
        let mut harness = BoundViewHarness::open(
            "policies-delete-first",
            View::of(ViewKind::Policies),
            move |core| {
                core.route(
                    "GET",
                    "/api/policies",
                    FakeReply::ok(json!({
                        "items": [{
                            "name": "custom-rule",
                            "artifact_id": artifact_id,
                            "scopes": ["all"],
                            "built_in": false,
                            "has_default": false,
                            "text": content
                        }]
                    })),
                );
                core.route(
                    "GET",
                    "/api/amendments",
                    FakeReply::ok(json!({ "items": [] })),
                );
                core.route(
                    "GET",
                    &format!("/api/policies/{artifact_id}/versions?limit=1"),
                    FakeReply::ok(json!({ "items": [{ "revision_id": "1" }] })),
                );
                core.route(
                    "GET",
                    &format!("/api/policies/{artifact_id}/versions/1"),
                    FakeReply::ok(json!({
                        "revision_id": "1",
                        "label": "rev 1",
                        "created_at": "2026-11-10T10:00:00Z",
                        "sha256": digest,
                        "content": content
                    })),
                );
                core.route(
                    "DELETE",
                    &format!("/api/policies/{artifact_id}"),
                    FakeReply::raw(200, "null"),
                );
            },
            cx,
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Policies(_))));
        harness
            .visual
            .simulate_resize(gpui::size(px(1200.0), px(700.0)));
        harness.draw();
        harness.draw();
        assert!(harness.read(|pane, _| pane.split_shown()));
        harness.wait_until(|pane, _| {
            pane.open
                .as_ref()
                .and_then(|o| o.bound.as_ref())
                .is_some_and(|b| b.artifact.is_some())
        });

        // Gate the post-delete catalog refresh so we verify immediate local
        // stripping removes both the retired policy and its emptied category
        // before `/api/policies` responds, and drawing never reopens it.
        let gate = std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let refresh_gate = gate.clone();
        harness.core.route_fn("GET", "/api/policies", move |_| {
            let (lock, condvar) = &*refresh_gate;
            let mut released = lock.lock().unwrap();
            while !*released {
                let (guard, timeout) = condvar
                    .wait_timeout(released, std::time::Duration::from_secs(5))
                    .unwrap();
                released = guard;
                if timeout.timed_out() {
                    break;
                }
            }
            FakeReply::ok(json!({ "items": [] }))
        });
        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.ask_removal(true, cx);
            pane.remove_policy(cx);
        });
        harness.drive_until_request(since, "DELETE", &format!("/api/policies/{artifact_id}"));
        harness.wait_until(|pane, _| pane.open.is_none());
        harness.draw();
        harness.visual.run_until_parked();

        assert!(
            harness.read(|pane, _| pane.open.is_none()),
            "retired first custom policy must not be auto-reopened before refresh"
        );
        assert!(harness.read(|pane, _| {
            matches!(&pane.data, Some(Data::Policies(library)) if library.categories.is_empty())
        }));

        // Release the gated refresh cleanly before tearing down the harness.
        {
            let (lock, condvar) = &*gate;
            *lock.lock().unwrap() = true;
            condvar.notify_all();
        }
        harness.finish();
    }

    #[test]
    fn standalone_review_notice_follows_role_reviewer_policy_not_scope_string() {
        let reviewer_default = Source {
            name: "role-reviewer".into(),
            path: "role-reviewer".into(),
            scope: "role:reviewer".into(),
            kind: SourceKind::Policy,
            built_in: true,
            has_default: true,
            ..Source::default()
        };
        let reviewer_multi = Source {
            scope: "role:reviewer, security".into(),
            ..reviewer_default.clone()
        };
        let reviewer_empty = Source {
            scope: "".into(),
            ..reviewer_default.clone()
        };
        let custom_scoped_reviewer = Source {
            name: "custom-review-notes".into(),
            path: "custom-review-notes".into(),
            scope: "role:reviewer".into(),
            kind: SourceKind::Policy,
            built_in: false,
            has_default: false,
            ..Source::default()
        };
        let default_notice = standalone_review_notice(&reviewer_default)
            .expect("default role-reviewer must carry standalone-review notice");
        assert!(default_notice.starts_with("Reviewers only."));
        let multi_notice = standalone_review_notice(&reviewer_multi).expect(
            "role-reviewer with scopes ['role:reviewer', 'security'] must carry standalone-review notice",
        );
        assert!(multi_notice.contains("independent reviews"));
        assert!(!multi_notice.starts_with("Reviewers only."));
        let empty_notice = standalone_review_notice(&reviewer_empty)
            .expect("role-reviewer with empty scopes must still carry standalone-review notice");
        assert!(empty_notice.contains("independent reviews"));
        assert!(!empty_notice.starts_with("Reviewers only."));
        assert!(
            standalone_review_notice(&custom_scoped_reviewer).is_none(),
            "custom policy scoped to role:reviewer must not carry standalone-review notice"
        );
    }
}
