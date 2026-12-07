//! Shared conversation UI primitives: avatar, pill, panel, thread items,
//! message bubbles, composer and sending spinner.

use gpui::{BoxShadow, Div, Rgba, SharedString, Stateful, div, point, prelude::*, px, relative};

use super::super::design::{colors, tokens};
use super::{AgentState, agent_symbol, icon, link, rule, rule_strong, spinner, text};

// One conversation beside every authored thing a person can talk about. The
// pieces stay the same whatever the conversation is about; only the reference
// changes.

/// An agent's mark in a conversation: the first letter of its name on a soft
/// tint chosen from the name, or a message icon when nobody is named.
pub fn conversation_avatar(name: &str, size: f32, round: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let hash = name.bytes().fold(0u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    let tint = [c.info, c.violet, c.green][hash as usize % 3];
    let tile = div()
        .flex_shrink_0()
        .size(px(size))
        .rounded(px(if round { size / 2.0 } else { size / 3.0 }))
        .flex()
        .items_center()
        .justify_center();
    match name.chars().next() {
        Some(letter) => text(
            tile.bg(Rgba { a: 0.14, ..tint })
                .font_family(t.font.mono.clone())
                .text_color(tint),
            if size < t.size.conversation_avatar {
                &t.text.key
            } else {
                &t.text.meta
            },
        )
        .font_weight(t.text.label.weight())
        .child(letter.to_lowercase().to_string()),
        None => tile
            .bg(c.selected)
            .child(icon("message-square", size / 2.0, c.text_2)),
    }
}

/// A closed conversation: a pill that opens it, with the agent's mark and
/// name, then how many replies are new or the agent's state. It sits at the
/// end of its reader's toolbar or header.
pub fn conversation_pill(
    button: Stateful<Div>,
    agent: &str,
    label: impl Into<SharedString>,
    unread: u64,
    state: AgentState,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let height = t.size.icon_button;
    // The mark sits the same distance from the pill's top, bottom and left.
    let inset = t.space.s2 + 1.0;
    let badge = height - 2.0 * (inset + t.space.s2 + 1.0);
    let tail = if unread > 0 {
        Some(
            text(
                div()
                    .flex_shrink_0()
                    .min_w(px(badge))
                    .h(px(badge))
                    .px(px(t.space.s6))
                    .rounded_full()
                    .bg(c.accent)
                    .text_color(c.on_accent)
                    .flex()
                    .items_center()
                    .justify_center(),
                &t.text.label,
            )
            .font_weight(gpui::FontWeight::BOLD)
            .child(unread.to_string()),
        )
    } else if state.working() || state.needs_you() {
        Some(agent_symbol(state))
    } else {
        None
    };
    text(
        button
            .flex()
            .min_w_0()
            .max_w(px(t.size.conversation_width / 2.0))
            .items_center()
            .gap(px(t.space.s6))
            .h(px(height))
            .pl(px(inset))
            .pr(px(if tail.is_some() {
                inset + t.space.s2
            } else {
                t.space.s10
            }))
            .rounded_full()
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(if state.needs_you() && unread == 0 {
                c.attention
            } else {
                rule_strong()
            })
            .cursor_pointer()
            .hover(|el| el.bg(colors().selected))
            .font_family(t.font.mono.clone())
            .text_color(c.text),
        &t.text.status,
    )
    .child(conversation_avatar(agent, height - 2.0 * inset, true))
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(label.into()),
    )
    .children(tail)
}

/// Resolve the shared panel's width for responsive sibling layout.
pub fn conversation_panel_width(available: f32) -> f32 {
    super::super::settings::conversation_width()
        .map_or(available * 0.38, |width| width as f32)
        .max(tokens().size.conversation_width)
        .min(available * 0.75)
}

/// Where an open conversation sits beside a reader: the width it was dragged
/// to, else a share of the reader, never narrower than `conversation_width`.
/// It holds a [`conversation_card`], inset from the reader's edges.
pub fn conversation_panel() -> Div {
    let t = tokens();
    div()
        .relative()
        .flex_shrink_0()
        .map(|panel| match super::super::settings::conversation_width() {
            Some(width) => panel.w(px(width as f32)),
            None => panel.w(gpui::relative(0.38)),
        })
        .min_w(px(t.size.conversation_width))
        .max_w(gpui::relative(0.75))
        .h_full()
        .min_h_0()
        .flex()
        .flex_col()
        .py(px(t.space.s8))
        .pr(px(t.space.s8))
}

/// The card an open conversation is drawn on.
pub fn conversation_card() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .w_full()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(t.radius.card))
        .border(px(t.size.hairline))
        .border_color(rule_strong())
        .bg(c.panel)
        .shadow(vec![BoxShadow {
            color: c.shadow.into(),
            offset: point(px(0.0), px(t.size.popover_shadow_offset)),
            blur_radius: px(t.size.popover_shadow_blur),
            spread_radius: px(0.0),
            inset: false,
        }])
}

