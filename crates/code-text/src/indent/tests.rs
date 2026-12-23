use super::*;
use crate::marked::{after, read};

const RUST: Option<Language> = Some(Language::Rust);
const PYTHON: Option<Language> = Some(Language::Python);
const YAML: Option<Language> = Some(Language::Yaml);

fn entered(marked: &str, language: Option<Language>) -> String {
    let syntax = Syntax::new(language, None);
    after(marked, |text, selection| enter(text, syntax, selection))
}

fn tabbed(marked: &str) -> String {
    let syntax = Syntax::new(RUST, None);
    after(marked, |text, selection| tab(text, syntax, selection))
}

fn tabbed_back(marked: &str) -> String {
    after(marked, tab_back)
}

#[test]
fn a_file_says_what_a_step_is() {
    for (text, expected) in [
        ("", Indent::Spaces(4)),
        ("a\nb\n", Indent::Spaces(4)),
        ("a {\n  b {\n    c\n  }\n}\n", Indent::Spaces(2)),
        ("a:\r\n    b:\r\n        c\r\n", Indent::Spaces(4)),
        ("a {\n\tb {\n\t\tc\n  d\n", Indent::Tab),
        // The star of a comment is no step, nor is what one line is aligned to.
        (
            "/**\n * a\n */\nb {\n    c(d,\n      e);\n    f {\n        g\n",
            Indent::Spaces(4),
        ),
    ] {
        assert_eq!(Indent::of(&Text::new(text)), expected, "{text}");
    }
}

#[test]
fn a_new_line_is_as_deep_as_the_one_before_it() {
    for (before, expected) in [
        ("    ferry;|\n", "    ferry;\n    |\n"),
        ("\tferry;|\r\n", "\tferry;\r\n\t|\r\n"),
        // One step more after a bracket, of what the file has.
        ("a {|\n  b\n", "a {\n  |\n  b\n"),
        ("\ta(|\n", "\ta(\n\t\t|\n"),
        ("    a: [  |b", "    a: [  \n        |b"),
        // Between two that belong together, but not between two others.
        ("  a {|}\n", "  a {\n    |\n  }\n"),
        ("  a { | }\n", "  a { \n    |\n  }\n"),
        ("    a(|]", "    a(\n        |]"),
        // No blank stays before the words that go down, nor in a line without.
        ("    a,| b\n", "    a,\n    |b\n"),
        ("    |\nb\n", "\n    |\nb\n"),
        ("  |  a\n", "\n  |  a\n"),
        ("|  a\n", "\n|  a\n"),
        // What is selected goes.
        ("  a¦bc\nd|e\n", "  a\n  |e\n"),
        ("\u{feff}  |a\n", "\u{feff}\n  |a\n"),
        ("|", "\n|"),
    ] {
        assert_eq!(entered(before, RUST), expected, "{before}");
    }
    assert_eq!(entered("if a:|", PYTHON), "if a:\n    |");
    assert_eq!(entered("if a:|", RUST), "if a:\n|");
    assert_eq!(entered("a:\n  b:|", YAML), "a:\n  b:\n    |");
}

#[test]
fn a_comment_behind_a_bracket_does_not_hide_it_and_one_in_a_comment_opens_nothing() {
    for (language, before, expected) in [
        (RUST, "a { // b|\n", "a { // b\n    |\n"),
        (RUST, "a { /* b */ |}\n", "a { /* b */ \n    |\n}\n"),
        // This bracket belongs to the comment.
        (RUST, "a { // b|}\n", "a { // b\n    |}\n"),
        (RUST, "// a {|\n", "// a {\n|\n"),
        (PYTHON, "if a:  # b|", "if a:  # b\n    |"),
        (YAML, "a:  # b|", "a:  # b\n    |"),
        (YAML, "a: b  # c:|", "a: b  # c:\n|"),
    ] {
        assert_eq!(entered(before, language), expected, "{before}");
    }
}

