use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use agent_interface_code::place;
use gpui::{Entity, TestAppContext, VisualTestContext, WindowHandle, px, size};

use super::*;
use crate::desktop::views::{
    code::{surface::SurfaceEvent, test_support::*, *},
    test_core,
};

/// A worktree that is open in a pane, with `a.rs` chosen, which has changed.
/// The test says what its watch tells.
struct Pane {
    _dir: tempfile::TempDir,
    common: PathBuf,
    top: PathBuf,
    repos: Entity<Repositories>,
    window: WindowHandle<Code>,
    visual: VisualTestContext,
    visible: Rc<Cell<bool>>,
    /// How many reads of the changes the pane has begun.
    reads: Arc<AtomicUsize>,
    /// What holds the next ones, in their order.
    gates: Arc<Mutex<VecDeque<Arc<TestGate>>>>,
}

/// A hundred lines, some of them changed.
fn lines(changed: &[usize]) -> String {
    let line = |n| match changed.contains(&n) {
        true => format!("changed {n}\n"),
        false => format!("line {n}\n"),
    };
    (0..100).map(line).collect()
}

impl Pane {
    fn new(cx: &mut TestAppContext) -> Self {
        let mut pane = Self::closed(cx);
        pane.open(cx);
        pane
    }

    /// Everything is read, and nothing open yet.
    fn closed(cx: &mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("followed");
        init_repo(&top, "initial");
        for name in ["a.rs", "b.rs"] {
            fs::write(top.join(name), lines(&[])).unwrap();
        }
        fixtures::git(&top, &["add", "-A"]);
        fixtures::git(&top, &["commit", "-qm", "files"]);
        fs::write(top.join("a.rs"), lines(&[90])).unwrap();
        let top = top.canonicalize().unwrap();
        let common = place::find(&top).unwrap().common;

        let (repos, _) = new_test_repos("p-followed", BTreeMap::new(), cx);
        wait_for(cx, &repos, |repos| repos.known_loaded);
        repos.update(cx, |repos, cx| {
            repos.pane_shown(1, vec![top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |repos| !repos.scanning && repos.scanned_once);

        let visible = Rc::new(Cell::new(true));
        let reads = Arc::new(AtomicUsize::new(0));
        let gates = Arc::new(Mutex::new(VecDeque::<Arc<TestGate>>::new()));
        let (window, visual) = test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), visible.clone(), window, cx);
            let (reads, gates) = (Arc::clone(&reads), Arc::clone(&gates));
            code.read_gate = Some(Arc::new(move |_| {
                reads.fetch_add(1, Ordering::SeqCst);
                let gate = gates.lock().unwrap().pop_front();
                if let Some(gate) = gate {
                    gate.pause();
                }
            }));
            code.set_shown(true, cx);
            code
        });
        visual.simulate_resize(size(px(1000.0), px(320.0)));
        Self {
            _dir: dir,
            common,
            top,
            repos,
            window,
            visual,
            visible,
            reads,
            gates,
        }
    }

    fn open(&mut self, cx: &mut TestAppContext) {
        let (common, top) = (self.common.clone(), self.top.clone());
        self.code(|code, cx| {
            code.open_worktree(common, top, cx);
            if !code.watches {
                code.open.as_mut().unwrap().watched.by_hand = Some(ByHand {
                    complete: true,
                    active: true,
                });
            }
        });
        self.settle(cx);
        assert_eq!(self.text(), Some(lines(&[90])));
    }

    fn code<R>(&mut self, act: impl FnOnce(&mut Code, &mut Context<Code>) -> R) -> R {
        let done = self
            .window
            .update(&mut self.visual, |code, _, cx| act(code, cx));
        done.unwrap()
    }

    fn by_hand(&mut self, act: impl FnOnce(&mut ByHand)) {
        self.code(|code, _| {
            let open = code.open.as_mut().unwrap();
            act(open.watched.by_hand.as_mut().unwrap());
        });
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.top.join(name), text).unwrap();
    }

    /// The watch names these files, which have just changed.
    fn tell(&mut self, names: &[&str]) {
        let touched = Touched {
            paths: names.iter().map(PathBuf::from).collect(),
            ..Touched::default()
        };
        let token = self.code(|code, _| code.open.as_ref().unwrap().watched.token);
        self.tell_for(token, touched);
    }

    fn tell_for(&mut self, token: u64, touched: Touched) {
        let at = Instant::now();
        self.code(|code, _| {
            let told = OpenEvent::Touched { token, touched, at };
            assert!(code.open_tx.unbounded_send(told).is_ok());
        });
        self.visual.run_until_parked();
    }

    /// Hold the next read that has none yet.
    fn hold(&self) -> Arc<TestGate> {
        let gate = TestGate::new();
        self.gates.lock().unwrap().push_back(Arc::clone(&gate));
        gate
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    /// The last good read of the changes is older than what counts as fresh.
    fn grow_old(&mut self) {
        let (common, top) = (self.common.clone(), self.top.clone());
        self.repos.update(&mut self.visual, |repos, _| {
            let state = repos.repos.get_mut(&common).unwrap();
            let long_ago = Instant::now() - WORKTREE_FRESH - Duration::from_secs(1);
            state.worktree_read_at.insert(top, long_ago);
        });
    }

    fn show_again(&mut self, cx: &mut TestAppContext) {
        self.visible.set(true);
        self.code(|code, cx| code.wake(cx));
        self.settle(cx);
    }

    /// Wait until everything there is to read is read and drawn.
    fn settle(&mut self, cx: &mut TestAppContext) {
        wait_code_cx(cx, &self.window, |code, cx| {
            let open = code.open.as_ref().unwrap();
            open.is_idle() && !open.watched.turn.is_behind() && code.file.read(cx).is_idle()
        });
        test_core::draw_window(&mut self.visual);
    }

    fn text(&mut self) -> Option<String> {
        self.code(|code, cx| code.file.read(cx).text())
    }

    /// What stands in place of the text.
    fn words(&mut self) -> Option<String> {
        self.code(|code, cx| code.file.read(cx).message().map(str::to_owned))
    }

    fn view(&mut self) -> gpui::EntityId {
        self.code(|code, cx| code.file.read(cx).surface().unwrap().entity_id())
    }

    /// The files in the column under Changed, with the lines added.
    fn changed(&mut self) -> Vec<(String, Option<u64>)> {
        self.code(|code, _| {
            let read = code.open.as_ref().unwrap().read.as_ref().unwrap();
            let rows = read.rows.iter();
            rows.map(|row| (row.path.clone(), row.added)).collect()
        })
    }
}

