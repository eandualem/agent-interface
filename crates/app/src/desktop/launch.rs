//! Application startup, menu setup, key bindings, and window bootstrap.

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use gpui::{
    App, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds, WindowOptions, point,
    prelude::*, px, size,
};

#[cfg(target_os = "linux")]
use super::views;
use super::{
    APP_ID, Browser, ClosePane, CloseTab, CloseWindow, Copy, DetachSession, NewProfile, NewWindow,
    OpenLibrary, OpenSettings, PrivacyPolicy, Quit, SelectAll, TermsOfService, design, drafts,
    earlier_folders, icons, layout_edit, notes, onboarding, pro, profile_join, settings,
    settings_window, shortcuts, terms, views::code, workspace_profiles, zoom,
};

/// Open the native workspace window and connect its saved, existing sessions.
/// An absent directory uses the shared library's normal path lookup.
pub fn run(directory: Option<PathBuf>) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    views::artifact_web::initialize_linux()?;
    let source = crate::sessions::source_socket(None).map_err(|e| e.to_string());
    let earlier = earlier_folders::Offer::at_launch(directory.as_deref());
    let has_folder_step = !matches!(earlier, Ok(None));
    let preferences = settings::load();
    preferences.apply();
    if let Some(settings) = settings::path() {
        agent_interface_code::git::keep_own_config_in(settings.with_file_name("git"));
    }
    // On Linux the log and data roots can coincide. Reserve neither destination
    // while the person is deciding what to do with the earlier folders.
    let logging = Rc::new(RefCell::new(if has_folder_step {
        None
    } else {
        crate::diagnostics::start(preferences.logging)
    }));
    #[cfg(target_os = "macos")]
    {
        use rustix::process::{Resource, getrlimit, setrlimit};

        // Launch Services commonly starts a desktop app with 256 descriptors.
        // Each retained tmux client keeps two pipes, even when its tab is hidden.
        let mut files = getrlimit(Resource::Nofile);
        if files.current == Some(256) {
            files.current = Some(files.maximum.unwrap_or(1024).min(1024));
            if let Err(error) = setrlimit(Resource::Nofile, files) {
                tracing::warn!(%error, "Could not raise the desktop file descriptor limit");
            }
        }
    }
    let failure = Rc::new(RefCell::new(None));
    let opened = Rc::clone(&failure);
    let failure_message = Rc::clone(&failure);
    gpui::Application::with_platform(zoom::platform())
        .with_assets(icons::Assets)
        .run(move |cx: &mut App| {
            cx.set_app_identity(APP_ID, "Agent Interface");
            if cfg!(target_os = "linux") && cx.graphical_environment().is_none() {
                *opened.borrow_mut() =
                    Some("the workspace browser requires a graphical desktop".into());
                // Linux's event loop resets its stop flag when run() begins, after
                // this launch callback. Request exit on its first dispatched task.
                cx.spawn(async |cx| cx.update(|cx| cx.quit())).detach();
                return;
            }
            #[cfg(target_os = "linux")]
            views::artifact_web::pump_linux(cx);
            configure_menu(cx);
            let quit_logging = Rc::clone(&logging);
            cx.on_app_quit(move |cx| {
                // The synchronous observer runs before GPUI's short async quit
                // deadline. These workers finish without a foreground update.
                flush_windows(cx);
                layout_edit::finish_saves(std::time::Duration::from_secs(10));
                settings::finish_saves(std::time::Duration::from_secs(2));
                super::views::seen::finish_saves(std::time::Duration::from_secs(2));
                code::finish_saves(std::time::Duration::from_secs(2), cx);
                notes::flush();
                let _ = drafts::flush_all();
                // AppKit termination does not unwind the run() stack. Drain
                // diagnostics here, after the workers have logged their saves.
                drop(quit_logging.borrow_mut().take());
                std::future::ready(())
            })
            .detach();
            // Defer: a window that is dispatching this action cannot be updated
            // until dispatch returns.
            // While the terms wait for an answer, nothing else opens.
            cx.on_action(|_: &OpenSettings, cx| {
                if !waiting_for_terms(cx) {
                    cx.defer(settings_window::show)
                }
            });
            cx.on_action(|_: &NewProfile, cx| {
                if !waiting_for_terms(cx) {
                    cx.defer(new_profile)
                }
            });
            cx.on_action(|_: &TermsOfService, cx| cx.open_url(terms::TERMS_URL));
            cx.on_action(|_: &PrivacyPolicy, cx| cx.open_url(terms::PRIVACY_URL));
            cx.on_action(|_: &ClosePane, cx| {
                if let Some(window) = cx.active_window() {
                    cx.defer(move |cx| {
                        if let Some(browser) = window.downcast::<Browser>() {
                            let _ = browser.update(cx, |browser, window, cx| {
                                browser.close_pane(window, cx);
                            });
                        } else {
                            close_window(window, cx);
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
                    cx.defer(move |cx| close_window(window, cx));
                }
            });
            // The source chooses its library at launch; keep the native choice in
            // the application menu rather than in the panel.
            cx.on_action(|_: &OpenLibrary, cx| {
                if waiting_for_terms(cx) {
                    return;
                }
                if let Some(window) = browser_window(cx) {
                    cx.defer(move |cx| {
                        let _ = window.update(cx, |browser, _, cx| browser.pick_library(cx));
                    });
                }
            });
            cx.on_action(|_: &Quit, cx| {
                // Deferred: the action may have come from Settings.
                // Termination by the system (the Dock's Quit, logging out)
                // does not pass here and cannot be refused; on_app_quit still
                // runs a best-effort Notes flush, while unsaved edits in the
                // theme editor or a Notes save that cannot be written are lost.
                cx.defer(quit_app);
            });
            cx.on_action(|_: &NewWindow, cx| {
                if waiting_for_terms(cx) {
                    return;
                }
                // Dispatch currently borrows the originating window. Open after it
                // returns, retaining that window's identity even if focus changes.
                // With no workspace window open, start one on the default library.
                match browser_window(cx) {
                    Some(window) => cx.defer(move |cx| {
                        let _ = window.update(cx, |browser, _, cx| browser.open_another(cx));
                    }),
                    None => cx.defer(|cx| {
                        let source =
                            crate::sessions::source_socket(None).map_err(|e| e.to_string());
                        let _ = open_browser(None, source, cx);
                    }),
                }
            });
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    // A Join page closed with the last window gives its join
                    // up; let that start before the app ends.
                    profile_join::settle_cancellations(std::time::Duration::from_secs(3));
                    cx.quit();
                }
            })
            .detach();
            // A fresh install opens with first run over the window; an explicit
            // library never does.
            let play_intro = !has_folder_step
                && directory.is_none()
                && onboarding::first_run(&preferences)
                && !preferences.intro_seen
                && preferences.setup_profile.is_none();
            let deferred_logging = has_folder_step;
            let launch = move |cx: &mut App| {
                let preferences = settings::Settings::current();
                if deferred_logging {
                    *logging.borrow_mut() = crate::diagnostics::start(preferences.logging);
                    configure_menu(cx);
                }
                let first = directory.is_none() && onboarding::first_run(&preferences);
                let core_upgrade =
                    directory.is_none() && onboarding::needs_core_setup(&preferences);
                let result = open_browser(directory, source, cx);
                if result.is_ok()
                    && let Some(handle) = browser_window(cx)
                {
                    if first {
                        let _ = handle.update(cx, |browser, window, cx| {
                            browser.start_onboarding(window, cx)
                        });
                    } else if core_upgrade {
                        let _ = handle.update(cx, |browser, window, cx| {
                            browser.check_core_upgrade_setup(window, cx)
                        });
                    }
                }
                if let Err(error) = result {
                    *opened.borrow_mut() = Some(format!("cannot open window: {error}"));
                    cx.spawn(async |cx| cx.update(|cx| cx.quit())).detach();
                    return;
                }
                pro::start(cx);
                cx.activate(true);
            };
            // Nothing opens or starts until the terms in force are accepted:
            // a fresh install, an upgrade and a changed version all ask once.
            if !has_folder_step && terms::accepted(&preferences) {
                launch(cx);
            } else if let Err(error) = terms::show(earlier, play_intro, launch, cx) {
                *failure_message.borrow_mut() = Some(format!("cannot open window: {error}"));
                cx.spawn(async |cx| cx.update(|cx| cx.quit())).detach();
            } else {
                cx.activate(true);
            }
        });
    failure.borrow_mut().take().map_or(Ok(()), Err)
}

