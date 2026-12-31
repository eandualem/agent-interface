//! Rendering, resize handle, thread, composer, and overlay drawing for a conversation.

use crate::desktop::components::Scrolling as _;
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use agent_interface_roster::conversations::{self as stored, Author, Body, Kind};
use gpui::{
    AnyElement, App, ClickEvent, Context, Pixels, SharedString, Window, div, prelude::*, px,
};

use super::super::{
    clock::{Local, epoch},
    markdown, selection,
};
use super::{
    BodyKey, Conversation, Delivery, Message, Redelivery, Via, images, should_defer_mark_read,
    stored_spinner_id,
    thread::{Down, Key, Row, scroll_row_to},
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    held,
    notes::NoteDrag,
    settings,
};

/// The Chat pill, also of a conversation that is still to be made. `label` says what a
/// press does.
pub(in crate::desktop::views) fn toggle_pill(
    label: impl Into<SharedString>,
    open: bool,
    unread: u64,
    state: ui::AgentState,
    press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let button = div()
        .id("conversation-open")
        .debug_selector(|| "conversation-open".into())
        .role(gpui::accesskit::Role::Button)
        .aria_label(label)
        .aria_expanded(open)
        // Not focusable: a press would take the reader's keys, and a key
        // opens it too.
        .on_click(press);
    ui::conversation_toggle(button, open, unread, state).into_any_element()
}

