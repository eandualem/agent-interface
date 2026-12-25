use super::*;
use crate::{
    desktop::{agent_status::LiveAgents, tests::BrowserHarness},
    library::WindowLayout,
    roster::content::tests::provider_joined,
};
use agent_interface_model::Attachment;
use agent_interface_roster::Snapshot;
use agent_interface_store::Document;

/// A window with these tabs, each with its name and the session it shows.
fn browser(tabs: &[(&str, &str)]) -> Browser {
    let path = std::path::Path::new("layouts.db");
    let base = Document::parse(
        r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[],"selected":""}],"selected":"000000000001","focus":false}"#.into(),
        path,
    )
    .unwrap();
    let mut model = base.model().clone();
    for &(name, session) in tabs {
        model.add_tab(Some(name.into()), "/".into(), true);
        model.attach(Some(Attachment {
            remote_profile: None,
            session: session.into(),
            source_socket: None,
        }));
    }
    Browser {
        layout: Some(WindowLayout::new(base.with_model(&model, path).unwrap())),
        ..Browser::default()
    }
}

/// Give the window's workspace a profile with these agents. The profile lasts
/// as long as the folder that comes back.
fn join(browser: &mut Browser, agents: &str) -> tempfile::TempDir {
    let mut snapshot = Snapshot::default();
    snapshot.update(agents.as_bytes());
    join_read(browser, snapshot)
}

/// [`join`] for a roster that was read with more than its agents.
fn join_read(browser: &mut Browser, snapshot: Snapshot) -> tempfile::TempDir {
    let (folder, connection) = provider_joined("a");
    let layout = browser.layout.as_mut().unwrap();
    layout.model_mut().workspaces[0].profile_id = Some(connection.identity().profile_id.clone());
    let space = layout.model().workspaces[0].clone();
    assert!(browser.workspace_profiles.bind(&space, connection.clone()));
    let agents = LiveAgents::for_identity(connection.identity().clone(), snapshot);
    browser
        .workspace_rosters
        .insert(space.id, (connection.connection_key(), agents));
    folder
}

/// What Jump lists for `query`, each with its group.
fn found(browser: &Browser, query: &str) -> Vec<(&'static str, String)> {
    let hits = browser.jump_hits_for(query);
    hits.into_iter().map(|hit| (hit.group, hit.label)).collect()
}

fn listed(rows: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
    rows.iter()
        .map(|&(group, label)| (group, label.to_owned()))
        .collect()
}

#[test]
fn the_best_comes_first_in_its_group_and_the_groups_keep_their_order() {
    let browser = browser(&[("Catalog", "blog"), ("Login", "log-tail")]);
    let all = [
        ("TABS", "Catalog"),
        ("TABS", "Login"),
        ("PANES", "blog"),
        ("PANES", "log-tail"),
        ("COMMANDS", "New tab"),
        ("COMMANDS", "Split right"),
        ("COMMANDS", "Split below"),
        ("COMMANDS", "New workspace"),
        ("COMMANDS", "Settings"),
    ];
    assert_eq!(found(&browser, ""), listed(&all));
    let best = [
        ("TABS", "Login"),
        ("TABS", "Catalog"),
        ("PANES", "log-tail"),
        ("PANES", "blog"),
    ];
    assert_eq!(found(&browser, "log"), listed(&best));
    // Parts of words, in any order.
    assert_eq!(
        found(&browser, "ri spl"),
        listed(&[("COMMANDS", "Split right")])
    );
}

#[test]
fn an_agent_is_found_by_its_machine_too_but_first_by_its_name() {
    let mut browser = browser(&[]);
    // The machine's `/` would put its agent in more folders than the others.
    let _folder = join(
        &mut browser,
        r#"{"items":[
            {"name":"lint-aide","state":"idle"},
            {"name":"lint-bot","state":"waiting_for_human","machine":{"id":"other","name":"desk/studio"}},
            {"name":"studio-notes","state":"idle"}
        ]}"#,
    );
    for (query, names) in [
        // As good as each other, so the one that needs you stays first.
        ("lint", &["lint-bot", "lint-aide"][..]),
        ("studio", &["studio-notes", "lint-bot"]),
        ("lint studio", &["lint-bot"]),
    ] {
        let rows: Vec<_> = names.iter().map(|name| ("AGENTS", *name)).collect();
        assert_eq!(found(&browser, query), listed(&rows), "{query:?}");
    }
}

