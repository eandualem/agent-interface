//! The ropes and the diffs that could hold and compare a file, side by side:
//! `cargo run --release --example compare-text`.

use std::{
    fs,
    hint::black_box,
    time::{Duration, Instant},
};

use imara_diff::{Algorithm, Diff, InternedInput};
use similar::TextDiff;

fn time(rounds: usize, mut work: impl FnMut()) -> f64 {
    let mut times: Vec<f64> = (0..rounds)
        .map(|_| {
            let start = Instant::now();
            work();
            start.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    times.sort_by(f64::total_cmp);
    times[rounds / 2]
}

/// Numbers that look random and are the same in every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }
}

fn resident() -> usize {
    let pages = fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages = pages.split(' ').nth(1).and_then(|n| n.parse().ok());
    pages.unwrap_or(0_usize) * 4096
}

fn text(lines: usize) -> String {
    let mut dice = Dice(7);
    let mut text = String::new();
    for line in 0..lines {
        match line % 9 {
            0 => text.push_str("}\n"),
            1 => text.push('\n'),
            2 => text.push_str("    // Crossing – at the quay.\n"),
            _ => {
                let (a, b) = (dice.below(5000), dice.below(5000));
                text.push_str(&format!("    let ferry_{a} = quay.crossing({b}, \"n\");\n"));
            }
        }
    }
    text
}

fn ropes(lines: usize) {
    let text = text(lines);
    println!(
        "\n{lines} lines, {:.1} MB, microseconds",
        text.len() as f64 / 1e6
    );
    let mut dice = Dice(11);
    // Between two whole characters, so that both can cut there.
    let mut places: Vec<usize> = Vec::new();
    while places.len() < 1000 {
        let at = dice.below(text.len());
        if text.is_char_boundary(at) {
            places.push(at);
        }
    }
    let per = |all: f64| all / places.len() as f64;

    let before = resident();
    let ropey = ropey::Rope::from_str(&text);
    let ropey_held = resident().saturating_sub(before);
    let before = resident();
    let crop = crop::Rope::from(text.as_str());
    let crop_held = resident().saturating_sub(before);
    println!(
        "  held: ropey {:.1} MB, crop {:.1} MB",
        ropey_held as f64 / 1e6,
        crop_held as f64 / 1e6
    );

    let show = |what: &str, ropey: f64, crop: f64| {
        println!("  {what}: ropey {ropey:.3}, crop {crop:.3}");
    };
    show(
        "build",
        time(9, || drop(black_box(ropey::Rope::from_str(&text)))),
        time(9, || drop(black_box(crop::Rope::from(text.as_str())))),
    );
    show(
        "snapshot",
        time(999, || drop(black_box(ropey.clone()))),
        time(999, || drop(black_box(crop.clone()))),
    );
    show(
        "line of a byte",
        per(time(9, || {
            for at in &places {
                black_box(ropey.byte_to_line(*at));
            }
        })),
        per(time(9, || {
            for at in &places {
                black_box(crop.line_of_byte(*at));
            }
        })),
    );
    show(
        "UTF-16 offset of a byte",
        per(time(9, || {
            for at in &places {
                black_box(ropey.char_to_utf16_cu(ropey.byte_to_char(*at)));
            }
        })),
        per(time(9, || {
            for at in &places {
                black_box(crop.utf16_code_unit_of_byte(*at));
            }
        })),
    );
    let screens: Vec<usize> = (0..1000).map(|_| dice.below(lines - 60)).collect();
    show(
        "60 lines in sight, as text",
        per(time(9, || {
            for first in &screens {
                for line in ropey.lines_at(*first).take(60) {
                    black_box(line.chunks().map(str::len).sum::<usize>());
                }
            }
        })),
        per(time(9, || {
            for first in &screens {
                for line in crop.line_slice(*first..*first + 60).raw_lines() {
                    black_box(line.chunks().map(str::len).sum::<usize>());
                }
            }
        })),
    );
    show(
        "every line, from the first to the last",
        time(9, || {
            for line in ropey.lines() {
                black_box(line.len_bytes());
            }
        }),
        time(9, || {
            for line in crop.raw_lines() {
                black_box(line.byte_len());
            }
        }),
    );
    show(
        "every byte, in chunks",
        time(9, || {
            for chunk in ropey.chunks() {
                black_box(memchr::memchr_iter(b'\n', chunk.as_bytes()).count());
            }
        }),
        time(9, || {
            for chunk in crop.chunks() {
                black_box(memchr::memchr_iter(b'\n', chunk.as_bytes()).count());
            }
        }),
    );
    // With a snapshot held, as while a background job reads one.
    let mut slowest = [0_f64; 2];
    show(
        "a letter typed, a snapshot held each time",
        per(time(9, || {
            let mut rope = ropey.clone();
            for at in &places {
                let held = rope.clone();
                let start = Instant::now();
                rope.insert(rope.byte_to_char(*at), "x");
                slowest[0] = slowest[0].max(start.elapsed().as_secs_f64() * 1e6);
                drop(black_box(held));
                rope.remove(rope.byte_to_char(*at)..rope.byte_to_char(*at + 1));
            }
        })),
        per(time(9, || {
            let mut rope = crop.clone();
            for at in &places {
                let held = rope.clone();
                let start = Instant::now();
                rope.insert(*at, "x");
                slowest[1] = slowest[1].max(start.elapsed().as_secs_f64() * 1e6);
                drop(black_box(held));
                rope.delete(*at..*at + 1);
            }
        })),
    );
    show("  the slowest letter", slowest[0], slowest[1]);
}

/// `text` with `changes` of its lines replaced by new ones, and a few taken
/// out or put in between.
fn changed(text: &str, changes: usize) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let every = lines.len() / changes;
    let mut new = String::with_capacity(text.len());
    for (at, line) in lines.iter().enumerate() {
        match (at % every, at / every % 5) {
            (0, 0) => {}
            (0, 1) => {
                new.push_str(line);
                new.push_str(&format!("    ferry.board({at});\n"));
            }
            (0, _) => new.push_str(&format!("    let quay_{at} = harbour.next();\n")),
            _ => new.push_str(line),
        }
    }
    new
}

