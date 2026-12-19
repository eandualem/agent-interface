//! Unit tests for the navigation panel.

use super::{Reorder, reorder_workspace_proposal};

fn library(workspaces: &[(&str, &[&str])]) -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    drop(agent_interface_store::Store::open_or_create(directory.path()).unwrap());
    let mut store = agent_interface_store::Store::open_existing_writable(directory.path()).unwrap();
    let mut base = store.load().unwrap();
    let mut model = base.model().clone();
    for (index, (name, tabs)) in workspaces.iter().enumerate() {
        if index == 0 {
            model.workspaces[0].name = (*name).into();
        } else {
            model.add_workspace((*name).into());
        }
        for tab in *tabs {
            model.add_tab(Some((*tab).into()), "/work".into(), true);
        }
    }
    let first = model.workspaces[0].id.clone();
    model.choose_workspace(&first);
    assert!(!store.save(&mut base, &model).unwrap().conflict);
    directory
}

fn store(directory: &std::path::Path) -> agent_interface_store::Store {
    agent_interface_store::Store::open_existing_writable(directory).unwrap()
}

fn workspace_names(model: &agent_interface_model::Layout) -> Vec<&str> {
    model
        .workspaces
        .iter()
        .map(|space| space.name.as_str())
        .collect()
}

fn tab_names(model: &agent_interface_model::Layout) -> Vec<&str> {
    let space = model.workspace().unwrap();
    space.tabs.iter().map(|tab| tab.name.as_str()).collect()
}

/// Save `change` to the library as another save would, and return its result.
fn save_change(
    library: &mut agent_interface_store::Store,
    change: impl FnOnce(&mut agent_interface_model::Layout),
) -> agent_interface_store::Reconciliation {
    let mut base = library.load().unwrap();
    let mut changed = base.model().clone();
    change(&mut changed);
    library.save(&mut base, &changed).unwrap()
}

#[test]
fn a_drop_made_during_a_save_lands_after_it_or_waits_for_retry_unless_it_conflicts_or_is_gone() {
    let directory = library(&[("Work", &["First", "Second", "Third"]), ("Other", &[])]);
    let mut library = store(directory.path());
    let mut browser = super::Browser {
        layout: Some(crate::library::WindowLayout::new(library.load().unwrap())),
        directory: Some(directory.path().to_owned()),
        ..Default::default()
    };
    let model = browser.layout.as_ref().unwrap().model().clone();
    let space = model.workspace().unwrap();
    let tab = |index: usize| space.tabs[index].id.clone();
    let origin = browser.selected_navigation_origin();
    let drop = |source: usize, destination: usize| Reorder::Tab {
        origin: origin.clone(),
        workspace: space.id.clone(),
        tab: tab(source),
        destination: tab(destination),
        after: true,
    };
    // First after Third, dropped while a save runs: kept, nothing saved.
    browser.saving = true;
    assert!(browser.reorder_proposal(drop(0, 2)).is_none());
    assert!(browser.queued_reorder.is_some());
    // That save is stored: the drop is applied to the layout it left.
    let stored = save_change(&mut library, |layout| {
        layout.workspaces[0].name = "Working".into()
    });
    assert!(!stored.conflict);
    browser.saving = false;
    browser.layout = Some(crate::library::WindowLayout::new(library.load().unwrap()));
    let queued = browser.finish_queued_reorder(Some(&stored)).unwrap();
    let (mut base, proposed) = browser.reorder_proposal(queued).unwrap();
    assert!(!library.save(&mut base, &proposed).unwrap().conflict);
    let saved = library.load().unwrap();
    assert_eq!(tab_names(saved.model()), ["Second", "Third", "First"]);
    assert_eq!(saved.model().workspace().unwrap().selected, space.selected);
    browser.layout = Some(crate::library::WindowLayout::new(saved));

    // A workspace dropped during a save is applied the same way.
    browser.saving = true;
    let other_first = Reorder::Workspace {
        source: model.workspaces[1].id.clone(),
        destination: model.workspaces[0].id.clone(),
        after: false,
    };
    assert!(browser.reorder_proposal(other_first).is_none());
    browser.saving = false;
    let queued = browser.finish_queued_reorder(Some(&stored)).unwrap();
    let (_, proposed) = browser.reorder_proposal(queued).unwrap();
    assert_eq!(workspace_names(&proposed), ["Other", "Working"]);

    // A drop made during a save that fails is retained until Retry succeeds.
    browser.saving = true;
    assert!(browser.reorder_proposal(drop(1, 0)).is_none());
    browser.saving = false;
    assert!(browser.finish_queued_reorder(None).is_none());
    assert!(browser.queued_reorder.is_some());
    assert!(browser.finish_queued_reorder(Some(&stored)).is_some());
    assert!(browser.queued_reorder.is_none());
    // A drop made during a save that conflicts is discarded so the window's
    // notice that its edit was not saved stays, and no further save hides it.
    browser.saving = true;
    assert!(browser.reorder_proposal(drop(1, 0)).is_none());
    let mut stale = library.load().unwrap();
    let latest = save_change(&mut library, |layout| {
        layout.workspaces[0].tabs.rotate_right(1)
    });
    assert!(!latest.conflict);
    let mut mine = stale.model().clone();
    mine.workspaces[0].tabs.swap(0, 1);
    let conflicted = library.save(&mut stale, &mine).unwrap();
    assert!(conflicted.conflict);
    browser.saving = false;
    assert!(browser.finish_queued_reorder(Some(&conflicted)).is_none());
    assert!(browser.queued_reorder.is_none());
    // After a failed save waiting for Retry, a drop does nothing.
    browser.layout = Some(crate::library::WindowLayout::new(library.load().unwrap()));
    browser.save_failed = true;
    assert!(browser.reorder_proposal(drop(1, 0)).is_none());
    assert!(browser.queued_reorder.is_none());
    browser.save_failed = false;

    // The running save removed the dropped tab: nothing happens.
    browser.saving = true;
    assert!(browser.reorder_proposal(drop(1, 2)).is_none());
    let second = tab(1);
    let removed = save_change(&mut library, |layout| {
        layout.workspaces[0].tabs.retain(|tab| tab.id != second)
    });
    browser.apply(crate::library::Update {
        document: Some(library.load().unwrap()),
        error: None,
    });
    browser.saving = false;
    let queued = browser.finish_queued_reorder(Some(&removed)).unwrap();
    assert!(browser.reorder_proposal(queued).is_none());
}

