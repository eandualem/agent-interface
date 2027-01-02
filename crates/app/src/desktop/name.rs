//! Native name, filter and multiline feedback input, including composition.
//! A multiline field is one line while empty and grows with what is written,
//! up to a share of the window or the room what holds it gives, past which
//! its lines scroll.

use std::ops::Range;

use gpui::accesskit::{Node, Role, TextDirection, TextPosition, TextSelection};
use gpui::{
    Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, EventEmitter,
    FocusHandle, MouseButton, Pixels, Point, ShapedLine, Subscription, TextRun, UTF16Selection,
    Window, canvas, div, fill, point, prelude::*, px, size,
};
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};
use unicode_segmentation::UnicodeSegmentation;

pub(super) enum NameEvent {
    Save,
    Cancel,
    Changed(String),
}

/// Images pasted into a field that takes them: the clipboard's contents,
/// image data or image files, for its owner to attach.
pub(super) struct PastedImages(pub ClipboardItem);

/// Whether `item` holds an image, or only files that look like images.
fn holds_images(item: &ClipboardItem) -> bool {
    use gpui::ClipboardEntry;
    if let Some(paths) = item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(paths) => Some(paths),
        _ => None,
    }) {
        return !paths.paths().is_empty()
            && paths.paths().iter().all(|path| {
                // What the app decodes, by the decoder's own names, and HEIC,
                // which it names as unsupported when added.
                path.extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| {
                        image::ImageFormat::from_extension(extension)
                            .is_some_and(|format| format.reading_enabled())
                            || matches!(extension.to_ascii_lowercase().as_str(), "heic" | "heif")
                    })
            });
    }
    item.entries()
        .iter()
        .any(|entry| matches!(entry, ClipboardEntry::Image(_)))
}

/// Editable text with a selection and an input method's marked range,
/// shared by the one-line fields here and the theme editor.
#[derive(Default)]
pub(super) struct Text {
    pub(super) value: String,
    pub(super) anchor: usize,
    pub(super) cursor: usize,
    pub(super) marked: Option<Range<usize>>,
    search: bool,
    /// Line breaks and tabs are text.
    pub(super) feedback: bool,
    /// A chat message: Enter sends and Shift+Enter starts a new line.
    chat: bool,
    /// A tab that is pasted stays, though there is only one line.
    tabs: bool,
}

/// What Enter does in a field.
#[derive(Debug, PartialEq)]
enum Enter {
    Send,
    Newline,
}

/// A multiline field's line height, as a multiple of its font size.
const LINE: f32 = 1.5;

/// Caret position for byte `index` across wrapped lines of height `line_height`.
pub(super) fn wrapped_position(
    lines: &[gpui::WrappedLine],
    line_height: Pixels,
    index: usize,
) -> Option<Point<Pixels>> {
    let mut start = 0;
    let mut y = px(0.);
    for line in lines {
        if index <= start + line.len() {
            return line
                .position_for_index(index - start, line_height)
                .map(|at| at + point(px(0.), y));
        }
        start += line.len() + 1;
        y += line.size(line_height).height;
    }
    None
}

/// What Enter with `mods` does in `text`: a one-line field sends on plain
/// Enter; multiline text sends on Cmd+Enter (Ctrl+Enter off macOS) and starts
/// a line on Enter, except a chat message, which sends on Enter and starts a
/// line on Shift+Enter.
fn enter(text: &Text, mods: gpui::Modifiers) -> Option<Enter> {
    let command = super::shortcuts::command_modifier(mods);
    let plain = !mods.platform && !mods.control && !mods.alt;
    if (text.feedback && command && !mods.alt) || (text.chat && plain && !mods.shift) {
        Some(Enter::Send)
    } else if text.feedback && plain {
        Some(Enter::Newline)
    } else if plain && !mods.shift {
        Some(Enter::Send)
    } else {
        None
    }
}

impl Text {
    /// Multiline text, the caret at its start.
    pub(super) fn multiline(value: &str) -> Self {
        Self {
            value: value.to_owned(),
            feedback: true,
            ..Self::default()
        }
    }

    pub(super) fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    pub(super) fn utf16(&self, range: Range<usize>) -> Range<usize> {
        self.value[..range.start].encode_utf16().count()
            ..self.value[..range.end].encode_utf16().count()
    }

    pub(super) fn bytes(&self, range: Range<usize>) -> Range<usize> {
        from_utf16(&self.value, range.start)..from_utf16(&self.value, range.end)
    }

    /// The text as one accessible run, with the selection's anchor and caret
    /// as character indices into it, so dictation finds an editable field.
    pub(super) fn accessible_run(&self) -> (Node, usize, usize) {
        let mut run = Node::new(Role::TextRun);
        run.set_value(self.value.clone());
        run.set_character_lengths(
            self.value
                .chars()
                .map(|ch| ch.len_utf8() as u8)
                .collect::<Vec<_>>(),
        );
        run.set_text_direction(TextDirection::LeftToRight);
        let index = |byte: usize| self.value[..byte].chars().count();
        (run, index(self.anchor), index(self.cursor))
    }

