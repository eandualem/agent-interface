//! Skills: every skill an agent can load, team-wide, by where it lives: the
//! shared store by the tags it is shared with, repositories and user-level
//! directories. Runtime skills are read-only, without a reader target.
//! Rows never name an agent; they say how a skill is delivered.

use crate::desktop::components::Scrolling as _;
use std::{collections::HashSet, sync::Arc};

use agent_interface_roster::views::{
    LocalSkill, PREVIEW_LIMIT, Place, RuntimeLibrary, RuntimeOrigin, Skill, SkillLibrary,
};
use gpui::{AnyElement, Context, Div, SharedString, div, prelude::*, px};

use super::{Open, Target, ViewPane, additions::Kind, home, line, mono, reader, selection};
use crate::desktop::{
    components::{self as ui, Tone},
    design::{colors, tokens},
};

/// A quick Skills view lists one shelf at a time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Shelf {
    #[default]
    Shared,
    Repository,
    User,
    Runtime,
}

impl Shelf {
    const OPENABLE: [Self; 3] = [Self::Shared, Self::Repository, Self::User];

    fn label(self) -> &'static str {
        match self {
            Self::Shared => "Shared",
            Self::Repository => "Repository",
            Self::User => "User-level",
            Self::Runtime => "Runtime",
        }
    }

    /// Its section among [`sections`].
    fn index(self) -> usize {
        match self {
            Self::Shared => 0,
            Self::Repository => 1,
            Self::User => 2,
            Self::Runtime => 3,
        }
    }
}

/// A runtime skill: where it comes from, its CLI and its name.
pub(super) type RuntimeKey = (RuntimeOrigin, Arc<str>, String);

/// One skill on a card.
enum Row<'a> {
    Store(&'a Skill),
    Local(&'a LocalSkill),
}

impl Row<'_> {
    fn path(&self) -> &str {
        match self {
            Self::Store(skill) => &skill.path,
            Self::Local(skill) => &skill.path,
        }
    }
}

/// A subgroup: its label, a note after it, and its skills on one card.
struct Group<'a> {
    label: String,
    /// Shown as a pill in this tone, or as plain text.
    tone: Option<Tone>,
    note: String,
    rows: Vec<Row<'a>>,
}

/// A major section: what it is, and its subgroups.
struct Section<'a> {
    title: &'static str,
    /// Where its skills are kept, when Core says: the store's folder.
    kept: Option<SharedString>,
    groups: Vec<Group<'a>>,
}

fn matches(query: &str, name: &str, description: &str) -> bool {
    query.is_empty()
        || name.to_lowercase().contains(query)
        || description.to_lowercase().contains(query)
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

fn agents(count: usize) -> String {
    match count {
        0 => "no agent carries it".into(),
        n => format!("{n} agent{}", plural(n)),
    }
}

/// The library as sections of subgroups: shared skills by who they are
/// shared with, repository skills by repository, user-level skills by CLI.
fn sections<'a>(pane: &ViewPane, library: &'a SkillLibrary) -> Vec<Section<'a>> {
    let query = pane.query.trim().to_lowercase();
    let store: Vec<&Skill> = library
        .store
        .items
        .iter()
        .filter(|skill| matches(&query, &skill.name, &skill.description))
        .collect();
    let by_tag = library.store.by_tag();
    let carriers = agent_interface_roster::views::tag_carriers(&library.agents);
    let tagged = |tag: &str| -> Vec<Row<'a>> {
        by_tag
            .get(tag)
            .into_iter()
            .flatten()
            .filter(|skill| matches(&query, &skill.name, &skill.description))
            .map(|skill| Row::Store(skill))
            .collect()
    };
    let mut shared = vec![Group {
        label: "all".into(),
        tone: Some(Tone::Plain),
        // Its heading says so.
        note: String::new(),
        rows: tagged("all"),
    }];
    let mut tags: Vec<&str> = store
        .iter()
        .flat_map(|skill| &skill.tags)
        .map(String::as_str)
        .filter(|tag| *tag != "all" && !tag.starts_with("agent:"))
        .collect();
    tags.sort_unstable();
    tags.dedup();
    for tag in tags {
        let carriers = carriers.get(tag).copied().unwrap_or(0);
        shared.push(Group {
            label: tag.to_owned(),
            tone: Some(Tone::Tag),
            note: agents(carriers),
            rows: tagged(tag),
        });
    }
    shared.push(Group {
        label: "by name".into(),
        tone: Some(Tone::Quiet),
        note: "given to named agents".into(),
        rows: store
            .iter()
            .filter(|skill| skill.tags.iter().any(|tag| tag.starts_with("agent:")))
            .map(|skill| Row::Store(skill))
            .collect(),
    });
    shared.push(Group {
        label: "no tag".into(),
        tone: Some(Tone::Quiet),
        note: "reaches no agent".into(),
        rows: store
            .iter()
            .filter(|skill| skill.tags.is_empty())
            .map(|skill| Row::Store(skill))
            .collect(),
    });
    let places = |places: &'a [Place]| -> Vec<Group<'a>> {
        places
            .iter()
            .map(|place| Group {
                label: place.label.clone(),
                tone: None,
                note: home(&place.directory),
                rows: place
                    .skills
                    .iter()
                    .filter(|skill| matches(&query, &skill.name, &skill.description))
                    .map(Row::Local)
                    .collect(),
            })
            .collect()
    };
    let mut sections = vec![
        Section {
            title: "Shared skills",
            kept: library
                .store
                .store
                .as_deref()
                .map(|store| home(store).into()),
            groups: shared,
        },
        Section {
            title: "Repository skills",
            kept: None,
            groups: places(&library.repositories),
        },
        Section {
            title: "User-level skills",
            kept: None,
            groups: places(&library.user),
        },
    ];
    for section in &mut sections {
        section.groups.retain(|group| !group.rows.is_empty());
    }
    sections
}

