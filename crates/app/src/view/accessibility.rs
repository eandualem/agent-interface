//! Expose the active terminal and its input caret through the native text APIs.
//! Terminal output is inspectable, but cannot be replaced as an editable document.

use std::collections::HashMap;

use agent_interface_term::{Screen, Width};
use agent_interface_tmux::control::PaneId;
use gpui::accesskit::{Node, Rect, Role, TextDirection, TextPosition, TextSelection};

use super::Grid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct A11yRowKey {
    row_gen: u64,
    trailing_newline: bool,
}

struct CachedA11yRow {
    key: A11yRowKey,
    node: Node,
    caret: Option<(u16, usize)>,
}

struct CachedPlainValue {
    cols: u16,
    rows: u16,
    row_keys: Vec<(u64, bool)>,
    value: String,
}

#[derive(Default)]
struct PaneA11yCache {
    width_bits: Option<u64>,
    rows: Vec<Option<CachedA11yRow>>,
    plain_value: Option<CachedPlainValue>,
}

/// Per-pane cache of AccessKit text-run nodes keyed by `Screen::row_generation`.
#[derive(Default)]
pub(super) struct A11yCache {
    panes: HashMap<PaneId, PaneA11yCache>,
    #[cfg(test)]
    pub(super) row_hits: usize,
    #[cfg(test)]
    pub(super) row_misses: usize,
    #[cfg(test)]
    pub(super) plain_hits: usize,
    #[cfg(test)]
    pub(super) plain_misses: usize,
}

impl A11yCache {
    pub(super) fn clear(&mut self) {
        self.panes.clear();
    }

    pub(super) fn retain_panes(&mut self, screens: &HashMap<PaneId, Screen>) {
        self.panes.retain(|id, _| screens.contains_key(id));
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.panes.is_empty()
    }
}

pub(super) enum A11yOutput {
    PlainValue(String),
    Row {
        row: u16,
        node: Node,
        caret: Option<usize>,
    },
}

pub(super) fn terminal(
    builder: &mut gpui::A11ySubtreeBuilder,
    grid: &mut Grid,
    pane: PaneId,
    display_scale: f32,
    embedded: bool,
) {
    let Some(bounds) = builder.parent_node().bounds() else {
        return;
    };
    populate_terminal(grid, pane, bounds, display_scale, embedded, |output| {
        match output {
            A11yOutput::PlainValue(value) => builder.parent_node().set_value(value),
            A11yOutput::Row { row, node, caret } => {
                let id = builder.synthetic_node_id((pane.0, row));
                builder.push_child(id, node);
                if let Some(character_index) = caret {
                    let caret = TextPosition {
                        node: id,
                        character_index,
                    };
                    // A terminal's mouse selection copies output; it does not select
                    // editable input. Dictation follows the program's input cursor.
                    builder.parent_node().set_text_selection(TextSelection {
                        anchor: caret,
                        focus: caret,
                    });
                }
            }
        }
    });
}

