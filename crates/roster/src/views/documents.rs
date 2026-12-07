//! Durable Backbone document metadata and explicitly requested revision bodies.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Api, ReportContent, ReportItem, ReportPage, ReportQuery, UNAVAILABLE, UNREADABLE};

/// Maximum decoded UTF-8 document size, including inline assets.
pub const DOCUMENT_HTML_LIMIT: usize = 32 * 1024 * 1024;
/// How long reading or publishing a Document waits. On a joined machine,
/// Agent Backbone may take up to 90 s to carry a large one from the home.
pub const DOCUMENT_WAIT: std::time::Duration = std::time::Duration::from_secs(95);
/// How long reading a page of the list waits.
const LIST_WAIT: std::time::Duration = std::time::Duration::from_secs(15);
const METADATA_LIMIT: usize = 8192;
const WIRE_LIMIT: usize = 6 * DOCUMENT_HTML_LIMIT + METADATA_LIMIT;
/// Error wording shown when a document revision or its history is no longer
/// available from Agent Backbone (HTTP 404 or empty revision list).
pub const DOCUMENT_NOT_FOUND: &str =
    "This document revision is no longer available from Agent Backbone.";
const NOT_FOUND: &str = DOCUMENT_NOT_FOUND;

/// Server-owned identity and immutable publication metadata.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct DocumentMetadata {
    /// Revision ID, independent of the document's stable root.
    pub id: u64,
    /// Stable document root, preserved through corrections.
    pub document_id: String,
    /// Stable author identity, preserved through rename and forget.
    pub author_id: String,
    /// Name at publication time.
    pub author_name: String,
    /// Current registered name, if the author still exists.
    pub agent_name: Option<String>,
    /// Authored title.
    pub title: String,
    /// Server publication time in UTC.
    pub created_at: String,
    /// Exact decoded UTF-8 byte count.
    pub content_bytes: usize,
    /// SHA-256 of the exact HTML bytes.
    pub content_sha256: String,
    /// Earlier revision replaced by this publication.
    pub supersedes_id: Option<u64>,
    /// Direct correction, if any; refreshed only on request.
    pub superseded_by: Option<u64>,
    /// What the document is about in one line, as its author wrote it;
    /// absent when none was given, or from a service older than summaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Where it came from, when it was not made here.
    #[serde(
        default,
        deserialize_with = "crate::origin::lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub origin: Option<crate::origin::Origin>,
}

impl DocumentMetadata {
    /// Current name, falling back to the name retained at publication.
    pub fn author(&self) -> &str {
        self.agent_name.as_deref().unwrap_or(&self.author_name)
    }

    /// Whether this app can open it. A larger one is still listed, so a
    /// limit raised by Agent Backbone never hides the rest of the list.
    pub fn openable(&self) -> bool {
        self.content_bytes <= DOCUMENT_HTML_LIMIT
    }

    pub(crate) fn valid(&self) -> bool {
        valid_id(self.id)
            && crate::is_uuid(&self.document_id)
            && crate::is_uuid(&self.author_id)
            && hex(&self.content_sha256, 64)
            && !self.title.is_empty()
            && self.title.chars().count() <= 240
            && self
                .supersedes_id
                .is_none_or(|id| valid_id(id) && id < self.id)
            && self
                .superseded_by
                .is_none_or(|id| valid_id(id) && id > self.id)
    }
}

fn valid_id(id: u64) -> bool {
    id > 0 && id <= i64::MAX as u64
}

fn hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// One retained revision. Its JavaScript state is not retained by the reader.
#[derive(Clone, Debug)]
pub struct DocumentRevision {
    /// Server publication metadata, including any known correction.
    pub metadata: DocumentMetadata,
    /// Exact, size- and digest-checked HTML; never passed credentials.
    /// Empty for one too large to open, whose metadata is still checked.
    pub html: Arc<String>,
}

impl PartialEq for DocumentRevision {
    fn eq(&self, other: &Self) -> bool {
        self.metadata == other.metadata
            && (Arc::ptr_eq(&self.html, &other.html) || *self.html == *other.html)
    }
}

impl Eq for DocumentRevision {}

/// The most documents one page of the list carries.
const PAGE: usize = 100;
/// The most pages one read of the whole list follows.
const PAGES: usize = 5;

/// Read the list from its newest document, or from `before`: up to
/// [`PAGES`] pages, so the person can search, filter and count the whole of
/// what is read.
pub(super) fn read_list(
    api: &Api<'_>,
    before: Option<u64>,
    author_id: Option<&str>,
    agent: Option<&str>,
) -> Result<ReportPage, &'static str> {
    let mut page = read_page(api, before, author_id, agent)?;
    for _ in 1..PAGES {
        let Some(ReportQuery::Documents(Some(next), _)) = page.next else {
            break;
        };
        let more = read_page(api, Some(next), author_id, agent)?;
        page.items.extend(more.items);
        page.agents.extend(more.agents);
        page.next = more.next;
    }
    if let Ok(agents) = super::library::agents(api) {
        page.agents
            .extend(agents.into_iter().map(|agent| agent.name));
    }
    page.agents.sort_unstable();
    page.agents.dedup();
    Ok(page)
}

