//! Benchmark for `agent-interface-code` covering the four S2 budgets:
//! 1. 100 repositories scanned by 4 workers (discovery, first scan, stamp recheck)
//! 2. 50,000-file worktree tree (git ls-files + build, reveal, folder toggle, apply_changes)
//! 3. 1,000 changed files in one worktree
//! 4. 100,000 changed lines in one worktree
//!
//! Prints wall-clock timings and exact `git::spawned_count()` deltas.

use std::{
    collections::VecDeque,
    fmt::Write as _,
    fs,
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, Barrier, Mutex},
    thread,
    time::{Duration, Instant},
};

use agent_interface_code::{
    Until,
    changes::{self, ChangeStatus, ChangedFile, MergeBaseCache},
    git,
    place::{self, Place},
    repository::{self, RepoStamp, Repository},
    tree::{self, FileTree},
};

fn run_git(dir: &Path, args: &[&str]) {
    let mut cmd = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(k);
        }
    }
    let status = cmd
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Bench")
        .env("GIT_AUTHOR_EMAIL", "bench@example.invalid")
        .env("GIT_COMMITTER_NAME", "Bench")
        .env("GIT_COMMITTER_EMAIL", "bench@example.invalid")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .status()
        .expect("git failed to spawn");
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

fn until(secs: u64) -> Until {
    Until::new(Instant::now() + Duration::from_secs(secs))
}

