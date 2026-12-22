//! What changed in a tab since the newest earlier revision this person
//! opened, by the rows' and columns' stable identities.
//!
//! Only the newest revision is compared, only a tab read whole on one page,
//! and only once per visit to a revision and tab: the earlier revision is
//! read on a worker after the grid is drawn, and a failed or too large read
//! shows no marks and says nothing. Every tab of a visit is compared with
//! the same earlier revision. Marks show only while the revision read is
//! the newest known, and none once the history read says a newer one is.

use super::*;
use std::collections::{HashMap, HashSet};

/// What changed in a tab between two whole reads of it.
#[derive(Debug, Default)]
pub(super) struct Changes {
    /// Cells whose value differs, by row and column, with what each said
    /// before (empty when it was blank or its row is new).
    cells: HashMap<Id, HashMap<Id, String>>,
    /// Rows that were not there before.
    added: HashSet<Id>,
    /// How many rows were there before and are gone.
    removed: usize,
    /// Rows in both that changed place among the rows in both.
    moved: HashSet<Id>,
}

impl Changes {
    /// What a changed cell said before.
    pub(super) fn was(&self, row: &Id, column: &Id) -> Option<&str> {
        self.cells.get(row)?.get(column).map(String::as_str)
    }

    pub(super) fn moved(&self, row: &Id) -> bool {
        self.moved.contains(row)
    }

    /// Whether anything is shown changed: a removed row, or a new one with
    /// nothing in it, shows nowhere.
    fn any(&self) -> bool {
        !self.cells.is_empty() || !self.moved.is_empty()
    }

    /// Whether a row has a change to show.
    fn shows(&self, row: &Id) -> bool {
        self.cells.contains_key(row) || self.moved.contains(row)
    }

    /// The rows of `grid` with a change to show, in its order.
    pub(super) fn rows(&self, grid: &Grid) -> Vec<usize> {
        (0..grid.rows.len())
            .filter(|at| self.shows(&grid.rows[*at].row_id))
            .collect()
    }
}

/// Compare two whole reads of a tab, `before` an earlier revision of `now`,
/// leaving out the `heading` row, which names the columns rather than
/// being drawn.
pub(super) fn compare(before: &Grid, now: &Grid, heading: Option<&Id>) -> Changes {
    let earlier: HashMap<&Id, usize> = before
        .rows
        .iter()
        .enumerate()
        .map(|(at, row)| (&row.row_id, at))
        .collect();
    let present: HashSet<&Id> = now.rows.iter().map(|row| &row.row_id).collect();
    let mut changes = Changes {
        removed: before
            .rows
            .iter()
            .filter(|row| !present.contains(&row.row_id))
            .count(),
        ..Changes::default()
    };
    // The rows in both, in their order now, with their place before.
    let mut kept = Vec::new();
    for row in now.rows.iter().filter(|row| Some(&row.row_id) != heading) {
        match earlier.get(&row.row_id) {
            Some(at) => kept.push((&row.row_id, *at)),
            None => {
                changes.added.insert(row.row_id.clone());
            }
        }
        for column in &now.columns {
            let said = |grid: &Grid| {
                grid.cell(&row.row_id, &column.column_id)
                    .map_or(String::new(), |cell| cell.display.clone())
            };
            let (was, is) = (said(before), said(now));
            if was != is {
                changes
                    .cells
                    .entry(row.row_id.clone())
                    .or_default()
                    .insert(column.column_id.clone(), was);
            }
        }
    }
    // The rows that kept their order are the most of them still in the
    // order they had; the others moved.
    let places: Vec<usize> = kept.iter().map(|(_, at)| *at).collect();
    let stayed = in_order(&places);
    changes.moved = kept
        .iter()
        .enumerate()
        .filter(|(index, _)| !stayed.contains(index))
        .map(|(_, (id, _))| (*id).clone())
        .collect();
    changes
}

