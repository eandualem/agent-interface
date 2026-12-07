//! Decisions: the questions an orchestrator puts to the profile's owner,
//! read from `/api/decisions`, and the owner's answers to them.
//!
//! Every set the service may grow decodes a value this version does not
//! know to the reading the contract gives it, so a newer service never
//! makes the queue unreadable.

use serde::{Deserialize, Serialize};

use super::{Api, UNAVAILABLE, UNREADABLE};
use crate::profiles::{Connection, Error};

/// The most answers one submission holds.
pub const MOST_ANSWERS: usize = 100;
/// The longest note, in characters.
pub const NOTE_LIMIT: usize = 2_000;
/// The largest submission body the service takes, in bytes.
pub const BODY_LIMIT: usize = 128 * 1024;
/// The largest queue, history page or submission receipt read. The queue
/// comes whole, and every decision in it, or in a receipt of 100 answers,
/// may hold 12,000 characters of details.
const READ_LIMIT: usize = 32 * 1024 * 1024;

/// An agent a decision names: who asks, whom it concerns, who receives the
/// answer.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Agent {
    /// Its stable author ID.
    pub author_id: String,
    /// The author's name.
    pub author_name: String,
    /// The agent's name, when the author is an agent.
    #[serde(default)]
    pub agent_name: Option<String>,
}

impl Agent {
    /// The name to show: the agent's, else the author's.
    pub fn name(&self) -> &str {
        self.agent_name.as_deref().unwrap_or(&self.author_name)
    }
}

/// Where a decision stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionState {
    /// In the queue, waiting for an answer.
    Open,
    /// Answered by the owner.
    Answered,
    /// Taken back by its author.
    Withdrawn,
    /// Replaced by another decision.
    Superseded,
    /// A state this version does not know: not in the queue, no answer taken.
    #[serde(other)]
    Closed,
}

/// How urgently a decision is ordered in the queue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    /// Ordered before the others.
    Urgent,
    /// In the order asked; also a priority this version does not know.
    #[default]
    #[serde(other)]
    Normal,
}

/// One answer the owner can choose.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Choice {
    /// Its ID, kept across the decision's rewordings.
    pub option_id: String,
    /// What it says.
    pub label: String,
    /// Whether the asking agent recommends it.
    #[serde(default)]
    pub recommended: bool,
}

/// A part of a decision's details or a response's answer: plain text, with
/// no markup inside it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Block {
    /// A response's opening, a step larger than the rest.
    Lead {
        /// Its text.
        text: String,
    },
    /// A heading, on one line.
    Heading {
        /// Its text.
        text: String,
    },
    /// A paragraph.
    Paragraph {
        /// Its text.
        text: String,
    },
    /// A list.
    List {
        /// Numbered rather than bulleted.
        #[serde(default)]
        ordered: bool,
        /// Its items, in order.
        items: Vec<String>,
    },
    /// A table, each row as wide as its header.
    Table {
        /// The header's cells.
        header: Vec<String>,
        /// The rows' cells.
        rows: Vec<Vec<String>>,
    },
    /// Code, kept as it is written.
    Code {
        /// Its text.
        text: String,
        /// The language it is in, as a label.
        #[serde(default)]
        language: Option<String>,
    },
    /// What one of the decision's options would set in motion.
    Option {
        /// The option it explains.
        option_id: String,
        /// Its title.
        title: String,
        /// Its text.
        text: String,
    },
    /// A kind this version cannot show; the rest are kept.
    #[serde(other)]
    Unknown,
}

/// What a link points at.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    /// A document, by its stable ID.
    Document {
        /// Its stable ID.
        document_id: String,
    },
    /// A response, by the first answer of its correction chain.
    Response {
        /// That first answer's number.
        conversation_id: u64,
    },
    /// A sheet.
    Sheet {
        /// Its ID.
        sheet_id: String,
    },
    /// A node of an agent's plan.
    PlanNode {
        /// The plan's author.
        author_id: String,
        /// The node's ID.
        node_id: String,
    },
    /// Another decision.
    Decision {
        /// Its ID.
        decision_id: String,
    },
    /// A GitHub issue.
    Issue {
        /// `owner/name`.
        repository: String,
        /// Its number.
        number: u64,
    },
    /// A GitHub pull request.
    PullRequest {
        /// `owner/name`.
        repository: String,
        /// Its number.
        number: u64,
    },
    /// A kind this version does not know: its title, opening nothing.
    #[serde(other)]
    Unknown,
}

