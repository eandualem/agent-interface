//! Saving what the person has, with all that follows from it.

use std::{
    ffi::OsString,
    io, mem,
    path::Path,
    sync::{Arc, Mutex},
};

use super::{Companion, Disk, GaveWay, News, OnDisk, Question, Stand, State, lock};
use crate::{
    text::Text,
    write::{Late, Saved, Stop, Unwritten, write_anew_with, write_with},
};

/// A save that has not ended.
#[derive(Debug)]
pub(super) struct Running {
    /// The version of the text that is being written.
    version: u64,
    /// The one to be written after it.
    next: Option<Text>,
}

/// A save that was begun, see [`Disk::save`] and [`Disk::save_anew`]. One that is
/// dropped without having run to its end, as by a panic, has failed.
#[derive(Debug)]
pub struct Save {
    state: Arc<Mutex<State>>,
    /// What the file has to hold still.
    shown: Text,
    /// What the person had when they asked for this. They type on meanwhile.
    text: Text,
    /// The file is gone and is to be made anew, for its owner to run or not.
    anew: Option<bool>,
    has_ended: bool,
    /// See [`Disk::accompany`]. It goes after all that this does at its end.
    _companion: Option<Companion>,
}

/// What a save that has run leaves for the log. The person is told none of it.
#[derive(Debug)]
pub struct Ran {
    /// Names in the folder of the file that could not be removed.
    pub left: Vec<OsString>,
    /// `false` if a text was saved and the folder could not be synced after it,
    /// so that a power failure could bring back the one before.
    pub is_synced: bool,
}

impl Disk {
    /// Begin to save what the person has. `None` if there is nothing to begin:
    /// nothing is unsaved, or the news has to be dealt with first, or a save
    /// runs already. That one then writes this text too, if it can write its own.
    pub fn save(&mut self, text: &Text) -> Option<Save> {
        if let Some(running) = &mut lock(&self.state).save {
            // The same text again is a key that was pressed twice.
            let is_other = running.version != text.version();
            running.next = is_other.then(|| text.clone());
            return None;
        }
        matches!(self.weigh(text), Stand::Unsaved).then(|| self.begin(text, None))
    }

    /// Begin to save what the person has into a file made anew: they were asked, and
    /// the file is gone. `None` if that is not what they are asked by now. Nothing is
    /// ever replaced: what another program puts there first is news like any other.
    pub fn save_anew(&mut self, text: &Text) -> Option<Save> {
        if !matches!(self.weigh(text), Stand::Ask(Question::Gone)) {
            return None;
        }
        let mut state = lock(&self.state);
        state.drop_news();
        let is_executable = state.is_executable;
        drop(state);
        Some(self.begin(text, Some(is_executable)))
    }

    fn begin(&mut self, text: &Text, anew: Option<bool>) -> Save {
        let mut state = lock(&self.state);
        state.wants_read = false;
        state.save = Some(Running {
            version: text.version(),
            next: None,
        });
        Save {
            state: self.state.clone(),
            shown: state.shown.text.clone(),
            text: text.clone(),
            anew,
            has_ended: false,
            _companion: self.companion.clone(),
        }
    }
}

impl Save {
    /// Write the text into the file at `path` below `worktree`, which has to be
    /// the one that the text was opened from. This waits for the disk, so it
    /// belongs in the background, and nobody has to do anything after it:
    /// [`Disk`] knows by then what came of it.
    pub fn run(self, worktree: &Path, path: &Path) -> Ran {
        self.run_with(worktree, path, &mut |_| Ok(()))
    }

    pub(super) fn run_with(mut self, worktree: &Path, path: &Path, stop: Stop) -> Ran {
        let mut ran = Ran {
            left: Vec::new(),
            is_synced: true,
        };
        loop {
            let written = match self.anew.take() {
                Some(is_executable) => {
                    write_anew_with(worktree, path, &self.text, is_executable, stop)
                }
                None => write_with(worktree, path, &self.shown, &self.text, stop),
            };
            ran.left.extend(written.left);
            if let Ok(saved) = &written.result {
                ran.is_synced &= saved.is_synced;
            }
            let Some(next) = self.end(written.result, written.late) else {
                break;
            };
            self.shown = mem::replace(&mut self.text, next);
        }
        ran
    }

    /// Take in what came of writing the text. Returns the one to be written
    /// next: only after a good end, as the person has to see any other first.
    fn end(&mut self, result: Result<Saved, Unwritten>, late: Option<Late>) -> Option<Text> {
        // What it says of the disk: that it holds the text, or this instead, or
        // nothing. It is compared here, before anything is locked, with the text
        // of then. If the person has typed on, `weigh` does not go by that.
        let said: Result<Option<News>, Unwritten> = match result {
            Ok(_) => Ok(None),
            Err(Unwritten::Changed(now)) => {
                Ok(Some(Ok(OnDisk::new(&now, &[&self.text, &self.shown]))))
            }
            Err(Unwritten::Unread(why)) => Ok(Some(Err(why))),
            Err(why) => Err(why),
        };
        let mut state = lock(&self.state);
        // A number of its own, so that no read counts that began before this.
        let reading = state.begin_reading();
        state.lates.extend(late.map(|late| GaveWay {
            late,
            ended: reading,
            is_looked_through: false,
        }));
        match said {
            Ok(None) => {
                state.deal_with(reading, self.text.clone().into());
                if let Some(running) = &mut state.save
                    && let Some(next) = running.next.take()
                {
                    running.version = next.version();
                    return Some(next);
                }
            }
            // It looked last, so this alone leaves nothing owed. What was owed
            // before stays so.
            Ok(Some(news)) => state.hear(reading, news),
            Err(why) => {
                (state.dealt, state.is_owed) = (reading, true);
                state.failures.push(why);
            }
        }
        (state.save, state.wants_read) = (None, true);
        self.has_ended = true;
        None
    }
}

impl Drop for Save {
    fn drop(&mut self) {
        if !self.has_ended {
            let why = io::Error::other("saving this file was broken off");
            self.end(Err(why.into()), None);
        }
    }
}
