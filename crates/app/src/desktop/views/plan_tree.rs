//! Agent plans in Plans, as the board draws them: one plan per
//! agent that you zoom through. Fleet shows every agent's direction side by
//! side and who waits on whom; an agent's plan lists its directions; a
//! direction opens into its work, and a work item into its steps. Each
//! state is said in words beside its mark. This view only reads plans.

use std::collections::HashSet;

use agent_interface_roster::views::agent_plans::{Fleet, Node, Plan, Shown};
use gpui::{AnyElement, Context, Div, SharedString, Stateful, div, prelude::*, px};

use super::{
    ViewPane,
    plan_words::{self, Place, Tag, To},
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// What is in focus: an agent's plan, one of its directions, one work item.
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

    /// How far in: 1 the plan, 2 a direction, 3 a work item.
    pub(super) fn level(&self) -> u8 {
        match (&self.direction, &self.work) {
            (None, _) => 1,
            (Some(_), None) => 2,
            (Some(_), Some(_)) => 3,
        }
    }
}

/// What the person has unfolded in the plans: an open step, the finished
/// directions, references, explanations read whole, and finished work shown
/// in full, each by node.
#[derive(Clone, Debug, Default)]
pub(super) struct Unfolded {
    pub step: Option<String>,
    pub earlier: bool,
    /// The nodes whose reference lines are shown.
    pub references: HashSet<String>,
    pub why: HashSet<String>,
    pub finished: HashSet<String>,
}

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

/// What the section shows of agent plans: the fleet, the plan in focus read
/// whole, and the focus.
#[derive(Clone)]
pub(super) struct Tree<'a> {
    /// The pane drawing them, whose selection their prose joins.
    pub pane: &'a ViewPane,
    pub fleet: &'a Fleet,
    pub plan: Option<&'a Plan>,
    pub focus: Option<&'a Focus>,
    pub unfolded: &'a Unfolded,
    /// The item the keyboard is on: an agent, direction, work item or step.
    pub key: Option<&'a str>,
    /// Keeps that item in sight.
    pub sight: &'a super::listing::Reveal,
    /// The agents the roster says are at work, of those with a plan here.
    pub at_work: plan_words::AtWork,
}

impl<'a> Tree<'a> {
    /// Whether the keyboard is on `id`.
    fn keyed(&self, id: &str) -> bool {
        self.key == Some(id)
    }

    /// Whether the agent whose plan `author` wrote is at work.
    fn working(&self, author: &str) -> bool {
        self.at_work.is(author)
    }

    /// Whether the agent whose plan is in focus is at work.
    fn focus_working(&self) -> bool {
        self.focus.is_some_and(|focus| self.working(&focus.author))
    }

    /// The plan of `author`: read whole when it is the one in focus, else as
    /// the fleet has it.
    fn plan_of(&self, author: &str) -> Option<&'a Plan> {
        self.plan
            .filter(|plan| plan.author_id == author)
            .or_else(|| {
                self.fleet
                    .plans
                    .iter()
                    .find(|plan| plan.author_id == author)
            })
    }
}

/// Change the focus, or go back to the fleet.
fn go(
    focus: Option<Focus>,
) -> impl Fn(&mut ViewPane, &gpui::ClickEvent, &mut gpui::Window, &mut Context<ViewPane>) {
    move |pane, _, _, cx| {
        if let Some(plans) = &pane.plans {
            let focus = focus.clone();
            plans.update(cx, |plans, cx| plans.focus(focus, cx));
        }
    }
}

/// Go to a node of an agent's plan, by its ID: found in the fleet, or once
/// its plan is read whole, as a step is.
fn go_to(
    author: String,
    node: String,
) -> impl Fn(&mut ViewPane, &gpui::ClickEvent, &mut gpui::Window, &mut Context<ViewPane>) {
    move |pane, _, _, cx| {
        if let Some(plans) = &pane.plans {
            let (author, node) = (author.clone(), node.clone());
            plans.update(cx, |plans, cx| plans.go_to(author, node, cx));
        }
    }
}

/// Open Waiting on You's queue, with `decision`'s details open when given.
fn waiting(
    decision: Option<String>,
) -> impl Fn(&mut ViewPane, &gpui::ClickEvent, &mut gpui::Window, &mut Context<ViewPane>) {
    move |pane, _, window, cx| {
        // A quick view stays on what it shows: Decisions is a quick view
        // of its own.
        if pane.quick {
            cx.emit(super::ViewEvent::Decide(decision.clone()));
            return;
        }
        pane.show_waiting(decision.as_deref(), window, cx);
    }
}

/// Change what is unfolded.
fn unfold(
    change: impl Fn(&mut Unfolded) + 'static,
) -> impl Fn(&mut ViewPane, &gpui::ClickEvent, &mut gpui::Window, &mut Context<ViewPane>) {
    move |pane, _, _, cx| {
        if let Some(plans) = &pane.plans {
            plans.update(cx, |plans, cx| plans.unfold(&change, cx));
        }
    }
}

/// The zoom: Fleet, Direction, Work and Steps, going in from what is in
/// focus.
fn zoom(tree: &Tree<'_>, cx: &mut Context<ViewPane>) -> Div {
    let level = tree.focus.map_or(0, Focus::level);
    let plan = tree.focus.and_then(|focus| tree.plan_of(&focus.author));
    // The zoom goes in from what is in focus, else from the agent last in
    // focus, else the first: its current direction and the work on now.
    let author = plan.or(tree.fleet.plans.first());
    let direction = author.and_then(|plan| {
        tree.focus
            .and_then(|focus| focus.direction.as_ref())
            .and_then(|id| {
                plan.directions
                    .iter()
                    .chain(&plan.closed.items)
                    .find(|d| &d.node_id == id)
            })
            .or_else(|| plan_words::current_direction(plan))
    });
    let work = direction.and_then(|direction| {
        tree.focus
            .and_then(|focus| focus.work.as_ref())
            .and_then(|id| direction.below().iter().find(|w| &w.node_id == id))
            .or_else(|| plan_words::Ahead::of(direction).first())
            // A finished or outline direction: its first work item.
            .or_else(|| direction.below().first())
    });
    let to = |level: u8| -> Option<Focus> {
        let author = author?.author_id.clone();
        match level {
            0 => None,
            1 => Some(Focus {
                author,
                ..Focus::default()
            }),
            2 => Some(Focus {
                author,
                direction: direction.map(|d| d.node_id.clone()),
                work: None,
            }),
            _ => Some(Focus {
                author,
                direction: direction.map(|d| d.node_id.clone()),
                work: work.map(|w| w.node_id.clone()),
            }),
        }
    };
    let mut zoom = ui::pill_group();
    for (at, label) in ["Fleet", "Direction", "Work", "Steps"]
        .into_iter()
        .enumerate()
    {
        let at = at as u8;
        // A zoom with nothing to go in to stays where it is.
        let possible = match at {
            0 => true,
            1 => author.is_some(),
            2 => direction.is_some(),
            _ => work.is_some(),
        };
        let mut segment = ui::choice_pill(
            SharedString::from(format!("plans-zoom-{at}")),
            label,
            level == at,
        );
        if possible {
            segment = segment.on_click(cx.listener(go(to(at))));
        }
        zoom = zoom.child(segment);
    }
    zoom
}

