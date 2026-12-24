//! Somebody asks about code in a pane of a profile whose Core keeps conversations.

use std::path::{Path, PathBuf};

use agent_interface_code::place;
use agent_interface_roster::{Snapshot, conversations::code::Place};
use gpui::{EntityInputHandler as _, MouseButton, TestAppContext, point, px, size};
use serde_json::{Value, json};

use super::*;
use crate::desktop::{
    tests::draws,
    views::{
        Section,
        code::{
            file::Step,
            surface::Surface,
            test_support::{fixtures, wait_for},
        },
        conversation::ReadCover,
        test_core::{BoundViewHarness, FakeCore, FakeReply},
    },
};

const ID: &str = "019b4a10c2f07d138e5a6b7c8d9e0f11";
const WORKTREES: &str = "/api/code/worktrees";
const CONVERSATIONS: &str = "/api/conversations/code/";
const PILL: &str = "conversation-open";

/// The conversation with the agent `builder` as Core keeps it.
fn page(entries: Value) -> Value {
    let builder = json!({"agent_id": "id-builder", "name": "builder", "status": "active"});
    json!({
        "kind": "code",
        "artifact_id": ID,
        "responsible": builder,
        "participants": [builder],
        "total": 0,
        "unread": 0,
        "read_through": null,
        "entries": entries,
        "older": null,
        "newer": null
    })
}

/// A Core on which `builder` is asked about code.
fn core(label: &str) -> FakeCore {
    let core = FakeCore::start_listing(label, &["code_conversations_v1"]);
    let taken = json!({"result": "accepted", "entry": {
        "id": 11,
        "kind": "message",
        "created_at": "2026-12-24T10:00:00Z",
        "author": {"type": "owner"},
        "text": "Taken",
        "delivery": "delivered"
    }});
    let registered = json!({"worktree_id": ID});
    core.route("PUT", WORKTREES, FakeReply::ok(registered));
    let read = format!("{CONVERSATIONS}{ID}?limit=50");
    core.route("GET", &read, FakeReply::ok(page(json!([]))));
    let send = format!("{CONVERSATIONS}{ID}/messages");
    core.route("POST", &send, FakeReply::ok(taken));
    core
}

/// A pane with the branch `topic` of a repository open, and beside it the branch
/// `other`. `topic` has made `a.rs` of `old.rs`, without its fifth line, and `b.rs` is
/// new there.
struct Desk {
    _dir: tempfile::TempDir,
    common: PathBuf,
    top: PathBuf,
    other: PathBuf,
    /// The commits that `topic` is at and that it came from.
    head: String,
    base: String,
    code: Entity<Code>,
    harness: BoundViewHarness,
}

impl Desk {
    fn new(core: FakeCore, cx: &mut TestAppContext) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("shop");
        std::fs::create_dir(&top).unwrap();
        let git = |args: &[&str]| fixtures::git(&top, args);
        let lines: Vec<_> = (1..=12).map(|n| format!("let l{n} = {n};\n")).collect();
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(top.join("old.rs"), lines.concat()).unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-qm", "first"]);
        let base = git(&["rev-parse", "HEAD"]);
        let other = dir.path().join("other");
        let beside = other.to_str().unwrap();
        git(&["worktree", "add", "-q", "-b", "other", beside]);
        git(&["checkout", "-q", "-b", "topic"]);
        git(&["mv", "old.rs", "a.rs"]);
        let left = [&lines[..4], &lines[5..]].concat();
        std::fs::write(top.join("a.rs"), left.concat()).unwrap();
        git(&["commit", "-qam", "second"]);
        let head = git(&["rev-parse", "HEAD"]);
        std::fs::write(top.join("b.rs"), "let b = 0;\n").unwrap();
        let [top, other] = [&top, &other].map(|folder| folder.canonicalize().unwrap());
        let common = place::find(&top).unwrap().common;

