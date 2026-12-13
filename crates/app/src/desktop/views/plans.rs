//! Plans in the Workspace view: the plans agents publish to Agent Backbone,
//! one per agent, read from `/api/agent-plans`. The section opens on every
//! agent's direction side by side and zooms into one agent's plan, a
//! direction and a work item (`plan_tree`). This view only reads them.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use agent_interface_roster::{
    profiles::{Connection, Identity},
    views::{
        agent_plans::{Fleet, Node, Plan},
        content,
    },
};
use gpui::{
    AnyElement, Context, Entity, ListAlignment, ListOffset, ListState, Task, Window, div,
    prelude::*, px,
};

/// Fleet overview switches to a virtualized `gpui::list` above this many plans
/// (when no agent card is expanded, so zero `selection::text` blocks are mounted).
const VIRTUALIZE_FLEET_ABOVE: usize = 16;

use super::{
    ViewPane, listing,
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
    /// A refused binding refuses the whole read, whatever part it came from.
    fn refused(error: &content::Error) -> bool {
        use agent_interface_roster::profiles::Error as Profile;
        matches!(
            error,
            content::Error::Connection(Profile::BindingRequired | Profile::BindingMismatch)
        )
    }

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
    /// The agent in focus it was read for.
    author: Option<String>,
    /// The finished direction it was asked to read with its work.
    closed: Option<String>,
    /// Every agent's plan.
    fleet: Fleet,
    /// The plan in focus, read whole.
    plan: Option<Plan>,
    /// Whether reading the plan in focus whole failed.
    plan_failed: bool,
    /// The finished direction in focus, read with its work.
    detail: Option<Node>,
    /// Why a part of the read beyond the fleet failed.
    partial: Option<Error>,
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
    /// its author and a finished direction to read with its work, as a plan
    /// holds one without. A refused binding refuses the whole read; another
    /// failure beyond the fleet is said over what was read.
    fn read(&self, focus: Option<(&str, Option<&str>)>) -> Result<Read, Error> {
        let (fleet_res, plan_res, detail_res, members_res) = std::thread::scope(|scope| {
            let plan_handle = focus.map(|(author, _)| {
                let conn = &self.0;
                scope.spawn(move || content::agent_plan(conn, author, None))
            });
            let detail_handle = focus.and_then(|(author, closed)| {
                let direction = closed?;
                let conn = &self.0;
                Some(scope.spawn(move || content::plan_node(conn, author, direction)))
            });
            let members_handle = {
                let conn = &self.0;
                scope.spawn(move || content::members(conn))
            };
            let fleet_res = content::agent_plans(&self.0);
            let plan_res = plan_handle.map(|h| {
                h.join().unwrap_or(Err(content::Error::Content(
                    agent_interface_roster::views::UNAVAILABLE,
                )))
            });
            let detail_res = detail_handle.map(|h| {
                h.join().unwrap_or(Err(content::Error::Content(
                    agent_interface_roster::views::UNAVAILABLE,
                )))
            });
            let members_res = members_handle.join().unwrap_or(Err(content::Error::Content(
                agent_interface_roster::views::UNAVAILABLE,
            )));
            (fleet_res, plan_res, detail_res, members_res)
        });
        // Inspect every joined result for a binding refusal before returning
        // any ordinary failure so parallel reads never mask a refused binding.
        if fleet_res.as_ref().err().is_some_and(Error::refused)
            || plan_res
                .as_ref()
                .and_then(|res| res.as_ref().err())
                .is_some_and(Error::refused)
            || detail_res
                .as_ref()
                .and_then(|res| res.as_ref().err())
                .is_some_and(Error::refused)
            || members_res.as_ref().err().is_some_and(Error::refused)
        {
            return Err(Error::Refused);
        }
        let fleet = fleet_res.map_err(Error::of)?;
        let mut partial = None;
        let mut fail = |error: content::Error| {
            if Error::refused(&error) {
                return Err(Error::Refused);
            }
            partial = Some(Error::of(error));
            Ok(())
        };
        let (mut plan, mut plan_failed, mut detail) = (None, false, None);
        if let Some(read) = plan_res {
            match read {
                Ok(read) => plan = read,
                Err(error) => {
                    plan_failed = true;
                    fail(error)?;
                }
            }
        }
        if let Some(read) = detail_res {
            match read {
                Ok(read) => detail = read.map(|read| read.node),
                Err(error) => fail(error)?,
            }
        }
        // Only to name the agents without a plan: another failure names none.
        let agents = match members_res {
            Ok(members) => members.into_keys().collect(),
            Err(error) if Error::refused(&error) => return Err(Error::Refused),
            Err(_) => Vec::new(),
        };
        Ok(Read {
            origin: self.0.identity().clone(),
            author: focus.map(|(author, _)| author.to_owned()),
            closed: focus.and_then(|(_, closed)| closed.map(str::to_owned)),
            fleet,
            plan,
            plan_failed,
            detail,
            partial,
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
    /// Reads numbered below this were asked for an earlier focus.
    since: u64,
    /// Counts changes of focus, so a lookup lands only where it was asked.
    moves: u64,
    /// Held while a link's search should go on: replaced by a new search or
    /// a change of focus, and dropped with the section, it stops the last.
    search: Arc<()>,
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
    /// asking.
    older: Option<Arc<Older>>,
    /// Finished directions of the plan in focus read with their work, as
    /// its pages hold them without: by author.
    details: Option<Arc<(String, Vec<Node>)>>,
    /// Why a link's node looked for in the plan in focus is not shown.
    lost: Option<Lost>,
    /// The item the keyboard is on where the plans are.
    key: Option<String>,
    /// Keeps that item in sight as the keyboard or a link moves to it.
    sight: listing::Reveal,
    /// Virtualized fleet list state when showing a large unfocused fleet.
    fleet_list: Rc<RefCell<Option<ListState>>>,
    fleet_keys: Rc<RefCell<Vec<String>>>,
    fleet_reveal: Rc<Cell<bool>>,
}

/// Older pages of an agent's finished directions.
struct Older {
    author: String,
    /// Where the first older page started: the plan's first page still ends
    /// there while no direction has finished since.
    from: String,
    items: Vec<Node>,
    /// Where the next page starts.
    next: Option<String>,
}

impl Frame {
    /// Add a page of `author`'s older finished directions, read after
    /// `before`, to the plan in focus: only onto the pages it was asked
    /// after, not once another agent is in focus or the pages have moved.
    /// Says whether it was added.
    fn add_older(
        &mut self,
        author: &str,
        before: String,
        page: Vec<Node>,
        next: Option<String>,
    ) -> bool {
        let Some(plan) = self
            .plan
            .as_deref()
            .filter(|plan| plan.author_id == author && plan.closed.older.as_ref() == Some(&before))
        else {
            return false;
        };
        let (from, mut items) = match self.older.as_deref() {
            Some(older) if older.author == author => (older.from.clone(), older.items.clone()),
            _ => (before, Vec::new()),
        };
        items.extend(page.iter().cloned());
        let mut plan = plan.clone();
        plan.closed.items.extend(page);
        plan.closed.older = next.clone();
        if let Some((_, details)) = self.details.as_deref().filter(|(kept, _)| kept == author) {
            fill(&mut plan, details);
        }
        self.older = Some(Arc::new(Older {
            author: author.to_owned(),
            from,
            items,
            next,
        }));
        self.plan = Some(Arc::new(plan));
        true
    }

    /// The plans as the section draws them.
    fn tree<'a>(&'a self, pane: &'a ViewPane) -> Tree<'a> {
        let at_work = plan_words::AtWork::among(
            self.fleet.plans.iter().chain(self.plan.as_deref()),
            |name| {
                let status = pane.agents.get(name);
                status.state.working() && !status.stale
            },
        );
        self.tree_with_at_work(pane, at_work)
    }

    fn tree_with_at_work<'a>(
        &'a self,
        pane: &'a ViewPane,
        at_work: plan_words::AtWork,
    ) -> Tree<'a> {
        Tree {
            pane,
            fleet: &self.fleet,
            plan: self.plan.as_deref(),
            focus: self.focus.as_ref(),
            unfolded: &self.unfolded,
            key: self.key.as_deref(),
            sight: &self.sight,
            at_work,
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

    /// Keep in `plan`, a first page, what was read of it beyond that page:
    /// older pages of its finished directions, while the first page still
    /// ends where they began, and finished directions read with their work.
    fn keep_read(&mut self, plan: &mut Plan) {
        let taken = self.older.take();
        let older = taken.clone().filter(|older| {
            older.author == plan.author_id && plan.closed.older.as_ref() == Some(&older.from)
        });
        if let Some(older) = &older {
            for node in &older.items {
                if !plan
                    .closed
                    .items
                    .iter()
                    .any(|kept| kept.node_id == node.node_id)
                {
                    plan.closed.items.push(node.clone());
                }
            }
            plan.closed.older = older.next.clone();
        }
        // A direction finished since moved the pages, or the pages were not
        // read again: one open from them stays in sight, carried from the
        // pages read before or from the plan shown until now.
        if older.is_none()
            && let Some(id) = self
                .focus
                .as_ref()
                .and_then(|focus| focus.direction.as_ref())
            && !plan.closed.items.iter().any(|kept| &kept.node_id == id)
            && let Some(node) = taken
                .iter()
                .filter(|taken| taken.author == plan.author_id)
                .flat_map(|taken| &taken.items)
                .chain(
                    self.plan
                        .iter()
                        .filter(|shown| shown.author_id == plan.author_id)
                        .flat_map(|shown| &shown.closed.items),
                )
                .find(|node| &node.node_id == id)
        {
            plan.closed.items.push(node.clone());
        }
        self.older = older;
        if let Some(details) = self
            .details
            .as_deref()
            .filter(|(author, _)| *author == plan.author_id)
        {
            fill(plan, &details.1);
        }
    }

    /// The finished direction in focus, and whether it is still to be read
    /// with its work. Read again on each refresh, as its links are resolved
    /// when read.
    fn closed_in_focus(&self) -> Option<(String, bool)> {
        let id = self.focus.as_ref()?.direction.as_ref()?;
        let node = self
            .plan
            .as_deref()?
            .closed
            .items
            .iter()
            .find(|node| &node.node_id == id)?;
        Some((id.clone(), node.work.is_none()))
    }

    /// The finished direction in focus, still to be read with its work.
    fn unread_detail(&self) -> Option<String> {
        self.closed_in_focus()
            .and_then(|(id, unread)| unread.then_some(id))
    }

    /// Keep `detail`, a finished direction of `author`'s read with its work.
    fn keep_detail(&mut self, author: &str, detail: Node) {
        let mut details = match self.details.as_deref() {
            Some((kept, details)) if kept == author => details.clone(),
            _ => Vec::new(),
        };
        details.retain(|node| node.node_id != detail.node_id);
        details.push(detail);
        self.details = Some(Arc::new((author.to_owned(), details)));
    }

    /// The agents Agent Backbone runs that have published no plan.
    fn without_plan(&self) -> Vec<&str> {
        self.agents
            .iter()
            .map(String::as_str)
            .filter(|agent| {
                !self
                    .fleet
                    .plans
                    .iter()
                    .any(|plan| plan.agent_name.as_deref() == Some(*agent))
            })
            .collect()
    }

    /// Apply a read; whether it changed what is drawn.
    fn apply(&mut self, read: Read) -> bool {
        let author = self.focus.as_ref().map(|focus| focus.author.clone());
        // A read for another agent than the one in focus brings it nothing.
        let mine = author.is_some() && read.author == author;
        if let (true, Some(author), Some(detail)) = (mine, &author, read.detail) {
            self.keep_detail(author, detail);
        }
        // The plan read whole belongs to the focus it was read for. One
        // that failed keeps the plan last read, with the pages read since.
        let plan = match read.plan {
            Some(mut plan) if mine => {
                self.keep_read(&mut plan);
                Some(plan)
            }
            None if mine && read.plan_failed => self.plan.as_deref().cloned().map(|mut plan| {
                if let Some((_, details)) = self.details.as_deref() {
                    fill(&mut plan, details);
                }
                plan
            }),
            _ => None,
        };
        let changed = !self.read
            || *self.fleet != read.fleet
            || self.plan.as_deref() != plan.as_ref()
            || *self.agents != read.agents
            || self.error != read.partial;
        self.read = true;
        self.error = read.partial;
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
                if this
                    .update(cx, |plans, cx| {
                        if plans.shown && plans.visible.get() {
                            plans.refresh(cx);
                        }
                    })
                    .is_err()
                {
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
            since: 0,
            moves: 0,
            search: Arc::new(()),
            visible,
            _poll: poll,
        }
    }

    /// Whether the section is selected; leaving it pauses the reads.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        let returning = shown && !self.shown;
        self.shown = shown;
        if !shown {
            // A plan or node a link asked for opens only while Plans is
            // shown, and a lookup under way lands for nothing.
            self.reveal = None;
            self.pending = None;
            self.moves += 1;
            self.frame.lost = None;
            self.search = Arc::new(());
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
            // The work item left closes its references; the direction's stay.
            if let Some(left) = self.frame.focus.as_ref().and_then(|f| f.work.as_ref()) {
                self.frame.unfolded.references.remove(left);
            }
        }
        if other {
            self.frame.plan = None;
            self.frame.older = None;
            self.frame.details = None;
            self.frame.unfolded = Unfolded::default();
        }
        // Going out, the keyboard lands on where it came from; going in, it
        // starts at the top.
        let level = focus.as_ref().map_or(0, Focus::level);
        self.frame.key = self
            .frame
            .focus
            .as_ref()
            .filter(|from| level < from.level())
            .and_then(|from| match level {
                0 => Some(from.author.clone()),
                1 => from.direction.clone(),
                _ => from.work.clone(),
            });
        let entered = focus.as_ref().and_then(|f| f.direction.as_ref())
            != self.frame.focus.as_ref().and_then(|f| f.direction.as_ref());
        self.frame.focus = focus;
        self.frame.lost = None;
        self.search = Arc::new(());
        self.moves += 1;
        // Copies read for directions left could be older than their pages.
        if entered {
            self.frame.details = None;
        }
        // Opening an agent brings its card to the top without first resetting
        // scroll; closing back to a keyed agent keeps that agent in sight.
        if self.frame.focus.is_some() {
            self.frame.sight.request_opened();
        } else if self.frame.key.is_some() {
            self.frame.sight.request();
            self.frame.fleet_reveal.set(true);
        } else {
            self.frame.sight.to_top();
            if let Some(list) = self.frame.fleet_list.borrow().as_ref() {
                list.scroll_to(ListOffset::default());
            }
        }
        // A finished direction entered is read again: the copy kept from an
        // earlier visit may be older than its page.
        let read = self
            .frame
            .closed_in_focus()
            .is_some_and(|(_, unread)| unread || entered);
        if other || read {
            // Another read may be under way for the earlier focus; this one
            // is numbered after it, so it is the one kept.
            self.reading = false;
            self.refresh(cx);
            // A read asked for the earlier focus lands for nothing.
            self.since = self.asked;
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
                self.land(focus, step, cx);
            }
            None => {
                // Not in the plans as last read: focused once the plan is
                // read whole again, as it may have been added since.
                self.focus(
                    Some(Focus {
                        author,
                        ..Focus::default()
                    }),
                    cx,
                );
                self.pending = Some(node);
                self.refresh(cx);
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
            let (author, before) = (author.clone(), before.clone());
            async move { content::agent_plan(&connection, &author, Some(&before)) }
        });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |plans, cx| {
                plans.reading_older = false;
                let page = match read {
                    Ok(Some(page)) => page,
                    Ok(None) => return,
                    Err(error) => {
                        let error = Error::of(error);
                        // A refusal is the profile's; any other failure is
                        // only said while its agent is in focus.
                        let here = plans.frame.focus.as_ref().map(|f| &f.author) == Some(&author);
                        if (error == Error::Refused || here) && plans.fail(error) {
                            cx.notify();
                        }
                        return;
                    }
                };
                if plans
                    .frame
                    .add_older(&author, before, page.closed.items, page.closed.older)
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Find `node` in the work of the focused plan's finished directions,
    /// which its pages hold without, reading older pages of them as needed
    /// and keeping those read, and focus it there; say so when it is not
    /// found.
    /// `again` is a search made once more, as the pages moved under the
    /// first.
    fn find_finished(&mut self, node: String, again: bool, cx: &mut Context<Self>) {
        let Some(plan) = self.frame.plan.clone() else {
            return;
        };
        self.search = Arc::new(());
        let going = Arc::downgrade(&self.search);
        let ended = going.clone();
        let (connection, author, moves) =
            (self.source.0.clone(), plan.author_id.clone(), self.moves);
        let first = without_work(&plan.closed.items);
        let older = plan.closed.older.clone();
        let find = cx.background_executor().spawn({
            let (author, node) = (author.clone(), node.clone());
            async move { search(&connection, &author, &node, first, older, &going) }
        });
        cx.spawn(async move |this, cx| {
            let found = find.await;
            let _ = this.update(cx, |plans, cx| {
                // Only where it was asked: the person has not moved since, nor
                // another search taken its place.
                if plans.moves != moves || ended.strong_count() == 0 {
                    return;
                }
                let Search {
                    node: found,
                    pages,
                    failed,
                    further,
                } = match found {
                    Ok(search) => search,
                    Err(error) => {
                        plans.fail(error);
                        plans.frame.lost = Some(Lost::Failed(error));
                        cx.notify();
                        return;
                    }
                };
                for (before, items, next) in pages {
                    plans.frame.add_older(&author, before, items, next);
                }
                let Some(detail) = found else {
                    plans.frame.lost = Some(match failed {
                        Some(error) => Lost::Failed(error),
                        None if further => Lost::Further,
                        None => Lost::Missing,
                    });
                    cx.notify();
                    return;
                };
                plans.frame.keep_detail(&author, detail);
                let Some(mut plan) = plans
                    .frame
                    .plan
                    .as_deref()
                    .filter(|plan| plan.author_id == author)
                    .cloned()
                else {
                    return;
                };
                if let Some((_, details)) = plans.frame.details.as_deref() {
                    fill(&mut plan, details);
                }
                let place = place_of(&plan, &node);
                plans.frame.plan = Some(Arc::new(plan));
                match place {
                    Some((focus, step)) => plans.land(focus, step, cx),
                    // A refresh moved the pages the search read past: once more.
                    None if !again => plans.find_finished(node, true, cx),
                    None => plans.frame.lost = Some(Lost::Missing),
                }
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

    /// Hide `author`'s finished directions, going out to the plan from one
    /// of them in focus.
    pub(super) fn hide_earlier(&mut self, author: String, cx: &mut Context<Self>) {
        let in_closed = self.frame.focus.as_ref().is_some_and(|focus| {
            focus.direction.as_ref().is_some_and(|id| {
                self.frame
                    .plan
                    .as_deref()
                    .is_some_and(|plan| plan.closed.items.iter().any(|d| &d.node_id == id))
            })
        });
        if in_closed {
            self.focus(
                Some(Focus {
                    author,
                    ..Focus::default()
                }),
                cx,
            );
        }
        self.frame.unfolded.earlier = false;
        cx.notify();
    }

    /// Open the place a link names, with `step` opened under its work item,
    /// and bring it into sight.
    fn land(&mut self, focus: Focus, step: Option<String>, cx: &mut Context<Self>) {
        let key = step.clone().or_else(|| focus.work.clone());
        self.focus(Some(focus), cx);
        self.frame.unfolded.step = step;
        if key.is_some() {
            self.frame.key = key;
            self.frame.sight.request();
        }
    }

    /// Move the keyboard `by` items through what is shown; whether it moved.
    fn move_key(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let frame = &self.frame;
        let items = plan_tree::keyable(
            &frame.fleet,
            frame.plan.as_deref(),
            frame.focus.as_ref(),
            &frame.unfolded,
        );
        if items.is_empty() {
            return false;
        }
        let at = frame
            .key
            .as_ref()
            .and_then(|key| items.iter().position(|(id, _)| id == key));
        let to = match at {
            Some(at) => at.saturating_add_signed(by).min(items.len() - 1),
            None if by < 0 => items.len() - 1,
            None => 0,
        };
        self.frame.key = Some(items[to].0.clone());
        self.frame.sight.request();
        self.frame.fleet_reveal.set(true);
        cx.notify();
        true
    }

    /// Open the item the keyboard is on; whether there was one. An agent
    /// opens on its current direction, as a click does.
    fn open_key(&mut self, cx: &mut Context<Self>) -> bool {
        let frame = &self.frame;
        let Some(key) = frame.key.clone() else {
            return false;
        };
        let Some((_, to)) = plan_tree::keyable(
            &frame.fleet,
            frame.plan.as_deref(),
            frame.focus.as_ref(),
            &frame.unfolded,
        )
        .into_iter()
        .find(|(id, _)| *id == key) else {
            return false;
        };
        match to {
            Ok(mut focus) => {
                if frame.focus.is_none() {
                    focus.direction = frame
                        .fleet
                        .plans
                        .iter()
                        .find(|plan| plan.author_id == focus.author)
                        .and_then(plan_words::current_direction)
                        .map(|direction| direction.node_id.clone());
                }
                self.focus(Some(focus), cx)
            }
            Err(step) => {
                let unfolded = &mut self.frame.unfolded;
                unfolded.step = (unfolded.step.as_deref() != Some(&step)).then_some(step);
                cx.notify();
            }
        }
        true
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

    fn receive(&mut self, number: u64, read: Result<Read, Error>, cx: &mut Context<Self>) {
        if number == self.asked {
            self.reading = false;
        }
        if number <= self.applied || number < self.since {
            return;
        }
        self.applied = number;
        // An unchanged read must not redraw the window.
        let changed = match read {
            Ok(read) if self.source.accepts(&read) => {
                let asked = read.closed.clone();
                let before = self.frame.focus.clone();
                let mut changed = self.frame.apply(read);
                // A plan gone from under the focus moved it: a link's search
                // for there ends, and what it said goes.
                if self.frame.focus != before {
                    changed = true;
                    self.moves += 1;
                    self.search = Arc::new(());
                    self.frame.lost = None;
                }
                // A node asked for before this read: one that cannot be
                // placed now is dropped, not kept for a later read to jump
                // to. Taken first, as a reveal below may ask for another.
                let pending = self.pending.take();
                if let Some((author, node)) = self.reveal.take() {
                    match node {
                        Some(node) => self.go_to(author, node, cx),
                        None => self.open(author, cx),
                    }
                }
                // A node asked for, in the plan now read whole, or in the work
                // of one of its finished directions.
                if let Some(plan) = self.frame.plan.clone()
                    && let Some(node) = pending
                {
                    match place_of(&plan, &node) {
                        Some((focus, step)) => {
                            self.land(focus, step, cx);
                        }
                        None => self.find_finished(node, false, cx),
                    }
                }
                // A direction that finished while in focus is read with its
                // work, once: one this read asked for waits for the next.
                if let Some(id) = self.frame.unread_detail()
                    && asked.as_ref() != Some(&id)
                {
                    self.refresh(cx);
                }
                changed
            }
            Ok(_) => {
                // A refused read opens no plan or node later.
                self.reveal = None;
                self.pending = None;
                self.fail(Error::Refused)
            }
            Err(error) => {
                // A failed read opens no plan or node later.
                self.reveal = None;
                self.pending = None;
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
        let detail = self.frame.closed_in_focus().map(|(id, _)| id);
        let focus = self
            .frame
            .focus
            .as_ref()
            .map(|focus| (focus.author.clone(), detail));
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

/// Whether `node` is `direction`, or its work, or a step of its work.
fn holds(direction: &Node, node: &str) -> bool {
    direction.node_id == node
        || direction.below().iter().any(|work| {
            work.node_id == node || work.below().iter().any(|step| step.node_id == node)
        })
}

/// The most older pages of finished directions a link's search reads.
const SEARCH_PAGES: usize = 20;

/// What a search for a link's node in finished directions came to.
struct Search {
    /// The direction holding it, read with its work.
    node: Option<Node>,
    /// The older pages read on the way: where each starts, its directions
    /// and where the next starts.
    pages: Vec<(String, Vec<Node>, Option<String>)>,
    /// Why part of the search could not be read.
    failed: Option<Error>,
    /// Older pages are left past the most it reads.
    further: bool,
}

/// Why a link's node is not shown in the plan in focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lost {
    /// Not in any of its finished directions.
    Missing,
    /// Not in the newest [`SEARCH_PAGES`] older pages read for it, with
    /// older ones left.
    Further,
    /// Part of the plan could not be read.
    Failed(Error),
}

impl Lost {
    fn message(self) -> String {
        match self {
            Self::Missing => "The part of this plan the link points to was not found. \
                              It may have been removed."
                .to_owned(),
            Self::Further => format!(
                "The part of this plan the link points to was not found in the \
                 {SEARCH_PAGES} older pages of finished directions read for it. \
                 Older finished directions remain."
            ),
            Self::Failed(error) => format!(
                "The part of this plan the link points to could not be read. {}",
                error.message()
            ),
        }
    }
}

/// The IDs of `directions` whose pages hold them without their work.
fn without_work(directions: &[Node]) -> Vec<String> {
    directions
        .iter()
        .filter(|direction| direction.work.is_none())
        .map(|direction| direction.node_id.clone())
        .collect()
}

/// Search the finished `directions` of `author`'s plan for `node`, then the
/// older pages from `older` on, while `going` is held. A refused profile
/// stops it; another failure skips that direction, or ends the search at
/// that page, and is said.
fn search(
    connection: &Connection,
    author: &str,
    node: &str,
    mut directions: Vec<String>,
    mut older: Option<String>,
    going: &std::sync::Weak<()>,
) -> Result<Search, Error> {
    let mut searched = Search {
        node: None,
        pages: Vec::new(),
        failed: None,
        further: false,
    };
    let failed = |searched: &mut Search, error: content::Error| {
        if Error::refused(&error) {
            return Err(Error::Refused);
        }
        searched.failed = Some(Error::of(error));
        Ok(())
    };
    loop {
        for direction in directions {
            if going.strong_count() == 0 {
                return Ok(searched);
            }
            match content::plan_node(connection, author, &direction) {
                Ok(Some(detail)) if holds(&detail.node, node) => {
                    searched.node = Some(detail.node);
                    return Ok(searched);
                }
                Err(error) => failed(&mut searched, error)?,
                _ => {}
            }
        }
        if searched.pages.len() == SEARCH_PAGES {
            searched.further = older.is_some();
            return Ok(searched);
        }
        let Some(before) = older.take().filter(|_| going.strong_count() > 0) else {
            return Ok(searched);
        };
        match content::agent_plan(connection, author, Some(&before)) {
            Ok(Some(page)) => {
                // One read with its work on the page needs no other read.
                if let Some(direction) = page.closed.items.iter().find(|d| holds(d, node)) {
                    searched.node = Some(direction.clone());
                }
                directions = without_work(&page.closed.items);
                // A page that leads back to one read ends the search.
                older = page.closed.older.clone().filter(|next| {
                    *next != before && searched.pages.iter().all(|(read, ..)| read != next)
                });
                searched
                    .pages
                    .push((before, page.closed.items, older.clone()));
                if searched.node.is_some() {
                    return Ok(searched);
                }
            }
            Ok(None) => return Ok(searched),
            Err(error) => {
                failed(&mut searched, error)?;
                return Ok(searched);
            }
        }
    }
}

/// Give `plan`'s finished directions the work read for them.
fn fill(plan: &mut Plan, details: &[Node]) {
    // A direction read on its own is the fresher copy: its work, links and
    // words replace what the pages hold.
    for node in &mut plan.closed.items {
        if let Some(read) = details.iter().find(|read| read.node_id == node.node_id) {
            *node = read.clone();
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

/// The section's keys: the arrows move through what is shown, Enter opens
/// it, and Escape goes out one level.
pub(super) fn key(
    plans: &Entity<Plans>,
    key: &gpui::Keystroke,
    cx: &mut Context<ViewPane>,
) -> bool {
    if key.modifiers.modified() {
        return false;
    }
    plans.update(cx, |plans, cx| match key.key.as_str() {
        "escape" => plans.out(cx),
        "down" | "right" => plans.move_key(1, cx),
        "up" | "left" => plans.move_key(-1, cx),
        "enter" | "space" => plans.open_key(cx),
        _ => false,
    })
}

pub(super) fn body(
    pane: &ViewPane,
    plans: &Entity<Plans>,
    _window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let frame = plans.read(cx).frame.clone();
    let (t, c) = (tokens(), colors());
    let tree = frame.tree(pane);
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
        (true, _, None) if frame.fleet.plans.len() > VIRTUALIZE_FLEET_ABOVE => {
            // Fleet overview has no `selection::text` blocks, so virtualizing
            // rows with `gpui::list` keeps large fleets O(visible) without
            // interfering with `ViewPane` text selection.
            let plan_count = frame.fleet.plans.len();
            let (ties, on_you) = plan_words::ties(&frame.fleet, &tree.at_work);
            let has_between = !ties.is_empty() || on_you > 0;
            let without_plan = frame.without_plan();
            let has_without = !without_plan.is_empty();
            let total_items = plan_count + usize::from(has_between) + usize::from(has_without) + 1;
            let mut keys: Vec<String> = frame
                .fleet
                .plans
                .iter()
                .map(|plan| plan.author_id.clone())
                .collect();
            if has_between {
                keys.push("\0between".into());
            }
            if has_without {
                keys.push("\0without".into());
            }
            keys.push("\0legend".into());
            let selected_ix = frame
                .key
                .as_deref()
                .and_then(|key| frame.fleet.plans.iter().position(|p| p.author_id == key));
            let list_state = {
                let mut guard = frame.fleet_list.borrow_mut();
                let mut prev_keys = frame.fleet_keys.borrow_mut();
                let list_state = match guard.as_ref() {
                    Some(existing) => {
                        let old_len = existing.item_count();
                        if old_len < total_items {
                            existing.splice(old_len..old_len, total_items - old_len);
                        } else if old_len > total_items {
                            existing.splice(total_items..old_len, 0);
                        }
                        if *prev_keys != keys {
                            existing.remeasure();
                        }
                        existing.clone()
                    }
                    None => {
                        let created = ListState::new(total_items, ListAlignment::Top, px(240.0))
                            .with_uniform_item_height(px(72.0));
                        *guard = Some(created.clone());
                        created
                    }
                };
                *prev_keys = keys;
                if frame.fleet_reveal.replace(false)
                    && let Some(ix) = selected_ix
                {
                    let top = list_state.logical_scroll_top().item_ix;
                    let contiguous = (top.min(ix)..=top.max(ix))
                        .all(|i| list_state.bounds_for_item(i).is_some());
                    if contiguous {
                        list_state.scroll_to_reveal_item(ix);
                    } else {
                        list_state.scroll_to(ListOffset {
                            item_ix: ix,
                            offset_in_item: px(0.),
                        });
                    }
                }
                list_state
            };
            let between_ix = has_between.then_some(plan_count);
            let without_ix = has_without.then_some(plan_count + usize::from(has_between));
            let legend_ix = total_items - 1;
            let frame_rc = Rc::new(frame.clone());
            let at_work = tree.at_work.clone();
            let pane_entity = cx.entity();
            let list = gpui::list(list_state, move |ix, _window, cx| {
                let frame_rc = Rc::clone(&frame_rc);
                let at_work = at_work.clone();
                pane_entity.update(cx, |pane, cx| {
                    let t = tokens();
                    let tree = frame_rc.tree_with_at_work(pane, at_work);
                    if let Some(plan) = frame_rc.fleet.plans.get(ix) {
                        plan_tree::agent_row(&tree, plan, cx).into_any_element()
                    } else if Some(ix) == between_ix {
                        plan_tree::between(&tree, cx)
                            .map(|el| el.mt(px(t.space.s16)).into_any_element())
                            .unwrap_or_else(|| div().into_any_element())
                    } else if Some(ix) == without_ix {
                        plan_tree::without_plan(&frame_rc.without_plan())
                            .map(|line| line.pt(px(t.space.s12)).into_any_element())
                            .unwrap_or_else(|| div().into_any_element())
                    } else if ix == legend_ix {
                        plan_tree::legend_row()
                            .mt(px(t.space.s20))
                            .into_any_element()
                    } else {
                        div().into_any_element()
                    }
                })
            })
            .flex_1()
            .min_h_0()
            .px(px(t.space.s16))
            .pt(px(t.space.s2))
            .pb(px(t.space.s16));
            div()
                .id("plans-quick")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(list)
                .into_any_element()
        }
        (true, _, focused) => div()
            .id(gpui::SharedString::from(match &frame.focus {
                Some(focus) => format!("plans-quick-{}", focus.author),
                None => "plans-quick".into(),
            }))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(frame.sight.handle())
            .px(px(t.space.s16))
            .pt(px(t.space.s2))
            .pb(px(t.space.s16))
            .flex()
            .flex_col()
            .child(plan_tree::quick_fleet(&tree, cx))
            .when(focused.is_none(), |el| {
                el.children(
                    plan_tree::without_plan(&frame.without_plan())
                        .map(|line| line.pt(px(t.space.s12))),
                )
            })
            .child(plan_tree::legend_row().mt(px(t.space.s20)))
            .into_any_element(),
    };
    // A notice above the plans, in the views' column as they are.
    let above = |notice: gpui::Div| {
        div()
            .flex()
            .flex_shrink_0()
            .justify_center()
            .px(px(t.space.s24))
            .pt(px(t.space.s14))
            .child(notice.w_full().max_w(px(ui::column_inner())))
    };
    // A failed refresh says so above the plans last read.
    let stale = frame.read.then_some(frame.error).flatten().map(|error| {
        above(ui::notice(
            "unplug",
            format!("{} These are the plans last read.", error.message()),
            None,
        ))
    });
    // A link's node that is not shown in the plan, and why.
    let lost = frame
        .lost
        .map(|lost| above(ui::notice("triangle-alert", lost.message(), None)));
    let content = div()
        .flex()
        .flex_col()
        .size_full()
        .children(stale)
        .children(lost)
        .child(div().flex_1().min_h_0().flex().flex_col().child(content));
    reports::quick_frame(
        pane,
        "each agent’s direction, what it is on now and what follows",
        plan_tree::quick_controls(&tree, cx),
        plan_tree::quick_path(&tree, cx),
        content,
        cx,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{
        agent_status::{LiveAgents, start_bound},
        views::{
            Section, ViewPane,
            test_backbone::{
                FakeBackbone, FakeReply, TEST_TIMEOUT, close_window, draw_window,
                drive_until_request, open_window, test_folders, wait_until,
            },
        },
    };
    use agent_interface_core::{View, ViewKind};
    use gpui::{Keystroke, VisualTestContext, WindowHandle};
    use serde_json::{Value, json};

    const AGENT_PLANS_FIXTURE: &str =
        include_str!("../../../../roster/src/views/fixtures/agent-plans.json");
    const AGENT_PLAN_FIXTURE: &str =
        include_str!("../../../../roster/src/views/fixtures/agent-plan.json");
    const AGENT_PLAN_NODE_FIXTURE: &str =
        include_str!("../../../../roster/src/views/fixtures/agent-plan-node.json");

    const BUILDER_ID: &str = "019a7b201f007a528b136c4d2e9f0a17";
    const DIRECTION_RELEASE: &str = "019b0d4e000001017a108b203c40d5e6";
    const WORK_INSTALLER: &str = "019b0d4e000001027a108b203c40d5e6";
    const STEP_BUILD: &str = "019b0d4e000001117a108b203c40d5e6";
    const DIRECTION_CLOSED_FIRST_RUN: &str = "019b0d4e000001317a108b203c40d5e6";
    const WORK_GUIDED_SETUP: &str = "019b0d4e000001327a108b203c40d5e6";

    struct PlansHarness {
        backbone: FakeBackbone,
        agents: LiveAgents,
        window: WindowHandle<ViewPane>,
        visual: VisualTestContext,
    }

    impl PlansHarness {
        fn open(
            cx: &mut gpui::TestAppContext,
            label: &str,
            configure: impl FnOnce(&FakeBackbone),
        ) -> Self {
            let backbone = FakeBackbone::start(label);
            backbone.route(
                "GET",
                "/api/agent-plans",
                FakeReply::raw(200, AGENT_PLANS_FIXTURE),
            );
            backbone.route(
                "GET",
                &format!("/api/agent-plans/{BUILDER_ID}?limit=20"),
                FakeReply::raw(200, AGENT_PLAN_FIXTURE),
            );
            backbone.route(
                "GET",
                &format!("/api/agent-plans/{BUILDER_ID}/nodes/{DIRECTION_CLOSED_FIRST_RUN}"),
                FakeReply::raw(200, AGENT_PLAN_NODE_FIXTURE),
            );
            backbone.route(
                "GET",
                "/api/agents",
                FakeReply::ok(json!({
                    "items": [
                        { "name": "builder", "runtime": "codex" },
                        { "name": "packager", "runtime": "claude" },
                        { "name": "reviewer", "runtime": "claude" }
                    ]
                })),
            );
            backbone.route("GET", "/api/swarms", FakeReply::ok(json!({ "items": [] })));
            configure(&backbone);

            cx.executor().allow_parking();
            let connection = backbone.connection();
            let agents = cx
                .update(|cx| start_bound(connection.clone(), cx))
                .expect("start bound live agents");
            let pane_agents = agents.clone();
            let (window, mut visual) = open_window(cx, |window, cx| {
                ViewPane::new_bound(
                    View::of(ViewKind::Reports),
                    connection,
                    pane_agents,
                    test_folders(),
                    window,
                    cx,
                )
            });

            let cursor = backbone.request_cursor();
            window
                .update(&mut visual, |pane, window, cx| {
                    pane.make_quick(cx);
                    pane.open_section(Section::Plans, window, cx);
                    pane.set_visible(true, false, cx);
                })
                .unwrap();

            drive_until_request(
                &backbone,
                &mut visual,
                cursor,
                "GET",
                "/api/agent-plans",
                TEST_TIMEOUT,
            );
            wait_until(&mut visual, window, TEST_TIMEOUT, |pane, cx| {
                pane.plans
                    .as_ref()
                    .is_some_and(|p| p.read(cx).frame.read || p.read(cx).frame.error.is_some())
            });
            draw_window(&mut visual);

            Self {
                backbone,
                agents,
                window,
                visual,
            }
        }

        fn focus_builder_plan(&mut self) {
            let path = format!("/api/agent-plans/{BUILDER_ID}?limit=20");
            let cursor = self.backbone.request_cursor();
            self.window
                .update(&mut self.visual, |pane, _, cx| {
                    let plans = pane.plans.clone().expect("plans entity");
                    plans.update(cx, |plans, cx| {
                        plans.focus(
                            Some(Focus {
                                author: BUILDER_ID.into(),
                                ..Focus::default()
                            }),
                            cx,
                        );
                    });
                })
                .unwrap();
            drive_until_request(
                &self.backbone,
                &mut self.visual,
                cursor,
                "GET",
                &path,
                TEST_TIMEOUT,
            );
            wait_until(&mut self.visual, self.window, TEST_TIMEOUT, |pane, cx| {
                pane.plans
                    .as_ref()
                    .is_some_and(|p| p.read(cx).frame.plan.is_some())
            });
            draw_window(&mut self.visual);
        }

        fn finish(mut self) {
            self.window
                .update(&mut self.visual, |pane, _, cx| {
                    pane.set_visible(false, true, cx);
                })
                .unwrap();
            close_window(&mut self.visual, self.window);
            drop(self.agents);
            self.visual.run_until_parked();
            drop(self.backbone);
        }
    }

    #[test]
    fn a_finished_direction_open_from_older_pages_stays_across_refreshes() {
        let shown: Plan = serde_json::from_str(AGENT_PLAN_FIXTURE).unwrap();
        let mut first_page = shown.clone();
        first_page.closed.items.clear();
        let mut frame = Frame {
            plan: Some(Arc::new(shown)),
            focus: Some(Focus {
                author: BUILDER_ID.into(),
                direction: Some(DIRECTION_CLOSED_FIRST_RUN.into()),
                work: None,
            }),
            ..Frame::default()
        };
        // Each poll reads only the first page, which no longer holds it.
        for _ in 0..2 {
            let mut plan = first_page.clone();
            frame.keep_read(&mut plan);
            assert_eq!(plan.closed.items.len(), 1);
            assert_eq!(plan.closed.items[0].node_id, DIRECTION_CLOSED_FIRST_RUN);
            frame.plan = Some(Arc::new(plan));
        }
    }

    #[gpui::test]
    fn opening_plans_section_loads_fleet_listing_agents_without_plans(
        cx: &mut gpui::TestAppContext,
    ) {
        let h = PlansHarness::open(cx, "plans-fleet", |_| {});

        h.window
            .read_with(&h.visual, |pane, cx| {
                let plans = pane.plans.as_ref().expect("plans entity").read(cx);
                assert_eq!(plans.frame.without_plan(), vec!["reviewer"]);
            })
            .unwrap();

        h.finish();
    }

    #[gpui::test]
    fn focusing_a_finished_direction_fetches_node_detail_with_work(cx: &mut gpui::TestAppContext) {
        let mut h = PlansHarness::open(cx, "plans-closed-node", |_| {});
        h.focus_builder_plan();

        let node_path = format!("/api/agent-plans/{BUILDER_ID}/nodes/{DIRECTION_CLOSED_FIRST_RUN}");
        let cursor = h.backbone.request_cursor();
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                let plans = pane.plans.clone().expect("plans entity");
                plans.update(cx, |plans, cx| {
                    plans.focus(
                        Some(Focus {
                            author: BUILDER_ID.into(),
                            direction: Some(DIRECTION_CLOSED_FIRST_RUN.into()),
                            work: None,
                        }),
                        cx,
                    );
                });
            })
            .unwrap();

        drive_until_request(
            &h.backbone,
            &mut h.visual,
            cursor,
            "GET",
            &node_path,
            TEST_TIMEOUT,
        );
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, cx| {
            pane.plans.as_ref().is_some_and(|p| {
                p.read(cx)
                    .frame
                    .plan
                    .as_deref()
                    .and_then(|plan| plan.closed.items.first())
                    .is_some_and(|dir| dir.work.is_some())
            })
        });
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, cx| {
                let plans = pane.plans.as_ref().expect("plans entity").read(cx);
                let closed = &plans.frame.plan.as_deref().unwrap().closed.items[0];
                assert_eq!(closed.below().len(), 1);
                assert_eq!(closed.below()[0].node_id, WORK_GUIDED_SETUP);
            })
            .unwrap();

        h.finish();
    }

    #[gpui::test]
    fn a_link_into_an_older_page_of_finished_directions_is_found_or_said_missing(
        cx: &mut gpui::TestAppContext,
    ) {
        // The first page holds no finished direction; the next holds the one
        // whose work the link names.
        let plan: Value = serde_json::from_str(AGENT_PLAN_FIXTURE).unwrap();
        let mut first = plan.clone();
        first["closed"]["items"] = json!([]);
        first["closed"]["older"] = json!("c1");
        let mut h = PlansHarness::open(cx, "plans-older-link", |backbone| {
            backbone.route(
                "GET",
                &format!("/api/agent-plans/{BUILDER_ID}?limit=20"),
                FakeReply::ok(&first),
            );
            backbone.route(
                "GET",
                &format!("/api/agent-plans/{BUILDER_ID}?limit=20&before=c1"),
                FakeReply::ok(&plan),
            );
        });
        let reveal = |h: &mut PlansHarness, node: &str| {
            let node = node.to_owned();
            h.window
                .update(&mut h.visual, |pane, _, cx| {
                    let plans = pane.plans.clone().expect("plans entity");
                    plans.update(cx, |plans, cx| {
                        plans.reveal(BUILDER_ID.into(), Some(node), cx)
                    });
                })
                .unwrap();
        };
        reveal(&mut h, WORK_GUIDED_SETUP);
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, cx| {
            pane.plans.as_ref().is_some_and(|p| {
                p.read(cx).frame.focus.as_ref().is_some_and(|focus| {
                    focus.direction.as_deref() == Some(DIRECTION_CLOSED_FIRST_RUN)
                })
            })
        });
        h.window
            .read_with(&h.visual, |pane, cx| {
                let plans = pane.plans.as_ref().unwrap().read(cx);
                let plan = plans.frame.plan.as_deref().unwrap();
                assert_eq!(plan.closed.items[0].node_id, DIRECTION_CLOSED_FIRST_RUN);
                assert_eq!(plans.frame.lost, None);
            })
            .unwrap();

        reveal(&mut h, "019b0d4e0000ffff7a108b203c40d5e6");
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, cx| {
            pane.plans
                .as_ref()
                .is_some_and(|p| p.read(cx).frame.lost == Some(Lost::Missing))
        });
        h.finish();
    }

    #[gpui::test]
    fn keyboard_open_on_work_item_toggles_step_unfolding(cx: &mut gpui::TestAppContext) {
        let mut h = PlansHarness::open(cx, "plans-steps", |_| {});
        h.focus_builder_plan();

        h.window
            .update(&mut h.visual, |pane, _, cx| {
                let plans = pane.plans.clone().expect("plans entity");
                plans.update(cx, |plans, cx| {
                    plans.focus(
                        Some(Focus {
                            author: BUILDER_ID.into(),
                            direction: Some(DIRECTION_RELEASE.into()),
                            work: Some(WORK_INSTALLER.into()),
                        }),
                        cx,
                    );
                });
            })
            .unwrap();
        draw_window(&mut h.visual);

        let down = Keystroke::parse("down").unwrap();
        let enter = Keystroke::parse("enter").unwrap();

        // Down selects the first step, Enter unfolds it, second Enter folds it back.
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&down, window, cx));
                assert!(pane.key(&enter, window, cx));
            })
            .unwrap();
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, cx| {
                let plans = pane.plans.as_ref().expect("plans entity").read(cx);
                assert_eq!(plans.frame.unfolded.step.as_deref(), Some(STEP_BUILD));
            })
            .unwrap();

        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&enter, window, cx));
            })
            .unwrap();
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, cx| {
                let plans = pane.plans.as_ref().expect("plans entity").read(cx);
                assert!(plans.frame.unfolded.step.is_none());
            })
            .unwrap();

        h.finish();
    }

    #[gpui::test]
    fn escape_zooms_out_from_work_item_through_plan_to_fleet(cx: &mut gpui::TestAppContext) {
        let mut h = PlansHarness::open(cx, "plans-zoom-out", |_| {});
        h.focus_builder_plan();

        h.window
            .update(&mut h.visual, |pane, _, cx| {
                let plans = pane.plans.clone().expect("plans entity");
                plans.update(cx, |plans, cx| {
                    plans.focus(
                        Some(Focus {
                            author: BUILDER_ID.into(),
                            direction: Some(DIRECTION_RELEASE.into()),
                            work: Some(WORK_INSTALLER.into()),
                        }),
                        cx,
                    );
                });
            })
            .unwrap();
        draw_window(&mut h.visual);

        let escape = Keystroke::parse("escape").unwrap();

        // Level 3 (work) -> Level 2 (direction), landing keyboard on the work item.
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&escape, window, cx));
            })
            .unwrap();
        draw_window(&mut h.visual);
        h.window
            .read_with(&h.visual, |pane, cx| {
                let plans = pane.plans.as_ref().expect("plans entity").read(cx);
                assert_eq!(
                    plans.frame.focus,
                    Some(Focus {
                        author: BUILDER_ID.into(),
                        direction: Some(DIRECTION_RELEASE.into()),
                        work: None,
                    })
                );
                assert_eq!(plans.frame.key.as_deref(), Some(WORK_INSTALLER));
            })
            .unwrap();

        // Level 2 (direction) -> Level 1 (agent plan), landing keyboard on the direction.
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&escape, window, cx));
            })
            .unwrap();
        draw_window(&mut h.visual);
        h.window
            .read_with(&h.visual, |pane, cx| {
                let plans = pane.plans.as_ref().expect("plans entity").read(cx);
                assert_eq!(
                    plans.frame.focus,
                    Some(Focus {
                        author: BUILDER_ID.into(),
                        direction: None,
                        work: None,
                    })
                );
                assert_eq!(plans.frame.key.as_deref(), Some(DIRECTION_RELEASE));
            })
            .unwrap();

        // Level 1 (agent plan) -> Level 0 (fleet), landing keyboard on the author.
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&escape, window, cx));
            })
            .unwrap();
        draw_window(&mut h.visual);
        h.window
            .read_with(&h.visual, |pane, cx| {
                let plans = pane.plans.as_ref().expect("plans entity").read(cx);
                assert!(plans.frame.focus.is_none());
                assert_eq!(plans.frame.key.as_deref(), Some(BUILDER_ID));
            })
            .unwrap();

        h.finish();
    }

    #[gpui::test]
    fn partial_plan_read_failure_keeps_retained_fleet_with_unavailable_error(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut h = PlansHarness::open(cx, "plans-partial-err", |backbone| {
            backbone.route(
                "GET",
                &format!("/api/agent-plans/{BUILDER_ID}?limit=20"),
                FakeReply::raw(500, ""),
            );
        });

        let path = format!("/api/agent-plans/{BUILDER_ID}?limit=20");
        let cursor = h.backbone.request_cursor();
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                let plans = pane.plans.clone().expect("plans entity");
                plans.update(cx, |plans, cx| {
                    plans.focus(
                        Some(Focus {
                            author: BUILDER_ID.into(),
                            ..Focus::default()
                        }),
                        cx,
                    );
                });
            })
            .unwrap();

        drive_until_request(
            &h.backbone,
            &mut h.visual,
            cursor,
            "GET",
            &path,
            TEST_TIMEOUT,
        );
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, cx| {
            pane.plans
                .as_ref()
                .is_some_and(|p| p.read(cx).frame.error.is_some())
        });
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, cx| {
                let plans = pane.plans.as_ref().expect("plans entity").read(cx);
                assert!(plans.frame.read);
                assert_eq!(plans.frame.fleet.plans.len(), 2);
                assert_eq!(plans.frame.error, Some(Error::Unavailable));
            })
            .unwrap();

        h.finish();
    }

    #[gpui::test]
    fn binding_refusal_on_agents_refuses_whole_plan_read_even_when_fleet_succeeds(
        cx: &mut gpui::TestAppContext,
    ) {
        let h = PlansHarness::open(cx, "plans-refused", |backbone| {
            backbone.route(
                "GET",
                "/api/agents",
                FakeReply::refused(409, "binding_mismatch", "Binding refused."),
            );
        });

        h.window
            .read_with(&h.visual, |pane, cx| {
                let plans = pane.plans.as_ref().expect("plans entity").read(cx);
                assert!(!plans.frame.read);
                assert!(plans.frame.fleet.plans.is_empty());
                assert_eq!(plans.frame.error, Some(Error::Refused));
            })
            .unwrap();

        h.finish();
    }

    fn fleet_plans_json(count: usize) -> Value {
        let plans: Vec<Value> = (0..count)
            .map(|i| {
                let id = format!("019a7b201f007a528b136c4d2e9f{:04x}", i + 1);
                let step = json!({
                    "node_id": format!("019b0d4e000003017a108b203c40{:04x}", i + 1),
                    "state": "active",
                    "title": format!("Verify step {i:02}")
                });
                let work = json!({
                    "node_id": format!("019b0d4e000002017a108b203c40{:04x}", i + 1),
                    "state": "active",
                    "title": format!("Deliver milestone {i:02}"),
                    "steps": [step]
                });
                let direction = json!({
                    "node_id": format!("019b0d4e000001017a108b203c40{:04x}", i + 1),
                    "state": "active",
                    "title": format!("Direction for agent {i:02}"),
                    "summary": format!("Summary for agent {i:02}"),
                    "work": [work]
                });
                json!({
                    "author_id": id,
                    "author_name": format!("agent-{i:02}"),
                    "agent_name": format!("agent-{i:02}"),
                    "revision_id": format!("019b0d4e000009017a108b203c40{:04x}", i + 1),
                    "why": [format!("Long-term mission for agent {i:02}.")],
                    "updated_at": "2026-11-10T10:00:00Z",
                    "directions": [direction],
                    "closed": { "items": [], "older": null }
                })
            })
            .collect();
        json!({ "plans": plans })
    }

    #[gpui::test]
    fn opening_lower_agent_in_long_fleet_scrolls_card_into_view(cx: &mut gpui::TestAppContext) {
        for (label, count, target_ix) in [
            ("plans-scroll-inline", 14usize, 12usize),
            ("plans-scroll-virtual", 22usize, 19usize),
        ] {
            let target_id = format!("019a7b201f007a528b136c4d2e9f{:04x}", target_ix + 1);
            let fleet_payload = fleet_plans_json(count);
            let target_plan = fleet_payload["plans"][target_ix].clone();
            let target_path = format!("/api/agent-plans/{target_id}?limit=20");
            let mut h = PlansHarness::open(cx, label, move |backbone| {
                backbone.route("GET", "/api/agent-plans", FakeReply::ok(fleet_payload));
                backbone.route("GET", &target_path, FakeReply::ok(target_plan));
            });
            h.visual.simulate_resize(gpui::size(px(900.0), px(480.0)));
            draw_window(&mut h.visual);
            assert_eq!(
                h.window
                    .read_with(&h.visual, |pane, cx| {
                        pane.plans
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .frame
                            .fleet
                            .plans
                            .len()
                    })
                    .unwrap(),
                count
            );

            // Start from a scrolled-down fleet (as when the user scrolls down
            // to click a lower agent) so we verify focus() does not snap back
            // to 0 before Reveal positions the opened card.
            if count <= VIRTUALIZE_FLEET_ABOVE {
                h.window
                    .update(&mut h.visual, |pane, _, cx| {
                        let handle = pane.plans.as_ref().unwrap().read(cx).frame.sight.handle();
                        let start_y = (-handle.max_offset().y).min(px(-200.));
                        handle.set_offset(gpui::point(px(0.), start_y));
                    })
                    .unwrap();
                draw_window(&mut h.visual);
            } else {
                h.window
                    .update(&mut h.visual, |pane, _, cx| {
                        if let Some(list) = pane
                            .plans
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .frame
                            .fleet_list
                            .borrow()
                            .as_ref()
                        {
                            list.scroll_to(ListOffset {
                                item_ix: target_ix,
                                offset_in_item: px(0.),
                            });
                        }
                    })
                    .unwrap();
                draw_window(&mut h.visual);
            }

            let cursor = h.backbone.request_cursor();
            let target_for_focus = target_id.clone();
            let (offset_right_after_focus, virtual_top_after_focus) = h
                .window
                .update(&mut h.visual, |pane, _, cx| {
                    let plans = pane.plans.clone().expect("plans entity");
                    plans.update(cx, |plans, cx| {
                        plans.focus(
                            Some(Focus {
                                author: target_for_focus,
                                ..Focus::default()
                            }),
                            cx,
                        );
                    });
                    let plans = plans.read(cx);
                    let inline_y = plans.frame.sight.handle().offset().y;
                    let virtual_top = plans
                        .frame
                        .fleet_list
                        .borrow()
                        .as_ref()
                        .map(|list| list.logical_scroll_top().item_ix);
                    (inline_y, virtual_top)
                })
                .unwrap();
            if count <= VIRTUALIZE_FLEET_ABOVE {
                assert!(
                    offset_right_after_focus < px(-100.),
                    "{label}: opening a lower agent must not reset scroll to top, got {offset_right_after_focus:?}"
                );
            } else {
                assert!(
                    virtual_top_after_focus.is_some_and(|ix| ix > 0),
                    "{label}: opening a lower agent must not reset virtualized list scroll to top, got {virtual_top_after_focus:?}"
                );
            }
            drive_until_request(
                &h.backbone,
                &mut h.visual,
                cursor,
                "GET",
                &format!("/api/agent-plans/{target_id}?limit=20"),
                TEST_TIMEOUT,
            );
            // Draw so Reveal::marker positions the opened card in the viewport.
            for _ in 0..3 {
                draw_window(&mut h.visual);
            }

            let (offset_y, max_y) = h
                .window
                .read_with(&h.visual, |pane, cx| {
                    let handle = pane
                        .plans
                        .as_ref()
                        .expect("plans entity")
                        .read(cx)
                        .frame
                        .sight
                        .handle();
                    (handle.offset().y, handle.max_offset().y)
                })
                .unwrap();
            assert!(
                max_y > px(200.),
                "{label}: expected overflowing fleet scroll range, got max_y={max_y:?}"
            );
            assert!(
                offset_y <= -max_y + px(260.),
                "{label}: expected opened lower card near bottom of scroll range, got offset_y={offset_y:?} max_y={max_y:?}"
            );

            // Closing the opened card back to the fleet keeps the agent in view
            // in both inline (<=16) and virtualized (>16) layouts.
            h.window
                .update(&mut h.visual, |pane, _, cx| {
                    let plans = pane.plans.clone().expect("plans entity");
                    plans.update(cx, |plans, cx| plans.focus(None, cx));
                })
                .unwrap();
            for _ in 0..3 {
                draw_window(&mut h.visual);
            }
            if count <= VIRTUALIZE_FLEET_ABOVE {
                let (closed_y, closed_max_y) = h
                    .window
                    .read_with(&h.visual, |pane, cx| {
                        let handle = pane.plans.as_ref().unwrap().read(cx).frame.sight.handle();
                        (handle.offset().y, handle.max_offset().y)
                    })
                    .unwrap();
                assert!(
                    closed_max_y > px(100.) && closed_y <= -closed_max_y + px(200.),
                    "{label}: expected closing inline card to keep target_ix={target_ix} in viewport, got closed_y={closed_y:?} closed_max_y={closed_max_y:?}"
                );
            } else {
                let (bounds, viewport, above, below) = h
                    .window
                    .read_with(&h.visual, |pane, cx| {
                        let list = pane
                            .plans
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .frame
                            .fleet_list
                            .borrow()
                            .clone()
                            .expect("virtualized fleet list");
                        (
                            list.bounds_for_item(target_ix),
                            list.viewport_bounds(),
                            list.item_is_above_viewport(target_ix),
                            list.item_is_below_viewport(target_ix),
                        )
                    })
                    .unwrap();
                let bounds = bounds.expect("target item bounds after close");
                assert!(
                    bounds.intersects(&viewport) && above == Some(false) && below == Some(false),
                    "{label}: expected target_ix={target_ix} inside viewport {viewport:?}, got bounds={bounds:?} above={above:?} below={below:?}"
                );
            }
            h.finish();
        }
    }
}
