//! Each agent's current plan in Reports & updates: one card per agent with
//! its steps on a track and what they wait on, and an opened plan drawn as
//! a graph with the selected step's detail under it. Plans are the agents'
//! declared intent; whether an agent is working comes from its reported
//! state, not the plan. This view only reads them.

use std::{cell::Cell, collections::BTreeMap, rc::Rc, sync::Arc, time::Duration};

use agent_interface_roster::{
    conversations,
    plans::{self, Entry, Error, Item, PlansPage},
    profiles::{Connection, Identity},
    views::{
        Member,
        agent_plans::{Fleet, Plan},
    },
};
use gpui::{AnyElement, Context, Entity, SharedString, Task, Window, div, prelude::*, px};

use super::{
    ViewPane, markdown,
    plan_tree::{self, Focus, Tree, Unfolded},
    reports, selection,
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// How often an open list rereads the plans.
const REFRESH: Duration = Duration::from_secs(20);

/// The profile whose plans a pane reads.
#[derive(Clone)]
pub(super) struct Source(pub Connection);

struct Read {
    origin: Identity,
    page: PlansPage,
    members: BTreeMap<String, Member>,
    /// Every agent's plan, empty from a service without them.
    fleet: Fleet,
    /// The plan in focus, read whole.
    plan: Option<Plan>,
}

impl Source {
    pub fn belongs_to(&self, agents: &crate::desktop::agent_status::LiveAgents) -> bool {
        agents.belongs_to(self.0.identity())
    }

    fn accepts(&self, read: &Read) -> bool {
        self.0.identity() == &read.origin
    }

    /// Read the current plans and agent plans, and the agent plan in focus
    /// whole: `focus` names its author and the direction in focus, which,
    /// when finished, is read with its work, as a plan holds it without.
    fn read(&self, focus: Option<(&str, Option<&str>)>) -> Result<Read, Error> {
        let page = plans::Client::new(self.0.clone()).list_all()?;
        let members = agent_interface_roster::views::content::members(&self.0).map_err(
            |error| match error {
                agent_interface_roster::views::content::Error::Connection(error) => {
                    Error::Connection(error)
                }
                _ => Error::Unreadable,
            },
        )?;
        // Agent plans are optional: a service without them, or a failed
        // read of them, leaves the current plans as they are.
        let fleet =
            agent_interface_roster::views::content::agent_plans(&self.0).unwrap_or_default();
        let plan = focus.and_then(|(author, direction)| {
            let mut plan =
                agent_interface_roster::views::content::agent_plan(&self.0, author, None)
                    .ok()
                    .flatten()?;
            let closed = direction.and_then(|direction| {
                plan.closed
                    .items
                    .iter()
                    .position(|node| node.node_id == direction)
            });
            if let Some(at) = closed
                && let Ok(Some(detail)) = agent_interface_roster::views::content::plan_node(
                    &self.0,
                    author,
                    &plan.closed.items[at].node_id,
                )
            {
                plan.closed.items[at] = detail.node;
            }
            Some(plan)
        });
        Ok(Read {
            origin: self.0.identity().clone(),
            page,
            members,
            fleet,
            plan,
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
    /// The plan to open once the plans are first read.
    reveal: Option<String>,
    visible: Rc<Cell<bool>>,
    _poll: Task<()>,
}

/// What the section shows, copied for each frame it draws.
#[derive(Clone)]
struct Frame {
    agents: crate::desktop::agent_status::LiveAgents,
    /// The plans last read, kept when a later read fails.
    page: Option<Arc<PlansPage>>,
    /// Precomputed publication timestamp for each entry in `page`, avoiding
    /// repeated RFC 3339 parsing on every render.
    published: Arc<[f64]>,
    /// When Backbone made `page`, or else when it was read, in seconds
    /// since the Unix epoch: what its ages count back from.
    read: f64,
    connection: Connection,
    /// Drafts and unresolved deliveries keep their observed plans accessible.
    held: bool,
    /// Each agent's runtime metadata from the plan read; live state is shared.
    members: Arc<BTreeMap<String, Member>>,
    /// Why the latest read failed, shown beside the plans last read.
    error: Option<Error>,
    /// The card the keyboard is on, by author.
    selected: Option<String>,
    /// The opened plan, by author, and the step selected in it.
    open: Option<String>,
    step: Option<String>,
    /// The step whose detail shows under its card, by author and step.
    card_step: Option<(String, String)>,
    /// Every agent's plan, as the fleet reads them.
    fleet: Arc<Fleet>,
    /// The plan in focus, read whole.
    plan: Option<Arc<Plan>>,
    /// What is in focus; none for the fleet.
    focus: Option<Focus>,
    /// What the person unfolded.
    unfolded: Unfolded,
}

impl Plans {
    pub fn new(
        source: Source,
        visible: Rc<Cell<bool>>,
        agents: crate::desktop::agent_status::LiveAgents,
        cx: &mut Context<Self>,
    ) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |plans, cx| plans.poll(cx)).is_err() {
                    return;
                }
                cx.background_executor().timer(REFRESH).await;
            }
        });
        let frame = Frame::new(agents, source.0.clone());
        Self {
            source,
            frame,
            asked: 0,
            applied: 0,
            reading: false,
            shown: true,
            reveal: None,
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

    /// Whether a plan is open rather than the list.
    pub fn is_open(&self) -> bool {
        // As the section draws it: a plan that has since gone shows the list.
        self.frame.opened().is_some() || (self.frame.drawn() && self.frame.focus.is_some())
    }

    /// Focus an agent's plan, a direction or a work item, or go back to the
    /// fleet. Another agent's plan is read whole.
    pub(super) fn focus(&mut self, focus: Option<Focus>, cx: &mut Context<Self>) {
        self.reveal = None;
        let author = |focus: &Option<Focus>| focus.as_ref().map(|focus| focus.author.clone());
        let other = author(&focus) != author(&self.frame.focus);
        if focus.as_ref().map(|focus| &focus.work) != self.frame.focus.as_ref().map(|f| &f.work) {
            self.frame.unfolded.step = None;
            self.frame.unfolded.references = false;
        }
        if other {
            self.frame.plan = None;
            self.frame.unfolded = Unfolded::default();
        }
        // A finished direction is read with its work when it comes into focus.
        let unread = focus.as_ref().is_some_and(|focus| {
            let plan = self.frame.plan.as_deref();
            focus.direction.as_ref().is_some_and(|id| {
                plan.is_some_and(|plan| {
                    plan.closed
                        .items
                        .iter()
                        .any(|node| &node.node_id == id && node.work.is_none())
                })
            })
        });
        self.frame.focus = focus;
        if (other || unread) && self.frame.focus.is_some() {
            // Another read may be under way for the earlier focus.
            self.reading = false;
            self.refresh(cx);
        }
        cx.notify();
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

    pub fn conversation(&self) -> Option<ConversationTarget> {
        self.frame.conversation()
    }

    pub fn hold_refresh(&mut self, held: bool, cx: &mut Context<Self>) {
        if self.frame.held != held {
            self.frame.held = held;
            if !held && self.shown && self.visible.get() {
                self.refresh(cx);
            }
            cx.notify();
        }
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
        if number <= self.applied || self.frame.held {
            return;
        }
        self.applied = number;
        // An unchanged read must not redraw the window.
        let changed = match read {
            Ok(mut read) if self.source.accepts(&read) => {
                // Ages were measured when Backbone made the page, by its clock.
                let made = rfc3339(&read.page.generated_at)
                    .unwrap_or(agent_interface_roster::views::now() as f64);
                settle(&mut read);
                let changed = !self
                    .frame
                    .page
                    .as_deref()
                    .is_some_and(|existing| drawn_page_eq(existing, &read.page))
                    || !runtimes_alike(&self.frame.members, &read.members)
                    || *self.frame.fleet != read.fleet
                    || self.frame.plan.as_deref() != read.plan.as_ref()
                    || self.frame.error.is_some();
                self.frame.fleet = Arc::new(read.fleet);
                // The plan read whole belongs to the focus it was read for.
                self.frame.plan = read
                    .plan
                    .filter(|plan| {
                        self.frame
                            .focus
                            .as_ref()
                            .is_some_and(|focus| focus.author == plan.author_id)
                    })
                    .map(Arc::new);
                self.frame.keep_focus();
                let published = precompute_published(&read.page, made);
                self.frame.page = Some(Arc::new(read.page));
                self.frame.published = published;
                self.frame.read = made;
                self.frame.members = Arc::new(read.members);
                self.frame.error = None;
                if let Some(author) = self.reveal.take()
                    && !self.frame.open(author.clone())
                {
                    self.frame.selected = Some(author);
                }
                changed
            }
            Ok(_) => self.fail(Error::Connection(
                agent_interface_roster::profiles::Error::BindingMismatch,
            )),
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
        if self.reading || self.frame.held {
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

    /// Open `author`'s plan, now or once the plans are read; an agent
    /// without one is selected on the list.
    pub fn reveal(&mut self, author: String, cx: &mut Context<Self>) {
        // Opened at once when its plan was read; otherwise by the read the
        // section just asked for, unless the person moves first.
        if self.frame.open(author.clone()) {
            self.reveal = None;
        } else {
            self.frame.open = None;
            self.frame.step = None;
            self.frame.selected = Some(author.clone());
            self.reveal = Some(author);
        }
        cx.notify();
    }

    /// Open `author`'s plan; an agent without one stays on the list.
    fn open(&mut self, author: String, cx: &mut Context<Self>) {
        self.reveal = None;
        if self.frame.open(author) {
            cx.notify();
        }
    }

    /// Show `step`'s detail under `author`'s card, or hide it when shown.
    fn choose_card_step(&mut self, author: String, step: String, cx: &mut Context<Self>) {
        self.reveal = None;
        let frame = &mut self.frame;
        let chosen = (author.clone(), step);
        frame.card_step = (frame.card_step.as_ref() != Some(&chosen)).then_some(chosen);
        frame.selected = Some(author);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.reveal = None;
        self.frame.open = None;
        self.frame.step = None;
        cx.notify();
    }

    /// Move the keyboard `by` cards on the list as `agent` filters it.
    fn move_card(&mut self, by: isize, agent: Option<&str>, cx: &mut Context<Self>) {
        self.reveal = None;
        let frame = &mut self.frame;
        let authors: Vec<String> = frame
            .entries(agent)
            .iter()
            .map(|entry| entry.author_id.clone())
            .collect();
        if authors.is_empty() {
            return;
        }
        let at = frame
            .selected
            .as_ref()
            .and_then(|selected| authors.iter().position(|author| author == selected));
        let next = match at {
            Some(at) => (at as isize + by).clamp(0, authors.len() as isize - 1) as usize,
            None => 0,
        };
        frame.selected = Some(authors[next].clone());
        cx.notify();
    }

    /// Move the selection `by` steps in the opened plan.
    fn move_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let frame = &mut self.frame;
        let Some(items) = frame
            .opened()
            .and_then(|entry| entry.record.as_ref())
            .map(|record| &record.plan.items)
        else {
            return;
        };
        if items.is_empty() {
            return;
        }
        let at = frame
            .step
            .as_ref()
            .and_then(|step| items.iter().position(|item| &item.item_id == step));
        let next = match at {
            Some(at) => (at as isize + by).clamp(0, items.len() as isize - 1) as usize,
            None => 0,
        };
        let next = items[next].item_id.clone();
        frame.step = Some(next);
        cx.notify();
    }
}

/// Immutable context for a draft and every retry of a sent message.
pub(super) struct ConversationTarget {
    pub connection: Connection,
    pub author: String,
    pub agent: String,
    pub anchor: conversations::Anchor,
}

impl ConversationTarget {
    pub fn bound_client(&self) -> Result<conversations::Client, conversations::Error> {
        conversations::Client::new(
            self.connection.clone(),
            self.connection.identity(),
            conversations::Kind::Plan,
            self.author.clone(),
        )
    }

    pub fn key(&self) -> String {
        format!(
            "plan\n{}\n{}\n{}\n{}",
            super::seen::origin_key(self.connection.identity()),
            self.author,
            self.anchor.revision_id.as_deref().unwrap_or_default(),
            self.anchor.item_id.as_deref().unwrap_or_default()
        )
    }
}

impl Frame {
    fn new(agents: crate::desktop::agent_status::LiveAgents, connection: Connection) -> Self {
        Self {
            agents,
            page: None,
            published: Arc::from([]),
            read: 0.0,
            connection,
            held: false,
            members: Arc::new(BTreeMap::new()),
            error: None,
            selected: None,
            open: None,
            step: None,
            card_step: None,
            fleet: Arc::default(),
            plan: None,
            focus: None,
            unfolded: Unfolded::default(),
        }
    }

    /// Agent plans as the section draws them.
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

    /// Whether agent plans are drawn: some agent has one.
    fn drawn(&self) -> bool {
        !self.fleet.plans.is_empty()
    }

    fn open(&mut self, author: String) -> bool {
        let Some(entry) = self
            .page
            .as_ref()
            .and_then(|page| page.items.iter().find(|entry| entry.author_id == author))
        else {
            return false;
        };
        let Some(record) = &entry.record else {
            return false;
        };
        // A remembered card choice can disappear when its plan refreshes.
        let chosen = self
            .card_step
            .take()
            .filter(|(card, step)| {
                *card == author && record.plan.items.iter().any(|item| &item.item_id == step)
            })
            .map(|(_, step)| step);
        let step = chosen.or_else(|| At::of(&record.plan, self.state(&entry.agent_name)).step);
        self.selected = Some(author.clone());
        self.open = Some(author);
        self.step = step;
        true
    }

    fn conversation(&self) -> Option<ConversationTarget> {
        let entry = self.opened()?;
        let record = entry.record.as_ref()?;
        let item = self
            .step
            .as_ref()
            .and_then(|id| record.plan.items.iter().find(|item| &item.item_id == id));
        Some(ConversationTarget {
            connection: self.connection.clone(),
            author: entry.author_id.clone(),
            agent: entry.agent_name.clone(),
            anchor: conversations::Anchor {
                revision_id: Some(record.revision_id.clone()),
                item_id: item.map(|item| item.item_id.clone()),
                label: Some(
                    item.map_or_else(|| record.plan.title.clone(), |item| item.text.clone()),
                ),
                ..Default::default()
            },
        })
    }

    /// The agents in list order, only `agent` when one is chosen: waiting on
    /// someone first, then the most recently updated, then those without a
    /// plan.
    fn entries(&self, agent: Option<&str>) -> Vec<&Entry> {
        let Some(page) = self.page.as_ref() else {
            return Vec::new();
        };
        let mut keyed: Vec<(&Entry, (u8, f64))> = page
            .items
            .iter()
            .enumerate()
            .filter(|(_, entry)| agent.is_none_or(|agent| agent == entry.agent_name))
            .map(|(index, entry)| {
                let key = match &entry.record {
                    Some(record) => {
                        let waiting =
                            record.plan.blocked() || self.state(&entry.agent_name).needs_you();
                        let at = self
                            .published
                            .get(index)
                            .copied()
                            .unwrap_or_else(|| published(record, self.read));
                        (u8::from(!waiting), at)
                    }
                    None => (2, f64::NEG_INFINITY),
                };
                (entry, key)
            })
            .collect();
        // Waiting first, then newest first, to the fraction of a second.
        keyed.sort_by(|(_, a), (_, b)| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1)));
        keyed.into_iter().map(|(entry, _)| entry).collect()
    }

    /// `agent`'s reported state; one the roster does not list is unknown.
    fn state(&self, agent: &str) -> ui::AgentState {
        self.agents.get(agent).state
    }

    fn opened(&self) -> Option<&Entry> {
        let open = self.open.as_deref()?;
        self.page
            .as_ref()?
            .items
            .iter()
            .find(|entry| entry.author_id == open && entry.record.is_some())
    }
}

/// Keys the section understands: ↑↓ and ↵ on the list; ←→ and esc in an
/// opened plan.
pub(super) fn key(
    plans: &Entity<Plans>,
    agent: Option<&str>,
    key: &gpui::Keystroke,
    cx: &mut Context<ViewPane>,
) -> bool {
    plans.update(cx, |plans, cx| {
        if plans.frame.drawn() && plans.frame.opened().is_none() {
            return key.key == "escape" && plans.out(cx);
        }
        if plans.is_open() {
            match key.key.as_str() {
                "escape" => plans.close(cx),
                "left" | "up" => plans.move_step(-1, cx),
                "right" | "down" => plans.move_step(1, cx),
                _ => return false,
            }
            return true;
        }
        match key.key.as_str() {
            "up" => plans.move_card(-1, agent, cx),
            "down" => plans.move_card(1, agent, cx),
            "enter" => {
                // Only a card the filter shows.
                let shown = plans.frame.selected.clone().filter(|selected| {
                    plans
                        .frame
                        .entries(agent)
                        .iter()
                        .any(|entry| &entry.author_id == selected)
                });
                match shown {
                    Some(author) => plans.open(author, cx),
                    None => return false,
                }
            }
            _ => return false,
        }
        true
    })
}

/// Where an agent is in its plan: the step it works on while its reported
/// state says it is working, else the step it stopped at, the first waiting
/// one before any other. An agent whose state is unknown is not working.
struct At {
    step: Option<String>,
    working: bool,
}

impl At {
    fn of(plan: &plans::Plan, state: ui::AgentState) -> Self {
        let working = state.working();
        let step = if working {
            plan.current()
        } else {
            plan.items
                .iter()
                .find(|item| item.blocked())
                .or_else(|| plan.current())
        };
        Self {
            step: step.map(|item| item.item_id.clone()),
            working,
        }
    }

    fn is(&self, item: &Item) -> bool {
        self.step.as_deref() == Some(item.item_id.as_str())
    }

    /// Where the agent stopped, while it is not working.
    fn stopped_at(&self, item: &Item) -> bool {
        !self.working && self.is(item)
    }
}

/// A step's place in its plan, as [`ui::plan_step`] and [`ui::plan_node`]
/// show it: only a working agent's step turns.
fn step(item: &Item, at: &At) -> ui::Step {
    if item.done() {
        ui::Step::Done
    } else if item.blocked() {
        ui::Step::Waits
    } else if at.is(item) && at.working {
        ui::Step::Now
    } else if at.is(item) {
        ui::Step::Stopped
    } else {
        ui::Step::Ahead
    }
}

fn runtime(plans: &Frame, agent: &str) -> Option<gpui::Div> {
    plans
        .members
        .get(agent)
        .filter(|member| !member.runtime.is_empty())
        .map(|member| ui::badge(member.runtime.clone()))
}

/// The first non-empty line of an agent's words, such as who or what a
/// step waits on.
fn first_line(text: &str) -> Option<SharedString> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| super::line(line).into())
}