#[gpui::test]
fn an_open_file_and_its_counts_follow_what_is_written(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.code(|code, cx| {
        code.set_files_mode(FilesMode::AllFiles, cx);
        code.file.update(cx, |file, cx| file.go_to_line(40, cx));
    });
    pane.settle(cx);
    let view = pane.view();
    assert_eq!(pane.changed(), [("a.rs".to_owned(), Some(1))]);

    let text = "new\n".repeat(3) + &lines(&[90]);
    pane.write("a.rs", &text);
    pane.tell(&["a.rs"]);
    pane.settle(cx);
    assert_eq!(pane.text(), Some(text));
    assert_eq!(pane.view(), view);
    let line = pane.code(|code, cx| code.file.read(cx).position(cx));
    assert_eq!(line, 43, "the line that was at the top still is");
    assert_eq!(pane.changed(), [("a.rs".to_owned(), Some(4))]);
    assert_eq!(pane.reads(), 1);
}

#[gpui::test]
fn the_first_change_of_a_file_comes_with_its_marks(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.code(|code, cx| {
        code.set_files_mode(FilesMode::AllFiles, cx);
        code.select_file("b.rs".to_owned(), cx);
    });
    pane.settle(cx);
    let view = pane.view();
    let marks = Rc::new(Cell::new(0));
    pane.code(|code, cx| {
        let marks = Rc::clone(&marks);
        let surface = code.file.read(cx).surface().unwrap().clone();
        cx.subscribe(&surface, move |_, _, event: &SurfaceEvent, _| {
            if let SurfaceEvent::Moved { of, .. } = event {
                marks.set(*of);
            }
        })
        .detach();
    });

    let gate = pane.hold();
    pane.write("b.rs", &lines(&[2]));
    pane.tell(&["b.rs"]);
    gate.wait_entered(cx);
    wait_code_cx(cx, &pane.window, |code, cx| code.file.read(cx).is_idle());
    let before = Some(lines(&[]));
    assert_eq!(pane.text(), before, "nobody knows yet what changed in it");
    gate.release();
    pane.settle(cx);
    assert_eq!(pane.text(), Some(lines(&[2])));
    assert_eq!((pane.view(), marks.get()), (view, 1));
}

