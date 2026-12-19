//! Notes: a pad of notes kept on this computer beside the settings, in
//! `agent-interface/notes.json`, opened from the status row. A note is kept
//! as it is typed. Dragged onto an agent in the Agents list, it is sent to
//! that agent through Agent Interface Core, and stays here.

use std::{
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use agent_interface_roster::feedback::Outcome;
use chrono::{Datelike, Local, TimeZone};
use gpui::{
    App, Context, Entity, EntityId, EventEmitter, SharedString, Subscription, Task, WeakEntity,
    Window, div, prelude::*, px,
};
use serde::{Deserialize, Serialize};

use super::{
    Browser, components as ui,
    design::{colors, tokens},
    name::{NameEvent, NameField, PastedImages},
    views,
};

const FILE: &str = "notes.json";

/// The folder beside `notes.json` where the notes' images are kept.
const IMAGES: &str = "notes-images";
/// The file every copy of the app locks while it checks and writes the
/// notes.
const LOCK: &str = "notes.lock";

/// How long typing goes on before what was typed is written.
const SAVE_AFTER: Duration = Duration::from_millis(400);

/// The most images one paste or drop puts in a note.
const IMAGES_AT_ONCE: usize = 10;

/// The most thumbnails an open note draws, so a note of many images holds
/// only a few in memory.
const THUMBS_KEPT: usize = 24;

/// How long a word about what just happened stays under the list.
const FLASH_FOR: Duration = Duration::from_secs(5);

/// One note.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Note {
    pub id: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// When it was last edited, in seconds since the epoch.
    #[serde(default)]
    pub edited: i64,
    /// The agent it was last sent to.
    #[serde(default)]
    pub sent: Option<String>,
    /// Its images, each standing in its text where `[Image #id]` is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<NoteImage>,
}

/// An image in a note, kept as a file in [`IMAGES`].
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct NoteImage {
    pub id: u32,
    /// Its file's name in [`IMAGES`].
    pub file: String,
}

/// What stands in a note's text where image `n` is.
fn token(n: u32) -> String {
    format!("[Image #{n}]")
}

/// The images named in `text`, as `[Image #n]`: where each name stands and
/// its number, in order.
fn named_images(text: &str) -> impl Iterator<Item = (std::ops::Range<usize>, u32)> + '_ {
    const OPEN: &str = "[Image #";
    text.match_indices(OPEN).filter_map(move |(at, _)| {
        let digits = &text[at + OPEN.len()..];
        let length = digits.bytes().take_while(u8::is_ascii_digit).count();
        let n = digits[..length].parse().ok()?;
        digits[length..]
            .starts_with(']')
            .then(|| (at..at + OPEN.len() + length + 1, n))
    })
}

/// Where the notes' image `file` is kept: only a plain name in the folder,
/// so a file named in an edited `notes.json` can't point anywhere else.
fn image_path(file: &str) -> Option<std::path::PathBuf> {
    let plain = !file.is_empty()
        && !file.starts_with('.')
        && !file.contains(['/', '\\'])
        && !file.chars().any(char::is_control);
    plain
        .then(path)
        .flatten()
        .map(|path| path.with_file_name(IMAGES).join(file))
}

/// The name of image `n` of note `note`, kept as `kind`: the note and the
/// number are in it, so an image an older app left out of `notes.json` is
/// found again from its name in the text.
fn image_file(note: u64, n: u32, kind: &str) -> String {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!("{note}-{n}-{stamp}.{kind}")
}

/// The note, number and time of an image file this app named.
fn image_of(file: &str) -> Option<(u64, u32, u128)> {
    let (stem, kind) = file.rsplit_once('.')?;
    let mut parts = stem.splitn(3, '-');
    let (note, n, stamp) = (parts.next()?, parts.next()?, parts.next()?);
    let plain = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if !plain(note) || !plain(n) || !plain(stamp) || kind.is_empty() {
        return None;
    }
    kind.bytes()
        .all(|b| b.is_ascii_alphanumeric())
        .then(|| Some((note.parse().ok()?, n.parse().ok()?, stamp.parse().ok()?)))
        .flatten()
}

/// `path` quoted as a dropped file is, so a terminal takes it whole; none
/// when the terminal could not be given it as it is.
fn quoted(path: &std::path::Path) -> Option<String> {
    let path = path.to_str()?;
    (!path.chars().any(char::is_control)).then(|| format!("'{}'", path.replace('\'', "'\\''")))
}

impl Note {
    fn is_empty(&self) -> bool {
        self.title.trim().is_empty() && self.body.trim().is_empty()
    }

    /// Its title, else its first line.
    pub(super) fn name(&self) -> String {
        match self.title.trim() {
            "" => self
                .body
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("New note")
                .to_owned(),
            title => title.to_owned(),
        }
    }

    /// What the list shows under its name: the text after what names it.
    fn preview(&self) -> String {
        let untitled = self.title.trim().is_empty();
        let rest = if untitled {
            self.body
                .trim()
                .lines()
                .skip(1)
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            self.body.clone()
        };
        let rest = rest.split_whitespace().collect::<Vec<_>>().join(" ");
        match (rest.is_empty(), untitled) {
            (false, _) => rest,
            (true, true) => "no name yet".into(),
            (true, false) => "No text yet".into(),
        }
    }

    /// Its title and text, as a chat message carries them, with its images
    /// still named where they stand.
    pub(super) fn text(&self) -> String {
        self.titled(self.body.trim())
    }

    fn titled(&self, body: &str) -> String {
        match self.title.trim() {
            "" => body.to_owned(),
            title => format!("Note: {title}\n\n{body}").trim_end().to_owned(),
        }
    }

    /// What an agent or a terminal receives: the text, with each image's
    /// file, quoted, where the image stands. A name with no file it can
    /// give stays as it is.
    pub(super) fn message(&self) -> String {
        let body = self.body.trim();
        let mut message = String::with_capacity(body.len());
        let mut from = 0;
        for (at, n) in named_images(body) {
            let file = self
                .image(n)
                .and_then(|image| image_path(&image.file))
                .and_then(|path| quoted(&path));
            if let Some(file) = file {
                message.push_str(&body[from..at.start]);
                message.push_str(&file);
                from = at.end;
            }
        }
        message.push_str(&body[from..]);
        self.titled(&message)
    }

    fn image(&self, n: u32) -> Option<&NoteImage> {
        self.images.iter().find(|image| image.id == n)
    }

    /// A removed marker can still have a saved file for undo.
    pub(super) fn has_images(&self) -> bool {
        named_images(&self.body).any(|(_, n)| self.image(n).is_some())
    }

    /// Its images, in the order they stand in its text, each once.
    fn placed_images(&self) -> Vec<&NoteImage> {
        let mut placed: Vec<&NoteImage> = Vec::new();
        for (_, n) in named_images(&self.body) {
            if let Some(image) = self.image(n)
                && !placed.iter().any(|kept| kept.id == n)
            {
                placed.push(image);
            }
        }
        placed
    }

    /// The numbers the next `count` images put in it get, past every image
    /// it holds, every name in `text` (its text as being edited) and every
    /// image still being added to it; none when they would run out.
    fn next_images(&self, text: &str, count: usize) -> Option<Vec<u32>> {
        let adding = lock(&ADDING);
        let top = self
            .images
            .iter()
            .map(|image| image.id)
            .chain(named_images(text).map(|(_, n)| n))
            .chain(
                adding
                    .iter()
                    .filter(|(note, _)| *note == self.id)
                    .map(|(_, n)| *n),
            )
            .max()
            .unwrap_or(0);
        let last = top.checked_add(u32::try_from(count).ok()?)?;
        Some((top + 1..=last).collect())
    }

    /// Its images' files, in the order they stand in its text.
    pub(super) fn image_files(&self) -> Vec<std::path::PathBuf> {
        self.placed_images()
            .into_iter()
            .filter_map(|image| image_path(&image.file))
            .collect()
    }

    fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || format!("{}\n{}", self.title, self.body)
                .to_lowercase()
                .contains(&query)
    }
}

/// Every note, the one edited last first.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
struct Book {
    #[serde(default)]
    next: u64,
    #[serde(default)]
    notes: Vec<Note>,
}

impl Book {
    fn get(&self, id: u64) -> Option<&Note> {
        self.notes.iter().find(|note| note.id == id)
    }

    /// A new note, first; its ID.
    fn add(&mut self, title: &str, body: &str, now: i64) -> u64 {
        let id = self
            .notes
            .iter()
            .map(|note| note.id)
            .max()
            .unwrap_or(0)
            .max(self.next)
            + 1;
        self.next = id;
        self.notes.insert(
            0,
            Note {
                id,
                title: title.to_owned(),
                body: body.to_owned(),
                edited: now,
                sent: None,
                images: Vec::new(),
            },
        );
        id
    }

    /// Change what is given of note `id`, moving it first; whether it changed.
    fn edit(&mut self, id: u64, title: Option<&str>, body: Option<&str>, now: i64) -> bool {
        let Some(at) = self.notes.iter().position(|note| note.id == id) else {
            return false;
        };
        let note = &self.notes[at];
        if title.is_none_or(|title| title == note.title)
            && body.is_none_or(|body| body == note.body)
        {
            return false;
        }
        let mut note = self.notes.remove(at);
        if let Some(title) = title {
            note.title = title.to_owned();
        }
        if let Some(body) = body {
            // Its images stay while it is open: a name cut and pasted back
            // still finds its image. The next load drops those not named.
            note.body = body.to_owned();
        }
        note.edited = now;
        self.notes.insert(0, note);
        true
    }

