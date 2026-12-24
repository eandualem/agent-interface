use std::sync::Arc;

use super::{
    sight::{Shown, Sight},
    *,
};
use crate::{
    place::{Place, top_of},
    rows::{Hunk, Mode, Wrapped},
    wraps::{Widths, Wraps, screen_line},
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

/// One that has room for every line of a text with short ones.
fn wide() -> Room {
    Room {
        columns: 80,
        wide: 1.66,
        widths: Widths::default(),
    }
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
                end: None,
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

/// The bytes of the line on a row, and the text it is of. None for a fold.
fn stands<'a>(walk: &Walk<'a>, row: usize) -> Option<(&'a Text, Range<usize>)> {
    match walk.rows.row(row).unwrap() {
        Row::Fold(_) => None,
        Row::Removed { base, .. } => Some((walk.base, walk.base.line(base))),
        Row::Same { current, .. } | Row::Added { current, .. } => {
            Some((walk.text, walk.text.line(current)))
        }
    }
}

/// Steps of all sorts, in half pixels, so that all sums are exact.
fn steps(view: f64) -> impl Iterator<Item = f64> {
    let mut state = 7_u32;
    std::iter::repeat_with(move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        match state >> 28 {
            0 => f64::INFINITY,
            1 => f64::NEG_INFINITY,
            2 | 3 => view,
            4 => -view,
            _ => f64::from((state >> 16) % 200) / 2.0 - 40.0,
        }
    })
    .take(400)
}

