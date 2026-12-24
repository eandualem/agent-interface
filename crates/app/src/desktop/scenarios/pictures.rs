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
//! default. Pages and the terminals of this machine are not drawn: they need a
//! web view and tmux.

use std::{path::PathBuf, sync::Arc, time::Duration};

use agent_interface_model::{Attachment, Direction, Feed, View, ViewKind};
use gpui::{AppContext as _, HeadlessAppContext, Keystroke, WindowHandle, px, size};
use serde_json::{Value, json};

use super::{
    core_terminals::drop_file, register_app_actions, route_default_core, seed_library,
    test_shell_environment,
};
use crate::desktop::{
    Browser,
    design::tokens,
    icons,
    profile_management::flow::{Event, tests::plans::asking},
    quick::Quick,
    settings,
    tests::{FakeCore, FakeReply},
};

const AGENTS: &str = include_str!("../../../../roster/src/profiles/access/fixtures/agents.json");
const SWARMS: &str = include_str!("../../../../roster/tests/fixtures/swarms-integration.json");
const DOCUMENT: &str = include_str!("../../../../roster/src/views/fixtures/document-summary.json");
const ACCOUNTS: &str =
    include_str!("../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json");
const PLANS: &str = include_str!(
    "../../../../roster/src/profiles/runtime_accounts/fixtures/sign-in-choose-plan.json"
);

