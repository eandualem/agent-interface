use super::*;
use crate::{
    diff,
    open::{Arrived, Open},
    place::Heights,
    rows::Mode,
    typing::Reach,
    undo::{Kind, Typed},
    wraps::{Room, Widths},
};

const HEIGHTS: Heights = Heights {
    row: 20.0,
    fold: 20.0,
    head: 0.0,
    below: 0.0,
    foot: 0.0,
    view: 200.0,
};

fn open(base: &str, text: &str, mode: Mode) -> Open {
    let mut open = Open::new(None, Text::new(base), Text::new(text), mode);
    let changes = diff::compare(open.base(), open.text());
    assert!(open.compared(HEIGHTS, open.text().version(), changes));
    open
}

/// A text with a `|` in it, and the cursor there.
fn at(marked: &str) -> Open {
    let text = marked.replace('|', "");
    let mut open = open(&text, &text, Mode::Whole);
    open.select(HEIGHTS, Selection::at(marked.find('|').unwrap()));
    open
}

fn marked(open: &Open) -> String {
    let mut text: String = open.text().chunks().collect();
    text.insert(open.selection().head, '|');
    text
}

fn go(open: &mut Open, motion: Motion) -> usize {
    open.go(HEIGHTS, motion, false);
    assert_eq!(open.selection().anchor, open.selection().head);
    open.selection().head
}

/// The text with a `|` wherever the cursor comes to stand, from `start` until
/// it moves no more.
fn stops(text: &str, start: Motion, motion: Motion) -> String {
    let mut open = open(text, text, Mode::Whole);
    let mut stops = vec![go(&mut open, start)];
    loop {
        let stop = go(&mut open, motion);
        if stops.last() == Some(&stop) {
            break;
        }
        stops.push(stop);
    }
    stops.sort_unstable();
    let mut text = text.to_owned();
    for stop in stops.into_iter().rev() {
        text.insert(stop, '|');
    }
    text
}

#[test]
fn left_and_right_stop_at_every_whole_character_and_once_at_a_line_ending() {
    let expected = "\u{feff}|q|y|\r\n|\r\n|e\u{301}|t|\n|👩\u{200d}💻|\t|界|\n|";
    let text = expected.replace('|', "");
    assert_eq!(stops(&text, Motion::Start, Motion::Right), expected);
    assert_eq!(stops(&text, Motion::End, Motion::Left), expected);
}

/// A sign put into a Hindi word joins the letters on both sides of it, and the
/// cursor stays behind the sign, inside what is one character now.
#[test]
fn left_from_inside_a_character_goes_to_its_start_and_no_further() {
    let typed = || {
        let mut open = at("शक|ति");
        let (syntax, selection) = (open.syntax(), open.selection());
        let sign = open
            .pairs()
            .insert(open.text(), syntax, selection, "\u{94d}");
        open.change(HEIGHTS, &sign);
        assert_eq!(open.selection(), Selection::at(9));
        open
    };
    let left = go(&mut typed(), Motion::Left);

    let mut open = typed();
    open.go(HEIGHTS, Motion::Left, true);
    let (pairs, selection) = (open.pairs(), open.selection());
    let gone = pairs.delete_back(open.text(), selection, Reach::Character);
    open.change(HEIGHTS, &gone);
    assert_eq!((left, marked(&open).as_str()), (3, "श|ति"));
}

#[test]
fn words_end_to_the_right_and_start_to_the_left() {
    for (right, left) in [
        (
            "|   /*| Just| some|   more|   text| a|+=| 3| +5|-3| +| 7| */|  |",
            "|   |/* |Just |some   |more   |text |a|+= |3 |+|5-|3 |+ |7 |*/  |",
        ),
        (
            "|let| ferry|.cross_to|();|\n|\n  |\n    }|\r\n    cafe\u{301}| 渡し船|",
            "|let |ferry.|cross_to|();\n|\n|  \n|    |}\r\n|    |cafe\u{301} |渡し船|",
        ),
        ("\u{feff}|use| quay|", "\u{feff}|use |quay|"),
    ] {
        let text = right.replace('|', "");
        assert_eq!(stops(&text, Motion::Start, Motion::WordRight), right);
        assert_eq!(stops(&text, Motion::End, Motion::WordLeft), left);
    }
    // Between two signs that stand together, each is one of several.
    for (motion, after) in [
        (Motion::WordLeft, "ferry|()quay"),
        (Motion::WordRight, "ferry()|quay"),
    ] {
        let mut open = at("ferry(|)quay");
        go(&mut open, motion);
        assert_eq!(marked(&open), after);
    }
}

