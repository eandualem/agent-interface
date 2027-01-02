//! The chat about the open video, beside it or, in a pane too narrow for both, over
//! it. Core keeps one for all versions of a video. A message names the version that is
//! open as it is written, and the moment at which that began.

use std::{cell::Cell, rc::Rc};

use agent_interface_roster::{
    conversations::{Anchor, Kind, Moment},
    profiles::Connection,
    videos::Record,
};
use gpui::{AnyElement, App, Bounds, Context, Entity, Pixels, Window, div, prelude::*};

use super::{Videos, length};
use crate::desktop::{
    agent_status::LiveAgents,
    views::conversation::{
        Conversation, ConversationEvent, RETAINED_CONVERSATION_CAP, RetainedConversations,
    },
};

pub(super) struct Asking {
    /// The Core to ask through, the agents there, and whether the pane can be seen.
    pub(super) core: Option<(Connection, LiveAgents, Rc<Cell<bool>>)>,
    chats: RetainedConversations,
    /// The one about the open video.
    chat: Option<Entity<Conversation>>,
    /// Where it lies over the page, measured in each frame.
    cover: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Default for Asking {
    fn default() -> Self {
        Self {
            core: None,
            chats: RetainedConversations::new(RETAINED_CONVERSATION_CAP),
            chat: None,
            cover: Rc::default(),
        }
    }
}

impl Videos {
    /// Have agents asked through this Core, while the pane is `visible`.
    pub(in crate::desktop::views) fn asking_through(
        mut self,
        connection: Connection,
        agents: LiveAgents,
        visible: Rc<Cell<bool>>,
    ) -> Self {
        self.asking.core = Some((connection, agents, visible));
        self
    }

    /// The conversations that were opened here.
    pub(in crate::desktop::views) fn chats(&self) -> impl Iterator<Item = &Entity<Conversation>> {
        self.asking.chats.values()
    }

    /// The conversation about the open video.
    pub(in crate::desktop::views) fn chat(&self) -> Option<&Entity<Conversation>> {
        self.asking.chat.as_ref()
    }

    /// Whether the pane can be seen, also with a video that a Document opened: only the
    /// list hears news.
    pub(super) fn is_on_screen(&self) -> bool {
        let core = self.asking.core.as_ref();
        self.news.borrow().is_some() || core.is_some_and(|(_, _, visible)| visible.get())
    }

    /// Whether the conversation has the keyboard.
    pub(super) fn is_in_chat(&self, window: &Window, cx: &App) -> bool {
        self.chat()
            .is_some_and(|chat| chat.read(cx).has_focus(window, cx))
    }

    /// Whether the conversation about the open video is open.
    pub(super) fn is_chatting(&self, cx: &App) -> bool {
        self.chat()
            .is_some_and(|chat| chat.read(cx).panel_is_open())
    }

    /// Have the conversation about `record`, which was just opened, at hand. Only that
    /// one reads Core.
    pub(super) fn follow_open(
        &mut self,
        record: &Record,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((connection, agents, visible)) = self.asking.core.clone() else {
            return;
        };
        let identity = connection.identity().clone();
        let video = &record.video_id;
        let chat = match self.asking.chats.get(video, |_| false, cx) {
            Some(chat) => chat,
            None => {
                let (id, cover) = (video.clone(), self.asking.cover.clone());
                let videos = cx.weak_entity();
                let now = Box::new(move |cx: &App| videos.upgrade()?.read(cx).stands());
                let chat = cx.new(|cx| {
                    Conversation::about_video(agents, connection, id, now, visible, window, cx)
                        .with_document_cover(cover)
                });
                let id = video.clone();
                let heard = cx.subscribe_in(
                    &chat,
                    window,
                    move |videos, _, event: &ConversationEvent, window, cx| {
                        if let ConversationEvent::Show(anchor) = event {
                            videos.go_to(&id, anchor, window, cx);
                        }
                    },
                );
                let new = chat.clone();
                self.asking.chats.insert(
                    video.clone(),
                    chat.clone(),
                    Some(heard),
                    |chat| *chat == new,
                    cx,
                );
                chat
            }
        };
        let (revision, label) = (record.id.to_string(), format!("rev {}", record.number));
        chat.update(cx, |chat, cx| {
            chat.bind_owner_draft(
                identity,
                Kind::Video,
                video.clone(),
                Some(revision.clone()),
                Some(label.clone()),
                cx,
            );
            let version = Anchor {
                revision_id: Some(revision),
                label: Some(label),
                ..Anchor::default()
            };
            chat.set_context(record.author().to_owned(), Some(version), false, cx);
            chat.follow_panel(cx);
            chat.set_active(true, cx);
        });
        self.asking.chat = Some(chat);
    }

