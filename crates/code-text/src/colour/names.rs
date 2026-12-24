//! Words: the ones of a language, and the names people give. What a name is
//! follows from the keyword before it and the brackets after it.

use super::{
    Before, Class, Kind,
    scanner::{Lexer, begins, blank, in_word, matching},
};

impl Lexer<'_> {
    pub(super) fn word(&mut self) {
        let from = self.at;
        self.at = self.run(from, in_word);
        if (self.rules.word)(self, from) {
        } else if self.is_keyword(self.since(from)) {
            self.keyword(from);
        } else {
            self.named(from);
        }
    }

    /// Whether the word that ends here is one of the language.
    pub(super) fn is_keyword(&self, word: &[u8]) -> bool {
        let property = self.place.before == Before::Dot && word != b"await";
        !property
            && (self.rules.keywords.binary_search(&word).is_ok()
                || (self.rules.contextual.binary_search(&word).is_ok() && self.another_follows()))
    }

    /// Whether the word before is one of those that need another: a blank,
    /// and then a word or value.
    fn another_follows(&self) -> bool {
        let next = self.next_after(self.at);
        blank(self.peek(0))
            && (in_word(next) || matches!(next, b'{' | b'[' | b'(' | b'"' | b'\'' | b'*' | b'`'))
    }

    /// A keyword, from `from` to here.
    pub(super) fn keyword(&mut self, from: usize) {
        let word = self.since(from);
        if !self.rules.between.contains(&word) {
            // Nor does `for (const x` define a value.
            let value = if self.rules.values_first {
                self.place.fresh
            } else {
                self.behind(from) != b'('
            };
            let kind = self.rules.definition(word);
            self.place.defining = kind.filter(|kind| value || *kind != Kind::Value);
        }
        self.place.before = if self.rules.values.contains(&word) {
            Before::Value
        } else {
            Before::Operator
        };
        self.place.fresh = self.place.fresh && self.rules.modifiers.contains(&word);
        self.emit(from, Class::Keyword);
    }

    /// A word that is no keyword, from `from` to here.
    pub(super) fn named(&mut self, from: usize) {
        let word = self.since(from);
        let arguments = self.arguments();
        let first = word[0];
        let constant = word.len() > 1
            && first.is_ascii_uppercase()
            && word
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_');
        let built_in = self.place.defining.is_none() && self.built_in(from);
        let defined = match self.place.defining.take() {
            Some(_) if word == b"_" => None,
            None if !self.place.fresh => None,
            defining => (self.rules.defined)(self, defining, arguments, constant),
        };
        if let Some(kind) = defined {
            self.define(from..self.at, kind);
        }
        if defined == Some(Kind::Function) {
            self.emit(from, Class::Function);
        } else if built_in {
            self.emit(from, Class::Type);
        } else if constant {
            self.emit(from, Class::Number);
        } else if first.is_ascii_uppercase() {
            self.emit(from, Class::Type);
        } else if arguments.is_some() {
            self.emit(from, Class::Function);
        }
        self.place.before = Before::Value;
        self.place.fresh = false;
    }

    /// `@` and the name after it.
    pub(super) fn decorator(&mut self) {
        let from = self.at;
        self.at = self.run(from + 1, |byte| in_word(byte) || byte == b'.');
        self.emit(from, Class::Function);
        self.place.before = Before::Value;
    }

    /// How far from here the arguments of a call begin: at once, or past its
    /// types.
    fn arguments(&self) -> Option<usize> {
        let rest = self.ahead();
        if rest.first() == Some(&b'(') {
            return Some(0);
        }
        let opener = self.rules.generic_call?;
        if !begins(rest, opener) {
            return None;
        }
        let types = opener.len() - 1;
        let end = types + matching(&rest[types..], b'<', b'>')?;
        (rest.get(end) == Some(&b'(')).then_some(end)
    }

    /// Whether the word from `from` to here is a type of the language itself.
    fn built_in(&self, from: usize) -> bool {
        self.place.before != Before::Dot
            && self.rules.types.binary_search(&self.since(from)).is_ok()
            && (self.rules.is_type)(self, from)
    }
}
