//! Interface size: draw every window larger or smaller than the display's
//! own scale, the way a browser zooms a page.
//!
//! GPUI takes its scale factor only from the platform, and some displays
//! report one that leaves the interface far too small or large; WSLg, for
//! one, rounds Windows' 150% down to 1. This platform wrapper multiplies the
//! window's reported scale by the chosen size and converts every logical
//! coordinate crossing the boundary, so the views, terminals and text stay
//! sharp and in proportion without knowing about it. At 100% every value
//! passes through unchanged.
//!
//! It also tells the active window while a Document's page has X's focus.

use std::{
    ffi::OsString,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

use futures::channel::oneshot;
use gpui::{
    Action, ActivationPolicy, AnyWindowHandle, App, AppLifecyclePhase, BackgroundExecutor, Bounds,
    Capslock, ClipboardItem, ClipboardReadError, CursorStyle, Decorations, DispatchEventResult,
    DisplayId, ExternalDragPayload, FileDropEvent, ForegroundExecutor, GpuSpecs,
    GraphicalEnvironment, InputHandler, Keymap, Menu, MenuItem, Modifiers, MouseButton,
    MouseMoveEvent, OwnedMenu, PathPromptOptions, Pixels, Platform, PlatformAtlas, PlatformDisplay,
    PlatformGestures, PlatformInput, PlatformInputHandler, PlatformKeyboardLayout,
    PlatformKeyboardMapper, PlatformTextSystem, PlatformWindow, Point, PromptButton, PromptLevel,
    RequestFrameOptions, ResizeEdge, Scene, ScreenCaptureSource, ScrollDelta, Size,
    SystemNotification, SystemNotificationResponse, SystemWindowTab, Task, TextInputConfiguration,
    TextInputStateChange, ThermalState, UTF16Selection, WindowAppearance,
    WindowBackgroundAppearance, WindowBounds, WindowButtonLayout, WindowControlArea,
    WindowControls, WindowDecorations, WindowInsets, WindowParams, WindowVisibility,
    WindowingRequest, point, size,
};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};

use super::turning::Turning;

/// Interface sizes the settings accept, in percent.
pub const SIZES: [u32; 6] = [75, 100, 125, 150, 175, 200];

static FACTOR: AtomicU32 = AtomicU32::new(0);

/// How far the scale GPUI reports must be corrected, as a factor; 0 until
/// the first window shows whether it must ([`xwayland_scale`]).
static DISPLAY: AtomicU32 = AtomicU32::new(0);

fn load(factor: &AtomicU32) -> f32 {
    match factor.load(Ordering::Relaxed) {
        0 => 1.0,
        bits => f32::from_bits(bits),
    }
}

/// The interface size as a factor of the display's scale, with the
/// display's own correction.
pub fn factor() -> f32 {
    load(&FACTOR) * load(&DISPLAY)
}

/// The interface size as a factor, without the display's correction,
/// which the first window applies again as it opens.
pub fn interface() -> f32 {
    load(&FACTOR)
}

/// The interface size chosen, in percent.
pub fn percent() -> u32 {
    (load(&FACTOR) * 100.0).round() as u32
}

/// The scale an X11 window should draw at under XWayland, when GPUI would
/// guess another. Without `Xft.dpi`, GPUI takes the scale from the screen's
/// pixels per millimetre, but a Wayland compositor sets the scale itself:
/// it either scales X11 windows up, or, as Hyprland does with
/// `force_zero_scaling`, asks X11 apps through `GDK_SCALE` to draw at it.
/// On a 2.8K 13-inch screen the guess is 2.67 where Omarchy asks for 2. WSLg
/// sets its own scale and is left alone, as is a scale set in
/// `GPUI_X11_SCALE_FACTOR` or `Xft.dpi`.
fn xwayland_scale() -> Option<f32> {
    #[cfg(target_os = "linux")]
    {
        static SCALE: std::sync::LazyLock<Option<f32>> = std::sync::LazyLock::new(|| {
            xwayland_scale_in(
                |name| std::env::var(name).ok(),
                super::onboarding::under_wsl(),
                xft_dpi_set,
            )
        });
        *SCALE
    }
    #[cfg(not(target_os = "linux"))]
    None
}

/// `xwayland_scale` from the environment `var` gives, whether this is WSL,
/// and whether `Xft.dpi` is set, asked last as it needs the X server.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn xwayland_scale_in(
    var: impl Fn(&str) -> Option<String>,
    wsl: bool,
    xft_dpi_set: impl FnOnce() -> bool,
) -> Option<f32> {
    let set = |name: &str| var(name).filter(|value| !value.is_empty());
    if set("WAYLAND_DISPLAY").is_none() || set("GPUI_X11_SCALE_FACTOR").is_some() || wsl {
        return None;
    }
    if xft_dpi_set() {
        return None;
    }
    Some(
        set("GDK_SCALE")
            .and_then(|scale| scale.trim().parse::<f32>().ok())
            .filter(|scale| scale.is_finite() && *scale >= 1.0)
            .unwrap_or(1.0),
    )
}

/// Whether `Xft.dpi` is set where GPUI looks for it: `x11rb`'s default
/// resource database (the server's resources, else the user's resource
/// files), wildcards such as `*dpi` included.
#[cfg(target_os = "linux")]
fn xft_dpi_set() -> bool {
    let read = || -> Result<bool, Box<dyn std::error::Error>> {
        let (connection, _) = x11rb::connect(None)?;
        let resources = x11rb::resource_manager::new_from_default(&connection)?;
        Ok(resources
            .get_value::<f32>("Xft.dpi", "Xft.dpi")
            .ok()
            .flatten()
            .is_some())
    };
    // Unreadable resources leave GPUI's own choice.
    read().unwrap_or(true)
}

