//! The shaped text of the lines in sight, kept from one frame to the next.
//!
//! Shaping is most of what a frame costs, and scrolling changes no line. So
//! each piece of a line is shaped once and then only painted. After a change
//! of the file the lines in sight are read again, but one that has the same
//! text in the same colours, on whatever line it is now, is not shaped again.
//!
//! In plain ASCII every character stands in its column. In other text the font
//! says how wide it is, so there a piece starts where those before it end, and
//! only far into a long line at an estimate. A line that a change leaves as it
//! is keeps those widths, so nobody who reads it is moved.
//!
//! Where a line is broken to fit the view, each of its screen lines is drawn as
//! if it were a line of its own: from the left, with tabs that count from there.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, hash_map::Entry},
    hash::Hash,
    ops::Range,
    rc::Rc,
    sync::Arc,
};

use agent_interface_code_text::{
    colour::{Class, Kind, Sink},
    columns::{Columns, TAB},
    diff::{self, Words as Changed},
    open::Open,
    stops::Stops,
    text::Text,
    walk::sight::Shown,
};
use gpui::{
    Font, FontWeight, Pixels, Rgba, ShapedLine, SharedString, TextRun, TextSystem, Window, px,
};

use super::{
    next::Next,
    widths::{Widths, all_add_up},
};
use crate::{
    desktop::{
        design::{Colors, Design, TextStyle, colors, tokens},
        views::code::list::format_count,
    },
    view::terminal_font,
};

/// Which of the two texts a line is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Side {
    Base,
    Current,
}

/// What stands on a screen line: some of a line, or all of it. What is kept for
/// it is found by all of these, so what was drawn for a view of another width
/// is never taken for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Stretch {
    pub(super) side: Side,
    pub(super) line: usize,
    /// The bytes of the line before it.
    pub(super) before: usize,
    /// Its bytes, in the text its line is of.
    pub(super) start: usize,
    pub(super) end: usize,
}

impl Stretch {
    pub(super) fn new(side: Side, line: usize, shown: &Shown) -> Self {
        let Range { start, end } = shown.part.bytes;
        Self {
            side,
            line,
            before: start - shown.line.start,
            start,
            end,
        }
    }
}

/// The pieces at the start of a line whose widths are found out to know where
/// the next one stands, also when they are not in sight themselves: some 340
/// wide characters or 1,000 others. They are shaped for that, unless their
/// words add up. Past them, a piece not shaped yet is as wide as estimated.
/// More of them would make each new line cost more for whoever has scrolled far
/// to the right.
pub(super) const NEAR: usize = 8;

/// What stands before the text of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Label {
    /// The number of the line, from 1.
    Number(usize),
    Added,
    Removed,
}

/// All that was shaped for one theme.
pub(super) struct Lines {
    design: &'static Design,
    colours: &'static Colors,
    font: Font,
    /// The width of a character of the text, and of a line number.
    pub(super) advance: Pixels,
    pub(super) digit: Pixels,
    /// The width of a character that is thought to take two columns.
    pub(super) wide: Pixels,
    /// The widths of single words, which stay when the file changes.
    pub(super) alone: Widths,
    /// A letter of the text, which says where all that is on its row stands.
    pub(super) letter: ShapedLine,
    /// Where the line that goes on furthest ends, of all that were in sight.
    /// It gets less only when the whole text was measured again, or the text
    /// would move sideways on the way down.
    pub(super) longest: f64,
    /// The whole text was measured again, so after the next frame `longest`
    /// counts only the lines in that one.
    pub(super) measured: bool,
    lines: Kept<Stretch, Rc<Line>>,
    /// The same lines by their text.
    same: HashMap<Box<str>, Rc<Line>>,
    /// By the number of the piece as well.
    pieces: Kept<(Stretch, usize), Rc<Piece>>,
    labels: Kept<Label, Rc<ShapedLine>>,
    /// The changed words, by the number of the change.
    changed: Kept<usize, Rc<Changed>>,
    /// The same pieces by what they show.
    shaped: HashMap<Words, Rc<Piece>>,
    /// How often something was shaped.
    #[cfg(test)]
    pub(super) shapes: usize,
    #[cfg(test)]
    pub(super) frames: usize,
    /// How far sideways the last frame was drawn.
    #[cfg(test)]
    pub(super) across: f64,
    /// The bytes that the last frame drew, by screen lines.
    #[cfg(test)]
    pub(super) drawn: Vec<Range<usize>>,
}

