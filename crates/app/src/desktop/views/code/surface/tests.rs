use std::{cell::Cell, rc::Rc, sync::atomic::AtomicBool};

use agent_interface_code_text::{
    colour::Language,
    columns::widest,
    diff,
    place::{Place, top_of},
    text::{Selection, Text},
};
use gpui::{Entity, ScrollDelta, TestAppContext, VisualTestContext, point, size};

use super::{
    element::{Placed, in_sight},
    lines::{Lines, Side, width},
    *,
};

const HEIGHTS: Heights = Heights {
    row: 20.0,
    fold: 28.0,
    head: 4.0,
    foot: 60.0,
    view: 200.0,
};

/// A file of so many lines, compared and coloured. In every hundred, one line
/// was changed, one put in and one taken out.
fn file(lines: usize, mode: Mode) -> Open {
    let line = |n: usize| format!("let value_{n} = {n}; // of many\n");
    let base: String = (0..lines).map(line).collect();
    let current: String = (0..lines)
        .map(|n| match n % 100 {
            20 => format!("let other_{n} = {n};\n"),
            50 => line(n) + "call();\n",
            80 => String::new(),
            _ => line(n),
        })
        .collect();
    compared(Text::new(&base), Text::new(&current), mode)
}

/// A file of Rust after all the background does for it.
pub(super) fn compared(base: Text, text: Text, mode: Mode) -> Open {
    let mut open = Open::new(Some(Language::Rust), base, text, mode);
    let changes = diff::compare(open.base(), open.text());
    assert!(open.compared(HEIGHTS, open.text().version(), changes));
    colour(&mut open);
    open
}

/// What the background does for the colours.
fn colour(open: &mut Open) {
    let never = AtomicBool::new(false);
    for colours in [open.colours().cloned(), open.base_colours().cloned()] {
        let colours = colours.unwrap();
        if colours.wants_reading() {
            assert!(open.coloured(&colours.read(&never).unwrap()));
        }
    }
}

pub(super) fn columns(open: &Open) -> usize {
    widest(open.base()).max(widest(open.text()))
}

/// The file in a window of its own, drawn once.
fn shown(open: Open, cx: &mut TestAppContext) -> (Entity<Surface>, &mut VisualTestContext) {
    let columns = columns(&open);
    let (surface, cx) = cx.add_window_view(|_, _| Surface::new(open, columns));
    cx.simulate_resize(size(px(600.0), px(400.0)));
    cx.run_until_parked();
    (surface, cx)
}

fn wheel(across: f32, down: f32, cx: &mut VisualTestContext) {
    cx.simulate_event(ScrollWheelEvent {
        position: point(px(100.0), px(200.0)),
        delta: ScrollDelta::Pixels(point(px(-across), px(-down))),
        ..Default::default()
    });
}

