use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::atomic::AtomicBool,
};

use agent_interface_code_text::{
    colour::Language,
    columns::widest,
    diff,
    open::Arrived,
    place::{Place, top_of},
    rows::Row,
    text::{Selection, Text},
    unsaved::{Question, Stand},
};
use gpui::{
    Entity, Keystroke, Modifiers, MouseDownEvent, Point, ScrollDelta, TestAppContext,
    VisualTestContext, point, size,
};

use super::{
    element::marked,
    fold::Button,
    lines::{Lines, Side, Stretch, text, width},
    next::Next,
    *,
};

mod back;
mod broken;
mod found;
mod typing;

const HEIGHTS: Heights = Heights {
    row: 20.0,
    fold: 28.0,
    head: 4.0,
    below: 0.0,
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

/// The file in a window of its own, drawn once.
fn shown(open: Open, cx: &mut TestAppContext) -> (Entity<Surface>, &mut VisualTestContext) {
    let (surface, cx) = cx.add_window_view(|_, cx| Surface::new(open, cx));
    cx.update(|window, _| window.activate_window());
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

#[gpui::test]
fn the_wheel_goes_down_and_back_and_never_past_an_end(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    let place = |cx: &mut VisualTestContext| {
        surface.read_with(cx, |surface, _| {
            surface.open.place().scrolled(&surface.walk())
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
fn the_rows_end_above_the_thumb_that_goes_sideways(cx: &mut TestAppContext) {
    let view = |surface: &Entity<Surface>, cx: &mut VisualTestContext| {
        surface.read_with(cx, |surface, _| surface.heights().view)
    };
    let below = 400.0 - f64::from(tokens().size.scroll_thumb);
    // Twice as wide in the stand-in for a font as their columns say, or more.
    // So only the frame that draws them finds that they do not fit.
    let advance = cx
        .add_empty_window()
        .update(|window, _| width(Lines::new(window).advance));
    let family = "👨‍👩‍👧‍👦".repeat((150.0 / advance) as usize);
    let text = Text::new(&family);
    let (surface, cx) = shown(compared(text.clone(), text, Mode::Whole), cx);
    surface.read_with(cx, |surface, _| {
        let columns = surface.widest as f64 * advance;
        assert!(columns > 0.0 && columns < 400.0, "{columns}");
    });
    assert!(view(&surface, cx) < below);

    let (surface, cx) = shown(file(100, Mode::Whole), cx);
    assert_eq!(view(&surface, cx), 400.0, "every line fits");
    cx.simulate_resize(size(px(200.0), px(400.0)));
    cx.run_until_parked();
    assert!(view(&surface, cx) < below);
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
    // Without that line, there is nowhere to go any more.
    surface.update(cx, |surface, cx| {
        surface.change(cx, |open, heights| {
            let end = open.text().line(3).end;
            open.edit(heights, &[(end - 500..end, "")], Selection::default());
        });
    });
    cx.run_until_parked();
    assert_eq!(surface.read_with(cx, |surface, _| surface.last.across), 0.0);
}

/// The stand-in for a font draws each part of a joined character by itself, so
/// this line is longer than its columns say. Most of it is past what is always
/// shaped.
#[gpui::test]
fn measuring_the_text_again_does_not_move_someone_at_the_end_of_a_line(cx: &mut TestAppContext) {
    let text = Text::new(&("👩‍💻".repeat(300) + "\nuse one;\n"));
    let open = compared(text.clone(), text, Mode::Whole);
    let (surface, cx) = shown(open, cx);
    for _ in 0..5 {
        wheel(1e6, 0.0, cx);
    }
    let longest = |surface: &Surface| surface.lines.as_ref().unwrap().longest;
    let before = surface.read_with(cx, |surface, _| {
        let lines = surface.lines.as_ref().unwrap();
        assert!(lines.longest > surface.widest as f64 * width(lines.advance));
        lines.longest
    });
    // Seen before every frame.
    let least = Rc::new(Cell::new(f64::INFINITY));
    cx.update(|_, cx| {
        let least = least.clone();
        cx.observe(&surface, move |surface, cx| {
            least.set(least.get().min(longest(surface.read(cx))));
        })
        .detach();
    });
    surface.update(cx, |surface, cx| {
        surface.change(cx, |open, heights| {
            open.edit(heights, &[(0..0, "use two;\n")], Selection::default());
        });
    });
    cx.run_until_parked();
    assert_eq!(least.get(), before);
}

#[gpui::test]
fn nobody_stays_past_the_end_of_a_line_that_was_made_shorter(cx: &mut TestAppContext) {
    let short = Text::new("use one;\n");
    let long = Text::new(&("call(); ".repeat(200) + "\nuse one;\n"));
    let (surface, cx) = shown(compared(short.clone(), long, Mode::Whole), cx);
    wheel(1e6, 0.0, cx);
    assert!(surface.read_with(cx, |surface, _| surface.across) > 0.0);
    // It is compared and measured before there is a frame of it.
    surface.update(cx, |surface, cx| {
        let text = Text::new("use one;\nuse two;\n");
        let arrived = Arrived::new(&short, surface.open.left(), &text);
        assert!(surface.change(cx, |open, heights| open.arrived(heights, arrived)));
        let columns = (widest(&short), widest(&text));
        surface.take_widest(surface.open.text().version(), columns, cx);
    });
    cx.run_until_parked();
    assert_eq!(surface.read_with(cx, |surface, _| surface.last.across), 0.0);
    assert_eq!(drawn_at(&surface, cx), 0.0);
}

/// How far sideways the last frame was drawn.
fn drawn_at(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> f64 {
    surface.read_with(cx, |surface, _| surface.lines.as_ref().unwrap().across)
}

#[gpui::test]
fn a_line_that_comes_back_into_sight_is_drawn_where_it_was_left(cx: &mut TestAppContext) {
    let text = Text::new(&("👩‍💻".repeat(300) + "\n" + &"use one;\n".repeat(100)));
    let (surface, cx) = shown(compared(text.clone(), text, Mode::Whole), cx);
    for _ in 0..5 {
        wheel(1e6, 0.0, cx);
    }
    wheel(0.0, 1000.0, cx);
    // Measured while the longest line is out of sight, where only its columns
    // count.
    surface.update(cx, |surface, cx| {
        surface.change(cx, |open, heights| {
            let end = open.text().end();
            open.edit(heights, &[(end..end, "use two;\n")], Selection::default());
        });
    });
    cx.run_until_parked();
    let without = drawn_at(&surface, cx);
    wheel(0.0, -1e6, cx);
    let now = drawn_at(&surface, cx);
    assert!(now > without, "{now} after {without}");
    let wanted = surface.read_with(cx, |surface, _| surface.across.min(surface.last.across));
    assert_eq!(now, wanted);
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

/// A line that is not broken.
fn whole(open: &Open, side: Side, line: usize) -> Stretch {
    let Range { start, end } = text(open, side).line(line);
    Stretch {
        side,
        line,
        before: 0,
        start,
        end,
    }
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
        let all = whole(open, Side::Current, 0);
        let line = lines.line(open, all);
        let piece = lines.piece(open, (all, 0), &line, 0.0, window);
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
        let all = whole(open, Side::Current, 0);
        let line = lines.line(open, all);
        let mut starts = std::collections::BTreeMap::new();
        let mut look = |across: u32, lines: &mut Lines| {
            let across = f64::from(across);
            let (first, mut x) = lines.first(open, all, &line, across, window);
            for number in first..line.columns.pieces() {
                if x >= across + 600.0 {
                    break;
                }
                let start = *starts.entry(number).or_insert(x);
                assert!((start - x).abs() < 1e-3, "piece {number} at {across}");
                x += lines.piece(open, (all, number), &line, x, window).width;
            }
            lines.end_frame();
            first
        };
        // To the right it holds as far as the line goes.
        let far = 40_000;
        for across in (0..far).step_by(7) {
            look(across, lines);
        }
        assert!(look(far, lines) > lines::NEAR);
        for across in (0..far).step_by(7).rev() {
            look(across, lines);
        }
    });
}

/// Every estimate is wrong here as well.
#[gpui::test]
fn a_jump_to_the_right_ends_where_scrolling_there_does(cx: &mut TestAppContext) {
    let line = "漢字，한글 and\tso on。".repeat(500);
    one_line(&line, cx, |open, lines, window| {
        let all = whole(open, Side::Current, 0);
        let line = lines.line(open, all);
        let (first, x) = lines.first(open, all, &line, 3000.0, window);
        assert!((2..=lines::NEAR).contains(&first), "{first}");
        assert_eq!(lines.shapes, 0);
        let end = (0..first).fold(0.0, |x, piece| {
            x + lines.piece(open, (all, piece), &line, x, window).width
        });
        assert!((x - end).abs() < 1e-3, "{x}, but shaped {end}");
    });
}

/// The view goes to the caret by where that is said to stand, before anything on the
/// left of it is drawn. Every estimate is wrong here as well.
#[gpui::test]
fn the_caret_far_to_the_right_stands_where_its_character_is_drawn(cx: &mut TestAppContext) {
    let unit = "漢字，한글 and\tso on。";
    let byte = 24 * unit.len() + "漢字，".len();
    one_line(&unit.repeat(500), cx, |open, lines, window| {
        let all = whole(open, Side::Current, 0);
        let caret = lines.x_of(open, all, byte, window);
        assert_eq!(lines.shapes, 1, "only the piece it stands in");
        let line = lines.line(open, all);
        let last = line.columns.at_byte(byte);
        assert!((2..=lines::NEAR).contains(&last), "{last}");
        let x = (0..last).fold(0.0, |x, piece| {
            x + lines.piece(open, (all, piece), &line, x, window).width
        });
        let shaped = lines.piece(open, (all, last), &line, x, window);
        let drawn = x + shaped.x_of(byte - line.columns.bytes(last).start);
        assert!(
            (caret - drawn).abs() < 1e-3,
            "{caret}, but drawn at {drawn}"
        );
    });
}

#[gpui::test]
fn a_very_long_line_shapes_only_what_is_in_sight(cx: &mut TestAppContext) {
    // In no two places the same, or a piece would be shaped already.
    let accents = (0..20_000).map(|n| format!("e\u{301}{n} ")).collect();
    let texts = [
        ("let a = 1; ".repeat(20_000), 1),
        ("漢字".repeat(20_000), 1),
        // Only shaping can tell how wide these are, so those near the start
        // are shaped too.
        (accents, lines::NEAR + 1),
    ];
    for (text, shapes) in texts {
        one_line(&text, cx, |open, lines, window| {
            let all = whole(open, Side::Current, 0);
            let line = lines.line(open, all);
            let across = 100_000.0;
            let (first, x) = lines.first(open, all, &line, across, window);
            let piece = lines.piece(open, (all, first), &line, x, window);
            assert!(x <= across && across < x + piece.width, "{shapes}");
            assert_eq!(lines.shapes, shapes);
        });
    }
}

/// The middle of a row, right before a column.
fn spot(
    surface: &Entity<Surface>,
    row: usize,
    column: usize,
    cx: &mut VisualTestContext,
) -> Point<Pixels> {
    surface.read_with(cx, |surface, _| {
        let (rows, heights) = (surface.open.rows(), surface.heights());
        let middle = (top_of(rows, heights, row) + top_of(rows, heights, row + 1)) / 2.0;
        let advance = surface.lines.as_ref().unwrap().advance;
        let y = middle - surface.open.place().scrolled(&surface.walk()).0 + 1.0;
        surface.last.text.origin + point(advance * column as f32, px(y as f32))
    })
}

fn press(at: Point<Pixels>, clicks: usize, cx: &mut VisualTestContext) {
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        click_count: clicks,
        ..Default::default()
    });
}

fn drag(to: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
}

fn release(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
}

fn corner() -> Point<Pixels> {
    point(px(0.0), px(0.0))
}

/// What is selected in the base text and in the current one.
fn selected(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> [String; 2] {
    surface.read_with(cx, |surface, _| {
        [Side::Base, Side::Current].map(|side| {
            let bytes = surface.selected(side);
            text(&surface.open, side).slice(bytes).into_owned()
        })
    })
}

#[gpui::test]
fn a_drag_selects_without_shaping_and_ends_where_it_is_released(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    let before = shapes(&surface, cx);
    let (from, to) = (spot(&surface, 2, 4, cx), spot(&surface, 4, 11, cx));
    press(from, 1, cx);
    for part in 1..=10 {
        drag(from + (to - from) * (part as f32 / 10.0), cx);
    }
    let lines = "value_2 = 2; // of many\nlet value_3 = 3; // of many\nlet value_4";
    assert_eq!(selected(&surface, cx), ["", lines]);
    // Back over where it was begun.
    drag(spot(&surface, 1, 4, cx), cx);
    let above = "value_1 = 1; // of many\nlet ";
    assert_eq!(selected(&surface, cx), ["", above]);
    assert_eq!(shapes(&surface, cx), before);

    release(point(px(5000.0), px(-5000.0)), cx);
    drag(to, cx);
    assert_eq!(selected(&surface, cx), ["", above], "it was released");
    // Nobody heard of this release.
    press(from, 1, cx);
    cx.simulate_mouse_move(to, None, Modifiers::none());
    drag(to, cx);
    assert_eq!(selected(&surface, cx), ["", ""], "a click selects nothing");
}

#[gpui::test]
fn words_lines_and_numbers_select_as_a_whole(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    press(spot(&surface, 2, 6, cx), 2, cx);
    assert_eq!(selected(&surface, cx), ["", "value_2"]);
    drag(spot(&surface, 2, 1, cx), cx);
    assert_eq!(selected(&surface, cx), ["", "let value_2"]);
    release(corner(), cx);
    let line = |n: usize| format!("let value_{n} = {n}; // of many\n");
    press(spot(&surface, 3, 6, cx), 3, cx);
    assert_eq!(selected(&surface, cx), [String::new(), line(3)]);
    release(corner(), cx);
    let mut number = spot(&surface, 5, 0, cx);
    number.x = px(5.0);
    press(number, 1, cx);
    drag(spot(&surface, 4, 9, cx), cx);
    assert_eq!(selected(&surface, cx), [String::new(), line(4) + &line(5)]);
    release(corner(), cx);

    surface.update(cx, |surface, cx| surface.select_all(cx));
    surface.read_with(cx, |surface, _| {
        assert_eq!(
            surface.selected(Side::Current),
            0..surface.open.text().end()
        );
    });
}

#[gpui::test]
fn lines_taken_out_are_selected_only_by_themselves(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    // Lines 0 to 16 are folded away, and line 20 is another one.
    let (removed, added) = surface.read_with(cx, |surface, _| {
        let rows = surface.open.rows();
        assert_eq!(rows.row(0), Some(Row::Fold(0..17)));
        (rows.row_of_removed(20).unwrap(), rows.row_of(20))
    });
    press(spot(&surface, removed, 4, cx), 1, cx);
    drag(spot(&surface, removed, 12, cx), cx);
    assert_eq!(selected(&surface, cx), ["value_20", ""]);
    drag(spot(&surface, added, 3, cx), cx);
    assert_eq!(selected(&surface, cx), ["", "let"]);
    // Over the lines above into the lower half of the fold, then all of it.
    let mut fold = spot(&surface, 0, 4, cx);
    drag(fold, cx);
    let [base, current] = selected(&surface, cx);
    assert_eq!((base.as_str(), current.lines().count()), ("", 3));
    fold.y -= px(5.0);
    drag(fold, cx);
    assert_eq!(selected(&surface, cx)[1].lines().count(), 20);

    // What is no longer shown is not selected either.
    drag(spot(&surface, removed, 12, cx), cx);
    assert_eq!(selected(&surface, cx), ["value_20", ""]);
    surface.update(cx, |surface, cx| {
        surface.set_mode(Mode::Whole, cx);
        assert!(surface.drag.is_none());
    });
    assert_eq!(selected(&surface, cx), ["", ""]);
}

#[gpui::test]
fn changed_words_stand_where_they_are_in_their_line(cx: &mut TestAppContext) {
    let base = Text::new("use one;\nlet quay = 1;\nlet left = 2;\n");
    let text = Text::new("use one;\nlet ferry = 1;\nlet left = 3;\n");
    let (surface, cx) = shown(compared(base, text, Mode::Changed), cx);
    cx.update(|window, cx| {
        surface.update(cx, |surface, _| {
            let (open, lines) = (&surface.open, surface.lines.as_mut().unwrap());
            for (side, line, word) in [
                (Side::Base, 1, 4.0..8.0),
                (Side::Base, 2, 11.0..12.0),
                (Side::Current, 1, 4.0..9.0),
                (Side::Current, 2, 11.0..12.0),
            ] {
                let all = whole(open, side, line);
                let words = lines.line(open, all);
                let piece = lines.piece(open, (all, 0), &words, 0.0, window);
                let found = marked(open, lines, 0, all, &[(0.0, 0, piece)]);
                let [(from, to)] = found[..] else {
                    panic!("{found:?} in line {line} of {side:?}");
                };
                let advance = width(lines.advance);
                assert!((from - word.start * advance).abs() < 1e-3, "{from}");
                assert!((to - word.end * advance).abs() < 1e-3, "{to}");
            }
        });
    });
}

#[gpui::test]
fn a_click_opens_a_fold_and_a_drag_from_it_selects(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    let look = |cx: &mut VisualTestContext| {
        surface.read_with(cx, |surface, _| {
            (surface.open.rows().row(0), surface.last.pointed)
        })
    };
    let closed = Some(Row::Fold(0..17));
    let fold = spot(&surface, 0, 4, cx);
    assert_eq!(look(cx), (closed.clone(), None));
    cx.simulate_mouse_move(fold, None, Modifiers::none());
    assert_eq!(look(cx), (closed.clone(), Some(Button::Fold(0))));

    // Back where it began, a drag is still no click.
    press(fold, 1, cx);
    drag(spot(&surface, 1, 7, cx), cx);
    assert_eq!(selected(&surface, cx), ["", "let val"]);
    assert_eq!(look(cx), (closed.clone(), None));
    drag(fold, cx);
    release(fold, cx);
    assert_eq!(look(cx), (closed.clone(), Some(Button::Fold(0))));
    // Nor is a press that is released over something else.
    press(fold, 1, cx);
    release(spot(&surface, 1, 7, cx), cx);
    assert_eq!(look(cx).0, closed);
    let edge = point(px(599.0), fold.y);
    press(edge, 1, cx);
    release(edge + point(px(3.0), px(0.0)), cx);
    assert_eq!(look(cx).0, closed);

    // A hand is never quite still. At its numbers, a fold opens as well.
    let beside = point(px(5.0), fold.y);
    press(beside, 1, cx);
    drag(beside + point(px(2.0), px(-2.0)), cx);
    assert_eq!(selected(&surface, cx), ["", ""]);
    release(beside, cx);
    let first = Row::Same {
        base: 0,
        current: 0,
    };
    assert_eq!(look(cx), (Some(first), None));
}

#[gpui::test]
fn a_drag_goes_on_while_the_file_is_written(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    press(spot(&surface, 2, 4, cx), 1, cx);
    drag(spot(&surface, 2, 9, cx), cx);
    surface.update(cx, |surface, cx| {
        surface.change(cx, |open, heights| {
            let (text, base) = (open.text(), open.base());
            let mut next = text.clone();
            next.edit(&[(0..0, "use one;\nuse two;\n")]);
            let arrived = Arrived::new(base, open.left(), &next);
            assert!(open.arrived(heights, arrived));
        });
    });
    cx.run_until_parked();
    assert_eq!(selected(&surface, cx), ["", "value"]);
    drag(spot(&surface, 4, 11, cx), cx);
    assert_eq!(selected(&surface, cx), ["", "value_2"]);
}

#[gpui::test]
fn the_keys_scroll_and_leave_the_others_alone(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    let mut key = |name: &str| {
        surface.update(cx, |surface, cx| {
            let used = surface.key(&Keystroke::parse(name).unwrap(), cx);
            let (top, most) = surface.open.place().scrolled(&surface.walk());
            (used, top, most - top)
        })
    };
    assert_eq!(key("down").1, 20.0);
    assert_eq!(key("space").1, 400.0);
    assert_eq!(key("pagedown").1, 780.0);
    assert_eq!(key("shift-space").1, 400.0);
    assert_eq!(key("pageup").1, 20.0);
    assert_eq!(key("up").1, 0.0);
    assert_eq!(key("end").2, 0.0);
    assert_eq!(key("home").1, 0.0);
    for other in [
        "x",
        "escape",
        "alt-down",
        "shift-down",
        "alt-left",
        "shift-left",
    ] {
        assert_eq!(key(other), (false, 0.0, key("home").2), "{other}");
    }
}

#[gpui::test]
fn the_keys_go_sideways_to_both_ends_of_a_long_line(cx: &mut TestAppContext) {
    let text = Text::new(&("x".repeat(500) + "\nuse one;\n"));
    let (surface, cx) = shown(compared(text.clone(), text, Mode::Whole), cx);
    let most = surface.read_with(cx, |surface, _| surface.last.across);
    assert!(most > 0.0);
    for (name, end) in [("right", most), ("left", 0.0)] {
        for _ in 0..100 {
            key(name, &surface, cx);
        }
        let across = drawn_at(&surface, cx);
        assert!((across - end).abs() < 1.0, "{name}: {across} of {most}");
    }
}

#[gpui::test]
fn the_text_starts_on_a_whole_pixel_beside_numbers_of_any_length(cx: &mut TestAppContext) {
    for lines in [10, 1000, 10_000] {
        let (surface, cx) = shown(file(lines, Mode::Whole), cx);
        let scale = cx.update(|window, _| window.scale_factor());
        surface.read_with(cx, |surface, _| {
            for x in [surface.last.numbers, surface.last.text.left()] {
                assert_eq!((f32::from(x) * scale).fract(), 0.0, "{lines} lines");
            }
        });
    }
}

#[gpui::test]
fn copying_gives_the_bytes_of_the_file(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    let copied = |surface: &mut Surface, cx: &mut Context<Surface>| {
        surface.copy(cx);
        cx.read_from_clipboard().and_then(|item| item.text())
    };
    surface.update(cx, |surface, cx| {
        assert_eq!(copied(surface, cx), None, "nothing is selected");
        surface.change(cx, |open, heights| {
            open.edit(heights, &[(3..4, "\r\n\t界")], Selection::default());
        });
        surface.select_all(cx);
        let all: String = surface.open.text().chunks().collect();
        assert!(all.starts_with("let\r\n\t界value_0"));
        assert_eq!(copied(surface, cx), Some(all), "also what is folded away");
    });
    let removed = surface.read_with(cx, |surface, _| surface.open.rows().row_of_removed(20));
    press(spot(&surface, removed.unwrap(), 4, cx), 3, cx);
    surface.update(cx, |surface, cx| {
        let line = "let value_20 = 20; // of many\n".to_owned();
        assert_eq!(copied(surface, cx), Some(line));
    });
}

/// How far it is to the end after another frame, and whether it goes on.
fn next_frame(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> (f64, bool) {
    std::thread::sleep(std::time::Duration::from_millis(1));
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    surface.read_with(cx, |surface, _| {
        let (top, most) = surface.open.place().scrolled(&surface.walk());
        (most - top, surface.past_edge.is_some())
    })
}

#[gpui::test]
fn a_drag_held_past_an_edge_scrolls_to_the_end_and_no_further(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    let frame = |cx: &mut VisualTestContext| next_frame(&surface, cx);
    wheel(0.0, 1e6, cx);
    wheel(0.0, -400.0, cx);
    press(point(px(300.0), px(200.0)), 1, cx);
    let below = point(px(300.0), px(600.0));
    drag(below, cx);
    let (mut left, mut waits) = frame(cx);
    assert!(left < 400.0 && waits, "it goes on: {left}");
    for _ in 0..1000 {
        if !waits {
            break;
        }
        (left, waits) = frame(cx);
    }
    assert!(left < 0.01 && !waits, "{left} from the end");
    // Moving on out there asks for nothing either.
    drag(below + point(px(5.0), px(5.0)), cx);
    assert!(!frame(cx).1);
    surface.read_with(cx, |surface, _| {
        let last = surface.open.text().lines() - 1;
        let end = surface.open.text().line(last).end;
        assert_eq!(surface.open.selection().head, end);
    });

    // Released past the other edge while a frame is waited for.
    let above = point(px(300.0), px(-100.0));
    drag(above, cx);
    let (left, waits) = frame(cx);
    assert!(left > 0.0 && waits);
    release(above, cx);
    assert_eq!(frame(cx), (left, false));
    assert_eq!(frame(cx), (left, false));
}

#[gpui::test]
fn a_press_on_the_strip_of_the_thumb_moves_and_selects_nothing(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    cx.simulate_resize(size(px(200.0), px(400.0)));
    cx.run_until_parked();
    let before = next_frame(&surface, cx);
    let strip = point(px(150.0), px(398.0));
    press(strip, 1, cx);
    drag(strip + point(px(20.0), px(0.0)), cx);
    assert_eq!(next_frame(&surface, cx), before);
    assert_eq!(selected(&surface, cx), ["", ""]);
    cx.update(|window, cx| assert!(surface.read(cx).focus.is_focused(window)));
    release(strip, cx);

    // For a selection made in the text, it is past the edge.
    press(point(px(150.0), px(200.0)), 1, cx);
    drag(strip, cx);
    let (left, goes_on) = next_frame(&surface, cx);
    assert!(left < before.0 && goes_on, "{left} of {}", before.0);
}

struct Pane {
    surface: Entity<Surface>,
    shown: bool,
}

impl Render for Pane {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let surface = self.shown.then(|| self.surface.clone());
        div().size_full().children(surface)
    }
}

#[gpui::test]
fn nothing_scrolls_on_out_of_sight_or_behind_another_window(cx: &mut TestAppContext) {
    for replaced in [true, false] {
        let open = file(1000, Mode::Whole);
        let (pane, cx) = cx.add_window_view(|_, cx| Pane {
            surface: cx.new(|cx| Surface::new(open, cx)),
            shown: true,
        });
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(600.0), px(400.0)));
        cx.run_until_parked();
        let surface = pane.read_with(cx, |pane, _| pane.surface.clone());
        press(point(px(300.0), px(200.0)), 1, cx);
        drag(point(px(300.0), px(600.0)), cx);
        assert!(next_frame(&surface, cx).1, "it goes on");

        if replaced {
            pane.update(cx, |pane, cx| {
                pane.shown = false;
                cx.notify();
            });
        } else {
            cx.deactivate_window();
        }
        cx.run_until_parked();
        let (left, _) = next_frame(&surface, cx);
        assert!(left > 0.0);
        assert_eq!(next_frame(&surface, cx), (left, false), "{replaced}");
        assert!(surface.read_with(cx, |surface, _| surface.drag.is_none()));
    }
}

/// What the view tells from now on.
fn told(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> Rc<RefCell<Vec<SurfaceEvent>>> {
    let all = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let all = all.clone();
        cx.subscribe(surface, move |_, event: &SurfaceEvent, _| {
            all.borrow_mut().push(*event);
        })
        .detach();
    });
    all
}

fn key(name: &str, surface: &Entity<Surface>, cx: &mut VisualTestContext) {
    let used = surface.update(cx, |surface, cx| {
        surface.key(&Keystroke::parse(name).unwrap(), cx)
    });
    assert!(used, "{name}");
    cx.run_until_parked();
}

/// How far down the view a change starts, as a part of its height.
fn start_of(change: usize, surface: &Entity<Surface>, cx: &mut VisualTestContext) -> f64 {
    surface.read_with(cx, |surface, _| {
        let (rows, heights) = (surface.open.rows(), surface.heights());
        let start = top_of(rows, heights, rows.row_of_change(change).unwrap());
        (start - surface.open.place().scrolled(&surface.walk()).0) / heights.view
    })
}

#[gpui::test]
fn steps_reach_every_change_and_then_the_files_beside(cx: &mut TestAppContext) {
    // In the whole file the first change is still below the view.
    for (mode, first) in [(Mode::Changed, 1), (Mode::Whole, 0)] {
        let (surface, cx) = shown(file(300, mode), cx);
        let events = told(&surface, cx);
        let moved = |change| SurfaceEvent::Moved { change, of: 9 };
        for change in first..9 {
            key("f7", &surface, cx);
            if (first..6).contains(&change) {
                let start = start_of(change, &surface, cx);
                assert!((start - 0.3).abs() < 1e-6, "{change} at {start}");
            }
        }
        key("f7", &surface, cx);
        let mut expected: Vec<_> = (1..9).map(moved).collect();
        expected.push(SurfaceEvent::NextFile);
        assert_eq!(events.take(), expected, "{mode:?}");

        for _ in 0..9 {
            key("shift-f7", &surface, cx);
        }
        let mut expected: Vec<_> = (0..8).rev().map(moved).collect();
        expected.push(SurfaceEvent::PreviousFile);
        assert_eq!(events.take(), expected, "{mode:?}");
    }
}

#[gpui::test]
fn a_step_back_from_within_a_change_goes_to_its_start(cx: &mut TestAppContext) {
    let line = |n: usize| format!("let value_{n} = {n};\n");
    let base: String = (0..200).map(line).collect();
    let text = base.replace(&line(20), &"call();\n".repeat(100));
    let text = text.replace(&line(150), "other();\n");
    let open = compared(Text::new(&base), Text::new(&text), Mode::Whole);
    let (surface, cx) = shown(open, cx);
    let events = told(&surface, cx);
    wheel(0.0, 1000.0, cx);
    key("shift-f7", &surface, cx);
    assert!((start_of(0, &surface, cx) - 0.3).abs() < 1e-6);
    assert!(events.take().is_empty(), "it was at this change all along");
    key("shift-f7", &surface, cx);
    assert_eq!(events.take(), [SurfaceEvent::PreviousFile]);

    // Scrolling moves the reader on as well.
    wheel(0.0, 5000.0, cx);
    assert_eq!(events.take(), [SurfaceEvent::Moved { change: 1, of: 2 }]);
}

#[gpui::test]
fn a_step_shows_the_start_of_the_lines(cx: &mut TestAppContext) {
    let (long, lines) = ("x".repeat(500) + "\n", "use one;\n".repeat(50));
    let base = Text::new(&format!("{long}{lines}{lines}{lines}"));
    let text = Text::new(&format!("{long}{lines}call();\n{lines}call();\n{lines}"));
    let (surface, cx) = shown(compared(base, text, Mode::Whole), cx);
    for name in ["f7", "f7", "shift-f7"] {
        wheel(1e6, 0.0, cx);
        assert!(drawn_at(&surface, cx) > 0.0);
        key(name, &surface, cx);
        assert_eq!(drawn_at(&surface, cx), 0.0, "{name}");
    }
}

#[gpui::test]
fn scrolling_away_and_back_ends_a_step(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    let events = told(&surface, cx);
    // The end of the file keeps the last change below where the reader reads.
    surface.update(cx, |surface, cx| surface.go_to_change(GoTo::Last, cx));
    cx.run_until_parked();
    assert_eq!(events.take(), [SurfaceEvent::Moved { change: 8, of: 9 }]);
    wheel(0.0, -10.0, cx);
    wheel(0.0, 10.0, cx);
    assert_eq!(events.take(), [SurfaceEvent::Moved { change: 7, of: 9 }]);
}

#[gpui::test]
fn a_step_goes_on_from_the_change_that_is_waited_for(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    let events = told(&surface, cx);
    surface.update(cx, |surface, cx| {
        surface.wanted = Some(Wanted::Change(GoTo::Last));
        surface.previous_change(cx);
    });
    cx.run_until_parked();
    assert_eq!(events.take(), [SurfaceEvent::Moved { change: 7, of: 9 }]);
}

#[gpui::test]
fn going_to_the_first_line_in_the_view_moves_no_more_than_a_part_of_a_row(cx: &mut TestAppContext) {
    for mode in [Mode::Changed, Mode::Whole] {
        let (surface, cx) = shown(file(300, mode), cx);
        let top = |surface: &Surface| surface.open.place().scrolled(&surface.walk());
        surface.update(cx, |surface, cx| {
            let (_, most) = top(surface);
            let mut to = 0.0;
            while to <= most {
                let heights = surface.heights();
                surface.open.scroll_to(heights, 0, 0, heights.head - to);
                let rows = surface.open.rows();
                let (row, _) = surface.open.place().at(&surface.walk());
                // Which of the lines taken out was first, no line can say.
                let taken_out = matches!(rows.row(row), Some(Row::Removed { .. }));
                let part = top_of(rows, heights, row + 1) - top_of(rows, heights, row);
                let most = if row == 0 { part + heights.head } else { part };
                let first = surface.first_line();
                surface.go_to_line(first, cx);
                assert_eq!(surface.first_line(), first, "{mode:?} at {to}");
                let moved = (top(surface).0 - to).abs();
                assert!(moved < most || taken_out, "{mode:?} at {to}: {moved}");
                to += 7.5;
            }
        });
    }
}

#[gpui::test]
fn a_line_to_go_to_waits_and_the_last_call_counts(cx: &mut TestAppContext) {
    let first = |surface: &Entity<Surface>, cx: &mut VisualTestContext| {
        surface.read_with(cx, |surface, _| surface.first_line())
    };
    let (surface, cx) = shown(file(10, Mode::Changed), cx);
    // Line 150 is in sight in both ways, line 165 in a fold from 155 on.
    for (line, scrolls, there) in [(150, false, 150), (165, false, 155), (150, true, 0)] {
        surface.update(cx, |surface, cx| {
            surface.open = unread(300);
            surface.work(cx);
            surface.go_to_change(GoTo::Last, cx);
            surface.go_to_line(line, cx);
            assert_eq!(surface.first_line(), line, "it is still waited for");
            if scrolls {
                surface.scroll(10.0, cx);
            }
        });
        cx.run_until_parked();
        assert_eq!(first(&surface, cx), there, "{line}");
    }
    surface.update(cx, |surface, cx| {
        surface.go_to_line(165, cx);
        surface.go_to_change(GoTo::Last, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        surface.read_with(cx, |surface, _| surface.told),
        Some((8, 9))
    );

    // A file without changes, and more lines than it has.
    let text = Text::new(&"use one;\n".repeat(100));
    let (surface, cx) = shown(compared(text.clone(), text, Mode::Whole), cx);
    let mut go_to = |line| {
        surface.update(cx, |surface, cx| surface.go_to_line(line, cx));
        cx.run_until_parked();
        first(&surface, cx)
    };
    assert_eq!(go_to(40), 40);
    let last = go_to(99);
    assert!(last > 40);
    assert_eq!(go_to(1000), last);
    assert_eq!(go_to(0), 0);
}

#[gpui::test]
fn a_line_to_be_seen_is_at_the_top_itself_and_from_its_start(cx: &mut TestAppContext) {
    let base = Text::new(&"let old = 0;\n".repeat(80));
    let text = Text::new(&"let new = 1;\n".repeat(100));
    let (surface, cx) = shown(compared(base, text, Mode::Changed), cx);
    surface.update(cx, |surface, cx| {
        surface.across = 50.0;
        surface.point_at(0, false, cx);
        let (row, _) = surface.open.place().at(&surface.walk());
        assert_eq!((row, surface.across), (80, 0.0));
    });
}

/// Show the file the other way.
fn switch(surface: &Entity<Surface>, cx: &mut VisualTestContext) {
    surface.update(cx, |surface, cx| {
        let other = match surface.mode() {
            Mode::Changed => Mode::Whole,
            Mode::Whole => Mode::Changed,
        };
        surface.set_mode(other, cx);
    });
    cx.run_until_parked();
}

/// How far down the view the row of a line starts.
fn height_of(line: usize, surface: &Entity<Surface>, cx: &mut VisualTestContext) -> f64 {
    surface.read_with(cx, |surface, _| {
        let (rows, heights) = (surface.open.rows(), surface.heights());
        let top = top_of(rows, heights, rows.row_of(line));
        top - surface.open.place().scrolled(&surface.walk()).0
    })
}

#[gpui::test]
fn a_line_stays_at_its_height_when_the_file_is_shown_the_other_way(cx: &mut TestAppContext) {
    // Line 150 is beside a change, line 165 lies in a fold among the changes.
    for (mode, line) in [(Mode::Changed, 150), (Mode::Whole, 150), (Mode::Whole, 165)] {
        let (surface, cx) = shown(file(300, mode), cx);
        // To where the reader is taken to read.
        let down = height_of(line, &surface, cx) - 150.0;
        wheel(0.0, down as f32, cx);
        for _ in 0..3 {
            let now = height_of(line, &surface, cx);
            assert!((now - 150.0).abs() < 1e-3, "{line} from {mode:?}: {now}");
            switch(&surface, cx);
        }
    }
}

#[gpui::test]
fn a_switch_is_not_taken_back_once_the_reader_did_something(cx: &mut TestAppContext) {
    for opens in [true, false] {
        let (surface, cx) = shown(file(300, Mode::Whole), cx);
        let down = height_of(165, &surface, cx) - 150.0;
        wheel(0.0, down as f32, cx);
        switch(&surface, cx);
        // The fold over line 165 starts with line 155.
        let row = surface.read_with(cx, |surface, _| surface.open.rows().row_of(165));
        if opens {
            let fold = spot(&surface, row, 4, cx);
            press(fold, 1, cx);
            release(fold, cx);
        } else {
            wheel(0.0, 30.0, cx);
            wheel(0.0, -30.0, cx);
        }
        let is_open = surface.read_with(cx, |surface, _| {
            matches!(
                surface.open.rows().row(row),
                Some(Row::Same { current: 155, .. })
            )
        });
        assert_eq!(is_open, opens);
        switch(&surface, cx);
        let now = height_of(155, &surface, cx);
        assert!((now - 150.0).abs() < 1e-3, "opened {opens}: {now}");
    }
}

#[gpui::test]
fn a_step_holds_when_the_file_is_shown_the_other_way(cx: &mut TestAppContext) {
    // The first of these has a line taken out and one put in, the other only
    // one taken out.
    for change in [3, 5] {
        let (surface, cx) = shown(file(300, Mode::Changed), cx);
        for _ in 0..change {
            key("f7", &surface, cx);
        }
        let events = told(&surface, cx);
        for _ in 0..3 {
            let start = start_of(change, &surface, cx);
            assert!((start - 0.3).abs() < 1e-6, "{change} at {start}");
            switch(&surface, cx);
        }
        assert!(events.take().is_empty(), "the reader is where they were");
    }
}

#[gpui::test]
fn the_way_to_show_a_file_can_be_chosen_before_its_comparison(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(10, Mode::Changed), cx);
    surface.update(cx, |surface, cx| {
        surface.open = unread(300);
        surface.work(cx);
        surface.go_to_change(GoTo::Last, cx);
        surface.set_mode(Mode::Whole, cx);
    });
    cx.run_until_parked();
    surface.read_with(cx, |surface, _| {
        assert_eq!(surface.open.rows().mode(), Mode::Whole);
        assert_eq!(surface.told, Some((8, 9)));
    });
}

/// A file that nothing is known of but its two texts.
fn unread(lines: usize) -> Open {
    let made = file(lines, Mode::Changed);
    let (base, text) = (made.base().clone(), made.text().clone());
    Open::new(Some(Language::Rust), base, text, Mode::Changed)
}

#[gpui::test]
fn a_change_to_go_to_waits_for_the_comparison(cx: &mut TestAppContext) {
    for (wanted, scrolls, change) in [
        (GoTo::First, false, 0),
        (GoTo::Last, false, 8),
        (GoTo::Last, true, 0),
    ] {
        let (surface, cx) = shown(file(10, Mode::Changed), cx);
        let events = told(&surface, cx);
        surface.update(cx, |surface, cx| {
            surface.open = unread(300);
            surface.work(cx);
            surface.go_to_change(wanted, cx);
            // Nobody knows yet whether there is a next change.
            assert!(surface.key(&Keystroke::parse("f7").unwrap(), cx));
            if scrolls {
                surface.scroll(10.0, cx);
            }
        });
        cx.run_until_parked();
        assert_eq!(events.take(), [SurfaceEvent::Moved { change, of: 9 }]);
    }
}

/// That the background has done all there is to do, for the text there is now.
fn is_settled(surface: &Entity<Surface>, cx: &mut VisualTestContext) {
    surface.read_with(cx, |surface, _| {
        let open = &surface.open;
        assert!(!open.wants_comparison());
        assert_eq!(open.rows().mode(), Mode::Changed);
        let changes = diff::compare(open.base(), open.text());
        assert_eq!(open.rows().changes(), changes);
        for colours in [open.colours(), open.base_colours()] {
            assert!(!colours.unwrap().wants_reading());
        }
        let columns = widest(open.base()).max(widest(open.text()));
        assert_eq!(surface.widest, columns);
    });
}

#[gpui::test]
fn the_background_finds_out_what_nobody_knew_of_a_file(cx: &mut TestAppContext) {
    let (surface, cx) = shown(unread(300), cx);
    is_settled(&surface, cx);
}

#[gpui::test]
fn the_first_frame_waits_for_the_changes_and_colours_but_not_long(cx: &mut TestAppContext) {
    let (known, cx) = shown(file(300, Mode::Changed), cx);
    let once = shapes(&known, cx);
    let (surface, cx) = shown(unread(300), cx);
    assert_eq!(shapes(&surface, cx), once, "nothing was drawn in between");

    // As if the background took long: it is not asked for anything.
    surface.update(cx, |surface, cx| {
        (surface.open, surface.lines) = (unread(300), None);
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

#[gpui::test]
fn nothing_calls_off_a_step_before_the_first_frame(cx: &mut TestAppContext) {
    let (surface, cx) = cx.add_window_view(|window, cx| {
        let mut surface = Surface::new(file(300, Mode::Changed), cx);
        surface.go_to_change(GoTo::Last, cx);
        let glides = ScrollWheelEvent {
            delta: ScrollDelta::Pixels(point(px(0.0), px(-50.0))),
            ..Default::default()
        };
        surface.wheel(&glides, window, cx);
        assert!(surface.key(&Keystroke::parse("f7").unwrap(), cx));
        assert_eq!(*surface.open.place(), Place::default());
        assert_eq!(surface.stepped, None);
        surface
    });
    cx.run_until_parked();
    assert_eq!(
        surface.read_with(cx, |surface, _| surface.told),
        Some((8, 9))
    );
}

#[gpui::test(iterations = 20)]
fn an_answer_for_a_text_that_has_changed_is_dropped(cx: &mut TestAppContext) {
    let (surface, cx) = shown(unread(300), cx);
    let edit = |text: &str, surface: &mut Surface, cx: &mut Context<Surface>| {
        surface.change(cx, |open, heights| {
            open.edit(heights, &[(0..0, text)], Selection::default());
        });
    };
    let long = "/* ".to_owned() + &"long ".repeat(100) + "\n";
    surface.update(cx, |surface, cx| {
        surface.open = unread(500);
        surface.work(cx);
        edit(&long, surface, cx);
    });
    // Some of the jobs are done by then, others run or wait.
    for _ in 0..3 {
        cx.executor().tick();
    }
    surface.update(cx, |surface, cx| edit("*/\n", surface, cx));
    cx.run_until_parked();
    is_settled(&surface, cx);
}

#[gpui::test]
fn a_file_without_changes_leads_on_at_once(cx: &mut TestAppContext) {
    let text = Text::new("use one;\n");
    let open = compared(text.clone(), text, Mode::Changed);
    let (surface, cx) = shown(open, cx);
    let events = told(&surface, cx);
    key("f7", &surface, cx);
    key("shift-f7", &surface, cx);
    let expected = [SurfaceEvent::NextFile, SurfaceEvent::PreviousFile];
    assert_eq!(events.take(), expected);
    surface.update(cx, |surface, cx| surface.go_to_change(GoTo::Last, cx));
    cx.run_until_parked();
    assert!(events.take().is_empty(), "only the keys lead on");
}

/// A next file of that name, and nothing known of its changes.
fn named(name: &'static str) -> Next {
    Next {
        name: name.into(),
        added: None,
        removed: None,
    }
}

fn name_next(name: Option<&'static str>, surface: &Entity<Surface>, cx: &mut VisualTestContext) {
    surface.update(cx, |surface, cx| surface.set_next(name.map(named), cx));
    cx.run_until_parked();
}

/// The edges of the row that leads to the next file.
fn next_row(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> Option<Range<f64>> {
    surface.read_with(cx, |surface, _| surface.next_row())
}

#[gpui::test]
fn the_row_to_the_next_file_comes_into_sight_whole_in_a_file_of_any_length(
    cx: &mut TestAppContext,
) {
    // The view has room for 19 lines.
    for lines in 1..=30 {
        let text = Text::new(&"call();\n".repeat(lines));
        let (surface, cx) = shown(compared(Text::new(""), text, Mode::Changed), cx);
        let furthest = |cx: &mut VisualTestContext| {
            wheel(0.0, 1e6, cx);
            surface.read_with(cx, |surface, _| {
                surface.open.place().scrolled(&surface.walk()).0
            })
        };
        let without = furthest(cx);
        name_next(Some("quays.rs"), &surface, cx);
        let with = furthest(cx);
        let row = next_row(&surface, cx).unwrap();
        assert!(row.start > 0.0 && row.end <= 400.0, "{row:?}, {lines}");
        // It stands in the room there is anyway.
        assert!(with == without || with > without && lines < 23, "{lines}");
    }
}

#[test]
fn the_next_file_says_how_much_changed_in_it() {
    for (added, removed, words) in [
        (Some(1_204), Some(38), [Some("+1,204"), Some("\u{2212}38")]),
        (Some(7), None, [Some("+7"), None]),
        (Some(0), Some(1), [None, Some("\u{2212}1")]),
        (None, Some(0), [None, None]),
    ] {
        let next = Next {
            added,
            removed,
            ..named("quays.rs")
        };
        assert_eq!(next.counts(), words.map(|words| words.map(str::to_owned)));
    }
}

#[gpui::test]
fn a_click_on_the_row_below_the_last_change_asks_for_the_next_file(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(10, Mode::Changed), cx);
    surface.update(cx, |surface, cx| {
        surface.set_next(Some(named("quays.rs")), cx);
        surface.open = unread(300);
        assert_eq!(surface.next_row(), None, "not compared yet");
        surface.work(cx);
    });
    cx.run_until_parked();
    assert_eq!(next_row(&surface, cx), None, "it scrolls with the text");
    wheel(0.0, 1e6, cx);

    let events = told(&surface, cx);
    let row = next_row(&surface, cx).unwrap();
    let y = f64::midpoint(row.start, row.end) as f32;
    let (next, line) = (point(px(100.0), px(y)), point(px(100.0), px(y - 70.0)));
    let pointed = |cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(next, None, Modifiers::none());
        surface.read_with(cx, |surface, _| surface.last.pointed)
    };
    assert_eq!(pointed(cx), Some(Button::Next));
    for (from, to) in [(next, line), (line, next)] {
        press(from, 1, cx);
        drag(to, cx);
        release(to, cx);
    }
    assert!(events.take().is_empty(), "a drag is no click");
    // A double click asks for one file, not for two.
    for clicks in [1, 2] {
        press(next, clicks, cx);
        release(next, cx);
    }
    assert_eq!(events.take(), [SurfaceEvent::NextFile]);
    assert_eq!(selected(&surface, cx), ["", ""]);

    name_next(None, &surface, cx);
    assert_eq!((pointed(cx), next_row(&surface, cx)), (None, None));
    name_next(Some("quays.rs"), &surface, cx);
    switch(&surface, cx);
    assert_eq!(next_row(&surface, cx), None, "the whole file");
}

/// Let some time go by, and say whether the file is now told to be seen.
fn is_seen_after(
    milliseconds: u64,
    events: &RefCell<Vec<SurfaceEvent>>,
    cx: &mut VisualTestContext,
) -> bool {
    let time = std::time::Duration::from_millis(milliseconds);
    cx.executor().advance_clock(time);
    cx.run_until_parked();
    events.take().contains(&SurfaceEvent::Seen)
}

#[gpui::test]
fn a_file_is_seen_once_its_last_change_was_in_the_view_for_a_moment(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    let events = told(&surface, cx);
    assert!(!is_seen_after(2000, &events, cx), "it is further down");
    wheel(0.0, 1e6, cx);
    assert!(!is_seen_after(600, &events, cx));
    wheel(0.0, -1e6, cx);
    wheel(0.0, 1e6, cx);
    assert!(!is_seen_after(600, &events, cx), "it was away in between");
    wheel(0.0, -10.0, cx);
    assert!(is_seen_after(200, &events, cx), "it is still in the view");
    wheel(0.0, -1e6, cx);
    wheel(0.0, 1e6, cx);
    assert!(!is_seen_after(2000, &events, cx), "it was said");

    let (surface, cx) = shown(file(300, Mode::Whole), cx);
    let events = told(&surface, cx);
    wheel(0.0, 1e6, cx);
    assert!(!is_seen_after(2000, &events, cx), "only among the changes");
}

#[gpui::test]
fn a_file_an_agent_wrote_is_to_be_seen_again(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    let events = told(&surface, cx);
    let write = |cx: &mut VisualTestContext, from: &str, to: &str| {
        surface.update(cx, |surface, cx| {
            let text: String = surface.open.text().chunks().collect();
            read(&text.replace(from, to), surface, cx);
        });
        cx.run_until_parked();
    };
    wheel(0.0, 1e6, cx);
    assert!(is_seen_after(800, &events, cx));
    // The same lines are changed as before.
    let before = surface.read_with(cx, |surface, _| surface.open.rows().changes().to_vec());
    write(cx, "other_220", "apart_220");
    surface.read_with(cx, |surface, _| {
        assert_eq!(surface.open.rows().changes(), before);
    });
    assert!(!is_seen_after(600, &events, cx));
    write(cx, "apart_220", "third_220");
    assert!(!is_seen_after(600, &events, cx), "it was written meanwhile");
    assert!(is_seen_after(200, &events, cx));
    write(cx, "nothing like this", "");
    assert!(!is_seen_after(2000, &events, cx), "it is what it was");
}

/// The file was read, and holds this.
fn read(text: &str, surface: &mut Surface, cx: &mut Context<Surface>) {
    let reading = surface.saving.disk.reading();
    surface.news(reading, Ok(Text::new(text).into()), cx);
}

#[gpui::test]
fn what_is_typed_while_a_text_of_the_disk_is_prepared_stays(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(300, Mode::Changed), cx);
    let text: String = file(300, Mode::Changed).text().chunks().collect();
    surface.update(cx, |surface, cx| {
        read(&("call();\n".to_owned() + &text), surface, cx);
        surface.change(cx, |open, heights| {
            open.edit(heights, &[(0..0, "typed ")], Selection::at(6));
        });
    });
    cx.run_until_parked();
    surface.update(cx, |surface, _| {
        let now: String = surface.open.text().chunks().collect();
        assert_eq!(now, "typed ".to_owned() + &text);
        let stand = surface.saving.disk.weigh(surface.open.text());
        assert!(matches!(stand, Stand::Ask(Question::Changed(..))));
    });
}

#[gpui::test(iterations = 20)]
fn the_last_of_many_writes_is_shown(cx: &mut TestAppContext) {
    let (surface, cx) = shown(unread(300), cx);
    let text: String = unread(300).text().chunks().collect();
    let write = |lines: usize, surface: &mut Surface, cx: &mut Context<Surface>| {
        let text = "call();\n".repeat(lines) + &text;
        read(&text, surface, cx);
    };
    surface.update(cx, |surface, cx| {
        for lines in 1..5 {
            write(lines, surface, cx);
        }
    });
    // Some of the jobs are done by then, and the reader moves.
    for _ in 0..3 {
        cx.executor().tick();
    }
    surface.update(cx, |surface, cx| {
        surface.scroll(500.0, cx);
        write(7, surface, cx);
    });
    cx.run_until_parked();
    is_settled(&surface, cx);
    surface.read_with(cx, |surface, _| {
        assert_eq!(surface.open.text().lines(), unread(300).text().lines() + 7);
        assert!(surface.open.place().scrolled(&surface.walk()).0 > 0.0);
    });
}

#[gpui::test]
fn a_file_is_not_seen_while_its_view_is_not_shown(cx: &mut TestAppContext) {
    let open = file(300, Mode::Changed);
    let (pane, cx) = cx.add_window_view(|_, cx| Pane {
        surface: cx.new(|cx| Surface::new(open, cx)),
        shown: true,
    });
    cx.simulate_resize(size(px(600.0), px(400.0)));
    let surface = pane.read_with(cx, |pane, _| pane.surface.clone());
    let events = told(&surface, cx);
    wheel(0.0, 1e6, cx);
    let show = |shown, cx: &mut VisualTestContext| {
        pane.update(cx, |pane, cx| {
            pane.shown = shown;
            cx.notify();
        });
        cx.run_until_parked();
    };
    show(false, cx);
    assert!(!is_seen_after(2000, &events, cx));
    // Longer than a frame takes to come.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    show(true, cx);
    assert!(!is_seen_after(600, &events, cx), "it begins anew");
    assert!(is_seen_after(200, &events, cx));
}
