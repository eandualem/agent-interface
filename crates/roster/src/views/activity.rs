//! Activity: the states Core observed for each agent over a span of time,
//! and what each agent ran in it: swarms, reviews, brokered commands and
//! signed-in browsers it held.
//!
//! State history is the view's subject; what agents ran is an addition, read
//! part by part, so a part that cannot be read says so and leaves the rest.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::value::RawValue;

use super::{
    Api, Member, Team, UNAVAILABLE, VIEW_LIMIT, document, encode, epoch_seconds, iso, items, now,
};
use crate::valid_agent;

/// How far back Activity looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    /// The last hour.
    Hour,
    /// The last 24 hours, in which a viewer's today begins.
    Day,
    /// The last seven days.
    Week,
}

impl Span {
    /// Where the span starts when it ends at `now`, in seconds since the
    /// Unix epoch.
    pub fn start(self, now: u64) -> u64 {
        match self {
            Self::Hour => now.saturating_sub(3_600),
            Self::Day => now.saturating_sub(86_400),
            Self::Week => now.saturating_sub(7 * 86_400),
        }
    }

    /// The most pages of state history one whole read follows.
    fn pages(self) -> usize {
        match self {
            Self::Hour => 4,
            Self::Day => 16,
            Self::Week => 96,
        }
    }
}

/// Each agent's state now, the state changes Core observed over a span, and
/// what the agents ran in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Activity {
    /// The configured agents with their current states.
    pub members: Vec<Member>,
    /// The state changes Core observed.
    pub history: History,
    /// What the agents ran.
    pub ran: Ran,
}

/// The state history an activity read found.
#[derive(Clone, Debug, PartialEq)]
pub enum History {
    /// It could not be read this time.
    Failed(&'static str),
    /// Observations, oldest first, read from up to `HISTORY_LOOKBACK`
    /// before the span so a state that began then is drawn from the span's
    /// start, and each agent's newest one from before that, once known, so
    /// one that began earlier is too. `complete` is false when the page
    /// limit stopped the read before its oldest observation, or an agent's
    /// earlier one could not be read, so earlier states may be missing.
    Observed {
        /// The observations, oldest first.
        changes: Vec<Change>,
        /// Whether the read reached the oldest observation it asked for.
        complete: bool,
        /// The agents whose observation from before the span was asked for.
        asked: Vec<String>,
    },
}

impl Default for History {
    fn default() -> Self {
        Self::Observed {
            changes: Vec::new(),
            complete: true,
            asked: Vec::new(),
        }
    }
}

/// A state Core observed for an agent. `at` is when it was observed, not
/// the exact moment it changed; changes between observations can be missed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Change {
    /// Core's order of observations: a later one has a larger id.
    pub id: i64,
    /// Agent name.
    pub agent: String,
    /// Its state, as Core reports it.
    pub state: String,
    /// Why it is waiting or blocked, when reported.
    pub reason: Option<String>,
    /// When it was observed, in seconds since the Unix epoch.
    pub at: Option<f64>,
}

impl Change {
    /// One page of state history: its changes, whether more exist, and the
    /// cursor for the next page.
    fn page(body: &[u8]) -> Result<(Vec<Self>, bool, Option<i64>), &'static str> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Raw {
            id: i64,
            agent: String,
            state: String,
            reason: Option<String>,
            at: String,
        }
        let document = document(body)?;
        let changes = items::<Raw>(&document)?
            .into_iter()
            .filter(|raw| valid_agent(&raw.agent))
            .map(|raw| Self {
                id: raw.id,
                at: epoch_seconds(&raw.at),
                agent: raw.agent,
                state: raw.state,
                reason: raw.reason,
            })
            .collect();
        let more = document.get("has_more").map(|raw| raw.get()) == Some("true");
        let next = document
            .get("next_before_id")
            .and_then(|raw| serde_json::from_str(raw.get()).ok());
        Ok((changes, more, next))
    }
}

/// How far before the span history is read, so a state that began earlier
/// is drawn from the span's start.
const HISTORY_LOOKBACK: u64 = 6 * 3_600;

/// The most pages a read of only the observations after a known one
/// follows before the history is read whole instead.
const TAIL_PAGES: usize = 4;

/// State changes observed since `since`, newest page first, following
/// Core's cursor for at most `pages` pages and stopping when the read is no
/// longer wanted. The flag says whether the oldest one asked for was reached.
fn changes_since(
    api: &Api<'_>,
    since: u64,
    pages: usize,
) -> Result<(Vec<Change>, bool), &'static str> {
    let mut changes = Vec::new();
    let mut before: Option<i64> = None;
    for _ in 0..pages {
        if !api.live() {
            break;
        }
        let cursor = before
            .map(|id| format!("&before_id={id}"))
            .unwrap_or_default();
        let path = format!("/api/agents/states?since={}&limit=500{cursor}", iso(since));
        let body = api.fetch(&path, VIEW_LIMIT).map_err(|_| UNAVAILABLE)?;
        let (page, more, next) = Change::page(&body)?;
        changes.extend(page);
        before = next;
        if !more || before.is_none() {
            return Ok((changes, true));
        }
    }
    Ok((changes, false))
}

