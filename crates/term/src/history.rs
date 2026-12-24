//! The rows above a terminal's screen, carried into a new terminal.
//!
//! A remote terminal starts a new engine when output was lost or its
//! connection came back, and its host then draws only the screen. The rows
//! above are turned into terminal output again, which the new terminal is fed
//! before the host's repaint.

use libghostty_vt::{screen::Screen as EngineScreen, terminal::ScrollViewport};

use crate::restore::write_sgr;
use crate::screen::RowData;
use crate::{Cell, Color, Error, STREAM_HISTORY, Style, Terminal, Width, extract_row};

/// The rows above a terminal's screen, from [`Terminal::into_history`]. It
/// holds no engine handle, so it can go to another thread.
#[derive(Debug)]
pub struct History {
    /// The output that makes the rows, the last one ended like the others.
    pub(crate) output: Vec<u8>,
    rows: usize,
    /// The terminal's columns and rows.
    size: (u16, u16),
    /// The row a person had scrolled to, counted from the oldest.
    scrolled: Option<usize>,
}

impl Terminal {
    /// Gives this terminal up for the newest 10,000 rows above its screen: on
    /// the alternate screen, those of the primary one. The host's repaint waits
    /// while they are read, so there is a limit.
    ///
    /// Links and underline colours are lost, and empty cells before the end of
    /// a row become spaces.
    pub fn into_history(mut self) -> Result<History, Error> {
        // Before leaving the alternate screen: that one is never scrolled,
        // and a person looking at it is at the live end.
        let scrolled = self.scrolled_row()?;
        if self.engine.active_screen().map_err(Error)? != EngineScreen::Primary {
            // The output may have broken off inside a sequence: CAN ends it.
            self.engine.vt_write(b"\x18\x1b[?1049l");
        }
        let size = (
            self.engine.cols().map_err(Error)?,
            self.engine.rows().map_err(Error)?,
        );
        let held = self.history()?;
        let oldest = held.saturating_sub(STREAM_HISTORY);
        let mut writer = Writer::default();
        let mut data = RowData::default();
        let mut row = oldest;
        while row < held {
            self.engine.scroll_viewport(ScrollViewport::Row(row));
            let snapshot = self.render.update(&self.engine).map_err(Error)?;
            let mut rows = self.rows.update(&snapshot).map_err(Error)?;
            while row < held
                && let Some(line) = rows.next()
            {
                data.clear_for_cols(size.0, 0);
                extract_row(&mut self.cells, &mut self.grapheme, line, &mut data)?;
                writer.row(&data);
                row += 1;
            }
        }
        Ok(History {
            output: writer.finish(),
            rows: held - oldest,
            size,
            scrolled: scrolled.map(|row| row.saturating_sub(oldest)),
        })
    }

    /// Writes `history` above the screen of this terminal, which has to be
    /// new, and leaves the screen to the host's repaint. A taller screen than
    /// the one it was taken from takes the newest rows back, as in tmux: the
    /// repaint brings them, over these.
    ///
    /// Returns the row for [`Terminal::restore_scrolled_row`] once the repaint
    /// is complete, if a person had scrolled up. At another width there is
    /// none, as the rows wrap elsewhere.
    pub fn write_history(&mut self, history: &History) -> Result<Option<usize>, Error> {
        let (cols, rows) = (
            self.engine.cols().map_err(Error)?,
            self.engine.rows().map_err(Error)?,
        );
        let screen = usize::from(rows.min(history.size.1));
        self.write_stream(&history.output);
        self.write_stream("\n".repeat(screen.saturating_sub(1)).as_bytes());
        // Where a new terminal has its cursor.
        self.write_stream(b"\x1b[H");
        if cols != history.size.0 {
            return Ok(None);
        }
        // The oldest rows, if this terminal has no room for all of them.
        let gone = (history.rows + screen).saturating_sub(self.history()? + usize::from(rows));
        Ok(history.scrolled.map(|row| row.saturating_sub(gone)))
    }
}

