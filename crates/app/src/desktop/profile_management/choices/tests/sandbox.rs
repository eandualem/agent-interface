//! What the guide does with what Core says this computer lacks for the
//! sandbox, through the keys and clicks of a person and the commands the app
//! runs for them.
use super::*;

/// Core's answer once nothing is missing.
fn ready() -> Value {
    json!({"ready": true, "missing": [], "command": null, "then": "nothing"})
}

/// One thing missing, `command` for all of it, and `then` after it.
fn lacks(command: Value, then: &str) -> Value {
    json!({
        "ready": false,
        "missing": [{"what": "user_namespaces", "title": "Example title", "why": "Example reason.",
                     "command": command, "needs_password": true}],
        "command": command,
        "then": then
    })
}

/// What Core 0.5.5 found on Ubuntu 24.04's first kernel, word for word.
const BEHIND: &str = "the sandbox probe failed: agent-interface confine: the sandbox could not be applied: cannot create the required Landlock ruleset (ABI 6 or later, Linux 6.12): partially incompatible access-rights: BitFlags<AccessFs>(0b1000000000000000, IoctlDev)";

/// A guide on a computer whose Core answers `check`, or doesn't know the
/// question, and refuses every start for want of a sandbox. Its service says
/// nothing of one, unless opened [`Guide::behind`].
struct Guide<'a> {
    root: PathBuf,
    server: crate::desktop::tests::FakeCore,
    form: Entity<Form>,
    cx: &'a mut gpui::VisualTestContext,
    _dir: tempfile::TempDir,
}

impl<'a> Guide<'a> {
    fn open(label: &str, check: Option<Value>, cx: &'a mut gpui::TestAppContext) -> Self {
        Self::found(label, check, "", cx)
    }

    /// As [`Self::open`], with a service that starts no agent in a sandbox.
    fn behind(label: &str, check: Option<Value>, cx: &'a mut gpui::TestAppContext) -> Self {
        Self::found(label, check, BEHIND, cx)
    }

    fn found(
        label: &str,
        check: Option<Value>,
        behind: &str,
        cx: &'a mut gpui::TestAppContext,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (server, profile, connection, client) = setup_guide_fixture(
            label,
            &root,
            Some((3, &sandbox_refused())),
            &["setup_agent_mode_v1"],
        );
        std::fs::write(
            root.join("profiles.json"),
            json!({"profiles": []}).to_string(),
        )
        .unwrap();
        if let Some(check) = check {
            std::fs::write(root.join("sandbox.json"), check.to_string()).unwrap();
        }
        // What the service found as it started, or nothing.
        std::fs::write(root.join("cannot_confine"), behind).unwrap();
        let found = root.join("cannot_confine");
        server.route_fn("GET", "/health", move |_| {
            // As Core 0.5.5 answers.
            let mut health = json!({
                "healthy": true,
                "components": {"home": {"healthy": true}, "journal": {"healthy": true},
                               "service": {"healthy": true}},
                "version": "0.5.5",
                "started": "2026-12-24T23:36:30.917857248Z"
            });
            let reason = std::fs::read_to_string(&found).unwrap();
            if !reason.is_empty() {
                health["cannot_confine"] = json!(reason);
            }
            crate::desktop::tests::FakeReply::ok(health)
        });
        let (form, cx) = opened_guide(&root, (profile, connection, client), cx);
        let guide = Self {
            root,
            server,
            form,
            cx,
            _dir: dir,
        };
        guide.agents(json!([]));
        guide
    }

    /// What Core answers from now on.
    fn answers(&self, check: Value) {
        std::fs::write(self.root.join("sandbox.json"), check.to_string()).unwrap();
    }

    /// The service looked again as it started, and found nothing in the way.
    fn service_mended(&self) {
        std::fs::write(self.root.join("cannot_confine"), "").unwrap();
    }

    fn agents(&self, items: Value) {
        self.server.route(
            "GET",
            "/api/agents",
            crate::desktop::tests::FakeReply::ok(json!({"items": items})),
        );
    }

    /// Press the main button, by its key, and take what the app ran for it.
    fn enter(&mut self) -> Vec<String> {
        let before = self.ran().len();
        self.cx.simulate_keystrokes("enter");
        settle(self.cx);
        self.ran().split_off(before)
    }

    /// The commands the app ran that matter here, in order.
    fn ran(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.join("calls"))
            .unwrap()
            .lines()
            .filter(|call| ["sandbox check", "service restart", "setup --file"].contains(call))
            .map(str::to_owned)
            .collect()
    }

    fn shows(&mut self, selector: &'static str) -> bool {
        self.cx.refresh().unwrap();
        self.cx.debug_bounds(selector).is_some()
    }

    /// Click what is drawn as `selector`.
    fn click(&mut self, selector: &'static str) {
        self.cx.refresh().unwrap();
        let at = self.cx.debug_bounds(selector);
        let at = at.unwrap_or_else(|| panic!("{selector} is not on the screen"));
        self.cx.simulate_click(at.center(), gpui::Modifiers::none());
        settle(self.cx);
    }

    /// What clicking the Copy drawn as `selector` leaves on the clipboard.
    fn copies(&mut self, selector: &'static str) -> Option<String> {
        self.click(selector);
        self.cx.read_from_clipboard().and_then(|item| item.text())
    }
}

