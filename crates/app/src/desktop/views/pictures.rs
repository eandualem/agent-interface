//! A picture of each document's page as the person last opened it, shown on
//! its pinned card. The pictures are PNG files in `agent-interface/pictures/`
//! beside the settings, listed in `pictures.json` there. They copy what was
//! on screen, stay on this computer, and are never part of Agent Backbone.
//!
//! One picture is kept per document, by profile and `document_id`, with the
//! digest of the revision it shows, so a card can say when its picture is of
//! an earlier version. At most [`CAP`] pictures are kept, none larger than
//! [`LIMIT`]: past that the oldest goes, a document that is not pinned
//! before any pinned one.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

use agent_interface_roster::views::DocumentMetadata;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// How many pictures are kept.
const CAP: usize = 64;

/// The largest picture kept, in bytes: several times a page of text and
/// tables, so only a page that is mostly photographs goes without.
const LIMIT: usize = 4 * 1024 * 1024;

/// How wide a picture is taken, in points.
pub(super) const WIDTH: f32 = 600.;

/// A picture's height for each unit of its width: the top of the page, a
/// little taller than a card's cover, so the cover is filled at any card
/// width and cut only at its bottom.
pub(super) const RATIO: f32 = 0.6;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
struct Picture {
    /// The digest of the revision's stored HTML.
    sha256: String,
    /// The file's name in the pictures folder.
    file: String,
    /// When it was taken, in milliseconds since 1970.
    at: u64,
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Pictures {
    /// Each document's picture by profile and document ID.
    documents: BTreeMap<String, Picture>,
}

impl Pictures {
    /// Keep `picture` for `key`, dropping the oldest past the cap: those
    /// `pinned` does not hold first, `picture` itself among them, so a
    /// document that is not pinned never puts out a pinned one's picture.
    /// Returns whether `picture` is kept.
    fn put(&mut self, key: &str, picture: Picture, pinned: impl Fn(&str) -> bool) -> bool {
        let file = picture.file.clone();
        self.documents.insert(key.to_owned(), picture);
        while self.documents.len() > CAP {
            let oldest = |held: bool| {
                self.documents
                    .iter()
                    .filter(|(other, _)| pinned(other) == held)
                    .min_by_key(|(_, picture)| picture.at)
                    .map(|(other, _)| other.clone())
            };
            let Some(out) = oldest(false).or_else(|| oldest(true)) else {
                break;
            };
            self.documents.remove(&out);
        }
        self.documents
            .get(key)
            .is_some_and(|kept| kept.file == file)
    }
}

static PICTURES: LazyLock<Mutex<Pictures>> = LazyLock::new(|| {
    let read = crate::desktop::settings::path()
        .and_then(|path| std::fs::read(path.with_file_name("pictures.json")).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    Mutex::new(read.unwrap_or_default())
});

fn lock() -> std::sync::MutexGuard<'static, Pictures> {
    PICTURES.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// The pictures folder, beside the settings.
fn directory() -> Option<PathBuf> {
    static DIRECTORY: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
        crate::desktop::settings::path().map(|path| path.with_file_name("pictures"))
    });
    DIRECTORY.clone()
}

fn key(origin_key: &str, document_id: &str) -> String {
    format!("{origin_key}|{document_id}")
}

/// A file name for `key`'s picture taken at `at`: the key is not a name a
/// folder can hold, so its digest stands for it.
fn name(key: &str, at: u64) -> String {
    let digest = Sha256::digest(key.as_bytes());
    let mut name = String::with_capacity(64);
    for byte in &digest[..12] {
        name.push_str(&format!("{byte:02x}"));
    }
    format!("{name}-{at}.png")
}

/// Whether `file` is a picture's name and nothing else: the list is a file
/// anyone could have written, and it must not lead out of the folder.
fn plain(file: &str) -> bool {
    file.ends_with(".png")
        && !file.starts_with('.')
        && file
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.')
}

