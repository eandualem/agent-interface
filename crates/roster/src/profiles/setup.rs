//! Immutable schema-4 first-agent setup and cancellation, without execution.
//! Every event is checked against the request ID, and the result also
//! against the action: events carry no other identity.

pub mod join;
mod outcome;
mod recovery;
pub mod service;
pub mod start;

use super::{Error, Profile, present, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

/// The setup schema the Agent Interface Core service takes.
const SCHEMA_VERSION: u32 = 4;
/// Historical setup schema retained by pre-0.5.0 installations; validated for
/// read/forget continuity only and never replayed against schema-4 Core.
const LEGACY_SCHEMA_VERSION: u32 = 3;
const REQUEST_LIMIT: usize = 32_768;
/// A request of the most bytes, with its action changed to the longer one.
const CANCEL_LIMIT: usize = 32_775;
/// The most bytes one line of setup's output may have.
pub const LINE_LIMIT: usize = 64 * 1024;
/// The most bytes setup's output may have.
pub const OUTPUT_LIMIT: usize = 1024 * 1024;
/// The highest sequence number an event of one run may have.
pub const EVENT_LIMIT: u64 = 1024;
/// The most characters a written brief may have.
const BRIEF_LIMIT: usize = 16_000;
/// The most characters an agent's folder may have.
const DIRECTORY_LIMIT: usize = 4096;
/// The only template the core starter has.
const TEMPLATE: &str = "orchestrator-v1";
/// What setup counts as white space when it asks whether a brief is blank:
/// Unicode's White_Space and ECMAScript's together.
const WHITE_SPACE: &[char] = &[
    '\t', '\n', '\u{b}', '\u{c}', '\r', ' ', '\u{85}', '\u{a0}', '\u{1680}', '\u{2000}',
    '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}',
    '\u{2009}', '\u{200a}', '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}',
];

/// Brief input selected before an immutable setup request is prepared.
#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Brief {
    /// The starter's brief, `orchestrator-v1`; never a consumer filesystem path.
    Template {
        /// Stable template identifier supplied by the provider.
        template: String,
    },
    /// Explicit instructions supplied by the user.
    Text {
        /// User-authored instructions sent with this request.
        text: String,
    },
}

/// How the first agent is asked to run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// In the agent sandbox; a machine that can't make one refuses it.
    #[default]
    Sandboxed,
    /// With no agent sandbox, only its tool's own permission settings. Only
    /// a person's explicit choice, sent only where
    /// [`setup_agent_mode_listed`](super::Connection::setup_agent_mode_listed).
    Unsandboxed,
}

impl Mode {
    fn is_sandboxed(&self) -> bool {
        *self == Self::Sandboxed
    }
}

/// Agent choices; the provider owns validation and effects in its own context.
#[derive(Clone, Serialize, Deserialize)]
pub struct Agent {
    /// Requested agent name.
    pub name: String,
    /// Explicit project directory, not a profile data directory.
    pub directory: PathBuf,
    /// Whether the provider may create that project directory.
    pub create_directory: bool,
    /// Runtime ID from the profile-specific catalog.
    pub runtime: String,
    /// Optional model ID from that catalog.
    pub model: Option<String>,
    /// Explicit brief input.
    pub brief: Brief,
    /// Make this agent the profile's orchestrator. Sent only when chosen,
    /// so a request without it is the one every Core takes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub orchestrator: bool,
    /// Whether it runs in the agent sandbox. Left out when it does, so that
    /// request is the one every Core takes.
    #[serde(default, skip_serializing_if = "Mode::is_sandboxed")]
    pub mode: Mode,
}

/// The two actions share the original request ID and all original choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Prepare and start the first agent.
    FirstAgent,
    /// Cancel only that original first-agent request, if the provider says safe.
    CancelFirstAgent,
}

impl Action {
    /// The action as requests and results name it.
    fn name(self) -> &'static str {
        match self {
            Action::FirstAgent => "first_agent",
            Action::CancelFirstAgent => "cancel_first_agent",
        }
    }
}

