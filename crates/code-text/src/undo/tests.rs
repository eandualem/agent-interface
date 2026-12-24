use super::*;
use crate::{
    diff, lines,
    marked::write,
    open::{Arrived, Open},
    place::Heights,
    rows::{Mode, Row},
};

const HEIGHTS: Heights = Heights {
    row: 20.0,
    fold: 20.0,
    head: 0.0,
    below: 0.0,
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

/// The text with the cursor in it.
fn now(open: &Open) -> String {
    write(open.text(), open.selection())
}

fn arrive(open: &mut Open, text: &str) {
    let arrived = Arrived::new(open.base(), open.left(), &Text::new(text));
    assert!(open.arrived(HEIGHTS, arrived));
}

fn type_at(open: &mut Open, byte: usize, text: &str) {
    open.select(HEIGHTS, Selection::at(byte));
    type_in(open, text);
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

/// As an input method does it: a letter goes in, and then nothing in its place.
fn compose_and_give_up(open: &mut Open) {
    let at = open.selection().head;
    for (bytes, letters) in [(at..at, "n"), (at..at + 1, "")] {
        let typed = Typed {
            selection: Selection::at(at + letters.len()),
            edits: vec![(bytes, letters.to_owned())],
            kind: Kind::Typing,
        };
        open.change(HEIGHTS, &typed);
    }
}

#[test]
fn a_word_is_one_step_and_a_blank_begins_the_next() {
    let mut open = open("");
    type_in(&mut open, "let quay  = 1");
    for text in ["let quay  =", "let quay", "let", ""] {
        open.undo(HEIGHTS).unwrap();
        assert_eq!(all(&open), text);
        assert_eq!(open.selection(), Selection::at(text.len()));
    }
    assert_eq!(open.undo(HEIGHTS), Err(Unmade::NoStep));
    for text in ["let", "let quay", "let quay  =", "let quay  = 1"] {
        open.redo(HEIGHTS).unwrap();
        assert_eq!(all(&open), text);
        assert_eq!(open.selection(), Selection::at(text.len()));
    }
    assert_eq!(open.redo(HEIGHTS), Err(Unmade::NoStep));
}

#[test]
fn a_step_ends_where_the_person_does_something_else() {
    let mut open = open("");
    let undone = |open: &mut Open| {
        open.undo(HEIGHTS).unwrap();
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
    assert_eq!(open.redo(HEIGHTS), Err(Unmade::NoStep));
    assert_eq!(undone(&mut open), "ab");
}

#[test]
fn what_was_composed_and_given_up_costs_no_undo() {
    let mut open = open("one two");
    compose_and_give_up(&mut open);
    assert_eq!(open.undo(HEIGHTS), Err(Unmade::NoStep));

    let mut open = self::open("one two");
    let version = open.text().version();
    type_at(&mut open, 3, "s");
    open.select(HEIGHTS, Selection::at(0));
    compose_and_give_up(&mut open);
    open.undo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "one| two");
    assert_eq!(open.text().version(), version, "the very text of before");
    open.redo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "ones| two");
    assert_eq!(open.redo(HEIGHTS), Err(Unmade::NoStep));
}

#[test]
fn what_was_typed_over_is_selected_again() {
    let mut open = open("a ferry b");
    let selection = Selection { anchor: 7, head: 2 };
    open.select(HEIGHTS, selection);
    type_in(&mut open, "quay");
    assert_eq!(all(&open), "a quay b");
    open.undo(HEIGHTS).unwrap();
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
    while open.undo(HEIGHTS).is_ok() {
        let changes = diff::compare(open.base(), open.text());
        assert_eq!(open.rows().changes(), changes);
    }
    assert_eq!(open.text().version(), version);
    assert!(open.rows().changes().is_empty());
    let row = open.rows().row(open.rows().row_of(50));
    assert!(matches!(row, Some(Row::Same { current: 50, .. })));
}

#[test]
fn what_an_agent_wrote_stays_when_a_step_is_taken_back() {
    let mut open = open("a\nb\nc\n");
    type_at(&mut open, 3, "xy");
    arrive(&mut open, "new\na\nnew\nbxy\nnew\nc\nnew\n");
    let version = open.text().version();
    open.undo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "new\na\nnew\nb|\nnew\nc\nnew\n");
    assert_eq!(open.undo(HEIGHTS), Err(Unmade::NoStep));
    open.redo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "new\na\nnew\nbxy|\nnew\nc\nnew\n");
    assert_eq!(open.text().version(), version);
}

