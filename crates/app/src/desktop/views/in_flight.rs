//! What was asked for about an agent and Core has yet to answer.

use std::{borrow::Borrow, collections::HashMap, hash::Hash};

/// What can be asked for about an agent.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::desktop) enum Asked {
    Start,
    Stop,
    Restart,
}

/// The requests about one agent that are out. Core answers a start only once the CLI
/// is at its prompt or has exited, and carries out a stop sent meanwhile right after
/// it. So a stop need not wait here for the start; anything else waits for both.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::desktop) struct Out {
    start: bool,
    /// A stop or a restart.
    other: bool,
}

impl Out {
    pub fn any(self) -> bool {
        self.start || self.other
    }

    /// Whether a stop has to wait.
    pub fn holds_stop(self) -> bool {
        self.other
    }

    #[cfg(test)]
    pub fn start_is_out(self) -> bool {
        self.start
    }

    fn slot(&mut self, asked: Asked) -> &mut bool {
        match asked {
            Asked::Start => &mut self.start,
            Asked::Stop | Asked::Restart => &mut self.other,
        }
    }

    /// Note that `asked` is sent, unless it has to wait.
    pub fn begin(&mut self, asked: Asked) -> bool {
        let waits = match asked {
            Asked::Stop => self.holds_stop(),
            Asked::Start | Asked::Restart => self.any(),
        };
        if !waits {
            *self.slot(asked) = true;
        }
        !waits
    }

    /// Core has answered `asked`.
    pub fn end(&mut self, asked: Asked) {
        *self.slot(asked) = false;
    }
}

/// The requests that are out, by agent.
pub(in crate::desktop) struct InFlight<K>(HashMap<K, Out>);

impl<K> Default for InFlight<K> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<K: Eq + Hash> InFlight<K> {
    pub fn of<Q: Eq + Hash + ?Sized>(&self, agent: &Q) -> Out
    where
        K: Borrow<Q>,
    {
        self.0.get(agent).copied().unwrap_or_default()
    }

    pub fn contains<Q: Eq + Hash + ?Sized>(&self, agent: &Q) -> bool
    where
        K: Borrow<Q>,
    {
        self.0.contains_key(agent)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn begin(&mut self, agent: K, asked: Asked) -> bool {
        self.0.entry(agent).or_default().begin(asked)
    }

    pub fn end<Q: Eq + Hash + ?Sized>(&mut self, agent: &Q, asked: Asked)
    where
        K: Borrow<Q>,
    {
        if let Some(out) = self.0.get_mut(agent) {
            out.end(asked);
            if !out.any() {
                self.0.remove(agent);
            }
        }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}