/// The other ways a shared skill is delivered than the group it is listed
/// under: "also coder · security · 2 by name".
fn also(tags: &[String], group: &str) -> String {
    let direct = tags.iter().filter(|tag| tag.starts_with("agent:")).count();
    let mut others: Vec<String> = tags
        .iter()
        .filter(|tag| tag.as_str() != group && !tag.starts_with("agent:"))
        .cloned()
        .collect();
    if direct > 0 && group != "by name" {
        others.push(format!("{direct} by name"));
    }
    if others.is_empty() {
        String::new()
    } else {
        format!("also {}", others.join(" · "))
    }
}

/// What the list can open, in its order, for previous and next.
pub(super) fn targets(pane: &ViewPane, library: &SkillLibrary) -> Vec<Target> {
    let mut sections = sections(pane, library);
    // Side by side, a quick view lists one shelf at a time.
    if pane.split_shown() {
        let shelf = pane.shelf.index();
        sections = sections.into_iter().skip(shelf).take(1).collect();
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let mut targets = Vec::new();
    for section in &sections {
        for row in section.groups.iter().flat_map(|group| &group.rows) {
            // A skill shared by several tags appears under each; step through it once.
            if seen.insert(row.path()) {
                targets.push(Target::Skill(row.path().to_owned()));
            }
        }
    }
    targets
}

/// The shelf listing the skill at `path`: `pane`'s own when it is there,
/// else the first that does; none when no shelf lists it.
pub(super) fn shelf_of(pane: &ViewPane, library: &SkillLibrary, path: &str) -> Option<Shelf> {
    let sections = sections(pane, library);
    let lists = |shelf: Shelf| {
        sections.get(shelf.index()).is_some_and(|section| {
            section
                .groups
                .iter()
                .flat_map(|group| &group.rows)
                .any(|row| row.path() == path)
        })
    };
    std::iter::once(pane.shelf)
        .chain(Shelf::OPENABLE)
        .find(|shelf| lists(*shelf))
}

/// A store skill's delivery as pills: `all`, its tags, and how many agents it
/// names directly. `said` makes their words.
fn delivery<E: IntoElement>(tags: &[String], said: impl Fn(&str) -> E) -> Div {
    let t = tokens();
    let direct = tags.iter().filter(|tag| tag.starts_with("agent:")).count();
    let mut pills = div().flex().flex_wrap().gap(px(t.space.s4));
    for tag in tags.iter().filter(|tag| !tag.starts_with("agent:")) {
        let tone = if tag == "all" { Tone::Plain } else { Tone::Tag };
        pills = pills.child(ui::tag_with(said(tag), tone));
    }
    if direct > 0 {
        pills = pills.child(ui::tag_with(
            said(&format!("+{direct} direct")),
            Tone::Quiet,
        ));
    }
    pills
}

pub(super) fn body(
    pane: &ViewPane,
    library: &SkillLibrary,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    if pane.split_shown() {
        return quick(pane, library, cx);
    }
    if let Some(open) = &pane.open {
        return detail(pane, library, open, cx);
    }
    index(pane, library, cx)
}

/// A quick view wide enough for both: one shelf's skills by tag, and the
/// chosen skill beside them.
fn quick(pane: &ViewPane, library: &SkillLibrary, cx: &mut Context<ViewPane>) -> AnyElement {
    let t = tokens();
    let mut shelves = ui::segments();
    for shelf in Shelf::OPENABLE
        .into_iter()
        .chain(library.runtime.as_ref().map(|_| Shelf::Runtime))
    {
        shelves = shelves.child(
            ui::segment(
                SharedString::from(format!("skills-shelf-{}", shelf.label())),
                shelf.label(),
                pane.shelf == shelf,
            )
            .debug_selector(move || format!("skills-shelf-{}", shelf.label()))
            .on_click(cx.listener(move |pane, _, _, cx| pane.choose_shelf(shelf, cx))),
        );
    }
    let header = ui::quick_header("Skills")
        .child(div().flex_1())
        .child(shelves)
        .children(super::additions::button(pane, Kind::Skill, cx));
    if pane.shelf == Shelf::Runtime
        && let Some(runtime) = &library.runtime
    {
        return runtime_split(pane, library, runtime, header, cx);
    }
    let open = pane.open.as_ref().and_then(|open| match &open.target {
        Target::Skill(path) => Some(path.as_str()),
        Target::Policy(_) => None,
    });
    let mut rows = div();
    let mut shown = 0;
    let mut first = None;
    let section = sections(pane, library).into_iter().nth(pane.shelf.index());
    for (at, group) in section
        .into_iter()
        .flat_map(|section| section.groups)
        .enumerate()
    {
        // Skills shared with every agent are headed so.
        let label = if group.label == "all" {
            "Every agent"
        } else {
            &group.label
        };
        rows = rows.child(super::reader::list_heading(
            SharedString::from(format!("skill-group-{at}")),
            label,
            Some(group.note.into()),
        ));
        for (index, row) in group.rows.iter().enumerate() {
            shown += 1;
            let (name, failed) = match row {
                Row::Store(skill) => (&skill.name, skill.error.is_some()),
                Row::Local(skill) => (&skill.name, skill.error.is_some()),
            };
            let target = Target::Skill(row.path().to_owned());
            first.get_or_insert_with(|| target.clone());
            let captured = match row {
                Row::Store(skill) => Some((*skill).clone()),
                Row::Local(_) => None,
            };
            rows = rows.child(
                super::reader::list_row(
                    SharedString::from(format!("skill-{at}-{index}")),
                    name.clone(),
                    open == Some(row.path()),
                    failed,
                )
                .on_click(cx.listener(move |pane, _, _, cx| {
                    pane.open_with_skill(target.clone(), Some(captured.clone()), cx)
                })),
            );
        }
    }
    if shown == 0 {
        rows = rows.child(nothing(pane, cx));
    }
    // The first skill is open until another is chosen.
    if pane.open.is_none()
        && let Some(first) = first
    {
        let shelf = pane.shelf;
        cx.spawn(async move |pane, cx| {
            let _ = pane.update(cx, |pane, cx| {
                if pane.open.is_none() && pane.shelf == shelf {
                    pane.open(first, cx);
                }
            });
        })
        .detach();
    }
    let top = div().children(
        pane.search
            .as_ref()
            .map(|field| super::reader::search(field, "Find a skill", cx)),
    );
    let list = super::reader::list_column("skill-rows", top, rows);
    let side = match pane.open.as_ref() {
        Some(open) => side(pane, library, open, cx),
        None => div().flex_1().into_any_element(),
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(header)
        .children(super::additions::note(pane, Kind::Skill).map(ui::grouped_strip))
        .child(super::reader::split(list, t.size.quick_list, side))
        .into_any_element()
}

/// What an empty list says: that the search found nothing, or that there
/// is nothing.
fn nothing(pane: &ViewPane, cx: &Context<ViewPane>) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .px(px(t.space.s10))
            .py(px(t.space.s24))
            .text_color(c.muted),
        &t.text.row,
    )
    .child(selection::text(
        pane,
        if pane.query.trim().is_empty() {
            "None found."
        } else {
            "Nothing by that name."
        },
        cx,
    ))
}