fn read_page(
    api: &Api<'_>,
    before: Option<u64>,
    author_id: Option<&str>,
    agent: Option<&str>,
) -> Result<ReportPage, &'static str> {
    let mut path = format!("/api/documents?limit={PAGE}");
    if let Some(id) = before {
        if !valid_id(id) {
            return Err(UNREADABLE);
        }
        path.push_str(&format!("&before_id={id}"));
    }
    if let Some(author) = author_id {
        if !crate::is_uuid(author) {
            return Err(UNREADABLE);
        }
        path.push_str("&author_id=");
        path.push_str(author);
    }
    if let Some(agent) = agent {
        path.push_str("&agent=");
        path.push_str(&super::encode(agent));
    }
    let body = fetch(api, &path, super::VIEW_LIMIT, false, LIST_WAIT)?;
    let page = decode_list(&body, author_id)?;
    // A page after a cursor holds only revisions older than it: one that
    // repeats the cursor or an earlier page would list a document twice.
    if let Some(before) = before
        && page.items.iter().any(|item| match &item.content {
            ReportContent::Document(metadata) => metadata.id >= before,
            _ => true,
        })
    {
        return Err(UNREADABLE);
    }
    Ok(page)
}

fn decode_list(body: &[u8], author_id: Option<&str>) -> Result<ReportPage, &'static str> {
    super::document(body)?;
    #[derive(Deserialize)]
    struct Page {
        items: Vec<DocumentMetadata>,
        has_more: bool,
        next_before_id: Option<u64>,
    }
    let page: Page = serde_json::from_slice(body).map_err(|_| UNREADABLE)?;
    if page.items.len() > PAGE || page.items.iter().any(|item| !item.valid()) {
        return Err(UNREADABLE);
    }
    let next = if page.has_more {
        let id = page
            .next_before_id
            .filter(|id| valid_id(*id))
            .ok_or(UNREADABLE)?;
        if page.items.last().is_none_or(|item| item.id != id) {
            return Err(UNREADABLE);
        }
        Some(ReportQuery::Documents(
            Some(id),
            author_id.map(str::to_owned),
        ))
    } else {
        None
    };
    // A forgotten author's historical name is not a current-agent filter.
    // Its retained work remains reachable through the stable author ID.
    let agents = page
        .items
        .iter()
        .filter_map(|item| item.agent_name.clone())
        .collect();
    let items = page
        .items
        .into_iter()
        .map(|metadata| ReportItem {
            id: metadata.id,
            author: metadata.author().to_owned(),
            author_id: Some(metadata.author_id.clone()),
            registered: false,
            created_at: metadata.created_at.clone(),
            conversation_id: None,
            content: ReportContent::Document(metadata),
        })
        .collect();
    Ok(ReportPage {
        items,
        next,
        agents,
        runtimes: Default::default(),
    })
}

pub(super) fn read(api: &Api<'_>, id: u64) -> Result<DocumentRevision, &'static str> {
    if !valid_id(id) {
        return Err(UNREADABLE);
    }
    let path = format!("/api/documents/{id}");
    decode(&fetch(api, &path, WIRE_LIMIT, true, DOCUMENT_WAIT)?, id)
}

/// The head entry of a document's metadata-only revision history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentHead {
    /// Revision ID of the document's newest revision.
    pub id: u64,
    /// Display author name at the time of the history check.
    pub author_name: String,
    /// Current registered agent name, or `None` when forgotten.
    pub agent_name: Option<String>,
}

/// A document's newest revision as its history lists it, without HTML.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(super) struct Newest {
    pub revision_id: String,
    pub created_at: String,
    #[serde(default)]
    pub author_id: String,
    pub author_name: String,
    pub agent_name: Option<String>,
}

impl Newest {
    pub fn id(&self) -> Option<u64> {
        self.revision_id.parse().ok().filter(|id| valid_id(*id))
    }

    /// Document `document_id` at this revision, to open by a link titled
    /// `title`: its size and digest are unknown until it is read, which
    /// checks them.
    pub fn into_metadata(self, document_id: &str, title: &str) -> Option<DocumentMetadata> {
        Some(DocumentMetadata {
            id: self.id()?,
            document_id: document_id.to_owned(),
            author_id: self.author_id,
            author_name: self.author_name,
            agent_name: self.agent_name,
            title: title.to_owned(),
            created_at: self.created_at,
            content_bytes: 0,
            content_sha256: String::new(),
            supersedes_id: None,
            superseded_by: None,
            summary: None,
            origin: None,
        })
    }

