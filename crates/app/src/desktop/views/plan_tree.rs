//! Agent plans in Plans: the agents grouped by how each is, a card a group,
//! one row each with the work it is on, what it does now or waits on under
//! it, and its work on a track; one opens in its place. An opened agent
//! shows one direction: its finished work folded, the rest as rows, and the
//! steps of the chosen one. A direction, the chosen work item or a step
//! opens into what its agent wrote about it, one at a time.

use agent_interface_roster::views::agent_plans::{
    Dependency, DependencyState, Fleet, Node, On, Plan, Shown,
};
use gpui::{AnyElement, Context, Div, SharedString, Stateful, div, prelude::*, px};

use super::{
    TeamAgentAction, ViewPane,
    plan_words::{self, Group, Place},
    selection::{row_text, text as selectable},
};
use crate::desktop::{
    agent_status::{AgentState, LiveAgents, Status},
    components as ui,
    design::{colors, tokens},
};

/// The agent opened, and the direction and work item chosen in it; where
/// none is chosen, it shows what the agent is on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Focus {
    pub author: String,
    pub direction: Option<String>,
    pub work: Option<String>,
}

impl Focus {
    pub(super) fn of(place: Place) -> Self {
        Self {
            author: place.author_id,
            direction: Some(place.direction),
            work: place.work,
        }
    }

    /// The direction it shows of `plan`: the one chosen, else the current one.
    pub(super) fn direction_in<'a>(&self, plan: &'a Plan) -> Option<&'a Node> {
        match &self.direction {
            Some(id) => plan
                .directions
                .iter()
                .chain(&plan.closed.items)
                .find(|direction| &direction.node_id == id),
            None => plan_words::current_direction(plan),
        }
    }
}

/// What the person has unfolded in the opened agent.
#[derive(Clone, Debug, Default)]
pub(super) struct Unfolded {
    /// The node whose explanation is read, or [`WHY`] for the plan's own.
    pub detail: Option<String>,
    /// The shown direction's finished work.
    pub finished: bool,
    /// The chosen work item's finished steps, where they are many.
    pub steps: bool,
    /// The plan's other open directions.
    pub others: bool,
    /// Its finished directions.
    pub earlier: bool,
}

/// The plan's own explanation, in the place of a node's ID.
const WHY: &str = "\0why";

/// The focus kept to what the plans still hold: an agent gone from the fleet
/// goes back to the fleet, a direction or work item gone to the level above.
/// Judged by the plan read whole, which holds finished directions; until it
/// is read, only an agent gone is.
pub(super) fn kept(mut focus: Focus, fleet: &Fleet, plan: Option<&Plan>) -> Option<Focus> {
    if !fleet
        .plans
        .iter()
        .any(|plan| plan.author_id == focus.author)
    {
        return None;
    }
    let Some(plan) = plan.filter(|plan| plan.author_id == focus.author) else {
        return Some(focus);
    };
    let place = |id: &Option<String>| {
        id.as_deref()
            .and_then(|id| plan_words::find(plan, id))
            .map(|(_, place)| place)
    };
    if !place(&focus.direction).is_some_and(|place| place.work.is_none()) {
        focus.direction = None;
        focus.work = None;
        return Some(focus);
    }
    // A finished direction read without its work cannot say its work is
    // gone: it keeps the focus until its work is read.
    if plan
        .closed
        .items
        .iter()
        .any(|d| Some(&d.node_id) == focus.direction.as_ref() && d.work.is_none())
    {
        return Some(focus);
    }
    let work = place(&focus.work);
    if !work.is_some_and(|place| {
        place.work == focus.work && Some(&place.direction) == focus.direction.as_ref()
    }) {
        focus.work = None;
    }
    Some(focus)
}

/// A part of an opened agent that folds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fold {
    Finished,
    Steps,
    Others,
    Earlier,
}

/// What choosing something in the plans does, by pointer or keyboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Act {
    /// Open an agent, or choose a direction or work item in it.
    Open(Focus),
    Close,
    /// Read what is written about a node of the opened agent, or put it away.
    Detail(Focus, String),
    Fold(Fold),
    /// Read older finished directions.
    Older,
}

/// One line of an opened agent.
enum Line<'a> {
    Direction(&'a Node),
    /// Said of what has nothing below it, under the chosen work item or not.
    Note(String, bool),
    Fold(Fold, String, bool),
    /// A work item, and whether it is the chosen one.
    Work(&'a Node, bool),
    Step(&'a Node),
    /// Another direction of the plan.
    Other(&'a Node),
    Older,
    /// The plan's own explanation.
    Why,
}

impl Line<'_> {
    /// What the keyboard finds it by and what choosing it does, if anything,
    /// with `at` the direction and work item shown.
    fn key(&self, at: &Focus) -> Option<(String, Option<Act>)> {
        let detail = |id: &str| Some(Act::Detail(at.clone(), id.to_owned()));
        let read = |node: &Node| has_more(node).then(|| detail(&node.node_id)).flatten();
        let direction = || Focus {
            work: None,
            ..at.clone()
        };
        Some(match self {
            Self::Direction(node) | Self::Work(node, true) | Self::Step(node) => {
                (node.node_id.clone(), read(node))
            }
            Self::Work(node, false) => (
                node.node_id.clone(),
                Some(Act::Open(Focus {
                    work: Some(node.node_id.clone()),
                    ..direction()
                })),
            ),
            Self::Other(node) => (
                node.node_id.clone(),
                Some(Act::Open(Focus {
                    direction: Some(node.node_id.clone()),
                    ..direction()
                })),
            ),
            Self::Fold(fold, ..) => (format!("\0{fold:?}"), Some(Act::Fold(*fold))),
            Self::Older => ("\0older".into(), Some(Act::Older)),
            Self::Why => (WHY.into(), detail(WHY)),
            Self::Note(..) => return None,
        })
    }
}

/// Whether there is more to read about `node` than its title.
pub(super) fn has_more(node: &Node) -> bool {
    !(node.summary.is_empty()
        && node.why.is_empty()
        && node.note.is_empty()
        && node.links.is_empty()
        && node.references.is_empty()
        && open(&node.unblocks).next().is_none())
}

/// The dependencies that still hold.
fn open(dependencies: &[Dependency]) -> impl Iterator<Item = &Dependency> {
    dependencies
        .iter()
        .filter(|dependency| dependency.state == DependencyState::Open)
}

/// The work item chosen in `direction`, else the one its agent is on.
fn chosen<'a>(focus: &Focus, direction: &'a Node) -> Option<&'a Node> {
    match &focus.work {
        Some(id) => direction.below().iter().find(|work| &work.node_id == id),
        None => plan_words::current(direction.below()),
    }
}

/// Whether the direction shown has its finished work listed.
fn shows_finished(unfolded: &Unfolded, direction: &Node, chosen: Option<&Node>) -> bool {
    unfolded.finished
        || direction.shown_as.closed()
        || chosen.is_some_and(|work| work.shown_as.closed())
}

