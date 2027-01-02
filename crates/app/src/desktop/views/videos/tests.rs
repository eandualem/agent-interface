use std::sync::atomic::Ordering;

use agent_interface_roster::views::ReportQuery;
use chrono::NaiveDate;

use super::*;
use crate::desktop::views::{
    Section, ViewEvent,
    test_core::{BoundViewHarness, FakeCore, FakeReply},
};

fn record(id: u64, video: &str, created_at: &str) -> Record {
    Record {
        id,
        video_id: video.into(),
        number: 1,
        author_id: "a".into(),
        author_name: "north".into(),
        agent_name: None,
        title: format!("Title {id}"),
        created_at: created_at.into(),
        duration_ms: 1_000,
        width: 1920,
        height: 1080,
        media_type: "video/mp4".into(),
        bytes: 1,
        sha256: String::new(),
        still: None,
        supersedes_id: None,
        superseded_by: None,
    }
}

#[test]
fn pages_join_under_one_day_and_a_video_held_stays_where_it_is() {
    // Yesterday, then last week.
    let today = NaiveDate::from_ymd_opt(2026, 1, 11).unwrap();
    let mut held = Held {
        by_day: true,
        ..Held::default()
    };
    held.add(
        vec![
            record(9, "x", "2026-01-10T12:00:00Z"),
            record(8, "y", "2026-01-08T12:00:00Z"),
        ],
        today,
    );
    // The page after starts on the day the one before ended on, and brings
    // another version of a video held.
    held.add(
        vec![
            record(7, "z", "2026-01-08T11:00:00Z"),
            record(10, "x", "2026-01-06T12:00:00Z"),
        ],
        today,
    );
    let ids: Vec<u64> = held.records.iter().map(|record| record.id).collect();
    assert_eq!(ids, [9, 8, 7]);
    let cards: Vec<usize> = held.days.iter().map(|(_, cards)| *cards).collect();
    assert_eq!(cards, [1, 2]);
    assert_eq!(held.words.len(), 6);
    assert_eq!(held.places["z"], 2);
}

#[test]
fn a_length_reads_as_a_clock() {
    assert_eq!(card::length(900), "0:00");
    assert_eq!(card::length(69_999), "1:09");
    assert_eq!(card::length(3_723_000), "1:02:03");
}

/// Videos that can change, with an answer that can be held back.
#[derive(Default)]
struct Shelf {
    records: std::sync::Mutex<Vec<Record>>,
    /// A search whose answer waits until it is cancelled.
    slow: Option<&'static str>,
    /// Whether nothing answers.
    away: std::sync::atomic::AtomicBool,
    /// How many pages were asked for.
    asked: std::sync::atomic::AtomicUsize,
    /// Whether it is a Core without videos.
    without: std::sync::atomic::AtomicBool,
    /// How many stills wait to be cancelled, when they are not refused.
    waiting: Option<std::sync::atomic::AtomicUsize>,
    /// How many stills were asked for.
    begun: std::sync::atomic::AtomicUsize,
    /// Whether they wait on, cancelled, as a decode does.
    decoding: std::sync::atomic::AtomicBool,
}

impl Shelf {
    fn answers(&self) -> Result<(), api::Error> {
        if self.away.load(Ordering::SeqCst) {
            return Err(api::Error::Unavailable);
        }
        if self.without.load(Ordering::SeqCst) {
            return Err(api::Error::Missing);
        }
        Ok(())
    }
}

impl Source for Shelf {
    fn list(
        &self,
        query: &Query,
        before: Option<u64>,
        limit: usize,
        cancel: &StreamCancel,
    ) -> Result<Page, api::Error> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.answers()?;
        while self.slow == Some(query.search.as_str()) && cancel.is_live() {
            std::thread::sleep(Duration::from_millis(1));
        }
        // It answers all the same, as one that was on its way.
        let records = self.records.lock().unwrap().clone();
        api::Fake::new(records, |_| None).list(query, before, limit, &StreamCancel::new())
    }
    fn authors(&self, _: &StreamCancel) -> Result<api::Authors, api::Error> {
        self.answers()?;
        api::Fake::new(self.records.lock().unwrap().clone(), |_| None).authors(&StreamCancel::new())
    }
    fn still(&self, _: &Record, cancel: &StreamCancel) -> Result<Vec<u8>, api::Error> {
        let Some(waiting) = &self.waiting else {
            return Err(api::Error::Missing);
        };
        self.begun.fetch_add(1, Ordering::SeqCst);
        waiting.fetch_add(1, Ordering::SeqCst);
        while cancel.is_live() || self.decoding.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        waiting.fetch_sub(1, Ordering::SeqCst);
        Err(api::Error::Cancelled)
    }
}