/// The column a skill's description and what is said of it stand in, no
/// wider than reads well.
fn lead_column() -> Div {
    let t = tokens();
    div()
        .flex()
        .flex_col()
        .gap(px(t.space.s10))
        .max_w(px(t.size.quick_prose))
}

/// What a skill is for over its text, as a paragraph whatever lines its
/// front matter broke it into, and why it could not be read.
fn lead(
    pane: &ViewPane,
    description: &str,
    error: Option<&str>,
    cx: &Context<ViewPane>,
) -> Option<Div> {
    let (t, c) = (tokens(), colors());
    let said = |text: &str, color: gpui::Rgba| {
        ui::text(div().text_color(color), &t.text.doc_body)
            .line_height(gpui::relative(1.6))
            .child(selection::text(pane, text, cx))
    };
    let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    (!description.is_empty() || error.is_some()).then(|| {
        lead_column()
            .children((!description.is_empty()).then(|| said(&description, c.text)))
            .children(error.map(|error| said(error, c.attention_text)))
    })
}

/// The skill open beside the list: its name, who loads it, what it is for
/// and its SKILL.md.
fn side(
    pane: &ViewPane,
    library: &SkillLibrary,
    open: &Open,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let t = tokens();
    let Target::Skill(folder) = &open.target else {
        return div().into_any_element();
    };
    let (store, local) = found(library, open, folder);
    let (name, description, error) = match (store, local) {
        (Some(skill), _) => (&skill.name, &skill.description, skill.error.as_deref()),
        (None, Some((skill, _))) => (&skill.name, &skill.description, skill.error.as_deref()),
        (None, None) => (folder, &String::new(), None),
    };
    let name = reader::name(name, pane, cx);
    let carriers = agent_interface_roster::views::tag_carriers(&library.agents);
    let said = |words: &str| selection::text(pane, words, cx);
    let counted = |words: &str, agents: usize| {
        let label = said(words);
        ui::reach_pill(label, Some(said(&agents.to_string()).into_any_element()))
    };
    // Made only where it stands, as text is copied once it is made.
    let loaded = || {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(t.space.s6))
            .child(said("Loaded by"))
    };
    let given = match (store, local) {
        (Some(skill), _) => {
            let direct = skill
                .tags
                .iter()
                .filter(|tag| tag.starts_with("agent:"))
                .count();
            // Tags first, with how many agents carry each; a role or other
            // scoped word after them.
            let (scoped, tags): (Vec<&String>, Vec<&String>) = skill
                .tags
                .iter()
                .filter(|tag| !tag.starts_with("agent:"))
                .partition(|tag| tag.contains(':'));
            let every = skill.tags.iter().any(|tag| tag == "all");
            // How many agents it reaches, only where the pills do not say:
            // beside more than one, or a scoped word that has no count.
            let pills = tags.len() + scoped.len() + usize::from(direct > 0);
            let reach = !every && (pills > 1 || !scoped.is_empty());
            loaded()
                .children(tags.into_iter().map(|tag| {
                    if tag == "all" {
                        ui::reach_pill(said("Every agent"), None)
                    } else {
                        let count = carriers.get(tag.as_str()).copied().unwrap_or(0);
                        counted(tag, count)
                    }
                }))
                .children(
                    scoped
                        .into_iter()
                        .map(|tag| ui::reach_pill(said(tag), None)),
                )
                .when(direct > 0, |el| el.child(counted("by name", direct)))
                .when(skill.tags.is_empty(), |el| {
                    el.child(ui::reach_pill(said("no one"), None))
                })
                .when(reach, |el| {
                    el.child(said(&reaches(skill, library.agents.len())))
                })
        }
        (None, Some((_, place))) if library.repositories.contains(place) => loaded()
            .child(said("every agent working in"))
            .child(ui::reach_pill(said(&place.label), None)),
        (None, Some((_, place))) => loaded()
            .child(said("every agent on"))
            .child(ui::reach_pill(said(&place.label), None)),
        (None, None) => div(),
    };
    super::reader::side(
        pane,
        super::reader::Side {
            name,
            actions: None,
            given,
            lead: lead(pane, description, error, cx),
            text: text(open),
            frame: None,
            foot: None,
        },
        cx,
    )
}