        let mut harness = BoundViewHarness::open_section_on(core, Section::Code, |_| {}, cx);
        let (code, repos) = harness.update(|pane, window, cx| {
            window.activate_window();
            let repos = pane.code_repos.clone().unwrap();
            let folders = vec![top.clone()];
            repos.update(cx, |repos, cx| {
                repos.pane_shown(pane.code_pane_id, folders, Some(Vec::new()), cx);
            });
            (pane.code.clone().unwrap(), repos)
        });
        wait_for(&mut harness.visual, &repos, |repos| {
            repos.has_worktree(&common, &top) && repos.has_worktree(&common, &other)
        });
        let mut desk = Self {
            _dir: dir,
            common,
            top,
            other,
            head,
            base,
            code,
            harness,
        };
        desk.open_worktree(&desk.top.clone());
        desk.resize(1400.0);
        desk
    }

    fn update<R>(
        &mut self,
        update: impl FnOnce(&mut Code, &mut Window, &mut Context<Code>) -> R,
    ) -> R {
        let code = self.code.clone();
        self.harness
            .update(|_, window, cx| code.update(cx, |code, cx| update(code, window, cx)))
    }

    fn open_worktree(&mut self, top: &Path) {
        let common = self.common.clone();
        self.update(|code, _, cx| code.open_worktree(common, top.to_path_buf(), cx));
        self.settle();
    }

    fn open(&mut self, path: &str) {
        self.update(|code, _, cx| code.select_file(path.to_owned(), cx));
        self.settle();
    }

    /// Wait until all that was asked for is read and drawn.
    fn settle(&mut self) {
        let visual = &mut self.harness.visual;
        wait_for(visual, &self.code, |code| {
            let open = code.open.as_ref().unwrap();
            open.is_idle() && open.tree.is_some()
        });
        let file = self.code.read_with(visual, |code, _| code.file.clone());
        wait_for(visual, &file, File::is_idle);
        self.harness.draw();
    }

    /// Each view knows its new width only in the frame after it was measured.
    fn resize(&mut self, width: f32) {
        let visual = &mut self.harness.visual;
        visual.simulate_resize(size(px(width), px(600.0)));
        for _ in 0..3 {
            visual.update(|window, cx| window.simulate_next_frame(cx));
            visual.run_until_parked();
        }
        self.settle();
    }

    /// Press keys with the keyboard in the file.
    fn keys_in_file(&mut self, keys: &str) {
        self.update(|code, window, cx| code.focus_file(window, cx));
        self.keys(keys);
    }

    fn keys(&mut self, keys: &str) {
        self.harness.visual.simulate_keystrokes(keys);
        self.harness.draw();
    }

    fn ask(&mut self) {
        self.keys_in_file("secondary-l");
    }

    fn surface(&mut self) -> Entity<Surface> {
        self.update(|code, _, cx| code.file.read(cx).surface().unwrap().clone())
    }

    fn select(&mut self, lines: (usize, usize), are_old: bool) {
        let surface = self.surface();
        self.update(|_, _, cx| {
            surface.update(cx, |surface, cx| surface.select_lines(lines, are_old, cx));
        });
    }

    fn type_a_letter(&mut self) {
        let has_caret = self.update(|code, _, cx| code.file.read(cx).has_caret(cx));
        self.keys_in_file(if has_caret { "x" } else { "enter x" });
    }

    fn chat(&mut self) -> Option<Entity<Conversation>> {
        self.update(|code, _, _| code.chat().cloned())
    }

    fn write(&mut self, text: &str) {
        let chat = self.chat().unwrap();
        self.update(|_, _, cx| chat.update(cx, |chat, cx| chat.set_draft_for_test(text, cx)));
    }

    /// How often the chat was drawn.
    fn draws(&mut self) -> usize {
        draws(self.chat().unwrap().entity_id())
    }

    /// The same once nothing is still to come that draws it.
    fn draws_at_rest(&mut self) -> usize {
        let chat = self.chat().unwrap();
        self.harness.wait_until(|pane, cx| {
            let is_read = chat.read(cx).stored_for_test().0 == Some(true);
            is_read && pane.agents.observed_seq() > 0
        });
        // The first of them may be the one that the agents' news draws it in.
        for _ in 0..2 {
            self.harness.draw();
        }
        self.draws()
    }

    /// The agent answers, and the chat reads that. The pane may be hidden by then.
    fn answer(&mut self, is_hidden: bool) {
        let entry = json!({
            "id": 12,
            "kind": "message",
            "created_at": "2026-12-24T10:01:00Z",
            "author": {"type": "agent", "agent_id": "id-builder", "name": "builder"},
            "text": "So that it is read once."
        });
        let read = format!("{CONVERSATIONS}{ID}?limit=50");
        let reply = FakeReply::ok(page(json!([entry])));
        self.harness.core.route("GET", &read, reply);
        let chat = self.chat().unwrap();
        self.harness.update(|pane, _, cx| {
            chat.update(cx, |chat, cx| chat.read_now(cx));
            if is_hidden {
                pane.set_visible(false, false, cx);
            }
        });
        let has_answer = |chat: &Conversation| !chat.stored_for_test().1.is_empty();
        self.harness.wait_until(|_, cx| has_answer(chat.read(cx)));
    }

    /// What the next message points at, and whether lines of it are offered.
    fn points_at(&mut self) -> (Place, bool) {
        let chat = self.chat().unwrap();
        self.update(|_, _, cx| {
            let (place, is_offered) = chat.read(cx).points_at().unwrap();
            (place.clone(), is_offered)
        })
    }

    fn is_open(&mut self) -> bool {
        let chat = self.chat();
        self.update(|_, _, cx| chat.is_some_and(|chat| chat.read(cx).panel_is_open()))
    }

    fn is_in_file(&mut self) -> bool {
        self.update(|code, window, cx| code.is_in_file(window, cx))
    }

    fn is_there(&mut self, part: &'static str) -> bool {
        self.harness.visual.debug_bounds(part).is_some()
    }

    /// What Core was asked about code since then.
    fn asked(&self, since: usize) -> Vec<String> {
        let requests = self.harness.core.requests().split_off(since);
        let paths = requests.into_iter().map(|request| request.path);
        paths
            .filter(|path| path.starts_with(WORKTREES) || path.starts_with(CONVERSATIONS))
            .collect()
    }

    /// Lines of `a.rs`, or all of it.
    fn place(&self, lines: Option<(usize, usize)>) -> Place {
        Place {
            path: "a.rs".into(),
            first_line: lines.map(|(first, _)| first),
            last_line: lines.map(|(_, last)| last),
            side: Side::Current,
            commit: Some(self.head.clone()),
        }
    }

    /// The line that was taken out.
    fn old_line(&self) -> Place {
        Place {
            path: "old.rs".into(),
            side: Side::Base,
            commit: Some(self.base.clone()),
            ..self.place(Some((5, 5)))
        }
    }

    fn close(self) {
        drop(self.code);
        self.harness.finish();
    }
}

