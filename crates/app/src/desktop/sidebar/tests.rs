//! Unit tests for the navigation panel.

use super::{reorder_tab_proposal, tab_needs_you_in, tab_row};

#[test]
fn a_tab_row_counts_the_line_under_the_pinned_tabs() {
    let mut model = agent_interface_core::Layout::initial("/tmp".into());
    for _ in 0..2 {
        model.add_tab(None, "/tmp".into(), true);
    }
    let rows = |model: &agent_interface_core::Layout| {
        let tabs = &model.workspace().unwrap().tabs;
        (0..tabs.len())
            .map(|index| tab_row(tabs, index))
            .collect::<Vec<_>>()
    };
    assert_eq!(rows(&model), [1, 2, 3]);
    let ids: Vec<String> = model
        .workspace()
        .unwrap()
        .tabs
        .iter()
        .map(|tab| tab.id.clone())
        .collect();
    assert!(model.set_tab_pinned(&ids[0], true));
    assert_eq!(rows(&model), [0, 2, 3]);
    assert!(model.set_tab_pinned(&ids[1], true));
    assert!(model.set_tab_pinned(&ids[2], true));
    assert_eq!(rows(&model), [0, 1, 2]);
}

#[test]
fn tab_needs_you_in_respects_socket_and_agent_state() {
    use crate::desktop::components::AgentState;
    use agent_interface_core::{Attachment, Direction, Leaf, Node, Tab};
    use std::collections::HashMap;
    use std::path::Path;

    let leaf = |id: &str, session: &str, socket: Option<&str>| {
        Node::Leaf(Leaf {
            id: id.into(),
            attachment: Some(Attachment {
                remote_profile: None,
                session: session.into(),
                source_socket: socket.map(str::to_owned),
            }),
            cwd: None,
            empty: false,
            view: None,
        })
    };
    let mut states = HashMap::new();
    states.insert("waiter".into(), AgentState::NeedsYou);
    states.insert("worker".into(), AgentState::Working);

    let socket = Path::new("/tmp/profile-a/tmux.sock");
    let matching = Tab {
        id: "t1".into(),
        name: "T1".into(),
        focus: "p1".into(),
        expanded: false,
        pinned: false,
        tree: Node::Split {
            id: "s1".into(),
            direction: Direction::Right,
            ratio: 0.5,
            first: Box::new(leaf("p1", "worker", None)),
            second: Box::new(leaf("p2", "waiter", Some("/tmp/profile-a/tmux.sock"))),
        },
    };
    assert!(tab_needs_you_in(&matching, &states, socket));

    // Same agent name on another tmux server does not match.
    let other_socket = Tab {
        tree: leaf("p3", "waiter", Some("/tmp/other/tmux.sock")),
        ..matching.clone()
    };
    assert!(!tab_needs_you_in(&other_socket, &states, socket));

    // Working agent alone does not need attention.
    let calm = Tab {
        tree: leaf("p4", "worker", None),
        ..matching
    };
    assert!(!tab_needs_you_in(&calm, &states, socket));
}

#[test]
fn dragging_tabs_reorders_in_both_directions_without_changing_selection() {
    let directory = tempfile::tempdir().unwrap();
    drop(agent_interface_store::Store::open_or_create(directory.path()).unwrap());
    let mut store = agent_interface_store::Store::open_existing_writable(directory.path()).unwrap();
    let mut base = store.load().unwrap();
    let mut model = base.model().clone();
    for name in ["First", "Second", "Third"] {
        model.add_tab(Some(name.into()), "/work".into(), true);
    }
    assert!(!store.save(&mut base, &model).unwrap().conflict);
    let layout = crate::library::WindowLayout::new(store.load().unwrap());
    let space = model.workspace().unwrap();
    let (first, second, third) = (&space.tabs[0].id, &space.tabs[1].id, &space.tabs[2].id);
    let (mut base, down) = reorder_tab_proposal(&layout, &space.id, first, third, true).unwrap();
    assert_eq!(
        down.workspace()
            .unwrap()
            .tabs
            .iter()
            .map(|tab| &tab.id)
            .collect::<Vec<_>>(),
        [second, third, first]
    );
    assert_eq!(down.workspace().unwrap().selected, space.selected);
    assert!(!store.save(&mut base, &down).unwrap().conflict);
    let layout = crate::library::WindowLayout::new(store.load().unwrap());
    let (_, up) = reorder_tab_proposal(&layout, &space.id, first, second, false).unwrap();
    assert_eq!(up.workspace().unwrap().tabs, space.tabs);
    assert_eq!(up.workspace().unwrap().selected, space.selected);
    assert!(reorder_tab_proposal(&layout, &space.id, "removed", second, false).is_none());
    assert!(reorder_tab_proposal(&layout, "other-workspace", first, third, false).is_none());
    assert!(reorder_tab_proposal(&layout, &space.id, first, "removed", false).is_none());
    // Third is already just before First: dropping it there changes nothing.
    assert!(reorder_tab_proposal(&layout, &space.id, third, first, false).is_none());
}