/// The Runtime shelf: the skills the CLIs bring themselves, by where they
/// come from, with the one chosen beside them. Core serves only their
/// names and descriptions, so there is no text to read or copy.
fn runtime_split(
    pane: &ViewPane,
    library: &SkillLibrary,
    runtime: &RuntimeLibrary,
    header: Div,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let t = tokens();
    let query = pane.query.trim().to_lowercase();
    let query = query.as_str();
    let shown: Vec<(usize, RuntimeKey, &str)> = runtime
        .groups
        .iter()
        .enumerate()
        .flat_map(|(at, ((origin, cli), skills))| {
            let group = matches(query, runtime_source(*origin), cli);
            skills
                .iter()
                .filter(move |(name, description)| group || matches(query, name, description))
                .map(move |(name, description)| {
                    (
                        at,
                        (*origin, cli.clone(), name.clone()),
                        description.as_str(),
                    )
                })
        })
        .collect();
    // The first is shown until another is chosen.
    let chosen = shown
        .iter()
        .find(|(_, key, _)| pane.runtime_skill.as_ref() == Some(key))
        .or(shown.first());
    let mut rows = div();
    let mut heading = None;
    for (at, key, _) in &shown {
        let (origin, cli, name) = key;
        if heading != Some(*at) {
            heading = Some(*at);
            rows = rows.child(super::reader::list_heading(
                SharedString::from(format!("runtime-group-{at}")),
                &format!("{} · {cli}", runtime_source(*origin)),
                None,
            ));
        }
        let selector = format!("runtime-skill-{name}-team");
        let on = chosen.is_some_and(|(_, chosen, _)| chosen == key);
        let key = key.clone();
        rows = rows.child(
            super::reader::list_row(
                SharedString::from(format!("runtime-skill-{at}-{name}")),
                name.clone(),
                on,
                false,
            )
            .debug_selector(move || selector.clone())
            .on_click(cx.listener(move |pane, _, _, cx| {
                pane.runtime_skill = Some(key.clone());
                cx.notify();
            })),
        );
    }
    if shown.is_empty() {
        rows = rows.child(nothing(pane, cx));
    }
    let top = div().children(
        pane.search
            .as_ref()
            .map(|field| super::reader::search(field, "Find a skill", cx)),
    );
    let list = super::reader::list_column("skill-rows", top, rows);
    // Made where they stand, after what is said of the skill.
    let notices = || {
        let c = colors();
        runtime_notices(library, runtime, &|note| {
            ui::text(div().text_color(c.muted), &t.text.status)
                .child(selection::text(pane, note, cx))
        })
    };
    let side = match chosen {
        Some((_, (origin, cli, name), description)) => {
            let name = reader::name(name, pane, cx);
            let given = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(t.space.s6))
                .child(ui::reach_pill(selection::text(pane, cli, cx), None))
                .child(selection::text(pane, runtime_source(*origin), cx));
            let lead = lead(pane, description, None, cx)
                .unwrap_or_else(lead_column)
                .children(notices());
            super::reader::side(
                pane,
                super::reader::Side {
                    name,
                    actions: None,
                    given,
                    lead: Some(lead),
                    text: reader::Text::None,
                    frame: None,
                    foot: None,
                },
                cx,
            )
        }
        None => div()
            .id("runtime-side")
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .scrolls_y()
            .px(px(t.space.s28))
            .pt(px(t.space.s18))
            .pb(px(t.space.s28))
            .child(lead_column().children(notices()))
            .into_any_element(),
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(header)
        .children(super::additions::note(pane, Kind::Skill).map(ui::grouped_strip))
        .child(super::reader::split(list, t.size.quick_list, side))
        .into_any_element()
}

/// The open skill as the library lists it: from the store, or from a
/// repository or a CLI's folder with that place.
fn found<'a>(
    library: &'a SkillLibrary,
    open: &'a Open,
    folder: &str,
) -> (Option<&'a Skill>, Option<(&'a LocalSkill, &'a Place)>) {
    let store = match &open.bound {
        Some(bound) => bound.skill(),
        None => library
            .store
            .items
            .iter()
            .find(|skill| skill.path == folder),
    };
    let local = [&library.repositories, &library.user]
        .into_iter()
        .flatten()
        .find_map(|place| {
            let skill = place.skills.iter().find(|skill| skill.path == folder)?;
            Some((skill, place))
        });
    (store, local)
}

pub(super) fn runtime_source(origin: RuntimeOrigin) -> &'static str {
    match origin {
        RuntimeOrigin::Builtin => "Built into the CLI",
        RuntimeOrigin::AccountSynced => "Synced from the account",
        RuntimeOrigin::Plugin => "Plugin skills",
        RuntimeOrigin::Unknown => "Source not known",
    }
}

