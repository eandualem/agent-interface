use super::*;
use crate::roster::content::tests::{Reply, provider};
use agent_interface_core::AgentSection;
use serde_json::{Value, json};

const REG: &str = "1234567890abcdef1234567890abcdef";
fn inspect(label: &str) -> Value {
    json!({"name":"worker","registration_id":REG,"runtime":"codex","model_source":"runtime_default","known":true,"repo":format!("sentinel-{label}")})
}
fn reader(connection: Connection) -> Reader {
    Reader {
        connection,
        name: "worker".into(),
        registration: REG.into(),
        target: None,
    }
}

#[test]
fn native_cards_retain_registration_and_delayed_profile_origin() {
    let inspect_path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let (arrived, waiting) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    let (_a, a, server_a) = provider(
        "a",
        vec![
            Reply {
                delay: Some((arrived, held)),
                ..Reply::ok(&inspect_path, inspect("a"))
            },
            Reply::ok(&inspect_path, inspect("a")),
            Reply {
                status: 409,
                ..Reply::ok(
                    &inspect_path,
                    json!({"detail":{"code":"registration_changed"}}),
                )
            },
        ],
    );
    let (_b, b, server_b) = provider("b", vec![Reply::ok(&inspect_path, inspect("b"))]);
    let worker = std::thread::spawn(move || {
        let mut reader = reader(a);
        let snapshot = reader.read(AgentSection::Overview, &|| true).unwrap();
        (reader, snapshot)
    });
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    let snapshot_b = reader(b).read(AgentSection::Overview, &|| true).unwrap();
    release.send(()).unwrap();
    let (mut reader_a, snapshot_a) = worker.join().unwrap();
    assert_eq!(snapshot_a.repo, "sentinel-a");
    assert_eq!(snapshot_a.model_source.as_deref(), Some("runtime_default"));
    assert_eq!(snapshot_b.repo, "sentinel-b");
    assert_eq!(
        reader_a
            .read(AgentSection::Overview, &|| true)
            .unwrap()
            .repo,
        "sentinel-a"
    );
    assert!(matches!(
        reader_a.read(AgentSection::Overview, &|| true),
        Err(runtime_context::Error::RegistrationChanged)
    ));
    assert_eq!(reader_a.target.as_ref().unwrap().registration_id(), REG);
    server_a.join().unwrap();
    server_b.join().unwrap();
}

#[test]
fn removal_refusals_say_what_happened() {
    assert!(removal_refusal(ProfileError::Refused(409)).contains("still running"));
    assert!(removal_refusal(ProfileError::Refused(403)).contains("refused"));
    assert!(removal_refusal(ProfileError::Unavailable).contains("connection"));
    assert!(removal_refusal(ProfileError::RegistrationChanged).contains("replaced"));
}

#[test]
fn removal_refuses_a_registration_replaced_after_the_check() {
    let inspect_path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let stop_path = format!("/api/agents/worker/stop?expected_registration_id={REG}");
    let (_a, a, server) = provider(
        "a",
        vec![
            Reply::ok(&inspect_path, inspect("a")),
            Reply {
                status: 409,
                post: true,
                ..Reply::ok(
                    &stop_path,
                    json!({"detail":{"code":"registration_changed"}}),
                )
            },
        ],
    );
    assert_eq!(remove_checked(&a, "worker", REG), Err(REPLACED));
    server.join().unwrap();
}

#[test]
fn a_section_reads_on_the_card_connection_and_missing_parts_keep_the_card() {
    let inspect_path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let (_a, a, server) = provider(
        "a",
        vec![
            Reply::ok(&inspect_path, inspect("a")),
            Reply {
                status: 503,
                ..Reply::ok("/api/skills/preview/worker", json!({}))
            },
        ],
    );
    let mut reader = reader(a);
    let snapshot = reader.read(AgentSection::Skills, &|| true).unwrap();
    assert_eq!(snapshot.repo, "sentinel-a");
    assert!(matches!(snapshot.skills, Some(Err(_))));
    server.join().unwrap();
}

#[test]
fn removal_leaves_a_newer_agent_with_the_same_name_alone() {
    let inspect_path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let (_a, a, server) = provider(
        "a",
        vec![Reply {
            status: 409,
            ..Reply::ok(
                &inspect_path,
                json!({"detail":{"code":"registration_changed"}}),
            )
        }],
    );
    assert_eq!(remove_checked(&a, "worker", REG), Err(REPLACED));
    server.join().unwrap();
}

#[test]
fn removing_an_agent_that_is_already_gone_succeeds() {
    let inspect_path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let (_a, a, server) = provider(
        "a",
        vec![Reply {
            status: 404,
            ..Reply::ok(
                &inspect_path,
                json!({"detail":{"code":"not_found","message":"No agent worker."}}),
            )
        }],
    );
    assert_eq!(remove_checked(&a, "worker", REG), Ok(()));
    server.join().unwrap();
}