pub(super) fn populate_terminal(
    grid: &mut Grid,
    pane: PaneId,
    bounds: Rect,
    display_scale: f32,
    embedded: bool,
    mut emit: impl FnMut(A11yOutput),
) {
    if grid.a11y_cache.panes.len() > grid.screens.len() {
        grid.a11y_cache.retain_panes(&grid.screens);
    }
    let Some(screen) = grid.screens.get(&pane) else {
        return;
    };
    let Some(layout) = grid.layout.iter().find(|layout| layout.id == pane) else {
        return;
    };
    let cache = &mut grid.a11y_cache;
    let pane_cache = cache.panes.entry(pane).or_default();

    if !screen.cursor_in_viewport() {
        pane_cache.rows.clear();
        pane_cache.width_bits = None;
        let value = cached_plain_value(
            screen,
            &mut pane_cache.plain_value,
            #[cfg(test)]
            &mut cache.plain_hits,
            #[cfg(test)]
            &mut cache.plain_misses,
        );
        // AccessKit's macOS adapter reports NSRange(0, 0) for text runs with
        // no selection. A plain value keeps output readable without enabling
        // native text-range attributes when the caret is unavailable.
        emit(A11yOutput::PlainValue(value));
        return;
    }

    pane_cache.plain_value = None;
    let cols = grid
        .layout
        .iter()
        .map(|p| u32::from(p.left) + u32::from(p.cols))
        .max()
        .unwrap_or(1)
        .max(1);
    let rows = grid
        .layout
        .iter()
        .map(|p| u32::from(p.top) + u32::from(p.rows))
        .max()
        .unwrap_or(1)
        .max(1);
    // Match the grid's fit while the server is still resizing the viewport.
    let original_width = f64::from(f32::from(grid.original_cell.width) * display_scale);
    let original_height = f64::from(f32::from(grid.original_cell.height) * display_scale);
    let scale = if embedded {
        (bounds.width() / (f64::from(cols) * original_width))
            .min(bounds.height() / (f64::from(rows) * original_height))
            .clamp(0.01, 1.0)
    } else {
        1.0
    };
    let width = original_width * scale;
    let height = original_height * scale;
    let width_bits = width.to_bits();
    if pane_cache.width_bits != Some(width_bits) {
        pane_cache.rows.clear();
        pane_cache.width_bits = Some(width_bits);
    }
    let row_count = usize::from(screen.rows());
    if pane_cache.rows.len() != row_count {
        pane_cache.rows.resize_with(row_count, || None);
    }
    let cursor = screen.cursor();
    let x = bounds.x0 + f64::from(layout.left) * width;
    let row_width = f64::from(screen.cols()) * width;
    for row in 0..screen.rows() {
        let row_gen = screen.row_generation(row);
        let trailing_newline = row + 1 < screen.rows() && !screen.row_wrapped(row);
        let is_cursor_row = row == cursor.row;
        let slot = &mut pane_cache.rows[usize::from(row)];
        let (mut run, caret) = if row_gen == 0 {
            *slot = None;
            #[cfg(test)]
            {
                cache.row_misses += 1;
            }
            let node = build_text_run_node(screen, row, width, trailing_newline);
            let caret = is_cursor_row.then(|| caret_index(screen, row, cursor.col));
            (node, caret)
        } else {
            let key = A11yRowKey {
                row_gen,
                trailing_newline,
            };
            let hit = slot.as_ref().is_some_and(|entry| entry.key == key);
            if !hit {
                #[cfg(test)]
                {
                    cache.row_misses += 1;
                }
                let node = build_text_run_node(screen, row, width, trailing_newline);
                *slot = Some(CachedA11yRow {
                    key,
                    node,
                    caret: None,
                });
            } else {
                #[cfg(test)]
                {
                    cache.row_hits += 1;
                }
            }
            let entry = slot.as_mut().expect("cached row initialized");
            let caret = is_cursor_row.then(|| match entry.caret {
                Some((col, index)) if col == cursor.col => index,
                _ => {
                    let index = caret_index(screen, row, cursor.col);
                    entry.caret = Some((cursor.col, index));
                    index
                }
            });
            (entry.node.clone(), caret)
        };
        let y = bounds.y0 + (f64::from(layout.top) + f64::from(row)) * height;
        run.set_bounds(Rect::new(x, y, x + row_width, y + height));
        emit(A11yOutput::Row {
            row,
            node: run,
            caret,
        });
    }
}

fn cached_plain_value(
    screen: &Screen,
    slot: &mut Option<CachedPlainValue>,
    #[cfg(test)] hits: &mut usize,
    #[cfg(test)] misses: &mut usize,
) -> String {
    let cols = screen.cols();
    let rows = screen.rows();
    let hit = slot.as_ref().is_some_and(|cached| {
        cached.cols == cols
            && cached.rows == rows
            && cached.row_keys.len() == usize::from(rows)
            && (0..rows).all(|row| {
                let row_gen = screen.row_generation(row);
                row_gen != 0
                    && cached.row_keys[usize::from(row)] == (row_gen, screen.row_wrapped(row))
            })
    });
    if hit {
        #[cfg(test)]
        {
            *hits += 1;
        }
        return slot.as_ref().expect("plain value cache hit").value.clone();
    }
    #[cfg(test)]
    {
        *misses += 1;
    }
    let value = build_plain_value(screen);
    let mut row_keys = Vec::with_capacity(usize::from(rows));
    let mut cacheable = true;
    for row in 0..rows {
        let row_gen = screen.row_generation(row);
        if row_gen == 0 {
            cacheable = false;
            break;
        }
        row_keys.push((row_gen, screen.row_wrapped(row)));
    }
    if cacheable {
        *slot = Some(CachedPlainValue {
            cols,
            rows,
            row_keys,
            value: value.clone(),
        });
    } else {
        *slot = None;
    }
    value
}

