//! Decisions: the questions an orchestrator puts to the profile's owner,
//! read from `/api/decisions`, and the owner's answers to them.
//!
//! Every set the service may grow decodes a value this version does not
//! know to the reading the contract gives it, so a newer service never
//! makes the queue unreadable.

use serde::{Deserialize, Serialize};

use super::{Api, UNAVAILABLE, UNREADABLE};
use crate::profiles::{Connection, Error};

pub mod pictures;

/// The most answers one submission holds.
const MOST_ANSWERS: usize = 100;
/// The longest note, in characters.
pub const NOTE_LIMIT: usize = 2_000;
/// The largest submission body the service takes, in bytes.
const BODY_LIMIT: usize = 128 * 1024;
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
    /// A picture, kept with a revision of a Document.
    Image {
        /// The Document it is in.
        document_id: String,
        /// The Document's revision it is in.
        revision_id: u64,
        /// Its ID there.
        media_id: String,
        /// Its type, such as `image/png`.
        media_type: String,
        /// Its length in bytes.
        bytes: u64,
        /// Its width as shown, in pixels; none, like `height`, where Core
        /// can't tell or does not say.
        #[serde(default)]
        width: Option<u32>,
        /// Its height as shown, in pixels.
        #[serde(default)]
        height: Option<u32>,
        /// What it shows.
        text: String,
        /// The option it belongs to; none for the whole question.
        #[serde(default)]
        option_id: Option<String>,
    },
    /// One version of a Video.
    Video {
        /// The Video, the same through all its versions.
        video_id: String,
        /// The version, numbered over all Videos.
        revision_id: u64,
        /// Its title when the decision was written.
        title: String,
        /// Whether it was found then.
        #[serde(default)]
        state: LinkState,
        /// Its length in milliseconds.
        duration_ms: u64,
        /// Its width as shown, in pixels.
        width: u32,
        /// Its height as shown, in pixels.
        height: u32,
        /// The picture that stands for it; none for a Video without one.
        #[serde(default)]
        still: Option<crate::videos::Still>,
        /// What it shows.
        text: String,
        /// The option it belongs to; none for the whole question.
        #[serde(default)]
        option_id: Option<String>,
    },
    /// A kind this version cannot show; the rest are kept.
    #[serde(other)]
    Unknown,
}