    pub fn into_head(self) -> Option<DocumentHead> {
        Some(DocumentHead {
            id: self.id()?,
            author_name: self.author_name,
            agent_name: self.agent_name,
        })
    }
}

/// Document `document_id`'s newest revision, from its history without
/// HTML; `None` when Backbone has no such document.
pub(super) fn newest(api: &Api<'_>, document_id: &str) -> Result<Option<Newest>, &'static str> {
    if !crate::is_uuid(document_id) {
        return Err(UNREADABLE);
    }
    if !api.live() {
        return Err(UNAVAILABLE);
    }
    let path = format!("/api/documents/{document_id}/revisions?limit=1");
    match api.fetch(&path, METADATA_LIMIT) {
        Ok(body) => decode_newest(&body),
        Err(Some(404)) => Ok(None),
        Err(_) => Err(UNAVAILABLE),
    }
}

fn decode_newest(body: &[u8]) -> Result<Option<Newest>, &'static str> {
    super::document(body)?;
    #[derive(Deserialize)]
    struct Page {
        items: Vec<Newest>,
    }
    let page: Page = serde_json::from_slice(body).map_err(|_| UNREADABLE)?;
    match page.items.into_iter().next() {
        None => Ok(None),
        Some(newest) if newest.id().is_some() => Ok(Some(newest)),
        Some(_) => Err(UNREADABLE),
    }
}

/// `known` brought up to `newest`: its revision, time and author names. The
/// title, size and digest stay as last read, since the history lists none,
/// except a size too large to open: the new revision's own is read when it
/// is opened.
pub(super) fn advance(known: &DocumentMetadata, newest: &Newest) -> DocumentMetadata {
    let mut metadata = known.clone();
    metadata.author_name = newest.author_name.clone();
    metadata.agent_name = newest.agent_name.clone();
    if let Some(id) = newest.id().filter(|id| *id != known.id) {
        metadata.id = id;
        metadata.created_at = newest.created_at.clone();
        metadata.supersedes_id = None;
        metadata.superseded_by = None;
        if !metadata.openable() {
            metadata.content_bytes = 0;
        }
    }
    metadata
}

fn fetch(
    api: &Api<'_>,
    path: &str,
    limit: usize,
    detail: bool,
    wait: std::time::Duration,
) -> Result<Vec<u8>, &'static str> {
    if !api.live() {
        return Err(UNAVAILABLE);
    }
    match api.fetch_within(path, limit, wait) {
        Ok(bytes) if bytes.len() <= limit => Ok(bytes),
        Ok(_) => Err(UNREADABLE),
        Err(Some(404)) if detail => Err(NOT_FOUND),
        Err(_) => Err(UNAVAILABLE),
    }
}

const SERDE_JSON_NUMBER_TOKEN: &str = "$serde_json::private::Number";
const SERDE_JSON_RAW_VALUE_TOKEN: &str = "$serde_json::private::RawValue";

/// Outcome of streaming a top-level `"html"` field directly into `String`
/// without building a `serde_json::Value` tree for a 32 MiB body.
enum HtmlSlot {
    String(String),
    /// A valid JSON value that is not a string; tracked with last-key-wins
    /// semantics so duplicate `"html"` keys match `serde_json::Value`.
    NonString,
}

impl<'de> Deserialize<'de> for HtmlSlot {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct HtmlVisitor;

        impl<'de> serde::de::Visitor<'de> for HtmlVisitor {
            type Value = HtmlSlot;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a JSON value for the html field")
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(HtmlSlot::String(v.to_owned()))
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(HtmlSlot::String(v))
            }

            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(HtmlSlot::NonString)
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(HtmlSlot::NonString)
            }

            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(HtmlSlot::NonString)
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(HtmlSlot::NonString)
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(HtmlSlot::NonString)
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(HtmlSlot::NonString)
            }

            fn visit_some<D: serde::Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error> {
                deserializer.deserialize_any(self)
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde_json::Value>()?.is_some() {}
                Ok(HtmlSlot::NonString)
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                let value = serde_json::Value::deserialize(
                    serde::de::value::MapAccessDeserializer::new(map),
                )?;
                Ok(match value {
                    serde_json::Value::String(s) => HtmlSlot::String(s),
                    _ => HtmlSlot::NonString,
                })
            }
        }

        deserializer.deserialize_any(HtmlVisitor)
    }
}

/// Top-level revision envelope parsed with the exact metadata normalization of
/// `serde_json::Value` (including `arbitrary_precision`, last-key-wins
/// duplicates, and `KeyClassifier` first-key handling) while streaming the
/// `"html"` string directly instead of inserting 32 MiB into a `Value` tree.
/// One difference: an object led by serde_json's private raw value key is
/// refused rather than unwrapped.
struct DecodedRevision {
    metadata: serde_json::Map<String, serde_json::Value>,
    html: Option<HtmlSlot>,
}

impl<'de> Deserialize<'de> for DecodedRevision {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RevisionVisitor;

