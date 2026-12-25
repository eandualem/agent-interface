//! Core's Response reads and the record feeds shown by quick views and
//! Documents panes; these never publish or acknowledge.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::{
    Api, UNREADABLE,
    decisions::{Block, Link},
};

/// A record feed, and the page of it to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReportQuery {
    /// Waiting on You, which reads the Decisions routes: it is no feed here,
    /// and reading it as one is refused without a request.
    Waiting,
    /// Answers, newest publication first; the ID is exclusive.
    Responses(Option<u64>),
    /// Latest revision per durable document, optionally by stable author.
    Documents(Option<u64>, Option<String>),
}

/// Default query before a feed is selected.
impl Default for ReportQuery {
    fn default() -> Self {
        Self::Waiting
    }
}

impl ReportQuery {
    fn path(&self, agent: Option<&str>) -> String {
        let mut path = match self {
            Self::Waiting => unreachable!("Waiting on You reads the Decisions routes"),
            Self::Documents(..) => unreachable!("documents have their own endpoint"),
            Self::Responses(before) => {
                let mut path = format!("/api/responses?limit={RESPONSE_PAGE}");
                if let Some(id) = before {
                    path.push_str(&format!("&before_id={id}"));
                }
                path
            }
        };
        if let Some(agent) = agent {
            path.push_str("&agent=");
            path.push_str(&super::encode(agent));
        }
        path
    }
}

/// Authored text, distinct from runtime state or a permission request.
#[derive(Clone, Debug, PartialEq)]
pub enum ReportContent {
    /// Metadata only; HTML is fetched on explicit open.
    Document(super::DocumentMetadata),
    /// A retained direct answer. Action is free text, not a pending-state flag.
    Response {
        /// The person's question.
        question: String,
        /// The author's answer.
        answer: String,
        /// What follows from it.
        action: String,
        /// A direct correction, if the server reports one.
        superseded_by: Option<u64>,
        /// The answer as text blocks, to draw; none from a service older
        /// than blocks, which leaves the answer's Markdown to draw.
        blocks: Vec<Block>,
        /// The plan item the answer belongs to, when its author named one.
        part_of: Option<Link>,
        /// When the first answer of its correction chain was published,
        /// which, with the chain's number, names the chain: the service has
        /// begun its numbering again within one profile. `None` when the
        /// first answer could not be read.
        began: Option<String>,
    },
}

/// A record's stable identity and authored contents.
#[derive(Clone, Debug, PartialEq)]
pub struct ReportItem {
    /// Publication ID in its feed.
    pub id: u64,
    /// Current agent name, falling back to the original author name.
    pub author: String,
    /// Stable author identity used to validate feedback routing.
    pub author_id: Option<String>,
    /// Whether the provider resolved the author to a current agent, so
    /// `author` names that agent rather than a retained, reusable name.
    pub registered: bool,
    /// Server publication timestamp.
    pub created_at: String,
    /// Answers: the root of the correction chain, which keys the record's
    /// conversation. `None` when the record has none.
    pub conversation_id: Option<String>,
    /// The record itself.
    pub content: ReportContent,
}

impl ReportItem {
    /// The row's complete title.
    pub fn title(&self) -> &str {
        match &self.content {
            ReportContent::Document(metadata) => &metadata.title,
            ReportContent::Response { question, .. } => question,
        }
    }

    /// The conversation about this record, when the provider names one.
    pub fn conversation(&self) -> Option<(crate::conversations::Kind, String)> {
        use crate::conversations::Kind;
        match &self.content {
            ReportContent::Document(metadata) => {
                Some((Kind::Document, metadata.document_id.clone()))
            }
            ReportContent::Response { .. } => Some((Kind::Response, self.conversation_id.clone()?)),
        }
    }
}

/// A bounded page, plus the exact next read if more records exist.
#[derive(Clone, Debug, PartialEq)]
pub struct ReportPage {
    /// Records with content; authors with no report are omitted.
    pub items: Vec<ReportItem>,
    /// Continue this same feed without changing its filters.
    pub next: Option<ReportQuery>,
    /// Configured agents and this page's authors, for choosing a feed filter.
    pub agents: Vec<String>,
    /// The CLI each configured agent runs in, by agent name.
    pub runtimes: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct RawResponseRecord {
    id: u64,
    author_name: String,
    #[serde(default)]
    author_id: Option<String>,
    agent_name: Option<String>,
    created_at: String,
    #[serde(default, deserialize_with = "conversation_id")]
    conversation_id: Option<String>,
    #[serde(deserialize_with = "response_object")]
    response: ResponseText,
    superseded_by: Option<u64>,
    #[serde(default, deserialize_with = "super::decisions::blocks")]
    blocks: Vec<Block>,
    #[serde(default)]
    part_of: Option<Link>,
}

/// A chain root as the provider writes it, a number or a string.
fn conversation_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id {
        Number(u64),
        Text(String),
    }
    Ok(match Option::<Id>::deserialize(deserializer)? {
        Some(Id::Number(id)) => Some(id.to_string()),
        Some(Id::Text(id)) => Some(id),
        None => None,
    })
}

