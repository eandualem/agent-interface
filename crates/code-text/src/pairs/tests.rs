use super::*;
use crate::{
    marked::{read, write},
    motion::Motion,
    open::{Arrived, Open},
    place::Heights,
    rows::Mode,
};

const HEIGHTS: Heights = Heights {
    row: 20.0,
    fold: 20.0,
    head: 0.0,
    foot: 0.0,
    view: 200.0,
};

const RUST: Option<Language> = Some(Language::Rust);
const PYTHON: Option<Language> = Some(Language::Python);
const SCRIPT: Option<Language> = Some(Language::Script);
const MARKDOWN: Option<Language> = Some(Language::Markdown);
const YAML: Option<Language> = Some(Language::Yaml);

/// A file that is typed in as a person does it.
struct Typist {
    open: Open,
    language: Option<Language>,
}

impl Typist {
    fn at(marked: &str, language: Option<Language>) -> Self {
        let (text, selection) = read(marked);
        let mut open = Open::new(language, text.clone(), text, Mode::Whole);
        open.select(HEIGHTS, selection);
        Self { open, language }
    }

    /// Key by key; `<` is Backspace.
    fn keys(&mut self, keys: &str) -> String {
        for key in keys.chars() {
            let (pairs, text) = (self.open.pairs(), self.open.text());
            let selection = self.open.selection();
            let typed = match key {
                '<' => pairs.delete_back(text, selection, Reach::Character),
                _ => pairs.insert(text, self.language, selection, &key.to_string()),
            };
            self.open.change(HEIGHTS, &typed);
        }
        write(self.open.text(), self.open.selection())
    }

    fn go(&mut self, motion: Motion) {
        self.open.go(HEIGHTS, motion, false);
    }
}

#[test]
fn a_bracket_or_quote_closes_itself_where_nothing_belongs_into_it() {
    for (language, before, key, expected) in [
        (RUST, "f|", "(", "f(|)"),
        (RUST, "f|;", "(", "f(|);"),
        (RUST, "[| ]", "{", "[{|} ]"),
        (RUST, "|quay", "(", "(|quay"),
        (None, "|", "[", "[|]"),
        (RUST, "a = |", "\"", "a = \"|\""),
        (RUST, "&|", "'", "&'|"),
        (RUST, "br|", "\"", "br\"|\""),
        (RUST, "a = \"quay|", "\"", "a = \"quay\"|"),
        (PYTHON, "print(f|)", "'", "print(f'|')"),
        (PYTHON, "# don|", "'", "# don'|"),
        (PYTHON, "\"\"|", "\"", "\"\"\"|"),
        (SCRIPT, "a = |;", "`", "a = `|`;"),
        (SCRIPT, "a = |b;", "`", "a = `|b;"),
        (None, "|", "\"", "\"|"),
        (MARKDOWN, "it|", "'", "it'|"),
        (MARKDOWN, " |", "'tis", " 'tis|"),
        (MARKDOWN, "|", "`", "`|"),
        (MARKDOWN, "|", "[", "[|]"),
        (YAML, "key: |", "'", "key: '|'"),
        (YAML, "key: rock |", "'n", "key: rock 'n|"),
        (YAML, "[a, |]", "\"", "[a, \"|\"]"),
        (YAML, "  |", "\"", "  \"|\""),
    ] {
        let typed = Typist::at(before, language).keys(key);
        assert_eq!(typed, expected, "{before} {key}");
    }
}

#[test]
fn only_a_sign_that_came_by_itself_is_typed_over() {
    assert_eq!(
        Typist::at("|", RUST).keys("f(a[0], \"b\")"),
        "f(a[0], \"b\")|"
    );
    assert_eq!(Typist::at("f(a|)", RUST).keys(")"), "f(a)|)");

    // The cursor has left the pair, then it has not.
    let mut typist = Typist::at("|", RUST);
    typist.keys("f(a");
    typist.go(Motion::LineStart);
    typist.go(Motion::LineEnd);
    typist.go(Motion::Left);
    assert_eq!(typist.keys(")"), "f(a)|)");
    let mut typist = Typist::at("|", RUST);
    typist.keys("f(ab");
    typist.go(Motion::Left);
    typist.go(Motion::Right);
    assert_eq!(typist.keys(")"), "f(ab)|");

    // The one that came is deleted, and another stands there.
    let mut typist = Typist::at("(|)", RUST);
    assert_eq!(typist.keys("("), "((|))");
    let typed = typing::delete_forward(
        typist.open.text(),
        typist.open.selection(),
        Reach::Character,
    );
    typist.open.change(HEIGHTS, &typed);
    assert_eq!(typist.keys(")"), "(()|)");
}

#[test]
fn a_save_in_the_middle_of_a_pair_does_not_break_it() {
    let mut typist = Typist::at("|", RUST);
    typist.keys("f(");
    // What was saved is read again.
    let open = &mut typist.open;
    let arrived = Arrived::new(open.base(), open.left(), &Text::new("f()"));
    assert!(open.arrived(HEIGHTS, arrived));
    assert_eq!(typist.keys(")"), "f()|");
}

#[test]
fn backspace_takes_an_empty_pair_that_closed_itself() {
    assert_eq!(Typist::at("f|", RUST).keys("(<"), "f|");
    assert_eq!(Typist::at("f|", RUST).keys("([a<<"), "f(|)");
    assert_eq!(Typist::at("f(|)", RUST).keys("<"), "f|)");
}

#[test]
fn a_pair_goes_around_what_is_selected() {
    for (before, key, expected) in [
        ("a ¦quay| b", "(", "a (¦quay|) b"),
        ("a |quay¦ b", "'", "a '|quay¦' b"),
        ("a¦  |b", "(", "a(|b"),
        ("a = ¦'|quay'", "\"", "a = \"|quay'"),
        ("a ¦quay|", ")", "a )|"),
    ] {
        assert_eq!(Typist::at(before, SCRIPT).keys(key), expected);
    }
}

#[test]
fn a_pair_is_taken_back_with_what_was_typed_into_it() {
    let mut typist = Typist::at("|", RUST);
    typist.keys("f(quay");
    typist.open.undo(HEIGHTS).unwrap();
    assert_eq!(typist.keys(""), "|");
    typist.open.redo(HEIGHTS).unwrap();
    assert_eq!(typist.keys(""), "f(quay|)");
}
