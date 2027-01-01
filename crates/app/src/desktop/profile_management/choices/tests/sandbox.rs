//! What the guide does with what Core says this computer lacks for the
//! sandbox, through the keys and clicks of a person and the commands the app
//! runs for them.
use super::*;

/// Core's answer once nothing is missing.
pub(super) fn ready() -> Value {
    json!({"ready": true, "missing": [], "command": null, "then": "nothing"})
}

/// One thing missing, `command` for all of it, and `then` after it.
pub(super) fn lacks(command: Value, then: &str) -> Value {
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
        Self::found(label, check, "", None, cx)
    }

    /// As [`Self::open`], with a service that starts no agent in a sandbox.
    fn behind(label: &str, check: Option<Value>, cx: &'a mut gpui::TestAppContext) -> Self {
        Self::found(label, check, BEHIND, None, cx)
    }

    /// As [`Self::open`], with a service that runs but doesn't serve the
    /// profile, which it lists as `entry`.
    fn unserved(label: &str, check: Value, entry: Value, cx: &'a mut gpui::TestAppContext) -> Self {
        Self::found(label, Some(check), "", Some(entry), cx)
    }

    fn found(
        label: &str,
        check: Option<Value>,
        behind: &str,
        unserved: Option<Value>,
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
        let tools = root.join("tools.json");
        let silent = root.join("silent");
        if let Some(entry) = unserved {
            std::fs::write(root.join("profile.json"), entry.to_string()).unwrap();
            std::fs::write(&silent, "").unwrap();
        }
        server.route_fn("GET", "/health", move |_| {
            if silent.exists() {
                return crate::desktop::tests::FakeReply::json(503, json!({}));
            }
            // As Core answers.
            let mut health = json!({
                "healthy": true,
                "components": {"home": {"healthy": true}, "journal": {"healthy": true},
                               "service": {"healthy": true}},
                "version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
                "started": "2026-12-24T23:36:30.917857248Z"
            });
            let reason = std::fs::read_to_string(&found).unwrap();
            if !reason.is_empty() {
                health["cannot_confine"] = json!(reason);
            }
            if let Ok(tools) = std::fs::read_to_string(&tools) {
                health["tools_missing"] = serde_json::from_str(&tools).unwrap();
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

    /// The tools the service says a sandboxed agent wouldn't find, from now on.
    fn tools(&self, tools: Value) {
        std::fs::write(self.root.join("tools.json"), tools.to_string()).unwrap();
    }

    /// The same, once it was restarted.
    fn tools_after(&self, tools: Value) {
        std::fs::write(self.root.join("tools_after.json"), tools.to_string()).unwrap();
    }

    /// Every start is refused with `message`.
    fn refuses(&self, message: &str) {
        let mut refused = sandbox_refused();
        refused["message"] = json!(message);
        std::fs::write(self.root.join("setup_reply.json"), refused.to_string()).unwrap();
    }

    /// Every start is refused with `answer`.
    fn refuses_as(&self, mut answer: Value) {
        answer["request_id"] = json!("__REQ_ID__");
        std::fs::write(self.root.join("setup_reply.json"), answer.to_string()).unwrap();
    }

    /// Whether Run without a sandbox is there.
    fn offers(&self) -> bool {
        let offers = |form: &Form, cx: &gpui::App| form.offers_unsandboxed(cx);
        self.form.read_with(self.cx, offers)
    }

    /// What the main button says in place of starting.
    fn button(&self) -> Option<&'static str> {
        let button = |form: &Form, cx: &gpui::App| form.sandbox_button(cx);
        let (label, working) = self.form.read_with(self.cx, button)?;
        assert!(!working);
        Some(label)
    }

    /// The service serves the profile again.
    fn served_again(&self) {
        for file in ["profile.json", "silent"] {
            std::fs::remove_file(self.root.join(file)).unwrap();
        }
    }

    /// How often the tools' accounts were asked for.
    fn accounts_read(&self) -> usize {
        let asked = self.server.requests();
        let accounts = |path: &str| path.starts_with("/api/runtime-accounts");
        asked.iter().filter(|one| accounts(&one.path)).count()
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
        self.cx.update(|window, _| window.refresh());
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
    guide.enter();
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
    assert_eq!(guide.enter(), [""; 0], "it copies first");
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
    guide.enter();
    assert_eq!(guide.enter(), ["sandbox check"]);
}

#[gpui::test]
fn the_main_button_copies_the_command_before_it_checks_again(cx: &mut gpui::TestAppContext) {
    let command = "first 'one  two' && second \\\"three\\\"";
    let mut guide = Guide::open(
        "sandbox-copy-first",
        Some(lacks(json!(command), "nothing")),
        cx,
    );
    let says = |guide: &mut Guide| {
        guide
            .form
            .read_with(guide.cx, |form, cx| form.sandbox_button(cx))
    };
    let cannot = "This computer can't sandbox agents yet.";
    // Still missing after a check, it offers the copy again.
    for _ in 0..2 {
        assert!(guide.shows(cannot));
        guide
            .cx
            .write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
        assert_eq!(says(&mut guide), Some(("Copy the command", false)));
        assert_eq!(guide.enter(), [""; 0], "it only copies");
        let copied = guide.cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some(command), "whole");
        assert_eq!(says(&mut guide), Some(("Check again", false)));
        assert!(
            guide.shows("Copied. Run it in a terminal, then choose Check again."),
            "what to do with it, under the button"
        );
        assert!(!guide.shows(cannot));
        assert_eq!(guide.enter(), ["sandbox check"]);
        assert!(guide.shows("sandbox-missing-0"));
    }
    assert_eq!(says(&mut guide), Some(("Copy the command", false)));
    assert!(guide.shows(cannot));
}

/// The other box is for a tool that Core's service doesn't find.
#[gpui::test]
fn a_command_copied_from_the_other_box_leaves_the_sandboxs_copied(cx: &mut gpui::TestAppContext) {
    let check = lacks(json!("one"), "nothing");
    let mut guide = Guide::open("sandbox-two-boxes", Some(check), cx);
    guide
        .server
        .route("GET", ACCOUNTS, pools(not_seen(), not_seen()));
    guide
        .form
        .update(guide.cx, |form, cx| form.read_accounts(cx));
    seconds_go_by(180, guide.cx);
    assert_eq!(guide.enter(), [""; 0], "it only copies");
    let service = guide.copies("service-copy-0").unwrap();
    assert!(service.ends_with(" service install"), "{service}");

    let says = guide
        .form
        .read_with(guide.cx, |form, cx| form.sandbox_button(cx));
    assert_eq!(says, Some(("Check again", false)));
    assert!(guide.shows("Copied. Run it in a terminal, then choose Check again."));
}

/// Start stands above it then, not Check again.
#[gpui::test]
fn a_copied_command_is_not_spoken_of_while_the_start_needs_no_sandbox(
    cx: &mut gpui::TestAppContext,
) {
    let check = lacks(json!("one"), "nothing");
    let mut guide = Guide::open("sandbox-copied-without", Some(check), cx);
    assert_eq!(guide.enter(), [""; 0], "it only copies");
    for on in [false, true, false] {
        guide.form.update(guide.cx, |form, cx| {
            if form.without_sandbox != on {
                form.switch_sandbox(cx);
            }
            assert_eq!(form.sandbox_button(cx).is_none(), on);
        });
        let copied = guide.shows("Copied. Run it in a terminal, then choose Check again.");
        assert_eq!(copied, !on, "without a sandbox: {on}");
        let cannot = guide.shows("This computer can't sandbox agents yet.");
        assert_eq!(cannot, on, "without a sandbox: {on}");
    }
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

/// Git is a tool to add, no cause to go without a sandbox: on a Mac without it, an
/// agent outside one would bring up Apple's window.
#[gpui::test]
fn a_missing_git_offers_no_start_without_a_sandbox(cx: &mut gpui::TestAppContext) {
    let other = lacks(json!("one"), "restart_service");
    let mut git = other.clone();
    let mut entry = other["missing"][0].clone();
    entry["what"] = json!("git");
    git["missing"].as_array_mut().unwrap().push(entry);
    let mut guide = Guide::behind("sandbox-git", Some(other), cx);
    assert!(guide.offers());
    guide
        .form
        .update(guide.cx, |form, cx| form.switch_sandbox(cx));

    // Git is found missing after the switch was turned on.
    guide.answers(git);
    guide
        .form
        .update(guide.cx, |form, cx| form.check_sandbox(cx));
    settle(guide.cx);
    assert!(guide.shows("sandbox-missing-1"));
    assert!(!guide.offers());
    let mode = |form: &Form, cx: &gpui::App| form.mode(cx);
    assert_eq!(guide.form.read_with(guide.cx, mode), Mode::Sandboxed);
    assert_eq!(guide.button(), Some("Copy the command"));

    // It is there, and the service has to look again.
    guide.answers(ready());
    guide
        .form
        .update(guide.cx, |form, cx| form.check_sandbox(cx));
    settle(guide.cx);
    assert!(guide.shows("sandbox-restart") && guide.offers());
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
        open_help(form, Help::Fix, cx);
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
    guide.form.read_with(guide.cx, |form, cx| {
        let sandbox = form.sandbox.as_ref().unwrap().0.read(cx);
        assert_eq!(sandbox.cannot_confine.as_deref(), Some(BEHIND));
    });

    // Mended and restarted in a terminal: Check again finds out.
    guide.service_mended();
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert!(!guide.shows("sandbox-help"));
    assert_eq!(guide.enter()[0], "setup --file");
}

/// Only its words say what to do, and the page doesn't know the cause.
#[gpui::test]
fn a_refused_start_says_why_in_the_open(cx: &mut gpui::TestAppContext) {
    const WHY: &str = "The sandbox can't use \
                       /opt/example/a-tool-manager/versions-side-by-side/current/shims/bin/tool. \
                       Put the tool itself on the service's PATH.";
    let mut guide = Guide::open("sandbox-refused-why", Some(ready()), cx);
    let mut refused = sandbox_refused();
    refused["message"] = json!(WHY);
    let reply = guide.root.join("setup_reply.json");
    std::fs::write(&reply, refused.to_string()).unwrap();
    assert_eq!(guide.enter(), ["setup --file", "sandbox check"]);
    assert!(guide.shows(WHY));
    let mut bounds = |selector| guide.cx.debug_bounds(selector).unwrap();
    assert!(bounds(WHY).right() < bounds("sandbox-help").right());
    assert!(!guide.shows("sandbox-details"));
    // The commands open beside it, not in its place.
    guide.click("sandbox-fix");
    assert!(guide.shows("sandbox-copy-0") && guide.shows(WHY));

    refused["message"] = json!("");
    std::fs::write(&reply, refused.to_string()).unwrap();
    assert_eq!(guide.enter(), ["setup --file", "sandbox check"]);
    assert!(guide.shows("sandbox-fix"));
    assert!(!guide.shows("sandbox-refusal"), "an empty box");
}

/// A person passes it on as Core wrote it, and the main button goes on as before.
#[gpui::test]
fn why_a_start_was_refused_is_copied_whole(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::open("sandbox-copy-why", Some(ready()), cx);
    guide.refuses(NO_GIT);
    guide.tools(json!([
        unfound("git", false, FIRST),
        unfound("gh", true, THEN)
    ]));
    assert_eq!(guide.enter(), START);
    assert!(guide.shows(NO_GIT) && guide.shows(THEN));
    for (copy, words) in [
        ("sandbox-refusal-copy", NO_GIT),
        ("sandbox-step-copy-0", FIRST),
        ("sandbox-step-copy-1", THEN),
    ] {
        assert!(guide.shows(copy), "nothing copies {words:?}");
        assert_eq!(guide.copies(copy).as_deref(), Some(words));
    }
    assert_eq!(guide.button(), Some("Check again"));
    assert_eq!(guide.enter(), ["sandbox check"]);
}

#[gpui::test]
fn why_the_service_cannot_sandbox_is_copied_whole(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::behind("sandbox-copy-details", None, cx);
    guide.click("sandbox-details");
    assert!(guide.shows("sandbox-reason"));
    assert!(guide.shows("sandbox-reason-copy"), "nothing copies it");
    assert_eq!(guide.copies("sandbox-reason-copy").as_deref(), Some(BEHIND));
    assert!(guide.shows("sandbox-reason"), "it stays open");
}

#[gpui::test]
fn why_a_profile_is_not_served_is_copied_whole(cx: &mut gpui::TestAppContext) {
    let entry = not_served("failed", "database_unreachable", json!("Example reason."));
    let mut guide = Guide::unserved("sandbox-copy-unserved", ready(), entry, cx);
    assert!(guide.shows("profile-unserved"));
    assert!(guide.shows("profile-unserved-copy"), "nothing copies it");
    let copied = guide.copies("profile-unserved-copy");
    assert_eq!(copied.as_deref(), Some("Example reason."));
}

/// With a command, that is what there is to copy. Without one the person has to
/// ask elsewhere what to do.
#[gpui::test]
fn what_is_missing_is_copied_where_core_knows_no_command(cx: &mut gpui::TestAppContext) {
    let check = lacks(json!(null), "nothing");
    let mut guide = Guide::open("sandbox-copy-missing", Some(check), cx);
    assert!(guide.shows("sandbox-missing-0") && guide.shows("sandbox-no-command"));
    assert!(
        guide.shows("sandbox-missing-copy-0"),
        "nothing copies what is missing"
    );
    assert_eq!(
        guide.copies("sandbox-missing-copy-0").as_deref(),
        Some("Example title\nExample reason.")
    );

    guide.answers(lacks(json!("one"), "nothing"));
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert!(guide.shows("sandbox-copy") && !guide.shows("sandbox-missing-copy-0"));
}

/// Whether the main button is a tool's sign-in, and no start.
fn asks_for_the_sign_in(guide: &mut Guide) -> bool {
    let first = |form: &Form, cx: &gpui::App| form.sign_in_first(cx).is_some();
    guide.button().is_none() && guide.form.read_with(guide.cx, first)
}

/// A guide as [`Guide::behind`], where nobody is signed in. While the service
/// can't sandbox an agent it says that no account can be signed in to either.
fn behind_and_signed_out<'a>(
    label: &str,
    check: Value,
    cx: &'a mut gpui::TestAppContext,
) -> Guide<'a> {
    let guide = Guide::behind(label, Some(check), cx);
    let without = || {
        let capabilities = json!({"sign_in": false, "managed_modes": ["unsandboxed"],
                                  "reason": "confinement_unavailable"});
        (json!(null), capabilities)
    };
    let accounts = pools(without(), without());
    guide.server.route("GET", ACCOUNTS, accounts);
    guide.form.update(guide.cx, |form, cx| form.load(true, cx));
    settle(guide.cx);
    // What it says once it can.
    let accounts = pools(usable(json!(null)), usable(json!(null)));
    guide.server.route("GET", ACCOUNTS, accounts);
    guide
}

#[gpui::test]
fn the_sign_in_is_asked_for_once_the_service_restarted_from_here(cx: &mut gpui::TestAppContext) {
    let mut guide = behind_and_signed_out("sandbox-then-sign-in", ready(), cx);
    assert_eq!(guide.button(), Some("Restart the service"));
    assert_eq!(guide.enter(), RESTART);
    assert!(asks_for_the_sign_in(&mut guide), "Start is offered");
    assert!(!guide.ran().iter().any(|ran| ran == START[0]));
}

/// Who runs the command in a terminal may restart the service there as well.
#[gpui::test]
fn the_sign_in_is_asked_for_once_the_service_restarted_by_hand(cx: &mut gpui::TestAppContext) {
    let check = lacks(json!("one"), "restart_service");
    let mut guide = behind_and_signed_out("sandbox-by-hand", check, cx);
    assert_eq!(guide.button(), Some("Copy the command"));
    assert_eq!(guide.enter(), [""; 0]);
    guide.answers(ready());
    guide.service_mended();
    assert_eq!(guide.button(), Some("Check again"));
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert!(asks_for_the_sign_in(&mut guide), "Start is offered");
    assert!(!guide.ran().iter().any(|ran| ran == START[0]));
}

/// Each press asks for the next step, so a key held on must not go through them.
#[gpui::test]
fn a_held_enter_copies_the_command_and_does_no_more(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::open("sandbox-held", Some(lacks(json!("one"), "nothing")), cx);
    assert_eq!(guide.enter(), [""; 0]);
    assert_eq!(guide.button(), Some("Check again"));
    let before = guide.ran().len();
    for key in ["enter", "enter", "escape"] {
        guide.cx.simulate_event(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
            is_held: true,
            prefer_character_input: false,
        });
        settle(guide.cx);
    }
    assert_eq!(guide.ran().len(), before);
    assert!(guide.form.read_with(guide.cx, |form, _| !form.finished));
}

