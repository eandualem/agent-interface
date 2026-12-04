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
const NOT_FOUND: &str = "This document revision is no longer available from Agent Backbone.";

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

    fn valid(&self) -> bool {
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

pub(super) fn read_list(
    api: &Api<'_>,
    before: Option<u64>,
    author_id: Option<&str>,
    agent: Option<&str>,
) -> Result<ReportPage, &'static str> {
    let mut path = "/api/documents?limit=20".to_owned();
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
    let mut page = decode_list(&body, author_id)?;
    if let Ok(agents) = super::library::agents(api) {
        page.agents
            .extend(agents.into_iter().map(|agent| agent.name));
    }
    page.agents.sort_unstable();
    page.agents.dedup();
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
    if page.items.len() > 20 || page.items.iter().any(|item| !item.valid()) {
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

/// A document's newest revision as its history lists it, without HTML.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(super) struct Newest {
    pub revision_id: String,
    pub created_at: String,
    pub author_name: String,
    pub agent_name: Option<String>,
}

impl Newest {
    pub fn id(&self) -> Option<u64> {
        self.revision_id.parse().ok().filter(|id| valid_id(*id))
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

/// Exact byte length of `s` when serialized as a compact JSON string by
/// `serde_json::to_vec` (including surrounding quotes and escapes).
fn json_str_len(s: &str) -> usize {
    let mut len = 2;
    for &b in s.as_bytes() {
        len += match b {
            b'"' | b'\\' | 0x08 | 0x0c | b'\n' | b'\r' | b'\t' => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
    }
    len
}

/// Exact byte length of `v` serialized as a JSON unsigned integer.
fn json_u64_len(mut v: u64) -> usize {
    let mut digits = 1;
    while v >= 10 {
        v /= 10;
        digits += 1;
    }
    digits
}

/// Exact byte length of `v` serialized as a JSON signed integer.
fn json_i64_len(v: i64) -> usize {
    if v < 0 {
        1 + json_u64_len(v.unsigned_abs())
    } else {
        json_u64_len(v as u64)
    }
}

/// Exact byte length of `v` serialized as a JSON number by `serde_json`.
fn json_f64_len(v: f64) -> usize {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    let _ = serde_json::to_writer(&mut counter, &v);
    counter.0
}

/// Bounded JSON visitor for unknown metadata fields: enforces the exact
/// serialized [`METADATA_LIMIT`] and a recursion cap without constructing a
/// `Value` tree.
struct BoundedSkip<'a> {
    used: &'a mut usize,
    depth: usize,
}

impl BoundedSkip<'_> {
    fn charge<E: serde::de::Error>(&mut self, bytes: usize) -> Result<(), E> {
        *self.used = self.used.saturating_add(bytes);
        if *self.used > METADATA_LIMIT {
            return Err(E::custom("metadata limit exceeded"));
        }
        Ok(())
    }
}

impl<'de> serde::de::DeserializeSeed<'de> for BoundedSkip<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> serde::de::Visitor<'de> for BoundedSkip<'_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value within metadata bounds")
    }

    fn visit_bool<E: serde::de::Error>(mut self, v: bool) -> Result<(), E> {
        self.charge(if v { 4 } else { 5 })
    }

    fn visit_i64<E: serde::de::Error>(mut self, v: i64) -> Result<(), E> {
        self.charge(json_i64_len(v))
    }

    fn visit_u64<E: serde::de::Error>(mut self, v: u64) -> Result<(), E> {
        self.charge(json_u64_len(v))
    }

    fn visit_f64<E: serde::de::Error>(mut self, v: f64) -> Result<(), E> {
        self.charge(json_f64_len(v))
    }

    fn visit_str<E: serde::de::Error>(mut self, v: &str) -> Result<(), E> {
        self.charge(json_str_len(v))
    }

    fn visit_unit<E: serde::de::Error>(mut self) -> Result<(), E> {
        self.charge(4)
    }

    fn visit_none<E: serde::de::Error>(mut self) -> Result<(), E> {
        self.charge(4)
    }

    fn visit_some<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(mut self, mut seq: A) -> Result<(), A::Error> {
        if self.depth >= 128 {
            return Err(serde::de::Error::custom("nesting limit exceeded"));
        }
        self.charge(2)?;
        let mut count = 0usize;
        while seq
            .next_element_seed(BoundedSkip {
                used: self.used,
                depth: self.depth + 1,
            })?
            .is_some()
        {
            if count > 0 {
                self.charge(1)?;
            }
            count += 1;
        }
        Ok(())
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(mut self, mut map: A) -> Result<(), A::Error> {
        if self.depth >= 128 {
            return Err(serde::de::Error::custom("nesting limit exceeded"));
        }
        self.charge(2)?;
        let mut count = 0usize;
        while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
            self.charge(usize::from(count > 0) + json_str_len(&key) + 1)?;
            count += 1;
            map.next_value_seed(BoundedSkip {
                used: self.used,
                depth: self.depth + 1,
            })?;
        }
        Ok(())
    }
}

struct DecodedRevision {
    metadata: DocumentMetadata,
    html: String,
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
                let mut used = 2usize; // `{}`
                let mut entries = 0usize;
                let charge = |used: &mut usize, bytes: usize| -> Result<(), A::Error> {
                    *used = used.saturating_add(bytes);
                    if *used > METADATA_LIMIT {
                        return Err(A::Error::custom("metadata limit exceeded"));
                    }
                    Ok(())
                };

