use super::*;
use crate::desktop::{components::Scrolling as _, design::TextStyle};
use gpui::{ClipboardItem, MouseButton, MouseDownEvent, MouseMoveEvent};

pub(super) fn is_heading_row(open: &Open, row: &Row) -> bool {
    open.record
        .tabs
        .iter()
        .find(|tab| tab.tab_id == open.grid.tab_id)
        .is_some_and(|tab| tab.view.header_row_id.as_ref() == Some(&row.row_id))
}

pub(super) fn paging_label(open: &Open) -> String {
    let rows = if open.grid.rows.is_empty() {
        format!("0 rows of {}", open.grid.total_rows)
    } else {
        let first = open.query.row_offset + 1;
        let last = open.query.row_offset + open.grid.rows.len();
        format!("rows {first}–{last} of {}", open.grid.total_rows)
    };
    let columns = match (open.grid.columns.first(), open.grid.columns.last()) {
        (Some(a), Some(b)) => format!("{}–{}", column_name(a.index), column_name(b.index)),
        _ => String::new(),
    };
    if columns.is_empty() {
        rows
    } else {
        format!("{rows} · {columns}")
    }
}

/// How wide text is in the font that draws it, for sizing a column from what
/// it holds. Each character is looked up once, so a full page costs no more
/// than its alphabet.
struct Measure<'a> {
    text: &'a gpui::TextSystem,
    font: gpui::FontId,
    size: gpui::Pixels,
    seen: std::collections::HashMap<char, f32>,
}

impl<'a> Measure<'a> {
    fn new(
        text: &'a gpui::TextSystem,
        family: &str,
        style: &TextStyle,
        weight: &TextStyle,
    ) -> Self {
        let font = gpui::Font {
            weight: weight.weight(),
            ..gpui::font(family.to_owned())
        };
        Self {
            text,
            font: text.resolve_font(&font),
            size: style.size(),
            seen: Default::default(),
        }
    }

    fn width(&mut self, value: &str) -> f32 {
        let (text, font, size) = (self.text, self.font, self.size);
        value
            .chars()
            .map(|ch| {
                *self.seen.entry(ch).or_insert_with(|| {
                    // Another font draws a character this one lacks.
                    f32::from(match text.advance(font, size, ch) {
                        Ok(advance) => advance.width,
                        Err(_) => text.layout_width(font, size, ch),
                    })
                })
            })
            .sum()
    }

    fn widest(&mut self, values: &[&str]) -> f32 {
        values
            .iter()
            .map(|value| self.width(value))
            .fold(0.0, f32::max)
    }
}

/// A value longer than this is a sentence: its column shares the room left.
const SHORT: usize = 22;

/// How a column of the loaded page is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Look {
    /// A column of short values is as wide as they need, `None` for one of
    /// sentences, which shares the room the others leave by `mass`.
    pub width: Option<f32>,
    pub mass: f32,
    /// Every value is a number: right-aligned, in the mono font.
    pub number: bool,
    /// A few short values recur: each is drawn as a pill.
    pub pill: bool,
}

/// The width a column of short values needs, from how wide its widest value
/// and its name are drawn.
fn short_width(widest: f32, head: f32) -> f32 {
    let t = tokens();
    let need = widest.max(head + t.space.s18);
    (need + t.space.s28)
        .ceil()
        .clamp(t.size.sheet_column, t.size.sheet_short)
}

/// The row that names the columns, where the tab has one in the page.
pub(super) fn heading(open: &Open) -> Option<usize> {
    open.grid
        .rows
        .iter()
        .position(|row| is_heading_row(open, row))
}

/// The row a key moves to from `row`, up or down among `rows`: over the
/// heading row, which names the columns rather than being drawn, and
/// nowhere past the first or last.
pub(super) fn step(row: usize, up: bool, rows: usize, heading: Option<usize>) -> usize {
    let next = |at: usize| if up { at.checked_sub(1) } else { Some(at + 1) };
    next(row)
        .and_then(|at| {
            if Some(at) == heading {
                next(at)
            } else {
                Some(at)
            }
        })
        .filter(|at| *at < rows)
        .unwrap_or(row)
}