    /// Take note `id` out, with where it was.
    fn remove(&mut self, id: u64) -> Option<(usize, Note)> {
        let at = self.notes.iter().position(|note| note.id == id)?;
        Some((at, self.notes.remove(at)))
    }

    fn restore(&mut self, at: usize, note: Note) {
        if self.get(note.id).is_none() {
            self.notes.insert(at.min(self.notes.len()), note);
        }
    }

    /// Image `file` in note `id`, standing where `[Image #n]` is in its
    /// text; whether the note is there to take it.
    fn add_image(&mut self, id: u64, n: u32, file: &str) -> bool {
        let Some(note) = self.notes.iter_mut().find(|note| note.id == id) else {
            return false;
        };
        note.images.retain(|image| image.id != n);
        note.images.push(NoteImage {
            id: n,
            file: file.to_owned(),
        });
        true
    }

    /// Settle each note's images as loaded: one no longer named in its text
    /// is dropped, and one named but left out of the list, as an older app
    /// saving the file does, is found again among `files` by its name.
    /// `only` settles that note alone, as one brought back by Undo, whose
    /// images not named now stay, as in an open note.
    fn settle_images(&mut self, only: Option<u64>, files: impl FnOnce() -> Vec<String>) {
        let mut files = Some(files);
        let mut found: Vec<String> = Vec::new();
        for note in &mut self.notes {
            if only.is_some_and(|only| only != note.id) {
                continue;
            }
            let Note { body, images, .. } = note;
            if only.is_none() {
                images.retain(|image| named_images(body).any(|(_, n)| n == image.id));
            }
            for (_, n) in named_images(body) {
                if images.iter().any(|image| image.id == n) {
                    continue;
                }
                if let Some(files) = files.take() {
                    found = files();
                }
                // The newest, should an earlier one of that number remain.
                if let Some(file) = found
                    .iter()
                    .filter_map(|file| Some((file, image_of(file)?)))
                    .filter(|(_, (of, at, _))| (*of, *at) == (note.id, n))
                    .max_by_key(|(_, (_, _, stamp))| *stamp)
                    .map(|(file, _)| file)
                {
                    images.push(NoteImage {
                        id: n,
                        file: file.clone(),
                    });
                }
            }
        }
    }

    fn sent(&mut self, id: u64, agent: &str) {
        if let Some(note) = self.notes.iter_mut().find(|note| note.id == id) {
            note.sent = Some(agent.to_owned());
        }
    }
}

static BOOK: LazyLock<Mutex<Book>> = LazyLock::new(|| {
    // Taken before the read: a file another copy writes between the two is
    // then seen as changed and kept aside, never taken as the one read.
    *lock(&ON_DISK) = path().and_then(|path| stamp(&path));
    let (mut book, writable) =
        path().map_or_else(|| (Book::default(), true), |path| load_from(&path));
    KEEP_OFF.store(!writable, Ordering::SeqCst);
    book.settle_images(None, image_files);
    // Notes read whole are what the images are swept against: none after a
    // file kept aside as unreadable, or with no notes at all.
    if writable && !book.notes.is_empty() {
        sweep_images(&book);
    }
    Mutex::new(book)
});
/// `notes.json` could not be read nor kept aside: it is never written over.
static KEEP_OFF: AtomicBool = AtomicBool::new(false);
/// `notes.json` as this app last read or wrote it, so a file written since
/// by another copy of the app is kept aside rather than written over.
static ON_DISK: Mutex<Option<Stamp>> = Mutex::new(None);
/// Images being read for a note, by note and number: their numbers are
/// taken, and the note is not carried anywhere until they are in it.
static ADDING: Mutex<Vec<(u64, u32)>> = Mutex::new(Vec::new());

/// Whether images are still being added to note `id`.
pub(super) fn adding_to(id: u64) -> bool {
    lock(&ADDING).iter().any(|(note, _)| *note == id)
}

/// The other copy's `notes.json` last kept aside, so it is kept only once.
static KEPT: Mutex<Option<Stamp>> = Mutex::new(None);
/// Why the last write failed, until one succeeds.
static UNSAVED: Mutex<Option<String>> = Mutex::new(None);
/// Changed since it was last written.
static DIRTY: AtomicBool = AtomicBool::new(false);
/// A write is waiting for typing to pause.
static SAVING: AtomicBool = AtomicBool::new(false);
static WRITE: Mutex<()> = Mutex::new(());

fn lock<T>(mutex: &'static Mutex<T>) -> std::sync::MutexGuard<'static, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn book() -> std::sync::MutexGuard<'static, Book> {
    lock(&BOOK)
}

/// When a file was last changed, how long it is and which file it is: each
/// write replaces the file, so a new one has a new inode however coarse the
/// disk's times.
type Stamp = (std::time::SystemTime, u64, u64);

fn stamp(path: &std::path::Path) -> Option<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len(), meta.ino()))
}

/// How long a save waits for another copy of the app to finish its own.
const LOCK_WAIT: Duration = Duration::from_secs(2);

/// Lock `notes.lock` beside `path`, owner-only, waiting at most `wait` for
/// another copy of the app to let it go.
fn lock_notes(path: &std::path::Path, wait: Duration) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path.with_file_name(LOCK))?;
    let until = std::time::Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(std::io::Error::other("another copy of the app is saving"));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        }
    }
}

/// Why the notes are not all on disk, said as the pad says it.
pub(super) fn unsaved() -> Option<String> {
    if KEEP_OFF.load(Ordering::SeqCst) {
        return Some("Not saved: notes.json can't be read, so it is left as it is".into());
    }
    lock(&UNSAVED).clone()
}

/// Flush dirty note edits before quitting or closing the last window,
/// serialized under `WRITE` so an in-flight debounced save settles first.
/// Returns `None` when no unsaved edits remain (including for an untouched
/// unreadable file), or the failure reason when dirty edits could not be
/// written.
pub(super) fn flush_for_quit() -> Option<String> {
    let _write = WRITE.lock().unwrap_or_else(|poison| poison.into_inner());
    write_now();
    if DIRTY.load(Ordering::SeqCst) {
        unsaved().or_else(|| Some("Not saved: notes could not be written".into()))
    } else {
        None
    }
}

/// Drop pending unsaved note edits after the user chooses Discard on quit or
/// last-window close, so `on_app_quit` will not retry the failed write.
pub(super) fn discard_unsaved() {
    let _write = WRITE.lock().unwrap_or_else(|poison| poison.into_inner());
    DIRTY.store(false, Ordering::SeqCst);
    *lock(&UNSAVED) = None;
}

/// Note `id` as it is now.
pub(super) fn note(id: u64) -> Option<Note> {
    book().get(id).cloned()
}

/// Write the notes once typing pauses, off the UI thread; the pads are
/// drawn again when whether that failed changes.
fn save_soon(cx: &mut App) {
    DIRTY.store(true, Ordering::SeqCst);
    if !SAVING.swap(true, Ordering::SeqCst) {
        cx.spawn(async move |cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            SAVING.store(false, Ordering::SeqCst);
            if cx.background_executor().spawn(async { flush() }).await {
                cx.update(|cx| cx.refresh_windows());
            }
        })
        .detach();
    }
}

/// Write what changed now, as when the app quits. Says whether why the
/// notes are not saved changed, as the pads say it.
pub(super) fn flush() -> bool {
    let _write = WRITE.lock().unwrap_or_else(|poison| poison.into_inner());
    // Compared while no other write runs, so one that waited here is not
    // judged by what the write before it left.
    let before = lock(&UNSAVED).clone();
    write_now();
    *lock(&UNSAVED) != before
}

/// [`flush`], holding the write.
fn write_now() {
    // Nothing changed, as when Notes was never opened: the file is not read.
    if !DIRTY.load(Ordering::SeqCst) {
        return;
    }
    let book = book();
    if KEEP_OFF.load(Ordering::SeqCst) || !DIRTY.swap(false, Ordering::SeqCst) {
        return;
    }
    let Some(path) = path() else {
        *lock(&UNSAVED) = Some("Not saved: no place for notes".into());
        DIRTY.store(true, Ordering::SeqCst);
        return;
    };
    let json = match serde_json::to_vec_pretty(&*book) {
        Ok(json) => json,
        Err(error) => {
            *lock(&UNSAVED) = Some(format!("Not saved: {error}"));
            DIRTY.store(true, Ordering::SeqCst);
            return;
        }
    };
    drop(book);
    // Held by one copy of the app at a time, from the check below to the
    // write, so two can't both pass the check and lose one's notes; not
    // written without it.
    let _shared = match lock_notes(&path, LOCK_WAIT) {
        Ok(file) => file,
        Err(error) => {
            *lock(&UNSAVED) = Some(format!("Not saved: {error}"));
            DIRTY.store(true, Ordering::SeqCst);
            return;
        }
    };
    // Another copy of the app wrote the file since: it is kept, not lost.
    let mut on_disk = lock(&ON_DISK);
    let theirs = stamp(&path);
    // A file kept already, as before a write that failed, is kept once.
    if theirs.is_some_and(|theirs| Some(theirs) != *on_disk) && *lock(&KEPT) != theirs {
        // Copied, not moved: notes.json stays whole if the write below fails.
        let kept = keep_aside(&path, "replaced", false);
        tracing::warn!(
            event = "notes_changed_elsewhere",
            kept = ?kept,
            "notes.json was written by another copy of the app"
        );
        if kept.is_ok() {
            *lock(&KEPT) = theirs;
        }
        if let Err(error) = kept {
            *lock(&UNSAVED) = Some(format!("Not saved: notes.json changed elsewhere ({error})"));
            DIRTY.store(true, Ordering::SeqCst);
            return;
        }
    }
    match views::seen::write_to(&path, FILE, &json) {
        Ok(()) => {
            *on_disk = stamp(&path);
            // Replaced now: a file with that stamp seen again is new to keep.
            *lock(&KEPT) = None;
            *lock(&UNSAVED) = None;
        }
        Err(error) => {
            // Tried again at the next pause or on quit.
            *lock(&UNSAVED) = Some(format!("Not saved: {error}"));
            DIRTY.store(true, Ordering::SeqCst);
        }
    }
}

