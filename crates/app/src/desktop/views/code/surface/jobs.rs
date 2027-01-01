//! What the background does for an open file.
//!
//! Two things go on side by side. One takes a new base or a new text from the
//! disk, compares the text with its base and then looks for the longest line, the
//! other reads the colours. Each does one job at a time, and an answer for a text
//! that has changed meanwhile is dropped.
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

use agent_interface_code_text::{
    columns::widest,
    diff,
    rows::{Hunk, Mode},
    text::Text,
    unsaved::{self, News, OnDisk, Prepared},
};
use gpui::{Context, Task};

use super::{GoTo, Surface, seen::Seen, wrap::Measured};

/// How long the first frame waits for the background: less than an eye sees,
/// and enough for most files.
const FIRST_FRAME: Duration = Duration::from_millis(30);

#[derive(Default)]
pub(super) struct Jobs {
    /// Runs while nothing is drawn yet.
    first_frame: Option<Task<()>>,
    /// The newest text of the disk that may be shown, until it is.
    arriving: Option<(OnDisk, unsaved::Reading)>,
    /// Another base, until the text is compared with it.
    rebasing: Option<Rebasing>,
    /// Takes, compares, measures or counts a text. A comparison cannot be
    /// stopped, so there is never another one beside it.
    comparing: Option<Task<()>>,
    reading: Option<Reading>,
    /// The columns of the longest line of the base text.
    base: Option<usize>,
    /// The version of the text that was measured last.
    measured: Option<u64>,
}

impl Jobs {
    /// The font is another one, or something else is to be measured.
    pub(super) fn measure_again(&mut self) {
        self.measured = None;
    }

    /// Somebody types by now, so the file stays as it is shown, and they stay where
    /// they are, when it is compared with another base.
    pub(super) fn stay(&mut self) {
        if let Some(rebasing) = &mut self.rebasing {
            (rebasing.mode, rebasing.go_to) = (None, None);
        }
    }

    /// Nobody is to be led to a change any more once that is compared.
    pub(super) fn lead_nowhere(&mut self) {
        if let Some(rebasing) = &mut self.rebasing {
            rebasing.go_to = None;
        }
    }

    /// Whether another base waits until the text is compared with it.
    pub(super) fn is_rebasing(&self) -> bool {
        self.rebasing.is_some()
    }

    /// How the file is to be shown once it is compared with another base, if that
    /// waits.
    pub(super) fn mode_to_come(&mut self) -> Option<&mut Mode> {
        self.rebasing.as_mut()?.mode.as_mut()
    }
}

/// Another base, and what waits for it.
struct Rebasing {
    base: Text,
    /// In a view that was made before anybody knew a base: how the file is to be
    /// shown, and where to begin in it. Until then nothing seems to have changed.
    mode: Option<Mode>,
    go_to: Option<GoTo>,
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

    /// Take what came of a read of the file. Its number is from before the read
    /// began. Of several texts that come while one is prepared, only the last one
    /// is shown.
    pub(in super::super) fn news(
        &mut self,
        reading: unsaved::Reading,
        news: News,
        cx: &mut Context<Self>,
    ) {
        if self.saving.disk.news(reading, news) {
            self.settle(cx);
        }
        self.saving.look(cx);
    }

    /// See what is to be done about the disk, after each news of it, each change of
    /// the text and each end of a save. A text of the disk may only go in where
    /// nothing is unsaved, or where the person chose it.
    pub(in super::super) fn settle(&mut self, cx: &mut Context<Self>) {
        self.jobs.arriving = self.saving.settle(&self.open, cx);
        self.work(cx);
    }

    /// Store what is unsaved if it is time for that. Else this says how long it is
    /// until then.
    pub(in super::super) fn store_if_due(&mut self, cx: &mut Context<Self>) -> Option<Duration> {
        self.saving.store_if_due(&self.open, cx)
    }

    /// Store what is unsaved now, as the app is about to end. A save can have ended
    /// that this was not told of yet.
    pub(in super::super) fn store_now(&mut self, cx: &mut Context<Self>) {
        self.settle(cx);
        self.saving.store_now(&self.open, cx);
    }

