//! A file whose lines are broken to fit the view.

use super::*;
use crate::{undo::Kind, wraps::Widths};

const HEIGHTS: Heights = Heights {
    row: 20.0,
    fold: 28.0,
    head: 4.0,
    below: 0.0,
    foot: 60.0,
    view: 200.0,
};

fn room(columns: usize) -> Room {
    Room {
        columns,
        wide: 1.66,
        widths: Widths::default(),
    }
}

/// A line of a hundred words. A room of 20 columns has space for four.
fn paragraph() -> String {
    (0..100).map(|n| format!("w{n:03} ")).collect::<String>() + "\n"
}

/// Twenty lines, the paragraph and some more lines.
fn text(below: usize) -> String {
    "above\n".repeat(20) + &paragraph() + &"below\n".repeat(below)
}

/// The file, compared, with its lines broken at 20 columns.
fn open(base: &str, text: &str, mode: Mode) -> Open {
    let mut open = Open::new(None, Text::new(base), Text::new(text), mode);
    let changes = diff::compare(open.base(), open.text());
    assert!(open.compared(HEIGHTS, open.text().version(), changes));
    open.set_room(Some(room(20)));
    open
}

fn arrive(open: &mut Open, text: &str) {
    let arrived = Arrived::new(open.base(), open.left(), &Text::new(text));
    assert!(open.arrived(HEIGHTS, arrived));
}

/// The screen line at the top, and the pixels of it above the edge.
fn top(open: &Open) -> (String, f64) {
    let spot = open.place().spot(&open.walk(HEIGHTS)).unwrap();
    let text = open.text().slice(spot.part.bytes).into_owned();
    (text, spot.above)
}

/// Counting takes long, and a commit can come before it ends.
#[test]
fn what_was_counted_for_another_base_is_not_taken() {
    let mut open = open(&paragraph(), &text(0), Mode::Changed);
    let counting = open.wants_counting().unwrap();
    let base = Text::new("");
    let changes = diff::compare(&base, open.text());
    assert!(open.rebase(HEIGHTS, open.text().version(), base, changes));
    assert!(!open.counted(counting.count()));
    let counting = open.wants_counting().unwrap();
    assert!(open.counted(counting.count()));
    assert!(open.wants_counting().is_none());
}

/// An arrow at an edge goes on by one screen line, and only from far away is the
/// cursor put where the reader looks.
#[test]
fn the_cursor_comes_into_sight_no_further_than_it_takes() {
    let mut open = open("", &text(40), Mode::Whole);
    let end = open.text().end();
    let above = |line: usize| line * "above\n".len();
    // The first one on a screen line of the paragraph.
    let word = |part: usize| above(20) + part * "w000 w001 w002 w003 ".len();
    let (third, lowest) = (HEIGHTS.view / 3.0, HEIGHTS.view - HEIGHTS.row);
    for (byte, wanted) in [
        (above(9), lowest),
        (above(10), lowest),
        // Eleven lines on, of the ten in the view.
        (word(1), third),
        (word(3), third + 2.0 * HEIGHTS.row),
        (word(10), lowest),
        (word(10) + 5, lowest),
        (word(1), 0.0),
        (word(0), 0.0),
        (above(0), HEIGHTS.head),
        // Below the last line feed.
        (end, HEIGHTS.view - HEIGHTS.foot),
    ] {
        open.select(HEIGHTS, Selection::at(byte));
        open.show_cursor(HEIGHTS);
        let (sight, part) = (open.sight(HEIGHTS), open.cursor_part(HEIGHTS));
        let line = sight.lines.iter().find(|line| line.part == part);
        let top = line.map_or(sight.end, |line| Some(line.top)).unwrap();
        assert!((top - wanted).abs() < 1e-6, "{byte}: {top} for {wanted}");
    }
}

/// The view starts in the middle of the paragraph.
fn read_on(open: &mut Open) -> (String, f64) {
    open.scroll_to(HEIGHTS, 20, 0, 0.0);
    open.scroll(HEIGHTS, 205.0);
    let there = top(open);
    assert_eq!(there, ("w040 w041 w042 w043 ".to_owned(), 5.0));
    there
}

