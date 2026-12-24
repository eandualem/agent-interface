//! Shared native selection for rendered documents and their source text.

use std::{cell::RefCell, ops::Range, rc::Rc};

use agent_interface_code_text::colour::Class;
use gpui::{
    Bounds, ClipboardItem, Context, HighlightStyle, Pixels, Point, StyledText, TextLayout, canvas,
    div, prelude::*,
};
use unicode_segmentation::UnicodeSegmentation;

use super::{
    ViewPane,
    markdown::{Link, Mark},
    reading,
};
use crate::desktop::design::colors;

/// A view whose rendered text can be selected and copied.
pub(super) trait Selectable: 'static {
    fn selection(&self) -> &RefCell<Selection>;
}

impl Selectable for ViewPane {
    fn selection(&self) -> &RefCell<Selection> {
        &self.selection
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Position {
    part: usize,
    byte: usize,
}

/// What one block of selectable text says.
pub(super) struct Words {
    text: String,
    /// All clickable labels; only links marked `copy_url` expand on copy.
    links: Vec<Link>,
}

impl Words {
    /// `text` without links, as [`row_text`] shows it: for a list too long
    /// to draw every row to learn its [`words`].
    pub(super) fn plain(text: &str) -> Rc<Self> {
        Rc::new(Self {
            text: text.to_owned(),
            links: Vec::new(),
        })
    }
}

struct Part {
    words: Rc<Words>,
    layout: TextLayout,
    /// Where it was painted; none for text out of sight, which is selected
    /// only by what is around it.
    bounds: Option<Bounds<Pixels>>,
}

#[derive(Default)]
pub(super) struct Selection {
    parts: Vec<Part>,
    next: usize,
    anchor: Option<Position>,
    cursor: Option<Position>,
    dragging: bool,
    /// Only a press on selectable row text can suppress the row click.
    row_press: bool,
    invalidated: bool,
    /// A link pressed and not yet released; it opens on release unless the
    /// press became a selection.
    pressed_link: Option<String>,
    /// The text of a long list, counted by [`Self::hold`].
    long: Option<Long>,
}

/// The text of a long list among the parts.
struct Long {
    first: usize,
    count: usize,
    /// Which text it is: another number, other text.
    made: u64,
    /// Those drawn since it was last held.
    drawn: Vec<usize>,
}

impl Selection {
    pub fn begin(&mut self) {
        self.next = 0;
        self.invalidated = false;
    }

    pub fn finish(&mut self) -> bool {
        if self.next != self.parts.len() {
            self.clear();
            self.parts.truncate(self.next);
        }
        self.invalidated
    }

    /// The selectable text last drawn, in order.
    #[cfg(test)]
    pub(super) fn texts(&self) -> Vec<String> {
        self.parts
            .iter()
            .map(|part| part.words.text.clone())
            .collect()
    }

    /// Where the text at `part` was painted, if it was.
    #[cfg(test)]
    pub(super) fn painted_at(&self, part: usize) -> Option<Bounds<Pixels>> {
        self.parts.get(part)?.bounds
    }

    /// How many of its texts were painted.
    #[cfg(test)]
    pub(super) fn painted(&self) -> usize {
        self.parts
            .iter()
            .filter(|part| part.bounds.is_some())
            .count()
    }

    #[cfg(test)]
    pub(super) fn selected(&self) -> String {
        self.selected_text()
    }

    pub(super) fn has_selection(&self) -> bool {
        self.anchor != self.cursor
    }

    /// An unrelated earlier selection must not disable a click on row padding.
    pub(super) fn dragged(&self, event: &gpui::ClickEvent) -> bool {
        self.row_press && self.has_selection() && matches!(event, gpui::ClickEvent::Mouse(_))
    }

    pub(super) fn clear(&mut self) {
        self.invalidated |= self.anchor.is_some() || self.cursor.is_some();
        self.anchor = None;
        self.cursor = None;
        self.dragging = false;
        // A link whose text went opens nothing on release.
        self.pressed_link = None;
    }

    /// Drop cached rendered blocks and selection state.
    pub(super) fn forget(&mut self) {
        *self = Self::default();
    }

    fn register(&mut self, text: &str, links: &[Link]) -> usize {
        let words = self
            .parts
            .get(self.next)
            .map(|part| &part.words)
            .filter(|words| words.text == text && words.links == links)
            .map_or_else(
                || {
                    Rc::new(Words {
                        text: text.into(),
                        links: links.to_vec(),
                    })
                },
                Rc::clone,
            );
        self.add(&words)
    }

    /// The next part, not painted yet. Other words than it had clear the
    /// selection.
    fn add(&mut self, words: &Rc<Words>) -> usize {
        let index = self.next;
        if !self.put(words) {
            self.clear();
        }
        index
    }

    /// Take `words` as the next part, not painted yet. Whether it had them.
    fn put(&mut self, words: &Rc<Words>) -> bool {
        let index = self.next;
        self.next += 1;
        if let Some(long) = &mut self.long
            && (long.first..long.first + long.count).contains(&index)
        {
            long.drawn.push(index);
        }
        let known = self
            .parts
            .get(index)
            .is_some_and(|part| Rc::ptr_eq(&part.words, words) || part.words.text == words.text);
        match self.parts.get_mut(index) {
            Some(part) => {
                part.words = Rc::clone(words);
                part.bounds = None;
            }
            None => self.parts.push(Part {
                words: Rc::clone(words),
                layout: TextLayout::default(),
                bounds: None,
            }),
        }
        known
    }

    /// Count text among the parts that may be drawn later, by a list that
    /// draws only the rows in sight. Returns the place of its first part,
    /// where [`Self::resume`] starts when it is drawn.
    pub(super) fn reserve(&mut self, words: &[Rc<Words>]) -> usize {
        let first = self.next;
        for words in words {
            self.add(words);
        }
        first
    }

    /// [`Self::reserve`] for a list too long to go through at every draw: it
    /// takes the time of what was drawn, while `words` only grew at their end
    /// since the last draw. With other words `made` must be another number.
    /// A selection within the words it had stays when more come after them.
    pub(super) fn hold(&mut self, words: &[Rc<Words>], made: u64) -> usize {
        let first = self.next;
        let kept = self.long.take().filter(|long| {
            long.made == made
                && long.first == first
                && long.count <= words.len()
                && first + long.count <= self.parts.len()
        });
        let (known, mut drawn) = match kept {
            Some(long) => (long.count, long.drawn),
            None => (0, Vec::new()),
        };
        for index in drawn.drain(..) {
            self.parts[index].bounds = None;
        }
        self.next = first + known;
        let mut same = true;
        for words in &words[known..] {
            same &= self.put(words);
        }
        let selected = self.anchor.max(self.cursor);
        if !same && selected.is_some_and(|last| last.part >= first + known) {
            self.clear();
        }
        self.long = Some(Long {
            first,
            count: words.len(),
            made,
            drawn,
        });
        first
    }

    /// Before drawing text counted by [`Self::reserve`] or [`Self::hold`].
    pub(super) fn resume(&mut self, first: usize) {
        self.next = first;
    }

    fn range(&self, index: usize) -> Range<usize> {
        let Some((anchor, cursor)) = self.anchor.zip(self.cursor) else {
            return 0..0;
        };
        let (start, end) = (anchor.min(cursor), anchor.max(cursor));
        if index < start.part || index > end.part {
            return 0..0;
        }
        let length = self.parts[index].words.text.len();
        let start = if index == start.part { start.byte } else { 0 };
        let end = if index == end.part { end.byte } else { length };
        start.min(length)..end.min(length)
    }

    fn selected_text(&self) -> String {
        self.parts
            .iter()
            .enumerate()
            .filter_map(|(index, part)| {
                let range = self.range(index);
                (!range.is_empty()).then(|| copied(&part.words, range))
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// The link at `position`, if a label is there.
    fn link_at(&self, position: Position) -> Option<String> {
        self.parts[position.part]
            .words
            .links
            .iter()
            .find(|link| link.range.contains(&position.byte))
            .map(|link| link.url.clone())
    }

    /// TextLayout reports UTF-8 byte offsets. Snap to a whole grapheme before
    /// slicing, including combining marks and multi-codepoint emoji.
    fn hit(&self, index: usize, point: Point<Pixels>) -> Position {
        let part = &self.parts[index];
        let byte = part
            .layout
            .index_for_position(point)
            .unwrap_or_else(|byte| byte);
        let byte = part
            .words
            .text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain(std::iter::once(part.words.text.len()))
            .take_while(|i| *i <= byte)
            .last()
            .unwrap_or(0);
        Position { part: index, byte }
    }

    fn press(&mut self, position: Position, shift: bool, clicks: usize) {
        self.cursor = Some(position);
        if !shift || self.anchor.is_none() {
            self.anchor = Some(position);
        }
        if clicks >= 3 {
            // A triple click selects the whole paragraph, item or cell.
            self.anchor = Some(Position {
                byte: 0,
                ..position
            });
            self.cursor = Some(Position {
                byte: self.parts[position.part].words.text.len(),
                ..position
            });
        } else if clicks == 2 {
            let text = &self.parts[position.part].words.text;
            if let Some((start, word)) = text
                .split_word_bound_indices()
                .find(|(start, word)| (*start..*start + word.len()).contains(&position.byte))
            {
                self.anchor = Some(Position {
                    byte: start,
                    ..position
                });
                self.cursor = Some(Position {
                    byte: start + word.len(),
                    ..position
                });
            }
        }
        self.dragging = true;
    }

    /// Press at `point` beside the text, such as between paragraphs or on a
    /// list marker: as on the nearest text.
    fn press_near(&mut self, point: Point<Pixels>, shift: bool, clicks: usize) -> bool {
        let Some(index) = self.nearest(point) else {
            return false;
        };
        self.press(self.hit(index, point), shift, clicks);
        true
    }

    fn motion(&mut self, point: Point<Pixels>) -> bool {
        if !self.dragging {
            return false;
        }
        let Some(index) = self.nearest(point) else {
            return false;
        };
        let cursor = self.hit(index, point);
        if self.cursor == Some(cursor) {
            return false;
        }
        self.cursor = Some(cursor);
        true
    }

    /// The nearest rendered block, so dragging can cross paragraphs, headings
    /// and code blocks without losing the original anchor.
    fn nearest(&self, point: Point<Pixels>) -> Option<usize> {
        self.parts
            .iter()
            .enumerate()
            .filter_map(|(index, part)| {
                let bounds = part.bounds?;
                let dy = if point.y < bounds.top() {
                    bounds.top() - point.y
                } else if point.y > bounds.bottom() {
                    point.y - bounds.bottom()
                } else {
                    gpui::px(0.)
                };
                let dx = if point.x < bounds.left() {
                    bounds.left() - point.x
                } else if point.x > bounds.right() {
                    point.x - bounds.right()
                } else {
                    gpui::px(0.)
                };
                Some((index, f32::from(dx).powi(2) + f32::from(dy).powi(2)))
            })
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
            .map(|(index, _)| index)
    }

    pub fn key<V: 'static>(&mut self, key: &gpui::Keystroke, cx: &mut Context<V>) -> bool {
        let mods = key.modifiers;
        let command = if cfg!(target_os = "macos") {
            mods.platform && !mods.control
        } else {
            mods.control && !mods.platform
        };
        if !command || mods.alt || mods.function || mods.shift || self.parts.is_empty() {
            return false;
        }
        match key.key.as_str() {
            "a" => {
                self.select_all();
                cx.notify();
            }
            "c" => self.copy(cx),
            _ => return false,
        }
        true
    }

    /// Select every block shown.
    pub fn select_all(&mut self) {
        let Some(last) = self.parts.len().checked_sub(1) else {
            return;
        };
        self.anchor = Some(Position { part: 0, byte: 0 });
        self.cursor = Some(Position {
            part: last,
            byte: self.parts[last].words.text.len(),
        });
    }

    /// Put the selected text on the clipboard, if any is selected.
    pub fn copy(&self, cx: &mut gpui::App) {
        let text = self.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }
}

/// The selected text, expanding abbreviated addresses and retaining authored labels.
fn copied(words: &Words, range: Range<usize>) -> String {
    let mut text = String::new();
    let mut at = range.start;
    for Link {
        range: label,
        url,
        copy_url,
    } in &words.links
    {
        if !copy_url {
            continue;
        }
        if label.end <= range.start || label.start >= range.end {
            continue;
        }
        if label.start > at {
            text.push_str(&words.text[at..label.start]);
        }
        text.push_str(url);
        at = label.end.min(range.end).max(at);
    }
    if at < range.end {
        text.push_str(&words.text[at..range.end]);
    }
    text
}

/// The selectable text `draw` draws, in order, without counting it among the
/// view's own.
pub(super) fn words<V: Selectable, E>(view: &V, draw: impl FnOnce() -> E) -> Rc<[Rc<Words>]> {
    let kept = view.selection().take();
    drop(draw());
    let drawn = view.selection().replace(kept);
    drawn.parts.into_iter().map(|part| part.words).collect()
}

/// Render again if a change later in the view invalidated earlier highlights.
pub(super) fn blocks<V: Selectable, E>(
    view: &V,
    cx: &mut Context<V>,
    mut draw: impl FnMut(&mut Context<V>) -> E,
) -> E {
    loop {
        view.selection().borrow_mut().begin();
        let content = draw(cx);
        if !view.selection().borrow_mut().finish() {
            return content;
        }
    }
}

/// One block with the existing typography and its inline styles. The caller
/// supplies its outer styles; selection adds no field chrome or editing.
pub(super) fn text<V: Selectable>(
    view: &V,
    text: &str,
    cx: &Context<V>,
) -> gpui::Stateful<gpui::Div> {
    linked(view, text, &[], &[], cx)
}

/// [`text`] with links: each label in `links` is drawn in the accent and
/// opens its address when clicked.
pub(super) fn linked<V: Selectable>(
    view: &V,
    text: &str,
    marks: &[(Range<usize>, Mark)],
    links: &[Link],
    cx: &Context<V>,
) -> gpui::Stateful<gpui::Div> {
    block(view, text, marks, links, &[], false, cx)
}

/// [`text`] in the colours of code. The spans are in order, none over another.
pub(super) fn code<V: Selectable>(
    view: &V,
    text: &str,
    spans: &[(Range<usize>, Class)],
    cx: &Context<V>,
) -> gpui::Stateful<gpui::Div> {
    block(view, text, &[], &[], spans, false, cx)
}

/// Let a click on the text reach the row. The row ignores drags.
pub(super) fn row_text<V: Selectable>(
    view: &V,
    text: &str,
    cx: &Context<V>,
) -> gpui::Stateful<gpui::Div> {
    block(view, text, &[], &[], &[], true, cx)
}

fn block<V: Selectable>(
    view: &V,
    text: &str,
    marks: &[(Range<usize>, Mark)],
    links: &[Link],
    code: &[(Range<usize>, Class)],
    in_row: bool,
    cx: &Context<V>,
) -> gpui::Stateful<gpui::Div> {
    let index = view.selection().borrow_mut().register(text, links);
    let selected = view.selection().borrow().range(index);
    let styled = if !code.is_empty() {
        let (c, selection) = (colors(), reading::look().selection);
        let style = |class: Option<Class>, selected: bool| HighlightStyle {
            color: class.map(|class| reading::colour_in(c, Some(class)).into()),
            background_color: selected.then(|| selection.into()),
            ..Default::default()
        };
        let styled = StyledText::new(text.to_owned());
        if selected.is_empty() {
            let spans = code.iter();
            styled.with_highlights(
                spans.map(|(range, class)| (range.clone(), style(Some(*class), false))),
            )
        } else {
            let spans = over_code(code, &selected).into_iter();
            styled.with_highlights(
                spans.map(|(range, class, selected)| (range, style(class, selected))),
            )
        }
    } else if marks.is_empty() && links.is_empty() && selected.is_empty() {
        StyledText::new(text.to_owned())
    } else {
        let look = reading::look();
        let highlights = highlight_spans(text.len(), marks, links, selected)
            .into_iter()
            .map(|span| {
                let mut style = HighlightStyle::default();
                for (mark, active) in MARKS.into_iter().zip(span.marks) {
                    if active {
                        mark.apply(&mut style);
                    }
                }
                if span.linked {
                    style.color = Some(look.link.into());
                }
                if span.selected {
                    // Selected text keeps its own colour over a translucent accent.
                    style.background_color = Some(look.selection.into());
                }
                (span.range, style)
            });
        StyledText::new(text.to_owned()).with_highlights(highlights)
    };
    view.selection().borrow_mut().parts[index].layout = styled.layout().clone();
    let entity = cx.entity().downgrade();
    div()
        .id(("selectable-text", index))
        .relative()
        .cursor_text()
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |view: &mut V, event: &gpui::MouseDownEvent, _, cx| {
                let mut selection = view.selection().borrow_mut();
                if index >= selection.parts.len() {
                    return;
                }
                let at = selection.hit(index, event.position);
                selection.pressed_link = (event.click_count == 1 && !event.modifiers.shift)
                    .then(|| selection.link_at(at))
                    .flatten();
                selection.press(at, event.modifiers.shift, event.click_count);
                selection.row_press = in_row;
                if !in_row || event.modifiers.shift || event.click_count > 1 {
                    cx.stop_propagation();
                }
                cx.notify();
            }),
        )
        .child(styled)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), _, cx| {
                    let _ = entity.update(cx, |view, _| {
                        if let Some(part) = view.selection().borrow_mut().parts.get_mut(index) {
                            part.bounds = Some(bounds);
                        }
                    });
                },
            )
            // Over the text: with no edge given, it would lie below it.
            .absolute()
            .inset_0(),
        )
}

