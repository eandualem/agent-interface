//! Settings, a layer over the main window it was opened from: appearance
//! applies to every open window at once and is saved in the settings file.
//! Built from the design components.

use crate::desktop::components::Scrolling as _;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, Global, MouseButton, SharedString, WeakEntity,
    Window, WindowHandle, div, prelude::*, px,
};

use super::{
    Browser, components as ui,
    design::{self, colors, tokens},
    onboarding::install::home_relative,
    quick::{Group, Quick},
    settings::{self, PaneHeaders, Settings},
    shortcuts,
    theme_editor::{EditorEvent, ThemeEditor},
    themes,
};

#[cfg(target_os = "macos")]
const FIXED: &[(&str, &str, &str)] = &[
    ("Select tab 1–9", "⌘1–9", "Tabs"),
    ("Select workspace 1–9", "⌥⌘1–9", "Workspaces"),
    ("Copy selection", "⌘C", "Terminal"),
    ("Paste", "⌘V", "Terminal"),
    ("Scroll history", "⇧PgUp  ⇧PgDn", "Terminal"),
    ("Select locally in mouse programs", "⇧ drag", "Terminal"),
    ("Settings", "⌘,", "Application"),
    ("New window", "⌘N", "Application"),
    ("Open library", "⌘O", "Application"),
    ("Quit", "⌘Q", "Application"),
];

#[cfg(not(target_os = "macos"))]
const FIXED: &[(&str, &str, &str)] = &[
    ("Select tab 1–9", "Alt+1–9", "Tabs"),
    ("Select workspace 1–9", "Ctrl+Alt+1–9", "Workspaces"),
    ("Copy selection", "Ctrl+Shift+C  Ctrl+Insert", "Terminal"),
    ("Paste", "Ctrl+Shift+V  Shift+Insert", "Terminal"),
    ("Scroll history", "Shift+PgUp  Shift+PgDn", "Terminal"),
    ("Select locally in mouse programs", "Shift+drag", "Terminal"),
    ("Settings", "Ctrl+,", "Application"),
    ("New window", "Ctrl+Shift+N", "Application"),
    ("Open library", "Ctrl+Shift+O", "Application"),
    ("Quit", "Ctrl+Shift+Q", "Application"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    General,
    Appearance,
    StatusRow,
    Shortcuts,
    Agents,
    Profiles,
    Pro,
}

impl Page {
    /// In the order the pages are listed.
    const ALL: [Self; 7] = [
        Self::General,
        Self::Appearance,
        Self::StatusRow,
        Self::Shortcuts,
        Self::Agents,
        Self::Profiles,
        Self::Pro,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::StatusRow => "Status row",
            Self::Shortcuts => "Shortcuts",
            Self::Agents => "Agents",
            Self::Profiles => "Profiles",
            Self::Pro => "Pro",
        }
    }

    /// Its icon also identifies the page on the narrow rail.
    fn icon(self) -> &'static str {
        match self {
            Self::General => "settings",
            Self::Appearance => "palette",
            Self::StatusRow => "sliders-horizontal",
            Self::Shortcuts => "keyboard",
            Self::Agents => "bot",
            Self::Profiles => "layers",
            Self::Pro => "sparkles",
        }
    }

    /// The page Settings last showed in this run, where it opens again.
    fn last() -> Self {
        Self::ALL[usize::from(LAST_PAGE.load(std::sync::atomic::Ordering::Relaxed))]
    }
}

/// The page Settings last showed (`Page::ALL` is in declaration order).
static LAST_PAGE: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(Page::Appearance as u8);

pub struct SettingsWindow {
    origin: super::settings_profiles::Origin,
    page: Page,
    /// Where the page is scrolled to. Profiles has it too, for a page that another
    /// takes the place of.
    scroll: gpui::ScrollHandle,
    /// What Tab reaches, on every page.
    stops: ui::Stops,
    /// The window was narrow when Settings was last drawn: see [`COMPACT`].
    narrow: bool,
    /// Where the list of pages is scrolled to.
    pages_scroll: gpui::ScrollHandle,
    /// The last Tab pressed moved the keys, so held on it writes nothing.
    tab_moved: bool,
    /// What had the keys as Settings was last drawn, and the window's size then.
    had_keys: Option<(Option<gpui::WeakFocusHandle>, gpui::Size<gpui::Pixels>)>,
    /// Built when Profiles is first chosen, so other pages never ask Agent Interface Core.
    profiles: Option<gpui::Entity<super::settings_profiles::Profiles>>,
    /// Built when Pro is first chosen, so other pages never ask Agent Interface Core.
    pro: Option<gpui::Entity<super::settings_pro::Pro>>,
    error: Option<String>,
    focus: gpui::FocusHandle,
    /// The command waiting for its new keys, and why the last keys were refused.
    recording: Option<shortcuts::Command>,
    refusal: Option<String>,
    /// Only themes whose colours can be previewed.
    themes: Vec<Preview>,
    import_open: bool,
    /// Import's menu, which Tab stays in while it is open.
    import_menu: gpui::FocusHandle,
    import_dismissed: Option<((), std::time::Instant)>,
    /// The colour theme chosen in VS Code on this machine, if it is found.
    vscode: Option<themes::vscode::Chosen>,
    /// What the last theme action did, or why it failed.
    theme_note: Option<String>,
    /// The theme file open in the editor.
    editing: Option<Editing>,
    /// Where its card is drawn in the window, as last drawn.
    drawn: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    _keys: gpui::Subscription,
}

/// A theme of the person's own, open in the JSON editor.
struct Editing {
    id: String,
    editor: gpui::Entity<ThemeEditor>,
    /// The text as last saved, for Revert and the unsaved mark.
    saved: String,
    /// Why the text is not a theme, if it is not.
    problem: Option<themes::Error>,
    /// Back was pressed with unsaved changes; pressing it again discards them.
    discarding: bool,
    _events: gpui::Subscription,
}

struct Preview {
    entry: themes::Entry,
    light: bool,
    colors: design::Colors,
}

/// Group by the resolved appearance, including themes that inherit their type.
fn theme_list() -> Vec<Preview> {
    let mut previews: Vec<_> = themes::list()
        .into_iter()
        .filter_map(|entry| {
            let theme = themes::resolve(&entry.id).ok()?;
            Some(Preview {
                entry,
                light: theme.light,
                colors: theme.colors,
            })
        })
        .collect();
    previews.sort_by_key(|p| {
        (
            p.light,
            p.entry.origin != themes::Origin::BuiltIn,
            p.entry.name.to_lowercase(),
        )
    });
    previews
}

/// Settings asks the window it is over to close it, by its close button or
/// by Escape with nothing under way.
pub struct Dismiss;
impl EventEmitter<Dismiss> for SettingsWindow {}

/// Settings asks about its unsaved theme edits, whatever wanted it closed. It
/// has the keyboard for that, which a page beside it may hold.
struct Asks;
impl EventEmitter<Asks> for SettingsWindow {}

/// The open Settings and the main window it is over. Weak, so a closed
/// window takes its Settings with it.
struct Open {
    host: WindowHandle<Browser>,
    view: WeakEntity<SettingsWindow>,
}
impl Global for Open {}

fn open(cx: &App) -> Option<(WindowHandle<Browser>, Entity<SettingsWindow>)> {
    let open = cx.try_global::<Open>()?;
    Some((open.host, open.view.upgrade()?))
}

/// Whether `window` may close now: always, unless Settings is over it
/// holding unsaved theme edits, which it asks about on the first request.
pub fn may_close_window(window: gpui::AnyWindowHandle, cx: &mut App) -> bool {
    match open(cx) {
        Some((host, view)) if host.window_id() == window.window_id() => {
            view.update(cx, |view, cx| view.may_close(cx))
        }
        _ => true,
    }
}

/// Whether the app may quit now. With unsaved theme edits, the first
/// request brings Settings forward and asks; a second quits.
pub fn may_quit(cx: &mut App) -> bool {
    let Some((host, view)) = open(cx) else {
        return true;
    };
    let may = view.update(cx, |view, cx| view.may_close(cx));
    if !may {
        let _ = host.update(cx, |_, window, _| window.activate_window());
    }
    may
}

/// Bring an open Settings to the front with its window, and the keyboard to it.
fn bring_forward(host: WindowHandle<Browser>, view: &Entity<SettingsWindow>, cx: &mut App) {
    let _ = host.update(cx, |browser, window, cx| {
        window.activate_window();
        browser.focus_settings(view, window, cx);
    });
}

/// Give Settings the focus in its window. A field in it that has the focus keeps
/// it, so that typing goes on there.
fn focus_within(view: &Entity<SettingsWindow>, window: &mut Window, cx: &mut App) {
    let focus = view.read(cx).focus_handle();
    if !focus.contains_focused(window, cx) {
        window.focus(&focus, cx);
    }
}

/// Bring Settings forward on its Pro page, where sign-up is.
pub fn show_pro(cx: &mut App) {
    show_page(Page::Pro, cx);
}

/// Bring Settings forward on its Profiles page, where locked profiles are.
pub fn show_profiles(cx: &mut App) {
    show_page(Page::Profiles, cx);
}

fn show_page(page: Page, cx: &mut App) {
    // After the click that asked, so the workspace it came from can be read.
    cx.defer(move |cx| {
        show(cx);
        if let Some((_, view)) = open(cx) {
            view.update(cx, |view, cx| {
                // A page holding work, or unsaved theme edits being asked
                // about, keep their place.
                if view.holds_page(cx) {
                    return;
                }
                view.select_page(page, cx);
                cx.notify();
            });
        }
    });
}

/// Bring Settings forward over the active main window, opening it there if
/// it is not open. Opened from another window, it moves to that one.
pub fn show(cx: &mut App) {
    let origin = super::settings_profiles::Origin::capture(cx);
    let active = cx.active_window().and_then(|w| w.downcast::<Browser>());
    let Some(host) = active.or_else(|| super::browser_window(cx)) else {
        return;
    };
    let mut looks = false;
    if let Some((open_host, view)) = open(cx) {
        if open_host.window_id() == host.window_id() {
            view.update(cx, |settings, cx| {
                if settings
                    .origin
                    .retarget(active.is_some().then(|| origin.clone()))
                {
                    settings.profiles = None;
                    cx.notify();
                }
            });
            bring_forward(host, &view, cx);
            return;
        }
        // Something under way, or unsaved theme edits, keep it where it is.
        if !view.update(cx, |view, cx| view.may_dismiss(cx)) {
            bring_forward(open_host, &view, cx);
            return;
        }
        // A look at the computer waiting for Settings to close goes along, within
        // the default library: the window left would look at once.
        let default = host.read(cx).is_ok_and(|b| b.directory.is_none());
        let _ = open_host.update(cx, |browser, _, cx| {
            if default && browser.directory.is_none() {
                looks = browser.deferred_upgrade_onboarding.take().is_some();
            }
            browser.close_settings(cx)
        });
    }
    let _ = host.update(cx, |browser, window, cx| {
        if looks {
            browser.deferred_upgrade_onboarding = Some(browser.library_generation);
        }
        window.activate_window();
        browser.open_settings(origin, window, cx);
        if let Some((view, _)) = &browser.settings {
            view.update(cx, |view, cx| view.find_vscode(themes::vscode::chosen, cx));
        }
    });
}

impl Browser {
    pub(super) fn open_settings(
        &mut self,
        origin: super::settings_profiles::Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Settings lifts over the window, but menus, Jump and the profile
        // picker are drawn above it: one left open would cover it, answer
        // presses meant for it and take its keys.
        self.jump = None;
        self.close_menus();
        let view = cx.new(|cx| SettingsWindow::build(origin, window, cx));
        let dismiss = cx.subscribe_in(&view, window, |browser, _, _: &Dismiss, _, cx| {
            browser.leave_settings(cx);
        });
        // A setup that is done asks by itself, while the person may be in another
        // program: the window does not come forward, and only a page of ours that
        // has the keyboard gives it back.
        let asks = cx.subscribe_in(&view, window, |browser, view, _: &Asks, window, cx| {
            focus_within(view, window, cx);
            for (view, _) in browser.views.values() {
                view.read(cx).release_native();
            }
        });
        // Over a quick view, what had the keys before it stays saved.
        if !self.quick.keyed() {
            self.focus_before_overlay = window
                .focused(cx)
                .map(|focus| (focus.downgrade(), self.selected_pane_id()));
        }
        self.focus_settings(&view, window, cx);
        if let Some(host) = window.window_handle().downcast::<Browser>() {
            cx.set_global(Open {
                host,
                view: view.downgrade(),
            });
        }
        self.settings = Some((view, gpui::Subscription::join(dismiss, asks)));
        cx.notify();
    }