/// The names the page's heading row gives its columns, when the page holds
/// that row.
pub(super) fn heading_names(open: &Open) -> Vec<(Id, String)> {
    let Some(row) = heading(open).map(|at| &open.grid.rows[at]) else {
        return Vec::new();
    };
    open.grid
        .columns
        .iter()
        .filter_map(|column| {
            let name = open
                .grid
                .cell(&row.row_id, &column.column_id)?
                .display
                .trim();
            (!name.is_empty()).then(|| (column.column_id.clone(), name.to_owned()))
        })
        .collect()
}

/// Each column's name, or `None` to show the column's letter alone.
fn names(open: &Open) -> Vec<Option<String>> {
    open.grid
        .columns
        .iter()
        .map(|column| open.names.get(&column.column_id).cloned())
        .collect()
}

/// How each column of the loaded page is drawn, from the values it holds
/// below its name.
pub(super) fn looks(open: &Open, cx: &gpui::App) -> Vec<Look> {
    let t = tokens();
    let text = cx.text_system();
    // The fonts `row` and the header draw in.
    let ui = |style, weight| Measure::new(text, &t.font.ui, style, weight);
    let mut row_name = ui(&t.text.row_selected, &t.text.row_selected);
    let mut value = ui(&t.text.row, &t.text.row);
    let mut pill_value = ui(&t.text.status, &t.text.status);
    let mut head_name = ui(&t.text.status, &t.text.row_selected);
    let mut number_value = Measure::new(text, &t.font.mono, &t.text.status, &t.text.status);
    let heading = heading(open);
    let names = names(open);
    open.grid
        .columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            let cells: Vec<_> = open
                .grid
                .rows
                .iter()
                .enumerate()
                .filter(|(at, _)| Some(*at) != heading)
                .map(|(_, row)| open.grid.cell(&row.row_id, &column.column_id))
                .collect();
            let shown: Vec<&str> = cells
                .iter()
                .map(|cell| cell.map_or("", |cell| cell.display.as_str()))
                .collect();
            let lengths: Vec<usize> = shown.iter().map(|s| s.chars().count()).collect();
            let longest = lengths.iter().copied().max().unwrap_or(0);
            let filled: Vec<&str> = shown.iter().copied().filter(|s| !s.is_empty()).collect();
            // The workbook's first column names its rows, on any page.
            let first = column.index == 1;
            let number = !first
                && !filled.is_empty()
                && cells
                    .iter()
                    .flatten()
                    .filter(|cell| !cell.display.is_empty())
                    .all(|cell| matches!(cell.value, Value::Number(_)));
            let kinds: std::collections::HashSet<&str> = filled.iter().copied().collect();
            let pill = !first
                && !number
                && filled.iter().all(|s| s.chars().count() <= 12)
                && kinds.len() <= 5
                && kinds.len() < filled.len();
            // A column of sentences is not sized from what it holds.
            let width = (longest <= SHORT).then(|| {
                let widest = if first {
                    row_name.widest(&filled)
                } else if number {
                    number_value.widest(&filled)
                } else if pill {
                    pill_value.widest(&filled) + 2.0 * t.space.s8
                } else {
                    value.widest(&filled)
                };
                let head = names[index]
                    .as_ref()
                    .map_or(0.0, |name| head_name.width(name));
                short_width(widest, head)
            });
            let total: usize = lengths.iter().sum();
            Look {
                width,
                mass: (total as f32 / lengths.len().max(1) as f32).sqrt().max(1.0),
                number,
                pill,
            }
        })
        .collect()
}

/// The bar beside what changed since an earlier revision was opened.
fn change_mark() -> gpui::Div {
    let (t, c) = (tokens(), colors());
    div()
        .absolute()
        .left(px(t.space.s2))
        .top(px(t.space.s10))
        .bottom(px(t.space.s10))
        .w(px(t.size.change_mark))
        .rounded(px(t.size.change_mark / 2.0))
        .bg(c.accent)
        .opacity(0.6)
}

