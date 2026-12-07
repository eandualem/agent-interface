//! Native preferences, saved as `agent-interface/settings.toml` in the user's
//! configuration directory. A missing or invalid file leaves the defaults.

use std::{
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

/// Terminal text sizes the settings accept, in points.
pub const FONT_SIZES: std::ops::RangeInclusive<u32> = 9..=24;
static FONT_SIZE: AtomicU32 = AtomicU32::new(0);
/// Navigation panel widths the settings accept, from the design tokens.
fn sidebar_widths() -> std::ops::RangeInclusive<u32> {
    sidebar_widths_in(&super::design::tokens().size)
}
fn sidebar_widths_in(size: &super::design::Size) -> std::ops::RangeInclusive<u32> {
    size.panel_min as u32..=size.panel_max as u32
}
/// The dragged panel width, or zero for the design's default width.
static SIDEBAR_WIDTH: AtomicU32 = AtomicU32::new(0);
/// Conversation panel widths the settings accept, from the design's minimum.
fn conversation_widths() -> std::ops::RangeInclusive<u32> {
    conversation_widths_in(&super::design::tokens().size)
}
fn conversation_widths_in(size: &super::design::Size) -> std::ops::RangeInclusive<u32> {
    size.conversation_width as u32..=super::design::CONVERSATION_WIDTH_MAX
}
/// The dragged conversation width, or zero for a share of the reader.
static CONVERSATION_WIDTH: AtomicU32 = AtomicU32::new(0);

/// Whether panes show their header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaneHeaders {
    #[default]
    Always,
    Hover,
    Off,
}

impl PaneHeaders {
    pub const ALL: [(Self, &'static str, &'static str); 3] = [
        (Self::Always, "always", "Always"),
        (Self::Hover, "hover", "On hover"),
        (Self::Off, "off", "Off"),
    ];

    fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(mode, ..)| *mode == self)
            .map_or("always", |(_, name, _)| name)
    }
}

static PANE_HEADERS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static INTRO_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SETUP_DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SETUP_PROFILE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static SETUP_REQUEST: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static SETUP_IDENTITY: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);
static PEER_LISTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
static TERMS: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);
/// At most this many minimised peer lists are kept, so the file stays small.
/// They are kept in the order they were minimised, so the oldest gives way.
const MAX_PEER_LISTS: usize = 512;

/// How panes show their header now.
pub fn pane_headers() -> PaneHeaders {
    match PANE_HEADERS.load(Ordering::Relaxed) {
        1 => PaneHeaders::Hover,
        2 => PaneHeaders::Off,
        _ => PaneHeaders::Always,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Persistent, explicit local diagnostic verbosity.
    pub logging: crate::diagnostics::Level,
    /// The theme's id: `dark`, `light`, a bundled theme or one of the
    /// person's own (see `themes`).
    pub theme: String,
    pub font_size: f32,
    /// The interface size in percent, one of [`super::zoom::SIZES`].
    pub interface_size: u32,
    pub shortcuts: super::shortcuts::Bindings,
    /// The navigation panel's width in pixels, when it was dragged.
    pub sidebar_width: Option<u32>,
    /// The conversation panel's width in pixels, when it was dragged.
    pub conversation_width: Option<u32>,
    pub pane_headers: PaneHeaders,
    /// The first-run introduction has played.
    pub intro_seen: bool,
    /// First-run setup was finished.
    pub setup_done: bool,
    /// The first profile first run made, until its guide starts.
    pub setup_profile: Option<String>,
    /// The request that makes first run's profile, until it is made.
    pub setup_request: Option<String>,
    /// The Git name and email typed for that request, set once it is made.
    pub setup_identity: Option<(String, String)>,
    /// The workspaces whose Connections peer list was minimised, each by
    /// its profile and workspace (see `views::connections`).
    pub minimised_peer_lists: Vec<String>,
    /// The Terms of Service and Privacy Policy version accepted, and when,
    /// in RFC 3339 (see `terms`).
    pub terms: Option<(String, String)>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            logging: crate::diagnostics::Level::Warnings,
            theme: "dark".into(),
            font_size: super::design::tokens().font.terminal_size,
            interface_size: 100,
            shortcuts: super::shortcuts::Bindings::default(),
            sidebar_width: None,
            conversation_width: None,
            pane_headers: PaneHeaders::Always,
            intro_seen: false,
            setup_done: false,
            setup_profile: None,
            setup_request: None,
            setup_identity: None,
            minimised_peer_lists: Vec::new(),
            terms: None,
        }
    }
}

impl Settings {
    /// Read a settings file's text. Unknown keys are ignored; invalid values
    /// keep their defaults.
    pub fn parse(text: &str) -> Self {
        Self::parse_with_theme_size(text, |theme| {
            super::themes::resolve(theme)
                .unwrap_or_else(|_| super::design::builtin(false).clone())
                .size
        })
    }

