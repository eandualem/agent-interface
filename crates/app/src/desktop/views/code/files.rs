//! The opened repository's files column: Changed / All files segments, a
//! windowed 24 px row virtualizer inside `scrolls_y` (keeping `row_text`
//! selection working without registering off-screen rows), and the Worktrees
//! section (`worktrees`) at the foot.

use std::ops::Range;

use agent_interface_code::changes::ChangeStatus;
use gpui::{AnyElement, Context, SharedString, Window, canvas, div, point, px};

use super::{saving::holders, *};
use crate::desktop::{
    components::{self as ui, Scrolling as _},
    design::{colors, tokens},
};

/// Fixed height of every file and worktree row in the files column (px).
pub(super) const FILE_ROW_HEIGHT: f32 = 24.0;

/// Width/height of the leading icon slot shared by file rows and Worktrees
/// rows so file names and worktree names align vertically.
pub(super) fn row_lead_size() -> f32 {
    tokens().size.icon - 1.0
}

/// How the words of a row are made.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Words {
    /// In the column, where a drag selects them.
    Selectable,
    /// In a menu of the bar. That is drawn by the pane, before this view begins to
    /// count its texts: one more there would take the place of another, and what
    /// is selected in the file would be lost.
    Plain,
}

impl Words {
    pub(super) fn of(self, code: &Code, text: &str, cx: &Context<Code>) -> AnyElement {
        match self {
            Self::Selectable => {
                super::super::selection::row_text(code, text, cx).into_any_element()
            }
            Self::Plain => SharedString::from(text.to_owned()).into_any_element(),
        }
    }

    /// `+n` and `−n` for lines put in and taken out, without what is nothing.
    pub(super) fn counts(
        self,
        code: &Code,
        (added, removed): (u64, u64),
        cx: &Context<Code>,
    ) -> Option<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let counts = [("+", added, c.ok), ("\u{2212}", removed, c.attention_text)];
        let counts = counts.into_iter().filter(|(_, count, _)| *count > 0);
        let counts: Vec<_> = counts
            .map(|(sign, count, colour)| {
                let text = format!("{sign}{}", format_count(count));
                div().text_color(colour).child(self.of(code, &text, cx))
            })
            .collect();
        let both = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .font_family(t.font.mono.clone());
        (!counts.is_empty()).then(|| ui::text(both, &t.text.label).children(counts))
    }
}

/// Width of the files column in a slim pane (px).
const SLIM_FILES_SIDE: f32 = 190.0;

/// Extra rows rendered above and below the visible viewport slice so scrolling
/// stays continuous while bounding the number of elements and registered
/// selection texts per frame to what is in sight.
const OVERSCAN_ROWS: usize = 6;

/// Indentation per tree nesting level in All files (px).
const TREE_INDENT: f32 = 14.0;

/// The mark in the row of a file that has something unsaved, and the tip of the
/// row, which says so too.
fn unsaved_mark(
    open: &Opened,
    path: &str,
    tip: String,
    cx: &App,
) -> (Option<gpui::Div>, SharedString) {
    if !holders::is_unsaved(&open.top, path, cx) {
        return (None, tip.into());
    }
    let dot = ui::dot(colors().attention).debug_selector(|| "code-unsaved".into());
    (Some(dot), format!("{tip}\nNot saved").into())
}

/// Compute `[start..end)` row indices to draw inside a `FILE_ROW_HEIGHT`-tall
/// scrolling column from its current scroll offset and last measured viewport
/// height. Clamps the scroll offset to what fits so shrinking lists never draw
/// blank rows beyond the end before the next scroll update.
pub(super) fn visible_window(total: usize, scroll_y: f32, viewport_h: f32) -> Range<usize> {
    if total == 0 {
        return 0..0;
    }
    let h = if viewport_h > 0.0 { viewport_h } else { 600.0 };
    let max_top = (total as f32 * FILE_ROW_HEIGHT - h).max(0.0);
    let top = (-scroll_y).clamp(0.0, max_top);
    let first = (top / FILE_ROW_HEIGHT).floor() as usize;
    let visible_count = (h / FILE_ROW_HEIGHT).ceil() as usize + 1;
    let start = first.saturating_sub(OVERSCAN_ROWS).min(total);
    let end = (first + visible_count + OVERSCAN_ROWS).min(total);
    start..end
}

