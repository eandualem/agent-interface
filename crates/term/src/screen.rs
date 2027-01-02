//! Owned display data: a copy of a terminal's visible screen that a renderer
//! can draw without access to the engine.

use std::mem::size_of;
use std::sync::Arc;

/// One row of a [`Screen`], shared across frames when unchanged.
#[derive(Clone, Debug, Default)]
pub(crate) struct RowData {
    pub(crate) cells: Vec<Cell>,
    /// Every cell's text in this row, concatenated in column order.
    pub(crate) text: String,
    pub(crate) wrapped: bool,
    pub(crate) generation: u64,
}

impl PartialEq for RowData {
    fn eq(&self, other: &Self) -> bool {
        self.cells == other.cells && self.text == other.text && self.wrapped == other.wrapped
    }
}

impl Eq for RowData {}

impl RowData {
    pub(crate) fn clear_for_cols(&mut self, cols: u16, generation: u64) {
        self.cells.clear();
        let needed = usize::from(cols);
        if self.cells.capacity() < needed {
            self.cells.reserve(needed - self.cells.len());
        }
        self.text.clear();
        self.wrapped = false;
        self.generation = generation;
    }

    pub(crate) fn push(&mut self, text: &str, width: Width, style: Style) {
        self.cells.push(Cell {
            text_start: self.text.len() as u32,
            text_len: text.len() as u32,
            width,
            style,
        });
        self.text.push_str(text);
    }

    pub(crate) fn push_empty(&mut self, width: Width, style: Style) {
        self.cells.push(Cell {
            text_start: self.text.len() as u32,
            text_len: 0,
            width,
            style,
        });
    }

    pub(crate) fn push_char(&mut self, ch: char, width: Width, style: Style) {
        let text_start = self.text.len() as u32;
        self.text.push(ch);
        self.cells.push(Cell {
            text_start,
            text_len: ch.len_utf8() as u32,
            width,
            style,
        });
    }

    pub(crate) fn size_in_bytes(&self) -> usize {
        self.cells.len() * size_of::<Cell>() + self.text.len() + size_of::<bool>()
    }
}

pub(crate) fn recycle_row(arc: Arc<RowData>, spare: &mut Vec<RowData>, spare_cap: usize) {
    if spare.len() < spare_cap
        && let Ok(row) = Arc::try_unwrap(arc)
    {
        spare.push(row);
    }
}

/// The visible screen of a terminal, copied out of the engine.
///
/// A `Screen` holds no engine handle, so the thread that owns the terminal can
/// hand it to the user-interface thread
/// (`ARCHITECTURE.md`). Reading
/// into the same `Screen` again reuses its allocations and shares unchanged
/// rows across frames.
///
/// `Terminal::read_screen` fills a screen from the engine. Building one cell
/// by cell with [`Screen::clear`] and [`Screen::push`] is for comparisons and
/// tests.
#[derive(Clone, Debug, Default)]
pub struct Screen {
    cols: u16,
    rows: u16,
    pub(crate) row_data: Vec<Arc<RowData>>,
    push_row: usize,
    cursor: Cursor,
    pub(crate) cursor_in_viewport: bool,
    pub(crate) mouse_input: bool,
    /// The history row shown in the first row; see [`Screen::top`].
    pub(crate) top: usize,
    /// The number of the oldest retained row.
    pub(crate) first: usize,
    /// The number after the newest row's.
    pub(crate) end: usize,
    pub(crate) history_epoch: u64,
}

impl PartialEq for Screen {
    fn eq(&self, other: &Self) -> bool {
        self.cols == other.cols
            && self.rows == other.rows
            && self.row_data == other.row_data
            && self.cursor == other.cursor
            && self.cursor_in_viewport == other.cursor_in_viewport
            && self.mouse_input == other.mouse_input
            && self.top == other.top
            && self.first == other.first
            && self.end == other.end
            && self.history_epoch == other.history_epoch
    }
}

impl Eq for Screen {}

/// One cell of a [`Screen`]. Its text is read through [`Screen::cell`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    pub(crate) text_start: u32,
    pub(crate) text_len: u32,
    /// How the cell's text spans columns.
    pub width: Width,
    /// The cell's colours and attributes.
    pub style: Style,
}

