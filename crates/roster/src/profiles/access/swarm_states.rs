//! How an agent's Swarm access stands in each of its running swarms, from a
//! Core that lists `swarm_access_live`: there the setting holds for those too,
//! and each takes a change at its members' next start or pause.
//!
//! The agent's own record and the reply to a change carry the list; the agents
//! list never does. What a swarm still has though it was taken away is never
//! forgotten for want of an answer: see [`SwarmStates::after`].
//!
//! Core's names are the ones of the fields and states here, and `swarms` for
//! the list, on [`super::AgentAccess::swarm_states`].
use super::{SwarmAccess, or_default};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

/// The running swarms as last known, and how far that is to be trusted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SwarmStates {
    /// How the list came to be what it is.
    pub known: Known,
    /// The swarms, in Core's order. While the list was not read, or is in
    /// doubt, they are those of an earlier read.
    pub swarms: Vec<SwarmState>,
}

/// How the list of an agent's running swarms is known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Known {
    /// The agent's own record was not read yet, or not since it was chosen.
    #[default]
    NotReadYet,
    /// As the agent's own record or the reply to a change gave it.
    Read,
    /// The last answer had no list that can be read, or there was none.
    InDoubt,
}

/// How one running swarm stands. An entry that can't be read keeps its place,
/// with nothing known of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SwarmState {
    /// Its name; none when it can't be told which swarm this is.
    #[serde(deserialize_with = "text")]
    pub swarm: Option<String>,
    /// How it stands as a whole.
    #[serde(deserialize_with = "or_default")]
    pub state: State,
    /// How many members it has.
    #[serde(deserialize_with = "crate::lenient")]
    pub members: Option<u64>,
    /// How many of them have all that is set, or, while something is
    /// [`State::Ending`], still have any of what was taken away.
    #[serde(deserialize_with = "crate::lenient")]
    pub members_with_it: Option<u64>,
    /// What they still have though it was taken away, in the shape of the
    /// setting; none when Core did not say, or not so that it can be read.
    #[serde(deserialize_with = "crate::lenient_object")]
    pub still_have: Option<Box<SwarmAccess>>,
    /// Core's reason, if it gives one.
    #[serde(deserialize_with = "text")]
    pub reason: Option<String>,
}

/// How a swarm stands, in the order it is shown in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Members still have something that was taken away.
    Ending,
    /// Not known, or a word this version doesn't know.
    #[default]
    Unknown,
    /// Core refused it for this swarm.
    Refused,
    /// Some members lack a part of it.
    Partly,
    /// Some members get it only by their next start.
    Waiting,
    /// Every member has it.
    HasIt,
}

/// A text; none when it is missing, blank or something else.
fn text<'de, D: Deserializer<'de>>(json: D) -> Result<Option<String>, D::Error> {
    Ok(crate::lenient(json)?.filter(|text: &String| !text.trim().is_empty()))
}

/// The list as a record carries it. One that is missing or no list was not
/// read, which [`SwarmStates::after`] judges.
pub(super) fn read<'de, D: Deserializer<'de>>(json: D) -> Result<SwarmStates, D::Error> {
    let entries: Option<Vec<Box<RawValue>>> = crate::lenient(json)?;
    Ok(
        entries.map_or_else(SwarmStates::default, |entries| SwarmStates {
            known: Known::Read,
            swarms: entries.iter().map(|sent| entry(sent.get())).collect(),
        }),
    )
}

/// One entry of the list. Without the swarm it is of, it makes nothing known,
/// unless something is still there.
fn entry(sent: &str) -> SwarmState {
    let mut swarm: SwarmState = crate::object(sent).unwrap_or_default();
    if swarm.swarm.is_none() && swarm.state != State::Ending {
        swarm.state = State::Unknown;
    }
    swarm
}

impl SwarmStates {
    /// What is known once the agent's own record, or the reply to a change,
    /// gave `read`: the default where it had no list, or where none came.
    ///
    /// A swarm that still had something taken away goes on doing so until
    /// something certain is read of it: another state it is in, or a whole list
    /// that doesn't name it. Without a list, nothing else is known of a swarm.
    pub fn after(self, read: Self) -> Self {
        let last = self.swarms;
        if read.known != Known::Read {
            let doubted = |swarm: SwarmState| match swarm.state {
                State::Ending => swarm,
                _ => SwarmState {
                    swarm: swarm.swarm,
                    ..SwarmState::default()
                },
            };
            return Self {
                known: Known::InDoubt,
                swarms: last.into_iter().map(doubted).collect(),
            };
        }
        let mut swarms = read.swarms;
        let whole = swarms.iter().all(|now| now.swarm.is_some());
        for ending in last.into_iter().filter(|last| last.state == State::Ending) {
            let now = swarms.iter_mut().find(|now| now.swarm == ending.swarm);
            match now {
                Some(now) if now.state == State::Unknown => {
                    let reason = now.reason.take().or(ending.reason);
                    *now = SwarmState { reason, ..ending };
                }
                Some(_) => {}
                None if whole => {}
                None => swarms.push(ending),
            }
        }
        Self {
            known: Known::Read,
            swarms,
        }
    }
}