/// The most finished steps an open work item lists before it folds them.
const STEPS_LISTED: usize = 3;

/// An opened agent's lines, in order, and the focus they were drawn at.
fn lines<'a>(plan: &'a Plan, focus: &Focus, unfolded: &Unfolded) -> (Vec<Line<'a>>, Focus) {
    let direction = focus.direction_in(plan);
    let mut at = Focus {
        author: plan.author_id.clone(),
        ..Focus::default()
    };
    let mut lines = Vec::new();
    if !plan.why.is_empty() {
        lines.push(Line::Why);
    }
    if let Some(direction) = direction {
        let chosen = chosen(focus, direction);
        at.direction = Some(direction.node_id.clone());
        at.work = chosen.map(|work| work.node_id.clone());
        lines.push(Line::Direction(direction));
        let (finished, remaining): (Vec<&Node>, Vec<&Node>) = direction
            .below()
            .iter()
            .partition(|work| work.shown_as.closed());
        let listed = shows_finished(unfolded, direction, chosen);
        if !finished.is_empty() && !direction.shown_as.closed() {
            lines.push(Line::Fold(Fold::Finished, ended(&finished), listed));
        }
        for work in finished.into_iter().filter(|_| listed).chain(remaining) {
            let on = chosen.is_some_and(|chosen| chosen.node_id == work.node_id);
            lines.push(Line::Work(work, on));
            if !on {
                continue;
            }
            match &work.steps {
                // The fleet's copy, until the plan is read whole.
                None => lines.push(Line::Note("Reading its steps…".into(), true)),
                Some(steps) if steps.is_empty() => {
                    lines.push(Line::Note(unplanned(work, "No steps written yet."), true));
                }
                Some(steps) => {
                    let (finished, remaining): (Vec<&Node>, Vec<&Node>) =
                        steps.iter().partition(|step| step.shown_as.closed());
                    let many = finished.len() > STEPS_LISTED && !work.shown_as.closed();
                    let listed = !many || unfolded.steps;
                    if many {
                        lines.push(Line::Fold(Fold::Steps, ended(&finished), listed));
                    }
                    let finished = finished.into_iter().filter(|_| listed);
                    lines.extend(finished.chain(remaining).map(Line::Step));
                }
            }
        }
        if direction.below().is_empty() {
            let note = if direction.shown_as.closed() && direction.work.is_none() {
                "Reading its work…".into()
            } else {
                unplanned(direction, "No work written under it yet.")
            };
            lines.push(Line::Note(note, false));
        }
    }
    let other = |node: &&Node| direction.is_none_or(|shown| shown.node_id != node.node_id);
    let others: Vec<&Node> = plan.directions.iter().filter(other).collect();
    if !others.is_empty() {
        let label = match (others.len(), direction) {
            (1, Some(_)) => "1 more direction".to_owned(),
            (n, Some(_)) => format!("{n} more directions"),
            (1, None) => "1 open direction".to_owned(),
            (n, None) => format!("{n} open directions"),
        };
        lines.push(Line::Fold(Fold::Others, label, unfolded.others));
        lines.extend(
            others
                .into_iter()
                .filter(|_| unfolded.others)
                .map(Line::Other),
        );
    }
    if plan.closed.count > 0 {
        let label = match plan.closed.count {
            1 => "1 finished direction".to_owned(),
            n => format!("{n} finished directions"),
        };
        lines.push(Line::Fold(Fold::Earlier, label, unfolded.earlier));
        if unfolded.earlier {
            lines.extend(plan.closed.items.iter().filter(other).map(Line::Other));
            if plan.closed.older.is_some() {
                lines.push(Line::Older);
            }
        }
    }
    (lines, at)
}

/// A remembered detail can be hidden by folding its containing work.
pub(super) fn detail_visible(plan: &Plan, focus: &Focus, unfolded: &Unfolded, id: &str) -> bool {
    lines(plan, focus, unfolded).0.iter().any(|line| {
        matches!(line,
            Line::Direction(n) | Line::Work(n, true) | Line::Step(n) if n.node_id == id
        )
    })
}

/// "9 finished", with how many were dropped.
fn ended(closed: &[&Node]) -> String {
    let dropped = closed
        .iter()
        .filter(|node| node.shown_as == Shown::Dropped)
        .count();
    match (closed.len() - dropped, dropped) {
        (done, 0) => format!("{done} finished"),
        (0, dropped) => format!("{dropped} dropped"),
        (done, dropped) => format!("{done} finished, {dropped} dropped"),
    }
}

/// What is said of a node with nothing below it.
fn unplanned(node: &Node, open: &str) -> String {
    if node.shown_as.closed() {
        "It was closed with nothing written under it.".into()
    } else if node.outline_note.is_empty() {
        open.into()
    } else {
        node.outline_note.clone()
    }
}

/// How the agent whose plan this is does; none once it is no longer
/// registered, also when another agent has its name.
fn status(plan: &Plan, agents: &LiveAgents) -> Option<std::rc::Rc<Status>> {
    let name = plan.agent_name.as_deref()?;
    agents
        .registration_id(name)
        .is_none_or(|id| id == plan.author_id)
        .then(|| agents.known(name))
}

/// The plans in the groups they are drawn in, each in the fleet's order. A
/// swarm's agents are in none: they last as long as one task.
pub(super) fn groups<'a>(fleet: &'a Fleet, agents: &LiveAgents) -> Vec<(Group, Vec<&'a Plan>)> {
    let mut groups: Vec<(Group, Vec<&Plan>)> = Group::ALL.map(|group| (group, Vec::new())).into();
    for plan in &fleet.plans {
        if agents.is_swarm_agent(&plan.author_id) {
            continue;
        }
        let group = plan_words::group(plan, status(plan, agents).as_deref());
        if let Some((_, plans)) = groups.iter_mut().find(|(of, _)| *of == group) {
            plans.push(plan);
        }
    }
    groups.retain(|(_, plans)| !plans.is_empty());
    groups
}

/// What the keyboard moves through, as drawn, and what Enter does on each,
/// if anything.
pub(super) fn keyable(
    fleet: &Fleet,
    whole: Option<&Plan>,
    focus: Option<&Focus>,
    unfolded: &Unfolded,
    agents: &LiveAgents,
) -> Vec<(String, Option<Act>)> {
    let mut keys = Vec::new();
    for (_, plans) in groups(fleet, agents) {
        for plan in plans {
            let Some(focus) = focus.filter(|focus| focus.author == plan.author_id) else {
                keys.push((plan.author_id.clone(), Some(opens(plan))));
                continue;
            };
            keys.push((plan.author_id.clone(), Some(Act::Close)));
            let plan = whole
                .filter(|whole| whole.author_id == plan.author_id)
                .unwrap_or(plan);
            let (lines, at) = lines(plan, focus, unfolded);
            keys.extend(lines.iter().filter_map(|line| line.key(&at)));
        }
    }
    keys
}