/// `records`, each with a still.
fn with_stills(mut records: Vec<Record>) -> Vec<Record> {
    for record in &mut records {
        record.still = Some(api::Still {
            media_type: "image/png".into(),
            bytes: 1,
            sha256: String::new(),
        });
    }
    records
}

/// `count` videos, one an hour, titled by their number.
fn shelf(count: u64) -> Vec<Record> {
    (1..=count)
        .map(|id| {
            let (day, hour) = (1 + id / 24, id % 24);
            let at = format!(
                "2026-{:02}-{:02}T{hour:02}:00:00Z",
                1 + day / 28,
                1 + day % 28
            );
            record(id, &format!("video-{id}"), &at)
        })
        .collect()
}

/// Draw until `done`, giving the reads' threads their time.
fn until(
    cx: &mut gpui::VisualTestContext,
    view: &Entity<Videos>,
    what: &str,
    done: impl Fn(&Videos) -> bool,
) {
    for _ in 0..500 {
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        if view.read_with(cx, |view, _| done(view)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("{what} never came");
}

fn open(
    cx: &mut gpui::TestAppContext,
    source: Arc<Shelf>,
) -> (Entity<Videos>, &mut gpui::VisualTestContext) {
    cx.executor().allow_parking();
    let (stage, cx) =
        cx.add_window_view(|window, cx| trial::Stage(cx.new(|cx| Videos::new(source, window, cx))));
    let view = stage.read_with(cx, |stage, _| stage.0.clone());
    until(cx, &view, "the first page", |view| {
        !view.held.records.is_empty()
    });
    (view, cx)
}

#[gpui::test]
fn pages_are_read_as_the_list_nears_their_end(cx: &mut gpui::TestAppContext) {
    let source = Arc::new(Shelf {
        records: shelf(500).into(),
        ..Shelf::default()
    });
    let (view, cx) = open(cx, source);
    for _ in 0..5 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }
    view.read_with(cx, |view, _| {
        assert_eq!(view.held.records.len(), 200, "at the top, one page");
        assert!(view.built < 60, "{} cards built", view.built);
    });
    until(cx, &view, "the last page", |view| {
        let handle = view.reveal.handle();
        handle.set_offset(gpui::point(px(0.), -handle.max_offset().y));
        view.next == Next::End
    });
    view.read_with(cx, |view, _| assert_eq!(view.held.records.len(), 500));
}

#[gpui::test]
fn an_answer_to_an_old_search_never_lands_under_a_new_one(cx: &mut gpui::TestAppContext) {
    let source = Arc::new(Shelf {
        records: shelf(30).into(),
        slow: Some("title"),
        ..Shelf::default()
    });
    let (view, cx) = open(cx, source);
    let search = |query: &str, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |view, cx| {
            view.list.query = query.into();
            view.ask(cx);
        });
    };
    search("title", cx);
    // Nothing comes: the old cards go.
    until(cx, &view, "an empty list", |view| {
        view.held.records.is_empty()
    });
    search("title 30", cx);
    until(cx, &view, "the search", |view| view.next == Next::End);
    std::thread::sleep(Duration::from_millis(50));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let ids: Vec<u64> = view.held.records.iter().map(|record| record.id).collect();
        assert_eq!(ids, [30]);
    });
}

