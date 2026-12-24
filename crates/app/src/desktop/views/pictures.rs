//! A picture of each document's page as the person last opened it, shown on
//! its pinned card. The pictures are PNG files in `agent-interface/pictures/`
//! beside the settings, listed in `pictures.json` there. They copy what was
//! on screen, stay on this computer, and are never part of Agent Interface Core.
//!
//! One picture is kept per document, by profile and `document_id`, with the
//! digest of the revision it shows, so a card can say when its picture is of
//! an earlier version, and the colours its page was in, so no card shows a
//! picture of another theme. At most [`CAP`] pictures are kept, none larger
//! than [`LIMIT`]: past that the oldest goes, a document that is not pinned
//! before any pinned one.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

use agent_interface_roster::views::DocumentMetadata;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::reading::page_colours;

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
    /// Whether a downscaled copy (`<stem>-slim.png`) sits beside `file`
    /// for slim cards.
    #[serde(default)]
    slim: bool,
    /// The page's colours, as [`page_colours`] gave them; none in a list
    /// written before they were noted.
    #[serde(default)]
    colours: Option<String>,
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

static PICTURES: LazyLock<Mutex<Pictures>> =
    LazyLock::new(|| Mutex::new(super::seen::load_beside_settings("pictures.json")));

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

/// The slim picture's file name, derived from the full picture's `<stem>.png`.
fn slim_name(file: &str) -> Option<String> {
    let stem = file.strip_suffix(".png")?;
    Some(format!("{stem}-slim.png"))
}

/// Width in pixels of the downscaled picture shown on slim cards (2x for
/// `list_slim_cover` points).
fn slim_width() -> u32 {
    (crate::desktop::design::tokens().size.list_slim_cover * 2.0)
        .round()
        .max(1.0) as u32
}

/// Area-average `png` down to `width` pixels wide, keeping its aspect ratio.
/// Returns `None` if decoding, resizing, or encoding fails, or if the image is
/// already at most `width` pixels wide.
fn render_slim(png: &[u8], width: u32) -> Option<Vec<u8>> {
    if width == 0 {
        return None;
    }
    let decoded = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    let (src_w, src_h) = (decoded.width(), decoded.height());
    if src_w == 0 || src_h == 0 || src_w <= width {
        return None;
    }
    let height = ((u64::from(src_h) * u64::from(width) + u64::from(src_w) / 2) / u64::from(src_w))
        .max(1) as u32;
    let scaled = decoded.thumbnail_exact(width, height);
    let mut out = Vec::new();
    scaled
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(out)
}

/// Every file name in the pictures folder that `pictures` retains.
fn kept_files(pictures: &Pictures) -> Vec<String> {
    let mut kept = Vec::with_capacity(pictures.documents.len() * 2);
    for picture in pictures.documents.values() {
        kept.push(picture.file.clone());
        if picture.slim
            && let Some(slim) = slim_name(&picture.file)
        {
            kept.push(slim);
        }
    }
    kept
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
/// profile `origin_key` in the page's `colours`. It writes files, so it runs
/// off the main thread.
/// Returns the pictures no longer kept, or `None` when this one was not kept.
pub(super) fn keep(
    origin_key: &str,
    metadata: &DocumentMetadata,
    colours: String,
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
        slim: false,
        colours: Some(colours),
    };
    if !next.put(&key, picture, super::pins::holds_document) {
        return None;
    }
    if let Err(error) = write(&directory, &file, png) {
        tracing::warn!(event = "picture_save_failed", %error, "Could not keep a document's picture");
        return None;
    }
    let mut wrote_slim = None;
    if let Some(slim_file) = slim_name(&file)
        && let Some(slim_png) = render_slim(png, slim_width())
    {
        match write(&directory, &slim_file, &slim_png) {
            Ok(()) => {
                if let Some(kept) = next.documents.get_mut(&key) {
                    kept.slim = true;
                }
                wrote_slim = Some(slim_file);
            }
            Err(error) => {
                tracing::warn!(
                    event = "picture_slim_save_failed",
                    %error,
                    "Could not keep a document's slim picture"
                );
            }
        }
    }
    // The list is written before any file it named goes: should that fail,
    // or the app stop first, the list read next names files still there.
    if let Err(error) = commit(&directory, &next) {
        tracing::warn!(event = "picture_save_failed", %error, "Could not save pictures.json");
        let _ = std::fs::remove_file(directory.join(&file));
        if let Some(slim_file) = wrote_slim {
            let _ = std::fs::remove_file(directory.join(slim_file));
        }
        return None;
    }
    let kept = kept_files(&next);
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
    /// Downscaled copy for slim cards, when one sits beside `path`.
    pub slim: Option<PathBuf>,
    /// Whether it shows the revision asked about, and not an earlier one.
    pub current: bool,
}

/// Scoped batch lookup for one precomputed profile origin key.
pub(super) struct Lookup<'a> {
    pictures: &'a Pictures,
    origin: &'a str,
    directory: Option<PathBuf>,
    /// The colours a page has now.
    colours: String,
}

