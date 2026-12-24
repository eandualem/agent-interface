//! The private store for what somebody typed and has not saved: a draft for each
//! path, and texts that nobody else has any more.
//!
//! All of it can hold secrets. So it lies beside the settings, in a folder that
//! only the person can read, and never in the worktree. Each file says which path
//! it is for, so that all of them are found again after a restart.
//!
//! A file that cannot be read can be the only copy of a text. It is never written
//! over and never deleted.
//!
//! Two copies of the app use the folder without a lock. For one path the last one
//! that writes wins.

use std::{
    collections::{HashSet, VecDeque},
    ffi::OsStr,
    fs::{self, File},
    io::{self, ErrorKind, Read as _},
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

use agent_interface_code_text::unsaved::{Draft, DraftError};
use futures::channel::oneshot;
use rustix::{
    fs::{Mode, OFlags, openat},
    io::Errno,
};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::desktop::{
    drafts::{ensure_private_dir, write_profile_file},
    settings_path,
    views::code::file::Target,
};

const FOLDER: &str = "code-drafts";

/// What each file starts with, before the number of its form.
const NAME: &str = "agent-interface code ";

/// The number of the form that is written here. Another form gets a higher one.
const FORM: u32 = 1;

/// Where the head of a file ends at the latest. No system opens paths that are
/// longer.
const HEAD: u64 = 1 << 16;

/// How long a text is kept, in milliseconds: 30 days.
const KEPT_FOR: u64 = 30 * 24 * 60 * 60 * 1000;

pub(super) struct Store {
    folder: PathBuf,
    queue: Arc<Queue>,
}

/// What came of a [`Store::put`].
#[derive(Debug)]
pub(super) struct Outcome {
    /// Whether the disk has it now.
    pub(super) result: io::Result<()>,
    /// A file that cannot be read stood in its place. This is where it is now.
    pub(super) aside: Option<PathBuf>,
}

/// Whose text was kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Whose {
    /// The person's, who chose the one of the disk.
    Mine,
    /// Another program's, from a file that had given way to a save.
    Theirs,
    /// The same, but only its start: the rest was too long to keep.
    StartOfTheirs,
}

/// A text that was kept, see [`Store::keep`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Kept {
    pub(super) file: PathBuf,
    pub(super) target: Target,
    pub(super) whose: Whose,
    /// When, in milliseconds since 1970.
    pub(super) at: u64,
    /// Whether it can be copied as a text, by its first 64 KiB. Another program can
    /// have written any bytes.
    pub(super) is_text: bool,
}

impl Kept {
    /// Until when, in milliseconds since 1970.
    pub(super) fn until(&self) -> u64 {
        self.at.saturating_add(KEPT_FOR)
    }

    /// The text that these bytes of it are, all that were kept. `None` if they are none.
    pub(super) fn text_of<'a>(&self, bytes: &'a [u8]) -> Option<&'a str> {
        text_of(bytes, self.whose == Whose::StartOfTheirs)
    }
}

