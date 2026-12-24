use std::path::Path;

use gpui::{App, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value, json};

use super::super::{Delivery, OPEN_POLL, ReferenceTarget};
use super::*;
use crate::desktop::{
    drafts::DraftData,
    views::test_core::{
        FakeCore, FakeReply, TEST_TIMEOUT, close_window, drive_until_request, open_window,
        wait_until,
    },
};

const ID: &str = "019b4a10c2f07d138e5a6b7c8d9e0f11";
const WORKTREES: &str = "/api/code/worktrees";
const COMMIT: &str = "4f2c8e1b7a9d3c5e6f708192a3b4c5d6e7f80912";

fn page_path() -> String {
    format!("/api/conversations/code/{ID}?limit=50")
}

fn messages_path() -> String {
    format!("/api/conversations/code/{ID}/messages")
}

/// The conversation as Core keeps it: `agents` take part, `responsible` is asked.
fn page(responsible: Option<&str>, agents: &[&str], entries: Value) -> Value {
    let agent = |name: &str| {
        let id = format!("id-{name}");
        json!({"agent_id": id, "name": name, "status": "active"})
    };
    let nobody = json!({"agent_id": null, "name": null, "status": "unassigned"});
    let agents: Vec<Value> = agents.iter().map(|name| agent(name)).collect();
    json!({
        "kind": "code",
        "artifact_id": ID,
        "responsible": responsible.map_or(nobody, agent),
        "participants": agents,
        "total": 0,
        "unread": 0,
        "read_through": null,
        "entries": entries,
        "older": null,
        "newer": null
    })
}

fn entry(id: u64, delivery: &str) -> Value {
    json!({
        "id": id,
        "kind": "message",
        "created_at": "2026-12-24T10:00:00Z",
        "author": {"type": "owner"},
        "text": "Taken",
        "delivery": delivery
    })
}

/// A Core that keeps conversations about code, answers with `page` and takes messages.
fn core_with(label: &str, page: &Value) -> FakeCore {
    let core = FakeCore::start_listing(label, &["code_conversations_v1"]);
    core.route("PUT", WORKTREES, FakeReply::ok(json!({"worktree_id": ID})));
    core.route("GET", &page_path(), FakeReply::ok(page));
    let taken = json!({"result": "accepted", "entry": entry(11, "delivered")});
    core.route("POST", &messages_path(), FakeReply::ok(taken));
    core
}

fn place(path: &str, lines: Option<(usize, usize)>) -> Place {
    Place {
        path: path.into(),
        first_line: lines.map(|(first, _)| first),
        last_line: lines.map(|(_, last)| last),
        side: Side::Current,
        commit: Some(COMMIT.into()),
    }
}

struct Chat {
    window: WindowHandle<Conversation>,
    visual: VisualTestContext,
}

impl Chat {
    fn closed(core: &FakeCore, cx: &mut TestAppContext) -> Self {
        let connection = core.connection();
        let (window, visual) = open_window(cx, move |window, cx| {
            let common = Path::new("/home/ana/shop/.git");
            let folder = Path::new("/home/ana/shop");
            let worktree = Worktree::new(common, folder, Some("main"), "shop").unwrap();
            let (agents, visible) = (LiveAgents::default(), Rc::new(Cell::new(true)));
            let mut chat =
                Conversation::about_code(agents, connection, worktree, visible, window, cx);
            chat.set_active(true, cx);
            chat
        });
        Self { window, visual }
    }

    fn open(core: &FakeCore, cx: &mut TestAppContext) -> Self {
        let mut chat = Self::closed(core, cx);
        chat.act(|chat, window, cx| chat.open_panel(window, cx));
        chat
    }

    /// Do `act`, then all that comes of it.
    fn act<R>(
        &mut self,
        act: impl FnOnce(&mut Conversation, &mut Window, &mut Context<Conversation>) -> R,
    ) -> R {
        let done = self.window.update(&mut self.visual, act).unwrap();
        self.visual.run_until_parked();
        done
    }

    fn read<R>(&self, read: impl FnOnce(&Conversation, &App) -> R) -> R {
        self.window.read_with(&self.visual, read).unwrap()
    }

    fn wait(&mut self, ready: impl FnMut(&Conversation, &App) -> bool) {
        wait_until(&mut self.visual, self.window, TEST_TIMEOUT, ready);
    }