                let mut id = None;
                let mut document_id = None;
                let mut author_id = None;
                let mut author_name = None;
                let mut agent_name: Option<Option<String>> = None;
                let mut title = None;
                let mut created_at = None;
                let mut content_bytes = None;
                let mut content_sha256 = None;
                let mut supersedes_id: Option<Option<u64>> = None;
                let mut superseded_by: Option<Option<u64>> = None;
                let mut html: Option<String> = None;

                while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    charge(&mut used, usize::from(entries > 0) + json_str_len(&key) + 1)?;
                    entries += 1;
                    match key.as_ref() {
                        "html" => {
                            // Charge the empty placeholder `""` just as compact
                            // serialized metadata validation expects.
                            charge(&mut used, 2)?;
                            html = Some(map.next_value()?);
                        }
                        "id" => {
                            let v: u64 = map.next_value()?;
                            charge(&mut used, json_u64_len(v))?;
                            id = Some(v);
                        }
                        "document_id" => {
                            let v: String = map.next_value()?;
                            charge(&mut used, json_str_len(&v))?;
                            document_id = Some(v);
                        }
                        "author_id" => {
                            let v: String = map.next_value()?;
                            charge(&mut used, json_str_len(&v))?;
                            author_id = Some(v);
                        }
                        "author_name" => {
                            let v: String = map.next_value()?;
                            charge(&mut used, json_str_len(&v))?;
                            author_name = Some(v);
                        }
                        "agent_name" => {
                            let v: Option<String> = map.next_value()?;
                            charge(&mut used, v.as_deref().map_or(4, json_str_len))?;
                            agent_name = Some(v);
                        }
                        "title" => {
                            let v: String = map.next_value()?;
                            charge(&mut used, json_str_len(&v))?;
                            title = Some(v);
                        }
                        "created_at" => {
                            let v: String = map.next_value()?;
                            charge(&mut used, json_str_len(&v))?;
                            created_at = Some(v);
                        }
                        "content_bytes" => {
                            let v: usize = map.next_value()?;
                            charge(&mut used, json_u64_len(v as u64))?;
                            content_bytes = Some(v);
                        }
                        "content_sha256" => {
                            let v: String = map.next_value()?;
                            charge(&mut used, json_str_len(&v))?;
                            content_sha256 = Some(v);
                        }
                        "supersedes_id" => {
                            let v: Option<u64> = map.next_value()?;
                            charge(&mut used, v.map_or(4, json_u64_len))?;
                            supersedes_id = Some(v);
                        }
                        "superseded_by" => {
                            let v: Option<u64> = map.next_value()?;
                            charge(&mut used, v.map_or(4, json_u64_len))?;
                            superseded_by = Some(v);
                        }
                        _ => {
                            map.next_value_seed(BoundedSkip {
                                used: &mut used,
                                depth: 1,
                            })?;
                        }
                    }
                }

                let metadata = DocumentMetadata {
                    id: id.ok_or_else(|| A::Error::missing_field("id"))?,
                    document_id: document_id
                        .ok_or_else(|| A::Error::missing_field("document_id"))?,
                    author_id: author_id.ok_or_else(|| A::Error::missing_field("author_id"))?,
                    author_name: author_name
                        .ok_or_else(|| A::Error::missing_field("author_name"))?,
                    agent_name: agent_name.unwrap_or(None),
                    title: title.ok_or_else(|| A::Error::missing_field("title"))?,
                    created_at: created_at.ok_or_else(|| A::Error::missing_field("created_at"))?,
                    content_bytes: content_bytes
                        .ok_or_else(|| A::Error::missing_field("content_bytes"))?,
                    content_sha256: content_sha256
                        .ok_or_else(|| A::Error::missing_field("content_sha256"))?,
                    supersedes_id: supersedes_id.unwrap_or(None),
                    superseded_by: superseded_by.unwrap_or(None),
                };
                let html = html.ok_or_else(|| A::Error::missing_field("html"))?;
                Ok(DecodedRevision { metadata, html })
            }
        }

        deserializer.deserialize_map(RevisionVisitor)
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
    if !decoded.metadata.valid()
        || decoded.metadata.id != id
        || decoded.metadata.content_bytes != decoded.html.len()
        || !sha256_matches_hex(decoded.html.as_bytes(), &decoded.metadata.content_sha256)
    {
        return Err(UNREADABLE);
    }
    // One too large to open keeps its checked size and revision links, so
    // the reader can say so and step to the others; its HTML is dropped.
    let html = if decoded.metadata.openable() {
        Arc::new(decoded.html)
    } else {
        Arc::new(String::new())
    };
    Ok(DocumentRevision {
        metadata: decoded.metadata,
        html,
    })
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
        let page = serde_json::json!({"items":[large],"has_more":false,"next_before_id":null});
        let decoded = decode_list(&serde_json::to_vec(&page).unwrap(), None).unwrap();
        let ReportContent::Document(metadata) = &decoded.items[0].content else {
            panic!("a document");
        };
        assert!(!metadata.openable());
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
}