        impl<'de> serde::de::Visitor<'de> for RevisionVisitor {
            type Value = DecodedRevision;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a document revision object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<DecodedRevision, A::Error> {
                use serde::de::Error;
                let mut metadata = serde_json::Map::new();
                let mut html = None;
                let mut first = true;

                while let Some(key) = map.next_key::<String>()? {
                    if first {
                        first = false;
                        if key == SERDE_JSON_NUMBER_TOKEN {
                            // `Value::visit_map` turns this into `Value::Number`,
                            // which has no `"html"` entry.
                            return Err(A::Error::custom("unexpected synthetic number"));
                        }
                        if key == SERDE_JSON_RAW_VALUE_TOKEN {
                            // `Value` would parse this entry's string as the
                            // whole object, in a fresh parser with its own depth
                            // limit. The service never sends it, so it is
                            // refused, as every RawValue read refuses it.
                            return Err(A::Error::custom("unexpected synthetic raw value"));
                        }
                    }
                    if key == "html" {
                        html = Some(map.next_value::<HtmlSlot>()?);
                        metadata.insert(key, serde_json::Value::String(String::new()));
                    } else {
                        let value: serde_json::Value = map.next_value()?;
                        metadata.insert(key, value);
                    }
                }

                Ok(DecodedRevision { metadata, html })
            }
        }

        deserializer.deserialize_map(RevisionVisitor)
    }
}

/// `io::Write` sink that enforces an exact serialized byte cap without
/// allocating a `Vec<u8>`.
struct BoundedCounter {
    written: usize,
    limit: usize,
}

impl std::io::Write for BoundedCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let next = self.written.saturating_add(buf.len());
        if next > self.limit {
            return Err(std::io::Error::other("metadata limit exceeded"));
        }
        self.written = next;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn sha256_matches_hex(bytes: &[u8], expected_hex: &str) -> bool {
    if expected_hex.len() != 64 {
        return false;
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut actual = [0u8; 64];
    for (i, &b) in digest.iter().enumerate() {
        actual[i * 2] = HEX[(b >> 4) as usize];
        actual[i * 2 + 1] = HEX[(b & 0x0f) as usize];
    }
    actual == expected_hex.as_bytes()
}

fn decode(body: &[u8], id: u64) -> Result<DocumentRevision, &'static str> {
    if body.len() > WIRE_LIMIT {
        return Err(UNREADABLE);
    }
    let decoded: DecodedRevision = serde_json::from_slice(body).map_err(|_| UNREADABLE)?;
    let Some(HtmlSlot::String(html)) = decoded.html else {
        return Err(UNREADABLE);
    };
    let meta_value = serde_json::Value::Object(decoded.metadata);
    let mut counter = BoundedCounter {
        written: 0,
        limit: METADATA_LIMIT,
    };
    serde_json::to_writer(&mut counter, &meta_value).map_err(|_| UNREADABLE)?;
    let metadata: DocumentMetadata = serde_json::from_value(meta_value).map_err(|_| UNREADABLE)?;
    if !metadata.valid()
        || metadata.id != id
        || metadata.content_bytes != html.len()
        || !sha256_matches_hex(html.as_bytes(), &metadata.content_sha256)
    {
        return Err(UNREADABLE);
    }
    // One too large to open keeps its checked size and revision links, so
    // the reader can say so and step to the others; its HTML is dropped.
    let html = if metadata.openable() {
        Arc::new(html)
    } else {
        Arc::new(String::new())
    };
    Ok(DocumentRevision { metadata, html })
}

