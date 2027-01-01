//! Add agent on a computer that can't sandbox an agent: what it lacks stands in
//! the form, and on the page after a start was refused, and holds nothing. By
//! the profile's page, as a person has both.

use super::*;
use crate::desktop::{
    profile_management::{Management, setup::tests::until_page_answered},
    tests::{FakeCore, FakeReply, allow_external_wakes, click_unanswered},
};
use gpui::{Modifiers, VisualTestContext};

const REMOTE: &str = "remotedesk01";
/// Core's answer where the machine can't sandbox the agent, or lacks its tool.
const REFUSED: &str = "The machine \"example\" cannot run an agent in its sandbox yet. Run `agent-interface sandbox check` there: it says what is missing and how to add it.";

/// A service and its program, for a computer as [`Adds::open`] says.
pub(super) struct Service {
    pub dir: tempfile::TempDir,
    pub root: std::path::PathBuf,
    pub server: FakeCore,
    pub client: Client,
}

struct Adds<'a> {
    root: std::path::PathBuf,
    server: FakeCore,
    page: Entity<Management>,
    cx: &'a mut VisualTestContext,
    _dir: tempfile::TempDir,
}

impl Service {
    pub fn new(check: Option<Value>, behind: bool) -> Self {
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
                "version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
                "started": "2026-12-24T23:36:30.917857248Z",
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
        // Each start of the service is an instance of its own, in its answer as
        // in the entry that names it.
        entry["instance_id"] = json!("instance-restarted");
        write("restarted.json", &entry);
        let (shown, identity) = (root.join("profile.json"), server.identity_json());
        server.route_fn("GET", "/api/profile", move |_| {
            let entry: Value = serde_json::from_slice(&std::fs::read(&shown).unwrap()).unwrap();
            let mut identity = identity.clone();
            identity["instance_id"] = entry["instance_id"].clone();
            FakeReply::ok(identity)
        });
        Self {
            dir,
            root,
            server,
            client,
        }
    }
}