#[gpui::test]
fn lines_and_a_key_ask_about_them_and_core_hears_nothing_before(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-lines"), cx);
    let (top, other) = (desk.top.clone(), desk.other.clone());
    desk.open("b.rs");
    desk.open_worktree(&other);
    desk.open_worktree(&top);
    desk.open("a.rs");
    assert!(desk.is_there(PILL));
    assert_eq!(desk.asked(0), Vec::<String>::new());

    desk.select((3, 5), false);
    desk.ask();
    let told = desk.harness.drive_until_request(0, "PUT", WORKTREES).json();
    let wanted = json!({
        "machine_id": "machine-ask-lines",
        "common_dir": desk.common.to_str().unwrap(),
        "path": top.to_str().unwrap(),
        "branch": "topic",
        "name": "shop · topic"
    });
    assert_eq!(told, wanted);
    assert!(desk.update(|code, window, cx| code.is_in_chat(window, cx)));

    let chat = desk.chat().unwrap();
    desk.harness
        .wait_until(|_, cx| chat.read(cx).stored_for_test().0 == Some(true));
    desk.update(|_, _, cx| chat.update(cx, |chat, cx| chat.submit_draft("Why?", cx)));
    let send = format!("{CONVERSATIONS}{ID}/messages");
    let sent = desk.harness.drive_until_request(0, "POST", &send).json();
    let place = json!({
        "path": "a.rs", "first_line": 3, "last_line": 5, "side": "current", "commit": desk.head
    });
    let wanted = json!({
        "text": "Why?",
        "recipient": Value::Null,
        "anchor": {"label": "a.rs, lines 3–5", "code": place}
    });
    assert_eq!(sent, wanted);

    // Where they asked from, the same lines come back.
    desk.keys("secondary-l");
    assert_eq!(desk.points_at(), (desk.place(Some((3, 5))), false));
    drop(chat);
    desk.close();
}

