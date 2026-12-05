//! Activity: a timeline of the last hour, one lane per agent with what
//! reached it and its state now, then recent deliveries and events, newest
//! first, filtered by kind.

use agent_interface_roster::views::{Activity, Change, Entry, History, Member, now};
use gpui::{AnyElement, Context, Rgba, SharedString, div, prelude::*, px, relative};

use super::{Records, ViewPane, line, list, mono, since};
use crate::desktop::{
    components::{self as ui, AgentState},
    design::{colors, tokens},
};

/// How far back the timeline reaches.
const HOUR: f64 = 3_600.0;
/// The most lanes the timeline draws.
const LANES: usize = 10;

/// Whether a delivery reached its agent.
fn delivered(entry: &Entry) -> bool {
    matches!(entry.outcome.as_str(), "delivered" | "handed_off")
}

/// An agent's state now, beside its lane: the state symbol and its word, so
/// it reads without colour.
fn state_label(status: &crate::desktop::agent_status::Status) -> gpui::Div {
    let t = tokens();
    ui::agent_status(status)
        .flex_shrink_0()
        .w(px(t.size.fact_label))
        .pl(px(t.space.s10))
}

/// One agent's line on the timeline, as shares of the hour.
struct Lane<'a> {
    member: &'a Member,
    /// When each delivery reached it.
    ticks: Vec<f32>,
    /// Each observed state: where it starts, where it ends, the state.
    spans: Vec<(f32, f32, &'a str)>,
    /// When its deliveries and observations in or before the hour happened,
    /// for when it next looks different.
    times: Vec<f64>,
}

/// The lanes drawn at a moment, and the soonest delivery or observation
/// still ahead that will change them as it enters the hour.
struct Lanes<'a> {
    drawn: Vec<Lane<'a>>,
    ahead: Option<f64>,
}

/// Seconds until the `lanes` drawn at `end` look different: while a delivery
/// or an observation lies in the hour shown, when it next moves by a
/// `pixel` of seconds (at least a second, so a span that has just begun
/// still draws on the next wake); when a later one enters the hour; never
/// when all are older, as a state seen before the hour fills its lane
/// unchanged.
fn lanes_roll(lanes: &Lanes<'_>, end: f64, pixel: f64) -> Option<f64> {
    let start = end - HOUR;
    lanes
        .drawn
        .iter()
        .flat_map(|lane| &lane.times)
        .filter(|at| **at >= start && **at <= end)
        .map(|_| pixel.max(1.0))
        .chain(lanes.ahead.map(|at| at - end))
        .reduce(f64::min)
}

