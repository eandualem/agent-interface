//! What the Plans view says about agent plans, apart from how it draws them:
//! each node's mark and state in words, the direction an agent is on, what
//! it works on now and what follows, and who waits on whom across agents.
//! A state is always said in words beside its mark, never by colour alone.

use agent_interface_roster::views::agent_plans::{
    DependencyState, Fleet, Level, Node, NodeState, On, Plan, Shown,
};

use std::collections::HashSet;

use crate::desktop::components::Step;

/// The agents at work right now, by the author of their plan. A plan marks
/// what its agent is on whether that agent runs or not, and only the
/// roster says that it runs: "working" is said of an agent in here, and
/// "current" of any other.
#[derive(Clone, Debug, Default)]
pub(super) struct AtWork(HashSet<String>);

impl AtWork {
    /// The authors among `plans` whose agent `runs`, asked by the name it
    /// is registered under now. A plan whose agent is no longer registered
    /// is never at work: another agent may have taken its old name.
    pub fn among<'a>(
        plans: impl IntoIterator<Item = &'a Plan>,
        runs: impl Fn(&str) -> bool,
    ) -> Self {
        Self(
            plans
                .into_iter()
                .filter(|plan| plan.agent_name.as_deref().is_some_and(&runs))
                .map(|plan| plan.author_id.clone())
                .collect(),
        )
    }

    /// Whether the agent whose plan `author_id` wrote is at work.
    pub fn is(&self, author_id: &str) -> bool {
        self.0.contains(author_id)
    }
}

/// A node's mark; one that is on now turns only while its agent is
/// `working`.
pub(super) fn mark(node: &Node, working: bool) -> Step {
    match node.shown_as {
        Shown::Done => Step::Done,
        Shown::Dropped => Step::Dropped,
        Shown::Now if working => Step::Now,
        Shown::Now => Step::Current,
        Shown::WaitingOnYou => Step::Waits,
        Shown::WaitingOnAgent => Step::WaitsOnAgent,
        Shown::Outline => Step::Outline,
        Shown::Next | Shown::Later => Step::Ahead,
        // A state this version does not know: the title without a mark.
        Shown::Unknown => Step::Unmarked,
    }
}

/// How many of these are said: "1 step", "3 steps".
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What is said of something on now: that it is worked on while its agent
/// is `working`, else only that it is the current one.
pub(super) fn on_now(working: bool) -> &'static str {
    if working { "Working" } else { "Current" }
}

/// A work item's state in words, from its progress where its steps are
/// left out.
pub(super) fn work_state(work: &Node, working: bool) -> String {
    let steps = work.steps.as_ref().map_or_else(
        || work.progress.map_or(0, |progress| progress.of as usize),
        |steps| {
            steps
                .iter()
                .filter(|step| step.shown_as != Shown::Dropped)
                .count()
        },
    );
    match work.shown_as {
        Shown::Done if steps > 0 => format!("Done · {}", count(steps, "step", "steps")),
        Shown::Done => "Done".into(),
        Shown::Dropped => "Dropped".into(),
        Shown::Now => match &work.current_step {
            Some(step) => format!(
                "{} · step {} of {}",
                on_now(working),
                step.position,
                step.of
            ),
            None => on_now(working).into(),
        },
        Shown::WaitingOnYou => "Needs your decision first".into(),
        // On other work, of another agent or of its own; its tags say whose.
        Shown::WaitingOnAgent => "Waits on other work".into(),
        Shown::Outline => "Outline only".into(),
        Shown::Next if steps > 0 => format!("Next · {} planned", count(steps, "step", "steps")),
        Shown::Next => "Next".into(),
        Shown::Later if steps > 0 => format!("Later · {} planned", count(steps, "step", "steps")),
        Shown::Later => "Later".into(),
        Shown::Unknown => String::new(),
    }
}

