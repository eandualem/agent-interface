//! Bounded read-only message history through the private Backbone API.
//! Logical messages retain their original text; delivery evidence and discussion
//! are separate. The client never reads the claiming inbox as history.

use serde::Deserialize;
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const LIMIT: usize = 4 * 1024 * 1024;
const PAGES: usize = 20;

/// Why the history cannot currently be read. No response body is exposed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Backbone could not provide the history: it answered with an unexpected status.
    Unavailable,
    /// This specific retained record no longer exists.
    Missing,
    /// Backbone answered that this app may not read the history.
    Forbidden,
    /// Invalid or oversized provider data.
    Unreadable,
    /// The captured profile connection refused or failed this read.
    Connection(crate::profiles::Error),
}

impl Error {
    /// Safe text for an unavailable or stale view.
    pub fn message(self) -> &'static str {
        match self {
            Self::Unavailable => "Agent Backbone could not provide the interaction history.",
            Self::Missing => "This message is no longer retained by Agent Backbone.",
            Self::Forbidden => "Agent Backbone did not let this app read the interaction history.",
            Self::Unreadable => "Agent Backbone returned unreadable interaction history.",
            Self::Connection(
                crate::profiles::Error::BindingRequired | crate::profiles::Error::BindingMismatch,
            ) => "The original Agent Backbone profile binding was refused.",
            Self::Connection(_) => "The original Agent Backbone profile is unavailable.",
        }
    }
}

/// One provider-bound read, keeping summary and ledger on the same snapshot.
#[derive(Clone, Debug)]
pub struct Snapshot {
    /// Every agent's retained message counts and activity marks.
    pub summary: Summary,
    /// The selected agent's messages; absent on the agent list.
    pub history: Option<InteractionPage>,
    /// Independently sampled state; an unavailable read never hides messages.
    pub states: Option<StateSpanPage>,
    /// Why state context is missing on this read.
    pub state_error: Option<Error>,
    summary_at: Instant,
    client: Client,
}

impl Snapshot {
    /// Full origin of the read.
    pub fn identity(&self) -> &crate::profiles::Identity {
        self.client.identity()
    }

    /// When `summary` was obtained from the provider (not when later pages finished).
    pub fn summary_fetched_at(&self) -> Instant {
        self.summary_at
    }

    /// Read retained detail with this snapshot's original connection.
    pub fn detail(&self, id: &str) -> Result<Interaction, Error> {
        self.client.detail(id)
    }
}

/// Interaction history and details pinned to one verified profile connection.
#[derive(Clone)]
pub struct Client {
    connection: crate::profiles::Connection,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("identity", self.identity())
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Retain the verified connection for every follow-up request.
    pub fn new(connection: crate::profiles::Connection) -> Self {
        Self { connection }
    }

    /// Origin to check before applying deferred results.
    pub fn identity(&self) -> &crate::profiles::Identity {
        self.connection.identity()
    }

    /// Read bounded history and retain this connection on the returned snapshot.
    pub fn read(&self, since: &str, until: &str, agent: Option<&str>) -> Result<Snapshot, Error> {
        read_using(self, since, until, agent)
    }

    /// Read only the bounded summary for a window (used for lightweight quiet-poll probing).
    pub fn read_summary_while(
        &self,
        since: &str,
        until: &str,
        live: &(dyn Fn() -> bool + Sync),
    ) -> Result<(Summary, Instant), Error> {
        let bounds = format!("since={}&until={}", quote(since)?, quote(until)?);
        let summary = fetch_summary(self, &bounds, live)?;
        Ok((summary, Instant::now()))
    }

    /// Read the first page of bounded history and observed state spans,
    /// reusing `reuse_summary` (and its snapshot token + original fetch time)
    /// when provided on the same window. Falls back to a fresh summary if the
    /// reused snapshot is rejected by the provider.
    pub fn read_first_page(
        &self,
        since: &str,
        until: &str,
        agent: Option<&str>,
        reuse_summary: Option<(&Summary, Instant)>,
    ) -> Result<Snapshot, Error> {
        read_first_page_using(self, since, until, agent, reuse_summary, &|| true)
    }

    /// As [`Self::read_first_page`], stopping waiting/subsequent reads once
    /// `live()` returns `false`.
    pub fn read_first_page_while(
        &self,
        since: &str,
        until: &str,
        agent: Option<&str>,
        reuse_summary: Option<(&Summary, Instant)>,
        live: &(dyn Fn() -> bool + Sync),
    ) -> Result<Snapshot, Error> {
        read_first_page_using(self, since, until, agent, reuse_summary, live)
    }

    /// Drain any remaining history and state-span pages on the same snapshot
    /// up to the client page bound. Returns immediately when already complete.
    pub fn continue_snapshot(
        &self,
        since: &str,
        until: &str,
        agent: Option<&str>,
        snapshot: Snapshot,
    ) -> Result<Snapshot, Error> {
        continue_snapshot_using(self, since, until, agent, snapshot, &|| true)
    }

    /// As [`Self::continue_snapshot`], stopping between page requests once
    /// `live()` returns `false` so obsolete continuations stop immediately.
    pub fn continue_snapshot_while(
        &self,
        since: &str,
        until: &str,
        agent: Option<&str>,
        snapshot: Snapshot,
        live: &(dyn Fn() -> bool + Sync),
    ) -> Result<Snapshot, Error> {
        continue_snapshot_using(self, since, until, agent, snapshot, live)
    }

    /// Read one record and its evidence pages on the same captured connection.
    pub fn detail(&self, id: &str) -> Result<Interaction, Error> {
        self.detail_while(id, &|| true)
    }

    /// Read one record and its evidence pages while `live()` remains `true`,
    /// stopping between evidence pages when the reader closes or hides.
    pub fn detail_while(
        &self,
        id: &str,
        live: &(dyn Fn() -> bool + Sync),
    ) -> Result<Interaction, Error> {
        detail_using(self, id, live)
    }
}

impl Client {
    fn get_while<T: serde::de::DeserializeOwned + Versioned>(
        &self,
        path: &str,
        detail: bool,
        live: &dyn Fn() -> bool,
    ) -> Result<T, Error> {
        if !live() {
            return Err(Error::Unavailable);
        }
        let response = self
            .connection
            .read_while(path, LIMIT, Duration::from_secs(15), live)
            .map_err(Error::Connection)?;
        if !live() {
            return Err(Error::Unavailable);
        }
        decoded(response.status, &response.body, detail)
    }
}

/// Optional `schema_version` field decoded in the same pass as the payload.
/// Transparent to `PartialEq` so list items (without `schema_version`) and
/// detail responses (with `schema_version: 1`) remain equal when identical.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(transparent)]
struct WireVersion(Option<u32>);

