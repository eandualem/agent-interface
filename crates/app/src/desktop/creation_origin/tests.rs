use super::*;
use crate::{
    library::{Update, WindowLayout},
    roster::content::tests::provider_joined,
};
use agent_interface_model::{Attachment, Direction, Layout};
use agent_interface_roster::profiles::Connection;
use agent_interface_store::Document;

pub(in crate::desktop) fn two_profile_browser(
    a: &Connection,
    b: &Connection,
    attach_workers: bool,
) -> Browser {
    let path = std::path::Path::new("layouts.db");
    let base = Document::parse(
        r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[],"selected":""}],"selected":"000000000001","focus":false}"#.into(),
        path,
    )
    .unwrap();
    let mut model = Layout::initial("/".into());
    model.workspaces[0].profile_id = Some(a.identity().profile_id.clone());
    if attach_workers {
        model.attach(Some(Attachment {
            remote_profile: None,
            session: "worker".into(),
            source_socket: None,
        }));
    }
    model.add_workspace("Same display name".into());
    model.add_tab(None, "/".into(), true);
    model.workspaces[1].profile_id = Some(b.identity().profile_id.clone());
    if attach_workers {
        model.attach(Some(Attachment {
            remote_profile: None,
            session: "worker".into(),
            source_socket: None,
        }));
    } else {
        let first = model.workspaces[0].id.clone();
        model.choose_workspace(&first);
    }
    let mut browser = Browser {
        layout: Some(WindowLayout::new(base.with_model(&model, path).unwrap())),
        ..Browser::default()
    };
    browser
        .workspace_profiles
        .bind(&model.workspaces[0], a.clone());
    browser
        .workspace_profiles
        .bind(&model.workspaces[1], b.clone());
    if attach_workers {
        // These observations populate the actual sidebar/Jump source. They never
        // substitute for the independently authenticated connection fixtures.
        for (space, connection) in model.workspaces.iter().zip([a, b]) {
            let agents = super::super::agent_status::LiveAgents::default();
            let mut snapshot = agent_interface_roster::Snapshot::default();
            snapshot.update(br#"{"items":[{"name":"worker","state":"waiting_for_human"}]}"#);
            agents.update(snapshot);
            browser
                .workspace_rosters
                .insert(space.id.clone(), (connection.connection_key(), agents));
        }
    }
    browser
}

fn browser(a: &Connection, b: &Connection) -> Browser {
    two_profile_browser(a, b, false)
}

#[test]
fn held_creation_commands_refuse_a_later_selected_workspace_or_pane() {
    let (_a, a) = provider_joined("a");
    let (_b, b) = provider_joined("b");
    let mut browser = browser(&a, &b);
    let target = browser.creation_target().unwrap();
    let commands: Vec<_> = browser
        .jump_hits()
        .into_iter()
        .filter_map(|hit| match hit.target {
            super::super::jump::Target::Command(_, Some(target)) => Some(target),
            _ => None,
        })
        .collect();
    assert_eq!(commands.len(), 3);
    let spaces = browser.layout.as_ref().unwrap().model().workspaces.clone();
    browser
        .layout
        .as_mut()
        .unwrap()
        .model_mut()
        .choose_workspace(&spaces[1].id);
    assert!(!browser.creation_is_current(&target));
    assert!(
        commands
            .iter()
            .all(|target| !browser.creation_is_current(target))
    );
    let fresh = browser.creation_target().unwrap();
    assert!(browser.creation_is_current(&fresh));
    browser
        .layout
        .as_mut()
        .unwrap()
        .model_mut()
        .choose_workspace(&spaces[0].id);
    assert!(browser.creation_is_current(&target));
    assert!(
        browser
            .layout
            .as_mut()
            .unwrap()
            .model_mut()
            .split(Direction::Right, "/".into(), true)
    );
    assert!(!browser.creation_is_current(&target));
    assert!(browser.pending_creation.is_none());
}

#[test]
fn pending_library_binding_change_invalidates_a_previously_valid_creation() {
    let (_a, a) = provider_joined("a");
    let (_b, b) = provider_joined("b");
    let mut browser = browser(&a, &b);
    let target = browser.creation_target().unwrap();
    assert!(browser.creation_is_current(&target));
    let (base, mut peer) = browser.layout.as_ref().unwrap().save_snapshot();
    peer.workspaces[0].profile_id = Some(b.identity().profile_id.clone());
    let document = base
        .with_model(&peer, std::path::Path::new("layouts.db"))
        .unwrap();
    browser.apply(Update {
        document: Some(document),
        error: None,
    });
    // Same saved workspace/tab/pane IDs are not enough after the library update.
    assert!(!browser.creation_is_current(&target));
    assert!(browser.pending_creation.is_none());
}
