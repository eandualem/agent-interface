//! Going to places where a text stands.

use super::*;

/// Go to the next place where `sought` stands. Gives what is selected then.
fn find(sought: &str, surface: &Entity<Surface>, cx: &mut VisualTestContext) -> String {
    surface.update(cx, |surface, cx| {
        let Asked { text, from } = surface.asked();
        let all: String = text.chunks().collect();
        let next = all[from.end..].find(sought).map(|at| from.end + at);
        let place = next.or_else(|| all.find(sought));
        let place = place.map(|at| at..at + sought.len());
        assert!(!surface.show_found(text.version() + 1, place.clone(), cx));
        assert!(surface.show_found(text.version(), place, cx));
    });
    cx.run_until_parked();
    let [_, text] = selected(surface, cx);
    text
}

/// Whether the whole line of the cursor is in sight, and no fold in its place.
fn is_line_in_sight(surface: &Entity<Surface>, cx: &mut VisualTestContext) -> bool {
    surface.read_with(cx, |surface, _| {
        let head = surface.open.selection().head;
        surface.shows_line(surface.open.text().line_of(head))
    })
}

#[gpui::test]
fn a_place_comes_into_sight_out_of_its_fold(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Changed), cx);
    for sought in ["let value_300 ", "let value_940 ", "let value_0 "] {
        assert_eq!(find(sought, &surface, cx), sought);
        assert!(is_line_in_sight(&surface, cx), "{sought}");
    }
    assert_eq!(find("nowhere", &surface, cx), "");
}

/// The short one has room beside it, the other one just fits.
#[gpui::test]
fn a_place_far_to_the_right_is_in_sight_from_its_start_to_its_end(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(10, Mode::Whole), cx);
    let (advance, view) = surface.read_with(cx, |surface, _| {
        let advance = surface.lines.as_ref().unwrap().advance;
        (width(advance), width(surface.last.text.size.width))
    });
    for letters in [6, (view / advance) as usize] {
        let (before, sought) = ("x".repeat(400), "n".repeat(letters));
        let text = Text::new(&format!("short\n{before}{sought}{}\n", " y".repeat(200)));
        surface.update(cx, |surface, cx| {
            *surface = Surface::new(compared(text.clone(), text, Mode::Whole), cx);
        });
        cx.run_until_parked();
        assert_eq!(find(&sought, &surface, cx), sought);
        let across = drawn_at(&surface, cx);
        let (start, end) = (400.0 * advance, (400 + letters) as f64 * advance);
        assert!(across <= start + 0.1, "{across} after {start}");
        assert!(end <= across + view + 0.1, "{end} past {across} + {view}");
        wheel(-1e6, 0.0, cx);
        assert_eq!(drawn_at(&surface, cx), 0.0, "the reader goes elsewhere");
        find(&sought, &surface, cx);
        assert_eq!(find("short", &surface, cx), "short");
        assert_eq!(drawn_at(&surface, cx), 0.0);
    }
}

/// As while a window is made smaller, before the files beside the code go away.
#[gpui::test]
fn a_pane_that_is_narrow_for_a_moment_leaves_the_view_where_it_was(cx: &mut TestAppContext) {
    let text = Text::new(&format!("{}needle{}\n", "x".repeat(30), " y".repeat(200)));
    let (surface, cx) = shown(compared(text.clone(), text, Mode::Whole), cx);
    find("needle", &surface, cx);
    assert_eq!(drawn_at(&surface, cx), 0.0);
    cx.simulate_resize(size(px(200.0), px(400.0)));
    cx.run_until_parked();
    assert!(drawn_at(&surface, cx) > 0.0);
    cx.simulate_resize(size(px(600.0), px(400.0)));
    cx.run_until_parked();
    assert_eq!(drawn_at(&surface, cx), 0.0);
}