impl PartialEq for WireVersion {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

trait Versioned {
    fn schema_version(&self) -> Option<u32>;
}

/// An absent route and an absent record are told apart by `detail`.
fn decoded<T: serde::de::DeserializeOwned + Versioned>(
    status: u16,
    body: &[u8],
    detail: bool,
) -> Result<T, Error> {
    match status {
        200 => parse(body),
        404 if detail => Err(Error::Missing),
        401 | 403 => Err(Error::Forbidden),
        422 => Err(Error::Unreadable),
        _ => Err(Error::Unavailable),
    }
}

fn parse<T: serde::de::DeserializeOwned + Versioned>(body: &[u8]) -> Result<T, Error> {
    if body.len() > LIMIT || !crate::views::is_json_object(body) || !crate::within_depth(body) {
        return Err(Error::Unreadable);
    }
    let decoded: T = serde_json::from_slice(body).map_err(|_| Error::Unreadable)?;
    if decoded.schema_version().is_some_and(|v| v != 1) {
        return Err(Error::Unreadable);
    }
    Ok(decoded)
}

fn quote(text: &str) -> Result<String, Error> {
    if text.len() > 4096 || text.chars().any(char::is_control) {
        return Err(Error::Unreadable);
    }
    Ok(crate::views::encode(text))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn id_path(id: &str) -> Result<String, Error> {
    if !valid_id(id) {
        return Err(Error::Unreadable);
    }
    Ok(format!("/api/interactions/{id}"))
}

fn has_duplicate_ids(items: &[Interaction]) -> bool {
    let mut ids: HashSet<&str> = HashSet::with_capacity(items.len());
    items.iter().any(|item| !ids.insert(item.id.as_str()))
}

fn fetch_summary(client: &Client, bounds: &str, live: &dyn Fn() -> bool) -> Result<Summary, Error> {
    let summary: Summary =
        client.get_while(&format!("/api/interactions/summary?{bounds}"), false, live)?;
    validate_coverage(&summary.coverage)?;
    for item in &summary.items {
        validate_actor(&item.agent)?;
        if item.ticks.len() > 200
            || item.latest.as_ref().is_some_and(|at| !valid_time(&at.time))
            || item
                .previous
                .as_ref()
                .is_some_and(|at| !valid_time(&at.time))
            || item.ticks.iter().any(|tick| !valid_time(&tick.time))
        {
            return Err(Error::Unreadable);
        }
    }
    Ok(summary)
}

fn history_base_path(bounds: &str, agent: &str, snapshot: &str) -> Result<String, Error> {
    Ok(format!(
        "/api/interactions?{bounds}&agent_id={}&direction=both&limit=200&snapshot={}",
        quote(agent)?,
        quote(snapshot)?
    ))
}

fn fetch_history_first_page(
    client: &Client,
    bounds: &str,
    agent: &str,
    summary_snapshot: &str,
    live: &dyn Fn() -> bool,
) -> Result<InteractionPage, Error> {
    let path = history_base_path(bounds, agent, summary_snapshot)?;
    let page: InteractionPage = client.get_while(&path, false, live)?;
    validate_page(&page)?;
    if page.snapshot != summary_snapshot || has_duplicate_ids(&page.items) {
        return Err(Error::Unreadable);
    }
    Ok(page)
}

fn drain_history_pages(
    client: &Client,
    bounds: &str,
    agent: &str,
    summary_snapshot: &str,
    mut all: InteractionPage,
    live: &(dyn Fn() -> bool + Sync),
) -> Result<InteractionPage, Error> {
    let path = history_base_path(bounds, agent, summary_snapshot)?;
    let mut cursors = HashSet::new();
    let mut count = 1;
    while let Some(cursor) = all.next_cursor.take() {
        if !live() {
            all.next_cursor = Some(cursor);
            return Ok(all);
        }
        if count >= PAGES {
            all.coverage.truncated = true;
            all.next_cursor = Some(cursor);
            break;
        }
        if !cursors.insert(cursor.clone()) {
            return Err(Error::Unreadable);
        }
        let page: InteractionPage =
            client.get_while(&format!("{path}&cursor={}", quote(&cursor)?), false, live)?;
        validate_page(&page)?;
        if page.snapshot != all.snapshot || page.snapshot != summary_snapshot {
            return Err(Error::Unreadable);
        }
        all.items.extend(page.items);
        all.next_cursor = page.next_cursor;
        all.coverage.truncated |= page.coverage.truncated;
        count += 1;
    }
    if all.snapshot != summary_snapshot {
        return Err(Error::Unreadable);
    }
    if has_duplicate_ids(&all.items) {
        return Err(Error::Unreadable);
    }
    Ok(all)
}

fn state_spans_base_path(bounds: &str, agent: Option<&str>) -> Result<String, Error> {
    let mut path = format!("/api/interactions/state-spans?{bounds}&limit=500");
    if let Some(agent) = agent {
        path.push_str(&format!("&agent_id={}", quote(agent)?));
    }
    Ok(path)
}

fn fetch_state_spans_first_page(
    client: &Client,
    bounds: &str,
    agent: Option<&str>,
    live: &dyn Fn() -> bool,
) -> Result<StateSpanPage, Error> {
    let path = state_spans_base_path(bounds, agent)?;
    let page: StateSpanPage = client.get_while(&path, false, live)?;
    validate_states(&page)?;
    Ok(page)
}

fn drain_state_span_pages(
    client: &Client,
    bounds: &str,
    agent: Option<&str>,
    mut all: StateSpanPage,
    live: &(dyn Fn() -> bool + Sync),
) -> Result<StateSpanPage, Error> {
    if all.next_cursor.is_none() {
        return Ok(all);
    }
    let mut path = state_spans_base_path(bounds, agent)?;
    path.push_str(&format!("&snapshot={}", quote(&all.snapshot)?));
    let mut cursors = HashSet::new();
    for _ in 1..PAGES {
        let Some(cursor) = all.next_cursor.take() else {
            break;
        };
        if !live() {
            all.next_cursor = Some(cursor);
            return Ok(all);
        }
        if !cursors.insert(cursor.clone()) {
            return Err(Error::Unreadable);
        }
        let page: StateSpanPage =
            client.get_while(&format!("{path}&cursor={}", quote(&cursor)?), false, live)?;
        validate_states(&page)?;
        if page.snapshot != all.snapshot {
            return Err(Error::Unreadable);
        }
        all.items.extend(page.items);
        all.next_cursor = page.next_cursor;
    }
    if all.next_cursor.is_some() {
        all.coverage.reasons.push("client_page_limit".into());
    }
    Ok(all)
}

fn is_binding_refusal(error: &Error) -> bool {
    matches!(
        error,
        Error::Connection(
            crate::profiles::Error::BindingRequired | crate::profiles::Error::BindingMismatch
        )
    )
}

fn binding_refusal<T>(result: &Result<T, Error>) -> Option<Error> {
    match result {
        Err(error) if is_binding_refusal(error) => Some(*error),
        _ => None,
    }
}

fn classify_state_result(
    result: Result<StateSpanPage, Error>,
) -> Result<(Option<StateSpanPage>, Option<Error>), Error> {
    match result {
        Ok(page) => Ok((Some(page), None)),
        Err(error) if is_binding_refusal(&error) => Err(error),
        Err(error) => Ok((None, Some(error))),
    }
}

/// Read a summary and, when selected, a bounded complete ledger. Runs off the UI thread.
fn read_using(
    client: &Client,
    since: &str,
    until: &str,
    agent: Option<&str>,
) -> Result<Snapshot, Error> {
    let bounds = format!("since={}&until={}", quote(since)?, quote(until)?);
    let summary = fetch_summary(client, &bounds, &|| true)?;
    let summary_at = Instant::now();
    let history = if let Some(agent) = agent {
        let first = fetch_history_first_page(client, &bounds, agent, &summary.snapshot, &|| true)?;
        Some(drain_history_pages(
            client,
            &bounds,
            agent,
            &summary.snapshot,
            first,
            &|| true,
        )?)
    } else {
        None
    };
    let (states, state_error) = classify_state_result(state_spans(client, &bounds, agent))?;
    Ok(Snapshot {
        summary,
        history,
        states,
        state_error,
        summary_at,
        client: client.clone(),
    })
}

/// Read only the first page of history and state spans, parallelizing
/// independent requests so the UI paints after 1–2 RTTs instead of draining up
/// to 40 sequential pages first.
fn read_first_page_using(
    client: &Client,
    since: &str,
    until: &str,
    agent: Option<&str>,
    reuse_summary: Option<(&Summary, Instant)>,
    live: &(dyn Fn() -> bool + Sync),
) -> Result<Snapshot, Error> {
    if !live() {
        return Err(Error::Unavailable);
    }
    let bounds = format!("since={}&until={}", quote(since)?, quote(until)?);
    if let (None, Some((reused, reused_at))) = (agent, reuse_summary) {
        let states_res = fetch_state_spans_first_page(client, &bounds, None, live);
        let (states, state_error) = classify_state_result(states_res)?;
        return Ok(Snapshot {
            summary: reused.clone(),
            history: None,
            states,
            state_error,
            summary_at: reused_at,
            client: client.clone(),
        });
    }
    if let (Some(agent), Some((reused, reused_at))) = (agent, reuse_summary) {
        let (history_res, states_res) = std::thread::scope(|scope| {
            let states_handle =
                scope.spawn(|| fetch_state_spans_first_page(client, &bounds, Some(agent), live));
            let history_res =
                fetch_history_first_page(client, &bounds, agent, &reused.snapshot, live);
            let states_res = states_handle.join().unwrap_or(Err(Error::Unavailable));
            (history_res, states_res)
        });
        if let Some(refusal) =
            binding_refusal(&history_res).or_else(|| binding_refusal(&states_res))
        {
            return Err(refusal);
        }
        if !live() {
            return Err(Error::Unavailable);
        }
        match history_res {
            Ok(history) => {
                let (states, state_error) = classify_state_result(states_res)?;
                return Ok(Snapshot {
                    summary: reused.clone(),
                    history: Some(history),
                    states,
                    state_error,
                    summary_at: reused_at,
                    client: client.clone(),
                });
            }
            // Only a rejected or expired snapshot token (422 -> Unreadable)
            // falls back to a fresh summary; binding refusals, authorization,
            // transport, and ordinary unavailable errors propagate directly.
            Err(Error::Unreadable) => {
                let summary = fetch_summary(client, &bounds, live)?;
                let summary_at = Instant::now();
                let history =
                    fetch_history_first_page(client, &bounds, agent, &summary.snapshot, live)?;
                let (states, state_error) = classify_state_result(states_res)?;
                return Ok(Snapshot {
                    summary,
                    history: Some(history),
                    states,
                    state_error,
                    summary_at,
                    client: client.clone(),
                });
            }
            Err(error) => return Err(error),
        }
    }

    let ((summary_res, summary_at), states_res) = std::thread::scope(|scope| {
        let states_handle =
            scope.spawn(|| fetch_state_spans_first_page(client, &bounds, agent, live));
        let summary_res = fetch_summary(client, &bounds, live);
        let summary_at = Instant::now();
        let states_res = states_handle.join().unwrap_or(Err(Error::Unavailable));
        ((summary_res, summary_at), states_res)
    });
    if let Some(refusal) = binding_refusal(&summary_res).or_else(|| binding_refusal(&states_res)) {
        return Err(refusal);
    }
    if !live() {
        return Err(Error::Unavailable);
    }
    let summary = summary_res?;
    let history = if let Some(agent) = agent {
        Some(fetch_history_first_page(
            client,
            &bounds,
            agent,
            &summary.snapshot,
            live,
        )?)
    } else {
        None
    };
    let (states, state_error) = classify_state_result(states_res)?;
    Ok(Snapshot {
        summary,
        history,
        states,
        state_error,
        summary_at,
        client: client.clone(),
    })
}

fn continue_snapshot_using(
    client: &Client,
    since: &str,
    until: &str,
    agent: Option<&str>,
    mut snapshot: Snapshot,
    live: &(dyn Fn() -> bool + Sync),
) -> Result<Snapshot, Error> {
    let history_more = snapshot
        .history
        .as_ref()
        .is_some_and(|page| page.next_cursor.is_some());
    let states_more = snapshot
        .states
        .as_ref()
        .is_some_and(|page| page.next_cursor.is_some());
    if (!history_more && !states_more) || !live() {
        return Ok(snapshot);
    }
    let bounds = format!("since={}&until={}", quote(since)?, quote(until)?);
    let summary_snapshot = snapshot.summary.snapshot.clone();
    let history_page = if history_more {
        snapshot.history.take()
    } else {
        None
    };
    let states_page = if states_more {
        snapshot.states.take()
    } else {
        None
    };
    let refused = AtomicBool::new(false);
    let active = || live() && !refused.load(Ordering::Relaxed);
    let (history_res, states_res) = std::thread::scope(|scope| {
        let states_handle = scope.spawn(|| {
            states_page.map(|page| {
                let res = drain_state_span_pages(client, &bounds, agent, page, &active);
                if binding_refusal(&res).is_some() {
                    refused.store(true, Ordering::Relaxed);
                }
                res
            })
        });
        let history_res = match (history_page, agent) {
            (Some(page), Some(agent)) => {
                let res =
                    drain_history_pages(client, &bounds, agent, &summary_snapshot, page, &active);
                if binding_refusal(&res).is_some() {
                    refused.store(true, Ordering::Relaxed);
                }
                Some(res)
            }
            (page, _) => page.map(Ok),
        };
        let states_res = states_handle
            .join()
            .unwrap_or(Some(Err(Error::Unavailable)));
        (history_res, states_res)
    });
    if let Some(refusal) = history_res
        .as_ref()
        .and_then(binding_refusal)
        .or_else(|| states_res.as_ref().and_then(binding_refusal))
    {
        return Err(refusal);
    }
    if let Some(res) = history_res {
        snapshot.history = Some(res?);
    }
    if let Some(res) = states_res {
        let (states, state_error) = classify_state_result(res)?;
        snapshot.states = states;
        snapshot.state_error = state_error;
    }
    Ok(snapshot)
}

fn state_spans(client: &Client, bounds: &str, agent: Option<&str>) -> Result<StateSpanPage, Error> {
    let first = fetch_state_spans_first_page(client, bounds, agent, &|| true)?;
    drain_state_span_pages(client, bounds, agent, first, &|| true)
}

fn validate_states(page: &StateSpanPage) -> Result<(), Error> {
    if page.items.len() > 500
        || !valid_time(&page.coverage.since)
        || !valid_time(&page.coverage.until)
        || !page.coverage.unknown_outside_returned_spans
        || !page.coverage.legacy_name_only_excluded
    {
        return Err(Error::Unreadable);
    }
    for span in &page.items {
        let start = crate::views::epoch_seconds(&span.since).ok_or(Error::Unreadable)?;
        let end = crate::views::epoch_seconds(&span.until).ok_or(Error::Unreadable)?;
        if span.agent_id.is_empty()
            || start > end
            || span.time_basis != "observed"
            || !valid_time(&span.first_observed_at)
            || !valid_time(&span.last_observed_at)
        {
            return Err(Error::Unreadable);
        }
    }
    Ok(())
}

fn detail_using(
    client: &Client,
    id: &str,
    live: &(dyn Fn() -> bool + Sync),
) -> Result<Interaction, Error> {
    let path = id_path(id)?;
    let mut item: Interaction = client.get_while(&path, true, live)?;
    validate_record(&item)?;
    if item.id != id {
        return Err(Error::Unreadable);
    }
    let refused = AtomicBool::new(false);
    let active = || !refused.load(Ordering::Relaxed) && live();
    let drain_attempts = |mut attempts: AttemptPage| -> Result<AttemptPage, Error> {
        let mut cursors = HashSet::new();
        for _ in 1..PAGES {
            if refused.load(Ordering::Relaxed) {
                return Ok(attempts);
            }
            if !live() {
                return Err(Error::Unavailable);
            }
            let Some(cursor) = attempts.next_cursor.take() else {
                break;
            };
            if !cursors.insert(cursor.clone()) {
                return Err(Error::Unreadable);
            }
            let page: AttemptPage = match client.get_while(
                &format!("{path}/attempts?limit=200&cursor={}", quote(&cursor)?),
                true,
                &active,
            ) {
                Ok(page) => page,
                Err(error) => {
                    if is_binding_refusal(&error) {
                        refused.store(true, Ordering::Relaxed);
                    }
                    return Err(error);
                }
            };
            if page.items.len() > 200 {
                return Err(Error::Unreadable);
            }
            attempts.items.extend(page.items);
            attempts.next_cursor = page.next_cursor;
        }
        Ok(attempts)
    };
    let drain_events = |mut lifecycle: EventPage| -> Result<EventPage, Error> {
        let mut cursors = HashSet::new();
        for _ in 1..PAGES {
            if refused.load(Ordering::Relaxed) {
                return Ok(lifecycle);
            }
            if !live() {
                return Err(Error::Unavailable);
            }
            let Some(cursor) = lifecycle.next_cursor.take() else {
                break;
            };
            if !cursors.insert(cursor.clone()) {
                return Err(Error::Unreadable);
            }
            let page: EventPage = match client.get_while(
                &format!("{path}/events?limit=200&cursor={}", quote(&cursor)?),
                true,
                &active,
            ) {
                Ok(page) => page,
                Err(error) => {
                    if is_binding_refusal(&error) {
                        refused.store(true, Ordering::Relaxed);
                    }
                    return Err(error);
                }
            };
            if page.items.len() > 200 {
                return Err(Error::Unreadable);
            }
            lifecycle.items.extend(page.items);
            lifecycle.next_cursor = page.next_cursor;
        }
        Ok(lifecycle)
    };
    if item.attempts.next_cursor.is_some() && item.lifecycle.next_cursor.is_some() {
        let attempts = std::mem::take(&mut item.attempts);
        let lifecycle = std::mem::take(&mut item.lifecycle);
        let (attempts_res, events_res) = std::thread::scope(|scope| {
            let events_handle = scope.spawn(|| drain_events(lifecycle));
            let attempts_res = drain_attempts(attempts);
            let events_res = events_handle.join().unwrap_or(Err(Error::Unavailable));
            (attempts_res, events_res)
        });
        if let Some(refusal) =
            binding_refusal(&attempts_res).or_else(|| binding_refusal(&events_res))
        {
            return Err(refusal);
        }
        item.attempts = attempts_res?;
        item.lifecycle = events_res?;
    } else if item.attempts.next_cursor.is_some() {
        let attempts = std::mem::take(&mut item.attempts);
        item.attempts = drain_attempts(attempts)?;
    } else if item.lifecycle.next_cursor.is_some() {
        let lifecycle = std::mem::take(&mut item.lifecycle);
        item.lifecycle = drain_events(lifecycle)?;
    }
    if !live() {
        return Err(Error::Unavailable);
    }
    validate_record(&item)?;
    Ok(item)
}

fn valid_time(text: &str) -> bool {
    crate::views::epoch_seconds(text).is_some()
}

fn validate_actor(actor: &Actor) -> Result<(), Error> {
    if !matches!(
        actor.kind.as_str(),
        "agent" | "owner" | "external" | "unknown"
    ) || (actor.kind == "agent" && actor.id.as_deref().is_none_or(str::is_empty))
        || (actor.kind == "unknown" && actor.id.is_some())
    {
        return Err(Error::Unreadable);
    }
    Ok(())
}
fn validate_coverage(coverage: &Coverage) -> Result<(), Error> {
    let since = crate::views::epoch_seconds(&coverage.since).ok_or(Error::Unreadable)?;
    let until = crate::views::epoch_seconds(&coverage.until).ok_or(Error::Unreadable)?;
    if since >= until
        || !valid_time(&coverage.as_of)
        || [
            &coverage.capture_started_at,
            &coverage.retained_from,
            &coverage.body_retained_from,
        ]
        .into_iter()
        .flatten()
        .any(|time| !valid_time(time))
    {
        return Err(Error::Unreadable);
    }
    for interval in &coverage.message_intervals {
        let a = crate::views::epoch_seconds(&interval.since).ok_or(Error::Unreadable)?;
        let b = crate::views::epoch_seconds(&interval.until).ok_or(Error::Unreadable)?;
        if a >= b || interval.completeness != "complete_within_declared_scope" {
            return Err(Error::Unreadable);
        }
    }
    Ok(())
}
fn validate_page(page: &InteractionPage) -> Result<(), Error> {
    validate_coverage(&page.coverage)?;
    if page.items.len() > 200 {
        return Err(Error::Unreadable);
    }
    for item in &page.items {
        validate_record(item)?;
    }
    Ok(())
}
fn validate_record(item: &Interaction) -> Result<(), Error> {
    if !valid_id(&item.id) {
        return Err(Error::Unreadable);
    }
    validate_actor(&item.sender)?;
    validate_actor(&item.recipient)?;
    if !valid_time(&item.accepted_at)
        || !valid_time(&item.last_event_at)
        || item
            .status
            .observed_at
            .as_ref()
            .is_some_and(|at| !valid_time(at))
        || !matches!(item.body.level.as_str(), "full" | "excerpt" | "unavailable")
        || (item.body.level == "full" && item.body.text.is_none())
        || item
            .lifecycle
            .items
            .iter()
            .any(|event| !valid_time(&event.time))
        || item.attempts.items.iter().any(|attempt| {
            !valid_time(&attempt.recorded_at)
                || attempt
                    .settled_at
                    .as_ref()
                    .is_some_and(|at| !valid_time(at))
        })
    {
        return Err(Error::Unreadable);
    }
    if let Some(entry) = &item.conversation_entry
        && (!valid_time(&entry.created_at)
            || entry.artifact_id.is_empty()
            || entry.entry_id == 0
            || (entry.kind == "interaction"
                && entry.anchored_interaction_id.as_deref() != Some(entry.artifact_id.as_str())))
    {
        return Err(Error::Unreadable);
    }
    if item.conversation.supported
        && (item.conversation.kind != "interaction" || item.conversation.artifact_id != item.id)
    {
        return Err(Error::Unreadable);
    }
    for recipient in &item.conversation.recipients {
        validate_actor(recipient)?;
        if recipient.kind != "agent"
            || (recipient.id != item.sender.id && recipient.id != item.recipient.id)
        {
            return Err(Error::Unreadable);
        }
    }
    Ok(())
}

/// Actor from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Actor {
    /// Kind.
    pub kind: String,
    /// Id.
    pub id: Option<String>,
    /// Name.
    pub name: String,
    /// Name at capture.
    pub name_at_capture: String,
    /// Attribution.
    pub attribution: String,
    /// Retired.
    #[serde(default)]
    pub retired: bool,
}

/// Body from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Body {
    /// Level.
    pub level: String,
    /// Text.
    pub text: Option<String>,
    /// Reason.
    pub reason: Option<String>,
    /// Format.
    #[serde(default)]
    pub format: String,
}

