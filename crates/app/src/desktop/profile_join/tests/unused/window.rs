//! What a removal from Settings leaves behind it: the workspace that was on the
//! profile, and what the next start goes by.

use super::*;
use crate::desktop::{
    Browser,
    settings::Settings,
    settings_profiles::Origin,
    settings_window::SettingsWindow,
    tests::{BrowserHarness, FakeCore, FakeReply, write_test_script},
};
use agent_interface_model::Layout;
use gpui::TestAppContext;

/// A window whose workspace is on `profile-old`, which nobody used, with
/// Settings over it on the Join page. A join makes Core serve `team`.
struct Window {
    service: Service,
    harness: BrowserHarness,
    team: FakeCore,
    page: Entity<Pane>,
    /// The window Settings is over.
    host: gpui::WindowHandle<Browser>,
    client: Client,
    setup: tempfile::TempDir,
}

const REMOVE_OLD: &str = "DELETE /api/profiles/profile-old";

impl Window {
    fn open(cx: &mut TestAppContext) -> (Self, VisualTestContext) {
        Self::open_over(false, cx)
    }

    /// [`Self::open`], or with Settings over a `second` window on the library.
    fn open_over(second: bool, cx: &mut TestAppContext) -> (Self, VisualTestContext) {
        let service = Service::listing(Some(vec![unused(json!({"profile_id": "profile-old"}))]));
        service.removes([removed("profile-old")]);
        let team = FakeCore::start("team");
        let agents = FakeReply::ok(json!({ "items": [], "total": 0 }));
        team.route("GET", "/api/agents", agents);
        let setup = tempfile::tempdir().unwrap();
        let client = core(&team, setup.path()).with_core_dir(service.dir.path());
        let (harness, mut vcx) = BrowserHarness::start(Some("old"), true, Default::default(), cx);
        let source = harness.dir.path().join("tmux.sock");
        let mut host = harness.window;
        if second {
            let library = harness.dir.path().to_owned();
            let store = agent_interface_store::Store::open_existing_writable(&library).unwrap();
            let layout = crate::library::WindowLayout::new(store.load().unwrap());
            host = vcx.add_window(move |_, cx| {
                let mut browser = Browser {
                    layout: Some(layout),
                    directory: Some(library),
                    navigation: Some(cx.focus_handle()),
                    ..Default::default()
                };
                browser.start_reader(cx);
                browser
            });
            vcx = VisualTestContext::from_window(host.into(), &vcx);
        }
        host.update(&mut vcx, |browser, window, _| {
            window.activate_window();
            browser.source = Some(Ok(source));
            browser.profile_client = Some(Ok(client.clone()));
        })
        .unwrap();
        // Outside any update, or the window's own library can't be read.
        let origin = TestAppContext::update(&vcx, |cx| Origin::capture(cx));
        let settings = host
            .update(&mut vcx, |browser, window, cx| {
                browser.open_settings(origin, window, cx);
                browser.settings.as_ref().unwrap().0.clone()
            })
            .unwrap();
        let page = join_page(&settings, client.clone(), &mut vcx);
        let window = Self {
            service,
            harness,
            team,
            page,
            host,
            client,
            setup,
        };
        (window, vcx)
    }

    /// The removal, both presses.
    fn remove(&self, cx: &mut VisualTestContext) {
        click("join-unused", cx);
        click("join-unused-yes", cx);
        assert_eq!(self.service.asked(REMOVE_OLD), 1);
        self.saved(cx);
    }

    fn saved(&self, cx: &mut VisualTestContext) {
        settle(cx);
        self.harness.wait_for_save(cx);
        self.wait_for_host(cx, |browser| !browser.saving);
        settle(cx);
    }

    /// Wait until `check` holds in the window Settings is over.
    fn wait_for_host(&self, cx: &mut VisualTestContext, check: impl Fn(&Browser) -> bool) {
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while !self.host.read_with(cx, |b, _| check(b)).unwrap() {
            assert!(
                std::time::Instant::now() < end,
                "the window didn't get there"
            );
            settle(cx);
            std::thread::yield_now();
        }
    }

    /// Join by code in the page's own fields, then open the profile.
    fn join_and_open(&self, cx: &mut VisualTestContext) {
        self.join(cx);
        self.open_joined(cx);
    }