/// The way out a level and the path to what is in focus, each part going
/// back to its level; none at the fleet.
fn path(tree: &Tree<'_>, cx: &mut Context<ViewPane>) -> Option<(Stateful<Div>, Div)> {
    let (t, c) = (tokens(), colors());
    let level = tree.focus.map_or(0, Focus::level);
    let plan = tree.focus.and_then(|focus| tree.plan_of(&focus.author));
    let mut path = path_line();
    let (Some(focus), Some(plan)) = (tree.focus, plan) else {
        return None;
    };
    let out = match level {
        3 => Some(Focus {
            work: None,
            ..focus.clone()
        }),
        2 => Some(Focus {
            author: focus.author.clone(),
            ..Focus::default()
        }),
        _ => None,
    };
    let back = ui::icon_button("plans-out", "chevron-left").on_click(cx.listener(go(out)));
    let mut crumbs: Vec<(String, Option<Focus>)> = vec![
        ("All agents".into(), None),
        (
            plan.name().to_owned(),
            Some(Focus {
                author: focus.author.clone(),
                ..Focus::default()
            }),
        ),
    ];
    if let Some(direction) = focus
        .direction
        .as_ref()
        .and_then(|id| plan_words::find(plan, id))
    {
        crumbs.push((
            direction.0.title.clone(),
            Some(Focus {
                work: None,
                ..focus.clone()
            }),
        ));
    }
    if let Some(work) = focus
        .work
        .as_ref()
        .and_then(|id| plan_words::find(plan, id))
    {
        crumbs.push((work.0.title.clone(), Some(focus.clone())));
    }
    let last = crumbs.len() - 1;
    for (at, (label, to)) in crumbs.into_iter().enumerate() {
        if at > 0 {
            path = path.child(ui::icon("chevron-right", t.size.icon - 2.0, c.faint));
        }
        let crumb = ui::text(
            div()
                .id(SharedString::from(format!("plans-crumb-{at}")))
                .min_w_0()
                .overflow_hidden()
                .px(px(t.space.s6))
                .py(px(t.space.s4))
                .rounded(px(t.radius.icon_button))
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(if at == last { c.text } else { c.muted })
                .when(at == last, |el| {
                    el.font_weight(t.text.row_selected.weight())
                }),
            &t.text.status,
        )
        .child(label);
        path = path.child(if at == last {
            crumb
        } else {
            crumb
                .cursor_pointer()
                .hover(|el| el.bg(colors().selected).text_color(colors().text))
                .on_click(cx.listener(go(to)))
        });
    }
    Some((back, path))
}

/// The line the path is drawn on, hiding what does not fit.
fn path_line() -> Div {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(px(tokens().space.s2))
}

/// The second row: back, the path, and the zoom.
pub(super) fn toolbar(tree: &Tree<'_>, cx: &mut Context<ViewPane>) -> Div {
    let (t, c) = (tokens(), colors());
    let (back, path) = match path(tree, cx) {
        Some((back, path)) => (Some(back), path),
        None => (
            None,
            path_line().child(
                ui::text(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .px(px(t.space.s6))
                        .text_color(c.text)
                        .font_weight(t.text.row_selected.weight()),
                    &t.text.status,
                )
                .child("All agents"),
            ),
        ),
    };
    // The path and the zoom share the content's column.
    ui::view_toolbar()
        .border_color(ui::rule())
        .h_auto()
        .min_h(px(t.size.view_toolbar + t.space.s4))
        .py(px(t.space.s4))
        .px(px(t.space.s24))
        .justify_center()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .max_w(px(ui::column_inner()))
                .flex()
                // In a narrow pane the zoom drops under the path.
                .flex_wrap()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    // The way out and the path stay on one line together.
                    div()
                        .flex_1()
                        .flex_basis(px(t.size.plan_title))
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .children(back)
                        .child(path),
                )
                .child(zoom(tree, cx))
                .child(refresh(cx)),
        )
}

/// Reads the plans again.
fn refresh(cx: &mut Context<ViewPane>) -> Stateful<Div> {
    ui::icon_button("plans-refresh", "refresh-cw").on_click(cx.listener(|pane, _, _, cx| {
        if let Some(plans) = &pane.plans {
            plans.update(cx, |plans, cx| plans.refresh(cx));
        }
    }))
}

/// The end of a quick view's header: the zoom and refresh.
pub(super) fn quick_controls(tree: &Tree<'_>, cx: &mut Context<ViewPane>) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(tokens().space.s8))
        .child(zoom(tree, cx))
        .child(refresh(cx))
}

/// The path under a quick view's header, once an agent is open.
pub(super) fn quick_path(tree: &Tree<'_>, cx: &mut Context<ViewPane>) -> Option<Div> {
    let t = tokens();
    let (_, path) = path(tree, cx)?;
    Some(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.view_toolbar))
            .pl(px(t.space.s10))
            .pr(px(t.space.s16))
            .border_b(px(t.size.hairline))
            .border_color(ui::rule())
            .child(path),
    )
}

/// The marks and what they say, and that a plan holds no dates.
pub(super) fn legend_row() -> Div {
    let (t, c) = (tokens(), colors());
    let entry = |step, label: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .child(ui::step_dot_still(step))
            .child(label)
    };
    ui::text(
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(t.space.s14))
            .gap_y(px(t.space.s6))
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(entry(ui::Step::Now, "working now"))
    .child(entry(ui::Step::Current, "current, agent not running"))
    .child(entry(ui::Step::Ahead, "next"))
    .child(entry(ui::Step::Waits, "waiting on you"))
    .child(entry(ui::Step::WaitsOnAgent, "waiting on other work"))
    .child(entry(ui::Step::Outline, "outline only"))
    .child(entry(ui::Step::Done, "done"))
    .child(entry(ui::Step::Dropped, "dropped"))
    .child(div().flex_1())
    .child(
        "In order, not on a calendar. An agent knows its direction, not how long each part takes.",
    )
}

/// [`legend_row`] under the plans, in the views' column as they are.
pub(super) fn legend() -> Div {
    let t = tokens();
    div()
        .flex()
        .flex_shrink_0()
        .justify_center()
        .border_t(px(t.size.hairline))
        .border_color(ui::rule())
        .child(
            legend_row()
                .max_w(px(t.size.list_width))
                .px(px(t.space.s24))
                .py(px(t.space.s10)),
        )
}

/// A strip with one segment per work item, coloured by its state.
fn strip(direction: &Node) -> Option<Div> {
    let (t, c) = (tokens(), colors());
    let work = direction.below();
    if work.is_empty() {
        return None;
    }
    let mut strip = div().flex().gap(px(t.space.s2)).pt(px(t.space.s4));
    for work in work {
        let segment = div()
            .flex_shrink(1.0)
            .w(px(t.space.s28 + t.space.s16))
            .h(px(t.space.s4))
            .rounded(px(t.space.s2));
        strip = strip.child(match work.shown_as {
            Shown::Done => segment.bg(c.ok),
            Shown::Now => segment.bg(c.accent),
            Shown::WaitingOnYou => segment.bg(c.attention),
            Shown::WaitingOnAgent => segment.bg(c.info),
            Shown::Outline => segment
                .border(px(t.size.hairline))
                .border_dashed()
                .border_color(c.faint),
            _ => segment.bg(c.faint),
        });
    }
    Some(strip)
}

/// A dependency's tag: the decision it waits on in the attention tint, or
/// another agent's plan item with that item's state beside it.
fn tag(tag: &Tag, id: SharedString, cx: &mut Context<ViewPane>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let pill = ui::text(
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .max_w_full()
            .min_h(px(t.size.chip))
            .pl(px(t.space.s8))
            .pr(px(t.space.s10))
            .py(px(t.space.s2))
            .rounded(px(t.radius.pill))
            .border(px(t.size.hairline)),
        &t.text.status,
    );
    match &tag.to {
        To::Decision(decision) => pill
            .border_color(ui::tinted_edge(c.attention))
            .text_color(c.attention_text)
            .cursor_pointer()
            .hover(|el| el.bg(colors().selected))
            .child(ui::step_dot(ui::Step::Waits))
            .child(div().min_w_0().child(tag.text.clone()))
            .on_click(cx.listener(waiting(Some(decision.clone())))),
        To::Node { author_id, node_id } => {
            let mut pill = pill
                .border_color(ui::tinted_edge(c.info))
                .text_color(c.info)
                .child(ui::icon("link-2", t.size.icon - 2.0, c.info))
                .child(div().min_w_0().child(tag.text.clone()));
            if let Some(status) = &tag.status {
                pill = pill.child(
                    ui::text(
                        div()
                            .flex_shrink_0()
                            .pl(px(t.space.s6))
                            .border_l(px(t.size.hairline))
                            .border_color(ui::rule_strong())
                            .text_color(c.muted),
                        &t.text.meta,
                    )
                    .child(status.clone()),
                );
            }
            pill.cursor_pointer()
                .hover(|el| el.bg(colors().selected))
                .on_click(cx.listener(go_to(author_id.clone(), node_id.clone())))
        }
        To::Nothing => pill
            .border_color(ui::rule_strong())
            .text_color(c.text_2)
            .child(div().min_w_0().child(tag.text.clone())),
    }
}