/// Status from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Status {
    /// Value.
    pub value: String,
    /// Observed at.
    pub observed_at: Option<String>,
    /// Evidence.
    pub evidence: String,
    /// Delivered.
    pub delivered: bool,
}

/// RelationTarget from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RelationTarget {
    /// Kind.
    pub kind: String,
    /// Id.
    pub id: String,
    /// Artifact kind.
    #[serde(default)]
    pub artifact_kind: Option<String>,
    /// Entry id.
    #[serde(default)]
    pub entry_id: Option<u64>,
}

/// Relation from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Relation {
    /// Actual recorded origin, including a reverse link projected onto its target.
    #[serde(default)]
    pub source_interaction_id: Option<String>,
    /// Type.
    #[serde(rename = "type")]
    pub relation: String,
    /// Target.
    pub target: RelationTarget,
    /// Recorded at.
    pub recorded_at: String,
    /// Provenance.
    pub provenance: String,
}

/// LifecycleEvent from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct LifecycleEvent {
    /// Id.
    pub id: String,
    /// Kind.
    pub kind: String,
    /// Time.
    pub time: String,
    /// Time basis.
    pub time_basis: String,
    /// Outcome.
    pub outcome: Option<String>,
    /// Attempt id.
    pub attempt_id: Option<String>,
    /// Source.
    pub source: String,
}