    /// The message box: its text and what stands above it.
    fn written(&self) -> (String, Option<String>) {
        self.read(|chat, cx| (chat.draft(cx).to_owned(), chat.anchor.clone()))
    }

    /// Send what `send` does, and what Core gets of it.
    fn sent(
        &mut self,
        core: &FakeCore,
        send: impl FnOnce(&mut Conversation, &mut Context<Conversation>),
    ) -> Value {
        let since = core.request_cursor();
        self.act(|chat, _, cx| send(chat, cx));
        let path = messages_path();
        drive_until_request(core, &mut self.visual, since, "POST", &path, TEST_TIMEOUT).json()
    }

    /// Leave a message about lines 40 to 52 waiting: it was sent while the one before
    /// it was still on its way.
    fn leave_waiting(&mut self) {
        for (text, lines) in [("First", None), ("Second", Some((40, 52)))] {
            // Not by `act`, which would let the first one arrive.
            self.window
                .update(&mut self.visual, |chat, _, cx| {
                    chat.point_at(place("src/render.rs", lines), None, cx);
                    chat.submit_draft(text, cx);
                })
                .unwrap();
        }
        self.wait(|chat, _| {
            chat.messages[0].delivery == Delivery::Stored
                && matches!(chat.messages[1].delivery, Delivery::NotSent(_))
        });
    }

    fn close(mut self) {
        self.act(|chat, _, cx| {
            chat.visible.set(false);
            chat.set_active(false, cx);
        });
        close_window(&mut self.visual, self.window);
    }

    /// Close it, and open it as an app does that was started again.
    fn restarted(self, core: &FakeCore, cx: &mut TestAppContext) -> Self {
        self.close();
        let profile = core.profile_id();
        drafts::reload_profile_for_test(profile);
        drafts::reload_profile_for_test(&drafts::code_store(profile));
        Self::open(core, cx)
    }
}

#[test]
fn a_place_is_called_by_its_file_and_its_lines() {
    assert_eq!(label(&place("render.rs", None)), "render.rs");
    let mut one = place("src/render.rs", Some((40, 40)));
    assert_eq!(label(&one), "render.rs, line 40");
    one.side = Side::Base;
    assert_eq!(label(&one), "render.rs, old line 40");
}

#[test]
fn changed_files_have_the_shortest_names_that_tell_them_apart() {
    let paths = [
        "src/render.rs",
        "tests/render.rs",
        "lib.rs",
        "a/ui/lib.rs",
        "src/my_lib.rs",
    ];
    let files = paths.map(str::to_owned);
    let (shown, others) = named(&files);
    let names = [
        "src/render.rs",
        "tests/render.rs",
        "lib.rs",
        "ui/lib.rs",
        "my_lib.rs",
    ];
    assert_eq!(shown, names.into_iter().zip(paths).collect::<Vec<_>>());
    assert_eq!(others, None);

    // One that is left out takes no name from those shown.
    let many: Vec<_> = (1..=13).map(|n| format!("{n}/{}.rs", n % 12)).collect();
    let (shown, others) = named(&many);
    let names = shown.into_iter().map(|(name, _)| name.to_owned());
    let wanted = (1..=12).map(|n| format!("{}.rs", n % 12));
    assert_eq!(names.collect::<Vec<_>>(), wanted.collect::<Vec<_>>());
    assert_eq!(others.as_deref(), Some("and 1 more"));
}

#[gpui::test]
fn the_first_question_tells_core_of_the_worktree_and_names_the_lines(cx: &mut TestAppContext) {
    let core = core_with("code-ask", &page(Some("builder"), &["builder"], json!([])));
    let mut chat = Chat::closed(&core, cx);
    chat.act(|chat, _, cx| chat.read_now(cx));
    assert!(core.requests().is_empty(), "nobody has asked anything");

    chat.act(|chat, window, cx| chat.open_panel(window, cx));
    chat.wait(|chat, _| chat.stored_live());
    let asked: Vec<String> = core.requests().into_iter().map(|got| got.path).collect();
    assert_eq!(asked[..2], [WORKTREES.to_owned(), page_path()]);

    let lines = place("src/render.rs", Some((838, 851)));
    chat.act(|chat, _, cx| chat.point_at(lines, None, cx));
    let sent = chat.sent(&core, |chat, cx| {
        chat.submit_draft("Why is the width read twice here?", cx)
    });
    let wanted = json!({
        "text": "Why is the width read twice here?",
        "recipient": null,
        "anchor": {
            "label": "render.rs, lines 838–851",
            "code": {
                "path": "src/render.rs",
                "first_line": 838,
                "last_line": 851,
                "side": "current",
                "commit": COMMIT
            }
        }
    });
    assert_eq!(sent, wanted);

    // The next one is about the answer.
    chat.wait(|chat, _| chat.messages[0].delivery == Delivery::Stored);
    let next = chat.sent(&core, |chat, cx| chat.submit_draft("And now?", cx));
    assert_eq!(next, json!({"text": "And now?", "recipient": null}));
    chat.close();
}

