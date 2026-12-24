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
    let (disk, _) = diff::between(&text, &Text::new(disk));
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
        // One that reads like the line taken out was always there.
        ("x\nx\ny\n", 2..4, "", "x\nz\n", "x\nx\nz\n"),
        ("a\n\nb\n", 2..3, "", "A\nb\n", "A\n\nb\n"),
        // A function put in below the one with the step, which ends as that does.
        (
            "fn a() {\n    b();\n}\n",
            9..18,
            "",
            "fn a() {\n}\n\nfn c() {\n}\n",
            "fn a() {\n    b();\n}\n\nfn c() {\n}\n",
        ),
        (
            "fn a() {\n    b();\n}\n\nfn d() {\n}\n",
            9..18,
            "",
            "fn a() {\n}\n\nfn c() {\n}\n\nfn d() {\n}\n",
            "fn a() {\n    b();\n}\n\nfn c() {\n}\n\nfn d() {\n}\n",
        ),
        // Between two with a line changed, one of them to a line it has too.
        (
            "fn a() {\n    x();\n}\n\nfn b() {\n    y();\n}\n\n// old\nfn c() {}\n",
            21..41,
            "",
            "fn a() {\n    y();\n}\n\n\n// new\nfn c() {}\n",
            "fn a() {\n    y();\n}\n\nfn b() {\n    y();\n}\n\n// new\nfn c() {}\n",
        ),
        // The same where no bracket says that a function ends.
        (
            "def a():\n    return 0\n\n\ndef b():\n    return None\n\n\n# old\ndef c():\n    pass\n",
            24..49,
            "",
            "def a():\n    return None\n\n\n\n\n# new\ndef c():\n    pass\n",
            "def a():\n    return None\n\n\ndef b():\n    return None\n\n\n# new\ndef c():\n    pass\n",
        ),
        // Between two functions that have grown, up to the lines around it.
        (
            "fn a() {\n    p();\n}\n\nfn b() {\n    x();\n\n    y();\n}\n\nfn c() {\n}\n",
            21..50,
            "",
            "fn a() {\n    p();\n    q();\n}\n\n\n\n// c\nfn c() {\n}\n",
            "fn a() {\n    p();\n    q();\n}\n\nfn b() {\n    x();\n\n    y();\n}\n\n// c\nfn c() {\n}\n",
        ),
        // The same below a new function, that ends with the same bracket. It
        // comes back one blank line too high: the comparison takes another of
        // the three for the one that stayed.
        (
            "fn a() {\n}\n\nfn b() {\n    x();\n\n    y();\n}\n\nfn c() {\n}\n",
            12..41,
            "",
            "fn a() {\n}\n\nfn n() {\n    q();\n}\n\n\n\n// c\nfn c() {\n}\n",
            "fn a() {\n}\n\nfn n() {\n    q();\n}\nfn b() {\n    x();\n\n    y();\n}\n\n\n// c\nfn c() {\n}\n",
        ),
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
    let (disk, _) = diff::between(&text, &Text::new("x\ny\nb\n"));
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
        // Both lines beside the one taken out are others, one of them that line.
        ("p();\nrun(1);\nq();\n", 5..13, "", "run(2);\nq2();\n"),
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