/// Attempt from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Attempt {
    /// Id.
    pub id: String,
    /// Operation id.
    pub operation_id: String,
    /// Delivery id.
    pub delivery_id: Option<u64>,
    /// Queue id.
    pub queue_id: Option<u64>,
    /// Outcome.
    pub outcome: String,
    /// Source.
    pub source: String,
    /// Recorded at.
    pub recorded_at: String,
    /// Settled at.
    pub settled_at: Option<String>,
}

/// AttemptPage from the version-one interaction projection.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct AttemptPage {
    #[serde(default)]
    schema_version: WireVersion,
    /// Items.
    #[serde(deserialize_with = "object_items")]
    pub items: Vec<Attempt>,
    /// Next cursor.
    pub next_cursor: Option<String>,
}

impl Versioned for AttemptPage {
    fn schema_version(&self) -> Option<u32> {
        self.schema_version.0
    }
}

/// EventPage from the version-one interaction projection.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct EventPage {
    #[serde(default)]
    schema_version: WireVersion,
    /// Items.
    #[serde(deserialize_with = "object_items")]
    pub items: Vec<LifecycleEvent>,
    /// Next cursor.
    pub next_cursor: Option<String>,
}

impl Versioned for EventPage {
    fn schema_version(&self) -> Option<u32> {
        self.schema_version.0
    }
}

