use super::*;
use crate::desktop::sandbox_help::Help;
use agent_interface_roster::profiles::setup::Action;
use serde_json::{Value, json};
use std::path::Path;

mod add_agent;
mod in_settings;
mod in_sight;
mod sandbox;
mod upgraded;

impl Form {
    pub(in crate::desktop::profile_management) fn stub_installer(&mut self) {
        self.installer = |_| {
            (
                install::Outcome::Failed("Example failure".into()),
                "/usr/bin:/bin".into(),
            )
        };
    }
}

/// A profile the Rust service serves: the only kind setup schema 4 takes.
fn profile() -> Profile {
    let entry = json!({
        "state": "serving", "protocol_version": 2, "core_version": "0.2.0",
        "profile_id": "0a1b2c3d4e5f", "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"}, "home": true,
        "socket": "/run/profile/api.sock", "tmux_socket": "/run/profile/tmux.sock",
        "credential_reference": {"type": "socket"}
    });
    Profile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap()
}
/// What `agent-interface runtimes --json` lists for it.
fn runtimes() -> Value {
    json!({"schema_version": 1, "items": [{"id": "codex", "display_name": "Codex",
        "available": true, "setup_supported": true, "models": [], "efforts": [],
        "authentication": "not_authenticated"}]})
}
fn catalog(wire: &Value) -> Catalog {
    Catalog::served(
        &serde_json::to_vec(wire).unwrap(),
        &profile().expected_identity().unwrap(),
    )
    .unwrap()
}
/// A request ID the service takes: a UUIDv7.
const REQUEST: &str = "019a8f3f1a2b7c3d8e4f5a6b7c8d9e0f";
fn choice() -> Selection<'static> {
    Selection {
        name: "worker",
        project: Path::new("/example/project"),
        create: false,
        runtime: "codex",
        model: None,
        brief: Some("Do the project work"),
        greeting: false,
        orchestrator: false,
        mode: Mode::Sandboxed,
    }
}
#[test]
fn explicit_choices_freeze_the_profile_and_identical_cancel_body() {
    let mut wire = runtimes();
    wire["items"][0]["models"] = json!(["model-a"]);
    let catalog = catalog(&wire);
    let mut selected = choice();
    selected.model = Some("model-a");
    selected.greeting = true;
    selected.orchestrator = true;
    let prepared = freeze(REQUEST, &profile(), &catalog, selected).unwrap();
    let first: Value = serde_json::from_slice(prepared.bytes(Action::FirstAgent)).unwrap();
    let mut cancel: Value =
        serde_json::from_slice(prepared.bytes(Action::CancelFirstAgent)).unwrap();
    assert_eq!(first["schema_version"], 4);
    assert_eq!(first["profile_id"], "0a1b2c3d4e5f");
    assert_eq!(first["agent"]["model"], "model-a");
    assert_eq!(first["agent"]["directory"], "/example/project");
    assert_eq!(first["agent"]["create_directory"], false);
    assert_eq!(
        first["agent"]["brief"],
        json!({"text":"Do the project work"})
    );
    assert_eq!(first["start_greeting"], true);
    assert_eq!(first["agent"]["orchestrator"], true);
    cancel["action"] = json!("first_agent");
    assert_eq!(first, cancel);
    // Left unchosen, the request doesn't name it at all.
    let plain = freeze(REQUEST, &profile(), &catalog, choice()).unwrap();
    let first: Value = serde_json::from_slice(plain.bytes(Action::FirstAgent)).unwrap();
    assert!(first["agent"].get("orchestrator").is_none());
    // Unauthenticated is an observation, never silently converted to account proof.
    assert_eq!(
        catalog.items()[0].authentication,
        Authentication::NotAuthenticated
    );
}
#[test]
fn changed_origin_or_stale_runtime_model_cannot_prepare() {
    let wire = runtimes();
    let catalog = catalog(&wire);
    for field in ["profile_id", "installation_id", "lifecycle_id"] {
        let mut expected = profile().expected_identity().unwrap();
        match field {
            "profile_id" => expected.profile_id = "replacement".into(),
            "installation_id" => expected.installation_id = "replacement".into(),
            _ => expected.lifecycle_id = "replacement".into(),
        }
        let other = Catalog::served(&serde_json::to_vec(&wire).unwrap(), &expected).unwrap();
        assert!(freeze(REQUEST, &profile(), &other, choice()).is_none());
    }
    let mut selected = choice();
    selected.runtime = "missing";
    assert!(freeze(REQUEST, &profile(), &catalog, selected).is_none());
    let mut selected = choice();
    selected.model = Some("missing");
    assert!(freeze(REQUEST, &profile(), &catalog, selected).is_none());
    let mut selected = choice();
    selected.project = Path::new("relative");
    assert!(freeze(REQUEST, &profile(), &catalog, selected).is_none());
    let mut selected = choice();
    selected.brief = Some(" ");
    assert!(freeze(REQUEST, &profile(), &catalog, selected).is_none());
}

#[test]
fn machine_choices_switching_and_remote_tool_read_guards_enforce_reachability() {
    let machine =
        |id: &str, name: &str, state: MachineState, last_seen: Option<&str>| ProfileMachine {
            id: id.into(),
            name: name.into(),
            home: Some(false),
            state,
            joined_at: None,
            last_seen: last_seen.map(str::to_owned),
            version: None,
        };

    // Single-machine or missing-local lists offer no machine switcher.
    let local = machine("m-local", "Laptop", MachineState::Online, None);
    let remote_online = machine("m-remote", "Server", MachineState::Online, None);
    let remote_offline = machine(
        "m-offline",
        "Desk",
        MachineState::Offline,
        Some("2026-01-01T00:00:00Z"),
    );
    let remote_unknown = machine("m-unknown", "Box", MachineState::Unknown, None);
    assert!(machine_choices(vec![local.clone()], "m-local").is_empty());
    assert!(
        machine_choices(
            vec![remote_online.clone(), remote_offline.clone()],
            "m-local"
        )
        .is_empty()
    );

    // Local machine moves to index 0 while preserving service order for remote machines.
    let choices = machine_choices(
        vec![
            remote_online.clone(),
            local.clone(),
            remote_offline.clone(),
            remote_unknown.clone(),
        ],
        "m-local",
    );
    let ids: Vec<&str> = choices.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["m-local", "m-remote", "m-offline", "m-unknown"]);

    // Only online remote machines (index >= 1) or None (this machine) can be switched to.
    let mut chosen: Option<String> = None;
    assert!(!switch_machine(&mut chosen, &choices, None));
    assert!(!switch_machine(&mut chosen, &choices, Some("m-local")));
    assert!(!switch_machine(&mut chosen, &choices, Some("m-offline")));
    assert!(!switch_machine(&mut chosen, &choices, Some("m-unknown")));
    assert!(switch_machine(&mut chosen, &choices, Some("m-remote")));
    assert_eq!(chosen.as_deref(), Some("m-remote"));
    assert!(!switch_machine(&mut chosen, &choices, Some("m-remote")));
    assert!(switch_machine(&mut chosen, &choices, None));
    assert_eq!(chosen, None);

    // Remote tool gating blocks taken names, Reading/Refused states, and unsupported models;
    // NotListed allows default-tool start (`Some(None)`).
    let mut wire = runtimes();
    wire["items"][0]["models"] = json!(["m1"]);
    let cat = catalog(&wire);
    let listed = Elsewhere::Listed {
        catalog: cat.clone(),
        checked_at: None,
    };
    let rt = &cat.items()[0];
    assert!(elsewhere_tool(true, Some(&listed), Some(rt), None).is_none());
    assert!(elsewhere_tool(false, Some(&Elsewhere::Reading), Some(rt), None).is_none());
    assert!(
        elsewhere_tool(
            false,
            Some(&Elsewhere::Refused("nope".into())),
            Some(rt),
            None
        )
        .is_none()
    );
    assert_eq!(
        elsewhere_tool(false, Some(&Elsewhere::NotListed(None)), None, None).map(|r| r.is_some()),
        Some(false)
    );
    assert!(elsewhere_tool(false, Some(&listed), Some(rt), Some("missing")).is_none());
    assert_eq!(
        elsewhere_tool(false, Some(&listed), Some(rt), Some("m1"))
            .flatten()
            .map(|r| r.id.as_str()),
        Some("codex")
    );

    // Stale or cross-machine reads are ignored.
    assert!(accepts_read(3, 3, Some("m-remote"), "m-remote"));
    assert!(!accepts_read(4, 3, Some("m-remote"), "m-remote"));
    assert!(!accepts_read(3, 3, Some("m-other"), "m-remote"));
    assert!(!accepts_read(3, 3, None, "m-remote"));
}

#[test]
fn a_machine_that_is_chosen_is_never_said_not_to_be_choosable() {
    let said = |chosen, state| unavailable("build-box", chosen, state, None, 0.);
    assert_eq!(
        said(false, MachineState::Offline),
        "build-box is offline (not heard from yet), so it can't be chosen."
    );
    assert_eq!(
        said(true, MachineState::Offline),
        "build-box is offline (not heard from yet)."
    );
    assert_eq!(
        said(false, MachineState::Unknown),
        "build-box's state isn't known, so it can't be chosen."
    );
    assert_eq!(
        said(true, MachineState::Unknown),
        "build-box's state isn't known."
    );
}

#[test]
fn add_agent_only_infers_launch_support_for_known_tools_with_no_flag() {
    let mut wire = runtimes();
    let mut row = wire["items"][0].clone();
    row["id"] = json!("opencode");
    row["launch_supported"] = json!(false);
    let mut unknown = wire["items"][0].clone();
    unknown["id"] = json!("unknown");
    wire["items"] = json!([row, unknown, wire["items"][0]]);

    let cat = catalog(&wire);
    assert_eq!(first_choice(&cat, false).as_deref(), Some("codex"));
    wire["items"][1]["launch_supported"] = json!(true);
    assert_eq!(
        first_choice(&catalog(&wire), false).as_deref(),
        Some("unknown")
    );
}

#[test]
fn tool_eligibility_first_choice_and_antigravity_greeting_follow_rules() {
    let wire = json!({
        "schema_version": 1,
        "items": [
            {"id": "shell", "display_name": "Shell", "available": true, "setup_supported": true, "models": [], "efforts": [], "authentication": "authenticated"},
            {"id": "opencode", "display_name": "OpenCode", "available": true, "setup_supported": false, "models": [], "efforts": [], "authentication": "not_authenticated"},
            {"id": "codex", "display_name": "Codex", "available": true, "setup_supported": true, "models": ["o3"], "efforts": [], "authentication": "not_authenticated"},
            {"id": "claude", "display_name": "Claude Code", "available": true, "setup_supported": true, "models": ["opus"], "efforts": [], "authentication": "authenticated"},
            {"id": "antigravity", "display_name": "Antigravity", "available": true, "launch_supported": true, "setup_supported": false, "models": [], "efforts": [], "authentication": "unknown"},
            {"id": "missing", "display_name": "Missing", "available": false, "launch_supported": true, "setup_supported": true, "models": [], "efforts": [], "authentication": "unknown"}
        ]
    });
    let cat = catalog(&wire);
    let by_id = |id: &str| cat.items().iter().find(|r| r.id == id).unwrap();

    // A legacy OpenCode row and an explicitly launchable Antigravity both
    // belong in Add agent, even with setup_supported false.
    assert!(!eligible(by_id("shell"), false) && !eligible(by_id("shell"), true));
    assert!(eligible(by_id("opencode"), false) && !eligible(by_id("opencode"), true));
    assert!(eligible(by_id("antigravity"), true) && eligible(by_id("antigravity"), false));
    assert!(!eligible(by_id("missing"), false));

    // first_choice prefers an authenticated eligible tool, and switching tools clears model.
    assert_eq!(first_choice(&cat, true).as_deref(), Some("claude"));
    assert_eq!(first_choice(&cat, false).as_deref(), Some("claude"));

    let mut runtime = Some("claude".into());
    let mut model = Some("opus".into());
    assert!(!choose_tool(&mut runtime, &mut model, "claude"));
    assert_eq!(model.as_deref(), Some("opus"));
    assert!(choose_tool(&mut runtime, &mut model, "codex"));
    assert_eq!(runtime.as_deref(), Some("codex"));
    assert_eq!(model, None);

    // Antigravity suppresses start_greeting for the default brief template (which already greets),
    // but preserves greeting when custom instructions are provided.
    let mut ag_default = choice();
    ag_default.runtime = "antigravity";
    ag_default.brief = None;
    ag_default.greeting = true;
    let prepared = freeze(REQUEST, &profile(), &cat, ag_default).unwrap();
    let body: Value = serde_json::from_slice(prepared.bytes(Action::FirstAgent)).unwrap();
    assert_eq!(body["start_greeting"], false);
    assert_eq!(
        body["agent"]["brief"],
        json!({"template": "orchestrator-v1"})
    );

    let mut ag_custom = choice();
    ag_custom.runtime = "antigravity";
    ag_custom.brief = Some("Custom instructions");
    ag_custom.greeting = true;
    let prepared = freeze(REQUEST, &profile(), &cat, ag_custom).unwrap();
    let body: Value = serde_json::from_slice(prepared.bytes(Action::FirstAgent)).unwrap();
    assert_eq!(body["start_greeting"], true);
}