/// A direction's state in words: how far its work is.
pub(super) fn direction_state(direction: &Node, working: bool) -> String {
    let work = direction.below();
    let open: Vec<&Node> = work
        .iter()
        .filter(|work| work.shown_as != Shown::Dropped)
        .collect();
    let done = open
        .iter()
        .filter(|work| work.shown_as == Shown::Done)
        .count();
    let so_far = |n: usize| count(n, "work item so far", "work items so far");
    let of = format!("{done} of {} done", open.len());
    match direction.shown_as {
        // A finished direction comes without its work until it is opened.
        Shown::Done if direction.work.is_none() => "Done".into(),
        Shown::Done => format!("Done · {}", count(open.len(), "work item", "work items")),
        Shown::Dropped => "Dropped".into(),
        Shown::Now => match open
            .iter()
            .filter(|work| work.shown_as == Shown::Now)
            .count()
        {
            n if n > 1 && working => format!("Working on {n} things at once · {of}"),
            n if n > 1 => format!("Current, with {n} things open · {of}"),
            _ => format!("{} · {of}", on_now(working)),
        },
        Shown::WaitingOnYou => format!("Needs your decision first · {of}"),
        Shown::WaitingOnAgent => format!("Waits on other work · {of}"),
        Shown::Outline => "Direction only".into(),
        Shown::Next if !open.is_empty() => format!("Next · {}", so_far(open.len())),
        Shown::Next => "Next".into(),
        Shown::Later if !open.is_empty() => format!("Later · {}", so_far(open.len())),
        Shown::Later => "Later".into(),
        Shown::Unknown => String::new(),
    }
}

/// A step's state in words.
pub(super) fn step_state(step: &Node, working: bool) -> &'static str {
    match step.shown_as {
        Shown::Done => "Done",
        Shown::Dropped => "Dropped",
        Shown::Now if working => "Working on this now",
        Shown::Now => "The current step",
        Shown::WaitingOnYou => "Needs your decision first",
        Shown::WaitingOnAgent => "Waits on other work",
        Shown::Outline | Shown::Next | Shown::Later => "Planned",
        Shown::Unknown => "",
    }
}

/// A dependency target's state in words, by its level; none for a level or
/// state this version does not know.
fn state_at(level: Level, target: &Node, working: bool) -> Option<String> {
    let words = match level {
        Level::Direction => direction_state(target, working),
        Level::Work => work_state(target, working),
        Level::Step => step_state(target, working).to_owned(),
        Level::Unknown => return None,
    };
    (!words.is_empty()).then_some(words)
}

/// The direction an agent is on: the first active one, else the first open
/// one.
pub(in crate::desktop) fn current_direction(plan: &Plan) -> Option<&Node> {
    plan.directions
        .iter()
        .find(|direction| direction.state == NodeState::Active)
        .or_else(|| plan.directions.first())
}

/// What a direction's work is doing, as Agent Interface Core shows it: what is
/// worked on now, what waits on you or another agent, and what comes next.
pub(super) struct Ahead<'a> {
    pub now: Vec<&'a Node>,
    pub waiting: Vec<&'a Node>,
    pub next: Option<&'a Node>,
}

impl<'a> Ahead<'a> {
    pub fn of(direction: &'a Node) -> Self {
        let work = direction.below();
        let shown = |shown: Shown| work.iter().filter(move |w| w.shown_as == shown);
        Self {
            now: shown(Shown::Now).collect(),
            waiting: work.iter().filter(|w| w.shown_as.waits()).collect(),
            next: shown(Shown::Next).next(),
        }
    }

    /// The work item the zoom goes in to: on now, else waiting, else next.
    pub fn first(&self) -> Option<&'a Node> {
        self.now
            .first()
            .or(self.waiting.first())
            .copied()
            .or(self.next)
    }
}

/// What is on among `nodes`: what waits on you, then what is on now, then
/// what waits on other work, else the first still open.
pub(in crate::desktop) fn current(nodes: &[Node]) -> Option<&Node> {
    [Shown::WaitingOnYou, Shown::Now, Shown::WaitingOnAgent]
        .into_iter()
        .find_map(|shown| nodes.iter().find(|node| node.shown_as == shown))
        .or_else(|| nodes.iter().find(|node| !node.shown_as.closed()))
}

/// How many of `nodes` are done and how many there are, without the dropped
/// ones; none when there are none. Agents finish out of order, so the place
/// of what is on would not say how far they are.
pub(in crate::desktop) fn done(nodes: &[Node]) -> Option<(usize, usize)> {
    let planned = nodes.iter().filter(|n| n.shown_as != Shown::Dropped);
    let done = planned
        .clone()
        .filter(|n| n.shown_as == Shown::Done)
        .count();
    Some((done, planned.count())).filter(|(_, of)| *of > 0)
}

/// What `node` waits on, in words; none while nothing holds it.
pub(in crate::desktop) fn waits_on(node: &Node) -> Option<String> {
    let held = node
        .waits_on
        .iter()
        .find(|dependency| dependency.state == DependencyState::Open)?;
    Some(match &held.on {
        On::Decision { .. } => format!("Waits for your decision: {}", held.title),
        On::PlanNode { agent_name, .. } => format!(
            "Waits on {}: {}",
            agent_name.as_deref().unwrap_or("a former agent"),
            held.title
        ),
        On::Unknown => format!("Waits on: {}", held.title),
    })
}