/// Opens an agent on what it is on.
fn opens(plan: &Plan) -> Act {
    Act::Open(Focus {
        author: plan.author_id.clone(),
        ..Focus::default()
    })
}

/// What the section shows of agent plans.
pub(super) struct Tree<'a> {
    /// The pane drawing them, whose selection their prose joins.
    pub pane: &'a ViewPane,
    pub fleet: &'a Fleet,
    /// The opened agent's plan, read whole.
    pub plan: Option<&'a Plan>,
    pub focus: Option<&'a Focus>,
    pub unfolded: &'a Unfolded,
    /// The item the keyboard is on.
    pub key: Option<&'a str>,
    /// Keeps that item in sight.
    pub sight: &'a super::listing::Reveal,
}

/// Do `act` when clicked, not when its words were dragged over to select.
fn act(
    act: Act,
) -> impl Fn(&mut ViewPane, &gpui::ClickEvent, &mut gpui::Window, &mut Context<ViewPane>) {
    move |pane, event, _, cx| {
        cx.stop_propagation();
        if pane.selection.borrow().dragged(event) {
            return;
        }
        if let Some(plans) = &pane.plans {
            let act = act.clone();
            plans.update(cx, |plans, cx| plans.press(act, cx));
        }
    }
}

/// Go to a node of an agent's plan, by its ID: found in the fleet, or once
/// its plan is read whole, as a step is.
fn go_to(
    author: String,
    node: String,
) -> impl Fn(&mut ViewPane, &gpui::ClickEvent, &mut gpui::Window, &mut Context<ViewPane>) {
    move |pane, event, _, cx| {
        cx.stop_propagation();
        if pane.selection.borrow().dragged(event) {
            return;
        }
        if let Some(plans) = &pane.plans {
            let (author, node) = (author.clone(), node.clone());
            plans.update(cx, |plans, cx| plans.go_to(author, node, cx));
        }
    }
}

/// Open `decision` in Decisions.
fn decide(
    decision: String,
) -> impl Fn(&mut ViewPane, &gpui::ClickEvent, &mut gpui::Window, &mut Context<ViewPane>) {
    // Plans stays on what it shows: Decisions is a quick view of its own.
    move |pane, event, _, cx| {
        cx.stop_propagation();
        if pane.selection.borrow().dragged(event) {
            return;
        }
        cx.emit(super::ViewEvent::Decide(Some(decision.clone())));
    }
}

/// Reads the plans again.
pub(super) fn refresh(cx: &mut Context<ViewPane>) -> Stateful<Div> {
    ui::icon_button("plans-refresh", "refresh-cw").on_click(cx.listener(|pane, _, _, cx| {
        if let Some(plans) = &pane.plans {
            plans.update(cx, |plans, cx| plans.reread(true, cx));
        }
    }))
}

/// Every agent in its group, a card a group, the one in focus opened in
/// its place.
pub(super) fn fleet(tree: &Tree<'_>, cx: &mut Context<ViewPane>) -> Div {
    let (t, c) = (tokens(), colors());
    let mut column = div().flex().flex_col();
    for (group, plans) in groups(tree.fleet, &tree.pane.agents) {
        column = column.child(
            ui::reader_label(group.title())
                .px(px(t.space.s4))
                .pt(px(t.space.s14))
                .pb(px(t.space.s6)),
        );
        let mut card = ui::group_card();
        for (at, plan) in plans.into_iter().enumerate() {
            let focus = tree.focus.filter(|focus| focus.author == plan.author_id);
            let agent = match focus {
                Some(focus) => {
                    let whole = tree.plan.filter(|whole| whole.author_id == plan.author_id);
                    open_agent(tree, whole.unwrap_or(plan), group, focus, cx)
                }
                None => div().child(agent_row(tree, plan, group, false, cx)),
            };
            card = card.child(agent.flex_shrink_0().when(at > 0, |el| {
                el.border_t(px(t.size.hairline)).border_color(c.line)
            }));
        }
        column = column.child(card);
    }
    column
}

/// A block that answers the pointer: its ground lifts under the pointer and
/// under the keyboard's place, with no outline.
fn hit(tree: &Tree<'_>, id: impl Into<SharedString>, key: Option<&str>) -> Stateful<Div> {
    let block = div()
        .id(id.into())
        .cursor_pointer()
        .hover(|el| el.bg(colors().hover));
    match key {
        Some(key) => here(tree, block, key),
        None => block.rounded(px(tokens().radius.row)),
    }
}

/// `block` lifted and kept in sight while the keyboard is on `key`, its place.
fn here(tree: &Tree<'_>, block: Stateful<Div>, key: &str) -> Stateful<Div> {
    block
        .rounded(px(tokens().radius.row))
        .when(tree.key == Some(key), |el| {
            el.bg(colors().selected).relative().child(tree.sight.mark())
        })
}

/// One line that ends in an ellipsis.
fn one_line() -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

/// Leave room for the title beside a waiting label. Show the full name on
/// hover and keep the whole label selectable.
fn waiting_label(label: Stateful<Div>, name: String) -> Div {
    let name = SharedString::from(name);
    one_line()
        .max_w(gpui::relative(0.5))
        .flex_shrink_0()
        .child(label.tooltip(move |_, cx| {
            cx.new(|_| ui::Tip::new(name.clone()).max_width(tokens().size.plan_peek))
                .into()
        }))
}

