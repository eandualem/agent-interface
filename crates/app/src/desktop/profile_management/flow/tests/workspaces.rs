//! New profile's screens belong to one workspace: the one it was opened from,
//! then the one made for its profile.

use super::*;
use crate::desktop::{
    settings_profiles::Origin,
    tests::{BrowserHarness, FakeCore, FakeReply},
    workspace_profiles::Route,
};

/// New profile once it made its profile: the guide, in the second workspace.
struct Guide {
    server: FakeCore,
    harness: BrowserHarness,
    vcx: gpui::VisualTestContext,
    flow: Entity<Flow>,
    _dir: tempfile::TempDir,
}

impl Guide {
    fn open(label: &str, cx: &mut gpui::TestAppContext) -> Self {
        Self::open_after(label, |_, _| {}, cx)
    }

    /// [`Self::open`], with `meanwhile` done before the profile is made.
    fn open_after(
        label: &str,
        meanwhile: impl FnOnce(&BrowserHarness, &mut gpui::VisualTestContext),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        let mut guide = Self::begin(label, meanwhile, cx);
        guide.saved();
        assert_eq!(guide.here(), (true, true));
        guide
    }

    /// The profile is asked for, and its workspace is not saved yet.
    fn begin(
        label: &str,
        meanwhile: impl FnOnce(&BrowserHarness, &mut gpui::VisualTestContext),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let server = FakeCore::start(label);
        let tmux = server.connection().tmux_socket().to_path_buf();
        let mut entry = server.identity_json();
        entry["state"] = "serving".into();
        entry["socket"] = serde_json::json!(tmux.parent().unwrap().join("api.sock"));
        entry["tmux_socket"] = serde_json::json!(tmux);
        entry["credential_reference"] = serde_json::json!({"type": "socket"});
        entry["accounts"] = "own".into();
        let client = flow_cli(&root, &entry, Some(&entry));
        let beside = format!("{label}-beside");
        let (harness, mut vcx) = BrowserHarness::start(Some(&beside), true, Default::default(), cx);
        let flow = harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                window.activate_window();
                browser.profile_client = Some(Ok(client));
                browser.open_profile_flow(String::new(), window, cx);
                browser.profile_flow.as_ref().unwrap().0.clone()
            })
            .unwrap();
        settle(&mut vcx);
        // Whatever Git says on the computer that runs this.
        flow.update(&mut vcx, |flow, _| {
            flow.git.computer = Some(Default::default());
            flow.git.open = false;
        });
        vcx.simulate_input("Staging");
        meanwhile(&harness, &mut vcx);
        vcx.simulate_keystrokes("enter");
        Self {
            server,
            harness,
            vcx,
            flow,
            _dir: dir,
        }
    }

    fn saved(&mut self) {
        settle(&mut self.vcx);
        self.harness.wait_for_save(&mut self.vcx);
        settle(&mut self.vcx);
    }

    /// Whether the guide is shown, and whether it has the keys.
    fn here(&mut self) -> (bool, bool) {
        let flow = &self.flow;
        self.vcx.update(|window, cx| {
            let flow = flow.read(cx);
            assert!(flow.screen == Screen::Guide);
            (flow.shown.get(), flow.has_keys(window, cx))
        })
    }

    /// The workspace shown is `name` on `profile`, with its own content: it
    /// has no tab yet, and offers its first one.
    fn assert_beside(&mut self, name: &str, profile: &str) {
        assert_eq!(self.here(), (false, false));
        self.harness
            .window
            .read_with(&self.vcx, |browser, _| {
                let model = browser.layout.as_ref().unwrap().model();
                let space = model.workspace().unwrap();
                assert_eq!(space.name, name);
                assert_eq!(space.profile_id.as_deref(), Some(profile));
                assert!(browser.draft.is_some());
            })
            .unwrap();
    }

    fn close(mut self) {
        self.harness.close(&mut self.vcx);
    }
}