/// Prepared request bytes and the profile they are for. Neither submission,
/// cancellation, nor an uncertain outcome can allocate a replacement request
/// or retarget it.
pub struct Prepared {
    schema_version: u32,
    request_id: String,
    profile_id: String,
    name: String,
    first: Vec<u8>,
    cancel: Vec<u8>,
}

impl Prepared {
    /// Capture a profile and explicit setup choices.
    pub fn first_agent(
        request_id: &str,
        profile: &Profile,
        agent: Agent,
        start_greeting: bool,
    ) -> Result<Self, Error> {
        Self::prepare_with_version(
            SCHEMA_VERSION,
            request_id,
            &profile.item.profile_id,
            agent,
            start_greeting,
        )
    }

    /// Check every field as the contract words it, so the service never has
    /// to refuse a request the app could have refused.
    fn prepare_with_version(
        schema_version: u32,
        request_id: &str,
        profile_id: &str,
        agent: Agent,
        start_greeting: bool,
    ) -> Result<Self, Error> {
        if !request_id_form(request_id) || !crate::is_lower_hex(profile_id, 12) || !choices(&agent)
        {
            return Err(Error::Invalid);
        }
        let name = agent.name.clone();
        let mut body = json!({"schema_version":schema_version,"request_id":request_id,"action":"first_agent","profile_id":profile_id,"agent":agent,"start_greeting":start_greeting});
        let first = serde_json::to_vec(&body).map_err(|_| Error::Invalid)?;
        body["action"] = json!("cancel_first_agent");
        let cancel = serde_json::to_vec(&body).map_err(|_| Error::Invalid)?;
        if first.len() > REQUEST_LIMIT || cancel.len() > CANCEL_LIMIT {
            return Err(Error::Invalid);
        }
        Ok(Self {
            schema_version,
            request_id: request_id.into(),
            profile_id: profile_id.into(),
            name,
            first,
            cancel,
        })
    }
    /// Whether this record came from an earlier setup schema and cannot be
    /// submitted or retried against the current Core wire contract.
    pub fn is_legacy(&self) -> bool {
        self.schema_version != SCHEMA_VERSION
    }
    /// Exact original or cancellation body, including the same request ID.
    pub fn bytes(&self, action: Action) -> &[u8] {
        match action {
            Action::FirstAgent => &self.first,
            Action::CancelFirstAgent => &self.cancel,
        }
    }
    /// The profile the request is for; no connection authority is implied.
    pub fn profile_id(&self) -> &str {
        &self.profile_id
    }
    /// The agent this request adds.
    pub fn agent_name(&self) -> &str {
        &self.name
    }
    /// The runtime this request's agent uses.
    pub fn runtime(&self) -> Option<String> {
        let body: Value = serde_json::from_slice(&self.first).ok()?;
        body["agent"]["runtime"].as_str().map(str::to_owned)
    }
    /// Original durable operation ID.
    pub fn request_id(&self) -> &str {
        &self.request_id
    }
    /// A fresh bounded output stream for one submission or exact retry.
    pub fn stream(&self, action: Action) -> Stream {
        self.stream_for_schema(action, SCHEMA_VERSION)
    }

    fn stream_for_schema(&self, action: Action, schema_version: u32) -> Stream {
        Stream {
            lines: LineBuffer::default(),
            decoder: Decoder {
                schema_version,
                request_id: self.request_id.clone(),
                profile_id: self.profile_id.clone(),
                name: self.name.clone(),
                action,
                sequence: 0,
                result: None,
            },
        }
    }
}

/// A UUIDv7 in its simple form, as the contract's pattern says.
fn request_id_form(id: &str) -> bool {
    let bytes = id.as_bytes();
    crate::is_lower_hex(id, 32)
        && bytes[12] == b'7'
        && matches!(bytes[16], b'8' | b'9' | b'a' | b'b')
}

