//! Team: who works where. Agents grouped by folder, tag, swarm or machine, with
//! their states; ⌥-click opens an agent's card beside this pane.

use std::collections::{BTreeMap, HashSet};

use agent_interface_model::View;
use agent_interface_roster::views::{Member, Team};
use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};

use super::{Grouping, TeamAgentAction, ViewEvent, ViewPane, home, line, mono, since};
use crate::desktop::{
    agent_groups::{self, MachinePresence},
    components::{self as ui, AgentState, Tone},
    design::{colors, tokens},
};

fn state(member: &Member, pane: &ViewPane) -> AgentState {
    pane.agents.get(&member.name).state
}

fn rank(member: &Member, pane: &ViewPane) -> (u8, String) {
    let status = pane.agents.get(&member.name);
    (status.rank(), member.name.to_ascii_lowercase())
}

pub(super) fn body(pane: &ViewPane, team: &Team, cx: &mut Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let multi_machine = pane.agents.is_multi_machine(&team.members);
    let active_grouping = if pane.grouping == Grouping::Machine && !multi_machine {
        Grouping::Folder
    } else {
        pane.grouping
    };
    let mut online = 0usize;
    let mut stale_count = 0usize;
    let mut needing = 0usize;
    let mut working = 0usize;
    let mut idle = 0usize;
    let mut offline = 0usize;
    let mut unknown = 0usize;
    let mut unavailable = 0usize;
    for member in &team.members {
        let status = pane.agents.get(&member.name);
        if status.stale {
            stale_count += 1;
            continue;
        }
        if status.online {
            online += 1;
        }
        if status.state.needs_you() {
            needing += 1;
        }
        if status.state.working() {
            working += 1;
        }
        match status.state {
            AgentState::Idle => idle += 1,
            AgentState::Offline => offline += 1,
            AgentState::Unknown => unknown += 1,
            AgentState::Unavailable => unavailable += 1,
            _ => {}
        }
    }
    let mut grouping = ui::segments();
    let choices: &[(&'static str, Grouping)] = if multi_machine {
        &[
            ("Folder", Grouping::Folder),
            ("Tag", Grouping::Tag),
            ("Swarm", Grouping::Swarm),
            ("Machine", Grouping::Machine),
        ]
    } else {
        &[
            ("Folder", Grouping::Folder),
            ("Tag", Grouping::Tag),
            ("Swarm", Grouping::Swarm),
        ]
    };
    for &(label, choice) in choices {
        grouping = grouping.child(
            ui::segment(
                SharedString::from(format!("team-by-{label}")),
                label,
                choice == active_grouping,
            )
            .on_click(cx.listener(move |pane, _, _, cx| {
                pane.grouping = choice;
                cx.notify();
            })),
        );
    }
    let header = ui::quick_header("Team")
        .child(format!(
            "{} · {online} online",
            match team.members.len() {
                1 => "1 agent".to_string(),
                n => format!("{n} agents"),
            }
        ))
        .child(div().flex_1())
        .child(grouping);

    let summary = ui::text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s16))
            .h(px(t.size.view_toolbar))
            .border_b(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.muted),
        &t.text.status,
    )
    .child(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .text_color(c.attention_text)
            .child(ui::agent_symbol(AgentState::NeedsYou))
            .child(format!("{needing} need you")),
    )
    .child(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .text_color(c.accent_text)
            .child(ui::agent_symbol(if working > 0 {
                AgentState::Working
            } else {
                AgentState::Idle
            }))
            .child(format!("{working} active")),
    )
    .child(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .child(ui::agent_symbol(AgentState::Idle))
            .child(format!("{idle} idle")),
    )
    .child(format!("{offline} offline"))
    .when(stale_count > 0, |el| {
        el.child(
            div()
                .text_color(c.attention_text)
                .child(format!("{stale_count} stale")),
        )
    })
    .when(unknown > 0, |el| {
        el.child(format!("{unknown} status unknown"))
    })
    .when(unavailable > 0, |el| {
        el.child(format!("{unavailable} status unavailable"))
    });

    let column = match active_grouping {
        Grouping::Folder => folders(pane, team, cx),
        Grouping::Tag => by_tag(pane, team, cx),
        Grouping::Swarm => swarms(pane, team, cx),
        Grouping::Machine => by_machine(pane, team, cx),
    };
    let notice = pane.team_notice.as_ref().map(|message| {
        ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s8))
                .py(px(t.space.s6))
                .bg(c.panel)
                .border_b(px(t.size.hairline))
                .border_color(c.line)
                .text_color(c.text_2),
            &t.text.status,
        )
        .child(div().flex_1().min_w_0().child(line(message)))
        .child(
            ui::icon_button("team-notice-dismiss", "x").on_click(cx.listener(|pane, _, _, cx| {
                pane.team_notice = None;
                cx.notify();
            })),
        )
    });
    div()
        .size_full()
        .flex()
        .flex_col()
        // The header spans the panel, clear of its buttons.
        .child(header)
        .child(ui::grouped_strip(summary))
        .children(notice.map(ui::grouped_strip))
        .child(ui::grouped_page("team-rows", column))
        .into_any_element()
}

