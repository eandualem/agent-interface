//! Authored-record cards, plan step marks, readers, notices, and first-run setup primitives.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicU32, Ordering},
};

use gpui::{
    Animation, AnimationExt, AnyElement, Bounds, BoxShadow, ContentMask, Context, Div, Element,
    ElementId, EntityId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels,
    Render, Rgba, SharedString, Stateful, Transformation, TransformationMatrix, Window, WindowId,
    div, percentage, point, prelude::*, px, radians, size,
};

use super::super::design::{colors, tokens};
use super::super::icons;
use super::{Button, Tone, button, button_frame, icon, tag, text};

// ---------------------------------------------------------------- records
//
// Authored records from Agent Backbone: the rows that list them and the
// pieces their readers are made of.

/// A selected row inside a card: the selected fill with an inset focus ring.
pub(super) fn card_selected<E: Styled>(element: E) -> E {
    let (t, c) = (tokens(), colors());
    element.bg(c.selected).shadow(vec![BoxShadow {
        color: c.focus.into(),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(t.size.focus_ring),
        inset: true,
    }])
}

// A plan's marks: where each direction, work item and step stands.

/// Where a step stands in its plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Done,
    /// Being worked on now.
    Now,
    /// What its agent is on, while that agent is not at work.
    Current,
    /// Dropped: no longer planned.
    Dropped,
    /// A state this version does not know: no mark, in the mark's place.
    Unmarked,
    /// Waiting on someone or something: in a plan, on the owner.
    Waits,
    /// Waiting on another agent.
    WaitsOnAgent,
    /// Still to come.
    Ahead,
    /// Planned only in outline: nothing below it yet.
    Outline,
}

/// [`step_dot`] that does not turn, for a key to the marks: the arc of a
/// mark being worked on stands still, so a legend never redraws its view.
pub fn step_dot_still(step: Step) -> Div {
    step_mark(step, false)
}

/// A step's mark: a check in `ok` once done, the turning arc while now, a
/// still accent ring around its dot while current and not worked on, a
/// dash in a faint ring once dropped, a faint ring ahead, a dashed one in
/// outline, "!" on the attention fill while it waits on the owner, a pause
/// in an `info` ring while it waits on an agent, and nothing for a state
/// this version does not know.
pub fn step_dot(step: Step) -> Div {
    step_mark(step, true)
}

/// A step's mark, its arc turning or standing still.
fn step_mark(step: Step, turning: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let size = t.size.plan_dot;
    let frame = div()
        .flex_shrink_0()
        .size(px(size))
        .relative()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center();
    let ring = |frame: Div, color| {
        frame
            .border(px(t.size.minimap_stroke * 1.5))
            .border_color(color)
    };
    let dot = |color| {
        div()
            .size(px((size * 3.0 / 7.0).round()))
            .rounded_full()
            .bg(color)
    };
    match step {
        Step::Done => ring(frame, c.ok)
            .bg(gpui::Rgba { a: 0.14, ..c.ok })
            .child(icon("step-check", size * 2.0 / 3.0, c.ok)),
        // A dot at its centre, so it reads as working when the arc is still.
        Step::Now => ring(frame, gpui::Rgba { a: 0.3, ..c.accent })
            .child(if turning {
                turning_arc(size)
            } else {
                still_arc(size)
            })
            .child(dot(c.accent)),
        // The same dot in a whole ring: a place held, with nothing moving.
        Step::Current => ring(frame, c.accent).child(dot(c.accent)),
        Step::Unmarked => frame,
        Step::Dropped => ring(frame, c.faint).child(
            div()
                .w(px(size / 2.0))
                .h(px(1.5))
                .rounded(px(1.0))
                .bg(c.muted),
        ),
        Step::Ahead => ring(frame, c.muted),
        Step::Outline => ring(frame, c.faint).border_dashed(),
        Step::WaitsOnAgent => {
            let bar = || {
                div()
                    .w(px(1.5))
                    .h(px(size / 3.0))
                    .rounded(px(1.0))
                    .bg(c.info)
            };
            ring(frame, c.info)
                .gap(px(size / 8.0))
                .child(bar())
                .child(bar())
        }
        Step::Waits => frame.bg(c.attention).child(
            text(
                div()
                    .font_family(t.font.mono.clone())
                    .text_color(c.on_attention),
                &t.text.step_mark,
            )
            .child("!"),
        ),
    }
}

