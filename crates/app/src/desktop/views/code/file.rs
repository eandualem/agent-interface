//! The open file of a pane: what was read of it, and the view that shows it.
//!
//! The file before stays on screen until this one can be drawn, and only what
//! takes long is shown step by step: first that it is being read, then the
//! text, then what changed in it. Which file is open and what it is compared
//! with is told from outside, so nothing here knows a repository.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

use agent_interface_code::turn::Turn;
use agent_interface_code_text::{colour::Language, open::Open, rows::Mode, text::Text};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, Keystroke, Subscription, Task,
    prelude::*,
};

use super::{
    open::CancelOnDrop,
    reading::{self, Answer, Base, Held},
    surface::{GoTo, Next, Surface, SurfaceEvent},
};

/// How long the file before stays while this one is read.
const PATIENCE: Duration = Duration::from_millis(150);

const READING: &str = "Reading\u{2026}";

/// The endings of files that hold prose, beside Markdown.
const PROSE: [&str; 6] = ["txt", "text", "rst", "adoc", "asciidoc", "org"];

/// The names of such files that have no ending.
const PROSE_NAMES: [&str; 8] = [
    "README",
    "LICENSE",
    "LICENCE",
    "COPYING",
    "NOTICE",
    "AUTHORS",
    "CHANGELOG",
    "CONTRIBUTING",
];

/// Whether the lines of a file are paragraphs, which are broken to fit the
/// view. Code is not: there a line means something.
fn is_prose(path: &Path, language: Option<Language>) -> bool {
    let is_in = |name: &OsStr, names: &[&str]| names.iter().any(|n| name.eq_ignore_ascii_case(n));
    language == Some(Language::Markdown)
        || match path.extension() {
            Some(ending) => is_in(ending, &PROSE),
            None => path
                .file_name()
                .is_some_and(|name| is_in(name, &PROSE_NAMES)),
        }
}

/// Which file of which worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Target {
    pub(super) worktree: PathBuf,
    /// From the top of the worktree.
    pub(super) path: String,
}

/// Where the reader is to be in a file that opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Begin {
    /// With this line at the top.
    Line(usize),
    /// At this change, once the changes are known.
    Change(GoTo),
}

/// The reader went on past the changes of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Next,
    Previous,
}

/// A text on screen, or about to be.
struct View {
    surface: Entity<Surface>,
    target: Target,
    text: Text,
    /// What it is compared with. `None` where the text is shown without marks.
    base: Option<(Base, Text)>,
    /// It has not one row to draw, and words stand in its place meanwhile.
    is_blank: bool,
    is_prose: bool,
    _subscriptions: [Subscription; 2],
}

/// A file that is being read. No answer of it is taken once this is dropped.
struct Job {
    _cancel: CancelOnDrop,
    _answers: Task<()>,
}

/// The file a pane has open.
pub(super) struct File {
    /// `None` where words from outside stand in place of a file, or nothing.
    target: Option<Target>,
    base: Base,
    /// How a file that has changed is shown.
    mode: Mode,
    /// Whether the lines of prose are broken to fit the view, and those of all
    /// other files. Only [`File::wraps`] says which of the two counts.
    wraps_prose: bool,
    wraps_code: bool,
    /// The changed file after this one.
    next: Option<Next>,
    /// Where to begin once the file is on screen, and where the reader was
    /// when words took its place.
    begin: Begin,
    /// The newest text read. It can still wait for its base.
    text: Option<Text>,
    /// Of this file or, until this one can be drawn, of the one before.
    shown: Option<View>,
    /// Of this file, until it can be drawn.
    coming: Option<View>,
    /// What stands in place of a text.
    words: Option<String>,
    job: Option<Job>,
    turn: Turn,
    /// The last read of this file gave only words, shown or not.
    read_failed: bool,
    /// Runs until the file is there, or takes too long.
    patience: Option<Task<()>>,
    is_slow: bool,
    /// One for all views, so that it stays when one replaces another.
    focus: FocusHandle,
    /// Instead of reading anything, leave the answers to the test, and what
    /// tells the thread to stop.
    #[cfg(test)]
    pub(super) by_hand: Option<Vec<(mpsc::UnboundedSender<Answer>, Arc<AtomicBool>)>>,
}