#[test]
fn a_moved_workspace_is_stored_and_merges_or_conflicts_with_another_writer() {
    let directory = library(&[
        ("Alpha", &["One"]),
        ("Beta", &["Two"]),
        ("Gamma", &["Three"]),
    ]);
    let mut library = store(directory.path());
    let layout = crate::library::WindowLayout::new(library.load().unwrap());
    let ids: Vec<String> = layout
        .model()
        .workspaces
        .iter()
        .map(|space| space.id.clone())
        .collect();
    let selected = layout.model().selected.clone();
    // Beta before Alpha.
    let (mut base, proposed) =
        reorder_workspace_proposal(&layout, &ids[1], &ids[0], false).unwrap();
    assert!(!library.save(&mut base, &proposed).unwrap().conflict);
    let saved = library.load().unwrap();
    assert_eq!(workspace_names(saved.model()), ["Beta", "Alpha", "Gamma"]);
    assert_eq!(saved.model().selected, selected);
    let layout = crate::library::WindowLayout::new(saved);

    // Another writer renames Beta: Alpha after Gamma merges with it.
    let mut other = store(directory.path());
    let mut latest = other.load().unwrap();
    let mut renamed = latest.model().clone();
    renamed.workspaces[0].name = "Bravo".into();
    assert!(!other.save(&mut latest, &renamed).unwrap().conflict);
    let (mut base, proposed) = reorder_workspace_proposal(&layout, &ids[0], &ids[2], true).unwrap();
    assert!(!library.save(&mut base, &proposed).unwrap().conflict);
    assert_eq!(
        workspace_names(library.load().unwrap().model()),
        ["Bravo", "Gamma", "Alpha"]
    );
    let layout = crate::library::WindowLayout::new(library.load().unwrap());

    // Another writer moves Alpha first: a different move conflicts, and
    // that writer's order stays.
    let mut latest = other.load().unwrap();
    let mut moved = latest.model().clone();
    assert!(moved.move_workspace(&ids[0], &ids[1], false));
    assert!(!other.save(&mut latest, &moved).unwrap().conflict);
    let (mut base, proposed) = reorder_workspace_proposal(&layout, &ids[1], &ids[0], true).unwrap();
    assert!(library.save(&mut base, &proposed).unwrap().conflict);
    assert_eq!(
        workspace_names(library.load().unwrap().model()),
        ["Alpha", "Bravo", "Gamma"]
    );
}

