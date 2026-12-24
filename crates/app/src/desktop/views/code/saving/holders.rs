//! Who has something unsaved, for each file, and why its saves failed.
//!
//! A file can be open in several panes, each with a view of its own, and only one
//! of them can have something unsaved. The first change claims the path in the
//! same call, so no two views ever both begin. The one that holds a path is known
//! as such to all panes, also to those that only list the file. Of a view that
//! went `left` keeps the text here, and of an earlier run the store has it.
//!
//! What a save could not do is kept here and in no view: a view can go before
//! anybody has read it, and it can name the only place where another program's
//! text is.

use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    io, mem,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use agent_interface_code_text::{
    unsaved::{Draft, Look, Ran, Unsaved},
    write::Unwritten,
};
use futures::StreamExt as _;
use gpui::{App, Entity, EntityId, Global, Task, WeakEntity};

use super::{
    closing::{Running, Saves},
    left,
    looks::{Looks, Ticket, Told},
    shelf,
    store::{Kept, Outcome, Store},
};
use crate::desktop::views::code::{
    file::{File, Target},
    surface::Surface,
};

#[derive(Default)]
struct Holders {
    paths: HashMap<Target, Known>,
    /// All there are, to be told.
    files: Vec<WeakEntity<File>>,
    /// Opened with the first file.
    store: Option<Arc<Store>>,
    /// The number of the failure that came last, or of what was found last.
    last: u64,
    /// Goes up with each change that somebody makes.
    typed: u64,
    saves: Arc<Saves>,
    /// The texts that are kept for 30 days, the newest first, as the last look at the
    /// store found them, and the number of the look that began last.
    kept: Vec<Kept>,
    look: u64,
    /// The files of those that turned out to be no text only when they were copied.
    no_text: HashSet<PathBuf>,
    /// Begins with the first save.
    looks: Option<Arc<Looks>>,
    /// What an earlier run has left was looked for.
    has_looked: bool,
}

impl Global for Holders {}

impl Holders {
    fn tell_no_text(&mut self) {
        for kept in &mut self.kept {
            kept.is_text &= !self.no_text.contains(&kept.file);
        }
    }
}

/// What is known of one file.
#[derive(Default)]
pub(super) struct Known {
    pub(super) holder: Option<Holder>,
    /// Goes up each time somebody takes the file or lets it go. What was read of a
    /// draft before that is of a text that is over.
    pub(super) changes: u64,
    /// A draft that could not be read, and where it is.
    pub(super) aside: Option<PathBuf>,
    failures: Vec<(u64, Unwritten)>,
    late: Option<(u64, Late)>,
    save: Option<LastSave>,
}

/// What came of the last thing that another program wrote into a file that had given way
/// to a saved one: where it is kept, or why it could not be.
pub(super) type Late = Result<Kept, String>;

/// Who has something unsaved in a file.
pub(super) enum Holder {
    /// Also one that is gone but has not handed on yet what it has.
    View(WeakEntity<Surface>),
    /// Nobody shows it any more.
    Left(Unsaved),
    /// Of an earlier run, and nobody has opened the file since.
    Stored,
}

#[derive(Clone, Copy)]
enum LastSave {
    Runs,
    Ended(Instant),
}

impl Known {
    /// Forget why saving failed, as that is over. A name under which a text was
    /// left stays until the person has read it.
    fn forget_failures(&mut self) {
        let is_left = |(_, why): &(u64, Unwritten)| matches!(why, Unwritten::Kept(_));
        self.failures.retain(is_left);
    }
}

pub(super) fn known<'a>(target: &Target, cx: &'a App) -> Option<&'a Known> {
    cx.try_global::<Holders>()?.paths.get(target)
}

pub(super) fn known_mut<'a>(target: &Target, cx: &'a mut App) -> &'a mut Known {
    let paths = &mut cx.default_global::<Holders>().paths;
    paths.entry(target.clone()).or_default()
}

