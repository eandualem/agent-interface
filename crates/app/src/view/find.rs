//! Finding text in a pane's output, from the oldest row its history holds.
//!
//! Every search reads the rows again, some at a time, so it finds what came
//! since the last one, and neither the window nor the session waits for it.
//! The place found is selected: that keeps it on its rows, shows it and lets
//! it be copied.

use super::{Selection, TerminalView};
use agent_interface_term::{
    Attributes, Screen, Width,
    input::{Input, Scroll},
};
use agent_interface_tmux::control::PaneId;
use gpui::{Context, Task};
use std::{ops::Range, sync::Arc};

/// Which of the places found to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The one shown, if the text still stands there, else the next above.
    Here,
    /// The next above, and from the oldest the newest.
    Above,
    /// The next below, and from the newest the oldest.
    Below,
}

/// How many places a search found, and which of them is shown, counted from
/// the oldest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Found {
    pub shown: usize,
    pub places: usize,
}

/// The rows read at a time: the session's output waits for no more.
const ROWS: usize = 1_000;

/// The rows at the top of a pane that what asks may cover.
const COVERED: usize = 4;

/// One search, row by row from the oldest.
struct Search {
    sought: String,
    /// The line read last, with the cell of each of its bytes. Cells count from
    /// the oldest history row, as in a [`Selection`].
    line: String,
    cells: Vec<usize>,
    places: Vec<Range<usize>>,
}

impl Search {
    fn new(text: &str) -> Self {
        Self {
            sought: text.chars().flat_map(folded).collect(),
            line: String::new(),
            cells: Vec::new(),
            places: Vec::new(),
        }
    }

    /// Searches the rows of `screen`, which follow those read before.
    fn read(&mut self, screen: &Screen) {
        let cols = usize::from(screen.cols());
        for row in 0..screen.rows() {
            let first = (screen.top() + usize::from(row)) * cols;
            // A screen read back from tmux no longer knows which of its rows were
            // wrapped, so a full row goes on in the next one.
            let mut goes_on = screen.row_wrapped(row);
            for col in 0..screen.cols() {
                let Some((text, cell)) = screen.cell(row, col) else {
                    break;
                };
                if matches!(cell.width, Width::Spacer | Width::WrapSpacer) {
                    continue;
                }
                let hidden = cell.style.attributes.contains(Attributes::INVISIBLE);
                let text = if hidden || text.is_empty() { " " } else { text };
                for letter in text.chars().flat_map(folded) {
                    self.line.push(letter);
                    let cell = first + usize::from(col);
                    self.cells
                        .extend(std::iter::repeat_n(cell, letter.len_utf8()));
                }
                goes_on |= col + 1 == screen.cols() && !text.trim().is_empty();
            }
            if !goes_on {
                self.end_line();
            }
        }
    }

    fn end_line(&mut self) {
        for (at, found) in self.line.match_indices(self.sought.as_str()) {
            let last = self.cells[at + found.len() - 1];
            self.places.push(self.cells[at]..last + 1);
        }
        self.line.clear();
        self.cells.clear();
    }

    fn places(mut self) -> Vec<Range<usize>> {
        self.end_line();
        self.places
    }
}

/// A letter as it is compared: small, and every blank a space.
fn folded(letter: char) -> impl Iterator<Item = char> {
    let letter = if letter.is_whitespace() { ' ' } else { letter };
    letter.to_lowercase()
}

/// Which of `places` a `step` leads to from the cell `from`.
fn chosen(places: &[Range<usize>], from: usize, step: Step) -> Option<usize> {
    let newest = places.len().checked_sub(1)?;
    let before = places.partition_point(|place| place.start < from);
    let up_to = places.partition_point(|place| place.start <= from);
    Some(match step {
        Step::Here => up_to.checked_sub(1).unwrap_or(newest),
        Step::Above => before.checked_sub(1).unwrap_or(newest),
        Step::Below if up_to > newest => 0,
        Step::Below => up_to,
    })
}