/// An agent's row: its symbol and name, the work it is on with what it
/// does now or waits on under it, an action when it needs one, and its work
/// on a track. What its agent wrote wraps; none of it is cut. In a narrow
/// view its name and action stand alone in the first line, with the rest under
/// them, and there is no track.
fn agent_row(
    tree: &Tree<'_>,
    plan: &Plan,
    group: Group,
    opened: bool,
    cx: &mut Context<ViewPane>,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let status = status(plan, &tree.pane.agents);
    let direction = plan_words::current_direction(plan);
    let work = direction.and_then(|direction| plan_words::current(direction.below()));
    let on = match work.or(direction) {
        Some(node) => ui::text(div().text_color(c.text), &t.text.row).child(row_text(
            tree.pane,
            &node.title,
            cx,
        )),
        None => ui::text(div().text_color(c.muted), &t.text.row).child("No open direction"),
    };
    let on = on.debug_selector(|| "plans-row-work".into());
    let action = action(tree, plan, group, status.as_deref(), direction, cx)
        .map(|action| action.debug_selector(|| "plans-row-action".into()));
    let symbol = match (group, status.as_deref()) {
        (Group::NeedsYou, _) => ui::agent_symbol(AgentState::NeedsYou),
        (Group::Waiting, Some(status)) if status.waiting_on_runs().is_some() => {
            ui::waiting_symbol()
        }
        (Group::Waiting, _) => ui::symbol_slot(ui::step_dot(ui::Step::WaitsOnAgent)),
        (_, Some(status)) => ui::agent_symbol(ui::shown_state(status.state, status.stale)),
        (_, None) => ui::agent_symbol(AgentState::Offline),
    };
    let narrow = {
        let width = tree.pane.split.get();
        width > 0. && width < t.size.quick_split
    };
    let since = match group {
        Group::Stopped => plan_words::stopped(status.as_deref()),
        Group::Unknown => status.as_ref().and_then(|status| status.silence.clone()),
        _ => None,
    };
    let since = since.map(|since| {
        ui::text(
            // A machine's name can be long: the words wrap beside the work.
            div()
                .flex_shrink_0()
                .when(!narrow, |el| el.max_w(px(t.size.plan_name)))
                .text_color(c.muted),
            &t.text.status,
        )
        .debug_selector(|| "plans-row-since".into())
        .child(row_text(tree.pane, &since, cx))
    });
    let chevron = if opened {
        "chevron-down"
    } else {
        "chevron-right"
    };
    let chevron = ui::icon(chevron, t.size.icon - 2., c.muted);
    let name = ui::text(one_line().text_color(c.text), &t.text.row_selected)
        .debug_selector(|| "plans-row-name".into())
        .child(row_text(tree.pane, plan.name(), cx));
    let words = div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(t.space.s2))
        .child(on)
        .children(under(
            tree,
            plan,
            group,
            status.as_deref(),
            direction,
            work,
            cx,
        ));
    let row = hit(
        tree,
        format!("plans-row-{}", plan.author_id),
        Some(&plan.author_id),
    )
    .debug_selector(|| "plans-row".into())
    .rounded_none()
    .flex()
    .flex_shrink_0()
    .min_h(px(t.size.plan_row))
    .px(px(t.space.s14))
    .on_click(cx.listener(act(if opened { Act::Close } else { opens(plan) })));
    if narrow {
        let first = div()
            .flex()
            .items_center()
            .gap(px(t.space.s12))
            .child(symbol)
            .child(name.flex_1())
            .children(action)
            .child(chevron);
        return row
            .flex_col()
            .justify_center()
            .gap(px(t.space.s4))
            .py(px(t.space.s8))
            .child(first)
            .child(words.children(since));
    }
    row.items_center()
        .gap(px(t.space.s12))
        .child(symbol)
        .child(name.flex_basis(px(t.size.plan_name)).flex_shrink(1.))
        .child(words.flex_1().py(px(t.space.s8)))
        .children(since)
        .children(action)
        .child(track(plan, direction, work, status.as_deref(), cx))
        .child(chevron)
}

/// The line under an agent's work: the step it is on, or what it waits on,
/// after a word saying which. The words after it are its agent's.
fn under(
    tree: &Tree<'_>,
    plan: &Plan,
    group: Group,
    status: Option<&Status>,
    direction: Option<&Node>,
    work: Option<&Node>,
    cx: &mut Context<ViewPane>,
) -> Option<AnyElement> {
    let (t, c) = (tokens(), colors());
    let beside = |label: Div, said: &str| {
        ui::text(
            div()
                .flex()
                .items_start()
                .gap(px(t.space.s8))
                .text_color(c.muted),
            &t.text.status,
        )
        .child(label.text_color(c.text_2))
        .when(!said.is_empty(), |el| {
            el.child(div().min_w_0().child(row_text(tree.pane, said, cx)))
        })
    };
    let line = |word: &str, said: &str| {
        beside(
            div().flex_shrink_0().child(row_text(tree.pane, word, cx)),
            said,
        )
    };
    match group {
        Group::NeedsYou => Some(
            match direction.and_then(plan_words::decision) {
                Some((_, question)) => line("Waits on you", question),
                None if status.is_some_and(|s| s.state == AgentState::Blocked) => {
                    line("Blocked", "")
                }
                None => line("Waits on you", "in its terminal"),
            }
            .into_any_element(),
        ),
        Group::Waiting => {
            let held = [work, direction]
                .into_iter()
                .flatten()
                .find_map(|node| open(&node.waits_on).next());
            let Some(held) = held else {
                let runs = status.is_some_and(|status| status.waiting_on_runs().is_some());
                let on = if runs { "its own runs" } else { "other work" };
                return Some(line(&format!("Waits on {on}"), "").into_any_element());
            };
            let on = other(plan, held);
            let label = row_text(tree.pane, &format!("Waits on {on}"), cx);
            let line = beside(waiting_label(label, on), &held.title);
            Some(match &held.on {
                On::PlanNode {
                    author_id, node_id, ..
                } => line
                    .id(SharedString::from(format!("plans-wait-{}", plan.author_id)))
                    .cursor_pointer()
                    .hover(|el| el.underline())
                    .on_click(cx.listener(go_to(author_id.clone(), node_id.clone())))
                    .into_any_element(),
                _ => line.into_any_element(),
            })
        }
        // Its step is on now only while the agent works; else it is what
        // the agent does next.
        _ => work
            .and_then(|work| work.current_step.as_ref())
            .map(|step| {
                let word = if plan_words::working(status) {
                    "Now"
                } else {
                    "Next"
                };
                line(word, &step.title).into_any_element()
            }),
    }
}

/// Whose work `held` waits on.
fn other(plan: &Plan, held: &Dependency) -> String {
    match &held.on {
        On::PlanNode { author_id, .. } if *author_id == plan.author_id => "its own work".into(),
        On::PlanNode { agent_name, .. } => agent_name
            .clone()
            .unwrap_or_else(|| "a former agent".into()),
        _ => "other work".into(),
    }
}

/// What the person can do for an agent from its row.
fn action(
    tree: &Tree<'_>,
    plan: &Plan,
    group: Group,
    status: Option<&Status>,
    direction: Option<&Node>,
    cx: &mut Context<ViewPane>,
) -> Option<Stateful<Div>> {
    let (t, c) = (tokens(), colors());
    if group == Group::NeedsYou {
        let (decision, _) = direction.and_then(plan_words::decision)?;
        return Some(
            ui::button(
                format!("plans-decide-{}", plan.author_id),
                "Decide",
                ui::Button::Primary,
            )
            // As tall as Resume.
            .h(px(t.size.button - t.space.s4))
            .px(px(t.space.s10))
            .text_size(px(t.text.body.size))
            .bg(c.attention)
            .text_color(c.on_attention)
            .hover(|el| el.opacity(0.9))
            .on_click(cx.listener(decide(decision.to_owned()))),
        );
    }
    let name = plan.agent_name.clone()?;
    if group != Group::Stopped || status?.state != AgentState::Offline {
        return None;
    }
    let under_way = tree.pane.team_actions_in_flight.contains(&name);
    // The name can be another agent's by the press.
    let author = plan.author_id.clone();
    Some(
        ui::button_frame(
            !under_way,
            format!("plans-resume-{author}"),
            ui::Button::Quiet,
        )
        .child(if under_way { "Resuming…" } else { "Resume" })
        .on_click(cx.listener(move |pane, _, _, cx| {
            cx.stop_propagation();
            let action = TeamAgentAction::Start { resume: true };
            pane.run_team_action(name.clone(), Some(author.clone()), action, cx);
        })),
    )
}

