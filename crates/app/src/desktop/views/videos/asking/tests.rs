//! A person asks about the video that is open, in a pane of a profile whose Core has it.

use std::sync::Arc;

use gpui::{TestAppContext, VisualTestContext, px, size};
use serde_json::{Value, json};

use super::*;
use crate::desktop::{
    drafts,
    tests::HeldReply,
    views::{
        Section,
        conversation::ReferenceTarget,
        test_core::{BoundViewHarness, FakeCore, FakeReply},
    },
};

mod versions;

const BOATS: &str = "019b4a10c2f07d138e5a6b7c8d9e2b01";
const KITE: &str = "019b4a10c2f07d138e5a6b7c8d9e2b02";
const CHAT: &str = "/api/conversations/video/019b4a10c2f07d138e5a6b7c8d9e2b01";
const PILL: &str = "conversation-open";
const TAKE_OFF: &str = "conversation-moment-off";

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
        duration_ms: 60_000,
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

/// What a message points at that was written at `at_ms` of a version.
fn moment(revision: &str, at_ms: u64, label: &str) -> Value {
    json!({"revision_id": revision, "label": label, "video": {"at_ms": at_ms}})
}

/// What Core has of the conversation, and what it says to a message.
fn answers(core: &FakeCore, entries: &[Value]) {
    let north = json!({"agent_id": "id-north", "name": "north", "status": "active"});
    let page = json!({
        "kind": "video",
        "artifact_id": BOATS,
        "responsible": north,
        "participants": [north],
        "total": entries.len(),
        "unread": 0,
        "read_through": entries.last().map(|entry| &entry["id"]),
        "entries": entries,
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
        Self::with(label, &[], cx)
    }

    /// The same, where `entries` were said before.
    fn with(label: &str, entries: &[Value], cx: &mut TestAppContext) -> Self {
        Self::opened(label, entries, |_| (), cx)
    }

    fn opened(
        label: &str,
        entries: &[Value],
        setup: impl FnOnce(&FakeCore),
        cx: &mut TestAppContext,
    ) -> Self {
        let setup = |core: &FakeCore| {
            answers(core, entries);
            setup(core);
        };
        let mut harness = BoundViewHarness::open_section(label, Section::Videos, setup, cx);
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

    fn stand_at(&mut self, at_ms: u64) {
        self.update(|videos, _, _| videos.stand_at(at_ms));
    }

    /// Whether the message box points at a moment.
    fn has_moment(&mut self) -> bool {
        self.harness.draw();
        self.harness.visual.debug_bounds(TAKE_OFF).is_some()
    }

    /// What a message sent now points at.
    fn ask(&mut self, text: &str) -> Value {
        let since = self.harness.core.requests().len();
        let chat = self.chat().unwrap();
        self.update(|_, _, cx| chat.update(cx, |chat, cx| chat.submit_draft(text, cx)));
        let path = format!("{CHAT}/messages");
        let sent = self.harness.drive_until_request(since, "POST", &path);
        let sent = sent.json();
        assert_eq!(sent["text"], text);
        self.harness
            .wait_until(|_, cx| !chat.read(cx).unfinished(cx));
        sent["anchor"].clone()
    }
}

#[gpui::test]
fn a_message_about_a_video_names_the_version_that_is_open(cx: &mut TestAppContext) {
    let mut desk = Desk::new("video-chat-version", cx);
    assert_eq!(desk.stands(), [true, false, false]);
    desk.harness.click(PILL);
    assert_eq!(desk.stands(), [true, true, true]);
    assert_eq!(desk.ask("It jumps"), moment("7", 0, "0:00"));

    let chat = desk.chat();
    desk.open(9, 2);
    assert_eq!(desk.chat(), chat, "one conversation for all versions");
    assert_eq!(desk.ask("Better"), moment("9", 0, "0:00"));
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

    // Also while it looks for another version, which the conversation isn't about yet.
    desk.open(7, 1);
    let read = format!("/api/videos/{BOATS}/revisions?limit=1&before_id=10");
    let none = FakeReply::ok(json!({"items": [], "has_more": false}));
    let read = desk.harness.core.enqueue_held("GET", &read, none);
    desk.files.push(read);
    desk.update(|videos, window, cx| videos.show_version(BOATS, 9, None, window, cx));
    open_there(&mut desk);
    let left = desk.update(|videos, _, _| videos.record().map(|record| record.id));
    assert_eq!(left, Some(7));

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

#[gpui::test]
fn a_message_points_at_the_moment_at_which_it_was_begun(cx: &mut TestAppContext) {
    let mut desk = Desk::new("video-chat-moment", cx);
    desk.keys("c");
    desk.stand_at(4_000);
    assert!(!desk.has_moment(), "nothing is written");
    desk.keys("h");
    desk.keys("backspace");
    assert!(!desk.has_moment(), "nothing is written any more");

    desk.stand_at(9_200);
    desk.keys("h");
    assert!(desk.has_moment());
    // It plays on while they write.
    desk.stand_at(20_000);
    desk.keys("i");
    assert_eq!(desk.ask("hi"), moment("7", 9_200, "0:09"));
    assert!(!desk.has_moment(), "it was sent");
    assert_eq!(desk.ask("And here"), moment("7", 20_000, "0:20"));
    drop(desk.videos);
    desk.harness.finish();
}

/// Spaces alone are nothing written: what follows them is about what is on screen then.
#[gpui::test]
fn spaces_alone_begin_no_message_and_keep_no_moment(cx: &mut TestAppContext) {
    let mut desk = Desk::new("video-chat-spaces", cx);
    desk.keys("c");
    desk.stand_at(9_200);
    desk.keys("h space");
    desk.keys("home delete");
    assert_eq!(desk.written(), " ");
    assert!(!desk.has_moment(), "nothing is written any more");
    desk.stand_at(20_000);
    desk.keys("h");
    assert!(desk.has_moment());
    assert_eq!(desk.ask("here"), moment("7", 20_000, "0:20"));
    drop(desk.videos);
    desk.harness.finish();
}

#[gpui::test]
fn a_moment_taken_off_stays_off(cx: &mut TestAppContext) {
    let mut desk = Desk::new("video-chat-no-moment", cx);
    desk.keys("c");
    desk.stand_at(9_200);
    desk.keys("h");
    desk.harness.click(TAKE_OFF);
    assert!(!desk.has_moment());
    assert_eq!(desk.stands(), [true, true, true], "to write on");
    desk.keys("i");
    assert!(!desk.has_moment());
    assert_eq!(desk.written(), "hi");
    let version = json!({"revision_id": "7", "label": "rev 1"});
    assert_eq!(desk.ask("hi"), version);
    drop(desk.videos);
    desk.harness.finish();
}

#[gpui::test]
fn a_draft_keeps_its_moment_over_a_restart_and_beside_another_version(cx: &mut TestAppContext) {
    let mut desk = Desk::new("video-chat-kept-moment", cx);
    desk.keys("c");
    desk.stand_at(9_200);
    desk.keys("h i");
    // Closed, and read from the disk again as by an app that was started again.
    desk.update(|videos, window, cx| {
        videos.back(window, cx);
        videos.asking.chats = RetainedConversations::new(RETAINED_CONVERSATION_CAP);
    });
    let profile = desk.harness.core.profile_id();
    drafts::reload_profile_for_test(&drafts::store_of(profile, Kind::Video));
    desk.open(9, 2);
    assert_eq!(desk.written(), "hi");
    assert!(desk.has_moment());
    desk.stand_at(20_000);
    assert_eq!(desk.ask("hi there"), moment("7", 9_200, "0:09"));
    drop(desk.videos);
    desk.harness.finish();
}

/// An app from before the chats about videos can't read one, and would then read none of
/// the drafts that lie in the same file.
#[gpui::test]
fn what_was_sent_about_a_video_lies_apart_from_the_other_drafts(cx: &mut TestAppContext) {
    let mut desk = Desk::new("video-chat-own-file", cx);
    let profile = desk.harness.core.profile_id().to_owned();
    let page = drafts::DraftKey::Discussion(drafts::DiscussionKey::Artifact {
        kind: Kind::Document,
        id: "1".into(),
    });
    let draft = drafts::DraftData::Discussion {
        text: "About the page".into(),
        revision_id: None,
        revision_label: None,
        recipient: None,
        dropped_images: Vec::new(),
        place: None,
    };
    desk.update(|_, _, cx| drafts::save_draft(&profile, &page, Some(draft), cx));
    // It is not known whether the message arrived.
    let path = format!("{CHAT}/messages");
    let lost = FakeReply::json(500, json!({"error": "server_error"}));
    desk.harness.core.enqueue("POST", &path, lost);
    desk.keys("c");
    let chat = desk.chat().unwrap();
    let since = desk.harness.core.requests().len();
    desk.update(|_, _, cx| chat.update(cx, |chat, cx| chat.submit_draft("It jumps", cx)));
    desk.harness.drive_until_request(since, "POST", &path);

    let kept = |store: &str| {
        drafts::reload_profile_for_test(store);
        std::fs::read_to_string(drafts::profile_file_path_for_test(store).unwrap()).unwrap()
    };
    let own = kept(&drafts::store_of(&profile, Kind::Video));
    assert!(own.contains("It jumps"), "{own}");
    let others = kept(&profile);
    assert!(others.contains("About the page"), "{others}");
    assert!(!others.contains("It jumps"), "{others}");
    assert_eq!(drafts::unsent_count(&profile), Some(2));
    drop((chat, desk.videos));
    desk.harness.finish();
}

/// Interactions opens it so, where no video is there to show.
#[gpui::test]
fn a_chat_opened_from_a_link_keeps_the_drafts_moment_and_shows_none(cx: &mut TestAppContext) {
    let said = json!({
        "id": 10,
        "kind": "message",
        "created_at": "2026-12-24T09:00:00Z",
        "author": {"type": "owner"},
        "text": "It jumps",
        "delivery": "delivered",
        "anchor": moment("7", 4_000, "0:04")
    });
    let mut desk = Desk::with("video-chat-link", &[said], cx);
    desk.keys("c");
    desk.stand_at(9_200);
    desk.keys("h i");
    let connection = desk.harness.core.connection();
    let window = desk.harness.visual.add_window(|window, cx| {
        let target = ReferenceTarget {
            connection,
            kind: Kind::Video,
            id: BOATS.into(),
        };
        let visible = Rc::new(Cell::new(true));
        let mut chat = Conversation::about_reference(target, visible, window, cx);
        chat.set_active(true, cx);
        chat
    });
    let linked = window.root(&mut desk.harness.visual).unwrap();
    desk.harness
        .wait_until(|_, cx| linked.read(cx).stored_for_test().0 == Some(true));
    let mut there = VisualTestContext::from_window(window.into(), &desk.harness.visual);
    there.refresh().unwrap();
    there.run_until_parked();
    assert!(there.debug_bounds(TAKE_OFF).is_some());
    assert!(
        there.debug_bounds("conversation-reference").is_none(),
        "a button that does nothing"
    );

    linked.update(&mut there, |chat, cx| {
        chat.set_draft_for_test("hi there", cx)
    });
    there.run_until_parked();
    window
        .update(&mut there, |chat, window, cx| {
            chat.set_active(false, cx);
            window.remove_window();
        })
        .unwrap();
    drop(linked);
    desk.stand_at(20_000);
    desk.harness.draw();
    assert_eq!(desk.written(), "hi there");
    assert!(desk.has_moment());
    assert_eq!(desk.ask("hi there"), moment("7", 9_200, "0:09"));
    drop(desk.videos);
    desk.harness.finish();
}

/// Its label names the moment, not the version, which is what is left without it.
#[gpui::test]
fn a_message_taken_back_has_its_moment_and_its_version(cx: &mut TestAppContext) {
    let corrected = json!({
        "id": 10,
        "kind": "revision",
        "created_at": "2026-12-24T09:00:00Z",
        "author": {"type": "agent", "agent_id": "id-north", "name": "north"},
        "revision": {"revision_id": "9", "label": "rev 2"}
    });
    let mut desk = Desk::with("video-chat-taken-back", &[corrected], cx);
    desk.keys("c");
    desk.stand_at(9_200);
    let path = format!("{CHAT}/messages");
    // It is not known whether that one arrived.
    let lost = FakeReply::json(500, json!({"error": "server_error"}));
    desk.harness.core.enqueue("POST", &path, lost);
    let since = desk.harness.core.requests().len();
    let chat = desk.chat().unwrap();
    desk.update(|_, _, cx| chat.update(cx, |chat, cx| chat.submit_draft("hi", cx)));
    desk.harness.drive_until_request(since, "POST", &path);
    desk.open(9, 2);
    desk.stand_at(20_000);
    // It can be taken back once its answer is there and is stored.
    for _ in 0..1_000 {
        desk.update(|_, window, cx| {
            chat.update(cx, |chat, cx| chat.edit_uncertain(0, window, cx));
        });
        if desk.written() == "hi" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(desk.written(), "hi");
    assert!(desk.has_moment());
    desk.harness.click(TAKE_OFF);
    let version = json!({"revision_id": "7", "label": "rev 1"});
    assert_eq!(desk.ask("hi"), version);
    drop((chat, desk.videos));
    desk.harness.finish();
}

#[gpui::test]
fn a_press_on_a_moment_shows_it_in_its_version(cx: &mut TestAppContext) {
    let said = json!({
        "id": 10,
        "kind": "message",
        "created_at": "2026-12-24T09:00:00Z",
        "author": {"type": "owner"},
        "text": "It jumps",
        "delivery": "delivered",
        "anchor": moment("7", 9_200, "0:09")
    });
    let mut desk = Desk::with("video-chat-show", &[said], cx);
    let shows = |desk: &mut Desk| desk.update(|videos, _, _| videos.moment());
    desk.keys("c");
    desk.stand_at(20_000);
    desk.harness.click("conversation-reference");
    assert_eq!(shows(&mut desk), Some((7, 9_200)));

    // Another version is open, and something is written about it.
    desk.open(9, 2);
    desk.stand_at(3_000);
    let chat = desk.chat().unwrap();
    desk.update(|_, window, cx| chat.update(cx, |chat, cx| chat.take_keys(window, cx)));
    desk.keys("o k");
    let version = json!({"items": [&*record(BOATS, 7, 1)], "has_more": false});
    let read = format!("/api/videos/{BOATS}/revisions?limit=1&before_id=8");
    let core = &desk.harness.core;
    core.route("GET", &read, FakeReply::ok(version));
    let file = format!("/api/videos/{BOATS}/revisions/7/file");
    let file = core.enqueue_held("HEAD", &file, FakeReply::ok(json!({})));
    desk.files.push(file);
    desk.harness.click("conversation-reference");
    let videos = desk.videos.clone();
    desk.harness
        .wait_until(|_, cx| videos.read(cx).moment() == Some((7, 9_200)));
    let [is_open, is_chatting, _] = desk.stands();
    assert!(is_open && is_chatting);
    assert_eq!(desk.chat().as_ref(), Some(&chat));
    assert_eq!(desk.ask("ok"), moment("9", 3_000, "0:03"));

    // Where the conversation lies over the video it makes room.
    desk.resize(414.);
    desk.stand_at(0);
    desk.harness.click("conversation-reference");
    assert_eq!(shows(&mut desk), Some((7, 9_200)));
    assert_eq!(desk.stands(), [true, false, false]);
    drop((chat, videos, desk.videos));
    desk.harness.finish();
}
