//! Read-only stand-in file view for Code, replaced later by `code-text`.
//!
//! Displays one working-tree file at a time in monospace through
//! [`gpui::uniform_list`], keeping a single [`Arc<str>`] buffer plus line-start
//! offsets (never a [`String`] per line). Reads run off the UI thread through
//! [`agent_interface_code::changes::open_inside_worktree`], refusing symlinks
//! in any path component, bounding reads to `git::BIG + 1` bytes regardless of
//! file metadata, and using an independent cancel flag and job token so
//! switching files never cancels worktree reads.

use std::{
    cell::Cell,
    io::{self, Read},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use agent_interface_code::{
    changes::{self, SafePathError},
    git,
};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    Context, ListHorizontalSizingBehavior, Pixels, ScrollStrategy, SharedString, Task,
    UniformListScrollHandle, Window, canvas, div, point, prelude::*, px, uniform_list,
};

use super::CancelOnDrop;
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// Chunk size for off-UI-thread working-tree reads (64 KiB).
const READ_CHUNK: usize = 64 * 1024;

/// Prefix length inspected for NUL bytes to classify a file as binary.
const BINARY_PROBE_LEN: usize = 8_000;

/// Maximum characters shaped on a single display line before truncating with `…`.
const MAX_LINE_CHARS: usize = 2_000;

/// Number of spaces shown for each horizontal tab on screen.
const TAB_SPACES: usize = 4;

/// Delay before showing `"Reading…"` so quick local reads do not flash.
const READING_DELAY: Duration = Duration::from_millis(150);

struct ReadJob {
    token: u64,
    _cancel: CancelOnDrop,
}

/// One loaded text file backed by a single [`Arc<str>`] plus byte offsets of
/// each line start and the index of the widest on-screen line.
#[derive(Debug)]
struct Document {
    text: Arc<str>,
    line_starts: Vec<usize>,
    longest_line: usize,
}

impl Document {
    fn from_text(text: Arc<str>, cancel: &AtomicBool) -> Option<Self> {
        let bytes = text.as_bytes();
        let mut line_starts = vec![0];
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\n' && i + 1 < bytes.len() {
                line_starts.push(i + 1);
            }
        }

        let mut longest_line = 0usize;
        let mut longest_width = 0usize;
        for (idx, &start) in line_starts.iter().enumerate() {
            if idx & 0xfff == 0 && cancel.load(Ordering::Acquire) {
                return None;
            }
            let end = line_starts.get(idx + 1).copied().unwrap_or(text.len());
            let line = strip_line_ending(&text[start..end]);
            let width = display_width(line);
            if width > longest_width {
                longest_width = width;
                longest_line = idx;
            }
        }

        Some(Self {
            text,
            line_starts,
            longest_line,
        })
    }

    fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    fn raw_line(&self, index: usize) -> &str {
        let start = self.line_starts[index];
        let end = self
            .line_starts
            .get(index + 1)
            .copied()
            .unwrap_or(self.text.len());
        strip_line_ending(&self.text[start..end])
    }
}

fn strip_line_ending(mut slice: &str) -> &str {
    if let Some(s) = slice.strip_suffix('\n') {
        slice = s;
    }
    if let Some(s) = slice.strip_suffix('\r') {
        slice = s;
    }
    slice
}

/// On-screen column width of `line` with tabs expanded to [`TAB_SPACES`] and
/// length capped at [`MAX_LINE_CHARS`] characters plus an ellipsis.
fn display_width(line: &str) -> usize {
    let mut width = 0usize;
    let mut chars = 0usize;
    for ch in line.chars() {
        if chars == MAX_LINE_CHARS {
            width += 1;
            break;
        }
        width += if ch == '\t' { TAB_SPACES } else { 1 };
        chars += 1;
    }
    width
}

/// Format one raw line for screen display only: expands `\t` to four spaces
/// and cuts lines over [`MAX_LINE_CHARS`] characters with `"…"`.
fn format_display_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len().min(MAX_LINE_CHARS));
    let mut chars = 0usize;
    for ch in line.chars() {
        if chars == MAX_LINE_CHARS {
            out.push('\u{2026}');
            break;
        }
        if ch == '\t' {
            out.push_str("    ");
        } else {
            out.push(ch);
        }
        chars += 1;
    }
    out
}

enum ReadOutcome {
    Ready(Arc<Document>),
    Message(String),
    Cancelled,
}

struct ReadAnswer {
    token: u64,
    outcome: ReadOutcome,
}

fn not_found_message(worktree: &Path, rel: &str) -> String {
    if !worktree.is_dir() {
        "This worktree is no longer there".to_owned()
    } else if rel.contains('\u{FFFD}') {
        "This file's name cannot be read".to_owned()
    } else {
        "This file is no longer there".to_owned()
    }
}

