//! Shared conversation UI primitives: avatar, Chat toggle, panel, thread items,
//! message bubbles, composer and sending spinner.

use gpui::{
    AnyElement, BoxShadow, Div, Pixels, Rgba, SharedString, Stateful, div, point, prelude::*, px,
    relative,
};

use super::super::design::{colors, tokens};
use super::{
    AgentState, Scrolling as _, agent_symbol, icon, link, rule, rule_strong, spinner, text, wash,
};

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

/// The pill in its reader's toolbar or header that opens and closes a
/// conversation: a message icon and "Chat", then how many replies are new,
/// or the agent's state while it works or needs the person. Filled faintly
/// while closed, more strongly while open or under the pointer.
pub fn conversation_toggle(
    button: Stateful<Div>,
    open: bool,
    unread: u64,
    state: AgentState,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    // Open, the card itself shows the thread and the agent's state.
    let tail = if open {
        None
    } else if unread > 0 {
        Some(
            div()
                .text_color(c.accent_text)
                .child(unread.to_string())
                .into_any_element(),
        )
    } else if state.working() || state.needs_you() {
        Some(agent_symbol(state).into_any_element())
    } else {
        None
    };
    text(
        button
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.icon_button + t.space.s2))
            .px(px(t.space.s10))
            .rounded(px(t.radius.icon_button))
            .cursor_pointer()
            .text_color(c.text)
            .map(|el| {
                if open {
                    el.bg(wash(true))
                } else {
                    el.bg(wash(false)).hover(|el| el.bg(wash(true)))
                }
            }),
        &t.text.body,
    )
    .font_weight(t.text.label.weight())
    .child(icon("message-square", t.size.icon, c.muted))
    .child("Chat")
    .children(tail)
}

/// Where an open conversation sits beside a reader in a pane `pane` wide
/// (0 before it is measured): the width it was dragged to, else
/// `conversation_wide`, or `conversation_slim` in a pane narrower than
/// `conversation_slim_pane`; never narrower than `conversation_width`, or
/// than the pane where that is narrower still. When `page_min` is given and
/// `pane` is known, the drawn width leaves at least `page_min` for the page
/// beside it (at most `min(0.75 * pane, pane - page_min)`), without changing
/// the stored width. It holds a [`conversation_card`], inset from the reader's edges.
pub fn conversation_panel(pane: f32, page_min: Option<f32>) -> Div {
    let t = tokens();
    let width = match super::super::settings::conversation_width() {
        Some(width) => width as f32,
        None if pane > 0.0 && pane < t.size.conversation_slim_pane => t.size.conversation_slim,
        None => t.size.conversation_wide,
    };
    let least = match pane > 0.0 {
        true => t.size.conversation_width.min(pane),
        false => t.size.conversation_width,
    };
    let panel = div()
        .debug_selector(|| "conversation-panel".into())
        .relative()
        .flex_shrink_0()
        .w(px(width))
        .min_w(px(least));
    let panel = match page_min.filter(|_| pane > 0.0) {
        Some(min) => panel.max_w(px((pane * 0.75).min((pane - min).max(0.0)))),
        None => panel.max_w(gpui::relative(0.75)),
    };
    panel
        .h_full()
        .min_h_0()
        .flex()
        .flex_col()
        .pt(px(t.space.s10))
        .pb(px(t.space.s10))
        .pr(px(t.space.s10))
        .pl(px(t.space.s6))
}

/// The card an open conversation is drawn on.
pub fn conversation_card() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .debug_selector(|| "conversation-card".into())
        .w_full()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(t.radius.composer))
        .border(px(t.size.hairline))
        .border_color(c.line_strong)
        .bg(c.field)
        .shadow(super::popover_shadow())
}

/// The top of an open conversation: "Chat", who it is with, and the button
/// that minimizes it. What it is about sits beside it, so it is not named.
pub fn conversation_header(agent: Option<impl IntoElement>, minimize: Stateful<Div>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .debug_selector(|| "conversation-header".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.conversation_header))
            .pt(px(t.space.s2))
            .pl(px(t.space.s20))
            .pr(px(t.space.s8)),
        &t.text.row,
    )
    .child(
        div()
            .flex_shrink_0()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(c.text)
            .child("Chat"),
    )
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(c.muted)
            .children(agent),
    )
    .child(minimize)
}

/// Who an open conversation is with, as a button where others can be asked too. A long
/// name is cut, and the chevron stays beside it.
pub fn agent_button(id: &'static str, name: &str) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .min_w_0()
        .items_center()
        .gap(px(t.space.s2))
        .h(px(t.size.reader_control))
        .px(px(t.space.s4))
        .rounded(px(t.radius.icon_button))
        .cursor_pointer()
        .hover(|el| el.bg(wash(false)))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(SharedString::from(name.to_owned())),
        )
        .child(icon("chevron-down", t.size.icon - 2.0, c.muted))
}

