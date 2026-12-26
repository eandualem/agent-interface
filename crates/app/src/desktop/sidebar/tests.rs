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
    let (mut base, proposed) = pin_tab_proposal(&layout, &ws_id, &tab_ids[0], true).unwrap();
    assert!(!lib.save(&mut base, &proposed).unwrap().conflict);
    let layout = crate::library::WindowLayout::new(lib.load().unwrap());
    let tabs = &layout.model().workspace().unwrap().tabs;
    assert!(tabs[0].pinned && !tabs[1].pinned && !tabs[2].pinned);

    // Dropping an unpinned tab onto a pinned tab pins it; dropping onto itself or another
    // workspace yields None.
    assert!(reorder_tab_proposal(&layout, &ws_id, &tab_ids[1], &tab_ids[1], false).is_none());
    assert!(reorder_tab_proposal(&layout, &other_ws, &tab_ids[1], &tab_ids[0], false).is_none());
    assert!(pin_tab_proposal(&layout, &other_ws, &tab_ids[0], false).is_none());
    // Already pinned, as another window may have left it before a queued drop.
    assert!(pin_tab_proposal(&layout, &ws_id, &tab_ids[0], true).is_none());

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

    // Unpinning via pin_tab_proposal.
    let (_, proposed) = pin_tab_proposal(&layout, &ws_id, &tab_ids[0], false).unwrap();
    let unpinned = proposed
        .workspace()
        .unwrap()
        .tabs
        .iter()
        .find(|t| t.id == tab_ids[0])
        .unwrap();
    assert!(!unpinned.pinned);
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
                pinned: true,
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

#[test]
fn a_tab_layout_picture_keeps_its_split_ratios_and_no_cell_too_thin_to_see() {
    use agent_interface_model::{Direction, Leaf, Node};
    let pane = || Box::new(Node::Leaf(Leaf::new("/work".into(), true)));
    let split = |direction, ratio, first, second| Node::Split {
        id: String::new(),
        direction,
        ratio,
        first,
        second,
    };
    // Halves side by side, the right one split so its lower pane would be
    // a single pixel high.
    let tree = split(
        Direction::Right,
        0.5,
        pane(),
        Box::new(split(Direction::Below, 0.875, pane(), pane())),
    );
    let cells: Vec<_> = super::layout_cells(&tree, (20.0, 14.0), 1.5, 2.5)
        .into_iter()
        .map(|cell| (cell.x, cell.y, cell.w, cell.h))
        .collect();
    assert_eq!(
        cells,
        [
            (0.0, 0.0, 9.25, 14.0),
            (10.75, 0.0, 9.25, 11.5),
            (10.75, 11.5, 9.25, 2.5),
        ]
    );
}

/// A bound workspace's window, tall enough for all of the panel, with
/// `count` tabs, the first selected and the one at `needing`, if any,
/// showing an agent that waits on the person, and `agents` more idle agents
/// listed beside it; saved, so drops apply.
fn tabs_and_agents(
    count: usize,
    needing: Option<usize>,
    agents: usize,
    cx: &mut gpui::TestAppContext,
) -> (
    crate::desktop::tests::BrowserHarness,
    gpui::VisualTestContext,
) {
    let mut snapshot = agent_interface_roster::Snapshot::default();
    snapshot
        .states
        .insert("helper".into(), "waiting_for_human".into());
    for agent in 0..agents {
        snapshot
            .states
            .insert(format!("agent-{agent:02}"), "idle".into());
    }
    let (harness, mut vcx) =
        crate::desktop::tests::BrowserHarness::start(Some("tabs"), true, snapshot, cx);
    vcx.simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(1200.0)));
    harness
        .window
        .update(&mut vcx, |browser, _, cx| {
            let model = browser.layout.as_mut().unwrap().model_mut();
            let first = model.tab().unwrap().id.clone();
            for index in 1..count {
                assert!(model.add_tab(Some(format!("Tab {index}")), "/work".into(), true));
                if needing == Some(index) {
                    assert!(model.attach(Some(agent_interface_model::Attachment {
                        remote_profile: None,
                        session: "helper".into(),
                        source_socket: None,
                    })));
                }
            }
            assert!(model.choose_tab(&first));
            browser.save(cx);
        })
        .unwrap();
    harness.wait_for_save(&mut vcx);
    vcx.refresh().unwrap();
    (harness, vcx)
}

/// Whether `row` is wholly within `sight`, to half a pixel.
fn wholly_in(row: gpui::Bounds<gpui::Pixels>, sight: gpui::Bounds<gpui::Pixels>) -> bool {
    let slack = gpui::px(0.5);
    row.top() >= sight.top() - slack && row.bottom() <= sight.bottom() + slack
}

/// The unpinned tabs wholly in sight, by their place among the unpinned ones.
fn loose_in_sight(browser: &super::Browser) -> Vec<usize> {
    let list = &browser.tabs_scroll;
    let sight = list.bounds();
    (0..)
        .map_while(|row| list.bounds_for_item(row))
        .enumerate()
        .filter(|(_, row)| wholly_in(*row + list.offset(), sight))
        .map(|(row, _)| row)
        .collect()
}

