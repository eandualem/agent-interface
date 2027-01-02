//! Work an agent runs in the background on the Rust service, such as a
//! review, a build or a test. `GET /api/runs` lists only the active runs,
//! queued or running; a run leaves the list when it ends. `GET
//! /api/runs/{run_id}` reads one run, ended or not. `POST
//! /api/agents/{name}/runs/{run_id}/stop` asks for one to stop; nothing here
//! starts or retries a run.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::value::RawValue;

use super::{Connection, Error, successful};
use crate::{RESPONSE_LIMIT, is_uuid, object, views::epoch_seconds, within_depth};

/// Runs that left the list read by their ID after one roster read; any
/// more are forgotten.
const LOOKUPS: usize = 8;
/// Ended runs kept, newest first.
const FINISHED: usize = 32;
/// How long one runs read may take; they are optional, so they are not
/// waited for as long as the roster.
const WAIT: Duration = Duration::from_secs(3);
/// How long one runs round may take, counted from when its list read
/// starts: no lookup starts after it, and each waits at most what is left.
const LOOKING: Duration = Duration::from_secs(5);
/// How long after its last good read a list is still shown, as the last
/// good roster is.
const STALE: Duration = Duration::from_secs(30);
/// How often ended runs that still name a view are read again, so a view
/// the service has ended stops being offered.
const VIEWS: Duration = Duration::from_secs(30);

/// One run, with the fields this app shows, as the service wrote them. An
/// optional field that is mistyped reads as absent.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Run {
    /// Its ID, 32 lowercase hex digits.
    pub run_id: String,
    /// The registration of the agent that started it.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub agent_id: Option<String>,
    /// The name of the agent that started it.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub agent: Option<String>,
    /// `review`, `build`, `test`, `other` or a kind this app doesn't know.
    pub kind: String,
    /// One line saying what it does.
    pub label: String,
    /// `queued`, `running`, `finished`, `failed`, `cancelled` or a state
    /// this app doesn't know.
    pub state: String,
    /// What a queued run waits on.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub waiting_on: Option<String>,
    /// When it was queued, in RFC 3339.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub queued_at: Option<String>,
    /// When it started, in RFC 3339.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub started_at: Option<String>,
    /// When it ended, in RFC 3339.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub finished_at: Option<String>,
    /// Its exit code, once it ended with one.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub exit_code: Option<i64>,
    /// Its last progress line.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub progress: Option<String>,
    /// The session on the profile's tmux server of the agent's machine that
    /// shows a copy of what it prints, while that session lasts.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub session: Option<String>,
    /// Who reviews, for a review.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub review: Option<Review>,
    /// Who first asked for it to stop.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub stop_requested_by: Option<Requester>,
    /// When it was first asked to stop, in RFC 3339.
    #[serde(default, deserialize_with = "lenient_rfc3339")]
    pub stop_requested_at: Option<String>,
    /// When the stop was confirmed: a queued run withdrawn, or its wrapper
    /// stopped it. An ended run without it ended on its own, even when a
    /// stop had been asked for.
    #[serde(default, deserialize_with = "lenient_rfc3339")]
    pub stop_confirmed_at: Option<String>,
}

/// Who asked for a run to stop, as the service wrote it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Requester {
    /// The owner, an agent, Agent Interface Core itself, or one this version
    /// doesn't know.
    #[serde(default, deserialize_with = "requester_kind")]
    pub kind: RequesterKind,
    /// Its name, as shown.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub name: Option<String>,
}

/// What kind of requester asked for a stop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequesterKind {
    /// The profile's owner.
    Owner,
    /// An agent, named.
    Agent,
    /// Agent Interface Core itself.
    System,
    /// A kind this version doesn't know.
    #[default]
    #[serde(other)]
    Unknown,
}

fn requester_kind<'de, D: serde::Deserializer<'de>>(d: D) -> Result<RequesterKind, D::Error> {
    Ok(crate::lenient(d)?.unwrap_or_default())
}

