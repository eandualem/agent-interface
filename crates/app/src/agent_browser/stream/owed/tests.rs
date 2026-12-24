use super::*;

/// `seconds` after `from`.
fn after(from: Instant, seconds: u64) -> Instant {
    from + Duration::from_secs(seconds)
}

#[test]
fn starts_one_after_the_other_do_not_put_the_end_of_the_wait_off() {
    let begin = Instant::now();
    let mut owed = Owed::default();
    assert!(!owed.overdue(after(begin, 60)));
    for second in 0..5 {
        owed.started(after(begin, second));
        assert!(!owed.overdue(after(begin, second)));
    }
    assert!(owed.overdue(after(begin, 5)));
    // The last of them has its time before the next is sent.
    assert!(!owed.asks_again(after(begin, 8)));
    assert!(owed.asks_again(after(begin, 9)));
    owed.started(after(begin, 9));
    assert!(!owed.asks_again(after(begin, 13)));
    assert!(owed.asks_again(after(begin, 14)));
    // Not while the page is hidden or its view does not paint.
    owed.rest(after(begin, 14));
    assert!(!owed.asks_again(after(begin, 18)));
}

#[test]
fn only_a_picture_from_after_the_last_start_ends_the_wait() {
    let begin = Instant::now();
    let mut owed = Owed::default();
    owed.started(begin);
    let first = owed.start();
    // Its frame is still being decoded at the next start.
    owed.started(after(begin, 3));
    owed.shown(first, after(begin, 4));
    assert!(!owed.overdue(after(begin, 8)));
    assert!(owed.overdue(after(begin, 9)));
    owed.shown(owed.start(), after(begin, 9));
    assert!(!owed.overdue(after(begin, 60)));
}

#[test]
fn a_hidden_or_unpainted_page_is_waited_for_from_when_it_shows() {
    let begin = Instant::now();
    let mut owed = Owed::default();
    // Resting begins no wait; showing again does.
    owed.rest(begin);
    assert!(!owed.overdue(after(begin, 60)));
    owed.shows(after(begin, 60));
    owed.rest(after(begin, 64));
    assert!(!owed.overdue(after(begin, 68)));
    assert!(owed.overdue(after(begin, 69)));
    // Out of reach, it owes nothing until the next start.
    owed.stop();
    assert!(!owed.overdue(after(begin, 90)));
    owed.started(after(begin, 90));
    assert!(owed.overdue(after(begin, 95)));
}
