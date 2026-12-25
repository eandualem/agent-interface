//! What a member of a swarm would get if an agent started one now: the tools
//! that run in its sandbox, its network, its browser, and the folders and
//! repositories it is given.
//!
//! It is read with `GET /api/agents/{name}/swarm-preflight`, from a Core that
//! lists `swarm_preflight_v1`. The read creates nothing, but Core runs each
//! tool in a member's sandbox for it, which takes seconds: it is made only when
//! a person asks for it.
//!
//! What Core could not find out is [`Answer::Unknown`], and so is whatever is
//! missing here or can't be read. It never reads as "no", nor is it left out.
//! [`SwarmPreflight::rows`] puts it in the order and the groups it is shown in.

use std::time::Duration;

use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::{Value, value::RawValue};

use super::{
    Connection, Error,
    access::{Failure, agent_path, or_default, refusal},
};
use crate::{RESPONSE_LIMIT, lenient, lenient_object, lenient_strings};

mod rows;

pub use rows::{Row, Standing, Subject};

/// How long a read waits: Core tries every tool before it answers, for 12
/// seconds at most.
const WAIT: Duration = Duration::from_secs(15);

/// What a member of a swarm would get, as
/// `GET /api/agents/{name}/swarm-preflight` reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SwarmPreflight {
    /// The machine the members would run on.
    #[serde(deserialize_with = "part")]
    pub machine: Machine,
    /// The CLI the tools were tried for, as Core names it: the one a member
    /// gets when the swarm names none, not the agent's own.
    #[serde(deserialize_with = "text")]
    pub runtime: Option<String>,
    /// Whether members can start there.
    #[serde(deserialize_with = "part")]
    pub confinement: Availability,
    /// Whether Development Access can be had there, on or off.
    #[serde(deserialize_with = "part")]
    pub development_access: Availability,
    /// The tools that were tried; none when Core gave no list.
    #[serde(deserialize_with = "list")]
    pub tools: Option<Vec<Tool>>,
    /// The clean browser a member can open.
    #[serde(deserialize_with = "part")]
    pub clean_browser: CleanBrowser,
    /// What a member reaches.
    #[serde(deserialize_with = "part")]
    pub network: Network,
    /// The folders it is to have; none when Core gave no list.
    #[serde(deserialize_with = "list")]
    pub folders: Option<Vec<Folder>>,
    /// The repositories it is to have; none when Core gave no list.
    #[serde(deserialize_with = "list")]
    pub repositories: Option<Vec<Repository>>,
    /// What would give a member more.
    #[serde(deserialize_with = "list")]
    pub turn_on: Option<Vec<TurnOn>>,
}

/// Yes, no, or not known. Core writes some answers as a word and some as true
/// or false; everything else, `null` included, is not known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "Value")]
pub enum Answer {
    /// Yes.
    Yes,
    /// No.
    No,
    /// Not known.
    #[default]
    Unknown,
}

impl From<Value> for Answer {
    fn from(value: Value) -> Self {
        match value {
            Value::Bool(true) => Self::Yes,
            Value::Bool(false) => Self::No,
            Value::String(word) if word == "yes" => Self::Yes,
            Value::String(word) if word == "no" => Self::No,
            _ => Self::Unknown,
        }
    }
}

/// The machine the members would run on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Machine {
    /// Its ID.
    #[serde(deserialize_with = "text")]
    pub id: Option<String>,
    /// Its name for people.
    #[serde(deserialize_with = "text")]
    pub name: Option<String>,
}

/// Whether something can be had on the machine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Availability {
    /// Whether it can.
    pub available: Answer,
    /// Core's reason, if it gives one.
    #[serde(deserialize_with = "text")]
    pub why: Option<String>,
}

/// One tool, tried in a member's sandbox.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Tool {
    /// Its name, as Core knows it.
    #[serde(deserialize_with = "text")]
    pub name: Option<String>,
    /// Its name for people.
    #[serde(deserialize_with = "text")]
    pub label: Option<String>,
    /// Whether it runs there.
    pub runs: Answer,
    /// What it said its version is.
    #[serde(deserialize_with = "text")]
    pub version: Option<String>,
    /// Core's reason, if it gives one.
    #[serde(deserialize_with = "text")]
    pub why: Option<String>,
    /// Whether it would run with Development Access; none where that doesn't
    /// apply, as it runs already or Development Access is on.
    pub with_development_access: Option<Answer>,
}

impl Tool {
    /// What to call it; none when Core's entry has no name that can be read.
    pub fn called(&self) -> Option<&str> {
        self.label.as_deref().or(self.name.as_deref())
    }
}

