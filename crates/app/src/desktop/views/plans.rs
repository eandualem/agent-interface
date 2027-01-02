//! Plans in the Workspace view: the plans agents publish to Agent Interface Core,
//! one per agent, read from `/api/agent-plans`. The section opens on every
//! agent in one line and opens one in its place (`plan_tree`). This view
//! only reads them.

use crate::desktop::components::Scrolling as _;
use std::{cell::Cell, rc::Rc, sync::Arc};

use agent_interface_roster::{
    profiles::{Connection, Identity},
    views::{
        agent_plans::{Fleet, Node, Plan},
        content,
    },
};
use gpui::{AnyElement, Context, Entity, Window, div, prelude::*, px};

use super::{
    ViewPane, listing,
    plan_tree::{self, Act, Focus, Fold, Tree, Unfolded},
    plan_words, reports,
};
use crate::desktop::{
    agent_status::LiveAgents,
    components as ui,
    design::{colors, tokens},
};

/// The profile whose plans a pane reads.
#[derive(Clone)]
pub(super) struct Source(pub Connection);

/// Why the plans could not be read. Fixed text; no response body is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Error {
    /// Agent Interface Core did not provide plans, as one without them.
    Unavailable,
    /// The profile's binding was refused.
    Refused,
    /// The profile could not be reached.
    Unreachable,
    /// The profile's home is away, which the profile's line says.
    Away,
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
            _ if error.home_is_away() => Self::Away,
            content::Error::Connection(_) | content::Error::Cancelled => Self::Unreachable,
            content::Error::Content(_) => Self::Unavailable,
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Unavailable => "Agent Interface Core could not provide plans.",
            Self::Refused => "The original Agent Interface Core profile binding was refused.",
            Self::Unreachable => "The original Agent Interface Core profile is unavailable.",
            Self::Away => "The profile\u{2019}s home is moving or has moved.",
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
}

impl Source {
    pub fn belongs_to(&self, agents: &LiveAgents) -> bool {
        agents.belongs_to(self.0.identity())
    }

    fn accepts(&self, read: &Read) -> bool {
        self.0.identity() == &read.origin
    }

