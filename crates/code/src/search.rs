//! Looks for a text in many files of a worktree.
//!
//! Which files is for the caller to say: the tree of the worktree knows them
//! already, so no letter that is typed starts a process. Files are read side
//! by side but handed out in the order they were named, so what a person sees
//! only ever grows at its end.

use std::{
    collections::HashMap,
    io::Read as _,
    iter,
    ops::{ControlFlow, Range},
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
};

use crate::{
    Until, changes, git,
    matcher::{Line, Matcher},
};

#[cfg(test)]
mod tests;

/// The most lines one search gives.
pub const MOST: usize = 10_000;

/// The most threads one search reads with.
const THREADS: usize = 4;

/// How much is read or looked at between two looks at whether it is still
/// wanted.
const STEP: usize = 1 << 20;

/// Git's own measure: a NUL this near the start makes a file binary.
const BINARY: usize = 8000;

/// The most characters shown of a line, and how many of them stand before the
/// first mark when the line is longer.
const SHOWN: usize = 200;
const BEFORE: usize = 40;

/// The lines of one file that hold what was looked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileMatches {
    /// The file, as the caller named it.
    pub path: String,
    /// At least one, from the top down.
    pub lines: Vec<FoundLine>,
}

/// A line that holds what was looked for, short enough to be shown in a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundLine {
    /// Which line of the file, counted from 0.
    pub number: usize,
    /// The byte of the line `shown` starts at. Past 0, something is left out
    /// before it.
    pub from: usize,
    /// The line, or the part of a long one around its first mark.
    pub shown: String,
    /// The bytes of `shown` that were found, in order and apart.
    pub marks: Vec<Range<usize>>,
    /// Whether something is left out after `shown`.
    pub goes_on: bool,
}

/// How a search ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Every file was looked at, but for those that are left out.
    Whole,
    /// There are more than [`MOST`] lines. The first of them were given.
    TooMany,
    /// It was cancelled or ran out of time.
    Stopped,
}

/// Look in the files at `paths` below the canonical folder `top`, and give
/// those that hold something to `found`, in the order of `paths`. After `until`
/// has passed nothing more is given. A file that is gone, cannot be read, is no
/// text, is larger than [`git::BIG`] or is reached through a link is left out.
/// Returns once no file is being looked at any more, also after
/// [`End::TooMany`].
pub fn search(
    top: &Path,
    paths: &[impl AsRef<str> + Sync],
    matcher: &Matcher,
    until: &Until,
    found: impl FnMut(FileMatches),
) -> End {
    let threads = thread::available_parallelism().map_or(1, usize::from);
    let (next, lines) = (&AtomicUsize::new(0), &AtomicUsize::new(0));
    let (give, take) = mpsc::channel();
    thread::scope(|scope| {
        for _ in 0..threads.min(THREADS).min(paths.len()) {
            let (give, matcher) = (give.clone(), matcher.clone());
            let work = move || {
                // Files are begun in order. Once those begun hold too many
                // lines, no later one can still be given.
                while !until.passed() && lines.load(Ordering::Relaxed) <= MOST {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(path) = paths.get(at) else { break };
                    let matches = look(top, path.as_ref(), &matcher, until);
                    lines.fetch_add(matches.len(), Ordering::Relaxed);
                    if give.send((at, matches)).is_err() {
                        break;
                    }
                }
            };
            // The others do its part if it cannot be started. Without any, no
            // file is looked at, and the search says that it was stopped.
            let named = thread::Builder::new().name("code-search".into());
            let _ = named.spawn_scoped(scope, work);
        }
        drop(give);
        hand_out(take, paths, until, found)
    })
}

/// Put what the threads found back in order.
fn hand_out(
    take: Receiver<(usize, Vec<FoundLine>)>,
    paths: &[impl AsRef<str>],
    until: &Until,
    mut found: impl FnMut(FileMatches),
) -> End {
    let mut early = HashMap::new();
    let (mut next, mut left) = (0, MOST);
    for (at, lines) in take {
        early.insert(at, lines);
        while let Some(mut lines) = early.remove(&next) {
            // Also because a file that was being looked at then lacks lines.
            if until.passed() {
                return End::Stopped;
            }
            let more = lines.len() > left;
            lines.truncate(left);
            left -= lines.len();
            if !lines.is_empty() {
                let path = paths[next].as_ref().to_owned();
                found(FileMatches { path, lines });
            }
            if more {
                return End::TooMany;
            }
            next += 1;
        }
    }
    if next == paths.len() {
        End::Whole
    } else {
        End::Stopped
    }
}

/// The lines of one file, at most one more than are given in all.
fn look(top: &Path, path: &str, matcher: &Matcher, until: &Until) -> Vec<FoundLine> {
    let mut lines = Vec::new();
    if let Some(text) = read(top, path, until) {
        // No more marks than characters can be seen of a line.
        matcher.lines(pieces(&text), SHOWN, until, |line| {
            lines.push(FoundLine::of(line));
            if lines.len() > MOST {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
    }
    lines
}

/// The text of a file as the open file shows it: what is not UTF-8 is read
/// with `U+FFFD` in its place.
fn read(top: &Path, path: &str, until: &Until) -> Option<String> {
    let (mut file, data) = changes::open_inside_worktree(top, path).ok()?;
    let size = usize::try_from(data.len()).ok()?;
    if size > git::BIG {
        return None;
    }
    // One byte more, so the end is found without growing.
    let mut bytes = Vec::with_capacity(size + 1);
    loop {
        let before = bytes.len();
        let mut step = (&mut file).take(STEP as u64);
        let ended = step.read_to_end(&mut bytes).ok()? < STEP;
        let binary = before == 0 && bytes[..bytes.len().min(BINARY)].contains(&0);
        // It may have grown since its size was asked for.
        if binary || bytes.len() > git::BIG || until.passed() {
            return None;
        }
        if ended {
            break;
        }
    }
    Some(match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    })
}

/// A text in pieces of a [`STEP`].
fn pieces(mut text: &str) -> impl Iterator<Item = &str> {
    iter::from_fn(move || {
        let (piece, rest) = text.split_at(text.floor_char_boundary(STEP));
        text = rest;
        (!piece.is_empty()).then_some(piece)
    })
}

impl FoundLine {
    fn of(line: Line<'_>) -> Self {
        let shown = shown(line.text, line.marks[0].start);
        let marks = line.marks.iter().take_while(|mark| mark.start < shown.end);
        let inside =
            |mark: &Range<usize>| mark.start - shown.start..mark.end.min(shown.end) - shown.start;
        Self {
            number: line.number,
            from: shown.start,
            shown: line.text[shown.clone()].to_owned(),
            marks: marks.map(inside).collect(),
            goes_on: shown.end < line.text.len(),
        }
    }
}

/// The part of a line that is shown when its first mark starts at `first`.
fn shown(text: &str, first: usize) -> Range<usize> {
    let end = |from: usize| {
        let mut chars = text[from..].char_indices();
        chars.nth(SHOWN).map_or(text.len(), |(at, _)| from + at)
    };
    if end(0) == text.len() {
        return 0..text.len();
    }
    let mut before = text[..first].char_indices().rev();
    let from = before.nth(BEFORE - 1).map_or(0, |(at, _)| at);
    from..end(from)
}