/// Whether every choice is one the contract takes.
fn choices(agent: &Agent) -> bool {
    let directory = agent.directory.to_str().is_some_and(|directory| {
        directory.starts_with('/')
            && directory.chars().count() <= DIRECTORY_LIMIT
            && !directory.split('/').any(|part| part == "..")
            && !directory.chars().any(char::is_control)
    });
    let mut runtime = agent.runtime.chars();
    let runtime = agent.runtime.len() <= 40
        && runtime.next().is_some_and(|c| c.is_ascii_lowercase())
        && runtime.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && agent.runtime != "shell";
    let model = agent.model.as_ref().is_none_or(|model| {
        model.len() <= 500
            && model.starts_with(|c: char| c.is_ascii_alphanumeric())
            && model
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '/' | '-'))
    });
    let brief = match &agent.brief {
        Brief::Template { template } => template == TEMPLATE,
        Brief::Text { text } => {
            !text.chars().all(|c| WHITE_SPACE.contains(&c))
                && text.chars().count() <= BRIEF_LIMIT
                && !text.contains('\0')
        }
    };
    crate::valid_agent(&agent.name)
        && agent.name.len() <= 128
        && directory
        && runtime
        && model
        && brief
}

/// A value setup's events may carry that the app keeps as it came: a step's
/// status, a result's status, code and retry, and a launch, bounded.
pub fn token(text: &str) -> bool {
    valid_id(text) && text.len() <= 128
}

