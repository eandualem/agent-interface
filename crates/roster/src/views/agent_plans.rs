//! Agent plans: what each agent is working towards, as a tree it edits node
//! by node: directions, the work items of a direction, and the steps of a
//! work item. Read from `/api/agent-plans`.
//!
//! The agent writes how far a node is, its `state`; what a person sees,
//! `shown_as`, the service derives from that and from the node's open
//! dependencies. Every set the service may grow decodes a value this version
//! does not know to the reading the contract gives it.

use serde::Deserialize;

use super::{Api, UNAVAILABLE, UNREADABLE, decisions::Link};

/// How far a node is, as its agent wrote it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeState {
    /// Being worked on.
    Active,
    /// Finished.
    Done,
    /// Given up.
    Dropped,
    /// Not started, or a state this version does not know.
    #[default]
    #[serde(other)]
    Queued,
}

/// What a person sees of a node, derived by the service.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shown {
    /// Finished.
    Done,
    /// Given up.
    Dropped,
    /// A decision it waits on is open.
    WaitingOnYou,
    /// Another dependency is open.
    WaitingOnAgent,
    /// Being worked on.
    Now,
    /// Queued with nothing below it yet.
    Outline,
    /// The first of its parent's queued nodes that can start.
    Next,
    /// Queued after that.
    Later,
    /// A value this version does not know: the title without a state mark.
    #[default]
    #[serde(other)]
    Unknown,
}

impl Shown {
    /// Whether the node is closed.
    pub fn closed(self) -> bool {
        matches!(self, Self::Done | Self::Dropped)
    }

    /// Whether the node waits, on the owner or on another agent.
    pub fn waits(self) -> bool {
        matches!(self, Self::WaitingOnYou | Self::WaitingOnAgent)
    }
}

/// Where a dependency stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyState {
    /// Its target was done, or its decision answered.
    Resolved,
    /// Its target was dropped, or its decision withdrawn or superseded.
    Void,
    /// Still holding the node, or a state this version does not know.
    #[default]
    #[serde(other)]
    Open,
}

/// A node's level in its plan.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Where the agent is heading.
    Direction,
    /// A piece of work in a direction.
    Work,
    /// A step of a work item.
    Step,
    /// A level this version cannot show: the title alone.
    #[default]
    #[serde(other)]
    Unknown,
}

/// What a dependency is on.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum On {
    /// A node of an agent's plan, this one's or another's.
    PlanNode {
        /// The plan's author.
        author_id: String,
        /// The node.
        node_id: String,
        /// Its agent's name, none when it is no longer registered.
        #[serde(default)]
        agent_name: Option<String>,
        /// The node's level.
        #[serde(default)]
        level: Level,
    },
    /// A decision put to the owner.
    Decision {
        /// Its ID.
        decision_id: String,
    },
    /// A kind this version does not know: its title, opening nothing.
    #[serde(other)]
    Unknown,
}

/// One node waiting on another, or on a decision: in `waits_on` the side
/// waited on, in `unblocks` the side that waits.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Dependency {
    /// The other side.
    #[serde(flatten)]
    pub on: On,
    /// Its title, or the decision's question.
    pub title: String,
    /// Whether it still holds.
    #[serde(default)]
    pub state: DependencyState,
}

/// A work item's steps done, out of those not dropped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Progress {
    /// Done.
    pub done: u32,
    /// Not dropped.
    pub of: u32,
}

/// The step a work item is on.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CurrentStep {
    /// The step.
    pub node_id: String,
    /// Its title.
    pub title: String,
    /// Its place among the steps, from 1.
    pub position: u32,
    /// How many steps there are.
    pub of: u32,
}

/// A node of a plan, at any level. A list of what is below it is empty when
/// it has nothing below it, and none where the route leaves it out.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Node {
    /// Its ID, kept for good.
    pub node_id: String,
    /// Its level, given only where a node is served alone.
    #[serde(default)]
    pub level: Option<Level>,
    /// How far it is, as its agent wrote it.
    #[serde(default)]
    pub state: NodeState,
    /// What a person sees.
    #[serde(default)]
    pub shown_as: Shown,
    /// One line.
    pub title: String,
    /// One sentence, for a direction or a work item.
    #[serde(default)]
    pub summary: String,
    /// The explanation, in paragraphs.
    #[serde(default)]
    pub why: Vec<String>,
    /// Why a queued node has nothing below it yet.
    #[serde(default)]
    pub outline_note: String,
    /// A step's note.
    #[serde(default)]
    pub note: String,
    /// What it waits on.
    #[serde(default)]
    pub waits_on: Vec<Dependency>,
    /// What waits on it.
    #[serde(default)]
    pub unblocks: Vec<Dependency>,
    /// Records it links to.
    #[serde(default)]
    pub links: Vec<Link>,
    /// Reference lines.
    #[serde(default)]
    pub references: Vec<String>,
    /// A direction's work items.
    #[serde(default)]
    pub work: Option<Vec<Node>>,
    /// A work item's steps.
    #[serde(default)]
    pub steps: Option<Vec<Node>>,
    /// A work item's steps done.
    #[serde(default)]
    pub progress: Option<Progress>,
    /// The step a work item is on, while one is active.
    #[serde(default)]
    pub current_step: Option<CurrentStep>,
}

impl Node {
    /// What is below it: a direction's work items or a work item's steps;
    /// empty where they were left out.
    pub fn below(&self) -> &[Node] {
        self.work
            .as_deref()
            .or(self.steps.as_deref())
            .unwrap_or_default()
    }
}

/// A plan's closed directions: a page of them, the last closed first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Closed {
    /// How many there are.
    #[serde(default)]
    pub count: u64,
    /// This page of them, each without its work.
    #[serde(default)]
    pub items: Vec<Node>,
    /// The cursor for the next page; none on the last, and in the fleet.
    #[serde(default)]
    pub older: Option<String>,
}