/// Another workspace on the same profile shows its own content.
#[gpui::test]
fn the_guide_covers_the_workspace_it_made_and_no_other_of_its_profile(
    cx: &mut gpui::TestAppContext,
) {
    let mut guide = Guide::open("flow-own", cx);
    let profile = guide.server.profile_id().to_owned();
    // Chosen in the profile picker, the profile gets a second workspace.
    let (item, connection) = (
        guide.server.profile().item().clone(),
        guide.server.connection(),
    );
    guide
        .harness
        .window
        .update(&mut guide.vcx, |browser, _, cx| {
            browser.bind_workspace(item, connection, "Second", cx);
        })
        .unwrap();
    guide.saved();
    guide.assert_beside("Second", &profile);
    press_workspace(2, &mut guide.vcx);
    assert_eq!(guide.here(), (true, true));
    press_workspace(3, &mut guide.vcx);
    guide.assert_beside("Second", &profile);
    guide.close();
}

/// The save of its workspace meets another window's change to the same name,
/// and drops the workspace: it is made again, under another ID.
#[gpui::test]
fn the_guide_shows_in_the_workspace_made_again_after_a_conflict(cx: &mut gpui::TestAppContext) {
    let guide = Guide::open_after(
        "flow-conflict",
        |harness, cx| {
            let path = harness.dir.path();
            let mut store = agent_interface_store::Store::open_existing_writable(path).unwrap();
            let mut base = store.load().unwrap();
            let mut model = base.model().clone();
            model.workspaces[0].name = "Theirs".into();
            assert!(!store.save(&mut base, &model).unwrap().conflict);
            harness
                .window
                .update(cx, |browser, _, _| {
                    let model = browser.layout.as_mut().unwrap().model_mut();
                    model.workspaces[0].name = "Ours".into();
                })
                .unwrap();
        },
        cx,
    );
    // It is shown and has the keys, as `open_after` checks.
    let spaces = guide.harness.reload_model().workspaces;
    assert_eq!(spaces.len(), 2);
    assert_eq!(spaces[0].name, "Theirs", "the saves did not conflict");
    guide.close();
}

/// The workspace made for the profile can't be saved, and the person discards
/// that: New profile goes on in one that is there.
#[gpui::test]
fn the_guide_is_in_reach_once_the_save_of_its_workspace_is_discarded(
    cx: &mut gpui::TestAppContext,
) {
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};
    let writable = |library: &Path, mode| {
        fs::set_permissions(library.join("layouts.db"), fs::Permissions::from_mode(mode)).unwrap();
    };
    let mut guide = Guide::begin(
        "flow-discarded",
        |harness, _| writable(harness.dir.path(), 0o400),
        cx,
    );
    guide
        .harness
        .wait_until(&mut guide.vcx, |browser| browser.save_failed);
    writable(guide.harness.dir.path(), 0o600);
    guide
        .harness
        .window
        .update(&mut guide.vcx, |browser, _, cx| browser.discard_save(cx))
        .unwrap();
    guide.saved();
    let (shown, _) = guide.here();
    assert!(shown, "New profile is drawn in no workspace");
    guide.close();
}

/// Change profile puts another profile into the workspace, which keeps its ID.
#[gpui::test]
fn the_guide_goes_once_its_workspace_is_on_another_profile(cx: &mut gpui::TestAppContext) {
    let mut guide = Guide::open("flow-rebound", cx);
    let other = guide.harness.server.as_ref().unwrap().connection();
    let profile = other.identity().profile_id.clone();
    let name = guide
        .harness
        .window
        .update(&mut guide.vcx, |browser, window, cx| {
            let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
            let selected = proposed.selected.clone();
            let mut spaces = proposed.workspaces.iter_mut();
            let space = spaces.find(|space| space.id == selected).unwrap();
            space.profile_id = Some(profile.clone());
            let name = space.name.clone();
            browser.save_edit((base, proposed), window, cx);
            name
        })
        .unwrap();
    guide.saved();
    guide
        .harness
        .window
        .update(&mut guide.vcx, |browser, _, cx| {
            let space = browser.layout.as_ref().unwrap().model().workspace();
            let space = space.unwrap().clone();
            browser.workspace_profiles.bind(&space, other);
            cx.notify();
        })
        .unwrap();
    settle(&mut guide.vcx);
    guide.assert_beside(&name, &profile);
    guide.close();
}