/// The unpinned tabs wholly in sight in the harness's window.
fn in_sight(
    harness: &crate::desktop::tests::BrowserHarness,
    vcx: &mut gpui::VisualTestContext,
) -> Vec<usize> {
    harness
        .window
        .read_with(vcx, |browser, _| loose_in_sight(browser))
        .unwrap()
}

/// Press the button that shows the tab that needs you; it is gone after.
fn show_needing(vcx: &mut gpui::VisualTestContext) {
    let button = vcx
        .debug_bounds("show-tab-needing-you")
        .expect("the tab that needs you is pointed to");
    vcx.simulate_click(button.center(), gpui::Modifiers::none());
    settle(vcx);
    assert!(vcx.debug_bounds("show-tab-needing-you").is_none());
}

/// Scroll the unpinned tabs so row `row` is at the top, `by` further down,
/// or, with no row, to their end.
fn scroll_loose(
    harness: &crate::desktop::tests::BrowserHarness,
    vcx: &mut gpui::VisualTestContext,
    row: Option<usize>,
    by: f32,
) {
    harness
        .window
        .update(vcx, |browser, _, cx| {
            let list = &browser.tabs_scroll;
            let top = match row {
                Some(row) => {
                    list.bounds_for_item(row).unwrap().top()
                        - list.bounds_for_item(0).unwrap().top()
                        + gpui::px(by)
                }
                None => list.max_offset().y,
            };
            list.set_offset(gpui::point(gpui::px(0.0), -top));
            cx.notify();
        })
        .unwrap();
    settle(vcx);
}

/// Where tab `index` of the current workspace is drawn, whichever list
/// holds it.
fn tab_center(browser: &super::Browser, index: usize) -> gpui::Point<gpui::Pixels> {
    let space = browser
        .layout
        .as_ref()
        .unwrap()
        .model()
        .workspace()
        .unwrap();
    let (list, row) = browser.tab_row(&space.tabs, index);
    (list.bounds_for_item(row).unwrap() + list.offset()).center()
}

/// Pin the current workspace's tabs in `tabs`, and draw the panel again,
/// as the app does.
fn pin_tabs(
    harness: &crate::desktop::tests::BrowserHarness,
    vcx: &mut gpui::VisualTestContext,
    tabs: std::ops::Range<usize>,
) {
    harness
        .window
        .update(vcx, |browser, _, cx| {
            let model = browser.layout.as_mut().unwrap().model_mut();
            let ids: Vec<String> = model.workspace().unwrap().tabs[tabs]
                .iter()
                .map(|tab| tab.id.clone())
                .collect();
            for id in ids {
                assert!(model.set_tab_pinned(&id, true));
            }
            cx.notify();
        })
        .unwrap();
}

/// Draw, then run what the panel asked for after that frame, and draw
/// what it changed.
fn settle(vcx: &mut gpui::VisualTestContext) {
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    vcx.run_until_parked();
    vcx.refresh().unwrap();
}

#[gpui::test]
fn twelve_tabs_are_in_sight_and_one_that_needs_you_is_brought_back_from_below_or_above(
    cx: &mut gpui::TestAppContext,
) {
    let (harness, mut vcx) = tabs_and_agents(30, Some(16), 0, cx);
    assert_eq!(in_sight(&harness, &mut vcx), (0..12).collect::<Vec<_>>());
    // Below the twelve: shown at their foot, without choosing it.
    show_needing(&mut vcx);
    assert_eq!(in_sight(&harness, &mut vcx), (5..17).collect::<Vec<_>>());
    harness
        .window
        .read_with(&vcx, |browser, _| {
            assert!(browser.draft.is_none());
            let model = browser.layout.as_ref().unwrap().model();
            assert_eq!(model.tab().unwrap().name, "First");
        })
        .unwrap();
    // Half a row past it, so it is cut at the top: shown whole again.
    scroll_loose(&harness, &mut vcx, Some(16), 15.0);
    assert!(!in_sight(&harness, &mut vcx).contains(&16));
    show_needing(&mut vcx);
    assert_eq!(in_sight(&harness, &mut vcx).first(), Some(&16));
    // Scrolled past it to the end: shown at the top.
    scroll_loose(&harness, &mut vcx, None, 0.0);
    assert_eq!(in_sight(&harness, &mut vcx), (18..30).collect::<Vec<_>>());
    show_needing(&mut vcx);
    assert_eq!(in_sight(&harness, &mut vcx), (16..28).collect::<Vec<_>>());
    // Three pinned stay in their well, and nine more are in sight.
    pin_tabs(&harness, &mut vcx, 1..4);
    settle(&mut vcx);
    assert_eq!(in_sight(&harness, &mut vcx).len(), 9);
    // Scrolled to the end of the rest, the pinned ones are still in sight.
    scroll_loose(&harness, &mut vcx, None, 0.0);
    harness
        .window
        .read_with(&vcx, |browser, _| {
            let pins = &browser.pins_scroll;
            let (well, list) = (pins.bounds(), browser.tabs_scroll.bounds());
            assert!(well.bottom() <= list.top());
            for row in 0..3 {
                let row = pins.bounds_for_item(row).unwrap() + pins.offset();
                assert!(row.top() >= well.top() && row.bottom() <= well.bottom());
            }
        })
        .unwrap();
    harness.close(&mut vcx);
}

