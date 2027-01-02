//! Lines that are broken to fit the view.

use agent_interface_code_text::{
    undo::{Kind, Typed},
    walk::sight::Shown,
    wraps::{self, Room, Widths},
};

use super::*;
use crate::desktop::design::set_theme;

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
    set_columns(20, &surface, cx);
    (surface, cx)
}

/// Give the lines another room, as a view of another width does.
fn set_columns(columns: usize, surface: &Entity<Surface>, cx: &mut VisualTestContext) {
    surface.update(cx, |surface, cx| {
        surface.open.set_room(Some(Room {
            columns,
            wide: 1.66,
            widths: Widths::default(),
        }));
        cx.notify();
    });
    cx.run_until_parked();
}

/// The screen lines in sight with a line on them, and what of it they show.
fn stretches(surface: &Surface) -> Vec<(Stretch, String)> {
    let sight = surface.sight();
    let lines = sight.lines.iter();
    lines
        .filter_map(|shown| {
            let (side, line) = match shown.on {
                Row::Same { current, .. } | Row::Added { current, .. } => (Side::Current, current),
                Row::Removed { base, .. } => (Side::Base, base),
                Row::Fold(_) => return None,
            };
            let words = text(&surface.open, side).slice(shown.part.bytes.clone());
            Some((Stretch::new(side, line, shown), words.into_owned()))
        })
        .collect()
}

