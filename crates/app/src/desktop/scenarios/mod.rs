//! Shared black-box scenario harness for end-to-end desktop tests.
//!
//! Scenarios mount real [`Browser`] windows over isolated [`Store`] directories,
//! private [`TmuxServer`] instances, and route-table [`FakeCore`] Unix-socket
//! servers. Shell panes run `/bin/sh` with a cleared environment and a private
//! home, never the person's login shell or its files. Nothing in this module
//! reads host PATH or touches the default tmux server.

#[cfg(not(feature = "skip-shell-tests"))]
mod access;
#[cfg(not(feature = "skip-shell-tests"))]
mod core_terminals;
#[cfg(debug_assertions)]
#[cfg(not(feature = "skip-shell-tests"))]
mod decision_pictures;
#[cfg(not(feature = "skip-shell-tests"))]
mod ended_code;
#[cfg(debug_assertions)]
#[cfg(not(feature = "skip-shell-tests"))]
mod find_in_terminal;
#[cfg(not(feature = "skip-shell-tests"))]
mod first_open;
#[cfg(not(feature = "skip-shell-tests"))]
mod handover;
#[cfg(not(feature = "skip-shell-tests"))]
mod held_escape;
#[cfg(not(feature = "skip-shell-tests"))]
mod input_and_resize;
#[cfg(not(feature = "skip-shell-tests"))]
mod moved_agents;
#[cfg(not(feature = "skip-shell-tests"))]
mod pictures;
#[cfg(not(feature = "skip-shell-tests"))]
mod preview_browser;
#[cfg(not(feature = "skip-shell-tests"))]
mod reconnecting;
#[cfg(not(feature = "skip-shell-tests"))]
mod roster_redraw;
#[cfg(not(feature = "skip-shell-tests"))]
mod setup_in_front;
#[cfg(not(feature = "skip-shell-tests"))]
mod silent_machine;
#[cfg(not(feature = "skip-shell-tests"))]
mod standalone;
pub(in crate::desktop) mod studio;
#[cfg(not(feature = "skip-shell-tests"))]
mod taken_name;
#[cfg(debug_assertions)]
#[cfg(not(feature = "skip-shell-tests"))]
mod upgraded_core;
#[cfg(not(feature = "skip-shell-tests"))]
mod waiting_and_profiles;
#[cfg(not(feature = "skip-shell-tests"))]
mod workspace_views;

use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

use agent_interface_model::{Direction, Layout};
use agent_interface_store::Store;
use agent_interface_test_support::TmuxServer;
use gpui::{
    Bounds, KeyDownEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext, WindowBounds,
    WindowHandle, WindowOptions, point, px, size,
};

use super::{
    Browser, ClosePane, CloseTab, CloseWindow, DetachSession, OpenLibrary, OpenSettings, launch,
    settings, settings_window, shortcuts,
    tests::{FakeCore, FakeReply, RecordedRequest},
};
use crate::view::Disconnected;

pub(super) const SCENARIO_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn paste_chord() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-shift-v"
    }
}

pub(super) fn copy_chord() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-shift-c"
    }
}

pub(super) fn select_all_chord() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    }
}

pub(super) fn next_pane_chord() -> String {
    shortcuts::current()
        .chord(shortcuts::Command::NextPane)
        .expect("default NextPane binding")
        .to_text()
}

pub(super) fn jump_chord() -> String {
    shortcuts::current()
        .chord(shortcuts::Command::Jump)
        .expect("default Jump binding")
        .to_text()
}

pub(super) fn next_tab_chord() -> String {
    shortcuts::current()
        .chord(shortcuts::Command::NextTab)
        .expect("default NextTab binding")
        .to_text()
}

pub(super) fn next_workspace_chord() -> String {
    shortcuts::current()
        .chord(shortcuts::Command::NextWorkspace)
        .expect("default NextWorkspace binding")
        .to_text()
}

