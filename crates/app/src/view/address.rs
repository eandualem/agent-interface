//! The web address on a terminal's screen under the pointer.
//!
//! What opens is what a person reads: the address is found in the text in
//! sight, never in a target or letters a program hid, and a click opens only
//! one that is drawn underlined.

use super::{Grid, hit_pane, selection_point};
use crate::agent_browser::web_address;
use agent_interface_term::{Attributes, Cell, Screen, Width};
use agent_interface_tmux::control::PaneId;
use gpui::{Pixels, Point, Window, px};
use std::ops::Range;

/// An address on a screen: what it opens, and the columns it takes in its rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Address {
    pub url: String,
    pub cells: Vec<(u16, Range<u16>)>,
}

impl Address {
    /// The address that the cell at `row` and `col` belongs to.
    pub fn at(screen: &Screen, row: u16, col: u16) -> Option<Self> {
        let cols = usize::from(screen.cols());
        if row >= screen.rows() || usize::from(col) >= cols {
            return None;
        }
        let first = (0..row)
            .rev()
            .take_while(|above| runs_on(screen, *above))
            .last()
            .unwrap_or(row);
        let last = (row..screen.rows())
            .find(|row| !runs_on(screen, *row))
            .unwrap_or(row);
        // One letter for each cell, a blank where no address can go on.
        let line: String = (first..=last)
            .flat_map(|row| (0..screen.cols()).map(move |col| letter(screen, row, col)))
            .map(|letter| letter.unwrap_or(' '))
            .collect();
        let at = usize::from(row - first) * cols + usize::from(col);
        let start = line[..at].rfind(' ').map_or(0, |blank| blank + 1);
        let end = line[at..].find(' ').map_or(line.len(), |blank| at + blank);
        let word = line.get(start..end)?.to_ascii_lowercase();
        let mut schemes = word.match_indices("http").map(|(at, _)| at).filter(|at| {
            let rest = &word[*at..];
            rest.starts_with("http://") || rest.starts_with("https://")
        });
        // One in quotes stands for itself, also right behind another.
        let quoted = |scheme: &usize| word[..*scheme].ends_with('\'');
        let scheme = schemes
            .clone()
            .filter(|scheme| start + scheme <= at && quoted(scheme))
            .last()
            .or_else(|| schemes.next())?;
        let mut url = &line[start + scheme..end];
        if quoted(&scheme) {
            url = url.split('\'').next().unwrap_or(url);
        }
        let url = without_punctuation(url);
        let taken = start + scheme..start + scheme + url.len();
        // Letters up to the end of the last row may go on below it, a wide one
        // also behind a blank.
        if !taken.contains(&at) || (end + 1 >= line.len() && last + 1 == screen.rows()) {
            return None;
        }
        // What goes on in other letters is another address than its beginning.
        let cell = |at: usize| screen.cell(first + (at / cols) as u16, (at % cols) as u16);
        let other = |(text, next): &(&str, Cell)| {
            !next.style.attributes.contains(Attributes::INVISIBLE)
                && text.chars().next().is_some_and(char::is_alphanumeric)
        };
        // A wide one that did not fit the row leaves its last column blank.
        let wrapped = (end + 1).is_multiple_of(cols)
            && cell(end).is_some_and(|(text, _)| text.trim().is_empty())
            && cell(end + 1).is_some_and(|next| next.1.width == Width::Wide && other(&next));
        if wrapped || cell(end).is_some_and(|next| other(&next)) {
            return None;
        }
        let url = web_address(url)?.to_owned();
        let cells = (first..=last)
            .enumerate()
            .filter_map(|(nth, row)| {
                let of_row = |at: usize| at.saturating_sub(nth * cols).min(cols) as u16;
                let columns = of_row(taken.start)..of_row(taken.end);
                (!columns.is_empty()).then_some((row, columns))
            })
            .collect();
        Some(Self { url, cells })
    }
}

/// The cell's text, if it can be part of an address. Square brackets stand
/// around one far more often than in it.
fn letter(screen: &Screen, row: u16, col: u16) -> Option<char> {
    let (text, cell) = screen.cell(row, col)?;
    if cell.style.attributes.contains(Attributes::INVISIBLE) {
        return None;
    }
    match text.as_bytes() {
        [byte] if byte.is_ascii_alphanumeric() || b"-._~:/?#@!$&'()*+,;=%".contains(byte) => {
            Some(char::from(*byte))
        }
        _ => None,
    }
}