#[test]
fn guide_card_and_form_helpers_reflect_install_sign_in_and_start_gates() {
    let wire = json!({
        "schema_version": 1,
        "items": [
            {"id": "codex", "display_name": "Codex", "available": true, "setup_supported": true, "models": ["o3"], "efforts": [], "authentication": "not_authenticated"},
            {"id": "claude", "display_name": "Claude Code", "available": true, "setup_supported": true, "models": ["opus"], "efforts": [], "authentication": "authenticated"},
            {"id": "antigravity", "display_name": "Antigravity", "available": true, "setup_supported": false, "models": [], "efforts": [], "authentication": "unknown"}
        ]
    });
    let cat = catalog(&wire);
    let by_id = |id: &str| cat.items().iter().find(|r| r.id == id).unwrap();

    // guide_card covers installing, failed install, not installed (installable vs not), signed in, unsigned.
    let mut missing_claude = by_id("claude").clone();
    missing_claude.available = false;
    let mut missing_ag = by_id("antigravity").clone();
    missing_ag.available = false;
    assert_eq!(
        guide_card(&missing_claude, false, None, Some(&None)),
        ("Installing…", false, true, None)
    );
    assert_eq!(
        guide_card(&missing_claude, false, None, Some(&Some("boom".into()))),
        ("Couldn't install", true, false, Some("Try again"))
    );
    assert_eq!(
        guide_card(&missing_claude, false, None, None),
        ("Not installed", false, false, Some("Install"))
    );
    assert_eq!(
        guide_card(&missing_ag, false, None, None),
        ("Not installed", false, false, None)
    );
    assert_eq!(
        guide_card(by_id("claude"), true, None, None),
        ("Signed in", false, false, None)
    );
    assert_eq!(
        guide_card(by_id("codex"), false, None, None),
        ("Installed", false, false, None)
    );
    assert_eq!(
        guide_card(by_id("codex"), false, Some(&Needs::SignIn), None),
        ("Not signed in", false, false, None)
    );
    // A tool Core hasn't seen yet isn't called unusable, nor to be installed.
    assert_eq!(
        guide_card(by_id("codex"), false, Some(&Needs::Look), None),
        ("Checking…", false, true, None)
    );
    // What the official installer brings a tool that is there is an update, and
    // one that failed no longer counts once the tool can be used.
    let too_old = Needs::Update("why".into());
    assert_eq!(
        guide_card(by_id("codex"), true, Some(&too_old), Some(&None)),
        ("Updating…", false, true, None)
    );
    let failed = Some("boom".into());
    assert_eq!(
        guide_card(by_id("codex"), true, Some(&too_old), Some(&failed)),
        ("Couldn't update", true, false, None)
    );
    assert_eq!(
        guide_card(by_id("codex"), true, None, Some(&failed)),
        ("Signed in", false, false, None)
    );
    // An account doesn't make up for a tool that can't be used.
    assert_eq!(
        guide_card(
            by_id("codex"),
            true,
            Some(&Needs::Other("why".into())),
            None
        ),
        ("Can't be used yet", true, false, None)
    );

    // Auto-filled name refills only when untouched; Tab cycling skips hidden Place; may_start gates start.
    assert_eq!(refilled("", None, Some("auto".into())), Some("auto".into()));
    assert_eq!(refilled("auto", Some("auto"), None), Some(String::new()));
    assert_eq!(refilled("typed", Some("auto"), Some("new".into())), None);

    // A dot is in no agent's name.
    let named = |path: &str| folder_name(std::path::Path::new(path));
    assert_eq!(named("/work/Next.js").as_deref(), Some("next-js"));
    assert_eq!(place_name("org/next.js").as_deref(), Some("next-js"));

    assert_eq!(next_field(Some(Field::Name), true, true), Field::Place);
    assert_eq!(
        next_field(Some(Field::Place), true, true),
        Field::Repository
    );
    assert_eq!(next_field(Some(Field::Repository), true, true), Field::Name);
    assert_eq!(
        next_field(Some(Field::Name), false, true),
        Field::Repository
    );
    assert_eq!(next_field(Some(Field::Place), false, true), Field::Name);

    assert!(may_start(Some(true), true, || false));
    assert!(!may_start(Some(false), false, || true));
    assert!(!may_start(None, true, || true));
    assert!(may_start(None, false, || true));
}