fn path() -> Option<std::path::PathBuf> {
    super::settings::path().map(|path| path.with_file_name(FILE))
}

/// The names of the files in the notes' image folder.
fn image_files() -> Vec<String> {
    let Some(folder) = path().map(|path| path.with_file_name(IMAGES)) else {
        return Vec::new();
    };
    std::fs::read_dir(folder).map_or_else(
        |_| Vec::new(),
        |entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .collect()
        },
    )
}

/// How long an image file no note holds is kept, so one another copy of
/// the app has just written, or a deleted note's Undo, still finds it.
const UNHELD_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// Remove, off the UI thread, the image files this app named that no note
/// in `book` holds and that were last written over a day ago.
fn sweep_images(book: &Book) {
    let Some(folder) = path().map(|path| path.with_file_name(IMAGES)) else {
        return;
    };
    let held: std::collections::HashSet<String> = book
        .notes
        .iter()
        .flat_map(|note| note.images.iter().map(|image| image.file.clone()))
        .collect();
    std::thread::spawn(move || {
        // Notes kept aside, as replaced or unreadable, hold their images too:
        // any name written in one counts, read or not.
        // One that can't be read stops the sweep: nothing goes unseen.
        let kept = || -> std::io::Result<Vec<String>> {
            let parent = folder.parent().ok_or(std::io::ErrorKind::NotFound)?;
            let mut kept = Vec::new();
            for entry in std::fs::read_dir(parent)? {
                let entry = entry?;
                if entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with(&format!("{FILE}.")))
                {
                    let bytes = std::fs::read(entry.path())?;
                    kept.push(String::from_utf8_lossy(&bytes).into_owned());
                }
            }
            Ok(kept)
        };
        let Ok(kept) = kept() else {
            return;
        };
        let Ok(entries) = std::fs::read_dir(&folder) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            // The entry itself, never what a link points to.
            let old = entry.metadata().is_ok_and(|meta| {
                meta.is_file()
                    && meta
                        .modified()
                        .ok()
                        .and_then(|at| at.elapsed().ok())
                        .is_some_and(|age| age > UNHELD_FOR)
            });
            if old
                && image_of(&name).is_some()
                && !held.contains(&name)
                && !kept.iter().any(|copy| copy.contains(&name))
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    });
}

/// An image kept beside the notes: its file's name and its thumbnail.
type Kept = (String, std::sync::Arc<gpui::RenderImage>);

/// What became of the images of one paste or drop into note `id`, and the
/// text their names were put over.
struct Added {
    id: u64,
    kept: Vec<(u32, Result<Kept, String>)>,
    replaced: String,
    /// A space was put before the names, to stand apart from a word.
    apart: bool,
}

/// Hold `added`'s kept images in its note, and take out the names of those
/// that could not be kept, through `open`, the field showing the note, if
/// any; when none was kept, the text they were put over comes back. Returns
/// why one was refused and the thumbnails of those held.
fn place(
    added: Added,
    open: Option<&Entity<NameField>>,
    cx: &mut App,
) -> (Option<String>, Vec<Kept>) {
    let Added {
        id,
        kept,
        replaced,
        apart,
    } = added;
    lock(&ADDING).retain(|(note, n)| *note != id || !kept.iter().any(|(at, _)| at == n));
    let mut back = kept
        .iter()
        .all(|(_, kept)| kept.is_err())
        .then_some(replaced);
    let (mut refused, mut held) = (None, Vec::new());
    for (n, kept) in kept {
        match kept {
            // A note deleted meanwhile finds it again by name on Undo.
            Ok((file, thumb)) => {
                if book().add_image(id, n, &file) {
                    held.push((file, thumb));
                }
            }
            Err(why) => {
                refused = refused.or(Some(why));
                // Taking the whole paste back, the space put before it goes too.
                let name = token(n);
                let whole = back.is_some() && apart;
                let forms = [
                    whole.then(|| format!(" {name} ")),
                    whole.then(|| format!(" {name}")),
                    Some(format!("{name} ")),
                    Some(name),
                ];
                let with = back.clone().unwrap_or_default();
                let replaced = forms.into_iter().flatten().any(|form| match open {
                    Some(field) => {
                        field.update(cx, |field, cx| field.replace_first(&form, &with, cx))
                    }
                    None => note(id).is_some_and(|note| {
                        note.body.contains(&form)
                            && book().edit(
                                id,
                                None,
                                Some(&note.body.replacen(&form, &with, 1)),
                                now(),
                            )
                    }),
                });
                // What it replaced comes back once, where a name still was.
                if replaced {
                    back = None;
                }
            }
        }
    }
    (refused, held)
}

/// Read `source` as an image and keep it beside the notes as image `n` of
/// note `note`, or say why it can't be kept. Reads and writes files, so it
/// runs on an I/O worker.
fn keep_image(note: u64, n: u32, source: views::ImageSource) -> Result<Kept, String> {
    let picked = views::load_image(source)?;
    let kind = match picked.media_type {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    };
    let file = image_file(note, n, kind);
    let path = image_path(&file).ok_or_else(|| "Not kept: no place for notes".to_owned())?;
    views::seen::write_to(&path, &file, &picked.bytes)
        .map_err(|error| format!("Not kept: {error}"))?;
    Ok((file, picked.thumbnail))
}

/// The notes kept at `path`, and whether it may be written. A file there
/// that can't be read is first kept under another name, so the notes saved
/// next lose nothing; one that can't be moved either is left alone. It is
/// read again holding the lock before it is moved, so a copy of the app
/// that saved meanwhile keeps what it saved.
fn load_from(path: &std::path::Path) -> (Book, bool) {
    let read = || match std::fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Book::default()),
        Err(error) => Err(error.to_string()),
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
    };
    if let Ok(book) = read() {
        return (book, true);
    }
    // Tried once: this is read on the UI thread.
    let _shared = match lock_notes(path, Duration::ZERO) {
        Ok(file) => file,
        Err(error) => {
            tracing::warn!(event = "notes_unreadable", %error, "Could not lock notes.json");
            return (Book::default(), false);
        }
    };
    let error = match read() {
        Ok(book) => {
            // Saved meanwhile by another copy: this is the file read now.
            *lock(&ON_DISK) = stamp(path);
            return (book, true);
        }
        Err(error) => error,
    };
    let kept = keep_aside(path, "unreadable", true);
    tracing::warn!(
        event = "notes_unreadable",
        %error,
        kept = ?kept,
        "Could not read notes.json"
    );
    (Book::default(), kept.is_ok())
}

