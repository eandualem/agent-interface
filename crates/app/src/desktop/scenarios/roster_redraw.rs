//! What a changed roster redraws: the windows and panes that show it, and no
//! terminal whose own state stayed. Nothing here asks a window to refresh once
//! it is set up, since a refresh draws everything.

use std::time::Instant;

use agent_interface_model::{Attachment, Direction};
use gpui::{EntityId, TestAppContext, VisualTestContext, WindowHandle, WindowVisibility};
use serde_json::{Value, json};

use super::{
    SCENARIO_TIMEOUT, close_browser, open_bound_browser, route_default_core, wait_for_save,
    wait_for_terminal_text, wait_until,
};
use crate::desktop::{
    Browser,
    agent_status::AgentState,
    quick::Quick,
    tests::{FakeCore, FakeReply, draws},
};

const AGENTS: [&str; 2] = ["worker", "helper"];

/// A Core with two busy agents on another machine, each with a terminal.
fn core(label: &str) -> FakeCore {
    let core = FakeCore::start(label);
    route_default_core(&core);
    core.enable_peer_stream();
    route_agents(&core, "busy", None);
    for name in AGENTS {
        core.enable_remote_terminal(name, "type", 80, 20, format!("{name} here").into_bytes());
    }
    core
}

fn route_agents(core: &FakeCore, helper: &str, since: Option<f64>) {
    let mut agents: Value = serde_json::from_str(include_str!(
        "../../../../roster/src/profiles/access/fixtures/agents.json"
    ))
    .unwrap();
    let one = agents["items"][0].clone();
    agents["items"] = AGENTS
        .iter()
        .map(|name| {
            let mut agent = one.clone();
            agent["name"] = json!(name);
            agent["session"] = json!(name);
            agent["registration_id"] = json!(registration(name));
            agent["state"] = json!(if *name == "helper" { helper } else { "busy" });
            agent["state_since"] = json!(since.filter(|_| *name == "helper"));
            agent["online"] = json!(*name != "helper" || helper != "offline");
            agent["machine"] = json!({ "id": "machine-elsewhere", "name": "build-box" });
            agent
        })
        .collect();
    core.route("GET", "/api/agents", FakeReply::ok(agents));
}

fn registration(name: &str) -> String {
    format!(
        "{:0>32}",
        name.len() * 1000 + usize::from(name.as_bytes()[0])
    )
}

/// Tell the windows of a new state of the helper, as Core does. With no time
/// of it, a pane learns of a stop only as it is drawn.
fn helper_is(core: &FakeCore, state: &str, since: Option<f64>) {
    route_agents(core, state, since);
    core.push_event(
        "agent.state",
        &json!({
            "agent": "helper",
            "registration_id": registration("helper"),
            "state": state,
            "reason": null,
            "since": since,
            "current_issue": null,
            "current_repo": null,
        }),
    );
}

/// A window on `core` with both terminals side by side under the Team view.
struct Shown {
    _dir: tempfile::TempDir,
    window: WindowHandle<Browser>,
    vcx: VisualTestContext,
    browser: EntityId,
    worker: EntityId,
    helper: EntityId,
    team: EntityId,
}

impl Shown {
    fn open(core: &FakeCore, cx: &mut TestAppContext) -> Self {
        let (dir, window, mut vcx) = open_bound_browser(core, true, cx);
        wait_until(&mut vcx, window, |browser, _| {
            AGENTS
                .iter()
                .all(|name| browser.agent_target(name).is_some())
        });
        window
            .update(&mut vcx, |browser, window, cx| {
                let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
                for (at, name) in AGENTS.into_iter().enumerate() {
                    if at > 0 {
                        proposed.split(Direction::Right, "/work".into(), true);
                    }
                    proposed.attach(Some(Attachment {
                        remote_profile: Some(core.profile_id().to_owned()),
                        session: name.to_owned(),
                        source_socket: None,
                    }));
                }
                browser.save_edit((base, proposed), window, cx);
            })
            .unwrap();
        wait_for_save(window, &mut vcx);
        let panes = window
            .read_with(&vcx, |browser, _| {
                let model = browser.layout.as_ref().unwrap().model();
                let panes = model.tab().unwrap().tree.leaves();
                panes.iter().map(|leaf| leaf.id.clone()).collect::<Vec<_>>()
            })
            .unwrap();
        for (name, pane) in AGENTS.iter().zip(&panes) {
            wait_for_terminal_text(window, &mut vcx, pane, &format!("{name} here"));
        }
        window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_quick(Quick::Team, window, cx)
            })
            .unwrap();
        vcx.refresh().unwrap();
        let ids = window
            .read_with(&vcx, |browser, _| {
                [
                    browser.terminals[&panes[0]].entity_id(),
                    browser.terminals[&panes[1]].entity_id(),
                    browser.quick.shown().unwrap().entity_id(),
                ]
            })
            .unwrap();
        let browser = window.entity(&vcx).unwrap().entity_id();
        let mut shown = Self {
            _dir: dir,
            window,
            vcx,
            browser,
            worker: ids[0],
            helper: ids[1],
            team: ids[2],
        };
        shown.settle();
        shown
    }

    fn draws(&self) -> [usize; 4] {
        [self.browser, self.worker, self.helper, self.team].map(draws)
    }

    /// Until nothing is drawn any more, however often it is looked at.
    fn settle(&mut self) {
        let end = Instant::now() + SCENARIO_TIMEOUT;
        let mut quiet = Instant::now();
        let mut before = self.draws();
        while quiet.elapsed().as_millis() < 300 {
            assert!(Instant::now() < end, "the window never came to rest");
            self.frame();
            let now = self.draws();
            if now != before {
                (before, quiet) = (now, Instant::now());
            }
            std::thread::yield_now();
        }
    }

    /// Draw what asked for it, and run what waits for the next frame.
    fn frame(&mut self) {
        self.vcx.run_until_parked();
        self.vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
        });
        self.vcx.run_until_parked();
    }

    fn until(&mut self, what: &str, check: impl Fn(&Browser, &gpui::App) -> bool) {
        let end = Instant::now() + SCENARIO_TIMEOUT;
        while !self.window.read_with(&self.vcx, &check).unwrap() {
            assert!(Instant::now() < end, "{what}");
            self.frame();
            std::thread::yield_now();
        }
    }
}

