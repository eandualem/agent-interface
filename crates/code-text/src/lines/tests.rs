use super::*;
use crate::marked::after;

const RUST: Option<Language> = Some(Language::Rust);
const PYTHON: Option<Language> = Some(Language::Python);

type Command = fn(&Text, Selection) -> Typed;

fn check(command: Command, cases: &[(&str, &str)]) {
    for (before, expected) in cases {
        assert_eq!(after(before, command), *expected, "{before:?}");
    }
}

#[test]
fn comments_are_made_and_taken_back() {
    for (language, plain, commented) in [
        (RUST, "    a|\r\n", "    // a|\r\n"),
        (PYTHON, "|a", "# |a"),
        (RUST, "¦a {\n    b\n\n}|\n", "¦// a {\n//     b\n\n// }|\n"),
        (RUST, "{\n¦    a\n\t\tb\n|}", "{\n¦  //   a\n\t\t// b\n|}"),
        // One of them is no comment yet.
        (RUST, "¦// a\nb|", "¦// // a\n// b|"),
        // These say something else.
        (RUST, "/// a|", "// /// a|"),
        (PYTHON, "#!/bin/a|", "# #!/bin/a|"),
        (RUST, "a\n  |\n", "a\n  // |\n"),
    ] {
        let syntax = Syntax::new(language, None);
        let command = |text: &Text, selection| comment(text, syntax, selection);
        assert_eq!(after(plain, command), commented);
        assert_eq!(after(commented, command), plain);
    }
    // Made by hand, without a blank.
    for (language, commented, plain) in [
        (RUST, "  //a|", "  a|"),
        (PYTHON, "#/usr/bin/ferry --all|", "/usr/bin/ferry --all|"),
    ] {
        let syntax = Syntax::new(language, None);
        let command = |text: &Text, selection| comment(text, syntax, selection);
        assert_eq!(after(commented, command), plain);
    }
    let syntax = Syntax::new(None, None);
    let command = |text: &Text, selection| comment(text, syntax, selection);
    assert_eq!(after("a|", command), "a|");
}

#[test]
fn lines_change_places_and_the_last_ending_stays_where_it_is() {
    // Both ways: the second is the first with the lines moved down.
    for (above, below) in [
        ("a\nb|b\nc\n", "a\nc\nb|b\n"),
        ("a|\r\nb", "b\r\na|"),
        ("a\n|\nb\n", "a\nb\n|\n"),
        ("a¦a\r\nb|\nc\r\nd", "c\na¦a\r\nb|\r\nd"),
        ("\u{feff}|a\nb", "\u{feff}b\n|a"),
    ] {
        check(move_down, &[(above, below)]);
        check(move_up, &[(below, above)]);
    }
    // A selection that reaches to the start of the next line.
    check(move_down, &[("a\n¦b\nc\n|d", "a\nd\n¦b\nc|")]);
    check(move_up, &[("a\n¦b\r\n|c", "¦b\n|a\r\nc")]);
    check(move_down, &[("a\nb|\n", "a\nb|\n"), ("a\n|", "a\n|")]);
    check(move_up, &[("|a\nb", "|a\nb"), ("a\n|", "a\n|")]);
}

#[test]
fn a_copy_goes_above_or_below() {
    check(
        copy_down,
        &[
            ("a|b", "ab\na|b"),
            ("¦a\r\nb|\n", "a\r\nb\n¦a\r\nb|\n"),
            ("a\r\nb|", "a\r\nb\r\nb|"),
            ("a\n|", "a\n|"),
        ],
    );
    check(
        copy_up,
        &[("a|b", "a|b\nab"), ("\u{feff}|a\n", "\u{feff}|a\na\n")],
    );
}

#[test]
fn deleting_a_line_leaves_the_cursor_in_its_column() {
    check(
        delete,
        &[
            ("a\nb|b\nccc\n", "a\nc|cc\n"),
            ("¦a\nb|\nc", "c|"),
            ("a\nb|\n", "a\n|"),
            ("aa\r\nb|", "a|a"),
            ("ab|", "|"),
            ("\u{feff}a|\n", "\u{feff}|"),
            ("a\n|", "a\n|"),
        ],
    );
}

/// What is put back without a move of the cursor gives the same file again, but where
/// the line had no ending: it is above the other one then.
#[test]
fn a_line_that_was_cut_goes_in_above_the_one_of_the_cursor() {
    for (before, words, without, again) in [
        ("a\nb|b\nc\n", "bb\n", "a\nc|\n", "a\nbb\nc|\n"),
        ("a\nb|\n", "b\n", "a\n|", "a\nb\n|"),
        // The file has no ending to go by any more, but the line has.
        ("a\r\nb|", "b\r\n", "a|", "b\r\na|"),
        ("b|\r\n", "b\r\n", "|", "b\r\n|"),
        ("|a", "a\n", "|", "a\n|"),
        ("\u{feff}a|\nb", "a\n", "\u{feff}b|", "\u{feff}a\nb|"),
    ] {
        let mut line = None;
        let command = |text: &Text, selection: Selection| {
            let (words, typed) = cut(text, selection.head).unwrap();
            line = Some(words);
            typed
        };
        assert_eq!(after(before, command), without);
        let line = line.unwrap();
        assert_eq!(line, words, "{before:?}");
        let command = |text: &Text, selection: Selection| paste(text, selection.head, &line);
        assert_eq!(after(without, command), again);
    }
    let text = Text::new("a\n");
    assert!(cut(&text, text.end()).is_none(), "there is no line");
}

#[test]
fn joined_lines_have_one_blank_between_them() {
    check(
        join,
        &[
            ("a  |\r\n   b\nc\n", "a| b\nc\n"),
            ("¦a\n\n  b\nc|\n", "¦a b c|\n"),
            ("  |\n  b\n", "|  b\n"),
            ("a|\n\nb", "a|\nb"),
            ("a\nb|\n", "a\nb|\n"),
        ],
    );
}