/// The tags of a node's open dependencies, at most `most`.
fn tags(tags: &[Tag], prefix: &str, most: usize, cx: &mut Context<ViewPane>) -> Option<Div> {
    let t = tokens();
    if tags.is_empty() {
        return None;
    }
    let mut row = div().flex().flex_wrap().gap(px(t.space.s6));
    for (at, one) in tags.iter().take(most).enumerate() {
        row = row.child(tag(
            one,
            SharedString::from(format!("{prefix}-tag-{at}")),
            cx,
        ));
    }
    Some(row)
}

/// A block that answers the pointer: its ground lifts under the pointer and
/// under the keyboard's place, with no outline.
fn hit(tree: &Tree<'_>, id: impl Into<SharedString>, key: Option<&str>) -> Stateful<Div> {
    hit_on(tree, id, key, colors().hover)
}

/// [`hit`] that lifts to `ground` under the pointer, for a block that
/// already sits on the hover ground.
fn hit_on(
    tree: &Tree<'_>,
    id: impl Into<SharedString>,
    key: Option<&str>,
    ground: gpui::Rgba,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .rounded(px(t.radius.row))
        .cursor_pointer()
        .hover(move |el| el.bg(ground))
        .when(key.is_some_and(|key| tree.keyed(key)), |el| {
            el.bg(c.selected).relative().child(tree.sight.mark())
        })
}

/// A quiet line that opens something more: its icon, then what it opens.
fn more_line(id: impl Into<SharedString>, icon: &'static str, text: String) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id.into())
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .max_w_full()
            .min_h(px(t.size.view_footer))
            .px(px(t.space.s8))
            .py(px(t.space.s4))
            .rounded(px(t.radius.row))
            .text_color(c.muted)
            .cursor_pointer()
            .hover(|el| el.bg(colors().selected).text_color(colors().text)),
        &t.text.status,
    )
    .child(ui::icon(icon, t.size.icon - 2.0, c.muted))
    .child(div().min_w_0().child(text))
}

/// A line with a mark: a work item or a direction, its title with its state
/// at the right, and a second line under it. What is being worked on is
/// said in the text colour and a weight up; the rest is quieter.
fn item_line(
    mark: ui::Step,
    title: impl Into<SharedString>,
    strong: bool,
    under: Option<(String, gpui::Rgba)>,
    state: Option<(String, gpui::Rgba)>,
) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .items_start()
        .gap(px(t.space.s10))
        .child(div().pt(px(t.space.s2)).child(ui::step_dot(mark)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s2))
                .child(
                    div()
                        .flex()
                        // The state drops under a title it cannot sit beside.
                        .flex_wrap()
                        .items_start()
                        .gap_x(px(t.space.s10))
                        .gap_y(px(t.space.s2))
                        .child(
                            ui::text(
                                div()
                                    .flex_1()
                                    .flex_basis(px(t.size.plan_title))
                                    .min_w_0()
                                    .text_color(if strong { c.text } else { c.text_2 })
                                    .when(strong, |el| {
                                        el.font_weight(t.text.row_selected.weight())
                                    }),
                                &t.text.row,
                            )
                            .child(title.into()),
                        )
                        .children(state.map(|(text, color)| {
                            ui::text(
                                div().flex_shrink_0().whitespace_nowrap().text_color(color),
                                &t.text.status,
                            )
                            .child(text)
                        })),
                )
                .children(under.map(|(text, color)| {
                    ui::text(div().text_color(color), &t.text.status).child(text)
                })),
        )
}

/// A state's colour: the accent on what is on now, worked on or not,
/// attention while it waits on the owner, `info` on another agent, else
/// muted.
fn tone(shown: Shown) -> gpui::Rgba {
    let c = colors();
    match shown {
        Shown::Now => c.accent_text,
        Shown::WaitingOnYou => c.attention_text,
        Shown::WaitingOnAgent => c.info,
        _ => c.muted,
    }
}

/// An explanation, clamped to a few lines until read whole.
fn why(
    label: &'static str,
    key: &str,
    paragraphs: &[String],
    tree: &Tree<'_>,
    cx: &mut Context<ViewPane>,
) -> Option<Div> {
    let (t, c) = (tokens(), colors());
    if paragraphs.is_empty() {
        return None;
    }
    let whole = tree.unfolded.why.contains(key);
    let mut text = div().flex().flex_col().gap(px(t.space.s6));
    if whole {
        // Read whole, it can be selected and copied.
        for paragraph in paragraphs {
            text = text.child(
                ui::text(div().text_color(c.text_2), &t.text.doc_body)
                    .child(super::selection::text(tree.pane, paragraph, cx)),
            );
        }
    } else {
        text = text.child(
            ui::text(div().text_color(c.text_2).line_clamp(3), &t.text.doc_body)
                .child(paragraphs.join(" ")),
        );
    }
    let key = key.to_owned();
    Some(
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(t.space.s6))
            .max_w(px(t.size.decision_prose))
            .child(ui::reader_label(label))
            .child(text)
            .child(
                ui::text(
                    div()
                        .id(SharedString::from(format!("plans-why-{key}")))
                        .cursor_pointer()
                        .text_color(c.accent_text),
                    &t.text.status,
                )
                .child(if whole { "Show less" } else { "Read more" })
                .on_click(cx.listener(unfold(move |unfolded| {
                    if !unfolded.why.remove(&key) {
                        unfolded.why.insert(key.clone());
                    }
                }))),
            ),
    )
}

/// A card's frame: its own ground on the pane's, so it reads as a card
/// without leaning on its edge.
fn card(id: impl Into<SharedString>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex()
        .flex_col()
        .rounded(px(t.radius.popover))
        .border(px(t.size.hairline))
        .border_color(ui::rule())
        .bg(c.panel)
}

/// The fleet: every agent's current direction side by side, then who waits
/// on whom.
pub(super) fn fleet(tree: &Tree<'_>, cx: &mut Context<ViewPane>) -> Div {
    let (t, c) = (tokens(), colors());
    let column = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s14))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_baseline()
                .gap_x(px(t.space.s12))
                .gap_y(px(t.space.s4))
                .child(ui::text(div().text_color(c.text), &t.text.page_title).child("Everyone's plan, side by side"))
                .child(
                    ui::text(div().text_color(c.muted), &t.text.row).child(
                        "Each agent's direction, what it is on now and what follows. Pick anything to focus in.",
                    ),
                ),
        );
    let mut cards = div().flex().flex_wrap().items_start().gap(px(t.space.s12));
    for plan in &tree.fleet.plans {
        cards = cards.child(agent_card(tree, plan, cx));
    }
    column.child(cards).children(between(tree, cx))
}

/// Who waits on whom across the fleet, and what waits on you.
fn between(tree: &Tree<'_>, cx: &mut Context<ViewPane>) -> Option<Stateful<Div>> {
    let (t, c) = (tokens(), colors());
    let (ties, on_you) = plan_words::ties(tree.fleet, &tree.at_work);
    if ties.is_empty() && on_you == 0 {
        return None;
    }
    let mut between = card("plans-between")
        .px(px(t.space.s14))
        .py(px(t.space.s12))
        .gap(px(t.space.s6))
        .child(ui::reader_label("BETWEEN AGENTS"));
    for (at, tie) in ties.into_iter().enumerate() {
        let side = |id: String, text: String| {
            ui::text(
                hit(tree, id, None)
                    .flex_1()
                    .flex_basis(px(t.size.plan_title))
                    .min_w_0()
                    .px(px(t.space.s6))
                    .py(px(t.space.s4))
                    .text_color(c.text),
                &t.text.row,
            )
            .child(text)
        };
        between = between.child(
            div()
                .flex()
                // In a narrow pane each side takes a line of its own.
                .flex_wrap()
                .items_center()
                .gap_x(px(t.space.s8))
                .gap_y(px(t.space.s2))
                .py(px(t.space.s6))
                .border_t(px(t.size.hairline))
                .border_color(ui::rule())
                .child(
                    side(format!("plans-tie-from-{at}"), tie.from)
                        .on_click(cx.listener(go(Some(Focus::of(tie.from_place))))),
                )
                .child(
                    ui::text(div().flex_shrink_0().text_color(c.info), &t.text.status)
                        .child("waits on"),
                )
                .child(
                    side(format!("plans-tie-to-{at}"), tie.to)
                        .on_click(cx.listener(go_to(tie.to_node.0.clone(), tie.to_node.1.clone()))),
                )
                .children(tie.status.map(|status| {
                    ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.status)
                        .child(status)
                })),
        );
    }
    if on_you > 0 {
        between = between.child(
            ui::text(
                div()
                    .id("plans-on-you")
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .px(px(t.space.s6))
                    .pt(px(t.space.s8))
                    .border_t(px(t.size.hairline))
                    .border_color(ui::rule())
                    .text_color(c.attention_text)
                    .cursor_pointer(),
                &t.text.row,
            )
            .child(ui::step_dot(ui::Step::Waits))
            .child(format!(
                "{on_you} plan {} waiting on a decision from you. Answer them in Waiting on You.",
                if on_you == 1 { "item is" } else { "items are" }
            ))
            .on_click(cx.listener(waiting(None))),
        );
    }
    Some(between)
}

