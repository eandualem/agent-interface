use super::*;
use crate::{
    diff::{self, compare},
    open::Open,
    place::Heights,
    rows::Mode,
};

/// As many as are not compared before a frame, with those in their place.
fn many(name: &str, lines: usize) -> String {
    (0..lines).map(|n| format!("{name} {n}\n")).collect()
}

#[test]
fn a_text_whose_changes_are_put_back_one_by_one_is_the_base() {
    for (base, text) in [
        ("a\nb\nc\nd\ne\n", "a\nB\nc\nD\nDD\ne\n"),
        // Only taken out, and only put in.
        ("a\nb\nc\nd\n", "a\nc\nnew\nd\n"),
        // A mark at the start of both, or of one of them.
        ("\u{feff}a\nb\n", "\u{feff}A\nb\n"),
        ("\u{feff}a\nb\n", "a\nb\n"),
        ("a\nb\n", "\u{feff}a\nb\n"),
        // At the last line, with a line feed at its end and without.
        ("a\nb\n", "A\nb"),
        ("a\nb", "A\nb\n"),
        ("a\nb", "A\nb\nc\n"),
        ("a\nb\nc", "a\nb"),
        ("a\n", "a\nb"),
        ("a\r\nb\r\nc\r\n", "a\r\nb\nc\r\n"),
        ("a\nb\nc\n", "a\r\nb\nc\r\n"),
        ("a\n", ""),
        ("", "a\nb"),
    ] {
        let base = Text::new(base);
        for is_last_first in [false, true] {
            let mut text = Text::new(text);
            let mut rows = Rows::new(Mode::Changed, compare(&base, &text), text.lines());
            while let Some(last) = rows.changes().len().checked_sub(1) {
                let number = if is_last_first { last } else { 0 };
                let typed = put_back(&base, &text, &rows.changes()[number]);
                let edited = text.edit(&typed.edits);
                assert!(diff::follow(&mut rows, &base, &edited));
                assert_eq!(rows.changes().len(), last, "one is gone");
                let wanted = compare(&base, &text);
                assert_eq!(rows.changes(), wanted);
                let wanted = Rows::new(Mode::Changed, wanted, text.lines());
                assert_eq!(rows.count_rows(), wanted.count_rows());
            }
            assert!(text.is_same(&base), "{text:?} of {base:?}");
        }
    }
}

/// They are more than is compared before a frame, and with one unchanged line between
/// them both would stand as one change until all is compared.
#[test]
fn the_change_below_a_very_long_one_only_moves_as_that_is_put_back() {
    let base = Text::new(&(many("old", 650) + "same\nx\n"));
    let mut text = Text::new(&(many("new", 600) + "same\ny\n"));
    let mut rows = Rows::new(Mode::Changed, compare(&base, &text), text.lines());
    let typed = put_back(&base, &text, &rows.changes()[0]);
    let edited = text.edit(&typed.edits);
    assert!(diff::follow(&mut rows, &base, &edited));
    let below = Hunk {
        base: 651..652,
        current: 651..652,
    };
    assert_eq!(rows.changes(), [below]);
}

/// The same lines are replaced, by as many bytes.
#[test]
fn other_lines_in_the_place_of_a_change_are_a_change() {
    let base = Text::new("a\nbb\nc\n");
    let mut text = Text::new("a\nxx\nc\n");
    let mut rows = Rows::new(Mode::Changed, compare(&base, &text), text.lines());
    let edited = text.edit(&[(2..5, "yy\n")]);
    assert!(diff::follow(&mut rows, &base, &edited));
    assert_eq!(rows.changes(), compare(&base, &text));
    assert_eq!(rows.changes().len(), 1);
}

#[test]
fn a_change_that_is_put_back_is_one_step_and_nothing_waits_for_it() {
    const HEIGHTS: Heights = Heights {
        row: 20.0,
        fold: 20.0,
        head: 0.0,
        below: 0.0,
        foot: 0.0,
        view: 200.0,
    };
    let (base, text) = (
        many("old", 600) + "same\nx\n",
        many("new", 600) + "same\ny\n",
    );
    let mut open = Open::new(None, Text::new(&base), Text::new(&text), Mode::Changed);
    let changes = compare(open.base(), open.text());
    assert!(open.compared(HEIGHTS, open.text().version(), changes));
    let all = |open: &Open| open.text().slice(0..open.text().end()).into_owned();

    let last = open.rows().changes()[1].clone();
    let start = open.text().start_of(last.current.start);
    let typed = put_back(open.base(), open.text(), &last);
    open.change(HEIGHTS, &typed);
    assert_eq!(open.selection(), Selection::at(start));
    let typed = put_back(open.base(), open.text(), &open.rows().changes()[0]);
    open.change(HEIGHTS, &typed);
    assert_eq!(all(&open), base);
    assert_eq!(open.selection(), Selection::at(0));
    assert!(!open.wants_comparison());

    open.undo(HEIGHTS).unwrap();
    assert_eq!(all(&open), many("new", 600) + "same\nx\n");
    open.undo(HEIGHTS).unwrap();
    assert_eq!(all(&open), text);
}
