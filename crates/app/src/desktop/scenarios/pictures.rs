//! Pictures of the main window, drawn by Metal without a screen or a window
//! server, so a change to the interface can be looked at in a sandbox:
//!
//! ```sh
//! PICTURES=/tmp/pictures cargo nextest run -p agent-interface-app \
//!     scenarios::pictures --run-ignored only
//! ```
//!
//! Each view is a test of its own, so `scenarios::pictures::usage` draws one and
//! the whole set is drawn in parallel. `THEME` chooses a theme, `dark` by
//! default. Pages and live terminals are not drawn: they need a web view and tmux.

use std::{path::PathBuf, sync::Arc, time::Duration};

use agent_interface_model::{Attachment, Direction, Feed, View, ViewKind};
use gpui::{AppContext as _, HeadlessAppContext, px, size};
use serde_json::{Value, json};

use super::{register_app_actions, route_default_core, seed_library, test_shell_environment};
use crate::desktop::{
    Browser, icons,
    quick::Quick,
    settings,
    tests::{FakeCore, FakeReply},
};

const AGENTS: &str = include_str!("../../../../roster/src/profiles/access/fixtures/agents.json");
const SWARMS: &str = include_str!("../../../../roster/tests/fixtures/swarms-integration.json");
const DOCUMENT: &str = include_str!("../../../../roster/src/views/fixtures/document-summary.json");
const ACCOUNTS: &str =
    include_str!("../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json");

/// What a picture shows: a pane's view, a quick view over an empty pane, or
/// the pane of a stopped agent beside one more.
enum Shown {
    Pane(Feed),
    Quick(Quick),
    Stopped(&'static str),
}

fn sample_core() -> FakeCore {
    let core = FakeCore::start("pictures");
    route_default_core(&core);
    core.route("GET", "/api/agents", FakeReply::raw(200, AGENTS));
    core.route("GET", "/api/swarms", FakeReply::raw(200, SWARMS));
    let mut document: Value = serde_json::from_str(DOCUMENT).unwrap();
    document.as_object_mut().unwrap().remove("html");
    core.route(
        "GET",
        "/api/documents?limit=100",
        FakeReply::ok(json!({"items": [document], "has_more": false, "next_before_id": null})),
    );
    let machine = core.connection().identity().installation_id.clone();
    let mut accounts: Value = serde_json::from_str(ACCOUNTS).unwrap();
    accounts["machine"] = machine.as_str().into();
    core.route(
        "GET",
        &format!("/api/runtime-accounts?machine={machine}"),
        FakeReply::ok(accounts),
    );
    core.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(
            json!({"items": [{"id": machine, "name": "macbook", "home": true, "state": "online"}]}),
        ),
    );
    core
}

/// The folder `PICTURES` names, and an app that draws without a screen, in
/// the theme `THEME` names.
fn studio() -> (PathBuf, HeadlessAppContext) {
    let out = PathBuf::from(std::env::var_os("PICTURES").expect("PICTURES names a folder"));
    std::fs::create_dir_all(&out).unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_apple::AppleTextSystem::new()),
        Arc::new(icons::Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.allow_parking();
    settings::Settings {
        theme: std::env::var("THEME").unwrap_or_else(|_| "dark".into()),
        ..Default::default()
    }
    .apply();
    cx.update(register_app_actions);
    (out, cx)
}

/// Draw the view `build` makes, alone in a window `width` by `height`, into
/// the folder `PICTURES` names. `step` runs before each frame, to press what
/// the picture needs once it is there.
pub(in crate::desktop) fn draw<V: gpui::Render + 'static>(
    name: &str,
    (width, height): (f32, f32),
    build: impl FnOnce(&mut gpui::Window, &mut gpui::Context<V>) -> V,
    mut step: impl FnMut(&mut V, &mut gpui::Window, &mut gpui::Context<V>),
) {
    let (out, mut cx) = studio();
    let window = cx
        .open_window(size(px(width), px(height)), |window, cx| {
            cx.new(|cx| build(window, cx))
        })
        .unwrap();
    // The replies come from real threads: draw until they have settled.
    for _ in 0..15 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(100));
        window
            .update(&mut cx, |view, window, cx| {
                step(view, window, cx);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        cx.capture_screenshot(window.into()).unwrap();
    }
    let file = out.join(format!("{name}.png"));
    cx.capture_screenshot(window.into())
        .unwrap()
        .save(&file)
        .unwrap();
    println!("{}", file.display());
    window
        .update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
}

