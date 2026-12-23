//! The shaped text of the lines in sight, kept from one frame to the next.
//!
//! Shaping is most of what a frame costs, and scrolling changes no line. So
//! each piece of a line is shaped once and then only painted. After a change
//! of the file the lines in sight are read again, but one that has the same
//! text in the same colours, on whatever line it is now, is not shaped again.

use std::{
    collections::{HashMap, hash_map::Entry},
    hash::Hash,
    ops::Range,
    rc::Rc,
};

use agent_interface_code_text::{
    colour::{Class, Kind, Sink},
    columns::Columns,
    open::Open,
    text::Text,
};
use gpui::{Font, Pixels, Rgba, ShapedLine, SharedString, TextRun, Window};

use crate::{
    desktop::design::{Colors, Design, TextStyle, colors, tokens},
    view::terminal_font,
};

/// Which of the two texts a line is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Side {
    Base,
    Current,
}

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
    columns: Kept<(Side, usize), Rc<Columns>>,
    /// By text, line and piece of the line.
    pieces: Kept<(Side, usize, usize), Rc<ShapedLine>>,
    labels: Kept<Label, Rc<ShapedLine>>,
    /// The same pieces by what they show.
    shaped: HashMap<Words, Rc<ShapedLine>>,
    /// How often something was shaped.
    #[cfg(test)]
    pub(super) shapes: usize,
}

impl Lines {
    pub(super) fn new(window: &Window) -> Self {
        let (design, text) = (tokens(), window.text_system());
        let mut font = terminal_font(text, &design.font.mono.clone().into());
        font.weight = design.text.code.weight();
        let id = text.resolve_font(&font);
        let advance = |style: &TextStyle| {
            let advance = text.advance(id, style.size(), 'M');
            advance.map_or(style.size() * 0.6, |advance| advance.width)
        };
        Self {
            advance: advance(&design.text.code),
            digit: advance(&design.text.clock),
            design,
            colours: colors(),
            font,
            columns: Kept::new(),
            pieces: Kept::new(),
            labels: Kept::new(),
            shaped: HashMap::new(),
            #[cfg(test)]
            shapes: 0,
        }
    }

    /// Whether the theme is still the one these were shaped for. Every theme
    /// that was in use stays where it is.
    pub(super) fn are_current(&self) -> bool {
        std::ptr::eq(self.design, tokens()) && std::ptr::eq(self.colours, colors())
    }

    /// The file has changed: read each line again before it is drawn.
    pub(super) fn forget(&mut self) {
        self.columns = Kept::new();
        self.pieces = Kept::new();
    }

    /// Let go of what has been out of sight for long. To be called after each
    /// frame.
    pub(super) fn end_frame(&mut self) {
        self.columns.end_frame();
        self.pieces.end_frame();
        self.labels.end_frame();
        // Each piece holds one of these, so more of them are not in use.
        if self.shaped.len() > self.pieces.found.len() {
            self.shaped.retain(|_, line| Rc::strong_count(line) > 1);
        }
    }

    pub(super) fn columns(&mut self, open: &Open, side: Side, line: usize) -> Rc<Columns> {
        self.columns.get(&(side, line), || {
            let text = text(open, side);
            Rc::new(Columns::of(&text.slice(text.line(line))))
        })
    }

    /// A piece of a line, whose bytes are those that [`Columns::bytes`] gives.
    pub(super) fn piece(
        &mut self,
        open: &Open,
        (side, line, piece): (Side, usize, usize),
        bytes: Range<usize>,
        window: &Window,
    ) -> Rc<ShapedLine> {
        self.pieces.get(&(side, line, piece), || {
            match self.shaped.entry(Words::of(open, side, line, bytes)) {
                Entry::Occupied(same) => same.get().clone(),
                Entry::Vacant(new) => {
                    #[cfg(test)]
                    {
                        self.shapes += 1;
                    }
                    let Words { text, runs } = new.key();
                    let runs: Vec<TextRun> = runs
                        .iter()
                        .map(|(length, class)| run(*length, &self.font, colour(*class)))
                        .collect();
                    // A plain character stands in its column to the pixel,
                    // however long the line is.
                    let plain = text.bytes().all(|byte| matches!(byte, b' '..=b'~'));
                    let line = window.text_system().shape_line(
                        text.clone(),
                        self.design.text.code.size(),
                        &runs,
                        plain.then_some(self.advance),
                    );
                    new.insert(Rc::new(line)).clone()
                }
            }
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
}

impl Words {
    fn of(open: &Open, side: Side, line: usize, bytes: Range<usize>) -> Self {
        let text = text(open, side);
        let start = text.line(line).start;
        let words = text.slice(start + bytes.start..start + bytes.end);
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
        Self {
            text: words.into_owned().into(),
            runs,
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

fn text(open: &Open, side: Side) -> &Text {
    match side {
        Side::Base => open.base(),
        Side::Current => open.text(),
    }
}

fn colour(class: Option<Class>) -> Rgba {
    let c = colors();
    match class {
        None => c.text_2,
        Some(Class::Keyword) => c.violet,
        Some(Class::Type) => c.info,
        Some(Class::Function) => c.code,
        Some(Class::Comment | Class::Punctuation) => c.muted,
        Some(Class::String) => c.code_string,
        Some(Class::Number) => c.code_number,
    }
}

fn run(len: usize, font: &Font, colour: Rgba) -> TextRun {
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
    use super::*;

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