#[gpui::test]
fn a_change_moves_nothing_until_the_list_is_at_its_top(cx: &mut gpui::TestAppContext) {
    let source = Arc::new(Shelf {
        records: shelf(100).into(),
        ..Shelf::default()
    });
    let (view, cx) = open(cx, source.clone());
    let scroll = |to: f32, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |view, _| {
            view.reveal
                .handle()
                .set_offset(gpui::point(px(0.), px(-to)))
        });
    };
    scroll(600.0, cx);
    until(cx, &view, "a draw", |_| true);
    // The third video gets a new version, which is now the latest of all.
    source.records.lock().unwrap()[2] = record(101, "video-3", "2026-12-01T00:00:00Z");
    view.update(cx, |view, cx| view.changed(cx));
    for _ in 0..10 {
        until(cx, &view, "a draw", |_| true);
        std::thread::sleep(Duration::from_millis(5));
    }
    view.read_with(cx, |view, _| assert_eq!(view.held.records[0].id, 100));
    // To -0.0, as GPUI leaves a list that fits after the wheel turned down.
    scroll(0.0, cx);
    until(cx, &view, "the change", |view| {
        view.held.records[0].id == 101
    });
    view.read_with(cx, |view, _| {
        let once = view
            .held
            .records
            .iter()
            .filter(|record| record.video_id == "video-3");
        assert_eq!(once.count(), 1);
        assert_eq!(view.held.records.len(), 100);
    });
}

#[gpui::test]
fn a_search_that_finds_nothing_stops_the_stills_being_read(cx: &mut gpui::TestAppContext) {
    let source = Arc::new(Shelf {
        records: with_stills(shelf(30)).into(),
        waiting: Some(Default::default()),
        ..Shelf::default()
    });
    let (view, cx) = open(cx, source.clone());
    let waiting = || source.waiting.as_ref().unwrap().load(Ordering::SeqCst);
    until(cx, &view, "the stills", |_| waiting() == 4);
    view.update(cx, |view, cx| {
        view.list.query = "nothing like it".into();
        view.ask(cx);
    });
    until(cx, &view, "their end", |view| {
        view.next == Next::End && waiting() == 0
    });
}

