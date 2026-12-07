//! Terminal state for one tmux pane, kept by the terminal engine behind this
//! crate's own types.
//!
//! The engine is `libghostty-vt`
//! (`ARCHITECTURE.md`). No engine type appears
//! in this crate's public API, so the engine can be replaced without changing
//! other crates. This crate depends on no other project crate.
//!
//! Engine handles are not `Send`: construct, use and drop a [`Terminal`] on
//! the thread that owns it
//! (`ARCHITECTURE.md`). The
//! display data it hands out, a [`Screen`], is owned and can go to any thread.

#![forbid(unsafe_code)]

mod controls;
pub mod input;
mod rename;
pub mod restore;
mod screen;

use std::sync::Arc;

use libghostty_vt::build_info;
use libghostty_vt::key::{Encoder as KeyEncoder, Event as KeyEvent};
use libghostty_vt::render::{CellIterator, Dirty, RenderState, RowIteration, RowIterator};
use libghostty_vt::screen::{CellContentTag, CellWide, Screen as EngineScreen, TrackedGridRef};
use libghostty_vt::style::{self as engine_style, StyleColor};
use libghostty_vt::terminal::{
    Mode, Options, Point, PointCoordinate, PointSpace, ScrollViewport, Terminal as Engine,
};

pub use screen::{Attributes, Cell, Color, Cursor, Screen, Style, Underline, Width};
use screen::{RowData, recycle_row};

/// An error reported by the terminal engine.
#[derive(Debug, thiserror::Error)]
#[error("terminal engine error: {0}")]
pub struct Error(libghostty_vt::Error);

/// What a cell holds besides what a [`Screen`] copies, for comparing
/// terminals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CellDetails {
    /// The underline colour.
    pub underline_color: Color,
    /// The target of the hyperlink the cell belongs to, if any.
    pub link: Option<String>,
}

/// Terminal geometry and modes checked once before running the ground-state
/// streaming fast path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamState {
    /// Grid width in columns.
    pub cols: u16,
    /// Current cursor column, zero-based.
    pub col: u16,
    /// Whether the cursor is waiting to wrap at the right margin.
    pub pending_wrap: bool,
    /// Whether DEC autowrap mode (DECAWM, mode 7) is enabled.
    pub autowrap: bool,
    /// Whether ANSI insert mode (IRM, mode 4) is enabled.
    pub insert: bool,
    /// Whether DEC left/right margin mode (DECLRMM, mode 69) is enabled.
    pub left_right_margin: bool,
    /// Whether ANSI linefeed/new-line mode (LNM, mode 20) is enabled.
    pub linefeed_mode: bool,
}

/// Minimal 5-state VT parser ground tracker used to know when incoming bytes
/// start in ground state (not mid-UTF-8, mid-ESC, mid-CSI, or mid-string).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum VtGround {
    #[default]
    Ground,
    /// Waiting for `rem` UTF-8 continuation bytes (`1..=3`).
    Utf8(u8),
    /// Inside an ESC sequence (including ESC intermediates `0x20..=0x2f`).
    Esc,
    /// Inside a CSI sequence (`ESC [`) until a final byte `0x40..=0x7e`.
    Csi,
    /// Inside a string payload (`OSC`, `DCS`, `APC`, `PM`, `SOS`, `ESC k`).
    String { esc_seen: bool, osc: bool },
    /// Untracked write occurred; conservatively disallow the ground fast path.
    Unknown,
}

impl VtGround {
    fn advance(&mut self, bytes: &[u8]) {
        if *self == Self::Unknown {
            return;
        }
        for &byte in bytes {
            *self = match *self {
                Self::Unknown => Self::Unknown,
                Self::Ground => match byte {
                    0x1b => Self::Esc,
                    0xc0..=0xdf => Self::Utf8(1),
                    0xe0..=0xef => Self::Utf8(2),
                    0xf0..=0xf7 => Self::Utf8(3),
                    _ => Self::Ground,
                },
                Self::Utf8(rem) => match byte {
                    0x80..=0xbf => {
                        if rem <= 1 {
                            Self::Ground
                        } else {
                            Self::Utf8(rem - 1)
                        }
                    }
                    // Ground DEL is ignored before UTF-8 decoding in the engine.
                    0x7f => Self::Utf8(rem),
                    0x1b => Self::Esc,
                    0xc0..=0xdf => Self::Utf8(1),
                    0xe0..=0xef => Self::Utf8(2),
                    0xf0..=0xf7 => Self::Utf8(3),
                    _ => Self::Ground,
                },
                Self::Esc => match byte {
                    0x1b => Self::Esc,
                    0x18 | 0x1a => Self::Ground,
                    0x00..=0x17 | 0x19 | 0x1c..=0x1f | 0x20..=0x2f | 0x7f..=0xff => Self::Esc,
                    b'[' => Self::Csi,
                    b']' => Self::String {
                        esc_seen: false,
                        osc: true,
                    },
                    b'P' | b'_' | b'^' | b'X' | b'k' => Self::String {
                        esc_seen: false,
                        osc: false,
                    },
                    0x30..=0x7e => Self::Ground,
                },
                Self::Csi => match byte {
                    0x1b => Self::Esc,
                    0x18 | 0x1a => Self::Ground,
                    0x40..=0x7e => Self::Ground,
                    _ => Self::Csi,
                },
                Self::String { esc_seen, osc } => {
                    if esc_seen {
                        match byte {
                            b'\\' => Self::Ground,
                            b'[' => Self::Csi,
                            b']' => Self::String {
                                esc_seen: false,
                                osc: true,
                            },
                            b'P' | b'_' | b'^' | b'X' | b'k' => Self::String {
                                esc_seen: false,
                                osc: false,
                            },
                            0x20..=0x2f => Self::Esc,
                            0x1b => Self::String {
                                esc_seen: true,
                                osc,
                            },
                            0x18 | 0x1a => Self::Ground,
                            0x00..=0x17 | 0x19 | 0x1c..=0x1f | 0x7f..=0xff => Self::String {
                                esc_seen: true,
                                osc,
                            },
                            _ => Self::Ground,
                        }
                    } else {
                        match byte {
                            0x1b => Self::String {
                                esc_seen: true,
                                osc,
                            },
                            0x07 if osc => Self::Ground,
                            0x18 | 0x1a => Self::Ground,
                            _ => Self::String {
                                esc_seen: false,
                                osc,
                            },
                        }
                    }
                }
            };
        }
    }
}