#[gpui::test]
fn in_a_short_window_the_tab_that_needs_you_is_still_brought_back_and_pins_scroll(
    cx: &mut gpui::TestAppContext,
) {
    let (harness, mut vcx) = tabs_and_agents(30, Some(16), 0, cx);
    vcx.simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(480.0)));
    settle(&mut vcx);
    let shown = in_sight(&harness, &mut vcx);
    assert!(
        shown.len() < 10,
        "fewer rows than the panel's twelve: {shown:?}"
    );
    show_needing(&mut vcx);
    assert_eq!(in_sight(&harness, &mut vcx).last(), Some(&16));
    // Within twelve rows of the top, yet below the short list's foot.
    scroll_loose(&harness, &mut vcx, Some(6), 0.0);
    assert!(!in_sight(&harness, &mut vcx).contains(&16));
    show_needing(&mut vcx);
    assert_eq!(in_sight(&harness, &mut vcx).last(), Some(&16));
    // Scrolled past it to the end: shown at the top.
    scroll_loose(&harness, &mut vcx, None, 0.0);
    show_needing(&mut vcx);
    assert_eq!(in_sight(&harness, &mut vcx).first(), Some(&16));
    // Twelve pinned: their well shrinks and scrolls, above the rest.
    pin_tabs(&harness, &mut vcx, 1..13);
    settle(&mut vcx);
    harness
        .window
        .read_with(&vcx, |browser, _| {
            let (pins, list) = (&browser.pins_scroll, &browser.tabs_scroll);
            assert!(pins.max_offset().y > gpui::px(0.0));
            assert!(pins.bounds().bottom() <= list.bounds().top());
            assert!(list.bounds().bottom() <= gpui::px(480.0));
        })
        .unwrap();
    assert!(!in_sight(&harness, &mut vcx).is_empty());
    harness.close(&mut vcx);
}

#[gpui::test]
fn a_tab_that_needs_you_is_pointed_to_as_soon_as_its_workspace_is_shown(
    cx: &mut gpui::TestAppContext,
) {
    // Thirty tabs here, the last needing you; twelve in another workspace,
    // so the list keeps the same height and offset across the switch.
    let (harness, mut vcx) = tabs_and_agents(30, Some(29), 0, cx);
    let here = harness
        .window
        .update(&mut vcx, |browser, _, cx| {
            let model = browser.layout.as_mut().unwrap().model_mut();
            let here = model.workspace().unwrap().id.clone();
            model.add_workspace("Other".into());
            for index in 0..12 {
                assert!(model.add_tab(Some(format!("Other {index}")), "/work".into(), true));
            }
            let first = model.workspace().unwrap().tabs[0].id.clone();
            assert!(model.choose_tab(&first));
            browser.save(cx);
            here
        })
        .unwrap();
    harness.wait_for_save(&mut vcx);
    settle(&mut vcx);
    assert!(vcx.debug_bounds("show-tab-needing-you").is_none());
    // Switched, and drawn as the app draws: once for the switch, then only
    // as the panel asks after the next frame.
    harness
        .window
        .update(&mut vcx, |browser, _, cx| {
            let model = browser.layout.as_mut().unwrap().model_mut();
            assert!(model.choose_workspace(&here));
            cx.notify();
        })
        .unwrap();
    vcx.run_until_parked();
    harness
        .window
        .read_with(&vcx, |browser, _| {
            assert!(browser.tabs_scroll.bounds_for_item(29).is_some());
        })
        .unwrap();
    vcx.update(|window, cx| window.simulate_next_frame(cx));
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("show-tab-needing-you").is_some());
    harness.close(&mut vcx);
}

/// The agents' rows wholly in sight in their list, by their place in it.
fn agents_in_sight(browser: &super::Browser) -> Vec<usize> {
    let row = gpui::px(crate::desktop::design::tokens().size.row);
    let sight = browser.agents_viewport_bounds();
    let rows: Vec<_> = match (&browser.agents_list, browser.agents_list_virtual) {
        // A row scrolled out of sight above has no bounds.
        (Some(list), true) => (0..list.item_count())
            .filter_map(|ix| list.bounds_for_item(ix).map(|bounds| (ix, bounds)))
            .collect(),
        _ => (0..)
            .map_while(|ix| browser.agents_scroll.bounds_for_item(ix))
            .map(|bounds| bounds + browser.agents_scroll.offset())
            .enumerate()
            .collect(),
    };
    rows.into_iter()
        // A row's hairline below it is no part of it.
        .filter(|(_, bounds)| {
            let row = gpui::Bounds::new(bounds.origin, gpui::size(bounds.size.width, row));
            wholly_in(row, sight)
        })
        .map(|(ix, _)| ix)
        .collect()
}