#[gpui::test]
fn a_cancelled_still_keeps_its_place_until_its_thread_ends(cx: &mut gpui::TestAppContext) {
    let source = Arc::new(Shelf {
        records: with_stills(shelf(200)).into(),
        waiting: Some(Default::default()),
        decoding: true.into(),
        ..Shelf::default()
    });
    let (view, cx) = open(cx, source.clone());
    let begun = || source.begun.load(Ordering::SeqCst);
    until(cx, &view, "the stills", |_| begun() == 4);
    view.read_with(cx, |view, _| {
        let handle = view.reveal.handle();
        handle.set_offset(gpui::point(px(0.), -handle.max_offset().y));
    });
    until(cx, &view, "their cancelling", |view| {
        view.stills.count().cancelled == 4
    });
    for _ in 0..10 {
        until(cx, &view, "a draw", |_| true);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(begun(), 4);
    source.decoding.store(false, Ordering::SeqCst);
    until(cx, &view, "the stills in sight", |_| begun() == 8);
}

#[gpui::test]
fn trying_again_brings_back_the_list_and_who_made_it(cx: &mut gpui::TestAppContext) {
    let source = Arc::new(Shelf {
        records: shelf(3).into(),
        away: true.into(),
        ..Shelf::default()
    });
    cx.executor().allow_parking();
    let shown = source.clone();
    let (view, cx) = cx.add_window_view(|window, cx| Videos::new(shown, window, cx));
    until(cx, &view, "the failure", |view| {
        view.next == Next::Failed(None) && view.reading_authors.is_none()
    });
    source.away.store(false, Ordering::SeqCst);
    view.update(cx, |view, cx| view.try_again(cx));
    until(cx, &view, "the list", |view| {
        view.held.records.len() == 3 && view.authors.as_ref().is_some_and(|all| all.len() == 1)
    });
}

#[gpui::test]
fn a_change_brings_the_first_page_that_was_absent_or_failed(cx: &mut gpui::TestAppContext) {
    let source = Arc::new(Shelf {
        records: shelf(3).into(),
        without: true.into(),
        ..Shelf::default()
    });
    cx.executor().allow_parking();
    let shown = source.clone();
    let (view, cx) = cx.add_window_view(|window, cx| Videos::new(shown, window, cx));
    let changed = |without: bool, away: bool, cx: &mut gpui::VisualTestContext| {
        source.without.store(without, Ordering::SeqCst);
        source.away.store(away, Ordering::SeqCst);
        view.update(cx, |view, cx| view.changed(cx));
    };
    // No failure: only that offers to try again.
    until(cx, &view, "a Core without videos", |view| {
        view.next == Next::Absent
    });
    changed(true, true, cx);
    until(cx, &view, "the failure", |view| {
        view.next == Next::Failed(None)
    });
    // One change reads once, and the failure stays.
    let asked = source.asked.load(Ordering::SeqCst);
    changed(true, true, cx);
    until(cx, &view, "another read", |view| {
        source.asked.load(Ordering::SeqCst) > asked && view.reading.is_none()
    });
    for _ in 0..10 {
        until(cx, &view, "a draw", |_| true);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(source.asked.load(Ordering::SeqCst), asked + 1);
    view.read_with(cx, |view, _| assert_eq!(view.next, Next::Failed(None)));
    changed(true, false, cx);
    until(cx, &view, "a Core without videos again", |view| {
        view.next == Next::Absent
    });
    changed(false, true, cx);
    until(cx, &view, "the failure again", |view| {
        view.next == Next::Failed(None)
    });
    changed(false, false, cx);
    until(cx, &view, "the list", |view| {
        view.held.records.len() == 3 && view.authors.as_ref().is_some_and(|all| all.len() == 1)
    });
    view.update(cx, |view, _| {
        // A page after the first is not missing for that reason.
        view.take(Some(1), Err(api::Error::Missing));
        assert_eq!(view.next, Next::Failed(Some(1)));
        // Tried again while a change already read it, and failed: it does
        // not wait for an answer that never comes.
        view.next = Next::First;
        view.take_again(Err(api::Error::Unavailable));
        assert_eq!(view.next, Next::Failed(None));
    });
}

#[gpui::test]
fn the_order_menu_takes_a_click_on_each_order_and_on_the_one_in_use(cx: &mut gpui::TestAppContext) {
    let source = Arc::new(Shelf {
        records: shelf(3).into(),
        ..Shelf::default()
    });
    let (view, cx) = open(cx, source);
    let click = |what: &'static str, cx: &mut gpui::VisualTestContext| {
        until(cx, &view, "a draw", |_| true);
        let shown = cx.debug_bounds(what);
        let shown = shown.unwrap_or_else(|| panic!("{what} is not shown"));
        cx.simulate_click(shown.center(), Default::default());
    };
    for (label, reversed, first) in [
        ("Oldest first", true, 1),
        // Ticked now: it only closes the menu.
        ("Oldest first", true, 1),
        ("Newest first", false, 3),
    ] {
        click("videos-sort", cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.list.menu, Some(listing::Menu::Sort))
        });
        click(label, cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.list.menu, None, "{label}");
            assert_eq!(view.list.sort, (Sort::Newest, reversed));
        });
        until(cx, &view, label, |view| {
            let records = &view.held.records;
            records.first().is_some_and(|record| record.id == first)
        });
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn a_pane_opens_a_video_over_its_list_and_goes_back_to_it(cx: &mut gpui::TestAppContext) {
    let boats = Record {
        video_id: "019b4a10c2f07d138e5a6b7c8d9e2b01".into(),
        sha256: "a".repeat(64),
        ..record(1, "", "2026-01-03T08:00:00Z")
    };
    let page = Page {
        items: vec![boats],
        ..Page::default()
    };
    let mut pane = BoundViewHarness::open_section(
        "videos",
        Section::Videos,
        |core| {
            let page = serde_json::to_value(&page).unwrap();
            core.route_prefix("GET", "/api/videos?", FakeReply::ok(page));
        },
        cx,
    );
    // The same words on every system, and no web view in a test.
    let videos = pane.read(|pane, _| pane.videos.clone().unwrap());
    videos.update(&mut pane.visual, |videos, _| {
        videos.lacks = Some("It lacks a player".into())
    });
    pane.wait_until(|pane, cx| {
        let videos = pane.videos.as_ref().unwrap().read(cx);
        videos.held.records.len() == 1
    });
    pane.draw();
    let press = |pane: &mut BoundViewHarness, key: &str| {
        let key = gpui::Keystroke::parse(key).unwrap();
        let used = pane.update(|pane, window, cx| pane.key(&key, window, cx));
        pane.draw();
        used
    };
    let opened = |pane: &BoundViewHarness| {
        pane.read(|_, cx| videos.read(cx).opened())
            .map(|(title, _)| title)
    };

    assert!(press(&mut pane, "down"));
    assert_eq!(opened(&pane), None);
    assert!(press(&mut pane, "enter"));
    assert_eq!(opened(&pane).as_deref(), Some("Title 1"));
    assert!(pane.visual.debug_bounds("reader-bar").is_some());
    pane.click("reader-back");
    assert_eq!(opened(&pane), None);

    // The keys are the video's own once it is open, and the list's after:
    // Escape goes back one level at a time.
    let left = |pane: &BoundViewHarness| {
        let events = pane.events.borrow();
        events.iter().any(|event| matches!(event, ViewEvent::Leave))
    };
    pane.visual.simulate_keystrokes("enter");
    assert_eq!(opened(&pane).as_deref(), Some("Title 1"));
    pane.visual.simulate_keystrokes("escape");
    assert_eq!(opened(&pane), None);
    assert!(!left(&pane));
    pane.visual.simulate_keystrokes("escape");
    assert!(left(&pane));
    // The pane's own keys do the same.
    assert!(press(&mut pane, "enter"));
    assert!(press(&mut pane, "escape"));
    assert_eq!(opened(&pane), None);

    // Another section ends it: its page would lie over that one.
    assert!(press(&mut pane, "enter"));
    pane.update(|pane, window, cx| {
        assert_eq!(pane.view.feed, Some(Section::Videos));
        pane.show_records(ReportQuery::Documents(None, None), cx);
        assert!(videos.read(cx).opened().is_none());
        pane.open_section(Section::Videos, window, cx);
    });
    assert_eq!(opened(&pane), None);
    drop(videos);
    pane.finish();
}