#[test]
fn a_command_typed_in_full_comes_before_a_tab_of_that_name() {
    let mut browser = browser(&[("Browsers", "shell")]);
    let _folder = join(&mut browser, r#"{"items":[]}"#);
    let (tab, access) = (("TABS", "Browsers"), ("COMMANDS", "Access"));
    assert_eq!(found(&browser, "browser"), listed(&[tab, access]));
    assert_eq!(found(&browser, "browsers"), listed(&[access, tab]));
    assert_eq!(found(&browser, "access"), listed(&[access]));
}

#[test]
fn an_offline_agent_is_found_by_its_name_after_all_that_run() {
    let mut browser = browser(&[]);
    let mut snapshot = Snapshot::default();
    snapshot.update(
        br#"{"items":[
            {"name":"lint","state":"offline"},
            {"name":"old-lint-helper","state":"idle"},
            {"name":"lint-coder","state":"offline","role":"swarm_member","tags":["swarm:lint"]},
            {"name":"lint-far","state":"offline","machine":{"id":"other","name":"studio"}}
        ]}"#,
    );
    let machines =
        r#"{"machines":[{"id":"other","name":"studio","home":false,"state":"offline"}]}"#;
    snapshot.update_machines(Some(machines.as_bytes()));
    let _folder = join_read(&mut browser, snapshot);

    let hits = browser.jump_hits_for("lint").into_iter();
    let rows: Vec<_> = hits.map(|hit| (hit.label, hit.meta, hit.agent)).collect();
    let row = |name: &str, meta: &str, state| (name.to_owned(), meta.to_owned(), Some(state));
    assert_eq!(
        rows,
        [
            row("old-lint-helper", "idle", AgentState::Idle),
            row("lint", "offline", AgentState::Offline),
            // It may run: the home only goes on listing what it last heard.
            row("lint-far", "studio is out of reach", AgentState::Unknown),
        ]
    );
    assert_eq!(found(&browser, "studio"), listed(&[("AGENTS", "lint-far")]));
    let mut untyped = found(&browser, "");
    untyped.retain(|(group, _)| *group == "AGENTS");
    assert_eq!(untyped, listed(&[("AGENTS", "old-lint-helper")]));
}

/// After a restart the home lists an agent as unknown until its machine has
/// reported it. Jump says why, as it does of one that is listed as offline.
#[test]
fn an_agent_says_why_its_state_is_not_known() {
    let mut browser = browser(&[]);
    let mut snapshot = Snapshot::default();
    snapshot.update(
        br#"{"items":[
            {"name":"away","state":"unknown","online":false,"state_source":"default",
             "machine":{"id":"far","name":"studio"}},
            {"name":"quiet","state":"unknown","online":false,"state_source":"default",
             "machine":{"id":"near","name":"build-box"}},
            {"name":"runs","state":"idle","machine":{"id":"near","name":"build-box"}},
            {"name":"stale","state":"busy","state_source":"stale",
             "machine":{"id":"far","name":"studio"}}
        ]}"#,
    );
    let machines = r#"{"machines":[
        {"id":"far","name":"studio","home":false,"state":"offline"},
        {"id":"near","name":"build-box","home":false,"state":"online"}
    ]}"#;
    snapshot.update_machines(Some(machines.as_bytes()));
    let _folder = join_read(&mut browser, snapshot);

    let mut hits = browser.jump_hits_for("");
    hits.retain(|hit| hit.group == "AGENTS");
    let rows: Vec<_> = hits.iter().map(|hit| (&*hit.label, &*hit.meta)).collect();
    assert_eq!(
        rows,
        [
            ("away", "studio is out of reach"),
            ("quiet", "No report from its machine yet · build-box"),
            ("runs", "idle · build-box"),
            // An old state stays, with the reason behind it, as in Team.
            ("stale", "working · stale · studio is out of reach"),
        ]
    );
}

/// Going to an offline agent starts nothing: its pane leaves that to the person.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn an_offline_agent_opens_in_a_pane_that_offers_to_start_it(cx: &mut gpui::TestAppContext) {
    use std::time::{Duration, Instant};
    let mut snapshot = Snapshot::default();
    snapshot.update(br#"{"items":[{"name":"worker","state":"offline"}]}"#);
    let (harness, mut vcx) = BrowserHarness::start(Some("jump-offline"), true, snapshot, cx);
    harness
        .window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_jump(Default::default(), window, cx)
        })
        .unwrap();
    vcx.refresh().unwrap();
    vcx.simulate_input("worker");
    vcx.refresh().unwrap();
    vcx.simulate_keystrokes("enter");

    let deadline = Instant::now() + Duration::from_secs(5);
    while vcx.debug_bounds("resume-agent").is_none() {
        assert!(Instant::now() < deadline, "no pane offers Resume");
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        std::thread::yield_now();
    }
    assert!(vcx.debug_bounds("start-agent").is_some());
    let sent = harness.server.as_ref().unwrap().requests();
    let started = sent.iter().any(|request| request.path.ends_with("/start"));
    assert!(!started, "{sent:?}");
    harness.close(&mut vcx);
}