/// New profile opened in an empty second workspace, with a name typed, once
/// `delete` deleted that workspace.
fn goes_on_once_its_workspace_is_deleted(
    label: &str,
    delete: impl FnOnce(&BrowserHarness, &str, &mut gpui::VisualTestContext),
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let client = noop_cli(&root);
    let (harness, mut vcx, flow) = beside_a_workspace(
        label,
        false,
        |window, cx| {
            let git = (String::new(), String::new());
            Flow::for_test(client, Some(root), String::new(), None, git, window, cx)
        },
        cx,
    );
    let cx = &mut vcx;
    cx.simulate_input("Tea");
    let home = flow.read_with(cx, |flow, _| flow.home.clone()).unwrap();
    delete(&harness, &home, cx);
    harness.wait_until(cx, |browser| {
        let model = browser.layout.as_ref().unwrap().model();
        !browser.saving && model.workspaces.iter().all(|space| space.id != home)
    });
    settle(cx);
    assert!(
        flow.read_with(cx, |flow, _| flow.shown.get()),
        "what was typed is out of sight"
    );
    cx.simulate_input("m");
    let name = flow.read_with(cx, |flow, cx| flow.name.read(cx).value().to_owned());
    assert_eq!(name, "Team");
    harness.close(&mut vcx);
}

#[gpui::test]
fn new_profile_goes_on_in_another_workspace_once_its_own_is_deleted(cx: &mut gpui::TestAppContext) {
    goes_on_once_its_workspace_is_deleted(
        "flow-home-deleted",
        |harness, home, cx| {
            // The one left is empty too: no pane of it asks for the keys.
            harness
                .window
                .update(cx, |browser, _, cx| {
                    let model = browser.layout.as_mut().unwrap().model_mut();
                    let left = &mut model.workspaces[0];
                    left.tabs.clear();
                    left.selected.clear();
                    left.profile_id = None;
                    browser.save(cx);
                })
                .unwrap();
            harness.wait_for_save(cx);
            settle(cx);
            harness
                .window
                .update(cx, |browser, window, cx| {
                    let origin = browser.selected_navigation_origin();
                    browser.delete_workspace(home, origin.as_ref(), window, cx);
                    assert!(browser.saving);
                })
                .unwrap();
        },
        cx,
    );
}

#[gpui::test]
fn new_profile_goes_on_once_another_window_deleted_its_workspace(cx: &mut gpui::TestAppContext) {
    goes_on_once_its_workspace_is_deleted(
        "flow-home-deleted-elsewhere",
        |harness, home, _| {
            let mut store =
                agent_interface_store::Store::open_existing_writable(harness.dir.path()).unwrap();
            let mut base = store.load().unwrap();
            let mut model = base.model().clone();
            model.selected = home.to_owned();
            assert!(model.delete_workspace());
            assert!(!store.save(&mut base, &model).unwrap().conflict);
        },
        cx,
    );
}

/// Settings removed the profile it made: its screens go, and the workspace
/// keeps its tabs without a profile.
#[gpui::test]
fn the_guide_goes_with_its_profile_once_that_is_removed(cx: &mut gpui::TestAppContext) {
    use crate::desktop::workspace_profiles::profile_removed;
    let mut guide = Guide::open("flow-removed", cx);
    let profile = guide.server.profile_id().to_owned();
    gpui::TestAppContext::update(&guide.vcx, |cx| profile_removed("another", cx));
    guide.saved();
    assert_eq!(guide.here(), (true, true));
    gpui::TestAppContext::update(&guide.vcx, |cx| profile_removed(&profile, cx));
    guide.saved();
    let open = guide
        .harness
        .window
        .read_with(&guide.vcx, |browser, _| browser.profile_flow.is_some());
    assert!(!open.unwrap());
    let spaces = guide.harness.reload_model().workspaces;
    assert_eq!(spaces.len(), 2);
    assert!(
        spaces
            .iter()
            .all(|s| s.profile_id.as_deref() != Some(&profile))
    );
    guide.close();
}

