//! Team: who works where. Agents grouped by lead, tag or machine, with their
//! states; ⌥-click opens an agent's card beside this pane. The agents of
//! swarms are not here: they come and go with their work, and stand in the
//! sidebar under the agent that started them and in Activity.

use std::collections::BTreeMap;

use agent_interface_model::View;
use agent_interface_roster::views::{Member, Team};
use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};

use super::{
    Data, Grouping, TeamAgentAction, TeamMenu, ViewEvent, ViewPane, accounts::runtime_label, home,
    line, since,
};
use crate::desktop::{
    agent_groups::{self, MachinePresence},
    components::{self as ui, AgentState, Tone},
    design::{colors, tokens},
};

fn rank(member: &Member, pane: &ViewPane) -> (u8, String) {
    let status = pane.agents.known(&member.name);
    (status.rank(), member.name.to_ascii_lowercase())
}

pub(super) fn body(pane: &ViewPane, team: &Team, cx: &mut Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let multi_machine = pane.agents.is_multi_machine(&team.members);
    let active_grouping = if pane.grouping == Grouping::Machine && !multi_machine {
        Grouping::Lead
    } else {
        pane.grouping
    };
    let mut grouping = ui::segments();
    let choices: &[(&'static str, Grouping)] = if multi_machine {
        &[
            ("Lead", Grouping::Lead),
            ("Tag", Grouping::Tag),
            ("Machine", Grouping::Machine),
        ]
    } else {
        &[("Lead", Grouping::Lead), ("Tag", Grouping::Tag)]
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
                pane.team_menu = None;
                cx.notify();
            })),
        );
    }
    let header = ui::quick_header("Team")
        .child(div().flex_1())
        .child(grouping);

    let column = match active_grouping {
        Grouping::Lead => leads(pane, team, cx),
        Grouping::Tag => by_tag(pane, team, cx),
        Grouping::Machine => by_machine(pane, team, cx),
    };
    let notices = pane.team_notices.iter().map(|notice| {
        let (key, name) = (notice.key().to_owned(), notice.name.clone());
        let strip = ui::text(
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
        .child(div().flex_1().min_w_0().child(line(&notice.text)))
        .child(
            ui::icon_button(format!("team-notice-dismiss-{key}"), "x")
                .debug_selector(move || format!("team-notice-dismiss-{name}"))
                .on_click(cx.listener(move |pane, _, _, cx| {
                    pane.team_notices.dismiss(&key);
                    cx.notify();
                })),
        );
        ui::grouped_strip(strip)
    });
    let notices: Vec<_> = notices.collect();
    div()
        .size_full()
        .flex()
        .flex_col()
        // The header spans the panel, clear of its buttons.
        .child(header)
        .children(pane.team_notices.boxed(notices))
        .child(ui::grouped_page("team-rows", column).debug_selector(|| "team-rows".into()))
        .into_any_element()
}

fn plural(count: usize) -> String {
    format!("{count} agent{}", if count == 1 { "" } else { "s" })
}

/// The agent `member` answers to, when the roster lists it.
fn lead_of<'a>(member: &'a Member, team: &Team) -> Option<&'a str> {
    let lead = member.superior.as_deref()?;
    (lead != member.name && team.members.iter().any(|other| other.name == lead)).then_some(lead)
}

/// One card of agents: `lead` first when there is one, the agents it leads
/// joined to it by a guide.
fn card(
    pane: &ViewPane,
    members: &[&Member],
    group: &str,
    lead: Option<&Member>,
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    let mut card = ui::group_card();
    if let Some(lead) = lead {
        card = card.child(agent_row(pane, lead, Place::Lead, group, true, cx));
    }
    let place = if lead.is_some() {
        Place::Led
    } else {
        Place::Alone
    };
    for (index, member) in members.iter().enumerate() {
        let first = lead.is_none() && index == 0;
        card = card.child(agent_row(pane, member, place, group, first, cx));
    }
    card
}