#[gpui::test]
fn what_is_written_before_core_answers_is_there_after_it_and_after_a_restart(
    cx: &mut TestAppContext,
) {
    let core = core_with("code-late", &page(Some("builder"), &["builder"], json!([])));
    core.enqueue("PUT", WORKTREES, FakeReply::raw(503, "{}"));
    let mut chat = Chat::open(&core, cx);
    chat.act(|chat, _, cx| {
        chat.point_at(place("src/render.rs", Some((40, 52))), None, cx);
        chat.submit_draft("Why twice?", cx);
    });
    let written = (
        "Why twice?".to_owned(),
        Some("render.rs, lines 40–52".to_owned()),
    );
    assert_eq!(chat.written(), written);
    assert!(!chat.read(|chat, cx| chat.can_send(cx)));

    // Core is back when the timer comes to ask it again.
    chat.act(|chat, _, _| chat.code.as_mut().unwrap().asked_at = None);
    chat.visual.executor().advance_clock(OPEN_POLL);
    chat.wait(|chat, cx| chat.can_send(cx));
    assert_eq!(chat.written(), written);

    let mut chat = chat.restarted(&core, cx);
    chat.wait(|chat, cx| chat.can_send(cx));
    assert_eq!(chat.written(), written);
    let sent = chat.sent(&core, |chat, cx| chat.send(cx));
    assert_eq!(sent["anchor"]["code"]["last_line"], 52);
    chat.close();
}

/// An app from before could read none of the profile's drafts with one of these.
#[gpui::test]
fn unsent_messages_about_code_lie_in_a_file_of_their_own(cx: &mut TestAppContext) {
    let core = core_with(
        "drafts-apart",
        &page(Some("builder"), &["builder"], json!([])),
    );
    let profile = core.profile_id().to_owned();
    let document = DraftKey::Discussion(DiscussionKey::Artifact {
        kind: Kind::Document,
        id: "1".into(),
    });
    let draft = DraftData::Discussion {
        text: "About the page".into(),
        revision_id: None,
        revision_label: None,
        recipient: None,
        dropped_images: Vec::new(),
        place: None,
    };
    cx.update(|cx| drafts::save_draft(&profile, &document, Some(draft), cx));

    let mut chat = Chat::open(&core, cx);
    chat.wait(|chat, _| chat.stored_live());
    chat.leave_waiting();
    chat.act(|chat, _, cx| {
        chat.point_at(place("src/lib.rs", Some((3, 3))), None, cx);
        chat.set_draft_for_test("A draft", cx);
    });
    assert_eq!(drafts::unsent_count(&profile), Some(3));

    let chat = chat.restarted(&core, cx);
    let path = drafts::profile_file_path_for_test(&profile).unwrap();
    let own = std::fs::read_to_string(path).unwrap();
    assert!(own.contains("About the page"), "{own}");
    assert!(!own.contains("code"), "{own}");
    let written = ("A draft".to_owned(), Some("lib.rs, line 3".to_owned()));
    assert_eq!(chat.written(), written);
    let waiting = chat.read(|chat, _| {
        let waiting = chat.messages.iter();
        let waiting = waiting.map(|message| (message.text.clone(), message.anchor.clone()));
        waiting.collect::<Vec<_>>()
    });
    let lines = Some("render.rs, lines 40–52".to_owned());
    assert_eq!(waiting, [("Second".to_owned(), lines)]);
    chat.close();
}