/// Target non-negative scroll-top (px) that brings `row_idx` into sight inside
/// a `viewport_h`-tall list of `total` rows of height [`FILE_ROW_HEIGHT`].
pub(super) fn scroll_offset_for_row(row_idx: usize, total: usize, viewport_h: f32) -> f32 {
    let row_top = row_idx as f32 * FILE_ROW_HEIGHT;
    let max_top = (total as f32 * FILE_ROW_HEIGHT - viewport_h).max(0.0);
    let centered = row_top - ((viewport_h - FILE_ROW_HEIGHT) * 0.5).max(0.0);
    centered.clamp(0.0, max_top)
}

impl Code {
    /// Full body when a repository is open: the files column on the left, unless
    /// it is away, and the file area on the right or, in a narrow pane, under it.
    /// Measures the width it has so that a slim layout follows it.
    pub(super) fn open_body(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let column = self.shows_files().then(|| self.files_column(cx));
        let find = self.find_row(window, cx);
        let (over, beside) = if self.has_files_over() {
            (column, None)
        } else {
            (None, column)
        };
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .w_full()
            // The shadow of a column over the code stays off the bar.
            .overflow_hidden()
            .flex()
            .child(listing::measure_then(
                &self.width,
                &cx.entity(),
                Self::follow_width,
            ))
            .children(beside)
            .child(self.file_area(find, cx))
            .children(
                over.into_iter()
                    .flat_map(|column| self.laid_over(column, cx)),
            )
            .into_any_element()
    }

    /// The open file on the right. What is said in place of one (including
    /// `"Reading…"` after 150 ms, `"Choose a file"`, deleted/missing/binary/
    /// too-large/symlink notices, and worktree/tree errors) renders through
    /// `selection::row_text` so it remains copyable (Principle 9).
    /// `find` is the bar that finds text in it.
    fn file_area(&self, find: Option<gpui::Div>, cx: &Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let file = self.file.read(cx);
        let area = div()
            .debug_selector(|| "code-file-area".into())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .flex()
            .flex_col();
        let place = div().flex_1().min_h_0().w_full();
        if let Some(surface) = file.surface() {
            let strip = self.strip(cx);
            let text = place.child(surface.clone());
            return area.children(find).child(text).children(strip);
        }
        // The keyboard stays with the file where there is no text to have it.
        let area = area.track_focus(&file.focus_handle(cx));
        let Some(words) = file.message() else {
            return area;
        };
        let words = ui::text(div().text_color(c.muted), &t.text.body)
            .child(super::super::selection::row_text(self, words, cx));
        let place = place.flex().items_center().justify_center().child(words);
        let place = place
            .id("code-words")
            .on_click(cx.listener(|code, event, window, cx| {
                let is_drag = code.text_selection.borrow().dragged(event);
                let file = code.file.clone();
                if !is_drag && file.update(cx, |file, cx| file.type_in_empty(window, cx)) {
                    code.focus_file(window, cx);
                }
            }));
        area.child(place).children(self.strip(cx))
    }

