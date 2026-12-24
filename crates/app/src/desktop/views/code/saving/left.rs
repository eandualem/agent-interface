//! What is left of a file in which something is unsaved, once no view shows it.
//!
//! A view hands on what it has when it goes, or when it is asked for it, and
//! whoever shows the file next goes on from there: another pane that shows it
//! already, or the next one that opens it. After a restart the store has it, without
//! the steps that could be taken back.

use std::{path::PathBuf, sync::Arc};

use agent_interface_code_text::{
    text::Text,
    unsaved::{Draft, Unsaved},
};
use gpui::{App, EntityId};

use super::{
    holders::{self, Holder},
    now, shelf,
    store::Store,
};
use crate::desktop::views::code::{
    file::Target,
    reading::{self, Stored},
    surface::SurfaceEvent,
};

/// A view has given up what it had of this file. `left` is what was unsaved of it.
/// Of a view that does not hold the file nothing follows.
pub(super) fn leave(target: &Target, view: EntityId, left: Option<Unsaved>, cx: &mut App) {
    if !holders::is_held_by(target, view, cx) {
        return;
    }
    let Some(left) = left else {
        return holders::free(target, cx);
    };
    let draft = left.draft();
    holders::pass_to(target, Some(Holder::Left(left)), cx);
    put(target, draft, cx);
    let target = target.clone();
    // The pane that the view was in can be busy just now.
    cx.defer(move |cx| offer(&target, cx));
}

/// Give what was left to the first pane that shows the file and takes it.
fn offer(target: &Target, cx: &mut App) {
    for file in holders::files(cx) {
        if left(target, cx).is_none() {
            return;
        }
        let _ = file.update(cx, |file, cx| file.offered(target, cx));
    }
}

fn left<'a>(target: &Target, cx: &'a mut App) -> Option<&'a mut Unsaved> {
    // A look must not make it a file of which something is known.
    holders::known(target, cx)?;
    match &mut holders::known_mut(target, cx).holder {
        Some(Holder::Left(left)) => Some(left),
        _ => None,
    }
}

/// What is unsaved in this file, if it is not only in the store.
pub(super) fn text(target: &Target, cx: &mut App) -> Option<Text> {
    if let Some(view) = holders::view(target, cx) {
        let [text, _] = view.read(cx).texts();
        return Some(text);
    }
    left(target, cx).map(|left| left.text().clone())
}

/// Take what was left of this file. Whoever does claims the file in the same call.
pub(in super::super) fn take_left(target: &Target, cx: &mut App) -> Option<Unsaved> {
    left(target, cx)?;
    let holder = holders::known_mut(target, cx).holder.take();
    holders::pass_to(target, None, cx);
    match holder {
        Some(Holder::Left(left)) => Some(left),
        _ => None,
    }
}

/// The same, also where a view has it that is still there, as in a hidden tab. That
/// one is over then.
pub(in super::super) fn take(target: &Target, cx: &mut App) -> Option<Unsaved> {
    if let Some((view, left)) = end_view(target, cx) {
        leave(target, view, left, cx);
    }
    take_left(target, cx)
}

/// Have the view that holds this file give up, if there is one. Gives what was unsaved
/// of it, for whoever says next who has the file.
pub(super) fn end_view(target: &Target, cx: &mut App) -> Option<(EntityId, Option<Unsaved>)> {
    let view = holders::view(target, cx)?;
    let left = view.update(cx, |view, cx| {
        cx.emit(SurfaceEvent::GaveUp);
        view.give_up(cx)
    });
    Some((view.entity_id(), left))
}

fn put(target: &Target, draft: Option<Draft>, cx: &mut App) {
    if let Some(draft) = draft {
        // Nobody is there to be told if that fails. The store tries it once more at
        // the end of the app.
        holders::put(target, draft, cx).detach();
    }
}