/// Told when a picture is taken, so the lists that show pictures, observing
/// this, redraw at once.
#[derive(Default)]
pub(super) struct Taken;
impl gpui::Global for Taken {}

/// Tell the lists a picture was taken, and let go of the ones it replaced.
pub(super) fn taken(gone: Vec<PathBuf>, cx: &mut gpui::App) {
    for path in gone {
        gpui::ImageSource::from(path).remove_asset(cx);
    }
    cx.default_global::<Taken>();
}

/// Keep `png` as the picture of `metadata`'s document, as opened under the
/// profile `origin_key`. It writes files, so it runs off the main thread.
/// Returns the pictures no longer kept, or `None` when this one was not kept.
pub(super) fn keep(
    origin_key: &str,
    metadata: &DocumentMetadata,
    png: &[u8],
) -> Option<Vec<PathBuf>> {
    static WRITE: Mutex<()> = Mutex::new(());
    if png.len() > LIMIT || !png.starts_with(PNG) {
        return None;
    }
    let directory = directory()?;
    // One at a time: the list is changed, written and the folder swept
    // against it as one step, and a later picture is taken later.
    let _write = WRITE.lock().unwrap_or_else(|poison| poison.into_inner());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64);
    let key = key(origin_key, &metadata.document_id);
    // The list as it will be; it is shown only once it is written.
    let mut next = lock().clone();
    let at = later(now, next.documents.get(&key));
    let file = name(&key, at);
    let picture = Picture {
        sha256: metadata.content_sha256.clone(),
        file: file.clone(),
        at,
    };
    if !next.put(&key, picture, super::pins::holds_document) {
        return None;
    }
    if let Err(error) = write(&directory, &file, png) {
        tracing::warn!(event = "picture_save_failed", %error, "Could not keep a document's picture");
        return None;
    }
    // The list is written before any file it named goes: should that fail,
    // or the app stop first, the list read next names files still there.
    if let Err(error) = commit(&directory, &next) {
        tracing::warn!(event = "picture_save_failed", %error, "Could not save pictures.json");
        let _ = std::fs::remove_file(directory.join(&file));
        return None;
    }
    let kept: Vec<String> = next
        .documents
        .values()
        .map(|picture| picture.file.clone())
        .collect();
    *lock() = next;
    Some(sweep(&directory, &kept))
}

/// When a picture taken at `now` is stamped: after the one it replaces, so
/// its file never takes the name of a file the written list still names
/// (two pictures in one millisecond, or a clock set back).
fn later(now: u64, previous: Option<&Picture>) -> u64 {
    previous.map_or(now, |previous| now.max(previous.at.saturating_add(1)))
}

/// Write `pictures` as `pictures.json` beside the pictures folder, at once.
fn commit(directory: &Path, pictures: &Pictures) -> std::io::Result<()> {
    let path = directory.with_file_name("pictures.json");
    let json = serde_json::to_vec(pictures)?;
    let temporary = directory.with_file_name(format!(".pictures.json.{}.new", std::process::id()));
    let written =
        std::fs::write(&temporary, json).and_then(|()| std::fs::rename(&temporary, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// Write `png` as `file` in `directory`, for this person only.
fn write(directory: &Path, file: &str, png: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(directory)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
        options.mode(0o600);
    }
    let temporary = directory.join(format!(".{file}.new"));
    let written = options
        .open(&temporary)
        .and_then(|mut to| to.write_all(png))
        .and_then(|()| std::fs::rename(&temporary, directory.join(file)));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// Remove every file in the pictures folder the list does not name: a
/// picture replaced or past the cap, or one left by a write that never
/// finished. Returns the pictures removed.
fn sweep(directory: &Path, kept: &[String]) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_none_or(|name| !kept.iter().any(|kept| kept == name))
        })
        .map(|entry| entry.path())
        .filter(|path| std::fs::remove_file(path).is_ok())
        .collect()
}