fn lenient_rfc3339<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(crate::lenient::<D, String>(d)?.filter(|value| valid_rfc3339(value)))
}

/// What became of asking a run to stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// Asked, or withdrawn at once while queued: the run as it is now.
    Accepted(Run),
    /// It had already ended: the run as it ended.
    Ended(Run),
}

impl Run {
    /// Whether it is queued or running.
    pub(super) fn is_active(&self) -> bool {
        matches!(self.state.as_str(), "queued" | "running")
    }

    /// Whether it is in a state this app knows as an end.
    pub(super) fn has_ended(&self) -> bool {
        matches!(
            self.state.as_str(),
            "finished" | "failed" | "cancelled" | "lost"
        )
    }

    /// The session showing its output, only when the service named this
    /// run's own view.
    pub fn view(&self) -> Option<&str> {
        self.session
            .as_deref()
            .filter(|session| view_id(session) == Some(self.run_id.as_str()))
    }
}

/// What the name of a run's view starts with, before the run's ID.
const VIEW: &str = "run-";

/// Whether `session` is named as a run's view is: `run-` and a run's ID. The
/// service keeps these on a profile's tmux server; they are not shells.
pub fn is_view(session: &str) -> bool {
    view_id(session).is_some()
}

pub(super) fn view_id(session: &str) -> Option<&str> {
    session
        .strip_prefix(VIEW)
        .filter(|id| crate::is_lower_hex(id, 32))
}

/// Who a review run asked, as the service wrote it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Review {
    /// The CLI it runs in.
    #[serde(deserialize_with = "crate::lenient")]
    pub runtime: Option<String>,
    /// Its model, when one was named.
    #[serde(deserialize_with = "crate::lenient")]
    pub model: Option<String>,
    /// Its reasoning effort, when one was named.
    #[serde(deserialize_with = "crate::lenient")]
    pub effort: Option<String>,
}

type RegistrationIndex = HashMap<String, (Vec<usize>, Vec<usize>)>;

/// The runs a roster worker has seen on its connection.
#[derive(Default)]
pub struct Runs {
    /// Queued and running runs, as the last read listed them.
    active: Vec<Run>,
    /// Runs that ended while the worker watched them, newest first, and
    /// those an earlier start of the app kept, once read back by their IDs.
    finished: Vec<Run>,
    /// The list has failed to read for a while, so `active` may no longer be
    /// what runs and isn't shown.
    pub stale: bool,
    /// Lazy registration index built on demand for larger run lists so
    /// repeated per-agent lookups stay O(matched) instead of scanning every run.
    by_registration: OnceLock<Arc<RegistrationIndex>>,
}

impl Clone for Runs {
    fn clone(&self) -> Self {
        let by_registration = OnceLock::new();
        if let Some(index) = self.by_registration.get() {
            let _ = by_registration.set(Arc::clone(index));
        }
        Self {
            active: self.active.clone(),
            finished: self.finished.clone(),
            stale: self.stale,
            by_registration,
        }
    }
}

impl std::fmt::Debug for Runs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runs")
            .field("active", &self.active)
            .field("finished", &self.finished)
            .field("stale", &self.stale)
            .finish()
    }
}

impl PartialEq for Runs {
    fn eq(&self, other: &Self) -> bool {
        self.active == other.active && self.finished == other.finished && self.stale == other.stale
    }
}

impl Eq for Runs {}

impl Runs {
    /// Construct a run snapshot with an empty lazy registration index.
    fn new(active: Vec<Run>, finished: Vec<Run>, stale: bool) -> Self {
        Self {
            active,
            finished,
            stale,
            by_registration: OnceLock::new(),
        }
    }

    /// Queued and running runs, as the last read listed them.
    pub fn active(&self) -> &[Run] {
        &self.active
    }