pub(super) fn application_bindings(bindings: &shortcuts::Bindings) -> Vec<KeyBinding> {
    use shortcuts::Command;
    let mut keys = vec![
        KeyBinding::new(shortcuts::platform_key("cmd-q"), Quit, None),
        KeyBinding::new(shortcuts::platform_key("cmd-n"), NewWindow, None),
        KeyBinding::new(shortcuts::platform_key("cmd-o"), OpenLibrary, None),
        KeyBinding::new(shortcuts::platform_key("cmd-,"), OpenSettings, None),
    ];
    if cfg!(target_os = "macos") {
        keys.push(KeyBinding::new("cmd-c", Copy, None));
        keys.push(KeyBinding::new("cmd-a", SelectAll, None));
    }
    if let Some(chord) = bindings.chord(Command::ClosePane) {
        keys.push(KeyBinding::new(&chord.to_text(), ClosePane, None));
    }
    if let Some(chord) = bindings.chord(Command::CloseTab) {
        keys.push(KeyBinding::new(&chord.to_text(), CloseTab, None));
    }
    if let Some(chord) = bindings.chord(Command::Detach) {
        keys.push(KeyBinding::new(&chord.to_text(), DetachSession, None));
    }
    keys
}

/// Replace menu bindings when preferences change, removing the previous chords.
pub(super) fn configure_menu(cx: &mut App) {
    cx.clear_key_bindings();
    cx.bind_keys(application_bindings(&shortcuts::current()));
    cx.set_menus(vec![
        Menu {
            name: "Agent Interface".into(),
            items: vec![
                MenuItem::action("New Window", NewWindow),
                MenuItem::action("Open Library…", OpenLibrary),
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::action("New Profile…", NewProfile),
                MenuItem::action("Close Pane", ClosePane),
                MenuItem::action("Detach", DetachSession),
                MenuItem::action("Close Tab", CloseTab),
                MenuItem::action("Close Window", CloseWindow),
                MenuItem::action("Quit Agent Interface", Quit),
            ],
            disabled: false,
        },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::os_action("Copy", Copy, gpui::OsAction::Copy),
                MenuItem::os_action("Select All", SelectAll, gpui::OsAction::SelectAll),
            ],
            disabled: false,
        },
        Menu {
            name: "Help".into(),
            items: vec![
                MenuItem::action("Terms of Service", TermsOfService),
                MenuItem::action("Privacy Policy", PrivacyPolicy),
            ],
            disabled: false,
        },
    ]);
}

