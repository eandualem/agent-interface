//! Plans in Reports & updates: the plans agents publish to Agent Backbone,
//! one per agent, read from `/api/agent-plans`. The section opens on every
//! agent's direction side by side and zooms into one agent's plan, a
//! direction and a work item (`plan_tree`). This view only reads them.

use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use agent_interface_roster::{
    profiles::{Connection, Identity},
    views::{
        agent_plans::{Fleet, Node, Plan},
        content,
    },
};
use gpui::{AnyElement, Context, Entity, Task, Window, div, prelude::*, px};

use super::{
    ViewPane,
    plan_tree::{self, Focus, Tree, Unfolded},
    plan_words, reports,
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// How often the shown plans are read again.
const REFRESH: Duration = Duration::from_secs(20);

/// The profile whose plans a pane reads.
#[derive(Clone)]
pub(super) struct Source(pub Connection);

/// Why the plans could not be read. Fixed text; no response body is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Error {
    /// Agent Backbone did not provide plans, as one without them.
    Unavailable,
    /// The profile's binding was refused.
    Refused,
    /// The profile could not be reached.
    Unreachable,
}

impl Error {
    fn of(error: content::Error) -> Self {
        use agent_interface_roster::profiles::Error as Profile;
        match error {
            content::Error::Connection(Profile::BindingRequired | Profile::BindingMismatch) => {
                Self::Refused
            }
            content::Error::Connection(_) | content::Error::Cancelled => Self::Unreachable,
            content::Error::Content(_) => Self::Unavailable,
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Unavailable => "Agent Backbone could not provide plans.",
            Self::Refused => "The original Agent Backbone profile binding was refused.",
            Self::Unreachable => "The original Agent Backbone profile is unavailable.",
        }
    }
}

struct Read {
    origin: Identity,
    /// Every agent's plan.
    fleet: Fleet,
    /// The plan in focus, read whole.
    plan: Option<Plan>,
    /// Whether reading the plan in focus whole failed.
    plan_failed: bool,
    /// The agents Agent Backbone runs, by name; empty when they could not
    /// be read.
    agents: Vec<String>,
}

impl Source {
    pub fn belongs_to(&self, agents: &crate::desktop::agent_status::LiveAgents) -> bool {
        agents.belongs_to(self.0.identity())
    }

    fn accepts(&self, read: &Read) -> bool {
        self.0.identity() == &read.origin
    }

    /// Read every agent's plan, and the plan in focus whole: `focus` names
    /// its author and the direction in focus, which, when finished, is read
    /// with its work, as a plan holds it without.
    fn read(&self, focus: Option<(&str, Option<&str>)>) -> Result<Read, Error> {
        let fleet = content::agent_plans(&self.0).map_err(Error::of)?;
        let mut plan_failed = false;
        let plan = focus.and_then(|(author, direction)| {
            let plan = content::agent_plan(&self.0, author, None);
            plan_failed = plan.is_err();
            let mut plan = plan.ok().flatten()?;
            let closed = direction.and_then(|direction| {
                plan.closed
                    .items
                    .iter()
                    .position(|node| node.node_id == direction)
            });
            if let Some(at) = closed
                && let Ok(Some(detail)) =
                    content::plan_node(&self.0, author, &plan.closed.items[at].node_id)
            {
                plan.closed.items[at] = detail.node;
            }
            Some(plan)
        });
        // Only to name the agents without a plan: a failure names none.
        let agents = content::members(&self.0)
            .map(|members| members.into_keys().collect())
            .unwrap_or_default();
        Ok(Read {
            origin: self.0.identity().clone(),
            fleet,
            plan,
            plan_failed,
            agents,
        })
    }
}

pub(super) struct Plans {
    source: Source,
    frame: Frame,
    /// Reads are numbered; a result older than one applied is dropped.
    asked: u64,
    applied: u64,
    /// A read is in flight; another waits for it rather than pile up.
    reading: bool,
    /// Whether this section is selected and its pane visible; it reads only then.
    shown: bool,
    /// The agent whose plan to open once the plans are first read, and the
    /// node in it.
    reveal: Option<(String, Option<String>)>,
    /// The node to focus once the plan holding it is read whole.
    pending: Option<String>,
    /// A read of older finished directions is under way.
    reading_older: bool,
    visible: Rc<Cell<bool>>,
    _poll: Task<()>,
}