/// The fleet in a quick view: each agent one compact row, the agent in focus
/// opened in its place as a card, then who waits on whom.
pub(super) fn quick_fleet(tree: &Tree<'_>, cx: &mut Context<ViewPane>) -> Div {
    let t = tokens();
    let mut column = div().flex().flex_col();
    for plan in &tree.fleet.plans {
        column = match tree.focus.filter(|focus| focus.author == plan.author_id) {
            Some(focus) => {
                let plan = tree.plan_of(&plan.author_id).unwrap_or(plan);
                column.child(open_agent(tree, plan, focus, cx))
            }
            None => column.child(agent_row(tree, plan, cx)),
        };
    }
    if tree.focus.is_none() {
        column = column.children(between(tree, cx).map(|between| between.mt(px(t.space.s16))));
    }
    column
}

/// The status of an agent's current direction, in the accent while it works.
fn agent_status(tree: &Tree<'_>, plan: &Plan) -> Option<(String, gpui::Rgba)> {
    let working = tree.working(&plan.author_id);
    let direction = plan_words::current_direction(plan)?;
    Some((
        plan_words::direction_state(direction, working),
        if working {
            colors().accent_text
        } else {
            colors().muted
        },
    ))
}

/// One agent in a quick view's fleet: its name, current direction and state,
/// the strip, and what it is on now.
fn agent_row(tree: &Tree<'_>, plan: &Plan, cx: &mut Context<ViewPane>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let author = plan.author_id.clone();
    let working = tree.working(&author);
    let direction = plan_words::current_direction(plan);
    let to = Focus {
        author: author.clone(),
        direction: direction.map(|d| d.node_id.clone()),
        work: None,
    };
    let status = agent_status(tree, plan);
    let tone = status.as_ref().map_or(c.muted, |(_, tone)| *tone);
    // Under the name, past the tile.
    let indent = t.size.chip + t.space.s10;
    let line = ui::text(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s10))
            .whitespace_nowrap(),
        &t.text.row,
    )
    .child(ui::agent_tile(plan.name(), t.size.chip))
    // Squeezed, the title gives way first, then the name and the state.
    .child(
        div()
            .flex_basis(px(t.size.plan_title))
            .flex_shrink(2.)
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .text_color(c.text)
            .font_weight(t.text.row_selected.weight())
            .child(plan.name().to_owned()),
    )
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .text_color(if direction.is_some() {
                c.text_2
            } else {
                c.muted
            })
            .child(direction.map_or_else(|| "No open direction.".to_owned(), |d| d.title.clone())),
    )
    .children(status.map(|(status, tone)| {
        ui::text(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(tone),
            &t.text.status,
        )
        .child(status)
    }));
    let ahead = direction.map(plan_words::Ahead::of);
    let now = ahead.as_ref().and_then(|ahead| {
        let on = ahead.now.iter().chain(&ahead.waiting).collect::<Vec<_>>();
        match on.split_first() {
            Some((first, [])) => Some((plan_words::on_now(working), first.title.clone())),
            Some((first, rest)) => Some((
                plan_words::on_now(working),
                format!("{} · and {} more at once", first.title, rest.len()),
            )),
            None => ahead.next.map(|next| ("Next", next.title.clone())),
        }
    });
    hit(
        tree,
        SharedString::from(format!("plans-row-{author}")),
        Some(&author),
    )
    .flex()
    .flex_col()
    .gap(px(t.space.s8))
    .px(px(t.space.s4))
    .py(px(t.space.s12))
    .rounded(px(0.))
    .border_b(px(t.size.hairline))
    .border_color(ui::rule())
    .on_click(cx.listener(go(Some(to))))
    .child(line)
    .children(
        direction
            .and_then(strip)
            .map(|strip| strip.pt_0().pl(px(indent))),
    )
    .children(now.map(|(word, now)| {
        ui::text(
            div()
                .flex()
                .gap(px(t.space.s8))
                .pl(px(indent))
                .whitespace_nowrap(),
            &t.text.status,
        )
        .child(div().flex_shrink_0().text_color(tone).child(word))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(c.muted)
                .child(now),
        )
    }))
}

/// The agent in focus in a quick view's fleet, opened in its place: its
/// name and state, which close it, then its plan at the focus.
fn open_agent(
    tree: &Tree<'_>,
    plan: &Plan,
    focus: &Focus,
    cx: &mut Context<ViewPane>,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let author = &plan.author_id;
    card(SharedString::from(format!("plans-open-{author}")))
        .relative()
        .my(px(t.space.s10))
        .child(tree.sight.mark_opened())
        .child(
            hit(
                tree,
                SharedString::from(format!("plans-close-{author}")),
                None,
            )
            .flex()
            .items_center()
            .gap(px(t.space.s10))
            .px(px(t.space.s12))
            .pt(px(t.space.s12))
            .pb(px(t.space.s6))
            .whitespace_nowrap()
            .on_click(cx.listener(go(None)))
            .child(ui::agent_tile(plan.name(), t.size.chip))
            .child(
                ui::text(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(c.text)
                        .font_weight(t.text.row_selected.weight()),
                    &t.text.row,
                )
                .child(plan.name().to_owned()),
            )
            .children(agent_status(tree, plan).map(|(status, tone)| {
                ui::text(div().flex_shrink_0().text_color(tone), &t.text.status).child(status)
            }))
            .child(ui::icon("chevron-up", t.size.icon - 2.0, c.muted)),
        )
        .child(
            div()
                .px(px(t.space.s14))
                .pb(px(t.space.s14))
                .child(agent(tree, plan, focus, cx)),
        )
}

/// The agents that have published no plan, said in one quiet line under the
/// fleet: by name while they are few, else how many.
pub(super) fn without_plan(agents: &[&str]) -> Option<Div> {
    let (t, c) = (tokens(), colors());
    let line = match agents {
        [] => return None,
        [one] => format!("{one} has not published a plan yet."),
        few if few.len() <= 3 => format!("{} have not published a plan yet.", few.join(", ")),
        many => format!("{} agents have not published a plan yet.", many.len()),
    };
    Some(ui::text(div().px(px(t.space.s8)).text_color(c.muted), &t.text.status).child(line))
}

