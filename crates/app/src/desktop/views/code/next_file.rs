//! From one changed file to the next: past its last change or back past its
//! first one, in the order the files column has them.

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
    /// not changed is in no row.
    fn beside(&self, step: Step) -> Option<&ChangedRow> {
        let (rows, open) = (&self.read.as_ref()?.rows, self.file.as_deref()?);
        let at = rows.iter().position(|row| row.path == open)?;
        match step {
            Step::Next => rows.get(at + 1),
            Step::Previous => rows.get(at.checked_sub(1)?),
        }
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
