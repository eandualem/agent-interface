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
use gpui::{Context, Pixels, Task};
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

/// What a search came to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Found {
    /// How many places there are, and which of them is shown, counted from the
    /// oldest.
    pub places: usize,
    pub shown: usize,
    /// Whether the one shown stays under what covers the top of the pane,
    /// however it is scrolled.
    pub covered: bool,
}

/// The rows read at a time. The session's output waits for them: 5 ms at 200
/// columns, less than a frame.
const ROWS: usize = 500;

/// What a search was asked from. Its answer counts only while that stands.
struct Asked {
    pane: PaneId,
    screen: Screen,
    /// Whether the screen is that of a session which can be read and scrolled:
    /// not one that has ended, nor the last one's while the next has sent none.
    live: bool,
    selected: Option<Selection>,
    step: Step,
    /// How much of the top is covered.
    covered: Pixels,
}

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
                goes_on |= col + 1 == screen.cols()
                    && (cell.width == Width::Spacer || !text.trim().is_empty());
                if matches!(cell.width, Width::Spacer | Width::WrapSpacer) {
                    continue;
                }
                let hidden = cell.style.attributes.contains(Attributes::INVISIBLE);
                // Copy would give the hidden letters too, so no place goes over them.
                let text = match text {
                    _ if hidden => "\0",
                    "" => " ",
                    text => text,
                };
                for letter in text.chars().flat_map(folded) {
                    self.line.push(letter);
                    let cell = first + usize::from(col);
                    self.cells
                        .extend(std::iter::repeat_n(cell, letter.len_utf8()));
                }
            }
            if !goes_on {
                self.end_line();
            }
        }
    }

    fn end_line(&mut self) {
        for (at, found) in self.line.match_indices(self.sought.as_str()) {
            let place = self.cells[at]..self.cells[at + found.len() - 1] + 1;
            // One cell can hold the same sign twice.
            if self
                .places
                .last()
                .is_none_or(|last| last.start < place.start)
            {
                self.places.push(place);
            }
        }
        self.line.clear();
        self.cells.clear();
    }
}