#[test]
fn texts_from_the_disk_come_between_steps_and_beside_those_taken_back() {
    let mut open = open("a\nb\nc\n");
    type_at(&mut open, 1, "x");
    arrive(&mut open, "ax\nb\nc\n1\n");
    type_at(&mut open, 4, "y");
    arrive(&mut open, "ax\nby\nc\n1\n2\n");
    open.undo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "ax\nb|\nc\n1\n2\n");
    arrive(&mut open, "0\nax\nb\nc\n1\n2\n");
    open.undo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "0\na|\nb\nc\n1\n2\n");
    open.redo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "0\nax|\nb\nc\n1\n2\n");
    open.redo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "0\nax\nby|\nc\n1\n2\n");
    assert_eq!(open.redo(HEIGHTS), Err(Unmade::NoStep));
}

#[test]
fn lines_changed_on_the_disk_are_told_once_and_then_passed() {
    let mut open = open("a\nb\nc\n");
    type_at(&mut open, 1, "x");
    type_at(&mut open, 4, "1 2");
    type_at(&mut open, 9, "y");
    arrive(&mut open, "ax\nB1 2\ncy\n");
    open.undo(HEIGHTS).unwrap();
    assert_eq!(open.undo(HEIGHTS), Err(Unmade::Touched));
    assert_eq!(now(&open), "ax\nB1 2\nc|\n");
    // Neither Redo nor an Undo that works makes it news again.
    open.redo(HEIGHTS).unwrap();
    open.undo(HEIGHTS).unwrap();
    open.undo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "a|\nB1 2\nc\n");
    assert_eq!(open.undo(HEIGHTS), Err(Unmade::NoStep));
    open.redo(HEIGHTS).unwrap();
    open.redo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "ax\nB1 2\ncy|\n");

    // A new step does.
    let mut open = self::open("a\nb\n");
    type_at(&mut open, 3, "x");
    arrive(&mut open, "a\nBx\n");
    assert_eq!(open.undo(HEIGHTS), Err(Unmade::Touched));
    assert_eq!(open.undo(HEIGHTS), Err(Unmade::NoStep));
    type_at(&mut open, 1, "y");
    open.undo(HEIGHTS).unwrap();
    assert_eq!(open.undo(HEIGHTS), Err(Unmade::Touched));
}

/// The person goes on in the lower one, and that is the copy.
#[test]
fn a_copy_below_is_taken_out_and_never_the_line_it_was_made_of() {
    for (disk, undone, left) in [
        ("a\nb\n", Err(Unmade::Touched), "a\nb\n"),
        ("b\na\n", Ok(()), "b\n"),
    ] {
        let mut open = open("a\n");
        let copied = lines::copy_down(open.text(), open.selection());
        open.change(HEIGHTS, &copied);
        assert_eq!(now(&open), "a\n|a\n");
        arrive(&mut open, disk);
        let result = open.undo(HEIGHTS);
        assert_eq!((result, all(&open).as_str()), (undone, left));
    }
}

/// It can be any of the equal lines, though one of these is another by now.
#[test]
fn a_line_the_disk_has_put_back_is_seen_past_another_change() {
    let text = "a\nx\nx\nx\nb\n";
    let mut open = open(text);
    let deleted = Typed {
        edits: vec![(2..4, String::new())],
        selection: Selection::at(2),
        kind: Kind::Command,
    };
    open.change(HEIGHTS, &deleted);
    arrive(&mut open, text);
    // The person looks around in between, so each text counts.
    open.select(HEIGHTS, Selection::at(0));
    arrive(&mut open, "a\ny\nx\nx\nb\n");
    let undone = open.undo(HEIGHTS);
    let wanted = (Err(Unmade::Touched), "a\ny\nx\nx\nb\n");
    assert_eq!((undone, all(&open).as_str()), wanted);
}

#[test]
fn a_step_that_stays_keeps_those_before_it_in_its_lines() {
    let mut open = open("a\nb\nc\n");
    type_at(&mut open, 1, "x");
    type_at(&mut open, 4, "y");
    let both = Typed {
        edits: vec![(3..3, "# ".to_owned()), (6..6, "# ".to_owned())],
        selection: Selection::at(0),
        kind: Kind::Command,
    };
    open.change(HEIGHTS, &both);
    assert_eq!(all(&open), "ax\n# by\n# c\n");
    // Only the last line, but the step before was made in the other one.
    arrive(&mut open, "ax\n# by\n# C\n");
    assert_eq!(open.undo(HEIGHTS), Err(Unmade::Touched));
    open.undo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "a|\n# by\n# C\n");
}

#[test]
fn a_file_written_in_two_steps_does_not_stop_undo() {
    let mut open = open("a\nb\n");
    type_at(&mut open, 1, "x");
    arrive(&mut open, "");
    arrive(&mut open, "new\nax\nb\n");
    open.undo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "new\na|\nb\n");

    // And one that was as before in the end is the same text.
    let mut open = self::open("a\nb\n");
    let before = open.text().version();
    type_at(&mut open, 1, "x");
    let typed = open.text().version();
    arrive(&mut open, "");
    assert_eq!(open.undo(HEIGHTS), Err(Unmade::Touched));
    arrive(&mut open, "ax\nb\n");
    assert_eq!(open.text().version(), typed);
    open.undo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "a|\nb\n");
    assert_eq!(open.text().version(), before);
}