    fn parse_with_theme_size(
        text: &str,
        mut resolve_size: impl FnMut(&str) -> super::design::Size,
    ) -> Self {
        let mut settings = Self::default();
        let Ok(table) = text.parse::<toml::Table>() else {
            return settings;
        };
        if let Some(value) = table.get("logging").and_then(toml::Value::as_str)
            && let Some((level, ..)) = crate::diagnostics::Level::ALL
                .iter()
                .find(|(_, name, _)| *name == value)
        {
            settings.logging = *level;
        }
        if let Some(theme) = table.get("theme").and_then(toml::Value::as_str)
            && super::themes::valid_id(theme)
        {
            settings.theme = theme.to_owned();
        }
        if let Some(size) = table.get("font_size").and_then(toml::Value::as_integer)
            && u32::try_from(size).is_ok_and(|size| FONT_SIZES.contains(&size))
        {
            settings.font_size = size as f32;
        }
        if let Some(size) = table
            .get("interface_size")
            .and_then(toml::Value::as_integer)
            && let Ok(size) = u32::try_from(size)
            && super::zoom::SIZES.contains(&size)
        {
            settings.interface_size = size;
        }
        // Only resolve the theme when a saved width candidate actually needs
        // range checking, avoiding filesystem/TOML theme loads on startup.
        let sidebar = table
            .get("sidebar_width")
            .and_then(toml::Value::as_integer)
            .and_then(|width| u32::try_from(width).ok());
        let conversation = table
            .get("conversation_width")
            .and_then(toml::Value::as_integer)
            .and_then(|width| u32::try_from(width).ok());
        if sidebar.is_some() || conversation.is_some() {
            let size = resolve_size(&settings.theme);
            if let Some(width) = sidebar
                && sidebar_widths_in(&size).contains(&width)
            {
                settings.sidebar_width = Some(width);
            }
            if let Some(width) = conversation
                && conversation_widths_in(&size).contains(&width)
            {
                settings.conversation_width = Some(width);
            }
        }
        if let Some(mode) = table.get("pane_headers").and_then(toml::Value::as_str)
            && let Some((mode, ..)) = PaneHeaders::ALL.iter().find(|(_, name, _)| *name == mode)
        {
            settings.pane_headers = *mode;
        }
        if let Some(setup) = table.get("setup").and_then(toml::Value::as_table) {
            let flag = |key| setup.get(key).and_then(toml::Value::as_bool) == Some(true);
            settings.intro_seen = flag("intro_seen");
            settings.setup_done = flag("done");
            let id = |key| {
                setup
                    .get(key)
                    .and_then(toml::Value::as_str)
                    .filter(|id| {
                        !id.is_empty()
                            && id.len() <= 128
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    })
                    .map(str::to_owned)
            };
            settings.setup_profile = id("profile");
            settings.setup_request = id("request");
            let text = |key| {
                setup
                    .get(key)
                    .and_then(toml::Value::as_str)
                    // One may be empty: the form accepts a name or an email alone.
                    .filter(|value| value.len() <= 1024)
                    .map(str::to_owned)
            };
            settings.setup_identity = text("git_name").zip(text("git_email"));
        }
        if let Some(lists) = table
            .get("connections")
            .and_then(|connections| connections.get("minimised"))
            .and_then(toml::Value::as_array)
        {
            let mut keys: Vec<String> = lists
                .iter()
                .filter_map(toml::Value::as_str)
                .filter(|key| {
                    !key.is_empty() && key.len() <= 256 && !key.chars().any(char::is_control)
                })
                .map(str::to_owned)
                .collect();
            // The newest are last: a repeated key counts where it was last
            // listed, and an over-long list keeps the newest.
            let mut seen = std::collections::HashSet::new();
            keys.reverse();
            keys.retain(|key| seen.insert(key.clone()));
            keys.reverse();
            keys.drain(..keys.len().saturating_sub(MAX_PEER_LISTS));
            settings.minimised_peer_lists = keys;
        }
        if let Some(terms) = table.get("terms").and_then(toml::Value::as_table) {
            let text = |key| {
                terms
                    .get(key)
                    .and_then(toml::Value::as_str)
                    .filter(|value| {
                        !value.is_empty()
                            && value.len() <= 64
                            && !value.chars().any(char::is_control)
                    })
                    .map(str::to_owned)
            };
            settings.terms = text("version").zip(text("accepted_at"));
        }
        if let Some(shortcuts) = table.get("shortcuts").and_then(toml::Value::as_table) {
            settings.shortcuts = super::shortcuts::Bindings::from_entries(
                shortcuts
                    .iter()
                    .filter_map(|(id, value)| Some((id.as_str(), value.as_str()?))),
            );
        }
        settings
    }

    pub fn to_toml(&self) -> String {
        let mut text = format!(
            "theme = {}\nfont_size = {}\n",
            toml::Value::String(self.theme.clone()),
            self.font_size as u32
        );
        text.push_str(&format!("logging = \"{}\"\n", self.logging.name()));
        if self.interface_size != 100 {
            text.push_str(&format!("interface_size = {}\n", self.interface_size));
        }
        if self.pane_headers != PaneHeaders::Always {
            text.push_str(&format!(
                "pane_headers = \"{}\"\n",
                self.pane_headers.name()
            ));
        }
        if let Some(width) = self.sidebar_width {
            text.push_str(&format!("sidebar_width = {width}\n"));
        }
        if let Some(width) = self.conversation_width {
            text.push_str(&format!("conversation_width = {width}\n"));
        }
        if self.intro_seen
            || self.setup_done
            || self.setup_profile.is_some()
            || self.setup_request.is_some()
            || self.setup_identity.is_some()
        {
            text.push_str(&format!(
                "\n[setup]\nintro_seen = {}\ndone = {}\n",
                self.intro_seen, self.setup_done
            ));
            if let Some(profile) = &self.setup_profile {
                text.push_str(&format!(
                    "profile = {}\n",
                    toml::Value::String(profile.clone())
                ));
            }
            if let Some(request) = &self.setup_request {
                text.push_str(&format!(
                    "request = {}\n",
                    toml::Value::String(request.clone())
                ));
            }
            if let Some((name, email)) = &self.setup_identity {
                text.push_str(&format!(
                    "git_name = {}\ngit_email = {}\n",
                    toml::Value::String(name.clone()),
                    toml::Value::String(email.clone())
                ));
            }
        }
        if !self.minimised_peer_lists.is_empty() {
            let keys = self
                .minimised_peer_lists
                .iter()
                .map(|key| toml::Value::String(key.clone()).to_string())
                .collect::<Vec<_>>()
                .join(", ");
            text.push_str(&format!("\n[connections]\nminimised = [{keys}]\n"));
        }
        if let Some((version, at)) = &self.terms {
            text.push_str(&format!(
                "\n[terms]\nversion = {}\naccepted_at = {}\n",
                toml::Value::String(version.clone()),
                toml::Value::String(at.clone())
            ));
        }
        let changed = self.shortcuts.changed();
        if !changed.is_empty() {
            text.push_str("\n[shortcuts]\n");
            for (id, chord) in changed {
                text.push_str(&format!("{id} = {}\n", toml::Value::String(chord)));
            }
        }
        text
    }

    /// Make these the settings every window draws with.
    pub fn apply(&self) {
        crate::diagnostics::set_level(self.logging);
        super::themes::apply(&self.theme);
        PANE_HEADERS.store(self.pane_headers as u8, Ordering::Relaxed);
        FONT_SIZE.store(self.font_size.to_bits(), Ordering::Relaxed);
        super::zoom::set(self.interface_size);
        super::shortcuts::set(self.shortcuts.clone());
        SIDEBAR_WIDTH.store(self.sidebar_width.unwrap_or(0), Ordering::Relaxed);
        CONVERSATION_WIDTH.store(self.conversation_width.unwrap_or(0), Ordering::Relaxed);
        INTRO_SEEN.store(self.intro_seen, Ordering::Relaxed);
        SETUP_DONE.store(self.setup_done, Ordering::Relaxed);
        *SETUP_PROFILE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = self.setup_profile.clone();
        *SETUP_REQUEST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = self.setup_request.clone();
        *SETUP_IDENTITY
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = self.setup_identity.clone();
        *PEER_LISTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = self.minimised_peer_lists.clone();
        *TERMS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = self.terms.clone();
    }

