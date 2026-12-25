//! After a join in Settings on a computer that can't sandbox an agent: what it
//! lacks stands under the way on, which waits for nothing. By the commands the
//! page runs and what it draws.

use super::*;
use crate::desktop::tests::{FakeCore, FakeReply, click_unanswered, write_test_script};
use gpui::{Modifiers, VisualTestContext};
use serde_json::Value;
use std::{cell::RefCell, rc::Rc};

/// This computer: its Core, and the profile Core serves here once joined.
struct Computer {
    dir: tempfile::TempDir,
    _team: FakeCore,
    client: Client,
}

impl Computer {
    /// Core answers the question about the sandbox with `check`, or doesn't know
    /// it, and the join with `reply`.
    fn new(check: Option<Value>, (exit, reply): (i32, Value)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let team = FakeCore::start("team");
        let agents = FakeReply::ok(json!({ "items": [], "total": 0 }));
        team.route("GET", "/api/agents", agents);
        let stale = dir.path().join("cannot_confine");
        let silent = dir.path().join("silent");
        team.route_fn("GET", "/health", move |_| {
            if silent.exists() {
                return FakeReply::json(503, json!({}));
            }
            let mut health = json!({
                "healthy": true,
                "components": {"home": {"healthy": true}, "journal": {"healthy": true},
                               "service": {"healthy": true}},
                "version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
                "started": "2026-12-24T23:36:30.917857248Z",
            });
            if stale.exists() {
                health["cannot_confine"] = json!("the sandbox probe failed");
            }
            FakeReply::ok(health)
        });
        let mut entry = team.identity_json();
        entry["socket"] = json!(team.socket_path());
        entry["tmux_socket"] = json!(dir.path().join("tmux.sock"));
        entry["credential_reference"] = json!({"type": "socket"});
        entry["home"] = json!(false);
        let mut reply = reply;
        if reply["code"] == "joined" {
            reply["data"]["profile"] = entry.clone();
        }
        entry["state"] = json!("serving");
        let script = format!(
            r#"#!/bin/sh
cd '{}' || exit 9
case "$1 $2" in
  'sandbox check') echo "$1 $2" >> calls; cat sandbox.json 2>/dev/null || exit 1 ;;
  'service restart') echo "$1 $2" >> calls; [ ! -e fails ] || exit 1; rm -f cannot_confine ;;
  'profiles list') printf '{{"profiles":[%s]}}' "$(cat shown)" ;;
  'profiles show') cat shown ;;
  'setup --file')
    id=$(sed 's/.*"request_id":"\([0-9a-f]*\)".*/\1/' "$3")
    sed "s/__REQ_ID__/$id/g" reply; echo
    exit {exit}
    ;;
  *) exit 1 ;;
esac
"#,
            dir.path().display()
        );
        let core = write_test_script(dir.path(), "agent-interface", &script);
        let path = vec![("PATH".into(), "/usr/bin:/bin".into())];
        let computer = Self {
            client: Client::for_test(core, dir.path().to_path_buf(), path),
            dir,
            _team: team,
        };
        computer.write("shown", &entry);
        computer.write("reply", &reply);
        if let Some(check) = check {
            computer.write("sandbox.json", &check);
        }
        computer
    }

    fn write(&self, name: &str, body: &Value) {
        std::fs::write(self.dir.path().join(name), body.to_string()).unwrap();
    }

    /// The commands about the sandbox the page ran, in order.
    fn ran(&self) -> Vec<String> {
        let calls = std::fs::read_to_string(self.dir.path().join("calls"));
        let calls = calls.unwrap_or_default();
        calls.lines().map(str::to_owned).collect()
    }

    /// The page, after a join by code.
    fn joins<'a>(
        &self,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<Pane>, &'a mut VisualTestContext) {
        let client = self.client.clone();
        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        settle(cx);
        assert!(self.ran().is_empty(), "nothing is asked before Join");
        join_by_code(&pane, cx);
        settle(cx);
        (pane, cx)
    }
}

fn ready() -> Value {
    json!({"ready": true, "missing": [], "command": null, "then": "nothing"})
}

/// One thing is missing, and `command` adds it.
fn lacks(command: &str) -> Value {
    json!({
        "ready": false,
        "missing": [{"what": "user_namespaces", "title": "Example title", "why": "Example reason.",
                     "command": command, "needs_password": true}],
        "command": command, "then": "nothing",
    })
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.refresh().unwrap();
    }
}

fn shows(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(selector).is_some()
}

/// The profiles whose workspace the page asks for from now on.
fn opens(pane: &Entity<Pane>, cx: &mut VisualTestContext) -> Rc<RefCell<Vec<String>>> {
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    cx.update(|_, cx| {
        cx.subscribe(pane, move |_, open: &OpenWorkspace, _| {
            seen.borrow_mut().push(open.0.clone());
        })
        .detach()
    });
    opened
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(at, Modifiers::default());
    settle(cx);
}

#[gpui::test]
fn what_the_computer_lacks_stands_under_a_way_on_that_waits_for_nothing(
    cx: &mut gpui::TestAppContext,
) {
    let computer = Computer::new(Some(lacks("one")), joined_reply());
    let (pane, cx) = computer.joins(cx);
    assert_eq!(computer.ran(), ["sandbox check"]);
    let mut at = |selector| cx.debug_bounds(selector).expect(selector);
    assert!(at("join-open").bottom() <= at("join-sandbox").top());
    assert_eq!(at("join-open").left(), at("sandbox-mend").left());

    let opened = opens(&pane, cx);
    click("join-open", cx);
    assert_eq!(*opened.borrow(), ["profile-team"]);
}