impl Lines {
    pub(super) fn new(window: &Window) -> Self {
        let (design, text) = (tokens(), window.text_system());
        let font = code_font(text, design);
        let wide = run("界".len(), &font, colors().text_2);
        let wide = text.shape_line("界".into(), design.text.code.size(), &[wide], None);
        let letter = run("M".len(), &font, colors().text_2);
        let letter = text.shape_line("M".into(), design.text.code.size(), &[letter], None);
        let column = advance(text, &font, &design.text.code);
        Self {
            alone: Widths::new(font.clone(), design.text.code.size(), column),
            advance: column,
            digit: advance(text, &font, &design.text.clock),
            design,
            colours: colors(),
            font,
            wide: wide.width,
            letter,
            longest: 0.0,
            measured: false,
            lines: Kept::new(),
            same: HashMap::new(),
            pieces: Kept::new(),
            labels: Kept::new(),
            changed: Kept::new(),
            shaped: HashMap::new(),
            #[cfg(test)]
            shapes: 0,
            #[cfg(test)]
            frames: 0,
            #[cfg(test)]
            across: 0.0,
            #[cfg(test)]
            drawn: Vec::new(),
        }
    }

    /// Whether the theme is still the one these were shaped for. Every theme
    /// that was in use stays where it is.
    pub(super) fn are_current(&self) -> bool {
        std::ptr::eq(self.design, tokens()) && std::ptr::eq(self.colours, colors())
    }

    /// The file has changed: read each line again before it is drawn.
    pub(super) fn forget(&mut self) {
        self.lines = Kept::new();
        self.pieces = Kept::new();
        self.changed = Kept::new();
    }

    /// Let go of what has been out of sight for long. To be called after each
    /// frame.
    pub(super) fn end_frame(&mut self) {
        #[cfg(test)]
        {
            self.frames += 1;
        }
        self.lines.end_frame();
        self.pieces.end_frame();
        self.labels.end_frame();
        self.changed.end_frame();
        self.same.retain(|_, line| Rc::strong_count(line) > 1);
        // Each piece holds one of these, so more of them are not in use.
        if self.shaped.len() > self.pieces.found.len() {
            self.shaped.retain(|_, line| Rc::strong_count(line) > 1);
        }
    }

    pub(super) fn line(&mut self, open: &Open, stretch: Stretch) -> Rc<Line> {
        self.lines.get(&stretch, || {
            let words = text(open, stretch.side).slice(stretch.start..stretch.end);
            if let Some(same) = self.same.get(&*words) {
                return same.clone();
            }
            let columns = Columns::of(&words);
            let line = Rc::new(Line::new(columns, width(self.advance), width(self.wide)));
            self.same.insert(words.into(), line.clone());
            line
        })
    }

    /// The first piece of a line that goes on past `across`, and where it
    /// starts. The last one if none does.
    pub(super) fn first(
        &mut self,
        open: &Open,
        stretch: Stretch,
        line: &Line,
        across: f64,
        window: &Window,
    ) -> (usize, f64) {
        let advance = width(self.advance);
        if line.columns.is_plain() {
            let piece = line.columns.at_column((across / advance) as usize);
            return (piece, line.columns.column(piece) as f64 * advance);
        }
        if across <= 0.0 {
            // It is shaped, so nothing is to be measured for it.
            return (0, 0.0);
        }
        let (last, mut x) = (line.columns.pieces() - 1, 0.0);
        for piece in 0..last {
            let width = self.width_of(open, (stretch, piece), line, x, window);
            if x + width > across {
                return (piece, x);
            }
            x += width;
        }
        (last, x)
    }