#[gpui::test]
fn seven_agents_are_in_sight_then_the_list_scrolls(cx: &mut gpui::TestAppContext) {
    let (harness, mut vcx) = tabs_and_agents(1, None, 11, cx);
    settle(&mut vcx);
    let in_sight = |vcx: &mut gpui::VisualTestContext| {
        harness
            .window
            .read_with(vcx, |browser, _| agents_in_sight(browser))
            .unwrap()
    };
    assert_eq!(in_sight(&mut vcx), (0..7).collect::<Vec<_>>());
    // The wheel over the list takes it to its end, as far as a person can:
    // turned twice, since the list measures its last row only once the
    // first turn has brought it near.
    let list = harness
        .window
        .read_with(&vcx, |browser, _| browser.agents_viewport_bounds())
        .unwrap();
    for _ in 0..2 {
        vcx.simulate_event(gpui::ScrollWheelEvent {
            position: list.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-1000.0))),
            ..Default::default()
        });
        settle(&mut vcx);
    }
    assert_eq!(in_sight(&mut vcx), (5..12).collect::<Vec<_>>());
    harness.close(&mut vcx);
}

#[gpui::test]
fn the_agents_panel_shows_the_whole_core_outage_notice(cx: &mut gpui::TestAppContext) {
    use crate::desktop::{design::tokens, settings, tests::BrowserHarness};
    let (mut harness, mut vcx) =
        BrowserHarness::start(Some("lost-core"), true, Default::default(), cx);
    // Let the window start a real roster on the connection whose server just left.
    drop(harness.server.take());
    harness
        .window
        .update(&mut vcx, |browser, _, cx| {
            browser.workspace_rosters.clear();
            cx.notify();
        })
        .unwrap();
    harness.wait_until(&mut vcx, |browser| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.not_answering())
    });
    let size = &tokens().size;
    vcx.simulate_resize(gpui::size(gpui::px(640.), gpui::px(420.)));
    for width in [size.panel_width, size.panel_min] {
        // Notify once as a drag does. The panel must request its own redraw
        // after measuring the notice at the new width.
        harness
            .window
            .update(&mut vcx, |_, _, cx| {
                settings::set_sidebar_width(width as u32);
                cx.notify();
            })
            .unwrap();
        vcx.run_until_parked();
        for _ in 0..3 {
            vcx.update(|window, cx| window.simulate_next_frame(cx));
            vcx.run_until_parked();
        }
        let (line, list) = harness
            .window
            .read_with(&vcx, |browser, _| {
                let line = browser
                    .agents_scroll
                    .bounds_for_item(0)
                    .expect("the notice");
                (line, browser.agents_viewport_bounds())
            })
            .unwrap();
        assert_eq!(list.size.width, gpui::px(width));
        assert!(wholly_in(line, list), "{line:?} cut by {list:?}");
        assert!(line.left() >= list.left() && line.right() <= list.right());
        assert!(
            line.size.height > gpui::px(size.row),
            "notice on one line at {width}: {line:?}"
        );
    }
    // At the minimum width the heading must still say which list is missing.
    #[cfg(debug_assertions)]
    {
        let label = vcx.debug_bounds("section-label-AGENTS").unwrap();
        let needed = vcx.update(|window, _| {
            let t = tokens();
            let mut run = window.text_style().to_run("AGENTS".len());
            run.font.family = t.font.ui.clone().into();
            run.font.weight = t.text.label.weight();
            window
                .text_system()
                .shape_line("AGENTS".into(), t.text.label.size(), &[run], None)
                .width
        });
        assert!(label.size.width >= needed, "{label:?} needs {needed:?}");
    }
    harness.close(&mut vcx);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn the_note_drag_heading_fits_without_moving_the_agents(cx: &mut gpui::TestAppContext) {
    use crate::desktop::design::tokens;
    use gpui::{Window, div, prelude::*, px};

    struct Panel;
    impl Render for Panel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let t = tokens();
            div()
                .w(px(t.size.panel_min))
                .flex()
                .flex_col()
                .font_family(t.font.ui.clone())
                .child(
                    super::agents::note_heading(false)
                        .border(px(t.size.focus_ring))
                        .debug_selector(|| "note-heading".into()),
                )
        }
    }

    let t = tokens();
    let height = px(t.space.s28);
    let border = px(t.size.focus_ring);
    let (_, vcx) = cx.add_window_view(|_, _| Panel);
    vcx.run_until_parked();
    let heading = vcx.debug_bounds("note-heading").unwrap();
    let label = vcx.debug_bounds("section-label-DROP ON AN AGENT").unwrap();
    assert_eq!(heading.size.height, height, "{heading:?} {label:?}");
    assert_eq!(
        label.size.height,
        px(2. * t.space.s12),
        "{heading:?} {label:?}"
    );
    assert!(
        label.top() >= heading.top() + border && label.bottom() <= heading.bottom() - border,
        "{heading:?} {label:?}"
    );
    assert!(
        label.left() >= heading.left() + border && label.right() <= heading.right() - border,
        "{heading:?} {label:?}"
    );
}

