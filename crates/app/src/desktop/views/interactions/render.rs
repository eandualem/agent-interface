//! Native composition of the agent list, ledger and its aligned rail.

use super::*;
use crate::desktop::components::Scrolling as _;
use crate::desktop::views::clock::Local;
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};
use gpui::{AnyElement, SharedString, div, point, px, relative};
use ledger::Row;

/// The agents' summary: the last read's, or while the next read is on its
/// way the one before it.
fn summary(view: &Interactions) -> Option<&api::Summary> {
    view.snapshot
        .as_ref()
        .map(|snapshot| &snapshot.summary)
        .or(view.roster.as_ref())
}

/// The agents that need you, then those working, then the rest, each by
/// their latest message.
pub(super) fn ordered(view: &Interactions) -> Vec<&api::AgentSummary> {
    // Each time and state is read once, not on every comparison.
    let mut agents: Vec<(u8, Option<f64>, &api::AgentSummary)> = summary(view)
        .map(|s| {
            s.items
                .iter()
                .map(|a| {
                    let at = a.latest.as_ref().map(|l| epoch(&l.time));
                    (urgency(view, a), at, a)
                })
                .collect()
        })
        .unwrap_or_default();
    agents.sort_by(|(au, at, a), (bu, bt, b)| {
        let newest = match (at, bt) {
            (Some(at), Some(bt)) => bt.total_cmp(at),
            // An agent without a latest interaction goes last.
            _ => bt.is_some().cmp(&at.is_some()),
        };
        au.cmp(bu)
            .then(newest)
            .then(a.agent.name.cmp(&b.agent.name))
    });
    agents.into_iter().map(|(_, _, agent)| agent).collect()
}

/// An agent listed in the agents, with the running swarms it started that
/// have spoken in the window, each with its members.
pub(super) struct Lead<'a> {
    pub(super) agent: &'a api::AgentSummary,
    pub(super) swarms: Vec<(agent_interface_roster::Swarm, Vec<&'a api::AgentSummary>)>,
}

/// The agents as [`ordered`], a running swarm's members under the agent
/// that started it rather than among them.
pub(super) fn led(view: &Interactions) -> Vec<Lead<'_>> {
    type Led<'a> = (agent_interface_roster::Swarm, Vec<&'a api::AgentSummary>);
    fn inside(swarms: &[Led<'_>], name: &str) -> bool {
        swarms
            .iter()
            .any(|(s, _)| s.members.iter().any(|m| m == name))
    }
    let agents = ordered(view);
    let listed = |name: &str| {
        agents
            .iter()
            .any(|a| !a.agent.retired && a.agent.name == name)
    };
    let members = |swarm: &agent_interface_roster::Swarm| {
        agents
            .iter()
            .copied()
            .filter(|a| !a.agent.retired && swarm.members.contains(&a.agent.name))
            .collect::<Vec<_>>()
    };
    // Only a swarm whose members spoke in the window is listed; a quiet one
    // leaves its members among the agents.
    let mut swarms: Vec<Led<'_>> = view
        .agents
        .swarms()
        .into_iter()
        .filter(|s| listed(&s.initiator))
        .map(|s| {
            let shown = members(&s);
            (s, shown)
        })
        .filter(|(_, shown)| shown.iter().any(|m| m.latest.is_some()))
        .collect();
    // A swarm started inside another one stays with its members.
    let nested: Vec<bool> = swarms
        .iter()
        .map(|(s, _)| inside(&swarms, &s.initiator))
        .collect();
    let mut nested = nested.into_iter();
    swarms.retain(|_| !nested.next().unwrap_or(false));
    agents
        .iter()
        .filter(|a| a.agent.retired || !inside(&swarms, &a.agent.name))
        .map(|&agent| Lead {
            agent,
            // A retired line of the same name did not start it.
            swarms: swarms
                .iter()
                .filter(|(s, _)| !agent.agent.retired && s.initiator == agent.agent.name)
                .cloned()
                .collect(),
        })
        .collect()
}
/// 0 for an agent that needs you, 1 for one working, 2 otherwise; a stale
/// or retired agent's last state is not its state now.
fn urgency(view: &Interactions, agent: &api::AgentSummary) -> u8 {
    if agent.agent.retired {
        return 2;
    }
    let status = view.agents.get(&agent.agent.name);
    if status.stale {
        2
    } else {
        status.rank().min(2)
    }
}
pub(super) fn time(at: f64) -> String {
    Local::at(at)
        .map(|t| t.time())
        .unwrap_or_else(|| "—".into())
}
pub(super) fn duration(seconds: f64) -> String {
    if seconds > 0. && seconds < 60. {
        return "<1 min".into();
    }
    let minutes = (seconds.max(0.) / 60.).round() as u64;
    if minutes >= 60 {
        format!("{} h {} min", minutes / 60, minutes % 60)
    } else {
        format!("{minutes} min")
    }
}
fn radio(id: String, label: &str, on: bool) -> gpui::Stateful<gpui::Div> {
    let t = tokens();
    let selector = id.clone();
    ui::segment(
        SharedString::from(id),
        SharedString::from(label.to_owned()),
        on,
    )
    .debug_selector(move || selector)
    .role(gpui::accesskit::Role::RadioButton)
    .aria_selected(on)
    .aria_label(label.to_owned())
    .focusable()
    .focus_visible(|el| {
        el.border(px(t.size.focus_ring))
            .border_color(colors().focus)
    })
}
fn actor(actor: &Actor, name: &str) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(c.text)
            .when(actor.kind == "agent", |el| {
                el.font_family(t.font.mono.clone())
            })
            .when(actor.kind == "owner", |el| {
                el.font_weight(gpui::FontWeight::SEMIBOLD)
            })
            .when(
                matches!(actor.kind.as_str(), "unknown" | "external"),
                |el| el.text_color(c.muted).italic(),
            )
            .child(name.to_owned()),
        &t.text.meta,
    )
}
fn new_activity(view: &Interactions, cx: &mut Context<Interactions>) -> gpui::Stateful<gpui::Div> {
    let (label, tip) = match view.pending.as_ref() {
        Some(super::Pending::New { count, .. }) => (
            format!("↑ {count} new"),
            Some(format!("{count} new since {}", time(view.window.end))),
        ),
        Some(super::Pending::Reload { .. }) => ("Reload full history".to_owned(), None),
        None => (String::new(), None),
    };
    ui::interaction_chip("interactions-new", label, false)
        .when_some(tip, |el, tip| {
            el.tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into())
        })
        .on_click(cx.listener(|view, _, _, cx| view.accept_new(cx)))
}

fn list_frame(list: AnyElement) -> AnyElement {
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .child(list)
        .into_any_element()
}

/// The time windows to choose from.
fn ranges(view: &Interactions, cx: &mut Context<Interactions>) -> gpui::Stateful<gpui::Div> {
    let mut ranges = ui::segments()
        .id("interaction-ranges")
        .role(gpui::accesskit::Role::RadioGroup)
        .aria_label("Time window");
    for (i, preset) in Preset::ALL.into_iter().enumerate() {
        ranges = ranges.child(
            radio(
                format!("interaction-window-{i}"),
                preset.label(),
                view.window.preset == preset,
            )
            .on_click(cx.listener(move |view, event: &gpui::ClickEvent, _, cx| {
                view.menu_at = Some(event.position());
                view.change_window(preset, cx);
            })),
        );
    }
    ranges
}

/// Both, Sent or Received.
fn directions(view: &Interactions, cx: &mut Context<Interactions>) -> gpui::Stateful<gpui::Div> {
    let mut directions = ui::segments()
        .id("interaction-directions")
        .role(gpui::accesskit::Role::RadioGroup)
        .aria_label("Message direction");
    for (i, label, dir) in [
        (0, "Both", Direction::Both),
        (1, "Sent", Direction::Sent),
        (2, "Received", Direction::Received),
    ] {
        directions = directions.child(
            radio(
                format!("interaction-direction-{i}"),
                label,
                view.direction == dir,
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                view.direction = dir;
                cx.notify();
            })),
        );
    }
    directions
}

/// Whether the counterparty control shows: always once one is chosen, so
/// the filter can be seen and cleared, else while no message is open and
/// the messages have more than one.
fn peers_shown(view: &Interactions) -> bool {
    if view.peer.is_some() {
        return true;
    }
    let agent = view.agent.as_deref().unwrap_or_default();
    view.selected.is_none()
        && view
            .items()
            .iter()
            .map(|m| actor_key(counterparty(m, agent)))
            .collect::<HashSet<_>>()
            .len()
            > 1
}

