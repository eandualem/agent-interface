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
pub(super) fn current_direction(plan: &Plan) -> Option<&Node> {
    plan.directions
        .iter()
        .find(|direction| direction.state == NodeState::Active)
        .or_else(|| plan.directions.first())
}

/// What a direction's work is doing, as Agent Backbone shows it: what is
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

    #[test]
    fn a_state_this_version_does_not_know_has_no_mark_or_words() {
        let plan = plan();
        let mut node = plan.directions[0].below()[0].clone();
        node.shown_as = Shown::Unknown;
        assert_eq!(mark(&node, true), Step::Unmarked);
        assert_eq!(step_state(&node, true), "");
        assert_eq!(state_at(Level::Work, &node, true), None);
        assert_eq!(state_at(Level::Unknown, &plan.directions[0], true), None);
        node.shown_as = Shown::WaitingOnAgent;
        assert_eq!(step_state(&node, true), "Waits on other work");
    }

    #[test]
    fn what_is_on_now_is_worked_on_only_while_its_agent_runs() {
        let fleet = fleet();
        let mut release = fleet.plans[0].directions[0].clone();
        release.shown_as = Shown::Now;
        // The work item keeps the step it is on: "step 3 of 4".
        let mut installer = release.below()[0].clone();
        installer.shown_as = Shown::Now;
        release.work = Some(vec![installer.clone()]);
        let mut step = installer.clone();
        step.current_step = None;
        for (working, mark_is, work, bare, direction, on_step) in [
            (
                true,
                Step::Now,
                "Working · step 3 of 4",
                "Working",
                "Working · 0 of 1 done",
                "Working on this now",
            ),
            (
                false,
                Step::Current,
                "Current · step 3 of 4",
                "Current",
                "Current · 0 of 1 done",
                "The current step",
            ),
        ] {
            assert_eq!(mark(&installer, working), mark_is);
            assert_eq!(work_state(&installer, working), work);
            assert_eq!(work_state(&step, working), bare);
            assert_eq!(direction_state(&release, working), direction);
            assert_eq!(step_state(&step, working), on_step);
        }
        // Two things open at once are worked on at once only while it runs.
        release.work = Some(vec![installer.clone(), installer.clone()]);
        assert_eq!(
            direction_state(&release, true),
            "Working on 2 things at once · 0 of 2 done"
        );
        assert_eq!(
            direction_state(&release, false),
            "Current, with 2 things open · 0 of 2 done"
        );
        // Anything else reads the same whether its agent runs or not.
        installer.shown_as = Shown::Next;
        assert_eq!(mark(&installer, true), mark(&installer, false));
        assert_eq!(work_state(&installer, true), work_state(&installer, false));
    }

    #[test]
    fn an_agent_is_at_work_when_the_roster_says_the_one_its_plan_names_runs() {
        let fleet = fleet();
        let (first, second) = (&fleet.plans[0], &fleet.plans[1]);
        assert_ne!(first.name(), second.name());
        let at_work = AtWork::among(&fleet.plans, |name| name == first.name());
        assert!(at_work.is(&first.author_id));
        assert!(!at_work.is(&second.author_id));
        assert!(!AtWork::default().is(&first.author_id));
        // Its agent no longer registered, a plan is not at work, though an
        // agent that runs now has the name it had.
        let mut retired = first.clone();
        retired.agent_name = None;
        retired.author_name = first.name().to_owned();
        let at_work = AtWork::among([&retired], |name| name == first.name());
        assert!(!at_work.is(&retired.author_id));
    }

    fn fleet() -> Fleet {
        serde_json::from_str(include_str!(
            "../../../../roster/src/views/fixtures/agent-plans.json"
        ))
        .unwrap()
    }

    fn plan() -> Plan {
        serde_json::from_str(include_str!(
            "../../../../roster/src/views/fixtures/agent-plan.json"
        ))
        .unwrap()
    }

    #[test]
    fn states_read_in_words_from_progress_or_steps() {
        let fleet = fleet();
        let release = &fleet.plans[0].directions[0];
        let installer = &release.below()[0];
        // The fleet leaves out steps; progress counts them.
        assert_eq!(work_state(installer, true), "Needs your decision first");
        assert_eq!(
            direction_state(release, true),
            "Needs your decision first · 0 of 2 done"
        );
        assert_eq!(work_state(&release.below()[1], true), "Outline only");
        assert_eq!(
            direction_state(&fleet.plans[0].directions[1], true),
            "Direction only"
        );
        assert_eq!(
            current_step(installer).as_deref(),
            Some("Step 3 of 4: Sign and notarize the installer")
        );
        let plan = plan();
        let steps = plan.directions[0].below()[0].below();
        assert_eq!(step_state(&steps[0], true), "Done");
    }

    #[test]
    fn the_current_direction_is_the_active_one() {
        let plan = &fleet().plans[0];
        assert_eq!(current_direction(plan).unwrap().title, "Release 0.5");
        let ahead = Ahead::of(current_direction(plan).unwrap());
        assert!(ahead.now.is_empty());
        assert_eq!(ahead.waiting[0].title, "Signed installer");
        // The outline item is not next: only one Agent Backbone marks so.
        assert!(ahead.next.is_none());
        assert_eq!(ahead.first().unwrap().title, "Signed installer");
    }

    #[test]
    fn ties_name_both_agents_and_decisions_are_counted() {
        let fleet = fleet();
        let at_work = AtWork::default();
        let (ties, on_you) = ties(&fleet, &at_work);
        assert_eq!(on_you, 1);
        assert!(
            ties.iter()
                .all(|tie| !tie.from.is_empty() && !tie.to.is_empty())
        );
        let installer = &fleet.plans[0].directions[0].below()[0];
        let tags = tags(&fleet, installer, &at_work);
        assert_eq!(
            tags[0].text,
            "Waiting on you · Resume the paused builds tonight?"
        );
        // The resolved dependency is not shown; what it unblocks is.
        assert!(tags.iter().all(|tag| !tag.text.contains("First run")));
        assert!(
            tags.iter()
                .any(|tag| tag.text == "Unblocks packager · Publish the download page")
        );
        // Finished, it waits on nothing; what it unblocks still shows.
        let mut done = installer.clone();
        done.shown_as = Shown::Done;
        let tags = super::tags(&fleet, &done, &at_work);
        assert!(tags.iter().all(|tag| !tag.text.starts_with("Waiting on")));
        assert!(tags.iter().any(|tag| tag.text.starts_with("Unblocks")));
    }
}