/// A reference's target as a reader recognises it: an identifier by its
/// first characters, anything else as written.
fn short(target: &str) -> String {
    let id = target.len() > 12 && target.bytes().all(|b| b.is_ascii_hexdigit());
    if id {
        format!("{}…", &target[..8])
    } else {
        super::line(target)
    }
}

/// Whether two plan reads give the same members' runtime badges, all the
/// section draws of them.
fn runtimes_alike(old: &BTreeMap<String, Member>, new: &BTreeMap<String, Member>) -> bool {
    old.len() == new.len()
        && old
            .iter()
            .zip(new)
            .all(|((a, old), (b, new))| a == b && old.runtime == new.runtime)
}

/// A read as it arrives, keeping only what the section draws, so a later
/// read of unchanged plans compares equal: not when the page was made, and
/// a plan's publication time rather than its growing age.
fn settle(read: &mut Read) {
    read.page.generated_at.clear();
    for record in read
        .page
        .items
        .iter_mut()
        .filter_map(|entry| entry.record.as_mut())
    {
        // With its own time, the age is not needed; without, it is kept
        // whole for the order, and compared only as its label shows it.
        if published_at(record).is_some() {
            record.age_seconds = 0;
        }
    }
}

/// Age rounded down to the unit its label shows, so reads that display the
/// same age compare equal without cloning the page.
fn drawn_age(age: u64) -> u64 {
    let unit = match age {
        0..60 => 1,
        60..3_600 => 60,
        3_600..86_400 => 3_600,
        _ => 86_400,
    };
    age - age % unit
}