/// The terminal state of one pane.
pub struct Terminal {
    engine: Engine<'static, 'static>,
    render: RenderState<'static>,
    rows: RowIterator<'static>,
    cells: CellIterator<'static>,
    key_encoder: KeyEncoder<'static>,
    key_event: KeyEvent<'static>,
    /// The text of the cell being copied: the engine overwrites the buffer it
    /// is given.
    grapheme: String,
    extended_keys_csi_u: bool,
    bracketed_paste_known: bool,
    wheel_owner: Option<(u64, bool)>,
    last_mouse_motion: Vec<u8>,
    mouse_button: Option<input::Button>,
    rename: rename::Rename,
    vt_ground: VtGround,
    /// The last cell of the newest history row when the screen was last
    /// read, or of the active area's first row while there is no history,
    /// and its row then, counted from the oldest retained row. How far it
    /// has moved up since is how many rows the history has dropped. History
    /// rows move only when older ones are dropped, never with the screen's
    /// scrolling. A row a line feed erases rather than drops moves it to the
    /// first column, which its column shows. A scroll up by `CSI S` without
    /// history leaves it in place, so rows keep their numbers there while
    /// their text moves, as before.
    anchor: TrackedGridRef,
    anchor_row: usize,
    anchor_col: u16,
    /// Rows dropped from the top of the history since numbering began, so a
    /// row keeps its number while the oldest rows make room for new ones.
    dropped: usize,
    history_screen: EngineScreen,
    history_epoch: u64,
    cached_rows: Vec<Arc<RowData>>,
    cached_cols: u16,
    cached_rows_len: u16,
    cached_valid: bool,
    next_row_generation: u64,
    spare_rows: Vec<RowData>,
}

impl Terminal {
    /// Creates a terminal of `cols` by `rows` cells that keeps about
    /// `scrollback` lines of history.
    ///
    /// The engine limits history by memory, not lines. The terminal gives it
    /// room for `scrollback` lines of plain text with headroom, so it usually
    /// keeps more, and output with very many styles on every line can keep
    /// fewer. [`Terminal::history`] says how many lines it holds.
    pub fn new(cols: u16, rows: u16, scrollback: usize) -> Result<Self, Error> {
        Self::with_history(cols, rows, history_bytes(cols, scrollback))
    }

    /// A streamed terminal keeps at most 32 MiB of history regardless of host dimensions.
    pub fn for_stream(cols: u16, rows: u16) -> Result<Self, Error> {
        Self::with_history(
            cols,
            rows,
            history_bytes(cols, 10_000).min(32 * 1024 * 1024),
        )
    }

    fn with_history(cols: u16, rows: u16, max_scrollback: usize) -> Result<Self, Error> {
        let mut engine = Engine::new(Options {
            cols,
            rows,
            max_scrollback,
        })
        .map_err(Error)?;
        // tmux treats a grapheme cluster, such as an emoji sequence, as one
        // character of one or two columns. Mode 2027 makes the engine do the
        // same, so both agree where text and the cursor are.
        engine
            .set_mode(Mode::GRAPHEME_CLUSTER, true)
            .map_err(Error)?;
        let anchor = engine
            .track_grid_ref(Point::Active(PointCoordinate {
                x: cols.saturating_sub(1),
                y: 0,
            }))
            .map_err(Error)?;
        Ok(Self {
            engine,
            render: RenderState::new().map_err(Error)?,
            rows: RowIterator::new().map_err(Error)?,
            cells: CellIterator::new().map_err(Error)?,
            key_encoder: KeyEncoder::new().map_err(Error)?,
            key_event: KeyEvent::new().map_err(Error)?,
            grapheme: String::new(),
            extended_keys_csi_u: false,
            bracketed_paste_known: true,
            wheel_owner: None,
            last_mouse_motion: Vec::new(),
            mouse_button: None,
            rename: rename::Rename::default(),
            vt_ground: VtGround::Ground,
            anchor,
            anchor_row: 0,
            anchor_col: cols.saturating_sub(1),
            dropped: 0,
            history_screen: EngineScreen::Primary,
            history_epoch: 0,
            cached_rows: Vec::new(),
            cached_cols: 0,
            cached_rows_len: 0,
            cached_valid: false,
            next_row_generation: 0,
            spare_rows: Vec::new(),
        })
    }

