//! Independent reviews the service keeps: `GET /api/reviews` lists them,
//! newest first and a page at a time, `GET /api/reviews/{review_id}` reads
//! one with its findings, and `POST /api/reviews/{review_id}/stop` stops one
//! still queued or running. Nothing here starts a review. A service has them
//! only when it lists `review_runs_v1` ([`Connection::reviews_listed`]).
//!
//! A list or record that does not decode is an error, never a row left out:
//! a missing review would read as one that did not happen.

use serde::Deserialize;

use super::{Connection, Error, successful};
use crate::{RESPONSE_LIMIT, StreamCancel, is_uuid, object, views::encode};

/// Reviews asked for in one page.
const PAGE: usize = 50;

/// Where a review stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Waiting to start.
    Queued,
    /// Under way.
    Running,
    /// Ran to its end, even if the service could not read the answer.
    Completed,
    /// Ended with an error.
    Failed,
    /// Stopped before it ended by itself.
    Cancelled,
    /// Ended without the service knowing how.
    Lost,
    /// A state this app doesn't know.
    #[serde(other)]
    Unknown,
}

impl State {
    /// Whether it can still be stopped.
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

/// What a reviewer concluded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Approves the change.
    Approve,
    /// Asks for changes first.
    RequestChanges,
    /// A verdict this app doesn't know, which is never an approval.
    #[serde(other)]
    Unknown,
}

/// How grave a finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Must not land.
    Critical,
    /// Serious.
    High,
    /// Moderate.
    Medium,
    /// Small.
    Low,
    /// An observation.
    Info,
    /// A severity this app doesn't know.
    #[serde(other)]
    Unknown,
}

/// What the reviewer could do to check the change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verification {
    /// Read the source only.
    Static,
    /// Run tests and type checks too.
    Development,
    /// A mode this app doesn't know.
    #[serde(other)]
    Unknown,
}

/// Who asked for a review.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Requester {
    /// The name when it was asked for.
    pub name: String,
    /// The agent's registration; none for the owner.
    pub agent_id: Option<String>,
}

/// The review policy a review followed.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Policy {
    /// The version pinned for it, when recorded.
    pub version_id: Option<String>,
}

/// Tokens a review used. The four kinds add up to the total.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Usage {
    /// Input not read from the cache.
    pub input_tokens: u64,
    /// Input read from the cache.
    pub cache_read_tokens: u64,
    /// Input written to the cache.
    pub cache_write_tokens: u64,
    /// Output, with any reasoning.
    pub output_tokens: u64,
    /// The part of the output that was reasoning, when reported.
    pub reasoning_tokens: Option<u64>,
    /// All of them.
    pub total_tokens: u64,
}

/// One review as the list gives it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Review {
    /// Its ID.
    pub review_id: String,
    /// Who asked for it.
    pub requester: Requester,
    /// The repository, as `owner/name`.
    pub repository: String,
    /// The commit it is compared with, once resolved.
    pub base: Option<String>,
    /// The commit reviewed, once resolved.
    pub head: Option<String>,
    /// The base as it was asked for.
    pub base_ref: String,
    /// The head as it was asked for.
    pub head_ref: String,
    /// The reviewer's CLI.
    pub runtime: String,
    /// Its model; none for the CLI's default.
    pub model: Option<String>,
    /// Its reasoning effort; none for the CLI's default.
    pub effort: Option<String>,
    /// The review policy it followed.
    pub policy: Policy,
    /// What it could do to check the change.
    pub verification: Verification,
    /// Where it stands.
    pub state: State,
    /// Why it failed, for a person.
    pub failure: Option<String>,
    /// Whether the service kept the reviewer's last message in place of
    /// a readable result. Older services omit this from the list.
    #[serde(default)]
    pub captured: bool,
    /// Its verdict, if it gave one.
    pub verdict: Option<Verdict>,
    /// How many findings it recorded.
    pub finding_count: usize,
    /// When it was asked for.
    pub requested_at: String,
    /// When it began.
    pub started_at: Option<String>,
    /// When it ended.
    pub finished_at: Option<String>,
    /// What it used; none when that was not measured.
    pub usage: Option<Usage>,
}

/// One thing a reviewer found.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Finding {
    /// How grave it is.
    pub severity: Severity,
    /// It in short.
    pub title: String,
    /// It in full.
    pub body: String,
    /// The file it is in, from the repository's root.
    pub file: Option<String>,
    /// The line it is on, from 1.
    pub line: Option<u32>,
}

