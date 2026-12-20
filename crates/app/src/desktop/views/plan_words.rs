//! What the Plans view says about agent plans, apart from how it draws them:
//! the group each agent is in, the direction and work it is on, each node's
//! mark, and what it waits on.

use agent_interface_roster::views::agent_plans::{
    DependencyState, Node, NodeState, On, Plan, Shown,
};

use crate::desktop::{
    agent_status::{AgentState, Status},
    components::Step,
};

/// What an agent needs, by which Plans groups them, in the order shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group {
    NeedsYou,
    /// Not working, with work left and nothing holding it.
    Stopped,
    Working,
    /// Held by other work, or by its own runs.
    Waiting,
    /// With work left, while the roster does not say how the agent is.
    Unknown,
    /// No work left or planned.
    Quiet,
}

impl Group {
    pub const ALL: [Self; 6] = [
        Self::NeedsYou,
        Self::Stopped,
        Self::Working,
        Self::Waiting,
        Self::Unknown,
        Self::Quiet,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::NeedsYou => "NEEDS YOU",
            Self::Stopped => "STOPPED",
            Self::Working => "WORKING",
            Self::Waiting => "WAITING",
            Self::Unknown => "STATE NOT KNOWN",
            Self::Quiet => "NOTHING UNDER WAY",
        }
    }
}

/// The group of the agent whose plan this is; `status` is none once it is no
/// longer registered.
pub(super) fn group(plan: &Plan, status: Option<&Status>) -> Group {
    let direction = current_direction(plan);
    if status.is_some_and(|s| s.state.needs_you() && !s.stale)
        || direction.is_some_and(waits_on_you)
    {
        return Group::NeedsYou;
    }
    if working(status) {
        return Group::Working;
    }
    let work = direction.and_then(|direction| current(direction.below()));
    let waits = |node: &Node| node.shown_as == Shown::WaitingOnAgent;
    let held = work.is_some_and(waits)
        || (direction.is_some_and(waits) && work.is_none_or(|work| work.shown_as != Shown::Now));
    match status {
        _ if held => Group::Waiting,
        Some(status) if status.waiting_on_runs().is_some() => Group::Waiting,
        _ if work.is_none() => Group::Quiet,
        Some(status) if status.stale => Group::Unknown,
        None => Group::Stopped,
        Some(status) => match status.state {
            AgentState::Idle | AgentState::Offline => Group::Stopped,
            _ => Group::Unknown,
        },
    }
}

/// Whether the roster says the agent works now. A plan marks what its agent
/// is on whether that agent runs or not.
pub(super) fn working(status: Option<&Status>) -> bool {
    status.is_some_and(|status| status.state.working() && !status.stale)
}

/// How an agent with work left is not working: "stopped 3h", "idle".
pub(super) fn stopped(status: Option<&Status>) -> String {
    match status {
        None => "no longer registered".into(),
        Some(status) if status.state == AgentState::Offline => match held_for(status) {
            Some(seconds) => format!("stopped {}", lasting(seconds)),
            None => "stopped".into(),
        },
        Some(_) => "idle".into(),
    }
}

/// How many seconds an agent has been in its state, when the roster says.
pub(in crate::desktop) fn held_for(status: &Status) -> Option<u64> {
    let since = status.since.filter(|since| *since > 0.)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs_f64();
    (now >= since).then_some((now - since) as u64)
}

/// Whether `direction`, or work in it, waits on the person.
fn waits_on_you(direction: &Node) -> bool {
    std::iter::once(direction)
        .chain(direction.below())
        .any(|node| node.shown_as == Shown::WaitingOnYou)
}