    fn join(&self, cx: &mut VisualTestContext) {
        click("join-code", cx);
        cx.simulate_input(&"e".repeat(400));
        cx.simulate_keystrokes("enter");
        settle(cx);
    }

    fn open_joined(&self, cx: &mut VisualTestContext) {
        click("join-open", cx);
        self.saved(cx);
    }

    fn change(&self, cx: &mut VisualTestContext, edit: impl FnOnce(&mut Layout)) {
        self.harness
            .window
            .update(cx, |browser: &mut Browser, _, cx| {
                let layout = browser.layout.as_ref().unwrap();
                let (base, mut proposed) = layout.save_snapshot();
                edit(&mut proposed);
                browser.pending_save = Some((base, proposed));
                browser.save(cx);
            })
            .unwrap();
        self.saved(cx);
    }
}

/// Core's command: it joins `team`, and shows it from then on.
fn core(team: &FakeCore, dir: &std::path::Path) -> Client {
    let mut entry = team.identity_json();
    entry["socket"] = json!(team.socket_path());
    entry["tmux_socket"] = json!(dir.join("team-tmux.sock"));
    entry["credential_reference"] = json!({"type": "socket"});
    entry["home"] = json!(false);
    let (_, mut joined) = joined_reply();
    joined["data"]["profile"] = entry.clone();
    entry["state"] = json!("serving");
    std::fs::write(dir.join("joined"), joined.to_string()).unwrap();
    std::fs::write(dir.join("shown"), entry.to_string()).unwrap();
    let script = format!(
        r#"#!/bin/sh
cd '{}' || exit 9
case "$1 $2" in
  'profiles list')
    if [ -e has-joined ]; then printf '{{"profiles":[%s]}}' "$(cat shown)"; else printf '{{"profiles":[]}}'; fi ;;
  'profiles show') [ "$5" = profile-team ] && [ ! -e away ] || exit 1; cat shown ;;
  'setup --file')
    id=$(sed 's/.*"request_id":"\([0-9a-f]*\)".*/\1/' "$3")
    : > has-joined
    sed "s/__REQ_ID__/$id/g" joined; echo
    ;;
  *) exit 1 ;;
esac
"#,
        dir.display()
    );
    let core = write_test_script(dir, "agent-interface", &script);
    Client::for_test(
        core,
        dir.to_path_buf(),
        vec![("PATH".into(), "/usr/bin:/bin".into())],
    )
}

/// Settings › Profiles › Join a profile, in `settings`.
fn join_page(
    settings: &Entity<SettingsWindow>,
    client: Client,
    cx: &mut VisualTestContext,
) -> Entity<Pane> {
    let profiles = settings.update(cx, |settings, cx| {
        settings.open_profiles_with_client(client, cx)
    });
    settle(cx);
    profiles.update_in(cx, |page, window, cx| page.start_join_for_test(window, cx));
    settle(cx);
    profiles.read_with(cx, |page, _| page.join_pane().expect("the join page"))
}

/// Settings as after a first run that made `profile-old`.
fn after_first_run() {
    Settings {
        setup_done: true,
        setup_core: true,
        setup_profile: Some("profile-old".into()),
        ..Settings::default()
    }
    .apply();
}

#[gpui::test]
fn a_removed_profiles_workspace_keeps_its_tabs_and_points_at_nothing(cx: &mut TestAppContext) {
    after_first_run();
    let (window, mut vcx) = Window::open(cx);
    let cx = &mut vcx;
    let before = window.harness.reload_model();
    assert!(before.workspaces[0].profile_id.is_some());
    window.remove(cx);
    let mut expected = before;
    expected.workspaces[0].profile_id = None;
    let after = window.harness.reload_model();
    assert_eq!(after.workspaces, expected.workspaces);
    // Another library than the default one never decides how the app starts.
    assert!(Settings::current().setup_core);
    window.harness.close(cx);
}

