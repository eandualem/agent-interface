//! The Reviews view over a fake service, through the pane that shows it.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc,
};

use agent_interface_roster::profiles::reviews::Verdict;
use gpui::{Entity, Modifiers};
use serde_json::{Value, json};

use super::{Reviews, Stopping, render::outcome};
use crate::desktop::{
    components::Tone,
    views::{
        Section,
        test_core::{BoundViewHarness, FakeCore, FakeReply},
    },
};

const LIST: &str = "/api/reviews?limit=50";
const STREAM: &str = "/api/stream?kinds=reviews.changed,resync";

fn findings() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/reviews/fixtures/review-completed-findings.json"
    ))
    .expect("review fixture")
}

fn failed() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/reviews/fixtures/review-failed-no-verdict.json"
    ))
    .expect("review fixture")
}

fn id(number: u32) -> String {
    format!("{number:032x}")
}

/// A review without findings, named after its number.
fn review(number: u32, state: &str, verdict: Value) -> Value {
    let mut review = findings();
    review["review_id"] = json!(id(number));
    review["repository"] = json!(format!("example/repo-{number}"));
    review["state"] = json!(state);
    review["verdict"] = verdict;
    review["finding_count"] = json!(0);
    review["findings"] = json!([]);
    review
}

fn page(items: &[Value], next: Option<&str>) -> FakeReply {
    FakeReply::ok(json!({ "items": items, "next_before": next }))
}

fn changed(core: &FakeCore, number: u32) {
    core.send_event(
        STREAM,
        "reviews.changed",
        &json!({ "review_id": id(number) }),
    );
}

fn open(
    label: &str,
    setup: impl FnOnce(&FakeCore),
    cx: &mut gpui::TestAppContext,
) -> BoundViewHarness {
    let mut harness = BoundViewHarness::open_section_on(
        FakeCore::start_with_capabilities(label, &["review_runs_v1"]),
        Section::Reviews,
        setup,
        cx,
    );
    settle(&mut harness);
    harness
}

fn view(harness: &BoundViewHarness) -> Entity<Reviews> {
    harness.read(|pane, _| pane.reviews.clone().expect("the Reviews view"))
}

fn wait(harness: &mut BoundViewHarness, mut ready: impl FnMut(&Reviews) -> bool) {
    let view = view(harness);
    harness.wait_until(|_, cx| ready(view.read(cx)));
}

/// Wait until nothing is being read, and draw.
fn settle(harness: &mut BoundViewHarness) {
    wait(harness, |view| {
        (view.list.is_some() || view.list_error.is_some())
            && !view.list_reading
            && !view.detail_reading
    });
    harness.draw();
}

/// The text drawn, as Select All and Copy give it.
fn drawn(harness: &mut BoundViewHarness) -> String {
    harness.draw();
    let view = view(harness);
    harness.update(|_, _, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
        view.update(cx, |view, cx| {
            let mut selection = view.selection.borrow_mut();
            selection.select_all();
            selection.copy(cx);
            selection.clear();
        });
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
    })
}

fn press(harness: &mut BoundViewHarness, selector: &str) {
    harness.draw();
    let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
    let bounds = harness
        .visual
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"));
    harness
        .visual
        .simulate_click(bounds.center(), Modifiers::none());
}

fn press_review(harness: &mut BoundViewHarness, number: u32) {
    press(harness, &format!("review-{}", id(number)));
    settle(harness);
}

