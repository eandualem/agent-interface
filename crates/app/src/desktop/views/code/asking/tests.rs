//! Somebody asks about code in a pane of a profile whose Core keeps conversations.

use std::path::{Path, PathBuf};

use agent_interface_code::{place, repository::RepoStamp};
use agent_interface_roster::conversations::code::Place;
use gpui::{EntityInputHandler as _, TestAppContext, px, size};
use serde_json::{Value, json};

use super::*;
use crate::desktop::views::{
    Section,
    code::{
        file::Step,
        repositories::Repositories,
        surface::Surface,
        test_support::{fixtures, wait_for},
    },
    test_core::{BoundViewHarness, FakeCore, FakeReply},
};

const ID: &str = "019b4a10c2f07d138e5a6b7c8d9e0f11";
const WORKTREES: &str = "/api/code/worktrees";
const CONVERSATIONS: &str = "/api/conversations/code/";
const PILL: &str = "conversation-open";

/// The conversation with the agent `builder` as Core has it.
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

/// A Core on which that agent is asked about code.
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
    let removal = format!("{WORKTREES}/{ID}");
    core.route("DELETE", &removal, FakeReply::ok(json!({})));
    let read = format!("{CONVERSATIONS}{ID}?limit=50");
    core.route("GET", &read, FakeReply::ok(page(json!([]))));
    let send = format!("{CONVERSATIONS}{ID}/messages");
    core.route("POST", &send, FakeReply::ok(taken));
    core
}