fn read_bounded_bytes<R: Read>(
    reader: &mut R,
    hint_len: u64,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, ReadOutcome> {
    let max_bytes = git::BIG + 1;
    let initial_cap = usize::try_from(hint_len)
        .unwrap_or(READ_CHUNK)
        .min(READ_CHUNK);
    let mut buf = Vec::with_capacity(initial_cap);
    let mut chunk = vec![0u8; READ_CHUNK];
    let mut checked_binary = false;

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(ReadOutcome::Cancelled);
        }
        let remaining = max_bytes.saturating_sub(buf.len());
        if remaining == 0 {
            return Err(ReadOutcome::Message("Too large to show here".to_owned()));
        }
        let want = remaining.min(chunk.len());
        let n = match reader.read(&mut chunk[..want]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                return Err(ReadOutcome::Message(format!(
                    "Could not read this file: {err}"
                )));
            }
        };
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > git::BIG {
            return Err(ReadOutcome::Message("Too large to show here".to_owned()));
        }
        if !checked_binary && buf.len() >= BINARY_PROBE_LEN {
            if buf[..BINARY_PROBE_LEN].contains(&0) {
                return Err(ReadOutcome::Message("Not a text file".to_owned()));
            }
            checked_binary = true;
            let target = usize::try_from(hint_len)
                .unwrap_or(0)
                .min(git::BIG)
                .saturating_sub(buf.len());
            buf.reserve(target);
        }
    }

    if cancel.load(Ordering::Acquire) {
        return Err(ReadOutcome::Cancelled);
    }
    if buf.is_empty() {
        return Err(ReadOutcome::Message("This file is empty".to_owned()));
    }
    if !checked_binary && buf[..buf.len().min(BINARY_PROBE_LEN)].contains(&0) {
        return Err(ReadOutcome::Message("Not a text file".to_owned()));
    }
    Ok(buf)
}

fn read_file_off_thread(worktree: &Path, rel: &str, cancel: &AtomicBool) -> ReadOutcome {
    if cancel.load(Ordering::Acquire) {
        return ReadOutcome::Cancelled;
    }
    let (mut file, meta) = match changes::open_inside_worktree(worktree, rel) {
        Ok(pair) => pair,
        Err(SafePathError::Symlink) => {
            return ReadOutcome::Message("This is a link, which Code does not follow".to_owned());
        }
        Err(SafePathError::NotFound) => {
            return ReadOutcome::Message(not_found_message(worktree, rel));
        }
        Err(SafePathError::NotRegular) => {
            let msg = match changes::lstat_inside_worktree(worktree, rel) {
                Ok(meta) if meta.is_dir() => "Another repository's folder".to_owned(),
                Err(SafePathError::Symlink) => {
                    "This is a link, which Code does not follow".to_owned()
                }
                Err(SafePathError::NotFound) => not_found_message(worktree, rel),
                Err(SafePathError::Io(err)) => format!("Could not read this file: {err}"),
                _ => "Could not read this file: not a regular file".to_owned(),
            };
            return ReadOutcome::Message(msg);
        }
        Err(SafePathError::InvalidPath) => {
            let msg = if rel.contains('\u{FFFD}') {
                "This file's name cannot be read".to_owned()
            } else {
                "Could not read this file: invalid path".to_owned()
            };
            return ReadOutcome::Message(msg);
        }
        Err(SafePathError::Io(err)) => {
            return ReadOutcome::Message(format!("Could not read this file: {err}"));
        }
    };

    if meta.len() > git::BIG as u64 {
        return ReadOutcome::Message("Too large to show here".to_owned());
    }
    let buf = match read_bounded_bytes(&mut file, meta.len(), cancel) {
        Ok(buf) => buf,
        Err(outcome) => return outcome,
    };

    let text: Arc<str> = match String::from_utf8(buf) {
        Ok(s) => Arc::from(s),
        Err(err) => Arc::from(String::from_utf8_lossy(err.as_bytes()).into_owned()),
    };
    let Some(doc) = Document::from_text(text, cancel) else {
        return ReadOutcome::Cancelled;
    };
    if cancel.load(Ordering::Acquire) {
        return ReadOutcome::Cancelled;
    }
    ReadOutcome::Ready(Arc::new(doc))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    worktree: PathBuf,
    path: String,
}

enum State {
    Empty,
    Loading { token: u64, show_reading: bool },
    Ready(Arc<Document>),
    Message(String),
}

#[derive(Clone, Copy, Debug)]
struct Wanted {
    line: usize,
    /// `(offset.y, list_height)` where the list stopped short of `line`.
    settled: Option<(Pixels, Pixels)>,
}

/// Returns `wanted` while it still holds at the list's `(offset_y, height)`.
///
/// A settled target clears only when `offset_y` moves by at least 1 px at the
/// same list height (a manual scroll). A height change lets GPUI clamp the
/// offset on its own and does not count as scrolling.
fn active_wanted(wanted: Option<Wanted>, offset_y: Pixels, height: Pixels) -> Option<Wanted> {
    let w = wanted?;
    if let Some((settled_y, settled_h)) = w.settled
        && (height - settled_h).abs() < px(1.0)
        && (offset_y - settled_y).abs() >= px(1.0)
    {
        return None;
    }
    Some(w)
}