/// The cards of [`leads`] in order: each lead with the agents under it, the
/// agents without a lead last under `None`.
fn lead_cards<'a>(pane: &ViewPane, team: &'a Team) -> Vec<(Option<&'a Member>, Vec<&'a Member>)> {
    let mut led: BTreeMap<&str, Vec<&Member>> = BTreeMap::new();
    for member in &team.members {
        if let Some(lead) = lead_of(member, team) {
            led.entry(lead).or_default().push(member);
        }
    }
    let mut cards: Vec<(Option<&Member>, Vec<&Member>)> = Vec::new();
    let mut alone: Vec<&Member> = Vec::new();
    for member in &team.members {
        if led.contains_key(member.name.as_str()) {
            let mut members: Vec<&Member> = led[member.name.as_str()]
                .iter()
                .copied()
                .filter(|member| !led.contains_key(member.name.as_str()))
                .collect();
            members.sort_by_key(|member| rank(member, pane));
            cards.push((Some(member), members));
        } else if lead_of(member, team).is_none() {
            alone.push(member);
        }
    }
    cards.sort_by_key(|(lead, members)| {
        let urgency = members
            .iter()
            .chain(lead.iter())
            .map(|member| rank(member, pane).0)
            .min();
        (urgency, lead.map(|lead| lead.name.to_ascii_lowercase()))
    });
    alone.sort_by_key(|member| rank(member, pane));
    if !alone.is_empty() {
        cards.push((None, alone));
    }
    cards
}

/// Agents by who leads them: a card for each agent others answer to, itself
/// first, then a card of the agents nobody listed leads. An agent that
/// leads has its own card rather than a row on its lead's. The card whose
/// agents most need a look comes first.
fn leads(pane: &ViewPane, team: &Team, cx: &mut Context<ViewPane>) -> gpui::Div {
    let cards = lead_cards(pane, team);
    let mut column = div().flex().flex_col().gap(px(tokens().space.s10));
    for (lead, members) in cards {
        let group = lead.map_or("", |lead| lead.name.as_str());
        column = column.child(card(pane, &members, group, lead, cx));
    }
    column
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

/// Group the agents by their full machine ID, showing each machine's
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

/// Where a row sits on its card.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// The agent the card's others answer to.
    Lead,
    /// Under the card's lead, joined to it by a guide.
    Led,
    /// On a card without a lead.
    Alone,
}