/// The indices of a longest increasing run, not necessarily adjacent, of
/// `places`.
fn in_order(places: &[usize]) -> HashSet<usize> {
    let mut length = vec![1; places.len()];
    let mut previous = vec![None; places.len()];
    for i in 0..places.len() {
        for j in 0..i {
            if places[j] < places[i] && length[j] + 1 > length[i] {
                length[i] = length[j] + 1;
                previous[i] = Some(j);
            }
        }
    }
    let mut at = (0..places.len()).max_by_key(|i| length[*i]);
    let mut run = HashSet::new();
    while let Some(i) = at {
        run.insert(i);
        at = previous[i];
    }
    run
}

/// The newest revision before `current` in `revisions` (newest first) that
/// `seen` says this person opened.
pub(super) fn earlier<'a>(
    revisions: impl IntoIterator<Item = &'a Id>,
    current: &Id,
    mut seen: impl FnMut(&Id) -> bool,
) -> Option<&'a Id> {
    revisions
        .into_iter()
        .skip_while(|revision| *revision != current)
        .skip(1)
        .find(|revision| seen(revision))
}

/// What changed in each tab of the revision being read on this visit to
/// it: `None` while the earlier revision is read, or when there is nothing
/// to compare with.
#[derive(Default)]
pub(super) struct Compared {
    revision: Option<Id>,
    /// Counts visits to a revision, so a compare started on an earlier
    /// visit, perhaps with another earlier revision, is dropped.
    visit: u64,
    tabs: HashMap<Id, Option<Changes>>,
    /// The earlier revision every tab of this visit is compared with.
    baseline: Baseline,
    /// The tab shown on this visit, to compare once its grid is drawn.
    wanted: Option<Id>,
    /// The tab the changed pill opened, to select its first change once read.
    jump: Option<Id>,
    /// The row the pill selected in a tab it opened, to scroll to once the
    /// rows are laid out, and the frames waited for that.
    scroll: Option<Scroll>,
}

/// The earlier revision a visit compares with, chosen by its first compare
/// so that every tab of the visit is compared with the same one, even if
/// another revision is opened meanwhile.
#[derive(Default)]
enum Baseline {
    #[default]
    Unknown,
    /// The first compare is choosing it; others wait for its choice.
    Choosing,
    /// Chosen: `None` when no earlier revision was opened.
    Chosen(Option<Id>),
}

struct Scroll {
    visit: u64,
    tab: Id,
    row: usize,
    waited: u8,
}

/// What a compare learnt.
#[derive(Default)]
struct Outcome {
    /// The newest revision, when the history read says it is not the one
    /// compared.
    newer: Option<Record>,
    /// The earlier revision it chose, when it was the one to choose.
    chose: Option<Option<Id>>,
    changes: Option<Changes>,
}

impl Compared {
    /// A grid of `revision` is shown: another revision than the last starts
    /// a new visit, which compares again. Either way the tab shown is
    /// compared once drawn, unless it already was on this visit.
    pub(super) fn visit(&mut self, revision: &Id, tab: &Id) {
        if self.revision.as_ref() != Some(revision) {
            self.leave();
            self.revision = Some(revision.clone());
        }
        self.wanted = Some(tab.clone());
    }

    /// End the visit: back to the shelf, or on to another revision.
    pub(super) fn leave(&mut self) {
        let visit = self.visit + 1;
        *self = Self {
            visit,
            ..Self::default()
        };
    }

    /// The tab the changed pill opened, once: any read clears it.
    pub(super) fn take_jump(&mut self) -> Option<Id> {
        self.jump.take()
    }

    /// Whether marks show for `open`: its revision is the one compared and
    /// the newest known, as older versions show none.
    fn shows(&self, open: &Open) -> bool {
        self.revision.as_ref() == Some(&open.record.revision_id)
            && open.record.revision_id == open.record.current_revision_id
    }

    /// The changes of the tab shown.
    pub(super) fn of(&self, open: &Open) -> Option<&Changes> {
        if !self.shows(open) {
            return None;
        }
        self.tabs.get(&open.grid.tab_id)?.as_ref()
    }