fn first_line_at(offset_y: Pixels, line_count: usize) -> usize {
    let row_h = tokens().space.s20;
    let top_px = (-f32::from(offset_y)).max(0.0);
    ((top_px / row_h).floor() as usize).min(line_count.saturating_sub(1))
}

#[cfg(test)]
pub(super) type FileReadGate = Arc<dyn Fn(&Path, &str, &Arc<AtomicBool>) + Send + Sync>;

/// Read-only GPUI stand-in for the single-file code view seam.
pub(super) struct StandIn {
    target: Option<Target>,
    state: State,
    scroll: UniformListScrollHandle,
    wanted: Rc<Cell<Option<Wanted>>>,
    next_token: u64,
    read_job: Option<ReadJob>,
    delay_task: Option<Task<()>>,
    answer_tx: mpsc::UnboundedSender<ReadAnswer>,
    #[cfg(test)]
    pub(super) read_gate: Option<FileReadGate>,
    #[cfg(test)]
    pub(super) after_read_gate: Option<FileReadGate>,
    _answer_pump: Task<()>,
}

impl StandIn {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let (answer_tx, mut answer_rx) = mpsc::unbounded::<ReadAnswer>();
        let answer_pump = cx.spawn(async move |this, cx| {
            while let Some(answer) = answer_rx.next().await {
                let res = this.update(cx, |view, cx| view.apply_read_answer(answer, cx));
                if res.is_err() {
                    break;
                }
            }
        });
        Self {
            target: None,
            state: State::Empty,
            scroll: UniformListScrollHandle::new(),
            wanted: Rc::new(Cell::new(None)),
            next_token: 0,
            read_job: None,
            delay_task: None,
            answer_tx,
            #[cfg(test)]
            read_gate: None,
            #[cfg(test)]
            after_read_gate: None,
            _answer_pump: answer_pump,
        }
    }

    /// Open `path` (worktree-relative) inside canonical `worktree`, optionally
    /// scrolling to 0-based line `at`. Drops any previously loaded buffer and
    /// cancels any in-flight file read without touching worktree reads.
    pub(super) fn open(
        &mut self,
        worktree: PathBuf,
        path: PathBuf,
        at: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.read_job = None;
        self.delay_task = None;
        self.scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.0), px(0.0)));
        self.wanted.set(at.map(|line| Wanted {
            line,
            settled: None,
        }));

        self.next_token = self.next_token.wrapping_add(1).max(1);
        let token = self.next_token;
        let path_str = path.to_string_lossy().into_owned();
        self.target = Some(Target {
            worktree: worktree.clone(),
            path: path_str.clone(),
        });
        self.state = State::Loading {
            token,
            show_reading: false,
        };

        let delay_token = token;
        self.delay_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(READING_DELAY).await;
            let _ = this.update(cx, |view, cx| {
                if let State::Loading {
                    token,
                    show_reading,
                } = &mut view.state
                    && *token == delay_token
                    && !*show_reading
                {
                    *show_reading = true;
                    cx.notify();
                }
            });
        }));

        self.spawn_read(token, worktree, path_str);
        cx.notify();
    }

    /// Quietly reread the currently shown target in the background, replacing
    /// any in-flight file read with a fresh token (and cancelling the old one)
    /// so stale bytes never win. During a file's initial `Loading` read, keeps
    /// `Loading`, its 150 ms delay task, and `wanted` intact so the answer
    /// applies as a first opening; over an existing document, leaves it on
    /// screen with no `"Reading…"` and preserves the current view or wanted
    /// line if the text changes.
    pub(super) fn reread(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        self.next_token = self.next_token.wrapping_add(1).max(1);
        let token = self.next_token;
        if !self.spawn_read(token, target.worktree, target.path) {
            cx.notify();
        }
    }

    fn spawn_read(&mut self, token: u64, worktree: PathBuf, path_str: String) -> bool {
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let tx = self.answer_tx.clone();
        #[cfg(test)]
        let gate = self.read_gate.clone();
        #[cfg(test)]
        let after_gate = self.after_read_gate.clone();
        self.read_job = Some(ReadJob {
            token,
            _cancel: CancelOnDrop(cancel),
        });

        if let Err(err) = std::thread::Builder::new()
            .name(format!("code-file-{token}"))
            .spawn(move || {
                #[cfg(test)]
                if let Some(gate) = &gate {
                    gate(&worktree, &path_str, &worker_cancel);
                }
                let outcome = read_file_off_thread(&worktree, &path_str, &worker_cancel);
                #[cfg(test)]
                if let Some(after_gate) = &after_gate {
                    after_gate(&worktree, &path_str, &worker_cancel);
                }
                if matches!(outcome, ReadOutcome::Cancelled)
                    || worker_cancel.load(Ordering::Acquire)
                {
                    return;
                }
                let _ = tx.unbounded_send(ReadAnswer { token, outcome });
            })
        {
            self.read_job = None;
            self.delay_task = None;
            if matches!(self.state, State::Ready(_)) {
                let line = self.position();
                self.wanted.set(Some(Wanted {
                    line,
                    settled: None,
                }));
            }
            self.state = State::Message(format!("Could not read this file: {err}"));
            return false;
        }
        true
    }

    fn active_wanted(&self) -> Option<Wanted> {
        let base = &self.scroll.0.borrow().base_handle;
        active_wanted(
            self.wanted.get(),
            base.offset().y,
            base.bounds().size.height,
        )
    }

    /// Scroll to 0-based line `line`.
    pub(super) fn go_to(&mut self, line: usize, cx: &mut Context<Self>) {
        self.wanted.set(Some(Wanted {
            line,
            settled: None,
        }));
        if let State::Ready(doc) = &self.state {
            let target = line.min(doc.line_count().saturating_sub(1));
            self.scroll
                .scroll_to_item_strict(target, ScrollStrategy::Top);
            cx.notify();
        }
    }

    /// Current 0-based first line in sight.
    pub(super) fn position(&self) -> usize {
        if let Some(w) = self.active_wanted() {
            return w.line;
        }
        let State::Ready(doc) = &self.state else {
            return 0;
        };
        let offset_y = self.scroll.0.borrow().base_handle.offset().y;
        first_line_at(offset_y, doc.line_count())
    }

    /// Replace the file area with a muted notice, dropping any open buffer and
    /// cancelling any in-flight file read.
    pub(super) fn show_message(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        let msg = message.into();
        if self.target.is_none()
            && self.read_job.is_none()
            && matches!(&self.state, State::Message(cur) if cur == &msg)
        {
            return;
        }
        self.read_job = None;
        self.delay_task = None;
        self.target = None;
        self.wanted.set(None);
        self.state = State::Message(msg);
        cx.notify();
    }

    /// Clear the file area, dropping any open buffer and cancelling any
    /// in-flight file read.
    pub(super) fn clear(&mut self, cx: &mut Context<Self>) {
        if self.target.is_none() && self.read_job.is_none() && matches!(self.state, State::Empty) {
            return;
        }
        self.read_job = None;
        self.delay_task = None;
        self.target = None;
        self.wanted.set(None);
        self.state = State::Empty;
        cx.notify();
    }

    /// Muted notice currently shown in the file area, if any (including
    /// `"Reading…"` once the 150 ms delay elapses).
    pub(super) fn message(&self) -> Option<&str> {
        match &self.state {
            State::Message(msg) => Some(msg.as_str()),
            State::Loading {
                show_reading: true, ..
            } => Some("Reading\u{2026}"),
            State::Empty
            | State::Ready(_)
            | State::Loading {
                show_reading: false,
                ..
            } => None,
        }
    }

    /// Whether a file's lines are loaded and ready to draw.
    pub(super) fn has_document(&self) -> bool {
        matches!(self.state, State::Ready(_))
    }

    /// Whether this view is already loading or showing `(worktree, path)`.
    pub(super) fn is_showing(&self, worktree: &Path, path: &str) -> bool {
        self.target
            .as_ref()
            .is_some_and(|target| target.worktree == worktree && target.path == path)
    }

    #[cfg(test)]
    pub(super) fn is_idle(&self) -> bool {
        self.read_job.is_none()
    }

    #[cfg(test)]
    pub(super) fn text(&self) -> Option<&str> {
        match &self.state {
            State::Ready(doc) => Some(&doc.text),
            _ => None,
        }
    }

    fn apply_read_answer(&mut self, answer: ReadAnswer, cx: &mut Context<Self>) {
        if !self
            .read_job
            .as_ref()
            .is_some_and(|job| job.token == answer.token)
        {
            return;
        }
        self.read_job = None;
        self.delay_task = None;
        match answer.outcome {
            ReadOutcome::Cancelled => {}
            ReadOutcome::Message(msg) => {
                if matches!(&self.state, State::Message(cur) if cur == &msg) {
                    return;
                }
                let line = self.position();
                self.wanted.set(Some(Wanted {
                    line,
                    settled: None,
                }));
                self.state = State::Message(msg);
                cx.notify();
            }
            ReadOutcome::Ready(doc) => {
                if matches!(&self.state, State::Ready(cur) if cur.text == doc.text) {
                    return;
                }
                if matches!(self.state, State::Ready(_)) {
                    if let Some(w) = self.active_wanted() {
                        let target = w.line.min(doc.line_count().saturating_sub(1));
                        self.wanted.set(Some(Wanted {
                            line: w.line,
                            settled: None,
                        }));
                        self.scroll
                            .scroll_to_item_strict(target, ScrollStrategy::Top);
                    } else {
                        let line = self.position();
                        self.wanted.set(Some(Wanted {
                            line,
                            settled: None,
                        }));
                    }
                } else {
                    self.scroll
                        .0
                        .borrow()
                        .base_handle
                        .set_offset(point(px(0.0), px(0.0)));
                    if let Some(w) = self.wanted.get() {
                        let target = w.line.min(doc.line_count().saturating_sub(1));
                        self.wanted.set(Some(Wanted {
                            line: w.line,
                            settled: None,
                        }));
                        self.scroll
                            .scroll_to_item_strict(target, ScrollStrategy::Top);
                    }
                }
                self.state = State::Ready(doc);
                cx.notify();
            }
        }
    }
}