/// The first decision `direction`, or work in it, waits on.
pub(super) fn decision(direction: &Node) -> Option<&str> {
    std::iter::once(direction)
        .chain(direction.below())
        .filter(|node| node.shown_as == Shown::WaitingOnYou)
        .flat_map(|node| &node.waits_on)
        .filter(|dependency| dependency.state == DependencyState::Open)
        .find_map(|dependency| match &dependency.on {
            On::Decision { decision_id } => Some(decision_id.as_str()),
            _ => None,
        })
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

/// The direction an agent is on: one that waits on the person, else the
/// first active one with work on now, else with work left, else the first with any, else the first
/// active, else the first.
pub(in crate::desktop) fn current_direction(plan: &Plan) -> Option<&Node> {
    let active = |direction: &&Node| direction.state == NodeState::Active;
    let on = |direction: &&Node| {
        let mut below = direction.below().iter();
        below.any(|work| work.shown_as == Shown::Now)
    };
    let left = |direction: &&Node| current(direction.below()).is_some();
    let open = || plan.directions.iter();
    open()
        .find(|direction| waits_on_you(direction))
        .or_else(|| open().find(|direction| active(direction) && on(direction)))
        .or_else(|| open().find(|direction| active(direction) && left(direction)))
        .or_else(|| open().find(left))
        .or_else(|| open().find(active))
        .or_else(|| open().next())
}

/// What is on among `nodes`: what waits on you, then what is on now, then
/// what can start next, then what waits on other work, else the first still
/// open.
pub(in crate::desktop) fn current(nodes: &[Node]) -> Option<&Node> {
    [
        Shown::WaitingOnYou,
        Shown::Now,
        Shown::Next,
        Shown::WaitingOnAgent,
    ]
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

/// How many of a work item's steps are done and how many there are, where
/// its steps are left out too.
pub(super) fn progress(work: &Node) -> Option<(usize, usize)> {
    done(work.below()).or_else(|| {
        work.progress
            .filter(|progress| progress.of > 0)
            .map(|progress| (progress.done as usize, progress.of as usize))
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn plan(directions: Value) -> Plan {
        serde_json::from_value(json!({
            "author_id": "a", "author_name": "alpha", "agent_name": "alpha",
            "revision_id": "r", "directions": directions,
        }))
        .unwrap()
    }

    fn node(id: &str, shown: &str) -> Value {
        let state = if shown == "now" { "active" } else { "queued" };
        json!({ "node_id": id, "title": id, "state": state, "shown_as": shown })
    }

    fn direction(id: &str, shown: &str, work: Value) -> Value {
        let mut direction = node(id, shown);
        direction["work"] = work;
        direction
    }

    #[test]
    fn an_agent_is_on_the_direction_that_needs_the_person_then_on_one_with_work_left() {
        let on = |directions| {
            current_direction(&plan(directions))
                .map(|direction| direction.node_id.clone())
                .unwrap()
        };
        let finished = direction("finished", "now", json!([node("1", "done")]));
        let next = direction("next", "next", json!([node("2", "next")]));
        let planned = direction("planned", "now", json!([node("5", "outline")]));
        let active = direction("active", "now", json!([node("3", "now")]));
        let asks = direction("asks", "later", json!([node("4", "waiting_on_you")]));
        assert_eq!(on(json!([finished, next, planned, active, asks])), "asks");
        assert_eq!(on(json!([finished, next, planned, active])), "active");
        assert_eq!(on(json!([finished, next, planned])), "planned");
        assert_eq!(on(json!([finished, next])), "next");
        assert_eq!(on(json!([finished])), "finished");
    }

    #[test]
    fn agents_are_grouped_by_what_they_need() {
        let of = |work: Value, state: AgentState| {
            let plan = plan(json!([direction("d", "now", work)]));
            group(&plan, Some(&Status::new(state)))
        };
        use AgentState::{Idle, NeedsYou, Offline, Unavailable, Working};
        let left = json!([node("1", "done"), node("2", "now")]);
        assert_eq!(of(left.clone(), Working), Group::Working);
        assert_eq!(of(left.clone(), Offline), Group::Stopped);
        assert_eq!(of(left.clone(), Idle), Group::Stopped);
        assert_eq!(of(left.clone(), NeedsYou), Group::NeedsYou);
        // What is not known is not called stopped.
        assert_eq!(of(left, Unavailable), Group::Unknown);

        let asks = json!([node("1", "now"), node("2", "waiting_on_you")]);
        assert_eq!(of(asks, Working), Group::NeedsYou);

        // Held only while nothing else can start.
        let held = json!([node("1", "waiting_on_agent"), node("2", "outline")]);
        assert_eq!(of(held, Idle), Group::Waiting);
        let free = json!([node("1", "waiting_on_agent"), node("2", "next")]);
        assert_eq!(of(free, Idle), Group::Stopped);

        assert_eq!(of(json!([node("1", "done")]), Offline), Group::Quiet);

        // Also without work left of its own.
        let blocked = plan(json!([direction("d", "waiting_on_agent", json!([]))]));
        assert_eq!(group(&blocked, Some(&Status::new(Idle))), Group::Waiting);
        assert_eq!(group(&plan(json!([])), None), Group::Quiet);
    }
}
