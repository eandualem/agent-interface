//! Message-history pieces. Shapes distinguish observation states without
//! relying on colour, and share the ordinary view's design tokens.

use super::*;
use gpui::{Bounds, canvas, fill, size};

/// The recorded runtime state, independent from message delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Observation {
    /// Work was observed, not inferred from messages.
    Working,
    /// The runtime was idle.
    Idle,
    /// Waiting or blocked.
    Blocked,
    /// The runtime was offline.
    Offline,
    /// No usable state was recorded.
    Unknown,
}

impl Observation {
    /// Preserve missing state rather than defaulting to idle.
    pub fn from_state(state: &str) -> Self {
        match state {
            "busy" | "working" | "starting" => Self::Working,
            "idle" => Self::Idle,
            "blocked" | "waiting_for_human" => Self::Blocked,
            "offline" => Self::Offline,
            _ => Self::Unknown,
        }
    }

    /// Human-readable observation.
    pub fn label(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Idle => "idle",
            Self::Blocked => "blocked",
            Self::Offline => "offline",
            Self::Unknown => "state not recorded",
        }
    }
}

/// Emit quad geometry `(x, y, w, h)` relative to `origin` for an observation
/// band, conservatively culled against `mask` (expanded by 2 device pixels per
/// edge) while preserving the exact original drawing grid and recurrence.
#[allow(clippy::too_many_arguments)]
fn emit_observation_band(
    state: Observation,
    vertical: bool,
    origin: (f32, f32),
    length: f32,
    cross: f32,
    width: f32,
    hairline: f32,
    s2: f32,
    s4: f32,
    mask: Option<(f32, f32, f32, f32)>,
    scale: f32,
    mut emit: impl FnMut(f32, f32, f32, f32),
) {
    let thickness = match state {
        Observation::Idle | Observation::Offline => hairline * 2.,
        _ => width,
    }
    .min(cross);
    let offset = (cross - thickness) / 2.;
    let (vis_lo, vis_hi) = if let Some((mx, my, mw, mh)) = mask {
        let pad = 2.0 / scale.max(0.25);
        let (o_axial, o_cross, m_axial_lo, m_axial_hi, m_cross_lo, m_cross_hi) = if vertical {
            (origin.1, origin.0, my, my + mh, mx, mx + mw)
        } else {
            (origin.0, origin.1, mx, mx + mw, my, my + mh)
        };
        if o_cross + offset + thickness <= m_cross_lo - pad || o_cross + offset >= m_cross_hi + pad
        {
            return;
        }
        let lo = ((m_axial_lo - pad) - o_axial).max(0.0);
        let hi = ((m_axial_hi + pad) - o_axial).min(length);
        if hi <= lo {
            return;
        }
        (lo, hi)
    } else {
        (0.0, length)
    };
    let mut draw = |start: f32, run: f32, across: f32, thick: f32| {
        let (x, y, w, h) = if vertical {
            (across, start, thick, run)
        } else {
            (start, across, run, thick)
        };
        emit(x, y, w, h);
    };
    match state {
        Observation::Working | Observation::Idle => {
            draw(0., length, offset, thickness);
        }
        Observation::Offline | Observation::Blocked => {
            let dash = if state == Observation::Offline {
                s2
            } else {
                s4 - hairline
            };
            let period = dash + s2;
            let exact_step = period.is_finite()
                && period > 0.0
                && (period * 4.0).fract() == 0.0
                && length <= 4_194_304.0;
            let mut at = if exact_step && vis_lo > dash {
                ((vis_lo - dash) / period).floor().max(0.0) * period
            } else {
                let mut at = 0.;
                while at < length && at + dash <= vis_lo {
                    at += period;
                }
                at
            };
            while at < length && at < vis_hi {
                let run = dash.min(length - at);
                if at + run > vis_lo {
                    draw(at, run, offset, thickness);
                }
                at += period;
            }
        }
        Observation::Unknown => {
            // Diagonal hatching, clipped to this band, on both axes.
            let period = s4;
            let exact_step = period.is_finite()
                && period > 0.0
                && (period * 4.0).fract() == 0.0
                && (thickness * 4.0).fract() == 0.0
                && length <= 4_194_304.0;
            let mut at = if exact_step && vis_lo > hairline {
                -thickness + ((vis_lo - hairline) / period).floor().max(0.0) * period
            } else {
                let mut at = -thickness;
                while at < length && at + thickness + hairline <= vis_lo {
                    at += period;
                }
                at
            };
            while at < length && at < vis_hi {
                let mut x = 0.;
                while x < thickness {
                    let y = at + x;
                    if y >= 0. && y < length {
                        let run = hairline.min(length - y);
                        if y < vis_hi && y + run > vis_lo {
                            draw(y, run, offset + x, hairline.min(thickness - x));
                        }
                    }
                    x += hairline;
                }
                at += period;
            }
        }
    }
}

