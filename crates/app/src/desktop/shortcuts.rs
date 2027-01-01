//! Configurable keyboard shortcuts for workspace commands.
//!
//! Each command has a default chord; the settings file can replace it. Keys
//! the terminal or the application menu own (copy, paste, numbered selection,
//! Settings, New Window, Open Library, Quit) stay fixed.

use std::{
    collections::{HashMap, HashSet},
    sync::{LazyLock, RwLock},
};

/// Whether the platform command modifier (Cmd on macOS, Ctrl elsewhere) is held.
pub(super) fn command_modifier(mods: gpui::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        mods.platform
    } else {
        mods.control
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    NewTab,
    CloseTab,
    ClosePane,
    Detach,
    SplitRight,
    SplitBelow,
    Attach,
    RenameTab,
    NextPane,
    PreviousPane,
    NextTab,
    PreviousTab,
    FocusPane,
    NewWorkspace,
    RenameWorkspace,
    NextWorkspace,
    PreviousWorkspace,
    FocusPanel,
    Jump,
    Find,
}

/// Every configurable command: its settings key, label, group and default.
pub const COMMANDS: &[(Command, &str, &str, &str, &str)] = &[
    (Command::NewTab, "new-tab", "New tab", "Tabs", "cmd-t"),
    (
        Command::CloseTab,
        "close-tab",
        "Close tab",
        "Tabs",
        "cmd-shift-w",
    ),
    (
        Command::ClosePane,
        "close-pane",
        "Close pane",
        "Panes",
        "cmd-w",
    ),
    (
        Command::Detach,
        "detach",
        "Detach pane contents",
        "Panes",
        "cmd-shift-x",
    ),
    (
        Command::SplitRight,
        "split-right",
        "Split right",
        "Panes",
        "cmd-d",
    ),
    (
        Command::SplitBelow,
        "split-below",
        "Split below",
        "Panes",
        "cmd-shift-d",
    ),
    (
        Command::Attach,
        "attach",
        "Attach session to pane",
        "Panes",
        "cmd-shift-a",
    ),
    (
        Command::RenameTab,
        "rename-tab",
        "Rename tab",
        "Tabs",
        "cmd-r",
    ),
    (
        Command::NextPane,
        "next-pane",
        "Next pane",
        "Panes",
        "cmd-]",
    ),
    (
        Command::PreviousPane,
        "previous-pane",
        "Previous pane",
        "Panes",
        "cmd-[",
    ),
    (
        Command::NextTab,
        "next-tab",
        "Next tab",
        "Tabs",
        "cmd-shift-]",
    ),
    (
        Command::PreviousTab,
        "previous-tab",
        "Previous tab",
        "Tabs",
        "cmd-shift-[",
    ),
    (
        Command::FocusPane,
        "focus-pane",
        "Expand pane / restore layout",
        "Panes",
        "cmd-shift-enter",
    ),
    (
        Command::NewWorkspace,
        "new-workspace",
        "New workspace",
        "Workspaces",
        "cmd-shift-n",
    ),
    (
        Command::RenameWorkspace,
        "rename-workspace",
        "Rename workspace",
        "Workspaces",
        "cmd-shift-r",
    ),
    (
        Command::NextWorkspace,
        "next-workspace",
        "Next workspace",
        "Workspaces",
        "cmd-alt-right",
    ),
    (
        Command::PreviousWorkspace,
        "previous-workspace",
        "Previous workspace",
        "Workspaces",
        "cmd-alt-left",
    ),
    (
        Command::FocusPanel,
        "focus-panel",
        "Focus the panel",
        "Navigation",
        "cmd-b",
    ),
    (
        Command::Jump,
        "jump",
        "Jump to tab, pane or agent",
        "Navigation",
        "cmd-k",
    ),
    (
        Command::Find,
        "find",
        "Find in terminal",
        "Terminal",
        "cmd-f",
    ),
];