/// `known`, a complete history, with the observations of `tail` that came
/// after it, and of what is older than `since` only each agent's newest:
/// the state it was in from then.
fn extended(known: &[Change], tail: Vec<Change>, since: u64) -> Vec<Change> {
    let since = since as f64;
    let newest = known.iter().map(|change| change.id).max();
    let mut before: HashMap<&str, i64> = HashMap::new();
    for change in known {
        if change.at.is_some_and(|at| at < since) {
            before.insert(change.agent.as_str(), change.id);
        }
    }
    let mut changes: Vec<Change> = known
        .iter()
        .filter(|change| {
            change.at.is_some_and(|at| at >= since)
                || before.get(change.agent.as_str()) == Some(&change.id)
        })
        .cloned()
        .collect();
    changes.extend(
        tail.into_iter()
            .filter(|change| newest.is_none_or(|newest| change.id > newest)),
    );
    oldest_first(&mut changes);
    changes
}

/// State changes observed since `since`, oldest first. A complete history
/// from the last read is kept and only what came after it is read.
fn history(api: &Api<'_>, since: u64, pages: usize, known: Option<&History>) -> History {
    if let Some(History::Observed {
        changes: known,
        complete: true,
        asked,
    }) = known
        && let Some(newest) = known.iter().filter_map(|change| change.at).reduce(f64::max)
    {
        match changes_since(api, (newest as u64).max(since), TAIL_PAGES) {
            Ok((tail, true)) => {
                return History::Observed {
                    changes: extended(known, tail, since),
                    complete: true,
                    asked: asked.clone(),
                };
            }
            // More came since than a few pages hold: read it whole.
            Ok((_, false)) => {}
            Err(error) => return History::Failed(error),
        }
    }
    match changes_since(api, since, pages) {
        Ok((mut changes, complete)) => {
            oldest_first(&mut changes);
            History::Observed {
                changes,
                complete,
                asked: Vec::new(),
            }
        }
        Err(error) => History::Failed(error),
    }
}

/// Add, for each agent of `members` whose state when the span began at
/// `span` a complete `history` cannot tell, Core's newest observation of it
/// from before: an agent observed only in the span, or not at all while it
/// works or waits on its person. Core records a state only when it changes,
/// so only this says what the agent was doing then, and since when. Each is
/// asked once: what is found stays in the history. The agents of a swarm
/// of `swarms` that began in the span are not asked: their lines start when
/// it began.
fn predecessors(
    api: &Api<'_>,
    members: &[Member],
    swarms: &Part<SwarmRun>,
    span: u64,
    history: &mut History,
) {
    let History::Observed {
        changes,
        complete,
        asked,
    } = history
    else {
        return;
    };
    if !*complete {
        return;
    }
    let (span, since) = (span as f64, span.saturating_sub(HISTORY_LOOKBACK) as f64);
    let mut found = Vec::new();
    for member in members {
        let own: Vec<&Change> = changes
            .iter()
            .filter(|change| change.agent == member.name)
            .collect();
        let active = matches!(
            member.state.as_str(),
            "busy" | "starting" | "waiting_for_human" | "blocked"
        );
        let crew = swarms.as_ref().is_ok_and(|swarms| {
            swarms.iter().any(|swarm| {
                swarm.began >= span && swarm.members.iter().any(|it| it.name == member.name)
            })
        });
        if crew
            || asked.contains(&member.name)
            || (own.is_empty() && !active)
            || own
                .iter()
                .any(|change| change.at.is_some_and(|at| at < span))
        {
            continue;
        }
        if !api.live() {
            return;
        }
        let before = own
            .first()
            .map(|change| format!("&before_id={}", change.id))
            .unwrap_or_default();
        let path = format!(
            "/api/agents/states?since={}&agent={}&limit=1{before}",
            iso(0),
            encode(&member.name)
        );
        match api
            .fetch(&path, VIEW_LIMIT)
            .map_err(|_| UNAVAILABLE)
            .and_then(|body| Change::page(&body))
        {
            Ok((newest, ..)) => {
                // Observed after the history was read: the next read brings
                // it, and this is asked again.
                if newest
                    .iter()
                    .any(|change| change.at.is_some_and(|at| at >= since))
                {
                    continue;
                }
                found.extend(newest.into_iter().filter(|change| change.at.is_some()));
                asked.push(member.name.clone());
            }
            // What the agent was doing is unknown: the history is partial,
            // and read whole next time.
            Err(_) => {
                *complete = false;
                break;
            }
        }
    }
    if !found.is_empty() {
        changes.extend(found);
        oldest_first(changes);
    }
}

/// Oldest first; of observations at one time, the later one last.
fn oldest_first(changes: &mut [Change]) {
    changes.sort_by(|a, b| {
        a.at.unwrap_or(0.0)
            .total_cmp(&b.at.unwrap_or(0.0))
            .then(a.id.cmp(&b.id))
    });
}

/// One kind of thing agents ran over the span, or why it could not be read.
pub type Part<T> = Result<Vec<T>, &'static str>;

/// What the agents ran over the span, each kind newest first.
#[derive(Clone, Debug, PartialEq)]
pub struct Ran {
    /// The swarms agents started.
    pub swarms: Part<SwarmRun>,
    /// The reviews agents asked for.
    pub reviews: Part<ReviewRun>,
    /// The brokered commands run for agents.
    pub commands: Part<CommandRun>,
    /// The signed-in browsers agents held.
    pub holds: Part<Hold>,
}