    /// The settings windows are drawing with now.
    pub fn current() -> Self {
        Self {
            logging: crate::diagnostics::level(),
            theme: super::themes::current(),
            font_size: font_size(),
            interface_size: (super::zoom::factor() * 100.0).round() as u32,
            shortcuts: super::shortcuts::current(),
            sidebar_width: sidebar_width(),
            conversation_width: conversation_width(),
            pane_headers: pane_headers(),
            intro_seen: INTRO_SEEN.load(Ordering::Relaxed),
            setup_done: SETUP_DONE.load(Ordering::Relaxed),
            setup_profile: SETUP_PROFILE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            setup_request: SETUP_REQUEST
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            setup_identity: SETUP_IDENTITY
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            minimised_peer_lists: PEER_LISTS
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            terms: TERMS
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
        }
    }
}

/// Whether the Connections peer list saved as `key` is minimised.
pub fn peer_list_minimised(key: &str) -> bool {
    PEER_LISTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .any(|saved| saved == key)
}

/// Remember whether the peer list `key` is minimised, without saving it.
/// When the list is full, the one minimised longest ago gives way.
pub fn set_peer_list_minimised(key: &str, minimised: bool) {
    let mut keys = PEER_LISTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    keys.retain(|saved| saved != key);
    if minimised {
        if keys.len() >= MAX_PEER_LISTS {
            keys.remove(0);
        }
        keys.push(key.to_owned());
    }
}

/// Forget the minimised peer lists of the workspace `workspace`, and say
/// whether any went. A key is `profile/workspace`, or the workspace alone.
pub fn forget_peer_list_of(workspace: &str) -> bool {
    let mut keys = PEER_LISTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let before = keys.len();
    keys.retain(|key| key.rsplit_once('/').map_or(key.as_str(), |(_, id)| id) != workspace);
    keys.len() != before
}

/// The dragged navigation panel width in pixels, if any.
pub fn sidebar_width() -> Option<u32> {
    Some(SIDEBAR_WIDTH.load(Ordering::Relaxed)).filter(|width| *width > 0)
}

/// Use a dragged panel width now, without saving it.
pub fn set_sidebar_width(width: u32) {
    SIDEBAR_WIDTH.store(
        width.clamp(*sidebar_widths().start(), *sidebar_widths().end()),
        Ordering::Relaxed,
    );
}

/// The dragged conversation panel width in pixels, if any.
pub fn conversation_width() -> Option<u32> {
    Some(CONVERSATION_WIDTH.load(Ordering::Relaxed)).filter(|width| *width > 0)
}

/// Use a dragged conversation width now, without saving it.
pub fn set_conversation_width(width: u32) {
    CONVERSATION_WIDTH.store(
        width.clamp(*conversation_widths().start(), *conversation_widths().end()),
        Ordering::Relaxed,
    );
}

/// The terminal text size, in points: the saved size, else the design's.
pub fn font_size() -> f32 {
    match FONT_SIZE.load(Ordering::Relaxed) {
        0 => super::design::tokens().font.terminal_size,
        bits => f32::from_bits(bits),
    }
}

/// `$XDG_CONFIG_HOME/agent-interface/settings.toml`, else under `~/.config`.
/// Unit tests use a folder of their own under the temporary directory, so a
/// test that saves the current settings never replaces the person's file.
pub fn path() -> Option<PathBuf> {
    if cfg!(test) {
        // A new private folder per test process, so no run reads another's files.
        static TESTS: std::sync::LazyLock<Option<PathBuf>> = std::sync::LazyLock::new(|| {
            tempfile::Builder::new()
                .prefix("agent-interface-tests-")
                .tempdir()
                .ok()
                .map(tempfile::TempDir::keep)
        });
        return TESTS
            .as_ref()
            .map(|tests| tests.join("agent-interface/settings.toml"));
    }
    path_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
        || crate::library::location::user_home(None),
    )
}

/// The settings path from these variables; the account's home directory is
/// used only when HOME is unset, as the library lookup does.
fn path_from(
    xdg: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
    account: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    let config = match xdg.filter(|path| !path.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => home
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .or_else(account)?
            .join(".config"),
    };
    Some(config.join("agent-interface/settings.toml"))
}

/// Read the saved settings, or the defaults.
pub fn load() -> Settings {
    let Some(path) = path() else {
        return Settings::default();
    };
    load_preferences(&path)
}

pub(super) fn load_preferences(path: &Path) -> Settings {
    let loaded = load_from(path);
    set_source(
        path,
        loaded
            .is_ok()
            .then(|| std::fs::canonicalize(path).ok())
            .flatten(),
    );
    let mut settings = loaded.unwrap_or_default();
    if !super::terms::accepted(&settings)
        && let Some(receipt) = super::earlier_folders::acceptance(path)
        && receipt.0 == super::terms::VERSION
    {
        settings.terms = Some(receipt);
    }
    settings
}

const MAX_SETTINGS_BYTES: usize = 64 * 1024;

/// For each settings path loaded, the file its settings in memory came
/// from: its canonical path, every symlink in it resolved, at the last load
/// or save, or `None` when the last load read no settings (no file was
/// there, as a settings symlink whose target is missing gives, or it could
/// not be read), so they are the defaults.
static SOURCES: std::sync::Mutex<Vec<(PathBuf, Option<PathBuf>)>> =
    std::sync::Mutex::new(Vec::new());

fn set_source(path: &Path, source: Option<PathBuf>) {
    let mut sources = SOURCES.lock().unwrap_or_else(|error| error.into_inner());
    sources.retain(|(known, _)| known != path);
    sources.push((path.to_owned(), source));
}

/// Whether the settings in memory for `path` were loaded, but not from the
/// file at `destination`.
fn not_loaded_from(path: &Path, destination: &Path) -> bool {
    SOURCES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .find(|(known, _)| known == path)
        .is_some_and(|(_, source)| {
            source.is_none() || *source != std::fs::canonicalize(destination).ok()
        })
}

/// Why reading a bounded regular text file failed.
pub(super) enum RegularFileError {
    Io(io::Error),
    NotRegular,
    TooLarge,
}