    pub(super) fn replace(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        marked: bool,
    ) -> Range<usize> {
        let range = range
            .map(|range| self.bytes(range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection());
        let inserted: String = text
            .chars()
            .filter(|ch| {
                ((!ch.is_control())
                    || (self.feedback && matches!(ch, '\n' | '\t'))
                    || (self.tabs && *ch == '\t'))
                    && (!self.search
                        || *ch == ' '
                        || !matches!(
                            ch.general_category_group(),
                            GeneralCategoryGroup::Other | GeneralCategoryGroup::Separator
                        ))
            })
            .collect();
        let end = range.start + inserted.len();
        self.value.replace_range(range.clone(), &inserted);
        self.cursor = if marked { end } else { self.snap(end) };
        self.anchor = self.cursor;
        self.marked = (marked && end > range.start).then_some(range.start..end);
        range.start..end
    }

    pub(super) fn compose(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
    ) {
        let inserted = self.replace(range, text, true);
        if let Some(selection) = selection {
            let value = &self.value[inserted.clone()];
            self.anchor = inserted.start + from_utf16(value, selection.start);
            self.cursor = inserted.start + from_utf16(value, selection.end);
        }
    }

    /// The one line as it is drawn, byte for byte: a tab has no sign of its own, and is
    /// as long as a space.
    fn drawn(&self) -> String {
        self.value.replace('\t', " ")
    }

    pub(super) fn snap(&self, offset: usize) -> usize {
        self.value
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .find(|i| *i >= offset)
            .unwrap_or(self.value.len())
    }

    pub(super) fn boundary(&self, right: bool) -> usize {
        if right {
            self.value
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .find(|i| *i > self.cursor)
                .unwrap_or(self.value.len())
        } else {
            self.value
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .rev()
                .find(|i| *i < self.cursor)
                .unwrap_or(0)
        }
    }
}

fn from_utf16(text: &str, offset: usize) -> usize {
    let mut units = 0;
    for (byte, ch) in text.char_indices() {
        if units >= offset {
            return byte;
        }
        units += ch.len_utf16();
    }
    text.len()
}

pub(super) struct NameField {
    text: Text,
    pub focus: FocusHandle,
    line: Option<ShapedLine>,
    feedback_lines: Vec<gpui::WrappedLine>,
    feedback_text: String,
    line_height: Pixels,
    bounds: Option<Bounds<Pixels>>,
    scroll: Pixels,
    /// The caret, length and size a multiline field's lines last scrolled
    /// to: the wheel scrolls them freely until one changes.
    followed: Option<(usize, usize, gpui::Size<Pixels>)>,
    dragging: bool,
    cancel_on_blur: bool,
    read_only: bool,
    /// Drawn without its own frame, inside a caller's field frame.
    bare: bool,
    /// No caret while empty: the caller draws its own cursor then.
    blank_caret_hidden: bool,
    /// A paste of images goes to the owner as [`PastedImages`].
    takes_images: bool,
    /// A multiline field that takes the height its parent gives it.
    fills: bool,
    /// The width a growing field last measured its lines at, and whether
    /// they took more than one line there.
    measured: Option<Pixels>,
    wraps: bool,
    _blur: Subscription,
}

impl EventEmitter<NameEvent> for NameField {}
impl EventEmitter<PastedImages> for NameField {}

impl NameField {
    pub fn new(value: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let blur = cx.on_blur(&focus, window, |field, _, cx| {
            if field.cancel_on_blur {
                cx.emit(NameEvent::Cancel);
            }
        });
        window.focus(&focus, cx);
        Self {
            text: Text {
                value: value.into(),
                cursor: value.len(),
                ..Text::default()
            },
            focus,
            line: None,
            feedback_lines: Vec::new(),
            feedback_text: String::new(),
            line_height: px(20.),
            bounds: None,
            scroll: px(0.),
            followed: None,
            dragging: false,
            cancel_on_blur: true,
            read_only: false,
            bare: false,
            blank_caret_hidden: false,
            takes_images: false,
            fills: false,
            measured: None,
            wraps: false,
            _blur: blur,
        }
    }

    /// A focused inline rename with a frame supplied by its row.
    pub fn inline(value: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = Self::new(value, window, cx);
        field.bare = true;
        field
    }

    pub fn search(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = Self::new("", window, cx);
        field.text.search = true;
        field.cancel_on_blur = false;
        field
    }

    /// A search field that waits for a click or an explicit focus, for panes
    /// that are built before they are chosen.
    pub fn filter(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let previous = window.focused(cx);
        let field = Self::search(window, cx);
        match previous {
            Some(previous) => window.focus(&previous, cx),
            None => window.blur(cx),
        }
        field
    }

    /// A one-line field drawn without a frame, for a caller's own field frame,
    /// that keeps the current keyboard focus.
    pub fn bare(value: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = Self::filter(window, cx);
        field.text.search = false;
        field.bare = true;
        field.set_value(value, cx);
        field
    }

    /// The same field with no caret while empty, where the caller draws a
    /// cursor of its own.
    pub fn without_blank_caret(mut self) -> Self {
        self.blank_caret_hidden = true;
        self
    }

    /// The same field drawn without its frame, inside one of the caller's.
    pub fn without_frame(mut self) -> Self {
        self.bare = true;
        self
    }

    /// Keep edits open when focus moves to another control (such as a paired
    /// field or Apply button), while still emitting [`NameEvent::Cancel`] on Escape.
    pub fn without_cancel_on_blur(mut self) -> Self {
        self.cancel_on_blur = false;
        self
    }

    /// A filter drawn without a frame, for a caller's own search frame.
    pub fn bare_filter(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = Self::filter(window, cx);
        field.bare = true;
        field
    }

    /// Keep a tab that is pasted, for words that are looked for in code.
    pub fn keep_tabs(&mut self) {
        self.text.tabs = true;
    }

    /// Select the whole text, so typing replaces it.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.text.anchor = 0;
        self.text.cursor = self.text.value.len();
        cx.notify();
    }

    /// A multiline feedback field that keeps the current keyboard focus. It
    /// is one line while empty and grows with its lines.
    pub fn feedback(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = Self::filter(window, cx);
        field.text.search = false;
        field.text.feedback = true;
        field
    }

    /// Make the field multiline, where Enter starts a new line, or one line,
    /// where Enter sends: for a field that serves a one-line form and a note.
    pub fn set_multiline(&mut self, multiline: bool, cx: &mut Context<Self>) {
        self.text.feedback = multiline;
        cx.notify();
    }

    /// The same multiline field taking all the height its parent gives it.
    pub fn filling(mut self) -> Self {
        self.fills = true;
        self
    }