#[test]
fn tab_drag_landing_and_pin_boundary_proposals_update_pin_state() {
    use super::{landing_at, pin_tab_proposal, reorder_tab_proposal};
    use gpui::{Bounds, point, px, size};

    // landing_at splits each target at its midpoint on the axis and rejects clipped points.
    let row = Bounds::new(point(px(10.), px(20.)), size(px(100.), px(40.)));
    let visible = Bounds::new(point(px(0.), px(25.)), size(px(120.), px(100.)));
    assert_eq!(
        landing_at(row, visible, point(px(50.), px(22.)), false),
        None
    );
    assert_eq!(
        landing_at(row, visible, point(px(50.), px(35.)), false),
        Some(false)
    );
    assert_eq!(
        landing_at(row, visible, point(px(50.), px(45.)), false),
        Some(true)
    );
    assert_eq!(
        landing_at(row, visible, point(px(40.), px(35.)), true),
        Some(false)
    );
    assert_eq!(
        landing_at(row, visible, point(px(80.), px(35.)), true),
        Some(true)
    );

    // Pinning/unpinning and crossing the pinned boundary via drag.
    let directory = library(&[("Work", &["One", "Two", "Three"]), ("Other", &[])]);
    let mut lib = store(directory.path());
    let layout = crate::library::WindowLayout::new(lib.load().unwrap());
    let space = layout.model().workspace().unwrap();
    let ws_id = space.id.clone();
    let other_ws = layout.model().workspaces[1].id.clone();
    let tab_ids: Vec<String> = space.tabs.iter().map(|t| t.id.clone()).collect();

    // Pin "One" via pin_tab_proposal.
    let (mut base, proposed) = pin_tab_proposal(&layout, &ws_id, &tab_ids[0]).unwrap();
    assert!(!lib.save(&mut base, &proposed).unwrap().conflict);
    let layout = crate::library::WindowLayout::new(lib.load().unwrap());
    let tabs = &layout.model().workspace().unwrap().tabs;
    assert!(tabs[0].pinned && !tabs[1].pinned && !tabs[2].pinned);

    // Dropping an unpinned tab onto a pinned tab pins it; dropping onto itself or another
    // workspace yields None.
    assert!(reorder_tab_proposal(&layout, &ws_id, &tab_ids[1], &tab_ids[1], false).is_none());
    assert!(reorder_tab_proposal(&layout, &other_ws, &tab_ids[1], &tab_ids[0], false).is_none());
    assert!(pin_tab_proposal(&layout, &other_ws, &tab_ids[0]).is_none());

    let (mut base, proposed) =
        reorder_tab_proposal(&layout, &ws_id, &tab_ids[2], &tab_ids[0], true).unwrap();
    assert!(!lib.save(&mut base, &proposed).unwrap().conflict);
    let layout = crate::library::WindowLayout::new(lib.load().unwrap());
    let tabs = &layout.model().workspace().unwrap().tabs;
    assert_eq!(tab_names(layout.model()), ["One", "Three", "Two"]);
    assert!(tabs[0].pinned && tabs[1].pinned && !tabs[2].pinned);

    // Dropping a pinned tab onto an unpinned tab unpins it.
    let (_, proposed) =
        reorder_tab_proposal(&layout, &ws_id, &tab_ids[0], &tab_ids[1], true).unwrap();
    let unpinned = proposed
        .workspace()
        .unwrap()
        .tabs
        .iter()
        .find(|t| t.id == tab_ids[0])
        .unwrap();
    assert!(!unpinned.pinned);

    // Unpinning via pin_tab_proposal toggles pinned -> unpinned.
    let (_, proposed) = pin_tab_proposal(&layout, &ws_id, &tab_ids[0]).unwrap();
    let toggled = proposed
        .workspace()
        .unwrap()
        .tabs
        .iter()
        .find(|t| t.id == tab_ids[0])
        .unwrap();
    assert!(!toggled.pinned);
}