/// The most finished work a track draws, the newest nearest Now; its line
/// runs on to the edge where there is more.
const DONE_DRAWN: usize = 9;

/// A direction's work along a line: what is finished left of Now, what is on
/// at Now, what is still to come right of it.
fn track(
    plan: &Plan,
    direction: Option<&Node>,
    work: Option<&Node>,
    status: Option<&Status>,
    cx: &mut Context<ViewPane>,
) -> Div {
    let (t, c) = (tokens(), colors());
    let working = plan_words::working(status);
    let (width, step) = (t.size.plan_track, t.space.s10);
    let now = step * DONE_DRAWN as f32 + t.space.s12;
    let height = t.size.plan_row;
    let line = |from: f32, to: f32, color: gpui::Rgba| {
        div()
            .absolute()
            .left(px(from))
            .w(px(to - from))
            .top(px((height - t.size.hairline) / 2.))
            .h(px(t.size.hairline))
            .bg(color)
    };
    let mut track = div()
        .relative()
        .flex_shrink_0()
        .w(px(width))
        .h(px(height))
        .child(
            div()
                .absolute()
                .left(px(now))
                .top_0()
                .h_full()
                .w(px(t.size.hairline))
                .bg(c.accent_soft),
        );
    let Some(direction) = direction else {
        return track;
    };
    let below = direction.below();
    let done: Vec<&Node> = below.iter().filter(|n| n.shown_as == Shown::Done).collect();
    // What is on comes first, whatever its place in the plan.
    let mut ahead: Vec<&Node> = below.iter().filter(|n| !n.shown_as.closed()).collect();
    ahead.sort_by_key(|node| {
        let on = node.shown_as == Shown::Now || node.shown_as.waits();
        (work.is_none_or(|work| work.node_id != node.node_id), !on)
    });
    let gap = t.space.s16;
    let fit = ((width - now - t.space.s8) / gap) as usize + 1;
    let mark = |node: &Node, x: f32, wide: f32, shape: Div| {
        let title = SharedString::from(node.title.clone());
        let to = Focus {
            author: plan.author_id.clone(),
            direction: Some(direction.node_id.clone()),
            work: Some(node.node_id.clone()),
        };
        div()
            .id(SharedString::from(format!("plans-mark-{}", node.node_id)))
            .absolute()
            .left(px(x - wide / 2.))
            .top_0()
            .w(px(wide))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .child(shape.rounded_full())
            .tooltip(move |_, cx| {
                cx.new(|_| ui::Tip::new(title.clone()).max_width(tokens().size.plan_peek))
                    .into()
            })
            .on_click(cx.listener(act(Act::Open(to))))
    };
    if !done.is_empty() {
        let from = if done.len() > DONE_DRAWN {
            0.
        } else {
            now - step * done.len() as f32
        };
        track = track.child(line(from, now, gpui::Rgba { a: 0.35, ..c.ok }));
    }
    if ahead.len() > 1 {
        let to = if ahead.len() > fit {
            width
        } else {
            now + gap * (ahead.len() - 1) as f32
        };
        track = track.child(line(now, to, c.faint));
    }
    for (at, node) in done.iter().rev().take(DONE_DRAWN).enumerate() {
        let dot = div().size(px(t.size.dot + 1.)).bg(c.ok);
        track = track.child(mark(node, now - step * (at + 1) as f32, step, dot));
    }
    for (at, node) in ahead.iter().take(fit).enumerate() {
        // Its own ground, so the line does not run through it.
        let shape = div()
            .bg(c.panel)
            .child(ui::step_dot(plan_words::mark(node, working)));
        track = track.child(mark(node, now + gap * at as f32, gap, shape));
    }
    track
}

/// The agent in focus, opened in its place.
fn open_agent(
    tree: &Tree<'_>,
    plan: &Plan,
    group: Group,
    focus: &Focus,
    cx: &mut Context<ViewPane>,
) -> Div {
    let t = tokens();
    let working = plan_words::working(status(plan, &tree.pane.agents).as_deref());
    let (lines, at) = lines(plan, focus, tree.unfolded);
    let mut body = div()
        .flex()
        .flex_col()
        // Its marks under the agent's name, past its symbol.
        .pl(px(t.space.s14 + t.size.agent_symbol + t.space.s4))
        .pr(px(t.space.s14))
        .pb(px(t.space.s12));
    for line in lines {
        let key = line.key(&at);
        body = body.child(draw(tree, plan, line, key, working, cx));
    }
    div()
        .relative()
        .flex()
        .flex_col()
        .child(tree.sight.mark_opened())
        .child(agent_row(tree, plan, group, true, cx))
        .child(body)
}