    /// Give the keyboard to Settings. It lies over pages that stay shown: one
    /// may hold the native keyboard, which a GPUI focus alone does not take back.
    fn focus_settings(
        &self,
        view: &Entity<SettingsWindow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        focus_within(view, window, cx);
        for (view, _) in self.views.values() {
            view.read(cx).focus_native();
        }
    }

    pub(super) fn selected_pane_id(&self) -> Option<String> {
        self.layout
            .as_ref()
            .and_then(|layout| layout.model().pane())
            .map(|leaf| leaf.id.clone())
    }

    /// Close Settings for a press on a document page beside it, unless it
    /// holds unsaved theme edits or something under way.
    pub(super) fn dismiss_settings_for_page(&mut self, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.settings
            && view.update(cx, |view, cx| view.may_dismiss_kept(cx))
        {
            self.close_settings(cx);
        }
    }

    /// Close Settings as a press outside it or Close asks: not while
    /// something is under way in it, and as `leave_settings` otherwise.
    pub(super) fn dismiss_settings(&mut self, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.settings
            && !view.read(cx).under_way(cx)
        {
            self.leave_settings(cx);
        }
    }

    /// Close Settings as its close button or one of its pages asks, unless
    /// it holds unsaved theme edits: then it shows them and asks, and the
    /// next request closes it. Whether Settings is closed now.
    pub(super) fn leave_settings(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((view, _)) = &self.settings else {
            return true;
        };
        let may = view.update(cx, |view, cx| view.may_close(cx));
        if may {
            self.close_settings(cx);
            // A page pressed beside it holds the native keyboard, which what had
            // the keys before Settings needs.
            for (view, _) in self.views.values() {
                view.read(cx).release_native();
            }
        }
        may
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings.take().is_some() {
            if cx.has_global::<Open>() {
                cx.remove_global::<Open>();
            }
            self.reset_focus = true;
            cx.notify();
        }
    }
}

/// Under this window width Settings sits closer to the window's edges, and
/// its pages are a rail of icons.
const COMPACT: f32 = 720.0;
/// The rail's width.
const RAIL: f32 = 44.0;
/// How far down the window Settings starts, as a share of its height.
const SETTINGS_TOP: f32 = 0.14;
/// The theme cards in a row on the Appearance page.
const THEME_COLUMNS: u16 = 5;

fn compact(window: &Window) -> bool {
    f32::from(window.viewport_size().width) < COMPACT
}

/// Settings lifted over its main window, near its top and as tall as its
/// page, with the window still in sight. A press beside it closes it.
pub(super) fn layer(
    view: Entity<SettingsWindow>,
    window: &Window,
    cx: &mut Context<Browser>,
) -> AnyElement {
    // Lifted as a quick view is: a step lighter than the panes in a dark theme.
    let (t, c) = (tokens(), design::with_lifted(colors));
    // A narrow window keeps more of itself for Settings.
    let inset = if compact(window) {
        t.space.s8
    } else {
        t.space.s24
    };
    // Clear of the title bar, where macOS draws the window buttons; a Linux
    // caption sits outside the content.
    let clear = if cfg!(target_os = "macos") {
        t.size.titlebar
    } else {
        inset
    };
    let caption = super::window_controls::caption_height(window, cx);
    let height = f32::from(window.viewport_size().height) - caption;
    let top = (height * SETTINGS_TOP).max(clear);
    let room = (height - top - inset).max(0.0);
    let editing = view.read(cx).fills();
    let drawn = view.read(cx).drawn.clone();
    let stops = view.read(cx).stops.clone();
    // A document page under the card has the card cut out of it where it
    // was last drawn: drawn elsewhere, draw again on the next frame (a
    // refresh while drawing is dropped) to cut it where it is now.
    let measure = gpui::canvas(
        move |bounds, window, _| {
            if drawn.replace(Some(bounds)) != Some(bounds) {
                window.on_next_frame(|window, _| window.refresh());
            }
        },
        |_, (), _, _| {},
    )
    // Over its border too, so the whole card is cut out.
    .absolute()
    .top(px(-t.size.hairline))
    .left(px(-t.size.hairline))
    .right(px(-t.size.hairline))
    .bottom(px(-t.size.hairline));
    div()
        .id("settings-layer")
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(top))
        .px(px(inset))
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|browser, event: &gpui::MouseDownEvent, _, cx| {
                // The first press may ask about an unsaved theme, which the
                // second of a double click does not answer.
                if event.click_count <= 1 {
                    browser.dismiss_settings(cx);
                }
            }),
        )
        .child(
            div()
                .w_full()
                .max_w(px(t.size.settings_width))
                .min_h(px(t.size.settings_min_height.min(room)))
                .max_h(px(t.size.settings_height.min(room)))
                // The theme editor scrolls itself and takes all the room.
                .when(editing, |el| el.h(px(t.size.settings_height.min(room))))
                .flex()
                .rounded(px(t.radius.popover))
                .overflow_hidden()
                .border(px(t.size.hairline))
                .border_color(if t.light { c.line_strong } else { c.line })
                .shadow(ui::popover_shadow())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(design::Lifted(stops.around(view).into_any_element()))
                .child(measure),
        )
        .into_any_element()
}

impl SettingsWindow {
    /// Where its card is drawn in the window, as last drawn.
    pub(super) fn drawn(&self) -> Option<gpui::Bounds<gpui::Pixels>> {
        self.drawn.get()
    }