    /// Apply a stream host's confirmed terminal dimensions.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<(), Error> {
        let reflows = self.engine.cols().map_err(Error)? != cols;
        self.engine.resize(cols, rows, 1, 1).map_err(Error)?;
        self.cached_valid = false;
        if reflows {
            // A new width rewraps rows, which can move the anchor up as if
            // rows were dropped, so the numbering starts anew.
            self.history_screen = self.engine.active_screen().map_err(Error)?;
            self.dropped = 0;
            self.history_epoch = self.history_epoch.wrapping_add(1);
            self.set_anchor()
        } else {
            // A taller screen can pull the anchor's row out of the history,
            // where the screen's scrolling would move it.
            self.refresh_history_epoch()
        }
    }

    /// Feed an unmodified terminal byte stream directly to Ghostty.
    pub fn write_stream(&mut self, bytes: &[u8]) {
        self.vt_ground = VtGround::Unknown;
        self.engine.vt_write(bytes);
    }

    /// Whether the parser and rename filter are both idle in VT ground state.
    pub fn in_ground(&self) -> bool {
        self.vt_ground == VtGround::Ground && self.rename.is_pass()
    }

    /// Queries the grid width, cursor column, pending-wrap flag, and modes
    /// needed to run the ground-state streaming fast path.
    pub fn stream_state(&self) -> Result<StreamState, Error> {
        Ok(StreamState {
            cols: self.engine.cols().map_err(Error)?,
            col: self.engine.cursor_x().map_err(Error)?,
            pending_wrap: self.engine.is_cursor_pending_wrap().map_err(Error)?,
            autowrap: self.engine.mode(Mode::WRAPAROUND).map_err(Error)?,
            insert: self.engine.mode(Mode::INSERT).map_err(Error)?,
            left_right_margin: self.engine.mode(Mode::LEFT_RIGHT_MARGIN).map_err(Error)?,
            linefeed_mode: self.engine.mode(Mode::LINEFEED).map_err(Error)?,
        })
    }

    /// Feeds a verified ground-safe slice directly to the terminal engine.
    ///
    /// Callers must guarantee [`Terminal::in_ground`] is true and `bytes`
    /// contains only printable ASCII (`0x20..=0x7e`), `CR` (`0x0d`), `LF`
    /// (`0x0a`), and complete SGR sequences (`ESC [ <0-9;:>* m`), so neither
    /// the rename filter, control filter, nor bracketed-paste mode can trigger
    /// and the parser remains in ground state.
    pub fn write_ground_safe(&mut self, bytes: &[u8]) {
        debug_assert!(self.in_ground());
        self.engine.vt_write(bytes);
    }

    /// Feeds pane output like [`Terminal::write`] while updating the VT ground
    /// tracker so subsequent ground-safe slices can resume the fast path.
    pub fn write_tracked(&mut self, bytes: &[u8]) {
        self.vt_ground.advance(bytes);
        self.write_filtered(bytes);
    }

    /// Feeds pane output to the terminal, in the order the pane produced it.
    ///
    /// A window-rename sequence, `ESC k name ESC \`, is dropped as tmux
    /// drops it, also when it arrives split across writes, and so are the
    /// control bytes tmux ignores.
    pub fn write(&mut self, bytes: &[u8]) {
        self.vt_ground = VtGround::Unknown;
        self.write_filtered(bytes);
    }

    fn write_filtered(&mut self, bytes: &[u8]) {
        let engine = &mut self.engine;
        let rename = &mut self.rename;
        rename.filter(bytes, |part| {
            controls::filter(part, |part| engine.vt_write(part));
        });
        // Older tmux snapshots omit this mode. Observing it enabled establishes
        // the live state; until then, an unframed multiline paste is unsafe.
        if !self.bracketed_paste_known
            && engine
                .mode(Mode::BRACKETED_PASTE)
                .is_ok_and(|enabled| enabled)
        {
            self.bracketed_paste_known = true;
        }
    }

    /// Returns the number of lines of history the terminal holds.
    pub fn history(&self) -> Result<usize, Error> {
        self.engine.scrollback_rows().map_err(Error)
    }

    /// Returns the cursor's column and row, counted from zero at the top left
    /// of the screen.
    pub fn cursor(&self) -> Result<(u16, u16), Error> {
        let column = self.engine.cursor_x().map_err(Error)?;
        let row = self.engine.cursor_y().map_err(Error)?;
        Ok((column, row))
    }

    /// Whether the engine has reached its right margin. It can set this
    /// flag even with wrapping disabled, so it does not by itself establish
    /// tmux's logical cursor column.
    pub fn cursor_pending_wrap(&self) -> Result<bool, Error> {
        self.engine.is_cursor_pending_wrap().map_err(Error)
    }

    /// Whether text reaching the right margin wraps to the next line.
    pub fn autowrap(&self) -> Result<bool, Error> {
        self.engine.mode(Mode::WRAPAROUND).map_err(Error)
    }

    /// Whether text is inserted, moving the rest of the line right, rather
    /// than written over it.
    pub fn insert_mode(&self) -> Result<bool, Error> {
        self.engine.mode(Mode::INSERT).map_err(Error)
    }

    /// Whether the pane has enabled its cursor, independently of whether
    /// that cursor is currently inside the displayed grid.
    pub fn cursor_enabled(&self) -> Result<bool, Error> {
        self.engine.is_cursor_visible().map_err(Error)
    }

    /// Copies the visible screen into `screen`, replacing what it held.
    ///
    /// This updates the engine's render state and re-extracts only dirty rows
    /// when the cached viewport rows are still valid, reusing unchanged rows
    /// across frames.
    pub fn read_screen(&mut self, screen: &mut Screen) -> Result<(), Error> {
        self.refresh_history_epoch()?;
        let bar = self.engine.scrollbar().map_err(Error)?;
        let scrolled = bar.offset < bar.total.saturating_sub(bar.len);
        let mouse_input = self.engine.is_mouse_tracking().map_err(Error)? && !scrolled;
        let snapshot = self.render.update(&self.engine).map_err(Error)?;
        let cols = snapshot.cols().map_err(Error)?;
        let rows_len = snapshot.rows().map_err(Error)?;
        let dirty = snapshot.dirty().map_err(Error)?;
        let spare_cap = usize::from(rows_len).max(64);
        let full_rebuild = !self.cached_valid
            || self.cached_cols != cols
            || self.cached_rows_len != rows_len
            || self.cached_rows.len() != usize::from(rows_len)
            || dirty == Dirty::Full;

        if full_rebuild {
            self.cached_valid = false;
            screen.drain_rows_into_spare(&mut self.spare_rows, spare_cap);
            for old in self.cached_rows.drain(..) {
                recycle_row(old, &mut self.spare_rows, spare_cap);
            }
            self.cached_rows.reserve(usize::from(rows_len));
            let mut rows = self.rows.update(&snapshot).map_err(Error)?;
            while let Some(row) = rows.next() {
                self.next_row_generation = self.next_row_generation.wrapping_add(1);
                let mut row_data = self.spare_rows.pop().unwrap_or_default();
                row_data.clear_for_cols(cols, self.next_row_generation);
                extract_row(&mut self.cells, &mut self.grapheme, row, &mut row_data)?;
                row.set_dirty(false).map_err(Error)?;
                self.cached_rows.push(Arc::new(row_data));
            }
            snapshot.set_dirty(Dirty::Clean).map_err(Error)?;
            self.cached_cols = cols;
            self.cached_rows_len = rows_len;
            self.cached_valid = true;
        } else if dirty == Dirty::Partial {
            let mut rows = self.rows.update(&snapshot).map_err(Error)?;
            let mut row_idx = 0usize;
            while let Some(row) = rows.next() {
                if row.dirty().map_err(Error)? {
                    self.next_row_generation = self.next_row_generation.wrapping_add(1);
                    let mut row_data = self.spare_rows.pop().unwrap_or_default();
                    row_data.clear_for_cols(cols, self.next_row_generation);
                    extract_row(&mut self.cells, &mut self.grapheme, row, &mut row_data)?;
                    row.set_dirty(false).map_err(Error)?;
                    if let Some(slot) = self.cached_rows.get_mut(row_idx) {
                        let old = std::mem::replace(slot, Arc::new(row_data));
                        recycle_row(old, &mut self.spare_rows, spare_cap);
                    }
                }
                row_idx += 1;
            }
            snapshot.set_dirty(Dirty::Clean).map_err(Error)?;
        }

        screen.sync_rows_from(
            cols,
            rows_len,
            &self.cached_rows,
            &mut self.spare_rows,
            spare_cap,
        );
        screen.mouse_input = mouse_input;
        screen.top = self.dropped + bar.offset as usize;
        screen.first = self.dropped;
        screen.history_epoch = self.history_epoch;
        let visible = snapshot.cursor_visible().map_err(Error)?;
        let position = snapshot.cursor_viewport().map_err(Error)?;
        let cursor = match position {
            Some(position) => Cursor {
                col: position.x,
                row: position.y,
                visible,
            },
            None => Cursor::default(),
        };
        screen.set_cursor(cursor);
        screen.cursor_in_viewport = position.is_some();
        Ok(())
    }

    /// Reads the current viewport into `screen` without touching `cached_rows`
    /// or `spare_rows`. Used by temporary history-viewport reads.
    fn read_screen_uncached(&mut self, screen: &mut Screen) -> Result<(), Error> {
        self.refresh_history_epoch()?;
        let bar = self.engine.scrollbar().map_err(Error)?;
        let scrolled = bar.offset < bar.total.saturating_sub(bar.len);
        let mouse_input = self.engine.is_mouse_tracking().map_err(Error)? && !scrolled;
        let snapshot = self.render.update(&self.engine).map_err(Error)?;
        let cols = snapshot.cols().map_err(Error)?;
        let rows_len = snapshot.rows().map_err(Error)?;
        let mut out_rows = Vec::with_capacity(usize::from(rows_len));
        let mut rows = self.rows.update(&snapshot).map_err(Error)?;
        while let Some(row) = rows.next() {
            let mut row_data = RowData::default();
            row_data.clear_for_cols(cols, 0);
            extract_row(&mut self.cells, &mut self.grapheme, row, &mut row_data)?;
            out_rows.push(Arc::new(row_data));
        }
        screen.set_rows(cols, rows_len, out_rows);
        screen.mouse_input = mouse_input;
        screen.top = self.dropped + bar.offset as usize;
        screen.first = self.dropped;
        screen.history_epoch = self.history_epoch;
        let visible = snapshot.cursor_visible().map_err(Error)?;
        let position = snapshot.cursor_viewport().map_err(Error)?;
        let cursor = match position {
            Some(position) => Cursor {
                col: position.x,
                row: position.y,
                visible,
            },
            None => Cursor::default(),
        };
        screen.set_cursor(cursor);
        screen.cursor_in_viewport = position.is_some();
        Ok(())
    }

    /// Copies the history rows `rows`, numbered as [`Screen::top`] numbers
    /// them, into `screen`, which then holds those rows and no cursor. Rows
    /// no longer or not yet retained are left out. The displayed view is
    /// unchanged.
    pub fn read_rows(
        &mut self,
        rows: std::ops::Range<usize>,
        screen: &mut Screen,
    ) -> Result<(), Error> {
        self.refresh_history_epoch()?;
        let dropped = self.dropped;
        let start = rows.start.max(dropped) - dropped;
        let scrolled = self.scrolled_row()?;
        let total = self.engine.scrollbar().map_err(Error)?.total as usize;
        let end = (rows.end.max(dropped) - dropped)
            .min(total)
            .min(start + usize::from(u16::MAX));
        screen.clear(0, 0);
        let copied = self.copy_history_rows(start..end.max(start), screen);
        self.engine.scroll_viewport(match scrolled {
            Some(row) => ScrollViewport::Row(row),
            None => ScrollViewport::Bottom,
        });
        self.cached_valid = false;
        copied?;
        screen.top = dropped + start;
        screen.first = dropped;
        screen.history_epoch = self.history_epoch;
        Ok(())
    }

    /// Reads temporary viewports; the caller restores the displayed viewport
    /// before propagating a read error.
    fn copy_history_rows(
        &mut self,
        rows: std::ops::Range<usize>,
        screen: &mut Screen,
    ) -> Result<(), Error> {
        let mut view = Screen::default();
        let mut row = rows.start;
        while row < rows.end {
            self.engine.scroll_viewport(ScrollViewport::Row(row));
            self.read_screen_uncached(&mut view)?;
            if row == rows.start {
                screen.clear(view.cols(), (rows.end - rows.start) as u16);
            }
            // The engine clamps a row past the end of history.
            let top = view.top() - self.dropped;
            let shown = top..top + usize::from(view.rows());
            if !shown.contains(&row) {
                break;
            }
            for at in row..shown.end.min(rows.end) {
                let line = (at - top) as u16;
                for col in 0..view.cols() {
                    if let Some((text, cell)) = view.cell(line, col) {
                        screen.push(text, cell.width, cell.style);
                    }
                }
                screen.set_row_wrapped((at - rows.start) as u16, view.row_wrapped(line));
            }
            row = shown.end.min(rows.end);
        }
        Ok(())
    }

    /// Keeps row numbers as the history drops its oldest rows, and starts
    /// numbering anew when they cannot be kept: after a switch between the
    /// primary and alternate screens, a reset, or a resize that reflows rows.
    fn refresh_history_epoch(&mut self) -> Result<(), Error> {
        let active = self.engine.active_screen().map_err(Error)?;
        let moved = self.anchor.point(PointSpace::Screen).map_err(Error)?;
        let kept = match moved.map(|point| (point.x, point.y as usize)) {
            // In a single column, an erased row's anchor stays in the column,
            // so reaching the first row from below ends the numbering too.
            Some((col, row))
                if active == self.history_screen
                    && col == self.anchor_col
                    && row <= self.anchor_row
                    && (col > 0 || row > 0 || self.anchor_row == 0) =>
            {
                self.dropped += self.anchor_row - row;
                Some(row)
            }
            _ => {
                self.history_screen = active;
                self.dropped = 0;
                self.history_epoch = self.history_epoch.wrapping_add(1);
                None
            }
        };
        // The anchor stays where it is when it is already on the newest
        // history row.
        let history = self.engine.scrollback_rows().map_err(Error)?;
        if history > 0 && kept == Some(history - 1) {
            self.anchor_row = history - 1;
            return Ok(());
        }
        self.set_anchor()
    }

    /// Moves the anchor to the last cell of the newest history row, or of
    /// the active area's first row when there is no history.
    fn set_anchor(&mut self) -> Result<(), Error> {
        let cols = self.engine.cols().map_err(Error)?;
        let history = self.engine.scrollback_rows().map_err(Error)?;
        self.anchor_col = cols.saturating_sub(1);
        let x = self.anchor_col;
        let point = match history.checked_sub(1) {
            Some(last) => Point::History(PointCoordinate {
                x,
                y: u32::try_from(last).unwrap_or(u32::MAX),
            }),
            None => Point::Active(PointCoordinate { x, y: 0 }),
        };
        self.anchor.set(&mut self.engine, point).map_err(Error)?;
        // Screen rows count the history first, so the newest history row is
        // the last of them, and the active area's first row follows it.
        self.anchor_row = history.saturating_sub(1);
        Ok(())
    }

    /// Marks this terminal as replacing `previous`, whose history positions
    /// must not be reused even when the dimensions are unchanged.
    pub fn invalidate_history_after(&mut self, previous: &Self) {
        self.history_epoch = self
            .history_epoch
            .max(previous.history_epoch)
            .wrapping_add(1);
    }

    /// Returns the underline colour and hyperlink of the cell at `row` and
    /// `col` of the screen, counted from zero at the top left.
    ///
    /// This reads one cell at a time, too slowly for drawing; it is for
    /// comparing terminals.
    pub fn cell_details(&self, row: u16, col: u16) -> Result<CellDetails, Error> {
        let cell = self
            .engine
            .grid_ref(Point::Active(PointCoordinate {
                x: col,
                y: u32::from(row),
            }))
            .map_err(Error)?;
        let underline_color = if cell.cell().map_err(Error)?.has_styling().map_err(Error)? {
            color_from_engine(cell.style().map_err(Error)?.underline_color)
        } else {
            Color::Default
        };
        let link = match cell.hyperlink_uri(&mut []) {
            Ok(_) => None,
            Err(libghostty_vt::Error::OutOfSpace { required }) => {
                let mut uri = vec![0; required];
                let len = cell.hyperlink_uri(&mut uri).map_err(Error)?;
                uri.truncate(len);
                Some(String::from_utf8_lossy(&uri).into_owned())
            }
            Err(error) => return Err(Error(error)),
        };
        Ok(CellDetails {
            underline_color,
            link,
        })
    }
}

