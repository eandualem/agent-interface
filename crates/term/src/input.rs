//! Input encoded against the destination terminal's current modes.

use std::io;

use crate::{Error, Terminal};
use libghostty_vt::{
    key::{Action, Key, Mods},
    mouse, paste,
    terminal::{Mode, ScrollViewport},
};

/// A keyboard event independent of the native UI framework.
#[derive(Clone, Debug, Default)]
pub struct KeyPress {
    /// Logical character or normalized name: enter, backspace, tab, escape,
    /// up/down/left/right, home/end, pageup/pagedown, delete/insert, f1 through f25.
    pub key: String,
    /// Committed text before Control transformations, when supplied by the OS.
    pub text: Option<String>,
    /// Shift modifier.
    pub shift: bool,
    /// Control modifier.
    pub control: bool,
    /// Alt/Option modifier.
    pub alt: bool,
    /// A held key is repeating.
    pub repeat: bool,
}

/// Local history navigation, without changing tmux copy mode.
#[derive(Clone, Copy, Debug)]
pub enum Scroll {
    /// Move by rows; negative moves toward earlier output.
    Lines(isize),
    /// Bring rows into sight: if not all of them are, or some stand in the first
    /// `covered` rows of the view, the first of them goes to its middle, or
    /// above it where the last would not be in sight. They are numbered as
    /// [`crate::Screen::top`] numbers them in this
    /// [`crate::Screen::history_epoch`]; in another one it does nothing.
    Show {
        /// The first row.
        row: usize,
        /// The row after the last.
        end: usize,
        /// How many rows at the top of the view don't count as in sight.
        covered: usize,
        /// The epoch they were numbered in.
        epoch: u64,
    },
    /// Show the oldest retained output.
    Top,
    /// Return to the live screen.
    Bottom,
}

/// A pointer within a rendered pane, with device-pixel cell dimensions.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pointer {
    /// Horizontal position in cell units, relative to the pane.
    pub x: f32,
    /// Vertical position in cell units, relative to the pane.
    pub y: f32,
    /// Columns at the time of the event.
    pub cols: u16,
    /// Rows at the time of the event.
    pub rows: u16,
    /// Rendered cell width in device pixels.
    pub cell_width: u32,
    /// Rendered cell height in device pixels.
    pub cell_height: u32,
    /// Shift keeps mouse gestures local to the viewer.
    pub shift: bool,
    /// Control modifier.
    pub control: bool,
    /// Alt/Option modifier.
    pub alt: bool,
    /// Identity of a continuous wheel gesture; absent for discrete wheel ticks.
    pub gesture: Option<u64>,
}

/// Mouse buttons forwarded for ordinary clicks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    /// Primary button.
    Left,
    /// Middle button.
    Middle,
    /// Secondary button.
    Right,
}

/// One phase of an application-owned pointer gesture.
#[derive(Clone, Copy, Debug)]
pub enum MouseAction {
    /// Start a button gesture in the application.
    Press(Button),
    /// Move, with the held button or none for hover tracking.
    Move(Option<Button>),
    /// End a previously accepted button gesture.
    Release(Button),
}

/// One ordered user input operation. App shortcuts are handled before this.
#[derive(Clone, Debug)]
pub enum Input {
    /// A key event to encode using the pane's current modes.
    Key(KeyPress),
    /// Clipboard text; the engine sanitizes control bytes and brackets it when enabled.
    Paste(String),
    /// Text set at the prompt for the user to send, such as a dropped note:
    /// pasted like [`Input::Paste`], but text with a line ending is refused
    /// unless the program takes bracketed paste, so no line runs on its own.
    Place(String),
    /// Scroll this viewer through the pane's retained history.
    Scroll(Scroll),
    /// Wheel rows: negative is up. Programs with mouse reporting receive it;
    /// otherwise it navigates local history.
    Wheel(Pointer, isize),
    /// Pointer motion and button phases, encoded in order on the terminal worker.
    Mouse(Pointer, MouseAction),
}

impl Input {
    /// Text bytes or a conservative wire-size estimate, for bounded queues.
    pub fn size(&self) -> usize {
        match self {
            Self::Key(key) => key.key.len() + key.text.as_ref().map_or(0, String::len),
            Self::Paste(text) | Self::Place(text) => text.len(),
            Self::Scroll(_) => 0,
            Self::Wheel(_, rows) => rows.unsigned_abs().saturating_mul(64),
            Self::Mouse(_, _) => 64,
        }
    }
}

/// Bound per-chunk paste scratch buffers so arbitrarily large pastes stream in
/// constant memory.
const PASTE_CHUNK: usize = 16 * 1024;
const BRACKET_START: &[u8] = b"\x1b[200~";
const BRACKET_END: &[u8] = b"\x1b[201~";

