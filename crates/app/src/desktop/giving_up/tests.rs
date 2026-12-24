use super::*;
use gpui::AppContext as _;
use std::sync::mpsc;

/// How often a cancel ran, each taking a moment.
#[derive(Clone, Default)]
struct Cancels(Arc<AtomicUsize>);

impl Cancels {
    fn one(&self) -> Option<Cancel> {
        let ran = self.0.clone();
        Some(Box::new(move || {
            std::thread::sleep(Duration::from_millis(100));
            ran.fetch_add(1, Ordering::AcqRel);
        }))
    }

    fn ran(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }
}

fn held() -> usize {
    HELD.load(Ordering::Acquire)
}

/// Core still has the start as the app quits. A view's test can't have this
/// case: its executor runs the request on the test's own thread.
#[test]
fn a_start_in_flight_is_cancelled_by_the_thread_that_asked() {
    let (reply, cancels) = (Reply::asked(), Cancels::default());
    let (answer, answers) = mpsc::channel::<()>();
    let worker = std::thread::spawn({
        let (reply, cancel) = (reply.clone(), cancels.one());
        move || {
            answers.recv().unwrap();
            reply.answered(cancel);
        }
    });
    reply.give_up();
    assert_eq!((held(), cancels.ran()), (1, 0));
    answer.send(()).unwrap();
    settle(LIMIT);
    assert_eq!((held(), cancels.ran()), (0, 1));
    worker.join().unwrap();
    assert!(!reply.take(), "the interface may not show it");
    reply.give_up();
    settle(LIMIT);
    assert_eq!(cancels.ran(), 1);
}

#[test]
fn an_answer_is_cancelled_or_taken_over_and_held_until_then() {
    for taken in [false, true] {
        let (reply, cancels) = (Reply::asked(), Cancels::default());
        assert!(!reply.take(), "Core has not answered");
        reply.answered(cancels.one());
        assert_eq!(held(), 1);
        if taken {
            assert!(reply.take());
            assert_eq!(held(), 0);
        }
        reply.give_up();
        // Held through its cancel, not only up to it.
        assert_eq!(held(), usize::from(!taken));
        settle(LIMIT);
        assert_eq!((held(), cancels.ran()), (0, usize::from(!taken)));
    }
    // Nothing of ours was started.
    let reply = Reply::asked();
    reply.answered(None);
    reply.give_up();
    assert_eq!(held(), 0);
}

/// Something open as the app quits, with an answer nobody took.
struct Open(Reply);

#[gpui::test]
fn quitting_has_all_owners_give_up_before_it_waits(cx: &mut gpui::TestAppContext) {
    let cancels = Cancels::default();
    let open = |cancel: Option<Cancel>, cx: &mut gpui::TestAppContext| {
        cx.new(|cx| {
            on_quit(cx, |open: &mut Open| open.0.give_up());
            let reply = Reply::asked();
            reply.answered(cancel);
            Open(reply)
        })
    };
    let first = open(cancels.one(), cx);
    let second = open(cancels.one(), cx);
    // Closed before: the interface took its answer.
    let closed = open(cancels.one(), cx);
    closed.read_with(cx, |open, _| assert!(open.0.take()));
    drop(closed);
    let started = Instant::now();
    cx.quit();
    assert_eq!((held(), cancels.ran()), (0, 2));
    // Had it waited after the first, the second would still have been held.
    assert!(started.elapsed() < LIMIT);
    drop((first, second));
}

#[gpui::test]
fn quitting_with_nothing_started_waits_for_nothing(cx: &mut gpui::TestAppContext) {
    let open = cx.new(|cx| {
        on_quit(cx, |_: &mut Option<Reply>| {});
        None
    });
    let started = Instant::now();
    cx.quit();
    assert!(started.elapsed() < Duration::from_secs(1));
    drop(open);
}
