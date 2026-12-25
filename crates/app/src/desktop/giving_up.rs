//! What the app started at Core for a person to finish, given up once nobody
//! is left to finish it: a join, an account's sign-in, a sign-in to Pro.
//!
//! Each is cancelled once, whoever finds that out first, and quitting waits a
//! moment for it. What quitting waits for is counted by [`Held`]; the answer
//! to a start is claimed through its [`Reply`]; and what is open as the app
//! quits is given up by its owner ([`on_quit`]).

use gpui::{App, Context, Global};
use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

/// How long quitting waits, for everything together.
const LIMIT: Duration = Duration::from_secs(3);

static HELD: AtomicUsize = AtomicUsize::new(0);

/// Something quitting waits for: from before it is sent until this drops.
pub(super) struct Held(());

impl Held {
    pub fn hold() -> Self {
        HELD.fetch_add(1, Ordering::AcqRel);
        Self(())
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        HELD.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Wait, at most `limit`, until nothing is held.
fn settle(limit: Duration) {
    let deadline = Instant::now() + limit;
    while HELD.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Wait as quitting does, for the real try.
#[cfg(test)]
pub(super) fn settle_for_try() {
    settle(Duration::from_secs(60));
}

/// Asks Core to cancel what it started.
pub(super) type Cancel = Box<dyn FnOnce() + Send>;

/// Run `cancel` on a thread of its own, which quitting waits for.
pub(super) fn cancel_in_background(cancel: impl FnOnce() + Send + 'static) {
    run(Held::hold(), cancel);
}

fn run(held: Held, cancel: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        cancel();
        drop(held);
    });
}

/// Where the answer to one start is. Every way on goes through its lock, so
/// what Core started is cancelled once or taken over, never both or neither.
/// What is held moves along, so quitting never sees a gap between an answer
/// and its cancel.
enum Slot {
    /// Core has not answered.
    Asked(Held),
    /// Given up before Core answered: the thread that asked cancels it.
    GivenUp(Held),
    /// Core answered, and nobody has taken it yet. It has no cancel where
    /// nothing was started, or nothing that is ours to cancel.
    There(Held, Option<Cancel>),
    /// Taken over, or its cancel is on its way.
    Over,
}

/// The answer to one start, shared by the thread that asks Core and the
/// interface.
#[derive(Clone)]
pub(super) struct Reply(Arc<Mutex<Slot>>);

impl Reply {
    /// Made before the start is sent.
    pub fn asked() -> Self {
        Self(Arc::new(Mutex::new(Slot::Asked(Held::hold()))))
    }

    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Core answered: said by the thread that asked, before the interface
    /// hears of it. Given up meanwhile, it is cancelled here and now.
    pub fn answered(&self, cancel: Option<Cancel>) {
        let mut slot = self.slot();
        match std::mem::replace(&mut *slot, Slot::Over) {
            Slot::Asked(held) => *slot = Slot::There(held, cancel),
            Slot::GivenUp(held) => {
                drop(slot);
                if let Some(cancel) = cancel {
                    cancel();
                }
                drop(held);
            }
            slot_now => *slot = slot_now,
        }
    }

    /// Take the answer over. False once it was given up: then it is
    /// cancelled, and nothing may come of it.
    pub fn take(&self) -> bool {
        let mut slot = self.slot();
        let there = matches!(*slot, Slot::There(..));
        if there {
            *slot = Slot::Over;
        }
        there
    }

    /// Nobody is left to take the answer. Does nothing once it was taken.
    pub fn give_up(&self) {
        let mut slot = self.slot();
        match std::mem::replace(&mut *slot, Slot::Over) {
            Slot::Asked(held) => *slot = Slot::GivenUp(held),
            Slot::There(held, Some(cancel)) => run(held, cancel),
            Slot::There(_, None) => {}
            slot_now => *slot = slot_now,
        }
    }
}

/// Something that gives up what it started as the app quits.
struct Owner {
    alive: Box<dyn Fn() -> bool>,
    give_up: Box<dyn Fn(&mut App)>,
}

#[derive(Default)]
struct Owners(Vec<Owner>);

impl Global for Owners {}

/// Have `give_up` run as the app quits, while this entity lives. All owners
/// give up before quitting waits, once, for what that and everything before it
/// started. No interface runs any more then: `give_up` can only hand work to
/// threads that already run or that it starts.
pub(super) fn on_quit<T: 'static>(cx: &mut Context<T>, give_up: fn(&mut T)) {
    let (owner, checked) = (cx.weak_entity(), cx.weak_entity());
    if !cx.has_global::<Owners>() {
        cx.set_global(Owners::default());
        let app: &App = cx;
        app.on_app_quit(|cx| {
            let owners = std::mem::take(&mut cx.global_mut::<Owners>().0);
            for owner in owners {
                (owner.give_up)(cx);
            }
            settle(LIMIT);
            std::future::ready(())
        })
        .detach();
    }
    let owners = &mut cx.global_mut::<Owners>().0;
    owners.retain(|owner| (owner.alive)());
    owners.push(Owner {
        alive: Box::new(move || checked.upgrade().is_some()),
        give_up: Box::new(move |cx| {
            let _ = owner.update(cx, |owner, _| give_up(owner));
        }),
    });
}

#[cfg(test)]
mod tests;