/// A tip over a changed cell or row; long values are cut.
fn change_tip(text: String) -> impl Fn(&mut Window, &mut gpui::App) -> gpui::AnyView {
    move |_, cx| {
        let text = text.clone();
        cx.new(|_| ui::Tip::new(text).max_width(tokens().size.sheet_prose_max))
            .into()
    }
}

/// A column's cells at the width `look` gives them: fixed, or a share of
/// the room left between the least and the most a column of sentences
/// takes.
fn sized(cell: gpui::Div, look: &Look) -> gpui::Div {
    let t = tokens();
    match look.width {
        Some(width) => cell.w(px(width)).flex_shrink_0(),
        None => cell
            .flex_basis(px(0.0))
            .flex_grow(look.mass)
            .flex_shrink_0()
            .min_w(px(t.size.sheet_prose))
            .max_w(px(t.size.sheet_prose_max)),
    }
}

/// Where column `index` starts and ends in the grid while it scrolls
/// sideways, which is when every column of sentences is at its least.
pub(super) fn span(looks: &[Look], index: usize) -> (f32, f32) {
    let t = tokens();
    let width = |look: &Look| look.width.unwrap_or(t.size.sheet_prose);
    let left = t.size.sheet_number + looks[..index].iter().map(width).sum::<f32>();
    (left, left + looks.get(index).map_or(0.0, width))
}

