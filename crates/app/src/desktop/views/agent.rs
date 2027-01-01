//! Agent: everything about one agent, in sections drawn inside this pane.
//! Its state and work, its connections, the skills it loads and why each
//! reaches it, what it receives at its next start, and its usage. Choosing a skill or policy reads it here; nothing opens elsewhere.

use std::collections::{BTreeMap, HashSet};

use agent_interface_model::AgentSection;
use agent_interface_roster::{
    Background, Waiting,
    profiles::runs::{Requester, RequesterKind, Run, Runs},
    views::{
        Agent, Instructions, Layer, Loadout, LocalSkill, Process, Reason, Received, RuntimeOrigin,
        RuntimePreview, Scope, Source, SourceKind, Usage, epoch_seconds, now,
    },
};
use gpui::{AnyElement, Context, Div, SharedString, div, prelude::*, px};

use super::selection::{self, Selectable};
use super::{
    Target, ViewPane, ago, ago_now, count, home, line, list, mono, policies, reader, since, skills,
    usage,
};
use crate::desktop::{
    agent_status::{counted, deliveries},
    components::{self as ui, AgentState, Tone},
    design::{colors, tokens},
};

fn held(message: &Received) -> bool {
    matches!(
        message.outcome.as_str(),
        "queued" | "held" | "stored" | "agent_working" | "deferred"
    )
}

pub(super) fn body(pane: &ViewPane, agent: &Agent, cx: &mut Context<ViewPane>) -> AnyElement {
    // A skill or policy opened from the profile's agent card shows in the
    // reader; going back shows the card. Only that card sets this data.
    let header =
        super::header("user", agent.name.clone(), cx).child(ui::badge(agent.runtime.clone()));
    match page(pane, agent, cx) {
        Some(page) => reader::render(pane, header, page, cx),
        None => div()
            .size_full()
            .children(pane.bound_agent.clone())
            .into_any_element(),
    }
}

pub(super) fn label(section: AgentSection) -> &'static str {
    match section {
        AgentSection::Overview => "Overview",
        AgentSection::Connections => "Connections",
        AgentSection::Skills => "Skills",
        AgentSection::Policies => "Policies",
        AgentSection::Usage => "Usage",
    }
}

/// What the shown section's list can open, in its order.
pub(super) fn targets(pane: &ViewPane, agent: &Agent) -> Vec<Target> {
    match pane.section {
        AgentSection::Skills => loaded(&agent.skills)
            .map(|loadout| {
                skill_rows(loadout, &agent.name, &agent.runtime)
                    .into_iter()
                    .flat_map(|(_, rows)| rows)
                    .map(|row| Target::Skill(row.path.to_owned()))
                    .collect()
            })
            .unwrap_or_default(),
        AgentSection::Policies => loaded(&agent.brief)
            .map(|brief| {
                brief
                    .sources
                    .iter()
                    .map(|source| Target::Policy(source.path.to_string()))
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn loaded<'a, T>(part: &'a Option<Result<T, &'static str>>) -> Option<&'a T> {
    part.as_ref().and_then(|part| part.as_ref().ok())
}

/// The open skill or policy as a reader page, when this section lists it.
fn page<'a>(
    pane: &'a ViewPane,
    agent: &'a Agent,
    cx: &Context<ViewPane>,
) -> Option<reader::Page<'a>> {
    let open = pane.open.as_ref()?;
    match &open.target {
        Target::Policy(path) => {
            let brief = loaded(&agent.brief)?;
            let sources: Vec<_> = brief.sources.iter().collect();
            let at = sources
                .iter()
                .position(|source| source.path.as_ref() == path)?;
            Some(policies::page(
                &sources,
                at,
                format!("{}'s brief", agent.name),
                reader::name(&sources[at].name, pane, cx),
                policies::card(pane, sources[at], true, cx),
                true,
            ))
        }
        Target::Skill(folder) => {
            let loadout = loaded(&agent.skills)?;
            let rows: Vec<_> = skill_rows(loadout, &agent.name, &agent.runtime)
                .into_iter()
                .flat_map(|(_, rows)| rows)
                .collect();
            let at = rows.iter().position(|row| row.path == folder)?;
            let row = &rows[at];
            let (t, c) = (tokens(), colors());
            let name = reader::name(row.name, pane, cx);
            let said = |words: &str| selection::text(pane, words, cx);
            let card = ui::info_card()
                .children((!row.description.is_empty()).then(|| {
                    div()
                        .text_color(c.text_2)
                        .child(said(&line(row.description)))
                }))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x(px(t.space.s14))
                        .gap_y(px(t.space.s6))
                        .text_color(c.muted)
                        .child(why(&row.why, said))
                        // A skill kept without a folder has only its name.
                        .when(row.path != row.name, |el| {
                            el.child(ui::mono_with(said(row.path)).text_color(c.muted))
                        }),
                );
            Some(reader::Page {
                back: format!("{} · Skills", agent.name),
                name,
                at: Some(at),
                count: rows.len(),
                card,
                text: skills::text(open),
                apart: None,
                frame: None,
            })
        }
    }
}

/// How a skill reaches the agent, as its row's pill says.
#[derive(Debug, PartialEq, Eq)]
enum Why {
    Store(Option<Reason>),
    Plain(String),
}

/// That as a pill, `said` making its words.
fn why<E: IntoElement>(why: &Why, said: impl Fn(&str) -> E) -> Div {
    match why {
        Why::Store(Some(reason @ Reason::Tag(_))) => ui::tag_with(said(&reason.label()), Tone::Tag),
        Why::Store(Some(reason)) => ui::tag_with(said(&reason.label()), Tone::Plain),
        Why::Store(None) => ui::tag_with(said("linked"), Tone::Quiet),
        Why::Plain(label) => ui::tag_with(said(label), Tone::Plain),
    }
}

struct SkillRow<'a> {
    name: &'a str,
    description: &'a str,
    error: Option<&'a str>,
    path: &'a str,
    why: Why,
}