pub(super) fn register_app_actions(cx: &mut gpui::App) {
    cx.clear_key_bindings();
    cx.bind_keys(launch::application_bindings(&shortcuts::current()));
    cx.on_action(|_: &OpenSettings, cx| {
        if !launch::waiting_for_terms(cx) {
            cx.defer(settings_window::show);
        }
    });
    cx.on_action(|_: &ClosePane, cx| {
        if let Some(window) = cx.active_window() {
            cx.defer(move |cx| {
                if let Some(browser) = window.downcast::<Browser>() {
                    let _ = browser.update(cx, |browser, window, cx| {
                        browser.close_pane(window, cx);
                    });
                } else if settings_window::may_close_window(window, cx) {
                    let _ = window.update(cx, |_, window, _| window.remove_window());
                }
            });
        }
    });
    cx.on_action(|_: &CloseTab, cx| {
        if let Some(window) = cx.active_window() {
            cx.defer(move |cx| {
                if let Some(browser) = window.downcast::<Browser>() {
                    let _ = browser.update(cx, |browser, window, cx| {
                        browser.close_tab(window, cx);
                    });
                }
            });
        }
    });
    cx.on_action(|_: &DetachSession, cx| {
        if let Some(window) = cx
            .active_window()
            .and_then(|window| window.downcast::<Browser>())
        {
            cx.defer(move |cx| {
                let _ = window.update(cx, |browser, window, cx| {
                    browser.detach_focused(window, cx);
                });
            });
        }
    });
    cx.on_action(|_: &CloseWindow, cx| {
        if let Some(window) = cx.active_window() {
            cx.defer(move |cx| {
                if settings_window::may_close_window(window, cx) {
                    let _ = window.update(cx, |_, window, _| window.remove_window());
                }
            });
        }
    });
    cx.on_action(|_: &OpenLibrary, cx| {
        if launch::waiting_for_terms(cx) {
            return;
        }
        if let Some(window) = launch::browser_window(cx) {
            cx.defer(move |cx| {
                let _ = window.update(cx, |browser, _, cx| browser.pick_library(cx));
            });
        }
    });
}

/// The environment shell panes start with: `/bin/sh`, a minimal PATH and a
/// home and folders of this test process's own, as the bench's servers have.
pub(super) fn test_shell_environment() -> Result<agent_interface_tmux::shells::Environment, String>
{
    use std::os::unix::fs::DirBuilderExt;
    // Kept for the test process, one scenario under nextest, and swept by a
    // later run, as the test shell registry is.
    static ROOT: std::sync::LazyLock<std::io::Result<agent_interface_test_support::ProcessDir>> =
        std::sync::LazyLock::new(|| {
            agent_interface_test_support::process_dir(
                agent_interface_test_support::short_temp_dir(),
                "ai-home-",
            )
        });
    let root = ROOT.as_ref().map_err(|error| error.to_string())?.path();
    let private = |name: &str| -> Result<PathBuf, String> {
        let path = root.join(name);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .map_err(|error| error.to_string())?;
        Ok(path)
    };
    let home = private("home")?;
    let variables = [
        ("HOME", home.clone()),
        ("TMPDIR", private("tmp")?),
        ("XDG_CONFIG_HOME", private("config")?),
        ("XDG_DATA_HOME", private("data")?),
        ("XDG_STATE_HOME", private("state")?),
        ("XDG_CACHE_HOME", private("cache")?),
        ("XDG_RUNTIME_DIR", private("run")?),
        ("PATH", "/usr/bin:/bin:/usr/sbin:/sbin".into()),
        ("SHELL", "/bin/sh".into()),
        ("LANG", "en_US.UTF-8".into()),
    ]
    .map(|(name, value)| (name.into(), value.into_os_string()));
    // Every command names its server with -S; its private folder is also the
    // server's default namespace. On macOS its shells start with no signal
    // blocked.
    fn prepare(command: &mut std::process::Command) {
        #[cfg(target_os = "macos")]
        agent_interface_native_fs::clear_signal_mask(command);
        let folder = command
            .get_args()
            .skip_while(|arg| *arg != "-S")
            .nth(1)
            .and_then(|socket| Path::new(socket).parent())
            .map(Path::to_owned);
        if let Some(folder) = folder {
            command.env("TMUX_TMPDIR", folder);
        }
    }
    agent_interface_tmux::shells::Environment::from_variables(variables, home)
        .map(|environment| environment.prepared(prepare))
        .map_err(|error| error.to_string())
}

pub(super) fn window_options_sized(width: f32, height: f32) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(width), px(height)),
        ))),
        ..Default::default()
    }
}

