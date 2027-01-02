//! The original text is selectable plain text, never reconstructed from its
//! preview and never rewritten by the separately anchored discussion.
use super::*;
use crate::desktop::components::Scrolling as _;
use crate::desktop::views::{clock::Local, markdown};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};
use gpui::{AnyElement, SharedString, div, px};

pub(super) fn body(view: &Interactions, cx: &mut Context<Interactions>) -> AnyElement {
    let Some(item) = view.selected.clone() else {
        return div().into_any_element();
    };
    let (t, c) = (tokens(), colors());
    let agent = view.agent.as_deref().unwrap_or_default();
    let peer = counterparty(&item, agent);
    let header = header(view, &item, cx);
    let mut column = ui::reader_column().gap(px(t.space.s10));
    let (in_list, same_second, relations, team) = view.with_ledger_cache(|cache| {
        let in_list = cache.filtered_pos.contains_key(&item.id);
        let same_second = cache
            .accepted_seconds
            .get(&(epoch(&item.accepted_at).floor() as i64))
            .copied()
            .unwrap_or(0);
        let relations = recorded_relations(&item, view.items(), cache);
        let team = super::team(&cache.key.swarms, peer).map(str::to_owned);
        (in_list, same_second, relations, team)
    });
    // A swarm member's message names its swarm above the parties.
    if let Some(team) = team {
        column = column.child(ui::text(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .text_color(c.muted)
                .child(ui::icon("users", t.size.icon, c.muted))
                .child(team),
            &t.text.status,
        ));
    }
    column = column.child(
        div()
            .max_w_full()
            .flex()
            .items_center()
            .gap(px(t.space.s12))
            .child(party(&item.sender, peer, cx))
            .child(ui::icon("arrow-right", t.size.icon, c.muted).flex_shrink_0())
            .child(party(&item.recipient, peer, cx))
            .when(item.kind != "message", |el| {
                el.child(ui::tag(item.kind.replace('_', " "), ui::Tone::Quiet))
            }),
    );
    // What the record links to comes before the text, as its context.
    if !relations.is_empty() {
        let mut links = div().flex().flex_col().items_start().gap(px(t.space.s6));
        for (n, (relation, inverse)) in relations.into_iter().enumerate() {
            let label = relation_label(&relation.relation, inverse, &relation.target);
            let action = link_action(&relation.target);
            let target = relation.target;
            let name = view
                .with_ledger_cache(|cache| {
                    cache.id_to_index.get(&target.id).map(|&idx| {
                        let m = &view.items()[idx];
                        format!(
                            "{} → {} · {}",
                            actor_name(&m.sender),
                            actor_name(&m.recipient),
                            render::time(epoch(&m.accepted_at))
                        )
                    })
                })
                .unwrap_or_else(|| format!("{} {}", target.kind, target.id));
            let text = SharedString::from(format!("{label} · {name}"));
            let Some(action) = action else {
                // Nothing to open: a plain label, not a control.
                // Selectable, a long label wraps rather than hiding a part.
                links = links.child(ui::text(
                    div()
                        .max_w_full()
                        .flex()
                        .items_center()
                        .min_h(px(t.size.chip))
                        .px(px(t.space.s10))
                        .text_color(c.muted)
                        .child(selection::text(view, &text, cx)),
                    &t.text.meta,
                ));
                continue;
            };
            // Too long for the column, the chip ellipsizes; whole on hover.
            let link = ui::interaction_chip(
                SharedString::from(format!("interaction-link-{n}")),
                text.clone(),
                false,
            )
            .max_w_full()
            .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(text.clone())).into());
            links = links.child(match action {
                LinkAction::Choose(id) => {
                    link.on_click(cx.listener(move |view, _, _, cx| view.choose(id.clone(), cx)))
                }
                LinkAction::Discussion(id) => link.on_click(
                    cx.listener(move |view, _, _, cx| view.open_discussion(id.clone(), cx)),
                ),
                LinkAction::Reference(kind, id) => {
                    link.on_click(cx.listener(move |view, _, window, cx| {
                        view.open_reference(kind, id.clone(), window, cx)
                    }))
                }
                LinkAction::Answer(id) => {
                    link.on_click(cx.listener(move |view, _, _, cx| view.open_answer(id, cx)))
                }
            });
        }
        column = column.child(links);
    }
    if item.relations_truncated {
        column = column.child(ui::notice(
            "info",
            "Additional recorded links exist beyond this page’s limit.",
            None,
        ));
    }
    if !in_list {
        column=column.child(ui::notice("info","This message isn’t in the list for the current window or filter. It stays open here until you choose another.",None));
    }
    if epoch(&item.accepted_at) < view.window.start && in_list {
        column = column.child(ui::notice(
            "clock",
            format!(
                "Sent {}, before this window; its recorded delivery lifecycle overlaps the window.",
                render::time(epoch(&item.accepted_at))
            ),
            None,
        ));
    }
    if same_second > 1 {
        column = column.child(ui::notice("clock", format!("{same_second} messages were recorded in this second. Their order here does not imply an order within the second."), None));
    }
    if item.sender.kind == "unknown" {
        column = column.child(ui::notice(
            "circle-help",
            "The sender was not recorded. No agent is inferred.",
            None,
        ));
    } else if item.sender.kind == "owner" {
        column = column.child(ui::text(
            div()
                .text_color(c.muted)
                .child("Sent by you through Agent Interface Core."),
            &t.text.meta,
        ));
    }
    if let Some(error) = view.link_error {
        column = column.child(ui::notice_with(
            "info",
            selection::text(view, error, cx),
            None,
        ));
    }
    if let Some(error) = view.detail_error {
        column = column.child(ui::notice_with(
            "info",
            selection::text(view, error.message(), cx),
            None,
        ));
    }
    let retained = item.body.text.as_deref().unwrap_or(&item.preview);
    // The message reads as its author wrote it, Markdown included.
    let look = markdown::Look {
        style: &t.text.doc_body,
        color: c.text,
        line_height: 1.55,
        gap: t.space.s8,
        compact: false,
        quiet_head: false,
    };
    let message = ui::message_frame(markdown::render_in(
        &markdown::authored(retained),
        &look,
        view,
        cx,
    ));
    column = column.child(message.mt(px(t.space.s8)));
    if item.body.level != "full" {
        column=column.child(ui::notice("link-2-off",
            if item.body.level=="excerpt" {"Full message not retained. This record kept only the opening shown above. The rest can’t be recovered."}
            else {"Full message not retained. Only the recorded preview is available."},None));
    }
    column = column.child(delivery(&item));
    let toggle = if view.technical {
        "Hide details"
    } else {
        "Details"
    };
    let toggle = ui::interaction_button(
        ui::text(
            div()
                .id("interaction-details")
                .flex()
                .items_center()
                .gap(px(t.space.s4))
                .mt(px(t.space.s8))
                .text_color(c.muted)
                .cursor_pointer()
                .hover(|el| el.text_color(c.text))
                .child("Details")
                .child(ui::icon(
                    if view.technical {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    t.size.icon,
                    c.muted,
                )),
            &t.text.status,
        ),
        toggle.into(),
    )
    .on_click(cx.listener(|view, _, _, cx| {
        view.technical = !view.technical;
        cx.notify();
    }));
    column = column.child(div().flex().child(toggle));
    if view.technical {
        column = column.child(details(view, &item, cx));
    }
    div()
        .size_full()
        .min_w_0()
        .flex()
        .flex_col()
        .border_l(px(t.size.hairline))
        .border_color(c.line)
        .child(header)
        .child(
            div()
                .id("interaction-reader")
                .flex_1()
                .min_h_0()
                .scrolls_y()
                .p(px(t.space.s18))
                .child(column),
        )
        .into_any_element()
}