pub(super) fn runtime_row(
    name: &str,
    description: &str,
    state: Option<&'static str>,
    first: bool,
) -> Div {
    let (t, c) = (tokens(), colors());
    let name = line(name);
    div()
        .px(px(t.space.s14))
        .py(px(t.space.s8))
        .when(!first, |row| {
            row.border_t(px(t.size.hairline)).border_color(c.line)
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(ui::text(
                    mono(name.clone()).flex_1().min_w_0().text_color(c.text),
                    &t.text.row,
                ))
                .children(state.map(|label| ui::tag(label, Tone::Plain))),
        )
        .when(!description.is_empty(), |row| {
            row.child(ui::text(div().text_color(c.muted), &t.text.meta).child(line(description)))
        })
        .debug_selector(move || format!("runtime-skill-{name}-{}", state.unwrap_or("team")))
}

pub(super) fn preview_notice(note: &str) -> Div {
    ui::group_note(note.to_owned()).debug_selector(|| "skill-preview-notice".into())
}

/// What the runtime skills cannot say for every agent: how many agents'
/// previews they were read from, whether any preview left them out, and
/// the previews' own notices, each as `say` words it.
fn runtime_notices(
    library: &SkillLibrary,
    runtime: &RuntimeLibrary,
    say: &dyn Fn(&str) -> Div,
) -> Vec<Div> {
    let mut notices = Vec::new();
    if library.previewed < library.agents.len() {
        let coverage = format!(
            "Skills sampled from {} of {} agents’ previews (at most {PREVIEW_LIMIT}).",
            library.previewed,
            library.agents.len()
        );
        notices.push(say(&coverage).debug_selector(|| "runtime-coverage".into()));
    }
    if runtime.incomplete {
        notices.push(
            say("Runtime skills are not known for one or more previews.")
                .debug_selector(|| "runtime-unknown".into()),
        );
    }
    notices.extend(
        runtime
            .notices
            .iter()
            .map(|note| say(note).debug_selector(|| "skill-preview-notice".into())),
    );
    notices
}

fn runtime_column(
    pane: &ViewPane,
    library: &SkillLibrary,
    runtime: &RuntimeLibrary,
    cx: &Context<ViewPane>,
) -> (Div, usize) {
    let query = pane.query.trim().to_lowercase();
    let mut column = div()
        .child(ui::group_title("Runtime skills", ""))
        .children(runtime_notices(library, runtime, &|note| {
            ui::group_note(selection::text(pane, note, cx))
        }));
    let mut shown = 0;
    for ((origin, cli), skills) in &runtime.groups {
        let source = runtime_source(*origin);
        let group_match = matches(&query, source, cli);
        let mut card = ui::group_card();
        let mut first = true;
        for (name, description) in skills {
            if group_match || matches(&query, name, description) {
                card = card.child(runtime_row(name, description, None, first));
                shown += 1;
                first = false;
            }
        }
        if !first {
            column = column
                .child(ui::group_label(ui::tag(source, Tone::Plain), line(cli)))
                .child(card);
        }
    }
    (column, shown)
}

fn index_page(
    pane: &ViewPane,
    header: Div,
    mut column: Div,
    shown: usize,
    cx: &Context<ViewPane>,
) -> AnyElement {
    let t = tokens();
    let search = div()
        .flex_shrink_0()
        .px(px(t.space.s20))
        .pt(px(t.space.s14))
        .flex()
        .justify_center()
        .children(pane.search.clone().map(|field| {
            ui::filter_frame()
                .w_full()
                .max_w(px(t.size.grouped_width))
                .h(px(t.size.jump_field))
                .child(super::connections::hinted(&field, "Find a skill", cx))
        }));
    if shown == 0 && !pane.query.trim().is_empty() {
        let words = selection::text(pane, "Nothing by that name.", cx);
        column = column.child(ui::group_note(words));
    }
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(header)
        .child(search)
        .children(super::additions::note(pane, Kind::Skill).map(ui::grouped_strip))
        .child(ui::grouped_page("skill-rows", column))
        .into_any_element()
}

fn index(pane: &ViewPane, library: &SkillLibrary, cx: &mut Context<ViewPane>) -> AnyElement {
    let c = colors();
    let header = ui::quick_header("Skills")
        .child(div().flex_1())
        .children(super::additions::button(pane, Kind::Skill, cx));
    let mut column = div();
    let mut shown = 0;
    let mut sections = sections(pane, library);
    // A search that finds none of them leaves all of this out. It is not
    // made either: selectable text would be copied unseen.
    let none =
        !pane.query.trim().is_empty() && sections.iter().all(|section| section.groups.is_empty());
    if none {
        sections.clear();
    }
    for section in sections {
        // Where the section's skills are kept is under the pointer.
        let title = ui::group_title(section.title, "").id(SharedString::from(format!(
            "skills-section-{}",
            section.title
        )));
        column = column.child(match section.kept {
            Some(kept) => title
                .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(kept.clone())).into())
                .into_any_element(),
            None => title.into_any_element(),
        });
        if section.groups.is_empty() {
            column = column.child(ui::group_note(selection::text(pane, "None found.", cx)));
        }
        for (at, group) in section.groups.into_iter().enumerate() {
            // Skills shared with every agent are headed so.
            let name = if group.label == "all" {
                "Every agent".to_owned()
            } else {
                group.label.clone()
            };
            let label = match group.tone {
                Some(tone) => ui::tag(name, tone).into_any_element(),
                None => div().text_color(c.text_2).child(name).into_any_element(),
            };
            column = column.child(ui::group_label(label, group.note));
            let mut card = ui::group_card();
            for (index, row) in group.rows.iter().enumerate() {
                shown += 1;
                let (name, error, trailing) = match row {
                    Row::Store(skill) => (
                        &skill.name,
                        skill.error.as_deref(),
                        also(&skill.tags, &group.label),
                    ),
                    Row::Local(skill) => (&skill.name, skill.error.as_deref(), String::new()),
                };
                let target = Target::Skill(row.path().to_owned());
                // Capture the rendered catalog row, not a path lookup after a refresh.
                let captured = match row {
                    Row::Store(skill) => Some((*skill).clone()),
                    Row::Local(_) => None,
                };
                card = card.child(
                    ui::group_row(
                        SharedString::from(format!("skill-{}-{at}-{index}", section.title)),
                        index == 0,
                        None,
                        name.clone(),
                        match error {
                            Some(error) => div().text_color(c.attention_text).child(line(error)),
                            None => div().child(trailing),
                        },
                    )
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        pane.open_with_skill(target.clone(), Some(captured.clone()), cx)
                    })),
                );
            }
            column = column.child(card);
        }
    }
    if library.runtime.is_none() && !none {
        let note = "Come with each CLI's plugins; Agent Interface Core does not list them.";
        column = column.child(ui::group_heading(
            "Plugin skills",
            Some(selection::text(pane, note, cx)),
        ));
        if library.previewed < library.agents.len() {
            let coverage = format!(
                "Repository and user-level skills from {} of {} agents' previews (at most {PREVIEW_LIMIT}).",
                library.previewed,
                library.agents.len()
            );
            column = column.child(ui::group_note(selection::text(pane, &coverage, cx)));
        }
    }
    if let Some(runtime) = &library.runtime {
        let (entries, count) = runtime_column(pane, library, runtime, cx);
        column = column.child(entries);
        shown += count;
    }
    index_page(pane, header, column, shown, cx)
}