/// One line of an opened agent, with what is written about it under it when
/// that is being read.
fn draw(
    tree: &Tree<'_>,
    plan: &Plan,
    line: Line<'_>,
    key: Option<(String, Option<Act>)>,
    working: bool,
    cx: &mut Context<ViewPane>,
) -> Div {
    let (t, c) = (tokens(), colors());
    let reading = |id: &str| tree.unfolded.detail.as_deref() == Some(id);
    let does = key.as_ref().and_then(|(_, does)| does.clone());
    // Its words select; on a line that opens, a click still reaches it.
    let words = |text: &str| {
        if does.is_some() {
            row_text(tree.pane, text, cx)
        } else {
            selectable(tree.pane, text, cx)
        }
    };
    let faint_icon = |name| ui::icon(name, t.size.icon - 2., c.muted);
    // A line of the list: its mark, its words, and what it opens.
    let row = |id: String, chevron: Option<bool>| {
        let base = match &key {
            Some((key, Some(_))) => hit(tree, id, Some(key)),
            Some((key, None)) => here(tree, div().id(SharedString::from(id)), key),
            None => div().id(SharedString::from(id)),
        };
        let chevron = chevron.filter(|_| does.is_some()).map(|open| {
            div()
                .flex_shrink_0()
                .pt(px(t.space.s4))
                .child(faint_icon(if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                }))
        });
        (
            ui::text(
                base.flex()
                    .items_start()
                    .gap(px(t.space.s10))
                    .px(px(t.space.s8))
                    .py(px(t.space.s6)),
                &t.text.row,
            )
            .when_some(does.clone(), |el, does| el.on_click(cx.listener(act(does)))),
            chevron,
        )
    };
    let mark = |node: &Node| {
        div()
            .flex_shrink_0()
            .pt(px(t.space.s4))
            .child(ui::step_dot(plan_words::mark(node, working)))
    };
    let state = |text: String, color| {
        ui::text(
            div().flex_shrink_0().whitespace_nowrap().text_color(color),
            &t.text.status,
        )
        .child(words(&text))
    };
    // Past a line's mark, where its title starts.
    let inset = t.space.s8 + t.size.plan_dot + t.space.s10;
    let column = || div().flex().flex_col();
    // What is below a line stands behind a rule that drops from its mark:
    // work one rule in, steps two.
    let below = |levels: usize, line: Div| {
        (0..levels).fold(line, |line, _| {
            div()
                .ml(px(t.space.s8 + t.size.plan_dot / 2.))
                .pl(px(t.space.s8))
                .border_l(px(t.size.hairline))
                .border_color(c.line)
                .child(line)
        })
    };
    let done = |(done, of): (usize, usize)| state(format!("{done} of {of} done"), c.muted);
    match line {
        Line::Direction(direction) => {
            let open = reading(&direction.node_id);
            let (row, chevron) = row(format!("plans-title-{}", direction.node_id), Some(open));
            column()
                .child(
                    ui::text(row.text_color(c.text), &t.text.group_title)
                        // Level with a title a size larger.
                        .child(mark(direction).pt(px(t.space.s6)))
                        .child(div().flex_1().min_w_0().child(words(&direction.title)))
                        .children(
                            plan_words::done(direction.below())
                                .filter(|_| !direction.shown_as.closed())
                                .map(|said| done(said).pt(px(t.space.s4))),
                        )
                        .children(chevron.map(|chevron| chevron.pt(px(t.space.s6)))),
                )
                .children(open.then(|| {
                    detail(tree, direction, "WHY THESE, IN THIS ORDER", cx).ml(px(t.space.s12))
                }))
                .children(waits(tree, plan, direction, cx).map(|el| el.pl(px(t.space.s8))))
        }
        Line::Note(text, under) => below(
            if under { 2 } else { 1 },
            column().child(
                ui::text(
                    div()
                        .pl(px(t.space.s8))
                        .py(px(t.space.s4))
                        .text_color(c.muted),
                    &t.text.status,
                )
                .child(selectable(tree.pane, &text, cx)),
            ),
        ),
        Line::Fold(fold, label, open) => {
            let (row, chevron) = row(format!("plans-fold-{fold:?}"), Some(open));
            let lead = match fold {
                Fold::Finished | Fold::Steps => ui::step_dot(ui::Step::Done),
                Fold::Others | Fold::Earlier => div()
                    .size(px(t.size.plan_dot))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(faint_icon(if fold == Fold::Others {
                        "align-left"
                    } else {
                        "history"
                    })),
            };
            let levels = match fold {
                Fold::Finished => 1,
                Fold::Steps => 2,
                Fold::Others | Fold::Earlier => 0,
            };
            below(
                levels,
                column().child(
                    row.text_color(c.muted)
                        .child(div().pt(px(t.space.s4)).child(lead))
                        .child(label)
                        .children(chevron),
                ),
            )
        }
        Line::Work(work, chosen) => {
            let open = chosen && reading(&work.node_id);
            let (row, chevron) = row(
                format!("plans-work-{}", work.node_id),
                chosen.then_some(open),
            );
            let closed = work.shown_as.closed();
            let said = match work.shown_as {
                Shown::Dropped => Some(state("dropped".into(), c.muted)),
                // The chosen one says whom under it.
                Shown::WaitingOnYou if !chosen => Some(state("needs you".into(), c.attention_text)),
                Shown::WaitingOnAgent if !chosen => open_wait(plan, work).map(|on| {
                    let label = waiting_label(words(&format!("waits on {on}")), on);
                    ui::text(label.text_color(c.info), &t.text.status)
                }),
                shown if !shown.closed() => plan_words::progress(work).map(done),
                _ => None,
            };
            let line = column()
                .child(
                    row.text_color(match (chosen, closed) {
                        (true, _) => c.text,
                        (_, true) => c.muted,
                        _ => c.text_2,
                    })
                    .when(chosen, |el| el.font_weight(t.text.row_selected.weight()))
                    .child(mark(work))
                    .child(
                        if chosen { div().min_w_0() } else { one_line() }
                            .flex_1()
                            .child(words(&work.title)),
                    )
                    .children(said)
                    .children(chevron),
                )
                .children(open.then(|| detail(tree, work, "WHY THIS IS NEEDED", cx).ml(px(inset))))
                .children(
                    chosen
                        .then(|| waits(tree, plan, work, cx))
                        .flatten()
                        .map(|el| el.pl(px(inset))),
                );
            below(1, line)
        }
        Line::Step(step) => {
            let open = reading(&step.node_id);
            let (row, chevron) = row(format!("plans-step-{}", step.node_id), Some(open));
            let on = step.shown_as == Shown::Now || step.shown_as.waits();
            let line = column()
                .child(
                    row.py(px(t.space.s4))
                        .text_color(match (on, step.shown_as.closed()) {
                            (true, _) => c.text,
                            (_, true) => c.muted,
                            _ => c.text_2,
                        })
                        .child(mark(step))
                        .child(div().min_w_0().child(words(&step.title)))
                        .children(chevron),
                )
                .children(open.then(|| detail(tree, step, "", cx).ml(px(inset))))
                .children(waits(tree, plan, step, cx).map(|el| el.pl(px(inset))));
            below(2, line)
        }
        Line::Other(direction) => {
            let (row, _) = row(format!("plans-other-{}", direction.node_id), None);
            column().pl(px(t.size.plan_dot + t.space.s10)).child(
                row.py(px(t.space.s4))
                    .text_color(if direction.shown_as.closed() {
                        c.muted
                    } else {
                        c.text_2
                    })
                    .child(mark(direction))
                    .child(one_line().flex_1().child(words(&direction.title)))
                    .children(
                        plan_words::done(direction.below())
                            .filter(|_| !direction.shown_as.closed())
                            .map(done),
                    ),
            )
        }
        Line::Older => {
            let (row, _) = row("plans-older".into(), None);
            column().pl(px(t.size.plan_dot + t.space.s10)).child(
                row.py(px(t.space.s4))
                    .text_color(c.muted)
                    .child(div().pl(px(t.size.plan_dot + t.space.s10)).child("Older")),
            )
        }
        Line::Why => {
            let open = reading(WHY);
            let (row, chevron) = row("plans-why".into(), Some(open));
            column()
                .child(
                    row.text_color(c.text_2)
                        .child(
                            div()
                                .w(px(t.size.plan_dot))
                                .pt(px(t.space.s4))
                                .flex()
                                .justify_center()
                                .child(faint_icon("info")),
                        )
                        .child("Where this is going, and why")
                        .children(chevron),
                )
                .children(open.then(|| rail().ml(px(inset)).children(prose(tree, &plan.why, cx))))
        }
    }
}

/// Whose work the first open dependency of `node` waits on.
fn open_wait(plan: &Plan, node: &Node) -> Option<String> {
    open(&node.waits_on).next().map(|held| other(plan, held))
}

