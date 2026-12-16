use super::fallback::FallbackDisplay;
use super::*;
use agent_interface_roster::profiles::setup::{
    Action,
    start::{OwnedAgent, OwnedPhase},
};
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
fn core_repair_commands_quote_paths_and_prefer_home() {
    let home = Path::new("/home/me");
    assert_eq!(
        core_command_for(Path::new("/home/me/.local/bin/agent-interface"), Some(home)),
        Some("\"$HOME/.local/bin/agent-interface\"".into())
    );
    assert_eq!(
        core_command_for(Path::new("/opt/Core's bin/agent-interface"), Some(home)),
        Some("'/opt/Core'\\''s bin/agent-interface'".into())
    );
    assert_eq!(
        core_command_for(Path::new("/home/me/tools/a\"b$c`d\\e"), Some(home)),
        Some("\"$HOME/tools/a\\\"b\\$c\\`d\\\\e\"".into())
    );
    assert_eq!(
        core_command_for(Path::new("/opt/agent-interface"), None),
        Some("'/opt/agent-interface'".into())
    );
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let non_utf8 = PathBuf::from(std::ffi::OsString::from_vec(vec![
            b'/', b't', b'm', b'p', b'/', 0xff,
        ]));
        assert_eq!(core_command_for(&non_utf8, None), None);
        let under_home = Path::new("/home/me").join(std::ffi::OsString::from_vec(vec![0xff, b'x']));
        assert_eq!(core_command_for(&under_home, Some(home)), None);
    }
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
    let setup_log = dir.join("setup_requests.log");
    std::fs::write(&setup_log, "").unwrap();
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
    printf '%s\n' "$req" >> "$SETUP_LOG"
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
            ("SETUP_LOG".into(), setup_log.into_os_string()),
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

const GUIDE_REGISTRATION: &str = "0123456789abcdef0123456789abcdef";
const SANDBOX_REFUSAL: &str =
    "the agent's machine cannot sandbox codex: /proc/self/setgroups: EACCES";

struct OpenWatch {
    seen: std::rc::Rc<std::cell::RefCell<Option<(String, String)>>>,
    _subscription: Subscription,
}

fn watch_opened(cx: &mut gpui::VisualTestContext, form: &Entity<Form>) -> OpenWatch {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
    let recorded = seen.clone();
    let subscription = cx.update(|_, cx| {
        cx.subscribe(form, move |_, event: &Event, _| {
            if let Event::Opened(Open::Agent { profile_id, name }) = event {
                *recorded.borrow_mut() = Some((profile_id.clone(), name.clone()));
            }
        })
    });
    OpenWatch {
        seen,
        _subscription: subscription,
    }
}

