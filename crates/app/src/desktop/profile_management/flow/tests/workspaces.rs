//! New profile's screens belong to one workspace: the one it was opened from,
//! then the one made for its profile.

use super::*;
use crate::desktop::tests::{BrowserHarness, FakeCore};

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