/// A window on one profile, whose only workspace has no tab.
fn without_tabs(
    label: &str,
    root: &std::path::Path,
    cx: &mut gpui::TestAppContext,
) -> (BrowserHarness, gpui::VisualTestContext) {
    let (harness, mut vcx) = BrowserHarness::start(Some(label), true, Default::default(), cx);
    let server = harness.server.as_ref().unwrap();
    let tmux = server.connection().tmux_socket().to_path_buf();
    let mut entry = server.identity_json();
    entry["state"] = "serving".into();
    entry["socket"] = serde_json::json!(server.socket_path());
    entry["tmux_socket"] = serde_json::json!(tmux);
    entry["credential_reference"] = serde_json::json!({"type": "socket"});
    entry["accounts"] = "own".into();
    let client = flow_cli(root, &entry, None);
    harness
        .window
        .update(&mut vcx, |browser, window, cx| {
            window.activate_window();
            browser.profile_client = Some(Ok(client));
            let space = &mut browser.layout.as_mut().unwrap().model_mut().workspaces[0];
            space.tabs.clear();
            space.selected.clear();
            browser.save(cx);
        })
        .unwrap();
    harness.wait_for_save(&mut vcx);
    settle(&mut vcx);
    (harness, vcx)
}

/// The roster lists `agents`, on a computer that is the profile's Home or not.
fn listed(harness: &BrowserHarness, agents: serde_json::Value, home: bool) {
    let origin = harness.server.as_ref().unwrap().identity_json();
    let mut machine = origin["machine"].clone();
    machine["home"] = home.into();
    machine["state"] = "online".into();
    let machines = serde_json::json!({ "machines": [machine] });
    let mut snapshot = agent_interface_roster::Snapshot::default();
    snapshot.update(
        serde_json::json!({ "items": agents })
            .to_string()
            .as_bytes(),
    );
    snapshot.update_machines(Some(machines.to_string().as_bytes()));
    assert!(snapshot.error.is_none() && snapshot.machines_read);
    harness.agents.as_ref().unwrap().update(snapshot);
}

fn start_button(cx: &mut gpui::VisualTestContext) -> Option<gpui::Bounds<gpui::Pixels>> {
    settle(cx);
    cx.debug_bounds("start-orchestrator")
}

/// Press it, and wait for the guide it opens, which is not `before`.
fn press_start(
    harness: &BrowserHarness,
    before: Option<&Entity<Flow>>,
    cx: &mut gpui::VisualTestContext,
) -> Entity<Flow> {
    let button = start_button(cx).expect("no way to start the orchestrator");
    press_at(button.center(), harness, before, cx)
}

fn press_at(
    button: gpui::Point<gpui::Pixels>,
    harness: &BrowserHarness,
    before: Option<&Entity<Flow>>,
    cx: &mut gpui::VisualTestContext,
) -> Entity<Flow> {
    cx.simulate_click(button, gpui::Modifiers::none());
    harness.wait_until(cx, |browser| {
        let open = browser.profile_flow.as_ref();
        open.is_some_and(|(flow, _)| Some(flow) != before)
    });
    settle(cx);
    harness
        .window
        .read_with(cx, |browser, _| {
            browser.profile_flow.as_ref().unwrap().0.clone()
        })
        .unwrap()
}

/// Another workspace on the same profile, which is chosen. It has no tab.
fn second_workspace(harness: &BrowserHarness, cx: &mut gpui::VisualTestContext) {
    harness
        .window
        .update(cx, |browser, _, cx| {
            let model = browser.layout.as_mut().unwrap().model_mut();
            let profile = model.workspaces[0].profile_id.clone();
            model.add_workspace("Second".into());
            model.workspaces[1].profile_id = profile;
            let space = model.workspaces[1].clone();
            let connection = harness.server.as_ref().unwrap().connection();
            let agents = harness.agents.clone().unwrap();
            browser
                .workspace_rosters
                .insert(space.id.clone(), (connection.connection_key(), agents));
            assert!(browser.workspace_profiles.bind(&space, connection));
            // As where the app makes one: a guide no longer drawn hears no key.
            browser.reset_focus = true;
            browser.save(cx);
        })
        .unwrap();
    harness.wait_for_save(cx);
}