/// Draw at this size, in percent, from the next frame each window lays out.
pub fn set(percent: u32) {
    FACTOR.store((percent as f32 / 100.0).to_bits(), Ordering::Relaxed);
}

/// Apply a changed scale or window button position to every open window. A
/// window that is too small for a larger interface grows to its least size, a
/// maximized or hidden one once it is restored and shown. Until then it keeps
/// the least size it has on X11, as xfwm4 restores no window to less than that.
pub(super) fn relayout(cx: &mut App) {
    // Each window takes the new scale and lays out again; deferred so
    // this window is no longer borrowed.
    cx.defer(|cx| {
        for window in cx.windows() {
            let _ = window.update(cx, |root, window, cx| {
                // Native window buttons keep their place: in the main
                // window's controls row, else in the top strip.
                #[cfg(target_os = "macos")]
                {
                    let size = &super::design::tokens().size;
                    let y = if root.clone().downcast::<super::Browser>().is_ok() {
                        size.controls_row_y
                    } else {
                        size.window_controls_y
                    };
                    window.set_traffic_light_position(gpui::point(
                        gpui::px(size.window_controls_x),
                        gpui::px(y),
                    ));
                }
                // A minimized window no longer says whether it is maximized.
                let waits = window.is_maximized() || window.is_fullscreen() || !window.is_visible();
                if !waits {
                    grow_to_least_size(window, cx);
                } else if let Ok(browser) = root.downcast::<super::Browser>() {
                    browser.update(cx, |browser, _| browser.least_size_waits = true);
                }
                window.bounds_changed(cx);
                // On macOS any window as large as the screen counts as
                // maximized: one held to that size could never be made smaller.
                if !waits || cfg!(target_os = "macos") {
                    tell_least_size(window, cx);
                }
            });
        }
    });
}

/// The smallest size the views are laid out for, or the screen's where that
/// is smaller.
fn least_size(window: &gpui::Window, cx: &App) -> Size<Pixels> {
    let t = &super::design::tokens().size;
    let least = size(gpui::px(t.window_min_width), gpui::px(t.window_min_height));
    window
        .display(cx)
        .map_or(least, |display| least.min(&display.visible_bounds().size))
}

pub(super) fn grow_to_least_size(window: &mut gpui::Window, cx: &App) {
    let now = window.window_bounds().get_bounds().size;
    let room = now.max(&least_size(window, cx));
    if room != now {
        window.resize(room);
    }
}

/// Give the system the window's least size at the interface size of now. GPUI
/// tells it only as the window opens.
pub(super) fn tell_least_size(window: &gpui::Window, cx: &App) {
    if let Err(error) = set_least_size(window, least_size(window, cx)) {
        tracing::warn!(event = "least_size", %error);
    }
}

#[cfg(target_os = "macos")]
fn set_least_size(window: &gpui::Window, least: Size<Pixels>) -> Result<(), HandleError> {
    let least = grow_size(least);
    agent_interface_webview_host::set_least_size(
        window,
        f64::from(least.width),
        f64::from(least.height),
    )
}

#[cfg(target_os = "linux")]
fn set_least_size(
    window: &gpui::Window,
    least: Size<Pixels>,
) -> Result<(), Box<dyn std::error::Error>> {
    use raw_window_handle::RawWindowHandle;
    use x11rb::properties::WmSizeHints;
    let RawWindowHandle::Xcb(handle) = HasWindowHandle::window_handle(window)?.as_raw() else {
        return Err(HandleError::NotSupported.into());
    };
    let (connection, _) = x11rb::connect(None)?;
    let id = handle.window.get();
    let mut hints = WmSizeHints::get_normal_hints(&connection, id)?
        .reply()?
        .unwrap_or_default();
    // X11 counts the display's own pixels.
    let pixels = |extent: Pixels| (f32::from(extent) * window.scale_factor()).round() as i32;
    hints.min_size = Some((pixels(least.width), pixels(least.height)));
    hints.set_normal_hints(&connection, id)?.check()?;
    Ok(())
}

/// The platform for this machine, drawing at the interface size.
pub fn platform() -> Rc<dyn Platform> {
    #[cfg(target_os = "linux")]
    let platform =
        gpui_linux::linux_platform(gpui::WindowingModes::X11 | gpui::WindowingModes::HEADLESS);
    #[cfg(not(target_os = "linux"))]
    let platform = gpui_platform::current_platform(false);
    Rc::new(Zoomed(platform))
}

fn shrink_point(at: Point<Pixels>) -> Point<Pixels> {
    let z = factor();
    point(at.x / z, at.y / z)
}

fn grow_point(at: Point<Pixels>) -> Point<Pixels> {
    let z = factor();
    point(at.x * z, at.y * z)
}

fn shrink_size(extent: Size<Pixels>) -> Size<Pixels> {
    let z = factor();
    size(extent.width / z, extent.height / z)
}

fn grow_size(extent: Size<Pixels>) -> Size<Pixels> {
    let z = factor();
    size(extent.width * z, extent.height * z)
}

fn shrink(bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(shrink_point(bounds.origin), shrink_size(bounds.size))
}

fn grow(bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(grow_point(bounds.origin), grow_size(bounds.size))
}

