//! The agents list as one tree: everything an agent started sits under it,
//! and a machine is a tag on the agent rather than a group.

use std::collections::{HashMap, HashSet};

use agent_interface_roster::{
    Machine, MachineState, ProfileMachine, Swarm,
    profiles::{browsers::handover::HandoverState, setup::one_line},
    views::{epoch_seconds, now},
};

use super::{agent_status::AgentState, own_browsers::OwnKind};

/// A review run under the agent that started it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Review {
    /// Who reviews: its model, else its CLI, else the run's label.
    pub reviewer: String,
    pub effort: Option<String>,
    /// Running, rather than queued.
    pub running: bool,
    /// A review, rather than another run with a view, such as research.
    pub review: bool,
    /// The session showing its output, when the service named one.
    pub view: Option<String>,
}

/// What an agent started besides swarms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Started {
    /// Its active reviews.
    pub reviews: Vec<Review>,
    /// The rows of its own browsers: one for each page, or one for a
    /// browser whose pages are unknown; empty without a browser.
    pub browsers: Vec<OwnRow>,
    /// The rows of the signed-in browsers it holds: one for each page, or
    /// one for a browser whose pages are unknown.
    pub held: Vec<HeldRow>,
}

/// A row of one of an agent's own browsers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OwnRow {
    /// Which of them.
    pub kind: OwnKind,
    /// What it says.
    pub label: String,
    /// Its page's id; none while its pages are unknown.
    pub page: Option<String>,
}

/// A row of a signed-in browser an agent holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HeldRow {
    /// What it says.
    pub label: String,
    /// The hold: the browser's ID and since when.
    pub hold: (String, String),
    /// Its page's id; none while its pages are unknown.
    pub page: Option<String>,
    /// The machine it is on, by name, when that is not this one.
    pub elsewhere: Option<String>,
    /// Where its handover to the person stands, on the browser's first row.
    pub handover: Option<HandoverState>,
}

impl Started {
    /// Whether it has a browser of any kind.
    fn browses(&self) -> bool {
        !self.browsers.is_empty() || !self.held.is_empty()
    }

    /// How many browsers it has: each of its own, and each signed-in one it
    /// holds, whatever their pages.
    fn browser_count(&self) -> usize {
        let held: HashSet<&str> = self.held.iter().map(|row| row.hold.0.as_str()).collect();
        let own: HashSet<OwnKind> = self.browsers.iter().map(|row| row.kind).collect();
        own.len() + held.len()
    }

    /// Whether it asks the person to take over a browser it holds.
    fn asks(&self) -> bool {
        let asked = Some(HandoverState::Asked);
        self.held.iter().any(|row| row.handover == asked)
    }
}

/// What an agent's row counts of everything under it, open or folded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Counts {
    /// Running reviews.
    pub reviews: usize,
    /// Listed agents in its swarms, each once.
    pub members: usize,
    pub members_working: bool,
    pub members_need_you: bool,
    pub browsers: usize,
    /// Whether the person is asked to take one of them over.
    pub browsers_ask: bool,
}

/// Which of an agent's browsers a row is of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BrowserOf {
    /// Its own of this kind.
    Own(OwnKind),
    /// A signed-in one in the hold of this ID and since when, which tells
    /// it from a later hold of the same browser.
    Held(String, String),
}

/// One item of an agent's glance counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Glance {
    Reviews,
    Members,
    Browsers,
    Running,
    Queued,
}

/// The colour of a glance item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tone {
    Muted,
    /// Something in it runs.
    Accent,
    /// Something in it needs the person.
    Attention,
}

impl Counts {
    /// The items to draw, in order, each with the number it shows. Zero
    /// items are left out, and a single browser shows no number.
    pub(super) fn items(
        &self,
        runs: Option<agent_interface_roster::Background>,
    ) -> Vec<(Glance, Option<u64>, Tone)> {
        let mut items = Vec::new();
        if self.reviews > 0 {
            items.push((Glance::Reviews, Some(self.reviews as u64), Tone::Accent));
        }
        if self.members > 0 {
            let tone = if self.members_need_you {
                Tone::Attention
            } else if self.members_working {
                Tone::Accent
            } else {
                Tone::Muted
            };
            items.push((Glance::Members, Some(self.members as u64), tone));
        }
        if self.browsers > 0 {
            let shown = (self.browsers > 1).then_some(self.browsers as u64);
            let tone = if self.browsers_ask {
                Tone::Attention
            } else {
                Tone::Muted
            };
            items.push((Glance::Browsers, shown, tone));
        }
        if let Some(runs) = runs {
            if runs.running > 0 {
                items.push((Glance::Running, Some(runs.running), Tone::Accent));
            }
            if runs.queued > 0 {
                items.push((Glance::Queued, Some(runs.queued), Tone::Muted));
            }
        }
        items
    }
}