/// Whether the JSON text `bytes` says no key twice in any object, at any
/// depth, read or not: a key said twice is refused before any field is
/// read, so no reading of it can take the last one.
pub fn unique_keys(bytes: &[u8]) -> bool {
    use serde::de::{Error as _, MapAccess, SeqAccess, Visitor};
    use std::{collections::HashSet, fmt};
    struct Unique;
    impl<'de> Deserialize<'de> for Unique {
        fn deserialize<D: serde::Deserializer<'de>>(json: D) -> Result<Unique, D::Error> {
            json.deserialize_any(Unique)
        }
    }
    impl<'de> Visitor<'de> for Unique {
        type Value = Unique;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a JSON value")
        }
        fn visit_bool<E>(self, _: bool) -> Result<Unique, E> {
            Ok(Unique)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Unique, E> {
            Ok(Unique)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Unique, E> {
            Ok(Unique)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Unique, E> {
            Ok(Unique)
        }
        fn visit_str<E>(self, _: &str) -> Result<Unique, E> {
            Ok(Unique)
        }
        fn visit_unit<E>(self) -> Result<Unique, E> {
            Ok(Unique)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Unique, A::Error> {
            while items.next_element::<Unique>()?.is_some() {}
            Ok(Unique)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Unique, A::Error> {
            let mut keys = HashSet::new();
            while let Some(key) = fields.next_key::<String>()? {
                if !keys.insert(key) {
                    return Err(A::Error::custom("a key said twice"));
                }
                fields.next_value::<Unique>()?;
            }
            Ok(Unique)
        }
    }
    let mut json = serde_json::Deserializer::from_slice(bytes);
    Unique::deserialize(&mut json).is_ok() && json.end().is_ok()
}

/// The most characters of setup's message the app keeps.
const MESSAGE_LIMIT: usize = 600;

/// Setup's `message` as the app keeps it: plain text on one line, with
/// control characters, Unicode's direction controls and zero-width
/// characters taken out, at most 600 characters, ending in an ellipsis
/// after its last whole word when it was cut.
pub fn one_line(message: &str) -> String {
    let plain: String = message
        .chars()
        .map(|c| {
            // Unicode's Bidi_Control set, and the zero-width characters.
            let hidden = c.is_control()
                || matches!(
                    c,
                    '\u{061c}'
                        | '\u{200b}'..='\u{200f}'
                        | '\u{202a}'..='\u{202e}'
                        | '\u{2060}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{feff}'
                );
            if hidden { ' ' } else { c }
        })
        .collect();
    let line = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MESSAGE_LIMIT {
        return line;
    }
    let mut cut = line.chars().take(MESSAGE_LIMIT).collect::<String>();
    // The character after the cut says whether it ends a word: then the
    // last word stays, otherwise it goes, unless it is the only one.
    cut.pop();
    let ends_word = line.chars().nth(MESSAGE_LIMIT - 1) == Some(' ');
    if !ends_word && let Some(space) = cut.rfind(' ') {
        cut.truncate(space);
    }
    cut.truncate(cut.trim_end().len());
    cut.push('\u{2026}');
    cut
}

/// Validated progress or terminal outcome. Of setup's own words only its
/// message is kept, as one bounded line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// The profile the request is for, retained for deferred consumers.
    pub profile_id: String,
    /// Original operation ID, retained for deferred consumers.
    pub request_id: String,
    /// Original setup or cancellation action.
    pub action: Action,
    /// Monotonic sequence within this invocation.
    pub sequence: u64,
    /// Step name, absent on final results.
    pub step: Option<String>,
    /// Status as it came, including one this app doesn't know.
    pub status: String,
    /// Bounded result code, absent on progress.
    pub code: Option<String>,
    /// Retry policy as the result gave it, including one this app doesn't know.
    pub retry: Option<String>,
    /// Provider-confirmed safe cancellation of precisely the original request.
    pub cancelled: bool,
    /// Agent name only when readiness was explicitly confirmed for the requested agent.
    pub ready_agent: Option<String>,
    /// Provider launch identifier, when readiness was confirmed with one.
    pub launch_id: Option<String>,
    /// A result's message as one line of plain text, absent when it said
    /// nothing and on progress.
    pub message: Option<String>,
    /// The machine can sandbox an agent, but a tool that agents need there is
    /// missing or can't be used as installed. Known only from the answer itself:
    /// [`Prepared::outcome_checkpoint`] doesn't keep it.
    pub tool_unusable: bool,
}

/// What every line of the setup command's output has. The fields its kind
/// defines are read after it, and only those: anything else, a field of the
/// other kind among them, is ignored. Each is read from the line itself, so
/// a field it defines said twice is refused.
#[derive(Deserialize)]
struct Wire {
    schema_version: u32,
    request_id: String,
    seq: u64,
    #[serde(rename = "type")]
    kind: String,
}

/// What a step event defines. It carries no action.
#[derive(Deserialize)]
struct StepWire {
    step: String,
    status: String,
}

/// What a result event defines.
#[derive(Deserialize)]
struct ResultWire {
    action: String,
    status: String,
    code: String,
    /// Kept as one bounded line of plain text.
    message: String,
    retry: String,
    completed_steps: Vec<String>,
    /// An object; what its action defines of it is read on its own.
    data: Value,
}

/// A result's `data`, read from the line itself as its action defines
/// it, so a field of it said twice is refused.
#[derive(Deserialize)]
struct DataWire<T> {
    data: T,
}

/// What a first agent's result reports, as the setup guide's `data`
/// table names it: its agent's name, readiness and evidence, or, from a
/// result setup made without reaching the profile, nothing. `launch_id`
/// and `greeting_delivery_id` may be left out or null.
#[derive(Deserialize)]
struct FirstAgentData {
    #[serde(default, deserialize_with = "present")]
    agent_name: Option<String>,
    #[serde(default, deserialize_with = "present")]
    ready: Option<String>,
    #[serde(default, deserialize_with = "present")]
    launch_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    greeting_delivery_id: Option<Option<i64>>,
    #[serde(default, deserialize_with = "present")]
    evidence: Option<String>,
}
impl FirstAgentData {
    /// The three it always has, or nothing at all.
    fn whole(&self) -> bool {
        let said = [
            self.agent_name.is_some(),
            self.ready.is_some(),
            self.evidence.is_some(),
        ];
        said.iter().all(|&said| said)
            || (said.iter().all(|&said| !said)
                && self.launch_id.is_none()
                && self.greeting_delivery_id.is_none())
    }
}

/// What only a first agent's result has.
#[derive(Deserialize)]
struct FirstAgentWire {
    data: FirstAgentData,
    /// More on the code. Whatever stands here can be read, as a word this app
    /// doesn't know says no more than none.
    #[serde(default)]
    reason: Value,
}

/// What a cancellation's result reports: all of it from the one answer
/// that confirms the cancellation, none from any other.
#[derive(Deserialize)]
struct CancelData {
    #[serde(default, deserialize_with = "present")]
    cancelled_request_id: Option<String>,
    #[serde(default, deserialize_with = "present")]
    can_start_new_request: Option<bool>,
}

/// Bounded JSON-lines framing shared by setup streams. Any over-limit read or
/// line error poisons the buffer for all subsequent reads and EOF.
#[derive(Default)]
struct LineBuffer {
    total: usize,
    pending: Vec<u8>,
    failed: bool,
}

impl LineBuffer {
    fn push<T>(
        &mut self,
        bytes: &[u8],
        mut decode: impl FnMut(&[u8]) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        let result = self.push_inner(bytes, &mut decode);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn push_inner<T>(
        &mut self,
        bytes: &[u8],
        decode: &mut impl FnMut(&[u8]) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        if self.failed {
            return Err(Error::Invalid);
        }
        self.total = self.total.checked_add(bytes.len()).ok_or(Error::Invalid)?;
        if self.total > OUTPUT_LIMIT {
            return Err(Error::Invalid);
        }
        self.pending.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
            if end > LINE_LIMIT {
                return Err(Error::Invalid);
            }
            let line: Vec<_> = self.pending.drain(..=end).collect();
            events.push(decode(&line)?);
        }
        if self.pending.len() > LINE_LIMIT {
            return Err(Error::Invalid);
        }
        Ok(events)
    }

    fn finish<T>(mut self, decode: impl FnOnce(&[u8]) -> Result<T, Error>) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Invalid);
        }
        if !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            decode(&line)?;
        }
        Ok(())
    }
}