#[test]
fn a_new_line_ends_as_those_around_it() {
    for (before, expected) in [
        ("a|\r\nb\n", "a\r\n|\r\nb\n"),
        ("a\r\nb|\nc\r\n", "a\r\nb\n|\nc\r\n"),
        ("a\nb\r\nc|", "a\nb\r\nc\r\n|"),
        ("a\r\n|", "a\r\n\r\n|"),
    ] {
        assert_eq!(entered(before, RUST), expected, "{before:?}");
    }
}

#[test]
fn tab_goes_to_the_next_step() {
    for (before, expected) in [
        ("  |a", "    |a"),
        ("let a| = 1;", "let a   | = 1;"),
        ("界|", "界  |"),
        ("a¦ferry|b", "a   |b"),
        ("a {\n\tb|\n", "a {\n\tb\t|\n"),
        // In a line without words to where they are to begin, then on.
        ("  a {\n    b\n\n|\n", "  a {\n    b\n\n    |\n"),
        ("    a {\n | \n", "    a {\n        |\n"),
        ("    a\n    |\n", "    a\n        |\n"),
    ] {
        assert_eq!(tabbed(before), expected, "{before}");
    }
}

#[test]
fn all_lines_of_a_selection_move_as_far_as_the_first() {
    for (before, deeper, back) in [
        (
            "¦a(b,\n  c);\n\n  \nd\n|e\n",
            "¦  a(b,\n    c);\n\n  \n  d\n|e\n",
            "¦a(b,\nc);\n\n\nd\n|e\n",
        ),
        (
            "a\n    b\nc\n    d\n      a¦(b,\n         c|);\n",
            "a\n    b\nc\n    d\n        a¦(b,\n           c|);\n",
            "a\n    b\nc\n    d\n    a¦(b,\n       c|);\n",
        ),
        ("a:\n\t|b\n\tc¦\n", "a:\n\t\t|b\n\t\tc¦\n", "a:\n|b\nc¦\n"),
        ("¦    a|\n", "¦        a|\n", "¦a|\n"),
        (
            "\u{feff}¦a();|\n",
            "\u{feff}¦    a();|\n",
            "\u{feff}¦a();|\n",
        ),
    ] {
        assert_eq!(tabbed(before), deeper, "{before}");
        assert_eq!(tabbed_back(before), back, "{before}");
    }
}

#[test]
fn shift_tab_takes_a_step_from_the_line_of_the_cursor() {
    for (before, expected) in [
        ("{\n    a\n}\n      a|b\n", "{\n    a\n}\n    a|b\n"),
        ("    a|b\n", "a|b\n"),
        ("  |  a\n", "|a\n"),
        ("     |\n", "    |\n"),
        ("\t\t|a\n", "\t|a\n"),
        ("a|b\n", "a|b\n"),
    ] {
        assert_eq!(tabbed_back(before), expected, "{before}");
    }
}

#[test]
fn backspace_goes_a_step_back_within_the_indentation() {
    for (marked, expected) in [
        ("        |a", Some(4)),
        ("      |a", Some(4)),
        ("     |   a", Some(4)),
        ("\t\t|a", Some(1)),
        ("\t  |a", Some(1)),
        ("|    a", None),
        ("    a |", None),
        ("\u{feff}    |a", Some(3)),
        ("\u{feff}|a", None),
    ] {
        // The lines below say that a step is four.
        let (text, selection) = read(&(marked.to_owned() + "\nb\n    c\nd\n    e\n"));
        assert_eq!(back(&text, selection.head), expected, "{marked}");
    }
}

#[test]
fn a_closing_bracket_goes_back_where_enter_put_the_line() {
    for (marked, expected) in [
        ("  a {\n    |", 8),
        ("a {\n    b;\n    |\n", 11),
        // Somebody has put these elsewhere.
        ("a {\n    b;\n  |\n", 13),
        ("a {\n    b;\n        |\n", 19),
        ("a {\n    b|", 9),
        ("|", 0),
    ] {
        let (text, selection) = read(marked);
        let at = closing_at(&text, Syntax::new(RUST, None), selection.head);
        assert_eq!(at, expected, "{marked}");
    }
}
