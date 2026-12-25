use super::*;
use tempfile::TempDir;

/// A computer of its own: a home, one folder on PATH and one fixed place. A
/// small script that answers `-V` stands for each tmux.
pub(crate) struct Computer {
    root: TempDir,
    answer: Duration,
    rest: Duration,
}

impl Computer {
    pub(crate) fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        for folder in ["home", "path", "fixed", "package"] {
            fs::create_dir(root.path().join(folder)).unwrap();
        }
        Self {
            root,
            answer: ANSWER,
            rest: REST,
        }
    }

    pub(crate) fn at(&self, path: &str) -> PathBuf {
        self.root.path().join(path)
    }

    pub(crate) fn own(&self) -> PathBuf {
        self.at("home/.local/lib/agent-interface-tools/tmux")
    }

    pub(crate) fn kept(&self, version: &str) -> PathBuf {
        self.own().with_file_name(format!("tmux-{version}"))
    }

    pub(crate) fn places<T>(&self, then: impl FnOnce(&Places<'_>) -> T) -> T {
        then(&Places {
            path: self.at("path").as_os_str(),
            fixed: vec![self.at("fixed/tmux")],
            own: Some(self.own()),
            answer: self.answer,
            rest: self.rest,
        })
    }

    /// Bring the package's tmux, which is one of this version.
    fn bring(&self, version: &str) -> Result<Option<String>, Failure> {
        let carried = self.at("package/tmux");
        says(&carried, version);
        self.places(|places| places.bring(&carried))
    }

    fn choose(&self) -> PathBuf {
        self.places(|places| places.choose()).unwrap()
    }

    /// The names in the app's folder, so a file left half done shows too.
    fn there(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.own().parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

pub(crate) fn script(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, Permissions::from_mode(0o755)).unwrap();
}

fn says(path: &Path, version: &str) {
    script(path, &format!("echo 'tmux {version}'"));
}

/// Notes each question in `asked`, then never answers.
fn hangs(path: &Path, asked: &Path) {
    script(
        path,
        &format!("echo >>'{}'\nexec sleep 60", asked.display()),
    );
}

pub(crate) fn lines(path: &Path) -> usize {
    fs::read_to_string(path).unwrap_or_default().lines().count()
}

#[test]
fn a_computer_without_tmux_gets_the_apps() {
    let computer = Computer::new();
    assert!(computer.places(|places| places.choose()).is_err());
    assert_eq!(computer.bring("3.8a").unwrap().as_deref(), Some("3.8a"));
    assert_eq!(computer.choose(), computer.own());
    let mode = computer.own().metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    assert_eq!(computer.there(), ["tmux"]);
    // At the next start it is there already.
    let before = identity(&computer.own().metadata().unwrap());
    assert_eq!(computer.bring("3.8a").unwrap(), None);
    assert_eq!(identity(&computer.own().metadata().unwrap()), before);
}

/// First run's check may come while the app's start is still at it.
#[test]
fn a_second_bring_waits_for_the_first_and_finds_its_file() {
    let computer = Computer::new();
    let (began, go) = (computer.at("began"), computer.at("go"));
    let carried = computer.at("package/tmux");
    script(
        &carried,
        &format!(
            ": >'{}'\nwhile [ ! -e '{}' ]; do sleep 0.01; done\necho 'tmux 3.8a'",
            began.display(),
            go.display()
        ),
    );
    std::thread::scope(|scope| {
        let bring = || computer.places(|places| places.bring(&carried)).unwrap();
        let first = scope.spawn(bring);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !began.exists() {
            assert!(Instant::now() < deadline, "the first did not begin");
            std::thread::sleep(Duration::from_millis(5));
        }
        let second = scope.spawn(bring);
        std::thread::sleep(Duration::from_millis(200));
        assert!(!second.is_finished(), "it goes on without the file");
        fs::write(&go, "").unwrap();
        assert_eq!(first.join().unwrap().as_deref(), Some("3.8a"));
        assert_eq!(second.join().unwrap(), None);
    });
    assert_eq!(computer.there(), ["tmux"]);
}

#[test]
fn a_usable_tmux_of_the_persons_own_stays_the_only_one() {
    for theirs in ["path/tmux", "fixed/tmux"] {
        let computer = Computer::new();
        says(&computer.at(theirs), "3.4");
        assert_eq!(computer.bring("3.8a").unwrap(), None);
        assert!(!computer.at("home/.local").exists());
        assert_eq!(computer.choose(), computer.at(theirs));
        // One the app brought earlier does not come before it either.
        says(&computer.own(), "3.8a");
        assert_eq!(computer.choose(), computer.at(theirs));
    }
}

#[test]
fn a_tmux_too_old_gives_way_to_the_apps() {
    let computer = Computer::new();
    says(&computer.at("path/tmux"), "3.3a");
    // Alone, it is the one whose version its user complains about.
    assert_eq!(computer.choose(), computer.at("path/tmux"));
    assert_eq!(computer.bring("3.8a").unwrap().as_deref(), Some("3.8a"));
    assert_eq!(computer.choose(), computer.own());
}

#[test]
fn a_link_on_path_to_the_apps_does_not_stop_its_updates() {
    let computer = Computer::new();
    computer.bring("3.8a").unwrap();
    std::os::unix::fs::symlink(computer.own(), computer.at("path/tmux")).unwrap();
    assert_eq!(computer.bring("3.9").unwrap().as_deref(), Some("3.9"));
}

#[test]
fn an_older_one_of_the_apps_is_kept_under_its_version() {
    let computer = Computer::new();
    computer.bring("3.8a").unwrap();
    let running = identity(&computer.own().metadata().unwrap());
    assert_eq!(computer.bring("3.9").unwrap().as_deref(), Some("3.9"));
    assert_eq!(computer.there(), ["tmux", "tmux-3.8a"]);
    assert_eq!(
        identity(&computer.kept("3.8a").metadata().unwrap()),
        running
    );
    // One kept before stays as it is, and a second build of a version keeps nothing.
    script(&computer.own(), "echo 'tmux 3.8a' # another build");
    computer.bring("3.9").unwrap();
    assert_eq!(
        identity(&computer.kept("3.8a").metadata().unwrap()),
        running
    );
    script(&computer.own(), "echo 'tmux 3.9' # another build");
    computer.bring("3.9").unwrap();
    assert_eq!(computer.there(), ["tmux", "tmux-3.8a"]);
}

#[test]
fn a_file_that_does_not_run_replaces_nothing() {
    let computer = Computer::new();
    computer.bring("3.8a").unwrap();
    let before = fs::read(computer.own()).unwrap();
    let carried = computer.at("package/tmux");
    script(&carried, "echo 'no such library' >&2; exit 1");
    let failure = computer
        .places(|places| places.bring(&carried))
        .unwrap_err();
    assert!(
        matches!(&failure, Failure::DoesNotRun(how) if how.contains("no such library")),
        "{failure:?}"
    );
    assert_eq!(fs::read(computer.own()).unwrap(), before);
    assert_eq!(computer.there(), ["tmux"]);
}

#[test]
fn what_stands_in_the_way_is_said_and_left_alone() {
    let computer = Computer::new();
    fs::create_dir_all(computer.own()).unwrap();
    assert!(matches!(
        computer.bring("3.8a"),
        Err(Failure::FolderInPlace)
    ));
    assert_eq!(computer.there(), ["tmux"]);

    let computer = Computer::new();
    says(&computer.own(), "3.3");
    let folder = computer.own().parent().unwrap().to_owned();
    fs::set_permissions(&folder, Permissions::from_mode(0o555)).unwrap();
    let failure = computer.bring("3.8a");
    fs::set_permissions(&folder, Permissions::from_mode(0o755)).unwrap();
    assert!(
        matches!(failure, Err(Failure::NotWritable(_))),
        "{failure:?}"
    );
    assert_eq!(computer.there(), ["tmux"]);

    // A file where the folder belongs is none of the named cases.
    let computer = Computer::new();
    fs::create_dir_all(computer.at("home/.local/lib")).unwrap();
    fs::write(computer.own().parent().unwrap(), "").unwrap();
    assert!(matches!(computer.bring("3.8a"), Err(Failure::Other(_))));

    // A full disk cannot be made here; this is only how its error is read.
    let full = Failure::from(io::Error::from(io::ErrorKind::StorageFull));
    assert!(matches!(full, Failure::DiskFull(_)));
}

#[test]
fn a_link_in_its_place_is_passed_over_and_replaced() {
    let computer = Computer::new();
    let elsewhere = computer.at("package/elsewhere");
    says(&elsewhere, "3.5a");
    fs::create_dir_all(computer.own().parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&elsewhere, computer.own()).unwrap();
    assert!(computer.places(|places| places.choose()).is_err());
    assert_eq!(computer.bring("3.8a").unwrap().as_deref(), Some("3.8a"));
    assert!(computer.own().symlink_metadata().unwrap().is_file());
    assert_eq!(computer.there(), ["tmux"]);
    assert!(elsewhere.is_file());
}

/// It may be the only client of a running server, and its version is not known.
#[test]
fn a_present_one_that_gives_no_answer_is_not_replaced() {
    let mut computer = Computer::new();
    computer.answer = Duration::from_secs(2);
    hangs(&computer.own(), &computer.at("asked"));
    let before = fs::read(computer.own()).unwrap();
    let failure = computer.bring("3.8a");
    assert!(matches!(failure, Err(Failure::Other(_))), "{failure:?}");
    assert_eq!(fs::read(computer.own()).unwrap(), before);
    assert_eq!(computer.there(), ["tmux"]);
}

/// Its first start since the computer's can take longer than its user waits.
#[test]
fn the_apps_only_tmux_is_asked_before_it_is_used() {
    let computer = Computer::new();
    let asked = computer.at("asked");
    script(
        &computer.own(),
        &format!("echo >>'{}'\necho 'tmux 3.8a'", asked.display()),
    );
    assert_eq!(computer.choose(), computer.own());
    assert_eq!(computer.choose(), computer.own());
    assert_eq!(lines(&asked), 1);
}

#[test]
fn a_tmux_that_hangs_is_waited_for_only_once() {
    let mut computer = Computer::new();
    computer.answer = Duration::from_secs(1);
    hangs(&computer.at("path/tmux"), &computer.at("asked"));
    says(&computer.at("fixed/tmux"), "3.5a");
    assert_eq!(computer.choose(), computer.at("fixed/tmux"));
    assert_eq!(computer.choose(), computer.at("fixed/tmux"));
    assert_eq!(lines(&computer.at("asked")), 1);
}

/// A version manager's shim stays the same file while the tmux behind it changes.
#[test]
fn an_upgrade_behind_the_same_file_is_seen() {
    let mut computer = Computer::new();
    let (behind, asked) = (computer.at("behind"), computer.at("asked"));
    script(
        &computer.at("path/tmux"),
        &format!("echo >>'{}'\ncat '{}'", asked.display(), behind.display()),
    );
    says(&computer.at("fixed/tmux"), "3.5a");
    fs::write(&behind, "tmux 3.3a\n").unwrap();
    assert_eq!(computer.choose(), computer.at("fixed/tmux"));
    fs::write(&behind, "tmux 3.8a\n").unwrap();
    computer.rest = Duration::ZERO;
    assert_eq!(computer.choose(), computer.at("path/tmux"));
    // A good answer is remembered, so every later command asks nothing.
    assert_eq!(computer.choose(), computer.at("path/tmux"));
    assert_eq!(lines(&asked), 2);
}

/// macOS marks what was downloaded, and asks about a marked program.
#[cfg(target_os = "macos")]
#[test]
fn the_mark_of_a_download_is_not_taken_along() {
    let marks = |path: &Path| {
        let output = std::process::Command::new("/usr/bin/xattr")
            .arg(path)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    let computer = Computer::new();
    let carried = computer.at("package/tmux");
    says(&carried, "3.8a");
    let marked = std::process::Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.quarantine", "0083;00000000;Example;"])
        .arg(&carried)
        .status()
        .unwrap();
    assert!(marked.success());
    assert!(marks(&carried).contains("com.apple.quarantine"));
    computer.places(|places| places.bring(&carried)).unwrap();
    assert!(!marks(&computer.own()).contains("com.apple.quarantine"));
}