const NEWS: &str = "/api/stream?kinds=videos.changed,resync";

/// Core's page of its first `count` videos, the newest first.
fn page_of(count: u64) -> FakeReply {
    let videos = (1..=count).rev().map(|id| Record {
        sha256: "a".repeat(64),
        ..record(id, &format!("{id:032x}"), "2026-01-03T08:00:00Z")
    });
    let page = Page {
        items: videos.collect(),
        ..Page::default()
    };
    FakeReply::ok(serde_json::to_value(page).unwrap())
}

fn listening(label: &str, cx: &mut gpui::TestAppContext) -> BoundViewHarness {
    let setup = |core: &FakeCore| {
        core.enable_peer_stream();
        core.route_prefix("GET", "/api/videos?", page_of(1));
    };
    let mut pane = BoundViewHarness::open_section(label, Section::Videos, setup, cx);
    listed(&mut pane, 1);
    pane
}

/// Wait until the list holds `count` videos.
fn listed(pane: &mut BoundViewHarness, count: usize) {
    pane.wait_until(|pane, cx| {
        let videos = pane.videos.as_ref().unwrap().read(cx);
        videos.held.records.len() == count
    });
}

/// Counts the reads begun from `source`. Core's own requests can't tell them
/// apart: one that was stopped may still reach it later.
struct Counted {
    source: Arc<dyn Source>,
    asked: std::sync::atomic::AtomicUsize,
}

impl Counted {
    fn ask(&self) -> &dyn Source {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.source.as_ref()
    }
}

impl Source for Counted {
    fn list(
        &self,
        query: &Query,
        before: Option<u64>,
        limit: usize,
        cancel: &StreamCancel,
    ) -> Result<Page, api::Error> {
        self.ask().list(query, before, limit, cancel)
    }
    fn authors(&self, cancel: &StreamCancel) -> Result<api::Authors, api::Error> {
        self.ask().authors(cancel)
    }
    fn still(&self, record: &Record, cancel: &StreamCancel) -> Result<Vec<u8>, api::Error> {
        self.ask().still(record, cancel)
    }
}