/// The accent arc around a working mark of `size`, standing still.
fn still_arc(size: f32) -> Div {
    div()
        .absolute()
        .inset_0()
        .child(icon("agent-arc", size, colors().accent))
}

/// The kind of clock-driven animated mark painted either in [`ArcLayer`] or
/// inline when an overlay/modal is open or no host [`ArcLayer`] is mounted.
#[derive(Clone, Copy)]
enum AnimatedMarkKind {
    Arc { color: Rgba },
    ScriptCursor { color: Rgba },
    ReviewPulse { max_dot: f32, color: Rgba },
}

#[derive(Clone, Copy)]
struct AnimatedMark {
    bounds: Bounds<Pixels>,
    mask: ContentMask<Pixels>,
    kind: AnimatedMarkKind,
    /// `0` = base workspace (sidebar/panes/status), `1` = floating quick panel.
    layer: u8,
}

struct ArcLayerState {
    overlay_active: bool,
    quick_bounds: Option<Bounds<Pixels>>,
    marks_by_boundary: HashMap<EntityId, Vec<AnimatedMark>>,
    current_scope: Option<(EntityId, u8)>,
}

/// Positions in one turn of the working-agent arc.
pub(super) const ARC_STEPS: u32 = 24;
pub(super) static ARC_STEP: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// Views that drew a visible working-agent arc, and whether the clock is running.
    static ARC_VIEWS: RefCell<(HashSet<gpui::EntityId>, bool)> = RefCell::default();
    /// Per-window animated mark registries used by [`ArcLayer`] to repaint visible
    /// spinners without re-running `Browser::render_body()` or cached `ViewPane`s.
    static ARC_LAYERS: RefCell<HashMap<WindowId, ArcLayerState>> = RefCell::default();
}

/// Lightweight per-window sibling view that paints every visible clock-driven
/// mark (`turning_arc`, `script_symbol`, `review_symbol`) at its recorded bounds
/// and scroll clip mask so 22.2 Hz ticks never dirty `BrowserBody` or cached
/// `ViewPane`s.
pub struct ArcLayer;

impl Render for ArcLayer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let window_id = window.window_handle().window_id();
        let entity_id = cx.entity_id();
        gpui::canvas(
            move |_, window, cx| {
                let marks = ARC_LAYERS.with_borrow(|layers| {
                    let state = layers.get(&window_id)?;
                    if !state.overlay_active {
                        return None;
                    }
                    let quick = state.quick_bounds;
                    let mut collected = Vec::new();
                    for list in state.marks_by_boundary.values() {
                        for mark in list {
                            if mark.layer == 0
                                && quick.is_some_and(|panel| mark.bounds.intersects(&panel))
                            {
                                continue;
                            }
                            collected.push(*mark);
                        }
                    }
                    Some(collected)
                });
                let marks = marks.unwrap_or_default();
                if !marks.is_empty()
                    && window.visibility() == gpui::WindowVisibility::Visible
                    && !cx.reduce_motion()
                {
                    turn_arcs_in(entity_id, cx);
                }
                marks
            },
            |_, marks, window, cx| {
                for mark in marks {
                    window.with_content_mask(Some(mark.mask), |window| {
                        paint_animated_mark(mark.bounds, mark.kind, window, cx);
                    });
                }
            },
        )
        .absolute()
        .inset_0()
    }
}

/// Configure a window's [`ArcLayer`] for the current `BrowserBody` render pass
/// and prune marks owned by boundaries that are no longer mounted.
pub fn configure_window_arcs(
    window_id: WindowId,
    overlay_active: bool,
    quick_bounds: Option<Bounds<Pixels>>,
    active_boundaries: &[EntityId],
) {
    ARC_LAYERS.with_borrow_mut(|layers| {
        let state = layers.entry(window_id).or_insert_with(|| ArcLayerState {
            overlay_active,
            quick_bounds,
            marks_by_boundary: HashMap::new(),
            current_scope: None,
        });
        state.overlay_active = overlay_active;
        state.quick_bounds = quick_bounds;
        state
            .marks_by_boundary
            .retain(|id, _| active_boundaries.contains(id));
    });
}

