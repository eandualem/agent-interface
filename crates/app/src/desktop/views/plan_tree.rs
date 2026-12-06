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
    pub references: bool,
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
}

impl<'a> Tree<'a> {
    /// Whether the keyboard is on `id`.
    fn keyed(&self, id: &str) -> bool {
        self.key == Some(id)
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
        let state = &mut pane.reports.waiting;
        match &decision {
            Some(id) => state.point_at(id),
            None if state.history => state.show_history(false),
            None => {}
        }
        pane.open_section(super::Section::Waiting, window, cx);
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

/// The second row: back, the path, and the zoom.
pub(super) fn toolbar(tree: &Tree<'_>, cx: &mut Context<ViewPane>) -> Div {
    let (t, c) = (tokens(), colors());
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
    let mut zoom = ui::segments();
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
        let mut segment = ui::segment(
            SharedString::from(format!("plans-zoom-{at}")),
            label,
            level == at,
        );
        if possible {
            segment = segment.on_click(cx.listener(go(to(at))));
        }
        zoom = zoom.child(segment);
    }
    let mut path = div().flex().items_center().gap(px(t.space.s6)).min_w_0();
    if let (Some(focus), Some(plan)) = (tree.focus, plan) {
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
        path =
            path.child(ui::icon_button("plans-out", "chevron-left").on_click(cx.listener(go(out))));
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
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(if at == last { c.text } else { c.text_2 })
                    .when(at == last, |el| {
                        el.font_weight(t.text.row_selected.weight())
                    }),
                &t.text.row,
            )
            .child(label);
            path = path.child(if at == last {
                crumb
            } else {
                crumb
                    .cursor_pointer()
                    .hover(|el| el.text_color(colors().text))
                    .on_click(cx.listener(go(to)))
            });
        }
    } else {
        path = path.child(
            ui::text(
                div()
                    .text_color(c.text)
                    .font_weight(t.text.row_selected.weight()),
                &t.text.row,
            )
            .child("All agents"),
        );
    }
    ui::view_toolbar()
        .child(path)
        .child(div().flex_1())
        .child(zoom)
        .child(
            ui::icon_button("plans-refresh", "refresh-cw").on_click(cx.listener(
                |pane, _, _, cx| {
                    if let Some(plans) = &pane.plans {
                        plans.update(cx, |plans, cx| plans.refresh(cx));
                    }
                },
            )),
        )
}

/// The marks and what they say, and that a plan holds no dates.
pub(super) fn legend() -> Div {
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
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(t.space.s14))
            .gap_y(px(t.space.s6))
            .px(px(t.space.s24))
            .py(px(t.space.s10))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(entry(ui::Step::Now, "working now"))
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