fn window_model(
    harness: &BrowserHarness,
    cx: &mut gpui::VisualTestContext,
) -> agent_interface_model::Layout {
    let model = harness.window.read_with(cx, |browser, _| {
        browser.layout.as_ref().unwrap().model().clone()
    });
    model.unwrap()
}

/// The guide's agent is up: what the window has once its tab is there.
fn agent_is_up(
    flow: &Entity<Flow>,
    harness: &BrowserHarness,
    cx: &mut gpui::VisualTestContext,
) -> agent_interface_model::Layout {
    flow.update(cx, |flow, cx| {
        let profile_id = flow.connected_profile().unwrap().to_owned();
        cx.emit(Event::Open(Open::Agent {
            profile_id,
            name: "orchestrator".into(),
        }));
    });
    harness.wait_until(cx, |browser| {
        let model = browser.layout.as_ref().unwrap().model();
        !browser.saving && model.workspaces.iter().any(|space| !space.tabs.is_empty())
    });
    window_model(harness, cx)
}

/// Skip for now ends where the person began: nothing was made meanwhile.
#[gpui::test]
fn a_workspace_without_tabs_starts_the_orchestrator_while_its_profile_has_no_agent(
    cx: &mut gpui::TestAppContext,
) {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (harness, mut vcx) = without_tabs("flow-orchestrator", &root, cx);
    let cx = &mut vcx;
    assert!(start_button(cx).is_none(), "the agents were not read yet");
    let mut failed = agent_interface_roster::Snapshot::default();
    failed.unavailable();
    harness.agents.as_ref().unwrap().update(failed);
    assert!(start_button(cx).is_none(), "the agents could not be read");
    let stopped = json!([{"name": "worker", "state": "offline"}]);
    listed(&harness, stopped, true);
    assert!(start_button(cx).is_none(), "an agent that stopped is one");
    listed(&harness, json!([]), false);
    assert!(start_button(cx).is_none(), "its Home is another computer");
    listed(&harness, json!([]), true);

    let flow = press_start(&harness, None, cx);
    cx.update(|window, cx| {
        flow.update(cx, |flow, cx| {
            assert!(flow.screen == Screen::Guide && flow.shown.get());
            assert!(flow.has_keys(window, cx));
            let title = flow.parts(window, cx).title;
            assert_eq!(title.as_ref(), "Start your orchestrator");
        });
    });
    assert_eq!(harness.reload_model().workspaces.len(), 1);

    let skip = cx.debug_bounds("setup-choice-back").expect("Skip for now");
    cx.simulate_click(skip.center(), gpui::Modifiers::none());
    settle(cx);
    harness.wait_for_save(cx);
    assert!(
        start_button(cx).is_some(),
        "the person is back at the button"
    );
    harness
        .window
        .read_with(cx, |browser, _| {
            assert!(browser.profile_flow.is_none());
            assert!(browser.terminals.is_empty(), "a terminal was opened");
            assert_eq!(browser.new_panes.len(), 1);
        })
        .unwrap();
    let spaces = harness.reload_model().workspaces;
    assert!(spaces.len() == 1 && spaces[0].tabs.is_empty());
    harness.close(&mut vcx);
}

/// What is typed in New profile, left open in another workspace, is not lost.
#[gpui::test]
fn starting_the_orchestrator_goes_to_new_profile_left_open(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (harness, mut vcx) = without_tabs("flow-left-open", &root, cx);
    let cx = &mut vcx;
    let flow = harness
        .window
        .update(cx, |browser, window, cx| {
            let model = browser.layout.as_mut().unwrap().model_mut();
            model.add_workspace("Second".into());
            browser.save(cx);
            browser.open_profile_flow(String::new(), window, cx);
            browser.profile_flow.as_ref().unwrap().0.clone()
        })
        .unwrap();
    harness.wait_for_save(cx);
    settle(cx);
    cx.simulate_input("Tea");
    press_workspace(1, cx);
    listed(&harness, serde_json::json!([]), true);
    let button = start_button(cx).expect("no way to start the orchestrator");

    cx.simulate_click(button.center(), gpui::Modifiers::none());
    settle(cx);
    assert!(flow.read_with(cx, |flow, _| flow.shown.get()));
    cx.simulate_input("m");
    let name = flow.read_with(cx, |flow, cx| flow.name.read(cx).value().to_owned());
    assert_eq!(name, "Team");
    harness.close(&mut vcx);
}

