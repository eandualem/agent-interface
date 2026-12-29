//! A person asks about the video that is open, in a pane of a profile whose Core has it.

use std::sync::Arc;

use gpui::{TestAppContext, px, size};
use serde_json::json;

use super::*;
use crate::desktop::{
    tests::HeldReply,
    views::{
        Section,
        test_core::{BoundViewHarness, FakeCore, FakeReply},
    },
};

const BOATS: &str = "019b4a10c2f07d138e5a6b7c8d9e2b01";
const KITE: &str = "019b4a10c2f07d138e5a6b7c8d9e2b02";
const CHAT: &str = "/api/conversations/video/019b4a10c2f07d138e5a6b7c8d9e2b01";
const PILL: &str = "conversation-open";

fn record(video: &str, id: u64, number: u64) -> Arc<Record> {
    Arc::new(Record {
        id,
        video_id: video.into(),
        number,
        author_id: "id-north".into(),
        author_name: "north".into(),
        agent_name: Some("north".into()),
        title: "boats".into(),
        created_at: "2026-01-03T08:00:00Z".into(),
        duration_ms: 1_000,
        width: 1920,
        height: 1080,
        media_type: "video/mp4".into(),
        bytes: 1,
        sha256: "a".repeat(64),
        still: None,
        supersedes_id: None,
        superseded_by: None,
    })
}

/// What Core has of the conversation, and what it says to a message.
fn answers(core: &FakeCore) {
    let north = json!({"agent_id": "id-north", "name": "north", "status": "active"});
    let page = json!({
        "kind": "video",
        "artifact_id": BOATS,
        "responsible": north,
        "participants": [north],
        "total": 0,
        "unread": 0,
        "read_through": null,
        "entries": [],
        "older": null,
        "newer": null
    });
    let taken = json!({"result": "accepted", "entry": {
        "id": 11,
        "kind": "message",
        "created_at": "2026-12-24T10:00:00Z",
        "author": {"type": "owner"},
        "text": "Taken",
        "delivery": "delivered"
    }});
    core.route("GET", &format!("{CHAT}?limit=50"), FakeReply::ok(page));
    core.route("POST", &format!("{CHAT}/messages"), FakeReply::ok(taken));
    let none = json!({"items": [], "has_more": false});
    core.route_prefix("GET", "/api/videos?", FakeReply::ok(none));
}

/// A pane of Videos with version 7 of a video open. No file is given, so no page is
/// made.
struct Desk {
    harness: BoundViewHarness,
    videos: Entity<Videos>,
    files: Vec<HeldReply>,
}

impl Desk {
    fn new(label: &str, cx: &mut TestAppContext) -> Self {
        let mut harness = BoundViewHarness::open_section(label, Section::Videos, answers, cx);
        let videos = harness.update(|pane, window, cx| {
            window.activate_window();
            let videos = pane.videos(window, cx).unwrap();
            // The same on every system.
            videos.update(cx, |videos, _| videos.lacks = None);
            videos
        });
        let mut desk = Self {
            harness,
            videos,
            files: Vec::new(),
        };
        desk.resize(1400.);
        desk.open(7, 1);
        desk
    }

    fn resize(&mut self, width: f32) {
        self.harness
            .visual
            .simulate_resize(size(px(width), px(700.)));
        // The panel knows the pane's new width only in the frame after it was measured.
        for _ in 0..3 {
            self.harness
                .visual
                .update(|window, cx| window.simulate_next_frame(cx));
            self.harness.draw();
        }
    }

    /// Open that version, and wait until it can be asked about.
    fn open(&mut self, id: u64, number: u64) {
        let file = format!("/api/videos/{BOATS}/revisions/{id}/file");
        let none = FakeReply::ok(json!({}));
        let file = self.harness.core.enqueue_held("HEAD", &file, none);
        self.files.push(file);
        self.update(|videos, window, cx| {
            videos.open(record(BOATS, id, number), true, window, cx);
        });
        let chat = self.chat().unwrap();
        self.harness
            .wait_until(|_, cx| chat.read(cx).stored_for_test().0 == Some(true));
        self.harness.draw();
    }

    fn update<R>(
        &mut self,
        update: impl FnOnce(&mut Videos, &mut Window, &mut Context<Videos>) -> R,
    ) -> R {
        let videos = self.videos.clone();
        self.harness
            .update(|_, window, cx| videos.update(cx, |videos, cx| update(videos, window, cx)))
    }

    fn keys(&mut self, keys: &str) {
        self.harness.visual.simulate_keystrokes(keys);
        self.harness.draw();
    }

    fn chat(&mut self) -> Option<Entity<Conversation>> {
        self.update(|videos, _, _| videos.chat().cloned())
    }

    /// Whether a video is open, its conversation is open, and that has the keyboard.
    fn stands(&mut self) -> [bool; 3] {
        self.update(|videos, window, cx| {
            [
                videos.open.is_some(),
                videos.is_chatting(cx),
                videos.is_in_chat(window, cx),
            ]
        })
    }

    fn written(&mut self) -> String {
        let chat = self.chat().unwrap();
        self.update(|_, _, cx| chat.read(cx).draft(cx).to_owned())
    }