const MARKS: [Mark; 4] = [Mark::Code, Mark::Strong, Mark::Emphasis, Mark::Strike];

struct HighlightSpan {
    range: Range<usize>,
    marks: [bool; 4],
    linked: bool,
    selected: bool,
}

/// Sweep each boundary once after sorting. Counts preserve nested marks of the
/// same kind without rescanning all marks and links for every resulting span.
fn highlight_spans(
    len: usize,
    marks: &[(Range<usize>, Mark)],
    links: &[Link],
    selected: Range<usize>,
) -> Vec<HighlightSpan> {
    let mut events = Vec::with_capacity(2 * (marks.len() + links.len() + 1));
    let mut add = |range: &Range<usize>, kind: usize| {
        if !range.is_empty() {
            events.push((range.start, kind, true));
            events.push((range.end, kind, false));
        }
    };
    for (range, mark) in marks {
        let kind = match mark {
            Mark::Code => 0,
            Mark::Strong => 1,
            Mark::Emphasis => 2,
            Mark::Strike => 3,
        };
        add(range, kind);
    }
    for Link { range, .. } in links {
        add(range, 4);
    }
    add(&selected, 5);
    events.sort_unstable();
    let mut active = [0usize; 6];
    let mut at = 0;
    let mut spans = Vec::with_capacity(events.len() + 1);
    let mut emit = |range, active: &[usize; 6]| {
        spans.push(HighlightSpan {
            range,
            marks: std::array::from_fn(|i| active[i] > 0),
            linked: active[4] > 0,
            selected: active[5] > 0,
        });
    };
    for (position, kind, start) in events {
        if position > at {
            emit(at..position, &active);
            at = position;
        }
        if start {
            active[kind] += 1;
        } else {
            active[kind] -= 1;
        }
    }
    if at < len {
        emit(at..len, &active);
    }
    spans
}