/// Mount a real [`Browser`] window on `directory` and `source`, without probing
/// host PATH or host agent-browser daemons.
pub(super) fn open_browser(
    directory: Option<PathBuf>,
    source: Result<PathBuf, String>,
    profile_client: Option<crate::profiles::Client>,
    cx: &mut TestAppContext,
) -> (WindowHandle<Browser>, VisualTestContext) {
    cx.executor().allow_parking();
    settings::Settings::default().apply();
    cx.update(register_app_actions);
    let shell_environment = Some(test_shell_environment());
    let window = cx.open_window(size(px(1200.0), px(800.0)), |_, cx| {
        let mut browser = Browser {
            source: Some(source),
            shell_environment,
            navigation: Some(cx.focus_handle()),
            // Explicit client prevents refresh_profiles from probing host PATH.
            profile_client: Some(profile_client.ok_or(())),
            ..Browser::default()
        };
        browser.open(directory, cx);
        browser
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    let _ = window.update(&mut vcx, |_, window, _| window.activate_window());
    vcx.run_until_parked();
    vcx.refresh().expect("initial Browser refresh");
    (window, vcx)
}

/// Stop every watcher, poller, terminal, view, and library owned by `window`
/// before closing it so nothing real outlives `#[gpui::test]`.
pub(super) fn close_browser(window: WindowHandle<Browser>, vcx: &mut VisualTestContext) {
    let _ = window.update(vcx, |browser, window, cx| {
        browser.stop_reader(cx);
        browser.onboarding = None;
        browser.chooser = None;
        browser.jump = None;
        browser.profile_picker = None;
        browser.profile_flow = None;
        for (chooser, _) in browser.new_panes.values() {
            chooser.update(cx, |chooser, cx| chooser.set_visible(false, cx));
        }
        browser.new_panes.clear();
        for (view, _) in browser.views.values() {
            view.update(cx, |pane, cx| {
                let _ = pane.set_visible(false, true, cx);
            });
        }
        browser.views.clear();
        browser.terminals.clear();
        browser.workspace_rosters.clear();
        browser.peer_inboxes.clear();
        browser.join_requests.clear();
        browser.site_requests.clear();
        browser.command_requests.clear();
        window.remove_window();
    });
    vcx.run_until_parked();
}

#[track_caller]
pub(super) fn wait_until<V: gpui::Render + 'static>(
    vcx: &mut VisualTestContext,
    window: WindowHandle<V>,
    mut check: impl FnMut(&V, &gpui::App) -> bool,
) {
    let deadline = Instant::now() + SCENARIO_TIMEOUT;
    loop {
        vcx.run_until_parked();
        let _ = vcx.refresh();
        if window
            .read_with(vcx, |view, cx| check(view, cx))
            .expect("window open during wait_until")
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {SCENARIO_TIMEOUT:?} waiting for scenario condition"
        );
        thread::yield_now();
    }
}

/// Let `end` end the session shown in `pane`, and wait until the pane has acted
/// on that. It is heard rather than looked for, as the pane may try again, and
/// show another session, before anybody looks. What was typed into the ended
/// session has been sent or refused by then too: its own thread says so, which
/// a test that moves the clock on must not overtake.
#[track_caller]
pub(super) fn end_session(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    pane: &str,
    end: impl FnOnce(),
) {
    let ended = Rc::new(Cell::new(false));
    let heard = ended.clone();
    let (view, _listening) = window
        .update(vcx, |browser, _, cx| {
            let view = browser.terminals[pane].read(cx).terminal_view();
            let view = view.expect("the pane shows a session");
            let listening = cx.subscribe(&view, move |_, _, _: &Disconnected, _| heard.set(true));
            (view, listening)
        })
        .unwrap();
    end();
    wait_until(vcx, window, |_, cx| {
        ended.get() && view.read(cx).input_answered()
    });
}

pub(super) fn wait_for_browser_loaded(window: WindowHandle<Browser>, vcx: &mut VisualTestContext) {
    wait_until(vcx, window, |browser, _| {
        !browser.loading && (browser.layout.is_some() || browser.error.is_some())
    });
}

pub(super) fn wait_for_save(window: WindowHandle<Browser>, vcx: &mut VisualTestContext) {
    wait_until(vcx, window, |browser, _| !browser.saving);
}

pub(super) fn wait_for_request(
    core: &FakeCore,
    vcx: &mut VisualTestContext,
    since: usize,
    method: &str,
    path: &str,
) -> RecordedRequest {
    wait_for_request_matching(core, vcx, since, method, path, |actual| actual == path)
}

pub(super) fn wait_for_request_prefix(
    core: &FakeCore,
    vcx: &mut VisualTestContext,
    since: usize,
    method: &str,
    prefix: &str,
) -> RecordedRequest {
    wait_for_request_matching(core, vcx, since, method, &format!("{prefix}*"), |actual| {
        actual.starts_with(prefix)
    })
}

fn wait_for_request_matching(
    core: &FakeCore,
    vcx: &mut VisualTestContext,
    since: usize,
    method: &str,
    description: &str,
    mut matches_path: impl FnMut(&str) -> bool,
) -> RecordedRequest {
    let expected_method = method.to_ascii_uppercase();
    let deadline = Instant::now() + SCENARIO_TIMEOUT;
    loop {
        vcx.run_until_parked();
        let _ = vcx.refresh();
        let recorded = core.requests();
        if let Some(found) = recorded.get(since..).and_then(|slice| {
            slice
                .iter()
                .find(|req| req.method == expected_method && matches_path(&req.path))
                .cloned()
        }) {
            return found;
        }
        if Instant::now() >= deadline {
            let seen: Vec<String> = recorded
                .iter()
                .enumerate()
                .map(|(i, req)| format!("#{i} {} {}", req.method, req.path))
                .collect();
            panic!(
                "timed out after {SCENARIO_TIMEOUT:?} waiting for {expected_method} {description} (since #{since}); recorded: {seen:?}"
            );
        }
        thread::yield_now();
    }
}

