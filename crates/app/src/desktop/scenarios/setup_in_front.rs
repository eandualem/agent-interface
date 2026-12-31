//! Setup goes to its agent by itself once that is up, which can be long after
//! the press that started it: no window comes to the front for that while the
//! person is elsewhere.

use std::path::Path;

use agent_interface_test_support::TmuxServer;
use gpui::{AnyWindowHandle, Entity, TestAppContext, VisualTestContext, WindowHandle, point, px};
use serde_json::json;

use super::{
    close_browser, moved_agents::place_worker, open_bound_browser, open_browser,
    route_default_core, seed_library, start_tmux_session, wait_for_browser_loaded, wait_for_save,
    wait_until,
};
use crate::{
    desktop::{
        AgentAction, Browser,
        profile_management::{Management, Open, flow},
        settings_profiles::Origin,
        tests::{FakeCore, FakeReply, write_test_script},
    },
    profiles::Client,
};

/// The window setup runs in, its workspace on the profile whose agent, the
/// worker, setup started.
struct Setup {
    window: WindowHandle<Browser>,
    vcx: VisualTestContext,
    client: Client,
    core: FakeCore,
    library: tempfile::TempDir,
    _cli: tempfile::TempDir,
    _tmux: TmuxServer,
}

impl Setup {
    fn start(label: &str, cx: &mut TestAppContext) -> Self {
        let tmux = TmuxServer::start().expect("start tmux");
        start_tmux_session(&tmux, "worker", "WORKER_READY");
        let core = FakeCore::start_with_tmux(label, Some(tmux.socket().unwrap()));
        route_default_core(&core);
        let connection = core.connection();
        place_worker(&core, &connection.identity().installation_id, "busy");

        let cli = tempfile::tempdir().unwrap();
        let mut entry = core.identity_json();
        entry["state"] = json!("serving");
        entry["socket"] = json!(core.socket_path());
        entry["tmux_socket"] = json!(connection.tmux_socket());
        entry["credential_reference"] = json!({"type": "socket"});
        let shown = cli.path().join("show.json");
        std::fs::write(&shown, entry.to_string()).unwrap();
        let script = format!(
            "#!/bin/sh\ncase \"$1 $2\" in\n    'profiles show') /bin/cat '{}' ;;\n    *) exit 9 ;;\nesac\n",
            shown.display()
        );
        let client = Client::for_test(
            write_test_script(cli.path(), "core", &script),
            cli.path().to_owned(),
            vec![("PATH".into(), "/usr/bin:/bin".into())],
        );

        let (library, window, mut vcx) = open_bound_browser(&core, true, cx);
        window
            .update(&mut vcx, |browser, _, _| {
                browser.profile_client = Some(Ok(client.clone()));
            })
            .unwrap();
        Self {
            window,
            vcx,
            client,
            core,
            library,
            _cli: cli,
            _tmux: tmux,
        }
    }

    /// New profile over the window.
    fn new_profile(&mut self) -> Entity<flow::Flow> {
        self.window
            .update(&mut self.vcx, |browser, window, cx| {
                browser.open_profile_flow(String::new(), window, cx);
                browser.profile_flow.as_ref().unwrap().0.clone()
            })
            .unwrap()
    }

    /// Settings › Profiles over the window, on a page that runs setups.
    fn settings(&mut self) -> Entity<Management> {
        let origin = self.vcx.read(Origin::capture);
        let client = self.client.clone();
        self.window
            .update(&mut self.vcx, |browser, window, cx| {
                browser.open_settings(origin, window, cx);
                let settings = browser.settings.as_ref().unwrap().0.clone();
                let profiles = settings.update(cx, |settings, cx| {
                    settings.open_profiles_with_client(client, cx)
                });
                profiles.update(cx, |profiles, cx| profiles.open_for_test(None, window, cx))
            })
            .unwrap()
    }

    fn agent(&self) -> Open {
        Open::Agent {
            profile_id: self.core.profile_id().to_owned(),
            name: "worker".into(),
        }
    }