/// The text that some bytes are. Where the rest of them `is_cut` off they can end within
/// a character, and that is left out.
fn text_of(bytes: &[u8], is_cut: bool) -> Option<&str> {
    let text = match str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) if is_cut && error.error_len().is_none() => {
            str::from_utf8(&bytes[..error.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    // A picture can be all ASCII but for these.
    (!text.contains('\0')).then_some(text)
}

/// A file here that cannot be used. It stays as it is.
#[derive(Debug)]
pub(super) struct Unreadable {
    pub(super) file: PathBuf,
    pub(super) why: Why,
}

#[derive(Debug)]
pub(super) enum Why {
    /// A newer version of the app has written it.
    Newer,
    /// It is cut short, or it is something else.
    Broken,
    /// It is whole, but not for the path that its name stands for.
    Other,
    Failed(io::Error),
}

impl From<DraftError> for Why {
    fn from(error: DraftError) -> Self {
        match error {
            DraftError::Newer => Self::Newer,
            DraftError::Broken => Self::Broken,
        }
    }
}

impl From<io::Error> for Why {
    fn from(error: io::Error) -> Self {
        Self::Failed(error)
    }
}

impl Store {
    /// The one beside the settings.
    pub(super) fn open() -> io::Result<Self> {
        let settings = settings_path().ok_or_else(|| io::Error::other("no settings folder"))?;
        Self::new(settings.with_file_name(FOLDER))
    }

    pub(super) fn new(folder: PathBuf) -> io::Result<Self> {
        let queue = Arc::new(Queue::default());
        let writer = (folder.clone(), queue.clone());
        thread::Builder::new()
            .name(FOLDER.to_owned())
            .spawn(move || write_puts(&writer.0, &writer.1))?;
        Ok(Self { folder, queue })
    }

    /// Store this draft in the place of the one before, or delete that one. This
    /// neither waits nor copies a text. One that still waits for the same path is
    /// never written then, and nothing comes of it.
    pub(super) fn put(&self, target: Target, draft: Option<Draft>) -> oneshot::Receiver<Outcome> {
        self.queue_up(target, draft, false)
    }

    /// Delete the draft of this path, as the person wants it gone: also one that nobody
    /// can read. If that fails it counts as before.
    pub(super) fn delete(&self, target: Target) -> oneshot::Receiver<Outcome> {
        self.queue_up(target, None, true)
    }

    fn queue_up(
        &self,
        target: Target,
        draft: Option<Draft>,
        is_wanted_gone: bool,
    ) -> oneshot::Receiver<Outcome> {
        let (tell, told) = oneshot::channel();
        let put = Put {
            target,
            draft,
            is_wanted_gone,
            tell,
        };
        let mut state = self.queue.lock();
        let mut waiting = state.waiting.iter();
        match waiting.position(|waiting| waiting.target == put.target) {
            Some(place) => state.waiting[place] = put,
            None => state.waiting.push_back(put),
        }
        drop(state);
        self.queue.changed.notify_all();
        told
    }

    /// Wait until all that was put is written, but not longer than this. It is an
    /// error if something still waits, or if the last put for a path failed.
    pub(super) fn wait(&self, at_most: Duration) -> io::Result<()> {
        let changed = &self.queue.changed;
        let (state, _) = changed
            .wait_timeout_while(self.queue.lock(), at_most, |state| !state.is_idle())
            .unwrap_or_else(PoisonError::into_inner);
        if !state.is_idle() {
            let words = "the disk takes too long";
            return Err(io::Error::new(ErrorKind::TimedOut, words));
        }
        let failed = state.failed.first();
        failed.map_or(Ok(()), |failed| Err(copy_of(&failed.error)))
    }

    /// Put all again that could not be written, but for the paths that have
    /// something newer: that would be written over, or deleted.
    pub(super) fn retry(&self) {
        let mut state = self.queue.lock();
        let failed = state.failed.iter();
        let again = failed.filter(|failed| !state.has(&failed.target));
        let again: Vec<_> = again
            .map(|failed| Put {
                target: failed.target.clone(),
                draft: failed.draft.clone(),
                is_wanted_gone: false,
                // Nobody waits for it.
                tell: oneshot::channel().0,
            })
            .collect();
        state.waiting.extend(again);
        drop(state);
        self.queue.changed.notify_all();
    }

    /// The draft of this path. What was put for it is written before, however
    /// long that takes, so this belongs in the background. If that failed it
    /// counts all the same: the disk has an older one then, or none.
    pub(super) fn read(&self, target: &Target) -> Result<Option<Draft>, Unreadable> {
        let state = self.queue.wait_while(|state| state.has(target));
        let mut failed = state.failed.iter();
        if let Some(failed) = failed.find(|failed| failed.target == *target) {
            return Ok(failed.draft.clone());
        }
        drop(state);
        read_draft(&self.folder, target)
    }

    /// The person was told that the draft of this path cannot be read. So it is not
    /// written over or deleted before somebody has its text, whatever it reads like
    /// until then.
    pub(super) fn not_read(&self, target: &Target) {
        self.queue.lock().unread.insert(target.clone());
    }

    /// Somebody has the text of this draft now, and it goes as any other from here on.
    /// Returns whether it was one that could not be read.
    pub(super) fn taken(&self, target: &Target) -> bool {
        self.queue.lock().unread.remove(target)
    }

    /// All paths that have a draft, and the files that do not tell theirs. A path
    /// is no promise that its draft can be read. In the background.
    pub(super) fn list(&self) -> io::Result<(Vec<Target>, Vec<Unreadable>)> {
        drop(self.queue.wait_while(|state| !state.is_idle()));
        let (heads, unreadable) = self.heads("", Kind::Draft.ending())?;
        let targets = heads.into_iter().map(|(_, head, _)| head.target);
        let targets = targets.collect();
        Ok((targets, unreadable))
    }

    /// Keep a text for 30 days, in a file of its own that this gives back. Only
    /// then may the text go elsewhere. In the background.
    pub(super) fn keep(
        &self,
        target: &Target,
        whose: Whose,
        at: u64,
        text: &[u8],
    ) -> io::Result<Kept> {
        let head = Head {
            kind: Kind::Kept(whose, at),
            target: target.clone(),
        };
        let file = self.folder.join(new_name(target, head.kind.ending()));
        let bytes = [head.to_bytes().as_slice(), text].concat();
        let folder = make_folder(&self.folder)?;
        write_profile_file(&file, Some(&bytes))?;
        // It stands there now, and written once more it would only be there twice.
        if let Err(error) = folder.sync_all() {
            tracing::warn!(event = "code_kept_not_synced", error_kind = ?error.kind(), "A kept text may not outlast a power failure");
        }
        Ok(Kept {
            file,
            target: head.target,
            whose,
            at,
            is_text: text_of(text, whose == Whose::StartOfTheirs).is_some(),
        })
    }

    /// What was kept for this path, or for any, the newest first. In the
    /// background.
    pub(super) fn kept(&self, of: Option<&Target>) -> io::Result<(Vec<Kept>, Vec<Unreadable>)> {
        let start = of.map(name).unwrap_or_default();
        let (heads, unreadable) = self.heads(&start, KEPT)?;
        let kept = heads.into_iter().filter_map(|(file, head, is_text)| {
            let Kind::Kept(whose, at) = head.kind else {
                return None;
            };
            Some(Kept {
                file,
                target: head.target,
                whose,
                at,
                is_text,
            })
        });
        let mut kept: Vec<_> = kept.collect();
        // The names of one path are in the order in which they were given.
        kept.sort_by(|one, other| (other.at, &other.file).cmp(&(one.at, &one.file)));
        Ok((kept, unreadable))
    }

    /// The text that was kept. In the background.
    pub(super) fn text(&self, kept: &Kept) -> Result<Vec<u8>, Unreadable> {
        let read = || -> Result<Vec<u8>, Why> {
            let name = kept.file.file_name().and_then(OsStr::to_str);
            let bytes = read_whole(&self.folder, name.ok_or(Why::Other)?)?;
            let bytes = bytes.ok_or_else(|| io::Error::from(ErrorKind::NotFound))?;
            let (_, text) = Head::read(&bytes)?;
            Ok(text.to_vec())
        };
        read().map_err(|why| Unreadable {
            file: kept.file.clone(),
            why,
        })
    }

    /// Delete a text that was kept. In the background.
    pub(super) fn forget(&self, kept: &Kept) -> io::Result<()> {
        delete(&self.folder, &kept.file)
    }

    /// Delete all that was kept for 30 days. In the background.
    pub(super) fn forget_old(&self, now: u64) -> io::Result<()> {
        let (kept, _) = self.kept(None)?;
        let old = kept
            .iter()
            .filter(|kept| now.saturating_sub(kept.at) >= KEPT_FOR);
        old.map(|kept| self.forget(kept)).fold(Ok(()), Result::and)
    }

    /// What stands at the start of each file whose name starts and ends so.
    fn heads(&self, start: &str, end: &str) -> io::Result<(Vec<Headed>, Vec<Unreadable>)> {
        let (mut heads, mut unreadable) = (Vec::new(), Vec::new());
        let entries = match fs::read_dir(&self.folder) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok((heads, unreadable)),
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !name.starts_with(start) || !name.ends_with(end) {
                continue;
            }
            match read_head(&self.folder, name) {
                Ok(Some((head, is_text))) => heads.push((entry.path(), head, is_text)),
                // Deleted since.
                Ok(None) => {}
                Err(why) => unreadable.push(Unreadable {
                    file: entry.path(),
                    why,
                }),
            }
        }
        Ok((heads, unreadable))
    }
}

impl Drop for Store {
    /// The thread writes what still waits and ends.
    fn drop(&mut self) {
        self.queue.lock().is_closed = true;
        self.queue.changed.notify_all();
    }
}

// ----------------------------------------------------------------- The thread

#[derive(Default)]
struct Queue {
    state: Mutex<State>,
    changed: Condvar,
}

/// Locked only to move values, never while something is written.
#[derive(Default)]
struct State {
    /// The first one is written next. There is never more than one for a path.
    waiting: VecDeque<Put>,
    /// The path that is written for just now.
    writing: Option<Target>,
    /// The last put of each path where that could not be written.
    failed: Vec<Failed>,
    /// See [`Store::not_read`].
    unread: HashSet<Target>,
    is_closed: bool,
}

struct Failed {
    target: Target,
    draft: Option<Draft>,
    error: io::Error,
}

struct Put {
    target: Target,
    draft: Option<Draft>,
    /// See [`Store::delete`].
    is_wanted_gone: bool,
    tell: oneshot::Sender<Outcome>,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_while(&self, is_early: impl Fn(&State) -> bool) -> MutexGuard<'_, State> {
        self.changed
            .wait_while(self.lock(), |state| is_early(state))
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn is_idle(&self) -> bool {
        self.waiting.is_empty() && self.writing.is_none()
    }

    /// Whether something for this path is not written yet.
    fn has(&self, target: &Target) -> bool {
        self.writing.as_ref() == Some(target)
            || self.waiting.iter().any(|put| put.target == *target)
    }
}

/// An error can be told more than once and has no copy of its own.
fn copy_of(error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), error.to_string())
}