    /// Count the changes from another base from now on, once that is compared. All
    /// else stays as it is, but for the `mode` and where to go if they are given.
    pub(in super::super) fn rebase(
        &mut self,
        base: Text,
        mode: Option<Mode>,
        go_to: Option<GoTo>,
        cx: &mut Context<Self>,
    ) {
        // They are given only once, and this base can take the place of that one.
        let before = self.jobs.rebasing.take();
        let (mode, go_to) = match before {
            Some(before) => (mode.or(before.mode), go_to.or(before.go_to)),
            None => (mode, go_to),
        };
        if base.version() == self.open.base().version() {
            self.begin_with(mode, go_to, cx);
        } else {
            self.jobs.rebasing = Some(Rebasing { base, mode, go_to });
        }
        self.work(cx);
    }

    fn begin_with(&mut self, mode: Option<Mode>, go_to: Option<GoTo>, cx: &mut Context<Self>) {
        if let Some(mode) = mode {
            self.set_mode(mode, cx);
        }
        if let Some(change) = go_to {
            self.go_to_change(change, cx);
        }
    }

    fn compare_with(&mut self, base: Text, cx: &mut Context<Self>) {
        let (text, compared) = (self.open.text().clone(), base.clone());
        let version = text.version();
        let changes = cx
            .background_executor()
            .spawn(async move { diff::compare(&compared, &text) });
        self.jobs.comparing = Some(cx.spawn(async move |surface, cx| {
            let changes = changes.await;
            let _ = surface.update(cx, |surface, cx| {
                surface.jobs.comparing = None;
                surface.take_base(version, base, changes, cx);
            });
        }));
    }

    /// Take a base that was compared with the text of this version. If the text or
    /// the wanted base is another one by now, it begins anew.
    fn take_base(&mut self, version: u64, base: Text, changes: Vec<Hunk>, cx: &mut Context<Self>) {
        let is_of_text = version == self.open.text().version();
        let rebasing = self
            .jobs
            .rebasing
            .take_if(|wanted| is_of_text && wanted.base.version() == base.version());
        let Some(Rebasing { mode, go_to, .. }) = rebasing else {
            return self.work(cx);
        };
        // Of the base there was, as is what was selected in it.
        (self.jobs.base, self.jobs.measured) = (None, None);
        if let Some(wrap) = &mut self.wrap {
            wrap.rebased();
        }
        self.forget_removed();
        self.seen = Seen::No;
        self.change(cx, |open, heights| {
            open.rebase(heights, version, base, changes)
        });
        self.begin_with(mode, go_to, cx);
    }

    fn prepare(&mut self, (on_disk, reading): (OnDisk, unsaved::Reading), cx: &mut Context<Self>) {
        let (base, left) = (self.open.base().clone(), self.open.left().clone());
        self.jobs.comparing = Some(cx.spawn(async move |surface, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move { Prepared::new(&base, &left, on_disk, reading) });
            let prepared = prepared.await;
            let _ = surface.update(cx, |surface, cx| {
                surface.put_in(prepared, cx);
                surface.jobs.comparing = None;
                surface.work(cx);
            });
        }));
    }

    /// Show a text that was prepared, unless the person has typed or moved
    /// meanwhile. What follows from that is asked anew.
    fn put_in(&mut self, prepared: Prepared, cx: &mut Context<Self>) {
        let given_up = self.saving.chosen().cloned();
        let is_in = self.change_by_disk(cx, |open, disk, heights| match &given_up {
            Some(text) => disk.use_new(open, heights, prepared, text),
            None => disk.put_in(open, heights, prepared),
        });
        if is_in {
            self.saving.chosen_is_in();
            // Also where it changed no more than a word of a line that was
            // changed before: nobody has looked at that yet.
            self.seen = Seen::No;
        }
        self.settle(cx);
    }

    fn compare(&mut self, cx: &mut Context<Self>) {
        if self.jobs.comparing.is_some() {
            return;
        }
        let base = self.jobs.rebasing.as_ref().map(|one| one.base.clone());
        if let Some(base) = base {
            return self.compare_with(base, cx);
        }
        if let Some(arriving) = self.jobs.arriving.clone() {
            return self.prepare(arriving, cx);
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