/// One side of the message by name. The other party, an agent with messages
/// of its own, opens them.
fn party(who: &Actor, peer: &Actor, cx: &mut Context<Interactions>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let name = ui::text(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(c.text)
            .when(who.kind == "agent", |el| {
                el.font_family(t.font.mono.clone())
            })
            .when(matches!(who.kind.as_str(), "unknown" | "external"), |el| {
                el.text_color(c.muted).italic()
            })
            .child(actor_name(who).to_owned()),
        &t.text.group_title,
    );
    if !std::ptr::eq(who, peer) || who.kind != "agent" || who.id.is_none() {
        return name.into_any_element();
    }
    let label = SharedString::from(format!("Center {}’s messages", actor_name(who)));
    let tip = label.clone();
    ui::interaction_button(
        div()
            .id("interaction-pivot")
            .min_w_0()
            .px(px(t.space.s4))
            .rounded(px(t.radius.icon_button))
            .cursor_pointer()
            .hover(|el| el.bg(c.hover))
            .child(name),
        label,
    )
    .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into())
    .on_click(cx.listener(|view, _, _, cx| view.pivot(cx)))
    .into_any_element()
}

/// The recorded delivery steps along one line, each short with its time;
/// in full, with its exact time, on hover.
fn delivery(item: &Interaction) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let steps: Vec<_> = item
        .lifecycle
        .items
        .iter()
        .filter(|event| event.kind != "attempt")
        .collect();
    let mut line = div().flex().items_start().gap(px(t.space.s6));
    for (n, event) in steps.iter().enumerate() {
        let failed = event
            .outcome
            .as_deref()
            .is_some_and(|s| matches!(s, "failed" | "cancelled" | "not_taken"));
        let pending = event
            .outcome
            .as_deref()
            .is_some_and(|s| matches!(s, "pending" | "queued" | "offered"));
        let color = if failed { c.attention } else { c.text_2 };
        let (label, full) = match event.kind.as_str() {
            "accepted" => ("Accepted", "Accepted"),
            "queued" => ("Queued", "Queued"),
            "delivered" => ("Delivered", "Delivered to the runtime"),
            "acknowledged" => ("Acknowledged", "Acknowledged through the inbox"),
            "failed" => ("Failed", "Failed"),
            other => (other, other),
        };
        let outcome = event
            .outcome
            .as_deref()
            .map(|o| format!(" · {o}"))
            .unwrap_or_default();
        let at = epoch(&event.time);
        let observed = if event.time_basis == "observed" {
            " · observed"
        } else {
            ""
        };
        let exact = Local::at(at)
            .map(|date| format!("{}, {}", date.date(), date.seconds()))
            .unwrap_or_default();
        let tip = SharedString::from(format!("{full}{outcome} · {exact}{observed}"));
        let more = n + 1 < steps.len();
        line = line.child(
            div()
                .id(SharedString::from(format!("interaction-step-{n}")))
                .when(more, |el| el.flex_1())
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s6))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .flex_shrink_0()
                                .size(px(t.size.interaction_lifecycle_mark))
                                .rounded_full()
                                .border(px(t.size.hairline))
                                .border_color(color)
                                .when(!pending, |el| el.bg(color)),
                        )
                        .when(more, |el| {
                            el.child(
                                div()
                                    .flex_1()
                                    .h(px(t.size.hairline))
                                    .mx(px(t.space.s4))
                                    .bg(c.line),
                            )
                        }),
                )
                .child(ui::text(
                    div()
                        .min_w_0()
                        .text_ellipsis()
                        .text_color(if failed { c.attention_text } else { c.text_2 })
                        .child(format!("{label}{outcome}")),
                    &t.text.status,
                ))
                .child(ui::text(
                    div()
                        .font_family(t.font.mono.clone())
                        .text_color(c.muted)
                        .child(format!("{}{observed}", render::time(at))),
                    &t.text.meta,
                ))
                .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into()),
        );
    }
    let mut evidence = ui::text(
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .mt(px(t.space.s12))
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(line);
    if item.lifecycle.items.is_empty() {
        evidence = evidence.child("Delivery steps not recorded.");
    }
    if item.lifecycle.next_cursor.is_some() {
        evidence = evidence.child("More delivery steps exist than this view can load.");
    }
    evidence.child(
        "Delivery and acknowledgement show that a message reached its destination. They do not show understanding or action.",
    )
}

