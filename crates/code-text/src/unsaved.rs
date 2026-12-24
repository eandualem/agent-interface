//! What the person has that the disk has not, and what becomes of it when
//! another program writes the file or the person saves it.
//!
//! Whoever reads the file hands over what came of it, and [`Disk::weigh`]
//! alone says what follows: a new text is shown where nothing is unsaved, and
//! else the person is asked. So nothing they typed goes, and nothing of another
//! program is written over, without a word of theirs. What a [`Save`] finds on
//! the disk goes the same way.

mod draft;
mod kept;
mod late;
mod save;
#[cfg(test)]
mod tests;

use std::{
    any::Any,
    mem,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use crate::{
    open::{Arrived, Open},
    place::Heights,
    reading::{Unread, Working},
    text::Text,
    write::{Late, Unwritten},
};
pub use draft::{Draft, DraftError};
pub use kept::Unsaved;
pub use late::{Found, Look};
use save::Running;
pub use save::{Ran, Save};

/// A text as the disk has it.
#[derive(Clone, Debug)]
pub struct OnDisk {
    /// What is shown of it.
    text: Text,
    /// The file is not UTF-8, so some signs stand for bytes that are none. It
    /// is never typed in and never written back.
    damaged: bool,
    /// The owner may run the file.
    is_executable: bool,
    /// The versions of texts this one was compared with, and whether they read
    /// the same.
    compared: Vec<(u64, bool)>,
}

impl OnDisk {
    /// Take a text as it was read. It is compared with `others`, for
    /// [`Disk::weigh`]: the one the person has, [`Disk::shown`] and any that the
    /// caller goes by. The first of them with the same bytes is taken in its
    /// place, so that its version says that nothing is new. After a save all are
    /// the same, and that takes a look at every byte, so this belongs in the
    /// background.
    pub fn new(working: &Working, others: &[&Text]) -> Self {
        let read = Text::new(&working.text);
        let same = others.iter().copied().find(|other| read.is_same(other));
        let text = same.cloned().unwrap_or(read);
        let compared = others
            .iter()
            .map(|other| (other.version(), text.is_same(other)));
        Self {
            compared: compared.collect(),
            damaged: working.damaged,
            is_executable: working.is_executable,
            text,
        }
    }

    /// What is shown of it.
    pub fn text(&self) -> &Text {
        &self.text
    }

    /// Whether the file is not UTF-8, so that some signs stand for bytes that are
    /// none.
    pub fn is_damaged(&self) -> bool {
        self.damaged
    }

    fn reads_like(&self, other: &Text) -> bool {
        let mut compared = self.compared.iter();
        match compared.find(|(version, _)| *version == other.version()) {
            Some((_, is_same)) => *is_same,
            None => self.text.is_same(other),
        }
    }
}

/// A text that was read whole and is UTF-8.
impl From<Text> for OnDisk {
    fn from(text: Text) -> Self {
        Self {
            text,
            damaged: false,
            is_executable: false,
            compared: Vec::new(),
        }
    }
}

/// What came of a read of the file. [`Unread::Missing`] is a file that is gone.
pub type News = Result<OnDisk, Unread>;

/// A read of the file. The one that began later is greater, and what came of it
/// is known by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Reading(u64);

/// How what the person has stands to what the disk has.
#[derive(Clone, Debug)]
pub enum Stand {
    /// Both are the same.
    Even,
    /// The person has something the disk has not, and no other program is known
    /// to have written the file. It is so as well while a save runs, and after
    /// one that failed until the file was read again, whatever the person has.
    Unsaved,
    /// Nothing is unsaved, and the disk has another text. It goes in once it is
    /// [`Prepared`].
    Show(OnDisk, Reading),
    /// Nothing is unsaved, and the disk has no text, for this reason.
    NoText(Arc<Unread>),
    /// Something is unsaved, and the disk has no longer what it was made from.
    /// The person types on, but nothing is saved before this has an end.
    Ask(Question),
}

/// Why the person is asked.
#[derive(Clone, Debug)]
pub enum Question {
    /// Another program has written this text. [`Disk::keep_mine`] and
    /// [`Disk::use_new`] are the answers.
    Changed(OnDisk, Reading),
    /// The file is gone. [`Disk::save_anew`] makes it anew.
    Gone,
    /// It cannot be read any more or is not UTF-8. Nobody knows what a save
    /// would write over, so there is no answer to this but another text.
    Unreadable,
}

/// A text of the disk that can go in, see [`Disk::put_in`] and
/// [`Disk::use_new`].
#[derive(Debug)]
pub struct Prepared {
    on_disk: OnDisk,
    reading: Reading,
    arrived: Arrived,
}

impl Prepared {
    /// Prepare the text of [`Stand::Show`] or of [`Question::Changed`], as
    /// [`Arrived::new`] does with the same `base` and `left`. In the background,
    /// and one at a time.
    pub fn new(base: &Text, left: &Text, on_disk: OnDisk, reading: Reading) -> Self {
        Self {
            arrived: Arrived::new(base, left, &on_disk.text),
            on_disk,
            reading,
        }
    }
}

/// What is known of the file on the disk, beside the text the person has.
///
/// A [`Save`] that runs has a hand on this too. What follows from it is settled
/// in here when it ends, also if nobody is there to ask.
#[derive(Debug)]
pub struct Disk {
    state: Arc<Mutex<State>>,
    /// Not in the state: a [`Look`] shares that and would keep this.
    companion: Option<Companion>,
}

/// See [`Disk::accompany`].
type Companion = Arc<dyn Any + Send + Sync>;

/// Locked only to move values, never while a text is read, written or compared:
/// the next key would wait for that.
#[derive(Debug)]
struct State {
    /// What the person's text was made from.
    shown: OnDisk,
    /// The newest news, as long as it is not dealt with. There is none while a
    /// save runs.
    news: Option<(Reading, Result<OnDisk, Arc<Unread>>)>,
    /// The newest one that is: it was no other text, or it went in, or the
    /// person has answered it, or a save came after it, or the file was left.
    dealt: Reading,
    /// The read that began last, or the save that ended last.
    last: Reading,
    /// The owner could run the file when it was read last. Not in a [`Draft`].
    is_executable: bool,
    /// A save ended without a word on what the disk holds, or this comes from a
    /// [`Draft`]. What the person has stays theirs until that is known, also
    /// where it reads like the text that was shown: the one they had when the
    /// save began can be in the file.
    is_owed: bool,
    /// See [`Disk::wants_read`].
    wants_read: bool,
    save: Option<Running>,
    /// See [`Disk::take_failures`].
    failures: Vec<Unwritten>,
    /// In any order. A look takes them out, and what it keeps comes back later.
    lates: Vec<GaveWay>,
}

/// A file that gave way to a saved one.
#[derive(Debug)]
struct GaveWay {
    late: Late,
    /// The number that the end of that save took. The last one has the greatest,
    /// and nothing else tells which one it is.
    ended: Reading,
    /// A look has found nothing in it, and none has found anything since.
    is_looked_through: bool,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl State {
    fn begin_reading(&mut self) -> Reading {
        self.last.0 += 1;
        self.last
    }

    /// Whether what the person has counts as unsaved, whatever it is.
    fn is_open(&self) -> bool {
        self.is_owed || self.save.is_some()
    }

    /// The person's text is made from another one of the disk now. News that is
    /// newer stays.
    fn deal_with(&mut self, reading: Reading, shown: OnDisk) {
        (self.shown, self.dealt, self.is_owed) = (shown, reading, false);
        if self
            .news
            .as_ref()
            .is_some_and(|(newest, _)| *newest <= reading)
        {
            self.news = None;
        }
    }

    fn hear(&mut self, reading: Reading, news: News) {
        if let Ok(on_disk) = &news {
            self.is_executable = on_disk.is_executable;
        }
        self.news = Some((reading, news.map_err(Arc::new)));
    }

    /// Let the news go that waits. It counts as dealt with, or a read that is
    /// older would be taken after it, also one from before the last save ended.
    fn drop_news(&mut self) {
        if let Some((reading, _)) = self.news.take() {
            self.dealt = reading;
        }
    }
}

impl Disk {
    /// A file as it is opened, with the text that is shown.
    pub fn new(shown: OnDisk) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                is_executable: shown.is_executable,
                shown,
                news: None,
                dealt: Reading(0),
                last: Reading(0),
                is_owed: false,
                wants_read: false,
                save: None,
                failures: Vec::new(),
                lates: Vec::new(),
            })),
            companion: None,
        }
    }

    /// Have something go along with this from now on, unless something does already:
    /// into an [`Unsaved`] and back, and with each [`Save`] that begins, until that has
    /// run. It is dropped after the last of them. So whoever puts it there learns when
    /// the last [`Disk::look`] is due, and no way that a file is left can be forgotten.
    pub fn accompany<T: Any + Send + Sync>(&mut self, with: impl FnOnce(&Self) -> Option<T>) {
        if self.companion.is_none() {
            self.companion = with(self).map(|it| Arc::new(it) as Companion);
        }
    }

    /// The text of the disk that the person's was made from.
    pub fn shown(&self) -> Text {
        lock(&self.state).shown.text.clone()
    }

    /// To be asked for before a read of the file begins.
    pub fn reading(&mut self) -> Reading {
        lock(&self.state).begin_reading()
    }

    /// Take what came of a read. Returns `false` if it does not count: it was
    /// cancelled, or a later one was taken already, or a save runs or has ended
    /// since it began. For a moment a save can have had the person's own text at
    /// the path and then have taken it back, and nobody can tell from a read
    /// that it was made just then.
    pub fn news(&mut self, reading: Reading, news: News) -> bool {
        let mut state = lock(&self.state);
        let taken = state.news.as_ref().map_or(state.dealt, |(taken, _)| *taken);
        if state.save.is_some() || reading <= taken || matches!(news, Err(Unread::Cancelled)) {
            return false;
        }
        state.hear(reading, news);
        state.wants_read = false;
        true
    }

    /// Whether a save has ended, however it did, and no read was taken that
    /// began after it. The file is then to be read once more.
    pub fn wants_read(&self) -> bool {
        lock(&self.state).wants_read
    }

    /// Why saving failed, for each time the person was not told yet. From here
    /// on they count as told. That another program has changed the file is not
    /// among these: [`Disk::weigh`] says that.
    pub fn take_failures(&mut self) -> Vec<Unwritten> {
        mem::take(&mut lock(&self.state).failures)
    }

    /// Say what is to be done about the news, if anything. To be asked again
    /// after each news and each change of the person's text.
    pub fn weigh(&mut self, text: &Text) -> Stand {
        // Only a save that runs could change these before the end of this, and
        // while one does there is no news to deal with.
        let state = lock(&self.state);
        let (shown, news) = (state.shown.clone(), state.news.clone());
        let is_open = state.is_open();
        drop(state);
        let is_unsaved = || is_open || !shown.reads_like(text);
        let Some((reading, news)) = news else {
            return if is_unsaved() {
                Stand::Unsaved
            } else {
                Stand::Even
            };
        };
        let on_disk = match news {
            Ok(on_disk) => on_disk,
            Err(why) if !is_unsaved() => return Stand::NoText(why),
            Err(why) if matches!(*why, Unread::Missing) => return Stand::Ask(Question::Gone),
            Err(_) => return Stand::Ask(Question::Unreadable),
        };
        // The signs for broken bytes could be the person's own. And a file that
        // was mended can be typed in, also where it reads as it did before.
        if !on_disk.damaged && !shown.damaged {
            if on_disk.reads_like(text) {
                // The text there is stays the one that is known, so that its
                // version tells it from others, also after an Undo back to it.
                let text = text.clone();
                lock(&self.state).deal_with(reading, OnDisk { text, ..on_disk });
                return Stand::Even;
            }
            if on_disk.reads_like(&shown.text) {
                lock(&self.state).deal_with(reading, shown.clone());
                return Stand::Unsaved;
            }
        }
        if !is_unsaved() {
            Stand::Show(on_disk, reading)
        } else if on_disk.damaged {
            Stand::Ask(Question::Unreadable)
        } else {
            Stand::Ask(Question::Changed(on_disk, reading))
        }
    }

    /// Show a text that was prepared for [`Stand::Show`]. Returns `false` if it
    /// may not go in any more: then [`Disk::weigh`] says what is to be done.
    ///
    /// It may not if something is unsaved by now, or if this news or a newer one
    /// was dealt with. One that is not the newest may, or a program that writes
    /// without a pause would keep it out for ever.
    pub fn put_in(&mut self, open: &mut Open, heights: Heights, prepared: Prepared) -> bool {
        let state = lock(&self.state);
        let (shown, dealt) = (state.shown.clone(), state.dealt);
        let is_open = state.is_open();
        drop(state);
        !is_open
            && prepared.reading > dealt
            && shown.reads_like(open.text())
            && self.let_in(open, heights, prepared)
    }

    /// The person takes the text of [`Question::Changed`] in the place of what
    /// they have. Nothing brings that back, and all steps end with it. So
    /// `put_away` is the text that was written into a file of its own before.
    ///
    /// Returns `false` if nothing has gone in. Then what the person has and its
    /// steps are as they were, and [`Disk::weigh`] says how to go on. If
    /// [`Question::Changed`] stands no longer there is nothing to choose, and
    /// that file can go. If the person has another text by now, that is to be
    /// put away and the new one prepared again, and else only the latter: a
    /// newer one has come.
    pub fn use_new(
        &mut self,
        open: &mut Open,
        heights: Heights,
        prepared: Prepared,
        put_away: &Text,
    ) -> bool {
        let is_in = put_away.version() == open.text().version()
            && self.asked(open.text(), prepared.reading).is_some()
            && self.let_in(open, heights, prepared);
        if is_in {
            // It was made from the text that was shown and never from theirs. So
            // nobody can tell whose a line is that stands in both, and a step
            // could take out one that the other program has written.
            open.forget_steps();
        }
        is_in
    }

    /// The text of [`Question::Changed`], if the one with this number stands.
    fn asked(&mut self, text: &Text, reading: Reading) -> Option<OnDisk> {
        match self.weigh(text) {
            Stand::Ask(Question::Changed(on_disk, newest)) if newest == reading => Some(on_disk),
            _ => None,
        }
    }

    /// `Open` takes the text, and only if it has does that count as shown.
    fn let_in(&mut self, open: &mut Open, heights: Heights, prepared: Prepared) -> bool {
        let Prepared {
            on_disk,
            reading,
            arrived,
        } = prepared;
        // `Open` refuses the text if the person has scrolled or clicked. Were it
        // to count as shown before that, the text there is would seem to be
        // typed by them, and a save would write it over the other one.
        if !open.arrived(heights, arrived) {
            return false;
        }
        let text = open.text().clone();
        lock(&self.state).deal_with(reading, OnDisk { text, ..on_disk });
        true
    }

    /// The person keeps what they have over the text of [`Question::Changed`],
    /// the one with this number. Undo then takes back what they type from here
    /// on before anything else.
    ///
    /// Returns `false` if that is not what they are asked by now: then nothing
    /// is answered. A newer text can have come since the question was drawn, and
    /// a save would go over that though they have never heard of it.
    pub fn keep_mine(&mut self, open: &mut Open, reading: Reading) -> bool {
        let Some(on_disk) = self.asked(open.text(), reading) else {
            return false;
        };
        lock(&self.state).deal_with(reading, on_disk);
        open.end_step();
        true
    }
}