impl Sheets {
    pub(super) fn workbook(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(open) = &self.open else {
            return div().into_any_element();
        };
        let (t, c) = (tokens(), colors());
        let looks = looks(open, cx);
        let heading = heading(open);
        let names = names(open);
        let selected_columns = self.selection.map(|selection| selection.bounds().1);
        // The grid is never narrower than its columns at their least; wider,
        // the columns of sentences share the room.
        let least = span(&looks, looks.len()).1;
        // Each column's name and letter over the grid, the selected ones in
        // the text colour.
        let mut header = div()
            .h(px(t.size.sheet_header))
            .flex_shrink_0()
            .flex()
            .border_b(px(t.size.hairline))
            .border_color(c.line_strong)
            .child(div().w(px(t.size.sheet_number)).flex_shrink_0());
        for (index, column) in open.grid.columns.iter().enumerate() {
            let look = &looks[index];
            let on = selected_columns
                .as_ref()
                .is_some_and(|columns| columns.contains(&index));
            let letter = column_name(column.index);
            let name = names[index].clone();
            let colour = if on { c.text } else { c.muted };
            let letter = ui::text(
                div()
                    .flex_shrink_0()
                    .font_family(t.font.mono.clone())
                    .text_color(if name.is_some() { c.faint } else { colour }),
                &t.text.key,
            )
            .font_weight(gpui::FontWeight::NORMAL)
            .child(letter);
            let name = name.map(|name| {
                ui::text(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(colour),
                    &t.text.status,
                )
                .font_weight(t.text.row_selected.weight())
                .child(name)
            });
            let mut cell = sized(div(), look)
                .h_full()
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .px(px(t.space.s12))
                .cursor_pointer();
            // A column of numbers: its letter first, at the right.
            cell = if look.number {
                cell.justify_end().child(letter).children(name)
            } else {
                cell.children(name).child(letter)
            };
            header = header.child(cell.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, event: &MouseDownEvent, window, cx| {
                    s.select_line(true, index, event.modifiers.shift, cx);
                    window.focus(&s.focus, cx);
                }),
            ));
        }
        let rows = div()
            .id("sheet-grid-rows")
            .overflow_y_scroll()
            .track_scroll(&self.rows_scroll)
            .flex_1()
            .min_h_0()
            .children((0..open.grid.rows.len()).map(|row| {
                // The heading row names the columns instead; an empty place
                // keeps each row at its index for scrolling to it.
                if Some(row) == heading {
                    div()
                } else {
                    self.row(row, &looks, cx)
                }
            }));
        let table = div()
            .id("sheet-grid-horizontal")
            .debug_selector(|| "sheet-grid".into())
            // Every press ends an earlier drag, even one whose release never
            // arrived (outside the window); a cell's own press starts anew.
            .capture_any_mouse_down(cx.listener(|s, _, _, _| s.dragging = false))
            .on_mouse_down_out(cx.listener(|s, _, _, _| s.dragging = false))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.dragging = false),
            )
            .flex_1()
            .min_h_0()
            .bg(c.raised)
            .scrolls_x()
            .track_scroll(&self.columns_scroll)
            .child(
                div()
                    .w(px(least))
                    .min_w(gpui::relative(1.0))
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(rows),
            );
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            // The pill lies over the grid only, so the foot, however many
            // lines it wraps to, is never under it.
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(table)
                    .child(ui::edge_thumb(self.rows_scroll.clone()))
                    .children(self.range_pill(open, cx)),
            )
            .child(self.page_controls(cx))
            .into_any_element()
    }

    /// Over the foot of the grid while more than one cell is selected and the
    /// chat is closed: the range, Copy, Ask, and a button that selects
    /// nothing.
    fn range_pill(&self, open: &Open, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let range = self.selection.is_some_and(|s| s.anchor != s.end);
        if !range || self.conversation.read(cx).panel_is_open() {
            return None;
        }
        let cells = self.cells(open)?;
        let (t, c) = (tokens(), colors());
        let button = |id: &'static str, icon: &str, words: &'static str| {
            ui::text(
                div()
                    .id(id)
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s6))
                    .h(px(t.size.reader_control))
                    .px(px(t.space.s10))
                    .rounded(px(t.radius.tab))
                    .bg(ui::wash(false))
                    .hover(|el| el.bg(ui::wash(true)))
                    .text_color(c.text)
                    .whitespace_nowrap()
                    .cursor_pointer(),
                &t.text.body,
            )
            .font_weight(gpui::FontWeight::MEDIUM)
            .child(ui::icon(icon, t.size.icon - 1.0, c.text_2))
            .child(words)
        };
        let clear = div()
            .id("sheet-range-clear")
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(t.size.reader_control))
            .rounded(px(t.radius.icon_button))
            .cursor_pointer()
            .hover(|el| el.bg(ui::wash(false)))
            .role(gpui::accesskit::Role::Button)
            .aria_label("Clear the selection")
            .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Clear the selection")).into())
            .child(ui::icon("x", t.size.icon, c.muted))
            .on_click(cx.listener(|s, _, window, cx| {
                window.focus(&s.focus, cx);
                s.clear_selection(cx);
            }));
        let pill = ui::menu()
            .debug_selector(|| "sheet-range".into())
            .flex_row()
            .items_center()
            .min_w(px(0.0))
            .max_w_full()
            .h(px(t.size.sheet_range))
            .py_0()
            .pl(px(t.space.s14))
            .pr(px(t.space.s6))
            .gap(px(t.space.s6))
            .occlude()
            .child(
                ui::text(
                    div()
                        .min_w_0()
                        .mr(px(t.space.s8))
                        .overflow_hidden()
                        .text_ellipsis()
                        .font_family(t.font.mono.clone())
                        .text_color(c.text)
                        .whitespace_nowrap(),
                    &t.text.status,
                )
                .child(cells),
            )
            .child(
                button("sheet-range-copy", "copy", "Copy").on_click(cx.listener(
                    |s, _, window, cx| {
                        window.focus(&s.focus, cx);
                        s.copy(cx);
                    },
                )),
            )
            .child(
                button("sheet-range-ask", "message-square", "Ask").on_click(cx.listener(
                    |s, _, window, cx| {
                        s.conversation
                            .update(cx, |conversation, cx| conversation.open_panel(window, cx));
                    },
                )),
            )
            .child(clear);
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(t.space.s16))
                .flex()
                .justify_center()
                .child(pill),
        )
    }

    fn row(&self, row: usize, looks: &[Look], cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let Some(open) = &self.open else {
            return div();
        };
        let r = &open.grid.rows[row];
        let changes = self.compared.of(open);
        let moved = changes.is_some_and(|changes| changes.moved(&r.row_id));
        let selected_row = self
            .selection
            .is_some_and(|selection| selection.bounds().0.contains(&row));
        let one = self
            .selection
            .is_some_and(|selection| selection.anchor == selection.end);
        // A row's first line sits where its number does.
        let inset = (t.size.sheet_row - t.space.s20) / 2.0;
        // Cells stretch to the tallest one, so a range's tint, the one-cell
        // ring and a click cover the whole row.
        let mut line = div()
            .flex()
            .border_b(px(t.size.hairline))
            .border_color(c.line_strong)
            .hover(|el| el.bg(colors().raised_hover))
            .when(one && selected_row, |el| el.bg(ui::wash(true)))
            .child(
                ui::text(
                    div()
                        .id(SharedString::from(format!("sheet-row-{row}")))
                        .relative()
                        .w(px(t.size.sheet_number))
                        .flex_shrink_0()
                        .flex()
                        .items_start()
                        .justify_end()
                        .pr(px(t.space.s10))
                        .font_family(t.font.mono.clone())
                        .text_color(if selected_row { c.text } else { c.faint }),
                    &t.text.key,
                )
                .font_weight(gpui::FontWeight::NORMAL)
                .cursor_pointer()
                .child(
                    div()
                        .h(px(t.size.sheet_row))
                        .flex()
                        .items_center()
                        .child(r.index.to_string()),
                )
                .when(moved, |el| {
                    el.child(change_mark())
                        .tooltip(change_tip("Moved since you read it".into()))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, event: &MouseDownEvent, window, cx| {
                        s.select_line(false, row, event.modifiers.shift, cx);
                        window.focus(&s.focus, cx);
                    }),
                ),
            );
        for (column, col) in open.grid.columns.iter().enumerate() {
            let look = &looks[column];
            // The workbook's first column names its rows, on any page.
            let first = col.index == 1;
            let cell = open.grid.cell(&r.row_id, &col.column_id);
            let display: String = cell
                .map_or("", |c| c.display.as_str())
                .chars()
                .take(200)
                .map(|ch| match ch {
                    '\n' => '↵',
                    '\t' => '⇥',
                    ch if ch.is_control() => ' ',
                    ch => ch,
                })
                .collect();
            let number = cell.is_some_and(|c| matches!(c.value, Value::Number(_)));
            let error = cell.is_some_and(|c| matches!(c.value, Value::Error(_)));
            let selected = self.selection.is_some_and(|s| s.contains(row, column));
            let was = changes.and_then(|changes| changes.was(&r.row_id, &col.column_id));
            let before = was.map(|was| {
                if was.is_empty() {
                    "Empty before".to_owned()
                } else {
                    format!("Before: {}", was.chars().take(200).collect::<String>())
                }
            });
            let value = if display.is_empty() {
                div()
            } else if number && !first {
                ui::text(
                    div()
                        .font_family(t.font.mono.clone())
                        .line_height(px(t.space.s20))
                        .text_color(c.text),
                    &t.text.status,
                )
                .child(display)
            } else if look.pill {
                ui::text(
                    div()
                        .flex()
                        .items_center()
                        .h(px(t.size.sheet_pill))
                        .px(px(t.space.s8))
                        .rounded(px(t.radius.icon_button))
                        .bg(ui::wash(false))
                        .whitespace_nowrap()
                        .text_color(c.text_2),
                    &t.text.status,
                )
                .child(display)
            } else {
                // The first column names the row; sentences are quieter.
                let style = if first {
                    &t.text.row_selected
                } else {
                    &t.text.row
                };
                ui::text(
                    div()
                        .min_w_0()
                        .line_height(px(t.space.s20))
                        // A value cut at three lines ends in an ellipsis.
                        .line_clamp(3)
                        .text_ellipsis()
                        .text_color(if error {
                            c.attention_text
                        } else if !first && look.width.is_none() {
                            c.text_2
                        } else {
                            c.text
                        }),
                    style,
                )
                .child(display)
            };
            line = line.child(
                sized(div(), look)
                    .id(SharedString::from(format!("sheet-cell-{row}-{column}")))
                    .min_h(px(t.size.sheet_row))
                    .flex()
                    .items_start()
                    .py(px(inset))
                    .px(px(t.space.s12))
                    .overflow_hidden()
                    .cursor_pointer()
                    .when(number && !first, |el| el.justify_end())
                    .when(selected && !one, |el| el.bg(c.accent_soft))
                    .relative()
                    .child(value)
                    .when_some(before, |el, before| {
                        el.child(change_mark()).tooltip(change_tip(before))
                    })
                    // Drawn over the cell, so the ring moves nothing.
                    .when(selected && one, |el| {
                        el.child(
                            div()
                                .absolute()
                                .inset_0()
                                .border(px(t.size.focus_ring))
                                .border_color(c.accent),
                        )
                    })
                    // Press to select, Shift to extend, drag over cells for a
                    // range; a double-click copies the cell's value.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, event: &MouseDownEvent, window, cx| {
                            if event.click_count == 2 {
                                s.copy_cell(row, column, cx);
                            } else {
                                s.dragging = s.select(row, column, event.modifiers.shift, cx);
                            }
                            window.focus(&s.focus, cx);
                        }),
                    )
                    .on_mouse_move(cx.listener(move |s, event: &MouseMoveEvent, _, cx| {
                        let moved = s.selection.is_some_and(|s| s.end != (row, column));
                        if s.dragging && event.pressed_button == Some(MouseButton::Left) && moved {
                            s.select(row, column, true, cx);
                        }
                    })),
            );
        }
        line
    }

    /// Under the grid: the workbook's tabs and, when the tab is larger than
    /// its page, which rows and columns show and the arrows to the rows and
    /// columns before and after them.
    pub(super) fn page_controls(&self, cx: &mut Context<Self>) -> gpui::Div {
        let Some(open) = &self.open else {
            return div();
        };
        let (t, c) = (tokens(), colors());
        let row = open.query.row_offset;
        let col = open.query.column_offset;
        let next_row = open.grid.next_row_offset;
        let next_col = col + open.grid.columns.len();
        let more_columns = next_col < open.grid.total_columns;
        let previous_row = open.pages.rows.last().copied().unwrap_or(0);
        let previous_col = open.pages.columns.last().copied().unwrap_or(0);
        let paged = !self.whole_tab();
        // Tabs that do not fit scroll sideways rather than hide; keep a minimum
        // basis so pagination wraps onto a second line before crushing the tabs.
        let mut tabs = div()
            .id("sheet-tabs")
            .debug_selector(|| "sheet-tabs".into())
            .flex()
            .flex_grow(1.)
            .flex_basis(px(t.size.toolbar_title))
            .min_w_0()
            .gap(px(t.space.s4))
            .overflow_x_scroll();
        for tab in &open.record.tabs {
            let id = tab.tab_id.clone();
            let on = id == open.grid.tab_id;
            tabs = tabs.child(
                ui::text(
                    div()
                        .id(SharedString::from(format!("sheet-tab-{id}")))
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .h(px(t.size.reader_control))
                        .px(px(t.space.s10))
                        .rounded(px(t.radius.tab))
                        .cursor_pointer()
                        .whitespace_nowrap(),
                    &t.text.body,
                )
                .text_color(if on { c.text } else { c.text_2 })
                .when(on, |el| {
                    el.bg(ui::wash(true)).font_weight(gpui::FontWeight::MEDIUM)
                })
                // Registered when on too, so a tab turned off while unhovered
                // keeps no stale hover.
                .hover(move |el| el.bg(ui::wash(on)))
                .child(tab.name.clone())
                // Another tab of this revision found changed when it was read.
                .when(!on && self.compared.changed(open, &id), |el| {
                    el.gap(px(t.space.s6)).child(ui::dot(c.accent))
                })
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(open) = &s.open {
                        s.open_record(open.record.clone(), Some(id.clone()), 0, 0, cx);
                    }
                })),
            );
        }
        let paging = ui::toolbar_end()
            .debug_selector(|| "sheet-paging".into())
            .min_w_0()
            .gap(px(t.space.s4))
            .when(self.copied.1, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(t.space.s4))
                        .text_color(c.text)
                        .child(ui::icon("check", t.size.icon - 1.0, c.accent))
                        .child("Copied"),
                )
            })
            .when(paged, |el| {
                el.child(
                    ui::text(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .font_family(t.font.mono.clone())
                            .text_color(c.muted),
                        &t.text.key,
                    )
                    .font_weight(gpui::FontWeight::NORMAL)
                    .child(paging_label(open)),
                )
            })
            .when(row > 0, |el| {
                el.child(
                    ui::action("sheet-rows-prev", "chevron-left", "Earlier rows").on_click(
                        cx.listener(move |s, _, _, cx| s.navigate(previous_row, col, cx)),
                    ),
                )
            })
            .when_some(next_row, |el, next| {
                el.child(
                    ui::action("sheet-rows-next", "chevron-right", "More rows")
                        .on_click(cx.listener(move |s, _, _, cx| s.navigate(next, col, cx))),
                )
            })
            // Columns page only when the tab has more than one page of them.
            .when(col > 0, |el| {
                el.child(
                    ui::action("sheet-cols-prev", "chevron-left", "Earlier columns").on_click(
                        cx.listener(move |s, _, _, cx| s.navigate(row, previous_col, cx)),
                    ),
                )
            })
            .when(more_columns, |el| {
                el.child(
                    ui::action("sheet-cols-next", "chevron-right", "More columns")
                        .on_click(cx.listener(move |s, _, _, cx| s.navigate(row, next_col, cx))),
                )
            });
        ui::text(
            div()
                .flex()
                .flex_wrap()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s4))
                .min_h(px(t.size.sheet_tabs))
                .px(px(t.space.s12))
                .py(px(t.space.s6))
                .overflow_hidden()
                .bg(c.surface)
                .border_t(px(t.size.hairline))
                .border_color(c.line_strong),
            &t.text.status,
        )
        .child(tabs)
        .child(paging)
    }
    fn navigate(&mut self, row: usize, col: usize, cx: &mut Context<Self>) {
        if let Some(open) = &self.open {
            self.open_record(
                open.record.clone(),
                Some(open.grid.tab_id.clone()),
                row,
                col,
                cx,
            );
        }
    }
    pub(super) fn copy(&mut self, cx: &mut Context<Self>) {
        self.copy_cells(self.selection, cx);
    }
    /// Copy every cell shown of the tab being read, whatever is selected.
    pub(super) fn copy_tab(&mut self, cx: &mut Context<Self>) {
        self.copy_cells(None, cx);
    }
    /// Whether the cells shown are the whole tab, not a page of it.
    pub(super) fn whole_tab(&self) -> bool {
        self.open.as_ref().is_some_and(|open| {
            open.query.row_offset == 0
                && open.grid.next_row_offset.is_none()
                && open.query.column_offset == 0
                && open.grid.columns.len() >= open.grid.total_columns
        })
    }
    /// Copy the `selection`, or else every cell shown.
    fn copy_cells(&mut self, selection: Option<Selection>, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let Some(selection) =
            copy_selection(selection, open.grid.rows.len(), open.grid.columns.len())
        else {
            self.notice = Some("There are no displayed cells to copy.".into());
            cx.notify();
            return;
        };
        let text = tsv(selection, |r, c| {
            let row = &open.grid.rows[r].row_id;
            let col = &open.grid.columns[c].column_id;
            let cell = open.grid.cell(row, col);
            clipboard_value(
                cell.map(|c| c.display.as_str()).unwrap_or_default(),
                cell.is_some_and(|c| matches!(c.value, Value::Text(_))),
            )
        });
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.flash_copied(cx);
    }
    /// A double-click copies one cell's displayed value, as Cmd+C copies it.
    fn copy_cell(&mut self, row: usize, column: usize, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let (Some(r), Some(c)) = (open.grid.rows.get(row), open.grid.columns.get(column)) else {
            return;
        };
        let cell = open.grid.cell(&r.row_id, &c.column_id);
        let value = clipboard_value(
            cell.map(|c| c.display.as_str()).unwrap_or_default(),
            cell.is_some_and(|c| matches!(c.value, Value::Text(_))),
        );
        cx.write_to_clipboard(ClipboardItem::new_string(value));
        self.flash_copied(cx);
    }
}
/// The selected cells as tab-separated rows, one line per row.
fn tsv(selection: Selection, value: impl Fn(usize, usize) -> String) -> String {
    let (rows, columns) = selection.bounds();
    rows.map(|r| {
        columns
            .clone()
            .map(|c| value(r, c))
            .collect::<Vec<_>>()
            .join("\t")
    })
    .collect::<Vec<_>>()
    .join("\n")
}
fn copy_selection(selection: Option<Selection>, rows: usize, columns: usize) -> Option<Selection> {
    if rows == 0 || columns == 0 {
        return None;
    }
    selection.or(Some(Selection {
        anchor: (0, 0),
        end: (rows - 1, columns - 1),
    }))
}