    /// Ended runs kept newest-first.
    pub fn finished(&self) -> &[Run] {
        &self.finished
    }

    /// Clear active runs and invalidate the lazy registration index.
    pub fn clear_active(&mut self) {
        self.active.clear();
        self.invalidate_index();
    }

    fn invalidate_index(&mut self) {
        self.by_registration = OnceLock::new();
    }

    /// The runs of the agent with this registration; no active ones while
    /// the list is stale.
    pub fn of(&self, registration: &str) -> Self {
        if self.active.len() + self.finished.len() <= LINEAR_DIFF_LIMIT {
            let mine = |runs: &[Run]| -> Vec<Run> {
                runs.iter()
                    .filter(|run| run.agent_id.as_deref() == Some(registration))
                    .cloned()
                    .collect()
            };
            return Self::new(
                if self.stale {
                    Vec::new()
                } else {
                    mine(&self.active)
                },
                mine(&self.finished),
                self.stale,
            );
        }
        let index = self.by_registration.get_or_init(|| {
            let mut by_reg: RegistrationIndex = HashMap::new();
            for (ix, run) in self.active.iter().enumerate() {
                if let Some(reg) = run.agent_id.as_deref() {
                    by_reg.entry(reg.to_owned()).or_default().0.push(ix);
                }
            }
            for (ix, run) in self.finished.iter().enumerate() {
                if let Some(reg) = run.agent_id.as_deref() {
                    by_reg.entry(reg.to_owned()).or_default().1.push(ix);
                }
            }
            Arc::new(by_reg)
        });
        let Some((active_ix, finished_ix)) = index.get(registration) else {
            return Self::new(Vec::new(), Vec::new(), self.stale);
        };
        let active = if self.stale {
            Vec::new()
        } else {
            active_ix
                .iter()
                .filter_map(|&ix| self.active.get(ix).cloned())
                .collect()
        };
        let finished = finished_ix
            .iter()
            .filter_map(|&ix| self.finished.get(ix).cloned())
            .collect();
        Self::new(active, finished, self.stale)
    }
}

/// The runs one roster worker follows, read again after its roster reads.
#[derive(Default)]
pub struct Book {
    runs: Runs,
    /// When the roster read that the last good list read followed was
    /// observed, or when the push stream brought the first run of an empty
    /// book: the moment both 30 seconds are counted from.
    listed_at: Option<Instant>,
    /// How old the list was when a read first said that the profile's home is away,
    /// until a pass finds it back: its age stands still meanwhile.
    away: Option<Duration>,
    /// When ended runs with a view were last due to be read again.
    viewed_at: Option<Instant>,
    /// IDs of ended runs an earlier start of the app kept, or that couldn't be
    /// read as they ended, still to read back, in the order they are asked for:
    /// the service lists only active runs.
    recalled: Vec<String>,
    /// The IDs as that start kept them, newest first, so the order they are
    /// kept in again doesn't change while some can't be read.
    kept_order: Vec<String>,
}

/// Runs that left the list at one read, to read by their IDs until `deadline`.
#[derive(Debug, Default)]
pub struct Gone {
    runs: Vec<Run>,
    deadline: Option<Instant>,
    /// The list read failed.
    missed: bool,
}

impl Gone {
    /// Whether the list was asked for and could not be read, so it is due
    /// again soon.
    pub fn missed(&self) -> bool {
        self.missed
    }
}

impl Book {
    /// A book that reads back, by their IDs, the ended runs an earlier start
    /// of the app kept, newest first, as [`Self::finished_ids`] gave them.
    pub fn recalling(run_ids: Vec<String>) -> Self {
        let mut recalled: Vec<String> = Vec::new();
        for id in run_ids {
            if id.len() == 32 && is_uuid(&id) && !recalled.contains(&id) {
                recalled.push(id);
            }
        }
        recalled.truncate(FINISHED);
        Self {
            kept_order: recalled.clone(),
            recalled,
            // The runs read back are new: their views aren't read again
            // until the usual interval has passed.
            viewed_at: Some(Instant::now()),
            ..Self::default()
        }
    }