/// The agent's skills by source, with each group's heading and note:
/// the store, user-level, repository.
fn skill_rows<'a>(
    loadout: &'a Loadout,
    agent_name: &str,
    runtime: &str,
) -> Vec<((&'static str, String), Vec<SkillRow<'a>>)> {
    let store = loadout
        .skills
        .iter()
        .map(|skill| SkillRow {
            name: &skill.name,
            description: &skill.description,
            error: skill.error.as_deref(),
            path: &skill.path,
            why: Why::Store(Reason::of(&skill.tags, agent_name, &loadout.tags)),
        })
        .collect();
    fn local<'a>(skills: &'a [LocalSkill], label: &str) -> Vec<SkillRow<'a>> {
        skills
            .iter()
            .map(|skill| SkillRow {
                name: &skill.name,
                description: &skill.description,
                error: skill.error.as_deref(),
                path: &skill.path,
                why: Why::Plain(label.to_owned()),
            })
            .collect()
    }
    vec![
        (
            (
                "SHARED STORE",
                format!(
                    "{}, chosen by its tags",
                    loadout.store.clone().unwrap_or_default()
                ),
            ),
            store,
        ),
        (
            ("USER-LEVEL", loadout.user_directories.join(" · ")),
            local(&loadout.user, runtime),
        ),
        (
            ("REPOSITORY", String::new()),
            local(&loadout.repository, "repository"),
        ),
    ]
}

fn section_state(message: &'static str, color: gpui::Rgba) -> AnyElement {
    let t = tokens();
    list("agent-section-state")
        .child(
            ui::text(
                div()
                    .px(px(t.space.s10))
                    .py(px(t.space.s10))
                    .text_color(color),
                &t.text.body,
            )
            .child(message),
        )
        .into_any_element()
}

fn waiting(text: &'static str) -> AnyElement {
    section_state(text, colors().muted)
}

fn failed(error: &'static str) -> AnyElement {
    section_state(error, colors().attention_text)
}

/// Rows open in the reader through `open`.
pub(super) fn skills_section<V: 'static>(
    agent: &Agent,
    cx: &mut Context<V>,
    open: fn(&mut V, Target, &mut Context<V>),
) -> AnyElement {
    let loadout = match &agent.skills {
        None => return waiting("Reading the skills its next launch links…"),
        Some(Err(error)) => return failed(error),
        Some(Ok(loadout)) => loadout,
    };
    let c = colors();
    let groups = skill_rows(loadout, &agent.name, &agent.runtime);
    let total: usize = groups.iter().map(|(_, rows)| rows.len()).sum();
    let summary = match &loadout.runtime_skills {
        RuntimePreview::Unsupported => format!(
            "{total} skill{} load for {}.",
            if total == 1 { "" } else { "s" },
            agent.name
        ),
        _ => format!(
            "Skills preview for {}’s next start in {}.",
            agent.name, agent.runtime
        ),
    };
    let mut column = div().child(ui::group_note(summary));
    let mut at = 0;
    for ((heading, note), group) in groups {
        let (title, note) = match heading {
            "SHARED STORE" => ("Shared skills", home(&note)),
            "USER-LEVEL" => (
                "User-level skills",
                format!("in {}, for every {} agent", home(&note), agent.runtime),
            ),
            _ => (
                "Repository skills",
                if group.is_empty() {
                    "its directory has none".to_owned()
                } else {
                    format!("in {}", home(&agent.dir))
                },
            ),
        };
        column = column.child(ui::group_title(title, note));
        if group.is_empty() {
            continue;
        }
        let mut card = ui::group_card();
        for (index, row) in group.into_iter().enumerate() {
            at += 1;
            let target = Target::Skill(row.path.to_owned());
            card = card.child(
                ui::group_row(
                    SharedString::from(format!("agent-skill-{at}")),
                    index == 0,
                    None,
                    row.name.to_owned(),
                    match row.error {
                        Some(error) => div().text_color(c.attention_text).child(line(error)),
                        None => div().child(self::why(&row.why, str::to_owned)),
                    },
                )
                .on_click(cx.listener(move |host, _, _, cx| open(host, target.clone(), cx))),
            );
        }
        column = column.child(card);
    }
    match &loadout.runtime_skills {
        RuntimePreview::Unsupported => {
            column = column.child(
                ui::group_title(
                    "Plugin skills",
                    format!(
                        "Loaded by {} itself; Agent Interface Core does not list them.",
                        agent.runtime
                    ),
                )
                .debug_selector(|| "legacy-plugin-note".into()),
            );
        }
        RuntimePreview::Unknown => {
            column = column.child(ui::group_note(
                "Runtime skills: not known for this preview.",
            ))
        }
        RuntimePreview::Listed(entries) => {
            let mut sources = BTreeMap::new();
            for skill in entries {
                sources
                    .entry(skill.origin)
                    .or_insert_with(Vec::new)
                    .push(skill);
            }
            for (origin, group) in sources {
                let mut card = ui::group_card();
                for (index, skill) in group.into_iter().enumerate() {
                    let state = match (origin, skill.suppressed) {
                        (RuntimeOrigin::Unknown, _) | (_, None) => "Not known",
                        (_, Some(true)) => "Suppressed",
                        (_, Some(false)) => "Will load",
                    };
                    card = card.child(skills::runtime_row(
                        &skill.name,
                        &skill.description,
                        Some(state),
                        index == 0,
                    ));
                }
                column = column
                    .child(ui::group_title(
                        skills::runtime_source(origin),
                        "At the next start",
                    ))
                    .child(card);
            }
        }
    }
    if !loadout.notices.is_empty() && !matches!(loadout.runtime_skills, RuntimePreview::Unsupported)
    {
        column = column.child(ui::group_title("Preview notices", ""));
    }
    for notice in &loadout.notices {
        column = column.child(skills::preview_notice(notice));
    }
    ui::grouped_page("agent-skills", column).into_any_element()
}