#[test]
fn a_step_and_the_frame_after_it_look_for_the_end_once() {
    let now = text(40) + "put in\n";
    let mut open = open(&text(40), &now, Mode::Changed);
    let mut heights = Heights {
        view: 60.0,
        ..HEIGHTS
    };
    // How often it is looked for by a change, a step and what a frame asks.
    let mut searches = |heights: Heights, change: &dyn Fn(&mut Open)| {
        let before = open.end.searches.get();
        change(&mut open);
        open.scroll(heights, -3.0);
        for _ in 0..3 {
            let walk = open.walk(heights);
            open.place().at(&walk);
            open.place().scrolled(&walk);
            open.sight(heights);
        }
        open.end.searches.get() - before
    };
    let to_end = |open: &mut Open| open.scroll(heights, f64::INFINITY);
    assert_eq!(searches(heights, &to_end), 1);
    assert_eq!(searches(heights, &|_| {}), 0, "nothing is another one");
    let edit = |open: &mut Open| {
        // The cursor is in sight there, so no fold opens for it.
        let end = open.text().end();
        open.edit(heights, &[(end..end, "typed\n")], Selection::at(end));
    };
    assert_eq!(searches(heights, &edit), 1);
    let unfold = |open: &mut Open| {
        let folded = open.rows().count_rows();
        open.unfold(30);
        assert!(open.rows().count_rows() > folded);
    };
    assert_eq!(searches(heights, &unfold), 1);
    assert_eq!(searches(heights, &|open| open.set_mode(Mode::Whole)), 1);
    let narrower = |open: &mut Open| open.set_room(Some(room(15)));
    assert_eq!(searches(heights, &narrower), 1);
    // The strip for the thumb that goes sideways comes.
    heights.view -= 8.0;
    assert_eq!(searches(heights, &|_| {}), 1);
    assert_eq!(searches(heights, &|open| open.set_room(None)), 0);
}

#[test]
fn what_is_in_sight_is_looked_for_once_until_it_is_something_else() {
    let mut open = open(&text(40), &(text(40) + "put in\n"), Mode::Changed);
    let mut heights = HEIGHTS;
    let mut last = open.sight(heights);
    let mut is_new = |open: &Open, heights: Heights| {
        let sight = open.sight(heights);
        assert_ne!(sight, last);
        assert_eq!(*sight, Sight::new(&open.walk(heights), open.place()));
        assert!(Arc::ptr_eq(&sight, &open.sight(heights)));
        last = sight;
    };
    open.set_mode(Mode::Whole);
    is_new(&open, heights);
    open.scroll_to(heights, 20, 0, 0.0);
    is_new(&open, heights);
    open.scroll(heights, 3.0);
    is_new(&open, heights);
    let word = open.text().start_of(20);
    open.edit(heights, &[(word..word, "typed ")], Selection::at(word));
    is_new(&open, heights);
    open.set_room(Some(room(15)));
    is_new(&open, heights);
    open.set_room(None);
    is_new(&open, heights);
    heights.view -= 8.0;
    is_new(&open, heights);
    open.set_mode(Mode::Changed);
    open.scroll(heights, f64::NEG_INFINITY);
    is_new(&open, heights);
    open.unfold(3);
    is_new(&open, heights);
}

#[test]
fn what_is_read_stays_in_sight_when_wrapping_goes_and_comes() {
    // In the middle of the paragraph.
    let mut file = open("", &text(40), Mode::Whole);
    let there = read_on(&mut file);
    file.set_room(None);
    assert_eq!(file.place().at(&file.walk(HEIGHTS)), (20, 5.0));
    file.set_room(Some(room(20)));
    assert_eq!(top(&file), there);
    file.set_room(None);
    file.scroll(HEIGHTS, 1.0);
    assert_eq!(file.place().at(&file.walk(HEIGHTS)), (20, 6.0));
    file.set_room(Some(room(20)));
    assert_eq!(top(&file), ("w000 w001 w002 w003 ".to_owned(), 6.0));

    // At the top, with the space above it, also where that was never left.
    for scrolls in [false, true] {
        let mut file = open("", &text(40), Mode::Whole);
        if scrolls {
            file.scroll(HEIGHTS, 50.0);
            file.scroll(HEIGHTS, f64::NEG_INFINITY);
        }
        for room in [Some(room(20)), None, Some(room(20))] {
            file.set_room(room);
            assert_eq!(top(&file), ("above".to_owned(), -4.0));
        }
    }

    // At the end of a file that ends with the paragraph. Without wrapping
    // more is in the view, and the end is further up.
    let mut file = open("", &text(0), Mode::Whole);
    file.scroll(HEIGHTS, f64::INFINITY);
    let there = top(&file);
    assert_eq!(there.0, "w072 w073 w074 w075 ");
    file.set_room(None);
    let walk = file.walk(HEIGHTS);
    assert_eq!(file.place().at(&walk), (14, 0.0));
    assert_eq!(file.place().scrolled(&walk), (284.0, 284.0));
    let sight = file.sight(HEIGHTS);
    assert!(sight.lines.iter().any(|line| line.part.row == 20));
    file.set_room(Some(room(20)));
    assert_eq!(top(&file), there);
}

