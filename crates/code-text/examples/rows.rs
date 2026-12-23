//! What finding, building and moving rows takes in a large change:
//! `cargo run --release --example rows`.

use std::{hint::black_box, time::Instant};

use agent_interface_code_text::rows::{At, Hunk, Mode, Rows};

/// The middle time of `rounds`, in microseconds.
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

fn main() {
    // Of every ten lines, two were taken out and two others put in.
    for changes in [5_000, 50_000] {
        let lines = changes * 10;
        let hunks: Vec<Hunk> = (0..changes)
            .map(|change| {
                let start = change * 10 + 4;
                Hunk {
                    base: start..start + 2,
                    current: start..start + 2,
                }
            })
            .collect();
        println!(
            "{changes} changes, {} lines put in, of {lines}",
            changes * 2
        );
        let copies = time(99, || {
            black_box(hunks.clone());
        });
        let built = time(99, || {
            black_box(Rows::new(Mode::Changed, hunks.clone(), lines));
        });
        println!(
            "  build: {:.1} us, of which {copies:.1} copies the changes",
            built
        );

        let mut rows = Rows::new(Mode::Changed, hunks, lines);
        // One line put in above all of them, and taken out again.
        let line = Hunk {
            base: 0..0,
            current: 0..1,
        };
        let moved = time(99, || {
            rows.replace(0..0, vec![line.clone()], 1);
            rows.replace(0..1, Vec::new(), -1);
        });
        println!("  a line put in at the top: {:.1} us", moved / 2.0);

        for mode in [Mode::Changed, Mode::Whole] {
            rows.set_mode(mode);
            let all = rows.count_rows();
            let places: Vec<usize> = (0..1000).map(|n| n * 7919 % (all - 60)).collect();
            // Not every row is a line of the current text.
            let current: Vec<usize> = (0..1000).map(|n| n * 7919 % lines).collect();
            let screen = time(99, || {
                for first in &places {
                    for row in *first..first + 60 {
                        black_box(rows.row(row));
                    }
                }
            });
            let find = time(99, || {
                for line in &current {
                    black_box(rows.row_of(*line));
                }
            });
            let step = time(99, || {
                for row in &places {
                    black_box(rows.next_change(At::Row(*row)));
                }
            });
            println!(
                "  {mode:?}, {all} rows: 60 in sight {:.2} us, row of a line {:.3} us, next change {:.3} us",
                screen / 1e3,
                find / 1e3,
                step / 1e3
            );
        }
    }
}