/// The counterparty chosen, or Anyone, which opens the menu of the others;
/// a chosen one is cleared beside it.
fn peers(view: &Interactions, cx: &mut Context<Interactions>) -> gpui::Div {
    let t = tokens();
    let chosen = view.peer.is_some();
    let chip = ui::interaction_chip(
        "interaction-peers",
        if chosen {
            view.peer_name.clone()
        } else {
            "Anyone".into()
        },
        chosen,
    )
    .debug_selector(|| "interaction-peers".into())
    .gap(px(t.space.s4))
    .when(chosen, |el| {
        el.max_w(px(t.size.interaction_who))
            .overflow_hidden()
            .text_ellipsis()
    })
    .when(!chosen, |el| {
        el.child(ui::icon("chevron-down", t.size.icon, colors().muted))
    })
    .on_click(cx.listener(|view, event: &gpui::ClickEvent, _, cx| {
        view.menu_at = Some(event.position());
        view.custom = false;
        view.peer_menu = !view.peer_menu;
        cx.notify();
    }));
    div()
        .flex()
        .items_center()
        .gap(px(t.space.s4))
        .child(chip)
        .when(chosen, |el| {
            el.child(
                ui::interaction_icon_button("interaction-peer-clear", "x", "Clear")
                    .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Clear")).into())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.peer = None;
                        view.peer_menu = false;
                        cx.notify();
                    })),
            )
        })
}

fn refresh(id: &'static str, cx: &mut Context<Interactions>) -> gpui::Stateful<gpui::Div> {
    ui::interaction_icon_button(id, "refresh-cw", "Refresh interactions")
        .aria_label("Refresh interactions")
        .on_click(cx.listener(|view, _, _, cx| view.refresh(cx)))
}

/// A quick view's header: its name, the way back to Decisions, the window
/// with its exact span on hover, and refresh.
fn quick_header(view: &Interactions, cx: &mut Context<Interactions>) -> gpui::Div {
    let span = SharedString::from(view.window.label());
    ui::quick_header("Interactions")
        // Side by side the toolbar is gone: opened from Decisions, its way
        // back follows the name.
        .when(view.split() && view.return_on_back, |el| {
            el.child(
                ui::interaction_back_button("interactions-return", "Decisions")
                    .flex_shrink_0()
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.back.clear();
                        view.back_agent(cx);
                    })),
            )
        })
        .child(div().flex_1())
        .child(
            // Wider than a slim view: its choices then stand on two lines.
            ranges(view, cx)
                .flex_shrink(1.)
                .min_w_0()
                .flex_wrap()
                .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(span.clone())).into()),
        )
        // Narrower, refresh is on the toolbar under it.
        .when(view.split(), |el| {
            el.child(refresh("interaction-refresh", cx).flex_shrink_0())
        })
}

fn toolbar(view: &Interactions, cx: &mut Context<Interactions>) -> gpui::Div {
    let t = tokens();
    let mut bar = ui::view_toolbar()
        .h_auto()
        .min_h(px(t.size.view_toolbar))
        .py(px(t.space.s6))
        .flex_wrap();
    // Narrow, the agent and refresh keep the first line to themselves;
    // long names give way, whole on hover, so refresh stays.
    let mut first: Vec<AnyElement> = Vec::new();
    if let Some(agent) = &view.agent {
        let back = SharedString::from(back_name(view).to_owned());
        let name = SharedString::from(agent_name(view, agent));
        first.push(
            ui::interaction_back_button("interactions-back", back.clone())
                .flex_shrink(1.)
                .min_w_0()
                .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(back.clone())).into())
                .on_click(cx.listener(|view, _, _, cx| view.back_agent(cx)))
                .into_any_element(),
        );
        first.push(
            ui::text(
                div()
                    .id("interactions-agent-name")
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(t.font.mono.clone())
                    .child(name.clone()),
                &t.text.meta,
            )
            .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(name.clone())).into())
            .into_any_element(),
        );
    }
    bar = bar.child(
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .children(first)
            .child(div().flex_1())
            .child(refresh("interaction-refresh", cx)),
    );
    if view.agent.is_some() {
        bar = bar
            .child(directions(view, cx))
            .when(peers_shown(view), |bar| bar.child(peers(view, cx)));
    }
    // No notice over the list: the bar says it.
    if view.pending.is_some() {
        bar = bar.child(new_activity(view, cx));
    }
    bar
}

/// Where back leads: the agent a pivot left, named by the summary or else
/// by the message it pivoted on.
pub(super) fn back_name(view: &Interactions) -> &str {
    let Some((id, selected)) = view.back.last() else {
        // Opened from Decisions, back with nothing to pivot back to
        // returns there.
        return if view.return_on_back {
            "Decisions"
        } else {
            "All agents"
        };
    };
    summary(view)
        .and_then(|s| s.items.iter().find(|a| a.agent.id.as_ref() == Some(id)))
        .map(|a| a.agent.name.as_str())
        .or_else(|| {
            let item = selected.as_ref()?;
            [&item.sender, &item.recipient]
                .into_iter()
                .find(|actor| actor.id.as_ref() == Some(id))
                .map(actor_name)
        })
        .unwrap_or("Back")
}

fn agent_name(view: &Interactions, agent: &str) -> String {
    summary(view)
        .and_then(|s| {
            s.items
                .iter()
                .find(|a| a.agent.id.as_deref() == Some(agent))
        })
        .map(|a| a.agent.name.clone())
        .unwrap_or_default()
}

/// A chip on a menu: one that is on is filled with the menu's own wash.
fn menu_chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
) -> gpui::Stateful<gpui::Div> {
    ui::interaction_chip(id, label, on).when(on, |el| {
        el.bg(ui::wash(true))
            .border_color(gpui::transparent_black())
    })
}

