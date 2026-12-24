//! What the background does for an open file.
//!
//! Two things go on side by side. One takes a new text from the disk, compares
//! the text with its base and then looks for the longest line, the other reads
//! the colours. Each does one job at a time, and an answer for a text that has
//! changed meanwhile is dropped.
//!
//! Where lines are broken to fit the view, nobody asks for the longest one. The
//! first of the two measures characters of other fonts instead, and counts the
//! screen lines for the thumb, as soon as a frame has said how wide the view is.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use agent_interface_code_text::{columns::widest, diff, open::Arrived, rows::Hunk, text::Text};
use gpui::{Context, Task};

use super::{Surface, seen::Seen, wrap::Measured};

/// How long the first frame waits for the background: less than an eye sees,
/// and enough for most files.
const FIRST_FRAME: Duration = Duration::from_millis(30);

#[derive(Default)]
pub(super) struct Jobs {
    /// Runs while nothing is drawn yet.
    first_frame: Option<Task<()>>,
    /// The newest text from the disk, until it is shown.
    arriving: Option<Text>,
    /// Takes, compares, measures or counts a text. A comparison cannot be
    /// stopped, so there is never another one beside it.
    comparing: Option<Task<()>>,
    reading: Option<Reading>,
    /// The columns of the longest line of the base text, which never changes.
    base: Option<usize>,
    /// The version of the text that was measured last.
    measured: Option<u64>,
}

impl Jobs {
    /// The font is another one, or something else is to be measured.
    pub(super) fn measure_again(&mut self) {
        self.measured = None;
    }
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
    /// Draw nothing until the changes and the colours of both texts are known, so
    /// that a file comes up at once as it stays. One that takes longer shows
    /// its text first.
    pub(super) fn hold_first_frame(&mut self, cx: &mut Context<Self>) {
        if self.is_ready() {
            return;
        }
        self.jobs.first_frame = Some(cx.spawn(async move |surface, cx| {
            cx.background_executor().timer(FIRST_FRAME).await;
            let _ = surface.update(cx, |surface, cx| {
                surface.jobs.first_frame = None;
                cx.notify();
            });
        }));
    }

    /// Whether the first frame still waits.
    pub(in super::super) fn holds_first_frame(&mut self) -> bool {
        if self.is_ready() {
            self.jobs.first_frame = None;
        }
        self.jobs.first_frame.is_some()
    }

    fn is_ready(&self) -> bool {
        let mut colours = [self.open.colours(), self.open.base_colours()]
            .into_iter()
            .flatten();
        // How far the lines go only matters to a view that begins sideways: it
        // would be drawn past their ends, or jump back to their start. How wide
        // characters are says where lines are broken.
        let is_measured = self.jobs.measured == Some(self.open.text().version());
        self.open.is_compared()
            && !colours.any(|colours| colours.wants_reading())
            && (self.across == 0.0 && self.wrap.is_none() || is_measured)
    }

    /// Begin what is to be done for the text there is now, unless that waits
    /// for something that still runs. Then it begins after that.
    pub(super) fn work(&mut self, cx: &mut Context<Self>) {
        self.compare(cx);
        self.read_colours(cx);
    }

    /// Show what the file holds now. Of several that come while one is taken,
    /// only the last one is.
    ///
    /// Only for a text that holds nothing unsaved: before anybody can type, an
    /// edit made while a text is prepared has to hand that text back as a
    /// conflict, instead of having it prepared again and losing the edit.
    pub(in super::super) fn arrived(&mut self, text: Text, cx: &mut Context<Self>) {
        self.jobs.arriving = Some(text);
        self.work(cx);
    }