#[gpui::test]
fn a_computer_that_is_ready_shows_nothing_and_starts(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::open("sandbox-ready", Some(ready()), cx);
    assert_eq!(guide.ran(), ["sandbox check"]);
    assert!(!guide.shows("sandbox-help"));
    // Refused all the same, it asks anew.
    assert_eq!(guide.enter(), ["setup --file", "sandbox check"]);
}

#[gpui::test]
fn the_service_restarts_before_the_first_agent_once_the_command_was_run(
    cx: &mut gpui::TestAppContext,
) {
    let mut guide = Guide::behind(
        "sandbox-restart",
        Some(lacks(json!("one"), "restart_service")),
        cx,
    );
    // The app never runs it: it would leave a file, wherever it ran.
    let left = guide.root.join("ran-by-the-app");
    let command = json!(format!("touch '{}' && echo done", left.display()));
    guide.answers(lacks(command.clone(), "restart_service"));
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert!(guide.shows("sandbox-help"));
    assert!(guide.shows("sandbox-missing-0"));
    assert_eq!(
        guide.copies("sandbox-copy").as_deref(),
        command.as_str(),
        "copied whole"
    );
    // The button only asks again.
    assert_eq!(guide.enter(), ["sandbox check"]);

    // Core now looks at a computer that is ready; its service still isn't.
    guide.answers(ready());
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert!(!guide.shows("sandbox-missing-0"));
    assert!(guide.shows("sandbox-restart"));
    assert_eq!(guide.enter(), ["service restart", "sandbox check"]);
    assert!(!guide.shows("sandbox-help"));
    assert_eq!(guide.enter()[0], "setup --file");
    assert!(!left.exists());
}

#[gpui::test]
fn a_computer_that_has_to_restart_is_never_restarted_from_here(cx: &mut gpui::TestAppContext) {
    let command = json!("first 'one  two' && second \\\"three\\\"");
    // As Core answers on a new Ubuntu 24.04: three things, one command.
    let mut check = lacks(command.clone(), "restart_computer");
    let entry = check["missing"][0].clone();
    check["missing"] = ["kernel", "user_namespaces", "network_helper"]
        .map(|what| {
            let mut entry = entry.clone();
            entry["what"] = json!(what);
            entry
        })
        .into();
    let mut guide = Guide::behind("sandbox-computer", Some(check), cx);
    for selector in [
        "sandbox-missing-0",
        "sandbox-missing-1",
        "sandbox-missing-2",
        "sandbox-restart-computer",
    ] {
        assert!(guide.shows(selector), "{selector}");
    }
    assert!(!guide.shows("sandbox-restart"));
    assert_eq!(guide.copies("sandbox-copy").as_deref(), command.as_str());
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert_eq!(guide.enter(), ["sandbox check"]);
}

#[gpui::test]
fn every_missing_thing_is_shown_with_one_command_for_all_or_none(cx: &mut gpui::TestAppContext) {
    let mut check = lacks(json!("one && two"), "a_later_word");
    check["missing"][0]["command"] = json!("one");
    check["missing"].as_array_mut().unwrap().push(
        json!({"what": "a_later_thing", "title": "Another title", "why": "Another reason.",
               "command": "two", "needs_password": false}),
    );
    let mut guide = Guide::open("sandbox-two", Some(check), cx);
    assert!(guide.shows("sandbox-missing-0"));
    assert!(guide.shows("sandbox-missing-1"));
    assert!(!guide.shows("sandbox-restart-computer"));
    assert_eq!(guide.copies("sandbox-copy").as_deref(), Some("one && two"));

    // Core knows no command for this system: its reason alone.
    guide.answers(lacks(json!(null), "nothing"));
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert!(guide.shows("sandbox-missing-0"));
    assert!(!guide.shows("sandbox-missing-1"));
    assert!(!guide.shows("sandbox-copy"));
    assert!(guide.shows("sandbox-no-command"));
}