/// Remove a closed window's [`ArcLayer`] state.
pub fn forget_window_arcs(window_id: WindowId) {
    ARC_LAYERS.with_borrow_mut(|layers| {
        layers.remove(&window_id);
    });
}

/// Scope element that tags every animated mark prepainted inside `child` with
/// its cached-view `boundary` and z-`layer`. When `boundary` misses its GPUI
/// view cache and prepaints anew, its old marks are cleared and repopulated;
/// when it hits cache, its previously recorded marks stay intact.
struct ArcScope {
    boundary: EntityId,
    layer: u8,
    child: AnyElement,
}

impl IntoElement for ArcScope {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for ArcScope {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let window_id = window.window_handle().window_id();
        let previous = ARC_LAYERS.with_borrow_mut(|layers| {
            let state = layers.get_mut(&window_id)?;
            state.marks_by_boundary.remove(&self.boundary);
            Some(state.current_scope.replace((self.boundary, self.layer)))
        });
        self.child.prepaint(window, cx);
        if let Some(prev) = previous {
            ARC_LAYERS.with_borrow_mut(|layers| {
                if let Some(state) = layers.get_mut(&window_id) {
                    state.current_scope = prev;
                }
            });
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        self.child.paint(window, cx);
    }
}

/// Wrap a cached view's element tree so animated marks inside it register under
/// `boundary` (and are preserved whenever `boundary` hits GPUI's view cache).
pub fn arc_scope(boundary: EntityId, layer: u8, child: AnyElement) -> AnyElement {
    ArcScope {
        boundary,
        layer,
        child,
    }
    .into_any_element()
}

fn mark_visible(bounds: Bounds<Pixels>, window: &Window) -> bool {
    if bounds.size.width <= px(0.0) || bounds.size.height <= px(0.0) {
        return false;
    }
    let viewport = Bounds::new(point(px(0.0), px(0.0)), window.viewport_size());
    bounds.intersects(&window.content_mask().bounds) && bounds.intersects(&viewport)
}

fn paint_animated_mark(
    bounds: Bounds<Pixels>,
    kind: AnimatedMarkKind,
    window: &mut Window,
    cx: &gpui::App,
) {
    let step = if cx.reduce_motion() {
        0
    } else {
        ARC_STEP.load(Ordering::Relaxed)
    };
    match kind {
        AnimatedMarkKind::Arc { color } => {
            let turn = step as f32 / ARC_STEPS as f32;
            let center = bounds.center();
            let scale = window.scale_factor();
            let transformation = TransformationMatrix::unit()
                .translate(center.scale(scale))
                .rotate(radians(turn * std::f32::consts::TAU))
                .translate(center.scale(-scale));
            let _ = window.paint_svg(
                bounds,
                icons::path("agent-arc"),
                None,
                transformation,
                color.into(),
                cx,
            );
        }
        AnimatedMarkKind::ScriptCursor { color } => {
            if step < ARC_STEPS / 2 {
                window.paint_quad(gpui::fill(bounds, color));
            }
        }
        AnimatedMarkKind::ReviewPulse { max_dot, color } => {
            let phase = step as f32 / ARC_STEPS as f32;
            let swell = 0.75 + 0.25 * (phase * std::f32::consts::TAU).cos();
            let dot = max_dot * swell;
            let alpha = 0.5 + 0.5 * (swell - 0.5) / 0.5;
            let center = bounds.center();
            let half = px(dot / 2.0);
            let rect = Bounds::new(
                point(center.x - half, center.y - half),
                size(px(dot), px(dot)),
            );
            let tint = Rgba {
                a: color.a * alpha,
                ..color
            };
            window.paint_quad(gpui::fill(rect, tint).corner_radii(gpui::Corners::all(half)));
        }
    }
}

fn animated_mark_canvas(kind: AnimatedMarkKind) -> gpui::Canvas<bool> {
    gpui::canvas(
        move |bounds, window, cx| {
            if !mark_visible(bounds, window) {
                return false;
            }
            let window_id = window.window_handle().window_id();
            let mask = window.content_mask();
            let handled_by_overlay = ARC_LAYERS.with_borrow_mut(|layers| {
                let state = layers.get_mut(&window_id)?;
                if !state.overlay_active {
                    return Some(false);
                }
                let (boundary, layer) = state.current_scope?;
                state
                    .marks_by_boundary
                    .entry(boundary)
                    .or_default()
                    .push(AnimatedMark {
                        bounds,
                        mask,
                        kind,
                        layer,
                    });
                Some(true)
            });
            if handled_by_overlay == Some(true) {
                return false;
            }
            if window.visibility() == gpui::WindowVisibility::Visible && !cx.reduce_motion() {
                turn_arcs_in(window.current_view(), cx);
            }
            true
        },
        move |bounds, paint_inline, window, cx| {
            if paint_inline {
                paint_animated_mark(bounds, kind, window, cx);
            }
        },
    )
}

/// The accent arc that turns around a working mark of `size`.
pub(super) fn turning_arc(size: f32) -> Div {
    let color = colors().accent;
    div().absolute().inset_0().size(px(size)).child(
        animated_mark_canvas(AnimatedMarkKind::Arc { color })
            .absolute()
            .inset_0(),
    )
}

/// The blinking cursor of a running script mark.
pub(super) fn script_cursor_mark(width: f32, height: f32, color: Rgba) -> gpui::Canvas<bool> {
    animated_mark_canvas(AnimatedMarkKind::ScriptCursor { color })
        .w(px(width))
        .h(px(height))
}

/// The pulsing dot of a running review mark.
pub(super) fn review_pulse_mark(max_dot: f32, color: Rgba) -> gpui::Canvas<bool> {
    animated_mark_canvas(AnimatedMarkKind::ReviewPulse { max_dot, color })
        .absolute()
        .inset_0()
}

/// Keep the arc in `view` turning. A frame-driven animation redraws its view
/// and every ancestor at the display's refresh rate, which for an arc in the
/// sidebar is the whole window; this clock moves the arc one position at a
/// time and wakes only the views that show one. It stops when none does.
fn turn_arcs_in(view: gpui::EntityId, cx: &mut gpui::App) {
    let start = ARC_VIEWS.with_borrow_mut(|(views, running)| {
        views.insert(view);
        !std::mem::replace(running, true)
    });
    if !start {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            // Read each time: a theme can change the timing while it runs.
            let step = std::time::Duration::from_millis(
                (tokens().motion.spinner_ms / ARC_STEPS as f32) as u64,
            );
            cx.background_executor().timer(step).await;
            let views = ARC_VIEWS.with_borrow_mut(|(views, running)| {
                *running = !views.is_empty();
                std::mem::take(views)
            });
            if views.is_empty() {
                break;
            }
            ARC_STEP.store(
                (ARC_STEP.load(Ordering::Relaxed) + 1) % ARC_STEPS,
                Ordering::Relaxed,
            );
            cx.update(|cx| views.into_iter().for_each(|view| cx.notify(view)));
        }
    })
    .detach();
}