/// How a cell's text spans columns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Width {
    /// The text takes one column.
    #[default]
    Narrow,
    /// The text takes two columns: this cell and the [`Width::Spacer`] after
    /// it.
    Wide,
    /// The second column of a wide character. It has no text of its own.
    Spacer,
    /// The last column of a row, left empty because the next character was
    /// wide and wrapped to the next row.
    WrapSpacer,
}

/// A cell's colours and attributes, as the program set them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    /// The text colour.
    pub foreground: Color,
    /// The background colour.
    pub background: Color,
    /// The underline, if any.
    pub underline: Underline,
    /// Bold, italic and the other on-or-off attributes.
    pub attributes: Attributes,
}

/// A colour as the program set it, before any palette is applied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Color {
    /// The terminal's default colour.
    #[default]
    Default,
    /// An entry of the 256-colour palette.
    Palette(u8),
    /// A direct colour: red, green and blue.
    Rgb(u8, u8, u8),
}

/// The kind of underline under a cell's text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Underline {
    /// No underline.
    #[default]
    None,
    /// A single line.
    Single,
    /// A double line.
    Double,
    /// A wavy line.
    Curly,
    /// A dotted line.
    Dotted,
    /// A dashed line.
    Dashed,
}

/// A set of on-or-off text attributes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attributes(u8);

impl Attributes {
    /// Bold text.
    pub const BOLD: Self = Self(1);
    /// Faint, or dim, text.
    pub const FAINT: Self = Self(1 << 1);
    /// Italic text.
    pub const ITALIC: Self = Self(1 << 2);
    /// Blinking text.
    pub const BLINK: Self = Self(1 << 3);
    /// Foreground and background swapped.
    pub const INVERSE: Self = Self(1 << 4);
    /// Hidden text.
    pub const INVISIBLE: Self = Self(1 << 5);
    /// Text with a line through it.
    pub const STRIKETHROUGH: Self = Self(1 << 6);
    /// Text with a line above it.
    pub const OVERLINE: Self = Self(1 << 7);

    /// Returns whether every attribute in `other` is set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Sets every attribute in `other`.
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

/// Where the cursor is and whether it is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    /// The column, counted from zero at the left.
    pub col: u16,
    /// The row, counted from zero at the top of the screen.
    pub row: u16,
    /// Whether the cursor is shown on this screen.
    pub visible: bool,
}

impl Screen {
    /// Returns the number of columns.
    pub fn cols(&self) -> u16 {
        self.cols
    }

    /// Returns the number of rows.
    pub fn rows(&self) -> u16 {
        self.rows
    }

    /// Returns the cursor.
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    /// Whether the program cursor is in this viewport, even if its drawing is hidden.
    pub fn cursor_in_viewport(&self) -> bool {
        self.cursor_in_viewport
    }

    /// The history row shown in the first row. A row keeps its number as
    /// output arrives and as the oldest rows are dropped to make room, so a
    /// selection can follow it while the screen scrolls.
    pub fn top(&self) -> usize {
        self.top
    }

    /// The number of the oldest row the history still holds: rows before it
    /// have been dropped.
    pub fn first(&self) -> usize {
        self.first
    }

    /// The number after that of the newest row, which is on the live screen.
    pub fn end(&self) -> usize {
        self.end
    }

    /// Changes when retained row numbers are invalidated by history loss or
    /// switching screen buffers.
    pub fn history_epoch(&self) -> u64 {
        self.history_epoch
    }

    /// Whether the displayed live program owns unmodified mouse clicks.
    pub fn mouse_input(&self) -> bool {
        self.mouse_input
    }

    /// Leaves clicks to the viewer even when the program tracks the mouse,
    /// as for a screen shown read-only.
    pub fn keep_mouse_local(&mut self) {
        self.mouse_input = false;
    }

    /// Returns the text and the cell at `row` and `col`, counted from zero at
    /// the top left, or `None` outside the screen. The text is a whole
    /// grapheme cluster, and empty when the cell has none.
    pub fn cell(&self, row: u16, col: u16) -> Option<(&str, Cell)> {
        if row >= self.rows || col >= self.cols {
            return None;
        }
        let row_data = self.row_data.get(usize::from(row))?;
        let cell = *row_data.cells.get(usize::from(col))?;
        let start = cell.text_start as usize;
        let text = row_data.text.get(start..start + cell.text_len as usize)?;
        Some((text, cell))
    }