fn menus(
    view: &Interactions,
    window: &Window,
    cx: &mut Context<Interactions>,
) -> Option<AnyElement> {
    if !view.custom && !view.peer_menu {
        return None;
    }
    let (t, c) = (tokens(), colors());
    let mut menus = ui::menu();
    if view.custom {
        menus = menus.child(
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s8))
                .p(px(t.space.s12))
                .child(
                    div()
                        .w(px(t.size.popover_min_width))
                        .child("Start · local time")
                        .child(view.custom_start.clone()),
                )
                .child("to")
                .child(
                    div()
                        .w(px(t.size.popover_min_width))
                        .child("End · local time")
                        .child(view.custom_end.clone()),
                )
                .child("Local time · YYYY-MM-DD HH:MM")
                .child(
                    menu_chip("interaction-custom-apply", "Apply", true)
                        .on_click(cx.listener(|view, _, _, cx| view.apply_custom(cx))),
                )
                .children(
                    view.custom_error
                        .map(|e| div().text_color(c.attention_text).child(e)),
                ),
        );
    }
    if view.peer_menu {
        let mut peers: Vec<_> = view
            .items()
            .iter()
            .filter_map(|m| view.agent.as_ref().map(|a| counterparty(m, a)))
            .collect();
        peers.sort_by_key(|a| {
            (
                a.kind != "owner",
                a.kind == "unknown",
                actor_name(a).to_owned(),
            )
        });
        peers.dedup_by_key(|a| actor_key(a));
        let mut choices = div()
            .id("interaction-counterparties")
            .role(gpui::accesskit::Role::Menu)
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .p(px(t.space.s8))
            .child(
                menu_chip("interaction-peer-all", "Anyone", view.peer.is_none())
                    .role(gpui::accesskit::Role::MenuItemRadio)
                    .aria_selected(view.peer.is_none())
                    .debug_selector(|| "interaction-peer-all".into())
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.peer = None;
                        v.peer_menu = false;
                        cx.notify();
                    })),
            );
        for peer in peers {
            let key = actor_key(peer);
            let name = SharedString::from(actor_name(peer).to_owned());
            choices = choices.child(
                menu_chip(
                    SharedString::from(format!("interaction-peer-{key}")),
                    actor_name(peer).to_owned(),
                    view.peer.as_ref() == Some(&key),
                )
                .role(gpui::accesskit::Role::MenuItemRadio)
                .aria_selected(view.peer.as_ref() == Some(&key))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.peer = Some(key.clone());
                    v.peer_name = name.clone();
                    v.peer_menu = false;
                    cx.notify();
                })),
            );
        }
        menus = menus.child(choices);
    }
    let at = view
        .menu_at
        .unwrap_or(view.origin.get() + point(px(t.space.s14), px(t.size.view_toolbar)));
    Some(
        gpui::deferred(
            gpui::anchored()
                .position(at)
                .snap_to_window_with_margin(px(t.space.s8))
                .child(
                    menus
                        .id("interaction-menu")
                        .max_h(window.viewport_size().height - px(t.space.s16))
                        .scrolls_y()
                        .occlude()
                        .on_mouse_down_out(cx.listener(|v, _, _, cx| {
                            v.custom = false;
                            v.peer_menu = false;
                            cx.notify();
                        })),
                ),
        )
        .with_priority(1)
        .into_any_element(),
    )
}
fn strip(
    agent: &api::AgentSummary,
    view: &Interactions,
    window: TimeWindow,
) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let span = (window.end - window.start).max(1.);
    let mut strip = div()
        .id(SharedString::from(format!(
            "interaction-strip-{}",
            agent.agent.id.as_deref().unwrap_or_default()
        )))
        .relative()
        .h(px(t.size.interaction_strip))
        .w_full()
        .role(gpui::accesskit::Role::Image)
        .aria_label(format!(
            "Recorded messages for {}. State history is partial.",
            agent.agent.name
        ));
    let start = view
        .snapshot
        .as_ref()
        .and_then(|s| s.summary.coverage.retained_from.as_deref())
        .map_or(window.start, |at| epoch(at).max(window.start));
    for band in observations::normalize(
        &view.spans(agent.agent.id.as_deref().unwrap_or_default()),
        start,
        window.end,
    ) {
        strip = strip.child(
            div()
                .absolute()
                .left(relative(((band.start - window.start) / span) as f32))
                .w(relative(((band.end - band.start) / span) as f32))
                .top(px(t.space.s8))
                .h(px(t.size.interaction_band))
                .child(ui::observation_band(band.state, false)),
        );
    }
    for tick in &agent.ticks {
        let fraction = ((epoch(&tick.time) - window.start) / span).clamp(0., 1.) as f32;
        strip = strip.child(
            div()
                .absolute()
                .left(relative(fraction))
                .top(px(if tick.direction == "sent" {
                    t.size.hairline
                } else {
                    t.space.s14
                }))
                .w(px(t.size.hairline * 2.))
                .h(px(t.space.s6))
                .child(ui::message_tick(
                    if !tick.delivered {
                        c.attention
                    } else if tick.direction == "sent" {
                        c.text_2
                    } else {
                        c.info
                    },
                    !tick.delivered,
                )),
        );
    }
    strip
}
fn agents(view: &Interactions, cx: &mut Context<Interactions>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let mut column = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s10))
        .p(px(t.space.s14))
        .w_full();
    // Narrow, a card keeps the agent's name before its runtime and coverage.
    let compact = view.width.get() > 0. && view.width.get() < t.size.interaction_compact;
    for item in ordered(view) {
        let Some(id) = item.agent.id.clone() else {
            continue;
        };
        let status = view.agents.get(if item.agent.retired {
            ""
        } else {
            &item.agent.name
        });
        let mut title = div()
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .child(actor(&item.agent, actor_name(&item.agent)))
            .when(!compact, |el| el.child(ui::badge(item.runtime.clone())))
            .child(ui::agent_status(&status));
        if item.latest.is_none() {
            // The note gives way before the agent's name.
            title = title.child(ui::text(
                div()
                    .min_w_0()
                    .flex_shrink(100.0)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c.muted)
                    .child(empty_agent(item)),
                &t.text.meta,
            ));
        }
        title = title.child(div().flex_1());
        if item.latest.is_some()
            && !compact
            && view.snapshot.as_ref().is_some_and(|s| {
                s.summary.coverage.completeness != "complete_within_declared_scope"
            })
        {
            title = title.child(ui::tag("partial history", ui::Tone::Quiet).border_dashed());
        }
        if let Some(latest) = &item.latest {
            title = title.child(format!("latest {}", time(epoch(&latest.time))));
        }
        title = title.child(ui::icon("chevron-right", t.size.icon, c.faint));
        let card = ui::interaction_card(
            SharedString::from(format!("interaction-card-{id}")),
            view.card.as_ref() == Some(&id),
        )
        .aria_label(format!(
            "{}: {} sent, {} received, {} not delivered",
            item.agent.name, item.counts.sent, item.counts.received, item.counts.not_delivered
        ))
        .child(title);
        let card = if item.latest.is_some() {
            let mut peers: Vec<_> = item.counterparties.iter().collect();
            peers.sort_by_key(|a| (a.kind != "owner", a.kind == "unknown", actor_name(a)));
            // The same party can be recorded under more than one actor:
            // each name is said once.
            let mut said = HashSet::new();
            let peers = peers
                .into_iter()
                .map(actor_name)
                .filter(|name| said.insert(*name))
                .collect::<Vec<_>>()
                .join(", ");
            card.child(ui::text(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(t.space.s6))
                    .text_color(c.muted)
                    .child(format!(
                        "{} sent · {} received",
                        item.counts.sent, item.counts.received
                    ))
                    .when(item.counts.not_delivered > 0, |el| {
                        el.child(
                            div()
                                .text_color(c.attention_text)
                                .child(format!("· {} not delivered", item.counts.not_delivered)),
                        )
                    })
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(format!("with {peers}")),
                    ),
                &t.text.meta,
            ))
        } else {
            card
        };
        let card = if item.latest.is_some() {
            card.child(strip(item, view, view.window))
        } else {
            card
        };
        column = column.child(
            card.on_click(cx.listener(move |view, _, _, cx| view.open_agent(id.clone(), cx))),
        );
    }
    let mut legend = div().flex().flex_wrap().gap(px(t.space.s14));
    for state in [
        ui::Observation::Working,
        ui::Observation::Idle,
        ui::Observation::Blocked,
        ui::Observation::Offline,
        ui::Observation::Unknown,
    ] {
        legend = legend.child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .child(
                    div()
                        .w(px(t.space.s18))
                        .h(px(t.space.s8))
                        .child(ui::observation_band(state, false)),
                )
                .child(state.label()),
        );
    }
    column = column.child(ui::text(legend.text_color(c.muted), &t.text.meta));
    if let Some(s) = &view.snapshot {
        if let Some(at) = s
            .summary
            .coverage
            .body_retained_from
            .as_deref()
            .and_then(|at| Local::at(epoch(at)))
        {
            column = column.child(ui::text(
                div().text_color(c.muted).child(format!(
                    "Messages before {}, {} may retain only a preview.",
                    at.date(),
                    at.time()
                )),
                &t.text.meta,
            ));
        }
        if s.summary.items.iter().any(|agent| agent.ticks_truncated) {
            column = column.child(ui::text(
                div()
                    .text_color(c.muted)
                    .child("Activity marks are limited."),
                &t.text.meta,
            ));
        }
    }

    div()
        .id("interaction-agents")
        .flex_1()
        .min_h_0()
        .min_w_0()
        .scrolls_y()
        .track_scroll(&view.scroll)
        .child(column)
        .into_any_element()
}

/// Whether a ledger row `width` wide leaves at least `interaction_preview`
/// for the preview beside its arrow, time, other party (when shown) and
/// state; unmeasured, it is assumed to.
fn shows_preview(width: f32, member: bool, peer: bool, compact: bool) -> bool {
    let t = tokens();
    if width <= 0. {
        return true;
    }
    let (pad, gap) = if compact {
        (t.space.s8, t.space.s6)
    } else {
        (t.space.s14, t.space.s10)
    };
    // Compact padding takes the place of a member's indent.
    let lead = if member && !compact {
        t.size.interaction_burst_row
    } else {
        pad
    };
    let who = if peer {
        t.size.interaction_who + gap
    } else {
        0.
    };
    let room = width
        - lead
        - pad
        - t.size.icon
        - t.size.interaction_time
        - who
        - t.size.interaction_status
        - 3. * gap;
    room >= t.size.interaction_preview
}

/// How a message opens, on its row's one line: Core keeps the line breaks
/// of what was written, and a row would show the middle of such a text.
fn preview_line(item: &Interaction) -> SharedString {
    crate::desktop::views::listing::one_line(Some(&item.preview))
        .unwrap_or_default()
        .into()
}

/// Whether `line` is drawn, in the row's type, wider than the least room
/// a preview keeps.
fn wider_than_preview(line: &SharedString, window: &Window) -> bool {
    let t = tokens();
    let run = gpui::TextRun {
        len: line.len(),
        font: gpui::Font {
            family: t.font.ui.clone().into(),
            weight: t.text.row.weight(),
            ..window.text_style().font()
        },
        color: colors().text.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(line.clone(), t.text.row.size(), &[run], None);
    f32::from(shaped.width) > t.size.interaction_preview
}

/// What the rows of one ledger draw share.
struct RowSpace<'a> {
    compact: bool,
    /// Beside the rail; unmeasured, none.
    width: f32,
    /// The running swarms the ledger's runs were built with.
    swarms: &'a [agent_interface_roster::Swarm],
}