/// A marker across a thread: a day, centred, or where the new messages
/// begin (`new`), "New" in the accent between two soft rules.
pub fn thread_divider(label: impl Into<SharedString>, new: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let rule = || {
        div()
            .flex_1()
            .h(px(t.size.hairline))
            .bg(c.accent)
            .opacity(t.size.thread_new_rule)
    };
    let row = div().flex().flex_shrink_0().items_center().justify_center();
    if new {
        text(row, &t.text.status)
            .h(px(t.size.thread_new))
            .mt(px(t.space.s4))
            .gap(px(t.space.s12))
            .font_weight(t.text.label.weight())
            .text_color(c.accent_text)
            .child(rule())
            .child(label.into())
            .child(rule())
    } else {
        text(row.py(px(t.space.s4)), &t.text.label)
            .text_color(c.muted)
            .child(label.into())
    }
}

/// A day across a chat's thread, centred in the room the chat gives it.
pub fn chat_day(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .h(px(t.size.thread_day)),
        &t.text.status,
    )
    .text_color(c.muted)
    .child(label.into())
}

/// At the foot of a thread while its agent works or needs the person: the
/// agent's symbol, its name and what it is doing.
pub fn thread_live(symbol: Div, agent: &str, status: Div) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.conversation_chip))
            .mt(px(t.space.s12))
            .min_w_0(),
        &t.text.row,
    )
    .child(symbol)
    .child(
        div()
            .flex_shrink_0()
            .font_weight(t.text.row_selected.weight())
            .text_color(c.text)
            .child(SharedString::from(agent.to_owned())),
    )
    .child(status)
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

/// Over the foot of a thread scrolled away from its end: a round button
/// that goes back to the latest.
pub fn thread_latest(button: Stateful<Div>) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(px(t.space.s6))
        .flex()
        .justify_center()
        .child(
            button
                .size(px(t.size.latest_button))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border(px(t.size.hairline))
                .border_color(c.line_strong)
                .bg(c.selected)
                .shadow(super::popover_shadow())
                .cursor_pointer()
                .child(icon("chevron-down", t.size.icon + 1.0, c.text_2)),
        )
}

/// A published revision in a thread: its event line in a centred pill.
pub fn thread_pill(event: impl Styled + IntoElement) -> Div {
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

/// Above the message box when Core stopped answering: what the thread
/// still shows, and a way to ask again.
pub fn thread_alert(message: impl IntoElement, retry: Stateful<Div>) -> Div {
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
    .child(div().flex_1().min_w_0().child(message))
    .child(link(retry.underline()).text_color(c.attention_text))
}

/// The small line under a message: its state, or its time and actions,
/// as tall as its buttons either way so it keeps its height as it changes.
pub fn message_meta() -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(t.space.s6))
            .min_h(px(t.size.message_action))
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
        .size(px(t.size.message_action))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.radius.icon_button))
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
        .px(px(t.space.s14))
        .pt(px(t.space.s8 + 1.0))
        .pb(px(t.space.s10))
        .rounded(px(t.radius.bubble))
        .children(reference)
        .child(body);
    div()
        .group(group.into())
        .flex()
        .flex_shrink_0()
        .flex_col()
        .items_end()
        .gap(px(t.space.s2))
        .mt(px(t.space.s10))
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

/// The group of a button holding a [`message_reference`], which brightens
/// it to the text while the pointer is over the button.
pub const MESSAGE_REFERENCE_GROUP: &str = "message-reference";

/// What a message refers to, atop its bubble: a revision, a section or
/// cells, after an arrow pointing down into it.
pub fn message_reference(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .min_w_0()
            .text_color(c.muted)
            .group_hover(MESSAGE_REFERENCE_GROUP, |style| {
                style.text_color(colors().text)
            }),
        &t.text.body,
    )
    .child(
        icon("corner-down-right", t.size.icon - 1.0, c.muted)
            .group_hover(MESSAGE_REFERENCE_GROUP, |style| {
                style.text_color(colors().text)
            }),
    )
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
        .mt(px(t.space.s8))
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

/// Under an agent's reply that made a revision, or that names files: **Changed**, then
/// a [`changed_chip`] or [`changed_label`] for each place or file it changed.
pub fn message_changes(chips: impl IntoIterator<Item = impl IntoElement>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(t.space.s6))
            .mt(px(t.space.s4))
            .mb(px(t.space.s6))
            .text_color(c.muted),
        &t.text.body,
    )
    .child(div().mr(px(t.space.s2)).child("Changed"))
    .children(chips)
}

/// One place a revision changed, never wider than the thread, where nothing can show it.
pub fn changed_label(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .min_w_0()
            .max_w_full()
            .items_center()
            .h(px(t.size.conversation_chip))
            .px(px(t.space.s10))
            .rounded_full()
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .text_color(c.text_2),
        &t.text.body,
    )
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(label.into()),
    )
}