#[gpui::test]
fn a_removal_holds_settings_and_ends_right_without_its_page(cx: &mut TestAppContext) {
    let (window, mut vcx) = Window::open(cx);
    let cx = &mut vcx;
    let Window { harness, page, .. } = &window;
    harness
        .window
        .update(cx, |browser, _, cx| {
            // Sent, and nothing has answered yet: tasks run after this.
            page.update(cx, |page, cx| {
                page.ask_to_remove(cx);
                page.remove_unused(cx);
                assert!(page.under_way());
            });
            browser.dismiss_settings(cx);
            assert!(browser.settings.is_some(), "Close waits for its end");
            // Gone all the same, as when its window is closed.
            browser.settings = None;
        })
        .unwrap();
    window.saved(cx);
    assert_eq!(window.service.asked(REMOVE_OLD), 1);
    let after = window.harness.reload_model();
    assert!(after.workspaces[0].profile_id.is_none());
    window.harness.close(cx);
}

/// Another window saves at that moment, and the change is dropped with the
/// conflict: it is made again on the latest layout.
#[gpui::test]
fn a_conflict_does_not_leave_the_workspace_on_the_removed_profile(cx: &mut TestAppContext) {
    let (window, mut vcx) = Window::open(cx);
    let cx = &mut vcx;
    let library = window.harness.dir.path();
    let mut store = agent_interface_store::Store::open_existing_writable(library).unwrap();
    let mut base = store.load().unwrap();
    let mut theirs = base.model().clone();
    theirs.workspaces[0].name = "Theirs".into();
    assert!(!store.save(&mut base, &theirs).unwrap().conflict);
    drop(store);
    let handle = window.harness.window;
    handle
        .update(cx, |browser, _, _| {
            let model = browser.layout.as_mut().unwrap().model_mut();
            model.workspaces[0].name = "Ours".into();
        })
        .unwrap();
    window.remove(cx);
    window.harness.wait_until(cx, |browser| {
        browser.removed_profile.is_none() && !browser.saving
    });
    let after = window.harness.reload_model();
    assert_eq!(after.workspaces.len(), 1);
    let space = &after.workspaces[0];
    assert_eq!(space.name, "Theirs", "the saves did not conflict");
    assert!(space.profile_id.is_none());
    // The joined profile still finds it.
    window.join_and_open(cx);
    let after = window.harness.reload_model();
    assert_eq!(after.workspaces.len(), 1);
    assert!(after.workspaces[0].profile_id.is_some());
    window.harness.close(cx);
}

/// A save that fails is the person's to decide on: Discard doesn't bring it
/// back, and Retry carries it out.
#[gpui::test]
fn a_failed_save_of_it_waits_for_retry_or_discard(cx: &mut TestAppContext) {
    use std::{fs::Permissions, os::unix::fs::PermissionsExt};
    for retry in [true, false] {
        let (window, mut vcx) = Window::open(cx);
        let cx = &mut vcx;
        let library = window.harness.dir.path().to_owned();
        let allow = |folder, file| {
            let set = |path: &std::path::Path, mode| {
                std::fs::set_permissions(path, Permissions::from_mode(mode)).unwrap()
            };
            set(&library.join("layouts.db"), file);
            set(&library, folder);
        };
        allow(0o500, 0o400);
        window.remove(cx);
        let handle = window.harness.window;
        let failed = |cx: &mut VisualTestContext| {
            handle
                .read_with(cx, |browser, _| browser.save_failed)
                .unwrap()
        };
        assert!(failed(cx));
        if retry {
            allow(0o700, 0o600);
        }
        handle
            .update(cx, |browser, _, cx| {
                if retry {
                    browser.save(cx)
                } else {
                    browser.discard_save(cx)
                }
            })
            .unwrap();
        window.saved(cx);
        assert!(!failed(cx), "retry: {retry}");
        allow(0o700, 0o600);
        let after = window.harness.reload_model();
        assert_eq!(after.workspaces[0].profile_id.is_none(), retry);
        window.harness.close(cx);
    }
}

#[gpui::test]
fn the_default_librarys_window_checks_again_once_settings_closes(cx: &mut TestAppContext) {
    let (window, mut vcx) = Window::open(cx);
    let cx = &mut vcx;
    let library = window.harness.dir.path().to_owned();
    let handle = window.harness.window;
    // As the default library's window, which is not read or saved here.
    handle
        .update(cx, |browser, _, _| {
            (browser.directory, browser.layout) = (None, None);
        })
        .unwrap();
    TestAppContext::update(cx, |cx| {
        crate::desktop::workspace_profiles::profile_removed("profile-old", cx)
    });
    settle(cx);
    let waits = handle
        .update(cx, |browser, _, _| {
            let waits = browser.deferred_upgrade_onboarding.take();
            browser.directory = Some(library);
            waits
        })
        .unwrap();
    assert!(waits.is_some(), "the check waits for Settings to close");
    window.harness.close(cx);
}