/// A strip with one segment per work item, coloured by its state.
fn strip(direction: &Node) -> Option<Div> {
    let (t, c) = (tokens(), colors());
    let work = direction.below();
    if work.is_empty() {
        return None;
    }
    let mut strip = div().flex().gap(px(t.space.s4)).mt(px(t.space.s4));
    for work in work {
        let segment = div()
            .w(px(t.space.s28 + t.space.s16))
            .h(px(3.0))
            .rounded(px(1.5));
        strip = strip.child(match work.shown_as {
            Shown::Done => segment.bg(c.ok),
            Shown::Now => segment.bg(c.accent),
            Shown::WaitingOnYou => segment.bg(c.attention),
            Shown::WaitingOnAgent => segment.bg(c.info),
            Shown::Outline => segment
                .border(px(t.size.hairline))
                .border_dashed()
                .border_color(c.faint),
            _ => segment.bg(c.line_strong),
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
            .px(px(t.space.s8))
            .py(px(t.space.s2))
            .rounded(px(t.radius.popover))
            .border(px(t.size.hairline)),
        &t.text.status,
    );
    match &tag.to {
        To::Decision(decision) => pill
            .border_color(c.attention)
            .text_color(c.attention_text)
            .cursor_pointer()
            .child(ui::step_dot(ui::Step::Waits))
            .child(div().min_w_0().child(tag.text.clone()))
            .on_click(cx.listener(waiting(Some(decision.clone())))),
        To::Node { author_id, node_id } => {
            let mut pill = pill
                .border_color(c.line_strong)
                .text_color(c.info)
                .child(ui::icon("link-2", t.size.icon - 2.0, c.muted))
                .child(div().min_w_0().child(tag.text.clone()));
            if let Some(status) = &tag.status {
                pill = pill.child(
                    div()
                        .pl(px(t.space.s6))
                        .border_l(px(t.size.hairline))
                        .border_color(c.line)
                        .text_color(c.muted)
                        .child(status.clone()),
                );
            }
            pill.cursor_pointer()
                .on_click(cx.listener(go_to(author_id.clone(), node_id.clone())))
        }
        To::Nothing => pill
            .border_color(c.line)
            .text_color(c.text_2)
            .child(tag.text.clone()),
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

/// A line with a mark: a work item or a direction, its title and a second
/// line under it, with its state at the right.
fn item_line(
    mark: ui::Step,
    title: impl Into<SharedString>,
    under: Option<(String, gpui::Rgba)>,
    state: Option<(String, gpui::Rgba)>,
) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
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
                    ui::text(
                        div()
                            .text_color(c.text)
                            .font_weight(t.text.row_selected.weight()),
                        &t.text.row,
                    )
                    .child(title.into()),
                )
                .children(under.map(|(text, color)| {
                    ui::text(div().text_color(color), &t.text.status).child(text)
                })),
        )
        .children(state.map(|(text, color)| {
            ui::text(div().flex_shrink_0().text_color(color), &t.text.status).child(text)
        }))
}

/// A state's colour: the accent while working, attention while it waits on
/// the owner, `info` on another agent, else muted.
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
                ui::text(div().text_color(c.text), &t.text.doc_body)
                    .child(super::selection::text(tree.pane, paragraph, cx)),
            );
        }
    } else {
        text = text.child(
            ui::text(div().text_color(c.text).line_clamp(3), &t.text.doc_body)
                .child(paragraphs.join(" ")),
        );
    }
    let key = key.to_owned();
    Some(
        div()
            .flex()
            .flex_col()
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

/// A card's frame.
fn card(id: impl Into<SharedString>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex()
        .flex_col()
        .gap(px(t.space.s10))
        .p(px(t.space.s14))
        .rounded(px(t.radius.popover))
        .border(px(t.size.hairline))
        .border_color(c.line)
        .bg(c.surface)
}

/// The fleet: every agent's current direction side by side, then who waits
/// on whom.
pub(super) fn fleet(tree: &Tree<'_>, cx: &mut Context<ViewPane>) -> Div {
    let (t, c) = (tokens(), colors());
    let mut column = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s14))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(t.space.s10))
                .child(ui::text(div().text_color(c.text), &t.text.page_title).child("Everyone's plan, side by side"))
                .child(
                    ui::text(div().text_color(c.text_2), &t.text.body).child(
                        "Each agent's direction, what it is on now and what follows. Pick anything to focus in.",
                    ),
                ),
        );
    let mut cards = div().flex().flex_wrap().items_start().gap(px(t.space.s14));
    for plan in &tree.fleet.plans {
        cards = cards.child(agent_card(tree, plan, cx));
    }
    column = column.child(cards);
    let (ties, on_you) = plan_words::ties(tree.fleet);
    if !ties.is_empty() || on_you > 0 {
        let mut between = card("plans-between")
            .gap(px(t.space.s6))
            .child(ui::reader_label("BETWEEN AGENTS"));
        for (at, tie) in ties.into_iter().enumerate() {
            let side = |id: String, text: String| {
                ui::text(
                    div()
                        .id(SharedString::from(id))
                        .flex_1()
                        .min_w_0()
                        .text_color(c.text)
                        .cursor_pointer()
                        .hover(|el| el.text_color(colors().accent_text)),
                    &t.text.row,
                )
                .child(text)
            };
            between =
                between.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s10))
                        .py(px(t.space.s8))
                        .border_t(px(t.size.hairline))
                        .border_color(c.line)
                        .child(
                            side(format!("plans-tie-from-{at}"), tie.from)
                                .on_click(cx.listener(go(Some(Focus::of(tie.from_place))))),
                        )
                        .child(ui::text(div().text_color(c.info), &t.text.status).child("waits on"))
                        .child(side(format!("plans-tie-to-{at}"), tie.to).on_click(
                            cx.listener(go_to(tie.to_node.0.clone(), tie.to_node.1.clone())),
                        ))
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
                        .pt(px(t.space.s8))
                        .border_t(px(t.size.hairline))
                        .border_color(c.line)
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
        column = column.child(between);
    }
    column
}