#[gpui::test]
fn what_is_written_during_a_read_asks_for_exactly_one_more(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let gate = pane.hold();
    pane.tell(&["a.rs"]);
    gate.wait_entered(cx);
    for name in ["c.rs", "d.rs", "e.rs"] {
        pane.write(name, "new\n");
        pane.tell(&[name]);
    }
    assert_eq!(pane.reads(), 1, "it goes to its end");
    gate.release();
    pane.settle(cx);
    assert_eq!(pane.reads(), 2);
    let names: Vec<_> = pane.changed().into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["a.rs", "c.rs", "d.rs", "e.rs"]);
}

/// The read was begun before the commit, and its repository looked at.
#[gpui::test]
fn a_commit_during_a_read_is_not_missed(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let gate = pane.hold();
    pane.tell(&["a.rs"]);
    gate.wait_entered(cx);
    fixtures::git(&pane.top, &["commit", "-qam", "second"]);
    let token = pane.code(|code, _| code.open.as_ref().unwrap().watched.token);
    let touched = Touched {
        git: true,
        ..Touched::default()
    };
    pane.tell_for(token, touched);
    gate.release();
    pane.settle(cx);
    assert!(pane.changed().is_empty());
    assert_eq!(pane.reads(), 2);
}

#[gpui::test]
fn a_hidden_pane_reads_nothing_and_catches_up_when_it_is_shown(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.visible.set(false);
    pane.write("a.rs", &lines(&[90, 91]));
    pane.tell(&["a.rs"]);
    pane.write("c.rs", "new\n");
    pane.tell(&["c.rs"]);
    pane.by_hand(|hand| assert!(!hand.active, "it pauses"));
    assert_eq!((pane.reads(), pane.text()), (0, Some(lines(&[90]))));

    pane.show_again(cx);
    pane.by_hand(|hand| assert!(hand.active));
    assert_eq!((pane.reads(), pane.text()), (1, Some(lines(&[90, 91]))));
    let changed = [("a.rs".to_owned(), Some(2)), ("c.rs".to_owned(), Some(1))];
    assert_eq!(pane.changed(), changed);

    // Another pane has read them before this one is shown.
    pane.visible.set(false);
    pane.tell(&["a.rs"]);
    let (common, top) = (pane.common.clone(), pane.top.clone());
    pane.repos.update(cx, |repos, _| {
        let state = repos.repos.get_mut(&common).unwrap();
        state.worktree_read_at.insert(top, Instant::now());
    });
    pane.show_again(cx);
    assert_eq!(pane.reads(), 1);
}

#[gpui::test]
fn old_changes_are_read_again_only_where_not_every_change_is_told(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.grow_old();
    pane.show_again(cx);
    assert_eq!(pane.reads(), 0);

    pane.by_hand(|hand| hand.complete = false);
    pane.show_again(cx);
    assert_eq!(pane.reads(), 1);
}

const FAILED: &str = "Git failed to read changes";

#[gpui::test]
fn a_read_that_fails_while_files_are_written_shows_it_only_the_second_time(
    cx: &mut TestAppContext,
) {
    let mut pane = Pane::new(cx);
    let view = pane.view();
    let index = pane.common.join("index");
    let good = fs::read(&index).unwrap();
    let gates = [pane.hold(), pane.hold(), pane.hold()];
    pane.tell(&["a.rs"]);
    gates[0].wait_entered(cx);
    fs::write(&index, "broken").unwrap();
    pane.tell(&["a.rs"]);
    gates[0].release();

    gates[1].wait_entered(cx);
    assert_eq!((pane.words(), pane.view()), (None, view));
    pane.tell(&["a.rs"]);
    gates[1].release();

    gates[2].wait_entered(cx);
    assert_eq!(pane.words().as_deref(), Some(FAILED));
    fs::write(&index, good).unwrap();
    gates[2].release();
    pane.settle(cx);
    assert_eq!((pane.words(), pane.text()), (None, Some(lines(&[90]))));
    assert_eq!(pane.reads(), 3);
}

#[gpui::test]
fn a_read_that_fails_in_a_hidden_pane_is_tried_again_and_not_told(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let view = pane.view();
    let index = pane.common.join("index");
    let good = fs::read(&index).unwrap();
    let gate = pane.hold();
    pane.tell(&["a.rs"]);
    gate.wait_entered(cx);
    fs::write(&index, "broken").unwrap();
    pane.visible.set(false);
    pane.tell(&["a.rs"]);
    gate.release();
    wait_code(cx, &pane.window, |code| {
        code.open.as_ref().unwrap().is_idle()
    });
    // Another pane on this worktree would show it.
    pane.repos.read_with(cx, |repos, _| {
        assert_eq!(repos.worktree_error(&pane.common, &pane.top), None);
    });

    fs::write(&index, good).unwrap();
    pane.show_again(cx);
    assert_eq!((pane.words(), pane.view()), (None, view));
    assert_eq!(pane.reads(), 2);
}

