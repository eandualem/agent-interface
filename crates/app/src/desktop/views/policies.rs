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

use crate::desktop::components::Scrolling as _;
use agent_interface_roster::views::{Category, PolicyLibrary, Scope, Source, SourceKind};
use gpui::{AnyElement, Context, Div, SharedString, div, prelude::*, px};

use super::{Target, ViewPane, markdown, reader, selection};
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

/// How a pill words a scope. A swarm scope says whom it leaves out or also
/// reaches, wherever its policy is listed.
fn words(scope: &Scope) -> String {
    match scope {
        Scope::Role(role) if role == "reviewer" => "reviewers".into(),
        Scope::Swarm => "every swarm agent, coordinator too".into(),
        Scope::SwarmMember => "swarm members, not the coordinator".into(),
        Scope::SwarmRole(role) if role == "worker" => {
            "swarm role worker, and any swarm role no policy names".into()
        }
        _ => scope.label(),
    }
}

/// One scope as a pill: everyone on the neutral fill, a tag in the accent
/// tint, a role or a swarm in outline. `said` makes its words.
fn pill<E: IntoElement>(scope: &Scope, said: impl Fn(&str) -> E) -> Div {
    ui::tag_with(
        said(&words(scope)),
        match scope {
            Scope::All | Scope::Persistent => Tone::Plain,
            Scope::Tag(_) => Tone::Tag,
            _ => Tone::Quiet,
        },
    )
}