    /// A chat message field: [`Self::feedback`], where Enter sends and
    /// Shift+Enter starts a new line.
    pub fn chat(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = Self::feedback(window, cx);
        field.text.chat = true;
        field
    }

    /// Replace the text with `text`, the caret at its end, and announce it.
    pub fn set_value(&mut self, text: &str, cx: &mut Context<Self>) {
        self.text.value = text.to_owned();
        self.text.anchor = text.len();
        self.text.cursor = text.len();
        self.text.marked = None;
        // Another text: its caret is followed even at the same length.
        self.followed = None;
        cx.emit(NameEvent::Changed(self.text.value.clone()));
        cx.notify();
    }

    /// Put `text` where the caret is, over what is selected, as a paste does.
    pub fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        self.text.replace(None, text, false);
        // Shown at the caret even when the length came out the same.
        self.followed = None;
        cx.emit(NameEvent::Changed(self.text.value.clone()));
        cx.notify();
    }

    /// Put `with` in place of the first `text` in the field, the caret and
    /// any text being composed kept where they were around it, and announce
    /// it; whether `text` was there.
    pub fn replace_first(&mut self, text: &str, with: &str, cx: &mut Context<Self>) -> bool {
        let Some(start) = self.text.value.find(text).filter(|_| !text.is_empty()) else {
            return false;
        };
        let end = start + text.len();
        let at = |offset: usize| match offset {
            offset if offset >= end => offset - text.len() + with.len(),
            offset if offset > start => start + with.len(),
            offset => offset,
        };
        self.text.value.replace_range(start..end, with);
        self.text.anchor = at(self.text.anchor);
        self.text.cursor = at(self.text.cursor);
        self.text.marked = self
            .text
            .marked
            .take()
            .map(|marked| at(marked.start)..at(marked.end))
            .filter(|marked| !marked.is_empty());
        self.followed = None;
        cx.emit(NameEvent::Changed(self.text.value.clone()));
        cx.notify();
        true
    }

    /// The text a paste replaces: what is being composed, else the
    /// selection.
    pub fn selected(&self) -> &str {
        &self.text.value[self.replaced()]
    }

    /// The character before where a paste goes.
    pub fn before_caret(&self) -> Option<char> {
        self.text.value[..self.replaced().start].chars().next_back()
    }

    fn replaced(&self) -> Range<usize> {
        self.text
            .marked
            .clone()
            .unwrap_or_else(|| self.text.selection())
    }

    /// Whether a paste of images goes to the owner instead of the text.
    pub fn take_images(&mut self, takes: bool) {
        self.takes_images = takes;
    }

    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// Empty the field without announcing a change.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.text.value.clear();
        self.text.anchor = 0;
        self.text.cursor = 0;
        self.text.marked = None;
        cx.notify();
    }

    pub fn composing(&self) -> bool {
        self.text.marked.is_some()
    }

    /// Byte range of the input method's current marked text, if composing.
    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.text.marked.clone()
    }

    pub fn value(&self) -> &str {
        &self.text.value
    }

    /// Whether a growing field's text takes more than one line.
    pub fn wraps(&self) -> bool {
        self.wraps
    }

    /// One line's height in a multiline field, as last laid out.
    pub fn line_height(&self) -> Pixels {
        self.line_height
    }

    /// Draw the field, and what holds it, again on the next frame: a change
    /// asked for while drawing is dropped.
    fn again(window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            let _ = field.update(cx, |_, cx| cx.notify());
        });
    }

    /// A multiline field that does not fill its parent.
    fn grows(&self) -> bool {
        self.text.feedback && !self.fills
    }

    /// The height a growing field asks for: its lines at the width it was
    /// last drawn, from one line to `writing_most` of the window's height,
    /// and that one line, the least it gives up to what holds it.
    fn grown(&mut self, window: &mut Window) -> (Pixels, Pixels) {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = font_size * LINE;
        self.measured = self.bounds.map(|bounds| bounds.size.width);
        // The lines painted last, where neither the text nor its size
        // changed since: a caret moved or a wheel turned shapes nothing.
        let painted = self.feedback_text == self.text.value && self.line_height == line;
        let tall = match self.measured.filter(|_| !self.text.value.is_empty()) {
            Some(_) if painted => self.feedback_height(),
            Some(width) => window
                .text_system()
                .shape_text(
                    self.text.value.clone().into(),
                    font_size,
                    &[TextRun {
                        len: self.text.value.len(),
                        font: style.font(),
                        color: style.color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    Some(width - px(2.)),
                    None,
                )
                .map_or(line, |lines| {
                    lines
                        .iter()
                        .fold(px(0.), |sum, shaped| sum + shaped.size(line).height)
                }),
            // Not drawn yet: a line for each line break.
            None => line * (self.text.value.matches('\n').count() + 1) as f32,
        };
        self.wraps = tall > line;
        let most = window.viewport_size().height * super::design::tokens().size.writing_most;
        (tall.min(most).max(line), line)
    }

    fn hit(&self, position: Point<Pixels>) -> usize {
        if self.text.feedback {
            let Some(bounds) = self
                .bounds
                .filter(|_| self.feedback_text == self.text.value)
            else {
                return self.text.cursor;
            };
            let mut point = position - bounds.origin + gpui::point(px(0.), self.scroll);
            let mut start = 0;
            for line in &self.feedback_lines {
                let height = line.size(self.line_height).height;
                if point.y < height {
                    let byte = line
                        .closest_index_for_position(point, self.line_height)
                        .unwrap_or_else(|byte| byte);
                    return self.text.snap(start + byte);
                }
                start += line.len() + 1;
                point.y -= height;
            }
            return self.text.value.len();
        }
        match (&self.line, self.bounds) {
            (Some(line), Some(bounds)) if *line.text == self.text.drawn() => self
                .text
                .snap(line.closest_index_for_x(position.x - bounds.left() + self.scroll)),
            _ => self.text.cursor,
        }
    }

    fn key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The platform input method owns navigation and confirmation while composing.
        if self.text.marked.is_some() {
            return;
        }
        let key = &event.keystroke;
        let mods = key.modifiers;
        let command = super::shortcuts::command_modifier(mods);
        // Read-only text can still be selected whole and copied.
        if self.read_only && !(command && matches!(key.key.as_str(), "a" | "c")) {
            return;
        }
        let before = self.text.value.clone();
        let range = self.text.selection();
        match key.key.as_str() {
            // Held on from what it closed before, it closes nothing more.
            "escape" if super::held::is_held(event) => {}
            "escape" => cx.emit(NameEvent::Cancel),
            "enter" => match enter(&self.text, mods) {
                // Held on from the screen before, it is no word to send what stands here.
                Some(Enter::Send) if super::held::is_held(event) => {}
                Some(Enter::Send) => cx.emit(NameEvent::Save),
                Some(Enter::Newline) => {
                    self.text.replace(None, "\n", false);
                }
                None => return,
            },
            "u" if mods.control && !mods.alt && !mods.platform => {
                self.text.anchor = 0;
                self.text.cursor = self.text.value.len();
                self.text.replace(None, "", false);
            }
            "a" if command => {
                self.text.anchor = 0;
                self.text.cursor = self.text.value.len();
            }
            "c" | "x" if command => {
                if !range.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.text.value[range].into()));
                    if key.key == "x" {
                        self.text.replace(None, "", false);
                    }
                }
            }
            "v" if command => match cx.read_from_clipboard() {
                Some(item) if self.takes_images && holds_images(&item) => {
                    cx.emit(PastedImages(item))
                }
                Some(item) => {
                    if let Some(text) = item.text() {
                        self.text.replace(None, &text, false);
                    }
                }
                None => {}
            },
            "left" | "right" | "home" | "end" if !mods.alt && !mods.control && !mods.platform => {
                self.text.cursor = match key.key.as_str() {
                    "home" => 0,
                    "end" => self.text.value.len(),
                    "left" if !mods.shift && !range.is_empty() => range.start,
                    "right" if !mods.shift && !range.is_empty() => range.end,
                    _ => self.text.boundary(key.key == "right"),
                };
                if !mods.shift {
                    self.text.anchor = self.text.cursor;
                }
            }
            "up" | "down" if self.text.feedback && !mods.alt && !mods.control && !mods.platform => {
                if let (Some(at), Some(bounds)) =
                    (self.feedback_position(self.text.cursor), self.bounds)
                {
                    let direction = if key.key == "up" { -1. } else { 1. };
                    self.text.cursor = self.hit(
                        bounds.origin
                            + at
                            + point(px(0.), self.line_height * direction - self.scroll),
                    );
                    if !mods.shift {
                        self.text.anchor = self.text.cursor;
                    }
                }
            }
            "backspace" | "delete" if !mods.alt && !mods.control && !mods.platform => {
                if range.is_empty() {
                    self.text.anchor = self.text.boundary(key.key == "delete");
                }
                self.text.replace(None, "", false);
            }
            _ => return,
        }
        if self.text.value != before {
            cx.emit(NameEvent::Changed(self.text.value.clone()));
        }
        // A key that moves the caret shows it, even where it already was.
        self.followed = None;
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.text.feedback {
            self.paint_feedback(bounds, window, cx);
            return;
        }
        let style = window.text_style();
        let run = TextRun {
            len: self.text.value.len(),
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(
            self.text.drawn().into(),
            style.font_size.to_pixels(window.rem_size()),
            &[run],
            None,
        );
        let caret = line.x_for_index(self.text.cursor);
        let caret_width = px(super::design::tokens().size.caret);
        let width = (bounds.size.width - caret_width * 2.0).max(caret_width);
        // No room is left behind the text while some of it is out of sight before it, as
        // after a moment in which the field was narrow.
        let furthest = line.width - width;
        self.scroll = self
            .scroll
            .min(caret)
            .max(caret - width)
            .min(furthest)
            .max(px(0.));
        let origin = point(bounds.left() - self.scroll, bounds.top());
        let range = self.text.selection();
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            if !range.is_empty() {
                window.paint_quad(fill(
                    Bounds::from_corners(
                        point(origin.x + line.x_for_index(range.start), bounds.top()),
                        point(origin.x + line.x_for_index(range.end), bounds.bottom()),
                    ),
                    super::design::colors().accent_soft,
                ));
            }
            let _ = line.paint(
                origin,
                bounds.size.height,
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            );
            if let Some(marked) = &self.text.marked {
                window.paint_quad(fill(
                    Bounds::from_corners(
                        point(
                            origin.x + line.x_for_index(marked.start),
                            bounds.bottom() - caret_width,
                        ),
                        point(origin.x + line.x_for_index(marked.end), bounds.bottom()),
                    ),
                    super::design::colors().accent,
                ));
            }
            let blank = self.text.value.is_empty() && self.text.marked.is_none();
            if range.is_empty()
                && self.focus.is_focused(window)
                && !(blank && self.blank_caret_hidden)
            {
                // In a caller's frame the field is taller than its text: the
                // caret is the text line's height, centred as the line is.
                let tall = if self.bare {
                    window.line_height().min(bounds.size.height)
                } else {
                    bounds.size.height
                };
                window.paint_quad(fill(
                    Bounds::new(
                        point(
                            origin.x + caret,
                            bounds.top() + (bounds.size.height - tall) / 2.0,
                        ),
                        size(caret_width, tall),
                    ),
                    super::design::colors().accent,
                ));
            }
        });
        self.line = Some(line);
        self.bounds = Some(bounds);
    }

    fn feedback_position(&self, index: usize) -> Option<Point<Pixels>> {
        if self.feedback_text != self.text.value {
            return None;
        }
        wrapped_position(&self.feedback_lines, self.line_height, index)
    }

    /// How tall a multiline field's lines are, as last laid out.
    fn feedback_height(&self) -> Pixels {
        self.feedback_lines
            .iter()
            .map(|line| line.size(self.line_height).height)
            .fold(px(0.), |sum, height| sum + height)
    }

    /// Where a multiline field's lines stand in it, once drawn: how far they
    /// are scrolled, how much of them shows and how tall they are, so what
    /// holds the field can show where a person is in them.
    pub fn scrolled(&self) -> Option<(f32, f32, f32)> {
        let shown = self.bounds?.size.height;
        let one = px(1.);
        Some((self.scroll / one, shown / one, self.feedback_height() / one))
    }

    /// The wheel scrolls a multiline field's lines that do not fit, with no
    /// bar; one whose lines fit leaves it to what is around it.
    fn scroll_wheel(&mut self, event: &gpui::ScrollWheelEvent, cx: &mut Context<Self>) {
        let Some(bounds) = self.bounds else {
            return;
        };
        let most = self.feedback_height() - bounds.size.height;
        if most <= px(0.) {
            return;
        }
        let by = event.delta.pixel_delta(self.line_height).y;
        let scroll = (self.scroll - by).clamp(px(0.), most);
        // At its end, the wheel goes on to what is around it.
        if scroll != self.scroll {
            self.scroll = scroll;
            cx.notify();
            cx.stop_propagation();
        }
    }

    fn paint_feedback(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        self.line_height = font_size * LINE;
        let selected = self.text.selection();
        let mut boundaries = vec![0, self.text.value.len(), selected.start, selected.end];
        if let Some(marked) = &self.text.marked {
            boundaries.extend([marked.start, marked.end]);
        }
        boundaries.sort_unstable();
        boundaries.dedup();
        let runs: Vec<_> = boundaries
            .windows(2)
            .map(|span| TextRun {
                len: span[1] - span[0],
                font: style.font(),
                color: style.color,
                background_color: selected
                    .contains(&span[0])
                    .then_some(super::design::colors().accent_soft.into()),
                underline: self
                    .text
                    .marked
                    .as_ref()
                    .filter(|range| range.contains(&span[0]))
                    .map(|_| gpui::UnderlineStyle {
                        thickness: px(1.),
                        color: Some(super::design::colors().accent.into()),
                        wavy: false,
                    }),
                strikethrough: None,
            })
            .collect();
        let Ok(lines) = window.text_system().shape_text(
            self.text.value.clone().into(),
            font_size,
            &runs,
            Some(bounds.size.width - px(2.)),
            None,
        ) else {
            return;
        };
        // Grown for another width: grow again.
        if self.grows() && !self.text.value.is_empty() && self.measured != Some(bounds.size.width) {
            Self::again(window, cx);
        }
        self.feedback_lines = lines.into_vec();
        self.feedback_text.clone_from(&self.text.value);
        let caret = self.feedback_position(self.text.cursor).unwrap_or_default();
        let shown = (self.text.cursor, self.text.value.len(), bounds.size);
        if self.followed != Some(shown) {
            self.followed = Some(shown);
            self.scroll = self
                .scroll
                .min(caret.y)
                .max(caret.y + self.line_height - bounds.size.height);
        }
        self.scroll = self
            .scroll
            .min(self.feedback_height() - bounds.size.height)
            .max(px(0.));
        let mut origin = bounds.origin - point(px(0.), self.scroll);
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for line in &self.feedback_lines {
                let _ = line.paint_background(
                    origin,
                    self.line_height,
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                );
                let _ = line.paint(
                    origin,
                    self.line_height,
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                );
                origin.y += line.size(self.line_height).height;
            }
            if selected.is_empty() && self.focus.is_focused(window) {
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + caret - point(px(0.), self.scroll),
                        size(px(1.), self.line_height),
                    ),
                    super::design::colors().accent,
                ));
            }
        });
        self.bounds = Some(bounds);
    }
}