/// Write what is put, one after the other. There is one thread for it, so an
/// older draft never comes after a newer one.
fn write_puts(folder: &Path, queue: &Queue) {
    loop {
        let mut state = queue.wait_while(|state| state.waiting.is_empty() && !state.is_closed);
        let Some(Put {
            target,
            draft,
            is_wanted_gone,
            tell,
        }) = state.waiting.pop_front()
        else {
            return;
        };
        state.writing = Some(target.clone());
        let is_unread = state.unread.contains(&target);
        drop(state);

        let outcome = match &draft {
            Some(draft) => write_draft(folder, &target, draft, is_unread),
            None if is_wanted_gone => Outcome {
                result: delete(folder, &folder.join(draft_name(&target))),
                aside: None,
            },
            None if is_unread => Outcome {
                result: Ok(()),
                aside: None,
            },
            None => Outcome {
                result: delete_draft(folder, &target),
                aside: None,
            },
        };
        let error = outcome.result.as_ref().err().map(copy_of);
        // What nobody has read is elsewhere then, or it is gone.
        let is_out_of_the_way =
            outcome.aside.is_some() || error.is_none() && (draft.is_some() || is_wanted_gone);
        // Nobody has to wait for it.
        let _ = tell.send(outcome);
        if let Some(error) = &error {
            tracing::warn!(event = "code_draft_not_stored", error_kind = ?error.kind(), "Unsaved code was not stored");
        }

        let mut state = queue.lock();
        state.writing = None;
        if is_out_of_the_way {
            state.unread.remove(&target);
        }
        // Where it could not be deleted all is as before.
        if !is_wanted_gone || error.is_none() {
            state.failed.retain(|failed| failed.target != target);
        }
        if let Some(error) = error
            && !is_wanted_gone
        {
            state.failed.push(Failed {
                target,
                draft,
                error,
            });
        }
        drop(state);
        queue.changed.notify_all();
    }
}