/// Returns the engine's history limit, in bytes, for about `lines` lines of
/// history at `cols` columns.
///
/// The engine keeps history in pages of 8-byte cells and frees whole pages
/// when the limit is reached. The limit is room for one and a half times
/// `lines` rows at the wider of `cols` and 215 columns, the engine's standard
/// page width. A page grows when it holds many styles, so styled output keeps
/// fewer lines in the same room. The headless benchmark reports the number
/// of lines retained for each payload (`BENCHMARKING.md`).
fn extract_row<'alloc>(
    cells_iter: &mut CellIterator<'alloc>,
    grapheme: &mut String,
    row: &RowIteration<'alloc, '_>,
    row_data: &mut RowData,
) -> Result<(), Error> {
    let raw_row = row.raw_row().map_err(Error)?;
    row_data.wrapped = raw_row.is_wrapped().map_err(Error)?;
    // Row hints have no false negatives: false `is_styled()` guarantees
    // default style IDs across the row (inline erase backgrounds are
    // still checked below), and false `has_grapheme_cluster()` ensures a
    // nonzero raw codepoint is a complete scalar without checking the tag.
    let row_styled = raw_row.is_styled().map_err(Error)?;
    let row_clusters = raw_row.has_grapheme_cluster().map_err(Error)?;
    let mut cells = cells_iter.update(row).map_err(Error)?;
    while let Some(cell) = cells.next() {
        let raw = cell.raw_cell().map_err(Error)?;
        let width = match raw.wide().map_err(Error)? {
            CellWide::Narrow => Width::Narrow,
            CellWide::Wide => Width::Wide,
            CellWide::SpacerTail => Width::Spacer,
            CellWide::SpacerHead => Width::WrapSpacer,
        };
        let mut style = if row_styled && raw.has_styling().map_err(Error)? {
            style_from_engine(cell.style().map_err(Error)?)
        } else {
            Style::default()
        };
        // A cell erased with a background colour keeps the colour in
        // the cell rather than in its style.
        if !row_clusters {
            let codepoint = raw.codepoint().map_err(Error)?;
            if codepoint != 0 {
                let ch =
                    char::from_u32(codepoint).ok_or(Error(libghostty_vt::Error::InvalidValue))?;
                row_data.push_char(ch, width, style);
            } else {
                match raw.content_tag().map_err(Error)? {
                    CellContentTag::BgColorPalette => {
                        style.background = Color::Palette(raw.bg_color_palette().map_err(Error)?.0);
                    }
                    CellContentTag::BgColorRgb => {
                        let rgb = raw.bg_color_rgb().map_err(Error)?;
                        style.background = Color::Rgb(rgb.r, rgb.g, rgb.b);
                    }
                    CellContentTag::Codepoint | CellContentTag::CodepointGrapheme => {}
                }
                row_data.push_empty(width, style);
            }
        } else {
            match raw.content_tag().map_err(Error)? {
                CellContentTag::BgColorPalette => {
                    style.background = Color::Palette(raw.bg_color_palette().map_err(Error)?.0);
                    row_data.push_empty(width, style);
                }
                CellContentTag::BgColorRgb => {
                    let rgb = raw.bg_color_rgb().map_err(Error)?;
                    style.background = Color::Rgb(rgb.r, rgb.g, rgb.b);
                    row_data.push_empty(width, style);
                }
                CellContentTag::Codepoint => {
                    // Zero is an empty cell. Simple text needs no lookup
                    // or encoding through the engine's grapheme buffer.
                    let codepoint = raw.codepoint().map_err(Error)?;
                    if codepoint != 0 {
                        let ch = char::from_u32(codepoint)
                            .ok_or(Error(libghostty_vt::Error::InvalidValue))?;
                        row_data.push_char(ch, width, style);
                    } else {
                        row_data.push_empty(width, style);
                    }
                }
                CellContentTag::CodepointGrapheme => {
                    grapheme.clear();
                    cell.graphemes_utf8(grapheme).map_err(Error)?;
                    row_data.push(grapheme, width, style);
                }
            }
        }
    }
    Ok(())
}