#[gpui::test]
fn leaving_videos_releases_stills_and_reads_all_only_on_return(cx: &mut gpui::TestAppContext) {
    let all = format!("/api/videos?limit={}", api::PAGE_LIMIT);
    let mut pane = BoundViewHarness::open_section(
        "videos-leave",
        Section::Videos,
        |core| core.route("GET", &all, page_of(2)),
        cx,
    );
    listed(&mut pane, 2);
    let videos = pane.read(|pane, _| pane.videos.clone().unwrap());

    // Serve the search with a real still, then count every read from Core.
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(16, 9)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let source = api::Fake::new(with_stills(shelf(2)), move |_| Some(png.get_ref().clone()));
    let core = videos.update(&mut pane.visual, |view, cx| {
        let core = std::mem::replace(&mut view.source, Arc::new(source));
        view.search
            .update(cx, |field, cx| field.set_value("Title 1", cx));
        core
    });
    pane.wait_until(|_, cx| {
        let view = videos.read(cx);
        view.held.records.len() == 1
            && view.stills.count().bytes > 0
            && view.reading.is_none()
            && view.reading_authors.is_none()
    });
    let core = Arc::new(Counted {
        source: core,
        asked: Default::default(),
    });
    videos.update(&mut pane.visual, |view, _| view.source = core.clone());

    pane.update(|pane, _, cx| pane.show_records(ReportQuery::Documents(None, None), cx));
    pane.wait_until(|_, cx| {
        let view = videos.read(cx);
        view.reading.is_none() && view.reading_authors.is_none()
    });
    let reads = core.asked.load(Ordering::SeqCst);
    let stills = pane.read(|_, cx| videos.read(cx).stills.count());
    assert!(
        reads == 0 && stills.held == 0,
        "while away: {reads} reads, {stills:?}"
    );

    pane.update(|pane, window, cx| {
        pane.open_section(Section::Videos, window, cx);
        // Before the first answer, the old search must not be on screen.
        assert!(videos.read(cx).held.records.is_empty());
    });
    listed(&mut pane, 2);
    drop(videos);
    pane.finish();
}

#[gpui::test]
fn a_video_published_while_its_list_is_on_screen_is_there_at_once(cx: &mut gpui::TestAppContext) {
    let mut pane = listening("videos-news", cx);
    // The first may still come with the read the open stream asks for.
    for count in [2, 3] {
        pane.core
            .route_prefix("GET", "/api/videos?", page_of(count));
        let news = serde_json::json!({ "video_id": format!("{count:032x}"), "id": count });
        pane.core.push_event_on(NEWS, "videos.changed", &news);
        listed(&mut pane, count as usize);
    }
    pane.finish();
}

/// Draw some times: nothing says that the list failed, and how often it was asked
/// for meanwhile.
fn waits(pane: &mut BoundViewHarness) -> usize {
    let since = pane.core.request_cursor();
    for _ in 0..10 {
        pane.update(|_, _, cx| cx.notify());
        pane.draw();
        pane.visual.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
        pane.read(|pane, cx| {
            let next = pane.videos.as_ref().unwrap().read(cx).next;
            assert!(!matches!(next, Next::Failed(_)), "{next:?}");
        });
    }
    let asked = pane.core.requests().split_off(since);
    let lists = asked
        .iter()
        .filter(|one| one.path.starts_with("/api/videos?"));
    lists.count()
}

/// This Core has no stream of videos, so the profile alone tells that its home is
/// back.
#[gpui::test]
fn a_list_first_shown_while_the_home_moves_is_read_once_it_is_back(cx: &mut gpui::TestAppContext) {
    let setup = |core: &FakeCore| core.route_prefix("GET", "/api/videos?", page_of(1));
    let mut pane =
        BoundViewHarness::open_section("videos-home-moves", Section::Documents, setup, cx);
    pane.core.set_away(true);
    pane.wait_until(|pane, _| pane.agents.away().is_some());
    let since = pane.core.request_cursor();
    pane.update(|pane, window, cx| pane.open_section(Section::Videos, window, cx));
    pane.drive_until_request_prefix(since, "GET", "/api/videos?");
    pane.wait_until(|pane, cx| pane.videos.as_ref().unwrap().read(cx).reading.is_none());
    assert_eq!(waits(&mut pane), 0, "asked again at a draw");
    pane.core.set_away(false);
    listed(&mut pane, 1);
    pane.finish();
}