fn message_row(
    view: &Interactions,
    index: usize,
    member: bool,
    same: bool,
    space: &RowSpace<'_>,
    window: &Window,
    cx: &mut Context<Interactions>,
) -> AnyElement {
    let compact = space.compact;
    let item = &view.items()[index];
    let agent = view.agent.as_deref().unwrap_or_default();
    let sent = outgoing(item, agent);
    let status = item.status.value.replace('_', " ");
    let peer = counterparty(item, agent);
    let selected = view.selected.as_ref().is_some_and(|s| s.id == item.id);
    let (t, c) = (tokens(), colors());
    let team = super::team(space.swarms, peer);
    // Under a run with one counterparty, its messages leave it out.
    let shows_peer = !member || team.is_some();
    let agent_peer = peer.kind == "agent";
    // A swarm member is named without the swarm's name; whole on hover.
    let name = team.map_or(actor_name(peer), |team| {
        crate::desktop::agent_groups::short_name(team, &peer.name)
    });
    let full = (name != actor_name(peer)).then(|| SharedString::from(peer.name.clone()));
    let preview = shows_preview(space.width, member, shows_peer, compact);
    // Checks only for steps Core recorded; no read receipt is inferred.
    let failed = item.status.value == "failed";
    let acknowledged = item.status.value == "acknowledged"
        || item
            .lifecycle
            .items
            .iter()
            .any(|e| e.kind == "acknowledged" || e.outcome.as_deref() == Some("acknowledged"));
    let state = if failed {
        Some(("triangle-alert", "Not delivered"))
    } else if acknowledged {
        Some(("check-check", "Acknowledged"))
    } else if item.status.value == "delivered" {
        Some(("check", "Delivered"))
    } else {
        None
    };
    // Said as the icon shows it.
    let said = state.map_or_else(|| status.clone(), |(_, label)| label.to_owned());
    // Tags give way to the state; what width cuts stays on hover.
    let mut tags: Vec<(String, bool)> = Vec::new();
    if item.body.level != "full" {
        tags.push(("preview only".into(), true));
    }
    tags.extend(wait_label(item).map(|label| (label, false)));
    if item.kind != "message" {
        tags.push((item.kind.replace('_', " "), false));
    }
    let facts = tags
        .iter()
        .map(|(tag, _)| tag.as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    let id = item.id.clone();
    let hover_id = id.clone();
    let linked = view
        .selected
        .as_ref()
        .is_some_and(|selected| recorded_link(selected, item) || recorded_link(item, selected));
    let row = ui::interaction_row(
        SharedString::from(format!("interaction-message-{id}")),
        selected,
        member,
    )
    .aria_label(format!(
        "{} {} at {}, {}. {}",
        if sent { "Sent to" } else { "Received from" },
        actor_name(peer),
        time(epoch(&item.accepted_at)),
        said,
        item.preview
    ))
    .when(linked && !selected, |el| {
        el.child(
            div()
                .absolute()
                .inset(px(t.space.s4))
                .border(px(t.size.hairline))
                .border_dashed()
                .border_color(c.focus),
        )
    })
    .on_hover(cx.listener(move |view, hovered, _, cx| {
        let next = if *hovered {
            Some(hover_id.clone())
        } else if view.hovered.as_ref() == Some(&hover_id) {
            None
        } else {
            return;
        };
        if view.hovered != next {
            view.hovered = next;
            cx.notify();
        }
    }))
    .when(same, |el| {
        el.child(
            div()
                .absolute()
                .left(px(t.space.s4))
                .top(px(t.space.s6))
                .bottom(px(t.space.s6))
                .w(px(t.space.s2))
                .bg(c.line_strong),
        )
    })
    .when(compact, |el| el.px(px(t.space.s8)).gap(px(t.space.s6)))
    .child(ui::icon(
        if sent {
            "arrow-up-right"
        } else {
            "arrow-down-left"
        },
        t.size.icon,
        if sent { c.text_2 } else { c.info },
    ))
    .child(ui::text(
        div()
            .w(px(t.size.interaction_time))
            .flex_shrink_0()
            .font_family(t.font.mono.clone())
            .text_color(c.muted)
            .child(time(epoch(&item.accepted_at))),
        &t.text.key,
    ))
    .when(shows_peer, |el| {
        el.child(
            div()
                .id(SharedString::from(format!("interaction-peer-{}", item.id)))
                .map(|el| {
                    if preview {
                        el.w(px(t.size.interaction_who)).flex_shrink_0()
                    } else {
                        el.flex_1()
                    }
                })
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(t.space.s4))
                .child(
                    actor(peer, name)
                        .when(agent_peer, |el| el.font_weight(gpui::FontWeight::MEDIUM)),
                )
                // A swarm's run names it already.
                .children(team.filter(|_| !member).map(|team| {
                    ui::text(
                        div()
                            .min_w_0()
                            .text_ellipsis()
                            .text_color(c.muted)
                            .child(team.to_owned()),
                        &t.text.status,
                    )
                }))
                .when_some(full, |el, full| {
                    el.tooltip(move |_, cx| cx.new(|_| ui::Tip::new(full.clone())).into())
                }),
        )
    })
    .when(!shows_peer && !preview, |el| el.child(div().flex_1()))
    // An unknown sender is said by the name; the other facts are tags.
    .when(preview, |el| {
        let line = preview_line(item);
        el.child(
            div()
                .id(SharedString::from(format!(
                    "interaction-preview-{}",
                    item.id
                )))
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                // A longer text keeps the room it is shown for; tags are
                // what clips. A shorter one leaves no gap before its tags.
                .child(
                    div()
                        .debug_selector(|| format!("interaction-preview-text-{}", item.id))
                        .when(wider_than_preview(&line, window), |el| {
                            el.min_w(px(t.size.interaction_preview))
                        })
                        .text_ellipsis()
                        .child(line),
                )
                .children(tags.into_iter().map(|(tag, dashed)| {
                    ui::tag(tag, ui::Tone::Quiet)
                        .flex_shrink_0()
                        .when(dashed, |el| el.border_dashed())
                }))
                .when(!facts.is_empty(), |el| {
                    let facts = SharedString::from(facts);
                    el.tooltip(move |_, cx| cx.new(|_| ui::Tip::new(facts.clone())).into())
                }),
        )
    })
    .child(ui::text(
        div()
            .id(SharedString::from(format!(
                "interaction-status-{}",
                item.id
            )))
            .w(px(t.size.interaction_status))
            .flex_shrink_0()
            .flex()
            .justify_end()
            .items_center()
            .gap(px(t.space.s4))
            .overflow_hidden()
            .text_color(if failed { c.attention_text } else { c.muted })
            .map(|el| match state {
                Some((icon, tip)) => el
                    .child(ui::icon(
                        icon,
                        t.size.icon,
                        if failed { c.attention } else { c.muted },
                    ))
                    // Wide, a failure is also said in words.
                    .when(failed && !compact, |el| {
                        el.child(div().min_w_0().text_ellipsis().child("not delivered"))
                    })
                    .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip)).into()),
                // Pending, queued or uncertain stay in words, each distinct.
                None => el.child(div().min_w_0().text_ellipsis().child(status)),
            }),
        &t.text.meta,
    ))
    // Pressed again, the open message closes.
    .on_click(cx.listener(move |view, _, _, cx| {
        if selected {
            view.close_message(cx);
        } else {
            view.choose(id.clone(), cx);
        }
    }));
    row.into_any_element()
}