/// The picture kept of a document.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Shot {
    pub path: PathBuf,
    /// Whether it shows the revision asked about, and not an earlier one.
    pub current: bool,
}

/// Scoped batch lookup for one precomputed profile origin key.
pub(super) struct Lookup<'a> {
    pictures: &'a Pictures,
    origin: &'a str,
    directory: Option<PathBuf>,
}

impl Lookup<'_> {
    /// The picture kept of `metadata`'s document, if any.
    pub(super) fn of(&self, metadata: &DocumentMetadata) -> Option<Shot> {
        let picture = self
            .pictures
            .documents
            .get(&key(self.origin, &metadata.document_id))?;
        if !plain(&picture.file) {
            return None;
        }
        Some(Shot {
            path: self.directory.as_ref()?.join(&picture.file),
            current: picture.sha256 == metadata.content_sha256,
        })
    }
}

/// Run a short batch of lookups under one lock.
pub(super) fn lookup<R>(origin_key: &str, f: impl FnOnce(&Lookup<'_>) -> R) -> R {
    let guard = lock();
    f(&Lookup {
        pictures: &guard,
        origin: origin_key,
        directory: directory(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata(document: &str, sha256: &str) -> DocumentMetadata {
        serde_json::from_value(serde_json::json!({
            "id": 7,
            "document_id": document,
            "author_id": "b".repeat(32),
            "author_name": "worker",
            "title": "Plan",
            "created_at": "2026-11-28T10:00:00Z",
            "content_bytes": 2,
            "content_sha256": sha256,
        }))
        .unwrap()
    }

    fn picture(file: &str, at: u64) -> Picture {
        Picture {
            sha256: "0".repeat(64),
            file: file.into(),
            at,
        }
    }

    #[test]
    fn a_picture_belongs_to_one_profile_and_says_which_revision_it_shows() {
        let mut pictures = Pictures::default();
        pictures.put(&key("a", "doc"), picture("one-1.png", 1), |_| false);
        let restored: Pictures =
            serde_json::from_slice(&serde_json::to_vec(&pictures).unwrap()).unwrap();
        let lookup = |origin: &'static str| Lookup {
            pictures: &restored,
            origin,
            directory: Some(PathBuf::from("/pictures")),
        };
        let shown = lookup("a").of(&metadata("doc", &"0".repeat(64))).unwrap();
        assert_eq!(shown.path, PathBuf::from("/pictures/one-1.png"));
        assert!(shown.current);
        // A corrected document keeps the picture, marked as an earlier one.
        let earlier = lookup("a").of(&metadata("doc", &"1".repeat(64))).unwrap();
        assert!(!earlier.current);
        assert_eq!(lookup("a").of(&metadata("other", &"0".repeat(64))), None);
        assert_eq!(lookup("b").of(&metadata("doc", &"0".repeat(64))), None);
    }

    #[test]
    fn a_new_picture_replaces_the_documents_earlier_one() {
        let mut pictures = Pictures::default();
        pictures.put("a|doc", picture("one-1.png", 1), |_| false);
        pictures.put("a|doc", picture("one-2.png", 2), |_| false);
        assert_eq!(pictures.documents.len(), 1);
        assert_eq!(pictures.documents["a|doc"].file, "one-2.png");
    }

    #[test]
    fn a_new_picture_never_takes_the_name_of_the_one_it_replaces() {
        assert_eq!(later(5, None), 5);
        assert_eq!(later(9, Some(&picture("one-5.png", 5))), 9);
        // Same millisecond, or a clock set back: stamped after the last.
        let previous = picture("one-5.png", 5);
        for now in [5, 3] {
            let at = later(now, Some(&previous));
            assert_eq!(at, 6);
            assert_ne!(name("a|doc", at), name("a|doc", previous.at));
        }
    }

    #[test]
    fn past_the_cap_the_oldest_goes_and_a_pinned_document_goes_last() {
        let mut pictures = Pictures::default();
        // The oldest is pinned; the next oldest is not.
        let pinned = |key: &str| key == "a|0";
        for at in 0..CAP as u64 {
            pictures.put(
                &format!("a|{at}"),
                picture(&format!("p-{at}.png"), at),
                pinned,
            );
        }
        assert_eq!(pictures.documents.len(), CAP);
        pictures.put("a|new", picture("p-new.png", 1000), pinned);
        assert_eq!(pictures.documents.len(), CAP);
        assert!(pictures.documents.contains_key("a|0"));
        assert!(!pictures.documents.contains_key("a|1"));
        assert!(pictures.documents.contains_key("a|new"));
        // With every other one pinned, the oldest pinned goes, never the new one.
        let mut pictures = Pictures::default();
        for at in 0..=CAP as u64 {
            pictures.put(
                &format!("a|{at}"),
                picture(&format!("p-{at}.png"), at),
                |_| true,
            );
        }
        assert!(!pictures.documents.contains_key("a|0"));
        assert!(pictures.documents.contains_key(&format!("a|{CAP}")));
        // Full of pinned ones, a document that is not pinned is not kept,
        // and every pinned picture stays.
        let mut pictures = Pictures::default();
        let pinned = |key: &str| key != "a|new";
        for at in 0..CAP as u64 {
            assert!(pictures.put(
                &format!("a|{at}"),
                picture(&format!("p-{at}.png"), at),
                pinned,
            ));
        }
        assert!(!pictures.put("a|new", picture("p-new.png", 1000), pinned));
        assert_eq!(pictures.documents.len(), CAP);
        assert!(pictures.documents.contains_key("a|0"));
        assert!(!pictures.documents.contains_key("a|new"));
    }

    #[test]
    fn the_list_is_written_beside_the_folder() {
        let folder = tempfile::tempdir().unwrap();
        let directory = folder.path().join("pictures");
        std::fs::create_dir_all(&directory).unwrap();
        let mut pictures = Pictures::default();
        pictures.put("a|doc", picture("one-1.png", 1), |_| false);
        commit(&directory, &pictures).unwrap();
        let read: Pictures =
            serde_json::from_slice(&std::fs::read(folder.path().join("pictures.json")).unwrap())
                .unwrap();
        assert_eq!(read.documents, pictures.documents);
        // Nothing half-written is left beside it.
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn only_a_plain_picture_name_is_read_from_the_list() {
        assert!(plain(&name("a|doc", 5)));
        for file in [
            "../settings.png",
            "/etc/x.png",
            ".hidden.png",
            "a/b.png",
            "x.json",
        ] {
            assert!(!plain(file), "{file}");
        }
        let mut pictures = Pictures::default();
        pictures.put("a|doc", picture("../outside.png", 1), |_| false);
        let lookup = Lookup {
            pictures: &pictures,
            origin: "a",
            directory: Some(PathBuf::from("/pictures")),
        };
        assert_eq!(lookup.of(&metadata("doc", &"0".repeat(64))), None);
    }

    #[test]
    fn the_folder_keeps_only_the_pictures_the_list_names() {
        let folder = tempfile::tempdir().unwrap();
        let directory = folder.path().join("pictures");
        write(&directory, "kept-1.png", PNG).unwrap();
        write(&directory, "replaced-1.png", PNG).unwrap();
        std::fs::write(directory.join(".unfinished-2.png.new"), b"half").unwrap();
        let gone = sweep(&directory, &["kept-1.png".to_owned()]);
        assert_eq!(gone.len(), 2);
        let left: Vec<_> = std::fs::read_dir(&directory)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert_eq!(left, ["kept-1.png"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&directory), 0o700);
            assert_eq!(mode(&directory.join("kept-1.png")), 0o600);
        }
    }
}