/// The record's exact facts and its attempts, selectable.
fn details(view: &Interactions, item: &Interaction, cx: &mut Context<Interactions>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let reason = item
        .body
        .reason
        .as_ref()
        .map(|s| format!(" · {s}"))
        .unwrap_or_default();
    // The message's own status; attempt outcomes are per attempt.
    let observed = item
        .status
        .observed_at
        .as_deref()
        .and_then(|at| Local::at(epoch(at)))
        .map(|date| format!(" · observed {}, {}", date.date(), date.seconds()))
        .unwrap_or_default();
    let facts = [
        ("Message", item.id.to_string()),
        ("Operation", item.operation_id.to_string()),
        ("Original target", item.original_target.to_string()),
        ("Sender attribution", item.sender.attribution.to_string()),
        ("Retention", format!("{}{reason}", item.body.level)),
        ("Status", format!("{}{observed}", item.status.value)),
        ("Status evidence", item.status.evidence.to_string()),
        ("Attempts", item.attempt_count.to_string()),
    ];
    let mut well = ui::text(
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .px(px(t.space.s14))
            .py(px(t.space.s10))
            .rounded(px(t.radius.row))
            .bg(c.panel)
            .text_color(c.text_2),
        &t.text.meta,
    );
    for (label, value) in facts {
        well = well.child(
            div()
                .flex()
                .gap(px(t.space.s12))
                .child(
                    div()
                        .w(px(t.size.fact_label))
                        .flex_shrink_0()
                        .text_color(c.muted)
                        .child(label),
                )
                .child(
                    selection::text(view, &value, cx)
                        .min_w_0()
                        .font_family(t.font.mono.clone()),
                ),
        );
    }
    for attempt in &item.attempts.items {
        well = well.child(
            selection::text(
                view,
                &format!(
                    "{} · {} · {} · {}",
                    attempt.id, attempt.source, attempt.outcome, attempt.recorded_at
                ),
                cx,
            )
            .font_family(t.font.mono.clone()),
        );
    }
    if item.attempts.next_cursor.is_some() {
        well = well.child("Additional attempts were not loaded.");
    }
    well
}