#[test]
fn the_start_of_a_line_is_first_where_its_words_begin() {
    for (before, once, twice) in [
        ("a\n\t  fer|ry\n", "a\n\t  |ferry\n", "a\n|\t  ferry\n"),
        ("a\n| ferry\n", "a\n |ferry\n", "a\n| ferry\n"),
        ("a\n  | \n", "a\n|   \n", "a\n|   \n"),
        ("\u{feff}  a|", "\u{feff}  |a", "\u{feff}|  a"),
    ] {
        let mut open = at(before);
        go(&mut open, Motion::LineStart);
        assert_eq!(marked(&open), once);
        go(&mut open, Motion::LineStart);
        assert_eq!(marked(&open), twice);
    }
    let mut open = at("a\n fe|rry\r\n");
    go(&mut open, Motion::LineEnd);
    assert_eq!(marked(&open), "a\n ferry|\r\n");
}

#[test]
fn up_and_down_keep_the_column_they_came_from() {
    let mut open = at("0123456|89\n\n\t\t89\n界界界界界\n0123\n");
    for after in [
        "012345689\n|\n\t\t89\n界界界界界\n0123\n",
        // A tab ends at column 8, one off, and starts at 4, three off.
        "012345689\n\n\t\t|89\n界界界界界\n0123\n",
        // Between the columns 6 and 8 the one before.
        "012345689\n\n\t\t89\n界界界|界界\n0123\n",
        "012345689\n\n\t\t89\n界界界界界\n0123|\n",
        "012345689\n\n\t\t89\n界界界界界\n0123\n|",
        "012345689\n\n\t\t89\n界界界界界\n0123\n|",
    ] {
        go(&mut open, Motion::Down(1));
        assert_eq!(marked(&open), after);
    }

    let mut open = at("01234\n0\n01|234");
    go(&mut open, Motion::Down(1));
    assert_eq!(marked(&open), "01234\n0\n01234|", "no line below");
    go(&mut open, Motion::Up(1));
    go(&mut open, Motion::Up(1));
    assert_eq!(marked(&open), "01|234\n0\n01234");
    go(&mut open, Motion::Up(1));
    assert_eq!(marked(&open), "|01234\n0\n01234", "no line above");

    // Anything else in between, and the column is the one the cursor is at.
    let mut open = at("01234|\n0\n01234\n");
    go(&mut open, Motion::Down(1));
    let typed = Typed {
        edits: vec![(7..8, String::new())],
        selection: open.selection(),
        kind: Kind::DeletingForward,
    };
    open.change(HEIGHTS, &typed);
    assert_eq!(marked(&open), "01234\n0|01234\n");
    go(&mut open, Motion::Up(1));
    assert_eq!(marked(&open), "0|1234\n001234\n");
}

#[test]
fn a_selection_is_drawn_along_or_left_at_the_end_the_key_points_to() {
    let text = "one two\nthree four\nfive\n";
    let selection = Selection {
        anchor: 13,
        head: 4,
    };
    for (motion, left_at, head) in [
        (Motion::Left, 4, 3),
        (Motion::Right, 13, 5),
        (Motion::WordLeft, 0, 0),
        (Motion::LineEnd, 7, 7),
        (Motion::Up(1), 0, 0),
        (Motion::Down(1), 23, 12),
        (Motion::End, 24, 24),
    ] {
        let mut open = open(text, text, Mode::Whole);
        open.select(HEIGHTS, selection);
        assert_eq!(go(&mut open, motion), left_at, "{motion:?}");
        open.select(HEIGHTS, selection);
        open.go(HEIGHTS, motion, true);
        assert_eq!(open.selection(), Selection { head, ..selection });
    }
}

