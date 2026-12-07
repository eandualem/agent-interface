//! Native workspace layout and existing tmux session connections.

use std::{cell::RefCell, collections::HashMap, path::PathBuf, rc::Rc};

use agent_interface_core::{
    Attachment, AttachmentTarget, Direction, Layout, Leaf, NameEdit, RenameOutcome, Tab, View,
};
use agent_interface_store::Document;
use futures::{StreamExt, channel::mpsc};
use gpui::{
    AnyElement, App, Bounds, Context, KeyBinding, Menu, MenuItem, PathPromptOptions, Task,
    TitlebarOptions, Window, WindowBounds, WindowOptions, actions, div, point, prelude::*, px,
    size,
};

use crate::library::{Library, Update, WindowLayout};
mod agent_groups;
mod agent_status;
mod browser_view;
mod chooser;
mod chooser_source;
mod creation_origin;
mod layout_edit;
mod name;
mod new_pane;
mod swarm_stage;
use chooser::{Choice, SessionChooser};
use layout_edit::{Create, Selection};
mod components;
mod connections;
mod design;
mod earlier_folders;
pub(crate) use earlier_folders::in_place_library;
mod frame;
mod icons;
mod join_requests;
mod jump;
mod menus;
mod navigation_origin;
mod onboarding;
mod pane_cards;
mod pane_drag;
mod pane_motion;
mod peer_inbox;
mod pro_banner;
mod profile_join;
mod profile_management;
mod profile_picker;
mod profile_shells;
mod recent_agents;
mod settings;
pub(crate) use settings::path as settings_path;
mod settings_pro;
mod settings_profiles;
mod settings_window;
mod shortcuts;
mod sidebar;
mod split_resize;
mod status;
mod terminal;
mod terms;
mod theme_editor;
mod themes;
mod views;
mod window_controls;
mod workspace;
mod workspace_profiles;
mod zoom;
use agent_interface_tmux::connection::SessionWindow;
use name::{NameEvent, NameField};
use terminal::{LiveTerminal, Target};

const APP_ID: &str = "io.github.eandualem.agent-interface";

actions!(
    library_browser,
    [
        /// Close the library browser without changing saved layouts or sessions.
        Quit,
        /// Open an independent native window on the current library.
        NewWindow,
        /// Choose another library folder for the active window.
        OpenLibrary,
        /// Show the Settings window.
        OpenSettings,
        /// Open first-run setup again.
        NewProfile,
        /// Close the focused pane; the last pane closes its tab.
        ClosePane,
        /// Close the selected tab, leaving its sessions under tmux's ownership.
        CloseTab,
        /// Return the focused pane to its chooser.
        DetachSession,
        /// Copy selected text in the focused reader, field or terminal.
        Copy,
        /// Select all text in the focused reader or field.
        SelectAll,
        /// Close the active window; its sessions keep running.
        CloseWindow,
        /// Open the Terms of Service on the website.
        TermsOfService,
        /// Open the Privacy Policy on the website.
        PrivacyPolicy
    ]
);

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
            cx.on_app_quit(move |_| {
                // The synchronous observer runs before GPUI's short async quit
                // deadline. These workers finish without a foreground update.
                layout_edit::finish_saves(std::time::Duration::from_secs(10));
                settings::finish_saves(std::time::Duration::from_secs(2));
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
                // Deferred: the action may have come from the Settings window.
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
                // With only Settings open, start a window on the default library.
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
            let deferred_logging = has_folder_step;
            let launch = move |cx: &mut App| {
                let preferences = settings::Settings::current();
                if deferred_logging {
                    *logging.borrow_mut() = crate::diagnostics::start(preferences.logging);
                    configure_menu(cx);
                }
                let first = directory.is_none() && onboarding::first_run(&preferences);
                let result = open_browser(directory, source, cx);
                if first
                    && result.is_ok()
                    && let Some(handle) = browser_window(cx)
                {
                    let _ = handle.update(cx, |browser, window, cx| {
                        browser.start_onboarding(window, cx)
                    });
                }
                if let Err(error) = result {
                    *opened.borrow_mut() = Some(format!("cannot open window: {error}"));
                    cx.spawn(async |cx| cx.update(|cx| cx.quit())).detach();
                    return;
                }
                pro_banner::start(cx);
                cx.activate(true);
            };
            // Nothing opens or starts until the terms in force are accepted:
            // a fresh install, an upgrade and a changed version all ask once.
            if !has_folder_step && terms::accepted(&preferences) {
                launch(cx);
            } else if let Err(error) = terms::show(earlier, launch, cx) {
                *failure_message.borrow_mut() = Some(format!("cannot open window: {error}"));
                cx.spawn(async |cx| cx.update(|cx| cx.quit())).detach();
            } else {
                cx.activate(true);
            }
        });
    failure.borrow_mut().take().map_or(Ok(()), Err)
}