/// A pane with the branch `topic` of a repository open, and beside it the branch
/// `other`. `topic` has made `a.rs` of `old.rs`, without its fifth line, and `b.rs` is
/// new there. Both have the two hundred lines of `long.rs` as they were.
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
        std::fs::write(top.join("long.rs"), "let long = 0;\n".repeat(200)).unwrap();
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

    /// What the key that finds text does.
    fn find_text(&mut self) -> bool {
        let is_there = self
            .harness
            .update(|pane, window, cx| pane.open_find(window, cx));
        self.harness.draw();
        is_there
    }

    fn ask(&mut self) {
        self.keys_in_file("secondary-l");
    }

    /// Open the chat, where a message about this place was sent before.
    fn ask_again(&mut self, place: &Place) {
        self.ask_after(json!({
            "id": 12,
            "kind": "message",
            "created_at": "2026-12-24T10:01:00Z",
            "author": {"type": "owner"},
            "text": "Why?",
            "delivery": "delivered",
            "anchor": {"label": "a place", "code": place}
        }));
    }

    /// Open the chat, where the agent said before that it changed these files.
    fn ask_after_changes(&mut self, files: [&str; 2]) {
        self.ask_after(json!({
            "id": 12,
            "kind": "message",
            "created_at": "2026-12-24T10:01:00Z",
            "author": {"type": "agent", "agent_id": "id-builder", "name": "builder"},
            "text": "Done.",
            "anchor": null,
            "changed_files": files
        }));
    }

    /// Open the chat, which has this message.
    fn ask_after(&mut self, message: Value) {
        let read = format!("{CONVERSATIONS}{ID}?limit=50");
        let reply = FakeReply::ok(page(json!([message])));
        self.harness.core.route("GET", &read, reply);
        self.ask();
        let chat = self.chat().unwrap();
        self.harness
            .wait_until(|_, cx| !chat.read(cx).stored_for_test().1.is_empty());
        self.harness.draw();
    }

    /// Press what stands above that message. Gives the file that is open then, and how
    /// the files are listed.
    fn go_back_there(&mut self) -> (Option<String>, FilesMode) {
        self.press("conversation-reference")
    }

    /// Press a part of the chat, and see the same.
    fn press(&mut self, part: &'static str) -> (Option<String>, FilesMode) {
        self.harness.click(part);
        self.settle();
        self.update(|code, _, _| {
            let open = code.open.as_ref().unwrap();
            (open.file.clone(), open.mode)
        })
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

    fn written(&mut self) -> String {
        let chat = self.chat().unwrap();
        self.update(|_, _, cx| chat.read(cx).draft(cx).to_owned())
    }

    /// Have the open worktree read again, also where its folder is gone.
    fn read_again(&mut self) {
        self.update(|code, _, cx| {
            let open = code.open.as_ref().unwrap();
            let (common, top) = (open.common.clone(), open.top.clone());
            code.repos.update(cx, |repos, _| {
                let state = repos.repos.get_mut(&common).unwrap();
                state.worktree_read_at.remove(&top);
            });
            code.start_read_if_stale(cx);
        });
        wait_for(&mut self.harness.visual, &self.code, |code| {
            code.open.as_ref().unwrap().is_idle()
        });
        self.harness.draw();
    }

    /// Have all repositories looked at, as when the pane is shown.
    fn scan(&mut self) {
        let (folders, repos) = (vec![self.top.clone()], self.repos());
        self.harness.update(|pane, _, cx| {
            repos.update(cx, |repos, cx| {
                repos.pane_shown(pane.code_pane_id, folders, Some(Vec::new()), cx);
            });
        });
        wait_for(&mut self.harness.visual, &repos, |repos| !repos.scanning);
        self.harness.draw();
    }

    /// Have the repository read, with this as what was found, and then once more with
    /// this `error`.
    fn find(&mut self, repo: Repository, error: Option<&str>) {
        let (repos, common, top) = (self.repos(), self.common.clone(), self.top.clone());
        self.update(|_, _, cx| {
            repos.update(cx, |repos, cx| {
                let seq = repos.next_read_seq();
                repos.apply_repo_read(None, seq, Arc::new(repo), RepoStamp::default());
                if let Some(error) = error {
                    let seq = repos.next_read_seq();
                    repos.apply_repo_error(None, seq, common, top, "shop".into(), error.into());
                }
                cx.notify();
            });
        });
        self.harness.visual.run_until_parked();
        self.harness.draw();
    }

    fn repos(&mut self) -> Entity<Repositories> {
        self.update(|code, _, _| code.repos.clone())
    }

    /// Open the chat about a worktree, and wait until it can be written to there.
    fn ask_in(&mut self, top: &Path) -> Entity<Conversation> {
        self.open_worktree(top);
        self.ask();
        let chat = self.chat().unwrap();
        self.harness
            .wait_until(|_, cx| !chat.read(cx).is_held_back());
        chat
    }

    /// How Core was told of worktrees since then.
    fn told(&self, since: usize) -> Vec<String> {
        let requests = self.harness.core.requests().split_off(since).into_iter();
        let told = requests.filter(|request| request.path.starts_with(WORKTREES));
        told.map(|request| request.method).collect()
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
    desk.keys("y");
    assert_eq!(desk.written(), "y", "the keys stay in the message box");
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

/// As after `git worktree remove`: nobody has read the repository since.
#[gpui::test]
fn nothing_is_sent_while_the_folder_is_gone_that_git_still_lists(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-removed"), cx);
    let (common, top, other) = (desk.common.clone(), desk.top.clone(), desk.other.clone());
    let away = other.with_extension("away");
    let note = |desk: &mut Desk| {
        let chat = desk.chat().unwrap();
        desk.update(|_, _, cx| chat.read(cx).code_note())
    };
    let gone = Some("This worktree's folder is gone, so nothing can be sent.");
    desk.open_worktree(&other);
    std::fs::rename(&other, &away).unwrap();
    desk.read_again();
    assert!(!desk.is_there(PILL));
    desk.ask();
    assert!(desk.chat().is_none());

    std::fs::rename(&away, &other).unwrap();
    desk.read_again();
    desk.ask();
    let chat = desk.chat().unwrap();
    desk.harness
        .wait_until(|_, cx| chat.read(cx).stored_for_test().0 == Some(true));
    drop(chat);
    desk.write("Why?");
    std::fs::rename(&other, &away).unwrap();
    desk.read_again();
    assert_eq!(note(&mut desk), gone);
    desk.ask();
    desk.keys("enter");
    assert_eq!(desk.written(), "Why?");

    desk.open_worktree(&top);
    desk.update(|code, _, cx| code.open_worktree(common, other.clone(), cx));
    assert_eq!(note(&mut desk), gone, "it is known as it is opened anew");
    desk.read_again();
    assert_eq!(note(&mut desk), gone);

    std::fs::rename(&away, &other).unwrap();
    desk.read_again();
    assert_eq!(note(&mut desk), None);
    desk.ask();
    desk.keys("enter");
    assert_eq!(desk.written(), "", "it is sent");
    desk.close();
}

#[gpui::test]
fn core_is_told_once_of_a_worktree_that_is_removed_and_again_once_it_is_back(
    cx: &mut TestAppContext,
) {
    let mut desk = Desk::new(core("ask-git-removed"), cx);
    let (top, other) = (desk.top.clone(), desk.other.clone());
    let beside = other.to_str().unwrap();
    for open in ["it", "another one", "only the list"] {
        let chat = desk.ask_in(&other);
        match open {
            "it" => {}
            "another one" => desk.open_worktree(&top),
            _ => desk.update(|code, _, cx| code.back(cx)),
        }
        let since = desk.harness.core.request_cursor();
        fixtures::git(&top, &["worktree", "remove", "--force", beside]);
        desk.scan();
        let removal = format!("{WORKTREES}/{ID}");
        desk.harness.drive_until_request(since, "DELETE", &removal);
        fixtures::git(&top, &["commit", "-q", "--allow-empty", "-m", "third"]);
        desk.scan();
        assert_eq!(desk.told(since), ["DELETE"], "open: {open}");

        fixtures::git(&top, &["worktree", "add", "-q", beside, "other"]);
        desk.scan();
        desk.open_worktree(&other);
        desk.harness
            .wait_until(|_, cx| !chat.read(cx).is_held_back());
        assert_eq!(desk.told(since), ["DELETE", "PUT"], "open: {open}");
        drop(chat);
        desk.write("Why?");
        desk.ask();
        desk.keys("enter");
        let send = format!("{CONVERSATIONS}{ID}/messages");
        desk.harness.drive_until_request(since, "POST", &send);
    }
    desk.close();
}

#[gpui::test]
fn core_is_told_of_no_worktree_that_git_can_still_have(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-unsure"), cx);
    let (common, top, other) = (desk.common.clone(), desk.top.clone(), desk.other.clone());
    let all = desk.update(|code, _, cx| {
        let state = code.repos.read(cx).repo_state(&common).unwrap();
        Repository::clone(state.repo.as_ref().unwrap())
    });
    let without = |top: &Path| {
        let mut repo = all.clone();
        repo.worktrees.retain(|worktree| worktree.top != top);
        repo
    };
    let since = desk.harness.core.request_cursor();
    desk.find(without(&other), None);
    assert_eq!(desk.told(since), [""; 0], "nobody has asked about it");
    desk.find(all.clone(), None);
    drop(desk.ask_in(&top));
    desk.find(without(&top), None);
    assert_eq!(desk.told(since), ["PUT"], "the main one cannot be removed");

    desk.find(all.clone(), None);
    drop(desk.ask_in(&other));
    let since = desk.harness.core.request_cursor();
    let mut is_away = all.clone();
    let its = is_away.worktrees.iter_mut().find(|its| its.top == other);
    its.unwrap().missing = true;
    let mut another_is = without(&other);
    let mut away = all.worktrees[0].clone();
    (away.top, away.missing) = ("/away".into(), true);
    another_is.worktrees.push(away);
    for (repo, error, why) in [
        (is_away, None, "its folder is away"),
        (another_is, None, "another folder is away"),
        (without(&other), Some("broken"), "the last read failed"),
    ] {
        desk.find(repo, error);
        assert_eq!(desk.told(since), [""; 0], "{why}");
    }

    // Where Core does not take it, it is told with the next read.
    let refused = FakeReply::raw(503, "{}");
    let removal = format!("{WORKTREES}/{ID}");
    desk.harness.core.enqueue("DELETE", &removal, refused);
    desk.find(without(&other), None);
    let repos = desk.repos();
    desk.update(|_, _, cx| repos.update(cx, |_, cx| cx.notify()));
    desk.harness.visual.run_until_parked();
    assert_eq!(desk.told(since), ["DELETE"]);
    for _ in 0..2 {
        desk.find(without(&other), None);
        assert_eq!(desk.told(since), ["DELETE", "DELETE"]);
    }
    desk.close();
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
fn a_chat_over_the_code_closes_for_what_is_done_there(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-over"), cx);
    desk.resize(480.0);
    desk.ask();
    assert!(desk.find_text());
    assert!(!desk.is_open());
    assert!(
        desk.harness
            .update(|pane, window, cx| pane.finds(window, cx))
    );
    desk.keys("escape");
    assert!(desk.is_in_file());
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
    let before: [fn(&mut Desk); 3] = [
        |desk| {
            desk.type_a_letter();
            assert!(desk.is_in_file());
        },
        // The files column gives the keys to neither the file nor the chat.
        |desk| desk.harness.click("code-files-all"),
        |desk| assert!(desk.find_text()),
    ];
    for before in before {
        desk.resize(1400.0);
        desk.ask();
        desk.write("");
        before(&mut desk);
        assert!(desk.is_open());
        desk.resize(480.0);
        desk.keys("y");
        assert_eq!(desk.written(), "y");
        desk.keys("escape");
        assert!(!desk.is_open());
        assert!(desk.update(|code, _, _| code.open.is_some()));
    }
    desk.close();
}

/// A draft is left in the chat over the code by the bar's Back, and Return in the list
/// opens the repository again: the chat is back over the code, and has the keys.
fn back_to_a_draft(label: &str, cx: &mut TestAppContext) -> Desk {
    let mut desk = Desk::new(core(label), cx);
    desk.resize(480.0);
    let top = desk.top.clone();
    let chat = desk.ask_in(&top);
    desk.harness
        .wait_until(|_, cx| chat.read(cx).stored_for_test().0 == Some(true));
    drop(chat);
    desk.write("Not yet");
    desk.harness.click("reader-back");
    assert!(desk.update(|code, _, _| code.open.is_none()));
    desk.keys("down enter");
    desk.settle();
    assert!(desk.is_open());
    assert!(desk.update(|code, window, cx| code.is_in_chat(window, cx)));
    assert_eq!(desk.written(), "Not yet");
    desk
}

#[gpui::test]
fn a_return_held_from_the_list_sends_no_draft(cx: &mut TestAppContext) {
    let mut desk = back_to_a_draft("ask-held", cx);
    let since = desk.harness.core.requests().len();
    for _ in 0..3 {
        desk.harness.visual.simulate_event(gpui::KeyDownEvent {
            keystroke: Keystroke::parse("enter").unwrap(),
            is_held: true,
            prefer_character_input: false,
        });
        desk.harness.draw();
    }
    assert_eq!(desk.written(), "Not yet");
    assert_eq!(desk.harness.posts(since), 0);
    desk.close();
}

#[gpui::test]
fn a_return_of_its_own_sends_the_draft(cx: &mut TestAppContext) {
    let mut desk = back_to_a_draft("ask-pressed", cx);
    let since = desk.harness.core.requests().len();
    desk.keys("enter");
    let send = format!("{CONVERSATIONS}{ID}/messages");
    let sent = desk.harness.drive_until_request(since, "POST", &send);
    assert_eq!(sent.json()["text"], "Not yet");
    assert_eq!(desk.written(), "");
    desk.close();
}

#[gpui::test]
fn what_stands_above_a_message_leads_there(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-back"), cx);
    desk.open("b.rs");
    desk.update(|code, _, cx| code.set_files_mode(FilesMode::AllFiles, cx));
    desk.settle();
    let old_line = desk.old_line();
    desk.ask_again(&old_line);
    // Where the line was taken out, under the name the file has now.
    let there = (Some("a.rs".to_owned()), FilesMode::Changed);
    assert_eq!(desk.go_back_there(), there);
    assert!(desk.is_open());
    assert!(desk.update(|code, window, cx| code.is_in_chat(window, cx)));

    desk.resize(480.0);
    desk.open("b.rs");
    assert!(desk.is_open());
    assert_eq!(desk.go_back_there(), there);
    assert!(!desk.is_open(), "it lay over the code");
    assert!(desk.is_in_file());
    desk.close();
}

#[gpui::test]
fn it_leads_to_the_line_also_to_an_old_one_that_is_back(cx: &mut TestAppContext) {
    // The last one was counted in another commit than the file is compared with.
    for (is_old, is_of_base, line) in [(false, false, 99), (true, true, 99), (true, false, 0)] {
        let mut desk = Desk::new(core("ask-line"), cx);
        desk.update(|code, _, cx| code.set_files_mode(FilesMode::AllFiles, cx));
        desk.open("b.rs");
        let commit = if is_of_base { &desk.base } else { &desk.head };
        let place = Place {
            path: "long.rs".into(),
            first_line: Some(100),
            last_line: Some(100),
            side: if is_old { Side::Base } else { Side::Current },
            commit: Some(commit.clone()),
        };
        desk.ask_again(&place);
        let there = (Some("long.rs".to_owned()), FilesMode::AllFiles);
        assert_eq!(desk.go_back_there(), there, "{place:?}");
        let first = desk.update(|code, _, cx| code.file.read(cx).position(cx));
        assert_eq!(first, line, "{place:?}");
        desk.close();
    }
}

#[gpui::test]
fn a_file_that_the_agent_changed_opens_at_its_first_change(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-changed"), cx);
    desk.update(|code, _, cx| code.set_files_mode(FilesMode::AllFiles, cx));
    desk.open("b.rs");
    // The second one is drawn last, and so it is the one pressed.
    desk.ask_after_changes(["a.rs", "long.rs"]);
    let there = (Some("long.rs".to_owned()), FilesMode::AllFiles);
    let first = |desk: &mut Desk| desk.update(|code, _, cx| code.file.read(cx).position(cx));
    assert_eq!(desk.press("conversation-changed"), there);
    assert_eq!(first(&mut desk), 0, "it has no change");
    assert!(desk.is_open());
    assert!(desk.update(|code, window, cx| code.is_in_chat(window, cx)));

    let mut lines = ["let long = 0;\n"; 200];
    lines[150] = "let long = 1;\n";
    std::fs::write(desk.top.join("long.rs"), lines.concat()).unwrap();
    desk.read_again();
    desk.settle();
    assert_eq!(first(&mut desk), 0, "nobody waits for a change any more");

    desk.open("b.rs");
    assert_eq!(desk.press("conversation-changed"), there);
    let line = first(&mut desk);
    assert!((120..=150).contains(&line), "{line}");

    desk.update(|code, _, cx| code.file.update(cx, |file, cx| file.go_to_line(20, cx)));
    assert_eq!(desk.press("conversation-changed"), there);
    assert_eq!(first(&mut desk), 20, "it was open");
    desk.close();
}

#[gpui::test]
fn a_changed_file_with_a_long_name_is_no_wider_than_the_chat(cx: &mut TestAppContext) {
    let mut desk = Desk::new(core("ask-long-name"), cx);
    let long = format!("src/{}.rs", "a_long_name_".repeat(12));
    desk.ask_after_changes(["a.rs", &long]);
    for pane in [1400.0, 700.0] {
        desk.resize(pane);
        let mut part = |part| desk.harness.visual.debug_bounds(part).unwrap();
        let (chip, card) = (part("conversation-changed"), part("conversation-card"));
        assert!(chip.left() >= card.left(), "{pane}");
        assert!(chip.right() <= card.right(), "{pane}");
    }
    desk.close();
}

#[test]
fn a_new_file_under_the_old_name_is_not_the_one_from_before() {
    let file = |path: &str, from: Option<&str>, status| ChangedFile {
        path: path.to_owned(),
        from: from.map(str::to_owned),
        status,
        added: None,
        removed: None,
        binary: false,
    };
    let changes = WorktreeChanges {
        base: None,
        no_common_ancestor: false,
        files: vec![
            file("a.rs", Some("old.rs"), ChangeStatus::Renamed),
            file("old.rs", None, ChangeStatus::Untracked),
        ],
        total_added: 0,
        total_removed: 0,
        last_work: 0,
    };
    let found = changed_from(&changes, "old.rs");
    assert_eq!(found, changes.files.first());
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