fn history_bytes(cols: u16, lines: usize) -> usize {
    const CELL_BYTES: usize = 8;
    const PAGE_COLS: usize = 215;
    let row_bytes = CELL_BYTES * usize::from(cols).max(PAGE_COLS);
    lines.saturating_mul(row_bytes).saturating_mul(3) / 2
}

fn style_from_engine(style: engine_style::Style) -> Style {
    let mut attributes = Attributes::default();
    for (on, attribute) in [
        (style.bold, Attributes::BOLD),
        (style.faint, Attributes::FAINT),
        (style.italic, Attributes::ITALIC),
        (style.blink, Attributes::BLINK),
        (style.inverse, Attributes::INVERSE),
        (style.invisible, Attributes::INVISIBLE),
        (style.strikethrough, Attributes::STRIKETHROUGH),
        (style.overline, Attributes::OVERLINE),
    ] {
        if on {
            attributes.insert(attribute);
        }
    }
    Style {
        foreground: color_from_engine(style.fg_color),
        background: color_from_engine(style.bg_color),
        underline: match style.underline {
            engine_style::Underline::None => Underline::None,
            engine_style::Underline::Double => Underline::Double,
            engine_style::Underline::Curly => Underline::Curly,
            engine_style::Underline::Dotted => Underline::Dotted,
            engine_style::Underline::Dashed => Underline::Dashed,
            // Single, and any kind a later engine version adds.
            _ => Underline::Single,
        },
        attributes,
    }
}

fn color_from_engine(color: StyleColor) -> Color {
    match color {
        StyleColor::None => Color::Default,
        StyleColor::Palette(index) => Color::Palette(index.0),
        StyleColor::Rgb(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
    }
}

/// How the terminal engine was built, for benchmark reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineBuild {
    /// The engine's version string.
    pub version: &'static str,
    /// The engine's optimisation mode, such as `ReleaseFast`.
    pub optimize: String,
    /// Whether the engine's SIMD code paths are enabled.
    pub simd: bool,
    /// SHA-256 of the repository's required native patch.
    pub patch_sha256: &'static str,
}