/// Feed a native menu action through the same editor path as its shortcut.
pub(super) fn edit_key(key: &str) -> gpui::KeyDownEvent {
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse(&format!("{modifier}-{key}")).expect("editing shortcut"),
        is_held: false,
        prefer_character_input: false,
    }
}

/// The terms are waiting for an answer: bring their window forward instead.
pub(super) fn waiting_for_terms(cx: &mut App) -> bool {
    let waiting = terms::pending();
    if waiting {
        terms::activate(cx);
    }
    waiting
}

/// The active workspace window, else any open one, for application commands
/// sent while another window, such as Settings, is active.
pub(super) fn browser_window(cx: &App) -> Option<gpui::WindowHandle<Browser>> {
    cx.active_window()
        .and_then(|window| window.downcast::<Browser>())
        .or_else(|| {
            cx.windows()
                .into_iter()
                .find_map(|window| window.downcast::<Browser>())
        })
}

/// New profile, from the application menu: its two screens in the active
/// workspace window, which opens if there is none.
pub(super) fn new_profile(cx: &mut App) {
    cx.spawn(async |cx| {
        let client = cx
            .background_executor()
            .spawn(async { onboarding::probe::profile_client() })
            .await;
        cx.update(|cx| {
            if browser_window(cx).is_none() {
                let source = crate::sessions::source_socket(None).map_err(|e| e.to_string());
                if let Err(error) = open_browser(None, source, cx) {
                    tracing::error!(event = "new_profile_window_failed", %error, "Cannot open a window");
                    return;
                }
            }
            if let Some(handle) = browser_window(cx) {
                let _ = handle.update(cx, |browser, window, cx| {
                    if let Some(client) = client {
                        browser.use_profile_client(client);
                    }
                    window.activate_window();
                    if !matches!(browser.profile_client, Some(Ok(_))) {
                        browser.save_notice = Some(
                            "New profile needs the agent service, which isn't answering. Try again in a moment."
                                .into(),
                        );
                        cx.notify();
                        return;
                    }
                    browser.open_profile_flow(String::new(), window, cx);
                });
            }
        });
    })
    .detach();
}