/// A letter as it is compared: every blank a space, and small by way of its
/// capital, as two small letters can share one. A letter whose capital is two stays.
fn folded(letter: char) -> impl Iterator<Item = char> {
    let letter = if letter.is_whitespace() { ' ' } else { letter };
    let mut capital = letter.to_uppercase();
    let single = capital.next().filter(|_| capital.next().is_none());
    single.unwrap_or(letter).to_lowercase()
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
    /// stands in the pane that is typed into, out from under what is `covered` at
    /// its top. Without a selection it steps from the last row in sight. None
    /// without a text, or if the session, the numbers of its rows, the pane or the
    /// selection changed meanwhile: then nothing is shown. Once dropped it reads
    /// no further.
    pub(crate) fn find(
        &mut self,
        text: &str,
        step: Step,
        covered: Pixels,
        cx: &mut Context<Self>,
    ) -> Task<Option<Found>> {
        if text.trim().is_empty() {
            if step == Step::Here {
                self.clear_selection(cx);
            }
            return Task::ready(None);
        }
        let (Some(panes), Some(pane)) = (self.panes.clone(), self.ready_pane()) else {
            return Task::ready(None);
        };
        let live = self.live();
        let grid = self.grid.borrow();
        let screen = grid.screens[&pane].clone();
        let asked = Asked {
            pane,
            screen,
            live,
            selected: grid.selection.clone(),
            step,
            covered,
        };
        let text = text.to_owned();
        cx.spawn(async move |view, cx| {
            let screen = asked.screen.clone();
            let (cols, epoch) = (screen.cols(), screen.history_epoch());
            let mut search = Search::new(&text);
            if asked.live {
                let mut next = screen.first();
                while next < screen.end() {
                    let rows = next..(next + ROWS).min(screen.end());
                    next = rows.end;
                    let last = next == screen.end();
                    let panes = Arc::clone(&panes);
                    let read = cx.background_executor().spawn(async move {
                        let part = panes.read_rows(pane, rows).ok()?;
                        // None of them may be held any more.
                        let same = part.cols() == cols || part.rows() == 0;
                        (same && part.history_epoch() == epoch).then(|| {
                            search.read(&part);
                            if last {
                                search.end_line();
                            }
                            search
                        })
                    });
                    search = read.await?;
                }
            } else {
                let read = cx.background_executor().spawn(async move {
                    search.read(&screen);
                    search.end_line();
                    search
                });
                search = read.await;
            }
            view.update(cx, |view, cx| view.show_place(&asked, search.places, cx))
                .ok()?
        })
    }

    /// See [`Asked::live`].
    fn live(&self) -> bool {
        let over = self.panes.as_ref().is_none_or(|panes| panes.is_finished());
        !over && !self.grid.borrow().last_screen
    }

    fn show_place(
        &mut self,
        asked: &Asked,
        mut places: Vec<Range<usize>>,
        cx: &mut Context<Self>,
    ) -> Option<Found> {
        if self.live() != asked.live || self.ready_pane() != Some(asked.pane) {
            return None;
        }
        let mut grid = self.grid.borrow_mut();
        let grid = &mut *grid;
        let screen = grid.screens.get(&asked.pane)?;
        if screen.cols() != asked.screen.cols()
            || screen.history_epoch() != asked.screen.history_epoch()
            || grid.selection != asked.selected
        {
            return None;
        }
        cx.notify();
        let cols = usize::from(screen.cols());
        let height = f32::from(grid.cell.height).max(1.0);
        let pane = grid.layout.iter().find(|pane| pane.id == asked.pane);
        let above = pane.map_or(0, |pane| usize::from(pane.top));
        // The oldest rows may have made room for new ones. Nothing scrolls a last
        // screen, which may be drawn up past its first rows and cut at the right.
        let oldest = if asked.live {
            screen.first()
        } else {
            let lifted = (f32::from(grid.lifted) / height).round() as usize;
            let width = f32::from(grid.cell.width).max(1.0);
            let wide = grid
                .bounds
                .map_or(f32::MAX, |bounds| f32::from(bounds.size.width) / width);
            let left = pane.map_or(0, |pane| usize::from(pane.left));
            places.retain(|place| {
                let last = place.end - 1;
                // One that goes on in the next row reaches the last column.
                let wraps = place.start / cols != last / cols;
                let column = if wraps { cols - 1 } else { last % cols };
                ((left + column + 1) as f32) < wide + 0.01
            });
            screen.top() + lifted.saturating_sub(above)
        };
        let gone = places.partition_point(|place| place.start < oldest * cols);
        let places = &places[gone..];
        let foot = ((screen.top() + usize::from(screen.rows())) * cols).saturating_sub(1);
        let from = grid
            .selection
            .as_ref()
            .filter(|selection| selection.pane == asked.pane && !selection.is_empty())
            .map_or(foot, Selection::start);
        let Some(at) = chosen(places, from, asked.step) else {
            grid.selection = None;
            return Some(Found::default());
        };
        let place = Selection::of(asked.pane, screen, places[at].clone());
        let shown = place.rows();
        let covered = (f32::from(asked.covered) / height).ceil() as usize;
        let covered = covered.saturating_sub(above);
        // Whether it is in sight shows where the session's output is kept: an
        // earlier step may still be scrolling.
        if asked.live {
            let scroll = Scroll::Show {
                row: shown.start,
                end: shown.end,
                covered,
                epoch: screen.history_epoch(),
            };
            let scroll = (asked.pane, Input::Scroll(scroll));
            if self.input_queue.try_send(scroll).is_err() {
                return None;
            }
        }
        let covered = shown.start < oldest + covered || usize::from(screen.rows()) <= covered;
        grid.selection = Some(place);
        Some(Found {
            places: places.len(),
            shown: at + 1,
            covered,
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
        search.end_line();
        let places = search.places;
        let place = |place: &Range<usize>| (place.start / 10, place.start % 10, place.len());
        places.iter().map(place).collect()
    }

    #[test]
    fn text_is_found_as_a_person_reads_it() {
        assert_eq!(places("an Error\r\nERROR", "error"), [(0, 3, 5), (1, 0, 5)]);
        assert_eq!(
            places("\u{39f}\u{3a3}", "\u{3bf}\u{3c2}"),
            [(0, 0, 2)],
            "sigma"
        );
        assert_eq!(places("say one\u{a0}two", "ONE two"), [(0, 4, 7)]);
        assert_eq!(places("the long word", "long word"), [(0, 4, 9)], "wrapped");
        assert!(places("one\r\ntwo", "onetwo").is_empty());
        // As tmux gives a wrapped row back.
        assert_eq!(places("abcdefgh\u{6587}\r\nx", "\u{6587}x"), [(0, 8, 3)]);
        assert_eq!(places("ab \u{6587}\u{5b57} c", "\u{5b57} c"), [(0, 5, 4)]);
        assert!(places("\x1b[8msecret\x1b[0m", "secret").is_empty());
        assert!(places("A\x1b[8mX\x1b[0mB", "a b").is_empty());
        assert_eq!(places("aaaa", "aa").len(), 2);
        assert_eq!(places("e\u{301}\u{301}", "\u{301}"), [(0, 0, 1)]);
        assert!(places("\u{df}", "s").is_empty());
        assert_eq!(places("\u{df}", "\u{1e9e}"), [(0, 0, 1)]);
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