/// Press and let go there, as the `clicks`th of quick presses in one place.
#[cfg(debug_assertions)]
pub(super) fn press(vcx: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>, clicks: usize) {
    vcx.simulate_event(gpui::MouseDownEvent {
        position: at,
        modifiers: gpui::Modifiers::none(),
        button: gpui::MouseButton::Left,
        click_count: clicks,
        first_mouse: false,
    });
    vcx.simulate_event(gpui::MouseUpEvent {
        position: at,
        modifiers: gpui::Modifiers::none(),
        button: gpui::MouseButton::Left,
        click_count: clicks,
    });
    vcx.run_until_parked();
    vcx.refresh().expect("draw after a press");
}

/// Whether the tab shows only its focused pane.
#[cfg(debug_assertions)]
pub(super) fn is_expanded(window: WindowHandle<Browser>, vcx: &VisualTestContext) -> bool {
    window
        .read_with(vcx, |browser, _| {
            browser.layout.as_ref().unwrap().model().focus_mode()
        })
        .expect("read browser")
}

/// Two quick presses on the free part of a pane's header expand it, and two
/// more bring the others back.
#[cfg(debug_assertions)]
pub(super) fn assert_free_part_expands(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    at: gpui::Point<gpui::Pixels>,
) {
    for expanded in [true, false] {
        press(vcx, at, 1);
        press(vcx, at, 2);
        assert_eq!(is_expanded(window, vcx), expanded);
    }
}

pub(super) fn reload_layout(dir: &Path) -> Layout {
    let store = Store::open_existing_writable(dir).expect("open saved layouts.db");
    store.load().expect("load layouts.db").model().clone()
}

/// Drop guard that stops the private test-only ordinary-shell tmux server
/// created for `dir` (in a test process's registry folder) even if a test panics.
pub(super) struct LibraryShellGuard(PathBuf);

impl LibraryShellGuard {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self(dir)
    }
}

impl Drop for LibraryShellGuard {
    fn drop(&mut self) {
        kill_library_shell_server(&self.0);
    }
}

/// Stop the private test-only ordinary-shell tmux server created for `dir`
/// (in a test process's registry folder), if any, without ever touching any non-test server.
pub(super) fn kill_library_shell_server(dir: &Path) {
    let Ok(resolved) = crate::library::library_directory(Some(dir)) else {
        return;
    };
    let Ok(Some((socket, _))) = crate::library::existing_shell_sessions(&resolved) else {
        return;
    };
    let in_test_registry = socket
        .strip_prefix(agent_interface_test_support::short_temp_dir())
        .ok()
        .and_then(|rest| rest.components().next())
        .and_then(|first| first.as_os_str().to_str())
        .is_some_and(|first| first.starts_with(crate::library::TEST_REGISTRY));
    if !in_test_registry {
        eprintln!("refusing to stop non-test tmux socket {}", socket.display());
        return;
    }
    let Some(parent) = socket.parent() else {
        return;
    };
    let Ok(tmux_bin) = agent_interface_tmux::connection::tmux_binary() else {
        return;
    };
    let _ = std::process::Command::new(tmux_bin)
        .env("TMUX_TMPDIR", parent)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .args(["-S"])
        .arg(&socket)
        .arg("kill-server")
        .output();
}

pub(super) fn wait_for_terminal_ready(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    leaf_id: &str,
) {
    wait_until(vcx, window, |browser, cx| {
        browser
            .terminals
            .get(leaf_id)
            .and_then(|term| term.read(cx).terminal_view())
            .is_some_and(|view| view.read(cx).screen_size().is_some())
    });
}

pub(super) fn terminal_screen_text(
    window: WindowHandle<Browser>,
    vcx: &VisualTestContext,
    leaf_id: &str,
) -> String {
    window
        .read_with(vcx, |browser, cx| {
            browser
                .terminals
                .get(leaf_id)
                .and_then(|term| term.read(cx).terminal_view())
                .map(|view| view.read(cx).screen_text())
                .unwrap_or_default()
        })
        .expect("read terminal screen text")
}