pub(super) fn open_browser(
    directory: Option<PathBuf>,
    source: Result<PathBuf, String>,
    cx: &mut App,
) -> Result<(), String> {
    open_browser_with_status(
        directory,
        source,
        workspace_profiles::Registry::default(),
        None,
        cx,
    )
}

/// The options every window opens with: centred at `initial`, no smaller
/// than `min`, titled `title`, with its window controls `controls_y` from the
/// top. On Linux the app draws the window's decorations itself.
pub(super) fn window_options(
    title: &'static str,
    initial: gpui::Size<gpui::Pixels>,
    min: gpui::Size<gpui::Pixels>,
    controls_y: f32,
    cx: &App,
) -> WindowOptions {
    WindowOptions {
        app_id: Some(APP_ID.into()),
        // A tiling window manager frames its windows itself where it can.
        window_decorations: cfg!(target_os = "linux").then_some(
            if super::window_controls::tiling_window_manager() {
                gpui::WindowDecorations::Server
            } else {
                gpui::WindowDecorations::Client
            },
        ),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, initial, cx))),
        window_min_size: Some(min),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            // The window controls sit in the panel's top strip.
            appears_transparent: true,
            traffic_light_position: Some(point(
                px(design::tokens().size.window_controls_x),
                px(controls_y),
            )),
        }),
        ..Default::default()
    }
}

/// The browser window last made active, which alone saves its geometry for
/// the next launch: changing the interface size moves every window. A
/// document's page taking the X focus leaves its window inactive, but makes
/// no other window active.
static ACTIVE_WINDOW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn window_id(window: &gpui::Window) -> u64 {
    window.window_handle().window_id().as_u64()
}

impl Browser {
    /// Keep the window's size and whether it is maximized for the next
    /// launch, once it has stopped changing. A maximized window keeps the
    /// size it had before, which it opens at when restored.
    fn remember_window(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        // A minimized window no longer says whether it is maximized.
        if window.is_fullscreen() || !window.is_visible() {
            return;
        }
        // A window manager such as Mutter ignores a request to maximize a
        // window that is not yet on screen: ask again once it is.
        if std::mem::take(&mut self.maximize_when_shown) && !window.is_maximized() {
            window.zoom_window();
            return;
        }
        // Read once settled: X11 says a window is no longer maximized only
        // after the resize that unmaximizes it.
        self.window_save = Some(cx.spawn_in(window, async move |browser, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
            let _ = browser.update_in(cx, |browser, window, cx| {
                // Saved now: nothing is left for a close to save.
                if let Some(task) = browser.window_save.take() {
                    task.detach();
                }
                browser.save_window(window, cx)
            });
        }));
    }

    /// Save a size or state still settling now, as the window closes or the
    /// app quits.
    pub(super) fn flush_window(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if self.window_save.take().is_some() {
            self.save_window(window, cx);
        }
    }

    fn save_window(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if window.is_fullscreen() || !window.is_visible() {
            return;
        }
        let maximized = window.is_maximized();
        // The size before the interface size scales it, with the
        // shadow a window drawing its own frame leaves around it, as
        // a window opens. Not with the display's correction: the
        // first window applies it again as it opens.
        if !maximized {
            let size = window.window_bounds().get_bounds().size;
            let z = zoom::interface();
            self.unmaximized_size = Some((
                (f32::from(size.width) * z).round() as u32,
                (f32::from(size.height) * z).round() as u32,
            ));
        }
        // This window's own size, not one another window left; and
        // only from the window in use.
        if ACTIVE_WINDOW.load(std::sync::atomic::Ordering::Relaxed) == window_id(window)
            && settings::set_window(self.unmaximized_size, maximized)
        {
            self.save_panel_settings("Window size not saved", cx);
        }
    }
}

