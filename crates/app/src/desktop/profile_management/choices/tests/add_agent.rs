//! Add agent on a computer that can't sandbox an agent: what it lacks stands in
//! the form and holds nothing. By the profile's page, as a person has it.

use super::*;
use crate::desktop::{
    profile_management::Management,
    tests::{FakeCore, FakeReply, allow_external_wakes, click_unanswered},
};
use gpui::{Modifiers, VisualTestContext};

const REMOTE: &str = "remotedesk01";
/// Core's answer where the machine can't sandbox the agent, or lacks its tool.
const REFUSED: &str = "The machine \"example\" cannot run an agent in its sandbox yet. Run `agent-interface sandbox check` there: it says what is missing and how to add it.";

struct Adds<'a> {
    root: std::path::PathBuf,
    server: FakeCore,
    page: Entity<Management>,
    cx: &'a mut VisualTestContext,
    _dir: tempfile::TempDir,
}

impl<'a> Adds<'a> {
    /// The form, filled in, where Core answers `check`, or doesn't know the
    /// question. With `behind` its service says it can't sandbox an agent.
    fn open(check: Option<Value>, behind: bool, cx: &'a mut gpui::TestAppContext) -> Self {
        allow_external_wakes(cx);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let server = FakeCore::start("add-agent");
        setup_remote_machine_routes(&server, REMOTE);
        server.route(
            "POST",
            "/api/agents/start",
            FakeReply::refused(409, "conflict", REFUSED),
        );
        let found = root.join("cannot_confine");
        std::fs::write(
            &found,
            if behind {
                "the sandbox probe failed"
            } else {
                ""
            },
        )
        .unwrap();
        server.route_fn("GET", "/health", move |_| {
            let mut health = json!({
                "healthy": true,
                "components": {"home": {"healthy": true}, "journal": {"healthy": true},
                               "service": {"healthy": true}},
                "version": "0.5.5", "started": "2026-12-24T23:36:30.917857248Z",
            });
            let reason = std::fs::read_to_string(&found).unwrap();
            if !reason.is_empty() {
                health["cannot_confine"] = json!(reason);
            }
            FakeReply::ok(health)
        });
        let mut entry = server.identity_json();
        entry["state"] = json!("serving");
        entry["home"] = json!(true);
        entry["socket"] = json!(server.socket_path());
        entry["tmux_socket"] = json!(server.connection().tmux_socket());
        entry["credential_reference"] = json!({"type": "socket"});
        let client = fake_runtimes_cli(&root, &runtimes(), None);
        let write = |name: &str, body: &Value| {
            std::fs::write(root.join(name), body.to_string()).unwrap();
        };
        write("profile.json", &entry);
        write("profiles.json", &json!({"profiles": []}));
        if let Some(check) = &check {
            write("sandbox.json", check);
        }
        let (profile, library) = (server.profile_id().to_owned(), root.clone());
        let (page, cx) = cx.add_window_view(|_, cx| {
            Management::new(Some(client), Some(library), Some(profile), cx)
        });
        // The whole page is in sight, however long.
        cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(6000.)));
        let mut adds = Self {
            root,
            server,
            page,
            cx,
            _dir: dir,
        };
        adds.settle();
        adds.press_add_agent();
        let project = adds.root.join("project");
        std::fs::create_dir(&project).unwrap();
        adds.form().update_in(adds.cx, |form, _, cx| {
            form.project = Some(project);
            form.name
                .update(cx, |name, cx| name.set_value("worker", cx));
            cx.notify();
        });
        adds.settle();
        assert!(adds.can_start(), "the form is filled in");
        adds
    }

    fn press_add_agent(&mut self) {
        self.page.update_in(self.cx, |page, window, cx| {
            let ticket = page.ticket.0.clone();
            page.choices(&ticket, window, cx);
        });
        self.settle();
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.cx.run_until_parked();
            self.cx.refresh().unwrap();
        }
    }

    /// The form, while it is open.
    fn form(&mut self) -> Entity<Form> {
        let form = self.page.read_with(self.cx, |page, _| {
            page.choices.as_ref().map(|c| c.0.clone())
        });
        form.expect("the form is open")
    }

    fn can_start(&mut self) -> bool {
        let form = self.form();
        form.update(self.cx, |form, cx| form.can_start(cx))
    }

    fn shows(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let at = self.cx.debug_bounds(selector).expect(selector).center();
        self.cx.simulate_click(at, Modifiers::default());
        self.settle();
    }

    fn choose(&mut self, machine: Option<&str>) {
        let machine = machine.map(str::to_owned);
        self.form()
            .update(self.cx, |form, cx| form.choose_machine(machine, cx));
        self.settle();
    }

    /// Start by the keys, and take its answer.
    fn starts(&mut self) {
        self.cx.simulate_keystrokes("ctrl-enter");
        self.settle();
    }

    /// How many starts were sent.
    fn sent(&self) -> usize {
        let start = |path: &str| path == "/api/agents/start";
        let requests = self.server.requests();
        requests.iter().filter(|one| start(&one.path)).count()
    }

    fn answers(&self, check: &Value) {
        std::fs::write(self.root.join("sandbox.json"), check.to_string()).unwrap();
    }

    /// The commands about the sandbox the page ran, in order.
    fn ran(&self) -> Vec<String> {
        let calls = std::fs::read_to_string(self.root.join("calls")).unwrap();
        let about = |call: &&str| ["sandbox check", "service restart"].contains(call);
        calls.lines().filter(about).map(str::to_owned).collect()
    }
}