/// The spans of code cut where the selection starts and ends, and what is
/// selected between them: its colour, and whether it is selected. Code can have
/// thousands of spans in every frame, so they are not sorted again.
fn over_code(
    spans: &[(Range<usize>, Class)],
    selected: &Range<usize>,
) -> Vec<(Range<usize>, Option<Class>, bool)> {
    let mut out = Vec::with_capacity(spans.len() + 3);
    let mut add = |range: Range<usize>, class, selected| {
        if !range.is_empty() {
            out.push((range, class, selected));
        }
    };
    // How far the selection is laid.
    let mut at = selected.start;
    for (range, class) in spans {
        add(at..range.start.min(selected.end), None, true);
        at = at.max(range.end);
        let from = selected.start.clamp(range.start, range.end);
        let to = selected.end.clamp(range.start, range.end);
        add(range.start..from, Some(*class), false);
        add(from..to, Some(*class), true);
        add(to..range.end, Some(*class), false);
    }
    add(at..selected.end, None, true);
    out
}

/// Start a selection from a press anywhere in `element` that is not on text,
/// such as the space between paragraphs or a list marker.
pub(super) fn area<V: Selectable>(element: gpui::Div, cx: &mut Context<V>) -> gpui::Div {
    element.on_mouse_down(
        gpui::MouseButton::Left,
        cx.listener(|view: &mut V, event: &gpui::MouseDownEvent, _, cx| {
            let pressed = view.selection().borrow_mut().press_near(
                event.position,
                event.modifiers.shift,
                event.click_count,
            );
            if pressed {
                cx.notify();
            }
        }),
    )
}

