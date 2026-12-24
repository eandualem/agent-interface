//! The line endings a file has on the disk and not in Git's objects.
//!
//! Where a repository asks for it, Git writes CRLF to the disk, or takes it from
//! there, and keeps LF. It does not count that as a change. A text from its
//! objects is given CRLF here once, before it is compared with such a file, and
//! nobody after that has to know.
//!
//! `cat-file --filters` is no way to it, also not with a configuration that names
//! no command. It gives what Git would write, and not the endings that are there.
//! A file with LF in spite of `eol=crlf` would differ in every line, and so would
//! one with CRLF under `core.autocrlf=input`. Git's own diff shows only what was
//! edited in them.

use std::path::Path;

use crate::{
    Until,
    git::{RunOptions, TIMEOUT, run_status, worktree_config},
};

/// Whether most lines of a text, given in pieces, end in CRLF.
pub fn is_crlf<'a>(pieces: impl Iterator<Item = &'a str>) -> bool {
    let (mut crlf, mut lf, mut before) = (0_usize, 0_usize, 0);
    for byte in pieces.flat_map(str::bytes) {
        match (before, byte) {
            (b'\r', b'\n') => crlf += 1,
            (_, b'\n') => lf += 1,
            _ => {}
        }
        before = byte;
    }
    crlf > lf
}

/// A text from Git's objects, to be compared with the file at `path`, whose lines
/// end in CRLF: with the same endings if Git turns them for that file, and as it
/// is if not. It also stays as it is where Git cannot be asked. Then more is
/// shown as changed, and nothing is hidden.
///
/// `path` is the one on the disk, as that is what the attributes are for, and a
/// file can have had another name in the commit. A text that was committed with
/// CRLF is left alone.
///
/// The limit of [`text_at`](crate::blob::text_at) is for what Git has stored. The
/// text gets longer here by a byte for each line, and can go past it by that.
pub fn as_crlf(top: &Path, path: &str, text: String, until: &Until) -> String {
    let can_be_turned = text.contains('\n') && !text.contains("\r\n");
    if can_be_turned && turns(top, path, until) == Some(true) {
        return text.replace('\n', "\r\n");
    }
    text
}

/// Whether Git takes CRLF for LF in a file on the disk that has it. `None` if it
/// says nothing, as of a file that is not in the index.
///
/// Where the index has CRLF for the file, that came past the rule or before there
/// was one, in a later commit than the base, and is a change to be seen. Git goes by
/// the index for a file that was not written since. For one that was, it goes by
/// the attribute `text` all the same, and more is shown here than it counts.
///
/// Left to find out by itself, it takes nothing for LF in a file it holds for
/// binary, as one with a CR alone in it.
fn turns(top: &Path, path: &str, until: &Until) -> Option<bool> {
    let args = [
        "-c",
        "core.fsmonitor=false",
        "ls-files",
        "--eol",
        "-z",
        "--",
        path,
    ];
    let options = RunOptions {
        work_tree: Some(top),
        ..RunOptions::default()
    };
    let output = run_status(top, &args, &options, until).ok()?;
    // `i/lf w/crlf attr/text=auto eol=crlf`, then a tab and the path.
    let about = output.stdout.split(|&byte| byte == b'\t').next()?;
    let mut about = std::str::from_utf8(about).ok()?.split_whitespace();
    let (index, disk, attribute) = (about.next()?, about.next()?, about.next()?);
    if matches!(index, "i/crlf" | "i/mixed") {
        return Some(false);
    }
    let is_binary = disk == "w/-text";
    Some(match attribute {
        "attr/text" => true,
        "attr/text=auto" => !is_binary,
        // They say nothing.
        "attr/" => !is_binary && by_setting(top, until),
        _ => false,
    })
}