/// The agents that have published no plan, named under the fleet.
pub(super) fn without_plan(agents: &[&str]) -> Option<Stateful<Div>> {
    let (t, c) = (tokens(), colors());
    if agents.is_empty() {
        return None;
    }
    let names = agents.join(", ");
    Some(
        card("plans-without")
            .gap(px(t.space.s4))
            .child(ui::reader_label("NO PLAN YET"))
            .child(
                ui::text(div().text_color(c.text_2), &t.text.row).child(match agents.len() {
                    1 => format!("{names} has not published a plan yet."),
                    _ => format!("{names} have not published a plan yet."),
                }),
            ),
    )
}

/// One agent in the fleet: its current direction, what it is on now, what
/// comes next, what it waits on, and the direction after.
fn agent_card(tree: &Tree<'_>, plan: &Plan, cx: &mut Context<ViewPane>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let author = plan.author_id.clone();
    let agent = Focus {
        author: author.clone(),
        ..Focus::default()
    };
    let mut card = card(SharedString::from(format!("plans-agent-{author}")))
        .when(tree.keyed(&author), |el| {
            el.border_color(c.accent)
                .relative()
                .child(tree.sight.mark())
        })
        .flex_1()
        // As wide as it can be, from its own width down to the pane's.
        .flex_basis(px(t.size.plan_card))
        .min_w_0()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(initial(plan.name()))
                .child(
                    ui::text(div().text_color(c.text), &t.text.card_title)
                        .child(plan.name().to_owned()),
                )
                .child(div().flex_1())
                .child(
                    ui::text(
                        div()
                            .id(SharedString::from(format!("plans-focus-{author}")))
                            .flex()
                            .items_center()
                            .gap(px(t.space.s4))
                            .text_color(c.text_2)
                            .cursor_pointer()
                            .hover(|el| el.text_color(colors().text)),
                        &t.text.status,
                    )
                    .child("Focus in")
                    .child(ui::icon("chevron-right", t.size.icon - 2.0, c.faint))
                    .on_click(cx.listener(go(Some(agent.clone())))),
                ),
        );
    let Some(direction) = plan_words::current_direction(plan) else {
        return card
            .child(ui::text(div().text_color(c.muted), &t.text.status).child("No open direction."))
            .children(look_back_line(plan, cx));
    };
    let focus_direction = Focus {
        author: author.clone(),
        direction: Some(direction.node_id.clone()),
        work: None,
    };
    card = card.child(ui::reader_label("DIRECTION NOW")).child(
        div()
            .id(SharedString::from(format!(
                "plans-dir-{}",
                direction.node_id
            )))
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .cursor_pointer()
            .on_click(cx.listener(go(Some(focus_direction))))
            .child(
                ui::text(div().text_color(c.text), &t.text.card_title)
                    .child(direction.title.clone()),
            )
            .when(!direction.summary.is_empty(), |el| {
                el.child(
                    ui::text(div().text_color(c.text_2), &t.text.row)
                        .child(direction.summary.clone()),
                )
            })
            .children(strip(direction))
            .child(
                ui::text(div().text_color(c.muted), &t.text.status)
                    .child(plan_words::direction_state(direction)),
            ),
    );
    let ahead = plan_words::Ahead::of(direction);
    let mut items = div().flex().flex_col().gap(px(t.space.s10));
    for work in ahead.now.iter().chain(&ahead.waiting) {
        items = items.child(work_link(
            &author,
            direction,
            work,
            plan_words::current_step(work).map(|step| (step, c.text_2)),
            cx,
        ));
    }
    if let Some(next) = ahead.next {
        let above = !ahead.now.is_empty() || !ahead.waiting.is_empty();
        items = items.child(work_link(
            &author,
            direction,
            next,
            above.then(|| ("Next, the moment something above is done".into(), c.muted)),
            cx,
        ));
    }
    card = card.child(items);
    // What the direction and its work wait on, at most three.
    let mut all = plan_words::tags(tree.fleet, direction);
    for work in direction.below() {
        all.extend(plan_words::tags(tree.fleet, work));
    }
    card = card.children(tags(&all, &format!("plans-card-{author}"), 3, cx));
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
                .gap(px(t.space.s6))
                .pt(px(t.space.s8))
                .border_t(px(t.size.hairline))
                .border_color(c.line)
                .child(ui::reader_label("AFTER THIS DIRECTION"))
                .child(item_line(
                    plan_words::mark(after),
                    after.title.clone(),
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
    let (t, c) = (tokens(), colors());
    if plan.closed.count == 0 {
        return None;
    }
    let author = plan.author_id.clone();
    Some(
        ui::text(
            div()
                .id(SharedString::from(format!("plans-earlier-{author}")))
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .text_color(c.muted)
                .cursor_pointer()
                .hover(|el| el.text_color(colors().text)),
            &t.text.status,
        )
        .child(ui::icon("history", t.size.icon - 2.0, c.muted))
        .child(match plan.closed.count {
            1 => "1 finished direction, open to look back".to_owned(),
            n => format!("{n} finished directions, open to look back"),
        })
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
/// and its state.
fn work_link(
    author: &str,
    direction: &Node,
    work: &Node,
    under: Option<(String, gpui::Rgba)>,
    cx: &mut Context<ViewPane>,
) -> Stateful<Div> {
    let focus = Focus {
        author: author.to_owned(),
        direction: Some(direction.node_id.clone()),
        work: Some(work.node_id.clone()),
    };
    let state = match work.shown_as {
        Shown::Now => Some(("Working".to_owned(), tone(work.shown_as))),
        Shown::WaitingOnYou | Shown::WaitingOnAgent => {
            Some((plan_words::work_state(work), tone(work.shown_as)))
        }
        _ => None,
    };
    div()
        .id(SharedString::from(format!("plans-work-{}", work.node_id)))
        .cursor_pointer()
        .on_click(cx.listener(go(Some(focus))))
        .child(item_line(
            plan_words::mark(work),
            work.title.clone(),
            under,
            state,
        ))
}

/// An agent's initial on a small tile.
fn initial(name: &str) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex_shrink_0()
            .size(px(t.size.icon_button - t.space.s4))
            .rounded(px(t.radius.key))
            .bg(c.selected)
            .flex()
            .items_center()
            .justify_center()
            .text_color(c.text)
            .font_weight(t.text.row_selected.weight()),
        &t.text.status,
    )
    .child(
        name.chars()
            .next()
            .map(|ch| ch.to_uppercase().to_string())
            .unwrap_or_default(),
    )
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
    let mut column = div().flex().flex_col().gap(px(t.space.s10)).child(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s10))
            .child(initial(plan.name()))
            .child(
                ui::text(div().text_color(c.text), &t.text.page_title)
                    .child(plan.name().to_owned()),
            )
            .child(ui::text(div().text_color(c.text_2), &t.text.body).child(lede)),
    );
    if level == 1
        && let Some(why) = why(
            "WHERE THIS IS GOING, AND WHY",
            &plan.author_id,
            &plan.why,
            tree,
            cx,
        )
    {
        column = column.child(card("plans-agent-why").child(why));
    }
    let earlier = tree.unfolded.earlier
        || focus
            .direction
            .as_ref()
            .is_some_and(|id| plan.closed.items.iter().any(|d| &d.node_id == id));
    if plan.closed.count > 0 {
        let count = plan.closed.count;
        column = column.child(
            ui::text(
                div()
                    .id("plans-look-back")
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .px(px(t.space.s6))
                    .text_color(c.text_2)
                    .cursor_pointer()
                    .hover(|el| el.text_color(colors().text)),
                &t.text.status,
            )
            .child(ui::icon("history", t.size.icon - 2.0, c.muted))
            .child(match (earlier, count) {
                (true, _) => "Earlier, finished directions are shown below. Hide them".to_owned(),
                (false, 1) => "1 finished direction before these. Look back".to_owned(),
                (false, n) => format!("{n} finished directions before these. Look back"),
            })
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
        );
    }
    for direction in &plan.directions {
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
    column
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
    if level > 1 && !in_focus {
        return div()
            .id(SharedString::from(format!("plans-slim-{id}")))
            .px(px(t.space.s14))
            .py(px(t.space.s6))
            .rounded(px(t.radius.popover))
            .when(tree.keyed(id), |el| {
                el.bg(c.selected).relative().child(tree.sight.mark())
            })
            .cursor_pointer()
            .on_click(cx.listener(go(Some(into))))
            .child(item_line(
                plan_words::mark(direction),
                direction.title.clone(),
                None,
                Some((plan_words::direction_state(direction), c.muted)),
            ))
            .into_any_element();
    }
    let head = div()
        .id(SharedString::from(format!("plans-head-{id}")))
        .flex()
        .flex_col()
        .gap(px(t.space.s4))
        .cursor_pointer()
        .on_click(cx.listener(go(Some(if in_focus { out } else { into }))))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s10))
                .child(ui::step_dot(plan_words::mark(direction)))
                .child(
                    ui::text(
                        div().flex_1().min_w_0().text_color(c.text),
                        &t.text.group_title,
                    )
                    .child(direction.title.clone()),
                )
                .child(
                    ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.status)
                        .child(plan_words::direction_state(direction)),
                )
                .child(ui::icon(
                    if in_focus {
                        "chevron-up"
                    } else {
                        "chevron-right"
                    },
                    t.size.icon - 2.0,
                    c.faint,
                )),
        )
        .child(
            div()
                .pl(px(t.size.plan_dot + t.space.s10))
                .flex()
                .flex_col()
                .gap(px(t.space.s4))
                .when(!direction.summary.is_empty(), |el| {
                    el.child(
                        ui::text(div().text_color(c.text_2), &t.text.row)
                            .child(direction.summary.clone()),
                    )
                })
                .children(strip(direction)),
        );
    let mut card = card(SharedString::from(format!("plans-card-dir-{id}")))
        .when(tree.keyed(id), |el| {
            el.border_color(c.accent)
                .relative()
                .child(tree.sight.mark())
        })
        .child(head);
    let inset = || {
        div()
            .pl(px(t.size.plan_dot + t.space.s10))
            .flex()
            .flex_col()
            .gap(px(t.space.s10))
    };
    if !in_focus {
        // The plan's level: what is on now, what comes next, what it waits on.
        let ahead = plan_words::Ahead::of(direction);
        let mut body = inset();
        for work in ahead.now.iter().chain(&ahead.waiting) {
            body = body.child(work_link(
                &plan.author_id,
                direction,
                work,
                plan_words::current_step(work).map(|step| (step, c.text_2)),
                cx,
            ));
        }
        if let Some(next) = ahead.next {
            body = body.child(work_link(&plan.author_id, direction, next, None, cx));
        }
        let mut all = plan_words::tags(tree.fleet, direction);
        for work in direction.below() {
            all.extend(
                plan_words::tags(tree.fleet, work)
                    .into_iter()
                    .filter(|tag| !tag.text.starts_with("Unblocks")),
            );
        }
        body = body.children(tags(&all, &format!("plans-dir-{id}"), 3, cx));
        return card.child(body).into_any_element();
    }
    let mut body = inset();
    body = body.children(why(
        "WHY THESE, IN THIS ORDER",
        id,
        &direction.why,
        tree,
        cx,
    ));
    body = body.children(tags(
        &plan_words::tags(tree.fleet, direction),
        &format!("plans-dir-{id}"),
        usize::MAX,
        cx,
    ));
    if !direction.links.is_empty() || !direction.references.is_empty() {
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s4))
                .child(ui::reader_label("REFERENCES"))
                .child(references_of(tree, id, direction, cx)),
        );
    }
    let work = direction.below();
    if direction.shown_as.closed() && direction.work.is_none() {
        // Read with its work once in focus.
        body = body
            .child(ui::text(div().text_color(c.muted), &t.text.status).child("Reading its work…"));
        return card.child(body).into_any_element();
    }
    if work.is_empty() && direction.shown_as.closed() {
        // Finished or dropped with no work written: it will not get any.
        body = body.child(
            ui::text(div().text_color(c.muted), &t.text.status)
                .child("It was closed with no work written under it."),
        );
        return card.child(body).into_any_element();
    }
    if work.is_empty() {
        let note = if direction.outline_note.is_empty() {
            format!(
                "{} breaks a direction into work when it becomes the next one.",
                plan.name()
            )
        } else {
            direction.outline_note.clone()
        };
        body = body.child(outline("Direction only, on purpose", note));
        return card.child(body).into_any_element();
    }
    card = card.child(body);
    let (groups, hidden) = work_groups(tree.unfolded, focus, direction);
    let mut rows = div().flex().flex_col().gap(px(t.space.s8));
    for (at, (label, items)) in groups.into_iter().enumerate() {
        if items.is_empty() {
            continue;
        }
        rows = rows.child(ui::reader_label(label).pt(px(t.space.s6)));
        let finished = at == 0;
        if finished && hidden > 0 {
            let key = id.clone();
            rows = rows.child(
                ui::text(
                    div()
                        .id(SharedString::from(format!("plans-finished-{id}")))
                        .flex()
                        .items_center()
                        .gap(px(t.space.s6))
                        .text_color(c.muted)
                        .cursor_pointer()
                        .hover(|el| el.text_color(colors().text)),
                    &t.text.status,
                )
                .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted))
                .child(match hidden {
                    1 => "1 finished earlier in this direction".to_owned(),
                    n => format!("{n} finished earlier in this direction"),
                })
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
        .p(px(t.space.s12))
        .rounded(px(t.radius.popover))
        .border(px(t.size.hairline))
        .border_dashed()
        .border_color(c.line_strong)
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

/// A work item in its direction: one line, or, in focus, opened into its
/// explanation, steps and references.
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
    let level = focus.level();
    let under = if open || work.shown_as.closed() || level != 2 || work.summary.is_empty() {
        None
    } else {
        Some((work.summary.clone(), c.text_2))
    };
    let head = div()
        .id(SharedString::from(format!("plans-row-{id}")))
        .rounded(px(t.radius.popover))
        .when(tree.keyed(id), |el| {
            el.bg(c.selected).relative().child(tree.sight.mark())
        })
        .cursor_pointer()
        .on_click(cx.listener(go(Some(to))))
        .child(item_line(
            plan_words::mark(work),
            work.title.clone(),
            under,
            Some((plan_words::work_state(work), tone(work.shown_as))),
        ));
    let inset = || {
        div()
            .pl(px(t.size.plan_dot + t.space.s10))
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
    };
    let row = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s6))
        .when(open, |el| {
            el.p(px(t.space.s10))
                .rounded(px(t.radius.popover))
                .bg(c.panel)
        })
        .child(head);
    if !open {
        let mut more = inset();
        if work.shown_as == Shown::Now
            && let Some(step) = plan_words::current_step(work)
        {
            more = more.child(ui::text(div().text_color(c.text), &t.text.status).child(step));
        }
        more = more.children(tags(
            &plan_words::tags(tree.fleet, work),
            &format!("plans-row-{id}"),
            usize::MAX,
            cx,
        ));
        return row.child(more).into_any_element();
    }
    let mut body = inset();
    if !work.summary.is_empty() {
        body = body.child(
            ui::text(div().text_color(c.text_2), &t.text.row).child(super::selection::text(
                tree.pane,
                &work.summary,
                cx,
            )),
        );
    }
    body = body.children(why("WHY", id, &work.why, tree, cx));
    body = body.children(tags(
        &plan_words::tags(tree.fleet, work),
        &format!("plans-row-{id}"),
        usize::MAX,
        cx,
    ));
    let steps = work.below();
    if work.steps.is_none() {
        // The fleet's copy, until the plan is read whole.
        body = body
            .child(ui::text(div().text_color(c.muted), &t.text.status).child("Reading its steps…"));
    } else if steps.is_empty() && work.shown_as.closed() {
        // Finished or dropped with no steps written: it will not get any.
        body = body.child(
            ui::text(div().text_color(c.muted), &t.text.status)
                .child("It was closed with no steps written under it."),
        );
    } else if steps.is_empty() {
        let note = if work.outline_note.is_empty() {
            format!(
                "{} writes the steps when it starts this. Until then the title is the whole plan.",
                plan.name()
            )
        } else {
            work.outline_note.clone()
        };
        body = body.child(outline("No steps yet", note));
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
        body = body.child(ui::reader_label(label).pt(px(t.space.s4)));
        for step in steps {
            body = body.child(step_row(tree, step, cx));
        }
    }
    if !work.links.is_empty() || !work.references.is_empty() {
        let shown = tree.unfolded.references;
        let mut references = div().flex().flex_col().gap(px(t.space.s4)).child(
            ui::text(
                div()
                    .id(SharedString::from(format!("plans-refs-{id}")))
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .text_color(c.text_2)
                    .cursor_pointer(),
                &t.text.status,
            )
            .child(ui::icon(
                if shown {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                t.size.icon - 2.0,
                c.muted,
            ))
            .child(format!(
                "References · {}",
                work.links.len() + work.references.len()
            ))
            .on_click(cx.listener(unfold(|unfolded| {
                unfolded.references = !unfolded.references;
            }))),
        );
        if shown {
            references = references.child(references_of(tree, id, work, cx));
        }
        body = body.child(references);
    }
    row.child(body).into_any_element()
}