fn fake_runtimes_cli(
    dir: &std::path::Path,
    runtimes_json: &Value,
    setup_result: Option<(i32, &Value)>,
) -> Client {
    let runtimes_file = dir.join("runtimes.json");
    std::fs::write(&runtimes_file, runtimes_json.to_string()).unwrap();
    let setup_file = dir.join("setup_reply.json");
    let setup_exit = dir.join("setup_exit");
    if let Some((code, body)) = setup_result {
        std::fs::write(&setup_file, body.to_string()).unwrap();
        std::fs::write(&setup_exit, code.to_string()).unwrap();
    }
    let script = r#"#!/bin/sh
printf '%s %s\n' "$1" "$2" >> calls
printf '%s' "$PATH" > "path-$1"
if [ "$*" = "sandbox check --json" ] && [ -f sandbox.json ]; then
    /bin/cat sandbox.json
    exit 0
fi
if [ "$*" = "service restart" ]; then
    [ ! -f restart_fails ] || exit 1
    # The service looks at the machine again as it starts.
    [ -f still_cannot_confine ] || : > cannot_confine
    [ ! -f tools_after.json ] || /bin/mv tools_after.json tools.json
    # It is another one from then on.
    [ ! -f restarted.json ] || /bin/cat restarted.json > profile.json
    exit 0
fi
if [ "$*" = "profiles list --json" ] && [ -f profiles.json ]; then
    /bin/cat profiles.json
    exit 0
fi
if [ "$1 $2" = "profiles show" ] && [ -f profile.json ]; then
    /bin/cat profile.json
    exit 0
fi
if [ "$1" = "runtimes" ]; then
    /bin/cat "$RUNTIMES_FILE"
    exit 0
fi
if [ "$1" = "setup" ] && [ "$2" = "--file" ] && [ "$4" = "--jsonl" ]; then
    req=$(/bin/cat "$3")
    printf '%s\n' "$req" >> "$SETUP_FILE.sent"
    req_id=$(printf '%s' "$req" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
    sed "s/__REQ_ID__/$req_id/g" "$SETUP_FILE"
    printf '\n'
    exit $(/bin/cat "$SETUP_EXIT")
fi
exit 2
"#;
    let executable = crate::desktop::tests::write_test_script(dir, "agent-interface", script);
    Client::for_test(
        executable,
        dir.to_path_buf(),
        vec![
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("RUNTIMES_FILE".into(), runtimes_file.into_os_string()),
            ("SETUP_FILE".into(), setup_file.into_os_string()),
            ("SETUP_EXIT".into(), setup_exit.into_os_string()),
        ],
    )
}

#[gpui::test]
fn choose_folder_auto_fills_agent_name_from_folder_basename(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("my-project");
    std::fs::create_dir(&project).unwrap();
    let server = crate::desktop::tests::FakeCore::start("choices-autofill");
    let client = fake_runtimes_cli(dir.path(), &runtimes(), None);
    let entry = super::super::tests::serving_profile_json(&server, "choices-autofill");
    std::fs::write(dir.path().join("profile.json"), entry.to_string()).unwrap();

    let (form, cx) = cx.add_window_view(|window, cx| {
        Form::new(
            client,
            dir.path().to_path_buf(),
            server.profile(),
            "Cancel",
            window,
            cx,
        )
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    let picked_project = project.clone();
    form.update_in(cx, |view, _, cx| view.choose_folder(cx));
    cx.simulate_path_prompt_response(move |_| Some(vec![picked_project]));
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.read_with(cx, |view, cx| {
        assert_eq!(view.name.read(cx).value(), "my-project");
    });
}

#[gpui::test]
fn add_agent_form_submits_served_request_with_selected_runtime_and_repo(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("my-project");
    std::fs::create_dir(&project).unwrap();
    let server = crate::desktop::tests::FakeCore::start("choices");
    server.route(
        "GET",
        "/api/profile/machines",
        crate::desktop::tests::FakeReply::ok(json!({
            "machines": [{
                "id": "machine-choices",
                "name": "laptop",
                "home": true,
                "state": "online"
            }]
        })),
    );
    let wire = json!({
        "schema_version": 1,
        "items": [
            {"id": "claude", "display_name": "Claude Code", "available": true, "setup_supported": true,
             "models": ["opus", "sonnet"], "efforts": [], "authentication": "authenticated"},
            {"id": "codex", "display_name": "Codex", "available": true, "setup_supported": true,
             "models": ["o3"], "efforts": [], "authentication": "not_authenticated"}
        ]
    });
    let client = fake_runtimes_cli(dir.path(), &wire, None);
    let entry = super::super::tests::serving_profile_json(&server, "choices");
    std::fs::write(dir.path().join("profile.json"), entry.to_string()).unwrap();

    let (form, cx) = cx.add_window_view(|window, cx| {
        Form::new(
            client,
            dir.path().to_path_buf(),
            server.profile(),
            "Cancel",
            window,
            cx,
        )
    });
    let submitted = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = submitted.clone();
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&form, move |_, event: &Event, _| {
            if matches!(event, Event::Submit) {
                flag.set(true);
            }
        })
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    // Move runtime away from default ("claude") to "codex" before submitting.
    form.update_in(cx, |view, _, cx| {
        assert_eq!(view.runtime.as_deref(), Some("claude"));
        view.step_tool(1, cx);
        assert_eq!(view.runtime.as_deref(), Some("codex"));
        view.project = Some(project.clone());
        view.name
            .update(cx, |field, cx| field.set_value("worker", cx));
        view.more = true;
        view.repository
            .update(cx, |field, cx| field.set_value("org/repo", cx));
        cx.notify();
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    assert!(submitted.get());
    let request = form
        .update(cx, |view, _| view.take_served())
        .expect("served request must be captured on Submit");
    let body: Value = serde_json::to_value(&request.start).unwrap();
    assert_eq!(body["name"], "worker");
    assert_eq!(body["runtime"], "codex");
    assert_eq!(body["watch"], json!(["org/repo"]));
    assert_eq!(body["dir"], project.display().to_string());
}

fn setup_remote_machine_routes(server: &crate::desktop::tests::FakeCore, remote_id: &str) {
    let home_id = server.connection().identity().installation_id.clone();
    server.route(
        "GET",
        "/api/profile/machines",
        crate::desktop::tests::FakeReply::ok(json!({
            "machines": [
                {"id": home_id, "name": "laptop", "home": true, "state": "online"},
                {"id": remote_id, "name": "build-box", "home": false, "state": "online"}
            ]
        })),
    );
    server.route(
        "GET",
        "/api/agents",
        crate::desktop::tests::FakeReply::ok(json!({
            "items": [{"name": "existing", "runtime": "claude"}]
        })),
    );
    server.route(
        "GET",
        &format!("/api/profile/machines/{remote_id}/runtimes"),
        crate::desktop::tests::FakeReply::ok(json!({
            "schema_version": 1,
            "machine": remote_id,
            "machine_name": "build-box",
            "checked_at": "2026-11-27T16:00:00Z",
            "items": [{
                "id": "opencode",
                "display_name": "OpenCode",
                "available": true,
                "setup_supported": false,
                "launch_supported": true,
                "models": ["o3"],
                "efforts": [],
                "authentication": "unknown"
            }]
        })),
    );
}

#[gpui::test]
fn switching_to_remote_machine_loads_remote_runtime_catalog(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let server = crate::desktop::tests::FakeCore::start("choices-remote");
    let remote_id = "remotedesk01";
    setup_remote_machine_routes(&server, remote_id);
    let client = fake_runtimes_cli(dir.path(), &runtimes(), None);
    let entry = super::super::tests::serving_profile_json(&server, "choices-remote");
    std::fs::write(dir.path().join("profile.json"), entry.to_string()).unwrap();

    let (form, cx) = cx.add_window_view(|window, cx| {
        Form::new(
            client,
            dir.path().to_path_buf(),
            server.profile(),
            "Cancel",
            window,
            cx,
        )
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    // Whether a tool is signed in there is that machine's accounts' to say.
    server.route(
        "GET",
        &format!("/api/runtime-accounts?machine={remote_id}"),
        crate::desktop::tests::FakeReply::ok(json!({
            "schema_version": 1,
            "machine": remote_id,
            "revision": 1,
            "config_revision": 1,
            "runtimes": [{
                "runtime": "opencode",
                "default_account_id": "work",
                "items": [{
                    "id": "work",
                    "runtime": "opencode",
                    "label": "Work",
                    "is_default": true,
                    "quota": {"state": "healthy"}
                }]
            }]
        })),
    );
    form.update_in(cx, |view, _, cx| {
        assert_eq!(view.machines.len(), 2);
        view.choose_machine(Some(remote_id.into()), cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        assert!(matches!(view.elsewhere, Some(Elsewhere::Listed { .. })));
        assert_eq!(view.runtime.as_deref(), Some("opencode"));
        assert_eq!(
            view.accounts.get("opencode"),
            Some(&Authentication::Authenticated)
        );
        // Arrow keys must not switch back to the local machine's Codex.
        view.step_tool(1, cx);
        assert_eq!(view.runtime.as_deref(), Some("opencode"));
    });
}

#[gpui::test]
fn sign_in_answers_count_only_from_the_latest_read_and_never_move_a_pick(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let server = crate::desktop::tests::FakeCore::start("choices-account-reads");
    let remote_id = "remotedesk01";
    setup_remote_machine_routes(&server, remote_id);
    // Codex is listed first; only Claude is signed in on this machine.
    let home_id = server.connection().identity().installation_id.clone();
    server.route(
        "GET",
        &format!("/api/runtime-accounts?machine={home_id}"),
        crate::desktop::tests::FakeReply::ok(json!({
            "schema_version": 1,
            "machine": home_id,
            "revision": 1,
            "config_revision": 1,
            "runtimes": [{
                "runtime": "claude",
                "default_account_id": "work",
                "items": [{
                    "id": "work",
                    "runtime": "claude",
                    "label": "Work",
                    "is_default": true,
                    "quota": {"state": "healthy"}
                }]
            }]
        })),
    );
    let wire = json!({"schema_version": 1, "items": [
        {"id": "codex", "display_name": "Codex", "available": true, "setup_supported": true,
         "models": [], "efforts": [], "authentication": "unknown"},
        {"id": "claude", "display_name": "Claude Code", "available": true,
         "setup_supported": true, "models": ["opus"], "efforts": [],
         "authentication": "unknown"}
    ]});
    let client = fake_runtimes_cli(dir.path(), &wire, None);
    let entry = super::super::tests::serving_profile_json(&server, "choices-account-reads");
    std::fs::write(dir.path().join("profile.json"), entry.to_string()).unwrap();
    let (form, cx) = cx.add_window_view(|window, cx| {
        Form::new(
            client,
            dir.path().to_path_buf(),
            server.profile(),
            "Cancel",
            window,
            cx,
        )
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    // Another machine and back before its tools arrive: this machine's
    // sign-ins are read again, and its signed-in tool is chosen again.
    form.update_in(cx, |view, _, cx| {
        assert_eq!(view.runtime.as_deref(), Some("claude"));
        view.choose_machine(Some(remote_id.into()), cx);
        view.choose_machine(None, cx);
        assert_eq!(view.runtime.as_deref(), Some("codex"));
        assert!(view.accounts.is_empty());
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        assert_eq!(view.machine, None);
        assert_eq!(view.runtime.as_deref(), Some("claude"));
        // An earlier read that answers late changes nothing.
        let codex = |state| vec![("codex".to_owned(), state)];
        let latest = view.accounts_read;
        view.accounts_arrived(latest - 1, codex(Authentication::Authenticated), cx);
        assert_eq!(
            view.accounts.get("codex"),
            Some(&Authentication::Unavailable)
        );
        assert_eq!(view.runtime.as_deref(), Some("claude"));
        // Choosing a model is choosing its tool: a later answer that says
        // only Codex is signed in leaves both.
        assert!(view.choose_model(Some("opus".into())));
        view.accounts_arrived(latest, codex(Authentication::Authenticated), cx);
        assert_eq!(
            view.accounts.get("codex"),
            Some(&Authentication::Authenticated)
        );
        assert_eq!(view.runtime.as_deref(), Some("claude"));
        assert_eq!(view.model.as_deref(), Some("opus"));
    });
}

#[gpui::test]
fn remote_machine_form_blocks_agent_name_already_taken_on_profile(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let server = crate::desktop::tests::FakeCore::start("choices-taken");
    let remote_id = "remotedesk02";
    setup_remote_machine_routes(&server, remote_id);
    let client = fake_runtimes_cli(dir.path(), &runtimes(), None);
    let entry = super::super::tests::serving_profile_json(&server, "choices-taken");
    std::fs::write(dir.path().join("profile.json"), entry.to_string()).unwrap();

    let (form, cx) = cx.add_window_view(|window, cx| {
        Form::new(
            client,
            dir.path().to_path_buf(),
            server.profile(),
            "Cancel",
            window,
            cx,
        )
    });
    let submitted = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = submitted.clone();
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&form, move |_, event: &Event, _| {
            if matches!(event, Event::Submit) {
                flag.set(true);
            }
        })
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        view.choose_machine(Some(remote_id.into()), cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        view.place
            .update(cx, |field, cx| field.set_value("acme/backend", cx));
        cx.notify();
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    form.update_in(cx, |view, _, cx| assert!(view.can_start(cx)));

    form.update_in(cx, |view, _, cx| {
        view.name
            .update(cx, |field, cx| field.set_value("existing", cx));
        cx.notify();
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        assert!(!view.can_start(cx));
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    assert!(!submitted.get());
    assert!(form.update(cx, |view, _| view.take_served()).is_none());
}

pub(in crate::desktop::profile_management) fn setup_guide_fixture(
    label: &str,
    root: &std::path::Path,
    ready_event: Option<(i32, &Value)>,
    capabilities: &[&str],
) -> (crate::desktop::tests::FakeCore, Profile, Connection, Client) {
    let server = crate::desktop::tests::FakeCore::start(label);
    let profile_id = "0a1b2c3d4e5f";
    let tmux = server.connection().tmux_socket().to_path_buf();
    let api_sock = tmux.parent().unwrap().join("api.sock");
    let identity = json!({
        "protocol_version": 2,
        "core_version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
        "profile_id": profile_id,
        "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"},
        "home": true,
        "capabilities": capabilities
    });
    server.route(
        "GET",
        "/api/profile",
        crate::desktop::tests::FakeReply::ok(&identity),
    );
    let guide_profile = Profile::parse(
        &serde_json::to_vec(&json!({
            "state": "serving",
            "protocol_version": 2,
            "core_version": identity["core_version"],
            "profile_id": profile_id,
            "display_name": "Work",
            "instance_id": identity["instance_id"],
            "machine": identity["machine"],
            "home": true,
            "socket": api_sock,
            "tmux_socket": tmux,
            "credential_reference": {"type": "socket"}
        }))
        .unwrap(),
    )
    .unwrap();
    server.route(
        "GET",
        "/api/runtime-accounts?machine=5f2c9e0d1b7a4e38",
        crate::desktop::tests::FakeReply::ok(json!({
            "schema_version": 1,
            "machine": "5f2c9e0d1b7a4e38",
            "revision": 1,
            "config_revision": 1,
            "runtimes": [
                {
                    "runtime": "codex",
                    "default_account_id": "codex-expired",
                    "capabilities": {"sign_in": true, "managed_modes": ["sandboxed"]},
                    "items": [{
                        "id": "codex-expired",
                        "runtime": "codex",
                        "label": "Expired Codex",
                        "is_default": true,
                        "quota": {"state": "signed_out"}
                    }]
                },
                {
                    "runtime": "claude",
                    "default_account_id": "claude-active",
                    "capabilities": {"sign_in": true, "managed_modes": ["sandboxed"]},
                    "items": [{
                        "id": "claude-active",
                        "runtime": "claude",
                        "label": "Personal",
                        "is_default": true,
                        "quota": {"state": "ok"}
                    }]
                }
            ]
        })),
    );
    let wire = json!({
        "schema_version": 1,
        "items": [
            {"id": "codex", "display_name": "Codex", "available": true, "setup_supported": true,
             "models": [], "efforts": [], "authentication": "unknown"},
            {"id": "claude", "display_name": "Claude Code", "available": true, "setup_supported": true,
             "models": [], "efforts": [], "authentication": "unknown"}
        ]
    });
    let client = fake_runtimes_cli(root, &wire, ready_event);
    let connection = guide_profile.connect().unwrap();
    (server, guide_profile, connection, client)
}

#[gpui::test]
fn guide_mode_switches_from_initial_tool_to_signed_in_tool_when_accounts_arrive(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("guide-pref");
    std::fs::create_dir(&project).unwrap();
    let (_server, guide_profile, connection, client) =
        setup_guide_fixture("choices-guide-pref", &root, None, &[]);

    // The catalogue lists Codex first, so that is the initial choice; the
    // machine's accounts then say only Claude is signed in, and it is chosen.
    let (form, cx) = cx.add_window_view(|window, cx| {
        let mut form = Form::new(client, root.clone(), guide_profile, "Skip", window, cx);
        form.project = Some(project);
        form.as_guide(false, Some(connection), window, cx);
        form
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.read_with(cx, |view, _| {
        assert_eq!(view.runtime.as_deref(), Some("claude"));
    });
}

#[gpui::test]
fn guide_mode_submit_emits_opened_agent_on_ready_result(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("guide-home");
    std::fs::create_dir(&project).unwrap();
    let ready_event = json!({
        "schema_version": 4,
        "request_id": "__REQ_ID__",
        "seq": 2,
        "type": "result",
        "action": "first_agent",
        "status": "completed",
        "code": "agent_ready",
        "message": "orchestrator is ready",
        "data": {
            "agent_name": "orchestrator",
            "ready": "ready",
            "launch_id": "019a8f3f2c4d7e5f9a0b1c2d3e4f5a6b",
            "evidence": "starting"
        },
        "completed_steps": ["preflight", "launch", "ready"],
        "retry": "none"
    });
    let (_server, guide_profile, connection, client) =
        setup_guide_fixture("choices-guide-open", &root, Some((0, &ready_event)), &[]);
    let profile_id = guide_profile.item().profile_id.clone();

    let (form, cx) = cx.add_window_view(|window, cx| {
        let mut form = Form::new(client, root.clone(), guide_profile, "Skip", window, cx);
        // Set project before first draw/as_guide so ambient HOME is never read.
        form.project = Some(project);
        form.as_guide(false, Some(connection), window, cx);
        form
    });
    let opened = std::rc::Rc::new(std::cell::RefCell::new(None::<(String, String)>));
    let recorded = opened.clone();
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&form, move |_, event: &Event, _| {
            if let Event::Opened(Open::Agent { profile_id, name }) = event {
                *recorded.borrow_mut() = Some((profile_id.clone(), name.clone()));
            }
        })
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    assert_eq!(*opened.borrow(), Some((profile_id, "orchestrator".into())));
}

#[test]
fn read_accounts_is_unavailable_when_runtime_accounts_is_absent() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, _profile, connection, _client) =
        setup_guide_fixture("choices-no-accounts-route", &root, None, &[]);
    server.route(
        "GET",
        "/api/runtime-accounts?machine=5f2c9e0d1b7a4e38",
        crate::desktop::tests::FakeReply::json(404, json!({"detail": "Not Found"})),
    );
    let (read, held) = super::super::read_accounts(&connection, vec!["codex".into()]);
    assert_eq!(read, vec![("codex".into(), Authentication::Unavailable)]);
    assert!(held.is_none());
}

#[test]
fn read_accounts_checks_the_configured_default_and_refuses_a_schema_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, _profile, connection, _client) =
        setup_guide_fixture("choices-default-and-schema", &root, None, &[]);

    // Mixed pools:
    // - codex: signed-out default + healthy secondary -> NotAuthenticated (default is used on launch)
    // - claude: healthy configured default + signed-out secondary -> Authenticated
    // - opencode: healthy secondary with NO configured default -> NotAuthenticated
    server.route(
        "GET",
        "/api/runtime-accounts?machine=5f2c9e0d1b7a4e38",
        crate::desktop::tests::FakeReply::ok(json!({
            "schema_version": 1,
            "machine": "5f2c9e0d1b7a4e38",
            "revision": 2,
            "config_revision": 2,
            "runtimes": [
                {
                    "runtime": "codex",
                    "default_account_id": "codex-default",
                    "capabilities": {"sign_in": true},
                    "items": [
                        {"id": "codex-default", "runtime": "codex", "label": "Default", "is_default": true, "quota": {"state": "signed_out"}},
                        {"id": "codex-backup", "runtime": "codex", "label": "Backup", "quota": {"state": "ok"}}
                    ]
                },
                {
                    "runtime": "claude",
                    "default_account_id": "claude-default",
                    "capabilities": {"sign_in": true},
                    "items": [
                        {"id": "claude-default", "runtime": "claude", "label": "Default", "is_default": true, "quota": {"state": "ok"}},
                        {"id": "claude-spare", "runtime": "claude", "label": "Spare", "quota": {"state": "signed_out"}}
                    ]
                },
                {
                    "runtime": "opencode",
                    "capabilities": {"sign_in": true},
                    "items": [
                        {"id": "oc-1", "runtime": "opencode", "label": "Spare", "quota": {"state": "ok"}}
                    ]
                }
            ]
        })),
    );
    let (read, _) = super::super::read_accounts(
        &connection,
        vec!["codex".into(), "claude".into(), "opencode".into()],
    );
    assert_eq!(
        read,
        vec![
            ("codex".into(), Authentication::NotAuthenticated),
            ("claude".into(), Authentication::Authenticated),
            ("opencode".into(), Authentication::NotAuthenticated),
        ]
    );

    // Incompatible HTTP 200 schema_version: 2 must stay Unavailable.
    server.route(
        "GET",
        "/api/runtime-accounts?machine=5f2c9e0d1b7a4e38",
        crate::desktop::tests::FakeReply::ok(json!({
            "schema_version": 2,
            "machine": "5f2c9e0d1b7a4e38",
            "revision": 3,
            "config_revision": 3,
            "runtimes": []
        })),
    );
    let (read, _) = super::super::read_accounts(&connection, vec!["codex".into()]);
    assert_eq!(read, vec![("codex".into(), Authentication::Unavailable)]);
}

/// The accounts of the guide's machine.
const ACCOUNTS: &str = "/api/runtime-accounts?machine=5f2c9e0d1b7a4e38";
const SIGN_INS: &str = "/api/runtime-accounts/sign-ins?machine=5f2c9e0d1b7a4e38";
const SIGN_IN: &str = "/api/runtime-accounts/sign-ins/s1?machine=5f2c9e0d1b7a4e38";

/// Codex and Claude Code as Core lists them on the guide's machine: for each,
/// the account an agent would start on and what Core can do for the tool.
fn pools(codex: (Value, Value), claude: (Value, Value)) -> crate::desktop::tests::FakeReply {
    let pool = |runtime: &str, (account, capabilities): (Value, Value)| {
        let items: Vec<Value> = account
            .as_str()
            .map(|id| {
                json!({"id": id, "runtime": runtime, "label": "Work", "is_default": true,
                       "quota": {"state": "ok"}})
            })
            .into_iter()
            .collect();
        json!({"runtime": runtime, "default_account_id": account,
               "capabilities": capabilities, "items": items})
    };
    crate::desktop::tests::FakeReply::ok(json!({
        "schema_version": 1, "machine": "5f2c9e0d1b7a4e38", "revision": 1,
        "config_revision": 1, "runtimes": [pool("codex", codex), pool("claude", claude)]
    }))
}

/// Codex's sign-in on the guide's machine.
fn codex_sign_in(state: &str, account: Value) -> Value {
    json!({
        "id": "s1", "runtime": "codex", "machine": "5f2c9e0d1b7a4e38", "account_id": account,
        "state": state, "next_action": "none", "url": null, "user_code": null,
        "expires_at": "2099-01-01T00:00:00Z", "error": null
    })
}

/// The guide in the column setup draws it in, which is only as tall as what
/// it holds.
struct Column(Entity<Form>);
impl Render for Column {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::setup_stage("column", 0., div(), div(), div(), self.0.clone())
    }
}

/// A guide that isn't the first run's, once it has read its tools.
fn opened_guide<'a>(
    root: &Path,
    (profile, connection, client): (Profile, Connection, Client),
    cx: &'a mut gpui::TestAppContext,
) -> (Entity<Form>, &'a mut gpui::VisualTestContext) {
    let project = root.join("guide-home");
    std::fs::create_dir(&project).unwrap();
    let library = root.to_path_buf();
    let (column, cx) = cx.add_window_view(|window, cx| {
        let form = cx.new(|cx| {
            let mut form = Form::new(client, library, profile, "Skip", window, cx);
            form.project = Some(project);
            form.as_guide(false, Some(connection), window, cx);
            form
        });
        window.focus(&form.read(cx).name_focus(cx), cx);
        Column(form)
    });
    settle(cx);
    (column.read_with(cx, |column, _| column.0.clone()), cx)
}

fn settle(cx: &mut gpui::VisualTestContext) {
    cx.refresh().unwrap();
    cx.run_until_parked();
}

/// A tool that can be signed in to, with `account` or none.
fn usable(account: Value) -> (Value, Value) {
    let capabilities = json!({"sign_in": true, "managed_modes": ["sandboxed", "unsandboxed"]});
    (account, capabilities)
}

/// A profile where no tool has an account, and a sign-in to Codex waits for
/// the person until it is cancelled, or for the code of its `page`.
pub(in crate::desktop::profile_management) fn profile_without_accounts(
    label: &str,
    root: &Path,
    page: bool,
) -> (crate::desktop::tests::FakeCore, Profile, Connection, Client) {
    use crate::desktop::tests::FakeReply;
    let fixture = setup_guide_fixture(label, root, Some((3, &sandbox_refused())), &[]);
    let server = &fixture.0;
    server.route(
        "GET",
        ACCOUNTS,
        pools(usable(json!(null)), usable(json!(null))),
    );
    let mut waiting = codex_sign_in("waiting", json!(null));
    if page {
        waiting["next_action"] = json!("paste_into_app");
        waiting["url"] = json!("https://example.org/login");
    }
    server.route("POST", SIGN_INS, FakeReply::ok(&waiting));
    server.route("GET", SIGN_IN, FakeReply::ok(&waiting));
    server.route("DELETE", SIGN_IN, FakeReply::raw(204, ""));
    fixture
}

/// A guide on [`profile_without_accounts`], whose sign-in opens no page.
fn guide_without_accounts<'a>(
    label: &str,
    root: &Path,
    cx: &'a mut gpui::TestAppContext,
) -> (
    crate::desktop::tests::FakeCore,
    Entity<Form>,
    &'a mut gpui::VisualTestContext,
) {
    let (server, profile, connection, client) = profile_without_accounts(label, root, false);
    let (form, cx) = opened_guide(root, (profile, connection, client), cx);
    (server, form, cx)
}

#[gpui::test]
fn a_guide_signs_in_to_its_tool_before_it_starts_the_first_agent(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, form, cx) = guide_without_accounts("choices-sign-in-first", &root, cx);
    let sent = root.join("setup_reply.json.sent");

    // No tool has an account: the first one listed is signed in to first, and
    // nothing starts before that.
    let first = Some(("codex".to_owned(), "Codex".to_owned()));
    form.update_in(cx, |view, _, cx| {
        assert_eq!(view.sign_in_first(cx), first);
        assert!(!view.can_start(cx));
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    settle(cx);
    assert!(!sent.exists());

    // Enter does what the button says. Cancel, clicked where it is drawn, and
    // Escape come back to the choices. Its text can be copied.
    for click in [true, false] {
        let since = server.request_cursor();
        cx.simulate_keystrokes("enter");
        settle(cx);
        let asked = server.wait_for_request(since, "POST", SIGN_INS);
        assert_eq!(
            asked.json(),
            json!({"runtime": "codex", "surface": "usage"})
        );
        assert!(form.read_with(cx, |view, _| view.signing_in.is_some()));
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
        if click {
            cx.dispatch_action(crate::desktop::SelectAll);
            cx.dispatch_action(crate::desktop::Copy);
        } else if cfg!(target_os = "macos") {
            cx.simulate_keystrokes("cmd-a cmd-c");
        } else {
            cx.simulate_keystrokes("ctrl-a ctrl-c");
        }
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert!(copied.is_some_and(|text| text.contains("Codex")));
        if click {
            cx.refresh().unwrap();
            let cancel = cx.debug_bounds("sign-in-cancel-running").unwrap();
            cx.simulate_click(cancel.center(), gpui::Modifiers::none());
        } else {
            cx.simulate_keystrokes("escape");
        }
        settle(cx);
        form.update_in(cx, |view, window, cx| {
            assert!(view.signing_in.is_none(), "click {click}");
            assert!(view.name_focus(cx).is_focused(window));
            assert_eq!(view.sign_in_first(cx), first);
        });
        server.wait_for_request(since, "DELETE", SIGN_IN);
    }

    // Signed in: the choices are back, and Enter starts the agent in it.
    let done = crate::desktop::tests::FakeReply::ok(codex_sign_in("signed_in", json!("a")));
    server.route("POST", SIGN_INS, done);
    server.route(
        "GET",
        ACCOUNTS,
        pools(usable(json!("a")), usable(json!(null))),
    );
    cx.simulate_keystrokes("enter");
    settle(cx);
    form.update_in(cx, |view, _, cx| {
        assert!(view.signing_in.is_none());
        assert_eq!(view.sign_in_first(cx), None);
        assert_eq!(view.runtime.as_deref(), Some("codex"));
        assert!(view.can_start(cx));
    });
    assert!(!sent.exists());
    cx.simulate_keystrokes("enter");
    settle(cx);
    let sent: Value = serde_json::from_str(std::fs::read_to_string(sent).unwrap().trim()).unwrap();
    assert_eq!(sent["agent"]["runtime"], "codex");
}

#[gpui::test]
fn a_sign_in_cancelled_before_core_answers_leaves_none_behind(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, form, cx) = guide_without_accounts("choices-early-cancel", &root, cx);
    let mut waiting = codex_sign_in("waiting", json!(null));
    waiting["next_action"] = json!("paste_into_app");
    waiting["url"] = json!("https://example.org/login");
    server.route(
        "POST",
        SIGN_INS,
        crate::desktop::tests::FakeReply::ok(&waiting),
    );
    // Without letting Core's answer in between.
    let press = |key: &str, cx: &mut gpui::VisualTestContext| {
        let key = gpui::Keystroke::parse(key).unwrap();
        cx.update(|window, cx| {
            window.activate_window();
            window.dispatch_keystroke(key, cx);
        });
    };
    let since = server.request_cursor();
    press("enter", cx);
    press("escape", cx);
    // It stays until Core has cancelled it, so no other begins beside it.
    assert!(form.read_with(cx, |view, _| view.signing_in.is_some()));
    press("enter", cx);
    settle(cx);
    let sent = server.requests().split_off(since);
    let changes: Vec<_> = sent
        .iter()
        .filter(|request| request.method != "GET")
        .map(|request| (request.method.as_str(), request.path.as_str()))
        .collect();
    assert_eq!(changes, [("POST", SIGN_INS), ("DELETE", SIGN_IN)]);
    assert_eq!(cx.opened_url(), None);
    form.update_in(cx, |view, window, cx| {
        assert!(view.signing_in.is_none());
        assert!(view.name_focus(cx).is_focused(window));
    });

    // Core's answer is lost: one may be under way, so it stays to say so.
    let lost = json!({"detail": {"code": "internal", "message": "Interrupted."}});
    server.route(
        "POST",
        SIGN_INS,
        crate::desktop::tests::FakeReply::json(500, lost),
    );
    press("enter", cx);
    press("escape", cx);
    settle(cx);
    assert!(form.read_with(cx, |view, _| view.signing_in.is_some()));
    cx.dispatch_action(crate::desktop::SelectAll);
    cx.dispatch_action(crate::desktop::Copy);
    let said = cx.read_from_clipboard().and_then(|item| item.text());
    assert!(said.is_some_and(|text| text.contains("it ends when it expires")));
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(form.read_with(cx, |view, _| view.signing_in.is_none()));
}

#[gpui::test]
fn a_sign_in_that_finished_as_it_was_cancelled_counts(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, form, cx) = guide_without_accounts("choices-late-cancel", &root, cx);
    let late = json!({
        "code": "conflict", "reason": "already_completed", "message": "This sign-in has ended."
    });
    server.route(
        "DELETE",
        SIGN_IN,
        crate::desktop::tests::FakeReply::json(409, json!({"detail": late})),
    );
    cx.simulate_keystrokes("enter");
    settle(cx);
    server.route(
        "GET",
        ACCOUNTS,
        pools(usable(json!("a")), usable(json!(null))),
    );
    // Refused, so it stays to read the outcome; the person closes it first.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(form.read_with(cx, |view, _| view.signing_in.is_some()));
    cx.simulate_keystrokes("escape");
    settle(cx);
    form.update_in(cx, |view, _, cx| {
        assert!(view.signing_in.is_none());
        assert_eq!(view.sign_in_first(cx), None);
        assert!(view.can_start(cx));
    });
}

#[gpui::test]
fn a_sign_in_behind_another_workspace_opens_no_page_and_takes_no_keys(
    cx: &mut gpui::TestAppContext,
) {
    use crate::desktop::tests::FakeReply;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, form, cx) = guide_without_accounts("choices-sign-in-hidden", &root, cx);
    let mut waiting = codex_sign_in("waiting", json!(null));
    waiting["next_action"] = json!("paste_into_app");
    waiting["url"] = json!("https://example.org/login");
    server.route("POST", SIGN_INS, FakeReply::ok(&waiting));
    server.route("GET", SIGN_IN, FakeReply::ok(&waiting));
    let beat = |cx: &mut gpui::VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        settle(cx);
    };

    // The person goes to another workspace before Core has answered.
    let elsewhere = form.update_in(cx, |view, window, cx| {
        window.activate_window();
        let ticket = view.ticket.0.clone();
        view.go_on(&ticket, window, cx);
        view.shown.set(false);
        let elsewhere = cx.focus_handle();
        window.focus(&elsewhere, cx);
        elsewhere
    });
    settle(cx);
    beat(cx);
    assert_eq!(cx.opened_url(), None);
    form.read_with(cx, |view, _| view.shown.set(true));
    beat(cx);
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://example.org/login")
    );

    // Away again, it finishes: the keyboard stays where the person is.
    form.read_with(cx, |view, _| view.shown.set(false));
    let done = codex_sign_in("signed_in", json!("a"));
    server.route("GET", SIGN_IN, FakeReply::ok(&done));
    server.route(
        "GET",
        ACCOUNTS,
        pools(usable(json!("a")), usable(json!(null))),
    );
    beat(cx);
    form.update_in(cx, |view, window, cx| {
        assert!(view.signing_in.is_none());
        assert!(view.can_start(cx));
        assert!(elsewhere.is_focused(window));
    });
}