/// Keep drag selection and release working beyond the initial text block.
pub(super) fn events<V: Selectable>(cx: &Context<V>) -> impl IntoElement {
    let entity = cx.entity().downgrade();
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            let pressed = entity.clone();
            window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Capture && event.button == gpui::MouseButton::Left
                {
                    let _ = pressed.update(cx, |view, _| {
                        view.selection().borrow_mut().row_press = false;
                    });
                }
            });
            let moving = entity.clone();
            window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Capture {
                    let _ = moving.update(cx, |view, cx| {
                        let mut selection = view.selection().borrow_mut();
                        if !event.dragging() {
                            selection.dragging = false;
                        } else if selection.motion(event.position) {
                            cx.notify();
                        }
                    });
                }
            });
            let released = entity.clone();
            window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Capture && event.button == gpui::MouseButton::Left
                {
                    let _ = released.update(cx, |view, cx| {
                        let mut selection = view.selection().borrow_mut();
                        selection.dragging = false;
                        // A press on a link that selected nothing opens it.
                        if let Some(url) = selection.pressed_link.take()
                            && selection.selected_text().is_empty()
                        {
                            cx.open_url(&url);
                        }
                    });
                }
            });
        },
    )
    .absolute()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_drag_started_on_row_text_suppresses_a_mouse_click() {
        let mut selection = Selection::default();
        selection.register("Open details", &[]);
        let click = gpui::ClickEvent::Mouse(Default::default());
        selection.row_press = true;
        selection.press(Position { part: 0, byte: 0 }, false, 1);
        assert!(!selection.dragged(&click));
        selection.press(Position { part: 0, byte: 4 }, true, 1);
        assert!(selection.dragged(&click));
        selection.row_press = false;
        assert!(!selection.dragged(&click));
    }

    #[test]
    fn a_selection_lies_over_the_colours_of_code() {
        // let a = 1; b
        let (key, sign, number) = (Class::Keyword, Class::Punctuation, Class::Number);
        let spans = [(0..3, key), (6..7, sign), (8..9, number), (9..10, sign)];
        assert_eq!(
            over_code(&spans, &(0..0)),
            spans
                .clone()
                .map(|(range, class)| (range, Some(class), false))
        );
        assert_eq!(
            over_code(&spans, &(1..9)),
            [
                (0..1, Some(key), false),
                (1..3, Some(key), true),
                (3..6, None, true),
                (6..7, Some(sign), true),
                (7..8, None, true),
                (8..9, Some(number), true),
                (9..10, Some(sign), false),
            ]
        );
        assert_eq!(
            over_code(&spans, &(9..12))[3..],
            [(9..10, Some(sign), true), (10..12, None, true)]
        );
    }

    #[test]
    fn selection_tracks_ranges_expands_only_copy_url_links_and_invalidates_on_content_change() {
        let mut sel = Selection::default();
        let links = vec![
            Link {
                range: 6..10,
                url: "https://example.com/docs".into(),
                copy_url: true,
            },
            Link {
                range: 15..20,
                url: "https://example.com/internal".into(),
                copy_url: false,
            },
        ];
        sel.begin();
        sel.register("Hello docs and label", &links);
        sel.register("Second paragraph here", &[]);
        sel.finish();

        // link_at finds URL inside a link range and None outside.
        assert_eq!(
            sel.link_at(Position { part: 0, byte: 7 }).as_deref(),
            Some("https://example.com/docs")
        );
        assert_eq!(sel.link_at(Position { part: 0, byte: 0 }), None);

        // Reversed multi-part selection normalizes range and expands only copy_url=true links on copy.
        sel.press(Position { part: 1, byte: 6 }, false, 1);
        sel.press(Position { part: 0, byte: 6 }, true, 1);
        assert_eq!(sel.range(0), 6..20);
        assert_eq!(sel.range(1), 0..6);
        assert_eq!(
            sel.selected_text(),
            "https://example.com/docs and label\n\nSecond"
        );

        // Double-click selects a word; triple-click selects the whole part.
        sel.press(Position { part: 1, byte: 9 }, false, 2);
        assert_eq!(sel.selected_text(), "paragraph");
        sel.press(Position { part: 1, byte: 9 }, false, 3);
        assert_eq!(sel.selected_text(), "Second paragraph here");

        // Re-registering identical text keeps selection; changing part text or count invalidates and clears it.
        sel.begin();
        sel.register("Hello docs and label", &links);
        sel.register("Second paragraph here", &[]);
        assert!(!sel.finish());
        assert_eq!(sel.selected_text(), "Second paragraph here");

        sel.begin();
        sel.register("Hello docs and label", &links);
        assert!(sel.finish());
        assert!(sel.selected_text().is_empty());

        // A long list that grew at its end keeps it; one of other text does not.
        let mut words = vec![Words::plain("One"), Words::plain("Two")];
        let mut long = Selection::default();
        for (made, more, selected) in [(1, "Three", "One\n\nTwo"), (2, "Four", "")] {
            long.begin();
            long.hold(&words, 1);
            long.finish();
            long.select_all();
            words.push(Words::plain(more));
            if made == 2 {
                words[0] = Words::plain("Another");
            }
            long.begin();
            long.hold(&words, made);
            assert_eq!(long.finish(), selected.is_empty());
            assert_eq!(long.selected_text(), selected);
        }

        // select_all spans every registered part.
        sel.begin();
        sel.register("First", &[]);
        sel.register("Last", &[]);
        sel.finish();
        sel.select_all();
        assert_eq!(sel.selected_text(), "First\n\nLast");
    }
}