/// A [`changed_label`], or one file an agent changed, as a round-ended button that
/// shows it. A screen reader says the `whole` of it.
pub fn changed_chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    whole: &str,
) -> Stateful<Div> {
    changed_label(label)
        .id(id.into())
        .cursor_pointer()
        .hover(|chip| {
            let c = colors();
            chip.bg(c.selected).border_color(c.muted).text_color(c.text)
        })
        .role(gpui::accesskit::Role::Button)
        .aria_label(format!("Show {whole}"))
        .debug_selector(|| "conversation-changed".into())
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

/// In the message box: what the next message will refer to, drawn as a
/// [`message_reference`].
pub fn composer_reference(label: impl Into<SharedString>) -> Div {
    message_reference(label).px(px(tokens().space.s4))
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
            .max_w_full()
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
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(label.into()),
    )
}

/// Give up grown field height before the thread shrinks below `thread_least`.
const COMPOSER_SHRINK: f32 = 10_000.0;

/// The message box at the bottom of a conversation: who to ask and what the
/// message refers to, then the field between the button that adds images
/// and the send button, on one line. Once the message takes more than a line
/// (`tall`) the field spans the box with the buttons under it. A note goes
/// last. `focused` rings it in the accent; `held` dims it while nothing can be sent.
/// Short of room, the field gives up height down to a line first, then what
/// sits above it and any note below scroll to their minimums; the buttons do
/// not shrink.
#[allow(
    clippy::too_many_arguments,
    reason = "each part of the box is the caller's"
)]
pub fn composer(
    above: Option<impl IntoElement>,
    above_min: Pixels,
    field: impl IntoElement,
    note: Option<AnyElement>,
    attach: Option<Stateful<Div>>,
    send: Stateful<Div>,
    tall: bool,
    focused: bool,
    held: bool,
    field_min: Pixels,
) -> Div {
    let (t, c) = (tokens(), colors());
    let note_line = t.text.label.size() * 1.5;
    let mut least = px(t.space.s10 + 2.0 * t.space.s8 + 2.0 * t.size.hairline + t.size.send_button);
    if tall {
        least += px(t.space.s6 + t.space.s4) + field_min;
    }
    if above.is_some() {
        least += px(t.space.s6) + above_min;
    }
    if note.is_some() {
        least += px(t.space.s6) + note_line;
    }
    let field = div()
        .min_w_0()
        .flex()
        .flex_col()
        .map(|mut el| {
            if tall {
                el.style().flex_shrink = Some(COMPOSER_SHRINK);
                el.overflow_hidden()
                    .min_h(field_min + px(t.space.s4))
                    .px(px(t.space.s6))
                    .pt(px(t.space.s4))
            } else {
                el.min_h_0().flex_1().px(px(t.space.s4))
            }
        })
        .child(field);
    let row = div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s4));
    let mut outer = div()
        .debug_selector(|| "conversation-composer".into())
        .w_full()
        .min_h(least)
        .flex()
        .flex_col()
        .px(px(t.space.s10))
        .pb(px(t.space.s10))
        .child(
            div()
                .w_full()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s6))
                .p(px(t.space.s8))
                .rounded(px(t.radius.composer))
                .border(px(t.size.hairline))
                .map(|el| match (held, focused) {
                    (true, _) => el.bg(c.surface).border_color(c.line),
                    (false, true) => {
                        let ring = BoxShadow {
                            color: c.focus_halo.into(),
                            offset: point(px(0.0), px(0.0)),
                            blur_radius: px(0.0),
                            spread_radius: px(t.size.focus_halo),
                            inset: false,
                        };
                        el.bg(c.panel).border_color(c.accent).shadow(vec![ring])
                    }
                    (false, false) => el.bg(c.panel).border_color(c.line),
                })
                .children(above)
                .map(|el| {
                    if tall {
                        el.child(field)
                            .child(row.children(attach).child(div().flex_1()).child(send))
                    } else {
                        el.child(row.children(attach).child(field).child(send))
                    }
                })
                .children(note.map(|note| {
                    text(
                        div()
                            .id("conversation-note")
                            .debug_selector(|| "conversation-note".into())
                            .min_w_0()
                            .min_h(note_line)
                            .px(px(t.space.s4))
                            .text_color(c.muted),
                        &t.text.label,
                    )
                    .font_weight(t.text.meta.weight())
                    .child(note)
                    .scrolls_y()
                })),
        );
    outer.style().flex_shrink = Some(COMPOSER_SHRINK);
    outer
}

/// The message box's button that adds pictures, round like the send button.
pub fn attach_button(id: impl Into<SharedString>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex_shrink_0()
        .size(px(t.size.send_button))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|el| el.bg(colors().selected))
        .child(icon("image-plus", t.size.icon + 1.0, c.muted))
}

/// The composer's send button: the accent once there is something to send.
pub fn send_button(id: impl Into<SharedString>, enabled: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex_shrink_0()
        .size(px(t.size.send_button))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .when(enabled, |el| el.bg(c.accent).cursor_pointer())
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