/// The group a source of a brief belongs to: what it is, and for a policy
/// the widest of the scopes that give it, which is the layer the service
/// composes it in.
fn group(source: &Source) -> (&'static str, &'static str) {
    match source.kind {
        SourceKind::Base => ("Base brief", "every agent starts with it"),
        SourceKind::Setup => (
            "Setup brief",
            "what a new profile's first agent starts with",
        ),
        SourceKind::Amendment => (
            "Amendments",
            "for one runtime or one model; one for another is listed and not applied",
        ),
        SourceKind::Unknown => (
            "Other texts",
            "of a kind this version of the app does not know",
        ),
        SourceKind::Policy => match Scope::all_of(source).iter().map(Scope::layer).min() {
            Some(Layer::Global) | None => (
                "For every agent",
                "given to all agents, or to all outside a swarm",
            ),
            Some(Layer::Role) => ("For its role", "given to the agents with its role"),
            Some(Layer::Swarm) => ("For its swarm", "given to the agents of a swarm"),
            Some(Layer::SwarmRole) => ("For its swarm role", "given to its role in the swarm"),
            Some(Layer::Tag) => ("For its tags", "from the tags it carries"),
        },
    }
}

/// Rows open in the reader through `open`.
pub(super) fn policies_section<V: 'static>(
    agent: &Agent,
    cx: &mut Context<V>,
    open: fn(&mut V, Target, &mut Context<V>),
) -> AnyElement {
    let brief: &Instructions = match &agent.brief {
        None => return waiting("Reading what it receives at its next start…"),
        Some(Err(error)) => return failed(error),
        Some(Ok(brief)) => brief,
    };
    let mut column = div().children(
        (brief.size.tokens > 0)
            .then(|| ui::group_note(format!("About {} tokens in all.", count(brief.size.tokens)))),
    );
    if !brief.enabled {
        column = column.child(ui::group_note(
            "Agent Interface Core does not inject a brief into this agent.",
        ));
    }
    let mut card: Option<(Div, bool)> = None;
    let mut previous = "";
    for (at, source) in brief.sources.iter().enumerate() {
        let (heading, note) = group(source);
        if heading != previous {
            if let Some((done, _)) = card.take() {
                column = column.child(done);
            }
            column = column.child(ui::group_title(heading, note));
            card = Some((ui::group_card(), true));
            previous = heading;
        }
        let path = source.path.to_string();
        let Some((mut current, first)) = card.take() else {
            continue;
        };
        current = current.child(
            ui::group_row(
                SharedString::from(format!("agent-policy-{at}")),
                first,
                Some(ui::number_tile((at + 1).to_string()).into_any_element()),
                source.name.to_string(),
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens().space.s8))
                    .child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(policies::title(source)),
                    )
                    .child(policies::scope(source, str::to_owned))
                    // Said in words, not by the faded row alone.
                    .when(!source.applied, |facts| {
                        facts.child(ui::tag("not applied", Tone::Quiet))
                    })
                    .when(source.size.tokens > 0, |facts| {
                        facts.child(format!("{} tokens", count(source.size.tokens)))
                    }),
            )
            .when(!source.applied, |el| el.opacity(0.45))
            .on_click(
                cx.listener(move |host, _, _, cx| open(host, Target::Policy(path.clone()), cx)),
            ),
        );
        card = Some((current, false));
    }
    if let Some((done, _)) = card {
        column = column.child(done);
    }
    for notice in &brief.notices {
        column = column.child(ui::group_note(notice.clone()));
    }
    ui::grouped_page("agent-policies", column).into_any_element()
}

pub(super) fn usage_section<V: Selectable>(view: &V, agent: &Agent, cx: &Context<V>) -> AnyElement {
    let usage: &Usage = match &agent.usage {
        None => return waiting("Reading its usage…"),
        Some(Err(error)) => return failed(error),
        Some(Ok(usage)) => usage,
    };
    let (t, c) = (tokens(), colors());
    let mut models: Vec<&str> = Vec::new();
    for model in usage.sessions.iter().flat_map(|session| &session.models) {
        if !models.contains(&model.as_str()) {
            models.push(model);
        }
    }
    let sessions = usage.sessions.len();
    let headline = div()
        .flex()
        .flex_shrink_0()
        .items_baseline()
        .gap(px(t.space.s12))
        .child(ui::text(div(), &t.text.figure).child(selection::text(
            view,
            &count(usage.totals.total),
            cx,
        )))
        .child(
            ui::text(div().flex_1().min_w_0().text_color(c.muted), &t.text.body).child(format!(
                "tokens in the last 24 h, {sessions} CLI session{}{}{}",
                if sessions == 1 { "" } else { "s" },
                // The team read stops at its limit; say so rather than claim a total.
                if usage.more {
                    " among the team's first 1000 sessions"
                } else {
                    ""
                },
                if models.is_empty() {
                    String::new()
                } else {
                    format!(", {}", models.join(", "))
                }
            )),
        )
        .child(usage::coverage(&usage.coverage));
    let mut list = list("agent-usage")
        .px(px(t.space.s18))
        .py(px(t.space.s16))
        .gap(px(t.space.s16))
        .child(headline)
        .child(usage::breakdown(usage.totals))
        .child(ui::view_heading("SESSIONS", "newest first").px(px(0.0)));
    let mut ordered: Vec<_> = usage.sessions.iter().collect();
    ordered.sort_by(|a, b| b.first_seen.cmp(&a.first_seen));
    for session in ordered {
        let short: String = session.id.chars().take(6).collect();
        let kind = if session.parent.is_some() {
            "subagent"
        } else if session.current {
            "current"
        } else {
            "ended"
        };
        list = list.child(
            ui::text(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s12))
                    .h(px(t.size.row))
                    .text_color(c.muted),
                &t.text.status,
            )
            .child(ui::mono_with(selection::text(view, &short, cx)).text_color(c.text))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(format!(
                        "{kind} · started {} ago · {}",
                        since(agent_interface_roster::views::epoch_seconds(
                            &session.first_seen
                        )),
                        session.models.join(", ")
                    )),
            )
            .child(
                ui::mono_with(selection::text(view, &count(session.tokens.total), cx))
                    .text_color(c.text_2),
            )
            .child(usage::coverage(&session.coverage)),
        );
    }
    if usage.sessions.is_empty() {
        list = list.child(ui::text(div().text_color(c.muted), &t.text.body).child(
            match usage.unmeasured.first() {
                Some(unmeasured) => format!("No readable record: {}.", unmeasured.reason),
                None if usage.more => {
                    "None among the team's first 1000 sessions in the last 24 h.".into()
                }
                None => "No sessions in the last 24 h.".into(),
            },
        ));
    }
    list.into_any_element()
}