/// Whoever is signed in must not be held where nothing can tell.
#[gpui::test]
fn accounts_that_cannot_be_read_after_a_restart_hold_no_start(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::behind("sandbox-then-unread", Some(ready()), cx);
    let failed = crate::desktop::tests::FakeReply::json(503, json!({"detail": "unavailable"}));
    guide.server.route("GET", ACCOUNTS, failed);
    assert_eq!(guide.enter(), RESTART);
    guide.form.read_with(guide.cx, |form, cx| {
        assert!(form.sign_in_first(cx).is_none());
    });
    assert_eq!(guide.enter()[0], START[0]);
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
fn after_an_install_core_is_asked_and_restarted_with_the_path_since(cx: &mut gpui::TestAppContext) {
    let check = lacks(json!(null), "restart_service");
    let mut guide = Guide::behind("sandbox-path", Some(check), cx);
    const PATH: &str = "/usr/bin:/bin:/example/tools";
    guide.form.update(guide.cx, |form, cx| {
        form.installer = |_| (install::Outcome::Failed("No room.".into()), PATH.into());
        form.install("claude".into(), cx);
    });
    settle(guide.cx);
    let used = |guide: &Guide, command: &str| {
        std::fs::read_to_string(guide.root.join(format!("path-{command}"))).unwrap()
    };
    guide.answers(ready());
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert_eq!(used(&guide, "sandbox"), PATH);
    assert_eq!(guide.enter(), ["service restart", "sandbox check"]);
    assert_eq!(used(&guide, "service"), PATH);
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

/// The guide's profile as the service lists it while it doesn't serve it.
fn not_served(state: &str, code: &str, reason: Value) -> Value {
    json!({"state": state, "profile_id": "0a1b2c3d4e5f", "display_name": "Work",
           "code": code, "reason": reason})
}

/// Core's reason holds the start, and nothing else is said or offered: no
/// start would work, in a sandbox or without one.
fn assert_held(guide: &mut Guide) {
    assert!(guide.shows("profile-unserved"));
    for other in [
        "sandbox-missing-0",
        "sandbox-restart",
        "sandbox-fix",
        "sandbox-copy-1",
    ] {
        assert!(!guide.shows(other), "{other}");
    }
    guide.form.update(guide.cx, |form, cx| {
        assert!(!form.offers_unsandboxed(cx));
        // Switched on before, it gets past nothing.
        form.without_sandbox = true;
    });
    // No start, so none of its words either: they say to start the service.
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert!(guide.shows("profile-unserved"));
    guide
        .form
        .update(guide.cx, |form, _| form.without_sandbox = false);
}

#[gpui::test]
fn a_profile_the_service_could_not_open_starts_nothing_until_it_is_served(
    cx: &mut gpui::TestAppContext,
) {
    let mut entry = not_served("failed", "database_unreachable", json!("Example reason."));
    // As Core sends one it could not open.
    entry["display_name"] = json!(null);
    entry["accounts"] = json!(null);
    let check = lacks(json!("one"), "restart_service");
    let mut guide = Guide::unserved("sandbox-profile-failed", check, entry, cx);
    assert_held(&mut guide);
    guide.answers(ready());
    guide.served_again();
    let read = guide.accounts_read();
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert!(!guide.shows("sandbox-help"));
    assert!(guide.accounts_read() > read, "nothing answered for them");
    assert_eq!(guide.enter()[0], "setup --file");
}

#[gpui::test]
fn a_profile_kept_without_being_served_starts_nothing(cx: &mut gpui::TestAppContext) {
    let entry = not_served("inactive", "pro_required", json!("Example reason."));
    let mut guide = Guide::unserved("sandbox-profile-locked", ready(), entry, cx);
    assert_held(&mut guide);
}

#[gpui::test]
fn a_profile_not_served_without_a_reason_claims_nothing(cx: &mut gpui::TestAppContext) {
    let entry = not_served("failed", "database_unreachable", json!(null));
    let mut guide = Guide::unserved("sandbox-profile-unsaid", ready(), entry, cx);
    assert!(!guide.shows("sandbox-help"));
    assert_eq!(guide.enter()[0], "setup --file");
}

/// Core's refusal, word for word, on a Linux computer whose service found no Git.
const NO_GIT: &str = "the agent's machine cannot sandbox claude: a sandboxed launch is refused: the service reads the system configuration of the git the agent runs, and the service found no git when it started: install it on the service's PATH and restart the service";

/// What Core says to do about a tool.
const FIRST: &str = "Do the first thing.";
const THEN: &str = "Do the thing after it.";

/// One of the service's tools, without a version found.
fn unfound(name: &str, restart: bool, message: &str) -> Value {
    json!({"name": name, "needed": "2.0", "found": null, "restart": restart, "message": message})
}

const START: [&str; 2] = ["setup --file", "sandbox check"];
const RESTART: [&str; 2] = ["service restart", "sandbox check"];

/// The tool may be the cause or not. So its step comes first, and the start is
/// never out of reach.
#[gpui::test]
fn a_refused_start_names_the_step_for_a_tool_the_service_does_not_find(
    cx: &mut gpui::TestAppContext,
) {
    let mut guide = Guide::open("sandbox-tools", Some(ready()), cx);
    guide.refuses(NO_GIT);
    guide.tools(json!([
        unfound("git", false, FIRST),
        unfound("gh", true, THEN)
    ]));
    // They hold nothing back before a start is refused, and aren't shown.
    guide
        .form
        .update(guide.cx, |form, cx| form.check_sandbox(cx));
    settle(guide.cx);
    assert!(!guide.shows("sandbox-help"));

    // One of them needs more than a restart, which could do harm.
    for _ in 0..2 {
        assert_eq!(guide.enter(), START);
        assert_eq!(guide.button(), Some("Check again"));
        assert!(guide.shows(NO_GIT) && guide.shows(FIRST) && guide.shows(THEN));
        assert!(!guide.shows("sandbox-fix"));
        let offers = |form: &Form, cx: &gpui::App| form.offers_unsandboxed(cx);
        assert!(guide.form.read_with(guide.cx, offers));
        // It found nothing new, so the next press starts, as it may be mended.
        assert_eq!(guide.enter(), ["sandbox check"]);
        assert_eq!(guide.button(), None);
        assert!(guide.shows(NO_GIT) && guide.shows(FIRST));
    }

    // Now it finds that a restart is next, and after that another thing.
    assert_eq!(guide.enter(), START);
    guide.tools(json!([unfound("git", true, FIRST)]));
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert_eq!(guide.button(), Some("Restart the service"));
    guide.tools_after(json!([unfound("gh", true, THEN)]));
    assert_eq!(guide.enter(), RESTART);
    assert!(guide.shows(THEN) && !guide.shows(FIRST) && !guide.shows(NO_GIT));
    assert!(!guide.shows("sandbox-restart-failed"));
    assert_eq!(guide.button(), None);

    // Refused once more, with that one alone; then nothing is left.
    assert_eq!(guide.enter(), START);
    assert_eq!(guide.button(), Some("Restart the service"));
    guide.tools_after(json!([]));
    assert_eq!(guide.enter(), RESTART);
    assert!(!guide.shows("sandbox-help"));
    assert_eq!(guide.enter(), START);
}

#[gpui::test]
fn a_restart_for_a_tool_asks_first_and_says_when_it_failed(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::open("sandbox-tools-asks", Some(ready()), cx);
    guide.refuses(NO_GIT);
    guide.tools(json!([unfound("git", true, FIRST)]));
    guide.agents(json!([{"name": "worker", "state": "busy", "online": true}]));
    std::fs::write(guide.root.join("restart_fails"), "").unwrap();
    assert_eq!(guide.enter(), START);
    assert_eq!(guide.enter(), [""; 0], "it asks before it restarts");
    assert!(guide.shows("sandbox-restart-ask") && guide.shows(FIRST));
    guide.click("sandbox-restart-not-now");
    assert_eq!(guide.button(), Some("Restart the service"));
    assert_eq!(guide.enter(), [""; 0]);
    assert_eq!(guide.button(), Some("Restart now"));
    assert_eq!(guide.enter(), ["service restart"]);
    assert!(guide.shows("sandbox-restart-failed") && guide.shows(NO_GIT));
    assert_eq!(guide.button(), Some("Restart the service"));

    // Back from Earlier setups the refusal's own words are gone, its step isn't.
    guide.form.update(guide.cx, |form, cx| form.returned(cx));
    settle(guide.cx);
    assert!(!guide.shows(NO_GIT) && guide.shows(FIRST));
    assert_eq!(guide.enter(), [""; 0]);
    assert_eq!(guide.button(), Some("Restart now"));
    assert!(guide.shows("sandbox-restart-ask"));
    assert_eq!(guide.enter(), ["service restart"]);
    assert!(guide.shows("sandbox-restart-failed"));
}

/// A version is only too old for GitHub, which stops no start.
#[gpui::test]
fn a_refused_start_without_such_a_tool_is_tried_again(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::open("sandbox-tools-none", Some(ready()), cx);
    guide.refuses(NO_GIT);
    let mut old = unfound("git", true, FIRST);
    old["found"] = json!("1.9");
    guide.tools(json!([old]));
    assert_eq!(guide.enter(), START);
    assert_eq!(guide.button(), None);
    assert!(guide.shows(NO_GIT) && !guide.shows(FIRST));
    // Opening the commands doesn't forget that a start was refused.
    guide.click("sandbox-fix");
    guide.tools(json!([unfound("git", false, FIRST)]));
    guide
        .form
        .update(guide.cx, |form, cx| form.check_sandbox(cx));
    settle(guide.cx);
    assert!(guide.shows(FIRST));
    assert_eq!(guide.button(), Some("Check again"));
    // Another choice ends the refusal, and what was said with it.
    guide.form.update(guide.cx, |form, cx| {
        form.changed = true;
        cx.notify();
    });
    assert!(!guide.shows("sandbox-help"));
    assert_eq!(guide.button(), None);
}

/// Core's own refusal for a tool that stands in the sandbox's way: a GitHub
/// CLI behind a launcher.
fn unusable() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../../roster/src/profiles/setup/fixtures/setup-event-tool-unusable.json"
    ))
    .unwrap()
}