/// What the section shows, copied for each frame it draws.
#[derive(Clone, Default)]
struct Frame {
    /// Whether a read has been applied.
    read: bool,
    /// Why the latest read failed, shown over the plans last read.
    error: Option<Error>,
    /// Every agent's plan, as last read.
    fleet: Arc<Fleet>,
    /// The plan in focus, read whole.
    plan: Option<Arc<Plan>>,
    /// The agents Agent Backbone runs, by name.
    agents: Arc<Vec<String>>,
    /// What is in focus; none for the fleet.
    focus: Option<Focus>,
    /// What the person unfolded.
    unfolded: Unfolded,
    /// Older pages of the plan in focus's finished directions, read on
    /// asking, and where the next page starts: by author.
    older: Option<(String, Vec<Node>, Option<String>)>,
}

impl Frame {
    /// The plans as the section draws them.
    fn tree(&self) -> Tree<'_> {
        Tree {
            fleet: &self.fleet,
            plan: self.plan.as_deref(),
            focus: self.focus.as_ref(),
            unfolded: &self.unfolded,
        }
    }

    /// Keep the focus to what the plans still hold.
    fn keep_focus(&mut self) {
        let Some(focus) = self.focus.take() else {
            return;
        };
        let kept = plan_tree::kept(focus.clone(), &self.fleet, self.plan.as_deref());
        if kept.as_ref().map(|kept| &kept.author) != Some(&focus.author) {
            self.unfolded = Unfolded::default();
        }
        self.focus = kept;
    }

    /// Keep in `plan` what was read of it beyond its first page: finished
    /// directions read with their work, and older pages of them.
    fn keep_read(&self, plan: &mut Plan) {
        if let Some(old) = self
            .plan
            .as_deref()
            .filter(|old| old.author_id == plan.author_id)
        {
            for node in &mut plan.closed.items {
                if node.work.is_none()
                    && let Some(read) = old
                        .closed
                        .items
                        .iter()
                        .find(|read| read.node_id == node.node_id && read.work.is_some())
                {
                    node.work = read.work.clone();
                }
            }
        }
        if let Some((_, older, next)) = self
            .older
            .as_ref()
            .filter(|(author, ..)| *author == plan.author_id)
        {
            for node in older {
                if !plan
                    .closed
                    .items
                    .iter()
                    .any(|kept| kept.node_id == node.node_id)
                {
                    plan.closed.items.push(node.clone());
                }
            }
            plan.closed.older = next.clone();
        }
    }

    /// The agents Agent Backbone runs that have published no plan.
    fn without_plan(&self) -> Vec<&str> {
        self.agents
            .iter()
            .map(String::as_str)
            .filter(|agent| !self.fleet.plans.iter().any(|plan| plan.name() == *agent))
            .collect()
    }

    /// Apply a read; whether it changed what is drawn.
    fn apply(&mut self, read: Read) -> bool {
        let author = self.focus.as_ref().map(|focus| focus.author.clone());
        // The plan read whole belongs to the focus it was read for. One
        // that failed keeps the plan last read.
        let plan = match read.plan {
            Some(plan) => Some(plan),
            None if read.plan_failed => self.plan.as_deref().cloned(),
            None => None,
        }
        .filter(|plan| author.as_ref() == Some(&plan.author_id))
        .map(|mut plan| {
            self.keep_read(&mut plan);
            plan
        });
        let changed = !self.read
            || *self.fleet != read.fleet
            || self.plan.as_deref() != plan.as_ref()
            || *self.agents != read.agents
            || self.error.is_some();
        self.read = true;
        self.error = None;
        self.fleet = Arc::new(read.fleet);
        self.plan = plan.map(Arc::new);
        self.agents = Arc::new(read.agents);
        self.keep_focus();
        changed
    }
}