pub(super) fn tab(id: SharedString, label: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s4 + 1.0))
            .h(px(t.size.row))
            .px(px(t.space.s10))
            .border_b(px(t.size.focus_ring))
            .border_color(if on {
                c.accent
            } else {
                gpui::transparent_black().into()
            })
            .text_color(if on { c.text } else { c.muted })
            .cursor_pointer()
            .hover(|el| el.text_color(colors().text)),
        &t.text.row,
    )
    .when(on, |el| el.font_weight(t.text.row_selected.weight()))
    .child(label)
}

/// Where asking a run to stop has got to, by the run's ID.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum RunStop {
    #[default]
    None,
    /// The person chose Stop and has yet to confirm it.
    Confirming(String),
    /// Confirmed, and being sent.
    Asking(String),
}

/// What the person did with a run's Stop.
pub(super) enum StopStep {
    Ask(String),
    Confirm(String),
    Keep,
}

/// What the Background rows offer for runs.
pub(super) struct RunActions<'a, V> {
    /// Opens a run's view, for each run whose view lasts.
    pub open_view: fn(&mut V, String, &mut Context<V>),
    /// Takes a step in asking an active run to stop.
    pub stop: fn(&mut V, StopStep, &mut Context<V>),
    pub stopping: &'a RunStop,
    /// Runs already asked to stop from here.
    pub sent: &'a HashSet<String>,
}

/// What the box over a waiting or blocked agent's facts says.
#[derive(Debug, PartialEq)]
struct Attention {
    title: &'static str,
    note: String,
    said: Option<String>,
    source: &'static str,
}

/// Only an agent waiting for a person asked something. A blocked one was
/// stopped by its CLI or provider, so its box gives that reason instead.
fn attention(agent: &Agent, state: AgentState, age: Option<f64>) -> Option<Attention> {
    let given = |text: &Option<String>| {
        text.as_deref()
            .map(line)
            .filter(|text| !text.trim().is_empty())
    };
    match state {
        AgentState::NeedsYou => Some(Attention {
            title: "It asked you a question",
            note: match age {
                Some(age) => format!(
                    "{} ago · it does nothing more until someone answers in its terminal",
                    ago_now(age)
                ),
                // An unknown age says nothing of when.
                None => "It does nothing more until someone answers in its terminal".into(),
            },
            said: agent.last_message.clone(),
            source: "From its last reply, as its hook reported it.",
        }),
        AgentState::Blocked => {
            let said = given(&agent.detail)
                .or_else(|| given(&agent.reason).map(|reason| reason.replace('_', " ")));
            Some(Attention {
                title: "It is blocked",
                note: age
                    .map(|age| format!("for {}", ago_now(age)))
                    .unwrap_or_default(),
                source: if said.is_some() {
                    "The reason its CLI reported."
                } else {
                    "No reason was reported. Its terminal may show more."
                },
                said,
            })
        }
        _ => None,
    }
}

