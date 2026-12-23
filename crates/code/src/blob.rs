//! The text a file had in a commit, for a view that compares the file with it.

use std::path::Path;

use crate::{
    Until,
    git::{BIG, run_checked},
};

/// Git's own measure: a NUL this near the start makes a file binary.
const BINARY: usize = 8000;

/// The text of `path` at `commit`, read from Git's objects and never from the
/// working file. Bytes that are not UTF-8 are shown as `U+FFFD`. `None` if Git
/// has no such file, if it is not text or larger than [`BIG`], and if it is no
/// longer wanted.
pub fn text_at(top: &Path, commit: &str, path: &str, until: &Until) -> Option<String> {
    let name = format!("{commit}:{path}");
    // A blob stored as a delta is built whole before it is written.
    let size = run_checked(top, &["cat-file", "-s", &name], 64, until).ok()?;
    let size: usize = std::str::from_utf8(&size).ok()?.trim().parse().ok()?;
    if size > BIG {
        return None;
    }
    let bytes = run_checked(top, &["cat-file", "blob", &name], BIG, until).ok()?;
    if bytes[..bytes.len().min(BINARY)].contains(&0) {
        return None;
    }
    Some(match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use std::{fs, time::Instant};

    use super::*;
    use crate::git::{OUTPUT_LIMIT, TIMEOUT, fixtures::git};

    #[test]
    fn a_file_of_a_commit_is_read_as_text_up_to_the_limit() {
        let folder = tempfile::tempdir().unwrap();
        let top = folder.path();
        let long = "a line\n".repeat(OUTPUT_LIMIT / 7 + 1);
        git(top, &["init", "-q"]);
        fs::write(top.join("long.rs"), &long).unwrap();
        fs::write(top.join("latin"), b"caf\xe9\n").unwrap();
        fs::write(top.join("image"), b"\x89PNG\0\0").unwrap();
        fs::write(top.join("big"), vec![b'x'; BIG + 1]).unwrap();
        git(top, &["add", "-A"]);
        git(top, &["commit", "-qm", "first"]);
        let commit = git(top, &["rev-parse", "HEAD"]);
        fs::write(top.join("long.rs"), "written since\n").unwrap();

        let until = Until::new(Instant::now() + 4 * TIMEOUT);
        let read = |path| text_at(top, &commit, path, &until);
        assert!(read("long.rs").is_some_and(|text| text == long));
        assert_eq!(read("latin").as_deref(), Some("caf\u{fffd}\n"));
        for path in ["image", "big", "gone"] {
            assert_eq!(read(path), None, "{path}");
        }
        until.cancel();
        assert_eq!(text_at(top, &commit, "latin", &until), None);
    }
}