/// One lane per agent that received something in the last hour, was busy or
/// waiting in it, or is now, most recently active first.
fn lanes<'a>(
    activity: &'a Activity,
    end: f64,
    agents: &crate::desktop::agent_status::LiveAgents,
) -> Lanes<'a> {
    let start = end - HOUR;
    let share = |at: f64| ((at.clamp(start, end) - start) / HOUR) as f32;
    let worked_state = |state: &str| {
        matches!(
            AgentState::from_runtime(state),
            AgentState::Working | AgentState::Starting | AgentState::NeedsYou | AgentState::Blocked
        )
    };
    let changes: &[Change] = match &activity.history {
        History::Observed { changes, .. } => changes,
        _ => &[],
    };
    let mut delivered_by_agent: std::collections::HashMap<&str, Vec<f64>> =
        std::collections::HashMap::new();
    for entry in &activity.entries {
        if delivered(entry)
            && let Some(at) = entry.at
        {
            delivered_by_agent
                .entry(entry.agent.as_str())
                .or_default()
                .push(at);
        }
    }
    let mut changes_by_agent: std::collections::HashMap<&str, Vec<(f64, &str)>> =
        std::collections::HashMap::new();
    for change in changes {
        if let Some(at) = change.at {
            changes_by_agent
                .entry(change.agent.as_str())
                .or_default()
                .push((at, change.state.as_str()));
        }
    }
    let mut lanes: Vec<(Lane<'_>, f64)> = Vec::new();
    let mut ahead: Option<f64> = None;
    for member in &activity.members {
        let member_deliveries = delivered_by_agent
            .get(member.name.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let ticks: Vec<f64> = member_deliveries
            .iter()
            .copied()
            .filter(|&at| at >= start && at <= end)
            .collect();
        // Observed states, each lasting until the next observation. Before
        // the first one in the hour the lane says nothing.
        let member_changes = changes_by_agent
            .get(member.name.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let observed: Vec<(f64, &str)> = member_changes
            .iter()
            .copied()
            .filter(|&(at, _)| at <= end)
            .collect();
        let mut spans: Vec<(f32, f32, &str)> = observed
            .iter()
            .enumerate()
            .map(|(at, (from, state))| {
                let to = observed.get(at + 1).map_or(end, |(next, _)| *next);
                (share(*from), share(to), *state)
            })
            .collect();
        let state = agents.get(&member.name).state;
        let active = state.working() || state.needs_you();
        // Observations of an idle or offline agent are not activity: Backbone
        // records one for every agent when it starts keeping history.
        // The newest state, begun this very moment at the hour's end, counts
        // though it has no width yet; one replaced at the same moment does not.
        let last = spans.len().checked_sub(1);
        let worked = spans.iter().enumerate().any(|(index, (from, to, state))| {
            (to > from || (Some(index) == last && *to >= 1.0)) && worked_state(state)
        });
        spans.retain(|(from, to, _)| to > from);
        let drawn = !ticks.is_empty() || active || worked;
        // What is still ahead and will change the lanes as it enters the
        // hour: a delivery, a state that brings a lane, or any state of an
        // agent whose lane is drawn.
        let soonest = member_deliveries
            .iter()
            .copied()
            .chain(
                member_changes
                    .iter()
                    .filter(|(_, state)| drawn || worked_state(state))
                    .map(|&(at, _)| at),
            )
            .filter(|at| *at > end)
            .reduce(f64::min);
        if let Some(soonest) = soonest {
            ahead = Some(ahead.map_or(soonest, |ahead| ahead.min(soonest)));
        }
        if !drawn {
            continue;
        }
        let latest = ticks
            .iter()
            .chain(observed.iter().map(|(at, _)| at))
            .copied()
            .fold(if active { end } else { start }, f64::max);
        // What moves visibly along the lane: deliveries, and the boundaries
        // where its drawn colour changes (the first state's start among
        // them). A state replaced at the same moment is not drawn; the
        // newest is, though it has no width yet.
        let kept: Vec<&(f64, &str)> = observed
            .iter()
            .enumerate()
            .filter(|(index, (at, _))| observed.get(index + 1).is_none_or(|(next, _)| next > at))
            .map(|(_, observation)| observation)
            .collect();
        let times = ticks
            .iter()
            .copied()
            .chain(
                kept.iter()
                    .enumerate()
                    .filter(|(index, (_, state))| {
                        index.checked_sub(1).is_none_or(|previous| {
                            span_color(kept[previous].1) != span_color(state)
                        })
                    })
                    .map(|(_, (at, _))| *at),
            )
            .collect();
        lanes.push((
            Lane {
                member,
                ticks: ticks.into_iter().map(share).collect(),
                spans,
                times,
            },
            latest,
        ));
    }
    lanes.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then(a.0.member.name.cmp(&b.0.member.name))
    });
    Lanes {
        drawn: lanes
            .into_iter()
            .take(LANES)
            .map(|(lane, _)| lane)
            .collect(),
        ahead,
    }
}

/// The colour a state is drawn in on the timeline.
fn span_color(state: &str) -> Rgba {
    let c = colors();
    match AgentState::from_runtime(state) {
        AgentState::NeedsYou | AgentState::Blocked => c.attention,
        AgentState::Working | AgentState::Starting => c.accent,
        AgentState::Idle => c.line_strong,
        AgentState::Unknown | AgentState::Offline | AgentState::Unavailable => c.selected,
    }
}