/// A step: its mark, title and state; opened, its note and links.
fn step_row(tree: &Tree<'_>, step: &Node, cx: &mut Context<ViewPane>) -> Div {
    let (t, c) = (tokens(), colors());
    let id = step.node_id.clone();
    let open = tree.unfolded.step.as_deref() == Some(id.as_str());
    let mut row = div().flex().flex_col().gap(px(t.space.s4)).child(
        div()
            .id(SharedString::from(format!("plans-step-{id}")))
            .rounded(px(t.radius.popover))
            .when(tree.keyed(&id), |el| {
                el.bg(c.selected).relative().child(tree.sight.mark())
            })
            .cursor_pointer()
            .on_click(cx.listener(unfold({
                let id = id.clone();
                move |unfolded| {
                    unfolded.step =
                        (unfolded.step.as_deref() != Some(id.as_str())).then(|| id.clone());
                }
            })))
            .child(item_line(
                plan_words::mark(step),
                step.title.clone(),
                None,
                Some((plan_words::step_state(step).to_owned(), tone(step.shown_as))),
            )),
    );
    if open {
        let mut detail = div()
            .pl(px(t.size.plan_dot + t.space.s10))
            .flex()
            .flex_col()
            .gap(px(t.space.s4));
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
            &plan_words::tags(tree.fleet, step),
            &format!("plans-step-{id}"),
            usize::MAX,
            cx,
        ));
        row = row.child(detail);
    }
    row
}