/// What that refusal says.
static LAUNCHER: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| unusable()["message"].as_str().unwrap().into());

/// Said of a start refused for that reason, and of one without it.
const IN_THE_WAY: &str = "A tool that agents need in the sandbox is missing or can't be used as installed, so orchestrator didn't start.";
const CANNOT: &str = "This computer can't sandbox orchestrator, so it didn't start.";

#[gpui::test]
fn a_tool_in_the_sandboxs_way_leaves_cores_words_and_try_again(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::open("sandbox-tool-unusable", Some(ready()), cx);
    guide.refuses_as(unusable());
    for _ in 0..2 {
        assert_eq!(guide.enter(), START);
        assert!(guide.shows(&LAUNCHER));
        assert!(guide.shows(IN_THE_WAY) && !guide.shows(CANNOT));
        assert!(!guide.shows("sandbox-fix"));
        assert!(!guide.offers());
        assert_eq!(guide.button(), None);
    }

    // Saved without that word, both can be read, and hold back no new start.
    let controller = guide.form.read_with(guide.cx, |form, _| form.controller());
    let controller = controller.unwrap();
    assert_eq!(controller.pending("0a1b2c3d4e5f", &|| true), Ok(Vec::new()));
    let saved = controller.ids().unwrap();
    assert_eq!(saved.len(), 2);
    for key in saved {
        let refused = controller.read(&key).unwrap().first_result.unwrap();
        assert_eq!(refused.message.as_deref(), Some(LAUNCHER.as_str()));
        assert!(!refused.tool_unusable);
    }
}

