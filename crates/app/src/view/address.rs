//! The web address on a terminal's screen under the pointer.
//!
//! It is found in what the screen shows, so that what opens is what a person
//! reads, never a target a program hid behind other words.

use super::{Grid, selection_point};
use crate::agent_browser::web_address;
use agent_interface_term::Screen;
use agent_interface_tmux::control::PaneId;
use gpui::{Pixels, Point, Window};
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
        let scheme = ["http://", "https://"]
            .iter()
            .filter_map(|scheme| word.find(scheme))
            .min()?;
        let url = without_punctuation(&line[start + scheme..end]);
        let taken = start + scheme..start + scheme + url.len();
        if !taken.contains(&at) {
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

/// The cell's text, if it can be part of an address. Brackets and quotes
/// stand around one far more often than in it.
fn letter(screen: &Screen, row: u16, col: u16) -> Option<char> {
    let (text, _) = screen.cell(row, col)?;
    match text.as_bytes() {
        [byte] if byte.is_ascii_alphanumeric() || b"-._~:/?#@!$&()*+,;=%".contains(byte) => {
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
fn without_punctuation(mut address: &str) -> &str {
    while let Some(last) = address.chars().last() {
        let count = |sought| address.matches(sought).count();
        let ends = match last {
            ')' => count(')') > count('('),
            '(' | '.' | ',' | ';' | ':' | '!' | '?' | '*' => true,
            _ => false,
        };
        if !ends {
            break;
        }
        address = &address[..address.len() - last.len_utf8()];
    }
    address
}

impl Grid {
    /// The address drawn at `position`.
    pub(super) fn address_at(&self, position: Point<Pixels>) -> Option<(PaneId, Address)> {
        let bounds = self.bounds?;
        let pane = super::hit_pane(&self.layout, &self.screens, self.cell, bounds, position)?;
        let (row, col) = selection_point(self, pane, position, false)?;
        Some((pane, Address::at(&self.screens[&pane], row, col)?))
    }

    /// The address a click would open now: the one under the pointer while the
    /// key is held.
    pub(super) fn address_pointed_at(&self, window: &Window) -> Option<(PaneId, Address)> {
        (window.modifiers().secondary() && window.is_window_active())
            .then(|| self.address_at(window.mouse_position()))?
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