/// Shipped Linux equivalents only. Saved chords keep their literal meaning.
/// Avoid Super and Ctrl-Alt-arrow keys owned by common desktop environments.
pub fn platform_key(mac: &str) -> &str {
    if cfg!(target_os = "macos") {
        return mac;
    }
    match mac {
        "cmd-t" => "ctrl-shift-t",
        "cmd-d" => "ctrl-shift-d",
        "cmd-shift-d" => "ctrl-shift-e",
        "cmd-shift-a" => "ctrl-shift-a",
        "cmd-r" => "ctrl-shift-r",
        "cmd-]" => "ctrl-shift-]",
        "cmd-[" => "ctrl-shift-[",
        "cmd-shift-]" => "ctrl-pagedown",
        "cmd-shift-[" => "ctrl-pageup",
        "cmd-shift-enter" => "ctrl-shift-enter",
        "cmd-shift-n" => "ctrl-alt-shift-n",
        "cmd-shift-r" => "ctrl-alt-shift-r",
        "cmd-alt-right" => "ctrl-shift-pagedown",
        "cmd-alt-left" => "ctrl-shift-pageup",
        "cmd-b" => "ctrl-shift-b",
        "cmd-k" => "ctrl-shift-k",
        "cmd-f" => "ctrl-shift-f",
        "cmd-q" => "ctrl-shift-q",
        "cmd-n" => "ctrl-shift-n",
        "cmd-o" => "ctrl-shift-o",
        "cmd-w" => "ctrl-shift-w",
        "cmd-shift-w" => "ctrl-alt-shift-w",
        "cmd-shift-x" => "ctrl-shift-x",
        "cmd-," => "ctrl-,",
        "cmd-c" => "ctrl-shift-c",
        "cmd-v" => "ctrl-shift-v",
        _ => mac,
    }
}

/// Fixed numbered selection: the number and whether it selects a workspace.
pub fn numbered(key: &gpui::Keystroke) -> Option<(usize, bool)> {
    let mods = key.modifiers;
    if mods.function || mods.shift {
        return None;
    }
    let workspace = if cfg!(target_os = "macos") {
        if !mods.platform || mods.control {
            return None;
        }
        mods.alt
    } else {
        if !mods.alt || mods.platform {
            return None;
        }
        mods.control
    };
    let number = key.key.parse().ok()?;
    (1..=9).contains(&number).then_some((number, workspace))
}

/// Keys a command may not take, because something else always owns them.
const RESERVED: &[&str] = &[
    "cmd-c",
    "cmd-v",
    "cmd-q",
    "cmd-n",
    "cmd-o",
    "cmd-,",
    "ctrl-shift-c",
    "ctrl-shift-v",
    // Linux terminals copy with it; no Mac keyboard has the key.
    "ctrl-insert",
];

/// One key with its modifiers, independent of keyboard-layout shifting.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: String,
}

impl Chord {
    /// Parse `cmd-shift-]` style text. The last part is the key.
    pub fn parse(text: &str) -> Option<Self> {
        let (modifiers, key) = match text.strip_suffix("--") {
            Some(rest) => (rest, "-"),
            None => text.rsplit_once('-').unwrap_or(("", text)),
        };
        let mut chord = Self::from_key(key)?;
        for modifier in modifiers.split('-').filter(|part| !part.is_empty()) {
            match modifier {
                "cmd" => chord.cmd = true,
                "ctrl" => chord.ctrl = true,
                "alt" => chord.alt = true,
                "shift" => chord.shift = true,
                _ => return None,
            }
        }
        Some(chord)
    }

    fn from_key(key: &str) -> Option<Self> {
        if key.is_empty() || key.chars().any(char::is_whitespace) {
            return None;
        }
        // Shifted punctuation arrives as the character it produces.
        let unshifted = match key {
            "{" => Some("["),
            "}" => Some("]"),
            "!" => Some("1"),
            "@" => Some("2"),
            "#" => Some("3"),
            "$" => Some("4"),
            "%" => Some("5"),
            "^" => Some("6"),
            "&" => Some("7"),
            "*" => Some("8"),
            "(" => Some("9"),
            ")" => Some("0"),
            "_" => Some("-"),
            "+" => Some("="),
            "|" => Some("\\"),
            ":" => Some(";"),
            "\"" => Some("'"),
            "<" => Some(","),
            ">" => Some("."),
            "?" => Some("/"),
            "~" => Some("`"),
            _ => None,
        };
        Some(Self {
            cmd: false,
            ctrl: false,
            alt: false,
            shift: unshifted.is_some(),
            // Only ASCII letters fold: other layouts can report a shifted and
            // an unshifted key as distinct characters without a Shift flag.
            key: unshifted.unwrap_or(key).to_ascii_lowercase(),
        })
    }

