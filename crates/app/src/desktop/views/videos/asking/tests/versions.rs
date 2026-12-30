//! The versions of the open video: in the bar's menu, as a correction in its
//! conversation, and a newer one that is offered.

use super::*;

const NEWS: &str = "/api/stream?kinds=videos.changed,resync";
const BUTTON: &str = "video-versions";
const MORE: &str = "video-versions-more";
const NEWEST: &str = "video-newest";

/// A page of the history of [`BOATS`].
fn history(versions: &[(u64, u64)], next: Option<u64>) -> FakeReply {
    let items = versions
        .iter()
        .map(|&(id, number)| record(BOATS, id, number));
    let items: Vec<Value> = items.map(|record| json!(&*record)).collect();
    FakeReply::ok(json!({
        "items": items,
        "has_more": next.is_some(),
        "next_before_id": next
    }))
}

fn latest(id: u64, number: u64) -> FakeReply {
    FakeReply::ok(json!(&*record(BOATS, id, number)))
}

fn video() -> String {
    format!("/api/videos/{BOATS}")
}

impl Desk {
    /// Let the version `id` be opened, without its file.
    fn hold_file(&mut self, id: u64) {
        let file = format!("{}/revisions/{id}/file", video());
        let none = FakeReply::ok(json!({}));
        let file = self.harness.core.enqueue_held("HEAD", &file, none);
        self.files.push(file);
    }

    fn sees(&mut self, selector: &'static str) -> bool {
        self.harness.draw();
        self.harness.visual.debug_bounds(selector).is_some()
    }