    /// The IDs of the ended runs kept, newest first, for the next start of
    /// the app to recall: those that ended since this start, the ones still to
    /// read back before the others, as nothing else holds them, then those an
    /// earlier start kept, in the order it kept them, whether read back yet
    /// or not.
    pub fn finished_ids(&self) -> Vec<String> {
        let finished = |id: &String| self.runs.finished.iter().any(|run| &run.run_id == id);
        let ended = self.runs.finished.iter().map(|run| &run.run_id);
        let ended = ended.filter(|id| !self.recalled.contains(id));
        let mut ids: Vec<String> = (self.recalled.iter().chain(ended))
            .filter(|id| !self.kept_order.contains(id))
            .cloned()
            .collect();
        for id in &self.kept_order {
            if finished(id) || self.recalled.contains(id) {
                ids.push(id.clone());
            }
        }
        ids.truncate(FINISHED);
        ids
    }

    /// The runs as last read.
    pub fn runs(&self) -> &Runs {
        &self.runs
    }

    /// Read active runs using scalar roster facts captured under the source
    /// lock, avoiding a full [`crate::Snapshot`] clone when only staleness timestamp
    /// and whether any agent reports background work are needed. Once not `live`, no
    /// request is made.
    pub fn list_for(
        &mut self,
        connection: &Connection,
        observed_at: Option<Instant>,
        reported: bool,
        live: &dyn Fn() -> bool,
    ) -> Gone {
        if !live() {
            return Gone::default();
        }
        self.list_for_at(connection, observed_at, reported, Instant::now())
    }

    fn list_for_at(
        &mut self,
        connection: &Connection,
        observed_at: Option<Instant>,
        reported: bool,
        now: Instant,
    ) -> Gone {
        if !reported && self.runs.active.is_empty() {
            return Gone::default();
        }
        let deadline = now + LOOKING;
        let listed = match connection.runs() {
            Ok(listed) => listed,
            Err(error) => {
                // The list stays inside, so a later read still finds the
                // runs that ended meanwhile.
                self.age_at(Some(error), now);
                return Gone {
                    missed: true,
                    ..Gone::default()
                };
            }
        };
        self.listed_at = Some(observed_at.unwrap_or(now));
        self.runs.stale = false;
        let previous = std::mem::replace(&mut self.runs.active, listed);
        self.runs.invalidate_index();
        let runs = departed_runs(previous, &self.runs.active);
        Gone {
            runs,
            deadline: Some(deadline),
            missed: false,
        }
    }

    /// Take in `run` as the push stream gave it at `came`, between list reads. One
    /// that ended stays ended, one still to read back too, and one asked to stop stays
    /// asked, whatever an older frame says of it. Nor does one that runs wait again.
    /// Whether it is too old to show, [`Self::expire`] says.
    pub fn apply(&mut self, run: Run, came: Instant) {
        let id = &run.run_id;
        if run.is_active() {
            // One that the last list holds goes on, whatever is still to read back.
            let listed = self.runs.active.iter().any(|held| &held.run_id == id);
            if (!listed && self.recalled.contains(id))
                || self.runs.finished.iter().any(|kept| &kept.run_id == id)
            {
                return;
            }
            if self.runs.active.is_empty() {
                // No list tells the age of an empty book's first run.
                self.listed_at = Some(came);
                self.away = self.away.map(|_| Duration::ZERO);
            }
            match self.runs.active.iter_mut().find(|held| &held.run_id == id) {
                // From before the stop or the start, which a list read had already told of.
                Some(held)
                    if held.stop_requested_at.is_some() && run.stop_requested_at.is_none()
                        || held.state == "running" && run.state == "queued" => {}
                Some(held) => *held = run,
                None => self.runs.active.push(run),
            }
            self.runs.invalidate_index();
        } else {
            self.runs.active.retain(|held| &held.run_id != id);
            self.runs.stale &= !self.runs.active.is_empty();
            self.recalled.retain(|recalled| recalled != id);
            self.keep_ended(vec![run]);
        }
    }

