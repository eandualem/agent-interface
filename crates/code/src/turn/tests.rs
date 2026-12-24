use super::*;

/// Times made up, in milliseconds from one beginning.
fn clock() -> impl Fn(u64) -> Instant {
    let start = Instant::now();
    move |ms| start + Duration::from_millis(ms)
}

#[test]
fn a_change_is_read_once() {
    let (at, mut turn) = (clock(), Turn::default());
    assert_eq!(turn.due(), None);
    turn.changed(at(5));
    assert_eq!(turn.due(), Some(at(5)));
    assert!(turn.begin(at(6)));
    assert!(!turn.begin(at(7)), "one read at a time");
    assert_eq!(turn.due(), None);
    turn.end(at(9));
    assert_eq!(turn.due(), None);
}

#[test]
fn changes_while_a_read_runs_ask_for_one_more() {
    let (at, mut turn) = (clock(), Turn::default());
    assert!(turn.begin(at(1)));
    for ms in [2, 4, 3] {
        turn.changed(at(ms));
        assert_eq!(turn.due(), None);
    }
    turn.end(at(10));
    assert_eq!(turn.due(), Some(at(4)));
    assert!(turn.begin(at(11)));
    turn.end(at(12));
    assert_eq!(turn.due(), None);
}

#[test]
fn a_change_up_to_the_beginning_is_seen_however_late_it_is_heard_of() {
    let (at, mut turn) = (clock(), Turn::default());
    assert!(turn.begin(at(5)));
    turn.changed(at(5));
    turn.end(at(8));
    turn.changed(at(4));
    assert_eq!(turn.due(), None);
}

#[test]
fn a_read_through_git_rests_twice_its_length_and_never_shorter_than_the_least() {
    for (taken, next) in [(10, 210), (100, 300), (400, 1_200)] {
        let (at, mut turn) = (clock(), Turn::with_git());
        turn.changed(at(0));
        assert_eq!(turn.due(), Some(at(0)), "the first is not held back");
        assert!(turn.begin(at(0)));
        turn.changed(at(1));
        turn.end(at(taken));
        assert_eq!(turn.due(), Some(at(next)), "after {taken} ms");
        turn.changed(at(5_000));
        assert_eq!(turn.due(), Some(at(5_000)), "after a quiet time");
    }
}

#[test]
fn an_answer_from_elsewhere_spares_a_read_if_it_began_late_enough() {
    let (at, mut turn) = (clock(), Turn::with_git());
    turn.changed(at(10));
    turn.seen_from(at(9));
    assert_eq!(turn.due(), Some(at(10)));
    turn.seen_from(at(10));
    assert_eq!(turn.due(), None);

    // It comes while a read of our own runs, and that began earlier.
    assert!(turn.begin(at(20)));
    turn.changed(at(30));
    turn.seen_from(at(40));
    assert!(!turn.begin(at(41)), "ours still runs");
    turn.end(at(120));
    assert_eq!(turn.due(), None);
    // The pause is that of our own read.
    turn.changed(at(130));
    turn.seen_from(at(125));
    assert_eq!(turn.due(), Some(at(320)));
}

#[test]
fn a_failed_read_is_followed_by_another_only_after_a_change() {
    let (at, mut turn) = (clock(), Turn::default());
    turn.changed(at(0));
    assert!(turn.begin(at(1)));
    turn.end(at(5));
    assert!(!turn.is_behind(), "the failure is shown");
    assert!(turn.begin(at(6)));
    turn.changed(at(7));
    turn.end(at(9));
    assert!(turn.is_behind(), "the screen stays");
}