/// What Core says of the tmux on this computer stands whole over the agents, and
/// takes no row of theirs. It is gone once Core no longer says it, and while Core
/// cannot be read.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn what_core_says_of_tmux_stands_over_the_agents(cx: &mut gpui::TestAppContext) {
    let (harness, mut vcx) = tabs_and_agents(1, None, 11, cx);
    let agents = harness.agents.clone().unwrap();
    let mut shows = |said: Option<&str>, height: f32| {
        agents.set_tmux_mismatch(said.map(str::to_owned));
        vcx.simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(height)));
        // Once drawn, it is known how tall it is, and the panel is drawn again.
        for _ in 0..3 {
            settle(&mut vcx);
        }
        let line = vcx.debug_bounds("tmux-mismatch");
        let list = harness.window.read_with(&vcx, |browser, _| {
            (browser.agents_viewport_bounds(), agents_in_sight(browser))
        });
        let (list, rows) = list.unwrap();
        assert!(line.is_none_or(|line| line.bottom() <= list.top()));
        assert!(list.bottom() <= gpui::px(height));
        (line.map(|line| line.size.height), rows.len())
    };
    let one = "The tmux server here is of another version.";
    let long = [one; 4].join(" ");
    assert_eq!(shows(None, 1200.0), (None, 7));
    let (short, rows) = shows(Some(one), 1200.0);
    assert_eq!(rows, 7);
    let (tall, rows) = shows(Some(&long), 1200.0);
    assert_eq!(rows, 7);
    assert!(tall > short && short.is_some(), "{short:?}, {tall:?}");
    let (line, rows) = shows(Some(&long), 480.0);
    assert_eq!(line, tall, "whole in a short panel too");
    assert!((1..7).contains(&rows), "{rows}");
    assert_eq!(shows(None, 1200.0), (None, 7));

    agents.set_tmux_mismatch(Some(one.into()));
    let mut unread = agent_interface_roster::Snapshot::default();
    unread.unavailable();
    agents.update(unread);
    settle(&mut vcx);
    settle(&mut vcx);
    assert!(vcx.debug_bounds("tmux-mismatch").is_none());
    harness.close(&mut vcx);
}

#[gpui::test]
fn in_a_short_panel_the_unpinned_tabs_give_way_first_and_nothing_overlaps(
    cx: &mut gpui::TestAppContext,
) {
    let (harness, mut vcx) = tabs_and_agents(21, None, 11, cx);
    // Three pinned.
    pin_tabs(&harness, &mut vcx, 1..4);
    // How far each height has given way: the rest of the tabs, then the
    // agents too, then the pinned tabs too.
    for (height, given) in [(700.0, 1), (480.0, 2), (400.0, 3)] {
        vcx.simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(height)));
        settle(&mut vcx);
        harness
            .window
            .read_with(&vcx, |browser, _| {
                let (pins, loose) = (&browser.pins_scroll, &browser.tabs_scroll);
                let agents = browser.agents_viewport_bounds();
                // The pinned well, the rest, New tab and the agents, in order.
                assert!(pins.bounds().bottom() <= loose.bounds().top(), "{height}");
                assert!(loose.bounds().bottom() <= agents.top(), "{height}");
                assert!(agents.bottom() <= gpui::px(height), "{height}");
                let (agents, loose) = (agents_in_sight(browser), loose_in_sight(browser));
                assert!(!agents.is_empty(), "{height}");
                // First the rest of the tabs give way while all seven agents
                // stay in sight, then the agents, with the rest at their
                // least, two rows; last, the pinned ones.
                if given == 1 {
                    assert_eq!(agents.len(), 7, "{height}");
                    assert!((3..9).contains(&loose.len()), "{height}: {loose:?}");
                } else {
                    assert!(agents.len() < 7, "{height}: {agents:?}");
                    assert_eq!(loose.len(), 2, "{height}");
                }
                assert_eq!(pins.max_offset().y > gpui::px(0.0), given == 3, "{height}");
            })
            .unwrap();
    }
    harness.close(&mut vcx);
}