/// The clean browser a member can open.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct CleanBrowser {
    /// Whether it opens.
    pub opens: Answer,
    /// Core's reason, if it gives one.
    #[serde(deserialize_with = "text")]
    pub why: Option<String>,
    /// Whether it opens pages from local servers.
    pub localhost: Answer,
}

/// What a member reaches.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Network {
    /// Whether it reaches the internet.
    pub internet: Answer,
    /// Which local servers it reaches.
    #[serde(deserialize_with = "or_default")]
    pub localhost: LocalServers,
    /// Core's one reason, if it gives one, for whichever of the two is not a
    /// yes.
    #[serde(deserialize_with = "text")]
    pub why: Option<String>,
}

/// Which local servers a member reaches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalServers {
    /// Those of its machine.
    Machine,
    /// Only those it starts itself.
    Private,
    /// None at all.
    None,
    /// Not known, or a word this version doesn't know.
    #[default]
    Unknown,
}

/// A folder a member is to have.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Folder {
    /// Its path; none when it can't be read.
    #[serde(deserialize_with = "text")]
    pub path: Option<String>,
    /// How much a member may do there, as sent.
    #[serde(deserialize_with = "text")]
    pub access: Option<String>,
    /// Where it has that from, as sent: `swarm`, `swarm_access` or `machine`.
    #[serde(deserialize_with = "text")]
    pub from: Option<String>,
    /// Whether it gets it.
    pub given: Answer,
    /// Core's reason, if it gives one.
    #[serde(deserialize_with = "text")]
    pub why: Option<String>,
}

/// A repository a member is to have.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Repository {
    /// Its owner and name; none when it can't be read.
    #[serde(deserialize_with = "text")]
    pub repo: Option<String>,
    /// How much a member may do there, as sent.
    #[serde(deserialize_with = "text")]
    pub access: Option<String>,
    /// Where it has that from, as sent: `swarm`, `swarm_access` or `machine`.
    #[serde(deserialize_with = "text")]
    pub from: Option<String>,
    /// Whether it gets it.
    pub given: Answer,
    /// Core's reason, if it gives one.
    #[serde(deserialize_with = "text")]
    pub why: Option<String>,
}

/// Something that would give a member more, once it is turned on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct TurnOn {
    /// What to turn on, as sent.
    #[serde(deserialize_with = "text")]
    pub what: Option<String>,
    /// Core's command that does it; none when no single command fits.
    #[serde(deserialize_with = "text")]
    pub command: Option<String>,
    /// The names of the tools that run then.
    #[serde(deserialize_with = "lenient_strings")]
    pub tools: Vec<String>,
}

/// A text; none when it is missing, blank or something else.
fn text<'de, D: Deserializer<'de>>(json: D) -> Result<Option<String>, D::Error> {
    Ok(lenient(json)?.filter(|text: &String| !text.trim().is_empty()))
}

/// An object; one that can't be read says nothing, so all in it is unknown.
fn part<'de, D, T>(json: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    Ok(lenient_object(json)?.unwrap_or_default())
}

/// A list of objects; none when it isn't a list. An entry that can't be read
/// keeps its place, with nothing known of it.
fn list<'de, D, T>(json: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    let entries: Option<Vec<Box<RawValue>>> = lenient(json)?;
    Ok(entries.map(|entries| {
        entries
            .iter()
            .map(|entry| crate::object(entry.get()).unwrap_or_default())
            .collect()
    }))
}

fn decode(body: &[u8]) -> Result<SwarmPreflight, Error> {
    std::str::from_utf8(body)
        .ok()
        .and_then(crate::object)
        .ok_or(Error::Invalid)
}

impl Connection {
    /// Whether the connected Core listed `swarm_preflight_v1`. Set and kept
    /// as [`Self::document_streams_listed`] is.
    pub fn swarm_preflight_listed(&self) -> bool {
        self.answers.said().swarm_preflight_listed
    }

    /// Have Core try what a member would get in a swarm that `agent` starts
    /// now. It takes seconds, and stops waiting, as unavailable, once `live`
    /// is false. A refusal carries Core's reason. Runs on an I/O worker.
    pub fn swarm_preflight(
        &self,
        agent: &str,
        live: &dyn Fn() -> bool,
    ) -> Result<SwarmPreflight, Failure> {
        if !self.swarm_preflight_listed() {
            return Err(Error::Unsupported.into());
        }
        let path = agent_path(agent, "swarm-preflight")?;
        let response = self.read_while(&path, RESPONSE_LIMIT, WAIT, live)?;
        refusal(&response)?;
        Ok(decode(&response.body)?)
    }
}