/// What the row no longer spells out, for its tip: the agent's state, or why
/// it is not known, and what it waits on, its tags, its machine when that is
/// another one, and its folder.
fn about(pane: &ViewPane, member: &Member) -> String {
    let status = pane.agents.known(&member.name);
    let silence = status.silence.clone();
    // The reason stands in the place of a state, but under a stale one.
    let (mut state, why) = match silence {
        Some(silence) if !status.stale => (silence, None),
        why => (status.label.clone(), why),
    };
    if status.state == AgentState::Offline {
        let age = since(status.since);
        if !age.is_empty() {
            state.push_str(&format!(" · {age}"));
        }
    }
    let local = pane.agents.local_machine_id();
    let machine = member
        .machine
        .as_ref()
        .filter(|machine| local.as_deref().is_some_and(|local| local != machine.id))
        .map(|machine| format!("on {}", pane.agents.machine_display_name(machine)));
    [
        Some(state),
        why,
        status.line.as_deref().map(line),
        (!member.tags.is_empty()).then(|| member.tags.join(" · ")),
        machine,
        (!member.dir.is_empty()).then(|| home(&member.dir)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n")
}

impl ViewPane {
    /// After a read of the team, close the open menu of an agent that is no longer
    /// in it. Another one can have its name.
    pub(super) fn follow_team_menu(&mut self) {
        if let Some(Data::Team(team)) = &self.data
            && let Some(TeamMenu { agent, .. }) = &self.team_menu
            && !team
                .members
                .iter()
                .any(|member| (&member.name, &member.registration_id) == (&agent.0, &agent.1))
        {
            self.team_menu = None;
        }
    }
}

/// One agent on a card: its state, name and CLI, Resume when it is stopped,
/// and a menu of what else can be done with it.
fn agent_row(
    pane: &ViewPane,
    member: &Member,
    place: Place,
    group: &str,
    first: bool,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let status = pane.agents.known(&member.name);
    let state = status.state;
    let name = member.name.clone();
    let registration = member.registration_id.clone();
    let out = pane.team_actions_in_flight.of(&name);
    let can_act = pane.connection.is_some();
    // An agent can appear in several groups; each row needs its own identity.
    let id = SharedString::from(format!("team-{group}-{name}"));
    // A press begun on one agent's button is none on the next one's of its name.
    let own = format!("{id}/{}", registration.as_deref().unwrap_or_default());
    let act = |action: TeamAgentAction| {
        let (name, registration) = (name.clone(), registration.clone());
        cx.listener(move |pane: &mut ViewPane, _: &gpui::ClickEvent, _, cx| {
            cx.stop_propagation();
            pane.team_menu = None;
            pane.run_team_action(name.clone(), registration.clone(), action, cx);
        })
    };
    let resume = (can_act && state == AgentState::Offline).then(|| {
        let (id, key) = (format!("{id}-resume"), format!("{own}-resume"));
        ui::button_if(!out.any(), key, "Resume", ui::Button::Quiet)
            .debug_selector(move || id)
            .on_click(act(TeamAgentAction::Start { resume: true }))
    });
    let has_card = row_event(&name, registration.as_deref(), true).is_some();
    let menu = pane
        .team_menu
        .as_ref()
        .filter(|menu| menu.row == id && (&menu.agent.0, &menu.agent.1) == (&name, &registration));
    let menu_open = menu.is_some();
    let stopping = menu
        .and_then(|menu| menu.stopping.as_ref())
        .is_some_and(|(asked, under)| *asked == name && *under == registration);
    // Stop asks for a confirm in its place.
    let ask = |ask: bool| {
        let agent = (name.clone(), registration.clone());
        cx.listener(move |pane: &mut ViewPane, _: &gpui::ClickEvent, _, cx| {
            cx.stop_propagation();
            let out = pane.team_actions_in_flight.of(&agent.0);
            if let Some(menu) = &mut pane.team_menu
                && !(ask && out.holds_stop(pane.agents.runs(&agent.0)))
            {
                menu.stopping = ask.then(|| agent.clone());
                cx.notify();
            }
        })
    };
    let more = (can_act || has_card).then(|| {
        let (row, agent) = (id.clone(), (name.clone(), registration.clone()));
        let selector = format!("{id}-more");
        let button = ui::icon_button(format!("{own}-more"), "ellipsis")
            .debug_selector(move || selector)
            .occlude()
            .when(menu_open, |el| el.bg(c.selected));
        let button = ui::menu_tip(button, "Open its card, start, restart, stop", menu_open)
            .on_click(cx.listener(move |pane, _, _, cx| {
                cx.stop_propagation();
                let dismissed = ui::just_dismissed(&mut pane.team_menu_dismissed, row.clone());
                let open = pane.team_menu.as_ref().is_some_and(|menu| menu.row == row);
                pane.team_menu = (!open && !dismissed).then(|| TeamMenu {
                    row: row.clone(),
                    agent: agent.clone(),
                    stopping: None,
                });
                // A read since the row was drawn can have given its name away.
                pane.follow_team_menu();
                cx.notify();
            }));
        div()
            .relative()
            .flex_shrink_0()
            .child(button)
            .when(menu_open, |el| {
                let key = id.clone();
                let mut menu = ui::menu()
                    .id(SharedString::from(format!("{id}-menu")))
                    .occlude()
                    .on_mouse_down_out(cx.listener(move |pane, _, _, cx| {
                        pane.team_menu = None;
                        pane.team_menu_dismissed = Some((key.clone(), std::time::Instant::now()));
                        cx.notify();
                    }));
                if has_card {
                    let (name, registration) = (name.clone(), registration.clone());
                    menu = menu.child(
                        ui::menu_item(format!("{id}-card"), None, "Open its card", None).on_click(
                            cx.listener(move |pane, _, _, cx| {
                                cx.stop_propagation();
                                pane.team_menu = None;
                                if let Some(card) = row_event(&name, registration.as_deref(), true)
                                {
                                    cx.emit(card);
                                }
                                cx.notify();
                            }),
                        ),
                    );
                }
                if can_act {
                    let entry = |suffix: &str, label: &'static str, busy: bool| {
                        let id = format!("{id}-{suffix}");
                        ui::menu_item_if(!busy, id.clone(), None, label, None)
                            .debug_selector(move || id)
                            .when(busy, |el| el.opacity(0.4))
                    };
                    let item = |suffix: &str, label: &'static str, action| {
                        entry(suffix, label, out.any()).on_click(act(action))
                    };
                    menu = if state == AgentState::Offline {
                        menu.child(item(
                            "start",
                            "Start a new session",
                            TeamAgentAction::Start { resume: false },
                        ))
                    } else {
                        if !pane.team_notices.restarting(&name, registration.as_deref()) {
                            menu = menu
                                .child(item(
                                    "restart",
                                    ui::RESTART_NEW,
                                    TeamAgentAction::Restart { resume: false },
                                ))
                                .child(item(
                                    "restart-resume",
                                    ui::RESTART_RESUME,
                                    TeamAgentAction::Restart { resume: true },
                                ));
                        }
                        if stopping {
                            let held = out.holds_question();
                            menu.child(
                                entry("stop-confirm", "Stop agent", held)
                                    .on_click(ui::fresh_click(act(TeamAgentAction::Stop)))
                                    .text_color(c.attention_text),
                            )
                            .child(entry("stop-keep", "Keep", false).on_click(ask(false)))
                        } else {
                            let held = out.holds_stop(pane.agents.runs(&name));
                            menu.child(entry("stop", "Stop", held).on_click(ask(true)))
                        }
                    };
                }
                // Leftward from the row's end, so it stays over the view.
                el.child(gpui::deferred(
                    div()
                        .absolute()
                        .top(gpui::relative(1.))
                        .right_0()
                        .mt(px(t.space.s4))
                        .child(
                            gpui::anchored()
                                .anchor(gpui::Anchor::TopRight)
                                .snap_to_window_with_margin(px(t.space.s8))
                                .child(menu),
                        ),
                ))
            })
    });
    let tip = SharedString::from(about(pane, member));
    div()
        .id(id.clone())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s12))
        .h(px(t.size.group_row))
        .px(px(t.space.s14))
        .when(!first, |el| {
            el.border_t(px(t.size.hairline)).border_color(c.line)
        })
        .when(registration.is_some(), |el| {
            el.cursor_pointer().hover(|el| el.bg(colors().hover))
        })
        // The guide runs the row's height under the lead's symbol.
        .when(place == Place::Led, |el| {
            el.child(
                div()
                    .flex_shrink_0()
                    .h_full()
                    .w(px(t.space.s10))
                    .ml(px(t.size.agent_symbol / 2.0 - t.size.hairline))
                    .border_l(px(t.size.hairline))
                    .border_color(c.line),
            )
        })
        .child(
            div()
                .id(SharedString::from(format!("{id}-who")))
                .flex()
                // Its name gives way after the CLI beside it.
                .flex_auto()
                .min_w_0()
                .items_center()
                .gap(px(t.space.s12))
                .child(ui::agent_symbol(ui::shown_state(
                    status.state,
                    status.stale,
                )))
                .child(
                    ui::text(
                        div().min_w_0().truncate().text_color(c.text),
                        if place == Place::Lead {
                            &t.text.row_selected
                        } else {
                            &t.text.row
                        },
                    )
                    .child(super::selection::row_text(pane, &name, cx)),
                )
                .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone()).max_width(320.)).into()),
        )
        .child(
            ui::text(
                div()
                    .flex_shrink(100.0)
                    .min_w_0()
                    .w(px(t.size.team_cli))
                    .truncate()
                    .font_family(t.font.mono.clone())
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child(runtime_label(&member.runtime).to_owned()),
        )
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .justify_end()
                .w(px(t.size.team_action))
                .children(resume),
        )
        .children(more)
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

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests {
    use super::*;
    use crate::desktop::views::{
        team_notices::tests::lines,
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
                setup(core);
            },
            cx,
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Team(_))));
        harness.draw();
        harness
    }

    #[gpui::test]
    fn idle_roster_team_keeps_its_rows_and_names_a_refused_binding(cx: &mut gpui::TestAppContext) {
        let mut h = open_team("team-binding", |_| {}, cx);
        let prior = h.read(|pane, _| pane.data.clone());
        for code in ["binding_mismatch", "binding_required"] {
            h.core.route(
                "GET",
                "/api/agents",
                FakeReply::refused(409, code, "Reconnect."),
            );
            let previous = h.read(|pane, _| pane.listing_seq);
            h.update(|pane, _, cx| pane.refetch(false, cx));
            h.wait_until(|pane, _| pane.listing_seq > previous);
            h.read(|pane, _| {
                assert_eq!(pane.data, prior);
                assert_eq!(
                    pane.error,
                    Some("The original profile binding was refused. Reconnect to that profile.")
                );
            });
        }
        h.finish();
    }

    #[gpui::test]
    fn agents_are_carded_under_the_agent_they_answer_to(cx: &mut gpui::TestAppContext) {
        let agent = |name: &str, superior: Option<&str>, state: &str| {
            json!({
                "name": name, "runtime": "claude", "dir": "", "tags": [],
                "superior": superior, "online": state != "offline", "state": state
            })
        };
        let list = json!([
            agent("top", None, "idle"),
            agent("mid", Some("top"), "idle"),
            agent("quiet", Some("top"), "offline"),
            agent("asking", Some("mid"), "waiting_for_human"),
            agent("loner", None, "idle"),
            agent("orphan", Some("gone"), "idle"),
        ]);
        let harness = open_team(
            "team-leads",
            move |core| {
                let payload = json!({ "items": list, "agents": list });
                core.route("GET", "/api/agents", FakeReply::ok(payload));
            },
            cx,
        );
        let cards = harness.read(|pane, _| {
            let Some(Data::Team(team)) = &pane.data else {
                unreachable!()
            };
            lead_cards(pane, team)
                .into_iter()
                .map(|(lead, members)| {
                    let names = |m: &Member| m.name.clone();
                    (lead.map(names), members.into_iter().map(names).collect())
                })
                .collect::<Vec<(Option<String>, Vec<String>)>>()
        });
        // A lead has its own card rather than a row under its lead; the card
        // with an agent that needs someone comes first; agents whose lead is
        // not listed sit with those that have none.
        let card = |lead: Option<&str>, members: &[&str]| {
            (
                lead.map(str::to_owned),
                members.iter().map(|name| (*name).to_owned()).collect(),
            )
        };
        assert_eq!(
            cards,
            vec![
                card(Some("mid"), &["asking"]),
                card(Some("top"), &["quiet"]),
                card(None, &["loner", "orphan"]),
            ]
        );
        harness.finish();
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
        assert_eq!(req.json(), json!({ "resume": false, "wait": true }));
        harness.wait_until(|pane, _| !pane.team_actions_in_flight.contains("worker"));
        harness.draw();
        assert_eq!(harness.read(|pane, _| lines(pane)), ["Starting worker…"]);
        harness.finish();
    }

    #[cfg(debug_assertions)]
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
        harness.click("team--coord-more");
        harness.click("team--coord-stop");
        assert_eq!(harness.posts(since), 0, "Stop alone only asks");

        // The quick view is closed by its key, then opened again.
        harness.update(|pane, _, cx| {
            let _ = pane.set_visible(false, true, cx);
            let _ = pane.set_visible(true, false, cx);
            pane.wake(cx);
        });
        harness.draw();
        assert!(
            harness
                .visual
                .debug_bounds("team--coord-stop-confirm")
                .is_none(),
            "a Team view shown again must not still ask"
        );

        harness.click("team--coord-stop");
        harness.click("team--coord-stop-confirm");
        let req = harness.drive_until_request(since, "POST", &stop_path);
        assert!(req.body.is_empty());
        harness.wait_until(|pane, _| !pane.team_actions_in_flight.contains("coord"));
        harness.draw();
        assert_eq!(harness.posts(since), 1);
        assert_eq!(harness.read(|pane, _| lines(pane)), ["Stopped coord."]);
        harness.finish();
    }

    /// Another agent has the name `coord` from the next read on, which is in after this.
    #[cfg(debug_assertions)]
    fn give_the_name_away(harness: &mut BoundViewHarness) {
        const OTHER: &str = "019a7b201f007a528b136c4d2e9f0a99";
        let list = agents_payload().to_string().replace(REG_ID, OTHER);
        let list: serde_json::Value = serde_json::from_str(&list).unwrap();
        harness
            .core
            .route("GET", "/api/agents", FakeReply::ok(list));
        harness.update(|pane, _, cx| pane.refetch(false, cx));
        harness.wait_until(|pane, _| {
            let Some(Data::Team(team)) = &pane.data else {
                return false;
            };
            let mut members = team.members.iter();
            members.any(|member| member.registration_id.as_deref() == Some(OTHER))
        });
        harness.draw();
    }

    /// A press begun on one agent's button opens nothing on the next one's.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_held_press_opens_no_menu_of_the_next_agent(cx: &mut gpui::TestAppContext) {
        const MORE: &str = "team--coord-more";
        let mut harness = open_team("team-menu-held", |_| {}, cx);
        let at = harness.visual.debug_bounds(MORE).unwrap().center();
        let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::none());
        harness.visual.simulate_mouse_move(at, None, none);
        harness.visual.simulate_mouse_down(at, left, none);
        give_the_name_away(&mut harness);
        let next = harness.visual.debug_bounds(MORE).unwrap();
        assert!(next.contains(&at), "{next:?} is not where the press began");
        harness.visual.simulate_mouse_up(at, left, none);
        harness.draw();
        assert!(harness.read(|pane, cx| !pane.menu_open(cx)));
        harness.finish();
    }

    /// Its open menu is that of the agent it was opened for, and goes with it.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_menu_goes_when_another_agent_has_the_name(cx: &mut gpui::TestAppContext) {
        const RESTART: &str = "team--coord-restart";
        let mut harness = open_team("team-menu-taken", |_| {}, cx);
        harness.click("team--coord-more");
        assert!(harness.visual.debug_bounds(RESTART).is_some());

        give_the_name_away(&mut harness);
        assert!(harness.read(|pane, cx| !pane.menu_open(cx)));
        harness.draw();
        assert!(harness.visual.debug_bounds(RESTART).is_none());

        // Nor does the next one's row show a menu opened for the one before.
        harness.update(|pane, _, cx| {
            pane.team_menu = Some(TeamMenu {
                row: "team--coord".into(),
                agent: ("coord".into(), Some(REG_ID.into())),
                stopping: None,
            });
            cx.notify();
        });
        harness.draw();
        assert!(harness.visual.debug_bounds(RESTART).is_none());
        harness.finish();
    }

    /// The home lists an agent as stopped, or as not known, until its machine has
    /// reported it. It may run, so nobody is offered to start it.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn an_agent_that_may_run_is_neither_called_offline_nor_offered_to_start(
        cx: &mut gpui::TestAppContext,
    ) {
        const UNREPORTED: &str = "No report from its machine yet";
        let agent = |name: &str, state: &str, source: &str| {
            json!({
                "name": name, "runtime": "claude", "dir": "", "tags": [],
                "state": state, "state_source": source, "online": false,
                "machine": { "id": "other-machine", "name": "laptop" }
            })
        };
        let list = json!([
            agent("silent", "offline", "default"),
            agent("unknown", "unknown", "default"),
            agent("stopped", "offline", "push"),
        ]);
        let mut harness = open_team(
            "team-silent",
            move |core| {
                let payload = json!({ "items": list, "agents": list });
                core.route("GET", "/api/agents", FakeReply::ok(payload));
            },
            cx,
        );
        harness.wait_until(|pane, _| pane.agents.registered("silent") == Some(true));
        harness.draw();
        for (name, [more, resume, start, restart], says) in [
            (
                "silent",
                [
                    "team--silent-more",
                    "team--silent-resume",
                    "team--silent-start",
                    "team--silent-restart",
                ],
                UNREPORTED,
            ),
            (
                "unknown",
                [
                    "team--unknown-more",
                    "team--unknown-resume",
                    "team--unknown-start",
                    "team--unknown-restart",
                ],
                UNREPORTED,
            ),
            (
                "stopped",
                [
                    "team--stopped-more",
                    "team--stopped-resume",
                    "team--stopped-start",
                    "team--stopped-restart",
                ],
                "offline",
            ),
        ] {
            let tip = harness.read(|pane, _| {
                let Some(Data::Team(team)) = &pane.data else {
                    unreachable!()
                };
                let member = team.members.iter().find(|member| member.name == name);
                about(pane, member.unwrap())
            });
            assert_eq!(tip.lines().next(), Some(says), "{name}");
            harness.click(more);
            let drawn = [resume, start, restart]
                .map(|selector| harness.visual.debug_bounds(selector).is_some());
            let stopped = name == "stopped";
            assert_eq!(drawn, [stopped, stopped, !stopped], "{name}");
            harness.update(|pane, _, cx| {
                pane.team_menu = None;
                cx.notify();
            });
            harness.draw();
        }
        harness.finish();
    }

    /// Its last state stays in the tip, marked as old, with the reason under it.
    #[gpui::test]
    fn the_tip_of_an_old_state_says_that_the_machine_is_out_of_reach(
        cx: &mut gpui::TestAppContext,
    ) {
        let list = json!([{
            "name": "worker", "runtime": "claude", "dir": "", "tags": [],
            "state": "busy", "state_source": "stale", "evidence": ["reported 9m ago"],
            "machine": { "id": "other-machine", "name": "build-box" }
        }]);
        let mut harness = open_team(
            "team-away",
            move |core| {
                let payload = json!({ "items": list, "agents": list });
                core.route("GET", "/api/agents", FakeReply::ok(payload));
                let machines = json!({ "machines": [{
                    "id": "other-machine", "name": "build-box", "home": false, "state": "offline",
                }] });
                core.route("GET", "/api/status/services", FakeReply::ok(machines));
            },
            cx,
        );
        harness.wait_until(|pane, _| pane.agents.silence("worker").is_some());
        let tip = harness.read(|pane, _| {
            let Some(Data::Team(team)) = &pane.data else {
                unreachable!()
            };
            about(pane, &team.members[0])
        });
        assert_eq!(
            tip.lines().take(3).collect::<Vec<_>>(),
            [
                "working · stale",
                "build-box is out of reach",
                "reported 9m ago"
            ]
        );
        harness.finish();
    }

    /// The tip would lie over the menu that the same button opened.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn an_agents_open_menu_has_no_tip_over_it(cx: &mut gpui::TestAppContext) {
        const TIP: &str = "Open its card, start, restart, stop";
        let mut harness = open_team("team-menu-tip", |_| {}, cx);
        harness.rest_on("team--coord-more");
        assert!(harness.visual.debug_bounds(TIP).is_some(), "menu closed");

        harness.click("team--coord-more");
        harness.rest_on("team--coord-more");
        let entry = harness.visual.debug_bounds("team--coord-stop");
        assert!(entry.is_some(), "the menu is open");
        assert!(harness.visual.debug_bounds(TIP).is_none(), "menu open");
        harness.finish();
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_double_click_on_stop_only_asks(cx: &mut gpui::TestAppContext) {
        use crate::desktop::scenarios::press;
        let mut harness = open_team("team-stop-twice", |_| {}, cx);
        harness.click("team--coord-more");
        let since = harness.core.requests().len();

        let stop = harness.visual.debug_bounds("team--coord-stop").unwrap();
        let at = stop.center();
        press(&mut harness.visual, at, 1);
        let answer = harness.visual.debug_bounds("team--coord-stop-confirm");
        assert!(answer.unwrap().contains(&at), "it stands under the press");
        press(&mut harness.visual, at, 2);

        assert_eq!(harness.posts(since), 0, "the agent was stopped");
        assert!(!harness.read(|pane, _| pane.team_actions_in_flight.contains("coord")));
        harness.finish();
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_running_agents_menu_restarts_it_with_a_new_session_or_its_own(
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

        for (entry, resume) in [
            ("team--coord-restart", false),
            ("team--coord-restart-resume", true),
        ] {
            let since = harness.core.requests().len();
            harness.click("team--coord-more");
            harness.click(entry);
            let req = harness.drive_until_request(since, "POST", "/api/agents/coord/restart");
            assert_eq!(req.json(), json!({ "resume": resume, "start": true }));
            harness.wait_until(|pane, _| !pane.team_actions_in_flight.contains("coord"));
            harness.draw();
            assert_eq!(harness.read(|pane, _| lines(pane)), ["Restarting coord…"]);
        }
        harness.finish();
    }
}