    /// Read again, every 30 seconds, ended runs that still name a view, as
    /// many as a round of lookups reads, and forget the view of one the
    /// service no longer knows. A failed read keeps the run as it was.
    fn review_views(&mut self, connection: &Connection, now: Instant, live: &dyn Fn() -> bool) {
        if self
            .viewed_at
            .is_some_and(|at| now.saturating_duration_since(at) < VIEWS)
        {
            return;
        }
        self.viewed_at = Some(now);
        let deadline = now + LOOKING;
        let mut changed = false;
        for kept in self
            .runs
            .finished
            .iter_mut()
            // Oldest first: views end in the order their runs ended.
            .rev()
            .filter(|run| run.view().is_some())
            .take(LOOKUPS)
        {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || !live() {
                break;
            }
            match connection.run_within(&kept.run_id, left.min(WAIT)) {
                Ok(run) => {
                    *kept = run;
                    changed = true;
                }
                Err(Error::Refused(404)) => {
                    kept.session = None;
                    changed = true;
                }
                Err(_) => {}
            }
        }
        if changed {
            self.runs.invalidate_index();
        }
    }

    /// Mark the list stale when it is too old to show. The worker calls it
    /// before a pass publishes anything, with the roster's `failure` if it has one
    /// and when its read was `answered`.
    pub fn expire(&mut self, failure: Option<Error>, answered: Instant) {
        self.age_at(failure, answered);
    }

    /// The same between two passes, once the worker took in runs of the push stream.
    pub fn expire_meanwhile(&mut self) {
        self.age_meanwhile_at(Instant::now());
    }

    /// Nothing was read since the last pass, so a home that was away then, as the
    /// roster or the list said, still is.
    fn age_meanwhile_at(&mut self, now: Instant) {
        if self.away.is_none() {
            self.age_at(None, now);
        }
    }

    /// The one rule: a book with active runs whose last good list read
    /// followed a roster read 30 seconds or more old is stale; an empty book
    /// never is, and one the push stream filled counts from then. A good list
    /// read clears it. Evaluated when [`Self::expire`] or [`Self::expire_meanwhile`]
    /// is called and when a list read fails, so every update the worker publishes
    /// has `stale` true exactly when that rule held then (after a failed list read,
    /// when that read started).
    /// While the profile's home is away the roster stays as last read, and the runs
    /// with it: their age stands still from the read that finds it away to the first
    /// pass after it, which can come as late as Core said.
    fn age_at(&mut self, failure: Option<Error>, now: Instant) {
        if failure.is_some_and(Error::home_is_away) {
            let listed_at = self.listed_at.unwrap_or(now);
            self.away
                .get_or_insert(now.saturating_duration_since(listed_at));
            return;
        }
        if let Some(age) = self.away.take() {
            self.listed_at = Some(now - age);
            return;
        }
        self.runs.stale = !self.runs.active.is_empty()
            && self
                .listed_at
                .is_some_and(|at| now.saturating_duration_since(at) >= STALE);
    }

    /// Read each run that left the list once by its ID and keep those that
    /// ended, newest first. A run that can't be read, or isn't reached
    /// before the deadline or while `live`, is forgotten, but one refused or not
    /// answered for is read back later as an earlier start's are. Then read again
    /// the ended runs whose views are due. Runs on an I/O worker.
    pub fn settle(&mut self, connection: &Connection, gone: Gone, live: &dyn Fn() -> bool) {
        // Runs read back share the round's lookups and its deadline, and
        // wait while the list can't be read.
        let missed = gone.missed;
        let deadline = gone.deadline.unwrap_or_else(|| Instant::now() + LOOKING);
        let (asked, owed) = self.settle_gone(connection, gone, live);
        let recalled = if missed {
            0
        } else {
            self.recall(connection, deadline, LOOKUPS.saturating_sub(asked), live)
        };
        // Not in this round: what refused them does so still.
        for id in owed {
            if !self.recalled.contains(&id) {
                self.recalled.push(id);
            }
        }
        // Views wait for a round in which no run was read back.
        if recalled == 0 {
            self.review_views(connection, Instant::now(), live);
        }
    }