/// Save every window's size or state still settling, before the app quits.
fn flush_windows(cx: &mut App) {
    for window in cx.windows() {
        if let Some(browser) = window.downcast::<Browser>() {
            let _ = browser.update(cx, |browser, window, cx| browser.flush_window(window, cx));
        }
    }
}

/// Open a native window. Another window takes the originating window's verified
/// profile connections and profile client, without resolving a different
/// provider during creation.
pub(super) fn open_browser_with_status(
    directory: Option<PathBuf>,
    source: Result<PathBuf, String>,
    workspace_profiles: workspace_profiles::Registry,
    profile_client: Option<Result<crate::profiles::Client, ()>>,
    cx: &mut App,
) -> Result<(), String> {
    let t = design::tokens();
    let min = size(px(t.size.window_min_width), px(t.size.window_min_height));
    // As the window last was: its unmaximized size, and maximized if it was.
    let initial = settings::window_size().map_or(
        size(px(t.size.window_width), px(t.size.window_height)),
        |(width, height)| {
            let z = zoom::interface();
            size(px(width as f32 / z), px(height as f32 / z)).max(&min)
        },
    );
    let maximize = settings::window_maximized();
    let mut options = window_options("Agent Interface", initial, min, t.size.controls_row_y, cx);
    if maximize {
        options.window_bounds = options
            .window_bounds
            .map(|bounds| WindowBounds::Maximized(bounds.get_bounds()));
    }
    cx.open_window(options, |window, cx| {
        onboarding::note_renderer(window, cx);
        cx.new(|cx| {
            let mut browser = Browser {
                source: Some(source),
                shell_environment: Some({
                    let environment = agent_interface_tmux::shells::Environment::capture();
                    // Shells open from background workers, which block every
                    // signal on macOS; the server and its shells would
                    // inherit that and ignore Ctrl-C.
                    #[cfg(target_os = "macos")]
                    let environment = environment.map(|environment| {
                        environment.prepared(agent_interface_native_fs::clear_signal_mask)
                    });
                    environment.map_err(|error| error.to_string())
                }),
                navigation: Some(cx.focus_handle()),
                // macOS maximizes as asked, and zooming again there would
                // undo it.
                maximize_when_shown: maximize && cfg!(target_os = "linux"),
                unmaximized_size: settings::window_size(),
                ..Browser::default()
            };
            browser.open(directory, cx);
            browser.watch_agent_browsers(cx);
            browser.workspace_profiles = workspace_profiles;
            browser.profile_client = profile_client;
            // A clicked card or row that goes away takes the focus with it, and
            // GPUI then sends keys to the window's root view, above every key
            // handler. Give the keyboard back to what still holds the element.
            cx.on_focus_lost(window, |browser, window, cx| {
                if let Some(focus) = window
                    .focus_lost_restore_target(cx)
                    .filter(|focus| !browser.quick.is_panel(focus))
                    .or_else(|| browser.navigation.clone())
                {
                    window.focus(&focus, cx);
                    // Told while the window draws, the new focus would not be
                    // drawn, and a second loss before the next frame would go unseen.
                    cx.on_next_frame(window, |_, _, cx| cx.notify());
                }
            })
            .detach();
            cx.observe_window_bounds(window, |browser, window, cx| {
                browser.remember_window(window, cx)
            })
            .detach();
            // Closed by its window manager: ask about Settings' unsaved theme
            // edits and (for the last window) unsaved Notes edits, then keep a
            // size still settling.
            let (handle, closing) = (window.window_handle(), cx.entity().downgrade());
            window.on_window_should_close(cx, move |window, cx| {
                should_close_window(handle, &closing, window, cx)
            });
            ACTIVE_WINDOW.store(window_id(window), std::sync::atomic::Ordering::Relaxed);
            cx.observe_window_activation(window, |_, window, _| {
                if window.is_window_active() {
                    ACTIVE_WINDOW.store(window_id(window), std::sync::atomic::Ordering::Relaxed);
                }
            })
            .detach();
            // Stopping the library joins its storage worker, which can wait on
            // a locked database; keep that off the UI thread when the window closes.
            cx.on_release(|browser, cx| {
                if let Some(library) = browser.library.take() {
                    cx.background_executor()
                        .spawn(async move { drop(library) })
                        .detach();
                }
            })
            .detach();
            browser
        })
    })
    .map(|_| ())
    .map_err(|error| error.to_string())
}