fn bench_100_repos(root: &Path) {
    let setup_start = Instant::now();
    let repos_dir = root.join("repos-100");
    fs::create_dir_all(&repos_dir).unwrap();

    let mut folders = Vec::with_capacity(100);
    for i in 0..100 {
        let dir = repos_dir.join(format!("sample-repo-{i:03}"));
        fs::create_dir_all(dir.join("src")).unwrap();
        run_git(&dir, &["init", "-q", "-b", "main"]);
        fs::write(dir.join("README.md"), format!("# Sample {i}\n")).unwrap();
        fs::write(
            dir.join("src/lib.rs"),
            "pub fn value() -> u32 {\n    1\n}\n",
        )
        .unwrap();
        run_git(&dir, &["add", "-A"]);
        run_git(&dir, &["commit", "-qm", "initial commit"]);
        if i % 2 == 0 {
            fs::write(
                dir.join("src/lib.rs"),
                "pub fn value() -> u32 {\n    2\n}\n\npub fn extra() {}\n",
            )
            .unwrap();
            fs::write(dir.join("notes.txt"), "draft\nsecond line\n").unwrap();
        }
        folders.push(dir);
    }
    let setup_ms = setup_start.elapsed().as_secs_f64() * 1000.0;

    // Warm session-cached global excludes once, outside per-scan counts.
    let _ = git::global_excludes_file(&until(30));

    // 1a. Discovery (zero Git processes).
    let g0 = git::spawned_count();
    let t0 = Instant::now();
    let places = place::discover_repositories(&folders);
    let disc_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let disc_git = git::spawned_count() - g0;
    assert_eq!(places.len(), 100);
    assert_eq!(disc_git, 0, "discovery must start 0 git processes");

    // 1b. First scan across 4 workers from one shared queue: all 100
    //     repositories first ("list stands"), then their worktrees ("all counts in").
    let repo_queue: Arc<Mutex<VecDeque<Place>>> = Arc::new(Mutex::new(places.clone().into()));
    let wt_queue: Arc<Mutex<VecDeque<(usize, usize)>>> =
        Arc::new(Mutex::new(VecDeque::with_capacity(100)));
    let cache = Arc::new(MergeBaseCache::new());
    let repos_read: Arc<Mutex<Vec<(Place, RepoStamp, Repository)>>> =
        Arc::new(Mutex::new(Vec::with_capacity(100)));
    let total_changed = Arc::new(Mutex::new(0usize));
    let phase_barrier = Arc::new(Barrier::new(4));
    let list_stands = Arc::new(Mutex::new((0.0f64, 0u64)));

    let g1 = git::spawned_count();
    let t1 = Instant::now();
    let mut handles = Vec::with_capacity(4);
    for _ in 0..4 {
        let repo_queue = Arc::clone(&repo_queue);
        let wt_queue = Arc::clone(&wt_queue);
        let cache = Arc::clone(&cache);
        let repos_read = Arc::clone(&repos_read);
        let total_changed = Arc::clone(&total_changed);
        let phase_barrier = Arc::clone(&phase_barrier);
        let list_stands = Arc::clone(&list_stands);
        handles.push(thread::spawn(move || {
            let deadline = until(120);
            loop {
                let next = repo_queue.lock().unwrap().pop_front();
                let Some(place) = next else {
                    break;
                };
                let stamp = repository::stamp(&place);
                let repo = repository::read(&place, &deadline).expect("repo read");
                let wt_count = repo.worktrees.len();
                let repo_idx = {
                    let mut guard = repos_read.lock().unwrap();
                    let idx = guard.len();
                    guard.push((place, stamp, repo));
                    idx
                };
                let mut wq = wt_queue.lock().unwrap();
                for wt_idx in 0..wt_count {
                    wq.push_back((repo_idx, wt_idx));
                }
            }
            if phase_barrier.wait().is_leader() {
                let mut ls = list_stands.lock().unwrap();
                *ls = (
                    t1.elapsed().as_secs_f64() * 1000.0,
                    git::spawned_count() - g1,
                );
            }
            phase_barrier.wait();
            loop {
                let next = wt_queue.lock().unwrap().pop_front();
                let Some((repo_idx, wt_idx)) = next else {
                    break;
                };
                let (repo, wt) = {
                    let guard = repos_read.lock().unwrap();
                    let repo = guard[repo_idx].2.clone();
                    let wt = repo.worktrees[wt_idx].clone();
                    (repo, wt)
                };
                let ch = changes::read(&repo, &wt, Some(&cache), &deadline).expect("changes read");
                *total_changed.lock().unwrap() += ch.files.len();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let all_counts_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let all_counts_git = git::spawned_count() - g1;
    let (list_stands_ms, list_stands_git) = *list_stands.lock().unwrap();
    let counts_only_git = all_counts_git - list_stands_git;
    let results = repos_read.lock().unwrap();
    assert_eq!(results.len(), 100);
    let changed_total = *total_changed.lock().unwrap();
    assert_eq!(changed_total, 100);

    // 1c. Second opening: stamp check (0 processes), then reading worktrees again.
    let g2 = git::spawned_count();
    let t2 = Instant::now();
    let mut unchanged = 0usize;
    let mut second_wt_jobs = VecDeque::with_capacity(100);
    for (repo_idx, (place, prev_stamp, repo)) in results.iter().enumerate() {
        if repository::stamp(place) == *prev_stamp && repo.worktree_dirs_match() {
            unchanged += 1;
        }
        for wt_idx in 0..repo.worktrees.len() {
            second_wt_jobs.push_back((repo_idx, wt_idx));
        }
    }
    let stamp_ms = t2.elapsed().as_secs_f64() * 1000.0;
    let stamp_git = git::spawned_count() - g2;
    drop(results);
    assert_eq!(unchanged, 100);
    assert_eq!(
        stamp_git, 0,
        "unchanged stamp check must start 0 git processes"
    );

    let second_queue = Arc::new(Mutex::new(second_wt_jobs));
    let second_changed = Arc::new(Mutex::new(0usize));
    let g3 = git::spawned_count();
    let t3 = Instant::now();
    let mut handles2 = Vec::with_capacity(4);
    for _ in 0..4 {
        let queue = Arc::clone(&second_queue);
        let cache = Arc::clone(&cache);
        let repos_read = Arc::clone(&repos_read);
        let second_changed = Arc::clone(&second_changed);
        handles2.push(thread::spawn(move || {
            let deadline = until(120);
            loop {
                let next = queue.lock().unwrap().pop_front();
                let Some((repo_idx, wt_idx)) = next else {
                    break;
                };
                let (repo, wt) = {
                    let guard = repos_read.lock().unwrap();
                    let repo = guard[repo_idx].2.clone();
                    let wt = repo.worktrees[wt_idx].clone();
                    (repo, wt)
                };
                let ch = changes::read(&repo, &wt, Some(&cache), &deadline).expect("changes read");
                *second_changed.lock().unwrap() += ch.files.len();
            }
        }));
    }
    for h in handles2 {
        h.join().unwrap();
    }
    let reread_wt_ms = t3.elapsed().as_secs_f64() * 1000.0;
    let reread_wt_git = git::spawned_count() - g3;
    assert_eq!(*second_changed.lock().unwrap(), 100);

    println!("[100 repositories, 4 workers]");
    println!("  setup:          {setup_ms:8.2} ms");
    println!("  discovery:      {disc_ms:8.2} ms  (git spawns: {disc_git})");
    println!(
        "  list stands:    {list_stands_ms:8.2} ms  (100 repos read, git spawns: {list_stands_git})"
    );
    println!(
        "  all counts in:  {all_counts_ms:8.2} ms  (worktrees git spawns: {counts_only_git}, total: {all_counts_git}, changed: {changed_total})"
    );
    println!(
        "  stamp check:    {stamp_ms:8.2} ms  (unchanged: {unchanged}/100, git spawns: {stamp_git})"
    );
    println!(
        "  worktrees 2nd:  {reread_wt_ms:8.2} ms  (100 worktrees reread, git spawns: {reread_wt_git})"
    );
}

fn bench_50k_tree(root: &Path) {
    let setup_start = Instant::now();
    let dir = root.join("tree-50k");
    fs::create_dir_all(&dir).unwrap();
    run_git(&dir, &["init", "-q", "-b", "main"]);

    let mut synthetic_paths = Vec::with_capacity(50_000);
    for pkg in 0..50 {
        for module in 0..20 {
            let sub = dir.join(format!("pkg-{pkg:02}/mod-{module:02}"));
            fs::create_dir_all(&sub).unwrap();
            for file in 0..50 {
                let rel = format!("pkg-{pkg:02}/mod-{module:02}/file-{file:02}.rs");
                fs::write(sub.join(format!("file-{file:02}.rs")), b"").unwrap();
                synthetic_paths.push(rel);
            }
        }
    }
    run_git(&dir, &["add", "-A"]);
    run_git(&dir, &["commit", "-qm", "50k files"]);
    let setup_ms = setup_start.elapsed().as_secs_f64() * 1000.0;

    // 2a. Full tree::read (worktree_config + ls-files + FileTree::from_paths).
    let g0 = git::spawned_count();
    let t0 = Instant::now();
    let mut tree = tree::read(&dir, tree::TIMEOUT, &until(60)).expect("tree read");
    let read_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let read_git = git::spawned_count() - g0;
    assert_eq!(tree.total_files(), 50_000);

    // 2b. Pure in-memory build time from 50,000 paths.
    let t_build = Instant::now();
    let mut toggle_tree = FileTree::from_paths(synthetic_paths);
    let build_ms = t_build.elapsed().as_secs_f64() * 1000.0;

    // 2c. Reveal deep file.
    let t_rev = Instant::now();
    let row_idx = tree
        .reveal("pkg-25/mod-10/file-42.rs")
        .expect("deep path revealed");
    let reveal_us = t_rev.elapsed().as_secs_f64() * 1_000_000.0;
    assert_eq!(
        tree.visible_row(row_idx).unwrap().path,
        "pkg-25/mod-10/file-42.rs"
    );

    // 2d. 200 expand/collapse toggles across all 50 top-level directories on a
    //     fresh collapsed tree so every toggle hits a real directory row.
    let mut toggle_us = Vec::with_capacity(200);
    for round in 0..100 {
        let idx = round % 50;
        let t_open = Instant::now();
        assert!(toggle_tree.toggle_row(idx));
        toggle_us.push(t_open.elapsed().as_secs_f64() * 1_000_000.0);

        let t_close = Instant::now();
        assert!(toggle_tree.toggle_row(idx));
        toggle_us.push(t_close.elapsed().as_secs_f64() * 1_000_000.0);
    }
    toggle_us.sort_by(|a, b| a.total_cmp(b));
    let p50 = toggle_us[toggle_us.len() / 2];
    let p99 = toggle_us[(toggle_us.len() * 99) / 100];
    let max = *toggle_us.last().unwrap();

    // 2e. apply_changes with 1,000 changed files on 50,000-file tree.
    let mut mock_changes = Vec::with_capacity(1_000);
    for i in 0..1_000 {
        let pkg = i / 20;
        let module = i % 20;
        mock_changes.push(ChangedFile {
            path: format!("pkg-{pkg:02}/mod-{module:02}/file-00.rs"),
            from: None,
            status: ChangeStatus::Modified,
            added: Some(5),
            removed: Some(2),
            binary: false,
        });
    }
    let t_apply = Instant::now();
    tree.apply_changes(&mock_changes);
    let apply_us = t_apply.elapsed().as_secs_f64() * 1_000_000.0;

    println!("[50,000 files tree]");
    println!("  setup:         {setup_ms:8.2} ms");
    println!(
        "  tree::read:    {read_ms:8.2} ms  (files: {}, dirs: {}, git spawns: {read_git})",
        tree.total_files(),
        tree.total_dirs()
    );
    println!("  from_paths:    {build_ms:8.2} ms");
    println!("  reveal deep:   {reveal_us:8.1} us");
    println!("  toggle (200x): p50={p50:.1} us, p99={p99:.1} us, max={max:.1} us");
    println!("  apply_changes: {apply_us:8.1} us  (1,000 changed files)");
}

fn bench_1000_changed_files(root: &Path) {
    let setup_start = Instant::now();
    let dir = root.join("changed-1000");
    fs::create_dir_all(&dir).unwrap();
    run_git(&dir, &["init", "-q", "-b", "main"]);

    for i in 0..600 {
        fs::write(dir.join(format!("tracked-{i:04}.txt")), "line1\nline2\n").unwrap();
    }
    run_git(&dir, &["add", "-A"]);
    run_git(&dir, &["commit", "-qm", "base 600"]);

    // 400 modified, 200 deleted, 200 staged added, 200 untracked = 1,000 changed files.
    for i in 0..400 {
        fs::write(
            dir.join(format!("tracked-{i:04}.txt")),
            "line1\nline2\nadded\n",
        )
        .unwrap();
    }
    for i in 400..600 {
        fs::remove_file(dir.join(format!("tracked-{i:04}.txt"))).unwrap();
    }
    fs::create_dir_all(dir.join("staged")).unwrap();
    for i in 0..200 {
        fs::write(
            dir.join(format!("staged/f-{i:04}.txt")),
            "staged1\nstaged2\n",
        )
        .unwrap();
    }
    run_git(&dir, &["add", "staged"]);
    for i in 0..200 {
        fs::write(dir.join(format!("untracked-{i:04}.txt")), "new1\nnew2\n").unwrap();
    }
    let setup_ms = setup_start.elapsed().as_secs_f64() * 1000.0;

    let place = place::find(&dir).unwrap();
    let repo = repository::read(&place, &until(30)).unwrap();

    let g0 = git::spawned_count();
    let t0 = Instant::now();
    let ch = changes::read(&repo, &repo.worktrees[0], None, &until(60)).expect("changes read");
    let read_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let read_git = git::spawned_count() - g0;
    assert_eq!(ch.files.len(), 1_000);

    println!("[1,000 changed files]");
    println!("  setup:         {setup_ms:8.2} ms");
    println!(
        "  changes::read: {read_ms:8.2} ms  (files: {}, +{} -{}, git spawns: {read_git})",
        ch.files.len(),
        ch.total_added,
        ch.total_removed
    );
}

fn bench_100k_changed_lines(root: &Path) {
    let setup_start = Instant::now();
    let dir = root.join("changed-100k-lines");
    fs::create_dir_all(&dir).unwrap();
    run_git(&dir, &["init", "-q", "-b", "main"]);

    let mut base_body = String::with_capacity(10_000 * 14);
    for i in 0..10_000 {
        let _ = writeln!(base_body, "base line {i:05}");
    }
    for f in 0..10 {
        fs::write(dir.join(format!("bulk-{f:02}.txt")), &base_body).unwrap();
    }
    run_git(&dir, &["add", "-A"]);
    run_git(&dir, &["commit", "-qm", "base 100k lines"]);

    let mut new_body = String::with_capacity(10_000 * 16);
    for i in 0..10_000 {
        let _ = writeln!(new_body, "edited line {i:05}");
    }
    for f in 0..10 {
        fs::write(dir.join(format!("bulk-{f:02}.txt")), &new_body).unwrap();
    }
    let setup_ms = setup_start.elapsed().as_secs_f64() * 1000.0;

    let place = place::find(&dir).unwrap();
    let repo = repository::read(&place, &until(30)).unwrap();

    let g0 = git::spawned_count();
    let t0 = Instant::now();
    let ch = changes::read(&repo, &repo.worktrees[0], None, &until(60)).expect("changes read");
    let read_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let read_git = git::spawned_count() - g0;
    assert_eq!(ch.files.len(), 10);
    assert_eq!(ch.total_added, 100_000);
    assert_eq!(ch.total_removed, 100_000);

    println!("[100,000 changed lines]");
    println!("  setup:         {setup_ms:8.2} ms");
    println!(
        "  changes::read: {read_ms:8.2} ms  (files: {}, +{} -{}, git spawns: {read_git})",
        ch.files.len(),
        ch.total_added,
        ch.total_removed
    );
}

fn main() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().canonicalize().unwrap();
    println!("agent-interface-code benchmark");
    bench_100_repos(&root);
    bench_50k_tree(&root);
    bench_1000_changed_files(&root);
    bench_100k_changed_lines(&root);
}