    /// Process-unique non-zero generation counter for `row` when produced by
    /// [`crate::Terminal::read_screen`], changing whenever that row is rebuilt.
    /// Returns `0` for out-of-bounds rows or screens built without caching
    /// (for example via [`Screen::clear`] and [`Screen::push`]).
    pub fn row_generation(&self, row: u16) -> u64 {
        self.row_data
            .get(usize::from(row))
            .map_or(0, |row| row.generation)
    }

    /// Returns the number of bytes this screen's display data takes: what a
    /// copy of it hands to the user interface.
    pub fn size_in_bytes(&self) -> usize {
        self.row_data.iter().map(|row| row.size_in_bytes()).sum()
    }

    /// Empties the screen and sets its size, keeping its allocations. Then
    /// [`Screen::push`] every cell, row by row from the top left.
    pub fn clear(&mut self, cols: u16, rows: u16) {
        self.cols = cols;
        self.rows = rows;
        self.push_row = 0;
        let count = usize::from(rows);
        self.row_data.truncate(count);
        for slot in &mut self.row_data {
            Arc::make_mut(slot).clear_for_cols(cols, 0);
        }
        while self.row_data.len() < count {
            let mut row = RowData::default();
            row.clear_for_cols(cols, 0);
            self.row_data.push(Arc::new(row));
        }
        self.clear_cursor();
        self.mouse_input = false;
        self.top = 0;
        self.first = 0;
        self.end = 0;
    }

    /// Adds the next cell, after the cells already pushed.
    pub fn push(&mut self, text: &str, width: Width, style: Style) {
        let cols = usize::from(self.cols);
        if cols == 0 {
            return;
        }
        while self.push_row < self.row_data.len()
            && self.row_data[self.push_row].cells.len() >= cols
        {
            self.push_row += 1;
        }
        if let Some(slot) = self.row_data.get_mut(self.push_row) {
            Arc::make_mut(slot).push(text, width, style);
        }
    }

    /// Synchronises this screen's rows with `source`, recycling displaced unique rows.
    pub(crate) fn sync_rows_from(
        &mut self,
        cols: u16,
        rows: u16,
        source: &[Arc<RowData>],
        spare: &mut Vec<RowData>,
        spare_cap: usize,
    ) {
        self.cols = cols;
        self.rows = rows;
        self.push_row = 0;
        while self.row_data.len() > source.len() {
            if let Some(old) = self.row_data.pop() {
                recycle_row(old, spare, spare_cap);
            }
        }
        for (dst, src) in self.row_data.iter_mut().zip(source.iter()) {
            if !Arc::ptr_eq(dst, src) {
                let old = std::mem::replace(dst, Arc::clone(src));
                recycle_row(old, spare, spare_cap);
            }
        }
        if self.row_data.len() < source.len() {
            self.row_data.reserve(source.len() - self.row_data.len());
            for src in &source[self.row_data.len()..] {
                self.row_data.push(Arc::clone(src));
            }
        }
    }

    /// Releases all rows held by this screen into `spare` when uniquely owned.
    pub(crate) fn drain_rows_into_spare(&mut self, spare: &mut Vec<RowData>, spare_cap: usize) {
        for old in self.row_data.drain(..) {
            recycle_row(old, spare, spare_cap);
        }
        self.push_row = 0;
    }

    /// Replaces this screen's rows with freshly extracted rows.
    pub(crate) fn set_rows(&mut self, cols: u16, rows: u16, row_data: Vec<Arc<RowData>>) {
        self.cols = cols;
        self.rows = rows;
        self.row_data = row_data;
        self.push_row = 0;
    }

    /// Whether a row continues directly onto the next row without a line break.
    pub fn row_wrapped(&self, row: u16) -> bool {
        self.row_data
            .get(usize::from(row))
            .is_some_and(|row| row.wrapped)
    }

    /// Records a row's soft-wrap flag when copying terminal display data.
    pub(crate) fn set_row_wrapped(&mut self, row: u16, wrapped: bool) {
        if let Some(slot) = self.row_data.get_mut(usize::from(row)) {
            Arc::make_mut(slot).wrapped = wrapped;
        }
    }

    /// Clears a cursor whose actual position is unavailable.
    pub fn clear_cursor(&mut self) {
        self.cursor = Cursor::default();
        self.cursor_in_viewport = false;
    }

    /// Sets the cursor at an in-viewport position.
    pub fn set_cursor(&mut self, cursor: Cursor) {
        self.cursor = cursor;
        self.cursor_in_viewport = true;
    }
}