/// Zero-clone equality over the drawn fields of a [`plans::Record`].
/// Destructures every field so any schema addition is a compile-time error
/// until explicitly handled here.
fn drawn_record_eq(a: &plans::Record, b: &plans::Record) -> bool {
    let plans::Record {
        plan_id: a_plan_id,
        revision_id: a_revision_id,
        updated_at: a_updated_at,
        age_seconds: a_age_seconds,
        stale: a_stale,
        plan: a_plan,
    } = a;
    let plans::Record {
        plan_id: b_plan_id,
        revision_id: b_revision_id,
        updated_at: b_updated_at,
        age_seconds: b_age_seconds,
        stale: b_stale,
        plan: b_plan,
    } = b;
    a_plan_id == b_plan_id
        && a_revision_id == b_revision_id
        && a_updated_at == b_updated_at
        && drawn_age(*a_age_seconds) == drawn_age(*b_age_seconds)
        && a_stale == b_stale
        && a_plan == b_plan
}

fn drawn_entry_eq(a: &Entry, b: &Entry) -> bool {
    let Entry {
        author_id: a_author,
        agent_name: a_agent,
        record: a_record,
    } = a;
    let Entry {
        author_id: b_author,
        agent_name: b_agent,
        record: b_record,
    } = b;
    a_author == b_author
        && a_agent == b_agent
        && match (a_record, b_record) {
            (Some(a), Some(b)) => drawn_record_eq(a, b),
            (None, None) => true,
            _ => false,
        }
}