#[gpui::test]
fn the_agent_that_was_chosen_gets_it_though_another_became_responsible(cx: &mut TestAppContext) {
    let mut open = page(None, &["before", "builder", "writer"], json!([]));
    // Another one had the name before.
    open["participants"][0]["name"] = json!("writer");
    open["participants"][0]["status"] = json!("retired");
    let core = core_with("code-chosen", &open);
    let mut chat = Chat::open(&core, cx);
    chat.wait(|chat, _| chat.stored_live());
    let named = |chat: &Chat| chat.read(|chat, _| chat.agent());
    assert_eq!(named(&chat), "Choose who to ask");
    chat.act(|chat, _, cx| chat.set_draft_for_test("Why?", cx));
    chat.act(|chat, _, cx| chat.choose("writer", cx));

    let settled = page(Some("builder"), &["builder", "writer"], json!([]));
    core.route("GET", &page_path(), FakeReply::ok(settled));
    core.enqueue("PUT", WORKTREES, FakeReply::raw(503, "{}"));
    let mut chat = chat.restarted(&core, cx);
    assert_eq!(named(&chat), "", "its ID says nothing to a person");
    chat.act(|chat, _, cx| chat.retry_refresh(cx));
    chat.wait(|chat, _| chat.stored_live());
    assert_eq!(named(&chat), "writer");
    let sent = chat.sent(&core, |chat, cx| chat.send(cx));
    assert_eq!(sent["recipient"], "id-writer");

    // Gone, it is not replaced by the one who is responsible.
    chat.wait(|chat, _| chat.messages[0].delivery == Delivery::Stored);
    let gone = page(Some("builder"), &["builder"], json!([]));
    core.route("GET", &page_path(), FakeReply::ok(gone));
    chat.act(|chat, _, cx| {
        chat.set_draft_for_test("And this?", cx);
        chat.refresh(cx);
    });
    chat.wait(|chat, _| chat.agent() == "Choose who to ask");
    assert!(!chat.read(|chat, cx| chat.can_send(cx)));
    chat.close();
}

#[gpui::test]
fn a_message_to_who_is_responsible_stays_theirs_when_another_is_chosen(cx: &mut TestAppContext) {
    let both = page(Some("builder"), &["builder", "writer"], json!([]));
    let core = core_with("code-theirs", &both);
    let mut chat = Chat::open(&core, cx);
    chat.wait(|chat, _| chat.stored_live());
    chat.leave_waiting();
    chat.act(|chat, _, cx| chat.choose("writer", cx));
    let sent = chat.sent(&core, |chat, cx| chat.retry(1, cx));
    assert_eq!(sent["text"], "Second");
    assert_eq!(sent["recipient"], Value::Null);
    chat.close();
}

/// Each way back into the message box, of a message with lines and of one without a
/// place, while the person is at another file.
#[gpui::test]
fn a_message_taken_back_to_edit_points_where_it_did(cx: &mut TestAppContext) {
    for way in ["waiting", "refused", "uncertain"] {
        for lines in [Some((40, 52)), None] {
            let label = format!("code-edit-{way}-{}", lines.is_some());
            let core = core_with(&label, &page(Some("builder"), &["builder"], json!([])));
            let mut chat = Chat::open(&core, cx);
            chat.wait(|chat, _| chat.stored_live());
            match way {
                "refused" => {
                    let why = json!({"result": "refused", "error": "too_long", "message": "Long."});
                    core.enqueue("POST", &messages_path(), FakeReply::json(422, why));
                }
                "uncertain" => {
                    core.enqueue("POST", &messages_path(), FakeReply::raw(500, "{}"));
                }
                // Still on its way, it holds back the one after it.
                _ => {
                    let (window, visual) = (chat.window, &mut chat.visual);
                    window
                        .update(visual, |chat, _, cx| chat.submit_draft("First", cx))
                        .unwrap();
                }
            }
            chat.act(|chat, _, cx| {
                if lines.is_some() {
                    chat.point_at(place("src/render.rs", lines), None, cx);
                }
                chat.submit_draft("Why?", cx);
            });
            chat.wait(|chat, _| {
                chat.messages.last().is_some_and(|message| {
                    matches!(
                        message.delivery,
                        Delivery::NotSent(_) | Delivery::Unconfirmed(_)
                    )
                })
            });

            chat.act(|chat, window, cx| {
                chat.point_at(place("src/lib.rs", None), None, cx);
                let last = chat.messages.len() - 1;
                if way == "uncertain" {
                    chat.edit_uncertain(last, window, cx);
                } else {
                    chat.edit(last, window, cx);
                }
            });
            chat.wait(|chat, cx| chat.draft(cx) == "Why?");
            let place = lines.map(|_| "render.rs, lines 40–52".to_owned());
            let written = ("Why?".to_owned(), place);
            assert_eq!(chat.written(), written, "{way}");
            let chat = chat.restarted(&core, cx);
            assert_eq!(chat.written(), written, "{way}, after a restart");
            chat.close();
        }
    }
}