    /// Prepare the text from the disk to be shown. `None` stands for the same
    /// bytes as before.
    fn take_text(&mut self, text: Text, cx: &mut Context<Self>) {
        let (base, left) = (self.open.base().clone(), self.open.left().clone());
        let before = self.open.text().clone();
        let version = before.version();
        self.jobs.comparing = Some(cx.spawn(async move |surface, cx| {
            let taken = text.version();
            let arrived = cx.background_executor().spawn(async move {
                (!before.is_same(&text)).then(|| Arrived::new(&base, &left, &text))
            });
            let arrived = arrived.await;
            let _ = surface.update(cx, |surface, cx| {
                // Else it is prepared again, for the text there is by now.
                if version == surface.open.text().version() {
                    surface.show_text(taken, arrived, cx);
                }
                surface.jobs.comparing = None;
                surface.work(cx);
            });
        }));
    }

    fn show_text(&mut self, version: u64, arrived: Option<Arrived>, cx: &mut Context<Self>) {
        if let Some(arrived) = arrived {
            if !self.change(cx, |open, heights| open.arrived(heights, arrived)) {
                // The reader has moved meanwhile.
                return;
            }
            // Also where it changed no more than a word of a line that was
            // changed before: nobody has looked at that yet.
            self.seen = Seen::No;
        }
        let arriving = self.jobs.arriving.take();
        self.jobs.arriving = arriving.filter(|text| text.version() != version);
    }

    fn compare(&mut self, cx: &mut Context<Self>) {
        if self.jobs.comparing.is_some() {
            return;
        }
        if let Some(text) = self.jobs.arriving.clone() {
            return self.take_text(text, cx);
        }
        let version = self.open.text().version();
        let compares = self.open.wants_comparison();
        if !compares && self.jobs.measured == Some(version) {
            return self.count(cx);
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
            let Ok(measuring) = surface.update(cx, |surface, cx| surface.measuring(cx)) else {
                return;
            };
            if let Some(measuring) = measuring {
                let measured = cx.background_executor();
                let measured = measured.spawn(async move { measuring.measure() }).await;
                let _ = surface.update(cx, |surface, cx| {
                    surface.take_measured(version, measured, cx);
                });
                return;
            }
            let columns = cx.background_executor().spawn(async move {
                let base = measured.unwrap_or_else(|| widest(&base));
                (base, widest(&text))
            });
            let columns = columns.await;
            let _ = surface.update(cx, |surface, cx| surface.take_widest(version, columns, cx));
        }));
    }

    /// Take how wide characters are, also if the text is another one by now.
    fn take_measured(&mut self, version: u64, measured: Measured, cx: &mut Context<Self>) {
        self.jobs.comparing = None;
        if let Some(wrap) = &mut self.wrap
            && wrap.take(measured)
            && version == self.open.text().version()
        {
            self.jobs.measured = Some(version);
            cx.notify();
        }
        self.work(cx);
    }

    /// Count the screen lines, if they are not known for this text and room.
    fn count(&mut self, cx: &mut Context<Self>) {
        let Some(counting) = self.open.wants_counting() else {
            return;
        };
        self.jobs.comparing = Some(cx.spawn(async move |surface, cx| {
            let counted = cx.background_executor();
            let counted = counted.spawn(async move { counting.count() }).await;
            let _ = surface.update(cx, |surface, cx| {
                surface.jobs.comparing = None;
                // Only the thumb goes by it, so no line has to be read again.
                if surface.open.counted(counted) {
                    cx.notify();
                }
                surface.work(cx);
            });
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

    pub(super) fn take_widest(
        &mut self,
        version: u64,
        (base, text): (usize, usize),
        cx: &mut Context<Self>,
    ) {
        self.jobs.comparing = None;
        self.jobs.base = Some(base);
        // Where the lines are broken by now, the widths of the characters are
        // still to be measured.
        if version == self.open.text().version() && !self.is_wrapped() {
            self.jobs.measured = Some(version);
            self.widest = base.max(text);
            // The line that was the longest can be gone. What the last frame
            // drew does not tell, as that can have been another text.
            if let Some(lines) = &mut self.lines {
                lines.measured = true;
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