/// `state` is the agent's state as the pane's header shows it: the card's
/// details apply only while it is the state they were read with. `runs` are
/// the agent's from its profile's roster.
pub(super) fn overview<V: Selectable>(
    view: &V,
    agent: &Agent,
    state: AgentState,
    runs: &Runs,
    machine_label: Option<String>,
    cx: &mut Context<V>,
    actions: RunActions<V>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let matching = state == AgentState::from_runtime(&agent.state);
    // Since when, so the label clock ages it between reads.
    let age = matching
        .then_some(agent.state_began)
        .flatten()
        .map(|began| now() as f64 - began);
    let stale_evidence = (matching
        && crate::desktop::agent_status::draws_evidence(agent.state_source.as_deref(), state))
    .then(|| {
        crate::desktop::agent_status::stale_note(&agent.evidence)
            .unwrap_or_else(|| "State report is stale.".into())
    });
    let mut body = list("agent-overview")
        .px(px(t.space.s18))
        .py(px(t.space.s16))
        .gap(px(t.space.s16));
    if let Some(stale) = &stale_evidence {
        body = body.child(
            ui::text(div().text_color(c.attention_text), &t.text.body).child(selection::text(
                view,
                &format!("Stale state · {}", line(stale)),
                cx,
            )),
        );
    }
    if matching && let Some(attention) = attention(agent, state, age) {
        body = body.child(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s10))
                .p(px(t.space.s14))
                .rounded(px(t.radius.pane))
                .bg(c.attention_soft)
                .border(px(t.size.hairline))
                .border_color(c.attention)
                .child(
                    // In a narrow card the sentence goes under the title and
                    // wraps there, inside the box.
                    ui::text(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_x(px(t.space.s8))
                            .gap_y(px(t.space.s2)),
                        &t.text.body,
                    )
                    .child(
                        div()
                            .text_color(c.attention_text)
                            .font_weight(t.text.label.weight())
                            .child(attention.title),
                    )
                    .child(div().min_w_0().text_color(c.muted).child(attention.note)),
                )
                .children(attention.said.map(|said| {
                    ui::text(div().text_color(c.text), &t.text.doc_body)
                        .child(selection::text(view, &said, cx))
                }))
                .child(ui::text(div().text_color(c.muted), &t.text.meta).child(attention.source)),
        );
    } else if matching && let Some(detail) = &agent.detail {
        body = body.child(
            ui::text(div().text_color(c.attention_text), &t.text.body).child(selection::text(
                view,
                &line(detail),
                cx,
            )),
        );
    }
    let working = match (agent.current_issue, &agent.current_repo) {
        (Some(issue), Some(repo)) => format!("{repo}#{issue}"),
        (Some(issue), None) => format!("#{issue}"),
        _ => "nothing reported".into(),
    };
    let mut tags = div().flex().gap(px(t.space.s4));
    for tag in &agent.tags {
        tags = tags.child(ui::pill(tag.clone()));
    }
    if agent.tags.is_empty() {
        tags = tags.child(mono("none"));
    }
    let waiting = agent.waiting.as_ref().map(|waiting| {
        ui::fact(
            "Waiting on",
            div().child(selection::text(view, &waits(waiting, now() as f64), cx)),
        )
    });
    let queue = deliveries(
        agent.held_queue.as_ref(),
        agent.queued,
        agent.delivery.as_deref(),
    )
    .map(|text| ui::fact("Deliveries", selection::text(view, &text, cx)));
    body = body.child(
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .child(ui::fact(
                "CLI and model",
                // The CLI keeps its width; a long model gives way to it.
                div()
                    .flex()
                    .child(
                        ui::mono_with(selection::text(view, &agent.runtime, cx))
                            .flex_shrink_0()
                            .text_color(c.text),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c.muted)
                            .child(selection::text(
                                view,
                                &format!(
                                    " · {}",
                                    model_label(
                                        agent.model.as_deref(),
                                        agent.model_source.as_deref()
                                    )
                                ),
                                cx,
                            )),
                    ),
            ))
            .children(
                mode_fact(agent)
                    .map(|mode| ui::fact("Mode", div().child(selection::text(view, mode, cx)))),
            )
            .children(machine_label.map(|machine| {
                ui::fact("Machine", div().child(selection::text(view, &machine, cx)))
            }))
            .child(ui::fact(
                "Directory",
                ui::mono_with(selection::text(view, &agent.dir, cx)),
            ))
            .child(ui::fact(
                "Watches",
                ui::mono_with(selection::text(
                    view,
                    &if agent.watches.is_empty() {
                        "nothing".into()
                    } else {
                        agent.watches.join(" · ")
                    },
                    cx,
                )),
            ))
            .child(ui::fact("Tags", tags))
            .child(ui::fact(
                "Working on",
                ui::mono_with(selection::text(view, &working, cx)),
            ))
            .children(waiting)
            .children(queue)
            .child(ui::fact(
                "In this state",
                div().child(
                    age.map(ago_now)
                        .map(|age| format!("for {age}"))
                        .unwrap_or_else(|| "unknown".into()),
                ),
            )),
    );
    let holding: Vec<_> = agent.received.iter().filter(|m| held(m)).collect();
    body = body.child(messages(
        view,
        cx,
        &format!("HELD FOR IT · {}", holding.len()),
        "delivered once it is free",
        &holding,
    ));
    let recent: Vec<_> = agent.received.iter().filter(|m| !held(m)).collect();
    body = body.child(messages(
        view,
        cx,
        &format!("RECENT DELIVERIES · {}", recent.len()),
        "newest first",
        &recent,
    ));
    body = body.children(background(view, agent, runs, cx, actions));
    body.into_any_element()
}

/// Finished runs the Background section lists.
const FINISHED_SHOWN: usize = 5;

/// What an agent waits on, why and for how long, on one line.
fn waits(waiting: &Waiting, now: f64) -> String {
    let mut parts = vec![match &waiting.on_agent {
        Some(agent) => format!("{} {agent}", waiting.on),
        None => waiting.on.clone(),
    }];
    parts.extend(waiting.reason.clone().filter(|reason| !reason.is_empty()));
    let since = age(waiting.since.as_deref(), now);
    if !since.is_empty() {
        parts.push(format!("for {since}"));
    }
    line(&parts.join(" · "))
}

/// How long before `now` an RFC 3339 time was; empty when it doesn't parse.
fn age(at: Option<&str>, now: f64) -> String {
    at.and_then(epoch_seconds)
        .map(|at| ago_now(now - at))
        .unwrap_or_default()
}

/// One row of the Background section: what it is, a time, its result, which
/// always shows, and the rest, which gives way first.
#[derive(Debug, PartialEq)]
struct Work {
    what: String,
    when: String,
    result: String,
    text: String,
    /// The session showing a run's output, while it lasts.
    view: Option<String>,
    /// The ID of an active run nobody has asked to stop yet.
    stoppable: Option<String>,
}

/// Who asked for a stop, as a row says it.
fn requester(by: Option<&Requester>) -> String {
    let name = by
        .and_then(|by| by.name.clone())
        .filter(|name| !name.is_empty());
    match by.map(|by| by.kind) {
        Some(RequesterKind::Owner) => "you".into(),
        Some(RequesterKind::System) => "Agent Interface Core".into(),
        Some(RequesterKind::Agent) => name.unwrap_or_else(|| "an agent".into()),
        _ => name.unwrap_or_else(|| "someone".into()),
    }
}

fn has_rfc3339(value: &Option<String>) -> bool {
    value
        .as_deref()
        .is_some_and(|at| chrono::DateTime::parse_from_rfc3339(at).is_ok())
}

/// What a row says of a stop asked for: only a confirmed stop stopped the
/// run; an ended run without one ended on its own.
fn stop_words(run: &Run) -> Option<String> {
    if !has_rfc3339(&run.stop_requested_at) {
        return None;
    }
    let by = requester(run.stop_requested_by.as_ref());
    Some(
        if run.state == "cancelled" && has_rfc3339(&run.stop_confirmed_at) {
            format!("stopped by {by}")
        } else {
            format!("stop requested by {by}")
        },
    )
}