/// Whether an address may go on from the end of `row` into the next one. A
/// screen read back from tmux no longer knows which of its rows were wrapped,
/// so a full row counts as one.
fn runs_on(screen: &Screen, row: u16) -> bool {
    row + 1 < screen.rows()
        && letter(screen, row, screen.cols() - 1).is_some()
        && letter(screen, row + 1, 0).is_some()
}

/// `address` without what ends the sentence or the brackets it stands in.
fn without_punctuation(address: &str) -> &str {
    let count = |sought| address.matches(sought).count();
    let (mut opened, mut closed, mut quotes) = (count('('), count(')'), count('\''));
    address.trim_end_matches(|last| {
        match last {
            ')' if closed > opened => closed -= 1,
            '(' => opened -= 1,
            '\'' if quotes % 2 == 1 => quotes -= 1,
            '.' | ',' | ';' | ':' | '!' | '?' | '*' => {}
            _ => return false,
        }
        true
    })
}

impl Grid {
    /// The address to underline now: the one under the pointer while the key
    /// is held.
    pub(super) fn address_pointed_at(&self, window: &Window) -> Option<(PaneId, Address)> {
        if !window.modifiers().secondary() || !window.is_window_active() {
            return None;
        }
        let (pane, row, col) = self.cell_at(window.mouse_position())?;
        let address = Address::at(&self.screens[&pane], row, col)?;
        self.in_sight(pane, &address).then_some((pane, address))
    }

    /// What a click at `position` opens: the address underlined there, whatever
    /// the session has sent since it was drawn.
    pub(super) fn underlined_at(&self, position: Point<Pixels>) -> Option<String> {
        let (pane, row, col) = self.cell_at(position)?;
        let (_, address) = self.pointed.as_ref().filter(|(id, _)| *id == pane)?;
        address
            .cells
            .iter()
            .any(|(of, cols)| *of == row && cols.contains(&col))
            .then(|| address.url.clone())
    }

    fn cell_at(&self, position: Point<Pixels>) -> Option<(PaneId, u16, u16)> {
        let pane = hit_pane(
            &self.layout,
            &self.screens,
            self.cell,
            self.bounds?,
            position,
        )?;
        let (row, col) = selection_point(self, pane, position, false)?;
        Some((pane, row, col))
    }