fn numbered(lines: Range<usize>) -> String {
    lines.map(|n| format!("line {n:02}\n")).collect()
}

/// Forty lines in the place of those there were. Lines 20 to 22 are new, for
/// two that were taken out, and one more was taken out at the end.
fn forty() -> Open {
    let text = numbered(0..20) + "new\nnew\nnew\n" + &numbered(23..40);
    let base = numbered(0..20) + "old\nold\n" + &numbered(23..40) + "old\n";
    let open = open(&base, &text, Mode::Changed);
    assert_eq!(open.rows().row(0), Some(Row::Fold(0..17)));
    assert_eq!(open.rows().row(12), Some(Row::Fold(26..37)));
    open
}

fn line(open: &Open) -> usize {
    open.text().line_of(open.selection().head)
}

#[test]
fn up_and_down_step_over_folds_and_lines_taken_out() {
    let mut open = forty();
    let rows = open.rows().count_rows();
    let start = open.text().line(17).start;
    open.select(HEIGHTS, Selection::at(start));
    let lines = [18, 19, 20, 21, 22, 23, 24, 25, 37, 38, 39, 40];
    for expected in lines {
        go(&mut open, Motion::Down(1));
        assert_eq!(line(&open), expected);
    }
    assert_eq!(open.selection().head, open.text().end());
    for expected in lines.into_iter().rev().skip(1).chain([17, 17]) {
        go(&mut open, Motion::Up(1));
        assert_eq!(line(&open), expected);
    }
    assert_eq!(open.rows().count_rows(), rows, "all folds are closed");

    // A page counts every row, and ends at a line.
    open.select(HEIGHTS, Selection::at(start));
    for (motion, expected) in [
        (Motion::Down(4), 20),
        (Motion::Down(6), 37),
        (Motion::Down(50), 40),
        (Motion::Up(5), 25),
        (Motion::Up(6), 19),
        (Motion::Up(50), 17),
    ] {
        go(&mut open, motion);
        assert_eq!(line(&open), expected, "{motion:?}");
    }
}

#[test]
fn a_fold_opens_where_the_cursor_goes_into_it() {
    let mut open = forty();
    open.select(HEIGHTS, Selection::at(open.text().line(17).start));
    go(&mut open, Motion::Left);
    assert_eq!(line(&open), 16);
    let row = |open: &Open, line| open.rows().row(open.rows().row_of(line));
    assert!(matches!(
        row(&open, 16),
        Some(Row::Same { current: 16, .. })
    ));
    assert_eq!(row(&open, 30), Some(Row::Fold(26..37)));
    go(&mut open, Motion::Start);
    assert!(matches!(row(&open, 0), Some(Row::Same { current: 0, .. })));

    // Where nothing is folded away, going through the file opens nothing for
    // later.
    let mut open = forty();
    open.set_mode(Mode::Whole);
    go(&mut open, Motion::Start);
    for _ in 0..40 {
        go(&mut open, Motion::Down(1));
    }
    assert_eq!(open.selection().head, open.text().end());
    open.set_mode(Mode::Changed);
    assert_eq!(open.rows().row(0), Some(Row::Fold(0..17)));
}

#[test]
fn the_last_line_seen_is_where_down_ends_without_a_line_feed() {
    let text = numbered(0..40);
    let text = text.trim_end();
    let mut open = open(&text.replace("line 05", "old"), text, Mode::Changed);
    assert_eq!(open.rows().row_of(9), open.rows().count_rows() - 1);
    open.select(HEIGHTS, Selection::at(open.text().line(7).start));
    for _ in 0..3 {
        go(&mut open, Motion::Down(1));
    }
    assert_eq!(open.selection().head, open.text().line(8).end);
}