    fn active(&self) -> Option<AnyWindowHandle> {
        self.vcx.read(|cx| cx.active_window())
    }

    /// The window goes to the agent once New profile says it is up: in a tab
    /// made for it, then in that tab from another. `active` stays in front.
    fn goes_to_its_agent(&mut self, flow: &Entity<flow::Flow>, active: Option<AnyWindowHandle>) {
        assert_eq!(self.active(), active);
        for _ in 0..2 {
            let open = self.agent();
            flow.update(&mut self.vcx, |_, cx| cx.emit(flow::Event::Open(open)));
            wait_until(&mut self.vcx, self.window, |browser, _| {
                !browser.saving && shows_worker(browser)
            });
            assert_eq!(self.active(), active);
            self.window
                .update(&mut self.vcx, |browser, _, cx| {
                    let layout = browser.layout.as_mut().unwrap();
                    let first = layout.model().workspaces[0].tabs[0].id.clone();
                    assert!(layout.navigate_mut(|model| model.choose_tab(&first)));
                    cx.notify();
                })
                .unwrap();
        }
    }

    fn close(mut self) {
        close_browser(self.window, &mut self.vcx);
    }
}

fn shows_worker(browser: &Browser) -> bool {
    let layout = browser.layout.as_ref();
    layout
        .and_then(|layout| layout.model().pane())
        .and_then(|pane| pane.attachment.as_ref())
        .is_some_and(|shown| shown.session == "worker")
}

/// A second window, on the library in `directory`. It has the keys.
fn another_window(
    directory: &Path,
    cx: &mut TestAppContext,
) -> (WindowHandle<Browser>, VisualTestContext) {
    let (window, mut vcx) = open_browser(
        Some(directory.to_owned()),
        Err("no standalone tmux source".into()),
        None,
        cx,
    );
    wait_for_browser_loaded(window, &mut vcx);
    (window, vcx)
}

fn another_library() -> tempfile::TempDir {
    let library = tempfile::tempdir().unwrap();
    seed_library(library.path(), &[("Elsewhere", None, true)]);
    library
}

#[gpui::test]
fn another_window_keeps_the_keys_once_setups_agent_is_up(cx: &mut TestAppContext) {
    let mut setup = Setup::start("setup-other-window", cx);
    let flow = setup.new_profile();
    let library = another_library();
    let (other, mut other_vcx) = another_window(library.path(), cx);
    setup.goes_to_its_agent(&flow, Some(other.into()));
    close_browser(other, &mut other_vcx);
    setup.close();
}

#[gpui::test]
fn the_app_stays_behind_another_program_once_setups_agent_is_up(cx: &mut TestAppContext) {
    let mut setup = Setup::start("setup-other-program", cx);
    let flow = setup.new_profile();
    setup.vcx.deactivate_window();
    setup.goes_to_its_agent(&flow, None);
    setup.close();
}

#[gpui::test]
fn the_window_setup_runs_in_stays_in_front_while_the_person_is_there(cx: &mut TestAppContext) {
    let mut setup = Setup::start("setup-same-window", cx);
    let flow = setup.new_profile();
    let window = setup.window.into();
    setup.goes_to_its_agent(&flow, Some(window));
    setup.close();
}