#[cfg(test)]
pub(in crate::desktop) fn bench_step_arc_clock(vcx: &mut gpui::VisualTestContext) -> usize {
    let views = ARC_VIEWS.with_borrow_mut(|(views, _)| std::mem::take(views));
    let count = views.len();
    ARC_STEP.store(
        (ARC_STEP.load(Ordering::Relaxed) + 1) % ARC_STEPS,
        Ordering::Relaxed,
    );
    vcx.update(|_, cx| {
        for view in views {
            cx.notify(view);
        }
    });
    count
}

#[cfg(test)]
pub(in crate::desktop) fn pending_arc_view_count() -> usize {
    ARC_VIEWS.with_borrow(|(views, _)| views.len())
}

/// A plan's card on the list: hovered, and ringed while selected.
pub fn plan_card(id: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w_full()
        .gap(px(t.space.s8 + 1.0))
        .px(px(t.space.s14))
        .py(px(t.space.s12))
        .rounded(px(t.radius.popover))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(c.line)
        .cursor_pointer()
        .relative()
        .hover(|el| el.bg(colors().hover))
        .when(selected, |el| {
            el.child(selection_ring(t.radius.popover, t.size.hairline))
        })
}

/// An agent tool to pick, on a card: a radio mark, or a turning arc while it
/// installs; its name; its state in a line under it, in `attention` when it
/// needs the person; and a trailing `action`, such as Install or Update.
/// Selected, it takes the accent tint and ring. The caller adds its click.
pub fn tool_card(
    id: impl Into<SharedString>,
    name: impl Into<SharedString>,
    state: impl Into<SharedString>,
    attention: bool,
    selected: bool,
    busy: bool,
    action: Option<&'static str>,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let id = id.into();
    div()
        .id(id.clone())
        .relative()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(t.space.s10))
        .h(px(t.size.choice_row + t.space.s16))
        .pl(px(t.space.s12))
        .pr(px(t.space.s8))
        .rounded(px(t.radius.slot))
        .border(px(t.size.hairline))
        .cursor_pointer()
        .when(selected, |card| {
            card.bg(c.accent_soft).border_color(c.focus)
        })
        .when(!selected, |card| {
            card.bg(c.field)
                .border_color(c.line_strong)
                .hover(|card| card.bg(colors().hover))
        })
        .child(if busy {
            spinner(format!("{id}-arc"), c.accent).into_any_element()
        } else {
            div()
                .flex_shrink_0()
                .size(px(t.size.icon_large))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .when(selected, |el| {
                    el.bg(c.accent)
                        .child(icon("check", t.space.s12, c.on_accent))
                })
                .when(!selected, |el| {
                    el.border(px(t.size.hairline)).border_color(c.faint)
                })
                .into_any_element()
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    text(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c.text),
                        &t.text.row_selected,
                    )
                    .child(name.into()),
                )
                .child(
                    text(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(if attention { c.attention_text } else { c.muted }),
                        &t.text.meta,
                    )
                    .child(state.into()),
                ),
        )
        .when_some(action, |card, label| {
            card.child(
                text(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .h(px(t.size.action))
                        .px(px(t.space.s8))
                        .rounded(px(t.radius.icon_button))
                        .border(px(t.size.hairline))
                        .border_color(c.line_strong)
                        .text_color(c.text),
                    &t.text.meta,
                )
                .child(label),
            )
        })
}