/// The top of an open conversation: the agent's mark and name, its state
/// while it works or needs the person, and the button that minimizes it.
pub fn conversation_header(
    agent: &str,
    label: impl Into<SharedString>,
    status: Option<Div>,
    minimize: Stateful<Div>,
) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s8))
        .h(px(t.size.conversation_header))
        .pl(px(t.space.s12))
        .pr(px(t.space.s8))
        .border_b(px(t.size.hairline))
        .border_color(rule())
        .child(conversation_avatar(
            agent,
            t.size.conversation_avatar,
            false,
        ))
        .child(
            text(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(t.font.mono.clone())
                    .text_color(c.text),
                &t.text.body,
            )
            .child(label.into()),
        )
        .children(status.map(|status| {
            text(
                status.flex().min_w_0().items_center().gap(px(t.space.s4)),
                &t.text.meta,
            )
        }))
        .child(div().flex_1())
        .child(minimize)
}

/// A marker across a thread: a day, centred, or how many messages are new
/// (`new`), in the accent between two rules.
pub fn thread_divider(label: impl Into<SharedString>, new: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let rule = || div().flex_1().h(px(t.size.hairline)).bg(c.focus);
    let row = text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(px(t.space.s10))
            .py(px(t.space.s4))
            .text_color(if new { c.accent_text } else { c.muted }),
        &t.text.label,
    );
    if new {
        row.child(rule()).child(label.into()).child(rule())
    } else {
        row.child(label.into())
    }
}

/// Something the artifact did, in its thread: an icon, what happened and
/// what it happened to, as one muted line. [`thread_pill`] frames it.
pub fn thread_event(
    mark: impl IntoElement,
    happened: impl Into<SharedString>,
    subject: impl Into<SharedString>,
    time: impl Into<SharedString>,
) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .min_w_0()
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(mark)
    .child(div().flex_shrink_0().child(happened.into()))
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(c.text_2)
            .child(subject.into()),
    )
    .child(div().flex_shrink_0().child(time.into()))
}

/// A published revision in a thread: its event line in a centred pill.
pub fn thread_pill(event: Div) -> Div {
    let t = tokens();
    div()
        .flex()
        .flex_shrink_0()
        .justify_center()
        .py(px(t.space.s4))
        .child(
            event
                .h(px(t.size.conversation_chip))
                .max_w_full()
                .px(px(t.space.s10))
                .rounded_full()
                .border(px(t.size.hairline))
                .border_color(rule()),
        )
}

/// Above the message box when Backbone stopped answering: what the thread
/// still shows, and a way to ask again.
pub fn thread_alert(message: impl Into<SharedString>, retry: Stateful<Div>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .min_h(px(t.size.button))
            .mx(px(t.space.s12))
            .mb(px(t.space.s8))
            .px(px(t.space.s10))
            .py(px(t.space.s6))
            .rounded(px(t.radius.pane))
            .bg(c.attention_soft)
            .text_color(c.text),
        &t.text.meta,
    )
    .child(icon("unplug", t.size.icon - 2.0, c.attention_text))
    .child(div().flex_1().min_w_0().child(message.into()))
    .child(link(retry.underline()).text_color(c.attention_text))
}

/// The small line under a message: its state, or its time and actions.
pub fn message_meta() -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(t.space.s6))
            .min_h(px(t.size.anchor))
            .text_color(c.muted),
        &t.text.label,
    )
    .font_weight(t.text.meta.weight())
}

/// A square button for one action under a message, such as Copy.
pub fn message_action(id: impl Into<SharedString>, name: &str) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex_shrink_0()
        .size(px(t.size.anchor))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.radius.key))
        .cursor_pointer()
        .hover(|el| el.bg(colors().selected))
        .child(icon(name, t.size.icon - 2.0, c.muted))
}

/// The person's message: a bubble on the right on `selected`, with what it
/// refers to atop it; one that was not sent has a dashed `attention` outline
/// instead. `meta` goes under it.
pub fn message_sent(
    group: impl Into<SharedString>,
    reference: Option<Div>,
    body: impl IntoElement,
    failed: bool,
    meta: Div,
) -> Div {
    let (t, c) = (tokens(), colors());
    let bubble = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s4))
        .min_w_0()
        .max_w_full()
        .px(px(t.space.s12 + 1.0))
        .py(px(t.space.s8))
        .rounded(px(t.radius.bubble))
        .rounded_br(px(t.radius.icon_button))
        .children(reference)
        .child(body);
    div()
        .group(group.into())
        .flex()
        .flex_shrink_0()
        .flex_col()
        .items_end()
        .gap(px(t.space.s2))
        .self_end()
        .max_w(relative(0.86))
        .child(if failed {
            bubble
                .border(px(t.size.hairline))
                .border_dashed()
                .border_color(c.attention)
        } else {
            bubble.bg(c.selected)
        })
        .child(meta)
}

