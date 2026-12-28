//! The tools Core says agents here can't use yet, above the rest of the GitHub
//! tab, through the drawn pane, a fake Core and a stand-in for its program.
use super::{orders::press_in, *};

const FIXTURE: &str =
    include_str!("../../../../../../roster/src/profiles/fixtures/health-tools-missing.json");
const NO_SETUP: &str = include_str!(
    "../../../../../../roster/src/profiles/github_setup/fixtures/github-bot-setup-home-only.json"
);

/// The first line and its button, the second one's button, and the question.
const LINE: &str = "access-github-tool-0";
const RESTART: &str = "access-github-tool-restart-0";
const NO_BUTTON: &str = "access-github-tool-restart-1";
const NOW: &str = "access-github-tools-restart-now";
const NOT_NOW: &str = "access-github-tools-not-now";
const COPY: &str = "access-github-tools-copy";

/// What one restart cures, by Core's word for it alone.
const OLD: &str = "The copy of Git here changed.";
/// What none does, though it speaks of one.
const OTHER: &str = "Put `/opt/example/bin` first, then restart the service.";
const FAILED: &str = "The service didn't restart. Run this in a terminal:";

/// The GitHub tab with a stand-in for Core's program, in `dir`, that says what
/// it was asked and restarts nothing.
struct Tab {
    h: AccessHarness,
    dir: tempfile::TempDir,
}

impl Tab {
    fn open(cx: &mut gpui::TestAppContext, label: &str) -> Self {
        let mut h = AccessHarness::open_github(cx, label, FakeReply::raw(404, ""));
        let dir = tempfile::tempdir().unwrap();
        let script = r#"#!/bin/sh
echo "$*" >> calls
case "$*" in
"profiles list --json") echo '{"profiles": []}' ;;
"service restart") [ ! -f restart_fails ] ;;
*) exit 2 ;;
esac
"#;
        let program =
            crate::desktop::tests::write_test_script(dir.path(), "agent-interface", script);
        let path = vec![("PATH".into(), "/usr/bin:/bin".into())];
        let client = crate::profiles::Client::for_test(program, dir.path().to_path_buf(), path);
        h.github(|github, _| github.tools.client = Some(client));
        Self { h, dir }
    }

    /// What Core's service says of the tools from now on.
    fn serve(&self, tools: &Value) {
        let mut health: Value = serde_json::from_str(FIXTURE).unwrap();
        health["tools_missing"] = tools.clone();
        self.h.core.route("GET", "/health", FakeReply::ok(&health));
    }

    /// One that needs a restart, and one that doesn't.
    fn serve_both(&self) {
        self.serve(&json!([
            {"name": "git", "restart": true, "message": OLD},
            {"name": "gh", "restart": false, "message": OTHER}
        ]));
    }

    /// Let everything under way end, and draw it.
    fn settle(&mut self) {
        self.h.visual.run_until_parked();
        self.h.wait_github(|github| !github.reading());
        self.h.settle();
    }

    /// One read of the tab, as the poll makes it.
    fn read(&mut self) {
        self.h.github(|github, cx| github.read(cx));
        self.settle();
    }

    /// The tab's texts, in the order they are drawn in.
    fn said(&self) -> Vec<String> {
        let texts = |pane: &Pane, cx: &gpui::App| {
            let github = pane.github.read(cx);
            github.selection.borrow().texts()
        };
        self.h.window.read_with(&self.h.visual, texts).unwrap()
    }

    fn says(&self, text: &str) -> bool {
        self.said().iter().any(|said| said == text)
    }

    /// Whether it asks before a restart under running agents.
    fn asks(&self) -> bool {
        let asks = "They keep running while the service restarts.";
        self.said().iter().any(|said| said.ends_with(asks))
    }

    fn click(&mut self, selector: &'static str) {
        self.h.click(selector);
        self.settle();
    }

    /// How often the service was restarted.
    fn restarts(&self) -> usize {
        let calls = std::fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default();
        calls.lines().filter(|c| *c == "service restart").count()
    }

    /// The sample's agents run on another machine, which a restart here doesn't
    /// touch. Have one run on this one.
    fn one_runs_here(&self) {
        let mut agents = self.h.agents_json.clone();
        agents["items"][0]["machine"] = self.h.core.identity_json()["machine"].clone();
        let agents = FakeReply::ok(&agents);
        self.h.core.route("GET", "/api/agents", agents);
    }
}