/// The ring around a selected row, card or node, drawn as an outline over
/// its `edge`-wide border: a shadow would show through a translucent fill,
/// and anything outside its bounds is clipped by a scrolling list.
pub fn selection_ring(radius: f32, edge: f32) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .absolute()
        .top(px(-edge))
        .left(px(-edge))
        .right(px(-edge))
        .bottom(px(-edge))
        .rounded(px(radius))
        .border(px(t.size.focus_ring))
        .border_color(c.focus)
}

// A reader's bar: the revision being read, and actions with a label.

/// An icon and a label that act, such as Copy values in a workbook's bar.
pub fn action(
    id: impl Into<SharedString>,
    name: &str,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.action))
            .px(px(t.space.s8))
            .rounded(px(t.radius.icon_button))
            .text_color(c.text_2)
            .cursor_pointer()
            .hover(|el| el.bg(colors().selected).text_color(colors().text)),
        &t.text.status,
    )
    .child(icon(name, t.size.icon - 1.0, c.muted))
    .child(label.into())
}

/// One arrow of a [`revision_stepper`]; faded and inert when `enabled` is
/// false.
pub fn revision_step(id: impl Into<SharedString>, name: &str, enabled: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(t.size.revision_step))
        .rounded(px(t.radius.key + 1.0))
        .when(enabled, |el| {
            el.cursor_pointer().hover(|el| el.bg(colors().selected))
        })
        .when(!enabled, |el| el.opacity(0.35))
        .child(icon(name, t.size.icon - 1.0, c.text_2))
}

/// Which revision is being read, between its older and newer arrows, with
/// `latest` marked.
pub fn revision_stepper(
    older: Stateful<Div>,
    label: impl Into<SharedString>,
    latest: bool,
    newer: Stateful<Div>,
) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.revision_step + t.space.s4))
            .px(px(t.space.s2))
            .rounded(px(t.radius.row))
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .bg(c.field)
            .text_color(c.muted),
        &t.text.status,
    )
    .child(older)
    .child(
        text(
            div().font_family(t.font.mono.clone()).text_color(c.text),
            &t.text.meta,
        )
        .child(label.into()),
    )
    .when(latest, |el| el.child(tag("latest", Tone::Tag)))
    .child(newer)
}

/// The centred column of a record reader, no wider than reads well.
pub fn reader_column() -> Div {
    let t = tokens();
    div()
        .w_full()
        .max_w(px(t.size.reader_width))
        .flex()
        .flex_col()
}

/// An uppercase label in a reader, such as YOU ASKED.
pub fn reader_label(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(div().flex_shrink_0().text_color(c.muted), &t.text.label).child(label.into())
}

