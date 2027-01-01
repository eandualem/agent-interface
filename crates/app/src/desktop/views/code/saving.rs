//! What somebody typed in the code view and has not saved yet.
//!
//! `holders` knows which view may be typed in, `left` has what no view shows any
//! more, `store` keeps what must not be lost, also when the app ends, for which
//! `closing` waits, `looks` finds what another program wrote into a file that a save
//! has replaced, `strip` says below the text what the person has to know, and `shelf`
//! lists all that is not saved.
//! Here is what one view knows beside its text, and what follows for the path from
//! each change of that text, each news of the disk and each end of a save.

use std::{
    io, mem,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use agent_interface_code_text::{
    open::Open,
    text::Text,
    undo::Unmade,
    unsaved::{Disk, OnDisk, Question, Reading, Save, Stand, Unsaved},
};
use gpui::{App, Context, Task};

use super::{
    Code,
    file::Target,
    surface::{Surface, SurfaceEvent},
};
use store::Kept;

pub(super) mod closing;
pub(super) mod holders;
pub(super) mod left;
mod looks;
pub(super) mod shelf;
mod store;
pub(super) mod strip;
#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests;

/// What is typed is stored so long after the last letter.
const SOON: Duration = Duration::from_secs(1);

/// But at the latest so long after the first one that is not stored.
const AT_LATEST: Duration = Duration::from_secs(5);

/// What the view of a file knows of the disk, and of its path there.
pub(super) struct Saving {
    pub(super) disk: Disk,
    /// Without it there is nothing to save, and nobody else has the file.
    target: Option<Target>,
    /// Somebody has begun to type in this view. It then stays for as long as the
    /// file is open.
    is_typed: bool,
    is_unsaved: bool,
    /// What the person is asked, or has to know, before they can save.
    question: Option<Question>,
    /// The disk has no text, and nothing is unsaved.
    lacks_text: bool,
    choosing: Option<Choosing>,
    /// Why nothing came of the last choice.
    not_kept: Option<String>,
    /// What the person gave up for the text of the disk.
    put_away: Option<PutAway>,
    /// What the store was given last, by its [`Saving::versions`]. `None` if that
    /// has failed or if nothing is unsaved.
    stored: Option<[u64; 2]>,
    unstored: Option<Unstored>,
    not_stored: Option<String>,
    /// Why the last press of Undo did nothing, or that of Redo if this is `true`.
    pub(super) unmade: Option<(Unmade, bool)>,
}

/// What the person is asked, without the texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    Changed(Reading),
    Gone,
    Unreadable,
}

/// What takes the person's text away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    /// The text of the disk goes in its place.
    UseNew,
    /// There is none, and theirs goes.
    Discard,
}

/// A choice that waits until the text is kept.
struct Choosing {
    choice: Choice,
    /// `None` while it is being written.
    kept: Option<PutAway>,
    _keeping: Task<()>,
}

struct PutAway {
    text: Text,
    kept: Kept,
}

/// What the store does not have yet. There is one timer for it, and not one for
/// each letter.
struct Unstored {
    versions: [u64; 2],
    /// When the first letter came that is not stored, and the last one.
    first: Instant,
    last: Instant,
    _timer: Task<()>,
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
}

impl Saving {
    /// For a file that opens with this text, as it was read.
    pub(super) fn new(text: Text) -> Self {
        Self {
            disk: Disk::new(text.into()),
            target: None,
            is_typed: false,
            is_unsaved: false,
            question: None,
            lacks_text: false,
            choosing: None,
            not_kept: None,
            put_away: None,
            stored: None,
            unstored: None,
            not_stored: None,
            unmade: None,
        }
    }

    pub(super) fn set_target(&mut self, target: Target) {
        self.target = Some(target);
    }

    pub(super) fn is_typed(&self) -> bool {
        self.is_typed
    }

    pub(super) fn is_unsaved(&self) -> bool {
        self.is_unsaved
    }

    pub(super) fn lacks_text(&self) -> bool {
        self.lacks_text
    }

    fn asked(&self) -> Option<Asked> {
        self.question.as_ref().map(|question| match question {
            Question::Changed(_, number) => Asked::Changed(*number),
            Question::Gone => Asked::Gone,
            Question::Unreadable => Asked::Unreadable,
        })
    }