#[test]
fn what_is_read_in_a_broken_line_stays_when_others_write() {
    for mode in [Mode::Changed, Mode::Whole] {
        let mut open = open("", &text(40), mode);
        let there = read_on(&mut open);
        // A program writes the file in two steps, and much more in front of
        // what is read, in the same line.
        arrive(&mut open, "");
        open.scroll(HEIGHTS, 3.0);
        let longer = "agent ".repeat(84) + &paragraph();
        arrive(&mut open, &text(40).replace(&paragraph(), &longer));
        let (read, above) = top(&open);
        assert!(read.contains("w040") && above == there.1, "{read}, {above}");

        let at = open.text().start_of(20);
        let typed = Typed {
            edits: vec![(at..at, "typed ".repeat(9))],
            selection: Selection::at(at),
            kind: Kind::Command,
        };
        open.change(HEIGHTS, &typed);
        assert!(top(&open).0.contains("w040"), "{:?}", top(&open));
        open.undo(HEIGHTS).unwrap();
        assert_eq!(top(&open), (read, above));
    }
}

/// Go through all of the file, down and up. Wherever the thumb is at an end, no
/// step goes further, and only there. How far down it was at each step down.
fn thumbs(open: &mut Open) -> Vec<(f64, f64)> {
    open.scroll(HEIGHTS, f64::NEG_INFINITY);
    let mut thumbs = Vec::new();
    for step in [50.0, -50.0] {
        loop {
            let (top, most) = open.place().scrolled(&open.walk(HEIGHTS));
            assert!((0.0..=most).contains(&top), "{top} of {most}");
            if step > 0.0 {
                thumbs.push((top, most));
            }
            let is_at_end = if step > 0.0 { top == most } else { top == 0.0 };
            let before = *open.place();
            open.scroll(HEIGHTS, step);
            assert_eq!(before == *open.place(), is_at_end, "{top} of {most}");
            if is_at_end {
                break;
            }
        }
    }
    thumbs
}

#[test]
fn the_thumb_goes_by_the_last_count_and_is_at_an_end_only_where_the_text_is() {
    let mut open = open("", &text(40), Mode::Whole);
    // Nothing is counted yet.
    thumbs(&mut open);
    let early = open.wants_counting().unwrap().count();
    let edit = |open: &mut Open, bytes: Range<usize>, with: &str| {
        open.edit(HEIGHTS, &[(bytes, with)], Selection::default());
    };
    edit(&mut open, 0..5, "first");
    assert!(!open.counted(early), "it is of another text by now");
    let counted = open.wants_counting().unwrap().count();
    assert!(open.counted(counted));
    assert!(open.wants_counting().is_none());
    // Of 60 rows and the 25 screen lines of the paragraph.
    for (step, (top, most)) in thumbs(&mut open).into_iter().enumerate() {
        let wanted = (step as f64 * 50.0).min(1564.0);
        assert!((top - wanted).abs() < 0.01, "{top}, not {wanted}");
        assert!((most - 1564.0).abs() < 0.01, "{most}");
    }

    // Counts that are too high, too low, and of a text that fits by now.
    let base = open.rows().wrapped_base().unwrap();
    let paragraph = open.text().start_of(20)..open.text().start_of(21);
    edit(&mut open, paragraph, "short\n");
    thumbs(&mut open);
    let counted = open.wants_counting().unwrap().count();
    assert!(open.counted(counted));
    assert!(Arc::ptr_eq(&base, &open.rows().wrapped_base().unwrap()));
    edit(&mut open, 0..0, &self::paragraph().repeat(3));
    thumbs(&mut open);
    let all = 0..open.text().end();
    edit(&mut open, all, &self::paragraph()[..40]);
    assert_eq!(thumbs(&mut open), [(0.0, 0.0)]);

    // Another room has everything counted again, none has nothing.
    let late = open.wants_counting().unwrap().count();
    open.set_room(Some(room(30)));
    assert!(!open.counted(late), "it is for another room by now");
    let counted = open.wants_counting().unwrap().count();
    assert!(open.counted(counted));
    open.set_room(None);
    assert!(open.wants_counting().is_none());
}