/// Whether a link's target was found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    /// It exists.
    Found,
    /// Gone, or never found on GitHub.
    Missing,
    /// Not checked yet, or a state this version does not know: drawn as
    /// found.
    #[default]
    #[serde(other)]
    Unchecked,
}

/// A link to a record, as the service resolved it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Link {
    /// What it points at.
    #[serde(flatten)]
    pub target: Target,
    /// The target's title, as the service read it.
    pub title: String,
    /// Whether the target was found.
    #[serde(default)]
    pub state: LinkState,
}

/// The owner's answer to a decision.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Answer {
    /// The wording the answer was given to.
    pub revision: u32,
    /// None for a note alone.
    #[serde(default)]
    pub option_id: Option<String>,
    /// The owner's note, if they wrote one.
    #[serde(default)]
    pub note: Option<String>,
    /// When it was given.
    pub answered_at: String,
}

/// What happened to a decision, at one time.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// Asked.
    Posted,
    /// Reworded.
    Revised {
        /// The new wording's number.
        revision: u32,
    },
    /// Answered by the owner.
    Answered,
    /// The answer reached an agent.
    Delivered {
        /// The agent it reached.
        to: Agent,
    },
    /// A plan item that waited on it moves again.
    DependencyResolved {
        /// The plan item.
        node: Link,
    },
    /// What came of the answer, as its author recorded it.
    Outcome {
        /// What happened.
        text: String,
        /// What it links to.
        #[serde(default)]
        links: Vec<Link>,
    },
    /// Taken back by its author.
    Withdrawn {
        /// Why.
        reason: String,
    },
    /// Replaced by another decision.
    Superseded {
        /// The one that replaced it.
        decision_id: String,
    },
    /// A kind this version does not know; it is left out.
    #[serde(other)]
    Unknown,
}

/// One entry of a decision's timeline.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Entry {
    /// When it happened.
    pub at: String,
    /// What happened.
    #[serde(flatten)]
    pub event: Event,
}

/// One question to the profile's owner, at the revision read.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Decision {
    /// Its ID.
    pub decision_id: String,
    /// The wording's number, from 1.
    pub revision: u32,
    /// Where it stands.
    pub state: DecisionState,
    /// The orchestrator that asks.
    pub asked_by: Agent,
    /// The agent whose work it is about.
    pub concerns: Agent,
    /// The agents that receive the answer, the asking one first.
    #[serde(default)]
    pub deliver_to: Vec<Agent>,
    /// How it is ordered in the queue.
    #[serde(default)]
    pub priority: Priority,
    /// What it is about, on one line.
    pub about: String,
    /// When it was asked.
    pub asked_at: String,
    /// When it was last reworded.
    #[serde(default)]
    pub revised_at: Option<String>,
    /// The question, on one line.
    pub question: String,
    /// A short outline under the question.
    pub outline: String,
    /// The answers to choose from.
    pub options: Vec<Choice>,
    /// Whether a note is taken, with an option or alone.
    #[serde(default)]
    pub note_accepted: bool,
    /// What the agent wrote under the question.
    #[serde(default)]
    pub details: Vec<Block>,
    /// The plan items waiting on it.
    #[serde(default)]
    pub holds_up: Vec<Link>,
    /// What the agent had in front of it.
    #[serde(default)]
    pub context: Vec<Link>,
    /// The work it concerns.
    #[serde(default)]
    pub work: Vec<Link>,
    /// The owner's answer, once given.
    #[serde(default)]
    pub answer: Option<Answer>,
    /// What happened to it, in order.
    #[serde(default)]
    pub timeline: Vec<Entry>,
    /// The decision it replaced.
    #[serde(default)]
    pub supersedes_id: Option<String>,
    /// The decision that replaced it.
    #[serde(default)]
    pub superseded_by: Option<String>,
}

impl Decision {
    /// The option the answer chose, if it chose one.
    pub fn chosen(&self) -> Option<&Choice> {
        let id = self.answer.as_ref()?.option_id.as_deref()?;
        self.options.iter().find(|choice| choice.option_id == id)
    }

