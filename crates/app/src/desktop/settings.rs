//! Native preferences, saved as `agent-interface/settings.toml` in the user's
//! configuration directory. A missing or invalid file leaves the defaults.

use std::{
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

use super::quick::{Group, Quick};

/// Terminal text sizes the settings accept, in points.
pub const FONT_SIZES: std::ops::RangeInclusive<u32> = 9..=24;
static FONT_SIZE: AtomicU32 = AtomicU32::new(0);
fn sidebar_widths_in(size: &super::design::Size) -> std::ops::RangeInclusive<u32> {
    size.panel_min as u32..=size.panel_max as u32
}
/// The dragged panel width, or zero for the design's default width.
static SIDEBAR_WIDTH: AtomicU32 = AtomicU32::new(0);
fn conversation_widths_in(size: &super::design::Size) -> std::ops::RangeInclusive<u32> {
    size.conversation_width as u32..=super::design::CONVERSATION_WIDTH_MAX
}
/// The dragged conversation width, or zero for a share of the reader.
static CONVERSATION_WIDTH: AtomicU32 = AtomicU32::new(0);
static SIDEBAR_COLLAPSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Window sizes the settings accept, in pixels; a window opens no larger
/// than its display and no smaller than its minimum.
const WINDOW_SIZES: std::ops::RangeInclusive<u32> = 200..=16384;
/// The main window's last unmaximized size, packed width then height, or
/// zero for the design's default size.
static WINDOW_SIZE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static WINDOW_MAXIMIZED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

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

/// What the status row shows besides the mode you are in: the quick views,
/// in their order within their groups and each on or off, which groups are
/// folded to their names, and the presence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusRow {
    /// Every quick view once, in the row's order, with whether it is shown.
    pub views: Vec<(Quick, bool)>,
    /// The profile's presence.
    pub presence: bool,
    /// The groups folded to their names, in the row's order.
    pub folded: Vec<Group>,
}

impl Default for StatusRow {
    fn default() -> Self {
        Self {
            views: Quick::ALL
                .iter()
                .map(|&kind| (kind, kind != Quick::Team))
                .collect(),
            presence: true,
            folded: Vec::new(),
        }
    }
}

impl StatusRow {
    /// The name the settings file uses for the presence.
    const PRESENCE: &str = "presence";

    /// The quick views shown, in order.
    pub fn shown(&self) -> impl Iterator<Item = Quick> + '_ {
        self.views
            .iter()
            .filter(|(_, on)| *on)
            .map(|(kind, _)| *kind)
    }

    /// The quick views of `group`, in order, shown or not.
    pub fn in_group(&self, group: Group) -> impl Iterator<Item = (Quick, bool)> + '_ {
        self.views
            .iter()
            .copied()
            .filter(move |(kind, _)| kind.group() == group)
    }

    /// Put `kind` where `to` is now, moving those between along; a view
    /// moves only within its own group.
    pub fn move_view(&mut self, kind: Quick, to: Quick) {
        if kind.group() != to.group() {
            return;
        }
        let (Some(from), Some(at)) = (
            self.views.iter().position(|(view, _)| *view == kind),
            self.views.iter().position(|(view, _)| *view == to),
        ) else {
            return;
        };
        let item = self.views.remove(from);
        self.views.insert(at, item);
    }

    /// Switch `kind` on or off.
    pub fn set_view(&mut self, kind: Quick, on: bool) {
        if let Some((_, shown)) = self.views.iter_mut().find(|(view, _)| *view == kind) {
            *shown = on;
        }
    }

    pub fn is_folded(&self, group: Group) -> bool {
        self.folded.contains(&group)
    }

    /// Fold `group` to its name, or unfold it.
    pub fn set_folded(&mut self, group: Group, folded: bool) {
        self.folded.retain(|kept| *kept != group);
        if folded {
            self.folded.push(group);
            self.folded
                .sort_by_key(|kept| Group::ALL.iter().position(|g| g == kept));
        }
    }

    /// Bring what changed from `before` to this row into `file`: the order
    /// within each group, and each view, the presence and each fold on its own.
    fn bring_changes(&self, before: &Self, file: &mut Self) {
        let shows = |row: &Self, kind| row.shown().any(|shown| shown == kind);
        for group in Group::ALL {
            let order = |row: &Self| {
                row.in_group(group)
                    .map(|(kind, _)| kind)
                    .collect::<Vec<_>>()
            };
            let ours = order(self);
            if ours != order(before) {
                // The group's places in the row stay; its views change places.
                let ours: Vec<_> = ours
                    .into_iter()
                    .map(|kind| (kind, shows(file, kind)))
                    .collect();
                let places = file
                    .views
                    .iter_mut()
                    .filter(|(kind, _)| kind.group() == group);
                for (place, view) in places.zip(ours) {
                    *place = view;
                }
            }
        }
        for (kind, on) in &self.views {
            if *on != shows(before, *kind) {
                file.set_view(*kind, *on);
            }
        }
        if self.presence != before.presence {
            file.presence = self.presence;
        }
        for group in Group::ALL {
            if self.is_folded(group) != before.is_folded(group) {
                file.set_folded(group, self.is_folded(group));
            }
        }
    }

    /// `order` lists the views by name, `off` what is switched off, `fold`
    /// the folded groups. A view the file does not name keeps its place after
    /// those it does, and shows; a name it no longer knows is passed over.
    fn parse(table: &toml::Table) -> Self {
        let names = |key| -> Vec<&str> {
            table
                .get(key)
                .and_then(toml::Value::as_array)
                .map(|list| list.iter().filter_map(toml::Value::as_str).collect())
                .unwrap_or_default()
        };
        let (order, off, fold) = (names("order"), names("off"), names("fold"));
        let mut views: Vec<Quick> = Vec::new();
        for name in order {
            if let Some(kind) = Quick::ALL.into_iter().find(|kind| kind.id() == name)
                && !views.contains(&kind)
            {
                views.push(kind);
            }
        }
        for kind in Quick::ALL {
            if !views.contains(&kind) {
                views.push(kind);
            }
        }
        let on = |name: &str| !off.contains(&name);
        Self {
            views: views
                .into_iter()
                .map(|kind| (kind, on(kind.id())))
                .collect(),
            presence: on(Self::PRESENCE),
            folded: Group::ALL
                .into_iter()
                .filter(|group| fold.contains(&group.id()))
                .collect(),
        }
    }

    fn to_toml(&self) -> String {
        let list = |names: Vec<&str>| {
            toml::Value::Array(
                names
                    .into_iter()
                    .map(|name| toml::Value::String(name.to_owned()))
                    .collect(),
            )
        };
        let order = self.views.iter().map(|(kind, _)| kind.id()).collect();
        let off = self
            .views
            .iter()
            .filter(|(_, on)| !on)
            .map(|(kind, _)| kind.id())
            .chain((!self.presence).then_some(Self::PRESENCE))
            .collect();
        let mut text = format!(
            "\n[status_row]\norder = {}\noff = {}\n",
            list(order),
            list(off)
        );
        if !self.folded.is_empty() {
            let fold = self.folded.iter().map(|group| group.id()).collect();
            text.push_str(&format!("fold = {}\n", list(fold)));
        }
        text
    }
}

