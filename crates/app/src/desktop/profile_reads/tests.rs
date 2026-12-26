use crate::desktop::tests::{FakeCore, FakeReply};
use futures::executor::block_on;
use serde_json::json;
use std::{sync::mpsc, thread, time::Duration};

const JOIN: &str = "/api/profile/join-requests";
const COMMAND: &str = "/api/command-requests?state=open";

fn read<T: Send + 'static>(
    connection: &agent_interface_roster::profiles::Connection,
    work: impl FnOnce() -> T + Send + 'static,
) -> futures::channel::oneshot::Receiver<T> {
    let (job, result) = super::job(None, work);
    super::submit(&connection.identity().profile_id, job);
    result
}

/// Leave the same two GPUI workers available on larger Linux machines, until
/// what this returns is dropped.
pub(in crate::desktop) fn leave_two_workers(
    executor: &gpui::BackgroundExecutor,
) -> Vec<mpsc::Sender<()>> {
    (2..thread::available_parallelism().unwrap().get())
        .map(|_| {
            let (ready, started) = mpsc::channel();
            let (release, wait) = mpsc::channel::<()>();
            executor
                .spawn(async move {
                    let _ = ready.send(());
                    let _ = wait.recv_timeout(Duration::from_secs(10));
                })
                .detach();
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            release
        })
        .collect()
}

#[test]
fn silent_profile_leaves_linux_workers_and_other_profiles_available() {
    let platform = gpui_linux::linux_platform(gpui::WindowingModes::HEADLESS);
    let executor = platform.background_executor();
    let quiet = FakeCore::start("quiet");
    let live = FakeCore::start("live");
    let empty = || FakeReply::ok(json!({"requests": []}));
    live.route("GET", JOIN, empty());
    let command = quiet.enqueue_held("GET", COMMAND, FakeReply::ok(json!({"items": []})));

    let parked = leave_two_workers(&executor);

    let c = quiet.connection();
    let commands = read(&quiet.connection(), move || c.command_requests());
    command.wait_arrived();
    let mut joins = Vec::new();
    for _ in 1..super::READERS_PER_PROFILE {
        let held = quiet.enqueue_held("GET", JOIN, empty());
        let c = quiet.connection();
        let result = read(&quiet.connection(), move || c.join_requests());
        held.wait_arrived();
        joins.push((held, result));
    }

    let (probe, ran) = mpsc::channel();
    executor
        .spawn(async move {
            let _ = probe.send(());
        })
        .detach();
    let (sent, answered) = mpsc::channel();
    let c = live.connection();
    let healthy = read(&live.connection(), move || {
        let _ = sent.send(c.join_requests().is_ok());
    });
    let progress = ran.recv_timeout(Duration::from_secs(2)).is_ok();
    let listed = answered.recv_timeout(Duration::from_secs(1)).ok();

    // A new handshake for the same profile still has to wait. Close that
    // reader and let the following job show that the queue has drained.
    let fresh = quiet.profile().connect().unwrap();
    let (sent, started) = mpsc::channel();
    let abandoned = read(&fresh, move || sent.send(()));
    assert_eq!(
        started.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    drop(abandoned);
    let drained = read(&fresh, || ());
    command.release();
    block_on(drained).unwrap();
    assert_eq!(started.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    drop(parked);
    for (held, result) in joins {
        held.release();
        assert!(block_on(result).unwrap().unwrap().is_empty());
    }
    assert!(block_on(commands).unwrap().unwrap().is_empty());
    block_on(healthy).unwrap();
    assert!(
        progress && listed == Some(true),
        "while Core was silent, GPUI ran={progress}, healthy profile answered={listed:?}"
    );
}