#[gpui::test]
fn tabs_dragged_into_the_pinned_well_are_pinned_and_dragged_out_unpinned(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::{Modifiers, MouseButton, point, px};
    let (harness, mut vcx) = tabs_and_agents(4, None, 0, cx);
    let center = |vcx: &mut gpui::VisualTestContext, index: usize| {
        harness
            .window
            .read_with(vcx, |browser, _| tab_center(browser, index))
            .unwrap()
    };
    // Press on a tab, move far enough to drag it, then drop it where
    // `onto` finds once the drag shows.
    let drag =
        |vcx: &mut gpui::VisualTestContext,
         from: gpui::Point<gpui::Pixels>,
         onto: &dyn Fn(&mut gpui::VisualTestContext) -> gpui::Point<gpui::Pixels>| {
            vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
            vcx.simulate_mouse_move(
                from + point(px(0.0), px(6.0)),
                Some(MouseButton::Left),
                Modifiers::none(),
            );
            settle(vcx);
            let to = onto(vcx);
            vcx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
            settle(vcx);
            vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
            harness.wait_for_save(vcx);
            settle(vcx);
        };
    // The saved tabs, in order, and which are pinned.
    let saved = |expected: [(&str, bool); 4]| {
        let model = harness.reload_model();
        let tabs = &model.workspace().unwrap().tabs;
        let tabs: Vec<_> = tabs
            .iter()
            .map(|tab| (tab.name.as_str(), tab.pinned))
            .collect();
        assert_eq!(tabs, expected);
    };
    // With none pinned, an empty well takes the first.
    let from = center(&mut vcx, 2);
    drag(&mut vcx, from, &|vcx| {
        vcx.debug_bounds("pin-well")
            .expect("an empty well while a tab is dragged")
            .center()
    });
    saved([
        ("Tab 2", true),
        ("First", false),
        ("Tab 1", false),
        ("Tab 3", false),
    ]);
    // Onto a pinned tab: pinned beside it.
    let (from, to) = (center(&mut vcx, 3), center(&mut vcx, 0));
    drag(&mut vcx, from, &|_| to + point(px(0.0), px(8.0)));
    saved([
        ("Tab 2", true),
        ("Tab 3", true),
        ("First", false),
        ("Tab 1", false),
    ]);
    // A pinned tab dropped among the rest: unpinned there.
    let (from, to) = (center(&mut vcx, 0), center(&mut vcx, 3));
    drag(&mut vcx, from, &|_| to + point(px(0.0), px(8.0)));
    saved([
        ("Tab 3", true),
        ("First", false),
        ("Tab 1", false),
        ("Tab 2", false),
    ]);
    harness.close(&mut vcx);
}

/// As the panel narrows, an agent's row gives up its counts and then the end
/// of its name before anything of the machine it runs on.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_narrow_panel_keeps_the_machine_an_agent_runs_on(cx: &mut gpui::TestAppContext) {
    use agent_interface_roster::{AgentDetails, Background, Machine};
    let mut snapshot = agent_interface_roster::Snapshot::default();
    for (agent, machine) in [
        ("release-notes-and-changelog", "box-2"),
        ("ada", "linux-build-2"),
    ] {
        snapshot.states.insert(agent.into(), "busy".into());
        snapshot.details.insert(
            agent.into(),
            AgentDetails {
                machine: Some(Machine {
                    id: format!("machine-{machine}"),
                    name: machine.into(),
                }),
                background: Some(Background {
                    running: 2,
                    ..Background::default()
                }),
                ..AgentDetails::default()
            },
        );
    }
    let (harness, mut vcx) =
        crate::desktop::tests::BrowserHarness::start(Some("machines"), true, snapshot, cx);
    let mut tags = |panel: u32| {
        crate::desktop::settings::set_sidebar_width(panel);
        settle(&mut vcx);
        [
            "machine-agent-release-notes-and-changelog",
            "machine-agent-ada",
        ]
        .map(|tag| vcx.debug_bounds(tag).expect(tag).size.width)
    };
    let whole = tags(600);
    assert_eq!(tags(220), whole);
    harness.close(&mut vcx);
}