/// One line of the agents list.
#[derive(Debug, PartialEq)]
pub(super) enum Row {
    /// A top-level agent.
    Agent {
        name: String,
        state: AgentState,
        /// Its machine, when that is not this one.
        machine: Option<MachineHeader>,
        counts: Counts,
        /// Whether anything sits under it, so it has a chevron.
        children: bool,
        expanded: bool,
    },
    /// A review run under `agent`, or under the member `agent` of `swarm`.
    Review {
        agent: String,
        swarm: Option<String>,
        index: usize,
        review: Review,
    },
    /// A page of a browser of `agent`, or of the member `agent` of `swarm`,
    /// or the browser itself while its pages are unknown.
    Browser {
        agent: String,
        swarm: Option<String>,
        label: String,
        page: Option<String>,
        browser: BrowserOf,
        /// The machine of a signed-in browser, by name, when that is not
        /// this one: it is watched there and opens nothing here.
        elsewhere: Option<String>,
        /// Where a signed-in browser's handover to the person stands.
        handover: Option<HandoverState>,
    },
    /// A swarm under its expanded initiator, with every member for its tab.
    Swarm {
        initiator: String,
        name: String,
        members: Vec<String>,
        /// How many of its members are listed under it.
        listed: usize,
        expanded: bool,
    },
    /// A listed member of the swarm row above it.
    Member {
        swarm: String,
        name: String,
        /// Its name without the swarm's name and hyphen in front.
        short: String,
        state: AgentState,
        machine: Option<MachineHeader>,
    },
}

impl Row {
    /// How many levels in the row sits.
    pub(super) fn depth(&self) -> usize {
        match self {
            Self::Agent { .. } => 0,
            Self::Swarm { .. } => 1,
            Self::Member { .. } => 2,
            Self::Review { swarm, .. } | Self::Browser { swarm, .. } => {
                if swarm.is_some() {
                    3
                } else {
                    1
                }
            }
        }
    }
}

/// The key of a swarm's fold: its initiator and name.
pub(super) fn swarm_key(initiator: &str, swarm: &str) -> String {
    // Names never hold a slash, so these cannot collide.
    format!("{initiator}/{swarm}")
}