#[gpui::test]
fn a_guide_never_starts_in_a_tool_that_cant_be_used_and_says_why(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, profile, connection, client) =
        setup_guide_fixture("choices-tool-unusable", &root, None, &[]);
    let old = json!({"sign_in": false, "managed_modes": [], "reason": "platform_unsupported"});
    let sign_in = json!({"sign_in": true, "managed_modes": ["sandboxed"]});
    server.route(
        "GET",
        ACCOUNTS,
        pools((json!("a"), old), (json!(null), sign_in.clone())),
    );
    let (form, cx) = opened_guide(&root, (profile, connection, client), cx);

    let since = server.request_cursor();
    form.update_in(cx, |view, window, cx| {
        // Codex is listed first and signed in, but only Claude Code can start.
        assert_eq!(view.runtime.as_deref(), Some("claude"));
        view.step_tool(1, cx);
        assert_eq!(view.runtime.as_deref(), Some("codex"));
        let Some(Needs::Other(why)) = view.needed() else {
            panic!("{:?}", view.needed());
        };
        assert!(why.starts_with("Codex accounts aren’t supported"), "{why}");
        assert!(!view.can_start(cx));
        assert_eq!(view.sign_in_first(cx), None);
        let ticket = view.ticket.0.clone();
        view.go_on(&ticket, window, cx);
        assert!(view.signing_in.is_none() && view.start.is_none());
    });
    settle(cx);
    assert_eq!(server.request_cursor(), since);

    // Updated in a terminal and signed in there: read again, it can start.
    server.route(
        "GET",
        ACCOUNTS,
        pools((json!("a"), sign_in.clone()), (json!(null), sign_in)),
    );
    form.update_in(cx, |view, _, cx| view.load(true, cx));
    settle(cx);
    form.update_in(cx, |view, _, cx| {
        assert_eq!(view.runtime.as_deref(), Some("codex"));
        assert_eq!(view.needed(), None);
        assert!(view.can_start(cx));
    });
}

