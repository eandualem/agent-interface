use std::sync::Arc;

use super::*;
use crate::{
    place::top_of,
    rows::{Hunk, Mode, Wrapped},
    wraps::{Widths, Wraps},
};

const HEIGHTS: Heights = Heights {
    row: 20.0,
    fold: 28.0,
    head: 4.0,
    below: 0.0,
    foot: 60.0,
    view: 200.0,
};

/// A text with changes, folds, an empty line and one of many screen lines.
fn files() -> (Text, Text, Vec<Hunk>) {
    let line = |n: usize| match n {
        30 => "a very long one ".repeat(1500) + "\n",
        _ => format!("{n} {}\n", "漢字 and more ".repeat(n * 7 % 5)),
    };
    let base: String = (0..90).map(line).collect();
    let current: String = (0..90)
        .filter(|n| !(28..30).contains(n))
        .flat_map(|n| [line(n), "put in, for one\n".repeat(usize::from(n == 60))])
        .collect();
    let changes = vec![
        Hunk {
            base: 28..30,
            current: 28..28,
        },
        Hunk {
            base: 61..61,
            current: 59..60,
        },
    ];
    (Text::new(&base), Text::new(&current), changes)
}

/// A walk over those files in every way that they can be shown.
fn each(heights: Heights, mut check: impl FnMut(Walk)) {
    let (base, text, changes) = files();
    let narrow = Room {
        columns: 30,
        wide: 1.66,
        widths: Widths::default(),
    };
    for mode in [Mode::Changed, Mode::Whole] {
        let rows = Rows::new(mode, changes.clone(), text.lines());
        for room in [None, Some(&narrow)] {
            check(Walk {
                rows: &rows,
                base: &base,
                text: &text,
                room,
                heights,
            });
        }
    }
}

/// Every screen line, and how far each is from the top, with the end.
fn all(walk: &Walk) -> (Vec<Part>, Vec<f64>) {
    let parts: Vec<Part> = walk.down(walk.first().unwrap().part).collect();
    let mut tops = vec![walk.heights.head];
    for part in &parts {
        tops.push(tops[tops.len() - 1] + part.height);
    }
    (parts, tops)
}

#[test]
fn down_and_up_pass_every_screen_line_of_every_row() {
    each(HEIGHTS, |walk| {
        let (parts, _) = all(&walk);
        let mut wanted = Vec::new();
        for row in 0..walk.rows.count_rows() {
            let (text, line) = match walk.rows.row(row).unwrap() {
                Row::Fold(_) => {
                    wanted.push((row, 0..0, 28.0));
                    continue;
                }
                Row::Removed { base, .. } => (walk.base, base),
                Row::Same { current, .. } | Row::Added { current, .. } => (walk.text, current),
            };
            let line = text.line(line);
            let mut part = screen_line(text, walk.room, line.start, Side::Before);
            while part.end < line.end {
                wanted.push((row, part.clone(), 20.0));
                part = screen_line(text, walk.room, part.end, Side::After);
            }
            wanted.push((row, part, 20.0));
        }
        let found = parts
            .iter()
            .map(|part| (part.row, part.bytes.clone(), part.height));
        assert_eq!(found.collect::<Vec<_>>(), wanted);

        let last = parts.last().unwrap().clone();
        let mut up: Vec<Part> = walk.up(last.clone()).collect();
        up.reverse();
        up.push(last);
        assert_eq!(up, parts);
    });
}

#[test]
fn every_step_goes_where_a_list_of_all_heights_would_put_it() {
    let small = Heights {
        view: 35.0,
        foot: 0.0,
        ..HEIGHTS
    };
    let next_file = Heights {
        below: 52.0,
        ..HEIGHTS
    };
    // Higher than most of these files.
    let high = Heights {
        view: 1300.0,
        ..HEIGHTS
    };
    for heights in [HEIGHTS, small, next_file, high] {
        each(heights, |walk| {
            let (parts, tops) = all(&walk);
            let over = (tops[parts.len()] + heights.below - heights.view).max(0.0);
            let most = over + over.min(heights.foot);
            let (mut top, mut spot) = (0.0_f64, walk.first().unwrap());
            let mut state = 7_u32;
            for step in 0..400 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let by = match state >> 28 {
                    0 => f64::INFINITY,
                    1 => f64::NEG_INFINITY,
                    2 | 3 => heights.view,
                    4 => -heights.view,
                    // Half pixels, so that all sums are exact.
                    _ => f64::from((state >> 16) % 200) / 2.0 - 40.0,
                };
                spot = walk.scrolled(spot, by);
                top = (top + by).clamp(0.0, most);
                let at = tops[..parts.len()].iter().rposition(|start| *start <= top);
                let at = at.unwrap_or(0);
                assert_eq!(spot.part, parts[at], "step {step} by {by}");
                assert_eq!(spot.above, top - tops[at], "step {step} by {by}");
            }
        });
    }
}