    /// How wide a piece of a line is that is not plain, which starts at `x` in it.
    fn width_of(
        &mut self,
        open: &Open,
        (stretch, piece): (Stretch, usize),
        line: &Line,
        x: f64,
        window: &Window,
    ) -> f64 {
        let Some(near) = line.near.get(piece) else {
            return line.widths.borrow()[piece];
        };
        if near.get() == Near::New {
            let Range { start, end } = line.columns.bytes(piece);
            let words = text(open, stretch.side).slice(stretch.start + start..stretch.start + end);
            let known = if !all_add_up(&words) {
                None
            } else if let Some((_, shaped)) = self.pieces.found.get(&(stretch, piece)) {
                // One that has just gone out of sight need not be measured.
                Some(shaped.width)
            } else {
                self.alone.of(&words, x, window.text_system())
            };
            if let Some(width) = known {
                line.widths.borrow_mut()[piece] = width;
                near.set(Near::Known);
            } else {
                near.set(Near::Shaped);
            }
        }
        if near.get() == Near::Shaped {
            // They are asked for in every frame, so they are kept with those in
            // sight, and an edit does not shape them again.
            return self.piece(open, (stretch, piece), line, x, window).width;
        }
        line.widths.borrow()[piece]
    }

    /// Where a byte of a stretch stands, both from its start.
    pub(super) fn x_of(
        &mut self,
        open: &Open,
        stretch: Stretch,
        byte: usize,
        window: &Window,
    ) -> f64 {
        let line = self.line(open, stretch);
        if line.columns.width() == 0 {
            return 0.0;
        }
        let piece = line.columns.at_byte(byte);
        let mut x = 0.0;
        if line.columns.is_plain() {
            x = line.columns.column(piece) as f64 * width(self.advance);
        } else {
            for before in 0..piece {
                x += self.width_of(open, (stretch, before), &line, x, window);
            }
        }
        let shaped = self.piece(open, (stretch, piece), &line, x, window);
        x + shaped.x_of(byte - line.columns.bytes(piece).start)
    }

    /// How wide a line is from a piece on, by the same widths that say where
    /// its pieces start. Else its end would not be where it is said to be.
    pub(super) fn rest(&self, line: &Line, piece: usize) -> f64 {
        if line.columns.is_plain() {
            let columns = line.columns.width() - line.columns.column(piece);
            return columns as f64 * width(self.advance);
        }
        line.widths.borrow()[piece..].iter().sum()
    }

    /// The byte of a stretch that a click at `x` in it puts the cursor at, from
    /// its start.
    pub(super) fn byte_at(
        &mut self,
        open: &Open,
        stretch: Stretch,
        x: f64,
        window: &Window,
    ) -> usize {
        let line = self.line(open, stretch);
        if line.columns.width() == 0 {
            return 0;
        }
        let (piece, start) = self.first(open, stretch, &line, x, window);
        let shaped = self.piece(open, (stretch, piece), &line, start, window);
        line.columns.bytes(piece).start + shaped.byte_at(x - start)
    }

    /// A piece of a line, which starts at `x` in it.
    pub(super) fn piece(
        &mut self,
        open: &Open,
        (stretch, piece): (Stretch, usize),
        line: &Line,
        x: f64,
        window: &Window,
    ) -> Rc<Piece> {
        let shaped = self.pieces.get(&(stretch, piece), || {
            let bytes = line.columns.bytes(piece);
            let past = x % (TAB as f64 * width(self.advance));
            let words = Words::of(open, stretch, bytes, past);
            match self.shaped.entry(words) {
                Entry::Occupied(same) => same.get().clone(),
                Entry::Vacant(new) => {
                    #[cfg(test)]
                    {
                        self.shapes += 1;
                    }
                    let size = self.design.text.code.size();
                    let piece = Piece::new(new.key(), &self.font, size, self.advance, window);
                    new.insert(Rc::new(piece)).clone()
                }
            }
        });
        if let Some(width) = line.widths.borrow_mut().get_mut(piece) {
            *width = shaped.width;
        }
        shaped
    }