fn ledger(view: &mut Interactions, window: &Window, cx: &mut Context<Interactions>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    if view.snapshot.is_none() {
        return div()
            .flex_1()
            .child(ui::notice(
                "clock",
                view.error.map_or("Loading this window…", Error::message),
                None,
            ))
            .into_any_element();
    }
    if view.items().is_empty() {
        return div()
            .flex_1()
            .child(ui::empty_state(
                ui::empty_tile("arrow-left-right", c.selected, c.text_2),
                "No interactions in this window",
                ui::interaction_chip("interactions-show-day", "Show 24 hours", false)
                    .on_click(cx.listener(|v, _, _, cx| v.change_window(Preset::Day, cx))),
            ))
            .into_any_element();
    }
    let agent = view.agent.as_deref().unwrap_or_default();
    let history = view
        .snapshot
        .as_ref()
        .and_then(|s| s.summary.coverage.retained_from.as_deref())
        .map(epoch);
    // Narrow, rows say who and how it went, and the rail drops its hours.
    let width = view.rows.get();
    let compact = width > 0. && width < t.size.interaction_compact;
    let rail_w = if compact {
        t.size.interaction_rail_compact
    } else {
        t.size.interaction_rail
    };
    // What the rows have beside the rail; unmeasured, none is assumed.
    let row_w = if width > 0. {
        width - rail_w - t.size.interaction_gutter
    } else {
        0.
    };
    let top = -f32::from(view.scroll.offset().y);
    let viewport = f32::from(view.scroll.bounds().size.height).max(t.size.window_height);
    let margin = t.size.interaction_gap_max;
    let (mut rows, selected_y) = view.with_ledger_cache(|cache| {
        let rail = &cache.rail;
        let spans = &cache.spans;
        let space = RowSpace {
            compact,
            width: row_w,
            swarms: &cache.key.swarms,
        };
        let mut rows = div()
            .relative()
            .w_full()
            .child(super::super::listing::measure(&view.rows, &cx.entity()))
            .h(px(rail.height))
            .pl(px(rail_w + t.size.interaction_gutter));
        let mut rail_layer=div().id("interaction-time-rail").absolute().left_0().top_0().w(px(rail_w)).h(px(rail.height))
            .border_r(px(t.size.hairline)).border_color(c.line)
            .role(gpui::accesskit::Role::Image).aria_label("Recorded state beside the list. Sent marks are on the right, received marks on the left. Time between messages takes compressed space. Unrecorded state is hatched.");
        for band in &cache.bands {
            let top = rail.upper(band.end);
            let bottom = rail.lower(band.start);
            rail_layer = rail_layer.child(
                div()
                    .absolute()
                    .left(px(rail_w - t.space.s28))
                    .top(px(top))
                    .h(px((bottom - top).max(0.)))
                    .w(px(t.size.interaction_band))
                    .child(ui::observation_band(band.state, true)),
            );
        }
        if !compact {
            for &(y, at) in &cache.hour_labels {
                rail_layer = rail_layer.child(ui::text(
                    div()
                        .absolute()
                        .left(px(t.space.s6))
                        .top(px(y - t.space.s6))
                        .text_color(c.muted)
                        .font_family(t.font.mono.clone())
                        .child(time(at)),
                    &t.text.key,
                ));
            }
        }
        for &(tick_y, sent) in &cache.hidden_ticks {
            rail_layer = rail_layer.child(
                div()
                    .absolute()
                    .top(px(tick_y))
                    .left(px(if sent {
                        rail_w - t.space.s18
                    } else {
                        rail_w - t.space.s28 - t.space.s12
                    }))
                    .w(px(t.size.interaction_tick))
                    .h(px(t.space.s2))
                    .bg(c.muted)
                    .opacity(0.3),
            );
        }
        let mut selected_y = None;
        let selected_index = view
            .selected
            .as_ref()
            .and_then(|selected| cache.id_to_index.get(&selected.id).copied());
        for (n, line) in rail.lines.iter().enumerate() {
            if selected_index.is_some_and(|index| match &line.value {
                Row::Message(i) | Row::Member(i) => *i == index,
                Row::Burst {
                    members,
                    expanded: false,
                    ..
                }
                | Row::Conversation { members, .. } => members.contains(&index),
                _ => false,
            }) {
                selected_y = Some(line.y);
            }
            // Geometry is retained for the whole history; only near-visible rows
            // become elements, keeping large retained histories cheap to scroll.
            if line.y + line.height < top - margin || line.y > top + viewport + margin {
                continue;
            }
            let same = |i: usize| {
                cache
                    .message_seconds
                    .get(&(message_time(&view.items()[i]).floor() as i64))
                    .copied()
                    .unwrap_or(0)
                    > 1
            };
            let body = match &line.value {
                Row::Message(i) => message_row(view, *i, false, same(*i), &space, window, cx),
                Row::Member(i) => message_row(view, *i, true, same(*i), &space, window, cx),
                Row::Group {
                    label,
                    count,
                    same_second,
                } => ui::text(
                    div()
                        .h_full()
                        .flex()
                        .items_end()
                        .pb(px(t.space.s6))
                        .gap(px(t.space.s8))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_color(c.muted)
                        .child(label.clone())
                        .child(format!(
                            "{count} {}",
                            if *count == 1 { "message" } else { "messages" }
                        ))
                        .children(same_second.filter(|_| !compact).map(|(at, n)| {
                            div().child(format!(
                                "· {n} in the same second, {}",
                                Local::at(at).map(|l| l.seconds()).unwrap_or_default()
                            ))
                        })),
                    &t.text.meta,
                )
                .into_any_element(),
                Row::Gap { start, end, inside } => ui::text(
                    div()
                        .h_full()
                        .flex()
                        .items_center()
                        .px(px(t.space.s14))
                        .when(*inside, |el| {
                            el.bg(c.surface)
                                .border_t(px(t.size.hairline))
                                .border_l(px(t.size.hairline))
                                .border_r(px(t.size.hairline))
                                .border_dashed()
                                .border_color(c.line)
                        })
                        .text_color(c.faint)
                        .font_family(t.font.mono.clone())
                        .when(line.height >= t.space.s20 + t.space.s2, |el| {
                            el.child(format!(
                                "{} · {}",
                                duration(end - start),
                                observations::describe(spans, *start, *end).0.label()
                            ))
                        }),
                    &t.text.key,
                )
                .into_any_element(),
                Row::Quiet { start, end } => {
                    let (state, summary) = observations::describe(spans, *start, *end);
                    ui::text(
                        div()
                            .id(SharedString::from(format!("interaction-quiet-{n}")))
                            .role(gpui::accesskit::Role::ListItem)
                            .aria_label(format!(
                                "{} to {}: {} without captured Agent Interface Core messages; observed {}",
                                time(*start),
                                time(*end),
                                duration(end - start),
                                summary
                            ))
                            .h_full()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s10))
                            .px(px(t.space.s14))
                            .bg(c.panel)
                            .text_color(c.muted)
                            .child(
                                div()
                                    .w(px(t.space.s18))
                                    .h(px(t.space.s10))
                                    .child(ui::observation_band(state, false)),
                            )
                            .child(format!(
                                "{}–{} · {} without captured Agent Interface Core messages · {}",
                                time(*start),
                                time(*end),
                                duration(end - start),
                                summary
                            )),
                        &t.text.meta,
                    )
                    .into_any_element()
                }
                Row::Burst {
                    key,
                    members,
                    expanded,
                } => {
                    let key = key.clone();
                    let items = view.items();
                    let latest = &items[members[0]];
                    let peer = counterparty(latest, agent);
                    let team = super::team(&cache.key.swarms, peer);
                    let sent = members
                        .iter()
                        .filter(|i| outgoing(&items[**i], agent))
                        .count();
                    let newest = epoch(&latest.accepted_at);
                    let oldest =
                        epoch(&items[*members.last().expect("burst members")].accepted_at);
                    let member_ids: Vec<String> =
                        members.iter().map(|&idx| items[idx].id.clone()).collect();
                    let selected = selected_index.is_some_and(|idx| members.contains(&idx));
                    let preview = shows_preview(row_w, false, true, compact);
                    // A run one way has that way's arrow.
                    let (arrow, tone) = if sent == members.len() {
                        ("arrow-up-right", c.text_2)
                    } else if sent == 0 {
                        ("arrow-down-left", c.info)
                    } else {
                        ("arrow-left-right", c.muted)
                    };
                    let count = div()
                        .flex_shrink_0()
                        .text_color(c.muted)
                        .child(format!("{} messages", members.len()));
                    ui::interaction_row(SharedString::from(format!("burst-{key}")), selected, false)
                        .h(px(t.size.interaction_burst_row))
                        .aria_expanded(*expanded)
                        .aria_label(format!(
                            "{} {} messages with {} from {} to {}, {} received, {} sent",
                            if *expanded { "Collapse" } else { "Expand" },
                            members.len(),
                            team.unwrap_or(actor_name(peer)),
                            time(oldest),
                            time(newest),
                            members.len() - sent,
                            sent
                        ))
                        .when(compact, |el| el.px(px(t.space.s8)).gap(px(t.space.s6)))
                        .child(ui::icon(arrow, t.size.icon, tone))
                        .child(ui::text(
                            div()
                                .w(px(t.size.interaction_time))
                                .flex_shrink_0()
                                .font_family(t.font.mono.clone())
                                .text_color(c.muted)
                                .child(time(newest)),
                            &t.text.key,
                        ))
                        .child(
                            div()
                                .map(|el| {
                                    if preview {
                                        el.w(px(t.size.interaction_who)).flex_shrink_0()
                                    } else {
                                        el.flex_1()
                                    }
                                })
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(t.space.s4))
                                .map(|el| match team {
                                    // A swarm's run is the swarm's; its rows name each member.
                                    Some(team) => el
                                        .child(ui::icon("users", t.size.icon, c.muted))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .text_ellipsis()
                                                .text_color(c.text)
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .child(team.to_owned()),
                                        ),
                                    None => el.child(actor(peer, actor_name(peer))),
                                }),
                        )
                        .map(|el| {
                            if preview {
                                el.child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .gap(px(t.space.s6))
                                        .child(count)
                                        .child(
                                            div()
                                                .min_w_0()
                                                .text_ellipsis()
                                                .child(preview_line(latest)),
                                        ),
                                )
                            } else {
                                el.child(count)
                            }
                        })
                        .child(
                            div()
                                .w(px(t.size.interaction_status))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(c.muted)
                                .child(if compact {
                                    ui::icon(
                                        if *expanded {
                                            "chevron-up"
                                        } else {
                                            "chevron-down"
                                        },
                                        t.size.icon,
                                        c.muted,
                                    )
                                    .into_any_element()
                                } else {
                                    div()
                                        .child(if *expanded { "Collapse" } else { "Expand" })
                                        .into_any_element()
                                }),
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.toggle_expanded(key.clone(), member_ids.clone(), cx);
                        }))
                        .into_any_element()
                }
                Row::Conversation { anchor, members } => {
                    let anchor = anchor.clone();
                    let context = cache
                        .id_to_index
                        .get(&anchor)
                        .map(|&idx| &view.items()[idx])
                        .map(|original| {
                            format!(
                                "the {} message to {}",
                                time(epoch(&original.accepted_at)),
                                actor_name(&original.recipient)
                            )
                        })
                        .unwrap_or_else(|| "a retained message".into());
                    let newest = message_time(&view.items()[members[0]]);
                    let oldest =
                        message_time(&view.items()[*members.last().expect("conversation run")]);
                    let label = format!(
                        "Your conversation about {context} · {} {}, {}–{}",
                        members.len(),
                        if members.len() == 1 {
                            "message"
                        } else {
                            "messages"
                        },
                        time(oldest),
                        time(newest)
                    );
                    ui::interaction_row(
                        SharedString::from(format!(
                            "interaction-conversation-{anchor}-{}",
                            view.items()[members[0]].id
                        )),
                        false,
                        false,
                    )
                    .aria_label(label.clone())
                    .child(ui::icon("message-square", t.size.icon, c.muted))
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("⇄ You"))
                    .child(div().min_w_0().text_ellipsis().child(label))
                    .on_click(
                        cx.listener(move |v, _, _, cx| v.open_discussion(anchor.clone(), cx)),
                    )
                    .into_any_element()
                }
                Row::Edge => {
                    let history_edge = history.is_some_and(|h| h > view.window.start);
                    let at = if history_edge {
                        history.unwrap_or(view.window.start)
                    } else {
                        view.window.start
                    };
                    ui::text(
                        div()
                            .h_full()
                            .flex()
                            .items_center()
                            .text_color(c.muted)
                            .child(format!(
                                "{} {}",
                                if history_edge {
                                    "History starts"
                                } else {
                                    "Window starts"
                                },
                                Local::at(at)
                                    .map(|l| format!("{}, {}", l.date(), l.time()))
                                    .unwrap_or_default(),
                            )),
                        &t.text.meta,
                    )
                    .into_any_element()
                }
            };
            let marks: Vec<_> = match &line.value {
                Row::Message(i) | Row::Member(i) => vec![(*i, line.height / 2.)],
                Row::Burst {
                    members,
                    expanded: false,
                    ..
                }
                | Row::Conversation { members, .. } => {
                    let times: Vec<f64> = members
                        .iter()
                        .map(|i| message_time(&view.items()[*i]))
                        .collect();
                    members.iter().copied().zip(line.marks(&times)).collect()
                }
                _ => vec![],
            };
            for (i, y) in &marks {
                let item = &view.items()[*i];
                let selected = view.selected.as_ref().is_some_and(|s| s.id == item.id);
                if selected {
                    selected_y = Some(line.y);
                }
                let sent = outgoing(item, agent);
                let color = if selected {
                    c.accent
                } else if item.status.value == "failed" {
                    c.attention
                } else if sent {
                    c.text_2
                } else {
                    c.info
                };
                rail_layer = rail_layer.child(
                    div()
                        .absolute()
                        .left(px(if sent {
                            rail_w - t.space.s18
                        } else {
                            rail_w - t.space.s28 - t.space.s12
                        }))
                        .top(px(line.y + y - t.size.hairline))
                        .w(px(if selected {
                            t.space.s14
                        } else {
                            t.size.interaction_tick
                        }))
                        .h(px(if selected {
                            t.size.hairline * 3.
                        } else {
                            t.space.s2
                        }))
                        .child(ui::message_tick(color, !selected && !item.status.delivered)),
                );
                let hovered = view.hovered.as_ref() == Some(&item.id);
                if selected || hovered {
                    rows = rows.child(
                        div()
                            .absolute()
                            .left(px(rail_w - t.space.s18))
                            .top(px(line.y + y))
                            .w(px(t.space.s18 + t.size.interaction_gutter))
                            .h(px(t.size.hairline))
                            .bg(if selected { c.accent } else { c.muted })
                            .opacity(if selected { 1. } else { 0.5 }),
                    );
                }
            }
            if marks.len() > 1 {
                let min = marks.iter().map(|(_, y)| *y).fold(f32::INFINITY, f32::min);
                let max = marks.iter().map(|(_, y)| *y).fold(0., f32::max);
                rail_layer = rail_layer.child(
                    div()
                        .absolute()
                        .left(px(rail_w - t.space.s8))
                        .top(px(line.y + min - t.space.s2))
                        .w(px(t.space.s4))
                        .h(px(max - min + t.space.s4))
                        .border_l(px(t.size.hairline))
                        .border_t(px(t.size.hairline))
                        .border_b(px(t.size.hairline))
                        .border_color(c.muted),
                );
            }
            let card = is_card(&line.value);
            let first = card && (n == 0 || !is_card(&rail.lines[n - 1].value));
            let last = card && (n + 1 == rail.lines.len() || !is_card(&rail.lines[n + 1].value));
            rows = rows.child(
                div()
                    .id(SharedString::from(format!("interaction-line-{n}")))
                    .absolute()
                    .left(px(rail_w + t.size.interaction_gutter))
                    .right_0()
                    .top(px(line.y))
                    .h(px(line.height))
                    .when(card, |el| {
                        el.border_l(px(t.size.hairline))
                            .border_r(px(t.size.hairline))
                            .border_color(c.line)
                    })
                    .when(first, |el| {
                        el.rounded_t(px(t.radius.popover)).overflow_hidden()
                    })
                    .when(last, |el| {
                        el.rounded_b(px(t.radius.popover))
                            .border_b(px(t.size.hairline))
                            .border_color(c.line)
                            .overflow_hidden()
                    })
                    .child(body),
            );
        }
        (rows.child(rail_layer), selected_y)
    });
    if view.reveal && view.scroll.bounds().size.height > px(0.) {
        if let Some(y) = selected_y {
            view.reveal = false;
            if px(y) < -view.scroll.offset().y
                || px(y + t.size.group_row)
                    > -view.scroll.offset().y + view.scroll.bounds().size.height
            {
                view.scroll
                    .set_offset(point(px(0.), px(-(y - t.size.interaction_gap_max).max(0.))));
                cx.notify();
            }
        } else if !view.is_loading_more() {
            view.reveal = false;
        }
    }
    // Layout can clamp a wheel offset after this render (especially near the
    // bottom or after collapsing rows). Reconcile virtualization against the
    // final offset so clamped scrolling never leaves visible rows unpainted.
    // A notify while the window draws brings no frame of its own, so the
    // redraw is scheduled for the next frame.
    let scroll = view.scroll.clone();
    let entity = cx.entity().downgrade();
    rows = rows.child(
        gpui::canvas(
            move |_, window, _| {
                if (-f32::from(scroll.offset().y) - top).abs() > 1. {
                    window.on_next_frame(move |_, cx| {
                        let _ = entity.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, (), _, _| (),
        )
        .absolute()
        .size_full(),
    );
    div()
        .id("interaction-ledger")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .scrolls_y()
        .track_scroll(&view.scroll)
        .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
        .px(px(t.space.s14))
        .child(rows)
        .into_any_element()
}

impl Render for Interactions {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Drawn after its pane, so it keeps its own time and day labels.
        crate::desktop::views::Clock::begin();
        let drawn = self.draw(window, cx).into_any_element();
        self.clock.end(self.visible.clone(), cx);
        drawn
    }
}

impl Interactions {
    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        if self
            .ask_after_read
            .as_ref()
            .is_some_and(|id| self.selected.as_ref().is_some_and(|m| m.id == *id))
        {
            self.ask_after_read = None;
            self.ask(window, cx);
        }
        let width = self.width.clone();
        let origin = self.origin.clone();
        let entity = cx.entity().downgrade();
        // A new width is drawn on the next frame: a notify while the window
        // draws brings no frame of its own.
        let tracker = gpui::canvas(
            move |bounds, window, _| {
                origin.set(bounds.origin);
                let next = f32::from(bounds.size.width);
                if (width.get() - next).abs() > 1. {
                    width.set(next);
                    window.on_next_frame(move |_, cx| {
                        let _ = entity.update(cx, |view, cx| {
                            view.auto_select_split(cx);
                            cx.notify();
                        });
                    });
                }
            },
            |_, (), _, _| (),
        )
        .absolute()
        .size_full();
        let split = self.split();
        let mut frame = div()
            .relative()
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(quick_header(self, cx))
            // Side by side, the messages have a bar of their own.
            .when(!split, |frame| frame.child(toolbar(self, cx)));
        // Text not drawn this frame cannot be selected or copied.
        self.selection.borrow_mut().begin();
        let main = if split && summary(self).is_some() {
            quick_split(self, window, cx)
        } else if self.snapshot.is_none() && self.selected.is_none() {
            match self.error {
                Some(error) => div()
                    .flex_1()
                    .child(ui::empty_state(
                        ui::empty_tile("arrow-left-right", c.selected, c.muted),
                        "Interaction history unavailable",
                        error.message(),
                    ))
                    .into_any_element(),
                None => {
                    let mut rows = div()
                        .flex_1()
                        .p(px(t.space.s14))
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s10));
                    for i in 0..5 {
                        rows = rows.child(
                            div()
                                .id(i)
                                .h(px(t.size.group_row * 2.))
                                .bg(c.panel)
                                .rounded(px(t.radius.popover)),
                        );
                    }
                    rows.child("Loading interaction history…")
                        .into_any_element()
                }
            }
        } else if self.agent.is_none() {
            let list = agents(self, cx);
            list_frame(list)
        } else {
            let mut content = div().flex_1().min_h_0().min_w_0().flex();
            if self.selected.is_none() {
                let list = ledger(self, window, cx);
                content = content.child(list_frame(list));
            } else if let Some(conversation) = self
                .conversation
                .clone()
                .filter(|_| self.discussion_open(cx))
            {
                // Too narrow for both, the conversation takes the open
                // message's place; closing it brings the message back.
                content = content.child(conversation.update(cx, |c, cx| {
                    c.fills = true;
                    c.panel(window, cx)
                }));
            } else {
                self.selection.borrow_mut().begin();
                let reader = reader::body(self, cx);
                self.selection.borrow_mut().finish();
                content = content.child(div().h_full().min_w_0().flex_1().child(reader));
            }
            content.into_any_element()
        };
        self.selection.borrow_mut().finish();
        frame = frame.child(div().relative().flex_1().min_h_0().flex().child(main));
        if let Some(error) = self.detail_error.filter(|_| self.selected.is_none()) {
            frame = frame.child(ui::notice("info", error.message(), None));
        }
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.state_error.is_some())
        {
            frame=frame.child(ui::notice("info",if self.snapshot.as_ref().is_some_and(|s|s.states.is_some()) {"State history stopped updating. The last observations remain; uncovered time is not recorded."} else {"Observed state history is unavailable. Uncovered time stays marked as not recorded."},None));
        }
        if let Some(error) = self.error.filter(|_| self.snapshot.is_some()) {
            frame = frame.child(ui::notice("unplug", error.message(), None));
        }
        frame
            .child(tracker)
            .children(menus(self, window, cx))
            .child(selection::events(cx))
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                if view.key(&event.keystroke, window, cx) {
                    cx.stop_propagation();
                }
            }))
    }
}