#[gpui::test]
fn a_tool_that_is_too_old_is_updated_and_waited_for_until_core_has_seen_it(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, profile, connection, client) =
        setup_guide_fixture("choices-tool-too-old", &root, None, &[]);
    let old = || {
        let capabilities = json!({"sign_in": false, "managed_modes": [],
                                  "reason": "unsupported_version",
                                  "installed_version": "0.1.0", "minimum_version": "0.2.0"});
        (json!("a"), capabilities)
    };
    server.route("GET", ACCOUNTS, pools(old(), old()));
    let (form, cx) = opened_guide(&root, (profile, connection, client), cx);
    let why = if cfg!(target_os = "macos") {
        "Codex on this Mac is 0.1.0. An agent needs 0.2.0 or later."
    } else {
        "Codex on this machine is 0.1.0. An agent needs 0.2.0 or later."
    };
    // Says at once that it is too old, and nothing is done by itself.
    let too_old = |cx: &mut gpui::VisualTestContext| {
        assert!(cx.debug_bounds(why).is_some(), "not said: {why}");
        form.update_in(cx, |view, _, cx| {
            assert!(!view.can_start(cx));
            assert_ne!(view.installing.get("codex"), Some(&None));
        });
    };
    // Enter is the main button. No installer runs for real here.
    let update = |cx: &mut gpui::VisualTestContext,
                  installer: fn(&str) -> (install::Outcome, String)| {
        form.update_in(cx, |view, window, cx| {
            view.installer = installer;
            let ticket = view.ticket.0.clone();
            view.go_on(&ticket, window, cx);
            assert_eq!(view.installing.get("codex"), Some(&None));
            assert!(!view.can_start(cx));
        });
        settle(cx);
    };
    const PATH: &str = "/usr/bin:/bin";
    let waits = |cx: &mut gpui::VisualTestContext| {
        form.update_in(cx, |view, _, cx| {
            assert_eq!(view.needed(), Some(Needs::Look));
            assert!(!view.can_start(cx));
        });
    };
    too_old(cx);

    // It can fail, and be tried again.
    update(cx, |command| {
        (install::Outcome::Failed(command.into()), PATH.into())
    });
    let codex = probe::TOOLS.iter().find(|(id, ..)| *id == "codex");
    form.update_in(cx, |view, _, _| {
        let failed = Some(codex.unwrap().2.to_owned());
        assert_eq!(view.installing.get("codex"), Some(&failed));
    });
    too_old(cx);
    // Why it failed stands no longer than until the tools are checked again.
    let again = cx.debug_bounds("recheck-tools").unwrap();
    cx.simulate_click(again.center(), gpui::Modifiers::none());
    settle(cx);
    form.update_in(cx, |view, _, _| assert!(view.installing.is_empty()));
    too_old(cx);

    // Core never sees the new version: after two minutes it is too old again.
    update(cx, |_| (install::Outcome::Done, PATH.into()));
    waits(cx);
    seconds_go_by(110, cx);
    waits(cx);
    seconds_go_by(30, cx);
    too_old(cx);
    // Checking again doesn't begin that wait anew.
    let check_again = |cx: &mut gpui::VisualTestContext| {
        form.update_in(cx, |view, _, cx| view.load(true, cx));
        settle(cx);
    };
    check_again(cx);
    too_old(cx);

    // It sees it a while later, and the tools can't be read meanwhile.
    let tools = std::fs::read(root.join("runtimes.json")).unwrap();
    std::fs::write(root.join("runtimes.json"), "").unwrap();
    update(cx, |_| (install::Outcome::Done, PATH.into()));
    seconds_go_by(30, cx);
    waits(cx);
    server.route("GET", ACCOUNTS, pools(usable(json!("a")), old()));
    seconds_go_by(10, cx);
    form.update_in(cx, |view, _, cx| assert!(view.can_start(cx)));

    // An older one put back since is too old at once.
    std::fs::write(root.join("runtimes.json"), tools).unwrap();
    server.route("GET", ACCOUNTS, pools(old(), old()));
    check_again(cx);
    too_old(cx);
}