    /// The chord a key press stands for. Fn combinations have none: they
    /// cannot be saved, so they never run a command.
    pub fn from_keystroke(keystroke: &gpui::Keystroke) -> Option<Self> {
        let modifiers = keystroke.modifiers;
        if modifiers.function {
            return None;
        }
        let mut chord = Self::from_key(&keystroke.key)?;
        chord.cmd = modifiers.platform;
        chord.ctrl = modifiers.control;
        chord.alt = modifiers.alt;
        chord.shift |= modifiers.shift;
        Some(chord)
    }

    /// The settings-file spelling, which [`Chord::parse`] reads back.
    pub fn to_text(&self) -> String {
        let mut text = String::new();
        for (on, name) in [
            (self.cmd, "cmd-"),
            (self.ctrl, "ctrl-"),
            (self.alt, "alt-"),
            (self.shift, "shift-"),
        ] {
            if on {
                text.push_str(name);
            }
        }
        text.push_str(&self.key);
        text
    }

    /// The menu spelling, such as `⌘⇧]`.
    pub fn label(&self) -> String {
        let mut label = String::new();
        if !cfg!(target_os = "macos") {
            for (on, name) in [
                (self.ctrl, "Ctrl+"),
                (self.alt, "Alt+"),
                (self.shift, "Shift+"),
                (self.cmd, "Super+"),
            ] {
                if on {
                    label.push_str(name);
                }
            }
            match self.key.as_str() {
                "pageup" => label.push_str("PgUp"),
                "pagedown" => label.push_str("PgDn"),
                key => label.push_str(&key.to_ascii_uppercase()),
            }
            return label;
        }
        for (on, glyph) in [
            (self.ctrl, "⌃"),
            (self.alt, "⌥"),
            (self.shift, "⇧"),
            (self.cmd, "⌘"),
        ] {
            if on {
                label.push_str(glyph);
            }
        }
        label.push_str(match self.key.as_str() {
            "enter" => "↩",
            "left" => "←",
            "right" => "→",
            "up" => "↑",
            "down" => "↓",
            "escape" => "⎋",
            "tab" => "⇥",
            "space" => "Space",
            "backspace" => "⌫",
            "delete" => "⌦",
            key => return label + &key.to_ascii_uppercase(),
        });
        label
    }

    /// Why this chord cannot be a command's shortcut, if it cannot.
    pub fn unusable(&self) -> Option<&'static str> {
        if !self.cmd && !self.ctrl && !self.alt {
            return Some(if cfg!(target_os = "macos") {
                "Use ⌘, ⌃ or ⌥ so typing in terminals is not affected"
            } else {
                "Use Ctrl, Alt or Super so typing in terminals is not affected"
            });
        }
        if RESERVED
            .iter()
            .any(|reserved| *reserved == self.to_text() || platform_key(reserved) == self.to_text())
        {
            return Some("That key belongs to copy, paste or the application menu");
        }
        let numbered_modifiers = if cfg!(target_os = "macos") {
            self.cmd && !self.ctrl
        } else {
            self.alt && !self.cmd
        };
        if numbered_modifiers
            && !self.shift
            && self.key.len() == 1
            && self.key.as_bytes()[0].is_ascii_digit()
        {
            return Some(if cfg!(target_os = "macos") {
                "⌘ and ⌘⌥ with a number select tabs and workspaces"
            } else {
                "Alt and Ctrl+Alt with a number select tabs and workspaces"
            });
        }
        None
    }
}

/// Assigned chords. A new command may be unassigned after an upgrade if its
/// default was already used by a saved shortcut.
#[derive(Clone, Debug, PartialEq)]
pub struct Bindings(HashMap<Command, Chord>);

impl Default for Bindings {
    fn default() -> Self {
        Self(
            COMMANDS
                .iter()
                .map(|(command, _, _, _, default)| {
                    (
                        *command,
                        Chord::parse(platform_key(default)).expect("valid default shortcut"),
                    )
                })
                .collect(),
        )
    }
}

impl Bindings {
    pub fn chord(&self, command: Command) -> Option<&Chord> {
        self.0.get(&command)
    }