    /// Whether the terminal shows all of `address`: an ended session's screen is
    /// cut at the right, one under a card at the top, and a header, a notice or
    /// that card covers rows. What a person opens over a pane is their own.
    fn in_sight(&self, pane: PaneId, address: &Address) -> bool {
        let pane = self.layout.iter().find(|layout| layout.id == pane);
        let (Some(bounds), Some(pane)) = (self.bounds, pane) else {
            return false;
        };
        let top = bounds.top() + self.lifted;
        let head = self.header_foot.map_or(top, |foot| foot.max(top));
        let foot = self
            .covered_from
            .map_or(bounds.bottom(), |top| top.min(bounds.bottom()));
        // Only for what scaling a cell rounds.
        let little = px(0.5);
        address.cells.iter().all(|(row, cols)| {
            let right = bounds.left() + self.cell.width * f32::from(pane.left + cols.end);
            let top = bounds.top() + self.cell.height * f32::from(pane.top + row);
            right <= bounds.right() + little
                && top + little >= head
                && top + self.cell.height <= foot + little
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_term::Terminal;

    fn screen(cols: u16, text: &str) -> Screen {
        let mut terminal = Terminal::new(cols, 4, 0).unwrap();
        terminal.write(text.as_bytes());
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        screen
    }

    #[test]
    fn an_address_ends_where_the_words_around_it_begin() {
        for (text, url) in [
            ("at https://a.dev/x.", "https://a.dev/x"),
            ("(https://a.dev/x)", "https://a.dev/x"),
            (
                "\"https://a.dev/x?q=1&r=2#s\",",
                "https://a.dev/x?q=1&r=2#s",
            ),
            ("[x](https://a.dev/x),", "https://a.dev/x"),
            ("https://a.dev/x_(y)", "https://a.dev/x_(y)"),
            ("https://a.dev/O'Brien", "https://a.dev/O'Brien"),
            ("['https://a.dev/x','y']", "https://a.dev/x"),
            ("at 'https://a.dev/x'.", "https://a.dev/x"),
            ("https://a.dev/?q='abc'.", "https://a.dev/?q='abc'"),
            ("https://a.dev/x_(y)).", "https://a.dev/x_(y)"),
            ("**http://localhost:3000/**", "http://localhost:3000/"),
        ] {
            let screen = screen(40, text);
            let col = text.find("://").unwrap() as u16;
            let found = Address::at(&screen, 0, col).map(|found| found.url);
            assert_eq!(found.as_deref(), Some(url), "{text}");
        }
    }

    #[test]
    fn only_a_web_address_under_the_pointer_opens() {
        let text = "see https://a.dev. file:///etc https://";
        let screen = screen(40, text);
        let found: Vec<bool> = (0..40)
            .map(|col| Address::at(&screen, 0, col).is_some())
            .collect();
        let expected: Vec<bool> = (0..40).map(|col| (4..17).contains(&col)).collect();
        assert_eq!(found, expected);
        assert_eq!(Address::at(&screen, 9, 0), None);
        assert_eq!(Address::at(&screen, 0, 40), None);
    }

    #[test]
    fn each_of_two_quoted_addresses_opens_by_itself() {
        let screen = screen(40, "['https://a.dev/x','https://b.dev/y']");
        let found = [10, 30].map(|col| Address::at(&screen, 0, col).map(|found| found.url));
        let expected = ["https://a.dev/x", "https://b.dev/y"].map(|url| Some(url.into()));
        assert_eq!(found, expected);
    }

    /// Its beginning alone would be another site or page.
    #[test]
    fn an_address_that_goes_on_in_other_letters_does_not_open() {
        for (cols, text) in [
            (40, "https://example.com.例子.test/path"),
            (40, "https://a.dev/wiki/Köln"),
            (40, "https://a.dev/wiki/Ko\u{308}ln"),
            // The wide letter does not fit the last column, or begins a row.
            (19, "https://a.dev/xyz.例"),
            (18, "https://a.dev/xyz.例"),
            // As tmux gives the first of them back.
            (19, "https://a.dev/xyz.\r\n例"),
        ] {
            let screen = screen(cols, text);
            assert_eq!(Address::at(&screen, 0, 10), None, "{text} in {cols}");
        }
        let ended = screen(40, "https://a.dev/x。例");
        let found = Address::at(&ended, 0, 10).map(|found| found.url);
        assert_eq!(found.as_deref(), Some("https://a.dev/x"));
    }

    /// Hidden letters, and those below the last row.
    #[test]
    fn what_can_not_be_read_opens_nothing_else() {
        let hidden = screen(40, "https://a.dev\x1b[8m.b.dev\x1b[0m");
        let found = Address::at(&hidden, 0, 9).map(|found| found.url);
        assert_eq!(found.as_deref(), Some("https://a.dev"));

        // Of the last, the wide letter is below.
        for last in [
            "https://a.dev/pull/1",
            "https://example.com.",
            "https://example.co.",
        ] {
            let cut = screen(20, &format!("\r\n\r\n\r\n{last}"));
            assert_eq!(Address::at(&cut, 3, 9), None, "{last}");
        }
    }

    /// Wrapped by the terminal, and as tmux gives the same rows back: each
    /// ended by itself.
    #[test]
    fn an_address_over_several_rows_opens_whole_from_each() {
        let expected = Address {
            url: "https://a.dev/pull/1089".into(),
            cells: vec![(0, 3..10), (1, 0..10), (2, 0..6)],
        };
        for text in [
            "at https://a.dev/pull/1089 now",
            "at https:/\r\n/a.dev/pul\r\nl/1089 now",
        ] {
            let screen = screen(10, text);
            for (row, col) in [(0, 3), (1, 5), (2, 5)] {
                let found = Address::at(&screen, row, col);
                assert_eq!(found.as_ref(), Some(&expected), "{text:?} at {row}, {col}");
            }
            assert_eq!(Address::at(&screen, 0, 0), None);
            assert_eq!(Address::at(&screen, 2, 7), None);
        }
    }
}
