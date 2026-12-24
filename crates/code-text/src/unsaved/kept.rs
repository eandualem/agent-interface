//! What is kept of a file that was left with something unsaved in it.

use super::{Disk, Draft, Look, News, OnDisk, Reading, Stand, lock};
use crate::{
    colour::Language,
    open::Open,
    rows::Mode,
    text::{Selection, Text},
    undo::Steps,
    write::Unwritten,
};

/// What the person has in a file that no view shows any more, with the steps
/// they can take back, and with a save that may still run. It goes back into a
/// view with [`Unsaved::open`]. Until then nobody else may type in this file.
#[derive(Debug)]
pub struct Unsaved {
    text: Text,
    selection: Selection,
    steps: Steps,
    disk: Disk,
}

impl Unsaved {
    /// Leave a file. `None` if nothing is unsaved and no save runs. The files
    /// that gave way to a saved one go then too, unless a [`Disk::look`] was
    /// asked for before this. It is to be run after this.
    pub fn new(open: Open, mut disk: Disk) -> Option<Self> {
        let stand = disk.weigh(open.text());
        // What the file holds when it is opened again counts then, and this may
        // be long over.
        lock(&disk.state).drop_news();
        let (text, steps, selection) = open.leave();
        matches!(stand, Stand::Unsaved | Stand::Ask(_)).then_some(Self {
            text,
            selection,
            steps,
            disk,
        })
    }

    /// Open the file again, where it was left. What [`Disk`] knows goes on, so a
    /// read that began before this counts as it would have.
    pub fn open(self, language: Option<Language>, base: Text, mode: Mode) -> (Open, Disk) {
        let open = Open::new(language, base, self.text, mode);
        (open.resume(self.steps, self.selection), self.disk)
    }

    /// See [`Disk::draft`]. To be stored anew when a save has ended, and after
    /// each news.
    pub fn draft(&self) -> Option<Draft> {
        self.disk.draft(&self.text, self.selection)
    }

    /// Whether anything is unsaved still. If not, this is no longer needed.
    pub fn is_unsaved(&self) -> bool {
        self.draft().is_some()
    }

    /// See [`Disk::reading`].
    pub fn reading(&mut self) -> Reading {
        self.disk.reading()
    }

    /// See [`Disk::wants_read`]. Without that read nobody knows after a save that
    /// failed whether anything is unsaved.
    pub fn wants_read(&self) -> bool {
        self.disk.wants_read()
    }

    /// See [`Disk::news`]. What this settles is settled at once. A question waits
    /// until the file is opened.
    pub fn news(&mut self, reading: Reading, news: News) -> bool {
        let is_taken = self.disk.news(reading, news);
        self.disk.weigh(&self.text);
        is_taken
    }

    /// See [`Disk::take_failures`]. This and [`Unsaved::look`] come before this is
    /// dropped: with nothing unsaved any more, the text of another program can
    /// still be under a name that only [`Unwritten::Kept`] tells.
    pub fn take_failures(&mut self) -> Vec<Unwritten> {
        self.disk.take_failures()
    }

    /// See [`Disk::look`].
    pub fn look(&self) -> Look {
        self.disk.look()
    }
}

/// After a restart, or a crash. Nobody knows what the file holds by then, so
/// what the person has is theirs until it was read, whatever it reads like.
impl From<Draft> for Unsaved {
    fn from(draft: Draft) -> Self {
        let disk = Disk::new(OnDisk {
            text: draft.shown,
            damaged: false,
            compared: Vec::new(),
        });
        lock(&disk.state).is_owed = true;
        Self {
            text: draft.text,
            selection: draft.selection,
            steps: Steps::default(),
            disk,
        }
    }
}