#[test]
fn attention_and_attachment_state_respect_profile_server_boundaries() {
    use super::{AgentState, Browser, tab_needs_you_in};
    use agent_interface_model::Attachment;
    use std::collections::HashMap;

    let (_dir, connection) = crate::roster::content::tests::provider_joined("a");
    let socket_str = connection.tmux_socket().to_string_lossy().into_owned();

    let directory = library(&[("Work", &["SameServer", "OtherServer", "DefaultServer"])]);
    let mut lib = store(directory.path());
    let mut base = lib.load().unwrap();
    let mut model = base.model().clone();
    model.workspaces[0].profile_id = Some("profile-a".into());
    let tab_ids: Vec<String> = model.workspaces[0]
        .tabs
        .iter()
        .map(|t| t.id.clone())
        .collect();
    assert!(model.choose_tab(&tab_ids[0]));
    assert!(model.attach(Some(Attachment {
        remote_profile: None,
        session: "helper".into(),
        source_socket: Some(socket_str.clone()),
    })));
    assert!(model.choose_tab(&tab_ids[1]));
    assert!(model.attach(Some(Attachment {
        remote_profile: None,
        session: "helper".into(),
        source_socket: Some("/tmp/foreign-tmux.sock".into()),
    })));
    assert!(model.choose_tab(&tab_ids[2]));
    assert!(model.attach(Some(Attachment {
        remote_profile: None,
        session: "helper".into(),
        source_socket: None,
    })));
    assert!(!lib.save(&mut base, &model).unwrap().conflict);

    let mut states = HashMap::new();
    states.insert("helper".to_owned(), AgentState::NeedsYou);
    let saved = lib.load().unwrap();
    let tabs = &saved.model().workspaces[0].tabs;
    assert!(tab_needs_you_in(&tabs[0], &states, &connection));
    assert!(
        !tab_needs_you_in(&tabs[1], &states, &connection),
        "same-name session on another tmux server must not propagate profile attention"
    );
    assert!(tab_needs_you_in(&tabs[2], &states, &connection));

    states.insert("helper".to_owned(), AgentState::Working);
    assert!(!tab_needs_you_in(&tabs[0], &states, &connection));

    // attachment_state enforces the bound profile's server.
    let mut browser = Browser {
        layout: Some(crate::library::WindowLayout::new(saved)),
        ..Default::default()
    };
    let space = browser.layout.as_ref().unwrap().model().workspaces[0].clone();
    assert!(browser.workspace_profiles.bind(&space, connection));

    let same = Attachment {
        remote_profile: None,
        session: "helper".into(),
        source_socket: Some(socket_str),
    };
    let foreign = Attachment {
        remote_profile: None,
        session: "helper".into(),
        source_socket: Some("/tmp/foreign-tmux.sock".into()),
    };
    assert_eq!(
        browser.attachment_state(&same, Some(&states)),
        Some(AgentState::Working)
    );
    assert_eq!(browser.attachment_state(&foreign, Some(&states)), None);
    // A remote pane shows another profile's agent, whatever its name.
    let remote = Attachment {
        remote_profile: Some("profile-b".into()),
        session: "helper".into(),
        source_socket: None,
    };
    assert_eq!(browser.attachment_state(&remote, Some(&states)), None);
    assert_eq!(browser.attachment_state(&same, None), None);
}

#[gpui::test]
fn discard_save_clears_retained_queued_reorder(cx: &mut gpui::TestAppContext) {
    let (harness, mut vcx) = crate::desktop::tests::BrowserHarness::start(
        None,
        true,
        agent_interface_roster::Snapshot::default(),
        cx,
    );
    harness
        .window
        .update(&mut vcx, |browser, _, cx| {
            let space = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .workspace()
                .unwrap();
            let reorder = Reorder::Pin {
                origin: browser.selected_navigation_origin(),
                workspace: space.id.clone(),
                tab: space.tabs[0].id.clone(),
            };
            browser.saving = true;
            assert!(browser.reorder_proposal(reorder).is_none());
            browser.saving = false;
            assert!(browser.finish_queued_reorder(None).is_none());
            assert!(browser.queued_reorder.is_some());
            browser.save_failed = true;
            browser.discard_save(cx);
            assert!(browser.queued_reorder.is_none());
            assert!(!browser.save_failed);
        })
        .unwrap();
    harness.close(&mut vcx);
}