    /// When it left the queue: its answer, withdrawal or replacement.
    pub fn closed_at(&self) -> Option<&str> {
        if let Some(answer) = &self.answer {
            return Some(&answer.answered_at);
        }
        self.timeline
            .iter()
            .rev()
            .find(|entry| {
                matches!(
                    entry.event,
                    Event::Withdrawn { .. } | Event::Superseded { .. }
                )
            })
            .map(|entry| entry.at.as_str())
    }
}

/// Which decisions to read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DecisionQuery {
    /// The open queue, whole.
    #[default]
    Open,
    /// Closed decisions, the last closed first, from `before` when given.
    History(Option<String>),
}

/// A page of decisions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DecisionPage {
    /// The decisions, in the service's order.
    pub items: Vec<Decision>,
    /// The cursor for the next page of the history; none on its last.
    #[serde(default)]
    pub older: Option<String>,
}

/// The most decisions one history page holds: the service's default.
const HISTORY_PAGE: usize = 20;

/// Read the queue or a page of the history.
pub(super) fn read(api: &Api<'_>, query: &DecisionQuery) -> Result<DecisionPage, &'static str> {
    let path = match query {
        DecisionQuery::Open => "/api/decisions".to_owned(),
        DecisionQuery::History(before) => {
            let mut path = format!("/api/decisions?state=closed&limit={HISTORY_PAGE}");
            if let Some(before) = before {
                // The cursor is opaque: it goes back as it came, escaped.
                path.push_str("&before=");
                path.push_str(&escape(before));
            }
            path
        }
    };
    let body = api.fetch(&path, READ_LIMIT).map_err(|_| UNAVAILABLE)?;
    decode(&body)
}

fn decode(body: &[u8]) -> Result<DecisionPage, &'static str> {
    serde_json::from_slice(body).map_err(|_| UNREADABLE)
}

/// Percent-escape everything but unreserved characters.
pub(super) fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            escaped.push(byte as char);
        } else {
            escaped.push_str(&format!("%{byte:02X}"));
        }
    }
    escaped
}

/// One answer to submit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AnswerDraft {
    /// The decision answered.
    pub decision_id: String,
    /// The wording the owner read.
    pub revision: u32,
    /// The option chosen, if one was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
    /// The note, if one was written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// How the service judged one answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Judged {
    /// Taken; the decision as it is now.
    Accepted(Box<Decision>),
    /// Refused, with the service's reason and the decision as it stands
    /// now, when there is one.
    Refused {
        /// The service's reason, as its code.
        reason: String,
        /// The decision as it stands now; none when there is no such one.
        decision: Option<Box<Decision>>,
    },
}

#[derive(Deserialize)]
struct Submitted {
    results: Vec<Result_>,
}

#[derive(Deserialize)]
struct Result_ {
    result: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    decision: Option<Decision>,
}

/// The submission body for `answers`.
fn body(answers: &[AnswerDraft]) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "answers": answers })).unwrap_or_default()
}

/// How many of `answers`, from the first, go in one submission: at most
/// [`MOST_ANSWERS`], in a body of at most [`BODY_LIMIT`] bytes.
pub fn fitting(answers: &[AnswerDraft]) -> usize {
    // `{"answers":[` and `]}`, then each answer and a comma between two.
    let mut size = 14;
    let mut count = 0;
    for answer in answers.iter().take(MOST_ANSWERS) {
        size +=
            serde_json::to_vec(answer).map_or(usize::MAX / 2, |a| a.len()) + usize::from(count > 0);
        if size > BODY_LIMIT {
            break;
        }
        count += 1;
    }
    count
}

/// Why a submission was not judged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmitError {
    /// Refused whole: nothing was taken. The words to show the person.
    Refused(String),
    /// The outcome is not known: the same answers go again under the same
    /// request ID, which the service answers with the first result.
    Unknown,
}

