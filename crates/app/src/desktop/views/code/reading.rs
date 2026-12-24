//! Reading one file of a worktree and the text its changes are counted from.
//!
//! This runs on a thread of its own and knows no view. The working file is
//! read from the disk alone: Git, asked about it, could run the filters of the
//! repository. Only the base text comes from Git's objects.

use std::{
    fs,
    path::Path,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

use agent_interface_code::{
    Until, blob,
    changes::{self, ChangeStatus, SafePathError, WorktreeChanges},
    endings, git,
};
use agent_interface_code_text::{
    reading::{self, Unread},
    text::Text,
};

const LINK: &str = "This is a link, which Code does not follow";
const NAME: &str = "This file's name cannot be read";
const LARGE: &str = "Too large to show here";
pub(super) const EMPTY: &str = "This file is empty";

/// Where the text comes from that a file is compared with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Base {
    /// Nobody knows yet what changed in the worktree.
    Pending,
    /// The file has not changed.
    Same,
    /// There was no such file.
    Empty,
    /// The file as it was in a commit, under the name it had there.
    At { commit: String, path: String },
}

impl Base {
    /// The base of a file, by what is known to have changed.
    pub(super) fn of(path: &str, changes: Option<&WorktreeChanges>) -> Self {
        let Some(changes) = changes else {
            return Self::Pending;
        };
        let Some(file) = changes.files.iter().find(|file| file.path == path) else {
            return Self::Same;
        };
        match (&changes.base, file.status) {
            (None, _) | (_, ChangeStatus::Added | ChangeStatus::Untracked) => Self::Empty,
            (Some(commit), _) => Self::At {
                commit: commit.clone(),
                path: file.from.as_ref().unwrap_or(&file.path).clone(),
            },
        }
    }
}

/// What was read, as it becomes known.
#[derive(Debug)]
pub(super) enum Answer {
    /// The file. Its base follows, unless that is [`Base::Pending`].
    Text(Text),
    /// The text to compare it with. `None` if Git cannot give it.
    Base(Option<Text>),
    /// What to say in place of the text. Nothing follows.
    Words(String),
}

/// What is shown of the file already. Of texts with the same bytes only one is
/// kept, so that whoever gets them sees by the version whether anything changed,
/// and never has to compare them.
#[derive(Clone, Debug, Default)]
pub(super) struct Held {
    pub(super) text: Option<Text>,
    /// And where it came from.
    pub(super) base: Option<(Base, Text)>,
}

impl Held {
    fn or_new(&self, text: Text) -> Text {
        let base = self.base.as_ref().map(|(_, base)| base);
        let mut held = self.text.iter().chain(base);
        held.find(|held| held.is_same(&text))
            .cloned()
            .unwrap_or(text)
    }
}

/// Read a file and its base, and tell each as soon as it is there. Once
/// `cancel` is set nothing more is told.
pub(super) fn read(
    worktree: &Path,
    path: &str,
    base: &Base,
    held: &Held,
    cancel: &Arc<AtomicBool>,
    mut tell: impl FnMut(Answer),
) {
    let until = Until::with_cancel(Instant::now() + changes::TIMEOUT, Arc::clone(cancel));
    let read = working(worktree, path, cancel);
    if until.is_cancelled() {
        return;
    }
    let text = match read {
        Ok(text) => held.or_new(text),
        Err(words) => return tell(Answer::Words(words)),
    };
    // A file that was emptied still has lines taken out to show, so what is
    // said of an empty one waits for its base.
    let is_empty = text.end() == 0;
    if !is_empty || *base == Base::Pending {
        tell(Answer::Text(text.clone()));
    }
    let before = match (base, &held.base) {
        (Base::Pending, _) => return,
        (Base::Same, _) => Some(text.clone()),
        (Base::Empty, _) => Some(Text::new("")),
        // What a commit holds never changes. Whether Git turns the line endings of
        // the file can change, and does not matter where there is no CR.
        (Base::At { .. }, Some((from, before)))
            if from == base && !has_cr(before) && !has_cr(&text) =>
        {
            Some(before.clone())
        }
        (Base::At { commit, path: name }, _) => {
            let mut before = blob::text_at(worktree, commit, name, &until);
            if has_cr(&text) && endings::is_crlf(text.chunks()) {
                before = before.map(|before| endings::as_crlf(worktree, path, before, &until));
            }
            before.map(|before| Text::new(&before))
        }
    };
    let base = before.map(|before| {
        if before.is_same(&text) {
            text.clone()
        } else {
            held.or_new(before)
        }
    });
    if until.is_cancelled() {
        return;
    }
    if is_empty {
        if base.as_ref().is_none_or(|base| base.end() == 0) {
            return tell(Answer::Words(EMPTY.to_owned()));
        }
        tell(Answer::Text(text));
    }
    tell(Answer::Base(base));
}

/// The text of the working file, or what to say in its place.
fn working(worktree: &Path, path: &str, cancel: &AtomicBool) -> Result<Text, String> {
    let data = changes::lstat_inside_worktree(worktree, path).map_err(|error| match error {
        SafePathError::Symlink => LINK.to_owned(),
        // A file can also stand where a folder above this one was.
        SafePathError::NotFound | SafePathError::NotRegular => missing(worktree, path),
        SafePathError::InvalidPath if path.contains('\u{FFFD}') => NAME.to_owned(),
        SafePathError::InvalidPath => failed("invalid path"),
        SafePathError::Io(error) => failed(error),
    })?;
    if data.is_dir() {
        if is_other_repository(&worktree.join(path)) {
            return Err("Another repository's folder".to_owned());
        }
        return Err(missing(worktree, path));
    }
    if data.len() > git::BIG as u64 {
        return Err(LARGE.to_owned());
    }
    let read = reading::read(worktree, Path::new(path), cancel).map_err(|error| match error {
        Unread::Link => LINK.to_owned(),
        Unread::Missing => missing(worktree, path),
        Unread::Binary => "Not a text file".to_owned(),
        Unread::TooLarge => LARGE.to_owned(),
        Unread::NotAFile => failed("not a regular file"),
        Unread::Outside | Unread::Git => failed("invalid path"),
        Unread::Failed(error) => failed(error),
        // Nobody is told.
        Unread::Cancelled => String::new(),
    })?;
    if read.damaged {
        return Err("This file is not UTF-8 text".to_owned());
    }
    Ok(Text::new(&read.text))
}

/// Whether another repository stands in this folder. That of a submodule which is
/// not checked out is empty.
fn is_other_repository(folder: &Path) -> bool {
    let is_empty = || fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_none());
    fs::symlink_metadata(folder.join(".git")).is_ok() || is_empty()
}

fn missing(worktree: &Path, path: &str) -> String {
    if !worktree.is_dir() {
        "This worktree is no longer there".to_owned()
    } else if path.contains('\u{FFFD}') {
        NAME.to_owned()
    } else {
        "This file is no longer there".to_owned()
    }
}

fn failed(why: impl std::fmt::Display) -> String {
    format!("Could not read this file: {why}")
}

fn has_cr(text: &Text) -> bool {
    text.chunks().any(|piece| piece.contains('\r'))
}

#[cfg(test)]
mod tests;