/// What `node` waits on, each a link to it; none once it is closed, whatever
/// its dependencies still say.
fn waits(tree: &Tree<'_>, plan: &Plan, node: &Node, cx: &mut Context<ViewPane>) -> Option<Div> {
    let (t, c) = (tokens(), colors());
    if node.shown_as.closed() || open(&node.waits_on).next().is_none() {
        return None;
    }
    let mut column = ui::text(
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(t.space.s2))
            .pb(px(t.space.s4)),
        &t.text.body,
    );
    for (at, held) in open(&node.waits_on).enumerate() {
        let link = |text: String, color| {
            div()
                .id(SharedString::from(format!(
                    "plans-held-{}-{at}",
                    node.node_id
                )))
                .max_w_full()
                .text_color(color)
                .cursor_pointer()
                .hover(|el| el.underline())
                .child(row_text(tree.pane, &format!("{text} ›"), cx))
        };
        column = column.child(match &held.on {
            On::Decision { decision_id } => link(
                format!("Waits for your decision · {}", held.title),
                c.attention_text,
            )
            .on_click(cx.listener(decide(decision_id.clone())))
            .into_any_element(),
            On::PlanNode {
                author_id, node_id, ..
            } => link(
                format!("Waits on {} · {}", other(plan, held), held.title),
                c.info,
            )
            .on_click(cx.listener(go_to(author_id.clone(), node_id.clone())))
            .into_any_element(),
            On::Unknown => div()
                .text_color(c.muted)
                .child(selectable(
                    tree.pane,
                    &format!("Waits on · {}", held.title),
                    cx,
                ))
                .into_any_element(),
        });
    }
    Some(column)
}

/// The block behind a thin rail that holds what an agent wrote.
fn rail() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_col()
        .gap(px(t.space.s10))
        .max_w(px(t.size.decision_prose))
        .mt(px(t.space.s2))
        .mb(px(t.space.s10))
        .pl(px(t.space.s14))
        .border_l(px(t.size.hairline))
        .border_color(c.line_strong)
}

/// Paragraphs that can be selected and copied.
fn prose(tree: &Tree<'_>, paragraphs: &[String], cx: &mut Context<ViewPane>) -> Vec<Div> {
    paragraphs
        .iter()
        .map(|paragraph| {
            ui::text(div().text_color(colors().text_2), &tokens().text.doc_body)
                .child(super::selection::text(tree.pane, paragraph, cx))
        })
        .collect()
}

/// What its agent wrote about `node`: what it is for, why, what waits on it,
/// what it produced and the references it had.
fn detail(tree: &Tree<'_>, node: &Node, why: &'static str, cx: &mut Context<ViewPane>) -> Div {
    let (t, c) = (tokens(), colors());
    let part = |label: &'static str| {
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .child(ui::reader_label(label))
    };
    let mut block = rail();
    for lead in [&node.summary, &node.note] {
        if !lead.is_empty() {
            block = block.child(
                ui::text(div().text_color(c.text), &t.text.doc_body)
                    .child(super::selection::text(tree.pane, lead, cx)),
            );
        }
    }
    if !node.why.is_empty() {
        block = block.child(part(why).children(prose(tree, &node.why, cx)));
    }
    let mut waiting = div().flex().flex_col().items_start().gap(px(t.space.s2));
    let mut any = false;
    for (at, waiter) in open(&node.unblocks).enumerate() {
        any = true;
        let line = ui::text(
            div()
                .id(SharedString::from(format!(
                    "plans-waiter-{}-{at}",
                    node.node_id
                )))
                .max_w_full()
                .text_color(c.text_2),
            &t.text.body,
        );
        waiting = waiting.child(match &waiter.on {
            On::PlanNode {
                author_id,
                node_id,
                agent_name,
                ..
            } => line
                .text_color(c.info)
                .cursor_pointer()
                .hover(|el| el.underline())
                .child(row_text(
                    tree.pane,
                    &format!(
                        "{} · {} ›",
                        agent_name.as_deref().unwrap_or("a former agent"),
                        waiter.title
                    ),
                    cx,
                ))
                .on_click(cx.listener(go_to(author_id.clone(), node_id.clone()))),
            _ => line.child(selectable(tree.pane, &waiter.title, cx)),
        });
    }
    if any {
        block = block.child(part("WAITING ON THIS").child(waiting));
    }
    if !node.links.is_empty() {
        block = block.child(
            part("WHAT IT PRODUCED, AND HOW IT WAS CHECKED").child(links(
                tree,
                &node.node_id,
                &node.links,
                cx,
            )),
        );
    }
    if !node.references.is_empty() {
        block = block.child(
            part("REFERENCES").children(node.references.iter().map(|line| {
                ui::text(
                    div().font_family(t.font.mono.clone()).text_color(c.muted),
                    &t.text.meta,
                )
                .child(super::selection::text(tree.pane, line, cx))
            })),
        );
    }
    block
}