fn shapes(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> usize {
    surface.read_with(cx, |surface, _| surface.lines.as_ref().unwrap().shapes)
}

#[test]
fn the_rows_in_sight_are_those_a_list_of_all_rows_has_there() {
    for mode in [Mode::Changed, Mode::Whole] {
        let open = file(300, mode);
        let rows = open.rows();
        let all: Vec<Placed> = (0..rows.count_rows())
            .map(|row| Placed {
                row: rows.row(row).unwrap(),
                top: top_of(rows, HEIGHTS, row),
                bottom: top_of(rows, HEIGHTS, row + 1),
            })
            .collect();
        let (_, most) = Place::default().scrolled(rows, HEIGHTS);
        let mut top = 0.0;
        while top <= most {
            let mut place = Place::default();
            place.set(rows, HEIGHTS, top);
            let expected = all
                .iter()
                .filter(|placed| placed.bottom > top && placed.top < top + HEIGHTS.view)
                .map(|placed| Placed {
                    row: placed.row.clone(),
                    top: placed.top - top,
                    bottom: placed.bottom - top,
                });
            let found: Vec<Placed> = in_sight(rows, place, HEIGHTS).collect();
            assert_eq!(found, expected.collect::<Vec<_>>(), "{mode:?} at {top}");
            top += 7.5;
        }
    }
}

#[gpui::test]
fn the_wheel_goes_down_and_back_and_never_past_an_end(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    let place = |cx: &mut VisualTestContext| {
        surface.read_with(cx, |surface, _| {
            let (rows, heights) = (surface.open.rows(), surface.heights());
            surface.open.place().scrolled(rows, heights)
        })
    };
    assert_eq!(place(cx).0, 0.0);
    for _ in 0..40 {
        wheel(0.0, 12.5, cx);
    }
    assert_eq!(place(cx).0, 500.0);
    for _ in 0..20 {
        wheel(0.5, -12.5, cx);
    }
    assert_eq!(place(cx).0, 250.0);
    wheel(0.0, 1e6, cx);
    let (top, most) = place(cx);
    assert_eq!(top, most);
    let frames = Rc::new(Cell::new(0));
    cx.update(|_, cx| {
        let frames = frames.clone();
        cx.observe(&surface, move |_, _| frames.set(frames.get() + 1))
            .detach();
    });
    wheel(0.0, 50.0, cx);
    assert_eq!(frames.get(), 0, "nothing moved");
    wheel(0.0, -1e6, cx);
    assert_eq!(frames.get(), 1);
    assert_eq!(place(cx).0, 0.0);

    // Every line fits in 600 pixels, and nothing went sideways by the way.
    wheel(500.0, 0.0, cx);
    assert_eq!(surface.read_with(cx, |surface, _| surface.across), 0.0);
    cx.simulate_resize(size(px(200.0), px(400.0)));
    cx.run_until_parked();
    wheel(500.0, 0.0, cx);
    surface.read_with(cx, |surface, _| {
        assert!(surface.across > 0.0);
        assert_eq!(surface.across, surface.last.across);
    });
}

#[gpui::test]
fn the_end_of_a_line_that_an_edit_made_long_can_be_reached(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(10, Mode::Whole), cx);
    surface.update(cx, |surface, cx| {
        surface.change(cx, |open, heights| {
            let at = open.text().line(3).end;
            let long = "x".repeat(500);
            open.edit(heights, &[(at..at, long.as_str())], Selection::default());
        });
    });
    cx.run_until_parked();
    wheel(1e6, 0.0, cx);
    surface.read_with(cx, |surface, _| {
        let line = surface.open.text().line(3).len() as f64;
        let end = line * width(surface.lines.as_ref().unwrap().advance);
        // Not all of the 600 pixels are for text.
        assert!(surface.across + 600.0 > end, "{}", surface.across);
    });
}

#[gpui::test]
fn only_a_line_that_looks_different_is_shaped_again(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    let edit = |line: usize, text: &str, cx: &mut VisualTestContext| {
        surface.update(cx, |surface, cx| {
            surface.change(cx, |open, heights| {
                let at = open.text().line(line).end;
                open.edit(heights, &[(at..at, text)], Selection::default());
            });
        });
        cx.run_until_parked();
        surface.update(cx, |surface, cx| {
            surface.change(cx, |open, _| colour(open));
        });
        cx.run_until_parked();
    };
    let first = shapes(&surface, cx);
    assert!(first > 0);
    edit(900, " and more", cx);
    assert_eq!(shapes(&surface, cx), first, "a line out of sight");
    edit(3, " and more", cx);
    assert_eq!(shapes(&surface, cx), first + 1, "one line in sight");
    // A new line moves all below it. They keep their shapes, and only the new
    // one is made.
    edit(3, "\nnew();", cx);
    assert_eq!(shapes(&surface, cx), first + 2, "a line put in");
}

#[gpui::test]
fn scrolling_shapes_a_line_once(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    wheel(0.0, 300.0, cx);
    let there = shapes(&surface, cx);
    for step in [-150.0, 100.0, -250.0, 300.0] {
        wheel(0.0, step, cx);
    }
    assert_eq!(shapes(&surface, cx), there);
}