/// ConversationCapability from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ConversationCapability {
    /// Supported.
    pub supported: bool,
    /// Kind.
    #[serde(default)]
    pub kind: String,
    /// Artifact id.
    pub artifact_id: String,
    /// Recipients.
    pub recipients: Vec<Actor>,
    /// Reason.
    pub reason: Option<String>,
    /// Total.
    pub total: u64,
    /// Last entry at.
    pub last_entry_at: Option<String>,
}

/// Require embedded evidence pages (`attempts` / `lifecycle`) to be JSON
/// objects rather than positional arrays like `[1,[],null]`.
fn object_page<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let raw = <&serde_json::value::RawValue>::deserialize(deserializer)?;
    if !crate::views::is_json_object(raw.get().as_bytes()) {
        return Err(serde::de::Error::custom("expected JSON object"));
    }
    serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)
}

/// Require every element of a page's `items` array to be a JSON object rather
/// than a positional array like `[1,"id",...]`.
fn object_items<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let raw_items = Vec::<&serde_json::value::RawValue>::deserialize(deserializer)?;
    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        if !crate::views::is_json_object(raw.get().as_bytes()) {
            return Err(serde::de::Error::custom("expected JSON object item"));
        }
        items.push(serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)?);
    }
    Ok(items)
}