/// Whether two settled pages draw identically, without cloning either page.
fn drawn_page_eq(a: &PlansPage, b: &PlansPage) -> bool {
    let PlansPage {
        items: a_items,
        next_after_author_id: a_next,
        generated_at: a_generated_at,
    } = a;
    let PlansPage {
        items: b_items,
        next_after_author_id: b_next,
        generated_at: b_generated_at,
    } = b;
    a_next == b_next
        && a_generated_at == b_generated_at
        && a_items.len() == b_items.len()
        && a_items
            .iter()
            .zip(b_items)
            .all(|(a, b)| drawn_entry_eq(a, b))
}

/// Precompute each entry's publication timestamp once on page arrival.
fn precompute_published(page: &PlansPage, read: f64) -> Arc<[f64]> {
    page.items
        .iter()
        .map(|entry| {
            entry
                .record
                .as_ref()
                .map_or(f64::NEG_INFINITY, |record| published(record, read))
        })
        .collect::<Vec<_>>()
        .into()
}

/// A page as the section draws it: an age kept for want of a time only to
/// the unit its label shows, so reads that show the same compare the same.
#[cfg(test)]
fn drawn_page(page: &PlansPage) -> PlansPage {
    let mut page = page.clone();
    for record in page
        .items
        .iter_mut()
        .filter_map(|entry| entry.record.as_mut())
    {
        record.age_seconds = drawn_age(record.age_seconds);
    }
    page
}

/// When a plan was published, from its RFC 3339 time with any offset.
fn published_at(record: &plans::Record) -> Option<f64> {
    rfc3339(&record.updated_at)
}

/// Seconds since the Unix epoch of an RFC 3339 time with any offset.
fn rfc3339(text: &str) -> Option<f64> {
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.timestamp_millis() as f64 / 1000.0)
}

/// When a plan was published: its own time, or else as long before the
/// page was `read` as Backbone said then, so the order stays put.
fn published(record: &plans::Record, read: f64) -> f64 {
    published_at(record).unwrap_or(read - record.age_seconds as f64)
}

/// A time that grows with the clock, or else the age Backbone gave with
/// the read, which changes only with the next read.
fn updated(record: &plans::Record) -> String {
    let age = match published_at(record) {
        Some(at) => super::ago_now(agent_interface_roster::views::now() as f64 - at),
        None => super::ago(record.age_seconds as f64),
    };
    format!("updated {age} ago")
}

/// One agent's card: its mark, name and runtime, the plan's title, the steps
/// on a track, the chosen step's detail and what the steps wait on.
fn card(pane: &ViewPane, plans: &Frame, entry: &Entry, cx: &mut Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let author = entry.author_id.clone();
    let selected = plans.selected.as_deref() == Some(author.as_str());
    let id = SharedString::from(format!("plan-{author}"));
    let name = super::mono(entry.agent_name.clone());
    let Some(record) = &entry.record else {
        // No plan: one line, nothing to open.
        return ui::plan_card(id, selected)
            .flex_row()
            .items_center()
            .gap(px(t.space.s8))
            .py(px(t.space.s10))
            .cursor_default()
            .child(ui::agent_symbol(plans.state(&entry.agent_name)))
            .child(ui::text(name.text_color(c.text_2), &t.text.body))
            .child(ui::text(div().text_color(c.muted), &t.text.status).child("No current plan"))
            .into_any_element();
    };
    let plan = &record.plan;
    let state = plans.state(&entry.agent_name);
    let at = At::of(plan, state);
    let chosen = plans
        .card_step
        .as_ref()
        .filter(|(card, _)| *card == author)
        .and_then(|(_, step)| plan.items.iter().find(|item| &item.item_id == step));
    let mut track = div()
        .flex()
        .items_center()
        .gap(px(t.space.s6))
        .w_full()
        .min_w_0();
    for (index, item) in plan.items.iter().enumerate() {
        if index > 0 {
            track = track.child(ui::plan_link(plan.items[index - 1].done()));
        }
        let picked = chosen.is_some_and(|chosen| chosen.item_id == item.item_id);
        let (author, step_id) = (author.clone(), item.item_id.clone());
        track = track.child(
            ui::plan_step(super::line(&item.text), step(item, &at), picked)
                .id(SharedString::from(format!("plan-{author}-step-{step_id}")))
                .on_click(cx.listener(move |pane, _, _, cx| {
                    // The step's detail, not the plan.
                    cx.stop_propagation();
                    if let Some(plans) = &pane.plans {
                        plans.update(cx, |plans, cx| {
                            plans.choose_card_step(author.clone(), step_id.clone(), cx)
                        });
                    }
                })),
        );
    }
    let waits = waits(plans, entry, plan, &at);
    let detail = chosen.map(|item| {
        div()
            .id(SharedString::from(format!("plan-{author}-detail")))
            .pt(px(t.space.s10))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .cursor_default()
            // Selecting its words does not open the plan.
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(detail(pane, plans, entry, item, &at, cx))
    });
    ui::plan_card(id, selected)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .w_full()
                .child(ui::agent_symbol(state))
                .child(ui::text(name.text_color(c.text), &t.text.body))
                .children(runtime(plans, &entry.agent_name))
                .child(div().flex_1())
                .when(record.stale, |el| {
                    el.child(ui::tag("stale", ui::Tone::Quiet))
                })
                .child(ui::text(div().text_color(c.muted), &t.text.meta).child(updated(record)))
                .child(ui::icon("chevron-right", t.size.icon, c.faint)),
        )
        .child(
            ui::text(div().text_color(c.text), &t.text.card_title)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(super::line(&plan.title)),
        )
        .child(track)
        .children(detail)
        .child(waits)
        .on_click(cx.listener(move |pane, _, _, cx| {
            if let Some(plans) = &pane.plans {
                plans.update(cx, |plans, cx| plans.open(author.clone(), cx));
            }
        }))
        .into_any_element()
}

fn list(pane: &ViewPane, plans: &Frame, cx: &mut Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let body = match (&plans.page, plans.error) {
        (None, None) => ui::empty_state(
            ui::empty_tile("activity", c.selected, c.muted),
            "Reading current plans…",
            "",
        )
        .into_any_element(),
        (None, Some(error)) => ui::empty_state(
            ui::empty_tile("unplug", c.selected, c.muted),
            "No current plans",
            error.message(),
        )
        .into_any_element(),
        (Some(_), _) => {
            let mut column = div()
                .id("plans")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(t.space.s10))
                .px(px(t.space.s20))
                .pt(px(t.space.s2))
                .pb(px(t.space.s16))
                .child(
                    ui::group_label(
                        div()
                            .text_color(c.text_2)
                            .font_weight(t.text.row_selected.weight())
                            .child("Now"),
                        "one plan per agent · waiting on you first",
                    )
                    .pb_0(),
                );
            for entry in plans.entries(pane.reports.agent.as_deref()) {
                column = column.child(card(pane, plans, entry, cx));
            }
            column.into_any_element()
        }
    };
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(body)
        .child(ui::view_footer(
            &[("↑↓", "move"), ("↵", "open plan")],
            "each agent's current undertaking · replaced when a new one begins",
        ))
        .into_any_element()
}

/// What a node says above its step's name, by its place in the plan and
/// whether the agent stopped there.
fn key_label(step: ui::Step, first_ahead: bool, stopped: bool) -> &'static str {
    match step {
        ui::Step::Done => "DONE",
        ui::Step::Now => "NOW",
        ui::Step::Stopped => "STOPPED HERE",
        ui::Step::Waits if stopped => "STOPPED · WAITS",
        ui::Step::Waits | ui::Step::WaitsOnAgent => "WAITS",
        ui::Step::Ahead | ui::Step::Outline if first_ahead => "NEXT",
        ui::Step::Ahead | ui::Step::Outline => "THEN",
    }
}