impl Lookup<'_> {
    /// The picture kept of `metadata`'s document, if any in the colours a
    /// page has now. One in others stays kept, for when they are back; one
    /// whose colours were never noted is shown as it is.
    pub(super) fn of(&self, metadata: &DocumentMetadata) -> Option<Shot> {
        let picture = self
            .pictures
            .documents
            .get(&key(self.origin, &metadata.document_id))?;
        let other = |colours: &String| *colours != self.colours;
        if !plain(&picture.file) || picture.colours.as_ref().is_some_and(other) {
            return None;
        }
        let directory = self.directory.as_ref()?;
        let slim = if picture.slim {
            slim_name(&picture.file).map(|name| directory.join(name))
        } else {
            None
        };
        Some(Shot {
            path: directory.join(&picture.file),
            slim,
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
        colours: page_colours(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::design::{builtin, set_theme, with_quick};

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
            slim: false,
            colours: None,
        }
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
            colours: String::new(),
        };
        assert_eq!(lookup.of(&metadata("doc", &"0".repeat(64))), None);
    }

    #[test]
    fn a_picture_is_shown_only_in_the_colours_it_was_taken_in() {
        let document = metadata("doc", &"0".repeat(64));
        let shown = || lookup("a", |pictures| pictures.of(&document)).is_some();
        keep("a", &document, page_colours(), PNG).expect("the picture was not kept");
        assert!(shown());
        assert!(with_quick(shown), "a quick view has the theme's pictures");

        set_theme(builtin(true).clone());
        assert!(!shown(), "a picture taken in Dark shows in Light");
        set_theme(builtin(false).clone());
        assert!(shown(), "back in Dark its picture is gone");
    }

    #[test]
    fn a_picture_listed_without_its_colours_is_shown_in_any() {
        // As 0.5.5 wrote it.
        let list = r#"{"documents":{"a|doc":{"sha256":"0","file":"b-1.png","at":1}}}"#;
        *lock() = serde_json::from_str(list).unwrap();
        let document = metadata("doc", "0");
        for light in [false, true] {
            set_theme(builtin(light).clone());
            assert!(lookup("a", |pictures| pictures.of(&document)).is_some());
        }
    }

    #[test]
    fn slim_picture_averages_fine_stripes() {
        let mut stripes = image::RgbImage::new(1200, 720);
        for (x, _, pixel) in stripes.enumerate_pixels_mut() {
            let value = if x % 2 == 0 { 0 } else { 255 };
            *pixel = image::Rgb([value, value, value]);
        }
        let mut png = Vec::new();
        stripes
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();

        let width = slim_width();
        let slim_bytes = render_slim(&png, width).expect("slim PNG was not generated");
        let slim = image::load_from_memory_with_format(&slim_bytes, image::ImageFormat::Png)
            .expect("slim output is not a valid PNG")
            .to_rgb8();
        let expected_height = ((720 * u64::from(width) + 600) / 1200) as u32;
        assert_eq!((slim.width(), slim.height()), (width, expected_height));
        for (x, y, pixel) in slim.enumerate_pixels() {
            for channel in pixel.0 {
                assert!(
                    (95..=160).contains(&channel),
                    "pixel ({x}, {y}) = {:?} looks aliased instead of area-averaged",
                    pixel.0
                );
            }
        }
        assert_eq!(render_slim(b"not a png", width), None);
    }

    #[test]
    fn sweep_keeps_and_evicts_both_full_and_slim_pictures() {
        let dir = tempfile::tempdir().unwrap();
        let mut pictures = Pictures::default();
        pictures.put(
            "a|with-slim",
            Picture {
                slim: true,
                ..picture("aaa-1.png", 1)
            },
            |_| false,
        );
        pictures.put("a|no-slim", picture("bbb-1.png", 2), |_| false);

        for file in [
            "aaa-1.png",
            "aaa-1-slim.png",
            "bbb-1.png",
            "bbb-1-slim.png",
            "ccc-1.png",
            "ccc-1-slim.png",
        ] {
            std::fs::write(dir.path().join(file), PNG).unwrap();
        }

        let removed = sweep(dir.path(), &kept_files(&pictures));
        let mut removed_names: Vec<String> = removed
            .iter()
            .map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())
            .collect();
        removed_names.sort();
        assert_eq!(
            removed_names,
            vec!["bbb-1-slim.png", "ccc-1-slim.png", "ccc-1.png"]
        );
        assert!(dir.path().join("aaa-1.png").exists());
        assert!(dir.path().join("aaa-1-slim.png").exists());
        assert!(dir.path().join("bbb-1.png").exists());

        let lookup = Lookup {
            pictures: &pictures,
            origin: "a",
            directory: Some(dir.path().to_path_buf()),
            colours: String::new(),
        };
        let with_slim = lookup
            .of(&metadata("with-slim", &"0".repeat(64)))
            .expect("missing with-slim shot");
        assert_eq!(with_slim.path, dir.path().join("aaa-1.png"));
        assert_eq!(with_slim.slim, Some(dir.path().join("aaa-1-slim.png")));
        let no_slim = lookup
            .of(&metadata("no-slim", &"0".repeat(64)))
            .expect("missing no-slim shot");
        assert_eq!(no_slim.path, dir.path().join("bbb-1.png"));
        assert_eq!(no_slim.slim, None);
    }
}