/// Turns rows into the output that makes them.
#[derive(Default)]
struct Writer {
    output: Vec<u8>,
    /// The style the output has set.
    style: Style,
    /// The width of the last cell of a row that has not been ended, because it
    /// wraps into the next one.
    open: Option<Width>,
}

impl Writer {
    fn row(&mut self, row: &RowData) {
        let last = row.cells.last().filter(|_| row.wrapped);
        let last = last.map(|last| last.width);
        let end = match last {
            // The wide character that wraps makes the free column.
            Some(Width::WrapSpacer) => row.cells.len() - 1,
            // Only a full row wraps, so its empty cells are written too.
            Some(_) => row.cells.len(),
            None => {
                let blank = |cell: &Cell| empty(cell) && cell.style == Style::default();
                let written = row.cells.iter().rposition(|cell| !blank(cell));
                written.map_or(0, |last| last + 1)
            }
        };
        if let Some(open) = self.open.take() {
            // Only what is written wraps, and only a wide character leaves a
            // column free.
            let wraps = match open {
                Width::WrapSpacer => row.cells[0].width == Width::Wide,
                _ => end > 0,
            };
            if !wraps {
                self.end_row();
            }
        }
        self.open = last;
        let mut col = 0;
        while col < end {
            let cell = &row.cells[col];
            // The second column of a wide character comes with the first.
            let run = row.cells[col..end]
                .iter()
                .take_while(|next| {
                    next.width == Width::Spacer
                        || (empty(next) == empty(cell) && next.style == cell.style)
                })
                .count();
            self.set_style(cell.style);
            if empty(cell) {
                // Spaces, as erasing and passing over do not wrap.
                self.output.resize(self.output.len() + run, b' ');
            } else {
                let last = &row.cells[col + run - 1];
                let text = cell.text_start as usize..(last.text_start + last.text_len) as usize;
                self.output.extend_from_slice(&row.text.as_bytes()[text]);
            }
            col += run;
        }
        if self.open.is_none() {
            self.end_row();
        }
    }

    fn end_row(&mut self) {
        // A line feed fills the new row with the background, a wrap does not.
        if self.style.background != Color::Default {
            self.set_style(Style::default());
        }
        self.output.extend_from_slice(b"\r\n");
    }

    fn set_style(&mut self, style: Style) {
        if self.style != style {
            write_sgr(&mut self.output, &style, Color::Default);
            self.style = style;
        }
    }

    /// Ends the last row even if it wraps into the screen: the repaint erases
    /// the row the cursor is left on.
    fn finish(mut self) -> Vec<u8> {
        if self.open.is_some() {
            self.end_row();
        }
        self.set_style(Style::default());
        self.output
    }
}

