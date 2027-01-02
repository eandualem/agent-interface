//! The web address on a terminal's screen under the pointer.
//!
//! What opens is what a person reads: the address is found in the text in
//! sight, never in a target or letters a program hid, and a click opens only
//! one that is drawn underlined.

use super::{Grid, hit_pane, selection_point};
use crate::agent_browser::web_address;
use agent_interface_term::{Attributes, Screen, Width};
use agent_interface_tmux::control::PaneId;
use gpui::{Bounds, Pixels, Point, Window, point, px};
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
        // One in quotes or brackets stands for itself, also behind another.
        let opened = |scheme: usize| {
            let before = word[..scheme].chars().next_back();
            before.filter(|before| matches!(before, '\'' | '(' | '['))
        };
        let scheme = schemes
            .clone()
            .filter(|scheme| start + scheme <= at && opened(*scheme).is_some())
            .last()
            .or_else(|| schemes.next())?;
        let open_ended = &line[start + scheme..end];
        let closed = opened(scheme).and_then(|opened| up_to_close(open_ended, opened));
        // These are no letters of an address, so they stand beside the word.
        let before = match (start, first) {
            _ if scheme > 0 => None,
            (0, 0) => None,
            (0, _) => seen(screen, first - 1, cols - 1),
            _ => seen(screen, first, start - 1),
        };
        let closes = before.and_then(|(before, _)| match before {
            '"' | '`' => Some(before),
            '<' => Some('>'),
            _ => None,
        });
        let after = seen(screen, first, end).map(|(after, _)| after);
        let held = closes.is_some() && after == closes;
        // Quotes, or brackets that are marks, hold an address as it is. In round
        // ones may stand a sentence.
        let as_it_is = match closed {
            Some(_) => opened(scheme) != Some('(') || word[..scheme].ends_with("]("),
            None => held,
        };
        let mut url = closed.unwrap_or(open_ended);
        if !as_it_is {
            url = without_punctuation(url);
        }
        let taken = start + scheme..start + scheme + url.len();
        if !taken.contains(&at) {
            return None;
        }
        // The beginning of a longer one is another address. In the last row it
        // may go on below, with a wide letter also behind a blank.
        let to_the_edge = end == line.len() || end + 1 == line.len() && after == Some(' ');
        let below = to_the_edge && last + 1 == screen.rows();
        let quoted = closes.is_some() || opened(scheme) == Some('\'');
        let unread = quoted && after.is_some_and(|after| after != ' ');
        if closed.is_none() && !held && (below || unread || goes_on(screen, first, end)) {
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

/// What of `address` stands before the quote or bracket that closes `opened`.
fn up_to_close(address: &str, opened: char) -> Option<&str> {
    let closes = match opened {
        '(' => ')',
        '[' => ']',
        quote => quote,
    };
    let mut inner = 0;
    let close = address.find(|letter| {
        if letter == closes && inner == 0 {
            return true;
        }
        if letter == closes {
            inner -= 1;
        } else if letter == opened {
            inner += 1;
        }
        false
    })?;
    Some(&address[..close])
}

/// What a person sees in cell `at`, counted from the row `first`.
fn seen(screen: &Screen, first: u16, at: usize) -> Option<(char, Width)> {
    let cols = usize::from(screen.cols());
    let (text, cell) = screen.cell(first + (at / cols) as u16, (at % cols) as u16)?;
    let hidden = cell.style.attributes.contains(Attributes::INVISIBLE);
    let letter = text.chars().next().filter(|_| !hidden);
    Some((letter.unwrap_or(' '), cell.width))
}

/// Whether what ends an address at cell `end`, counted from the row `first`,
/// belongs to it all the same: a letter outside ASCII, the dots of a shortened
/// one, a place to fill in, an escaped sign, or a sign inside a word. Wide
/// signs are the punctuation of texts without blanks, and lines are drawn
/// around a table.
fn goes_on(screen: &Screen, first: u16, end: usize) -> bool {
    let word = |at: usize| seen(screen, first, at).filter(|(letter, _)| letter.is_alphanumeric());
    match seen(screen, first, end) {
        // A wide letter that did not fit the row leaves its last column blank.
        Some((' ', _)) => {
            (end + 1).is_multiple_of(usize::from(screen.cols()))
                && word(end + 1).is_some_and(|(_, width)| width == Width::Wide)
        }
        Some((letter, width)) => {
            letter.is_alphanumeric()
                || matches!(letter, '{' | '\u{2026}')
                || (letter == '\\'
                    && seen(screen, first, end + 1).is_some_and(|next| next.0 != ' '))
                || (!letter.is_ascii()
                    && !('\u{2500}'..='\u{257f}').contains(&letter)
                    && width == Width::Narrow
                    && word(end + 1).is_some())
        }
        None => false,
    }
}

/// The cell's text, if it can be part of an address.
fn letter(screen: &Screen, row: u16, col: u16) -> Option<char> {
    let (text, cell) = screen.cell(row, col)?;
    if cell.style.attributes.contains(Attributes::INVISIBLE) {
        return None;
    }
    match text.as_bytes() {
        [byte] if byte.is_ascii_alphanumeric() || b"-._~:/?#[]@!$&'()*+,;=%".contains(byte) => {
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
    let count = |sought| address.matches(sought).count() as isize;
    let (mut round, mut square) = (count(')') - count('('), count(']') - count('['));
    let only_quote = count('\'') == 1;
    while let Some(last) = address.chars().next_back() {
        let rest = &address[..address.len() - last.len_utf8()];
        match last {
            ')' if round > 0 => round -= 1,
            ']' if square > 0 => square -= 1,
            '(' => round += 1,
            '[' => square += 1,
            '\'' if only_quote => {}
            // Of `?q=*` it is the value, of `**address**` a mark.
            '*' if !rest.ends_with('=') => {}
            '.' | ',' | ';' | ':' | '!' | '?' => {}
            _ => break,
        }
        address = rest;
    }
    address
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
        let (_, address) = self.pointed.as_ref()?;
        let on_it = self.underlined.iter().any(|row| row.contains(&position));
        on_it.then(|| address.url.clone())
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
    /// cut at the right, one under a card at the top, a header, a notice or
    /// that card covers rows, and a tag a part of some. What a person opens over a pane is their own.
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
            let left = bounds.left() + self.cell.width * f32::from(pane.left + cols.start);
            let right = bounds.left() + self.cell.width * f32::from(pane.left + cols.end);
            let top = bounds.top() + self.cell.height * f32::from(pane.top + row);
            let part = Bounds::from_corners(point(left, top), point(right, top + self.cell.height));
            right <= bounds.right() + little
                && top + little >= head
                && top + self.cell.height <= foot + little
                && self.tag.is_none_or(|tag| !tag.intersects(&part))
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
            ("https://a.dev/O'B?q='abc'", "https://a.dev/O'B?q='abc'"),
            ("'see https://a.dev/x'", "https://a.dev/x"),
            ("'https://a.dev/?t[]=x&t[]=y'", "https://a.dev/?t[]=x&t[]=y"),
            ("[https://a.dev/x](https://b.dev/y)", "https://a.dev/x"),
            ("(at https://a.dev/x_(y))", "https://a.dev/x_(y)"),
            ("http://[::1]:8080/", "http://[::1]:8080/"),
            ("curl 'https://a.dev/?q=*'", "https://a.dev/?q=*"),
            ("curl \"https://a.dev/?q=*\"", "https://a.dev/?q=*"),
            ("[J!](https://a.dev/J!)", "https://a.dev/J!"),
            ("[x](https://a.dev/?q=* \"All\")", "https://a.dev/?q=*"),
            ("(https://a.dev/x!)", "https://a.dev/x"),
            (
                "\u{2502}https://a.dev/issues/1\u{2502}open",
                "https://a.dev/issues/1",
            ),
            ("\u{201c}https://a.dev/x\u{201d} and", "https://a.dev/x"),
            ("https://a.dev/x\u{2014} and", "https://a.dev/x"),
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

    /// A quote in the row above, and a quote or a table's line in the last cell
    /// of the last row.
    #[test]
    fn what_closes_an_address_counts_at_the_edges_too() {
        for text in [
            "              curl \"https://a.dev/?q=!\"",
            "\r\n\r\n\r\n\"https://a.dev/?q=!\"",
            "\r\n\r\n\r\n|https://a.dev/?q=1|",
        ] {
            let screen = screen(20, text);
            let row = if text.starts_with(' ') { 1 } else { 3 };
            let found = Address::at(&screen, row, 9).map(|found| found.url);
            let url = text
                .trim()
                .trim_start_matches("curl ")
                .trim_matches(['"', '|']);
            assert_eq!(found.as_deref(), Some(url), "{text:?}");
        }
    }

    #[test]
    fn each_of_two_enclosed_addresses_opens_by_itself() {
        for (text, second) in [
            (
                "['https://a.dev/x','https://b.dev/y']",
                Some("https://b.dev/y"),
            ),
            (
                "[https://a.dev/x](https://b.dev/y)",
                Some("https://b.dev/y"),
            ),
            ("['https://a.dev/x','https://b.dev/ö']", None),
        ] {
            let screen = screen(40, text);
            let found = [10, 30].map(|col| Address::at(&screen, 0, col).map(|found| found.url));
            let found = found.each_ref().map(Option::as_deref);
            assert_eq!(found, [Some("https://a.dev/x"), second], "{text}");
        }
    }

    /// Its beginning alone would be another site or page.
    #[test]
    fn an_address_that_goes_on_in_other_letters_does_not_open() {
        for (cols, text) in [
            (40, "https://example.com.例子.test/path"),
            (40, "https://a.dev/wiki/Köln"),
            (40, "https://a.dev/2024\u{2013}2025.pdf"),
            (40, "https://a.dev/O\u{2019}Brien"),
            (40, "https://a.dev/users/{id}"),
            (40, "https://a.dev/?q=rust\\&page=2"),
            (40, r#""https://a.dev/?q=a\u0026b=2""#),
            (40, "https://a.dev/in/\u{20ac}100.pdf"),
            (40, "\"https://a.dev/search?q=\u{20ac}\""),
            (40, "'https://a.dev/search?q=\u{20ac}'"),
            (40, "https://a.dev/pull/1\u{2026} and"),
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