impl EntityInputHandler for NameField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.text.bytes(range);
        *actual = Some(self.text.utf16(range.clone()));
        Some(self.text.value[range].into())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.text.utf16(self.text.selection()),
            reversed: self.text.cursor < self.text.anchor,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.text.marked.clone().map(|range| self.text.utf16(range))
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.text.marked = None;
        self.text.anchor = self.text.snap(self.text.anchor);
        self.text.cursor = self.text.snap(self.text.cursor);
        if self.text.feedback {
            cx.emit(NameEvent::Changed(self.text.value.clone()));
        }
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        self.text.replace(range, text, false);
        // What is typed is shown, even at the same caret and length.
        self.followed = None;
        cx.emit(NameEvent::Changed(self.text.value.clone()));
        cx.notify();
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        self.text.compose(range, text, selection);
        self.followed = None;
        cx.emit(NameEvent::Changed(self.text.value.clone()));
        cx.notify();
    }
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.text.feedback {
            let range = self.text.bytes(range);
            let at = self.feedback_position(range.start)?;
            return Some(Bounds::new(
                bounds.origin + at - point(px(0.), self.scroll),
                size(px(1.), self.line_height),
            ));
        }
        let line = self.line.as_ref()?;
        if *line.text != self.text.drawn() {
            return None;
        }
        let range = self.text.bytes(range);
        Some(Bounds::from_corners(
            point(
                bounds.left() - self.scroll + line.x_for_index(range.start),
                bounds.top(),
            ),
            point(
                bounds.left() - self.scroll + line.x_for_index(range.end),
                bounds.bottom(),
            ),
        ))
    }
    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.bounds?;
        Some(self.text.value[..self.hit(point)].encode_utf16().count())
    }
}