    fn build(
        origin: super::settings_profiles::Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let id = window.window_handle().window_id();
        // Record before shortcut dispatch, so keys such as Command-W are
        // assigned instead of closing the window.
        let view = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() != id {
                return;
            }
            let recorded = view
                .update(cx, |view: &mut SettingsWindow, cx| {
                    view.record(&event.keystroke, cx)
                })
                .unwrap_or(false);
            if recorded {
                cx.stop_propagation();
            }
        });
        let stops = ui::Stops::default();
        SettingsWindow {
            drawn: Default::default(),
            origin,
            page: Page::last(),
            profiles: None,
            pro: None,
            error: None,
            scroll: stops.scroll.clone(),
            stops,
            narrow: false,
            pages_scroll: gpui::ScrollHandle::new(),
            tab_moved: false,
            had_keys: None,
            focus: cx.focus_handle(),
            recording: None,
            refusal: None,
            themes: theme_list(),
            import_open: false,
            import_menu: cx.focus_handle(),
            import_dismissed: None,
            vscode: None,
            theme_note: None,
            editing: None,
            _keys: keys,
        }
    }

    /// Look for the theme VS Code uses off the UI thread: it reads every
    /// installed extension's manifest. Import offers it once found.
    fn find_vscode(
        &self,
        find: impl FnOnce() -> Option<themes::vscode::Chosen> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let found = cx.background_executor().spawn(async move { find() });
        cx.spawn(async move |view, cx| {
            let found = found.await;
            let _ = view.update(cx, |view, cx| {
                view.vscode = found;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn focus_handle(&self) -> gpui::FocusHandle {
        self.focus.clone()
    }

    /// Whether the page shown takes all of Settings' height: the theme
    /// editor, which scrolls itself.
    fn fills(&self) -> bool {
        self.page == Page::Appearance && self.editing.is_some()
    }

    #[cfg(test)]
    pub(super) fn for_test(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(super::settings_profiles::Origin::capture(cx), window, cx)
    }

    #[cfg(test)]
    pub(super) fn focus_for_test(&self) -> gpui::FocusHandle {
        self.focus.clone()
    }

    /// The button that has the keys, by its ID. A field has none.
    #[cfg(test)]
    pub(super) fn button_with_keys(&self, window: &Window) -> Option<String> {
        self.stops.pressed_next(window)
    }

    #[cfg(test)]
    pub(super) fn open_profiles_with_client(
        &mut self,
        client: crate::profiles::Client,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<super::settings_profiles::Profiles> {
        let (origin, focus) = (self.origin.clone(), self.focus.clone());
        let profiles = cx.new(|cx| {
            super::settings_profiles::Profiles::new_with_client(origin, focus, client, cx)
                .in_scroll(self.scroll.clone())
        });
        self.profiles = Some(profiles.clone());
        self.select_page(Page::Profiles, cx);
        cx.notify();
        profiles
    }

    #[cfg(test)]
    pub(super) fn leave_and_return_profiles_for_test(
        &mut self,
        detail: gpui::Entity<super::profile_management::Management>,
        cx: &mut Context<Self>,
    ) -> bool {
        let focus = self.focus.clone();
        let profiles = cx.new(|cx| {
            super::settings_profiles::Profiles::with_detail_for_test(focus, detail.clone(), cx)
        });
        let id = profiles.entity_id();
        self.profiles = Some(profiles);
        self.page = Page::Profiles;
        self.select_page(Page::General, cx);
        let kept = self.profiles.as_ref().is_some_and(|p| p.entity_id() == id);
        self.select_page(Page::Profiles, cx);
        kept && self
            .profiles
            .as_ref()
            .is_some_and(|p| p.entity_id() == id && p.read(cx).has_detail_for_test(&detail))
    }
    /// Apply new settings everywhere, then save them.
    fn change(&mut self, update: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let mut next = Settings::current();
        update(&mut next);
        let resized = next.interface_size != Settings::current().interface_size;
        let controls = |size: &design::Size| {
            (
                size.window_controls_x,
                size.window_controls_y,
                size.controls_row_y,
            )
        };
        let before = controls(&tokens().size);
        next.apply();
        // A theme may move the native window buttons, as a new scale does.
        if resized || controls(&tokens().size) != before {
            super::zoom::relayout(cx);
        }
        super::configure_menu(cx);
        // Apply at once; save on a worker and report the outcome when it ends.
        let (done, saved) = futures::channel::oneshot::channel();
        settings::save_in_background(next, move |result| {
            let _ = done.send(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(result) = saved.await {
                let _ = this.update(cx, |view, cx| {
                    let unsaved = result.unwrap_or_else(|error| Some(error.to_string()));
                    view.error = unsaved.map(|what| format!("Not saved: {what}"));
                    cx.notify();
                });
            }
        })
        .detach();
        cx.refresh_windows();
    }

    /// The profile's page that shows, while its menu is open.
    fn profile_menu(
        &self,
        cx: &App,
    ) -> Option<gpui::Entity<super::profile_management::Management>> {
        let shown = self
            .profiles
            .as_ref()
            .filter(|_| self.page == Page::Profiles);
        shown?.read(cx).with_open_menu(cx)
    }

    /// Tab and Shift+Tab go through the list of pages and the page, or through an
    /// open menu alone. The theme's text takes Tab itself, and Shift+Tab leaves it.
    fn tab(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let writes = !event.keystroke.modifiers.shift
            && event.keystroke.key == "tab"
            && self
                .editing
                .as_ref()
                .is_some_and(|editing| editing.editor.read(cx).focus.is_focused(window));
        if writes {
            if !super::held::is_held(event) {
                self.tab_moved = false;
            } else if self.tab_moved {
                cx.stop_propagation();
            }
            return;
        }
        if event.keystroke.key == "tab" {
            self.tab_moved = true;
        }
        let profile = self.profile_menu(cx);
        let menu = profile.and_then(|pane| pane.read(cx).open_menu().cloned());
        let screen = match &menu {
            _ if self.import_open => &self.import_menu,
            Some(menu) => menu,
            None => &self.focus,
        };
        if self.stops.drops_press(event, window) || self.stops.key(event, screen, window, cx) {
            cx.stop_propagation();
        }
    }

    /// While a shortcut is recording, the next key press becomes its chord.
    /// Returns whether the key press was taken.
    fn record(&mut self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(command) = self.recording else {
            return false;
        };
        if key.key == "escape" && !key.modifiers.modified() {
            self.recording = None;
            self.refusal = None;
            cx.notify();
            return true;
        }
        let Some(chord) = shortcuts::Chord::from_keystroke(key) else {
            if key.modifiers.function {
                self.refusal = Some("Fn combinations are not supported".into());
                cx.notify();
            }
            return true;
        };
        let mut bindings = shortcuts::current();
        match bindings.assign(command, chord) {
            Ok(()) => {
                self.recording = None;
                self.refusal = None;
                self.change(|settings| settings.shortcuts = bindings, cx);
            }
            Err(reason) => {
                self.refusal = Some(reason);
                cx.notify();
            }
        }
        true
    }

    fn leave_profiles(&mut self, cx: &mut Context<Self>) {
        if let Some(profiles) = self.profiles.take() {
            profiles.update(cx, |p, cx| p.leave(cx));
        }
    }

    fn select_page(&mut self, page: Page, cx: &mut Context<Self>) {
        // Retain Profiles only while a sent change awaits an answer so its
        // result is still visible on return; ordinary unsent forms drop.
        if self.page == Page::Profiles
            && self.page != page
            && !self
                .profiles
                .as_ref()
                .is_some_and(|profiles| profiles.read(cx).saving(cx))
        {
            self.leave_profiles(cx);
        }
        // The page is kept while Settings is open, so a sign-up under way
        // keeps its place; coming back reads the plan again.
        if page == Page::Pro
            && self.page != page
            && let Some(pro) = &self.pro
        {
            pro.update(cx, |pro, cx| pro.refresh(cx));
        }
        self.import_open = false;
        // Recording takes every key, also the one that the page shown names.
        self.recording = None;
        self.refusal = None;
        self.page = page;
        LAST_PAGE.store(page as u8, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether closing now would give up something under way: a join, or a
    /// profile's form or setup. A Pro sign-in goes on after Settings closes.
    fn under_way(&self, cx: &App) -> bool {
        self.profiles
            .as_ref()
            .is_some_and(|profiles| profiles.read(cx).under_way(cx))
    }

    /// Whether the page shown must stay: Profiles with work under way, or
    /// unsaved theme edits being asked about.
    fn holds_page(&self, cx: &App) -> bool {
        self.under_way(cx)
            || self
                .editing
                .as_ref()
                .is_some_and(|editing| editing.discarding)
    }

    /// Whether Esc, a press outside, Close or a move to another window may
    /// close it: never while something is under way, else as `may_close`.
    fn may_dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        !self.under_way(cx) && self.may_close(cx)
    }

    /// As `may_dismiss`, but unsaved theme edits keep it open without
    /// asking: a page's own script can report presses, so one never drops
    /// them.
    fn may_dismiss_kept(&mut self, cx: &mut Context<Self>) -> bool {
        let unsaved = self
            .editing
            .as_ref()
            .is_some_and(|editing| editing.editor.read(cx).value() != editing.saved);
        !unsaved && self.may_dismiss(cx)
    }

    /// Whether the window may close now. Unsaved theme edits are only
    /// dropped on a second request: the first shows the editor and asks.
    fn may_close(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(editing) = &mut self.editing else {
            self.leave_profiles(cx);
            return true;
        };
        if editing.discarding || editing.editor.read(cx).value() == editing.saved {
            self.leave_profiles(cx);
            return true;
        }
        editing.discarding = true;
        cx.emit(Asks);
        self.select_page(Page::Appearance, cx);
        cx.notify();
        false
    }

    /// Open the person's theme `id` in the JSON editor.
    fn edit_theme(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = match themes::source(id) {
            Ok(Some(text)) => text,
            Ok(None) => return,
            Err(error) => {
                self.theme_note = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        let editor = cx.new(|cx| ThemeEditor::new(&text, cx));
        let events = cx.subscribe(&editor, |view, editor, event, cx| match event {
            EditorEvent::Changed => {
                if let Some(editing) = &mut view.editing {
                    let text = editor.read(cx).value().to_owned();
                    editing.problem = themes::resolve_text(&editing.id, &text).err();
                    editing.discarding = false;
                    cx.notify();
                }
            }
            EditorEvent::Save => view.save_theme(cx),
        });
        let focus = editor.read(cx).focus.clone();
        window.focus(&focus, cx);
        self.editing = Some(Editing {
            id: id.to_owned(),
            problem: themes::resolve_text(id, &text).err(),
            editor,
            saved: text,
            discarding: false,
            _events: events,
        });
        self.theme_note = None;
        cx.notify();
    }

    /// Save the open theme and use it, unless it is not a theme yet.
    fn save_theme(&mut self, cx: &mut Context<Self>) {
        let Some(editing) = &mut self.editing else {
            return;
        };
        let text = editing.editor.read(cx).value().to_owned();
        if let Err(error) = themes::resolve_text(&editing.id, &text) {
            editing.editor.update(cx, |editor, cx| {
                editor.show_mistake(error.line, error.column, cx)
            });
            editing.problem = Some(error);
            cx.notify();
            return;
        }
        if let Err(error) = themes::save(&editing.id, &text) {
            editing.problem = Some(themes::Error::new(format!("Not saved: {error}")));
            cx.notify();
            return;
        }
        editing.saved = text;
        editing.problem = None;
        editing.discarding = false;
        let id = editing.id.clone();
        self.themes = theme_list();
        self.change(|settings| settings.theme = id, cx);
    }

    /// Copy the theme in use as one of the person's own and open it.
    fn customize_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match themes::customize(&themes::current()) {
            Ok(id) => {
                self.themes = theme_list();
                let chosen = id.clone();
                self.change(|settings| settings.theme = chosen, cx);
                self.edit_theme(&id, window, cx);
            }
            Err(error) => {
                self.theme_note = Some(error.to_string());
                cx.notify();
            }
        }
    }

    /// Import the VS Code colour theme at `path` as one of the person's own
    /// themes and use it.
    fn import_theme(
        &mut self,
        path: &std::path::Path,
        light: Option<bool>,
        name: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let imported = themes::vscode::import_file(path, light, name).and_then(|(name, json)| {
            let id = themes::new_id(&name);
            themes::save(&id, &json)
                .map(|()| id)
                .map_err(|error| themes::Error::new(format!("Not saved: {error}")))
        });
        match imported {
            Ok(id) => {
                self.themes = theme_list();
                self.theme_note = None;
                self.change(|settings| settings.theme = id, cx);
            }
            Err(error) => {
                self.theme_note = Some(format!("Not imported. {error}"));
                cx.notify();
            }
        }
    }

    /// Ask for a VS Code colour theme file and import it.
    fn import_theme_file(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |view, cx| view.import_theme(&path, None, None, cx));
        })
        .detach();
    }

    fn group(label: &'static str) -> gpui::Div {
        let t = tokens();
        ui::text(
            div()
                .h(px(t.size.row))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .px(px(t.space.s4))
                .text_color(colors().muted),
            &t.text.status,
        )
        .child(div().flex_1().child(label))
    }

    fn row(first: bool) -> gpui::Div {
        let t = tokens();
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .px(px(t.space.s14))
            .when(!first, |el| {
                el.border_t(px(t.size.hairline)).border_color(colors().line)
            })
    }

    fn note(text: impl Into<SharedString>) -> gpui::Div {
        let t = tokens();
        ui::text(div().text_color(colors().muted), &t.text.status).child(text.into())
    }

    /// A setting: its name and a line on what it does, then its control, which
    /// goes below the name where a narrow window has no room beside it.
    fn setting(
        &self,
        first: bool,
        name: impl Into<SharedString>,
        line: Option<SharedString>,
    ) -> gpui::Div {
        let t = tokens();
        Self::row(first)
            .min_h(px(t.size.setting_row))
            .py(px(t.space.s6))
            .gap_x(px(t.space.s24))
            .when(self.narrow, |row| row.flex_wrap().gap_y(px(t.space.s6)))
            .child(
                div()
                    .flex_1()
                    // A long value is cut before the name is.
                    .min_w(px(t.size.settings_nav))
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s2))
                    .child(name.into())
                    .children(line.map(Self::note)),
            )
    }

    /// A path or a version, in the mono font and cut at its end.
    fn value(text: impl Into<SharedString>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        ui::text(
            div()
                .flex_shrink(1.0)
                .min_w_0()
                .max_w(px(t.size.settings_width * 0.42))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(t.font.mono.clone())
                .text_color(c.text_2),
            &t.text.status,
        )
        .child(text.into())
    }

    /// A smaller and a larger step around a value, each there when it may go.
    fn stepper(
        id: &'static str,
        value: String,
        less: Option<gpui::AnyElement>,
        more: Option<gpui::AnyElement>,
    ) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let blank = || {
            div()
                .size(px(t.size.chip + t.space.s4))
                .flex_shrink_0()
                .into_any_element()
        };
        div()
            .id(id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .rounded(px(t.radius.icon_button))
            .bg(ui::rule())
            .child(less.unwrap_or_else(blank))
            .child(
                ui::text(
                    div()
                        .min_w(px(t.size.button + t.space.s20))
                        .flex()
                        .justify_center()
                        .font_family(t.font.mono.clone())
                        .text_color(c.text),
                    &t.text.status,
                )
                .child(value),
            )
            .child(more.unwrap_or_else(blank))
    }

    /// One step of a [`Self::stepper`].
    fn step(id: &'static str, icon: &'static str) -> gpui::Stateful<gpui::Div> {
        let t = tokens();
        div()
            .id(id)
            .debug_selector(move || id.into())
            .size(px(t.size.chip + t.space.s4))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(px(t.radius.icon_button))
            .cursor_pointer()
            .hover(|el| el.bg(ui::wash(true)))
            .child(ui::icon(icon, t.size.icon, colors().text))
            .map(ui::stop_quiet)
    }

    /// A choice among a few, as a segmented control.
    fn choices<T: Copy + PartialEq + 'static>(
        id: &'static str,
        options: impl IntoIterator<Item = (T, &'static str)>,
        current: T,
        cx: &mut Context<Self>,
        choose: impl Fn(&mut Settings, T) + Copy + 'static,
    ) -> gpui::Div {
        let t = tokens();
        let mut frame = ui::segments().bg(ui::rule());
        for (option, label) in options {
            frame = frame.child(
                ui::segment(
                    SharedString::from(format!("{id}-{label}")),
                    label,
                    option == current,
                )
                .h(px(t.size.chip))
                .when(option == current, |el| el.bg(ui::wash(true)))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.change(|settings| choose(settings, option), cx)
                })),
            );
        }
        frame
    }

    fn general(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let library = crate::library::library_directory(None)
            .map_or_else(|error| error.to_string(), |path| home_relative(&path));
        let file =
            settings::path().map_or_else(|| "unavailable".to_owned(), |path| home_relative(&path));
        let current = Settings::current().logging;
        let logs = crate::diagnostics::directory()
            .map(|path| home_relative(&path))
            .unwrap_or_else(|| "unavailable".into());
        let link = |id: &'static str, label: &'static str, url: &'static str| {
            ui::text(
                div()
                    .id(id)
                    .flex_shrink_0()
                    .cursor_pointer()
                    .text_color(c.accent_text)
                    .hover(|el| el.underline()),
                &t.text.status,
            )
            .debug_selector(move || id.into())
            .child(label)
            .map(ui::stop_quiet)
            .on_click(move |_, _, cx| cx.open_url(url))
        };
        let library = ui::group_card()
            .child(
                self.setting(
                    true,
                    "Library",
                    Some(
                        "The folder that holds layouts.db. Each window can open a different one."
                            .into(),
                    ),
                )
                .child(
                    // The path and its button sit close, so a narrow page
                    // keeps some of the path.
                    div()
                        .flex_shrink(1.0)
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s10))
                        .child(Self::value(library))
                        .child(
                            ui::button("open-library", "Open another", ui::Button::Quiet)
                                .h(px(t.size.button - t.space.s4))
                                .px(px(t.space.s10))
                                .child(ui::key_hint(
                                    shortcuts::Chord::parse(shortcuts::platform_key("cmd-o"))
                                        .unwrap()
                                        .label(),
                                ))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(super::OpenLibrary), cx)
                                }),
                        ),
                ),
            )
            .child(
                self.setting(false, "Settings file", None)
                    .child(Self::value(file)),
            );
        let diagnostics = ui::group_card()
            .child(
                self.setting(true,
                    "Diagnostic logging",
                    Some(
                        match current {
                            crate::diagnostics::Level::Off => "Nothing is recorded; files already written stay.",
                            crate::diagnostics::Level::Warnings => "The quiet default.",
                            crate::diagnostics::Level::Debug => "Records lifecycle events.",
                            crate::diagnostics::Level::Trace => "Adds operation timings; the files grow fast.",
                        }
                        .into(),
                    ),
                )
                .child(Self::choices(
                    "logging",
                    crate::diagnostics::Level::ALL
                        .into_iter()
                        .map(|(level, _, label)| (level, label)),
                    current,
                    cx,
                    |settings, level| settings.logging = level,
                )),
            )
            .child(
                self.setting(false,
                    "Log files",
                    Some("At most 16 MiB, never uploaded. Detailed logs can show identifiers; read them before you share them.".into()),
                )
                .child(Self::value(logs)),
            );
        let about = ui::group_card()
            .child(
                self.setting(true, "Version", None)
                    .child(Self::value(concat!(
                        "Agent Interface ",
                        env!("CARGO_PKG_VERSION")
                    ))),
            )
            .child(
                self.setting(
                    false,
                    "Terms",
                    Some(match Settings::current().terms {
                        Some((version, at)) => format!(
                            "Accepted version {version} on {}.",
                            super::pro::copy::day(&at)
                        )
                        .into(),
                        None => "Not accepted yet.".into(),
                    }),
                )
                .child(link(
                    "terms-of-service",
                    "Terms of Service",
                    super::terms::TERMS_URL,
                ))
                .child(link(
                    "privacy-policy",
                    "Privacy Policy",
                    super::terms::PRIVACY_URL,
                )),
            );

        div()
            .flex()
            .flex_col()
            .child(Self::group("Library"))
            .child(library)
            .child(div().h(px(t.space.s8)))
            .child(Self::group("Diagnostics"))
            .child(diagnostics)
            .when_some(crate::diagnostics::problem(), |el, error| {
                el.child(Self::note(error).text_color(c.attention_text))
            })
            .child(div().h(px(t.space.s8)))
            .child(Self::group("About"))
            .child(about)
    }

    /// The open theme file in the JSON editor, with Save, Revert and Back.
    fn theme_editor(&self, editing: &Editing, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let unsaved = editing.editor.read(cx).value() != editing.saved;
        let name = self
            .themes
            .iter()
            .find(|p| p.entry.id == editing.id)
            .map_or_else(|| editing.id.clone(), |p| p.entry.name.clone());
        let file = themes::file(&editing.id)
            .map(|path| {
                super::pane_cards::home_relative(
                    &path.display().to_string(),
                    std::env::var("HOME").ok().as_deref(),
                )
            })
            .unwrap_or_default();
        let save_key = if cfg!(target_os = "macos") {
            "⌘S"
        } else {
            "Ctrl+S"
        };
        let status = match &editing.problem {
            // The warning comes first: another request drops the edits.
            _ if editing.discarding => ui::text(
                div().text_color(c.attention_text),
                &t.text.status,
            )
            .child(format!(
                "This theme has unsaved changes. {save_key} saves them; Discard changes, or closing or quitting again, drops them.{}",
                editing
                    .problem
                    .as_ref()
                    .map_or(String::new(), |problem| format!(" {problem}"))
            )),
            Some(problem) => ui::text(div().text_color(c.attention_text), &t.text.status)
                .child(problem.to_string()),
            None => Self::note(if unsaved {
                format!("Unsaved changes. {save_key} saves and applies the theme.")
            } else {
                "Saved and in use. Values you leave out come from the theme it extends; the theme guide in the documentation describes the tokens.".into()
            }),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(t.space.s12))
            .pb(px(t.space.s16))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(
                        ui::button(
                            "theme-back",
                            if editing.discarding {
                                "Discard changes"
                            } else {
                                "Back"
                            },
                            if editing.discarding {
                                ui::Button::Danger
                            } else {
                                ui::Button::Quiet
                            },
                        )
                        .debug_selector(|| "theme-back".into())
                        .on_click(ui::fresh_click(cx.listener(|view, _, _, cx| {
                            // Unsaved changes are only dropped on a second press,
                            // which a double click is not.
                            let unsaved = view.editing.as_ref().is_some_and(|editing| {
                                editing.editor.read(cx).value() != editing.saved
                            });
                            match &mut view.editing {
                                Some(editing) if unsaved && !editing.discarding => {
                                    editing.discarding = true
                                }
                                _ => view.editing = None,
                            }
                            cx.notify();
                        }))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                ui::text(div().text_color(c.text), &t.text.group_title).child(name),
                            )
                            .child(
                                ui::text(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_color(c.muted)
                                        .font_family(t.font.mono.clone()),
                                    &t.text.meta,
                                )
                                .child(file),
                            ),
                    )
                    .child(
                        ui::button_if(unsaved, "theme-revert", "Revert", ui::Button::Quiet)
                            .debug_selector(|| "theme-revert".into())
                            .when(unsaved, |el| {
                                el.on_click(cx.listener(|view, _, _, cx| {
                                    if let Some(editing) = &view.editing {
                                        let saved = editing.saved.clone();
                                        editing
                                            .editor
                                            .update(cx, |editor, cx| editor.set_value(&saved, cx));
                                    }
                                }))
                            }),
                    )
                    .child(
                        ui::button("theme-save", "Save", ui::Button::Primary)
                            .on_click(cx.listener(|view, _, _, cx| view.save_theme(cx))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p(px(t.space.s8))
                    .rounded(px(t.radius.row))
                    .bg(c.field)
                    .border(px(t.size.hairline))
                    .border_color(if editing.problem.is_some() {
                        c.attention
                    } else {
                        c.line_strong
                    })
                    .child(editing.editor.clone()),
            )
            .child(status)
    }

    /// Close Import's menu. The keys go back to Import if they were in it.
    fn close_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.import_open = false;
        if self.import_menu.contains_focused(window, cx) {
            self.stops.focus("theme-import", window, cx);
        }
        cx.notify();
    }

    fn import_button(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let mut button = ui::button("theme-import", "Import", ui::Button::Quiet)
            .h(px(t.size.icon_button))
            .child(ui::icon("chevron-down", t.space.s12, c.muted))
            .on_click(cx.listener(|view, _, _, cx| {
                view.import_open =
                    !view.import_open && !ui::just_dismissed(&mut view.import_dismissed, ());
                cx.notify();
            }));
        if self.import_open {
            let mut menu = ui::menu()
                .absolute()
                .top(px(t.size.icon_button + t.space.s4))
                .right_0()
                .id("theme-import-menu")
                .track_focus(&self.import_menu)
                .occlude()
                .on_mouse_down_out(cx.listener(|view, _, window, cx| {
                    view.close_import(window, cx);
                    view.import_dismissed = Some(((), std::time::Instant::now()));
                    cx.stop_propagation();
                }));
            if let Some(chosen) = self.vscode.clone() {
                let name = format!("Import \"{}\", the theme VS Code uses", chosen.name);
                menu = menu.child(
                    ui::menu_item("theme-import-current", None, "From VS Code", None)
                        .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(name.clone())).into())
                        .on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.close_import(window, cx);
                            view.import_theme(&chosen.path, chosen.light, Some(&chosen.name), cx);
                        })),
                );
            }
            menu = menu.child(
                ui::menu_item("theme-import-file", None, "VS Code theme file…", None).on_click(
                    cx.listener(|view, _, window, cx| {
                        cx.stop_propagation();
                        view.close_import(window, cx);
                        view.import_theme_file(cx);
                        cx.notify();
                    }),
                ),
            );
            // Paint above Settings itself, deferred at priority 3 by the window.
            button = button
                .relative()
                .child(gpui::deferred(menu).with_priority(4));
        }
        button
    }

    fn appearance(&self, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let current = Settings::current();
        // A broken theme has no preview but its JSON can still be repaired.
        let own = themes::file(&current.theme).is_some();
        let card = |preview: &Preview| {
            let entry = &preview.entry;
            let colours = &preview.colors;
            let theme = entry.id.clone();
            let chosen = current.theme == theme;
            let bar = |width: f32, alpha: f32| {
                div()
                    .h(px(t.space.s2))
                    .w(gpui::relative(width))
                    .rounded(px(t.space.s2))
                    .bg(gpui::Rgba {
                        a: alpha,
                        ..colours.text
                    })
            };
            div()
                .id(SharedString::from(format!("theme-card-{theme}")))
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s6))
                .cursor_pointer()
                .child(
                    div()
                        .h(px(t.size.theme_card))
                        .flex()
                        .gap(px(t.space.s6))
                        .p(px(t.space.s6))
                        .rounded(px(t.radius.row))
                        .bg(colours.chrome)
                        .border(px(if chosen {
                            t.size.focus_ring
                        } else {
                            t.size.hairline
                        }))
                        .border_color(if chosen { c.accent } else { ui::rule_strong() })
                        .child(
                            div()
                                .w(px(t.space.s16))
                                .pt(px(t.space.s4))
                                .flex()
                                .flex_col()
                                .gap(px(t.space.s2))
                                .child(bar(1.0, 0.55))
                                .child(bar(0.7, 0.3))
                                .child(bar(0.85, 0.3)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .rounded(px(t.space.s4))
                                .bg(colours.surface)
                                .p(px(t.space.s6))
                                .flex()
                                .flex_col()
                                .gap(px(t.space.s4))
                                .child(bar(0.5, 1.0).h(px(3.0)))
                                .child(bar(0.82, 0.35).h(px(3.0)))
                                .child(bar(0.3, 1.0).h(px(3.0)).bg(colours.accent)),
                        ),
                )
                .child(
                    ui::text(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s4))
                            .text_color(if chosen { c.text } else { c.text_2 })
                            .when(chosen, |el| {
                                el.font_weight(t.text.row_selected.weight())
                                    .child(ui::tick(t.space.s12))
                            }),
                        &t.text.status,
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(entry.name.clone()),
                    ),
                )
                // A long name is cut short under its card; the whole one
                // shows on hover.
                .tooltip({
                    let name = entry.name.clone();
                    move |_, cx| cx.new(|_| ui::Tip::new(name.clone())).into()
                })
                .map(ui::stop_quiet)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.theme_note = None;
                    view.change(|settings| settings.theme = theme.clone(), cx)
                }))
        };
        let size = current.font_size as u32;
        let (min, max) = (*settings::FONT_SIZES.start(), *settings::FONT_SIZES.end());
        let sizes = super::zoom::SIZES;
        let at = sizes
            .iter()
            .position(|&percent| percent == current.interface_size);
        let resize = |id: &'static str, icon: &'static str, next: Option<u32>| {
            next.map(|next| {
                Self::step(id, icon)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.change(|settings| settings.interface_size = next, cx)
                    }))
                    .into_any_element()
            })
        };
        let text_size = |id: &'static str, icon: &'static str, next: u32, allowed: bool| {
            allowed.then(|| {
                Self::step(id, icon)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.change(|settings| settings.font_size = next as f32, cx)
                    }))
                    .into_any_element()
            })
        };
        let width = f32::from(window.viewport_size().width);
        let (nav, inset) = if compact(window) {
            (RAIL, t.space.s8)
        } else {
            (t.size.settings_nav, t.space.s24)
        };
        let page = (width - 2.0 * inset).min(t.size.settings_width) - nav - 2.0 * inset;
        // Reserve room for a full bundled name and both levels of padding.
        let columns = ((page / 132.0) as u16).clamp(1, THEME_COLUMNS);
        let mut themes = ui::group_card().p(px(t.space.s14)).gap(px(t.space.s16));
        for (light, name) in [(false, "DARK"), (true, "LIGHT")] {
            themes = themes.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s8))
                    .child(ui::text(div().text_color(c.muted), &t.text.label).child(name))
                    .child(
                        div()
                            .grid()
                            .grid_cols(columns)
                            .gap_x(px(t.space.s10))
                            .gap_y(px(t.space.s12))
                            .children(self.themes.iter().filter(|p| p.light == light).map(card)),
                    ),
            );
        }
        let controls = ui::group_card()
            .child(
                self.setting(
                    true,
                    "Interface size",
                    Some("Scales the whole window, terminals included.".into()),
                )
                .child(Self::stepper(
                    "interface-size",
                    format!("{}%", current.interface_size),
                    resize(
                        "interface-smaller",
                        "minus",
                        at.and_then(|at| at.checked_sub(1)).map(|at| sizes[at]),
                    ),
                    resize(
                        "interface-larger",
                        "plus",
                        at.and_then(|at| sizes.get(at + 1).copied()),
                    ),
                )),
            )
            .child(
                self.setting(
                    false,
                    "Terminal text size",
                    Some(
                        format!("Terminals resize their sessions to fit. {min} to {max} pt.")
                            .into(),
                    ),
                )
                .child(Self::stepper(
                    "terminal-size",
                    format!("{size} pt"),
                    text_size("smaller", "minus", size.saturating_sub(1), size > min),
                    text_size("larger", "plus", size + 1, size < max),
                )),
            )
            .child(
                self.setting(false, "Pane headers", None)
                    .child(Self::choices(
                        "pane-headers",
                        PaneHeaders::ALL
                            .into_iter()
                            .map(|(mode, _, label)| (mode, label)),
                        current.pane_headers,
                        cx,
                        |settings, mode| settings.pane_headers = mode,
                    )),
            );
        let actions = Self::group("Theme")
            .child(
                ui::button("theme-customize", "Customize…", ui::Button::Quiet)
                    .h(px(t.size.icon_button))
                    .on_click(cx.listener(|view, _, window, cx| view.customize_theme(window, cx))),
            )
            .when(own, |el| {
                el.child(
                    ui::button("theme-edit", "Edit JSON", ui::Button::Quiet)
                        .h(px(t.size.icon_button))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.edit_theme(&themes::current(), window, cx)
                        })),
                )
            })
            .child(self.import_button(cx));
        div().flex().flex_col().child(actions).child(themes)
            .child(Self::note(if own {
                "Your theme is a JSON file you can edit here. Unset values come from the theme it extends."
            } else {
                "Customize copies the chosen theme into a JSON file you can edit."
            }).pt(px(t.space.s6)).px(px(t.space.s4)))
            .when_some(
                self.theme_note.clone().or_else(themes::problem),
                |el, note| el.child(Self::note(note).pt(px(t.space.s8)).text_color(c.attention_text)),
            )
            .child(div().h(px(t.space.s8)))
            .child(Self::group("Window"))
            .child(controls)
    }

    /// What the status row shows: the quick views, dragged into their order
    /// and each switched on or off, then its other items.
    fn status_row(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let chosen = settings::status_row();
        let item = |first: bool,
                    id: SharedString,
                    name: &'static str,
                    about: &'static str,
                    on: bool,
                    grip: bool| {
            Self::row(first)
                .id(id)
                .h(px(t.size.group_row))
                .gap(px(t.space.s8))
                .child(div().w(px(t.size.icon)).flex_shrink_0().when(grip, |el| {
                    el.child(ui::icon("grip-vertical", t.size.icon, c.faint))
                }))
                .child(
                    div()
                        .w(px(t.size.setting_name))
                        .flex_shrink_0()
                        .text_color(if on { c.text } else { c.muted })
                        .font_weight(t.text.row_selected.weight())
                        .child(name),
                )
                .child(
                    Self::note(about)
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis(),
                )
        };
        let mut page = div().flex().flex_col().child(Self::note(
            "A view you switch off leaves the row; a link or decision that needs it still opens it.",
        ));
        for group in Group::ALL {
            let mut views = ui::group_card();
            for (index, (kind, on)) in chosen.in_group(group).enumerate() {
                views = views.child(
                    item(
                        index == 0,
                        SharedString::from(format!("status-row-{}", kind.id())),
                        kind.label(),
                        kind.about(),
                        on,
                        true,
                    )
                    .cursor_grab()
                    .on_drag(StatusRowDrag(kind), |drag, _, _, cx| {
                        cx.new(|_| drag.clone())
                    })
                    .drag_over::<StatusRowDrag>(move |style, drag, _, _| {
                        if drag.0.group() == kind.group() {
                            style.bg(colors().hover)
                        } else {
                            style
                        }
                    })
                    .on_drop(cx.listener(move |view, drag: &StatusRowDrag, _, cx| {
                        if drag.0 != kind {
                            view.change(|settings| settings.status_row.move_view(drag.0, kind), cx)
                        }
                    }))
                    .child(
                        ui::switch(
                            SharedString::from(format!("status-row-{}-on", kind.id())),
                            on,
                        )
                        // A press on the switch flips it and never drags the row.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.change(|settings| settings.status_row.set_view(kind, !on), cx)
                        })),
                    ),
                );
            }
            page = page.child(Self::group(group.label())).child(views);
        }
        let presence = item(
            true,
            "status-row-presence".into(),
            "Presence",
            "Active, Reachable or Quiet",
            chosen.presence,
            false,
        )
        .child(
            ui::switch("status-row-presence-on", chosen.presence).on_click(cx.listener(
                move |view, _, _, cx| {
                    view.change(
                        |settings| settings.status_row.presence = !chosen.presence,
                        cx,
                    )
                },
            )),
        );
        page = page
            .child(Self::group("Also in the row"))
            .child(ui::group_card().child(presence));
        // The panel's sections are kept with each window's library; show the
        // first's, and set every window's.
        let model = |cx: &mut Context<Self>| {
            cx.windows()
                .into_iter()
                .filter_map(|window| window.downcast::<Browser>())
                .find_map(|window| {
                    window.read(cx).ok().and_then(|browser| {
                        browser.layout.as_ref().map(|layout| {
                            let model = layout.model();
                            (model.show_agents, model.show_connections)
                        })
                    })
                })
                .unwrap_or((true, true))
        };
        let (agents, connections) = model(cx);
        let sections: [(&str, &str, &str, bool, SetSection); 2] = [
            (
                "agents",
                "Agents",
                "The profile's agents and what each is doing",
                agents,
                |browser, on, cx| browser.set_show_agents(on, cx),
            ),
            (
                "connections",
                "Connections",
                "The machines connected to the profile; hide them while sharing a screen",
                connections,
                |browser, on, cx| browser.set_show_connections(on, cx),
            ),
        ];
        let mut panel = ui::group_card();
        for (index, (id, name, about, on, set)) in sections.into_iter().enumerate() {
            panel = panel.child(
                item(
                    index == 0,
                    SharedString::from(format!("panel-{id}")),
                    name,
                    about,
                    on,
                    false,
                )
                .child(
                    ui::switch(SharedString::from(format!("panel-{id}-on")), on).on_click(
                        cx.listener(move |_, _, _, cx| {
                            // Deferred: the window Settings is over is busy
                            // with this click until it returns.
                            cx.defer(move |cx| {
                                for window in cx
                                    .windows()
                                    .into_iter()
                                    .filter_map(|w| w.downcast::<Browser>())
                                {
                                    let _ =
                                        window.update(cx, |browser, _, cx| set(browser, !on, cx));
                                }
                            });
                            cx.notify();
                        }),
                    ),
                ),
            );
        }
        page.child(Self::group("In the panel")).child(panel)
    }

    fn shortcuts(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let bindings = shortcuts::current();
        let defaults = shortcuts::Bindings::default();
        let mut page = div()
            .flex()
            .flex_col()
            .child(Self::note("Click a shortcut, then press the new keys."));
        let keycap = |label: String, recording: bool, fixed: bool| {
            ui::text(
                div()
                    .flex_shrink_0()
                    .min_w(px(t.size.icon_button))
                    .h(px(t.size.icon_button - t.space.s4))
                    .px(px(t.space.s6))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(t.radius.key + 1.0))
                    .font_family(t.font.mono.clone())
                    .when(recording, |el| {
                        el.bg(c.accent_soft).text_color(c.accent_text)
                    })
                    .when(!recording && !fixed, |el| {
                        el.bg(ui::wash(true)).text_color(c.text)
                    })
                    .when(fixed, |el| el.text_color(c.muted)),
                &t.text.key,
            )
            .child(label)
        };
        let row = |first| Self::row(first).h(px(t.size.slot)).gap(px(t.space.s10));
        for section in [
            "Workspaces",
            "Tabs",
            "Panes",
            "Navigation",
            "Terminal",
            "Application",
        ] {
            page = page.child(Self::group(section));
            let mut card = ui::group_card();
            let mut first = true;
            for (command, id, label, _, _) in shortcuts::COMMANDS
                .iter()
                .filter(|(_, _, _, group, _)| *group == section)
            {
                let command = *command;
                let recording = self.recording == Some(command);
                let changed = bindings.chord(command) != defaults.chord(command);
                let line = row(first)
                    .child(div().flex_1().min_w_0().child(*label))
                    .when(changed && !recording, |el| {
                        el.child(
                            ui::text(
                                div()
                                    .id(SharedString::from(format!("reset-{id}")))
                                    .cursor_pointer()
                                    .text_color(c.accent_text),
                                &t.text.status,
                            )
                            .child("Reset")
                            .map(ui::stop_quiet)
                            .on_click(cx.listener(
                                move |view, _, _, cx| {
                                    let mut bindings = shortcuts::current();
                                    let chord = shortcuts::Bindings::default()
                                        .chord(command)
                                        .unwrap()
                                        .clone();
                                    match bindings.assign(command, chord) {
                                        Ok(()) => {
                                            view.recording = None;
                                            view.refusal = None;
                                            view.change(
                                                |settings| settings.shortcuts = bindings,
                                                cx,
                                            );
                                        }
                                        Err(reason) => {
                                            view.recording = Some(command);
                                            view.refusal = Some(reason);
                                            cx.notify();
                                        }
                                    }
                                },
                            )),
                        )
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("shortcut-{id}")))
                            .flex_shrink_0()
                            .rounded(px(t.radius.key + 1.0))
                            .cursor_pointer()
                            .hover(|el| el.bg(ui::wash(false)))
                            .tooltip(move |_, cx| {
                                cx.new(|_| {
                                    ui::Tip::new(if recording { "Cancel" } else { "Change" })
                                })
                                .into()
                            })
                            .child(keycap(
                                if recording {
                                    "Press keys…".into()
                                } else {
                                    bindings.chord(command).map_or_else(
                                        || "Not assigned".into(),
                                        shortcuts::Chord::label,
                                    )
                                },
                                recording,
                                false,
                            ))
                            .map(ui::stop_quiet)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.recording =
                                    (view.recording != Some(command)).then_some(command);
                                view.refusal = None;
                                cx.notify();
                            })),
                    );
                first = false;
                card = card.child(div().flex_shrink_0().child(line).when(recording, |el| {
                    el.when_some(self.refusal.clone(), |el, refusal| {
                        el.child(
                            Self::note(refusal)
                                .text_color(c.attention_text)
                                .pb(px(t.space.s8)),
                        )
                    })
                }));
            }
            for (action, key, _) in FIXED.iter().filter(|(_, _, group)| *group == section) {
                card = card.child(
                    row(first)
                        .id(SharedString::from(format!("fixed-{action}")))
                        .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Fixed")).into())
                        .child(div().flex_1().min_w_0().child(*action))
                        .child(keycap((*key).into(), false, true)),
                );
                first = false;
            }
            page = page.child(card);
        }
        page.child(
            div().pt(px(t.space.s16)).child(
                ui::button(
                    "restore-shortcuts",
                    "Restore default shortcuts",
                    ui::Button::Quiet,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.recording = None;
                    view.refusal = None;
                    view.change(
                        |settings| settings.shortcuts = shortcuts::Bindings::default(),
                        cx,
                    );
                })),
            ),
        )
    }

    fn agents(&self, cx: &mut Context<Self>) -> gpui::Div {
        let t = tokens();
        // The preference lives with each window's library; show the first's.
        let shown = cx
            .windows()
            .into_iter()
            .filter_map(|window| window.downcast::<Browser>())
            .find_map(|window| {
                window.read(cx).ok().and_then(|browser| {
                    browser
                        .layout
                        .as_ref()
                        .map(|layout| layout.model().show_agents)
                })
            })
            .unwrap_or(true);
        let mark = |first, state: ui::AgentState, means: &'static str| {
            Self::row(first)
                .min_h(px(t.size.group_row))
                .gap(px(t.space.s10))
                .child(ui::agent_symbol(state))
                .child(
                    div()
                        .w(px(t.size.setting_name - t.space.s4))
                        .flex_shrink_0()
                        .font_weight(t.text.row_selected.weight())
                        .child({
                            // Said as a name here, not in a sentence.
                            let word = state.word();
                            format!("{}{}", word[..1].to_uppercase(), &word[1..])
                        }),
                )
                .child(Self::note(means))
        };
        let navigation =
            ui::group_card().child(self.setting(true, "Show agents in the panel", None).child(
                ui::switch("show-agents", shown).on_click(cx.listener(move |_, _, _, cx| {
                    // One requested value for every window, so their
                    // libraries agree with the switch. Deferred: the
                    // window Settings is over is busy with this click
                    // until it returns.
                    cx.defer(move |cx| {
                        for window in cx
                            .windows()
                            .into_iter()
                            .filter_map(|w| w.downcast::<Browser>())
                        {
                            let _ = window
                                .update(cx, |browser, _, cx| browser.set_show_agents(!shown, cx));
                        }
                    });
                    cx.notify();
                })),
            ));
        let marks = ui::group_card()
            .child(mark(
                true,
                ui::AgentState::NeedsYou,
                "It asked for a decision and is waiting.",
            ))
            .child(mark(
                false,
                ui::AgentState::Working,
                "It is running a turn.",
            ))
            .child(mark(
                false,
                ui::AgentState::Idle,
                "It is ready for a message.",
            ))
            .child(mark(
                false,
                ui::AgentState::Unknown,
                "Agent Interface Core has not seen its state lately.",
            ));
        div()
            .flex()
            .flex_col()
            .child(Self::group("Navigation"))
            .child(navigation)
            .child(Self::group("What the marks mean"))
            .child(marks)
    }
}