    pub(super) fn changed(&mut self, open: &Open, change: usize) -> Rc<Changed> {
        self.changed.get(&change, || {
            let changes = open.rows().changes();
            let words = diff::words(open.base(), open.text(), &changes[change]);
            Rc::new(words)
        })
    }

    pub(super) fn label(&mut self, label: Label, window: &Window) -> Rc<ShapedLine> {
        self.labels.get(&label, || {
            #[cfg(test)]
            {
                self.shapes += 1;
            }
            let (c, t) = (self.colours, &self.design.text);
            let (text, style, colour) = match label {
                Label::Number(number) => (number.to_string(), &t.clock, c.faint),
                Label::Added => ("+".into(), &t.status, c.ok),
                Label::Removed => ("−".into(), &t.status, c.attention_text),
            };
            let run = run(text.len(), &self.font, colour);
            let line = window
                .text_system()
                .shape_line(text.into(), style.size(), &[run], None);
            Rc::new(line)
        })
    }

    /// The words on the row of a fold. There are few of them in sight, and
    /// what the last frame drew gpui does not shape again.
    pub(super) fn fold(
        &self,
        hidden: usize,
        name: Option<&str>,
        colour: Rgba,
        window: &Window,
    ) -> Vec<ShapedLine> {
        let t = &self.design.text;
        let font = self.plain(t.status.weight());
        let hidden = format!("{} hidden lines", format_count(hidden as u64));
        let mut words = vec![shape(hidden, &font, &t.status, colour, window)];
        if let Some(name) = name {
            let name = name.chars().take(NAME).collect();
            words.push(shape(name, &self.font, &t.meta, colour, window));
        }
        words
    }

    /// The words on the row that leads to the next file, as those of a fold.
    pub(super) fn next(&self, next: &Next, window: &Window) -> [ShapedLine; 2] {
        let (c, style) = (self.colours, &self.design.text.status);
        let (plain, strong) = (style.weight(), self.design.text.row_selected.weight());
        // A name can hold any character, and only a line without a break is shaped.
        let name = next.name.chars().take(NAME);
        let name = name.map(|c| if c.is_control() { ' ' } else { c }).collect();
        [
            shape("Next".into(), &self.plain(plain), style, c.muted, window),
            shape(name, &self.plain(strong), style, c.text, window),
        ]
    }

    /// The lines added and removed in the next file, as its row in the list of
    /// files shows them.
    pub(super) fn counts(&self, next: &Next, window: &Window) -> Vec<ShapedLine> {
        let (c, style) = (self.colours, &self.design.text.label);
        let mut font = self.font.clone();
        font.weight = style.weight();
        let counts = next.counts().into_iter().zip([c.ok, c.attention_text]);
        counts
            .filter_map(|(count, colour)| Some(shape(count?, &font, style, colour, window)))
            .collect()
    }

    /// The words of the button that puts a change back.
    pub(super) fn back(&self, pointed: bool, window: &Window) -> ShapedLine {
        let (c, style) = (self.colours, &self.design.text.status);
        let colour = if pointed { c.text } else { c.muted };
        let font = self.plain(style.weight());
        shape("Undo change".into(), &font, style, colour, window)
    }

    /// The font of the app, not that of the code.
    fn plain(&self, weight: FontWeight) -> Font {
        let mut font = gpui::font(self.design.font.ui.clone());
        font.weight = weight;
        font
    }
}

fn shape(
    words: String,
    font: &Font,
    style: &TextStyle,
    colour: Rgba,
    window: &Window,
) -> ShapedLine {
    let run = run(words.len(), font, colour);
    let text = window.text_system();
    text.shape_line(words.into(), style.size(), &[run], None)
}

/// The longest name that is shown, in characters: a heading can be a paragraph.
const NAME: usize = 200;

