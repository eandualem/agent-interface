use super::TeamAgentAction;
use crate::desktop::{
    profile_reads::tests::leave_two_workers,
    tests::{FakeCore, FakeReply},
};
use futures::executor::block_on;
use std::{sync::mpsc, time::Duration};

/// Two slow answers must not hold up a layout save or any other work that
/// waits for one of GPUI's workers, also on a machine with two processors.
pub(super) fn two_slow_requests<T: 'static>(
    verb: &str,
    dispatch: impl Fn(&gpui::BackgroundExecutor, &FakeCore, &str) -> gpui::Task<T>,
) -> [T; 2] {
    let platform = gpui_linux::linux_platform(gpui::WindowingModes::HEADLESS);
    let executor = platform.background_executor();
    let core = FakeCore::start("slow");
    let _parked = leave_two_workers(&executor);

    let asked = ["one", "two"].map(|name| {
        let held = core.enqueue_held(
            "POST",
            &format!("/api/agents/{name}/{verb}"),
            FakeReply::refused(409, "conflict", "A restart is under way."),
        );
        let answer = dispatch(&executor, &core, name);
        held.wait_arrived();
        (held, answer)
    });
    let (probe, ran) = mpsc::channel();
    executor
        .spawn(async move {
            let _ = probe.send(());
        })
        .detach();
    let progress = ran.recv_timeout(Duration::from_secs(2)).is_ok();

    let answers = asked.map(|(held, answer)| {
        held.release();
        block_on(answer)
    });
    assert!(progress, "two requests to {verb} held every GPUI worker");
    answers
}

fn leaves_workers_free(action: TeamAgentAction, verb: &str) {
    let answers = two_slow_requests(verb, |executor, core, name| {
        action.dispatch("list", executor, core.connection(), name.into(), None)
    });
    for (outcome, _) in answers {
        assert_eq!(outcome.text, "A restart is under way.");
    }
}

#[test]
fn two_slow_stops_leave_linux_workers_available() {
    leaves_workers_free(TeamAgentAction::Stop, "stop");
}

#[test]
fn two_slow_restarts_leave_linux_workers_available() {
    leaves_workers_free(TeamAgentAction::Restart { resume: true }, "restart");
}