/// What the steps wait on, under a card's track: the agent itself when its
/// state needs someone, then each blocked step with the agent's first words
/// about it, who or what it waits on.
fn waits(plans: &Frame, entry: &Entry, plan: &plans::Plan, at: &At) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let state = plans.state(&entry.agent_name);
    let mut tags = Vec::new();
    if state.needs_you() {
        let status = plans.agents.get(&entry.agent_name);
        let reason = status.reason.as_deref().and_then(first_line);
        let held = plan
            .items
            .iter()
            .find(|item| at.is(item))
            .map_or_else(|| super::line(&plan.title), |item| super::line(&item.text));
        let you = state == ui::AgentState::NeedsYou;
        tags.push(ui::waits_tag(
            if you { "You" } else { "Blocked" },
            reason,
            held,
            you,
        ));
    }
    for item in plan.items.iter().filter(|item| item.blocked()) {
        tags.push(ui::waits_tag(
            "Waits",
            first_line(&item.detail),
            super::line(&item.text),
            false,
        ));
    }
    if tags.is_empty() {
        return ui::text(div().text_color(c.muted), &t.text.meta)
            .child("Nothing waiting · every step can continue");
    }
    div().flex().flex_wrap().gap(px(t.space.s6)).children(tags)
}

/// The opened plan's steps as a graph: one node per step in order, joined
/// by arrows, `muted` after a finished step and `faint` ahead.
fn graph(plans: &Frame, plan: &plans::Plan, at: &At, cx: &mut Context<ViewPane>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let pitch = t.size.plan_column;
    let width = t.size.plan_node_width;
    let height = t.size.plan_node_height;
    let count = plan.items.len().max(1) as f32;
    let mut canvas = div()
        .relative()
        .flex_shrink_0()
        .w(px(pitch * (count - 1.0) + width))
        .h(px(height + t.size.focus_ring * 2.0));
    let mut seen_ahead = false;
    for (index, item) in plan.items.iter().enumerate() {
        let x = pitch * index as f32;
        let place = step(item, at);
        let first_ahead = place == ui::Step::Ahead && !seen_ahead;
        seen_ahead |= place == ui::Step::Ahead;
        if index > 0 {
            let done = plan.items[index - 1].done();
            canvas = canvas.child(ui::plan_edge(
                x - pitch + width,
                t.size.focus_ring + height / 2.0,
                pitch - width,
                if done { c.muted } else { c.faint },
            ));
        }
        // A waiting step names what it waits on.
        let note = match place {
            ui::Step::Waits => first_line(&item.detail),
            ui::Step::Ahead if item.section == "later" => Some("later".into()),
            _ => None,
        };
        let id = item.item_id.clone();
        canvas = canvas.child(
            ui::plan_node(
                SharedString::from(format!("plan-step-{}", item.item_id)),
                place,
                key_label(place, first_ahead, at.stopped_at(item)),
                super::line(&item.text),
                note,
                plans.step.as_deref() == Some(item.item_id.as_str()),
            )
            .left(px(x))
            .top(px(t.size.focus_ring))
            .on_click(cx.listener(move |pane, _, _, cx| {
                if let Some(plans) = &pane.plans {
                    plans.update(cx, |plans, cx| {
                        plans.frame.step = Some(id.clone());
                        cx.notify();
                    });
                }
            })),
        );
    }
    canvas
}

/// The legend under the graph, and what selecting does.
fn legend() -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let entry = |swatch: gpui::Div, label: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .child(swatch)
            .child(label)
    };
    ui::text(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(t.space.s18))
            .mt(px(t.space.s14))
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(entry(
        div().w(px(t.space.s18)).h(px(t.size.plan_edge)).bg(c.muted),
        "step order",
    ))
    .child(entry(
        div()
            .w(px(t.space.s12))
            .h(px(t.space.s10))
            .rounded(px(3.0))
            .border(px(t.size.hairline))
            .border_dashed()
            .border_color(c.attention)
            .bg(c.attention_soft),
        "blocked",
    ))
    .child(entry(
        div()
            .w(px(t.space.s12))
            .h(px(t.space.s10))
            .rounded(px(3.0))
            .border(px(t.size.hairline))
            .border_color(c.line_strong),
        "can continue",
    ))
}

/// Where a step stands, as its detail and the conversation beside it say.
fn place_label(item: &Item, at: &At) -> (&'static str, gpui::Rgba) {
    let c = colors();
    match step(item, at) {
        ui::Step::Waits if at.stopped_at(item) => ("STOPPED HERE · WAITS", c.attention_text),
        ui::Step::Waits | ui::Step::WaitsOnAgent => ("WAITS", c.attention_text),
        ui::Step::Now => ("NOW", c.accent_text),
        ui::Step::Stopped => ("STOPPED HERE", c.accent_text),
        ui::Step::Done => ("DONE", c.ok),
        ui::Step::Ahead | ui::Step::Outline => ("AHEAD", c.muted),
    }
}

/// A step's detail: where it stands, its name, the agent's words about it,
/// why the agent waits when it stopped there, and what it points to.
fn detail(
    pane: &ViewPane,
    plans: &Frame,
    entry: &Entry,
    item: &Item,
    at: &At,
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let (label, color) = place_label(item, at);
    let mut column = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s8))
        .child(ui::text(div().text_color(color), &t.text.label).child(label))
        .child(
            ui::text(div().text_color(c.text), &t.text.card_title).child(selection::text(
                pane,
                &super::line(&item.text),
                cx,
            )),
        );
    if item.detail.trim().is_empty() {
        column = column.child(
            ui::text(div().text_color(c.muted), &t.text.body).child(format!(
                "{} gave no detail for this step.",
                entry.agent_name
            )),
        );
    } else {
        let look = markdown::Look {
            style: &t.text.body,
            color: c.text_2,
            line_height: 1.45,
            gap: t.space.s6,
            compact: false,
        };
        column = column.child(markdown::render_in(
            &markdown::authored(&item.detail),
            &look,
            pane,
            cx,
        ));
    }
    let fact = |label: &'static str, value: AnyElement| {
        div()
            .flex()
            .items_start()
            .gap(px(t.space.s8))
            .child(
                div()
                    .w(px(t.size.fact_label / 2.0 + t.space.s8))
                    .flex_shrink_0()
                    .text_color(c.muted)
                    .child(label),
            )
            .child(div().min_w_0().child(value))
    };
    let mut facts = ui::text(div().flex().flex_col().gap(px(t.space.s6)), &t.text.status);
    let state = plans.state(&entry.agent_name);
    if at.stopped_at(item) && state.needs_you() {
        let reason = plans.agents.get(&entry.agent_name).label.clone();
        facts = facts.child(fact(
            "Agent",
            div()
                .text_color(c.attention_text)
                .child(selection::text(pane, &super::line(&reason), cx))
                .into_any_element(),
        ));
    }
    facts = facts
        .child(fact(
            "Status",
            div()
                .text_color(c.text_2)
                .child(item.status.replace('_', " "))
                .into_any_element(),
        ))
        .child(fact(
            "Section",
            div()
                .text_color(c.text_2)
                .child(item.section.clone())
                .into_any_element(),
        ));
    for reference in &item.references {
        facts = facts.child(fact(
            "Evidence",
            ui::anchor(format!("{} · {}", reference.kind, short(&reference.target)))
                .into_any_element(),
        ));
    }
    column.child(facts)
}