/// Keep the notes file at `path` under a new name beside it,
/// `notes.json.<why>-<seconds>[-<n>]`, never over one kept before. `moved`
/// takes the file itself away, named `<why>-<seconds>-<process>[-<n>]`;
/// otherwise a copy is kept and it stays, linked where the disk allows it.
fn keep_aside(
    path: &std::path::Path,
    why: &str,
    moved: bool,
) -> std::io::Result<std::path::PathBuf> {
    let at = match moved {
        true => format!("{}-{}", now(), std::process::id()),
        false => now().to_string(),
    };
    for n in 0..100 {
        let kept = path.with_file_name(match n {
            0 => format!("{FILE}.{why}-{at}"),
            n => format!("{FILE}.{why}-{at}-{n}"),
        });
        let done = if moved {
            // A rename replaces what it lands on, so the name is checked
            // first, and holds this process's ID: two copies of the app
            // moving files aside at once never land on one name.
            if kept.symlink_metadata().is_ok() {
                continue;
            }
            std::fs::rename(path, &kept)
        } else {
            match std::fs::hard_link(path, &kept) {
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => copy_new(path, &kept),
                linked => linked,
            }
        };
        match done {
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            done => return done.map(|()| kept),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// Copy `from` to a new, owner-only file `to`, on a disk without hard links;
/// nothing is left at `to` when the copy fails.
fn copy_new(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut source = std::fs::File::open(from)?;
    let mut target = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(to)?;
    let copied = std::io::copy(&mut source, &mut target).and_then(|_| target.sync_all());
    if copied.is_err() {
        let _ = std::fs::remove_file(to);
    }
    copied
}

/// Told when a note changes, so every window's pad shows it; `by` is the
/// pad that changed it, which shows it already, and `generation` counts
/// edits so a quit/close flow notices edits made while it waited.
#[derive(Default)]
struct Changed {
    by: Option<EntityId>,
    generation: u64,
}
impl gpui::Global for Changed {}

pub(super) fn edit_generation(cx: &App) -> u64 {
    cx.try_global::<Changed>().map_or(0, |c| c.generation)
}

fn changed(by: Option<EntityId>, cx: &mut App) {
    let generation = edit_generation(cx).wrapping_add(1);
    cx.set_global(Changed { by, generation });
    save_soon(cx);
}

/// Note `id` went to `agent`, whether or not its pad is still there.
pub(super) fn mark_sent(id: u64, agent: &str, cx: &mut App) {
    book().sent(id, agent);
    changed(None, cx);
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// When a note was edited, as the list says it: "now", "12m", "2h",
/// "yesterday", "Mon" or "7 Dec".
fn when(edited: i64, now: i64) -> String {
    let age = (now - edited).max(0);
    if age < 60 {
        return "now".into();
    }
    if age < 3_600 {
        return format!("{}m", age / 60);
    }
    let (Some(then), Some(today)) = (
        Local.timestamp_opt(edited, 0).single(),
        Local.timestamp_opt(now, 0).single(),
    ) else {
        return String::new();
    };
    let days = today.date_naive().num_days_from_ce() - then.date_naive().num_days_from_ce();
    match days {
        0 => format!("{}h", age / 3_600),
        1 => "yesterday".into(),
        2..=6 => then.format("%a").to_string(),
        _ => then.format("%-d %b").to_string(),
    }
}

/// A note being dragged onto an agent, or into an input to paste it.
#[derive(Clone)]
pub(super) struct NoteDrag {
    pub browser: EntityId,
    pub note: u64,
    name: String,
    from: WeakEntity<Browser>,
}

impl NoteDrag {
    /// What is pasted where the note is let go: the words an agent would
    /// be sent, each image's file where the image stands.
    /// None while images are still being added to it.
    pub(super) fn text(&self) -> Option<String> {
        self.ready().map(|note| note.message())
    }

    pub(super) fn ready(&self) -> Option<Note> {
        note(self.note).filter(|note| !note.is_empty() && !adding_to(self.note))
    }

    /// What a chat draft that takes images gets: its words, each image
    /// still named where it stands, and its images' files in that order to
    /// attach.
    pub(super) fn chat(&self) -> Option<(String, Vec<std::path::PathBuf>)> {
        let note = note(self.note).filter(|_| !adding_to(self.note))?;
        let (text, files) = (note.text(), note.image_files());
        (!text.is_empty() || !files.is_empty()).then_some((text, files))
    }

    /// It was pasted into the input it was let go on.
    pub(super) fn pasted(&self, window: &mut Window, cx: &mut App) {
        let _ = self
            .from
            .update(cx, |browser, cx| browser.note_pasted(window, cx));
    }

    /// The note is `over` input `input` at `at`, or has left it, so it
    /// says what letting go there does.
    pub(super) fn over_input(
        &self,
        input: EntityId,
        over: bool,
        at: gpui::Point<gpui::Pixels>,
        cx: &mut App,
    ) {
        // An empty note has nothing to paste.
        let over = over && self.ready().is_some();
        let _ = self.from.update(cx, |browser, cx| {
            browser.note_over_input(input, over, at, cx)
        });
    }
}

#[cfg(test)]
impl NoteDrag {
    pub(super) fn with_image_for_test(browser: &Entity<Browser>) -> Self {
        let mut book = book();
        let id = book.add("", "See [Image #1]", now());
        assert!(book.add_image(id, 1, "sample.png"));
        Self::for_test(browser, id)
    }

    /// Note `note` as `browser`'s pad drags it.
    pub(super) fn for_test(browser: &Entity<Browser>, note: u64) -> Self {
        Self {
            browser: browser.entity_id(),
            note,
            name: String::new(),
            from: browser.downgrade(),
        }
    }
}

#[cfg(test)]
impl NoteDrag {
    /// A new note, `title` over `body`, as a pad in no window drags it.
    pub(super) fn of_new_note_for_test(title: &str, body: &str) -> Self {
        Self {
            browser: EntityId::from(0u64),
            note: book().add(title, body, 0),
            name: title.to_owned(),
            from: WeakEntity::new_invalid(),
        }
    }
}

/// Every note, the one edited last first.
#[cfg(test)]
pub(super) fn all_for_test() -> Vec<Note> {
    book().notes.clone()
}

impl Render for NoteDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let (hint, over) = self
            .from
            .upgrade()
            .map(|browser| browser.read(cx).note_drop_hint())
            .unwrap_or_default();
        div()
            .w(px(t.size.notes_list - t.space.s28))
            .px(px(t.space.s12))
            .py(px(t.space.s8))
            .rounded(px(t.radius.card))
            .border(px(t.size.hairline))
            .border_color(if over { c.accent } else { c.line_strong })
            .bg(c.surface)
            .shadow(vec![gpui::BoxShadow {
                color: c.shadow.into(),
                offset: gpui::point(px(0.0), px(t.size.popover_shadow_offset)),
                blur_radius: px(t.size.popover_shadow_blur),
                spread_radius: px(0.0),
                inset: false,
            }])
            .child(
                ui::text(
                    div().overflow_hidden().text_ellipsis().whitespace_nowrap(),
                    &t.text.row_selected,
                )
                .text_color(c.text)
                .child(self.name.clone()),
            )
            .child(
                ui::text(div(), &t.text.meta)
                    .text_color(if over { c.accent_text } else { c.muted })
                    .child(hint),
            )
    }
}

/// What the pad asks of the window.
pub(super) enum PadEvent {
    Close,
}

/// A word about what just happened, under the list.
struct Flash {
    text: SharedString,
    attention: bool,
    /// A deleted note, until the word goes.
    undo: Option<(usize, Note)>,
}

/// How the word under the list is coloured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ink {
    Muted,
    Accent,
    Attention,
}

/// The pad of one window: the list, the open note and its fields.
pub(super) struct NotesPad {
    browser: WeakEntity<Browser>,
    search: Entity<NameField>,
    title: Entity<NameField>,
    body: Entity<NameField>,
    query: String,
    selected: Option<u64>,
    /// Whether the list shows beside the open note.
    list: bool,
    flash: Option<Flash>,
    _flash: Task<()>,
    list_scroll: gpui::ScrollHandle,
    /// Images of the last paste or drop are still being read and kept.
    adding: bool,
    /// The open note's image thumbnails by file; `None` once tried and
    /// unreadable, or while being read.
    thumbs: std::collections::HashMap<String, Option<std::sync::Arc<gpui::RenderImage>>>,
    /// A thumbnail is being read: one at a time.
    reading_thumb: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PadEvent> for NotesPad {}

impl NotesPad {
    pub(super) fn new(
        browser: WeakEntity<Browser>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| NameField::bare_filter(window, cx));
        // Up to 80 characters; a longer paste is cut.
        let title = cx.new(|cx| NameField::bare("", window, cx));
        let body = cx.new(|cx| {
            let mut body = NameField::feedback(window, cx).filling();
            body.take_images(true);
            body
        });
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |pad, _, event, window, cx| match event {
                NameEvent::Changed(query) => pad.find(query, window, cx),
                NameEvent::Save => pad.find_done(window, cx),
                NameEvent::Cancel if !pad.query.is_empty() => {
                    pad.search.update(cx, |field, cx| field.set_value("", cx))
                }
                NameEvent::Cancel => cx.emit(PadEvent::Close),
            }),
            cx.subscribe_in(&title, window, |pad, _, event, window, cx| match event {
                NameEvent::Changed(title) => pad.write(Some(title), None, cx),
                NameEvent::Save => pad.focus_body(window, cx),
                NameEvent::Cancel => cx.emit(PadEvent::Close),
            }),
            cx.subscribe_in(&body, window, |pad, _, event, _, cx| match event {
                NameEvent::Changed(body) => pad.write(None, Some(body), cx),
                NameEvent::Save => {}
                NameEvent::Cancel => cx.emit(PadEvent::Close),
            }),
            cx.subscribe(&body, |pad, _, PastedImages(item), cx| {
                pad.add_images(views::image_sources(item, IMAGES_AT_ONCE + 1), cx)
            }),
            // Another window's pad changed a note.
            cx.observe_global_in::<Changed>(window, |pad, window, cx| pad.follow(window, cx)),
        ];
        let mut pad = Self {
            browser,
            search,
            title,
            body,
            query: String::new(),
            selected: None,
            list: true,
            flash: None,
            _flash: Task::ready(()),
            list_scroll: gpui::ScrollHandle::new(),
            adding: false,
            thumbs: std::collections::HashMap::new(),
            reading_thumb: false,
            _subscriptions: subscriptions,
        };
        let first = book().notes.first().map(|note| note.id);
        pad.select(first, window, cx);
        pad
    }

    /// The open note's text takes the keys.
    pub(super) fn focus_body(&self, window: &mut Window, cx: &mut App) {
        let focus = self.body_focus(cx);
        window.focus(&focus, cx);
    }

    pub(super) fn body_focus(&self, cx: &App) -> gpui::FocusHandle {
        self.body.read(cx).focus.clone()
    }

    /// Whether one of its fields has the keys, asked of the fields
    /// themselves, so it holds before the pad is first drawn.
    pub(super) fn has_keys(&self, window: &Window, cx: &App) -> bool {
        [&self.search, &self.title, &self.body]
            .iter()
            .any(|field| field.read(cx).focus.is_focused(window))
    }

    /// The notes the list shows.
    fn shown(&self) -> Vec<Note> {
        book()
            .notes
            .iter()
            .filter(|note| note.matches(&self.query))
            .cloned()
            .collect()
    }

    /// Open note `id`, or none; a note left empty goes.
    fn select(&mut self, id: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(left) = self.selected.filter(|left| Some(*left) != id) {
            let mut book = book();
            if book.get(left).is_some_and(Note::is_empty) {
                book.remove(left);
                drop(book);
                changed(Some(cx.entity_id()), cx);
            }
        }
        self.selected = id;
        self.load(window, cx);
        cx.notify();
    }

    /// Put the open note's text in its fields.
    fn load(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let note = self.selected.and_then(note).unwrap_or_default();
        for (field, text) in [(&self.title, note.title), (&self.body, note.body)] {
            if field.read(cx).value() != text {
                field.update(cx, |field, cx| field.set_value(&text, cx));
            }
        }
    }

    /// Follow a change made elsewhere, as by another window's pad: the
    /// fields show the note as it is now, so what they hold is never typed
    /// over it or into another note.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_some_and(|id| note(id).is_none()) {
            self.selected = book().notes.first().map(|note| note.id);
        }
        if cx.global::<Changed>().by != Some(cx.entity_id()) {
            self.load(window, cx);
        }
        cx.notify();
    }

    /// Images pasted or dropped into the open note, starting one when none
    /// is open. Each is named in its text where the caret is at once, so
    /// nothing typed meanwhile moves it; it is then read and kept as a file
    /// beside the notes, or its name taken out again with why.
    fn add_images(&mut self, mut sources: Vec<views::ImageSource>, cx: &mut Context<Self>) {
        if sources.is_empty() {
            return;
        }
        if self.adding {
            self.tell("Still adding the last images", cx);
            return;
        }
        let cut = sources.len() > IMAGES_AT_ONCE;
        sources.truncate(IMAGES_AT_ONCE);
        let id = match self.selected.and_then(note) {
            Some(note) => note.id,
            None => {
                let id = book().add("", "", now());
                self.selected = Some(id);
                changed(Some(cx.entity_id()), cx);
                id
            }
        };
        let field = self.body.read(cx);
        let Some(numbers) = note(id)
            .unwrap_or_default()
            .next_images(field.value(), sources.len())
        else {
            self.tell("This note has no image numbers left", cx);
            return;
        };
        // Each name stands apart, so a terminal takes each file whole.
        let apart = field
            .before_caret()
            .is_some_and(|before| !before.is_whitespace());
        let replaced = field.selected().to_owned();
        let names: String = std::iter::once(if apart { " " } else { "" }.to_owned())
            .chain(numbers.iter().map(|n| format!("{} ", token(*n))))
            .collect();
        lock(&ADDING).extend(numbers.iter().map(|n| (id, *n)));
        self.body.update(cx, |field, cx| field.insert(&names, cx));
        self.adding = true;
        cx.spawn(async move |pad, cx| {
            let kept = cx
                .background_executor()
                .spawn(async move {
                    numbers
                        .into_iter()
                        .zip(sources)
                        .map(|(n, source)| (n, keep_image(id, n, source)))
                        .collect::<Vec<_>>()
                })
                .await;
            let added = Added {
                id,
                kept,
                replaced,
                apart,
            };
            // Kept in the note even when the window it came from has closed.
            cx.update(|cx| match pad.upgrade() {
                Some(pad) => pad.update(cx, |pad, cx| pad.place_images(added, cx)),
                None => {
                    place(added, None, cx);
                    changed(None, cx);
                }
            });
        })
        .detach();
        if cut {
            self.tell_later(
                format!("Only the first {IMAGES_AT_ONCE} images were added"),
                cx,
            );
        }
    }

    /// Hold the images kept for a paste or drop where their names stand,
    /// take out the names of those that could not be kept, and say why.
    fn place_images(&mut self, added: Added, cx: &mut Context<Self>) {
        self.adding = false;
        let open = (self.selected == Some(added.id)).then(|| self.body.clone());
        let (refused, thumbs) = place(added, open.as_ref(), cx);
        self.thumbs
            .extend(thumbs.into_iter().map(|(file, thumb)| (file, Some(thumb))));
        if let Some(why) = refused {
            self.tell_later(why, cx);
        }
        changed(Some(cx.entity_id()), cx);
        cx.notify();
    }

    /// Say `why` once the edits just made are written, which clear a word.
    fn tell_later(&self, why: String, cx: &mut Context<Self>) {
        let pad = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = pad.update(cx, |pad, cx| pad.tell(&why, cx));
        });
    }

    /// Say `why`, unless a deleted note's Undo is standing, which a word
    /// about something else must not take away.
    fn tell(&mut self, why: &str, cx: &mut Context<Self>) {
        if self.flash.as_ref().is_none_or(|flash| flash.undo.is_none()) {
            self.say_why(why, cx);
        }
    }

    /// Keep only the thumbnails of `images`, the open note's, and read the
    /// first one missing, off the UI thread and one at a time.
    fn read_thumbs(&mut self, images: &[NoteImage], window: &mut Window, cx: &mut Context<Self>) {
        let gone: Vec<String> = self
            .thumbs
            .keys()
            .filter(|file| !images.iter().any(|image| &image.file == *file))
            .cloned()
            .collect();
        for file in gone {
            if let Some(Some(thumb)) = self.thumbs.remove(&file) {
                let _ = window.drop_image(thumb);
            }
        }
        if self.reading_thumb {
            return;
        }
        let Some(file) = images
            .iter()
            .find(|image| !self.thumbs.contains_key(&image.file))
            .map(|image| image.file.clone())
        else {
            return;
        };
        self.thumbs.insert(file.clone(), None);
        self.reading_thumb = true;
        cx.spawn(async move |pad, cx| {
            let read = file.clone();
            let thumb = cx
                .background_executor()
                .spawn(async move {
                    let bytes = views::read_image(&image_path(&read)?).ok()?;
                    views::image_still(&bytes, views::THUMBNAIL)
                })
                .await;
            let _ = pad.update(cx, |pad, cx| {
                pad.reading_thumb = false;
                if let Some(slot) = pad.thumbs.get_mut(&file) {
                    *slot = thumb;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Keep what was typed in the open note, starting one when none is open.
    fn write(&mut self, title: Option<&str>, body: Option<&str>, cx: &mut Context<Self>) {
        let mut book = book();
        match self.selected.filter(|id| book.get(*id).is_some()) {
            Some(id) => {
                if !book.edit(id, title, body, now()) {
                    return;
                }
            }
            None => {
                let (title, body) = (title.unwrap_or_default(), body.unwrap_or_default());
                if title.is_empty() && body.is_empty() {
                    return;
                }
                self.selected = Some(book.add(title, body, now()));
            }
        }
        drop(book);
        // An edit moves past a word left standing, so a save that fails
        // now is said; an Undo keeps its few seconds.
        if self
            .flash
            .as_ref()
            .is_some_and(|flash| flash.undo.is_none())
        {
            self.flash = None;
        }
        changed(Some(cx.entity_id()), cx);
        cx.notify();
    }

    /// Show the notes that hold `query`, opening the first.
    fn find(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.query = query.to_owned();
        if !query.trim().is_empty()
            && let Some(first) = self.shown().first()
            && Some(first.id) != self.selected
        {
            self.select(Some(first.id), window, cx);
        }
        cx.notify();
    }

    /// Enter in the search: a note named as typed when none holds it, else
    /// the open note's text.
    fn find_done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown().is_empty() && !self.query.trim().is_empty() {
            let name = self.query.trim().to_owned();
            self.add(&name, window, cx);
        } else {
            self.focus_body(window, cx);
        }
    }

    /// A new note named `name`, open with its text taking the keys.
    fn add(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let id = book().add(name, "", now());
        changed(Some(cx.entity_id()), cx);
        self.search.update(cx, |field, cx| field.set_value("", cx));
        self.select(Some(id), window, cx);
        self.focus_body(window, cx);
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected else {
            return;
        };
        let Some((at, note)) = book().remove(id) else {
            return;
        };
        changed(Some(cx.entity_id()), cx);
        let next = {
            let shown = self.shown();
            shown
                .get(at.min(shown.len().saturating_sub(1)))
                .map(|note| note.id)
        };
        self.selected = None;
        self.select(next, window, cx);
        let undo = (!note.is_empty()).then_some((at, note));
        self.say("Note deleted".into(), false, undo, cx);
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((at, note)) = self.flash.take().and_then(|flash| flash.undo) else {
            return;
        };
        let id = note.id;
        let mut book = book();
        book.restore(at, note);
        // Images that finished after the note went are found by their name.
        book.settle_images(Some(id), image_files);
        drop(book);
        changed(Some(cx.entity_id()), cx);
        self.select(Some(id), window, cx);
    }

    fn say(
        &mut self,
        text: SharedString,
        attention: bool,
        undo: Option<(usize, Note)>,
        cx: &mut Context<Self>,
    ) {
        self.flash = Some(Flash {
            text,
            attention,
            undo,
        });
        // A word that needs reading, as a refusal, stays until the next.
        self._flash = if attention {
            Task::ready(())
        } else {
            cx.spawn(async move |pad, cx| {
                cx.background_executor().timer(FLASH_FOR).await;
                let _ = pad.update(cx, |pad, cx| {
                    pad.flash = None;
                    cx.notify();
                });
            })
        };
        cx.notify();
    }

    /// What just happened, else why the notes aren't saved, else how a
    /// note is sent.
    fn hint(&self) -> (SharedString, Ink) {
        if let Some(flash) = &self.flash {
            let ink = if flash.attention {
                Ink::Attention
            } else {
                Ink::Accent
            };
            return (flash.text.clone(), ink);
        }
        match unsaved() {
            Some(why) => (why.into(), Ink::Attention),
            None if self.list => (
                "Drag a note onto an agent to send it, or into an input to paste it".into(),
                Ink::Muted,
            ),
            None => (
                "Drag its name above onto an agent, or into an input".into(),
                Ink::Muted,
            ),
        }
    }

    /// Say what became of the note sent to `agent`.
    pub(super) fn sent(&mut self, agent: &str, outcome: Outcome, cx: &mut Context<Self>) {
        match outcome {
            // Marked sent by the caller, which outlives a closed window.
            Outcome::Accepted(_) => {
                self.say(
                    format!("Sent to {agent} · the note stays here").into(),
                    false,
                    None,
                    cx,
                );
            }
            Outcome::Refused(why) | Outcome::Unknown(why) => self.say(why.into(), true, None, cx),
        }
    }

    pub(super) fn say_sending(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.say(format!("Sending to {agent}…").into(), false, None, cx);
    }

    pub(super) fn say_why(&mut self, why: &str, cx: &mut Context<Self>) {
        self.say(why.to_owned().into(), true, None, cx);
    }

    /// Note `id`, named `name`, dragged toward the agents.
    fn drag(&self, id: u64, name: String) -> NoteDrag {
        NoteDrag {
            browser: self.browser.entity_id(),
            note: id,
            name,
            from: self.browser.clone(),
        }
    }
}

/// The copy that follows the pointer, which also tells the window a note is
/// on its way to an agent.
fn ghost(
    browser: WeakEntity<Browser>,
) -> impl Fn(&NoteDrag, gpui::Point<gpui::Pixels>, &mut Window, &mut App) -> Entity<NoteDrag> + 'static
{
    move |dragged, _, _, cx| {
        let _ = browser.update(cx, |browser, cx| browser.note_drag_began(cx));
        cx.new(|_| dragged.clone())
    }
}

fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    move |_, cx| cx.new(|_| ui::Tip::new(text)).into()
}

impl Render for NotesPad {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let shown = self.shown();
        let open = self.selected.and_then(note);
        let now = now();
        let chip = open.as_ref().filter(|_| !self.list).map(|note| {
            let name = note.name();
            ui::text(
                div()
                    .id("notes-open-chip")
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .max_w(px(t.size.notes_list - t.space.s8))
                    .h(px(t.size.chip))
                    .ml(px(t.space.s8))
                    .px(px(t.space.s8))
                    .rounded(px(t.radius.menu_item))
                    .bg(c.selected)
                    .text_color(c.text)
                    .cursor_grab(),
                &t.text.status,
            )
            .child(ui::icon("grip-vertical", t.size.icon - 2.0, c.muted))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(name.clone()),
            )
            .tooltip(tip("Drag onto an agent to send it, or into an input"))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|pad, _, _, cx| {
                    let _ = pad
                        .browser
                        .update(cx, |browser, cx| browser.keep_quick_panel_still(cx));
                }),
            )
            .on_drag(self.drag(note.id, name), ghost(self.browser.clone()))
        });
        let header = ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s4))
                .h(px(t.size.quick_header))
                .px(px(t.space.s8))
                .border_b(px(t.size.hairline))
                .border_color(ui::rule()),
            &t.text.status,
        )
        .child(
            ui::icon_button(
                "notes-list",
                if self.list {
                    "panel-left-close"
                } else {
                    "panel-left-open"
                },
            )
            .tooltip(if self.list {
                tip("Hide the list of notes")
            } else {
                tip("Show the list of notes")
            })
            .on_click(cx.listener(|pad, _, _, cx| {
                pad.list = !pad.list;
                cx.notify();
            })),
        )
        .child(
            ui::text(
                div().ml(px(t.space.s4)).text_color(c.text),
                &t.text.row_selected,
            )
            .child("Notes"),
        )
        .children(chip)
        .child(div().flex_1())
        .when(!self.list, |header| {
            header.child(
                ui::icon_button("notes-find", "search")
                    .tooltip(tip("Search notes"))
                    .on_click(cx.listener(|pad, _, window, cx| {
                        pad.list = true;
                        let focus = pad.search.read(cx).focus.clone();
                        window.focus(&focus, cx);
                        cx.notify();
                    })),
            )
        })
        .child(
            ui::icon_button("notes-new", "plus")
                .tooltip(tip("New note"))
                .on_click(cx.listener(|pad, _, window, cx| pad.add("", window, cx))),
        )
        .child(
            ui::icon_button("notes-close", "chevron-down")
                .tooltip(tip("Close"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(PadEvent::Close))),
        );
        let hint = {
            let (text, ink) = self.hint();
            let ink = match ink {
                Ink::Muted => c.muted,
                Ink::Accent => c.accent_text,
                Ink::Attention => c.attention_text,
            };
            let undo = self
                .flash
                .as_ref()
                .is_some_and(|flash| flash.undo.is_some());
            ui::text(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s8))
                    .min_h(px(t.size.chip))
                    .px(px(t.space.s12))
                    .py(px(t.space.s4))
                    .text_color(ink),
                &t.text.meta,
            )
            .child(div().flex_1().min_w_0().child(text))
            .when(undo, |hint| {
                hint.child(
                    ui::text(
                        div()
                            .id("notes-undo")
                            .px(px(t.space.s6))
                            .rounded(px(t.radius.menu_item))
                            .cursor_pointer()
                            .text_color(c.accent_text)
                            .hover(|el| el.bg(c.hover)),
                        &t.text.row_selected,
                    )
                    .child("Undo")
                    .on_click(cx.listener(|pad, _, window, cx| pad.undo(window, cx))),
                )
            })
        };
        let rows = shown.iter().map(|note| {
            let id = note.id;
            let selected = Some(id) == self.selected;
            let name = note.name();
            let (under, under_ink) = match &note.sent {
                Some(agent) => (format!("sent to {agent}"), c.accent_text),
                None => (note.preview(), c.muted),
            };
            div()
                .id(SharedString::from(format!("note-{id}")))
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(t.space.s2))
                .px(px(t.space.s10))
                .py(px(t.space.s8))
                .rounded(px(t.radius.row))
                .cursor_pointer()
                .when(selected, |row| row.bg(c.selected))
                .when(!selected, |row| row.hover(|row| row.bg(colors().hover)))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(t.space.s8))
                        .child(
                            ui::text(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_color(if note.title.trim().is_empty() {
                                        c.text_2
                                    } else {
                                        c.text
                                    }),
                                &t.text.row_selected,
                            )
                            .child(name.clone()),
                        )
                        .child(
                            ui::text(div().flex_shrink_0().text_color(c.faint), &t.text.meta)
                                .child(when(note.edited, now)),
                        ),
                )
                .child(
                    ui::text(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(under_ink),
                        &t.text.meta,
                    )
                    .child(under),
                )
                .tooltip(tip("Drag onto an agent to send it, or into an input"))
                .on_click(cx.listener(move |pad, _, window, cx| {
                    pad.select(Some(id), window, cx);
                    pad.focus_body(window, cx);
                }))
                .on_drag(self.drag(id, name), ghost(self.browser.clone()))
                .into_any_element()
        });
        let unmatched = (shown.is_empty() && !self.query.trim().is_empty()).then(|| {
            let name = self.query.trim().to_owned();
            ui::text(
                div()
                    .id("notes-new-named")
                    .px(px(t.space.s8))
                    .py(px(t.space.s6))
                    .rounded(px(t.radius.row))
                    .cursor_pointer()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(c.accent_text)
                    .hover(|el| el.bg(colors().hover)),
                &t.text.row,
            )
            .child(format!("New note named \u{201c}{name}\u{201d}"))
            .on_click(cx.listener(move |pad, _, window, cx| pad.add(&name, window, cx)))
        });
        let none = (shown.is_empty() && self.query.trim().is_empty()).then(|| {
            ui::text(
                div()
                    .px(px(t.space.s8))
                    .py(px(t.space.s6))
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child("No notes yet")
        });
        let searching = self.search.read(cx).focus.is_focused(window);
        let list = self.list.then(|| {
            div()
                .w(px(t.size.notes_list))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .border_r(px(t.size.hairline))
                .border_color(ui::rule())
                .child(
                    div().p(px(t.space.s8)).child(
                        ui::field_frame(searching)
                            .child(ui::icon("search", t.size.icon - 1.0, c.muted))
                            .child(views::peer_rows::hinted(&self.search, "Search notes", cx)),
                    ),
                )
                .child(
                    div()
                        .id("notes-rows")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.list_scroll)
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s2))
                        .px(px(t.space.s6))
                        .pb(px(t.space.s8))
                        .children(rows)
                        .children(unmatched)
                        .children(none),
                )
        });
        let body_empty = self.body.read(cx).value().is_empty() && !self.body.read(cx).composing();
        // The open note's images, in the order they stand in its text.
        let pictures: Vec<NoteImage> = open
            .as_ref()
            .map(|note| note.placed_images().into_iter().cloned().collect())
            .unwrap_or_default();
        // Only the first few are drawn; the rest are named by number.
        self.read_thumbs(&pictures[..pictures.len().min(THUMBS_KEPT)], window, cx);
        let strip = (!pictures.is_empty()).then(|| {
            let side = px(t.size.send_button * 2.0);
            let gap = px(t.space.s6);
            div()
                .id("note-images")
                // Two rows show; more scroll, leaving the text its room.
                .max_h(side * 2.0 + gap + px(t.space.s8))
                .overflow_y_scroll()
                .flex()
                .flex_wrap()
                .flex_shrink_0()
                .gap(gap)
                .pt(px(t.space.s8))
                .children(pictures.iter().map(|image| {
                    let frame = div()
                        .relative()
                        .size(side)
                        .flex_shrink_0()
                        .rounded(px(t.radius.pane))
                        .overflow_hidden()
                        .border(px(t.size.hairline))
                        .border_color(c.line_strong)
                        .bg(c.surface);
                    let frame = match self.thumbs.get(&image.file) {
                        Some(Some(thumb)) => frame.child(
                            gpui::img(thumb.clone())
                                .size_full()
                                .object_fit(gpui::ObjectFit::Cover),
                        ),
                        _ => frame,
                    };
                    frame.child(
                        ui::text(
                            div()
                                .absolute()
                                .bottom(px(t.space.s2))
                                .left(px(t.space.s2))
                                .px(px(t.space.s4))
                                .rounded(px(t.radius.menu_item))
                                .bg(c.surface)
                                .text_color(c.muted),
                            &t.text.meta,
                        )
                        .child(format!("#{}", image.id)),
                    )
                }))
        });
        let editor = div()
            .flex_1()
            .min_w_0()
            .relative()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .pt(px(t.space.s16))
                    .px(px(t.space.s24))
                    .pb(px(t.space.s8))
                    .child(
                        ui::text(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .pr(px(t.size.icon_button + t.space.s8)),
                            &t.text.page_title,
                        )
                        .child(views::peer_rows::hinted(
                            &self.title,
                            "Name this note",
                            cx,
                        )),
                    )
                    .child(
                        ui::text(
                            div()
                                .relative()
                                .mt(px(t.space.s10))
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .child(self.body.clone())
                                // Image files let go here go in where the caret is.
                                .on_drop(cx.listener(
                                    |pad, paths: &gpui::ExternalPaths, window, cx| {
                                        let sources = paths
                                            .paths()
                                            .iter()
                                            .take(IMAGES_AT_ONCE + 1)
                                            .cloned()
                                            .map(views::ImageSource::File)
                                            .collect();
                                        pad.add_images(sources, cx);
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    },
                                )),
                            &t.text.doc_body,
                        )
                        .when(body_empty, |body| {
                            body.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .text_color(c.muted)
                                    .child("Write it down. It is kept as you type."),
                            )
                        }),
                    )
                    .children(strip),
            )
            .when(open.is_some(), |editor| {
                editor.child(
                    div()
                        .absolute()
                        .top(px(t.space.s12))
                        .right(px(t.space.s10))
                        .child(
                            ui::icon_button("notes-delete", "trash-2")
                                .tooltip(tip("Delete this note"))
                                .on_click(cx.listener(|pad, _, window, cx| pad.delete(window, cx))),
                        ),
                )
            });
        let (list, editor) = match list {
            Some(list) => (Some(list.child(hint)), editor),
            None => (None, editor.child(hint)),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(div().flex_1().min_h_0().flex().children(list).child(editor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_edited_goes_first_and_an_unchanged_edit_changes_nothing() {
        let mut book = Book::default();
        let first = book.add("First", "", 10);
        let second = book.add("", "Second\nmore", 20);
        assert_eq!(book.notes[0].id, second);
        assert!(book.edit(first, None, Some("text"), 30));
        assert_eq!(book.notes[0].id, first);
        assert_eq!(book.notes[0].edited, 30);
        assert!(!book.edit(first, Some("First"), Some("text"), 40));
        assert_eq!(book.notes[0].edited, 30);
        // IDs keep growing past a note taken out.
        book.remove(first);
        assert_eq!(book.add("", "", 50), first + 2);
    }

    #[test]
    fn a_deleted_note_comes_back_where_it_was() {
        let mut book = Book::default();
        let ids: Vec<u64> = (0..3).map(|n| book.add(&n.to_string(), "", n)).collect();
        let (at, note) = book.remove(ids[1]).unwrap();
        book.restore(at, note);
        let order: Vec<u64> = book.notes.iter().map(|note| note.id).collect();
        assert_eq!(order, [ids[2], ids[1], ids[0]]);
    }

    #[test]
    fn a_note_carries_its_images_in_the_order_they_stand_in_its_text() {
        let mut book = Book::default();
        let id = book.add("Bug", "", 0);
        assert!(book.add_image(id, 1, "a.png"));
        assert!(book.add_image(id, 2, "b.png"));
        let body = format!("After {} before {} and {}", token(2), token(1), token(9));
        assert!(book.edit(id, None, Some(&body), 1));
        let note = book.get(id).unwrap().clone();
        let names: Vec<_> = note
            .placed_images()
            .iter()
            .map(|i| i.file.clone())
            .collect();
        assert_eq!(names, ["b.png", "a.png"]);
        // A chat draft keeps the names; an agent or a terminal gets the
        // files, and a name with no image stays as written.
        assert_eq!(
            note.text(),
            "Note: Bug\n\nAfter [Image #2] before [Image #1] and [Image #9]"
        );
        let folder = path().unwrap().with_file_name(IMAGES);
        let quoted = |file: &str| format!("'{}'", folder.join(file).display());
        assert_eq!(
            note.message(),
            format!(
                "Note: Bug\n\nAfter {} before {} and [Image #9]",
                quoted("b.png"),
                quoted("a.png")
            )
        );
        // The next images go past every name, held or not, and never wrap.
        assert_eq!(note.next_images(&note.body, 2), Some(vec![10, 11]));
        assert_eq!(note.next_images(&token(u32::MAX), 1), None);
    }

    #[test]
    fn a_loaded_note_holds_the_images_its_text_names_and_no_others() {
        let mut book = Book::default();
        let id = book.add("", "", 0);
        assert!(book.add_image(id, 1, "gone.png"));
        // Image 2 is named, but an older app saving the file left it out.
        assert!(book.edit(id, None, Some(&token(2)), 1));
        // Of two files of that number, the newer is the one.
        let (older, file) = (format!("{id}-2-5.png"), format!("{id}-2-9.png"));
        book.settle_images(None, || {
            vec![image_file(id + 1, 2, "png"), file.clone(), older]
        });
        assert_eq!(book.get(id).unwrap().images, [NoteImage { id: 2, file }]);
    }

    #[test]
    fn an_image_file_is_only_ever_a_plain_name_in_the_notes_folder() {
        for file in ["../notes.json", "/etc/hosts", ".hidden", "a\nb.png", ""] {
            assert!(image_path(file).is_none(), "{file:?}");
        }
        assert!(image_path(&image_file(1, 1, "png")).is_some());
        assert!(matches!(
            image_of(&image_file(3, 4, "png")),
            Some((3, 4, _))
        ));
        assert_eq!(image_of("notes.json"), None);
    }

    #[test]
    fn a_note_is_named_shown_and_sent_by_its_title_else_its_first_line() {
        let titled = Note {
            title: " P3 follow-ups ".into(),
            body: "Ask leo.\n\nThe cheap ones together.\n".into(),
            ..Note::default()
        };
        assert_eq!(titled.name(), "P3 follow-ups");
        assert_eq!(titled.preview(), "Ask leo. The cheap ones together.");
        assert_eq!(
            titled.message(),
            "Note: P3 follow-ups\n\nAsk leo.\n\nThe cheap ones together."
        );
        let untitled = Note {
            body: "\nAsk alice about the release".into(),
            ..Note::default()
        };
        assert_eq!(untitled.name(), "Ask alice about the release");
        assert_eq!(untitled.preview(), "no name yet");
        assert_eq!(untitled.message(), "Ask alice about the release");
        assert!(untitled.matches("ALICE") && !untitled.matches("leo"));
    }

    #[test]
    fn the_list_says_when_a_note_was_edited_in_the_fewest_words() {
        let now = Local
            .with_ymd_and_hms(2026, 12, 11, 15, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        assert_eq!(when(now - 20, now), "now");
        assert_eq!(when(now - 12 * 60, now), "12m");
        assert_eq!(when(now - 2 * 3_600, now), "2h");
        assert_eq!(when(now - 24 * 3_600, now), "yesterday");
        assert_eq!(when(now - 3 * 86_400, now), "Tue");
        assert_eq!(when(now - 9 * 86_400, now), "2 Dec");
    }

    #[test]
    fn notes_that_cannot_be_read_are_kept_aside_and_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        std::fs::write(&path, b"{\"notes\": [ broken").unwrap();
        let (book, writable) = load_from(&path);
        assert!(book.notes.is_empty() && writable);
        assert!(
            !path.exists(),
            "the unreadable file was left to be saved over"
        );
        let kept: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|kept| kept.file_name() != Some(LOCK.as_ref()))
            .map(|kept| std::fs::read(kept).unwrap())
            .collect();
        assert_eq!(kept, [b"{\"notes\": [ broken".to_vec()]);
    }

    #[test]
    fn quitting_without_using_notes_leaves_the_file_alone() {
        let path = path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"half written").unwrap();
        flush();
        assert_eq!(std::fs::read(&path).unwrap(), b"half written");
    }

    #[test]
    fn notes_written_by_another_copy_of_the_app_are_kept_aside_not_lost() {
        let path = path().unwrap();
        book().add("", "mine", now());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"theirs").unwrap();
        DIRTY.store(true, Ordering::SeqCst);
        flush();
        let mut kept: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|kept| kept.to_string_lossy().contains("notes.json.replaced-"))
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(std::fs::read(kept.pop().unwrap()).unwrap(), b"theirs");
        assert!(std::fs::read_to_string(&path).unwrap().contains("mine"));
        // A second conflict within the same second keeps the first copy too.
        std::fs::write(&path, b"theirs again").unwrap();
        book().add("", "mine again", now());
        DIRTY.store(true, Ordering::SeqCst);
        flush();
        let mut kept: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| std::fs::read(entry.unwrap().path()).unwrap())
            .filter(|kept| kept.starts_with(b"theirs"))
            .collect();
        kept.sort();
        assert_eq!(kept, [b"theirs".to_vec(), b"theirs again".to_vec()]);
        // What this copy wrote itself is written over as before.
        book().add("", "more", now());
        DIRTY.store(true, Ordering::SeqCst);
        flush();
        assert!(std::fs::read_to_string(&path).unwrap().contains("more"));
        assert!(unsaved().is_none());
    }

    #[test]
    fn another_copy_saving_the_notes_is_waited_for() {
        let path = path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let theirs = std::fs::File::create(path.with_file_name(LOCK)).unwrap();
        theirs.lock().unwrap();
        book().add("", "mine", now());
        DIRTY.store(true, Ordering::SeqCst);
        let saving = std::thread::spawn(flush);
        std::thread::sleep(Duration::from_millis(200));
        assert!(!path.exists(), "written while another copy held the lock");
        // What the other copy writes before letting go is checked, and kept.
        std::fs::write(&path, r#"{"notes": []}"#).unwrap();
        theirs.unlock().unwrap();
        saving.join().unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("mine"));
        let kept = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("notes.json.replaced-")
            });
        assert!(kept, "the other copy's notes were not kept");
    }

    #[gpui::test]
    fn a_failed_save_is_said_in_the_pad_until_one_succeeds(cx: &mut gpui::TestAppContext) {
        use std::os::unix::fs::PermissionsExt;
        let (pad, vcx) =
            cx.add_window_view(|window, cx| NotesPad::new(WeakEntity::new_invalid(), window, cx));
        pad.update_in(vcx, |pad, _, cx| {
            pad.say_why("The agent could not be reached", cx);
            pad.write(None, Some("Ship release"), cx);
        });
        let folder = path().unwrap().parent().unwrap().to_owned();
        std::fs::create_dir_all(&folder).unwrap();
        let mode = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode));
        mode(0o500).unwrap();
        flush();
        mode(0o700).unwrap();
        let (text, ink) = pad.read_with(vcx, |pad, _| pad.hint());
        assert!(text.starts_with("Not saved: "), "{text}");
        assert_eq!(ink, Ink::Attention);
        flush();
        let (text, ink) = pad.read_with(vcx, |pad, _| pad.hint());
        assert_eq!(
            (text.as_ref(), ink),
            (
                "Drag a note onto an agent to send it, or into an input to paste it",
                Ink::Muted
            )
        );
        assert!(
            std::fs::read_to_string(path().unwrap())
                .unwrap()
                .contains("Ship release")
        );
    }

    #[gpui::test]
    fn an_image_pasted_into_a_note_is_kept_and_stands_where_the_caret_was(
        cx: &mut gpui::TestAppContext,
    ) {
        crate::desktop::tests::allow_external_wakes(cx);
        let (pad, vcx) =
            cx.add_window_view(|window, cx| NotesPad::new(WeakEntity::new_invalid(), window, cx));
        pad.update_in(vcx, |pad, window, cx| {
            pad.select(None, window, cx);
            pad.body.update(cx, |field, cx| field.insert("See ", cx));
        });
        let mut png = Vec::new();
        image::RgbaImage::new(4, 4)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        pad.update(vcx, |pad, cx| {
            pad.add_images(
                vec![
                    views::ImageSource::Bytes(png),
                    views::ImageSource::Refused("Not an image"),
                ],
                cx,
            );
            // Named at once, so typing meanwhile goes after it.
            assert_eq!(text(&pad.body, cx), "See [Image #1] [Image #2] ");
            pad.body.update(cx, |field, cx| field.insert("now", cx));
        });
        vcx.run_until_parked();
        let note = pad.read_with(vcx, |pad, cx| {
            // What could not be kept is taken out again, and why said.
            assert_eq!(text(&pad.body, cx), "See [Image #1] now");
            assert_eq!(pad.hint().0, "Not an image");
            pad.selected.and_then(note).unwrap()
        });
        let [image] = note.image_files().try_into().unwrap();
        assert!(image.is_file());
        assert!(note.message().contains(&*image.to_string_lossy()));
    }

    #[gpui::test]
    fn a_paste_stands_apart_and_one_that_fails_gives_back_what_it_replaced(
        cx: &mut gpui::TestAppContext,
    ) {
        crate::desktop::tests::allow_external_wakes(cx);
        let (pad, vcx) =
            cx.add_window_view(|window, cx| NotesPad::new(WeakEntity::new_invalid(), window, cx));
        let mut png = Vec::new();
        image::RgbaImage::new(4, 4)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        pad.update_in(vcx, |pad, window, cx| {
            pad.select(None, window, cx);
            pad.body.update(cx, |field, cx| field.insert("word", cx));
            pad.add_images(vec![views::ImageSource::Bytes(png)], cx);
        });
        vcx.run_until_parked();
        pad.update(vcx, |pad, cx| {
            assert_eq!(text(&pad.body, cx), "word [Image #1] ");
            pad.body.update(cx, |field, cx| field.select_all(cx));
            pad.add_images(vec![views::ImageSource::Refused("Not an image")], cx);
            assert_eq!(text(&pad.body, cx), "[Image #2] ");
        });
        vcx.run_until_parked();
        pad.update(vcx, |pad, cx| {
            assert_eq!(text(&pad.body, cx), "word [Image #1] ");
            assert_eq!(pad.hint().0, "Not an image");
            // After a word, the space put before the name goes with it.
            pad.body.update(cx, |field, cx| field.insert("x", cx));
            pad.add_images(vec![views::ImageSource::Refused("Not an image")], cx);
            // Even with what was typed after the name meanwhile.
            pad.body.update(cx, |field, cx| {
                field.set_value("word [Image #1] x [Image #2].", cx)
            });
        });
        vcx.run_until_parked();
        pad.read_with(vcx, |pad, cx| {
            assert_eq!(text(&pad.body, cx), "word [Image #1] x.");
        });
    }

    fn pad(window: &mut Window, cx: &mut App) -> Entity<NotesPad> {
        cx.new(|cx| NotesPad::new(WeakEntity::new_invalid(), window, cx))
    }

    fn text(field: &Entity<NameField>, cx: &App) -> String {
        field.read(cx).value().to_owned()
    }

    #[gpui::test]
    fn a_pad_shows_what_another_window_changed_even_where_it_has_the_keys(
        cx: &mut gpui::TestAppContext,
    ) {
        // Two pads, as in two windows, on the same note; this one's text
        // keeps the keys while the other pad edits.
        let (mine, vcx) =
            cx.add_window_view(|window, cx| NotesPad::new(WeakEntity::new_invalid(), window, cx));
        mine.update_in(vcx, |pad, window, cx| {
            pad.write(None, Some("Ship release"), cx);
            pad.select(None, window, cx);
            pad.write(None, Some("Agenda"), cx);
            pad.focus_body(window, cx);
        });
        let other = vcx.update(pad);
        let agenda = mine.read_with(vcx, |pad, _| pad.selected);
        other.update_in(vcx, |pad, window, cx| {
            pad.select(agenda, window, cx);
            pad.write(None, Some("Agenda, then lunch"), cx);
        });
        vcx.run_until_parked();
        mine.read_with(vcx, |pad, cx| {
            assert_eq!(text(&pad.body, cx), "Agenda, then lunch");
        });

        // The other pad deletes it: this one opens the note left, with
        // that note's own text, so typing on goes into that note alone.
        other.update_in(vcx, |pad, window, cx| pad.delete(window, cx));
        vcx.run_until_parked();
        mine.read_with(vcx, |pad, cx| {
            assert_eq!(pad.selected.and_then(note).unwrap().body, "Ship release");
            assert_eq!(text(&pad.body, cx), "Ship release");
        });
    }

    #[test]
    fn quit_flush_ignores_untouched_unreadable_notes_and_surfaces_failed_dirty_saves() {
        // Initialize BOOK first so a later book().add() does not reset KEEP_OFF.
        LazyLock::force(&BOOK);

        // Untouched unreadable file: no false failure on quit.
        DIRTY.store(false, Ordering::SeqCst);
        *lock(&UNSAVED) = None;
        KEEP_OFF.store(true, Ordering::SeqCst);
        assert!(flush_for_quit().is_none());

        // Edited while unreadable (with no Notes pad open): surfaces failure and keeps dirty state.
        book().add("", "Edited while unreadable", now());
        DIRTY.store(true, Ordering::SeqCst);
        let kept_off = flush_for_quit().expect("dirty edit on unreadable file must fail");
        assert!(kept_off.contains("notes.json can't be read"), "{kept_off}");
        assert!(DIRTY.load(Ordering::SeqCst));
        KEEP_OFF.store(false, Ordering::SeqCst);

        // Deterministic I/O failure (directory at notes.lock) without chmod or root dependence.
        let notes_path = path().unwrap();
        let lock_path = notes_path.with_file_name(LOCK);
        let _ = std::fs::remove_file(&lock_path);
        std::fs::create_dir_all(&lock_path).unwrap();
        let failed = flush_for_quit().expect("directory at notes.lock must fail quit flush");
        assert!(failed.starts_with("Not saved: "), "{failed}");
        assert!(DIRTY.load(Ordering::SeqCst));

        // Removing the blocking directory lets retry write the note and clear unsaved state.
        std::fs::remove_dir(&lock_path).unwrap();
        assert!(flush_for_quit().is_none());
        assert!(!DIRTY.load(Ordering::SeqCst));
        assert!(unsaved().is_none());
        assert!(
            std::fs::read_to_string(&notes_path)
                .unwrap()
                .contains("Edited while unreadable")
        );

        // Explicit discard drops pending unsaved failure so a later quit flush is clean
        // while leaving KEEP_OFF intact.
        book().add("", "Discard me", now());
        DIRTY.store(true, Ordering::SeqCst);
        let _ = std::fs::remove_file(&lock_path);
        std::fs::create_dir_all(&lock_path).unwrap();
        assert!(flush_for_quit().is_some());
        discard_unsaved();
        std::fs::remove_dir(&lock_path).unwrap();
        assert!(!DIRTY.load(Ordering::SeqCst));
        assert!(unsaved().is_none());
        assert!(flush_for_quit().is_none());
    }

    #[gpui::test]
    fn a_title_typed_past_its_length_is_cut_never_emptied(cx: &mut gpui::TestAppContext) {
        let (pad, vcx) =
            cx.add_window_view(|window, cx| NotesPad::new(WeakEntity::new_invalid(), window, cx));
        pad.update_in(vcx, |pad, window, cx| {
            let focus = pad.title.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        vcx.simulate_input(&"x".repeat(200));
        vcx.simulate_input("y");
        vcx.run_until_parked();
        assert_eq!(all_for_test()[0].title, "x".repeat(80));
    }
}
