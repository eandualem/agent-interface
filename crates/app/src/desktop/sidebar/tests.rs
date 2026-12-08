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

fn workspace_names(model: &agent_interface_core::Layout) -> Vec<&str> {
    model
        .workspaces
        .iter()
        .map(|space| space.name.as_str())
        .collect()
}

fn tab_names(model: &agent_interface_core::Layout) -> Vec<&str> {
    let space = model.workspace().unwrap();
    space.tabs.iter().map(|tab| tab.name.as_str()).collect()
}

/// Save `change` to the library as another save would, and return its result.
fn save_change(
    library: &mut agent_interface_store::Store,
    change: impl FnOnce(&mut agent_interface_core::Layout),
) -> agent_interface_store::Reconciliation {
    let mut base = library.load().unwrap();
    let mut changed = base.model().clone();
    change(&mut changed);
    library.save(&mut base, &changed).unwrap()
}

#[test]
fn a_drop_made_during_a_save_lands_after_it_unless_it_fails_conflicts_or_is_gone() {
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

    // A drop made during a save that fails is discarded.
    browser.saving = true;
    assert!(browser.reorder_proposal(drop(1, 0)).is_none());
    browser.saving = false;
    assert!(browser.finish_queued_reorder(None).is_none());
    assert!(browser.queued_reorder.is_none());
    // So is one made during a save that conflicts: the window's notice
    // that its edit was not saved stays, and no further save hides it.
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