/// A quick view wide enough for its agents, the chosen agent's messages and
/// the open message, or its conversation, side by side.
fn quick_split(
    view: &mut Interactions,
    window: &mut Window,
    cx: &mut Context<Interactions>,
) -> AnyElement {
    let t = tokens();
    let open = view.selected.is_some();
    // Too narrow for three columns, the agents step aside while a message
    // is open.
    let agents_shown = !open
        || view.width.get() >= t.size.quick_list + t.size.quick_messages + t.size.quick_reader;
    let agents = quick_agents(view, cx);
    let agents = div()
        .w(px(t.size.quick_list))
        .flex_shrink_0()
        .h_full()
        .border_r(px(t.size.hairline))
        .border_color(ui::rule())
        .child(agents);
    let bar = messages_bar(view, cx);
    let list = ledger(view, window, cx);
    let messages = div()
        .h_full()
        .min_w_0()
        .flex()
        .flex_col()
        .map(|column| {
            if open {
                column.w(px(t.size.quick_messages)).flex_shrink_0()
            } else {
                column.flex_1()
            }
        })
        .child(bar)
        .child(list_frame(list));
    let mut row = div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .when(agents_shown, |row| row.child(agents))
        .child(messages);
    if open {
        let conversation = view
            .conversation
            .clone()
            .filter(|_| view.discussion_open(cx));
        let place = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .border_l(px(t.size.hairline))
            .border_color(ui::rule());
        row = row.child(match conversation {
            // The conversation takes the open message's place.
            Some(conversation) => place.child(conversation.update(cx, |conversation, cx| {
                conversation.fills = true;
                conversation.panel(window, cx)
            })),
            None => {
                view.selection.borrow_mut().begin();
                let reader = reader::body(view, cx);
                view.selection.borrow_mut().finish();
                place.flex_col().child(reader)
            }
        });
    }
    row.into_any_element()
}