impl Render for StandIn {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        match &self.state {
            State::Ready(doc) => {
                let doc = Arc::clone(doc);
                let count = doc.line_count();
                let longest = doc.longest_line;
                let row_h = t.space.s20;
                let digits = count.max(1).ilog10() as usize + 1;
                let gutter_w = digits.max(3) as f32 * (t.text.body.size * 0.68) + t.space.s8;
                let wanted = self.wanted.clone();
                let base_handle = self.scroll.0.borrow().base_handle.clone();
                let base_for_settle = base_handle.clone();
                let settle_wanted = canvas(
                    |_, _, _| {},
                    move |_, _, _, _| {
                        let height = base_for_settle.bounds().size.height;
                        if height <= px(0.0) {
                            return;
                        }
                        let offset_y = base_for_settle.offset().y;
                        let next = match active_wanted(wanted.get(), offset_y, height) {
                            None => None,
                            Some(w) => match w.settled {
                                None => {
                                    if first_line_at(offset_y, count) == w.line {
                                        None
                                    } else {
                                        Some(Wanted {
                                            line: w.line,
                                            settled: Some((offset_y, height)),
                                        })
                                    }
                                }
                                Some((_, settled_h)) if (height - settled_h).abs() >= px(1.0) => {
                                    Some(Wanted {
                                        line: w.line,
                                        settled: Some((offset_y, height)),
                                    })
                                }
                                Some(_) => Some(w),
                            },
                        };
                        wanted.set(next);
                    },
                )
                .absolute()
                .w(px(0.0))
                .h(px(0.0));
                let list = uniform_list("code-stand-in-lines", count, move |range, _, _| {
                    let (t, c) = (tokens(), colors());
                    range
                        .map(|ix| {
                            let text = format_display_line(doc.raw_line(ix));
                            div()
                                .h(px(row_h))
                                .pl(px(t.space.s12))
                                .pr(px(t.space.s20))
                                .flex()
                                .items_center()
                                .gap(px(t.space.s16))
                                .whitespace_nowrap()
                                .child(
                                    div()
                                        .w(px(gutter_w))
                                        .flex_shrink_0()
                                        .text_right()
                                        .text_color(c.muted)
                                        .child(SharedString::from((ix + 1).to_string())),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(c.text)
                                        .child(SharedString::from(text)),
                                )
                        })
                        .collect()
                })
                .size_full()
                .track_scroll(&self.scroll)
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                .with_width_from_item(Some(longest));

                div()
                    .debug_selector(|| "code-stand-in".into())
                    .relative()
                    .size_full()
                    .pt(px(t.space.s8))
                    .bg(c.surface)
                    .font_family(t.font.mono.clone())
                    .text_size(t.text.body.size())
                    .font_weight(t.text.body.weight())
                    .child(list)
                    .child(ui::edge_thumb(base_handle))
                    .child(settle_wanted)
            }
            State::Empty | State::Loading { .. } | State::Message(_) => div()
                .debug_selector(|| "code-stand-in".into())
                .size_full()
                .bg(c.surface),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, sync::Mutex, time::Instant};

