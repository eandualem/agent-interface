use std::{
    iter,
    time::{Duration, Instant},
};

use super::*;

fn later() -> Until {
    Until::new(Instant::now() + Duration::from_secs(20))
}

fn plain(text: &str) -> Query {
    Query {
        text: text.to_owned(),
        ..Query::default()
    }
}

fn expression(text: &str) -> Query {
    Query {
        regex: true,
        ..plain(text)
    }
}

/// The number, start and text of a line, and where each mark in it starts and
/// ends.
type Found = (usize, usize, String, Vec<(usize, usize)>);

fn find(query: &Query, chunks: &[&str]) -> Vec<Found> {
    let mut found = Vec::new();
    let matcher = Matcher::new(query).unwrap();
    matcher.lines(chunks.iter().copied(), usize::MAX, &later(), |line| {
        let marks = line.marks.iter().map(|mark| (mark.start, mark.end));
        let text = line.text.to_owned();
        found.push((line.number, line.start, text, marks.collect()));
        ControlFlow::Continue(())
    });
    found
}

/// What is marked in a text of one line.
fn marks(query: &Query, line: &str) -> Vec<(usize, usize)> {
    let found = find(query, &[line]);
    found.into_iter().flat_map(|(.., marks)| marks).collect()
}

#[test]
fn lines_are_counted_and_put_together_over_pieces() {
    let chunks = ["one\r", "\ntw", "o tw", "o\n\nlast two"];
    let expected = [
        (1, 5, "two two".to_owned(), vec![(0, 3), (4, 7)]),
        (3, 14, "last two".to_owned(), vec![(5, 8)]),
    ];
    assert_eq!(find(&plain("two"), &chunks), expected);
    assert_eq!(find(&plain("two"), &[&chunks.concat()]), expected);

    let (matcher, mut all) = (Matcher::new(&plain("two")).unwrap(), Vec::new());
    matcher.marks(chunks.into_iter(), &later(), |mark| all.push(mark));
    assert_eq!(all, [5..8, 9..12, 19..22]);
}

#[test]
fn an_expression_ends_with_its_line_and_does_not_see_the_ending() {
    let text = ["ab\r\nb\n"];
    let line = |number, start, text: &str, mark| (number, start, text.to_owned(), vec![mark]);
    assert_eq!(
        find(&expression("b$"), &text),
        [line(0, 0, "ab", (1, 2)), line(1, 4, "b", (0, 1))]
    );
    assert_eq!(find(&expression("^b"), &text), [line(1, 4, "b", (0, 1))]);
    assert_eq!(find(&expression("[^a]+"), &text), find(&plain("b"), &text));
    assert!(find(&expression(r"\s"), &text).is_empty());
}

#[test]
fn nothing_found_is_no_line() {
    assert!(find(&plain(""), &["a\n\nb"]).is_empty());
    assert_eq!(
        find(&expression("x*"), &["y\nyxx"]),
        [(1, 2, "yxx".to_owned(), vec![(1, 3)])]
    );
}

#[test]
fn it_ends_when_told_to() {
    let mut seen = 0;
    let matcher = Matcher::new(&plain("a")).unwrap();
    matcher.lines(iter::once("a\na\na"), usize::MAX, &later(), |_| {
        seen += 1;
        ControlFlow::Break(())
    });
    assert_eq!(seen, 1);
}

#[test]
fn it_ends_inside_a_line_when_time_is_up() {
    // Behind the one mark every look goes to the end of the line and finds
    // nothing.
    let text = "uuid".to_owned() + &"x".repeat(60_000);
    let matcher = Matcher::new(&expression("(.*uuid)?")).unwrap();
    let start = Instant::now();
    let until = Until::new(start + Duration::from_millis(200));
    let mut seen = 0;
    matcher.lines(iter::once(text.as_str()), usize::MAX, &until, |_| {
        seen += 1;
        ControlFlow::Continue(())
    });
    let taken = start.elapsed();
    assert!(taken < Duration::from_secs(5), "it took {taken:?}");
    assert_eq!(seen, 0);
}

#[test]
fn signs_and_letters_are_taken_as_typed() {
    assert_eq!(marks(&plain("a.b("), "axb( a.b("), [(5, 9)]);
    assert_eq!(marks(&plain("Äb"), "äB äb"), [(0, 3), (4, 7)]);
    let case = Query {
        case: true,
        ..plain("äb")
    };
    assert_eq!(marks(&case, "äB äb"), [(4, 7)]);
}

#[test]
fn a_word_has_no_letter_beside_it() {
    let word = |query| Query {
        word: true,
        ..query
    };
    assert_eq!(marks(&word(plain("foo")), "foo_a foo afoo"), [(6, 9)]);
    assert_eq!(marks(&word(plain("+foo(")), "+foo( +foo(a"), [(0, 5)]);
    assert_eq!(marks(&word(expression("foo|foob")), "foob"), [(0, 4)]);
}

#[test]
fn a_wrong_expression_is_said_in_one_sentence() {
    let wrong = |query| Matcher::new(&query).unwrap_err().to_string();
    assert_eq!(wrong(expression("(a")), "unclosed group");
    let word = Query {
        word: true,
        ..expression("a)(b")
    };
    assert_eq!(wrong(word), "unopened group");
    assert_eq!(
        wrong(expression(r"\w{1000}")),
        "this is too large to look for"
    );
}