/// Another copy of the app can have put a file there since the last draft, so
/// this looks each time whether there is one that cannot be read. One that
/// `is_unread`, see [`Store::not_read`], is moved aside as well.
fn write_draft(folder: &Path, target: &Target, draft: &Draft, is_unread: bool) -> Outcome {
    let file = folder.join(draft_name(target));
    let mut aside = None;
    let mut replace = || {
        // Nothing is moved in a folder that is not ours, as behind a link.
        make_folder(folder)?;
        let is_in_the_way = match read_draft(folder, target) {
            Ok(there) => there.is_some() && is_unread,
            Err(_) => true,
        };
        if is_in_the_way {
            let place = folder.join(new_name(target, "aside"));
            fs::rename(&file, &place)?;
            aside = Some(place);
        }
        let head = Head {
            kind: Kind::Draft,
            target: target.clone(),
        };
        write(folder, &file, &[head.to_bytes(), draft.to_bytes()].concat())
    };
    let result = replace();
    Outcome { result, aside }
}

/// One that says it is something else stays. Nothing is written, so it is in
/// nobody's way.
fn delete_draft(folder: &Path, target: &Target) -> io::Result<()> {
    match read_draft(folder, target) {
        Ok(Some(_)) => delete(folder, &folder.join(draft_name(target))),
        // It can be there still, and would come back after a restart.
        Err(Unreadable {
            why: Why::Failed(error),
            ..
        }) => Err(error),
        Ok(None) | Err(_) => Ok(()),
    }
}