#[cfg(test)]
pub(crate) fn decode_for_bench(body: &[u8], id: u64) -> Result<DocumentRevision, &'static str> {
    decode(body, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(html: &str) -> serde_json::Value {
        serde_json::json!({"id":7,"document_id":"a".repeat(32),"author_id":"b".repeat(32),
            "author_name":"worker","agent_name":null,"title":"Saved result",
            "created_at":"2026-10-25T10:00:00Z","content_bytes":html.len(),
            "content_sha256":format!("{:x}",Sha256::digest(html.as_bytes())),
            "supersedes_id":3,"superseded_by":9,"html":html})
    }

    #[test]
    fn a_summary_is_read_when_given_and_absent_otherwise() {
        let body = include_str!("fixtures/document-summary.json");
        let read = decode(body.as_bytes(), 41).unwrap();
        assert_eq!(
            read.metadata.summary.as_deref(),
            Some("How a message waits for an agent and what holds it.")
        );
        let without = decode(&serde_json::to_vec(&record("<p>ok</p>")).unwrap(), 7);
        assert_eq!(without.map(|read| read.metadata.summary), Ok(None));
    }

    #[test]
    fn historical_body_is_exact_and_only_document_reads_accept_large_json() {
        let html = "\u{0001}".repeat(DOCUMENT_HTML_LIMIT);
        let value = record(&html);
        let body = serde_json::to_vec(&value).unwrap();
        assert!(body.len() > super::super::VIEW_LIMIT);
        assert_eq!(*decode(&body, 7).unwrap().html, html);
        let small = serde_json::to_vec(&record("<p>ok</p>")).unwrap();
        assert!(decode(&small, 8).is_err());
        let mut wrong = record("<p>changed</p>");
        wrong["content_sha256"] = serde_json::json!("0".repeat(64));
        assert!(decode(&serde_json::to_vec(&wrong).unwrap(), 7).is_err());
        let mut oversized = record("ok");
        oversized["extra"] = serde_json::json!("x".repeat(METADATA_LIMIT));
        assert!(decode(&serde_json::to_vec(&oversized).unwrap(), 7).is_err());
    }

    #[test]
    fn a_document_larger_than_this_app_opens_keeps_its_checked_metadata() {
        // Learned only by reading it.
        let html = "x".repeat(DOCUMENT_HTML_LIMIT + 1);
        let larger = record(&html);
        let read = decode(&serde_json::to_vec(&larger).unwrap(), 7).unwrap();
        assert!(read.html.is_empty());
        assert!(!read.metadata.openable());
        assert_eq!(read.metadata.content_bytes, DOCUMENT_HTML_LIMIT + 1);
        assert_eq!(
            (read.metadata.supersedes_id, read.metadata.superseded_by),
            (Some(3), Some(9))
        );
        // Its metadata is checked as strictly as an openable one's.
        assert!(decode(&serde_json::to_vec(&larger).unwrap(), 8).is_err());
        for (field, value) in [
            ("content_sha256", serde_json::json!("0".repeat(64))),
            ("content_bytes", serde_json::json!(DOCUMENT_HTML_LIMIT + 2)),
        ] {
            let mut wrong = larger.clone();
            wrong[field] = value;
            assert!(decode(&serde_json::to_vec(&wrong).unwrap(), 7).is_err());
        }
    }

    #[test]
    fn a_missing_list_is_an_error_not_an_empty_catalog() {
        for (detail, expected) in [(false, UNAVAILABLE), (true, NOT_FOUND)] {
            let (_directory, connection, listener) = crate::transport::tests::served_connection();
            let server = crate::transport::tests::serve_on(
                listener,
                None,
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                std::time::Duration::ZERO,
            );
            let api = Api::new(&connection, &|| true);
            assert_eq!(
                fetch(&api, "/api/documents", 1024, detail, LIST_WAIT).unwrap_err(),
                expected
            );
            server.join().unwrap();
        }
    }

    #[test]
    fn pages_preserve_stable_author_filter_and_reject_missing_cursor() {
        let mut item = record("ok");
        item.as_object_mut().unwrap().remove("html");
        let mut page = serde_json::json!({"items":[item],"has_more":true,"next_before_id":7});
        let author = "b".repeat(32);
        let decoded = decode_list(&serde_json::to_vec(&page).unwrap(), Some(&author)).unwrap();
        assert_eq!(
            decoded.next,
            Some(ReportQuery::Documents(Some(7), Some(author)))
        );
        assert_eq!(decoded.items[0].author, "worker");
        assert!(decoded.agents.is_empty());
        page["next_before_id"] = serde_json::Value::Null;
        assert!(decode_list(&serde_json::to_vec(&page).unwrap(), None).is_err());
    }

    #[test]
    fn a_document_too_large_to_open_is_still_listed() {
        let mut large = record("ok");
        large.as_object_mut().unwrap().remove("html");
        large["content_bytes"] = serde_json::json!(DOCUMENT_HTML_LIMIT + 1);
        large["summary"] = serde_json::json!("What it says, in one line.");
        let page = serde_json::json!({"items":[large],"has_more":false,"next_before_id":null});
        let decoded = decode_list(&serde_json::to_vec(&page).unwrap(), None).unwrap();
        let ReportContent::Document(metadata) = &decoded.items[0].content else {
            panic!("a document");
        };
        assert!(!metadata.openable());
        // Its summary is listed with it.
        assert_eq!(
            metadata.summary.as_deref(),
            Some("What it says, in one line.")
        );
    }

    #[test]
    fn the_newest_revision_is_the_first_of_its_history() {
        let page = serde_json::json!({"items":[
            {"revision_id":"9","label":"rev 2","created_at":"2026-11-10T09:00:00Z",
             "author_id":"b".repeat(32),"author_name":"worker","agent_name":"renamed"},
            {"revision_id":"7","label":"rev 1","created_at":"2026-11-10T08:40:00Z",
             "author_id":"b".repeat(32),"author_name":"worker","agent_name":"worker"}],
            "has_more":false,"next_before_id":null});
        let newest = decode_newest(&serde_json::to_vec(&page).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(newest.id(), Some(9));
        let empty = serde_json::json!({"items":[],"has_more":false,"next_before_id":null});
        assert_eq!(
            decode_newest(&serde_json::to_vec(&empty).unwrap()),
            Ok(None)
        );
        let bad = serde_json::json!({"items":[{"revision_id":"rev","created_at":"",
            "author_name":"worker","agent_name":null}]});
        assert!(decode_newest(&serde_json::to_vec(&bad).unwrap()).is_err());
        // Metadata kept for a pin takes the newest revision without its HTML.
        let mut item = record("ok");
        item.as_object_mut().unwrap().remove("html");
        let known: DocumentMetadata = serde_json::from_value(item).unwrap();
        let advanced = advance(&known, &newest);
        assert_eq!(
            (advanced.id, advanced.created_at.as_str()),
            (9, "2026-11-10T09:00:00Z")
        );
        assert_eq!(advanced.agent_name.as_deref(), Some("renamed"));
        assert_eq!(
            (advanced.title.as_str(), advanced.superseded_by),
            ("Saved result", None)
        );
        // A newer revision of one too large to open is not taken as large.
        let large = DocumentMetadata {
            content_bytes: DOCUMENT_HTML_LIMIT + 1,
            ..known
        };
        assert!(advance(&large, &newest).openable());
    }

    #[test]
    fn a_list_with_hyphenated_identifiers_is_read() {
        let mut item = record("ok");
        item.as_object_mut().unwrap().remove("html");
        item["document_id"] = serde_json::json!("019a7b2c-5d10-7c3e-9a41-2f6b8c0d1e23");
        item["author_id"] = serde_json::json!("019a7b20-1f00-7a52-8b13-6c4d2e9f0a17");
        let page = serde_json::json!({"items":[item],"has_more":false,"next_before_id":null});
        let decoded = decode_list(&serde_json::to_vec(&page).unwrap(), None).unwrap();
        assert_eq!(decoded.items.len(), 1);
    }

    #[test]
    fn metadata_limit_uses_exact_serialized_bytes_for_compact_integers_and_escapes() {
        // Compact integers inside unknown arrays must not be overcharged at 20 bytes each.
        let mut with_ints = record("ok");
        with_ints["extra"] = serde_json::json!(vec![0u64; 1000]);
        let mut meta_copy = with_ints.clone();
        meta_copy["html"] = serde_json::json!("");
        let exact_bytes = serde_json::to_vec(&meta_copy).unwrap().len();
        assert!(exact_bytes < METADATA_LIMIT);
        let pad_len = METADATA_LIMIT - exact_bytes - r#","p":"""#.len();
        with_ints["p"] = serde_json::json!("a".repeat(pad_len));
        meta_copy["p"] = serde_json::json!("a".repeat(pad_len));
        assert_eq!(
            serde_json::to_vec(&meta_copy).unwrap().len(),
            METADATA_LIMIT
        );
        assert!(decode(&serde_json::to_vec(&with_ints).unwrap(), 7).is_ok());

        with_ints["p"] = serde_json::json!("a".repeat(pad_len + 1));
        assert!(decode(&serde_json::to_vec(&with_ints).unwrap(), 7).is_err());

        // Escaped quotes/newlines/control chars must be charged by serialized JSON length.
        let mut escaped = record("ok");
        let mut escaped_meta = escaped.clone();
        escaped_meta["html"] = serde_json::json!("");
        let base_len = serde_json::to_vec(&escaped_meta).unwrap().len();
        // Each `"` serializes as `\"` (2 bytes) and `\u{0001}` serializes as `\u0001` (6 bytes).
        let target_payload_bytes = METADATA_LIMIT - base_len - r#","e":"""#.len();
        let mut s = String::new();
        // Fill with `"` (2 serialized bytes each) + optional single `'a'` to hit exact byte boundary.
        let quotes = target_payload_bytes / 2;
        for _ in 0..quotes {
            s.push('"');
        }
        if target_payload_bytes % 2 == 1 {
            s.push('a');
        }
        escaped["e"] = serde_json::json!(s);
        escaped_meta["e"] = serde_json::json!(s);
        assert_eq!(
            serde_json::to_vec(&escaped_meta).unwrap().len(),
            METADATA_LIMIT
        );
        assert!(decode(&serde_json::to_vec(&escaped).unwrap(), 7).is_ok());

        // One extra escaped byte pushes serialized metadata to METADATA_LIMIT + 1 -> rejected.
        let mut over = escaped.clone();
        let mut s_over = s.clone();
        s_over.push('b');
        over["e"] = serde_json::json!(s_over);
        assert!(decode(&serde_json::to_vec(&over).unwrap(), 7).is_err());

        // Control char expansion (1 decoded byte -> 6 serialized bytes) must reject when over limit.
        let mut ctrl = record("ok");
        let mut ctrl_s = "a".repeat(target_payload_bytes.saturating_sub(5));
        ctrl_s.push('\u{0001}'); // +6 serialized bytes -> METADATA_LIMIT + 1
        ctrl["e"] = serde_json::json!(ctrl_s);
        let mut ctrl_meta = ctrl.clone();
        ctrl_meta["html"] = serde_json::json!("");
        assert_eq!(
            serde_json::to_vec(&ctrl_meta).unwrap().len(),
            METADATA_LIMIT + 1
        );
        assert!(decode(&serde_json::to_vec(&ctrl).unwrap(), 7).is_err());
    }

    #[test]
    fn decode_matches_legacy_value_oracle_on_arbitrary_precision_duplicates_and_reserved_keys() {
        fn legacy_decode(body: &[u8], id: u64) -> Result<DocumentRevision, &'static str> {
            if body.len() > WIRE_LIMIT || !crate::within_depth(body) {
                return Err(UNREADABLE);
            }
            let mut value: serde_json::Value =
                serde_json::from_slice(body).map_err(|_| UNREADABLE)?;
            let html = value.get_mut("html").ok_or(UNREADABLE)?.take();
            let serde_json::Value::String(html) = html else {
                return Err(UNREADABLE);
            };
            value["html"] = serde_json::Value::String(String::new());
            if serde_json::to_vec(&value).map_err(|_| UNREADABLE)?.len() > METADATA_LIMIT {
                return Err(UNREADABLE);
            }
            let metadata: DocumentMetadata =
                serde_json::from_value(value).map_err(|_| UNREADABLE)?;
            if !metadata.valid()
                || metadata.id != id
                || metadata.content_bytes != html.len()
                || metadata.content_sha256 != format!("{:x}", Sha256::digest(html.as_bytes()))
            {
                return Err(UNREADABLE);
            }
            let html = if metadata.openable() {
                Arc::new(html)
            } else {
                Arc::new(String::new())
            };
            Ok(DocumentRevision { metadata, html })
        }

        let check = |label: &str, body: &[u8]| {
            assert_eq!(
                decode(body, 7),
                legacy_decode(body, 7),
                "differential mismatch on case {label}"
            );
        };

        let base_str = serde_json::to_string(&record("ok")).unwrap();
        let base_inner = base_str
            .strip_prefix('{')
            .unwrap()
            .strip_suffix('}')
            .unwrap();

        // 1. arbitrary_precision decimals, exponents, and out-of-u64 integers right at 8192/8193.
        for (name, num_token) in [
            ("decimal", "0.5"),
            ("high_prec_decimal", "1.2345678901234567890123456789"),
            ("exponent", "1e309"),
            ("huge_int", "999999999999999999999999999999999999"),
            ("neg_huge_int", "-999999999999999999999999999999999999"),
        ] {
            let raw = format!(r#"{{{base_inner},"num":{num_token}}}"#);
            let mut val: serde_json::Value = serde_json::from_str(&raw).unwrap();
            val["html"] = serde_json::json!("");
            let exact_len = serde_json::to_vec(&val).unwrap().len();
            let pad_len = METADATA_LIMIT - exact_len - r#","p":"""#.len();
            let at_limit = format!(
                r#"{{{base_inner},"num":{num_token},"p":"{}"}}"#,
                "x".repeat(pad_len)
            );
            let over_limit = format!(
                r#"{{{base_inner},"num":{num_token},"p":"{}"}}"#,
                "x".repeat(pad_len + 1)
            );
            assert!(
                legacy_decode(at_limit.as_bytes(), 7).is_ok(),
                "{name} at_limit"
            );
            assert!(
                legacy_decode(over_limit.as_bytes(), 7).is_err(),
                "{name} over_limit"
            );
            check(&format!("{name}_at_limit"), at_limit.as_bytes());
            check(&format!("{name}_over_limit"), over_limit.as_bytes());
        }

        // 2. Duplicate keys (last-key-wins): oversized first unknown key overwritten by tiny value,
        //    wrong-type known key overwritten by valid value, and duplicate html keys.
        let dup_unknown_ok = format!(
            r#"{{"extra":"{}",{base_inner},"extra":1}}"#,
            "z".repeat(METADATA_LIMIT + 100)
        );
        assert!(legacy_decode(dup_unknown_ok.as_bytes(), 7).is_ok());
        check("dup_unknown_shrunk_ok", dup_unknown_ok.as_bytes());

        let dup_known_ok = format!(r#"{{"id":"not-a-number","title":123,{base_inner}}}"#);
        assert!(legacy_decode(dup_known_ok.as_bytes(), 7).is_ok());
        check("dup_known_overwritten_ok", dup_known_ok.as_bytes());

        let dup_known_bad = format!(r#"{{{base_inner},"id":"not-a-number"}}"#);
        assert!(legacy_decode(dup_known_bad.as_bytes(), 7).is_err());
        check("dup_known_overwritten_bad", dup_known_bad.as_bytes());

        let dup_html_nonstring_first = format!(r#"{{"html":1.5,{base_inner}}}"#);
        assert!(legacy_decode(dup_html_nonstring_first.as_bytes(), 7).is_ok());
        check(
            "dup_html_nonstring_first",
            dup_html_nonstring_first.as_bytes(),
        );

        let dup_html_nonstring_last = format!(r#"{{{base_inner},"html":[1,2,3]}}"#);
        assert!(legacy_decode(dup_html_nonstring_last.as_bytes(), 7).is_err());
        check(
            "dup_html_nonstring_last",
            dup_html_nonstring_last.as_bytes(),
        );

        let dup_html_string_override = format!(r#"{{"html":"stale",{base_inner}}}"#);
        assert!(legacy_decode(dup_html_string_override.as_bytes(), 7).is_ok());
        check(
            "dup_html_string_override",
            dup_html_string_override.as_bytes(),
        );

        // 3. serde_json reserved keys ($serde_json::private::Number & RawValue) in first & later positions.
        let num_first_single = r#"{"$serde_json::private::Number":"42"}"#;
        check("reserved_number_first_single", num_first_single.as_bytes());

        let num_first_with_rest =
            format!(r#"{{"$serde_json::private::Number":"42",{base_inner}}}"#);
        assert!(legacy_decode(num_first_with_rest.as_bytes(), 7).is_err());
        check(
            "reserved_number_first_with_rest",
            num_first_with_rest.as_bytes(),
        );

        let num_later = format!(r#"{{{base_inner},"$serde_json::private::Number":"42"}}"#);
        assert!(legacy_decode(num_later.as_bytes(), 7).is_ok());
        check("reserved_number_later", num_later.as_bytes());

        let raw_first_single = serde_json::json!({
            "$serde_json::private::RawValue": base_str
        })
        .to_string();
        // The one intended difference from `Value`: a revision wrapped in the
        // private raw value key is refused, and so is one nested inside it.
        assert!(legacy_decode(raw_first_single.as_bytes(), 7).is_ok());
        assert_eq!(decode(raw_first_single.as_bytes(), 7), Err(UNREADABLE));
        let raw_nested = serde_json::json!({
            "$serde_json::private::RawValue": raw_first_single
        })
        .to_string();
        assert_eq!(decode(raw_nested.as_bytes(), 7), Err(UNREADABLE));

        let raw_first_with_rest =
            format!(r#"{{"$serde_json::private::RawValue":"{{}}",{base_inner}}}"#);
        assert!(legacy_decode(raw_first_with_rest.as_bytes(), 7).is_err());
        check(
            "reserved_raw_first_with_rest",
            raw_first_with_rest.as_bytes(),
        );

        let raw_later = format!(r#"{{{base_inner},"$serde_json::private::RawValue":"ok"}}"#);
        assert!(legacy_decode(raw_later.as_bytes(), 7).is_ok());
        check("reserved_raw_later", raw_later.as_bytes());

        // RawValue-wrapped JSON string inside the "html" field normalizes to Value::String.
        let mut raw_wrapped_html = record("ok");
        raw_wrapped_html["html"] = serde_json::json!({
            "$serde_json::private::RawValue": "\"ok\""
        });
        let raw_wrapped_html_bytes = serde_json::to_vec(&raw_wrapped_html).unwrap();
        assert!(legacy_decode(&raw_wrapped_html_bytes, 7).is_ok());
        check("reserved_raw_wrapped_html_string", &raw_wrapped_html_bytes);

        // 4. Depth boundary: serde_json's recursion limit + within_depth (127 passes, 128/129 fail).
        let open_126 = "[".repeat(126);
        let close_126 = "]".repeat(126);
        let depth_127 = format!(r#"{{{base_inner},"d":{open_126}{close_126}}}"#);
        assert!(legacy_decode(depth_127.as_bytes(), 7).is_ok());
        check("depth_127_ok", depth_127.as_bytes());

        let open_127 = "[".repeat(127);
        let close_127 = "]".repeat(127);
        let depth_128 = format!(r#"{{{base_inner},"d":{open_127}{close_127}}}"#);
        assert!(legacy_decode(depth_128.as_bytes(), 7).is_err());
        check("depth_128_err", depth_128.as_bytes());

        let open_128 = "[".repeat(128);
        let close_128 = "]".repeat(128);
        let depth_129 = format!(r#"{{{base_inner},"d":{open_128}{close_128}}}"#);
        assert!(legacy_decode(depth_129.as_bytes(), 7).is_err());
        check("depth_129_err", depth_129.as_bytes());

        let shadowed_html_depth_129 = format!(r#"{{"html":{open_128}{close_128},{base_inner}}}"#);
        assert!(legacy_decode(shadowed_html_depth_129.as_bytes(), 7).is_err());
        check(
            "shadowed_html_depth_129_err",
            shadowed_html_depth_129.as_bytes(),
        );
    }
}