#[gpui::test]
fn nothing_goes_out_without_an_id_or_where_the_folder_is_gone(cx: &mut TestAppContext) {
    let lost = page(Some("builder"), &["builder"], json!([entry(5, "failed")]));
    let core = core_with("code-held", &lost);
    let posts = || {
        let requests = core.requests();
        let sends = |path: &str| path.ends_with("/messages") || path.ends_with("/redeliver");
        requests.iter().filter(|got| sends(&got.path)).count()
    };
    let mut chat = Chat::open(&core, cx);
    chat.wait(|chat, _| chat.stored_live());
    chat.leave_waiting();
    let before = posts();

    chat.act(|chat, _, cx| {
        chat.set_gone(true, cx);
        chat.set_draft_for_test("More", cx);
    });
    chat.act(|chat, _, cx| {
        chat.send(cx);
        chat.retry(1, cx);
        chat.redeliver(5, cx);
    });
    assert_eq!(posts(), before);
    assert_eq!(chat.read(|chat, _| chat.code_note()), Some(GONE));

    core.enqueue("PUT", WORKTREES, FakeReply::raw(503, "{}"));
    let mut chat = chat.restarted(&core, cx);
    chat.act(|chat, _, cx| {
        chat.send(cx);
        chat.retry(0, cx);
    });
    assert_eq!(posts(), before);
    let reason = |chat: &Chat| chat.read(|chat, _| chat.messages[0].delivery.clone());
    let kept = Delivery::NotSent(drafts::WAITING_NOT_SENT_REASON.into());
    assert_eq!(reason(&chat), kept);

    // It has its ID and waits for the first read when the folder goes.
    core.enqueue("GET", &page_path(), FakeReply::raw(503, "{}"));
    chat.act(|chat, _, cx| chat.retry_refresh(cx));
    chat.act(|chat, _, cx| {
        chat.retry(0, cx);
        assert_eq!(chat.messages[0].delivery, Delivery::Sending);
        chat.set_gone(true, cx);
    });
    chat.wait(|chat, _| chat.stored_live());
    assert_eq!(reason(&chat), Delivery::NotSent(GONE.into()));
    assert_eq!(posts(), before);

    // Back again, it goes out as it was written.
    let sent = chat.sent(&core, |chat, cx| {
        chat.set_gone(false, cx);
        chat.retry(0, cx);
    });
    assert_eq!(sent["text"], "Second");
    assert_eq!(sent["anchor"]["code"]["first_line"], 40);
    chat.close();
}

/// Core can have heard it also where no answer came, and may not take it back at once.
#[gpui::test]
fn a_worktree_that_is_back_is_told_of_again_before_anything_is_sent(cx: &mut TestAppContext) {
    for (status, is_refused) in [(200, false), (503, false), (200, true)] {
        let label = format!("code-back-{status}-{is_refused}");
        let core = core_with(&label, &page(Some("builder"), &["builder"], json!([])));
        let removal = format!("{WORKTREES}/{ID}");
        core.route("DELETE", &removal, FakeReply::raw(status, "{}"));
        let mut chat = Chat::open(&core, cx);
        chat.wait(|chat, _| chat.stored_live());
        let since = core.request_cursor();
        let mut wanted = vec!["DELETE", "PUT"];
        if is_refused {
            core.enqueue("PUT", WORKTREES, FakeReply::raw(503, "{}"));
            wanted.push("PUT");
        }
        chat.act(|chat, _, cx| {
            chat.set_draft_for_test("Why?", cx);
            assert!(chat.can_send(cx));
            assert!(chat.tell_removed(cx));
            // Before Core has answered.
            chat.set_gone(false, cx);
            assert!(!chat.can_send(cx));
        });
        if is_refused {
            chat.wait(|chat, _| !chat.code.as_ref().unwrap().asking);
            assert!(!chat.read(|chat, cx| chat.can_send(cx)));
            chat.act(|chat, _, cx| chat.retry_refresh(cx));
        }
        chat.wait(|chat, cx| chat.can_send(cx));
        let asked = core.requests().split_off(since).into_iter();
        let told = asked.filter(|got| got.path.starts_with(WORKTREES));
        let told: Vec<_> = told.map(|got| got.method).collect();
        assert_eq!(told, wanted, "{status}");
        chat.close();
    }
}