impl<'a> Adds<'a> {
    /// The form, filled in, where Core answers `check`, or doesn't know the
    /// question. With `behind` its service says it can't sandbox an agent.
    fn open(check: Option<Value>, behind: bool, cx: &'a mut gpui::TestAppContext) -> Self {
        allow_external_wakes(cx);
        let Service {
            dir,
            root,
            server,
            client,
        } = Service::new(check, behind);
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
        until_page_answered(self.cx, &self.page);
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

    /// What the form holds: its name, folder, place, repository, machine, tool.
    fn filled(&mut self) -> [Option<String>; 6] {
        self.form().read_with(self.cx, |form, cx| {
            let typed = |field: &Entity<NameField>| Some(field.read(cx).value().to_owned());
            [
                typed(&form.name),
                form.project
                    .as_ref()
                    .map(|folder| folder.display().to_string()),
                typed(&form.place),
                typed(&form.repository),
                form.machine.clone(),
                form.runtime.clone(),
            ]
        })
    }

    /// What the page after a start says of it, once it didn't start.
    fn failure(&mut self) -> Option<String> {
        self.page.read_with(self.cx, |page, cx| {
            let (setup, _) = page.setup.as_ref()?;
            setup.read(cx).failure()
        })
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

pub(super) fn ready() -> Value {
    json!({"ready": true, "missing": [], "command": null, "then": "nothing"})
}

pub(super) fn lacks() -> Value {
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

#[gpui::test]
fn after_a_refused_start_the_computer_is_asked_again(cx: &mut gpui::TestAppContext) {
    let mut adds = Adds::open(Some(ready()), false, cx);
    // Something went missing since, or the first answer wasn't in.
    adds.answers(&lacks());
    adds.starts();
    assert_eq!(adds.ran(), ["sandbox check"; 2]);
    let said = adds.failure();
    assert_eq!(said.as_deref(), Some(REFUSED), "Core's reason stays");
    assert!(adds.shows("sandbox-missing-0"));
    assert!(!adds.shows("without-sandbox"));

    adds.answers(&ready());
    adds.click("sandbox-mend");
    assert!(!adds.shows("sandbox-help"));
    assert_eq!(adds.failure(), said);
}

#[gpui::test]
fn why_an_agent_was_not_added_is_copied_whole(cx: &mut gpui::TestAppContext) {
    let mut adds = Adds::open(Some(ready()), false, cx);
    adds.starts();
    assert_eq!(adds.failure().as_deref(), Some(REFUSED));
    assert!(adds.shows("setup-failure-copy"), "nothing copies it");
    adds.click("setup-failure-copy");
    let copied = adds.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(REFUSED));
    assert_eq!(adds.failure().as_deref(), Some(REFUSED), "it stays");
}

/// The restart's button leaves `left` standing, and the person starts instead:
/// once Core refuses that, the help begins anew.
fn a_refused_start_forgets(left: &[&'static str], mut adds: Adds) {
    adds.click("sandbox-mend");
    for &left in left {
        assert!(adds.shows(left), "no {left} before the start");
    }
    let sandbox = adds.form().read_with(adds.cx, |form, _| form.sandbox());
    adds.starts();
    assert_eq!(adds.failure().as_deref(), Some(REFUSED));
    assert!(adds.shows("sandbox-restart"));
    for &left in left {
        assert!(!adds.shows(left), "{left} is of before the start");
    }
    let button = sandbox
        .unwrap()
        .read_with(adds.cx, |sandbox, _| sandbox.button());
    assert_eq!(button, Some(("Restart the service", false)));
}

#[gpui::test]
fn a_refused_start_forgets_the_question_before_a_restart(cx: &mut gpui::TestAppContext) {
    let adds = Adds::open(Some(ready()), true, cx);
    // Agents are counted in the profiles that Core lists.
    let entry = std::fs::read(adds.root.join("profile.json")).unwrap();
    let entry: Value = serde_json::from_slice(&entry).unwrap();
    let listed = json!({"profiles": [entry]});
    std::fs::write(adds.root.join("profiles.json"), listed.to_string()).unwrap();
    let agents = json!({"items": [{"name": "helper", "state": "busy", "online": true}]});
    adds.server
        .route("GET", "/api/agents", FakeReply::ok(agents));
    let question =
        "1 agent is running on this computer. They keep running while the service restarts.";
    a_refused_start_forgets(&["sandbox-restart-ask", question], adds);
}

#[gpui::test]
fn a_refused_start_forgets_a_restart_that_failed(cx: &mut gpui::TestAppContext) {
    let adds = Adds::open(Some(ready()), true, cx);
    std::fs::write(adds.root.join("restart_fails"), "").unwrap();
    a_refused_start_forgets(&["sandbox-restart-failed"], adds);
}

#[gpui::test]
fn try_again_waits_only_while_the_service_restarts(cx: &mut gpui::TestAppContext) {
    let mut adds = Adds::open(Some(ready()), true, cx);
    std::fs::write(adds.root.join("restart_fails"), "").unwrap();
    adds.starts();
    click_unanswered("sandbox-mend", adds.cx);
    click_unanswered("setup-try-again", adds.cx);
    assert_eq!(adds.failure().as_deref(), Some(REFUSED), "it left");
    adds.settle();
    adds.click("setup-try-again");
    assert_eq!(adds.failure(), None);
}

#[gpui::test]
fn a_start_that_failed_with_nothing_missing_here_says_only_why(cx: &mut gpui::TestAppContext) {
    let mut adds = Adds::open(Some(ready()), false, cx);
    adds.starts();
    assert_eq!(adds.failure().as_deref(), Some(REFUSED));
    assert!(!adds.shows("sandbox-help"));
}

#[gpui::test]
fn only_a_start_core_refused_here_brings_the_help(cx: &mut gpui::TestAppContext) {
    let unknown = FakeReply::refused(504, "outcome_unknown", "not known");
    let ended = FakeReply::ok(json!({
        "ok": false, "name": "worker", "ready": "ready", "reason": null, "evidence": []
    }));
    // Another machine refused it, no answer came, and the CLI ended by itself.
    for (elsewhere, reply) in [(true, None), (false, Some(unknown)), (false, Some(ended))] {
        let mut adds = Adds::open(Some(lacks()), false, cx);
        if elsewhere {
            adds.choose(Some(REMOTE));
            adds.form().update_in(adds.cx, |form, _, cx| {
                form.place
                    .update(cx, |place, cx| place.set_value("acme/backend", cx));
                form.name
                    .update(cx, |name, cx| name.set_value("worker", cx));
            });
            adds.settle();
        }
        if let Some(reply) = reply {
            adds.server.route("POST", "/api/agents/start", reply);
        }
        adds.starts();
        assert_eq!(adds.sent(), 1);
        assert!(adds.failure().is_some() && !adds.shows("sandbox-help"));
    }
}

#[gpui::test]
fn try_again_brings_the_form_back_as_it_was_filled_in(cx: &mut gpui::TestAppContext) {
    for machine in [None, Some(REMOTE)] {
        let mut adds = Adds::open(Some(ready()), false, cx);
        if machine.is_some() {
            adds.choose(machine);
        }
        adds.form().update(adds.cx, |form, cx| {
            form.more = true;
            for (field, typed) in [
                (&form.name, "helper"),
                (&form.place, "acme/backend"),
                (&form.repository, "acme/app"),
            ] {
                field.update(cx, |field, cx| field.set_value(typed, cx));
            }
        });
        adds.settle();
        let filled = adds.filled();
        adds.starts();
        assert_eq!(adds.failure().as_deref(), Some(REFUSED));

        adds.click("setup-try-again");
        assert_eq!(adds.filled(), filled);
        // By the keys, which are in the form again.
        adds.starts();
        assert_eq!(adds.sent(), 2, "{machine:?}");
    }
}

#[gpui::test]
fn a_start_goes_through_to_the_service_restarted_since(cx: &mut gpui::TestAppContext) {
    // From the form, and from the page of a start that was refused before.
    for refused in [false, true] {
        let mut adds = Adds::open(Some(ready()), true, cx);
        if refused {
            adds.starts();
            assert_eq!(adds.failure().as_deref(), Some(REFUSED));
        }
        adds.click("sandbox-mend");
        assert!(adds.ran().contains(&"service restart".to_owned()));
        if refused {
            adds.click("setup-try-again");
        }

        // It can sandbox the agent now, so that runs and the page leaves for it.
        let runs = json!({
            "ok": true, "name": "worker", "ready": "ready", "reason": null, "evidence": []
        });
        adds.server
            .route("POST", "/api/agents/start", FakeReply::ok(runs));
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (page, seen) = (adds.page.clone(), opened.clone());
        let _left = adds.cx.update(|_, cx| {
            cx.subscribe(&page, move |_, open: &Open, _| {
                if let Open::Agent { name, .. } = open {
                    seen.borrow_mut().push(name.clone());
                }
            })
        });
        adds.starts();
        assert_eq!(adds.failure(), None);
        assert_eq!(*opened.borrow(), ["worker"], "refused before: {refused}");
        assert!(adds.page.read_with(adds.cx, |page, _| page.setup.is_none()));
        assert_eq!(adds.sent(), 1 + usize::from(refused));
    }
}

#[gpui::test]
fn a_start_goes_to_a_service_restarted_in_a_terminal(cx: &mut gpui::TestAppContext) {
    let mut adds = Adds::open(Some(lacks()), false, cx);
    adds.answers(&ready());
    std::fs::copy(
        adds.root.join("restarted.json"),
        adds.root.join("profile.json"),
    )
    .unwrap();
    adds.click("sandbox-mend");
    assert!(!adds.shows("sandbox-help"));
    // Another machine's tools come through it too.
    adds.choose(Some(REMOTE));
    adds.form().read_with(adds.cx, |form, _| {
        assert!(form.catalog().is_some(), "the tools there weren't read");
    });
    adds.choose(None);
    adds.starts();
    assert_eq!(adds.failure().as_deref(), Some(REFUSED), "not sent");
    assert_eq!(adds.sent(), 1);
}

#[gpui::test]
fn the_form_that_comes_back_knows_the_agent_a_refused_start_left(cx: &mut gpui::TestAppContext) {
    let mut adds = Adds::open(Some(ready()), false, cx);
    adds.starts();
    // Core keeps it, offline.
    let agents = json!({"items": [{"name": "existing"}, {"name": "worker"}]});
    adds.server
        .route("GET", "/api/agents", FakeReply::ok(agents));
    adds.click("setup-try-again");
    adds.choose(Some(REMOTE));
    // A start there under its name would move it.
    for (name, free) in [("worker", false), ("another", true)] {
        adds.form().update(adds.cx, |form, cx| {
            form.place
                .update(cx, |place, cx| place.set_value("acme/backend", cx));
            form.name.update(cx, |field, cx| field.set_value(name, cx));
        });
        adds.settle();
        assert_eq!(adds.can_start(), free, "{name}");
    }
}

#[gpui::test]
fn the_form_that_comes_back_keeps_a_machine_gone_offline(cx: &mut gpui::TestAppContext) {
    // With a folder of this computer chosen first, so a start here could go.
    let mut adds = Adds::open(Some(ready()), false, cx);
    adds.choose(Some(REMOTE));
    adds.form().update(adds.cx, |form, cx| {
        form.place
            .update(cx, |place, cx| place.set_value("acme/backend", cx));
        form.name
            .update(cx, |name, cx| name.set_value("worker", cx));
    });
    adds.settle();
    let filled = adds.filled();
    adds.starts();
    let here = adds.server.connection().identity().installation_id.clone();
    let machines = json!({"machines": [
        {"id": here, "name": "laptop", "home": true, "state": "online"},
        {"id": REMOTE, "name": "build-box", "home": false, "state": "offline"},
    ]});
    adds.server
        .route("GET", "/api/profile/machines", FakeReply::ok(machines));
    adds.click("setup-try-again");
    assert_eq!(adds.filled(), filled);

    adds.starts();
    let requests = adds.server.requests();
    let sent = requests
        .iter()
        .rfind(|one| one.path == "/api/agents/start")
        .unwrap();
    let sent: Value = serde_json::from_slice(&sent.body).unwrap();
    assert_eq!((adds.sent(), &sent["machine"]), (2, &json!(REMOTE)));
}

#[gpui::test]
fn a_name_is_free_on_the_machine_that_has_its_agent(cx: &mut gpui::TestAppContext) {
    let mut adds = Adds::open(Some(ready()), false, cx);
    adds.choose(Some(REMOTE));
    let name = |adds: &mut Adds, name: &str| {
        adds.form().update(adds.cx, |form, cx| {
            form.place
                .update(cx, |place, cx| place.set_value("acme/backend", cx));
            form.name.update(cx, |field, cx| field.set_value(name, cx));
        });
        adds.settle();
    };
    name(&mut adds, "worker");
    adds.starts();
    assert_eq!(adds.failure().as_deref(), Some(REFUSED));

    // Core keeps the agent of that start, on the machine it was to run on.
    let here = adds.server.connection().identity().installation_id.clone();
    let agents = json!({"items": [
        {"name": "worker", "machine": {"id": REMOTE, "name": "build-box"}},
        {"name": "helper", "machine": {"id": here, "name": "laptop"}},
        {"name": "somewhere"},
    ]});
    adds.server
        .route("GET", "/api/agents", FakeReply::ok(agents));
    adds.click("setup-try-again");
    // A start there would move the agent of this computer, and maybe one of which
    // the machine isn't known.
    for taken in ["helper", "somewhere"] {
        name(&mut adds, taken);
        assert!(!adds.can_start(), "{taken}");
    }
    name(&mut adds, "worker");
    assert!(adds.can_start(), "its own machine doesn't have it back");
    adds.starts();
    assert_eq!(adds.sent(), 2);
}

#[gpui::test]
fn a_start_here_says_who_has_the_name_elsewhere_and_goes_all_the_same(
    cx: &mut gpui::TestAppContext,
) {
    let numbered = "build-box has an agent with this name, so this one may get a number.";
    let away = "build-box has an agent with this name and is offline. Choose another name.";
    for (state, said) in [
        ("online", numbered),
        ("unknown", numbered),
        ("offline", away),
    ] {
        let mut adds = Adds::open(Some(ready()), false, cx);
        let here = adds.server.connection().identity().installation_id.clone();
        let machines = json!({"machines": [
            {"id": here, "name": "laptop", "home": true, "state": "online"},
            {"id": REMOTE, "name": "build-box", "home": false, "state": state},
        ]});
        let agents = json!({"items": [
            {"name": "worker", "machine": {"id": REMOTE, "name": "build-box"}},
            {"name": "helper", "machine": {"id": here, "name": "laptop"}},
            {"name": "somewhere"},
        ]});
        adds.server
            .route("GET", "/api/profile/machines", FakeReply::ok(machines));
        adds.server
            .route("GET", "/api/agents", FakeReply::ok(agents));
        adds.form()
            .update(adds.cx, |form, cx| form.read_machines(cx));
        adds.settle();
        assert!(adds.shows(said), "{state}");
        assert!(adds.can_start(), "{state}");

        for quiet in ["helper", "somewhere", "another"] {
            adds.form().update(adds.cx, |form, cx| {
                form.name.update(cx, |field, cx| field.set_value(quiet, cx));
            });
            adds.settle();
            assert!(!adds.shows(said) && adds.can_start(), "{quiet}");
        }
    }
}
