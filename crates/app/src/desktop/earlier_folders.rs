//! Compatibility readers for an earlier library choice and unfinished move guard.

use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
};

use super::settings;
use serde::Deserialize;

const PENDING: &str = ".agent-interface-pending-folder-move";
const ACCEPTANCE: &str = "earlier-folder-acceptance.json";

#[derive(Deserialize)]
struct Receipt {
    terms: (String, String),
    library: Option<Vec<u8>>,
}

fn read_record(path: &Path) -> io::Result<Receipt> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Expected a regular folder-choice record"));
    }
    let mut bytes = Vec::new();
    file.take(32 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 32 * 1024 {
        return Err(io::Error::other("Folder-choice record is too large"));
    }
    Ok(serde_json::from_slice(&bytes)?)
}

/// Moved preferences can contain unknown settings. Keep their original bytes
/// and use the same version check as the normal acceptance in settings.toml.
pub(super) fn acceptance(settings: &Path) -> Option<(String, String)> {
    read_record(&settings.with_file_name(ACCEPTANCE))
        .ok()
        .map(|receipt| receipt.terms)
}

/// The person's saved implicit library. A disconnected drive stays disconnected
/// rather than being initialized with an empty library on its next access.
pub(crate) fn in_place_library(settings: &Path) -> io::Result<Option<PathBuf>> {
    let receipt = match read_record(&settings.with_file_name(ACCEPTANCE)) {
        Ok(receipt) => receipt,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(bytes) = receipt.library else {
        return Ok(None);
    };
    let path = Path::new(OsStr::from_bytes(&bytes));
    if !path.is_absolute() || !path.join("layouts.db").is_file() {
        return Err(io::Error::other(format!(
            "The earlier library at {} is unavailable",
            path.display()
        )));
    }
    path.canonicalize().map(Some)
}

/// Stop default launches when an earlier folder move left a pending record on
/// disk, so the app never opens an empty library beside it.
pub(super) fn pending_move(explicit: Option<&Path>) -> Option<String> {
    pending_move_from(
        explicit,
        std::env::var_os("AGENT_INTERFACE_DATA_DIR"),
        settings::path(),
    )
}

fn pending_move_from(
    explicit: Option<&Path>,
    selected: Option<OsString>,
    settings: Option<PathBuf>,
) -> Option<String> {
    if explicit.is_some() || selected.is_some_and(|s| !s.is_empty()) {
        return None;
    }
    let pending = settings?.parent()?.with_file_name(PENDING);
    match pending.symlink_metadata() {
        Ok(_) => Some(format!(
            "An earlier folder move did not finish. Your folders are still on disk. Install Agent Interface 0.5.9 and open it once to finish the move, then update again. {} records the move; leave it in place.",
            pending.display()
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => Some(format!(
            "Could not check whether an earlier folder move finished at {} ({error}). Your folders are still on disk. Make that file readable, then reopen Agent Interface.",
            pending.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acceptance_and_in_place_library_read_earlier_receipt() {
        let root = tempfile::tempdir().unwrap();
        let cfg_dir = root.path().join("config/agent-interface");
        let lib_dir = root.path().join("earlier-library");
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::create_dir_all(&lib_dir).unwrap();
        let settings = cfg_dir.join("settings.toml");
        let receipt_path = cfg_dir.join(ACCEPTANCE);

        // Absent receipt yields None for both readers.
        assert_eq!(acceptance(&settings), None);
        assert_eq!(in_place_library(&settings).unwrap(), None);

        // Valid receipt with an in-place library containing layouts.db returns its canonical path.
        let terms = ("2026-01".to_owned(), "2026-01-01T00:00:00Z".to_owned());
        fs::write(lib_dir.join("layouts.db"), b"sqlite-stub").unwrap();
        let receipt = serde_json::json!({
            "terms": [&terms.0, &terms.1],
            "library": lib_dir.as_os_str().as_bytes(),
        });
        fs::write(&receipt_path, receipt.to_string()).unwrap();

        assert_eq!(acceptance(&settings), Some(terms.clone()));
        assert_eq!(
            in_place_library(&settings).unwrap(),
            Some(lib_dir.canonicalize().unwrap())
        );

        // Missing layouts.db fails closed rather than opening an empty library.
        fs::remove_file(lib_dir.join("layouts.db")).unwrap();
        assert!(in_place_library(&settings).is_err());

        // Receipt without a library (including legacy extra fields) returns terms and None library.
        let receipt = serde_json::json!({
            "terms": [&terms.0, &terms.1],
            "move_id": "legacy-move-id",
        });
        fs::write(&receipt_path, receipt.to_string()).unwrap();
        assert_eq!(acceptance(&settings), Some(terms));
        assert_eq!(in_place_library(&settings).unwrap(), None);
    }

    #[test]
    fn pending_move_stops_default_launch_when_marker_exists() {
        let root = tempfile::tempdir().unwrap();
        let cfg_home = root.path().join("config");
        fs::create_dir_all(&cfg_home).unwrap();
        let settings = cfg_home.join("agent-interface/settings.toml");
        let pending = cfg_home.join(PENDING);

        // Absent marker or missing settings path lets launch continue.
        assert_eq!(pending_move_from(None, None, Some(settings.clone())), None);
        assert_eq!(pending_move_from(None, None, None), None);

        // Present marker stops default launch and names the pending path.
        fs::write(&pending, b"{}").unwrap();
        let message = pending_move_from(None, None, Some(settings.clone()))
            .expect("pending marker must stop default launch");
        assert!(
            message.contains(&pending.display().to_string()),
            "expected pending path in message: {message}"
        );
        // Without the record the app would open an empty library beside the old one.
        assert!(message.contains("0.5.9"), "{message}");
        assert!(!message.contains("aside"), "{message}");
        assert!(pending_move_from(None, Some(OsString::new()), Some(settings.clone())).is_some());

        // Explicit --data-dir or nonempty AGENT_INTERFACE_DATA_DIR bypasses the default-launch stop.
        assert_eq!(
            pending_move_from(Some(root.path()), None, Some(settings.clone())),
            None
        );
        assert_eq!(
            pending_move_from(None, Some(OsString::from("/custom")), Some(settings)),
            None
        );
    }
}