/// One horizontal or vertical state segment, sized by its caller's time map.
pub fn observation_band(state: Observation, vertical: bool) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let width = t.size.interaction_band;
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let length = f32::from(if vertical {
                bounds.size.height
            } else {
                bounds.size.width
            });
            let cross = f32::from(if vertical {
                bounds.size.width
            } else {
                bounds.size.height
            });
            let color = match state {
                Observation::Working => c.accent,
                Observation::Idle => c.line_strong,
                Observation::Blocked => c.attention,
                Observation::Offline => c.muted,
                Observation::Unknown => c.faint,
            };
            let mask_bounds = window.content_mask().bounds;
            let mask = (
                f32::from(mask_bounds.origin.x),
                f32::from(mask_bounds.origin.y),
                f32::from(mask_bounds.size.width),
                f32::from(mask_bounds.size.height),
            );
            emit_observation_band(
                state,
                vertical,
                (f32::from(bounds.origin.x), f32::from(bounds.origin.y)),
                length,
                cross,
                width,
                t.size.hairline,
                t.space.s2,
                t.space.s4,
                Some(mask),
                window.scale_factor(),
                |x, y, w, h| {
                    window.paint_quad(fill(
                        Bounds::new(bounds.origin + point(px(x), px(y)), size(px(w), px(h))),
                        color,
                    ));
                },
            );
        },
    )
    .size_full()
    .into_any_element()
}

/// A selectable agent card with the same outline as a current-plan card.
pub fn interaction_card(id: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    plan_card(id, selected)
        .role(gpui::accesskit::Role::Button)
        .aria_selected(selected)
        .focusable()
        .focus_visible(|el| el.border_color(colors().focus))
}

/// A fixed-height ledger row. Callers supply the independently styled columns.
pub fn interaction_row(id: impl Into<SharedString>, selected: bool, member: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .relative()
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .h(px(if member {
                t.size.interaction_member_row
            } else {
                t.size.group_row
            }))
            .px(px(t.space.s14))
            .gap(px(t.space.s10))
            .whitespace_nowrap()
            .overflow_hidden()
            .cursor_pointer()
            .bg(c.panel)
            .text_color(c.text_2)
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .role(gpui::accesskit::Role::Button)
            .aria_selected(selected)
            .focusable()
            .focus_visible(|el| {
                el.border(px(t.size.focus_ring))
                    .border_color(colors().focus)
            })
            .when(member, |el| {
                el.pl(px(t.size.interaction_burst_row)).child(
                    div()
                        .absolute()
                        .left(px(t.space.s20 + t.space.s2))
                        .top_0()
                        .bottom_0()
                        .w(px(t.size.hairline))
                        .bg(c.line_strong),
                )
            })
            .when(selected, card_selected)
            .when(!selected, |el| el.hover(|el| el.bg(colors().hover))),
        &t.text.row,
    )
}

/// The untouched message body has its own frame, separate from commentary.
pub fn message_frame(body: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .min_w_0()
            .p(px(t.space.s14))
            .bg(c.panel)
            .border(px(t.size.hairline))
            .border_color(c.line)
            .rounded(px(t.radius.slot))
            .line_height(relative(1.55))
            .text_color(c.text)
            .child(body),
        &t.text.doc_body,
    )
}

/// Direction is written as well as coloured.
pub fn direction_tag(sent: bool) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .px(px(t.space.s6))
            .border(px(t.size.hairline))
            .rounded(px(t.radius.pill))
            .border_color(if sent { c.line_strong } else { c.info })
            .text_color(if sent { c.text_2 } else { c.info })
            .child(if sent { "Sent" } else { "Received" }),
        &t.text.meta,
    )
}

/// A delivery mark; failed handoff is dotted rather than relying on colour.
pub fn message_tick(color: Rgba, dotted: bool) -> AnyElement {
    let t = tokens();
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            if !dotted {
                window.paint_quad(fill(bounds, color));
                return;
            }
            let vertical = bounds.size.height > bounds.size.width;
            let length = f32::from(if vertical {
                bounds.size.height
            } else {
                bounds.size.width
            });
            let cross = if vertical {
                bounds.size.width
            } else {
                bounds.size.height
            };
            let mut at = 0.;
            while at < length {
                let run = px(t.space.s2.min(length - at));
                let (offset, dimensions) = if vertical {
                    (point(px(0.), px(at)), size(cross, run))
                } else {
                    (point(px(at), px(0.)), size(run, cross))
                };
                window.paint_quad(fill(Bounds::new(bounds.origin + offset, dimensions), color));
                at += t.space.s4;
            }
        },
    )
    .size_full()
    .into_any_element()
}