/// One agent in the fleet: its current direction, what it is on now, what
/// comes next, what it waits on, and the direction after.
fn agent_card(tree: &Tree<'_>, plan: &Plan, cx: &mut Context<ViewPane>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let author = plan.author_id.clone();
    let working = tree.working(&author);
    let agent = Focus {
        author: author.clone(),
        ..Focus::default()
    };
    let mut card = card(SharedString::from(format!("plans-agent-{author}")))
        .p(px(t.space.s6))
        .gap(px(t.space.s2))
        .flex_1()
        // As wide as it can be, from its own width down to the pane's.
        .flex_basis(px(t.size.plan_card))
        .min_w_0()
        .child(
            hit(
                tree,
                SharedString::from(format!("plans-focus-{author}")),
                Some(&author),
            )
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .p(px(t.space.s8))
            .child(ui::agent_tile(plan.name(), t.size.chip))
            .child(
                ui::text(div().min_w_0().text_color(c.text), &t.text.card_title)
                    .child(plan.name().to_owned()),
            )
            .child(div().flex_1())
            .child(
                ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.status)
                    .child("Focus in"),
            )
            .child(ui::icon("chevron-right", t.size.icon - 2.0, c.muted))
            .on_click(cx.listener(go(Some(agent.clone())))),
        );
    let Some(direction) = plan_words::current_direction(plan) else {
        return card
            .child(
                ui::text(div().p(px(t.space.s8)).text_color(c.muted), &t.text.status)
                    .child("No open direction."),
            )
            .children(look_back_line(plan, cx));
    };
    let focus_direction = Focus {
        author: author.clone(),
        direction: Some(direction.node_id.clone()),
        work: None,
    };
    card = card.child(
        hit(
            tree,
            SharedString::from(format!("plans-dir-{}", direction.node_id)),
            None,
        )
        .flex()
        .flex_col()
        .gap(px(t.space.s4))
        .p(px(t.space.s8))
        .on_click(cx.listener(go(Some(focus_direction))))
        .child(ui::reader_label("DIRECTION NOW"))
        .child(
            ui::text(div().text_color(c.text), &t.text.group_title).child(direction.title.clone()),
        )
        .when(!direction.summary.is_empty(), |el| {
            el.child(
                ui::text(div().text_color(c.text_2), &t.text.row).child(direction.summary.clone()),
            )
        })
        .children(strip(direction))
        .child(
            ui::text(div().text_color(c.muted), &t.text.status)
                .child(plan_words::direction_state(direction, working)),
        ),
    );
    let ahead = plan_words::Ahead::of(direction);
    for work in ahead.now.iter().chain(&ahead.waiting) {
        card = card.child(work_link(
            tree,
            &author,
            direction,
            work,
            plan_words::current_step(work).map(|step| (step, c.muted)),
            false,
            cx,
        ));
    }
    if let Some(next) = ahead.next {
        let above = !ahead.now.is_empty() || !ahead.waiting.is_empty();
        card = card.child(work_link(
            tree,
            &author,
            direction,
            next,
            above.then(|| ("Next, the moment something above is done".into(), c.muted)),
            // Said beside it when nothing above says what it waits for.
            !above,
            cx,
        ));
    }
    // What the direction and its work wait on, at most three.
    let mut all = plan_words::tags(tree.fleet, direction, &tree.at_work);
    for work in direction.below() {
        all.extend(plan_words::tags(tree.fleet, work, &tree.at_work));
    }
    if let Some(tags) = tags(&all, &format!("plans-card-{author}"), 3, cx) {
        card = card.child(
            div()
                .px(px(t.space.s8))
                .pt(px(t.space.s2))
                .pb(px(t.space.s8))
                .child(tags),
        );
    }
    let at = plan
        .directions
        .iter()
        .position(|d| d.node_id == direction.node_id)
        .unwrap_or_default();
    let later = &plan.directions[at + 1..];
    if let Some(after) = later.first() {
        card = card.child(
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s4))
                .p(px(t.space.s8))
                .border_t(px(t.size.hairline))
                .border_color(ui::rule())
                .child(ui::reader_label("AFTER THIS DIRECTION"))
                .child(item_line(
                    plan_words::mark(after, working),
                    after.title.clone(),
                    false,
                    (later.len() > 1)
                        .then(|| (format!("and {} more after that", later.len() - 1), c.muted)),
                    None,
                )),
        );
    }
    card.children(look_back_line(plan, cx))
}

/// The line under an agent's card that opens its finished directions.
fn look_back_line(plan: &Plan, cx: &mut Context<ViewPane>) -> Option<Stateful<Div>> {
    if plan.closed.count == 0 {
        return None;
    }
    let author = plan.author_id.clone();
    Some(
        more_line(
            SharedString::from(format!("plans-earlier-{author}")),
            "history",
            match plan.closed.count {
                1 => "1 finished direction, open to look back".to_owned(),
                n => format!("{n} finished directions, open to look back"),
            },
        )
        .on_click({
            let author = author.clone();
            cx.listener(move |pane, _, _, cx| {
                if let Some(plans) = &pane.plans {
                    let author = author.clone();
                    plans.update(cx, |plans, cx| plans.look_back(author, cx));
                }
            })
        }),
    )
}

/// A work item that opens into its steps: its mark, title, a line under it
/// and its state. `next` says "Next" beside one that only waits its turn.
fn work_link(
    tree: &Tree<'_>,
    author: &str,
    direction: &Node,
    work: &Node,
    under: Option<(String, gpui::Rgba)>,
    next: bool,
    cx: &mut Context<ViewPane>,
) -> Stateful<Div> {
    let t = tokens();
    let focus = Focus {
        author: author.to_owned(),
        direction: Some(direction.node_id.clone()),
        work: Some(work.node_id.clone()),
    };
    let working = tree.working(author);
    let state = match work.shown_as {
        Shown::Now => Some((plan_words::on_now(working).to_owned(), tone(work.shown_as))),
        Shown::WaitingOnYou | Shown::WaitingOnAgent => {
            Some((plan_words::work_state(work, working), tone(work.shown_as)))
        }
        _ if next => Some(("Next".to_owned(), colors().muted)),
        _ => None,
    };
    hit(
        tree,
        SharedString::from(format!("plans-work-{}", work.node_id)),
        None,
    )
    .px(px(t.space.s8))
    .py(px(t.space.s6))
    .on_click(cx.listener(go(Some(focus))))
    .child(item_line(
        plan_words::mark(work, working),
        work.title.clone(),
        work.shown_as == Shown::Now,
        under,
        state,
    ))
}

/// One agent's plan, at the focus: its directions, one opened into its
/// work, one work item into its steps.
pub(super) fn agent(
    tree: &Tree<'_>,
    plan: &Plan,
    focus: &Focus,
    cx: &mut Context<ViewPane>,
) -> Div {
    let (t, c) = (tokens(), colors());
    let level = focus.level();
    let lede = match level {
        1 => "Where this agent is heading, in the order it means to take it.",
        2 => "One direction opened into its work, in order.",
        _ => "One piece of work opened into its steps.",
    };
    // In a quick view the agent's card says its name.
    let quick = tree.pane.quick;
    let mut column = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s6))
        .when(!quick, |column| {
            column.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(t.space.s10))
                    .gap_y(px(t.space.s6))
                    .pb(px(t.space.s6))
                    .child(ui::agent_tile(plan.name(), t.size.chip))
                    .child(
                        ui::text(div().text_color(c.text), &t.text.page_title)
                            .child(plan.name().to_owned()),
                    )
                    .child(ui::text(div().text_color(c.muted), &t.text.row).child(lede)),
            )
        });
    if level == 1
        && let Some(why) = why(
            "WHERE THIS IS GOING, AND WHY",
            &plan.author_id,
            &plan.why,
            tree,
            cx,
        )
    {
        column = column.child(
            card("plans-agent-why")
                .px(px(t.space.s14))
                .py(px(t.space.s12))
                .mb(px(t.space.s4))
                .child(why),
        );
    }
    let earlier = tree.unfolded.earlier
        || focus
            .direction
            .as_ref()
            .is_some_and(|id| plan.closed.items.iter().any(|d| &d.node_id == id));
    let mut look_back = None;
    if plan.closed.count > 0 {
        let count = plan.closed.count;
        look_back = Some(
            div().flex().child(
                more_line(
                    "plans-look-back",
                    "history",
                    match (earlier, count) {
                        (true, _) => {
                            "Earlier, finished directions are shown below. Hide them".to_owned()
                        }
                        (false, 1) => "1 finished direction before these. Look back".to_owned(),
                        (false, n) => format!("{n} finished directions before these. Look back"),
                    },
                )
                .on_click({
                    // Hiding them leaves a finished direction in focus for its plan.
                    let author = plan.author_id.clone();
                    cx.listener(move |pane, _, _, cx| {
                        if let Some(plans) = &pane.plans {
                            let author = author.clone();
                            plans.update(cx, |plans, cx| {
                                if earlier {
                                    plans.hide_earlier(author, cx);
                                } else {
                                    plans.unfold(&|unfolded| unfolded.earlier = true, cx);
                                }
                            });
                        }
                    })
                }),
            ),
        );
    }
    // In a quick view looking back ends the agent's card.
    if !quick {
        column = column.children(look_back.take());
    }
    let focused = focus
        .direction
        .as_ref()
        .and_then(|id| plan.directions.iter().position(|d| &d.node_id == id));
    for (at, direction) in plan.directions.iter().enumerate() {
        if quick && focused.is_some_and(|focused| at == focused + 1) {
            column = column.child(
                ui::reader_label("AFTER THIS DIRECTION")
                    .px(px(t.space.s16))
                    .pt(px(t.space.s10)),
            );
        }
        column = column.child(direction_view(tree, plan, focus, direction, cx));
    }
    if earlier {
        for direction in &plan.closed.items {
            column = column.child(direction_view(tree, plan, focus, direction, cx));
        }
        if plan.closed.older.is_some() {
            column = column.child(div().flex().justify_center().child(
                ui::chip("plans-older", "Older finished directions", false).on_click(cx.listener(
                    |pane, _, _, cx| {
                        if let Some(plans) = &pane.plans {
                            plans.update(cx, |plans, cx| plans.read_older(cx));
                        }
                    },
                )),
            ));
        }
    }
    column.children(look_back)
}