/// A bounded JSON-lines decoder owned by one exact request and action.
/// Any malformed, foreign or contradictory event poisons this invocation.
pub struct Stream {
    lines: LineBuffer,
    decoder: Decoder,
}

struct Decoder {
    schema_version: u32,
    request_id: String,
    profile_id: String,
    name: String,
    action: Action,
    sequence: u64,
    result: Option<Event>,
}

impl Stream {
    /// Decode zero or more complete lines, preserving partial reads.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Event>, Error> {
        self.lines.push(bytes, |line| self.decoder.line(line))
    }

    /// Require a complete, noncontradictory final outcome. Process exit status
    /// remains the executor's responsibility; EOF alone never implies success.
    pub fn finish(self) -> Result<Event, Error> {
        let Self { lines, mut decoder } = self;
        lines.finish(|line| decoder.line(line))?;
        decoder.result.ok_or(Error::Invalid)
    }
}

/// Common validated step or result envelope decoded from one JSON line of a
/// setup stream.
enum DecodedLine {
    Step {
        seq: u64,
        step: String,
        status: String,
    },
    Result {
        seq: u64,
        status: String,
        code: String,
        retry: String,
        message: Option<String>,
    },
}

/// Validate the envelope and step/result fields shared by every setup stream,
/// in the exact order callers depend on.
fn decode_line_version(
    bytes: &[u8],
    expected_schema: u32,
    request_id: &str,
    sequence: u64,
    has_result: bool,
    action_name: &str,
) -> Result<DecodedLine, Error> {
    if !unique_keys(bytes) {
        return Err(Error::Invalid);
    }
    let wire: Wire = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
    if wire.schema_version != expected_schema {
        return Err(Error::Unsupported);
    }
    if wire.request_id != request_id || wire.seq <= sequence || wire.seq > EVENT_LIMIT || has_result
    {
        return Err(Error::Invalid);
    }
    match wire.kind.as_str() {
        "step" => {
            // A status this app doesn't know is kept as it came.
            let step: StepWire = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
            if !valid_id(&step.step) || !token(&step.status) {
                return Err(Error::Invalid);
            }
            Ok(DecodedLine::Step {
                seq: wire.seq,
                step: step.step,
                status: step.status,
            })
        }
        "result" => {
            let result: ResultWire = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
            if result.action != action_name
                || !token(&result.status)
                || !token(&result.code)
                || !token(&result.retry)
                || result.completed_steps.iter().any(|step| !valid_id(step))
                || !result.data.is_object()
            {
                return Err(Error::Invalid);
            }
            Ok(DecodedLine::Result {
                seq: wire.seq,
                status: result.status,
                code: result.code,
                retry: result.retry,
                message: Some(one_line(&result.message)).filter(|line| !line.is_empty()),
            })
        }
        _ => Err(Error::Invalid),
    }
}