fn helper_listed(browser: &Browser, state: AgentState) -> bool {
    browser
        .active_agents()
        .is_some_and(|agents| agents.get("helper").state == state)
}

/// Whether the helper's own pane says that its agent stopped.
fn helper_stopped(browser: &Browser, cx: &gpui::App) -> bool {
    browser
        .terminals
        .values()
        .any(|terminal| terminal.read(cx).shows_stopped_agent())
}

#[gpui::test]
fn a_changed_agent_redraws_what_shows_it_and_no_other_terminal_or_window(cx: &mut TestAppContext) {
    let (core, other) = (core("redraw-a"), core("redraw-b"));
    let mut shown = Shown::open(&core, cx);
    let mut apart = Shown::open(&other, cx);
    shown.settle();
    apart.settle();
    let (before, before_apart) = (shown.draws(), apart.draws());

    // A new state shows in the sidebar and in Team, in neither terminal.
    helper_is(&core, "idle", None);
    shown.until("the roster never told of it", |browser, _| {
        helper_listed(browser, AgentState::Idle)
    });
    shown.settle();
    let [browser, worker, helper, team] = shown.draws();
    assert!(browser > before[0], "the window shows the old state");
    assert!(team > before[3], "Team shows the old state");
    assert_eq!([worker, helper], before[1..3], "a terminal was drawn again");

    // With no view open, the sidebar alone shows the next one.
    shown
        .window
        .update(&mut shown.vcx, |browser, _, cx| browser.close_quick(cx))
        .unwrap();
    shown.settle();
    let [browser, worker, helper, _] = shown.draws();
    helper_is(&core, "busy", None);
    shown.until("the roster never told of it", |browser, _| {
        helper_listed(browser, AgentState::Working)
    });
    shown.settle();
    let after = shown.draws();
    assert!(after[0] > browser, "the sidebar shows the old state");
    assert_eq!(after[1..3], [worker, helper], "a terminal was drawn again");

    // Stopped, it changes its own pane alone.
    helper_is(&core, "offline", None);
    shown.until("the pane never heard of it", helper_stopped);
    shown.settle();
    let after = shown.draws();
    assert!(after[2] > helper, "the stopped agent's pane was not drawn");
    assert_eq!(after[1], worker, "another agent's terminal was drawn again");

    apart.settle();
    assert_eq!(
        apart.draws(),
        before_apart,
        "a window of another Core was drawn"
    );
    close_browser(shown.window, &mut shown.vcx);
    close_browser(apart.window, &mut apart.vcx);
}

#[gpui::test]
fn a_window_hidden_while_an_agent_stopped_shows_it_once_seen(cx: &mut TestAppContext) {
    let core = core("redraw-hidden");
    let mut seen = Shown::open(&core, cx);
    let mut hidden = Shown::open(&core, cx);
    hidden
        .vcx
        .simulate_visibility_change(WindowVisibility::Hidden);
    hidden.settle();
    let before = hidden.draws();

    helper_is(&core, "offline", Some(1_794_301_195.5));
    seen.until("the seen window never heard of it", helper_stopped);
    hidden.settle();
    assert_eq!(hidden.draws(), before, "a hidden window was drawn");

    hidden
        .vcx
        .simulate_visibility_change(WindowVisibility::Visible);
    hidden.until("the window shows the agent running", helper_stopped);
    hidden.settle();
    let after = hidden.draws();
    assert!(after[2] > before[2], "its stopped pane was not drawn");
    assert!(after[3] > before[3], "its Team view was not drawn");
    close_browser(seen.window, &mut seen.vcx);
    close_browser(hidden.window, &mut hidden.vcx);
}

#[gpui::test]
fn a_window_shown_after_all_were_hidden_shows_the_stop_and_draws_no_other(cx: &mut TestAppContext) {
    let (core, other) = (core("redraw-none"), core("redraw-apart"));
    let mut shown = Shown::open(&core, cx);
    let mut apart = Shown::open(&other, cx);
    for window in [&mut shown, &mut apart] {
        window
            .vcx
            .simulate_visibility_change(WindowVisibility::Hidden);
    }
    shown.settle();
    apart.settle();
    let (before, before_apart) = (shown.draws(), apart.draws());

    helper_is(&core, "offline", None);
    shown.until("the roster never told of it", |browser, _| {
        helper_listed(browser, AgentState::Offline)
    });
    shown.settle();
    assert_eq!(shown.draws(), before, "a hidden window was drawn");

    shown
        .vcx
        .simulate_visibility_change(WindowVisibility::Visible);
    shown.until("the window shows the agent running", helper_stopped);
    shown.settle();
    let after = shown.draws();
    assert!(after[2] > before[2], "its stopped pane was not drawn");
    assert_eq!(apart.draws(), before_apart, "a hidden window was drawn");
    close_browser(shown.window, &mut shown.vcx);
    close_browser(apart.window, &mut apart.vcx);
}
