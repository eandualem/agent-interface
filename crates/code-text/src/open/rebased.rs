//! Another base comes while the file is open, as after a commit.

use super::*;
use crate::undo::Kind;

/// Two rows, so that there is more than the view shows also where most lines are
/// folded away.
const HEIGHTS: Heights = Heights {
    row: 20.0,
    fold: 20.0,
    head: 0.0,
    below: 0.0,
    foot: 0.0,
    view: 40.0,
};

fn numbered(lines: Range<usize>) -> String {
    lines.map(|n| format!("line {n};\n")).collect()
}

fn open(base: &str, text: &str, mode: Mode) -> Open {
    let mut open = Open::new(None, Text::new(base), Text::new(text), mode);
    let changes = diff::compare(open.base(), open.text());
    assert!(open.compared(HEIGHTS, open.text().version(), changes));
    open
}

fn rebase(open: &mut Open, base: &str) {
    let base = Text::new(base);
    let changes = diff::compare(&base, open.text());
    assert!(open.rebase(HEIGHTS, open.text().version(), base, changes.clone()));
    assert_eq!(open.rows().changes(), changes);
    assert!(!open.wants_comparison());
}

fn all(text: &Text) -> String {
    text.chunks().collect()
}

/// The text of the line at the top, and the pixels of it above the edge.
fn top(open: &Open) -> (String, f64) {
    let (row, above) = open.place().at(&open.walk(HEIGHTS));
    let (text, line) = match open.rows().row(row).unwrap() {
        Row::Same { current, .. } | Row::Added { current, .. } => (open.text(), current),
        Row::Removed { base, .. } => (open.base(), base),
        Row::Fold(lines) => panic!("a fold over {lines:?}"),
    };
    (text.slice(text.line(line)).into_owned(), above)
}

#[test]
fn place_selection_and_steps_stay() {
    for mode in [Mode::Changed, Mode::Whole] {
        let before = numbered(0..200).replace("line 50;", "ferry");
        let mut open = open(&numbered(0..200), &before, mode);
        let at = open.text().start_of(150);
        let typed = Typed {
            edits: vec![(at..at, "typed ".to_owned())],
            selection: Selection::at(at),
            kind: Kind::Command,
        };
        open.change(HEIGHTS, &typed);
        let text = all(open.text());
        let selected = open.text().line(152);
        let selection = Selection {
            anchor: selected.end,
            head: selected.start,
        };
        open.scroll_to(HEIGHTS, open.rows().row_of(151), 0, -5.0);
        open.select(HEIGHTS, selection);
        let there = ("line 151;".to_owned(), 5.0);
        assert_eq!(top(&open), there);

        // The ferry is in the commit, with two lines that are not here.
        rebase(&mut open, &("new\nnew\n".to_owned() + &before));
        assert_eq!((open.mode(), open.rows().mode()), (mode, mode));
        assert_eq!(top(&open), there, "{mode:?}");
        assert_eq!((all(open.text()), open.selection()), (text, selection));
        open.undo(HEIGHTS).unwrap();
        assert_eq!(all(open.text()), before);
    }
}

#[test]
fn what_stands_below_a_line_taken_out_stays_at_its_height() {
    let base = numbered(0..100);
    let text = base.replace("line 10;\nline 11;\nline 12;\n", "");
    let mut open = open(&base, &text, Mode::Changed);
    let row = open.rows().row_of_removed(11).unwrap();
    open.scroll_to(HEIGHTS, row, 0, -5.0);
    let there = ("line 11;".to_owned(), 5.0);
    assert_eq!(top(&open), there);
    // It is still taken out, and has another number.
    rebase(&mut open, &("new\n".to_owned() + &base));
    assert_eq!(top(&open), there);
    // The commit has taken it out. Two rows further down is line 13 still.
    rebase(&mut open, &text.replace("line 14;", "ferry"));
    assert_eq!(top(&open), ("line 8;".to_owned(), 5.0));
}

/// As they are kept in lines of the base, another one would open others.
#[test]
fn folds_that_were_opened_close_but_not_over_the_cursor() {
    let text = numbered(0..300).replace("line 100;", "ferry");
    let text = text.replace("line 200;", "ferry");
    let mut open = open(&numbered(0..300), &text, Mode::Changed);
    let hidden = |open: &Open, line: usize| {
        let row = open.rows().row(open.rows().row_of(line));
        matches!(row, Some(Row::Fold(_)))
    };
    open.unfold(50);
    open.unfold(150);
    open.select(HEIGHTS, Selection::at(open.text().start_of(150)));
    rebase(&mut open, &("new\n".repeat(100) + &numbered(0..300)));
    assert!(hidden(&open, 50) && !hidden(&open, 150) && hidden(&open, 250));
}

#[test]
fn a_base_compared_with_another_text_does_not_go_in() {
    let mut open = open("one\n", "two\n", Mode::Changed);
    let version = open.text().version();
    open.edit(HEIGHTS, &[(0..0, "typed ")], Selection::default());
    let base = Text::new("two\n");
    assert!(!open.rebase(HEIGHTS, version, base, Vec::new()));
    assert_eq!(all(open.base()), "one\n");
    assert_eq!(open.rows().changes().len(), 1);
}