    /// Whether the person may change the text. Whoever does is asked for it right
    /// before, in the same call. Not while somebody else has something unsaved in
    /// this file.
    pub(super) fn claim(&mut self, cx: &mut Context<Surface>) -> bool {
        if let Some(target) = &self.target {
            if !holders::claim(target, cx.weak_entity(), cx) {
                return false;
            }
            if !self.is_typed {
                let (target, view) = (target.clone(), cx.entity_id());
                cx.on_release(move |surface, cx| {
                    let left = surface.give_up(cx);
                    left::leave(&target, view, left, cx);
                })
                .detach();
            }
        }
        self.is_typed = true;
        true
    }

    /// Go on with what was left of this file, for a view that is made for it. It
    /// claims the file at once: without a letter it hands it on all the same.
    pub(super) fn resume(&mut self, disk: Disk, cx: &mut Context<Surface>) {
        self.disk = disk;
        let is_claimed = self.claim(cx);
        debug_assert!(is_claimed, "whoever took it is alone with it");
    }

    /// The view gives up its text. Returns what is unsaved of it.
    pub(super) fn leave(mut self, open: Open, cx: &mut App) -> Option<Unsaved> {
        if let Some(target) = &self.target {
            // First, as they would go with the text.
            holders::failed(target, self.disk.take_failures(), cx);
        }
        Unsaved::new(open, self.disk)
    }

    /// Find out how the text stands to the disk now, and what follows from that for
    /// the path. Returns the text of the disk that is to go in, if there is one.
    pub(super) fn settle(
        &mut self,
        open: &Open,
        cx: &mut Context<Surface>,
    ) -> Option<(OnDisk, Reading)> {
        let asked = self.asked();
        let arriving = self.weigh(open.text());
        if asked != self.asked() {
            cx.notify();
        }
        if self.question.is_none() {
            // It is about a question that is over.
            self.not_kept = None;
        }
        if let Some(target) = self.target.clone() {
            // First, as they are lost with the view.
            holders::failed(&target, self.disk.take_failures(), cx);
            if !self.is_unsaved {
                (self.stored, self.unstored, self.not_stored) = (None, None, None);
                holders::let_go(&target, cx.entity_id(), cx);
            } else if self.is_holder(cx) {
                self.store_soon(open, cx);
            }
        }
        self.go_on_choosing(open.text(), cx);
        arriving
    }

    /// Have the files looked through that gave way to a saved one, as this one is read
    /// again anyway.
    pub(super) fn look(&self, cx: &App) {
        if let Some(target) = &self.target {
            holders::ask_for_look(target, cx);
        }
    }

    fn is_holder(&self, cx: &Context<Surface>) -> bool {
        let target = self.target.as_ref();
        target.is_some_and(|target| holders::is_held_by(target, cx.entity_id(), cx))
    }

    fn weigh(&mut self, text: &Text) -> Option<(OnDisk, Reading)> {
        let stand = self.disk.weigh(text);
        self.is_unsaved = matches!(stand, Stand::Unsaved | Stand::Ask(_));
        (self.question, self.lacks_text) = (None, false);
        match stand {
            Stand::Even | Stand::Unsaved => None,
            Stand::Show(on_disk, reading) if !on_disk.is_damaged() => Some((on_disk, reading)),
            // The signs that stand for broken bytes are never to be typed in.
            Stand::Show(..) | Stand::NoText(_) => {
                self.lacks_text = true;
                None
            }
            Stand::Ask(question) => {
                let is_chosen = self
                    .chosen()
                    .is_some_and(|kept| kept.version() == text.version());
                let arriving = match &question {
                    Question::Changed(on_disk, reading) if is_chosen => {
                        Some((on_disk.clone(), *reading))
                    }
                    _ => None,
                };
                self.question = Some(question);
                arriving
            }
        }
    }

    /// What a draft is made from: the text, and the one of the disk below it. That
    /// one is another after a save, or once the person has kept theirs.
    fn versions(&self, text: &Text) -> [u64; 2] {
        [text.version(), self.disk.shown().version()]
    }