#[gpui::test]
fn a_good_read_of_another_pane_parts_two_failures(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let view = pane.view();
    let index = pane.common.join("index");
    let good = fs::read(&index).unwrap();
    let gates = [pane.hold(), pane.hold(), pane.hold()];
    // Hidden, so that it does not try again by itself.
    pane.tell(&["a.rs"]);
    gates[0].wait_entered(cx);
    fs::write(&index, "broken").unwrap();
    pane.tell(&["a.rs"]);
    pane.visible.set(false);
    gates[0].release();
    wait_code(cx, &pane.window, |code| {
        code.open.as_ref().unwrap().is_idle()
    });
    fs::write(&index, &good).unwrap();
    let (common, top) = (pane.common.clone(), pane.top.clone());
    pane.repos.update(cx, |repos, _| {
        let seq = repos.next_read_seq();
        let state = &repos.repos[&common];
        let repo = state.repo.clone().unwrap();
        let changes = state.changes[&top].changes.clone();
        let read = Arc::new(WorktreeRead::from_changes(changes));
        let at = Instant::now();
        let taken = repos.apply_worktree_changes(None, seq, &common, top, repo, read, at);
        assert!(taken);
    });
    pane.show_again(cx);
    assert_eq!(pane.reads(), 1, "the other one has seen it");

    pane.tell(&["a.rs"]);
    gates[1].wait_entered(cx);
    fs::write(&index, "broken").unwrap();
    pane.tell(&["a.rs"]);
    gates[1].release();
    gates[2].wait_entered(cx);
    assert_eq!((pane.words(), pane.view()), (None, view));
    fs::write(&index, good).unwrap();
    gates[2].release();
    pane.settle(cx);
    assert_eq!((pane.words(), pane.reads()), (None, 3));
}

#[gpui::test]
fn a_failure_on_screen_is_tried_once_more_when_the_pane_is_shown(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let index = pane.common.join("index");
    let good = fs::read(&index).unwrap();
    fs::write(&index, "broken").unwrap();
    pane.tell(&["a.rs"]);
    pane.settle(cx);
    for reads in 1..3 {
        assert_eq!(pane.words().as_deref(), Some(FAILED));
        assert_eq!(pane.reads(), reads);
        pane.show_again(cx);
    }
    fs::write(&index, good).unwrap();
    for _ in 0..2 {
        pane.show_again(cx);
        assert_eq!((pane.words(), pane.reads()), (None, 4));
    }

    // One of the repository shows once the changes are old.
    let (common, top) = (pane.common.clone(), pane.top.clone());
    pane.repos.update(cx, |repos, _| {
        let seq = repos.next_read_seq();
        let error = "Could not read repository".to_owned();
        let taken = repos.apply_repo_error(None, seq, common, top, String::new(), error);
        assert!(taken);
    });
    pane.grow_old();
    for _ in 0..2 {
        pane.show_again(cx);
        assert_eq!((pane.words(), pane.reads()), (None, 5));
    }
}

#[gpui::test]
fn a_call_for_a_worktree_that_was_left_does_nothing(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let token = pane.code(|code, _| code.open.as_ref().unwrap().watched.token);
    pane.code(|code, cx| code.back(cx));
    pane.open(cx);
    pane.write("a.rs", &lines(&[90, 91]));
    let touched = Touched {
        all: true,
        ..Touched::default()
    };
    pane.tell_for(token, touched);
    pane.settle(cx);
    assert_eq!((pane.reads(), pane.text()), (0, Some(lines(&[90]))));
}

/// The one test with a real watch.
#[cfg(target_os = "linux")]
#[gpui::test]
fn a_file_written_by_another_program_shows_by_itself(cx: &mut TestAppContext) {
    let mut pane = Pane::closed(cx);
    pane.code(|code, _| code.watches = true);
    pane.open(cx);
    // The first call has everything read. Only what comes after it shows that
    // the watch told of the write.
    let reads = Arc::clone(&pane.reads);
    wait_code(cx, &pane.window, |_| reads.load(Ordering::SeqCst) == 1);
    pane.settle(cx);
    pane.write("a.rs", &lines(&[3, 90]));
    let text = Some(lines(&[3, 90]));
    wait_code_cx(cx, &pane.window, |code, cx| {
        code.file.read(cx).text() == text
    });
    pane.settle(cx);
    assert_eq!(pane.changed(), [("a.rs".to_owned(), Some(2))]);
}