impl Default for Ran {
    fn default() -> Self {
        Self {
            swarms: Ok(Vec::new()),
            reviews: Ok(Vec::new()),
            commands: Ok(Vec::new()),
            holds: Ok(Vec::new()),
        }
    }
}

/// A swarm an agent started.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SwarmRun {
    /// Its name.
    pub name: String,
    /// The agent that started it.
    pub initiator: String,
    /// When it was created, in seconds since the Unix epoch.
    pub began: f64,
    /// When it ended; none while it runs.
    pub ended: Option<f64>,
    /// Its members. Core keeps them only while it runs.
    pub members: Vec<SwarmMember>,
}

/// A member of a running swarm.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SwarmMember {
    /// Its agent name.
    pub name: String,
    /// Its role in the swarm, such as `coder`.
    pub role: String,
    /// The CLI it runs in.
    pub runtime: String,
    /// Its model, when one is chosen.
    #[serde(deserialize_with = "crate::lenient")]
    pub model: Option<String>,
}

/// A review an agent asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReviewRun {
    /// The registration of the agent that asked for it, which a change of its
    /// name leaves as it is.
    pub requester_id: String,
    /// The reviewer's CLI.
    pub runtime: String,
    /// The reviewer's model; none for the CLI's default.
    pub model: Option<String>,
    /// Where it stands, as Core reports it, such as `completed` or `failed`.
    pub state: String,
    /// Its verdict, `approve` or `request_changes`, if it gave one.
    pub verdict: Option<String>,
    /// Whether its answer could not be read, which leaves its verdict unsaid.
    pub captured: bool,
    /// When it began, or was asked for while it waits, in seconds since
    /// the Unix epoch.
    pub began: f64,
    /// When it ended; none while it waits or runs.
    pub ended: Option<f64>,
}

/// A brokered command run for an agent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CommandRun {
    /// The agent it ran for.
    pub agent: String,
    /// The program's file name.
    pub program: String,
    /// Its arguments.
    pub argv: Vec<String>,
    /// How it ended, as far as Core says.
    pub outcome: Outcome,
    /// When it began, in seconds since the Unix epoch.
    pub began: f64,
    /// When it ended; none while it runs.
    pub ended: Option<f64>,
}

/// How a brokered command ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Outcome {
    /// It still runs, or Core does not say how it ended.
    #[default]
    Unknown,
    /// It exited with code 0.
    Passed,
    /// A non-zero exit, or the time limit.
    Failed,
    /// It was cancelled.
    Stopped,
}

/// A stretch for which an agent held a signed-in browser.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hold {
    /// The agent that held it.
    pub agent: String,
    /// The browser's name.
    pub browser: String,
    /// When the hold began, in seconds since the Unix epoch.
    pub began: f64,
    /// When it ended; none while it is held.
    pub ended: Option<f64>,
}

/// Whether a stretch that ended at `ended` reaches into the time from `since`.
fn within(ended: Option<f64>, since: f64) -> bool {
    ended.is_none_or(|ended| ended >= since)
}

/// A time field as Core sends it, read leniently.
fn time(raw: &Option<Box<RawValue>>) -> Option<f64> {
    raw.as_ref()
        .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok())
        .and_then(|text| epoch_seconds(&text))
}

/// The swarms of `body`, the reply to `GET /api/swarms`, that agents
/// started and that ran at or after `since`.
fn swarms(body: &[u8], since: f64) -> Part<SwarmRun> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Raw {
        name: String,
        #[serde(deserialize_with = "crate::lenient_string")]
        initiator: String,
        status: String,
        created_at: Option<Box<RawValue>>,
        completed_at: Option<Box<RawValue>>,
        members: Vec<Box<RawValue>>,
    }
    let mut swarms: Vec<SwarmRun> = items::<Raw>(&document(body)?)?
        .into_iter()
        .filter_map(|raw| {
            let began = time(&raw.created_at)?;
            // An ended swarm without its end cannot be placed.
            let ended = match raw.status.as_str() {
                "active" => None,
                _ => Some(time(&raw.completed_at)?),
            };
            (valid_agent(&raw.initiator) && !raw.name.is_empty() && within(ended, since)).then(
                || SwarmRun {
                    name: raw.name,
                    initiator: raw.initiator,
                    began,
                    ended,
                    members: raw
                        .members
                        .iter()
                        .filter_map(|member| serde_json::from_str::<SwarmMember>(member.get()).ok())
                        .filter(|member| valid_agent(&member.name))
                        .collect(),
                },
            )
        })
        .collect();
    swarms.sort_by(|a, b| b.began.total_cmp(&a.began));
    Ok(swarms)
}

/// The most pages of one list a read follows back to the span's start.
const RAN_PAGES: usize = 3;

/// What a page of a newest-first list held: the items kept, when the oldest
/// thing on it began, kept or not, and the next cursor.
type Page<T, C> = (Vec<T>, Option<f64>, Option<C>);

/// The earlier of `oldest` and `began`.
fn older(oldest: &mut Option<f64>, began: Option<f64>) {
    *oldest = match (*oldest, began) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
}