/// Its service stops the profile first, and a workspace on it can't reach it any
/// more: that is the removal, not a failure to act on. Kept after all, it is
/// looked for again.
#[gpui::test]
fn a_workspace_says_that_its_profile_is_being_removed(cx: &mut TestAppContext) {
    use crate::desktop::workspace_profiles::{removal_began, removal_ended};
    let (window, mut vcx) = Window::open(cx);
    let cx = &mut vcx;
    let host = window.host;
    let lost = |cx: &mut VisualTestContext| {
        host.update(cx, |browser, _, cx| {
            browser.settings = None;
            let key = window.harness.server.as_ref().unwrap().connection();
            browser
                .workspace_profiles
                .expire_connection(&key.connection_key());
            cx.notify();
        })
        .unwrap();
        // Core's command shows no such profile: the workspace is without one.
        window.wait_for_host(cx, |browser| browser.profile_content_unavailable());
        for _ in 0..5 {
            settle(cx);
        }
    };
    TestAppContext::update(cx, |cx| removal_began("profile-old", "Work", cx));
    lost(cx);
    assert!(shows("profile-going", cx) && !shows("change-profile", cx));

    // It ended without removing it, and what fails now is a failure.
    TestAppContext::update(cx, |cx| removal_ended("profile-old", cx));
    let looks_again = host.read_with(cx, |browser, _| browser.profile_failure().is_none());
    assert!(looks_again.unwrap(), "it is looked for anew");
    for _ in 0..5 {
        settle(cx);
    }
    assert!(!shows("profile-going", cx) && shows("change-profile", cx));
    window.harness.close(cx);
}

#[gpui::test]
fn the_joined_profile_opens_in_the_workspace_the_removed_one_had(cx: &mut TestAppContext) {
    let (window, mut vcx) = Window::open(cx);
    let cx = &mut vcx;
    let before = window.harness.reload_model();
    window.remove(cx);
    window.join_and_open(cx);
    let after = window.harness.reload_model();
    let [only] = after.workspaces.as_slice() else {
        panic!("another workspace was made");
    };
    assert_eq!(only.id, before.workspaces[0].id);
    assert_eq!(only.profile_id.as_deref(), Some(window.team.profile_id()));
    assert_eq!(only.tabs.len(), before.workspaces[0].tabs.len());
    window.harness.close(cx);
}

/// The service is away as Open is pressed: the workspace left takes the profile
/// all the same, says why it can't be reached, and is the one that comes back.
#[gpui::test]
fn the_workspace_left_takes_a_joined_profile_that_cannot_be_reached_yet(cx: &mut TestAppContext) {
    let (window, mut vcx) = Window::open(cx);
    let cx = &mut vcx;
    let before = window.harness.reload_model().workspaces.remove(0);
    let is_the_one_left = || {
        let after = window.harness.reload_model();
        let [only] = after.workspaces.as_slice() else {
            panic!("another workspace was made");
        };
        assert_eq!(only.id, before.id);
        assert_eq!(only.profile_id.as_deref(), Some(window.team.profile_id()));
        let tabs = |space: &agent_interface_model::Workspace| {
            let ids = space.tabs.iter().map(|tab| tab.id.clone());
            ids.collect::<Vec<_>>()
        };
        assert_eq!(tabs(only), tabs(&before));
    };
    window.remove(cx);
    window.join(cx);
    let away = window.setup.path().join("away");
    std::fs::write(&away, "").unwrap();
    window.open_joined(cx);
    window.wait_for_host(cx, |browser| browser.profile_failure().is_some());
    is_the_one_left();

    std::fs::remove_file(&away).unwrap();
    window
        .host
        .update(cx, |browser, _, cx| {
            let origin = browser.selected_navigation_origin();
            browser.retry_profile(origin.as_ref(), cx);
        })
        .unwrap();
    window.wait_for_host(cx, |browser| !browser.profile_content_unavailable());
    window.saved(cx);
    is_the_one_left();
    window.harness.close(cx);
}

