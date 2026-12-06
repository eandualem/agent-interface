//! Existing Backbone report and Response reads; these never publish or acknowledge.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::{
    Api, UNREADABLE,
    decisions::{Block, Link},
    document,
};

/// A page in one of Backbone's separate authored feeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReportQuery {
    /// Latest report per registered author, with owner blockers first.
    Latest(Option<String>),
    /// Report history, newest publication first.
    Recent(Option<String>),
    /// Answers, newest publication first; the ID is exclusive.
    Responses(Option<u64>),
    /// Latest revision per durable document, optionally by stable author.
    Documents(Option<u64>, Option<String>),
}

/// A pane opens on what waits on its owner.
impl Default for ReportQuery {
    fn default() -> Self {
        Self::Latest(None)
    }
}

impl ReportQuery {
    fn path(&self, agent: Option<&str>) -> String {
        let mut path = match self {
            Self::Latest(cursor) | Self::Recent(cursor) => {
                let mut path = format!(
                    "/api/reports?limit=20&history={}",
                    matches!(self, Self::Recent(_))
                );
                if let Some(cursor) = cursor {
                    path.push_str("&cursor=");
                    path.push_str(&super::encode(cursor));
                }
                path
            }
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

/// One authored section; its links are shown only after a user chooses the record.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ReportSection {
    /// The author's text.
    pub text: String,
    /// Titled links supplied by the author. Nothing fetches them automatically.
    #[serde(default)]
    pub links: Vec<ReportLink>,
    /// Present for a report's blocker section only.
    #[serde(default)]
    pub kind: String,
}

/// A reference in an authored report.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ReportLink {
    /// Display title.
    pub title: String,
    /// Authored URL, kept as text.
    pub url: String,
}

/// Authored text, distinct from runtime state or a permission request.
#[derive(Clone, Debug, PartialEq)]
pub enum ReportContent {
    /// Metadata only; HTML is fetched on explicit open.
    Document(super::DocumentMetadata),
    /// Progress report sections in their original order.
    Progress {
        /// Authored active/blocked/complete/inactive status.
        status: String,
        /// Goal, progress, blocker, next and optional note.
        sections: Vec<(&'static str, ReportSection)>,
    },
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
    /// Reports and answers: the root of the correction chain, which keys the
    /// record's conversation. `None` when the record has none.
    pub conversation_id: Option<String>,
    /// The record itself.
    pub content: ReportContent,
}

impl ReportItem {
    /// The row's complete title.
    pub fn title(&self) -> &str {
        match &self.content {
            ReportContent::Document(metadata) => &metadata.title,
            ReportContent::Progress { sections, .. } => &sections[0].1.text,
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
            ReportContent::Progress { .. } => Some((Kind::Report, self.conversation_id.clone()?)),
            ReportContent::Response { .. } => Some((Kind::Response, self.conversation_id.clone()?)),
        }
    }

