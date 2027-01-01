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
/// it. So a stop need not wait here for the start of an agent that came up since: Core
/// has that start, and nothing overtakes it. Anything else waits for both.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::desktop) struct Out {
    start: bool,
    /// The agent ran already as its start was asked for, so that it runs doesn't say
    /// that Core has the start.
    ran: bool,
    /// A stop or a restart.
    other: bool,
}

impl Out {
    pub fn any(self) -> bool {
        self.start || self.other
    }

    /// Whether a stop can't be asked for yet, where the agent is known to run if
    /// `runs`.
    pub fn holds_stop(self, runs: bool) -> bool {
        self.other || (self.start && (self.ran || !runs))
    }

    /// Whether the question if the agent is to be stopped has to wait. It was asked
    /// where [`Self::holds_stop`] said no, and what the roster says since takes
    /// nothing back.
    pub fn holds_question(self) -> bool {
        self.other
    }

    #[cfg(test)]
    pub fn start_is_out(self) -> bool {
        self.start
    }

    /// Note that `asked` is sent, unless it has to wait. `runs` is whether the agent is
    /// known to run now.
    pub fn begin(&mut self, asked: Asked, runs: bool) -> bool {
        let waits = match asked {
            Asked::Stop => self.holds_question(),
            Asked::Start | Asked::Restart => self.any(),
        };
        if waits {
            return false;
        }
        match asked {
            Asked::Start => (self.start, self.ran) = (true, runs),
            Asked::Stop | Asked::Restart => self.other = true,
        }
        true
    }

    /// Core has answered `asked`.
    pub fn end(&mut self, asked: Asked) {
        match asked {
            Asked::Start => self.start = false,
            Asked::Stop | Asked::Restart => self.other = false,
        }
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

    /// As [`Out::begin`].
    pub fn begin(&mut self, agent: K, asked: Asked, runs: bool) -> bool {
        self.0.entry(agent).or_default().begin(asked, runs)
    }

    /// As [`Out::end`].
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

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests {
    use super::{Asked::*, InFlight};

    #[test]
    fn only_a_stop_joins_a_start() {
        // What is out, what is asked for then, and whether that is sent.
        for (out, asked, sent) in [
            (Start, Stop, true),
            (Start, Start, false),
            (Start, Restart, false),
            (Stop, Stop, false),
            (Stop, Start, false),
            (Restart, Stop, false),
        ] {
            let mut requests = InFlight::default();
            assert!(requests.begin("coder", out, false));
            assert_eq!(requests.begin("coder", asked, true), sent);
            assert!(requests.begin("other", asked, true), "another agent");
        }
        // Whichever of the two is answered first, the other still holds the rest.
        for (first, last) in [(Start, Stop), (Stop, Start)] {
            let mut requests = InFlight::default();
            assert!(requests.begin("coder", Start, false) && requests.begin("coder", Stop, true));
            requests.end("coder", first);
            assert!(!requests.begin("coder", Restart, true));
            requests.end("coder", last);
            assert!(requests.is_empty());
        }
    }

    /// A stop is offered only for an agent that came up since its start was asked for.
    #[test]
    fn a_stop_is_held_until_its_agent_came_up() {
        for (ran, runs, held) in [
            (false, false, true),
            (false, true, false),
            (true, true, true),
            (true, false, true),
        ] {
            let mut requests = InFlight::default();
            assert!(!requests.of("coder").holds_stop(runs));
            assert!(requests.begin("coder", Start, ran));
            assert_eq!(requests.of("coder").holds_stop(runs), held, "{ran} {runs}");
        }
    }
}
