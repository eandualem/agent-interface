//! From one changed file to the next: past its last change or back past its
//! first one, in the order the files column has them.

use agent_interface_code::changes::ChangeStatus;
use gpui::{Context, Focusable, Window, point, px};

use super::{
    Code,
    file::Step,
    files::{FILE_ROW_HEIGHT, scroll_offset_for_row},
    open::{ChangedRow, FilesMode, Opened},
    surface::{GoTo, Next},
};

impl Opened {
    /// The row after that of the open file, or the one before. A file that has
    /// not changed, or not any more, is in no row and stands where it would be.
    /// Where no file is open, the first row comes next, and before it the last.
    fn beside(&self, step: Step) -> Option<&ChangedRow> {
        let rows = &self.read.as_ref()?.rows;
        let (before, after) = match self.file.as_deref() {
            Some(open) => match rows.iter().position(|row| row.path == open) {
                Some(at) => (at, at + 1),
                None => {
                    let at = self.place_among(rows, open);
                    (at, at)
                }
            },
            None => (rows.len(), 0),
        };
        match step {
            Step::Next => rows.get(after),
            Step::Previous => rows.get(before.checked_sub(1)?),
        }
    }

    /// Before which row a file would stand. Git names the files it tracks first
    /// and then the new ones, both by their paths. One that is not on disk any
    /// more was a new one.
    fn place_among(&self, rows: &[ChangedRow], path: &str) -> usize {
        let standing = self.tree.as_ref();
        let is_new = standing.is_some_and(|standing| !standing.tree.has_live_file(path));
        rows.partition_point(|row| {
            let is_new_row = row.status == ChangeStatus::Untracked;
            (is_new_row, row.path.as_str()) < (is_new, path)
        })
    }

    /// The file a step past the last change leads to.
    pub(super) fn next_file(&self) -> Option<Next> {
        let row = self.beside(Step::Next)?;
        Some(Next {
            name: row.name.clone().into(),
            added: row.added,
            removed: row.removed,
        })
    }

    /// Scroll the files column to the row of a file, unless that is in sight.
    fn show_row(&mut self, path: &str) {
        let found = match self.mode {
            FilesMode::AllFiles => self.reveal(path),
            FilesMode::Changed => self.read.as_ref().and_then(|read| {
                let row = read.rows.iter().position(|row| row.path == path)?;
                Some((row, read.rows.len()))
            }),
        };
        let Some((row, total)) = found else {
            return;
        };
        let height = self.files_height.get();
        let above = -f32::from(self.files_scroll.offset().y);
        let top = row as f32 * FILE_ROW_HEIGHT;
        if top < above || top + FILE_ROW_HEIGHT > above + height {
            let down = scroll_offset_for_row(row, total, height);
            self.files_scroll.set_offset(point(px(0.0), px(-down)));
            // A row that still waits for the column to be drawn is that of a file
            // before this one.
            self.scroll_file_row.set(None);
        }
    }
}

impl Code {
    /// Go to the first change of the next file, or to the last change of the
    /// one before. At the ends nothing happens.
    pub(super) fn step(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let Some(path) = open.beside(step).map(|row| row.path.clone()) else {
            return;
        };
        open.show_row(&path);
        self.select_file(path, cx);
        let focus = self.file.update(cx, |file, cx| {
            file.begin_at(match step {
                Step::Next => GoTo::First,
                Step::Previous => GoTo::Last,
            });
            file.focus_handle(cx)
        });
        window.focus(&focus, cx);
    }
}

#[cfg(test)]
mod tests;