impl Plans {
    pub fn new(source: Source, visible: Rc<Cell<bool>>, cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |plans, cx| plans.poll(cx)).is_err() {
                    return;
                }
                cx.background_executor().timer(REFRESH).await;
            }
        });
        Self {
            source,
            frame: Frame::default(),
            asked: 0,
            applied: 0,
            reading: false,
            shown: true,
            reveal: None,
            pending: None,
            reading_older: false,
            visible,
            _poll: poll,
        }
    }

    /// Whether the section is selected; leaving it pauses the reads.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        let returning = shown && !self.shown;
        self.shown = shown;
        if !shown {
            // A plan a link asked for opens only while Plans is shown.
            self.reveal = None;
        }
        if returning {
            self.refresh(cx);
        }
    }

    /// Focus an agent's plan, a direction or a work item, or go back to the
    /// fleet. Another agent's plan, or a finished direction, is read whole.
    pub(super) fn focus(&mut self, focus: Option<Focus>, cx: &mut Context<Self>) {
        self.reveal = None;
        self.pending = None;
        let author = |focus: &Option<Focus>| focus.as_ref().map(|focus| focus.author.clone());
        let other = author(&focus) != author(&self.frame.focus);
        if focus.as_ref().map(|focus| &focus.work) != self.frame.focus.as_ref().map(|f| &f.work) {
            self.frame.unfolded.step = None;
            self.frame.unfolded.references = false;
        }
        if other {
            self.frame.plan = None;
            self.frame.older = None;
            self.frame.unfolded = Unfolded::default();
        }
        let unread = focus.as_ref().is_some_and(|focus| {
            focus.direction.as_ref().is_some_and(|id| {
                self.frame.plan.as_deref().is_some_and(|plan| {
                    plan.closed
                        .items
                        .iter()
                        .any(|node| &node.node_id == id && node.work.is_none())
                })
            })
        });
        self.frame.focus = focus;
        if (other || unread) && self.frame.focus.is_some() {
            // Another read may be under way for the earlier focus; this one
            // is numbered after it, so it is the one kept.
            self.reading = false;
            self.refresh(cx);
        }
        cx.notify();
    }

    /// Focus the node `node` names in `author`'s plan: its direction, its
    /// work item, or a step opened under its work item. One the fleet does
    /// not hold, as a step, is found once the plan is read whole.
    pub(super) fn go_to(&mut self, author: String, node: String, cx: &mut Context<Self>) {
        let plan = self
            .frame
            .plan
            .as_deref()
            .filter(|plan| plan.author_id == author)
            .or_else(|| {
                self.frame
                    .fleet
                    .plans
                    .iter()
                    .find(|plan| plan.author_id == author)
            });
        match plan.and_then(|plan| place_of(plan, &node)) {
            Some((focus, step)) => {
                self.focus(Some(focus), cx);
                self.frame.unfolded.step = step;
            }
            None => {
                // Not in this agent's plan read whole: not in its plan at all.
                let whole = self
                    .frame
                    .plan
                    .as_deref()
                    .is_some_and(|plan| plan.author_id == author);
                self.focus(
                    Some(Focus {
                        author,
                        ..Focus::default()
                    }),
                    cx,
                );
                if !whole {
                    self.pending = Some(node);
                    self.reading = false;
                    self.refresh(cx);
                }
            }
        }
    }

    /// Read the next page of the focused agent's finished directions.
    pub(super) fn read_older(&mut self, cx: &mut Context<Self>) {
        let Some(plan) = self.frame.plan.clone() else {
            return;
        };
        let Some(before) = plan.closed.older.clone() else {
            return;
        };
        if self.reading_older {
            return;
        }
        self.reading_older = true;
        let connection = self.source.0.clone();
        let author = plan.author_id.clone();
        let read = cx.background_executor().spawn({
            let author = author.clone();
            async move { content::agent_plan(&connection, &author, Some(&before)) }
        });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |plans, cx| {
                plans.reading_older = false;
                let Ok(Some(page)) = read else {
                    return;
                };
                let frame = &mut plans.frame;
                let Some(plan) = frame
                    .plan
                    .as_deref()
                    .filter(|plan| plan.author_id == author)
                else {
                    return;
                };
                let mut older = match frame.older.take() {
                    Some((kept, older, _)) if kept == author => older,
                    _ => Vec::new(),
                };
                older.extend(page.closed.items);
                frame.older = Some((author, older, page.closed.older));
                let mut plan = plan.clone();
                frame.keep_read(&mut plan);
                frame.plan = Some(Arc::new(plan));
                cx.notify();
            });
        })
        .detach();
    }

    /// Change what the person has unfolded.
    pub(super) fn unfold(&mut self, change: &dyn Fn(&mut Unfolded), cx: &mut Context<Self>) {
        change(&mut self.frame.unfolded);
        cx.notify();
    }

    /// Focus `author`'s plan with its finished directions shown.
    pub(super) fn look_back(&mut self, author: String, cx: &mut Context<Self>) {
        self.focus(
            Some(Focus {
                author,
                ..Focus::default()
            }),
            cx,
        );
        self.frame.unfolded.earlier = true;
    }

    /// One level out: from a work item to its direction, from a direction
    /// to its plan, from a plan to the fleet. Whether there was a level.
    fn out(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(focus) = self.frame.focus.clone() else {
            return false;
        };
        let out = match focus.work {
            Some(_) => Some(Focus {
                work: None,
                ..focus
            }),
            None if focus.direction.is_some() => Some(Focus {
                author: focus.author,
                ..Focus::default()
            }),
            None => None,
        };
        self.focus(out, cx);
        true
    }

    fn poll(&mut self, cx: &mut Context<Self>) {
        if self.shown && self.visible.get() {
            self.refresh(cx);
        }
    }

    fn receive(&mut self, number: u64, read: Result<Read, Error>, cx: &mut Context<Self>) {
        if number == self.asked {
            self.reading = false;
        }
        if number <= self.applied {
            return;
        }
        self.applied = number;
        // An unchanged read must not redraw the window.
        let changed = match read {
            Ok(read) if self.source.accepts(&read) => {
                let changed = self.frame.apply(read);
                if let Some((author, node)) = self.reveal.take() {
                    match node {
                        Some(node) => self.go_to(author, node, cx),
                        None => self.open(author, cx),
                    }
                }
                // A node the fleet did not hold, in the plan now read whole.
                if self.frame.plan.is_some()
                    && let Some(node) = self.pending.take()
                    && let Some(author) = self.frame.focus.as_ref().map(|f| f.author.clone())
                {
                    self.go_to(author, node, cx);
                    self.pending = None;
                }
                changed
            }
            Ok(_) => self.fail(Error::Refused),
            Err(error) => {
                // A failed read opens no plan later.
                self.reveal = None;
                self.fail(error)
            }
        };
        // A read landing while the plans are not shown is kept; showing
        // them draws it.
        if changed && self.shown && self.visible.get() {
            cx.notify();
        }
    }

    /// Note why the latest read failed; whether that changed what is shown.
    fn fail(&mut self, error: Error) -> bool {
        let changed = self.frame.error != Some(error);
        self.frame.error = Some(error);
        changed
    }

    /// Read the plans now, as well as on the regular refresh.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            return;
        }
        self.reading = true;
        self.asked += 1;
        let number = self.asked;
        let source = self.source.clone();
        let focus = self
            .frame
            .focus
            .as_ref()
            .map(|focus| (focus.author.clone(), focus.direction.clone()));
        let read = cx.background_executor().spawn(async move {
            source.read(
                focus
                    .as_ref()
                    .map(|(author, direction)| (author.as_str(), direction.as_deref())),
            )
        });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |plans, cx| plans.receive(number, read, cx));
        })
        .detach();
    }

    /// Open the plan of the agent `author` names, by its ID, at `node` when
    /// given, now or once the plans are read. One without a plan leaves the
    /// fleet shown.
    pub fn reveal(&mut self, author: String, node: Option<String>, cx: &mut Context<Self>) {
        if !self.frame.read {
            self.reveal = Some((author, node));
        } else if let Some(node) = node {
            self.go_to(author, node, cx);
        } else {
            self.open(author, cx);
        }
        cx.notify();
    }

    /// Focus `author`'s plan when the fleet has one.
    fn open(&mut self, author: String, cx: &mut Context<Self>) {
        if self
            .frame
            .fleet
            .plans
            .iter()
            .any(|plan| plan.author_id == author)
        {
            self.focus(
                Some(Focus {
                    author,
                    ..Focus::default()
                }),
                cx,
            );
        }
    }
}