/// Submit `answers` under `request_id`, kept by the caller so a repeat
/// after a lost reply reads the first result. One result for each answer,
/// in order. Runs on an I/O worker.
pub fn submit(
    connection: &Connection,
    answers: &[AnswerDraft],
    request_id: &str,
) -> Result<Vec<Judged>, SubmitError> {
    let body = body(answers);
    if answers.is_empty() || answers.len() > MOST_ANSWERS || body.len() > BODY_LIMIT {
        return Err(SubmitError::Refused(
            "These answers do not fit in one submission.".into(),
        ));
    }
    let response = match connection.post("/api/decisions/answers", body, request_id, READ_LIMIT) {
        Ok(response) => response,
        // Perhaps sent before the connection failed, or sent and answered
        // with more than can be read.
        Err(Error::Unavailable | Error::Invalid) => return Err(SubmitError::Unknown),
        Err(_) => {
            return Err(SubmitError::Refused(
                "Agent Backbone could not be reached safely, so nothing was sent.".into(),
            ));
        }
    };
    if !(200..300).contains(&response.status) {
        return Err(judged_whole(response.status, &response.body));
    }
    // A reply that can't be read leaves the outcome unknown, as a lost one
    // does: a repeat under the same key reads it again.
    let submitted: Submitted =
        serde_json::from_slice(&response.body).map_err(|_| SubmitError::Unknown)?;
    // An acceptance must bring the decision it closed.
    if submitted.results.len() != answers.len()
        || submitted
            .results
            .iter()
            .any(|result| result.result == "accepted" && result.decision.is_none())
    {
        return Err(SubmitError::Unknown);
    }
    Ok(submitted
        .results
        .into_iter()
        .map(|result| match result.result.as_str() {
            "accepted" => Judged::Accepted(Box::new(result.decision.expect("checked above"))),
            // A result this version does not know was not submitted.
            _ => Judged::Refused {
                reason: result.reason.unwrap_or_default(),
                decision: result.decision.map(Box::new),
            },
        })
        .collect())
}

/// What a submission answered with `status`, not a success, means. A server
/// error leaves the outcome unknown, whatever it says, but for 503 and 507,
/// which refuse before anything is stored; any other answer refuses the
/// whole submission.
fn judged_whole(status: u16, body: &[u8]) -> SubmitError {
    if status >= 500 && !matches!(status, 503 | 507) {
        return SubmitError::Unknown;
    }
    let refusal: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    match refusal["detail"]["message"].as_str() {
        Some(message) if !message.trim().is_empty() => SubmitError::Refused(message.to_owned()),
        _ if status == 413 => {
            SubmitError::Refused("These answers are too long to send together.".into())
        }
        _ => SubmitError::Refused(format!("Agent Backbone refused the answers ({status}).")),
    }
}