/// The quick view's agents: search, then a line for each with its state, a
/// warning when a message of its was not delivered, and when it last spoke;
/// under one, the running swarms it started, which open to their members.
fn quick_agents(view: &Interactions, cx: &mut Context<Interactions>) -> gpui::Div {
    let t = tokens();
    let query = view.find.read(cx).value().to_lowercase();
    let hit = |name: &str| name.to_lowercase().contains(&query);
    // A member's line starts under its swarm's name.
    let step = t.size.agent_symbol + t.space.s8;
    let mut rows = div().gap(px(t.space.s2));
    for lead in led(view) {
        // A swarm found by its name or a member's keeps the agent above it.
        let own = query.is_empty() || hit(&lead.agent.agent.name);
        let swarms: Vec<_> = lead
            .swarms
            .iter()
            .filter(|(s, members)| {
                own || hit(&s.name) || members.iter().any(|m| hit(&m.agent.name))
            })
            .collect();
        if !own && swarms.is_empty() {
            continue;
        }
        rows = rows.children(agent_row(view, lead.agent, 0., cx));
        for (swarm, members) in swarms {
            let open = view.swarms_open.contains(&swarm.name)
                || members
                    .iter()
                    .any(|m| m.agent.id.is_some() && m.agent.id == view.agent);
            let shown: Vec<_> = members
                .iter()
                .filter(|m| open || (!query.is_empty() && hit(&m.agent.name)))
                .collect();
            rows = rows.child(swarm_row(view, swarm, members, !shown.is_empty(), step, cx));
            for member in shown {
                rows = rows.children(agent_row(view, member, step * 2., cx));
            }
        }
    }
    crate::desktop::views::reader::list_column(
        "interaction-quick-agents",
        div().child(crate::desktop::views::reader::search(
            &view.find,
            "Find an agent",
            cx,
        )),
        rows,
    )
}