#[derive(Deserialize)]
struct ResponseText {
    question: String,
    answer: String,
    action: String,
}

fn response_object<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<ResponseText, D::Error> {
    let raw = <&serde_json::value::RawValue>::deserialize(deserializer)?;
    if !super::is_json_object(raw.get().as_bytes()) {
        return Err(serde::de::Error::custom("expected response object"));
    }
    serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)
}

pub(super) fn read(
    api: &Api<'_>,
    query: &ReportQuery,
    agent: Option<&str>,
) -> Result<ReportPage, &'static str> {
    let mut page = match query {
        ReportQuery::Documents(before, author) => {
            return super::documents::read_list(api, *before, author.as_deref(), agent);
        }
        ReportQuery::Responses(_) => read_responses(api, query, agent)?,
        // Waiting on You reads the Decisions routes: it has no feed to read.
        ReportQuery::Waiting => return Err(UNREADABLE),
    };
    // An unavailable roster must not prevent reading answers. Authors on the
    // current page still provide choices, including retained historical names.
    if let Ok(agents) = super::library::agents(api) {
        for agent in agents {
            page.agents.push(agent.name.clone());
            page.runtimes.insert(agent.name, agent.runtime);
        }
    }
    page.agents.sort_unstable();
    page.agents.dedup();
    Ok(page)
}

/// Responses read in one page: 50 answers of 60,000 characters, each as
/// text and as blocks, stay within [`RESPONSE_PAGE_LIMIT`].
const RESPONSE_PAGE: usize = 50;
/// Pages read at once, so the inbox holds the newest 500.
const RESPONSE_PAGES: usize = 10;
/// The most one page of responses is read up to: each answer holds up to
/// about 130,000 characters, as text and as blocks.
const RESPONSE_PAGE_LIMIT: usize = 32 * 1024 * 1024;

/// [`read`], or, for the newest responses when the newest answer is still
/// the one `known` begins with, `known` again: an answer and a correction
/// are each a new newest answer, so nothing else in it has changed.
pub(super) fn read_knowing(
    api: &Api<'_>,
    query: &ReportQuery,
    agent: Option<&str>,
    known: Option<&ReportPage>,
) -> Result<ReportPage, &'static str> {
    // A read a later page cut short is read whole again. Compare both ID and
    // publication timestamp so restarted numbering within a profile never
    // reuses an obsolete cached feed.
    if let (ReportQuery::Responses(None), Some(known)) = (query, known)
        && (known.next.is_none() || known.items.len() >= RESPONSE_PAGE * RESPONSE_PAGES)
        && newest_response(api, query, agent)?
            == known
                .items
                .first()
                .map(|item| (item.id, item.created_at.clone()))
    {
        return Ok(known.clone());
    }
    read(api, query, agent)
}

/// The newest answer's `(id, created_at)`, read alone.
fn newest_response(
    api: &Api<'_>,
    query: &ReportQuery,
    agent: Option<&str>,
) -> Result<Option<(u64, String)>, &'static str> {
    let path = query
        .path(agent)
        .replacen(&format!("limit={RESPONSE_PAGE}"), "limit=1", 1);
    let page = decode(&api.get(&path)?)?;
    Ok(page
        .items
        .into_iter()
        .next()
        .map(|item| (item.id, item.created_at)))
}

/// Up to [`RESPONSE_PAGES`] pages of responses from `query`'s, as one page
/// whose `next` reads on from the last.
fn read_responses(
    api: &Api<'_>,
    query: &ReportQuery,
    agent: Option<&str>,
) -> Result<ReportPage, &'static str> {
    let fetch = |query: &ReportQuery| {
        api.fetch(&query.path(agent), RESPONSE_PAGE_LIMIT)
            .map_err(|_| super::UNAVAILABLE)
            .and_then(|body| decode(&body))
    };
    let mut page = fetch(query)?;
    for _ in 1..RESPONSE_PAGES {
        let Some(next) = page.next.take() else {
            break;
        };
        // A later page refused, past the limit or too slow, ends the read
        // there: what was read shows, and Older responses tries it again.
        // Such a failure is that page's alone, not the binding's.
        let Ok(more) = fetch(&next) else {
            if matches!(
                api.error.get(),
                Some(crate::profiles::Error::Invalid | crate::profiles::Error::Unavailable)
            ) {
                api.error.set(None);
            }
            page.next = Some(next);
            break;
        };
        page.items.extend(more.items);
        page.agents.extend(more.agents);
        page.next = more.next;
    }
    begin(api, &mut page.items);
    Ok(page)
}