/// A direction at the focus: a full card at the plan's level, opened into
/// its work when in focus, else one line.
fn direction_view(
    tree: &Tree<'_>,
    plan: &Plan,
    focus: &Focus,
    direction: &Node,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let level = focus.level();
    let id = &direction.node_id;
    let working = tree.working(&plan.author_id);
    let in_focus = focus.direction.as_ref() == Some(id);
    let into = Focus {
        author: plan.author_id.clone(),
        direction: Some(id.clone()),
        work: None,
    };
    let out = Focus {
        author: plan.author_id.clone(),
        ..Focus::default()
    };
    let state = || {
        ui::text(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.muted),
            &t.text.status,
        )
        .child(plan_words::direction_state(direction, working))
    };
    if level > 1 && !in_focus {
        return hit(
            tree,
            SharedString::from(format!("plans-slim-{id}")),
            Some(id),
        )
        .px(px(t.space.s14))
        .py(px(t.space.s8))
        .on_click(cx.listener(go(Some(into))))
        .child(item_line(
            plan_words::mark(direction, working),
            direction.title.clone(),
            false,
            None,
            Some((plan_words::direction_state(direction, working), c.muted)),
        ))
        .into_any_element();
    }
    // The title, what it is for and how far it is, beside its mark.
    // `marked` keeps its title in sight when the keyboard is on it.
    let said = |marked: bool| {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .child(
                div()
                    .flex()
                    // The state drops under a title it cannot sit beside.
                    .flex_wrap()
                    .items_start()
                    .gap_x(px(t.space.s12))
                    .gap_y(px(t.space.s2))
                    .when(marked && tree.keyed(id), |el| {
                        el.relative().child(tree.sight.mark())
                    })
                    .child(
                        ui::text(
                            div()
                                .flex_1()
                                .flex_basis(px(t.size.plan_title))
                                .min_w_0()
                                .text_color(c.text),
                            &t.text.group_title,
                        )
                        .child(direction.title.clone()),
                    )
                    // A quick view's card says it in its head.
                    .when(!(marked && tree.pane.quick), |el| el.child(state())),
            )
            .when(!direction.summary.is_empty(), |el| {
                el.child(
                    ui::text(div().text_color(c.text_2), &t.text.row)
                        .child(direction.summary.clone()),
                )
            })
            .children(strip(direction))
    };
    let mark = || {
        div()
            .pt(px(t.space.s4))
            .child(ui::step_dot(plan_words::mark(direction, working)))
    };
    if !in_focus {
        // The plan's level: what is on now, what comes next, what it waits on.
        let mut card = card(SharedString::from(format!("plans-card-dir-{id}")))
            .p(px(t.space.s4))
            .child(
                hit(
                    tree,
                    SharedString::from(format!("plans-head-{id}")),
                    Some(id),
                )
                .flex()
                .items_start()
                .gap(px(t.space.s10))
                .p(px(t.space.s10))
                .on_click(cx.listener(go(Some(into))))
                .child(mark())
                .child(said(false))
                .child(div().pt(px(t.space.s4)).child(ui::icon(
                    "chevron-right",
                    t.size.icon - 2.0,
                    c.faint,
                ))),
            );
        let ahead = plan_words::Ahead::of(direction);
        let mut body = div()
            .flex()
            .flex_col()
            .pl(px(t.size.plan_dot + t.space.s12))
            .pr(px(t.space.s6))
            .pb(px(t.space.s6));
        let mut any = false;
        for work in ahead.now.iter().chain(&ahead.waiting) {
            any = true;
            body = body.child(work_link(
                tree,
                &plan.author_id,
                direction,
                work,
                plan_words::current_step(work).map(|step| (step, c.muted)),
                false,
                cx,
            ));
        }
        if let Some(next) = ahead.next {
            any = true;
            body = body.child(work_link(
                tree,
                &plan.author_id,
                direction,
                next,
                None,
                true,
                cx,
            ));
        }
        if any {
            card = card.child(body);
        }
        let mut all = plan_words::tags(tree.fleet, direction, &tree.at_work);
        for work in direction.below() {
            all.extend(
                plan_words::tags(tree.fleet, work, &tree.at_work)
                    .into_iter()
                    .filter(|tag| !tag.text.starts_with("Unblocks")),
            );
        }
        if let Some(tags) = tags(&all, &format!("plans-dir-{id}"), 3, cx) {
            card = card.child(
                div()
                    .pl(px(t.size.plan_dot + t.space.s20))
                    .pr(px(t.space.s10))
                    .pb(px(t.space.s10))
                    .child(tags),
            );
        }
        return card.into_any_element();
    }
    // In focus: an edge a step stronger, its explanation, then its work.
    let mut head = said(true);
    if let Some(why) = why("WHY THESE, IN THIS ORDER", id, &direction.why, tree, cx) {
        head = head.child(why.pt(px(t.space.s8)));
    }
    if let Some(tags) = tags(
        &plan_words::tags(tree.fleet, direction, &tree.at_work),
        &format!("plans-dir-{id}"),
        usize::MAX,
        cx,
    ) {
        head = head.child(tags.pt(px(t.space.s4)));
    }
    if !direction.links.is_empty() {
        head = head.child(links(id, &direction.links, cx).pt(px(t.space.s4)));
    }
    head = head.children(references(tree, id, &direction.references, cx));
    // In a quick view it is the agent's card that holds it.
    let card = if tree.pane.quick {
        let now = plan_words::current_direction(plan).is_some_and(|d| &d.node_id == id);
        div()
            .id(SharedString::from(format!("plans-card-dir-{id}")))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s6))
                    // Over the work's group labels.
                    .px(px(t.space.s16))
                    .pt(px(t.space.s6))
                    .pb(px(t.space.s4))
                    .child(ui::reader_label(if now {
                        "DIRECTION NOW"
                    } else {
                        "DIRECTION"
                    }))
                    .child(head),
            )
    } else {
        card(SharedString::from(format!("plans-card-dir-{id}")))
            .border_color(ui::rule_strong())
            .my(px(t.space.s4))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(t.space.s10))
                    .px(px(t.space.s14))
                    .pt(px(t.space.s14))
                    .pb(px(t.space.s10))
                    .child(mark())
                    .child(head)
                    .child(
                        ui::icon_button(
                            SharedString::from(format!("plans-head-{id}")),
                            "chevron-up",
                        )
                        .on_click(cx.listener(go(Some(out)))),
                    ),
            )
    };
    let note = |text: &'static str| {
        ui::text(
            div()
                .pl(px(t.size.plan_dot + t.space.s24))
                .pr(px(t.space.s14))
                .pb(px(t.space.s14))
                .text_color(c.muted),
            &t.text.status,
        )
        .child(text)
    };
    let work = direction.below();
    if direction.shown_as.closed() && direction.work.is_none() {
        // Read with its work once in focus.
        return card.child(note("Reading its work…")).into_any_element();
    }
    if work.is_empty() && direction.shown_as.closed() {
        // Finished or dropped with no work written: it will not get any.
        return card
            .child(note("It was closed with no work written under it."))
            .into_any_element();
    }
    if work.is_empty() {
        let text = if direction.outline_note.is_empty() {
            format!(
                "{} breaks a direction into work when it becomes the next one.",
                plan.name()
            )
        } else {
            direction.outline_note.clone()
        };
        return card
            .child(
                div()
                    .pl(px(t.size.plan_dot + t.space.s24))
                    .pr(px(t.space.s14))
                    .pb(px(t.space.s14))
                    .child(outline("Direction only, on purpose", text)),
            )
            .into_any_element();
    }
    let (groups, hidden) = work_groups(tree.unfolded, focus, direction);
    let mut rows = div()
        .flex()
        .flex_col()
        .px(px(t.space.s8))
        .pb(px(t.space.s10));
    for (at, (label, items)) in groups.into_iter().enumerate() {
        if items.is_empty() {
            continue;
        }
        // The second group is what is on now: worked on only while the
        // agent runs.
        let label = if at == 1 && !working {
            "CURRENT"
        } else {
            label
        };
        rows = rows.child(
            ui::reader_label(label)
                .px(px(t.space.s8))
                .pt(px(t.space.s10))
                .pb(px(t.space.s4)),
        );
        let finished = at == 0;
        if finished && hidden > 0 {
            let key = id.clone();
            rows = rows.child(
                more_line(
                    SharedString::from(format!("plans-finished-{id}")),
                    "chevron-down",
                    match hidden {
                        1 => "1 finished earlier in this direction".to_owned(),
                        n => format!("{n} finished earlier in this direction"),
                    },
                )
                .on_click(cx.listener(unfold(move |unfolded| {
                    unfolded.finished.insert(key.clone());
                }))),
            );
        }
        for item in items.into_iter().skip(if finished { hidden } else { 0 }) {
            rows = rows.child(work_row(tree, plan, focus, direction, item, cx));
        }
    }
    card.child(rows).into_any_element()
}