#[gpui::test]
fn it_is_about_what_is_on_the_screen(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-screen"), cx);
    desk.ask();
    assert_eq!(desk.points_at(), (desk.place(None), false));
    desk.select((5, 5), true);
    desk.ask();
    assert_eq!(desk.points_at(), (desk.old_line(), false));

    desk.select((3, 4), false);
    desk.update(|code, _, cx| {
        code.file
            .update(cx, |file, _| file.by_hand = Some(Vec::new()));
        code.select_file("b.rs".into(), cx);
    });
    desk.ask();
    let wanted = desk.place(Some((3, 4)));
    assert_eq!(
        desk.points_at(),
        (wanted, false),
        "b.rs is still being read"
    );
    desk.close();
}

#[gpui::test]
fn lines_of_a_text_that_is_not_saved_wait_for_the_save(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-unsaved"), cx);
    desk.type_a_letter();
    desk.select((5, 5), true);
    desk.ask();
    assert_eq!(
        desk.points_at(),
        (desk.old_line(), false),
        "typing moves none"
    );

    desk.select((3, 4), false);
    desk.ask();
    assert_eq!(desk.points_at(), (desk.place(None), true));
    desk.harness.click("conversation-save");
    let (chat, saved) = (desk.chat().unwrap(), desk.place(Some((3, 4))));
    desk.harness
        .wait_until(|_, cx| chat.read(cx).points_at() == Some((&saved, false)));

    // They can be others once it is typed in, and that is not asked for again.
    desk.settle();
    desk.type_a_letter();
    assert_eq!(desk.points_at(), (desk.place(None), false));

    desk.select((1, 2), false);
    desk.ask();
    assert_eq!(desk.points_at(), (desk.place(None), true));
    desk.open("b.rs");
    let nothing = "nobody can save it from here";
    assert_eq!(desk.points_at(), (desk.place(None), false), "{nothing}");
    drop(chat);
    desk.close();
}

#[gpui::test]
fn what_was_written_stays_about_its_lines_until_others_are_chosen(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-written"), cx);
    desk.select((3, 5), false);
    desk.ask();
    desk.write("Why?");
    desk.keys("escape");
    assert!(!desk.is_open());
    assert!(desk.is_in_file());

    desk.open("b.rs");
    let written = (desk.place(Some((3, 5))), false);
    desk.harness.click(PILL);
    assert!(desk.is_open());
    assert_eq!(desk.points_at(), written);
    desk.harness.click(PILL);
    assert!(!desk.is_open());
    desk.ask();
    assert_eq!(desk.points_at(), written);

    desk.ask();
    assert_eq!(desk.points_at().0.path, "b.rs", "asked for with it open");
    let chat = desk.chat().unwrap();
    let text = desk.update(|_, _, cx| chat.read(cx).draft(cx).to_owned());
    assert_eq!(text, "Why?");
    // Without a text the pill takes what is there.
    desk.write("");
    desk.keys("escape");
    desk.open("a.rs");
    desk.harness.click(PILL);
    assert_eq!(desk.points_at(), (desk.place(None), false));
    drop(chat);
    desk.close();
}

#[gpui::test]
fn where_nobody_can_be_asked_there_is_neither_pill_nor_key(cx: &mut TestAppContext) {
    for is_gone in [false, true] {
        let core = match is_gone {
            true => core("ask-gone"),
            false => FakeCore::start("ask-old-core"),
        };
        let mut desk = Desk::new(core, cx);
        desk.update(|code, _, cx| {
            code.open.as_mut().unwrap().worktree_gone = is_gone;
            cx.notify();
        });
        desk.harness.draw();
        assert!(!desk.is_there(PILL), "gone: {is_gone}");
        desk.ask();
        assert!(desk.chat().is_none(), "gone: {is_gone}");
        desk.close();
    }
}