static STATUS_ROW: std::sync::Mutex<Option<StatusRow>> = std::sync::Mutex::new(None);

/// What the status row shows now.
pub fn status_row() -> StatusRow {
    STATUS_ROW
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        .unwrap_or_default()
}

/// Use a changed status row now, without saving it.
pub fn set_status_row(row: StatusRow) {
    *STATUS_ROW
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(row);
}

static PANE_HEADERS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static INTRO_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SETUP_DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SETUP_CORE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SETUP_PROFILE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static SETUP_IDENTITY: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);
static TERMS: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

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
    /// The navigation panel is collapsed to its rail.
    pub sidebar_collapsed: bool,
    /// The conversation panel's width in pixels, when it was dragged.
    pub conversation_width: Option<u32>,
    /// The main window's last unmaximized width and height in pixels.
    pub window_size: Option<(u32, u32)>,
    /// The main window was last maximized.
    pub window_maximized: bool,
    pub pane_headers: PaneHeaders,
    pub status_row: StatusRow,
    /// The first-run introduction has played.
    pub intro_seen: bool,
    /// First-run setup was finished.
    pub setup_done: bool,
    /// Agent Interface Core setup (0.5.0+) was finished or verified running.
    pub setup_core: bool,
    /// The first profile first run made, until its guide starts.
    pub setup_profile: Option<String>,
    /// The Git name and email typed for that profile, if any.
    pub setup_identity: Option<(String, String)>,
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
            sidebar_collapsed: false,
            conversation_width: None,
            window_size: None,
            window_maximized: false,
            pane_headers: PaneHeaders::Always,
            status_row: StatusRow::default(),
            intro_seen: false,
            setup_done: false,
            setup_core: false,
            setup_profile: None,
            setup_identity: None,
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
        if let Some(collapsed) = table
            .get("sidebar_collapsed")
            .and_then(toml::Value::as_bool)
        {
            settings.sidebar_collapsed = collapsed;
        }
        let window = |key| {
            table
                .get(key)
                .and_then(toml::Value::as_integer)
                .and_then(|size| u32::try_from(size).ok())
                .filter(|size| WINDOW_SIZES.contains(size))
        };
        settings.window_size = window("window_width").zip(window("window_height"));
        settings.window_maximized =
            table.get("window_maximized").and_then(toml::Value::as_bool) == Some(true);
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
        if let Some(row) = table.get("status_row").and_then(toml::Value::as_table) {
            settings.status_row = StatusRow::parse(row);
        }
        if let Some(setup) = table.get("setup").and_then(toml::Value::as_table) {
            let flag = |key| setup.get(key).and_then(toml::Value::as_bool) == Some(true);
            settings.intro_seen = flag("intro_seen");
            settings.setup_done = flag("done");
            settings.setup_core = flag("core");
            settings.setup_profile = setup
                .get("profile")
                .and_then(toml::Value::as_str)
                .filter(|id| {
                    !id.is_empty()
                        && id.len() <= 128
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                })
                .map(str::to_owned);
            let text = |key| {
                setup
                    .get(key)
                    .and_then(toml::Value::as_str)
                    // One may be empty: the form accepts a name or an email alone.
                    .map(str::to_owned)
            };
            settings.setup_identity = text("git_name").zip(text("git_email"));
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
        if self.sidebar_collapsed {
            text.push_str("sidebar_collapsed = true\n");
        }
        if let Some(width) = self.conversation_width {
            text.push_str(&format!("conversation_width = {width}\n"));
        }
        if let Some((width, height)) = self.window_size {
            text.push_str(&format!(
                "window_width = {width}\nwindow_height = {height}\n"
            ));
        }
        if self.window_maximized {
            text.push_str("window_maximized = true\n");
        }
        if self.status_row != StatusRow::default() {
            text.push_str(&self.status_row.to_toml());
        }
        if self.intro_seen
            || self.setup_done
            || self.setup_core
            || self.setup_profile.is_some()
            || self.setup_identity.is_some()
        {
            text.push_str(&format!(
                "\n[setup]\nintro_seen = {}\ndone = {}\n",
                self.intro_seen, self.setup_done
            ));
            if self.setup_core {
                text.push_str("core = true\n");
            }
            if let Some(profile) = &self.setup_profile {
                text.push_str(&format!(
                    "profile = {}\n",
                    toml::Value::String(profile.clone())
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

    /// Bring what changed from `before` to these settings into `file`, the
    /// settings another copy of the app or the person may have changed since.
    /// What only makes sense together, as a window's width and height, a
    /// profile being set up and its Git identity, or the terms' version and
    /// when they were accepted, is brought together. Answers the commands
    /// whose new shortcut `file` gives to another one, which keeps it.
    fn bring_changes(&self, before: &Self, file: &mut Self) -> Vec<super::shortcuts::Command> {
        fn bring<T: PartialEq + Clone>(ours: &T, before: &T, file: &mut T) {
            if ours != before {
                file.clone_from(ours);
            }
        }
        // Every setting is named, so a new one can't be forgotten here.
        let Self {
            logging,
            theme,
            font_size,
            interface_size,
            shortcuts,
            sidebar_width,
            sidebar_collapsed,
            conversation_width,
            window_size,
            window_maximized,
            pane_headers,
            status_row,
            intro_seen,
            setup_done,
            setup_core,
            setup_profile,
            setup_identity,
            terms,
        } = self;
        bring(logging, &before.logging, &mut file.logging);
        bring(theme, &before.theme, &mut file.theme);
        bring(font_size, &before.font_size, &mut file.font_size);
        bring(
            interface_size,
            &before.interface_size,
            &mut file.interface_size,
        );
        let refused = shortcuts.bring_changes(&before.shortcuts, &mut file.shortcuts);
        bring(
            sidebar_width,
            &before.sidebar_width,
            &mut file.sidebar_width,
        );
        bring(
            sidebar_collapsed,
            &before.sidebar_collapsed,
            &mut file.sidebar_collapsed,
        );
        bring(
            conversation_width,
            &before.conversation_width,
            &mut file.conversation_width,
        );
        bring(window_size, &before.window_size, &mut file.window_size);
        bring(
            window_maximized,
            &before.window_maximized,
            &mut file.window_maximized,
        );
        bring(pane_headers, &before.pane_headers, &mut file.pane_headers);
        status_row.bring_changes(&before.status_row, &mut file.status_row);
        bring(intro_seen, &before.intro_seen, &mut file.intro_seen);
        bring(setup_done, &before.setup_done, &mut file.setup_done);
        bring(setup_core, &before.setup_core, &mut file.setup_core);
        if (setup_profile, setup_identity) != (&before.setup_profile, &before.setup_identity) {
            file.setup_profile.clone_from(setup_profile);
            file.setup_identity.clone_from(setup_identity);
        }
        // The newest terms count, and of those the last acceptance: this
        // copy's may be the older one that came with the earlier folders.
        if *terms > file.terms {
            file.terms.clone_from(terms);
        }
        refused
    }

    /// Make these the settings every window draws with.
    pub fn apply(&self) {
        crate::diagnostics::set_level(self.logging);
        super::themes::apply(&self.theme);
        PANE_HEADERS.store(self.pane_headers as u8, Ordering::Relaxed);
        *STATUS_ROW
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(self.status_row.clone());
        FONT_SIZE.store(self.font_size.to_bits(), Ordering::Relaxed);
        super::zoom::set(self.interface_size);
        super::shortcuts::set(self.shortcuts.clone());
        SIDEBAR_WIDTH.store(self.sidebar_width.unwrap_or(0), Ordering::Relaxed);
        CONVERSATION_WIDTH.store(self.conversation_width.unwrap_or(0), Ordering::Relaxed);
        SIDEBAR_COLLAPSED.store(self.sidebar_collapsed, Ordering::Relaxed);
        WINDOW_SIZE.store(
            self.window_size.map_or(0, |(width, height)| {
                u64::from(width) << 32 | u64::from(height)
            }),
            Ordering::Relaxed,
        );
        WINDOW_MAXIMIZED.store(self.window_maximized, Ordering::Relaxed);
        INTRO_SEEN.store(self.intro_seen, Ordering::Relaxed);
        SETUP_DONE.store(self.setup_done, Ordering::Relaxed);
        SETUP_CORE.store(self.setup_core, Ordering::Relaxed);
        *SETUP_PROFILE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = self.setup_profile.clone();
        *SETUP_IDENTITY
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = self.setup_identity.clone();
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
            interface_size: super::zoom::percent(),
            shortcuts: super::shortcuts::current(),
            sidebar_width: sidebar_width(),
            sidebar_collapsed: sidebar_collapsed(),
            conversation_width: conversation_width(),
            window_size: window_size(),
            window_maximized: window_maximized(),
            pane_headers: pane_headers(),
            status_row: status_row(),
            intro_seen: INTRO_SEEN.load(Ordering::Relaxed),
            setup_done: SETUP_DONE.load(Ordering::Relaxed),
            setup_core: SETUP_CORE.load(Ordering::Relaxed),
            setup_profile: SETUP_PROFILE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            setup_identity: SETUP_IDENTITY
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

/// The dragged navigation panel width in pixels, if any.
pub fn sidebar_width() -> Option<u32> {
    Some(SIDEBAR_WIDTH.load(Ordering::Relaxed)).filter(|width| *width > 0)
}

/// Use a dragged panel width now, without saving it.
pub fn set_sidebar_width(width: u32) {
    let widths = sidebar_widths_in(&super::design::tokens().size);
    SIDEBAR_WIDTH.store(
        width.clamp(*widths.start(), *widths.end()),
        Ordering::Relaxed,
    );
}

/// Whether the navigation panel is collapsed to its rail.
pub fn sidebar_collapsed() -> bool {
    SIDEBAR_COLLAPSED.load(Ordering::Relaxed)
}

/// Collapse or expand the navigation panel now, without saving it.
pub fn set_sidebar_collapsed(collapsed: bool) {
    SIDEBAR_COLLAPSED.store(collapsed, Ordering::Relaxed);
}

/// The dragged conversation panel width in pixels, if any.
pub fn conversation_width() -> Option<u32> {
    Some(CONVERSATION_WIDTH.load(Ordering::Relaxed)).filter(|width| *width > 0)
}

/// Use a dragged conversation width now, without saving it.
pub fn set_conversation_width(width: u32) {
    let widths = conversation_widths_in(&super::design::tokens().size);
    CONVERSATION_WIDTH.store(
        width.clamp(*widths.start(), *widths.end()),
        Ordering::Relaxed,
    );
}

/// The main window's last unmaximized width and height, if one was kept.
pub fn window_size() -> Option<(u32, u32)> {
    let packed = WINDOW_SIZE.load(Ordering::Relaxed);
    (packed != 0).then_some(((packed >> 32) as u32, packed as u32))
}

/// Whether the main window was last maximized.
pub fn window_maximized() -> bool {
    WINDOW_MAXIMIZED.load(Ordering::Relaxed)
}

/// Keep the main window's state now, without saving it: its size only when
/// unmaximized, so it opens that size again when restored. Whether that
/// changed anything.
pub fn set_window(size: Option<(u32, u32)>, maximized: bool) -> bool {
    let size = size
        .filter(|(width, height)| WINDOW_SIZES.contains(width) && WINDOW_SIZES.contains(height));
    let mut changed = WINDOW_MAXIMIZED.swap(maximized, Ordering::Relaxed) != maximized;
    if let Some((width, height)) = size {
        let packed = u64::from(width) << 32 | u64::from(height);
        changed |= WINDOW_SIZE.swap(packed, Ordering::Relaxed) != packed;
    }
    changed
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
    #[cfg(test)]
    {
        // A new private folder per test process, so no run reads another's files.
        static TESTS: std::sync::LazyLock<Option<agent_interface_test_support::ProcessDir>> =
            std::sync::LazyLock::new(|| {
                agent_interface_test_support::process_dir(
                    &std::env::temp_dir(),
                    "agent-interface-tests-",
                )
                .ok()
            });
        TESTS
            .as_ref()
            .map(|tests| tests.path().join("agent-interface/settings.toml"))
    }
    #[cfg(not(test))]
    path_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
        || crate::library::location::user_home(None),
    )
}

/// The folder a save writes in: that of the file a linked [`path`] leads to,
/// or its own where the links can't be followed.
pub(super) fn saved_in() -> Option<PathBuf> {
    let path = path()?;
    let target = link_target(&path).unwrap_or(path);
    target.parent().map(Path::to_owned)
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
    let mut settings = load_from(path).unwrap_or_default();
    set_known(path, &settings);
    if !super::terms::accepted(&settings)
        && let Some(receipt) = super::earlier_folders::acceptance(path)
        && receipt.0 == super::terms::VERSION
    {
        settings.terms = Some(receipt);
    }
    settings
}

const MAX_SETTINGS_BYTES: usize = 64 * 1024;

/// For each settings path, the settings this copy of the app last read from
/// it or saved there, or the defaults when the last load could read none.
/// What differs from them now was changed in this copy.
static KNOWN: std::sync::Mutex<Vec<(PathBuf, Settings)>> = std::sync::Mutex::new(Vec::new());

fn set_known(path: &Path, settings: &Settings) {
    let mut known = KNOWN.lock().unwrap_or_else(|error| error.into_inner());
    known.retain(|(other, _)| other != path);
    known.push((path.to_owned(), settings.clone()));
}

/// The settings this copy last read from or saved at `path`.
fn known(path: &Path) -> Settings {
    KNOWN
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .find(|(known, _)| known == path)
        .map(|(_, settings)| settings.clone())
        .unwrap_or_default()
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
    load_text(path).map(|text| Settings::parse(&text))
}

/// The settings file's text, if it is TOML.
fn load_text(path: &Path) -> io::Result<String> {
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
    Ok(text)
}

static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PENDING: AtomicU32 = AtomicU32::new(0);
/// The newest save written, and what it left out: it answers for those before.
static WRITTEN: std::sync::Mutex<(u64, Option<String>)> = std::sync::Mutex::new((0, None));

/// Save these settings on a background thread, so slow storage never blocks
/// the windows. Saves run one at a time and an older one never replaces a
/// newer one. `done` receives the outcome, as [`save`] answers it.
pub fn save_in_background(
    settings: Settings,
    done: impl FnOnce(io::Result<Option<String>>) + Send + 'static,
) {
    spawn_save(settings, done, |task| {
        std::thread::Builder::new().spawn(task).map(|_| ())
    });
}

fn spawn_save(
    settings: Settings,
    done: impl FnOnce(io::Result<Option<String>>) + Send + 'static,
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
        if written.0 > generation {
            return done(Ok(written.1.clone()));
        }
        let result = path()
            .ok_or_else(|| io::Error::other("no home directory"))
            .and_then(|path| save(&settings, &path));
        if let Ok(refused) = &result {
            *written = (generation, refused.clone());
            tracing::debug!(event = "settings_saved", generation, "Settings saved");
        }
        if let Err(error) = &result {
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

/// Serialize `settings` to TOML and refuse anything `load_from` would reject.
fn encode(settings: &Settings) -> io::Result<String> {
    bounded(settings.to_toml())
}

fn bounded(text: String) -> io::Result<String> {
    if text.len() > MAX_SETTINGS_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "settings exceeds 64 KiB",
        ));
    }
    Ok(text)
}

/// `saved`, the text of the file these settings replace, with their changes
/// made in it. `read` is what this version of the app reads in it: what is
/// the same there stays as it is written, known to this version or not.
fn encode_over(settings: &Settings, read: &Settings, saved: &str) -> io::Result<String> {
    use toml::Value;
    let table = |text: &str| text.parse::<toml::Table>().unwrap_or_default();
    let mut file = table(saved);
    // The two sections that leave out what is so without them are told apart
    // by what they mean.
    let rest = |settings: &Settings| {
        let mut rest = table(&settings.to_toml());
        rest.remove("shortcuts");
        rest.remove("status_row");
        rest
    };
    change(&mut file, &rest(read), &rest(settings));
    if settings.status_row != read.status_row {
        let mut row = take_section(&mut file, "status_row");
        let after = table(&settings.status_row.to_toml());
        let before = table(&read.status_row.to_toml());
        let lists =
            |table: &toml::Table| table["status_row"].as_table().cloned().unwrap_or_default();
        change(&mut row, &lists(&before), &lists(&after));
        // A row that is written says all of it: without `off`, every view shows.
        for (name, list) in lists(&after) {
            row.entry(name).or_insert(list);
        }
        file.insert("status_row".into(), Value::Table(row));
    }
    if settings.shortcuts != read.shortcuts {
        let mut shortcuts = take_section(&mut file, "shortcuts");
        shortcuts.retain(|id, text| settings.shortcuts.holds(id, text.as_str()));
        for (id, chord) in settings.shortcuts.changed() {
            shortcuts.insert(id.into(), Value::String(chord));
        }
        file.insert("shortcuts".into(), Value::Table(shortcuts));
    }
    bounded(toml::to_string(&file).map_err(io::Error::other)?)
}

/// The section `name` of `file`, taken out of it, or an empty one.
fn take_section(file: &mut toml::Table, name: &str) -> toml::Table {
    match file.remove(name) {
        Some(toml::Value::Table(section)) => section,
        _ => toml::Table::new(),
    }
}

/// Make in `file` what changed from `before` to `after`, at any depth.
fn change(file: &mut toml::Table, before: &toml::Table, after: &toml::Table) {
    use toml::Value;
    let none = toml::Table::new();
    for (key, was) in before.iter().filter(|(key, _)| !after.contains_key(*key)) {
        // A section gone from these settings may hold what is not theirs.
        let rest = match (file.get_mut(key), was) {
            (Some(Value::Table(held)), Value::Table(was)) => {
                change(held, was, &none);
                !held.is_empty()
            }
            _ => false,
        };
        if !rest {
            file.remove(key);
        }
    }
    for (key, now) in after {
        let was = before.get(key);
        if was == Some(now) {
            continue;
        }
        match (file.get_mut(key), now) {
            (Some(Value::Table(held)), Value::Table(now)) => {
                change(held, was.and_then(Value::as_table).unwrap_or(&none), now);
            }
            _ => {
                file.insert(key.clone(), now.clone());
            }
        }
    }
}

/// Whether saving `Settings::current()` with this typed setup identity and a
/// maximum-length (128-byte) setup profile ID fits within [`MAX_SETTINGS_BYTES`].
pub(super) fn setup_identity_fits(name: &str, email: &str) -> bool {
    let mut settings = Settings::current();
    settings.setup_profile = Some("p".repeat(128));
    settings.setup_identity = Some((name.to_owned(), email.to_owned()));
    encode(&settings).is_ok()
}

/// Save what changed in this copy of the app since it last read or saved the
/// file, on top of the file as it is now: another copy, or the person, may
/// have changed other settings there. Atomic: write a sibling file, then
/// rename it over the old one. Answers what to tell the person when the file
/// gives another command a shortcut chosen here: that one is not saved.
pub fn save(settings: &Settings, path: &Path) -> io::Result<Option<String>> {
    save_with(settings, path, &|_| {})
}

/// As [`save`], calling `before_publish` with the file to be replaced once
/// it has been checked.
fn save_with(
    settings: &Settings,
    path: &Path,
    before_publish: &dyn Fn(&Path),
) -> io::Result<Option<String>> {
    let refused = match save_once(settings, path, before_publish) {
        // A file appeared where none was while this save ran: the next
        // attempt saves on top of it.
        Err(error) if error.get_ref().is_some_and(|inner| inner.is::<Appeared>()) => {
            save_once(settings, path, before_publish)?
        }
        saved => saved?,
    };
    // A shortcut that was not saved is still a change of this copy.
    let mut saved = settings.clone();
    saved.shortcuts.take_back(&refused, &known(path).shortcuts);
    set_known(path, &saved);
    Ok(settings.shortcuts.refusal(&refused))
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

/// Answers the commands whose new shortcut was not saved.
fn save_once(
    settings: &Settings,
    path: &Path,
    before_publish: &dyn Fn(&Path),
) -> io::Result<Vec<super::shortcuts::Command>> {
    let own = encode(settings)?;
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
    let found = load_text(path);
    let missing = matches!(&found, Err(error) if error.kind() == io::ErrorKind::NotFound);
    let mut refused = Vec::new();
    let (content, kept) = match found {
        Ok(text) => {
            // A panel width that only another theme takes stays as it is,
            // and a theme may take any.
            let mut file = Settings::parse_with_theme_size(&text, |_| super::design::Size {
                panel_min: 0.,
                panel_max: f32::MAX,
                conversation_width: 0.,
                ..super::design::builtin(false).size.clone()
            });
            let read = file.clone();
            refused = settings.bring_changes(&known(original), &mut file);
            (encode_over(&file, &read, &text)?, None)
        }
        // A file that is there but can't be read was never loaded: the
        // settings being saved are the defaults, not the person's. Keep it
        // under another name as well; a directory there is left alone, and
        // the save fails.
        Err(_) if !missing && !path.symlink_metadata().is_ok_and(|info| info.is_dir()) => {
            let seconds = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs());
            let kept = directory.join(format!(
                "settings.toml.unreadable-{seconds}-{}-{save}",
                std::process::id()
            ));
            (own, Some(kept))
        }
        Err(_) => (own, None),
    };
    before_publish(path);
    save_to_temporary(
        content.as_bytes(),
        path,
        &temporary,
        kept.as_deref(),
        !missing,
    )?;
    Ok(refused)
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
    content: &[u8],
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
        .write_all(content)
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
/// cannot rename without replacing, `temporary` is linked at `path`, which
/// never replaces either; where it cannot link, the save fails.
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
            match std::fs::hard_link(temporary, path) {
                Ok(()) => {
                    // Published: the temporary name is no longer needed.
                    let _ = std::fs::remove_file(temporary);
                    Ok(())
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    Err(io::Error::new(io::ErrorKind::AlreadyExists, Appeared))
                }
                Err(error) => Err(error),
            }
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

#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod tests {
    use super::*;

    #[test]
    fn tests_never_save_over_the_persons_settings() {
        let settings = path().unwrap();
        assert!(settings.starts_with(std::env::temp_dir()));
        // The themes folder sits beside the settings file, as seen.log does.
        assert!(
            super::super::themes::dir()
                .unwrap()
                .starts_with(settings.parent().unwrap())
        );
    }

    #[test]
    fn a_save_leaves_what_another_copy_of_the_app_changed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let shared = Settings {
            interface_size: 75,
            sidebar_collapsed: true,
            ..Settings::default()
        };
        std::fs::write(&path, shared.to_toml()).unwrap();
        // This copy starts, then another one changes the interface size, a
        // shortcut and the panel, and saves.
        let mut ours = load_preferences(&path);
        assert_eq!(ours, shared);
        let shortcut = |entry| super::super::shortcuts::Bindings::from_entries([entry]);
        let others = Settings {
            interface_size: 125,
            sidebar_collapsed: false,
            shortcuts: shortcut(("new-tab", "cmd-shift-t")),
            ..shared
        };
        std::fs::write(&path, others.to_toml()).unwrap();
        // This copy's window is resized, which saves too.
        ours.window_size = Some((1400, 900));
        save(&ours, &path).unwrap();
        let expected = Settings {
            window_size: Some((1400, 900)),
            ..others
        };
        assert_eq!(load_from(&path).unwrap(), expected);
        // The next save does not take the other copy's changes back either.
        ours.pane_headers = PaneHeaders::Hover;
        save(&ours, &path).unwrap();
        let expected = Settings {
            pane_headers: PaneHeaders::Hover,
            ..expected
        };
        assert_eq!(load_from(&path).unwrap(), expected);
        // What this copy does change wins, back to its default too.
        ours.interface_size = 100;
        save(&ours, &path).unwrap();
        assert_eq!(
            load_from(&path).unwrap(),
            Settings {
                interface_size: 100,
                ..expected
            }
        );
        // Nothing was lost, so nothing is kept beside the file.
        assert_eq!(names(directory.path()), ["settings.toml"]);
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

    /// The names in `directory`, in order.
    fn names(directory: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_save_adds_its_change_to_a_settings_file_it_did_not_load() {
        let directory = tempfile::tempdir().unwrap();
        let dotfiles = directory.path().join("dotfiles");
        let target = dotfiles.join("target.toml");
        let path = directory.path().join("settings.toml");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let changed = Settings {
            interface_size: 125,
            ..Settings::default()
        };
        let expected = Settings {
            theme: "light".into(),
            ..changed.clone()
        };
        // Loaded while the link's target was missing, so these are defaults.
        assert_eq!(load_preferences(&path), Settings::default());
        // A save that fails meanwhile leaves the change to the next one.
        assert!(save(&changed, &path).is_err());
        std::fs::create_dir(&dotfiles).unwrap();
        std::fs::write(&target, "theme = 'light'\n").unwrap();
        save(&changed, &path).unwrap();
        assert!(path.symlink_metadata().unwrap().is_symlink());
        assert_eq!(load_from(&target).unwrap(), expected);
        assert_eq!(names(&dotfiles), ["target.toml"]);
        // So does a file that was not TOML at load and is mended before the
        // save, and one that appears while a save finds none.
        let broken = directory.path().join("broken.toml");
        std::fs::write(&broken, "theme = [").unwrap();
        assert_eq!(load_preferences(&broken), Settings::default());
        std::fs::write(&broken, "theme = 'light'\n").unwrap();
        save(&changed, &broken).unwrap();
        assert_eq!(load_from(&broken).unwrap(), expected);
        let late = directory.path().join("late.toml");
        assert_eq!(load_preferences(&late), Settings::default());
        save_with(&changed, &late, &|path| {
            std::fs::write(path, "theme = 'light'\n").unwrap();
        })
        .unwrap();
        assert_eq!(load_from(&late).unwrap(), expected);
        assert_eq!(
            names(directory.path()),
            ["broken.toml", "dotfiles", "late.toml", "settings.toml"]
        );
    }

    #[test]
    fn a_save_adds_its_change_to_a_file_replaced_or_linked_elsewhere_since() {
        let directory = tempfile::tempdir().unwrap();
        let (first, second) = (directory.path().join("a"), directory.path().join("b"));
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        std::fs::write(first.join("settings.toml"), "theme = 'light'\n").unwrap();
        let other = "theme = 'dark'\nsidebar_width = 900\n";
        std::fs::write(second.join("settings.toml"), other).unwrap();
        let path = directory.path().join("settings.toml");
        std::os::unix::fs::symlink(first.join("settings.toml"), &path).unwrap();
        let mut settings = load_preferences(&path);
        // The link is pointed at another file while the app runs.
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(second.join("settings.toml"), &path).unwrap();
        settings.interface_size = 125;
        save(&settings, &path).unwrap();
        let text = std::fs::read_to_string(second.join("settings.toml")).unwrap();
        let read = Settings::parse(&text);
        assert_eq!((read.theme.as_str(), read.interface_size), ("dark", 125));
        // So does a width only another theme takes.
        assert!(text.contains("sidebar_width = 900"), "{text}");
        assert_eq!(names(&second), ["settings.toml"]);
        // A dotfile manager replaces the file in one step.
        let replacement = second.join("replacement.toml");
        std::fs::write(&replacement, "font_size = 15\n").unwrap();
        std::fs::rename(&replacement, second.join("settings.toml")).unwrap();
        settings.window_maximized = true;
        save(&settings, &path).unwrap();
        assert_eq!(
            load_from(&path).unwrap(),
            Settings {
                font_size: 15.0,
                window_maximized: true,
                ..Settings::default()
            }
        );
        assert_eq!(names(&second), ["settings.toml"]);
    }

    #[test]
    fn a_change_in_a_section_leaves_the_rest_of_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let shortcuts = |entries: &[(&'static str, &'static str)]| {
            super::super::shortcuts::Bindings::from_entries(entries.iter().copied())
        };
        // Both copies start on a fresh install, where no section is written.
        std::fs::write(&path, "").unwrap();
        let mut ours = load_preferences(&path);
        let mut both = Settings {
            setup_done: true,
            shortcuts: shortcuts(&[("new-tab", "cmd-shift-t")]),
            ..Settings::default()
        };
        both.status_row.move_view(Quick::Team, Quick::Plans);
        std::fs::write(&path, both.to_toml()).unwrap();
        ours.intro_seen = true;
        ours.shortcuts = shortcuts(&[("close-tab", "cmd-shift-x")]);
        ours.status_row.set_folded(Group::Setup, true);
        save(&ours, &path).unwrap();
        both.intro_seen = true;
        both.shortcuts = shortcuts(&[("new-tab", "cmd-shift-t"), ("close-tab", "cmd-shift-x")]);
        both.status_row.set_folded(Group::Setup, true);
        assert_eq!(load_from(&path).unwrap(), both);
    }

    #[test]
    fn what_belongs_together_is_brought_together() {
        let mut before = Settings {
            window_size: Some((1200, 800)),
            ..Settings::default()
        };
        before.status_row.set_view(Quick::Usage, false);
        let mut ours = before.clone();
        ours.window_size = Some((1200, 900));
        ours.setup_profile = Some("b".into());
        ours.status_row.move_view(Quick::Team, Quick::Usage);
        // Another copy set profile A up with a Git identity, and shows Usage.
        let mut file = Settings {
            setup_profile: Some("a".into()),
            setup_identity: Some(("Sam".into(), "sam@example.com".into())),
            ..Settings::default()
        };
        ours.bring_changes(&before, &mut file);
        // The height alone changed, and the file had no size.
        assert_eq!(file.window_size, Some((1200, 900)));
        // Profile B does not take A's identity.
        assert_eq!(file.setup_profile.as_deref(), Some("b"));
        assert_eq!(file.setup_identity, None);
        // Moving a hidden view neither hides Usage again nor shows Team.
        let views = |row: &StatusRow| -> Vec<_> {
            row.in_group(Group::Fleet).map(|(kind, _)| kind).collect()
        };
        assert_eq!(views(&file.status_row), views(&ours.status_row));
        assert!(file.status_row.shown().any(|kind| kind == Quick::Usage));
        assert!(!file.status_row.shown().any(|kind| kind == Quick::Team));
    }

    #[test]
    fn a_group_reordered_here_leaves_the_order_of_the_others() {
        let before = StatusRow::default();
        let (mut ours, mut file) = (before.clone(), before.clone());
        file.move_view(Quick::Notes, Quick::Decisions);
        ours.move_view(Quick::Usage, Quick::Plans);
        let mut both = file.clone();
        both.move_view(Quick::Usage, Quick::Plans);
        ours.bring_changes(&before, &mut file);
        for group in Group::ALL {
            assert!(file.in_group(group).eq(both.in_group(group)), "{file:?}");
        }
    }

    #[test]
    fn a_shortcut_another_copy_took_is_refused_and_the_rest_is_saved() {
        use super::super::shortcuts::{Bindings, Command};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        std::fs::write(&path, "").unwrap();
        let mut ours = load_preferences(&path);
        // Another copy gives New tab a new key, and its old one to Split right.
        let old = Bindings::default()
            .chord(Command::NewTab)
            .unwrap()
            .to_text();
        let others =
            Bindings::from_entries([("new-tab", "ctrl-alt-j"), ("split-right", old.as_str())]);
        let mut expected = Settings {
            shortcuts: others,
            ..Settings::default()
        };
        std::fs::write(&path, expected.to_toml()).unwrap();
        // This one still has that key free.
        let next_pane = |chord| Bindings::from_entries([("next-pane", chord)]);
        ours.shortcuts = next_pane("ctrl-alt-j");
        ours.interface_size = 125;
        let refused = save(&ours, &path).unwrap().unwrap();
        assert!(refused.contains("Next pane"), "{refused}");
        expected.interface_size = 125;
        assert_eq!(load_from(&path).unwrap(), expected);
        // The other copy gives the key up: chosen again here, it is saved.
        std::fs::write(&path, "interface_size = 125\n").unwrap();
        assert_eq!(save(&ours, &path).unwrap(), None);
        assert_eq!(load_from(&path).unwrap(), ours);
        std::fs::write(&path, expected.to_toml()).unwrap();
        // Another key for it is saved beside the other copy's.
        ours.shortcuts = next_pane("ctrl-alt-p");
        assert_eq!(save(&ours, &path).unwrap(), None);
        expected.shortcuts = Bindings::from_entries([
            ("new-tab", "ctrl-alt-j"),
            ("split-right", old.as_str()),
            ("next-pane", "ctrl-alt-p"),
        ]);
        assert_eq!(load_from(&path).unwrap(), expected);
    }

    #[test]
    fn a_save_keeps_a_panel_wider_than_a_conversation_may_be() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        std::fs::write(&path, "sidebar_width = 4200\n").unwrap();
        let mut settings = load_preferences(&path);
        settings.interface_size = 125;
        save(&settings, &path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("sidebar_width = 4200"), "{text}");
    }

    #[test]
    fn a_save_keeps_what_this_version_does_not_know() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        std::fs::write(&path, "theme = \"dark\"\n").unwrap();
        let mut settings = load_preferences(&path);
        // A newer version of the app wrote settings and a command of its own.
        let newer = "theme = \"dark\"\nspelling = true\n\n\
             [shortcuts]\ndictate = \"ctrl-alt-9\"\nnew-tab = \"no key\"\n\n\
             [setup]\ndone = true\ntour = 3\n\n\
             [speech]\nvoices = [\"a\", \"b\"]\n";
        std::fs::write(&path, newer).unwrap();
        let saved = |settings: &Settings| -> toml::Table {
            assert_eq!(save(settings, &path).unwrap(), None);
            let text = std::fs::read_to_string(&path).unwrap();
            text.parse().unwrap()
        };
        let is_kept = |saved: &toml::Table| {
            assert_eq!(saved["spelling"].as_bool(), Some(true));
            assert_eq!(saved["shortcuts"]["dictate"].as_str(), Some("ctrl-alt-9"));
            assert_eq!(saved["setup"]["tour"].as_integer(), Some(3));
            assert_eq!(saved["setup"]["done"].as_bool(), Some(true));
            assert_eq!(saved["speech"]["voices"].as_array().unwrap().len(), 2);
            assert_eq!(saved["shortcuts"]["new-tab"].as_str(), Some("no key"));
        };
        settings.interface_size = 125;
        let first = saved(&settings);
        is_kept(&first);
        assert_eq!(first["interface_size"].as_integer(), Some(125));
        // Back at its default, a setting of this version goes from the file.
        settings.interface_size = 100;
        let second = saved(&settings);
        is_kept(&second);
        assert!(!second.contains_key("interface_size"));
    }

    #[test]
    fn a_save_leaves_what_it_does_not_change_as_it_is_written() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        std::fs::write(&path, "").unwrap();
        let mut settings = load_preferences(&path);
        // A newer version's values, and its names in lists, of settings this
        // one has too, and a section that says something by being there.
        let newer = "theme = \"dark\"\nfont_size = 40\nlogging = \"verbose\"\n\n\
             [status_row]\noff = [\"team\", \"later\"]\nfold = [\"setup\", \"later\"]\n\n\
             [speech]\n";
        std::fs::write(&path, newer).unwrap();
        settings.window_size = Some((1400, 900));
        save(&settings, &path).unwrap();
        let table = |text: &str| text.parse::<toml::Table>().unwrap();
        let mut saved = table(&std::fs::read_to_string(&path).unwrap());
        let mut taken = |key| saved.remove(key).and_then(|value| value.as_integer());
        assert_eq!(taken("window_width"), Some(1400));
        assert_eq!(taken("window_height"), Some(900));
        assert_eq!(saved, table(newer));
    }

    /// Such as the acceptance of the terms, which waits for its save.
    #[test]
    fn a_refused_shortcut_does_not_fail_the_save_of_the_rest() {
        use super::super::shortcuts::Bindings;
        let path = path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();
        let mut ours = load_preferences(&path);
        std::fs::write(&path, "[shortcuts]\nnew-tab = \"ctrl-alt-j\"\n").unwrap();
        ours.shortcuts = Bindings::from_entries([("next-pane", "ctrl-alt-j")]);
        ours.interface_size = 125;
        let (told, outcome) = std::sync::mpsc::channel();
        let mut saves = Vec::new();
        for _ in 0..2 {
            let told = told.clone();
            let done = move |result| told.send(result).unwrap();
            spawn_save(ours.clone(), done, |save| {
                saves.push(save);
                Ok(())
            });
        }
        // The later one is written first and answers for the earlier one too.
        while let Some(save) = saves.pop() {
            save();
            let refused = outcome.try_recv().unwrap().expect("the rest is saved");
            assert!(refused.unwrap().contains("Next pane"));
        }
        assert_eq!(load_from(&path).unwrap().interface_size, 125);
    }

    #[test]
    fn a_change_in_a_section_leaves_the_entries_it_is_not_about() {
        use super::super::shortcuts::{Bindings, Command};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        // The key New tab has here anyway, written on another platform where
        // it has another one, and a name in a list this version has not.
        let usual = Bindings::default();
        let usual = usual.chord(Command::NewTab).unwrap().to_text();
        let text = format!(
            "[status_row]\noff = [\"team\", \"later\"]\n\n[shortcuts]\nnew-tab = \"{usual}\"\n"
        );
        std::fs::write(&path, text).unwrap();
        let mut settings = load_preferences(&path);
        settings.status_row.set_folded(Group::Setup, true);
        settings.shortcuts = Bindings::from_entries([("next-pane", "ctrl-alt-j")]);
        save(&settings, &path).unwrap();
        assert_eq!(load_from(&path).unwrap(), settings);
        let saved: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        assert_eq!(saved["shortcuts"]["new-tab"].as_str(), Some(&*usual));
        let off = saved["status_row"]["off"].as_array().unwrap();
        assert!(off.iter().any(|name| name.as_str() == Some("later")));
    }

    #[test]
    fn a_command_left_without_a_key_stays_so_when_another_gives_its_key_up() {
        use super::super::shortcuts::{Bindings, Command};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let usual = Bindings::default();
        let close = usual.chord(Command::ClosePane).unwrap().to_text();
        // From before Close pane had a key: New tab has it, so it has none.
        std::fs::write(&path, format!("[shortcuts]\nnew-tab = \"{close}\"\n")).unwrap();
        let mut settings = load_preferences(&path);
        assert!(settings.shortcuts.chord(Command::ClosePane).is_none());
        settings.shortcuts =
            Bindings::from_entries([("close-pane", ""), ("new-tab", "ctrl-alt-j")]);
        save(&settings, &path).unwrap();
        assert_eq!(load_from(&path).unwrap(), settings);
    }

    #[test]
    fn a_view_hidden_again_stays_hidden_beside_what_is_not_known() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        std::fs::write(&path, "[status_row]\ncompact = true\noff = []\n").unwrap();
        let mut settings = load_preferences(&path);
        assert!(settings.status_row.shown().any(|kind| kind == Quick::Team));
        // The row is then what it is without a file.
        settings.status_row.set_view(Quick::Team, false);
        assert_eq!(settings.status_row, StatusRow::default());
        save(&settings, &path).unwrap();
        assert_eq!(load_from(&path).unwrap(), settings);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("compact = true"), "{text}");
    }

    #[test]
    fn terms_of_an_earlier_version_in_the_file_do_not_hold_a_new_acceptance_back() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let mut ours = load_preferences(&path);
        let earlier = Settings {
            terms: Some(("2025-01-01".into(), "2026-12-02T00:00:00Z".into())),
            ..Settings::default()
        };
        std::fs::write(&path, earlier.to_toml()).unwrap();
        ours.terms = Some((
            super::super::terms::VERSION.to_owned(),
            "2026-12-01T00:00:00Z".into(),
        ));
        save(&ours, &path).unwrap();
        assert_eq!(load_from(&path).unwrap().terms, ours.terms);
    }

    #[test]
    fn an_acceptance_from_the_earlier_folders_never_replaces_a_saved_one() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.toml");
        let accepted = |at: &str| Some((super::super::terms::VERSION.to_owned(), at.to_owned()));
        let receipt = serde_json::json!({ "terms": accepted("2026-10-01T00:00:00Z") });
        let beside = directory.path().join("earlier-folder-acceptance.json");
        std::fs::write(beside, receipt.to_string()).unwrap();
        std::fs::write(&path, "").unwrap();
        let mut settings = load_preferences(&path);
        assert_eq!(settings.terms, accepted("2026-10-01T00:00:00Z"));
        // The first save copies it into the settings.
        settings.interface_size = 125;
        save(&settings, &path).unwrap();
        assert_eq!(load_from(&path).unwrap().terms, settings.terms);
        // Started again without one there, a newer one is saved meanwhile.
        std::fs::write(&path, "").unwrap();
        let mut settings = load_preferences(&path);
        let newer = Settings {
            terms: accepted("2026-12-01T00:00:00Z"),
            ..Settings::default()
        };
        std::fs::write(&path, newer.to_toml()).unwrap();
        settings.interface_size = 125;
        save(&settings, &path).unwrap();
        assert_eq!(load_from(&path).unwrap().terms, newer.terms);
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
    fn settings_toml_round_trips_valid_values_and_ignores_invalid_or_out_of_range_fields() {
        let size = &super::super::design::builtin(false).size;
        let sidebar = *sidebar_widths_in(size).start() + 10;
        let conversation = *conversation_widths_in(size).start() + 20;
        let settings = Settings {
            logging: crate::diagnostics::Level::Debug,
            theme: "light".into(),
            font_size: 15.0,
            interface_size: 125,
            shortcuts: super::super::shortcuts::Bindings::from_entries([(
                "new-tab",
                "cmd-shift-t",
            )]),
            sidebar_width: Some(sidebar),
            sidebar_collapsed: true,
            conversation_width: Some(conversation),
            window_size: Some((1400, 900)),
            window_maximized: true,
            pane_headers: PaneHeaders::Hover,
            status_row: {
                let mut row = StatusRow::default();
                row.move_view(Quick::Team, Quick::Plans);
                row.set_view(Quick::Team, true);
                row.set_view(Quick::Usage, false);
                row.set_folded(Group::Setup, true);
                row.set_folded(Group::ForYou, true);
                row
            },
            intro_seen: true,
            setup_done: true,
            setup_core: true,
            setup_profile: Some("prof_1-a".into()),
            setup_identity: Some(("Ada \"L\"".into(), String::new())),
            terms: Some(("2026-01".into(), "2026-01-02T03:04:05Z".into())),
        };
        let parsed = Settings::parse(&settings.to_toml());
        assert_eq!(parsed, settings);

        // Malformed TOML falls back entirely to defaults.
        assert_eq!(Settings::parse("theme = ["), Settings::default());

        // The status row keeps the views it names in their order, once,
        // and shows the views it does not name after them. Names it no
        // longer knows, as the old Agents switch and Saved, are passed over.
        let row = Settings::parse(
            "[status_row]\norder = ['usage', 'notes', 'usage', 'decisions']\noff = ['decisions', 'presence', 'agents_switch', 'saved']\nfold = ['setup', 'gone']\n",
        )
        .status_row;
        assert_eq!(
            row.views,
            [
                (Quick::Usage, true),
                (Quick::Notes, true),
                (Quick::Decisions, false),
                (Quick::Responses, true),
                (Quick::Plans, true),
                (Quick::Activity, true),
                (Quick::Interactions, true),
                (Quick::Team, true),
                (Quick::Reviews, true),
                (Quick::Access, true),
                (Quick::Skills, true),
                (Quick::Policies, true),
            ]
        );
        assert!(!row.presence);
        assert_eq!(row.folded, [Group::Setup]);
        assert!(!row.to_toml().contains("agents_switch"));

        // A view moves only within its own group.
        let mut moved = row.clone();
        moved.move_view(Quick::Team, Quick::Decisions);
        assert_eq!(moved, row);

        // Parsing without saved widths avoids resolving theme sizes on startup.
        let mut resolved = false;
        let no_widths =
            Settings::parse_with_theme_size("theme = 'light'\nfont_size = 12\n", |_| {
                resolved = true;
                size.clone()
            });
        assert!(!resolved);
        assert_eq!(no_widths.theme, "light");
        assert_eq!(no_widths.font_size, 12.0);

        // Invalid or out-of-range fields revert to defaults while valid siblings keep parsing.
        let low_sidebar = sidebar_widths_in(size).start().saturating_sub(1);
        let high_conversation = *conversation_widths_in(size).end() + 1;
        let mixed = format!(
            "logging = 'verbose'\n\
             theme = '../escape'\n\
             font_size = 8\n\
             interface_size = 105\n\
             sidebar_width = {low_sidebar}\n\
             conversation_width = {high_conversation}\n\
             window_width = 100000\n\
             window_height = 900\n\
             pane_headers = 'sometimes'\n\
             [setup]\n\
             intro_seen = true\n\
             profile = 'bad/id'\n\
             git_name = 'Only Name'\n\
             [terms]\n\
             version = 'v1'\n\
             accepted_at = \"bad\\u0007time\"\n"
        );
        let parsed = Settings::parse(&mixed);
        let defaults = Settings::default();
        assert_eq!(parsed.logging, defaults.logging);
        assert_eq!(parsed.theme, defaults.theme);
        assert_eq!(parsed.font_size, defaults.font_size);
        assert_eq!(parsed.interface_size, defaults.interface_size);
        assert_eq!(parsed.sidebar_width, None);
        assert_eq!(parsed.conversation_width, None);
        assert_eq!(parsed.window_size, None);
        assert_eq!(parsed.pane_headers, defaults.pane_headers);
        assert!(parsed.intro_seen);
        assert!(!parsed.setup_done);
        assert_eq!(parsed.setup_profile, None);
        assert_eq!(parsed.setup_identity, None);
        assert_eq!(parsed.terms, None);
    }

    #[test]
    fn settings_path_prefers_xdg_then_home_then_account_directory() {
        assert_eq!(
            path_from(Some("/xdg".into()), Some("/home/u".into()), || Some(
                PathBuf::from("/acct")
            ),),
            Some(PathBuf::from("/xdg/agent-interface/settings.toml"))
        );
        assert_eq!(
            path_from(Some("".into()), Some("/home/u".into()), || Some(
                PathBuf::from("/acct")
            ),),
            Some(PathBuf::from(
                "/home/u/.config/agent-interface/settings.toml"
            ))
        );
        assert_eq!(
            path_from(None, Some("".into()), || Some(PathBuf::from("/acct"))),
            Some(PathBuf::from("/acct/.config/agent-interface/settings.toml"))
        );
        assert_eq!(path_from(None, None, || None), None);
    }

    #[test]
    fn long_setup_identity_survives_save_and_oversized_save_leaves_existing_file_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let long_name = "A".repeat(1500);
        let long_email = format!("{}@example.com", "b".repeat(1500));
        let settings = Settings {
            setup_identity: Some((long_name.clone(), long_email.clone())),
            ..Settings::default()
        };
        save(&settings, &path).unwrap();
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.setup_identity, Some((long_name, long_email)));
        let original = std::fs::read(&path).unwrap();

        let oversized = Settings {
            setup_identity: Some(("x".repeat(MAX_SETTINGS_BYTES), String::new())),
            ..Settings::default()
        };
        let error = save(&oversized, &path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("64 KiB"));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("settings.toml")]);
    }
}