/// Interaction from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Interaction {
    #[serde(default)]
    schema_version: WireVersion,
    /// Id.
    pub id: String,
    /// Operation id.
    pub operation_id: String,
    /// Accepted at.
    pub accepted_at: String,
    /// Last event at.
    pub last_event_at: String,
    /// Kind.
    pub kind: String,
    /// Sender.
    pub sender: Actor,
    /// Recipient.
    pub recipient: Actor,
    /// Original target.
    pub original_target: String,
    /// Preview.
    pub preview: String,
    /// Body.
    pub body: Body,
    /// Status.
    pub status: Status,
    /// Attempt count.
    pub attempt_count: u64,
    /// Attempts.
    #[serde(deserialize_with = "object_page")]
    pub attempts: AttemptPage,
    /// Lifecycle.
    #[serde(deserialize_with = "object_page")]
    pub lifecycle: EventPage,
    /// Relations.
    pub relations: Vec<Relation>,
    /// More referring records exist than the bounded projection returned.
    #[serde(default)]
    pub relations_truncated: bool,
    /// Conversation.
    pub conversation: ConversationCapability,
    /// An actual captured discussion entry, never reconstructed from counts.
    #[serde(default)]
    pub conversation_entry: Option<ConversationEntryMetadata>,
}

impl Versioned for Interaction {
    fn schema_version(&self) -> Option<u32> {
        self.schema_version.0
    }
}

/// Coverage from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Coverage {
    /// Since.
    pub since: String,
    /// Until.
    pub until: String,
    /// Capture started at.
    pub capture_started_at: Option<String>,
    /// Retained from.
    pub retained_from: Option<String>,
    /// Uniform full-body retention; never used as the history edge.
    #[serde(default)]
    pub body_retained_from: Option<String>,
    /// As of.
    pub as_of: String,
    /// Completeness.
    pub completeness: String,
    /// Reasons.
    pub reasons: Vec<String>,
    /// Declared scope.
    pub declared_scope: Vec<String>,
    /// Truncated.
    pub truncated: bool,
    /// State history.
    #[serde(default)]
    pub state_history: String,
    /// Verified message capture intervals for quiet-row assertions.
    #[serde(default)]
    pub message_intervals: Vec<MessageCoverageInterval>,
    /// Declared population whose absence may be shown as quiet.
    #[serde(default)]
    pub quiet_scope: String,
}

/// InteractionPage from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct InteractionPage {
    /// Version of the read projection.
    pub schema_version: u32,
    /// Items.
    #[serde(deserialize_with = "object_items")]
    pub items: Vec<Interaction>,
    /// Next cursor.
    pub next_cursor: Option<String>,
    /// Snapshot.
    pub snapshot: String,
    /// Coverage.
    pub coverage: Coverage,
}

impl Versioned for InteractionPage {
    fn schema_version(&self) -> Option<u32> {
        Some(self.schema_version)
    }
}

/// Counts from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Counts {
    /// Sent.
    pub sent: u64,
    /// Received.
    pub received: u64,
    /// Not delivered.
    pub not_delivered: u64,
}

/// Tick from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Tick {
    /// Interaction id.
    pub interaction_id: String,
    /// Direction.
    pub direction: String,
    /// Time.
    pub time: String,
    /// Time basis.
    pub time_basis: String,
    /// Delivered.
    pub delivered: bool,
}

/// LastInteraction from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct LastInteraction {
    /// Id.
    pub id: String,
    /// Time.
    pub time: String,
}

/// AgentSummary from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct AgentSummary {
    /// Agent.
    pub agent: Actor,
    /// Runtime.
    pub runtime: String,
    /// State.
    pub state: String,
    /// Reason.
    pub reason: Option<String>,
    /// Counts.
    pub counts: Counts,
    /// Counterparties.
    pub counterparties: Vec<Actor>,
    /// Latest.
    pub latest: Option<LastInteraction>,
    /// Previous.
    pub previous: Option<LastInteraction>,
    /// Ticks.
    pub ticks: Vec<Tick>,
    /// Ticks truncated.
    pub ticks_truncated: bool,
    /// Conversation supported.
    pub conversation_supported: bool,
}

/// Summary from the version-one interaction projection.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Summary {
    /// Version of the read projection.
    pub schema_version: u32,
    /// Items.
    #[serde(deserialize_with = "object_items")]
    pub items: Vec<AgentSummary>,
    /// Snapshot.
    pub snapshot: String,
    /// Coverage.
    pub coverage: Coverage,
    /// Conversation supported.
    pub conversation_supported: bool,
}

impl Versioned for Summary {
    fn schema_version(&self) -> Option<u32> {
        Some(self.schema_version)
    }
}

/// Identity and context of a real captured conversation entry.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ConversationEntryMetadata {
    /// Artifact conversation kind.
    pub kind: String,
    /// Stable artifact identity.
    pub artifact_id: String,
    /// Stable entry identity within the provider.
    pub entry_id: u64,
    /// Message or an explicitly recorded artifact event.
    pub entry_kind: String,
    /// Entry creation time, independent of later delivery evidence.
    pub created_at: String,
    /// Owner, agent or system.
    pub author_type: String,
    /// Captured author registration, when present.
    pub author_id: String,
    /// Display name at capture.
    pub author_name: String,
    /// Actual addressed registration, when present.
    pub recipient_id: Option<String>,
    /// Captured recipient name.
    pub recipient_name: Option<String>,
    /// Explicitly recorded reply entry.
    pub in_reply_to: Option<u64>,
    /// Original structured artifact anchor; never interpreted as instructions.
    pub anchor: Option<serde_json::Value>,
    /// The immutable original when this is an interaction discussion.
    pub anchored_interaction_id: Option<String>,
}

/// A period of complete message capture within the declared paths.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct MessageCoverageInterval {
    /// Inclusive UTC start.
    pub since: String,
    /// Exclusive UTC end.
    pub until: String,
    /// Must be complete within the declared scope to support a quiet row.
    pub completeness: String,
}

