//! What the background does for an open file.
//!
//! Two things go on side by side. One compares the text with its base and then
//! looks for the longest line, the other reads the colours. Each does one job
//! at a time, and an answer for a text that has changed meanwhile is dropped.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use agent_interface_code_text::{columns::widest, diff, rows::Hunk};
use gpui::{Context, Task};

use super::Surface;

#[derive(Default)]
pub(super) struct Jobs {
    /// Compares or measures the text. A comparison cannot be stopped, so there
    /// is never another one beside it.
    comparing: Option<Task<()>>,
    reading: Option<Reading>,
    /// The columns of the longest line of the base text, which never changes.
    base: Option<usize>,
    /// The version of the text that was measured last.
    measured: Option<u64>,
}

/// The colours of a text that are being read. It stops when this is dropped.
struct Reading {
    /// Of the text.
    version: u64,
    stop: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Surface {
    /// Begin what is to be done for the text there is now, unless that waits
    /// for something that still runs. Then it begins after that.
    pub(super) fn work(&mut self, cx: &mut Context<Self>) {
        self.compare(cx);
        self.read_colours(cx);
    }

    fn compare(&mut self, cx: &mut Context<Self>) {
        let version = self.open.text().version();
        let compares = self.open.wants_comparison();
        let owed = compares || self.jobs.measured != Some(version);
        if self.jobs.comparing.is_some() || !owed {
            return;
        }
        let (base, text) = (self.open.base().clone(), self.open.text().clone());
        let measured = self.jobs.base;
        self.jobs.comparing = Some(cx.spawn(async move |surface, cx| {
            if compares {
                let (base, text) = (base.clone(), text.clone());
                let compared = cx
                    .background_executor()
                    .spawn(async move { diff::compare(&base, &text) });
                let changes = compared.await;
                let taken =
                    surface.update(cx, |surface, cx| surface.take_changes(version, changes, cx));
                if !taken.unwrap_or(false) {
                    return;
                }
            }
            let columns = cx.background_executor().spawn(async move {
                let base = measured.unwrap_or_else(|| widest(&base));
                (base, widest(&text))
            });
            let columns = columns.await;
            let _ = surface.update(cx, |surface, cx| surface.take_widest(version, columns, cx));
        }));
    }

    /// Returns `false` if the changes are of another text by now. Then it has
    /// begun anew.
    fn take_changes(&mut self, version: u64, changes: Vec<Hunk>, cx: &mut Context<Self>) -> bool {
        if version != self.open.text().version() {
            self.jobs.comparing = None;
            self.work(cx);
            return false;
        }
        self.change(cx, |open, heights| open.compared(heights, version, changes))
    }

    fn take_widest(&mut self, version: u64, (base, text): (usize, usize), cx: &mut Context<Self>) {
        self.jobs.comparing = None;
        self.jobs.base = Some(base);
        if version == self.open.text().version() {
            self.jobs.measured = Some(version);
            self.widest = base.max(text);
            // The line that was the longest can be gone. Those in sight count
            // as they were drawn, which can be more than their columns say, or
            // someone who reads the end of one would be moved.
            if let Some(lines) = &mut self.lines {
                lines.longest = lines.in_sight;
            }
            cx.notify();
        }
        self.work(cx);
    }

    /// The colours of the text first, as only lines taken out need those of
    /// the base.
    fn read_colours(&mut self, cx: &mut Context<Self>) {
        let open = &self.open;
        let (text, base) = (open.text().version(), open.base().version());
        let reading = self.jobs.reading.as_ref();
        if reading.is_some_and(|reading| [text, base].contains(&reading.version)) {
            return;
        }
        let next = [(text, open.colours()), (base, open.base_colours())]
            .into_iter()
            .find_map(|(version, colours)| {
                let colours = colours.filter(|colours| colours.wants_reading())?;
                Some((version, colours.clone()))
            });
        self.jobs.reading = next.map(|(version, colours)| {
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            let read = cx
                .background_executor()
                .spawn(async move { colours.read(&stopped) });
            let task = cx.spawn(async move |surface, cx| {
                let Some(read) = read.await else {
                    return;
                };
                let _ = surface.update(cx, |surface, cx| {
                    surface.jobs.reading = None;
                    surface.change(cx, |open, _| open.coloured(&read));
                });
            });
            Reading {
                version,
                stop,
                _task: task,
            }
        });
    }
}