    /// Have what is unsaved now stored, but not while somebody types without a
    /// pause.
    fn store_soon(&mut self, open: &Open, cx: &mut Context<Surface>) {
        let versions = self.versions(open.text());
        if self.stored == Some(versions) {
            self.unstored = None;
            return;
        }
        let now = cx.background_executor().now();
        if let Some(unstored) = &mut self.unstored {
            if unstored.versions != versions {
                (unstored.versions, unstored.last) = (versions, now);
            }
            return;
        }
        let timer = cx.spawn(async move |surface, cx| {
            let mut wait = SOON;
            loop {
                cx.background_executor().timer(wait).await;
                match surface.update(cx, Surface::store_if_due) {
                    Ok(Some(rest)) => wait = rest,
                    _ => return,
                }
            }
        });
        self.unstored = Some(Unstored {
            versions,
            first: now,
            last: now,
            _timer: timer,
        });
    }

    /// Store what is unsaved if it is time for that. Else this says how long it is
    /// until then.
    pub(super) fn store_if_due(
        &mut self,
        open: &Open,
        cx: &mut Context<Surface>,
    ) -> Option<Duration> {
        let Unstored { first, last, .. } = self.unstored.as_ref()?;
        let due = (*last + SOON).min(*first + AT_LATEST);
        let rest = due.saturating_duration_since(cx.background_executor().now());
        if rest.is_zero() {
            self.store(open, cx);
            return None;
        }
        Some(rest)
    }

    /// Store at once what the store does not have yet.
    pub(super) fn store_now(&mut self, open: &Open, cx: &mut Context<Surface>) {
        let is_stored = self.stored == Some(self.versions(open.text()));
        if self.is_unsaved && !is_stored {
            self.store(open, cx);
        }
    }

    /// Only the view that holds the file does this. One that has let it go can live
    /// on until the next frame, with its timer.
    fn store(&mut self, open: &Open, cx: &mut Context<Surface>) {
        self.unstored = None;
        if !self.is_holder(cx) {
            return;
        }
        // Before the draft is made: a save can end between the two. The draft is then
        // newer than it is taken for, and is written once more.
        let versions = self.versions(open.text());
        let draft = self.disk.draft(open.text(), open.selection());
        let (Some(target), Some(draft)) = (&self.target, draft) else {
            return;
        };
        let storing = holders::put(target, draft, cx);
        self.stored = Some(versions);
        cx.spawn(async move |surface, cx| {
            // Nothing comes of one that gave way to a newer one.
            if let Some(result) = storing.await {
                let _ = surface.update(cx, |surface, cx| {
                    surface.saving.was_stored(versions, result, cx);
                });
            }
        })
        .detach();
    }

    fn was_stored(
        &mut self,
        versions: [u64; 2],
        result: io::Result<()>,
        cx: &mut Context<Surface>,
    ) {
        // Else it is about a text that is saved by now, or a newer one was put.
        if self.stored == Some(versions) {
            if result.is_err() {
                self.stored = None;
            }
            self.not_stored = result.err().map(|error| error.to_string());
            cx.notify();
        }
    }

    /// Save this text, if it is unsaved and nothing has to be answered before. The
    /// save goes on to its end also if this view goes.
    pub(super) fn save(&mut self, text: &Text, cx: &mut Context<Surface>) {
        // A save that runs takes this text along.
        self.run_save(|disk| disk.save(text), cx);
    }

    /// Have the file there again with this text, as the person was told that it is
    /// gone.
    pub(super) fn save_anew(&mut self, text: &Text, cx: &mut Context<Surface>) {
        self.run_save(|disk| disk.save_anew(text), cx);
    }

    fn run_save(
        &mut self,
        begin: impl FnOnce(&mut Disk) -> Option<Save>,
        cx: &mut Context<Surface>,
    ) {
        let Some(target) = self.target.clone() else {
            return;
        };
        // First, as the save is to have it too.
        self.disk
            .accompany(|disk| holders::ticket(&target, disk.look(), cx));
        let Some(save) = begin(&mut self.disk) else {
            return;
        };
        let running = holders::save_begins(&target, cx);
        let Target { worktree, path } = target.clone();
        let ran = cx.background_executor().spawn(async move {
            let ran = save.run(&worktree, Path::new(&path));
            drop(running);
            ran
        });
        cx.spawn(async move |_, cx| {
            let ran = ran.await;
            cx.update(|cx| holders::save_ended(&target, &ran, cx));
        })
        .detach();
    }