/// Let the view be the one that is typed in. It asks right before each change.
/// Returns `false` if somebody else has something unsaved in this file.
pub(super) fn claim(target: &Target, view: WeakEntity<Surface>, cx: &mut App) -> bool {
    match known(target, cx).and_then(|known| known.holder.as_ref()) {
        Some(Holder::View(holder)) if holder.entity_id() == view.entity_id() => {}
        Some(Holder::View(_) | Holder::Left(_)) => return false,
        // It was asked for what is stored before the file was shown.
        Some(Holder::Stored) | None => pass_to(target, Some(Holder::View(view)), cx),
    }
    cx.default_global::<Holders>().typed += 1;
    true
}

/// Say who has something unsaved in this file from now on.
pub(super) fn pass_to(target: &Target, holder: Option<Holder>, cx: &mut App) {
    let known = known_mut(target, cx);
    known.holder = holder;
    known.changes += 1;
    draw_again(cx);
}

/// See [`Known::changes`].
pub(in super::super) fn changes(target: &Target, cx: &App) -> u64 {
    known(target, cx).map_or(0, |known| known.changes)
}

/// How often somebody has changed a text until now.
pub(super) fn typed(cx: &App) -> u64 {
    cx.try_global::<Holders>()
        .map_or(0, |holders| holders.typed)
}

/// Whether this view has something unsaved in this file.
pub(super) fn is_held_by(target: &Target, view: EntityId, cx: &App) -> bool {
    let holder = known(target, cx).and_then(|known| known.holder.as_ref());
    matches!(holder, Some(Holder::View(holder)) if holder.entity_id() == view)
}

/// Whether something is unsaved in this file that none of these views has. What
/// only the store has goes to who opens the file.
pub(in super::super) fn is_held_elsewhere(
    target: &Target,
    mut views: impl Iterator<Item = EntityId>,
    cx: &App,
) -> bool {
    match known(target, cx).and_then(|known| known.holder.as_ref()) {
        Some(Holder::View(holder)) => !views.any(|view| view == holder.entity_id()),
        Some(Holder::Left(_)) => true,
        Some(Holder::Stored) | None => false,
    }
}

/// The view that has something unsaved in this file.
pub(super) fn view(target: &Target, cx: &App) -> Option<Entity<Surface>> {
    match known(target, cx)?.holder.as_ref()? {
        Holder::View(view) => view.upgrade(),
        Holder::Left(_) | Holder::Stored => None,
    }
}

/// The files with something unsaved that is not only in the store.
pub(super) fn held(cx: &App) -> Vec<Target> {
    let paths = cx.try_global::<Holders>().map(|holders| &holders.paths);
    let held = paths.into_iter().flatten().filter(|(_, known)| {
        let holder = known.holder.as_ref();
        matches!(holder, Some(Holder::View(_) | Holder::Left(_)))
    });
    held.map(|(target, _)| target.clone()).collect()
}

/// All files with something unsaved, also of an earlier run, in any order.
pub(super) fn unsaved(cx: &App) -> Vec<Target> {
    let paths = cx.try_global::<Holders>().map(|holders| &holders.paths);
    let paths = paths.into_iter().flatten();
    let unsaved = paths.filter(|(_, known)| known.holder.is_some());
    unsaved.map(|(target, _)| target.clone()).collect()
}

/// Whether somebody has something unsaved in this file, also of an earlier run.
pub(in super::super) fn is_unsaved(worktree: &Path, path: &str, cx: &App) -> bool {
    let target = Target {
        worktree: worktree.to_owned(),
        path: path.to_owned(),
    };
    known(&target, cx).is_some_and(|known| known.holder.is_some())
}

/// Nothing is unsaved any more in this file.
pub(super) fn free(target: &Target, cx: &mut App) {
    pass_to(target, None, cx);
    known_mut(target, cx).forget_failures();
    if let Some(store) = opened_store(cx) {
        // Nobody waits for it.
        drop(store.put(target.clone(), None));
    }
}

