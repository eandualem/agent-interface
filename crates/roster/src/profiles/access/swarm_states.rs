//! How an agent's Swarm access stands in each of its running swarms, from a
//! Core that lists `swarm_access_running_v1`: there the setting counts for
//! those too, and each member takes a change at its next pause or start.
//!
//! The list is `swarms` in the record's `swarm_access`, in the agent's own
//! record and in the reply to every change. The agents list never has it. What
//! a swarm still has though it was taken away is not forgotten for want of an
//! answer: see [`SwarmStates::after`].
use super::{SwarmGrant, or_default};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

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
    /// How many members it has, its coordinator included.
    #[serde(deserialize_with = "crate::lenient")]
    pub members: Option<u64>,
    /// How many of them surely have all that the setting gives now.
    #[serde(deserialize_with = "crate::lenient")]
    pub members_with_access: Option<u64>,
    /// What is still there although the setting doesn't give it: while
    /// something is [`State::Ending`], and where Core can tell while it is
    /// [`State::Unknown`]. None when it can't be read either.
    #[serde(deserialize_with = "crate::lenient_object")]
    pub still_has: Option<Box<StillHas>>,
    /// Whether its members hold access of their own from before the setting
    /// counted for running swarms, which the setting never takes away.
    #[serde(deserialize_with = "or_default")]
    pub older_copies: bool,
    /// Whether saving the setting again, unchanged, would give this swarm more
    /// than it has now. Only what was just read says so.
    #[serde(deserialize_with = "or_default")]
    pub save_again: bool,
    /// Core's reason, for a person.
    #[serde(deserialize_with = "text")]
    pub reason: Option<String>,
}

impl SwarmState {
    /// Whether its members have, or may have, what the setting doesn't give.
    /// That outlives every answer that says nothing certain of the swarm.
    pub fn may_still_have(&self) -> bool {
        matches!(self.state, State::Ending | State::Unknown)
    }
}

/// What members of a swarm still have, in the shape of the setting.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct StillHas {
    /// Whether that is the installed tools.
    pub development_access: bool,
    /// The folders and repositories.
    pub grants: Vec<SwarmGrant>,
    /// How many members have any of it.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub members: Option<u64>,
}

/// How a swarm stands, in the order it is shown in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Members still have something that the setting no longer gives, until
    /// their next pause.
    Ending,
    /// It can't be said that nothing more is there. So is a word this version
    /// doesn't know.
    #[default]
    Unknown,
    /// The members have none of it, and it doesn't come by itself.
    Refused,
    /// They have a part of it, and the rest doesn't come by itself.
    Partly,
    /// Some members get the rest at their next pause or start.
    Waiting,
    /// Every member has all of it, and nothing more is there.
    HasIt,
}

/// A text; none when it is missing, blank or something else.
fn text<'de, D: Deserializer<'de>>(json: D) -> Result<Option<String>, D::Error> {
    Ok(crate::lenient(json)?.filter(|text: &String| !text.trim().is_empty()))
}

/// The list in `setting`, a record's `swarm_access` as sent. It is read apart
/// from the switch and the grants, so that neither costs the other when it
/// can't be read. One that is missing or no list was not read, which
/// [`SwarmStates::after`] judges.
pub(super) fn read(setting: &Value) -> SwarmStates {
    match setting["swarms"].as_array() {
        None => SwarmStates::default(),
        Some(entries) => SwarmStates {
            known: Known::Read,
            swarms: entries.iter().map(entry).collect(),
        },
    }
}

/// One entry of the list. Without the swarm it is of, it makes nothing known,
/// unless something is still there.
fn entry(sent: &Value) -> SwarmState {
    let sent = sent.is_object().then(|| sent.clone());
    let mut swarm: SwarmState = sent
        .and_then(|sent| serde_json::from_value(sent).ok())
        .unwrap_or_default();
    if swarm.swarm.is_none() && swarm.state != State::Ending {
        swarm.state = State::Unknown;
    }
    swarm
}

impl SwarmStates {
    /// What is known once the agent's own record, or the reply to a change,
    /// gave `read`: the default where it had no list, or where none came.
    ///
    /// What was read counts as it is. Where it leaves unknown what a swarm
    /// still has, what was known of that is carried on, though not how many
    /// have it. A swarm that has or may have something goes only from a list
    /// that names every swarm it speaks of. Without a list, no other swarm is
    /// known to be well, only whether it has older copies.
    pub fn after(self, read: Self) -> Self {
        let last = self.swarms.into_iter().map(|last| SwarmState {
            save_again: false,
            ..last
        });
        if read.known != Known::Read {
            let doubted = |last: SwarmState| {
                if last.may_still_have() {
                    return last;
                }
                SwarmState {
                    swarm: last.swarm,
                    older_copies: last.older_copies,
                    ..SwarmState::default()
                }
            };
            return Self {
                known: Known::InDoubt,
                swarms: last.map(doubted).collect(),
            };
        }
        let mut swarms = read.swarms;
        let whole = swarms.iter().all(|now| now.swarm.is_some());
        for last in last {
            let now = swarms.iter_mut().find(|now| now.swarm == last.swarm);
            match now {
                // It isn't told that it is the same swarm.
                Some(now) if last.swarm.is_none() => {
                    if last.state == State::Ending && now.state == State::Unknown {
                        *now = last;
                    }
                }
                Some(now) => {
                    if now.state == State::Unknown && now.still_has.is_none() {
                        now.still_has = last.still_has;
                        if let Some(still) = &mut now.still_has {
                            still.members = None;
                        }
                    }
                }
                None if last.may_still_have() && !whole => swarms.push(last),
                None => {}
            }
        }
        Self {
            known: Known::Read,
            swarms,
        }
    }
}