pub(super) fn read_response(api: &Api<'_>, id: u64) -> Result<ReportPage, &'static str> {
    let mut page = decode_response(&api.get(&format!("/api/responses/{id}"))?)?;
    begin(api, &mut page.items);
    Ok(page)
}

/// The most first answers one read fetches alone, for corrections whose
/// first answer it does not hold.
const FIRST_ANSWERS: usize = 16;

/// Give each correction the time its chain's first answer was published:
/// from `items` when they hold that answer, else by reading it alone, up to
/// [`FIRST_ANSWERS`] of them. One that cannot be read leaves its
/// corrections without the time, and is not the binding's failure.
fn begin(api: &Api<'_>, items: &mut [ReportItem]) {
    // A first answer among them names when its own chain began.
    let mut first: BTreeMap<String, Option<String>> = items
        .iter()
        .filter_map(|item| match &item.content {
            ReportContent::Response {
                began: Some(time), ..
            } => Some((item.conversation_id.clone()?, Some(time.clone()))),
            _ => None,
        })
        .collect();
    let mut reads = 0;
    for item in items {
        let (ReportContent::Response { began, .. }, Some(chain)) =
            (&mut item.content, &item.conversation_id)
        else {
            continue;
        };
        if began.is_some() {
            continue;
        }
        if !first.contains_key(chain) {
            if reads == FIRST_ANSWERS {
                continue;
            }
            // A chain is named by a number: anything else names no answer.
            let read = if chain.parse::<u64>().is_err() {
                Err(super::UNAVAILABLE)
            } else {
                reads += 1;
                match api.fetch(&format!("/api/responses/{chain}"), super::VIEW_LIMIT) {
                    Ok(body) => decode_response(&body),
                    // This answer alone could not be read: the others may be.
                    Err(Some(_)) => Err(super::UNAVAILABLE),
                    // The service did not answer: the rest would wait too.
                    Err(None) => {
                        reads = FIRST_ANSWERS;
                        Err(super::UNAVAILABLE)
                    }
                }
            };
            if matches!(
                api.error.get(),
                Some(crate::profiles::Error::Invalid | crate::profiles::Error::Unavailable)
            ) {
                api.error.set(None);
            }
            // Only the chain's own first answer names when it began.
            let time = read.ok().and_then(|page| {
                let item = page.items.into_iter().next()?;
                (item.conversation_id.as_deref() == Some(chain.as_str())
                    && item.id.to_string() == *chain)
                    .then_some(item.created_at)
            });
            first.insert(chain.clone(), time);
        }
        *began = first.get(chain).cloned().flatten();
    }
}

fn response_item(record: RawResponseRecord) -> ReportItem {
    let text = record.response;
    // A first answer is its own chain's beginning, as is an answer the
    // service names no chain for.
    let began = record
        .conversation_id
        .as_deref()
        .is_none_or(|chain| chain == record.id.to_string())
        .then(|| record.created_at.clone());
    ReportItem {
        id: record.id,
        registered: record.agent_name.is_some(),
        author: record.agent_name.unwrap_or(record.author_name),
        author_id: record.author_id,
        created_at: record.created_at,
        conversation_id: record.conversation_id,
        content: ReportContent::Response {
            question: text.question,
            answer: text.answer,
            action: text.action,
            superseded_by: record.superseded_by,
            blocks: record.blocks,
            part_of: record.part_of,
            began,
        },
    }
}

fn decode_response(body: &[u8]) -> Result<ReportPage, &'static str> {
    if body.len() > super::VIEW_LIMIT || !super::is_json_object(body) || !crate::within_depth(body)
    {
        return Err(UNREADABLE);
    }
    let record: RawResponseRecord = serde_json::from_slice(body).map_err(|_| UNREADABLE)?;
    Ok(ReportPage {
        items: vec![response_item(record)],
        next: None,
        agents: Vec::new(),
        runtimes: BTreeMap::new(),
    })
}