    /// Whether `tab` of `open`'s revision is compared and changed.
    pub(super) fn changed(&self, open: &Open, tab: &Id) -> bool {
        self.shows(open)
            && self
                .tabs
                .get(tab)
                .is_some_and(|changes| changes.as_ref().is_some_and(Changes::any))
    }

    /// How many rows changed in the tabs of `open`'s revision compared so far.
    pub(super) fn count(&self, open: &Open) -> usize {
        if !self.shows(open) {
            return 0;
        }
        self.tabs
            .values()
            .flatten()
            .map(|changes| {
                let mut rows: HashSet<&Id> = changes.cells.keys().collect();
                rows.extend(&changes.moved);
                rows.len()
            })
            .sum()
    }

    /// Start comparing `tab` on this visit, unless it already was.
    fn begin(&mut self, tab: &Id) -> bool {
        if self.tabs.contains_key(tab) {
            return false;
        }
        self.tabs.insert(tab.clone(), None);
        true
    }
}

impl Sheets {
    /// As the sheet is drawn: compare the tab shown once it is on screen,
    /// and scroll to the row the pill selected once its rows are laid out.
    /// A pane not drawn starts neither until it is.
    pub(super) fn after_draw(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let tab = open.grid.tab_id.clone();
        let visit = self.compared.visit;
        let this = cx.entity().downgrade();
        // A second tab waits for the first compare's choice, which redraws.
        if self.compared.wanted.as_ref() == Some(&tab)
            && !matches!(self.compared.baseline, Baseline::Choosing)
        {
            self.compared.wanted = None;
            let this = this.clone();
            let tab = tab.clone();
            window.on_next_frame(move |_, cx| {
                let _ = this.update(cx, |s, cx| {
                    let same = s.open.as_ref().is_some_and(|open| open.grid.tab_id == tab);
                    if same && s.compared.visit == visit {
                        s.compare_tab(cx);
                    }
                });
            });
        }
        // The scroll measures the rows as last drawn, which may be another
        // tab's, so it waits for a frame of these first; three at most.
        let Some(scroll) = self.compared.scroll.as_mut() else {
            return;
        };
        let selected = self
            .selection
            .is_some_and(|selection| selection.end.0 == scroll.row);
        if scroll.visit != visit || scroll.tab != tab || !selected || scroll.waited >= 3 {
            self.compared.scroll = None;
        } else if scroll.waited > 0 && self.rows_scroll.bounds().size.height > px(0.0) {
            self.rows_scroll.scroll_to_item(scroll.row);
            self.compared.scroll = None;
        } else {
            scroll.waited += 1;
            window.on_next_frame(move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.notify());
            });
        }
    }

    /// Compare the tab shown with the earlier revision of this visit, on a
    /// worker; the first compare of a visit chooses it, the newest earlier
    /// revision this person opened.
    fn compare_tab(&mut self, cx: &mut Context<Self>) {
        let (Some(open), Some(client)) = (&self.open, self.client.clone()) else {
            return;
        };
        // A page of a larger tab cannot say what was removed or moved.
        if open.record.revision_id != open.record.current_revision_id || !self.whole_tab() {
            return;
        }
        let (current, tab) = (open.record.revision_id.clone(), open.grid.tab_id.clone());
        let chosen = match &self.compared.baseline {
            Baseline::Choosing => {
                self.compared.wanted = Some(tab);
                return;
            }
            Baseline::Chosen(None) => return,
            Baseline::Chosen(Some(before)) => Some(before.clone()),
            Baseline::Unknown => None,
        };
        if !self.compared.begin(&tab) {
            return;
        }
        let choosing = chosen.is_none();
        if choosing {
            self.compared.baseline = Baseline::Choosing;
        }
        let visit = self.compared.visit;
        let origin = super::super::seen::origin_key(self.source.identity());
        let (sheet, query, now) = (
            open.record.sheet_id.clone(),
            open.query.clone(),
            open.grid.clone(),
        );
        let heading = grid::heading(open).map(|at| open.grid.rows[at].row_id.clone());
        let id = sheet.clone();
        let work = cx.background_executor().spawn(async move {
            let mut outcome = Outcome::default();
            let Ok(history) = client.history(&sheet, None) else {
                return outcome;
            };
            // Not the newest after all: nothing of it is marked.
            if let Some(head) = history.items.first()
                && head.revision_id != current
            {
                outcome.newer = Some(head.clone());
                return outcome;
            }
            let before = chosen.unwrap_or_else(|| {
                let before = super::super::seen::lookup(&origin, |seen| {
                    earlier(
                        history.items.iter().map(|record| &record.revision_id),
                        &current,
                        |id| seen.sheet(id, &sheet).0,
                    )
                    .cloned()
                });
                outcome.chose = Some(before.clone());
                before
            });
            let Some(before) = before else {
                return outcome;
            };
            outcome.changes = client
                .range(&RangeQuery {
                    revision_id: before,
                    ..query
                })
                .ok()
                .filter(|grid| {
                    grid.next_row_offset.is_none() && grid.columns.len() >= grid.total_columns
                })
                .map(|grid| compare(&grid, &now, heading.as_ref()));
            outcome
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            let _ = this.update(cx, |s, cx| {
                if s.compared.visit != visit {
                    return;
                }
                if let Some(head) = outcome.newer {
                    super::versions::know_newest(s.open.as_mut(), &id, &[head]);
                }
                if choosing {
                    // Unread, the next tab drawn chooses again.
                    s.compared.baseline = match outcome.chose {
                        Some(before) => Baseline::Chosen(before),
                        None => Baseline::Unknown,
                    };
                }
                s.compared.tabs.insert(tab, outcome.changes);
                cx.notify();
            });
        })
        .detach();
    }

    /// Select the next changed row of the tab shown after the selection;
    /// past its last, open the next tab after it that changed, round to the
    /// first, and select its first change, or else start the tab again.
    pub(super) fn next_change(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let rows = self
            .compared
            .of(open)
            .map(|changes| changes.rows(&open.grid))
            .unwrap_or_default();
        let after = self.selection.map(|selection| selection.end.0);
        let next = rows
            .iter()
            .copied()
            .find(|row| after.is_none_or(|after| *row > after));
        if let Some(row) = next {
            self.select_row(row, cx);
            return;
        }
        let tabs = &open.record.tabs;
        let at = tabs
            .iter()
            .position(|tab| tab.tab_id == open.grid.tab_id)
            .map_or(0, |at| at + 1);
        let other = tabs[at..]
            .iter()
            .chain(&tabs[..at])
            .find(|tab| tab.tab_id != open.grid.tab_id && self.compared.changed(open, &tab.tab_id))
            .map(|tab| tab.tab_id.clone());
        if let Some(tab) = other {
            let record = open.record.clone();
            let idle = !self.busy;
            self.open_record(record, Some(tab.clone()), 0, 0, cx);
            // Only a read this started selects the tab's first change.
            if idle && self.busy {
                self.compared.jump = Some(tab);
            }
        } else if let Some(row) = rows.first().copied() {
            // Past the last, back to the first.
            self.select_row(row, cx);
        }
    }

    /// Select the first change of the tab shown, as the pill's jump to it,
    /// and scroll to it once its rows are laid out.
    pub(super) fn select_first_change(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let tab = open.grid.tab_id.clone();
        let first = self
            .compared
            .of(open)
            .and_then(|changes| changes.rows(&open.grid).first().copied());
        if let Some(row) = first {
            self.select_line(false, row, false, cx);
            self.compared.scroll = Some(Scroll {
                visit: self.compared.visit,
                tab,
                row,
                waited: 0,
            });
        }
    }

    fn select_row(&mut self, row: usize, cx: &mut Context<Self>) {
        self.select_line(false, row, false, cx);
        self.rows_scroll.scroll_to_item(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A tab of two columns, its rows by number with their two values.
    fn grid(rows: &[(u32, &str, &str)]) -> Grid {
        let id = |n: u32| format!("{n:032x}");
        let columns = [id(1000), id(1001)];
        let mut cells = Vec::new();
        for (n, a, b) in rows {
            for (column, value) in [&columns[0], &columns[1]].into_iter().zip([a, b]) {
                if !value.is_empty() {
                    cells.push(json!({
                        "row_id": id(*n),
                        "column_id": column,
                        "input": { "kind": "text", "value": value },
                        "value": { "kind": "text", "value": value },
                        "display": value,
                        "number_format": null,
                    }));
                }
            }
        }
        serde_json::from_value(json!({
            "sheet_id": id(1),
            "revision_id": id(2),
            "tab_id": id(3),
            "order": "view",
            "total_rows": rows.len(),
            "total_columns": 2,
            "rows": rows.iter().enumerate()
                .map(|(at, (n, _, _))| json!({ "row_id": id(*n), "index": at + 1 }))
                .collect::<Vec<_>>(),
            "columns": [
                { "column_id": columns[0], "index": 1 },
                { "column_id": columns[1], "index": 2 },
            ],
            "cells": cells,
            "next_row_offset": null,
        }))
        .unwrap()
    }

    fn row(n: u32) -> Id {
        Id::parse(format!("{n:032x}")).unwrap()
    }

    #[test]
    fn a_changed_cell_keeps_what_it_said_before() {
        let before = grid(&[(10, "Ada", "open"), (11, "Bo", "open")]);
        let now = grid(&[(10, "Ada", "closed"), (11, "Bo", "open")]);
        let changes = compare(&before, &now, None);
        let status = &now.columns[1].column_id;
        assert_eq!(changes.was(&row(10), status), Some("open"));
        assert_eq!(changes.was(&row(11), status), None);
        assert_eq!(changes.rows(&now), vec![0]);
    }

    #[test]
    fn added_and_removed_rows_are_told_apart_from_moved_ones() {
        let before = grid(&[(10, "Ada", ""), (11, "Bo", ""), (12, "Cy", "")]);
        let now = grid(&[(10, "Ada", ""), (12, "Cy", ""), (13, "Di", "new")]);
        let changes = compare(&before, &now, None);
        assert_eq!(changes.added, HashSet::from([row(13)]));
        assert_eq!(changes.removed, 1);
        assert!(changes.moved.is_empty(), "a removed row moves nothing");
        // Each value of a new row was empty before.
        assert_eq!(changes.was(&row(13), &now.columns[0].column_id), Some(""));
        assert_eq!(changes.rows(&now), vec![2]);
    }

    #[test]
    fn only_the_row_that_moved_is_marked() {
        let before = grid(&[
            (10, "Ada", ""),
            (11, "Bo", ""),
            (12, "Cy", ""),
            (13, "Di", ""),
        ]);
        let now = grid(&[
            (11, "Bo", ""),
            (12, "Cy", ""),
            (13, "Di", ""),
            (10, "Ada", ""),
        ]);
        let changes = compare(&before, &now, None);
        assert_eq!(changes.moved, HashSet::from([row(10)]));
        assert!(changes.cells.is_empty() && changes.added.is_empty());
        assert_eq!(changes.rows(&now), vec![3]);
    }

    #[test]
    fn without_an_earlier_revision_opened_there_is_nothing_to_compare() {
        let [newest, middle, oldest] = [row(3), row(2), row(1)];
        let history = [newest.clone(), middle.clone(), oldest.clone()];
        // Only the revision being read was opened.
        assert_eq!(earlier(&history, &newest, |id| *id == newest), None);
        // The newest earlier one opened, past one never opened.
        assert_eq!(
            earlier(&history, &newest, |id| *id != middle),
            Some(&oldest)
        );
        // A revision missing from the history read compares with nothing.
        assert_eq!(earlier(&history, &row(9), |_| true), None);
    }
}