pub(super) fn terminal_screen_cursor(
    window: WindowHandle<Browser>,
    vcx: &VisualTestContext,
    leaf_id: &str,
) -> Option<(u16, u16)> {
    window
        .read_with(vcx, |browser, cx| {
            browser
                .terminals
                .get(leaf_id)
                .and_then(|term| term.read(cx).terminal_view())
                .and_then(|view| view.read(cx).screen_cursor())
        })
        .expect("read terminal screen cursor")
}

pub(super) fn terminal_screen_size(
    window: WindowHandle<Browser>,
    vcx: &VisualTestContext,
    leaf_id: &str,
) -> Option<(u16, u16)> {
    window
        .read_with(vcx, |browser, cx| {
            browser
                .terminals
                .get(leaf_id)
                .and_then(|term| term.read(cx).terminal_view())
                .and_then(|view| view.read(cx).screen_size())
        })
        .expect("read terminal screen size")
}

fn prompt_visible(text: &str, cursor: Option<(u16, u16)>, cols: Option<u16>) -> bool {
    let Some((col, row)) = cursor else {
        return false;
    };
    let Some((last_non_empty_row, last_line)) = text
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .last()
    else {
        return false;
    };
    if col > 0 && usize::from(row) == last_non_empty_row {
        return true;
    }
    // A prompt whose length is an exact multiple of the pane width (e.g. a long
    // bash PS1 ending with "$ " at the right edge) wraps the cursor to col 0 on
    // the following row.
    col == 0
        && usize::from(row) == last_non_empty_row + 1
        && cols.is_some_and(|c| c > 1 && last_line.trim_end().chars().count() + 1 >= usize::from(c))
}

fn wait_for_prompt_ready(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    leaf_id: &str,
    settle: Duration,
) {
    wait_for_terminal_ready(window, vcx, leaf_id);
    let deadline = Instant::now() + SCENARIO_TIMEOUT;
    let mut last_state: Option<(String, Option<(u16, u16)>)> = None;
    let mut stable_since: Option<Instant> = None;
    loop {
        vcx.run_until_parked();
        let _ = vcx.refresh();
        let text = terminal_screen_text(window, vcx, leaf_id);
        let cursor = terminal_screen_cursor(window, vcx, leaf_id);
        let cols = terminal_screen_size(window, vcx, leaf_id).map(|(c, _)| c);
        if prompt_visible(&text, cursor, cols) {
            let current = (text, cursor);
            if last_state.as_ref() == Some(&current) {
                if stable_since.is_some_and(|since| since.elapsed() >= settle) {
                    return;
                }
            } else {
                last_state = Some(current);
                stable_since = Some(Instant::now());
            }
        } else {
            last_state = None;
            stable_since = None;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for shell prompt on pane {leaf_id}; cursor={cursor:?} screen:\n{}",
            terminal_screen_text(window, vcx, leaf_id)
        );
        thread::yield_now();
    }
}

/// Wait until a freshly started login shell has drawn its prompt and settled so
/// readline/zle `TCSAFLUSH` cannot discard subsequently typed keystrokes.
pub(super) fn wait_for_shell_prompt_ready(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    leaf_id: &str,
) {
    wait_for_prompt_ready(window, vcx, leaf_id, Duration::from_millis(300));
}

/// Wait until a minimal `sh` session started via [`start_tmux_session`] has
/// printed its interactive prompt after its banner and settled.
pub(super) fn wait_for_sh_prompt_ready(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    leaf_id: &str,
) {
    wait_for_prompt_ready(window, vcx, leaf_id, Duration::from_millis(50));
}

fn capture_pane_diagnostic(
    window: WindowHandle<Browser>,
    vcx: &VisualTestContext,
    leaf_id: &str,
) -> String {
    let info = window
        .read_with(vcx, |browser, cx| {
            let term = browser.terminals.get(leaf_id)?.read(cx);
            let socket = term.tmux_socket()?.to_path_buf();
            let session = term
                .target
                .leaf
                .attachment
                .as_ref()
                .map(|a| a.session.clone())
                .or_else(|| crate::library::ordinary_session(&term.target.leaf.id))?;
            Some((socket, session))
        })
        .ok()
        .flatten();
    let Some((socket, session)) = info else {
        return "<no tmux socket/session attached>".to_owned();
    };
    let Some(parent) = socket.parent() else {
        return "<tmux socket has no parent dir>".to_owned();
    };
    let Ok(tmux_bin) = agent_interface_tmux::connection::tmux_binary() else {
        return "<tmux binary unavailable>".to_owned();
    };
    match std::process::Command::new(tmux_bin)
        .env("TMUX_TMPDIR", parent)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .args(["-S"])
        .arg(&socket)
        .args([
            "capture-pane",
            "-p",
            "-J",
            "-S",
            "-",
            "-t",
            &format!("={session}:"),
        ])
        .output()
    {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        Ok(out) => format!(
            "<tmux capture-pane exited {:?}: {}>",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        ),
        Err(err) => format!("<tmux capture-pane error: {err}>"),
    }
}

