//! The end of the app. All that is unsaved is stored before it, so nobody is asked
//! what is to become of it: it is there again after the next start.

use std::{
    io,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use gpui::App;

use super::{holders, left, store::Store};

/// How many saves run, also of files that were left. To wait for them takes no step
/// on the thread that waits.
#[derive(Default)]
pub(super) struct Saves {
    running: Mutex<usize>,
    ended: Condvar,
}

/// A save that runs, until this is dropped.
pub(super) struct Running(Arc<Saves>);

impl Saves {
    pub(super) fn begin(self: &Arc<Self>) -> Running {
        *self.lock() += 1;
        Running(self.clone())
    }

    fn lock(&self) -> MutexGuard<'_, usize> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_running(&self) -> bool {
        *self.lock() > 0
    }

    /// Wait until none runs, but not longer than this.
    fn wait(&self, at_most: Duration) {
        let running = self.lock();
        drop(
            self.ended
                .wait_timeout_while(running, at_most, |running| *running > 0),
        );
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        *self.0.lock() -= 1;
        self.0.ended.notify_all();
    }
}

/// Goes up with each change that somebody makes in a file, so that one made after
/// [`store_unsaved`] is noticed.
pub(in crate::desktop) fn edit_generation(cx: &App) -> u64 {
    holders::typed(cx)
}

/// All that is unsaved is on its way to the disk.
pub(in crate::desktop) struct Storing {
    /// `None` if there never was anything to store.
    store: io::Result<Option<Arc<Store>>>,
}

impl Storing {
    /// Wait until the disk has it, but not longer than this. In the background.
    pub(in crate::desktop) fn wait(self, at_most: Duration) -> io::Result<()> {
        self.store?.map_or(Ok(()), |store| store.wait(at_most))
    }
}

/// Store all that is unsaved, and once more what could not be stored before.
pub(in crate::desktop) fn store_unsaved(cx: &mut App) -> Storing {
    let held = holders::held(cx);
    for target in &held {
        match holders::view(target, cx) {
            Some(view) => view.update(cx, |view, cx| view.store_now(cx)),
            None => left::settle(target, cx),
        }
    }
    let store = if held.is_empty() {
        Ok(holders::opened_store(cx))
    } else {
        holders::store(cx).map(Some)
    };
    if let Ok(Some(store)) = &store {
        store.retry();
    }
    Storing { store }
}

/// Somebody has typed in a file and left it, and it is to be stored in this folder.
#[cfg(test)]
pub(in crate::desktop) fn leave_unsaved_for_test(folder: std::path::PathBuf, cx: &mut App) {
    use agent_interface_code_text::unsaved::Draft;

    holders::use_store(Store::new(folder).unwrap(), cx);
    let draft = Draft::from_bytes(b"code-text draft 1\n0 0 1 0\nx").unwrap();
    let target = super::Target {
        worktree: "/w".into(),
        path: "a".to_owned(),
    };
    holders::pass_to(&target, Some(holders::Holder::Left(draft.into())), cx);
}

/// The app ends now, whatever comes of this: wait for the saves that run with the last
/// look at what others wrote into the files they replaced, and until all else is stored,
/// for each of the two not longer than this. It runs on the thread of the interface,
/// where the end of a save is dealt with too. So what a save has left unsaved is looked
/// at from here, once it has ended.
pub(in crate::desktop) fn finish_saves(at_most: Duration, cx: &mut App) {
    let Some(saves) = holders::saves(cx) else {
        return;
    };
    let began = Instant::now();
    // Asked first: one that ends right after this is looked at all the same.
    let is_saving = saves.is_running();
    let mut storing = store_unsaved(cx);
    if is_saving {
        saves.wait(at_most);
        storing = store_unsaved(cx);
    }
    // Only now the last files have given way. The app ends before a view that is open
    // goes, so nothing else asks for its last look.
    if let Some(looks) = holders::opened_looks(cx) {
        looks.ask_all();
        if !looks.wait(at_most.saturating_sub(began.elapsed())) {
            tracing::warn!(
                event = "code_looks_not_done",
                "What others wrote into replaced files was not looked for to the end"
            );
        }
    }
    if let Err(error) = storing.wait(at_most) {
        tracing::warn!(event = "code_drafts_not_stored", error_kind = ?error.kind(), "Unsaved code was not stored before the end");
    }
}