#[gpui::test]
fn open_waits_while_the_service_restarts_whether_it_does_or_not(cx: &mut gpui::TestAppContext) {
    for fails in [false, true] {
        let computer = Computer::new(Some(ready()), joined_reply());
        std::fs::write(computer.dir.path().join("cannot_confine"), "").unwrap();
        if fails {
            std::fs::write(computer.dir.path().join("fails"), "").unwrap();
        }
        let (pane, cx) = computer.joins(cx);
        let opened = opens(&pane, cx);
        click_unanswered("sandbox-mend", cx);
        click_unanswered("join-open", cx);
        assert!(opened.borrow().is_empty(), "opened during the restart");
        settle(cx);
        assert_eq!(shows("sandbox-restart-failed", cx), fails);
        click("join-open", cx);
        assert_eq!(*opened.borrow(), ["profile-team"], "fails: {fails}");
    }
}

#[gpui::test]
fn open_is_ready_while_the_computer_is_checked_again(cx: &mut gpui::TestAppContext) {
    let computer = Computer::new(Some(lacks("one")), joined_reply());
    let (pane, cx) = computer.joins(cx);
    let opened = opens(&pane, cx);
    click_unanswered("sandbox-mend", cx);
    click_unanswered("join-open", cx);
    assert_eq!(*opened.borrow(), ["profile-team"]);
    assert_eq!(computer.ran(), ["sandbox check"], "not answered by then");
}

#[gpui::test]
fn the_help_after_a_join_is_the_one_a_new_profile_has(cx: &mut gpui::TestAppContext) {
    let command = "one 'two  three' && \"four\"";
    let computer = Computer::new(Some(lacks(command)), joined_reply());
    let (_pane, cx) = computer.joins(cx);
    assert!(shows("sandbox-help", cx) && shows("sandbox-missing-0", cx));
    // No start waits here, so there is none to run without a sandbox.
    assert!(!shows("without-sandbox", cx));
    click("sandbox-copy", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(command), "copied whole");
}

#[gpui::test]
fn a_computer_that_lacks_nothing_known_is_told_nothing(cx: &mut gpui::TestAppContext) {
    // Ready, a Core that doesn't know the question, and no answer to read.
    for check in [Some(ready()), None, Some(json!({"ready": "perhaps"}))] {
        let computer = Computer::new(check.clone(), joined_reply());
        let (_pane, cx) = computer.joins(cx);
        assert_eq!(computer.ran(), ["sandbox check"], "{check:?}");
        assert!(shows("join-open", cx) && !shows("join-sandbox", cx));
    }
}

#[gpui::test]
fn check_again_takes_the_help_away_once_nothing_is_missing(cx: &mut gpui::TestAppContext) {
    let computer = Computer::new(Some(lacks("one")), joined_reply());
    let (_pane, cx) = computer.joins(cx);
    click("sandbox-mend", cx);
    assert!(shows("sandbox-missing-0", cx));
    computer.write("sandbox.json", &ready());
    click("sandbox-mend", cx);
    assert_eq!(computer.ran(), ["sandbox check"; 3]);
    assert!(!shows("sandbox-help", cx) && shows("join-open", cx));
}

#[gpui::test]
fn a_service_that_has_not_looked_since_is_restarted_from_the_page(cx: &mut gpui::TestAppContext) {
    let computer = Computer::new(Some(ready()), joined_reply());
    std::fs::write(computer.dir.path().join("cannot_confine"), "").unwrap();
    let (_pane, cx) = computer.joins(cx);
    assert!(shows("sandbox-restart", cx) && shows("join-open", cx));
    click("sandbox-mend", cx);
    let ran = ["sandbox check", "service restart", "sandbox check"];
    assert_eq!(computer.ran(), ran);
    assert!(!shows("sandbox-help", cx) && shows("join-open", cx));
}

#[gpui::test]
fn a_service_that_cannot_sandbox_is_shown_without_an_answer_of_core(cx: &mut gpui::TestAppContext) {
    let computer = Computer::new(None, joined_reply());
    std::fs::write(computer.dir.path().join("cannot_confine"), "").unwrap();
    let (_pane, cx) = computer.joins(cx);
    assert!(shows("sandbox-fix", cx) && shows("join-open", cx));
    assert!(!shows("sandbox-restart", cx) && !shows("without-sandbox", cx));
    click("sandbox-mend", cx);
    assert_eq!(computer.ran(), ["sandbox check"; 2]);
    assert!(shows("sandbox-fix", cx));
}

#[gpui::test]
fn a_service_that_does_not_answer_claims_nothing(cx: &mut gpui::TestAppContext) {
    // Its list still has the profile as served.
    let computer = Computer::new(Some(ready()), joined_reply());
    std::fs::write(computer.dir.path().join("silent"), "").unwrap();
    let (_pane, cx) = computer.joins(cx);
    assert!(shows("join-open", cx) && !shows("join-sandbox", cx));
}

#[gpui::test]
fn a_join_that_is_not_through_says_nothing_of_it(cx: &mut gpui::TestAppContext) {
    // Refused, and waiting for approval.
    for reply in [pro_required_reply("machines"), approval_required_reply()] {
        let computer = Computer::new(Some(lacks("one")), reply);
        let (pane, cx) = computer.joins(cx);
        assert_eq!(computer.ran(), ["sandbox check"]);
        assert!(pane.read_with(cx, |view, _| view.joined().is_none()));
        assert!(!shows("join-sandbox", cx));
    }
}