/// One line: where it is cut, and how wide its pieces are.
pub(super) struct Line {
    pub(super) columns: Columns,
    /// In pixels, estimated until a piece is shaped. Empty in a plain line,
    /// where the columns say it all.
    widths: RefCell<Vec<f64>>,
    /// How the widths of the first ones are found out.
    near: [Cell<Near>; NEAR],
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Near {
    /// Nobody has asked yet.
    #[default]
    New,
    /// They add up, so it does not change any more.
    Known,
    /// Only shaping can tell.
    Shaped,
}

impl Line {
    fn new(columns: Columns, advance: f64, wide: f64) -> Self {
        let estimate = |piece| {
            let wides = columns.wide(piece + 1) - columns.wide(piece);
            let others = columns.column(piece + 1) - columns.column(piece) - 2 * wides;
            others as f64 * advance + wides as f64 * wide
        };
        let pieces = if columns.is_plain() {
            0
        } else {
            columns.pieces()
        };
        let widths = RefCell::new((0..pieces).map(estimate).collect());
        Self {
            columns,
            widths,
            near: Default::default(),
        }
    }
}

/// A shaped piece of a line.
pub(super) struct Piece {
    /// The text between tabs, and where it starts.
    pub(super) parts: Vec<(Pixels, ShapedLine)>,
    pub(super) width: f64,
    /// Where a cursor can stand. `None` in plain text, where that is before
    /// every byte.
    stops: Option<Stops>,
    pub(super) length: usize,
}

impl Piece {
    fn new(words: &Words, font: &Font, size: Pixels, advance: Pixels, window: &Window) -> Self {
        let Words { text, runs, past } = words;
        let shape = |bytes: Range<usize>, force| {
            let runs: Vec<TextRun> = within(runs, &bytes)
                .map(|(length, class)| run(length, font, colour(class)))
                .collect();
            let text = SharedString::from(text[bytes].to_owned());
            window.text_system().shape_line(text, size, &runs, force)
        };
        let length = text.len();
        if text.bytes().all(|byte| matches!(byte, b' '..=b'~')) {
            // Each is in its column to the pixel, however long the line is.
            return Self {
                parts: vec![(px(0.0), shape(0..length, Some(advance)))],
                width: length as f64 * width(advance),
                stops: None,
                length,
            };
        }

        let (past, tab) = (
            f64::from(f32::from_bits(*past)),
            TAB as f64 * width(advance),
        );
        let mut parts: Vec<(Pixels, ShapedLine)> = Vec::new();
        // Where each part and each tab starts: its byte, `x` and part.
        let mut starts = Vec::new();
        let (mut byte, mut x) = (0, 0.0);
        for words in text.split_inclusive('\t') {
            let end = byte + words.trim_end_matches('\t').len();
            if end > byte {
                let (start, part) = (px(x as f32), shape(byte..end, None));
                starts.push((byte, start, Some(parts.len())));
                x += width(part.width);
                parts.push((start, part));
            }
            if end < byte + words.len() {
                starts.push((end, px(x as f32), None));
                // To the next stop. One that is reached but for a rounding
                // error counts as reached.
                x = (((past + x) / tab + 0.01).floor() + 1.0) * tab - past;
            }
            byte += words.len();
        }
        let stops = Stops::of(text, x as f32, |byte| {
            let after = starts.partition_point(|(start, ..)| *start <= byte);
            let (start, x, part) = starts[after - 1];
            let inside = part.map(|part| parts[part].1.x_for_index(byte - start));
            f32::from(x + inside.unwrap_or_default())
        });
        Self {
            parts,
            width: x,
            stops: Some(stops),
            length,
        }
    }

    /// Where a byte of the piece stands, from its start.
    pub(super) fn x_of(&self, byte: usize) -> f64 {
        match &self.stops {
            Some(stops) => stops.x_of(byte).into(),
            None => self.width * byte as f64 / self.length.max(1) as f64,
        }
    }