/// Open `path` non-blocking (following ordinary symlinks), verify it is a
/// regular file, and read at most `limit` UTF-8 bytes.
pub(super) fn read_regular_text(path: &Path, limit: u64) -> Result<String, RegularFileError> {
    // Check the opened handle so a special file or a replaced symlink cannot
    // leave startup waiting for a writer. Ordinary dotfile symlinks still work.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(RegularFileError::Io)?;
    if !file.metadata().map_err(RegularFileError::Io)?.is_file() {
        return Err(RegularFileError::NotRegular);
    }
    let mut text = String::new();
    file.take(limit + 1)
        .read_to_string(&mut text)
        .map_err(RegularFileError::Io)?;
    if text.len() as u64 > limit {
        return Err(RegularFileError::TooLarge);
    }
    Ok(text)
}

fn load_from(path: &Path) -> io::Result<Settings> {
    let text = read_regular_text(path, MAX_SETTINGS_BYTES as u64).map_err(|error| match error {
        RegularFileError::Io(error) => error,
        RegularFileError::NotRegular => io::Error::other("settings is not a regular file"),
        RegularFileError::TooLarge => io::Error::other("settings exceeds 64 KiB"),
    })?;
    // A file that isn't TOML at all loads as the defaults; report it, so a
    // save keeps it rather than replacing it.
    if text.parse::<toml::Table>().is_err() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "settings is not valid TOML",
        ));
    }
    Ok(Settings::parse(&text))
}

static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PENDING: AtomicU32 = AtomicU32::new(0);
static WRITTEN: std::sync::Mutex<u64> = std::sync::Mutex::new(0);

/// Save these settings on a background thread, so slow storage never blocks
/// the windows. Saves run one at a time and an older one never replaces a
/// newer one. `done` receives the outcome.
pub fn save_in_background(settings: Settings, done: impl FnOnce(io::Result<()>) + Send + 'static) {
    spawn_save(settings, done, |task| {
        std::thread::Builder::new().spawn(task).map(|_| ())
    });
}

fn spawn_save(
    settings: Settings,
    done: impl FnOnce(io::Result<()>) + Send + 'static,
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<()>,
) {
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    PENDING.fetch_add(1, Ordering::SeqCst);
    // Capturing the guard also balances accounting if spawning drops the task.
    let pending = Pending;
    let done = std::sync::Arc::new(std::sync::Mutex::new(Some(done)));
    let callback = std::sync::Arc::clone(&done);
    let result = spawn(Box::new(move || {
        let _pending = pending;
        let done = callback.lock().unwrap().take().unwrap();
        let mut written = WRITTEN.lock().unwrap_or_else(|error| error.into_inner());
        if *written > generation {
            return done(Ok(()));
        }
        let result = path()
            .ok_or_else(|| io::Error::other("no home directory"))
            .and_then(|path| save(&settings, &path));
        if result.is_ok() {
            *written = generation;
            tracing::debug!(event = "settings_saved", generation, "Settings saved");
        } else if let Err(error) = &result {
            tracing::warn!(event = "settings_save_failed", generation, error_kind = ?error.kind(), os_error = error.raw_os_error(), "Settings save failed");
        }
        done(result);
    }));
    if let Err(error) = result {
        let done = done.lock().unwrap().take().unwrap();
        done(Err(error));
    }
}

struct Pending;

impl Drop for Pending {
    fn drop(&mut self) {
        PENDING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Before the process exits, let background saves finish, waiting at most
/// `limit`; a detached save thread would otherwise end mid-write.
pub fn finish_saves(limit: std::time::Duration) {
    let deadline = std::time::Instant::now() + limit;
    while PENDING.load(Ordering::SeqCst) > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Save atomically: write a sibling file, then rename it over the old one.
pub fn save(settings: &Settings, path: &Path) -> io::Result<()> {
    save_with(settings, path, &|_| {})
}

/// As [`save`], calling `before_publish` with the file to be replaced once
/// it has been checked.
fn save_with(settings: &Settings, path: &Path, before_publish: &dyn Fn(&Path)) -> io::Result<()> {
    match save_once(settings, path, before_publish) {
        // A file appeared where none was while this save ran: it was never
        // loaded, so the next attempt keeps it.
        Err(error) if error.get_ref().is_some_and(|inner| inner.is::<Appeared>()) => {
            set_source(path, None);
            save_once(settings, path, before_publish)
        }
        saved => saved,
    }
}

/// A file appeared where a save found none.
#[derive(Debug)]
struct Appeared;

impl std::fmt::Display for Appeared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a settings file appeared while saving")
    }
}

impl std::error::Error for Appeared {}

fn save_once(settings: &Settings, path: &Path, before_publish: &dyn Fn(&Path)) -> io::Result<()> {
    let original = path;
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("settings path has no directory"))?;
    std::fs::create_dir_all(directory)?;
    // A symlinked settings file, as dotfile managers make, is saved where the
    // link leads, so the link stays, even while its target is missing. A
    // chain of links the system will not open, a target whose folder is
    // missing, or one that is not a file, fails the save.
    if let Err(error) = std::fs::metadata(path)
        && error.raw_os_error() == Some(libc::ELOOP)
    {
        return Err(error);
    }
    let path = &link_target(path)?;
    if path != original && path.symlink_metadata().is_ok_and(|info| !info.is_file()) {
        return Err(io::Error::other(
            "the settings symlink leads to something other than a file",
        ));
    }
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("settings path has no directory"))?;
    // Each save writes its own new file, so concurrent saves from other
    // processes never share or truncate one another's temporary file.
    static SAVES: AtomicU32 = AtomicU32::new(0);
    let save = SAVES.fetch_add(1, Ordering::Relaxed);
    let temporary = directory.join(format!(".settings.toml.{}.{save}.new", std::process::id()));
    // A file that is there but can't be read was never loaded: the settings
    // being saved are the defaults, not the person's. Keep it under another
    // name as well; a directory there is left alone, and the save fails.
    let kept_as = |why: &str| {
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        Some(directory.join(format!(
            "settings.toml.{why}-{seconds}-{}-{save}",
            std::process::id()
        )))
    };
    let found = load_from(path);
    let missing = matches!(&found, Err(error) if error.kind() == io::ErrorKind::NotFound);
    let kept = match found {
        Err(error)
            if error.kind() != io::ErrorKind::NotFound
                && !path.symlink_metadata().is_ok_and(|info| info.is_dir()) =>
        {
            kept_as("unreadable")
        }
        // A file the settings in memory were not read from, as when a
        // missing symlink target returns, a broken file is mended or the
        // link is pointed elsewhere, was never loaded either.
        Ok(_) if not_loaded_from(original, path) => kept_as("unloaded"),
        _ => None,
    };
    before_publish(path);
    let saved = save_to_temporary(settings, path, &temporary, kept.as_deref(), !missing);
    if saved.is_ok() {
        set_source(original, std::fs::canonicalize(path).ok());
    }
    saved
}