    // ------------------------------------------------- To give up what is unsaved

    /// The text that was kept for [`Choice::UseNew`], as long as that waits.
    pub(super) fn chosen(&self) -> Option<&Text> {
        let choosing = self.choosing.as_ref()?;
        let kept = choosing.kept.as_ref()?;
        (choosing.choice == Choice::UseNew).then_some(&kept.text)
    }

    /// The new text has gone in, in the place of the one that was kept.
    pub(super) fn chosen_is_in(&mut self) {
        if let Some(choosing) = self.choosing.take_if(|one| one.choice == Choice::UseNew) {
            self.put_away = choosing.kept;
        }
    }

    /// Begin to do what the person chose, unless a choice is being done.
    pub(super) fn choose(&mut self, choice: Choice, text: &Text, cx: &mut Context<Surface>) {
        if self.choosing.is_none() {
            self.keep(choice, text.clone(), cx);
        }
    }

    /// Keep the text that is to go. Only then may it.
    fn keep(&mut self, choice: Choice, text: Text, cx: &mut Context<Surface>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        self.not_kept = None;
        cx.notify();
        let told = match shelf::keep(target, text.clone(), cx) {
            Ok(told) => told,
            Err(error) => {
                (self.choosing, self.not_kept) = (None, Some(error.to_string()));
                return;
            }
        };
        let keeping = cx.spawn(async move |surface, cx| {
            let Ok(result) = told.await else {
                return;
            };
            let _ = surface.update(cx, |surface, cx| {
                surface.saving.was_kept(text, result);
                cx.notify();
                surface.settle(cx);
            });
        });
        self.choosing = Some(Choosing {
            choice,
            kept: None,
            _keeping: keeping,
        });
    }

    fn was_kept(&mut self, text: Text, result: io::Result<Kept>) {
        match result {
            Ok(kept) => {
                if let Some(choosing) = &mut self.choosing {
                    choosing.kept = Some(PutAway { text, kept });
                }
            }
            Err(error) => {
                (self.choosing, self.not_kept) = (None, Some(error.to_string()));
            }
        }
    }

    /// See what is to be done about a choice whose text is kept.
    fn go_on_choosing(&mut self, text: &Text, cx: &mut Context<Surface>) {
        let Some(Choosing {
            choice,
            kept: Some(kept),
            ..
        }) = &self.choosing
        else {
            return;
        };
        let (choice, is_theirs) = (*choice, kept.text.version() == text.version());
        match (choice, self.asked()) {
            // It goes in once it is prepared.
            (Choice::UseNew, Some(Asked::Changed(_))) if is_theirs => return,
            (Choice::Discard, Some(Asked::Gone | Asked::Unreadable))
                if is_theirs && self.is_holder(cx) =>
            {
                self.choosing = None;
                if let Some(target) = &self.target {
                    holders::let_go(target, cx.entity_id(), cx);
                }
                return cx.emit(SurfaceEvent::GivenUp);
            }
            _ => {}
        }
        // Either they have typed on, or there is nothing to choose any more.
        if let Some(kept) = self.choosing.take().and_then(|choosing| choosing.kept) {
            shelf::forget(kept.kept, cx).detach();
        }
        cx.notify();
        if choice == Choice::UseNew && matches!(self.asked(), Some(Asked::Changed(_))) {
            self.keep(choice, text.clone(), cx);
        }
    }

    /// The person has read where the text is that they gave up. It stays there.
    pub(super) fn close_put_away(&mut self, cx: &mut Context<Surface>) {
        self.put_away = None;
        cx.notify();
    }

    pub(super) fn put_away(&self) -> Option<&Text> {
        self.put_away.as_ref().map(|put_away| &put_away.text)
    }

    /// What was said about the last press of Undo is over with the next key.
    pub(super) fn forget_unmade(&mut self, cx: &mut Context<Surface>) {
        if mem::take(&mut self.unmade).is_some() {
            cx.notify();
        }
    }
}

impl Code {
    /// A file of the open worktree was saved here. Not every system tells of what
    /// is written in it.
    pub(super) fn saved(&mut self, at: Instant, cx: &mut Context<Self>) {
        if let Some(open) = self.open.as_mut() {
            open.watched.turn.changed(at);
            self.start_read_if_stale(cx);
        }
    }
}