fn timeline(
    activity: &Activity,
    agents: &crate::desktop::agent_status::LiveAgents,
    width: f32,
) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let name_width = t.size.tag_card_label + t.space.s24;
    let end = now() as f64;
    let lanes = lanes(activity, end, agents);
    // A lane is no wider than the window, so a pixel of it is at least this
    // many seconds of the hour.
    let pixel = HOUR / f64::from(width.max(1.0));
    if let Some(seconds) = lanes_roll(&lanes, end, pixel) {
        super::rolls_in(seconds);
    }
    let mut axis = div().flex_1().flex().justify_between();
    for label in ["60 min ago", "45", "30", "15", "now"] {
        axis = axis.child(label);
    }
    let mut section = ui::text(
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .px(px(t.space.s18))
            .py(px(t.space.s14))
            .border_b(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(
        div()
            .flex()
            .items_center()
            .child(
                ui::text(div().w(px(name_width)).text_color(c.text_2), &t.text.label)
                    .child("LAST HOUR"),
            )
            .child(axis)
            .child(div().flex_shrink_0().w(px(t.size.fact_label))),
    );
    if lanes.drawn.is_empty() {
        section = section.child("No recent activity to show.");
    }
    if agents.observed() && agents.active().is_none() {
        section = section.child("Current agent status is unavailable.");
    }
    for Lane {
        member,
        ticks,
        spans,
        ..
    } in lanes.drawn
    {
        let mut track = div()
            .relative()
            .flex_1()
            .h(px(t.space.s12))
            .rounded(px(t.radius.key))
            .bg(c.panel)
            .overflow_hidden();
        for (from, to, state) in spans {
            track = track.child(
                div()
                    .absolute()
                    .top(px(t.space.s2))
                    .bottom(px(t.space.s2))
                    .left(relative(from))
                    .w(relative(to - from))
                    .bg(span_color(state)),
            );
        }
        for share in ticks {
            track = track.child(
                div()
                    .absolute()
                    .top(px(0.0))
                    .left(relative(share.clamp(0.0, 0.995)))
                    .w(px(t.space.s2))
                    .h_full()
                    .bg(c.text_2),
            );
        }
        section = section.child(
            div()
                .id(SharedString::from(format!("activity-lane-{}", member.name)))
                .flex()
                .items_center()
                .h(px(t.space.s20))
                .child(
                    mono(member.name.clone())
                        .w(px(name_width))
                        .pr(px(t.space.s10))
                        .text_color(c.text_2),
                )
                .child(track)
                .child(state_label(&agents.get(&member.name))),
        );
    }
    let swatch = |color: Rgba, label: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .child(div().size(px(t.space.s8)).rounded(px(t.space.s2)).bg(color))
            .child(label)
    };
    let legend = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(t.space.s16))
        .pl(px(name_width))
        .pt(px(t.space.s4))
        .child(swatch(c.text_2, "message delivered"));
    section.child(match &activity.history {
        History::Observed { complete, .. } => legend
            .child(swatch(c.accent, "busy"))
            .child(swatch(c.attention, "waiting or blocked"))
            .child(swatch(c.line_strong, "idle"))
            .child(if *complete {
                "states as Agent Backbone observed them; brief changes between looks can be missed"
            } else {
                "states as Agent Backbone observed them; the oldest observations were not read, so \
                 states early in the hour may be missing"
            }),
        History::Failed(error) => legend.child(
            div()
                .text_color(c.attention_text)
                .child(format!("State history could not be read: {error}")),
        ),
    })
}

fn held(entry: &Entry) -> bool {
    matches!(
        entry.outcome.as_str(),
        "queued" | "held" | "expired" | "stored" | "agent_working" | "deferred"
    )
}

