//! Measures watching one worktree of 50,000 files in 7,500 folders beside an
//! ignored `target/` of as many: the time until every folder is watched, how
//! many the kernel watches, the time from a change to the call that tells it,
//! the Git processes behind each, and what a quiet worktree costs.

fn main() {
    #[cfg(target_os = "linux")]
    linux::measure();
    #[cfg(not(target_os = "linux"))]
    println!("this measures the watch on Linux");
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        fs,
        path::Path,
        process::Command,
        sync::mpsc::{self, Receiver},
        thread,
        time::{Duration, Instant},
    };

    use agent_interface_code::{
        git, place,
        watch::{Touched, Watch},
    };

    const FOLDERS: usize = 7_500;
    const FILES: usize = 50_000;
    /// After this long without a call no more is expected.
    const QUIET: Duration = Duration::from_millis(500);
    /// Without a call for this long something is wrong, and the bench ends.
    const FIRST_CALL: Duration = Duration::from_secs(30);
    const CALL: Duration = Duration::from_secs(5);

    type Calls = Receiver<(Instant, Touched)>;

    pub fn measure() {
        let root = tempfile::tempdir().expect("a folder for the worktree");
        let top = root.path().canonicalize().expect("its real path");
        fill(&top);
        run_git(&top, &["init", "-q"]);
        fs::write(top.join(".gitignore"), "target/\n*.log\n").expect("rules");
        run_git(&top, &["add", "-A"]);
        run_git(&top, &["commit", "-qm", "first"]);
        fill(&top.join("target"));
        let place = place::find(&top).expect("a worktree");

        for run in ["first", "again"] {
            let git_before = git::spawned_count();
            let (tell, calls) = mpsc::channel();
            let start = Instant::now();
            let watch = Watch::start(&place, move |touched| {
                let _ = tell.send((Instant::now(), touched));
            });
            println!("start returns, {run}: {:.2} ms", ms(start.elapsed()));
            let (at, _) = next(&calls, FIRST_CALL, "every folder watched");
            assert!(watch.complete());
            println!(
                "every folder watched, {run}: {:.0} ms, {} folders, {} Git processes",
                ms(at - start),
                watched(),
                git::spawned_count() - git_before
            );
            if run == "again" {
                changes(&top, &calls);
                ignored_beside_sources(&top, &calls);
                quiet(&top, &calls);
            }
        }
    }

    fn changes(top: &Path, calls: &Calls) {
        let known = top.join("d1/s1/f1");
        time("first change to a file", calls, 1, |_| {
            fs::write(&known, "one\n").expect("a write");
        });
        time("later changes to it", calls, 20, |turn| {
            fs::write(&known, turn.to_string()).expect("a write");
        });
        time("changes to other files", calls, 10, |turn| {
            fs::write(top.join(format!("d2/s{turn}/f1")), "one\n").expect("a write");
        });
        time("new folders with a file", calls, 10, |turn| {
            let folder = top.join(format!("d3/new{turn}/in"));
            fs::create_dir_all(&folder).expect("a folder");
            fs::write(folder.join("file"), "one\n").expect("a write");
        });
        time("git add", calls, 5, |turn| {
            fs::write(top.join("d1/s2/f1"), format!("{turn}\n")).expect("a write");
            run_git(top, &["add", "d1/s2/f1"]);
        });
        time("changed rules", calls, 5, |turn| {
            fs::write(top.join(".gitignore"), format!("target/\n*.log\n#{turn}\n"))
                .expect("a write");
        });
    }

    /// New ignored files among the sources, as a build in the tree makes them.
    fn ignored_beside_sources(top: &Path, calls: &Calls) {
        let git_before = git::spawned_count();
        let children_before = children();
        let start = Instant::now();
        for number in 0..1_000 {
            fs::write(top.join(format!("d1/s1/x{number}.log")), "one\n").expect("a write");
            thread::sleep(Duration::from_millis(5));
        }
        let taken = start.elapsed();
        let told = calls.recv_timeout(QUIET).is_ok();
        println!(
            "1,000 new ignored files beside sources in {:.1} s: told {told}, {} Git processes, \
             {} ticks of their CPU",
            taken.as_secs_f64(),
            git::spawned_count() - git_before,
            children() - children_before
        );
    }

    fn quiet(top: &Path, calls: &Calls) {
        let git_before = git::spawned_count();
        let busy_before = busy();
        for turn in 0..20_000 {
            let file = top.join(format!("target/d1/s{}/f{turn}", turn % 50));
            fs::write(file, "one\n").expect("a write");
        }
        // The writing itself is on this thread, which `busy` leaves out.
        let told = calls.recv_timeout(QUIET).is_ok();
        println!(
            "20,000 files written in target/: told {told}, {} Git processes, {} ticks of CPU",
            git::spawned_count() - git_before,
            busy() - busy_before
        );
        let busy_before = busy();
        thread::sleep(Duration::from_secs(5));
        println!(
            "5 s without a change: {} ticks of CPU",
            busy() - busy_before
        );
    }

    fn next(calls: &Calls, within: Duration, what: &str) -> (Instant, Touched) {
        calls
            .recv_timeout(within)
            .unwrap_or_else(|_| panic!("{what}: no call within {} s", within.as_secs()))
    }

    /// Make a change `turns` times, and say how long the first call took.
    fn time(what: &str, calls: &Calls, turns: usize, change: impl Fn(usize)) {
        let mut taken = Vec::new();
        let mut processes = 0;
        while calls.recv_timeout(QUIET).is_ok() {}
        for turn in 0..turns {
            let git_before = git::spawned_count();
            let start = Instant::now();
            change(turn);
            let (at, _) = next(calls, CALL, what);
            taken.push(ms(at.saturating_duration_since(start)));
            while calls.recv_timeout(QUIET).is_ok() {}
            processes += git::spawned_count() - git_before;
        }
        taken.sort_by(f64::total_cmp);
        println!(
            "{what}: told after {:.0} ms, at most {:.0} ms, {:.1} Git processes each",
            taken[turns / 2],
            taken[turns - 1],
            processes as f64 / turns as f64
        );
    }

    fn ms(time: Duration) -> f64 {
        time.as_secs_f64() * 1000.0
    }

    fn fill(top: &Path) {
        // 100 folders of 74 each, and what is left over beside them.
        for number in 0..FILES {
            let folder = number % (FOLDERS - 100);
            let folder = top.join(format!("d{}/s{}", folder % 100, folder / 100));
            if number < FOLDERS - 100 {
                fs::create_dir_all(&folder).expect("a folder");
            }
            fs::write(folder.join(format!("f{number}")), "text\n").expect("a file");
        }
        fs::write(top.join("d1/s1/f1"), "text\n").expect("a file");
    }

    /// The folders the kernel watches for this process.
    fn watched() -> usize {
        let descriptors = fs::read_dir("/proc/self/fdinfo").expect("this process");
        descriptors
            .flatten()
            .filter_map(|entry| fs::read_to_string(entry.path()).ok())
            .map(|info| {
                let lines = info.lines();
                lines.filter(|line| line.starts_with("inotify ")).count()
            })
            .sum()
    }

    /// The CPU time of every Git process that has ended, in ticks of 10 ms.
    fn children() -> u64 {
        let stat = fs::read_to_string("/proc/self/stat").expect("this process");
        ticks(&stat, 13)
    }

    /// Two neighbouring numbers of a `stat` file, for user and system, added.
    /// The first field after the name counts as 0.
    fn ticks(stat: &str, at: usize) -> u64 {
        let (_, fields) = stat.rsplit_once(") ").expect("a name in brackets");
        let fields = fields.split(' ').skip(at).take(2);
        fields.filter_map(|field| field.parse::<u64>().ok()).sum()
    }

    /// The CPU time of the threads that watch, in ticks of 10 ms.
    fn busy() -> u64 {
        let threads = fs::read_dir("/proc/self/task").expect("this process");
        threads
            .flatten()
            .filter_map(|thread| fs::read_to_string(thread.path().join("stat")).ok())
            .filter(|stat| stat.contains("(code-watch"))
            .map(|stat| ticks(&stat, 11))
            .sum()
    }

    fn run_git(top: &Path, args: &[&str]) {
        let status = Command::new("git")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Bench")
            .env("GIT_AUTHOR_EMAIL", "bench@example.invalid")
            .env("GIT_COMMITTER_NAME", "Bench")
            .env("GIT_COMMITTER_EMAIL", "bench@example.invalid")
            .arg("-C")
            .arg(top)
            .args(args)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?}");
    }
}