/// What the card says once a stop was asked for.
pub(super) fn stop_notice(stopped: &agent_interface_roster::profiles::runs::Stopped) -> String {
    use agent_interface_roster::profiles::runs::Stopped;
    match stopped {
        Stopped::Accepted(run) if matches!(run.state.as_str(), "queued" | "running") => {
            format!("Asked {} to stop.", line(&run.label))
        }
        Stopped::Accepted(run)
            if run.state == "cancelled" && has_rfc3339(&run.stop_confirmed_at) =>
        {
            format!("Withdrew {}.", line(&run.label))
        }
        Stopped::Accepted(run) => {
            format!("Couldn't confirm whether {} stopped.", line(&run.label))
        }
        Stopped::Ended(run) => format!("{} had already ended.", line(&run.label)),
    }
}

/// A run's label, what a queued run waits on, and its last progress line.
fn described(run: &Run) -> String {
    let mut parts = vec![run.label.clone()];
    parts.extend(run.waiting_on.as_ref().map(|on| format!("waits on {on}")));
    parts.extend(run.progress.clone());
    line(&parts.join(" · "))
}

/// A queued or running run, with how long it has queued or run.
fn active(run: &Run, now: f64) -> Work {
    let since = if run.state == "queued" {
        &run.queued_at
    } else {
        &run.started_at
    };
    let result = match stop_words(run) {
        Some(words) => format!("stopping · {words}"),
        None => run.state.clone(),
    };
    Work {
        what: run.kind.clone(),
        when: age(since.as_deref(), now),
        result: line(&result),
        text: described(run),
        view: run.view().map(str::to_owned),
        stoppable: (!has_rfc3339(&run.stop_requested_at)).then(|| run.run_id.clone()),
    }
}

/// A run that ended, with when it ended and how long it ran.
fn ended(run: &Run, now: f64) -> Work {
    let mut result = vec![run.state.clone()];
    result.extend(run.exit_code.map(|code| format!("exit {code}")));
    result.extend(stop_words(run));
    let time = |at: &Option<String>| at.as_deref().and_then(epoch_seconds);
    if let (Some(start), Some(end)) = (time(&run.started_at), time(&run.finished_at)) {
        result.push(format!("ran {}", ago(end - start)));
    }
    Work {
        what: run.kind.clone(),
        when: age(run.finished_at.as_deref(), now),
        result: line(&result.join(" · ")),
        text: described(run),
        view: run.view().map(str::to_owned),
        stoppable: None,
    }
}

fn process(process: &Process, now: f64) -> Work {
    Work {
        what: format!("pid {}", process.pid),
        when: age(process.started_at.as_deref(), now),
        result: String::new(),
        text: line(&process.command),
        view: None,
        stoppable: None,
    }
}

/// The Background section's rows: active runs, the latest finished ones, then
/// processes.
fn background_rows(agent: &Agent, runs: &Runs, now: f64) -> Vec<Work> {
    runs.active()
        .iter()
        .map(|run| active(run, now))
        .chain(
            runs.finished()
                .iter()
                .take(FINISHED_SHOWN)
                .map(|run| ended(run, now)),
        )
        .chain(agent.processes.iter().map(|each| process(each, now)))
        .collect()
}

/// What the counts say when there are no rows to list. The counts come with
/// the card's own read and the runs with the roster's, so counts without rows
/// are runs not read yet.
fn quiet(counts: Background) -> String {
    if counts == Background::default() {
        return "Nothing runs in the background.".into();
    }
    let processes = match counts.processes {
        0 => None,
        1 => Some("1 process".to_owned()),
        many => Some(format!("{many} processes")),
    };
    counted(counts.running, counts.queued, ", ")
        .into_iter()
        .chain(processes)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The line above the Background rows: with no rows, what the counts say;
/// with fewer active runs listed than the counts report, the running and
/// queued counts, since the list has not caught up or isn't shown.
fn reported(counts: Background, rows: usize, active: usize) -> Option<String> {
    if rows == 0 {
        return Some(quiet(counts));
    }
    if counts.running.saturating_add(counts.queued) > active as u64 {
        return counted(counts.running, counts.queued, ", ");
    }
    None
}

/// What the agent runs in the background; nothing for a service that doesn't
/// report it.
fn background<V: Selectable>(
    view: &V,
    agent: &Agent,
    runs: &Runs,
    cx: &mut Context<V>,
    actions: RunActions<V>,
) -> Option<gpui::Div> {
    let counts = agent.background?;
    let (t, c) = (tokens(), colors());
    let mut section = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(t.space.s4))
        .child(ui::view_heading("BACKGROUND", "finished ones since this app opened").px(px(0.0)));
    let rows = background_rows(agent, runs, now() as f64);
    if let Some(said) = reported(counts, rows.len(), runs.active().len()) {
        section = section.child(
            ui::text(div().text_color(c.muted), &t.text.status)
                .child(selection::text(view, &said, cx)),
        );
    }
    for row in rows {
        section = section.child(
            ui::text(
                div().flex().items_baseline().gap(px(t.space.s10)),
                &t.text.status,
            )
            .child(
                mono(row.what)
                    .flex_shrink_0()
                    .w(px(t.size.fact_label))
                    .text_color(c.muted),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(c.text_2)
                    .child(selection::text(view, &row.when, cx)),
            )
            .when(!row.result.is_empty(), |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_color(c.text_2)
                        .child(selection::text(view, &row.result, cx)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c.muted)
                    .child(selection::text(view, &row.text, cx)),
            )
            .when_some(row.view, |el, view| {
                let open = actions.open_view;
                el.child(
                    ui::link(div().id(SharedString::from(format!("run-view-{view}"))))
                        .child("View")
                        .on_click(cx.listener(move |card, _, _, cx| open(card, view.clone(), cx))),
                )
            })
            .when_some(row.stoppable, |el, id| {
                let sent = actions.sent.contains(&id);
                el.children(stop_control(id, sent, actions.stopping, actions.stop, cx))
            }),
        );
    }
    Some(section)
}

