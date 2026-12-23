//! What the person has that the disk has not, and what becomes of it when
//! another program writes the file.
//!
//! Nothing here reads a file. Whoever does hands over what came of it, and
//! [`Disk::weigh`] alone says what follows: a new text is shown where nothing
//! is unsaved, and else the person is asked. So nothing they typed goes, and
//! nothing of another program is written over, without a word of theirs.

#[cfg(test)]
mod tests;

use std::sync::Arc;

use crate::{
    reading::{Unread, Working},
    text::Text,
};

/// A text as the disk has it.
#[derive(Clone, Debug)]
pub struct OnDisk {
    /// What is shown of it.
    pub text: Text,
    /// The file is not UTF-8, so some signs stand for bytes that are none. It
    /// is never typed in and never written back.
    pub damaged: bool,
    /// The versions of texts this one was compared with, and whether they read
    /// the same.
    compared: Vec<(u64, bool)>,
}

impl OnDisk {
    /// Take a text as it was read. It is compared with `others`, for
    /// [`Disk::weigh`]: the one the person has and [`Disk::shown`]. After a save
    /// all three are the same, and that takes a look at every byte, so this
    /// belongs in the background.
    pub fn new(working: &Working, others: &[&Text]) -> Self {
        let text = Text::new(&working.text);
        let compared = others
            .iter()
            .map(|other| (other.version(), text.is_same(other)));
        Self {
            compared: compared.collect(),
            damaged: working.damaged,
            text,
        }
    }

    fn reads_like(&self, other: &Text) -> bool {
        let mut compared = self.compared.iter();
        match compared.find(|(version, _)| *version == other.version()) {
            Some((_, is_same)) => *is_same,
            None => self.text.is_same(other),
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
    /// The person has something the disk has not, and no other program has
    /// written the file.
    Unsaved,
    /// Nothing is unsaved, and the disk has another text. It is to be prepared
    /// in the background and to go in, see [`Disk::may_go_in`].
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
    /// Another program has written this text. [`Disk::keep_mine`] is an answer.
    Changed(OnDisk, Reading),
    /// The file is gone.
    Gone,
    /// It cannot be read any more or is not UTF-8. Nobody knows what a save
    /// would write over, so there is no answer to this but another text.
    Unreadable,
}

/// What is known of the file on the disk, beside the text the person has.
#[derive(Debug)]
pub struct Disk {
    /// What the person's text was made from.
    shown: OnDisk,
    /// The newest news, as long as it is not dealt with.
    news: Option<(Reading, Result<OnDisk, Arc<Unread>>)>,
    /// The newest one that is: it was no other text, or it went in, or the
    /// person has answered it.
    dealt: Reading,
    /// The read that began last.
    last: Reading,
}

impl Disk {
    /// A file as it is opened, with the text that is shown.
    pub fn new(shown: OnDisk) -> Self {
        Self {
            shown,
            news: None,
            dealt: Reading(0),
            last: Reading(0),
        }
    }

    /// The text of the disk that the person's was made from.
    pub fn shown(&self) -> &Text {
        &self.shown.text
    }

    /// To be asked for before a read of the file begins.
    pub fn reading(&mut self) -> Reading {
        self.last.0 += 1;
        self.last
    }

    /// Take what came of a read. Returns `false` if it does not count, as it was
    /// cancelled, or a later one was taken already.
    pub fn news(&mut self, reading: Reading, news: News) -> bool {
        let taken = self.news.as_ref().map_or(self.dealt, |(taken, _)| *taken);
        if reading <= taken || matches!(news, Err(Unread::Cancelled)) {
            return false;
        }
        self.news = Some((reading, news.map_err(Arc::new)));
        true
    }

    /// Say what is to be done about the news, if anything. To be asked again
    /// after each news and each change of the person's text.
    pub fn weigh(&mut self, text: &Text) -> Stand {
        let Some((reading, news)) = self.news.clone() else {
            return if self.is_unsaved(text) {
                Stand::Unsaved
            } else {
                Stand::Even
            };
        };
        let on_disk = match news {
            Ok(on_disk) => on_disk,
            Err(why) if !self.is_unsaved(text) => return Stand::NoText(why),
            Err(why) if matches!(*why, Unread::Missing) => return Stand::Ask(Question::Gone),
            Err(_) => return Stand::Ask(Question::Unreadable),
        };
        // The signs for broken bytes could be the person's own. And a file that
        // was mended can be typed in, also where it reads as it did before.
        if !on_disk.damaged && !self.shown.damaged {
            if on_disk.reads_like(text) {
                // The text there is stays the one that is known, so that its
                // version tells it from others, also after an Undo back to it.
                let text = text.clone();
                self.deal_with(reading, OnDisk { text, ..on_disk });
                return Stand::Even;
            }
            if on_disk.reads_like(&self.shown.text) {
                (self.dealt, self.news) = (reading, None);
                return Stand::Unsaved;
            }
        }
        if !self.is_unsaved(text) {
            Stand::Show(on_disk, reading)
        } else if on_disk.damaged {
            Stand::Ask(Question::Unreadable)
        } else {
            Stand::Ask(Question::Changed(on_disk, reading))
        }
    }

    /// Whether a text that was prepared for [`Stand::Show`] may still go in, in
    /// the place of `text`. One may that is not the newest any more, or a
    /// program that writes without a pause would keep it out for ever, but none
    /// from before the news that was dealt with last.
    ///
    /// This is the first of three steps, all in one update. The second one is
    /// [`Open::arrived`], which can still refuse the text, as the person may
    /// have scrolled or clicked. Only if it does not, [`Disk::went_in`] follows:
    /// else what is shown would count as typed by the person, and a save would
    /// write it over the text that did not go in.
    ///
    /// [`Open::arrived`]: crate::open::Open::arrived
    pub fn may_go_in(&self, reading: Reading, text: &Text) -> bool {
        reading > self.dealt && !self.is_unsaved(text)
    }

    /// The text of [`Stand::Show`] went in, and `text` is the one there is now.
    pub fn went_in(&mut self, on_disk: OnDisk, reading: Reading, text: &Text) {
        let text = text.clone();
        self.deal_with(reading, OnDisk { text, ..on_disk });
    }

    /// The person keeps what they have over the text of [`Question::Changed`].
    /// Returns `false` if that is not what they are asked by now: then nothing
    /// is answered. Else call [`Open::end_step`] in the same update.
    ///
    /// [`Open::end_step`]: crate::open::Open::end_step
    pub fn keep_mine(&mut self, text: &Text) -> bool {
        let Stand::Ask(Question::Changed(on_disk, reading)) = self.weigh(text) else {
            return false;
        };
        self.deal_with(reading, on_disk);
        true
    }

    fn is_unsaved(&self, text: &Text) -> bool {
        !self.shown.reads_like(text)
    }

    /// The person's text is made from another one of the disk now. News that is
    /// newer stays.
    fn deal_with(&mut self, reading: Reading, shown: OnDisk) {
        (self.shown, self.dealt) = (shown, reading);
        if self
            .news
            .as_ref()
            .is_some_and(|(newest, _)| *newest <= reading)
        {
            self.news = None;
        }
    }
}
