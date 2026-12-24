//! A block of code and its colours, which are made once, where its text is
//! parsed, and kept with it.

use std::ops::Range;

use agent_interface_code_text::colour::{Class, Kind, Language, Sink, State};

#[cfg(test)]
mod tests;

/// How many bytes of code in one text are coloured at most. That is done on
/// the interface thread, before the text is first drawn.
pub(super) const COLOURED: usize = 16 * 1024;

#[derive(Debug, PartialEq)]
pub(in crate::desktop::views) struct Code {
    pub text: String,
    /// What has a colour: whole characters, in order, none twice. Each reaches
    /// over the blanks and line ends after it to the next one, if there is
    /// nothing else between them: no colour shows there, and every gap would be
    /// one more piece to draw.
    pub spans: Vec<(Range<usize>, Class)>,
}

impl Code {
    /// Code without colours.
    pub fn plain(text: String) -> Self {
        Self {
            text,
            spans: Vec::new(),
        }
    }

    /// The code of a fence, coloured in the language that the words after it
    /// name. All of it or nothing: `left` says how many bytes may still be.
    pub fn fenced(text: String, info: &str, left: &mut usize) -> Self {
        let language = Language::named(info.as_bytes()).filter(|_| text.len() <= *left);
        let Some(language) = language else {
            return Self::plain(text);
        };
        *left -= text.len();
        let mut spans = Spans {
            text: &text,
            line: 0,
            spans: Vec::new(),
        };
        let mut state = State::default();
        for line in text.split('\n') {
            let next = spans.line + line.len() + 1;
            let below = text.get(next..).unwrap_or_default();
            state = language.line(state, line.as_bytes(), below.as_bytes(), &mut spans);
            spans.line = next;
        }
        let mut spans = spans.spans;
        spans.shrink_to_fit();
        Self { text, spans }
    }
}

/// Takes the colours of one line after another as places in all of the text.
struct Spans<'a> {
    text: &'a str,
    /// Where the line starts.
    line: usize,
    spans: Vec<(Range<usize>, Class)>,
}

impl Sink for Spans<'_> {
    fn span(&mut self, range: Range<usize>, class: Class) {
        // The lexer goes by bytes, but only a whole character can be shaped.
        let whole = |byte| self.text.floor_char_boundary(self.line + byte);
        let (start, end) = (whole(range.start), whole(range.end));
        if start == end {
            return;
        }
        if let Some((last, same)) = self.spans.last_mut()
            && self.text[last.end..start]
                .bytes()
                .all(|byte| matches!(byte, b' ' | b'\t' | b'\n'))
        {
            last.end = start;
            if *same == class {
                last.end = end;
                return;
            }
        }
        self.spans.push((start..end, class));
    }

    fn name(&mut self, _: Range<usize>, _: Kind, _: usize) {}
}