/// Who a source reaches, as the pills on its row: `every agent`,
/// `role main`, `tag X`; for an amendment, its runtime or model. `said`
/// makes their words: selectable, or plain on a row that opens on a click.
pub(super) fn scope<E: IntoElement>(source: &Source, said: impl Fn(&str) -> E) -> Div {
    let pills = div().flex().gap(px(tokens().space.s4));
    match source.kind {
        SourceKind::Base => pills.child(ui::tag_with(said("every agent"), Tone::Plain)),
        SourceKind::Setup => pills.child(ui::tag_with(
            said("a new profile's first agent"),
            Tone::Quiet,
        )),
        // An amendment's runtime or model, and a kind this version does not
        // know, say their scope words as the service wrote them.
        SourceKind::Amendment | SourceKind::Unknown => pills.children(
            source
                .scope
                .split(", ")
                .filter(|part| !part.is_empty())
                .map(|part| ui::tag_with(said(&part.replacen(':', " ", 1)), Tone::Quiet)),
        ),
        SourceKind::Policy => {
            let scopes = Scope::all_of(source);
            if scopes.is_empty() {
                pills.child(ui::tag_with(said("no one"), Tone::Quiet))
            } else {
                pills.children(scopes.iter().map(|scope| pill(scope, &said)))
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
    groups.retain(|(label, sources)| !sources.is_empty() || note(pane, library, label).is_some());
    groups
}

/// What a section says in place of its policies: amendments that could not
/// be read, or a base brief no agent's brief has shown yet.
fn note(pane: &ViewPane, library: &PolicyLibrary, label: &str) -> Option<&'static str> {
    match label {
        "AMENDMENTS" => library.amendments_unread,
        "BASE BRIEF" if library.base.is_empty() && pane.query.trim().is_empty() => {
            Some("Shown once an agent's brief can be read.")
        }
        _ => None,
    }
}

/// Every audience a policy names, in the menu's sections.
fn audiences(library: &PolicyLibrary) -> Vec<(&'static str, Vec<Scope>)> {
    let mut named: Vec<Scope> = library
        .categories
        .iter()
        .flat_map(|category| &category.sources)
        .flat_map(Scope::all_of)
        .collect();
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
    let mut sections: Vec<(&'static str, Vec<Scope>)> = vec![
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
        sections[at].1.push(scope);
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
    // Whom the list is given to, chosen from a menu under the header's end.
    let given_to = ui::text(
        div()
            .id("policies-given-to")
            .debug_selector(|| "policies-given-to".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.button - t.space.s4))
            .pl(px(t.space.s10))
            .pr(px(t.space.s8))
            .rounded(px(t.radius.icon_button))
            .cursor_pointer()
            .text_color(c.muted)
            .hover(|el| el.bg(ui::wash(false))),
        &t.text.status,
    )
    .child("Given to")
    .child(
        div()
            .text_color(c.text)
            .font_weight(t.text.row_selected.weight())
            .child(
                pane.audience
                    .as_ref()
                    .map_or_else(|| "anyone".into(), audience_label),
            ),
    )
    .child(ui::icon("chevron-down", t.size.icon, c.muted))
    .on_click(cx.listener(|pane, _, window, cx| {
        // The press that just closed the menu outside it does not open it again.
        let dismissed = ui::just_dismissed(&mut pane.audience_menu_dismissed, ());
        if pane.release_policy(window, cx) {
            pane.audience_menu = !pane.audience_menu && !dismissed;
            cx.notify();
        }
    }));
    let header = ui::quick_header("Policies")
        .child(div().flex_1())
        .child(given_to);
    let open = pane.open.as_ref().and_then(|open| match &open.target {
        Target::Policy(path) => Some(path.as_str()),
        Target::Skill(_) => None,
    });
    let mut rows = div();
    let mut first = None;
    let groups = listed(pane, library);
    // What the list says when it lists nothing, and, as the single-column
    // page does, that no policy is given to anyone before what else it lists.
    let none = groups.iter().all(|(_, sources)| sources.is_empty());
    let empty = if !pane.query.trim().is_empty() {
        none.then_some("Nothing by that name.")
    } else if pane.audience.is_some() {
        none.then_some("No policy matches.")
    } else {
        library
            .categories
            .is_empty()
            .then_some("No policy is given to anyone.")
    };
    rows = rows.children(empty.map(|words| {
        ui::text(
            div()
                .px(px(t.space.s10))
                .py(px(t.space.s24))
                .text_color(c.muted),
            &t.text.row,
        )
        .child(selection::text(pane, words, cx))
    }));
    for (label, sources) in &groups {
        rows = rows.child(super::reader::list_heading(
            SharedString::from(format!("policy-group-{label}")),
            label,
            None,
        ));
        for source in sources {
            first.get_or_insert_with(|| Target::Policy(source.path.to_string()));
            let chosen = open == Some(source.path.as_ref());
            let selector = format!("policy-row-{}", source.path);
            let source = (*source).clone();
            rows = rows.child(
                super::reader::list_row(
                    SharedString::from(format!("policy-{}", source.path)),
                    source.name.to_string(),
                    chosen,
                    false,
                )
                .debug_selector(move || selector.clone())
                .on_click(cx.listener(move |pane, _, window, cx| {
                    if pane.release_policy(window, cx) {
                        pane.open_policy(source.clone(), cx)
                    }
                })),
            );
        }
        rows = rows.children(note(pane, library, label).map(|note| {
            ui::text(
                div().px(px(t.space.s10)).text_color(c.muted),
                &t.text.status,
            )
            .child(selection::text(pane, note, cx))
        }));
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
    let top = div().children(
        pane.search
            .as_ref()
            .map(|field| super::reader::search(field, "Find a policy", cx)),
    );
    let side = match pane.open.as_ref() {
        Some(open) => side(pane, library, open, cx),
        None => div().flex_1().into_any_element(),
    };
    div()
        .size_full()
        .relative()
        .flex()
        .flex_col()
        .child(header)
        .child(super::reader::split(
            super::reader::list_column("policy-rows", top, rows),
            t.size.quick_list,
            side,
        ))
        .children(pane.audience_menu.then(|| menu(pane, library, cx)))
        .into_any_element()
}

/// The audiences, under the header's Given to: anyone, then each the
/// policies name, by section, the chosen one checked.
fn menu(pane: &ViewPane, library: &PolicyLibrary, cx: &mut Context<ViewPane>) -> impl IntoElement {
    let (t, c) = (tokens(), colors());
    let row = |id: String, label: String, choice: Option<Scope>, cx: &mut Context<ViewPane>| {
        let on = pane.audience == choice;
        ui::menu_item(
            SharedString::from(id),
            on.then(|| ui::tick(t.size.icon)),
            label,
            None,
        )
        .text_color(if on { c.text } else { c.text_2 })
        .on_click(cx.listener(move |pane, _, window, cx| {
            if pane.release_policy(window, cx) {
                pane.choose_audience(choice.clone(), cx)
            }
        }))
    };
    let mut menu = ui::menu()
        .id("policies-audiences")
        .max_h_full()
        .scrolls_y()
        .occlude()
        .on_mouse_down_out(cx.listener(|pane, _, _, cx| {
            pane.audience_menu = false;
            pane.audience_menu_dismissed = Some(((), std::time::Instant::now()));
            cx.notify();
        }))
        .child(row("audience-anyone".into(), "anyone".into(), None, cx));
    for (heading, audiences) in audiences(library) {
        menu = menu.child(ui::menu_heading(heading));
        for scope in audiences {
            menu = menu.child(row(
                format!("audience-{}", scope.label()),
                audience_label(&scope),
                Some(scope),
                cx,
            ));
        }
    }
    // Under the control, its end at the control's end, never past the
    // pane's bottom however short the pane is sized: it scrolls instead.
    div()
        .absolute()
        .right(px(t.size.quick_actions))
        .top(px(t.size.quick_header - t.space.s4))
        .bottom(px(t.space.s12))
        .flex()
        .flex_col()
        .items_end()
        .child(menu)
}

/// The policy open beside the list: its name and what can be done with it,
/// whom it is given to (a pill lists that audience's policies), and its
/// text, or the editor or its versions in the text's place; where it is
/// kept and Delete or Restore default for one of the owner's own at its foot.
fn side(
    pane: &ViewPane,
    library: &PolicyLibrary,
    open: &super::Open,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let t = tokens();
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
    // Its name, when it was written, its text, then its foot: made in the
    // order they stand, as text is copied in the order it is made.
    let name = reader::name(&source.name, pane, cx);
    let sources = [source];
    // Only its text and frame are used.
    let mut page = page(&sources, 0, String::new(), div(), div(), false);
    if open.bound.is_some() {
        page.text = super::skills::text(open);
    }
    let said = |words: &str| selection::text(pane, words, cx);
    // A pill that chooses an audience stays a button under the pointer.
    let pressed = |words: &str| selection::row_text(pane, words, cx).cursor_pointer();
    let given = match source.kind {
        SourceKind::Policy => {
            let scopes = Scope::all_of(source);
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(t.space.s6))
                .child(said("Given to"))
                .when(scopes.is_empty(), |el| {
                    el.child(ui::reach_pill(said("no one"), None))
                })
                .children(scopes.into_iter().map(|scope| {
                    // A tag says how many agents carry it.
                    let carried = match &scope {
                        Scope::Tag(tag) => {
                            Some(library.carriers.get(tag).copied().unwrap_or(0).to_string())
                        }
                        _ => None,
                    };
                    let selector = format!("policy-given-{}", scope.label());
                    div()
                        .id(SharedString::from(format!("given-{}", scope.label())))
                        .debug_selector(move || selector.clone())
                        .cursor_pointer()
                        .child(ui::reach_pill(
                            pressed(&reach(&scope)),
                            carried.map(|count| pressed(&count).into_any_element()),
                        ))
                        .on_click(cx.listener(move |pane, event, window, cx| {
                            // A drag over its words selects them.
                            let dragged = pane.selection.borrow().dragged(event);
                            if !dragged && pane.release_policy(window, cx) {
                                pane.choose_audience(Some(scope.clone()), cx)
                            }
                        }))
                }))
        }
        SourceKind::Amendment | SourceKind::Unknown => div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .child(said("For"))
            .child(scope(source, said)),
        SourceKind::Base | SourceKind::Setup => div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .child(said("The frame of"))
            .child(ui::reach_pill(
                match source.kind {
                    SourceKind::Base => said(&reach(&Scope::All)),
                    _ => said("A new profile's first agent"),
                },
                None,
            )),
    };
    let mode = open.policy_mode.as_ref();
    // An earlier version says when it was written.
    let given = given.children(mode.and_then(manage::stamp).map(|stamp| {
        div()
            .flex_1()
            .flex()
            .justify_end()
            .child(selection::text(pane, &stamp, cx))
    }));
    let (actions, text, foot): (_, _, Option<reader::Foot<'_>>) = match mode {
        Some(mode) => (
            Some(manage::controls(pane, mode, cx)),
            reader::Text::Shown(manage::content(pane, mode, cx)),
            None,
        ),
        None => {
            let foot = move |cx: &mut Context<ViewPane>| {
                let facts = facts(source).map(|facts| selection::text(pane, &facts, cx));
                let rest = foot(pane, source, open, cx);
                (facts.is_some() || rest.is_some()).then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s8))
                        .children(facts)
                        .children(rest)
                })
            };
            (actions(source, open, cx), page.text, Some(Box::new(foot)))
        }
    };
    super::reader::side(
        pane,
        super::reader::Side {
            name,
            actions,
            given,
            lead: None,
            text,
            frame: page.frame,
            foot,
        },
        cx,
    )
}