/// The reader had scrolled before the pane had room for all of each line.
#[gpui::test]
fn what_is_found_where_all_lines_fit_brings_back_no_scrolling(cx: &mut TestAppContext) {
    let text = Text::new(&format!("{}needle{}\n", "x".repeat(30), "y".repeat(64)));
    let (surface, cx) = shown(compared(text.clone(), text, Mode::Whole), cx);
    wheel(100.0, 0.0, cx);
    cx.run_until_parked();
    assert!(drawn_at(&surface, cx) > 0.0);
    cx.simulate_resize(size(px(1600.0), px(400.0)));
    cx.run_until_parked();
    assert_eq!(drawn_at(&surface, cx), 0.0);
    find("needle", &surface, cx);
    cx.simulate_resize(size(px(600.0), px(400.0)));
    cx.run_until_parked();
    assert_eq!(drawn_at(&surface, cx), 0.0);
}

#[gpui::test]
fn a_search_starts_at_what_is_selected_else_where_the_reader_is(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    let from = |cx: &mut VisualTestContext| {
        surface.read_with(cx, |surface, _| {
            let Asked { text, from } = surface.asked();
            (text.line_of(from.start), from.len(), surface.first_line())
        })
    };
    assert_eq!(from(cx), (0, 0, 0));
    wheel(0.0, 6000.0, cx);
    let (line, selected, first) = from(cx);
    assert!(first > 100, "{first}");
    assert_eq!((line, selected), (first, 0));
    find("let ", &surface, cx);
    let (found, ..) = from(cx);
    wheel(0.0, 6000.0, cx);
    let (line, selected, now) = from(cx);
    assert_eq!((line, selected), (found, 4));
    assert!(now > found);
}

/// The paragraph begins far above the view.
#[gpui::test]
fn in_a_broken_line_a_search_starts_at_the_screen_line_read(cx: &mut TestAppContext) {
    let text = Text::new(&"word ".repeat(5000));
    let (surface, cx) = broken::shown_wrapped(compared(text.clone(), text, Mode::Whole), cx);
    wheel(0.0, 1000.0, cx);
    surface.read_with(cx, |surface, _| {
        let (line, byte) = surface.first_place();
        assert!(line == 0 && byte > 100, "{line}, {byte}");
        assert_eq!(surface.asked().from, byte..byte);
    });
}

/// Where somebody has typed before, the view stays and only what it is compared with is
/// another text.
#[gpui::test]
fn what_was_found_stays_in_sight_when_the_changes_are_known(cx: &mut TestAppContext) {
    let lines: String = (0..300).map(|n| format!("line {n}\n")).collect();
    let text = Text::new(&lines);
    let bases = [
        lines.replace("line 200\n", "other\n"),
        "gone\n".repeat(60) + &lines,
    ];
    for (base, line) in bases.iter().zip([50, 0]) {
        let open = compared(text.clone(), text.clone(), Mode::Whole);
        let (surface, cx) = shown(open, cx);
        surface.update(cx, |surface, cx| {
            assert!(surface.show_found(text.version(), Some(text.line(line)), cx));
        });
        cx.run_until_parked();
        surface.update(cx, |surface, cx| {
            surface.rebase(Text::new(base), Some(Mode::Changed), None, cx);
        });
        cx.run_until_parked();
        surface.read_with(cx, |surface, _| assert_eq!(surface.mode(), Mode::Changed));
        assert!(is_line_in_sight(&surface, cx), "{line}");
    }
}

/// Another view of the same text can take the place of one before that has drawn what was
/// found, and is asked to stand like it more than once.
#[gpui::test]
fn another_view_goes_to_what_was_just_found_and_forgets_what_was_not(cx: &mut TestAppContext) {
    let text = Text::new(&(0..1000).map(|n| format!("line {n}\n")).collect::<String>());
    let open = || compared(text.clone(), text.clone(), Mode::Whole);
    let (surface, cx) = shown(open(), cx);
    surface.update(cx, |surface, cx| {
        assert!(surface.show_found(text.version(), Some(text.line(700)), cx));
        let mut next = Surface::new(open(), cx);
        next.stand_beside(surface);
        next.go_to_line(surface.first_line(), cx);
        *surface = next;
    });
    cx.run_until_parked();
    assert_eq!(selected(&surface, cx)[1], "line 700");
    assert!(is_line_in_sight(&surface, cx));

    surface.update(cx, |surface, cx| {
        let mut next = Surface::new(open(), cx);
        next.stand_beside(surface);
        assert_eq!(next.asked().from, text.line(700));
        assert!(surface.show_found(text.version(), None, cx));
        next.stand_beside(surface);
        assert!(next.asked().from.is_empty());
    });
}