fn build_plain_value(screen: &Screen) -> String {
    let rows = screen.rows();
    let cols = screen.cols();
    let mut text = String::with_capacity(usize::from(rows) * (usize::from(cols) + 1));
    for row in 0..rows {
        for col in 0..cols {
            let Some((value, cell)) = screen.cell(row, col) else {
                continue;
            };
            if matches!(cell.width, Width::Spacer | Width::WrapSpacer) {
                continue;
            }
            text.push_str(if value.is_empty() { " " } else { value });
        }
        if row + 1 < rows && !screen.row_wrapped(row) {
            text.push('\n');
        }
    }
    text
}

fn build_text_run_node(screen: &Screen, row: u16, width: f64, trailing_newline: bool) -> Node {
    let cols = screen.cols();
    let cap = usize::from(cols) + usize::from(trailing_newline);
    let mut text = String::with_capacity(cap);
    let mut lengths = Vec::with_capacity(cap);
    let mut positions = Vec::with_capacity(cap);
    let mut widths = Vec::with_capacity(cap);
    for col in 0..cols {
        let Some((value, cell)) = screen.cell(row, col) else {
            continue;
        };
        if matches!(cell.width, Width::Spacer | Width::WrapSpacer) {
            continue;
        }
        let value = if value.is_empty() { " " } else { value };
        text.push_str(value);
        // A terminal cell holds one grapheme cluster. AccessKit characters
        // must not split it, except for the u8 limit on a character's bytes.
        let mut remaining = value;
        let mut first = true;
        while !remaining.is_empty() {
            let mut end = remaining.len().min(usize::from(u8::MAX));
            while !remaining.is_char_boundary(end) {
                end -= 1;
            }
            lengths.push(end as u8);
            // Byte-length continuations belong at the glyph's trailing edge:
            // native range bounds use the final entry's position plus width.
            let glyph_width = width * if cell.width == Width::Wide { 2.0 } else { 1.0 };
            positions.push((f64::from(col) * width + if first { 0.0 } else { glyph_width }) as f32);
            widths.push(if first { glyph_width as f32 } else { 0.0 });
            remaining = &remaining[end..];
            first = false;
        }
    }
    if trailing_newline {
        text.push('\n');
        lengths.push(1);
        positions.push((f64::from(cols) * width) as f32);
        widths.push(0.0);
    }
    let mut run = Node::new(Role::TextRun);
    run.set_value(text);
    run.set_character_lengths(lengths);
    run.set_character_positions(positions);
    run.set_character_widths(widths);
    run.set_text_direction(TextDirection::LeftToRight);
    run
}

/// Counts AccessKit character-length entries strictly before `cursor_col` on `row`,
/// matching the caret offset computed alongside `build_text_run_node`.
fn caret_index(screen: &Screen, row: u16, cursor_col: u16) -> usize {
    let limit = cursor_col.min(screen.cols());
    let mut caret = 0usize;
    for col in 0..limit {
        let Some((value, cell)) = screen.cell(row, col) else {
            continue;
        };
        if matches!(cell.width, Width::Spacer | Width::WrapSpacer) {
            continue;
        }
        let value = if value.is_empty() { " " } else { value };
        if value.len() <= usize::from(u8::MAX) {
            caret += 1;
        } else {
            let mut remaining = value;
            while !remaining.is_empty() {
                let mut end = remaining.len().min(usize::from(u8::MAX));
                while !remaining.is_char_boundary(end) {
                    end -= 1;
                }
                caret += 1;
                remaining = &remaining[end..];
            }
        }
    }
    caret
}

#[cfg(test)]
mod tests {
    use agent_interface_term::{Cursor, Style, Terminal};
    use gpui::{Rgba, px, size};

    use super::*;
    use crate::panes::PaneLayout;
    use crate::view::{Appearance, GridPaintCache};