#[gpui::test]
fn a_tool_installed_as_a_script_is_updated_and_waited_for_too(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, profile, connection, client) =
        setup_guide_fixture("choices-tool-script", &root, None, &[]);
    let both = |reason: &str, version: Option<&str>, modes: &[&str]| {
        let pool = || {
            let capabilities = json!({"sign_in": false, "managed_modes": modes, "reason": reason,
                                      "installed_version": version, "minimum_version": "0.2.0"});
            (json!(null), capabilities)
        };
        pools(pool(), pool())
    };
    const SCRIPT: &str = "native_executable_required";
    server.route("GET", ACCOUNTS, both(SCRIPT, None, &[]));
    let (form, cx) = opened_guide(&root, (profile, connection, client), cx);
    let codex = Some(("codex".to_owned(), "Codex".to_owned()));

    // Whether an agent could run there without a sandbox makes no difference
    // to a script, but does where the sandbox itself is missing.
    const MISSING: &str = "confinement_unavailable";
    let (none, open): (&[&str], &[&str]) = (&[], &["unsandboxed"]);
    let version = Some("0.3.0");
    for (reason, version, modes, updates, starts) in [
        (SCRIPT, None, none, true, false),
        (SCRIPT, version, none, true, false),
        (SCRIPT, None, open, true, false),
        (SCRIPT, version, open, true, false),
        (MISSING, version, none, false, false),
        (MISSING, version, open, false, true),
    ] {
        server.route("GET", ACCOUNTS, both(reason, version, modes));
        form.update_in(cx, |view, _, cx| view.load(true, cx));
        settle(cx);
        let row = format!("{reason} {version:?} {modes:?}");
        form.update_in(cx, |view, _, cx| {
            assert_eq!(view.runtime.as_deref(), Some("codex"), "{row}");
            assert_eq!(
                view.update_first(cx),
                codex.clone().filter(|_| updates),
                "{row}"
            );
            assert_eq!(view.can_start(cx), starts, "{row}");
        });
        let on = if cfg!(target_os = "macos") {
            "this Mac"
        } else {
            "this machine"
        };
        let why = format!(
            "The Codex on {on} can’t run in the sandbox the way it was installed. \
             Update Codex adds the official one beside it."
        );
        // debug_bounds wants a name that lives as long as the program.
        let said = cx.debug_bounds(Box::leak(why.into_boxed_str())).is_some();
        assert_eq!(said, updates, "{row}");
    }

    // The service still has the script after the update, or an old version
    // first, until it has seen the new program.
    server.route("GET", ACCOUNTS, both(SCRIPT, None, open));
    form.update_in(cx, |view, _, cx| view.load(true, cx));
    settle(cx);
    form.update_in(cx, |view, window, cx| {
        view.installer = |_| (install::Outcome::Done, "/usr/bin:/bin".into());
        let ticket = view.ticket.0.clone();
        view.go_on(&ticket, window, cx);
        assert_eq!(view.installing.get("codex"), Some(&None));
    });
    settle(cx);
    for still in [
        both(SCRIPT, None, open),
        both("unsupported_version", Some("0.1.0"), none),
        both(SCRIPT, version, none),
    ] {
        server.route("GET", ACCOUNTS, still);
        seconds_go_by(10, cx);
        form.update_in(cx, |view, _, cx| {
            assert_eq!(view.needed(), Some(Needs::Look));
            assert!(!view.can_start(cx));
        });
    }
    server.route(
        "GET",
        ACCOUNTS,
        pools(usable(json!("a")), usable(json!("b"))),
    );
    seconds_go_by(10, cx);
    form.update_in(cx, |view, _, cx| {
        assert_eq!(view.runtime.as_deref(), Some("codex"));
        assert!(view.can_start(cx));
    });
}

#[gpui::test]
fn an_installer_that_ends_leaves_the_tool_chosen_meanwhile(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let refused = sandbox_refused();
    let (server, profile, connection, client) =
        setup_guide_fixture("choices-chosen-meanwhile", &root, Some((3, &refused)), &[]);
    let old = json!({"sign_in": false, "managed_modes": [], "reason": "unsupported_version",
                     "installed_version": "0.1.0", "minimum_version": "0.2.0"});
    server.route(
        "GET",
        ACCOUNTS,
        pools((json!("a"), old), usable(json!("b"))),
    );
    let (form, cx) = opened_guide(&root, (profile, connection, client), cx);
    form.update_in(cx, |view, window, cx| {
        view.installer = |_| (install::Outcome::Done, "/usr/bin:/bin".into());
        view.step_tool(1, cx);
        assert_eq!(view.runtime.as_deref(), Some("codex"));
        let ticket = view.ticket.0.clone();
        view.go_on(&ticket, window, cx);
        // It still runs as the person goes on with the other tool.
        assert_eq!(view.updating().as_deref(), Some("Codex"));
        view.step_tool(1, cx);
        assert!(view.can_start(cx));
    });
    settle(cx);
    form.update_in(cx, |view, _, cx| {
        assert!(view.installing.is_empty(), "it ended");
        assert_eq!(view.runtime.as_deref(), Some("claude"));
        assert!(view.can_start(cx));
        assert_eq!(view.needs("codex"), Some(Needs::Look));
    });

    // Nor is it taken back later, where the tools couldn't be read as it ended.
    let tools = std::fs::read(root.join("runtimes.json")).unwrap();
    std::fs::write(root.join("runtimes.json"), "").unwrap();
    form.update_in(cx, |view, _, cx| {
        view.step_tool(1, cx);
        view.install("codex".into(), cx);
    });
    settle(cx);
    std::fs::write(root.join("runtimes.json"), tools).unwrap();
    form.update_in(cx, |view, _, cx| {
        assert!(view.installing.is_empty() && view.error.is_some());
        view.step_tool(1, cx);
        view.load(true, cx);
    });
    settle(cx);
    form.update_in(cx, |view, _, _| {
        assert_eq!(view.error, None);
        assert_eq!(view.runtime.as_deref(), Some("claude"));
    });

    // Start in the tool that was chosen all along is going on with it too.
    form.update_in(cx, |view, window, cx| {
        view.install("codex".into(), cx);
        let ticket = view.ticket.0.clone();
        view.go_on(&ticket, window, cx);
        assert!(view.start.is_some());
    });
    settle(cx);
    form.update_in(cx, |view, _, _| {
        assert!(view.installing.is_empty(), "it ended");
        assert_eq!(view.runtime.as_deref(), Some("claude"));
    });
}

/// A guide whose tools are all installed, while Core still answers for the
/// machine as it was before.
fn guide_not_seen_yet<'a>(
    label: &str,
    root: &Path,
    cx: &'a mut gpui::TestAppContext,
) -> (
    crate::desktop::tests::FakeCore,
    Entity<Form>,
    &'a mut gpui::VisualTestContext,
) {
    let (server, profile, connection, client) = setup_guide_fixture(label, root, None, &[]);
    server.route("GET", ACCOUNTS, pools(not_seen(), not_seen()));
    let (form, cx) = opened_guide(root, (profile, connection, client), cx);
    (server, form, cx)
}

/// As Core lists a tool it hasn't found on the machine.
fn not_seen() -> (Value, Value) {
    let capabilities = json!({"sign_in": false, "managed_modes": [], "reason": "not_installed",
                              "installed_version": null, "minimum_version": "0.2.0"});
    (json!(null), capabilities)
}

fn seconds_go_by(seconds: u64, cx: &mut gpui::VisualTestContext) {
    for _ in 0..seconds {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        settle(cx);
    }
}

#[gpui::test]
fn a_tool_just_installed_is_signed_in_to_once_core_has_seen_it(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, form, cx) = guide_not_seen_yet("choices-seen-later", &root, cx);
    form.update_in(cx, |view, _, cx| {
        // As an install leaves it: chosen.
        view.step_tool(1, cx);
        assert_eq!(view.runtime.as_deref(), Some("claude"));
        assert_eq!(view.sign_in_first(cx), None);
        assert!(!view.can_start(cx));
    });
    seconds_go_by(30, cx);
    form.update_in(cx, |view, _, cx| assert!(!view.can_start(cx)));

    server.route("GET", ACCOUNTS, pools(not_seen(), usable(json!(null))));
    seconds_go_by(10, cx);
    let claude = Some(("claude".to_owned(), "Claude Code".to_owned()));
    form.update_in(cx, |view, _, cx| {
        assert_eq!(view.sign_in_first(cx), claude, "without a press");
    });
}

#[gpui::test]
fn core_is_asked_once_to_look_at_its_tools_after_an_install(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, form, cx) = guide_not_seen_yet("choices-asks-to-look", &root, cx);
    let asked = || {
        let requests = server.requests();
        let refresh = "/api/runtime-accounts/refresh?machine=5f2c9e0d1b7a4e38";
        let asked = requests
            .iter()
            .filter(|r| r.method == "POST" && r.path == refresh);
        asked.count()
    };
    const PATH: &str = "/usr/bin:/bin";
    form.update_in(cx, |view, _, cx| {
        view.installer = |_| (install::Outcome::Failed("No room.".into()), PATH.into());
        view.install("claude".into(), cx);
    });
    seconds_go_by(10, cx);
    assert_eq!(asked(), 0, "nothing was installed");
    form.update_in(cx, |view, _, cx| {
        let failed = Some("No room.".to_owned());
        assert_eq!(view.installing.get("claude"), Some(&failed));
        view.installer = |_| (install::Outcome::Done, PATH.into());
        view.install("claude".into(), cx);
    });
    seconds_go_by(30, cx);
    assert_eq!(asked(), 1);

    // Core refused it here: the step goes on as without it.
    server.route("GET", ACCOUNTS, pools(not_seen(), usable(json!(null))));
    seconds_go_by(10, cx);
    form.update_in(cx, |view, _, cx| {
        let claude = Some(("claude".to_owned(), "Claude Code".to_owned()));
        assert_eq!(view.sign_in_first(cx), claude);
        assert_eq!(view.error, None);
    });
}

#[gpui::test]
fn a_tool_just_installed_waits_for_accounts_that_cannot_be_read_at_first(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, profile, connection, client) =
        setup_guide_fixture("choices-installed-unread", &root, None, &[]);
    let failed = || crate::desktop::tests::FakeReply::json(503, json!({"detail": "unavailable"}));
    server.route("GET", ACCOUNTS, failed());
    let (form, cx) = opened_guide(&root, (profile, connection, client), cx);
    form.update_in(cx, |view, _, cx| {
        assert!(view.can_start(cx), "nothing was installed");
    });
    let installed = |form: &Entity<Form>, cx: &mut gpui::VisualTestContext| {
        form.update_in(cx, |view, _, cx| {
            view.installer = |_| (install::Outcome::Done, "/usr/bin:/bin".into());
            view.install("claude".into(), cx);
        });
        settle(cx);
    };

    installed(&form, cx);
    let claude = Some(("claude".to_owned(), "Claude Code".to_owned()));
    for _ in 0..2 {
        form.update_in(cx, |view, _, cx| {
            assert!(!view.can_start(cx), "before its accounts were read");
            assert_eq!(view.waits_for(Needs::Look, cx), claude);
        });
        seconds_go_by(30, cx);
    }
    server.route(
        "GET",
        ACCOUNTS,
        pools(usable(json!(null)), usable(json!(null))),
    );
    seconds_go_by(10, cx);
    form.update_in(cx, |view, _, cx| {
        assert_eq!(view.sign_in_first(cx), claude, "without a press");
    });

    // Never read, they hold the start back for two minutes and no longer.
    server.route("GET", ACCOUNTS, failed());
    installed(&form, cx);
    seconds_go_by(110, cx);
    form.update_in(cx, |view, _, cx| assert!(!view.can_start(cx)));
    seconds_go_by(30, cx);
    form.update_in(cx, |view, _, cx| assert!(view.can_start(cx)));
    let since = server.request_cursor();
    seconds_go_by(60, cx);
    assert_eq!(server.request_cursor(), since, "it asks no more");
}