/// An agent's row under the pointer makes room for its options, which lie over
/// nothing of the machine it runs on, and has that room back afterwards.
#[cfg(debug_assertions)]
#[gpui::test]
fn an_agents_options_lie_over_nothing_of_its_machine(cx: &mut gpui::TestAppContext) {
    use crate::desktop::design::tokens;
    use agent_interface_roster::{AgentDetails, Machine, MachineState, ProfileMachine, Swarm};
    use gpui::{point, px};
    let machine = "linux-build-box-of-the-office";
    let mut snapshot = agent_interface_roster::Snapshot {
        machines: vec![ProfileMachine {
            id: "machine-away".into(),
            name: machine.into(),
            home: None,
            state: MachineState::Offline,
            joined_at: None,
            last_seen: None,
            version: None,
        }],
        machines_read: true,
        // Its member keeps the offline agent that started it in the list.
        swarms: vec![Swarm {
            name: "docs".into(),
            initiator: "lead".into(),
            members: vec!["writer".into()],
            integration: None,
        }],
        ..Default::default()
    };
    for (agent, state) in [
        ("away", "idle"),
        ("lead", "offline"),
        ("writer", "idle"),
        ("reviewer", "waiting_for_human"),
    ] {
        snapshot.states.insert(agent.into(), state.into());
        snapshot.details.insert(
            agent.into(),
            AgentDetails {
                machine: Some(Machine {
                    id: "machine-away".into(),
                    name: machine.into(),
                }),
                state_source: (state != "waiting_for_human").then(|| "stale".into()),
                ..AgentDetails::default()
            },
        );
    }
    let (harness, mut vcx) =
        crate::desktop::tests::BrowserHarness::start(Some("agent-options"), true, snapshot, cx);
    let (size, space) = (&tokens().size, &tokens().space);
    // What a row has after its words while the pointer is elsewhere: its
    // padding, and the chevron of one that folds.
    let plain = space.s10;
    let folds = space.s6 + (size.icon_button - space.s2) + space.s10;
    let rows = [
        (
            "agent-away",
            "agent-line-agent-away",
            "machine-agent-away",
            "agent-options-agent-away",
            plain,
        ),
        (
            "agent-lead",
            "agent-line-agent-lead",
            "machine-agent-lead",
            "agent-options-agent-lead",
            folds,
        ),
        (
            "agent-docs/writer",
            "agent-line-agent-docs/writer",
            "machine-agent-docs/writer",
            "agent-options-agent-docs/writer",
            plain,
        ),
    ];
    let elsewhere = point(px(1200.0), px(600.0));
    for panel in [size.panel_min, size.panel_width] {
        crate::desktop::settings::set_sidebar_width(panel as u32);
        for (row, line, tag, options, after) in rows {
            let mut to = |at| {
                vcx.simulate_mouse_move(at, None, gpui::Modifiers::none());
                settle(&mut vcx);
                [row, line, tag].map(|part| vcx.debug_bounds(part).expect(part))
            };
            let [row_at, line_at, tag_at] = to(elsewhere);
            assert_eq!(
                row_at.right() - line_at.right(),
                px(after),
                "{row} keeps room at {panel} without the pointer"
            );
            let [row_over, line_over, tag_over] = to(row_at.center());
            let options = vcx.debug_bounds(options).expect(options);
            // The line cuts off what runs past its end.
            let shown = tag_over.right().min(line_over.right());
            assert!(
                shown <= options.left(),
                "{row} at {panel}: {options:?} lies over its machine, shown to {shown:?}"
            );
            assert!(
                row_over.contains(&options.origin) && row_over.contains(&options.bottom_right()),
                "{row} at {panel}: {options:?} is not inside {row_over:?}"
            );
            vcx.simulate_mouse_move(elsewhere, None, gpui::Modifiers::none());
            settle(&mut vcx);
            assert_eq!(vcx.debug_bounds(tag), Some(tag_at), "{row} at {panel}");
        }
    }
    // The mark of an agent that needs the person stands before the line that
    // gives way, so it stays whole and in its place in the narrowest panel.
    crate::desktop::settings::set_sidebar_width(size.panel_min as u32);
    settle(&mut vcx);
    // So do the heading's words: AGENTS gives way to them.
    let words = vcx.debug_bounds("agents-1 need you").unwrap();
    assert!(
        words.right() <= px(size.panel_min - space.s8),
        "{words:?} is cut by the panel's edge"
    );
    let row = vcx.debug_bounds("agent-reviewer").unwrap();
    let mark = vcx
        .debug_bounds("agent-state-agent-reviewer-needs you")
        .unwrap();
    assert_eq!(mark.size.width, px(size.agent_symbol));
    assert!(row.contains(&mark.origin) && row.contains(&mark.bottom_right()));
    vcx.simulate_mouse_move(row.center(), None, gpui::Modifiers::none());
    settle(&mut vcx);
    let line = vcx.debug_bounds("agent-line-agent-reviewer").unwrap();
    let options = vcx.debug_bounds("agent-options-agent-reviewer").unwrap();
    assert!(line.right() <= options.left(), "its options are there");
    assert_eq!(
        vcx.debug_bounds("agent-state-agent-reviewer-needs you"),
        Some(mark)
    );
    harness.close(&mut vcx);
}