    /// The version that a message sent now names.
    fn ask(&mut self, text: &str) -> (String, String) {
        let since = self.harness.core.requests().len();
        let chat = self.chat().unwrap();
        self.update(|_, _, cx| chat.update(cx, |chat, cx| chat.submit_draft(text, cx)));
        let path = format!("{CHAT}/messages");
        let sent = self.harness.drive_until_request(since, "POST", &path);
        let sent = sent.json();
        assert_eq!(sent["text"], text);
        self.harness
            .wait_until(|_, cx| !chat.read(cx).unfinished(cx));
        let named = |field: &str| sent["anchor"][field].as_str().unwrap().to_owned();
        (named("revision_id"), named("label"))
    }
}

#[gpui::test]
fn a_message_about_a_video_names_the_version_that_is_open(cx: &mut TestAppContext) {
    let mut desk = Desk::new("video-chat-version", cx);
    assert_eq!(desk.stands(), [true, false, false]);
    desk.harness.click(PILL);
    assert_eq!(desk.stands(), [true, true, true]);
    assert_eq!(desk.ask("It jumps"), ("7".into(), "rev 1".into()));

    let chat = desk.chat();
    desk.open(9, 2);
    assert_eq!(desk.chat(), chat, "one conversation for all versions");
    assert_eq!(desk.ask("Better"), ("9".into(), "rev 2".into()));
    drop((chat, desk.videos));
    desk.harness.finish();
}

#[gpui::test]
fn c_opens_the_chat_about_a_video_and_is_a_letter_in_it(cx: &mut TestAppContext) {
    let mut desk = Desk::new("video-chat-keys", cx);
    desk.keys("c");
    assert_eq!(desk.stands(), [true, true, true]);
    desk.keys("c");
    assert_eq!(desk.written(), "c");
    // Escape closes the conversation first, then the video.
    desk.keys("escape");
    assert_eq!(desk.stands(), [true, false, false]);
    desk.keys("c");
    assert_eq!(desk.stands(), [true, true, true]);
    assert_eq!(desk.written(), "c");
    desk.keys("escape");
    desk.keys("escape");
    assert_eq!(desk.stands(), [false, false, false]);
    drop(desk.videos);
    desk.harness.finish();
}

#[gpui::test]
fn a_video_opened_again_has_its_chat_as_it_was_left(cx: &mut TestAppContext) {
    let mut desk = Desk::new("video-chat-again", cx);
    desk.keys("c");
    desk.keys("h i");
    desk.update(|videos, window, cx| videos.back(window, cx));
    desk.harness.draw();
    assert_eq!(desk.chat(), None);
    assert!(desk.harness.visual.debug_bounds(PILL).is_none());
    let since = desk.harness.core.requests().len();
    // Nobody sees it, so it reads nothing.
    desk.harness
        .visual
        .executor()
        .advance_clock(std::time::Duration::from_secs(60));
    desk.harness.draw();
    let read = desk.harness.core.requests().split_off(since);
    assert!(!read.iter().any(|request| request.path.starts_with(CHAT)));

    desk.open(7, 1);
    // The keyboard is the video's, as for any that the list opens.
    assert_eq!(desk.stands(), [true, true, false]);
    assert_eq!(desk.written(), "hi");
    drop(desk.videos);
    desk.harness.finish();
}

#[gpui::test]
fn a_chat_stays_when_another_pane_takes_the_player(cx: &mut TestAppContext) {
    let mut desk = Desk::new("video-chat-player", cx);
    let source = desk.update(|videos, _, _| videos.source.clone());
    let other = desk.harness.visual.add_window(|window, cx| {
        let mut videos = Videos::new(source, window, cx);
        videos.lacks = None;
        videos
    });
    let open_there = |desk: &mut Desk| {
        other
            .update(&mut desk.harness.visual, |videos, window, cx| {
                videos.open(record(KITE, 20, 1), true, window, cx)
            })
            .unwrap();
        desk.harness.draw();
    };
    desk.keys("c");
    desk.keys("h i");
    open_there(&mut desk);
    let [is_open, is_chatting, _] = desk.stands();
    assert!(is_open && is_chatting);
    assert_eq!(desk.written(), "hi");
    assert!(!desk.update(|videos, _, _| videos.plays()));

    // With the conversation closed the list is there again.
    desk.open(7, 1);
    assert!(desk.update(|videos, _, _| videos.plays()));
    desk.update(|videos, window, cx| videos.toggle_chat(window, cx));
    open_there(&mut desk);
    assert_eq!(desk.stands(), [false, false, false]);
    other
        .update(&mut desk.harness.visual, |_, window, _| {
            window.remove_window()
        })
        .unwrap();
    drop(desk.videos);
    desk.harness.finish();
}

/// The page is a view of the system's, above all that the app draws.
#[gpui::test]
fn a_chat_over_the_video_says_what_it_covers(cx: &mut TestAppContext) {
    let mut desk = Desk::new("video-chat-cover", cx);
    desk.keys("c");
    let cover = |desk: &mut Desk| desk.update(|videos, _, _| videos.asking.cover.get());
    assert_eq!(cover(&mut desk), None, "beside it");
    desk.resize(414.);
    let covered = cover(&mut desk).expect("over it");
    assert!(covered.size.width > px(400.), "{covered:?}");
    desk.keys("escape");
    assert_eq!(cover(&mut desk), None, "closed");
    drop(desk.videos);
    desk.harness.finish();
}