#[test]
fn the_pin_line_and_the_pin_boundary_pin_and_unpin() {
    let directory = tempfile::tempdir().unwrap();
    drop(agent_interface_store::Store::open_or_create(directory.path()).unwrap());
    let mut store = agent_interface_store::Store::open_existing_writable(directory.path()).unwrap();
    let mut base = store.load().unwrap();
    let mut model = base.model().clone();
    for name in ["First", "Second", "Third"] {
        model.add_tab(Some(name.into()), "/work".into(), true);
    }
    let ids: Vec<String> = model
        .workspace()
        .unwrap()
        .tabs
        .iter()
        .map(|tab| tab.id.clone())
        .collect();
    assert!(model.set_tab_pinned(&ids[0], true));
    assert!(!store.save(&mut base, &model).unwrap().conflict);
    let layout = crate::library::WindowLayout::new(store.load().unwrap());
    let space = model.workspace().unwrap().id.clone();
    let order = |model: &agent_interface_core::Layout| {
        model
            .workspace()
            .unwrap()
            .tabs
            .iter()
            .map(|tab| (tab.id.as_str().to_owned(), tab.pinned))
            .collect::<Vec<_>>()
    };
    let tab = |index: usize, pinned: bool| (ids[index].clone(), pinned);
    // On the line, an unpinned tab joins the pinned ones and a pinned one
    // leaves them.
    let (_, pinned) = super::pin_tab_proposal(&layout, &space, &ids[2]).unwrap();
    assert_eq!(order(&pinned), [tab(0, true), tab(2, true), tab(1, false)]);
    let (_, unpinned) = super::pin_tab_proposal(&layout, &space, &ids[0]).unwrap();
    assert_eq!(
        order(&unpinned),
        [tab(0, false), tab(1, false), tab(2, false)]
    );
    // Dropped just after the last pinned tab, the first unpinned tab keeps
    // its place and is pinned.
    let (_, repinned) = reorder_tab_proposal(&layout, &space, &ids[1], &ids[0], true).unwrap();
    assert_eq!(
        order(&repinned),
        [tab(0, true), tab(1, true), tab(2, false)]
    );
}

use super::{Reorder, click_ends_drag, landing_at, reorder_workspace_proposal, tab_row_draggable};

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

#[test]
fn after_a_drag_only_a_mouse_release_is_held_back_and_keys_still_activate() {
    let at = gpui::point(gpui::px(20.), gpui::px(20.));
    let mouse = gpui::ClickEvent::Mouse(gpui::MouseClickEvent {
        down: gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: at,
            modifiers: gpui::Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        },
        up: gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: at,
            modifiers: gpui::Modifiers::none(),
            click_count: 1,
        },
    });
    let bounds = gpui::Bounds::new(at, gpui::size(gpui::px(40.), gpui::px(30.)));
    let enter = gpui::ClickEvent::Keyboard(gpui::KeyboardClickEvent {
        button: gpui::KeyboardButton::Enter,
        bounds,
    });
    let space = gpui::ClickEvent::Keyboard(gpui::KeyboardClickEvent {
        button: gpui::KeyboardButton::Space,
        bounds,
    });
    assert!(click_ends_drag(true, &mouse));
    assert!(!click_ends_drag(false, &mouse));
    for key in [&enter, &space] {
        assert!(!click_ends_drag(true, key));
        assert!(!click_ends_drag(false, key));
    }
}

#[test]
fn a_dragged_tab_shows_a_landing_only_among_its_own_workspaces_tabs() {
    let directory = library(&[("Work", &["First", "Second"]), ("Other", &["Third"])]);
    let mut browser = super::Browser {
        layout: Some(crate::library::WindowLayout::new(
            store(directory.path()).load().unwrap(),
        )),
        directory: Some(directory.path().to_owned()),
        ..Default::default()
    };
    let model = browser.layout.as_ref().unwrap().model().clone();
    let (work, other) = (&model.workspaces[0], &model.workspaces[1]);
    let first = work.tabs[0].id.clone();
    let origin = browser.selected_navigation_origin();
    assert!(browser.tab_drag_lands_here(origin.as_ref(), &work.id, &first));
    assert!(!browser.tab_drag_lands_here(origin.as_ref(), &work.id, "removed"));
    assert!(browser.workspace_exists(&other.id));
    assert!(!browser.workspace_exists("removed"));
    // Switched to another workspace mid-drag: its tabs show no landing.
    browser
        .layout
        .as_mut()
        .unwrap()
        .model_mut()
        .choose_workspace(&other.id);
    assert!(!browser.tab_drag_lands_here(origin.as_ref(), &work.id, &first));
}

#[test]
fn a_running_save_leaves_tab_rows_draggable() {
    assert!(tab_row_draggable(false, false));
    assert!(!tab_row_draggable(true, false));
    assert!(!tab_row_draggable(false, true));
}

#[test]
fn a_drop_lands_after_an_item_past_its_middle_and_only_where_its_list_shows_it() {
    let bounds = gpui::Bounds::new(
        gpui::point(gpui::px(10.), gpui::px(100.)),
        gpui::size(gpui::px(40.), gpui::px(30.)),
    );
    let list = gpui::Bounds::new(
        gpui::point(gpui::px(0.), gpui::px(0.)),
        gpui::size(gpui::px(200.), gpui::px(400.)),
    );
    let at = |x: f32, y: f32| gpui::point(gpui::px(x), gpui::px(y));
    assert_eq!(landing_at(bounds, list, at(45., 105.), false), Some(false));
    assert_eq!(landing_at(bounds, list, at(15., 125.), false), Some(true));
    assert_eq!(landing_at(bounds, list, at(15., 125.), true), Some(false));
    assert_eq!(landing_at(bounds, list, at(45., 105.), true), Some(true));
    assert_eq!(landing_at(bounds, list, at(5., 105.), false), None);
    // The row's top is scrolled under the section header: no landing there.
    let scrolled = gpui::Bounds::new(
        gpui::point(gpui::px(0.), gpui::px(110.)),
        gpui::size(gpui::px(200.), gpui::px(290.)),
    );
    assert_eq!(landing_at(bounds, scrolled, at(15., 105.), false), None);
    assert_eq!(
        landing_at(bounds, scrolled, at(15., 125.), false),
        Some(true)
    );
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