fn plural(count: usize) -> String {
    format!("{count} agent{}", if count == 1 { "" } else { "s" })
}

fn name_of(path: &str) -> &str {
    path.rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

fn parent(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit_once('/')
        .map_or("", |(parent, _)| parent)
}

/// Whether an agent coordinates its folder: its own folder is named so.
fn coordinates(member: &Member) -> bool {
    name_of(&member.dir) == "coordinator"
}

/// One card of agents, with tree guides for the agents a coordinator leads.
fn card(
    pane: &ViewPane,
    members: &[&Member],
    group: &str,
    lead: Option<&Member>,
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    let mut card = ui::group_card();
    let mut first = true;
    if let Some(lead) = lead {
        card = card.child(agent_row(pane, lead, "", group, true, cx));
        first = false;
    }
    // A coordinator leads the agents in its own folder; others on the card
    // follow without a guide.
    let (led, rest): (Vec<&Member>, Vec<&Member>) = members
        .iter()
        .copied()
        .filter(|member| lead.is_none_or(|lead| lead.name != member.name))
        .partition(|member| lead.is_some_and(|lead| parent(&member.dir) == parent(&lead.dir)));
    for (index, member) in led.iter().enumerate() {
        let guide = if index + 1 == led.len() {
            "└ "
        } else {
            "├ "
        };
        card = card.child(agent_row(pane, member, guide, group, first, cx));
        first = false;
    }
    for member in rest {
        card = card.child(agent_row(pane, member, "", group, first, cx));
        first = false;
    }
    card
}

/// Agents by the folder they work in, ordered by path so a folder's
/// subfolders follow it, lone folders last. A folder's coordinator comes first and leads the
/// others; a subfolder without one says which coordinator above leads it.
fn folders(pane: &ViewPane, team: &Team, cx: &mut Context<ViewPane>) -> gpui::Div {
    let mut groups: BTreeMap<(bool, String), Vec<&Member>> = BTreeMap::new();
    for member in &team.members {
        let folder = parent(&member.dir).to_owned();
        groups
            .entry((folder.is_empty(), folder))
            .or_default()
            .push(member);
    }
    // Each folder's coordinator, to find the nearest one above a folder.
    let leads: BTreeMap<&str, &Member> = groups
        .iter()
        .filter_map(|((_, folder), members)| {
            let lead = members.iter().copied().find(|member| coordinates(member))?;
            Some((folder.as_str(), lead))
        })
        .collect();
    // Team folders first; a folder holding one agent that no coordinator
    // leads, such as a scratch directory, follows them.
    let mut order: Vec<_> = groups.iter().collect();
    order.sort_by_key(|((empty, folder), members)| {
        let lone = members.len() == 1
            && !leads.contains_key(folder.as_str())
            && led_from(&leads, folder).is_none();
        (*empty, lone, folder.clone())
    });
    let mut column = div();
    for ((_, folder), members) in order {
        let mut members = members.clone();
        members.sort_by_key(|member| rank(member, pane));
        let lead = leads.get(folder.as_str()).copied();
        let above = lead.is_none().then(|| led_from(&leads, folder)).flatten();
        let (title, mut note) = if folder.is_empty() {
            ("No folder".to_owned(), plural(members.len()))
        } else {
            (
                name_of(folder).to_owned(),
                format!("{} · {}", home(folder), plural(members.len())),
            )
        };
        if let Some(above) = above {
            note.push_str(&format!(" · led by {}", above.name));
        }
        column = column
            .child(ui::group_title(title, note))
            .child(card(pane, &members, folder, lead, cx));
    }
    column
}

/// The coordinator of the nearest folder above `folder` that has one.
fn led_from<'a>(leads: &BTreeMap<&str, &'a Member>, folder: &str) -> Option<&'a Member> {
    let mut at = parent(folder);
    while !at.is_empty() {
        if let Some(lead) = leads.get(at) {
            return Some(lead);
        }
        at = parent(at);
    }
    None
}

