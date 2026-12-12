use super::*;
use crate::{library::WindowLayout, roster::content::tests::provider_joined};
use agent_interface_roster::profiles::Connection;
use agent_interface_store::Document;

fn browser(a: &Connection, b: &Connection) -> Browser {
    super::super::creation_origin::tests::two_profile_browser(a, b, true)
}

fn selected(browser: &Browser) -> String {
    browser.layout.as_ref().unwrap().model().selected.clone()
}

#[test]
fn refused_replaced_and_restored_connections_reject_old_callbacks_without_fallback() {
    let (_a_dir, a) = provider_joined("a");
    let (_b_dir, b) = provider_joined("b");
    let (_replacement_dir, replacement) = provider_joined("a");
    assert_eq!(a.identity(), replacement.identity());
    assert!(a.connection_key() != replacement.connection_key());
    let mut browser = browser(&a, &b);
    let spaces = browser.layout.as_ref().unwrap().model().workspaces.clone();
    browser
        .layout
        .as_mut()
        .unwrap()
        .model_mut()
        .choose_workspace(&spaces[0].id);
    let old = browser.agent_target("worker").unwrap();
    browser
        .layout
        .as_mut()
        .unwrap()
        .model_mut()
        .choose_workspace(&spaces[1].id);
    browser.workspace_profiles.retry(&spaces[0]);
    assert!(!browser.select_agent_target(&old));
    assert_eq!(selected(&browser), spaces[1].id);
    browser
        .workspace_profiles
        .bind(&spaces[0], replacement.clone());
    assert!(!browser.select_agent_target(&old));
    assert!(!browser.select_navigation(&old.origin, &spaces[0].tabs[0].id, None));
    assert_eq!(selected(&browser), spaces[1].id);

    // A reloaded persisted document and fresh handshake must not resurrect the
    // previous window's retained callback, even with the same IDs and tuple.
    let path = std::path::Path::new("layouts.db");
    let (base, model) = browser.layout.as_ref().unwrap().save_snapshot();
    let raw = base.with_model(&model, path).unwrap().raw_json().to_owned();
    browser.layout = Some(WindowLayout::new(
        Document::parse(raw, std::path::Path::new("layouts.db")).unwrap(),
    ));
    assert!(!browser.select_agent_target(&old));
    browser
        .layout
        .as_mut()
        .unwrap()
        .model_mut()
        .choose_workspace(&spaces[0].id);
    let fresh = browser.agent_target("worker").unwrap();
    browser
        .layout
        .as_mut()
        .unwrap()
        .model_mut()
        .choose_workspace(&spaces[1].id);
    assert!(browser.select_agent_target(&fresh));
    browser.directory = Some("/another-library".into());
    assert!(!browser.select_agent_target(&fresh));
}

#[test]
fn held_workspace_and_tab_choices_reject_same_id_binding_replacement() {
    let (_a, a) = provider_joined("a");
    let (_b, b) = provider_joined("b");
    let mut browser = browser(&a, &b);
    let spaces = browser.layout.as_ref().unwrap().model().workspaces.clone();
    let origin = browser.navigation_origin(&spaces[0].id).unwrap();
    assert_eq!(selected(&browser), spaces[1].id);
    assert!(browser.select_workspace_origin(&origin));
    assert_eq!(selected(&browser), spaces[0].id);
    browser
        .layout
        .as_mut()
        .unwrap()
        .model_mut()
        .choose_workspace(&spaces[1].id);
    assert!(browser.select_navigation(&origin, &spaces[0].tabs[0].id, None));
    let (base, mut peer) = browser.layout.as_ref().unwrap().save_snapshot();
    peer.workspaces[0].profile_id = None;
    browser.apply(crate::library::Update {
        document: Some(
            base.with_model(&peer, std::path::Path::new("layouts.db"))
                .unwrap(),
        ),
        error: None,
    });
    browser
        .layout
        .as_mut()
        .unwrap()
        .model_mut()
        .choose_workspace(&spaces[1].id);
    assert!(!browser.select_workspace_origin(&origin));
    assert!(!browser.select_navigation(&origin, &spaces[0].tabs[0].id, None));
    assert_eq!(selected(&browser), spaces[1].id);
}

#[test]
fn close_actions_reject_same_id_profile_changes_after_library_refresh() {
    let (_a, a) = provider_joined("a");
    let (_b, b) = provider_joined("b");
    for changed_profile in [Some(a.identity().profile_id.clone()), None] {
        let mut browser = browser(&a, &b);
        let origin = browser.selected_navigation_origin().unwrap();
        let model = browser.layout.as_ref().unwrap().model();
        let tab = model.tab().unwrap().id.clone();
        let pane = model.pane().unwrap().clone();
        assert!(browser.close_tab_for(&origin, &tab).is_some());
        assert!(browser.close_pane_for(&origin, &tab, &pane).is_some());
        let (base, mut peer) = browser.layout.as_ref().unwrap().save_snapshot();
        peer.workspaces[1].profile_id = changed_profile;
        browser.apply(crate::library::Update {
            document: Some(
                base.with_model(&peer, std::path::Path::new("layouts.db"))
                    .unwrap(),
            ),
            error: None,
        });
        let model = browser.layout.as_ref().unwrap().model();
        assert_eq!(model.tab().unwrap().id, tab);
        assert_eq!(model.pane(), Some(&pane));
        // The old ID-only guards would accept this unchanged tab and leaf.
        assert!(
            super::super::close_tab_proposal(
                browser.layout.as_ref().unwrap(),
                &model.selected,
                &tab
            )
            .is_some()
        );
        assert!(
            super::super::close_pane_proposal(
                browser.layout.as_ref().unwrap(),
                &model.selected,
                &tab,
                &pane
            )
            .is_some()
        );
        assert!(browser.close_tab_for(&origin, &tab).is_none());
        assert!(browser.close_pane_for(&origin, &tab, &pane).is_none());
        assert_eq!(browser.layout.as_ref().unwrap().model().pane(), Some(&pane));
        // Closing remains a local operation: even unavailable bound workspaces
        // may be closed once the user acts on their current displayed origin.
        let fresh = browser.selected_navigation_origin().unwrap();
        assert!(browser.close_tab_for(&fresh, &tab).is_some());
        assert!(browser.close_pane_for(&fresh, &tab, &pane).is_some());
    }
}