/// How long something has lasted, by its largest units: "2h 10m".
pub(in crate::desktop) fn lasting(seconds: u64) -> String {
    let minutes = seconds / 60;
    match (minutes / 1440, minutes / 60, minutes % 60) {
        (0, 0, 0) => "just now".into(),
        (0, 0, minutes) => format!("{minutes}m"),
        (0, hours, 0) => format!("{hours}h"),
        (0, hours, minutes) => format!("{hours}h {minutes}m"),
        (1, ..) => "1 day".into(),
        (days, ..) => format!("{days} days"),
    }
}

/// "Step 3 of 4: Sign the installer", for a work item being worked on.
pub(super) fn current_step(work: &Node) -> Option<String> {
    let step = work.current_step.as_ref()?;
    Some(format!(
        "Step {} of {}: {}",
        step.position, step.of, step.title
    ))
}

/// Where a node is, in a fleet: its agent, and its direction and work item
/// when it is below one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub author_id: String,
    pub direction: String,
    pub work: Option<String>,
}

/// The node `node_id` names in `plan`, and where it is.
pub(super) fn find<'a>(plan: &'a Plan, node_id: &str) -> Option<(&'a Node, Place)> {
    let place = |direction: &Node, work: Option<&Node>| Place {
        author_id: plan.author_id.clone(),
        direction: direction.node_id.clone(),
        work: work.map(|work| work.node_id.clone()),
    };
    for direction in plan.directions.iter().chain(&plan.closed.items) {
        if direction.node_id == node_id {
            return Some((direction, place(direction, None)));
        }
        for work in direction.below() {
            if work.node_id == node_id {
                return Some((work, place(direction, Some(work))));
            }
            if let Some(step) = work.below().iter().find(|step| step.node_id == node_id) {
                return Some((step, place(direction, Some(work))));
            }
        }
    }
    None
}

/// A dependency drawn as a tag: what it says, and where it leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Tag {
    pub text: String,
    /// The other side's state in words, when the fleet holds it.
    pub status: Option<String>,
    pub to: To,
}

/// Where a tag leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum To {
    /// A decision in Waiting on You.
    Decision(String),
    /// A node of an agent's plan.
    Node { author_id: String, node_id: String },
    /// Nowhere: a kind this version does not know.
    Nothing,
}

/// The tags of `node`'s open dependencies: what it waits on, while it is
/// open, then what it unblocks.
pub(super) fn tags(fleet: &Fleet, node: &Node, at_work: &AtWork) -> Vec<Tag> {
    let open = |list: &'_ [agent_interface_roster::views::agent_plans::Dependency]| {
        list.iter()
            .filter(|dependency| dependency.state == DependencyState::Open)
            .cloned()
            .collect::<Vec<_>>()
    };
    let mut tags = Vec::new();
    // A finished or dropped node waits on nothing, whatever its
    // dependencies still say.
    let waits_on = if node.shown_as.closed() {
        Vec::new()
    } else {
        open(&node.waits_on)
    };
    for (waits, dependency) in waits_on
        .into_iter()
        .map(|d| (true, d))
        .chain(open(&node.unblocks).into_iter().map(|d| (false, d)))
    {
        tags.push(match dependency.on {
            On::Decision { decision_id } => Tag {
                text: if waits {
                    format!("Waiting on you · {}", dependency.title)
                } else {
                    format!("Unblocks your decision · {}", dependency.title)
                },
                status: None,
                to: To::Decision(decision_id),
            },
            On::PlanNode {
                author_id,
                node_id,
                agent_name,
                level,
            } => {
                let agent = agent_name.unwrap_or_else(|| "a former agent".into());
                let status = fleet
                    .plans
                    .iter()
                    .find(|plan| plan.author_id == author_id)
                    .and_then(|plan| find(plan, &node_id))
                    .and_then(|(target, _)| state_at(level, target, at_work.is(&author_id)));
                Tag {
                    // A level this version does not know: the title alone.
                    text: if level == Level::Unknown {
                        dependency.title
                    } else {
                        format!(
                            "{} {agent} · {}",
                            if waits { "Waits on" } else { "Unblocks" },
                            dependency.title
                        )
                    },
                    status,
                    to: To::Node { author_id, node_id },
                }
            }
            On::Unknown => Tag {
                text: dependency.title,
                status: None,
                to: To::Nothing,
            },
        });
    }
    tags
}