#[test]
fn a_text_without_lines_has_one_place() {
    for text in ["", "\u{feff}"] {
        for base in ["", "old\nold\n"] {
            let mut open = open(base, text, Mode::Changed);
            for motion in [
                Motion::Left,
                Motion::Right,
                Motion::WordLeft,
                Motion::WordRight,
                Motion::LineStart,
                Motion::LineEnd,
                Motion::Up(1),
                Motion::Down(1),
                Motion::Start,
                Motion::End,
            ] {
                assert_eq!(go(&mut open, motion), text.len(), "{motion:?}");
            }
        }
    }
}

#[test]
fn nothing_is_put_before_the_mark_a_file_starts_with() {
    let mut open = open("quay\n", "\u{feff}quay\n", Mode::Changed);
    assert_eq!(open.selection(), Selection::at(3));
    let end = open.text().end();
    open.select(
        HEIGHTS,
        Selection {
            anchor: end,
            head: 0,
        },
    );
    assert_eq!(open.selection().bytes(), 3..end);

    let mut open = self::open("quay\n", "quay\n", Mode::Changed);
    let arrived = Arrived::new(open.base(), open.left(), &Text::new("\u{feff}ferry\n"));
    assert!(open.arrived(HEIGHTS, arrived));
    assert_eq!(open.selection(), Selection::at(3));
}

const ROOM: usize = 20;

/// Some words of four letters, each with a space behind it. Four of them fit
/// on a screen line.
fn words(numbers: Range<usize>) -> String {
    numbers.map(|n| format!("w{n:03} ")).collect()
}

fn broken(base: &str, text: &str, mode: Mode) -> Open {
    let mut open = open(base, text, mode);
    open.set_room(Some(Room {
        columns: ROOM,
        wide: 2.0,
        widths: Widths::default(),
    }));
    open
}

/// What stands on the screen line the cursor is on.
fn on(open: &Open) -> String {
    let (byte, walk) = (open.selection().head, open.walk(HEIGHTS));
    let on = screen_line(open.text(), walk.room, byte, open.side());
    open.text().slice(on).into_owned()
}

/// The screen lines the cursor comes to until it moves no more.
fn way(open: &mut Open, motion: Motion) -> Vec<String> {
    let place = |open: &Open| (open.selection().head, open.side());
    let mut way = vec![on(open)];
    loop {
        let before = place(open);
        go(open, motion);
        if place(open) == before {
            return way;
        }
        way.push(on(open));
    }
}

/// Through lines of different lengths, from the longest column as well.
#[test]
fn up_and_down_stop_once_at_every_screen_line() {
    let lines = [
        "above".to_owned(),
        words(0..30),
        String::new(),
        "\tw w w w w w w w w w".to_owned(),
        "漢字".repeat(20),
        words(30..42).trim_end().to_owned(),
        words(90..94),
    ];
    let text = lines.join("\n") + "\n";
    let mut open = broken(&text, &text, Mode::Whole);
    // All of them, by asking for one after the other.
    let mut all = Vec::new();
    for line in 0..=open.text().lines() {
        let (text, room) = (open.text(), open.walk(HEIGHTS).room);
        let line = text.line(line);
        let mut on = screen_line(text, room, line.start, Side::Before);
        all.push(text.slice(on.clone()).into_owned());
        while on.end < line.end {
            on = screen_line(text, room, on.end, Side::After);
            all.push(text.slice(on.clone()).into_owned());
        }
    }
    assert_eq!(all.len(), 1 + 8 + 1 + 2 + 4 + 3 + 1 + 1, "{all:?}");
    for column in [0, 3, 11, ROOM] {
        let start = open.text().start_of(1);
        open.select(HEIGHTS, Selection::at(start + column));
        if column == ROOM {
            // As a click to the right of the break.
            open.set_side(Side::Before);
        }
        assert_eq!(way(&mut open, Motion::Down(1)), all[1..], "from {column}");

        let start = open.text().start_of(6);
        open.select(HEIGHTS, Selection::at(start + column));
        let mut wanted = all[..all.len() - 1].to_vec();
        wanted.reverse();
        if column > 0 {
            // At the first one there is still its start to go to.
            wanted.push("above".to_owned());
        }
        assert_eq!(way(&mut open, Motion::Up(1)), wanted, "from {column}");
        assert_eq!(open.selection(), Selection::at(0));
    }
}