    /// Bring each command whose chord changed from `before` to these into
    /// `file`, but for one whose chord another command has there: both keep
    /// what `file` gave them, and the command is answered. Two with one chord
    /// would lose it, and more with it, as the file is next read.
    pub(super) fn bring_changes(&self, before: &Self, file: &mut Self) -> Vec<Command> {
        let saved = file.clone();
        let mut changed: Vec<Command> = COMMANDS
            .iter()
            .map(|(command, ..)| *command)
            .filter(|command| self.0.get(command) != before.0.get(command))
            .collect();
        for command in &changed {
            file.take_from(self, *command);
        }
        // The saved ones never clash, so each clash has a change in it, and
        // taking that back can make another one clash.
        let mut refused = Vec::new();
        while let Some(at) = changed.iter().position(|command| file.clashes(*command)) {
            let command = changed.remove(at);
            file.take_from(&saved, command);
            refused.push(command);
        }
        refused
    }

    /// Give `command` the chord it has in `other`, or none.
    fn take_from(&mut self, other: &Self, command: Command) {
        match other.0.get(&command) {
            Some(chord) => self.0.insert(command, chord.clone()),
            None => self.0.remove(&command),
        };
    }

    /// Give each of `commands` the chord it had `before`.
    pub(super) fn take_back(&mut self, commands: &[Command], before: &Self) {
        for command in commands {
            self.take_from(before, *command);
        }
    }

    /// Whether the settings file may keep `text` for the command `id`: it
    /// says what these bindings have, or this version has no such command.
    pub(super) fn holds(&self, id: &str, text: Option<&str>) -> bool {
        let Some((command, ..)) = COMMANDS.iter().find(|(_, known, ..)| *known == id) else {
            return true;
        };
        match (self.0.get(command), text) {
            (Some(chord), Some(text)) => Chord::parse(text).as_ref() == Some(chord),
            (None, text) => text == Some(""),
            (Some(_), None) => false,
        }
    }

    /// Whether another command has the chord of `command` too.
    fn clashes(&self, command: Command) -> bool {
        self.0.get(&command).is_some_and(|chord| {
            self.0
                .iter()
                .any(|(other, bound)| *other != command && bound == chord)
        })
    }

    /// What to say of the `commands` that [`Self::bring_changes`] refused.
    pub(super) fn refusal(&self, commands: &[Command]) -> Option<String> {
        let names: Vec<String> = COMMANDS
            .iter()
            .filter(|(command, ..)| commands.contains(command))
            .map(|(command, _, label, ..)| match self.0.get(command) {
                Some(chord) => format!("{} for {label}", chord.label()),
                None => (*label).to_owned(),
            })
            .collect();
        (!names.is_empty()).then(|| {
            format!(
                "{}, as another open copy of the app uses the key",
                names.join(", ")
            )
        })
    }

    /// The command a key press runs.
    pub fn command_for(&self, keystroke: &gpui::Keystroke) -> Option<Command> {
        let chord = Chord::from_keystroke(keystroke)?;
        self.0
            .iter()
            .find(|(_, bound)| **bound == chord)
            .map(|(command, _)| *command)
    }

    /// Give `command` a new chord, refusing one another command already uses.
    pub fn assign(&mut self, command: Command, chord: Chord) -> Result<(), String> {
        if let Some(reason) = chord.unusable() {
            return Err(reason.into());
        }
        if let Some((other, ..)) = COMMANDS
            .iter()
            .find(|(other, ..)| *other != command && self.0.get(other) == Some(&chord))
        {
            let label = COMMANDS
                .iter()
                .find(|(candidate, ..)| candidate == other)
                .map_or("another command", |(_, _, label, ..)| label);
            return Err(format!("{} is already used by {label}", chord.label()));
        }
        self.0.insert(command, chord);
        Ok(())
    }

    /// Commands whose chord differs from the default, as settings entries.
    pub fn changed(&self) -> Vec<(&'static str, String)> {
        let defaults = Self::default();
        COMMANDS
            .iter()
            .filter(|(command, ..)| self.0.get(command) != defaults.0.get(command))
            .map(|(command, id, ..)| {
                (
                    *id,
                    self.0.get(command).map(Chord::to_text).unwrap_or_default(),
                )
            })
            .collect()
    }