/// An agent writes the file as it remembers it, from before the step.
#[test]
fn what_the_disk_has_put_back_is_not_put_back_again() {
    let functions = "fn a() {\n}\n\nfn b() {\n}\n\nfn c() {\n}\n";
    let inner = "fn a() {\n}\n\nfn b() {\n    x();\n\n    y();\n}\n\nfn c() {\n}\n";
    let renamed = inner.replace("fn b", "fn new");
    let above = "fn a() {\n}\nfn b() {\n    x();\n\n    y();\n}\n// old\nfn c() {\n}\n";
    let both = above.replace("fn b", "fn new").replace("old", "new");
    let found: Vec<_> = [
        // The one in the middle, with the blank line above it or below it.
        (functions, 10..22, functions),
        (functions, 12..24, functions),
        // From the end of a line to that of another one.
        ("a\nb\nc\nd\n", 1..5, "a\nb\nc\nd\n"),
        // All but its line ending, with a line in it like the one that stays.
        ("a\n\nb\n\nc\n\nd\n", 3..7, "a\n\nb\n\nc\n\nd\n"),
        // A function with a blank line in it, up to its last bracket. It has
        // another name now.
        (inner, 12..41, renamed.as_str()),
        // And so has the line right below it.
        (above, 11..40, both.as_str()),
        // The blank line that stays is one above the function, and is taken for
        // the one in it, also if that is new there.
        (
            "\nfn old() {\n    x();\n    y();\n}\n// old\n",
            1..32,
            "fn new() {\n    x();\n\n    y();\n}\n// new\n",
        ),
        (
            "\nfn old() {\n    x();\n\n    y();\n}\n// old\n",
            1..33,
            "fn new() {\n    x();\n\n    y();\n}\n// new\n",
        ),
        // With a bracket and the line that is another one around it.
        (
            "\nfn run(n: u32) {\n    if n > 0 {\n        run(n - 1);\n    }\n\n    old();\n}\n// old\n",
            1..73,
            "fn run(n: u32) {\n    if n > 0 {\n        run(n - 1);\n    }\n\n    new();\n}\n// new\n",
        ),
        // With two of three lines written anew.
        (
            "\nfn sail() {\n    a();\n    b();\n\n    c();\n    d();\n    e();\n}\n// old\n",
            1..61,
            "fn sail() {\n    a();\n    v();\n\n    w();\n    x();\n    y();\n}\n// new\n",
        ),
        // With a parameter renamed, which is in nearly all lines.
        (
            "\nfn run(n: u32) {\n    log(n);\n    if n > 0 {\n        run(n - 1);\n    }\n\n    tick();\n}\n// old\n",
            1..86,
            "fn run(count: u32) {\n    trace(count);\n    if count > 0 {\n        run(count - 1);\n    }\n\n    tick();\n}\n// new\n",
        ),
        // In the place of more lines than are put in below the blank one.
        (
            "\nfn run(n: u32) {\n    if n > 0 {\n        run(n - 1);\n    }\n\n    old();\n}\n// old 1\n// old 2\n// old 3\n",
            1..73,
            "fn run(n: u32) {\n    if n > 0 {\n        run(n - 1);\n    }\n\n    new();\n}\n// new\n",
        ),
        // Nor is one kept between, only the empty one that its last line feed
        // leaves.
        (
            "fn run(n: u32) {\n    if n > 0 {\n        run(n - 1);\n    }\n\n    old();\n}\n// old 1\n// old 2\n// old 3\n",
            0..71,
            "fn run(n: u32) {\n    if n > 0 {\n        run(n - 1);\n    }\n\n    new();\n}\n// new\n",
        ),
        // In the place of two comments, with as many lines as each of them.
        (
            "// Temporary example\n// Remove before shipping\n\nfn run() {\n    setup();\n\n    old();\n}\n// TODO: replace old\n// with new\n",
            48..86,
            "fn run() {\n    setup();\n\n    new();\n}\n",
        ),
        // With two blank lines that stay, and both are taken for those in it.
        (
            "\n\nfn run() {\n    a1();\n    a2();\n    a3();\n    a4();\n    a5();\n    a6();\n\n    old1();\n\n    old2();\n}\n// old\n",
            2..101,
            "fn run() {\n    a1();\n    a2();\n    a3();\n    a4();\n    a5();\n    a6();\n\n    old1();\n\n    new2();\n}\n// new\n",
        ),
        // Then most of the lines are above the first one.
        (
            "\n\nfn run() {\n    a1();\n    a2();\n    a3();\n    a4();\n    a5();\n    a6();\n\n    old1();\n\n    old2();\n}\n// old\n",
            2..101,
            "fn run() {\n    a1();\n    a2();\n    a3();\n    a4();\n    a5();\n    a6();\n\n    new1();\n\n    new2();\n}\n// new\n",
        ),
        // Or there is one more below it.
        (
            "fn a() {\n\n\n\n}\n\nfn b() {\n\n}\n",
            0..13,
            "fn a() {\n\n\n    y();\n}\n// new\nfn b() {\n\n}\n",
        ),
        // The line beside them was changed as well, or taken out.
        ("a\nb\nc\n", 2..4, "A\nb\nc\n"),
        ("\na\n", 1..3, "a\n"),
    ]
    .into_iter()
    .filter_map(|(before, bytes, disk)| undone(before, bytes, "", disk))
    .collect();
    assert!(found.is_empty(), "{found:#?}");
}

/// Looking at all of them from every place would take minutes.
#[test]
fn many_equal_lines_are_put_back_only_once() {
    let blank = "\n".repeat(100_000);
    let before = format!("a\n{blank}b\n");
    let disk = format!("A\n{blank}b\n");
    assert_eq!(undone(&before, 2..50_002, "", &disk), None);
}

#[test]
fn nothing_the_disk_has_put_back_stands_there_twice() {
    let mut dice = Dice(5);
    let mut found = Vec::new();
    for _ in 0..3000 {
        let count = 2 + dice.below(7);
        let lines = (0..count).map(|_| ["\n", "}\n", "a\n", "ab\n"][dice.below(4)]);
        let before: String = lines.collect();
        let start = dice.below(before.len());
        let end = start + 1 + dice.below(before.len() - start);
        for disk in [before.clone(), format!("new\n{before}")] {
            let text = undone(&before, start..end, "", &disk);
            found.extend(text.map(|text| (before.clone(), start..end, disk, text)));
        }
    }
    let some = &found[..found.len().min(5)];
    assert!(found.is_empty(), "{} times: {some:?}", found.len());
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
        let (disk, _) = diff::between(step.after(), written.after());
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