/// A direction's work in the groups it is drawn in, each once, its items in
/// the plan's order: finished, now, waiting, next. The finished show their
/// last two unless all are asked for; how many are hidden.
#[allow(clippy::type_complexity)]
fn work_groups<'a>(
    unfolded: &Unfolded,
    focus: &Focus,
    direction: &'a Node,
) -> (Vec<(&'static str, Vec<&'a Node>)>, usize) {
    let work = direction.below();
    let done: Vec<&Node> = work.iter().filter(|w| w.shown_as.closed()).collect();
    let parallel = work.iter().filter(|w| w.shown_as == Shown::Now).count() > 1;
    let all_finished = unfolded.finished.contains(&direction.node_id)
        || direction.shown_as.closed()
        || focus
            .work
            .as_ref()
            .is_some_and(|open| done.iter().any(|w| &w.node_id == open));
    let hidden = if all_finished {
        0
    } else {
        done.len().saturating_sub(2)
    };
    let finished = if direction.shown_as.closed() {
        "FINISHED, IN THE ORDER IT HAPPENED"
    } else {
        "FINISHED RECENTLY"
    };
    let groups = vec![
        (finished, done),
        (
            if parallel {
                "WORKING ON NOW, IN PARALLEL"
            } else {
                "WORKING ON NOW"
            },
            work.iter().filter(|w| w.shown_as == Shown::Now).collect(),
        ),
        (
            "WAITING",
            work.iter().filter(|w| w.shown_as.waits()).collect(),
        ),
        (
            "NEXT, IN THIS ORDER",
            work.iter()
                .filter(|w| !w.shown_as.closed() && w.shown_as != Shown::Now && !w.shown_as.waits())
                .collect(),
        ),
    ];
    (groups, hidden)
}

/// What the keyboard moves through where the plans are: the agents, an
/// agent's directions, a direction's work, or a work item's steps, as drawn,
/// with where Enter goes from each: a focus, or a step to open.
pub(super) fn keyable(
    fleet: &Fleet,
    plan: Option<&Plan>,
    focus: Option<&Focus>,
    unfolded: &Unfolded,
) -> Vec<(String, Result<Focus, String>)> {
    let Some(focus) = focus else {
        return fleet
            .plans
            .iter()
            .map(|plan| {
                let to = Focus {
                    author: plan.author_id.clone(),
                    ..Focus::default()
                };
                (plan.author_id.clone(), Ok(to))
            })
            .collect();
    };
    let Some(plan) = plan
        .filter(|plan| plan.author_id == focus.author)
        .or_else(|| {
            fleet
                .plans
                .iter()
                .find(|plan| plan.author_id == focus.author)
        })
    else {
        return Vec::new();
    };
    let directions = || {
        let earlier = unfolded.earlier
            || focus
                .direction
                .as_ref()
                .is_some_and(|id| plan.closed.items.iter().any(|d| &d.node_id == id));
        plan.directions
            .iter()
            .chain(plan.closed.items.iter().filter(move |_| earlier))
    };
    let to = |direction: &Node, work: Option<&Node>| Focus {
        author: plan.author_id.clone(),
        direction: Some(direction.node_id.clone()),
        work: work.map(|work| work.node_id.clone()),
    };
    let Some(direction) = directions().find(|d| Some(&d.node_id) == focus.direction.as_ref())
    else {
        return directions()
            .map(|direction| (direction.node_id.clone(), Ok(to(direction, None))))
            .collect();
    };
    let Some(work) = direction
        .below()
        .iter()
        .find(|w| Some(&w.node_id) == focus.work.as_ref())
    else {
        let (groups, hidden) = work_groups(unfolded, focus, direction);
        return groups
            .into_iter()
            .enumerate()
            .flat_map(|(at, (_, items))| items.into_iter().skip(if at == 0 { hidden } else { 0 }))
            .map(|work| (work.node_id.clone(), Ok(to(direction, Some(work)))))
            .collect();
    };
    work.below()
        .iter()
        .map(|step| (step.node_id.clone(), Err(step.node_id.clone())))
        .collect()
}

/// The note of a node planned only in outline.
fn outline(title: &'static str, note: String) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_col()
        .gap(px(t.space.s4))
        .px(px(t.space.s14))
        .py(px(t.space.s12))
        .rounded(px(t.radius.slot))
        .border(px(t.size.hairline))
        .border_dashed()
        .border_color(ui::rule_strong())
        .child(
            ui::text(
                div()
                    .text_color(c.text)
                    .font_weight(t.text.row_selected.weight()),
                &t.text.row,
            )
            .child(title),
        )
        .child(ui::text(div().text_color(c.text_2), &t.text.row).child(note))
}

