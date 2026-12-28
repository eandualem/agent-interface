//! The app opened, or already open, while the profile's home moves: it says so,
//! and comes back by itself.

use super::*;
use std::time::Duration;

fn moving() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../../roster/src/profiles/home_move/fixtures/error-home-moving-pause.json"
    ))
    .unwrap()
}

fn following() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../../roster/src/profiles/home_move/fixtures/error-home-moving.json"
    ))
    .unwrap()
}

fn answer(machine: &Machine, status: u16, body: &Value) {
    let reply = FakeReply::json(status, body);
    machine.team.route("GET", "/api/profile", reply);
}

/// How often `profiles show` was asked.
fn lookups(machine: &Machine) -> usize {
    std::fs::read_to_string(machine.dir.path().join("lookups"))
        .unwrap()
        .lines()
        .count()
}

fn open(
    machine: &Machine,
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, WindowHandle<Browser>, VisualTestContext) {
    let profile = Some(machine.team.profile_id());
    let spaces = [("Garden", profile, true), ("Park", profile, true)];
    let client = machine.probe().client().unwrap().with_test_machine_id(None);
    // Counted from here: the probe looks a served profile up by itself.
    machine.write("lookups", "");
    let library = tempfile::tempdir().unwrap();
    crate::desktop::scenarios::seed_library(library.path(), &spaces);
    let source = Err("no standalone tmux source".into());
    let (window, mut vcx) = open_browser(Some(library.path().into()), source, Some(client), cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.profile_failure().is_some()
    });
    settle(&mut vcx);
    (library, window, vcx)
}

/// What the page in the panes' place says.
fn said(window: WindowHandle<Browser>, cx: &mut VisualTestContext) -> (String, String) {
    window
        .read_with(cx, |browser, _| {
            let space = browser.layout.as_ref().unwrap().model().workspace();
            let away = browser.workspace_profiles.away(space.unwrap());
            crate::desktop::home_away::words(away.expect("the page is about the home"))
        })
        .unwrap()
}

fn later(seconds: u64, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(seconds));
    settle(cx);
}

/// The old home's whole way: paused with the move, then without it, stopped,
/// back, stopped once more, and served again. The person presses nothing.
#[gpui::test]
fn an_app_opened_in_the_pause_comes_back_by_itself(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let entry = machine.team(Some(true));
    machine.lists(std::slice::from_ref(&entry));
    answer(&machine, 503, &moving());
    let (_library, window, mut vcx) = open(&machine, cx);
    assert_eq!(
        said(window, &mut vcx).0,
        "This profile\u{2019}s home is moving to desktop."
    );
    // Both workspaces are on it, and one lookup is enough for them.
    assert_eq!(lookups(&machine), 1);
    assert!(!shows("retry-profile", &mut vcx) && shows("change-profile", &mut vcx));

    answer(&machine, 503, &following());
    later(9, &mut vcx);
    assert_eq!(lookups(&machine), 1);
    later(2, &mut vcx);
    assert_eq!(lookups(&machine), 2);
    let said_by_core = "The profile's home is moving to another machine: try again in 30 s";
    assert_eq!(said(window, &mut vcx).1, said_by_core);

    let stop = |machine: &Machine| std::fs::remove_file(machine.dir.path().join("list")).unwrap();
    stop(&machine);
    // Asked 30 seconds later as Core said, then every two while it is stopped.
    later(30, &mut vcx);
    assert_eq!(lookups(&machine), 3);
    assert_eq!(said(window, &mut vcx).1, said_by_core);
    machine.lists(std::slice::from_ref(&entry));
    later(2, &mut vcx);
    assert_eq!(lookups(&machine), 4);
    stop(&machine);
    later(30, &mut vcx);
    assert_eq!(lookups(&machine), 5);
    assert_eq!(said(window, &mut vcx).1, said_by_core);

    machine.lists(std::slice::from_ref(&entry));
    machine.team.unroute("GET", "/api/profile");
    later(3, &mut vcx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().is_some()
    });
    window
        .read_with(&vcx, |browser, _| {
            let layout = browser.layout.as_ref().unwrap().model();
            for space in &layout.workspaces {
                assert!(browser.workspace_agents(space).is_some(), "{}", space.name);
            }
        })
        .unwrap();
    close_browser(window, &mut vcx);
}