fn map_window_bounds(
    bounds: WindowBounds,
    map: fn(Bounds<Pixels>) -> Bounds<Pixels>,
) -> WindowBounds {
    match bounds {
        WindowBounds::Windowed(bounds) => WindowBounds::Windowed(map(bounds)),
        WindowBounds::Maximized(bounds) => WindowBounds::Maximized(map(bounds)),
        WindowBounds::Fullscreen(bounds) => WindowBounds::Fullscreen(map(bounds)),
    }
}

/// Bring a platform event's window coordinates into the zoomed space.
fn shrink_input(mut input: PlatformInput) -> PlatformInput {
    match &mut input {
        PlatformInput::MouseDown(event) => event.position = shrink_point(event.position),
        PlatformInput::MouseUp(event) => event.position = shrink_point(event.position),
        PlatformInput::MousePressure(event) => event.position = shrink_point(event.position),
        PlatformInput::MouseMove(event) => event.position = shrink_point(event.position),
        PlatformInput::MouseExited(event) => event.position = shrink_point(event.position),
        PlatformInput::ScrollWheel(event) => {
            event.position = shrink_point(event.position);
            if let ScrollDelta::Pixels(delta) = &mut event.delta {
                *delta = shrink_point(*delta);
            }
        }
        PlatformInput::Pinch(event) => event.position = shrink_point(event.position),
        PlatformInput::LongPress(event) => {
            event.start_position = shrink_point(event.start_position);
            event.position = shrink_point(event.position);
        }
        PlatformInput::TouchDrag(event) => {
            event.start_position = shrink_point(event.start_position);
            event.position = shrink_point(event.position);
        }
        PlatformInput::FileDrop(
            FileDropEvent::Entered { position, .. }
            | FileDropEvent::Pending { position }
            | FileDropEvent::Submit { position },
        ) => *position = shrink_point(*position),
        PlatformInput::Touch(event) => {
            event.position = shrink_point(event.position);
            event.predicted_position = event.predicted_position.map(shrink_point);
        }
        _ => {}
    }
    input
}

/// The pointer move a file drag entering or dropping onto the window makes.
///
/// GPUI hovers nothing while the last input was a key press, and a file drag
/// is not pointer input to it. A file dragged straight from outside the
/// window onto a terminal just typed in, such as a screenshot's thumbnail,
/// reached no pane. This move makes the pointer current first.
fn drop_pointer(input: &PlatformInput) -> Option<PlatformInput> {
    let PlatformInput::FileDrop(
        FileDropEvent::Entered { position, .. } | FileDropEvent::Submit { position },
    ) = input
    else {
        return None;
    };
    Some(PlatformInput::MouseMove(MouseMoveEvent {
        position: *position,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    }))
}

struct Zoomed(Rc<dyn Platform>);