/// A skill being read: its summary, and its SKILL.md.
fn detail(
    pane: &ViewPane,
    library: &SkillLibrary,
    open: &Open,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let Target::Skill(folder) = &open.target else {
        return div().into_any_element();
    };
    let header = ui::quick_header("Skills");
    let targets = targets(pane, library);
    let at = targets.iter().position(|target| *target == open.target);
    let (store, local) = found(library, open, folder);
    let (name, description, error) = match (store, local) {
        (Some(skill), _) => (&skill.name, &skill.description, skill.error.as_deref()),
        (None, Some((skill, _))) => (&skill.name, &skill.description, skill.error.as_deref()),
        (None, None) => (&String::new(), &String::new(), None),
    };
    // Made in the order they stand, as text is copied in the order it is made.
    let title = reader::name(name, pane, cx);
    let lead = lead(pane, description, error, cx);
    let said = |words: &str| selection::text(pane, words, cx);
    let facts = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(t.space.s14))
        .gap_y(px(t.space.s6))
        .text_color(c.muted);
    let facts = match (store, local) {
        (Some(skill), _) => facts
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .child(said("tags"))
                    .child(delivery(&skill.tags, said)),
            )
            .child(said(&reaches(skill, library.agents.len()))),
        (None, Some((_, place))) if library.repositories.contains(place) => {
            facts.child(said(&format!("every agent working in {}", place.label)))
        }
        (None, Some((_, place))) => facts.child(said(&format!("every {} agent", place.label))),
        (None, None) => facts,
    }
    // A skill kept without a folder has only its name.
    .when(folder != name, |el| {
        el.child(ui::mono_with(said(folder)).text_color(c.muted))
    });
    // What it is for leads, as beside the list, over what reaches it.
    let card = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s16))
        .children(lead)
        .child(ui::info_card().child(facts));
    reader::render(
        pane,
        header,
        reader::Page {
            back: "Skills".into(),
            name: title,
            at,
            count: targets.len(),
            card,
            text: text(open),
            apart: None,
            frame: None,
        },
        cx,
    )
}

fn reaches(skill: &Skill, agents: usize) -> String {
    match skill.reaches.len() {
        n if n == agents && n > 0 => "reaches every agent".into(),
        0 => "reaches no agent".into(),
        n => format!("reaches {n} agent{}", plural(n)),
    }
}