/// Why an answer was refused, for the person.
pub fn refusal_text(reason: &str) -> &'static str {
    match reason {
        "already_answered" => "This was already answered.",
        "revised" => "The question changed since you read it. Read it again and answer.",
        "withdrawn" => "The agent took this question back.",
        "superseded" => "Another question replaced this one.",
        "unknown_decision" => "Agent Backbone has no such question any more.",
        "unknown_option" => "That option is no longer offered.",
        "note_not_accepted" => "This question takes an option, not a note.",
        "empty_answer" => "Choose an option or write a note.",
        "note_too_long" => "The note is over 2,000 characters.",
        _ => "This answer could not be submitted. Read the question again.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(json: &str) -> DecisionPage {
        decode(json.as_bytes()).unwrap()
    }

    #[test]
    fn the_queue_and_the_history_read() {
        let queue = page(include_str!("fixtures/decisions.json"));
        assert_eq!(queue.items.len(), 4);
        assert_eq!(queue.items[0].priority, Priority::Urgent);
        assert!(queue.items.iter().all(|d| d.state == DecisionState::Open));
        let history = page(include_str!("fixtures/decisions-history.json"));
        assert_eq!(history.items.len(), 5);
        assert!(history.older.is_some());
        let answered = &history.items[1];
        assert_eq!(answered.chosen().unwrap().label, "Resume tonight");
        assert!(answered.answer.as_ref().unwrap().note.is_some());
        assert!(
            answered
                .timeline
                .iter()
                .any(|e| matches!(&e.event, Event::Outcome { links, .. } if links.len() == 1))
        );
        // A note alone chose nothing.
        assert!(history.items[2].chosen().is_none());
        assert_eq!(history.items[0].state, DecisionState::Withdrawn);
        assert!(history.items[0].closed_at().is_some());
    }

    #[test]
    fn a_decision_reads_with_its_details_and_links() {
        let decision: Decision =
            serde_json::from_str(include_str!("fixtures/decision.json")).unwrap();
        assert_eq!(decision.revision, 2);
        assert_eq!(decision.options.iter().filter(|o| o.recommended).count(), 1);
        assert!(
            decision
                .details
                .iter()
                .any(|b| matches!(b, Block::Option { .. }))
        );
        assert!(matches!(
            decision.holds_up[0].target,
            Target::PlanNode { .. }
        ));
        assert_eq!(decision.context[2].state, LinkState::Unchecked);
        assert_eq!(decision.asked_by.name(), "orchestrator");
    }

    #[test]
    fn values_this_version_does_not_know_keep_their_readings() {
        let mut decision: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/decision.json")).unwrap();
        decision["state"] = "parked".into();
        decision["priority"] = "someday".into();
        decision["details"][0] = serde_json::json!({"kind": "diagram", "nodes": []});
        decision["context"][0]["kind"] = "board".into();
        decision["context"][1]["state"] = "stale".into();
        decision["timeline"][0] =
            serde_json::json!({"at": "2026-12-05T16:00:00Z", "kind": "pinged"});
        let decision: Decision = serde_json::from_value(decision).unwrap();
        assert_eq!(decision.state, DecisionState::Closed);
        assert_eq!(decision.priority, Priority::Normal);
        assert_eq!(decision.details[0], Block::Unknown);
        assert_eq!(decision.context[0].target, Target::Unknown);
        assert_eq!(decision.context[1].state, LinkState::Unchecked);
        assert_eq!(decision.timeline[0].event, Event::Unknown);
    }

    #[test]
    fn every_submission_result_reads() {
        let actions: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/decision-actions.json")).unwrap();
        for name in ["submit", "submit_refused", "submit_again"] {
            let request: serde_json::Value = actions[name]["request"].clone();
            // The drafts write what the request holds.
            let drafts: Vec<AnswerDraft> = request["answers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|answer| AnswerDraft {
                    decision_id: answer["decision_id"].as_str().unwrap().into(),
                    revision: answer["revision"].as_u64().unwrap() as u32,
                    option_id: answer["option_id"].as_str().map(Into::into),
                    note: answer["note"].as_str().map(Into::into),
                })
                .collect();
            assert_eq!(serde_json::json!({ "answers": drafts }), request, "{name}");
            let submitted: Submitted =
                serde_json::from_value(actions[name]["response"].clone()).unwrap();
            assert_eq!(submitted.results.len(), drafts.len(), "{name}");
        }
    }

    #[test]
    fn a_submission_holds_what_fits_in_one_body() {
        let answer = |n: usize| AnswerDraft {
            decision_id: format!("{n:032x}"),
            revision: 1,
            option_id: None,
            note: Some("x".repeat(NOTE_LIMIT)),
        };
        let answers: Vec<AnswerDraft> = (0..70).map(answer).collect();
        let count = fitting(&answers);
        assert!(count < answers.len());
        assert!(body(&answers[..count]).len() <= BODY_LIMIT);
        assert!(body(&answers[..=count]).len() > BODY_LIMIT);
        let short: Vec<AnswerDraft> = (0..120)
            .map(|n| AnswerDraft {
                note: None,
                option_id: Some("a".into()),
                ..answer(n)
            })
            .collect();
        assert_eq!(fitting(&short), MOST_ANSWERS);
    }

    #[test]
    fn a_whole_refusal_says_whether_anything_was_taken() {
        let message = br#"{"detail":{"message":"Too many answers."}}"#;
        assert_eq!(
            judged_whole(422, message),
            SubmitError::Refused("Too many answers.".into())
        );
        // A server error may have stored them, whatever it says.
        assert_eq!(judged_whole(500, message), SubmitError::Unknown);
        assert_eq!(judged_whole(502, b""), SubmitError::Unknown);
        assert!(matches!(judged_whole(503, b""), SubmitError::Refused(_)));
        assert!(matches!(judged_whole(404, b""), SubmitError::Refused(_)));
        assert!(matches!(judged_whole(413, b""), SubmitError::Refused(_)));
    }

    #[test]
    fn a_history_cursor_goes_back_escaped() {
        assert_eq!(escape("MjAy+Ni/0=="), "MjAy%2BNi%2F0%3D%3D");
    }

    #[test]
    fn every_known_refusal_has_its_own_words() {
        for reason in [
            "already_answered",
            "revised",
            "withdrawn",
            "superseded",
            "unknown_decision",
            "unknown_option",
            "note_not_accepted",
            "empty_answer",
            "note_too_long",
        ] {
            assert_ne!(refusal_text(reason), refusal_text("new_reason"), "{reason}");
        }
    }
}