/// Follow a newest-first list back to `since`: `page` reads the page at a
/// cursor. A page that places nothing in time says nothing about how far
/// back the list has come, so the next is read. A list Core does not serve
/// reads as empty.
fn paged<T, C>(
    api: &Api<'_>,
    since: f64,
    path: impl Fn(Option<&C>) -> String,
    page: impl Fn(&[u8]) -> Result<Page<T, C>, &'static str>,
) -> Part<T> {
    let mut all = Vec::new();
    let mut cursor: Option<C> = None;
    for _ in 0..RAN_PAGES {
        let body = match api.fetch(&path(cursor.as_ref()), VIEW_LIMIT) {
            Ok(body) => body,
            Err(Some(404)) if cursor.is_none() => return Ok(all),
            Err(_) => return Err(UNAVAILABLE),
        };
        let (items, oldest, next) = page(&body)?;
        all.extend(items);
        cursor = next;
        // Older pages hold only what began before the oldest thing here.
        if cursor.is_none() || oldest.is_some_and(|oldest| oldest < since) {
            break;
        }
    }
    Ok(all)
}

/// A page's `next_before` cursor, when it has one.
fn next_before<C: serde::de::DeserializeOwned>(document: &super::Document<'_>) -> Option<C> {
    document
        .get("next_before")
        .and_then(|raw| serde_json::from_str(raw.get()).ok())
}

fn reviews(api: &Api<'_>, since: f64) -> Part<ReviewRun> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Requester {
        agent_id: Option<String>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Raw {
        #[serde(deserialize_with = "crate::lenient_object")]
        requester: Option<Requester>,
        runtime: String,
        #[serde(deserialize_with = "crate::lenient")]
        model: Option<String>,
        state: String,
        #[serde(deserialize_with = "crate::lenient")]
        verdict: Option<String>,
        captured: bool,
        requested_at: Option<Box<RawValue>>,
        started_at: Option<Box<RawValue>>,
        finished_at: Option<Box<RawValue>>,
    }
    let page = |body: &[u8]| {
        let document = document(body)?;
        let mut oldest = None;
        let reviews = items::<Raw>(&document)?
            .into_iter()
            .filter_map(|raw| {
                let began = time(&raw.started_at).or_else(|| time(&raw.requested_at));
                older(&mut oldest, began);
                // The owner's own reviews belong to no agent's line.
                let requester_id = raw.requester?.agent_id?;
                let began = began?;
                let ended = match raw.state.as_str() {
                    "queued" | "running" => None,
                    _ => Some(time(&raw.finished_at).unwrap_or(began)),
                };
                Some(ReviewRun {
                    requester_id,
                    runtime: raw.runtime,
                    model: raw.model,
                    state: raw.state,
                    verdict: raw.verdict,
                    captured: raw.captured,
                    began,
                    ended,
                })
            })
            .collect();
        Ok((reviews, oldest, next_before::<String>(&document)))
    };
    let mut reviews = paged(
        api,
        since,
        |before| match before {
            Some(before) => format!("/api/reviews?limit=100&before={}", encode(before)),
            None => "/api/reviews?limit=100".to_owned(),
        },
        page,
    )?;
    reviews.retain(|review| within(review.ended, since));
    Ok(reviews)
}

fn commands(api: &Api<'_>, since: f64) -> Part<CommandRun> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Raw {
        agent: String,
        executable_realpath: String,
        #[serde(deserialize_with = "crate::lenient_strings")]
        argv: Vec<String>,
        state: String,
        #[serde(deserialize_with = "crate::lenient")]
        exit_code: Option<i64>,
        started_at: Option<Box<RawValue>>,
        ended_at: Option<Box<RawValue>>,
    }
    let page = |body: &[u8]| {
        let document = document(body)?;
        let mut oldest = None;
        let commands = items::<Raw>(&document)?
            .into_iter()
            .filter_map(|raw| {
                // A command that never started ran at no time.
                let began = time(&raw.started_at)?;
                older(&mut oldest, Some(began));
                let ended = match raw.state.as_str() {
                    "running" => None,
                    _ => Some(time(&raw.ended_at).unwrap_or(began)),
                };
                let program = raw
                    .executable_realpath
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                (valid_agent(&raw.agent) && !program.is_empty()).then_some(CommandRun {
                    agent: raw.agent,
                    program,
                    argv: raw.argv,
                    outcome: match (raw.state.as_str(), raw.exit_code) {
                        ("exited", Some(0)) => Outcome::Passed,
                        ("exited", Some(_)) | ("timed_out", _) => Outcome::Failed,
                        ("cancelled", _) => Outcome::Stopped,
                        _ => Outcome::Unknown,
                    },
                    began,
                    ended,
                })
            })
            .collect();
        Ok((commands, oldest, next_before::<String>(&document)))
    };
    let mut commands = paged(
        api,
        since,
        |before| match before {
            Some(before) => format!("/api/command-runs?limit=200&before={}", encode(before)),
            None => "/api/command-runs?limit=200".to_owned(),
        },
        page,
    )?;
    commands.retain(|command| within(command.ended, since));
    Ok(commands)
}

/// The most browsers whose holds one read follows.
const BROWSERS: usize = 32;