/// This computer can sandbox an agent, so going without is no way out.
#[gpui::test]
fn a_tool_in_the_sandboxs_way_has_its_step_and_no_start_without_a_sandbox(
    cx: &mut gpui::TestAppContext,
) {
    let mut guide = Guide::open("sandbox-tool-unusable-step", Some(ready()), cx);
    guide.refuses_as(unusable());
    guide.tools(json!([unfound("gh", false, FIRST)]));
    assert_eq!(guide.enter(), START);
    assert!(guide.shows(&LAUNCHER) && guide.shows(FIRST));
    assert_eq!(guide.button(), Some("Check again"));
    assert!(!guide.offers());
    assert!(guide.shows(IN_THE_WAY));
    assert_eq!(guide.enter(), ["sandbox check"]);
    assert_eq!(guide.button(), None);
    assert!(!guide.offers());

    guide.tools(json!([unfound("gh", true, FIRST)]));
    assert_eq!(guide.enter(), START);
    assert_eq!(guide.button(), Some("Restart the service"));
    assert!(!guide.offers());
    guide.tools_after(json!([unfound("gh", true, THEN)]));
    assert_eq!(guide.enter(), RESTART);
    assert!(guide.shows(THEN));
    assert_eq!(guide.button(), None);
    assert!(!guide.offers());
}