/// Blocks read one by one: a kind this version knows in a form it does not
/// is one it cannot show, and never costs the others or the record.
pub(super) fn blocks<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Block>, D::Error> {
    let blocks = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(blocks
        .into_iter()
        .map(|block| serde_json::from_value(block).unwrap_or(Block::Unknown))
        .collect())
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
    /// A Video.
    Video {
        /// The Video, the same through all its versions.
        video_id: String,
        /// One version of it, numbered over all Videos; its latest without.
        #[serde(default)]
        revision_id: Option<u64>,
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
    #[serde(default, deserialize_with = "blocks")]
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

    /// The one of its options that `block` explains or shows, if any.
    pub fn option_of(&self, block: &Block) -> Option<&Choice> {
        let id = match block {
            Block::Option { option_id, .. } => option_id,
            Block::Image { option_id, .. } | Block::Video { option_id, .. } => {
                option_id.as_ref()?
            }
            _ => return None,
        };
        self.options.iter().find(|choice| choice.option_id == *id)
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
                path.push_str(&super::encode(before));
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
/// `MOST_ANSWERS`, in a body of at most `BODY_LIMIT` bytes.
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
        Err(error) if let Some(said) = error.home_refusal() => {
            return Err(SubmitError::Refused(said.into()));
        }
        Err(_) => {
            return Err(SubmitError::Refused(
                "Agent Interface Core could not be reached safely, so nothing was sent.".into(),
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
    // An acceptance must bring the decision it closed, in its answer's place.
    if submitted.results.len() != answers.len()
        || submitted
            .results
            .iter()
            .zip(answers)
            .any(|(result, answer)| {
                result.result == "accepted"
                    && result
                        .decision
                        .as_ref()
                        .is_none_or(|decision| decision.decision_id != answer.decision_id)
            })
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
        _ => SubmitError::Refused(format!(
            "Agent Interface Core refused the answers ({status})."
        )),
    }
}

/// Why an answer was refused, for the person.
pub fn refusal_text(reason: &str) -> &'static str {
    match reason {
        "already_answered" => "This was already answered.",
        "revised" => "The question changed since you read it. Read it again and answer.",
        "withdrawn" => "The agent took this question back.",
        "superseded" => "Another question replaced this one.",
        "unknown_decision" => "Agent Interface Core has no such question any more.",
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
    fn pictures_and_videos_read_and_a_broken_one_costs_only_itself() {
        let queue = page(include_str!("fixtures/decisions-pictures.json"));
        let details = &queue.items[0].details;
        assert_eq!(details.len(), 5);
        assert!(matches!(
            &details[0],
            Block::Image { revision_id: 412, bytes: 48_213, media_type, .. }
                if media_type == "image/png"
        ));
        // Its `revision_id` is missing.
        assert_eq!(details[1], Block::Unknown);
        assert!(matches!(&details[2], Block::Paragraph { .. }));
        assert!(matches!(
            &details[3],
            Block::Video { revision_id: 57, duration_ms: 42_000, still: Some(still), .. }
                if still.bytes == 20_480
        ));
        assert!(matches!(
            &details[4],
            Block::Video {
                state: LinkState::Missing,
                still: None,
                ..
            }
        ));
        assert!(matches!(
            &queue.items[0].context[0].target,
            Target::Video { video_id, revision_id: None } if video_id == "019b4a10c2f07d138e5a6b7c8d9e2b01"
        ));
    }

    #[test]
    fn a_picture_and_a_video_read_with_their_option() {
        let mut served: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/decision-option-media.json")).unwrap();
        let mut decision: Decision = serde_json::from_value(served["response"].take()).unwrap();
        let labels = |decision: &Decision| -> Vec<Option<String>> {
            let options = decision.details.iter().map(|b| decision.option_of(b));
            options.map(|o| o.map(|o| o.label.clone())).collect()
        };
        let (short, full) = (Some("The short form".into()), Some("The full form".into()));
        assert_eq!(
            labels(&decision),
            [None, None, short.clone(), short, full.clone()]
        );
        assert!(matches!(
            &decision.details[2],
            Block::Image {
                width: Some(750),
                height: Some(1334),
                ..
            }
        ));
        // One that names no option of the decision is about the question.
        decision.options.remove(0);
        assert_eq!(labels(&decision), [None, None, None, None, full]);
    }

    #[test]
    fn decision_fitting_and_submit_enforce_limits_and_distinguish_refused_from_unknown() {
        let draft = |id: &str, note: Option<String>| AnswerDraft {
            decision_id: id.into(),
            revision: 1,
            option_id: Some("opt-1".into()),
            note,
        };

        // fitting caps at MOST_ANSWERS and measures serialized JSON bytes (not char count),
        // so escaped/multibyte notes whose serialized form crosses BODY_LIMIT are rejected.
        let many: Vec<AnswerDraft> = (0..MOST_ANSWERS + 5)
            .map(|i| draft(&format!("d-{i}"), None))
            .collect();
        assert_eq!(fitting(&many), MOST_ANSWERS);

        let escaped_note = "\"".repeat(BODY_LIMIT / 2);
        assert!(escaped_note.len() < BODY_LIMIT);
        assert_eq!(fitting(&[draft("d-big", Some(escaped_note))]), 0);

        // Empty submission is refused locally without hitting the wire.
        let (_dir, conn, listener) = crate::transport::tests::served_connection();
        assert!(matches!(
            submit(&conn, &[], "req-0"),
            Err(SubmitError::Refused(_))
        ));

        let queue = page(include_str!("fixtures/decisions.json"));
        let sample_decision: serde_json::Value =
            serde_json::from_str::<serde_json::Value>(include_str!("fixtures/decisions.json"))
                .unwrap()["items"][0]
                .clone();

        let reply = |status: u16, body: serde_json::Value| {
            let text = body.to_string();
            format!(
                "HTTP/1.1 {status} Result\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )
        };
        let replies = vec![
            // 1. Mixed 200 results: one accepted, one refused with reason.
            reply(
                200,
                serde_json::json!({
                    "results": [
                        {"result": "accepted", "decision": sample_decision.clone()},
                        {"result": "refused", "reason": "revised", "decision": null}
                    ]
                }),
            ),
            // 2. 200 where accepted lacks its decision -> SubmitError::Unknown.
            reply(
                200,
                serde_json::json!({"results": [{"result": "accepted", "decision": null}]}),
            ),
            // Nor does another decision's acceptance settle this answer.
            reply(
                200,
                serde_json::json!({"results": [{"result": "accepted", "decision": sample_decision}]}),
            ),
            // 3. 413 with no detail message -> Refused("These answers are too long...")
            reply(413, serde_json::json!({})),
            // 4. 503 refuses before storing -> Refused with server message.
            reply(
                503,
                serde_json::json!({"detail": {"message": "Temporarily unavailable"}}),
            ),
            // 5. 500 server error -> SubmitError::Unknown (safe to retry under same request_id).
            reply(500, serde_json::json!({"detail": {"message": "boom"}})),
        ];
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            listener.set_nonblocking(true).unwrap();
            replies
                .into_iter()
                .map(|r| {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    let mut stream = loop {
                        match listener.accept() {
                            Ok((stream, _)) => break stream,
                            Err(error)
                                if error.kind() == std::io::ErrorKind::WouldBlock
                                    && std::time::Instant::now() < deadline =>
                            {
                                std::thread::sleep(std::time::Duration::from_millis(5));
                            }
                            Err(error) => panic!("fixture accept: {error}"),
                        }
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();
                    let mut raw = Vec::new();
                    while !raw.ends_with(b"\r\n\r\n") {
                        let mut byte = [0];
                        stream.read_exact(&mut byte).unwrap();
                        raw.push(byte[0]);
                    }
                    let mut request = String::from_utf8(raw).unwrap();
                    if let Some(len) = request.lines().find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    }) {
                        let mut body = vec![0; len];
                        stream.read_exact(&mut body).unwrap();
                        request.push_str(&String::from_utf8(body).unwrap());
                    }
                    stream.write_all(r.as_bytes()).unwrap();
                    request
                })
                .collect::<Vec<String>>()
        });

        // Deliberately non-ascending IDs ("019b..." before "000-second") prove submission order is preserved.
        let pair = [
            draft(&queue.items[0].decision_id, Some("Ship it".into())),
            draft("000-second", None),
        ];
        assert!(pair[0].decision_id > pair[1].decision_id);
        let judged = submit(&conn, &pair, "req-1").unwrap();
        assert_eq!(judged.len(), 2);
        assert!(
            matches!(&judged[0], Judged::Accepted(d) if d.decision_id == queue.items[0].decision_id)
        );
        assert!(
            matches!(&judged[1], Judged::Refused { reason, decision: None } if reason == "revised")
        );

        let one = [draft("d-1", None)];
        assert_eq!(submit(&conn, &one, "req-2"), Err(SubmitError::Unknown));
        assert_eq!(submit(&conn, &one, "req-2b"), Err(SubmitError::Unknown));
        assert_eq!(
            submit(&conn, &one, "req-3"),
            Err(SubmitError::Refused(
                "These answers are too long to send together.".into()
            ))
        );
        assert_eq!(
            submit(&conn, &one, "req-4"),
            Err(SubmitError::Refused("Temporarily unavailable".into()))
        );
        assert_eq!(submit(&conn, &one, "req-5"), Err(SubmitError::Unknown));

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 6);
        for (idx, req_id) in ["req-1", "req-2", "req-2b", "req-3", "req-4", "req-5"]
            .iter()
            .enumerate()
        {
            assert!(requests[idx].starts_with("POST /api/decisions/answers HTTP/1.1\r\n"));
            assert!(
                requests[idx]
                    .to_ascii_lowercase()
                    .contains(&format!("x-agent-interface-request-id: {req_id}\r\n"))
            );
        }
        let submitted: serde_json::Value =
            serde_json::from_str(requests[0].split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(
            submitted,
            serde_json::json!({
                "answers": [
                    {
                        "decision_id": queue.items[0].decision_id,
                        "revision": 1,
                        "option_id": "opt-1",
                        "note": "Ship it",
                    },
                    {
                        "decision_id": "000-second",
                        "revision": 1,
                        "option_id": "opt-1",
                    }
                ]
            })
        );
    }

    #[test]
    fn answers_that_meet_a_moving_home_say_so() {
        let moving = include_str!("../profiles/home_move/fixtures/error-home-moving.json");
        let moved = include_str!("../profiles/home_move/fixtures/error-home-moved.json");
        let (_dir, conn, listener) = crate::transport::tests::served_connection();
        let replies = vec![(503, moving.to_owned()), (409, moved.to_owned())];
        let server = crate::views::tests::serve_requests(listener, replies);
        let answer = [AnswerDraft {
            decision_id: "d-1".into(),
            revision: 1,
            option_id: Some("opt-1".into()),
            note: None,
        }];
        for error in [Error::HomeMoving { retry_after: 30 }, Error::HomeMoved] {
            assert_eq!(
                submit(&conn, &answer, "req-1"),
                Err(SubmitError::Refused(error.home_refusal().unwrap().into()))
            );
        }
        server.join().unwrap();
    }
}