#[gpui::test]
fn only_a_completed_approval_reads_as_one(cx: &mut gpui::TestAppContext) {
    let approve = || json!("approve");
    let cases = [
        ("completed", approve(), "Approved", true),
        (
            "completed",
            json!("request_changes"),
            "Changes requested",
            false,
        ),
        (
            "completed",
            json!("abstain"),
            "Completed with a verdict this version doesn't know",
            false,
        ),
        ("completed", Value::Null, "Completed, no verdict", false),
        ("queued", Value::Null, "Queued", false),
        ("running", Value::Null, "Running", false),
        ("failed", approve(), "Failed", false),
        ("cancelled", approve(), "Stopped", false),
        ("lost", approve(), "Lost, its end was not recorded", false),
        (
            "paused",
            approve(),
            "In a state this version doesn't know",
            false,
        ),
    ];
    let items: Vec<Value> = cases
        .iter()
        .zip(1..)
        .map(|((state, verdict, ..), number)| review(number, state, verdict.clone()))
        .collect();
    let mut harness = open(
        "reviews-outcomes",
        |core| core.route("GET", LIST, page(&items, None)),
        cx,
    );

    let text = drawn(&mut harness);
    let rows: Vec<&str> = text.split("example/repo-").skip(1).collect();
    assert_eq!(rows.len(), cases.len());
    let listed = view(&harness);
    harness.read(|_, cx| {
        let list = listed.read(cx).list.as_ref().expect("the list");
        for ((review, row), (state, _, words, approval)) in list.items.iter().zip(rows).zip(&cases)
        {
            assert!(
                row.split("\n\n").any(|part| part == *words),
                "{state}: {row}"
            );
            assert!((outcome(review).tone == Tone::Done) == *approval, "{state}");
        }
    });
    harness.finish();
}

#[gpui::test]
fn a_review_shows_its_findings_and_one_that_failed_says_why(cx: &mut gpui::TestAppContext) {
    let (mut full, mut broken) = (findings(), failed());
    full["review_id"] = json!(id(1));
    broken["review_id"] = json!(id(2));
    let mut harness = open(
        "reviews-detail",
        |core| {
            core.route("GET", LIST, page(&[full.clone(), broken.clone()], None));
            core.route(
                "GET",
                &format!("/api/reviews/{}", id(1)),
                FakeReply::ok(&full),
            );
            core.route(
                "GET",
                &format!("/api/reviews/{}", id(2)),
                FakeReply::ok(&broken),
            );
        },
        cx,
    );

    press_review(&mut harness, 1);
    let text = drawn(&mut harness);
    for part in [
        "Changes requested, 2 findings",
        "feat/discount-rules (aaaaaaa..bbbbbbb)",
        "web-app",
        "Codex, gpt-5.4, high effort",
        "Version 4",
        "Allowed",
        "70k tokens",
        "Found one high-severity rounding overflow",
        "High\n\nNegative subtotal possible",
        "src/pricing/coupons.rs:142",
        "Low\n\nMissing regression test",
        "Focus on tax rounding",
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
    }

    let escape = gpui::Keystroke::parse("escape").expect("a key");
    assert!(harness.update(|pane, window, cx| pane.key(&escape, window, cx)));
    press_review(&mut harness, 2);
    let text = drawn(&mut harness);
    for part in [
        "Failed",
        "Could not resolve head ref",
        "refs/heads/missing-branch against develop",
        "default model",
        "Not allowed, it read the source only",
        "Not measured",
        "None recorded.",
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
    }
    assert!(!text.contains("Approved"));
    harness.finish();
}

/// The service took this result from the reviewer's last message: its summary
/// names a problem, and the empty findings do not say there was none.
#[gpui::test]
fn a_result_nobody_submitted_says_so(cx: &mut gpui::TestAppContext) {
    let captured: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/profiles/reviews/fixtures/review-captured.json"
    ))
    .expect("review fixture");
    let path = captured["review_id"].as_str().expect("an ID").to_owned();
    let mut harness = open(
        "reviews-captured",
        |core| {
            core.route("GET", LIST, page(std::slice::from_ref(&captured), None));
            core.route(
                "GET",
                &format!("/api/reviews/{path}"),
                FakeReply::ok(&captured),
            );
        },
        cx,
    );
    let row = drawn(&mut harness);
    assert!(row.contains("Completed, no verdict"), "{row}");
    assert!(!row.contains("finding"), "{row}");

    press(&mut harness, &format!("review-{path}"));
    settle(&mut harness);
    let text = drawn(&mut harness);
    for part in [
        "Completed, no verdict",
        "taken from the reviewer's last message",
        "Findings were not recorded separately",
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
    }
    for part in ["Approved", "None recorded."] {
        assert!(!text.contains(part), "{part} is in {text}");
    }
    harness.finish();
}