    /// Open the file whose row was clicked, and give it the keyboard.
    fn click_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.select_file(path, cx);
        self.close_files_over(cx);
        self.focus_file(window, cx);
    }

    /// Left column of an open repository: Changed / All files segments, the
    /// windowed file list, and the Worktrees section at the foot (omitted when
    /// the repository has only one worktree).
    fn files_column(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let Some(open) = self.open.as_ref() else {
            return div();
        };
        let side_w = if self.width.slim() {
            SLIM_FILES_SIDE
        } else {
            t.size.list_side
        };

        let changed_count = self.open_changed_count(open, cx);
        let has_changes = changed_count.is_none_or(|n| n > 0);
        let changed_on = open.mode == FilesMode::Changed;
        let all_on = open.mode == FilesMode::AllFiles;

        let changed_seg = if has_changes {
            let mut seg = ui::segment("code-files-changed", "", changed_on)
                .flex_1()
                .justify_center()
                .gap(px(t.space.s4))
                .debug_selector(|| "code-files-changed".into())
                .child("Changed")
                .on_click(cx.listener(|code, _, _, cx| {
                    code.set_files_mode(FilesMode::Changed, cx);
                }));
            if let Some(count) = changed_count {
                seg = seg.child(
                    ui::text(div().text_color(c.muted), &t.text.meta)
                        .child(format_count(count as u64)),
                );
            }
            seg
        } else {
            // No changes: dimmed and not clickable, no "0".
            ui::text(
                div()
                    .id("code-files-changed")
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(t.size.chip))
                    .px(px(t.space.s10))
                    .rounded(px(t.radius.icon_button))
                    .whitespace_nowrap()
                    .text_color(c.muted)
                    .opacity(0.45)
                    .cursor_default()
                    .debug_selector(|| "code-files-changed".into()),
                &t.text.status,
            )
            .child("Changed")
        };

        let all_seg = ui::segment("code-files-all", "All files", all_on)
            .flex_1()
            .justify_center()
            .debug_selector(|| "code-files-all".into())
            .on_click(cx.listener(|code, _, _, cx| {
                code.set_files_mode(FilesMode::AllFiles, cx);
            }));

        let header = div()
            .flex_shrink_0()
            .px(px(t.space.s10))
            .pt(px(t.space.s10))
            .pb(px(t.space.s6))
            .child(ui::segments().w_full().child(changed_seg).child(all_seg));

        let files_area = self.windowed_files_area(open, cx);
        let worktrees = self.worktrees_section(open, cx);

        div()
            .debug_selector(|| "code-files-column".into())
            // The second press of a double click selects a word and goes no
            // further, so the open file would keep the keyboard and Copy with
            // it. A click on a file gives it back.
            .capture_any_mouse_down(cx.listener(|code, _, window, cx| code.focus(window, cx)))
            .flex_shrink_0()
            .w(px(side_w))
            .h_full()
            .flex()
            .flex_col()
            .border_r(px(t.size.hairline))
            .border_color(ui::rule())
            .child(header)
            .child(files_area)
            .children(worktrees)
    }

    /// Count of changed files for the open worktree: `None` while unknown (no
    /// zeros drawn before counts arrive).
    pub(super) fn open_changed_count(&self, open: &Opened, cx: &App) -> Option<usize> {
        if let Some(read) = &open.read {
            return Some(read.changes.files.len());
        }
        let repos = self.repos.read(cx);
        let wt = repos
            .repo_state(&open.common)?
            .known
            .worktrees
            .iter()
            .find(|wt| wt.top == open.top)?;
        wt.counts_known.then_some(wt.changed_files as usize)
    }

    /// Shared windowed list container for both Changed and All files.
    ///
    /// Renders only the rows in sight (plus [`OVERSCAN_ROWS`] on each side)
    /// between top and bottom spacers inside `scrolls_y`, registering
    /// `row_text` in reading order before `Selection::finish`. A drag selection
    /// clears if its rows scroll out of sight; that tradeoff is accepted so
    /// frames stay O(rows in sight) instead of O(files in worktree).
    fn windowed_files_area(&self, open: &Opened, cx: &mut Context<Self>) -> gpui::Div {
        let t = tokens();
        let scroll_y = f32::from(open.files_scroll.offset().y);
        let viewport_h = open.files_height.get();
        let (total, range, rows): (usize, Range<usize>, Vec<AnyElement>) = match open.mode {
            FilesMode::Changed => match &open.read {
                None => (0, 0..0, Vec::new()),
                Some(read) => {
                    let total = read.rows.len();
                    let range = visible_window(total, scroll_y, viewport_h);
                    let items = range
                        .clone()
                        .map(|idx| {
                            let row = &read.rows[idx];
                            self.changed_file_row(open, idx, row, Words::Selectable, cx)
                        })
                        .collect();
                    (total, range, items)
                }
            },
            FilesMode::AllFiles => match &open.tree {
                None => (0, 0..0, Vec::new()),
                Some(standing) => {
                    let tree = &standing.tree;
                    let total = tree.visible_len();
                    let range = visible_window(total, scroll_y, viewport_h);
                    let items = range
                        .clone()
                        .filter_map(|idx| {
                            let row = tree.visible_row(idx)?;
                            Some(self.tree_file_row(open, idx, row, cx))
                        })
                        .collect();
                    (total, range, items)
                }
            },
        };
        let top_spacer = range.start as f32 * FILE_ROW_HEIGHT;
        let bottom_spacer = total.saturating_sub(range.end) as f32 * FILE_ROW_HEIGHT;

        let height_cell = open.files_height.clone();
        let pending_scroll = (open.mode == FilesMode::AllFiles && open.tree.is_some()).then(|| {
            (
                open.scroll_file_row.clone(),
                open.files_scroll.clone(),
                total,
            )
        });
        let owner = cx.entity().downgrade();
        let measurer = canvas(
            move |bounds, window, _| {
                let h = f32::from(bounds.size.height);
                let mut redraw = false;
                if (height_cell.get() - h).abs() >= 1.0 {
                    height_cell.set(h);
                    redraw = true;
                }
                if h > 0.0
                    && let Some((row_cell, scroll, total_rows)) = &pending_scroll
                    && let Some(row_idx) = row_cell.take()
                {
                    let y = scroll_offset_for_row(row_idx, *total_rows, h);
                    scroll.set_offset(point(px(0.0), px(-y)));
                    redraw = true;
                }
                if redraw {
                    let owner = owner.clone();
                    window.on_next_frame(move |_, cx| {
                        let _ = owner.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        let scroll_list = div()
            .id("code-files-list")
            .size_full()
            .scrolls_y()
            .track_scroll(&open.files_scroll)
            .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
            .px(px(t.space.s6))
            .pb(px(t.space.s8))
            .flex()
            .flex_col()
            .when(top_spacer > 0.0, |el| {
                el.child(div().flex_shrink_0().h(px(top_spacer)))
            })
            .children(rows)
            .when(bottom_spacer > 0.0, |el| {
                el.child(div().flex_shrink_0().h(px(bottom_spacer)))
            });

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(measurer)
            .child(scroll_list)
    }

    /// The row of a changed file, which opens it.
    pub(super) fn changed_file_row(
        &self,
        open: &Opened,
        index: usize,
        row: &ChangedRow,
        words: Words,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let selected = open.file.as_deref() == Some(row.path.as_str());
        let deleted = row.status == ChangeStatus::Deleted;
        let name_color = if deleted {
            c.muted
        } else if selected {
            c.text
        } else {
            c.text_2
        };

        let tip = match &row.from {
            Some(old) => format!("{} (was {old})", row.path),
            None => row.path.clone(),
        };
        let (unsaved, tip) = unsaved_mark(open, &row.path, tip, cx);
        let path = row.path.clone();
        let id = SharedString::from(format!("code-changed-row-{index}"));

        let name_el = div()
            .min_w_0()
            .when(row.folder.is_none(), |el| el.flex_1())
            .when(row.folder.is_some(), |el| el.flex_shrink(1.0))
            .overflow_hidden()
            .text_ellipsis()
            .text_color(name_color)
            .child(words.of(self, &row.name, cx));

        let folder_el = row.folder.as_ref().map(|folder| {
            ui::text(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex_shrink(2.0)
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child(words.of(self, folder, cx))
        });
        let counts_el = row
            .counts()
            .and_then(|counts| words.counts(self, counts, cx));

        ui::text(
            div()
                .id(id)
                .flex_shrink_0()
                .h(px(FILE_ROW_HEIGHT))
                .px(px(t.space.s8))
                .rounded(px(t.radius.menu_item))
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .whitespace_nowrap()
                .cursor_pointer()
                .when(selected, |el| {
                    el.bg(ui::wash(true))
                        .font_weight(t.text.row_selected.weight())
                })
                .hover(move |el| if selected { el } else { el.bg(ui::wash(false)) })
                .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into())
                .debug_selector(move || format!("code-changed-row-{index}"))
                .on_click(cx.listener(move |code, event, window, cx| {
                    if words == Words::Plain {
                        cx.stop_propagation();
                    } else if code.text_selection.borrow().dragged(event) {
                        return;
                    }
                    code.click_file(path.clone(), window, cx);
                })),
            &t.text.row,
        )
        .child(ui::icon("file-text", row_lead_size(), c.muted).flex_shrink_0())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .overflow_hidden()
                .child(name_el)
                .children(folder_el),
        )
        .children(unsaved)
        .children(counts_el)
        .into_any_element()
    }

    fn tree_file_row(
        &self,
        open: &Opened,
        vis_idx: usize,
        row: agent_interface_code::tree::VisibleRow<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let selected = !row.is_dir && open.file.as_deref() == Some(row.path);
        let deleted = !row.is_dir
            && row
                .change
                .is_some_and(|ch| ch.status == ChangeStatus::Deleted);
        let name_color = if deleted {
            c.muted
        } else if selected {
            c.text
        } else {
            c.text_2
        };

        let renamed_from = (!row.is_dir
            && row
                .change
                .is_some_and(|ch| ch.status == ChangeStatus::Renamed))
        .then(|| open.renamed_from(row.path))
        .flatten();
        let tip = match renamed_from {
            Some(old) => format!("{} (was {old})", row.path),
            None => row.path.to_owned(),
        };
        let (unsaved, tip) = unsaved_mark(open, row.path, tip, cx);

        let leading = if row.is_dir {
            ui::icon(
                if row.expanded {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                t.size.icon - 2.0,
                c.muted,
            )
            .flex_shrink_0()
        } else {
            ui::icon("file-text", row_lead_size(), c.muted).flex_shrink_0()
        };

        // Register the name's `row_text` before the trailing badge's `row_text`
        // so dragging across a row copies "name M" in reading order.
        let name_el = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .text_color(name_color)
            .child(super::super::selection::row_text(self, row.name, cx));

        let trailing: Option<AnyElement> = if row.is_dir && row.has_changes {
            Some(ui::dot(c.accent).flex_shrink_0().into_any_element())
        } else if let Some(ch) = row.change {
            let (letter, color) = match ch.status {
                ChangeStatus::Modified | ChangeStatus::TypeChanged => ("M", c.accent_text),
                ChangeStatus::Added | ChangeStatus::Untracked | ChangeStatus::Copied => ("A", c.ok),
                ChangeStatus::Deleted => ("D", c.attention_text),
                ChangeStatus::Renamed => ("R", c.accent_text),
            };
            Some(
                ui::text(
                    div()
                        .flex_shrink_0()
                        .font_family(t.font.mono.clone())
                        .text_color(color),
                    &t.text.label,
                )
                .child(super::super::selection::row_text(self, letter, cx))
                .into_any_element(),
            )
        } else {
            None
        };

        let guides = (0..usize::from(row.depth)).map(|level| {
            let left = t.space.s8 + level as f32 * TREE_INDENT + 6.0;
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(left))
                .w(px(t.size.hairline))
                .bg(ui::rule())
        });

        let id = SharedString::from(format!("code-tree-row-{vis_idx}"));
        let path_owned = row.path.to_owned();
        let is_dir = row.is_dir;
        let indent_left = t.space.s8 + f32::from(row.depth) * TREE_INDENT;

        ui::text(
            div()
                .id(id)
                .relative()
                .flex_shrink_0()
                .h(px(FILE_ROW_HEIGHT))
                .pl(px(indent_left))
                .pr(px(t.space.s8))
                .rounded(px(t.radius.menu_item))
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .whitespace_nowrap()
                .cursor_pointer()
                .when(selected, |el| {
                    el.bg(ui::wash(true))
                        .font_weight(t.text.row_selected.weight())
                })
                .hover(move |el| if selected { el } else { el.bg(ui::wash(false)) })
                .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into())
                .on_click(cx.listener(move |code, event, window, cx| {
                    if !code.text_selection.borrow().dragged(event) {
                        if is_dir {
                            code.toggle_dir(vis_idx, path_owned.clone(), cx);
                        } else {
                            code.click_file(path_owned.clone(), window, cx);
                        }
                    }
                })),
            &t.text.row,
        )
        .children(guides)
        .child(leading)
        .child(name_el)
        .children(unsaved)
        .children(trailing)
        .into_any_element()
    }
}