    /// Apply saved entries together, so two commands may swap keys. Unknown
    /// commands and unusable chords are ignored; a saved chord that clashes
    /// with another command's returns that command to its default. New commands
    /// yield their defaults to saved shortcuts instead; an empty entry preserves
    /// that unassigned state on the next load.
    pub fn from_entries<'a>(entries: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let defaults = Self::default();
        let mut bindings = defaults.clone();
        let mut saved = HashSet::new();
        for (id, text) in entries {
            let Some((command, ..)) = COMMANDS.iter().find(|(_, candidate, ..)| *candidate == id)
            else {
                continue;
            };
            if text.is_empty() {
                bindings.0.remove(command);
                saved.insert(*command);
            } else if let Some(chord) = Chord::parse(text)
                && chord.unusable().is_none()
            {
                bindings.0.insert(*command, chord);
                saved.insert(*command);
            }
        }
        for command in [
            Command::ClosePane,
            Command::CloseTab,
            Command::Detach,
            Command::Find,
        ] {
            if !saved.contains(&command)
                && bindings.0.iter().any(|(other, chord)| {
                    *other != command && saved.contains(other) && *chord == defaults.0[&command]
                })
            {
                bindings.0.remove(&command);
            }
        }
        while let Some(command) = COMMANDS
            .iter()
            .map(|(command, ..)| *command)
            .find(|command| {
                bindings.0.get(command).is_some_and(|bound| {
                    *bound != defaults.0[command]
                        && bindings
                            .0
                            .iter()
                            .any(|(other, chord)| other != command && chord == bound)
                })
            })
        {
            bindings.0.insert(command, defaults.0[&command].clone());
        }
        bindings
    }
}

static CURRENT: LazyLock<RwLock<Bindings>> = LazyLock::new(|| RwLock::new(Bindings::default()));

/// The bindings every window uses now.
pub fn current() -> Bindings {
    CURRENT
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
}

pub fn set(bindings: Bindings) {
    *CURRENT.write().unwrap_or_else(|error| error.into_inner()) = bindings;
}

/// The command a key press runs with the current bindings.
pub fn command_for(keystroke: &gpui::Keystroke) -> Option<Command> {
    CURRENT
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .command_for(keystroke)
}

/// The command a key press runs while a page, a quick view or Jump has the keys.
/// Finding text is a terminal's alone: the page may have its own, and the others
/// keep the keys.
pub fn command_over_page(keystroke: &gpui::Keystroke) -> Option<Command> {
    command_for(keystroke).filter(|command| *command != Command::Find)
}

/// A command's current key, as menus show it.
pub fn label(command: Command) -> String {
    CURRENT
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .chord(command)
        .map_or_else(|| "Not assigned".into(), Chord::label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_keeps_the_key_that_finds_text_in_a_terminal() {
        let pressed = |mac| gpui::Keystroke::parse(platform_key(mac)).unwrap();
        assert_eq!(command_for(&pressed("cmd-f")), Some(Command::Find));
        assert_eq!(command_over_page(&pressed("cmd-f")), None);
        assert_eq!(command_over_page(&pressed("cmd-k")), Some(Command::Jump));
    }

    #[test]
    fn assignments_refuse_clashes_and_reserved_keys_and_save_only_changes() {
        let mut bindings = Bindings::default();
        let chord = |text| Chord::parse(text).unwrap();
        assert!(
            bindings
                .assign(Command::NewTab, chord(platform_key("cmd-d")))
                .is_err()
        );
        assert!(bindings.assign(Command::NewTab, chord("cmd-c")).is_err());
        assert!(bindings.assign(Command::NewTab, chord("x")).is_err());
        assert!(
            bindings
                .assign(
                    Command::NewTab,
                    chord(if cfg!(target_os = "macos") {
                        "cmd-3"
                    } else {
                        "alt-3"
                    })
                )
                .is_err()
        );
        assert!(
            bindings
                .assign(Command::NewTab, chord("ctrl-alt-t"))
                .is_ok()
        );
        assert_eq!(
            bindings.changed(),
            vec![("new-tab", "ctrl-alt-t".to_owned())]
        );
        let restored = Bindings::from_entries([("new-tab", "ctrl-alt-t"), ("unknown", "cmd-k")]);
        assert_eq!(restored, bindings);
        assert_eq!(
            Bindings::from_entries([("split-right", platform_key("cmd-t"))]),
            Bindings::default()
        );
        let swapped = Bindings::from_entries([("new-tab", "cmd-d"), ("split-right", "cmd-t")]);
        assert_eq!(swapped.chord(Command::NewTab), Some(&chord("cmd-d")));
        assert_eq!(swapped.chord(Command::SplitRight), Some(&chord("cmd-t")));
    }
}
