use super::TeamAgentAction;
use crate::desktop::{
    profile_reads::tests::leave_two_workers,
    tests::{FakeCore, FakeReply},
};
use futures::executor::block_on;
use std::{sync::mpsc, time::Duration};

/// [`two_slow_answers`] to a POST of `verb` for an agent.
pub(super) fn two_slow_requests<T: 'static>(
    verb: &str,
    dispatch: impl Fn(&gpui::BackgroundExecutor, &FakeCore, &str) -> gpui::Task<T>,
) -> [T; 2] {
    let path = |name: &str| format!("/api/agents/{name}/{verb}");
    two_slow_answers("POST", path, dispatch)
}

/// Two slow answers must not hold up a layout save or any other work that
/// waits for one of GPUI's workers, also on a machine with two processors.
/// `path` is the one that `dispatch` asks for an agent, by its name.
pub(in crate::desktop) fn two_slow_answers<T: 'static>(
    method: &str,
    path: impl Fn(&str) -> String,
    dispatch: impl Fn(&gpui::BackgroundExecutor, &FakeCore, &str) -> gpui::Task<T>,
) -> [T; 2] {
    let platform = gpui_linux::linux_platform(gpui::WindowingModes::HEADLESS);
    let executor = platform.background_executor();
    let core = FakeCore::start("slow");
    let _parked = leave_two_workers(&executor);

    let asked = ["one", "two"].map(|name| {
        let held = core.enqueue_held(
            method,
            &path(name),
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
    assert!(
        progress,
        "two requests held every GPUI worker: {method} {}",
        path("one")
    );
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