/// What is held stays, and a word on the stream is enough to go on.
#[gpui::test]
fn a_page_refused_while_the_home_moves_leaves_the_list_as_it_is(cx: &mut gpui::TestAppContext) {
    let part = |id: u64, next: Option<u64>| {
        let mut page = page_of(id);
        let mut json: serde_json::Value = serde_json::from_str(&page.body).unwrap();
        json["items"] = serde_json::json!([json["items"][0]]);
        json["has_more"] = next.is_some().into();
        json["next_before_id"] = next.into();
        page.body = json.to_string();
        page
    };
    let first = format!("/api/videos?limit={}", api::PAGE_LIMIT);
    let second = format!("{first}&before_id=2");
    let setup = |core: &FakeCore| {
        core.enable_peer_stream();
        core.route("GET", &first, part(2, Some(2)));
        let moving = FakeReply::refused(503, "home_moving", "The home is moving.");
        core.route("GET", &second, moving);
    };
    let mut pane = BoundViewHarness::open_section("videos-page-moves", Section::Videos, setup, cx);
    pane.drive_until_request(0, "GET", &second);
    pane.core.wait_for_request(0, "GET", NEWS);
    waits(&mut pane);
    listed(&mut pane, 1);
    pane.core.route("GET", &second, part(1, None));
    let news = serde_json::json!({ "video_id": format!("{:032x}", 2), "id": 2 });
    pane.core.push_event_on(NEWS, "videos.changed", &news);
    listed(&mut pane, 2);
    pane.finish();
}

/// The still of a card is not taken for unreadable, nor asked for at each draw, and
/// it comes with the list once the home is back.
#[gpui::test]
fn a_still_refused_while_the_home_moves_is_read_once_it_is_back(cx: &mut gpui::TestAppContext) {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(16, 9)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = FakeReply::bytes(png.into_inner());
    let mut page: serde_json::Value = serde_json::from_str(&page_of(1).body).unwrap();
    page["items"][0]["still"] =
        serde_json::json!({ "media_type": "image/png", "bytes": 70, "sha256": png.digest() });
    let moving = FakeReply::refused(503, "home_moving", "The home is moving.");
    let setup = |core: &FakeCore| {
        core.route_prefix("GET", "/api/videos?", FakeReply::ok(page));
        core.route_prefix("GET", "/api/videos/0", moving);
    };
    let mut pane = BoundViewHarness::open_section("videos-still-moves", Section::Videos, setup, cx);
    listed(&mut pane, 1);
    pane.drive_until_request_prefix(0, "GET", "/api/videos/0");
    let count = |pane: &crate::desktop::views::ViewPane, cx: &gpui::App| {
        pane.videos.as_ref().unwrap().read(cx).stills.count()
    };
    pane.wait_until(|pane, cx| count(pane, cx).reading == 0);
    waits(&mut pane);
    assert_eq!(pane.read(|pane, cx| count(pane, cx).held), 0);
    let requests = pane.core.requests();
    let asked = requests.iter().filter(|one| one.path.ends_with("/still"));
    assert_eq!(asked.count(), 1, "asked again at a draw");

    pane.core.route_prefix("GET", "/api/videos/0", png);
    let videos = pane.read(|pane, _| pane.videos.clone().unwrap());
    videos.update(&mut pane.visual, |videos, cx| videos.changed(cx));
    drop(videos);
    pane.wait_until(|pane, cx| count(pane, cx).bytes > 0);
    pane.finish();
}