fn holds(api: &Api<'_>, since: f64) -> Part<Hold> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Browser {
        id: String,
        name: String,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Session {
        #[serde(deserialize_with = "crate::lenient")]
        agent: Option<String>,
        started_at: Option<Box<RawValue>>,
        ended_at: Option<Box<RawValue>>,
    }
    let browsers = match api.fetch("/api/browsers", VIEW_LIMIT) {
        Ok(body) => items::<Browser>(&document(&body)?)?,
        Err(Some(404)) => return Ok(Vec::new()),
        Err(_) => return Err(UNAVAILABLE),
    };
    let mut holds = Vec::new();
    for browser in browsers
        .into_iter()
        .filter(|browser| !browser.id.is_empty())
        .take(BROWSERS)
    {
        let page = |body: &[u8]| {
            let document = document(body)?;
            let sessions: Vec<(Option<String>, f64, Option<f64>)> = items::<Session>(&document)?
                .into_iter()
                .filter_map(|session| {
                    Some((
                        session.agent,
                        time(&session.started_at)?,
                        time(&session.ended_at),
                    ))
                })
                .collect();
            let oldest = sessions.iter().map(|session| session.1).reduce(f64::min);
            Ok((sessions, oldest, next_before::<i64>(&document)))
        };
        let sessions = paged(
            api,
            since,
            |before| {
                let path = format!("/api/browsers/{}/sessions?limit=100", encode(&browser.id));
                match before {
                    Some(before) => format!("{path}&before={before}"),
                    None => path,
                }
            },
            page,
        )?;
        holds.extend(sessions.into_iter().filter_map(|(agent, began, ended)| {
            // The owner's own use belongs to no agent's line.
            let agent = agent.filter(|agent| valid_agent(agent))?;
            within(ended, since).then(|| Hold {
                agent,
                browser: browser.name.clone(),
                began,
                ended,
            })
        }));
    }
    holds.sort_by(|a, b| b.began.total_cmp(&a.began));
    Ok(holds)
}

impl Ran {
    fn read(api: &Api<'_>, since: f64) -> Self {
        Self {
            swarms: api
                .fetch("/api/swarms", VIEW_LIMIT)
                .map_err(|_| UNAVAILABLE)
                .and_then(|body| swarms(&body, since)),
            reviews: reviews(api, since),
            commands: commands(api, since),
            holds: holds(api, since),
        }
    }
}