/// How a pill under a policy's name says one of its scopes, after
/// "Given to".
fn reach(scope: &Scope) -> String {
    match scope {
        Scope::All => "Every agent".into(),
        Scope::Persistent => "Agents outside swarms".into(),
        _ => words(scope),
    }
}

pub(super) fn body(
    pane: &ViewPane,
    library: &PolicyLibrary,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    if pane.split_shown() {
        return quick(pane, library, cx);
    }
    if let Some(open) = &pane.open
        && let Some(mode) = &open.policy_mode
        && let Some(source) = open.bound.as_ref().and_then(|bound| bound.policy())
    {
        return manage::body(pane, mode, &source.name, cx);
    }
    let header = ui::quick_header("Policies");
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
            let name = reader::name(&source.name, pane, cx);
            let card = card(pane, source, false, cx);
            let mut displayed = page(&sources, 0, "Policies".into(), name, card, false);
            displayed.at = at.filter(|at| *at < policies);
            displayed.count = policies;
            if open.bound.is_some() {
                displayed.text = super::skills::text(open);
            }
            displayed.card = displayed
                .card
                .children(actions(source, open, cx))
                .children(foot(pane, source, open, cx));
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
                    facts.child("for").child(scope(source, str::to_owned))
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
                    _ => pill(scope, str::to_owned),
                }))
                .when(source.built_in, |facts| {
                    facts.child(div().text_color(c.faint).child("built in"))
                });
            let source = source.clone();
            card = card.child(
                ui::group_row(
                    SharedString::from(format!("policy-{number}")),
                    at == 0,
                    None,
                    source.name.to_string(),
                    facts,
                )
                .on_click(cx.listener(move |pane, _, _, cx| pane.open_policy(source.clone(), cx))),
            );
        }
        card
    };
    // Titles and notes can be selected; a row is a button, so its words
    // cannot be yet.
    let said = |words: &str, cx: &mut Context<ViewPane>| selection::text(pane, words, cx);
    let title =
        |title: &str, cx: &mut Context<ViewPane>| ui::group_heading(said(title, cx), None::<Div>);
    // The policies lead; the base brief they are placed in comes last.
    let mut column = div();
    for category in &library.categories {
        let heading = match category.category {
            Category::Universal => "Universal",
            Category::Roles => "Core roles",
            Category::Swarm => "Swarms",
            Category::Domain => "Coding & domains",
        };
        column = column
            .child(title(heading, cx))
            .child(card(&category.sources, cx));
    }
    if library.categories.is_empty() {
        column = column.child(ui::group_note(said("No policy is given to anyone.", cx)));
    }
    if let Some(unread) = library.amendments_unread {
        column = column
            .child(title("Amendments", cx))
            .child(ui::group_note(said(unread, cx)));
    } else if !library.amendments.is_empty() {
        column = column
            .child(title("Amendments", cx))
            .child(card(&library.amendments, cx));
    }
    if !library.unassigned.is_empty() {
        column = column
            .child(title("Given to no one", cx))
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
            .child(title("Base brief", cx))
            .child(ui::group_note(said(
                "Shown once an agent's brief can be read.",
                cx,
            )));
    } else if !base.is_empty() {
        column = column.child(title("Base brief", cx)).child(card(&base, cx));
    }
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(header)
        .child(ui::grouped_page("policy-rows", column))
        .into_any_element()
}