    /// The byte of the piece a click at `x` puts the cursor at.
    pub(super) fn byte_at(&self, x: f64) -> usize {
        match &self.stops {
            Some(stops) => stops.byte_at(x as f32),
            None if self.length == 0 => 0,
            None => {
                let byte = x * self.length as f64 / self.width;
                (byte.round() as usize).min(self.length)
            }
        }
    }
}

/// Things made once and kept while they are in use, and somewhat longer: the
/// lines just scrolled out of sight are the likeliest to come back.
struct Kept<K, V> {
    /// With the frame each was last used in.
    found: HashMap<K, (u64, V)>,
    frame: u64,
    /// How many this frame has used.
    used: usize,
}

impl<K: Copy + Eq + Hash, V: Clone> Kept<K, V> {
    fn new() -> Self {
        Self {
            found: HashMap::new(),
            frame: 1,
            used: 0,
        }
    }

    fn get(&mut self, key: &K, make: impl FnOnce() -> V) -> V {
        let (last, value) = self.found.entry(*key).or_insert_with(|| (0, make()));
        if *last != self.frame {
            *last = self.frame;
            self.used += 1;
        }
        value.clone()
    }

    /// Once there is four times what this frame has used, only that stays. So
    /// looking through all of them is rare.
    fn end_frame(&mut self) {
        if self.found.len() > 4 * self.used {
            self.found.retain(|_, (last, _)| *last == self.frame);
        }
        self.frame += 1;
        self.used = 0;
    }
}

/// All that the look of a piece depends on within a theme.
#[derive(PartialEq, Eq, Hash)]
struct Words {
    text: SharedString,
    /// The length of each stretch of one colour, in order, and what it is.
    runs: Vec<(usize, Option<Class>)>,
    /// How far past a tab stop it starts, as the bits of an `f32`. Nothing if
    /// it holds no tab, as it then looks the same everywhere.
    past: u32,
}

impl Words {
    /// Of some bytes of a stretch, from its start.
    fn of(open: &Open, stretch: Stretch, bytes: Range<usize>, past: f64) -> Self {
        let Stretch {
            side,
            line,
            before,
            start,
            ..
        } = stretch;
        let words = text(open, side).slice(start + bytes.start..start + bytes.end);
        // The colours are asked for by the bytes of the line.
        let bytes = before + bytes.start..before + bytes.end;
        let mut runs = Runs {
            words: &words,
            start: bytes.start,
            end: 0,
            runs: Vec::new(),
        };
        let colours = match side {
            Side::Base => open.base_colours(),
            Side::Current => open.colours(),
        };
        if let Some(colours) = colours {
            colours.spans(line, bytes.clone(), &mut runs);
        }
        runs.up_to(bytes.end, None);
        let runs = runs.runs;
        let past = if words.contains('\t') { past } else { 0.0 };
        Self {
            text: words.into_owned().into(),
            runs,
            past: (past as f32).to_bits(),
        }
    }
}

/// Makes stretches that follow each other out of the coloured ones alone.
struct Runs<'a> {
    words: &'a str,
    /// Where the words start in their line.
    start: usize,
    /// The bytes of the words that have a run.
    end: usize,
    runs: Vec<(usize, Option<Class>)>,
}

impl Runs<'_> {
    fn up_to(&mut self, byte: usize, class: Option<Class>) {
        // The lexer goes by bytes, but only a whole character can be shaped.
        let end = self.words.floor_char_boundary(byte - self.start);
        let length = end.saturating_sub(self.end);
        if length == 0 {
            return;
        }
        self.end = end;
        match self.runs.last_mut() {
            Some((last, same)) if *same == class => *last += length,
            _ => self.runs.push((length, class)),
        }
    }
}

impl Sink for Runs<'_> {
    fn span(&mut self, range: Range<usize>, class: Class) {
        self.up_to(range.start, None);
        self.up_to(range.end, Some(class));
    }

    fn name(&mut self, _: Range<usize>, _: Kind, _: usize) {}
}