/// One line of controls above the scrolling message: when it was sent, exact
/// on hover; where it sits in the list and the way through it; copy; close.
fn header(view: &Interactions, item: &Interaction, cx: &mut Context<Interactions>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let sent = outgoing(item, view.agent.as_deref().unwrap_or_default());
    let (position, total, prev_id, next_id) = view.with_ledger_cache(|cache| {
        let position = cache.filtered_pos.get(&item.id).copied();
        let total = cache.filtered.len();
        let id_at = |delta: isize| {
            position.and_then(|pos| {
                usize::try_from(pos as isize + delta)
                    .ok()
                    .and_then(|next| cache.filtered.get(next))
                    .map(|&index| view.items()[index].id.clone())
            })
        };
        (position, total, id_at(-1), id_at(1))
    });
    let local = Local::at(epoch(&item.accepted_at));
    let when = local.as_ref().map(Local::seconds).unwrap_or_default();
    let exact = SharedString::from(format!(
        "{} {}",
        if sent { "Sent" } else { "Received" },
        local
            .map(|date| format!("{}, {} · {}", date.date(), date.seconds(), date.offset()))
            .unwrap_or_default()
    ));
    let mut header = ui::text(
        div()
            .flex_shrink_0()
            .h(px(t.size.quick_header))
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .pl(px(t.space.s20))
            .pr(px(t.space.s12))
            .border_b(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.muted),
        &t.text.status,
    );
    // Narrow, the message fills the view; the list is back from here.
    if !view.split() {
        header = header.child(
            ui::interaction_back_button("interaction-reader-back", "Messages")
                .flex_shrink_0()
                .on_click(cx.listener(|view, _, _, cx| view.go_back(cx))),
        );
    }
    header = header
        .child(
            div()
                .id("interaction-reader-time")
                .min_w_0()
                .text_ellipsis()
                .child(when)
                .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(exact.clone())).into()),
        )
        .child(div().flex_1());
    if let Some(position) = position {
        header = header.child(
            div()
                .flex_shrink_0()
                .mr(px(t.space.s6))
                .child(format!("{} of {total}", position + 1)),
        );
    }
    for (id, icon, delta, next) in [
        ("interaction-previous", "chevron-up", -1, prev_id),
        ("interaction-next", "chevron-down", 1, next_id),
    ] {
        header = header.child(
            ui::interaction_button(
                ui::icon_button_if(next.is_some(), id, icon),
                if delta < 0 {
                    "Previous message".into()
                } else {
                    "Next message".into()
                },
            )
            .flex_shrink_0()
            .when(next.is_none(), |button| {
                button
                    .opacity(0.35)
                    .aria_description("No message in this direction")
            })
            .on_click(cx.listener(move |view, _, _, cx| {
                if let Some(id) = &next {
                    view.choose(id.clone(), cx);
                }
            })),
        );
    }
    header = header.child(
        ui::interaction_icon_button("interaction-copy", "copy", "Copy retained message text")
            .flex_shrink_0()
            .on_click(cx.listener(|view, _, _, cx| {
                if let Some(text) = view
                    .selected
                    .as_ref()
                    .map(|m| m.body.text.as_deref().unwrap_or(&m.preview))
                {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
                }
            })),
    );
    // Side by side, the open message closes from its own column.
    if view.split() {
        header = header.child(
            ui::interaction_icon_button("interaction-close", "x", "Close the message")
                .flex_shrink_0()
                .on_click(cx.listener(|view, _, _, cx| view.close_message(cx))),
        );
    }
    header
}