/// Where `node` is in `plan`, as a focus, and the step to open when it is
/// one.
fn place_of(plan: &Plan, node: &str) -> Option<(Focus, Option<String>)> {
    let (found, place) = plan_words::find(plan, node)?;
    let step = (found.node_id != place.direction && Some(&found.node_id) != place.work.as_ref())
        .then(|| found.node_id.clone());
    Some((Focus::of(place), step))
}

/// The section's keys: Escape goes out one level.
pub(super) fn key(
    plans: &Entity<Plans>,
    key: &gpui::Keystroke,
    cx: &mut Context<ViewPane>,
) -> bool {
    key.key == "escape" && !key.modifiers.modified() && plans.update(cx, |plans, cx| plans.out(cx))
}

pub(super) fn body(
    pane: &ViewPane,
    plans: &Entity<Plans>,
    _window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let frame = plans.read(cx).frame.clone();
    let (t, c) = (tokens(), colors());
    let tree = frame.tree();
    let focused = tree.focus.and_then(|focus| {
        let plan = tree
            .plan
            .filter(|plan| plan.author_id == focus.author)
            .or_else(|| {
                tree.fleet
                    .plans
                    .iter()
                    .find(|plan| plan.author_id == focus.author)
            })?;
        Some((focus, plan))
    });
    let content = match (frame.read, frame.error, focused) {
        (false, None, _) => ui::empty_state(
            ui::empty_tile("activity", c.selected, c.muted),
            "Reading plans…",
            "",
        )
        .into_any_element(),
        (false, Some(error), _) => ui::empty_state(
            ui::empty_tile("unplug", c.selected, c.muted),
            "No plans",
            error.message(),
        )
        .into_any_element(),
        (true, _, None) if frame.fleet.plans.is_empty() => ui::empty_state(
            ui::empty_tile("activity", c.selected, c.muted),
            "No agent has published a plan yet",
            "An agent's plan shows here once it publishes one: its directions, the work in \
             each and its steps, in the order it means to take them.",
        )
        .into_any_element(),
        (true, _, focused) => {
            let mut column = div()
                .w_full()
                .max_w(px(t.size.list_width))
                .flex()
                .flex_col()
                .gap(px(t.space.s14));
            column = match focused {
                Some((focus, plan)) => column.child(plan_tree::agent(&tree, plan, focus, cx)),
                None => column
                    .child(plan_tree::fleet(&tree, cx))
                    .children(plan_tree::without_plan(&frame.without_plan())),
            };
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    // Each place in the plans scrolls from its top.
                    div()
                        .id(gpui::SharedString::from(match &frame.focus {
                            Some(focus) => format!(
                                "plans-tree-{}-{}-{}",
                                focus.author,
                                focus.direction.as_deref().unwrap_or_default(),
                                focus.work.as_deref().unwrap_or_default()
                            ),
                            None => "plans-tree".into(),
                        }))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(t.space.s24))
                        .pt(px(t.space.s14))
                        .pb(px(t.space.s24))
                        .flex()
                        .justify_center()
                        .items_start()
                        .child(column),
                )
                .child(plan_tree::legend())
                .into_any_element()
        }
    };
    // A failed refresh says so above the plans last read.
    let stale = frame.read.then_some(frame.error).flatten().map(|error| {
        ui::notice(
            "unplug",
            format!("{} These are the plans last read.", error.message()),
            None,
        )
    });
    let content = div()
        .flex()
        .flex_col()
        .size_full()
        .children(stale)
        .child(div().flex_1().min_h_0().flex().flex_col().child(content));
    reports::plain_frame(pane, Some(plan_tree::toolbar(&tree, cx)), content, cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture<T: serde::de::DeserializeOwned>(name: &str) -> T {
        let path = format!(
            "{}/../roster/src/views/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn read(fleet: &Fleet, plan: Option<&Plan>, agents: &[&str]) -> Read {
        let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
        Read {
            origin: connection.identity().clone(),
            fleet: fleet.clone(),
            plan: plan.cloned(),
            plan_failed: false,
            agents: agents.iter().map(|agent| agent.to_string()).collect(),
        }
    }

    #[test]
    fn a_read_keeps_the_plan_read_for_its_focus_and_names_agents_without_one() {
        let fleet: Fleet = fixture("agent-plans.json");
        let plan: Plan = fixture("agent-plan.json");
        let mut frame = Frame::default();
        assert!(frame.apply(read(&fleet, Some(&plan), &["builder", "tester"])));
        // Read for no focus: not kept.
        assert!(frame.plan.is_none());
        assert_eq!(frame.without_plan(), ["tester"]);
        // The same read again changes nothing drawn.
        assert!(!frame.apply(read(&fleet, None, &["builder", "tester"])));
        frame.focus = Some(Focus {
            author: plan.author_id.clone(),
            direction: Some("gone".into()),
            work: None,
        });
        assert!(frame.apply(read(&fleet, Some(&plan), &[])));
        assert!(frame.plan.is_some());
        // A direction the plan no longer holds goes out to the plan.
        assert_eq!(frame.focus.as_ref().unwrap().direction, None);
        // An agent gone from the fleet goes back to the fleet.
        let rest = Fleet {
            plans: fleet.plans[1..].to_vec(),
        };
        frame.apply(read(&rest, Some(&plan), &[]));
        assert!(frame.focus.is_none());
    }

    #[test]
    fn errors_say_what_failed_in_fixed_words() {
        use agent_interface_roster::profiles::Error as Profile;
        assert_eq!(
            Error::of(content::Error::Connection(Profile::BindingMismatch)),
            Error::Refused
        );
        assert_eq!(
            Error::of(content::Error::Connection(Profile::Unavailable)),
            Error::Unreachable
        );
        assert_eq!(Error::of(content::Error::Content("x")), Error::Unavailable);
    }
}