    use gpui::WindowHandle;

    use super::*;
    use crate::desktop::views::code::test_support::TestGate;

    fn wait_stand_in(
        cx: &mut gpui::TestAppContext,
        window: &WindowHandle<StandIn>,
        mut ready: impl FnMut(&StandIn) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if window.read_with(cx, |view, _| ready(view)).unwrap() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for StandIn state"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_in_intermediate_directory_and_final_component_are_refused() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("wt");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&wt).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "private\n").unwrap();
        let wt = wt.canonicalize().unwrap();
        let outside = outside.canonicalize().unwrap();

        symlink(&outside, wt.join("linked_dir")).unwrap();
        symlink(outside.join("secret.txt"), wt.join("linked_file.txt")).unwrap();

        let cancel = AtomicBool::new(false);
        match read_file_off_thread(&wt, "linked_dir/secret.txt", &cancel) {
            ReadOutcome::Message(msg) => {
                assert_eq!(msg, "This is a link, which Code does not follow");
            }
            _ => panic!("expected symlink refusal for intermediate directory"),
        }
        match read_file_off_thread(&wt, "linked_file.txt", &cancel) {
            ReadOutcome::Message(msg) => {
                assert_eq!(msg, "This is a link, which Code does not follow");
            }
            _ => panic!("expected symlink refusal for final component"),
        }
    }

    #[test]
    fn binary_empty_too_large_gone_submodule_and_non_utf8_name_messages() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("wt");
        fs::create_dir_all(wt.join("submod")).unwrap();
        fs::write(wt.join("empty.txt"), b"").unwrap();
        fs::write(wt.join("bin.dat"), b"hello\0world").unwrap();
        let mut late_nul = vec![b'a'; BINARY_PROBE_LEN + 10];
        late_nul[BINARY_PROBE_LEN + 5] = 0;
        fs::write(wt.join("late_nul.txt"), &late_nul).unwrap();
        let big_file = fs::File::create(wt.join("huge.log")).unwrap();
        big_file.set_len((git::BIG + 1) as u64).unwrap();
        let wt = wt.canonicalize().unwrap();