/// A later explanation stays visibly separate from the captured original.
pub fn interaction_after_note() -> Div {
    let (t, c) = (tokens(), colors());
    super::text(
        div()
            .flex()
            .items_start()
            .gap(px(t.space.s6))
            .min_w_0()
            .text_color(c.muted)
            .child(super::icon("history", t.size.icon, c.muted))
            .child(div().flex_1().min_w_0().whitespace_normal().child(
                "Explained now, in reply to you. No reason was recorded when the message was sent.",
            )),
        &t.text.meta,
    )
}

fn interaction_button(button: Stateful<Div>, label: SharedString) -> Stateful<Div> {
    button
        .role(gpui::accesskit::Role::Button)
        .aria_label(label)
        .focusable()
        .focus_visible(|el| {
            el.border(px(tokens().size.focus_ring))
                .border_color(colors().focus)
        })
}

/// Named keyboard-focusable control using the shared chip treatment.
pub fn interaction_chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    let label = label.into();
    interaction_button(super::chip(id, label.clone(), selected), label)
}

/// Named keyboard-focusable back control using the shared treatment.
pub fn interaction_back_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let label = label.into();
    interaction_button(super::back_button(id, label.clone()), label)
}

/// Named keyboard-focusable reader action.
pub fn interaction_action(
    id: impl Into<SharedString>,
    icon: &str,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let label = label.into();
    interaction_button(super::action(id, icon, label.clone()), label)
}

/// The reader's primary discussion action, using the shared button treatment.
pub fn interaction_primary_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let label = label.into();
    interaction_button(super::button(id, label.clone(), Button::Primary), label)
}

/// A pictorial control still has a spoken name and visible focus ring.
pub fn interaction_icon_button(
    id: impl Into<SharedString>,
    icon: &str,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    interaction_button(super::icon_button(id, icon), label.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simulate GPUI's pixel snapping for quads (nearest pixel) vs content mask
    /// (outward floor/ceil) and return whether a quad survives clipping.
    fn survives_gpui_mask(
        origin: (f32, f32),
        quad: (f32, f32, f32, f32),
        mask: (f32, f32, f32, f32),
        scale: f32,
    ) -> bool {
        let qx0 = ((origin.0 + quad.0) * scale).round();
        let qy0 = ((origin.1 + quad.1) * scale).round();
        let qx1 = ((origin.0 + quad.0 + quad.2) * scale).round();
        let qy1 = ((origin.1 + quad.1 + quad.3) * scale).round();
        let mx0 = (mask.0 * scale).floor();
        let my0 = (mask.1 * scale).floor();
        let mx1 = ((mask.0 + mask.2) * scale).ceil();
        let my1 = ((mask.1 + mask.3) * scale).ceil();
        qx0.max(mx0) < qx1.min(mx1) && qy0.max(my0) < qy1.min(my1)
    }

    #[test]
    fn conservative_observation_band_culling_preserves_every_visible_quad() {
        for vertical in [false, true] {
            for state in [
                Observation::Offline,
                Observation::Blocked,
                Observation::Unknown,
            ] {
                for scale in [1.0f32, 1.25, 1.5, 2.0] {
                    for &(hairline, s2, s4) in &[(1.0f32, 2.0f32, 4.0f32), (1.1, 2.3, 4.7)] {
                        for &(origin, mask) in &[
                            ((0.0, 0.0), (0.75, 0.0, 0.5, 20.0)),
                            ((-250.25, -120.5), (10.3, 15.7, 60.4, 80.2)),
                            ((5.0, 10.0), (150.0, 150.0, 25.0, 25.0)),
                            ((0.0, 0.0), (0.0, 0.0, 400.0, 400.0)),
                        ] {
                            let mut full = Vec::new();
                            emit_observation_band(
                                state,
                                vertical,
                                origin,
                                500.0,
                                8.0,
                                6.0,
                                hairline,
                                s2,
                                s4,
                                None,
                                scale,
                                |x, y, w, h| full.push((x, y, w, h)),
                            );
                            let mut culled = Vec::new();
                            emit_observation_band(
                                state,
                                vertical,
                                origin,
                                500.0,
                                8.0,
                                6.0,
                                hairline,
                                s2,
                                s4,
                                Some(mask),
                                scale,
                                |x, y, w, h| culled.push((x, y, w, h)),
                            );
                            let visible_full: Vec<_> = full
                                .into_iter()
                                .filter(|&q| survives_gpui_mask(origin, q, mask, scale))
                                .collect();
                            let visible_culled: Vec<_> = culled
                                .into_iter()
                                .filter(|&q| survives_gpui_mask(origin, q, mask, scale))
                                .collect();
                            assert_eq!(
                                visible_culled, visible_full,
                                "mismatch for vertical={vertical} state={state:?} scale={scale} tokens=({hairline},{s2},{s4}) origin={origin:?} mask={mask:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}