impl Conversation {
    /// What a sent message points at. Cells in a workbook, places in code and moments of
    /// a video show on click.
    fn reference(
        id: String,
        label: Option<String>,
        anchor: Option<&stored::Anchor>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let label = label?;
        let can_show = |anchor: &&stored::Anchor| {
            anchor.sheet.is_some() || anchor.code.is_some() || anchor.video.is_some()
        };
        let Some(anchor) = anchor.filter(can_show) else {
            return Some(ui::message_reference(label));
        };
        let anchor = anchor.clone();
        Some(
            div().child(
                div()
                    .id(SharedString::from(id))
                    .debug_selector(|| "conversation-reference".into())
                    .group(ui::MESSAGE_REFERENCE_GROUP)
                    .cursor_pointer()
                    .role(gpui::accesskit::Role::Button)
                    .aria_label(format!("Show {label}"))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(super::ConversationEvent::Show(anchor.clone()))
                    }))
                    .child(ui::message_reference(label)),
            ),
        )
    }

    /// The open panel's left edge, which drags to resize it, and a canvas
    /// that records where the panel is and follows the drag. The width is
    /// shared by every conversation and saved when the drag ends.
    pub(super) fn resize_handle(&self, cx: &mut Context<Self>) -> [AnyElement; 2] {
        let t = tokens();
        let bounds = Rc::clone(&self.bounds);
        let entity = cx.entity().downgrade();
        let handle = div()
            .id("conversation-resize")
            .debug_selector(|| "conversation-resize".into())
            .absolute()
            .top_0()
            .bottom_0()
            // Over the card's edge, inside the panel's inset.
            .left(px(t.space.s6 - t.space.s2))
            .w(px(t.space.s4))
            .cursor(gpui::CursorStyle::ResizeLeftRight)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|conversation, _: &gpui::MouseDownEvent, _, cx| {
                    conversation.resizing = conversation.bounds.get().map(|bounds| bounds.right());
                    cx.stop_propagation();
                }),
            );
        let tracker = gpui::canvas(
            move |area, _, _| bounds.set(Some(area)),
            move |_, (), window, _| {
                let moved = entity.clone();
                window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                    if phase != gpui::DispatchPhase::Capture {
                        return;
                    }
                    let _ = moved.update(cx, |conversation, cx| {
                        let Some(right) = conversation.resizing else {
                            return;
                        };
                        if !event.dragging() {
                            conversation.finish_resize();
                            return;
                        }
                        let widest = window.viewport_size().width * 0.75;
                        let width = (right - event.position.x + px(tokens().space.s6)).min(widest);
                        settings::set_conversation_width(f32::from(width).round().max(0.0) as u32);
                        cx.stop_propagation();
                        window.refresh();
                    });
                });
                let released = entity.clone();
                window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture
                        && event.button == gpui::MouseButton::Left
                    {
                        let _ = released.update(cx, |conversation, _| {
                            if conversation.resizing.is_some() {
                                conversation.finish_resize();
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        [handle.into_any_element(), tracker.into_any_element()]
    }

    /// Keep the dragged width for later sessions.
    pub(super) fn finish_resize(&mut self) {
        self.resizing = None;
        settings::save_in_background(settings::Settings::current(), |result| {
            if let Err(error) = result {
                tracing::warn!(%error, "Conversation width not saved");
            }
        });
    }

    /// The responsible agent's live status while it is registered and either
    /// working or waiting for the person.
    pub(super) fn status(&self) -> Option<Rc<crate::desktop::agent_status::Status>> {
        let registered = if self.needs_recipient() {
            self.recipient.is_some()
        } else if let Some(page) = self
            .stored
            .as_ref()
            .and_then(|stored| stored.page.as_ref())
            .filter(|page| !page.responsible.name.is_empty())
        {
            page.responsible.status == "active"
        } else {
            self.record.as_ref().is_none_or(|(item, _)| item.registered)
        };
        Some(self.agents.get(&self.agent()))
            .filter(|status| registered && (status.state.working() || status.state.needs_you()))
    }

    /// Whether there is nobody to name yet as the one who is asked.
    pub(super) fn unchosen(&self) -> bool {
        (self.needs_recipient() && self.recipient.is_none()) || self.has_nobody()
    }

    /// The Chat pill that opens and closes the conversation, which its
    /// reader places at the end of its toolbar or header: floating over the
    /// reader would cover the reader's own controls, or a document's system
    /// view. Closed, it counts new replies or shows the agent's state.
    pub fn toggle_button(&self, cx: &mut Context<Self>) -> AnyElement {
        self.pill(cx.listener(|conversation, _, window, cx| conversation.toggle(window, cx)))
    }

    /// The same for a reader with something of its own to do as it opens.
    pub fn pill(&self, press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> AnyElement {
        let agent = self.agent();
        let unread = self
            .stored
            .as_ref()
            .and_then(|stored| stored.page.as_ref())
            .map_or(0, |page| page.unread);
        let state = self
            .status()
            .map_or(ui::AgentState::Unknown, |status| status.state);
        let said = if unread > 0 {
            format!(", {unread} new")
        } else if state.needs_you() {
            ", needs you".to_owned()
        } else if state.working() {
            ", working".to_owned()
        } else {
            String::new()
        };
        let label = match (self.open, self.unchosen()) {
            (true, _) => "Minimize the conversation".to_owned(),
            (false, true) => format!("Open the conversation{said}"),
            (false, false) => format!("Open the conversation with {agent}{said}"),
        };
        toggle_pill(label, self.open, unread, state, press)
    }

    /// The agents the person can ask, one chosen: with nobody responsible, or about code
    /// once the person wants to ask another one.
    pub(super) fn chooser(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<crate::desktop::components::Scrolls> {
        if self.has_nobody() || !(self.needs_recipient() || self.is_choosing()) {
            return None;
        }
        let t = tokens();
        // Bounded so a large team never pushes the field out of the card.
        let mut row = div()
            .id("conversation-chooser")
            .role(gpui::accesskit::Role::RadioGroup)
            .aria_label("Who to ask")
            .max_h(px(t.size.chooser_height))
            // The thumb stands beside a name as wide as the row, not on its end.
            .pr(px(t.size.scroll_thumb + t.space.s4))
            .track_focus(&self.chooser_focus)
            .on_key_down(
                cx.listener(|conversation, event: &gpui::KeyDownEvent, window, cx| {
                    let key = &event.keystroke;
                    if key.key == "escape" && !key.modifiers.modified() {
                        // The choice that has them goes with the row.
                        conversation.take_keys(window, cx);
                        conversation.escape(window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .scrolls_y()
            .flex()
            .flex_wrap()
            .gap(px(t.space.s6));
        for name in self.askable() {
            let chosen = self.is_marked(&name);
            let label = self
                .interaction_roles
                .get(&name)
                .map_or(name.clone(), |(_, role)| format!("{name} · {role}"));
            row = row.child(
                ui::composer_choice(
                    SharedString::from(format!("conversation-ask-{name}")),
                    SharedString::from(label.clone()),
                    chosen,
                )
                .debug_selector(|| format!("conversation-ask-{name}"))
                .role(gpui::accesskit::Role::RadioButton)
                .aria_selected(chosen)
                .aria_label(label)
                .focusable()
                .focus_visible(|el| {
                    el.border(px(t.size.focus_ring))
                        .border_color(colors().focus)
                })
                .on_click(cx.listener(move |conversation, _, window, cx| {
                    conversation.choose(&name, cx);
                    if conversation.code.is_some() {
                        conversation.stop_choosing(cx);
                        conversation.take_keys(window, cx);
                    }
                })),
            );
        }
        Some(row)
    }

    /// The agent the header names: the conversation's responsible agent once
    /// Core answers, else the record's author; about code the one the person chose,
    /// also where another is responsible.
    pub(super) fn agent(&self) -> String {
        if let Some(chosen) = self.chosen_for_code() {
            return chosen;
        }
        if self.needs_recipient() {
            return self
                .recipient
                .clone()
                .unwrap_or_else(|| "Choose who to ask".to_owned());
        }
        self.stored
            .as_ref()
            .and_then(|stored| stored.page.as_ref())
            .map(|page| page.responsible.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.agent.clone())
    }

    /// The time and Copy under a message; under the person's own (`mine`),
    /// a check too once Core says it was delivered. Out of sight until the
    /// pointer is over the message unless `shown`.
    pub(super) fn actions(
        &self,
        group: &SharedString,
        time: String,
        text: &str,
        mine: Option<bool>,
        shown: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let t = tokens();
        let done = self.copied.as_ref() == Some(group);
        // Out of sight until the pointer is over the message, or until Copy
        // has keyboard focus, which shows the button with its ring.
        let hidden = !(shown || done);
        let (pressed, activated) = (
            (text.to_owned(), group.clone()),
            (text.to_owned(), group.clone()),
        );
        let copy = ui::message_action(
            SharedString::from(format!("{group}-copy")),
            if done { "check" } else { "copy" },
        )
        .role(gpui::accesskit::Role::Button)
        .aria_label(if done { "Copied" } else { "Copy" })
        .focusable()
        .when(hidden, |el| {
            el.opacity(0.0)
                .group_hover(group.clone(), |style| style.opacity(1.0))
        })
        .focus_visible(|el| {
            el.opacity(1.0)
                .border(px(tokens().size.focus_ring))
                .border_color(colors().focus)
        })
        // On the press: the thread takes focus on a press and draws again,
        // which must not lose the click.
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |conversation, _, _, cx| {
                cx.stop_propagation();
                conversation.copy(&pressed.0, pressed.1.clone(), cx);
            }),
        )
        // From the keyboard or an assistive technology.
        .on_click(cx.listener(move |conversation, _, _, cx| {
            conversation.copy(&activated.0, activated.1.clone(), cx);
        }));
        let stamp = div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .child(
                div()
                    .font_family(t.font.mono.clone())
                    .whitespace_nowrap()
                    .child(time),
            )
            .when(mine == Some(true), |stamp| {
                stamp.child(
                    div()
                        .id(SharedString::from(format!("{group}-delivered")))
                        .role(gpui::accesskit::Role::Image)
                        .aria_label("Delivered")
                        .child(ui::icon("check", t.size.icon - 2.0, colors().muted)),
                )
            })
            .when(hidden, |el| {
                el.opacity(0.0)
                    .group_hover(group.clone(), |style| style.opacity(1.0))
            });
        // The button's icon lines up with the edge of the message above it.
        let inset = px((t.size.icon - 2.0 - t.size.message_action) / 2.0);
        let meta = ui::message_meta();
        if mine.is_some() {
            meta.child(stamp).child(copy.mr(inset))
        } else {
            meta.child(copy.ml(inset)).child(stamp)
        }
    }

    /// Copy a message's text and show a check on its button for a moment.
    pub(super) fn copy(&mut self, text: &str, key: SharedString, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
        self.copied = Some(key.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |conversation, cx| {
                if conversation.copied.as_ref() == Some(&key) {
                    conversation.copied = None;
                    conversation.redraw(cx);
                }
            });
        })
        .detach();
    }

    /// The person's message in its bubble. A long one shows its start, with
    /// a link that shows the rest and one that folds it again. Only the text
    /// shown is drawn, so selection never reaches what is folded away.
    pub(super) fn own_body(
        &self,
        key: BodyKey,
        row_key: Key,
        row_top: Rc<Cell<Option<Pixels>>>,
        group: &SharedString,
        text: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let Some(folded_blocks) = self.folded_blocks(key, text) else {
            return self.body(key, text, true, cx);
        };
        let open = self.expanded.contains(group);
        let expand_key = group.clone();
        let selector = format!("{group}-expand");
        let blocks = if open {
            self.blocks(key, text)
        } else {
            folded_blocks
        };
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .min_w_0()
            .child(self.render_blocks(&blocks, true, cx))
            .child(ui::text(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .flex_shrink_0()
                    .self_start()
                    .mt(px(t.space.s2))
                    .cursor_pointer()
                    .text_color(c.muted)
                    .hover(|el| el.text_color(colors().text))
                    .role(gpui::accesskit::Role::Button)
                    .focusable()
                    .focus_visible(|el| el.underline().text_color(colors().text))
                    .child(if open { "Show less" } else { "Show more" })
                    .on_click(cx.listener(move |conversation, _, _, cx| {
                        let folding = conversation.expanded.contains(&expand_key);
                        if let Some(top) = row_top.get() {
                            let down = top - conversation.thread.list.viewport_bounds().top();
                            let down = if folding { down.max(px(0.0)) } else { down };
                            conversation.thread.put(row_key.clone(), Down::By(down));
                        }
                        if folding {
                            conversation.expanded.remove(&expand_key);
                        } else {
                            conversation.expanded.insert(expand_key.clone());
                        }
                        cx.notify();
                    })),
                &t.text.body,
            ))
    }

    /// Whether a message sent from here is drawn after Core's entries.
    fn has_local(&self) -> bool {
        self.messages.iter().any(Message::is_shown)
    }

    /// Whether the thread has anything to show.
    pub(super) fn has_thread(&self) -> bool {
        self.stored
            .as_ref()
            .filter(|stored| stored.live())
            .is_some_and(|stored| {
                stored.earlier_cursor.is_some()
                    || !stored.earlier.is_empty()
                    || stored
                        .page
                        .as_ref()
                        .is_some_and(|page| !page.entries.is_empty())
            })
            || self.has_local()
    }

    /// The thread's rows: Core's entries in order, with the New line where
    /// the unread begin and day dividers, then what was sent from here, then
    /// the agent at work, or waiting for the person.
    fn rows(&self, cx: &mut Context<Self>) -> Vec<Row> {
        let now = Local::now();
        let mut day: Option<Local> = None;
        // Named here, not as a row is drawn: the clock that redraws the chat
        // when a day's name changes has been set by then.
        let mut date = |rows: &mut Vec<Row>, time: Option<Local>| {
            if let Some(local) = time
                && day.is_none_or(|day| !day.same_day(&local))
            {
                rows.push(Row {
                    label: local.day_name(&now).into(),
                    ..Row::new(Key::Day(local.day()))
                });
                day = Some(local);
            }
        };
        let mut out = Vec::new();
        if let Some(stored) = self.stored.as_ref().filter(|stored| stored.live()) {
            let entries: Vec<&stored::Entry> = stored.entries().collect();
            let unseen = |entry: &stored::Entry| {
                stored.divider.is_some_and(|divider| entry.id > divider)
                    && !matches!(entry.author, Author::Owner)
            };
            let first_new = entries.iter().position(|entry| unseen(entry));
            let reply = |entry: &stored::Entry| {
                !matches!(entry.author, Author::Owner) && matches!(entry.body, Body::Message { .. })
            };
            // The latest reply keeps its time and actions in view, and so does
            // the person's own message when the thread ends with it.
            let latest = entries.iter().rposition(|entry| reply(entry));
            let last_own = entries.len().checked_sub(1).filter(|&at| {
                !self.has_local()
                    && matches!(entries[at].author, Author::Owner)
                    && matches!(entries[at].body, Body::Message { .. })
            });
            // What each revision changed is drawn under the reply that made
            // it; its Published line then names only the revision.
            let changes: HashMap<&str, (usize, usize)> = entries
                .iter()
                .enumerate()
                .filter_map(|(at, entry)| match &entry.body {
                    Body::Revision { revision } if !revision.changed.is_empty() => {
                        Some((revision.revision_id.as_str(), (at, revision.changed.len())))
                    }
                    _ => None,
                })
                .collect();
            let made = |entry: &stored::Entry| match &entry.body {
                Body::Message {
                    resulting_revision_id: Some(revision),
                    ..
                } if !matches!(entry.author, Author::Owner) => {
                    changes.get_key_value(revision.as_str())
                }
                _ => None,
            };
            let told: HashSet<&str> = entries
                .iter()
                .filter_map(|entry| made(entry).map(|(&revision, _)| revision))
                .collect();
            let agent = self.agent();
            if stored.earlier_cursor.is_some() {
                out.push(Row::new(Key::Earlier));
            }
            let mut seen_agent_reply = false;
            let mut seen_ids: HashMap<u64, usize> = HashMap::new();
            for (at, entry) in entries.iter().enumerate() {
                let time = epoch(&entry.created_at).and_then(Local::at);
                date(&mut out, time);
                if first_new == Some(at) {
                    out.push(Row::new(Key::New));
                }
                let occurrence = seen_ids.entry(entry.id).or_insert(0);
                let key = Key::Stored(entry.id, *occurrence);
                *occurrence += 1;
                let row = Row {
                    at,
                    time,
                    ..Row::new(key)
                };
                let labelled = entry.anchor.as_ref().is_some_and(|a| a.label.is_some());
                out.push(match (&entry.body, &entry.author) {
                    (
                        Body::Message {
                            text,
                            delivery,
                            attachments,
                            ..
                        },
                        Author::Owner,
                    ) => {
                        let redelivery = stored.redelivery.get(&entry.id);
                        let why = redelivery.and_then(|redelivery| match redelivery {
                            Redelivery::Unconfirmed { refusal, .. } => refusal.as_deref(),
                            Redelivery::Note(why) => Some(why.as_str()),
                            _ => None,
                        });
                        Row {
                            latest: last_own == Some(at),
                            words: self.words(BodyKey::Stored(entry.id), text, true, cx),
                            look: look(&(
                                (*delivery == Some(stored::Delivery::Failed))
                                    .then(|| self.is_held_back()),
                                redelivery.map(std::mem::discriminant),
                                why,
                                attachments.len(),
                                labelled,
                            )),
                            ..row
                        }
                    }
                    (Body::Message { text, .. }, author) => {
                        let made = made(entry).map(|(_, &made)| made);
                        let named = matches!(author, Author::Agent { name, .. } if *name == agent);
                        Row {
                            latest: latest == Some(at),
                            revision: made.map(|(at, _)| at),
                            words: self.words(BodyKey::Stored(entry.id), text, false, cx),
                            look: look(&(made.map(|(_, places)| places), named, labelled)),
                            ..row
                        }
                    }
                    (Body::Revision { revision }, _) => Row {
                        told: told.contains(revision.revision_id.as_str()),
                        ..row
                    },
                });
                if stored.kind == Kind::Interaction
                    && !seen_agent_reply
                    && matches!(&entry.author, Author::Agent { .. })
                    && matches!(&entry.body, Body::Message { .. })
                {
                    seen_agent_reply = true;
                    out.push(Row::new(Key::AfterNote));
                }
            }
        }
        let last = self.messages.iter().rposition(Message::is_shown);
        let (retryable, editable) = (self.retryable(cx), self.takes_edit(cx));
        for (index, message) in self.messages.iter().enumerate() {
            if !message.is_shown() {
                continue;
            }
            let time = Local::at(message.at);
            date(&mut out, time);
            let why = match &message.delivery {
                Delivery::NotSent(why) | Delivery::Unconfirmed(why) => Some(why.as_str()),
                _ => None,
            };
            out.push(Row {
                time,
                latest: last == Some(index),
                words: self.words(BodyKey::Local(index), &message.text, true, cx),
                look: look(&(
                    std::mem::discriminant(&message.delivery),
                    why,
                    message.images.len(),
                    message.anchor.is_some(),
                    // What a message not delivered offers, which may wrap.
                    why.map(|_| {
                        (
                            retryable,
                            editable,
                            self.not_sent_origin_mismatch(message),
                            self.replay_block(message),
                        )
                    }),
                )),
                ..Row::new(Key::Local(index))
            });
        }
        if self.status().is_some() {
            out.push(Row::new(Key::Live));
        }
        let mut selection = self.selection.borrow_mut();
        for row in &mut out {
            row.part = selection.reserve(&row.words);
        }
        out
    }

    /// Draw a row of the thread, in the thread's own margins.
    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        let Some(row) = self.thread.rows.get(index) else {
            return div().into_any_element();
        };
        self.selection.borrow_mut().resume(row.part);
        let (top, drawn) = match row.key {
            Key::Earlier => (None, Some(Self::earlier_button(cx))),
            Key::Day(_) => (None, Some(ui::chat_day(row.label.clone()))),
            Key::New => (None, Some(ui::thread_divider("New", true))),
            Key::Stored(id, occurrence) => {
                let top = Rc::new(Cell::new(None));
                let drawn = self.stored_row(row, id, occurrence, Rc::clone(&top), cx);
                (Some(top), drawn)
            }
            Key::AfterNote => (None, Some(ui::interaction_after_note())),
            Key::Local(message) => {
                let top = Rc::new(Cell::new(None));
                let drawn = self.local_row(row, message, Rc::clone(&top), cx);
                (Some(top), drawn)
            }
            Key::Live => (
                None,
                self.status().map(|status| {
                    ui::thread_live(
                        ui::agent_symbol(status.state),
                        &self.agent(),
                        ui::agent_status_text(&status),
                    )
                }),
            ),
        };
        div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .pl(px(t.space.s20))
            .pr(px(t.space.s10))
            .when(index == 0, |el| el.pt(px(t.space.s4)))
            .when(index + 1 == self.thread.rows.len(), |el| {
                el.pb(px(t.space.s10))
            })
            .children(top.map(|top| {
                gpui::canvas(
                    move |bounds, _, _| top.set(Some(bounds.top())),
                    |_, (), _, _| (),
                )
                .absolute()
                .inset_0()
            }))
            .children(drawn)
            .into_any_element()
    }

    fn earlier_button(cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        div()
            .flex()
            .flex_shrink_0()
            .justify_center()
            .py(px(t.space.s4))
            .child(
                ui::text(
                    div()
                        .id("conversation-earlier")
                        .flex()
                        .items_center()
                        .h(px(t.size.conversation_chip))
                        .px(px(t.space.s12))
                        .rounded_full()
                        .border(px(t.size.hairline))
                        .border_color(c.line_strong)
                        .text_color(c.text_2)
                        .cursor_pointer()
                        .hover(|el| el.bg(colors().selected)),
                    &t.text.meta,
                )
                .child("Earlier messages")
                .on_click(cx.listener(|conversation, _, _, cx| conversation.load_earlier(cx))),
            )
    }

    /// An entry of Core's: a message, or a revision that was published.
    fn stored_row(
        &self,
        row: &Row,
        id: u64,
        occurrence: usize,
        row_top: Rc<Cell<Option<Pixels>>>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let stored = self.stored.as_ref()?;
        let entry = stored.entry_at(row.at)?;
        let time = row.time.map(|local| local.time()).unwrap_or_default();
        let label = entry
            .anchor
            .as_ref()
            .and_then(|anchor| anchor.label.clone());
        let group = BodyKey::Stored(id).group();
        Some(match &entry.body {
            Body::Message {
                text,
                delivery,
                attachments,
                changed_files,
                ..
            } => {
                if matches!(entry.author, Author::Owner) {
                    let failed = *delivery == Some(stored::Delivery::Failed);
                    let redelivery = stored.redelivery.get(&id);
                    let meta = if failed
                        && matches!(redelivery, Some(Redelivery::Asking | Redelivery::Queued(_)))
                    {
                        ui::message_meta()
                            .child(ui::sending_spinner(stored_spinner_id(id, occurrence)))
                            .child("Sending…")
                    } else if failed {
                        ui::message_meta()
                            .text_color(c.attention_text)
                            .child(match redelivery {
                                Some(Redelivery::Unconfirmed {
                                    refusal: Some(why), ..
                                }) => format!("Retry not confirmed: {why}"),
                                Some(Redelivery::Unconfirmed { .. }) => {
                                    "Agent Interface Core did not confirm the retry.".to_owned()
                                }
                                Some(Redelivery::Note(why)) => format!("Not sent: {why}"),
                                _ => "Not sent".to_owned(),
                            })
                            .children((!self.is_held_back()).then(|| {
                                ui::link(
                                    div()
                                        .id(SharedString::from(format!(
                                            "conversation-redeliver-{id}"
                                        )))
                                        .underline()
                                        .child("Retry")
                                        .on_click(cx.listener(move |conversation, _, _, cx| {
                                            conversation.redeliver(id, cx)
                                        })),
                                )
                                .text_color(c.attention_text)
                            }))
                    } else {
                        self.actions(
                            &group,
                            time,
                            text,
                            Some(*delivery == Some(stored::Delivery::Delivered)),
                            row.latest,
                            cx,
                        )
                    };
                    let pictures = self.thumbnails(
                        &group,
                        attachments.iter().map(|attachment| {
                            (
                                self.shown_images.get(&attachment.attachment_id),
                                images::Original::Stored(attachment.attachment_id.clone()),
                            )
                        }),
                        false,
                        cx,
                    );
                    let body = self.own_body(
                        BodyKey::Stored(id),
                        Key::Stored(id, occurrence),
                        row_top,
                        &group,
                        text,
                        cx,
                    );
                    let body = div()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s6))
                        .min_w_0()
                        .children(pictures)
                        .child(body);
                    let reference = Self::reference(
                        format!("conversation-entry-{id}-show-{occurrence}"),
                        label,
                        entry.anchor.as_ref().filter(|_| self.shows_places),
                        cx,
                    );
                    ui::message_sent(group, reference, body, failed, meta)
                } else {
                    let agent = self.agent();
                    let made = row
                        .revision
                        .and_then(|at| match &stored.entry_at(at)?.body {
                            Body::Revision { revision } => {
                                Some((revision.revision_id.as_str(), &revision.changed))
                            }
                            _ => None,
                        });
                    let who = match &entry.author {
                        Author::Agent { name, .. } => name.as_str(),
                        _ => "Agent Interface Core",
                    };
                    let meta = self
                        .actions(&group, time, text, None, row.latest, cx)
                        .children(label.map(ui::anchor));
                    let chips = made.map(|(revision, changed)| {
                        ui::message_changes(changed.iter().enumerate().map(|(index, place)| {
                            if !self.shows_places {
                                return ui::changed_label(place.label.clone()).into_any_element();
                            }
                            let anchor = stored::Anchor {
                                revision_id: Some(revision.to_owned()),
                                sheet: Some(place.sheet.clone()),
                                label: Some(place.label.clone()),
                                ..stored::Anchor::default()
                            };
                            ui::changed_chip(
                                format!("conversation-entry-{id}-changed-{occurrence}-{index}"),
                                place.label.clone(),
                                &place.label,
                            )
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(super::ConversationEvent::Show(anchor.clone()))
                            }))
                            .into_any_element()
                        }))
                    });
                    let chips = chips.or_else(|| {
                        let id = format!("conversation-entry-{id}-file-{occurrence}");
                        self.changed_files(&id, changed_files, cx)
                    });
                    ui::message_reply(
                        group,
                        (who != agent).then_some(who),
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(self.body(BodyKey::Stored(id), text, false, cx))
                            .children(chips),
                        meta,
                    )
                }
            }
            Body::Revision { revision } => {
                let changed: Vec<&str> = revision
                    .changed
                    .iter()
                    .map(|cell| cell.label.as_str())
                    .collect();
                // A document names its revisions by ID everywhere else
                // (toolbar, composer, anchors); Core's label is an ordinal.
                let mut subject = if stored.kind == Kind::Document {
                    format!("rev #{}", revision.revision_id)
                } else {
                    revision.label.clone()
                };
                if !changed.is_empty() && !row.told {
                    subject.push_str(&format!(" · {}", changed.join(", ")));
                }
                let event = ui::thread_event(
                    ui::icon("history", t.size.icon - 2.0, c.muted),
                    "Published",
                    subject,
                    time,
                );
                if stored.kind != Kind::Video || !self.shows_places {
                    return Some(ui::thread_pill(event));
                }
                let version = stored::Anchor {
                    revision_id: Some(revision.revision_id.clone()),
                    label: Some(revision.label.clone()),
                    ..stored::Anchor::default()
                };
                ui::thread_pill(
                    event
                        .id(SharedString::from(format!(
                            "conversation-entry-{id}-version-{occurrence}"
                        )))
                        .debug_selector(|| "conversation-version".into())
                        .cursor_pointer()
                        .hover(|el| el.bg(ui::wash(false)))
                        .role(gpui::accesskit::Role::Button)
                        .aria_label(format!("Show {}", revision.label))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(super::ConversationEvent::Show(version.clone()))
                        })),
                )
            }
        })
    }

    /// A message's text as Markdown, selectable like a reader's: the person's
    /// in a bubble, an agent's as plain text with more air between lines.
    pub(super) fn body(
        &self,
        key: BodyKey,
        text: &str,
        own: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let blocks = self.blocks(key, text);
        self.render_blocks(&blocks, own, cx)
    }

    pub(super) fn render_blocks(
        &self,
        blocks: &[markdown::Block],
        own: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let look = markdown::Look {
            style: &t.text.doc_body,
            color: c.text,
            line_height: if own { 1.5 } else { 1.62 },
            gap: t.space.s8,
            compact: true,
            quiet_head: false,
        };
        markdown::render_in(blocks, &look, self, cx).min_w_0()
    }

    /// The failed read to say under the thread, and whether it was of an
    /// earlier page, which is then the one to try again. A record Core has
    /// no conversation for just keeps its one-way messages.
    pub(super) fn failed_read(&self) -> Option<(stored::Error, bool)> {
        self.shown_read_error()
            .filter(|error| *error != stored::Error::UnknownArtifact)
            .or_else(|| self.older_refresh_error())
            .map(|error| (error, false))
            .or_else(|| self.earlier_error.map(|error| (error, true)))
            .filter(|_| self.has_thread())
    }

    /// Whether the message box is free to take back a message to edit.
    fn takes_edit(&self, cx: &App) -> bool {
        !self.blocked
            && self.draft(cx).is_empty()
            && self.draft_images.is_empty()
            && self.loading_images == 0
    }

    /// A message sent from here.
    fn local_row(
        &self,
        row: &Row,
        index: usize,
        row_top: Rc<Cell<Option<Pixels>>>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let message = self.messages.get(index)?;
        let retryable = self.retryable(cx);
        let time = row.time.map(|local| local.time()).unwrap_or_default();
        let group = BodyKey::Local(index).group();
        let action = |id: &str, label: &'static str| {
            ui::link(
                div()
                    .id(SharedString::from(format!("conversation-{id}-{index}")))
                    .underline()
                    .child(label),
            )
        };
        let meta = match &message.delivery {
            Delivery::Moved | Delivery::Stored => return None,
            Delivery::Sending => ui::message_meta()
                .child(ui::sending_spinner(SharedString::from(format!(
                    "sending-local-{}",
                    message.request_id
                ))))
                .child("Sending…"),
            Delivery::Sent => {
                self.actions(&group, time, &message.text, Some(false), row.latest, cx)
            }
            Delivery::NotSent(reason) => {
                let origin_mismatch = self.not_sent_origin_mismatch(message);
                let note = if origin_mismatch {
                    format!(
                        "Not sent: {reason} Written on a different installation or profile lifecycle — use Edit to send here, or Discard."
                    )
                } else {
                    format!("Not sent: {reason}")
                };
                ui::message_meta()
                    .text_color(c.attention_text)
                    .child(SharedString::from(note))
                    .when(
                        message.via != Some(Via::Owner)
                            && retryable
                            && !origin_mismatch
                            && message.dropped_images.is_empty(),
                        |meta| {
                            meta.child(
                                action("retry", "Retry")
                                    .text_color(c.attention_text)
                                    .on_click(cx.listener(move |conversation, _, _, cx| {
                                        conversation.retry(index, cx)
                                    })),
                            )
                        },
                    )
                    .when(self.takes_edit(cx), |meta| {
                        meta.child(
                            action("edit", "Edit")
                                .text_color(c.attention_text)
                                .on_click(cx.listener(move |conversation, _, window, cx| {
                                    conversation.edit(index, window, cx)
                                })),
                        )
                    })
                    .child(
                        action("discard-not-sent", "Discard")
                            .text_color(c.attention_text)
                            .on_click(cx.listener(move |conversation, _, _, cx| {
                                conversation.discard_not_sent(index, cx)
                            })),
                    )
            }
            Delivery::Unconfirmed(reason) => {
                let blocked = self.replay_block(message);
                let note = match &blocked {
                    Some(why) => why.clone(),
                    None => format!("May have been sent: {reason}"),
                };
                ui::message_meta()
                    .child(SharedString::from(note))
                    .when(blocked.is_none() && retryable, |meta| {
                        meta.child(action("retry", "Retry the same request").on_click(
                            cx.listener(move |conversation, _, _, cx| {
                                conversation.retry(index, cx)
                            }),
                        ))
                    })
                    .when(self.takes_edit(cx), |meta| {
                        meta.child(
                            action("edit-uncertain", "Edit as new").on_click(cx.listener(
                                move |conversation, _, window, cx| {
                                    conversation.edit_uncertain(index, window, cx)
                                },
                            )),
                        )
                    })
                    .child(action("discard-uncertain", "Discard").on_click(cx.listener(
                        move |conversation, _, _, cx| conversation.discard_uncertain(index, cx),
                    )))
            }
        };
        let shown: Vec<(images::Shown, images::Original)> = message
            .images
            .iter()
            .map(|picked| {
                (
                    images::Shown::Ready(picked.thumbnail.clone()),
                    images::Original::Bytes(picked.bytes.clone()),
                )
            })
            .collect();
        let pictures = self.thumbnails(
            &group,
            shown
                .iter()
                .map(|(shown, original)| (Some(shown), original.clone())),
            false,
            cx,
        );
        let body = self.own_body(
            BodyKey::Local(index),
            Key::Local(index),
            row_top,
            &group,
            &message.text,
            cx,
        );
        let body = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .min_w_0()
            .children(pictures)
            .child(body);
        let reference = Self::reference(
            format!("conversation-local-{index}-show"),
            message.anchor.clone(),
            message.stored_anchor.as_ref().filter(|_| self.shows_places),
            cx,
        );
        Some(ui::message_sent(
            group,
            reference,
            body,
            matches!(message.delivery, Delivery::NotSent(_)),
            meta,
        ))
    }

    pub(super) fn thread(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        if !self.has_thread() {
            // Before the first message the thread is empty, or says why Core
            // could not be read.
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .px(px(t.space.s28))
                .children(self.shown_read_error().filter(|_| self.fills).map(|error| {
                    ui::text(
                        div()
                            .max_w(px(t.size.empty_width))
                            .text_center()
                            .line_height(gpui::relative(1.55))
                            .text_color(c.muted),
                        &t.text.body,
                    )
                    .child(selection::text(self, error.message(), cx))
                }))
                .into_any_element();
        }
        // Read from the frame before, as its place at the foot is.
        let away = self.thread.below() > px(t.size.latest_away);
        let rows = self.rows(cx);
        // The first thread drawn with a New line opens with no more than
        // `thread_new_at` of its height above it, so the unread start in
        // sight with what they answer above them.
        if self.reveal_new && rows.iter().any(|row| row.key == Key::New) {
            self.reveal_new = false;
            self.thread.put(Key::New, Down::Share(t.size.thread_new_at));
        }
        self.thread.set(rows);
        let last = self.stored.as_ref().and_then(|stored| {
            let painted_last = stored.last()?;
            let due = should_defer_mark_read(
                self.open,
                self.shown(),
                self.painted,
                painted_last,
                Some(painted_last),
                stored.page.as_ref().and_then(|page| page.read_through),
                stored.marking,
                stored.mark_at,
                std::time::Instant::now(),
            );
            due.then_some(painted_last)
        });
        let entity = cx.entity().downgrade();
        let drawing = entity.clone();
        let draw = move |row: usize, cx: &mut App| {
            drawing
                .update(cx, |conversation, cx| conversation.row(row, cx))
                .unwrap_or_else(|_| div().into_any_element())
        };
        let (placing, placed, place_draw) =
            (entity.clone(), self.thread.list.clone(), draw.clone());
        let thread = div()
            .id("conversation-thread")
            .debug_selector(|| "conversation-thread".into())
            .relative()
            .w_full()
            .flex_1()
            .min_h_0()
            // Before the list, which then lays its rows out in their place.
            .child(
                gpui::canvas(
                    move |bounds, window, cx| {
                        let place = placing.update(cx, |conversation, _| {
                            conversation.thread.take_place(bounds.size.height)
                        });
                        if let Ok(Some(place)) = place {
                            scroll_row_to(&placed, place, bounds, window, cx, place_draw);
                        }
                    },
                    |_, (), _, _| (),
                )
                .absolute()
                .inset_0(),
            )
            .child(
                gpui::list(self.thread.list.clone(), move |row, _, cx| draw(row, cx)).size_full(),
            )
            .child(ui::list_thumb(self.thread.list.clone()));
        div()
            .relative()
            .w_full()
            .flex_grow(1.)
            // A message box grown past the room keeps some of the thread,
            // giving way only once the box is down to one line.
            .flex_basis(px(t.size.thread_least))
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(thread)
            .when(away, |el| {
                el.child(ui::thread_latest(
                    div()
                        .id("conversation-latest")
                        .role(gpui::accesskit::Role::Button)
                        .aria_label("The latest")
                        .on_click(cx.listener(|conversation, _, _, cx| {
                            conversation.thread.list.scroll_to_end();
                            cx.notify();
                        })),
                ))
            })
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, (), window, cx| {
                        // Paint runs after layout has applied scrolling. The
                        // captured ID belongs to this frame, not a future poll.
                        let Ok((at_foot, anew)) = entity.update(cx, |conversation, _| {
                            let at_foot = conversation.thread.at_foot();
                            (at_foot, conversation.thread.guess_anew())
                        }) else {
                            return;
                        };
                        if anew {
                            window.request_animation_frame();
                        }
                        if let Some(last) = last.filter(|_| at_foot) {
                            let entity = entity.clone();
                            cx.defer(move |cx| {
                                let _ = entity.update(cx, |conversation, cx| {
                                    conversation.mark_read(last, cx);
                                });
                            });
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .into_any_element()
    }
}

/// What sets a row's height besides its text, in one number.
fn look(parts: &impl std::hash::Hash) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    parts.hash(&mut hasher);
    std::hash::Hasher::finish(&hasher)
}