#[gpui::test]
fn what_core_says_of_a_tool_stands_whole_above_the_rest_of_the_tab(cx: &mut gpui::TestAppContext) {
    let mut tab = Tab::open(cx, "tools-lines");
    // Left out, then empty.
    assert!(!tab.h.drawn(LINE));
    tab.serve(&json!([]));
    tab.read();
    assert!(!tab.h.drawn(LINE));

    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let messages: Vec<_> = fixture["tools_missing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["message"].as_str().unwrap().to_owned())
        .collect();
    tab.serve(&fixture["tools_missing"]);
    tab.read();
    assert_eq!(tab.said()[..2], messages);
    assert!(!tab.h.drawn(RESTART) && !tab.h.drawn(NO_BUTTON));
    let mut bounds = |selector| tab.h.visual.debug_bounds(selector).unwrap();
    assert!(bounds(LINE).bottom() < bounds("access-github-row-app").top());

    // A read that fails takes nothing away.
    let away = FakeReply::raw(503, "");
    tab.h.core.route("GET", "/health", away);
    tab.read();
    assert_eq!(tab.said()[..2], messages);

    // It is of this computer, so it stands where GitHub is changed elsewhere.
    let mut identity: Value = serde_json::from_str(GITHUB_IDENTITY_FIXTURE).unwrap();
    identity["editable_here"] = json!(false);
    let member = FakeReply::ok(&identity);
    tab.h.core.route("GET", "/api/github/identity", member);
    tab.read();
    assert!(!tab.h.drawn("access-github-row-actions"));
    assert_eq!(tab.said()[..2], messages);
    let none = FakeReply::raw(200, GITHUB_IDENTITY_FIXTURE);
    tab.h.core.route("GET", "/api/github/identity", none);
    let elsewhere = FakeReply::raw(403, NO_SETUP);
    tab.h.core.route("GET", "/api/github/bot-setup", elsewhere);
    tab.read();
    tab.h
        .github(|github, _| assert!(github.read.as_ref().unwrap().blocked.is_some()));
    assert_eq!(tab.said()[..2], messages);

    // An answer still under way as the tab is left isn't shown after it.
    tab.serve(&fixture["tools_missing"]);
    tab.h.github(|github, cx| {
        github.read(cx);
        github.stale();
    });
    tab.settle();
    let away = FakeReply::raw(503, "");
    tab.h.core.route("GET", "/health", away);
    tab.read();
    assert!(tab.h.drawn("access-github-row-app") && !tab.h.drawn(LINE));
    tab.serve(&fixture["tools_missing"]);
    tab.read();
    assert!(tab.h.drawn(LINE));
    // An answer without the list takes it away.
    tab.serve(&json!(null));
    tab.read();
    assert!(!tab.h.drawn(LINE));
    tab.h.finish();
}

#[gpui::test]
fn a_restart_runs_once_and_shows_what_core_says_after_it(cx: &mut gpui::TestAppContext) {
    let mut tab = Tab::open(cx, "tools-restart");
    // An agent runs, but on another machine: it is no reason to ask.
    assert_eq!(tab.h.agents_json["items"][0]["online"], json!(true));
    tab.serve_both();
    tab.read();
    assert!(!tab.h.drawn(NO_BUTTON));

    // While the service is away, nothing asks it for this tab, and Access
    // doesn't say below it that Core is silent.
    press_in(&mut tab.h.visual, RESTART);
    press_in(&mut tab.h.visual, RESTART);
    tab.h
        .window
        .update(&mut tab.h.visual, |pane, _, cx| {
            assert!(pane.github.read(cx).tools.restarting());
            pane.read(cx);
            assert!(!pane.reading && !pane.github.read(cx).reading());
            // Nor does the read that would follow one from before, as it ends.
            pane.github.update(cx, |github, cx| github.read_tools(cx));
            assert!(!pane.github.read(cx).tools.reading());
            // The other tabs go on.
            pane.shown = Shown::Agents;
            pane.read(cx);
            assert!(pane.reading);
            pane.shown = Shown::GitHub;
        })
        .unwrap();
    // The first answer after it fails: the line stays, and its button works.
    let away = FakeReply::raw(503, "");
    tab.h.core.route("GET", "/health", away);
    tab.settle();
    assert_eq!(tab.restarts(), 1);
    assert_eq!(tab.said()[..2], [OLD, OTHER]);

    press_in(&mut tab.h.visual, RESTART);
    // Hidden and shown meanwhile, the tab reads nothing until it ends.
    tab.h.github(|github, _| github.stale());
    tab.h.visual.update(|window, _| window.refresh());
    assert!(tab.h.drawn("access-github-restarting") && !tab.h.drawn(LINE));
    tab.serve(&json!([{"name": "gh", "restart": false, "message": OTHER}]));
    tab.settle();
    assert_eq!(tab.restarts(), 2);
    assert_eq!(tab.said()[0], OTHER);
    assert!(!tab.says(OLD) && !tab.says(FAILED));
    assert!(!tab.h.drawn(RESTART));
    tab.h.finish();
}

#[gpui::test]
fn a_roster_failure_during_restart_does_not_show_after_service_returns(
    cx: &mut gpui::TestAppContext,
) {
    let mut tab = Tab::open(cx, "tools-restart-roster");
    tab.one_runs_here();
    tab.serve_both();
    tab.read();
    tab.click(RESTART);
    assert!(tab.asks());

    // Confirm after the check for running agents has made its own list read.
    press_in(&mut tab.h.visual, NOW);
    let live = tab
        .h
        .window
        .read_with(&tab.h.visual, |pane, cx| {
            assert!(pane.github.read(cx).tools.restarting());
            pane.agents.clone()
        })
        .unwrap();
    let path = "/api/agents";
    let failed = tab
        .h
        .core
        .enqueue_held("GET", path, FakeReply::raw(503, ""));
    live.read_now();
    failed.wait_arrived();
    let good = tab
        .h
        .core
        .enqueue_held("GET", path, FakeReply::ok(&tab.h.agents_json));
    tab.settle();
    assert_eq!(tab.restarts(), 1);
    assert_eq!(live.registered("worker"), Some(true));

    // Let the worker report the failure before a good list can hide the band.
    let after = crate::roster::next_read_seq();
    failed.release();
    let h = &mut tab.h;
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |_, _| {
        live.registered("worker").is_none()
    });
    draw_window(&mut h.visual);
    let band = failure(Error::Refused(503)).unwrap();
    assert_eq!(h.lines(&band), 0);

    good.release();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.listing_seq > after && pane.model.as_ref().unwrap().overview_fresh
    });
    // A failure of a read started after the restart still belongs on screen.
    h.core.route("GET", path, FakeReply::raw(503, ""));
    let after = crate::roster::next_read_seq();
    live.read_now();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.listing_seq > after
    });
    draw_window(&mut h.visual);
    assert_eq!(h.lines(&band), 1);
    drop(live);
    tab.h.finish();
}