/// Shows or hides one of the panel's sections in a window.
type SetSection = fn(&mut Browser, bool, &mut Context<Browser>);

/// A quick view dragged to a new place in the status row's list.
#[derive(Clone)]
struct StatusRowDrag(Quick);

impl Render for StatusRowDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        super::sidebar::drag_preview("dragged-status-item", self.0.label().to_owned())
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let rail = compact(window);
        self.narrow = rail;
        // What takes the keys by itself comes into view too, as a field that opens.
        // So does what has them where the page is laid out anew: a larger interface,
        // chosen by keys, makes the rows above its button longer.
        let focus = window.focused(cx).map(|focus| focus.downgrade());
        let keys = Some((focus, window.viewport_size()));
        if keys != self.had_keys {
            self.had_keys = keys;
            if window.last_input_was_keyboard() {
                self.stops.focus_moved(window, cx);
            }
        }
        // A short window scrolls the pages under the title rather than
        // hide the last.
        let mut pages = div()
            .id("settings-pages")
            .flex_1()
            .min_h_0()
            .scrolls_y()
            .track_scroll(&self.pages_scroll)
            .flex()
            .flex_col()
            .gap(px(t.space.s2))
            .pb(px(t.space.s12));
        for page in Page::ALL {
            let chosen = self.page == page;
            let name = page.name();
            let row = |cx: &mut Context<Self>| {
                ui::nav_row(SharedString::from(name), chosen)
                    .debug_selector(move || format!("settings-page-{name}"))
                    .text_color(if chosen { c.text } else { c.text_2 })
                    .when(chosen, |el| el.font_weight(t.text.row_selected.weight()))
                    .child(ui::icon(
                        page.icon(),
                        t.size.icon,
                        if chosen { c.accent } else { c.muted },
                    ))
                    .when(rail, |row| {
                        row.justify_center()
                            .px_0()
                            .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(name)).into())
                    })
                    .when(!rail, |row| row.child(name))
                    .map(ui::stop_quiet)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.select_page(page, cx);
                        cx.notify();
                    }))
            };
            pages = pages.child(self.stops.scrolled_by(&self.pages_scroll).draw(cx, row));
        }
        let editing = self.fills();
        if editing {
            // It scrolls itself, and leaves the page at its top.
            self.scroll.set_offset(gpui::Point::default());
        }
        let content = match self.page {
            Page::General => self.general(cx),
            Page::Appearance => match &self.editing {
                Some(editing) => self.theme_editor(editing, cx),
                None => self.appearance(window, cx),
            },
            Page::StatusRow => self.status_row(cx),
            Page::Shortcuts => self.shortcuts(cx),
            Page::Agents => self.agents(cx),
            Page::Profiles => {
                let profiles = self
                    .profiles
                    .get_or_insert_with(|| {
                        cx.new(|cx| {
                            super::settings_profiles::Profiles::new(
                                self.origin.clone(),
                                self.focus.clone(),
                                cx,
                            )
                            .in_scroll(self.scroll.clone())
                        })
                    })
                    .clone();
                div().flex().flex_col().child(profiles)
            }
            Page::Pro => {
                let pro = self
                    .pro
                    .get_or_insert_with(|| cx.new(|cx| super::settings_pro::Pro::new(window, cx)))
                    .clone();
                div().flex().flex_col().child(pro)
            }
        };
        // Nothing scrolls the header.
        let close = self.stops.scrolled_by(&Default::default()).draw(cx, |cx| {
            ui::icon_button("settings-close", "x")
                .debug_selector(|| "settings-close".into())
                .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Close")).into())
                .on_click(ui::fresh_click(cx.listener(|_, _, _, cx| cx.emit(Dismiss))))
        });
        let header = div()
            .border_b(px(t.size.hairline))
            .border_color(ui::rule())
            .h(px(t.size.quick_header))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .pl(px(t.space.s20))
            .pr(px(t.space.s8))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.page.name()),
            )
            .child(close);
        let body = div()
            .id("settings-page")
            .debug_selector(|| "settings-page-body".into())
            .min_h_0()
            .pt(px(t.space.s4))
            .pl(px(t.space.s20))
            .pr(px(t.space.s20))
            .pb(px(t.space.s20))
            // The editor scrolls itself and fills the page; any other page
            // is as tall as it needs, and scrolls past Settings' height.
            .when(editing, |el| el.flex_1().flex().flex_col())
            .when(!editing, |el| el.flex_initial())
            .scrolls_when(!editing)
            .map(|body| match editing {
                true => body,
                false => body.track_scroll(&self.scroll),
            })
            .child(content.debug_selector(|| "settings-page-content".into()));
        // Below the page and not on it: a long one would scroll it away.
        let error = self.error.clone().map(|error| {
            ui::text(
                div()
                    .flex_shrink_0()
                    .px(px(t.space.s20))
                    .pt(px(t.space.s12))
                    .pb(px(t.space.s20))
                    .text_color(c.attention_text),
                &t.text.status,
            )
            .debug_selector(|| "settings-error".into())
            .child(error)
        });
        ui::text(
            div()
                .size_full()
                .flex()
                .track_focus(&self.focus)
                .capture_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                    view.tab(event, window, cx)
                }))
                // Pages that go back on Esc take it first; it never closes
                // Settings over something under way.
                .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                        if super::held::is_held(event) {
                            // It has closed one thing, and closes no other.
                        } else if cx.has_active_drag() {
                            // Escape first lets go of a dragged row where it began.
                            cx.stop_active_drag(window);
                        } else if view.import_open {
                            view.close_import(window, cx);
                        } else if let Some(pane) = view.profile_menu(cx) {
                            pane.update(cx, |pane, cx| pane.close_menu(window, cx));
                        } else if !view.under_way(cx) {
                            cx.emit(Dismiss);
                        }
                        cx.stop_propagation();
                    } else if event.keystroke.key == "s"
                        && shortcuts::command_modifier(event.keystroke.modifiers)
                        && view.page == Page::Appearance
                        && let Some(editing) = &view.editing
                        && !editing.editor.read(cx).composing(window)
                    {
                        // Named beside the theme text, wherever the focus is. The
                        // text takes it first, or lets it pass while composing.
                        view.save_theme(cx);
                        cx.stop_propagation();
                    }
                }))
                .bg(c.surface)
                .text_color(c.text)
                .font_family(t.font.ui.clone()),
            &t.text.row,
        )
        .child(
            div()
                .w(px(if rail { RAIL } else { t.size.settings_nav }))
                .bg(c.panel)
                .border_r(px(t.size.hairline))
                .border_color(c.line)
                .flex_shrink_0()
                .flex()
                .flex_col()
                .px(px(if rail { t.space.s4 } else { t.space.s8 }))
                .child(
                    div()
                        .h(px(t.size.quick_header))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .px(px(t.space.s10))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .when(!rail, |el| el.child("Settings")),
                )
                .child(pages),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .child(header)
                .child(body)
                .children(error),
        )
    }
}