/// A running swarm under the agent that started it: the users icon, in the
/// accent while a member works, its name, while closed a warning when a
/// member's message was not delivered, and its members' latest time.
/// Pressing it shows or hides its members.
fn swarm_row(
    view: &Interactions,
    swarm: &agent_interface_roster::Swarm,
    members: &[&api::AgentSummary],
    open: bool,
    indent: f32,
    cx: &mut Context<Interactions>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let working = members.iter().any(|m| {
        let status = view.agents.get(&m.agent.name);
        !status.stale && status.state.working()
    });
    let latest = members
        .iter()
        .filter_map(|m| m.latest.as_ref().map(|l| epoch(&l.time)))
        .max_by(f64::total_cmp)
        .map(time);
    // Closed, it carries its members' warning, as their own lines would.
    let failed: u64 = if open {
        0
    } else {
        members.iter().map(|m| m.counts.not_delivered).sum()
    };
    let name = swarm.name.clone();
    let mut label = format!("Swarm {name}, {} members", members.len());
    if failed > 0 {
        label += &format!(", {failed} not delivered");
    }
    ui::text(
        div()
            .id(SharedString::from(format!("interaction-swarm-{name}")))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.interaction_swarm))
            .pl(px(t.space.s10 + indent))
            .pr(px(t.space.s8))
            .rounded(px(t.radius.row))
            .whitespace_nowrap()
            .cursor_pointer()
            .hover(|row| row.bg(c.hover))
            .aria_expanded(open)
            .aria_label(label),
        &t.text.row,
    )
    .child(ui::icon(
        "users",
        t.size.icon,
        if working { c.accent } else { c.muted },
    ))
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .text_color(c.text_2)
            .child(name.clone()),
    )
    .when(failed > 0, |row| {
        let tip = SharedString::from(format!("{failed} not delivered"));
        row.child(
            div()
                .id(SharedString::from(format!(
                    "interaction-swarm-failed-{name}"
                )))
                .flex_shrink_0()
                .flex()
                .child(ui::icon(
                    "triangle-alert",
                    t.size.icon - 1.,
                    c.attention_text,
                ))
                .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into()),
        )
    })
    .when_some(latest, |row, latest| {
        row.child(ui::text(
            div()
                .flex_shrink_0()
                .font_family(t.font.mono.clone())
                .text_color(c.muted)
                .child(latest),
            &t.text.key,
        ))
    })
    .on_click(cx.listener(move |view, _, _, cx| {
        if !view.swarms_open.remove(&name) {
            view.swarms_open.insert(name.clone());
        }
        cx.notify();
    }))
    .into_any_element()
}

/// One agent's line in the quick view's agents, `indent` further in under a
/// swarm.
fn agent_row(
    view: &Interactions,
    item: &api::AgentSummary,
    indent: f32,
    cx: &mut Context<Interactions>,
) -> Option<AnyElement> {
    let (t, c) = (tokens(), colors());
    let id = item.agent.id.clone()?;
    let chosen = view.agent.as_ref() == Some(&id);
    let status = view.agents.get(if item.agent.retired {
        ""
    } else {
        &item.agent.name
    });
    // Its state, stale or retired too, is under the pointer.
    let state = SharedString::from(if item.agent.retired {
        "retired".to_owned()
    } else {
        status.label.clone()
    });
    let failed = item.counts.not_delivered;
    let latest = item.latest.as_ref().map(|l| time(epoch(&l.time)));
    Some(
        ui::text(
            div()
                .id(SharedString::from(format!("interaction-agent-{id}")))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s8))
                .h(px(t.size.interaction_agent))
                .pl(px(t.space.s10 + indent))
                .pr(px(t.space.s8))
                .rounded(px(t.radius.row))
                .whitespace_nowrap()
                .cursor_pointer()
                .when(chosen, |row| row.bg(c.selected))
                .when(!chosen, |row| row.hover(|row| row.bg(c.hover)))
                .aria_label(format!(
                    "{}, {state}: {} sent, {} received, {failed} not delivered",
                    item.agent.name, item.counts.sent, item.counts.received
                )),
            &t.text.row,
        )
        .child(ui::agent_symbol(ui::shown_state(
            status.state,
            status.stale,
        )))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(if chosen { c.text } else { c.text_2 })
                .child(item.agent.name.clone()),
        )
        .when(failed > 0, |row| {
            let tip = SharedString::from(format!("{failed} not delivered"));
            row.child(
                div()
                    .id(SharedString::from(format!("interaction-agent-failed-{id}")))
                    .flex_shrink_0()
                    .flex()
                    .child(ui::icon(
                        "triangle-alert",
                        t.size.icon - 1.,
                        c.attention_text,
                    ))
                    .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into()),
            )
        })
        .when_some(latest, |row, latest| {
            row.child(ui::text(
                div()
                    .flex_shrink_0()
                    .font_family(t.font.mono.clone())
                    .text_color(c.muted)
                    .child(latest),
                &t.text.key,
            ))
        })
        .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(state.clone())).into())
        .on_click(cx.listener(move |view, _, _, cx| {
            if view.agent.as_ref() != Some(&id) {
                // Another agent beside it keeps the way back.
                let returning = view.return_on_back;
                view.open_agent(id.clone(), cx);
                view.return_on_back = returning;
            }
        }))
        .into_any_element(),
    )
}

/// Over the chosen agent's messages: its name and what they hold as
/// filtered, newer messages waiting, the counterparty while there is more
/// than one, and Both, Sent or Received.
fn messages_bar(view: &Interactions, cx: &mut Context<Interactions>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let agent = view.agent.clone().unwrap_or_default();
    // An open message takes the place of the counts.
    let open = view.selected.is_some();
    // Counted from the pages read so far, they are at least that many until
    // the window's history is read in full.
    let partial = view.is_loading_more()
        || view
            .snapshot
            .as_ref()
            .and_then(|s| s.history.as_ref())
            .is_some_and(|page| page.coverage.truncated);
    let more = if partial { "+" } else { "" };
    // Before the first history page arrives there is nothing to count yet.
    let read = view.snapshot.as_ref().is_some_and(|s| s.history.is_some());
    let counts = (!open && read).then(|| {
        view.with_ledger_cache(|cache| {
            let items = view.items();
            let sent = cache
                .filtered
                .iter()
                .filter(|&&i| outgoing(&items[i], &agent))
                .count();
            let received = cache.filtered.len() - sent;
            format!("{sent}{more} sent · {received}{more} received")
        })
    });
    ui::text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            // Too narrow for one line, the controls wrap whole.
            .flex_wrap()
            .min_h(px(t.size.view_toolbar))
            .py(px(t.space.s6))
            .pl(px(t.space.s16))
            .pr(px(t.space.s12))
            .whitespace_nowrap()
            .text_color(c.muted)
            .border_b(px(t.size.hairline))
            .border_color(ui::rule()),
        &t.text.status,
    )
    // Side by side there is no toolbar: after a pivot, the way back leads.
    .when(!view.back.is_empty(), |bar| {
        bar.child(
            ui::interaction_back_button(
                "interactions-pivot-back",
                SharedString::from(back_name(view).to_owned()),
            )
            .flex_shrink_0()
            .on_click(cx.listener(|view, _, _, cx| view.back_agent(cx))),
        )
    })
    .child(ui::text(
        div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .font_family(t.font.mono.clone())
            .text_color(c.text)
            .child(agent_name(view, &agent)),
        &t.text.row,
    ))
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .children(counts),
    )
    .when(view.pending.is_some(), |bar| {
        bar.child(new_activity(view, cx).flex_shrink_0())
    })
    .when(peers_shown(view), |bar| {
        bar.child(peers(view, cx).flex_shrink_0())
    })
    .child(directions(view, cx).flex_shrink_0())
}

fn recorded_link(from: &Interaction, to: &Interaction) -> bool {
    from.relations.iter().any(|r| {
        let source = r.source_interaction_id.as_deref().unwrap_or(&from.id);
        matches!(r.target.kind.as_str(), "interaction" | "owner_request")
            && ((source == from.id && r.target.id == to.id)
                || (source == to.id && r.target.id == from.id))
    })
}

fn wait_label(item: &Interaction) -> Option<String> {
    let queued = item
        .lifecycle
        .items
        .iter()
        .filter(|e| e.kind == "queued")
        .map(|e| epoch(&e.time))
        .min_by(f64::total_cmp);
    let delivered = item
        .lifecycle
        .items
        .iter()
        .filter(|e| {
            e.kind == "delivered"
                || e.outcome.as_deref().is_some_and(|outcome| {
                    matches!(outcome, "delivered" | "acknowledged" | "handed_off")
                })
        })
        .map(|e| epoch(&e.time))
        .min_by(f64::total_cmp);
    let waited = queued
        .zip(delivered)
        .map(|(a, b)| b - a)
        .filter(|s| *s >= 60.);
    match (waited, item.attempt_count > 1) {
        (Some(seconds), true) => Some(format!(
            "waited {} · {} attempts",
            duration(seconds),
            item.attempt_count
        )),
        (Some(seconds), false) => Some(format!("waited {}", duration(seconds))),
        (None, true) => Some(format!("{} attempts", item.attempt_count)),
        _ => None,
    }
}

fn is_card(row: &Row) -> bool {
    !matches!(
        row,
        Row::Group { .. } | Row::Edge | Row::Gap { inside: false, .. }
    )
}

fn empty_agent(item: &api::AgentSummary) -> String {
    item.previous
        .as_ref()
        .map(|previous| {
            format!(
                "No interactions in this window · last recorded {}",
                Local::at(epoch(&previous.time))
                    .map(|at| format!("{}, {}", at.date(), at.time()))
                    .unwrap_or_default()
            )
        })
        .unwrap_or_else(|| "No interactions recorded in this window".into())
}