/// Encode `text` in bounded chunks for `bracketed` paste mode, keeping UTF-8
/// characters and `\r\n` pairs intact and emitting one bracket pair when
/// `bracketed` is true. Stops immediately if `emit` returns an error.
pub fn stream_paste(
    text: &str,
    bracketed: bool,
    emit: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    stream_paste_chunked(text, bracketed, PASTE_CHUNK, emit)
}

fn stream_paste_chunked(
    text: &str,
    bracketed: bool,
    chunk_size: usize,
    mut emit: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let chunk_size = chunk_size.max(4);
    let cap = text.len().min(chunk_size);
    let mut scratch_in = Vec::with_capacity(cap);
    let mut scratch_out = vec![0u8; cap + BRACKET_START.len() + BRACKET_END.len()];
    let mut remaining = text;
    let mut first = true;

    loop {
        let mut split = if remaining.len() <= chunk_size {
            remaining.len()
        } else {
            remaining.floor_char_boundary(chunk_size)
        };
        // Keep CRLF intact so unbracketed mode normalizes it to one CR.
        if split > 1
            && remaining.as_bytes()[split - 1] == b'\r'
            && remaining.as_bytes().get(split) == Some(&b'\n')
        {
            split -= 1;
        }
        let (chunk, rest) = remaining.split_at(split);
        let last = rest.is_empty();
        remaining = rest;

        scratch_in.clear();
        scratch_in.extend_from_slice(chunk.as_bytes());
        let length = paste::encode(&mut scratch_in, bracketed, &mut scratch_out)
            .map_err(|error| io::Error::other(Error(error)))?;
        let mut encoded = &scratch_out[..length];
        if bracketed {
            if !first {
                encoded = encoded
                    .strip_prefix(BRACKET_START)
                    .ok_or_else(|| io::Error::other(Error(libghostty_vt::Error::InvalidValue)))?;
            }
            if !last {
                encoded = encoded
                    .strip_suffix(BRACKET_END)
                    .ok_or_else(|| io::Error::other(Error(libghostty_vt::Error::InvalidValue)))?;
            }
        }
        if !encoded.is_empty() {
            emit(encoded)?;
        }
        if last {
            return Ok(());
        }
        first = false;
    }
}

impl Terminal {
    /// Retain gesture ownership while replacing a terminal after capture recovery.
    pub fn inherit_pointer_gestures(&mut self, previous: &Self) {
        self.wheel_owner = previous.wheel_owner;
        self.mouse_button = previous.mouse_button;
    }

    /// Select the source server's extended-key wire format. False is xterm;
    /// true is CSI-u. This is independent of the program's negotiated level.
    pub fn set_extended_keys_csi_u(&mut self, enabled: bool) {
        self.extended_keys_csi_u = enabled;
    }

    /// Whether the source server's extended-key wire format is CSI-u.
    pub fn extended_keys_csi_u(&self) -> bool {
        self.extended_keys_csi_u
    }

    /// Current history row, or none when following the live screen.
    pub fn scrolled_row(&self) -> Result<Option<usize>, Error> {
        let bar = self.engine.scrollbar().map_err(Error)?;
        Ok((bar.offset < bar.total.saturating_sub(bar.len)).then_some(bar.offset as usize))
    }

    /// Restore a history view after rebuilding terminal state. Rows beyond
    /// retained history are clamped by the engine.
    pub fn restore_scrolled_row(&mut self, row: usize) {
        self.engine.scroll_viewport(ScrollViewport::Row(row));
        self.cached_valid = false;
    }

