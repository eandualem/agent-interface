//! The original text is selectable plain text, never reconstructed from its
//! preview and never rewritten by the separately anchored discussion.
use super::*;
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
    let mut column = ui::reader_column().gap(px(t.space.s14));
    let (in_list, same_second, relations) = view.with_ledger_cache(|cache| {
        let in_list = cache.filtered_pos.contains_key(&item.id);
        let same_second = cache
            .accepted_seconds
            .get(&(epoch(&item.accepted_at).floor() as i64))
            .copied()
            .unwrap_or(0);
        let relations = recorded_relations(&item, view.items(), cache);
        (in_list, same_second, relations)
    });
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
    column = column
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(ui::reader_label("ORIGINAL MESSAGE"))
                .when(item.body.level == "full", |row| {
                    row.child(ui::text(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c.muted)
                            .child("kept in full, exactly as sent"),
                        &t.text.meta,
                    ))
                })
                .child(div().flex_1())
                .child(
                    ui::interaction_icon_button(
                        "interaction-copy",
                        "copy",
                        "Copy retained message text",
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(text) = view
                            .selected
                            .as_ref()
                            .map(|m| m.body.text.as_deref().unwrap_or(&m.preview))
                        {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
                        }
                    })),
                ),
        )
        .child(message);
    if item.body.level != "full" {
        column=column.child(ui::notice("link-2-off",
            if item.body.level=="excerpt" {"Full message not retained. This record kept only the opening shown above. The rest can’t be recovered."}
            else {"Full message not retained. Only the recorded preview is available."},None));
    }
    let mut delivery = div().flex().flex_col();
    for event in item
        .lifecycle
        .items
        .iter()
        .filter(|event| event.kind != "attempt")
    {
        let failed = event
            .outcome
            .as_deref()
            .is_some_and(|s| matches!(s, "failed" | "cancelled" | "not_taken"));
        let pending = event
            .outcome
            .as_deref()
            .is_some_and(|s| matches!(s, "pending" | "queued" | "offered"));
        let color = if failed { c.attention } else { c.text_2 };
        let label = match event.kind.as_str() {
            "accepted" => "Accepted",
            "queued" => "Queued",
            "delivered" => "Delivered to the runtime",
            "acknowledged" => "Acknowledged through the inbox",
            "failed" => "Failed",
            other => other,
        };
        delivery = delivery.child(ui::text(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .min_h(px(t.size.interaction_lifecycle_row))
                .child(
                    div()
                        .size(px(t.size.interaction_lifecycle_mark))
                        .rounded_full()
                        .border(px(t.size.hairline))
                        .border_color(color)
                        .when(!pending, |el| el.bg(color)),
                )
                .child(selection::text(view, label, cx))
                .children(
                    event
                        .outcome
                        .clone()
                        .map(|o| div().text_color(color).child(selection::text(view, &o, cx))),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .font_family(t.font.mono.clone())
                        .text_color(c.muted)
                        .child(format!(
                            "{}{}",
                            render::time(epoch(&event.time)),
                            if event.time_basis == "observed" {
                                " · observed"
                            } else {
                                ""
                            }
                        )),
                ),
            &t.text.meta,
        ));
    }
    if item.lifecycle.items.is_empty() {
        delivery = delivery.child("Delivery steps not recorded.");
    }
    if item.lifecycle.next_cursor.is_some() {
        delivery = delivery.child("More delivery steps exist than this view can load.");
    }
    column=column.child(section("DELIVERY", "as recorded", delivery))
        .child(ui::text(div().text_color(c.muted).child("Delivery and acknowledgement show that a message reached its destination. They do not show understanding or action."),&t.text.meta));
    if !relations.is_empty() {
        let mut links = div().flex().flex_col().gap(px(t.space.s6));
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
            let text = format!("{label} · {name}");
            let Some(action) = action else {
                // Nothing to open: a plain label, not a control.
                links = links.child(ui::text(
                    div()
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
            let link = ui::interaction_chip(
                SharedString::from(format!("interaction-link-{n}")),
                text,
                false,
            );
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
        column = column.child(section("LINKED", "links present in the record", links));
    }
    if item.relations_truncated {
        column = column.child(ui::notice(
            "info",
            "Additional recorded links exist beyond this page’s limit.",
            None,
        ));
    }
    column = column.child(
        ui::interaction_chip(
            "interaction-details",
            if view.technical {
                "Hide technical details"
            } else {
                "Technical details"
            },
            view.technical,
        )
        .on_click(cx.listener(|view, _, _, cx| {
            view.technical = !view.technical;
            cx.notify();
        })),
    );
    if view.technical {
        let details = format!(
            "Message {}\nOperation {}\nOriginal target {}\nSender attribution {}\nRetention {}{}\nStatus evidence {}\n{} recorded attempts",
            item.id,
            item.operation_id,
            item.original_target,
            item.sender.attribution,
            item.body.level,
            item.body
                .reason
                .as_ref()
                .map(|s| format!(" · {s}"))
                .unwrap_or_default(),
            item.status.evidence,
            item.attempt_count
        );
        column = column.child(selection::text(view, &details, cx).font_family(t.font.mono.clone()));
        for attempt in &item.attempts.items {
            column = column.child(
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
            column = column.child("Additional attempts were not loaded.");
        }
    }
    let mut actions = div().flex().flex_wrap().items_center().gap(px(t.space.s8));
    if item.conversation.supported {
        actions = actions.child(
            ui::interaction_primary_button("interaction-ask", "Ask about this message")
                .on_click(cx.listener(|view, _, window, cx| view.ask(window, cx))),
        );
    }
    if peer.kind == "agent" && peer.id.is_some() {
        actions = actions.child(
            ui::interaction_action(
                "interaction-pivot",
                "locate-fixed",
                format!("Center {}’s messages", actor_name(peer)),
            )
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .on_click(cx.listener(|view, _, _, cx| view.pivot(cx))),
        );
    }
    column = column.child(actions);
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
                .overflow_y_scroll()
                .p(px(t.space.s18))
                .child(column),
        )
        .into_any_element()
}

/// Direction and participants share one header row; the timestamp belongs
/// immediately beneath it, while navigation remains independent of scrolling.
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
    let mut navigation = div()
        .flex()
        .items_center()
        .gap(px(t.space.s6))
        .flex_shrink_0();
    if let Some(position) = position {
        navigation = navigation.child(ui::text(
            div()
                .font_family(t.font.mono.clone())
                .text_color(c.muted)
                .child(format!("{} of {total}", position + 1)),
            &t.text.meta,
        ));
    }
    for (id, icon, delta, next) in [
        ("interaction-previous", "chevron-up", -1, prev_id),
        ("interaction-next", "chevron-down", 1, next_id),
    ] {
        navigation = navigation.child(
            ui::interaction_icon_button(
                id,
                icon,
                if delta < 0 {
                    "Previous message"
                } else {
                    "Next message"
                },
            )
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
    // The word that opens the discussion sits beside the navigation it would cover.
    let chat = match &view.conversation {
        Some(conversation) => Some(conversation.update(cx, |c, cx| c.toggle_button(cx))),
        None if item.conversation.supported => Some(
            ui::conversation_toggle(
                div()
                    .id("interaction-discussion-open")
                    .role(gpui::accesskit::Role::Button)
                    .aria_label("Discuss this message")
                    .aria_expanded(false)
                    // As Chat itself: a click leaves the keys with the reader,
                    // since this button is gone once the discussion opens.
                    .on_click(cx.listener(|view, _, window, cx| view.ask(window, cx))),
                false,
                0,
                ui::AgentState::Unknown,
            )
            .into_any_element(),
        ),
        None => None,
    };
    navigation = navigation.children(chat);
    // Side by side, the open message closes from its own column.
    if view.split() {
        navigation = navigation.child(
            ui::interaction_icon_button("interaction-close", "x", "Close the message")
                .on_click(cx.listener(|view, _, _, cx| view.close_message(cx))),
        );
    }
    let when = Local::at(epoch(&item.accepted_at))
        .map(|date| format!("{}, {} · {}", date.date(), date.seconds(), date.offset()))
        .unwrap_or_default();
    let mut header = div()
        .flex_shrink_0()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(t.space.s8))
        .p(px(t.space.s18))
        .border_b(px(t.size.hairline))
        .border_color(c.line);
    if !view.split() {
        header = header.child(
            ui::interaction_back_button("interaction-reader-back", "Messages")
                .on_click(cx.listener(|view, _, _, cx| view.go_back(cx))),
        );
    }
    let route = ui::text(
        div()
            .min_w_0()
            .font_family(t.font.mono.clone())
            .text_color(c.text)
            .child(format!(
                "{} → {}",
                actor_name(&item.sender),
                actor_name(&item.recipient)
            )),
        &t.text.row,
    );
    let tag = ui::direction_tag(sent).flex_shrink_0();
    // In its own column the route gets a line of its own under the controls.
    let top = div().flex().items_center().gap(px(t.space.s10)).child(tag);
    let header = if view.split() {
        header
            .child(top.child(div().flex_1()).child(navigation))
            .child(route)
    } else {
        header.child(top.child(route.flex_1()).child(navigation))
    };
    header.child(ui::text(
        div()
            .text_color(c.muted)
            .child(format!("{} {when}", if sent { "Sent" } else { "Received" })),
        &t.text.meta,
    ))
}

/// Message sections keep the label above their content, matching the original
/// and leaving the full reader width available for delivery evidence and links.
fn section(label: &'static str, note: &'static str, body: impl IntoElement) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_col()
        .gap(px(t.space.s14))
        .py(px(t.space.s14))
        .border_t(px(t.size.hairline))
        .border_color(c.line)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(ui::reader_label(label))
                .child(ui::text(
                    div().text_color(c.muted).child(note),
                    &t.text.meta,
                )),
        )
        .child(body)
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
        _ => return None,
    })
}