/// `width` is the window's, in pixels: no lane is wider.
pub(super) fn body(
    pane: &ViewPane,
    activity: &Activity,
    width: f32,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let header = super::header("activity", "Activity", cx)
        .child("states and deliveries, all agents")
        .child(div().flex_1())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .child(ui::dot(if pane.error.is_none() { c.ok } else { c.muted }))
                .child(if pane.error.is_none() {
                    "live"
                } else {
                    "stale"
                }),
        );
    let mut filters = ui::view_toolbar().gap(px(t.space.s6));
    for (choice, label) in [
        (Records::All, "All"),
        (Records::Deliveries, "Deliveries"),
        (Records::GitHub, "GitHub"),
        (Records::Held, "Held or expired"),
    ] {
        filters = filters.child(
            ui::chip(
                SharedString::from(format!("activity-{label}")),
                label,
                choice == pane.records,
            )
            .on_click(cx.listener(move |pane, _, _, cx| {
                pane.records = choice;
                cx.notify();
            })),
        );
    }
    // The timeline and filters scroll with the feed, so a short pane keeps
    // room for the records.
    let mut rows = list("activity-rows")
        .px(px(0.0))
        .py(px(0.0))
        .child(timeline(activity, &pane.agents, width))
        .child(filters);
    for entry in activity.entries.iter().filter(|entry| match pane.records {
        Records::All => true,
        Records::Deliveries => !entry.inbound,
        Records::GitHub => entry.inbound,
        Records::Held => held(entry),
    }) {
        let outcome = match entry.outcome.as_str() {
            "delivered" | "handed_off" => c.ok,
            "expired" | "failed" | "rejected" => c.attention_text,
            _ if held(entry) => c.accent_text,
            _ => c.muted,
        };
        rows = rows.child(
            ui::text(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s10))
                    .h(px(t.size.row))
                    .px(px(t.space.s6))
                    .border_b(px(t.size.hairline))
                    .border_color(c.line),
                &t.text.status,
            )
            .child(
                mono(since(entry.at))
                    .flex_shrink_0()
                    .w(px(t.size.pane_header + t.space.s16))
                    .text_color(c.muted),
            )
            .child(
                mono(match entry.kind.as_str() {
                    "direct_message" => "message".to_owned(),
                    kind => kind.replace('_', " "),
                })
                .flex_shrink_0()
                .w(relative(0.13))
                .text_color(if entry.inbound { c.info } else { c.text_2 }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .w(relative(0.24))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c.text_2)
                    .child(line(&entry.route)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .w(relative(0.12))
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(outcome)
                    .child(ui::dot(outcome))
                    .child(entry.outcome.replace('_', " ")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c.muted)
                    .child(line(&entry.preview)),
            ),
        );
    }
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(header)
        .child(rows)
        .child(ui::view_footer(&[], "recent records, newest first"))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lanes_wake_only_when_they_can_look_different() {
        let end = 10_000.0;
        let pixel = HOUR / 1_200.0;
        let member = |name: &str| Member {
            name: name.into(),
            state: "idle".into(),
            ..Member::default()
        };
        let change = |agent: &str, state: &str, at: f64| Change {
            agent: agent.into(),
            state: state.into(),
            at: Some(at),
            ..Change::default()
        };
        let delivery = |at: f64| Entry {
            agent: "worker".into(),
            at: Some(at),
            outcome: "delivered".into(),
            ..Entry::default()
        };
        let roll = |entries: Vec<Entry>, changes: Vec<Change>| {
            let activity = Activity {
                entries,
                members: vec![member("worker")],
                history: History::Observed {
                    changes,
                    complete: true,
                },
            };
            let agents = crate::desktop::agent_status::LiveAgents::default();
            lanes_roll(&lanes(&activity, end, &agents), end, pixel)
        };
        // An idle agent's observation draws no lane and wakes nothing.
        assert_eq!(
            roll(vec![], vec![change("worker", "idle", end - 60.0)]),
            None
        );
        // Just begun, as wide as nothing yet: it grows by a pixel.
        assert_eq!(roll(vec![], vec![change("worker", "busy", end)]), Some(3.0));
        // A delivery about to arrive brings a lane as it does.
        assert_eq!(roll(vec![delivery(end + 2.0)], vec![]), Some(2.0));
        // A state ahead that brings no lane wakes nothing.
        assert_eq!(
            roll(vec![], vec![change("worker", "idle", end + 2.0)]),
            None
        );
        // A boundary between two states drawn alike does not move visibly.
        assert_eq!(
            roll(
                vec![],
                vec![
                    change("worker", "starting", end - 2.0 * HOUR),
                    change("worker", "busy", end - 60.0),
                ]
            ),
            None
        );
        // A state replaced at the same moment is not drawn, so it is no
        // colour change either.
        assert_eq!(
            roll(
                vec![],
                vec![
                    change("worker", "busy", end - 2.0 * HOUR),
                    change("worker", "idle", end - 60.0),
                    change("worker", "busy", end - 60.0),
                ]
            ),
            None
        );
        // Begun before the hour: its lane stays full.
        assert_eq!(
            roll(vec![], vec![change("worker", "busy", end - 2.0 * HOUR)]),
            None
        );
    }

    #[test]
    fn lanes_hold_recent_deliveries_and_busy_agents_most_recent_first() {
        let member = |name: &str, state: &str| Member {
            name: name.into(),
            state: state.into(),
            ..Member::default()
        };
        let delivery = |agent: &str, at: f64| Entry {
            agent: agent.into(),
            at: Some(at),
            outcome: "delivered".into(),
            ..Entry::default()
        };
        let end = 10_000.0;
        let activity = Activity {
            entries: vec![
                delivery("worker", end - 900.0),
                delivery("helper", end - 2.0 * HOUR),
                // Held, not delivered: no tick and no lane.
                Entry {
                    outcome: "queued".into(),
                    ..delivery("waiter", end - 60.0)
                },
            ],
            members: vec![
                member("worker", "idle"),
                member("helper", "idle"),
                member("builder", "busy"),
                member("waiter", "idle"),
            ],
            history: History::Failed(agent_interface_roster::views::UNAVAILABLE),
        };
        let agents = crate::desktop::agent_status::LiveAgents::default();
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update(
            br#"{"items":[{"name":"builder","state":"busy"},{"name":"worker","state":"idle"}]}"#,
        );
        agents.update(snapshot);
        let lanes = lanes(&activity, end, &agents).drawn;
        let names: Vec<&str> = lanes.iter().map(|lane| lane.member.name.as_str()).collect();
        assert_eq!(names, ["builder", "worker"]);
        assert_eq!(lanes[1].ticks, [0.75]);
        assert!(lanes[1].spans.is_empty());
    }

    #[test]
    fn observed_states_span_until_the_next_observation() {
        let change = |state: &str, at: f64| Change {
            agent: "worker".into(),
            state: state.into(),
            at: Some(at),
            ..Default::default()
        };
        let end = 10_000.0;
        let activity = Activity {
            members: vec![Member {
                name: "worker".into(),
                state: "idle".into(),
                ..Member::default()
            }],
            // Busy since before the hour, as the lookback shows, then idle.
            history: History::Observed {
                complete: true,
                changes: vec![
                    change("busy", end - 2.0 * HOUR),
                    change("idle", end - 1_800.0),
                    change("busy", end - 900.0),
                    change("idle", end - 600.0),
                ],
            },
            ..Activity::default()
        };
        let agents = crate::desktop::agent_status::LiveAgents::default();
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update(
            br#"{"items":[{"name":"builder","state":"busy"},{"name":"worker","state":"idle"}]}"#,
        );
        agents.update(snapshot);
        let lanes = lanes(&activity, end, &agents).drawn;
        let spans: Vec<(f32, f32, &str)> = lanes[0].spans.clone();
        assert_eq!(spans[0], (0.0, 0.5, "busy"));
        assert_eq!(spans[1], (0.5, 0.75, "idle"));
        assert_eq!(spans[2].2, "busy");
        assert_eq!(spans[3], (spans[3].0, 1.0, "idle"));
    }
}