#[gpui::test]
fn the_chat_is_beside_the_code_or_over_it_and_the_bar_keeps_its_room(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-widths"), cx);
    desk.ask();
    // The pane, the chat, the code, and whether the column and the repository's name
    // are there.
    for (pane, chat, code, has_column, has_title) in [
        (1400.0, 474.0, 670.0, true, true),
        (900.0, 474.0, 426.0, false, true),
        (700.0, 358.0, 342.0, false, false),
        (480.0, 480.0, 480.0, false, false),
    ] {
        desk.resize(pane);
        let mut width = |part| desk.harness.visual.debug_bounds(part).unwrap().size.width;
        assert_eq!(width("conversation-panel"), px(chat), "{pane}");
        assert_eq!(width("code-file-area"), px(code), "{pane}");
        assert_eq!(desk.is_there("code-files-column"), has_column, "{pane}");
        assert_eq!(desk.is_there("reader-title"), has_title, "{pane}");
    }
    desk.close();
}

#[gpui::test]
fn the_chat_beside_the_code_is_as_wide_as_its_edge_is_dragged(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-drag"), cx);
    desk.ask();
    desk.draws_at_rest();
    let visual = &mut desk.harness.visual;
    let edge = visual.debug_bounds("conversation-resize").unwrap().center();
    let to = edge + point(px(60.0), px(0.0));
    visual.simulate_mouse_down(edge, MouseButton::Left, Modifiers::none());
    visual.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    visual.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    desk.resize(1400.0);
    let mut width = |part| desk.harness.visual.debug_bounds(part).unwrap().size.width;
    assert_eq!(width("conversation-panel"), px(414.0));
    assert_eq!(width("code-file-area"), px(730.0));
    desk.close();
}

#[gpui::test]
fn only_what_changes_in_the_chat_draws_it_beside_the_code(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-kept"), cx);
    desk.ask();
    desk.type_a_letter();
    let before = desk.draws_at_rest();
    desk.harness.visual.simulate_keystrokes("y");
    assert_eq!(desk.draws(), before, "a letter in the code");
    desk.update(|_, _, cx| cx.notify());
    assert_eq!(desk.draws(), before, "the bar and the files");
    desk.answer(false);
    assert!(desk.draws() > before);
    desk.close();
}

#[gpui::test]
fn the_chat_beside_the_code_hears_that_its_agent_works(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-works"), cx);
    desk.ask();
    let before = desk.draws_at_rest();
    let busy = json!([{"name": "builder", "online": true, "state": "busy"}]);
    let agents = FakeReply::ok(json!({"items": busy, "agents": busy}));
    desk.harness.core.route("GET", "/api/agents", agents);
    desk.harness
        .wait_until(|pane, _| pane.agents.get("builder").state.working());
    assert!(desk.draws() > before);
    desk.close();
}

#[gpui::test]
fn the_chat_is_not_kept_before_it_was_drawn_with_news_of_the_agents(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-twice"), cx);
    desk.ask();
    desk.draws_at_rest();
    let is_kept = |desk: &mut Desk| {
        desk.update(|code, window, cx| {
            let chat = code.chat().unwrap().read(cx);
            code.kept_at(chat, window, cx).is_some()
        })
    };
    assert!(is_kept(&mut desk));
    let mut busy = Snapshot::default();
    busy.states.insert("builder".into(), "busy".into());
    assert!(desk.harness.read(|pane, _| pane.agents.update(busy)));
    assert!(!is_kept(&mut desk));
    assert!(!is_kept(&mut desk), "a frame can be laid out twice");
    desk.close();
}

#[gpui::test]
fn an_answer_that_came_while_the_pane_was_hidden_is_drawn_as_it_shows(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-hidden"), cx);
    desk.ask();
    let before = desk.draws_at_rest();
    desk.answer(true);
    assert_eq!(desk.draws(), before);
    desk.harness.update(|pane, _, cx| {
        pane.set_visible(true, false, cx);
        pane.wake(cx);
    });
    assert!(desk.draws() > before);
    desk.close();
}