/// An active run's Stop, which asks for a confirm in the row before it is
/// sent.
fn stop_control<V: 'static>(
    id: String,
    sent: bool,
    stopping: &RunStop,
    stop: fn(&mut V, StopStep, &mut Context<V>),
    cx: &mut Context<V>,
) -> Vec<gpui::Stateful<Div>> {
    let c = colors();
    let link = |label: &'static str, step: fn(String) -> StopStep| {
        let id = id.clone();
        ui::link(div().id(SharedString::from(format!("run-stop-{label}-{id}"))))
            .child(label)
            .on_click(cx.listener(move |card, _, _, cx| stop(card, step(id.clone()), cx)))
    };
    match stopping {
        RunStop::Confirming(run) if *run == id => vec![
            link("Stop run", StopStep::Confirm).text_color(c.attention_text),
            link("Keep", |_| StopStep::Keep),
        ],
        RunStop::Asking(run) if *run == id => vec![stopping_word(&id)],
        _ if sent => vec![stopping_word(&id)],
        _ => vec![link("Stop", StopStep::Ask)],
    }
}

fn stopping_word(id: &str) -> gpui::Stateful<Div> {
    ui::text(
        div().id(SharedString::from(format!("run-stopping-{id}"))),
        &tokens().text.status,
    )
    .flex_shrink_0()
    .text_color(colors().muted)
    .child("Stopping…")
}

fn messages<V: Selectable>(
    view: &V,
    cx: &Context<V>,
    label: &str,
    note: &'static str,
    messages: &[&Received],
) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let mut section = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(t.space.s4))
        .child(ui::view_heading(label.to_owned(), note).px(px(0.0)));
    if messages.is_empty() {
        section =
            section.child(ui::text(div().text_color(c.muted), &t.text.status).child("nothing"));
    }
    for message in messages {
        section = section.child(
            ui::text(
                div().flex().items_baseline().gap(px(t.space.s10)),
                &t.text.status,
            )
            .child(
                mono(message.kind.replace('_', " "))
                    .flex_shrink_0()
                    .w(px(t.size.fact_label))
                    .text_color(c.muted),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(c.text_2)
                    .child(since(message.at)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c.muted)
                    .child(selection::text(view, &line(&message.preview), cx)),
            ),
        );
    }
    section
}

pub(super) fn connections<V: Selectable>(view: &V, agent: &Agent, cx: &Context<V>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let card = |title: &'static str, state: String, main: String, sub: String| {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .p(px(t.space.s12))
            .rounded(px(t.radius.slot))
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .child(
                ui::text(
                    div().flex().items_center().text_color(c.muted),
                    &t.text.label,
                )
                .child(title)
                .child(div().flex_1())
                .child(
                    ui::text(div().text_color(c.ok), &t.text.meta)
                        .child(selection::text(view, &state, cx)),
                ),
            )
            .child(
                ui::text(div().text_color(c.text), &t.text.body)
                    .child(selection::text(view, &main, cx)),
            )
            .when(!sub.is_empty(), |card| {
                card.child(
                    ui::text(div().text_color(c.muted), &t.text.meta)
                        .child(selection::text(view, &sub, cx)),
                )
            })
    };
    let github = card(
        "GITHUB",
        if agent.watches.is_empty() {
            String::new()
        } else {
            "watching".into()
        },
        match (agent.watches.len(), agent.repo.is_empty()) {
            (0, true) => "Watches nothing, owns no repository".into(),
            (n, true) => format!("Watches {n} repositories, owns none"),
            (n, false) => format!("Owns {}, watches {n}", agent.repo),
        },
        format!("Issues labelled for:{} reach its queue.", agent.name),
    );
    let sources = card(
        "SOURCES",
        format!(
            "{} filter{}",
            agent.subscriptions.len(),
            if agent.subscriptions.len() == 1 {
                ""
            } else {
                "s"
            }
        ),
        if agent.subscriptions.is_empty() {
            "No subscriptions".into()
        } else {
            agent
                .subscriptions
                .iter()
                .map(|s| format!("{} · {}", s.source, s.filter))
                .collect::<Vec<_>>()
                .join(", ")
        },
        agent
            .subscriptions
            .first()
            .map(|s| format!("Priority {}.", s.priority))
            .unwrap_or_default(),
    );
    list("agent-connections")
        .px(px(t.space.s18))
        .py(px(t.space.s14))
        .gap(px(t.space.s16))
        .child(div().flex_shrink_0().flex().flex_col().child(
            ui::view_heading("MCP SERVERS", "not served by Agent Interface Core yet").px(px(0.0)),
        ))
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .gap(px(t.space.s10))
                .child(github)
                .child(sources),
        )
        .into_any_element()
}

/// How the agent is confined, for its card: the mode of its running
/// session and the one that waits for its restart, else the one that holds
/// now. Nothing when the service names no mode this version knows.
fn mode_fact(agent: &agent_interface_roster::views::Agent) -> Option<&'static str> {
    use agent_interface_roster::profiles::access::{Confinement, Mode};
    let confinement = Confinement {
        next: agent.mode,
        live: agent.live_mode,
        pending: agent.mode_pending_until_restart,
    };
    crate::desktop::agent_status::waiting_mode(confinement).or(match confinement.now()? {
        Mode::Sandboxed => Some("Sandboxed"),
        Mode::Unsandboxed => Some("Unsandboxed"),
        Mode::Unknown => None,
    })
}