fn quote(s: &str) -> String {
    if s.is_empty() || s.contains(['\t', '\n', '\r', '"']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.into()
    }
}

// Keep text results literal when pasted into a spreadsheet, including formula
// results whose calculated type is text. Numeric results retain their type.
fn clipboard_value(display: &str, text: bool) -> String {
    if text && display.trim_start().starts_with(['=', '+', '-', '@']) {
        quote(&format!("'{display}"))
    } else {
        quote(display)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_of_short_values_is_as_wide_as_its_widest_value_or_name_within_bounds() {
        let t = tokens();
        assert_eq!(short_width(8.0, 0.0), t.size.sheet_column, "never narrower");
        assert_eq!(short_width(400.0, 0.0), t.size.sheet_short, "never wider");
        assert!(
            short_width(100.0, 0.0) >= 100.0 + 2.0 * t.space.s12,
            "room for its padding"
        );
        assert!(
            short_width(10.0, 100.0) > short_width(10.0, 0.0),
            "a long name widens it"
        );
    }

    /// In a wide font as in a narrow one, a word has the room it is drawn in.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_value_is_measured_in_the_font_that_draws_it() {
        use std::sync::Arc;
        let text = Arc::new(gpui::TextSystem::new(Arc::new(
            gpui_apple::AppleTextSystem::new(),
        )));
        let window = gpui::WindowTextSystem::new(text.clone());
        let style = &tokens().text.row_selected;
        let [narrow, wide] = ["Helvetica", "Verdana"].map(|family| {
            let run = gpui::TextRun {
                len: "Documents".len(),
                font: gpui::Font {
                    weight: style.weight(),
                    ..gpui::font(family)
                },
                ..Default::default()
            };
            let line = window.shape_line("Documents".into(), style.size(), &[run], None);
            let width = Measure::new(&text, family, style, style).width("Documents");
            let drawn = f32::from(line.width);
            assert!((width - drawn).abs() < 1.0, "{family}: {width} for {drawn}");
            width
        });
        assert!(wide > narrow + 5.0, "{wide} beside {narrow}");
    }

    #[test]
    fn arrows_step_over_the_heading_row_and_stop_at_the_ends() {
        assert_eq!(step(1, true, 5, Some(0)), 1, "up from the first row stays");
        assert_eq!(step(1, false, 5, Some(2)), 3, "down steps over the heading");
        assert_eq!(step(3, true, 5, Some(2)), 1, "up steps over it too");
        assert_eq!(step(4, false, 5, None), 4, "down from the last row stays");
    }
}
