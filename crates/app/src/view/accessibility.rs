//! Expose the active terminal and its input caret through the native text APIs.
//! Terminal output is inspectable, but cannot be replaced as an editable document.

use agent_interface_term::{Screen, Width};
use agent_interface_tmux::control::PaneId;
use gpui::accesskit::{Node, Rect, Role, TextDirection, TextPosition, TextSelection};

use super::Grid;

pub(super) fn terminal(
    builder: &mut gpui::A11ySubtreeBuilder,
    grid: &Grid,
    pane: PaneId,
    display_scale: f32,
    embedded: bool,
) {
    let Some(screen) = grid.screens.get(&pane) else {
        return;
    };
    let Some(layout) = grid.layout.iter().find(|layout| layout.id == pane) else {
        return;
    };
    let Some(bounds) = builder.parent_node().bounds() else {
        return;
    };
    if let Some(value) = plain_value(screen) {
        // AccessKit's macOS adapter reports NSRange(0, 0) for text runs with
        // no selection. A plain value keeps output readable without enabling
        // native text-range attributes when the caret is unavailable.
        builder.parent_node().set_value(value);
        return;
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
    let cursor = screen.cursor();
    for row in 0..screen.rows() {
        let (mut run, caret) = text_run(screen, row, width);
        let x = bounds.x0 + f64::from(layout.left) * width;
        let y = bounds.y0 + (f64::from(layout.top) + f64::from(row)) * height;
        run.set_bounds(Rect::new(
            x,
            y,
            x + f64::from(screen.cols()) * width,
            y + height,
        ));
        let id = builder.synthetic_node_id((pane.0, row));
        builder.push_child(id, run);
        if screen.cursor_in_viewport() && row == cursor.row {
            let caret = TextPosition {
                node: id,
                character_index: caret,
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

fn plain_value(screen: &Screen) -> Option<String> {
    if screen.cursor_in_viewport() {
        return None;
    }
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
    Some(text)
}

fn text_run(screen: &Screen, row: u16, width: f64) -> (Node, usize) {
    let mut text = String::new();
    let mut lengths = Vec::new();
    let mut positions = Vec::new();
    let mut widths = Vec::new();
    let mut caret = 0;
    for col in 0..screen.cols() {
        if col <= screen.cursor().col {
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
    if screen.cursor().col >= screen.cols() {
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
    (run, caret)
}
