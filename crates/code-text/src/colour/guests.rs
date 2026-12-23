//! A language inside another, as the code in a fence of Markdown.
//!
//! At the start of a line every language around is asked, from the file's own
//! inwards, whether its guest goes on there. What is the host's own in such a
//! line, like the marks of a quote, it reads itself; the guest gets the rest,
//! as if that were the whole line.

use std::ops::Range;

use super::{
    AHEAD, Class, Kind, Language, Place, Sink,
    languages::{self, Rules},
    scanner::Lexer,
    state::State,
};

/// For the file's own language, then for the guest in it: which guest it has,
/// 0 for none, and above that what it keeps for itself from line to line. A
/// guest in the guest can have neither.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Guests([u32; 2]);

/// The bits for the guest.
const GUEST: u32 = (1 << KEPT) - 1;
/// Where the 26 bits a language keeps for itself start.
const KEPT: u32 = 6;

impl Guests {
    /// How many guests are in each other here.
    pub(super) fn depth(self) -> usize {
        let hosts = self.0.iter().take_while(|host| **host & GUEST != 0);
        hosts.count()
    }

    /// Without the guest of the language `depth` guests deep, nor any in it.
    fn up_to(mut self, depth: usize) -> Self {
        self.0[depth] &= !GUEST;
        self.0[depth + 1..].fill(0);
        self
    }

    /// What the innermost language keeps for itself.
    pub(super) fn kept(self) -> u32 {
        let host = self.0.get(self.depth());
        host.map_or(0, |host| host >> KEPT)
    }

    pub(super) fn keep(&mut self, kept: u32) {
        self.keep_at(self.depth(), kept);
    }

    /// The same for the language `depth` guests deep, whose own guest stays.
    fn keep_at(&mut self, depth: usize, kept: u32) {
        debug_assert!(kept <= u32::MAX >> KEPT);
        if let Some(host) = self.0.get_mut(depth) {
            *host = kept << KEPT | *host & GUEST;
        }
    }

    /// Let a guest into the innermost language, `None` for one that is not
    /// known. Two in each other are the most.
    pub(super) fn let_in(&mut self, guest: Option<Language>) {
        let number = languages::ALL.iter().position(|one| Some(*one) == guest);
        let depth = self.depth();
        if let Some(host) = self.0.get_mut(depth) {
            *host |= number.map_or(GUEST, |number| number as u32 + 1);
        }
    }

    /// The innermost language in a file of `language`, `None` if it is not
    /// known.
    fn innermost(self, language: Language) -> Option<Language> {
        match self.depth() {
            0 => Some(language),
            depth => {
                let number = self.0[depth - 1] & GUEST;
                languages::ALL.get(number as usize - 1).copied()
            }
        }
    }
}

/// The rules for what stands in `state` in a file of `language`.
pub(super) fn rules(language: Language, state: State) -> &'static Rules {
    let innermost = state.guests.innermost(language);
    innermost.map_or(&languages::UNKNOWN, languages::rules)
}

/// Ask the languages around about the line that starts here, and end the
/// guests that do not go on in it. Returns how much of the line the hosts have
/// read; the rest is for the innermost language that is left.
pub(super) fn line_starts(
    language: Language,
    place: &mut Place,
    text: &[u8],
    out: &mut dyn Sink,
) -> usize {
    place.started = true;
    place.short = text.len() <= AHEAD;
    let mut from = 0;
    for depth in 0..place.state.guests.depth() {
        let state = State::start(place.state.guests.up_to(depth));
        let mut lexer = Lexer {
            rules: rules(language, state),
            text: &text[from..],
            below: b"",
            at: 0,
            end: text.len() - from,
            place: Place { state, ..*place },
            out: &mut Inside { out, from },
        };
        let goes_on = (lexer.rules.guest_goes_on)(&mut lexer);
        let (read, after) = (lexer.at, lexer.place);
        from += read;
        if !goes_on {
            *place = after;
            if read > 0 {
                place.last = text[from - 1];
            }
            break;
        }
        // The host may have noted something in this line.
        let kept = after.state.guests.kept();
        place.state.guests.keep_at(depth, kept);
    }
    from
}

/// The language of a line that starts in `state`, `None` if it is not known.
pub(super) fn language_of(language: Language, state: State, line: &[u8]) -> Option<Language> {
    let mut place = Place::start(state);
    line_starts(language, &mut place, line, &mut Unseen);
    place.state.guests.innermost(language)
}

/// Hands on the colours of what starts `from` bytes into the text. The names
/// in it are none of the file's.
pub(super) struct Inside<'a> {
    pub(super) out: &'a mut dyn Sink,
    pub(super) from: usize,
}

impl Sink for Inside<'_> {
    fn span(&mut self, range: Range<usize>, class: Class) {
        let range = self.from + range.start..self.from + range.end;
        self.out.span(range, class);
    }

    fn name(&mut self, _: Range<usize>, _: Kind, _: usize) {}
}

/// Takes nothing.
pub(super) struct Unseen;

impl Sink for Unseen {
    fn span(&mut self, _: Range<usize>, _: Class) {}

    fn name(&mut self, _: Range<usize>, _: Kind, _: usize) {}
}
