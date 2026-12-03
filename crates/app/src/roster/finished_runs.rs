//! The ended runs each profile's agents showed, kept across starts of the
//! app: Agent Backbone lists only active runs, so after a restart they would
//! be gone. Only their IDs are kept, newest first, one per line, in
//! `$XDG_STATE_HOME/agent-interface/finished-runs/PROFILE_ID`, else under
//! `~/.local/state`; the runs themselves are read again from the service.

use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// The most a file is read: 32 IDs of 32 digits and their line ends, with room.
const LIMIT: u64 = 4096;

/// The most IDs kept, as many as the run book keeps.
const FINISHED: usize = 32;

/// The IDs kept for `profile_id`, newest first; none when there is no file
/// or it can't be read.
pub(crate) fn load(profile_id: &str) -> Vec<String> {
    directory().map_or_else(Vec::new, |directory| load_from(&directory, profile_id))
}

/// Keep `ids` for `profile_id`. `known` is what this worker kept and the
/// IDs it dropped most recently: one it doesn't know, kept by another
/// window's worker, stays, after `ids`.
pub(crate) fn save(profile_id: &str, ids: &[String], known: &[String]) -> io::Result<()> {
    let directory = directory().ok_or_else(|| io::Error::other("no folder for app state"))?;
    save_to(&directory, profile_id, ids, known)
}

/// Where the files go. Unit tests keep none, so they never touch the
/// person's own.
fn directory() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let state = match std::env::var_os("XDG_STATE_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        Some(state) => state,
        None => crate::library::location::user_home(None)?.join(".local/state"),
    };
    Some(state.join("agent-interface/finished-runs"))
}

/// The file for `profile_id`, only for an ID that is a plain file name.
fn file(directory: &Path, profile_id: &str) -> Option<PathBuf> {
    let plain = !profile_id.is_empty()
        && profile_id.len() <= 64
        && profile_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    plain.then(|| directory.join(profile_id))
}

fn load_from(directory: &Path, profile_id: &str) -> Vec<String> {
    let Some(path) = file(directory, profile_id) else {
        return Vec::new();
    };
    // Never follow a link or wait on a pipe left in its place.
    let opened = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .and_then(|file| {
            if file.metadata()?.is_file() {
                Ok(file)
            } else {
                Err(io::Error::other("not a regular file"))
            }
        });
    let mut text = String::new();
    match opened {
        Ok(file) => {
            if file.take(LIMIT).read_to_string(&mut text).is_err() {
                return Vec::new();
            }
        }
        Err(_) => return Vec::new(),
    }
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn save_to(directory: &Path, profile_id: &str, ids: &[String], known: &[String]) -> io::Result<()> {
    let path = file(directory, profile_id)
        .ok_or_else(|| io::Error::other("profile ID is not a file name"))?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    // One save for the profile at a time, so none loses another's; while
    // another holds it, this save waits for the next roster read.
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(directory.join(format!(".{profile_id}.lock")))?;
    lock.try_lock().map_err(|error| match error {
        std::fs::TryLockError::Error(error) => error,
        std::fs::TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
    })?;
    let mut kept = ids.to_vec();
    for id in load_from(directory, profile_id) {
        if !known.contains(&id) && !kept.contains(&id) {
            kept.push(id);
        }
    }
    kept.truncate(FINISHED);
    // Each save writes its own new file, then renames it over the old one.
    static SAVES: AtomicU32 = AtomicU32::new(0);
    let temporary = directory.join(format!(
        ".{profile_id}.{}.{}.new",
        std::process::id(),
        SAVES.fetch_add(1, Ordering::Relaxed)
    ));
    let mut text = kept.join("\n");
    text.push('\n');
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())
                .and_then(|()| file.sync_all())
        })
        .and_then(|()| std::fs::rename(&temporary, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `save_to`, tried again while the lock is busy: a process another
    /// test starts can hold it for a moment.
    fn save(state: &Path, ids: &[String], known: &[String]) {
        for _ in 0..200 {
            match save_to(state, "0a1b2c3d4e5f", ids, known) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                saved => return saved.unwrap(),
            }
        }
        panic!("the lock stayed busy");
    }

    #[test]
    fn kept_ids_come_back_for_their_profile_only() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("finished-runs");
        let ids = vec![
            "0193a1b2c3d47e5f8a9b0c1d2e3f4a60".to_owned(),
            "0193a1b2c3d47e5f8a9b0c1d2e3f4a61".to_owned(),
        ];
        assert!(load_from(&state, "0a1b2c3d4e5f").is_empty());
        save(&state, &ids, &ids);
        assert_eq!(load_from(&state, "0a1b2c3d4e5f"), ids);
        assert!(load_from(&state, "0a1b2c3d4e60").is_empty());
        // A later save replaces what was kept.
        save(&state, &ids[1..], &ids);
        assert_eq!(load_from(&state, "0a1b2c3d4e5f"), ids[1..]);
        // Only a plain file name is used.
        assert!(save_to(&state, "../elsewhere", &ids, &[]).is_err());
        assert!(load_from(&state, "../elsewhere").is_empty());
        assert_eq!(
            std::fs::read_dir(&state)
                .unwrap()
                .filter(|entry| !entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".lock"))
                .count(),
            1
        );
        // Owner-only, folder and file.
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&state), 0o700);
        assert_eq!(mode(&state.join("0a1b2c3d4e5f")), 0o600);
        // A link or a pipe in a file's place is not read.
        std::os::unix::fs::symlink(state.join("0a1b2c3d4e5f"), state.join("linked")).unwrap();
        assert!(load_from(&state, "linked").is_empty());
        let made = std::process::Command::new("mkfifo")
            .arg(state.join("piped"))
            .status()
            .unwrap();
        assert!(made.success());
        assert!(load_from(&state, "piped").is_empty());
    }

    #[test]
    fn a_save_keeps_what_another_window_kept_since() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("finished-runs");
        let id = |n: u8| format!("0193a1b2c3d47e5f8a9b0c1d2e3f4a{n:02}");
        save(&state, &[id(1)], &[]);
        // Both windows loaded the one run; one keeps a new run, the other
        // drops the old one.
        save(&state, &[id(2), id(1)], &[id(1), id(2)]);
        save(&state, &[id(3)], &[id(1), id(3)]);
        assert_eq!(load_from(&state, "0a1b2c3d4e5f"), [id(3), id(2)]);
        // The other window's run stays through this one's later saves too.
        save(&state, &[id(4), id(3)], &[id(1), id(3), id(4)]);
        assert_eq!(load_from(&state, "0a1b2c3d4e5f"), [id(4), id(3), id(2)]);
        // While another save holds the lock, this one waits for a later read.
        let held = std::fs::File::open(state.join(".0a1b2c3d4e5f.lock")).unwrap();
        held.lock().unwrap();
        assert!(save_to(&state, "0a1b2c3d4e5f", &[id(5)], &[id(5)]).is_err());
        drop(held);
        assert_eq!(load_from(&state, "0a1b2c3d4e5f"), [id(4), id(3), id(2)]);
    }
}