#[gpui::test]
fn a_tool_core_never_sees_is_said_to_be_missing_only_after_a_while(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, form, cx) = guide_not_seen_yet("choices-never-seen", &root, cx);
    // Codex wasn't looked for yet, which is no word about where it is.
    let mut unchecked = not_seen();
    unchecked.1["reason"] = json!("runtime_unsupported");
    server.route("GET", ACCOUNTS, pools(unchecked, not_seen()));
    form.update_in(cx, |view, _, cx| view.step_tool(1, cx));
    for _ in 0..2 {
        form.update_in(cx, |view, _, cx| {
            assert_eq!(view.needed(), Some(Needs::Look));
            assert!(!view.can_start(cx));
        });
        assert!(cx.debug_bounds("recheck-tools").is_none());
        seconds_go_by(60, cx);
    }

    seconds_go_by(60, cx);
    form.update_in(cx, |view, _, cx| assert!(!view.can_start(cx)));
    assert!(cx.debug_bounds("recheck-tools").is_some());
    let since = server.request_cursor();
    seconds_go_by(60, cx);
    assert_eq!(server.request_cursor(), since, "it asks no more");

    // It is on this machine, so what is said is that the service misses it.
    let missed = if cfg!(target_os = "macos") {
        "Claude Code is installed on this Mac, but Agent Interface Core’s service doesn’t find it."
    } else {
        "Claude Code is installed on this machine, but Agent Interface Core’s service doesn’t find it."
    };
    assert!(cx.debug_bounds(missed).is_some(), "not said: {missed}");
    let core = root.join("agent-interface");
    let core = core.to_str().unwrap();
    for (selector, command) in [
        ("service-copy-0", format!("{core} service install")),
        (
            "service-copy-1",
            format!("{core} down && {core} up --detach"),
        ),
    ] {
        let copy = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(copy.center(), gpui::Modifiers::none());
        settle(cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied, Some(command), "whole");
    }

    form.update_in(cx, |view, _, cx| {
        view.step_tool(1, cx);
        let Some(Needs::Other(why)) = view.needed() else {
            panic!("{:?}", view.needed());
        };
        assert!(why.contains("hasn’t been checked on this "), "{why}");
    });
    settle(cx);
    assert!(cx.debug_bounds("service-copy-0").is_none());
}

#[gpui::test]
fn checking_again_is_still_there_after_a_check_that_failed(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (_server, form, cx) = guide_not_seen_yet("choices-check-fails", &root, cx);
    seconds_go_by(180, cx);

    std::fs::write(root.join("runtimes.json"), "").unwrap();
    let again = cx.debug_bounds("recheck-tools").unwrap();
    cx.simulate_click(again.center(), gpui::Modifiers::none());
    settle(cx);
    form.update_in(cx, |view, _, _| {
        assert!(view.error.is_some(), "the tools were read");
        let needed = view.needed();
        assert!(
            !matches!(needed, None | Some(Needs::Look | Needs::SignIn)),
            "{needed:?}"
        );
    });
    assert!(cx.debug_bounds("recheck-tools").is_some());
}

#[gpui::test]
fn a_guide_still_starts_where_the_app_can_add_no_account(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, profile, connection, client) =
        setup_guide_fixture("choices-no-wall", &root, None, &[]);
    let without = |reason: &str| {
        let capabilities =
            json!({"sign_in": false, "managed_modes": ["unsandboxed"], "reason": reason});
        (json!(null), capabilities)
    };
    server.route(
        "GET",
        ACCOUNTS,
        pools(
            without("confinement_unavailable"),
            without("confinement_unavailable"),
        ),
    );
    let (form, cx) = opened_guide(&root, (profile, connection, client), cx);
    for _ in 0..2 {
        form.update_in(cx, |view, _, cx| {
            assert_eq!(view.needed(), None, "{:?}", view.runtime);
            assert!(view.can_start(cx));
            view.step_tool(1, cx);
        });
    }

    // Accounts that can't be read hold nothing back either, once that is known.
    let failed = crate::desktop::tests::FakeReply::json(503, json!({"detail": "unavailable"}));
    server.route("GET", ACCOUNTS, failed);
    form.update_in(cx, |view, _, cx| {
        view.read_accounts(cx);
        assert!(!view.can_start(cx));
    });
    settle(cx);
    form.update_in(cx, |view, _, cx| {
        assert!(view.held.is_none());
        assert!(view.can_start(cx));
    });
}

#[gpui::test]
fn a_start_refused_for_want_of_an_account_is_over_once_signed_in(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut refused = sandbox_refused();
    refused["code"] = json!("account_required");
    refused["message"] = json!("Sign in to Claude Code first, then try again");
    let (server, profile, connection, client) =
        setup_guide_fixture("choices-account-required", &root, Some((3, &refused)), &[]);
    let none = || usable(json!(null));
    server.route("GET", ACCOUNTS, pools(none(), usable(json!("a"))));
    let (form, cx) = opened_guide(&root, (profile, connection, client), cx);
    form.update_in(cx, |view, _, cx| {
        assert_eq!(view.runtime.as_deref(), Some("claude"));
        assert!(view.can_start(cx));
    });

    // The account is gone by the time the agent starts.
    server.route("GET", ACCOUNTS, pools(none(), none()));
    cx.simulate_keystrokes("enter");
    settle(cx);
    let mut signed_in = codex_sign_in("signed_in", json!("a"));
    signed_in["runtime"] = json!("claude");
    form.update_in(cx, |view, _, cx| {
        let claude = Some(("claude".to_owned(), "Claude Code".to_owned()));
        assert_eq!(view.sign_in_first(cx), claude);
    });
    let refusal = form.update_in(cx, |view, _, cx| view.shown_failure(cx));

    server.route(
        "POST",
        SIGN_INS,
        crate::desktop::tests::FakeReply::ok(signed_in),
    );
    server.route("GET", ACCOUNTS, pools(none(), usable(json!("a"))));
    cx.simulate_keystrokes("enter");
    settle(cx);
    form.update_in(cx, |view, _, cx| {
        assert!(view.signing_in.is_none());
        assert!(view.can_start(cx));
        assert_eq!(view.shown_failure(cx), None, "it is signed in");
    });
    // Why nothing started, without a next step that isn't the button's.
    assert_eq!(
        refusal.as_deref(),
        Some("Sign in to Claude Code first, then try again.")
    );
    let sent = std::fs::read_to_string(root.join("setup_reply.json.sent")).unwrap();
    assert_eq!(sent.lines().count(), 1, "it doesn't start by itself");
}

#[gpui::test]
fn a_refusal_for_want_of_an_account_outlasts_an_edit(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut refused = sandbox_refused();
    refused["code"] = json!("account_required");
    refused["message"] = json!("Sign in to Claude Code first, then try again");
    let (server, profile, connection, client) =
        setup_guide_fixture("choices-account-edited", &root, Some((3, &refused)), &[]);
    let (form, cx) = opened_guide(&root, (profile, connection, client), cx);
    // Whether there is an account can't be read by then: no sign-in is offered.
    let failed = crate::desktop::tests::FakeReply::json(503, json!({"detail": "unavailable"}));
    server.route("GET", ACCOUNTS, failed);
    let rename = |view: &mut Form, name: &str, cx: &mut Context<Form>| {
        view.name.update(cx, |field, cx| field.set_value(name, cx));
    };
    for (early, name) in [(true, "lead"), (false, "chief")] {
        form.update_in(cx, |view, _, cx| {
            assert_eq!(view.runtime.as_deref(), Some("claude"));
            let ticket = view.ticket.0.clone();
            view.submit(&ticket, cx);
            assert!(view.busy(cx));
            if early {
                rename(view, name, cx);
            }
        });
        settle(cx);
        if !early {
            form.update_in(cx, |view, _, cx| rename(view, name, cx));
        }
        form.update_in(cx, |view, _, cx| {
            assert!(view.changed && !view.busy(cx));
            assert_eq!(view.sign_in_first(cx), None);
            assert!(view.shown_failure(cx).is_some(), "edited early: {early}");
        });
    }

    // It says nothing of another tool, and still holds for this one.
    form.update_in(cx, |view, _, cx| {
        view.step_tool(1, cx);
        assert_eq!(view.runtime.as_deref(), Some("codex"));
        assert_eq!(view.shown_failure(cx), None);
        view.step_tool(1, cx);
        assert!(view.shown_failure(cx).is_some());
    });
}

#[gpui::test]
fn an_earlier_start_left_open_says_what_holds_the_next_one(cx: &mut gpui::TestAppContext) {
    const ONE: &str = "An earlier start in this profile didn't finish. Finish or forget it before starting another.";
    const TWO: &str = "2 earlier starts in this profile didn't finish. Finish or forget them before starting another.";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut unanswered = sandbox_refused();
    unanswered["code"] = json!("service_unavailable");
    unanswered["message"] = json!("The service did not answer");
    unanswered["retry"] = json!("same_request");
    let (_server, profile, connection, client) =
        setup_guide_fixture("choices-left-open", &root, Some((3, &unanswered)), &[]);
    let id = profile.item().profile_id.clone();
    let (form, cx) = opened_guide(&root, (profile, connection, client), cx);
    assert!(cx.debug_bounds(ONE).is_none());

    // Its own request can be sent again, which nothing holds.
    cx.simulate_keystrokes("enter");
    settle(cx);
    form.update_in(cx, |view, _, cx| {
        assert_eq!(
            view.start.as_ref().unwrap().0.read(cx).saved_open(),
            Some(true)
        );
        assert!(view.can_start(cx));
    });
    assert!(cx.debug_bounds(ONE).is_some());
    // While it is sent again, it is no earlier one to finish or forget.
    form.update_in(cx, |view, window, cx| {
        let ticket = view.ticket.0.clone();
        view.go_on(&ticket, window, cx);
    });
    cx.update(|window, _| window.refresh());
    let shown = cx.debug_bounds(ONE).is_some();
    form.update_in(cx, |view, _, cx| assert!(view.busy(cx), "it ended"));
    assert!(!shown, "said of the start under way");
    settle(cx);

    // To a step opened anew it is an earlier one.
    form.update_in(cx, |view, _, cx| {
        assert!(!view.busy(cx));
        view.returned(cx);
    });
    settle(cx);
    assert!(cx.debug_bounds(ONE).is_some());
    form.update_in(cx, |view, _, cx| {
        assert!(!view.can_start(cx));
        let State::Ready { pending, .. } = &mut view.state else {
            panic!("the tools were not read");
        };
        *pending = 2;
        cx.notify();
    });
    settle(cx);
    assert!(cx.debug_bounds(TWO).is_some());

    form.update_in(cx, |view, _, cx| {
        let controller = view.controller().unwrap();
        for open in controller.pending(&id, &|| true).unwrap() {
            controller.forget(&open.key, Some(open.revision)).unwrap();
        }
        view.load(true, cx);
    });
    settle(cx);
    assert!(cx.debug_bounds(ONE).is_none() && cx.debug_bounds(TWO).is_none());
    form.update_in(cx, |view, _, cx| assert!(view.can_start(cx)));
}

#[gpui::test]
fn own_instructions_left_empty_are_asked_for(cx: &mut gpui::TestAppContext) {
    const ASKED: &str =
        "Write your instructions under More options, or choose Coordinating agent again.";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (_server, profile, connection, client) =
        setup_guide_fixture("choices-no-instructions", &root, None, &[]);
    let (form, cx) = opened_guide(&root, (profile, connection, client), cx);
    assert!(cx.debug_bounds(ASKED).is_none());

    for (typed, open) in [("", false), ("", true), (" \n", false), ("Go.", false)] {
        form.update_in(cx, |view, _, cx| {
            view.custom_brief = true;
            view.more = open;
            view.brief
                .update(cx, |field, cx| field.set_value(typed, cx));
            cx.notify();
        });
        settle(cx);
        let empty = typed.trim().is_empty();
        assert_eq!(cx.debug_bounds(ASKED).is_some(), empty, "{typed:?} {open}");
        form.update_in(cx, |view, _, cx| assert_eq!(view.can_start(cx), !empty));
    }
}