fn diffs(name: &str, old: &str, new: &str) {
    println!(
        "\n{name}: {} lines to {}",
        old.lines().count(),
        new.lines().count()
    );
    for (who, algorithm) in [
        ("imara histogram", Algorithm::Histogram),
        ("imara myers", Algorithm::Myers),
    ] {
        let mut found = (0, 0, 0);
        let took = time(5, || {
            let input = InternedInput::new(old, new);
            let mut diff = Diff::compute(algorithm, &input);
            diff.postprocess_lines(&input);
            found = (
                diff.hunks().count(),
                diff.count_removals(),
                diff.count_additions(),
            );
        });
        println!(
            "  {who}: {:.2} ms, {found:?} changes, removed, added",
            took / 1e3
        );
    }
    for (who, algorithm) in [
        ("similar histogram", similar::Algorithm::Histogram),
        ("similar myers", similar::Algorithm::Myers),
    ] {
        let start = Instant::now();
        let diff = TextDiff::configure()
            .algorithm(algorithm)
            .timeout(Duration::from_secs(5))
            .diff_lines(old, new);
        let took = start.elapsed().as_secs_f64() * 1e3;
        let mut found = (0, 0, 0);
        for op in diff.ops() {
            if op.tag() != similar::DiffTag::Equal {
                found.0 += 1;
                found.1 += op.old_range().len();
                found.2 += op.new_range().len();
            }
        }
        let gave_up = if took >= 5e3 { ", stopped at 5 s" } else { "" };
        println!("  {who}: {took:.2} ms, {found:?}{gave_up}");
    }
}

fn main() {
    for lines in [20_000, 200_000] {
        ropes(lines);
    }
    let small = text(20_000);
    let large = text(200_000);
    diffs("200 changes", &small, &changed(&small, 200));
    diffs("1000 changes", &large, &changed(&large, 1000));
    diffs("100,000 changes", &large, &changed(&large, 100_000));
    let other: String = (0..100_000).map(|n| format!("new {n}\n")).collect();
    diffs("nothing in common", &text(100_000), &other);
    // Few different lines, in another order: hard for every method.
    let mut dice = Dice(3);
    let mut few = |lines: usize| -> String {
        (0..lines)
            .map(|_| format!("{}\n", dice.below(20)))
            .collect()
    };
    let (old, new) = (few(100_000), few(100_000));
    diffs("twenty lines over and over", &old, &new);
}