    fn encode_mouse(
        &mut self,
        pointer: &Pointer,
        button: Option<mouse::Button>,
        action: mouse::Action,
        count: usize,
    ) -> Result<Vec<u8>, Error> {
        // Drawn before the last resize: the cell it names is another's by now.
        if pointer.cols != self.engine.cols().map_err(Error)?
            || pointer.rows != self.engine.rows().map_err(Error)?
        {
            return Ok(Vec::new());
        }
        if pointer.cell_width == 0
            || pointer.cell_height == 0
            || !pointer.x.is_finite()
            || !pointer.y.is_finite()
            || pointer.x < 0.0
            || pointer.y < 0.0
            || pointer.x >= f32::from(pointer.cols)
            || pointer.y >= f32::from(pointer.rows)
        {
            return Err(Error(libghostty_vt::Error::InvalidValue));
        }
        let mut encoder = mouse::Encoder::new().map_err(Error)?;
        encoder
            .set_options_from_terminal(&self.engine)
            .set_any_button_pressed(self.mouse_button.is_some())
            .set_size(mouse::EncoderSize {
                screen_width: u32::from(pointer.cols).saturating_mul(pointer.cell_width),
                screen_height: u32::from(pointer.rows).saturating_mul(pointer.cell_height),
                cell_width: pointer.cell_width,
                cell_height: pointer.cell_height,
                padding_top: 0,
                padding_bottom: 0,
                padding_left: 0,
                padding_right: 0,
            });
        let mut mods = Mods::empty();
        mods.set(Mods::CTRL, pointer.control);
        mods.set(Mods::ALT, pointer.alt);
        let mut event = mouse::Event::new().map_err(Error)?;
        event
            .set_button(button)
            .set_mods(mods)
            .set_position(mouse::Position {
                x: pointer.x * pointer.cell_width as f32,
                y: pointer.y * pointer.cell_height as f32,
            });
        let mut bytes = Vec::new();
        for _ in 0..count {
            event.set_action(action);
            encoder.encode_to_vec(&event, &mut bytes).map_err(Error)?;
        }
        if action == mouse::Action::Motion {
            // Applying terminal options resets libghostty's own last-cell cache.
            // Compare the encoded report instead; pixel-mode positions remain distinct.
            if bytes == self.last_mouse_motion {
                return Ok(Vec::new());
            }
            self.last_mouse_motion.clone_from(&bytes);
        } else {
            self.last_mouse_motion.clear();
        }
        Ok(bytes)
    }

    /// Scroll to the live screen, enforce whole-input multiline paste policy,
    /// and report whether bracketed paste is active for [`stream_paste`].
    pub fn prepare_paste(&mut self, placed: bool, has_newline: bool) -> Result<bool, Error> {
        if self.scrolled_row()?.is_some() {
            self.engine.scroll_viewport(ScrollViewport::Bottom);
            self.cached_valid = false;
        }
        let bracketed = self.engine.mode(Mode::BRACKETED_PASTE).map_err(Error)?;
        if (!self.bracketed_paste_known || (placed && !bracketed)) && has_newline {
            return Err(Error(libghostty_vt::Error::InvalidValue));
        }
        Ok(bracketed)
    }