/// What can be done with a policy of the catalog: Edit, once its text is
/// read, and Versions; nothing while its removal is being asked.
fn actions(source: &Source, open: &super::Open, cx: &mut Context<ViewPane>) -> Option<Div> {
    let bound = open.bound.as_ref()?;
    if source.kind != SourceKind::Policy || bound.artifact.is_none() || open.removal.asking {
        return None;
    }
    let editable = bound.snapshot.as_ref().is_some_and(|s| s.content.is_some());
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(tokens().space.s8))
            .when(editable, |actions| {
                actions.child(
                    ui::icon_label_button("policy-edit", "pencil", "Edit", ui::Button::Quiet)
                        .debug_selector(|| "policy-edit".into())
                        .on_click(cx.listener(|pane, _, window, cx| pane.edit_policy(window, cx))),
                )
            })
            .child(
                ui::icon_label_button("policy-versions", "history", "Versions", ui::Button::Quiet)
                    .debug_selector(|| "policy-versions".into())
                    .on_click(cx.listener(|pane, _, _, cx| pane.policy_versions(None, None, cx))),
            ),
    )
}

/// Where a policy is kept, how long it is and whether it is Core's own, on
/// one quiet line.
fn facts(source: &Source) -> Option<String> {
    let facts: Vec<String> = [
        source.file().map(|_| source.path.to_string()),
        (source.size.tokens > 0)
            .then(|| format!("about {} tokens", super::count(source.size.tokens))),
        source.built_in.then(|| "built in".to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!facts.is_empty()).then(|| facts.join(" · "))
}

/// What closes a policy of the catalog's page: what a change to the
/// reviewer policy reaches, and Delete or Restore default.
fn foot(
    pane: &ViewPane,
    source: &Source,
    open: &super::Open,
    cx: &mut Context<ViewPane>,
) -> Option<Div> {
    open.bound.as_ref()?.artifact.as_ref()?;
    let notice = standalone_review_notice(source).map(|notice| selection::text(pane, notice, cx));
    let removal = removal(pane, source, &open.removal, cx);
    (notice.is_some() || removal.is_some()).then(|| {
        div()
            .flex()
            .flex_col()
            .gap(px(tokens().space.s8))
            .children(notice)
            .children(removal)
    })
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
fn removal(
    pane: &ViewPane,
    source: &Source,
    removal: &Removal,
    cx: &mut Context<ViewPane>,
) -> Option<Div> {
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
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(selection::text(pane, question, cx)),
                    )
                    .child(
                        ui::button("policy-removal-keep", "Keep", ui::Button::Secondary)
                            .h(px(t.size.chip + t.space.s4))
                            .on_click(cx.listener(|pane, _, _, cx| pane.ask_removal(false, cx))),
                    )
                    .child(
                        ui::button_frame(
                            !removal.sending,
                            "policy-removal-confirm",
                            ui::Button::Danger,
                        )
                        .child(if removal.sending {
                            "Sending…"
                        } else {
                            action
                        })
                        .h(px(t.size.chip + t.space.s4))
                        .on_click(cx.listener(|pane, _, _, cx| pane.remove_policy(cx))),
                    ),
            )
            .children(removal.error.clone().map(super::access::inline_error)),
    )
}

