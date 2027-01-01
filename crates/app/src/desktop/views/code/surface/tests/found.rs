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
        let (cursor, view) = (surface.caret_part(), surface.heights().view);
        surface.sight().lines.iter().any(|line| {
            let is_whole = line.top >= 0.0 && line.bottom() <= view;
            line.part == cursor && is_whole && !matches!(line.on, Row::Fold(_))
        })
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
        assert_eq!(find("short", &surface, cx), "short");
        assert_eq!(drawn_at(&surface, cx), 0.0);
    }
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

#[gpui::test]
fn a_letter_is_found_with_its_accent(cx: &mut TestAppContext) {
    let text = Text::new("cafe\u{301} noir\n");
    let (surface, cx) = shown(compared(text.clone(), text, Mode::Whole), cx);
    assert_eq!(find("e", &surface, cx), "e\u{301}");
}