impl Platform for Zoomed {
    fn background_executor(&self) -> BackgroundExecutor {
        self.0.background_executor()
    }
    fn foreground_executor(&self) -> ForegroundExecutor {
        self.0.foreground_executor()
    }
    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.0.text_system()
    }
    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        self.0.run(on_finish_launching)
    }
    fn quit(&self) {
        self.0.quit()
    }
    fn set_initial_windowing(&self, request: WindowingRequest) {
        self.0.set_initial_windowing(request)
    }
    fn request_windowing(&self, request: WindowingRequest) -> Task<gpui::Result<()>> {
        self.0.request_windowing(request)
    }
    fn restart(&self, binary_path: Option<PathBuf>, arguments: Vec<OsString>) {
        self.0.restart(binary_path, arguments)
    }
    fn activate(&self, ignoring_other_apps: bool) {
        self.0.activate(ignoring_other_apps)
    }
    fn set_activation_policy(&self, policy: ActivationPolicy) {
        self.0.set_activation_policy(policy)
    }
    fn hide(&self) {
        self.0.hide()
    }
    fn hide_other_apps(&self) {
        self.0.hide_other_apps()
    }
    fn unhide_other_apps(&self) {
        self.0.unhide_other_apps()
    }
    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        self.0.displays().into_iter().map(display).collect()
    }
    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        self.0.primary_display().map(display)
    }
    fn on_displays_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.on_displays_changed(callback)
    }
    #[cfg(not(target_os = "linux"))]
    fn active_window(&self) -> Option<AnyWindowHandle> {
        self.0.active_window()
    }
    /// A pressed page takes X's focus from its window, which stays the one in use.
    #[cfg(target_os = "linux")]
    fn active_window(&self) -> Option<AnyWindowHandle> {
        self.0
            .active_window()
            .or_else(super::views::artifact_web::window_of_focused_page)
    }
    fn window_stack(&self) -> Option<Vec<AnyWindowHandle>> {
        self.0.window_stack()
    }
    fn is_screen_capture_supported(&self) -> bool {
        self.0.is_screen_capture_supported()
    }
    fn screen_capture_sources(
        &self,
    ) -> oneshot::Receiver<gpui::Result<Vec<Rc<dyn ScreenCaptureSource>>>> {
        self.0.screen_capture_sources()
    }
    fn open_window(
        &self,
        handle: AnyWindowHandle,
        mut options: WindowParams,
    ) -> gpui::Result<Box<dyn PlatformWindow>> {
        options.bounds = grow(options.bounds);
        options.window_min_size = options.window_min_size.map(grow_size);
        if let Some(titlebar) = &mut options.titlebar {
            titlebar.traffic_light_position = titlebar.traffic_light_position.map(grow_point);
        }
        let requested = options.bounds.size;
        let mut window = self.0.open_window(handle, options)?;
        // The first window shows the scale GPUI chose; every window keeps
        // the correction, and this one takes the size it was asked for.
        if let Some(wanted) = xwayland_scale()
            && DISPLAY.load(Ordering::Relaxed) == 0
        {
            let correction = wanted / window.scale_factor();
            DISPLAY.store(correction.to_bits(), Ordering::Relaxed);
            if (correction - 1.0).abs() > 0.01 {
                tracing::info!(event = "xwayland_scale", wanted, correction);
                window.resize(size(
                    requested.width * correction,
                    requested.height * correction,
                ));
            }
        }
        Ok(Box::new(Window(window, Rc::default())))
    }
    fn window_appearance(&self) -> WindowAppearance {
        self.0.window_appearance()
    }
    fn set_window_appearance(&self, appearance: Option<WindowAppearance>) {
        self.0.set_window_appearance(appearance)
    }
    fn button_layout(&self) -> Option<WindowButtonLayout> {
        self.0.button_layout()
    }
    fn open_url(&self, url: &str) {
        self.0.open_url(url)
    }
    fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>) {
        self.0.on_open_urls(callback)
    }
    fn register_url_scheme(&self, url: &str) -> Task<gpui::Result<()>> {
        self.0.register_url_scheme(url)
    }
    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> oneshot::Receiver<gpui::Result<Option<Vec<PathBuf>>>> {
        self.0.prompt_for_paths(options)
    }
    fn prompt_for_new_path(
        &self,
        directory: &Path,
        suggested_name: Option<&str>,
    ) -> oneshot::Receiver<gpui::Result<Option<PathBuf>>> {
        self.0.prompt_for_new_path(directory, suggested_name)
    }
    fn can_select_mixed_files_and_dirs(&self) -> bool {
        self.0.can_select_mixed_files_and_dirs()
    }
    fn reveal_path(&self, path: &Path) {
        self.0.reveal_path(path)
    }
    fn open_with_system(&self, path: &Path) {
        self.0.open_with_system(path)
    }
    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>) {
        self.0.on_quit(callback)
    }
    fn on_reopen(&self, callback: Box<dyn FnMut()>) {
        self.0.on_reopen(callback)
    }
    fn on_system_sleep(&self, callback: Box<dyn FnMut()>) {
        self.0.on_system_sleep(callback)
    }
    fn on_system_wake(&self, callback: Box<dyn FnMut()>) {
        self.0.on_system_wake(callback)
    }
    fn on_app_lifecycle(&self, callback: Box<dyn FnMut(AppLifecyclePhase)>) {
        self.0.on_app_lifecycle(callback)
    }
    fn on_memory_warning(&self, callback: Box<dyn FnMut()>) {
        self.0.on_memory_warning(callback)
    }
    fn gestures(&self) -> Option<Rc<dyn PlatformGestures>> {
        self.0.gestures()
    }
    fn set_menus(&self, menus: Vec<Menu>, keymap: &Keymap) {
        self.0.set_menus(menus, keymap)
    }
    fn get_menus(&self) -> Option<Vec<OwnedMenu>> {
        self.0.get_menus()
    }
    fn set_dock_menu(&self, menu: Vec<MenuItem>, keymap: &Keymap) {
        self.0.set_dock_menu(menu, keymap)
    }
    fn perform_dock_menu_action(&self, action: usize) {
        self.0.perform_dock_menu_action(action)
    }
    fn add_recent_document(&self, path: &Path) {
        self.0.add_recent_document(path)
    }
    // `update_jump_list` keeps its default: only native Windows implements
    // it, and this app has no native Windows build.
    fn on_app_menu_action(&self, callback: Box<dyn FnMut(&dyn Action)>) {
        self.0.on_app_menu_action(callback)
    }
    fn on_will_open_app_menu(&self, callback: Box<dyn FnMut()>) {
        self.0.on_will_open_app_menu(callback)
    }
    fn on_validate_app_menu_command(&self, callback: Box<dyn FnMut(&dyn Action) -> bool>) {
        self.0.on_validate_app_menu_command(callback)
    }
    fn thermal_state(&self) -> ThermalState {
        self.0.thermal_state()
    }
    fn on_thermal_state_change(&self, callback: Box<dyn FnMut()>) {
        self.0.on_thermal_state_change(callback)
    }
    fn prevent_idle_sleep(&self, reason: &str) -> Task<gpui::Result<gpui::ActivityGuard>> {
        self.0.prevent_idle_sleep(reason)
    }
    fn set_app_identity(&self, identifier: &str, name: &str) {
        self.0.set_app_identity(identifier, name)
    }
    fn show_system_notification(&self, notification: SystemNotification) {
        self.0.show_system_notification(notification)
    }
    fn dismiss_system_notification(&self, tag: &str) {
        self.0.dismiss_system_notification(tag)
    }
    fn on_system_notification_response(
        &self,
        callback: Box<dyn FnMut(SystemNotificationResponse)>,
    ) {
        self.0.on_system_notification_response(callback)
    }
    fn compositor_name(&self) -> &'static str {
        self.0.compositor_name()
    }
    fn graphical_environment(&self) -> Option<GraphicalEnvironment> {
        self.0.graphical_environment()
    }
    fn app_path(&self) -> gpui::Result<PathBuf> {
        self.0.app_path()
    }
    fn path_for_auxiliary_executable(&self, name: &str) -> gpui::Result<PathBuf> {
        self.0.path_for_auxiliary_executable(name)
    }
    fn set_cursor_style(&self, style: CursorStyle) {
        self.0.set_cursor_style(style)
    }
    fn hide_cursor_until_mouse_moves(&self) {
        self.0.hide_cursor_until_mouse_moves()
    }
    fn is_cursor_visible(&self) -> bool {
        self.0.is_cursor_visible()
    }
    fn should_auto_hide_scrollbars(&self) -> bool {
        self.0.should_auto_hide_scrollbars()
    }
    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        self.0.read_from_clipboard()
    }
    fn write_to_clipboard(&self, item: ClipboardItem) {
        self.0.write_to_clipboard(item)
    }
    fn read_from_clipboard_async(&self) -> Task<Result<Option<ClipboardItem>, ClipboardReadError>> {
        self.0.read_from_clipboard_async()
    }
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn read_from_primary(&self) -> Option<ClipboardItem> {
        self.0.read_from_primary()
    }
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn write_to_primary(&self, item: ClipboardItem) {
        self.0.write_to_primary(item)
    }
    #[cfg(target_os = "macos")]
    fn read_from_find_pasteboard(&self) -> Option<ClipboardItem> {
        self.0.read_from_find_pasteboard()
    }
    #[cfg(target_os = "macos")]
    fn write_to_find_pasteboard(&self, item: ClipboardItem) {
        self.0.write_to_find_pasteboard(item)
    }
    fn write_credentials(
        &self,
        url: &str,
        username: &str,
        password: &[u8],
    ) -> Task<gpui::Result<()>> {
        self.0.write_credentials(url, username, password)
    }
    fn read_credentials(&self, url: &str) -> Task<gpui::Result<Option<(String, Vec<u8>)>>> {
        self.0.read_credentials(url)
    }
    fn delete_credentials(&self, url: &str) -> Task<gpui::Result<()>> {
        self.0.delete_credentials(url)
    }
    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        self.0.keyboard_layout()
    }
    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        self.0.keyboard_mapper()
    }
    fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>) {
        self.0.on_keyboard_layout_change(callback)
    }
}