impl Render for Conversation {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Drawn after the view holding it, so it keeps its own day labels.
        super::super::Clock::begin();
        let drawn = self.panel(window, cx).into_any_element();
        self.clock.end(self.visible.clone(), cx);
        drawn
    }
}

impl Conversation {
    /// Where images and notes dropped on the conversation land.
    fn takes_drops(el: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        el.on_drop(cx.listener(Self::drop_images))
            .on_drag_move(cx.listener(
                |conversation, event: &gpui::DragMoveEvent<NoteDrag>, _, cx| {
                    let at = event.event.position;
                    let over = !conversation.blocked && event.bounds.contains(&at);
                    event
                        .drag(cx)
                        .clone()
                        .over_input(cx.entity_id(), over, at, cx);
                },
            ))
            .on_drop(cx.listener(Self::drop_note))
    }

    /// Around what the chat says outside its message box: a press there
    /// takes focus from the message box, so the copy and select-all keys act
    /// on the text selected in it. Escape does here what it does in that box.
    fn reading(&self, el: gpui::Div, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        el.id("conversation-reading")
            .track_focus(&self.thread_focus)
            .capture_any_mouse_down(cx.listener(|conversation, _, window, cx| {
                window.focus(&conversation.thread_focus, cx);
            }))
            .on_key_down(
                cx.listener(|conversation, event: &gpui::KeyDownEvent, window, cx| {
                    let key = &event.keystroke;
                    let is_escape = key.key == "escape" && !key.modifiers.modified();
                    if is_escape && !held::is_held(event) {
                        conversation.escape(window, cx);
                    } else if !conversation.selection.borrow_mut().key(key, cx) {
                        return;
                    }
                    cx.stop_propagation();
                }),
            )
            .on_action(
                cx.listener(|conversation, _: &crate::desktop::Copy, _, cx| {
                    conversation.selection.borrow().copy(cx);
                }),
            )
            .on_action(
                cx.listener(|conversation, _: &crate::desktop::SelectAll, _, cx| {
                    conversation.selection.borrow_mut().select_all();
                    cx.notify();
                }),
            )
            .child(selection::events(cx))
    }

