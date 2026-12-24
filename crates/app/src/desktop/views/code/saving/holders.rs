//! Which view may be typed in, for each file, and why its saves failed.
//!
//! A file can be open in several panes, each with a view of its own, and only one
//! of them can have something unsaved. The first change claims the path in the
//! same call, so no two views ever both begin. The one that holds a path is known
//! as such to all panes, also to those that only list the file.
//!
//! What a save could not do is kept here and in no view: a view can go before
//! anybody has read it, and it can name the only place where another program's
//! text is.

use std::{collections::HashMap, io, path::Path, sync::Arc, time::Instant};

use agent_interface_code_text::{unsaved::Ran, write::Unwritten};
use gpui::{App, EntityId, Global, WeakEntity};

use super::store::Store;
use crate::desktop::views::code::{
    file::{File, Target},
    surface::Surface,
};

#[derive(Default)]
struct Holders {
    paths: HashMap<Target, Known>,
    /// All there are, to be told.
    files: Vec<WeakEntity<File>>,
    /// Opened with the first claim.
    store: Option<Arc<Store>>,
    /// The number of the failure that came last.
    last: u64,
}

impl Global for Holders {}

/// What is known of one file.
#[derive(Default)]
struct Known {
    /// The view that has something unsaved.
    holder: Option<WeakEntity<Surface>>,
    failures: Vec<(u64, Unwritten)>,
    save: Option<LastSave>,
}

#[derive(Clone, Copy)]
enum LastSave {
    Runs,
    Ended(Instant),
}

impl Known {
    fn holder(&self) -> Option<EntityId> {
        let holder = self.holder.as_ref()?;
        holder.upgrade().map(|view| view.entity_id())
    }

    /// Forget why saving failed, as that is over. A name under which a text was
    /// left stays until the person has read it.
    fn forget_failures(&mut self) {
        let is_left = |(_, why): &(u64, Unwritten)| matches!(why, Unwritten::Kept(_));
        self.failures.retain(is_left);
    }
}

/// What came of a claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Claim {
    /// Another view has something unsaved in this file.
    Refused,
    /// The view has held it already.
    Held,
    New,
}

fn known<'a>(target: &Target, cx: &'a App) -> Option<&'a Known> {
    cx.try_global::<Holders>()?.paths.get(target)
}

/// Let the view be the one that is typed in.
pub(super) fn claim(target: &Target, view: WeakEntity<Surface>, cx: &mut App) -> Claim {
    let paths = &mut cx.default_global::<Holders>().paths;
    let known = paths.entry(target.clone()).or_default();
    match known.holder() {
        Some(holder) if holder == view.entity_id() => return Claim::Held,
        Some(_) => return Claim::Refused,
        None => known.holder = Some(view),
    }
    draw_again(cx);
    Claim::New
}

/// The view that has something unsaved in this file.
pub(super) fn holder(target: &Target, cx: &App) -> Option<EntityId> {
    known(target, cx)?.holder()
}

/// Whether some view has something unsaved in this file.
pub(in super::super) fn is_unsaved(worktree: &Path, path: &str, cx: &App) -> bool {
    let target = Target {
        worktree: worktree.to_owned(),
        path: path.to_owned(),
    };
    holder(&target, cx).is_some()
}

/// Nothing is unsaved any more in this view. Nothing follows if another one holds
/// the file by now.
pub(super) fn let_go(target: &Target, view: EntityId, cx: &mut App) {
    let holders = cx.default_global::<Holders>();
    let known = holders.paths.get_mut(target);
    let Some(known) = known.filter(|known| known.holder() == Some(view)) else {
        return;
    };
    known.holder = None;
    known.forget_failures();
    if let Some(store) = &holders.store {
        // Nobody waits for it.
        drop(store.put(target.clone(), None));
    }
    draw_again(cx);
}

/// A view goes. What is stored of it stays, as it can be the only copy. Of a view
/// that does not hold the file nothing follows.
pub(super) fn leave(target: &Target, view: EntityId, cx: &mut App) {
    let known = cx.default_global::<Holders>().paths.get_mut(target);
    let held = known.and_then(|known| known.holder.take_if(|held| held.entity_id() == view));
    if held.is_some() {
        draw_again(cx);
    }
}

