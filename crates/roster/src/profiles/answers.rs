//! What the connected Core says it can do, and which run of it said so.
//!
//! A connection outlives the run of Core it was made with, as when Core is
//! upgraded under an open app. Its clones share one [`Answers`], so all of
//! them go by the new run's word at once, and nothing is bound anew.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::served::LocalMachine;

#[derive(Default)]
pub(super) struct Answers(Mutex<Held>);

#[derive(Default)]
struct Held {
    said: Arc<LocalMachine>,
    /// How often Core was asked, and which of these questions was the last to
    /// be answered.
    asked: u64,
    answered: u64,
    /// The start of Core, as `GET /health` gave it before a question that was
    /// answered: `said` is of that run or a later one.
    started: Option<String>,
    /// See [`Answers::home_tells_stopping`].
    home_tells_stopping: bool,
}

impl Answers {
    /// All that one run said, whole.
    pub fn said(&self) -> Arc<LocalMachine> {
        Arc::clone(&self.held().said)
    }

    /// Number a question, right before it is asked.
    pub fn ask(&self) -> u64 {
        let mut held = self.held();
        held.asked += 1;
        held.asked
    }

    /// Take in what the question `asked` brought. Another run's answers replace
    /// all that is held; those of the same run never change. A reply that comes
    /// after a later question's may be of an older run and is left out.
    pub fn keep(&self, asked: u64, said: &LocalMachine) {
        let mut held = self.held();
        if asked < held.answered {
            return;
        }
        held.answered = asked;
        if held.said.instance != said.instance {
            held.said = Arc::new(said.clone());
        }
    }

    /// Whether what is held is of the run that began at `started`, or a later one.
    pub fn covers(&self, started: &str) -> bool {
        self.held().started.as_deref() == Some(started)
    }

    /// Note the start that Core gave before a question it has answered since.
    pub fn note(&self, started: Option<String>) {
        self.held().started = started;
    }

    /// Whether the profile's home has said that it runs a version that never
    /// refuses a terminal, while it stops, as if the machine that asks had been
    /// removed. No home goes back to an older one.
    pub fn home_tells_stopping(&self) -> bool {
        self.held().home_tells_stopping
    }

    /// Note that the home said so, for every clone of the connection.
    pub fn note_home_tells_stopping(&self) {
        self.held().home_tells_stopping = true;
    }

    /// Never kept while Core is asked.
    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A terminal may ask right before Core restarts, and its reply be taken in
    /// after the roster's worker has heard the new run.
    #[test]
    fn a_reply_that_comes_after_a_later_questions_replaces_nothing() {
        let run = |instance: &str| LocalMachine {
            instance: instance.into(),
            ..LocalMachine::default()
        };
        let answers = Answers::default();
        let (terminal, roster) = (answers.ask(), answers.ask());
        answers.keep(roster, &run("new"));
        answers.keep(terminal, &run("old"));
        assert_eq!(answers.said().instance, "new");
    }
}