// ------------------------------------------------------------------ The files

/// What the names of kept texts end with.
const KEPT: &str = "kept";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Draft,
    /// Whose text it is, and since when it is kept.
    Kept(Whose, u64),
}

impl Kind {
    fn ending(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Kept(..) => KEPT,
        }
    }
}

/// What stands before the text in each file: a line with a name and a number, one
/// with what it is and the lengths of the two paths, and then these, a line each.
/// They are bytes, as a worktree need not have a name that is text.
#[derive(Debug, PartialEq, Eq)]
struct Head {
    kind: Kind,
    target: Target,
}

/// A file, what stands at its start, and whether a text begins behind that.
type Headed = (PathBuf, Head, bool);

const WHOSE: [(Whose, &str); 3] = [
    (Whose::Mine, "mine"),
    (Whose::Theirs, "theirs"),
    (Whose::StartOfTheirs, "start-of-theirs"),
];

impl Head {
    fn to_bytes(&self) -> Vec<u8> {
        let kind = match self.kind {
            Kind::Draft => "draft".to_owned(),
            Kind::Kept(whose, at) => {
                let word = WHOSE.iter().find(|(one, _)| *one == whose);
                format!("{} {at}", word.map_or("", |(_, word)| *word))
            }
        };
        let worktree = self.target.worktree.as_os_str().as_bytes();
        let path = self.target.path.as_bytes();
        let lengths = format!("{} {}", worktree.len(), path.len());
        let lines = format!("{NAME}{FORM}\n{kind} {lengths}\n");
        [lines.as_bytes(), worktree, b"\n", path, b"\n"].concat()
    }

    /// Take the head of a file, and what follows it.
    fn read(bytes: &[u8]) -> Result<(Self, &[u8]), Why> {
        let mut parts = bytes.splitn(3, |byte| *byte == b'\n');
        let mut line = || str::from_utf8(parts.next()?).ok();
        // Before a look at the rest, which can be anything if this is higher.
        let form = line().and_then(|form| form.strip_prefix(NAME)?.parse::<u32>().ok());
        match form {
            Some(FORM) => {}
            Some(form) if form > FORM => return Err(Why::Newer),
            _ => return Err(Why::Broken),
        }
        let fields = line();
        let rest = parts.next();
        let head = fields
            .zip(rest)
            .and_then(|(fields, rest)| Self::read_fields(fields, rest));
        head.ok_or(Why::Broken)
    }

    fn read_fields<'a>(fields: &str, rest: &'a [u8]) -> Option<(Self, &'a [u8])> {
        let fields: Vec<_> = fields.split(' ').collect();
        let (kind, worktree, path) = match fields[..] {
            ["draft", worktree, path] => (Kind::Draft, worktree, path),
            [word, at, worktree, path] => {
                let (whose, _) = WHOSE.iter().find(|(_, one)| *one == word)?;
                (Kind::Kept(*whose, at.parse().ok()?), worktree, path)
            }
            _ => return None,
        };
        let (worktree, rest) = read_line(rest, worktree)?;
        let (path, rest) = read_line(rest, path)?;
        let target = Target {
            worktree: OsStr::from_bytes(worktree).into(),
            path: str::from_utf8(path).ok()?.to_owned(),
        };
        Some((Self { kind, target }, rest))
    }
}