#[track_caller]
pub(super) fn wait_for_terminal_text(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    leaf_id: &str,
    needle: &str,
) {
    let deadline = Instant::now() + SCENARIO_TIMEOUT;
    loop {
        vcx.run_until_parked();
        let _ = vcx.refresh();
        let text = terminal_screen_text(window, vcx, leaf_id);
        if text.contains(needle) {
            return;
        }
        if Instant::now() >= deadline {
            let tmux_cap = capture_pane_diagnostic(window, vcx, leaf_id);
            let cursor = terminal_screen_cursor(window, vcx, leaf_id);
            panic!(
                "timed out waiting for {needle:?} on terminal pane {leaf_id} (cursor={cursor:?});\n--- app screen ---\n{text}\n--- tmux capture-pane -p -J -S - ---\n{tmux_cap}"
            );
        }
        thread::yield_now();
    }
}

pub(super) fn focus_terminal_pane(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    leaf_id: &str,
) {
    wait_for_terminal_ready(window, vcx, leaf_id);
    window
        .update(vcx, |browser, window, cx| {
            if let Some(layout) = &mut browser.layout {
                layout.navigate_mut(|m| m.choose_pane(leaf_id));
            }
            if let Some(term) = browser.terminals.get(leaf_id).cloned() {
                term.update(cx, |term, cx| term.focus_terminal(window, cx));
            }
            cx.notify();
        })
        .expect("focus terminal pane");
    vcx.refresh().expect("refresh after focus");
    vcx.run_until_parked();
}

/// Simulate typing printable ASCII text into the focused `TerminalView` as real
/// key-down events (matching how `TerminalView::key_down` receives keyboard input).
pub(super) fn type_terminal_text(vcx: &mut VisualTestContext, text: &str) {
    for ch in text.chars() {
        let s = ch.to_string();
        let keystroke = Keystroke {
            modifiers: Modifiers {
                shift: ch.is_ascii_uppercase(),
                ..Modifiers::none()
            },
            key: if ch == ' ' {
                "space".into()
            } else {
                s.to_ascii_lowercase()
            },
            key_char: Some(s),
        };
        vcx.simulate_event(KeyDownEvent {
            keystroke,
            is_held: false,
            prefer_character_input: false,
        });
    }
    vcx.run_until_parked();
}

pub(super) fn type_terminal_command(vcx: &mut VisualTestContext, command: &str) {
    type_terminal_text(vcx, command);
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
}

/// Print `{prefix}{suffix}` in the focused shell with a leading hard newline
/// (preventing auto-margin soft-wrap joining if `len(PS1) + len(command)` lands
/// on an exact multiple of the pane width) and trailing blank lines (preventing
/// GNU Readline's `SIGWINCH` redraw after a split-widen reflow from overwriting
/// the marker row immediately above a wrapped prompt).
pub(super) fn print_terminal_marker(vcx: &mut VisualTestContext, prefix: &str, suffix: &str) {
    type_terminal_command(
        vcx,
        &format!("printf '\\n{prefix}%s\\n\\n\\n\\n\\n' {suffix}"),
    );
}

/// Seed safe empty default routes on a [`FakeCore`] so unrelated workspace
/// background pollers (join requests, peer inbox, runs, swarms, presence) answer
/// cleanly with 200 JSON while tests override only the endpoints they exercise.
pub(super) fn route_default_core(server: &FakeCore) {
    use serde_json::json;
    server.route(
        "GET",
        "/api/agents",
        FakeReply::ok(json!({ "items": [], "total": 0 })),
    );
    server.route("GET", "/api/swarms", FakeReply::ok(json!({ "items": [] })));
    server.route("GET", "/api/runs", FakeReply::ok(json!({ "items": [] })));
    server.route(
        "GET",
        "/api/profile/join-requests",
        FakeReply::ok(json!({ "requests": [] })),
    );
    server.route(
        "GET",
        "/api/presence",
        FakeReply::ok(json!({ "state": "active", "set_at": "2026-11-28T22:15:00Z" })),
    );
    server.route(
        "GET",
        "/api/decisions",
        FakeReply::ok(json!({ "items": [], "next_before_id": null })),
    );
    server.route(
        "GET",
        "/api/policies",
        FakeReply::ok(json!({ "items": [] })),
    );
    server.route(
        "GET",
        "/api/browsers",
        FakeReply::ok(json!({ "items": [] })),
    );
    server.route(
        "GET",
        "/api/documents?limit=100",
        FakeReply::ok(json!({ "items": [], "has_more": false, "next_before_id": null })),
    );
    server.route(
        "GET",
        "/api/sheets?limit=50",
        FakeReply::ok(json!({ "items": [], "next_cursor": null })),
    );
}