/// A place on the screen line that starts with some words.
fn on(
    words: &str,
    column: usize,
    surface: &Entity<Surface>,
    cx: &mut VisualTestContext,
) -> Point<Pixels> {
    surface.read_with(cx, |surface, _| {
        let sight = surface.sight();
        let is_there = |line: &&Shown| {
            let text = surface.open.text().slice(line.part.bytes.clone());
            matches!(line.on, Row::Added { .. }) && text.starts_with(words)
        };
        let line = sight.lines.iter().find(is_there).unwrap();
        let middle = f64::midpoint(line.top, line.bottom()) as f32;
        let advance = surface.lines.as_ref().unwrap().advance;
        surface.last.text.origin + point(advance * column as f32, px(middle))
    })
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

/// The first screen line of a line starts at the same byte in any room.
#[gpui::test]
fn another_room_draws_every_screen_line_to_its_own_end(cx: &mut TestAppContext) {
    let long = paragraph("w");
    let (surface, cx) = shown_broken(("line 40\n", &long), Mode::Changed, cx);
    for columns in [20, 31, 12, 20] {
        set_columns(columns, &surface, cx);
        surface.read_with(cx, |surface, _| {
            let shown = stretches(surface).into_iter();
            let wanted: Vec<_> = shown.map(|(shown, _)| shown.start..shown.end).collect();
            let drawn = &surface.lines.as_ref().unwrap().drawn;
            assert_eq!(*drawn, wanted, "for {columns} columns");
            assert!(drawn.iter().any(|bytes| bytes.len() > columns / 2));
        });
    }
}

#[gpui::test]
fn the_pointer_selects_on_the_screen_line_it_is_on(cx: &mut TestAppContext) {
    let long = paragraph("w");
    let (surface, cx) = shown_broken(("line 40\n", &long), Mode::Changed, cx);
    press(on("w004", 5, &surface, cx), 1, cx);
    drag(on("w008", 4, &surface, cx), cx);
    assert_eq!(selected(&surface, cx), ["", "w005 w006 w007 w008"]);
    release(corner(), cx);
    // In a word, and right of where the line is broken.
    for (column, word) in [(6, "w005"), (30, "w007")] {
        press(on("w004", column, &surface, cx), 2, cx);
        assert_eq!(selected(&surface, cx), ["", word]);
        release(corner(), cx);
    }
    press(on("w004", 6, &surface, cx), 3, cx);
    assert_eq!(selected(&surface, cx), ["", long.as_str()]);
}

/// Both are at the same byte.
#[gpui::test]
fn a_click_right_of_a_break_is_not_one_at_the_start_of_the_next_screen_line(
    cx: &mut TestAppContext,
) {
    let long = paragraph("w");
    let (surface, cx) = shown_broken(("line 40\n", &long), Mode::Changed, cx);
    for (words, column, side) in [
        ("w004", 30, wraps::Side::Before),
        ("w008", 0, wraps::Side::After),
        ("w004", 30, wraps::Side::Before),
    ] {
        let there = on(words, column, &surface, cx);
        press(there, 1, cx);
        // Hardly any click is without a small move.
        drag(there + point(px(1.0), px(0.0)), cx);
        release(corner(), cx);
        surface.read_with(cx, |surface, _| {
            let open = &surface.open;
            let head = open.selection().head;
            assert_eq!(open.text().slice(head..head + 4), "w008");
            assert_eq!(open.side(), side, "{words} at {column}");
            // The caret is drawn there as well.
            let caret = surface.last.typed_at.unwrap();
            assert!(caret.top() <= there.y && there.y < caret.bottom());
        });
    }
}

#[gpui::test]
fn a_tab_goes_to_the_stops_of_its_screen_line(cx: &mut TestAppContext) {
    // From the start of the line, the letter behind it would stand at 5.
    let line = "aaaa bbbb cccc ddd eeee\tf gg\n";
    let (surface, cx) = shown_broken(("line 40\n", line), Mode::Changed, cx);
    press(on("eeee", 8, &surface, cx), 1, cx);
    drag(on("eeee", 9, &surface, cx), cx);
    assert_eq!(selected(&surface, cx), ["", "f"]);
}

#[gpui::test]
fn changed_words_stand_where_they_are_on_their_screen_line(cx: &mut TestAppContext) {
    let before = paragraph("w");
    let after = before.replace("w050", "other");
    let (surface, cx) = shown_broken((&before, &after), Mode::Changed, cx);
    let mut found = Vec::new();
    for down in [0.0, 500.0] {
        wheel(0.0, down, cx);
        cx.update(|window, cx| {
            surface.update(cx, |surface, _| {
                let stretches = stretches(surface);
                let (open, lines) = (&surface.open, surface.lines.as_mut().unwrap());
                let is_changed = |side, line| match side {
                    Side::Base => open.rows().row_of_removed(line).is_some(),
                    Side::Current => open.rows().changes()[0].current.contains(&line),
                };
                for (stretch, words) in stretches {
                    if !is_changed(stretch.side, stretch.line) {
                        continue;
                    }
                    let line = lines.line(open, stretch);
                    let piece = lines.piece(open, (stretch, 0), &line, 0.0, window);
                    let pieces = [(0.0, stretch.before, piece)];
                    for (from, to) in marked(open, lines, 0, stretch, &pieces) {
                        let advance = width(lines.advance);
                        let column = |x: f64| (x / advance).round() as usize;
                        found.push(words[column(from)..column(to)].to_owned());
                    }
                }
            });
        });
    }
    assert_eq!(found, ["w050", "other"]);
}

/// A thousand words on one line.
fn long_line() -> String {
    (0..1000).map(|n| format!("w{n:03} ")).collect()
}

/// A file in a window of its own whose lines are broken to fit, drawn once.
pub(super) fn shown_wrapped(
    open: Open,
    cx: &mut TestAppContext,
) -> (Entity<Surface>, &mut VisualTestContext) {
    shown_as(|cx| Surface::new(open, cx).wrapped(cx), cx)
}

fn shown_as(
    surface: impl FnOnce(&mut Context<Surface>) -> Surface,
    cx: &mut TestAppContext,
) -> (Entity<Surface>, &mut VisualTestContext) {
    // A pane has its size in its first frame, and that goes to the place once.
    let window = cx.open_window(size(px(600.0), px(400.0)), |_, cx| surface(cx));
    let surface = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(*window, cx).into_mut();
    cx.run_until_parked();
    (surface, cx)
}

/// The columns that the text of the last frame had room for.
fn columns(surface: &Surface) -> usize {
    let advance = width(surface.lines.as_ref().unwrap().advance);
    let space = f64::from(tokens().size.code_past);
    ((width(surface.last.text.size.width) - space) / advance) as usize
}

/// The first screen line in the view, and how far down it starts.
fn top(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> (String, f64) {
    surface.read_with(cx, |surface, _| {
        let (_, words) = stretches(surface).swap_remove(0);
        (words, surface.sight().lines[0].top)
    })
}

#[gpui::test]
fn lines_fit_a_view_of_any_width_and_do_not_go_sideways(cx: &mut TestAppContext) {
    let text = Text::new(&("above\n".to_owned() + &long_line() + "\nbelow\n"));
    let (surface, cx) = shown_wrapped(compared(text.clone(), text, Mode::Whole), cx);
    wheel(0.0, 700.0, cx);
    let read = surface.read_with(cx, |surface, _| stretches(surface)[0].0.start);
    for wide in [600.0, 300.0, 450.0, 600.0] {
        cx.simulate_resize(size(px(wide), px(400.0)));
        cx.run_until_parked();
        for key in ["right", "right"] {
            self::key(key, &surface, cx);
        }
        wheel(500.0, 0.0, cx);
        surface.read_with(cx, |surface, _| {
            let (columns, shown) = (columns(surface), stretches(surface));
            let first = shown[0].0;
            assert!(
                (first.start..first.end).contains(&read),
                "{first:?} at {wide}"
            );
            let ink = shown.iter().map(|(_, words)| words.trim_end().len());
            let most = ink.max().unwrap();
            assert!(
                (columns - 5..=columns).contains(&most),
                "{most} of {columns}"
            );
            let wanted: Vec<_> = shown
                .iter()
                .map(|(shown, _)| shown.start..shown.end)
                .collect();
            assert_eq!(surface.lines.as_ref().unwrap().drawn, wanted);
            // Nor is there a strip for a thumb.
            assert_eq!(surface.heights().view, 400.0);
            assert_eq!((surface.across, surface.last.across), (0.0, 0.0));
            assert!(surface.open.wants_counting().is_none(), "at {wide}");
        });
    }
}

/// The columns of the widest screen line in sight as it is drawn, and those
/// there are. The space that a line ends with does not count.
fn drawn_columns(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> (f64, f64) {
    cx.update(|window, cx| {
        surface.update(cx, |surface, _| {
            let (columns, shown) = (columns(surface), stretches(surface));
            let (open, lines) = (&surface.open, surface.lines.as_mut().unwrap());
            let advance = width(lines.advance);
            let mut widest = 0.0_f64;
            for (stretch, _) in shown {
                let line = lines.line(open, stretch);
                let pieces = 0..line.columns.pieces();
                let drawn: f64 = pieces
                    .map(|piece| {
                        lines
                            .piece(open, (stretch, piece), &line, 0.0, window)
                            .width
                    })
                    .sum();
                widest = widest.max(drawn / advance - 1.0);
            }
            (widest, columns as f64)
        })
    })
}

/// The stand-in for a font draws each part of a joined character by itself, so
/// these are wider than the two columns that Unicode gives them.
#[gpui::test]
fn lines_of_other_fonts_fit_as_they_are_drawn(cx: &mut TestAppContext) {
    let text = Text::new(&"👩‍💻 ".repeat(300));
    let (surface, cx) = shown_wrapped(compared(text.clone(), text, Mode::Whole), cx);
    let (widest, room) = drawn_columns(&surface, cx);
    assert!(widest <= room + 1e-3, "{widest} of {room}");
    assert!(widest > room - 5.0, "{widest} of {room}");

    // The font gets larger while the file is open.
    let mut design = tokens().clone();
    design.text.code.size *= 1.5;
    set_theme(design);
    surface.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let (widest, larger) = drawn_columns(&surface, cx);
    assert!(larger < room, "{larger} after {room}");
    assert!(widest <= larger + 1e-3, "{widest} of {larger}");
    assert!(widest > larger - 5.0, "{widest} of {larger}");
    surface.read_with(cx, |surface, _| {
        assert!(surface.wrap.as_ref().unwrap().is_measured());
        assert!(surface.open.wants_counting().is_none());
    });
}

/// Only the new one has the characters, in a line that was taken out since.
#[gpui::test]
fn lines_of_other_fonts_in_another_base_fit_as_well(cx: &mut TestAppContext) {
    let text = Text::new("kept\n");
    let (surface, cx) = shown_wrapped(compared(text.clone(), text, Mode::Whole), cx);
    let base = Text::new(&("kept\n".to_owned() + &"👩‍💻 ".repeat(300) + "\n"));
    surface.update(cx, |surface, cx| {
        surface.rebase(base, Some(Mode::Changed), None, cx);
    });
    cx.run_until_parked();
    let (widest, room) = drawn_columns(&surface, cx);
    assert!(widest <= room + 1e-3, "{widest} of {room}");
    assert!(widest > room - 5.0, "{widest} of {room}");
}

#[gpui::test]
fn the_first_frame_waits_for_the_widths_but_not_long(cx: &mut TestAppContext) {
    let text = Text::new(&long_line());
    let (surface, cx) = shown_wrapped(compared(text.clone(), text, Mode::Whole), cx);
    // As if the background took long: it is not asked for anything.
    surface.update(cx, |surface, cx| {
        surface.jobs.measure_again();
        surface.lines = None;
        surface.hold_first_frame(cx);
        cx.notify();
    });
    cx.run_until_parked();
    let is_drawn =
        |cx: &mut VisualTestContext| surface.read_with(cx, |surface, _| surface.lines.is_some());
    assert!(!is_drawn(cx));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(30));
    cx.run_until_parked();
    assert!(is_drawn(cx));
}

/// Of a text in no language that is compared, nothing else is waited for.
#[gpui::test]
fn a_view_that_is_ready_but_for_the_widths_waits_for_them(cx: &mut TestAppContext) {
    let text = Text::new(&"👩‍💻 ".repeat(300));
    let mut open = Open::new(None, text.clone(), text.clone(), Mode::Whole);
    assert!(open.compared(HEIGHTS, text.version(), Vec::new()));
    let surface = cx.new(|cx| Surface::new(open, cx).wrapped(cx));
    let holds =
        |cx: &mut TestAppContext| surface.update(cx, |surface, _| surface.holds_first_frame());
    assert!(holds(cx));
    cx.run_until_parked();
    assert!(!holds(cx));
}

/// In the middle of a long line that has changed, in a file with an edit that is
/// not saved.
#[gpui::test]
fn lines_are_let_go_and_broken_again_where_they_are_read(cx: &mut TestAppContext) {
    let short = |lines: Range<usize>| -> String { lines.map(|n| format!("line {n}\n")).collect() };
    let saved = short(0..5) + &long_line() + "\n" + &short(6..90);
    let base = Text::new(&saved.replace("w500", "other"));
    let open = compared(base, Text::new(&saved), Mode::Whole);
    let (surface, cx) = shown_wrapped(open, cx);
    let typed = Typed {
        edits: vec![(0..0, "new ".to_owned())],
        selection: Selection::default(),
        kind: Kind::Command,
    };
    surface.update(cx, |surface, cx| {
        surface.change(cx, |open, heights| open.change(heights, &typed));
    });
    cx.run_until_parked();
    wheel(0.0, 700.0, cx);
    let there = top(&surface, cx);
    assert!(!there.0.starts_with("w000 "), "{there:?}");
    let set_wrapped = |wraps: bool, cx: &mut VisualTestContext| {
        surface.update(cx, |surface, cx| surface.set_wrapped(wraps, cx));
        cx.run_until_parked();
    };

    set_wrapped(false, cx);
    let (words, _) = top(&surface, cx);
    assert!(words.starts_with("w000 ") && words.contains("w999"));
    wheel(3000.0, 0.0, cx);
    let across = |cx: &mut VisualTestContext| {
        surface.read_with(cx, |surface, _| (surface.across, surface.last.across))
    };
    assert_eq!(across(cx).0, 3000.0);

    set_wrapped(true, cx);
    assert_eq!(top(&surface, cx), there);
    assert_eq!(across(cx), (0.0, 0.0));
    let text = |cx: &mut VisualTestContext| {
        surface.read_with(cx, |surface, _| {
            let text = surface.open.text();
            text.slice(0..text.end()).into_owned()
        })
    };
    assert_eq!(text(cx), "new ".to_owned() + &saved);
    surface.update(cx, |surface, cx| {
        surface.change(cx, |open, heights| open.undo(heights).unwrap());
    });
    assert_eq!(text(cx), saved);
}

/// The longest line was still looked for when the lines were broken.
#[gpui::test]
fn a_late_answer_for_unbroken_lines_leaves_the_widths_to_be_measured(cx: &mut TestAppContext) {
    let text = Text::new(&"👩‍💻 ".repeat(300));
    let open = compared(text.clone(), text, Mode::Whole);
    let (surface, cx) = shown_as(|cx| Surface::new(open, cx), cx);
    surface.update(cx, |surface, cx| {
        surface.set_wrapped(true, cx);
        surface.take_widest(surface.open.text().version(), (900, 900), cx);
    });
    cx.run_until_parked();
    surface.read_with(cx, |surface, _| {
        assert!(surface.wrap.as_ref().unwrap().is_measured());
    });
    let (widest, room) = drawn_columns(&surface, cx);
    assert!(widest <= room + 1e-3, "{widest} of {room}");
}

/// The view that is to replace another one of the same file, as when its base
/// is another one.
fn shown_beside<'a>(
    before: &Entity<Surface>,
    open: Open,
    cx: &'a mut TestAppContext,
) -> (Entity<Surface>, &'a mut VisualTestContext) {
    fn next(before: &Entity<Surface>, open: Open, cx: &mut Context<Surface>) -> Surface {
        let mut surface = Surface::new(open, cx).wrapped(cx);
        surface.stand_beside(before.read(cx));
        let line = before.read(cx).first_line();
        surface.go_to_line(line, cx);
        surface
    }
    shown_as(
        |cx| {
            // One in between that was never drawn hands on what it waits for.
            let again = compared(open.base().clone(), open.text().clone(), open.mode());
            let between = cx.new(|cx| next(before, again, cx));
            next(&between, open, cx)
        },
        cx,
    )
}

#[gpui::test]
fn another_view_of_a_file_starts_at_the_same_screen_line(cx: &mut TestAppContext) {
    let short = |lines: Range<usize>| -> String { lines.map(|n| format!("line {n}\n")).collect() };
    let nothing = || Text::new("");
    let whole = |text: &str| compared(nothing(), Text::new(text), Mode::Whole);
    // All of the text is one line, or it is one of many.
    for (above, down) in [(0, 0.0), (0, 700.0), (5, 700.0)] {
        let text = short(0..above) + &long_line();
        let (before, cx) = shown_wrapped(whole(&text), cx);
        wheel(0.0, down, cx);
        let there = top(&before, cx).0;
        let base = Text::new(&(text.clone() + "\nanother base\n"));
        let next = compared(base, Text::new(&text), Mode::Whole);
        let (next, cx) = shown_beside(&before, next, cx);
        // Only above the first line there is a space.
        let space = if down == 0.0 { 4.0 } else { 0.0 };
        assert_eq!(top(&next, cx), (there, space), "{above} above, {down} down");
    }

    // The line is gone, and the last one is read from its start.
    let text = short(0..5) + &long_line();
    let (before, cx) = shown_wrapped(whole(&text), cx);
    wheel(0.0, 700.0, cx);
    let shorter = short(0..1) + &long_line();
    let (next, cx) = shown_beside(&before, whole(&shorter), cx);
    assert!(
        top(&next, cx).0.starts_with("w000 "),
        "{:?}",
        top(&next, cx)
    );

    // It is folded away, and its fold comes there.
    let text = short(0..20) + &long_line() + "\n" + &short(21..120);
    let (before, cx) = shown_wrapped(whole(&text), cx);
    wheel(0.0, 1100.0, cx);
    assert_eq!(before.read_with(cx, |surface, _| surface.first_line()), 20);
    let changed = |(n, line): (usize, &str)| match n {
        2 | 70..100 => format!("other {n}\n"),
        _ => format!("{line}\n"),
    };
    let base: String = text.lines().enumerate().map(changed).collect();
    let next = compared(Text::new(&base), Text::new(&text), Mode::Changed);
    let (next, cx) = shown_beside(&before, next, cx);
    next.read_with(cx, |surface, _| {
        let first = &surface.sight().lines[0];
        assert_eq!((&first.on, first.top), (&Row::Fold(6..67), 0.0));
    });
}