/// Whether `core.autocrlf` is on in the configuration of the repository. Any word
/// not known here is off, as that hides nothing.
fn by_setting(top: &Path, until: &Until) -> bool {
    let Ok(config) = worktree_config(top, TIMEOUT, until) else {
        return false;
    };
    // The last one counts.
    let mut settings = config.settings.iter().rev();
    let setting = settings.find(|(key, _)| key == "core.autocrlf");
    setting.is_some_and(|(_, value)| {
        // `input` takes CRLF for LF as well, and only writes none.
        let is_on = ["input", "true", "yes", "on"];
        is_on.iter().any(|word| value.eq_ignore_ascii_case(word))
            || value.parse::<i32>().is_ok_and(|number| number != 0)
    })
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        time::{Duration, Instant, SystemTime},
    };

    use super::*;
    use crate::git::fixtures::git;

    #[test]
    fn the_kind_most_lines_have_counts() {
        for (pieces, wanted) in [
            (&["a\r", "\nb\r\n", "c\n"][..], true),
            (&["a\r\nb\n"], false),
            (&["a\r", "b\n"], false),
            (&["a"], false),
            (&[], false),
        ] {
            assert_eq!(is_crlf(pieces.iter().copied()), wanted, "{pieces:?}");
        }
    }

    /// Not even one that the attributes name and that is there from the start.
    #[test]
    fn no_command_of_the_repository_runs() {
        for (attributes, setting) in [
            ("a eol=crlf filter=late\n", "false"),
            ("a filter=late\n", "true"),
        ] {
            let folder = tempfile::tempdir().unwrap();
            let top = folder.path();
            git(top, &["init", "-q"]);
            fs::write(top.join("a"), "one\n").unwrap();
            git(top, &["add", "-A"]);
            git(top, &["commit", "-qm", "first"]);
            fs::write(top.join(".gitattributes"), attributes).unwrap();
            git(top, &["config", "core.autocrlf", setting]);
            let marker = top.join("ran");
            let command = format!("touch '{}'; cat", marker.display());
            git(top, &["config", "filter.late.clean", &command]);
            git(top, &["config", "filter.late.smudge", &command]);
            fs::write(top.join("a"), "one\r\nother\r\n").unwrap();
            git(top, &["diff"]);
            assert!(marker.exists(), "Git itself runs it");
            fs::remove_file(&marker).unwrap();

            let until = Until::new(Instant::now() + 4 * TIMEOUT);
            let text = as_crlf(top, "a", "one\n".to_owned(), &until);
            assert_eq!(text, "one\r\n", "{attributes:?}");
            assert!(!marker.exists(), "{attributes:?}");
        }
    }

    /// Of a file that was committed with LF and has CRLF on the disk, as many
    /// lines differ as Git's own diff with that commit counts.
    #[test]
    fn a_text_differs_from_the_file_in_the_lines_that_git_counts() {
        let committed = "one\ntwo\nthree\nfour\n";
        let crlf = "one\r\ntwo\r\nthree\r\nfour\r\n";
        // One line of the four is edited. Git takes the last two for binary: one
        // has a CR alone, the other many control characters.
        let edited = &crlf.replace("two", "other");
        let lone_cr = &crlf.replace("two", "t\rwo");
        let control = &crlf.replace("two", "\u{1}\u{2}\u{3}");
        let path = "-q\n\"a b\u{e9}";
        for (attributes, setting, later, on_disk, wanted) in [
            ("* eol=crlf\n", None, None, edited, 1),
            ("* text\n", None, None, edited, 1),
            ("* text=auto\n", None, None, edited, 1),
            ("* crlf\n", None, None, edited, 1),
            ("* eol=lf\n", Some("false"), None, edited, 1),
            ("", Some("true"), None, edited, 1),
            ("", Some("input"), None, edited, 1),
            ("", Some("Yes"), None, edited, 1),
            ("", Some("2"), None, edited, 1),
            ("", Some("00"), None, edited, 4),
            ("", Some("-0"), None, edited, 4),
            ("", Some("false"), None, edited, 4),
            ("", None, None, edited, 4),
            ("* -text\n", Some("true"), None, edited, 4),
            ("* -text eol=crlf\n", None, None, edited, 4),
            ("* eol=crlf\n", None, None, lone_cr, 1),
            ("* text=auto\n", None, None, lone_cr, 4),
            ("", Some("true"), None, lone_cr, 4),
            ("* text\n", None, None, control, 1),
            ("* text=auto\n", None, None, control, 4),
            // A later commit holds the file with CRLF. For `text` see below.
            ("* text=auto\n", None, Some(crlf), edited, 4),
            ("* text=auto eol=crlf\n", None, Some(crlf), edited, 4),
            ("", Some("true"), Some(crlf), edited, 4),
        ] {
            let case = format!("{attributes:?}, {setting:?}, {later:?}, {on_disk:?}");
            let folder = tempfile::tempdir().unwrap();
            let top = folder.path();
            git(top, &["init", "-q"]);
            for text in [Some(committed), later].into_iter().flatten() {
                fs::write(top.join(path), text).unwrap();
                git(top, &["add", "-A"]);
                git(top, &["commit", "-qm", "work"]);
            }
            let base = git(top, &["rev-list", "--max-parents=0", "HEAD"]);
            fs::write(top.join(".gitattributes"), attributes).unwrap();
            if let Some(setting) = setting {
                git(top, &["config", "core.autocrlf", setting]);
            }
            fs::write(top.join(path), on_disk).unwrap();
            let counted = git(top, &["diff", "--numstat", &base]);
            let expected = format!("{wanted}\t{wanted}\t");
            assert!(counted.starts_with(&expected), "{case}: {counted}");

            let until = Until::new(Instant::now() + 4 * TIMEOUT);
            let text = as_crlf(top, path, committed.to_owned(), &until);
            let lines = text.split_inclusive('\n');
            let pairs = lines.zip(on_disk.split_inclusive('\n'));
            let differ = pairs.filter(|(line, now)| line != now).count();
            assert_eq!(differ, wanted, "{case}: {text:?}");

            until.cancel();
            let text = as_crlf(top, path, committed.to_owned(), &until);
            assert_eq!(text, committed, "{case}: Git cannot be asked");
        }
    }

    /// The worktree is clean, and the file is in the list with all its lines.
    #[test]
    fn crlf_that_a_later_commit_brought_is_shown_under_any_attribute() {
        for attributes in ["a text eol=lf\n", "a text\n", "a text eol=crlf\n"] {
            let folder = tempfile::tempdir().unwrap();
            let (top, file) = (folder.path(), folder.path().join("a"));
            git(top, &["init", "-q"]);
            fs::write(&file, "one\ntwo\n").unwrap();
            git(top, &["add", "a"]);
            git(top, &["commit", "-qm", "first"]);
            let base = git(top, &["rev-parse", "HEAD"]);
            fs::write(&file, "one\r\ntwo\r\n").unwrap();
            // Older than the index, or Git looks at the file and not at that.
            let written = fs::File::options().write(true).open(&file).unwrap();
            let before = SystemTime::now() - Duration::from_secs(60);
            written.set_modified(before).unwrap();
            git(top, &["add", "a"]);
            git(top, &["commit", "-qm", "later"]);
            fs::write(top.join(".gitattributes"), attributes).unwrap();
            assert_eq!(git(top, &["status", "--short", "--", "a"]), "");
            let counted = git(top, &["diff", "--numstat", &base, "--", "a"]);
            assert_eq!(counted, "2\t2\ta", "{attributes:?}");

            let until = Until::new(Instant::now() + 4 * TIMEOUT);
            let text = as_crlf(top, "a", "one\ntwo\n".to_owned(), &until);
            assert_eq!(text, "one\ntwo\n", "{attributes:?}");
        }
    }

    /// One that was renamed on the disk alone. More is shown then, not less.
    #[test]
    fn a_file_that_is_not_in_the_index_is_left_as_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let top = folder.path();
        git(top, &["init", "-q"]);
        fs::write(top.join(".gitattributes"), "* eol=crlf\n").unwrap();
        fs::write(top.join("a"), "one\r\n").unwrap();
        let until = Until::new(Instant::now() + 4 * TIMEOUT);
        let text = || as_crlf(top, "a", "one\n".to_owned(), &until);
        assert_eq!(text(), "one\n");
        git(top, &["add", "a"]);
        assert_eq!(text(), "one\r\n");
    }
}