/// Nothing is unsaved any more in this view. Nothing follows if another one holds
/// the file by now.
pub(super) fn let_go(target: &Target, view: EntityId, cx: &mut App) {
    if is_held_by(target, view, cx) {
        free(target, cx);
    }
}

// ----------------------------------------------------------------- The saves

/// A save begins. What this gives back is to be kept until it has run.
pub(super) fn save_begins(target: &Target, cx: &mut App) -> Running {
    let known = known_mut(target, cx);
    known.save = Some(LastSave::Runs);
    known.forget_failures();
    draw_again(cx);
    cx.default_global::<Holders>().saves.begin()
}

pub(super) fn saves(cx: &App) -> Option<Arc<Saves>> {
    let holders = cx.try_global::<Holders>()?;
    Some(holders.saves.clone())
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
    known_mut(target, cx).save = Some(LastSave::Ended(at));
    match view(target, cx) {
        Some(view) => view.update(cx, |view, cx| view.settle(cx)),
        None => left::save_ended(target, cx),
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

// ------------------------------------------------------- What others wrote late

/// Have `look` go through the files that give way to a saved one, as long as what this
/// gives back is kept, and once more after that. `None` where that cannot be: the
/// next save tries again.
pub(super) fn ticket(target: &Target, look: Look, cx: &mut App) -> Option<Ticket> {
    let store = store(cx).ok()?;
    let looks = match opened_looks(cx) {
        Some(looks) => looks,
        None => begin_looks(cx)?,
    };
    Some(looks.ticket(target.clone(), look, store))
}

fn begin_looks(cx: &mut App) -> Option<Arc<Looks>> {
    let (looks, mut told) = match Looks::new() {
        Ok(begun) => begun,
        Err(error) => {
            tracing::warn!(event = "code_looks_unavailable", error_kind = ?error.kind(), "Nothing looks for what is written into a file that a save has replaced");
            return None;
        }
    };
    let looks = Arc::new(looks);
    cx.default_global::<Holders>().looks = Some(looks.clone());
    cx.spawn(async move |cx| {
        while let Some(told) = told.next().await {
            cx.update(|cx| was_found(told, cx));
        }
    })
    .detach();
    Some(looks)
}

/// The same, if a file was saved yet.
pub(super) fn opened_looks(cx: &App) -> Option<Arc<Looks>> {
    cx.try_global::<Holders>()?.looks.clone()
}

/// See whether something was written into a file that has given way for this one.
pub(super) fn ask_for_look(target: &Target, cx: &App) {
    if let Some(looks) = opened_looks(cx) {
        looks.ask(target);
    }
}

fn was_found(told: Told, cx: &mut App) {
    if told.result.is_ok() {
        shelf::look(cx);
    }
    let holders = cx.default_global::<Holders>();
    holders.last += 1;
    let number = holders.last;
    let result = told.result.map_err(|error| error.to_string());
    let late = &mut known_mut(&told.target, cx).late;
    match told.before {
        None => *late = Some((number, result)),
        // The program has written on, which is not said again. A line that is still there
        // is about this now, also one that it could not be kept.
        Some(before) => {
            if let Some((_, line)) = late {
                let is_of_it = match &*line {
                    Ok(kept) => kept.file == before.file,
                    Err(_) => true,
                };
                if is_of_it {
                    *line = result;
                }
            }
        }
    }
    draw_again(cx);
}

pub(super) fn late<'a>(target: &Target, cx: &'a App) -> Option<(u64, &'a Late)> {
    let (number, late) = known(target, cx)?.late.as_ref()?;
    Some((*number, late))
}

/// The person has read what was said with this number.
pub(super) fn close_late(target: &Target, number: u64, cx: &mut App) {
    let late = &mut known_mut(target, cx).late;
    late.take_if(|(of, _)| *of == number);
    draw_again(cx);
}

// ----------------------------------------------------- A draft nobody could read

/// A draft of this file that could not be read, and where it is.
pub(super) fn aside<'a>(target: &Target, cx: &'a App) -> Option<&'a Path> {
    known(target, cx)?.aside.as_deref()
}

