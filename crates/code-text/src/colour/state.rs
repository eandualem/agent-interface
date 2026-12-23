//! What a line starts inside of, packed so that a whole text's worth of them
//! is small and cheap to compare.

use super::guests::Guests;

/// What a line starts inside of: nothing, a comment, or a string and the code
/// around it. The default is the start of a file.
///
/// Where a language stands inside another, `code` is about the innermost
/// alone, and starts anew with it. From its lowest bit: the mode (4), flags
/// (4), what the mode needs to know (24), the shell's here-document after this
/// one (24), and up to six frames (12 each, the innermost lowest). A frame is
/// what the code here stands in: a template around `${…}`, a tag or an element
/// around `{…}`, or a TOML list. It holds its open brackets (5), how many
/// elements are open (5) and what it is (2). A frame without brackets is a tag
/// around a string or comment. A seventh frame inside the others is coloured
/// as what is around it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    code: u128,
    pub(super) guests: Guests,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Code,
    /// A block comment, and how deep.
    Comment,
    /// A string up to the quote it holds.
    Quote,
    /// A Rust raw string, and its number of `#`.
    Raw,
    /// A string up to three of the quote it holds.
    Triple,
    /// A string that can hold code: a template, a shell's double quotes, or a
    /// Python f-string, which holds [`APOSTROPHE`] and [`TRIPLE`].
    Holes,
    /// Lines of text up to one that the language tells. For a shell's
    /// here-document it holds a hash of the word that ends it, and how it is
    /// read; for a block in YAML how far right its lines stand.
    Heredoc,
    /// A comment to the end of the line.
    Remark,
    /// The text between tags, and how many elements are open.
    Text,
    /// A tag, how many elements are open around it, and whether it ends one.
    Tag,
}

/// A string that goes on over the end of a line without a backslash.
pub(super) const MULTILINE: u128 = 1 << 4;
/// A string in which a backslash means nothing.
pub(super) const LITERAL: u128 = 1 << 5;

/// An f-string in single quotes.
pub(super) const APOSTROPHE: u32 = 1;
/// An f-string that ends at three quotes.
pub(super) const TRIPLE: u32 = 2;

/// The most elements that are counted in each other, or brackets in a frame.
pub(super) const DEEPEST: u32 = 31;

const WAITING: u32 = 32;
const FRAMES: u32 = 56;
const FRAME: u32 = 12;

impl State {
    /// The start of a text in the languages that are in each other here.
    pub(super) fn start(guests: Guests) -> Self {
        Self { code: 0, guests }
    }

    /// Something else in the same language.
    fn holding(self, code: u128) -> Self {
        Self { code, ..self }
    }

    pub(super) fn mode(self) -> Mode {
        match self.code & 0xf {
            1 => Mode::Comment,
            2 => Mode::Quote,
            3 => Mode::Raw,
            4 => Mode::Triple,
            5 => Mode::Holes,
            6 => Mode::Heredoc,
            7 => Mode::Remark,
            8 => Mode::Text,
            9 => Mode::Tag,
            _ => Mode::Code,
        }
    }

    pub(super) fn argument(self) -> u32 {
        (self.code >> 8) as u32 & 0xff_ffff
    }

    pub(super) fn is(self, flag: u128) -> bool {
        self.code & flag != 0
    }

    /// Something else in the same frames.
    pub(super) fn with(self, mode: Mode, flags: u128, argument: u32) -> Self {
        let around = self.code >> WAITING << WAITING;
        self.holding(around | u128::from(argument & 0xff_ffff) << 8 | flags | mode as u128)
    }

    /// The here-document that starts where this one ends, or 0.
    pub(super) fn waiting(self) -> u32 {
        (self.code >> WAITING) as u32 & 0xff_ffff
    }

    pub(super) fn with_waiting(self, document: u32) -> Self {
        let kept = self.code & !(0xff_ffff << WAITING);
        self.holding(kept | u128::from(document) << WAITING)
    }

    /// The open brackets of the innermost frame, 0 without one.
    pub(super) fn brackets(self) -> u32 {
        (self.code >> FRAMES) as u32 & DEEPEST
    }

    pub(super) fn with_brackets(self, count: u32) -> Self {
        let kept = self.code & !(u128::from(DEEPEST) << FRAMES);
        self.holding(kept | u128::from(count.min(DEEPEST)) << FRAMES)
    }

    /// Into code framed by what is here, or `None` where six frames are open.
    pub(super) fn enter(self, brackets: u32) -> Option<Self> {
        let kind = match self.mode() {
            Mode::Holes => 1,
            Mode::Text => 2,
            Mode::Tag => 3,
            _ => 0,
        };
        let frame = kind << 10 | (self.argument() & DEEPEST) << 5 | brackets;
        let frames = self.code >> FRAMES;
        (frames >> (5 * FRAME) == 0)
            .then_some(self.holding((frames << FRAME | u128::from(frame)) << FRAMES))
    }

    /// Back into what the innermost frame is.
    pub(super) fn leave(self) -> Self {
        let frame = (self.code >> FRAMES) as u32;
        let mode = match frame >> 10 & 3 {
            1 => Mode::Holes,
            2 => Mode::Text,
            3 => Mode::Tag,
            _ => Mode::Code,
        };
        let around = self.holding(self.code >> FRAMES >> FRAME << FRAMES);
        around.with(mode, 0, frame >> 5 & DEEPEST)
    }

    /// What goes on after a string or comment: code, or the tag around it.
    pub(super) fn ended(self) -> Self {
        if self.brackets() == 0 {
            self.leave()
        } else {
            self.with(Mode::Code, 0, 0)
        }
    }

    /// Whether this is in no string or comment.
    pub(crate) fn in_code(self) -> bool {
        matches!(self.mode(), Mode::Code | Mode::Text | Mode::Tag)
    }

    /// Whether this is in an element, and in no template.
    pub(super) fn in_element(self) -> bool {
        let mut inside = match self.mode() {
            Mode::Text | Mode::Tag => true,
            Mode::Code => false,
            // The value of an attribute, right in its tag.
            Mode::Quote if self.brackets() == 0 => false,
            _ => return false,
        };
        let mut frames = self.code >> FRAMES;
        while frames != 0 {
            if frames >> 10 & 3 < 2 {
                return false;
            }
            inside = true;
            frames >>= FRAME;
        }
        inside
    }
}
