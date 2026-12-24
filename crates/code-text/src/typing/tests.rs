use super::*;
use crate::{
    colour::Language,
    marked::{after, read, write},
    open::Open,
    place::Heights,
    rows::Mode,
    undo::Unmade,
};

const RUST: Option<Language> = Some(Language::Rust);

#[test]
fn a_key_deletes_what_is_before_the_cursor() {
    use Reach::{Character, Line, Word};
    for (reach, before, expected) in [
        (Character, "ab|c", "a|c"),
        (Character, "e\u{301}|", "|"),
        (Character, "a👩\u{200d}💻|b", "a|b"),
        (Character, "a\r\n|b", "a|b"),
        (Character, "a {\n    b\n        |c", "a {\n    b\n    |c"),
        (Character, "|a", "|a"),
        (Character, "\u{feff}|a", "\u{feff}|a"),
        (Word, "quay.cross_to|();", "quay.|();"),
        (Word, "quay.|cross", "quay|cross"),
        (Word, "a = quay();|", "a = quay|"),
        (Word, "let quay |= 1", "let |= 1"),
        (Word, "let quay  |= 1", "let quay|= 1"),
        (Word, "    |quay", "|quay"),
        (Word, "ferry\n|quay", "ferry|quay"),
        (Word, "\u{feff}quay|", "\u{feff}|"),
        (Line, "a\n  let quay| = 1", "a\n| = 1"),
        (Line, "a\r\n|b", "a|b"),
        (Line, "\u{feff}a|b", "\u{feff}|b"),
        (Line, "a¦b\nc|d", "a|d"),
    ] {
        let delete = |text: &Text, selection| delete_back(text, selection, reach);
        assert_eq!(after(before, delete), expected, "{reach:?}: {before:?}");
    }
}

#[test]
fn a_key_deletes_what_is_after_the_cursor() {
    use Reach::{Character, Line, Word};
    for (reach, before, expected) in [
        (Character, "a|bc", "a|c"),
        (Character, "|e\u{301}a", "|a"),
        (Character, "a|\r\nb", "a|b"),
        (Character, "a|", "a|"),
        (Word, "a |quay.cross", "a |.cross"),
        (Word, "a|.cross", "a|cross"),
        (Word, "a| quay()", "a|()"),
        (Word, "a|  quay", "a|quay"),
        (Word, "a|\nquay", "a|quay"),
        (Line, "a| = 1;\r\nb", "a|\r\nb"),
        (Line, "a|\r\nb", "a|b"),
        (Line, "a|b\nc¦d", "a|d"),
    ] {
        let delete = |text: &Text, selection| delete_forward(text, selection, reach);
        assert_eq!(after(before, delete), expected, "{reach:?}: {before:?}");
    }
}

#[test]
fn letters_take_the_place_of_what_is_selected() {
    for (before, letters, expected) in [
        ("a¦bc|d", "x", "ax|d"),
        ("a|bc¦d", "é", "aé|d"),
        ("a {\n    |\n", "}", "a {\n}|\n"),
        ("a {\n    |\n", ".", "a {\n    .|\n"),
        ("a {\n    b|\n", "}", "a {\n    b}|\n"),
    ] {
        let syntax = Syntax::new(RUST, None);
        let typed = |text: &Text, selection| insert(text, syntax, selection, letters);
        assert_eq!(after(before, typed), expected);
    }
}

#[test]
fn pasted_lines_end_as_those_of_the_file() {
    for (before, expected) in [
        ("x|\r\n", "xa\r\nb\r\n\r\nc|\r\n"),
        ("x¦y|\n", "xa\nb\n\nc|\n"),
        ("|", "a\nb\n\nc|"),
    ] {
        let paste = |text: &Text, selection| paste(text, selection, "a\nb\r\n\rc");
        assert_eq!(after(before, paste), expected);
    }
}

/// As after all of a file was cut, to be put in again.
#[test]
fn pasted_lines_end_as_the_first_of_them_where_the_file_has_no_ending() {
    for (before, pasted, expected) in [
        ("|", "a\r\nb\r\n", "a\r\nb\r\n|"),
        ("|", "a\nb\r\n", "a\nb\n|"),
        ("a|c", "b\r\n\n", "ab\r\n\r\n|c"),
        ("|", "a\rb\r\n", "a\nb\n|"),
        // What is replaced says how the lines end.
        ("¦a\r\nb|", "c\nd", "c\r\nd|"),
    ] {
        let paste = |text: &Text, selection| paste(text, selection, pasted);
        assert_eq!(after(before, paste), expected, "{pasted:?}");
    }
}

#[test]
fn letters_and_single_characters_are_taken_back_together_and_words_are_not() {
    let heights = Heights {
        row: 20.0,
        fold: 20.0,
        head: 0.0,
        below: 0.0,
        foot: 0.0,
        view: 200.0,
    };
    let (text, selection) = read("a {\n    |\n");
    let mut open = Open::new(RUST, text.clone(), text, Mode::Whole);
    open.select(heights, selection);
    let syntax = Syntax::new(RUST, None);
    let change = |open: &mut Open, command: &dyn Fn(&Text, Selection) -> Typed| {
        let typed = command(open.text(), open.selection());
        open.change(heights, &typed);
        write(open.text(), open.selection())
    };
    for letter in ["}", ".", "f", "e", "r", "r", "y"] {
        change(&mut open, &|text, selection| {
            insert(text, syntax, selection, letter)
        });
    }
    let character = |text: &Text, selection| delete_back(text, selection, Reach::Character);
    let word = |text: &Text, selection| delete_back(text, selection, Reach::Word);
    change(&mut open, &character);
    assert_eq!(change(&mut open, &character), "a {\n}.fer|\n");
    assert_eq!(change(&mut open, &word), "a {\n}.|\n");
    assert_eq!(change(&mut open, &word), "a {\n|\n");
    // Nothing is typed, so there is nothing to take back.
    change(&mut open, &|text, selection| {
        insert(text, syntax, selection, "")
    });
    for expected in [
        "a {\n}.|\n",
        "a {\n}.fer|\n",
        "a {\n}.ferry|\n",
        "a {\n    |\n",
    ] {
        open.undo(heights).unwrap();
        assert_eq!(write(open.text(), open.selection()), expected);
    }
    assert_eq!(open.undo(heights), Err(Unmade::NoStep));
}