    /// Encode input on this terminal's owning thread. This sends nothing and
    /// never reads another pane's modes or the system clipboard.
    pub fn encode_input(&mut self, input: &Input) -> Result<Vec<u8>, Error> {
        if matches!(input, Input::Key(_)) && self.scrolled_row()?.is_some() {
            self.engine.scroll_viewport(ScrollViewport::Bottom);
            self.cached_valid = false;
        }
        match input {
            Input::Wheel(pointer, rows) => {
                let local = pointer.shift
                    || self.scrolled_row()?.is_some()
                    || !self.engine.is_mouse_tracking().map_err(Error)?;
                let local = match pointer.gesture {
                    Some(id) => {
                        let local = local
                            || self
                                .wheel_owner
                                .is_some_and(|(previous, local)| previous == id && local);
                        self.wheel_owner = Some((id, local));
                        local
                    }
                    None => local,
                };
                if local {
                    self.engine.scroll_viewport(ScrollViewport::Delta(*rows));
                    self.cached_valid = false;
                    return Ok(Vec::new());
                }
                let button = if *rows < 0 {
                    mouse::Button::Four
                } else {
                    mouse::Button::Five
                };
                self.encode_mouse(
                    pointer,
                    Some(button),
                    mouse::Action::Press,
                    rows.unsigned_abs(),
                )
            }
            Input::Mouse(pointer, action) => {
                let mut pointer = *pointer;
                let pressed = match action {
                    MouseAction::Press(button) => Some(*button),
                    _ => None,
                };
                let (button, action) = match *action {
                    MouseAction::Press(button) => {
                        if pointer.shift
                            || self.mouse_button.is_some()
                            || self.scrolled_row()?.is_some()
                            || !self.engine.is_mouse_tracking().map_err(Error)?
                        {
                            return Ok(Vec::new());
                        }
                        (Some(button), mouse::Action::Press)
                    }
                    MouseAction::Move(button) => {
                        if button != self.mouse_button
                            || self.scrolled_row()?.is_some()
                            || (button.is_none() && pointer.shift)
                        {
                            return Ok(Vec::new());
                        }
                        (button, mouse::Action::Motion)
                    }
                    MouseAction::Release(button) => {
                        if self.mouse_button != Some(button) {
                            return Ok(Vec::new());
                        }
                        self.mouse_button = None;
                        // Release remains deliverable after a resize or entering history.
                        pointer.cols = self.engine.cols().map_err(Error)?;
                        pointer.rows = self.engine.rows().map_err(Error)?;
                        pointer.x = pointer.x.clamp(0.0, f32::from(pointer.cols) - 0.001);
                        pointer.y = pointer.y.clamp(0.0, f32::from(pointer.rows) - 0.001);
                        (Some(button), mouse::Action::Release)
                    }
                };
                let button = button.map(|button| match button {
                    Button::Left => mouse::Button::Left,
                    Button::Middle => mouse::Button::Middle,
                    Button::Right => mouse::Button::Right,
                });
                let bytes = self.encode_mouse(&pointer, button, action, 1)?;
                if !bytes.is_empty()
                    && let Some(button) = pressed
                {
                    self.mouse_button = Some(button);
                }
                Ok(bytes)
            }
            Input::Scroll(scroll) => {
                let to = match scroll {
                    Scroll::Lines(rows) => ScrollViewport::Delta(*rows),
                    Scroll::Show {
                        row,
                        end,
                        covered,
                        epoch,
                    } => {
                        self.refresh_history_epoch()?;
                        let bar = self.engine.scrollbar().map_err(Error)?;
                        let (top, rows) = (self.dropped + bar.offset as usize, bar.len as usize);
                        let in_sight = *row >= top + covered && *end <= top + rows;
                        if self.history_epoch != *epoch || in_sight {
                            return Ok(Vec::new());
                        }
                        let below = rows.saturating_sub(end.saturating_sub(*row));
                        let above = (rows / 2).min(below).max(*covered);
                        let above = above.min(rows.saturating_sub(1));
                        let first = row.saturating_sub(above);
                        ScrollViewport::Row(first.saturating_sub(self.dropped))
                    }
                    Scroll::Top => ScrollViewport::Top,
                    Scroll::Bottom => ScrollViewport::Bottom,
                };
                self.engine.scroll_viewport(to);
                self.cached_valid = false;
                Ok(Vec::new())
            }
            Input::Key(key) => {
                self.key_encoder.set_options_from_terminal(&self.engine);
                let mut mods = Mods::empty();
                mods.set(Mods::SHIFT, key.shift);
                mods.set(Mods::CTRL, key.control);
                mods.set(Mods::ALT, key.alt);
                let character = if key.key == "space" {
                    Some(' ')
                } else {
                    single(&key.key)
                };
                let text = key
                    .text
                    .clone()
                    .or_else(|| {
                        character.map(|ch| {
                            if key.shift {
                                ch.to_uppercase().collect()
                            } else {
                                ch.to_string()
                            }
                        })
                    })
                    .filter(|text| {
                        !text
                            .chars()
                            .any(|ch| ch.is_control() || ('\u{f700}'..='\u{f8ff}').contains(&ch))
                    });
                self.key_event
                    .set_action(if key.repeat {
                        Action::Repeat
                    } else {
                        Action::Press
                    })
                    .set_key(logical_key(&key.key))
                    .set_mods(mods)
                    .set_unshifted_codepoint(character.unwrap_or('\0'))
                    .set_utf8(text);
                let mut encoded = Vec::with_capacity(32);
                self.key_encoder
                    .encode_to_vec(&self.key_event, &mut encoded)
                    .map_err(Error)?;
                // The engine disambiguates a few legacy control keys using
                // CSI-u even without an extended protocol. Literal tmux input
                // must retain the traditional shell bytes in that case.
                if self
                    .engine
                    .kitty_keyboard_flags()
                    .map_err(Error)?
                    .is_empty()
                    && key.control
                    && !key.shift
                    && !key.alt
                    && encoded.starts_with(b"\x1b[")
                    && encoded.ends_with(b"u")
                    && let Some(ch) = character.map(|ch| ch.to_ascii_uppercase())
                {
                    let byte = match ch {
                        '@'..='_' => Some(ch as u8 & 0x1f),
                        ' ' | '2' => Some(0),
                        '?' => Some(0x7f),
                        _ => None,
                    };
                    if let Some(byte) = byte {
                        return Ok(vec![byte]);
                    }
                }
                if self.extended_keys_csi_u
                    && let Some(sequence) = encoded
                        .strip_prefix(b"\x1b[27;")
                        .and_then(|s| s.strip_suffix(b"~"))
                    && let Some(separator) = sequence.iter().position(|&byte| byte == b';')
                {
                    let (mods, code) = sequence.split_at(separator);
                    let mut csi = b"\x1b[".to_vec();
                    csi.extend_from_slice(&code[1..]);
                    csi.push(b';');
                    csi.extend_from_slice(mods);
                    csi.push(b'u');
                    return Ok(csi);
                }
                Ok(encoded)
            }
            Input::Paste(text) | Input::Place(text) => {
                let placed = matches!(input, Input::Place(_));
                let bracketed = self.prepare_paste(placed, text.contains(['\r', '\n']))?;
                let mut bytes = text.as_bytes().to_vec();
                let mut encoded = vec![0; bytes.len().saturating_add(12)];
                let length = paste::encode(&mut bytes, bracketed, &mut encoded).map_err(Error)?;
                encoded.truncate(length);
                Ok(encoded)
            }
        }
    }
}