    /// Read back, at most `lookups` of them by `deadline`, the ended runs an
    /// earlier start kept. One the service no longer knows, that doesn't
    /// decode or that is active is dropped; one that can't be read now goes
    /// to the back, to be tried again after the next roster read. Returns how
    /// many it read back.
    fn recall(
        &mut self,
        connection: &Connection,
        deadline: Instant,
        lookups: usize,
        live: &dyn Fn() -> bool,
    ) -> usize {
        let mut ended = Vec::new();
        let mut retry = Vec::new();
        let mut read = 0;
        for _ in 0..lookups {
            let left = deadline.saturating_duration_since(Instant::now());
            if self.recalled.is_empty() || left.is_zero() || !live() {
                break;
            }
            let id = self.recalled.remove(0);
            match connection.run_within(&id, left.min(WAIT)) {
                Ok(run) => {
                    read += 1;
                    if !run.is_active() {
                        ended.push(run);
                    }
                }
                Err(Error::Refused(404) | Error::Invalid) => {}
                Err(_) => retry.push(id),
            }
        }
        self.recalled.append(&mut retry);
        if !ended.is_empty() {
            self.keep_ended(ended);
        }
        read
    }

    /// Returns how many runs it asked for, and those to read back later.
    fn settle_gone(
        &mut self,
        connection: &Connection,
        gone: Gone,
        live: &dyn Fn() -> bool,
    ) -> (usize, Vec<String>) {
        let Some(deadline) = gone.deadline else {
            return (0, Vec::new());
        };
        let mut owed = Vec::new();
        let mut ended = Vec::new();
        let mut asked = 0;
        for run in gone.runs {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || !live() {
                break;
            }
            asked += 1;
            let run = match connection.run_within(&run.run_id, left.min(WAIT)) {
                Ok(run) => run,
                Err(Error::Refused(404) | Error::Invalid) => continue,
                Err(_) => {
                    owed.push(run.run_id);
                    continue;
                }
            };
            if !run.is_active() {
                ended.push(run);
            }
        }
        self.keep_ended(ended);
        (asked, owed)
    }

    /// Keep `ended` with the ended runs already kept, newest first, at most
    /// [`FINISHED`].
    fn keep_ended(&mut self, mut ended: Vec<Run>) {
        self.runs
            .finished
            .retain(|kept| ended.iter().all(|run| run.run_id != kept.run_id));
        ended.append(&mut self.runs.finished);
        // Newest first; an end time that doesn't parse counts as oldest.
        let at = |run: &Run| {
            run.finished_at
                .as_deref()
                .and_then(epoch_seconds)
                .unwrap_or(f64::NEG_INFINITY)
        };
        ended.sort_by(|a, b| {
            at(b)
                .total_cmp(&at(a))
                .then_with(|| b.run_id.cmp(&a.run_id))
        });
        ended.truncate(FINISHED);
        self.runs.finished = ended;
        self.runs.invalidate_index();
    }
}

impl Connection {
    /// The active runs on this profile's service, queued or running. A run
    /// that doesn't decode is skipped. Runs on an I/O worker.
    pub fn runs(&self) -> Result<Vec<Run>, Error> {
        #[derive(Deserialize)]
        struct Listed {
            items: Vec<Box<RawValue>>,
        }
        let response = self.response_within("/api/runs", None, RESPONSE_LIMIT, WAIT)?;
        successful(&response)?;
        if !within_depth(&response.body) {
            return Err(Error::Invalid);
        }
        let listed: Listed = std::str::from_utf8(&response.body)
            .ok()
            .and_then(object)
            .ok_or(Error::Invalid)?;
        Ok(listed
            .items
            .into_iter()
            .filter_map(|item| object(item.get()))
            .collect())
    }

