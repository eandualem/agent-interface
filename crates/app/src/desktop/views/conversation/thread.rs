//! The thread as a list of rows, of which only those in sight are drawn.
//!
//! Each redraw lists every row again, which is cheap, and tells GPUI's list
//! what changed since the last, so a reader's place and the heights already
//! measured stay. The list draws the rows in sight while it is laid out.

use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ListAlignment, ListOffset, ListState, Pixels,
    SharedString, Window, px, size,
};

use super::super::{clock::Local, selection::Words};

/// How far past the thread's edges rows are measured ahead of the wheel.
const AHEAD: Pixels = px(480.0);

/// The height a row counts as having until it is measured. With none, the
/// thumb would show a thread only as long as what was measured, and a long
/// step of the wheel would stop there.
const GUESS: Pixels = px(120.0);

/// Which row one is, to find it again after the thread changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Key {
    Earlier,
    Day(chrono::NaiveDate),
    New,
    /// An entry's ID, and how many before it have the same one.
    Stored(u64, usize),
    AfterNote,
    /// A message sent from here, by its index.
    Local(usize),
    Live,
}

impl Key {
    /// Whether it is something said, not a mark between what is said, which
    /// can move or go as the thread grows.
    fn said(&self) -> bool {
        matches!(self, Self::Stored(..) | Self::Local(_))
    }
}

pub(super) struct Row {
    pub key: Key,
    /// Its entry's index among Core's.
    pub at: usize,
    pub time: Option<Local>,
    /// A day's name.
    pub label: SharedString,
    /// Its time and actions stay in view.
    pub latest: bool,
    /// The entry of the revision a reply made, whose places it names.
    pub revision: Option<usize>,
    /// The reply that made this revision names its places.
    pub told: bool,
    /// Its selectable text, and the place of its first part.
    pub words: Rc<[Rc<Words>]>,
    pub part: usize,
    /// Whatever else sets its height: a new value has it measured again.
    pub look: u64,
}

impl Row {
    pub fn new(key: Key) -> Self {
        Self {
            key,
            at: 0,
            time: None,
            label: SharedString::default(),
            latest: false,
            revision: None,
            told: false,
            words: Rc::new([]),
            part: 0,
            look: 0,
        }
    }

    fn as_tall_as(&self, other: &Self) -> bool {
        self.look == other.look && Rc::ptr_eq(&self.words, &other.words)
    }
}

/// How far down the thread to put a row's top.
#[derive(Clone, Copy)]
pub(super) enum Down {
    By(Pixels),
    Share(f32),
}

pub(super) struct Thread {
    pub list: ListState,
    pub rows: Vec<Row>,
    /// A row to put in its place before the rows are next laid out.
    place: Option<(Key, Down)>,
    /// The width the list's guessed heights are for: a new one drops them.
    width: Pixels,
}

