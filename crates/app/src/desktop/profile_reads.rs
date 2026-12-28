//! Run automatic Core reads off GPUI's shared executor. Only the limit is
//! shared across handshakes. Each read keeps its own verified connection.
//! Chat also uses `read` for automatically retried read markers and worktree
//! registration so detached waiters can finish these writes after chat closes.
//!
//! GPUI tests drain a simulated executor and advance its clock. In test
//! builds that executor runs the same jobs, including cancellation checks.
//! The Linux regressions submit directly to the production queue.

use agent_interface_roster::profiles::Connection;
use futures::channel::oneshot;
use std::{
    collections::{HashMap, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, LazyLock, Mutex},
    thread,
    time::Duration,
};

const READERS_PER_PROFILE: usize = 4;

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Reads {
    queued: VecDeque<Job>,
    wake: Arc<Condvar>,
    workers: usize,
    idle: usize,
}

static PROFILES: LazyLock<Mutex<HashMap<String, Reads>>> = LazyLock::new(Mutex::default);

/// Drop the receiver to abandon a queued read. A closed channel means the
/// read failed, including when the OS could not start the worker it needed.
pub(super) fn read<T: Send + 'static>(
    executor: &gpui::BackgroundExecutor,
    connection: &Connection,
    work: impl FnOnce() -> T + Send + 'static,
) -> oneshot::Receiver<T> {
    by_id(executor, &connection.identity().profile_id, work)
}

/// Whether a read is still waited for, for the requests it makes to stop at.
pub(super) type Live<'a> = &'a (dyn Fn() -> bool + Sync);

/// As [`owned`], for a read that can take long: dropping the receiver also
/// ends the request under way, so its reader is free for the next read.
pub(super) fn owned_while<V: 'static, T: Send + 'static>(
    cx: &gpui::Context<V>,
    connection: &Connection,
    work: impl FnOnce(Live<'_>) -> T + Send + 'static,
) -> oneshot::Receiver<T> {
    dispatch(
        cx.background_executor(),
        &connection.identity().profile_id,
        Some(cx.weak_entity().into()),
        work,
    )
}

/// A detached waiter can outlive its view. Check the weak handle without
/// keeping the view alive or accessing its state on the worker.
pub(super) fn owned<V: 'static, T: Send + 'static>(
    cx: &gpui::Context<V>,
    connection: &Connection,
    work: impl FnOnce() -> T + Send + 'static,
) -> oneshot::Receiver<T> {
    dispatch(
        cx.background_executor(),
        &connection.identity().profile_id,
        Some(cx.weak_entity().into()),
        |_| work(),
    )
}

/// Machine queries carry the profile ID even without a profile connection.
pub(super) fn by_id<T: Send + 'static>(
    executor: &gpui::BackgroundExecutor,
    profile: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> oneshot::Receiver<T> {
    dispatch(executor, profile, None, |_| work())
}

fn dispatch<T: Send + 'static>(
    executor: &gpui::BackgroundExecutor,
    profile: &str,
    owner: Option<gpui::AnyWeakEntity>,
    work: impl FnOnce(Live<'_>) -> T + Send + 'static,
) -> oneshot::Receiver<T> {
    let (job, result) = job(owner, work);
    if cfg!(test) {
        executor.spawn(async move { job() }).detach();
    } else {
        submit(profile, job);
    }
    result
}

fn job<T: Send + 'static>(
    owner: Option<gpui::AnyWeakEntity>,
    work: impl FnOnce(Live<'_>) -> T + Send + 'static,
) -> (Job, oneshot::Receiver<T>) {
    let (reply, result) = oneshot::channel();
    let run = move || {
        let live =
            || !reply.is_canceled() && owner.as_ref().is_none_or(|owner| owner.is_upgradable());
        if live() {
            let read = work(&live);
            let _ = reply.send(read);
        }
    };
    (Box::new(run), result)
}

fn submit(profile: &str, job: Job) {
    let mut profiles = PROFILES.lock().unwrap();
    let reads = profiles.entry(profile.to_owned()).or_default();
    if reads.workers < READERS_PER_PROFILE && reads.idle <= reads.queued.len() {
        let id = profile.to_owned();
        let wake = reads.wake.clone();
        if let Err(error) = thread::Builder::new()
            .name("profile-read".into())
            .spawn(move || worker(id, wake))
        {
            if reads.workers == 0 {
                profiles.remove(profile);
            }
            drop(profiles);
            tracing::warn!(%error, "Could not start a profile reader");
            return;
        }
        reads.workers += 1;
    }
    reads.queued.push_back(job);
    reads.wake.notify_one();
}

fn worker(profile: String, wake: Arc<Condvar>) {
    loop {
        let mut profiles = PROFILES.lock().unwrap();
        profiles.get_mut(&profile).unwrap().idle += 1;
        let (mut profiles, _) = wake
            .wait_timeout_while(profiles, Duration::from_secs(60), |profiles| {
                profiles[&profile].queued.is_empty()
            })
            .unwrap();
        let reads = profiles.get_mut(&profile).unwrap();
        reads.idle -= 1;
        let Some(job) = reads.queued.pop_front() else {
            // Retire under the same lock as submission. A read racing the
            // timeout must either find a worker or start a new one.
            reads.workers -= 1;
            if reads.workers == 0 {
                profiles.remove(&profile);
            }
            return;
        };
        drop(profiles);
        // A panicking read loses its reply, never the worker or the queue.
        let _ = catch_unwind(AssertUnwindSafe(job));
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(super) mod tests;