        let cancel = AtomicBool::new(false);
        let expect_msg = |rel: &str, expected: &str| match read_file_off_thread(&wt, rel, &cancel) {
            ReadOutcome::Message(msg) => assert_eq!(msg, expected, "path {rel}"),
            _ => panic!("expected message {expected:?} for {rel}"),
        };

        expect_msg("empty.txt", "This file is empty");
        expect_msg("bin.dat", "Not a text file");
        expect_msg("huge.log", "Too large to show here");
        expect_msg("missing.rs", "This file is no longer there");
        expect_msg("submod", "Another repository's folder");
        expect_msg("bad-\u{FFFD}-name.rs", "This file's name cannot be read");

        // A NUL byte past the first 8,000 bytes does not classify as binary.
        assert!(matches!(
            read_file_off_thread(&wt, "late_nul.txt", &cancel),
            ReadOutcome::Ready(_)
        ));

        // Growing file whose metadata lied about length is still capped at BIG + 1.
        struct EndlessAscii(usize);
        impl Read for EndlessAscii {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                buf.fill(b'x');
                self.0 += buf.len();
                Ok(buf.len())
            }
        }
        let mut endless = EndlessAscii(0);
        match read_bounded_bytes(&mut endless, 10, &cancel) {
            Err(ReadOutcome::Message(msg)) => assert_eq!(msg, "Too large to show here"),
            _ => panic!("expected BIG + 1 cap to refuse growing stream"),
        }
        assert_eq!(endless.0, git::BIG + 1);

        // Worktree directory removed -> worktree-gone message.
        let gone_wt = dir.path().join("removed-wt");
        match read_file_off_thread(&gone_wt, "any.rs", &cancel) {
            ReadOutcome::Message(msg) => assert_eq!(msg, "This worktree is no longer there"),
            _ => panic!("expected missing worktree message"),
        }
    }

    #[test]
    fn non_utf8_text_crlf_tabs_and_2000_char_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("wt");
        fs::create_dir_all(&wt).unwrap();
        let mut raw = Vec::new();
        raw.extend_from_slice(b"first \xff\xfe end\r\n");
        raw.extend_from_slice(b"\t\tindented\r\n");
        raw.extend_from_slice(&vec![b'z'; MAX_LINE_CHARS + 500]);
        raw.extend_from_slice(b"\r\n");
        fs::write(wt.join("mixed.txt"), &raw).unwrap();
        fs::write(wt.join("single_nl.txt"), b"\n").unwrap();
        let wt = wt.canonicalize().unwrap();

        let cancel = AtomicBool::new(false);
        let doc = match read_file_off_thread(&wt, "mixed.txt", &cancel) {
            ReadOutcome::Ready(doc) => doc,
            _ => panic!("expected Ready document"),
        };
        assert_eq!(doc.line_count(), 3, "trailing CRLF must not add a 4th line");
        assert_eq!(doc.raw_line(0), "first \u{FFFD}\u{FFFD} end");
        assert!(!doc.raw_line(0).ends_with('\r'));
        assert_eq!(doc.raw_line(1), "\t\tindented", "tabs kept in raw storage");
        assert_eq!(format_display_line(doc.raw_line(1)), "        indented");
        let displayed_long = format_display_line(doc.raw_line(2));
        assert_eq!(displayed_long.chars().count(), MAX_LINE_CHARS + 1);
        assert!(displayed_long.ends_with('\u{2026}'));
        assert_eq!(doc.longest_line, 2);

        let single = match read_file_off_thread(&wt, "single_nl.txt", &cancel) {
            ReadOutcome::Ready(doc) => doc,
            _ => panic!("expected Ready document for single newline"),
        };
        assert_eq!(single.line_count(), 1);
        assert_eq!(single.raw_line(0), "");
    }

    #[gpui::test]
    fn reading_indicator_waits_150ms_and_quick_read_never_flashes(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("wt");
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join("hello.rs"), "fn main() {}\n").unwrap();
        let wt = wt.canonicalize().unwrap();

        let gate = TestGate::new();
        let g = Arc::clone(&gate);
        let (window, mut visual) =
            super::super::super::test_core::open_window(cx, |_, cx| StandIn::new(cx));

        window
            .update(&mut visual, |view, _, cx| {
                view.read_gate = Some(Arc::new(move |_, _, _| g.pause()));
                view.open(wt.clone(), PathBuf::from("hello.rs"), None, cx);
                assert_eq!(
                    view.message(),
                    None,
                    "Reading... must not flash immediately"
                );
            })
            .unwrap();

        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        window
            .read_with(&visual, |view, _| {
                assert_eq!(view.message(), None, "still hidden before 150 ms");
            })
            .unwrap();

        cx.executor().advance_clock(Duration::from_millis(60));
        cx.run_until_parked();
        window
            .read_with(&visual, |view, _| {
                assert_eq!(view.message(), Some("Reading\u{2026}"));
            })
            .unwrap();

        gate.release();
        wait_stand_in(cx, &window, StandIn::is_idle);
        window
            .read_with(&visual, |view, _| {
                assert!(view.has_document());
                assert_eq!(view.message(), None);
            })
            .unwrap();

        // A quick ungated read finishes without ever flashing "Reading…".
        window
            .update(&mut visual, |view, _, cx| {
                view.read_gate = None;
                view.open(wt.clone(), PathBuf::from("hello.rs"), None, cx);
                assert_eq!(view.message(), None);
            })
            .unwrap();
        wait_stand_in(cx, &window, StandIn::is_idle);
        window
            .read_with(&visual, |view, _| {
                assert!(view.has_document());
                assert_eq!(view.message(), None);
            })
            .unwrap();

        super::super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn opening_second_file_cancels_first_and_scroll_position_roundtrips(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("wt");
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join("a.rs"), "file a\n").unwrap();
        let mut long_b = String::new();
        for i in 1..=200 {
            long_b.push_str(&format!("let line_{i} = {i};\n"));
        }
        fs::write(wt.join("b.rs"), &long_b).unwrap();
        let wt = wt.canonicalize().unwrap();

        let gate_a = TestGate::new();
        let ga = Arc::clone(&gate_a);
        let gate_b = TestGate::new();
        let gb = Arc::clone(&gate_b);
        let cancel_a: Arc<Mutex<Option<Arc<AtomicBool>>>> = Arc::new(Mutex::new(None));
        let ca = Arc::clone(&cancel_a);

        let (window, mut visual) =
            super::super::super::test_core::open_window(cx, |_, cx| StandIn::new(cx));

        let token_a = window
            .update(&mut visual, |view, _, cx| {
                view.read_gate = Some(Arc::new(move |_, path, flag| {
                    if path == "a.rs" {
                        *ca.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::clone(flag));
                        ga.pause();
                    } else if path == "b.rs" {
                        gb.pause();
                    }
                }));
                view.open(wt.clone(), PathBuf::from("a.rs"), None, cx);
                view.read_job.as_ref().unwrap().token
            })
            .unwrap();
        gate_a.wait_entered(cx);

        // Open b.rs at line 40 while a.rs is still blocked -> a.rs is cancelled.
        window
            .update(&mut visual, |view, _, cx| {
                view.open(wt.clone(), PathBuf::from("b.rs"), Some(40), cx);
            })
            .unwrap();
        let a_cancelled = cancel_a
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .expect("a.rs cancel flag captured")
            .load(Ordering::Acquire);
        assert!(a_cancelled, "opening b.rs must cancel a.rs's read");
        gate_a.release();
        gate_b.wait_entered(cx);

        // A late answer carrying a.rs's old token while b.rs is still in flight
        // must be dropped without touching b.rs's target, job, or state.
        let stale_doc =
            Arc::new(Document::from_text(Arc::from("stale a\n"), &AtomicBool::new(false)).unwrap());
        window
            .update(&mut visual, |view, _, cx| {
                view.apply_read_answer(
                    ReadAnswer {
                        token: token_a,
                        outcome: ReadOutcome::Ready(stale_doc),
                    },
                    cx,
                );
                assert!(view.is_showing(&wt, "b.rs"));
                assert!(!view.is_idle(), "b.rs read job must stay active");
                assert!(!view.has_document(), "stale a.rs document must be dropped");
            })
            .unwrap();

        gate_b.release();
        wait_stand_in(cx, &window, StandIn::is_idle);
        super::super::super::test_core::draw_window(&mut visual);
        window
            .read_with(&visual, |view, _| {
                assert!(view.has_document());
                assert!(view.is_showing(&wt, "b.rs"));
                assert_eq!(view.position(), 40);
            })
            .unwrap();

        // Scrolling manually updates position().
        let row_h = tokens().space.s20;
        window
            .update(&mut visual, |view, _, _| {
                view.scroll
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(point(px(0.0), px(-75.0 * row_h)));
                assert_eq!(view.position(), 75);
            })
            .unwrap();

        super::super::super::test_core::close_window(&mut visual, window);
    }

    #[gpui::test]
    fn wanted_line_survives_temporary_truncation_and_resize_until_manual_scroll(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let wt = dir.path().join("wt");
        fs::create_dir_all(&wt).unwrap();
        let make_lines = |n: usize, tag: &str| -> String {
            (1..=n).map(|i| format!("let {tag}_{i} = {i};\n")).collect()
        };
        let file = wt.join("growing.rs");
        fs::write(&file, make_lines(200, "v1")).unwrap();
        let wt = wt.canonicalize().unwrap();

        let (window, mut visual) =
            super::super::super::test_core::open_window(cx, |_, cx| StandIn::new(cx));
        visual.simulate_resize(gpui::size(px(1000.0), px(900.0)));

        // Open 200-line file, scroll to line 75 + part of a row.
        window
            .update(&mut visual, |view, _, cx| {
                view.open(wt.clone(), PathBuf::from("growing.rs"), None, cx);
            })
            .unwrap();
        wait_stand_in(cx, &window, StandIn::is_idle);
        super::super::super::test_core::draw_window(&mut visual);

        let row_h = tokens().space.s20;
        let partial_offset = px(-(75.0 * row_h + 7.0));
        window
            .update(&mut visual, |view, _, _| {
                view.scroll
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(point(px(0.0), partial_offset));
                assert_eq!(view.position(), 75);
            })
            .unwrap();

        // In-place reread of another 200-line version must keep the fractional offset.
        fs::write(&file, make_lines(200, "v2")).unwrap();
        window
            .update(&mut visual, |view, _, cx| view.reread(cx))
            .unwrap();
        wait_stand_in(cx, &window, StandIn::is_idle);
        super::super::super::test_core::draw_window(&mut visual);
        window
            .read_with(&visual, |view, _| {
                assert_eq!(view.position(), 75);
                assert_eq!(
                    view.scroll.0.borrow().base_handle.offset().y,
                    partial_offset,
                    "reread over un-clamped text must not jump by a fractional row"
                );
            })
            .unwrap();

        // File shrinks to 10 lines -> list clamps, but position() stays 75.
        fs::write(&file, make_lines(10, "short")).unwrap();
        window
            .update(&mut visual, |view, _, cx| view.reread(cx))
            .unwrap();
        wait_stand_in(cx, &window, StandIn::is_idle);
        super::super::super::test_core::draw_window(&mut visual);
        window
            .read_with(&visual, |view, _| {
                let offset_y = view.scroll.0.borrow().base_handle.offset().y;
                assert_eq!(first_line_at(offset_y, 10), 0);
                assert_eq!(view.position(), 75);
            })
            .unwrap();

        // File grows back to 200 lines -> first line in sight is 75 by the offset itself.
        fs::write(&file, make_lines(200, "v3")).unwrap();
        window
            .update(&mut visual, |view, _, cx| view.reread(cx))
            .unwrap();
        wait_stand_in(cx, &window, StandIn::is_idle);
        super::super::super::test_core::draw_window(&mut visual);
        window
            .read_with(&visual, |view, _| {
                let offset_y = view.scroll.0.borrow().base_handle.offset().y;
                assert_eq!(first_line_at(offset_y, 200), 75);
                assert_eq!(view.position(), 75);
                assert!(view.wanted.get().is_none());
            })
            .unwrap();

        // File becomes 80 lines (still scrollable, too short to bring line 75 to the top).
        fs::write(&file, make_lines(80, "mid1")).unwrap();
        window
            .update(&mut visual, |view, _, cx| view.reread(cx))
            .unwrap();
        wait_stand_in(cx, &window, StandIn::is_idle);
        super::super::super::test_core::draw_window(&mut visual);
        let offset_before_resize = window
            .read_with(&visual, |view, _| {
                let offset_y = view.scroll.0.borrow().base_handle.offset().y;
                assert!(first_line_at(offset_y, 80) < 75);
                assert_eq!(view.position(), 75);
                offset_y
            })
            .unwrap();

        // Resizing the window taller clamps the list's offset by itself; that
        // is not a manual scroll, so position() stays 75.
        visual.simulate_resize(gpui::size(px(1000.0), px(1200.0)));
        super::super::super::test_core::draw_window(&mut visual);
        window
            .read_with(&visual, |view, _| {
                let offset_y = view.scroll.0.borrow().base_handle.offset().y;
                assert!(
                    (offset_y - offset_before_resize).abs() >= px(1.0),
                    "expected taller window to clamp scroll offset"
                );
                assert_eq!(view.position(), 75);
            })
            .unwrap();

        // Scrolling by hand on the 80-line text clears wanted; position()
        // follows the hand immediately and stays there across a reread.
        window
            .update(&mut visual, |view, _, _| {
                view.scroll
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(point(px(0.0), px(-10.0 * row_h)));
                assert_eq!(view.position(), 10);
            })
            .unwrap();
        super::super::super::test_core::draw_window(&mut visual);
        window
            .read_with(&visual, |view, _| {
                assert_eq!(view.position(), 10);
                assert!(view.wanted.get().is_none());
            })
            .unwrap();

        fs::write(&file, make_lines(80, "mid2")).unwrap();
        window
            .update(&mut visual, |view, _, cx| view.reread(cx))
            .unwrap();
        wait_stand_in(cx, &window, StandIn::is_idle);
        super::super::super::test_core::draw_window(&mut visual);
        window
            .read_with(&visual, |view, _| {
                let offset_y = view.scroll.0.borrow().base_handle.offset().y;
                assert_eq!(first_line_at(offset_y, 80), 10);
                assert_eq!(view.position(), 10);
            })
            .unwrap();

        super::super::super::test_core::close_window(&mut visual, window);
    }
}