    /// Read every agent's plan, and the plan in focus whole: `focus` names
    /// its author and a finished direction to read with its work, as a plan
    /// holds one without. A refused binding refuses the whole read; another
    /// failure beyond the fleet is said over what was read.
    /// Once `live` is false the requests end.
    fn read(
        &self,
        focus: Option<(&str, Option<&str>)>,
        live: crate::desktop::profile_reads::Live<'_>,
    ) -> Result<Read, Error> {
        let (fleet_res, plan_res, detail_res) = std::thread::scope(|scope| {
            let plan_handle = focus.map(|(author, _)| {
                let conn = &self.0;
                scope.spawn(move || content::agent_plan(conn, author, None, live))
            });
            let detail_handle = focus.and_then(|(author, closed)| {
                let direction = closed?;
                let conn = &self.0;
                Some(scope.spawn(move || content::plan_node(conn, author, direction, live)))
            });
            let fleet_res = content::agent_plans(&self.0, live);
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
            (fleet_res, plan_res, detail_res)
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
        Ok(Read {
            origin: self.0.identity().clone(),
            author: focus.map(|(author, _)| author.to_owned()),
            closed: focus.and_then(|(_, closed)| closed.map(str::to_owned)),
            fleet,
            plan,
            plan_failed,
            detail,
            partial,
        })
    }
}

pub(super) struct Plans {
    source: Source,
    /// Says how each agent is, which groups the plans.
    agents: LiveAgents,
    frame: Frame,
    /// Reads are numbered; a result older than one applied is dropped.
    asked: u64,
    applied: u64,
    /// Last read already started when a link in the focused plan changed.
    pub(super) link_change: Option<u64>,
    /// A read is in flight; another waits for it rather than pile up.
    reading: bool,
    #[cfg(test)]
    reply_gate: Option<futures::channel::oneshot::Receiver<()>>,
    /// Held for the read under way; another in its place ends it.
    wanted: Arc<()>,
    /// Whether this section is selected and its pane visible; it reads only then.
    shown: bool,
    /// The agent whose plan to open once the plans are first read, and the
    /// node in it.
    reveal: Option<(String, Option<String>)>,
    /// The node to focus once the plan holding it is read whole.
    pending: Option<String>,
    /// The profile's home was away, and nothing was answered since.
    away: bool,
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
    again: bool,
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
        // One kept in sight when the pages moved may be on this page too.
        let shown = std::mem::take(&mut plan.closed.items);
        let new = page
            .into_iter()
            .filter(|node| shown.iter().all(|kept| kept.node_id != node.node_id))
            .collect::<Vec<_>>();
        plan.closed.items = shown.into_iter().chain(new).collect();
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
        Tree {
            pane,
            fleet: &self.fleet,
            plan: self.plan.as_deref(),
            focus: self.focus.as_ref(),
            unfolded: &self.unfolded,
            key: self.key.as_deref(),
            sight: &self.sight,
        }
    }

    /// The direction shown of the opened agent.
    fn direction(&self) -> Option<&Node> {
        let focus = self.focus.as_ref()?;
        let plan = self
            .plan
            .as_deref()
            .into_iter()
            .chain(&self.fleet.plans)
            .find(|plan| plan.author_id == focus.author)?;
        focus.direction_in(plan)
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
        let error = read.partial.filter(|error| *error != Error::Away);
        let changed = !self.read
            || *self.fleet != read.fleet
            || self.plan.as_deref() != plan.as_ref()
            || self.error != error;
        self.read = true;
        self.error = error;
        self.fleet = Arc::new(read.fleet);
        self.plan = plan.map(Arc::new);
        self.keep_focus();
        changed
    }
}

impl Plans {
    pub fn new(
        source: Source,
        agents: LiveAgents,
        visible: Rc<Cell<bool>>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The section can be opened in a pane that is already visible.
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |plans, cx| {
                if plans.asked == 0 && plans.shown && plans.visible.get() {
                    plans.refresh(cx);
                }
            });
        })
        .detach();
        Self {
            source,
            agents,
            frame: Frame::default(),
            asked: 0,
            applied: 0,
            link_change: None,
            reading: false,
            #[cfg(test)]
            reply_gate: None,
            wanted: Arc::default(),
            shown: true,
            reveal: None,
            pending: None,
            away: false,
            reading_older: false,
            since: 0,
            moves: 0,
            search: Arc::new(()),
            visible,
            again: false,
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
        if returning && self.visible.get() {
            self.reread(true, cx);
        }
    }

    /// Open an agent, choose a direction or work item in it, or close it.
    /// Another agent's plan, or a finished direction, is read whole. A link
    /// to a swarm agent's plan, which is not shown, leaves the fleet shown.
    pub(super) fn focus(&mut self, focus: Option<Focus>, cx: &mut Context<Self>) {
        let focus = focus.filter(|focus| !self.agents.is_swarm_agent(&focus.author));
        self.reveal = None;
        self.pending = None;
        let author = |focus: &Option<Focus>| focus.as_ref().map(|focus| focus.author.clone());
        let other = author(&focus) != author(&self.frame.focus);
        let shown = |frame: &Frame| frame.direction().map(|d| d.node_id.clone());
        let before = shown(&self.frame);
        if other {
            self.link_change = None;
            self.frame.plan = None;
            self.frame.older = None;
            self.frame.unfolded = Unfolded::default();
        }
        self.frame.unfolded.detail = None;
        self.frame.unfolded.steps = false;
        self.frame.focus = focus;
        self.frame.lost = None;
        self.search = Arc::new(());
        self.moves += 1;
        let entered = other || shown(&self.frame) != before;
        if entered {
            // Copies read for directions left could be older than their pages.
            self.frame.details = None;
            self.frame.unfolded.finished = false;
            if self.frame.focus.is_some() {
                self.frame.sight.request_opened();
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
            // takes its place and ends it.
            self.reading = false;
            self.refresh(cx);
            // A read asked for the earlier focus lands for nothing.
            self.since = self.asked;
        }
        cx.notify();
    }

    /// Do what was clicked; the keyboard starts again from what is open.
    pub(super) fn press(&mut self, act: Act, cx: &mut Context<Self>) {
        self.frame.key = None;
        self.act(act, cx);
    }

    fn act(&mut self, act: Act, cx: &mut Context<Self>) {
        match act {
            Act::Open(focus) => self.focus(Some(focus), cx),
            Act::Close => self.focus(None, cx),
            Act::Detail(at, node) => {
                let detail = &mut self.frame.unfolded.detail;
                if detail.as_ref() == Some(&node) {
                    *detail = None;
                } else {
                    *detail = Some(node);
                    // What is read stays, also once its agent moves on.
                    self.frame.focus = Some(at);
                }
            }
            Act::Fold(Fold::Finished) => {
                let chosen = self.frame.direction().and_then(|direction| {
                    let work = self.frame.focus.as_ref()?.work.as_ref()?;
                    direction.below().iter().find(|w| &w.node_id == work)
                });
                // Folding them leaves a finished one that was chosen.
                let leaves = chosen.is_some_and(|work| work.shown_as.closed());
                if leaves && let Some(focus) = &mut self.frame.focus {
                    focus.work = None;
                    self.frame.unfolded.steps = false;
                }
                let finished = &mut self.frame.unfolded.finished;
                *finished = !*finished && !leaves;
            }
            Act::Fold(Fold::Steps) => self.frame.unfolded.steps ^= true,
            Act::Fold(Fold::Others) => self.frame.unfolded.others ^= true,
            Act::Fold(Fold::Earlier) => self.frame.unfolded.earlier ^= true,
            Act::Older => self.read_older(cx),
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
            async move { content::agent_plan(&connection, &author, Some(&before), &|| true) }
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

    /// Open the place a link names, with `step` opened under its work item,
    /// and bring it into sight.
    fn land(&mut self, focus: Focus, step: Option<String>, cx: &mut Context<Self>) {
        let key = step.clone().or_else(|| focus.work.clone());
        self.focus(Some(focus), cx);
        self.frame.unfolded.steps = step.is_some();
        // A step with nothing more to read is only brought into sight.
        self.frame.unfolded.detail = step.filter(|step| {
            let plan = self.frame.plan.as_deref();
            plan.and_then(|plan| plan_words::find(plan, step))
                .is_some_and(|(step, _)| plan_tree::has_more(step))
        });
        if key.is_some() {
            self.frame.key = key;
            self.frame.sight.request();
        }
    }

    fn keyable(&self) -> Vec<(String, Option<Act>)> {
        plan_tree::keyable(
            &self.frame.fleet,
            self.frame.plan.as_deref(),
            self.frame.focus.as_ref(),
            &self.frame.unfolded,
            &self.agents,
        )
    }

    /// Move the keyboard `by` items through what is shown, from the opened
    /// agent when it is on none; whether it moved.
    fn move_key(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let items = self.keyable();
        if items.is_empty() {
            return false;
        }
        let frame = &mut self.frame;
        let place = |key: &String| items.iter().position(|(id, _)| id == key);
        let at = frame
            .key
            .as_ref()
            .and_then(place)
            .or_else(|| place(&frame.focus.as_ref()?.author));
        let to = match at {
            Some(at) => at.saturating_add_signed(by).min(items.len() - 1),
            None if by < 0 => items.len() - 1,
            None => 0,
        };
        frame.key = Some(items[to].0.clone());
        frame.sight.request();
        cx.notify();
        true
    }

    /// Do what the item the keyboard is on does when clicked, if anything;
    /// whether it is on one.
    fn open_key(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(key) = &self.frame.key else {
            return false;
        };
        let Some((_, act)) = self.keyable().into_iter().find(|(id, _)| id == key) else {
            return false;
        };
        if let Some(act) = act {
            self.act(act, cx);
        }
        true
    }

    /// Put away what is being read, else close the agent, the keyboard
    /// staying on it. Whether there was either.
    fn out(&mut self, cx: &mut Context<Self>) -> bool {
        // One folded away, or gone from the plan, is not being read.
        let reading = self.frame.unfolded.detail.take().is_some_and(|read| {
            let mut items = self.keyable().into_iter();
            items.any(|(id, act)| id == read && matches!(act, Some(Act::Detail(..))))
        });
        if !reading {
            let Some(focus) = self.frame.focus.clone() else {
                return false;
            };
            self.focus(None, cx);
            self.frame.key = Some(focus.author);
            self.frame.sight.request();
        }
        cx.notify();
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
        let mut complete = false;
        // An unchanged read must not redraw the window.
        let changed = match read {
            Ok(read) if self.source.accepts(&read) => {
                complete = read.partial.is_none();
                self.away = false;
                if complete
                    && read.plan.is_some()
                    && read.author.as_ref() == self.frame.focus.as_ref().map(|f| &f.author)
                    && (read.closed.is_none() || read.detail.is_some())
                    && self.link_change.is_some_and(|at| number > at)
                {
                    self.link_change = None;
                }
                let asked = read.closed.clone();
                let before = self.frame.focus.clone();
                let partly = self.frame.plan.is_none();
                let mut changed = self.frame.apply(read);
                // Its steps come with the plan read whole: an agent just
                // opened may no longer fit where it was.
                if partly && self.frame.plan.is_some() && self.frame.key.is_none() {
                    self.frame.sight.request_opened();
                }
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
                // A failed read opens no plan or node later, but for one refused
                // while the profile's home is away, and those that Core doesn't
                // answer right after that, as when it restarts.
                self.away = match error {
                    Error::Away => true,
                    Error::Unreachable => self.away,
                    _ => false,
                };
                if !self.away {
                    self.reveal = None;
                    self.pending = None;
                }
                self.fail(error)
            }
        };
        cx.emit(super::lists::ListRead(complete));
        if self.again && self.shown && self.visible.get() {
            self.refresh(cx);
        }
        // A read landing while the plans are not shown is kept; showing
        // them draws it.
        if changed && self.shown && self.visible.get() {
            cx.notify();
        }
    }

    /// Note why the latest read failed; whether that changed what is shown.
    fn fail(&mut self, error: Error) -> bool {
        let error = Some(error).filter(|error| *error != Error::Away);
        std::mem::replace(&mut self.frame.error, error) != error
    }

    pub(super) fn reread(&mut self, invalidated: bool, cx: &mut Context<Self>) {
        self.again |= invalidated && self.reading;
        self.refresh(cx);
    }

    /// Read the plans now, as well as on the regular refresh.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            return;
        }
        self.again = false;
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
        self.wanted = Arc::new(());
        let going = Arc::downgrade(&self.wanted);
        let read = crate::desktop::profile_reads::owned(cx, &self.source.0, move || {
            source.read(
                focus
                    .as_ref()
                    .map(|(author, direction)| (author.as_str(), direction.as_deref())),
                &|| going.strong_count() > 0,
            )
        });
        #[cfg(test)]
        let gate = self.reply_gate.take();
        cx.spawn(async move |this, cx| {
            let read = read.await.unwrap_or(Err(Error::Unreachable));
            // Hold delivery without blocking the simulated executor's stream reader.
            #[cfg(test)]
            if let Some(gate) = gate {
                let _ = gate.await;
            }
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
            match content::plan_node(connection, author, &direction, &|| true) {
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
        match content::agent_plan(connection, author, Some(&before), &|| true) {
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
/// it, and Escape puts away what is read, then closes the agent.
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
    let content = match (frame.read, frame.error) {
        (false, None) => ui::empty_state(
            ui::empty_tile("activity", c.selected, c.muted),
            "Reading plans…",
            "",
        )
        .into_any_element(),
        (false, Some(error)) => ui::empty_state(
            ui::empty_tile("unplug", c.selected, c.muted),
            "No plans",
            error.message(),
        )
        .into_any_element(),
        (true, _) if plan_tree::groups(&frame.fleet, &pane.agents).is_empty() => ui::empty_state(
            ui::empty_tile("activity", c.selected, c.muted),
            "No agent has published a plan yet",
            "An agent's plan shows here once it publishes one: its directions, the work in \
             each and its steps, in the order it means to take them.",
        )
        .into_any_element(),
        (true, _) => div()
            .id("plans-quick")
            .debug_selector(|| "plans-quick".into())
            .flex_1()
            .min_h_0()
            .scrolls_y()
            .track_scroll(frame.sight.handle())
            .px(px(t.space.s20))
            .pb(px(t.space.s20))
            .flex()
            .flex_col()
            .child(plan_tree::fleet(&tree, cx))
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
        above(ui::notice_with(
            "unplug",
            super::selection::text(
                pane,
                &format!("{} These are the plans last read.", error.message()),
                cx,
            ),
            None,
        ))
    });
    // A link's node that is not shown in the plan, and why.
    let lost = frame.lost.map(|lost| {
        above(ui::notice_with(
            "triangle-alert",
            super::selection::text(pane, &lost.message(), cx),
            None,
        ))
    });
    // How resuming each agent went.
    let actions = pane.team_notices.iter().map(|notice| {
        let key = notice.key().to_owned();
        let dismiss = ui::icon_button(format!("plans-notice-dismiss-{key}"), "x").on_click(
            cx.listener(move |pane, _, _, cx| {
                pane.team_notices.dismiss(&key);
                cx.notify();
            }),
        );
        above(ui::notice_with(
            "activity",
            super::selection::text(pane, &notice.text, cx),
            Some(dismiss),
        ))
    });
    let actions: Vec<_> = actions.collect();
    let content = div()
        .relative()
        .flex()
        .flex_col()
        .size_full()
        .child(listing::measure(&pane.split, &cx.entity()))
        .children(stale)
        .children(lost)
        .children(pane.team_notices.boxed(actions))
        .child(div().flex_1().min_h_0().flex().flex_col().child(content));
    reports::quick_frame(
        pane,
        div().flex_shrink_0().child(plan_tree::refresh(cx)),
        content,
        cx,
    )
}

mod changes;

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod idle;

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests {
    use super::*;
    use crate::desktop::{
        agent_status::{LiveAgents, start_bound},
        views::{
            Section, TeamAgentAction, ViewPane,
            team_notices::tests::{LONGEST, SMALLEST, lines, listed, roster, silent, take},
            test_core::{
                FakeCore, FakeReply, TEST_TIMEOUT, close_window, draw_window, drive_until_request,
                open_window, test_folders, wait_until,
            },
        },
    };
    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::Snapshot;
    use gpui::{Keystroke, VisualTestContext, WindowHandle};
    use serde_json::{Value, json};
    use std::time::Duration;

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
    const STEP_SIGN: &str = "019b0d4e000001137a108b203c40d5e6";
    const STEP_RUN: &str = "019b0d4e000001147a108b203c40d5e6";
    const DIRECTION_CLOSED_FIRST_RUN: &str = "019b0d4e000001317a108b203c40d5e6";
    const WORK_GUIDED_SETUP: &str = "019b0d4e000001327a108b203c40d5e6";

    struct PlansHarness {
        core: FakeCore,
        agents: LiveAgents,
        window: WindowHandle<ViewPane>,
        visual: VisualTestContext,
    }

    impl PlansHarness {
        fn open(
            cx: &mut gpui::TestAppContext,
            label: &str,
            configure: impl FnOnce(&FakeCore),
        ) -> Self {
            Self::open_on(cx, FakeCore::start(label), configure)
        }

        fn open_on(
            cx: &mut gpui::TestAppContext,
            core: FakeCore,
            configure: impl FnOnce(&FakeCore),
        ) -> Self {
            core.route(
                "GET",
                "/api/agent-plans",
                FakeReply::raw(200, AGENT_PLANS_FIXTURE),
            );
            core.route(
                "GET",
                &format!("/api/agent-plans/{BUILDER_ID}?limit=20"),
                FakeReply::raw(200, AGENT_PLAN_FIXTURE),
            );
            core.route(
                "GET",
                &format!("/api/agent-plans/{BUILDER_ID}/nodes/{DIRECTION_CLOSED_FIRST_RUN}"),
                FakeReply::raw(200, AGENT_PLAN_NODE_FIXTURE),
            );
            core.route(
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
            core.route("GET", "/api/swarms", FakeReply::ok(json!({ "items": [] })));
            configure(&core);

            cx.executor().allow_parking();
            let connection = core.connection();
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

            let cursor = core.request_cursor();
            window
                .update(&mut visual, |pane, window, cx| {
                    pane.make_quick(cx);
                    pane.open_section(Section::Plans, window, cx);
                    pane.set_visible(true, false, cx);
                })
                .unwrap();

            drive_until_request(
                &core,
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
                core,
                agents,
                window,
                visual,
            }
        }

        fn focus_builder_plan(&mut self) {
            let path = format!("/api/agent-plans/{BUILDER_ID}?limit=20");
            let cursor = self.core.request_cursor();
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
                &self.core,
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
            drop(self.core);
        }
    }

    /// Opening and closing agents faster than Core answers leaves one read, of
    /// what is open now: the others would keep the profile's readers.
    #[gpui::test]
    fn a_read_for_an_earlier_focus_ends_with_it(cx: &mut gpui::TestAppContext) {
        let mut harness = PlansHarness::open(cx, "plans-superseded", |_| {});
        let cursor = harness.core.request_cursor();
        harness
            .window
            .update(&mut harness.visual, |pane, _, cx| {
                let plans = pane.plans.clone().expect("plans entity");
                plans.update(cx, |plans, cx| {
                    let builder = || Focus {
                        author: BUILDER_ID.into(),
                        ..Focus::default()
                    };
                    for _ in 0..4 {
                        plans.focus(Some(builder()), cx);
                        plans.focus(None, cx);
                    }
                    plans.focus(Some(builder()), cx);
                });
            })
            .unwrap();
        wait_until(
            &mut harness.visual,
            harness.window,
            TEST_TIMEOUT,
            |pane, cx| {
                let plans = pane.plans.as_ref().unwrap().read(cx);
                plans.frame.plan.is_some() && !plans.reading
            },
        );
        harness.visual.run_until_parked();
        let asked = harness.core.requests().split_off(cursor);
        let fleets = asked.iter().filter(|r| r.path == "/api/agent-plans");
        assert_eq!(fleets.count(), 1);
        harness.finish();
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

    #[test]
    fn an_older_page_holding_the_direction_kept_in_sight_does_not_list_it_twice() {
        let mut plan: Plan = serde_json::from_str(AGENT_PLAN_FIXTURE).unwrap();
        plan.closed.older = Some("c1".into());
        let page = plan.closed.items.clone();
        let mut frame = Frame {
            plan: Some(Arc::new(plan)),
            ..Frame::default()
        };
        assert!(frame.add_older(BUILDER_ID, "c1".into(), page.clone(), None));
        assert_eq!(frame.plan.unwrap().closed.items.len(), page.len());
    }

    #[gpui::test]
    fn a_link_to_a_step_with_nothing_to_read_puts_the_keyboard_on_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut h = PlansHarness::open(cx, "plans-bare-step", |_| {});
        h.focus_builder_plan();
        let update = |h: &mut PlansHarness, run: &dyn Fn(&mut Plans, &mut Context<Plans>)| {
            h.window
                .update(&mut h.visual, |pane, _, cx| {
                    pane.plans
                        .clone()
                        .unwrap()
                        .update(cx, |plans, cx| run(plans, cx));
                })
                .unwrap();
            draw_window(&mut h.visual);
        };
        update(&mut h, &|plans, cx| {
            plans.go_to(BUILDER_ID.into(), STEP_RUN.into(), cx);
            let node = plans.frame.plan.as_deref().unwrap();
            assert!(!plan_tree::has_more(
                plan_words::find(node, STEP_RUN).unwrap().0
            ));
            assert_eq!(plans.frame.key.as_deref(), Some(STEP_RUN));
        });
        // It goes on from there, not from the top of the agent.
        update(&mut h, &|plans, cx| {
            assert!(plans.move_key(-1, cx));
            assert_eq!(plans.frame.key.as_deref(), Some(STEP_SIGN));
        });
        // An explanation no longer listed does not take Escape.
        update(&mut h, &|plans, cx| {
            plans.frame.unfolded.detail = Some("gone".into());
            assert!(plans.out(cx));
            assert_eq!(plans.frame.focus, None);
        });
        h.finish();
    }

    /// A link followed while the home is away opens with the next good read, over
    /// Core's restart too. After any other failure the person asks again.
    #[gpui::test]
    fn a_link_followed_while_the_home_is_away_opens_once_it_is_back(cx: &mut gpui::TestAppContext) {
        let mut h = PlansHarness::open(cx, "plans-link-moves", |_| {});
        let failed = |h: &mut PlansHarness, errors: &[Error]| {
            let kept = h.window.update(&mut h.visual, |pane, _, cx| {
                let plans = pane.plans.clone().unwrap();
                plans.update(cx, |plans, cx| {
                    plans.frame.read = false;
                    plans.reveal(BUILDER_ID.into(), Some(STEP_RUN.into()), cx);
                    for error in errors {
                        plans.asked += 1;
                        plans.receive(plans.asked, Err(*error), cx);
                    }
                    plans.reveal.is_some()
                })
            });
            kept.unwrap()
        };
        assert!(!failed(&mut h, &[Error::Unreachable]));
        assert!(!failed(&mut h, &[Error::Away, Error::Unavailable]));
        assert!(failed(&mut h, &[Error::Away, Error::Unreachable]));
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                let plans = pane.plans.clone().unwrap();
                plans.update(cx, |plans, cx| plans.refresh(cx));
            })
            .unwrap();
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, cx| {
            let plans = pane.plans.as_ref().unwrap().read(cx);
            plans.frame.key.as_deref() == Some(STEP_RUN)
        });
        h.finish();
    }

    #[gpui::test]
    fn focusing_a_finished_direction_fetches_node_detail_with_work(cx: &mut gpui::TestAppContext) {
        let mut h = PlansHarness::open(cx, "plans-closed-node", |_| {});
        h.focus_builder_plan();

        let node_path = format!("/api/agent-plans/{BUILDER_ID}/nodes/{DIRECTION_CLOSED_FIRST_RUN}");
        let cursor = h.core.request_cursor();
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
            &h.core,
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
        let mut h = PlansHarness::open(cx, "plans-older-link", |core| {
            core.route(
                "GET",
                &format!("/api/agent-plans/{BUILDER_ID}?limit=20"),
                FakeReply::ok(&first),
            );
            core.route(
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
    fn the_keyboard_reads_a_step_and_escape_puts_it_away_then_closes_the_agent(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut h = PlansHarness::open(cx, "plans-keys", |_| {});
        h.focus_builder_plan();
        let press = |h: &mut PlansHarness, key: &str| {
            let key = Keystroke::parse(key).unwrap();
            h.window
                .update(&mut h.visual, |pane, window, cx| {
                    assert!(pane.key(&key, window, cx));
                })
                .unwrap();
            draw_window(&mut h.visual);
        };
        let read = |h: &PlansHarness| {
            h.window
                .read_with(&h.visual, |pane, cx| {
                    let frame = &pane.plans.as_ref().unwrap().read(cx).frame;
                    let focus = frame.focus.clone();
                    (frame.key.clone(), frame.unfolded.detail.clone(), focus)
                })
                .unwrap()
        };

        // From the opened agent, down past the plan's own explanation,
        // through its direction and the work it is on, into that work's steps.
        for on in ["\0why", DIRECTION_RELEASE, WORK_INSTALLER, STEP_BUILD] {
            press(&mut h, "down");
            assert_eq!(read(&h).0.as_deref(), Some(on));
        }
        // Reading a step holds the work it is in.
        press(&mut h, "enter");
        let at = Focus {
            author: BUILDER_ID.into(),
            direction: Some(DIRECTION_RELEASE.into()),
            work: Some(WORK_INSTALLER.into()),
        };
        assert_eq!(
            read(&h),
            (Some(STEP_BUILD.into()), Some(STEP_BUILD.into()), Some(at))
        );

        press(&mut h, "escape");
        let (_, detail, focus) = read(&h);
        assert_eq!(detail, None);
        assert!(focus.is_some());
        press(&mut h, "escape");
        assert_eq!(read(&h), (Some(BUILDER_ID.into()), None, None));

        h.finish();
    }

    #[gpui::test]
    fn partial_plan_read_failure_keeps_retained_fleet_with_unavailable_error(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut h = PlansHarness::open(cx, "plans-partial-err", |core| {
            core.route(
                "GET",
                &format!("/api/agent-plans/{BUILDER_ID}?limit=20"),
                FakeReply::raw(500, ""),
            );
        });

        let path = format!("/api/agent-plans/{BUILDER_ID}?limit=20");
        let cursor = h.core.request_cursor();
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

        drive_until_request(&h.core, &mut h.visual, cursor, "GET", &path, TEST_TIMEOUT);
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
    fn plans_stay_without_an_error_while_the_home_moves(cx: &mut gpui::TestAppContext) {
        let mut h = PlansHarness::open(cx, "plans-home-moves", |_| {});
        let read = |h: &mut PlansHarness| {
            h.window
                .update(&mut h.visual, |pane, _, cx| {
                    let plans = pane.plans.clone().expect("plans entity");
                    plans.update(cx, |plans, cx| plans.refresh(cx));
                })
                .unwrap();
            wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, cx| {
                !pane.plans.as_ref().unwrap().read(cx).reading
            });
            h.window
                .read_with(&h.visual, |pane, cx| {
                    let frame = &pane.plans.as_ref().unwrap().read(cx).frame;
                    (frame.fleet.plans.len(), frame.error)
                })
                .unwrap()
        };
        h.core
            .route("GET", "/api/agent-plans", FakeReply::raw(500, ""));
        assert_eq!(read(&mut h), (2, Some(Error::Unavailable)));
        // What failed before the home went away is not said beside the line.
        h.core.set_away(true);
        assert_eq!(read(&mut h), (2, None));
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
    fn an_agent_low_in_a_long_fleet_opens_and_closes_where_it_is(cx: &mut gpui::TestAppContext) {
        let target = 19;
        let fleet = fleet_plans_json(22);
        let plan = fleet["plans"][target].clone();
        let author = plan["author_id"].as_str().unwrap().to_owned();
        let path = format!("/api/agent-plans/{author}?limit=20");
        let mut h = PlansHarness::open(cx, "plans-scroll", |core| {
            core.route("GET", "/api/agent-plans", FakeReply::ok(fleet));
            core.route("GET", &path, FakeReply::ok(plan));
        });
        h.visual.simulate_resize(gpui::size(px(900.0), px(480.0)));
        draw_window(&mut h.visual);

        let offset = |h: &PlansHarness| {
            h.window
                .read_with(&h.visual, |pane, cx| {
                    let handle = pane.plans.as_ref().unwrap().read(cx).frame.sight.handle();
                    (handle.offset().y, handle.max_offset().y)
                })
                .unwrap()
        };
        let focus = |h: &mut PlansHarness, focus: Option<Focus>| {
            h.window
                .update(&mut h.visual, |pane, _, cx| {
                    let plans = pane.plans.clone().unwrap();
                    plans.update(cx, |plans, cx| plans.focus(focus, cx));
                })
                .unwrap();
            for _ in 0..3 {
                draw_window(&mut h.visual);
            }
        };
        h.window
            .read_with(&h.visual, |pane, cx| {
                let handle = pane.plans.as_ref().unwrap().read(cx).frame.sight.handle();
                handle.set_offset(gpui::point(px(0.), -handle.max_offset().y));
            })
            .unwrap();
        draw_window(&mut h.visual);
        let (before, most) = offset(&h);
        assert!(most > px(200.), "the fleet must not fit: {most:?}");

        let cursor = h.core.request_cursor();
        let opened = Focus {
            author,
            ..Focus::default()
        };
        focus(&mut h, Some(opened));
        drive_until_request(&h.core, &mut h.visual, cursor, "GET", &path, TEST_TIMEOUT);
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, cx| {
            let plans = pane.plans.as_ref().unwrap().read(cx);
            plans.frame.plan.is_some()
        });
        for _ in 0..3 {
            draw_window(&mut h.visual);
        }
        // It scrolls on only as far as the opened agent needs.
        assert!(offset(&h).0 <= before, "opening must not scroll back up");

        focus(&mut h, None);
        assert_eq!(offset(&h), (before, most));
        h.finish();
    }

    /// Its name can be another agent's by the press.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn resume_names_the_agent_whose_plan_it_is(cx: &mut gpui::TestAppContext) {
        const AUTHOR: &str = "019a7b201f007a528b136c4d2e9f0001";
        const OTHER: &str = "019a7b201f007a528b136c4d2e9f0a99";
        let listed_as = |id| json!({ "items": [listed("agent-00", id, "offline")] });
        let listing = ["agent_start_restart_registration_v1"];
        let core = FakeCore::start_listing("plans-names", &listing);
        let mut h = PlansHarness::open_on(cx, core, |core| {
            let plans = FakeReply::ok(fleet_plans_json(1));
            core.route("GET", "/api/agent-plans", plans);
            core.route("GET", "/api/agents", FakeReply::ok(listed_as(AUTHOR)));
        });
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            pane.agents.registration_id("agent-00").is_some()
        });
        h.agents.stop_updates();
        draw_window(&mut h.visual);

        let resume = h.visual.debug_bounds("plans-row-action");
        let at = resume.expect("Resume").center();
        let mut other = Snapshot::default();
        other.update(listed_as(OTHER).to_string().as_bytes());
        let cursor = h.core.request_cursor();
        let agents = h.agents.clone();
        crate::desktop::tests::click_around(&mut h.visual, at, || {
            agents.update(other);
            assert_eq!(agents.registration_id("agent-00").as_deref(), Some(OTHER));
        });
        let path = "/api/agents/agent-00/start";
        let sent = h.core.wait_for_request(cursor, "POST", path).json();
        assert_eq!(sent["expected_registration_id"], AUTHOR);
        h.finish();
    }

    /// Another agent can have the name by the time it is answered.
    #[gpui::test]
    fn what_a_resume_left_goes_with_the_agent_that_had_the_name(cx: &mut gpui::TestAppContext) {
        const REFUSED: &str = "builder has no saved conversation.";
        const OTHER_ID: &str = "019a7b201f007a528b136c4d2e9f0a99";
        let agent = listed("builder", BUILDER_ID, "offline");
        let list = json!({ "items": [&agent] });
        let mut h = PlansHarness::open(cx, "plans-notice", |core| {
            core.route("GET", "/api/agents", FakeReply::ok(list));
            let refused = FakeReply::refused(409, "start_refused", REFUSED);
            core.route("POST", "/api/agents/builder/start", refused);
        });
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            pane.agents.registration_id("builder").is_some()
        });
        h.agents.stop_updates();
        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                let resume = TeamAgentAction::Start { resume: true };
                pane.run_team_action("builder".into(), None, resume, cx);
            })
            .unwrap();
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            !pane.team_actions_in_flight.contains("builder")
        });
        let request = h
            .core
            .wait_for_request(cursor, "POST", "/api/agents/builder/start");
        assert_eq!(request.json(), json!({ "resume": true, "wait": true }));
        draw_window(&mut h.visual);

        let other = listed("builder", OTHER_ID, "offline");
        for (agent, expected) in [(agent, vec![REFUSED]), (other, vec![])] {
            h.window
                .update(&mut h.visual, |pane, _, cx| {
                    take(pane, roster(std::time::Instant::now(), &[agent]), cx);
                })
                .unwrap();
            let says = h.window.read_with(&h.visual, |pane, _| lines(pane));
            assert_eq!(says.unwrap(), expected);
        }
        h.finish();
    }

    /// Even the longest line leaves the plans half of the smallest view.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn what_a_resume_left_leaves_the_plans_their_room(cx: &mut gpui::TestAppContext) {
        let list = json!({ "items": [listed("builder", BUILDER_ID, "offline")] });
        let mut h = PlansHarness::open(cx, "plans-notice-room", |core| {
            core.route("GET", "/api/agents", FakeReply::ok(list));
            let refused = FakeReply::refused(409, "start_refused", LONGEST);
            core.route("POST", "/api/agents/builder/start", refused);
        });
        h.visual.simulate_resize(SMALLEST);
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                let resume = TeamAgentAction::Start { resume: true };
                pane.run_team_action("builder".into(), None, resume, cx);
            })
            .unwrap();
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            !pane.team_actions_in_flight.contains("builder")
        });
        draw_window(&mut h.visual);

        let plans = h.visual.debug_bounds("plans-quick").unwrap();
        let room = (SMALLEST.height - px(tokens().size.quick_header)) / 2.;
        assert!(plans.size.height >= room, "{plans:?}");
        h.finish();
    }

    /// The only row of `fleet`, in the smallest quick view after the read `agents`: its
    /// name and `action` stand in one line, and the work and `since` below, in its width.
    fn stands_in_the_smallest_view(
        label: &str,
        fleet: Value,
        agents: Snapshot,
        (action, since): (bool, bool),
        cx: &mut gpui::TestAppContext,
    ) {
        let mut h = PlansHarness::open(cx, label, |core| {
            core.route("GET", "/api/agent-plans", FakeReply::ok(fleet));
        });
        h.agents.stop_updates();
        h.visual.simulate_resize(SMALLEST);
        h.window
            .update(&mut h.visual, |pane, _, cx| take(pane, agents, cx))
            .unwrap();
        // The width it has is known one frame later.
        for _ in 0..3 {
            draw_window(&mut h.visual);
        }

        let mut at = |part| h.visual.debug_bounds(part);
        let (row, name) = (at("plans-row").unwrap(), at("plans-row-name").unwrap());
        let work = at("plans-row-work").unwrap();
        // The letters of "orchestrator", each 0.6 of the text's size here.
        let usual = px(12. * 0.6 * tokens().text.row_selected.size);
        assert!(name.size.width >= usual, "the name: {name:?} in {row:?}");
        assert!(work.size.width > row.size.width / 2., "{work:?} in {row:?}");
        assert!(name.bottom() <= work.top(), "{name:?} over {work:?}");
        assert_eq!(at("plans-row-action").is_some(), action);
        if let Some(action) = at("plans-row-action") {
            assert!(name.right() <= action.left() && action.right() <= row.right());
            assert!(row.top() <= action.top() && action.bottom() <= work.top());
        }
        assert_eq!(at("plans-row-since").is_some(), since);
        if let Some(since) = at("plans-row-since") {
            assert!(work.bottom() <= since.top() && since.bottom() <= row.bottom());
        }
        h.finish();
    }

    const FIRST: &str = "019a7b201f007a528b136c4d2e9f0001";

    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn a_long_waiting_name_leaves_room_for_the_title(cx: &mut gpui::TestAppContext) {
        const NAME: &str = "release_engineering_packaging_worker";
        let waits = json!([{
            "kind": "plan_node", "author_id": FIRST, "node_id": WORK_GUIDED_SETUP,
            "agent_name": NAME, "title": "Sign", "state": "open"
        }]);
        let plan = json!({
            "author_id": BUILDER_ID, "author_name": "builder", "agent_name": "builder",
            "revision_id": "019b0d4e000003017a108b203c40d5e6",
            "directions": [{
                "node_id": DIRECTION_RELEASE, "title": "Release", "state": "active",
                "shown_as": "waiting_on_agent", "work": [
                    { "node_id": WORK_INSTALLER, "title": "Package", "steps": [],
                      "shown_as": "waiting_on_agent", "waits_on": waits },
                    { "node_id": "019b0d4e000001037a108b203c40d5e6", "title": "Ship",
                      "shown_as": "waiting_on_agent", "waits_on": waits }
                ]
            }]
        });
        let mut h = PlansHarness::open(cx, "plans-wait-name", |core| {
            let fleet = json!({ "plans": [plan] });
            core.route("GET", "/api/agent-plans", FakeReply::ok(fleet));
            let path = format!("/api/agent-plans/{BUILDER_ID}?limit=20");
            core.route("GET", &path, FakeReply::ok(plan));
        });
        // The smallest width, tall enough to see both items in the open plan.
        h.visual
            .simulate_resize(gpui::size(SMALLEST.width, px(700.)));
        h.focus_builder_plan();
        let row = h.visual.debug_bounds("plans-row-work").unwrap();
        let parts = h
            .window
            .read_with(&h.visual, |pane, _| {
                let selection = pane.selection.borrow();
                let texts = selection.texts();
                // The agent's row, the chosen item's link and the other item's row.
                [
                    format!("Waits on {NAME}"),
                    "Sign".into(),
                    format!("Waits on {NAME} · Sign ›"),
                    "Ship".into(),
                    format!("waits on {NAME}"),
                ]
                .map(|text| {
                    let at = texts
                        .iter()
                        .position(|s| s == &text)
                        .and_then(|i| selection.painted_at(i));
                    (text, at)
                })
            })
            .unwrap();
        // Even the smaller type needs this much room for "Sign".
        let least = px(4. * 0.6 * tokens().text.status.size);
        for (text, at) in &parts {
            assert!(
                at.is_some_and(|at| at.left() >= row.left()
                    && at.right() <= row.right()
                    && at.size.width >= least),
                "{text} outside the work column {row:?}: {parts:?}"
            );
        }
        for (text, at) in [&parts[0], &parts[4]] {
            h.visual
                .simulate_mouse_move(at.unwrap().center(), None, gpui::Modifiers::none());
            h.visual
                .executor()
                .advance_clock(Duration::from_millis(500));
            draw_window(&mut h.visual);
            assert!(h.visual.debug_bounds(NAME).is_some(), "no tip for {text}");
        }
        h.finish();
    }

    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn a_stopped_agents_name_and_resume_stay_in_the_smallest_view(cx: &mut gpui::TestAppContext) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let mut agent = listed("agent-00", FIRST, "offline");
        agent["state_since"] = json!(now.unwrap().as_secs_f64() - 7200.);
        let agents = roster(std::time::Instant::now(), &[agent]);
        let shows = (true, true);
        stands_in_the_smallest_view("plans-row-stopped", fleet_plans_json(1), agents, shows, cx);
    }

    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn an_agents_name_and_decide_stay_in_the_smallest_view(cx: &mut gpui::TestAppContext) {
        let mut fleet = fleet_plans_json(1);
        let direction = &mut fleet["plans"][0]["directions"][0];
        direction["shown_as"] = "waiting_on_you".into();
        direction["waits_on"] = json!([{
            "kind": "decision", "decision_id": "019b0d4e000004017a108b203c40d5e6",
            "title": "Resume the paused builds tonight?", "state": "open"
        }]);
        let agent = listed("agent-00", FIRST, "idle");
        let agents = roster(std::time::Instant::now(), &[agent]);
        stands_in_the_smallest_view("plans-row-decide", fleet, agents, (true, false), cx);
    }

    /// The words about its machine are longer than any time.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn a_silent_agents_name_stays_in_the_smallest_view(cx: &mut gpui::TestAppContext) {
        let agents = silent("agent-00", FIRST, std::time::Instant::now());
        let shows = (false, true);
        stands_in_the_smallest_view("plans-row-silent", fleet_plans_json(1), agents, shows, cx);
    }
}