    fn test_grid(pane: PaneId, cols: u16, rows: u16) -> Grid {
        let fg = Rgba {
            r: 0.9,
            g: 0.9,
            b: 0.9,
            a: 1.0,
        };
        let bg = Rgba {
            r: 0.1,
            g: 0.1,
            b: 0.1,
            a: 1.0,
        };
        let cell = size(px(8.0), px(16.0));
        Grid {
            layout: vec![PaneLayout {
                id: pane,
                left: 0,
                top: 0,
                cols,
                rows,
            }],
            screens: HashMap::new(),
            last_screen: false,
            appearance: Appearance {
                font_family: "Menlo".into(),
                font_size: 13.0,
                foreground: fg,
                background: bg,
                cursor: fg,
                selection: fg,
                selection_text: bg,
                palette: [fg; 16],
            },
            appearance_gen: 1,
            cell,
            batch_ascii: true,
            font: gpui::font("Menlo"),
            bounds: None,
            original_cell: cell,
            original_font_size: 13.0,
            selection: None,
            requested: None,
            contributes_size: false,
            asked_back: None,
            hold_size: false,
            ended: false,
            clear_foot: px(0.),
            text_rows: None,
            lifted: px(0.),
            pointed: None,
            underlined: Vec::new(),
            covered_from: None,
            header_foot: None,
            tag: None,
            paint_cache: GridPaintCache::default(),
            a11y_cache: A11yCache::default(),
        }
    }

    #[derive(Debug, PartialEq)]
    enum Captured {
        Plain(String),
        Rows(Vec<(u16, Node, Option<usize>)>),
    }

    fn capture(grid: &mut Grid, pane: PaneId, bounds: Rect, scale: f32) -> Captured {
        let mut plain = None;
        let mut rows = Vec::new();
        populate_terminal(grid, pane, bounds, scale, true, |output| match output {
            A11yOutput::PlainValue(v) => plain = Some(v),
            A11yOutput::Row { row, node, caret } => rows.push((row, node, caret)),
        });
        match plain {
            Some(v) => Captured::Plain(v),
            None => Captured::Rows(rows),
        }
    }

    /// Independent uncached reference implementation mirroring the pre-cache
    /// algorithm so tests cannot mask a shared bug in `caret_index` or `A11yCache`.
    fn reference_capture(grid: &Grid, pane: PaneId, bounds: Rect, display_scale: f32) -> Captured {
        let screen = &grid.screens[&pane];
        let layout = grid.layout.iter().find(|l| l.id == pane).unwrap();
        if !screen.cursor_in_viewport() {
            let mut text = String::new();
            for row in 0..screen.rows() {
                for col in 0..screen.cols() {
                    let Some((value, cell)) = screen.cell(row, col) else {
                        continue;
                    };
                    if matches!(cell.width, Width::Spacer | Width::WrapSpacer) {
                        continue;
                    }
                    text.push_str(if value.is_empty() { " " } else { value });
                }
                if row + 1 < screen.rows() && !screen.row_wrapped(row) {
                    text.push('\n');
                }
            }
            return Captured::Plain(text);
        }
        let cols = grid
            .layout
            .iter()
            .map(|p| u32::from(p.left) + u32::from(p.cols))
            .max()
            .unwrap_or(1)
            .max(1);
        let rows = grid
            .layout
            .iter()
            .map(|p| u32::from(p.top) + u32::from(p.rows))
            .max()
            .unwrap_or(1)
            .max(1);
        let original_width = f64::from(f32::from(grid.original_cell.width) * display_scale);
        let original_height = f64::from(f32::from(grid.original_cell.height) * display_scale);
        let scale = (bounds.width() / (f64::from(cols) * original_width))
            .min(bounds.height() / (f64::from(rows) * original_height))
            .clamp(0.01, 1.0);
        let width = original_width * scale;
        let height = original_height * scale;
        let cursor = screen.cursor();
        let mut out = Vec::new();
        for row in 0..screen.rows() {
            let mut text = String::new();
            let mut lengths = Vec::new();
            let mut positions = Vec::new();
            let mut widths = Vec::new();
            let mut caret = 0;
            for col in 0..screen.cols() {
                if col <= cursor.col {
                    caret = lengths.len();
                }
                let Some((value, cell)) = screen.cell(row, col) else {
                    continue;
                };
                if matches!(cell.width, Width::Spacer | Width::WrapSpacer) {
                    continue;
                }
                let value = if value.is_empty() { " " } else { value };
                text.push_str(value);
                let mut remaining = value;
                let mut first = true;
                while !remaining.is_empty() {
                    let mut end = remaining.len().min(usize::from(u8::MAX));
                    while !remaining.is_char_boundary(end) {
                        end -= 1;
                    }
                    lengths.push(end as u8);
                    let glyph_width = width * if cell.width == Width::Wide { 2.0 } else { 1.0 };
                    positions.push(
                        (f64::from(col) * width + if first { 0.0 } else { glyph_width }) as f32,
                    );
                    widths.push(if first { glyph_width as f32 } else { 0.0 });
                    remaining = &remaining[end..];
                    first = false;
                }
            }
            if cursor.col >= screen.cols() {
                caret = lengths.len();
            }
            if row + 1 < screen.rows() && !screen.row_wrapped(row) {
                text.push('\n');
                lengths.push(1);
                positions.push((f64::from(screen.cols()) * width) as f32);
                widths.push(0.0);
            }
            let mut run = Node::new(Role::TextRun);
            run.set_value(text);
            run.set_character_lengths(lengths);
            run.set_character_positions(positions);
            run.set_character_widths(widths);
            run.set_text_direction(TextDirection::LeftToRight);
            let x = bounds.x0 + f64::from(layout.left) * width;
            let y = bounds.y0 + (f64::from(layout.top) + f64::from(row)) * height;
            run.set_bounds(Rect::new(
                x,
                y,
                x + f64::from(screen.cols()) * width,
                y + height,
            ));
            out.push((row, run, (row == cursor.row).then_some(caret)));
        }
        Captured::Rows(out)
    }

