use super::*;
use crate::{
    diff,
    text::tests::{Dice, replayed},
};

fn all(text: &Text) -> String {
    text.chunks().collect()
}

/// The text without an edit of the person that an agent wrote `disk` after.
fn undone(before: &str, bytes: Range<usize>, with: &str, disk: &str) -> Option<String> {
    let mut text = Text::new(before);
    let step = text.edit(&[(bytes, with)]);
    let disk = diff::between(&text, &Text::new(disk));
    let (back, _) = step.inverse().across(&disk)?;
    Some(all(back.after()))
}

#[test]
fn what_is_in_other_lines_goes_past() {
    for (before, bytes, with, disk, expected) in [
        // Lines right above and right below the one typed in.
        (
            "a\nb\nc\n",
            3..3,
            "x",
            "a\n1\nbx\n2\nc\n",
            "a\n1\nb\n2\nc\n",
        ),
        // Its first letters taken out, or its indentation.
        ("  a\n", 0..2, "", "new\na\n", "new\n  a\n"),
        // Lines put in, taken out and split.
        ("a\n", 2..2, "b\n", "a\nb\nnew\n", "a\nnew\n"),
        ("a\nb\nc\n", 2..4, "", "a\nC\n", "a\nb\nC\n"),
        ("ab\nc\n", 1..1, "\n", "new\na\nb\nC\n", "new\nab\nC\n"),
        // The same line further up is another one.
        ("x\ny\n", 4..4, "x\n", "y\nx\n", "y\n"),
    ] {
        let found = undone(before, bytes, with, disk);
        assert_eq!(found.as_deref(), Some(expected), "{before:?} to {disk:?}");
    }
}

/// The line between two that were put in is gone, so they stand together.
#[test]
fn changes_that_come_to_touch_are_one() {
    let mut text = Text::new("\nb\n");
    let step = text.edit(&[(0..0, "x\n"), (1..1, "y\n")]);
    let disk = diff::between(&text, &Text::new("x\ny\nb\n"));
    let (back, rest) = step.inverse().across(&disk).unwrap();
    for edited in [back, rest] {
        assert_eq!(replayed(&edited), "b\n");
        assert_eq!(edited.changes.len(), 1);
    }
}

#[test]
fn what_is_in_the_same_line_or_place_does_not() {
    for (before, bytes, with, disk) in [
        ("a\nb c\n", 3..3, "x", "a\nbx C\n"),
        ("a\nb\n", 1..1, "\n", "a\nnew\n\nb\n"),
        ("a\nb\n", 2..4, "", "a\nnew\n"),
        ("a\nb\nc\n", 2..4, "", "A\nC\n"),
        ("abc", 0..3, "", "new\n"),
        // The last line has no line feed, before or after.
        ("a", 1..1, "\nb", "a\nb\nc"),
        ("a\nb", 1..3, "", "a\nc"),
        ("a\nb", 2..3, "", "a\nc\n"),
        ("a\nb", 3..3, "\n", "a\nb\nc\n"),
    ] {
        let found = undone(before, bytes, with, disk);
        assert_eq!(found, None, "{before:?} to {disk:?}");
    }
}

/// Nobody can tell which one of them is still there.
#[test]
fn one_of_two_equal_lines_taken_out_can_be_either() {
    for (before, copied, disk) in [
        ("x\n", "x\n", "x\n"),
        ("a\nb\nc\n", "a\nb\n", "a\nb\nc\n"),
        ("\n\nx\n", "\n", "\n\nx\n"),
        // The line below is changed as well.
        ("x\ny\n", "x\n", "x\nz\n"),
    ] {
        for at in [0, copied.len()] {
            let found = undone(before, at..at, copied, disk);
            assert_eq!(found, None, "{before:?} at {at}");
        }
    }
    assert_eq!(undone("x", 0..0, "x\n", "x\n"), None);
}

#[test]
fn both_ways_lead_to_the_same_text_and_no_two_lines_are_joined() {
    let pieces = ["a", "\n", "\r\n", "界", "ferry\n", "", "\n\n", "a\nb"];
    let mut dice = Dice(4);
    let mut edited = |text: &Text| {
        let plain = all(text);
        let mut starts: Vec<usize> = plain.char_indices().map(|(at, _)| at).collect();
        starts.push(plain.len());
        let mut edits = Vec::new();
        let mut next = 0;
        while next < starts.len() && edits.len() < 2 {
            let first = next + dice.below(starts.len() - next);
            let last = (first + dice.below(5)).min(starts.len() - 1);
            let with = pieces[dice.below(pieces.len())];
            edits.push((starts[first]..starts[last], with));
            next = last + 1;
        }
        text.clone().edit(&edits)
    };
    let (mut past, mut refused) = (0, 0);
    for round in 0..3000 {
        let end = ["\n", ""][round % 2];
        let before = Text::new(&("a\nb\n\nquay\r\nb\nb\nferry\n界\na\nb".to_owned() + end));
        let step = edited(&before);
        let written = edited(step.after());
        let disk = diff::between(step.after(), written.after());
        let Some((back, rest)) = step.inverse().across(&disk) else {
            refused += 1;
            continue;
        };
        past += 1;
        assert_eq!(back.after().version(), rest.after().version());
        for edited in [&back, &rest] {
            assert_eq!(replayed(edited), all(edited.after()));
        }
        let texts = [&before, step.after(), disk.after()];
        let after = back.after();
        for line in (0..after.lines()).map(|line| after.slice(after.line(line))) {
            let is_in = |text: &&Text| {
                let mut lines = (0..text.lines()).map(|at| text.slice(text.line(at)));
                lines.any(|other| other == line)
            };
            assert!(texts.iter().any(is_in), "{line:?}, {step:?}, {disk:?}");
        }
    }
    assert!(past > 300 && refused > 300, "{past} past, {refused} not");
}