/// The conversation beside an opened plan, headed by the step it is about.
fn step_panel(
    pane: &ViewPane,
    plans: &Frame,
    plan: &plans::Plan,
    at: &At,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let chosen = plans
        .step
        .as_ref()
        .and_then(|id| plan.items.iter().find(|item| &item.item_id == id));
    let mut context = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s4))
        .px(px(t.space.s14))
        .py(px(t.space.s12))
        .border_b(px(t.size.hairline))
        .border_color(c.line);
    if let Some(item) = chosen {
        let (label, color) = place_label(item, at);
        context = context
            .child(ui::text(div().text_color(color), &t.text.label).child(label))
            .child(
                ui::text(div().text_color(c.text), &t.text.body)
                    .font_weight(t.text.workspace.weight())
                    .child(super::line(&item.text)),
            );
    }
    match &pane.conversation {
        Some(conversation) => conversation.update(cx, |conversation, cx| {
            conversation.panel(Some(context.into_any_element()), window, cx)
        }),
        None => ui::conversation_panel()
            .child(ui::conversation_card().child(context))
            .into_any_element(),
    }
}

/// An opened plan: its agent, title and summary, the steps as a graph with
/// the selected step's detail under it, and the conversation beside them.
fn opened(
    pane: &ViewPane,
    plans: &Frame,
    entry: &Entry,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let record = entry.record.as_ref().expect("an opened plan has a record");
    let plan = &record.plan;
    let state = plans.state(&entry.agent_name);
    let at = At::of(plan, state);
    let done = plan.items.iter().filter(|item| item.done()).count();
    let waiting = plan.items.iter().filter(|item| item.blocked()).count();
    let ahead = plan
        .items
        .iter()
        .filter(|item| step(item, &at) == ui::Step::Ahead)
        .count();
    let now = plan.items.iter().find(|item| at.is(item));
    let strong = |value: String, color| {
        div()
            .font_weight(t.text.workspace.weight())
            .text_color(color)
            .child(value)
    };
    let figure = |value: gpui::Div, after: &'static str| {
        div().flex().gap(px(t.space.s4)).child(value).child(after)
    };
    let mut summary = ui::text(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(t.space.s14))
            .text_color(c.text_2),
        &t.text.body,
    )
    .child(figure(strong(done.to_string(), c.ok), "done"));
    if let Some(now) = now {
        let (said, color) = match (at.working, now.blocked()) {
            (true, _) => ("Now:", c.accent_text),
            (false, false) => ("Stopped at:", c.accent_text),
            (false, true) => ("Stopped at:", c.attention_text),
        };
        summary = summary.child(
            div()
                .flex()
                .min_w_0()
                .gap(px(t.space.s4))
                .child(said)
                .child(strong(super::line(&now.text), color).text_ellipsis()),
        );
    }
    summary = summary.child(figure(strong(ahead.to_string(), c.text_2), "ahead"));
    if waiting > 0 {
        summary = summary.child(figure(
            strong(waiting.to_string(), c.attention_text),
            "waiting",
        ));
    }
    let header = ui::text(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(ui::agent_symbol(state))
    .child(ui::text(
        super::mono(entry.agent_name.clone()).text_color(c.text),
        &t.text.body,
    ))
    .children(runtime(plans, &entry.agent_name))
    .child(format!("· current plan · {}", updated(record)));
    let main = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .id("plan-graph")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .pt(px(t.space.s18))
                .px(px(t.space.s28 + 7.0))
                .pb(px(t.space.s16))
                .child(header)
                .child(
                    ui::text(
                        div()
                            .mt(px(t.space.s8))
                            .mb(px(t.space.s6))
                            .text_color(c.text),
                        &t.text.doc_title,
                    )
                    .child(selection::text(
                        pane,
                        &super::line(&plan.title),
                        cx,
                    )),
                )
                .child(summary)
                .child(
                    div()
                        .id("plan-steps")
                        .mt(px(t.space.s24 + 2.0))
                        .overflow_x_scroll()
                        .flex_shrink_0()
                        .child(graph(plans, plan, &at, cx)),
                )
                .child(legend())
                .children(
                    plans
                        .step
                        .as_ref()
                        .and_then(|id| plan.items.iter().find(|item| &item.item_id == id))
                        .map(|item| {
                            div()
                                .mt(px(t.space.s18))
                                .px(px(t.space.s14))
                                .py(px(t.space.s12))
                                .rounded(px(t.radius.popover))
                                .bg(c.panel)
                                .border(px(t.size.hairline))
                                .border_color(c.line)
                                .child(detail(pane, plans, entry, item, &at, cx))
                        }),
                ),
        )
        .child(ui::view_footer(
            &[("←→", "move between steps"), ("esc", "back")],
            format!("a snapshot · it changes as {} works", entry.agent_name),
        ));
    let toolbar = ui::view_toolbar()
        .child(
            ui::back_button("plans-back", "Plans").on_click(cx.listener(|pane, _, _, cx| {
                if let Some(plans) = &pane.plans {
                    plans.update(cx, |plans, cx| plans.close(cx));
                }
            })),
        )
        .child(div().flex_1())
        .child(
            ui::icon_button("plans-refresh", "refresh-cw").on_click(cx.listener(
                |pane, _, _, cx| {
                    if let Some(plans) = &pane.plans {
                        plans.update(cx, |plans, cx| plans.refresh(cx));
                    }
                },
            )),
        );
    let content = div()
        .flex_1()
        .min_h_0()
        .flex()
        .child(main)
        .child(step_panel(pane, plans, plan, &at, window, cx));
    reports::plain_frame(pane, Some(toolbar), content, cx)
}

/// The section: the list of plans, or the opened plan.
pub(super) fn body(
    pane: &ViewPane,
    plans: &Entity<Plans>,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let frame = plans.read(cx).frame.clone();
    let body = match frame.opened().cloned() {
        Some(entry) => opened(pane, &frame, &entry, window, cx),
        None if frame.drawn() => tree(pane, &frame, cx),
        None => reports::section_frame(pane, list(pane, &frame, cx), cx),
    };
    // A failed refresh says so above the plans last read.
    let stale = frame
        .page
        .is_some()
        .then_some(frame.error)
        .flatten()
        .map(|error| {
            ui::notice(
                "unplug",
                format!("{} These are the plans last read.", error.message()),
                None,
            )
        });
    div()
        .flex()
        .flex_col()
        .size_full()
        .when(frame.held, |el| {
            el.child(ui::notice(
                "message-square",
                "Plan refresh is paused while you have a draft or a message to finish.",
                None,
            ))
        })
        .children(stale)
        .child(div().flex_1().min_h_0().child(body))
        .into_any_element()
}