/// A page of responses, and the exact read of the next page if more exist.
fn decode(body: &[u8]) -> Result<ReportPage, &'static str> {
    // A page of responses carries each answer twice, as text and as blocks.
    let doc = super::document_up_to(body, RESPONSE_PAGE_LIMIT)?;
    let has_more: bool = doc
        .get("has_more")
        .and_then(|value| serde_json::from_str(value.get()).ok())
        .ok_or(UNREADABLE)?;
    let items: Vec<ReportItem> = super::items::<RawResponseRecord>(&doc)?
        .into_iter()
        .map(response_item)
        .collect();
    let next = if has_more {
        let id: u64 = doc
            .get("next_before_id")
            .and_then(|raw| serde_json::from_str(raw.get()).ok())
            .ok_or(UNREADABLE)?;
        if id == 0 || id > i64::MAX as u64 {
            return Err(UNREADABLE);
        }
        Some(ReportQuery::Responses(Some(id)))
    } else {
        None
    };
    let agents = items.iter().map(|item| item.author.clone()).collect();
    Ok(ReportPage {
        items,
        next,
        agents,
        runtimes: BTreeMap::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn answers_keep_their_authors_chains_and_paging() {
        let answers = json!({"items":[{"id":7,"author_name":"worker","agent_name":null,
            "created_at":"2026-10-24T09:00:00Z","response":{"question":"What happened?","answer":"Done.","action":"Choose one"},
            "superseded_by":9}],"has_more":true,"next_before_id":7});
        let page = decode(&serde_json::to_vec(&answers).unwrap()).unwrap();
        assert_eq!(page.items[0].author, "worker");
        assert!(!page.items[0].registered);
        // An answer the service names no chain for begins its own.
        assert!(page.items[0].conversation_id.is_none());
        assert!(matches!(
            &page.items[0].content,
            ReportContent::Response { began: Some(time), .. } if time == "2026-10-24T09:00:00Z"
        ));
        let detail = decode_response(&serde_json::to_vec(&answers["items"][0]).unwrap()).unwrap();
        assert_eq!(detail.items, page.items);
        assert!(detail.next.is_none());
        assert_eq!(
            page.next.unwrap().path(None),
            "/api/responses?limit=50&before_id=7"
        );
    }

    #[test]
    fn read_knowing_reuses_unchanged_newest_page_and_waiting_query_is_refused() {
        let row = |id: u64, answer: &str| {
            json!({
                "id": id,
                "author_name": "worker",
                "agent_name": "worker",
                "created_at": "2026-10-24T09:00:00Z",
                "conversation_id": id,
                "response": {"question": "Status?", "answer": answer, "action": ""},
                "superseded_by": null
            })
        };
        let cached = json!({
            "items": [row(7, "Green."), row(6, "Earlier cached row.")],
            "has_more": false,
            "next_before_id": null
        });
        let head = json!({
            "items": [row(7, "Green.")],
            "has_more": false,
            "next_before_id": null
        });
        let known = decode(&serde_json::to_vec(&cached).unwrap()).unwrap();
        assert_eq!(
            ReportQuery::Responses(Some(7)).path(Some("a b")),
            "/api/responses?limit=50&before_id=7&agent=a%20b"
        );

        let reply = |body: serde_json::Value| {
            let s = body.to_string();
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{s}",
                s.len()
            )
        };
        let (_dir, conn, listener) = crate::transport::tests::served_connection();
        let server = crate::transport::tests::serve_on(
            listener,
            None,
            reply(head),
            std::time::Duration::ZERO,
        );
        let api = Api::new(&conn, &|| true);

        // Waiting query is refused immediately without a network call.
        assert_eq!(
            read_knowing(&api, &ReportQuery::Waiting, None, None),
            Err(UNREADABLE)
        );

        // read_knowing checks only limit=1 and reuses the multi-row `known` page when newest ID still matches.
        let reused = read_knowing(&api, &ReportQuery::Responses(None), None, Some(&known)).unwrap();
        assert_eq!(reused, known);

        let request = server.join().unwrap();
        assert!(request.starts_with("GET /api/responses?limit=1 HTTP/1.1\r\n"));
        // Non-object envelopes and nested positional arrays must be rejected or skipped.
        assert_eq!(decode_response(b"[]"), Err(UNREADABLE));
        let positional_page = decode(
            br#"{"items":[[7,"w",null,"w","2026-10-24T09:00:00Z",7,["q","a","act"],null,[],null]],"has_more":false}"#,
        )
        .unwrap();
        assert!(positional_page.items.is_empty());
        let positional_nested = decode(
            br#"{"items":[{"id":7,"author_name":"w","agent_name":"w","created_at":"2026-10-24T09:00:00Z","response":["q","a","act"],"superseded_by":null}],"has_more":false}"#,
        )
        .unwrap();
        assert!(positional_nested.items.is_empty());
    }
}