fn display(inner: Rc<dyn PlatformDisplay>) -> Rc<dyn PlatformDisplay> {
    Rc::new(Display(inner))
}

#[derive(Debug)]
struct Display(Rc<dyn PlatformDisplay>);

impl PlatformDisplay for Display {
    fn id(&self) -> DisplayId {
        self.0.id()
    }
    fn uuid(&self) -> gpui::Result<uuid::Uuid> {
        self.0.uuid()
    }
    fn bounds(&self) -> Bounds<Pixels> {
        shrink(self.0.bounds())
    }
    fn refresh_interval(&self) -> Option<std::time::Duration> {
        self.0.refresh_interval()
    }
    fn visible_bounds(&self) -> Bounds<Pixels> {
        shrink(self.0.visible_bounds())
    }
    fn default_bounds(&self) -> Bounds<Pixels> {
        shrink(self.0.default_bounds())
    }
}

/// A platform window, and the marks turning in it.
struct Window(Box<dyn PlatformWindow>, Rc<Turning>);

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        self.0.window_handle()
    }
}

impl HasDisplayHandle for Window {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        self.0.display_handle()
    }
}

impl PlatformWindow for Window {
    fn bounds(&self) -> Bounds<Pixels> {
        shrink(self.0.bounds())
    }
    fn is_maximized(&self) -> bool {
        self.0.is_maximized()
    }
    fn window_bounds(&self) -> WindowBounds {
        map_window_bounds(self.0.window_bounds(), shrink)
    }
    fn content_size(&self) -> Size<Pixels> {
        shrink_size(self.0.content_size())
    }
    fn visual_viewport_bounds(&self) -> Bounds<Pixels> {
        shrink(self.0.visual_viewport_bounds())
    }
    fn on_visual_viewport_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.on_visual_viewport_changed(callback)
    }
    fn prepare_frame(&self) -> bool {
        self.0.prepare_frame()
    }
    fn resize(&mut self, extent: Size<Pixels>) {
        self.0.resize(grow_size(extent))
    }
    fn scale_factor(&self) -> f32 {
        self.0.scale_factor() * factor()
    }
    fn appearance(&self) -> WindowAppearance {
        self.0.appearance()
    }
    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        self.0.display().map(display)
    }
    fn mouse_position(&self) -> Point<Pixels> {
        shrink_point(self.0.mouse_position())
    }
    fn modifiers(&self) -> Modifiers {
        self.0.modifiers()
    }
    fn capslock(&self) -> Capslock {
        self.0.capslock()
    }
    // Handlers registered through `input` already report native geometry.
    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.0.set_input_handler(input_handler)
    }
    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.0.take_input_handler()
    }
    fn set_text_input_configuration(&mut self, configuration: TextInputConfiguration) {
        self.0.set_text_input_configuration(configuration)
    }
    fn prompt(
        &self,
        level: PromptLevel,
        msg: &str,
        detail: Option<&str>,
        answers: &[PromptButton],
    ) -> Option<oneshot::Receiver<usize>> {
        self.0.prompt(level, msg, detail, answers)
    }
    fn activate(&self) {
        self.0.activate()
    }
    fn request_attention(&self) {
        self.0.request_attention()
    }
    fn is_active(&self) -> bool {
        self.0.is_active()
    }
    fn visibility(&self) -> WindowVisibility {
        self.0.visibility()
    }
    fn is_hovered(&self) -> bool {
        self.0.is_hovered()
    }
    fn background_appearance(&self) -> WindowBackgroundAppearance {
        self.0.background_appearance()
    }
    fn set_title(&mut self, title: &str) {
        self.0.set_title(title)
    }
    fn set_background_appearance(&self, background_appearance: WindowBackgroundAppearance) {
        self.0.set_background_appearance(background_appearance)
    }
    fn minimize(&self) {
        self.0.minimize()
    }
    fn zoom(&self) {
        self.0.zoom()
    }
    fn toggle_fullscreen(&self) {
        self.0.toggle_fullscreen()
    }
    fn is_fullscreen(&self) -> bool {
        self.0.is_fullscreen()
    }
    fn frame_waker(&self) -> Option<Rc<dyn Fn()>> {
        self.0.frame_waker()
    }
    // The platform asks for a frame at every display refresh while the window
    // is visible. One that must only be presented is not rendered again.
    fn on_request_frame(&self, mut callback: Box<dyn FnMut(RequestFrameOptions)>) {
        let turning = self.1.clone();
        self.0.on_request_frame(Box::new(move |mut options| {
            turning.request(&mut options);
            callback(options)
        }))
    }
    fn on_input(&self, mut callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        let mut files = 0;
        self.0.on_input(Box::new(move |input| {
            let input = shrink_input(input);
            if let PlatformInput::FileDrop(FileDropEvent::Entered { paths, .. }) = &input {
                files = paths.paths().len();
            }
            let submit = matches!(input, PlatformInput::FileDrop(FileDropEvent::Submit { .. }));
            if let Some(pointer) = drop_pointer(&input) {
                callback(pointer);
            }
            let result = callback(input);
            // A drop nothing took is otherwise silent: say so, to tell it
            // from one that never reached the window.
            if submit && !result.default_prevented {
                tracing::warn!(
                    event = "file_drop_refused",
                    files,
                    "Nothing took the dropped files"
                );
            }
            result
        }))
    }
    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.0.on_active_status_change(callback)
    }
    fn on_visibility_change(&self, callback: Box<dyn FnMut(WindowVisibility)>) {
        self.0.on_visibility_change(callback)
    }
    fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.0.on_hover_status_change(callback)
    }
    fn on_resize(&self, mut callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.0.on_resize(Box::new(move |extent, scale| {
            callback(shrink_size(extent), scale * factor())
        }))
    }
    fn on_moved(&self, callback: Box<dyn FnMut()>) {
        self.0.on_moved(callback)
    }
    fn on_display_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.on_display_changed(callback)
    }
    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        self.0.on_should_close(callback)
    }
    fn on_hit_test_window_control(&self, callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
        self.0.on_hit_test_window_control(callback)
    }
    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.0.on_close(callback)
    }
    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.on_appearance_changed(callback)
    }
    fn on_button_layout_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.on_button_layout_changed(callback)
    }
    fn draw(&self, scene: &Scene) {
        self.1.draw(scene, |scene| self.0.draw(scene))
    }
    fn schedule_frame(&self) {
        self.0.schedule_frame()
    }
    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.0.sprite_atlas()
    }
    fn is_subpixel_rendering_supported(&self) -> bool {
        self.0.is_subpixel_rendering_supported()
    }
    fn get_title(&self) -> String {
        self.0.get_title()
    }
    fn tabbed_windows(&self) -> Option<Vec<SystemWindowTab>> {
        self.0.tabbed_windows()
    }
    fn tab_bar_visible(&self) -> bool {
        self.0.tab_bar_visible()
    }
    fn set_edited(&mut self, edited: bool) {
        self.0.set_edited(edited)
    }
    fn set_document_path(&self, path: Option<&Path>) {
        self.0.set_document_path(path)
    }
    fn toggle_simple_fullscreen(&self) {
        self.0.toggle_simple_fullscreen()
    }
    fn is_simple_fullscreen(&self) -> bool {
        self.0.is_simple_fullscreen()
    }
    #[cfg(target_os = "macos")]
    fn set_traffic_light_position(&self, position: Point<Pixels>) {
        self.0.set_traffic_light_position(grow_point(position))
    }
    fn show_character_palette(&self) {
        self.0.show_character_palette()
    }
    fn titlebar_double_click(&self, is_resizable: bool, is_minimizable: bool) {
        self.0.titlebar_double_click(is_resizable, is_minimizable)
    }
    fn on_move_tab_to_new_window(&self, callback: Box<dyn FnMut()>) {
        self.0.on_move_tab_to_new_window(callback)
    }
    fn on_merge_all_windows(&self, callback: Box<dyn FnMut()>) {
        self.0.on_merge_all_windows(callback)
    }
    fn on_select_previous_tab(&self, callback: Box<dyn FnMut()>) {
        self.0.on_select_previous_tab(callback)
    }
    fn on_select_next_tab(&self, callback: Box<dyn FnMut()>) {
        self.0.on_select_next_tab(callback)
    }
    fn on_toggle_tab_bar(&self, callback: Box<dyn FnMut()>) {
        self.0.on_toggle_tab_bar(callback)
    }
    fn merge_all_windows(&self) {
        self.0.merge_all_windows()
    }
    fn move_tab_to_new_window(&self) {
        self.0.move_tab_to_new_window()
    }
    fn toggle_window_tab_overview(&self) {
        self.0.toggle_window_tab_overview()
    }
    fn set_tabbing_identifier(&self, identifier: Option<String>) {
        self.0.set_tabbing_identifier(identifier)
    }
    fn native_window_state(&self) -> Option<Vec<u8>> {
        self.0.native_window_state()
    }
    fn restore_native_window_state(&self, state: &[u8]) {
        self.0.restore_native_window_state(state)
    }
    fn inner_window_bounds(&self) -> WindowBounds {
        map_window_bounds(self.0.inner_window_bounds(), shrink)
    }
    fn request_decorations(&self, decorations: WindowDecorations) {
        self.0.request_decorations(decorations)
    }
    fn show_window_menu(&self, position: Point<Pixels>) {
        self.0.show_window_menu(grow_point(position))
    }
    fn start_window_move(&self) {
        self.0.start_window_move()
    }
    fn can_start_external_drag(&self) -> bool {
        self.0.can_start_external_drag()
    }
    fn start_external_drag(&self, payload: &ExternalDragPayload) -> bool {
        self.0.start_external_drag(payload)
    }
    fn start_window_resize(&self, edge: ResizeEdge) {
        self.0.start_window_resize(edge)
    }
    fn set_exclusive_zone(&self, zone: Pixels) {
        self.0.set_exclusive_zone(zone * factor())
    }
    #[cfg(target_os = "linux")]
    fn set_exclusive_edge(&self, edge: gpui::layer_shell::Anchor) {
        self.0.set_exclusive_edge(edge)
    }
    fn set_input_region(&self, region: Option<&[Bounds<Pixels>]>) {
        let region = region.map(|region| region.iter().copied().map(grow).collect::<Vec<_>>());
        self.0.set_input_region(region.as_deref())
    }
    fn window_decorations(&self) -> Decorations {
        self.0.window_decorations()
    }
    fn set_app_id(&mut self, app_id: &str) {
        self.0.set_app_id(app_id)
    }
    fn map_window(&mut self) -> gpui::Result<()> {
        self.0.map_window()
    }
    fn window_controls(&self) -> WindowControls {
        self.0.window_controls()
    }
    fn set_client_inset(&self, inset: Pixels) {
        self.0.set_client_inset(inset * factor())
    }
    fn gpu_specs(&self) -> Option<GpuSpecs> {
        self.0.gpu_specs()
    }
    // GPUI takes these bounds from the input handler, which `input` converts.
    fn update_ime_position(&self, bounds: Bounds<Pixels>) {
        self.0.update_ime_position(bounds)
    }
    // Insets and the soft keyboard belong to mobile platforms.
    fn insets(&self) -> WindowInsets {
        self.0.insets()
    }
    fn on_insets_changed(&self, callback: Box<dyn FnMut(WindowInsets)>) {
        self.0.on_insets_changed(callback)
    }
    fn set_back_handler(&self, callback: Box<dyn FnMut()>) {
        self.0.set_back_handler(callback)
    }
    fn set_back_enabled(&self, enabled: bool) {
        self.0.set_back_enabled(enabled)
    }
    fn show_soft_keyboard(&self) {
        self.0.show_soft_keyboard()
    }
    fn hide_soft_keyboard(&self) {
        self.0.hide_soft_keyboard()
    }
    fn text_input_state_changed(&self, change: TextInputStateChange) {
        self.0.text_input_state_changed(change)
    }
    fn play_system_bell(&self) {
        self.0.play_system_bell()
    }
    fn a11y_init(&self, callbacks: gpui::A11yCallbacks) {
        self.0.a11y_init(callbacks)
    }
    fn a11y_tree_update(&self, tree_update: gpui::accesskit::TreeUpdate) {
        self.0.a11y_tree_update(tree_update)
    }
    fn a11y_update_window_bounds(&self) {
        self.0.a11y_update_window_bounds()
    }
}