/// One agent's open plan item waiting on another agent's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Tie {
    pub from: String,
    pub from_place: Place,
    pub to: String,
    pub to_node: (String, String),
    pub status: Option<String>,
}

/// Who waits on whom across the fleet, and how many plan items wait on a
/// decision from the owner.
pub(super) fn ties(fleet: &Fleet, at_work: &AtWork) -> (Vec<Tie>, usize) {
    let mut ties = Vec::new();
    let mut on_you = 0;
    for plan in &fleet.plans {
        for direction in &plan.directions {
            let nodes = std::iter::once((direction, None))
                .chain(direction.below().iter().map(|work| (work, Some(work))))
                .filter(|(node, _)| !node.shown_as.closed());
            for (node, work) in nodes {
                let open = || {
                    node.waits_on
                        .iter()
                        .filter(|dependency| dependency.state == DependencyState::Open)
                };
                // Each plan item once, however many decisions it waits on.
                if open().any(|dependency| matches!(dependency.on, On::Decision { .. })) {
                    on_you += 1;
                }
                for dependency in open() {
                    match &dependency.on {
                        On::PlanNode {
                            author_id,
                            node_id,
                            agent_name,
                            level,
                        } if author_id != &plan.author_id => {
                            let status = fleet
                                .plans
                                .iter()
                                .find(|other| &other.author_id == author_id)
                                .and_then(|other| find(other, node_id))
                                .and_then(|(target, _)| {
                                    state_at(*level, target, at_work.is(author_id))
                                });
                            ties.push(Tie {
                                from: format!("{} · {}", plan.name(), node.title),
                                from_place: Place {
                                    author_id: plan.author_id.clone(),
                                    direction: direction.node_id.clone(),
                                    work: work.map(|work| work.node_id.clone()),
                                },
                                to: if *level == Level::Unknown {
                                    dependency.title.clone()
                                } else {
                                    format!(
                                        "{} · {}",
                                        agent_name.as_deref().unwrap_or("a former agent"),
                                        dependency.title
                                    )
                                },
                                to_node: (author_id.clone(), node_id.clone()),
                                status,
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    (ties, on_you)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_roster::views::agent_plans::{Closed, Dependency, Progress};
    use serde_json::json;

    fn node(id: &str, title: &str, state: NodeState, shown_as: Shown) -> Node {
        let mut n: Node = serde_json::from_value(json!({
            "node_id": id,
            "title": title,
        }))
        .unwrap();
        n.state = state;
        n.shown_as = shown_as;
        n
    }

    fn plan(author_id: &str, agent_name: Option<&str>, directions: Vec<Node>) -> Plan {
        Plan {
            author_id: author_id.into(),
            author_name: author_id.into(),
            agent_name: agent_name.map(str::to_owned),
            revision_id: "r1".into(),
            updated_at: String::new(),
            why: Vec::new(),
            directions,
            closed: Closed::default(),
        }
    }

    #[test]
    fn ahead_current_direction_find_and_at_work_select_active_registered_plan_nodes() {
        let s1 = node("s1", "First step", NodeState::Active, Shown::Now);
        let s2 = node("s2", "Dropped step", NodeState::Dropped, Shown::Dropped);
        let mut w_now = node("w1", "Build API", NodeState::Active, Shown::Now);
        w_now.steps = Some(vec![s1, s2]);
        let mut w_wait = node("w2", "Wait work", NodeState::Queued, Shown::WaitingOnYou);
        w_wait.progress = Some(Progress { done: 0, of: 3 });
        let w_next = node("w3", "Next work", NodeState::Queued, Shown::Next);
        let w_done = node("w4", "Done work", NodeState::Done, Shown::Done);

        let mut d_active = node("d1", "Ship v1", NodeState::Active, Shown::Now);
        d_active.work = Some(vec![w_now, w_wait.clone(), w_next.clone(), w_done]);

        // Ahead::first prefers Now -> Waiting -> Next.
        let ahead = Ahead::of(&d_active);
        assert_eq!(ahead.first().unwrap().node_id, "w1");
        let mut d_wait_next = node("d2", "Later", NodeState::Queued, Shown::Next);
        d_wait_next.work = Some(vec![w_wait, w_next]);
        assert_eq!(Ahead::of(&d_wait_next).first().unwrap().node_id, "w2");

        // current_direction picks the first Active direction, falling back to first open direction.
        let p = plan("a1", Some("alpha"), vec![d_wait_next, d_active]);
        assert_eq!(current_direction(&p).unwrap().node_id, "d1");

        // find locates directions, work items, and steps with their enclosing Place.
        let (_, place) = find(&p, "s1").expect("find step");
        assert_eq!(
            place,
            Place {
                author_id: "a1".into(),
                direction: "d1".into(),
                work: Some("w1".into()),
            }
        );

        // AtWork only marks plans whose registered agent_name currently runs (unregistered former agents never run).
        let former = plan("a2", None, Vec::new());
        let at_work = AtWork::among([&p, &former], |name| name == "alpha");
        assert!(at_work.is("a1"));
        assert!(!at_work.is("a2"));
    }

    #[test]
    fn tags_and_ties_capture_cross_agent_waits_omit_closed_waits_and_count_decisions_once_per_node()
    {
        let target_work = node("w-target", "Schema ready", NodeState::Active, Shown::Now);
        let mut d_beta = node("d-beta", "Backend", NodeState::Active, Shown::Now);
        d_beta.work = Some(vec![target_work]);
        let beta = plan("b1", Some("beta"), vec![d_beta]);

        // Open work waits on TWO decisions (must count as 1 in `on_you`),
        // one self-plan dependency (must be excluded from cross-agent `ties`),
        // and one cross-agent dependency on beta's w-target.
        let mut w_alpha = node(
            "w-alpha",
            "Client UI",
            NodeState::Queued,
            Shown::WaitingOnYou,
        );
        w_alpha.waits_on = vec![
            Dependency {
                on: On::Decision {
                    decision_id: "dec-1".into(),
                },
                title: "Pick colour".into(),
                state: DependencyState::Open,
            },
            Dependency {
                on: On::Decision {
                    decision_id: "dec-2".into(),
                },
                title: "Pick font".into(),
                state: DependencyState::Open,
            },
            Dependency {
                on: On::PlanNode {
                    author_id: "a1".into(),
                    node_id: "d-alpha".into(),
                    agent_name: Some("alpha".into()),
                    level: Level::Direction,
                },
                title: "Own direction".into(),
                state: DependencyState::Open,
            },
            Dependency {
                on: On::PlanNode {
                    author_id: "b1".into(),
                    node_id: "w-target".into(),
                    agent_name: Some("beta".into()),
                    level: Level::Work,
                },
                title: "Schema ready".into(),
                state: DependencyState::Open,
            },
            Dependency {
                on: On::PlanNode {
                    author_id: "b1".into(),
                    node_id: "w-target".into(),
                    agent_name: Some("beta".into()),
                    level: Level::Work,
                },
                title: "Already resolved".into(),
                state: DependencyState::Resolved,
            },
        ];

        // A closed node with a stale open `waits_on` still omits waits_on in `tags` and `ties`,
        // while keeping open `unblocks` tags.
        let mut w_closed = node("w-closed", "Finished", NodeState::Done, Shown::Done);
        w_closed.waits_on = vec![Dependency {
            on: On::Decision {
                decision_id: "dec-old".into(),
            },
            title: "Stale".into(),
            state: DependencyState::Open,
        }];
        w_closed.unblocks = vec![Dependency {
            on: On::Decision {
                decision_id: "dec-next".into(),
            },
            title: "Next decision".into(),
            state: DependencyState::Open,
        }];

        let mut d_alpha = node("d-alpha", "Frontend", NodeState::Active, Shown::Now);
        d_alpha.work = Some(vec![w_alpha, w_closed.clone()]);
        let alpha = plan("a1", Some("alpha"), vec![d_alpha]);

        let fleet = Fleet {
            plans: vec![alpha, beta],
        };
        let at_work = AtWork::among(&fleet.plans, |name| name == "beta");

        let (found_ties, on_you) = ties(&fleet, &at_work);
        assert_eq!(on_you, 1);
        assert_eq!(found_ties.len(), 1);
        assert_eq!(found_ties[0].from, "alpha · Client UI");
        assert_eq!(found_ties[0].to, "beta · Schema ready");
        assert_eq!(found_ties[0].status.as_deref(), Some("Working"));

        let closed_tags = tags(&fleet, &w_closed, &at_work);
        assert_eq!(closed_tags.len(), 1);
        assert_eq!(
            closed_tags[0].text,
            "Unblocks your decision · Next decision"
        );
        assert_eq!(closed_tags[0].to, To::Decision("dec-next".into()));
    }
}