/// Work on the lines of a file that is all one line.
fn one_line(line: &str, cx: &mut TestAppContext, look: impl FnOnce(&Open, &mut Lines, &Window)) {
    let text = Text::new(line);
    let open = Open::new(None, text.clone(), text, Mode::Whole);
    let cx = cx.add_empty_window();
    cx.update(|window, _| look(&open, &mut Lines::new(window), window));
}

#[gpui::test]
fn a_click_and_the_cursor_agree_past_tabs_and_wide_characters(cx: &mut TestAppContext) {
    one_line("\ta\t界👩‍💻\t\tb", cx, |open, lines, window| {
        let line = lines.line(open, Side::Current, 0);
        let piece = lines.piece(open, (Side::Current, 0, 0), &line, 0.0, window);
        let text = open.text().slice(0..open.text().end());
        let stops: Vec<usize> = [
            "",
            "\t",
            "\ta",
            "\ta\t",
            "\ta\t界",
            "\ta\t界👩‍💻",
            "\ta\t界👩‍💻\t",
        ]
        .map(str::len)
        .into_iter()
        .chain([text.len() - 1, text.len()])
        .collect();
        for pair in stops.windows(2) {
            assert!(piece.x_of(pair[0]) < piece.x_of(pair[1]), "{pair:?}");
        }
        for stop in stops {
            assert_eq!(piece.byte_at(piece.x_of(stop)), stop);
        }
        // What follows a tab stands at a stop, whatever is before it.
        let tab = 4.0 * width(lines.advance);
        for byte in ["\t".len(), "\ta\t".len(), text.len() - 1] {
            let stop = piece.x_of(byte) / tab;
            assert!((stop - stop.round()).abs() < 1e-3, "{byte} at {stop}");
        }
    });
}

/// The stand-in for a font draws a wide character in one column, so every
/// estimate is wrong here, as it can be with a font a system falls back to.
#[gpui::test]
fn scrolling_sideways_moves_every_piece_by_as_much(cx: &mut TestAppContext) {
    let line = "漢字かな and\tso on 👩‍💻 ".repeat(1500);
    one_line(&line, cx, |open, lines, window| {
        let line = lines.line(open, Side::Current, 0);
        let mut starts = std::collections::BTreeMap::new();
        let mut look = |across: u32, lines: &mut Lines| {
            let across = f64::from(across);
            let (first, mut x) = lines.first(open, (Side::Current, 0), &line, across, window);
            for number in first..line.columns.pieces() {
                if x >= across + 600.0 {
                    break;
                }
                let start = *starts.entry(number).or_insert(x);
                assert!((start - x).abs() < 1e-3, "piece {number} at {across}");
                x += lines
                    .piece(open, (Side::Current, 0, number), &line, x, window)
                    .width;
            }
            lines.end_frame();
            first
        };
        // To the right it holds as far as the line goes.
        let far = 40_000;
        for across in (0..far).step_by(7) {
            look(across, lines);
        }
        assert!(look(far, lines) > 32);
        for across in (0..far).step_by(7).rev() {
            look(across, lines);
        }
    });
}

#[gpui::test]
fn a_very_long_line_shapes_only_what_is_in_sight(cx: &mut TestAppContext) {
    for unit in ["let a = 1; ", "漢字"] {
        one_line(&unit.repeat(20_000), cx, |open, lines, window| {
            let line = lines.line(open, Side::Current, 0);
            let across = 100_000.0;
            let (first, x) = lines.first(open, (Side::Current, 0), &line, across, window);
            let piece = lines.piece(open, (Side::Current, 0, first), &line, x, window);
            assert!(x <= across && across < x + piece.width, "{unit}");
            assert!(lines.shapes <= 33, "{} for {unit}", lines.shapes);
        });
    }
}