    /// Where the open video stands, as a message points at it.
    fn stands(&self) -> Option<Anchor> {
        let (revision, at_ms) = self.moment()?;
        Some(Anchor {
            revision_id: Some(revision.to_string()),
            video: Some(Moment { at_ms }),
            label: Some(length(at_ms)),
            ..Anchor::default()
        })
    }

    /// Show the version of `video` that an entry names, or the moment in it that a message
    /// points at.
    fn go_to(&mut self, video: &str, anchor: &Anchor, window: &mut Window, cx: &mut Context<Self>) {
        let revision = anchor.revision_id.as_ref();
        let revision = revision.and_then(|id| id.parse::<u64>().ok());
        let Some(revision) = revision else {
            return;
        };
        self.make_room(window, cx);
        let at_ms = anchor.video.as_ref().map(|moment| moment.at_ms);
        self.show_version(video, revision, at_ms, window, cx);
    }

    /// Close a conversation that lies over the video, to show that.
    pub(super) fn make_room(&self, window: &mut Window, cx: &mut Context<Self>) {
        let over = self.chat().filter(|chat| {
            let chat = chat.read(cx);
            chat.panel_is_open() && chat.covers()
        });
        if let Some(chat) = over.cloned() {
            chat.update(cx, |chat, cx| chat.toggle(window, cx));
        }
    }

    /// The video was closed: its conversation reads Core no more, and keeps its draft.
    pub(super) fn rest_chat(&mut self, cx: &mut Context<Self>) {
        if let Some(chat) = self.asking.chat.take() {
            chat.update(cx, |chat, cx| chat.set_active(false, cx));
        }
    }

    /// The pane can be seen again. The chat may have been opened, closed or written in
    /// elsewhere meanwhile.
    pub(in crate::desktop::views) fn wake_chat(&self, cx: &mut Context<Self>) {
        if let Some(chat) = self.chat().cloned() {
            chat.update(cx, |chat, cx| {
                if !chat.follow_panel(cx) {
                    chat.read_now(cx);
                }
            });
        }
    }

    /// Open or close the conversation. Whether there is one.
    pub(in crate::desktop::views) fn toggle_chat(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(chat) = self.chat().cloned() else {
            return false;
        };
        chat.update(cx, |chat, cx| chat.toggle(window, cx));
        true
    }

    /// The Chat pill, for the end of the bar.
    pub(in crate::desktop::views) fn chat_pill(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let chat = self.chat()?.clone();
        Some(chat.update(cx, |chat, cx| chat.toggle_button(cx)))
    }

    /// Where a conversation over the page says which part of it is covered.
    pub(super) fn chat_cover(&self) -> Rc<Cell<Option<Bounds<Pixels>>>> {
        self.asking.cover.clone()
    }

    /// The video with its conversation beside it, or over it.
    pub(super) fn beside_chat(&self, video: AnyElement, cx: &App) -> gpui::Div {
        let row = div().relative().size_full().flex();
        let video = div().flex_1().min_w_0().min_h_0().child(video);
        let Some(chat) = self.chat() else {
            return row.child(video);
        };
        let row = row.child(Conversation::measure_pane(chat, cx)).child(video);
        if chat.read(cx).covers() {
            row.child(div().absolute().inset_0().flex().child(chat.clone()))
        } else {
            row.child(chat.clone())
        }
    }
}

// `debug_bounds` is recorded only with debug assertions.
#[cfg(all(test, not(feature = "skip-views-tests"), debug_assertions))]
mod tests;
