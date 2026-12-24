use super::*;
use crate::{
    desktop::agent_status::LiveAgents, library::WindowLayout,
    roster::content::tests::provider_joined,
};
use agent_interface_model::{Attachment, Layout};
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
    let mut model = Layout::initial("/".into());
    model.workspaces[0].tabs.clear();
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
    let (folder, connection) = provider_joined("a");
    let layout = browser.layout.as_mut().unwrap();
    layout.model_mut().workspaces[0].profile_id = Some(connection.identity().profile_id.clone());
    let space = layout.model().workspaces[0].clone();
    assert!(browser.workspace_profiles.bind(&space, connection.clone()));
    let mut snapshot = Snapshot::default();
    snapshot.update(agents.as_bytes());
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
            {"name":"lint-helper","state":"idle"},
            {"name":"lint-bot","state":"waiting_for_human","machine":{"id":"other","name":"desk/studio"}},
            {"name":"studio-notes","state":"idle"}
        ]}"#,
    );
    for (query, names) in [
        // As good as each other, so the one that needs you stays first.
        ("lint", &["lint-bot", "lint-helper"][..]),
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