/// Four screen lines: `w000` to `w002`, up to `w006`, up to `w010`, and `w011`.
fn indented() -> Open {
    let text = "  ".to_owned() + &words(0..12) + "\n";
    broken(&text, &text, Mode::Whole)
}

fn find(open: &Open, word: &str) -> usize {
    let text = open.text().slice(0..open.text().end());
    text.find(word).unwrap()
}

#[test]
fn home_and_end_stay_on_the_screen_line() {
    let mut open = indented();
    let middle = find(&open, "w005") + 2;
    open.select(HEIGHTS, Selection::at(middle));
    let second = "w003 w004 w005 w006 ";
    for (motion, word) in [(Motion::LineEnd, "w007"), (Motion::LineStart, "w003")] {
        for _ in 0..2 {
            let head = go(&mut open, motion);
            assert_eq!((head, on(&open).as_str()), (find(&open, word), second));
        }
    }
    // Only the first one starts with the blanks of the line.
    let word = find(&open, "w001");
    open.select(HEIGHTS, Selection::at(word));
    for (motion, wanted) in [
        (Motion::LineEnd, find(&open, "w003")),
        (Motion::LineStart, 2),
        (Motion::LineStart, 0),
        (Motion::LineStart, 2),
    ] {
        assert_eq!(go(&mut open, motion), wanted, "{motion:?}");
        assert_eq!(on(&open), "  w000 w001 w002 ");
    }
}

#[test]
fn the_side_of_a_break_is_kept_until_something_else_happens() {
    let mut open = indented();
    let place = find(&open, "w007");
    let (second, third) = ("w003 w004 w005 w006 ", "w007 w008 w009 w010 ");
    let click = |open: &mut Open| {
        open.select(HEIGHTS, Selection::at(place));
        assert_eq!(on(open), third, "the side is gone");
        open.set_side(Side::Before);
        assert_eq!(on(open), second);
    };
    click(&mut open);
    assert_eq!(go(&mut open, Motion::LineEnd), place);
    assert_eq!(on(&open), second);
    go(&mut open, Motion::Up(1));
    assert_eq!(on(&open), "  w000 w001 w002 ");
    for wanted in [second, third] {
        go(&mut open, Motion::Down(1));
        assert_eq!(on(&open), wanted);
    }
    click(&mut open);
    // Up from the start of a screen line is to the start of the one above.
    open.set_side(Side::After);
    assert_eq!(go(&mut open, Motion::Up(1)), find(&open, "w003"));

    click(&mut open);
    let typed = Typed {
        edits: vec![(place..place, "x".to_owned())],
        selection: Selection::at(place + 1),
        kind: Kind::Typing,
    };
    open.change(HEIGHTS, &typed);
    assert_eq!(open.side(), Side::After);
    assert!(on(&open).starts_with("xw007 "), "{}", on(&open));
}

#[test]
fn up_and_down_cross_lines_taken_out_and_a_page_counts_their_screen_lines() {
    let text = words(0..8) + "\n" + &words(20..28) + "\n";
    let base = words(0..8) + "\n" + &words(40..52) + "\n" + &words(20..28) + "\n";
    let mut open = broken(&base, &text, Mode::Changed);
    assert!(matches!(open.rows().row(1), Some(Row::Removed { .. })));
    open.select(HEIGHTS, Selection::at(2));
    let (above, below) = ("w004 w005 w006 w007 ", "w020 w021 w022 w023 ");
    for (motion, wanted) in [
        (Motion::Down(1), above),
        (Motion::Down(1), below),
        (Motion::Up(1), above),
        (Motion::Up(1), "w000 w001 w002 w003 "),
        // One of the line itself and two of the three taken out.
        (Motion::Down(3), below),
        (Motion::Down(1), "w024 w025 w026 w027 "),
        // One of the line itself and all three.
        (Motion::Up(4), above),
    ] {
        go(&mut open, motion);
        assert_eq!(on(&open), wanted, "{motion:?}");
        assert_eq!(
            open.text().stop(open.selection().head),
            open.selection().head
        );
    }
}