fn ready() -> Value {
    json!({"ready": true, "missing": [], "command": null, "then": "nothing"})
}

fn lacks() -> Value {
    json!({
        "ready": false,
        "missing": [{"what": "user_namespaces", "title": "Example title", "why": "Example reason.",
                     "command": "one", "needs_password": true}],
        "command": "one", "then": "nothing",
    })
}

#[gpui::test]
fn what_this_computer_lacks_stands_in_the_form_and_holds_no_start(cx: &mut gpui::TestAppContext) {
    let mut adds = Adds::open(Some(lacks()), false, cx);
    assert!(adds.shows("sandbox-missing-0"));
    // A start asks for no way without a sandbox here.
    assert!(!adds.shows("without-sandbox"));
    let mut left = |selector| adds.cx.debug_bounds(selector).expect(selector).left();
    assert_eq!(left("sandbox-mend"), left("sandbox-help"), "as the form");

    assert!(adds.can_start());
    adds.starts();
    assert_eq!(adds.sent(), 1);
}

#[gpui::test]
fn the_form_says_what_is_missing_only_of_this_computer(cx: &mut gpui::TestAppContext) {
    let mut adds = Adds::open(Some(lacks()), false, cx);
    assert!(adds.shows("sandbox-help"));
    adds.choose(Some(REMOTE));
    assert!(!adds.shows("sandbox-help"), "nothing is known of that one");
    adds.choose(None);
    assert!(adds.shows("sandbox-help"));
    adds.answers(&ready());
    adds.click("sandbox-mend");
    assert!(!adds.shows("sandbox-help") && adds.can_start());
}

#[gpui::test]
fn a_form_where_nothing_known_is_missing_says_nothing(cx: &mut gpui::TestAppContext) {
    for check in [Some(ready()), None] {
        let mut adds = Adds::open(check.clone(), false, cx);
        assert_eq!(adds.ran(), ["sandbox check"], "{check:?}");
        assert!(!adds.shows("sandbox-help"));
    }
}

#[gpui::test]
fn start_waits_while_the_service_restarts_whether_it_does_or_not(cx: &mut gpui::TestAppContext) {
    for fails in [false, true] {
        let mut adds = Adds::open(Some(ready()), true, cx);
        if fails {
            std::fs::write(adds.root.join("restart_fails"), "").unwrap();
        }
        click_unanswered("sandbox-mend", adds.cx);
        assert!(!adds.can_start());
        // As a click and Ctrl+Enter do it.
        let form = adds.form();
        form.update(adds.cx, |form, cx| {
            let ticket = form.ticket.0.clone();
            form.submit(&ticket, cx);
        });
        assert_eq!(adds.form(), form, "it left");
        // Another machine's start goes through this service too, so it waits as
        // well, and the page says why.
        form.update(adds.cx, |form, cx| {
            form.choose_machine(Some(REMOTE.into()), cx)
        });
        adds.cx.refresh().unwrap();
        assert!(adds.shows("sandbox-mend"), "nothing says why Start waits");
        form.update(adds.cx, |form, cx| form.choose_machine(None, cx));

        adds.settle();
        assert_eq!(adds.sent(), 0, "sent during the restart");
        assert_eq!(adds.shows("sandbox-restart-failed"), fails);
        assert!(adds.can_start(), "fails: {fails}");
    }
}