/// Returns how the terminal engine was built.
pub fn engine_build() -> Result<EngineBuild, Error> {
    Ok(EngineBuild {
        version: build_info::version_string().map_err(Error)?,
        optimize: format!("{:?}", build_info::optimize_mode().map_err(Error)?),
        simd: build_info::supports_simd().map_err(Error)?,
        patch_sha256: env!("TMUX_GHOSTTY_PATCH_SHA256"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_text_moves_the_cursor() {
        let mut terminal = Terminal::new(80, 24, 100).unwrap();
        terminal.write(b"hello");
        assert_eq!(terminal.cursor().unwrap(), (5, 0));
        terminal.write(b"\r\nab");
        assert_eq!(terminal.cursor().unwrap(), (2, 1));
    }

    #[test]
    fn soft_wrap_scroll_defaults_blanks_but_explicit_newline_keeps_background() {
        let mut terminal = Terminal::new(5, 2, 10).unwrap();
        terminal.write(b"\x1b[2;1H\x1b[46mabcdef");
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        assert_eq!(screen.cell(1, 0).unwrap().0, "f");
        assert_eq!(
            screen.cell(1, 0).unwrap().1.style.background,
            Color::Palette(6)
        );
        assert_eq!(
            screen.cell(1, 1).unwrap().1.style.background,
            Color::Default
        );
        terminal.write(b"\r\n");
        terminal.read_screen(&mut screen).unwrap();
        assert_eq!(
            screen.cell(1, 1).unwrap().1.style.background,
            Color::Palette(6)
        );
    }

    #[test]
    fn a_read_screen_holds_text_widths_styles_and_the_cursor() {
        let mut terminal = Terminal::new(6, 3, 0).unwrap();
        terminal.write("\x1b[1;31ma\x1b[0m界e\u{301}\r\n".as_bytes());
        terminal.write(b"\x1b[48;5;4m\x1b[K\x1b[0m\r\n\x1b[38;2;1;2;3;4mz");
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();

        assert_eq!((screen.cols(), screen.rows()), (6, 3));
        let (text, cell) = screen.cell(0, 0).unwrap();
        assert_eq!(text, "a");
        assert_eq!(cell.style.foreground, Color::Palette(1));
        assert!(cell.style.attributes.contains(Attributes::BOLD));
        assert_eq!(screen.cell(0, 1).unwrap().0, "界");
        assert_eq!(screen.cell(0, 1).unwrap().1.width, Width::Wide);
        let (text, cell) = screen.cell(0, 2).unwrap();
        assert_eq!((text, cell.width), ("", Width::Spacer));
        assert_eq!(screen.cell(0, 3).unwrap().0, "e\u{301}");
        assert_eq!(
            screen.cell(1, 5).unwrap().1.style.background,
            Color::Palette(4)
        );
        let (text, cell) = screen.cell(2, 0).unwrap();
        assert_eq!(text, "z");
        assert_eq!(cell.style.foreground, Color::Rgb(1, 2, 3));
        assert_eq!(cell.style.underline, Underline::Single);
        assert_eq!(
            screen.cursor(),
            Cursor {
                col: 1,
                row: 2,
                visible: true
            }
        );
        assert_eq!(screen.cell(3, 0), None);
    }

    #[test]
    fn keeps_about_the_history_asked_for() {
        for cols in [80, 200, 300] {
            let mut terminal = Terminal::new(cols, 24, 1_000).unwrap();
            for line in 0..4_096 {
                terminal.write(format!("line {line}\r\n").as_bytes());
            }
            let history = terminal.history().unwrap();
            // Plain lines fit at least as many as asked for, and the limit
            // holds: an unlimited history would keep 4,073.
            assert!(
                (1_000..4_000).contains(&history),
                "{cols} columns: {history} lines"
            );
        }
        let mut terminal = Terminal::new(80, 24, 0).unwrap();
        terminal.write("line\r\n".repeat(100).as_bytes());
        assert_eq!(terminal.history().unwrap(), 0);
    }

    #[test]
    fn an_emoji_sequence_is_one_cluster_as_tmux_draws_it() {
        let mut terminal = Terminal::new(10, 1, 0).unwrap();
        terminal.write("\u{1f469}\u{200d}\u{1f4bb}\u{26a0}\u{fe0f}".as_bytes());
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        assert_eq!(terminal.cursor().unwrap(), (4, 0));
        let (text, cell) = screen.cell(0, 0).unwrap();
        assert_eq!(
            (text, cell.width),
            ("\u{1f469}\u{200d}\u{1f4bb}", Width::Wide)
        );
        let (text, cell) = screen.cell(0, 2).unwrap();
        assert_eq!((text, cell.width), ("\u{26a0}\u{fe0f}", Width::Wide));
    }

    #[test]
    fn reading_again_replaces_the_screen() {
        let mut terminal = Terminal::new(4, 2, 0).unwrap();
        let mut screen = Screen::default();
        terminal.write(b"ab");
        terminal.read_screen(&mut screen).unwrap();
        terminal.write(b"\x1b[2J\x1b[Hc");
        terminal.read_screen(&mut screen).unwrap();

        let mut expected = Screen::default();
        expected.clear(4, 2);
        expected.push("c", Width::Narrow, Style::default());
        for _ in 1..8 {
            expected.push("", Width::Narrow, Style::default());
        }
        expected.set_cursor(Cursor {
            col: 1,
            row: 0,
            visible: true,
        });
        assert_eq!(screen, expected);
    }

    #[test]
    fn history_rows_keep_their_numbers_and_read_without_moving_the_view() {
        let mut terminal = Terminal::new(4, 3, 100).unwrap();
        let lines: Vec<String> = (0..10).map(|n| format!("l{n}")).collect();
        terminal.write(lines.join("\r\n").as_bytes());
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        assert_eq!(screen.top(), 7);
        let mut rows = Screen::default();
        terminal.read_rows(2..5, &mut rows).unwrap();
        assert_eq!((rows.top(), rows.rows()), (2, 3));
        assert_eq!(rows.cell(0, 1).unwrap().0, "2");
        assert_eq!(rows.cell(2, 1).unwrap().0, "4");
        terminal.read_screen(&mut screen).unwrap();
        assert_eq!(screen.top(), 7);
        terminal.restore_scrolled_row(1);
        terminal.read_rows(5..20, &mut rows).unwrap();
        assert_eq!(rows.rows(), 5);
        terminal.read_screen(&mut screen).unwrap();
        assert_eq!(screen.top(), 1);
    }

    #[test]
    fn a_shorter_screen_keeps_its_rows_on_screen() {
        let mut terminal = Terminal::new(10, 6, 100).unwrap();
        terminal.write(b"prompt");
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        terminal.resize(10, 3).unwrap();
        terminal.read_screen(&mut screen).unwrap();
        let row: String = (0..6)
            .map(|col| screen.cell(0, col).unwrap().0.to_owned())
            .collect();
        assert_eq!((terminal.history().unwrap(), row.as_str()), (0, "prompt"));
    }

    #[test]
    fn rows_a_line_feed_erases_without_history_end_the_numbering() {
        let mut terminal = Terminal::new(4, 3, 0).unwrap();
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        let epoch = screen.history_epoch();
        terminal.write(b"a\r\nb\r\nc\r\nd\r\ne\r\nf");
        terminal.read_screen(&mut screen).unwrap();
        assert_ne!(screen.history_epoch(), epoch);
        // So does a scroll of the whole alternate screen.
        let mut terminal = Terminal::new(4, 3, 100).unwrap();
        terminal.write(b"\x1b[?1049h");
        terminal.read_screen(&mut screen).unwrap();
        let epoch = screen.history_epoch();
        terminal.write(b"a\r\nb\r\nc\r\nd\r\ne\r\nf");
        terminal.read_screen(&mut screen).unwrap();
        assert_ne!(screen.history_epoch(), epoch);
    }

    #[test]
    fn scrolling_a_region_keeps_row_numbers() {
        let mut terminal = Terminal::new(4, 4, 100).unwrap();
        terminal.write(b"0\r\n1\r\n2\r\n3\r\n4\r\n5\r\nA\r\nB\r\nC\r\nD");
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        let (epoch, top) = (screen.history_epoch(), screen.top());
        // Scroll rows 3 and 4 up by one; the history does not change.
        terminal.write(b"\x1b[3;4r\x1b[4;1H\n\x1b[r");
        terminal.read_screen(&mut screen).unwrap();
        assert_eq!((screen.history_epoch(), screen.top()), (epoch, top));
    }

    #[test]
    fn a_taller_screen_keeps_row_numbers_through_region_scrolls() {
        let mut terminal = Terminal::new(4, 3, 100).unwrap();
        terminal.write(b"0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9");
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        let (epoch, top) = (screen.history_epoch(), screen.top());
        let mut rows = Screen::default();
        terminal.read_rows(top - 2..top - 1, &mut rows).unwrap();
        let before = rows.cell(0, 0).unwrap().0.to_owned();
        terminal.resize(4, 5).unwrap();
        terminal.write(b"\x1b[2;5r\x1b[5;1H\n\n\x1b[r");
        terminal.read_screen(&mut screen).unwrap();
        assert_eq!(screen.history_epoch(), epoch);
        terminal.read_rows(top - 2..top - 1, &mut rows).unwrap();
        assert_eq!(rows.cell(0, 0).unwrap().0, before);
    }

    #[test]
    fn a_new_width_starts_row_numbers_anew() {
        let mut terminal = Terminal::new(4, 3, 10).unwrap();
        terminal.write(b"abcdefgh\r\nij\r\nkl\r\nmn");
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        let epoch = screen.history_epoch();
        terminal.resize(4, 2).unwrap();
        terminal.read_screen(&mut screen).unwrap();
        assert_eq!(screen.history_epoch(), epoch);
        // Widening joins the wrapped row, moving later rows up.
        terminal.resize(8, 2).unwrap();
        terminal.read_screen(&mut screen).unwrap();
        assert_ne!(screen.history_epoch(), epoch);
        assert_eq!(screen.first(), 0);
    }

    #[test]
    fn rows_keep_their_numbers_while_full_history_drops_its_oldest() {
        // Wider columns fill each history page with fewer lines, so eviction
        // triggers in 2k rows instead of 20k while proving the same
        // survival-through-eviction and disappearance invariants.
        let mut terminal = Terminal::new(200, 3, 10).unwrap();
        let mut next = 0;
        let mut write = |terminal: &mut Terminal, count: usize| {
            let mut out = String::new();
            for _ in 0..count {
                out.push_str(&format!("\r\nr{next}"));
                next += 1;
            }
            terminal.write(out.as_bytes());
        };
        // Fill the history past its limit, so it is already dropping rows.
        write(&mut terminal, 2_000);
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        let epoch = screen.history_epoch();
        let held = terminal.history().unwrap();
        assert!(held > 0 && held < 1_500, "{held}");
        let row = screen.top();
        let text = |screen: &Screen| -> String {
            (0..screen.cols())
                .filter_map(|col| screen.cell(0, col).map(|(text, _)| text.to_owned()))
                .collect::<String>()
                .trim()
                .to_owned()
        };
        let mut rows = Screen::default();
        terminal.read_rows(row..row + 1, &mut rows).unwrap();
        let before = text(&rows);
        assert!(before.starts_with('r'), "{before:?}");

        write(&mut terminal, held / 2);
        terminal.read_screen(&mut screen).unwrap();
        assert_eq!(screen.history_epoch(), epoch);
        assert!(screen.first() > 0);
        assert!(row >= screen.first());
        terminal.read_rows(row..row + 1, &mut rows).unwrap();
        assert_eq!((rows.top(), text(&rows)), (row, before));

        // Once the row itself is dropped, its number no longer names it:
        // either it is before the first row held or numbering began anew.
        write(&mut terminal, held * 2);
        terminal.read_screen(&mut screen).unwrap();
        assert!(screen.history_epoch() != epoch || row < screen.first());
    }

    #[test]
    fn a_wide_scalar_wraps_before_overwriting_the_last_column() {
        for (glyph, last, next) in [("界", "d", "界"), ("┐", "┐", "")] {
            for split in 0..=glyph.len() {
                let mut terminal = Terminal::new(4, 3, 0).unwrap();
                terminal.write(b"abcd\rabc");
                terminal.write(&glyph.as_bytes()[..split]);
                terminal.write(&glyph.as_bytes()[split..]);
                let mut screen = Screen::default();
                terminal.read_screen(&mut screen).unwrap();
                assert_eq!(screen.cell(0, 3).unwrap().0, last);
                assert_eq!(screen.cell(1, 0).unwrap().0, next);
            }
        }
    }

    #[test]
    fn a_batched_wide_run_keeps_the_old_margin_cell_and_its_style() {
        let mut terminal = Terminal::new(5, 3, 0).unwrap();
        terminal.write(b"\x1b[44mabcdE\r");
        // A run starting at column zero takes the engine's batched print path.
        terminal.write("天地界".as_bytes());
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        let (text, edge) = screen.cell(0, 4).unwrap();
        assert_eq!(text, "E");
        assert_eq!(edge.style.background, Color::Palette(4));
        assert_eq!(screen.cell(1, 0).unwrap().0, "界");

        // Wrapping from a wide character's trailing cell preserves both halves.
        terminal.write("\rabc漢\x1b[2;5H字".as_bytes());
        terminal.read_screen(&mut screen).unwrap();
        assert_eq!(screen.cell(1, 3).unwrap().0, "漢");
        assert_eq!(screen.cell(1, 4).unwrap().1.width, Width::Spacer);
        assert_eq!(screen.cell(2, 0).unwrap().0, "字");
    }

    #[test]
    fn screen_copy_keeps_codepoints_clusters_and_empty_background_cells() {
        let mut terminal = Terminal::new(10, 2, 0).unwrap();
        terminal.write("Aé界🙂e\u{301}\r\n\x1b[48;2;3;4;5m\x1b[2K".as_bytes());
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        for (column, text, width) in [
            (0, "A", Width::Narrow),
            (1, "é", Width::Narrow),
            (2, "界", Width::Wide),
            (3, "", Width::Spacer),
            (4, "🙂", Width::Wide),
            (5, "", Width::Spacer),
            (6, "e\u{301}", Width::Narrow),
            (7, "", Width::Narrow),
        ] {
            let (actual, cell) = screen.cell(0, column).unwrap();
            assert_eq!((actual, cell.width), (text, width));
        }
        for column in 0..10 {
            let (text, cell) = screen.cell(1, column).unwrap();
            assert_eq!(text, "");
            assert_eq!(cell.style.background, Color::Rgb(3, 4, 5));
        }
    }

    #[test]
    fn row_hints_and_direct_push_preserve_erases_spaces_wrap_spacers_and_clusters() {
        let mut terminal = Terminal::new(8, 5, 16).unwrap();
        // Row 0: styled then erased with nonzero palette 196 (must keep codepoint empty, not leak color union).
        terminal.write(b"\x1b[1;31mhi\x1b[0;48;5;196m\x1b[2K\r\n");
        // Row 1: reset SGR, literal space, then nonzero RGB(200, 100, 50) erase to end of line.
        terminal.write(b"\x1b[0m \x1b[48;2;200;100;50m\x1b[K\r\n");
        // Row 2: reset SGR, 7 narrow chars + wide glyph forces WrapSpacer at col 7, wide glyph on row 3.
        terminal.write("\x1b[0m1234567界".as_bytes());
        // Row 4: combining cluster + ZWJ emoji on a plain unstyled row.
        terminal.write("\r\ne\u{301}👨‍👩‍👧‍👦".as_bytes());

        // Prefill destination screen with stale cells to ensure clear/push resets everything.
        let mut screen = Screen::default();
        screen.clear(8, 5);
        screen.push(
            "stale",
            Width::Wide,
            Style {
                foreground: Color::Rgb(9, 8, 7),
                ..Style::default()
            },
        );
        terminal.read_screen(&mut screen).unwrap();

        // Row 0: palette-196 background on empty cells, no bold/fg residue.
        for col in 0..8 {
            let (text, cell) = screen.cell(0, col).unwrap();
            assert_eq!(text, "");
            assert_eq!(cell.width, Width::Narrow);
            assert_eq!(cell.style.background, Color::Palette(196));
            assert_eq!(cell.style.foreground, Color::Default);
            assert_eq!(cell.style.attributes, Attributes::default());
        }

        // Row 1: col 0 is literal space (" ", len 1, Default bg); cols 1..8 are empty RGB(200,100,50).
        let (sp_text, sp_cell) = screen.cell(1, 0).unwrap();
        assert_eq!(sp_text, " ");
        assert_eq!(sp_cell.style.background, Color::Default);
        for col in 1..8 {
            let (text, cell) = screen.cell(1, col).unwrap();
            assert_eq!(text, "");
            assert_eq!(cell.style.background, Color::Rgb(200, 100, 50));
        }

        // Row 2 wraps into row 3 with WrapSpacer at col 7 and Wide + Spacer at row 3 cols 0..2.
        assert!(screen.row_wrapped(2));
        assert_eq!(screen.cell(2, 7).unwrap().1.width, Width::WrapSpacer);
        assert_eq!(screen.cell(2, 7).unwrap().0, "");
        assert_eq!(screen.cell(3, 0).unwrap().0, "界");
        assert_eq!(screen.cell(3, 0).unwrap().1.width, Width::Wide);
        assert_eq!(screen.cell(3, 1).unwrap().1.width, Width::Spacer);

        // Row 4 keeps combining mark and ZWJ family cluster intact.
        assert_eq!(screen.cell(4, 0).unwrap().0, "e\u{301}");
        assert_eq!(screen.cell(4, 1).unwrap().0, "👨‍👩‍👧‍👦");
        assert_eq!(screen.cell(4, 1).unwrap().1.width, Width::Wide);
        assert_eq!(screen.cell(4, 2).unwrap().1.width, Width::Spacer);
    }

    #[test]
    fn incremental_read_screen_matches_full_read_oracle_across_operations() {
        let mut inc = Terminal::new(20, 6, 100).unwrap();
        let mut full = Terminal::new(20, 6, 100).unwrap();
        let mut inc_screen = Screen::default();
        let mut full_screen = Screen::default();

        let assert_parity = |inc: &mut Terminal,
                             full: &mut Terminal,
                             inc_s: &mut Screen,
                             full_s: &mut Screen,
                             label: &str| {
            inc.read_screen(inc_s).unwrap();
            full.cached_valid = false;
            full.read_screen(full_s).unwrap();
            assert_eq!(inc_s, full_s, "mismatch after {label}");
        };

        let feed = |inc: &mut Terminal, full: &mut Terminal, bytes: &[u8]| {
            inc.write(bytes);
            full.write(bytes);
        };

        // 1. Initial fill with colors, wide glyphs, and combining marks.
        let init = "\x1b[1;32mRow0\x1b[0m alpha\r\nRow1 界e\u{301}\r\n\x1b[48;5;25mRow2 bg\x1b[0m\r\nRow3\r\nRow4\r\nRow5".as_bytes();
        feed(&mut inc, &mut full, init);
        assert_parity(
            &mut inc,
            &mut full,
            &mut inc_screen,
            &mut full_screen,
            "initial fill",
        );

        // 2. Partial single-char edit on row 1 (cursor moves from row 5 -> row 1).
        let gen_before: Vec<u64> = (0..6).map(|r| inc_screen.row_generation(r)).collect();
        feed(&mut inc, &mut full, b"\x1b[2;1H\x1b[31mX\x1b[0m");
        assert_parity(
            &mut inc,
            &mut full,
            &mut inc_screen,
            &mut full_screen,
            "partial edit",
        );
        assert_ne!(inc_screen.row_generation(1), gen_before[1]);
        for r in [0u16, 2, 3, 4] {
            assert_eq!(
                inc_screen.row_generation(r),
                gen_before[usize::from(r)],
                "clean row {r} rebuilt"
            );
        }

        // 2b. Same-row typing on row 1: all other rows must remain untouched.
        let gen_before: Vec<u64> = (0..6).map(|r| inc_screen.row_generation(r)).collect();
        feed(&mut inc, &mut full, b"Y");
        assert_parity(
            &mut inc,
            &mut full,
            &mut inc_screen,
            &mut full_screen,
            "same-row typing",
        );
        assert_ne!(inc_screen.row_generation(1), gen_before[1]);
        for r in [0u16, 2, 3, 4, 5] {
            assert_eq!(
                inc_screen.row_generation(r),
                gen_before[usize::from(r)],
                "unrelated row {r} rebuilt on same-row typing"
            );
        }

        // 3. Cursor-only move from row 1 to row 4: unrelated rows must stay clean, cursor updates.
        let gen_before: Vec<u64> = (0..6).map(|r| inc_screen.row_generation(r)).collect();
        feed(&mut inc, &mut full, b"\x1b[5;12H");
        assert_parity(
            &mut inc,
            &mut full,
            &mut inc_screen,
            &mut full_screen,
            "cursor-only move",
        );
        assert_eq!(
            inc_screen.cursor(),
            Cursor {
                col: 11,
                row: 4,
                visible: true
            }
        );
        for r in [0u16, 2, 3, 5] {
            assert_eq!(
                inc_screen.row_generation(r),
                gen_before[usize::from(r)],
                "cursor move rebuilt unrelated row {r}"
            );
        }

        // 4. Scroll into history + read_rows must not corrupt cached live view.
        feed(
            &mut inc,
            &mut full,
            b"\x1b[6;1H\r\nLine6\r\nLine7\r\nLine8\r\nLine9",
        );
        assert_parity(
            &mut inc,
            &mut full,
            &mut inc_screen,
            &mut full_screen,
            "scroll into history",
        );
        let mut hist = Screen::default();
        inc.read_rows(0..3, &mut hist).unwrap();
        assert_parity(
            &mut inc,
            &mut full,
            &mut inc_screen,
            &mut full_screen,
            "after read_rows",
        );

        // 5. Scroll region edit.
        feed(
            &mut inc,
            &mut full,
            b"\x1b[2;5r\x1b[5;1H\nRegionScroll\x1b[r",
        );
        assert_parity(
            &mut inc,
            &mut full,
            &mut inc_screen,
            &mut full_screen,
            "scroll region",
        );

        // 6. Alternate screen switch and return.
        feed(
            &mut inc,
            &mut full,
            b"\x1b[?1049h\x1b[1;1HAltScreen\x1b[3;4HMid",
        );
        assert_parity(
            &mut inc,
            &mut full,
            &mut inc_screen,
            &mut full_screen,
            "alt screen enter",
        );
        feed(&mut inc, &mut full, b"\x1b[?1049l");
        assert_parity(
            &mut inc,
            &mut full,
            &mut inc_screen,
            &mut full_screen,
            "alt screen leave",
        );

        // 7. Resize (taller, narrower, wider).
        for (cols, rows, label) in [(20, 8, "taller"), (12, 4, "narrower"), (24, 6, "wider")] {
            inc.resize(cols, rows).unwrap();
            full.resize(cols, rows).unwrap();
            assert_parity(
                &mut inc,
                &mut full,
                &mut inc_screen,
                &mut full_screen,
                label,
            );
        }

        // 8. Clear line and clear screen.
        feed(&mut inc, &mut full, b"\x1b[1;3H\x1b[K");
        assert_parity(
            &mut inc,
            &mut full,
            &mut inc_screen,
            &mut full_screen,
            "clear line",
        );
        feed(&mut inc, &mut full, b"\x1b[2J\x1b[HAfterClear");
        assert_parity(
            &mut inc,
            &mut full,
            &mut inc_screen,
            &mut full_screen,
            "clear screen",
        );
    }
}

#[cfg(test)]
mod perf_r2;