/// Settings is over the newer of two windows on one library. The older one saves
/// what the removal leaves, and the profile opens in the newer.
#[gpui::test]
fn the_joined_profile_opens_there_from_another_window_too(cx: &mut TestAppContext) {
    let (window, mut vcx) = Window::open_over(true, cx);
    let cx = &mut vcx;
    assert_ne!(window.host.window_id(), window.harness.window.window_id());
    let before = window.harness.reload_model();
    window.remove(cx);
    window.wait_for_host(cx, |browser| {
        let layout = browser.layout.as_ref().unwrap();
        layout.model().workspaces[0].profile_id.is_none()
    });
    window.join_and_open(cx);
    let after = window.harness.reload_model();
    assert_eq!(after.workspaces.len(), 1, "another workspace was made");
    assert_eq!(after.workspaces[0].id, before.workspaces[0].id);
    let profile = after.workspaces[0].profile_id.as_deref();
    assert_eq!(profile, Some(window.team.profile_id()));
    window
        .host
        .update(cx, |browser, window, cx| {
            browser.stop_reader(cx);
            window.remove_window();
        })
        .unwrap();
    window.harness.close(cx);
}

/// Settings was closed first, and the profile is joined from first run's
/// question: it opens there as well.
#[gpui::test]
fn first_run_binds_the_joined_profile_to_the_workspace_left(cx: &mut TestAppContext) {
    let (window, mut vcx) = Window::open(cx);
    let cx = &mut vcx;
    let before = window.harness.reload_model();
    window.remove(cx);
    let bind = crate::desktop::onboarding::FirstBind {
        item: window.team.profile().item().clone(),
        connection: window.team.connection(),
        client: window.client.clone(),
    };
    let taken = window.harness.window.update(cx, |browser, _, cx| {
        browser.settings = None;
        browser.adopt_first_profile(&bind, cx)
    });
    assert!(taken.unwrap());
    window.harness.wait_until(cx, |browser| {
        let layout = browser.layout.as_ref().unwrap();
        let spaces = &layout.model().workspaces;
        !browser.saving && spaces.iter().any(|space| space.profile_id.is_some())
    });
    let after = window.harness.reload_model();
    assert_eq!(after.workspaces.len(), 1, "another workspace was made");
    assert_eq!(after.workspaces[0].id, before.workspaces[0].id);
    assert_eq!(
        after.workspaces[0].tabs.len(),
        before.workspaces[0].tabs.len()
    );
    window.harness.close(cx);
}

#[gpui::test]
fn a_workspace_taken_or_deleted_meanwhile_is_left_alone(cx: &mut TestAppContext) {
    for deleted in [true, false] {
        let (window, mut vcx) = Window::open(cx);
        let cx = &mut vcx;
        let id = window.harness.reload_model().workspaces[0].id.clone();
        window.remove(cx);
        window.change(cx, |layout| {
            if deleted {
                layout.add_workspace("Other".into());
                layout.choose_workspace(&id);
                // Only an empty one can be deleted.
                while layout.close_tab() {}
                assert!(layout.delete_workspace());
            } else {
                layout.workspaces[0].profile_id = Some("profile-other".into());
            }
        });
        window.join_and_open(cx);
        let after = window.harness.reload_model();
        assert_eq!(after.workspaces.len(), 2, "deleted: {deleted}");
        let team = after
            .workspaces
            .iter()
            .filter(|space| space.profile_id.as_deref() == Some(window.team.profile_id()));
        let team: Vec<_> = team.collect();
        assert_eq!(team.len(), 1);
        assert_ne!(team[0].id, id);
        let left = after.workspaces.iter().find(|space| space.id == id);
        let left = left.map(|space| space.profile_id.as_deref());
        assert_eq!(left, (!deleted).then_some(Some("profile-other")));
        window.harness.close(cx);
    }
}