#[gpui::test]
fn it_says_why_nobody_can_be_asked_and_keeps_the_text(cx: &mut TestAppContext) {
    let nobody = page(None, &[], json!([]));
    for (core, why) in [
        (FakeCore::start("code-too-old"), TOO_OLD),
        (core_with("code-nobody", &nobody), NOBODY),
    ] {
        let mut chat = Chat::open(&core, cx);
        chat.wait(|chat, _| chat.code_note().is_some());
        chat.act(|chat, _, cx| chat.submit_draft("Why?", cx));
        assert_eq!(chat.read(|chat, _| chat.code_note()), Some(why));
        assert!(!chat.read(|chat, cx| chat.can_send(cx)), "{why}");
        assert_eq!(chat.written().0, "Why?");
        let is_asked = core.requests().iter().any(|got| got.path == WORKTREES);
        assert_eq!(is_asked, why == NOBODY);
        chat.close();
    }
}

// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn lines_in_a_file_that_is_not_saved_are_offered_with_save(cx: &mut TestAppContext) {
    let core = core_with(
        "code-unsaved",
        &page(Some("builder"), &["builder"], json!([])),
    );
    let mut chat = Chat::open(&core, cx);
    chat.wait(|chat, _| chat.stored_live());
    let saves = Rc::new(Cell::new(0));
    let heard = Rc::clone(&saves);
    let _listening = chat.act(|_, _, cx| {
        let this = cx.entity();
        cx.subscribe(&this, move |_, _, event, _| {
            if matches!(event, ConversationEvent::Save) {
                heard.set(heard.get() + 1);
            }
        })
    });
    let file = place("src/render.rs", None);
    chat.act(|chat, _, cx| chat.point_at(file, Some((40, 52)), cx));
    crate::desktop::views::test_core::draw_window(&mut chat.visual);
    let save = chat.visual.debug_bounds("conversation-save").expect("Save");
    let none = gpui::Modifiers::none();
    chat.visual.simulate_click(save.center(), none);
    assert_eq!(saves.get(), 1);

    let lines = place("src/render.rs", Some((41, 53)));
    let is_offered = chat.act(|chat, _, cx| {
        chat.point_at(lines, None, cx);
        chat.save_offer(cx).is_some()
    });
    assert!(!is_offered);
    chat.close();
}

/// Only for code is somebody named besides the one who is responsible.
#[gpui::test]
fn a_message_about_a_document_goes_out_as_before(cx: &mut TestAppContext) {
    let core = FakeCore::start("document-as-before");
    let path = "/api/conversations/document/7";
    let page = page(Some("builder"), &["builder", "writer"], json!([]));
    core.route("GET", &format!("{path}?limit=50"), FakeReply::ok(page));
    let messages = format!("{path}/messages");
    let taken = json!({"result": "accepted", "entry": entry(11, "delivered")});
    core.route("POST", &messages, FakeReply::ok(taken));
    let target = ReferenceTarget {
        connection: core.connection(),
        kind: Kind::Document,
        id: "7".into(),
    };
    let (window, visual) = open_window(cx, move |window, cx| {
        let visible = Rc::new(Cell::new(true));
        let mut chat = Conversation::about_reference(target, visible, window, cx);
        chat.set_active(true, cx);
        chat
    });
    let mut chat = Chat { window, visual };
    chat.wait(|chat, _| chat.stored_live());
    let since = core.request_cursor();
    chat.act(|chat, _, cx| {
        chat.recipient = Some("writer".into());
        chat.submit_draft("Good", cx);
    });
    let sent = drive_until_request(
        &core,
        &mut chat.visual,
        since,
        "POST",
        &messages,
        TEST_TIMEOUT,
    );
    let wanted = json!({"text": "Good", "recipient": null, "anchor": {"label": "document 7"}});
    assert_eq!(sent.json(), wanted);
    chat.close();
}