/// The path a chain of symlinks at `path` leads to, whether or not anything
/// is there; `path` itself when it is not a symlink.
fn link_target(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    // The caller has checked that the system follows the chain, which
    // leaves fewer links than this.
    for _ in 0..64 {
        match std::fs::read_link(&path) {
            // A relative target is relative to the link's own folder.
            Ok(target) => path = path.parent().unwrap_or(Path::new("")).join(target),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
                ) =>
            {
                return Ok(path);
            }
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("settings symlinks loop"))
}

/// Write `temporary`, link the file at `path` as `kept` when it is to be
/// kept, then rename `temporary` over `path`: the file at `path` stays in
/// place until its replacement is ready.
fn save_to_temporary(
    settings: &Settings,
    path: &Path,
    temporary: &Path,
    kept: Option<&Path>,
    replace: bool,
) -> io::Result<()> {
    // Owner-only: it can hold a Git name and email typed during setup.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(temporary)?;
    let written = file
        .write_all(settings.to_toml().as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| match kept {
            None if replace => std::fs::rename(temporary, path),
            None => publish_new(temporary, path),
            Some(kept) => replace_keeping(path, temporary, kept),
        });
    if written.is_err() {
        let _ = std::fs::remove_file(temporary);
    } else if kept.is_some() {
        tracing::warn!(
            event = "settings_kept",
            "Settings that were never loaded kept beside the new ones"
        );
    }
    written
}

/// Rename `temporary` to `path`, where no file was: if one has appeared
/// since, it stays and this fails with `AlreadyExists`. Where the system
/// cannot rename without replacing, it renames as any save does.
fn publish_new(temporary: &Path, path: &Path) -> io::Result<()> {
    let cwd = rustix::fs::CWD;
    match rustix::fs::renameat_with(
        cwd,
        temporary,
        cwd,
        path,
        rustix::fs::RenameFlags::NOREPLACE,
    ) {
        Ok(()) => Ok(()),
        Err(rustix::io::Errno::EXIST) => {
            Err(io::Error::new(io::ErrorKind::AlreadyExists, Appeared))
        }
        Err(error)
            if [
                rustix::io::Errno::INVAL,
                rustix::io::Errno::NOSYS,
                rustix::io::Errno::NOTSUP,
            ]
            .contains(&error) =>
        {
            std::fs::rename(temporary, path)
        }
        Err(error) => Err(error.into()),
    }
}

/// Rename `temporary` over `path`, keeping the file at `path` as `kept`.
fn replace_keeping(path: &Path, temporary: &Path, kept: &Path) -> io::Result<()> {
    replace_keeping_with(path, temporary, kept, |path, kept| {
        std::fs::hard_link(path, kept)
    })
}