/// A guide whose workspace is gone shows nowhere, and doesn't hold the button.
#[gpui::test]
fn the_orchestrator_starts_again_once_the_workspace_of_its_guide_is_deleted(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (harness, mut vcx) = without_tabs("flow-guide-gone", &root, cx);
    let cx = &mut vcx;
    listed(&harness, serde_json::json!([]), true);
    let first = press_start(&harness, None, cx);
    // The profile's second workspace is chosen, and the guide's deleted.
    second_workspace(&harness, cx);
    press_workspace(1, cx);
    assert!(first.read_with(cx, |flow, _| flow.shown.get()));
    harness
        .window
        .update(cx, |browser, window, cx| {
            let home = browser.layout.as_ref().unwrap().model().selected.clone();
            let origin = browser.selected_navigation_origin();
            browser.delete_workspace(&home, origin.as_ref(), window, cx);
        })
        .unwrap();
    harness.wait_for_save(cx);
    let second = press_start(&harness, Some(&first), cx);
    assert!(second.read_with(cx, |flow, _| flow.shown.get()));
    harness.close(&mut vcx);
}

/// The profile's first workspace is not where the person asked for it.
#[gpui::test]
fn the_orchestrator_opens_in_the_workspace_it_was_started_from(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (harness, mut vcx) = without_tabs("flow-orchestrator-place", &root, cx);
    let cx = &mut vcx;
    second_workspace(&harness, cx);
    listed(&harness, serde_json::json!([]), true);
    let flow = press_start(&harness, None, cx);
    leave_and_return(&flow, false, cx);
    let before = window_model(&harness, cx);
    assert_eq!(before.selected, before.workspaces[1].id);

    let after = agent_is_up(&flow, &harness, cx);
    let tabs = |space: usize| -> Vec<_> {
        let tabs = after.workspaces[space].tabs.iter();
        tabs.map(|tab| tab.name.clone()).collect()
    };
    assert_eq!(tabs(1), ["orchestrator"], "where the button was pressed");
    assert_eq!(after.selected, before.selected);
    assert_eq!(after.workspaces.len(), 2);
    assert!(tabs(0).is_empty());
    harness.close(&mut vcx);
}

/// Open Settings › Profiles on the page of the window's profile, wait for its
/// button and bring it into sight.
fn start_button_in_settings(
    harness: &BrowserHarness,
    cx: &mut gpui::VisualTestContext,
) -> gpui::Point<gpui::Pixels> {
    let server = harness.server.as_ref().unwrap();
    let mut machine = server.identity_json()["machine"].clone();
    machine["home"] = true.into();
    machine["state"] = "online".into();
    server.route(
        "GET",
        "/api/status/services",
        FakeReply::ok(serde_json::json!({ "machines": [machine] })),
    );
    let profile = server.profile_id().to_owned();
    let origin = cx.read(Origin::capture);
    let settings = harness
        .window
        .update(cx, |browser, window, cx| {
            let Some(Ok(client)) = browser.profile_client.clone() else {
                panic!("the window has no client");
            };
            browser.open_settings(origin, window, cx);
            let settings = browser.settings.as_ref().unwrap().0.clone();
            let profiles = settings.update(cx, |settings, cx| {
                settings.open_profiles_with_client(client, cx)
            });
            profiles.update(cx, |profiles, cx| {
                profiles.open_for_test(Some(profile), window, cx);
            });
            settings
        })
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let button = loop {
        if let Some(button) = start_button(cx) {
            break button;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no way to start the orchestrator in Settings"
        );
        std::thread::yield_now();
    };
    let card = settings.read_with(cx, |settings, _| settings.drawn().unwrap());
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: card.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), card.center().y - button.center().y)),
        ..Default::default()
    });
    let button = start_button(cx).unwrap();
    assert!(card.contains(&button.center()), "{button:?} in {card:?}");
    button.center()
}