/// One review in full.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Detail {
    /// What the list gives too.
    #[serde(flatten)]
    pub review: Review,
    /// What the reviewer was told besides the policy.
    pub instructions: Option<String>,
    /// The reviewer's summary, or the full last message for a captured answer.
    pub summary: Option<String>,
    /// Why the service could not read the answer, when reported.
    pub parse_error: Option<String>,
    /// What it found.
    pub findings: Vec<Finding>,
}

/// One page of reviews, newest first.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Page {
    /// In the service's order.
    pub items: Vec<Review>,
    /// Where older ones start; none when there are no older ones.
    pub next_before: Option<String>,
}

/// Why a review was not stopped, as far as is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopFailure {
    /// The service refused, in its own words for a person.
    Refused(String),
    /// No reply that settles it: read the review again.
    Unconfirmed,
}

/// What the stream says about reviews.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// The stream opened or some changes may have been missed: read them all.
    Read,
    /// This review changed.
    Review(String),
}

fn change(kind: &[u8], data: &[u8]) -> Option<Change> {
    #[derive(Deserialize)]
    struct Changed {
        review_id: String,
    }
    Some(match kind {
        b"hello" | b"resync" => Change::Read,
        b"reviews.changed" => serde_json::from_slice::<Changed>(data)
            .ok()
            .filter(|changed| is_uuid(&changed.review_id))
            .map_or(Change::Read, |changed| Change::Review(changed.review_id)),
        _ => return None,
    })
}

/// The record in `body`, only when it is that of the review asked about.
fn detail(body: &[u8], id: &str) -> Result<Detail, Error> {
    std::str::from_utf8(body)
        .ok()
        .and_then(object::<Detail>)
        .filter(|detail| detail.review.review_id == id)
        .ok_or(Error::Invalid)
}

impl Connection {
    /// The newest reviews, or those after `before`, a page's `next_before`.
    /// Runs on an I/O worker.
    pub fn reviews(&self, before: Option<&str>) -> Result<Page, Error> {
        let mut path = format!("/api/reviews?limit={PAGE}");
        if let Some(cursor) = before {
            path.push_str(&format!("&before={}", encode(cursor)));
        }
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        successful(&response)?;
        std::str::from_utf8(&response.body)
            .ok()
            .and_then(object::<Page>)
            .filter(|page| page.items.iter().all(|review| is_uuid(&review.review_id)))
            // An empty page leads nowhere older.
            .filter(|page| !page.items.is_empty() || page.next_before.is_none())
            .ok_or(Error::Invalid)
    }

    /// One review with its findings. Runs on an I/O worker.
    pub fn review(&self, id: &str) -> Result<Detail, Error> {
        if !is_uuid(id) {
            return Err(Error::Invalid);
        }
        let response = self.response(&format!("/api/reviews/{id}"), None, RESPONSE_LIMIT)?;
        successful(&response)?;
        detail(&response.body, id)
    }

    /// Stop a queued or running review, and give the record as it is after.
    /// Runs on an I/O worker.
    pub fn stop_review(&self, id: &str) -> Result<Detail, StopFailure> {
        if !is_uuid(id) {
            return Err(StopFailure::Unconfirmed);
        }
        let path = format!("/api/reviews/{id}/stop");
        let response = self
            .write("POST", &path, Some(b"{}".to_vec()), None)
            .map_err(|error| match error.home_refusal() {
                Some(said) => StopFailure::Refused(said.into()),
                None => StopFailure::Unconfirmed,
            })?;
        if (200..300).contains(&response.status) {
            return detail(&response.body, id).map_err(|_| StopFailure::Unconfirmed);
        }
        #[derive(Deserialize)]
        struct Refusal {
            code: String,
            message: String,
        }
        // Only a client error with the service's words settles that nothing
        // was stopped.
        match serde_json::from_slice::<crate::DetailBody<Refusal>>(&response.body) {
            Ok(crate::DetailBody { detail })
                if (400..500).contains(&response.status)
                    && detail.code != "outcome_unknown"
                    && !detail.message.trim().is_empty() =>
            {
                Err(StopFailure::Refused(detail.message))
            }
            _ => Err(StopFailure::Unconfirmed),
        }
    }

    /// Follow changes to reviews until `cancel` is stopped. A stream that
    /// ends while live is an error. Blocks its caller, which is an I/O worker
    /// of its own.
    pub fn watch_reviews_with_cancel(
        &self,
        cancel: &StreamCancel,
        changed: &mut dyn FnMut(Change),
    ) -> Result<(), Error> {
        self.watch_frames(
            "/api/stream?kinds=reviews.changed,resync",
            cancel,
            &mut |kind, data| {
                if let Some(event) = change(kind, data) {
                    changed(event);
                }
            },
        )
    }
}

#[cfg(test)]
mod tests;
