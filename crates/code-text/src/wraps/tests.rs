use super::*;

/// Two columns for a wide character.
fn room(columns: usize) -> Room {
    Room {
        columns,
        wide: 2.0,
        widths: Widths::default(),
    }
}

/// The screen lines of a text, found from one to the next as a cursor that
/// goes down does.
fn below(text: &Text, room: &Room) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    for line in 0..text.lines() {
        let line = text.line(line);
        let mut next = screen_line(text, Some(room), line.start, Side::Before);
        while next.end < line.end {
            lines.push(next.clone());
            next = screen_line(text, Some(room), next.end, Side::After);
        }
        lines.push(next);
    }
    lines
}

fn broken(line: &str, room: &Room) -> Vec<String> {
    let text = Text::new(line);
    let lines = below(&text, room).into_iter();
    lines.map(|line| text.slice(line).into_owned()).collect()
}

#[test]
fn a_line_breaks_behind_a_space_and_a_word_only_where_it_has_to() {
    for (line, columns, parts) in [
        ("the quick fox", 13, &["the quick fox"][..]),
        ("the quick fox", 12, &["the quick ", "fox"]),
        // The space behind a word that just fits takes no room.
        ("the quick fox", 9, &["the quick ", "fox"]),
        ("the quick ", 9, &["the quick "]),
        ("the quick  fox", 9, &["the quick ", " fox"]),
        ("a verylongword b", 6, &["a ", "verylo", "ngword ", "b"]),
        // Never a screen line of nothing but its indentation.
        ("  verylong", 6, &["  very", "long"]),
        ("a\tbc de", 6, &["a\tbc ", "de"]),
        ("abcd\tef", 6, &["abcd", "\tef"]),
        ("ab", 0, &["a", "b"]),
    ] {
        assert_eq!(broken(line, &room(columns)), parts, "{line:?} in {columns}");
    }
}

#[test]
fn a_line_breaks_beside_a_wide_character_and_never_inside_one() {
    for (line, columns, parts) in [
        ("- 漢字漢字", 6, &["- 漢字", "漢字"][..]),
        ("ab漢cd", 4, &["ab漢", "cd"]),
        ("ab漢cd", 3, &["ab", "漢", "cd"]),
        ("漢字 漢", 4, &["漢字 ", "漢"]),
        ("👩‍👩‍👧👩‍👩‍👧x", 4, &["👩‍👩‍👧👩‍👩‍👧", "x"]),
        (
            "e\u{301}e\u{301}e\u{301}",
            2,
            &["e\u{301}e\u{301}", "e\u{301}"],
        ),
        // Two columns, but a letter of a word.
        ("ab กำกำ", 5, &["ab ", "กำกำ"]),
        ("漢", 1, &["漢"]),
    ] {
        assert_eq!(broken(line, &room(columns)), parts, "{line:?} in {columns}");
    }
    let narrow = Room {
        wide: 1.5,
        ..room(6)
    };
    assert_eq!(broken("漢字漢字漢", &narrow), ["漢字漢字", "漢"]);
    // An emoji is not as wide as those.
    assert_eq!(broken("👩‍👩‍👧漢✅漢", &narrow), ["👩‍👩‍👧漢✅", "漢"]);
}

#[test]
fn a_measured_character_takes_its_own_width() {
    let text = Text::new("நீ ✅ நீ\nabc 漢 ✅ நீ\n");
    let missing = Widths::default().missing(&text);
    assert_eq!(missing, HashSet::from(["நீ".into(), "✅".into()]));
    let widths = Widths::default().with([("நீ".into(), 2.5)]);
    assert_eq!(widths.missing(&text), HashSet::from(["✅".into()]));

    let letters = "நீநீநீ";
    assert_eq!(broken(letters, &room(5)), [letters]);
    let measured = Room { widths, ..room(5) };
    assert_eq!(broken(letters, &measured), ["நீநீ", "நீ"]);
}

#[test]
fn at_a_break_the_side_says_which_screen_line_and_elsewhere_nothing() {
    let text = Text::new("the quick fox\r\n\nab 漢字漢字\nend");
    let lines = below(&text, &room(6));
    assert_eq!(lines.len(), 7);
    for (at, line) in lines.iter().enumerate() {
        let side = |byte, side| screen_line(&text, Some(&room(6)), byte, side);
        assert_eq!(side(line.end, Side::Before), *line);
        assert_eq!(side(line.start, Side::After), *line);
        for byte in line.start + 1..line.end {
            assert_eq!(side(byte, Side::Before), *line);
            assert_eq!(side(byte, Side::After), *line);
        }
        if let Some(next) = lines.get(at + 1) {
            let is_break = next.start == line.end;
            let after = if is_break { next } else { line };
            assert_eq!(side(line.end, Side::After), *after);
        }
    }
    // In the line ending, and behind the last line feed.
    let text = Text::new("ab cd\r\n");
    let at = |byte| screen_line(&text, Some(&room(3)), byte, Side::After);
    assert_eq!((at(6), at(7)), (3..5, 7..7));
}

#[test]
fn without_a_room_a_line_is_whole() {
    let text = Text::new(&"ab ".repeat(10_000));
    assert_eq!(screen_line(&text, None, 20_000, Side::After), 0..30_000);
}

#[test]
fn a_very_long_line_is_broken_in_stretches_between_whole_characters() {
    for unit in ["a", "abc de ", "漢", "👩‍👩‍👧", "e\u{301}", "a\t"] {
        let line = unit.repeat(50_000 / unit.len());
        let text = Text::new(&line);
        for room in [room(80), room(1_000_000)] {
            let lines = below(&text, &room);
            let mut end = 0;
            for line in &lines {
                assert_eq!(line.start, end, "{unit:?}");
                assert!(line.len() <= STRETCH + SEARCH, "{unit:?}");
                end = line.end;
                // A break in a unit is one between its whole characters.
                let mut stops = unit.grapheme_indices(true).map(|(byte, _)| byte);
                assert!(stops.any(|stop| stop == end % unit.len()), "{unit:?}");
            }
            assert_eq!(end, line.len(), "{unit:?}");
            if room.columns > line.len() {
                assert_eq!(lines.len(), line.len().div_ceil(STRETCH), "{unit:?}");
            }
        }
    }
}

#[test]
fn the_screen_lines_above_a_line_are_those_a_cursor_passes() {
    let long = "abc de ".repeat(3000);
    let text = Text::new(&format!("the quick fox\n\n{long}\n漢字漢字\nend\n"));
    let wraps = Wraps::new(&text, &room(6));
    let lines = below(&text, &room(6));
    for line in 0..text.lines() {
        let start = text.start_of(line);
        let above = lines.iter().filter(|line| line.end < start).count();
        assert_eq!(wraps.above(line), above, "line {line}");
    }
    assert_eq!(wraps.above(text.lines()), lines.len());
    // A line that was put in since then counts as one.
    assert_eq!(wraps.above(text.lines() + 3), lines.len() + 3);
}