/// A text input handler whose caret geometry the platform reads in its own
/// coordinates. Register every input handler through this.
pub fn input(handler: impl InputHandler) -> impl InputHandler {
    Input(handler, true)
}

/// As [`input`], for a handler whose held keys repeat instead of opening
/// macOS's accent menu, which needs text the handler can show.
pub fn repeating_input(handler: impl InputHandler) -> impl InputHandler {
    Input(handler, false)
}

/// A handler, and whether macOS may open its accent menu for a held key.
struct Input<H>(H, bool);

impl<H: InputHandler> InputHandler for Input<H> {
    fn selected_text_range(
        &mut self,
        ignore_disabled_input: bool,
        window: &mut gpui::Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        self.0
            .selected_text_range(ignore_disabled_input, window, cx)
    }
    fn marked_text_range(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut App,
    ) -> Option<Range<usize>> {
        self.0.marked_text_range(window, cx)
    }
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        window: &mut gpui::Window,
        cx: &mut App,
    ) -> Option<String> {
        self.0
            .text_for_range(range_utf16, adjusted_range, window, cx)
    }
    fn replace_text_in_range(
        &mut self,
        replacement_range: Option<Range<usize>>,
        text: &str,
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        self.0
            .replace_text_in_range(replacement_range, text, window, cx)
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        self.0
            .replace_and_mark_text_in_range(range_utf16, new_text, new_selected_range, window, cx)
    }
    fn unmark_text(&mut self, window: &mut gpui::Window, cx: &mut App) {
        self.0.unmark_text(window, cx)
    }
    fn paste(&mut self, item: ClipboardItem, window: &mut gpui::Window, cx: &mut App) {
        self.0.paste(item, window, cx)
    }
    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut gpui::Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.0.bounds_for_range(range_utf16, window, cx).map(grow)
    }
    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut gpui::Window,
        cx: &mut App,
    ) -> Option<usize> {
        self.0
            .character_index_for_point(shrink_point(point), window, cx)
    }
    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        self.0.set_selected_text_range(range_utf16, window, cx)
    }
    fn element_bounds(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.0.element_bounds(window, cx).map(grow)
    }
    fn text_length_utf16(&mut self, window: &mut gpui::Window, cx: &mut App) -> Option<usize> {
        self.0.text_length_utf16(window, cx)
    }
    fn apple_press_and_hold_enabled(&mut self) -> bool {
        self.1 && self.0.apple_press_and_hold_enabled()
    }
    fn accepts_text_input(&mut self, window: &mut gpui::Window, cx: &mut App) -> bool {
        self.0.accepts_text_input(window, cx)
    }
    fn text_input_editable_range(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut App,
    ) -> Option<Range<usize>> {
        self.0.text_input_editable_range(window, cx)
    }
    fn prefers_ime_for_printable_keys(&mut self, window: &mut gpui::Window, cx: &mut App) -> bool {
        self.0.prefers_ime_for_printable_keys(window, cx)
    }
    fn text_input_configuration(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut App,
    ) -> TextInputConfiguration {
        self.0.text_input_configuration(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{MouseDownEvent, ScrollWheelEvent, TouchEvent, TouchPhase, px};

    use super::*;

    #[test]
    fn xwayland_draws_at_the_compositors_scale_unless_a_scale_is_set() {
        let scale = |pairs: &[(&str, &str)], wsl: bool, xft: bool| {
            xwayland_scale_in(
                |name| {
                    pairs
                        .iter()
                        .find(|(key, _)| *key == name)
                        .map(|(_, value)| (*value).to_owned())
                },
                wsl,
                || xft,
            )
        };
        let wayland = ("WAYLAND_DISPLAY", "wayland-1");
        assert_eq!(
            scale(&[wayland, ("GDK_SCALE", "2")], false, false),
            Some(2.0)
        );
        assert_eq!(scale(&[wayland], false, false), Some(1.0));
        assert_eq!(
            scale(&[wayland, ("GDK_SCALE", "0.5")], false, false),
            Some(1.0)
        );
        assert_eq!(scale(&[("GDK_SCALE", "2")], false, false), None);
        assert_eq!(
            scale(&[wayland, ("GPUI_X11_SCALE_FACTOR", "1.5")], false, false),
            None
        );
        assert_eq!(scale(&[wayland, ("GDK_SCALE", "2")], true, false), None);
        assert_eq!(scale(&[wayland, ("GDK_SCALE", "2")], false, true), None);
    }

    #[test]
    fn shrink_input_scales_pointer_scroll_pixels_vs_lines_and_touch_coordinates() {
        set(200);

        let down = shrink_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(100.0), px(200.0)),
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        assert!(matches!(
            down,
            PlatformInput::MouseDown(e) if e.position == point(px(50.0), px(100.0))
        ));

        // ScrollWheel Pixels scales both position and pixel delta.
        let wheel_px = shrink_input(PlatformInput::ScrollWheel(ScrollWheelEvent {
            position: point(px(40.0), px(60.0)),
            delta: ScrollDelta::Pixels(point(px(20.0), px(-10.0))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
        }));
        assert!(matches!(
            wheel_px,
            PlatformInput::ScrollWheel(e)
                if e.position == point(px(20.0), px(30.0))
                    && matches!(e.delta, ScrollDelta::Pixels(d) if d == point(px(10.0), px(-5.0)))
        ));

        // ScrollWheel Lines scales position only, preserving line count delta.
        let wheel_lines = shrink_input(PlatformInput::ScrollWheel(ScrollWheelEvent {
            position: point(px(40.0), px(60.0)),
            delta: ScrollDelta::Lines(point(1.0, -3.0)),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
        }));
        assert!(matches!(
            wheel_lines,
            PlatformInput::ScrollWheel(e)
                if e.position == point(px(20.0), px(30.0))
                    && matches!(e.delta, ScrollDelta::Lines(d) if d == point(1.0, -3.0))
        ));

        let touch = shrink_input(PlatformInput::Touch(TouchEvent {
            id: gpui::TouchId(1),
            phase: TouchPhase::Moved,
            position: point(px(90.0), px(30.0)),
            predicted_position: Some(point(px(100.0), px(50.0))),
            force: None,
        }));
        assert!(matches!(
            touch,
            PlatformInput::Touch(e)
                if e.position == point(px(45.0), px(15.0))
                    && e.predicted_position == Some(point(px(50.0), px(25.0)))
        ));
    }

    #[test]
    fn drop_pointer_synthesizes_left_move_for_entered_and_submit_only() {
        let entered = PlatformInput::FileDrop(FileDropEvent::Entered {
            position: point(px(12.0), px(34.0)),
            paths: gpui::ExternalPaths::default(),
        });
        assert!(matches!(
            drop_pointer(&entered),
            Some(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                ..
            })) if position == point(px(12.0), px(34.0))
        ));

        let submit = PlatformInput::FileDrop(FileDropEvent::Submit {
            position: point(px(56.0), px(78.0)),
        });
        assert!(matches!(
            drop_pointer(&submit),
            Some(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                ..
            })) if position == point(px(56.0), px(78.0))
        ));

        let pending = PlatformInput::FileDrop(FileDropEvent::Pending {
            position: point(px(12.0), px(34.0)),
        });
        assert!(drop_pointer(&pending).is_none());

        let non_drop = PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(1.0), px(2.0)),
            pressed_button: None,
            modifiers: Modifiers::default(),
        });
        assert!(drop_pointer(&non_drop).is_none());
    }
}
