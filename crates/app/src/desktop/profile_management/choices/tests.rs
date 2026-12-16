use super::*;
use agent_interface_roster::profiles::setup::Action;
use serde_json::{Value, json};
use std::path::Path;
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
            home: false,
            state,
            joined_at: None,
            last_seen: last_seen.map(str::to_owned),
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
        guide_card(&missing_claude, false, Some(&None)),
        ("Installing…", false, true, None)
    );
    assert_eq!(
        guide_card(&missing_claude, false, Some(&Some("boom".into()))),
        ("Couldn't install", true, false, Some("Try again"))
    );
    assert_eq!(
        guide_card(&missing_claude, false, None),
        ("Not installed", false, false, Some("Install"))
    );
    assert_eq!(
        guide_card(&missing_ag, false, None),
        ("Not installed", false, false, None)
    );
    assert_eq!(
        guide_card(by_id("claude"), true, None),
        ("Signed in", false, false, None)
    );
    assert_eq!(
        guide_card(by_id("codex"), false, None),
        ("Sign in when it starts", false, false, None)
    );

    // Auto-filled name refills only when untouched; Tab cycling skips hidden Place; may_start gates start.
    assert_eq!(refilled("", None, Some("auto".into())), Some("auto".into()));
    assert_eq!(refilled("auto", Some("auto"), None), Some(String::new()));
    assert_eq!(refilled("typed", Some("auto"), Some("new".into())), None);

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
if [ "$1" = "runtimes" ]; then
    /bin/cat "$RUNTIMES_FILE"
    exit 0
fi
if [ "$1" = "setup" ] && [ "$2" = "--file" ] && [ "$4" = "--jsonl" ]; then
    req=$(/bin/cat "$3")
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

    form.update_in(cx, |view, _, cx| {
        assert_eq!(view.machines.len(), 2);
        view.choose_machine(Some(remote_id.into()), cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        assert!(matches!(view.elsewhere, Some(Elsewhere::Listed { .. })));
        assert_eq!(view.runtime.as_deref(), Some("opencode"));
        // Arrow keys must not switch back to the local machine's Codex.
        view.step_tool(1, cx);
        assert_eq!(view.runtime.as_deref(), Some("opencode"));
    });
}