/// What a message refers to, atop its bubble: a revision, a section or cells.
pub fn message_reference(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s4 + 1.0))
            .min_w_0()
            .font_family(t.font.mono.clone())
            .text_color(c.accent_text),
        &t.text.label,
    )
    .font_weight(t.text.meta.weight())
    .child(icon("corner-down-right", t.size.icon - 3.0, c.muted))
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(label.into()),
    )
}

/// An agent's reply: plain text across the thread, with no bubble. `author`
/// names an agent other than the one the conversation is with. `meta` goes
/// under it.
pub fn message_reply(
    group: impl Into<SharedString>,
    author: Option<&str>,
    body: impl IntoElement,
    meta: Div,
) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .group(group.into())
        .w_full()
        .flex()
        .flex_shrink_0()
        .flex_col()
        .gap(px(t.space.s4))
        .children(author.map(|name| {
            text(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .font_family(t.font.mono.clone())
                    .text_color(c.text),
                &t.text.status,
            )
            .child(conversation_avatar(name, t.size.agent_symbol + 2.0, false))
            .child(SharedString::from(name.to_owned()))
        }))
        .child(body)
        .child(meta)
}

/// What a message refers to, such as a revision or a cell range.
pub fn anchor(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.anchor))
            .px(px(t.space.s6))
            .rounded(px(t.radius.key))
            .bg(c.accent_soft)
            .font_family(t.font.mono.clone())
            .text_color(c.accent_text),
        &t.text.key,
    )
    .font_weight(t.text.meta.weight())
    .child(label.into())
}

/// In the message box: what the next message will refer to.
pub fn composer_reference(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s4 + 1.0))
            .h(px(t.size.conversation_chip))
            .min_w_0()
            .max_w_full()
            .px(px(t.space.s8))
            .rounded(px(t.radius.slot))
            .bg(c.accent_soft)
            .font_family(t.font.mono.clone())
            .text_color(c.accent_text),
        &t.text.meta,
    )
    .child(icon("corner-down-right", t.size.icon - 2.0, c.accent_text))
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(label.into()),
    )
}

/// In the message box: one agent the person may ask, filled while chosen.
pub fn composer_choice(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    chosen: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.icon_button))
            .px(px(t.space.s8 + 1.0))
            .rounded_full()
            .border(px(t.size.hairline))
            .font_family(t.font.mono.clone())
            .cursor_pointer(),
        &t.text.label,
    )
    .font_weight(t.text.meta.weight())
    .when(chosen, |el| {
        el.bg(c.accent_soft)
            .border_color(c.focus)
            .text_color(c.accent_text)
    })
    .when(!chosen, |el| {
        el.border_color(rule_strong())
            .text_color(c.text_2)
            .hover(|el| el.bg(colors().selected))
    })
    .child(label.into())
}

/// The message box at the bottom of a conversation: who to ask and what the
/// message refers to, the field, then a note and the send button. `focused`
/// rings it in the accent; `held` dims it while nothing can be sent.
pub fn composer(
    above: Option<Div>,
    field: impl IntoElement,
    note: Option<SharedString>,
    send: Stateful<Div>,
    focused: bool,
    held: bool,
) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(t.space.s12))
        .pb(px(t.space.s12))
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(t.space.s6))
                .p(px(t.space.s8))
                .rounded(px(t.radius.composer))
                .border(px(t.size.hairline))
                .map(|el| match (held, focused) {
                    (true, _) => el.bg(c.surface).border_color(rule()),
                    (false, true) => el.bg(c.field).border_color(c.focus).shadow(vec![BoxShadow {
                        color: c.focus_halo.into(),
                        offset: point(px(0.0), px(0.0)),
                        blur_radius: px(0.0),
                        spread_radius: px(t.size.focus_halo),
                        inset: false,
                    }]),
                    (false, false) => el.bg(c.field).border_color(rule_strong()),
                })
                .children(above)
                .child(div().px(px(t.space.s4)).pt(px(t.space.s4)).child(field))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .pl(px(t.space.s4))
                        .children(note.map(|note| {
                            text(div().min_w_0().text_color(c.muted), &t.text.label)
                                .font_weight(t.text.meta.weight())
                                .child(note)
                        }))
                        .child(div().flex_1())
                        .child(send),
                ),
        )
}

/// The composer's send button: the accent once there is something to send.
pub fn send_button(id: impl Into<SharedString>, enabled: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex_shrink_0()
        .size(px(t.size.send_button))
        .rounded(px(t.radius.pane))
        .flex()
        .items_center()
        .justify_center()
        .map(|el| {
            if enabled {
                el.bg(c.accent).cursor_pointer()
            } else {
                el.bg(c.selected)
            }
        })
        .child(icon(
            "send",
            t.size.icon + 1.0,
            if enabled { c.on_accent } else { c.faint },
        ))
}

/// A small spinner beside a message or action still under way, keyed by a
/// role and stable record ID so co-rendered spinners do not share animation state.
pub fn sending_spinner(id: impl Into<gpui::ElementId>) -> impl IntoElement {
    spinner(id, colors().accent)
}