/// The person has read where it is.
pub(super) fn close_aside(target: &Target, cx: &mut App) {
    known_mut(target, cx).aside = None;
    draw_again(cx);
}

// ----------------------------------------------------- The store and the files

/// Where drafts and kept texts are stored.
pub(super) fn store(cx: &mut App) -> io::Result<Arc<Store>> {
    if let Some(store) = opened_store(cx) {
        return Ok(store);
    }
    let opened = Arc::new(Store::open()?);
    cx.default_global::<Holders>().store = Some(opened.clone());
    Ok(opened)
}

/// The same, if anybody has asked for it yet.
pub(super) fn opened_store(cx: &App) -> Option<Arc<Store>> {
    cx.try_global::<Holders>()?.store.clone()
}

/// Store this draft. It is handed over at once, and what comes of it is told later:
/// nothing if a newer one has come before it was written.
pub(super) fn put(target: &Target, draft: Draft, cx: &mut App) -> Task<Option<io::Result<()>>> {
    let told = match store(cx) {
        Ok(store) => store.put(target.clone(), Some(draft)),
        Err(error) => return Task::ready(Some(Err(error))),
    };
    let target = target.clone();
    cx.spawn(async move |cx| {
        let Outcome { result, aside } = told.await.ok()?;
        if aside.is_some() {
            cx.update(|cx| {
                known_mut(&target, cx).aside = aside;
                draw_again(cx);
            });
        }
        Some(result)
    })
}

/// The texts that are kept for 30 days, the newest first.
pub(super) fn kept(cx: &App) -> &[Kept] {
    let holders = cx.try_global::<Holders>();
    holders.map_or(&[], |holders| holders.kept.as_slice())
}

/// A look for the texts that are kept begins. This is its number.
pub(super) fn look_begins(cx: &mut App) -> u64 {
    let holders = cx.default_global::<Holders>();
    holders.look += 1;
    holders.look
}

/// Take what a look has found, unless a later one has begun.
pub(super) fn look_ended(number: u64, kept: Vec<Kept>, cx: &mut App) {
    let holders = cx.default_global::<Holders>();
    if holders.look == number {
        holders.kept = kept;
        holders.tell_no_text();
        draw_again(cx);
    }
}

/// Only its start reads like a text.
pub(super) fn is_no_text(kept: &Kept, cx: &mut App) {
    let holders = cx.default_global::<Holders>();
    holders.no_text.insert(kept.file.clone());
    holders.tell_no_text();
    draw_again(cx);
}

/// These files have a draft. One of which anything is known already has it no more,
/// or somebody has taken it.
pub(super) fn add_stored(targets: Vec<Target>, cx: &mut App) {
    let paths = &mut cx.default_global::<Holders>().paths;
    for target in targets {
        if let Entry::Vacant(entry) = paths.entry(target) {
            entry.insert(Known {
                holder: Some(Holder::Stored),
                ..Known::default()
            });
        }
    }
    draw_again(cx);
}

/// Tell this one too from now on. The first one ever has what an earlier run left
/// looked for.
pub(in super::super) fn join(file: WeakEntity<File>, cx: &mut App) {
    let holders = cx.default_global::<Holders>();
    holders.files.retain(|file| file.upgrade().is_some());
    holders.files.push(file);
    if !mem::replace(&mut holders.has_looked, true) {
        left::start(cx);
    }
}

pub(super) fn files(cx: &mut App) -> Vec<WeakEntity<File>> {
    cx.default_global::<Holders>().files.clone()
}

/// Have every pane draw what it says of a file. Not at once: the view or the file
/// that this is about can be the one that is busy just now.
pub(super) fn draw_again(cx: &mut App) {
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

/// Forget all but the panes, as if the app was started again with this store.
#[cfg(test)]
pub(super) fn restart(store: Store, cx: &mut App) {
    let holders = Holders {
        files: files(cx),
        store: Some(Arc::new(store)),
        has_looked: true,
        ..Holders::default()
    };
    cx.set_global(holders);
    left::start(cx);
}