fn model_label(model: Option<&str>, source: Option<&str>) -> String {
    match (model, source) {
        (Some(model), Some("observed")) => format!("{model} (reported by the runtime)"),
        (Some(model), Some("configured")) => format!("{model} (configured)"),
        (Some(model), Some("runtime_default")) => format!("{model} (runtime default)"),
        (Some(model), _) => model.into(),
        (None, Some("runtime_default")) => "its default model".into(),
        (None, _) => "model unknown".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_roster::profiles::runs::Stopped;

    fn run(fixture: &str) -> Run {
        serde_json::from_str(fixture).unwrap()
    }
    const PENDING: &str =
        include_str!("../../../../roster/src/profiles/runs/fixtures/run-stop-pending.json");
    const CONFIRMED: &str =
        include_str!("../../../../roster/src/profiles/runs/fixtures/run-stop-confirmed.json");
    const UNCONFIRMED: &str =
        include_str!("../../../../roster/src/profiles/runs/fixtures/run-stop-unconfirmed.json");
    const WITHDRAWN: &str =
        include_str!("../../../../roster/src/profiles/runs/fixtures/run-stop-withdrawn.json");

    #[test]
    fn rows_say_who_asked_and_only_a_confirmed_stop_stopped_the_run() {
        let pending = run(PENDING);
        let row = active(&pending, 0.0);
        assert_eq!(row.result, "stopping · stop requested by builder");
        assert_eq!(row.stoppable, None);

        let mut running = pending.clone();
        running.stop_requested_at = None;
        running.stop_requested_by = None;
        let row = active(&running, 0.0);
        assert_eq!(row.result, "running");
        assert_eq!(row.stoppable.as_deref(), Some(running.run_id.as_str()));

        assert!(
            ended(&run(CONFIRMED), 0.0)
                .result
                .starts_with("cancelled · stopped by builder · ran ")
        );
        assert!(
            ended(&run(UNCONFIRMED), 0.0)
                .result
                .starts_with("cancelled · stop requested by builder · ran ")
        );
        assert_eq!(
            ended(&run(WITHDRAWN), 0.0).result,
            "cancelled · stopped by you"
        );

        // Malformed stop timestamps never suppress Stop or fabricate a confirmed stop.
        let mut bad_request = pending.clone();
        bad_request.stop_requested_at = Some("invalid".into());
        let row = active(&bad_request, 0.0);
        assert_eq!(row.result, "running");
        assert_eq!(row.stoppable.as_deref(), Some(bad_request.run_id.as_str()));

        let mut bad_confirm = run(CONFIRMED);
        bad_confirm.stop_confirmed_at = Some("invalid".into());
        assert!(
            ended(&bad_confirm, 0.0)
                .result
                .starts_with("cancelled · stop requested by builder · ran ")
        );

        let mut non_cancelled = run(CONFIRMED);
        non_cancelled.state = "failed".into();
        assert!(
            ended(&non_cancelled, 0.0)
                .result
                .starts_with("failed · stop requested by builder · ran ")
        );
    }

    #[test]
    fn a_blocked_agent_gives_its_reason_and_never_claims_a_question() {
        let mut agent = Agent {
            reason: Some("usage_limit".into()),
            detail: Some("Usage limit reached. Resets at 15:00.".into()),
            last_message: Some("Ready to run the tests.".into()),
            ..Default::default()
        };
        let blocked = attention(&agent, AgentState::Blocked, Some(120.0)).unwrap();
        assert_eq!(blocked.title, "It is blocked");
        assert_eq!(
            blocked.said.as_deref(),
            Some("Usage limit reached. Resets at 15:00.")
        );
        assert!(!blocked.note.contains("answers"));

        agent.detail = None;
        let blocked = attention(&agent, AgentState::Blocked, None).unwrap();
        assert_eq!(blocked.said.as_deref(), Some("usage limit"));
        agent.reason = None;
        let blocked = attention(&agent, AgentState::Blocked, None).unwrap();
        assert_eq!(blocked.said, None);

        let asking = attention(&agent, AgentState::NeedsYou, None).unwrap();
        assert_eq!(asking.title, "It asked you a question");
        assert_eq!(asking.said.as_deref(), Some("Ready to run the tests."));
        assert_eq!(attention(&agent, AgentState::Working, None), None);
    }

    #[test]
    fn a_stop_says_what_became_of_the_run() {
        assert_eq!(
            stop_notice(&Stopped::Accepted(run(PENDING))),
            "Asked Review round 2, gpt-example to stop."
        );
        assert_eq!(
            stop_notice(&Stopped::Accepted(run(WITHDRAWN))),
            "Withdrew cargo build --workspace."
        );
        assert_eq!(
            stop_notice(&Stopped::Accepted(run(UNCONFIRMED))),
            "Couldn't confirm whether Review round 2, gpt-example stopped."
        );
        let mut invalid_ts = run(WITHDRAWN);
        invalid_ts.stop_confirmed_at = Some("invalid".into());
        assert_eq!(
            stop_notice(&Stopped::Accepted(invalid_ts)),
            "Couldn't confirm whether cargo build --workspace stopped."
        );
        let mut unknown = run(PENDING);
        unknown.state = "paused".into();
        assert_eq!(
            stop_notice(&Stopped::Accepted(unknown)),
            "Couldn't confirm whether Review round 2, gpt-example stopped."
        );
        assert_eq!(
            stop_notice(&Stopped::Ended(run(UNCONFIRMED))),
            "Review round 2, gpt-example had already ended."
        );
    }

    #[test]
    fn skill_reader_rows_carry_store_match_reason_instead_of_generic_linked() {
        use agent_interface_roster::views::Skill;

        let loadout = Loadout {
            tags: vec!["web".into()],
            skills: vec![
                Skill {
                    name: "tagged".into(),
                    path: "tagged".into(),
                    tags: vec!["web".into()],
                    ..Default::default()
                },
                Skill {
                    name: "every".into(),
                    path: "every".into(),
                    tags: vec!["all".into()],
                    ..Default::default()
                },
                Skill {
                    name: "assigned".into(),
                    path: "assigned".into(),
                    tags: vec!["agent:worker".into()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let groups = skill_rows(&loadout, "worker", "claude");
        let store_rows = &groups[0].1;
        assert_eq!(
            store_rows[0].why,
            Why::Store(Some(Reason::Tag("web".into())))
        );
        assert_eq!(store_rows[1].why, Why::Store(Some(Reason::All)));
        assert_eq!(store_rows[2].why, Why::Store(Some(Reason::Direct)));
    }
}