/// Bind `workspaces[workspace_index]` in an open [`Browser`] to `server` so
/// `Browser::render` starts real `LiveAgents`, `join_requests::Requests`, and
/// `peer_inbox::Inbox` polling `server`.
pub(super) fn bind_workspace(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    workspace_index: usize,
    server: &FakeCore,
) {
    window
        .update(vcx, |browser, _, cx| {
            let space = browser
                .layout
                .as_ref()
                .expect("loaded layout")
                .model()
                .workspaces[workspace_index]
                .clone();
            assert!(
                browser.workspace_profiles.bind(&space, server.connection()),
                "bind workspace {} to {}",
                space.id,
                server.profile_id()
            );
            cx.notify();
        })
        .expect("bind workspace");
    vcx.refresh().expect("refresh after workspace bind");
    vcx.run_until_parked();
}

/// Create a [`Store`] in `dir` pre-populated with `workspaces` (name, optional
/// `profile_id`, empty initial tab flag) so tests that start from a bound
/// multi-workspace library open directly onto it.
pub(super) fn seed_library(dir: &Path, workspaces: &[(&str, Option<&str>, bool)]) -> Layout {
    drop(Store::open_or_create(dir).expect("create layouts.db"));
    let mut store = Store::open_existing_writable(dir).expect("open layouts.db");
    let mut base = store.load().expect("load layouts.db");
    let mut model = base.model().clone();
    let cwd = dir.to_string_lossy().into_owned();
    for (idx, (name, profile_id, empty)) in workspaces.iter().enumerate() {
        if idx == 0 {
            let edit = model.edit_workspace_name().expect("initial workspace");
            assert_eq!(
                edit.apply(&mut model, name),
                agent_interface_model::RenameOutcome::Applied
            );
            model.add_tab(Some("First".into()), cwd.clone(), *empty);
        } else {
            model.add_workspace((*name).to_owned());
            model.add_tab(Some("First".into()), cwd.clone(), *empty);
        }
        model.workspaces[idx].profile_id = profile_id.map(str::to_owned);
    }
    model.choose_workspace(&model.workspaces[0].id.clone());
    let saved = store.save(&mut base, &model).expect("save seeded layout");
    assert!(!saved.conflict);
    store.load().expect("reload seeded layout").model().clone()
}

/// Open a bound [`Browser`] with a single workspace bound to `server`.
/// `Browser.source` is intentionally unavailable so bound panes must route
/// exclusively through `connection.tmux_socket()`.
pub(super) fn open_bound_browser(
    server: &FakeCore,
    empty_pane: bool,
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, WindowHandle<Browser>, VisualTestContext) {
    let dir = tempfile::tempdir().expect("create library tempdir");
    seed_library(
        dir.path(),
        &[("Workspace", Some(server.profile_id()), empty_pane)],
    );
    let (window, mut vcx) = open_browser(
        Some(dir.path().to_owned()),
        Err("no standalone tmux source".into()),
        None,
        cx,
    );
    wait_for_browser_loaded(window, &mut vcx);
    bind_workspace(window, &mut vcx, 0, server);
    (dir, window, vcx)
}

/// Create a disposable tmux session named `session` on `server` that prints
/// `banner` cleanly (with no echoed command or typeahead race) and then execs
/// an interactive `sh` ready to accept commands.
pub(super) fn start_tmux_session(server: &TmuxServer, session: &str, banner: &str) {
    server
        .run(&[
            "new-session",
            "-d",
            "-x",
            "100",
            "-y",
            "30",
            "-s",
            session,
            "sh",
            "-c",
            "printf '%s\\n' \"$1\"; exec sh",
            "_",
            banner,
        ])
        .expect("create tmux session");
}

/// Shared two-profile browser fixture for scenarios #16 and #17:
/// Workspace A (`Profile A`) and Workspace B (`Profile B`), optionally backed
/// by isolated `TmuxServer`s each running an agent session named `"worker"`.
pub(super) struct TwoProfileBrowser {
    pub dir: tempfile::TempDir,
    pub tmux_a: Option<TmuxServer>,
    pub tmux_b: Option<TmuxServer>,
    pub core_a: FakeCore,
    pub core_b: FakeCore,
    pub workspace_a: String,
    pub workspace_b: String,
    pub window: WindowHandle<Browser>,
    pub vcx: VisualTestContext,
}