#[gpui::test]
fn older_reviews_load_and_a_change_to_one_shows(cx: &mut gpui::TestAppContext) {
    let older = format!("{LIST}&before={}", id(2));
    let mut harness = open(
        "reviews-older",
        |core| {
            core.enable_peer_stream();
            let newest = [
                review(3, "completed", json!("approve")),
                review(2, "completed", json!("approve")),
            ];
            core.route("GET", LIST, page(&newest, Some(&id(2))));
            core.route(
                "GET",
                &older,
                page(&[review(1, "running", Value::Null)], None),
            );
        },
        cx,
    );
    assert!(!drawn(&mut harness).contains("example/repo-1"));

    press(&mut harness, "reviews-older");
    wait(&mut harness, |view| {
        view.list.as_ref().is_some_and(|list| list.items.len() == 3)
    });
    let text = drawn(&mut harness);
    assert!(text.contains("example/repo-1\n\nRunning"), "{text}");
    assert!(harness.visual.debug_bounds("reviews-older").is_none());

    // The row on the older page ends while the view is open.
    let ended = review(1, "completed", json!("request_changes"));
    harness.core.route("GET", &older, page(&[ended], None));
    changed(&harness.core, 1);
    wait(&mut harness, |view| {
        view.list.as_ref().is_some_and(|list| {
            list.items.len() == 3 && list.items[2].verdict == Some(Verdict::RequestChanges)
        })
    });
    let text = drawn(&mut harness);
    assert!(
        text.contains("example/repo-1\n\nChanges requested"),
        "{text}"
    );
    harness.finish();
}

/// However many changes are heard while a read of the list is under way, one
/// more read follows it, and not one for each.
#[gpui::test]
fn changes_during_a_refresh_make_one_more(cx: &mut gpui::TestAppContext) {
    let (hold, reads) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicUsize::new(0)),
    );
    let (arrived, held) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let released = std::sync::Mutex::new(released);
    let mut harness = {
        let (hold, reads) = (hold.clone(), reads.clone());
        open(
            "reviews-burst",
            move |core| {
                core.enable_peer_stream();
                core.route_fn("GET", LIST, move |_| {
                    reads.fetch_add(1, Ordering::SeqCst);
                    if hold.swap(false, Ordering::SeqCst) {
                        arrived.send(()).expect("the test waits");
                        released.lock().unwrap().recv().expect("the test releases");
                    }
                    page(&[review(1, "running", Value::Null)], None)
                });
            },
            cx,
        )
    };
    wait(&mut harness, |view| view.heard == 1);
    settle(&mut harness);

    reads.store(0, Ordering::SeqCst);
    hold.store(true, Ordering::SeqCst);
    changed(&harness.core, 1);
    wait(&mut harness, |_| held.try_recv().is_ok());
    for number in 1..=5 {
        changed(&harness.core, number);
    }
    wait(&mut harness, |view| view.heard == 7);
    release.send(()).expect("the service waits");
    settle(&mut harness);
    assert_eq!(
        reads.load(Ordering::SeqCst),
        2,
        "the held read and one more"
    );
    harness.finish();
}

