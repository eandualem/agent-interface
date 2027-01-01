//! A tmux that comes after the check of the computer, in a folder that wasn't
//! there then, as Homebrew's: what first run sends next finds it.

use super::{
    keys::{fill_by_keys, press, tabs},
    *,
};
use crate::desktop::profile_join;

/// What Core says where it finds no tmux.
const NO_TMUX: &str = "tmux is not on PATH. Install tmux 3.4 or later and try again.";

/// Stands for tmux: no computer that runs this has a program of the name.
const TOOL: &str = "first-run-test-tmux";

impl Machine {
    /// Core stops as 0.5.5 does without a tmux, until its PATH has [`TOOL`].
    fn lacks_a_tmux(&self) {
        let line = json!({
            "schema_version": 4, "request_id": "__ID__", "seq": 2, "type": "result",
            "action": "__ACTION__", "status": "action_required", "code": "runtime_missing",
            "message": NO_TMUX, "data": {}, "completed_steps": [], "retry": "same_request",
        });
        self.write("refusal", &format!("{line}\n"));
        self.write("needs", TOOL);
    }

    /// It comes, in one of the usual folders. That one is made only now, so no
    /// check before saw it.
    fn a_tmux_comes(&self) {
        let folder = self.dir.path().join("home/.local/bin");
        assert!(!folder.exists());
        std::fs::create_dir_all(&folder).unwrap();
        write_test_script(&folder, TOOL, "#!/bin/sh\n");
    }

    /// What Core stopped for want of it, and its words.
    fn stopped(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("refused"))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let line: Value = serde_json::from_str(line).unwrap();
                let said = |key: &str| line[key].as_str().unwrap().to_owned();
                format!("{}: {}", said("action"), said("message"))
            })
            .collect()
    }
}

fn stopped(action: &str) -> [String; 1] {
    [format!("{action}: {NO_TMUX}")]
}

#[gpui::test]
fn a_new_profile_is_set_up_with_a_tmux_that_came_since(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[]);
    machine.lacks_a_tmux();
    let made = ("completed", "initialized", "none");
    let data = json!({"profile": {"profile_id": "profile-team"}});
    machine.answers("initialize", 0, made, &data);
    machine.lists_after("initialize", &[machine.team(Some(true))]);
    let (_view, _bound, cx) = alone(&machine, None, cx);
    click("first-new", cx);
    click("profile-flow-continue", cx);
    assert_eq!(machine.stopped(), stopped("initialize"));
    assert_eq!(Settings::current().setup_profile, None);

    machine.a_tmux_comes();
    // Try again.
    click("profile-flow-continue", cx);
    assert_eq!(machine.actions(), ["initialize"; 2]);
    assert_eq!(
        Settings::current().setup_profile.as_deref(),
        Some("profile-team"),
        "{:?}",
        machine.stopped()
    );
}

/// A join stopped for want of a tmux is given up, by Back or else Cancel, and one
/// begun anew once there is one.
fn a_join_begun_anew_goes_through(back: bool, cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lacks_a_tmux();
    machine.joins(true, &[machine.team(Some(false))]);
    let given_up = ("completed", "join_cancelled", "new_request");
    let data = json!({"cancelled_request_id": "__ID__", "can_start_new_request": true});
    machine.answers("cancel_join_profile", 0, given_up, &data);
    let (_view, bound, cx) = alone(&machine, None, cx);
    let folder = machine.dir.path().join("work");
    fill_by_keys(&folder, cx);
    press("enter", cx);
    assert_eq!(machine.stopped(), stopped("join_profile"));

    machine.a_tmux_comes();
    // Past Try again to Cancel, and on past the reason's Copy to Back.
    tabs(if back { 4 } else { 2 }, cx);
    press("enter", cx);
    if back {
        assert_asked(cx);
        fill_by_keys(&folder, cx);
    } else {
        // Start again. The folder is still there.
        press("enter", cx);
        assert!(shows("join-folder", cx));
        cx.simulate_input(&"e".repeat(400));
    }
    press("enter", cx);
    let sent = ["join_profile", "cancel_join_profile", "join_profile"];
    assert_eq!(machine.actions(), sent);
    assert_eq!(*bound.borrow(), ["profile-team"], "{:?}", machine.stopped());
}

#[gpui::test]
fn a_join_cancelled_and_begun_anew_finds_a_tmux_that_came_since(cx: &mut TestAppContext) {
    a_join_begun_anew_goes_through(false, cx);
}

#[gpui::test]
fn a_join_left_with_back_and_begun_anew_finds_a_tmux_that_came_since(cx: &mut TestAppContext) {
    a_join_begun_anew_goes_through(true, cx);
}

/// The join's page can read the PATH anew, so its join goes through; first run
/// then starts the service with the PATH of its own check.
#[gpui::test]
fn the_service_of_a_joined_profile_is_started_with_a_tmux_that_came_since(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lacks_a_tmux();
    machine.starts(&[machine.team(Some(false))]);
    let (view, bound, cx) = alone(&machine, None, cx);
    assert_asked(cx);

    machine.a_tmux_comes();
    let joined = profile_join::Joined {
        profile: Some("profile-team".into()),
        name: "team".into(),
        stay: false,
    };
    view.update(cx, |view, cx| view.has_joined(&joined, cx));
    settle(cx);
    assert_eq!(machine.actions(), ["start_service"]);
    let service = view.read_with(cx, |view, _| view.service.clone());
    assert_eq!(*bound.borrow(), ["profile-team"], "{service:?}");
}
