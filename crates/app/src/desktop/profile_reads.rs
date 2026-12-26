//! Run automatic Core reads off GPUI's shared executor. Only the limit is
//! shared across handshakes. Each read keeps its own verified connection.

use agent_interface_roster::profiles::Connection;
use futures::channel::oneshot;
use std::{
    collections::{HashMap, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, LazyLock, Mutex},
    thread,
    time::Duration,
};

#[derive(Default)]
struct Reads {
    queued: VecDeque<Box<dyn FnOnce() + Send>>,
    wake: Arc<Condvar>,
    workers: usize,
    idle: usize,
}

static PROFILES: LazyLock<Mutex<HashMap<String, Reads>>> = LazyLock::new(Mutex::default);

/// Drop the receiver to abandon a queued read. A closed channel means the
/// read failed, including when the OS could not start the worker it needed.
pub(super) fn read<T: Send + 'static>(
    connection: &Connection,
    work: impl FnOnce() -> T + Send + 'static,
) -> oneshot::Receiver<T> {
    let profile = &connection.identity().profile_id;
    let (reply, result) = oneshot::channel();
    let mut profiles = PROFILES.lock().unwrap();
    let reads = profiles.entry(profile.clone()).or_default();
    if reads.workers < 2 && reads.idle <= reads.queued.len() {
        let id = profile.clone();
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
            return result;
        }
        reads.workers += 1;
    }
    reads.queued.push_back(Box::new(move || {
        if !reply.is_canceled() {
            let _ = reply.send(work());
        }
    }));
    reads.wake.notify_one();
    result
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
mod tests;