    fn wait_for(&mut self, selector: &'static str) {
        for _ in 0..1_000 {
            if self.sees(selector) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("{selector} never came");
    }

    /// The version that plays.
    fn plays(&mut self) -> Option<u64> {
        self.update(|videos, _, _| videos.plays().then(|| videos.record().unwrap().id))
    }
}

#[gpui::test]
fn the_bar_has_the_versions_and_opens_the_one_chosen(cx: &mut TestAppContext) {
    let mut desk = Desk::new("video-versions", cx);
    let first = format!("{}/revisions?limit=200", video());
    let core = &desk.harness.core;
    core.route("GET", &first, history(&[(12, 3), (9, 2)], Some(9)));
    let second = format!("{first}&before_id=9");
    core.route("GET", &second, history(&[(7, 1)], None));
    desk.keys("c");
    desk.keys("h i");
    // The menu takes the keys from the message box.
    desk.harness.click(BUTTON);
    desk.wait_for("video-version-3");
    desk.keys("x");
    desk.keys("escape");
    assert!(!desk.sees("video-version-3"));
    assert_eq!(desk.stands(), [true, true, false]);
    assert_eq!(desk.written(), "hi");
    desk.keys("c");

    desk.harness.click(BUTTON);
    desk.wait_for("video-version-3");
    assert!(desk.sees("video-version-2") && !desk.sees("video-version-1"));
    // The page is a view of the system's, so it is told what lies over it.
    let covered = |desk: &mut Desk| desk.update(|v, _, _| v.versions.menu_cover().get());
    assert!(covered(&mut desk).is_some());
    desk.harness.click(MORE);
    desk.wait_for("video-version-1");
    assert!(!desk.sees(MORE), "that was the last page");

    // Escape closes the menu first, and the other keys wait for that.
    desk.keys("c");
    assert_eq!(desk.stands(), [true, false, false]);
    desk.keys("escape");
    assert!(!desk.sees("video-version-1"));
    assert_eq!(covered(&mut desk), None);
    assert_eq!(desk.plays(), Some(7));

    desk.harness.click(BUTTON);
    desk.wait_for("video-version-2");
    desk.hold_file(9);
    desk.harness.click("video-version-2");
    assert_eq!(desk.plays(), Some(9));
    assert!(!desk.sees("video-version-2"));
    assert!(desk.sees(NEWEST), "the menu named a newer one");
    assert_eq!(desk.written(), "hi", "one conversation for all versions");
    drop(desk.videos);
    desk.harness.finish();
}

#[gpui::test]
fn a_history_that_cannot_be_read_is_asked_for_again(cx: &mut TestAppContext) {
    let mut desk = Desk::new("video-versions-refused", cx);
    let path = format!("{}/revisions?limit=200", video());
    let refused = FakeReply::refused(500, "internal", "No.");
    desk.harness.core.route("GET", &path, refused);
    desk.harness.click(BUTTON);
    desk.wait_for(MORE);
    desk.harness
        .core
        .route("GET", &path, history(&[(7, 1)], None));
    desk.harness.click(MORE);
    desk.wait_for("video-version-1");
    assert!(!desk.sees(MORE));
    drop(desk.videos);
    desk.harness.finish();
}

#[gpui::test]
fn a_newer_version_is_offered_and_takes_no_place_by_itself(cx: &mut TestAppContext) {
    let setup = |core: &FakeCore| {
        core.enable_peer_stream();
        core.route("GET", &video(), latest(7, 1));
    };
    let mut desk = Desk::opened("video-newer", &[], setup, cx);
    desk.harness.core.wait_for_request(0, "GET", NEWS);
    desk.stand_at(9_200);
    assert!(!desk.sees(NEWEST));

    desk.harness.core.route("GET", &video(), latest(9, 2));
    let news = json!({"video_id": BOATS, "id": 9});
    desk.harness
        .core
        .push_event_on(NEWS, "videos.changed", &news);
    desk.wait_for(NEWEST);
    let shows = desk.update(|videos, _, _| videos.moment());
    assert_eq!(shows, Some((7, 9_200)));

    desk.hold_file(9);
    desk.harness.click(NEWEST);
    assert_eq!(desk.plays(), Some(9));
    assert!(!desk.sees(NEWEST));
    drop(desk.videos);
    desk.harness.finish();
}

/// Its list, which else hears the news, is not on screen there.
#[gpui::test]
fn a_video_over_a_document_hears_of_a_newer_version_while_it_is_seen(cx: &mut TestAppContext) {
    let setup = |core: &FakeCore| {
        core.enable_peer_stream();
        core.route("GET", &video(), latest(9, 2));
        let file = format!("{}/revisions/7/file", video());
        core.route("HEAD", &file, FakeReply::refused(503, "offline", "Off."));
    };
    let label = "video-newer-document";
    let mut pane = BoundViewHarness::open_section(label, Section::Documents, setup, cx);
    let videos = pane.update(|pane, window, cx| {
        let videos = pane.videos(window, cx).unwrap();
        videos.update(cx, |videos, _| videos.lacks = None);
        pane.open_card_for_test((*record(BOATS, 7, 1)).clone(), window, cx);
        videos
    });
    pane.core.wait_for_request(0, "GET", NEWS);
    let is_offered = |pane: &mut BoundViewHarness| {
        pane.draw();
        pane.visual.debug_bounds(NEWEST).is_some()
    };
    for _ in 0..1_000 {
        if is_offered(&mut pane) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(is_offered(&mut pane));

    let hears = |pane: &BoundViewHarness| pane.read(|_, cx| videos.read(cx).versions.hears_news());
    assert!(hears(&pane));
    pane.update(|pane, _, cx| pane.set_visible(false, false, cx));
    assert!(!hears(&pane));
    let since = pane.core.request_cursor();
    pane.update(|pane, _, cx| {
        pane.set_visible(true, false, cx);
        pane.wake(cx);
    });
    assert!(hears(&pane));
    pane.core.wait_for_request(since, "GET", &video());
    pane.update(|_, window, cx| videos.update(cx, |videos, cx| videos.back(window, cx)));
    assert!(!hears(&pane), "it was closed");
    drop(videos);
    pane.finish();
}

#[gpui::test]
fn a_correction_in_the_chat_opens_that_version(cx: &mut TestAppContext) {
    let corrected = json!({
        "id": 10,
        "kind": "revision",
        "created_at": "2026-12-24T09:00:00Z",
        "author": {"type": "agent", "agent_id": "id-north", "name": "north"},
        "revision": {"revision_id": "9", "label": "rev 2"}
    });
    let mut desk = Desk::with("video-correction", &[corrected], cx);
    desk.keys("c");
    let chat = desk.chat();
    let path = format!("{}/revisions?limit=1&before_id=10", video());
    let core = &desk.harness.core;
    let answer = core.enqueue_held("GET", &path, history(&[(9, 2)], None));
    desk.hold_file(9);
    desk.wait_for("conversation-version");
    desk.harness.click("conversation-version");
    answer.wait_arrived();
    // The bar goes on naming the video that is open.
    let opened = desk.update(|videos, _, _| videos.opened());
    assert_eq!(opened, Some(("boats".into(), "north".into())));
    answer.release();
    let videos = desk.videos.clone();
    desk.harness.wait_until(|_, cx| videos.read(cx).plays());
    assert_eq!(desk.plays(), Some(9));
    assert_eq!(desk.chat(), chat);
    let [_, is_chatting, _] = desk.stands();
    assert!(is_chatting);
    drop((chat, videos, desk.videos));
    desk.harness.finish();
}
