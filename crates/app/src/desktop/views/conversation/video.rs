//! What only a conversation about a video has: the moment that a message points at. It
//! is the one at which the person began to write, so it stands still while the video
//! plays on, and the draft keeps it with its text.

use agent_interface_roster::conversations::{Anchor, Body};
use gpui::{App, Context, prelude::*};

use super::Conversation;
use crate::desktop::components as ui;

/// The moment of the open video that is on screen, in the version that is open.
pub(in crate::desktop::views) type Now = Box<dyn Fn(&App) -> Option<Anchor>>;

pub(super) struct About {
    now: Now,
    /// What is written points at this one, unless the person took it off.
    moment: Option<Anchor>,
}

impl About {
    pub(super) fn new(now: Now) -> Self {
        Self { now, moment: None }
    }
}

impl Conversation {
    /// The moment that what is written points at.
    pub(super) fn moment(&self) -> Option<&Anchor> {
        self.video.as_ref()?.moment.as_ref()
    }

    /// Something is in the empty message box: it is about what is on screen now.
    pub(super) fn begin_writing(&mut self, cx: &mut Context<Self>) {
        let Some(about) = &mut self.video else {
            return;
        };
        about.moment = (about.now)(cx);
        if about.moment.is_some() {
            cx.notify();
        }
    }

    /// Point at the moment that `place` names, or at none, as the text in the message box
    /// does.
    pub(super) fn put_moment(&mut self, place: Option<Anchor>) {
        if let Some(about) = &mut self.video {
            about.moment = place.filter(|place| place.video.is_some());
        }
    }

    /// What the version is called that the message at `index` points at a moment of: its
    /// own label names the moment.
    pub(super) fn version_of(&self, index: usize) -> Option<String> {
        let anchor = self.messages[index].stored_anchor.as_ref()?;
        anchor.video.as_ref()?;
        let revision = anchor.revision_id.as_deref()?;
        if let Some(open) = &self.draft_binding
            && open.revision_id.as_deref() == Some(revision)
        {
            return open.revision_label.clone();
        }
        let thread = self.stored.as_ref()?;
        let named = thread.entries().filter_map(|entry| match &entry.body {
            Body::Revision { revision } => Some(revision),
            Body::Message { .. } => None,
        });
        let named: Vec<_> = named.collect();
        if let Some(named) = named.iter().find(|named| named.revision_id == revision) {
            return Some(named.label.clone());
        }
        // A whole thread names each version but the first one.
        let is_whole = thread.page.is_some() && thread.earlier_cursor.is_none();
        let number = |id: &str| id.parse::<u64>().ok();
        let is_first = named
            .first()
            .is_some_and(|second| number(revision) < number(&second.revision_id));
        let label = if is_whole && is_first {
            "rev 1"
        } else {
            "another version"
        };
        Some(label.into())
    }

    /// In the message box: the moment, and a button that takes it off.
    pub(super) fn moment_chip(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let label = self.moment()?.label.clone()?;
        let off = ui::icon_button("conversation-moment-off", "x")
            .debug_selector(|| "conversation-moment-off".into())
            .role(gpui::accesskit::Role::Button)
            .aria_label(format!("Don't point at {label}"))
            .on_click(cx.listener(|conversation, _, window, cx| {
                conversation.put_moment(None);
                conversation.persist_draft_metadata(cx);
                // The press took them from whoever is about to write on.
                conversation.take_keys(window, cx);
                cx.notify();
            }));
        Some(ui::composer_reference(label).child(off))
    }
}