impl Thread {
    /// One that opens at its foot.
    pub fn new() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Bottom, AHEAD),
            rows: Vec::new(),
            place: None,
            width: px(0.0),
        }
    }

    /// How much of the thread is below what is in sight, as last laid out.
    pub fn below(&self) -> Pixels {
        self.list.scroll_px_offset_for_scrollbar().y + self.list.max_offset_for_scrollbar().y
    }

    /// Whether its foot is in sight, as last laid out.
    pub fn at_foot(&self) -> bool {
        self.list.viewport_bounds().size.height > px(0.0) && self.below() <= px(1.0)
    }

    /// Put the row `key` `down` from the thread's top when it is next drawn,
    /// or leave the thread at its foot when what follows would not fill it.
    pub fn put(&mut self, key: Key, down: Down) {
        self.place = Some((key, down));
    }

    /// How far down from the thread's top the row `key` was last laid out, or
    /// `None` when it is not laid out.
    pub fn top_of(&self, key: &Key) -> Option<Pixels> {
        let index = self.rows.iter().position(|row| row.key == *key)?;
        let bounds = self.list.bounds_for_item(index)?;
        Some(bounds.top() - self.list.viewport_bounds().top())
    }

    /// Take the rows to draw. The thread stays at its foot, or keeps in place
    /// the first message in sight.
    pub fn set(&mut self, rows: Vec<Row>) {
        let at_foot = self.below() <= px(1.0);
        let old = std::mem::replace(&mut self.rows, rows);
        let new = &self.rows;
        let head = old
            .iter()
            .zip(new)
            .take_while(|(old, new)| old.key == new.key)
            .count();
        let tail = old[head..]
            .iter()
            .rev()
            .zip(new[head..].iter().rev())
            .take_while(|(old, new)| old.key == new.key)
            .count();
        let (old_tail, new_tail) = (old.len() - tail, new.len() - tail);
        if head < old_tail || head < new_tail {
            // The list keeps its place by the row at its top. When that row
            // is among those replaced, or a mark that stays above rows put
            // under it, as when earlier messages arrive, hold the first
            // message in sight that is still there.
            let top = self.list.logical_scroll_top().item_ix;
            if !at_foot && self.place.is_none() && top < old_tail {
                let first =
                    old.iter().enumerate().skip(top).find(|(_, row)| {
                        row.key.said() && new.iter().any(|new| new.key == row.key)
                    });
                if let Some((first, row)) = first
                    && first >= head
                    && let Some(bounds) = self.list.bounds_for_item(first)
                {
                    let down = bounds.top() - self.list.viewport_bounds().top();
                    self.place = Some((row.key.clone(), Down::By(down)));
                }
            }
            self.list.splice(head..old_tail, new_tail - head);
            self.guess();
        }
        let same = (0..head).chain(new_tail..new.len());
        for row in same {
            let before = if row < head {
                row
            } else {
                row - new_tail + old_tail
            };
            // The thread's own margins are its first and last rows'.
            let edges = (row == 0, row + 1 == new.len());
            let edges_before = (before == 0, before + 1 == old.len());
            if edges != edges_before || !new[row].as_tall_as(&old[before]) {
                self.list.remeasure_items(row..row + 1);
            }
        }
        if at_foot {
            self.list.scroll_to_end();
        }
    }

    /// Count each row not measured yet as [`GUESS`] tall.
    fn guess(&self) {
        // It changes the list it is called on, which its clones share.
        let _ = self.list.clone().with_uniform_item_height(GUESS);
    }

    /// Guess again after the list dropped every height for a new width.
    /// Returns whether it did, and the rows in sight need to be measured.
    pub fn guess_anew(&mut self) -> bool {
        let width = self.list.viewport_bounds().size.width;
        if width == self.width {
            return false;
        }
        self.width = width;
        self.guess();
        true
    }

    /// The row waiting to be put in its place, and how far down that is in a
    /// thread `height` tall.
    pub fn take_place(&mut self, height: Pixels) -> Option<(usize, Pixels)> {
        if height <= px(0.0) {
            return None;
        }
        let (key, down) = self.place.take()?;
        let row = self.rows.iter().position(|row| row.key == key)?;
        Some((
            row,
            match down {
                Down::By(down) => down,
                Down::Share(share) => height * share,
            },
        ))
    }
}

/// Scroll `list`, about to be laid out in `bounds`, until the top of `row` is
/// `down` from its own: as far as there is something to show above it, and
/// no further than its foot. `draw` draws a row, to measure it.
pub(super) fn scroll_row_to(
    list: &ListState,
    (row, down): (usize, Pixels),
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
    draw: impl Fn(usize, &mut App) -> AnyElement,
) {
    let room = size(
        AvailableSpace::Definite(bounds.size.width),
        AvailableSpace::MinContent,
    );
    let mut height = |row| draw(row, cx).layout_as_root(room, window, cx).height;
    let mut after = down;
    for next in row..list.item_count() {
        if after >= bounds.size.height {
            break;
        }
        after += height(next);
    }
    if after < bounds.size.height {
        list.scroll_to_end();
        return;
    }
    let (mut top, mut above) = (row, px(0.0));
    while above < down && top > 0 {
        top -= 1;
        above += height(top);
    }
    list.scroll_to(ListOffset {
        item_ix: top,
        offset_in_item: (above - down).max(px(0.0)),
    });
}