fn single(value: &str) -> Option<char> {
    let mut chars = value.chars();
    let first = chars.next()?;
    chars.next().is_none().then_some(first)
}

fn logical_key(name: &str) -> Key {
    match name {
        "enter" => Key::Enter,
        "backspace" => Key::Backspace,
        "tab" => Key::Tab,
        "escape" => Key::Escape,
        "space" | " " => Key::Space,
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "delete" => Key::Delete,
        "insert" => Key::Insert,
        "`" => Key::Backquote,
        "\\" => Key::Backslash,
        "[" => Key::BracketLeft,
        "]" => Key::BracketRight,
        "," => Key::Comma,
        "." => Key::Period,
        "=" => Key::Equal,
        "-" => Key::Minus,
        "'" => Key::Quote,
        ";" => Key::Semicolon,
        "/" => Key::Slash,
        _ => {
            if let Some(ch) = single(name) {
                let ch = ch.to_ascii_lowercase();
                if ch.is_ascii_lowercase() {
                    return [
                        Key::A,
                        Key::B,
                        Key::C,
                        Key::D,
                        Key::E,
                        Key::F,
                        Key::G,
                        Key::H,
                        Key::I,
                        Key::J,
                        Key::K,
                        Key::L,
                        Key::M,
                        Key::N,
                        Key::O,
                        Key::P,
                        Key::Q,
                        Key::R,
                        Key::S,
                        Key::T,
                        Key::U,
                        Key::V,
                        Key::W,
                        Key::X,
                        Key::Y,
                        Key::Z,
                    ][ch as usize - 'a' as usize];
                }
                if ch.is_ascii_digit() {
                    return [
                        Key::Digit0,
                        Key::Digit1,
                        Key::Digit2,
                        Key::Digit3,
                        Key::Digit4,
                        Key::Digit5,
                        Key::Digit6,
                        Key::Digit7,
                        Key::Digit8,
                        Key::Digit9,
                    ][ch as usize - '0' as usize];
                }
            }
            if let Some(number) = name.strip_prefix('f').and_then(|n| n.parse::<usize>().ok())
                && (1..=25).contains(&number)
            {
                return [
                    Key::F1,
                    Key::F2,
                    Key::F3,
                    Key::F4,
                    Key::F5,
                    Key::F6,
                    Key::F7,
                    Key::F8,
                    Key::F9,
                    Key::F10,
                    Key::F11,
                    Key::F12,
                    Key::F13,
                    Key::F14,
                    Key::F15,
                    Key::F16,
                    Key::F17,
                    Key::F18,
                    Key::F19,
                    Key::F20,
                    Key::F21,
                    Key::F22,
                    Key::F23,
                    Key::F24,
                    Key::F25,
                ][number - 1];
            }
            Key::Unidentified
        }
    }
}