/// The reader's text for an open skill.
pub(super) fn text(open: &Open) -> reader::Text<'_> {
    match &open.text {
        None => reader::Text::Loading,
        Some(Err(error)) => reader::Text::Failed(error),
        Some(Ok(text)) => reader::Text::Ready(text),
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
    use serde_json::json;
    use sha2::{Digest, Sha256};

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn runtime_skills_shelf_is_searchable_and_read_only_in_both_layouts(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut harness = BoundViewHarness::open_skills(
            View::of(ViewKind::Skills),
            true,
            |core, _| {
                core.route(
                    "GET",
                    "/api/agents",
                    FakeReply::ok(
                        json!({"items":[{"name":"builder","runtime":"claude"},{"name":"other"}]}),
                    ),
                );
                core.route(
                    "GET",
                    "/api/skills/preview/other",
                    FakeReply::refused(404, "not_found", "No preview"),
                );
            },
            cx,
        );
        harness
            .visual
            .simulate_resize(gpui::size(px(1400.), px(1200.)));
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Skills(_))));
        harness.draw();
        harness.draw();
        let shelf = harness.visual.debug_bounds("skills-shelf-Runtime").unwrap();
        harness
            .visual
            .simulate_click(shelf.center(), gpui::Modifiers::none());
        harness.draw();
        assert!(harness.read(|pane, _| pane.split_shown()
            && pane.shelf == Shelf::Runtime
            && pane.targets().is_empty()
            && pane.open.is_none()));
        for selector in [
            "runtime-skill-cli-help-team",
            "runtime-skill-team-style-guide-team",
            "runtime-skill-diagram-helper-team",
            "skill-preview-notice",
            "runtime-coverage",
        ] {
            assert!(
                harness.visual.debug_bounds(selector).is_some(),
                "{selector}"
            );
        }
        let beside = harness.copy_all();
        harness.update(|pane, _, cx| {
            pane.query = "architecture".into();
            cx.notify();
        });
        harness.draw();
        assert!(
            harness
                .visual
                .debug_bounds("runtime-skill-cli-help-team")
                .is_none()
        );
        let row = harness
            .visual
            .debug_bounds("runtime-skill-diagram-helper-team")
            .unwrap();
        harness
            .visual
            .simulate_click(row.center(), gpui::Modifiers::none());
        assert!(harness.read(|pane, _| pane.open.is_none()));
        harness.update(|pane, _, _| pane.query.clear());
        harness
            .visual
            .simulate_resize(gpui::size(px(480.), px(1600.)));
        harness.draw();
        harness.draw();
        assert!(harness.visual.debug_bounds("runtime-coverage").is_some());
        assert!(
            harness
                .visual
                .debug_bounds("runtime-skill-diagram-helper-team")
                .is_some()
        );
        assert!(harness.read(|pane, _| !pane.split_shown() && pane.targets().len() == 2));
        let column = harness.copy_all();
        harness.finish();
        let notices = "Skills sampled from 1 of 2 agents’ previews (at most 32).\n\n\
            remote plugin skills could not be listed while the machine is offline";
        assert_eq!(
            [beside, column],
            [
                format!(
                    "cli-help\n\nclaude\n\nBuilt into the CLI\n\n\
                     Explain built-in CLI workflows.\n\n{notices}"
                ),
                format!("None found.\n\n{notices}"),
            ],
            "copied in the order it stands: side by side, then in one column"
        );
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn runtime_skills_keep_notices_for_empty_and_missing_lists(cx: &mut gpui::TestAppContext) {
        // Omitted `runtime_skills` on a runtime_skills_v1 Core is an empty list;
        // explicit `null` remains unknown.
        for (modern, shape, expect_unknown) in [
            (true, Some(json!([])), false),
            (true, None, false),
            (true, Some(serde_json::Value::Null), true),
            (false, None, false),
        ] {
            let mut harness = BoundViewHarness::open_skills(
                View::of(ViewKind::Skills),
                modern,
                move |core, preview| {
                    core.route(
                        "GET",
                        "/api/agents",
                        FakeReply::ok(json!({"items":[{"name":"builder"}]})),
                    );
                    match shape {
                        None => {
                            preview.as_object_mut().unwrap().remove("runtime_skills");
                        }
                        Some(value) if modern => {
                            preview["runtime_skills"] = value;
                        }
                        Some(_) => {}
                    }
                },
                cx,
            );
            harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Skills(_))));
            harness
                .visual
                .simulate_resize(gpui::size(px(1400.), px(900.)));
            harness.draw();
            harness.draw();
            let shelf = harness.visual.debug_bounds("skills-shelf-Runtime");
            assert_eq!(shelf.is_some(), modern);
            if !modern {
                assert!(harness.read(|pane, _| pane.split_shown() && pane.shelf == Shelf::Shared));
                harness.finish();
                continue;
            }
            harness.update(|pane, _, cx| pane.choose_shelf(Shelf::Runtime, cx));
            harness.draw();
            assert!(
                harness
                    .visual
                    .debug_bounds("skill-preview-notice")
                    .is_some()
            );
            assert_eq!(
                harness.visual.debug_bounds("runtime-unknown").is_some(),
                expect_unknown
            );
            assert!(harness.read(|pane, _| pane.open.is_none() && pane.targets().is_empty()));
            harness.finish();
        }
    }

    #[gpui::test]
    fn skills_view_opens_store_skill_snapshot_in_reader(cx: &mut gpui::TestAppContext) {
        let skill_id = "019a7a3c5d107c2e9b1f3e8d2c4a6b90";
        let content = "---\nname: rust-audit\n---\n# Rust Audit\n\nCheck unsafe blocks.\n";
        let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
        let mut harness = BoundViewHarness::open(
            "skills-reader",
            View::of(ViewKind::Skills),
            move |core| {
                core.route(
                    "GET",
                    "/api/agents",
                    FakeReply::ok(json!({ "items": [{
                        "name": "builder", "tags": ["web"]
                    }] })),
                );
                core.route(
                    "GET",
                    "/api/skills/preview/builder",
                    FakeReply::ok(json!({
                        "tags": [],
                        "skills": [],
                        "repository": [],
                        "user_directories": [],
                        "user": [],
                        "notices": []
                    })),
                );
                core.route(
                    "GET",
                    "/api/skills",
                    // As the service answers: no folders, so no paths.
                    FakeReply::ok(json!({
                        "total": 2,
                        "items": [{
                            "name": "go-lint",
                            "description": "Lint Go modules.",
                            "artifact_id": "019a7a3c5d107c2e9b1f3e8d2c4a6b91",
                            "tags": ["all"],
                            "error": null,
                            "reaches": ["builder"]
                        }, {
                            "name": "rust-audit",
                            "description": "Audit Rust crates for safety.",
                            "artifact_id": skill_id,
                            "tags": ["web", "agent:builder"],
                            "error": null,
                            "reaches": ["builder"]
                        }]
                    })),
                );
                core.route(
                    "GET",
                    &format!("/api/skills/{skill_id}/versions?limit=1"),
                    FakeReply::ok(json!({ "items": [{ "revision_id": "3" }] })),
                );
                core.route(
                    "GET",
                    &format!("/api/skills/{skill_id}/versions/3"),
                    FakeReply::ok(json!({
                        "revision_id": "3",
                        "label": "rev 3",
                        "created_at": "2026-11-10T10:00:00Z",
                        "sha256": digest,
                        "content": content
                    })),
                );
            },
            cx,
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Skills(_))));
        harness.draw();

        let target = harness.read(|pane, _| {
            let Some(Data::Skills(library)) = &pane.data else {
                panic!("expected skills library");
            };
            targets(pane, library)
                .into_iter()
                .find(|target| *target == Target::Skill("rust-audit".into()))
                .expect("rust-audit listed")
        });

        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| pane.open(target, cx));
        harness.drive_until_request(since, "GET", &format!("/api/skills/{skill_id}/versions/3"));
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
        let mut copied = Vec::new();
        for (width, split) in [(1400., true), (480., false)] {
            harness
                .visual
                .simulate_resize(gpui::size(px(width), px(900.)));
            harness.draw();
            harness.draw();
            assert_eq!(harness.read(|pane, _| pane.split_shown()), split);
            copied.push(harness.copy_all());
        }
        harness.finish();
        let purpose = "Audit Rust crates for safety.";
        let text = "Rust Audit\n\nCheck unsafe blocks.";
        assert_eq!(
            copied,
            [
                format!(
                    "rust-audit\n\nLoaded by\n\nweb\n\n1\n\nby name\n\n1\n\n\
                     reaches every agent\n\n{purpose}\n\n{text}"
                ),
                format!(
                    "rust-audit\n\n{purpose}\n\ntags\n\nweb\n\n+1 direct\n\n\
                     reaches every agent\n\n{text}"
                ),
            ],
            "copied in the order it stands: side by side, then in one column"
        );
    }

    /// Whom a skill kept in a folder reaches, and that folder in one column.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_skill_in_a_folder_is_copied_in_the_order_it_stands(cx: &mut gpui::TestAppContext) {
        let repository = "/work/project/.agents/skills/release-notes";
        let user = "/work/person/.claude/skills/personal-notes";
        let mut harness = BoundViewHarness::open_skills(
            View::of(ViewKind::Skills),
            true,
            |core, preview| {
                preview["user"][0]["path"] = json!(user);
                core.route(
                    "GET",
                    "/api/agents",
                    FakeReply::ok(json!({"items":[{"name":"builder","runtime":"claude"}]})),
                );
            },
            cx,
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Skills(_))));
        let copied = [repository, user].map(|folder| {
            harness.update(|pane, _, cx| pane.open(Target::Skill(folder.into()), cx));
            harness.wait_until(|pane, _| pane.open.as_ref().is_some_and(|o| o.text.is_some()));
            harness.copy_both()
        });
        harness.finish();
        let text = "This skill has no provider snapshot available.";
        let (notes, keep) = ("Write the release notes.", "Keep notes.");
        assert_eq!(
            copied,
            [
                [
                    format!(
                        "release-notes\n\nLoaded by\n\nevery agent working in\n\n/work/project\n\n\
                         {notes}\n\n{text}"
                    ),
                    format!(
                        "release-notes\n\n{notes}\n\nevery agent working in /work/project\n\n\
                         {repository}\n\n{text}"
                    ),
                ],
                [
                    format!(
                        "personal-notes\n\nLoaded by\n\nevery agent on\n\nclaude\n\n\
                         {keep}\n\n{text}"
                    ),
                    format!("personal-notes\n\n{keep}\n\nevery claude agent\n\n{user}\n\n{text}"),
                ],
            ],
            "a repository's, then a person's own: side by side, then in one column"
        );
    }

    /// In both layouts, and nothing that is not on the page comes along.
    #[gpui::test]
    fn what_an_empty_list_says_can_be_copied(cx: &mut gpui::TestAppContext) {
        let mut harness = BoundViewHarness::open(
            "skills-empty",
            View::of(ViewKind::Skills),
            |core| {
                core.route(
                    "GET",
                    "/api/agents",
                    FakeReply::ok(json!({ "items": [{ "name": "builder" }, { "name": "other" }] })),
                );
                core.route(
                    "GET",
                    "/api/skills/preview/other",
                    FakeReply::refused(404, "not_found", "No preview"),
                );
                core.route(
                    "GET",
                    "/api/skills",
                    FakeReply::ok(json!({ "total": 0, "items": [] })),
                );
                core.route(
                    "GET",
                    "/api/skills/preview/builder",
                    FakeReply::ok(json!({
                        "tags": [],
                        "skills": [],
                        "repository": [],
                        "user_directories": [],
                        "user": [],
                        "notices": []
                    })),
                );
            },
            cx,
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Skills(_))));
        let mut copied = Vec::new();
        for (width, split) in [(1400., true), (480., false)] {
            harness
                .visual
                .simulate_resize(gpui::size(px(width), px(900.)));
            harness.draw();
            harness.draw();
            assert_eq!(harness.read(|pane, _| pane.split_shown()), split);
            for query in ["", "absent"] {
                harness.update(|pane, _, cx| {
                    pane.query = query.into();
                    cx.notify();
                });
                harness.draw();
                copied.push(harness.copy_all());
            }
        }
        harness.finish();
        assert_eq!(
            copied,
            [
                "None found.",
                "Nothing by that name.",
                "None found.\n\nNone found.\n\nNone found.\n\n\
                 Come with each CLI's plugins; Agent Interface Core does not list them.\n\n\
                 Repository and user-level skills from 1 of 2 agents' previews (at most 32).",
                "Nothing by that name.",
            ],
            "side by side, then in one column: no skills, then none by that name"
        );
    }

    #[gpui::test]
    fn narrow_skills_steps_across_all_shelves_and_syncs_shelf(cx: &mut gpui::TestAppContext) {
        let repo_path = "/tmp/example-repo/.agents/skills/repo-only";
        let mut harness = BoundViewHarness::open(
            "skills-narrow-shelves",
            View::of(ViewKind::Skills),
            move |core| {
                core.route(
                    "GET",
                    "/api/agents",
                    FakeReply::ok(json!({
                        "items": [{ "name": "builder", "runtime": "codex", "repo": "example-repo" }]
                    })),
                );
                core.route(
                    "GET",
                    "/api/skills",
                    FakeReply::ok(json!({
                        "total": 1,
                        "items": [{
                            "name": "shared-one",
                            "description": "Shared skill.",
                            "tags": ["all"],
                            "error": null,
                            "reaches": ["builder"]
                        }]
                    })),
                );
                core.route(
                    "GET",
                    "/api/skills/preview/builder",
                    FakeReply::ok(json!({
                        "tags": ["all"],
                        "skills": [],
                        "repository": [{
                            "name": "repo-only",
                            "description": "Repo skill.",
                            "path": repo_path,
                            "error": null
                        }],
                        "user_directories": [],
                        "user": [],
                        "notices": []
                    })),
                );
            },
            cx,
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Skills(_))));
        harness
            .visual
            .simulate_resize(gpui::size(px(480.0), px(600.0)));
        harness.draw();
        harness.draw();
        harness.update(|pane, _, _| {
            pane.shelf = Shelf::Shared;
        });
        assert!(!harness.read(|pane, _| pane.split_shown()));

        let all_targets = harness.read(|pane, _| {
            let Some(Data::Skills(library)) = &pane.data else {
                panic!("expected skills library");
            };
            targets(pane, library)
        });
        assert_eq!(
            all_targets,
            vec![
                Target::Skill("shared-one".into()),
                Target::Skill(repo_path.into()),
            ]
        );

        // Opening the repository skill with Shared selected updates shelf and
        // lets `[` step back to the Shared skill in narrow mode.
        harness.update(|pane, _, cx| pane.open(Target::Skill(repo_path.into()), cx));
        assert_eq!(harness.read(|pane, _| pane.shelf), Shelf::Repository);
        let prev = gpui::Keystroke::parse("[").unwrap();
        let stepped = harness.update(|pane, window, cx| pane.key(&prev, window, cx));
        assert!(stepped);
        assert_eq!(
            harness.read(|pane, _| pane.open.as_ref().map(|o| o.target.clone())),
            Some(Target::Skill("shared-one".into()))
        );
        assert_eq!(harness.read(|pane, _| pane.shelf), Shelf::Shared);
        harness.finish();
    }
}