/// Draw the window showing `shown` into the folder `PICTURES` names.
fn picture(name: &str, shown: Shown) {
    let (out, mut cx) = studio();
    let core = sample_core();
    let dir = tempfile::tempdir().unwrap();
    seed_library(dir.path(), &[("Workspace", Some(core.profile_id()), true)]);
    let directory = dir.path().to_owned();
    let window = cx
        .open_window(size(px(1440.0), px(900.0)), |_, cx| {
            cx.new(|cx| {
                let mut browser = Browser {
                    source: Some(Err("no terminals in pictures".into())),
                    shell_environment: Some(test_shell_environment()),
                    navigation: Some(cx.focus_handle()),
                    profile_client: Some(Err(())),
                    ..Browser::default()
                };
                browser.open(Some(directory), cx);
                browser
            })
        })
        .unwrap();
    let mut opened = false;
    // The replies come from real threads: draw until they have settled.
    for _ in 0..15 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(100));
        window
            .update(&mut cx, |browser, window, cx| {
                if !opened && !browser.loading && !browser.saving {
                    let model = browser.layout.as_ref().expect("a library").model();
                    let (space, pane) = (
                        model.workspaces[0].clone(),
                        model.pane().unwrap().id.clone(),
                    );
                    browser.workspace_profiles.bind(&space, core.connection());
                    opened = match shown {
                        Shown::Pane(feed) => {
                            let view = View {
                                feed: Some(feed),
                                ..View::of(ViewKind::Reports)
                            };
                            browser.open_view(&pane, view, window, cx)
                        }
                        Shown::Quick(kind) => {
                            browser.open_quick(kind, window, cx);
                            browser.quick.open() == Some(kind)
                        }
                        Shown::Stopped(agent) => {
                            let agent = Attachment {
                                remote_profile: Some(core.profile_id().to_owned()),
                                session: agent.into(),
                                source_socket: None,
                            };
                            browser.layout.as_mut().unwrap().navigate_mut(|model| {
                                model.split(Direction::Right, "/work".into(), true);
                                model.choose_pane(&pane);
                                model.attach(Some(agent))
                            })
                        }
                    };
                }
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        cx.capture_screenshot(window.into()).unwrap();
    }
    assert!(opened, "{name} did not open");
    let file = out.join(format!("{name}.png"));
    cx.capture_screenshot(window.into())
        .unwrap()
        .save(&file)
        .unwrap();
    println!("{}", file.display());
    window
        .update(&mut cx, |browser, window, cx| {
            browser.stop_reader(cx);
            browser.close_quick(cx);
            browser.views.clear();
            window.remove_window();
        })
        .unwrap();
    cx.run_until_parked();
}

macro_rules! pictures {
    ($($name:ident: $shown:expr,)*) => {$(
        #[test]
        #[ignore = "draws a picture to look at; checks nothing"]
        fn $name() {
            picture(stringify!($name), $shown);
        }
    )*};
}

pictures! {
    documents: Shown::Pane(Feed::Documents),
    sheets: Shown::Pane(Feed::Sheets),
    decisions: Shown::Quick(Quick::Decisions),
    team: Shown::Quick(Quick::Team),
    usage: Shown::Quick(Quick::Usage),
    activity: Shown::Quick(Quick::Activity),
    access: Shown::Quick(Quick::Access),
    stopped: Shown::Stopped("reviewer"),
}