/// A node's links, then its reference lines.
fn references_of(tree: &Tree<'_>, id: &str, node: &Node, cx: &mut Context<ViewPane>) -> Div {
    let (t, c) = (tokens(), colors());
    let mut list = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s2))
        .child(links(id, &node.links, cx));
    for line in &node.references {
        list = list.child(
            ui::text(
                div().pl(px(t.space.s18)).text_color(c.muted),
                &t.text.status,
            )
            .child(super::selection::text(tree.pane, line, cx)),
        );
    }
    list
}

/// A node's links, by title: documents, responses and sheets open in their
/// sections, issues and pull requests on GitHub.
fn links(
    id: &str,
    links: &[agent_interface_roster::views::decisions::Link],
    cx: &mut Context<ViewPane>,
) -> Div {
    let (t, c) = (tokens(), colors());
    let mut list = div().flex().flex_col().gap(px(t.space.s2));
    for (at, link) in links.iter().enumerate() {
        let link = link.clone();
        let missing = link.state == agent_interface_roster::views::decisions::LinkState::Missing;
        let line = ui::text(
            div()
                .id(SharedString::from(format!("plans-link-{id}-{at}")))
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .pl(px(t.space.s18)),
            &t.text.status,
        )
        .child(ui::icon("link-2", t.size.icon - 2.0, c.muted));
        // One no longer found, or of a kind this app does not open, is text.
        list = list.child(if missing {
            line.text_color(c.muted)
                .child(format!("{} (no longer found)", link.title))
        } else if !super::decisions::opens(&link.target) {
            line.text_color(c.text_2).child(link.title.clone())
        } else {
            line.text_color(c.info)
                .cursor_pointer()
                .hover(|el| el.text_color(colors().text))
                .child(link.title.clone())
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

    fn fixture<T: serde::de::DeserializeOwned>(name: &str) -> T {
        let path = format!(
            "{}/../roster/src/views/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn the_keyboard_moves_through_what_each_level_shows() {
        let fleet: Fleet = fixture("agent-plans.json");
        let plan: Plan = fixture("agent-plan.json");
        let unfolded = Unfolded::default();
        let ids = |focus: Option<&Focus>| -> Vec<String> {
            keyable(&fleet, Some(&plan), focus, &unfolded)
                .into_iter()
                .map(|(id, _)| id)
                .collect()
        };
        // The fleet: its agents.
        let authors: Vec<String> = fleet.plans.iter().map(|p| p.author_id.clone()).collect();
        assert_eq!(ids(None), authors);
        // An agent's plan: its open directions, finished ones once shown.
        let agent = Focus {
            author: plan.author_id.clone(),
            ..Focus::default()
        };
        let open: Vec<String> = plan.directions.iter().map(|d| d.node_id.clone()).collect();
        assert_eq!(ids(Some(&agent)), open);
        // A direction: its work, as grouped; Enter opens a work item.
        let direction = &plan.directions[0];
        let at = Focus {
            direction: Some(direction.node_id.clone()),
            ..agent.clone()
        };
        let work = keyable(&fleet, Some(&plan), Some(&at), &unfolded);
        assert_eq!(work.len(), direction.below().len());
        assert!(matches!(&work[0].1, Ok(focus) if focus.work.as_ref() == Some(&work[0].0)));
        // A work item: its steps, which Enter opens in place.
        let item = direction
            .below()
            .iter()
            .find(|w| !w.below().is_empty())
            .unwrap();
        let deep = Focus {
            work: Some(item.node_id.clone()),
            ..at
        };
        let steps = keyable(&fleet, Some(&plan), Some(&deep), &unfolded);
        assert_eq!(steps.len(), item.below().len());
        assert_eq!(steps[0].1, Err(steps[0].0.clone()));
    }

    #[test]
    fn a_focus_goes_out_to_the_level_the_plans_still_hold() {
        let fleet: Fleet = fixture("agent-plans.json");
        let plan: Plan = fixture("agent-plan.json");
        let author = plan.author_id.clone();
        let direction = plan.directions[0].node_id.clone();
        let work = plan.directions[0].below()[0].node_id.clone();
        let at = |direction: Option<&str>, work: Option<&str>| Focus {
            author: author.clone(),
            direction: direction.map(str::to_owned),
            work: work.map(str::to_owned),
        };
        let deep = at(Some(&direction), Some(&work));
        assert_eq!(kept(deep.clone(), &fleet, Some(&plan)), Some(deep.clone()));
        // Until the plan is read whole, only the agent is judged.
        let gone = at(Some("gone"), Some("gone"));
        assert_eq!(kept(gone.clone(), &fleet, None), Some(gone.clone()));
        assert_eq!(kept(gone, &fleet, Some(&plan)), Some(at(None, None)));
        assert_eq!(
            kept(at(Some(&direction), Some("gone")), &fleet, Some(&plan)),
            Some(at(Some(&direction), None))
        );
        // A work item under another direction is not this one's.
        let other = plan.directions[1].node_id.clone();
        assert_eq!(
            kept(at(Some(&other), Some(&work)), &fleet, Some(&plan)),
            Some(at(Some(&other), None))
        );
        // A step is not a direction.
        let step = plan.directions[0].below()[0].below()[0].node_id.clone();
        assert_eq!(
            kept(at(Some(&step), None), &fleet, Some(&plan)),
            Some(at(None, None))
        );
        let left = Fleet {
            plans: fleet.plans[1..].to_vec(),
        };
        assert_eq!(kept(deep, &left, Some(&plan)), None);
    }
}