#[gpui::test]
fn a_core_without_the_check_gives_commands_that_run_from_any_terminal(
    cx: &mut gpui::TestAppContext,
) {
    let mut guide = Guide::open("sandbox-older", None, cx);
    assert_eq!(guide.ran(), ["sandbox check"]);
    assert!(!guide.shows("sandbox-help"));
    assert_eq!(guide.enter()[0], "setup --file");
    guide.form.update(guide.cx, |form, cx| {
        form.sandbox.help = Some(Help::Fix);
        cx.notify();
    });
    let core = guide.root.join("agent-interface");
    let core = core.to_str().unwrap();
    assert_eq!(
        guide.copies("sandbox-copy-0"),
        Some(format!("{core} doctor"))
    );
    assert_eq!(
        guide.copies("sandbox-copy-1"),
        Some(format!("{core} service restart"))
    );
    assert!(!guide.shows("sandbox-copy-2"));
    // Try again starts again.
    assert!(guide.enter().contains(&"setup --file".to_owned()));
}

#[gpui::test]
fn a_start_before_the_first_answer_waits_for_it(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::open("sandbox-early", Some(ready()), cx);
    guide.answers(lacks(json!("one"), "nothing"));
    let before = guide.ran().len();
    // The step loads anew, all but its question to Core already answered.
    guide.form.update_in(guide.cx, |form, window, cx| {
        let connection = form.connection.clone();
        let read = std::mem::replace(&mut form.state, State::Loading);
        let tool = (form.runtime.take(), form.model.take());
        form.as_guide(false, connection, window, cx);
        form.state = read;
        (form.runtime, form.model) = tool;
        // Nothing but that question holds the start back.
        let asking = std::mem::take(&mut form.sandbox);
        assert_eq!(form.runtime.as_deref(), Some("claude"));
        assert!(form.can_start(cx));
        form.sandbox = asking;
        let ticket = form.ticket.0.clone();
        form.go_on(&ticket, window, cx);
    });
    settle(guide.cx);
    assert_eq!(guide.ran().split_off(before), ["sandbox check"]);
    assert!(guide.shows("sandbox-missing-0"));
}

#[gpui::test]
fn an_answer_that_cannot_be_read_claims_nothing(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::open("sandbox-unread", Some(json!({"ready": "perhaps"})), cx);
    assert_eq!(guide.ran(), ["sandbox check"]);
    assert!(!guide.shows("sandbox-help"));
    assert_eq!(guide.enter()[0], "setup --file");
}

#[gpui::test]
fn an_older_core_whose_service_cannot_sandbox_starts_nothing(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::behind("sandbox-older-behind", None, cx);
    // Such a Core may refuse the start without a word about the sandbox.
    let mut refused = sandbox_refused();
    refused["code"] = json!("agent_conflict");
    refused["message"] = json!(null);
    std::fs::write(guide.root.join("setup_reply.json"), refused.to_string()).unwrap();
    assert!(guide.shows("sandbox-help"));
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert!(guide.shows("sandbox-help"));
    assert!(!guide.shows("sandbox-restart"));
    guide.click("sandbox-details");
    assert!(guide.shows("sandbox-reason"));
    guide.form.read_with(guide.cx, |form, _| {
        assert_eq!(form.sandbox.cannot_confine.as_deref(), Some(BEHIND));
    });

    // Mended and restarted in a terminal: Check again finds out.
    guide.service_mended();
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert!(!guide.shows("sandbox-help"));
    assert_eq!(guide.enter()[0], "setup --file");
}

#[gpui::test]
fn a_ready_computer_restarts_a_service_that_is_behind_before_any_start(
    cx: &mut gpui::TestAppContext,
) {
    let mut guide = Guide::behind("sandbox-behind", Some(ready()), cx);
    assert_eq!(guide.ran(), ["sandbox check"]);
    assert!(guide.shows("sandbox-restart"));
    assert_eq!(guide.enter(), ["service restart", "sandbox check"]);
    assert!(!guide.shows("sandbox-help"));
    assert_eq!(guide.enter()[0], "setup --file");
}

#[gpui::test]
fn a_restart_that_did_not_help_is_not_offered_again(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::behind("sandbox-restart-no-help", Some(ready()), cx);
    std::fs::write(guide.root.join("still_cannot_confine"), "").unwrap();
    assert_eq!(guide.enter(), ["service restart", "sandbox check"]);
    assert!(guide.shows("sandbox-help"));
    assert!(!guide.shows("sandbox-restart"));
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert_eq!(guide.enter(), ["sandbox check"]);
}