#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod tests {
    use super::*;
    use gpui::point;

    mod by_tab;
    #[cfg(debug_assertions)]
    mod save_chord;
    mod title_bar;

    /// Settings as a layer over its main window closes a menu or Jump left
    /// open under it; Esc, a press outside it and Close close it and give the keyboard back to what had it; Close while
    /// a shortcut is recorded is recorded instead.
    #[gpui::test]
    fn settings_over_its_window_closes_on_esc_a_press_outside_or_close_and_gives_focus_back(
        cx: &mut gpui::TestAppContext,
    ) {
        let core = crate::desktop::tests::FakeCore::start("settings-focus");
        crate::desktop::scenarios::route_default_core(&core);
        let (_dir, window, mut vcx) =
            crate::desktop::scenarios::open_bound_browser(&core, true, cx);
        let vcx = &mut vcx;
        // A field drawn in the window: the empty pane's search.
        crate::desktop::scenarios::wait_until(vcx, window, |browser, _| {
            !browser.new_panes.is_empty()
        });
        let before = window
            .update(vcx, |browser, window, cx| {
                let (chooser, _) = browser.new_panes.values().next().expect("an empty pane");
                let chooser = chooser.clone();
                chooser.update(cx, |chooser, cx| chooser.focus_search_for_test(window, cx));
                window.focused(cx).expect("the search has the keys")
            })
            .unwrap();
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        let open = |vcx: &mut gpui::VisualTestContext| {
            window
                .update(vcx, |browser, window, cx| {
                    let origin = super::super::settings_profiles::Origin::capture(cx);
                    browser.open_settings(origin, window, cx)
                })
                .unwrap();
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            window
                .read_with(vcx, |browser, _| {
                    browser.settings.as_ref().map(|(view, _)| view.clone())
                })
                .unwrap()
                .expect("Settings open over the window")
        };
        let closed = |vcx: &mut gpui::VisualTestContext| {
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            window
                .read_with(vcx, |browser, _| browser.settings.is_none())
                .unwrap()
        };

        let view = open(vcx);
        view.update(vcx, |settings, cx| {
            settings.select_page(Page::Appearance, cx);
            settings.import_open = true;
            cx.notify();
        });
        vcx.simulate_keystrokes("escape");
        assert!(!closed(vcx), "Escape dismisses Import before Settings");
        assert!(!view.read_with(vcx, |settings, _| settings.import_open));
        crate::desktop::held::repeat_escape(vcx);
        assert!(!closed(vcx), "held on from Import, it closes nothing more");
        vcx.simulate_keystrokes("escape");
        assert!(closed(vcx), "Esc closes Settings");
        assert!(
            vcx.update(|window, _| before.is_focused(window)),
            "the keyboard goes back to what had it"
        );

        window
            .update(vcx, |browser, window, cx| {
                // Jump closes menus as it opens: open the menu after it.
                browser.open_jump(point(px(40.0), px(40.0)), window, cx);
                browser.workspace_menu = true;
                assert!(browser.jump.is_some());
            })
            .unwrap();
        open(vcx);
        assert!(
            window
                .read_with(vcx, |browser, _| !browser.workspace_menu
                    && browser.jump.is_none())
                .unwrap(),
            "opening Settings closes a menu or Jump left open under it"
        );
        vcx.simulate_click(point(px(4.0), px(400.0)), gpui::Modifiers::none());
        assert!(closed(vcx), "a press outside closes Settings");

        let view = open(vcx);
        view.update_in(vcx, |settings, window, cx| {
            settings.select_page(Page::Shortcuts, cx);
            settings.recording = Some(shortcuts::Command::NewTab);
            window.focus(&settings.focus, cx);
        });
        vcx.simulate_keystrokes(shortcuts::platform_key("cmd-w"));
        assert!(!closed(vcx), "Close while recording is recorded");

        view.update(vcx, |settings, _| settings.recording = None);
        vcx.simulate_keystrokes(shortcuts::platform_key("cmd-w"));
        assert!(closed(vcx), "Close closes Settings");

        crate::desktop::scenarios::close_browser(window, vcx);
    }

    fn open_settings(
        cx: &mut gpui::TestAppContext,
    ) -> (gpui::Entity<SettingsWindow>, &mut gpui::VisualTestContext) {
        // SettingsWindow::change persists via settings::save_in_background on a
        // real OS thread whose completion wakes a cx.spawn oneshot receiver.
        crate::desktop::tests::allow_external_wakes(cx);
        Settings::default().apply();
        let (view, cx) = cx.add_window_view(SettingsWindow::for_test);
        cx.refresh().unwrap();
        cx.run_until_parked();
        (view, cx)
    }

    /// A change at the top of a long page says there that it was not saved.
    #[gpui::test]
    fn what_was_not_saved_is_said_in_sight_of_a_long_page(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open_settings(cx);
        cx.simulate_resize(gpui::size(px(900.), px(500.)));
        view.update(cx, |view, cx| {
            view.page = Page::Shortcuts;
            view.error = Some("Not saved: Ctrl+J for Next pane".into());
            cx.notify();
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        let said = cx.debug_bounds("settings-error").expect("it is drawn");
        assert!(said.bottom() <= px(500.), "{said:?}");
    }

    #[gpui::test]
    fn the_vs_code_theme_is_looked_for_off_the_ui_thread(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open_settings(cx);
        let chosen = themes::vscode::Chosen {
            name: "Quiet".into(),
            path: "/quiet.json".into(),
            light: Some(true),
        };
        let found = chosen.clone();
        view.update(cx, |view, cx| {
            view.find_vscode(move || Some(found), cx);
            assert!(view.vscode.is_none(), "opening does not wait for it");
        });
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |view, _| view.vscode.clone()),
            Some(chosen)
        );
    }

    #[gpui::test]
    fn duplicate_shortcut_is_refused_without_closing_window_and_keeps_existing_binding(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = open_settings(cx);
        let original = Settings::current()
            .shortcuts
            .chord(shortcuts::Command::NewTab)
            .cloned();

        view.update_in(cx, |settings, window, cx| {
            settings.select_page(Page::Shortcuts, cx);
            settings.recording = Some(shortcuts::Command::NewTab);
            settings.refusal = None;
            window.focus(&settings.focus, cx);
            cx.notify();
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        cx.simulate_keystrokes(shortcuts::platform_key("cmd-w"));
        cx.refresh().unwrap();
        cx.run_until_parked();

        view.read_with(cx, |settings, _| {
            assert_eq!(settings.recording, Some(shortcuts::Command::NewTab));
            assert!(
                settings
                    .refusal
                    .as_deref()
                    .is_some_and(|reason| reason.contains("is already used by")),
                "duplicate shortcut must name the conflicting command: {:?}",
                settings.refusal
            );
        });
        assert_eq!(
            Settings::current()
                .shortcuts
                .chord(shortcuts::Command::NewTab)
                .cloned(),
            original
        );
    }

    #[gpui::test]
    fn rebound_shortcut_is_saved_to_settings_toml(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open_settings(cx);
        let replacement = shortcuts::platform_key("cmd-shift-y");
        let expected_chord = shortcuts::Chord::parse(replacement).unwrap();

        view.update_in(cx, |settings, window, cx| {
            settings.select_page(Page::Shortcuts, cx);
            settings.recording = Some(shortcuts::Command::NewTab);
            settings.refusal = None;
            window.focus(&settings.focus, cx);
            cx.notify();
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        cx.simulate_keystrokes(replacement);
        cx.refresh().unwrap();
        cx.run_until_parked();

        view.read_with(cx, |settings, _| {
            assert_eq!(settings.recording, None);
            assert_eq!(settings.refusal, None);
        });
        assert_eq!(
            Settings::current()
                .shortcuts
                .chord(shortcuts::Command::NewTab),
            Some(&expected_chord)
        );

        settings::finish_saves(std::time::Duration::from_secs(2));
        cx.run_until_parked();
        view.read_with(cx, |settings, _| assert_eq!(settings.error, None));

        let path = settings::path().expect("isolated test settings path");
        let parsed = Settings::parse(&std::fs::read_to_string(&path).expect("settings.toml saved"));
        assert_eq!(
            parsed.shortcuts.chord(shortcuts::Command::NewTab),
            Some(&expected_chord)
        );
    }

    #[gpui::test]
    fn escape_cancels_shortcut_recording_without_changing_binding(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open_settings(cx);
        let original = Settings::current()
            .shortcuts
            .chord(shortcuts::Command::NewTab)
            .cloned();

        view.update_in(cx, |settings, window, cx| {
            settings.select_page(Page::Shortcuts, cx);
            settings.recording = Some(shortcuts::Command::NewTab);
            settings.refusal = Some("stale refusal".into());
            window.focus(&settings.focus, cx);
            cx.notify();
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        cx.simulate_keystrokes("escape");
        cx.refresh().unwrap();
        cx.run_until_parked();

        view.read_with(cx, |settings, _| {
            assert_eq!(settings.recording, None);
            assert_eq!(settings.refusal, None);
        });
        assert_eq!(
            Settings::current()
                .shortcuts
                .chord(shortcuts::Command::NewTab)
                .cloned(),
            original
        );
    }

    #[gpui::test]
    fn customize_theme_creates_user_theme_file_and_opens_editor(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open_settings(cx);

        view.update_in(cx, |settings, window, cx| {
            settings.customize_theme(window, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        settings::finish_saves(std::time::Duration::from_secs(2));
        cx.run_until_parked();

        let id = view.read_with(cx, |settings, _| {
            assert_eq!(settings.theme_note, None);
            let editing = settings
                .editing
                .as_ref()
                .expect("customize_theme opens ThemeEditor");
            assert_eq!(editing.problem, None);
            editing.id.clone()
        });

        let file = themes::file(&id).expect("user theme file path");
        assert!(file.is_file(), "customized theme file must exist on disk");
        let on_disk = std::fs::read_to_string(&file).expect("read customized theme");
        view.read_with(cx, |settings, cx| {
            let editing = settings.editing.as_ref().unwrap();
            assert_eq!(editing.editor.read(cx).value(), on_disk);
        });
        assert_eq!(Settings::current().theme, id);
    }

    #[gpui::test]
    fn saving_valid_jsonc_theme_persists_file_and_selects_theme(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open_settings(cx);

        view.update_in(cx, |settings, window, cx| {
            settings.customize_theme(window, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        // Switch active theme away from the customized theme so saving proves re-selection.
        let (id, updated_jsonc) = view.update_in(cx, |settings, _, cx| {
            settings.change(|s| s.theme = Settings::default().theme, cx);
            let editing = settings.editing.as_ref().unwrap();
            let base = editing.saved.clone();
            let updated = format!("// custom comment\n{}", base);
            editing
                .editor
                .update(cx, |editor, cx| editor.set_value(&updated, cx));
            (editing.id.clone(), updated)
        });
        assert_ne!(Settings::current().theme, id);
        cx.refresh().unwrap();
        cx.run_until_parked();

        let save_chord = if cfg!(target_os = "macos") {
            "cmd-s"
        } else {
            "ctrl-s"
        };
        cx.simulate_keystrokes(save_chord);
        cx.refresh().unwrap();
        cx.run_until_parked();
        settings::finish_saves(std::time::Duration::from_secs(2));
        cx.run_until_parked();

        view.read_with(cx, |settings, _| {
            let editing = settings.editing.as_ref().unwrap();
            assert_eq!(editing.problem, None);
            assert_eq!(editing.saved, updated_jsonc);
        });
        let file = themes::file(&id).expect("theme file");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), updated_jsonc);
        assert_eq!(Settings::current().theme, id);
    }

    #[gpui::test]
    fn saving_invalid_json_surfaces_mistake_without_overwriting_saved_file(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = open_settings(cx);

        view.update_in(cx, |settings, window, cx| {
            settings.customize_theme(window, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        let (id, original_saved) = view.read_with(cx, |settings, _| {
            let editing = settings.editing.as_ref().unwrap();
            (editing.id.clone(), editing.saved.clone())
        });

        let broken = "{\n  \"name\": \"Broken\",\n  \"colors\": {\n    oops\n  }\n}";
        view.update_in(cx, |settings, _, cx| {
            let editing = settings.editing.as_ref().unwrap();
            editing
                .editor
                .update(cx, |editor, cx| editor.set_value(broken, cx));
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        let save_chord = if cfg!(target_os = "macos") {
            "cmd-s"
        } else {
            "ctrl-s"
        };
        cx.simulate_keystrokes(save_chord);
        cx.refresh().unwrap();
        cx.run_until_parked();

        view.read_with(cx, |settings, _| {
            let editing = settings.editing.as_ref().unwrap();
            assert!(
                editing.problem.is_some(),
                "invalid JSON must record a problem"
            );
            assert_eq!(editing.saved, original_saved);
        });
        let file = themes::file(&id).expect("theme file");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            original_saved,
            "invalid JSON must not overwrite the saved theme file"
        );
    }

    #[gpui::test]
    fn editor_change_revalidates_theme_problem_and_clears_discarding(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = open_settings(cx);

        view.update_in(cx, |settings, window, cx| {
            settings.customize_theme(window, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        // Typing invalid JSON triggers EditorEvent::Changed -> problem is recorded.
        view.update_in(cx, |settings, _, cx| {
            let editing = settings.editing.as_ref().unwrap();
            editing
                .editor
                .update(cx, |editor, cx| editor.set_value("{ not valid json", cx));
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        // Arm discarding via may_close, then make a valid edit: EditorEvent::Changed
        // must both clear the syntax problem and disarm discarding.
        let closed = view.update_in(cx, |settings, _, cx| settings.may_close(cx));
        assert!(!closed);
        view.read_with(cx, |settings, _| {
            let editing = settings.editing.as_ref().unwrap();
            assert!(editing.problem.is_some());
            assert!(editing.discarding);
        });

        view.update_in(cx, |settings, _, cx| {
            let editing = settings.editing.as_ref().unwrap();
            let valid = format!("// fixed\n{}", editing.saved);
            editing
                .editor
                .update(cx, |editor, cx| editor.set_value(&valid, cx));
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        view.read_with(cx, |settings, _| {
            let editing = settings.editing.as_ref().unwrap();
            assert_eq!(editing.problem, None);
            assert!(!editing.discarding);
        });
    }

    #[gpui::test]
    fn revert_with_nothing_unsaved_leaves_an_undone_edit_to_redo(cx: &mut gpui::TestAppContext) {
        let (view, cx) = open_settings(cx);
        view.update_in(cx, |settings, window, cx| {
            settings.customize_theme(window, cx);
        });
        let settle = |cx: &mut gpui::VisualTestContext| {
            cx.refresh().unwrap();
            cx.run_until_parked();
        };
        settle(cx);
        let (editor, saved) = view.read_with(cx, |settings, _| {
            let editing = settings.editing.as_ref().unwrap();
            (editing.editor.clone(), editing.saved.clone())
        });
        let text =
            |cx: &mut gpui::VisualTestContext| editor.read_with(cx, |e, _| e.value().to_owned());
        // The press on Revert may have taken the keys from the text.
        let command = |key: &str, cx: &mut gpui::VisualTestContext| {
            editor.update_in(cx, |editor, window, cx| window.focus(&editor.focus, cx));
            settle(cx);
            let held = if cfg!(target_os = "macos") {
                "cmd"
            } else {
                "ctrl"
            };
            cx.simulate_keystrokes(&format!("{held}-{key}"));
            settle(cx);
        };
        let revert = |cx: &mut gpui::VisualTestContext| {
            let at = cx.debug_bounds("theme-revert").unwrap().center();
            cx.simulate_click(at, gpui::Modifiers::none());
            settle(cx);
        };

        cx.simulate_input("x");
        settle(cx);
        let edited = text(cx);
        assert_ne!(edited, saved);
        command("z", cx);
        assert_eq!(text(cx), saved);

        revert(cx);
        command("shift-z", cx);
        assert_eq!(text(cx), edited, "the edit can still be redone");
        // Unsaved again, it goes with Revert.
        revert(cx);
        assert_eq!(text(cx), saved);
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_double_click_on_back_does_not_drop_an_unsaved_theme(cx: &mut gpui::TestAppContext) {
        use crate::desktop::scenarios::press;
        let (view, cx) = open_settings(cx);
        view.update_in(cx, |settings, window, cx| {
            settings.customize_theme(window, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        cx.simulate_input("x");
        cx.refresh().unwrap();
        cx.run_until_parked();
        let text = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |settings, cx| {
                let editing = settings.editing.as_ref()?;
                Some(editing.editor.read(cx).value().to_owned())
            })
        };
        let edited = text(cx);

        let at = cx.debug_bounds("theme-back").unwrap().center();
        press(cx, at, 1);
        let back = cx.debug_bounds("theme-back").unwrap();
        assert!(back.contains(&at), "it asks in the same place");
        press(cx, at, 2);
        assert_eq!(text(cx), edited, "the unsaved theme is still open");

        press(cx, at, 1);
        assert_eq!(text(cx), None, "a press of its own answers");
    }

    /// The first press on its x, or beside it, asks about an unsaved theme, and
    /// the second of a double click is no answer.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_double_click_on_close_or_beside_settings_does_not_drop_an_unsaved_theme(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::desktop::scenarios::press;
        Settings::default().apply();
        let snapshot = agent_interface_roster::Snapshot::default();
        let (harness, mut vcx) = crate::desktop::tests::BrowserHarness::start(
            Some("settings-twice"),
            true,
            snapshot,
            cx,
        );
        let text = |vcx: &gpui::VisualTestContext| {
            harness
                .window
                .read_with(vcx, |browser, cx| {
                    let settings = browser.settings.as_ref()?.0.read(cx);
                    let editing = settings.editing.as_ref()?;
                    Some(editing.editor.read(cx).value().to_owned())
                })
                .unwrap()
        };
        let mut dropped = Vec::new();
        for place in ["its x", "beside it"] {
            let view = harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    let origin = super::super::settings_profiles::Origin::capture(cx);
                    browser.open_settings(origin, window, cx);
                    browser.settings.as_ref().unwrap().0.clone()
                })
                .unwrap();
            view.update_in(&mut vcx, |settings, window, cx| {
                settings.select_page(Page::Appearance, cx);
                settings.customize_theme(window, cx);
                let editing = settings.editing.as_ref().unwrap();
                let edited = format!("// unsaved\n{}", editing.saved);
                editing
                    .editor
                    .update(cx, |editor, cx| editor.set_value(&edited, cx));
            });
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            let edited = text(&vcx);
            assert!(edited.is_some());
            let close = vcx.debug_bounds("settings-close").unwrap();
            // The left edge of the window, clear of the card.
            let at = match place {
                "its x" => close.center(),
                _ => point(px(4.0), close.center().y),
            };

            press(&mut vcx, at, 1);
            assert_eq!(text(&vcx), edited, "{place}: the first press only asks");
            press(&mut vcx, at, 2);
            if text(&vcx) != edited {
                dropped.push(place);
                continue;
            }
            press(&mut vcx, at, 1);
            assert_eq!(text(&vcx), None, "{place}: a press of its own closes it");
        }
        assert!(dropped.is_empty(), "a double click dropped it: {dropped:?}");
        harness.close(&mut vcx);
    }

    /// A window with a pane of Documents and Settings over it.
    fn settings_over_a_page(
        label: &str,
        cx: &mut gpui::TestAppContext,
    ) -> (
        crate::desktop::tests::BrowserHarness,
        gpui::VisualTestContext,
        Entity<crate::desktop::views::ViewPane>,
    ) {
        use agent_interface_model::{View, ViewKind};
        let (harness, mut vcx) = crate::desktop::tests::BrowserHarness::start(
            Some(label),
            true,
            agent_interface_roster::Snapshot::default(),
            cx,
        );
        let leaf = harness.reload_model().pane().unwrap().id.clone();
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                let view = View {
                    feed: Some(crate::desktop::views::Section::Documents),
                    ..View::of(ViewKind::Reports)
                };
                assert!(browser.open_view(&leaf, view, window, cx));
                let origin = super::super::settings_profiles::Origin::capture(cx);
                browser.open_settings(origin, window, cx);
            })
            .unwrap();
        harness.wait_until(&mut vcx, |browser| browser.views.contains_key(&leaf));
        let page = harness
            .window
            .read_with(&vcx, |browser, _| browser.views[&leaf].0.clone())
            .unwrap();
        (harness, vcx, page)
    }

    /// Settings with unsaved theme edits stays open when a page beside it is
    /// pressed. Asked for again, pressed or left, it takes the keyboard back from
    /// that page.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn settings_takes_the_keyboard_back_from_a_page(cx: &mut gpui::TestAppContext) {
        let (harness, mut vcx, page) = settings_over_a_page("settings-again", cx);
        let press_page = |vcx: &gpui::VisualTestContext| {
            page.read_with(vcx, |pane, _| pane.focus_page_for_test());
        };
        let page_has_keys = |vcx: &gpui::VisualTestContext| {
            page.read_with(vcx, |pane, _| pane.page_focused_for_test())
        };

        press_page(&vcx);
        vcx.update(|_, cx| cx.defer(show));
        vcx.run_until_parked();
        assert!(
            !page_has_keys(&vcx),
            "asked for again, Settings left the keyboard to the page"
        );

        vcx.refresh().unwrap();
        let card = harness
            .window
            .read_with(&vcx, |browser, cx| {
                browser.settings.as_ref().unwrap().0.read(cx).drawn()
            })
            .unwrap()
            .expect("Settings is drawn");
        press_page(&vcx);
        let inside = card.bottom_right() - point(px(8.0), px(8.0));
        vcx.simulate_mouse_down(inside, MouseButton::Left, gpui::Modifiers::none());
        assert!(
            !page_has_keys(&vcx),
            "pressed, Settings left the keyboard to the page"
        );

        press_page(&vcx);
        harness
            .window
            .update(&mut vcx, |browser, _, cx| {
                assert!(browser.leave_settings(cx))
            })
            .unwrap();
        assert!(
            !page_has_keys(&vcx),
            "Settings was left, the keyboard stayed with the page"
        );
        harness.close(&mut vcx);
    }

    /// Settings names the chord that saves the theme text when it asks about it.
    /// Whatever made it ask, a page pressed beside it lets go of the keys, and
    /// that text has them. A setup that is done asks by itself, and its window
    /// stays behind another program.
    #[gpui::test]
    fn settings_asks_about_its_unsaved_theme_with_the_keys(cx: &mut gpui::TestAppContext) {
        Settings::default().apply();
        let (harness, mut vcx, _page) = settings_over_a_page("settings-asks", cx);
        let settings = harness
            .window
            .read_with(&vcx, |browser, _| {
                browser.settings.as_ref().unwrap().0.clone()
            })
            .unwrap();
        settings.update_in(&mut vcx, |settings, window, cx| {
            settings.select_page(Page::Appearance, cx);
            settings.customize_theme(window, cx);
        });
        for way in ["Escape", "a quit", "its window's close", "a setup"] {
            // A new edit, which takes back what was asked about the one before.
            settings.update(&mut vcx, |settings, cx| {
                let editing = settings.editing.as_ref().unwrap();
                let edited = format!("// {way}\n{}", editing.saved);
                editing
                    .editor
                    .update(cx, |editor, cx| editor.set_value(&edited, cx));
            });
            vcx.run_until_parked();
            vcx.refresh().unwrap();

            #[cfg(target_os = "linux")]
            _page.read_with(&vcx, |pane, _| pane.focus_page_for_test());
            if way == "a setup" {
                vcx.deactivate_window();
            }
            let may = harness
                .window
                .update(&mut vcx, |browser, window, cx| match way {
                    "Escape" | "a setup" => browser.leave_settings(cx),
                    "a quit" => may_quit(cx),
                    _ => may_close_window(window.window_handle(), cx),
                })
                .unwrap();
            assert!(!may, "wanted closed by {way}, Settings did not ask");
            vcx.run_until_parked();
            #[cfg(target_os = "linux")]
            assert!(
                !_page.read_with(&vcx, |pane, _| pane.page_focused_for_test()),
                "asking after {way}, Settings left the keyboard to the page"
            );
            let text_has_keys = settings.update_in(&mut vcx, |settings, window, cx| {
                let editing = settings.editing.as_ref().unwrap();
                editing.editor.read(cx).focus.is_focused(window)
            });
            assert!(
                text_has_keys,
                "asking after {way}, Settings took the keys from the theme text"
            );
        }
        assert_eq!(
            vcx.read(|cx| cx.active_window()),
            None,
            "asking by itself, Settings came to the front"
        );
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn may_close_refuses_first_close_when_dirty_and_allows_second_close(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = open_settings(cx);

        view.update_in(cx, |settings, window, cx| {
            settings.customize_theme(window, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        view.update_in(cx, |settings, _, cx| {
            let editing = settings.editing.as_ref().unwrap();
            let dirty = format!("// unsaved\n{}", editing.saved);
            editing
                .editor
                .update(cx, |editor, cx| editor.set_value(&dirty, cx));
            settings.select_page(Page::General, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        let first = view.update_in(cx, |settings, _, cx| settings.may_close(cx));
        assert!(!first, "first close with unsaved edits must be refused");
        view.read_with(cx, |settings, _| {
            assert!(settings.page == Page::Appearance);
            assert!(settings.editing.as_ref().unwrap().discarding);
        });

        let second = view.update_in(cx, |settings, _, cx| settings.may_close(cx));
        assert!(second, "second close must allow discarding unsaved edits");
    }

    #[gpui::test]
    fn settings_reopens_on_the_page_last_shown(cx: &mut gpui::TestAppContext) {
        let (view, vcx) = open_settings(cx);
        view.update_in(vcx, |settings, _, cx| {
            settings.select_page(Page::General, cx)
        });
        let (again, vcx) = vcx.add_window_view(SettingsWindow::for_test);
        again.read_with(vcx, |settings, _| assert!(settings.page == Page::General));
    }
}