#[test]
fn the_screen_lines_of_another_base_are_counted_anew() {
    let mut open = open(&text(40), &(text(40) + "put in\n"), Mode::Changed);
    let count = |open: &mut Open| {
        let counted = open.wants_counting().unwrap().count();
        assert!(open.counted(counted));
        open.rows().more_above(open.rows().count_rows())
    };
    assert_eq!(count(&mut open), 0, "the paragraph is folded away");
    // Another one was taken out, at the end.
    let base = Text::new(&(text(40) + &paragraph()));
    let changes = diff::compare(&base, open.text());
    assert!(open.rebase(HEIGHTS, open.text().version(), base, changes));
    assert_eq!(count(&mut open), 24);
}

/// The short word has a screen line for itself, as high as any but of few
/// bytes, since the long one after it fits on none.
#[test]
fn the_thumb_never_goes_back_while_the_text_goes_on() {
    let text = format!("a {}\n", "x".repeat(380));
    let mut open = open("", &text, Mode::Whole);
    let counted = open.wants_counting().unwrap().count();
    assert!(open.counted(counted));
    let mut last = 0.0;
    for step in [1.0, -1.0] {
        loop {
            let before = *open.place();
            open.scroll(HEIGHTS, step);
            if before == *open.place() {
                break;
            }
            let (top, _) = open.place().scrolled(&open.walk(HEIGHTS));
            assert!((top - last) * step > 0.0, "{top} after {last}");
            last = top;
        }
    }
    assert_eq!(last, 0.0);
}

/// The cursor is in the view, on the ninth screen line of the first line. Then
/// three lines taken out come above it.
#[test]
fn the_screen_line_of_the_cursor_is_brought_in_not_just_its_row() {
    let text = paragraph() + &"below\n".repeat(20);
    let base = "gone\n".repeat(3) + &text;
    let mut open = Open::new(None, Text::new(&base), Text::new(&text), Mode::Changed);
    open.set_room(Some(room(20)));
    open.select(HEIGHTS, Selection::at(text.find("w035").unwrap()));
    assert!(open.cursor_in_view(HEIGHTS));
    let changes = diff::compare(open.base(), open.text());
    assert!(open.compared(HEIGHTS, open.text().version(), changes));
    assert!(open.cursor_in_view(HEIGHTS));
}

/// Twenty lines, one of four hundred words and some more lines.
fn long() -> String {
    let words: String = (0..400).map(|n| format!("w{n:03} ")).collect();
    "above\n".repeat(20) + &words + "\n" + &"below\n".repeat(40)
}

/// What one write of a program puts in its place: more words near the start of
/// the long line and, if `twice`, also another one near its end.
fn written(twice: bool) -> String {
    let more = "w010 ".to_owned() + &"agent ".repeat(84);
    let text = long().replace("w010 ", &more);
    if twice {
        text.replace("w390 ", "other ")
    } else {
        text
    }
}

fn read_on_after_a_write(twice: bool) {
    for mode in [Mode::Changed, Mode::Whole] {
        let mut open = open("", &long(), mode);
        open.scroll_to(HEIGHTS, 20, 0, 0.0);
        open.scroll(HEIGHTS, 1005.0);
        assert_eq!(top(&open), ("w200 w201 w202 w203 ".to_owned(), 5.0));
        arrive(&mut open, &written(twice));
        let (read, above) = top(&open);
        assert!(
            read.contains("w200") && above == 5.0,
            "{mode:?}: {read}, {above}"
        );
    }
}

#[test]
fn what_is_read_stays_when_one_write_changes_its_line_above_it() {
    read_on_after_a_write(false);
}

#[test]
fn what_is_read_stays_when_one_write_changes_its_line_above_and_below_it() {
    read_on_after_a_write(true);
}

#[test]
fn the_cursor_stays_at_its_word_when_one_write_changes_its_line_around_it() {
    for twice in [false, true] {
        let mut open = open("", &long(), Mode::Whole);
        open.select(HEIGHTS, Selection::at(long().find("w250").unwrap()));
        arrive(&mut open, &written(twice));
        let head = open.selection().head;
        let word = open.text().slice(head..head + 4).into_owned();
        assert_eq!(word, "w250", "changed on both sides: {twice}");
    }
}

/// Who brings the cursor into view would else scroll one screen line too far.
#[test]
fn the_cursor_is_on_the_screen_line_that_the_key_for_its_end_went_to() {
    let mut open = open("", &text(40), Mode::Whole);
    let word = open.text().start_of(20) + 2;
    open.select(HEIGHTS, Selection::at(word));
    open.go(HEIGHTS, Motion::LineEnd, false);
    let on = open.cursor_part(HEIGHTS).bytes;
    assert_eq!(on.end, open.selection().head);
    assert_eq!(open.text().slice(on), "w000 w001 w002 w003 ");
}