#[cfg(test)]
pub(crate) fn encode_key_fresh_oracle(terminal: &Terminal, key: &KeyPress) -> Vec<u8> {
    use libghostty_vt::key::{Encoder, Event};

    let mut encoder = Encoder::new().unwrap();
    encoder.set_options_from_terminal(&terminal.engine);
    let mut event = Event::new().unwrap();
    let mut mods = Mods::empty();
    mods.set(Mods::SHIFT, key.shift);
    mods.set(Mods::CTRL, key.control);
    mods.set(Mods::ALT, key.alt);
    event
        .set_action(if key.repeat {
            Action::Repeat
        } else {
            Action::Press
        })
        .set_key(logical_key(&key.key))
        .set_mods(mods);
    let character = if key.key == "space" {
        Some(' ')
    } else {
        single(&key.key)
    };
    if let Some(character) = character {
        event.set_unshifted_codepoint(character);
    }
    let text = key
        .text
        .clone()
        .or_else(|| {
            character.map(|ch| {
                if key.shift {
                    ch.to_uppercase().collect()
                } else {
                    ch.to_string()
                }
            })
        })
        .filter(|text| {
            !text
                .chars()
                .any(|ch| ch.is_control() || ('\u{f700}'..='\u{f8ff}').contains(&ch))
        });
    event.set_utf8(text);
    let mut encoded = Vec::with_capacity(32);
    encoder.encode_to_vec(&event, &mut encoded).unwrap();
    if terminal.engine.kitty_keyboard_flags().unwrap().is_empty()
        && key.control
        && !key.shift
        && !key.alt
        && encoded.starts_with(b"\x1b[")
        && encoded.ends_with(b"u")
        && let Some(ch) = character.map(|ch| ch.to_ascii_uppercase())
    {
        let byte = match ch {
            '@'..='_' => Some(ch as u8 & 0x1f),
            ' ' | '2' => Some(0),
            '?' => Some(0x7f),
            _ => None,
        };
        if let Some(byte) = byte {
            return vec![byte];
        }
    }
    if terminal.extended_keys_csi_u
        && let Some(sequence) = encoded
            .strip_prefix(b"\x1b[27;")
            .and_then(|s| s.strip_suffix(b"~"))
        && let Some(separator) = sequence.iter().position(|&byte| byte == b';')
    {
        let (mods, code) = sequence.split_at(separator);
        let mut csi = b"\x1b[".to_vec();
        csi.extend_from_slice(&code[1..]);
        csi.push(b';');
        csi.extend_from_slice(mods);
        csi.push(b'u');
        return csi;
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_clicks_and_wheels_follow_program_modes_with_local_history_fallback() {
        let mut terminal = Terminal::new(80, 24, 100).unwrap();
        for _ in 0..40 {
            terminal.write(b"history\r\n");
        }
        let pointer = Pointer {
            x: 2.5,
            y: 3.5,
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
            ..Default::default()
        };
        assert!(
            terminal
                .encode_input(&Input::Mouse(pointer, MouseAction::Press(Button::Left)))
                .unwrap()
                .is_empty()
        );
        assert!(
            terminal
                .encode_input(&Input::Wheel(pointer, -1))
                .unwrap()
                .is_empty()
        );
        assert!(terminal.scrolled_row().unwrap().is_some());
        terminal
            .encode_input(&Input::Scroll(Scroll::Bottom))
            .unwrap();
        terminal.write(b"\x1b[?1000h\x1b[?1006h");
        let mut screen = crate::Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        assert!(screen.mouse_input());
        // A read-only viewer keeps the clicks for itself.
        let mut kept = screen.clone();
        kept.keep_mouse_local();
        assert!(!kept.mouse_input());
        assert_eq!(
            terminal
                .encode_input(&Input::Mouse(pointer, MouseAction::Press(Button::Left)))
                .unwrap(),
            b"\x1b[<0;3;4M"
        );
        assert_eq!(
            terminal
                .encode_input(&Input::Mouse(pointer, MouseAction::Release(Button::Left)))
                .unwrap(),
            b"\x1b[<0;3;4m"
        );
        assert_eq!(
            terminal.encode_input(&Input::Wheel(pointer, -1)).unwrap(),
            b"\x1b[<64;3;4M"
        );
        assert!(
            terminal
                .encode_input(&Input::Wheel(
                    Pointer {
                        shift: true,
                        ..pointer
                    },
                    -1
                ))
                .unwrap()
                .is_empty()
        );
        assert!(terminal.scrolled_row().unwrap().is_some());
        terminal.read_screen(&mut screen).unwrap();
        assert!(!screen.mouse_input());
        let gesture = Pointer {
            gesture: Some(7),
            ..pointer
        };
        assert!(
            terminal
                .encode_input(&Input::Wheel(gesture, 100))
                .unwrap()
                .is_empty()
        );
        assert!(terminal.scrolled_row().unwrap().is_none());
        // Momentum reaching the live screen remains local until another gesture.
        assert!(
            terminal
                .encode_input(&Input::Wheel(gesture, 1))
                .unwrap()
                .is_empty()
        );
        let mut recovered = Terminal::new(80, 24, 100).unwrap();
        recovered.write(b"\x1b[?1000h\x1b[?1006h");
        recovered.inherit_pointer_gestures(&terminal);
        assert!(
            recovered
                .encode_input(&Input::Wheel(gesture, 1))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            recovered
                .encode_input(&Input::Wheel(
                    Pointer {
                        gesture: Some(8),
                        ..pointer
                    },
                    1
                ))
                .unwrap(),
            b"\x1b[<65;3;4M"
        );
        terminal
            .encode_input(&Input::Scroll(Scroll::Bottom))
            .unwrap();
        assert!(
            terminal
                .encode_input(&Input::Mouse(
                    Pointer { x: 80.5, ..pointer },
                    MouseAction::Press(Button::Left)
                ))
                .is_err()
        );
    }

    #[test]
    fn a_pointer_on_a_grid_of_another_size_reaches_no_program() {
        let mut terminal = Terminal::new(80, 24, 100).unwrap();
        // Every motion and button, in the form that names the cell.
        terminal.write(b"\x1b[?1003h\x1b[?1006h");
        let old = Pointer {
            x: 70.5,
            y: 20.5,
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
            ..Default::default()
        };
        let mouse = |action| Input::Mouse(old, action);
        let press = mouse(MouseAction::Press(Button::Left));
        let release = mouse(MouseAction::Release(Button::Left));
        // The view still draws the grid from before the resize.
        for (cols, rows) in [(60, 24), (80, 30)] {
            terminal.resize(cols, rows).unwrap();
            for input in [
                &Input::Wheel(old, -1),
                &mouse(MouseAction::Move(None)),
                &press,
                // Of a press the program has not seen.
                &release,
            ] {
                let sent = terminal.encode_input(input);
                assert_eq!(sent.expect("no fault of the terminal"), b"", "{input:?}");
            }
            terminal.resize(80, 24).unwrap();
        }
        // A press the program has seen ends there too, at the nearest cell.
        assert_eq!(terminal.encode_input(&press).unwrap(), b"\x1b[<0;71;21M");
        terminal.resize(60, 24).unwrap();
        let drag = mouse(MouseAction::Move(Some(Button::Left)));
        assert_eq!(terminal.encode_input(&drag).unwrap(), b"");
        assert_eq!(terminal.encode_input(&release).unwrap(), b"\x1b[<0;60;21m");
    }

    #[test]
    fn keys_and_paste_follow_the_destination_modes_and_sanitize_paste() {
        let mut terminal = Terminal::new(80, 24, 0).unwrap();
        let key = |name: &str| {
            Input::Key(KeyPress {
                key: name.into(),
                ..Default::default()
            })
        };
        assert_eq!(terminal.encode_input(&key("up")).unwrap(), b"\x1b[A");
        for (name, byte) in [("i", 9), ("m", 13), ("[", 27)] {
            assert_eq!(
                terminal
                    .encode_input(&Input::Key(KeyPress {
                        key: name.into(),
                        control: true,
                        ..Default::default()
                    }))
                    .unwrap(),
                [byte]
            );
        }
        terminal.write(b"\x1b[?1h");
        assert_eq!(terminal.encode_input(&key("up")).unwrap(), b"\x1bOA");
        assert_eq!(
            terminal
                .encode_input(&Input::Key(KeyPress {
                    key: "c".into(),
                    control: true,
                    ..Default::default()
                }))
                .unwrap(),
            b"\x03"
        );
        assert_eq!(
            terminal
                .encode_input(&Input::Paste("one\ntwo".into()))
                .unwrap(),
            b"one\rtwo"
        );
        // A placed note never runs a line on its own.
        assert!(
            terminal
                .encode_input(&Input::Place("one\ntwo".into()))
                .is_err()
        );
        assert_eq!(
            terminal.encode_input(&Input::Place("one".into())).unwrap(),
            b"one"
        );
        terminal.write(b"\x1b[?2004h");
        assert_eq!(
            terminal
                .encode_input(&Input::Place("one\ntwo".into()))
                .unwrap(),
            b"\x1b[200~one\ntwo\x1b[201~"
        );
        assert_eq!(
            terminal
                .encode_input(&Input::Paste("one\ntwo\x1b[201~\0".into()))
                .unwrap(),
            b"\x1b[200~one\ntwo [201~ \x1b[201~"
        );
        terminal.write(b"\x1b[>4;2m");
        assert_eq!(
            terminal
                .encode_input(&Input::Key(KeyPress {
                    key: "h".into(),
                    control: true,
                    shift: true,
                    ..Default::default()
                }))
                .unwrap(),
            b"\x1b[27;6;72~"
        );
        terminal.set_extended_keys_csi_u(true);
        assert_eq!(
            terminal
                .encode_input(&Input::Key(KeyPress {
                    key: "h".into(),
                    control: true,
                    shift: true,
                    ..Default::default()
                }))
                .unwrap(),
            b"\x1b[72;6u"
        );
        assert_eq!(
            terminal
                .encode_input(&Input::Key(KeyPress {
                    key: "i".into(),
                    control: true,
                    ..Default::default()
                }))
                .unwrap(),
            b"\x1b[105;5u"
        );
        terminal.write(b"\x1b[>4;0m\x1b[?1l\x1b[?2004l");
        assert_eq!(terminal.encode_input(&key("up")).unwrap(), b"\x1b[A");
        assert_eq!(
            terminal
                .encode_input(&Input::Paste("plain".into()))
                .unwrap(),
            b"plain"
        );
    }

    #[test]
    fn stream_paste_matches_single_shot_and_stops_on_error() {
        let samples = [
            "",
            "abc\r\ndef\r\r\nghi\n\rjkl\n\r",
            "é€😀\r\n€\r\n😀\u{009b}end",
            "one\ntwo\x1b[201~\0\x1b[200~\x7f\x07\tthree",
        ];
        for sample in samples {
            for bracketed in [false, true] {
                let mut terminal = Terminal::new(80, 24, 0).unwrap();
                if bracketed {
                    terminal.write(b"\x1b[?2004h");
                }
                let oracle = terminal.encode_input(&Input::Paste(sample.into())).unwrap();

                for chunk_size in [4, 5, 7, PASTE_CHUNK] {
                    let mut streamed = Vec::new();
                    let mut max_chunk = 0usize;
                    stream_paste_chunked(sample, bracketed, chunk_size, |chunk| {
                        max_chunk = max_chunk.max(chunk.len());
                        streamed.extend_from_slice(chunk);
                        Ok(())
                    })
                    .unwrap();
                    assert_eq!(streamed, oracle);
                    assert!(max_chunk <= chunk_size + BRACKET_START.len() + BRACKET_END.len());
                    if bracketed && !sample.is_empty() {
                        assert_eq!(
                            streamed
                                .windows(BRACKET_START.len())
                                .filter(|w| *w == BRACKET_START)
                                .count(),
                            1
                        );
                        assert_eq!(
                            streamed
                                .windows(BRACKET_END.len())
                                .filter(|w| *w == BRACKET_END)
                                .count(),
                            1
                        );
                    }
                }
            }
        }

        let mut calls = 0usize;
        let error = stream_paste_chunked("abcdefghijklmno", true, 4, |_| {
            calls += 1;
            if calls == 2 {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "cancelled"))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(calls, 2);
    }

    #[test]
    fn prepare_paste_enforces_whole_input_safety_and_scrolls_to_bottom() {
        let mut terminal = Terminal::new(80, 24, 100).unwrap();
        for _ in 0..40 {
            terminal.write(b"line\r\n");
        }
        terminal.encode_input(&Input::Scroll(Scroll::Top)).unwrap();
        assert!(terminal.scrolled_row().unwrap().is_some());

        terminal.bracketed_paste_known = false;
        assert!(terminal.prepare_paste(false, true).is_err());
        assert!(terminal.scrolled_row().unwrap().is_none());
        assert!(terminal.prepare_paste(true, true).is_err());
        assert!(!terminal.prepare_paste(false, false).unwrap());

        terminal.bracketed_paste_known = true;
        assert!(!terminal.prepare_paste(false, true).unwrap());
        assert!(terminal.prepare_paste(true, true).is_err());
        assert!(!terminal.prepare_paste(true, false).unwrap());

        terminal.write(b"\x1b[?2004h");
        assert!(terminal.prepare_paste(false, true).unwrap());
        assert!(terminal.prepare_paste(true, true).unwrap());
    }

    #[test]
    fn rows_of_the_history_are_brought_into_sight_by_their_numbers() {
        let mut terminal = Terminal::new(20, 10, 100).unwrap();
        for row in 0..50 {
            terminal.write(format!("row {row}\r\n").as_bytes());
        }
        let mut screen = crate::Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        let epoch = screen.history_epoch();
        let show = |terminal: &mut Terminal, (row, end)| {
            let scroll = Scroll::Show {
                row,
                end,
                covered: 3,
                epoch,
            };
            terminal.encode_input(&Input::Scroll(scroll)).unwrap();
        };
        for (rows, top) in [
            ((48, 49), 41),
            ((20, 21), 15),
            // In sight, then under what covers the top, then past the foot.
            ((18, 19), 15),
            ((17, 18), 12),
            ((21, 23), 16),
            ((0, 1), 0),
            ((20, 26), 16),
            ((500, 501), 41),
        ] {
            show(&mut terminal, rows);
            terminal.read_screen(&mut screen).unwrap();
            let seen = (screen.top(), screen.first(), screen.end());
            assert_eq!(seen, (top, 0, 51), "{rows:?}");
        }
        assert!(terminal.scrolled_row().unwrap().is_none());
        // In a view too low for what covers it, at its foot.
        terminal.resize(20, 2).unwrap();
        show(&mut terminal, (20, 21));
        terminal.read_screen(&mut screen).unwrap();
        assert_eq!(screen.top(), 19);
        terminal.resize(20, 10).unwrap();
        show(&mut terminal, (48, 49));
        assert!(terminal.scrolled_row().unwrap().is_none());
        // Another width numbers the rows anew.
        terminal.resize(10, 10).unwrap();
        show(&mut terminal, (7, 8));
        assert!(terminal.scrolled_row().unwrap().is_none());
    }
}