/// The stretches of some bytes, cut to them.
fn within<'a>(
    runs: &'a [(usize, Option<Class>)],
    bytes: &'a Range<usize>,
) -> impl Iterator<Item = (usize, Option<Class>)> + 'a {
    let mut end = 0;
    runs.iter().filter_map(move |(length, class)| {
        let start = end;
        end += length;
        let length = end.min(bytes.end).saturating_sub(start.max(bytes.start));
        (length > 0).then_some((length, *class))
    })
}

pub(super) fn width(pixels: Pixels) -> f64 {
    f32::from(pixels).into()
}

pub(super) fn text(open: &Open, side: Side) -> &Text {
    match side {
        Side::Base => open.base(),
        Side::Current => open.text(),
    }
}

fn colour(class: Option<Class>) -> Rgba {
    let c = colors();
    match class {
        None | Some(Class::Strong | Class::Emphasis | Class::StrongEmphasis) => c.text_2,
        Some(Class::Keyword | Class::Heading) => c.violet,
        Some(Class::Type | Class::Link) => c.info,
        Some(Class::Function | Class::Literal) => c.code,
        Some(Class::Comment | Class::Punctuation) => c.muted,
        Some(Class::String) => c.code_string,
        Some(Class::Number) => c.code_number,
    }
}

/// The font of the code. Code stands in columns, so kerning is off: what this
/// font lacks comes from others, and those may move letters closer together by
/// themselves, such as Georgian capitals or, on Linux, Japanese kana. On macOS
/// kana stand closer together in any case.
pub(super) fn code_font(text: &TextSystem, design: &Design) -> Font {
    let mut font = terminal_font(text, &design.font.mono.clone().into());
    Arc::make_mut(&mut font.features.0).push(("kern".to_owned(), 0));
    font.weight = design.text.code.weight();
    font
}

/// The width of a character of that font.
pub(super) fn advance(text: &TextSystem, font: &Font, style: &TextStyle) -> Pixels {
    let advance = text.advance(text.resolve_font(font), style.size(), 'M');
    advance.map_or(style.size() * 0.6, |advance| advance.width)
}

pub(super) fn run(len: usize, font: &Font, colour: Rgba) -> TextRun {
    TextRun {
        len,
        font: font.clone(),
        color: colour.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

#[cfg(test)]
mod tests {
    use agent_interface_code_text::rows::Mode;

    use super::{super::tests::compared, *};

    #[test]
    fn a_stretch_has_the_colours_it_has_in_its_line() {
        let text = Text::new("use one;\nlet quay = \"some words\"; // and 3 more\n");
        let open = compared(text.clone(), text, Mode::Whole);
        let line = open.text().line(1);
        let of = |bytes: Range<usize>| {
            let stretch = Stretch {
                side: Side::Current,
                line: 1,
                before: bytes.start,
                start: line.start + bytes.start,
                end: line.start + bytes.end,
            };
            Words::of(&open, stretch, 0..bytes.len(), 0.0)
        };
        let all = of(0..line.len());
        assert!(all.runs.len() > 4, "{:?}", all.runs);
        for at in 1..line.len() {
            for bytes in [0..at, at..line.len()] {
                let wanted: Vec<_> = within(&all.runs, &bytes).collect();
                let part = of(bytes.clone());
                assert_eq!(part.runs, wanted, "{bytes:?}");
                assert_eq!(&*part.text, &all.text[bytes]);
            }
        }
    }

    #[test]
    fn what_is_kept_does_not_grow_with_the_way_scrolled() {
        let mut kept = Kept::new();
        for frame in 0..10_000 {
            for line in frame..frame + 50 {
                assert_eq!(kept.get(&line, || line), line);
            }
            kept.end_frame();
            assert!(kept.found.len() <= 200, "{}", kept.found.len());
        }
        // What the last frame showed is still there.
        for line in 9_999..10_049 {
            kept.get(&line, || panic!("line {line} is made again"));
        }
    }
}
