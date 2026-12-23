use std::sync::atomic::AtomicBool;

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
    let (base, text) = (Text::new(&base), Text::new(&current));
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

/// The file in a window of its own, drawn once.
fn shown(open: Open, cx: &mut TestAppContext) -> (Entity<Surface>, &mut VisualTestContext) {
    let columns = widest(open.base()).max(widest(open.text()));
    let (surface, cx) = cx.add_window_view(|_, _| Surface::new(open, columns));
    cx.simulate_resize(size(px(600.0), px(400.0)));
    cx.run_until_parked();
    (surface, cx)
}

fn wheel(across: f32, down: f32, cx: &mut VisualTestContext) {
    cx.simulate_event(ScrollWheelEvent {
        position: point(px(300.0), px(200.0)),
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
    wheel(0.0, -1e6, cx);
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