#[test]
fn down_and_up_pass_every_screen_line_of_every_row() {
    each(HEIGHTS, |walk| {
        let (parts, _) = all(&walk);
        let mut wanted = Vec::new();
        for row in 0..walk.rows.count_rows() {
            let Some((text, line)) = stands(&walk, row) else {
                wanted.push((row, 0..0, 28.0));
                continue;
            };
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
            for (step, by) in steps(heights.view).enumerate() {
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
fn in_sight_is_what_a_list_of_all_heights_has_there() {
    // So low that it can start below the last screen line.
    let low = Heights {
        view: 35.0,
        ..HEIGHTS
    };
    // Higher than most of these files.
    let high = Heights {
        view: 1300.0,
        ..HEIGHTS
    };
    // A few steps show that a text fits, and each goes through all of it.
    for (heights, count) in [(HEIGHTS, 400), (low, 400), (high, 40)] {
        each(heights, |walk| {
            let (parts, tops) = all(&walk);
            let end = tops[parts.len()];
            let over = (end - heights.view).max(0.0);
            let most = over + over.min(heights.foot);
            let (mut top, mut place) = (0.0_f64, Place::default());
            for (step, by) in steps(heights.view).take(count).enumerate() {
                place.scroll(&walk, by);
                top = (top + by).clamp(0.0, most);
                let first = tops[..parts.len()].iter().rposition(|start| *start <= top);
                let first = first.unwrap_or(0);
                let shown = parts.iter().zip(&tops).skip(first);
                let shown = shown.take_while(|(_, start)| **start < top + heights.view);
                let wanted = Sight {
                    lines: shown
                        .map(|(part, start)| Shown {
                            part: part.clone(),
                            on: walk.rows.row(part.row).unwrap(),
                            line: stands(&walk, part.row).map_or(0..0, |(_, line)| line),
                            top: start - top,
                        })
                        .collect(),
                    end: (end < top + heights.view).then_some(end - top),
                };
                let sight = Sight::new(&walk, &place);
                assert_eq!(sight, wanted, "step {step} by {by}");
                for (at, line) in (first..).zip(&sight.lines) {
                    let is_other =
                        |part: Option<&Part>| part.is_none_or(|p| p.row != line.part.row);
                    assert_eq!(line.starts_line(), at == 0 || is_other(parts.get(at - 1)));
                    assert_eq!(line.ends_line(), is_other(parts.get(at + 1)));
                    assert_eq!(line.bottom(), tops[at + 1] - top);
                }
            }
        });
    }
}

#[test]
fn a_file_without_a_row_ends_where_it_would_start() {
    let (rows, text) = (Rows::new(Mode::Whole, Vec::new(), 0), Text::new(""));
    let walk = Walk {
        rows: &rows,
        base: &text,
        text: &text,
        room: None,
        heights: HEIGHTS,
        end: None,
    };
    let (lines, end) = (Vec::new(), Some(4.0));
    assert_eq!(Sight::new(&walk, &Place::default()), Sight { lines, end });
}

/// The screen lines in the view, and how far below its edge each starts.
fn drawn(walk: &Walk, spot: &Spot) -> Vec<(Part, f64)> {
    let mut end = -spot.above;
    let parts = walk.down(spot.part.clone()).map(|part| {
        end += part.height;
        (part, end)
    });
    parts
        .skip_while(|(_, end)| *end <= 0.0)
        .map(|(part, end)| {
            let top = end - part.height;
            (part, top)
        })
        .take_while(|(_, top)| *top < walk.heights.view)
        .collect()
}

#[test]
fn a_room_that_breaks_no_line_draws_the_same_as_none() {
    let numbered = |lines: Range<usize>| -> String {
        let lines = lines.map(|n| format!("line {n}\n"));
        lines.collect()
    };
    let base = Text::new(&numbered(0..40));
    let text = Text::new(&(numbered(0..20) + &numbered(23..40) + "put in\n"));
    let hunk = |base, current| Hunk { base, current };
    let changes = vec![hunk(20..23, 20..20), hunk(40..40, 37..38)];
    let wide = wide();
    for mode in [Mode::Changed, Mode::Whole] {
        let rows = Rows::new(mode, changes.clone(), text.lines());
        let end = top_of(&rows, HEIGHTS, rows.count_rows());
        // The text is far higher than the view, a little higher, and not.
        for (view, below) in [
            (90.0, 52.0),
            (end - 8.0, 0.0),
            (end, 52.0),
            (end + 90.0, 0.0),
        ] {
            let heights = Heights {
                view,
                below,
                ..HEIGHTS
            };
            let walk = |room| Walk {
                rows: &rows,
                base: &base,
                text: &text,
                room,
                heights,
                end: None,
            };
            let ways = [walk(None), walk(Some(&wide))];
            let mut spots = ways.map(|walk| walk.first().unwrap());
            let mut state = 7_u32;
            for step in 0..80 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let by = match state >> 28 {
                    0 => f64::INFINITY,
                    1 => f64::NEG_INFINITY,
                    // Up to eight views.
                    views @ 2..=5 => f64::from(views - 1) * 2.0 * view,
                    views @ 6..=8 => f64::from(views - 4) * -2.0 * view,
                    // Half pixels, so that all sums are exact.
                    _ => f64::from((state >> 16) % 400) / 2.0 - 90.0,
                };
                for (walk, spot) in ways.iter().zip(&mut spots) {
                    *spot = walk.scrolled(spot.clone(), by);
                }
                let [sums, walked] = [0, 1].map(|way| drawn(&ways[way], &spots[way]));
                assert_eq!(sums, walked, "{mode:?}, {view}: step {step} by {by}");
            }
        }
    }
}

#[test]
fn a_step_is_no_longer_than_some_views_and_the_end_is_held() {
    let text = Text::new(&"line\n".repeat(1000));
    let wide = wide();
    let walk = |rows, heights| Walk {
        rows,
        base: &text,
        text: &text,
        room: Some(&wide),
        heights,
        end: None,
    };
    let rows = Rows::new(Mode::Whole, Vec::new(), 1000);
    let long = walk(&rows, HEIGHTS);
    let spot = long.scrolled(long.first().unwrap(), 9.0 * HEIGHTS.view);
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
    let all: Vec<usize> = (0..40).collect();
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
        vec![gone(10..12, 10), gone(37..40, 35)],
        vec![gone(0..40, 0)],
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
                // the foot. Then it is far higher, and has room left.
                let near = [0.0, 0.5, 4.0, foot - 0.5, foot, foot + 0.5].map(|over| end - over);
                for view in near.into_iter().chain([10.0, 35.0, 200.0, end + 90.0]) {
                    let walk = Walk {
                        rows: &rows,
                        base: &base,
                        text: &text,
                        room: None,
                        heights: heights(view),
                        end: None,
                    };
                    let found = walk.searched();
                    assert_eq!(found.is_some(), rows.count_rows() > 0);
                    assert_eq!(walk.last(), found, "{mode:?}, {view} of {end}");
                }
            }
        }
    }
}