#[gpui::test]
fn a_restart_asks_first_where_agents_run_and_says_when_it_failed(cx: &mut gpui::TestAppContext) {
    let mut tab = Tab::open(cx, "tools-asks");
    tab.one_runs_here();
    tab.serve_both();
    tab.read();
    tab.click(RESTART);
    assert!(tab.asks() && !tab.h.drawn(RESTART));
    tab.click(NOT_NOW);
    assert!(!tab.asks() && tab.h.drawn(RESTART));
    // Shown again after a while, it asks nothing of its own.
    tab.click(RESTART);
    tab.h.github(|github, _| github.stale());
    tab.read();
    assert!(!tab.asks() && tab.h.drawn(RESTART));
    assert_eq!(tab.restarts(), 0);

    let fails = tab.dir.path().join("restart_fails");
    std::fs::write(&fails, "").unwrap();
    tab.click(RESTART);
    tab.click(NOW);
    assert_eq!(tab.restarts(), 1);
    assert!(tab.says(FAILED));
    let command = format!(
        "{}/agent-interface service restart",
        tab.dir.path().display()
    );
    assert!(tab.says(&command));
    tab.click(COPY);
    let copied = tab.h.visual.read_from_clipboard();
    assert_eq!(copied.and_then(|item| item.text()), Some(command));

    std::fs::remove_file(fails).unwrap();
    tab.click(RESTART);
    tab.click(NOW);
    assert_eq!(tab.restarts(), 2);
    assert!(!tab.says(FAILED) && !tab.asks());
    // Done in a terminal instead: what was said of the restart goes too.
    tab.click(RESTART);
    tab.serve(&json!([{"name": "gh", "restart": false, "message": OTHER}]));
    tab.read();
    assert_eq!(tab.said()[0], OTHER);
    assert!(!tab.asks());
    tab.h.finish();
}

/// Its lines are forgotten with the visit, and a service that is down gives none.
#[gpui::test]
fn a_restart_that_failed_is_said_to_a_tab_shown_again_meanwhile(cx: &mut gpui::TestAppContext) {
    let mut tab = Tab::open(cx, "tools-failed-away");
    tab.serve_both();
    tab.read();
    std::fs::write(tab.dir.path().join("restart_fails"), "").unwrap();
    press_in(&mut tab.h.visual, RESTART);
    tab.h.github(|github, _| github.stale());
    let away = FakeReply::raw(503, "");
    tab.h.core.route("GET", "/health", away);
    tab.settle();
    assert_eq!(tab.restarts(), 1);
    assert!(tab.says(FAILED) && tab.h.drawn(COPY) && !tab.h.drawn(LINE));
    // It may have failed while nobody looked.
    tab.h.github(|github, _| github.stale());
    tab.read();
    assert!(tab.says(FAILED) && tab.h.drawn(COPY));
    // It answers again, and nothing is left to do.
    tab.serve(&json!([]));
    tab.read();
    assert!(!tab.says(FAILED));
    tab.h.finish();
}