#[test]
fn a_step_is_no_longer_than_some_views_and_the_end_is_held() {
    let text = Text::new(&"line\n".repeat(1000));
    let walk = |rows, heights| Walk {
        rows,
        base: &text,
        text: &text,
        room: None,
        heights,
    };
    let rows = Rows::new(Mode::Whole, Vec::new(), 1000);
    let long = walk(&rows, HEIGHTS);
    let spot = long.scrolled(long.first().unwrap(), 1e9);
    assert_eq!((spot.part.row, spot.above), (79, 16.0), "8 views of 200");

    // A text that got shorter, and one without a line.
    let end = long.last().unwrap();
    let rows = Rows::new(Mode::Whole, Vec::new(), 996);
    let shorter = walk(&rows, HEIGHTS);
    assert_eq!(shorter.held(end), shorter.last().unwrap());
    let rows = Rows::new(Mode::Whole, Vec::new(), 0);
    let empty = walk(&rows, HEIGHTS);
    assert_eq!((empty.first(), empty.last()), (None, None));
}

#[test]
fn where_no_line_is_broken_the_sums_end_where_the_search_does() {
    let numbered = |lines: &[usize]| {
        let lines: Vec<String> = lines.iter().map(|n| format!("line {n}")).collect();
        Text::new(&lines.join("\n"))
    };
    let all: Vec<usize> = (0..100).collect();
    let base = numbered(&all);
    let gone = |base, current| Hunk {
        base,
        current: current..current,
    };
    let narrow = Room {
        columns: 3,
        wide: 1.66,
        widths: Widths::default(),
    };
    // With the changes alone the last row is a fold, then a line taken out.
    // The last text is empty: all of it was taken out.
    for changes in [
        vec![gone(10..12, 10)],
        vec![gone(10..12, 10), gone(97..100, 95)],
        vec![gone(0..100, 0)],
    ] {
        let mut left = all.clone();
        left.retain(|line| !changes.iter().any(|change| change.base.contains(line)));
        let text = numbered(&left);
        for mode in [Mode::Changed, Mode::Whole] {
            let mut rows = Rows::new(mode, changes.clone(), text.lines());
            // Counts of a time when lines were broken do not matter.
            rows.wrap(Some(Wrapped {
                base: Arc::new(Wraps::new(&base, &narrow)),
                current: Arc::new(Wraps::new(&text, &narrow)),
            }));
            for (below, foot) in [(0.0, 60.0), (0.0, 0.0), (52.0, 8.0)] {
                let heights = |view| Heights {
                    below,
                    foot,
                    view,
                    ..HEIGHTS
                };
                let end = top_of(&rows, HEIGHTS, rows.count_rows()) + below;
                // It just fits, and is higher by less, as much and more than
                // the foot. Then every other view, up to one with room left.
                let near = [0.0, 0.5, 4.0, foot - 0.5, foot, foot + 0.5].map(|over| end - over);
                let views = (1_u32..).map(|n| f64::from(n) * 17.5);
                let views = views.take_while(|view| *view < end + 90.0);
                for view in near.into_iter().chain(views) {
                    let walk = Walk {
                        rows: &rows,
                        base: &base,
                        text: &text,
                        room: None,
                        heights: heights(view),
                    };
                    let found = walk.searched();
                    assert_eq!(found.is_some(), rows.count_rows() > 0);
                    assert_eq!(walk.last(), found, "{mode:?}, {view} of {end}");
                }
            }
        }
    }
}