#[gpui::test]
fn a_name_left_empty_is_asked_for(cx: &mut gpui::TestAppContext) {
    const ASKED: &str = "Give your orchestrator a name.";
    const WRONG: &str = "Use letters, numbers, - or _.";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (_server, profile, connection, client) =
        setup_guide_fixture("choices-no-name", &root, None, &[]);
    let (form, cx) = opened_guide(&root, (profile, connection, client), cx);

    for (typed, said) in [
        ("", Some(ASKED)),
        ("  ", Some(ASKED)),
        ("lead!", Some(WRONG)),
        ("team.lead", Some(WRONG)),
        ("lead", None),
    ] {
        form.update_in(cx, |view, _, cx| {
            view.name.update(cx, |field, cx| field.set_value(typed, cx));
            cx.notify();
        });
        settle(cx);
        for hint in [ASKED, WRONG] {
            let shown = cx.debug_bounds(hint).is_some();
            assert_eq!(shown, said == Some(hint), "{typed:?}: {hint}");
        }
        form.update_in(cx, |view, _, cx| {
            assert_eq!(view.can_start(cx), said.is_none(), "{typed:?}");
        });
    }
}

#[gpui::test]
fn the_step_says_whose_sign_in_an_agent_uses(cx: &mut gpui::TestAppContext) {
    const OWN: &str = "Agents use their own sign-in, not the one from your terminal.";
    const NAMED: &str = "Signed in as name@example.com.";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, profile, connection, client) =
        setup_guide_fixture("choices-whose-sign-in", &root, None, &[]);
    // Beside the default there is another account, which is never the one named.
    let accounts = |hint: Value, state: &str| {
        let account = |id: &str, hint: Value| {
            json!({"id": id, "runtime": "codex", "label": "Codex", "hint": hint,
                   "is_default": id == "a", "quota": {"state": state}})
        };
        let items = [account("b", json!("other@example.com")), account("a", hint)];
        crate::desktop::tests::FakeReply::ok(json!({
            "schema_version": 1, "machine": "5f2c9e0d1b7a4e38", "revision": 1,
            "config_revision": 1, "runtimes": [{"runtime": "codex", "default_account_id": "a",
                "capabilities": {"sign_in": true, "managed_modes": ["sandboxed"]}, "items": items}]
        }))
    };
    let address = || json!(" name@example.com ");
    let none = || usable(json!(null));
    server.route("GET", ACCOUNTS, pools(none(), none()));
    let (form, cx) = opened_guide(&root, (profile, connection, client), cx);
    for (row, reply, said) in [
        ("no account", pools(none(), none()), Some(OWN)),
        ("an address", accounts(address(), "healthy"), Some(NAMED)),
        ("no address", accounts(json!(null), "healthy"), None),
        ("a blank one", accounts(json!("  "), "healthy"), None),
        ("its login over", accounts(address(), "signed_out"), None),
    ] {
        server.route("GET", ACCOUNTS, reply);
        form.update_in(cx, |view, _, cx| view.load(true, cx));
        settle(cx);
        form.update_in(cx, |view, _, _| {
            assert_eq!(view.runtime.as_deref(), Some("codex"), "{row}");
        });
        for words in [OWN, NAMED, "Signed in as other@example.com."] {
            let shown = cx.debug_bounds(words).is_some();
            assert_eq!(shown, said == Some(words), "{row}: {words}");
        }
    }
}

/// Open `help` under what holds the start.
fn open_help(form: &Form, help: Help, cx: &mut Context<Form>) {
    let (sandbox, _) = form.sandbox.as_ref().unwrap();
    sandbox.update(cx, |sandbox, _| sandbox.help = Some(help));
}

/// The refusal of a machine that can't sandbox any agent, as Core words it.
fn sandbox_refused() -> Value {
    json!({
        "schema_version": 4,
        "request_id": "__REQ_ID__",
        "seq": 1,
        "type": "result",
        "action": "first_agent",
        "status": "action_required",
        "code": "sandbox_unavailable",
        "message": "the agent's machine cannot sandbox claude: the kernel refused a user namespace: /proc/self/setgroups: Permission denied (os error 13). This machine cannot confine an agent, so none starts in its sandbox here until that is fixed and the service restarted. The owner can record the agent as unsandboxed with 'agent-interface access mode NAME unsandboxed', which runs it with no agent sandbox, under its CLI's own permission settings",
        "data": {
            "agent_name": "orchestrator",
            "ready": "not_started",
            "launch_id": null,
            "greeting_delivery_id": null,
            "evidence": ""
        },
        "completed_steps": [],
        "retry": "new_request"
    })
}

#[gpui::test]
fn a_refused_sandbox_is_tried_again_as_a_new_request_and_goes_when_a_choice_changes(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("guide-home");
    std::fs::create_dir(&project).unwrap();
    let refused = sandbox_refused();
    let (_server, profile, connection, client) =
        setup_guide_fixture("choices-sandbox-refused", &root, Some((3, &refused)), &[]);
    let (form, cx) = cx.add_window_view(|window, cx| {
        let mut form = Form::new(client, root.clone(), profile, "Skip", window, cx);
        form.project = Some(project);
        form.as_guide(true, Some(connection), window, cx);
        form
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    for _ in 0..2 {
        form.update_in(cx, |view, _, cx| {
            assert!(view.can_start(cx));
            let ticket = view.ticket.0.clone();
            view.submit(&ticket, cx);
            assert_eq!(view.sandbox.as_ref().unwrap().0.read(cx).help, None);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        form.update_in(cx, |view, _, cx| {
            assert_eq!(
                view.sandbox_refused(cx).as_deref(),
                refused["message"].as_str()
            );
            assert!(!view.changed);
            open_help(view, Help::Fix, cx);
            // This Core doesn't list the choice: not offered, nor ever sent.
            assert!(!view.offers_unsandboxed(cx));
            view.without_sandbox = true;
            cx.notify();
        });
        cx.refresh().unwrap();
    }

    let sent = std::fs::read_to_string(root.join("setup_reply.json.sent")).unwrap();
    let sent: Vec<Value> = sent
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0]["request_id"], sent[1]["request_id"]);
    assert_eq!(sent[0]["agent"], sent[1]["agent"]);

    // Another name is another start: the button offers it by name again.
    form.update_in(cx, |view, _, cx| {
        view.name
            .update(cx, |field, cx| field.set_value("lead", cx));
    });
    form.update_in(cx, |view, _, cx| {
        assert!(view.can_start(cx));
        assert_eq!(view.shown_refusal(cx), None);
    });
}

#[gpui::test]
fn a_yes_to_no_sandbox_holds_for_one_request_after_a_refusal(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("guide-home");
    std::fs::create_dir(&project).unwrap();
    let refused = sandbox_refused();
    let (_server, profile, connection, client) = setup_guide_fixture(
        "choices-without-sandbox",
        &root,
        Some((3, &refused)),
        &["setup_agent_mode_v1"],
    );
    let (form, cx) = cx.add_window_view(|window, cx| {
        let mut form = Form::new(client, root.clone(), profile, "Skip", window, cx);
        form.project = Some(project);
        form.as_guide(true, Some(connection), window, cx);
        form
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("without-sandbox").is_none());

    // What the person does before each start, and the mode it is sent with.
    type Step = (fn(&mut Form, &mut Context<Form>), Option<&'static str>);
    let steps: [Step; 5] = [
        // Nothing was refused yet, so there is nothing to answer.
        (|view, cx| view.switch_sandbox(cx), None),
        // Refused, and no yes.
        (|_, _| {}, None),
        (|view, cx| view.switch_sandbox(cx), Some("unsandboxed")),
        // That yes was for the last request only.
        (|_, _| {}, None),
        // A yes for one agent is none for another.
        (
            |view, cx| {
                view.switch_sandbox(cx);
                view.name
                    .update(cx, |field, cx| field.set_value("lead", cx));
            },
            None,
        ),
    ];
    for (act, _) in &steps {
        form.update_in(cx, |view, _, cx| act(view, cx));
        cx.run_until_parked();
        form.update_in(cx, |view, _, cx| {
            let ticket = view.ticket.0.clone();
            view.submit(&ticket, cx);
            // A click on the switch that lands just after the start.
            view.switch_sandbox(cx);
            assert!(!view.without_sandbox);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        form.update_in(cx, |view, _, cx| {
            assert!(view.offers_unsandboxed(cx));
            assert_eq!(view.mode(cx), Mode::Sandboxed);
        });
        assert!(cx.debug_bounds("without-sandbox").is_some());
    }

    let sent = std::fs::read_to_string(root.join("setup_reply.json.sent")).unwrap();
    let sent: Vec<Value> = sent
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let modes: Vec<_> = sent
        .iter()
        .map(|sent| sent["agent"]["mode"].as_str())
        .collect();
    assert_eq!(modes, steps.map(|(_, mode)| mode));
    let ids: std::collections::BTreeSet<_> = sent
        .iter()
        .map(|sent| sent["request_id"].as_str())
        .collect();
    assert_eq!(ids.len(), sent.len());
}

/// The guide's screen to look at, as first run stages it.
#[cfg(target_os = "macos")]
mod pictures {
    use super::*;
    use crate::desktop::{onboarding::scene, scenarios::pictures::draw};

    struct Staged(Entity<Form>);
    impl Render for Staged {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let height = f32::from(window.viewport_size().height);
            let form = self.0.clone();
            crate::desktop::design::with_lifted(move || {
                let (t, c) = (tokens(), colors());
                crate::desktop::design::Lifted(
                    div()
                        .size_full()
                        .bg(ui::window_fill())
                        .text_color(c.text)
                        .font_family(t.font.ui.clone())
                        .child(ui::setup_stage(
                            "picture",
                            ui::setup_top(height, 0.),
                            scene::mark(t.size.setup_mark, scene::Face::icon(), 1.0),
                            ui::setup_title("Start your orchestrator"),
                            ui::setup_line("Your orchestrator learns what you\u{2019}re working on and proposes the agents for it. You approve each one."),
                            form,
                        ))
                        .into_any_element(),
                )
            })
        }
    }

    /// Draw the guide in a window `size`; `press` acts on it before each
    /// frame, from the first one that can start.
    fn guide(
        name: &str,
        size: (f32, f32),
        mut press: impl FnMut(&mut Form, usize, &mut Context<Form>),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let refused = sandbox_refused();
        let (_server, profile, connection, client) =
            setup_guide_fixture(name, &root, Some((3, &refused)), &["setup_agent_mode_v1"]);
        let mut frame = 0;
        draw(
            name,
            size,
            |window, cx| {
                Staged(cx.new(|cx| {
                    let mut form = Form::new(client, root, profile, "Skip for now", window, cx);
                    form.as_guide(true, Some(connection), window, cx);
                    form
                }))
            },
            |staged: &mut Staged, _, cx| {
                staged.0.update(cx, |form, cx| {
                    if form.can_start(cx) || frame > 0 {
                        press(form, frame, cx);
                        frame += 1;
                    }
                })
            },
        );
    }

    fn start(form: &mut Form, cx: &mut Context<Form>) {
        let ticket = form.ticket.0.clone();
        form.submit(&ticket, cx);
    }

    #[test]
    #[ignore = "draws a picture to look at; checks nothing"]
    fn guide_ready() {
        guide("guide-ready", (1040., 700.), |_, _, _| {});
    }

    #[test]
    #[ignore = "draws a picture to look at; checks nothing"]
    fn guide_refused() {
        guide("guide-refused", (1040., 700.), |form, frame, cx| {
            if frame == 0 {
                start(form, cx);
            }
        });
    }

    #[test]
    #[ignore = "draws a picture to look at; checks nothing"]
    fn guide_refused_without() {
        guide("guide-refused-without", (1040., 760.), |form, frame, cx| {
            if frame == 0 {
                start(form, cx);
            }
            form.without_sandbox = true;
        });
    }

    #[test]
    #[ignore = "draws a picture to look at; checks nothing"]
    fn guide_refused_fix() {
        guide("guide-refused-fix", (1040., 860.), |form, frame, cx| {
            if frame == 0 {
                start(form, cx);
            }
            open_help(form, Help::Fix, cx);
        });
    }

    #[test]
    #[ignore = "draws a picture to look at; checks nothing"]
    fn guide_refused_narrow() {
        guide("guide-refused-narrow", (420., 900.), |form, frame, cx| {
            if frame == 0 {
                start(form, cx);
            }
        });
    }
}