fn by_tag(pane: &ViewPane, team: &Team, cx: &mut Context<ViewPane>) -> gpui::Div {
    let mut groups: BTreeMap<(bool, String), Vec<&Member>> = BTreeMap::new();
    for member in &team.members {
        if member.tags.is_empty() {
            groups
                .entry((true, String::new()))
                .or_default()
                .push(member);
        }
        for tag in &member.tags {
            groups.entry((false, tag.clone())).or_default().push(member);
        }
    }
    let mut column = div();
    for ((_, tag), mut members) in groups {
        members.sort_by_key(|member| rank(member, pane));
        let label = if tag.is_empty() {
            ui::tag("no tag", Tone::Quiet)
        } else {
            ui::tag(tag.clone(), Tone::Tag)
        };
        column = column
            .child(ui::group_label(label, plural(members.len())))
            .child(card(pane, &members, &tag, None, cx));
    }
    column
}

fn swarms(pane: &ViewPane, team: &Team, cx: &mut Context<ViewPane>) -> gpui::Div {
    let mut column = div();
    if team.swarms.is_empty() {
        column = column.child(ui::group_note("No swarm is running."));
    }
    let mut in_swarm: HashSet<&str> = HashSet::new();
    for swarm in &team.swarms {
        let swarm_members: HashSet<&str> = swarm.members.iter().map(String::as_str).collect();
        in_swarm.extend(swarm_members.iter().copied());
        let members: Vec<&Member> = team
            .members
            .iter()
            .filter(|member| swarm_members.contains(member.name.as_str()))
            .collect();
        let note = [
            (!swarm.repo.is_empty()).then(|| swarm.repo.clone()),
            swarm.issue.map(|n| format!("issue #{n}")),
            Some(plural(members.len())),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        column = column
            .child(ui::group_title(swarm.name.clone(), note))
            .child(card(pane, &members, &swarm.name, None, cx));
    }
    let outside: Vec<&Member> = team
        .members
        .iter()
        .filter(|member| !in_swarm.contains(member.name.as_str()))
        .collect();
    if !outside.is_empty() {
        column = column
            .child(ui::group_title("Not in a swarm", plural(outside.len())))
            .child(card(pane, &outside, "", None, cx));
    }
    column
}

/// Group all configured agents by their full machine ID, showing each machine's
/// live reachability (`online`, `offline · last seen …`, `not in profile`, or
/// `status unknown`), with local agents first and `machine: null` separately.
fn by_machine(pane: &ViewPane, team: &Team, cx: &mut Context<ViewPane>) -> gpui::Div {
    let local_id = pane.agents.local_machine_id();
    let (machines, machines_read) = pane.agents.machines();
    let mut local: Vec<&Member> = Vec::new();
    let mut unplaced: Vec<&Member> = Vec::new();
    let mut remote: BTreeMap<String, Vec<&Member>> = BTreeMap::new();
    let mut remote_names: BTreeMap<String, String> = BTreeMap::new();

    for member in &team.members {
        match &member.machine {
            None => unplaced.push(member),
            Some(machine)
                if local_id
                    .as_deref()
                    .is_none_or(|local| local == machine.id.as_str()) =>
            {
                local.push(member);
            }
            Some(machine) => {
                remote_names
                    .entry(machine.id.clone())
                    .or_insert_with(|| machine.name.clone());
                remote.entry(machine.id.clone()).or_default().push(member);
            }
        }
    }

    let mut column = div();
    let local_profile = local_id
        .as_deref()
        .and_then(|id| machines.iter().find(|machine| machine.id == id));
    let local_name = local_profile
        .map(|machine| agent_interface_roster::profiles::setup::one_line(&machine.name))
        .filter(|name| !name.is_empty())
        .or_else(|| {
            pane.connection
                .as_ref()
                .and_then(|conn| conn.machine_name().map(str::to_owned))
        })
        .unwrap_or_else(|| "This machine".into());
    let local_note = format!("this machine · online · {}", plural(local.len()));
    local.sort_by_key(|member| rank(member, pane));
    column = column.child(ui::group_title(local_name, local_note));
    if !local.is_empty() {
        column = column.child(card(pane, &local, "machine-local", None, cx));
    }

    // Known remote machines in the service's order first, then unknown IDs.
    let mut ordered: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for machine in &machines {
        if local_id
            .as_deref()
            .is_some_and(|local| local != machine.id.as_str())
            && seen.insert(machine.id.clone())
        {
            ordered.push(machine.id.clone());
        }
    }
    let mut unknown: Vec<(String, String)> = remote
        .keys()
        .filter(|id| !seen.contains(*id))
        .map(|id| {
            let name = agent_groups::machine_display_name(
                remote_names.get(id).map(String::as_str).unwrap_or(""),
                id,
            );
            (name.to_ascii_lowercase(), id.clone())
        })
        .collect();
    unknown.sort();
    ordered.extend(unknown.into_iter().map(|(_, id)| id));

    for id in ordered {
        let profile_machine = machines.iter().find(|machine| machine.id == id);
        let raw_name = profile_machine
            .map(|machine| machine.name.as_str())
            .filter(|name| !name.trim().is_empty())
            .or_else(|| remote_names.get(&id).map(String::as_str))
            .unwrap_or("");
        let name = agent_groups::machine_display_name(raw_name, &id);
        let presence: MachinePresence =
            agent_groups::machine_presence(&id, &machines, machines_read);
        let mut members = remote.remove(&id).unwrap_or_default();
        members.sort_by_key(|member| rank(member, pane));
        let note = format!("{} · {}", presence.label(), plural(members.len()));
        column = column.child(ui::group_title(name, note));
        if !members.is_empty() {
            column = column.child(card(pane, &members, &format!("machine-{id}"), None, cx));
        }
    }

    if !unplaced.is_empty() {
        unplaced.sort_by_key(|member| rank(member, pane));
        column = column
            .child(ui::group_title(
                "Never started",
                format!("no machine yet · {}", plural(unplaced.len())),
            ))
            .child(card(pane, &unplaced, "machine-null", None, cx));
    }

    column
}

/// One agent on a card: its state, name, CLI and tags, what it is doing and
/// for how long. `guide` draws its place under a coordinator.
fn agent_row(
    pane: &ViewPane,
    member: &Member,
    guide: &'static str,
    group: &str,
    first: bool,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let status = pane.agents.get(&member.name);
    let state = state(member, pane);
    let name = member.name.clone();
    let registration = member.registration_id.clone();
    let local_id = pane.agents.local_machine_id();
    let remote_badge = (pane.grouping != Grouping::Machine)
        .then(|| {
            member
                .machine
                .as_ref()
                .filter(|machine| {
                    local_id
                        .as_deref()
                        .is_some_and(|local| local != machine.id.as_str())
                })
                .map(|machine| pane.agents.machine_display_name(machine))
        })
        .flatten();
    let busy_action = pane.team_actions_in_flight.contains(&name);
    let can_act = pane.connection.is_some();
    // An agent can appear in several groups; each row needs its own identity.
    let id = SharedString::from(format!("team-{group}-{name}-{}", guide.len()));
    let action_btn = |label: &'static str, suffix: &'static str, action: TeamAgentAction| {
        let agent_name = name.clone();
        let reg = registration.clone();
        ui::segment(SharedString::from(format!("{id}-{suffix}")), label, false)
            .when(busy_action, |el| el.opacity(0.4))
            .on_click(cx.listener(move |pane, _, _, cx| {
                cx.stop_propagation();
                pane.run_team_action(agent_name.clone(), reg.clone(), action, cx);
            }))
    };
    div()
        .id(id.clone())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s8))
        .h(px(t.size.group_row))
        .px(px(t.space.s14))
        .when(!first, |el| {
            el.border_t(px(t.size.hairline)).border_color(c.line)
        })
        .when(registration.is_some(), |el| {
            el.cursor_pointer().hover(|el| el.bg(colors().hover))
        })
        .when(state == AgentState::Offline || status.stale, |el| {
            el.opacity(0.75)
        })
        .when(!guide.is_empty(), |el| {
            el.child(mono(guide).text_color(c.faint))
        })
        .child(ui::agent_symbol(ui::shown_state(
            status.state,
            status.stale,
        )))
        .child(
            ui::text(div().flex_shrink_0(), &t.text.row)
                .text_color(if !status.stale && (state.working() || state.needs_you()) {
                    c.text
                } else {
                    c.muted
                })
                .child(super::selection::row_text(pane, &name, cx)),
        )
        .child(ui::badge(member.runtime.clone()))
        .when_some(remote_badge, |el, machine| {
            el.child(ui::tag(machine, Tone::Quiet))
        })
        .when(coordinates(member), |el| {
            el.child(ui::tag("coordinator", Tone::Plain))
        })
        .child(
            ui::text(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child(super::selection::row_text(
                pane,
                &member.tags.join(" · "),
                cx,
            )),
        )
        // What it waits on and its run counts give way well before its
        // state, which gives way last so the row's buttons stay in sight.
        .children(status.line.as_deref().map(|text| {
            ui::text(
                div()
                    .flex_shrink(100.0)
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(if status.stale {
                        c.attention_text
                    } else {
                        c.muted
                    }),
                &t.text.meta,
            )
            .child(super::selection::row_text(pane, &line(text), cx))
        }))
        .child(ui::text(ui::agent_status_text(&status), &t.text.meta))
        .when(can_act, |el| {
            let mut controls = div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s4));
            if state == AgentState::Offline {
                controls = controls
                    .child(action_btn(
                        "Resume",
                        "resume",
                        TeamAgentAction::Start { resume: true },
                    ))
                    .child(action_btn(
                        "Start",
                        "start",
                        TeamAgentAction::Start { resume: false },
                    ));
            } else {
                controls = controls
                    .child(action_btn("Restart", "restart", TeamAgentAction::Restart))
                    .child(action_btn("Stop", "stop", TeamAgentAction::Stop));
            }
            el.child(controls)
        })
        .child(
            ui::text(
                // Blank for a live agent, its column gives way first.
                div()
                    .flex_shrink(100.0)
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .w(px(t.size.pane_header + t.space.s8))
                    .text_right()
                    .text_color(c.muted),
                &t.text.meta,
            )
            // Core's time for a live agent is when it was last read, not
            // when its state began; only an offline agent's says something.
            .child(if state == AgentState::Offline {
                since(status.since)
            } else {
                String::new()
            }),
        )
        .on_click(cx.listener(move |pane, event: &gpui::ClickEvent, _, cx| {
            if !pane.selection.borrow().dragged(event)
                && let Some(event) =
                    row_event(&name, registration.as_deref(), event.modifiers().alt)
            {
                cx.emit(event);
            }
        }))
        .into_any_element()
}