#[gpui::test]
fn an_answer_that_came_under_settings_is_read_once_they_are_closed(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-covered"), cx);
    let cover = |desk: &mut Desk, is_covered: bool| {
        desk.update(|_, window, cx| {
            let window = window.window_handle().window_id();
            ReadCover::set(window, is_covered, None, None, cx);
            cx.notify();
        });
    };
    desk.ask();
    desk.draws_at_rest();
    cover(&mut desk, true);
    desk.answer(false);
    desk.harness.draw();
    let read = format!("{CONVERSATIONS}{ID}/read");
    assert!(!desk.asked(0).contains(&read));
    cover(&mut desk, false);
    let marked = desk.harness.drive_until_request(0, "POST", &read).json();
    assert_eq!(marked, json!({"read_through": 12}));
    desk.close();
}

#[gpui::test]
fn a_chat_over_the_code_closes_for_what_is_done_there(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-over"), cx);
    desk.resize(480.0);
    let presses: [fn(&mut Desk); 2] = [
        |desk| desk.harness.click("code-files-button"),
        |desk| desk.update(|code, window, cx| code.step(Step::Next, window, cx)),
    ];
    for press in presses {
        desk.ask();
        assert!(desk.is_open());
        press(&mut desk);
        assert!(!desk.is_open());
        assert!(desk.is_in_file());
    }
    desk.close();
}

#[gpui::test]
fn a_chat_that_comes_to_lie_over_the_code_takes_the_keys(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-narrower"), cx);
    let before: [fn(&mut Desk); 2] = [
        |desk| {
            desk.type_a_letter();
            assert!(desk.is_in_file());
        },
        // The files column gives the keys to neither the file nor the chat.
        |desk| desk.harness.click("code-files-all"),
    ];
    for before in before {
        desk.resize(1400.0);
        desk.ask();
        desk.write("");
        before(&mut desk);
        assert!(desk.is_open());
        desk.resize(480.0);
        desk.keys("y");
        let chat = desk.chat().unwrap();
        let text = desk.update(|_, _, cx| chat.read(cx).draft(cx).to_owned());
        assert_eq!(text, "y");
        drop(chat);
        desk.keys("escape");
        assert!(!desk.is_open());
        assert!(desk.update(|code, _, _| code.open.is_some()));
    }
    desk.close();
}

#[gpui::test]
fn escape_closes_the_chat_after_a_click_on_what_it_says(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-escape"), cx);
    desk.ask();
    desk.harness.click("conversation-header");
    desk.keys("escape");
    assert!(!desk.is_open());
    assert!(desk.is_in_file());
    desk.close();
}

#[gpui::test]
fn each_worktree_has_its_own_and_only_the_open_one_reads(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-worktrees"), cx);
    desk.ask();
    let chat = desk.chat().unwrap();
    desk.harness
        .wait_until(|_, cx| chat.read(cx).stored_for_test().0 == Some(true));
    desk.write("Why?");

    let (top, other) = (desk.top.clone(), desk.other.clone());
    desk.open_worktree(&other);
    assert!(desk.chat().is_none());
    assert!(!desk.is_there("conversation-panel"));
    let is_kept = |pane: &crate::desktop::views::ViewPane, cx: &App| {
        pane.unfinished(cx) && pane.has_unfinished_work(cx)
    };
    assert!(desk.harness.read(is_kept));
    let since = desk.harness.core.request_cursor();
    desk.update(|_, _, cx| chat.update(cx, |chat, cx| chat.read_now(cx)));
    desk.harness.visual.run_until_parked();
    assert_eq!(desk.asked(since), Vec::<String>::new());

    desk.open_worktree(&top);
    assert_eq!(desk.chat().as_ref(), Some(&chat));
    assert!(desk.is_there("conversation-panel"));
    drop(chat);
    desk.close();
}

#[gpui::test]
fn the_key_is_not_taken_from_another_pane_or_an_input_method(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-keys"), cx);
    desk.update(|_, window, cx| {
        let elsewhere = cx.focus_handle();
        window.focus(&elsewhere, cx);
    });
    desk.keys("secondary-l");
    assert!(desk.chat().is_none(), "as for a terminal beside the code");

    desk.keys_in_file("enter");
    let surface = desk.surface();
    desk.update(|_, window, cx| {
        surface.update(cx, |surface, cx| {
            surface.replace_and_mark_text_in_range(None, "a", None, window, cx);
        });
    });
    desk.keys("secondary-l");
    assert!(desk.chat().is_none());
    drop(surface);
    desk.close();
}
