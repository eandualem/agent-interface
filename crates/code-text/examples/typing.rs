//! What a typed letter takes until every row is right again, and what the
//! background does: `cargo run --release --example typing`.

use std::{hint::black_box, ops::Range, time::Instant};

use agent_interface_code_text::{
    colour::Language,
    diff,
    open::{Arrived, Open},
    place::Heights,
    rows::{Hunk, Mode},
    text::{Selection, Text},
};

const HEIGHTS: Heights = Heights {
    row: 20.0,
    fold: 28.0,
    head: 4.0,
    below: 0.0,
    foot: 60.0,
    view: 1000.0,
};

/// Some times in microseconds: the middle one, one in a hundred, the slowest.
fn show(what: &str, mut times: Vec<f64>) {
    times.sort_by(f64::total_cmp);
    let at = |part: usize| times[(times.len() * part / 100).min(times.len() - 1)];
    println!(
        "  {what}: {:.1}, 99th {:.1}, slowest {:.1}",
        at(50),
        at(99),
        at(100)
    );
}

fn time(work: impl FnOnce()) -> f64 {
    let start = Instant::now();
    work();
    start.elapsed().as_secs_f64() * 1e6
}

fn rounds(count: usize, mut work: impl FnMut()) -> Vec<f64> {
    (0..count).map(|_| time(&mut work)).collect()
}

/// `lines` lines, some of them the same, and every `every`th another one.
fn text(lines: usize, every: usize) -> String {
    (0..lines)
        .map(|n| match n % 9 {
            _ if every > 0 && n % every == 0 => format!("    let quay_{n} = harbour.next();\n"),
            0 => "}\n".to_owned(),
            1 => "\n".to_owned(),
            _ => format!("    let ferry_{n} = quay.crossing({}, \"n\");\n", n * 7),
        })
        .collect()
}

/// A letter typed at a thousand places, each taken back by the next edit,
/// while the background holds a copy of the text.
fn type_in(what: &str, base: &str, text: &str, within: Range<usize>) {
    let mut open = Open::new(
        Some(Language::Rust),
        Some(Text::new(base)),
        Text::new(text),
        Mode::Changed,
    );
    let changes = diff::compare(open.base(), open.text());
    println!("{what}, {} changes, microseconds", changes.len());
    open.compared(HEIGHTS, open.versions(), changes);
    let (mut typed, mut deleted) = (Vec::new(), Vec::new());
    for n in 0..1000 {
        let line = within.start + n * 7919 % within.len();
        let at = open.text().line(line).end;
        let cursor = Selection {
            anchor: at + 1,
            head: at + 1,
        };
        let held = open.text().clone();
        typed.push(time(|| {
            drop(black_box(open.edit(HEIGHTS, &[(at..at, "x")], cursor)))
        }));
        deleted.push(time(|| {
            drop(black_box(open.edit(HEIGHTS, &[(at..at + 1, "")], cursor)))
        }));
        drop(held);
    }
    show("a letter typed", typed);
    show("a letter deleted", deleted);
}

fn main() {
    for (lines, every) in [(20_000, 100), (200_000, 200), (200_000, 4)] {
        let (base, new) = (text(lines, 0), text(lines, every));
        type_in(&format!("{lines} lines"), &base, &new, 0..lines);
        // Every change below is behind the edit.
        type_in(&format!("{lines} lines, the first"), &base, &new, 0..1);
        let (base, new) = (Text::new(&base), Text::new(&new));
        show(
            "in the background, compared as a whole",
            rounds(5, || drop(black_box(diff::compare(&base, &new)))),
        );
        // An agent's text that differs in one line, taken in.
        let mut open = Open::new(None, Some(base.clone()), new.clone(), Mode::Changed);
        open.compared(HEIGHTS, open.versions(), diff::compare(&base, &new));
        let whole: String = new.chunks().collect();
        let next = Text::new(&whole.replacen("ferry_12 ", "ferry_twelve ", 1));
        let mut arrived = None;
        show(
            "in the background, a text from the disk",
            rounds(5, || {
                arrived = Some(Arrived::new(Some(&base), open.left(), &next))
            }),
        );
        let taken = time(|| assert!(open.arrived(HEIGHTS, arrived.take().unwrap())));
        println!("  and shown: {taken:.1}");
    }
    let new = text(200_000, 0);
    type_in("a new file of 200000 lines", "", &new, 0..200_000);
    // One change that is just short enough to be compared at once, of lines
    // that are all different and of twenty over and over.
    for (what, few) in [("different lines", 0), ("the same twenty", 20)] {
        let line = |n: usize, by: usize| match few {
            0 => format!("    let {by}_{n} = quay.crossing();\n"),
            _ => format!("{}\n", n * by % 97 % few),
        };
        let (base, new): (String, String) = (0..495).map(|n| (line(n, 31), line(n, 57))).unzip();
        type_in(
            &format!("990 lines in one change, {what}"),
            &base,
            &new,
            0..495,
        );
    }
    println!("changed words, microseconds");
    for lines in [1, 30, 700] {
        let removed: String = (0..lines)
            .map(|n| format!("    let ferry_{n} = quay.at({n});\n"))
            .collect();
        let added = removed.replace("quay", "harbour").replace("let", "const");
        let bytes = removed.len() + added.len();
        let (removed, added) = (Text::new(&removed), Text::new(&added));
        let change = Hunk {
            base: 0..lines,
            current: 0..lines,
        };
        show(
            &format!("{lines} lines, {bytes} bytes"),
            rounds(99, || {
                drop(black_box(diff::words(&removed, &added, &change)))
            }),
        );
    }
}