// ⌥-click opens the agent's card under the registration the row observed; a
// plain click does nothing.
fn row_event(name: &str, registration: Option<&str>, card: bool) -> Option<ViewEvent> {
    if !card {
        return None;
    }
    let mut view = View::agent(name.to_owned(), None);
    view.registration_id = Some(registration?.to_owned());
    view.is_valid().then_some(ViewEvent::OpenBeside(view))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::views::{
        Data,
        test_core::{BoundViewHarness, FakeReply},
    };
    use agent_interface_model::ViewKind;
    use serde_json::json;

    const REG_ID: &str = "019a7b201f007a528b136c4d2e9f0a17";

    fn agents_payload() -> serde_json::Value {
        let list = json!([
            {
                "name": "coord",
                "registration_id": REG_ID,
                "runtime": "claude",
                "dir": "/repo/coordinator",
                "tags": ["web", "review"],
                "swarm": "alpha",
                "machine": { "id": "m-1", "name": "macbook" },
                "online": true,
                "state": "idle"
            },
            {
                "name": "worker",
                "registration_id": "019a7b201f007a528b136c4d2e9f0a18",
                "runtime": "codex",
                "dir": "/repo/worker",
                "tags": ["web"],
                "swarm": "alpha",
                "machine": { "id": "m-2", "name": "linux-box" },
                "online": false,
                "state": "offline"
            }
        ]);
        json!({ "items": list, "agents": list })
    }

    fn open_team(
        label: &str,
        setup: impl FnOnce(&crate::desktop::views::test_core::FakeCore),
        cx: &mut gpui::TestAppContext,
    ) -> BoundViewHarness {
        let mut harness = BoundViewHarness::open(
            label,
            View::of(ViewKind::Team),
            move |core| {
                core.route("GET", "/api/agents", FakeReply::ok(agents_payload()));
                core.route("GET", "/api/swarms", FakeReply::ok(json!({ "items": [] })));
                setup(core);
            },
            cx,
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Team(_))));
        harness.draw();
        harness
    }

    #[gpui::test]
    fn team_start_action_posts_start_route_with_starting_notice(cx: &mut gpui::TestAppContext) {
        let mut harness = open_team(
            "team-start",
            |core| {
                core.route(
                    "POST",
                    "/api/agents/worker/start",
                    FakeReply::ok(json!({
                        "ok": true,
                        "session": "worker",
                        "already_existed": false,
                        "ready": "ready",
                        "reason": null
                    })),
                );
            },
            cx,
        );

        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.run_team_action(
                "worker".into(),
                None,
                TeamAgentAction::Start { resume: false },
                cx,
            );
        });
        let req = harness.drive_until_request(since, "POST", "/api/agents/worker/start");
        assert_eq!(req.json(), json!({ "resume": false, "wait": false }));
        harness.wait_until(|pane, _| !pane.team_actions_in_flight.contains("worker"));
        harness.draw();
        assert_eq!(
            harness.read(|pane, _| pane.team_notice.clone()),
            Some("Starting…".into())
        );
        harness.finish();
    }

    #[gpui::test]
    fn team_stop_action_posts_expected_registration_with_stopped_notice(
        cx: &mut gpui::TestAppContext,
    ) {
        let stop_path = format!("/api/agents/coord/stop?expected_registration_id={REG_ID}");
        let route_path = stop_path.clone();
        let mut harness = open_team(
            "team-stop",
            move |core| {
                let stopped = json!({"ok": true, "session": "coord"});
                core.route("POST", &route_path, FakeReply::ok(stopped));
            },
            cx,
        );

        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.run_team_action(
                "coord".into(),
                Some(REG_ID.into()),
                TeamAgentAction::Stop,
                cx,
            );
        });
        let req = harness.drive_until_request(since, "POST", &stop_path);
        assert!(req.body.is_empty());
        harness.wait_until(|pane, _| !pane.team_actions_in_flight.contains("coord"));
        harness.draw();
        assert_eq!(
            harness.read(|pane, _| pane.team_notice.clone()),
            Some("Stopped coord.".into())
        );
        harness.finish();
    }

    #[gpui::test]
    fn team_restart_action_posts_restart_body_with_restarting_notice(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut harness = open_team(
            "team-restart",
            |core| {
                core.route(
                    "POST",
                    "/api/agents/coord/restart",
                    FakeReply::ok(json!({ "ok": true })),
                );
            },
            cx,
        );

        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.run_team_action("coord".into(), None, TeamAgentAction::Restart, cx);
        });
        let req = harness.drive_until_request(since, "POST", "/api/agents/coord/restart");
        assert_eq!(req.json(), json!({ "resume": false, "start": true }));
        harness.wait_until(|pane, _| !pane.team_actions_in_flight.contains("coord"));
        harness.draw();
        assert_eq!(
            harness.read(|pane, _| pane.team_notice.clone()),
            Some("Restarting coord…".into())
        );
        harness.finish();
    }
}