#[test]
fn an_agent_that_puts_a_line_back_has_not_changed_it() {
    let mut open = open("a\nb\n");
    type_at(&mut open, 3, "x");
    // The person looks around in between, so each text counts.
    for text in ["a\nBx\n", "a\nbx\n", "new\na\nbx\n"] {
        arrive(&mut open, text);
        open.select(HEIGHTS, Selection::at(0));
    }
    open.undo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "new\na\nb|\n");
}

#[test]
fn a_text_that_was_saved_and_is_read_again_changes_nothing() {
    let mut open = open("a\nb\n");
    type_at(&mut open, 1, "x");
    let version = open.text().version();
    arrive(&mut open, "ax\nb\n");
    assert_eq!(open.text().version(), version);
    type_in(&mut open, "y");
    open.undo(HEIGHTS).unwrap();
    assert_eq!(now(&open), "a|\nb\n");
}

/// The line is among those of one write, and between those of two.
#[test]
fn a_line_goes_back_between_two_writes_and_not_into_one() {
    let two = ["p2();\nq();\n", "p2();\nq2();\n"];
    let one = ["run(2);\nq2();\n"];
    for (writes, undone, left) in [
        (&two[..], Ok(()), "p2();\nrun(1);\nq2();\n"),
        (&one[..], Err(Unmade::Touched), one[0]),
    ] {
        let mut open = open("p();\nrun(1);\nq();\n");
        let deleted = Typed {
            edits: vec![(5..13, String::new())],
            selection: Selection::at(5),
            kind: Kind::Command,
        };
        open.change(HEIGHTS, &deleted);
        for text in writes {
            arrive(&mut open, text);
            // The person looks around in between, so each text counts.
            open.select(HEIGHTS, Selection::at(0));
        }
        let result = open.undo(HEIGHTS);
        assert_eq!((result, all(&open).as_str()), (undone, left));
    }
}

#[test]
fn a_line_goes_back_between_those_a_step_that_stays_has_changed() {
    let mut open = open("a();\nx();\nb();\nc();\n");
    let deleted = Typed {
        edits: vec![(5..10, String::new())],
        selection: Selection::at(5),
        kind: Kind::Command,
    };
    open.change(HEIGHTS, &deleted);
    let further_in = Typed {
        edits: [0, 5, 10].map(|at| (at..at, "    ".to_owned())).into(),
        selection: Selection::at(0),
        kind: Kind::Command,
    };
    open.change(HEIGHTS, &further_in);
    assert_eq!(all(&open), "    a();\n    b();\n    c();\n");
    arrive(&mut open, "    a();\n    b();\n    c(2);\n");
    assert_eq!(open.undo(HEIGHTS), Err(Unmade::Touched));
    open.undo(HEIGHTS).unwrap();
    assert_eq!(all(&open), "    a();\nx();\n    b();\n    c(2);\n");
}

struct Dice(u64);

impl Dice {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }

    /// Something in the place of up to four bytes.
    fn edit(&mut self, end: usize) -> (Range<usize>, String) {
        let pieces = ["x", "", "\n", "ferry\n", "a\n", " quay"];
        let start = self.below(end + 1);
        let bytes = start..(start + self.below(5)).min(end);
        (bytes, pieces[self.below(pieces.len())].to_owned())
    }
}

#[test]
fn redo_leads_back_to_where_undo_began() {
    let mut dice = Dice(17);
    let (mut undone, mut told) = (0, 0);
    for _ in 0..300 {
        let mut open = open("a\nb\nc\nd\ne\nf\ng\nh\n");
        for _ in 0..12 {
            let (bytes, with) = dice.edit(open.text().end());
            match dice.below(8) {
                0 => _ = open.undo(HEIGHTS),
                1 => _ = open.redo(HEIGHTS),
                2 => open.select(HEIGHTS, Selection::at(bytes.start)),
                3 | 4 => {
                    let mut text = all(&open);
                    text.replace_range(bytes, &with);
                    arrive(&mut open, &text);
                }
                _ => {
                    let typed = Typed {
                        selection: Selection::at(bytes.start + with.len()),
                        edits: vec![(bytes, with)],
                        kind: Kind::Command,
                    };
                    open.change(HEIGHTS, &typed);
                }
            }
        }
        let mut versions = vec![open.text().version()];
        loop {
            match open.undo(HEIGHTS) {
                Ok(()) => versions.push(open.text().version()),
                Err(Unmade::Touched) => told += 1,
                Err(Unmade::NoStep) => break,
            }
        }
        undone += versions.len() - 1;
        for version in versions.iter().rev().skip(1) {
            open.redo(HEIGHTS).unwrap();
            assert_eq!(open.text().version(), *version);
        }
    }
    assert!(undone > 300 && told > 30, "{undone} undone, {told} told");
}