    /// One run by its ID, ended or not. Only an ID of 32 lowercase hex
    /// digits is put in the path. Runs on an I/O worker.
    pub(super) fn run(&self, run_id: &str) -> Result<Run, Error> {
        self.run_within(run_id, WAIT)
    }

    fn run_within(&self, run_id: &str, wait: Duration) -> Result<Run, Error> {
        if run_id.len() != 32 || !is_uuid(run_id) {
            return Err(Error::Invalid);
        }
        let response =
            self.response_within(&format!("/api/runs/{run_id}"), None, RESPONSE_LIMIT, wait)?;
        successful(&response)?;
        if !within_depth(&response.body) {
            return Err(Error::Invalid);
        }
        let run: Run = std::str::from_utf8(&response.body)
            .ok()
            .and_then(object)
            .ok_or(Error::Invalid)?;
        if run.run_id != run_id {
            return Err(Error::Invalid);
        }
        Ok(run)
    }

    /// Ask the run `run_id` of the agent `name` to stop, only while
    /// `registration` is still that agent's. Asking again keeps the first
    /// requester and time. Runs on an I/O worker.
    pub fn stop_run(
        &self,
        name: &str,
        registration: &str,
        run_id: &str,
    ) -> Result<Stopped, super::access::Failure> {
        if !crate::valid_agent(name)
            || !super::runtime_context::valid_registration(registration)
            || run_id.len() != 32
            || !is_uuid(run_id)
        {
            return Err(Error::Invalid.into());
        }
        let path = format!(
            "/api/agents/{}/runs/{run_id}/stop?expected_registration_id={registration}",
            crate::views::encode(name)
        );
        let response = self.write("POST", &path, Some(b"{}".to_vec()), None)?;
        let has_timestamp = |value: &Option<String>| value.as_deref().is_some_and(valid_rfc3339);
        let decode = |body: &[u8]| -> Result<Run, Error> {
            let run: Run = std::str::from_utf8(body)
                .ok()
                .filter(|_| within_depth(body))
                .and_then(object)
                .ok_or(Error::Invalid)?;
            if run.run_id == run_id && run.agent_id.as_deref() == Some(registration) {
                Ok(run)
            } else {
                Err(Error::Invalid)
            }
        };
        if response.status == 409 {
            #[derive(Deserialize)]
            struct Body<'a> {
                #[serde(borrow)]
                detail: Detail<'a>,
            }
            #[derive(Deserialize)]
            struct Detail<'a> {
                #[serde(default)]
                reason: Option<String>,
                #[serde(borrow, default)]
                current: Option<&'a RawValue>,
            }
            if let Ok(Body { detail }) = serde_json::from_slice::<Body>(&response.body)
                && detail.reason.as_deref() == Some("run_ended")
                && let Some(current) = detail.current
            {
                let run = decode(current.get().as_bytes())?;
                if run.has_ended() {
                    return Ok(Stopped::Ended(run));
                }
                return Err(Error::Invalid.into());
            }
        }
        super::access::refusal(&response)?;
        let run = decode(&response.body)?;
        let accepted = (run.is_active() && has_timestamp(&run.stop_requested_at))
            || (run.state == "cancelled" && has_timestamp(&run.stop_confirmed_at));
        if accepted {
            Ok(Stopped::Accepted(run))
        } else {
            Err(Error::Invalid.into())
        }
    }
}