#[gpui::test]
fn a_home_that_moved_away_is_named_and_not_asked_again(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[machine.team(Some(false))]);
    let moved = include_str!(
        "../../../../../../roster/src/profiles/home_move/fixtures/error-home-moved.json"
    );
    answer(&machine, 409, &serde_json::from_str(moved).unwrap());
    let (_library, window, mut vcx) = open(&machine, cx);
    assert_eq!(
        said(window, &mut vcx).0,
        "This profile\u{2019}s home is on studio now."
    );
    assert!(shows("retry-profile", &mut vcx));
    later(120, &mut vcx);
    assert_eq!(lookups(&machine), 1);
    close_browser(window, &mut vcx);
}

/// Listed as failed while Core settles the move, a profile is asked for again, and the
/// page goes on saying that its home moves. One locked for want of Pro is said at once
/// and asked for no more.
#[gpui::test]
fn a_profile_listed_as_failed_in_the_pause_is_waited_for_and_a_locked_one_is_not(
    cx: &mut TestAppContext,
) {
    let machine = Machine::fresh();
    machine.lists(&[machine.team(Some(true))]);
    answer(&machine, 503, &moving());
    let (_library, window, mut vcx) = open(&machine, cx);
    let not_served = |state: &str, code: Option<&str>| {
        let mut entry = json!({
            "state": state, "profile_id": machine.team.profile_id(),
            "display_name": "team", "reason": "The profile could not be started.",
        });
        if let Some(code) = code {
            entry["code"] = json!(code);
        }
        machine.lists(&[entry]);
    };
    not_served("failed", None);
    later(11, &mut vcx);
    later(2, &mut vcx);
    assert_eq!(lookups(&machine), 3);
    assert_eq!(
        said(window, &mut vcx).0,
        "This profile\u{2019}s home is moving to desktop."
    );

    not_served("inactive", Some("pro_required"));
    later(2, &mut vcx);
    window
        .read_with(&vcx, |browser, _| {
            let needs = agent_interface_roster::pro::Feature::InactiveProfile.needs_pro();
            assert_eq!(browser.profile_reason().as_deref(), Some(needs));
        })
        .unwrap();
    later(120, &mut vcx);
    assert_eq!(lookups(&machine), 4);
    close_browser(window, &mut vcx);
}

/// One line for the whole profile while an open workspace's home moves, over the
/// panes as they were, and none once it is back.
#[gpui::test]
fn an_open_workspace_says_that_its_home_moves_and_goes_on_after_it(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (_library, window, mut vcx) =
        crate::desktop::scenarios::open_bound_browser(&machine.team, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.observed())
    });
    settle(&mut vcx);
    assert!(!shows("home-away", &mut vcx));

    let mut paused = moving();
    paused["detail"]["retry_after"] = json!(1);
    let roster = json!({"items": []});
    answer(&machine, 503, &paused);
    let reply = FakeReply::json(503, &paused);
    machine.team.route("GET", "/api/agents", reply);
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.away().is_some())
    });
    settle(&mut vcx);
    assert!(shows("home-away", &mut vcx));
    window
        .read_with(&vcx, |browser, _| {
            assert!(!browser.profile_content_unavailable());
            assert!(!browser.active_agents().unwrap().not_answering());
        })
        .unwrap();

    machine.team.unroute("GET", "/api/profile");
    let reply = FakeReply::json(200, &roster);
    machine.team.route("GET", "/api/agents", reply);
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.away().is_none())
    });
    settle(&mut vcx);
    assert!(!shows("home-away", &mut vcx));
    close_browser(window, &mut vcx);
}

/// A Core that knows no moves refuses without either code: the roster and the
/// views say so themselves, as before, and there is no line.
#[gpui::test]
fn a_refusal_of_an_older_core_shows_no_line(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (_library, window, mut vcx) =
        crate::desktop::scenarios::open_bound_browser(&machine.team, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.observed())
    });
    let busy = FakeReply::refused(503, "unavailable", "Busy");
    machine.team.route("GET", "/api/profile", busy.clone());
    machine.team.route("GET", "/api/agents", busy);
    let since = machine.team.request_cursor();
    // The second read follows what came of the first.
    wait_until(&mut vcx, window, |_, _| {
        let asked = machine.team.requests().split_off(since);
        asked.iter().filter(|r| r.path == "/api/agents").count() > 1
    });
    settle(&mut vcx);
    assert!(!shows("home-away", &mut vcx));
    close_browser(window, &mut vcx);
}