fn application_bindings(bindings: &shortcuts::Bindings) -> Vec<KeyBinding> {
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
fn configure_menu(cx: &mut App) {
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
fn edit_key(key: &str) -> gpui::KeyDownEvent {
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
fn waiting_for_terms(cx: &mut App) -> bool {
    let waiting = terms::pending();
    if waiting {
        terms::activate(cx);
    }
    waiting
}

/// The active workspace window, else any open one, for application commands
/// sent while another window, such as Settings, is active.
fn browser_window(cx: &App) -> Option<gpui::WindowHandle<Browser>> {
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
fn new_profile(cx: &mut App) {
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

fn open_browser(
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

/// Open a native window. Another window takes the originating window's verified
/// profile connections and profile client, without resolving a different
/// provider during creation.
fn open_browser_with_status(
    directory: Option<PathBuf>,
    source: Result<PathBuf, String>,
    workspace_profiles: workspace_profiles::Registry,
    profile_client: Option<Result<crate::profiles::Client, ()>>,
    cx: &mut App,
) -> Result<(), String> {
    let options = WindowOptions {
        app_id: Some(APP_ID.into()),
        window_decorations: cfg!(target_os = "linux").then_some(gpui::WindowDecorations::Client),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(
                px(design::tokens().size.window_width),
                px(design::tokens().size.window_height),
            ),
            cx,
        ))),
        window_min_size: Some(size(
            px(design::tokens().size.window_min_width),
            px(design::tokens().size.window_min_height),
        )),
        titlebar: Some(TitlebarOptions {
            title: Some("Agent Interface".into()),
            // The window controls sit in the panel's top strip.
            appears_transparent: true,
            traffic_light_position: Some(point(
                px(design::tokens().size.window_controls_x),
                px(design::tokens().size.controls_row_y),
            )),
        }),
        ..Default::default()
    };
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
                ..Browser::default()
            };
            browser.open(directory, cx);
            browser.watch_agent_browsers(cx);
            browser.workspace_profiles = workspace_profiles;
            browser.profile_client = profile_client;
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

/// What a pane opened beside another shows.
enum Beside {
    View(View),
    Session(Attachment),
}

struct EditingName {
    origin: Option<navigation_origin::Origin>,
    target: Option<NameEdit>,
    tab: bool,
    field: gpui::Entity<NameField>,
    _events: gpui::Subscription,
}

#[derive(Clone)]
enum TabAction {
    Rename,
    Pin(bool),
    ReturnToShell,
    OpenTerminal,
    Detach,
    Transfer(String),
    Close,
}

#[derive(Clone)]
struct TabMenu {
    origin: Option<navigation_origin::Origin>,
    ticket: Rc<()>,
    workspace: String,
    tab: Tab,
    shell: Option<AttachmentTarget>,
    creation: Option<creation_origin::Target>,
}

impl TabMenu {
    fn shell_proposal(&self, layout: &mut WindowLayout) -> Option<(Document, Layout)> {
        let (base, mut proposed) = layout.save_snapshot();
        if !self.shell.as_ref()?.apply(&mut proposed, None) {
            return None;
        }
        let _ = layout.model_mut().retain_navigation(&proposed);
        Some((base, proposed))
    }

    fn current(&self, layout: &agent_interface_core::Layout) -> bool {
        layout.selected == self.workspace && layout.tab() == Some(&self.tab)
    }
}

struct AttachmentEdit {
    tab: String,
    pane: String,
    empty: bool,
    target: AttachmentTarget,
}

impl AttachmentEdit {
    fn capture(model: &Layout) -> Option<Self> {
        Some(Self {
            tab: model.tab()?.id.clone(),
            pane: model.pane()?.id.clone(),
            empty: model.pane()?.empty,
            target: model.attachment_target()?,
        })
    }

    fn apply(&self, model: &mut Layout, attachment: Attachment) -> bool {
        if self.empty {
            let displayed = model
                .tab()
                .is_some_and(|tab| !model.focus_mode() || tab.focus == self.pane);
            displayed && model.fill_pane(&self.tab, &self.pane, Some(attachment))
        } else {
            self.target.apply(model, Some(attachment))
        }
    }

    fn displayed(&self, model: &Layout) -> bool {
        model.tab().is_some_and(|tab| {
            tab.id == self.tab
                && (!model.focus_mode() || tab.focus == self.pane)
                && tab.tree.leaves().iter().any(|leaf| leaf.id == self.pane)
        })
    }

    fn propose_shell(&self, layout: &mut WindowLayout) -> Option<(Document, Layout)> {
        let (base, mut proposed) = layout.save_snapshot();
        let leaf = proposed
            .tab()?
            .tree
            .leaves()
            .into_iter()
            .find(|leaf| leaf.id == self.pane)?;
        if leaf.attachment.is_some() {
            return None;
        }
        let applied = if self.empty {
            self.displayed(&proposed) && proposed.fill_pane(&self.tab, &self.pane, None)
        } else {
            self.target.apply(&mut proposed, None)
        };
        if !applied {
            return None;
        }
        let _ = layout.model_mut().retain_navigation(&proposed);
        Some((base, proposed))
    }

    fn propose(
        &self,
        layout: &mut WindowLayout,
        attachment: Attachment,
    ) -> Option<(Document, Layout)> {
        let (base, mut proposed) = layout.save_snapshot();
        if !self.apply(&mut proposed, attachment) {
            return None;
        }
        // Confirmation returns selection to the captured destination, but keeps
        // its original terminal until the detached proposal has committed.
        // The caller explicitly returns keyboard focus to navigation on confirmation.
        let _ = layout.model_mut().retain_navigation(&proposed);
        Some((base, proposed))
    }
}

struct Attaching {
    connection: Option<agent_interface_roster::profiles::Connection>,
    destination: AttachmentEdit,
    source: String,
    view: gpui::Entity<SessionChooser>,
    _events: gpui::Subscription,
}

/// Remember a running swarm's server and sessions. Sessions add up, since a
/// tab opened earlier may still show a member that has left; another server
/// starts over.
fn watch_swarm(
    watched: &mut HashMap<(String, String), (String, std::collections::HashSet<String>)>,
    key: (String, String),
    source: &str,
    initiator: &str,
    members: &[String],
) {
    let (seen, sessions) = watched.entry(key).or_default();
    if seen != source {
        *seen = source.to_owned();
        sessions.clear();
    }
    sessions.extend(members.iter().cloned());
    sessions.insert(initiator.to_owned());
}

fn close_tab_proposal(
    layout: &WindowLayout,
    workspace: &str,
    tab: &str,
) -> Option<(Document, Layout)> {
    let (base, mut proposed) = layout.save_snapshot();
    if proposed.selected != workspace
        || proposed
            .workspace()?
            .tabs
            .iter()
            .any(|shown| shown.id == tab && shown.pinned)
    {
        return None;
    }
    proposed.close_tab_id(tab).then_some((base, proposed))
}

/// The edit returning `shown`, a view's pane as displayed in `workspace`
/// bound to `profile_id`, to the new-pane chooser. None when the workspace
/// or that pane has changed since, such as a view another window replaced,
/// or when the pane no longer holds `view`, the view that asked to leave.
fn leave_view_proposal(
    layout: &WindowLayout,
    workspace: &str,
    profile_id: &Option<String>,
    shown: &Leaf,
    view: &View,
) -> Option<(Document, Layout)> {
    if shown.view.as_ref() != Some(view) {
        return None;
    }
    let (base, mut proposed) = layout.save_snapshot();
    let space = proposed.workspace()?;
    if space.id != workspace || &space.profile_id != profile_id {
        return None;
    }
    let now = proposed
        .tab()?
        .tree
        .leaves()
        .into_iter()
        .find(|pane| pane.id == shown.id);
    if now != Some(shown) {
        return None;
    }
    (proposed.choose_pane(&shown.id) && proposed.detach_pane()).then_some((base, proposed))
}

fn close_pane_proposal(
    layout: &WindowLayout,
    workspace: &str,
    tab: &str,
    pane: &Leaf,
) -> Option<(Document, Layout)> {
    let (base, mut proposed) = layout.save_snapshot();
    if proposed.selected != workspace || proposed.tab()?.id != tab || proposed.pane()? != pane {
        return None;
    }
    // Closing a pinned tab's last pane would close the tab.
    if proposed.tab()?.pinned && proposed.tab()?.tree.leaf_count() == 1 {
        return None;
    }
    proposed.close_pane().then_some((base, proposed))
}

/// `label` as a tab's name: what the library rejects, such as control
/// characters and other spaces, becomes a plain space; empty, "Run".
fn tab_name(label: &str) -> String {
    use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};
    let words: Vec<String> = label
        .split(|ch: char| {
            matches!(
                ch.general_category_group(),
                GeneralCategoryGroup::Other | GeneralCategoryGroup::Separator
            )
        })
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    if words.is_empty() {
        "Run".into()
    } else {
        words.join(" ")
    }
}

#[cfg(test)]
fn saved_view(layout: &Layout, id: &str, view: &View) -> bool {
    layout.workspaces.iter().any(|workspace| {
        workspace.tabs.iter().any(|tab| {
            tab.tree
                .any_leaf(&mut |leaf| leaf.id == id && leaf.view.as_ref() == Some(view))
        })
    })
}

/// Frame-local first-match index of every leaf in a layout, avoiding repeated
/// full-layout scans during render reconciliation.
struct LeafIndex<'a> {
    by_id: HashMap<&'a str, (&'a agent_interface_core::Workspace, &'a Leaf)>,
}

impl<'a> LeafIndex<'a> {
    fn from_layout(layout: &'a Layout) -> Self {
        let mut by_id = HashMap::new();
        for space in &layout.workspaces {
            for tab in &space.tabs {
                tab.tree.for_each_leaf(&mut |leaf| {
                    by_id.entry(leaf.id.as_str()).or_insert((space, leaf));
                });
            }
        }
        Self { by_id }
    }

    fn contains_target(&self, target: &terminal::Target) -> bool {
        self.by_id
            .get(target.leaf.id.as_str())
            .is_some_and(|(space, leaf)| target.matches_entry(space, leaf))
    }

    fn has_view(&self, id: &str, view: &View) -> bool {
        self.by_id
            .get(id)
            .is_some_and(|(_, leaf)| leaf.view.as_ref() == Some(view))
    }
}

/// What a pane opening the workspace pane shows once its view appears, with
/// the workspace and profile connection it was chosen in: it opens there
/// only, never in a pane of another library, workspace or profile that
/// happens to share the pane's ID.
struct Owed {
    workspace: String,
    owner: workspace_profiles::Owner,
    opening: views::Opening,
}

impl Owed {
    /// Whether it still opens in a pane of `workspace`, owned by `owner`,
    /// that shows the workspace pane when `reports`.
    fn fits(
        &self,
        workspace: &str,
        owner: Option<&workspace_profiles::Owner>,
        reports: bool,
    ) -> bool {
        reports && self.workspace == workspace && owner == Some(&self.owner)
    }
}

/// Keep only the openings still owed: the pane's whose save is deciding
/// it, and those whose pane still `fits` them. A pane closed, made
/// something else, moved or rebound drops its opening.
fn keep_owed(
    openings: &mut HashMap<String, Owed>,
    saving: Option<&str>,
    fits: impl Fn(&str, &Owed) -> bool,
) {
    openings.retain(|pane, owed| saving == Some(pane.as_str()) || fits(pane, owed));
}

/// Cached revision keys and pane-to-workspace lookup for `Browser::render()`,
/// keeping steady and tab-switch frames free of full-library walks and
/// `LeafIndex` rebuilds.
#[derive(Default)]
struct ReconcileCache {
    /// `(structure_rev, profiles_rev)` last checked by `retire_profile_panes`.
    retire_key: Option<(Option<u64>, u64)>,
    /// `(structure_rev, profiles_rev)` last reconciled with a `LeafIndex`.
    structure_key: Option<(u64, u64)>,
    /// `(selection_rev, drag_visitor)` last checked for dropping hidden `Access` views.
    selection_key: Option<(u64, Option<String>)>,
    /// `(structure_rev, profiles_rev, roster_sig)` last used for hidden terminals.
    hidden_terms_key: Option<(u64, u64, u64)>,
    /// `(structure_rev, profiles_rev, library_generation)` last used to refresh
    /// retained view navigation-origin subscriptions.
    view_origins_key: Option<(u64, u64, u64)>,
    /// Maps each leaf ID in the current layout to its owning workspace ID.
    leaf_workspace: HashMap<String, String>,
}

struct AgentMenu {
    ticket: Rc<()>,
    origin: navigation_origin::Origin,
    connection: agent_interface_roster::profiles::Connection,
    target: navigation_origin::AgentTarget,
    name: String,
    registration_id: Option<String>,
    state: agent_status::AgentState,
    stale: bool,
    stale_reason: Option<String>,
    machine: Option<String>,
    in_flight: bool,
}

#[derive(Clone, Copy)]
enum AgentAction {
    OpenTerminal,
    Start { resume: bool },
    Stop,
    Restart { resume: bool },
}

#[derive(Default)]
struct Browser {
    library: Option<Library>,
    directory: Option<PathBuf>,
    source: Option<Result<PathBuf, String>>,
    terminals: HashMap<String, gpui::Entity<LiveTerminal>>,
    window_choices: HashMap<String, (Target, SessionWindow)>,
    layout: Option<WindowLayout>,
    error: Option<String>,
    loading: bool,
    workspace_menu: bool,
    workspace_menu_ticket: Rc<()>,
    icon_picker: bool,
    icon_ticket: Rc<()>,
    menu_at: Option<gpui::Point<gpui::Pixels>>,
    workspace_profiles: workspace_profiles::Registry,
    workspace_rosters: HashMap<
        String,
        (
            agent_interface_roster::profiles::ConnectionKey,
            agent_status::LiveAgents,
        ),
    >,
    pane_owners: HashMap<String, workspace_profiles::Owner>,
    profile_client: Option<Result<crate::profiles::Client, ()>>,
    profile_client_loading: bool,
    profile_picker_requested: bool,
    /// The requested picker chooses this workspace's profile instead of
    /// making a new workspace.
    profile_change: Option<String>,
    /// The workspace just given a profile, and the shells it left running,
    /// said once its panes close.
    binding_report: Option<(String, String)>,
    profile_picker: Option<(
        gpui::Entity<profile_picker::ProfilePicker>,
        gpui::Subscription,
    )>,
    /// First run, a layer over the whole window until it fades.
    onboarding: Option<(gpui::Entity<onboarding::Onboarding>, gpui::Subscription)>,
    /// First run asked to open its guide's pane and waits to hear how it went.
    first_open: bool,
    /// That pane is in the save now running: first run hears when it ends.
    first_open_saving: bool,
    /// First run's profile, waiting for the library to load to be bound.
    first_bind: Option<onboarding::FirstBind>,
    /// Counts the libraries this window has opened: work started under an
    /// earlier one is dropped when it ends.
    library_generation: u64,
    /// New profile, across the content area of the workspace it is made for.
    profile_flow: Option<(
        gpui::Entity<profile_management::flow::Flow>,
        gpui::Subscription,
    )>,
    /// The workspace a new profile's binding saved, with what made it, so a
    /// save that loses the workspace can make it again.
    pending_profile: Option<(
        String,
        agent_interface_roster::profiles::Connection,
        agent_interface_roster::profiles::Item,
        String,
    )>,
    /// A new profile's workspace, made once the save in progress finishes.
    bind_after_save: Option<(
        agent_interface_roster::profiles::Item,
        agent_interface_roster::profiles::Connection,
        String,
    )>,
    roster_updates: Option<gpui::Subscription>,
    jump: Option<jump::Jump>,
    /// A navigation panel drag: where it started and the width then.
    sidebar_drag: Option<(gpui::Pixels, gpui::Pixels, Option<u32>)>,
    agents_collapsed: bool,
    connections_collapsed: bool,
    peer_inboxes: HashMap<
        String,
        (
            agent_interface_roster::profiles::ConnectionKey,
            gpui::Entity<peer_inbox::Inbox>,
            gpui::Subscription,
        ),
    >,
    /// Each bound workspace's machines asking to join its profile.
    join_requests: HashMap<
        String,
        (
            agent_interface_roster::profiles::ConnectionKey,
            gpui::Entity<join_requests::Requests>,
            gpui::Subscription,
        ),
    >,
    peer_to_open: Option<(
        String,
        agent_interface_roster::profiles::ConnectionKey,
        peer_inbox::Opening,
    )>,
    reset_focus: bool,
    painted_pane_focus: Option<String>,
    navigation: Option<gpui::FocusHandle>,
    updates: Option<Task<()>>,
    editing: Option<EditingName>,
    saving: bool,
    save_failed: bool,
    save_notice: Option<String>,
    name_click: Option<(String, bool)>,
    tab_menu: Option<TabMenu>,
    agent_menu: Option<AgentMenu>,
    /// The presence picker: the workspace it was opened in and the
    /// connection of the profile it sets.
    presence_menu: Option<(String, agent_interface_roster::profiles::Connection)>,
    /// Profiles whose presence choice is on its way; another choice for
    /// one of them, over any connection, is ignored until its answer, so
    /// a late answer never overwrites a newer choice.
    presence_writing: std::collections::HashSet<String>,
    /// Whether the picker was open when the press on the pill began, so
    /// that press closes it rather than opening it again.
    presence_press_closes: bool,
    /// Why a presence choice failed, with the workspace and connection it
    /// was made for.
    presence_notice: Option<status::PresenceNotice>,
    chooser: Option<Attaching>,
    // A failed proposed edit remains detached until its transaction succeeds.
    pending_save: Option<(Document, Layout)>,
    pending_creation: Option<(Create, String)>,
    creation_from: Option<Selection>,
    /// Agents whose started work is listed under them in the navigation panel.
    expanded_agents: std::collections::HashSet<String>,
    /// Swarms, by initiator and name, folded under their open initiator.
    collapsed_swarms: std::collections::HashSet<String>,
    /// In-flight Start/Stop/Restart actions keyed by connection and agent name.
    agent_actions_in_flight:
        std::collections::HashSet<(agent_interface_roster::profiles::ConnectionKey, String)>,
    /// Swarms seen running, by workspace and swarm name, with their server
    /// and every session seen in them; kept until no tab is left to close
    /// for a finished one.
    watched_swarms: HashMap<(String, String), (String, std::collections::HashSet<String>)>,
    tabs_scroll: gpui::ScrollHandle,
    workspaces_scroll: gpui::ScrollHandle,
    /// The tab or workspace a drag is over, and whether it lands after it.
    reorder_target: Option<(String, bool)>,
    /// A drop made while a save ran, applied when that save finishes.
    queued_reorder: Option<sidebar::Reorder>,
    /// Whether the current press started a tab or workspace drag. GPUI holds
    /// back only the click of the element that owns a drag, so the clicks
    /// inside a tab row check this; it lasts until the next press.
    dragged_since_press: bool,
    shown_workspace: Option<(String, gpui::Pixels)>,
    shell_environment: Option<Result<agent_interface_tmux::shells::Environment, String>>,
    shell_after_save: Option<Leaf>,
    shell_to_open: Option<Leaf>,
    /// The profile's shells of panes being closed, ended once the close is
    /// saved and no pane holds them.
    shells_after_close: Option<(agent_interface_roster::profiles::Connection, Vec<String>)>,
    /// A workspace being deleted, whose saved peer list choices are
    /// forgotten once the deletion is saved.
    forget_after_delete: Option<String>,
    /// A close waits for its shells' check, or for the person's answer.
    close_pending: bool,
    /// The pane Open terminal asked for, focused once its shell is attached.
    terminal_to_focus: Option<String>,
    resize: Option<split_resize::Drag>,
    pane_drag: Option<pane_drag::Drag>,
    /// Panes easing to their places during and just after a pane drag.
    pane_motion: Option<pane_motion::Motion>,
    pane_bounds: Rc<RefCell<HashMap<String, Bounds<gpui::Pixels>>>>,
    split_bounds: Rc<RefCell<HashMap<String, Bounds<gpui::Pixels>>>>,
    resize_activation: Option<gpui::Subscription>,
    /// Whether the window is hidden, minimised or fully covered; its pane
    /// sources then stop reading.
    window_hidden: bool,
    /// Following the window's visibility, and saying when it closes.
    window_visibility: Option<(gpui::Subscription, gpui::Subscription)>,
    /// The view in each shown view pane, with its event subscription.
    views: HashMap<String, (gpui::Entity<views::ViewPane>, navigation_origin::ViewEvents)>,
    /// The chooser in each shown empty pane, with its event subscription.
    new_panes: HashMap<String, (gpui::Entity<new_pane::NewPane>, gpui::Subscription)>,
    /// The agent-browser sessions running on this machine, read every two seconds.
    agent_browsers: Vec<crate::agent_browser::Session>,
    _agent_browsers: Option<Task<()>>,
    /// The agent whose browser each empty pane shows. Kept only in memory:
    /// the pane is saved as an empty pane.
    browser_panes: HashMap<String, String>,
    /// The browsers Agent Backbone runs that Browser panes watch, by the key
    /// such a pane holds in place of an agent.
    watched_browsers: HashMap<String, browser_view::Watched>,
    /// The view in each shown Browser pane.
    browser_views: HashMap<String, gpui::Entity<browser_view::BrowserView>>,
    /// The Browser pane last chosen: its view gives its agent's browser the
    /// pane's size.
    browser_chosen: Option<String>,
    /// The viewport last set for each agent's page, shared by the views.
    browser_shapes: browser_view::Shapes,
    /// What each pane opening Reports & updates shows once its view appears
    /// (a section, or a document or sheet in its own), and the pane whose
    /// save is still deciding its choice.
    openings: HashMap<String, Owed>,
    section_saving: Option<String>,
    /// Revision-gated reconciliation cache for `Browser::render()`.
    reconcile: ReconcileCache,
}

impl Browser {
    fn reader_edit(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let handled = self
            .navigation
            .as_ref()
            .is_some_and(|focus| focus.is_focused(window))
            && self
                .keyboard_pane()
                .and_then(|pane| self.views.get(&pane.id))
                .is_some_and(|(view, _)| {
                    view.update(cx, |view, cx| {
                        view.key(&edit_key(key).keystroke, window, cx)
                    })
                });
        if !handled {
            cx.propagate();
        }
    }

    fn close_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.save_failed || self.close_pending {
            return;
        }
        let Some(origin) = self.selected_navigation_origin() else {
            return;
        };
        let Some(model) = self.layout.as_ref().map(WindowLayout::model) else {
            return;
        };
        let Some((tab, pane)) = model.tab().zip(model.pane()) else {
            return;
        };
        // A pinned tab's last pane stays, as the tab does.
        if tab.pinned && tab.tree.leaf_count() == 1 {
            return;
        }
        let (tab, pane) = (tab.id.clone(), pane.clone());
        let shells = self.own_shells([&pane]);
        self.close_checked(shells, window, cx, move |browser, window, cx| {
            if browser.saving || browser.save_failed {
                return false;
            }
            if let Some(update) = browser.library.as_ref().and_then(Library::take_update) {
                browser.apply(update);
            }
            let Some(proposal) = browser.close_pane_for(&origin, &tab, &pane) else {
                cx.notify();
                return false;
            };
            browser.save_edit(proposal, window, cx);
            true
        });
    }

    /// The shells the selected workspace's profile may have opened for
    /// `leaves`, one named for each, with its connection; none in a workspace
    /// without a reachable profile.
    fn own_shells<'a>(
        &self,
        leaves: impl IntoIterator<Item = &'a Leaf>,
    ) -> Option<(agent_interface_roster::profiles::Connection, Vec<String>)> {
        let space = self.layout.as_ref()?.model().workspace()?;
        let workspace_profiles::Route::Bound(connection) = self.workspace_profiles.route(space)
        else {
            return None;
        };
        let ids: Vec<String> = leaves.into_iter().map(|leaf| leaf.id.clone()).collect();
        (!ids.is_empty()).then(|| (connection.clone(), ids))
    }

    /// Close with `close` at once or, while a command runs in one of
    /// `shells`, once the person agrees to end it. `close` says whether it
    /// saved the close; the shells end after that save.
    fn close_checked(
        &mut self,
        shells: Option<(agent_interface_roster::profiles::Connection, Vec<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
        close: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> bool + 'static,
    ) {
        let Some((connection, ids)) = shells else {
            close(self, window, cx);
            return;
        };
        self.close_pending = true;
        let (socket, checked) = (connection.tmux_socket().to_owned(), ids.clone());
        let running = cx
            .background_executor()
            .spawn(async move { profile_shells::running(&socket, &checked) });
        cx.spawn_in(window, async move |this, cx| {
            let agreed = if running.await {
                let Ok(answer) = this.update_in(cx, |_, window, cx| {
                    window.prompt(
                        gpui::PromptLevel::Warning,
                        "Close this terminal?",
                        Some("A command is still running in it. Closing ends it."),
                        &[
                            gpui::PromptButton::ok("Close"),
                            gpui::PromptButton::cancel("Cancel"),
                        ],
                        cx,
                    )
                }) else {
                    return;
                };
                answer.await == Ok(0)
            } else {
                true
            };
            let _ = this.update_in(cx, |browser, window, cx| {
                browser.close_pending = false;
                if agreed {
                    browser.shells_after_close = Some((connection, ids));
                    if !close(browser, window, cx) {
                        browser.shells_after_close = None;
                        // Changed while the person was asked: say why nothing closed.
                        if browser.save_notice.is_none() {
                            browser.save_notice =
                                Some("Nothing was closed. Choose Close again.".into());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn detach_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        let Some(model) = self.layout.as_ref().map(WindowLayout::model) else {
            return;
        };
        let Some((space, leaf)) = model.workspace().zip(model.pane()) else {
            return;
        };
        let (workspace, profile_id, leaf) =
            (space.id.clone(), space.profile_id.clone(), leaf.clone());
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        let Some(layout) = &self.layout else { return };
        let (base, mut proposed) = layout.save_snapshot();
        // Detaching is a local layout edit, so an unavailable provider need not
        // be contacted. Recheck the exact displayed workspace and leaf instead.
        if !proposed
            .workspace()
            .is_some_and(|space| space.id == workspace && space.profile_id == profile_id)
            || proposed.pane() != Some(&leaf)
            || !proposed.detach_pane()
        {
            return;
        }
        self.save_edit((base, proposed), window, cx);
    }

    /// Return the view in `leaf` to the new-pane chooser, as Detach does for
    /// the focused pane. Only the pane as displayed leaves: a change to it,
    /// or to its workspace, saved meanwhile elsewhere refuses the edit.
    fn leave_view(&mut self, leaf: &str, view: &View, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        let Some(model) = self.layout.as_ref().map(WindowLayout::model) else {
            return;
        };
        let Some(space) = model.workspace() else {
            return;
        };
        let Some(shown) = model
            .tab()
            .and_then(|tab| tab.tree.leaves().into_iter().find(|pane| pane.id == leaf))
            .cloned()
        else {
            return;
        };
        let (workspace, profile_id) = (space.id.clone(), space.profile_id.clone());
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        let Some(proposal) = self
            .layout
            .as_ref()
            .and_then(|layout| leave_view_proposal(layout, &workspace, &profile_id, &shown, view))
        else {
            return;
        };
        self.save_edit(proposal, window, cx);
    }

    fn close_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tab_id(None, window, cx);
    }

    /// Close the current workspace's tab `id`, else its selected tab. A
    /// pinned tab is never closed.
    fn close_tab_id(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.save_failed || self.close_pending {
            return;
        }
        let Some(origin) = self.selected_navigation_origin() else {
            return;
        };
        let Some(model) = self.layout.as_ref().map(WindowLayout::model) else {
            return;
        };
        let tab = match &id {
            Some(id) => model
                .workspace()
                .and_then(|space| space.tabs.iter().find(|tab| &tab.id == id)),
            None => model.tab(),
        };
        let Some(tab) = tab.filter(|tab| !tab.pinned) else {
            return;
        };
        let shells = self.own_shells(tab.tree.leaves());
        let checked = shells.as_ref().map(|(_, ids)| ids.clone());
        let tab = tab.id.clone();
        self.close_checked(shells, window, cx, move |browser, window, cx| {
            if browser.saving || browser.save_failed {
                return false;
            }
            if let Some(update) = browser.library.as_ref().and_then(Library::take_update) {
                browser.apply(update);
            }
            // A pane that arrived during the check was neither checked nor
            // would its shell end.
            let now = browser
                .layout
                .as_ref()
                .and_then(|layout| layout.model().workspace())
                .and_then(|space| space.tabs.iter().find(|shown| shown.id == tab))
                .and_then(|shown| browser.own_shells(shown.tree.leaves()))
                .map(|(_, ids)| ids);
            if now != checked {
                browser.save_notice = Some("The tab changed. Choose Close Tab again.".into());
                cx.notify();
                return false;
            }
            let Some(proposal) = browser.close_tab_for(&origin, &tab) else {
                cx.notify();
                return false;
            };
            browser.save_edit(proposal, window, cx);
            true
        });
    }

    fn detach_pane(&mut self, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        let Some(layout) = &self.layout else {
            return;
        };
        let expected = target
            .connection
            .as_ref()
            .map(|c| workspace_profiles::Owner::Bound(c.connection_key()))
            .unwrap_or(workspace_profiles::Owner::Standalone);
        if self.pane_owner(&target.leaf.id).as_ref() != Some(&expected) {
            return;
        }
        let (base, mut proposed) = layout.save_snapshot();
        if !target.detach_from(&mut proposed) {
            return;
        }
        self.save_edit((base, proposed), window, cx);
    }

    /// A finished sign-in has nothing left to show, so its pane goes.
    fn close_ended_pane(&mut self, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        let Some(layout) = &self.layout else {
            return;
        };
        let shown = layout
            .model()
            .pane()
            .is_some_and(|leaf| leaf.id == target.leaf.id);
        let (base, mut proposed) = layout.save_snapshot();
        if !target.close_from(&mut proposed) {
            return;
        }
        if shown {
            self.save_edit((base, proposed), window, cx);
        } else {
            // A pane out of view closes without disturbing what the person is doing.
            self.pending_save = Some((base, proposed));
            self.save(cx);
        }
    }

    /// Save a layout edit that removes panes, leaving nothing half-edited
    /// and focus on the navigation.
    fn save_edit(
        &mut self,
        proposal: (Document, Layout),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_save = Some(proposal);
        self.editing = None;
        self.chooser = None;
        self.close_menus();
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        self.save(cx);
    }

    fn open_another(&mut self, cx: &mut Context<Self>) {
        let source = self
            .source
            .clone()
            .unwrap_or_else(|| Err("Source socket unavailable".into()));
        if let Err(error) = open_browser_with_status(
            self.directory.clone(),
            source,
            self.workspace_profiles.inherit(),
            self.profile_client.clone(),
            cx,
        ) {
            self.error = Some(format!("Cannot open window: {error}"));
            cx.notify();
        }
    }

    fn stop_reader(&mut self, cx: &mut Context<Self>) {
        self.updates = None;
        if let Some(previous) = self.library.take() {
            cx.background_executor()
                .spawn(async move { drop(previous) })
                .detach();
        }
    }

    fn open(&mut self, directory: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        self.jump = None;
        self.workspace_profiles = workspace_profiles::Registry::default();
        self.workspace_rosters.clear();
        self.pane_owners.clear();
        self.profile_picker = None;
        self.profile_picker_requested = false;
        self.profile_change = None;
        self.binding_report = None;
        self.profile_flow = None;
        // First run belongs to the default library: another library ends it,
        // unfinished, so it returns at the next launch.
        self.onboarding = None;
        self.first_open = false;
        self.first_open_saving = false;
        self.first_bind = None;
        self.library_generation += 1;
        self.pending_profile = None;
        self.bind_after_save = None;
        self.views.clear();
        self.new_panes.clear();
        // Their views go at the next draw, which frees their frames.
        self.browser_panes.clear();
        self.watched_browsers.clear();
        // Another library's panes may share these IDs.
        self.openings.clear();
        self.section_saving = None;
        self.watched_swarms.clear();
        self.editing = None;
        self.chooser = None;
        self.shell_after_save = None;
        self.shell_to_open = None;
        self.shells_after_close = None;
        self.forget_after_delete = None;
        self.resize = None;
        self.pane_drag = None;
        self.pane_motion = None;
        self.name_click = None;
        self.tab_menu = None;
        self.agent_menu = None;
        self.presence_menu = None;
        self.presence_notice = None;
        self.expanded_agents.clear();
        self.collapsed_swarms.clear();
        self.reconcile = ReconcileCache::default();
        self.agent_actions_in_flight.clear();
        self.save_notice = None;
        self.stop_reader(cx);
        self.terminals.clear();
        self.window_choices.clear();
        self.reset_focus = true;
        self.directory = directory.clone();
        self.layout = None;
        self.error = None;
        self.loading = true;
        self.start_reader(cx);
    }

    /// Focus the agent's existing pane or open a remote agent in a new tab.
    fn go_to_agent_target(
        &mut self,
        target: &navigation_origin::AgentTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = target.remote_profile.is_none() || self.remote_target_is_current(target);
        let went = if current && self.select_agent_target(target) {
            self.save_notice = None;
            true
        } else if current
            && target.remote_profile.is_some()
            && !self.saving
            && !self.save_failed
            && self.select_workspace_origin(&target.origin)
            && let Some(layout) = &self.layout
        {
            let (base, mut proposed) = layout.save_snapshot();
            let opened = proposed.add_tab(Some(target.name.clone()), "/".into(), true)
                && proposed.attach(Some(Attachment {
                    session: target.name.clone(),
                    remote_profile: target.remote_profile.clone(),
                    source_socket: None,
                }));
            if opened {
                self.creation_from = Some(Selection::capture(layout.model()));
                self.save_edit((base, proposed), window, cx);
            }
            opened
        } else {
            self.save_notice = Some("The original agent destination is unavailable.".into());
            false
        };
        // An empty pane lists the quiet agents gone to last: only those
        // actually gone to.
        if went && let Some(profile) = target.origin.profile() {
            recent_agents::went_to(profile, &target.name);
        }
        self.close_menus();
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// Show a run's view, a session on the tmux server of the profile of
    /// `origin`, the workspace its row was drawn in: the pane already showing
    /// it, else a new tab there named after `name`.
    fn open_run_view(
        &mut self,
        origin: &navigation_origin::Origin,
        session: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = navigation_origin::AgentTarget {
            origin: origin.clone(),
            name: session.to_owned(),
            remote_profile: None,
        };
        if self.select_agent_target(&target) {
            self.save_notice = None;
        } else if !self.saving
            && !self.save_failed
            && self.select_workspace_origin(origin)
            && let Some(layout) = &self.layout
            && let Some(space) = layout.model().workspace()
            && let workspace_profiles::Route::Bound(connection) =
                self.workspace_profiles.route(space)
        {
            let (base, mut proposed) = layout.save_snapshot();
            if proposed.add_tab(Some(tab_name(name)), "/".into(), true)
                && proposed.attach(Some(Attachment {
                    session: session.to_owned(),
                    remote_profile: None,
                    source_socket: connection.tmux_socket().to_str().map(str::to_owned),
                }))
            {
                self.creation_from = Some(Selection::capture(layout.model()));
                self.save_edit((base, proposed), window, cx);
            }
        } else {
            self.save_notice = Some("The run's view is unavailable.".into());
        }
        self.close_menus();
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    fn start_reader(&mut self, cx: &mut Context<Self>) {
        let directory = self.directory.clone();
        let (wake, mut woken) = mpsc::unbounded();
        match Library::start(directory, move || {
            let _ = wake.unbounded_send(());
        }) {
            Ok(library) => self.library = Some(library),
            Err(error) => {
                self.error = Some(error.to_string());
                self.loading = false;
            }
        }
        self.updates = Some(cx.spawn(async move |this, cx| {
            while woken.next().await.is_some() {
                if this
                    .update(cx, |browser, cx| {
                        if let Some(update) =
                            browser.library.as_ref().and_then(Library::take_update)
                        {
                            browser.apply(update);
                            // A hidden window draws it when it shows.
                            if !browser.window_hidden {
                                cx.notify();
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        if !self.window_hidden {
            cx.notify();
        }
    }

    fn apply(&mut self, update: Update) {
        self.loading = false;
        self.error = update.error.map(|error| error.to_string());
        if let Some(document) = update.document {
            if let Some(layout) = &mut self.layout {
                match layout.refresh(document, "layouts.db".as_ref()) {
                    Ok(result) if result.conflict => {
                        self.reset_focus = true;
                        self.error =
                            Some("The library changed. Showing the latest saved layout.".into());
                    }
                    Ok(result) => {
                        self.reset_focus |= result.active_tree_changed;
                    }
                    Err(error) => self.error = Some(error.to_string()),
                }
            } else {
                self.layout = Some(WindowLayout::new(document));
                self.reconcile = ReconcileCache::default();
            }
        }
    }

    fn begin_name(&mut self, tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        let origin = self.selected_navigation_origin();
        self.begin_name_from(tab, origin.as_ref(), window, cx);
    }

    fn begin_name_from(
        &mut self,
        tab: bool,
        origin: Option<&navigation_origin::Origin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed || self.editing.is_some() {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.selected_origin_is_current(origin) {
            self.save_notice = Some("The workspace changed. Choose Rename again.".into());
            cx.notify();
            return;
        }
        let target = self.layout.as_ref().and_then(|layout| {
            if tab {
                layout.model().edit_tab_name()
            } else {
                layout.model().edit_workspace_name()
            }
        });
        let Some(target) = target else {
            return;
        };
        self.edit_name(Some(target), tab, window, cx);
    }

    fn begin_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.save_failed || self.editing.is_some() || self.layout.is_none() {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        // Without Agent Backbone the name is typed in place, as it always was.
        if matches!(self.profile_client, Some(Err(_))) {
            self.edit_name(None, false, window, cx);
        } else {
            self.request_profile_workspace(cx);
        }
    }

    fn edit_name(
        &mut self,
        target: Option<NameEdit>,
        tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = target.as_ref().map_or("", NameEdit::name);
        let field = cx.new(|cx| NameField::new(name, window, cx));
        let events = cx.subscribe_in(&field, window, |browser, field, event, window, cx| {
            if !browser
                .editing
                .as_ref()
                .is_some_and(|edit| edit.field == *field)
            {
                return;
            }
            match event {
                NameEvent::Changed(_) => {}
                NameEvent::Save => browser.submit_name(window, cx),
                NameEvent::Cancel => {
                    if field.read(cx).focus.is_focused(window)
                        && let Some(focus) = &browser.navigation
                    {
                        window.focus(focus, cx);
                    }
                    browser.editing = None;
                    cx.notify();
                }
            }
        });
        self.workspace_menu = false;
        self.tab_menu = None;
        self.chooser = None;
        self.reset_focus = false;
        self.save_notice = None;
        self.editing = Some(EditingName {
            origin: self.selected_navigation_origin(),
            target,
            tab,
            field,
            _events: events,
        });
        cx.notify();
    }

    fn submit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self
            .selected_origin_is_current(self.editing.as_ref().and_then(|edit| edit.origin.as_ref()))
        {
            self.editing = None;
            self.save_notice = Some("The workspace changed. Edit its name again to retry.".into());
            if let Some(focus) = &self.navigation {
                window.focus(focus, cx);
            }
            cx.notify();
            return;
        }
        let (Some(edit), Some(layout)) = (&self.editing, &mut self.layout) else {
            return;
        };
        let outcome = if let Some(target) = &edit.target {
            target.apply(layout.model_mut(), edit.field.read(cx).value())
        } else if let Some(proposal) = workspace::create(layout, edit.field.read(cx).value()) {
            self.creation_from = Some(Selection::capture(layout.model()));
            self.pending_save = Some(proposal);
            RenameOutcome::Applied
        } else {
            RenameOutcome::Empty
        };
        match outcome {
            RenameOutcome::Empty => return,
            RenameOutcome::Changed => {
                self.editing = None;
                self.save_notice =
                    Some("The name or selection changed. Rename it again to retry.".into());
            }
            RenameOutcome::Applied => {
                self.editing = None;
                self.save(cx);
            }
        }
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    fn delete_workspace(
        &mut self,
        expected: &str,
        origin: Option<&navigation_origin::Origin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.selected_origin_is_current(origin) {
            self.save_notice = Some("The workspace changed. Open its options again.".into());
            cx.notify();
            return;
        }
        let Some(proposal) = self
            .layout
            .as_ref()
            .and_then(|layout| workspace::delete(layout, expected))
        else {
            self.save_notice = Some(
                "Only an empty workspace can be deleted, and one workspace must remain.".into(),
            );
            cx.notify();
            return;
        };
        self.pending_save = Some(proposal);
        // Settings are shared by every library, so only this deletion, once
        // saved, says a saved peer list choice is no longer needed.
        self.forget_after_delete = Some(expected.to_owned());
        self.workspace_menu = false;
        self.editing = None;
        self.tab_menu = None;
        self.chooser = None;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        self.save(cx);
    }

    fn create(&mut self, action: Create, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.creation_target();
        self.create_from(action, target.as_ref(), window, cx);
    }

    fn create_from(
        &mut self,
        action: Create,
        target: Option<&creation_origin::Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        if !target.is_some_and(|target| self.creation_is_current(target)) {
            self.save_notice =
                Some("The destination changed. Choose New tab or Split again.".into());
            cx.notify();
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        // A pending peer write may replace the binding without changing selection.
        if !target.is_some_and(|target| self.creation_is_current(target)) {
            self.save_notice =
                Some("The destination changed. Choose New tab or Split again.".into());
            cx.notify();
            return;
        }
        let Some(cwd) = self.launch_directory() else {
            self.save_notice = Some("Cannot read the launch directory as text.".into());
            cx.notify();
            return;
        };
        let Some(layout) = &self.layout else {
            return;
        };
        self.creation_from = Some(Selection::capture(layout.model()));
        self.pending_creation = Some((action, cwd));
        self.editing = None;
        self.chooser = None;
        self.tab_menu = None;
        self.workspace_menu = false;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        self.save(cx);
    }

    /// Where a new pane in the selected workspace starts, or none when the
    /// launch directory is not text.
    fn launch_directory(&self) -> Option<String> {
        if self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .is_some_and(|space| space.profile_id.is_some())
        {
            return Some("/".into());
        }
        // An app opened from the Dock or Finder runs in "/". New terminals
        // start in the home folder instead, as other terminal apps do.
        std::env::current_dir()
            .ok()
            .map(|path| {
                if path.as_os_str() == "/" {
                    crate::library::location::user_home(None).unwrap_or(path)
                } else {
                    path
                }
            })
            .and_then(|path| path.to_str().map(str::to_owned))
    }

    /// Show a swarm in a tab of its own, named after it: the initiator in the
    /// left half and the members tiled in the right half. A tab already
    /// carrying the swarm's name is shown instead. Nothing is started.
    fn open_swarm_tab(
        &mut self,
        (initiator, name, members): (&str, &str, &[String]),
        target: Option<&creation_origin::Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !target.is_some_and(|target| self.creation_is_current(target)) {
            self.save_notice = Some("The destination changed. Open the swarm again.".into());
            cx.notify();
            return;
        }
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return;
        };
        // A tab kept from an earlier swarm of the same name, pinned for
        // example, is not this swarm's unless it shows its members.
        let existing = space
            .tabs
            .iter()
            .find(|tab| {
                tab.name == name
                    && members.iter().all(|member| {
                        tab.tree.any_leaf(&mut |leaf| {
                            leaf.attachment
                                .as_ref()
                                .is_some_and(|attachment| attachment.session == *member)
                        })
                    })
            })
            .map(|tab| tab.id.clone());
        let key = (space.id.clone(), name.to_owned());
        let source = self.swarm_source(space);
        let cwd = self.launch_directory();
        self.close_menus();
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        if let Some(tab) = existing {
            self.reset_focus |= layout.model_mut().choose_tab(&tab);
            cx.notify();
            return;
        }
        let (Some(source), Some(cwd)) = (source, cwd) else {
            self.save_notice = Some("The workspace session source is unavailable.".into());
            cx.notify();
            return;
        };
        let attachment = |session: &str| Attachment {
            remote_profile: None,
            session: session.into(),
            source_socket: Some(source.clone()),
        };
        // The tab shows these sessions whether or not a later read lists them.
        watch_swarm(&mut self.watched_swarms, key, &source, initiator, members);
        let (base, mut proposed) = layout.save_snapshot();
        if !proposed.add_group_tab(
            name.into(),
            attachment(initiator),
            members.iter().map(|member| attachment(member)).collect(),
            cwd,
        ) {
            return;
        }
        // The new tab is not in the displayed model yet; select it once saved.
        self.creation_from = Some(Selection::capture(layout.model()));
        self.pending_save = Some((base, proposed));
        self.save(cx);
    }

    /// The tmux server holding the sessions of a workspace's swarms.
    fn swarm_source(&self, space: &agent_interface_core::Workspace) -> Option<String> {
        match self.workspace_profiles.route(space) {
            workspace_profiles::Route::Bound(connection) => {
                connection.tmux_socket().to_str().map(str::to_owned)
            }
            workspace_profiles::Route::Standalone | workspace_profiles::Route::Unavailable => None,
        }
    }

    /// Close the tabs of swarms that finished: once a list read in full no
    /// longer names a swarm seen running, a tab still showing only that swarm
    /// goes. What is running is noted on every update; closing waits until
    /// nothing else is being saved or edited. Whether it changed what the
    /// window shows: a library update taken, or a close saved.
    fn close_finished_swarm_tabs(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(layout) = &self.layout else {
            return false;
        };
        let mut read: HashMap<&str, (String, Vec<agent_interface_roster::Swarm>)> = HashMap::new();
        for space in &layout.model().workspaces {
            if let Some(swarms) = self
                .workspace_agents(space)
                .and_then(agent_status::LiveAgents::read_swarms)
                && let Some(source) = self.swarm_source(space)
            {
                read.insert(&space.id, (source, swarms));
            }
        }
        let mut watched = std::mem::take(&mut self.watched_swarms);
        let spaces = &layout.model().workspaces;
        // A list from another server says nothing about a swarm seen on this
        // one, so a workspace that changed server forgets what it watched.
        watched.retain(|(space, _), (seen, _)| {
            spaces.iter().any(|other| other.id == *space)
                && read
                    .get(space.as_str())
                    .is_none_or(|(source, _)| source == seen)
        });
        // A workspace without a readable list keeps what it watched.
        let mut finished: Vec<(String, String)> = watched
            .keys()
            .filter(|(space, _)| read.contains_key(space.as_str()))
            .cloned()
            .collect();
        for (space, (source, swarms)) in &read {
            for swarm in swarms {
                let key = ((*space).to_owned(), swarm.name.clone());
                finished.retain(|other| *other != key);
                watch_swarm(&mut watched, key, source, &swarm.initiator, &swarm.members);
            }
        }
        self.watched_swarms = watched;
        // A save started here must not overlap one the person is about to
        // make; the swarm stays watched and the next update tries again.
        if finished.is_empty()
            || self.saving
            || self.save_failed
            || self.pending_save.is_some()
            || self.editing.is_some()
            || self.resize.is_some()
            || self.pane_drag.is_some()
        {
            return false;
        }
        let applied = match self.library.as_ref().and_then(Library::take_update) {
            Some(update) => {
                self.apply(update);
                true
            }
            None => false,
        };
        let Some(layout) = &self.layout else {
            return applied;
        };
        let (base, mut proposed) = layout.save_snapshot();
        let mut closed = false;
        for key in finished {
            let (source, sessions) = &self.watched_swarms[&key];
            let sessions: Vec<&str> = sessions.iter().map(String::as_str).collect();
            if proposed.close_group_tabs(&key.0, &key.1, source, &sessions) {
                // Kept until a later read finds the tab gone, so a save the
                // library refused is tried again.
                closed = true;
            } else {
                self.watched_swarms.remove(&key);
            }
        }
        if closed {
            self.pending_save = Some((base, proposed));
            self.save(cx);
        }
        applied || closed
    }

    /// Pause the pane sources while the window is not visible; nothing is
    /// drawn then, so they are told directly. Shown again, the next frame
    /// sets them as the layout shows them, and each reads at once. The
    /// roster reads slowly only while no navigation window is visible.
    fn window_shown(
        &mut self,
        visibility: gpui::WindowVisibility,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.window_hidden = !visibility.is_visible();
        let id = window.window_handle().window_id();
        agent_status::window_shown(id, Some(visibility.is_visible()), cx);
        if let Some(attaching) = &self.chooser {
            attaching.view.read(cx).set_active(!self.window_hidden);
        }
        if self.window_hidden {
            for (view, _) in self.views.values() {
                // Paused, keeping its native page for when it shows again.
                view.read(cx).set_visible(false, false, cx);
            }
            for (chooser, _) in self.new_panes.values() {
                chooser.update(cx, |chooser, cx| chooser.set_visible(false, cx));
            }
        } else {
            cx.notify();
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(layout) = &self.layout else {
            return;
        };
        // A profile workspace's shells run on its profile's tmux server.
        let profile_shells = layout.model().workspace().and_then(|space| {
            match self.workspace_profiles.route(space) {
                workspace_profiles::Route::Bound(connection) => {
                    Some(connection.tmux_socket().to_owned())
                }
                _ => None,
            }
        });
        let previous = layout
            .model()
            .workspace()
            .filter(|space| space.profile_id.is_none() || profile_shells.is_some())
            .and_then(|_| layout.model().tab())
            .cloned();
        let creation = self.pending_creation.take();
        let (mut base, mut local) = self
            .pending_save
            .take()
            .unwrap_or_else(|| layout.save_snapshot());
        let directory = self.directory.clone();
        // Discard all pending reads before saving. A fresh reader starts only
        // after applying the result, so no older snapshot can undo the commit.
        self.stop_reader(cx);
        self.saving = true;
        self.save_failed = false;
        self.save_notice = None;
        self.error = None;
        // Closing this window does not cancel a save while the app is running.
        // SQLite and its busy timeout never run on the UI thread.
        let pending = layout_edit::PendingSave::start();
        let work = cx.background_executor().spawn(async move {
            let _pending = pending;
            let result = layout_edit::save(
                directory.as_deref(),
                &mut base,
                &mut local,
                previous.as_ref(),
                profile_shells.as_deref(),
                creation,
            );
            (base, local, result)
        });
        cx.spawn(async move |this, cx| {
            let (base, local, result) = work.await;
            let _ = this.update(cx, |browser, cx| {
                browser.saving = false;
                match result {
                    Ok(result) => {
                        if let Some(layout) = &mut browser.layout {
                            let follow = browser.creation_from.as_ref()
                                .is_some_and(|original| original.unchanged(layout.model()));
                            browser.reset_focus |= layout.saved(base, &result);
                            // A pane dropped into another tab keeps the focus it was given there.
                            if !result.conflict
                                && let Some(pane) = browser.pane_drag.as_ref().and_then(|drag| drag.landed(layout.model()))
                            {
                                browser.reset_focus |= layout.model_mut().choose_pane(pane);
                            }
                            if follow && !result.conflict {
                                layout_edit::select_created(layout.model_mut(), &local);
                                browser.reset_focus = true;
                                if let Some(space) = layout.model().workspace()
                                    && let Some(index) = space.tabs.iter().position(|tab| tab.id == space.selected)
                                { browser.tabs_scroll.scroll_to_item(sidebar::tab_row(&space.tabs, index)); }
                            }
                        }
                        browser.creation_from = None;
                        if let Some(workspace) = browser.forget_after_delete.take()
                            && !result.conflict
                            && settings::forget_peer_list_of(&workspace)
                        {
                            settings::save_in_background(settings::Settings::current(), |result| {
                                if let Err(error) = result {
                                    tracing::warn!(%error, "A deleted workspace's peer list not forgotten");
                                }
                            });
                        }
                        if let Some((connection, ids)) = browser.shells_after_close.take()
                            && !result.conflict
                            && let Some(layout) = &browser.layout
                        {
                            browser.end_shells(connection, profile_shells::released(layout.model(), ids), cx);
                        }
                        browser.shell_to_open = if result.conflict { browser.shell_after_save = None; None } else { browser.shell_after_save.take() };
                        browser.start_reader(cx);
                        if result.conflict {
                            // A profile's binding that did not land left no shells.
                            browser.binding_report = None;
                            if let Some(pane) = browser.section_saving.take() {
                                browser.openings.remove(&pane);
                            }
                            browser.save_notice = Some("The library changed. Your edit was not saved; repeat it on the latest layout to retry.".into());
                        }
                        browser.section_saving = None;
                        if let Some((item, connection, name)) = browser.bind_after_save.take() {
                            browser.bind_workspace(item, connection, &name, cx);
                        }
                        browser.first_open_saved(!result.conflict, cx);
                        if let Some(reorder) = browser.finish_queued_reorder(Some(&result)) {
                            browser.drop_reorder(reorder, cx);
                        }
                    }
                    Err(error) => {
                        // A drop made during the failed save is not applied,
                        // and a drag under way can no longer land.
                        browser.finish_queued_reorder(None);
                        browser.reorder_target = None;
                        browser.save_failed = true;
                        browser.pending_save = Some((base, local));
                        // The status bar leads with "Changes not saved".
                        browser.error = Some(format!("{error}. Retry saving."));
                        if browser.first_open_saving {
                            // First run covers the window, so its own Try again
                            // repeats the edit; the failed one is dropped.
                            tracing::warn!(event = "first_run_pane_save_failed", %error, "First run's pane was not saved");
                            browser.discard_save(cx);
                            browser.first_open_saved(false, cx);
                        }
                    }
                }
                // A hidden window draws the save when it shows.
                if !browser.window_hidden {
                    cx.notify();
                }
            });
        }).detach();
        if !self.window_hidden {
            cx.notify();
        }
    }

    /// Ask the profile to end the shells `ids`, whose panes are closed, and
    /// say so when one did not end.
    fn end_shells(
        &self,
        connection: agent_interface_roster::profiles::Connection,
        ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if ids.is_empty() {
            return;
        }
        let ended = cx.background_executor().spawn(async move {
            let mut all = true;
            for id in ids {
                if let Err(error) = connection.end_shell(&id) {
                    tracing::warn!(event = "profile_shell_not_ended", pane_id = %id, ?error, "A closed pane's shell was not ended");
                    all = false;
                }
            }
            all
        });
        cx.spawn(async move |this, cx| {
            if !ended.await {
                let _ = this.update(cx, |browser, cx| {
                    browser.save_notice =
                        Some("The profile did not end a closed terminal's shell.".into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn discard_save(&mut self, cx: &mut Context<Self>) {
        if !self.save_failed || self.saving {
            return;
        }
        // Discarding the binding's own save drops it; saving it again could
        // fail the same way and leave nothing else to do.
        self.pending_profile = None;
        self.binding_report = None;
        let bind = self.bind_after_save.take();
        self.pending_save = None;
        if let Some(pane) = self.section_saving.take() {
            self.openings.remove(&pane);
        }
        self.pending_creation = None;
        self.creation_from = None;
        self.shell_after_save = None;
        self.shell_to_open = None;
        self.shells_after_close = None;
        self.forget_after_delete = None;
        self.resize = None;
        self.pane_drag = None;
        // A carried pane has no drag left to let it go.
        if let Some(motion) = &mut self.pane_motion {
            motion.release();
        }
        self.save_failed = false;
        self.save_notice = None;
        self.error = None;
        if let Some(layout) = &mut self.layout {
            self.reset_focus |= layout.discard_edits();
        }
        self.start_reader(cx);
        if let Some((item, connection, name)) = bind {
            self.bind_workspace(item, connection, &name, cx);
        }
        cx.notify();
    }

    fn open_tab_menu(
        &mut self,
        origin: Option<&navigation_origin::Origin>,
        id: &str,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !origin.is_some_and(|origin| self.select_navigation(origin, id, None)) {
            self.save_notice = Some("The tab's workspace changed. Open its options again.".into());
            cx.notify();
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        let model = layout.model_mut();
        if !model.choose_tab(id) {
            return;
        }
        self.menu_at = Some(at);
        self.tab_menu = model.tab().cloned().map(|tab| TabMenu {
            origin: None,
            ticket: Rc::new(()),
            creation: None,
            workspace: model.selected.clone(),
            shell: model
                .pane()
                .and_then(|pane| pane.attachment.as_ref())
                .and_then(|_| model.attachment_target()),
            tab,
        });
        let creation = self.creation_target();
        let origin = self.selected_navigation_origin();
        if let Some(menu) = &mut self.tab_menu {
            menu.origin = origin;
            menu.creation = creation;
        }
        self.editing = None;
        self.chooser = None;
        self.agent_menu = None;
        self.workspace_menu = false;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    fn open_agent_menu(
        &mut self,
        name: &str,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return;
        };
        let workspace_profiles::Route::Bound(connection) = self.workspace_profiles.route(space)
        else {
            return;
        };
        let Some(target) = self.agent_target(name) else {
            return;
        };
        let Some(origin) = self.selected_navigation_origin() else {
            return;
        };
        let Some(agents) = self.active_agents() else {
            return;
        };
        let status = agents.get(name);
        let machine = agents
            .machine(name)
            .filter(|machine| machine.is_remote(connection.identity()))
            .map(|machine| agents.machine_display_name(&machine));
        let in_flight = self
            .agent_actions_in_flight
            .contains(&(connection.connection_key(), name.to_owned()));
        let registration_id = agents.registration_id(name);
        let connection = connection.clone();
        self.close_menus();
        self.menu_at = Some(at);
        self.agent_menu = Some(AgentMenu {
            ticket: Rc::new(()),
            origin,
            connection,
            target,
            name: name.to_owned(),
            registration_id,
            state: status.state,
            stale: status.stale,
            stale_reason: status.stale_reason.clone(),
            machine,
            in_flight,
        });
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    fn take_agent_menu(&mut self, ticket: &Rc<()>) -> Option<AgentMenu> {
        if !self
            .agent_menu
            .as_ref()
            .is_some_and(|menu| Rc::ptr_eq(&menu.ticket, ticket))
        {
            return None;
        }
        self.agent_menu.take()
    }

    fn agent_action(
        &mut self,
        ticket: &Rc<()>,
        action: AgentAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.take_agent_menu(ticket) else {
            return;
        };
        if !self.selected_origin_is_current(Some(&menu.origin)) {
            self.save_notice = Some("The workspace changed. Open the agent menu again.".into());
            cx.notify();
            return;
        }
        match action {
            AgentAction::OpenTerminal => {
                self.go_to_agent_target(&menu.target, window, cx);
                return;
            }
            AgentAction::Start { .. } | AgentAction::Stop | AgentAction::Restart { .. } => {}
        }
        let key = (menu.connection.connection_key(), menu.name.clone());
        if !self.agent_actions_in_flight.insert(key.clone()) {
            return;
        }
        let origin = menu.origin;
        let connection = menu.connection;
        let name = menu.name;
        let registration = menu.registration_id;
        self.save_notice = Some(match action {
            AgentAction::Start { resume: true } => format!("Resuming {name}…"),
            AgentAction::Start { resume: false } => format!("Starting {name}…"),
            AgentAction::Stop => format!("Stopping {name}…"),
            AgentAction::Restart { .. } => format!("Restarting {name}…"),
            AgentAction::OpenTerminal => unreachable!(),
        });
        let work = cx.background_executor().spawn(async move {
            match action {
                AgentAction::Start { resume } => {
                    connection.start_agent(&name, resume).roster_message()
                }
                AgentAction::Stop => connection
                    .stop_agent(&name, registration.as_deref())
                    .message(),
                AgentAction::Restart { resume } => {
                    connection.restart_agent(&name, resume).message()
                }
                AgentAction::OpenTerminal => unreachable!(),
            }
        });
        cx.spawn(async move |this, cx| {
            let message = work.await;
            let _ = this.update(cx, |browser, cx| {
                browser.agent_actions_in_flight.remove(&key);
                if browser.selected_origin_is_current(Some(&origin)) {
                    browser.save_notice = Some(message);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn take_tab_menu(&mut self, ticket: &Rc<()>) -> Option<TabMenu> {
        if !self
            .tab_menu
            .as_ref()
            .is_some_and(|menu| Rc::ptr_eq(&menu.ticket, ticket))
        {
            return None;
        }
        self.tab_menu.take()
    }

    fn tab_action(
        &mut self,
        ticket: &Rc<()>,
        action: TabAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.take_tab_menu(ticket) else {
            return;
        };
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.selected_origin_is_current(menu.origin.as_ref()) {
            self.save_notice = Some("The workspace changed. Open the tab options again.".into());
            cx.notify();
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        if matches!(action, TabAction::ReturnToShell)
            && layout.model().workspace().is_some_and(|space| {
                matches!(
                    self.workspace_profiles.route(space),
                    workspace_profiles::Route::Unavailable
                )
            })
        {
            self.save_notice = Some("The workspace profile is unavailable.".into());
            cx.notify();
            return;
        }
        if matches!(action, TabAction::ReturnToShell) {
            if let Some(proposal) = menu.shell_proposal(layout) {
                self.pending_save = Some(proposal);
                self.save(cx);
            } else {
                self.save_notice =
                    Some("The destination changed. Open its options again to retry.".into());
            }
            if let Some(focus) = &self.navigation {
                window.focus(focus, cx);
            }
            cx.notify();
            return;
        }
        if !menu.current(layout.model()) {
            self.save_notice = Some("The tab changed. Open its options again to retry.".into());
            cx.notify();
            return;
        }
        match action {
            TabAction::ReturnToShell => unreachable!("handled before the whole-tab move guard"),
            TabAction::Rename => self.begin_name(true, window, cx),
            TabAction::Pin(pinned) => self.set_tab_pinned(&menu.tab.id, pinned, cx),
            TabAction::Detach => self.detach_focused(window, cx),
            TabAction::Close => self.close_tab_id(Some(menu.tab.id.clone()), window, cx),
            TabAction::OpenTerminal => {
                if let Some(pane) = layout.model().pane().map(|pane| pane.id.clone()) {
                    self.open_terminal(&pane, None, window, cx);
                }
            }
            TabAction::Transfer(destination) => {
                let allowed = layout
                    .model()
                    .workspace()
                    .zip(
                        layout
                            .model()
                            .workspaces
                            .iter()
                            .find(|space| space.id == destination),
                    )
                    .is_some_and(|(source, destination)| {
                        self.workspace_profiles.can_transfer(source, destination)
                    });
                if !allowed {
                    self.save_notice = Some(
                        "Tabs can move only between workspaces using the same connection.".into(),
                    );
                } else if layout.model_mut().transfer_tab(&destination) {
                    self.save(cx);
                } else {
                    self.save_notice =
                        Some("The destination changed or already has a Connections pane.".into());
                }
            }
        }
        cx.notify();
    }

    fn workspace_menu_is_current(&self, ticket: &Rc<()>) -> bool {
        self.workspace_menu && Rc::ptr_eq(&self.workspace_menu_ticket, ticket)
    }

    fn open_workspace_menu(
        &mut self,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_menus();
        self.menu_at = Some(at);
        self.workspace_menu = true;
        self.workspace_menu_ticket = Rc::new(());
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    fn close_menus(&mut self) {
        self.reset_focus |= self.profile_picker.is_some();
        self.profile_picker = None;
        self.profile_picker_requested = false;
        self.profile_change = None;
        self.tab_menu = None;
        self.agent_menu = None;
        self.presence_menu = None;
        self.workspace_menu = false;
        self.icon_picker = false;
    }

    fn web_content_occluded(&self) -> bool {
        if self.profile_picker.is_some()
            || self.onboarding.is_some()
            || self.profile_picker_requested
            || self.profile_content_unavailable()
        {
            return true;
        }
        self.workspace_menu
            || self.icon_picker
            || self.tab_menu.is_some()
            || self.agent_menu.is_some()
            || self
                .presence_menu
                .as_ref()
                .is_some_and(|(workspace, connection)| self.presence_shown(workspace, connection))
            || self.editing.is_some()
            || self.chooser.is_some()
            || self.jump.is_some()
            || self.resize.is_some()
            || self.sidebar_drag.is_some()
            || self.pane_drag.as_ref().is_some_and(|drag| drag.dragging)
            // Native web content covers every pane drawn under it.
            || self.pane_motion.is_some()
    }

    fn icon_event_is_current(
        &self,
        ticket: &Rc<()>,
        origin: Option<&navigation_origin::Origin>,
    ) -> bool {
        self.icon_picker
            && Rc::ptr_eq(&self.icon_ticket, ticket)
            && self.selected_origin_is_current(origin)
    }

    fn set_symbol(
        &mut self,
        ticket: &Rc<()>,
        origin: Option<&navigation_origin::Origin>,
        symbol: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if !self.icon_event_is_current(ticket, origin) {
            return;
        }
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.selected_origin_is_current(origin) {
            self.save_notice = Some("The workspace changed. Choose its icon again.".into());
            cx.notify();
            return;
        }
        self.close_menus();
        let Some(layout) = &mut self.layout else {
            return;
        };
        if layout.model_mut().set_workspace_symbol(symbol) {
            self.save(cx);
        }
        cx.notify();
    }

    /// Open a terminal from an empty pane's chooser, only if the pane is
    /// still empty once shared changes are applied.
    fn open_terminal_in_empty(&mut self, pane: &str, window: &mut Window, cx: &mut Context<Self>) {
        let origin = self.pane_navigation_origin(pane);
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.pane_origin_is_current(pane, origin.as_ref()) {
            self.save_notice = Some("The pane's workspace changed. Choose again.".into());
            cx.notify();
            return;
        }
        let empty = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().tab())
            .is_some_and(|tab| {
                tab.tree
                    .leaves()
                    .iter()
                    .any(|leaf| leaf.id == pane && leaf.empty)
            });
        if empty {
            self.open_terminal(pane, None, window, cx);
        } else {
            self.save_notice = Some("The pane changed. Choose again.".into());
            cx.notify();
        }
    }

    fn open_terminal(
        &mut self,
        pane: &str,
        expected: Option<&Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        // Bound shells use the provider's environment, never this captured one.
        if let Some(Err(error)) = &self.shell_environment
            && matches!(self.pane_connection(pane), Ok(None))
        {
            self.save_notice = Some(format!("Cannot open terminal: {error}"));
            cx.notify();
            return;
        }
        let origin = self.pane_navigation_origin(pane);
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.pane_origin_is_current(pane, origin.as_ref()) {
            self.save_notice = Some("The pane's workspace changed. Choose again.".into());
            cx.notify();
            return;
        }
        if self.pane_connection(pane).is_err() {
            self.save_notice = Some("The workspace profile is unavailable.".into());
            cx.notify();
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        if expected.is_some_and(|target| {
            !layout.model().tab().is_some_and(|tab| {
                tab.tree
                    .leaves()
                    .iter()
                    .any(|leaf| target.matches_leaf(leaf))
            })
        }) {
            return;
        }
        if !layout
            .model()
            .tab()
            .is_some_and(|tab| !layout.model().focus_mode() || tab.focus == pane)
            || !layout.model_mut().choose_pane(pane)
        {
            return;
        }
        let Some(target) = AttachmentEdit::capture(layout.model()) else {
            return;
        };
        let Some(proposal) = target.propose_shell(layout) else {
            self.save_notice = Some("The pane changed. Choose Open terminal again.".into());
            cx.notify();
            return;
        };
        self.shell_after_save = proposal.1.pane().cloned();
        self.terminal_to_focus = proposal.1.pane().map(|leaf| leaf.id.clone());
        self.pending_save = Some(proposal);
        self.editing = None;
        self.chooser = None;
        self.tab_menu = None;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        self.save(cx);
    }

    /// Show a view in an empty pane. Like opening a terminal, the pane changes
    /// only once the library has saved it.
    /// Returns whether the save started.
    fn open_view(
        &mut self,
        pane: &str,
        view: View,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.saving || self.save_failed {
            return false;
        }
        let owner = self.pane_owner(pane);
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if owner.is_none() || owner != self.pane_owner(pane) {
            return false;
        }
        let Some(layout) = &mut self.layout else {
            return false;
        };
        if !layout
            .model()
            .tab()
            .is_some_and(|tab| !layout.model().focus_mode() || tab.focus == pane)
            || !layout.model_mut().choose_pane(pane)
        {
            return false;
        }
        let Some(target) = AttachmentEdit::capture(layout.model()) else {
            return false;
        };
        let (base, mut proposed) = layout.save_snapshot();
        if !target.displayed(&proposed) || !proposed.show_view(&target.tab, &target.pane, view) {
            self.save_notice = Some("The pane changed. Choose the view again.".into());
            cx.notify();
            return false;
        }
        let _ = layout.model_mut().retain_navigation(&proposed);
        self.pending_save = Some((base, proposed));
        self.editing = None;
        self.chooser = None;
        self.tab_menu = None;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        self.save(cx);
        true
    }

    /// Show the workspace pane in the empty pane `pane`, opening on
    /// `opening` once its view appears.
    fn open_workspace_on(
        &mut self,
        pane: &str,
        opening: views::Opening,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace_for_pane(pane))
            .map(|space| space.id.clone())
        else {
            return;
        };
        let Some(owner) = self.pane_owner(pane) else {
            return;
        };
        if self.open_view(
            pane,
            View::of(agent_interface_core::ViewKind::Reports),
            window,
            cx,
        ) {
            self.openings.insert(
                pane.to_owned(),
                Owed {
                    workspace,
                    owner,
                    opening,
                },
            );
            self.section_saving = Some(pane.to_owned());
        }
    }

    /// Split `pane` and show `content` in the new pane to its right, saved
    /// like any split before it appears.
    fn open_beside(
        &mut self,
        pane: &str,
        content: Beside,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        let owner = self.pane_owner(pane);
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if owner.is_none() || owner != self.pane_owner(pane) {
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        if !layout.model_mut().choose_pane(pane) {
            return;
        }
        let (base, mut proposed) = layout.save_snapshot();
        let cwd = if proposed
            .workspace()
            .is_some_and(|space| space.profile_id.is_some())
        {
            "/".into()
        } else {
            proposed
                .pane()
                .and_then(|leaf| leaf.cwd.clone())
                .or_else(|| std::env::var("HOME").ok())
                .unwrap_or_else(|| "/".into())
        };
        if !proposed.choose_pane(pane) || !proposed.split(Direction::Right, cwd, true) {
            return;
        }
        let (Some(tab), Some(added)) = (
            proposed.tab().map(|tab| tab.id.clone()),
            proposed.pane().map(|leaf| leaf.id.clone()),
        ) else {
            return;
        };
        let shown = match content {
            Beside::View(view) => proposed.show_view(&tab, &added, view),
            Beside::Session(attachment) => proposed.attach(Some(attachment)),
        };
        if !shown {
            return;
        }
        // The new pane is not in the displayed tree yet; select it once saved.
        self.creation_from = Some(Selection::capture(layout.model()));
        self.pending_save = Some((base, proposed));
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        self.save(cx);
    }

    /// Attach a session chosen in an empty pane's chooser, saved like any
    /// attachment before the pane changes.
    fn attach_into(
        &mut self,
        pane: &str,
        name: &str,
        remote: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.saving || self.save_failed {
            return false;
        }
        let owner = self.pane_owner(pane);
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if owner.is_none() || owner != self.pane_owner(pane) {
            return false;
        }
        let source = match (remote.as_deref(), self.pane_connection(pane)) {
            (Some(profile), Ok(Some(connection)))
                if connection.identity().profile_id == profile =>
            {
                None
            }
            (None, Ok(connection)) => {
                let socket = match connection {
                    Some(c) => c.tmux_socket().to_str().map(str::to_owned),
                    None => self
                        .source
                        .as_ref()
                        .and_then(|s| s.as_ref().ok())
                        .and_then(|p| p.to_str())
                        .map(str::to_owned),
                };
                let Some(socket) = socket else {
                    self.save_notice = Some("The workspace session source is unavailable.".into());
                    cx.notify();
                    return false;
                };
                Some(socket)
            }
            _ => return false,
        };
        let Some(layout) = &mut self.layout else {
            return false;
        };
        if !layout
            .model()
            .tab()
            .is_some_and(|tab| !layout.model().focus_mode() || tab.focus == pane)
            || !layout.model_mut().choose_pane(pane)
        {
            return false;
        }
        let Some(destination) = AttachmentEdit::capture(layout.model()) else {
            return false;
        };
        // Another window may have filled the pane since the chooser drew it.
        if !destination.empty {
            self.save_notice = Some("The pane changed. Choose again.".into());
            cx.notify();
            return false;
        }
        let attachment = Attachment {
            remote_profile: remote,
            session: name.into(),
            source_socket: source,
        };
        let taken = if let Some(proposal) = destination.propose(layout, attachment) {
            self.pending_save = Some(proposal);
            self.save(cx);
            true
        } else {
            self.save_notice = Some("The pane changed. Choose the session again.".into());
            false
        };
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
        taken
    }

    /// Open a session setup points at, such as the agent first-run setup added, in
    /// a workspace bound to that setup's profile. On first run, a fresh window's
    /// untouched workspace takes the binding; reconcile then verifies the connection,
    /// and the pane attaches once it is. `label` names a workspace this creates.
    fn open_setup_agent(
        &mut self,
        name: &str,
        profile_id: &str,
        label: &str,
        first_run: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.saving || self.save_failed {
            return false;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        let Some(layout) = &self.layout else {
            return false;
        };
        let Some((base, proposed)) = setup_agent_layout(layout, name, profile_id, label, first_run)
        else {
            // Already shown: go to it.
            let shown = layout
                .model()
                .workspaces
                .iter()
                .filter(|space| space.profile_id.as_deref() == Some(profile_id))
                .find_map(|space| {
                    space.tabs.iter().find_map(|tab| {
                        tab.tree
                            .leaves()
                            .into_iter()
                            .find(|leaf| {
                                leaf.attachment
                                    .as_ref()
                                    .is_some_and(|attachment| attachment.session == name)
                            })
                            .map(|leaf| (space.id.clone(), tab.id.clone(), leaf.id.clone()))
                    })
                });
            // Not shown either: the layout could not be made, so say it failed.
            let Some((space, tab, pane)) = shown else {
                return false;
            };
            if let Some(layout) = self.layout.as_mut() {
                let model = layout.model_mut();
                if model.choose_workspace(&space) && model.choose_tab(&tab) {
                    model.choose_pane(&pane);
                    match self.terminals.get(&pane) {
                        Some(terminal) => {
                            terminal.update(cx, |terminal, cx| terminal.focus_terminal(window, cx))
                        }
                        None => self.terminal_to_focus = Some(pane),
                    }
                }
                cx.notify();
            }
            window.activate_window();
            return true;
        };
        self.creation_from = Some(Selection::capture(layout.model()));
        self.terminal_to_focus = proposed.pane().map(|leaf| leaf.id.clone());
        self.pending_save = Some((base, proposed));
        self.save(cx);
        window.activate_window();
        true
    }

    fn open_attach(&mut self, pane: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        let origin = self.pane_navigation_origin(pane);
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.pane_origin_is_current(pane, origin.as_ref()) {
            self.save_notice = Some("The pane's workspace changed. Choose again.".into());
            cx.notify();
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        if !layout
            .model()
            .tab()
            .is_some_and(|tab| !layout.model().focus_mode() || tab.focus == pane)
            || !layout.model_mut().choose_pane(pane)
        {
            return;
        }
        let Some(destination) = AttachmentEdit::capture(layout.model()) else {
            return;
        };
        let Ok(connection) = self.pane_connection(pane) else {
            self.save_notice = Some("The workspace profile is unavailable.".into());
            cx.notify();
            return;
        };
        let source = match &connection {
            Some(connection) => Some(connection.tmux_socket().to_owned()),
            None => self
                .source
                .as_ref()
                .and_then(|source| source.as_ref().ok())
                .cloned(),
        };
        let Some(source) = source else {
            self.error = Some("Source socket unavailable".into());
            cx.notify();
            return;
        };
        let Some(saved_source) = source.to_str().map(str::to_owned) else {
            self.error = Some("The source socket path cannot be saved as text.".into());
            cx.notify();
            return;
        };
        self.editing = None;
        self.tab_menu = None;
        self.chooser = None;
        self.reset_focus = false;
        let view = cx.new(|cx| match &connection {
            Some(connection) => SessionChooser::new_bound(connection.clone(), window, cx),
            None => SessionChooser::new(source, window, cx),
        });
        let events = cx.subscribe_in(&view, window, |browser, chooser, event, window, cx| {
            if !browser
                .chooser
                .as_ref()
                .is_some_and(|active| active.view == *chooser)
            {
                return;
            }
            match event {
                Choice::Cancel => {
                    if chooser.read(cx).focused(window, cx)
                        && let Some(focus) = &browser.navigation
                    {
                        window.focus(focus, cx);
                    }
                    browser.chooser = None;
                }
                Choice::Session(name) => browser.attach_session(name, window, cx),
            }
            cx.notify();
        });
        self.chooser = Some(Attaching {
            connection,
            destination,
            source: saved_source,
            view,
            _events: events,
        });
        cx.notify();
    }

    fn attach_session(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chooser) = self.chooser.take() else {
            return;
        };
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        let Ok(current) = self.pane_connection(&chooser.destination.pane) else {
            return;
        };
        if current.as_ref().map(|c| c.connection_key())
            != chooser.connection.as_ref().map(|c| c.connection_key())
        {
            self.save_notice =
                Some("The workspace connection changed. Choose the session again.".into());
            cx.notify();
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        let attachment = Attachment {
            remote_profile: None,
            session: name.into(),
            source_socket: Some(chooser.source),
        };
        if let Some(proposal) = chooser.destination.propose(layout, attachment) {
            // The displayed model retains its original terminal until saving
            // completes. Failed or conflicting edits never start a replacement.
            self.pending_save = Some(proposal);
            self.save(cx);
        } else {
            self.save_notice =
                Some("The destination changed. Open Attach session again to retry.".into());
        }
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    fn name_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let field = self
            .editing
            .as_ref()
            .expect("active name editor")
            .field
            .clone();
        // Enter saves and Escape or clicking elsewhere cancels; the row under
        // the heading says so, as in the source's inline editor.
        div()
            .min_w_0()
            .w_full()
            .on_mouse_down_out(cx.listener(|browser, _, _, cx| {
                browser.editing = None;
                cx.notify();
            }))
            .child(field)
            .into_any_element()
    }

    fn pick_library(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open library".into()),
        });
        cx.spawn(async move |this, cx| match paths.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    let _ = this.update(cx, |browser, cx| browser.open(Some(path), cx));
                }
            }
            Ok(Err(error)) => {
                let _ = this.update(cx, |browser, cx| {
                    browser.error = Some(error.to_string());
                    cx.notify();
                });
            }
            _ => {}
        })
        .detach();
    }

    fn begin_resize(
        &mut self,
        origin: Option<&navigation_origin::Origin>,
        split: &str,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.selected_origin_is_current(origin) {
            return;
        }
        self.pane_drag = None;
        self.resize = self.layout.as_ref().and_then(|layout| {
            let bounds = *self.split_bounds.borrow().get(split)?;
            split_resize::Drag::begin(layout.model(), split, bounds, position).map(|mut drag| {
                drag.origin = origin.cloned();
                drag
            })
        });
        if self.resize.is_some() {
            self.editing = None;
            self.chooser = None;
            self.tab_menu = None;
            self.workspace_menu = false;
            if let Some(focus) = &self.navigation {
                window.focus(focus, cx);
            }
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Keep a dragged panel width: save it and repaint every window.
    fn finish_sidebar_drag(&mut self, cx: &mut Context<Self>) {
        let saved_width = self.sidebar_drag.take().and_then(|drag| drag.2);
        if saved_width == settings::sidebar_width() {
            // Nothing to save, but a drag back to where it began still
            // ends: draw what the drag held back.
            cx.refresh_windows();
            return;
        }
        let (done, saved) = futures::channel::oneshot::channel();
        settings::save_in_background(settings::Settings::current(), move |result| {
            let _ = done.send(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Err(error)) = saved.await {
                let _ = this.update(cx, |browser, cx| {
                    browser.save_notice = Some(format!("Panel width not saved: {error}"));
                    cx.notify();
                });
            }
        })
        .detach();
        cx.refresh_windows();
    }

    fn resize_motion(
        &mut self,
        event: &gpui::MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pane_drag.as_ref().is_some_and(|drag| drag.dragging) {
            self.pane_drag_motion(event, window, cx);
            return;
        }
        if let Some((start, width, _)) = self.sidebar_drag {
            if event.dragging() {
                let width = f32::from(width + event.position.x - start).round();
                settings::set_sidebar_width(width.max(0.0) as u32);
            } else {
                self.finish_sidebar_drag(cx);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self
            .resize
            .as_ref()
            .is_some_and(|drag| !self.selected_origin_is_current(drag.origin.as_ref()))
        {
            self.resize = None;
            cx.notify();
            return;
        }
        let Some(drag) = &mut self.resize else {
            return;
        };
        if !drag.dragging {
            return;
        }
        if event.dragging()
            && self
                .layout
                .as_ref()
                .is_some_and(|layout| drag.valid(layout.model()))
            && self.split_bounds.borrow().get(&drag.split) == Some(&drag.bounds)
        {
            drag.motion(event.position);
        } else {
            self.resize = None;
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn finish_resize(
        &mut self,
        event: &gpui::MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != gpui::MouseButton::Left {
            return;
        }
        if self.pane_drag.as_ref().is_some_and(|drag| drag.dragging) {
            // Pane dragging ends after button presses have cleared in capture.
            return;
        }
        if self.sidebar_drag.is_some() {
            self.finish_sidebar_drag(cx);
            return;
        }
        if self
            .resize
            .as_ref()
            .is_some_and(|drag| !self.selected_origin_is_current(drag.origin.as_ref()))
        {
            self.resize = None;
            cx.notify();
            return;
        }
        let Some(drag) = &mut self.resize else {
            return;
        };
        if !drag.dragging {
            return;
        }
        drag.dragging = false;
        drag.motion(event.position);
        let proposal = self.layout.as_ref().and_then(|layout| {
            (self.split_bounds.borrow().get(&drag.split) == Some(&drag.bounds))
                .then(|| drag.proposal(layout))
                .flatten()
        });
        if let Some(proposal) = proposal {
            self.pending_save = Some(proposal);
            self.save(cx);
        } else {
            self.resize = None;
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Browser {
    /// Tell each terminal of its agent's restart from the roster, as a
    /// render does: a roster read that changed nothing still says when it
    /// was read, which a restart under way waits on. A terminal redraws
    /// only when its restart moves on.
    pub(super) fn follow_restarts(&mut self, cx: &mut Context<Self>) {
        let Some(layout) = &self.layout else {
            return;
        };
        // Each workspace's connection and roster once, not once per pane.
        for space in &layout.model().workspaces {
            let workspace_profiles::Route::Bound(connection) = self.workspace_profiles.route(space)
            else {
                continue;
            };
            let Some(agents) = self.workspace_agents(space) else {
                continue;
            };
            let current = connection.connection_key();
            for leaf in space.tabs.iter().flat_map(|tab| tab.tree.leaves()) {
                let Some(terminal) = self.terminals.get(&leaf.id) else {
                    continue;
                };
                // Only while it still holds the connection that roster is from.
                let held = terminal
                    .read(cx)
                    .target
                    .connection
                    .as_ref()
                    .map(|connection| connection.connection_key());
                if held.as_ref() != Some(&current) {
                    continue;
                }
                if let Some(status) = attached_agent(leaf, connection, agents) {
                    terminal.update(cx, |terminal, cx| terminal.set_restart(Some(status), cx));
                }
            }
        }
    }
}

/// A pane's attached agent for a workspace bound to `connection`,
/// whose roster is `agents`.
fn attached_agent(
    leaf: &Leaf,
    connection: &agent_interface_roster::profiles::Connection,
    agents: &agent_status::LiveAgents,
) -> Option<(String, agent_status::LiveAgents)> {
    let attachment = leaf.attachment.as_ref()?;
    if attachment
        .remote_profile
        .as_deref()
        .is_some_and(|profile| profile != connection.identity().profile_id)
        || attachment.remote_profile.is_none()
            && attachment
                .source_socket
                .as_deref()
                .is_some_and(|path| std::path::Path::new(path) != connection.tmux_socket())
    {
        return None;
    }
    Some((attachment.session.clone(), agents.clone()))
}

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The cards laid out below note themselves again; a closed pane's
        // card must not be found by a web view.
        views::artifact_web::forget_cards(window);
        self.refresh_profiles(cx);
        self.retire_profile_panes();
        if self.resize_activation.is_none() {
            self.resize_activation =
                Some(cx.observe_window_activation(window, |browser, window, cx| {
                    if !window.is_window_active() {
                        if browser.resize.as_ref().is_some_and(|drag| drag.dragging) {
                            browser.resize = None;
                            cx.notify();
                        }
                        if let Some(drag) = &mut browser.pane_drag
                            && drag.dragging
                        {
                            drag.cancel();
                            if let Some(motion) = &mut browser.pane_motion {
                                motion.release();
                            }
                            cx.notify();
                        }
                    }
                }));
        }
        if self.window_visibility.is_none() {
            // As it is now, since a window can first draw while covered.
            let id = window.window_handle().window_id();
            self.window_hidden = !window.is_visible();
            agent_status::window_shown(id, Some(window.is_visible()), cx);
            self.window_visibility = Some((
                cx.observe_window_visibility(window, |browser, visibility, window, cx| {
                    browser.window_shown(visibility, window, cx)
                }),
                cx.on_release(move |_, cx| {
                    agent_status::window_shown(id, None, cx);
                    views::ImageCover::set(id, false, cx);
                }),
            ));
        }
        if self.resize.as_ref().is_some_and(|drag| {
            !self
                .layout
                .as_ref()
                .is_some_and(|layout| drag.valid(layout.model()))
        }) {
            self.resize = None;
        }
        self.split_bounds.borrow_mut().clear();
        if self.pane_drag.as_ref().is_some_and(|drag| {
            !self
                .layout
                .as_ref()
                .is_some_and(|layout| drag.valid(layout.model()))
        }) {
            if let Some(drag) = &mut self.pane_drag
                && drag.dragging
            {
                drag.cancel();
                if let Some(motion) = &mut self.pane_motion {
                    motion.release();
                }
            } else {
                self.pane_drag = None;
            }
        }
        self.pane_bounds.borrow_mut().clear();
        let resize_motion = cx.listener(Self::resize_motion);
        let resize_end = cx.listener(Self::finish_resize);
        let pane_drag_end = cx.listener(|browser, event: &gpui::MouseUpEvent, _, cx| {
            if event.button == gpui::MouseButton::Left
                && browser.pane_drag.as_ref().is_some_and(|drag| drag.dragging)
            {
                browser.finish_pane_drag(event, cx);
            }
        });
        if self.chooser.as_ref().is_some_and(|chooser| {
            !self
                .layout
                .as_ref()
                .is_some_and(|layout| chooser.destination.displayed(layout.model()))
        }) {
            self.chooser = None;
            self.reset_focus = true;
        }
        if std::mem::take(&mut self.reset_focus) {
            if let Some((picker, _)) = &self.profile_picker {
                let focus = picker.read(cx).focus_handle(cx);
                // Preserve a focused input inside the active overlay while
                // restoring only a missing/outside focus after layout updates.
                if !focus.contains_focused(window, cx) {
                    window.focus(&focus, cx);
                }
            } else if self
                .onboarding
                .as_ref()
                .is_some_and(|(onboarding, _)| onboarding.read(cx).reveal().is_none())
            {
                // First run covers the window and keeps the focus it placed,
                // until it starts to fade.
            } else if let Some(focus) = &self.navigation {
                window.focus(focus, cx);
            }
        }
        self.show_requested_profile_picker(window, cx);
        // A new entity owns each connection generation. Results from a removed
        // leaf cannot install a view or accept keys in its replacement.
        let drawn = self.drawn_leaves();
        let leaves = drawn
            .iter()
            .filter(|leaf| leaf.runs_terminal())
            .cloned()
            .collect::<Vec<_>>();
        let drawn_terminal_ids: std::collections::HashSet<&str> =
            leaves.iter().map(|leaf| leaf.id.as_str()).collect();
        let shown: Vec<(String, View)> = drawn
            .iter()
            .filter_map(|leaf| Some((leaf.id.clone(), leaf.view.clone()?)))
            .collect();
        let shown_ids: std::collections::HashSet<&str> =
            shown.iter().map(|(id, _)| id.as_str()).collect();
        // Hidden tabs retain their clients. Record window choices for targets
        // that may need to reconnect after a saved arrangement changes.
        for (id, terminal) in &self.terminals {
            let terminal = terminal.read(cx);
            if let Some(selected) = terminal.selection()
                && !self.window_choices.get(id).is_some_and(|(target, choice)| {
                    target.same_session(&terminal.target) && choice == &selected
                })
            {
                self.window_choices
                    .insert(id.clone(), (terminal.target.clone(), selected));
            }
        }
        // Combined fingerprint of every workspace roster's identity, visual
        // revision, and observation sequence so hidden terminals refresh
        // restart state on new polls (including unchanged offline polls with
        // a newer `observed_at`) while steady frames skip hidden-terminal work.
        let mut roster_sig = self.workspace_rosters.len() as u64;
        for (ws_id, (_, agents)) in &self.workspace_rosters {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            std::hash::Hash::hash(ws_id, &mut h);
            std::hash::Hash::hash(&agents.source_id(), &mut h);
            std::hash::Hash::hash(&agents.revision(), &mut h);
            std::hash::Hash::hash(&agents.observed_seq(), &mut h);
            roster_sig ^= std::hash::Hasher::finish(&h);
        }
        let drag_visitor = self.drag_visitor().map(str::to_owned);
        if let Some(layout) = &self.layout {
            let structure_rev = layout.structure_revision();
            let selection_rev = layout.selection_revision();
            let profiles_rev = self.workspace_profiles.revision();
            let structure_key = (structure_rev, profiles_rev);
            if self.reconcile.structure_key != Some(structure_key) {
                let index = LeafIndex::from_layout(layout.model());
                self.window_choices
                    .retain(|_, (target, _)| index.contains_target(target));
                self.terminals
                    .retain(|_, terminal| index.contains_target(&terminal.read(cx).target));
                self.views.retain(|id, (pane, _)| {
                    let pane = pane.read(cx);
                    shown
                        .iter()
                        .any(|(leaf, view)| leaf == id && &pane.view == view)
                        // A hidden saved pane keeps where it was, such as an open
                        // document, its scroll and its chat. Access is read afresh:
                        // a hidden one would keep its browser stream open.
                        || (pane.view.kind != agent_interface_core::ViewKind::Access
                            && index.has_view(id, &pane.view))
                });
                let profiles = &self.workspace_profiles;
                keep_owed(
                    &mut self.openings,
                    self.section_saving.as_deref(),
                    |pane, owed| {
                        index.by_id.get(pane).is_some_and(|(space, leaf)| {
                            owed.fits(
                                &space.id,
                                profiles.route(space).owner().as_ref(),
                                leaf.view.as_ref().is_some_and(|view| {
                                    view.kind == agent_interface_core::ViewKind::Reports
                                }),
                            )
                        })
                    },
                );
                self.reconcile.leaf_workspace.clear();
                self.reconcile.leaf_workspace.reserve(index.by_id.len());
                for (&leaf_id, &(space, _)) in &index.by_id {
                    self.reconcile
                        .leaf_workspace
                        .insert(leaf_id.to_owned(), space.id.clone());
                }
                // Terminals in hidden tabs also restart lost shells, so every retained
                // terminal follows its saved directory and agent restart state.
                for (id, terminal) in &self.terminals {
                    let Some(&(space, leaf)) = index.by_id.get(id.as_str()) else {
                        continue;
                    };
                    let hidden = !drawn_terminal_ids.contains(leaf.id.as_str());
                    let status = if hidden
                        && let workspace_profiles::Route::Bound(connection) =
                            self.workspace_profiles.route(space)
                        && terminal
                            .read(cx)
                            .target
                            .connection
                            .as_ref()
                            .is_some_and(|held| {
                                held.connection_key() == connection.connection_key()
                            }) {
                        self.workspace_agents(space)
                            .and_then(|agents| attached_agent(leaf, connection, agents))
                    } else {
                        None
                    };
                    terminal.update(cx, |terminal, cx| {
                        terminal.set_cwd(leaf);
                        if let Some(status) = status {
                            terminal.set_restart(Some(status), cx);
                        }
                    });
                }
                self.reconcile.structure_key = Some(structure_key);
                self.reconcile.selection_key = Some((selection_rev, drag_visitor));
                self.reconcile.hidden_terms_key = Some((structure_rev, profiles_rev, roster_sig));
            } else {
                if self
                    .reconcile
                    .selection_key
                    .as_ref()
                    .map(|(rev, v)| (*rev, v.as_deref()))
                    != Some((selection_rev, drag_visitor.as_deref()))
                {
                    self.views.retain(|id, (pane, _)| {
                        let pane = pane.read(cx);
                        pane.view.kind != agent_interface_core::ViewKind::Access
                            || shown
                                .iter()
                                .any(|(leaf, view)| leaf == id && &pane.view == view)
                    });
                    self.reconcile.selection_key = Some((selection_rev, drag_visitor));
                }
                if self.reconcile.hidden_terms_key
                    != Some((structure_rev, profiles_rev, roster_sig))
                {
                    for (id, terminal) in &self.terminals {
                        if drawn_terminal_ids.contains(id.as_str()) {
                            continue;
                        }
                        let Some(ws_id) = self.reconcile.leaf_workspace.get(id) else {
                            continue;
                        };
                        let Some(space) = layout
                            .model()
                            .workspaces
                            .iter()
                            .find(|space| &space.id == ws_id)
                        else {
                            continue;
                        };
                        let status =
                            if let workspace_profiles::Route::Bound(connection) =
                                self.workspace_profiles.route(space)
                            {
                                let leaf = &terminal.read(cx).target.leaf;
                                if terminal.read(cx).target.connection.as_ref().is_some_and(
                                    |held| held.connection_key() == connection.connection_key(),
                                ) {
                                    self.workspace_agents(space)
                                        .and_then(|agents| attached_agent(leaf, connection, agents))
                                } else {
                                    None
                                }
                            } else {
                                None
                            };
                        if let Some(status) = status {
                            terminal.update(cx, |terminal, cx| {
                                terminal.set_restart(Some(status), cx);
                            });
                        }
                    }
                    self.reconcile.hidden_terms_key =
                        Some((structure_rev, profiles_rev, roster_sig));
                }
            }
        } else {
            self.window_choices.clear();
            self.terminals.clear();
            self.views.clear();
            self.reconcile = ReconcileCache::default();
        }
        // Every drawn leaf belongs to the active workspace, so resolve its
        // connection, roster, profile name, and navigation origin once.
        let active_connection = self.layout.as_ref().and_then(|layout| {
            let space = layout.model().workspace()?;
            Some(match self.workspace_profiles.route(space) {
                workspace_profiles::Route::Standalone => Ok(None),
                workspace_profiles::Route::Bound(connection) => Ok(Some(connection.clone())),
                workspace_profiles::Route::Unavailable => Err(()),
            })
        });
        let active_roster = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .and_then(|space| self.workspace_agents(space))
            .cloned();
        let active_origin = self.selected_navigation_origin();
        // Where an opening owed to a drawn pane must have been chosen.
        let active_place = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .map(|space| (space.id.clone(), self.workspace_owner(space)));
        let active_profile_info = self.layout.as_ref().and_then(|layout| {
            let space = layout.model().workspace()?;
            Some((
                space.profile_id.clone(),
                space.id.clone(),
                self.workspace_profiles
                    .profile_name(space)
                    .map(str::to_owned),
            ))
        });
        for leaf in &leaves {
            let Ok(connection) = active_connection.clone().unwrap_or(Err(())) else {
                continue;
            };
            let target = Target {
                directory: connection
                    .is_none()
                    .then(|| self.directory.clone())
                    .flatten(),
                source: connection
                    .as_ref()
                    .map(|connection| Ok(connection.tmux_socket().to_owned()))
                    .unwrap_or_else(|| {
                        self.source
                            .clone()
                            .unwrap_or_else(|| Err("Source socket unavailable".into()))
                    }),
                connection: connection.clone(),
                leaf: leaf.clone(),
            };
            if !self
                .terminals
                .get(&leaf.id)
                .is_some_and(|view| view.read(cx).target.same_session(&target))
            {
                let selected = self
                    .window_choices
                    .get(&leaf.id)
                    .filter(|(previous, _)| previous.same_session(&target))
                    .map(|(_, selected)| selected.clone());
                let environment = target
                    .connection
                    .is_none()
                    .then(|| {
                        self.shell_environment
                            .as_ref()
                            .and_then(|environment| environment.as_ref().ok())
                            .cloned()
                    })
                    .flatten();
                let terminal = cx.new(|cx| LiveTerminal::new(target, selected, environment, cx));
                cx.subscribe(
                    &terminal,
                    |browser, terminal, _: &terminal::RefreshProfile, cx| {
                        let target = &terminal.read(cx).target;
                        if let Some(connection) = &target.connection {
                            browser
                                .workspace_profiles
                                .expire_connection(&connection.connection_key());
                            cx.notify();
                        }
                    },
                )
                .detach();
                // A terminal made while panes move keeps its session's size too.
                if self.pane_motion.is_some() {
                    terminal.update(cx, |terminal, cx| terminal.hold_size(true, cx));
                }
                cx.subscribe_in(
                    &terminal,
                    window,
                    |browser, terminal, _: &terminal::Detach, window, cx| {
                        let target = terminal.read(cx).target.clone();
                        browser.detach_pane(&target, window, cx);
                    },
                )
                .detach();
                cx.subscribe_in(
                    &terminal,
                    window,
                    |browser, terminal, _: &terminal::SignInEnded, window, cx| {
                        let target = terminal.read(cx).target.clone();
                        browser.close_ended_pane(&target, window, cx);
                        // Settings › Profiles waits on this sign-in too.
                        if let (Some(connection), Some(attachment)) =
                            (&target.connection, &target.leaf.attachment)
                            && let Some(runtime) = attachment.session.strip_prefix("sign-in-")
                        {
                            let profile_id = connection.identity().profile_id.clone();
                            let runtime = runtime.to_owned();
                            cx.defer(move |cx| {
                                settings_window::sign_in_ended(&profile_id, &runtime, cx)
                            });
                        }
                    },
                )
                .detach();
                cx.subscribe_in(
                    &terminal,
                    window,
                    |browser, terminal, _: &terminal::Connected, window, cx| {
                        let id = terminal.read(cx).target.leaf.id.clone();
                        if browser.terminal_to_focus.as_ref() == Some(&id) {
                            browser.terminal_to_focus = None;
                            let shown = browser
                                .layout
                                .as_ref()
                                .and_then(|layout| layout.model().pane())
                                .is_some_and(|leaf| leaf.id == id);
                            if shown && browser.profile_picker.is_none() {
                                terminal
                                    .update(cx, |terminal, cx| terminal.focus_terminal(window, cx));
                            }
                        }
                    },
                )
                .detach();
                cx.subscribe_in(
                    &terminal,
                    window,
                    |browser, terminal, _: &terminal::OpenTerminal, window, cx| {
                        let target = terminal.read(cx).target.clone();
                        browser.open_terminal(&target.leaf.id, Some(&target), window, cx);
                    },
                )
                .detach();
                cx.subscribe(
                    &terminal,
                    |browser, terminal, _: &crate::view::Focus, cx| {
                        let target = &terminal.read(cx).target;
                        let expected = target
                            .connection
                            .as_ref()
                            .map(|c| workspace_profiles::Owner::Bound(c.connection_key()))
                            .unwrap_or(workspace_profiles::Owner::Standalone);
                        if browser.pane_owner(&target.leaf.id).as_ref() != Some(&expected) {
                            return;
                        }
                        if let Some(layout) = &mut browser.layout
                            && layout.model().tab().is_some_and(|tab| {
                                tab.tree
                                    .leaves()
                                    .iter()
                                    .any(|leaf| target.matches_leaf(leaf))
                            })
                        {
                            layout.navigate_mut(|m| m.choose_pane(&target.leaf.id));
                            for (view, _) in browser.views.values() {
                                view.read(cx).focus_native(cx);
                            }
                            cx.notify();
                        }
                    },
                )
                .detach();
                self.terminals.insert(leaf.id.clone(), terminal);
            }
            // A stopped Backbone agent's pane offers Resume and Start new.
            // A remote agent of the bound profile offers them too. Either
            // agent's pane also says when it restarts, whatever its state.
            let status = connection
                .as_ref()
                .zip(active_roster.as_ref())
                .and_then(|(connection, agents)| attached_agent(leaf, connection, agents));
            let sizing = leaf.attachment.as_ref().and_then(|attachment| {
                let connection = connection.as_ref()?;
                let remote = attachment.remote_profile.as_deref();
                if let Some(profile) = remote {
                    if profile != connection.identity().profile_id {
                        return None;
                    }
                // A session on another tmux server is not this profile's
                // agent, whatever its name.
                } else if attachment
                    .source_socket
                    .as_deref()
                    .is_some_and(|path| std::path::Path::new(path) != connection.tmux_socket())
                {
                    return None;
                }
                let roster = active_roster.as_ref();
                // A remote pane's size stays its own, as before.
                let registered = match remote {
                    Some(_) => Some(false),
                    None => roster.and_then(|r| r.registered(&attachment.session)),
                };
                let stopped = roster.is_some_and(|r| {
                    r.get(&attachment.session).state == components::AgentState::Offline
                });
                Some((stopped.then(|| attachment.session.clone()), registered))
            });
            if let Some(terminal) = self.terminals.get(&leaf.id) {
                let (stopped, protect_size) = sizing.unwrap_or((None, Some(false)));
                terminal.update(cx, |terminal, cx| {
                    terminal.set_agent(stopped, protect_size, cx);
                    terminal.set_restart(status, cx);
                });
            }
        }
        let mut views_mutated = false;
        for (id, view) in shown.clone() {
            let connections = view.kind == agent_interface_core::ViewKind::Connections;
            // Access panes are told their profile's name too.
            let access = view.kind == agent_interface_core::ViewKind::Access;
            if connections
                && self
                    .views
                    .get(&id)
                    .is_some_and(|(_, events)| !events.belongs_to(active_origin.as_ref()))
            {
                self.views.remove(&id);
                views_mutated = true;
            }
            if !self.views.contains_key(&id) {
                let Ok(connection) = active_connection.clone().unwrap_or(Err(())) else {
                    continue;
                };
                let agents = active_roster.clone().unwrap_or_default();
                let directory = self.directory.clone();
                let reports = view.kind == agent_interface_core::ViewKind::Reports;
                let browser = cx.entity().downgrade();
                let folders: views::Folders = Rc::new(move |cx: &gpui::App| {
                    browser
                        .upgrade()
                        .map(|browser| browser.read(cx).workspace_folders())
                        .unwrap_or_default()
                });
                let pane = cx.new(|cx| match connection {
                    Some(connection) => views::ViewPane::new_bound(
                        view, connection, directory, agents, folders, window, cx,
                    ),
                    None => views::ViewPane::new(view, directory, folders, window, cx),
                });
                // Before the section it opens on reads: a hidden window's pane reads nothing.
                if self.window_hidden {
                    pane.read(cx).set_visible(false, false, cx);
                }
                if let Some(owed) = self.openings.remove(&id)
                    && active_place
                        .as_ref()
                        .is_some_and(|(space, owner)| owed.fits(space, owner.as_ref(), reports))
                {
                    pane.update(cx, |pane, cx| pane.open_on(owed.opening, window, cx));
                }
                self.views
                    .insert(id.clone(), (pane, navigation_origin::ViewEvents::default()));
                views_mutated = true;
            }
            // Placed on every draw, so a profile name that loads after the
            // pane exists still reaches it.
            if (connections || access)
                && let Some((pane, _)) = self.views.get(&id)
                && let Some((profile_id, space_id, name)) = &active_profile_info
            {
                pane.update(cx, |pane, cx| {
                    pane.place_connections(
                        profile_id.as_deref(),
                        space_id,
                        name.as_deref(),
                        window,
                        cx,
                    )
                });
            }
        }
        if let Some((workspace, key, opening)) = self.peer_to_open.take()
            && let Some(layout) = &self.layout
            && let Some(space) = layout.model().workspace()
            && space.id == workspace
            && matches!(self.workspace_profiles.route(space),workspace_profiles::Route::Bound(c) if c.connection_key()==key)
        {
            if let Some(pane) = layout.model().pane()
                && pane
                    .view
                    .as_ref()
                    .is_some_and(|view| view.kind == agent_interface_core::ViewKind::Connections)
                && let Some((view, _)) = self.views.get(&pane.id)
            {
                match opening {
                    peer_inbox::Opening::Peer(selection) => {
                        view.update(cx, |v, cx| v.pick_peer(selection, cx))
                    }
                    peer_inbox::Opening::Connect => {
                        view.update(cx, |v, cx| v.open_connect(window, cx))
                    }
                }
            } else if self.saving {
                self.peer_to_open = Some((workspace, key, opening));
            }
        }
        // A transfer may preserve the view entity and provider, but changes the
        // workspace owning fresh events. Renew the subscription even for retained
        // hidden conversations; the old generation cannot navigate after a move.
        let origin_key = self.layout.as_ref().map(|layout| {
            (
                layout.structure_revision(),
                self.workspace_profiles.revision(),
                self.library_generation,
            )
        });
        if views_mutated || self.reconcile.view_origins_key != origin_key {
            let workspace_origins: HashMap<String, navigation_origin::Origin> = self
                .layout
                .as_ref()
                // Only retained views take an origin.
                .filter(|_| !self.views.is_empty())
                .map(|layout| {
                    layout
                        .model()
                        .workspaces
                        .iter()
                        .map(|space| (space.id.clone(), self.origin_of(space)))
                        .collect()
                })
                .unwrap_or_default();
            let retained: Vec<_> = self
                .views
                .iter()
                .map(|(id, (pane, _))| (id.clone(), pane.clone()))
                .collect();
            for (id, pane) in retained {
                let origin = self
                    .reconcile
                    .leaf_workspace
                    .get(&id)
                    .and_then(|ws_id| workspace_origins.get(ws_id).cloned())
                    .or_else(|| self.pane_navigation_origin(&id));
                let ticket = self.views.get_mut(&id).unwrap().1.refresh(origin);
                if let Some(ticket) = ticket {
                    let leaf = id.clone();
                    let events = cx.subscribe_in(
                        &pane,
                        window,
                        move |browser, sender, event, window, cx| {
                            if !browser
                                .views
                                .get(&leaf)
                                .is_some_and(|(active, _)| active == sender)
                                || !browser.views.get(&leaf).is_some_and(|(_, events)| {
                                    events.accepts(
                                        &ticket,
                                        browser.pane_navigation_origin(&leaf).as_ref(),
                                    )
                                })
                            {
                                return;
                            }
                            match event {
                                views::ViewEvent::OpenBeside(view) => browser.open_beside(
                                    &leaf,
                                    Beside::View(view.clone()),
                                    window,
                                    cx,
                                ),
                                views::ViewEvent::RunView(session) => {
                                    // Run views are kept on the profile's own server.
                                    let Ok(Some(connection)) = browser.pane_connection(&leaf)
                                    else {
                                        return;
                                    };
                                    let attachment = Attachment {
                                        remote_profile: None,
                                        session: session.clone(),
                                        source_socket: connection
                                            .tmux_socket()
                                            .to_str()
                                            .map(str::to_owned),
                                    };
                                    browser.open_beside(
                                        &leaf,
                                        Beside::Session(attachment),
                                        window,
                                        cx,
                                    )
                                }
                                views::ViewEvent::WatchBrowser(watch) => {
                                    browser.watch_browser(watch, window, cx)
                                }
                                views::ViewEvent::Leave => {
                                    let view = sender.read(cx).view.clone();
                                    browser.leave_view(&leaf, &view, window, cx)
                                }
                                views::ViewEvent::Focus => {
                                    // Page IPC is asynchronous: a click notification can
                                    // arrive after a native overlay has taken focus.
                                    // Only a pane drawn now: not one an expanded
                                    // pane hides, nor in a hidden window.
                                    if !browser.web_content_occluded()
                                        && !views::ImageCover::covers(
                                            window.window_handle().window_id(),
                                            cx,
                                        )
                                        && !browser.window_hidden
                                        && let Some(layout) = &mut browser.layout
                                        && (!layout.model().focus_mode()
                                            || layout
                                                .model()
                                                .tab()
                                                .is_some_and(|tab| tab.focus == leaf))
                                        && layout.navigate_mut(|m| m.choose_pane(&leaf))
                                    {
                                        // GPUI also handles key equivalents forwarded by
                                        // child webviews. Leave any terminal's dispatch
                                        // path without changing AppKit's first responder.
                                        if let Some(focus) = &browser.navigation {
                                            window.focus(focus, cx);
                                        }
                                        cx.notify();
                                    }
                                }
                            }
                        },
                    );
                    self.views.get_mut(&id).unwrap().1.subscription = Some(events);
                }
            }
            self.reconcile.view_origins_key = origin_key;
        }
        let focused = self.layout.as_ref().and_then(|layout| {
            let model = layout.model();
            model
                .focus_mode()
                .then(|| model.tab().map(|tab| tab.focus.clone()))
                .flatten()
        });
        // A workspace whose profile is unavailable shows no pane: its
        // browsers stop being watched.
        let shown_browsers = if self.profile_content_unavailable() {
            &[][..]
        } else {
            &drawn[..]
        };
        self.sync_browser_views(shown_browsers, focused.as_deref(), window, cx);
        let expanded = focused.as_deref();
        for (id, terminal) in &self.terminals {
            if !drawn_terminal_ids.contains(id.as_str())
                || expanded.is_some_and(|focused| focused != id)
            {
                if terminal.read(cx).needs_hide(cx) {
                    terminal.update(cx, |terminal, cx| terminal.hide(cx));
                }
            } else if !terminal.read(cx).is_shown() {
                terminal.update(cx, |terminal, cx| terminal.show(cx));
            }
        }
        for (id, (view, _)) in &self.views {
            // A pane the layout hides goes with its native page; one hidden
            // only with the window pauses.
            let in_layout = !self.profile_content_unavailable()
                && shown_ids.contains(id.as_str())
                && expanded.is_none_or(|focused| focused == id);
            let (appeared, left) =
                view.read(cx)
                    .set_visible(!self.window_hidden && in_layout, !in_layout, cx);
            // After this frame: a view told of a change while the window
            // draws would not be drawn again.
            if appeared || left {
                let view = view.downgrade();
                window.on_next_frame(move |_, cx| {
                    let _ = view.update(cx, |view, cx| {
                        if appeared {
                            view.wake(cx)
                        } else {
                            view.release_images(cx)
                        }
                    });
                });
            }
        }
        // Only a pane drawn now can show an image over the window, judged
        // once each pane knows whether it shows in this frame.
        let covered = !self.window_hidden
            && !self.profile_content_unavailable()
            && self.views.iter().any(|(id, (view, _))| {
                shown_ids.contains(id.as_str())
                    && expanded.is_none_or(|focused| focused == id)
                    && view.read(cx).covers_window(cx)
            });
        // No conversation behind it counts as read while an image covers it.
        views::ImageCover::set(window.window_handle().window_id(), covered, cx);
        // Native child views are above GPUI drawing. Hide them while a
        // popover, an image shown over the window or a geometry gesture
        // needs that space or its pointer input.
        let occluded = self.web_content_occluded() || covered;
        for (view, _) in self.views.values() {
            view.read(cx).occlude_web(occluded, cx);
        }
        let empty: Vec<String> = drawn
            .iter()
            .filter(|leaf| leaf.empty && leaf.attachment.is_none())
            .filter(|leaf| !self.browser_panes.contains_key(&leaf.id))
            .map(|leaf| leaf.id.clone())
            .collect();
        let placement = self.selected_navigation_origin().zip(
            self.layout
                .as_ref()
                .and_then(|layout| layout.model().tab())
                .map(|tab| tab.id.clone()),
        );
        self.new_panes.retain(|id, (chooser, _)| {
            empty.contains(id) && chooser.read(cx).placement == placement
        });
        for id in empty {
            if !self.new_panes.contains_key(&id) {
                let Ok(connection) = self.pane_connection(&id) else {
                    continue;
                };
                let agents = self
                    .layout
                    .as_ref()
                    .and_then(|layout| layout.model().workspace_for_pane(&id))
                    .and_then(|space| self.workspace_agents(space))
                    .cloned()
                    .unwrap_or_default();
                if connection
                    .as_ref()
                    .is_some_and(|connection| !agents.belongs_to(connection.identity()))
                {
                    continue;
                }
                let socket = self.source.clone().and_then(Result::ok);
                let pane = id.clone();
                let chooser = cx.new(|cx| {
                    let mut chooser = match connection {
                        Some(connection) => {
                            new_pane::NewPane::new_bound(pane, connection, agents, window, cx)
                                .expect("matching workspace roster")
                        }
                        None => new_pane::NewPane::new(pane, socket, window, cx),
                    };
                    chooser.placement = placement.clone();
                    chooser
                });
                let events =
                    cx.subscribe_in(&chooser, window, |browser, chooser, event, window, cx| {
                        if !browser
                            .new_panes
                            .get(chooser.read(cx).pane())
                            .is_some_and(|(active, _)| active == chooser)
                        {
                            return;
                        }
                        let chooser = chooser.read(cx);
                        let pane = chooser.pane().to_owned();
                        // An agent chosen here counts as gone to only once
                        // its attach is taken.
                        let went = match event {
                            new_pane::NewPaneEvent::Remote(name, _)
                            | new_pane::NewPaneEvent::Attach(name) => chooser.went_to(name),
                            _ => None,
                        };
                        let expected = chooser
                            .connection()
                            .map_or(workspace_profiles::Owner::Standalone, |c| {
                                workspace_profiles::Owner::Bound(c.connection_key())
                            });
                        if browser.pane_owner(&pane) != Some(expected) {
                            return;
                        }
                        // What opens outside the pane's own place, such as a
                        // tab, needs its workspace and tab still shown.
                        let placed = chooser.placement.as_ref().is_some_and(|(origin, tab)| {
                            browser.selected_origin_is_current(Some(origin))
                                && browser
                                    .layout
                                    .as_ref()
                                    .and_then(|layout| layout.model().tab())
                                    .is_some_and(|selected| &selected.id == tab)
                        });
                        match event {
                            new_pane::NewPaneEvent::OpenTerminal => {
                                browser.open_terminal_in_empty(&pane, window, cx)
                            }
                            new_pane::NewPaneEvent::Remote(name, remote) => {
                                if browser.attach_into(
                                    &pane,
                                    name,
                                    Some(remote.clone()),
                                    window,
                                    cx,
                                ) && let Some((profile, agent)) = went.as_ref()
                                {
                                    recent_agents::went_to(profile, agent);
                                }
                            }
                            new_pane::NewPaneEvent::Attach(name) => {
                                if browser.attach_into(&pane, name, None, window, cx)
                                    && let Some((profile, agent)) = went.as_ref()
                                {
                                    recent_agents::went_to(profile, agent);
                                }
                            }
                            // Routed by the shown workspace's roster, so
                            // only while the pane's workspace is shown.
                            new_pane::NewPaneEvent::Browser(_) if !placed => {}
                            new_pane::NewPaneEvent::Browser(agent) => {
                                match browser.browser_route(agent) {
                                    Some(browser_view::BrowserRoute::Clean) => {
                                        browser.open_clean_browser(agent, Some(&pane), window, cx)
                                    }
                                    Some(browser_view::BrowserRoute::Session) => {
                                        browser.show_agent_browser_in(&pane, agent, cx)
                                    }
                                    // A profile's roster not read yet: no
                                    // session file stands in for its record.
                                    None => {}
                                }
                            }
                            new_pane::NewPaneEvent::Swarm {
                                initiator,
                                name,
                                members,
                            } => {
                                if !placed {
                                    return;
                                }
                                let target = browser.creation_target();
                                browser.open_swarm_tab(
                                    (initiator.as_str(), name.as_str(), members.as_slice()),
                                    target.as_ref(),
                                    window,
                                    cx,
                                );
                            }
                            new_pane::NewPaneEvent::Connections(selection) => {
                                if !placed {
                                    return;
                                }
                                // Once the pane shows Connections, select the row's peer,
                                // only if it took the request.
                                let peer = selection.clone().and_then(|selection| {
                                    let space = browser.connections_workspace()?;
                                    let (key, _, _) = browser.peer_inboxes.get(&space.id)?;
                                    Some((
                                        space.id.clone(),
                                        key.clone(),
                                        peer_inbox::Opening::Peer(selection),
                                    ))
                                });
                                let target = browser.creation_target();
                                if browser.open_connections(
                                    target.as_ref(),
                                    Some(&pane),
                                    false,
                                    window,
                                    cx,
                                ) && peer.is_some()
                                {
                                    browser.peer_to_open = peer;
                                }
                            }
                            new_pane::NewPaneEvent::OpenView(view) => {
                                browser.open_view(&pane, view.clone(), window, cx);
                            }
                            new_pane::NewPaneEvent::OpenSection(section) => browser
                                .open_workspace_on(
                                    &pane,
                                    views::Opening::Section(*section),
                                    window,
                                    cx,
                                ),
                            new_pane::NewPaneEvent::OpenLink(link) => browser.open_workspace_on(
                                &pane,
                                views::Opening::Link(link.clone()),
                                window,
                                cx,
                            ),
                            new_pane::NewPaneEvent::Settings => {
                                window.dispatch_action(Box::new(OpenSettings), cx);
                            }
                        }
                    });
                self.new_panes.insert(id, (chooser, events));
            }
        }
        // Only an open chooser lists them.
        let browsers = if self.new_panes.is_empty() {
            Vec::new()
        } else {
            self.chooser_browsers(cx)
        };
        for (id, (chooser, _)) in &self.new_panes {
            // The connections of the pane's own workspace, as its panel lists them.
            let connections = self
                .layout
                .as_ref()
                .and_then(|layout| layout.model().workspace_for_pane(id))
                .and_then(|space| self.peer_inboxes.get(&space.id))
                .and_then(|(_, inbox, _)| {
                    inbox
                        .read(cx)
                        .summary
                        .as_deref()
                        .map(views::peer_rows::entries)
                })
                .unwrap_or_default();
            chooser.update(cx, |chooser, cx| {
                chooser.set_visible(
                    !self.window_hidden && expanded.is_none_or(|focused| focused == id),
                    cx,
                );
                chooser.set_browsers(browsers.clone(), cx);
                chooser.set_connections(connections, cx);
            });
        }
        if let Some(request) = self.shell_to_open.take()
            && matches!(self.pane_connection(&request.id), Ok(None))
            && let Some(layout) = &self.layout
            && let Some(tab) = layout.model().tab()
            && (!layout.model().focus_mode() || tab.focus == request.id)
            && let Some(leaf) = tab.tree.leaves().into_iter().find(|leaf| {
                leaf.id == request.id && leaf.runs_terminal() && leaf.attachment.is_none()
            })
            && let Some(terminal) = self.terminals.get(&request.id)
            && let Some(Ok(environment)) = &self.shell_environment
        {
            let environment = environment.clone();
            let leaf = leaf.clone();
            terminal.update(cx, |terminal, cx| {
                terminal.open_shell(leaf, environment, cx)
            });
        }
        if let Some(bind) = &self.first_bind
            && self.adopt_first_profile(&bind.clone(), cx)
        {
            self.first_bind = None;
        }
        self.home_profile_flow(cx);
        let sidebar = self.sidebar(window, cx);
        // As first run fades, the panel eases in from the left.
        let sidebar = match self
            .onboarding
            .as_ref()
            .and_then(|(onboarding, _)| onboarding.read(cx).reveal())
        {
            Some(reveal) => {
                let eased = gpui::ease_out_quint()(reveal);
                div()
                    .relative()
                    .flex()
                    .left(px(-design::tokens().space.s24 * (1.0 - eased)))
                    .opacity(eased)
                    .child(sidebar)
                    .into_any_element()
            }
            None => sidebar.into_any_element(),
        };
        let content = self.content(window, cx);
        let content = self.beside_profile_flow(content, cx);
        let status = self.status_bar(window, cx);
        let overlay = self.popover(window, cx);
        let t = design::tokens();
        let body = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        window.on_mouse_event(
                            move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    resize_motion(event, window, cx);
                                }
                            },
                        );
                        window.on_mouse_event(
                            move |event: &gpui::MouseUpEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    resize_end(event, window, cx);
                                }
                            },
                        );
                    },
                )
                .absolute()
                .size_full(),
            )
            .bg(design::colors().ground)
            .text_color(design::colors().text)
            .font_family(t.font.ui.clone())
            .text_size(t.text.row.size())
            .when_some(self.navigation.clone(), |el, focus| el.track_focus(&focus))
            .on_action(
                cx.listener(|browser, _: &Copy, window, cx| browser.reader_edit("c", window, cx)),
            )
            .on_action(cx.listener(|browser, _: &SelectAll, window, cx| {
                browser.reader_edit("a", window, cx)
            }))
            .capture_any_mouse_down(cx.listener(|browser, _, _, cx| {
                // A new press is a click until it starts a drag.
                browser.dragged_since_press = false;
                // A GPUI focus handle alone does not change AppKit's first
                // responder. Native clicks must leave an embedded HTML field.
                for (view, _) in browser.views.values() {
                    view.read(cx).focus_native(cx);
                }
            }))
            .capture_key_down(
                cx.listener(|browser, event: &gpui::KeyDownEvent, window, cx| {
                    if browser.profile_picker.is_some() {
                        return;
                    }
                    // First run has the keyboard until it fades.
                    if browser
                        .onboarding
                        .as_ref()
                        .is_some_and(|(onboarding, _)| onboarding.read(cx).reveal().is_none())
                    {
                        return;
                    }
                    if let Some(drag) = &mut browser.pane_drag
                        && drag.dragging
                    {
                        drag.cancel();
                        if let Some(motion) = &mut browser.pane_motion {
                            motion.release();
                        }
                        cx.notify();
                        if event.keystroke.key == "escape" {
                            cx.stop_propagation();
                            return;
                        }
                    }
                    if browser.resize.as_ref().is_some_and(|drag| drag.dragging) {
                        browser.resize = None;
                        cx.notify();
                        if event.keystroke.key == "escape" {
                            cx.stop_propagation();
                            return;
                        }
                    }
                    // Escape lets go of a dragged tab or workspace where it began.
                    if event.keystroke.key == "escape" && cx.has_active_drag() {
                        browser.reorder_target = None;
                        cx.stop_active_drag(window);
                        cx.stop_propagation();
                        return;
                    }
                    if browser.editing.is_some() {
                        return;
                    }
                    let key = &event.keystroke;
                    // The jump field keeps typing and editing; arrows move its
                    // highlight unless an input method is composing. Only a
                    // shortcut that moves focus elsewhere closes Jump first.
                    if let Some(jump) = &browser.jump {
                        let command = shortcuts::command_for(key);
                        let numbered = if cfg!(target_os = "macos") {
                            key.modifiers.platform
                                && !key.modifiers.control
                                && key.key.parse::<u8>().is_ok()
                        } else {
                            shortcuts::numbered(key).is_some()
                        };
                        if command == Some(shortcuts::Command::Jump) {
                            // Falls through: the command closes Jump again.
                        } else if command.is_some() || numbered {
                            browser.close_jump(window, cx);
                        } else {
                            if !key.modifiers.modified() && !jump.composing(cx) {
                                let step = match key.key.as_str() {
                                    "up" => Some(-1),
                                    "down" => Some(1),
                                    _ => None,
                                };
                                if let Some(step) = step {
                                    browser.jump_move(step, cx);
                                    cx.stop_propagation();
                                }
                            }
                            return;
                        }
                    }
                    if let Some(chooser) = &browser.chooser {
                        if key.key == "escape" && !chooser.view.read(cx).composing(cx) {
                            browser.chooser = None;
                            if let Some(focus) = &browser.navigation {
                                window.focus(focus, cx);
                            }
                            cx.stop_propagation();
                            cx.notify();
                            return;
                        }
                        if chooser.view.read(cx).composing(cx) {
                            return;
                        }
                    }
                    if (browser.tab_menu.is_some()
                        || browser.agent_menu.is_some()
                        || browser.presence_menu.is_some()
                        || browser.workspace_menu
                        || browser.icon_picker)
                        && key.key == "escape"
                    {
                        browser.close_menus();
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    // Escape restores the pane layout before the reader or terminal
                    // handles it. Open dialogs and menus retain their own Escape above.
                    if key.key == "escape"
                        && !key.modifiers.modified()
                        && (browser
                            .navigation
                            .as_ref()
                            .is_some_and(|focus| focus.is_focused(window))
                            || browser
                                .terminals
                                .values()
                                .any(|terminal| terminal.read(cx).has_focus(window, cx))
                            || browser.browser_views.values().any(|view| {
                                let view = view.read(cx);
                                view.has_focus(window) && !view.composing()
                            }))
                        && let Some(layout) = &mut browser.layout
                        && layout.model().focus_mode()
                    {
                        layout.model_mut().set_focus_mode(false);
                        browser.pane_drag = None;
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    let command = shortcuts::command_for(key);
                    let handled = match command {
                        Some(shortcuts::Command::ClosePane) => {
                            browser.close_pane(window, cx);
                            true
                        }
                        Some(shortcuts::Command::CloseTab) => {
                            browser.close_tab(window, cx);
                            true
                        }
                        Some(shortcuts::Command::Detach) => {
                            browser.detach_focused(window, cx);
                            true
                        }
                        Some(shortcuts::Command::NewWorkspace) => {
                            browser.begin_workspace(window, cx);
                            true
                        }
                        Some(shortcuts::Command::NewTab) => {
                            browser.create(Create::Tab, window, cx);
                            true
                        }
                        Some(shortcuts::Command::SplitRight) => {
                            browser.create(Create::Split(Direction::Right), window, cx);
                            true
                        }
                        Some(shortcuts::Command::SplitBelow) => {
                            browser.create(Create::Split(Direction::Below), window, cx);
                            true
                        }
                        Some(shortcuts::Command::Attach) => {
                            if let Some(pane) = browser
                                .layout
                                .as_ref()
                                .and_then(|layout| layout.model().pane())
                                .map(|pane| pane.id.clone())
                            {
                                browser.open_attach(&pane, window, cx);
                            }
                            true
                        }
                        Some(shortcuts::Command::RenameTab) => {
                            browser.begin_name(true, window, cx);
                            true
                        }
                        Some(shortcuts::Command::RenameWorkspace) => {
                            browser.begin_name(false, window, cx);
                            true
                        }
                        Some(shortcuts::Command::Jump) => {
                            // Open under the panel's workspace block.
                            let t = design::tokens();
                            let below = browser.sidebar_top(window)
                                + t.size.workspace_tile
                                + t.size.workspace_block_padding * 2.0
                                + t.space.s8;
                            browser.open_jump(point(px(t.space.s12), px(below)), window, cx);
                            true
                        }
                        _ => false,
                    };
                    if handled {
                        for (view, _) in browser.views.values() {
                            view.read(cx).focus_native(cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                    if command.is_none()
                        && browser.chooser.is_none()
                        && browser.tab_menu.is_none()
                        && browser.agent_menu.is_none()
                        && browser.presence_menu.is_none()
                        && !browser.workspace_menu
                        && !browser.icon_picker
                        && browser
                            .navigation
                            .as_ref()
                            .is_some_and(|focus| focus.is_focused(window))
                        && let Some(pane) = browser
                            .keyboard_pane()
                            .filter(|leaf| leaf.empty && leaf.attachment.is_none())
                            .map(|leaf| leaf.id.clone())
                        && let Some((chooser, _)) = browser.new_panes.get(&pane)
                        && chooser.update(cx, |chooser, cx| chooser.key(key, cx))
                    {
                        cx.stop_propagation();
                        return;
                    }
                    if command.is_none()
                        && browser
                            .navigation
                            .as_ref()
                            .is_some_and(|focus| focus.is_focused(window))
                        && let Some(pane) = browser.keyboard_pane().map(|leaf| leaf.id.clone())
                        && let Some((view, _)) = browser.views.get(&pane)
                        // A held Escape's repeats never step out of a view
                        // or confirm leaving it.
                        && !(event.is_held && key.key == "escape")
                        && view.update(cx, |view, cx| view.key(key, window, cx))
                    {
                        cx.stop_propagation();
                        return;
                    }
                    let sidebar = command == Some(shortcuts::Command::FocusPanel);
                    let navigated = browser
                        .layout
                        .as_mut()
                        .is_some_and(|layout| layout.navigate_mut(|m| navigate_key(m, key)));
                    if sidebar || navigated {
                        // Keyboard navigation needs the same native responder
                        // handoff as a click outside the HTML document.
                        for (view, _) in browser.views.values() {
                            view.read(cx).focus_native(cx);
                        }
                        if let Some(focus) = &browser.navigation {
                            window.focus(focus, cx);
                        }
                        if navigated
                            && let Some(leaf) = browser
                                .layout
                                .as_ref()
                                .and_then(|layout| layout.model().pane())
                        {
                            if let Some(chooser) = browser
                                .chooser
                                .as_ref()
                                .filter(|chooser| chooser.destination.pane == leaf.id)
                            {
                                let focus = chooser.view.read(cx).focus_handle(cx);
                                window.focus(&focus, cx);
                            } else if let Some(terminal) = browser.terminals.get(&leaf.id)
                                && terminal.read(cx).target.matches_leaf(leaf)
                            {
                                terminal
                                    .update(cx, |terminal, cx| terminal.focus_terminal(window, cx));
                            }
                        }
                        browser.close_menus();
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .children(pro_banner::band(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(sidebar)
                    .child(content),
            )
            .child(status)
            .children(overlay)
            .children(
                self.onboarding
                    .as_ref()
                    .map(|(onboarding, _)| onboarding.clone()),
            )
            // Last painted means first in the bubble phase. Let every button
            // clear its press in capture before suppressing drag-generated clicks.
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        window.on_mouse_event(
                            move |event: &gpui::MouseUpEvent, phase, window, cx| {
                                if phase.bubble() {
                                    pane_drag_end(event, window, cx);
                                }
                            },
                        );
                    },
                )
                .absolute()
                .size_full(),
            );
        window_controls::frame(body, "Agent Interface", window, cx)
    }
}

/// The saved change that shows `name` in `profile_id`'s workspace, or `None` when
/// that workspace already shows it. Only first run takes over an untouched window.
fn setup_agent_layout(
    layout: &WindowLayout,
    name: &str,
    profile_id: &str,
    label: &str,
    first_run: bool,
) -> Option<(Document, Layout)> {
    let bound =
        |space: &agent_interface_core::Workspace| space.profile_id.as_deref() == Some(profile_id);
    let shows_agent = layout
        .model()
        .workspaces
        .iter()
        .filter(|space| bound(space))
        .any(|space| {
            space
                .tabs
                .iter()
                .flat_map(|tab| tab.tree.leaves())
                .any(|leaf| {
                    leaf.attachment
                        .as_ref()
                        .is_some_and(|attachment| attachment.session == name)
                })
        });
    if shows_agent {
        return None;
    }
    let existing = layout
        .model()
        .workspaces
        .iter()
        .find(|space| bound(space))
        .map(|space| space.id.clone());
    let untouched = first_run
        && layout.model().workspaces.len() == 1
        && layout.model().workspaces[0].profile_id.is_none()
        && layout.model().workspaces[0]
            .tabs
            .iter()
            .flat_map(|tab| tab.tree.leaves())
            .all(|leaf| leaf.empty);
    let (base, mut proposed) = if existing.is_some() || untouched {
        layout.save_snapshot()
    } else {
        workspace::create_profile(layout, label)?
    };
    if let Some(id) = &existing {
        proposed.choose_workspace(id);
    } else {
        let selected = proposed.selected.clone();
        let space = proposed
            .workspaces
            .iter_mut()
            .find(|space| space.id == selected)?;
        space.profile_id = Some(profile_id.to_owned());
    }
    let added = proposed.add_tab(Some(name.into()), "/".into(), true)
        && proposed.attach(Some(Attachment {
            remote_profile: None,
            session: name.into(),
            source_socket: None,
        }));
    added.then_some((base, proposed))
}

// Navigation changes this window's selection only. An unavailable terminal keeps
// focus on navigation; no keys are queued for a future connection.
fn navigate_key(model: &mut agent_interface_core::Layout, key: &gpui::Keystroke) -> bool {
    // Numbered selection stays fixed; other navigation comes from settings.
    if let Some((number, workspace)) = shortcuts::numbered(key) {
        if workspace {
            model.choose_workspace_number(number);
        } else {
            model.choose_tab_number(number);
        }
        return true;
    }
    match shortcuts::command_for(key) {
        Some(shortcuts::Command::NextPane) => {
            model.next_pane(1);
        }
        Some(shortcuts::Command::PreviousPane) => {
            model.next_pane(-1);
        }
        Some(shortcuts::Command::NextTab) => {
            model.next_tab(1);
        }
        Some(shortcuts::Command::PreviousTab) => {
            model.next_tab(-1);
        }
        Some(shortcuts::Command::NextWorkspace) => {
            model.next_workspace(1);
        }
        Some(shortcuts::Command::PreviousWorkspace) => {
            model.next_workspace(-1);
        }
        Some(shortcuts::Command::FocusPane) => {
            if model.pane().is_some() {
                model.set_focus_mode(!model.focus_mode());
            }
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_store::{Document, Error, Store};

    #[test]
    fn an_opening_opens_only_where_it_was_chosen_and_is_dropped_once_owed_nowhere() {
        use workspace_profiles::Owner;
        let (_first_dir, first) = crate::roster::content::tests::provider_joined("a");
        let (_second_dir, second) = crate::roster::content::tests::provider_joined("b");
        let owed = |workspace: &str, owner: Owner| Owed {
            workspace: workspace.into(),
            owner,
            opening: views::Opening::Section(views::Section::Plans),
        };
        let bound = owed("space", Owner::Bound(first.connection_key()));
        assert!(bound.fits("space", Some(&Owner::Bound(first.connection_key())), true));
        // Another workspace, another profile, a profile gone, or a pane
        // that no longer shows the workspace pane: never there.
        assert!(!bound.fits("other", Some(&Owner::Bound(first.connection_key())), true));
        assert!(!bound.fits("space", Some(&Owner::Bound(second.connection_key())), true));
        assert!(!bound.fits("space", Some(&Owner::Standalone), true));
        assert!(!bound.fits("space", None, true));
        assert!(!bound.fits("space", Some(&Owner::Bound(first.connection_key())), false));
        assert!(owed("space", Owner::Standalone).fits("space", Some(&Owner::Standalone), true));
        // The pane whose save is out keeps its opening; of the others, only
        // those whose pane still fits them.
        let mut openings = HashMap::from([
            ("saving".to_owned(), owed("space", Owner::Standalone)),
            ("shown".to_owned(), owed("space", Owner::Standalone)),
            ("closed".to_owned(), owed("space", Owner::Standalone)),
            ("moved".to_owned(), owed("space", Owner::Standalone)),
        ]);
        let panes = [("shown", "space"), ("moved", "other")];
        keep_owed(&mut openings, Some("saving"), |pane, owed| {
            panes
                .iter()
                .any(|(id, space)| *id == pane && owed.fits(space, Some(&Owner::Standalone), true))
        });
        let mut kept: Vec<&str> = openings.keys().map(String::as_str).collect();
        kept.sort_unstable();
        assert_eq!(kept, ["saving", "shown"]);
        // With no save out, the pane that was saving keeps it only if it fits.
        keep_owed(&mut openings, None, |pane, _| pane == "shown");
        assert_eq!(openings.keys().collect::<Vec<_>>(), ["shown"]);
    }

    #[test]
    fn a_runs_label_becomes_a_name_the_library_keeps() {
        assert_eq!(tab_name("Research\u{a0}sizing\tnow"), "Research sizing now");
        assert_eq!(tab_name("gpt-example"), "gpt-example");
        assert_eq!(tab_name("\u{200b} \n"), "Run");
    }

    #[test]
    fn saved_reader_survives_tab_navigation_but_not_detach() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open_or_create(directory.path()).unwrap();
        let mut model = store.load().unwrap().model().clone();
        model.add_tab(None, "/work".into(), true);
        let tab = model.tab().unwrap().id.clone();
        let id = model.pane().unwrap().id.clone();
        let view = View::of(agent_interface_core::ViewKind::Reports);
        assert!(model.show_view(&tab, &id, view.clone()));
        model.add_tab(None, "/work".into(), true);
        assert_ne!(model.tab().unwrap().id, tab);
        assert!(saved_view(&model, &id, &view));
        model.choose_tab(&tab);
        assert!(model.detach_pane());
        assert!(!saved_view(&model, &id, &view));
    }

    #[test]
    fn a_watched_swarm_keeps_past_members_and_starts_over_on_another_server() {
        let mut watched = HashMap::new();
        let key = || ("space".to_owned(), "fix".to_owned());
        watch_swarm(&mut watched, key(), "/one", "lead", &["coder".into()]);
        watch_swarm(&mut watched, key(), "/one", "lead", &["helper".into()]);
        let (source, sessions) = &watched[&key()];
        assert_eq!(source, "/one");
        assert_eq!(sessions.len(), 3);
        watch_swarm(&mut watched, key(), "/two", "lead", &[]);
        let (source, sessions) = &watched[&key()];
        assert_eq!(source, "/two");
        assert_eq!(sessions.len(), 1);
    }

    #[test]
    fn close_tab_does_not_remove_the_refresh_fallback() {
        let path = std::path::Path::new("layouts.db");
        let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[],"selected":""}],"selected":"000000000001","focus":false}"#;
        let document = Document::parse(raw.into(), path).unwrap();
        let mut model = document.model().clone();
        model.add_tab(Some("Closing".into()), "/tmp".into(), true);
        let mut peer = model.clone();
        peer.add_tab(Some("Survivor".into()), "/tmp".into(), true);
        let survivor = peer.tab().unwrap().id.clone();
        peer.choose_tab(&model.tab().unwrap().id);
        let document = document.with_model(&peer, path).unwrap();
        let mut layout = WindowLayout::new(document.clone());
        let workspace = layout.model().selected.clone();
        let tab = layout.model().tab().unwrap().id.clone();
        assert!(close_tab_proposal(&layout, &workspace, &tab).is_some());

        peer.close_tab();
        let refreshed = layout
            .refresh(document.with_model(&peer, path).unwrap(), path)
            .unwrap();
        assert!(!refreshed.conflict);
        assert!(refreshed.active_tree_changed);
        assert_eq!(layout.model().tab().unwrap().id, survivor);
        assert!(close_tab_proposal(&layout, &workspace, &tab).is_none());
        assert_eq!(layout.model().workspace().unwrap().tabs.len(), 1);
    }

    #[test]
    fn a_pinned_tab_keeps_its_last_pane_and_stays_open() {
        let path = std::path::Path::new("layouts.db");
        let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[],"selected":""}],"selected":"000000000001","focus":false}"#;
        let document = Document::parse(raw.into(), path).unwrap();
        let mut model = document.model().clone();
        model.add_tab(None, "/tmp".into(), true);
        let tab = model.tab().unwrap().id.clone();
        assert!(model.set_tab_pinned(&tab, true));
        let pane = model.pane().unwrap().clone();
        let layout = WindowLayout::new(document.with_model(&model, path).unwrap());
        let workspace = model.selected.clone();
        assert!(close_pane_proposal(&layout, &workspace, &tab, &pane).is_none());
        assert!(close_tab_proposal(&layout, &workspace, &tab).is_none());
    }

    #[test]
    fn leaving_a_view_detaches_only_the_pane_as_shown() {
        let directory = tempfile::tempdir().unwrap();
        drop(Store::open_or_create(directory.path()).unwrap());
        let mut store = Store::open_existing_writable(directory.path()).unwrap();
        let mut base = store.load().unwrap();
        let mut model = base.model().clone();
        model.add_tab(None, "/work".into(), true);
        let first = model.pane().unwrap().id.clone();
        model.split(Direction::Right, "/work".into(), true);
        let tab = model.tab().unwrap().id.clone();
        let viewing = model.pane().unwrap().id.clone();
        let reports = View::of(agent_interface_core::ViewKind::Reports);
        assert!(model.show_view(&tab, &viewing, reports.clone()));
        assert!(model.choose_pane(&first));
        assert!(!store.save(&mut base, &model).unwrap().conflict);
        let layout = WindowLayout::new(store.load().unwrap());
        let workspace = model.selected.clone();
        let profile = model.workspace().unwrap().profile_id.clone();
        let shown = layout
            .model()
            .tab()
            .unwrap()
            .tree
            .leaves()
            .into_iter()
            .find(|pane| pane.id == viewing)
            .unwrap()
            .clone();
        // Another workspace, or another profile, refuses the edit.
        assert!(leave_view_proposal(&layout, "elsewhere", &profile, &shown, &reports).is_none());
        assert!(
            leave_view_proposal(&layout, &workspace, &Some("other".into()), &shown, &reports)
                .is_none()
        );
        // A pane changed since it was drawn refuses it too.
        let mut replaced = shown.clone();
        replaced.view = None;
        assert!(leave_view_proposal(&layout, &workspace, &profile, &replaced, &reports).is_none());
        // A view that is no longer the one shown cannot leave.
        let skills = View::of(agent_interface_core::ViewKind::Skills);
        assert!(leave_view_proposal(&layout, &workspace, &profile, &shown, &skills).is_none());
        let (_, proposed) =
            leave_view_proposal(&layout, &workspace, &profile, &shown, &reports).unwrap();
        let left = proposed
            .tab()
            .unwrap()
            .tree
            .leaves()
            .into_iter()
            .find(|pane| pane.id == viewing)
            .unwrap()
            .clone();
        assert!(left.empty && left.view.is_none());
        assert_eq!(proposed.tab().unwrap().tree.leaves().len(), 2);
    }

    #[test]
    fn close_pane_preserves_siblings_and_rejects_a_refreshed_target() {
        let directory = tempfile::tempdir().unwrap();
        drop(Store::open_or_create(directory.path()).unwrap());
        let mut store = Store::open_existing_writable(directory.path()).unwrap();
        let mut base = store.load().unwrap();
        let mut model = base.model().clone();
        model.add_tab(None, "/work".into(), true);
        let first = model.pane().unwrap().clone();
        model.split(Direction::Right, "/work".into(), true);
        let closing = model.pane().unwrap().clone();
        assert!(!store.save(&mut base, &model).unwrap().conflict);
        let mut layout = WindowLayout::new(store.load().unwrap());
        let workspace = model.selected.clone();
        let tab = model.tab().unwrap().id.clone();
        let (mut base, proposed) =
            close_pane_proposal(&layout, &workspace, &tab, &closing).unwrap();
        assert_eq!(layout.model().tab().unwrap().tree.leaves().len(), 2);
        let result = store.save(&mut base, &proposed).unwrap();
        layout.saved(base, &result);
        assert_eq!(layout.model().tab().unwrap().id, tab);
        assert_eq!(layout.model().pane(), Some(&first));
        assert_eq!(store.load().unwrap().model().pane(), Some(&first));
        assert!(close_pane_proposal(&layout, &workspace, &tab, &closing).is_none());
        let (_, proposed) = close_pane_proposal(&layout, &workspace, &tab, &first).unwrap();
        assert!(
            proposed.tab().is_none(),
            "closing the final pane closes its tab"
        );
    }

    #[test]
    fn detach_saves_ordinary_terminals_and_views_as_the_same_empty_pane() {
        let directory = tempfile::tempdir().unwrap();
        drop(Store::open_or_create(directory.path()).unwrap());
        let mut store = Store::open_existing_writable(directory.path()).unwrap();
        let base = store.load().unwrap();
        let mut model = base.model().clone();
        model.add_tab(None, "/work".into(), true);
        model.open_terminal();
        let pane = model.pane().unwrap().clone();
        let tab = model.tab().unwrap().id.clone();
        for view in [None, Some(View::of(agent_interface_core::ViewKind::Skills))] {
            if let Some(view) = view {
                assert!(model.detach_pane());
                assert!(model.show_view(&tab, &pane.id, view));
            }
            let mut base = store.load().unwrap();
            assert!(!store.save(&mut base, &model).unwrap().conflict);
            let mut layout = WindowLayout::new(store.load().unwrap());
            let target = Target {
                connection: None,
                leaf: layout.model().pane().unwrap().clone(),
                directory: None,
                source: Err("No source socket".into()),
            };
            let (mut base, mut proposed) = layout.save_snapshot();
            assert!(target.detach_from(&mut proposed));
            assert_eq!(layout.model().pane(), Some(&target.leaf));
            let result = store.save(&mut base, &proposed).unwrap();
            assert!(!result.conflict);
            layout.saved(base, &result);
            let saved = store.load().unwrap();
            let empty = saved.model().pane().unwrap();
            assert!(empty.empty && empty.view.is_none() && empty.attachment.is_none());
            assert_eq!(empty.id, pane.id);
            assert_eq!(empty.cwd, pane.cwd);
            assert_eq!(layout.model().pane(), Some(empty));
            assert_eq!(layout.model().tab().unwrap().id, tab);
            assert!(!target.detach_from(layout.model_mut()));
            assert!(layout.model_mut().show_view(
                &tab,
                &pane.id,
                View::of(agent_interface_core::ViewKind::Reports)
            ));
            assert!(!target.detach_from(layout.model_mut()));
        }
    }

    #[test]
    fn edited_close_shortcuts_replace_native_bindings_and_round_trip() {
        use shortcuts::{Bindings, Chord, Command};
        let key = |text| gpui::Keystroke::parse(shortcuts::platform_key(text)).unwrap();
        let mut bindings = Bindings::default();
        assert_eq!(
            bindings.command_for(&key("cmd-w")),
            Some(Command::ClosePane)
        );
        assert_eq!(
            bindings.command_for(&key("cmd-shift-w")),
            Some(Command::CloseTab)
        );
        assert_eq!(
            bindings.command_for(&key("cmd-shift-x")),
            Some(Command::Detach)
        );
        bindings
            .assign(Command::ClosePane, Chord::parse("ctrl-alt-w").unwrap())
            .unwrap();
        bindings
            .assign(
                Command::NewTab,
                Chord::parse(shortcuts::platform_key("cmd-w")).unwrap(),
            )
            .unwrap();
        let changes = bindings.changed();
        let restored =
            Bindings::from_entries(changes.iter().map(|(id, chord)| (*id, chord.as_str())));
        assert_eq!(restored, bindings);
        assert_eq!(restored.command_for(&key("cmd-w")), Some(Command::NewTab));
        let native = application_bindings(&restored);
        assert!(
            native
                .iter()
                .all(|binding| binding.match_keystrokes(&[key("cmd-w")]).is_none())
        );
        assert!(
            native
                .iter()
                .any(|binding| binding.match_keystrokes(&[key("ctrl-alt-w")]) == Some(false))
        );

        // New defaults must not take keys away from previously saved commands.
        let upgraded = Bindings::from_entries([
            ("jump", shortcuts::platform_key("cmd-shift-x")),
            ("new-tab", shortcuts::platform_key("cmd-shift-w")),
        ]);
        assert_eq!(
            upgraded.command_for(&key("cmd-shift-x")),
            Some(Command::Jump)
        );
        assert_eq!(
            upgraded.command_for(&key("cmd-shift-w")),
            Some(Command::NewTab)
        );
        assert_eq!(upgraded.chord(Command::Detach), None);
        assert_eq!(upgraded.chord(Command::CloseTab), None);
        let native = application_bindings(&upgraded);
        assert!(native.iter().all(|binding| {
            binding.match_keystrokes(&[key("cmd-shift-x")]).is_none()
                && binding.match_keystrokes(&[key("cmd-shift-w")]).is_none()
        }));
        let changes = upgraded.changed();
        assert_eq!(
            Bindings::from_entries(changes.iter().map(|(id, chord)| (*id, chord.as_str()))),
            upgraded
        );
    }

    #[test]
    fn detaching_and_closing_a_tab_apply_only_after_saving() {
        let directory = tempfile::tempdir().unwrap();
        drop(Store::open_or_create(directory.path()).unwrap());
        let mut store = Store::open_existing_writable(directory.path()).unwrap();
        let mut base = store.load().unwrap();
        let mut model = base.model().clone();
        model.add_tab(None, "/work".into(), true);
        model.attach(Some(Attachment {
            remote_profile: None,
            session: "worker".into(),
            source_socket: Some("/fixture/source".into()),
        }));
        assert!(!store.save(&mut base, &model).unwrap().conflict);
        let mut layout = WindowLayout::new(store.load().unwrap());
        let target = Target {
            connection: None,
            leaf: layout.model().pane().unwrap().clone(),
            directory: Some(directory.path().into()),
            source: Ok("/fixture/source".into()),
        };
        let (mut base, mut proposed) = layout.save_snapshot();
        assert!(target.detach_from(&mut proposed));
        assert!(layout.model().pane().unwrap().attachment.is_some());
        let result = store.save(&mut base, &proposed).unwrap();
        layout.saved(base, &result);
        assert!(layout.model().pane().unwrap().empty);
        assert!(store.load().unwrap().model().pane().unwrap().empty);
        let (mut base, mut proposed) = layout.save_snapshot();
        assert!(proposed.close_tab());
        assert!(layout.model().tab().is_some());
        let result = store.save(&mut base, &proposed).unwrap();
        layout.saved(base, &result);
        assert!(layout.model().tab().is_none());
        assert_eq!(layout.model().workspaces.len(), 1);
        assert!(store.load().unwrap().model().tab().is_none());
    }

    #[test]
    fn attachment_guards_empty_displayed_panes_and_keeps_the_original_destination() {
        let mut model = Layout::initial("/tmp".into());
        model.split(Direction::Right, "/tmp".into(), true);
        let pane = model.pane().unwrap().id.clone();
        let edit = AttachmentEdit::capture(&model).unwrap();
        let attachment = Attachment {
            remote_profile: None,
            session: "existing worker".into(),
            source_socket: Some("/fixture/source".into()),
        };
        model.next_pane(1);
        assert!(edit.apply(&mut model, attachment.clone()));
        assert_eq!(model.pane().unwrap().id, pane);
        assert_eq!(model.pane().unwrap().cwd.as_deref(), Some("/tmp"));
        assert!(!model.pane().unwrap().empty);

        model.split(Direction::Right, "/tmp".into(), true);
        let empty = AttachmentEdit::capture(&model).unwrap();
        model.open_terminal();
        let before = model.clone();
        assert!(!empty.apply(&mut model, attachment.clone()));
        assert_eq!(
            model, before,
            "peer-filled ordinary shell must not be overwritten"
        );

        model.split(Direction::Right, "/tmp".into(), true);
        let hidden = AttachmentEdit::capture(&model).unwrap();
        model.next_pane(1);
        model.set_focus_mode(true);
        assert!(!hidden.apply(&mut model, attachment.clone()));
        model.set_focus_mode(false);
        assert!(hidden.apply(&mut model, attachment.clone()));

        let menu = AttachmentEdit::capture(&model).unwrap();
        model.split(Direction::Below, "/tmp".into(), true);
        assert!(
            menu.apply(&mut model, attachment),
            "safe refreshed changes to another pane remain valid"
        );
    }

    #[test]
    fn ordinary_shell_proposals_keep_the_empty_pane_until_saved_and_reject_stale_targets() {
        let path = std::path::Path::new("layouts.db");
        let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[{"id":"000000000002","name":"Tab","tree":{"id":"000000000003","agent":null,"empty":true,"cwd":"/tmp"},"focus":"000000000003"}],"selected":"000000000002"}],"selected":"000000000001","focus":false}"#;
        let mut window = WindowLayout::new(Document::parse(raw.into(), path).unwrap());
        let destination = AttachmentEdit::capture(window.model()).unwrap();
        let before = window.model().pane().unwrap().clone();
        let (_, proposed) = destination.propose_shell(&mut window).unwrap();
        assert_eq!(window.model().pane(), Some(&before));
        let ordinary = proposed.pane().unwrap();
        assert!(!ordinary.empty);
        assert!(ordinary.attachment.is_none());
        assert_eq!(ordinary.id, before.id);
        assert_eq!(ordinary.cwd, before.cwd);
        window.model_mut().open_terminal();
        assert!(destination.propose_shell(&mut window).is_none());
        let ordinary = AttachmentEdit::capture(window.model()).unwrap();
        assert!(ordinary.propose_shell(&mut window).is_some());
        window.model_mut().attach(Some(Attachment {
            remote_profile: None,
            session: "external".into(),
            source_socket: Some("/fixture/source".into()),
        }));
        assert!(ordinary.propose_shell(&mut window).is_none());
        let external = AttachmentEdit::capture(window.model()).unwrap();
        assert!(external.propose_shell(&mut window).is_none());
        window.model_mut().add_tab(None, "/tmp".into(), true);
        assert!(destination.propose_shell(&mut window).is_none());
    }

    #[test]
    fn an_attachment_proposal_is_displayed_only_after_a_successful_save() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("layouts.db");
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch("CREATE TABLE terminal_layout (id INTEGER PRIMARY KEY, value TEXT)")
            .unwrap();
        let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[{"id":"000000000002","name":"Tab","tree":{"id":"000000000003","direction":"right","first":{"id":"000000000004","agent":null,"empty":true,"cwd":"/tmp","extension":"keep"},"second":{"id":"000000000005","agent":null,"cwd":"/tmp"}},"focus":"000000000004"}],"selected":"000000000002"}],"selected":"000000000001","focus":false}"#;
        connection
            .execute("INSERT INTO terminal_layout VALUES (1, ?1)", [raw])
            .unwrap();
        let mut store = Store::open_existing_writable(directory.path()).unwrap();
        let mut window = WindowLayout::new(store.load().unwrap());
        let destination = AttachmentEdit::capture(window.model()).unwrap();
        window.model_mut().next_pane(1);
        assert_ne!(window.model().pane().unwrap().id, destination.pane);
        let (mut base, proposed) = destination
            .propose(
                &mut window,
                Attachment {
                    remote_profile: None,
                    session: "worker".into(),
                    source_socket: Some("/fixture/source".into()),
                },
            )
            .unwrap();
        assert_eq!(window.model().pane().unwrap().id, destination.pane);
        assert!(
            window.model().pane().unwrap().empty,
            "pre-commit display retains the existing model"
        );
        // An invalid peer document makes saving fail without exposing the proposal.
        connection
            .execute("UPDATE terminal_layout SET value = '{}'", [])
            .unwrap();
        assert!(store.save(&mut base, &proposed).is_err());
        assert!(window.model().pane().unwrap().empty);
        connection
            .execute("UPDATE terminal_layout SET value = ?1", [raw])
            .unwrap();
        let result = store.save(&mut base, &proposed).unwrap();
        assert!(window.model().pane().unwrap().empty);
        assert!(window.saved(base, &result));
        assert_eq!(
            window
                .model()
                .pane()
                .unwrap()
                .attachment
                .as_ref()
                .unwrap()
                .session,
            "worker"
        );
        let saved = store.load().unwrap();
        assert!(saved.raw_json().contains("\"extension\":\"keep\""));
        assert!(!saved.raw_json().contains("\"empty\""));

        // Returning to the captured shell preserves the attachment until commit,
        // even after focus moves, and never redirects to a different pane.
        let menu = TabMenu {
            origin: None,
            ticket: Rc::new(()),
            creation: None,
            workspace: window.model().selected.clone(),
            tab: window.model().tab().unwrap().clone(),
            shell: window.model().attachment_target(),
        };
        let attached = window.model().pane().unwrap().clone();
        window.model_mut().next_pane(1);
        let (mut shell_base, shell_model) = menu.shell_proposal(&mut window).unwrap();
        assert_eq!(window.model().pane().unwrap(), &attached);
        assert_eq!(shell_model.pane().unwrap().attachment, None);
        assert_eq!(shell_model.pane().unwrap().id, attached.id);
        assert_eq!(shell_model.pane().unwrap().cwd, attached.cwd);
        let shell_result = store.save(&mut shell_base, &shell_model).unwrap();
        assert_eq!(window.model().pane().unwrap(), &attached);
        assert!(window.saved(shell_base, &shell_result));
        assert_eq!(window.model().pane().unwrap().attachment, None);
        assert!(menu.shell_proposal(&mut window).is_none());
        assert!(
            store
                .load()
                .unwrap()
                .raw_json()
                .contains("\"extension\":\"keep\"")
        );
        let (mut base, mut restored) = window.save_snapshot();
        restored.attach(attached.attachment);
        let result = store.save(&mut base, &restored).unwrap();
        window.saved(base, &result);

        // A later conflict adopts the peer attachment, never the rejected choice.
        let destination = AttachmentEdit::capture(window.model()).unwrap();
        let (mut base, mut proposed) = window.save_snapshot();
        destination.apply(
            &mut proposed,
            Attachment {
                remote_profile: None,
                session: "local".into(),
                source_socket: Some("/fixture/source".into()),
            },
        );
        let mut peer = store.load().unwrap();
        let mut peer_model = peer.model().clone();
        peer_model.attach(Some(Attachment {
            remote_profile: None,
            session: "peer".into(),
            source_socket: Some("/fixture/source".into()),
        }));
        assert!(!store.save(&mut peer, &peer_model).unwrap().conflict);
        let result = store.save(&mut base, &proposed).unwrap();
        assert!(result.conflict);
        assert_eq!(
            window
                .model()
                .pane()
                .unwrap()
                .attachment
                .as_ref()
                .unwrap()
                .session,
            "worker"
        );
        assert!(window.saved(base, &result));
        assert_eq!(
            window
                .model()
                .pane()
                .unwrap()
                .attachment
                .as_ref()
                .unwrap()
                .session,
            "peer"
        );
    }

    #[test]
    fn tab_options_reject_changed_targets_and_moves_keep_the_terminal_tree() {
        let mut model = agent_interface_core::Layout::initial("/tmp".into());
        model.split(Direction::Right, "/tmp".into(), true);
        let tab = model.tab().unwrap().clone();
        let source = model.selected.clone();
        let menu = TabMenu {
            origin: None,
            ticket: Rc::new(()),
            creation: None,
            workspace: source.clone(),
            tab: tab.clone(),
            shell: None,
        };
        assert!(menu.current(&model));
        model.rename_tab("Peer rename");
        assert!(!menu.current(&model));
        model.rename_tab(&tab.name);
        model.add_tab(Some("Other".into()), "/tmp".into(), true);
        assert!(!menu.current(&model));
        model.choose_tab(&tab.id);
        model.workspaces[0].tabs.swap(0, 1);
        assert!(menu.current(&model));
        assert_eq!(model.workspace().unwrap().tabs[1], tab);
        model.add_workspace("Destination".into());
        let destination = model.selected.clone();
        model.choose_workspace(&source);
        assert!(model.transfer_tab(&destination));
        assert_eq!(model.tab(), Some(&tab));
        assert!(!menu.current(&model));
    }

    #[test]
    fn the_first_setup_agent_opens_in_a_workspace_bound_to_its_profile() {
        let window = |raw: &str| {
            WindowLayout::new(
                Document::parse(raw.into(), std::path::Path::new("layouts.db")).unwrap(),
            )
        };
        // An untouched window's workspace takes the binding.
        let fresh = window(
            r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[],"selected":""}],"selected":"000000000001","focus":true}"#,
        );
        let (_, opened) =
            setup_agent_layout(&fresh, "guide", "default-id", "Default", true).unwrap();
        assert_eq!(opened.workspaces.len(), 1);
        let space = &opened.workspaces[0];
        assert_eq!(space.profile_id.as_deref(), Some("default-id"));
        let attachment = opened.pane().unwrap().attachment.clone().unwrap();
        assert_eq!(attachment.session, "guide");
        assert_eq!(attachment.source_socket, None);
        // Outside first run, such as from Settings, it gets a workspace of its own.
        let (_, own) = setup_agent_layout(&fresh, "guide", "default-id", "Default", false).unwrap();
        assert_eq!(own.workspaces.len(), 2);
        assert_eq!(own.workspaces[0].profile_id, None);
        // A repeat with that workspace saved adds nothing.
        let with = |model: &Layout| {
            let path = std::path::Path::new("layouts.db");
            WindowLayout::new(fresh.save_snapshot().0.with_model(model, path).unwrap())
        };
        let saved = with(&opened);
        assert!(setup_agent_layout(&saved, "guide", "default-id", "Default", true).is_none());
        // Another agent joins the same workspace.
        let (_, second) =
            setup_agent_layout(&saved, "second", "default-id", "Default", true).unwrap();
        assert_eq!(second.workspaces.len(), 1);
        assert_eq!(second.workspaces[0].tabs.len(), 2);
        // Work in an unbound workspace stays put, unbound.
        let mut busy = opened.clone();
        busy.workspaces[0].profile_id = None;
        let busy = with(&busy);
        let (_, separate) =
            setup_agent_layout(&busy, "guide", "default-id", "Default", true).unwrap();
        assert_eq!(separate.workspaces.len(), 2);
        assert_eq!(separate.workspaces[0].profile_id, None);
        assert_eq!(
            separate.workspace().unwrap().profile_id.as_deref(),
            Some("default-id")
        );
    }

    #[test]
    fn settings_binding_matches_the_platform_event() {
        // Linux XKB reports an unshifted comma with Control unchanged. Avoid
        // Shift-comma: punctuation loses its Shift flag and arrives as `<`.
        let event = gpui::Keystroke {
            key: ",".into(),
            key_char: None,
            modifiers: gpui::Modifiers {
                control: !cfg!(target_os = "macos"),
                platform: cfg!(target_os = "macos"),
                ..Default::default()
            },
        };
        let binding = KeyBinding::new(shortcuts::platform_key("cmd-,"), OpenSettings, None);
        assert_eq!(binding.match_keystrokes(&[event]), Some(false));
    }

    #[test]
    fn native_navigation_cycles_saved_selections_without_editing_the_tree() {
        let mut model = agent_interface_core::Layout::initial("/tmp".into());
        let first = model.pane().unwrap().id.clone();
        model.split(Direction::Right, "/tmp".into(), true);
        let second = model.pane().unwrap().id.clone();
        let tree = model.tab().unwrap().tree.clone();
        let key = |value| gpui::Keystroke::parse(value).unwrap();
        assert!(navigate_key(
            &mut model,
            &key(shortcuts::platform_key("cmd-]"))
        ));
        assert_eq!(model.pane().unwrap().id, first);
        assert!(navigate_key(
            &mut model,
            &key(shortcuts::platform_key("cmd-["))
        ));
        assert_eq!(model.pane().unwrap().id, second);
        navigate_key(&mut model, &key(shortcuts::platform_key("cmd-shift-enter")));
        assert!(model.focus_mode());
        assert_eq!(model.tab().unwrap().tree, tree);
        let tab = model.tab().unwrap().id.clone();
        model.add_tab(None, "/tmp".into(), true);
        navigate_key(&mut model, &key(shortcuts::platform_key("cmd-shift-]")));
        assert_eq!(model.tab().unwrap().id, tab);
        let workspace = model.selected.clone();
        model.add_workspace("Other".into());
        navigate_key(&mut model, &key(shortcuts::platform_key("cmd-alt-right")));
        assert_eq!(model.selected, workspace);
        let tab_number = if cfg!(target_os = "macos") {
            "cmd-2"
        } else {
            "alt-2"
        };
        assert!(navigate_key(&mut model, &key(tab_number)));
        assert_eq!(
            model.tab().unwrap().id,
            model.workspace().unwrap().tabs[1].id
        );
        let space_number = if cfg!(target_os = "macos") {
            "cmd-alt-2"
        } else {
            "ctrl-alt-2"
        };
        assert!(navigate_key(&mut model, &key(space_number)));
        assert_eq!(model.selected, model.workspaces[1].id);
        let before = model.clone();
        let missing = if cfg!(target_os = "macos") {
            "cmd-9"
        } else {
            "alt-9"
        };
        assert!(navigate_key(&mut model, &key(missing)));
        assert!(!navigate_key(&mut model, &key("ctrl-]")));
        assert!(!navigate_key(&mut model, &key("cmd-alt-]")));
        assert!(!navigate_key(&mut model, &key("cmd-ctrl-1")));
        assert_eq!(model, before);
    }

    #[test]
    fn agent_state_lookup_omits_offline_and_unavailable_states() {
        let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
        let mut model = Layout::initial("/".into());
        model.workspaces[0].profile_id = Some(connection.identity().profile_id.clone());
        let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[],"selected":""}],"selected":"000000000001","focus":false}"#;
        let path = std::path::Path::new("layouts.db");
        let base = Document::parse(raw.into(), path).unwrap();
        let mut browser = Browser {
            layout: Some(WindowLayout::new(base.with_model(&model, path).unwrap())),
            ..Browser::default()
        };
        browser
            .workspace_profiles
            .bind(&model.workspaces[0], connection.clone());
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update(br#"{"items":[{"name":"worker","state":"busy"},{"name":"idle","state":""},{"name":"gone","state":"offline"}]}"#);
        let roster = agent_status::LiveAgents::default();
        roster.update(snapshot.clone());
        browser.workspace_rosters.insert(
            model.workspaces[0].id.clone(),
            (connection.connection_key(), roster.clone()),
        );
        let states = browser.agent_states().unwrap();
        assert_eq!(states.len(), 2);
        assert_eq!(states["worker"], components::AgentState::Working);
        assert_eq!(
            states["idle"],
            components::AgentState::from_runtime("unknown")
        );
        snapshot.update(b"invalid");
        snapshot.observed_at = std::time::Instant::now().checked_sub(agent_status::TOLERANCE);
        roster.update(snapshot);
        assert!(browser.agent_states().is_none());
    }

    #[test]
    fn refresh_keeps_local_navigation_and_read_errors_keep_the_last_good_layout() {
        let path = std::path::Path::new("layouts.db");
        let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[{"id":"000000000002","name":"First","tree":{"id":"000000000003","agent":null},"focus":"000000000003"}],"selected":"000000000002"}],"selected":"000000000001","focus":false}"#;
        let base = Document::parse(raw.into(), path).unwrap();
        let mut saved = base.model().clone();
        saved.add_tab(Some("Second".into()), "/tmp".into(), true);
        let second = saved.tab().unwrap().id.clone();
        saved.choose_tab("000000000002");
        let mut browser = Browser::default();
        let mut other = Browser::default();
        for window in [&mut browser, &mut other] {
            window.apply(Update {
                document: Some(base.with_model(&saved, path).unwrap()),
                error: None,
            });
        }
        browser
            .layout
            .as_mut()
            .unwrap()
            .model_mut()
            .choose_tab(&second);
        saved.rename_workspace("Updated workspace");
        browser.apply(Update {
            document: Some(base.with_model(&saved, path).unwrap()),
            error: None,
        });
        let model = browser.layout.as_ref().unwrap().model();
        assert_eq!(model.workspace().unwrap().name, "Updated workspace");
        assert_eq!(model.tab().unwrap().id, second);
        assert_eq!(
            other.layout.as_ref().unwrap().model().tab().unwrap().id,
            "000000000002"
        );

        let before = model.clone();
        browser.apply(Update {
            document: None,
            error: Some(Error {
                path: path.into(),
                detail: "fixture read failure".into(),
            }),
        });
        assert_eq!(browser.layout.as_ref().unwrap().model(), &before);
        assert!(
            browser
                .error
                .as_ref()
                .unwrap()
                .contains("fixture read failure")
        );
        browser.apply(Update {
            document: Some(base.with_model(&saved, path).unwrap()),
            error: None,
        });
        assert!(browser.error.is_none());
        assert_eq!(
            browser.layout.as_ref().unwrap().model().tab().unwrap().id,
            second
        );
    }
}

#[cfg(test)]
#[path = "desktop/perf_r2_load5.rs"]
mod perf_r2_load5;