/// A work item in its direction: one line, or, in focus, a card of its own
/// with its explanation, steps, what it produced and its references.
fn work_row(
    tree: &Tree<'_>,
    plan: &Plan,
    focus: &Focus,
    direction: &Node,
    work: &Node,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let id = &work.node_id;
    let open = focus.work.as_ref() == Some(id);
    let to = Focus {
        author: plan.author_id.clone(),
        direction: Some(direction.node_id.clone()),
        work: (!open).then(|| id.clone()),
    };
    let working = tree.working(&plan.author_id);
    let state = (plan_words::work_state(work, working), tone(work.shown_as));
    if !open {
        let now = work.shown_as == Shown::Now;
        // What it is for, at the direction's level; the step it is on comes
        // under that, each when there is one.
        let under = if work.shown_as.closed() || focus.level() != 2 || work.summary.is_empty() {
            None
        } else {
            Some((work.summary.clone(), c.muted))
        };
        let step = now.then(|| plan_words::current_step(work)).flatten();
        let mut row = div().flex().flex_col().child(
            hit(
                tree,
                SharedString::from(format!("plans-row-{id}")),
                Some(id),
            )
            .px(px(t.space.s8))
            .py(px(t.space.s6))
            .on_click(cx.listener(go(Some(to))))
            .child(item_line(
                plan_words::mark(work, working),
                work.title.clone(),
                now,
                under,
                Some(state),
            ))
            .children(step.map(|step| {
                ui::text(
                    div()
                        .pl(px(t.size.plan_dot + t.space.s10))
                        .pt(px(t.space.s2))
                        .text_color(c.text_2),
                    &t.text.status,
                )
                .child(step)
            })),
        );
        if let Some(tags) = tags(
            &plan_words::tags(tree.fleet, work, &tree.at_work),
            &format!("plans-row-{id}"),
            usize::MAX,
            cx,
        ) {
            row = row.child(
                div()
                    .pl(px(t.size.plan_dot + t.space.s18))
                    .pr(px(t.space.s8))
                    .pb(px(t.space.s8))
                    .child(tags),
            );
        }
        return row.into_any_element();
    }
    let mut said = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(t.space.s4))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap_x(px(t.space.s12))
                .gap_y(px(t.space.s2))
                // Its title is what is kept in sight: the card may be taller
                // than the pane.
                .when(tree.keyed(id), |el| el.relative().child(tree.sight.mark()))
                .child(
                    ui::text(
                        div()
                            .flex_1()
                            .flex_basis(px(t.size.plan_title))
                            .min_w_0()
                            .text_color(c.text),
                        &t.text.group_title,
                    )
                    .child(work.title.clone()),
                )
                .child(
                    ui::text(
                        div()
                            .flex_shrink_0()
                            .pt(px(t.space.s2))
                            .whitespace_nowrap()
                            .text_color(state.1),
                        &t.text.status,
                    )
                    .child(state.0),
                ),
        );
    if !work.summary.is_empty() {
        said = said.child(
            ui::text(div().text_color(c.text_2), &t.text.row).child(super::selection::text(
                tree.pane,
                &work.summary,
                cx,
            )),
        );
    }
    if let Some(why) = why("WHY THIS IS NEEDED", id, &work.why, tree, cx) {
        said = said.child(why.pt(px(t.space.s8)));
    }
    let inset = t.size.plan_dot + t.space.s10;
    let mut card = div()
        .id(SharedString::from(format!("plans-open-{id}")))
        .flex()
        .flex_col()
        .gap(px(t.space.s10))
        .my(px(t.space.s4))
        .px(px(t.space.s12))
        .pt(px(t.space.s12))
        .pb(px(t.space.s10))
        .rounded(px(t.radius.popover))
        .border(px(t.size.hairline))
        .border_color(ui::rule_strong())
        // A step lighter than the direction's card it sits on.
        .bg(c.hover)
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(t.space.s10))
                .child(
                    div()
                        .pt(px(t.space.s4))
                        .child(ui::step_dot(plan_words::mark(work, working))),
                )
                .child(said)
                .child(
                    ui::icon_button(SharedString::from(format!("plans-row-{id}")), "chevron-up")
                        .on_click(cx.listener(go(Some(to)))),
                ),
        );
    if let Some(tags) = tags(
        &plan_words::tags(tree.fleet, work, &tree.at_work),
        &format!("plans-row-{id}"),
        usize::MAX,
        cx,
    ) {
        card = card.child(div().pl(px(inset)).child(tags));
    }
    // A part of the card under a rule of its own.
    let part = || {
        div()
            .flex()
            .flex_col()
            .pt(px(t.space.s8))
            .border_t(px(t.size.hairline))
            .border_color(ui::rule_strong())
    };
    let note = |text: &'static str| {
        ui::text(div().pl(px(inset)).text_color(c.muted), &t.text.status).child(text)
    };
    let steps = work.below();
    if work.steps.is_none() {
        // The fleet's copy, until the plan is read whole.
        card = card.child(note("Reading its steps…"));
    } else if steps.is_empty() && work.shown_as.closed() {
        // Finished or dropped with no steps written: it will not get any.
        card = card.child(note("It was closed with no steps written under it."));
    } else if steps.is_empty() {
        let text = if work.outline_note.is_empty() {
            format!(
                "{} writes the steps when it starts this. Until then the title is the whole plan.",
                plan.name()
            )
        } else {
            work.outline_note.clone()
        };
        card = card.child(div().pl(px(inset)).child(outline("No steps yet", text)));
    } else {
        let label = if steps.iter().all(|s| s.shown_as.closed()) {
            "STEPS, AS THEY HAPPENED"
        } else if steps
            .iter()
            .all(|s| !s.shown_as.closed() && s.shown_as != Shown::Now)
        {
            "STEPS, PLANNED AHEAD"
        } else {
            "STEPS"
        };
        let mut list = part().child(
            ui::reader_label(label)
                .px(px(t.space.s6))
                .pb(px(t.space.s4)),
        );
        for step in steps {
            list = list.child(step_row(tree, step, cx));
        }
        card = card.child(list);
    }
    if !work.links.is_empty() {
        card = card.child(
            part()
                .gap(px(t.space.s6))
                .px(px(t.space.s6))
                .child(ui::reader_label("WHAT IT PRODUCED, AND HOW IT WAS CHECKED"))
                .child(links(id, &work.links, cx)),
        );
    }
    card.children(references(tree, id, &work.references, cx))
        .into_any_element()
}

/// A step: its mark, title and state; opened, its note and links.
fn step_row(tree: &Tree<'_>, step: &Node, cx: &mut Context<ViewPane>) -> Div {
    let (t, c) = (tokens(), colors());
    let id = step.node_id.clone();
    // Steps are drawn only of the plan in focus.
    let working = tree.focus_working();
    let open = tree.unfolded.step.as_deref() == Some(id.as_str());
    let mut row = div().flex().flex_col().child(
        // On the open work item's ground, which is the hover ground: a
        // faint lift under the pointer, apart from the keyboard's place.
        hit_on(
            tree,
            SharedString::from(format!("plans-step-{id}")),
            Some(&id),
            ui::rule(),
        )
        .p(px(t.space.s6))
        .on_click(cx.listener(unfold({
            let id = id.clone();
            move |unfolded| {
                unfolded.step = (unfolded.step.as_deref() != Some(id.as_str())).then(|| id.clone());
            }
        })))
        .child(item_line(
            plan_words::mark(step, working),
            step.title.clone(),
            step.shown_as == Shown::Now,
            None,
            Some((
                plan_words::step_state(step, working).to_owned(),
                tone(step.shown_as),
            )),
        )),
    );
    if open {
        let mut detail = div()
            .pl(px(t.size.plan_dot + t.space.s16))
            .pr(px(t.space.s6))
            .pb(px(t.space.s10))
            .flex()
            .flex_col()
            .gap(px(t.space.s8));
        if !step.note.is_empty() {
            detail = detail.child(
                ui::text(div().text_color(c.text_2), &t.text.row)
                    .child(super::selection::text(tree.pane, &step.note, cx)),
            );
        }
        if !step.links.is_empty() {
            detail = detail.child(links(&id, &step.links, cx));
        }
        detail = detail.children(tags(
            &plan_words::tags(tree.fleet, step, &tree.at_work),
            &format!("plans-step-{id}"),
            usize::MAX,
            cx,
        ));
        row = row.child(detail);
    }
    row
}

/// A node's reference lines, closed until asked for: the context the agent
/// had, off the reading path.
fn references(
    tree: &Tree<'_>,
    id: &str,
    lines: &[String],
    cx: &mut Context<ViewPane>,
) -> Option<Div> {
    let (t, c) = (tokens(), colors());
    if lines.is_empty() {
        return None;
    }
    let shown = tree.unfolded.references.contains(id);
    let mut column = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(t.space.s4))
        .child(
            more_line(
                SharedString::from(format!("plans-refs-{id}")),
                if shown {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                "References and the context the agent had".to_owned(),
            )
            .on_click(cx.listener(unfold({
                let id = id.to_owned();
                move |unfolded| {
                    if !unfolded.references.remove(&id) {
                        unfolded.references.insert(id.clone());
                    }
                }
            }))),
        );
    if shown {
        let mut list = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s2))
            .max_w_full()
            .min_w_0()
            .mx(px(t.space.s6))
            .px(px(t.space.s10))
            .py(px(t.space.s8))
            .rounded(px(t.radius.row))
            .border(px(t.size.hairline))
            .border_color(ui::rule())
            .bg(c.panel);
        for line in lines {
            list = list.child(
                ui::text(
                    div().font_family(t.font.mono.clone()).text_color(c.muted),
                    &t.text.meta,
                )
                .child(super::selection::text(tree.pane, line, cx)),
            );
        }
        column = column.child(list);
    }
    Some(column)
}

/// A node's links as small chips, each saying what kind of thing it is
/// before its title: documents, responses and sheets open in their
/// sections, issues and pull requests on GitHub. Only the chip opens it.
fn links(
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
            chip.text_color(c.muted).child(
                div()
                    .min_w_0()
                    .child(format!("{} (no longer found)", link.title)),
            )
        } else if !super::decisions::opens(&link.target) {
            chip.text_color(c.text_2)
                .child(div().min_w_0().child(link.title.clone()))
        } else {
            chip.text_color(c.text)
                .cursor_pointer()
                .hover(|el| el.border_color(colors().faint))
                .child(div().min_w_0().child(link.title.clone()))
                .on_click(cx.listener(move |pane, _, window, cx| {
                    super::decisions::open_link(pane, &link, window, cx);
                }))
        });
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_roster::views::agent_plans::{Closed, NodeState};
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