#[gpui::test]
fn a_restart_asks_first_where_agents_run(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::behind("sandbox-agents", Some(ready()), cx);
    guide.agents(json!([
        {"name": "worker", "state": "busy", "online": true},
        {"name": "resting", "state": "offline", "online": false}
    ]));
    assert_eq!(guide.enter(), [""; 0], "it asks before it restarts");
    assert!(guide.shows("sandbox-restart-ask"));
    guide.click("sandbox-restart-not-now");
    assert!(!guide.shows("sandbox-restart-ask"));
    assert_eq!(guide.enter(), [""; 0]);
    assert_eq!(guide.enter(), ["service restart", "sandbox check"]);
}

#[gpui::test]
fn a_restart_asks_first_where_agents_run_in_another_profile(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::behind("sandbox-agents-here", Some(ready()), cx);
    let other = crate::desktop::tests::FakeCore::start("sandbox-agents-there");
    let agents = json!({"items": [{"name": "worker", "state": "busy", "online": true}]});
    let agents = crate::desktop::tests::FakeReply::ok(agents);
    other.route("GET", "/api/agents", agents);
    let mut served = other.identity_json();
    served["state"] = json!("serving");
    served["socket"] = json!(other.socket_path());
    served["tmux_socket"] = json!(other.connection().tmux_socket());
    served["credential_reference"] = json!({"type": "socket"});
    std::fs::write(guide.root.join("profile.json"), served.to_string()).unwrap();
    let listed = json!({"profiles": [served]});
    std::fs::write(guide.root.join("profiles.json"), listed.to_string()).unwrap();
    // Counted there, and not only unknown, which asks too.
    guide.form.read_with(guide.cx, |form, _| {
        assert_eq!(
            form.client.agents_running(form.connection.as_ref()),
            Some(1)
        );
    });
    assert_eq!(guide.enter(), [""; 0]);
    assert!(guide.shows("sandbox-restart-ask"));
    assert_eq!(guide.enter(), ["service restart", "sandbox check"]);
}

#[gpui::test]
fn agents_that_cannot_be_read_may_be_running(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::behind("sandbox-agents-unread", Some(ready()), cx);
    guide.server.unroute("GET", "/api/agents");
    assert_eq!(guide.enter(), [""; 0]);
    assert!(guide.shows("sandbox-restart-ask"));
}

#[gpui::test]
fn a_restart_that_failed_says_so_and_is_offered_again(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::behind("sandbox-restart-fails", Some(ready()), cx);
    std::fs::write(guide.root.join("restart_fails"), "").unwrap();
    assert_eq!(guide.enter(), ["service restart"]);
    assert!(guide.shows("sandbox-restart-failed"));
    assert_eq!(guide.enter(), ["service restart"]);
    std::fs::remove_file(guide.root.join("restart_fails")).unwrap();
    assert_eq!(guide.enter(), ["service restart", "sandbox check"]);
}

#[gpui::test]
fn a_service_the_app_cannot_restart_can_be_restarted_by_hand(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::behind("sandbox-restart-by-hand", Some(ready()), cx);
    std::fs::write(guide.root.join("restart_fails"), "").unwrap();
    guide.enter();
    let core = guide.root.join("agent-interface");
    let core = core.to_str().unwrap();
    assert_eq!(
        guide.copies("sandbox-copy-1"),
        Some(format!("{core} down && {core} up --detach"))
    );
    guide.service_mended();
    guide.click("sandbox-restarted");
    assert_eq!(guide.enter()[0], "setup --file");
}

#[gpui::test]
fn a_yes_to_no_sandbox_starts_on_a_computer_that_lacks_one(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::open("sandbox-without", Some(lacks(json!(null), "nothing")), cx);
    let switch = |guide: &mut Guide| {
        guide.form.update(guide.cx, |form, cx| {
            assert!(form.offers_unsandboxed(cx));
            form.switch_sandbox(cx);
        });
    };
    // A yes for one agent is none for another.
    switch(&mut guide);
    guide.form.update(guide.cx, |form, cx| {
        form.name
            .update(cx, |field, cx| field.set_value("lead", cx));
    });
    assert_eq!(guide.enter(), ["sandbox check"]);
    switch(&mut guide);
    assert_eq!(guide.enter()[0], "setup --file");
    let sent = std::fs::read_to_string(guide.root.join("setup_reply.json.sent")).unwrap();
    let sent: Value = serde_json::from_str(sent.trim()).unwrap();
    assert_eq!(sent["agent"]["mode"], "unsandboxed");
    assert!(
        !guide
            .form
            .read_with(guide.cx, |form, _| form.without_sandbox)
    );
}
