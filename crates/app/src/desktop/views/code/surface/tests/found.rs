//! Going to places where a text stands.

use super::*;
use crate::view::find::Step;

/// Go to a place where `sought` stands: its number, how many there are, and what is
/// selected then.
fn find(
    sought: &str,
    step: Step,
    surface: &Entity<Surface>,
    cx: &mut VisualTestContext,
) -> (usize, usize, String) {
    let found = surface.update(cx, |surface, cx| {
        let text: String = surface.open.text().chunks().collect();
        let places = text.match_indices(sought);
        let places: Vec<_> = places.map(|(at, found)| at..at + found.len()).collect();
        let version = surface.open.text().version();
        assert_eq!(surface.find(version + 1, &places, step, cx), None);
        surface.find(version, &places, step, cx).unwrap()
    });
    cx.run_until_parked();
    let [_, text] = selected(surface, cx);
    (found.shown, found.places, text)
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
    for (sought, step) in [
        ("let value_300 ", Step::Here),
        ("let value_940 ", Step::Below),
        ("let value_0 ", Step::Above),
    ] {
        let found = find(sought, step, &surface, cx);
        assert_eq!(found, (1, 1, sought.to_owned()));
        assert!(is_line_in_sight(&surface, cx), "{sought}");
    }
    assert_eq!(
        find("nowhere", Step::Here, &surface, cx),
        (0, 0, String::new())
    );
}

#[gpui::test]
fn a_place_far_to_the_right_is_in_sight_from_its_start_to_its_end(cx: &mut TestAppContext) {
    let text = Text::new(&format!(
        "short\n{}needle{}\n",
        "x".repeat(400),
        " y".repeat(200)
    ));
    let (surface, cx) = shown(compared(text.clone(), text, Mode::Whole), cx);
    assert_eq!(find("needle", Step::Here, &surface, cx).0, 1);
    surface.read_with(cx, |surface, _| {
        let lines = surface.lines.as_ref().unwrap();
        let (advance, view) = (width(lines.advance), width(surface.last.text.size.width));
        let (start, end) = (400.0 * advance, 406.0 * advance);
        assert!(lines.across <= start, "{} after {start}", lines.across);
        assert!(end <= lines.across + view, "{end} past {}", lines.across);
    });
    assert_eq!(find("short", Step::Here, &surface, cx).0, 1);
    assert_eq!(drawn_at(&surface, cx), 0.0);
}

#[gpui::test]
fn a_search_starts_where_the_reader_is_and_a_step_at_the_place_found(cx: &mut TestAppContext) {
    let (surface, cx) = shown(file(1000, Mode::Whole), cx);
    assert_eq!(find("let ", Step::Here, &surface, cx).0, 1);
    assert_eq!(find("let ", Step::Below, &surface, cx).0, 2);
    assert_eq!(find("nowhere", Step::Here, &surface, cx).0, 0);
    wheel(0.0, 6000.0, cx);
    let first = surface.read_with(cx, |surface, _| surface.first_line());
    assert!(first > 100, "{first}");
    let (found, ..) = find("let ", Step::Below, &surface, cx);
    let line = surface.read_with(cx, |surface, _| surface.selected_lines().unwrap().first);
    assert!(
        (first + 1..=first + 2).contains(&line),
        "{line} from {first}"
    );
    wheel(0.0, 6000.0, cx);
    assert_eq!(find("let ", Step::Below, &surface, cx).0, found + 1);
    assert!(is_line_in_sight(&surface, cx));
}