/// As [`replace_keeping`], linking `kept` with `link`.
fn replace_keeping_with(
    path: &Path,
    temporary: &Path,
    kept: &Path,
    link: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    match link(path, kept) {
        Ok(()) => std::fs::rename(temporary, path).inspect_err(|_| {
            let _ = std::fs::remove_file(kept);
        }),
        // Linux refuses to link a file this account can neither read nor
        // write, and some filesystems have no hard links: swap the two in one
        // step instead, so the settings path is never empty. Where swapping
        // isn't supported either, the save fails and the file stays.
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
            ) =>
        {
            // A swap would move a directory too, which linking refuses.
            if path.symlink_metadata().is_ok_and(|info| info.is_dir()) {
                return Err(error);
            }
            let cwd = rustix::fs::CWD;
            rustix::fs::renameat_with(
                cwd,
                temporary,
                cwd,
                path,
                rustix::fs::RenameFlags::EXCHANGE,
            )?;
            // `temporary` now holds the original. Should naming it fail, it
            // stays under that name: nothing may remove it now.
            if let Err(error) = std::fs::rename(temporary, kept) {
                tracing::warn!(event = "settings_kept_not_renamed", error_kind = ?error.kind(), "Settings that were never loaded kept under the save's temporary name");
            }
            Ok(())
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_never_save_over_the_persons_settings() {
        let settings = path().unwrap();
        assert!(settings.starts_with(std::env::temp_dir()));
        // The themes folder sits beside the settings file, as seen.json does.
        assert!(
            super::super::themes::dir()
                .unwrap()
                .starts_with(settings.parent().unwrap())
        );
    }

    #[test]
    fn diagnostic_levels_are_explicit_and_survive_normal_settings_load() {
        assert_eq!(
            Settings::parse("").logging,
            crate::diagnostics::Level::Warnings
        );
        assert_eq!(
            Settings::parse("logging = 'invalid'").logging,
            crate::diagnostics::Level::Warnings
        );
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        for (level, ..) in crate::diagnostics::Level::ALL {
            let settings = Settings {
                logging: level,
                ..Settings::default()
            };
            save(&settings, &path).unwrap();
            assert_eq!(load_from(&path).unwrap(), settings);
        }
    }

    #[test]
    fn save_keeps_a_settings_file_it_could_not_read() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let unreadable = "#".repeat(MAX_SETTINGS_BYTES + 1);
        std::fs::write(&path, &unreadable).unwrap();
        save(&Settings::default(), &path).unwrap();
        assert_eq!(load_from(&path).unwrap(), Settings::default());
        let kept: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|entry| entry != &path)
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), unreadable);
        // A readable file is replaced as before, with nothing kept beside it.
        save(&Settings::default(), &path).unwrap();
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 2);
        // A failed save leaves the unreadable file where it was.
        std::fs::write(&path, &unreadable).unwrap();
        let temporary = directory.path().join("temporary");
        std::fs::write(&temporary, "other save").unwrap();
        let kept = directory.path().join("kept");
        assert!(
            save_to_temporary(&Settings::default(), &path, &temporary, Some(&kept), true).is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), unreadable);
        assert!(!kept.exists());
        // A directory at the settings path is neither kept nor replaced.
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.toml");
        std::fs::create_dir(&path).unwrap();
        assert!(save(&Settings::default(), &path).is_err());
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn save_keeps_a_settings_file_that_is_not_toml() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        std::fs::write(&path, "theme = [").unwrap();
        assert_eq!(
            load_from(&path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        save(&Settings::default(), &path).unwrap();
        assert_eq!(load_from(&path).unwrap(), Settings::default());
        let kept: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|entry| entry != &path)
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), "theme = [");
    }

    #[test]
    fn save_writes_through_a_settings_symlink_and_keeps_it() {
        let directory = tempfile::tempdir().unwrap();
        let dotfiles = directory.path().join("dotfiles");
        std::fs::create_dir(&dotfiles).unwrap();
        let target = dotfiles.join("settings.toml");
        let path = directory.path().join("settings.toml");
        // A relative link, through a second link.
        std::os::unix::fs::symlink("middle.toml", &path).unwrap();
        std::os::unix::fs::symlink(&target, directory.path().join("middle.toml")).unwrap();
        let settings = Settings {
            logging: crate::diagnostics::Level::Debug,
            ..Settings::default()
        };
        // A missing target is created, so the link works again.
        save(&settings, &path).unwrap();
        assert!(path.symlink_metadata().unwrap().is_symlink());
        assert_eq!(load_from(&target).unwrap(), settings);
        save(&Settings::default(), &path).unwrap();
        assert!(path.symlink_metadata().unwrap().is_symlink());
        assert_eq!(load_from(&target).unwrap(), Settings::default());
        assert_eq!(std::fs::read_dir(&dotfiles).unwrap().count(), 1);
        // With the target's folder gone, the save fails and the link stays.
        std::fs::remove_dir_all(&dotfiles).unwrap();
        assert!(save(&settings, &path).is_err());
        assert!(path.symlink_metadata().unwrap().is_symlink());
        assert!(!dotfiles.exists());
        // A target that is not a file is left alone.
        std::fs::create_dir(&dotfiles).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&target)
                .status()
                .unwrap()
                .success()
        );
        assert!(save(&settings, &path).is_err());
        assert!(!target.symlink_metadata().unwrap().is_file());
        assert_eq!(std::fs::read_dir(&dotfiles).unwrap().count(), 1);
        // A loop of links is refused, as the system refuses to open it.
        let looped = directory.path().join("looped.toml");
        std::os::unix::fs::symlink("looped.toml", &looped).unwrap();
        assert_eq!(
            save(&settings, &looped).unwrap_err().raw_os_error(),
            Some(libc::ELOOP)
        );
    }

    #[test]
    fn save_keeps_a_settings_file_it_did_not_load() {
        let directory = tempfile::tempdir().unwrap();
        let dotfiles = directory.path().join("dotfiles");
        let target = dotfiles.join("target.toml");
        let path = directory.path().join("settings.toml");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        // Loaded while the link's target was missing, so these are defaults.
        assert_eq!(load_preferences(&path), Settings::default());
        // A save that fails meanwhile leaves that so.
        assert!(save(&Settings::default(), &path).is_err());
        std::fs::create_dir(&dotfiles).unwrap();
        std::fs::write(&target, "theme = 'light'\n").unwrap();
        save(&Settings::default(), &path).unwrap();
        assert!(path.symlink_metadata().unwrap().is_symlink());
        assert_eq!(load_from(&target).unwrap(), Settings::default());
        let kept: Vec<_> = std::fs::read_dir(&dotfiles)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|entry| entry != &target)
            .collect();
        assert_eq!(kept.len(), 1);
        let name = kept[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("settings.toml.unloaded-"), "{name}");
        assert_eq!(
            std::fs::read_to_string(&kept[0]).unwrap(),
            "theme = 'light'\n"
        );
        // Once saved, the file is the app's own and is replaced as before.
        save(&Settings::default(), &path).unwrap();
        assert_eq!(std::fs::read_dir(&dotfiles).unwrap().count(), 2);
        // A file that was not TOML at load and is mended before the save is
        // kept too.
        let broken = directory.path().join("broken.toml");
        std::fs::write(&broken, "theme = [").unwrap();
        assert_eq!(load_preferences(&broken), Settings::default());
        std::fs::write(&broken, "theme = 'light'\n").unwrap();
        save(&Settings::default(), &broken).unwrap();
        assert!(std::fs::read_dir(directory.path()).unwrap().any(|entry| {
            let entry = entry.unwrap();
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("settings.toml.unloaded-")
                && std::fs::read_to_string(entry.path()).unwrap() == "theme = 'light'\n"
        }));
    }

    #[test]
    fn save_keeps_the_file_a_retargeted_link_leads_to() {
        let directory = tempfile::tempdir().unwrap();
        let (first, second) = (directory.path().join("a"), directory.path().join("b"));
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        std::fs::write(first.join("settings.toml"), "theme = 'light'\n").unwrap();
        std::fs::write(second.join("settings.toml"), "theme = 'dark'\n").unwrap();
        let path = directory.path().join("settings.toml");
        std::os::unix::fs::symlink(first.join("settings.toml"), &path).unwrap();
        let loaded = load_preferences(&path);
        // The link is pointed at another file while the app runs.
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(second.join("settings.toml"), &path).unwrap();
        save(&loaded, &path).unwrap();
        let kept: Vec<_> = std::fs::read_dir(&second)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|entry| !entry.ends_with("settings.toml"))
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(
            std::fs::read_to_string(&kept[0]).unwrap(),
            "theme = 'dark'\n"
        );
        // That file is the app's own once saved.
        save(&loaded, &path).unwrap();
        assert_eq!(std::fs::read_dir(&second).unwrap().count(), 2);
    }

    #[test]
    fn a_save_where_no_file_was_never_replaces_one_that_appeared() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let temporary = directory.path().join("temporary");
        std::fs::write(&path, "theme = 'light'\n").unwrap();
        let error =
            save_to_temporary(&Settings::default(), &path, &temporary, None, false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "theme = 'light'\n");
        assert!(!temporary.exists());
        // Without a file there, it is published as before.
        std::fs::remove_file(&path).unwrap();
        save_to_temporary(&Settings::default(), &path, &temporary, None, false).unwrap();
        assert_eq!(load_from(&path).unwrap(), Settings::default());
        // A save keeps a file that appears after its check, then saves.
        std::fs::remove_file(&path).unwrap();
        let appear = |path: &Path| {
            if !path.exists() {
                std::fs::write(path, "theme = 'light'\n").unwrap();
            }
        };
        let mut settings = load_preferences(&path);
        settings.theme = "solarized-light".into();
        save_with(&settings, &path, &appear).unwrap();
        assert_eq!(load_from(&path).unwrap(), settings);
        let kept: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("settings.toml.unloaded-"))
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(
            std::fs::read_to_string(directory.path().join(&kept[0])).unwrap(),
            "theme = 'light'\n"
        );
        // The saved file is the app's own: the next save keeps nothing.
        save(&settings, &path).unwrap();
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 2);
    }

    #[test]
    fn save_keeps_the_file_a_repointed_folder_link_leads_to() {
        let directory = tempfile::tempdir().unwrap();
        let (first, second) = (directory.path().join("a"), directory.path().join("b"));
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        std::fs::write(first.join("settings.toml"), "theme = 'light'\n").unwrap();
        std::fs::write(second.join("settings.toml"), "theme = 'dark'\n").unwrap();
        let active = directory.path().join("active");
        std::os::unix::fs::symlink(&first, &active).unwrap();
        let path = active.join("settings.toml");
        let loaded = load_preferences(&path);
        // The folder link is pointed elsewhere while the app runs.
        std::fs::remove_file(&active).unwrap();
        std::os::unix::fs::symlink(&second, &active).unwrap();
        save(&loaded, &path).unwrap();
        assert_eq!(std::fs::read_dir(&second).unwrap().count(), 2);
        assert_eq!(
            std::fs::read_to_string(first.join("settings.toml")).unwrap(),
            "theme = 'light'\n"
        );
    }

    #[test]
    fn a_settings_file_that_cannot_be_linked_is_swapped_out_and_kept() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let temporary = directory.path().join("temporary");
        let kept = directory.path().join("kept");
        let refused = |_: &Path, _: &Path| Err(io::ErrorKind::PermissionDenied.into());
        std::fs::write(&path, "original").unwrap();
        std::fs::write(&temporary, "new").unwrap();
        replace_keeping_with(&path, &temporary, &kept, refused).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "original");
        assert!(!temporary.exists());
        // A link whose rename then fails is removed again.
        std::fs::remove_file(&kept).unwrap();
        let missing = directory.path().join("missing");
        assert!(replace_keeping(&path, &missing, &kept).is_err());
        assert!(!kept.exists());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        // A directory is never swapped out.
        let folder = directory.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(&temporary, "new").unwrap();
        assert!(replace_keeping_with(&folder, &temporary, &kept, refused).is_err());
        assert!(folder.is_dir() && !kept.exists());
    }

    #[test]
    fn save_cleanup_only_removes_its_own_temporary() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let temporary = directory.path().join("temporary");
        std::fs::write(&path, "original").unwrap();
        std::fs::write(&temporary, "other save").unwrap();
        assert!(save_to_temporary(&Settings::default(), &path, &temporary, None, true).is_err());
        assert_eq!(std::fs::read_to_string(&temporary).unwrap(), "other save");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
        std::fs::remove_file(&temporary).unwrap();
        let destination = directory.path().join("directory");
        std::fs::create_dir(&destination).unwrap();
        assert!(
            save_to_temporary(&Settings::default(), &destination, &temporary, None, true).is_err()
        );
        assert!(!temporary.exists());
        save_to_temporary(&Settings::default(), &path, &temporary, None, true).unwrap();
        assert_eq!(load_from(&path).unwrap(), Settings::default());
    }

    #[test]
    fn failed_save_thread_reports_once_and_balances_pending() {
        let before = PENDING.load(Ordering::SeqCst);
        let (sender, receiver) = std::sync::mpsc::channel();
        spawn_save(
            Settings::default(),
            move |result| sender.send(result.unwrap_err().kind()).unwrap(),
            |_task| Err(io::Error::from(io::ErrorKind::WouldBlock)),
        );
        assert_eq!(receiver.recv().unwrap(), io::ErrorKind::WouldBlock);
        assert!(receiver.recv().is_err());
        assert_eq!(PENDING.load(Ordering::SeqCst), before);
    }

    #[test]
    fn settings_reads_are_bounded_and_reject_special_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let text = "theme = 'light'\n";
        std::fs::write(&path, text).unwrap();
        let alias = directory.path().join("alias.toml");
        std::os::unix::fs::symlink(&path, &alias).unwrap();
        assert_eq!(load_from(&alias).unwrap(), Settings::parse(text));

        let boundary = format!("{text}#{}", " ".repeat(MAX_SETTINGS_BYTES - text.len() - 1));
        std::fs::write(&path, &boundary).unwrap();
        assert_eq!(load_from(&path).unwrap(), Settings::parse(text));
        std::fs::write(&path, format!("{boundary} ")).unwrap();
        assert!(load_from(&path).is_err());

        std::fs::remove_file(&path).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        assert!(load_from(&alias).is_err());
    }

    #[test]
    fn the_settings_file_follows_xdg_then_home_then_the_account() {
        let account = || Some(PathBuf::from("/account"));
        let file = "agent-interface/settings.toml";
        assert_eq!(
            path_from(Some("/xdg".into()), Some("/home".into()), account),
            Some(PathBuf::from("/xdg").join(file))
        );
        assert_eq!(
            path_from(None, Some("/home".into()), account),
            Some(PathBuf::from("/home/.config").join(file))
        );
        assert_eq!(
            path_from(Some("".into()), None, account),
            Some(PathBuf::from("/account/.config").join(file))
        );
        assert_eq!(path_from(None, None, || None), None);
    }

    #[test]
    fn saved_peer_lists_keep_the_newest_and_a_repeat_where_it_was_last() {
        let keys = (0..=MAX_PEER_LISTS)
            .map(|n| format!("\"{n:012x}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let parsed = Settings::parse(&format!(
            "[connections]\nminimised = [\"a\", {keys}, \"a\"]\n"
        ))
        .minimised_peer_lists;
        assert_eq!(parsed.len(), MAX_PEER_LISTS);
        assert_eq!(parsed.first().map(String::as_str), Some("000000000002"));
        assert_eq!(parsed.last().map(String::as_str), Some("a"));
    }

    #[test]
    fn settings_round_trip_and_invalid_values_keep_defaults() {
        let mut shortcuts = super::super::shortcuts::Bindings::default();
        shortcuts
            .assign(
                super::super::shortcuts::Command::NewTab,
                super::super::shortcuts::Chord::parse("ctrl-alt-t").unwrap(),
            )
            .unwrap();
        let light = Settings {
            logging: crate::diagnostics::Level::Warnings,
            theme: "solarized-light".into(),
            font_size: 16.0,
            interface_size: 150,
            shortcuts,
            sidebar_width: Some(260),
            conversation_width: Some(640),
            pane_headers: PaneHeaders::Hover,
            intro_seen: true,
            setup_done: false,
            setup_profile: Some("0123abcd".into()),
            setup_request: Some("89ef4567".into()),
            setup_identity: Some(("Sam O'Brien \"ops\"".into(), "sam@example.com".into())),
            minimised_peer_lists: vec!["0123abcd/4c1f0e9a2b3d".into(), "5d6e7f8a9b0c".into()],
            terms: Some(("2026-11-30".into(), "2026-11-30T09:30:15Z".into())),
        };
        assert_eq!(Settings::parse(&light.to_toml()), light);
        let partial = Settings {
            setup_identity: Some((String::new(), "sam@example.com".into())),
            ..light.clone()
        };
        assert_eq!(Settings::parse(&partial.to_toml()), partial);
        // Shortcuts are global; other tests rely on the defaults.
        let applied = Settings {
            shortcuts: super::super::shortcuts::Bindings::default(),
            ..light.clone()
        };
        applied.apply();
        assert_eq!(Settings::current(), applied);
        assert!(peer_list_minimised("5d6e7f8a9b0c"));
        assert!(!peer_list_minimised("0123abcd/ffffffffffff"));
        set_peer_list_minimised("0123abcd/ffffffffffff", true);
        set_peer_list_minimised("5d6e7f8a9b0c", false);
        assert_eq!(
            Settings::current().minimised_peer_lists,
            ["0123abcd/4c1f0e9a2b3d", "0123abcd/ffffffffffff"]
        );
        // A full list still takes a new minimise: the oldest give way.
        for n in 0..MAX_PEER_LISTS {
            set_peer_list_minimised(&format!("0123abcd/{n:012x}"), true);
        }
        assert!(!peer_list_minimised("0123abcd/4c1f0e9a2b3d"));
        assert!(!peer_list_minimised("0123abcd/ffffffffffff"));
        set_peer_list_minimised("000000000003", true);
        assert!(peer_list_minimised("000000000003"));
        assert!(!peer_list_minimised("0123abcd/000000000000"));
        assert_eq!(
            Settings::current().minimised_peer_lists.len(),
            MAX_PEER_LISTS
        );
        // A deleted workspace's lists are forgotten, with or without a profile.
        assert!(forget_peer_list_of("000000000003"));
        assert!(!peer_list_minimised("000000000003"));
        assert!(!peer_list_minimised("0123abcd/000000000003"));
        assert!(peer_list_minimised("0123abcd/000000000004"));
        assert_eq!(
            Settings::current().minimised_peer_lists.len(),
            MAX_PEER_LISTS - 2
        );
        assert!(!forget_peer_list_of("000000000003"));
        Settings::default().apply();
        assert_eq!(Settings::current(), Settings::default());
        assert_eq!(Settings::parse("not toml ["), Settings::default());
        let odd = Settings::parse(
            "theme = \"Sepia!\"\nfont_size = 99\ninterface_size = 130\nsidebar_width = 9000\nconversation_width = 10\nother = 1\n",
        );
        assert_eq!(odd, Settings::default());
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nested/settings.toml");
        save(&light, &path).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(
            Settings::parse(&std::fs::read_to_string(&path).unwrap()),
            light
        );
    }

    #[test]
    fn parse_resolves_theme_lazily_only_for_valid_width_candidates() {
        let mut custom = super::super::design::builtin(false).size.clone();
        custom.panel_min = 210.0;
        custom.panel_max = 390.0;
        custom.conversation_width = 320.0;

        let parse_counting = |text: &str| {
            let mut resolves = 0usize;
            let parsed = Settings::parse_with_theme_size(text, |_| {
                resolves += 1;
                custom.clone()
            });
            (parsed, resolves)
        };

        // Neither width present: zero theme resolutions.
        let (parsed, resolves) =
            parse_counting("theme = \"light\"\nfont_size = 14\ninterface_size = 125\n");
        assert_eq!(resolves, 0);
        assert_eq!(parsed.theme, "light");
        assert_eq!(parsed.sidebar_width, None);
        assert_eq!(parsed.conversation_width, None);

        // Wrong types, negative numbers, and u32 overflow: zero theme resolutions.
        let (parsed, resolves) =
            parse_counting("sidebar_width = \"wide\"\nconversation_width = -5\n");
        assert_eq!(resolves, 0);
        assert_eq!(parsed.sidebar_width, None);
        assert_eq!(parsed.conversation_width, None);

        let (parsed, resolves) = parse_counting(&format!(
            "sidebar_width = {}\nconversation_width = true\n",
            i64::from(u32::MAX) + 1
        ));
        assert_eq!(resolves, 0);
        assert_eq!(parsed.sidebar_width, None);
        assert_eq!(parsed.conversation_width, None);

        // Single valid candidate: resolves once, enforces exact bounds.
        let (parsed, resolves) = parse_counting("sidebar_width = 210\n");
        assert_eq!(resolves, 1);
        assert_eq!(parsed.sidebar_width, Some(210));
        let (parsed, resolves) = parse_counting("sidebar_width = 209\n");
        assert_eq!(resolves, 1);
        assert_eq!(parsed.sidebar_width, None);
        let (parsed, resolves) = parse_counting("sidebar_width = 390\n");
        assert_eq!(resolves, 1);
        assert_eq!(parsed.sidebar_width, Some(390));
        let (parsed, resolves) = parse_counting("sidebar_width = 391\n");
        assert_eq!(resolves, 1);
        assert_eq!(parsed.sidebar_width, None);

        // Both candidates present: resolves only once.
        let (parsed, resolves) = parse_counting("sidebar_width = 250\nconversation_width = 320\n");
        assert_eq!(resolves, 1);
        assert_eq!(parsed.sidebar_width, Some(250));
        assert_eq!(parsed.conversation_width, Some(320));

        // Missing theme still falls back to built-in limits via public Settings::parse.
        let missing = Settings::parse("theme = \"nonexistent-theme\"\nsidebar_width = 260\n");
        assert_eq!(missing.theme, "nonexistent-theme");
        assert_eq!(missing.sidebar_width, Some(260));
    }
}