impl Render for NameField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        // A name is edited in place, one cell high in the selection's colors,
        // as the source's inline editor is; the chooser's filter keeps a frame.
        let search = self.text.search;
        let feedback = self.text.feedback;
        let wrapped = self.wraps;
        let grown = self.grows().then(|| self.grown(window));
        // What holds it may lay it out otherwise once it wraps.
        if self.wraps != wrapped {
            Self::again(window, cx);
        }
        div()
            .w_full()
            .min_w_0()
            .when(self.fills, |field| field.flex_1().min_h_0())
            .when(!self.fills, |field| match grown {
                // Given less room than its lines, down to one, it scrolls
                // them to the caret there.
                Some((height, line)) => field.h(height).min_h(line),
                None => field.h(px(if search || self.bare {
                    super::design::tokens().size.jump_field
                } else {
                    super::design::tokens().size.row - super::design::tokens().space.s8
                })),
            })
            .text_color(super::design::colors().text)
            // A message field sits bare inside the conversation's composer frame.
            .when(!feedback && !self.bare, |field| {
                field
                    .px(px(super::design::tokens().space.s6))
                    .rounded(px(super::design::tokens().radius.key))
                    .bg(super::design::colors().field)
                    .border(px(super::design::tokens().size.hairline))
                    .border_color(super::design::colors().accent)
            })
            .id("name-field")
            // An editable text role with its value and caret, as the terminal
            // has, so dictation tools recognise the field and paste into it.
            .role(if feedback {
                Role::MultilineTextInput
            } else {
                Role::TextInput
            })
            .aria_label(if feedback {
                "Message"
            } else if search {
                "Filter"
            } else {
                "Name"
            })
            .a11y_synthetic_children({
                let (run, anchor, caret) = self.text.accessible_run();
                let read_only = self.read_only;
                move |builder| {
                    let id = builder.synthetic_node_id(0);
                    builder.push_child(id, run);
                    let parent = builder.parent_node();
                    if read_only {
                        parent.set_read_only();
                    }
                    parent.set_text_selection(TextSelection {
                        anchor: TextPosition {
                            node: id,
                            character_index: anchor,
                        },
                        focus: TextPosition {
                            node: id,
                            character_index: caret,
                        },
                    });
                }
            })
            .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
            .when(feedback, |field| {
                field.on_scroll_wheel(
                    cx.listener(|field, event, _, cx| field.scroll_wheel(event, cx)),
                )
            })
            .track_focus(&super::components::field_focus(
                &self.focus,
                self.composing(),
            ))
            .map(|field| super::components::stop_field(field, &self.focus))
            .cursor_text()
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|field, _: &super::Copy, window, cx| {
                field.key(&super::edit_key("c"), window, cx);
            }))
            .on_action(cx.listener(|field, _: &super::SelectAll, window, cx| {
                field.key(&super::edit_key("a"), window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|field, event: &gpui::MouseDownEvent, window, cx| {
                    window.focus(&field.focus, cx);
                    field.text.cursor = field.hit(event.position);
                    if !event.modifiers.shift {
                        field.text.anchor = field.text.cursor;
                    }
                    field.dragging = true;
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let focus = entity.read(cx).focus.clone();
                        window.handle_input(
                            &focus,
                            super::zoom::input(ElementInputHandler::new(bounds, entity.clone())),
                            cx,
                        );
                        entity.update(cx, |field, cx| field.paint(bounds, window, cx));
                        let released = entity.downgrade();
                        window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, cx| {
                            if phase == gpui::DispatchPhase::Capture
                                && event.button == MouseButton::Left
                            {
                                let _ = released.update(cx, |field, _| field.dragging = false);
                            }
                        });
                        let field = entity.downgrade();
                        window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                            if phase == gpui::DispatchPhase::Capture {
                                let _ = field.update(cx, |field, cx| {
                                    if field.dragging {
                                        field.text.cursor = field.hit(event.position);
                                        cx.notify();
                                    }
                                });
                            }
                        });
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn the_wheel_scrolls_a_long_note_and_it_stays_scrolled(cx: &mut gpui::TestAppContext) {
        let (field, vcx) = cx.add_window_view(NameField::feedback);
        field.update(vcx, |field, cx| field.set_value(&"line\n".repeat(40), cx));
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        let (end, bounds) = field.read_with(vcx, |field, _| (field.scroll, field.bounds.unwrap()));
        assert!(end > px(0.), "the caret at the end is scrolled to");

        vcx.simulate_event(gpui::ScrollWheelEvent {
            position: bounds.center(),
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(60.))),
            ..Default::default()
        });
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        let (scroll, cursor) = field.read_with(vcx, |field, _| (field.scroll, field.text.cursor));
        assert_eq!(
            scroll,
            end - px(60.),
            "the wheel did not scroll, or drawing undid it"
        );
        assert_eq!(cursor, "line\n".len() * 40, "the wheel moved the caret");
    }

    /// What holds a note in a test: `width` wide, and `room` high when set.
    struct Holder {
        field: gpui::Entity<NameField>,
        width: Pixels,
        room: Option<Pixels>,
    }

    impl Render for Holder {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(self.width)
                .flex()
                .flex_col()
                .when_some(self.room, |holder, room| holder.h(room))
                .child(self.field.clone())
        }
    }

    #[gpui::test]
    fn a_note_grows_with_its_lines_to_its_limit_then_scrolls(cx: &mut gpui::TestAppContext) {
        let (holder, vcx) = cx.add_window_view(|window, cx| Holder {
            field: cx.new(|cx| NameField::feedback(window, cx)),
            width: px(600.),
            room: None,
        });
        let field = holder.read_with(vcx, |holder, _| holder.field.clone());
        // A frame drawn as the window is: the test context's own refresh
        // only queues one, and the test window runs no next-frame callbacks.
        let shown = |vcx: &mut gpui::VisualTestContext| {
            vcx.run_until_parked();
            vcx.update(|window, _| window.refresh());
            field.read_with(vcx, |field, _| {
                let height = field.bounds.unwrap().size.height;
                (
                    f32::from(height),
                    f32::from(field.line_height),
                    field.scroll,
                )
            })
        };
        let drawn = |text: &str, vcx: &mut gpui::VisualTestContext| {
            field.update(vcx, |field, cx| field.set_value(text, cx));
            shown(vcx)
        };
        let close = |a: f32, b: f32| (a - b).abs() < 1.0;
        drawn("", vcx);
        let (height, line, _) = drawn("", vcx);
        assert!(
            close(height, line),
            "an empty note is one line, not {height}"
        );
        let (height, line, scroll) = drawn("one\ntwo\nthree", vcx);
        assert!(
            close(height, line * 3.0),
            "three lines are not {height} tall"
        );
        assert_eq!(scroll, px(0.), "lines that fit scrolled");
        // One long line with no break wraps to the width it is drawn at.
        let window = vcx.update(|window, _| f32::from(window.viewport_size().height));
        let most = window * super::super::design::tokens().size.writing_most;
        let (wide, line, _) = drawn(&"word ".repeat(60), vcx);
        assert!(wide > line * 1.5, "a long line did not wrap: {wide}");
        assert!(wide + line < most, "the long line already fills {most}");
        assert!(field.read_with(vcx, |field, _| field.wraps()));
        // Narrower with nothing typed, it settles on the frame after.
        holder.update(vcx, |holder, cx| {
            holder.width = px(300.);
            cx.notify();
        });
        shown(vcx);
        let (narrow, line, _) = shown(vcx);
        assert!(
            narrow > wide + line / 2.0,
            "narrower, the line still takes {narrow}, as at {wide}"
        );
        let (height, _, scroll) = drawn(&"line\n".repeat(200), vcx);
        assert!(
            close(height, most),
            "a long note is {height} tall, not {most}"
        );
        assert!(scroll > px(0.), "the caret at its end is not scrolled to");
        // Given less room than that, it takes the room and still scrolls.
        holder.update(vcx, |holder, cx| {
            holder.room = Some(px(100.));
            cx.notify();
        });
        let (height, _, scroll) = shown(vcx);
        assert!(close(height, 100.), "in 100 of room the note is {height}");
        assert!(scroll > px(0.), "in less room the caret is not scrolled to");
        holder.update(vcx, |holder, cx| {
            holder.room = None;
            cx.notify();
        });
        let (height, line, _) = drawn("", vcx);
        assert!(close(height, line), "an emptied note did not shrink back");
    }

    #[test]
    fn editing_preserves_unicode_boundaries_without_truncating_single_line_text() {
        let mut text = Text {
            value: "A😀e\u{301}Z".into(),
            cursor: 8,
            ..Text::default()
        };
        assert_eq!(text.boundary(false), 5);
        assert_eq!(text.bytes(1..3), 1..5);
        text.anchor = 1;
        text.cursor = 5;
        text.replace(None, "語", true);
        assert_eq!(text.value, "A語e\u{301}Z");
        text.replace(None, "日本", false);
        assert_eq!(text.value, "A日本e\u{301}Z");
        assert!(text.marked.is_none());
        text.anchor = 0;
        text.cursor = text.value.len();
        text.replace(None, &"😀".repeat(90), false);
        assert_eq!(text.value.chars().count(), 90);
        assert_eq!(text.cursor, 360);
        text.anchor = 0;
        text.cursor = 4;
        text.replace(None, "ab", false);
        assert!(text.value.starts_with("ab😀"));
        assert_eq!(text.value.chars().count(), 91);
        text.search = true;
        text.anchor = 0;
        text.cursor = text.value.len();
        text.replace(None, &"query".repeat(20), false);
        assert_eq!(
            text.value.chars().count(),
            100,
            "search fields keep long queries intact"
        );
        text.anchor = 0;
        text.cursor = text.value.len();
        text.replace(None, " Straße\u{a0}\u{200b} ", false);
        assert_eq!(text.value, " Straße ");
    }

    #[test]
    fn multiline_and_chat_fields_enforce_enter_and_control_filtering() {
        let plain = gpui::Modifiers::none();
        let shift = gpui::Modifiers {
            shift: true,
            ..gpui::Modifiers::none()
        };
        let command = if cfg!(target_os = "macos") {
            gpui::Modifiers {
                platform: true,
                ..gpui::Modifiers::none()
            }
        } else {
            gpui::Modifiers {
                control: true,
                ..gpui::Modifiers::none()
            }
        };
        let command_alt = gpui::Modifiers {
            alt: true,
            ..command
        };

        let mut single = Text::default();
        assert_eq!(enter(&single, plain), Some(Enter::Send));
        assert_eq!(enter(&single, shift), None);
        assert_eq!(enter(&single, command), None);

        // Single-line strips control characters while keeping long drafts intact.
        let long_single = format!("  {}\n\t\r\x07  ", "a".repeat(2500));
        single.replace(None, &long_single, false);
        assert_eq!(single.value, format!("  {}  ", "a".repeat(2500)));

        let mut multi = Text::multiline("first");
        assert_eq!(enter(&multi, plain), Some(Enter::Newline));
        assert_eq!(enter(&multi, shift), Some(Enter::Newline));
        assert_eq!(enter(&multi, command), Some(Enter::Send));
        assert_eq!(enter(&multi, command_alt), None);

        // Multiline keeps newlines and tabs and strips other control characters.
        let long = format!("\n\t{}\r\x07", "x".repeat(100));
        multi.cursor = multi.value.len();
        multi.anchor = multi.cursor;
        multi.replace(None, &long, false);
        assert_eq!(multi.value, format!("first\n\t{}", "x".repeat(100)));

        let chat = Text {
            feedback: true,
            chat: true,
            ..Text::default()
        };
        assert_eq!(enter(&chat, plain), Some(Enter::Send));
        assert_eq!(enter(&chat, shift), Some(Enter::Newline));
        assert_eq!(enter(&chat, command), Some(Enter::Send));
    }

    #[test]
    fn utf16_selection_accessible_run_ime_compose_and_image_paste_paths_stay_accurate() {
        let mut text = Text {
            value: "A😀e\u{301}語".into(),
            anchor: 5,
            cursor: 1,
            ..Text::default()
        };
        // Reversed selection normalizes min..max and round-trips UTF-16 <-> bytes across surrogates.
        assert_eq!(text.selection(), 1..5);
        assert_eq!(text.utf16(1..5), 1..3);
        assert_eq!(text.bytes(0..99), 0..text.value.len());

        // Accessible run maps anchor and cursor to character indices.
        text.anchor = 5;
        text.cursor = 8;
        let (_, anchor_idx, cursor_idx) = text.accessible_run();
        assert_eq!((anchor_idx, cursor_idx), (2, 4));

        // IME compose marks inserted text and applies its UTF-16 sub-selection.
        text.compose(Some(1..3), "a😀b", Some(Range { start: 3, end: 1 }));
        assert_eq!(text.value, "Aa😀be\u{301}語");
        assert_eq!(text.marked, Some(1..7));
        assert_eq!((text.anchor, text.cursor), (6, 2));
        assert_eq!(text.selection(), 2..6);

        // holds_images accepts only all-image external paths (including HEIC/HEIF).
        let image_paths = ClipboardItem::new_string(String::new());
        assert!(!holds_images(&image_paths));
        let only_images = ClipboardItem {
            entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                vec![
                    std::path::PathBuf::from("/tmp/a.png"),
                    std::path::PathBuf::from("/tmp/b.HEIC"),
                ]
                .into(),
            ))],
        };
        assert!(holds_images(&only_images));
        let mixed_paths = ClipboardItem {
            entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                vec![
                    std::path::PathBuf::from("/tmp/a.png"),
                    std::path::PathBuf::from("/tmp/notes.txt"),
                ]
                .into(),
            ))],
        };
        assert!(!holds_images(&mixed_paths));
    }

    #[gpui::test]
    fn a_line_scrolls_back_as_soon_as_there_is_room(cx: &mut gpui::TestAppContext) {
        let (holder, vcx) = cx.add_window_view(|window, cx| Holder {
            field: cx.new(|cx| NameField::search(window, cx)),
            width: px(600.),
            room: None,
        });
        let field = holder.read_with(vcx, |holder, _| holder.field.clone());
        let scrolled = |width: f32, vcx: &mut gpui::VisualTestContext| {
            holder.update(vcx, |holder, cx| {
                holder.width = px(width);
                cx.notify();
            });
            vcx.run_until_parked();
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
            field.read_with(vcx, |field, _| field.scroll)
        };
        field.update(vcx, |field, cx| field.set_value("words to look for", cx));
        assert_eq!(scrolled(600., vcx), px(0.));
        let narrow = scrolled(60., vcx);
        assert!(narrow > px(0.), "the caret is not scrolled to");
        // Some of the text is still out of sight, and no more than has to be.
        let wider = scrolled(90., vcx);
        assert!(
            px(0.) < wider && wider < narrow,
            "{wider:?} after {narrow:?}"
        );
        assert_eq!(scrolled(600., vcx), px(0.), "the text has room");
    }

    #[gpui::test]
    fn a_click_finds_its_place_beside_a_tab(cx: &mut gpui::TestAppContext) {
        let (field, vcx) = cx.add_window_view(|window, cx| {
            let mut field = NameField::new("", window, cx);
            field.keep_tabs();
            field.text.replace(None, "name\tvalue\n", false);
            field
        });
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.run_until_parked();
        field.read_with(vcx, |field, _| {
            assert_eq!(field.text.value, "name\tvalue");
            let line = field.line.as_ref().unwrap();
            let origin = field.bounds.unwrap().origin;
            for byte in [0, 2, 5, 10] {
                let at = origin + point(line.x_for_index(byte) - field.scroll, px(1.));
                assert_eq!(field.hit(at), byte);
            }
        });
    }

    #[gpui::test]
    fn read_only_name_field_blocks_edits_but_copies(cx: &mut gpui::TestAppContext) {
        let window = cx.add_window(|window, cx| {
            let mut field = NameField::feedback(window, cx);
            field.set_value("hello\nworld", cx);
            field.set_read_only(true);
            field
        });
        let field = window.root(cx).unwrap();
        let events = std::rc::Rc::new(std::cell::RefCell::new(0usize));
        let counted = events.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(&field, move |_, event: &NameEvent, _| {
                if matches!(event, NameEvent::Changed(_)) {
                    *counted.borrow_mut() += 1;
                }
            })
        });

        window
            .update(cx, |field, window, cx| {
                // Read-only blocks direct input handler mutations and key events.
                field.replace_text_in_range(None, "blocked", window, cx);
                field.replace_and_mark_text_in_range(None, "ime", None, window, cx);
                field.key(
                    &gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("backspace").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
                assert_eq!(field.value(), "hello\nworld");
                assert!(!field.composing());

                // Its text can still be selected whole and copied.
                field.key(&super::super::edit_key("a"), window, cx);
                field.key(&super::super::edit_key("c"), window, cx);
                assert_eq!(
                    cx.read_from_clipboard()
                        .and_then(|item| item.text())
                        .as_deref(),
                    Some("hello\nworld")
                );
                field.key(&super::super::edit_key("x"), window, cx);
                assert_eq!(field.value(), "hello\nworld");

                // Unlocking permits IME composition and unmark_text emits Changed for multiline fields.
                // The caret goes to the end first: typing now would replace
                // what Select All chose.
                field.set_read_only(false);
                field.key(
                    &gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("end").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
                field.replace_and_mark_text_in_range(None, "!", None, window, cx);
                assert!(field.composing());
                assert_eq!(field.value(), "hello\nworld!");
                field.unmark_text(window, cx);
                assert!(!field.composing());
            })
            .unwrap();
        assert_eq!(*events.borrow(), 2);
    }
}