impl TwoProfileBrowser {
    pub fn start(
        label_a: &str,
        label_b: &str,
        setup_a: impl FnOnce(&FakeCore),
        setup_b: impl FnOnce(&FakeCore),
        cx: &mut TestAppContext,
    ) -> Self {
        Self::start_with_mode(label_a, label_b, true, setup_a, setup_b, cx)
    }

    pub fn start_without_tmux(
        label_a: &str,
        label_b: &str,
        setup_a: impl FnOnce(&FakeCore),
        setup_b: impl FnOnce(&FakeCore),
        cx: &mut TestAppContext,
    ) -> Self {
        Self::start_with_mode(label_a, label_b, false, setup_a, setup_b, cx)
    }

    fn start_with_mode(
        label_a: &str,
        label_b: &str,
        with_tmux: bool,
        setup_a: impl FnOnce(&FakeCore),
        setup_b: impl FnOnce(&FakeCore),
        cx: &mut TestAppContext,
    ) -> Self {
        let (tmux_a, tmux_b, core_a, core_b) = if with_tmux {
            let tmux_a = TmuxServer::start().expect("start tmux A");
            let tmux_b = TmuxServer::start().expect("start tmux B");
            start_tmux_session(&tmux_a, "worker", "WORKER_A_READY");
            start_tmux_session(&tmux_b, "worker", "WORKER_B_READY");
            let core_a = FakeCore::start_with_tmux(label_a, Some(tmux_a.socket().unwrap()));
            let core_b = FakeCore::start_with_tmux(label_b, Some(tmux_b.socket().unwrap()));
            (Some(tmux_a), Some(tmux_b), core_a, core_b)
        } else {
            (
                None,
                None,
                FakeCore::start(label_a),
                FakeCore::start(label_b),
            )
        };
        route_default_core(&core_a);
        route_default_core(&core_b);
        setup_a(&core_a);
        setup_b(&core_b);

        let dir = tempfile::tempdir().expect("create two-profile library dir");
        let layout = seed_library(
            dir.path(),
            &[
                ("Workspace A", Some(core_a.profile_id()), true),
                ("Workspace B", Some(core_b.profile_id()), true),
            ],
        );
        let workspace_a = layout.workspaces[0].id.clone();
        let workspace_b = layout.workspaces[1].id.clone();

        let (window, mut vcx) = open_browser(
            Some(dir.path().to_owned()),
            Err("no standalone tmux source".into()),
            None,
            cx,
        );
        wait_for_browser_loaded(window, &mut vcx);
        bind_workspace(window, &mut vcx, 0, &core_a);
        bind_workspace(window, &mut vcx, 1, &core_b);

        Self {
            dir,
            tmux_a,
            tmux_b,
            core_a,
            core_b,
            workspace_a,
            workspace_b,
            window,
            vcx,
        }
    }

    pub fn select_workspace(&mut self, workspace_id: &str) {
        self.window
            .update(&mut self.vcx, |browser, _, cx| {
                if let Some(layout) = &mut browser.layout {
                    layout.navigate_mut(|m| m.choose_workspace(workspace_id));
                }
                cx.notify();
            })
            .expect("select workspace");
        self.vcx.refresh().expect("refresh after workspace switch");
        self.vcx.run_until_parked();
    }

    pub fn close(mut self) {
        close_browser(self.window, &mut self.vcx);
        drop(self.core_a);
        drop(self.core_b);
        drop(self.tmux_a);
        drop(self.tmux_b);
        drop(self.dir);
    }
}

/// Split the current tab in `window` and wait for the save to finish.
pub(super) fn split_current_pane(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    direction: Direction,
    empty: bool,
) -> String {
    let before: std::collections::HashSet<String> = window
        .read_with(vcx, |browser, _| {
            browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .tab()
                .unwrap()
                .tree
                .leaves()
                .into_iter()
                .map(|leaf| leaf.id.clone())
                .collect()
        })
        .expect("read leaves before split");
    window
        .update(vcx, |browser, window, cx| {
            let cwd = browser
                .directory
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "/tmp".into());
            let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
            assert!(proposed.split(direction, cwd, empty));
            browser.save_edit((base, proposed), window, cx);
        })
        .expect("split pane");
    wait_for_save(window, vcx);
    vcx.refresh().expect("refresh after split");
    window
        .read_with(vcx, |browser, _| {
            browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .tab()
                .unwrap()
                .tree
                .leaves()
                .into_iter()
                .find(|leaf| !before.contains(&leaf.id))
                .expect("newly split pane leaf")
                .id
                .clone()
        })
        .expect("read new pane id")
}