/// Read Activity over `span`, adding to the state history `known` holds
/// when it was read for the same span.
pub(super) fn read(
    api: &Api<'_>,
    span: Span,
    known: Option<&Activity>,
) -> Result<Activity, &'static str> {
    let since = span.start(now());
    // A history that cannot be read leaves the rest: the view still shows
    // the agents and what they ran, and says why.
    let mut history = history(
        api,
        since.saturating_sub(HISTORY_LOOKBACK),
        span.pages(),
        known.map(|known| &known.history),
    );
    if !api.live() {
        return Err(UNAVAILABLE);
    }
    let members = Team::members(&api.get("/api/agents")?)?;
    let ran = Ran::read(api, since as f64);
    predecessors(api, &members, &ran.swarms, since, &mut history);
    if !api.live() {
        return Err(UNAVAILABLE);
    }
    Ok(Activity {
        members,
        history,
        ran,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(id: i64, at: f64) -> Change {
        Change {
            id,
            agent: "worker".into(),
            state: "busy".into(),
            reason: None,
            at: Some(at),
        }
    }

    /// The agent name and time of each observation of a complete history.
    fn observed(activity: &Activity) -> Vec<(String, Option<f64>)> {
        let History::Observed {
            changes, complete, ..
        } = &activity.history
        else {
            panic!("the history was read");
        };
        assert!(complete);
        changes
            .iter()
            .map(|change| (change.agent.clone(), change.at))
            .collect()
    }

    #[test]
    fn a_state_held_since_before_the_history_is_asked_for_once_and_kept() {
        use crate::{transport::tests::served_connection, views::tests::serve_requests};
        use serde_json::json;

        let now = now();
        let ago = |seconds: u64| iso(now - seconds);
        let agent = |name: &str, state: &str| json!({"name": name, "state": state});
        let states = |id: i64, agent: &str, state: &str, at: String| {
            json!({"items": [{"id": id, "agent": agent, "state": state, "at": at}],
                   "has_more": false})
        };
        let agents = |waits: &str| {
            json!({"items": [
                agent("seen", "busy"),
                agent("waits", waits),
                agent("quiet", "idle"),
                agent("gone", "offline"),
            ]})
        };
        let ok = |value: serde_json::Value| (200, value.to_string());
        let none = || ok(json!({"items": []}));
        let day = 86_400;
        let (_dir, connection, listener) = served_connection();
        let (again, last) = (listener.try_clone().unwrap(), listener.try_clone().unwrap());
        let server = serve_requests(
            listener,
            vec![
                ok(states(9, "seen", "busy", ago(60))),
                ok(agents("waiting_for_human")),
                none(),
                none(),
                none(),
                none(),
                none(),
                ok(states(3, "waits", "waiting_for_human", ago(3 * day))),
            ],
        );
        let live = || true;
        let api = Api::new(&connection, &live);
        let first = read(&api, Span::Day, None).unwrap();
        let requests = server.join().unwrap();

        // Asked of the agents whose state when the span began is unknown.
        let asked = |name: &str, before: &str| {
            format!(
                "GET /api/agents/states?since=1970-01-01T00:00:00Z&agent={name}&limit=1{before} \
                 HTTP/1.1"
            )
        };
        assert_eq!(requests[6].0, asked("seen", "&before_id=9"));
        assert_eq!(requests[7].0, asked("waits", ""));
        let waited = ("waits".to_owned(), Some((now - 3 * day) as f64));
        let seen = ("seen".to_owned(), Some((now - 60) as f64));
        assert_eq!(observed(&first), [waited.clone(), seen.clone()]);

        // Read again while it still waits, and once it no longer does: what
        // was read stands, unasked, and still says since when it waited.
        let server = serve_requests(
            again,
            vec![
                none(),
                ok(agents("waiting_for_human")),
                none(),
                none(),
                none(),
                none(),
            ],
        );
        let second = read(&api, Span::Day, Some(&first)).unwrap();
        let mut requests = server.join().unwrap();
        assert_eq!(observed(&second), [waited.clone(), seen.clone()]);
        let server = serve_requests(
            last,
            vec![
                ok(states(10, "waits", "idle", ago(5))),
                ok(agents("idle")),
                none(),
                none(),
                none(),
                none(),
            ],
        );
        let third = read(&api, Span::Day, Some(&second)).unwrap();
        requests.extend(server.join().unwrap());
        assert!(
            requests.iter().all(|(line, ..)| !line.contains("agent=")),
            "{requests:?}"
        );
        let answered = ("waits".to_owned(), Some((now - 5) as f64));
        assert_eq!(observed(&third), [waited, seen, answered]);
    }

    #[test]
    fn an_observation_newer_than_the_history_waits_for_the_next_read() {
        use crate::{transport::tests::served_connection, views::tests::serve_requests};
        use serde_json::json;

        let now = now();
        let ago = |seconds: u64| iso(now - seconds);
        let states = |id: i64, agent: &str, at: String| {
            json!({"items": [{"id": id, "agent": agent, "state": "busy", "at": at}],
                   "has_more": false})
        };
        let agents = json!({"items": [{"name": "seen", "state": "busy"},
                                      {"name": "late", "state": "busy"}]});
        let ok = |value: serde_json::Value| (200, value.to_string());
        let none = || ok(json!({"items": []}));
        let (_dir, connection, listener) = served_connection();
        let again = listener.try_clone().unwrap();
        // `late` began work between the reads of the history and the agents.
        let server = serve_requests(
            listener,
            vec![
                ok(states(4, "seen", ago(100))),
                ok(agents.clone()),
                none(),
                none(),
                none(),
                none(),
                none(),
                ok(states(5, "late", ago(10))),
            ],
        );
        let live = || true;
        let api = Api::new(&connection, &live);
        let first = read(&api, Span::Hour, None).unwrap();
        server.join().unwrap();
        let seen = ("seen".to_owned(), Some((now - 100) as f64));
        assert_eq!(observed(&first), std::slice::from_ref(&seen));

        // The next read follows on from the history, so it brings `late`'s
        // observation, and asks for the one before it.
        let server = serve_requests(
            again,
            vec![
                ok(states(5, "late", ago(10))),
                ok(agents),
                none(),
                none(),
                none(),
                none(),
                none(),
            ],
        );
        let second = read(&api, Span::Hour, Some(&first)).unwrap();
        let requests = server.join().unwrap();
        assert_eq!(
            requests[0].0,
            format!(
                "GET /api/agents/states?since={}&limit=500 HTTP/1.1",
                ago(100)
            )
        );
        assert_eq!(
            requests[6].0,
            "GET /api/agents/states?since=1970-01-01T00:00:00Z&agent=late&limit=1&before_id=5 \
             HTTP/1.1"
        );
        let late = ("late".to_owned(), Some((now - 10) as f64));
        assert_eq!(observed(&second), [seen, late]);
    }

    #[test]
    fn only_the_agents_of_a_swarm_begun_in_the_span_are_not_asked() {
        use crate::{transport::tests::served_connection, views::tests::serve_requests};
        use serde_json::json;

        let now = now();
        let ago = |seconds: u64| iso(now - seconds);
        let hour = 3_600;
        let crew = |name: &str| json!({"name": name, "state": "busy", "role": "swarm_member"});
        let swarm = |name: &str, began: String, member: &str| {
            json!({"name": name, "initiator": "lead", "status": "active",
                   "created_at": began, "members": [{"name": member}]})
        };
        let ok = |value: serde_json::Value| (200, value.to_string());
        let none = || ok(json!({"items": []}));
        let (_dir, connection, listener) = served_connection();
        // `long`'s swarm began nine hours ago, and `long` has worked for
        // eight: nothing in the history says so.
        let server = serve_requests(
            listener,
            vec![
                none(),
                ok(json!({"items": [crew("long"), crew("new")]})),
                ok(json!({"items": [swarm("old", ago(9 * hour), "long"),
                                    swarm("fresh", ago(600), "new")]})),
                none(),
                none(),
                none(),
                ok(json!({"items": [{"id": 3, "agent": "long", "state": "busy",
                                     "at": ago(8 * hour)}], "has_more": false})),
            ],
        );
        let live = || true;
        let api = Api::new(&connection, &live);
        let activity = read(&api, Span::Hour, None).unwrap();
        let requests = server.join().unwrap();
        assert_eq!(
            requests[6].0,
            "GET /api/agents/states?since=1970-01-01T00:00:00Z&agent=long&limit=1 HTTP/1.1"
        );
        assert_eq!(
            observed(&activity),
            [("long".to_owned(), Some((now - 8 * hour) as f64))]
        );
    }

    #[test]
    fn a_known_history_gains_what_came_after_it_and_keeps_the_state_before_it() {
        let known = [
            change(1, 10.0),
            change(2, 12.0),
            change(3, 20.0),
            change(4, 30.0),
        ];
        // The tail repeats the newest known observation: Core's `since` includes it.
        let tail = vec![change(6, 50.0), change(4, 30.0), change(5, 40.0)];
        let ids: Vec<i64> = extended(&known, tail, 15)
            .iter()
            .map(|change| change.id)
            .collect();
        // Of what left the span, only the state the agent was in when it began.
        assert_eq!(ids, [2, 3, 4, 5, 6]);
    }

    #[test]
    fn swarms_keep_those_an_agent_started_that_ran_in_the_span() {
        let body = serde_json::json!({"items": [
            {"name": "running", "initiator": "lead", "status": "active",
             "created_at": "2026-12-21T10:00:00Z", "completed_at": null,
             "members": [{"name": "running-coder", "role": "coder", "runtime": "codex",
                          "model": "gpt", "state": "busy"}, "not an object"]},
            {"name": "ended", "initiator": "lead", "status": "disbanded",
             "created_at": "2026-12-21T08:00:00Z", "completed_at": "2026-12-21T09:00:00Z",
             "members": []},
            {"name": "before-the-span", "initiator": "lead", "status": "done",
             "created_at": "2026-12-20T08:00:00Z", "completed_at": "2026-12-20T09:00:00Z"},
            {"name": "owners", "initiator": "", "status": "active",
             "created_at": "2026-12-21T10:00:00Z"},
            {"name": "no-end", "initiator": "lead", "status": "done",
             "created_at": "2026-12-21T10:00:00Z", "completed_at": null},
        ]})
        .to_string();
        let since = epoch_seconds("2026-12-21T00:00:00Z").unwrap();
        let swarms = swarms(body.as_bytes(), since).unwrap();
        assert_eq!(
            swarms,
            [
                SwarmRun {
                    name: "running".into(),
                    initiator: "lead".into(),
                    began: epoch_seconds("2026-12-21T10:00:00Z").unwrap(),
                    ended: None,
                    members: vec![SwarmMember {
                        name: "running-coder".into(),
                        role: "coder".into(),
                        runtime: "codex".into(),
                        model: Some("gpt".into()),
                    }],
                },
                SwarmRun {
                    name: "ended".into(),
                    initiator: "lead".into(),
                    began: epoch_seconds("2026-12-21T08:00:00Z").unwrap(),
                    ended: epoch_seconds("2026-12-21T09:00:00Z"),
                    members: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn a_read_gathers_what_agents_ran_and_the_next_adds_only_newer_states() {
        use crate::{transport::tests::served_connection, views::tests::serve_requests};
        use serde_json::json;

        let now = now();
        let ago = |seconds: u64| iso(now - seconds);
        let states = |id: i64, at: String| {
            json!({"items": [{"id": id, "agent": "lead", "state": "busy", "at": at}],
                   "has_more": false})
        };
        let agents = json!({"items": [{"name": "lead", "runtime": "claude", "model": "fable",
                                        "role": "main"}]});
        let swarms = json!({"items": [{"name": "fix", "initiator": "lead", "status": "active",
                                        "created_at": ago(600), "members": []}]});
        let reviews = json!({"items": [
            {"requester": {"name": "lead", "agent_id": "r1"}, "runtime": "codex", "model": null,
             "state": "completed", "verdict": "approve", "captured": true,
             "requested_at": ago(500),
             "started_at": ago(400), "finished_at": ago(300)},
            {"requester": {"name": "owner", "agent_id": null}, "runtime": "codex",
             "state": "running", "requested_at": ago(50)},
        ], "next_before": null});
        let commands = json!({"items": [
            {"agent": "lead", "executable_realpath": "/usr/bin/gh", "argv": ["pr", "view"],
             "state": "exited", "exit_code": 1, "started_at": ago(90), "ended_at": ago(80)},
            {"agent": "lead", "executable_realpath": "/usr/bin/gh", "argv": [],
             "state": "not_started", "started_at": null},
            {"agent": "lead", "executable_realpath": "/usr/bin/git", "argv": ["push"],
             "state": "cancelled", "exit_code": null, "started_at": ago(70),
             "ended_at": ago(60)},
            // Its machine went away: Core does not know how it ended.
            {"agent": "lead", "executable_realpath": "/usr/bin/git", "argv": ["push"],
             "state": "unknown", "exit_code": null, "started_at": ago(50), "ended_at": null},
        ], "next_before": null});
        let browsers = json!({"items": [{"id": "b1", "name": "Work"}]});
        let sessions = json!({"items": [
            {"id": 2, "agent": "lead", "started_at": ago(200), "ended_at": null},
            {"id": 1, "agent": null, "started_at": ago(900), "ended_at": ago(800)},
        ], "has_more": false});
        let ok = |value: serde_json::Value| (200, value.to_string());
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                ok(states(7, ago(100))),
                ok(agents.clone()),
                ok(swarms),
                ok(reviews.clone()),
                ok(commands),
                ok(browsers),
                ok(sessions),
                // Nothing before its first observation.
                ok(json!({"items": []})),
                // The second read: Core no longer lists swarms, and serves
                // neither command runs nor browsers.
                ok(states(8, ago(10))),
                ok(agents),
                (500, "{}".into()),
                ok(reviews),
                (404, "{}".into()),
                (404, "{}".into()),
            ],
        );
        let live = || true;
        let api = Api::new(&connection, &live);
        let first = read(&api, Span::Week, None).unwrap();
        let read_by = super::now();
        let second = read(&api, Span::Week, Some(&first)).unwrap();
        let requests: Vec<String> = server
            .join()
            .unwrap()
            .into_iter()
            .map(|(line, ..)| line)
            .collect();

        assert_eq!(first.members[0].model.as_deref(), Some("fable"));
        assert_eq!(first.members[0].role.as_deref(), Some("main"));
        let ids = |activity: &Activity| match &activity.history {
            History::Observed {
                changes, complete, ..
            } => (
                changes.iter().map(|change| change.id).collect::<Vec<_>>(),
                *complete,
            ),
            History::Failed(error) => panic!("{error}"),
        };
        assert_eq!(ids(&first), (vec![7], true));
        assert_eq!(ids(&second), (vec![7, 8], true));
        let at = |seconds: u64| (now - seconds) as f64;
        let swarms = first.ran.swarms.as_ref().unwrap();
        assert_eq!((swarms[0].name.as_str(), swarms[0].ended), ("fix", None));
        assert_eq!(
            first.ran.reviews,
            Ok(vec![ReviewRun {
                requester_id: "r1".into(),
                runtime: "codex".into(),
                model: None,
                state: "completed".into(),
                verdict: Some("approve".into()),
                captured: true,
                began: at(400),
                ended: Some(at(300)),
            }])
        );
        let commands = first.ran.commands.as_ref().unwrap();
        assert_eq!(
            commands[0],
            CommandRun {
                agent: "lead".into(),
                program: "gh".into(),
                argv: vec!["pr".into(), "view".into()],
                outcome: Outcome::Failed,
                began: at(90),
                ended: Some(at(80)),
            }
        );
        // Neither a cancelled run nor one of unknown outcome passed.
        assert_eq!(
            commands[1..]
                .iter()
                .map(|run| (run.outcome, run.ended))
                .collect::<Vec<_>>(),
            [
                (Outcome::Stopped, Some(at(60))),
                (Outcome::Unknown, Some(at(50))),
            ]
        );
        assert_eq!(
            first.ran.holds,
            Ok(vec![Hold {
                agent: "lead".into(),
                browser: "Work".into(),
                began: at(200),
                ended: None,
            }])
        );
        assert_eq!(second.ran.swarms, Err(UNAVAILABLE));
        assert_eq!(second.ran.commands, Ok(Vec::new()));
        assert_eq!(second.ran.holds, Ok(Vec::new()));

        // The read takes the time itself, a second later when one passed.
        let whole = (now..=read_by)
            .map(|at| {
                format!(
                    "GET /api/agents/states?since={}&limit=500 HTTP/1.1",
                    iso(Span::Week.start(at) - HISTORY_LOOKBACK)
                )
            })
            .find(|line| *line == requests[0])
            .expect("the whole span is asked for from when it was read");
        let tail = format!(
            "GET /api/agents/states?since={}&limit=500 HTTP/1.1",
            ago(100)
        );
        assert_eq!(
            requests,
            [
                whole.as_str(),
                "GET /api/agents HTTP/1.1",
                "GET /api/swarms HTTP/1.1",
                "GET /api/reviews?limit=100 HTTP/1.1",
                "GET /api/command-runs?limit=200 HTTP/1.1",
                "GET /api/browsers HTTP/1.1",
                "GET /api/browsers/b1/sessions?limit=100 HTTP/1.1",
                "GET /api/agents/states?since=1970-01-01T00:00:00Z&agent=lead&limit=1&before_id=7 \
                 HTTP/1.1",
                tail.as_str(),
                "GET /api/agents HTTP/1.1",
                "GET /api/swarms HTTP/1.1",
                "GET /api/reviews?limit=100 HTTP/1.1",
                "GET /api/command-runs?limit=200 HTTP/1.1",
                "GET /api/browsers HTTP/1.1",
            ]
        );
    }

    #[test]
    fn a_page_of_only_the_owners_reviews_does_not_end_the_read() {
        use crate::{transport::tests::served_connection, views::tests::serve_requests};
        use serde_json::json;

        let now = now();
        let ago = |seconds: u64| iso(now - seconds);
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (
                    200,
                    json!({"items": [
                        {"requester": {"name": "owner", "agent_id": null}, "runtime": "codex",
                         "state": "completed", "requested_at": ago(50), "finished_at": ago(40)},
                    ], "next_before": "c1"})
                    .to_string(),
                ),
                (
                    200,
                    json!({"items": [
                        {"requester": {"name": "lead", "agent_id": "r1"}, "runtime": "codex",
                         "state": "lost", "requested_at": ago(90)},
                    ], "next_before": null})
                    .to_string(),
                ),
            ],
        );
        let live = || true;
        let api = Api::new(&connection, &live);
        let reviews = reviews(&api, (now - 3_600) as f64).unwrap();
        server.join().unwrap();
        assert_eq!(reviews.len(), 1);
        assert_eq!(
            (reviews[0].requester_id.as_str(), reviews[0].state.as_str()),
            ("r1", "lost")
        );
    }
}