/// What a policy's page says over its text: where it is kept, whom it
/// reaches and how long it is. Whether it applies is one agent's fact, so
/// only `one_agent` says it. Made only for a page that shows it, as text is
/// copied once it is made.
pub(super) fn card(
    pane: &ViewPane,
    source: &Source,
    one_agent: bool,
    cx: &Context<ViewPane>,
) -> Div {
    let (t, c) = (tokens(), colors());
    let said = |words: &str| selection::text(pane, words, cx);
    ui::info_card().child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(t.space.s14))
            .gap_y(px(t.space.s6))
            .text_color(c.muted)
            // A source without a file carries its name as its path.
            .when(source.file().is_some(), |facts| {
                facts.child(ui::mono_with(said(&source.path)).text_color(c.text_2))
            })
            .child(scope(source, said))
            .when(one_agent, |facts| {
                facts.child(said(if source.applied {
                    "applied at the next start"
                } else {
                    "not applied"
                }))
            })
            .when(source.size.tokens > 0, |facts| {
                let tokens = super::count(source.size.tokens);
                facts.child(said(&format!("about {tokens} tokens")))
            }),
    )
}

/// The policy at `at` of `sources` as a reader page, returning to `back`,
/// with its `name` and its [`card`].
pub(super) fn page<'a>(
    sources: &[&'a Source],
    at: usize,
    back: String,
    name: Div,
    card: Div,
    one_agent: bool,
) -> reader::Page<'a> {
    let source = sources[at];
    reader::Page {
        back,
        name,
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

    /// A brief, where the place its policies take is marked between its own
    /// words; a policy given to no one; an amendment. In both layouts.
    #[gpui::test]
    fn a_brief_is_copied_in_the_order_it_stands(cx: &mut gpui::TestAppContext) {
        let mut harness = BoundViewHarness::open(
            "policies-brief",
            View::of(ViewKind::Policies),
            |core| {
                core.route(
                    "GET",
                    "/api/agents",
                    FakeReply::ok(json!({ "items": [{ "name": "builder" }] })),
                );
                core.route(
                    "GET",
                    "/api/agents/builder/instructions",
                    FakeReply::ok(json!({ "sources": [{
                        "name": "base",
                        "kind": "base",
                        "path": "/work/templates/base.md",
                        "scope": "base",
                        "applied": true,
                        "text": "Before them.\n\n{shared_policy}\n\nAfter them.\n",
                        "size": { "bytes": 43, "tokens": 11 }
                    }] })),
                );
                core.route(
                    "GET",
                    "/api/policies",
                    FakeReply::ok(json!({
                        "items": [
                            { "name": "main-policy", "scopes": ["role:main"] },
                            { "name": "unread-policy", "scopes": [] }
                        ]
                    })),
                );
                core.route(
                    "GET",
                    "/api/amendments",
                    FakeReply::ok(amendments_fixture()),
                );
                core.route(
                    "GET",
                    "/api/amendments/claude-relayed",
                    FakeReply::ok(json!({
                        "name": "claude-relayed",
                        "runtime": "claude",
                        "text": "Relay the message as it is."
                    })),
                );
            },
            cx,
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Policies(_))));
        let path = "/work/templates/base.md";
        let copied = [path, "unread-policy", "{amendment:claude-relayed}"].map(|path| {
            harness.update(|pane, _, cx| pane.open(Target::Policy(path.into()), cx));
            harness.wait_until(|pane, _| pane.open.as_ref().is_some_and(|o| o.text.is_some()));
            harness.copy_both()
        });
        harness.finish();
        let brief = "Before them.\n\nAn agent's policies go here\n\nAfter them.";
        let unread = "This policy has no provider snapshot available.";
        let relayed = "Relay the message as it is.";
        assert_eq!(
            copied,
            [
                [
                    format!(
                        "base\n\nThe frame of\n\nEvery agent\n\n{brief}\n\n\
                         {path} · about 11 tokens"
                    ),
                    format!("base\n\n{path}\n\nevery agent\n\nabout 11 tokens\n\n{brief}"),
                ],
                [
                    format!("unread-policy\n\nGiven to\n\nno one\n\n{unread}"),
                    format!("unread-policy\n\nno one\n\n{unread}"),
                ],
                [
                    format!("claude-relayed\n\nFor\n\nruntime claude\n\n{relayed}\n\nbuilt in"),
                    format!("claude-relayed\n\nruntime claude\n\n{relayed}"),
                ],
            ],
            "each side by side, then in one column"
        );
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
            scope: "role:reviewer, ops".into(),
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
        let default_notice = standalone_review_notice(&reviewer_default);
        let multi_notice = standalone_review_notice(&reviewer_multi);
        let empty_notice = standalone_review_notice(&reviewer_empty);
        assert!(default_notice.is_some());
        assert!(multi_notice.is_some());
        assert_ne!(multi_notice, default_notice);
        assert_eq!(empty_notice, multi_notice);
        assert!(standalone_review_notice(&custom_scoped_reviewer).is_none());
    }
}