/// The person is in another workspace, and the profile has two.
#[gpui::test]
fn settings_starts_the_orchestrator_in_the_profiles_first_workspace(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (harness, mut vcx) = without_tabs("flow-settings", &root, cx);
    let cx = &mut vcx;
    second_workspace(&harness, cx);
    harness
        .window
        .update(cx, |browser, _, cx| {
            let model = browser.layout.as_mut().unwrap().model_mut();
            model.add_workspace("Elsewhere".into());
            browser.save(cx);
        })
        .unwrap();
    harness.wait_for_save(cx);

    let button = start_button_in_settings(&harness, cx);
    let flow = press_at(button, &harness, None, cx);
    let model = harness.reload_model();
    assert_eq!(model.workspaces.len(), 3, "a workspace was made");
    harness
        .window
        .update(cx, |browser, window, cx| {
            assert!(browser.settings.is_none());
            let shown = &browser.layout.as_ref().unwrap().model().selected;
            assert_eq!(shown, &model.workspaces[0].id);
            let flow = flow.read(cx);
            assert!(flow.screen == Screen::Guide && flow.shown.get());
            assert!(flow.has_keys(window, cx));
            // Its agent opens there too.
            assert_eq!(flow.own.as_ref(), Some(shown));
        })
        .unwrap();
    harness.close(&mut vcx);
}

/// No workspace is made for it before there is an agent to show in one.
#[gpui::test]
fn settings_starts_the_orchestrator_of_a_profile_without_a_workspace(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (harness, mut vcx) = without_tabs("flow-settings-none", &root, cx);
    let cx = &mut vcx;
    harness
        .window
        .update(cx, |browser, _, cx| {
            let model = browser.layout.as_mut().unwrap().model_mut();
            model.workspaces[0].profile_id = None;
            browser.save(cx);
        })
        .unwrap();
    harness.wait_for_save(cx);

    let button = start_button_in_settings(&harness, cx);
    let flow = press_at(button, &harness, None, cx);
    let profile = harness.server.as_ref().unwrap().profile_id();
    flow.read_with(cx, |flow, _| {
        assert!(flow.screen == Screen::Guide && flow.shown.get());
        assert_eq!(flow.connected_profile(), Some(profile));
        assert!(flow.own.is_none());
    });
    let model = harness.reload_model();
    assert!(model.workspaces.len() == 1 && model.workspaces[0].profile_id.is_none());

    let after = agent_is_up(&flow, &harness, cx);
    assert_eq!(after.workspaces.len(), 2);
    let (left, made) = (&after.workspaces[0], &after.workspaces[1]);
    assert_eq!(made.profile_id.as_deref(), Some(profile));
    assert_eq!(after.selected, made.id);
    assert_eq!(made.tabs.len(), 1);
    assert_eq!(made.tabs[0].name, "orchestrator");
    assert!(left.profile_id.is_none() && left.tabs.is_empty());
    harness.close(&mut vcx);
}

/// A workspace that could not reach its profile waits to be asked again. The
/// started agent opens there, so the button asks.
#[gpui::test]
fn settings_connects_the_workspace_it_starts_the_orchestrator_in(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (harness, mut vcx) = without_tabs("flow-settings-failed", &root, cx);
    let cx = &mut vcx;
    let space = harness.reload_model().workspaces[0].clone();
    let shown = root.join("show.json");
    let served = std::fs::read(&shown).unwrap();
    std::fs::write(&shown, "").unwrap();
    harness
        .window
        .update(cx, |browser, _, cx| {
            browser.workspace_profiles.retry(&space);
            cx.notify();
        })
        .unwrap();
    harness.wait_until(cx, |browser| {
        browser.workspace_profiles.failure(&space).is_some()
    });
    // The service is up again.
    std::fs::write(&shown, served).unwrap();

    let button = start_button_in_settings(&harness, cx);
    let flow = press_at(button, &harness, None, cx);
    assert!(flow.read_with(cx, |flow, _| flow.shown.get()));
    harness
        .window
        .read_with(cx, |browser, _| {
            let route = browser.workspace_profiles.route(&space);
            assert!(
                matches!(route, Route::Bound(_)),
                "the workspace is still unavailable"
            );
        })
        .unwrap();
    harness.close(&mut vcx);
}