/// A save has ended and no view has the file. Read it once if only that tells
/// whether anything is unsaved.
pub(super) fn save_ended(target: &Target, cx: &mut App) {
    settle(target, cx);
    let Some(left) = left(target, cx).filter(|left| left.wants_read()) else {
        return;
    };
    let (reading, text) = (left.reading(), left.text().clone());
    let changes = holders::changes(target, cx);
    let target = target.clone();
    let Target { worktree, path } = target.clone();
    let read = cx
        .background_executor()
        .spawn(async move { reading::news(&worktree, &path, &[&text]) });
    cx.spawn(async move |cx| {
        let news = read.await;
        cx.update(|cx| {
            if changes == holders::changes(&target, cx)
                && let Some(left) = self::left(&target, cx)
            {
                left.news(reading, news);
                settle(&target, cx);
            }
            holders::ask_for_look(&target, cx);
        });
    })
    .detach();
}

/// See whether anything is unsaved still in what was left, and store it as it is
/// now.
pub(super) fn settle(target: &Target, cx: &mut App) {
    let Some(left) = left(target, cx) else {
        return;
    };
    let (failures, draft) = (left.take_failures(), left.draft());
    holders::failed(target, failures, cx);
    if draft.is_some() {
        put(target, draft, cx);
    } else {
        holders::free(target, cx);
    }
}

// ------------------------------------------------------------ After a restart

/// Where the draft of a file would be, for the thread that reads the file.
pub(in super::super) struct Earlier {
    store: Arc<Store>,
    target: Target,
}

/// Ask for a draft of this file. `None` where one would not be used, as somebody
/// has what is unsaved.
pub(in super::super) fn ask(target: &Target, cx: &mut App) -> Option<Earlier> {
    let holder = holders::known(target, cx).and_then(|known| known.holder.as_ref());
    if matches!(holder, Some(Holder::View(_) | Holder::Left(_))) {
        return None;
    }
    let store = holders::store(cx).ok()?;
    Some(Earlier {
        store,
        target: target.clone(),
    })
}

impl Earlier {
    /// Not on the thread of the interface.
    pub(in super::super) fn read(&self) -> Stored {
        self.store.read(&self.target).map_err(|unreadable| {
            tracing::warn!(event = "code_draft_unreadable", why = ?unreadable.why, "Unsaved code of an earlier run could not be read");
            unreadable.file
        })
    }
}

/// Somebody goes on with the draft that was read of this file. If it could not be read
/// before, that is over. A file that was moved aside is another one, and stays named.
pub(in super::super) fn taken(target: &Target, cx: &mut App) {
    if holders::opened_store(cx).is_some_and(|store| store.taken(target)) {
        holders::close_aside(target, cx);
    }
}

/// The store has no draft of this file that could be used, or one that nobody can
/// read, in this file.
pub(in super::super) fn answered(target: &Target, unreadable: Option<PathBuf>, cx: &mut App) {
    let known = holders::known_mut(target, cx);
    known
        .holder
        .take_if(|holder| matches!(holder, Holder::Stored));
    if unreadable.is_some() {
        known.aside = unreadable;
        if let Some(store) = holders::opened_store(cx) {
            store.not_read(target);
        }
    }
    holders::draw_again(cx);
}

/// Look for what an earlier run has left, and delete the texts that were kept long
/// enough.
pub(super) fn start(cx: &mut App) {
    let store = match holders::store(cx) {
        Ok(store) => store,
        Err(error) => {
            tracing::warn!(event = "code_drafts_unavailable", error_kind = ?error.kind(), "There is no place for unsaved code");
            return;
        }
    };
    let listed = cx.background_executor().spawn(async move {
        if let Err(error) = store.forget_old(now()) {
            tracing::warn!(event = "code_kept_not_deleted", error_kind = ?error.kind(), "Old kept texts were not deleted");
        }
        store.list()
    });
    cx.spawn(async move |cx| match listed.await {
        Ok((targets, unreadable)) => {
            if !unreadable.is_empty() {
                let files = unreadable.len();
                tracing::warn!(event = "code_drafts_unknown", files, "Some stored files do not tell which path they are for");
            }
            cx.update(|cx| {
                holders::add_stored(targets, cx);
                shelf::look(cx);
            });
        }
        Err(error) => {
            tracing::warn!(event = "code_drafts_not_listed", error_kind = ?error.kind(), "Unsaved code of an earlier run was not looked for");
        }
    })
    .detach();
}