    fn assert_matches_oracle(
        cached_grid: &mut Grid,
        pane: PaneId,
        screen: &Screen,
        bounds: Rect,
        scale: f32,
        label: &str,
    ) {
        cached_grid.screens.insert(pane, screen.clone());
        let actual = capture(cached_grid, pane, bounds, scale);

        let mut oracle_grid = test_grid(pane, screen.cols(), screen.rows());
        oracle_grid.screens.insert(pane, screen.clone());
        let expected = reference_capture(&oracle_grid, pane, bounds, scale);
        assert_eq!(
            actual, expected,
            "{label}: cached a11y diverged from oracle"
        );
    }

    #[test]
    fn a11y_cache_matches_oracle_across_edits_cursor_wide_chars_and_scrollback() {
        let pane = PaneId(1);
        let cols = 12u16;
        let rows = 5u16;
        let mut term = Terminal::new(cols, rows, 100).unwrap();
        // Row 0 wraps onto row 1; row 2 holds wide CJK + combining mark.
        term.write("0123456789ABCDEF\r\n界e\u{301} ok\r\nlast".as_bytes());
        let mut screen = Screen::default();
        term.read_screen(&mut screen).unwrap();

        let mut grid = test_grid(pane, cols, rows);
        let bounds = Rect::new(0.0, 0.0, 400.0, 300.0);

        // Cold build: all 5 rows miss.
        assert_matches_oracle(&mut grid, pane, &screen, bounds, 2.0, "cold");
        assert_eq!(
            (grid.a11y_cache.row_hits, grid.a11y_cache.row_misses),
            (0, 5)
        );

        // Idle rebuild: all 5 rows hit.
        grid.a11y_cache.row_hits = 0;
        grid.a11y_cache.row_misses = 0;
        assert_matches_oracle(&mut grid, pane, &screen, bounds, 2.0, "idle");
        assert_eq!(
            (grid.a11y_cache.row_hits, grid.a11y_cache.row_misses),
            (5, 0)
        );

        // Cursor-only moves via VT escape sequences: libghostty-vt dirties at most
        // the old/new cursor rows, so all unrelated rows stay cached, and every
        // emitted Node + caret matches the oracle.
        for (row_1, col_1, label) in [
            (3, 1, "cursor on wide char"),
            (3, 2, "cursor on wide spacer"),
            (3, 4, "cursor after combining mark"),
            (1, 1, "cursor at col 0"),
            (4, 12, "cursor at last col"),
        ] {
            term.write(format!("\x1b[{row_1};{col_1}H").as_bytes());
            term.read_screen(&mut screen).unwrap();
            grid.a11y_cache.row_hits = 0;
            grid.a11y_cache.row_misses = 0;
            assert_matches_oracle(&mut grid, pane, &screen, bounds, 2.0, label);
            assert!(
                grid.a11y_cache.row_hits >= 3,
                "{label}: unrelated rows should stay cached (got hits={}, misses={})",
                grid.a11y_cache.row_hits,
                grid.a11y_cache.row_misses
            );
        }

        // Moving the cursor across every column on the wide/combining row without
        // changing any row_generation reuses all 5 cached Nodes (0 misses) while
        // recomputing the exact caret index for every column including past-end.
        for col in 0..=(cols + 1) {
            let mut moved = screen.clone();
            moved.set_cursor(Cursor {
                col,
                row: 2,
                visible: true,
            });
            grid.a11y_cache.row_hits = 0;
            grid.a11y_cache.row_misses = 0;
            assert_matches_oracle(
                &mut grid,
                pane,
                &moved,
                bounds,
                2.0,
                "same-gen cursor sweep",
            );
            assert_eq!(
                (grid.a11y_cache.row_hits, grid.a11y_cache.row_misses),
                (5, 0),
                "col {col}: cursor move on unchanged row_generation must hit all 5 cached nodes"
            );
        }

        // Single-row edit on row 3 (0-based): only 1 row misses, 4 hit.
        term.write(b"\x1b[4;1H!");
        term.read_screen(&mut screen).unwrap();
        grid.a11y_cache.row_hits = 0;
        grid.a11y_cache.row_misses = 0;
        assert_matches_oracle(&mut grid, pane, &screen, bounds, 2.0, "single edit");
        assert_eq!(
            (grid.a11y_cache.row_hits, grid.a11y_cache.row_misses),
            (4, 1)
        );

        // Display scale change invalidates cached character positions/widths.
        grid.a11y_cache.row_hits = 0;
        grid.a11y_cache.row_misses = 0;
        assert_matches_oracle(&mut grid, pane, &screen, bounds, 1.0, "scale change");
        assert_eq!(
            (grid.a11y_cache.row_hits, grid.a11y_cache.row_misses),
            (0, 5)
        );

        // Scrolled out of viewport (!cursor_in_viewport): plain value cached on repeat.
        let mut scrolled = screen.clone();
        scrolled.clear_cursor();
        grid.a11y_cache.plain_hits = 0;
        grid.a11y_cache.plain_misses = 0;
        assert_matches_oracle(&mut grid, pane, &scrolled, bounds, 1.0, "plain cold");
        assert_eq!(
            (grid.a11y_cache.plain_hits, grid.a11y_cache.plain_misses),
            (0, 1)
        );
        assert_matches_oracle(&mut grid, pane, &scrolled, bounds, 1.0, "plain hit");
        assert_eq!(
            (grid.a11y_cache.plain_hits, grid.a11y_cache.plain_misses),
            (1, 1)
        );

        // Manually constructed Screen (row_generation == 0) never hits cache.
        let mut manual = Screen::default();
        manual.clear(cols, rows);
        manual.push("Z", Width::Narrow, Style::default());
        manual.set_cursor(Cursor {
            col: 1,
            row: 0,
            visible: true,
        });
        grid.a11y_cache.row_hits = 0;
        grid.a11y_cache.row_misses = 0;
        assert_matches_oracle(&mut grid, pane, &manual, bounds, 1.0, "manual 1");
        assert_eq!(
            (grid.a11y_cache.row_hits, grid.a11y_cache.row_misses),
            (0, 5)
        );
        assert_matches_oracle(&mut grid, pane, &manual, bounds, 1.0, "manual 2");
        assert_eq!(
            (grid.a11y_cache.row_hits, grid.a11y_cache.row_misses),
            (0, 10)
        );

        // Grapheme clusters exceeding 255 UTF-8 bytes split across multiple
        // AccessKit u8 character_lengths entries; verify caret parity across all columns.
        let mut long_cluster = String::from("a");
        for _ in 0..150 {
            long_cluster.push('\u{0301}');
        }
        assert!(long_cluster.len() > usize::from(u8::MAX));
        let mut long_screen = Screen::default();
        long_screen.clear(4, 1);
        long_screen.push(&long_cluster, Width::Narrow, Style::default());
        long_screen.push("b", Width::Narrow, Style::default());
        long_screen.push("界", Width::Wide, Style::default());
        long_screen.push("", Width::Spacer, Style::default());
        let mut long_grid = test_grid(pane, 4, 1);
        for col in 0..=5 {
            long_screen.set_cursor(Cursor {
                col,
                row: 0,
                visible: true,
            });
            assert_matches_oracle(
                &mut long_grid,
                pane,
                &long_screen,
                bounds,
                1.0,
                &format!(">255-byte cluster col {col}"),
            );
        }
    }
}