/// Validate an RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)`).
fn valid_rfc3339(text: &str) -> bool {
    let Some((date, rest)) = text.split_once(['T', 't']) else {
        return false;
    };
    let date_bytes = date.as_bytes();
    if date_bytes.len() != 10 || date_bytes[4] != b'-' || date_bytes[7] != b'-' {
        return false;
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (Some(year), Some(month), Some(day)) = (
        digits(&date[0..4])
            .then(|| date[0..4].parse::<u32>().ok())
            .flatten(),
        digits(&date[5..7])
            .then(|| date[5..7].parse::<u32>().ok())
            .flatten(),
        digits(&date[8..10])
            .then(|| date[8..10].parse::<u32>().ok())
            .flatten(),
    ) else {
        return false;
    };
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    if !(1..=max_day).contains(&day) {
        return false;
    }
    let (time, offset_minutes) = if let Some(time) = rest.strip_suffix(['Z', 'z']) {
        (time, 0i32)
    } else if rest.len() > 6 && matches!(rest.as_bytes()[rest.len() - 6], b'+' | b'-') {
        let sign = if rest.as_bytes()[rest.len() - 6] == b'-' {
            -1i32
        } else {
            1i32
        };
        let offset = &rest[rest.len() - 5..];
        if offset.as_bytes()[2] != b':' || !digits(&offset[0..2]) || !digits(&offset[3..5]) {
            return false;
        }
        let (Some(oh), Some(om)) = (
            offset[0..2].parse::<u8>().ok().filter(|&h| h <= 23),
            offset[3..5].parse::<u8>().ok().filter(|&m| m <= 59),
        ) else {
            return false;
        };
        (
            &rest[..rest.len() - 6],
            sign * (i32::from(oh) * 60 + i32::from(om)),
        )
    } else {
        return false;
    };
    let (hms, frac) = match time.split_once('.') {
        Some((hms, frac)) => (hms, Some(frac)),
        None => (time, None),
    };
    if frac.is_some_and(|f| !digits(f)) {
        return false;
    }
    let hms_bytes = hms.as_bytes();
    if hms_bytes.len() != 8 || hms_bytes[2] != b':' || hms_bytes[5] != b':' {
        return false;
    }
    if !digits(&hms[0..2]) || !digits(&hms[3..5]) || !digits(&hms[6..8]) {
        return false;
    }
    let (Some(hour), Some(minute), Some(second)) = (
        hms[0..2].parse::<u8>().ok().filter(|&h| h <= 23),
        hms[3..5].parse::<u8>().ok().filter(|&m| m <= 59),
        hms[6..8].parse::<u8>().ok().filter(|&s| s <= 60),
    ) else {
        return false;
    };
    // RFC 3339 §5.7: leap second 60 can only occur at 23:59 UTC.
    if second == 60 {
        let utc_minute =
            (i32::from(hour) * 60 + i32::from(minute) - offset_minutes).rem_euclid(24 * 60);
        return utc_minute == 23 * 60 + 59;
    }
    true
}

/// Below this active-run count, a linear scan avoids allocating and hashing a
/// lookup set on the common small-list path.
const LINEAR_DIFF_LIMIT: usize = 16;

fn departed_runs(previous: Vec<Run>, current: &[Run]) -> Vec<Run> {
    if previous.is_empty() {
        return Vec::new();
    }
    if current.is_empty() {
        return previous.into_iter().take(LOOKUPS).collect();
    }
    if previous.len() <= LINEAR_DIFF_LIMIT || current.len() <= LINEAR_DIFF_LIMIT {
        return previous
            .into_iter()
            .filter(|run| current.iter().all(|now| now.run_id != run.run_id))
            .take(LOOKUPS)
            .collect();
    }
    let mut active = HashSet::with_capacity(current.len());
    for run in current {
        active.insert(run.run_id.as_str());
    }
    previous
        .into_iter()
        .filter(|run| !active.contains(run.run_id.as_str()))
        .take(LOOKUPS)
        .collect()
}

#[cfg(test)]
mod tests;