/// A node's links as small chips, each saying what kind of thing it is
/// before its title: documents, responses and sheets open in their
/// sections, issues and pull requests on GitHub. Only the chip opens it.
fn links(
    tree: &Tree<'_>,
    id: &str,
    links: &[agent_interface_roster::views::decisions::Link],
    cx: &mut Context<ViewPane>,
) -> Div {
    use agent_interface_roster::views::decisions::{LinkState, Target};
    let (t, c) = (tokens(), colors());
    let mut list = div().flex().flex_wrap().gap(px(t.space.s6));
    for (at, link) in links.iter().enumerate() {
        let link = link.clone();
        let kind = match &link.target {
            Target::Document { .. } => "Document",
            Target::Response { .. } => "Response",
            Target::Sheet { .. } => "Sheet",
            Target::Video { .. } => "Video",
            Target::PlanNode { .. } => "Plan",
            Target::Decision { .. } => "Decision",
            Target::Issue { .. } => "Issue",
            Target::PullRequest { .. } => "Pull request",
            _ => "",
        };
        let chip = ui::text(
            div()
                .id(SharedString::from(format!("plans-link-{id}-{at}")))
                .flex()
                // In a narrow pane the title goes under the word for its kind.
                .flex_wrap()
                .items_center()
                .gap_x(px(t.space.s6))
                .max_w_full()
                .min_h(px(t.size.icon_button))
                .px(px(t.space.s8))
                .py(px(t.space.s2))
                .rounded(px(t.radius.icon_button))
                .border(px(t.size.hairline))
                .border_color(ui::rule_strong())
                .bg(c.panel),
            &t.text.status,
        )
        .when(!kind.is_empty(), |el| {
            el.child(div().flex_shrink_0().text_color(c.muted).child(kind))
        });
        // One no longer found, or of a kind this app does not open, is text.
        list = list.child(if link.state == LinkState::Missing {
            chip.text_color(c.muted)
                .child(div().min_w_0().child(selectable(
                    tree.pane,
                    &format!("{} (no longer found)", link.title),
                    cx,
                )))
        } else if !super::decisions::opens(&link.target) {
            chip.text_color(c.text_2)
                .child(
                    div()
                        .min_w_0()
                        .child(selectable(tree.pane, &link.title, cx)),
                )
        } else {
            chip.text_color(c.text)
                .cursor_pointer()
                .hover(|el| el.border_color(colors().faint))
                .child(div().min_w_0().child(row_text(tree.pane, &link.title, cx)))
                .on_click(cx.listener(move |pane, event, window, cx| {
                    if pane.selection.borrow().dragged(event) {
                        return;
                    }
                    super::decisions::open_link(pane, &link, window, cx);
                }))
        });
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_roster::{
        Snapshot,
        profiles::Identity,
        views::agent_plans::{Closed, NodeState},
    };
    use serde_json::json;

    fn node(id: &str, state: NodeState, shown_as: Shown, work: Option<Vec<Node>>) -> Node {
        let mut n: Node = serde_json::from_value(json!({
            "node_id": id,
            "title": id,
        }))
        .unwrap();
        n.state = state;
        n.shown_as = shown_as;
        n.work = work;
        n
    }

    fn plan(author_id: &str, directions: Vec<Node>, closed: Vec<Node>) -> Plan {
        Plan {
            author_id: author_id.into(),
            author_name: author_id.into(),
            agent_name: Some(author_id.into()),
            revision_id: "r1".into(),
            updated_at: String::new(),
            why: Vec::new(),
            directions,
            closed: Closed {
                count: closed.len() as u64,
                items: closed,
                older: None,
            },
        }
    }

    #[test]
    fn a_plan_is_left_out_while_the_roster_calls_its_agent_a_swarms() {
        let fleet = Fleet {
            plans: vec![
                plan("keeper", vec![], vec![]),
                plan("helper", vec![], vec![]),
            ],
        };
        let shown = |snapshot: Snapshot| -> Vec<String> {
            let identity = Identity {
                profile_id: "profile".into(),
                installation_id: "installation".into(),
                lifecycle_id: "lifecycle".into(),
            };
            let agents = LiveAgents::for_identity(identity, snapshot);
            let keys = keyable(&fleet, None, None, &Unfolded::default(), &agents);
            keys.into_iter().map(|(author, _)| author).collect()
        };
        let roster = |role: &str| {
            let mut snapshot = Snapshot::default();
            let items = json!({ "items": [
                { "name": "keeper", "registration_id": "keeper", "state": "idle" },
                { "name": "helper", "registration_id": "helper", "state": "idle",
                  "role": role, "tags": ["swarm:fix"] },
            ] });
            snapshot.update(items.to_string().as_bytes());
            snapshot
        };
        // Nothing is hidden before the roster says what an agent is.
        assert_eq!(shown(Snapshot::default()), ["keeper", "helper"]);
        assert_eq!(shown(roster("swarm_member")), ["keeper"]);
        // A roster that cannot be read now does not bring it back.
        let mut failed = roster("swarm_member");
        failed.unavailable();
        assert_eq!(shown(failed), ["keeper"]);
        // Kept by a person since, it has its plan here again.
        assert_eq!(shown(roster("main")), ["keeper", "helper"]);
    }

    #[test]
    fn a_plan_whose_agent_may_run_is_not_among_the_stopped() {
        let mut fleet = Fleet {
            plans: vec![plan("keeper", vec![], vec![])],
        };
        let shown = |fleet: &Fleet, state: &str, source: &str| -> Vec<Group> {
            let identity = Identity {
                profile_id: "profile".into(),
                installation_id: "installation".into(),
                lifecycle_id: "lifecycle".into(),
            };
            let mut snapshot = Snapshot::default();
            let items = json!({ "items": [{
                "name": "keeper", "registration_id": "keeper",
                "state": state, "state_source": source, "online": false,
                "machine": { "id": "other-machine", "name": "laptop" },
            }] });
            snapshot.update(items.to_string().as_bytes());
            let agents = LiveAgents::for_identity(identity, snapshot);
            let groups = groups(fleet, &agents).into_iter();
            groups.map(|(group, _)| group).collect()
        };
        assert_eq!(shown(&fleet, "offline", "default"), [Group::Unknown]);
        assert_eq!(shown(&fleet, "unknown", "default"), [Group::Unknown]);
        assert_eq!(shown(&fleet, "offline", "push"), [Group::Stopped]);
        // What is not known is how the agent is that has the name now.
        fleet.plans[0].author_id = "earlier".into();
        assert_eq!(shown(&fleet, "offline", "default"), [Group::Stopped]);
    }

    #[test]
    fn kept_prunes_missing_agent_direction_and_work_while_preserving_unloaded_closed_direction() {
        let w1 = node("w1", NodeState::Active, Shown::Now, None);
        let d_open = node("d1", NodeState::Active, Shown::Now, Some(vec![w1]));
        let d_closed_unloaded = node("d-closed", NodeState::Done, Shown::Done, None);
        let full = plan("a1", vec![d_open], vec![d_closed_unloaded]);
        let fleet = Fleet {
            plans: vec![full.clone()],
        };

        let focus_work = Focus {
            author: "a1".into(),
            direction: Some("d1".into()),
            work: Some("w1".into()),
        };

        // Agent missing from fleet returns None.
        let gone_agent = Focus {
            author: "missing".into(),
            direction: Some("d1".into()),
            work: None,
        };
        assert_eq!(kept(gone_agent, &fleet, Some(&full)), None);

        // Before the full plan is loaded, an existing agent's focus is kept intact.
        assert_eq!(
            kept(focus_work.clone(), &fleet, None),
            Some(focus_work.clone())
        );

        // Existing direction + work stays at level 3.
        assert_eq!(
            kept(focus_work.clone(), &fleet, Some(&full)),
            Some(focus_work)
        );

        // Missing work under a loaded direction steps back to level 2.
        let missing_work = Focus {
            author: "a1".into(),
            direction: Some("d1".into()),
            work: Some("w-gone".into()),
        };
        assert_eq!(
            kept(missing_work, &fleet, Some(&full)),
            Some(Focus {
                author: "a1".into(),
                direction: Some("d1".into()),
                work: None,
            })
        );

        // Closed direction whose work hasn't been fetched yet (`work: None`) preserves work focus.
        let closed_focus = Focus {
            author: "a1".into(),
            direction: Some("d-closed".into()),
            work: Some("w-closed".into()),
        };
        assert_eq!(
            kept(closed_focus.clone(), &fleet, Some(&full)),
            Some(closed_focus)
        );

        // Missing direction steps all the way back to level 1 (plan).
        let missing_dir = Focus {
            author: "a1".into(),
            direction: Some("d-gone".into()),
            work: Some("w1".into()),
        };
        assert_eq!(
            kept(missing_dir, &fleet, Some(&full)),
            Some(Focus {
                author: "a1".into(),
                direction: None,
                work: None,
            })
        );
    }
}
