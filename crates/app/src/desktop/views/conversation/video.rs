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
            // An image can have been added on another version.
            self.draft_revision = None;
            cx.notify();
        }
    }

    /// Point at the moment that `place` names, or at none, as the text in the message box
    /// does.
    pub(super) fn put_moment(&mut self, place: Option<Anchor>) {
        let moment = place.filter(|place| place.video.is_some());
        // A message is labelled with its moment, a draft with its version.
        if let (Some(moment), Some((revision, label))) = (&moment, &self.draft_revision)
            && moment.label.as_ref() == Some(label)
        {
            let label = self.version_label(revision.as_deref());
            self.draft_revision = Some((revision.clone(), label));
        }
        if let Some(about) = &mut self.video {
            about.moment = moment;
        }
    }

    /// What the version `revision` is called. The thread names each but the first one.
    fn version_label(&self, revision: Option<&str>) -> String {
        let open = self.draft_binding.as_ref();
        let open = open.filter(|open| open.revision_id.as_deref() == revision);
        let open = open.and_then(|open| open.revision_label.clone());
        let mut entries = self.stored.iter().flat_map(|stored| stored.entries());
        let named = || {
            entries.find_map(|entry| match &entry.body {
                Body::Revision { revision: named } if Some(&*named.revision_id) == revision => {
                    Some(named.label.clone())
                }
                _ => None,
            })
        };
        open.or_else(named)
            .unwrap_or_else(|| "another version".into())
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