/// So many bytes with the line end after them, and what follows.
fn read_line<'a>(bytes: &'a [u8], length: &str) -> Option<(&'a [u8], &'a [u8])> {
    let (line, rest) = bytes.split_at_checked(length.parse().ok()?)?;
    Some((line, rest.strip_prefix(b"\n")?))
}

/// What the names of all files for this path start with.
fn name(target: &Target) -> String {
    let worktree = target.worktree.as_os_str().as_bytes();
    let mut hash = Sha256::new();
    // Without the lengths, two paths could end up as the same bytes.
    for part in [worktree, target.path.as_bytes()] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    format!("{:x}", hash.finalize())
}

fn draft_name(target: &Target) -> String {
    format!("{}.{}", name(target), Kind::Draft.ending())
}

/// A name that no file has or had.
fn new_name(target: &Target, ending: &str) -> String {
    format!("{}.{}.{ending}", name(target), Uuid::now_v7().simple())
}

fn read_draft(folder: &Path, target: &Target) -> Result<Option<Draft>, Unreadable> {
    let name = draft_name(target);
    let read = || -> Result<Option<Draft>, Why> {
        let Some(bytes) = read_whole(folder, &name)? else {
            return Ok(None);
        };
        let (head, draft) = Head::read(&bytes)?;
        if head.kind != Kind::Draft || head.target != *target {
            return Err(Why::Other);
        }
        Ok(Some(Draft::from_bytes(draft)?))
    };
    read().map_err(|why| Unreadable {
        file: folder.join(&name),
        why,
    })
}

fn read_head(folder: &Path, name_of_file: &str) -> Result<Option<(Head, bool)>, Why> {
    let Some(file) = open(folder, name_of_file)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(HEAD).read_to_end(&mut bytes)?;
    let (head, text) = Head::read(&bytes)?;
    let is_cut = bytes.len() as u64 == HEAD;
    let is_cut = is_cut || matches!(head.kind, Kind::Kept(Whose::StartOfTheirs, _));
    let is_text = text_of(text, is_cut).is_some();
    let is_its_name =
        name_of_file.starts_with(&name(&head.target)) && name_of_file.ends_with(head.kind.ending());
    if is_its_name {
        Ok(Some((head, is_text)))
    } else {
        Err(Why::Other)
    }
}

fn read_whole(folder: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    let Some(mut file) = open(folder, name)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// Open a file of the folder, neither of them through a link. `None` if it is not
/// there.
fn open(folder: &Path, name: &str) -> io::Result<Option<File>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    // A pipe without a writer would otherwise hold the open for good.
    let opened = rustix::fs::open(folder, flags | OFlags::DIRECTORY, Mode::empty())
        .and_then(|folder| openat(&folder, name, flags | OFlags::NONBLOCK, Mode::empty()));
    let file = match opened {
        Err(Errno::NOENT) => return Ok(None),
        opened => File::from(opened?),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("it is not a file"));
    }
    Ok(Some(file))
}

/// Write a whole file, so that it is also there after a power failure.
fn write(folder: &Path, file: &Path, bytes: &[u8]) -> io::Result<()> {
    let folder = make_folder(folder)?;
    write_profile_file(file, Some(bytes))?;
    folder.sync_all()
}

/// Delete a file, if it is still there. A power failure does not bring it back.
fn delete(folder: &Path, file: &Path) -> io::Result<()> {
    let folder = make_folder(folder)?;
    if let Err(error) = fs::remove_file(file)
        && error.kind() != ErrorKind::NotFound
    {
        return Err(error);
    }
    folder.sync_all()
}

/// Open the folder, and make it if it is not there. With a new one the folder
/// above is synced too, or a power failure could take all of it.
fn make_folder(folder: &Path) -> io::Result<File> {
    let is_new = fs::symlink_metadata(folder).is_err();
    let made = ensure_private_dir(folder)?;
    if is_new && let Some(above) = folder.parent() {
        File::open(above)?.sync_all()?;
    }
    Ok(made)
}

#[cfg(test)]
mod tests;