/// What a callout says about its record.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Callout {
    /// The person is needed: the attention tint, with a title.
    Attention,
    /// What follows from an answer: the accent tint, with an icon.
    Follows,
}

/// A tinted block inside a reader.
pub fn callout(kind: Callout, title: Option<&'static str>, content: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    let frame = div()
        .flex()
        .flex_shrink_0()
        .gap(px(t.space.s10))
        .px(px(t.space.s12))
        .py(px(t.space.s10))
        .rounded(px(t.radius.slot));
    let column = text(
        div().flex_1().min_w_0().text_color(c.text),
        &t.text.doc_body,
    )
    .flex()
    .flex_col()
    .gap(px(t.space.s6));
    match kind {
        Callout::Attention => frame.bg(c.attention_soft).child(
            column
                .children(title.map(|title| {
                    text(div().text_color(c.attention_text), &t.text.meta)
                        .font_weight(t.text.label.weight())
                        .child(title)
                }))
                .child(content),
        ),
        Callout::Follows => frame
            .bg(c.accent_soft)
            .child(div().pt(px(t.space.s2)).child(icon(
                "corner-down-right",
                t.size.icon,
                c.accent_text,
            )))
            .child(column.child(content)),
    }
}

/// A notice above a record, such as a correction: an icon, what happened and
/// an action on the right.
pub fn notice(name: &str, message: impl Into<SharedString>, action: Option<Stateful<Div>>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .px(px(t.space.s12))
            .py(px(t.space.s8 + 1.0))
            .rounded(px(t.radius.slot))
            .bg(c.panel)
            .border(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.text_2),
        &t.text.body,
    )
    .child(icon(name, t.size.icon, c.accent))
    .child(div().flex_1().min_w_0().child(message.into()))
    .children(action.map(link))
}

/// Accent text that acts, such as "Retry" or "Read correction →".
pub fn link(element: Stateful<Div>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        element
            .flex_shrink_0()
            .cursor_pointer()
            .text_color(c.accent_text),
        &t.text.status,
    )
}

/// A first-run card. The footer stays separate from the form on every step.
pub fn setup_card(body: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(t.radius.card))
        .bg(c.surface)
        .border(px(t.size.hairline))
        .border_color(c.line)
        .shadow(super::popover_shadow())
        .child(div().w_full().p(px(t.space.s20)).child(body))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SetupStep {
    Terms,
    Profile,
    Orchestrator,
}

pub fn setup_actions() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .w_full()
        .min_h(px(t.space.s20 * 2.))
        .pl(px(t.space.s16))
        .pr(px(t.space.s10))
        .border_t(px(t.size.hairline))
        .border_color(c.line)
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
}

pub fn setup_footer(first: bool, current: SetupStep, action: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    let mut steps = div().flex().items_center().flex_wrap().gap(px(t.space.s8));
    for (step, label) in [
        (SetupStep::Terms, "Terms"),
        (SetupStep::Profile, "Profile"),
        (SetupStep::Orchestrator, "Orchestrator"),
    ] {
        if !first && step == SetupStep::Terms {
            continue;
        }
        if step
            > if first {
                SetupStep::Terms
            } else {
                SetupStep::Profile
            }
        {
            steps = steps.child(
                div()
                    .w(px(t.space.s12))
                    .h(px(t.size.hairline))
                    .bg(c.line_strong),
            );
        }
        let dot = div()
            .size(px(t.space.s14))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center();
        let mark = if step < current {
            dot.bg(Rgba { a: 0.18, ..c.ok })
                .child(icon("check", t.space.s10, c.ok))
        } else if step == current {
            dot.border(px(t.space.s2))
                .border_color(c.accent)
                .child(div().size(px(t.space.s4)).rounded_full().bg(c.accent))
        } else {
            dot.border(px(t.size.hairline)).border_color(c.faint)
        };
        steps = steps.child(
            text(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .text_color(if step == current { c.text } else { c.muted }),
                &t.text.meta,
            )
            .child(mark)
            .child(label),
        );
    }
    setup_actions().child(steps).child(action)
}

/// Where a first-run screen's column starts in a window `height` tall: centred
/// on the tallest screen, but never under the title bar.
pub fn setup_top(height: f32) -> f32 {
    let t = tokens();
    ((height - t.size.setup_stage) / 2.0).max(t.size.titlebar + t.space.s12)
}