// The Rust service's preview names store skills without a folder or an
// identity; each row opens the skill the catalog lists under its name.
#[test]
fn skill_rows_take_their_catalog_identity_by_name() {
    let inspect_path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let preview = json!({"name":"worker","runtime":"codex","tags":["coder"],"directories":[],
        "skills":[
            {"name":"review","tags":["all"],"description":"r","links":{}},
            {"name":"notes","tags":["coder"],"description":"n","links":{}}
        ],
        "repository":[],"user_directories":[],"user":[],"notices":[]});
    let catalog = json!({"items":[
        {"name":"notes","description":"n","tags":["coder"],"error":null,"reaches":["worker"],"artifact_id":"artifact-2"},
        {"name":"review","description":"r","tags":["all"],"error":null,"reaches":["worker"],"artifact_id":"artifact-1"}
    ],"total":2});
    let (_a, a, server) = provider(
        "a",
        vec![
            Reply::ok(&inspect_path, inspect("a")),
            Reply::ok("/api/skills/preview/worker", preview),
            Reply::ok("/api/skills", catalog),
        ],
    );
    let snapshot = reader(a).read(AgentSection::Skills, &|| true).unwrap();
    let Some(Ok(loadout)) = &snapshot.skills else {
        panic!("skills were not read");
    };
    let rows: Vec<_> = loadout
        .skills
        .iter()
        .map(|skill| (skill.path.as_str(), skill.artifact_id.as_deref()))
        .collect();
    assert_eq!(
        rows,
        [
            ("review", Some("artifact-1")),
            ("notes", Some("artifact-2"))
        ]
    );
    server.join().unwrap();
}

#[test]
fn polling_pauses_when_hidden_or_covered_or_removed_and_resumes_on_visibility() {
    assert!(should_poll(true, true, Removal::None));
    assert!(should_poll(true, true, Removal::Confirming));
    assert!(should_poll(true, true, Removal::Running));
    // Hidden pane, covered by reader, or removed agent must pause polling.
    assert!(!should_poll(false, true, Removal::None));
    assert!(!should_poll(true, false, Removal::None));
    assert!(!should_poll(true, true, Removal::Done));
    // Section cadences stay intact after returning to visibility.
    assert_eq!(poll_cadence(AgentSection::Overview), 3);
    assert_eq!(poll_cadence(AgentSection::Usage), 15);
    assert_eq!(poll_cadence(AgentSection::Skills), 30);
    assert_eq!(poll_cadence(AgentSection::Policies), 30);
}

#[test]
fn in_flight_same_section_reveal_replays_immediately_on_completion() {
    // Drives the in-flight overlap state transitions and scripted reads
    // synchronously without spawning background worker threads.
    let inspect_path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let preview = |name: &str| {
        json!({
            "name": "worker", "runtime": "codex", "tags": ["coder"], "directories": [],
            "skills": [{"name": name, "tags": ["all"], "description": "d", "links": {}}],
            "repository": [], "user_directories": [], "user": [], "notices": []
        })
    };
    let catalog = json!({"items": [], "total": 0});
    let (_a, a, server) = provider(
        "a",
        vec![
            Reply::ok(&inspect_path, inspect("stale")),
            Reply::ok("/api/skills/preview/worker", preview("old-skill")),
            Reply::ok("/api/skills", catalog.clone()),
            Reply::ok(&inspect_path, inspect("fresh")),
            Reply::ok("/api/skills/preview/worker", preview("new-skill")),
            Reply::ok("/api/skills", catalog),
        ],
    );

    let mut slot = Some(reader(a));
    let mut pending_refresh = false;

    // 1. Skills section (30s cadence) begins read #1.
    let mut r1 = take_refresh_reader(&mut slot, &mut pending_refresh, true).unwrap();

    // Hide then reveal while read #1 is still in flight on the SAME Skills section:
    // take_refresh_reader queues pending_refresh instead of dropping the reveal read.
    assert!(take_refresh_reader(&mut slot, &mut pending_refresh, true).is_none());
    assert!(pending_refresh);

    // Response #1 arrives while still visible: finish_read triggers immediate replay.
    let res1 = r1.read(AgentSection::Skills, &|| true).unwrap();
    let Some(Ok(loadout1)) = &res1.skills else {
        panic!("expected skills loadout 1");
    };
    assert_eq!(loadout1.skills[0].name, "old-skill");
    slot = Some(r1);
    let current = AtomicU64::new(0);
    assert_eq!(
        finish_read(&mut pending_refresh, &current, 0, true),
        (true, true)
    );
    assert!(!pending_refresh);

    // 2. Replacement read #2 starts immediately on the same Skills section.
    let mut r2 = take_refresh_reader(&mut slot, &mut pending_refresh, true).unwrap();

    // Rapid show->hide before read #2 lands: queued follow-up is discarded when hidden.
    assert!(take_refresh_reader(&mut slot, &mut pending_refresh, true).is_none());
    assert!(pending_refresh);
    let res2 = r2.read(AgentSection::Skills, &|| true).unwrap();
    let Some(Ok(loadout2)) = &res2.skills else {
        panic!("expected skills loadout 2");
    };
    assert_eq!(loadout2.skills[0].name, "new-skill");
    slot = Some(r2);
    assert_eq!(
        finish_read(&mut pending_refresh, &current, 0, false),
        (true, false)
    );
    assert!(!pending_refresh);
    assert!(slot.is_some());

    server.join().unwrap();
}