impl TerminalView {
    /// Selects and shows the place that `step` leads to among those where `text`
    /// stands in the pane that is typed into. Without a selection it steps from
    /// the last row in sight. None without a text, or where the rows changed
    /// their numbers meanwhile. Once dropped it reads no further.
    pub(crate) fn find(
        &mut self,
        text: &str,
        step: Step,
        cx: &mut Context<Self>,
    ) -> Task<Option<Found>> {
        let pane = self.input.unwrap_or(self.initial_input);
        let screen = self.grid.borrow().screens.get(&pane).cloned();
        let (Some(panes), Some(screen)) = (self.panes.clone(), screen) else {
            return Task::ready(None);
        };
        if text.trim().is_empty() {
            self.clear_selection(cx);
            return Task::ready(None);
        }
        let text = text.to_owned();
        cx.spawn(async move |view, cx| {
            let (cols, epoch) = (screen.cols(), screen.history_epoch());
            let whole = async {
                let mut search = Search::new(&text);
                let mut next = screen.first();
                while next < screen.end() {
                    let rows = next..(next + ROWS).min(screen.end());
                    next = rows.end;
                    let panes = Arc::clone(&panes);
                    let read = cx.background_executor().spawn(async move {
                        let part = panes.read_rows(pane, rows).ok()?;
                        // None of them may be held any more.
                        let same = part.cols() == cols && part.history_epoch() == epoch;
                        (same || part.rows() == 0).then(|| {
                            search.read(&part);
                            search
                        })
                    });
                    search = read.await?;
                }
                Some(search)
            }
            .await;
            // The history of a session that has ended can't be read: what it
            // left in sight can.
            let search = whole.unwrap_or_else(|| {
                let mut search = Search::new(&text);
                search.read(&screen);
                search
            });
            let places = search.places();
            view.update(cx, |view, cx| {
                view.show_place(pane, (cols, epoch), &places, step, cx)
            })
            .ok()?
        })
    }

    /// `numbered` are the columns and the history epoch that `places` count by.
    fn show_place(
        &mut self,
        pane: PaneId,
        numbered: (u16, u64),
        places: &[Range<usize>],
        step: Step,
        cx: &mut Context<Self>,
    ) -> Option<Found> {
        let mut grid = self.grid.borrow_mut();
        let grid = &mut *grid;
        cx.notify();
        let screen = grid.screens.get(&pane)?;
        if (screen.cols(), screen.history_epoch()) != numbered {
            return None;
        }
        let rows = usize::from(screen.rows());
        let foot = (screen.top() + rows) * usize::from(screen.cols());
        let from = grid
            .selection
            .as_ref()
            .filter(|selection| selection.pane == pane && !selection.is_empty())
            .map_or(foot, Selection::start);
        let Some(at) = chosen(places, from, step) else {
            grid.selection = None;
            return Some(Found::default());
        };
        let place = Selection::of(pane, screen, places[at].clone());
        let row = place.rows().start;
        if !place.shown_by(screen) || row < screen.top() + COVERED {
            let first = row.saturating_sub(rows / 2);
            let _ = self
                .input_queue
                .try_send((pane, Input::Scroll(Scroll::Row(first))));
        }
        grid.selection = Some(place);
        Some(Found {
            shown: at + 1,
            places: places.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_term::Terminal;

    /// Where `text` stands on a screen ten columns wide: the row, and the
    /// columns from its first to after its last.
    fn places(output: &str, text: &str) -> Vec<(usize, usize, usize)> {
        let mut terminal = Terminal::new(10, 6, 0).unwrap();
        terminal.write(output.as_bytes());
        let mut screen = Screen::default();
        terminal.read_screen(&mut screen).unwrap();
        let mut search = Search::new(text);
        search.read(&screen);
        let places = search.places();
        let place = |place: &Range<usize>| (place.start / 10, place.start % 10, place.len());
        places.iter().map(place).collect()
    }

    #[test]
    fn text_is_found_as_a_person_reads_it() {
        assert_eq!(places("an Error\r\nERROR", "error"), [(0, 3, 5), (1, 0, 5)]);
        assert_eq!(places("say one\u{a0}two", "ONE two"), [(0, 4, 7)]);
        assert_eq!(places("the long word", "long word"), [(0, 4, 9)], "wrapped");
        assert!(places("one\r\ntwo", "onetwo").is_empty());
        assert_eq!(places("ab \u{6587}\u{5b57} c", "\u{5b57} c"), [(0, 5, 4)]);
        assert!(places("\x1b[8msecret\x1b[0m", "secret").is_empty());
        assert_eq!(places("aaaa", "aa").len(), 2);
    }

    #[test]
    fn a_step_goes_round_the_places() {
        let places = [5..8, 20..23, 40..43];
        let to = |from, step| chosen(&places, from, step).unwrap();
        for (from, here, above, below) in [
            (20, 1, 0, 2),
            (5, 0, 2, 1),
            (40, 2, 1, 0),
            (30, 1, 1, 2),
            (2, 2, 2, 0),
            (99, 2, 2, 0),
        ] {
            let steps = [Step::Here, Step::Above, Step::Below].map(|step| to(from, step));
            assert_eq!(steps, [here, above, below], "from {from}");
        }
        assert_eq!(chosen(&[], 7, Step::Above), None);
    }
}