/// The options stay when a press on the row's own chevron takes the list past
/// seven rows or back, which draws it in another way under a still pointer.
#[cfg(debug_assertions)]
#[gpui::test]
fn an_agents_options_stay_when_its_chevron_takes_the_list_past_seven(
    cx: &mut gpui::TestAppContext,
) {
    use crate::desktop::design::tokens;
    use gpui::{Modifiers, point, px};
    let mut snapshot = agent_interface_roster::Snapshot {
        swarms: vec![agent_interface_roster::Swarm {
            name: "docs".into(),
            initiator: "lead".into(),
            members: vec!["writer".into()],
            integration: None,
        }],
        ..Default::default()
    };
    // The one at work comes first.
    snapshot.states.insert("lead".into(), "busy".into());
    snapshot.states.insert("writer".into(), "idle".into());
    for agent in 0..6 {
        snapshot
            .states
            .insert(format!("agent-{agent:02}"), "idle".into());
    }
    let (harness, mut vcx) =
        crate::desktop::tests::BrowserHarness::start(Some("agent-fold"), true, snapshot, cx);
    settle(&mut vcx);
    let (size, space) = (&tokens().size, &tokens().space);
    let row = vcx.debug_bounds("agent-lead").unwrap();
    let chevron = point(
        row.right() - px(space.s6 + (size.icon_button - space.s2) / 2.0),
        row.center().y,
    );
    vcx.simulate_mouse_move(chevron, None, Modifiers::none());
    settle(&mut vcx);
    // Nine rows with its swarm and member, seven without, and nine again.
    for long in [true, false, true] {
        let drawn = harness
            .window
            .read_with(&vcx, |browser, _| browser.agents_list_virtual)
            .unwrap();
        assert_eq!(drawn, long, "the chevron folds and opens");
        let row = vcx.debug_bounds("agent-lead").unwrap();
        assert!(row.contains(&chevron), "the row stays under the pointer");
        let line = vcx.debug_bounds("agent-line-agent-lead").unwrap();
        let options = vcx.debug_bounds("agent-options-agent-lead");
        assert!(
            options.is_some_and(|options| line.right() <= options.left()),
            "no options with the pointer on the row, long list {long}: {options:?}, {line:?}"
        );
        vcx.simulate_click(chevron, Modifiers::none());
        settle(&mut vcx);
    }
    harness.close(&mut vcx);
}

/// The options stay through their own press, also when the pointer moves a
/// little, or leaves the row and comes back, before it is let go. With so many
/// agents that the list draws only the rows in sight, as it does past seven.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_press_on_an_agents_options_that_moves_a_little_opens_its_menu(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    let mut snapshot = agent_interface_roster::Snapshot::default();
    // The one at work comes first.
    snapshot.states.insert("worker".into(), "busy".into());
    for agent in 0..8 {
        snapshot
            .states
            .insert(format!("agent-{agent:02}"), "idle".into());
    }
    let (harness, mut vcx) =
        crate::desktop::tests::BrowserHarness::start(Some("agent-menu"), true, snapshot, cx);
    settle(&mut vcx);
    let row = vcx.debug_bounds("agent-worker").unwrap().center();
    vcx.simulate_mouse_move(row, None, Modifiers::none());
    settle(&mut vcx);
    let at = vcx
        .debug_bounds("agent-options-agent-worker")
        .unwrap()
        .center();
    vcx.simulate_mouse_move(at, None, Modifiers::none());
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    let at = at + point(px(2.0), px(1.0));
    for to in [at, point(px(1200.0), px(600.0)), at] {
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        settle(&mut vcx);
    }
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    harness
        .window
        .read_with(&vcx, |browser, _| {
            assert!(browser.agents_list_virtual, "the list is the long one");
            let menu = browser.agent_menu.as_ref().expect("its menu is open");
            assert_eq!(menu.name, "worker");
        })
        .unwrap();
    harness.close(&mut vcx);
}

/// With nobody running, the panel says how many agents are offline, and leads to
/// Team, which lists them.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn an_empty_panel_says_how_many_agents_are_offline(cx: &mut gpui::TestAppContext) {
    use crate::desktop::{design::tokens, quick::Quick};
    use agent_interface_roster::Snapshot;
    let mut snapshot = Snapshot::default();
    // One of a swarm, and one that may run, as its machine is out of reach.
    snapshot.update(
        br#"{"items":[
            {"name":"worker","state":"offline"},
            {"name":"fix-coder","state":"offline","role":"swarm_member","tags":["swarm:fix"]},
            {"name":"far","state":"offline","machine":{"id":"other","name":"studio"}}
        ]}"#,
    );
    let machines =
        r#"{"machines":[{"id":"other","name":"studio","home":false,"state":"offline"}]}"#;
    snapshot.update_machines(Some(machines.as_bytes()));
    let (harness, mut vcx) =
        crate::desktop::tests::BrowserHarness::start(Some("all-offline"), true, snapshot, cx);
    let size = &tokens().size;
    for panel in [size.panel_width, size.panel_min] {
        crate::desktop::settings::set_sidebar_width(panel as u32);
        settle(&mut vcx);
        let count = vcx.debug_bounds("agents-offline-1").expect("one offline");
        let row = vcx.debug_bounds("agents-offline").unwrap();
        assert!(
            row.left() <= count.left() && count.right() <= row.right(),
            "at {panel}: {count:?} is cut by {row:?}"
        );
    }

    let row = vcx.debug_bounds("agents-offline").unwrap();
    vcx.simulate_click(row.center(), gpui::Modifiers::none());
    settle(&mut vcx);
    let open = harness.window.read_with(&vcx, |b, _| b.quick.open());
    assert_eq!(open.unwrap(), Some(Quick::Team));

    harness.agents.as_ref().unwrap().update(Snapshot {
        error: Some("Agents are unavailable"),
        ..Snapshot::default()
    });
    let window = harness.window;
    window.update(&mut vcx, |_, _, cx| cx.notify()).unwrap();
    settle(&mut vcx);
    assert!(vcx.debug_bounds("agents-offline").is_none(), "not read");
    harness.close(&mut vcx);
}
