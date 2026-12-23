use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(super) use agent_interface_code::git::{self, fixtures};
use agent_interface_code::place;
use gpui::Entity;

use super::*;

pub(super) fn init_repo(dir: &std::path::Path, subject: &str) {
    fs::create_dir_all(dir).unwrap();
    fixtures::git(dir, &["init", "-q", "-b", "main"]);
    fs::write(dir.join("README.md"), "# Fixture\n").unwrap();
    fixtures::git(dir, &["add", "-A"]);
    fixtures::git(dir, &["commit", "-qm", subject]);
}

/// Synchronizes a background worker thread with a GPUI test thread while
/// keeping the test executor running (so channels/subscriptions that launch
/// the worker never deadlock) and bounding every wait by a deadline.
pub(super) struct TestGate {
    entered: AtomicBool,
    release: Mutex<bool>,
    cvar: Condvar,
}

impl TestGate {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            entered: AtomicBool::new(false),
            release: Mutex::new(false),
            cvar: Condvar::new(),
        })
    }

    pub(super) fn pause(&self) {
        self.entered.store(true, Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut go = self.release.lock().unwrap_or_else(|p| p.into_inner());
        while !*go {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                panic!("TestGate::pause timed out waiting for release");
            };
            let (guard, _) = self
                .cvar
                .wait_timeout(go, rem)
                .unwrap_or_else(|p| p.into_inner());
            go = guard;
        }
    }

    pub(super) fn wait_entered(&self, cx: &mut gpui::TestAppContext) {
        let start = Instant::now();
        while !self.entered.load(Ordering::Acquire) {
            cx.run_until_parked();
            if self.entered.load(Ordering::Acquire) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "timed out waiting for worker to enter TestGate"
            );
            cx.executor().advance_clock(NOTIFY_EVERY);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub(super) fn release(&self) {
        *self.release.lock().unwrap_or_else(|p| p.into_inner()) = true;
        self.cvar.notify_all();
    }
}

pub(super) fn wait_for(
    cx: &mut gpui::TestAppContext,
    entity: &Entity<Repositories>,
    mut cond: impl FnMut(&Repositories) -> bool,
) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if entity.read_with(cx, |repos, _| cond(repos)) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "timed out waiting for Repositories condition"
        );
        cx.executor().advance_clock(NOTIFY_EVERY);
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(super) fn new_test_repos(
    origin: &str,
    initial_known: KnownMap,
    cx: &mut gpui::TestAppContext,
) -> (Entity<Repositories>, Arc<Mutex<KnownMap>>) {
    new_test_repos_gated(origin, initial_known, None, cx)
}

pub(super) fn new_test_repos_gated(
    origin: &str,
    initial_known: KnownMap,
    gate: Option<Arc<(Mutex<bool>, Condvar)>>,
    cx: &mut gpui::TestAppContext,
) -> (Entity<Repositories>, Arc<Mutex<KnownMap>>) {
    let store = Arc::new(Mutex::new(initial_known));
    let backend = KnownBackend::Memory {
        map: Arc::clone(&store),
        gate,
    };
    let entity = cx.new(|cx| Repositories::new(origin.into(), backend, cx));
    (entity, store)
}

pub(super) fn wait_code(
    cx: &mut gpui::TestAppContext,
    window: &gpui::WindowHandle<Code>,
    mut cond: impl FnMut(&Code) -> bool,
) {
    wait_code_cx(cx, window, |code, _| cond(code));
}

pub(super) fn wait_code_cx(
    cx: &mut gpui::TestAppContext,
    window: &gpui::WindowHandle<Code>,
    mut cond: impl FnMut(&Code, &gpui::App) -> bool,
) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if window.read_with(cx, |code, app| cond(code, app)).unwrap() {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "timed out waiting for Code condition"
        );
        cx.executor().advance_clock(NOTIFY_EVERY);
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(super) fn init_repo_with_worktrees(root: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let main_top = root.join("sample-repo");
    fs::create_dir_all(main_top.join("src")).unwrap();
    fixtures::git(&main_top, &["init", "-q", "-b", "main"]);
    fs::write(main_top.join("README.md"), "# Sample\n").unwrap();
    fs::write(main_top.join("src/shared.rs"), "pub fn shared() {}\n").unwrap();
    fs::write(main_top.join("src/only_a.rs"), "pub fn only_a() {}\n").unwrap();
    fixtures::git(&main_top, &["add", "-A"]);
    fixtures::git(&main_top, &["commit", "-qm", "initial commit"]);

    let wt_a = root.join("wt-a");
    fixtures::git(
        &main_top,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/alpha",
            wt_a.to_str().unwrap(),
        ],
    );
    fs::write(
        wt_a.join("src/shared.rs"),
        "pub fn shared() { let a = 1; }\n",
    )
    .unwrap();
    fs::write(
        wt_a.join("src/only_a.rs"),
        "pub fn only_a() { let a = 2; }\n",
    )
    .unwrap();
    fixtures::git(&wt_a, &["add", "-A"]);
    fixtures::git(&wt_a, &["commit", "-qm", "alpha work"]);

    let wt_b = root.join("wt-b");
    fixtures::git(
        &main_top,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/beta",
            wt_b.to_str().unwrap(),
        ],
    );
    fs::write(
        wt_b.join("src/shared.rs"),
        "pub fn shared() { let b = 1; }\n",
    )
    .unwrap();
    fs::write(wt_b.join("src/beta_only.rs"), "pub fn beta() {}\n").unwrap();
    fixtures::git(&wt_b, &["add", "-A"]);
    fixtures::git(&wt_b, &["commit", "-qm", "beta work"]);

    let main_canon = main_top.canonicalize().unwrap();
    let wt_a_canon = wt_a.canonicalize().unwrap();
    let wt_b_canon = wt_b.canonicalize().unwrap();
    let common = place::find(&main_canon).unwrap().common;
    (common, main_canon, wt_a_canon, wt_b_canon)
}