/// A first-run screen: the app's mark, a title and a line, centred in one
/// column that starts `top` from the stage's top, and the screen's body under
/// them. Every first-run and New profile screen is this shape, so the mark,
/// title and line never move between screens.
pub fn setup_stage(
    id: impl Into<SharedString>,
    top: f32,
    mark: impl IntoElement,
    title: impl IntoElement,
    line: impl IntoElement,
    body: impl IntoElement,
) -> Stateful<Div> {
    let t = tokens();
    div()
        .id(id.into())
        .size_full()
        .overflow_y_scroll()
        // A stage narrower than the column keeps a margin at each side.
        .px(px(t.space.s16))
        .flex()
        .flex_col()
        .items_center()
        .child(
            div()
                // As wide as the column, or the stage when it is narrower.
                .w_full()
                .max_w(px(t.size.setup_column))
                // Padding, not margin: GPUI scrolls over its children's own
                // bounds, so a margin above the column could never be
                // scrolled past and the column's foot would stay hidden.
                .pt(px(top))
                .pb(px(t.size.titlebar))
                .flex()
                .flex_col()
                .items_center()
                .child(mark)
                .child(div().w_full().mt(px(t.space.s16)).child(title))
                .child(
                    div()
                        .w_full()
                        .px(px(t.space.s10))
                        .mt(px(t.space.s6))
                        .min_h(px(t.space.s14 * 3.))
                        .child(line),
                )
                .child(div().w_full().mt(px(t.space.s16)).child(body)),
        )
}

/// A first-run screen's title, centred.
pub fn setup_title(title: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div().w_full().text_center().text_color(c.text),
        &t.text.setup_title,
    )
    .line_height(px(t.space.s28))
    .child(title.into())
}

/// A first-run screen's line under its title: centred, two lines at most.
pub fn setup_line(line: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div().w_full().text_center().text_color(c.muted),
        &t.text.scene_line,
    )
    .line_height(px(t.space.s20))
    .child(line.into())
}

/// A first-run screen's main button: the column's width, `setup_control`
/// tall. Off, it stays legible but does nothing; busy, it turns an arc.
pub fn setup_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    enabled: bool,
    busy: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let id = id.into();
    let frame = if busy {
        busy_button(id, label)
    } else if enabled {
        button(id, label, Button::Primary)
    } else {
        button(id, label, Button::Secondary)
            .bg(c.field)
            .text_color(c.muted)
            .cursor_default()
    };
    frame
        .w_full()
        .h(px(t.size.setup_control))
        .justify_center()
        .rounded(px(t.radius.row))
        .font_weight(t.text.setup_title.weight())
}

/// A text field's frame on a first-run screen: `setup_control` tall, in the
/// field colour, its border the accent while it has focus.
pub fn setup_field(focused: bool) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.setup_control))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(if focused { c.accent } else { c.line }),
        &t.text.row,
    )
}

/// A quiet action: a few muted words that take the text colour and a hover
/// fill under the pointer, such as Change, More options or Skip.
pub fn text_action(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .h(px(t.size.revision_step))
            .px(px(t.space.s6))
            .rounded(px(t.radius.icon_button))
            .cursor_pointer()
            .text_color(c.muted)
            .hover(|el| el.bg(colors().hover).text_color(colors().text)),
        &t.text.meta,
    )
    .child(label.into())
}

/// A primary button that is working: the label stays at full contrast, a
/// turning arc says it is busy, and clicks do nothing.
pub fn busy_button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    let id = id.into();
    let spin = spinner(format!("{id}-arc"), colors().on_accent);
    button_frame(id, Button::Primary)
        .cursor_default()
        .pl(px(tokens().space.s10))
        .child(spin)
        .child(label.into())
}

pub fn spinner(id: impl Into<gpui::ElementId>, color: Rgba) -> Div {
    let t = tokens();
    let size = t.size.dot + t.space.s4;
    div()
        .size(px(size))
        .child(icon("agent-arc", size, color).with_animation(
            id,
            Animation::new(std::time::Duration::from_millis(t.motion.spinner_ms as u64)).repeat(),
            |arc, delta| arc.with_transformation(Transformation::rotate(percentage(delta))),
        ))
}
