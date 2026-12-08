use super::*;
use agent_interface_roster::profiles::setup::Action;
use serde_json::{Value, json};
use std::path::Path;
/// A profile the Rust service serves: the only kind setup schema 3 takes.
fn profile() -> Profile {
    let entry = json!({
        "state": "serving", "protocol_version": 2, "backbone_version": "0.2.0",
        "profile_id": "0a1b2c3d4e5f", "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"}, "home": true,
        "socket": "/run/profile/api.sock", "tmux_socket": "/run/profile/tmux.sock",
        "credential_reference": {"type": "socket"}
    });
    Profile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap()
}
/// What `backbone runtimes --json` lists for it.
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
    assert_eq!(first["schema_version"], 3);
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

    // Stale or cross-machine reads are ignored; formatting helpers normalize notes.
    assert!(accepts_read(3, 3, Some("m-remote"), "m-remote"));
    assert!(!accepts_read(4, 3, Some("m-remote"), "m-remote"));
    assert!(!accepts_read(3, 3, None, "m-remote"));
    assert_eq!(
        older_note("Older Backbone.  "),
        "Older Backbone. It starts in the profile's default tool."
    );
    let offline_msg = unavailable("Desk", MachineState::Offline, None, 100.0);
    assert!(offline_msg.contains("not heard from yet"), "{offline_msg}");
    let unknown_msg = unavailable("Box", MachineState::Unknown, None, 100.0);
    assert!(unknown_msg.contains("state isn't known"), "{unknown_msg}");
}

#[test]
fn tool_eligibility_guide_cards_naming_and_antigravity_greeting_follow_rules() {
    let wire = json!({
        "schema_version": 1,
        "items": [
            {"id": "shell", "display_name": "Shell", "available": true, "setup_supported": true, "models": [], "efforts": [], "authentication": "authenticated"},
            {"id": "opencode", "display_name": "OpenCode", "available": true, "setup_supported": true, "models": [], "efforts": [], "authentication": "not_authenticated"},
            {"id": "codex", "display_name": "Codex", "available": true, "setup_supported": true, "models": ["o3"], "efforts": [], "authentication": "not_authenticated"},
            {"id": "claude", "display_name": "Claude Code", "available": true, "setup_supported": true, "models": ["opus"], "efforts": [], "authentication": "authenticated"},
            {"id": "antigravity", "display_name": "Antigravity", "available": true, "setup_supported": false, "models": [], "efforts": [], "authentication": "unknown"},
            {"id": "claude_missing", "display_name": "Missing", "available": false, "setup_supported": true, "models": [], "efforts": [], "authentication": "unknown"}
        ]
    });
    let cat = catalog(&wire);
    let by_id = |id: &str| cat.items().iter().find(|r| r.id == id).unwrap();

    // Setup (guide) accepts available SETUP_RUNTIMES; Add agent excludes shell and requires setup_supported.
    assert!(!eligible(by_id("shell"), false) && !eligible(by_id("shell"), true));
    assert!(eligible(by_id("opencode"), false) && !eligible(by_id("opencode"), true));
    assert!(eligible(by_id("antigravity"), true) && !eligible(by_id("antigravity"), false));
    assert!(!eligible(by_id("claude_missing"), false));

    // first_choice prefers an authenticated eligible tool, falling back to first eligible.
    assert_eq!(first_choice(&cat, true).as_deref(), Some("claude"));
    assert_eq!(first_choice(&cat, false).as_deref(), Some("claude"));

    let mut runtime = Some("claude".into());
    let mut model = Some("opus".into());
    assert!(!choose_tool(&mut runtime, &mut model, "claude"));
    assert_eq!(model.as_deref(), Some("opus"));
    assert!(choose_tool(&mut runtime, &mut model, "codex"));
    assert_eq!(runtime.as_deref(), Some("codex"));
    assert_eq!(model, None);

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

    // Naming, refilling, Tab cycling, may_start, and read_again helpers.
    assert_eq!(agent_name("  My   Agent  "), "My-Agent");
    assert_eq!(
        folder_name(Path::new("/tmp/My Project")).as_deref(),
        Some("my-project")
    );
    assert_eq!(place_name("org/my-repo").as_deref(), Some("my-repo"));
    assert_eq!(named_from("org/my-repo"), "From the repository");
    assert_eq!(named_from("/srv/work"), FROM_FOLDER);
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
    assert!(!read_again(None, None));
    assert!(read_again(None, Some(1)));
    assert!(!read_again(Some(1), Some(1)));
    assert!(read_again(Some(1), Some(2)));
}