/// Whether nothing was written into the cell since it was last erased.
fn empty(cell: &Cell) -> bool {
    cell.text_len == 0 && cell.width == Width::Narrow
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Screen;

    /// What Core sends of a primary screen, without its leading ESC c.
    const REPAINT: &str = "\x1b[H\x1b[2Jfresh\r\nscreen";

    fn streamed(cols: u16, rows: u16, output: &str) -> Terminal {
        let mut terminal = Terminal::for_stream(cols, rows).unwrap();
        terminal.write_stream(output.as_bytes());
        terminal
    }

    /// `new` with the history of `old`, after `repaint`.
    fn renewed(old: Terminal, mut new: Terminal, repaint: &str) -> Terminal {
        let history = old.into_history().unwrap();
        let scrolled = new.write_history(&history).unwrap();
        assert_eq!(new.cursor().unwrap(), (0, 0));
        new.write_stream(repaint.as_bytes());
        if let Some(row) = scrolled {
            new.restore_scrolled_row(row);
        }
        new
    }

    fn shown(terminal: &mut Terminal) -> Screen {
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        screen
    }

    fn above(terminal: &mut Terminal) -> Screen {
        let first = shown(terminal).first();
        let held = terminal.history().unwrap();
        let mut rows = Screen::default();
        terminal.read_rows(first..first + held, &mut rows).unwrap();
        rows
    }

    /// The rows as text, with empty cells as spaces.
    fn lines(rows: &Screen) -> Vec<String> {
        (0..rows.rows())
            .map(|row| {
                let line: String = (0..rows.cols())
                    .filter_map(|col| rows.cell(row, col))
                    .filter(|(_, cell)| cell.width != Width::Spacer)
                    .map(|(text, _)| if text.is_empty() { " " } else { text })
                    .collect();
                line.trim_end().to_owned()
            })
            .collect()
    }

    /// What `row` draws: an empty cell like a space.
    fn drawn(rows: &Screen, row: u16) -> Vec<(&str, Width, Style)> {
        (0..rows.cols())
            .filter_map(|col| rows.cell(row, col))
            .map(|(text, cell)| {
                let text = if empty(&cell) { " " } else { text };
                (text, cell.width, cell.style)
            })
            .collect()
    }

    #[test]
    fn every_row_above_the_screen_outlives_its_engine_twice() {
        let mut terminal = streamed(
            8,
            3,
            concat!(
                "plain\r\n",
                "exactly8\r\n",
                "a long line that wraps\r\n",
                // The wide character finds one column and wraps.
                "1234567界 end\r\n",
                "\x1b[3;38;2;9;8;7m界\x1b[0m e\u{301}\r\n",
                "\x1b[1;31mred\x1b[0m   \x1b[48;5;4m\x1b[K\x1b[0m\r\n",
                "\r\n",
                "a\x1b[3Cb\r\n",
                "\x1b[44m0123456789\x1b[0m\r\n",
                // Its second row begins with an erased cell.
                "0123456789\r\x1b[X\r\n",
                "one\r\ntwo\r\nthree",
            ),
        );
        let before = above(&mut terminal);
        assert_eq!(before.rows(), 15, "every row above the last three");
        let wrapped = (0..15).filter(|row| before.row_wrapped(*row)).count();
        assert_eq!(wrapped, 5);
        assert_eq!(before.cell(5, 7).unwrap().1.width, Width::WrapSpacer);

        for time in ["once", "twice"] {
            let new = Terminal::for_stream(8, 3).unwrap();
            terminal = renewed(terminal, new, REPAINT);
            assert_eq!(lines(&shown(&mut terminal)), ["fresh", "screen", ""]);
            let after = above(&mut terminal);
            for row in 0..before.rows() {
                assert_eq!(drawn(&after, row), drawn(&before, row), "{row}, {time}");
                let wraps = |rows: &Screen| rows.row_wrapped(row);
                assert_eq!(wraps(&after), wraps(&before), "{row}, {time}");
            }
            assert_eq!(after.rows(), before.rows(), "{time}");
        }
    }

    #[test]
    fn a_wrapped_row_keeps_its_text_where_the_next_one_cannot_be_joined() {
        for (output, rows) in [
            // The next one is on the screen.
            ("0123456789\r\ntwo\r\nthree", &["01234567"][..]),
            // The next one has been erased.
            (
                "0123456789\r\x1b[K\r\none\r\ntwo\r\nthree",
                &["01234567", ""],
            ),
        ] {
            let mut old = streamed(8, 3, output);
            assert_eq!(lines(&above(&mut old)), rows);
            let mut new = renewed(old, Terminal::for_stream(8, 3).unwrap(), REPAINT);
            assert_eq!(lines(&above(&mut new)), rows);
            assert_eq!(lines(&shown(&mut new)), ["fresh", "screen", ""]);
        }
    }

    #[test]
    fn the_primary_screens_rows_survive_the_alternate_screen_on_both_sides() {
        // The output breaks off inside a sequence.
        let old = streamed(
            8,
            3,
            "one\r\ntwo\r\nthree\r\nfour\r\nfive\x1b[?1049h\x1b[Hprogram\x1b[3",
        );
        let repaint = "\x1b[H\x1b[2Jthree\r\nfour\r\nfive\x1b[?1049h\x1b[2J\x1b[Hprogram";
        let mut new = renewed(old, Terminal::for_stream(8, 3).unwrap(), repaint);
        assert_eq!(lines(&shown(&mut new)), ["program", "", ""]);
        new.write_stream(b"\x1b[?1049l");
        assert_eq!(lines(&above(&mut new)), ["one", "two"]);
        assert_eq!(lines(&shown(&mut new)), ["three", "four", "five"]);
    }

    #[test]
    fn another_width_wraps_the_rows_anew_and_shows_the_live_end() {
        for (cols, rows) in [
            (5, &["01234", "56789", "ab"][..]),
            (20, &["0123456789ab"][..]),
        ] {
            let mut old = streamed(8, 3, "0123456789ab\r\none\r\ntwo\r\nthree");
            assert_eq!(lines(&above(&mut old)), ["01234567", "89ab"]);
            old.restore_scrolled_row(0);
            let mut new = renewed(old, Terminal::for_stream(cols, 3).unwrap(), REPAINT);
            assert_eq!(new.scrolled_row().unwrap(), None);
            assert_eq!(lines(&above(&mut new)), rows);
        }
    }

    #[test]
    fn text_that_fills_a_narrower_or_wider_row_loses_no_character() {
        for (output, cols, rows) in [
            // A gap where the row is full.
            ("0123456789\x1b[Cx", 10, &["0123456789", " x"][..]),
            ("abcd\x1b[2Cgh", 4, &["abcd", "  gh"]),
            // A background that ends there.
            ("\x1b[44mab\x1b[0m", 2, &["ab"]),
        ] {
            let old = streamed(8, 3, &format!("{output}\r\none\r\ntwo\r\nthree"));
            let new = Terminal::for_stream(cols, 3).unwrap();
            let mut new = renewed(old, new, "\x1b[H\x1b[2J$");
            assert_eq!(lines(&above(&mut new)), rows, "{output:?} at {cols}");
        }
    }

    #[test]
    fn a_screen_of_another_height_shows_no_row_twice() {
        for (rows, repaint, kept) in [
            // tmux takes two rows back onto the taller screen.
            (5, "\x1b[H\x1b[2Jl2\r\nl3\r\nl4\r\nl5\r\nl6", 2),
            (2, "\x1b[H\x1b[2Jl5\r\nl6", 4),
        ] {
            let old = streamed(8, 3, "l0\r\nl1\r\nl2\r\nl3\r\nl4\r\nl5\r\nl6");
            let mut new = renewed(old, Terminal::for_stream(8, rows).unwrap(), repaint);
            assert_eq!(lines(&above(&mut new)), ["l0", "l1", "l2", "l3"][..kept]);
        }
    }

    #[test]
    fn of_many_rows_the_newest_are_carried_and_the_scrolled_one_among_them() {
        let output: Vec<String> = (0..10_103).map(|row| format!("r{row}")).collect();
        let mut old = streamed(8, 3, &output.join("\r\n"));
        assert_eq!(old.history().unwrap(), 10_100);
        old.restore_scrolled_row(5_000);

        let mut new = renewed(old, Terminal::for_stream(8, 3).unwrap(), REPAINT);
        assert_eq!(lines(&shown(&mut new)), output[5_000..5_003]);
        assert_eq!(lines(&above(&mut new)), output[100..10_100]);
    }

    #[test]
    fn a_terminal_with_less_room_keeps_the_newest_rows_and_the_scrolled_one() {
        // Wide columns fill a page of history with few rows.
        let mut old = Terminal::new(200, 3, 4_000).unwrap();
        let output: String = (0..2_000).map(|row| format!("r{row}\r\n")).collect();
        old.write_stream(output.as_bytes());
        let before = lines(&above(&mut old));
        assert_eq!(before.len(), 1_998);
        old.restore_scrolled_row(1_990);

        let mut new = renewed(old, Terminal::new(200, 3, 10).unwrap(), REPAINT);
        assert_eq!(
            lines(&shown(&mut new)),
            ["r1990", "r1991", "r1992"],
            "what a person was reading"
        );
        let after = lines(&above(&mut new));
        assert!(!after.is_empty() && after.len() < before.len());
        assert!(before.ends_with(&after));
    }
}