    /// Only use this on the latest-per-author feed to describe current needs.
    pub fn needs_owner(&self) -> bool {
        matches!(&self.content, ReportContent::Progress { sections, .. }
            if sections.iter().any(|(name, section)| *name == "Blocker" && section.kind == "owner"))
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
struct Record<T> {
    id: u64,
    author_name: String,
    #[serde(default)]
    author_id: Option<String>,
    agent_name: Option<String>,
    created_at: String,
    #[serde(default, deserialize_with = "conversation_id")]
    conversation_id: Option<String>,
    #[serde(flatten)]
    content: T,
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
struct Progress {
    report: ProgressText,
}

#[derive(Deserialize)]
struct ProgressText {
    status: String,
    goal: ReportSection,
    progress: ReportSection,
    blockers: ReportSection,
    next: ReportSection,
    note: Option<ReportSection>,
}

#[derive(Deserialize)]
struct Response {
    response: ResponseText,
    superseded_by: Option<u64>,
    #[serde(default)]
    blocks: Vec<Block>,
    #[serde(default)]
    part_of: Option<Link>,
}

#[derive(Deserialize)]
struct ResponseText {
    question: String,
    answer: String,
    action: String,
}

pub(super) fn read(
    api: &Api<'_>,
    query: &ReportQuery,
    agent: Option<&str>,
) -> Result<ReportPage, &'static str> {
    if let ReportQuery::Documents(before, author) = query {
        return super::documents::read_list(api, *before, author.as_deref(), agent);
    }
    let mut page = if let ReportQuery::Responses(_) = query {
        read_responses(api, query, agent)?
    } else {
        decode(&api.get(&query.path(agent))?, query)?
    };
    // An unavailable roster must not prevent reading reports. Authors on the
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
    // A read a later page cut short is read whole again.
    if let (ReportQuery::Responses(None), Some(known)) = (query, known)
        && (known.next.is_none() || known.items.len() >= RESPONSE_PAGE * RESPONSE_PAGES)
        && newest_response(api, query, agent)? == known.items.first().map(|item| item.id)
    {
        return Ok(known.clone());
    }
    read(api, query, agent)
}

/// The newest answer's ID, read alone.
fn newest_response(
    api: &Api<'_>,
    query: &ReportQuery,
    agent: Option<&str>,
) -> Result<Option<u64>, &'static str> {
    let path = query
        .path(agent)
        .replacen(&format!("limit={RESPONSE_PAGE}"), "limit=1", 1);
    let page = decode(&api.get(&path)?, query)?;
    Ok(page.items.first().map(|item| item.id))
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
            .and_then(|body| decode(&body, query))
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

fn response_item(record: Record<Response>) -> ReportItem {
    let text = record.content.response;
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
            superseded_by: record.content.superseded_by,
            blocks: record.content.blocks,
            part_of: record.content.part_of,
            began,
        },
    }
}

fn progress_item(record: Record<Progress>) -> ReportItem {
    let text = record.content.report;
    let mut sections = vec![
        ("Goal", text.goal),
        ("Progress", text.progress),
        ("Blocker", text.blockers),
        ("Next", text.next),
    ];
    if let Some(note) = text.note {
        sections.push(("Note", note));
    }
    ReportItem {
        id: record.id,
        registered: record.agent_name.is_some(),
        author: record.agent_name.unwrap_or(record.author_name),
        author_id: record.author_id,
        created_at: record.created_at,
        conversation_id: record.conversation_id,
        content: ReportContent::Progress {
            status: text.status,
            sections,
        },
    }
}

/// Read an explicitly linked progress report without searching a rolling feed.
pub(super) fn read_report(api: &Api<'_>, id: u64) -> Result<ReportPage, &'static str> {
    let body = api.get(&format!("/api/reports/{id}"))?;
    document(&body)?;
    let record: Record<Progress> = serde_json::from_slice(&body).map_err(|_| UNREADABLE)?;
    Ok(ReportPage {
        items: vec![progress_item(record)],
        next: None,
        agents: Vec::new(),
        runtimes: BTreeMap::new(),
    })
}

fn decode_response(body: &[u8]) -> Result<ReportPage, &'static str> {
    document(body)?;
    let record = serde_json::from_slice(body).map_err(|_| UNREADABLE)?;
    Ok(ReportPage {
        items: vec![response_item(record)],
        next: None,
        agents: Vec::new(),
        runtimes: BTreeMap::new(),
    })
}

fn decode(body: &[u8], query: &ReportQuery) -> Result<ReportPage, &'static str> {
    // A page of responses carries each answer twice, as text and as blocks.
    let doc = match query {
        ReportQuery::Responses(_) => super::document_up_to(body, RESPONSE_PAGE_LIMIT)?,
        _ => document(body)?,
    };
    let has_more: bool = doc
        .get("has_more")
        .and_then(|value| serde_json::from_str(value.get()).ok())
        .ok_or(UNREADABLE)?;
    let mut items = Vec::new();
    let next = match query {
        ReportQuery::Documents(..) => return Err(UNREADABLE),
        ReportQuery::Latest(_) | ReportQuery::Recent(_) => {
            #[derive(Deserialize)]
            struct Entry {
                record: Option<Record<Progress>>,
            }
            for entry in super::items::<Entry>(&doc)? {
                let Some(record) = entry.record else { continue };
                items.push(progress_item(record));
            }
            if has_more {
                let cursor: String = doc
                    .get("next_cursor")
                    .and_then(|raw| serde_json::from_str(raw.get()).ok())
                    .ok_or(UNREADABLE)?;
                if cursor.is_empty() || cursor.len() > 1024 {
                    return Err(UNREADABLE);
                }
                Some(match query {
                    ReportQuery::Latest(_) => ReportQuery::Latest(Some(cursor)),
                    _ => ReportQuery::Recent(Some(cursor)),
                })
            } else {
                None
            }
        }
        ReportQuery::Responses(_) => {
            for record in super::items::<Record<Response>>(&doc)? {
                items.push(response_item(record));
            }
            if has_more {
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
            }
        }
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
    fn a_page_of_long_answers_decodes_past_the_view_limit() {
        // Over the 4 MiB other feeds stop at, within a page of responses.
        let answer = "a".repeat(5 * 1024 * 1024);
        let page = json!({"items":[{
            "id":3,"author_name":"worker","agent_name":"worker","created_at":"2026-10-24T10:00:00Z",
            "conversation_id":3,"superseded_by":null,
            "response":{"question":"Why?","answer":answer,"action":"None."}
        }],"has_more":false});
        let body = serde_json::to_vec(&page).unwrap();
        let read = decode(&body, &ReportQuery::Responses(None)).unwrap();
        assert_eq!(read.items.len(), 1);
        assert!(decode(&body, &ReportQuery::Recent(None)).is_err());
    }

    #[test]
    fn feeds_keep_owner_needs_answers_and_paging_distinct() {
        let section = |text: &str| json!({"text":text,"links":[]});
        let reports = json!({"items":[{"record":null},{"record":{
            "id":8,"author_name":"worker","agent_name":"renamed","created_at":"2026-10-24T10:00:00Z",
            "report":{"status":"active","goal":section("A goal"),"progress":section("Work continues"),
                "blockers":{"text":"Choose one","links":[],"kind":"owner"},"next":section("Continue"),"note":null}
        }}],"has_more":true,"next_cursor":"opaque+/= value"});
        let page = decode(
            &serde_json::to_vec(&reports).unwrap(),
            &ReportQuery::Latest(None),
        )
        .unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].author, "renamed");
        assert!(page.items[0].registered);
        assert!(page.items[0].needs_owner());
        assert_eq!(
            page.next.unwrap().path(None),
            "/api/reports?limit=20&history=false&cursor=opaque%2B%2F%3D%20value"
        );
        let answers = json!({"items":[{"id":7,"author_name":"worker","agent_name":null,
            "created_at":"2026-10-24T09:00:00Z","response":{"question":"What happened?","answer":"Done.","action":"Choose one"},
            "superseded_by":9}],"has_more":true,"next_before_id":7});
        let page = decode(
            &serde_json::to_vec(&answers).unwrap(),
            &ReportQuery::Responses(None),
        )
        .unwrap();
        assert_eq!(page.items[0].author, "worker");
        assert!(!page.items[0].registered);
        assert!(!page.items[0].needs_owner());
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
    fn agent_filters_apply_to_each_feed_and_its_pagination() {
        for (query, expected) in [
            (
                ReportQuery::Latest(Some("page+2".into())),
                "/api/reports?limit=20&history=false&cursor=page%2B2",
            ),
            (
                ReportQuery::Recent(None),
                "/api/reports?limit=20&history=true",
            ),
            (
                ReportQuery::Responses(Some(7)),
                "/api/responses?limit=50&before_id=7",
            ),
        ] {
            assert_eq!(
                query.path(Some("worker&history=false")),
                format!("{expected}&agent=worker%26history%3Dfalse")
            );
            assert_eq!(query.path(None), expected);
        }
    }
}
