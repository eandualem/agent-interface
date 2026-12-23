use super::*;
use crate::{
    diff,
    open::{Arrived, Open},
    place::Heights,
    rows::{Mode, Row},
};

const HEIGHTS: Heights = Heights {
    row: 20.0,
    fold: 20.0,
    head: 0.0,
    foot: 0.0,
    view: 200.0,
};

fn open(text: &str) -> Open {
    let mut open = Open::new(None, Text::new(text), Text::new(text), Mode::Changed);
    assert!(open.compared(HEIGHTS, open.text().version(), Vec::new()));
    open
}

fn all(open: &Open) -> String {
    open.text().chunks().collect()
}

/// Letter by letter, at the cursor or over what is selected.
fn type_in(open: &mut Open, text: &str) {
    for letter in text.chars() {
        let bytes = open.selection().bytes();
        let typed = Typed {
            selection: Selection::at(bytes.start + letter.len_utf8()),
            edits: vec![(bytes, letter.into())],
            kind: Kind::Typing,
        };
        open.change(HEIGHTS, &typed);
    }
}

fn delete_back(open: &mut Open) {
    let at = open.selection().head;
    let typed = Typed {
        edits: vec![(at - 1..at, String::new())],
        selection: Selection::at(at - 1),
        kind: Kind::DeletingBack,
    };
    open.change(HEIGHTS, &typed);
}

#[test]
fn a_word_is_one_step_and_a_blank_begins_the_next() {
    let mut open = open("");
    type_in(&mut open, "let quay  = 1");
    for text in ["let quay  =", "let quay", "let", ""] {
        assert!(open.undo(HEIGHTS));
        assert_eq!(all(&open), text);
        assert_eq!(open.selection(), Selection::at(text.len()));
    }
    assert!(!open.undo(HEIGHTS));
    for text in ["let", "let quay", "let quay  =", "let quay  = 1"] {
        assert!(open.redo(HEIGHTS));
        assert_eq!(all(&open), text);
        assert_eq!(open.selection(), Selection::at(text.len()));
    }
    assert!(!open.redo(HEIGHTS));
}

#[test]
fn a_step_ends_where_the_person_does_something_else() {
    let mut open = open("");
    let undone = |open: &mut Open| {
        assert!(open.undo(HEIGHTS));
        all(open)
    };
    type_in(&mut open, "ferry");
    delete_back(&mut open);
    delete_back(&mut open);
    type_in(&mut open, "s");
    assert_eq!(undone(&mut open), "fer");
    assert_eq!(undone(&mut open), "ferry");

    // The cursor went elsewhere in between.
    open.select(HEIGHTS, Selection::at(0));
    type_in(&mut open, "a");
    open.select(HEIGHTS, Selection::at(0));
    type_in(&mut open, "b");
    assert_eq!(undone(&mut open), "aferry");
    assert_eq!(undone(&mut open), "ferry");

    // Two commands, each at the place the other left.
    for letter in ["x", "y"] {
        let end = open.text().end();
        let typed = Typed {
            edits: vec![(end..end, letter.to_owned())],
            selection: Selection::at(end + 1),
            kind: Kind::Command,
        };
        open.change(HEIGHTS, &typed);
    }
    assert_eq!(undone(&mut open), "ferryx");

    // Letters typed after Undo are not more of those before it.
    let mut open = self::open("");
    type_in(&mut open, "ab");
    delete_back(&mut open);
    assert_eq!(undone(&mut open), "ab");
    type_in(&mut open, "c");
    assert!(!open.redo(HEIGHTS));
    assert_eq!(undone(&mut open), "ab");
}

#[test]
fn what_was_typed_over_is_selected_again() {
    let mut open = open("a ferry b");
    let selection = Selection { anchor: 7, head: 2 };
    open.select(HEIGHTS, selection);
    type_in(&mut open, "quay");
    assert_eq!(all(&open), "a quay b");
    assert!(open.undo(HEIGHTS));
    assert_eq!(
        (all(&open).as_str(), open.selection()),
        ("a ferry b", selection)
    );
}

#[test]
fn undo_gives_the_same_text_back_and_shows_the_line_it_was_in() {
    let text: String = (0..100).map(|n| format!("line {n};\n")).collect();
    let mut open = open(&text);
    let version = open.text().version();
    open.select(HEIGHTS, Selection::at(open.text().line(50).end));
    type_in(&mut open, "\nferry");
    assert_eq!(open.rows().changes().len(), 1);
    while open.undo(HEIGHTS) {
        let changes = diff::compare(open.base(), open.text());
        assert_eq!(open.rows().changes(), changes);
    }
    assert_eq!(open.text().version(), version);
    assert!(open.rows().changes().is_empty());
    let row = open.rows().row(open.rows().row_of(50));
    assert!(matches!(row, Some(Row::Same { current: 50, .. })));
}

#[test]
fn a_text_from_the_disk_is_never_taken_back() {
    let mut open = open("a\nb\n");
    type_in(&mut open, "x");
    let arrived = Arrived::new(open.base(), open.left(), &Text::new("xa\nb\nagent\n"));
    assert!(open.arrived(HEIGHTS, arrived));
    assert!(!open.undo(HEIGHTS));
    type_in(&mut open, "y");
    assert_eq!(all(&open), "xya\nb\nagent\n");
    assert!(open.undo(HEIGHTS));
    assert!(!open.undo(HEIGHTS));
    assert_eq!(all(&open), "xa\nb\nagent\n");
}