#[test]
fn deferred_initial_read_respects_hidden_visibility_and_prior_wake() {
    // Hidden window or covered/removed card -> deferred start dispatches zero reads.
    assert!(!should_start_initial_read(false, false, false));
    // Visible, shown, active card with no read yet -> dispatches initial read once.
    assert!(should_start_initial_read(true, false, false));
    // Already started or in flight via an earlier wake/section switch -> no duplicate read.
    assert!(!should_start_initial_read(true, true, false));
    assert!(!should_start_initial_read(true, false, true));
    assert!(!should_start_initial_read(true, true, true));
}

// A stalled Skills read the card no longer wants, as when the person switches
// to Policies, stops waiting at once and is dropped, and the Policies read
// the switch queued then starts. Coming back to Skills does not make the
// stalled read wanted again.
#[test]
fn a_section_read_the_card_no_longer_wants_stops_and_the_current_one_starts() {
    let inspect_path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let (arrived, reading) = std::sync::mpsc::channel();
    let (_a, a, server) = provider(
        "a",
        vec![
            Reply::ok(&inspect_path, inspect("a")),
            Reply {
                hang: Some(arrived),
                ..Reply::ok("/api/skills/preview/worker", json!({}))
            },
        ],
    );
    let generation = Arc::new(AtomicU64::new(0));
    let mut slot = Some(reader(a));
    let mut pending_refresh = false;
    let mut skills = take_refresh_reader(&mut slot, &mut pending_refresh, true).unwrap();
    let started = generation.load(Ordering::SeqCst);
    let worker = {
        let generation = generation.clone();
        std::thread::spawn(move || {
            let begun = std::time::Instant::now();
            let _ = skills.read(AgentSection::Skills, &|| wanted(&generation, started));
            (skills, begun.elapsed())
        })
    };
    reading.recv_timeout(Duration::from_secs(5)).unwrap();
    // Skills -> Policies: the switch invalidates the read, and its refresh
    // finds the reader busy and only asks for another read.
    generation.fetch_add(1, Ordering::SeqCst);
    assert!(take_refresh_reader(&mut slot, &mut pending_refresh, true).is_none());
    // The fixture would hold the preview for 30 s.
    let (skills, waited) = worker.join().unwrap();
    assert!(waited < Duration::from_secs(10));
    slot = Some(skills);
    // Dropped, and the Policies read starts.
    assert_eq!(
        finish_read(&mut pending_refresh, &generation, started, true),
        (false, true)
    );
    let policies = generation.load(Ordering::SeqCst);
    assert!(take_refresh_reader(&mut slot, &mut pending_refresh, true).is_some());
    // Policies -> Skills before the Policies read lands: no refresh waited
    // for it, yet it is dropped and Skills read afresh, and once the card is
    // hidden nothing is read.
    generation.fetch_add(1, Ordering::SeqCst);
    assert_eq!(
        finish_read(&mut pending_refresh, &generation, policies, true),
        (false, true)
    );
    assert_eq!(
        finish_read(&mut pending_refresh, &generation, started, false),
        (false, false)
    );
    server.join().unwrap();
}

// The skill catalog a Skills read lists stops waiting too once unwanted.
#[test]
fn a_catalog_list_the_card_no_longer_wants_stops_waiting() {
    let inspect_path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let preview = json!({"name":"worker","runtime":"codex","tags":["coder"],"directories":[],
        "skills":[{"name":"review","tags":["all"],"description":"r","links":{}}],
        "repository":[],"user_directories":[],"user":[],"notices":[]});
    let (arrived, reading) = std::sync::mpsc::channel();
    let (_a, a, server) = provider(
        "a",
        vec![
            Reply::ok(&inspect_path, inspect("a")),
            Reply::ok("/api/skills/preview/worker", preview),
            Reply {
                hang: Some(arrived),
                ..Reply::ok("/api/skills", json!({}))
            },
        ],
    );
    let generation = Arc::new(AtomicU64::new(0));
    let worker = {
        let generation = generation.clone();
        std::thread::spawn(move || {
            let begun = std::time::Instant::now();
            let _ = reader(a).read(AgentSection::Skills, &|| wanted(&generation, 0));
            begun.elapsed()
        })
    };
    reading.recv_timeout(Duration::from_secs(5)).unwrap();
    generation.fetch_add(1, Ordering::SeqCst);
    // The fixture would hold the catalog for 30 s.
    assert!(worker.join().unwrap() < Duration::from_secs(10));
    server.join().unwrap();
}
