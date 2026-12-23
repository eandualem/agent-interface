//! Lines that are broken to fit the view.

use agent_interface_code_text::{
    walk::sight::Shown,
    wraps::{Room, Widths},
};

use super::*;

/// A line of a hundred words. A room of 20 columns has space for four, so it
/// is higher than the view.
fn paragraph(word: &str) -> String {
    (0..100)
        .map(|n| format!("{word}{n:03} "))
        .collect::<String>()
        + "\n"
}

/// A file with such a line in the place of another, or of a short one, drawn
/// with its lines broken.
fn shown_broken<'a>(
    (before, after): (&str, &str),
    mode: Mode,
    cx: &'a mut TestAppContext,
) -> (Entity<Surface>, &'a mut VisualTestContext) {
    let text = |changed: &str| {
        let lines =
            |lines: Range<usize>| -> String { lines.map(|n| format!("line {n}\n")).collect() };
        Text::new(&(lines(0..40) + changed + &lines(41..80)))
    };
    let (surface, cx) = shown(compared(text(before), text(after), mode), cx);
    surface.update(cx, |surface, cx| {
        surface.open.set_room(Some(Room {
            columns: 20,
            wide: 1.66,
            widths: Widths::default(),
        }));
        cx.notify();
    });
    cx.run_until_parked();
    (surface, cx)
}

/// The first and the last screen line of the line put in, if they are in sight.
fn ends(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> [Option<Shown>; 2] {
    surface.read_with(cx, |surface, _| {
        let sight = surface.sight();
        let is_changed = |line: &&Shown| matches!(line.on, Row::Added { .. });
        let mut lines = sight.lines.iter().filter(is_changed);
        let first = lines.clone().find(|line| line.starts_line());
        [first, lines.rfind(|line| line.ends_line())].map(|line| line.cloned())
    })
}

/// The words the reader is taken to read, and how far down the view.
fn read(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> (String, f64) {
    surface.read_with(cx, |surface, _| {
        let line = surface.line_read().unwrap();
        let text = match line.on {
            Row::Removed { .. } => surface.open.base(),
            _ => surface.open.text(),
        };
        (text.slice(line.part.bytes).into_owned(), line.top)
    })
}

#[gpui::test]
fn a_step_back_goes_to_the_first_screen_line_of_the_change(cx: &mut TestAppContext) {
    // The edge cuts the first screen line, or is further down in the change.
    for down in [130.0, 300.0] {
        let long = paragraph("w");
        let changed = ("line 40\n", long.as_str());
        let (surface, cx) = shown_broken(changed, Mode::Whole, cx);
        let events = told(&surface, cx);
        let is_put = |surface: &Entity<Surface>, cx: &mut VisualTestContext| {
            let top = ends(surface, cx)[0].as_ref().unwrap().top;
            let view = surface.read_with(cx, |surface, _| surface.heights().view);
            assert!((top / view - 0.3).abs() < 1e-6, "{top} of {view}");
        };
        key("f7", &surface, cx);
        is_put(&surface, cx);
        wheel(0.0, down, cx);
        key("shift-f7", &surface, cx);
        is_put(&surface, cx);
        assert!(events.take().is_empty(), "it was at this change all along");
        key("shift-f7", &surface, cx);
        assert_eq!(events.take(), [SurfaceEvent::PreviousFile]);
    }
}

#[gpui::test]
fn a_change_is_seen_once_its_last_screen_line_was_in_the_view(cx: &mut TestAppContext) {
    let long = paragraph("w");
    let changed = ("line 40\n", long.as_str());
    let (surface, cx) = shown_broken(changed, Mode::Changed, cx);
    let events = told(&surface, cx);
    assert!(ends(&surface, cx)[0].is_some());
    assert!(
        !is_seen_after(2000, &events, cx),
        "it goes on below the view"
    );
    while ends(&surface, cx)[1].is_none() {
        wheel(0.0, 15.0, cx);
    }
    // Some of it is in the view, but not all.
    assert!(!is_seen_after(2000, &events, cx));
    wheel(0.0, 15.0, cx);
    assert!(is_seen_after(800, &events, cx));
}

#[gpui::test]
fn the_row_to_the_next_file_stands_below_the_last_screen_line(cx: &mut TestAppContext) {
    let long = paragraph("w");
    let changed = ("line 40\n", long.as_str());
    let (surface, cx) = shown_broken(changed, Mode::Changed, cx);
    name_next(Some("quays.rs"), &surface, cx);
    assert_eq!(next_row(&surface, cx), None);
    surface.update(cx, |surface, cx| surface.scroll(f64::INFINITY, cx));
    cx.run_until_parked();
    let row = next_row(&surface, cx).unwrap();
    let last = surface.read_with(cx, |surface, _| {
        surface.sight().lines.last().unwrap().bottom()
    });
    assert_eq!(row.start, last + 14.0);
    assert!(row.end <= 400.0, "{row:?}");
}

#[gpui::test]
fn the_screen_line_that_is_read_stays_when_the_file_is_shown_the_other_way(
    cx: &mut TestAppContext,
) {
    let long = paragraph("w");
    let changed = ("line 40\n", long.as_str());
    for mode in [Mode::Changed, Mode::Whole] {
        for stepped in [false, true] {
            let (surface, cx) = shown_broken(changed, mode, cx);
            surface.update(cx, |surface, cx| surface.go_to_change(GoTo::First, cx));
            cx.run_until_parked();
            if stepped {
                // It is still the change last gone to, but its start is not in
                // the view.
                surface.update(cx, |surface, _| {
                    surface.open.scroll(surface.heights(), 250.0);
                    assert!(surface.stepped_to().is_some());
                });
            } else {
                wheel(0.0, 250.0, cx);
            }
            let there = read(&surface, cx);
            assert!(there.0.starts_with("w0"), "{there:?}");
            for _ in 0..3 {
                switch(&surface, cx);
                let now = read(&surface, cx);
                assert_eq!(now.0, there.0, "{mode:?}, {stepped}");
                assert!((now.1 - there.1).abs() < 1e-6, "{now:?}, {there:?}");
            }
        }
    }
}

#[gpui::test]
fn what_stands_in_the_place_of_a_line_taken_out_is_read_from_its_start(cx: &mut TestAppContext) {
    let (gone, new) = (paragraph("gone"), paragraph("new"));
    let (surface, cx) = shown_broken((&gone, &new), Mode::Changed, cx);
    wheel(0.0, 250.0, cx);
    let there = read(&surface, cx);
    assert!(there.0.starts_with("gone0"), "{there:?}");
    switch(&surface, cx);
    let now = read(&surface, cx);
    assert!(now.0.starts_with("new000"), "{now:?}");
    assert!((now.1 - there.1).abs() < 1e-6, "{now:?}, {there:?}");
}