// ----------------------------------------------------------------- The saves

pub(super) fn save_begins(target: &Target, cx: &mut App) {
    let paths = &mut cx.default_global::<Holders>().paths;
    let known = paths.entry(target.clone()).or_default();
    known.save = Some(LastSave::Runs);
    known.forget_failures();
    draw_again(cx);
}

/// A save has ended. What follows from it for the text was settled in the
/// background already, so the view that began it need not be there any more. Every
/// pane with this worktree reads what has changed.
pub(super) fn save_ended(target: &Target, ran: &Ran, cx: &mut App) {
    if !ran.left.is_empty() || !ran.is_synced {
        tracing::warn!(
            event = "code_save_incomplete",
            left = ?ran.left,
            is_synced = ran.is_synced,
            "A file was saved, but not all is in order after it"
        );
    }
    // The same time for all: a read of Git from then on knows what was saved.
    let at = Instant::now();
    let paths = &mut cx.default_global::<Holders>().paths;
    let known = paths.entry(target.clone()).or_default();
    known.save = Some(LastSave::Ended(at));
    let holder = known.holder.as_ref().and_then(WeakEntity::upgrade);
    if let Some(view) = holder {
        view.update(cx, |view, cx| view.settle(cx));
    }
    for file in files(cx) {
        let _ = file.update(cx, |file, cx| file.saved(target, at, cx));
    }
}

/// Whether Git, asked at this time, has seen what was saved last in this file.
pub(in super::super) fn knows_last_save(target: &Target, asked: Option<Instant>, cx: &App) -> bool {
    match known(target, cx).and_then(|known| known.save) {
        None => true,
        Some(LastSave::Runs) => false,
        Some(LastSave::Ended(ended)) => asked.is_some_and(|asked| asked >= ended),
    }
}

/// Keep why saves of this file failed.
pub(super) fn failed(target: &Target, failures: Vec<Unwritten>, cx: &mut App) {
    if failures.is_empty() {
        return;
    }
    let holders = cx.default_global::<Holders>();
    let known = holders.paths.entry(target.clone()).or_default();
    for why in failures {
        tracing::warn!(event = "code_save_failed", error = %why, "A file was not saved");
        holders.last += 1;
        known.failures.push((holders.last, why));
    }
    draw_again(cx);
}

/// The failure that came last and that nobody has closed.
pub(super) fn failure<'a>(target: &Target, cx: &'a App) -> Option<(u64, &'a Unwritten)> {
    let (number, why) = known(target, cx)?.failures.last()?;
    Some((*number, why))
}

/// The person has read the failure with this number.
pub(super) fn close_failure(target: &Target, number: u64, cx: &mut App) {
    if let Some(known) = cx.default_global::<Holders>().paths.get_mut(target) {
        known.failures.retain(|(of, _)| *of != number);
    }
    draw_again(cx);
}

// ----------------------------------------------------- The store and the files

/// Where drafts and kept texts are stored.
pub(super) fn store(cx: &mut App) -> io::Result<Arc<Store>> {
    let store = &mut cx.default_global::<Holders>().store;
    if let Some(store) = store {
        return Ok(store.clone());
    }
    let opened = Arc::new(Store::open()?);
    *store = Some(opened.clone());
    Ok(opened)
}

/// Tell this one too from now on.
pub(in super::super) fn join(file: WeakEntity<File>, cx: &mut App) {
    let files = &mut cx.default_global::<Holders>().files;
    files.retain(|file| file.upgrade().is_some());
    files.push(file);
}

fn files(cx: &mut App) -> Vec<WeakEntity<File>> {
    cx.default_global::<Holders>().files.clone()
}

/// Have every pane draw what it says of a file. Not at once: the view or the file
/// that this is about can be the one that is busy just now.
fn draw_again(cx: &mut App) {
    cx.defer(|cx| {
        for file in files(cx) {
            let _ = file.update(cx, |_, cx| cx.notify());
        }
    });
}

/// Store what is typed there and not beside the settings.
#[cfg(test)]
pub(super) fn use_store(store: Store, cx: &mut App) {
    cx.default_global::<Holders>().store = Some(Arc::new(store));
}