#[gpui::test]
fn remote_machine_form_blocks_agent_name_already_taken_on_profile(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let server = crate::desktop::tests::FakeCore::start("choices-taken");
    let remote_id = "remotedesk02";
    setup_remote_machine_routes(&server, remote_id);
    let client = fake_runtimes_cli(dir.path(), &runtimes(), None);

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

fn setup_guide_fixture(
    label: &str,
    root: &std::path::Path,
    ready_event: Option<(i32, &Value)>,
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
        "home": true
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
        "/api/profile/accounts/status?runtime=codex",
        crate::desktop::tests::FakeReply::ok(json!({
            "schema_version": 1,
            "profile_id": profile_id,
            "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
            "runtime": "codex",
            "storage": "missing"
        })),
    );
    server.route(
        "GET",
        "/api/profile/accounts/status?runtime=claude",
        crate::desktop::tests::FakeReply::ok(json!({
            "schema_version": 1,
            "profile_id": profile_id,
            "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
            "runtime": "claude",
            "storage": "present"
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
        setup_guide_fixture("choices-guide-pref", &root, None);

    // Start in guide mode without a connection so initial selection picks the
    // first catalog entry ("codex"), keeping project inside the tempdir.
    let (form, cx) = cx.add_window_view(|window, cx| {
        let mut form = Form::new(client, root.clone(), guide_profile, "Skip", window, cx);
        form.project = Some(project);
        form.as_guide(false, None, window, cx);
        form
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    form.read_with(cx, |view, _| {
        assert_eq!(view.runtime.as_deref(), Some("codex"));
    });

    // Attaching the connection reads account statuses and switches selection to
    // the signed-in runtime ("claude").
    form.update_in(cx, |view, window, cx| {
        view.as_guide(false, Some(connection), window, cx);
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
        setup_guide_fixture("choices-guide-open", &root, Some((0, &ready_event)));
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

fn sandbox_unavailable_event() -> Value {
    json!({
        "schema_version": 4,
        "request_id": "__REQ_ID__",
        "seq": 1,
        "type": "result",
        "action": "first_agent",
        "status": "action_required",
        "code": "sandbox_unavailable",
        "message": "the agent's machine cannot sandbox codex: /proc/self/setgroups: EACCES",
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

fn guide_access_record(name: &str, mode: &str) -> Value {
    json!({
        "schema_version": 1,
        "name": name,
        "revision": 2,
        "mode": mode,
        "unsandboxed_skip_prompts": false,
        "execution_access": {
            "grants": [],
            "reach": {"kind": "repositories", "items": []}
        },
        "target_scope": {"kind": "team", "agents": []},
        "capabilities": {}
    })
}

fn sandbox_guide_fixture(
    label: &str,
    root: &std::path::Path,
) -> (crate::desktop::tests::FakeCore, Profile, Connection, Client) {
    let refused = sandbox_unavailable_event();
    setup_guide_fixture(label, root, Some((3, &refused)))
}

#[gpui::test]
fn guide_sandbox_refusal_requires_unsandboxed_consent_before_starting(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("sandbox-consent");
    std::fs::create_dir(&project).unwrap();
    let (_server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-sandbox-consent", &root);
    let (form, cx) = cx.add_window_view(|window, cx| {
        let mut form = Form::new(client, root.clone(), guide_profile, "Skip", window, cx);
        form.project = Some(project);
        form.as_guide(false, Some(connection), window, cx);
        form
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        assert!(view.sandbox_refused(cx));
        assert!(!view.unsandboxed);
        assert!(!view.can_start(cx));
        // Consent is off: submit sends nothing.
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
        assert!(!view.finished);
    });

    form.update_in(cx, |view, _, cx| {
        view.unsandboxed = true;
        cx.notify();
    });
    cx.refresh().unwrap();
    form.update_in(cx, |view, _, cx| assert!(view.can_start(cx)));

    // Editing a choice makes the refused request stale: the fallback no longer
    // applies, consent resets, and Start sends a fresh setup request instead.
    form.update_in(cx, |view, _, cx| {
        view.name
            .update(cx, |field, cx| field.set_value("worker", cx));
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    form.update_in(cx, |view, _, cx| {
        assert!(view.changed);
        assert!(!view.unsandboxed);
        assert!(view.fallback_error.is_none());
        assert!(view.sandbox_failure(cx));
        assert!(!view.sandbox_refused(cx));
        assert!(view.can_start(cx));
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    form.update_in(cx, |view, _, cx| {
        // The fresh setup request sent the changed choices and was refused
        // again: the warning applies to the new choices, with changed reset.
        assert!(!view.changed);
        assert!(view.sandbox_failure(cx));
        assert!(view.sandbox_refused(cx));
    });
}

#[gpui::test]
fn guide_retry_sandboxed_immediately_sends_a_fresh_setup_request(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("sandbox-retry");
    std::fs::create_dir(&project).unwrap();
    let (_server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-sandbox-retry", &root);
    let (form, cx) = cx.add_window_view(|window, cx| {
        let mut form = Form::new(client, root.clone(), guide_profile, "Skip", window, cx);
        form.project = Some(project);
        form.as_guide(false, Some(connection), window, cx);
        form
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        assert!(view.sandbox_refused(cx));
        view.unsandboxed = true;
        view.fallback_error = Some("old error".into());
        view.sandbox_help = true;
        view.copied_sandbox = Some("sandbox-copy-doctor");
        view.retry_sandboxed(cx);
        assert!(!view.unsandboxed);
        assert!(view.fallback_error.is_none());
        assert!(!view.sandbox_help);
        assert!(view.copied_sandbox.is_none());
        assert!(!view.changed);
        assert!(view.start.is_some());
        assert!(!view.sandbox_refused(cx));
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        // The fresh setup request ran and the fixture refused it again.
        assert!(view.sandbox_refused(cx));
        assert!(!view.finished);
    });
}

#[gpui::test]
fn guide_sandbox_fallback_starts_unsandboxed_and_opens_agent(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("sandbox-start");
    std::fs::create_dir(&project).unwrap();
    let (server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-sandbox-start", &root);
    let profile_id = guide_profile.item().profile_id.clone();
    let refusal = "the agent's machine cannot sandbox codex: /proc/self/setgroups: EACCES";
    server.route(
        "POST",
        "/api/agents/start",
        crate::desktop::tests::FakeReply::refused(422, "start_refused", refusal),
    );
    server.enqueue(
        "GET",
        "/api/agents",
        crate::desktop::tests::FakeReply::ok(json!({"items": []})),
    );
    server.route(
        "GET",
        "/api/agents",
        crate::desktop::tests::FakeReply::ok(json!({
            "items": [{"name": "orchestrator", "state": "idle"}]
        })),
    );
    server.route(
        "GET",
        "/api/agents/orchestrator/mode/preflight?mode=unsandboxed",
        crate::desktop::tests::FakeReply::ok(json!({
            "compatible": true,
            "reasons": [],
            "native_session_resets": false,
            "session_reset_notice": null,
            "running": false,
            "unsandboxed_skip_prompts_cleared": false,
            "warning": null
        })),
    );
    server.route(
        "PUT",
        "/api/agents/orchestrator/mode",
        crate::desktop::tests::FakeReply::ok(json!({
            "access": guide_access_record("orchestrator", "unsandboxed"),
            "native_session_resets": false,
            "session_reset_notice": null
        })),
    );
    server.route(
        "PUT",
        "/api/agents/orchestrator/place",
        crate::desktop::tests::FakeReply::ok(json!({
            "name": "orchestrator",
            "role": "orchestrator",
            "superior": null
        })),
    );
    server.route(
        "POST",
        "/api/agents/orchestrator/start",
        crate::desktop::tests::FakeReply::ok(json!({
            "ok": true,
            "session": "orchestrator",
            "already_existed": false,
            "ready": "not_waited",
            "reason": null
        })),
    );

    let (form, cx) = cx.add_window_view(|window, cx| {
        let mut form = Form::new(client, root.clone(), guide_profile, "Skip", window, cx);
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
    form.update_in(cx, |view, _, cx| assert!(view.sandbox_refused(cx)));

    let cursor = server.request_cursor();
    form.update_in(cx, |view, _, cx| {
        view.unsandboxed = true;
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    assert_eq!(*opened.borrow(), Some((profile_id, "orchestrator".into())));
    let requests = server.requests();
    let fallback: Vec<(String, String)> = requests[cursor..]
        .iter()
        .map(|request| (request.method.clone(), request.path.clone()))
        .collect();
    assert_eq!(
        fallback,
        vec![
            ("GET".into(), "/api/agents".into()),
            ("POST".into(), "/api/agents/start".into()),
            ("GET".into(), "/api/agents".into()),
            (
                "GET".into(),
                "/api/agents/orchestrator/mode/preflight?mode=unsandboxed".into(),
            ),
            ("PUT".into(), "/api/agents/orchestrator/mode".into()),
            ("PUT".into(), "/api/agents/orchestrator/place".into()),
            ("POST".into(), "/api/agents/orchestrator/start".into()),
        ]
    );
    let after = &requests[cursor..];
    let request_id = after[1]
        .header("X-Agent-Interface-Request-ID")
        .expect("fallback start carries a request id");
    assert_eq!(request_id.len(), 32);
    assert!(
        request_id
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );
    assert_eq!(after[1].json()["name"], "orchestrator");
    assert_eq!(after[1].json()["runtime"], "claude");
    assert_eq!(after[4].json(), json!({"mode": "unsandboxed"}));
    assert_eq!(
        after[5].json(),
        json!({"role": "orchestrator", "superior": null})
    );
}

#[gpui::test]
fn guide_sandbox_fallback_failure_shows_error_without_opening_agent(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("sandbox-fail");
    std::fs::create_dir(&project).unwrap();
    let (server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-sandbox-fail", &root);
    let refusal = "the agent's machine cannot sandbox codex: /proc/self/setgroups: EACCES";
    server.route(
        "POST",
        "/api/agents/start",
        crate::desktop::tests::FakeReply::refused(422, "start_refused", refusal),
    );
    server.route(
        "GET",
        "/api/agents",
        crate::desktop::tests::FakeReply::ok(json!({"items": []})),
    );

    let (form, cx) = cx.add_window_view(|window, cx| {
        let mut form = Form::new(client, root.clone(), guide_profile, "Skip", window, cx);
        form.project = Some(project);
        form.as_guide(false, Some(connection), window, cx);
        form
    });
    let opened = std::rc::Rc::new(std::cell::Cell::new(false));
    let recorded = opened.clone();
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&form, move |_, event: &Event, _| {
            if matches!(event, Event::Opened(_)) {
                recorded.set(true);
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

    let cursor = server.request_cursor();
    form.update_in(cx, |view, _, cx| {
        view.unsandboxed = true;
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        assert!(!view.finished);
        assert!(!view.fallback_running);
        assert!(view.sandbox_refused(cx));
        assert!(
            view.fallback_error
                .as_deref()
                .is_some_and(|error| error.contains("cannot sandbox codex")),
            "{:?}",
            view.fallback_error
        );
    });
    assert!(!opened.get());
    let requests = server.requests();
    let fallback: Vec<(String, String)> = requests[cursor..]
        .iter()
        .map(|request| (request.method.clone(), request.path.clone()))
        .collect();
    assert_eq!(
        fallback,
        vec![
            ("GET".into(), "/api/agents".into()),
            ("POST".into(), "/api/agents/start".into()),
            ("GET".into(), "/api/agents".into()),
        ]
    );
}

#[gpui::test]
fn guide_sandbox_help_toggles_copies_commands_and_resets_on_choice_change(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("sandbox-help");
    std::fs::create_dir(&project).unwrap();
    let (_server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-sandbox-help", &root);
    let (form, cx) = cx.add_window_view(|window, cx| {
        let mut form = Form::new(client, root.clone(), guide_profile, "Skip", window, cx);
        form.project = Some(project);
        form.as_guide(false, Some(connection), window, cx);
        form
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    form.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update_in(cx, |view, _, cx| {
        assert!(view.sandbox_refused(cx));
        assert!(!view.sandbox_help);
        view.toggle_sandbox_help(cx);
        assert!(view.sandbox_help);
        view.copy_sandbox_command(
            "sandbox-copy-doctor",
            "\"$HOME/.local/bin/agent-interface\" doctor",
            cx,
        );
        assert_eq!(view.copied_sandbox, Some("sandbox-copy-doctor"));
    });
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("\"$HOME/.local/bin/agent-interface\" doctor".into())
    );

    form.update_in(cx, |view, _, cx| {
        view.toggle_sandbox_help(cx);
        assert!(!view.sandbox_help);
        assert_eq!(view.copied_sandbox, None);
    });
    form.update_in(cx, |view, _, cx| {
        view.toggle_sandbox_help(cx);
        view.copy_sandbox_command(
            "sandbox-copy-check",
            "sysctl kernel.apparmor_restrict_unprivileged_userns",
            cx,
        );
        assert!(view.sandbox_help);
        assert_eq!(view.copied_sandbox, Some("sandbox-copy-check"));
        view.name
            .update(cx, |field, cx| field.set_value("worker", cx));
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    form.update_in(cx, |view, _, cx| {
        assert!(view.changed);
        assert!(!view.sandbox_help);
        assert_eq!(view.copied_sandbox, None);
        assert!(!view.sandbox_refused(cx));
    });
}