#[gpui::test]
fn a_read_that_failed_never_looks_like_no_reviews(cx: &mut gpui::TestAppContext) {
    let mut harness = open(
        "reviews-unread",
        |core| {
            core.enable_peer_stream();
            core.route("GET", LIST, FakeReply::raw(503, ""));
        },
        cx,
    );
    assert!(drawn(&mut harness).contains("The reviews could not be read."));

    // Read once, a later failure keeps what was read and says so.
    let running = review(1, "running", Value::Null);
    harness.core.route("GET", LIST, page(&[running], None));
    changed(&harness.core, 1);
    wait(&mut harness, |view| view.list.is_some());
    settle(&mut harness);
    assert!(!drawn(&mut harness).contains("could not"));
    press_review(&mut harness, 1);
    assert!(drawn(&mut harness).contains("This review could not be read."));

    // The stream's end alone has it all read again.
    harness.core.route("GET", LIST, FakeReply::raw(503, ""));
    harness.core.end_streams(STREAM);
    wait(&mut harness, |view| view.list_error.is_some());
    let reviews = view(&harness);
    harness.update(|_, _, cx| reviews.update(cx, |view, cx| view.close(cx)));
    let text = drawn(&mut harness);
    assert!(text.contains("These reviews may be out of date."), "{text}");
    assert!(text.contains("example/repo-1"), "{text}");
    harness.finish();
}

#[gpui::test]
fn stopping_shows_what_the_service_answered(cx: &mut gpui::TestAppContext) {
    let one = format!("/api/reviews/{}", id(1));
    let stop = format!("{one}/stop");
    let running = review(1, "running", Value::Null);
    let mut harness = open(
        "reviews-stop",
        |core| {
            core.route("GET", LIST, page(std::slice::from_ref(&running), None));
            core.route("GET", &one, FakeReply::ok(&running));
            core.enqueue(
                "POST",
                &stop,
                FakeReply::refused(409, "review_busy", "The reviewer is being set up."),
            );
            core.enqueue("POST", &stop, FakeReply::raw(502, ""));
            core.enqueue("POST", &stop, FakeReply::ok(&running));
            core.enqueue(
                "POST",
                &stop,
                FakeReply::ok(review(1, "cancelled", Value::Null)),
            );
        },
        cx,
    );
    press_review(&mut harness, 1);

    // Stop asks first, and sends nothing until it is confirmed.
    let since = harness.core.request_cursor();
    press(&mut harness, "review-stop");
    let posted = |harness: &BoundViewHarness| {
        harness.core.requests()[since..]
            .iter()
            .filter(|request| request.method == "POST")
            .count()
    };
    assert_eq!(posted(&harness), 0);

    for words in [
        "The review was not stopped. The reviewer is being set up.",
        "Whether the review was stopped could not be confirmed.",
        "The review was asked to stop and is still reported as not ended.",
    ] {
        press(&mut harness, "review-stop-confirm");
        wait(&mut harness, |view| {
            !matches!(
                view.stopping(),
                Some(Stopping::Confirming | Stopping::Sending)
            )
        });
        settle(&mut harness);
        let text = drawn(&mut harness);
        assert!(text.contains(words), "{words} is not in {text}");
        assert!(text.contains("Running"), "{text}");
        press(&mut harness, "review-stop");
    }

    let stopped = review(1, "cancelled", Value::Null);
    harness.core.route("GET", &one, FakeReply::ok(&stopped));
    harness.core.route("GET", LIST, page(&[stopped], None));
    press(&mut harness, "review-stop-confirm");
    wait(&mut harness, |view| view.stopping().is_none());
    settle(&mut harness);
    let text = drawn(&mut harness);
    assert!(text.contains("example/repo-1\n\nStopped"), "{text}");
    assert!(harness.visual.debug_bounds("review-stop").is_none());
    assert_eq!(posted(&harness), 4);
    harness.finish();
}

#[gpui::test]
fn a_service_without_reviews_is_never_asked_for_them(cx: &mut gpui::TestAppContext) {
    let mut harness =
        BoundViewHarness::open_section("reviews-older-core", Section::Reviews, |_| {}, cx);
    harness.draw();
    harness.drive_until_request(0, "GET", "/api/agents");
    assert!(harness.read(|pane, _| pane.reviews.is_none()));
    assert!(
        !harness
            .core
            .requests()
            .iter()
            .any(|request| request.path.starts_with("/api/reviews"))
    );
    harness.finish();
}