/// Two windows on the default library, Settings over the first, which removes the
/// profile. A profile is joined there, or Settings is closed, or moved to the other
/// window first. Their library is not read or saved here.
#[gpui::test]
fn the_question_waits_for_settings_and_comes_once(cx: &mut TestAppContext) {
    use crate::desktop::onboarding::probe::{Core, FOUND, Probe};
    for then in ["joined", "closed", "moved"] {
        after_first_run();
        let service = Service::listing(Some(vec![unused(json!({"profile_id": "profile-old"}))]));
        service.removes([removed("profile-old")]);
        let team = FakeCore::start("team");
        let agents = FakeReply::ok(json!({ "items": [], "total": 0 }));
        team.route("GET", "/api/agents", agents);
        let setup = tempfile::tempdir().unwrap();
        let client = core(&team, setup.path()).with_core_dir(service.dir.path());
        let found = vec![
            ("git", "/usr/bin/git".into()),
            ("agent-interface", setup.path().join("agent-interface")),
        ];
        let tmux = Some("/usr/bin/tmux".into());
        let probe = Probe::for_test("/usr/bin:/bin", found, tmux, Core::NotSetUp);
        *FOUND.lock().unwrap() = Some(probe);

        cx.executor().allow_parking();
        let windows = [(), ()].map(|()| {
            let client = client.clone();
            cx.add_window(move |_, cx| Browser {
                navigation: Some(cx.focus_handle()),
                profile_client: Some(Ok(client)),
                ..Default::default()
            })
        });
        let [under, other] = windows;
        let mut vcx = VisualTestContext::from_window(under.into(), cx);
        let cx = &mut vcx;
        under
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        let origin = TestAppContext::update(cx, |cx| Origin::capture(cx));
        let settings = under
            .update(cx, |browser, window, cx| {
                browser.open_settings(origin, window, cx);
                browser.settings.as_ref().unwrap().0.clone()
            })
            .unwrap();
        join_page(&settings, client, cx);
        let asked = |cx: &mut VisualTestContext| {
            for _ in 0..5 {
                settle(cx);
            }
            [under, other].map(|window| {
                window
                    .read_with(cx, |browser, _| browser.onboarding.is_some())
                    .unwrap()
            })
        };
        click("join-unused", cx);
        click("join-unused-yes", cx);
        assert!(shows("join-removed", cx));
        assert_eq!(asked(cx), [false, false], "Settings is still open");

        if then == "joined" {
            click("join-code", cx);
            cx.simulate_input(&"e".repeat(400));
            cx.simulate_keystrokes("enter");
            settle(cx);
            assert!(shows("join-open", cx));
            assert!(Settings::current().setup_core, "there is a profile again");
        }
        let mut over = under;
        if then == "moved" {
            other
                .update(cx, |_, window, _| window.activate_window())
                .unwrap();
            cx.run_until_parked();
            TestAppContext::update(cx, crate::desktop::settings_window::show);
            assert_eq!(asked(cx), [false, false], "Settings is open in the other");
            over = other;
        }
        over.update(cx, |browser, _, cx| {
            assert!(browser.settings.is_some());
            assert!(browser.leave_settings(cx));
        })
        .unwrap();
        // Once, and in the window the person is in.
        assert_eq!(asked(cx), [then == "closed", then == "moved"], "{then}");
        assert_eq!(shows("first-new", cx), then == "closed");
        for window in [under, other] {
            window
                .update(cx, |browser, window, _| {
                    browser.onboarding = None;
                    window.remove_window();
                })
                .unwrap();
        }
        cx.run_until_parked();
    }
}

#[gpui::test]
fn after_a_removal_the_next_start_looks_at_the_computer_anew(cx: &mut TestAppContext) {
    // Removed, or gone already. The default library, which decides the start.
    for answer in [removed("profile-old"), (404, json!({}), Some(Vec::new()))] {
        after_first_run();
        crate::desktop::tests::allow_external_wakes(cx);
        let service = Service::listing(Some(vec![unused(json!({"profile_id": "profile-old"}))]));
        service.removes([answer]);
        let team = FakeCore::start("team");
        let setup = tempfile::tempdir().unwrap();
        let client = core(&team, setup.path()).with_core_dir(service.dir.path());
        let (settings, cx) = cx.add_window_view(SettingsWindow::for_test);
        settle(cx);
        join_page(&settings, client, cx);
        // Looking at it changes nothing.
        click("join-unused", cx);
        let now = Settings::current();
        assert!(now.setup_core && now.setup_profile.is_some());
        click("join-unused-yes", cx);
        let now = Settings::current();
        assert!(crate::desktop::onboarding::needs_core_setup(&now));
        // Nothing carries on with the profile that is gone.
        assert!(now.setup_profile.is_none());
    }
}