/// A comparison can still run that was to lead to a change, here far below the view.
#[gpui::test]
fn who_looks_for_something_is_not_led_to_a_change(cx: &mut TestAppContext) {
    let lines: String = (0..300).map(|n| format!("line {n}\n")).collect();
    let base = lines.replace("line 200\n", "other\n");
    let text = Text::new(&lines);
    let (surface, cx) = shown(compared(text.clone(), text.clone(), Mode::Whole), cx);
    surface.update(cx, |surface, cx| {
        surface.rebase(Text::new(&base), Some(Mode::Whole), Some(GoTo::Last), cx);
        surface.stay_here();
        assert!(surface.show_found(text.version(), None, cx));
    });
    cx.run_until_parked();
    surface.read_with(cx, |surface, _| {
        assert_eq!(surface.open.rows().changes().len(), 1, "compared");
        assert_eq!(surface.first_line(), 0);
    });
}

#[gpui::test]
fn a_cursor_in_a_fold_is_not_in_sight(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Changed), cx);
    surface.update(cx, |surface, _| {
        let at = surface.open.text().start_of(35);
        surface.open.select(HEIGHTS, Selection::at(at));
        let part = surface.caret_part();
        let sight = surface.sight();
        let fold = sight.lines.iter().find(|line| line.part == part).unwrap();
        assert!(matches!(fold.on, Row::Fold(_)));
        assert_eq!(surface.asked().from, 0..0);
    });
}

/// Also below the last line, and out of sight: the next letter goes there.
#[gpui::test]
fn who_types_looks_from_the_caret_on(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    surface.update_in(cx, |surface, window, cx| {
        surface.bring_caret(window, cx);
        let end = surface.open.text().end();
        surface.open.select(HEIGHTS, Selection::at(end));
        assert_eq!(surface.asked().from, end..end);
        surface.drop_caret(cx);
        assert_eq!(surface.asked().from, 0..0);
    });
}

/// It begins at the foot of the view, and goes on below it.
#[gpui::test]
fn a_place_over_two_screen_lines_is_in_sight_whole(cx: &mut TestAppContext) {
    let text = Text::new(&"word ".repeat(5000));
    let (surface, cx) = broken::shown_wrapped(compared(text.clone(), text, Mode::Whole), cx);
    let end = surface.update(cx, |surface, cx| {
        let (sight, view) = (surface.sight(), surface.heights().view);
        let mut whole = sight.lines.iter().rev();
        let last = whole.find(|line| line.bottom() <= view).unwrap();
        let end = last.part.bytes.end + 7;
        let version = surface.open.text().version();
        assert!(surface.show_found(version, Some(end - 14..end), cx));
        end
    });
    cx.run_until_parked();
    surface.read_with(cx, |surface, _| {
        let (sight, view) = (surface.sight(), surface.heights().view);
        for byte in [end - 14, end - 1] {
            let mut lines = sight.lines.iter();
            let line = lines.find(|line| line.part.bytes.contains(&byte)).unwrap();
            assert!(line.top >= 0.0 && line.bottom() <= view, "{byte}");
        }
    });
}

#[gpui::test]
fn a_letter_is_found_with_its_accent(cx: &mut TestAppContext) {
    let text = Text::new("cafe\u{301} noir\n");
    let (surface, cx) = shown(compared(text.clone(), text, Mode::Whole), cx);
    assert_eq!(find("e", &surface, cx), "e\u{301}");
}