#[gpui::test]
fn what_is_found_after_a_tool_in_the_sandboxs_way_is_mended_as_ever(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::open("sandbox-tool-unusable-found", Some(ready()), cx);
    guide.refuses_as(unusable());
    std::fs::write(guide.root.join("cannot_confine"), BEHIND).unwrap();
    assert_eq!(guide.enter(), START);
    assert!(guide.shows("sandbox-restart"));
    assert!(!guide.offers());
    assert_eq!(guide.enter(), RESTART);

    guide.answers(lacks(json!(null), "nothing"));
    assert_eq!(guide.enter(), START);
    assert!(guide.shows("sandbox-missing-0"));
    assert_eq!(guide.button(), Some("Check again"));
    assert!(!guide.offers());
    // Another choice ends the refusal. Who can't add what is missing goes on so.
    guide.form.update(guide.cx, |form, cx| {
        form.name
            .update(cx, |field, cx| field.set_value("lead", cx));
    });
    assert!(guide.shows("sandbox-missing-0"));
    assert!(guide.offers());
}

#[gpui::test]
fn a_refusal_for_a_reason_the_app_does_not_know_is_like_one_without(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::open("sandbox-reason-unknown", Some(ready()), cx);
    for reason in [json!(null), json!("a_later_word"), json!(3)] {
        let mut refused = unusable();
        refused["reason"] = reason;
        guide.refuses_as(refused);
        assert_eq!(guide.enter(), START);
        assert!(guide.shows(CANNOT) && guide.shows(&LAUNCHER));
        assert!(guide.shows("sandbox-fix"));
        assert!(guide.offers());
    }
}
