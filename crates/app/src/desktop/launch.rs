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
    OpenLibrary, OpenSettings, PrivacyPolicy, Quit, SelectAll, TermsOfService, design,
    earlier_folders, icons, layout_edit, notes, onboarding, pro, profile_join, settings,
    settings_window, shortcuts, terms, workspace_profiles, zoom,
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
                notes::flush();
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
                            if let Some(browser) = window.downcast::<Browser>() {
                                let _ = browser.update(cx, |browser, window, cx| {
                                    browser.flush_window(window, cx)
                                });
                            }
                            let _ = window.update(cx, |_, window, _| window.remove_window());
                        }
                    });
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
                // does not pass here and cannot be refused; edits not yet
                // saved in the theme editor are then lost, as the editor's
                // "Unsaved changes" line warns.
                cx.defer(|cx| {
                    if settings_window::may_quit(cx) {
                        cx.quit();
                    }
                });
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
                        let _ = open_browser(None, source, false, cx);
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
                let result = open_browser(directory, source, first, cx);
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
                if let Err(error) = open_browser(None, source, false, cx) {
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
    onboarding: bool,
    cx: &mut App,
) -> Result<(), String> {
    open_browser_with_status(
        directory,
        source,
        onboarding,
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
        // The compact onboarding window is not the workspace's saved geometry.
        if self.onboarding.is_some() {
            return;
        }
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
        if self.onboarding.is_some() || window.is_fullscreen() || !window.is_visible() {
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

    /// Restore the workspace window when onboarding finishes: its saved or
    /// default size, and the saved maximized state. Genuine first run opens
    /// maximized; later or recovery onboarding restores the saved maximize
    /// state. A fullscreen window is not resized and an already maximized one
    /// is not zoomed.
    pub(super) fn restore_window_after_onboarding(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
        first_run: bool,
    ) {
        let t = design::tokens();
        let maximize = maximize_after_onboarding(first_run, settings::window_maximized());
        let (target, maximize) = after_onboarding_window(
            settings::window_size(),
            maximize,
            zoom::interface(),
            &t.size,
        );
        // Do not resize or zoom a fullscreen window; clear any delayed zoom so
        // leaving fullscreen does not maximize unexpectedly.
        if window.is_fullscreen() {
            self.maximize_when_shown = false;
            return;
        }
        if !window.is_maximized() {
            window.resize(target);
            super::window_controls::center_window(window);
        }
        if maximize && !window.is_maximized() {
            maximize_window_after_onboarding(window);
        }
        // The window is already on screen: never apply a second delayed zoom.
        self.maximize_when_shown = false;
        cx.notify();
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

/// The workspace window's saved size, or the default, scaled for the current
/// interface size as the window opens. A saved size never goes below the
/// minimum.
fn saved_window_size(
    saved: Option<(u32, u32)>,
    zoom: f32,
    t: &design::Size,
) -> gpui::Size<gpui::Pixels> {
    let min = size(px(t.window_min_width), px(t.window_min_height));
    saved.map_or(
        size(px(t.window_width), px(t.window_height)),
        |(width, height)| size(px(width as f32 / zoom), px(height as f32 / zoom)).max(&min),
    )
}

/// Maximize the window when onboarding finishes. gpui's test window does not
/// implement zoom; tests cover the maximize decision in
/// `after_onboarding_window`.
#[cfg(not(test))]
fn maximize_window_after_onboarding(window: &gpui::Window) {
    window.zoom_window();
}

#[cfg(test)]
fn maximize_window_after_onboarding(_window: &gpui::Window) {}

/// Whether onboarding completion maximizes the window: genuine first run
/// always does; later or recovery onboarding keeps the saved maximize state.
fn maximize_after_onboarding(first_run: bool, saved_maximized: bool) -> bool {
    first_run || saved_maximized
}

/// The size and maximize state the workspace window takes when onboarding
/// finishes.
fn after_onboarding_window(
    saved: Option<(u32, u32)>,
    maximize: bool,
    zoom: f32,
    t: &design::Size,
) -> (gpui::Size<gpui::Pixels>, bool) {
    (saved_window_size(saved, zoom, t), maximize)
}

/// The minimum size a new window opens with: compact around the onboarding
/// column during first-run onboarding, else the workspace minimum.
fn window_min_size(onboarding: bool, t: &design::Size) -> gpui::Size<gpui::Pixels> {
    let width = if onboarding {
        t.setup_window_width
    } else {
        t.window_min_width
    };
    size(px(width), px(t.window_min_height))
}

/// The size and maximize state a new window opens with. A first-run onboarding
/// window starts compact around the onboarding column and never starts
/// maximized, so workspace geometry is not saved or shown behind it.
fn initial_window_state(
    onboarding: bool,
    saved: Option<(u32, u32)>,
    maximized: bool,
    zoom: f32,
    t: &design::Size,
) -> (gpui::Size<gpui::Pixels>, bool) {
    if onboarding {
        return (size(px(t.setup_window_width), px(t.setup_stage)), false);
    }
    (saved_window_size(saved, zoom, t), maximized)
}

/// Open a native window. Another window takes the originating window's verified
/// profile connections and profile client, without resolving a different
/// provider during creation.
pub(super) fn open_browser_with_status(
    directory: Option<PathBuf>,
    source: Result<PathBuf, String>,
    onboarding: bool,
    workspace_profiles: workspace_profiles::Registry,
    profile_client: Option<Result<crate::profiles::Client, ()>>,
    cx: &mut App,
) -> Result<(), String> {
    let t = design::tokens();
    let min = window_min_size(onboarding, &t.size);
    let (initial, maximize) = initial_window_state(
        onboarding,
        settings::window_size(),
        settings::window_maximized(),
        zoom::interface(),
        &t.size,
    );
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
            browser.open(directory, window, cx);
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
            // edits, then keep a size still settling.
            let (handle, closing) = (window.window_handle(), cx.entity().downgrade());
            window.on_window_should_close(cx, move |window, cx| {
                let may = settings_window::may_close_window(handle, cx);
                if may {
                    let _ = closing.update(cx, |browser, cx| browser.flush_window(window, cx));
                }
                may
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn onboarding_window_starts_compact_and_normal_windows_keep_saved_geometry() {
        // Normal and secondary windows pass onboarding false and keep saved or
        // default workspace geometry even while first-run onboarding is pending.
        let t = design::tokens();
        let compact = size(px(t.size.setup_window_width), px(t.size.setup_stage));

        // Onboarding ignores saved geometry, never starts maximized, and uses
        // a minimum width around the onboarding column.
        let (initial, maximize) = initial_window_state(true, Some((1400, 900)), true, 1.5, &t.size);
        assert_eq!(initial, compact);
        assert!(!maximize);
        assert_eq!(
            window_min_size(true, &t.size),
            size(px(t.size.setup_window_width), px(t.size.window_min_height))
        );
        assert_eq!(
            window_min_size(false, &t.size),
            size(px(t.size.window_min_width), px(t.size.window_min_height))
        );

        // A normal launch uses the saved size divided by the interface scale
        // and keeps the saved maximize state.
        let (initial, maximize) =
            initial_window_state(false, Some((1400, 900)), true, 2.0, &t.size);
        assert_eq!(initial, size(px(700.0), px(450.0)));
        assert!(maximize);

        // A saved size smaller than the minimum clamps to it.
        let (initial, maximize) =
            initial_window_state(false, Some((100, 100)), false, 1.0, &t.size);
        assert_eq!(
            initial,
            size(px(t.size.window_min_width), px(t.size.window_min_height))
        );
        assert!(!maximize);

        // Without a saved size, a normal launch uses the default size.
        let (initial, maximize) = initial_window_state(false, None, false, 1.0, &t.size);
        assert_eq!(
            initial,
            size(px(t.size.window_width), px(t.size.window_height))
        );
        assert!(!maximize);

        // Restoring after onboarding uses the same saved-size calculation.
        assert_eq!(
            saved_window_size(Some((1040, 700)), 1.0, &t.size),
            size(px(1040.0), px(700.0))
        );

        // Genuine first run opens maximized even when not saved as maximized,
        // using the saved or default size as its restore target.
        let (after, maximize) = after_onboarding_window(
            Some((1040, 700)),
            maximize_after_onboarding(true, false),
            1.0,
            &t.size,
        );
        assert_eq!(after, size(px(1040.0), px(700.0)));
        assert!(maximize);
        let (after, maximize) =
            after_onboarding_window(None, maximize_after_onboarding(true, false), 1.0, &t.size);
        assert_eq!(
            after,
            size(px(t.size.window_width), px(t.size.window_height))
        );
        assert!(maximize);

        // Later or recovery onboarding keeps the saved maximize state.
        assert!(maximize_after_onboarding(true, false));
        assert!(maximize_after_onboarding(false, true));
        assert!(!maximize_after_onboarding(false, false));

        // Saved sizes clamp to the minimum as before.
        let (after, _) = after_onboarding_window(
            Some((100, 100)),
            maximize_after_onboarding(true, false),
            1.0,
            &t.size,
        );
        assert_eq!(
            after,
            size(px(t.size.window_min_width), px(t.size.window_min_height))
        );
    }
}