/// What a picture shows: a pane's view, a quick view over an empty pane, or
/// beside one more pane that of a stopped agent or of one on another machine.
enum Shown {
    Pane(Feed),
    Quick(Quick),
    Stopped(&'static str),
    Remote(Remote),
    /// Usage, over it a sign-in that asks which of the account's plans to use.
    Plans,
    /// New profile, whose sign-in asks for one of many plans with long names.
    /// The first is chosen.
    NewProfile,
}

/// The terminal of an agent on another machine: open, lost after its screen
/// came, or never open. Core then answers each open with this status, code and
/// message. Or it was lost and is open again, with a person reading above its
/// screen, or saying that neither a key nor a file reached the lost session:
/// in the whole window, or `beside` one more pane, about 60 columns wide. Or
/// nothing is known of the agent: its machine is out of reach, or has not
/// reported it since it exited.
enum Remote {
    Open,
    Again,
    Undelivered { beside: bool },
    Lost(Refusal),
    Never(Refusal),
    Away,
    Unreported,
}

type Refusal = (u16, &'static str, &'static str);

const AWAY: Refusal = (503, "machine_unreachable", "The machine is out of reach.");
const REFUSED: Refusal = (403, "forbidden", "This terminal is not shared with you.");
/// The agent of [`AGENTS`] on another machine than the profile's home.
const ELSEWHERE: &str = "worker";
const SCREEN: &str = "\x1b[1m> Run the tests and tell me what fails\x1b[0m\r\n\r\n\
    I am running the whole suite. Two tests fail in the parser,\r\n\
    both on an empty line at the end of a file.\r\n\r\n\
    \x1b[32m1342 passed\x1b[0m, \x1b[31m2 failed\x1b[0m\r\n\r\n> ";
/// The screen of the session opened after the one with [`SCREEN`].
const NEXT_SCREEN: &str = "\x1b[1m> This screen came with the new connection\x1b[0m\r\n\r\n\
    Both tests are mended.\r\n\r\n\x1b[32m1344 passed\x1b[0m\r\n\r\n> ";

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

/// Let the home say that the machine of [`ELSEWHERE`] is `state`, last seen five
/// minutes ago.
fn list_machine(core: &FakeCore, state: &str) {
    let agents: Value = serde_json::from_str(AGENTS).unwrap();
    let agents = agents["items"].as_array().unwrap();
    let agent = agents.iter().find(|agent| agent["name"] == ELSEWHERE);
    let mut machine = agent.unwrap()["machine"].clone();
    let seen = chrono::Utc::now() - chrono::Duration::minutes(5);
    machine["home"] = false.into();
    machine["state"] = state.into();
    machine["last_seen"] = seen
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        .into();
    let services = FakeReply::ok(json!({ "machines": [machine] }));
    core.route("GET", "/api/status/services", services);
}

/// Let a sign-in to Antigravity for the agent `guide` ask at once which plan to
/// use, as Core's own example of the question does.
fn ask_for_a_plan(core: &FakeCore) {
    let machine = core.connection().identity().installation_id.clone();
    let account = json!({
        "registration_id": "r1", "agent": "guide", "machine": machine,
        "runtime": "antigravity", "plan_choice": true
    });
    core.route("GET", "/api/agents/guide/account", FakeReply::ok(account));
    let mut question: Value = serde_json::from_str(PLANS).unwrap();
    question["machine"] = machine.as_str().into();
    question["registration_id"] = "r1".into();
    question["expires_at"] = "2099-01-01T00:00:00Z".into();
    let id = question["id"].as_str().unwrap();
    let read = format!("/api/runtime-accounts/sign-ins/{id}?machine={machine}");
    core.route("GET", &read, FakeReply::ok(&question));
    let start = "/api/agents/guide/sign-in";
    core.route("POST", start, FakeReply::ok(&question));
}

/// List [`ELSEWHERE`] as a home does that has had no report of it.
fn list_unreported(core: &FakeCore) {
    let mut agents: Value = serde_json::from_str(AGENTS).unwrap();
    for agent in agents["items"].as_array_mut().unwrap() {
        if agent["name"] == ELSEWHERE {
            agent["state"] = "offline".into();
            agent["state_source"] = "default".into();
        }
    }
    core.route("GET", "/api/agents", FakeReply::ok(agents));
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

/// Draw `window` until the replies, which come from real threads, have settled.
/// `step` runs before each frame. The app's own clock stands still meanwhile.
fn settle<V: gpui::Render + 'static>(
    window: WindowHandle<V>,
    cx: &mut HeadlessAppContext,
    mut step: impl FnMut(&mut V, &mut gpui::Window, &mut gpui::Context<V>),
) {
    for _ in 0..15 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(100));
        window
            .update(cx, |view, window, cx| {
                step(view, window, cx);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        cx.capture_screenshot(window.into()).unwrap();
    }
}

/// Draw the view `build` makes, alone in a window `width` by `height`, into
/// the folder `PICTURES` names. `step` runs before each frame, to press what
/// the picture needs once it is there.
pub(in crate::desktop) fn draw<V: gpui::Render + 'static>(
    name: &str,
    (width, height): (f32, f32),
    build: impl FnOnce(&mut gpui::Window, &mut gpui::Context<V>) -> V,
    step: impl FnMut(&mut V, &mut gpui::Window, &mut gpui::Context<V>),
) {
    let (out, mut cx) = studio();
    let window = cx
        .open_window(size(px(width), px(height)), |window, cx| {
            cx.new(|cx| build(window, cx))
        })
        .unwrap();
    settle(window, &mut cx, step);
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
    // The window's width, the terminal's columns, and whether a pane is beside.
    let (width, cols, split) = match shown {
        Shown::Remote(Remote::Undelivered { beside: true }) => (1260.0, 60, true),
        Shown::Remote(Remote::Undelivered { beside: false }) => (1440.0, 72, false),
        _ => (1440.0, 72, true),
    };
    // New profile has the least room in a window as it first opens.
    let (width, height) = match shown {
        Shown::NewProfile => (tokens().size.window_width, tokens().size.window_height),
        _ => (width, 900.0),
    };
    if let Shown::Plans = shown {
        ask_for_a_plan(&core);
    }
    let guide = tempfile::tempdir().unwrap();
    let (_guided, mut made) = matches!(shown, Shown::NewProfile)
        .then(|| asking("pictures-plans", guide.path()))
        .unzip();
    if let Shown::Remote(remote) = &shown {
        let refusal = match remote {
            Remote::Lost(refusal) | Remote::Never(refusal) => Some(*refusal),
            Remote::Away => Some(AWAY),
            Remote::Open | Remote::Again | Remote::Undelivered { .. } | Remote::Unreported => None,
        };
        if let Some((status, code, message)) = refusal {
            let refused = FakeReply::refused(status, code, message);
            core.route("POST", "/api/terminals/open", refused);
        }
        match remote {
            Remote::Away => list_machine(&core, "offline"),
            Remote::Unreported => list_machine(&core, "online"),
            _ => {}
        }
        if !matches!(remote, Remote::Never(_)) {
            // More lines than its 40 rows hold.
            let older: String = match remote {
                Remote::Again => (1..=100)
                    .map(|n| format!("test {n:>3} ... ok\r\n"))
                    .collect(),
                _ => String::new(),
            };
            let screen = older + SCREEN;
            core.enable_remote_terminal(ELSEWHERE, "type", cols, 40, screen.into());
        }
    }
    let dir = tempfile::tempdir().unwrap();
    seed_library(dir.path(), &[("Workspace", Some(core.profile_id()), true)]);
    let directory = dir.path().to_owned();
    let window = cx
        .open_window(size(px(width), px(height)), |_, cx| {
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
    settle(window, &mut cx, |browser, window, cx| {
        if opened || browser.loading || browser.saving {
            return;
        }
        let model = browser.layout.as_ref().expect("a library").model();
        let (space, pane) = (
            model.workspaces[0].clone(),
            model.pane().unwrap().id.clone(),
        );
        browser.workspace_profiles.bind(&space, core.connection());
        let attach = |browser: &mut Browser, agent: &str| {
            let agent = Attachment {
                remote_profile: Some(core.profile_id().to_owned()),
                session: agent.into(),
                source_socket: None,
            };
            browser.layout.as_mut().unwrap().navigate_mut(|model| {
                if split {
                    model.split(Direction::Right, "/work".into(), true);
                }
                model.choose_pane(&pane);
                model.attach(Some(agent))
            })
        };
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
            Shown::Stopped(agent) => attach(browser, agent),
            Shown::Remote(_) => attach(browser, ELSEWHERE),
            Shown::Plans => {
                let machine = core.connection().identity().installation_id.clone();
                browser.sign_in_agent("guide", &machine, "antigravity", window, cx);
                browser.quick.open() == Some(Quick::Usage)
            }
            Shown::NewProfile => {
                let made = made.take().expect("New profile is made once");
                let flow = cx.new(|cx| {
                    let mut flow = made(window, cx);
                    flow.home = Some(space.id.clone());
                    flow
                });
                window.focus(&flow.read(cx).focus_handle(cx), cx);
                let events = cx.subscribe(&flow, |_, _, _: &Event, _| {});
                browser.profile_flow = Some((flow, events));
                true
            }
        };
    });
    assert!(opened, "{name} did not open");
    if let Shown::NewProfile = shown {
        // Enter signs in to the tool, and Down chooses the first plan.
        for key in ["enter", "down"] {
            cx.update_window(window.into(), |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx)
            })
            .unwrap();
            settle(window, &mut cx, |_, _, _| {});
        }
    }
    if let Shown::Remote(Remote::Unreported) = shown {
        list_unreported(&core);
        core.stop_remote_terminal(ELSEWHERE);
        settle(window, &mut cx, |_, _, _| {});
    }
    let view = |browser: &Browser, cx: &gpui::App| {
        let pane = &browser.layout.as_ref().unwrap().model().pane().unwrap().id;
        let view = browser.terminals[pane].read(cx).terminal_view();
        view.expect("a session")
    };
    if let Shown::Remote(Remote::Again) = shown {
        let lost = window
            .update(&mut cx, |browser, window, cx| {
                let lost = view(browser, cx);
                assert!(lost.update(cx, |lost, cx| lost.focus_terminal(window, cx)));
                lost.entity_id()
            })
            .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.dispatch_keystroke(Keystroke::parse("shift-pageup").unwrap(), cx)
        })
        .unwrap();
        settle(window, &mut cx, |_, _, _| {});
        core.enable_remote_terminal(ELSEWHERE, "type", 72, 40, NEXT_SCREEN.into());
        core.end_remote_terminal("connection_lost");
        settle(window, &mut cx, |_, _, _| {});
        // A mark that is still there would show only after a moment.
        cx.advance_clock(Duration::from_secs(2));
        settle(window, &mut cx, |_, _, _| {});
        // The lines above a screen look the same before and after.
        window
            .update(&mut cx, |browser, _, cx| {
                let next = view(browser, cx);
                assert!(next.entity_id() != lost, "{name} was not opened again");
                let next = next.read(cx);
                assert!(next.has_screen() && !next.shows_last_screen(), "{name}");
            })
            .unwrap();
    }
    if let Shown::Remote(Remote::Undelivered { .. }) = shown {
        let file = dir.path().join("Shot.png");
        std::fs::write(&file, b"\x89PNG\r\n\x1a\n").unwrap();
        core.enable_remote_terminal(ELSEWHERE, "type", cols, 40, NEXT_SCREEN.into());
        let lost = window
            .update(&mut cx, |browser, _, cx| view(browser, cx))
            .unwrap();
        // Within one turn, so that the session ends before the file has arrived.
        cx.update_window(window.into(), |_, window, cx| {
            let (bounds, cell) = lost.read(cx).grid_bounds_and_cell().unwrap();
            let cols = f32::from(bounds.size.width) / f32::from(cell.width);
            println!("{name}: {cols:.1} columns");
            assert!(drop_file(window, cx, bounds.center(), &file));
            core.end_remote_terminal("connection_lost");
            for _ in 0..5000 {
                if lost.read(cx).ended() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            window.dispatch_keystroke(Keystroke::parse("a").unwrap(), cx)
        })
        .unwrap();
        settle(window, &mut cx, |_, _, _| {});
        let (next, said) = window
            .update(&mut cx, |browser, _, cx| {
                let next = view(browser, cx);
                let said = next.read(cx).message().unwrap_or_default();
                (next, said)
            })
            .unwrap();
        assert!(next != lost, "{name} was not opened again");
        assert!(
            said.contains("was not sent") && said.contains("No paths were pasted."),
            "{name} says {said:?}"
        );
    }
    if let Shown::Remote(Remote::Lost(_) | Remote::Away) = shown {
        core.withdraw_remote_terminal(ELSEWHERE);
        core.end_remote_terminal("connection_lost");
        settle(window, &mut cx, |_, _, _| {});
        // A pane that comes back by itself says so only after a moment.
        cx.advance_clock(Duration::from_secs(2));
        settle(window, &mut cx, |_, _, _| {});
    }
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
            browser.terminals.clear();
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
    usage_plans: Shown::Plans,
    new_profile_plans: Shown::NewProfile,
    activity: Shown::Quick(Quick::Activity),
    access: Shown::Quick(Quick::Access),
    stopped: Shown::Stopped("reviewer"),
    remote: Shown::Remote(Remote::Open),
    remote_reconnecting: Shown::Remote(Remote::Lost(AWAY)),
    remote_scrolled_up_open_again: Shown::Remote(Remote::Again),
    remote_undelivered: Shown::Remote(Remote::Undelivered { beside: false }),
    remote_undelivered_beside: Shown::Remote(Remote::Undelivered { beside: true }),
    remote_without_a_screen: Shown::Remote(Remote::Never(AWAY)),
    remote_refused: Shown::Remote(Remote::Lost(REFUSED)),
    remote_machine_away: Shown::Remote(Remote::Away),
    remote_unreported: Shown::Remote(Remote::Unreported),
}