/// One agent's plan.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Plan {
    /// Its stable author ID.
    pub author_id: String,
    /// The name its agent had when it last edited it.
    pub author_name: String,
    /// Its agent's name, none when the agent is no longer registered.
    #[serde(default)]
    pub agent_name: Option<String>,
    /// The revision, for feedback and edits.
    pub revision_id: String,
    /// When it last changed.
    #[serde(default)]
    pub updated_at: String,
    /// The plan's own explanation, in paragraphs.
    #[serde(default)]
    pub why: Vec<String>,
    /// The open directions, in order.
    #[serde(default)]
    pub directions: Vec<Node>,
    /// The closed ones.
    #[serde(default)]
    pub closed: Closed,
}

impl Plan {
    /// The name to show: the agent's, else the author's.
    pub fn name(&self) -> &str {
        self.agent_name.as_deref().unwrap_or(&self.author_name)
    }
}

/// Every agent's plan: open directions and their work items, without steps
/// and without closed directions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Fleet {
    /// One plan per agent that has one.
    #[serde(default)]
    pub plans: Vec<Plan>,
}

/// One node with everything below it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct NodeDetail {
    /// The plan's author.
    pub author_id: String,
    /// The plan's revision.
    pub revision_id: String,
    /// The node.
    pub node: Node,
}

/// The most closed directions one page holds: the service's default.
const CLOSED_PAGE: usize = 20;

/// Read every agent's plan.
pub(crate) fn read_fleet(api: &Api<'_>) -> Result<Fleet, &'static str> {
    decode(&api.get("/api/agent-plans")?)
}

/// Read one agent's plan, with its closed directions from `before` when
/// given. None when the agent has no plan.
pub(crate) fn read_plan(
    api: &Api<'_>,
    author_id: &str,
    before: Option<&str>,
) -> Result<Option<Plan>, &'static str> {
    let mut path = format!(
        "/api/agent-plans/{}?limit={CLOSED_PAGE}",
        super::decisions::escape(author_id)
    );
    if let Some(before) = before {
        path.push_str("&before=");
        path.push_str(&super::decisions::escape(before));
    }
    missing_as_none(api, &path)
}

/// Read one node with everything below it. None when the plan or the node
/// does not exist.
pub(crate) fn read_node(
    api: &Api<'_>,
    author_id: &str,
    node_id: &str,
) -> Result<Option<NodeDetail>, &'static str> {
    let path = format!(
        "/api/agent-plans/{}/nodes/{}",
        super::decisions::escape(author_id),
        super::decisions::escape(node_id)
    );
    missing_as_none(api, &path)
}

fn missing_as_none<T: for<'de> Deserialize<'de>>(
    api: &Api<'_>,
    path: &str,
) -> Result<Option<T>, &'static str> {
    match api.fetch(path, super::VIEW_LIMIT) {
        Ok(body) => decode(&body).map(Some),
        Err(Some(404)) => Ok(None),
        Err(_) => Err(UNAVAILABLE),
    }
}

fn decode<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T, &'static str> {
    serde_json::from_slice(body).map_err(|_| UNREADABLE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fleet_leaves_out_steps_and_closed_directions() {
        let fleet: Fleet = decode(include_str!("fixtures/agent-plans.json").as_bytes()).unwrap();
        let builder = &fleet.plans[0];
        assert_eq!(builder.name(), "builder");
        let release = &builder.directions[0];
        assert_eq!(release.shown_as, Shown::WaitingOnYou);
        let installer = &release.below()[0];
        assert_eq!(installer.steps, None);
        assert_eq!(installer.progress, Some(Progress { done: 2, of: 4 }));
        assert_eq!(installer.current_step.as_ref().unwrap().position, 3);
        assert!(matches!(installer.waits_on[0].on, On::Decision { .. }));
        assert_eq!(installer.waits_on[1].state, DependencyState::Resolved);
        let On::PlanNode {
            agent_name, level, ..
        } = &installer.unblocks[0].on
        else {
            panic!("a plan node");
        };
        assert_eq!(
            (agent_name.as_deref(), *level),
            (Some("packager"), Level::Work)
        );
        assert!(builder.closed.items.is_empty());
        assert_eq!(builder.closed.count, 1);
    }

    #[test]
    fn a_plan_has_steps_and_a_page_of_closed_directions() {
        let plan: Plan = decode(include_str!("fixtures/agent-plan.json").as_bytes()).unwrap();
        let installer = &plan.directions[0].below()[0];
        assert!(!installer.below().is_empty());
        assert_eq!(plan.closed.items[0].work, None);
        assert_eq!(plan.closed.older, None);
        let detail: NodeDetail =
            decode(include_str!("fixtures/agent-plan-node.json").as_bytes()).unwrap();
        assert_eq!(detail.node.level, Some(Level::Direction));
    }

    #[test]
    fn unknown_values_read_as_the_contract_says() {
        let node: Node = serde_json::from_str(
            r#"{"node_id":"n","state":"paused","shown_as":"sleeping","title":"T",
                "waits_on":[{"kind":"meeting","title":"M","state":"later"},
                            {"kind":"plan_node","author_id":"a","node_id":"b","level":"epic","title":"E"}]}"#,
        )
        .unwrap();
        assert_eq!(
            (node.state, node.shown_as),
            (NodeState::Queued, Shown::Unknown)
        );
        assert_eq!(node.waits_on[0].on, On::Unknown);
        assert_eq!(node.waits_on[0].state, DependencyState::Open);
        assert!(matches!(
            node.waits_on[1].on,
            On::PlanNode {
                level: Level::Unknown,
                agent_name: None,
                ..
            }
        ));
    }
}
