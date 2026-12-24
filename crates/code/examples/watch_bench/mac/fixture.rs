//! The worktree the bench works on, and the changes it makes there.

use std::{
    fs,
    io::{BufWriter, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

use tempfile::TempDir;

/// Folders of 50 tracked files each.
const FOLDERS: usize = 200;
/// The ignored files in `target/`.
const OBJECTS: usize = 10_000;

pub struct Fixture {
    _root: TempDir,
    /// The worktree, a whole path without links.
    pub top: PathBuf,
}

impl Fixture {
    pub fn new() -> Self {
        let root = tempfile::tempdir().expect("a folder for the worktree");
        // As the system names what lies in it.
        let top = root.path().canonicalize().expect("its path").join("top");
        fs::create_dir(&top).expect("a folder");
        let fixture = Self { _root: root, top };
        fixture.git(&["init", "-q"]);
        thread::scope(|scope| {
            scope.spawn(|| fixture.build(OBJECTS, "object"));
            fixture.import();
        });
        fixture.restore();
        fixture
    }

    /// Have the same files, commit and index as at the start.
    pub fn restore(&self) {
        self.git(&["checkout", "-q", "-f", "-B", "main", "start"]);
        self.git(&["clean", "-fdq"]);
    }

    pub fn write(&self, name: &str, text: &str) {
        fs::write(self.top.join(name), text).expect("a file");
    }

    /// Write the first `count` files in `target/` anew.
    pub fn build(&self, count: usize, text: &str) {
        for number in 0..count {
            let folder = self.top.join(format!("target/{}", number / 100));
            if number.is_multiple_of(100) {
                fs::create_dir_all(&folder).expect("a folder");
            }
            fs::write(folder.join(format!("{number}.o")), text).expect("a file");
        }
    }

    /// Run Git with nothing of the person's own settings, and give what it says.
    pub fn git(&self, args: &[&str]) -> Vec<u8> {
        let output = git(&self.top).args(args).output().expect("git runs");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "git {args:?}: {said}");
        output.stdout
    }

    /// Commit the files to the branch `start`.
    fn import(&self) {
        let mut importing = git(&self.top)
            .args(["fast-import", "--quiet"])
            .stdin(Stdio::piped())
            .spawn()
            .expect("git runs");
        let mut to = BufWriter::new(importing.stdin.take().expect("its input"));
        let mut line = |text: String| writeln!(to, "{text}").expect("git reads");
        line("commit refs/heads/start".to_owned());
        line("committer Example <git@example.com> 1000000000 +0000".to_owned());
        line("data 0".to_owned());
        line("M 100644 inline .gitignore\ndata 15\n/target/\n*.log\n".to_owned());
        for folder in 0..FOLDERS {
            for file in 0..50 {
                let text = format!("{folder} {file}\n");
                line(format!("M 100644 inline {}", source(folder, file)));
                line(format!("data {}\n{text}", text.len()));
            }
        }
        drop(to);
        assert!(importing.wait().expect("git ends").success());
    }
}

/// The name of a tracked file.
pub fn source(folder: usize, file: usize) -> String {
    format!("src/d{folder:03}/f{file:02}.rs")
}

fn git(top: &Path) -> Command {
    let mut git = Command::new("git");
    git.arg("-C")
        .arg(top)
        .args(["-c", "core.fsmonitor=false", "-c", "gc.auto=0"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Example")
        .env("GIT_AUTHOR_EMAIL", "git@example.com")
        .env("GIT_COMMITTER_NAME", "Example")
        .env("GIT_COMMITTER_EMAIL", "git@example.com");
    git
}