/// A state span grounded in matching samples for one stable registration.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ObservedStateSpan {
    /// Stable observation-span identity.
    pub id: String,
    /// Registration identity, never a name-only join.
    pub agent_id: String,
    /// Name at the time of observation.
    pub name_at_observation: String,
    /// Inclusive start; a point observation may have no duration.
    pub since: String,
    /// End of observed coverage.
    pub until: String,
    /// Observed runtime state, not inferred from communication.
    pub state: String,
    /// Recorded explanation, if any.
    pub reason: Option<String>,
    /// First sample time.
    pub first_observed_at: String,
    /// Last sample time.
    pub last_observed_at: String,
    /// Actual samples supporting the span.
    pub observation_ids: Vec<String>,
    /// Matching samples or a single point observation.
    pub basis: String,
    /// This read uses observed time only.
    pub time_basis: String,
    /// Provider-recorded provenance labels.
    pub evidence: Vec<String>,
}

/// State sampling coverage is separate from message capture coverage.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct StateCoverage {
    /// Requested start.
    pub since: String,
    /// Requested end.
    pub until: String,
    /// Earliest retained stable-registration observation.
    pub retained_from: Option<String>,
    /// Sampled partial or unavailable; never continuous inferred history.
    pub completeness: String,
    /// Missing-coverage reasons.
    pub reasons: Vec<String>,
    /// Largest interval between samples the provider will bridge.
    pub max_sample_gap_seconds: u64,
    /// Legacy observations cannot be safely assigned by name.
    pub legacy_name_only_excluded: bool,
    /// Everything outside returned spans must stay unknown.
    pub unknown_outside_returned_spans: bool,
}

/// A bounded, independently snapshot-bound page of observed states.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct StateSpanPage {
    /// Wire version.
    pub schema_version: u32,
    /// Explicit spans, each carrying its stable agent identity.
    #[serde(deserialize_with = "object_items")]
    pub items: Vec<ObservedStateSpan>,
    /// Sampling coverage.
    pub coverage: StateCoverage,
    /// Token shared by this read's pages.
    pub snapshot: String,
    /// More retained observations exist when present.
    pub next_cursor: Option<String>,
}