impl Decoder {
    fn line(&mut self, bytes: &[u8]) -> Result<Event, Error> {
        let decoded = decode_line_version(
            bytes,
            self.schema_version,
            &self.request_id,
            self.sequence,
            self.result.is_some(),
            self.action.name(),
        )?;
        let (seq, is_result) = match &decoded {
            DecodedLine::Step { seq, .. } => (*seq, false),
            DecodedLine::Result { seq, .. } => (*seq, true),
        };
        let mut event = Event {
            profile_id: self.profile_id.clone(),
            request_id: self.request_id.clone(),
            action: self.action,
            sequence: seq,
            step: None,
            status: String::new(),
            code: None,
            retry: None,
            cancelled: false,
            ready_agent: None,
            launch_id: None,
            message: None,
            tool_unusable: false,
        };
        match decoded {
            DecodedLine::Step { step, status, .. } => {
                event.step = Some(step);
                event.status = status;
            }
            DecodedLine::Result {
                status,
                code,
                retry,
                message,
                ..
            } => {
                event.status = status;
                event.message = message;
                let completed = event.status == "completed";
                match self.action {
                    Action::CancelFirstAgent => {
                        let data = serde_json::from_slice::<DataWire<CancelData>>(bytes)
                            .map_err(|_| Error::Invalid)?
                            .data;
                        if data.cancelled_request_id.is_some()
                            != data.can_start_new_request.is_some()
                        {
                            return Err(Error::Invalid);
                        }
                        if completed && code == "request_cancelled" {
                            // Only this answer confirms the cancellation; naming
                            // another request contradicts it.
                            if data.cancelled_request_id.as_deref() != Some(&self.request_id)
                                || data.can_start_new_request != Some(true)
                            {
                                return Err(Error::Invalid);
                            }
                            event.cancelled = true;
                        }
                    }
                    Action::FirstAgent => {
                        let FirstAgentWire { data, reason } =
                            serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
                        let launch_id = data.launch_id.clone().flatten();
                        if !data.whole()
                            || [&data.ready, &launch_id]
                                .into_iter()
                                .any(|value| value.as_deref().is_some_and(|value| !token(value)))
                        {
                            return Err(Error::Invalid);
                        }
                        event.tool_unusable =
                            code == "sandbox_unavailable" && reason == "tool_unusable";
                        if completed && code == "agent_ready" {
                            // Ready only for this agent, whose CLI still ran after
                            // its launch; a launch is not always named.
                            if data.agent_name.as_deref() != Some(&self.name)
                                || data.ready.as_deref() != Some("ready")
                            {
                                return Err(Error::Invalid);
                            }
                            event.ready_agent = Some(self.name.clone());
                            event.launch_id = launch_id;
                        }
                    }
                }
                event.code = Some(code);
                event.retry = Some(retry);
            }
        }
        self.sequence = seq;
        if is_result {
            self.result = Some(event.clone());
        }
        Ok(event)
    }
}

#[cfg(test)]
mod tests;