/// A member's name without its swarm's name and the joining hyphen in
/// front, or the whole name when it does not start with them.
pub(super) fn short_name<'a>(swarm: &str, member: &'a str) -> &'a str {
    member
        .strip_prefix(swarm)
        .and_then(|rest| rest.strip_prefix('-'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(member)
}

/// Arrange listed agents as one tree. A swarm lists under its initiator when
/// the initiator is listed, folding whichever members are listed too, even
/// none, so it can still be opened; an agent that started a swarm of its own
/// always keeps its top-level row. Under an expanded agent come its reviews,
/// its browser and its swarms, in that order; a member's own reviews and
/// browser sit under the member.
///
/// Agents needing the user come first, then working ones, each urgency by
/// name. An agent takes the most urgent place among itself and everything
/// under it, so folding never hides attention, and an offline agent on
/// another machine goes last.
pub(super) fn tree(
    entries: &[(String, AgentState)],
    swarms: &[Swarm],
    started: impl Fn(&str) -> Started,
    machine: impl Fn(&str) -> Option<MachineHeader>,
    expanded: &HashSet<String>,
    collapsed_swarms: &HashSet<String>,
) -> Vec<Row> {
    let states: HashMap<&str, AgentState> = entries
        .iter()
        .map(|(name, state)| (name.as_str(), *state))
        .collect();
    let grouped: Vec<&Swarm> = swarms
        .iter()
        .filter(|swarm| states.contains_key(swarm.initiator.as_str()))
        .collect();
    let leads: HashSet<&str> = grouped
        .iter()
        .map(|swarm| swarm.initiator.as_str())
        .collect();
    type FoldedSwarm<'a> = (&'a Swarm, Vec<(&'a str, AgentState)>);
    let mut swarms_by_initiator: HashMap<&str, Vec<FoldedSwarm<'_>>> =
        HashMap::with_capacity(leads.len());
    let mut hidden: HashSet<&str> = HashSet::new();
    for swarm in grouped {
        let members: Vec<(&str, AgentState)> = swarm
            .members
            .iter()
            .filter(|member| !leads.contains(member.as_str()))
            .filter_map(|member| {
                let state = *states.get(member.as_str())?;
                hidden.insert(member.as_str());
                Some((member.as_str(), state))
            })
            .collect();
        swarms_by_initiator
            .entry(swarm.initiator.as_str())
            .or_default()
            .push((swarm, members));
    }
    let running = |started: &Started| {
        started
            .reviews
            .iter()
            .filter(|r| r.running && r.review)
            .count()
    };
    let mut groups: Vec<(Urgency, &str, Vec<Row>)> = Vec::with_capacity(entries.len());
    for (name, state) in entries {
        if hidden.contains(name.as_str()) {
            continue;
        }
        let own = swarms_by_initiator
            .get(name.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mine = started(name);
        // An agent in two of this agent's swarms is one folded agent.
        let members: HashMap<&str, AgentState> = own
            .iter()
            .flat_map(|(_, members)| members)
            .map(|(member, state)| (*member, *state))
            .collect();
        let theirs: HashMap<&str, Started> = members
            .keys()
            .map(|member| (*member, started(member)))
            .collect();
        let counts = Counts {
            reviews: running(&mine) + theirs.values().map(running).sum::<usize>(),
            members: members.len(),
            members_working: members.values().any(|state| state.working()),
            members_need_you: members.values().any(|state| state.needs_you()),
            browsers: mine.browser_count()
                + theirs.values().map(Started::browser_count).sum::<usize>(),
            browsers_ask: mine.asks() || theirs.values().any(Started::asks),
        };
        let children = !mine.reviews.is_empty() || mine.browses() || !own.is_empty();
        let open = children && expanded.contains(name);
        let here = machine(name);
        let self_away = *state == AgentState::Offline && here.is_some();
        let mut member_machines: HashMap<&str, Option<MachineHeader>> = HashMap::new();
        // Anything drawn under it keeps it among the rest: a review, running
        // or queued, or a browser, its own or a member's, or a member that is
        // not itself away.
        let shows = |started: &Started| !started.reviews.is_empty() || started.browses();
        let lifted = shows(&mine)
            || theirs.values().any(shows)
            || members.iter().any(|(member, state)| {
                *state != AgentState::Offline
                    || member_machines
                        .entry(*member)
                        .or_insert_with(|| machine(member))
                        .is_none()
            });
        let rank = if state.needs_you() || counts.members_need_you || counts.browsers_ask {
            Urgency::NeedsYou
        } else if state.working() || counts.members_working || counts.reviews > 0 {
            Urgency::Working
        } else if self_away && !lifted {
            Urgency::Away
        } else {
            Urgency::Rest
        };
        let mut rows = vec![Row::Agent {
            name: name.clone(),
            state: *state,
            machine: here,
            counts,
            children,
            expanded: open,
        }];
        if open {
            push_started(&mut rows, name, None, mine);
            for (swarm, members) in own {
                let key = swarm_key(name, &swarm.name);
                let swarm_open = !collapsed_swarms.contains(&key);
                rows.push(Row::Swarm {
                    initiator: name.clone(),
                    name: swarm.name.clone(),
                    members: swarm.members.clone(),
                    listed: members.len(),
                    expanded: swarm_open,
                });
                for (member, state) in members.iter().filter(|_| swarm_open) {
                    let member_machine = member_machines
                        .get(*member)
                        .cloned()
                        .unwrap_or_else(|| machine(member));
                    rows.push(Row::Member {
                        swarm: swarm.name.clone(),
                        short: short_name(&swarm.name, member).to_owned(),
                        state: *state,
                        machine: member_machine,
                        name: (*member).to_owned(),
                    });
                    let theirs = theirs.get(*member).cloned().unwrap_or_default();
                    push_started(&mut rows, member, Some(&swarm.name), theirs);
                }
            }
        }
        groups.push((rank, name, rows));
    }
    // By name within each urgency, so an agent lifted by what is under it
    // takes its place among that urgency's agents, not after them.
    groups.sort_by_cached_key(|(rank, name, _)| (*rank, name.to_ascii_lowercase(), *name));
    groups.into_iter().flat_map(|(_, _, rows)| rows).collect()
}

/// Where an agent sorts, by itself and everything under it: one tier each,
/// earliest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Urgency {
    /// It, or something under it, needs the person.
    NeedsYou,
    /// It, or something under it, works or runs a review.
    Working,
    Rest,
    /// An offline agent on another machine with nothing under it lifting it.
    Away,
}

/// The reviews, then the browsers' pages, of `agent`.
fn push_started(rows: &mut Vec<Row>, agent: &str, swarm: Option<&str>, started: Started) {
    rows.extend(
        started
            .reviews
            .into_iter()
            .enumerate()
            .map(|(index, review)| Row::Review {
                agent: agent.to_owned(),
                swarm: swarm.map(str::to_owned),
                index,
                review,
            }),
    );
    rows.extend(started.browsers.into_iter().map(|own| Row::Browser {
        agent: agent.to_owned(),
        swarm: swarm.map(str::to_owned),
        label: own.label,
        page: own.page,
        browser: BrowserOf::Own(own.kind),
        elsewhere: None,
        handover: None,
    }));
    rows.extend(started.held.into_iter().map(|held| Row::Browser {
        agent: agent.to_owned(),
        swarm: swarm.map(str::to_owned),
        label: held.label,
        page: held.page,
        browser: BrowserOf::Held(held.hold.0, held.hold.1),
        elsewhere: held.elsewhere,
        handover: held.handover,
    }));
}

/// Offline agents whose running swarms still have a listed member. Listing
/// them keeps a swarm together while the agent that started it restarts.
pub(super) fn offline_leads(
    entries: &[(String, AgentState)],
    swarms: &[Swarm],
    state: impl Fn(&str) -> AgentState,
) -> Vec<String> {
    let listed: HashSet<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
    let mut leads: Vec<String> = Vec::new();
    for swarm in swarms {
        let lead = swarm.initiator.as_str();
        if !listed.contains(lead)
            && !leads.iter().any(|name| name == lead)
            && swarm
                .members
                .iter()
                .any(|member| listed.contains(member.as_str()))
            && state(lead) == AgentState::Offline
        {
            leads.push(lead.to_owned());
        }
    }
    leads
}

/// Reachability of an agent's machine, as its tag shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MachinePresence {
    Online,
    Offline { last_seen: Option<String> },
    NotInProfile,
    Unknown,
}

impl MachinePresence {
    /// Whether this presence indicates an unreachable or departed machine.
    pub(super) fn attention(&self) -> bool {
        matches!(self, Self::Offline { .. } | Self::NotInProfile)
    }

    /// Human-readable status text beside a remote machine's name.
    pub(super) fn label(&self) -> String {
        self.label_at(now() as f64)
    }

    pub(super) fn label_at(&self, current_epoch: f64) -> String {
        match self {
            Self::Online => "online".into(),
            Self::Offline { last_seen } => match last_seen
                .as_deref()
                .and_then(epoch_seconds)
                .map(|seen| relative_seen(current_epoch - seen))
            {
                Some(when) => format!("offline · last seen {when}"),
                None => "offline".into(),
            },
            Self::NotInProfile => "not in profile".into(),
            Self::Unknown => "status unknown".into(),
        }
    }
}

pub(super) fn relative_seen(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 60.0 {
        return "just now".into();
    }
    let minutes = (seconds / 60.0).floor() as u64;
    if minutes < 60 {
        return format!("{minutes}m ago");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    format!("{}d ago", hours / 24)
}

/// Display name for a machine, sanitized and falling back to a short ID prefix.
pub(crate) fn machine_display_name(name: &str, id: &str) -> String {
    let cleaned = one_line(name);
    if !cleaned.is_empty() {
        cleaned
    } else {
        id.chars().take(8).collect()
    }
}

fn machine_presence_from(known: Option<&ProfileMachine>, machines_read: bool) -> MachinePresence {
    match known {
        Some(machine) => match machine.state {
            MachineState::Online => MachinePresence::Online,
            MachineState::Offline => MachinePresence::Offline {
                last_seen: machine.last_seen.clone(),
            },
            MachineState::Unknown => MachinePresence::Unknown,
        },
        None if machines_read => MachinePresence::NotInProfile,
        None => MachinePresence::Unknown,
    }
}

/// Resolve a machine's presence from the current `GET /api/status/services` list.
pub(super) fn machine_presence(
    id: &str,
    machines: &[ProfileMachine],
    machines_read: bool,
) -> MachinePresence {
    machine_presence_from(
        machines.iter().find(|machine| machine.id == id),
        machines_read,
    )
}

/// A machine as an agent's tag shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MachineHeader {
    pub id: String,
    pub name: String,
    pub presence: MachinePresence,
}

fn machine_tag_from(
    local_machine_id: Option<&str>,
    known: Option<&ProfileMachine>,
    machines_read: bool,
    machine: Option<&Machine>,
) -> Option<MachineHeader> {
    let machine = machine?;
    if !local_machine_id.is_some_and(|local| local != machine.id) {
        return None;
    }
    let raw = known
        .map(|known| known.name.as_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(&machine.name);
    Some(MachineHeader {
        id: machine.id.clone(),
        name: machine_display_name(raw, &machine.id),
        presence: machine_presence_from(known, machines_read),
    })
}

/// First-match-wins index over a profile's machines for O(1) per-agent tags.
pub(super) struct MachineIndex<'a> {
    by_id: HashMap<&'a str, &'a ProfileMachine>,
}

impl<'a> MachineIndex<'a> {
    pub(super) fn new(machines: &'a [ProfileMachine]) -> Self {
        let mut by_id = HashMap::with_capacity(machines.len());
        for machine in machines {
            by_id.entry(machine.id.as_str()).or_insert(machine);
        }
        Self { by_id }
    }

    pub(super) fn tag(
        &self,
        local_machine_id: Option<&str>,
        machines_read: bool,
        machine: Option<&Machine>,
    ) -> Option<MachineHeader> {
        let known = machine.and_then(|m| self.by_id.get(m.id.as_str()).copied());
        machine_tag_from(local_machine_id, known, machines_read, machine)
    }
}

/// The tag for an agent placed on `machine`: none when that is this machine
/// or this machine is not known, so nothing is called remote by mistake.
pub(super) fn machine_tag(
    local_machine_id: Option<&str>,
    machines: &[ProfileMachine],
    machines_read: bool,
    machine: Option<&Machine>,
) -> Option<MachineHeader> {
    let known = machine.and_then(|m| machines.iter().find(|known| known.id == m.id));
    machine_tag_from(local_machine_id, known, machines_read, machine)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn swarm(name: &str, initiator: &str, members: &[&str]) -> Swarm {
        Swarm {
            name: name.into(),
            initiator: initiator.into(),
            members: members.iter().map(|m| (*m).into()).collect(),
            integration: None,
        }
    }

    fn review(reviewer: &str, running: bool, is_review: bool) -> Review {
        Review {
            reviewer: reviewer.into(),
            effort: None,
            running,
            review: is_review,
            view: None,
        }
    }

    #[test]
    fn tree_orders_by_folded_urgency_groups_swarms_under_initiator_and_keeps_sub_leads_top_level() {
        let entries = vec![
            ("zeta".into(), AgentState::Idle),
            ("alpha".into(), AgentState::Idle),
            ("sw-coder".into(), AgentState::NeedsYou),
            ("sub-lead".into(), AgentState::Idle),
            ("sub-worker".into(), AgentState::Offline),
            ("remote-offline".into(), AgentState::Offline),
            ("local-offline".into(), AgentState::Offline),
        ];
        // `alpha` started swarm `sw` containing `sw-coder` (Waiting -> lifts `alpha` to NeedsYou!)
        // and `sub-lead` (which itself initiated `sub`, so `sub-lead` stays top-level).
        let swarms = vec![
            swarm("sw", "alpha", &["sw-coder", "sub-lead"]),
            swarm("sub", "sub-lead", &["sub-worker"]),
        ];
        let remote_hdr = MachineHeader {
            id: "m-remote".into(),
            name: "Remote".into(),
            presence: MachinePresence::Offline { last_seen: None },
        };
        let own = |kind, label: &str, page: Option<&str>| OwnRow {
            kind,
            label: label.into(),
            page: page.map(Into::into),
        };
        let started = |name: &str| match name {
            "zeta" => Started {
                reviews: vec![review("rev-1", true, true)],
                browsers: vec![own(OwnKind::Clean, "Chrome", None)],
                held: Vec::new(),
            },
            "sw-coder" => Started {
                reviews: vec![review("rev-2", true, true), review("research", true, false)],
                browsers: vec![
                    own(OwnKind::Clean, "Docs", Some("PAGE1")),
                    own(OwnKind::Clean, "example.com", Some("PAGE2")),
                    own(OwnKind::Preview, "Example app", Some("PAGE1")),
                ],
                held: vec![HeldRow {
                    label: "Work".into(),
                    hold: ("work".into(), "T1".into()),
                    page: None,
                    elsewhere: Some("Remote".into()),
                    handover: None,
                }],
            },
            _ => Started::default(),
        };
        let machine = |name: &str| match name {
            "remote-offline" => Some(remote_hdr.clone()),
            _ => None,
        };

        let expanded = HashSet::from(["alpha".to_owned()]);
        let rows = tree(
            &entries,
            &swarms,
            started,
            machine,
            &expanded,
            &HashSet::new(),
        );

        // Top-level order:
        // 1. `alpha` (NeedsYou, lifted by folded `sw-coder`)
        // 2. `zeta` (Working, lifted by running review)
        // 3. `local-offline`, `sub-lead` (Rest, alphabetical)
        // 4. `remote-offline` (Away: offline on remote machine with nothing lifting it)
        let top_level: Vec<&str> = rows
            .iter()
            .filter_map(|row| match row {
                Row::Agent { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            top_level,
            vec![
                "alpha",
                "zeta",
                "local-offline",
                "sub-lead",
                "remote-offline"
            ]
        );

        // `alpha` aggregates counts across itself + folded `sw-coder` (excluding non-review runs).
        let Row::Agent {
            counts,
            children,
            expanded: true,
            ..
        } = &rows[0]
        else {
            panic!("expected expanded alpha row first");
        };
        assert!(*children);
        assert_eq!(counts.reviews, 1); // only `review: true && running: true`
        assert_eq!(counts.members, 1); // `sub-lead` stayed top-level, so only `sw-coder` folded
        assert!(counts.members_need_you);
        // The member's own two browsers and the signed-in one it holds.
        assert_eq!(counts.browsers, 3);

        // Expanded `alpha` yields: Agent -> Swarm -> Member(short="coder") -> Reviews -> Browser.
        assert!(matches!(&rows[1], Row::Swarm { name, .. } if name == "sw"));
        assert!(
            matches!(&rows[2], Row::Member { name, short, .. } if name == "sw-coder" && short == "coder")
        );
        assert!(matches!(&rows[3], Row::Review { review, .. } if review.reviewer == "rev-2"));
        assert!(matches!(&rows[4], Row::Review { review, .. } if review.reviewer == "research"));
        // One row for each of its browser's pages, counted as one browser.
        assert!(
            matches!(&rows[5], Row::Browser { agent, label, page: Some(page), .. } if agent == "sw-coder" && label == "Docs" && page == "PAGE1")
        );
        assert!(
            matches!(&rows[6], Row::Browser { label, page: Some(page), .. } if label == "example.com" && page == "PAGE2")
        );
        assert!(
            matches!(&rows[7], Row::Browser { label, browser: BrowserOf::Own(OwnKind::Preview), .. } if label == "Example app")
        );
        // Then the signed-in browser it holds, by its name, with its machine.
        assert!(
            matches!(&rows[8], Row::Browser { agent, label, page: None, browser: BrowserOf::Held(id, _), elsewhere: Some(machine), .. } if agent == "sw-coder" && label == "Work" && id == "work" && machine == "Remote")
        );

        // Collapsing swarm hides its members and their children.
        let collapsed = HashSet::from([swarm_key("alpha", "sw")]);
        let collapsed_rows = tree(&entries, &swarms, started, machine, &expanded, &collapsed);
        assert!(
            !collapsed_rows
                .iter()
                .any(|row| matches!(row, Row::Member { .. }))
        );

        // offline_leads returns unlisted offline initiators whose swarms still have listed members, deduplicated.
        let leads = offline_leads(
            &[("worker-1".into(), AgentState::Working)],
            &[
                swarm("s1", "restarting-lead", &["worker-1"]),
                swarm("s2", "restarting-lead", &["worker-1"]),
                swarm("s3", "online-lead", &["worker-1"]),
            ],
            |name| {
                if name == "restarting-lead" {
                    AgentState::Offline
                } else {
                    AgentState::Working
                }
            },
        );
        assert_eq!(leads, vec!["restarting-lead"]);
    }

    /// An agent that asks for the person with a browser it holds needs them,
    /// and so does the one its swarm sits under: it sorts first and, folded,
    /// says so in its count of browsers. One whose browser they have does not.
    #[test]
    fn an_agent_that_asks_with_its_browser_sorts_first_and_says_so_folded() {
        let entries = vec![
            ("alpha".into(), AgentState::Working),
            ("lead".into(), AgentState::Idle),
            ("solo".into(), AgentState::Idle),
            ("web-coder".into(), AgentState::Idle),
        ];
        let started = |name: &str| {
            let handover = match name {
                "alpha" => HandoverState::WithPerson,
                "solo" | "web-coder" => HandoverState::Asked,
                _ => return Started::default(),
            };
            Started {
                held: vec![HeldRow {
                    label: "Work".into(),
                    hold: (name.into(), "T1".into()),
                    page: None,
                    elsewhere: None,
                    handover: Some(handover),
                }],
                ..Started::default()
            }
        };
        let swarms = [swarm("web", "lead", &["web-coder"])];
        let folded = HashSet::new();
        let rows = tree(&entries, &swarms, started, |_| None, &folded, &folded);
        let browsers: Vec<(&str, Tone)> = rows
            .iter()
            .filter_map(|row| match row {
                Row::Agent { name, counts, .. } => counts
                    .items(None)
                    .into_iter()
                    .find(|(glance, ..)| *glance == Glance::Browsers)
                    .map(|(_, _, tone)| (name.as_str(), tone)),
                _ => None,
            })
            .collect();
        assert_eq!(
            browsers,
            [
                ("lead", Tone::Attention),
                ("solo", Tone::Attention),
                ("alpha", Tone::Muted),
            ]
        );
    }

    #[test]
    fn machine_tags_presence_and_relative_seen_guard_local_identity_and_format_status() {
        let machines = vec![
            ProfileMachine {
                id: "m-online".into(),
                name: "Build Host".into(),
                home: Some(false),
                state: MachineState::Online,
                joined_at: None,
                last_seen: None,
                version: None,
            },
            ProfileMachine {
                id: "m-off".into(),
                name: "   ".into(),
                home: Some(false),
                state: MachineState::Offline,
                joined_at: None,
                last_seen: Some("2026-01-01T00:00:00Z".into()),
                version: None,
            },
        ];
        let index = MachineIndex::new(&machines);
        let online = Machine {
            id: "m-online".into(),
            name: "stale-name".into(),
        };
        let off = Machine {
            id: "m-off".into(),
            name: "Mac\nMini".into(),
        };
        let departed = Machine {
            id: "m-gone-123456".into(),
            name: "  ".into(),
        };

        // Unknown local machine ID or matching local machine ID produces no remote tag.
        assert_eq!(machine_tag(None, &machines, true, Some(&online)), None);
        assert_eq!(
            machine_tag(Some("m-online"), &machines, true, Some(&online)),
            None
        );

        // Remote online machine prefers ProfileMachine name over stale agent machine name.
        let tag_on = index
            .tag(Some("m-local"), true, Some(&online))
            .expect("online tag");
        assert_eq!(tag_on.name, "Build Host");
        assert_eq!(tag_on.presence, MachinePresence::Online);
        assert!(!tag_on.presence.attention());

        // Remote offline machine falls back to sanitized agent machine name and formats relative last_seen.
        let tag_off = index
            .tag(Some("m-local"), true, Some(&off))
            .expect("offline tag");
        assert_eq!(tag_off.name, "Mac Mini");
        assert!(tag_off.presence.attention());
        let seen_epoch = epoch_seconds("2026-01-01T00:00:00Z").unwrap();
        assert_eq!(
            tag_off.presence.label_at(seen_epoch + 150.0),
            "offline · last seen 2m ago"
        );
        assert_eq!(relative_seen(f64::NAN), "just now");
        assert_eq!(relative_seen(3.0 * 86_400.0), "3d ago");

        // Machine absent from read list becomes NotInProfile with 8-char ID fallback when name blank;
        // before machines_read is true it stays Unknown.
        let tag_gone = machine_tag(Some("m-local"), &machines, true, Some(&departed)).unwrap();
        assert_eq!(tag_gone.name, "m-gone-1");
        assert_eq!(tag_gone.presence, MachinePresence::NotInProfile);
        assert!(tag_gone.presence.attention());

        let tag_unread = machine_tag(Some("m-local"), &machines, false, Some(&departed)).unwrap();
        assert_eq!(tag_unread.presence, MachinePresence::Unknown);
        assert!(!tag_unread.presence.attention());
    }
}