/// A provider may project an actual incoming link onto its target, including
/// when its source lies outside this window. Preserve its source and direction.
fn recorded_relations(
    item: &Interaction,
    visible: &[Interaction],
    cache: &LedgerCache,
) -> Vec<(api::Relation, bool)> {
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    let incoming_indices = cache
        .incoming_relations
        .get(&item.id)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let candidates = std::iter::once(item).chain(incoming_indices.iter().map(|&idx| &visible[idx]));
    for record in candidates {
        for relation in &record.relations {
            let source = relation
                .source_interaction_id
                .as_deref()
                .unwrap_or(&record.id);
            let incoming = source != item.id
                && matches!(
                    relation.target.kind.as_str(),
                    "interaction" | "owner_request"
                )
                && relation.target.id == item.id;
            if source != item.id && !incoming {
                continue;
            }
            if !seen.insert((
                source.to_owned(),
                relation.relation.clone(),
                relation.target.kind.clone(),
                relation.target.id.clone(),
            )) {
                continue;
            }
            let mut link = relation.clone();
            if incoming {
                link.target.kind = "interaction".into();
                link.target.id = source.into();
            }
            links.push((link, incoming));
        }
    }
    links
}

/// What a recorded relation reads as, `inverse` when it was projected onto
/// its target.
fn relation_label(relation: &str, inverse: bool, target: &api::RelationTarget) -> &'static str {
    match (relation, inverse) {
        ("reply_to", false) => "Reply to",
        ("reply_to", true) => "Reply",
        ("corrects", false) => "Corrects",
        ("corrects", true) => "Corrected by",
        ("for_owner_request", false) => "For your request",
        ("for_owner_request", true) => "Delegated as",
        ("asked_in_conversation", _) => "Asked for in your conversation",
        // Agent Interface Core keeps such records as they were stored, though it
        // no longer keeps progress reports.
        // A report record whose own kind is an answer is that answer.
        ("from_report", _) if target.artifact_kind.as_deref() == Some("response") => {
            "From an answer"
        }
        ("from_report", _) => "From a progress report",
        _ => "Recorded link",
    }
}

/// What choosing a recorded link opens.
#[derive(Clone, Debug, PartialEq, Eq)]
enum LinkAction {
    /// That message, in the list.
    Choose(String),
    /// The discussion about that message.
    Discussion(String),
    /// The conversation about that artifact.
    Reference(agent_interface_roster::conversations::Kind, String),
    /// That answer, over Responses.
    Answer(u64),
}

/// What choosing a link to `target` opens; `None` shows it as a plain label.
/// A progress report, and a report's or a plan's conversation, are among
/// those: Agent Interface Core no longer keeps them, though older records still
/// name them.
fn link_action(target: &api::RelationTarget) -> Option<LinkAction> {
    use agent_interface_roster::conversations::Kind;
    let artifact = target.artifact_kind.as_deref();
    match target.kind.as_str() {
        "interaction" | "owner_request" => Some(LinkAction::Choose(target.id.clone())),
        "conversation" => match artifact.and_then(conversation_kind)? {
            Kind::Interaction => Some(LinkAction::Discussion(target.id.clone())),
            kind => Some(LinkAction::Reference(kind, target.id.clone())),
        },
        // A record names its own kind: only an answer is still kept.
        "report" if artifact == Some("response") => target.id.parse().ok().map(LinkAction::Answer),
        _ => None,
    }
}

fn conversation_kind(kind: &str) -> Option<agent_interface_roster::conversations::Kind> {
    use agent_interface_roster::conversations::Kind;
    Some(match kind {
        "interaction" => Kind::Interaction,
        "document" => Kind::Document,
        "sheet" => Kind::Sheet,
        "response" => Kind::Response,
        "skill" => Kind::Skill,
        "policy" => Kind::Policy,
        "video" => Kind::Video,
        _ => return None,
    })
}