#[gpui::test]
fn a_list_hears_of_videos_only_while_it_is_on_screen(cx: &mut gpui::TestAppContext) {
    let mut pane = listening("videos-news-on-screen", cx);
    let heard = |pane: &BoundViewHarness| {
        pane.read(|pane, cx| {
            let videos = pane.videos.as_ref().unwrap().read(cx);
            let news = videos.news.borrow();
            news.as_ref().map(|(news, _)| news.read(cx).live.clone())
        })
    };
    let first = heard(&pane).unwrap();
    pane.core.wait_for_request(0, "GET", NEWS);

    // Another section has the pane.
    pane.update(|pane, _, cx| pane.show_records(ReportQuery::Documents(None, None), cx));
    pane.visual.run_until_parked();
    assert!(heard(&pane).is_none() && !first.is_live());
    let since = pane.core.request_cursor();
    pane.update(|pane, window, cx| pane.open_section(Section::Videos, window, cx));
    let second = heard(&pane).unwrap();
    pane.core.wait_for_request(since, "GET", NEWS);

    // Another tab has the window, or nobody sees the window.
    pane.update(|pane, _, cx| pane.set_visible(false, false, cx));
    pane.visual.run_until_parked();
    assert!(heard(&pane).is_none() && !second.is_live());
    let since = pane.core.request_cursor();
    pane.update(|pane, _, cx| {
        pane.set_visible(true, false, cx);
        pane.wake(cx);
    });
    assert!(heard(&pane).unwrap().is_live());
    pane.core.wait_for_request(since, "GET", NEWS);
    pane.finish();
}

/// The list to look at, alone in a window, with invented videos.
#[cfg(target_os = "macos")]
mod pictures {
    use super::*;
    use crate::desktop::scenarios::studio::draw;

    fn still(ground: [u8; 3]) -> Vec<u8> {
        let picture = image::RgbImage::from_fn(640, 360, |x, y| {
            let disc = x.abs_diff(430).pow(2) + y.abs_diff(150).pow(2) < 80 * 80;
            image::Rgb(if disc { [222, 118, 84] } else { ground })
        });
        let mut bytes = std::io::Cursor::new(Vec::new());
        picture
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    /// Videos of today, yesterday and some days ago, the newest first; the
    /// fifth has no still.
    fn videos() -> Vec<Record> {
        const TITLES: [&str; 5] = [
            "Folding a paper boat",
            "Sorting pebbles",
            "Three ways across the river",
            "What the lighthouse sees in an hour, and why its lamp turns the way it does",
            "A kite, from sketch to sky",
        ];
        let now = chrono::Utc::now();
        let made = (0..14).map(|place: usize| {
            let days = chrono::Duration::days([0, 1, 5][place / 5]);
            let at = now - days - chrono::Duration::minutes(4 + 11 * (place as i64 % 5));
            let by = ["harbour", "mapmaker", "tinker"][place % 3];
            let at = at.format("%Y-%m-%dT%H:%M:%SZ").to_string();
            Record {
                author_id: by.into(),
                author_name: by.into(),
                title: TITLES[place % 5].into(),
                duration_ms: 9_000 + 47_000 * place as u64,
                ..record(14 - place as u64, &format!("video-{place}"), &at)
            }
        });
        let mut records = with_stills(made.collect());
        records[4].still = None;
        records
    }

    /// Draw the list in a window `size`, the keyboard on the card at `ring`:
    /// the second has a dark still, the third one nearly white.
    fn shown(name: &str, size: (f32, f32), ring: usize) {
        let stills = [
            [250, 250, 247],
            [13, 15, 19],
            [52, 108, 102],
            [178, 124, 78],
        ]
        .map(still);
        let source = Arc::new(api::Fake::new(videos(), move |record| {
            Some(stills[record.id as usize % 4].clone())
        }));
        draw(
            name,
            size,
            |window, cx| trial::Stage(cx.new(|cx| Videos::new(source, window, cx))),
            |stage: &mut trial::Stage, _, cx| {
                stage.0.update(cx, |view, _| {
                    view.list.cursor = view
                        .held
                        .records
                        .get(ring)
                        .map(|record| record.video_id.clone());
                })
            },
        );
    }

    #[test]
    #[ignore = "draws a picture to look at; checks nothing"]
    fn wide() {
        shown("videos-wide", (1430., 900.), 2);
    }

    #[test]
    #[ignore = "draws a picture to look at; checks nothing"]
    fn slim() {
        shown("videos-slim", (800., 900.), 1);
    }
}