fn open_sandbox_form<'a>(
    cx: &'a mut gpui::TestAppContext,
    root: &std::path::Path,
    project_name: &str,
    fixture: (Profile, Connection, Client),
) -> (Entity<Form>, &'a mut gpui::VisualTestContext) {
    let project = root.join(project_name);
    std::fs::create_dir_all(&project).unwrap();
    let (guide_profile, connection, client) = fixture;
    let (form, cx) = cx.add_window_view(|window, cx| {
        let mut form = Form::new(
            client,
            root.to_path_buf(),
            guide_profile,
            "Skip",
            window,
            cx,
        );
        form.project = Some(project);
        form.as_guide(false, Some(connection), window, cx);
        form
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    (form, cx)
}

fn submit_form(cx: &mut gpui::VisualTestContext, form: &Entity<Form>) {
    form.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
}

fn submit_unsandboxed(cx: &mut gpui::VisualTestContext, form: &Entity<Form>) {
    form.update_in(cx, |view, _, cx| {
        view.unsandboxed = true;
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
}

fn confirm_fallback(cx: &mut gpui::VisualTestContext, form: &Entity<Form>) {
    form.update_in(cx, |view, _, cx| {
        assert!(view.fallback_needs_confirm(cx));
        view.confirm_saved_fallback(cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
}

fn expect_sandbox_refused(cx: &mut gpui::VisualTestContext, form: &Entity<Form>) {
    form.update(cx, |view, cx| {
        assert!(view.sandbox_refused(cx));
        assert!(!view.finished);
    });
}

fn assert_fallback_reset(cx: &mut gpui::VisualTestContext, form: &Entity<Form>) {
    form.update(cx, |view, _| {
        let reset = (
            view.fallback_record.is_none(),
            view.fallback_error.is_none(),
        );
        assert_eq!(reset, (true, true));
    });
}

type FakeCore = crate::desktop::tests::FakeCore;
type FakeReply = crate::desktop::tests::FakeReply;

fn assert_requests(server: &FakeCore, cursor: usize, expected: &[(&str, &str)]) {
    let actual: Vec<(String, String)> = server.requests()[cursor..]
        .iter()
        .map(|request| (request.method.clone(), request.path.clone()))
        .collect();
    let expected: Vec<(String, String)> = expected
        .iter()
        .map(|(method, path)| ((*method).to_owned(), (*path).to_owned()))
        .collect();
    assert_eq!(actual, expected);
}

fn assert_no_new_requests(server: &FakeCore, cursor: usize) {
    assert!(
        server.requests()[cursor..].is_empty(),
        "fallback must not touch Core"
    );
}

fn sandbox_start_refused(server: &FakeCore) {
    server.route(
        "POST",
        "/api/agents/start",
        FakeReply::refused(422, "start_refused", SANDBOX_REFUSAL),
    );
}

fn empty_agents_route(server: &FakeCore) {
    server.enqueue("GET", "/api/agents", FakeReply::ok(json!({"items": []})));
}

fn registered_agents_route(server: &FakeCore, registration: &str) {
    server.route(
        "GET",
        "/api/agents",
        FakeReply::ok(json!({
            "items": [{
                "name": "orchestrator",
                "state": "idle",
                "registration_id": registration
            }]
        })),
    );
}

fn unsandboxed_preflight_route(server: &FakeCore) {
    server.route(
        "GET",
        "/api/agents/orchestrator/mode/preflight?mode=unsandboxed",
        FakeReply::ok(json!({
            "compatible": true,
            "reasons": [],
            "native_session_resets": false,
            "session_reset_notice": null,
            "running": false,
            "unsandboxed_skip_prompts_cleared": false,
            "warning": null
        })),
    );
}

fn unsandboxed_mode_route(server: &FakeCore) {
    server.route(
        "PUT",
        "/api/agents/orchestrator/mode",
        FakeReply::ok(json!({
            "access": guide_access_record("orchestrator", "unsandboxed"),
            "native_session_resets": false,
            "session_reset_notice": null
        })),
    );
}

fn orchestrated_start_route(server: &FakeCore) {
    server.route(
        "POST",
        "/api/agents/orchestrator/start",
        FakeReply::ok(json!({
            "ok": true,
            "session": "orchestrator",
            "name": "orchestrator",
            "already_existed": false,
            "ready": "ready",
            "reason": null,
            "evidence": []
        })),
    );
}

fn sandboxed_start_route(server: &FakeCore) {
    server.route(
        "POST",
        "/api/agents/start",
        FakeReply::ok(json!({
            "ok": true,
            "session": "orchestrator",
            "name": "orchestrator",
            "already_existed": false,
            "ready": "ready",
            "reason": null,
            "evidence": []
        })),
    );
}

fn standard_fallback_routes(server: &FakeCore, registration: &str) {
    sandbox_start_refused(server);
    empty_agents_route(server);
    registered_agents_route(server, registration);
    unsandboxed_preflight_route(server);
    unsandboxed_mode_route(server);
    orchestrated_start_route(server);
}

fn successful_place_route(server: &FakeCore) {
    server.route(
        "PUT",
        "/api/agents/orchestrator/place",
        FakeReply::ok(json!({
            "name": "orchestrator",
            "role": "orchestrator",
            "superior": null
        })),
    );
}

fn owned_orchestrator() -> OwnedAgent {
    OwnedAgent {
        name: "orchestrator".into(),
        registration_id: GUIDE_REGISTRATION.into(),
        phase: OwnedPhase::Unsandboxed,
    }
}

fn request_id_from_setup(line: &str) -> String {
    let marker = "\"request_id\":\"";
    let start = line.find(marker).expect("request id") + marker.len();
    let rest = &line[start..];
    rest[..rest.find('"').expect("request id end")].to_owned()
}

fn saved_record(view: &Form, cx: &Context<Form>, owned: Option<OwnedAgent>) -> FallbackRecord {
    let (start, create) = view.served_start(cx).expect("served start");
    let sent = owned.is_some();
    FallbackRecord {
        start,
        create,
        orchestrator: view.orchestrator,
        request_id: REQUEST.into(),
        owned,
        sent,
        attempted: false,
        confirmed: true,
        handoff: false,
        display: FallbackDisplay::capture(view, cx),
    }
}

#[gpui::test]
fn guide_sandbox_refusal_requires_unsandboxed_consent_before_starting(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (_server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-sandbox-consent", &root);
    let fixture = (guide_profile, connection, client);
    let (form, cx) = open_sandbox_form(cx, &root, "sandbox-consent", fixture);
    submit_form(cx, &form);

    form.update(cx, |view, cx| {
        let consent = (
            view.sandbox_refused(cx),
            view.unsandboxed,
            view.can_start(cx),
        );
        assert_eq!(consent, (true, false, false));
    });
    form.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
        assert!(!view.finished);
    });

    form.update_in(cx, |view, _, cx| {
        view.unsandboxed = true;
        view.fallback_record = Some(saved_record(view, cx, Some(owned_orchestrator())));
        view.fallback_error = Some("old error".into());
        cx.notify();
    });
    cx.refresh().unwrap();
    form.update_in(cx, |view, _, cx| assert!(view.can_start(cx)));

    // Editing a choice makes the refused request stale: the fallback no longer
    // applies, consent, ownership, request ID and fallback error reset, and
    // Start sends a fresh setup request instead.
    form.update_in(cx, |view, _, cx| {
        view.name
            .update(cx, |field, cx| field.set_value("worker", cx));
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    form.update_in(cx, |view, _, cx| {
        let state = (
            view.changed,
            view.unsandboxed,
            view.fallback_error.is_none(),
            view.fallback_record.is_some(),
            view.fallback_stale(cx),
            view.sandbox_failure(cx),
            view.sandbox_refused(cx),
            view.can_start(cx),
        );
        assert_eq!(state, (true, false, true, true, true, true, false, false));
        view.abandon_saved_fallback(cx);
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    form.update_in(cx, |view, _, cx| {
        // The fresh setup request sent the changed choices and was refused
        // again: the warning applies to the new choices, with changed reset.
        let state = (
            view.changed,
            view.sandbox_failure(cx),
            view.sandbox_refused(cx),
        );
        assert_eq!(state, (false, true, true));
    });
    assert_worker_retry_log(&root);
}

#[gpui::test]
fn guide_retry_sandboxed_immediately_sends_a_fresh_setup_request(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (_server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-sandbox-retry", &root);
    let fixture = (guide_profile, connection, client);
    let (form, cx) = open_sandbox_form(cx, &root, "sandbox-retry", fixture);
    submit_form(cx, &form);

    form.update_in(cx, |view, _, cx| {
        assert!(view.sandbox_refused(cx));
        view.unsandboxed = true;
        view.fallback_error = Some("old error".into());
        view.sandbox_help = true;
        view.copied_sandbox = Some("sandbox-copy-doctor");
        view.retry_sandboxed(cx);
        assert_retry_cleared(view, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    form.update(cx, |view, cx| {
        // The fresh setup request ran and the fixture refused it again.
        let state = (view.sandbox_refused(cx), view.finished);
        assert_eq!(state, (true, false));
    });
}

fn assert_retry_cleared(view: &mut Form, cx: &mut Context<Form>) {
    let cleared = (
        view.unsandboxed,
        view.fallback_error.is_none(),
        view.sandbox_help,
        view.copied_sandbox.is_none(),
        view.changed,
        view.start.is_some(),
        view.sandbox_refused(cx),
    );
    assert_eq!(cleared, (false, true, false, true, false, true, false));
}

fn assert_start_fallback_requests(server: &FakeCore, cursor: usize) {
    assert_requests(
        server,
        cursor,
        &[
            ("GET", "/api/agents"),
            ("POST", "/api/agents/start"),
            ("GET", "/api/agents"),
            ("GET", "/api/agents"),
            (
                "GET",
                "/api/agents/orchestrator/mode/preflight?mode=unsandboxed",
            ),
            ("GET", "/api/agents"),
            ("PUT", "/api/agents/orchestrator/mode"),
            ("PUT", "/api/agents/orchestrator/place"),
            ("POST", "/api/agents/orchestrator/start"),
        ],
    );
    let requests = server.requests();
    let after = &requests[cursor..];
    let request_id = after[1]
        .header("X-Agent-Interface-Request-ID")
        .expect("fallback start carries a request id");
    assert_eq!(
        (
            request_id.len(),
            request_id
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        ),
        (32, true)
    );
    assert_eq!(
        (
            after[1].json()["name"].as_str(),
            after[1].json()["runtime"].as_str(),
            after[1].json()["wait"].as_bool(),
        ),
        (Some("orchestrator"), Some("claude"), Some(true))
    );
    assert_eq!(
        (after[6].json(), after[7].json(), after[8].json()),
        (
            json!({"mode": "unsandboxed"}),
            json!({"role": "orchestrator", "superior": null}),
            json!({"resume": false, "wait": true}),
        )
    );
}

fn assert_worker_retry_log(root: &std::path::Path) {
    let log = std::fs::read_to_string(root.join("setup_requests.log")).unwrap();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[1].contains("\"worker\""));
    assert_ne!(
        request_id_from_setup(lines[0]),
        request_id_from_setup(lines[1])
    );
}

#[gpui::test]
fn guide_sandbox_fallback_starts_unsandboxed_and_opens_agent(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-sandbox-start", &root);
    let profile_id = guide_profile.item().profile_id.clone();
    standard_fallback_routes(&server, GUIDE_REGISTRATION);
    successful_place_route(&server);
    let fixture = (guide_profile, connection, client);
    let (form, cx) = open_sandbox_form(cx, &root, "sandbox-start", fixture);
    let watch = watch_opened(cx, &form);
    submit_form(cx, &form);
    expect_sandbox_refused(cx, &form);

    let cursor = server.request_cursor();
    submit_unsandboxed(cx, &form);
    assert_eq!(*watch.seen.borrow(), None);
    confirm_fallback(cx, &form);

    assert_eq!(
        *watch.seen.borrow(),
        Some((profile_id, "orchestrator".into()))
    );
    assert_start_fallback_requests(&server, cursor);
    assert_fallback_reset(cx, &form);
}

#[gpui::test]
fn guide_sandbox_fallback_failure_shows_error_without_opening_agent(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-sandbox-fail", &root);
    sandbox_start_refused(&server);
    server.route("GET", "/api/agents", FakeReply::ok(json!({"items": []})));
    let fixture = (guide_profile, connection, client);
    let (form, cx) = open_sandbox_form(cx, &root, "sandbox-fail", fixture);
    let watch = watch_opened(cx, &form);
    submit_form(cx, &form);

    let cursor = server.request_cursor();
    submit_unsandboxed(cx, &form);

    form.update(cx, |view, cx| {
        let record = view.fallback_record.as_ref();
        let state = (
            view.finished,
            view.fallback_running,
            view.sandbox_refused(cx),
            record.is_some_and(|record| record.owned.is_none()),
            record.is_some(),
        );
        assert_eq!(state, (false, false, true, true, true));
        assert!(
            view.fallback_error
                .as_deref()
                .is_some_and(|error| error.contains("cannot sandbox codex")),
            "{:?}",
            view.fallback_error
        );
    });
    assert_eq!(*watch.seen.borrow(), None);
    assert_requests(
        &server,
        cursor,
        &[
            ("GET", "/api/agents"),
            ("POST", "/api/agents/start"),
            ("GET", "/api/agents"),
        ],
    );
    assert_eq!(server.requests()[cursor + 1].json()["wait"], true);
}

fn fail_after_place(cx: &mut gpui::VisualTestContext, form: &Entity<Form>, server: &FakeCore) {
    let cursor = server.request_cursor();
    submit_unsandboxed(cx, form);
    confirm_fallback(cx, form);
    form.update(cx, |view, cx| {
        let state = (
            view.finished,
            view.fallback_running,
            view.sandbox_refused(cx),
            view.can_start(cx),
        );
        assert_eq!(state, (false, false, true, true));
        assert_eq!(
            view.fallback_record
                .as_ref()
                .and_then(|record| record.owned.clone()),
            Some(OwnedAgent {
                name: "orchestrator".into(),
                registration_id: GUIDE_REGISTRATION.into(),
                phase: OwnedPhase::Unsandboxed,
            })
        );
        assert!(
            view.fallback_error
                .as_deref()
                .is_some_and(|error| error.contains("temporarily failed")),
            "{:?}",
            view.fallback_error
        );
    });
    assert_requests(
        server,
        cursor,
        &[
            ("GET", "/api/agents"),
            ("POST", "/api/agents/start"),
            ("GET", "/api/agents"),
            ("GET", "/api/agents"),
            (
                "GET",
                "/api/agents/orchestrator/mode/preflight?mode=unsandboxed",
            ),
            ("GET", "/api/agents"),
            ("PUT", "/api/agents/orchestrator/mode"),
            ("PUT", "/api/agents/orchestrator/place"),
        ],
    );
    let requests = server.requests();
    let request_id = requests[cursor + 1]
        .header("X-Agent-Interface-Request-ID")
        .expect("fallback start carries a request id")
        .to_owned();
    form.update(cx, |view, _| {
        assert_eq!(
            view.fallback_record
                .as_ref()
                .map(|record| record.request_id.as_str()),
            Some(request_id.as_str())
        );
    });
}

#[gpui::test]
fn guide_sandbox_fallback_retry_after_partial_failure_reuses_registration(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-sandbox-place-retry", &root);
    let profile_id = guide_profile.item().profile_id.clone();
    standard_fallback_routes(&server, GUIDE_REGISTRATION);
    server.enqueue(
        "PUT",
        "/api/agents/orchestrator/place",
        FakeReply::refused(500, "internal", "temporarily failed"),
    );
    successful_place_route(&server);
    let fixture = (guide_profile, connection, client);
    let (form, cx) = open_sandbox_form(cx, &root, "sandbox-place-retry", fixture);
    let watch = watch_opened(cx, &form);
    submit_form(cx, &form);
    expect_sandbox_refused(cx, &form);

    fail_after_place(cx, &form, &server);
    assert_eq!(*watch.seen.borrow(), None);

    // Retrying resumes the owned registration, skipping the initial setup start.
    let cursor = server.request_cursor();
    submit_form(cx, &form);

    assert_eq!(
        *watch.seen.borrow(),
        Some((profile_id, "orchestrator".into()))
    );
    assert_requests(
        &server,
        cursor,
        &[
            ("GET", "/api/agents"),
            (
                "GET",
                "/api/agents/orchestrator/mode/preflight?mode=unsandboxed",
            ),
            ("GET", "/api/agents"),
            ("PUT", "/api/agents/orchestrator/mode"),
            ("PUT", "/api/agents/orchestrator/place"),
            ("POST", "/api/agents/orchestrator/start"),
        ],
    );
    assert!(
        server.requests()[cursor..]
            .iter()
            .all(|request| !(request.method == "POST" && request.path == "/api/agents/start"))
    );
    assert_fallback_reset(cx, &form);
}

#[gpui::test]
fn guide_form_tab_cycle_reaches_onboarding_close_and_returns(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (_server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-close-tab", &root);
    let fixture = (guide_profile, connection, client);
    let (form, cx) = open_sandbox_form(cx, &root, "close-tab", fixture);

    form.update_in(cx, |view, window, cx| {
        let close = cx.focus_handle().tab_stop(true);
        view.set_close_focus(close.clone(), cx);
        let name = view.name_focus(cx);
        window.focus(&name, cx);
        let forward = (
            view.cycle_focus(false, window, cx),
            close.is_focused(window),
        );
        assert_eq!(forward, (true, true));
        let wrap = (view.cycle_focus(false, window, cx), name.is_focused(window));
        assert_eq!(wrap, (true, true));
        let back = (view.cycle_focus(true, window, cx), close.is_focused(window));
        assert_eq!(back, (true, true));
        let edge = (view.focus_edge(false, window, cx), name.is_focused(window));
        assert_eq!(edge, (true, true));
    });
}

#[gpui::test]
fn guide_sandbox_fallback_keeps_recovery_across_edits_and_resumes_saved_setup(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-recovery-edit", &root);
    standard_fallback_routes(&server, GUIDE_REGISTRATION);
    server.enqueue(
        "PUT",
        "/api/agents/orchestrator/place",
        FakeReply::refused(500, "internal", "temporarily failed"),
    );
    successful_place_route(&server);
    let fixture = (guide_profile, connection, client);
    let (form, cx) = open_sandbox_form(cx, &root, "recovery-edit", fixture);
    let profile_id = form.update(cx, |view, _| view.profile_id().to_owned());
    submit_form(cx, &form);
    expect_sandbox_refused(cx, &form);
    fail_after_place(cx, &form, &server);
    assert!(load_fallback_record(&root, &profile_id).is_some_and(|record| record.owned.is_some()));

    form.update(cx, |view, cx| {
        view.orchestrator = false;
        view.changed_choices();
        cx.notify();
    });
    form.update(cx, |view, cx| {
        let stale = (view.fallback_record.is_some(), view.fallback_stale(cx));
        assert_eq!(stale, (true, true));
        view.resume_saved_fallback(cx);
        let resumed = (
            view.fallback_stale(cx),
            view.orchestrator,
            view.changed,
            view.unsandboxed,
        );
        assert_eq!(resumed, (false, true, false, false));
    });
    form.update(cx, |view, cx| {
        view.orchestrator = false;
        view.changed_choices();
        assert!(view.fallback_stale(cx));
        view.abandon_saved_fallback(cx);
        let abandoned = (
            view.fallback_record.is_none(),
            view.fallback_stale(cx),
            view.fallback_error
                .as_deref()
                .is_some_and(|error| error.contains("abandoned")),
        );
        assert_eq!(abandoned, (true, false, true));
    });
    assert!(load_fallback_record(&root, &profile_id).is_none());
}

#[gpui::test]
fn reopened_form_resumes_saved_fallback_instead_of_sending_new_setup(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-reopen-first", &root);
    standard_fallback_routes(&server, GUIDE_REGISTRATION);
    server.enqueue(
        "PUT",
        "/api/agents/orchestrator/place",
        FakeReply::refused(500, "internal", "temporarily failed"),
    );
    successful_place_route(&server);
    let fixture = (guide_profile, connection, client);
    let (form, cx) = open_sandbox_form(cx, &root, "reopen-first", fixture);
    submit_form(cx, &form);
    expect_sandbox_refused(cx, &form);
    fail_after_place(cx, &form, &server);
    drop(form);

    let (server2, profile2, connection2, client2) =
        sandbox_guide_fixture("choices-reopen-second", &root);
    let profile_id = profile2.item().profile_id.clone();
    registered_agents_route(&server2, GUIDE_REGISTRATION);
    unsandboxed_preflight_route(&server2);
    unsandboxed_mode_route(&server2);
    successful_place_route(&server2);
    orchestrated_start_route(&server2);
    let fixture2 = (profile2, connection2, client2);
    let (form2, cx) = open_sandbox_form(cx, &root, "reopen-first", fixture2);
    let watch = watch_opened(cx, &form2);
    let cursor = server2.request_cursor();
    form2.update_in(cx, |view, _, cx| {
        assert!(view.fallback_open());
        assert!(view.sandbox_refused(cx));
        assert!(!view.can_start(cx));
        view.unsandboxed = true;
        let ticket = view.ticket.0.clone();
        view.submit(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    assert_eq!(
        *watch.seen.borrow(),
        Some((profile_id, "orchestrator".into()))
    );
    assert!(
        server2.requests()[cursor..]
            .iter()
            .all(|request| !(request.method == "POST" && request.path == "/api/agents/start"))
    );
}

#[gpui::test]
fn guide_sandbox_fallback_resumes_sandboxed_placement_without_mode(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-placement", &root);
    let profile_id = guide_profile.item().profile_id.clone();
    empty_agents_route(&server);
    registered_agents_route(&server, GUIDE_REGISTRATION);
    sandboxed_start_route(&server);
    server.enqueue(
        "PUT",
        "/api/agents/orchestrator/place",
        FakeReply::refused(500, "internal", "temporarily failed"),
    );
    successful_place_route(&server);
    orchestrated_start_route(&server);
    let fixture = (guide_profile, connection, client);
    let (form, cx) = open_sandbox_form(cx, &root, "placement", fixture);
    let watch = watch_opened(cx, &form);
    submit_form(cx, &form);
    expect_sandbox_refused(cx, &form);

    let cursor = server.request_cursor();
    submit_unsandboxed(cx, &form);
    assert_eq!(*watch.seen.borrow(), None);
    confirm_fallback(cx, &form);
    form.update(cx, |view, cx| {
        assert!(view.fallback_error.is_some());
        assert!(view.can_start(cx));
        assert!(matches!(
            view.fallback_record
                .as_ref()
                .and_then(|record| record.owned.as_ref())
                .map(|owned| &owned.phase),
            Some(OwnedPhase::SandboxedPlacement)
        ));
    });
    assert_requests(
        &server,
        cursor,
        &[
            ("GET", "/api/agents"),
            ("POST", "/api/agents/start"),
            ("GET", "/api/agents"),
            ("GET", "/api/agents"),
            ("PUT", "/api/agents/orchestrator/place"),
        ],
    );

    let cursor = server.request_cursor();
    submit_form(cx, &form);
    assert_eq!(
        *watch.seen.borrow(),
        Some((profile_id, "orchestrator".into()))
    );
    assert_requests(
        &server,
        cursor,
        &[
            ("GET", "/api/agents"),
            ("PUT", "/api/agents/orchestrator/place"),
            ("POST", "/api/agents/orchestrator/start"),
        ],
    );
    assert!(
        server.requests()[cursor..]
            .iter()
            .all(|request| !request.path.ends_with("/mode"))
    );
    assert_fallback_reset(cx, &form);
}

#[gpui::test]
fn guide_sandbox_fallback_replays_unresolved_first_start_with_same_request(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-replay", &root);
    empty_agents_route(&server);
    server.enqueue(
        "POST",
        "/api/agents/start",
        FakeReply::refused(504, "outcome_unknown", "timed out"),
    );
    registered_agents_route(&server, GUIDE_REGISTRATION);
    server.enqueue(
        "POST",
        "/api/agents/start",
        FakeReply::refused(422, "start_refused", SANDBOX_REFUSAL),
    );
    unsandboxed_preflight_route(&server);
    unsandboxed_mode_route(&server);
    successful_place_route(&server);
    orchestrated_start_route(&server);
    let fixture = (guide_profile, connection, client);
    let (form, cx) = open_sandbox_form(cx, &root, "replay", fixture);
    let watch = watch_opened(cx, &form);
    submit_form(cx, &form);
    expect_sandbox_refused(cx, &form);

    let cursor = server.request_cursor();
    submit_unsandboxed(cx, &form);
    form.update(cx, |view, _| {
        assert!(view.fallback_error.is_some());
        assert!(view.fallback_record.is_some());
    });
    let requests = server.requests();
    let first_id = requests[cursor + 1]
        .header("X-Agent-Interface-Request-ID")
        .expect("first request id")
        .to_owned();

    let cursor = server.request_cursor();
    submit_form(cx, &form);
    form.update(cx, |view, cx| assert!(view.fallback_needs_confirm(cx)));
    let retry = &server.requests()[cursor..];
    assert_eq!(
        (retry[0].method.as_str(), retry[0].path.as_str()),
        ("POST", "/api/agents/start")
    );
    assert_eq!(
        retry[0].header("X-Agent-Interface-Request-ID"),
        Some(first_id.as_str())
    );
    assert_eq!(*watch.seen.borrow(), None);
    confirm_fallback(cx, &form);
    assert!(watch.seen.borrow().is_some());
}

fn pending_controller(root: &std::path::Path, client: &Client) -> Controller {
    Controller::new(
        journal::Journal::open(&root.join("profile-setup")).unwrap(),
        client,
    )
}

fn pending_prepared(root: &std::path::Path, profile: &Profile) -> Prepared {
    Prepared::first_agent(
        REQUEST,
        profile,
        Agent {
            name: "earlier".into(),
            directory: root.join("earlier"),
            create_directory: false,
            runtime: "claude".into(),
            model: None,
            brief: Brief::Template {
                template: "orchestrator-v1".into(),
            },
            orchestrator: false,
        },
        false,
    )
    .unwrap()
}

#[gpui::test]
fn guide_sandbox_fallback_refuses_while_another_setup_is_open(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-sandbox-pending", &root);
    let controller = pending_controller(&root, &client);
    let prepared = pending_prepared(&root, &guide_profile);
    let fixture = (guide_profile, connection, client);
    let (form, cx) = open_sandbox_form(cx, &root, "sandbox-pending", fixture);
    submit_form(cx, &form);
    expect_sandbox_refused(cx, &form);

    let _snapshot = controller.enqueue(prepared).unwrap();
    let cursor = server.request_cursor();
    form.update_in(cx, |view, _, cx| {
        view.unsandboxed = true;
        view.start_unsandboxed(cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    form.update(cx, |view, _| {
        assert!(!view.finished);
        assert!(!view.fallback_running);
        assert!(
            view.fallback_error
                .as_deref()
                .is_some_and(|error| error.contains("earlier first-agent setup is still open")),
            "{:?}",
            view.fallback_error
        );
    });
    assert_no_new_requests(&server, cursor);

    // Reloading sees the pending setup and disables Start for the fallback too.
    form.update_in(cx, |view, _, cx| view.load(true, cx));
    cx.refresh().unwrap();
    cx.run_until_parked();
    form.update(cx, |view, cx| {
        assert!(matches!(view.state, State::Ready { pending: 1, .. }));
        assert!(view.sandbox_refused(cx));
        assert!(!view.can_start(cx));
    });
}

#[gpui::test]
fn guide_sandbox_fallback_refuses_when_journal_is_unreadable(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-sandbox-unreadable", &root);
    let fixture = (guide_profile, connection, client);
    let (form, cx) = open_sandbox_form(cx, &root, "sandbox-unreadable", fixture);
    submit_form(cx, &form);
    expect_sandbox_refused(cx, &form);

    journal::Journal::open(&root.join("profile-setup"))
        .unwrap()
        .save("00000000000000000000000000000000", None, b"malformed")
        .unwrap();
    let cursor = server.request_cursor();
    form.update_in(cx, |view, _, cx| {
        view.unsandboxed = true;
        view.start_unsandboxed(cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    form.update(cx, |view, _| {
        assert!(!view.finished);
        assert!(!view.fallback_running);
        assert!(
            view.fallback_error
                .as_deref()
                .is_some_and(|error| error.contains("could not be read")),
            "{:?}",
            view.fallback_error
        );
    });
    assert_no_new_requests(&server, cursor);
}

#[gpui::test]
fn guide_sandbox_help_toggles_copies_commands_and_resets_on_choice_change(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (_server, guide_profile, connection, client) =
        sandbox_guide_fixture("choices-sandbox-help", &root);
    let expected_core_command = core_command(client.executable());
    let fixture = (guide_profile, connection, client);
    let (form, cx) = open_sandbox_form(cx, &root, "sandbox-help", fixture);
    submit_form(cx, &form);

    let copied = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let recorded = copied.clone();
    form.update_in(cx, |view, _, cx| {
        let before = (view.sandbox_refused(cx), view.sandbox_help);
        assert_eq!(before, (true, false));
        view.toggle_sandbox_help(cx);
        let opened = (view.sandbox_help, view.core_command.clone());
        assert_eq!(opened, (true, expected_core_command.clone()));
        let doctor = view.sandbox_doctor().expect("doctor command");
        let restart = view.sandbox_restart().expect("restart command");
        let core = expected_core_command.expect("captured command");
        assert_eq!(
            (doctor.clone(), restart),
            (format!("{core} doctor"), format!("{core} service restart"))
        );
        *recorded.borrow_mut() = doctor.clone();
        view.copy_sandbox_command("sandbox-copy-doctor", &doctor, cx);
        assert_eq!(view.copied_sandbox, Some("sandbox-copy-doctor"));
    });
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(copied.borrow().clone())
    );

    form.update_in(cx, |view, _, cx| {
        view.toggle_sandbox_help(cx);
        assert_eq!((view.sandbox_help, view.copied_sandbox), (false, None));
    });
    form.update_in(cx, |view, _, cx| {
        view.toggle_sandbox_help(cx);
        view.copy_sandbox_command(
            "sandbox-copy-check",
            "sysctl kernel.apparmor_restrict_unprivileged_userns",
            cx,
        );
        assert_eq!(
            (view.sandbox_help, view.copied_sandbox),
            (true, Some("sandbox-copy-check"))
        );
        view.name
            .update(cx, |field, cx| field.set_value("worker", cx));
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    form.update(cx, |view, cx| {
        let reset = (
            view.changed,
            view.sandbox_help,
            view.copied_sandbox,
            view.sandbox_refused(cx),
        );
        assert_eq!(reset, (true, false, None, false));
    });
}