impl Versioned for StateSpanPage {
    fn schema_version(&self) -> Option<u32> {
        Some(self.schema_version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_fixtures_preserve_originals_missing_text_identities_and_logical_counts() {
        let page: InteractionPage = parse(include_bytes!(
            "../tests/fixtures/interactions/history.json"
        ))
        .unwrap();
        assert_eq!(page.items[0].body.level, "full");
        assert_eq!(page.items[1].sender.kind, "owner");
        assert_eq!(page.items[2].sender.id, None);
        assert_eq!(page.items[2].body.level, "excerpt");
        assert!(!page.items[2].status.delivered);
        assert_eq!(page.items[0].relations[0].target.kind, "owner_request");
        assert_eq!(page.coverage.completeness, "partial");
        let detail: Interaction =
            parse(include_bytes!("../tests/fixtures/interactions/detail.json")).unwrap();
        assert_eq!(detail.body, page.items[0].body);
        let summary: Summary = parse(include_bytes!(
            "../tests/fixtures/interactions/summary.json"
        ))
        .unwrap();
        assert_eq!(summary.items[0].counts.received, 1);
        assert_eq!(summary.items[1].state, "offline");
        assert!(summary.items[1].latest.is_none());
        assert!(parse::<Summary>(b"{\"schema_version\":2}").is_err());
        assert!(parse::<Interaction>(b"{}").is_err());
        // Positional JSON array envelopes must be rejected for every interaction type.
        assert_eq!(parse::<AttemptPage>(b"[1,[],null]"), Err(Error::Unreadable));
        assert_eq!(parse::<EventPage>(b"[1,[],null]"), Err(Error::Unreadable));
        assert_eq!(
            parse::<Summary>(b"[1,[],\"s\",{},false]"),
            Err(Error::Unreadable)
        );
        assert_eq!(
            parse::<InteractionPage>(b"[1,[],null,\"s\",{}]"),
            Err(Error::Unreadable)
        );
        assert_eq!(
            parse::<StateSpanPage>(b"[1,[],{},\"s\",null]"),
            Err(Error::Unreadable)
        );
        assert_eq!(parse::<Interaction>(b"[]"), Err(Error::Unreadable));
        // Embedded positional evidence arrays must also be rejected in detail and history.
        let mut bad_detail: serde_json::Value =
            serde_json::from_slice(include_bytes!("../tests/fixtures/interactions/detail.json"))
                .unwrap();
        bad_detail["attempts"] = serde_json::json!([1, [], null]);
        assert_eq!(
            parse::<Interaction>(bad_detail.to_string().as_bytes()),
            Err(Error::Unreadable)
        );
        let mut bad_history: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../tests/fixtures/interactions/history.json"
        ))
        .unwrap();
        bad_history["items"][0]["lifecycle"] = serde_json::json!([1, [], null]);
        assert_eq!(
            parse::<InteractionPage>(bad_history.to_string().as_bytes()),
            Err(Error::Unreadable)
        );
        // Positional history items in an otherwise valid page must also be rejected.
        let mut positional_history: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../tests/fixtures/interactions/history.json"
        ))
        .unwrap();
        let item = positional_history["items"][0].clone();
        positional_history["items"] = serde_json::json!([[
            1,
            item["id"],
            item["operation_id"],
            item["accepted_at"],
            item["last_event_at"],
            item["kind"],
            item["sender"],
            item["recipient"],
            item["original_target"],
            item["preview"],
            item["body"],
            item["status"],
            item["attempt_count"],
            item["attempts"],
            item["lifecycle"],
            item["relations"],
            item.get("relations_truncated")
                .cloned()
                .unwrap_or(serde_json::json!(false)),
            item["conversation"],
            item.get("conversation_entry")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
        ]]);
        assert_eq!(
            parse::<InteractionPage>(positional_history.to_string().as_bytes()),
            Err(Error::Unreadable)
        );
        assert!(quote("unsafe\ncursor").is_err());
        assert_eq!(quote("a+b/c=").unwrap(), "a%2Bb%2Fc%3D");
        assert!(id_path("../inbox").is_err());
    }

    #[test]
    fn malformed_evidence_cannot_be_rendered_as_retained_text_or_a_new_recipient() {
        let valid: Interaction =
            parse(include_bytes!("../tests/fixtures/interactions/detail.json")).unwrap();
        assert_eq!(validate_record(&valid), Ok(()));
        let mut broken = valid.clone();
        broken.body.text = None;
        assert_eq!(validate_record(&broken), Err(Error::Unreadable));
        let mut broken = valid.clone();
        broken.accepted_at = "not a time".into();
        assert_eq!(validate_record(&broken), Err(Error::Unreadable));
        let mut broken = valid.clone();
        broken.conversation.artifact_id = "another-message".into();
        assert_eq!(validate_record(&broken), Err(Error::Unreadable));
        let mut broken = valid;
        broken.conversation.recipients[0].id = Some("unrelated-registration".into());
        assert_eq!(validate_record(&broken), Err(Error::Unreadable));
    }

    #[test]
    fn detail_maps_404_to_missing_record() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let server = crate::views::tests::serve_requests(listener, vec![(404, "{}".into())]);
        let client = Client::new(connection);
        assert_eq!(client.detail("ix-missing"), Err(Error::Missing));
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, "GET /api/interactions/ix-missing HTTP/1.1");
    }

    #[test]
    fn summary_maps_404_to_unavailable_service() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let server = crate::views::tests::serve_requests(listener, vec![(404, "{}".into())]);
        let client = Client::new(connection);
        assert_eq!(
            client
                .read("2026-10-27T00:00:00Z", "2026-10-27T01:00:00Z", None)
                .unwrap_err(),
            Error::Unavailable
        );
        server.join().unwrap();
    }

    #[test]
    fn read_rejects_snapshot_drift_across_history_pages() {
        let summary_str = include_str!("../tests/fixtures/interactions/summary.json");
        let summary_val: serde_json::Value = serde_json::from_str(summary_str).unwrap();
        let snapshot = summary_val["snapshot"].as_str().unwrap().to_owned();

        let mut page1: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/interactions/history.json"))
                .unwrap();
        page1["snapshot"] = serde_json::Value::String(snapshot);
        page1["next_cursor"] = serde_json::Value::String("page-2".into());

        // Use empty items on page2 so only snapshot drift (not duplicate-ID checking) rejects it.
        let mut page2 = page1.clone();
        page2["items"] = serde_json::json!([]);
        page2["snapshot"] = serde_json::Value::String("drifted-snapshot".into());
        page2["next_cursor"] = serde_json::Value::Null;

        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let server = crate::views::tests::serve_requests(
            listener,
            vec![
                (200, summary_str.to_owned()),
                (200, page1.to_string()),
                (200, page2.to_string()),
            ],
        );
        let client = Client::new(connection);
        let err = client
            .read(
                "2026-10-27T00:00:00Z",
                "2026-10-27T01:00:00Z",
                Some("agent-1"),
            )
            .unwrap_err();
        assert_eq!(err, Error::Unreadable);
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests[2].0.contains("cursor=page-2"));
    }

    #[test]
    fn read_first_page_reuses_summary_and_continues_on_same_snapshot() {
        let summary_str = include_str!("../tests/fixtures/interactions/summary.json");
        let summary: Summary = parse(summary_str.as_bytes()).unwrap();

        let mut page1: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/interactions/history.json"))
                .unwrap();
        page1["snapshot"] = serde_json::Value::String(summary.snapshot.clone());
        page1["next_cursor"] = serde_json::Value::String("page-2".into());

        let mut page2 = page1.clone();
        let mut item2 = page1["items"][0].clone();
        item2["id"] = serde_json::Value::String("99999999999999999999999999999999".into());
        item2["conversation"]["artifact_id"] =
            serde_json::Value::String("99999999999999999999999999999999".into());
        page2["items"] = serde_json::json!([item2]);
        page2["next_cursor"] = serde_json::Value::Null;

        let states_str = include_str!("../tests/fixtures/interactions/state-spans.json");

        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        listener.set_nonblocking(false).unwrap();
        let p1 = page1.to_string();
        let p2 = page2.to_string();
        let st = states_str.to_owned();
        let server = std::thread::spawn(move || {
            let mut paths = Vec::new();
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut stream, &mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let line = req.lines().next().unwrap_or_default().to_owned();
                let body = if line.contains("/api/interactions/state-spans") {
                    &st
                } else if line.contains("cursor=page-2") {
                    &p2
                } else if line.contains("/api/interactions?") {
                    &p1
                } else {
                    panic!("unexpected request (should not refetch summary): {line}");
                };
                paths.push(line);
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                std::io::Write::write_all(&mut stream, reply.as_bytes()).unwrap();
            }
            paths
        });

        let client = Client::new(connection);
        let first = client
            .read_first_page(
                "2026-10-27T00:00:00Z",
                "2026-10-27T01:00:00Z",
                Some("agent-1"),
                Some((&summary, Instant::now())),
            )
            .unwrap();
        assert_eq!(first.summary, summary);
        let first_count = first.history.as_ref().unwrap().items.len();
        assert_eq!(
            first.history.as_ref().unwrap().next_cursor.as_deref(),
            Some("page-2")
        );

        let full = client
            .continue_snapshot(
                "2026-10-27T00:00:00Z",
                "2026-10-27T01:00:00Z",
                Some("agent-1"),
                first,
            )
            .unwrap();
        assert_eq!(full.history.as_ref().unwrap().items.len(), first_count + 1);
        assert!(full.history.as_ref().unwrap().next_cursor.is_none());

        let paths = server.join().unwrap();
        assert_eq!(paths.len(), 3);
        assert!(
            paths
                .iter()
                .all(|p| !p.contains("/api/interactions/summary"))
        );
        assert!(paths.iter().any(|p| p.contains("cursor=page-2")));
    }

    #[test]
    fn parallel_binding_refusal_wins_over_ordinary_error_without_retrying() {
        let summary_str = include_str!("../tests/fixtures/interactions/summary.json");
        let summary: Summary = parse(summary_str.as_bytes()).unwrap();
        let mismatch = r#"{"detail":{"code":"binding_mismatch"}}"#;

        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        listener.set_nonblocking(false).unwrap();
        let server = std::thread::spawn(move || {
            let mut paths = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut stream, &mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let line = req.lines().next().unwrap_or_default().to_owned();
                let (status, body) = if line.contains("/api/interactions/state-spans") {
                    ("409 Conflict", mismatch)
                } else if line.contains("/api/interactions?") {
                    ("500 Internal Server Error", "{}")
                } else {
                    panic!("unexpected retry after binding refusal: {line}");
                };
                paths.push(line);
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                std::io::Write::write_all(&mut stream, reply.as_bytes()).unwrap();
            }
            paths
        });

        let client = Client::new(connection);
        let err = client
            .read_first_page(
                "2026-10-27T00:00:00Z",
                "2026-10-27T01:00:00Z",
                Some("agent-1"),
                Some((&summary, Instant::now())),
            )
            .unwrap_err();
        assert_eq!(
            err,
            Error::Connection(crate::profiles::Error::BindingMismatch)
        );
        let paths = server.join().unwrap();
        assert_eq!(paths.len(), 2);
    }
}