/// Agent plans: the fleet, or the plan in focus, with the current plans of
/// agents that have no agent plan under the fleet.
fn tree(pane: &ViewPane, frame: &Frame, cx: &mut Context<ViewPane>) -> AnyElement {
    let t = tokens();
    let tree = frame.tree();
    let focused = tree.focus.and_then(|focus| {
        Some((
            focus,
            tree.plan
                .filter(|plan| plan.author_id == focus.author)
                .or_else(|| {
                    tree.fleet
                        .plans
                        .iter()
                        .find(|plan| plan.author_id == focus.author)
                })?,
        ))
    });
    let mut column = div()
        .w_full()
        .max_w(px(t.size.list_width))
        .flex()
        .flex_col()
        .gap(px(t.space.s14));
    match focused {
        Some((focus, plan)) => column = column.child(plan_tree::agent(&tree, plan, focus, cx)),
        None => {
            column = column.child(plan_tree::fleet(&tree, cx));
            // Agents still on a current plan, under the agent plans.
            let rest: Vec<&Entry> = frame
                .entries(None)
                .into_iter()
                .filter(|entry| {
                    !tree
                        .fleet
                        .plans
                        .iter()
                        .any(|plan| plan.author_id == entry.author_id)
                })
                .collect();
            if !rest.is_empty() {
                column = column.child(ui::group_label(
                    div().child("Current plans"),
                    "agents that have not written a plan of directions yet",
                ));
                for entry in rest {
                    column = column.child(card(pane, frame, entry, cx));
                }
            }
        }
    }
    let content = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .id("plans-tree")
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
        .child(plan_tree::legend());
    reports::plain_frame(pane, Some(plan_tree::toolbar(&tree, cx)), content, cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bound_plans_keep_metadata_and_discussions_on_the_original_profile() {
        use crate::roster::content::tests::{Reply, provider};
        use serde_json::json;
        use std::sync::mpsc;
        let page = |label: &str| {
            json!({"items":[{"author_id":"11111111111111111111111111111111","agent_name":"worker","record":{
            "plan_id":"plan","revision_id":"first","updated_at":"2026-11-03T00:00:00Z","plan":{"title":label,"items":[{"item_id":"step","text":"Work","section":"now","status":"in_progress"}]}
        }}],"next_after_author_id":null})
        };
        let members = |label: &str| json!({"items":[{"name":"worker","runtime":label}]});
        let (arrived, reading) = mpsc::channel();
        let (release, delayed) = mpsc::channel();
        let (_dir_a, a, server_a) = provider(
            "a",
            vec![
                Reply {
                    delay: Some((arrived, delayed)),
                    ..Reply::ok("/api/current-plans?limit=50", page("a"))
                },
                Reply::ok("/api/agents", members("a")),
                Reply {
                    status: 404,
                    ..Reply::ok("/api/agent-plans", json!({"detail":"Not Found"}))
                },
                Reply::ok(
                    "/api/conversations/plan/11111111111111111111111111111111?limit=50",
                    json!({"kind":"plan","artifact_id":"11111111111111111111111111111111","responsible":{"agent_id":"worker-id","name":"worker","status":"active"},"total":0,"unread":0,"entries":[],"older":null}),
                ),
                Reply::ok("/api/current-plans?limit=50", page("new-a")),
                Reply {
                    status: 409,
                    replace: true,
                    ..Reply::ok("/api/agents", json!({"detail":{"code":"binding_mismatch"}}))
                },
            ],
        );
        let (_dir_b, b, server_b) = provider(
            "b",
            vec![
                Reply::ok("/api/current-plans?limit=50", page("b")),
                Reply::ok("/api/agents", members("b")),
                Reply {
                    status: 404,
                    ..Reply::ok("/api/agent-plans", json!({"detail":"Not Found"}))
                },
            ],
        );
        let source_a = Source(a.clone());
        let source_b = Source(b.clone());
        assert!(!source_a.belongs_to(&crate::desktop::agent_status::LiveAgents::default()));
        let worker = std::thread::spawn({
            let source = source_a.clone();
            move || source.read(None)
        });
        reading.recv_timeout(Duration::from_secs(5)).unwrap();
        let read_b = source_b.read(None).unwrap();
        assert_eq!(read_b.members["worker"].runtime, "b");
        assert!(!source_a.accepts(&read_b));
        release.send(()).unwrap();
        let mut read_a = worker.join().unwrap().unwrap();
        assert!(source_a.accepts(&read_a));
        assert_eq!(read_a.members["worker"].runtime, "a");
        let origin = read_a.origin.clone();
        read_a.origin.lifecycle_id = "replacement".into();
        assert!(!source_a.accepts(&read_a));
        read_a.origin = origin;
        let mut frame = Frame {
            page: Some(Arc::new(read_a.page)),
            open: Some("11111111111111111111111111111111".into()),
            step: Some("step".into()),
            ..Frame::new(Default::default(), a.clone())
        };
        let target = frame.conversation().unwrap();
        let original_key = target.key();
        frame.connection = b;
        assert_ne!(original_key, frame.conversation().unwrap().key());
        Arc::make_mut(frame.page.as_mut().unwrap()).items[0]
            .record
            .as_mut()
            .unwrap()
            .revision_id = "second".into();
        assert_eq!(target.anchor.revision_id.as_deref(), Some("first"));
        assert_eq!(target.anchor.item_id.as_deref(), Some("step"));
        let client = target.bound_client().unwrap();
        assert_eq!(client.identity(), a.identity());
        assert!(
            client
                .show(&conversations::Page::Newest)
                .unwrap()
                .entries
                .is_empty()
        );
        assert!(matches!(
            source_a.read(None),
            Err(Error::Connection(
                agent_interface_roster::profiles::Error::BindingMismatch
            ))
        ));
        server_a.join().unwrap();
        server_b.join().unwrap();
    }

    #[test]
    fn held_plan_frame_observes_live_status_without_refreshing_its_page() {
        let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
        let agents = crate::desktop::agent_status::LiveAgents::default();
        let frame = Frame {
            held: true,
            ..Frame::new(agents.clone(), connection)
        };
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update(br#"{"items":[{"name":"worker","state":"busy"}]}"#);
        agents.update(snapshot.clone());
        assert_eq!(frame.state("worker"), ui::AgentState::Working);
        snapshot.update(br#"{"items":[{"name":"worker","state":"idle"}]}"#);
        agents.update(snapshot.clone());
        assert_eq!(frame.state("worker"), ui::AgentState::Idle);
        snapshot.unavailable();
        snapshot.observed_at =
            std::time::Instant::now().checked_sub(crate::desktop::agent_status::TOLERANCE);
        agents.update(snapshot);
        assert_eq!(frame.state("worker"), ui::AgentState::Unavailable);
    }

    #[test]
    fn opening_a_refreshed_plan_discards_a_removed_card_step() {
        let page: PlansPage = serde_json::from_value(serde_json::json!({
            "items": [{"author_id": "author", "agent_name": "builder", "record": {
                "plan_id": "plan", "revision_id": "revision", "updated_at": "2026-10-28T10:00:00Z",
                "plan": {"title": "Build", "items": [
                    {"item_id": "old", "text": "Finished work", "section": "now", "status": "done"},
                    {"item_id": "wait", "text": "Check the build", "section": "now", "status": "blocked"}
                ]}
            }}], "next_after_author_id": null
        })).unwrap();
        let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
        let mut frame = Frame {
            page: Some(Arc::new(page)),
            card_step: Some(("author".into(), "old".into())),
            ..Frame::new(Default::default(), connection)
        };
        assert!(frame.open("author".into()));
        assert_eq!(frame.step.as_deref(), Some("old"));
        // The user returns to the list and selects the same card step. A
        // refreshed plan removes it before the card is opened again.
        frame.open = None;
        frame.card_step = Some(("author".into(), "old".into()));
        Arc::make_mut(frame.page.as_mut().unwrap()).items[0]
            .record
            .as_mut()
            .unwrap()
            .plan
            .items
            .remove(0);
        assert!(frame.open("author".into()));
        assert_eq!(frame.step.as_deref(), Some("wait"));
        assert_eq!(
            frame.conversation().unwrap().anchor.item_id.as_deref(),
            Some("wait")
        );
        assert!(frame.card_step.is_none());
    }

    #[test]
    fn step_conversation_keeps_its_observed_revision_when_the_plan_changes() {
        let page: PlansPage = serde_json::from_value(serde_json::json!({
            "items": [{"author_id": "author", "agent_name": "builder", "record": {
                "plan_id": "plan", "revision_id": "first", "updated_at": "2026-10-28T10:00:00Z",
                "plan": {"title": "Build", "items": [{"item_id": "step", "text": "Check the build",
                    "section": "now", "status": "in_progress"}]}
            }}], "next_after_author_id": null
        }))
        .unwrap();
        let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
        let mut frame = Frame {
            page: Some(Arc::new(page)),
            open: Some("author".into()),
            step: Some("step".into()),
            ..Frame::new(Default::default(), connection)
        };
        let observed = frame.conversation().unwrap();
        assert_eq!(observed.author, "author");
        assert_eq!(observed.anchor.item_id.as_deref(), Some("step"));
        assert_eq!(observed.anchor.label.as_deref(), Some("Check the build"));
        let record = Arc::make_mut(frame.page.as_mut().unwrap()).items[0]
            .record
            .as_mut()
            .unwrap();
        record.revision_id = "second".into();
        record.plan.items.clear();
        let refreshed = frame.conversation().unwrap();
        assert_eq!(observed.anchor.revision_id.as_deref(), Some("first"));
        assert_eq!(refreshed.anchor.revision_id.as_deref(), Some("second"));
        assert_eq!(refreshed.anchor.item_id, None);
        assert_ne!(observed.key(), refreshed.key());
        frame.open = None;
        assert!(frame.conversation().is_none());
    }

    #[test]
    fn only_a_working_agent_turns_and_a_stopped_one_shows_where() {
        let plan: plans::Plan = serde_json::from_value(serde_json::json!({
            "title": "Ship", "items": [
                {"item_id": "a", "text": "Implement", "section": "now", "status": "done"},
                {"item_id": "b", "text": "Review", "section": "now", "status": "in_progress"},
                {"item_id": "c", "text": "Check with you", "section": "next", "status": "blocked"}
            ]
        }))
        .unwrap();
        let places = |state| {
            let at = At::of(&plan, state);
            plan.items
                .iter()
                .map(|item| step(item, &at))
                .collect::<Vec<_>>()
        };
        use ui::Step::*;
        assert_eq!(places(ui::AgentState::Working), [Done, Now, Waits]);
        // Stopped: at the step that waits, and nothing turns.
        assert_eq!(places(ui::AgentState::Idle), [Done, Ahead, Waits]);
        let at = At::of(&plan, ui::AgentState::Unknown);
        assert!(at.stopped_at(&plan.items[2]));
        let mut free = plan.clone();
        free.items[2].status = "pending".into();
        let at = At::of(&free, ui::AgentState::Idle);
        let free: Vec<_> = free.items.iter().map(|item| step(item, &at)).collect();
        assert_eq!(free, [Done, Stopped, Ahead]);
    }

    #[test]
    fn drawn_page_eq_matches_drawn_page_oracle_across_age_units_and_fields() {
        let base: PlansPage = serde_json::from_value(serde_json::json!({
            "items": [
                {
                    "author_id": "a1",
                    "agent_name": "alpha",
                    "record": {
                        "plan_id": "p1",
                        "revision_id": "r1",
                        "updated_at": "",
                        "age_seconds": 120,
                        "stale": false,
                        "plan": {
                            "title": "Plan A",
                            "items": [{"item_id": "s1", "text": "Step 1", "section": "now", "status": "in_progress"}]
                        }
                    }
                },
                {
                    "author_id": "a2",
                    "agent_name": "beta",
                    "record": null
                }
            ],
            "next_after_author_id": null,
            "generated_at": ""
        }))
        .unwrap();

        let check = |a: &PlansPage, b: &PlansPage, expected: bool| {
            assert_eq!(drawn_page_eq(a, b), expected);
            assert_eq!(drawn_page(a) == drawn_page(b), expected);
        };

        // Same minute bucket (120s vs 179s -> both round to 120s).
        let mut same_minute = base.clone();
        same_minute.items[0].record.as_mut().unwrap().age_seconds = 179;
        check(&base, &same_minute, true);

        // Next minute bucket (180s -> rounds to 180s).
        let mut next_minute = base.clone();
        next_minute.items[0].record.as_mut().unwrap().age_seconds = 180;
        check(&base, &next_minute, false);

        // Seconds bucket (<60s -> unit is 1s).
        let mut sec_a = base.clone();
        let mut sec_b = base.clone();
        sec_a.items[0].record.as_mut().unwrap().age_seconds = 58;
        sec_b.items[0].record.as_mut().unwrap().age_seconds = 59;
        check(&sec_a, &sec_b, false);

        // Stale flag, revision, and cursor differences must be detected.
        let mut stale_diff = base.clone();
        stale_diff.items[0].record.as_mut().unwrap().stale = true;
        check(&base, &stale_diff, false);

        let mut rev_diff = base.clone();
        rev_diff.items[0].record.as_mut().unwrap().revision_id = "r2".into();
        check(&base, &rev_diff, false);

        let mut cursor_diff = base.clone();
        cursor_diff.next_after_author_id = Some("a2".into());
        check(&base, &cursor_diff, false);
    }

    #[test]
    fn entries_uses_precomputed_published_and_tracks_live_needs_you() {
        let page: PlansPage = serde_json::from_value(serde_json::json!({
            "items": [
                {
                    "author_id": "older",
                    "agent_name": "alpha",
                    "record": {
                        "plan_id": "p1",
                        "revision_id": "r1",
                        "updated_at": "2026-11-01T10:00:00Z",
                        "plan": {"title": "Older", "items": [{"item_id": "s1", "text": "Work", "section": "now", "status": "in_progress"}]}
                    }
                },
                {
                    "author_id": "newer",
                    "agent_name": "beta",
                    "record": {
                        "plan_id": "p2",
                        "revision_id": "r2",
                        "updated_at": "2026-11-02T10:00:00Z",
                        "plan": {"title": "Newer", "items": [{"item_id": "s2", "text": "Work", "section": "now", "status": "in_progress"}]}
                    }
                },
                {
                    "author_id": "empty",
                    "agent_name": "gamma",
                    "record": null
                }
            ],
            "next_after_author_id": null
        }))
        .unwrap();
        let (_dir, connection) = crate::roster::content::tests::provider_joined("a");
        let agents = crate::desktop::agent_status::LiveAgents::default();
        let published = precompute_published(&page, 0.0);
        let frame = Frame {
            page: Some(Arc::new(page)),
            published,
            ..Frame::new(agents.clone(), connection)
        };

        fn names(f: &Frame) -> Vec<&str> {
            f.entries(None)
                .into_iter()
                .map(|e| e.agent_name.as_str())
                .collect()
        }
        assert_eq!(names(&frame), ["beta", "alpha", "gamma"]);

        // Live status moving alpha to needs_you promotes it ahead of beta without re-reading the page.
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update(br#"{"items":[{"name":"alpha","state":"waiting_for_human"}]}"#);
        agents.update(snapshot);
        assert_eq!(names(&frame), ["alpha", "beta", "gamma"]);
    }
}