    /// Draw the shared thread and composer.
    pub fn panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if std::mem::take(&mut self.toggle_requested) {
            self.toggle(window, cx);
        }
        for image in self.retired.drain(..) {
            let _ = window.drop_image(image);
        }
        // Its reader places the button that opens it: see `toggle_button`.
        if !self.open {
            return div().into_any_element();
        }
        let t = tokens();
        let can_send = self.can_send(cx);
        self.presented_draft = (self.draft(cx).is_empty(), can_send);
        self.forget_images(window);
        let attachable = self.attachable();
        self.field
            .update(cx, |field, _| field.take_images(attachable));
        self.read_images(cx);
        let agent = self.agent();
        let chooser = self.chooser(cx);
        let reference = self.moment_chip(cx);
        let reference = reference.or_else(|| self.anchor.clone().map(ui::composer_reference));
        let save_offer = self.save_offer(cx);
        let mut notices = Vec::new();
        if self.has_unresolved_refused() {
            notices.push(
                "A previous message was not sent. Retry or discard it before sending a new one."
                    .to_owned(),
            );
        }
        if let Some(mismatch) = self.draft_revision_mismatch() {
            notices.push(mismatch);
        }
        if self.prior_may_have_arrived {
            notices.push(
                "Previous attempt may have been sent — sending this will use a new request ID."
                    .to_owned(),
            );
        }
        if let Some(dropped) = &self.dropped_images_notice {
            notices.push(dropped.clone());
        }
        let draft_notice = (!notices.is_empty()).then(|| notices.join(" "));
        let draft_images: Vec<(images::Shown, images::Original)> = self
            .draft_images
            .iter()
            .map(|picked| {
                (
                    images::Shown::Ready(picked.thumbnail.clone()),
                    images::Original::Bytes(picked.bytes.clone()),
                )
            })
            .collect();
        let pictures = self.thumbnails(
            "conversation-draft",
            draft_images
                .iter()
                .map(|(shown, original)| (Some(shown), original.clone())),
            true,
            cx,
        );
        let above_min = px(if pictures.is_some() || chooser.is_some() {
            t.size.icon_button
        } else {
            0.0
        });
        let above = (chooser.is_some() || reference.is_some() || pictures.is_some()).then(|| {
            div()
                .id("conversation-above")
                .debug_selector(|| "conversation-above".into())
                .min_h(above_min)
                .flex()
                .flex_col()
                .gap(px(t.space.s6))
                .children(chooser)
                .children(reference.map(|reference| div().flex().child(reference)))
                .children(save_offer)
                .children(pictures)
                .scrolls_y()
        });
        let placeholder = if self.has_nobody() {
            "Write a message".to_owned()
        } else if self.unchosen() {
            "Choose who to ask".to_owned()
        } else if self.has_thread() {
            format!("Reply to {agent}")
        } else {
            format!("Message {agent}")
        };
        // Beside a reader, an empty thread says a failed read at its foot,
        // where Try again is; one that fills its place says it in the middle.
        let failed = if self.has_thread() || self.fills {
            self.failed_read()
        } else {
            self.shown_read_error().map(|error| (error, false))
        };
        let note = if self.blocked {
            Some("Waiting to send".to_owned())
        } else if let Some(busy) = self.images_busy(cx) {
            Some(busy.to_owned())
        } else if let Some(note) = self.place_note() {
            Some(note)
        } else if let Some(note) = self.image_note.clone() {
            Some(note)
        } else {
            self.code_note().map(str::to_owned).or(draft_notice)
        };
        // What the chat says selects and copies as its messages do: drawn
        // again while a part that changed clears the selection.
        let (header, thread, alert, note) = loop {
            self.selection.borrow_mut().begin();
            let header = (!self.unchosen()).then(|| {
                if self.can_choose_another() {
                    self.agent_button(&agent, cx).into_any_element()
                } else {
                    selection::text(&*self, &agent, cx).into_any_element()
                }
            });
            let thread = self.thread(cx);
            let alert = failed.map(|(error, earlier)| {
                ui::thread_alert(
                    selection::text(&*self, error.unread(), cx),
                    div()
                        .id("conversation-reread")
                        .child("Try again")
                        .on_click(cx.listener(move |conversation, _, _, cx| {
                            if earlier {
                                conversation.load_earlier(cx);
                            } else {
                                conversation.retry_refresh(cx);
                            }
                        })),
                )
            });
            let note = note.as_deref().map(|note| {
                div()
                    // In the message box, a press on it still takes the keys.
                    .capture_any_mouse_down(cx.listener(|conversation, _, window, cx| {
                        window.focus(&conversation.thread_focus, cx);
                    }))
                    .child(selection::text(&*self, note, cx))
                    .into_any_element()
            });
            if !self.selection.borrow_mut().finish() {
                break (header, thread, alert, note);
            }
        };
        let focused = self.field.read(cx).focus.is_focused(window);
        // Once the message wraps, the field spans the box until it is
        // emptied: wider, it may fit one line again, and must not flip back.
        self.tall = !self.draft(cx).is_empty() && (self.tall || self.field.read(cx).wraps());
        let line = self.field.read(cx).line_height();
        let composer = ui::composer(
            above,
            above_min,
            div()
                .relative()
                .min_h(line)
                .flex()
                .flex_col()
                .text_size(t.text.doc_body.size())
                .child(self.field.clone())
                // The board's placeholder, until something is typed.
                .when(self.draft(cx).is_empty(), |el| {
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .text_color(colors().muted)
                            .child(placeholder),
                    )
                }),
            note,
            attachable.then(|| {
                ui::attach_button("conversation-attach")
                    .role(gpui::accesskit::Role::Button)
                    .aria_label("Add a picture")
                    .on_click(cx.listener(|conversation, _, _, cx| conversation.choose_images(cx)))
            }),
            ui::send_button("conversation-send", can_send)
                .debug_selector(|| "conversation-send".into())
                .role(gpui::accesskit::Role::Button)
                .aria_label("Send")
                .on_click(cx.listener(|conversation, _, _, cx| conversation.send(cx))),
            self.tall,
            focused,
            self.blocked,
            line,
        );
        let viewer = self.viewer(window, cx);
        // Natural basis is header + thread_least + alert; explicit min_h keeps
        // the header whole while letting thread yield after the composer hits
        // its minimum height.
        let said = div()
            .w_full()
            .flex_grow(1.)
            .min_h(px(t.size.conversation_header))
            .flex()
            .flex_col()
            .child(ui::conversation_header(
                header,
                ui::icon_button("conversation-close", "chevron-down")
                    .debug_selector(|| "conversation-close".into())
                    .role(gpui::accesskit::Role::Button)
                    .aria_label("Put the chat away")
                    .on_click(
                        cx.listener(|conversation, _, window, cx| conversation.close(window, cx)),
                    ),
            ))
            .child(thread)
            .children(alert);
        let card = ui::conversation_card()
            // Held on, Escape has put the agents to choose from away, and does no more.
            .when(self.code.is_some(), |card| {
                card.capture_key_down(|event: &gpui::KeyDownEvent, _, cx| {
                    if held::is_held(event) && event.keystroke.key == "escape" {
                        cx.stop_propagation();
                    }
                })
            })
            .child(self.reading(said, cx))
            .child(composer);
        let covering = !self.fills && self.covers();
        Self::takes_drops(ui::conversation_panel(self.pane.get(), self.page_min()), cx)
            .when(self.fills, |panel| {
                panel
                    .flex_1()
                    .min_w(px(0.))
                    .max_w(gpui::relative(1.))
                    .pl(px(t.space.s8))
            })
            .when(covering, |panel| {
                panel
                    .w_full()
                    .min_w(px(0.))
                    .max_w(gpui::relative(1.))
                    .pl(px(t.space.s10))
                    .bg(colors().surface)
                    .occlude()
            })
            .children(
                self.cover
                    .as_ref()
                    .filter(|_| covering)
                    .cloned()
                    .map(|slot| {
                        gpui::canvas(move |bounds, _, _| slot.set(Some(bounds)), |_, (), _, _| ())
                            .absolute()
                            .inset_0()
                    }),
            )
            .child(card)
            .children(viewer)
            // Last, so the edge is above the thread where they overlap.
            .children(
                (!self.fills && !covering)
                    .then(|| self.resize_handle(cx))
                    .into_iter()
                    .flatten(),
            )
            .into_any_element()
    }
}