impl File {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            target: None,
            base: Base::Pending,
            mode: Mode::Whole,
            wraps_prose: true,
            wraps_code: false,
            next: None,
            begin: Begin::Line(0),
            text: None,
            shown: None,
            coming: None,
            words: None,
            job: None,
            turn: Turn::default(),
            read_failed: false,
            patience: None,
            is_slow: false,
            focus: cx.focus_handle(),
            #[cfg(test)]
            by_hand: None,
        }
    }

    /// Open a file. What is on screen stays until it is there, but not for long.
    pub(super) fn open(
        &mut self,
        target: Target,
        base: Base,
        mode: Mode,
        begin: Begin,
        cx: &mut Context<Self>,
    ) {
        self.stop();
        self.start_anew();
        self.target = Some(target);
        (self.base, self.mode, self.begin, self.next) = (base, mode, begin, None);
        // The reader can come back to a file that has not left the screen yet.
        self.text = self.current().map(|view| view.text.clone());
        self.is_slow = false;
        self.patience = Some(cx.spawn(async move |file, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = file.update(cx, Self::lose_patience);
        }));
        self.read(cx);
        cx.notify();
    }

    /// Read the file and its base again, as the file may have changed at
    /// `changed`. What did not change stays as it is. A read that runs goes to
    /// its end first, or steady writes would keep every text from the screen.
    /// Only one for another base is given up.
    pub(super) fn refresh(&mut self, base: Base, changed: Instant, cx: &mut Context<Self>) {
        if self.base == base {
            self.turn.changed(changed);
            self.read_if_due(cx);
        } else {
            (self.base, self.job) = (base, None);
            self.start_anew();
            self.read(cx);
        }
    }

    /// Say something in place of a file, and leave the one that is open.
    pub(super) fn show_message(&mut self, words: impl Into<String>, cx: &mut Context<Self>) {
        self.leave(Some(words.into()), cx);
    }

    /// Leave the open file, with nothing in its place.
    pub(super) fn clear(&mut self, cx: &mut Context<Self>) {
        self.leave(None, cx);
    }

    fn leave(&mut self, words: Option<String>, cx: &mut Context<Self>) {
        if self.target.is_none() && self.words == words {
            return;
        }
        self.target = None;
        self.start_anew();
        self.replace(words, cx);
    }

    /// Put words where a text is, or nothing.
    fn replace(&mut self, words: Option<String>, cx: &mut Context<Self>) {
        self.stop();
        (self.text, self.shown, self.words) = (None, None, words);
        cx.notify();
    }

    fn stop(&mut self) {
        (self.job, self.patience, self.coming) = (None, None, None);
    }

    /// Show what changed alone or the whole file, wherever something changed.
    pub(super) fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.mode = mode;
        for view in [&self.shown, &self.coming].into_iter().flatten() {
            if self.is_open(view) {
                let mode = self.mode_of(&view.text, view.base.as_ref().map(|(_, base)| base));
                view.surface
                    .update(cx, |surface, cx| surface.set_mode(mode, cx));
            }
        }
    }

    /// Whether the lines of such a file are broken to fit the view. To be asked
    /// for every new view of a text.
    fn wraps(&self, is_prose: bool) -> bool {
        if is_prose {
            self.wraps_prose
        } else {
            self.wraps_code
        }
    }

    /// Break the lines of the text on screen to fit the view, or no longer, and
    /// those of all files of its kind: prose, or anything else.
    pub(super) fn toggle_wrapping(&mut self, cx: &mut Context<Self>) {
        let Some(is_prose) = self.shown.as_ref().map(|view| view.is_prose) else {
            return;
        };
        let wraps = !self.wraps(is_prose);
        if is_prose {
            self.wraps_prose = wraps;
        } else {
            self.wraps_code = wraps;
        }
        for view in [&self.shown, &self.coming].into_iter().flatten() {
            if view.is_prose == is_prose {
                view.surface
                    .update(cx, |surface, cx| surface.set_wrapped(wraps, cx));
            }
        }
    }

    /// Name the changed file after this one, or say that there is none.
    pub(super) fn set_next(&mut self, next: Option<Next>, cx: &mut Context<Self>) {
        self.next = next;
        for view in [&self.shown, &self.coming].into_iter().flatten() {
            if self.is_open(view) {
                view.surface
                    .update(cx, |surface, cx| surface.set_next(self.next.clone(), cx));
            }
        }
    }

    /// A file without changes would be one single fold.
    fn mode_of(&self, text: &Text, base: Option<&Text>) -> Mode {
        match base {
            Some(base) if base.version() != text.version() => self.mode,
            _ => Mode::Whole,
        }
    }

    /// Put a line at the top.
    pub(super) fn go_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        self.begin = Begin::Line(line);
        if let Some(view) = self.shown.as_ref().filter(|view| self.is_open(view)) {
            view.surface
                .update(cx, |surface, cx| surface.go_to_line(line, cx));
        }
    }

    /// Begin at a change in the file that was just opened.
    pub(super) fn begin_at(&mut self, change: GoTo) {
        self.begin = Begin::Change(change);
    }

    /// The line at the top, or the one that is to come there.
    pub(super) fn position(&self, cx: &App) -> usize {
        self.line(cx).unwrap_or(match self.begin {
            Begin::Line(line) => line,
            Begin::Change(_) => 0,
        })
    }

    /// The line at the top if the open file is on screen.
    fn line(&self, cx: &App) -> Option<usize> {
        let view = self.shown.as_ref().filter(|view| self.is_open(view))?;
        Some(view.surface.read(cx).first_line())
    }

    /// Whether this file is open, on screen already or not.
    pub(super) fn is_showing(&self, worktree: &Path, path: &str) -> bool {
        let target = self.target.as_ref();
        target.is_some_and(|target| target.worktree == worktree && target.path == path)
    }

    /// The code to be drawn.
    pub(super) fn surface(&self) -> Option<&Entity<Surface>> {
        let view = self.shown.as_ref().filter(|view| !view.is_blank);
        view.map(|view| &view.surface)
    }

    /// What is to be said in place of the code.
    pub(super) fn message(&self) -> Option<&str> {
        match &self.shown {
            Some(view) if view.is_blank => Some(reading::EMPTY),
            _ => self.words.as_deref(),
        }
    }

    /// Whether the key does something here. The view of a text hears its keys
    /// itself while it has the focus.
    pub(super) fn key(&mut self, key: &Keystroke, cx: &mut Context<Self>) -> bool {
        if let Some(surface) = self.surface() {
            return surface.update(cx, |surface, cx| surface.key(key, cx));
        }
        let mods = key.modifiers;
        if key.key != "f7" || mods.control || mods.alt || mods.platform {
            return false;
        }
        let step = if mods.shift {
            Step::Previous
        } else {
            Step::Next
        };
        self.step(step, cx);
        true
    }

    /// Go to the change after the one the reader is at, or to the one before.
    /// Past the last or the first one, and from words in place of a text, this
    /// asks for another file.
    pub(super) fn step(&mut self, step: Step, cx: &mut Context<Self>) {
        if let Some(surface) = self.surface() {
            return surface.update(cx, |surface, cx| match step {
                Step::Next => surface.next_change(cx),
                Step::Previous => surface.previous_change(cx),
            });
        }
        // Until the file is there to be drawn, the words can be of the one
        // before, and a second step would skip this one.
        let leads_on = match &self.shown {
            Some(view) => self.is_open(view) && self.can_step_from(view),
            None => self.words.is_some() && self.is_idle(),
        };
        if leads_on {
            cx.emit(step);
        }
    }

    fn is_open(&self, view: &View) -> bool {
        self.target.as_ref() == Some(&view.target)
    }

    /// The newest view of the open file.
    fn current(&self) -> Option<&View> {
        let newest = self.coming.as_ref().or(self.shown.as_ref());
        newest.filter(|view| self.is_open(view))
    }

    /// Forget the reads of the file or the base before.
    fn start_anew(&mut self) {
        (self.turn, self.read_failed) = (Turn::default(), false);
    }

    fn read_if_due(&mut self, cx: &mut Context<Self>) {
        if self.turn.due().is_some() {
            self.read(cx);
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        // Before the disk is looked at, so that no later change is missed.
        if !self.turn.begin(Instant::now()) {
            return;
        }
        let (tell, mut told) = mpsc::unbounded();
        let cancel = Arc::new(AtomicBool::new(false));
        self.job = Some(Job {
            _cancel: CancelOnDrop(Arc::clone(&cancel)),
            _answers: cx.spawn(async move |file, cx| {
                while let Some(answer) = told.next().await {
                    let goes_on = file.update(cx, |file, cx| file.take(answer, cx));
                    if !goes_on.unwrap_or(false) {
                        return;
                    }
                }
                // The thread broke down. The next read waits for this one.
                let words = "Could not read this file".to_owned();
                let _ = file.update(cx, |file, cx| file.take(Answer::Words(words), cx));
            }),
        });
        #[cfg(test)]
        if let Some(readers) = &mut self.by_hand {
            readers.push((tell, cancel));
            return;
        }
        let base = self.base.clone();
        let held = Held {
            text: self.text.clone(),
            base: self.current().and_then(|view| view.base.clone()),
        };
        let unread = tell.clone();
        let thread = std::thread::Builder::new().name("code-file".to_owned());
        let begun = thread.spawn(move || {
            let Target { worktree, path } = &target;
            reading::read(worktree, path, &base, &held, &cancel, |answer| {
                let _ = tell.unbounded_send(answer);
            });
        });
        if let Err(error) = begun {
            let words = format!("Could not read this file: {error}");
            let _ = unread.unbounded_send(Answer::Words(words));
        }
    }

    /// Take what the read that runs has found, and say whether it goes on.
    fn take(&mut self, answer: Answer, cx: &mut Context<Self>) -> bool {
        let goes_on = matches!(answer, Answer::Text(_)) && self.base != Base::Pending;
        if !goes_on {
            self.job = None;
            self.turn.end(Instant::now());
        }
        let failed_before = self.read_failed;
        self.read_failed = matches!(answer, Answer::Words(_));
        match answer {
            Answer::Text(text) => {
                self.text = Some(text);
                // Marks on screen stay until this text has its own.
                let without_marks = match self.current() {
                    Some(view) => view.base.is_none(),
                    None => self.is_slow,
                };
                if without_marks {
                    self.show(None, cx);
                }
            }
            Answer::Base(base) => {
                self.patience = None;
                self.show(base, cx);
            }
            // It was written meanwhile, so the next read says what is there. If
            // that fails too it is told, or steady writes would hide it.
            Answer::Words(_)
                if self.turn.is_behind() && !failed_before && self.line(cx).is_some() => {}
            Answer::Words(words) => {
                if let Some(line) = self.line(cx) {
                    self.begin = Begin::Line(line);
                }
                self.replace(Some(words), cx);
            }
        }
        if !goes_on {
            self.read_if_due(cx);
        }
        goes_on
    }

    fn lose_patience(&mut self, cx: &mut Context<Self>) {
        (self.is_slow, self.patience) = (true, None);
        if self.current().is_some() {
            return;
        }
        if self.text.is_some() {
            self.show(None, cx);
        } else {
            (self.shown, self.words) = (None, Some(READING.to_owned()));
            cx.notify();
        }
    }

    /// Bring what was read to the screen, compared with `base` if there is one.
    fn show(&mut self, base: Option<Text>, cx: &mut Context<Self>) {
        let (Some(target), Some(text)) = (self.target.clone(), self.text.clone()) else {
            return;
        };
        let mode = self.mode_of(&text, base.as_ref());
        let version = base.as_ref().map(Text::version);
        let base = base.map(|base| (self.base.clone(), base));
        let newest = self.coming.as_mut().or(self.shown.as_mut());
        if let Some(view) = newest.filter(|view| view.target == target)
            && view.base.as_ref().map(|(_, base)| base.version()) == version
            && view.surface.read(cx).mode() == mode
        {
            let is_same = view.text.version() == text.version();
            // Without a base, it would be marked against the text before.
            if is_same || base.is_some() {
                if !is_same {
                    view.surface
                        .update(cx, |surface, cx| surface.arrived(text.clone(), cx));
                }
                (view.text, view.base) = (text, base);
                return;
            }
        }
        self.bring(target, text, base, mode, cx);
    }

    fn bring(
        &mut self,
        target: Target,
        text: Text,
        base: Option<(Base, Text)>,
        mode: Mode,
        cx: &mut Context<Self>,
    ) {
        // No more than the first piece: a line can be as long as the file.
        let start = text.chunks().next().unwrap_or_default();
        let line = start.lines().next().unwrap_or_default();
        let path = Path::new(&target.path);
        let language = Language::of(path, line.as_bytes());
        let is_prose = is_prose(path, language);
        let before = base.as_ref().map_or(&text, |(_, base)| base).clone();
        let open = Open::new(language, before, text.clone(), mode);
        let surface = cx.new(|cx| {
            let mut surface = Surface::new(open, cx).focused_as(&self.focus);
            if self.wraps(is_prose) {
                surface = surface.wrapped(cx);
            }
            surface.set_next(self.next.clone(), cx);
            surface
        });
        let subscriptions = [
            cx.subscribe(&surface, |file, surface, event: &SurfaceEvent, cx| {
                file.hear(&surface, *event, cx);
            }),
            cx.observe(&surface, |file, surface, cx| {
                // Once the reader has scrolled, it is their line that counts,
                // also back at the top.
                if let Some(line @ 1..) = file.line(cx) {
                    file.begin = Begin::Line(line);
                }
                file.swap(cx);
                file.look_for_rows(&surface, cx);
            }),
        ];
        self.coming = Some(View {
            surface,
            target,
            text,
            base,
            is_blank: false,
            is_prose,
            _subscriptions: subscriptions,
        });
        // One that is ready at once tells nobody.
        self.swap(cx);
    }

    /// Put the view that comes on screen, as soon as it can be drawn.
    fn swap(&mut self, cx: &mut Context<Self>) {
        if self.coming.is_none() {
            return;
        }
        // Asked every time, as the reader may scroll while it waits.
        let has_marks = self.shown.as_ref().is_some_and(|view| view.base.is_some());
        let begin = match (self.begin, self.line(cx)) {
            // The text was there before anybody knew its changes.
            (Begin::Change(_), Some(_)) if !has_marks => self.begin,
            (_, Some(line)) => Begin::Line(line),
            (begin, None) => begin,
        };
        let stays = matches!(begin, Begin::Line(_));
        let before = self
            .shown
            .as_ref()
            .filter(|view| stays && self.is_open(view));
        let before = before.map(|view| view.surface.clone());
        let ready = self.coming.take_if(|view| {
            view.surface.update(cx, |surface, cx| {
                // First, as it says what the first frame waits for.
                if let Some(before) = &before {
                    surface.stand_beside(before.read(cx));
                }
                !surface.holds_first_frame()
            })
        });
        let Some(mut view) = ready else {
            return;
        };
        view.surface.update(cx, |surface, cx| match begin {
            Begin::Line(line) => surface.go_to_line(line, cx),
            Begin::Change(change) => surface.go_to_change(change, cx),
        });
        view.is_blank = view.surface.read(cx).is_blank();
        (self.shown, self.words) = (Some(view), None);
        cx.notify();
    }

    /// See whether the view on screen has lost its last row or has rows again,
    /// after it was switched or its text was written.
    fn look_for_rows(&mut self, surface: &Entity<Surface>, cx: &mut Context<Self>) {
        let is_blank = surface.read(cx).is_blank();
        let shown = self.shown.as_mut().filter(|view| view.surface == *surface);
        if let Some(view) = shown.filter(|view| view.is_blank != is_blank) {
            view.is_blank = is_blank;
            cx.notify();
        }
    }

    /// Hear of a step past the changes, unless it was made in the file before,
    /// which stays on screen for a while, or while nobody knows the changes.
    fn hear(&mut self, from: &Entity<Surface>, event: SurfaceEvent, cx: &mut Context<Self>) {
        let step = match event {
            SurfaceEvent::NextFile => Step::Next,
            SurfaceEvent::PreviousFile => Step::Previous,
            SurfaceEvent::Moved { .. } | SurfaceEvent::Seen => return,
        };
        let shown = self.shown.as_ref().filter(|view| view.surface == *from);
        let Some(view) = shown.filter(|view| self.is_open(view)) else {
            return;
        };
        if self.can_step_from(view) {
            cx.emit(step);
        }
    }

    /// Whether the changes of a view are known, or never will be.
    fn can_step_from(&self, view: &View) -> bool {
        let comes = self.base == Base::Pending || self.job.is_some() || self.coming.is_some();
        view.base.is_some() || !comes
    }

    /// Whether nothing more comes by itself.
    pub(super) fn is_idle(&self) -> bool {
        self.job.is_none() && self.patience.is_none() && self.coming.is_none()
    }

    /// The text on screen.
    #[cfg(test)]
    pub(super) fn text(&self) -> Option<String> {
        let text = &self.shown.as_ref()?.text;
        Some(text.slice(0..text.end()).into_owned())
    }
}

impl EventEmitter<Step> for File {}

impl Focusable for File {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests;