/// Restart is chosen in an agent's menu over New profile, and Core's answer
/// closes the menu that was opened meanwhile.
#[gpui::test]
fn new_profile_has_the_keys_again_once_a_menu_closes(cx: &mut TestAppContext) {
    let mut setup = Setup::start("setup-menu-answered", cx);
    wait_until(&mut setup.vcx, setup.window, |browser, _| {
        let agents = browser.active_agents();
        agents.is_some_and(|agents| agents.registered("worker") == Some(true))
    });
    setup.new_profile();
    let panel_has_keys = |setup: &mut Setup| {
        setup.vcx.run_until_parked();
        setup.vcx.refresh().unwrap();
        setup
            .window
            .update(&mut setup.vcx, |browser, window, _| {
                browser.navigation.as_ref().unwrap().is_focused(window)
            })
            .unwrap()
    };
    let before = panel_has_keys(&mut setup);
    let refused = FakeReply::refused(409, "conflict", "A restart is under way.");
    let path = "/api/agents/worker/restart";
    let held = setup.core.enqueue_held("POST", path, refused);
    let open_menu = |setup: &mut Setup, restart: bool| {
        setup
            .window
            .update(&mut setup.vcx, |browser, window, cx| {
                browser.open_agent_menu("worker", None, point(px(80.0), px(120.0)), window, cx);
                if restart {
                    let ticket = browser.agent_menu.as_ref().unwrap().ticket.clone();
                    let restart = AgentAction::Restart { resume: false };
                    browser.agent_action(&ticket, restart, window, cx);
                }
            })
            .unwrap();
    };
    open_menu(&mut setup, true);
    let chosen = panel_has_keys(&mut setup);
    open_menu(&mut setup, false);
    held.wait_arrived();
    let during = panel_has_keys(&mut setup);
    held.release();
    wait_until(&mut setup.vcx, setup.window, |browser, _| {
        browser.agent_menu.is_none()
    });
    let after = panel_has_keys(&mut setup);
    setup.close();
    assert_eq!((before, chosen, during, after), (false, false, true, false));
}

/// Two windows show one library: the agent opens under the Settings that
/// started it, not in the window the person went to meanwhile.
#[gpui::test]
fn an_agent_started_in_settings_opens_in_the_window_under_it(cx: &mut TestAppContext) {
    let mut setup = Setup::start("settings-same-library", cx);
    let page = setup.settings();
    let (other, mut other_vcx) = another_window(setup.library.path(), cx);
    let open = setup.agent();
    page.update(&mut setup.vcx, |_, cx| cx.emit(open));
    wait_until(&mut setup.vcx, setup.window, |browser, cx| {
        shows_worker(browser) || shows_worker(other.read(cx).unwrap())
    });
    let shown = setup
        .vcx
        .read(|cx| [setup.window, other].map(|window| shows_worker(window.read(cx).unwrap())));
    assert_eq!(shown, [true, false]);
    assert_eq!(setup.active(), Some(other.into()));
    close_browser(other, &mut other_vcx);
    setup.close();
}

/// Settings stays open over a window that is given another library, and its
/// Profiles page stays with the one it was opened for: what it opens shows in
/// the other window, the one that has this library. Give whether that comes to
/// the front, with the person in Settings or `away`.
fn comes_to_the_front_for_settings(label: &str, away: bool, cx: &mut TestAppContext) -> bool {
    let mut setup = Setup::start(label, cx);
    let page = setup.settings();
    let (other, mut other_vcx) = another_window(setup.library.path(), cx);
    let library = another_library();
    wait_for_save(setup.window, &mut setup.vcx);
    setup
        .window
        .update(&mut setup.vcx, |browser, window, cx| {
            browser.open(Some(library.path().to_owned()), cx);
            window.activate_window();
        })
        .unwrap();
    wait_until(&mut setup.vcx, setup.window, |browser, _| {
        !browser.loading && browser.directory.as_deref() == Some(library.path())
    });
    if away {
        setup.vcx.deactivate_window();
    }
    let open = setup.agent();
    page.update(&mut setup.vcx, |_, cx| cx.emit(open));
    wait_until(&mut other_vcx, other, |browser, _| shows_worker(browser));
    let came = setup.active() == Some(other.into());
    close_browser(other, &mut other_vcx);
    setup.close();
    came
}

#[gpui::test]
fn the_window_settings_opens_an_agent_in_comes_to_the_front(cx: &mut TestAppContext) {
    assert!(comes_to_the_front_for_settings(
        "settings-present",
        false,
        cx
    ));
}

#[gpui::test]
fn the_window_settings_opens_an_agent_in_stays_behind_another_program(cx: &mut TestAppContext) {
    assert!(!comes_to_the_front_for_settings("settings-away", true, cx));
}