#[cfg(test)]
pub(in crate::desktop) fn bench_warm_draw_ms(
    n_agents: usize,
    by_swarm: bool,
    warmups: usize,
    frames: usize,
) -> Vec<f64> {
    use std::time::Instant;

    use agent_interface_model::ViewKind;
    use agent_interface_roster::{
        Snapshot,
        views::{Data, Swarm},
    };
    use gpui::{TestAppContext, VisualTestContext, size};

    use super::test_core::{FakeCore, close_window, test_folders};
    use crate::desktop::agent_status::LiveAgents;

    let mut cx = TestAppContext::single();
    cx.executor().allow_parking();
    let core = FakeCore::start("team-draw");
    let connection = core.connection();
    let swarm_count = n_agents / 6;
    let mut members = Vec::with_capacity(n_agents);
    let mut snapshot = Snapshot::default();
    for i in 0..n_agents {
        let name = format!("agent-{i:04}");
        let state = match i % 4 {
            0 => "waiting_for_human",
            1 => "busy",
            2 => "idle",
            _ => "offline",
        };
        let runtime = if i.is_multiple_of(2) { "codex" } else { "claude" };
        snapshot.states.insert(name.clone(), state.into());
        members.push(Member {
            machine: None,
            name,
            registration_id: Some(format!("{:032x}", i + 1)),
            runtime: runtime.into(),
            repo: format!("repo-{:02}", i % 5),
            dir: format!("/work/repo-{:02}", i % 5),
            tags: vec![format!("team-{}", i % 4), "prod".into()],
            state: state.into(),
            reason: None,
            state_source: Some("push".into()),
            evidence: Vec::new(),
            current_issue: Some(i as u64 + 1),
            state_since: Some(1_700_000_000.0),
            configured: Some(true),
        });
    }
    snapshot.observed_at = Some(Instant::now());
    let swarms: Vec<Swarm> = (0..swarm_count)
        .map(|s| Swarm {
            name: format!("swarm-{s:03}"),
            repo: format!("repo-{:02}", s % 5),
            issue: Some(s as u64 + 100),
            members: (0..6)
                .map(|m| format!("agent-{:04}", s * 6 + m))
                .collect(),
        })
        .collect();
    let team = Team { members, swarms };
    let agents = LiveAgents::for_identity(connection.identity().clone(), snapshot);
    let window = cx.open_window(size(px(900.0), px(600.0)), move |window, cx| {
        let mut pane = ViewPane::new_bound(
            View::of(ViewKind::Team),
            connection,
            agents,
            test_folders(),
            window,
            cx,
        );
        pane.make_quick(cx);
        pane.grouping = if by_swarm {
            Grouping::Swarm
        } else {
            Grouping::Folder
        };
        pane.data = Some(Data::Team(team));
        pane
    });
    let mut vcx = VisualTestContext::from_window(window.into(), &cx);
    let mut samples = Vec::with_capacity(frames);
    for iter in 0..(warmups + frames) {
        let t0 = Instant::now();
        vcx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        if iter >= warmups {
            samples.push(ms);
        }
    }
    close_window(&mut vcx, window);
    drop(core);
    samples
}