/// What quitting or closing the last window finishes once Notes edits settle.
#[derive(Clone, Copy)]
enum NotesExit {
    Quit,
    CloseWindow(gpui::AnyWindowHandle),
}

static NOTES_EXIT_PENDING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

struct NotesExitGuard;

impl Drop for NotesExitGuard {
    fn drop(&mut self) {
        NOTES_EXIT_PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

fn finish_close_window(window: gpui::AnyWindowHandle, cx: &mut App) {
    drafts::flush_in_background(cx);
    if let Some(browser) = window.downcast::<Browser>() {
        let _ = browser.update(cx, |browser, window, cx| browser.flush_window(window, cx));
    }
    let _ = window.update(cx, |_, window, _| window.remove_window());
}

fn close_window(window: gpui::AnyWindowHandle, cx: &mut App) {
    if cx.windows().len() <= 1 {
        confirm_notes_exit(NotesExit::CloseWindow(window), cx);
        return;
    }
    if settings_window::may_close_window(window, cx) {
        finish_close_window(window, cx);
    }
}

fn quit_app(cx: &mut App) {
    confirm_notes_exit(NotesExit::Quit, cx);
}

fn should_close_window(
    handle: gpui::AnyWindowHandle,
    closing: &gpui::WeakEntity<Browser>,
    window: &mut gpui::Window,
    cx: &mut App,
) -> bool {
    if cx.windows().len() <= 1 {
        cx.defer(move |cx| confirm_notes_exit(NotesExit::CloseWindow(handle), cx));
        return false;
    }
    if !settings_window::may_close_window(handle, cx) {
        return false;
    }
    drafts::flush_in_background(cx);
    let _ = closing.update(cx, |browser, cx| browser.flush_window(window, cx));
    true
}

/// What the person is told when unsent drafts or unsaved code could not be stored,
/// and why. `None` if both were.
fn not_stored(
    drafts: std::io::Result<()>,
    code: std::io::Result<()>,
) -> Option<(&'static str, String)> {
    const CODE: &str = "Your unsaved code could not be stored";
    let (title, why, text) = match (drafts, code) {
        (Ok(()), Ok(())) => return None,
        (Err(error), Ok(())) => (
            "Unsent drafts could not be saved",
            error.to_string(),
            "your unsent text",
        ),
        (Ok(()), Err(error)) => (CODE, error.to_string(), "your text"),
        (Err(error), Err(code)) => (
            "Unsent drafts could not be saved",
            format!("{error}\n\n{CODE}: {code}"),
            "your text",
        ),
    };
    let detail = format!("{why}\n\nRetry saving, or cancel to copy {text} before you leave.");
    Some((title, detail))
}

/// Flush unsent drafts, unsaved code and pending Notes edits off the UI thread
/// before quitting or closing the last window. If saving fails, prompt to Retry, Discard, or Cancel; then
/// check Settings once before committing discard and exit so a cancelled Notes
/// prompt never tears down open Settings state and a Settings veto never
/// discards dirty Notes.
fn confirm_notes_exit(action: NotesExit, cx: &mut App) {
    let host_of = move |cx: &App| match action {
        NotesExit::CloseWindow(window) => Some(window),
        NotesExit::Quit => browser_window(cx)
            .map(Into::into)
            .or_else(|| cx.active_window()),
    };
    if NOTES_EXIT_PENDING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        if let Some(window) = host_of(cx) {
            let _ = window.update(cx, |_, window, _| window.activate_window());
        }
        return;
    }
    let discard_label = match action {
        NotesExit::Quit => "Discard and quit",
        NotesExit::CloseWindow(_) => "Discard and close",
    };
    let another_window_open = move |cx: &mut gpui::AsyncApp| {
        matches!(action, NotesExit::CloseWindow(_)) && cx.update(|cx| cx.windows().len() > 1)
    };
    cx.spawn(async move |cx| {
        let _guard = NotesExitGuard;
        // Typing goes on while these save or ask, so a change made after its own
        // save starts them again. Leaving without saving covers only what failed.
        let typed = |cx: &mut App| (drafts::edit_generation(), code::edit_generation(cx));
        loop {
            let mut drafted = cx.update(typed);
            while !another_window_open(cx) {
                drafted = cx.update(typed);
                let storing = cx.update(code::store_unsaved);
                // Both, or an answer about the one would leave the other without a
                // word.
                let saved = cx.background_executor().spawn(async move {
                    let drafts = drafts::flush_all();
                    not_stored(drafts, storing.wait(std::time::Duration::from_secs(2)))
                });
                let Some((title, detail)) = saved.await else {
                    break;
                };
                let leave_label = match action {
                    NotesExit::Quit => "Quit without saving",
                    NotesExit::CloseWindow(_) => "Close without saving",
                };
                let Some(answer) = cx.update(|cx| {
                    host_of(cx)?
                        .update(cx, |_, window, cx| {
                            window.activate_window();
                            window.prompt(
                                gpui::PromptLevel::Warning,
                                title,
                                Some(&detail),
                                &[
                                    gpui::PromptButton::ok("Retry save"),
                                    gpui::PromptButton::new(leave_label),
                                    gpui::PromptButton::cancel("Cancel"),
                                ],
                                cx,
                            )
                        })
                        .ok()
                }) else {
                    return;
                };
                match answer.await {
                    Ok(0) => {}
                    Ok(1) => break,
                    _ => return,
                }
            }
            let mut discard = false;
            let mut generation = 0;
            loop {
                if another_window_open(cx) {
                    break;
                }
                generation = cx.update(|cx| notes::edit_generation(cx));
                let failed = cx
                    .background_executor()
                    .spawn(async { notes::flush_for_quit() })
                    .await;
                cx.update(|cx| cx.refresh_windows());
                if cx.update(|cx| notes::edit_generation(cx)) != generation {
                    continue;
                }
                let Some(reason) = failed else {
                    break;
                };
                if another_window_open(cx) {
                    break;
                }
                let detail =
                    format!("{reason}\n\nRetry saving, or discard the unsaved note changes.");
                let Some(answer) = cx.update(|cx| {
                    host_of(cx)?
                        .update(cx, |_, window, cx| {
                            window.activate_window();
                            window.prompt(
                                gpui::PromptLevel::Warning,
                                "Notes could not be saved",
                                Some(&detail),
                                &[
                                    gpui::PromptButton::ok("Retry save"),
                                    gpui::PromptButton::new(discard_label),
                                    gpui::PromptButton::cancel("Cancel"),
                                ],
                                cx,
                            )
                        })
                        .ok()
                }) else {
                    // Could not show the prompt: cancel rather than silently dropping edits.
                    return;
                };
                match answer.await {
                    Ok(0) => continue,
                    Ok(1) => {
                        if cx.update(|cx| notes::edit_generation(cx)) != generation {
                            continue;
                        }
                        discard = true;
                        break;
                    }
                    _ => return,
                }
            }
            // Final generation check, Settings gate, discard, and exit run together
            // on the UI thread with no await gap.
            let settled = cx.update(|cx| {
                let another_open =
                    matches!(action, NotesExit::CloseWindow(_)) && cx.windows().len() > 1;
                if !another_open
                    && (notes::edit_generation(cx) != generation || typed(cx) != drafted)
                {
                    return false;
                }
                let may_exit = match action {
                    NotesExit::Quit => settings_window::may_quit(cx),
                    NotesExit::CloseWindow(window) => settings_window::may_close_window(window, cx),
                };
                if !may_exit {
                    return true;
                }
                if discard && !another_open {
                    notes::discard_unsaved();
                    cx.refresh_windows();
                }
                match action {
                    NotesExit::Quit => cx.quit(),
                    NotesExit::CloseWindow(window) => finish_close_window(window, cx),
                }
                true
            });
            if settled {
                break;
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unsaved code is asked about as an unsent draft is, before the window closes.
    #[gpui::test]
    fn closing_asks_about_code_that_cannot_be_stored(cx: &mut gpui::TestAppContext) {
        // A thread of its own stores it.
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        // Below a file nothing can be stored.
        let above = folder.path().join("above");
        std::fs::write(&above, "").unwrap();
        cx.update(|cx| code::leave_unsaved_for_test(above.join("drafts"), cx));
        cx.add_empty_window();
        let close = |cx: &mut gpui::TestAppContext| {
            let window = cx.windows()[0];
            cx.update(|cx| confirm_notes_exit(NotesExit::CloseWindow(window), cx));
            cx.run_until_parked();
        };
        close(cx);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);

        std::fs::remove_file(&above).unwrap();
        std::fs::create_dir(&above).unwrap();
        close(cx);
        assert!(!cx.has_pending_prompt() && cx.windows().is_empty());
        let stored = std::fs::read_dir(above.join("drafts")).unwrap();
        assert_eq!(stored.count(), 1, "nothing was lost by the first answer");
    }

    /// There is one question, and its answer is about both.
    #[test]
    fn the_question_names_all_that_could_not_be_stored() {
        let fails = |why: &str| Err(std::io::Error::other(why.to_owned()));
        assert_eq!(not_stored(Ok(()), Ok(())), None);
        let (title, detail) = not_stored(Ok(()), fails("full")).unwrap();
        assert_eq!(title, "Your unsaved code could not be stored");
        assert!(detail.starts_with("full\n\n"), "{detail}");
        let (title, detail) = not_stored(fails("denied"), fails("full")).unwrap();
        assert_eq!(title, "Unsent drafts could not be saved");
        let both = "denied\n\nYour unsaved code could not be stored: full\n\n";
        assert!(detail.starts_with(both), "{detail}");
    }

    /// Wherever a draft is typed while the last window closes, closing asks
    /// when that draft cannot be saved.
    #[gpui::test]
    fn closing_asks_about_a_draft_typed_while_it_saves(cx: &mut gpui::TestAppContext) {
        let key = drafts::DraftKey::DecisionNote {
            decision_id: "d1".into(),
        };
        let path = drafts::profile_file_path_for_test("p1").unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "not drafts").unwrap();
        let mut asked = 0;
        for steps in 0.. {
            cx.add_empty_window();
            let window = cx.windows()[0];
            cx.update(|cx| confirm_notes_exit(NotesExit::CloseWindow(window), cx));
            for _ in 0..steps {
                cx.executor().tick();
            }
            if cx.windows().is_empty() {
                break;
            }
            let note = drafts::DraftData::DecisionNote {
                note: format!("typed after {steps} steps"),
                wording_revision: 1,
                option_id: None,
            };
            cx.update(|cx| drafts::save_draft("p1", &key, Some(note), cx));
            cx.run_until_parked();
            assert!(
                cx.has_pending_prompt(),
                "closed unasked after {steps} steps"
            );
            // Typed as the save began, it is asked about once more.
            while cx.has_pending_prompt() {
                cx.simulate_prompt_answer("Close without saving");
                cx.run_until_parked();
            }
            assert!(cx.windows().is_empty(), "asked, then closed");
            drafts::reload_profile_for_test("p1");
            asked += 1;
        }
        assert!(asked > 2, "typed between the steps of closing");
    }
}
