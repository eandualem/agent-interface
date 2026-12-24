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
use agent_interface_code::{
    known::{KnownRepository, KnownWorktree},
    place,
};
use gpui::Entity;

use super::*;
use crate::desktop::agent_status::LocalAgent;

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

pub(super) fn wait_for<T: 'static>(
    cx: &mut gpui::TestAppContext,
    entity: &Entity<T>,
    mut cond: impl FnMut(&T) -> bool,
) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if entity.read_with(cx, |value, _| cond(value)) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "timed out waiting for a condition of {}",
            std::any::type_name::<T>()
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

pub(super) struct BenchRepositories {
    pub(super) known: Vec<KnownRepository>,
    pub(super) canonical_folders: HashMap<PathBuf, Option<PathBuf>>,
    pub(super) local_agents: Vec<LocalAgent>,
}

/// Synthetic repositories with three worktrees each (two being changed) and
/// one agent per repository, shared by list and rebuild timing benchmarks.
pub(super) fn bench_repositories(count: usize) -> BenchRepositories {
    let now = now_unix_secs();
    let mut known = Vec::with_capacity(count);
    let mut canonical_folders = HashMap::with_capacity(count);
    let mut local_agents = Vec::with_capacity(count);

    for i in 0..count {
        let common = PathBuf::from(format!("/bench/workspace/repo-{i:03}/.git"));
        let main_top = PathBuf::from(format!("/bench/workspace/repo-{i:03}"));
        let wt1_top = PathBuf::from(format!("/bench/workspace/repo-{i:03}-wt-1"));
        let wt2_top = PathBuf::from(format!("/bench/workspace/repo-{i:03}-wt-2"));
        let t0 = now - (i as i64) * 60;
        let worktrees = vec![
            KnownWorktree {
                top: main_top.clone(),
                name: "main".into(),
                branch: Some("main".into()),
                head: Some("1".repeat(40)),
                committer_time: t0 - 30,
                subject: format!("commit main {i:03}"),
                is_main: true,
                is_default: true,
                last_work: t0 - 30,
                changed_files: 0,
                total_added: 0,
                total_removed: 0,
                counts_known: true,
            },
            KnownWorktree {
                top: wt1_top.clone(),
                name: format!("feat/work-{i:03}-a"),
                branch: Some(format!("feat/work-{i:03}-a")),
                head: Some("2".repeat(40)),
                committer_time: t0 - 10,
                subject: format!("commit wt1 {i:03}"),
                is_main: false,
                is_default: false,
                last_work: t0 - 10,
                changed_files: 3,
                total_added: 120,
                total_removed: 24,
                counts_known: true,
            },
            KnownWorktree {
                top: wt2_top.clone(),
                name: format!("fix/work-{i:03}-b"),
                branch: Some(format!("fix/work-{i:03}-b")),
                head: Some("3".repeat(40)),
                committer_time: t0,
                subject: format!("commit wt2 {i:03}"),
                is_main: false,
                is_default: false,
                last_work: t0,
                changed_files: 1,
                total_added: 15,
                total_removed: 2,
                counts_known: true,
            },
        ];
        known.push(KnownRepository {
            common,
            name: format!("repo-{i:03}"),
            default_branch: Some("main".into()),
            last_work: t0,
            subject: format!("commit wt2 {i:03}"),
            worktrees,
        });

        let base = match i % 3 {
            0 => &main_top,
            1 => &wt1_top,
            _ => &wt2_top,
        };
        let folder = base.join("crates/core/src/module");
        canonical_folders.insert(folder.clone(), Some(folder.clone()));
        local_agents.push(LocalAgent {
            name: format!("agent-{i:03}"),
            folder,
            working: i.is_multiple_of(2),
            swarm: false,
        });
    }

    BenchRepositories {
        known,
        canonical_folders,
        local_agents,
    }
}

pub(super) fn print_timing(name: &str, details: &str, samples_ms: &mut [f64]) {
    samples_ms.sort_by(f64::total_cmp);
    let n = samples_ms.len();
    println!(
        "{name} {details} runs={n} min_ms={:.3} median_ms={:.3} p95_ms={:.3} max_ms={:.3}",
        samples_ms[0],
        samples_ms[n / 2],
        samples_ms[n * 95 / 100],
        *samples_ms.last().unwrap(),
    );
}
