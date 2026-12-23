//! The files column keeps its first row: when other rows come in, those that a
//! person looks at stay where they are.

use std::collections::HashMap;

use agent_interface_code::tree::FileTree;
use gpui::{point, px};

use super::{
    files::FILE_ROW_HEIGHT,
    open::{FilesMode, Opened},
    repositories::WorktreeRead,
};

/// How far down the column goes once other rows are in it, if it was `down` in a
/// list of `total` rows, with `height` of it in sight. `moved` tells which row an
/// old one is now, if it is still there. Past the end of a shorter list the
/// drawing takes the column back.
fn down_after(
    down: f32,
    height: f32,
    total: usize,
    mut moved: impl FnMut(usize) -> Option<usize>,
) -> f32 {
    // From the very top new rows are to be seen.
    if down <= 0.0 {
        return 0.0;
    }
    let first = (down / FILE_ROW_HEIGHT) as usize;
    let kept = (first..total).find_map(|old| Some((old, moved(old)?)));
    let Some((old, new)) = kept else {
        return down;
    };
    let mut below = old as f32 * FILE_ROW_HEIGHT - down;
    // Nothing that was in sight is left, and what came after it takes its place.
    if below >= height {
        below = 0.0;
    }
    (new as f32 * FILE_ROW_HEIGHT - below).max(0.0)
}

impl Opened {
    /// To be called before `new` takes the place of the changes there. Only the
    /// list on screen counts, here and for the tree.
    pub(super) fn keep_row_of_changes(&self, new: &WorktreeRead) {
        let (FilesMode::Changed, Some(old)) = (self.mode, &self.read) else {
            return;
        };
        let mut rows = None;
        self.keep_first_row(old.rows.len(), |at| {
            let rows = rows.get_or_insert_with(|| {
                let paths = new.rows.iter().map(|row| row.path.as_str());
                paths.zip(0..).collect::<HashMap<&str, usize>>()
            });
            rows.get(old.rows[at].path.as_str()).copied()
        });
    }

    /// To be called before `new` takes the place of the tree there, once its
    /// folders are open or closed as they will be shown.
    pub(super) fn keep_row_of_tree(&self, new: &FileTree) {
        let (FilesMode::AllFiles, Some(old)) = (self.mode, &self.tree) else {
            return;
        };
        self.keep_first_row(old.tree.visible_len(), |at| {
            let row = old.tree.visible_row(at)?;
            // A folder that took the place of a file is up with the folders, far
            // from where the file was.
            let now = if row.is_dir {
                new.find_dir(row.path)
            } else {
                new.find_file(row.path)
            };
            new.visible_index_of(now?)
        });
    }

    fn keep_first_row(&self, total: usize, moved: impl FnMut(usize) -> Option<usize>) {
        let down = -f32::from(self.files_scroll.offset().y);
        let down = down_after(down, self.files_height.get(), total, moved);
        self.files_scroll.set_offset(point(px(0.0), px(-down)));
    }
}

#[cfg(test)]
mod tests;
