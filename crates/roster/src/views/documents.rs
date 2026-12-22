//! Durable Core document metadata and explicitly requested revision bodies.

use std::{io, os::unix::fs::FileExt, path::Path, sync::Arc};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Api, ReportContent, ReportItem, ReportPage, ReportQuery, UNAVAILABLE, UNREADABLE};

mod streamed;

/// Maximum decoded UTF-8 document size on the legacy/share route, including inline assets.
pub const DOCUMENT_HTML_LIMIT: usize = 32 * 1024 * 1024;
/// How long reading or publishing a Document waits. On a joined machine,
/// Agent Interface Core may take up to 90 s to carry a large one from the home.
pub(crate) const DOCUMENT_WAIT: std::time::Duration = std::time::Duration::from_secs(95);
/// How long reading a page of the list waits.
const LIST_WAIT: std::time::Duration = std::time::Duration::from_secs(15);
const METADATA_LIMIT: usize = 8192;
/// The most Core lets a document's HTML be with its named assets embedded.
const EMBEDDED_LIMIT: usize = 56 * 1024 * 1024;
const WIRE_LIMIT: usize = 6 * DOCUMENT_HTML_LIMIT + METADATA_LIMIT;
/// Error wording shown when a document revision or its history is no longer
/// available from Agent Interface Core (legacy HTTP 404, streamed HTTP 404
/// with `detail.reason == "missing"`, or empty revision list).
pub const DOCUMENT_NOT_FOUND: &str =
    "This document revision is no longer available from Agent Interface Core.";
/// Error wording shown when the streamed manifest or HTML route answers HTTP
/// 404 without `detail.reason == "missing"`.
pub const DOCUMENT_MISSING: &str =
    "Agent Interface Core could not find this document. Refresh to try again.";
/// Error wording shown when a streamed document's HTML or asset fails its
/// published size, ETag, or SHA-256 verification.
pub const DOCUMENT_CORRUPT: &str =
    "This document did not arrive as it was published, so it was not opened. Refresh to try again.";
/// Error wording shown when a streamed document transfer stalls or ends before
/// delivering all published bytes.
pub const DOCUMENT_INCOMPLETE: &str =
    "This document stopped arriving before it was complete. Refresh to try again.";
/// Error wording shown when staging a streamed document fails with `ENOSPC`
/// or `EDQUOT`.
pub const DOCUMENT_DISK_FULL: &str = "There isn't enough free disk space to open this document.";
/// Error wording shown when a streamed document cannot be staged in a private
/// temporary file for any reason other than disk full.
pub const DOCUMENT_TEMP_FAILED: &str =
    "This document could not be saved to a temporary file, so it was not opened.";
/// Error wording shown when a streamed document's asset is hosted on an
/// offline machine.
pub const DOCUMENT_ASSET_OFFLINE: &str = "Part of this document is on a machine that is offline.";
/// Error wording shown when a streamed document's asset is refused or
/// unavailable for any reason other than offline.
pub const DOCUMENT_ASSET_UNAVAILABLE: &str =
    "Part of this document is not available, so it was not opened.";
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
    /// limit raised by Agent Interface Core never hides the rest of the list.
    ///
    /// When `streamed` is true (the connected Core listed `document_streams_v1`),
    /// local Documents have no size limit of ours; peer shares (`origin.is_some()`)
    /// always keep today's route and [`DOCUMENT_HTML_LIMIT`].
    pub fn openable(&self, streamed: bool) -> bool {
        (streamed && self.origin.is_none()) || self.content_bytes <= DOCUMENT_HTML_LIMIT
    }

    pub(crate) fn valid(&self) -> bool {
        valid_id(self.id)
            && crate::is_uuid(&self.document_id)
            && crate::is_uuid(&self.author_id)
            && crate::is_lower_hex(&self.content_sha256, 64)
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

/// Fixed MIME type for a named Document asset derived solely from its file
/// extension. Never trust a manifest's MIME text in a `data:` URL.
pub(crate) fn asset_media_type(name: &str) -> Option<&'static str> {
    Some(match name.rsplit_once('.')?.1 {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => return None,
    })
}

/// One staged asset stored inside a streamed Document's temporary file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedAsset {
    /// Authored file name, matched against `{{asset:NAME}}`.
    pub name: String,
    /// Byte offset inside the staged file where the raw asset bytes start.
    pub offset: u64,
    /// Verified byte length of the raw asset bytes.
    pub len: u64,
}

/// One validated `{{asset:NAME}}` reference found during the single reference
/// scan of the original streamed HTML.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetReference {
    /// Byte range of `{{asset:NAME}}` inside the original HTML.
    pub range: std::ops::Range<u64>,
    /// Index into [`StagedDocument::assets`].
    pub asset_index: usize,
    /// Fixed MIME type derived from the asset's file extension.
    pub media_type: &'static str,
}

/// One declared `{{media:NAME}}` reference found during the single reference
/// scan of the original streamed HTML.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaReference {
    /// Byte range of `{{media:NAME}}` inside the original HTML.
    pub range: std::ops::Range<u64>,
    /// Index into [`StagedDocument::media`].
    pub media_index: usize,
}

/// Verified HTML and raw assets staged in an unnamed private temporary file.
///
/// The file holds the verified UTF-8 HTML at `0..html_len`, followed by each
/// verified asset at its [`StagedAsset::offset`]. Reads use [`FileExt::read_at`]
/// so concurrent readers never share a mutable seek cursor.
#[derive(Debug)]
pub struct StagedDocument {
    file: std::fs::File,
    html_len: u64,
    assets: Vec<StagedAsset>,
    asset_refs: Vec<AssetReference>,
    media: Vec<crate::media::Descriptor>,
    media_refs: Vec<MediaReference>,
}

impl StagedDocument {
    /// Scan the verified UTF-8 HTML in `file` (`0..html_len`) once for both
    /// `{{asset:...}}` and `{{media:...}}` references (with no time limit,
    /// stopped only when `live()` becomes false) and wrap the file as a
    /// [`StagedDocument`].
    ///
    /// When `assets` is non-empty, any unclosed `{{asset:` opener, undeclared
    /// asset name, or unknown asset file extension is refused with
    /// [`UNREADABLE`]. Empty lists leave their openers literal.
    pub fn from_file(
        file: std::fs::File,
        html_len: u64,
        assets: Vec<StagedAsset>,
        media: Vec<crate::media::Descriptor>,
        live: &dyn Fn() -> bool,
    ) -> Result<Self, &'static str> {
        let (asset_refs, media_refs) =
            streamed::scan_references(&file, html_len, &assets, &media, live)?;
        Ok(Self {
            file,
            html_len,
            assets,
            asset_refs,
            media,
            media_refs,
        })
    }

    /// Exact byte length of the verified UTF-8 HTML at the start of the file.
    pub fn html_len(&self) -> u64 {
        self.html_len
    }

    /// Verified raw assets appended after the HTML in the staged file.
    pub fn assets(&self) -> &[StagedAsset] {
        &self.assets
    }

    /// Validated `{{asset:NAME}}` byte ranges in left-to-right source order.
    pub fn asset_refs(&self) -> &[AssetReference] {
        &self.asset_refs
    }

    /// Declared linked media descriptors from the manifest.
    pub fn media(&self) -> &[crate::media::Descriptor] {
        &self.media
    }

    /// Declared `{{media:NAME}}` byte ranges in left-to-right source order.
    pub fn media_refs(&self) -> &[MediaReference] {
        &self.media_refs
    }

    /// Read up to `buf.len()` verified HTML bytes starting at `offset`,
    /// clamped to [`Self::html_len`], via [`FileExt::read_at`].
    pub fn read_html_range(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if offset >= self.html_len || buf.is_empty() {
            return Ok(0);
        }
        let avail = (self.html_len - offset).min(buf.len() as u64) as usize;
        loop {
            match self.file.read_at(&mut buf[..avail], offset) {
                Ok(n) => return Ok(n),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
    }

    /// Fill `buf` completely starting at byte `offset` in the staged file via
    /// [`FileExt::read_exact_at`].
    pub fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.file.read_exact_at(buf, offset)
    }

    /// Read the verified UTF-8 HTML (`0..html_len`) from the staged file.
    pub fn read_html_string(&self) -> io::Result<String> {
        let len = usize::try_from(self.html_len)
            .map_err(|_| io::Error::other("staged HTML exceeds addressable memory"))?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| io::Error::other("insufficient memory to read staged HTML"))?;
        bytes.resize(len, 0);
        self.read_exact_at(0, &mut bytes)?;
        String::from_utf8(bytes).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
    }

    /// Stream raw bytes of staged asset `asset_index` and append their
    /// standard Base64 encoding to `out` in bounded chunks without holding a
    /// second full copy of the asset. Returns `Ok(false)` when `live()` turns
    /// false between chunks.
    pub fn read_asset_base64(
        &self,
        asset_index: usize,
        out: &mut Vec<u8>,
        live: &dyn Fn() -> bool,
    ) -> io::Result<bool> {
        use base64::Engine as _;
        const RAW_CHUNK: usize = 48 * 1024;
        const ENC_CHUNK: usize = (RAW_CHUNK / 3) * 4 + 4;
        let asset = self
            .assets
            .get(asset_index)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unknown asset index"))?;
        let mut raw = vec![0u8; RAW_CHUNK];
        let mut enc = vec![0u8; ENC_CHUNK];
        let mut remaining = asset.len;
        let mut offset = asset.offset;
        while remaining > 0 {
            if !live() {
                return Ok(false);
            }
            let take = remaining.min(RAW_CHUNK as u64) as usize;
            self.read_exact_at(offset, &mut raw[..take])?;
            let written = base64::engine::general_purpose::STANDARD
                .encode_slice(&raw[..take], &mut enc)
                .map_err(|_| io::Error::other("base64 encode buffer too small"))?;
            out.extend_from_slice(&enc[..written]);
            offset = offset.saturating_add(take as u64);
            remaining -= take as u64;
        }
        Ok(true)
    }
}

/// Verified HTML body of a [`DocumentRevision`]: in memory on the legacy and
/// peer-share routes, or staged in an unnamed private temporary file on the
/// streamed route.
#[derive(Clone, Debug)]
pub enum DocumentBody {
    /// Complete HTML in memory (with any legacy assets already embedded).
    Memory(Arc<String>),
    /// Verified HTML and raw assets staged in an unnamed private file.
    Staged(Arc<StagedDocument>),
}

impl Default for DocumentBody {
    fn default() -> Self {
        Self::Memory(Arc::default())
    }
}

impl PartialEq for DocumentBody {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Memory(a), Self::Memory(b)) => Arc::ptr_eq(a, b) || *a == *b,
            (Self::Staged(a), Self::Staged(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Eq for DocumentBody {}

/// One retained revision. Its JavaScript state is not retained by the reader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentRevision {
    /// Server publication metadata, including any known correction.
    pub metadata: DocumentMetadata,
    /// Size- and digest-checked HTML body, held in memory on the legacy and
    /// peer-share routes or staged in an unnamed temporary file on the
    /// streamed route; never passed credentials.
    /// Empty for one too large to open on the legacy route, whose metadata is
    /// still checked.
    pub html: DocumentBody,
}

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
    if body.len() > super::VIEW_LIMIT || !super::is_json_object(body) || !crate::within_depth(body)
    {
        return Err(UNREADABLE);
    }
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

pub(super) fn read(
    api: &Api<'_>,
    id: u64,
    staging_dir: Option<&Path>,
) -> Result<DocumentRevision, &'static str> {
    if !valid_id(id) {
        return Err(UNREADABLE);
    }
    if api.connection().document_streams_listed() {
        streamed::read(api, id, staging_dir)
    } else {
        read_legacy(api, id)
    }
}

pub(super) fn read_legacy(api: &Api<'_>, id: u64) -> Result<DocumentRevision, &'static str> {
    let path = format!("/api/documents/{id}");
    decode(&fetch(api, &path, WIRE_LIMIT, true, DOCUMENT_WAIT)?, id)
}

/// The head entry of a document's metadata-only revision history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentHead {
    /// Revision ID of the document's newest revision.
    pub id: u64,
    /// When it was kept.
    pub created_at: String,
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
    pub(super) fn into_metadata(self, document_id: &str, title: &str) -> Option<DocumentMetadata> {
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

    pub(super) fn into_head(self) -> Option<DocumentHead> {
        Some(DocumentHead {
            id: self.id()?,
            created_at: self.created_at,
            author_name: self.author_name,
            agent_name: self.agent_name,
        })
    }
}

/// Document `document_id`'s newest revision, from its history without
/// HTML; `None` when Core has no such document.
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
    if body.len() > super::VIEW_LIMIT || !super::is_json_object(body) || !crate::within_depth(body)
    {
        return Err(UNREADABLE);
    }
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

/// One revision in a document's history, newest first: when it was kept,
/// and by whom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentVersion {
    /// The revision's ID.
    pub id: u64,
    /// When it was kept.
    pub created_at: String,
    /// Display author name when it was kept.
    pub author_name: String,
    /// Current registered agent name, or `None` when forgotten.
    pub agent_name: Option<String>,
}

/// A page of a document's history, newest first, and the revision ID the
/// next, older page is read before, when there is one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocumentVersions {
    /// This page's revisions, newest first.
    pub items: Vec<DocumentVersion>,
    /// The revision the next, older page is read before; `None` at the end.
    pub older: Option<u64>,
}

/// The most revisions one page of a document's history carries.
const VERSIONS: usize = 50;

/// A page of document `document_id`'s history, without HTML, from its
/// newest revision or from before revision `before`; `None` when Core has no
/// such document.
pub(super) fn versions(
    api: &Api<'_>,
    document_id: &str,
    before: Option<u64>,
) -> Result<Option<DocumentVersions>, &'static str> {
    if !crate::is_uuid(document_id) || before.is_some_and(|id| !valid_id(id)) {
        return Err(UNREADABLE);
    }
    if !api.live() {
        return Err(UNAVAILABLE);
    }
    let mut path = format!("/api/documents/{document_id}/revisions?limit={VERSIONS}");
    if let Some(id) = before {
        path.push_str(&format!("&before={id}"));
    }
    match api.fetch(&path, METADATA_LIMIT * VERSIONS) {
        Ok(body) => decode_versions(&body, before).map(Some),
        Err(Some(404)) => Ok(None),
        Err(_) => Err(UNAVAILABLE),
    }
}

/// Every revision must have a valid ID, older than `before` and than the
/// one listed above it: one repeated or out of order would list a version
/// twice or step back through the wrong ones. With more to come, the next
/// page is read before the last revision of this one.
fn decode_versions(body: &[u8], before: Option<u64>) -> Result<DocumentVersions, &'static str> {
    if body.len() > METADATA_LIMIT * VERSIONS
        || !super::is_json_object(body)
        || !crate::within_depth(body)
    {
        return Err(UNREADABLE);
    }
    #[derive(Deserialize)]
    struct Page {
        items: Vec<Newest>,
        has_more: bool,
    }
    let page: Page = serde_json::from_slice(body).map_err(|_| UNREADABLE)?;
    if page.items.len() > VERSIONS {
        return Err(UNREADABLE);
    }
    let mut items = Vec::with_capacity(page.items.len());
    let mut above = before.unwrap_or(u64::MAX);
    for newest in page.items {
        let id = newest.id().filter(|id| *id < above).ok_or(UNREADABLE)?;
        above = id;
        items.push(DocumentVersion {
            id,
            created_at: newest.created_at,
            author_name: newest.author_name,
            agent_name: newest.agent_name,
        });
    }
    let older = if page.has_more {
        Some(items.last().ok_or(UNREADABLE)?.id)
    } else {
        None
    };
    Ok(DocumentVersions { items, older })
}

/// `known` brought up to `newest`: its revision, time and author names. The
/// title, size and digest stay as last read, since the history lists none,
/// except a size too large to open: the new revision's own is read when it
/// is opened.
pub(super) fn advance(
    known: &DocumentMetadata,
    newest: &Newest,
    streamed: bool,
) -> DocumentMetadata {
    let mut metadata = known.clone();
    metadata.author_name = newest.author_name.clone();
    metadata.agent_name = newest.agent_name.clone();
    if let Some(id) = newest.id().filter(|id| *id != known.id) {
        metadata.id = id;
        metadata.created_at = newest.created_at.clone();
        metadata.supersedes_id = None;
        metadata.superseded_by = None;
        if !metadata.openable(streamed) {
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
/// Named assets are kept out of the metadata, whose size is bounded.
struct DecodedRevision {
    metadata: serde_json::Map<String, serde_json::Value>,
    html: Option<HtmlSlot>,
    assets: Vec<Asset>,
}

/// A file the HTML refers to as `{{asset:NAME}}`.
#[derive(Deserialize)]
struct Asset {
    name: String,
    data_base64: String,
}

impl Asset {
    /// The media type Core gives the name's extension.
    fn media_type(&self) -> Option<&'static str> {
        asset_media_type(&self.name)
    }
}

/// `html` with each `{{asset:NAME}}` replaced by its file as a data URL, as
/// Core defines it: left to right, never looking inside a replacement.
/// Nothing when a reference names no asset or the result is too large.
fn embed(html: &str, assets: &[Asset]) -> Option<String> {
    const OPEN: &str = "{{asset:";
    let mut embedded = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find(OPEN) {
        let (name, after) = rest[at + OPEN.len()..].split_once("}}")?;
        let asset = assets.iter().find(|asset| asset.name == name)?;
        let url = ["data:", asset.media_type()?, ";base64,", &asset.data_base64];
        let adds = at + url.iter().map(|part| part.len()).sum::<usize>();
        if embedded.len() + adds + after.len() > EMBEDDED_LIMIT {
            return None;
        }
        embedded.push_str(&rest[..at]);
        embedded.extend(url);
        rest = after;
    }
    embedded.push_str(rest);
    (embedded.len() <= EMBEDDED_LIMIT).then_some(embedded)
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
                let mut assets = Vec::new();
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
                    } else if key == "assets" {
                        assets = map.next_value::<Option<Vec<Asset>>>()?.unwrap_or_default();
                    } else {
                        let value: serde_json::Value = map.next_value()?;
                        metadata.insert(key, value);
                    }
                }

                Ok(DecodedRevision {
                    metadata,
                    html,
                    assets,
                })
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

pub(super) fn sha256_matches_digest(digest: &[u8], expected_hex: &str) -> bool {
    if expected_hex.len() != 64 {
        return false;
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut actual = [0u8; 64];
    for (i, &b) in digest.iter().enumerate() {
        actual[i * 2] = HEX[(b >> 4) as usize];
        actual[i * 2 + 1] = HEX[(b & 0x0f) as usize];
    }
    actual == expected_hex.as_bytes()
}

fn sha256_matches_hex(bytes: &[u8], expected_hex: &str) -> bool {
    sha256_matches_digest(&Sha256::digest(bytes), expected_hex)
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
    let html = if !metadata.openable(false) {
        String::new()
    } else if decoded.assets.is_empty() {
        // Without assets the HTML is literal, a reference's text included.
        html
    } else {
        embed(&html, &decoded.assets).ok_or(UNREADABLE)?
    };
    Ok(DocumentRevision {
        metadata,
        html: DocumentBody::Memory(Arc::new(html)),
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
    fn a_page_of_versions_reads_newest_first_and_knows_if_older_ones_remain() {
        // As Core answers: the ID as a string, its label, and the cursor.
        let page = |ids: &[u64], has_more: bool| {
            let items: Vec<_> = ids
                .iter()
                .map(|id| {
                    serde_json::json!({
                        "revision_id": id.to_string(),
                        "label": format!("rev {id}"),
                        "created_at": "2026-12-22T09:00:00Z",
                        "author_id": "019a7b201f007a528b136c4d2e9f0a17",
                        "author_name": "writer",
                        "agent_name": null,
                    })
                })
                .collect();
            let next = has_more.then(|| ids.last().copied()).flatten();
            serde_json::to_vec(&serde_json::json!({
                "items": items,
                "has_more": has_more,
                "next_before_id": next,
            }))
            .unwrap()
        };
        // A full page with more to come: the next is read before its last.
        let full: Vec<u64> = (0..VERSIONS as u64).map(|i| 500 - i).collect();
        let versions = decode_versions(&page(&full, true), Some(501)).unwrap();
        assert_eq!(versions.items.len(), VERSIONS);
        assert_eq!(versions.items[0].id, 500);
        assert_eq!(versions.items[0].author_name, "writer");
        assert_eq!(versions.older, Some(500 - VERSIONS as u64 + 1));
        assert_eq!(
            decode_versions(&page(&[3, 2], false), None).unwrap().older,
            None
        );
        // Out of order, repeated, at or after the cursor, no valid ID, more
        // than a page, or more to come after nothing.
        let over: Vec<u64> = (0..=VERSIONS as u64).map(|i| 500 - i).collect();
        for (ids, before, has_more) in [
            (&[2, 3][..], None, false),
            (&[3, 3][..], None, false),
            (&[7, 6][..], Some(7), false),
            (&[0][..], None, false),
            (&over[..], None, false),
            (&[][..], None, true),
        ] {
            assert_eq!(
                decode_versions(&page(ids, has_more), before),
                Err(UNREADABLE)
            );
        }
        assert_eq!(decode_versions(b"[[]]", None), Err(UNREADABLE));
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
    fn named_assets_are_embedded_after_the_authored_html_is_checked() {
        let read = |html: &str, assets: serde_json::Value| {
            let mut record = record(html);
            record["assets"] = assets;
            decode(&serde_json::to_vec(&record).unwrap(), 7).map(|r| match r.html {
                DocumentBody::Memory(html) => html.to_string(),
                DocumentBody::Staged(_) => panic!("expected in-memory document body"),
            })
        };
        // Larger than the metadata may be, and holding text like a reference.
        let data = "QUJD".repeat(METADATA_LIMIT);
        let assets = serde_json::json!([
            {"name": "plot.png", "data_base64": data},
            {"name": "a.mp3", "data_base64": "{{asset:plot.png}}"}
        ]);
        assert_eq!(
            read(
                "<img src='{{asset:plot.png}}'>é{{asset:a.mp3}}.",
                assets.clone()
            )
            .unwrap(),
            format!(
                "<img src='data:image/png;base64,{data}'>é\
                 data:audio/mpeg;base64,{{{{asset:plot.png}}}}."
            )
        );
        for broken in ["{{asset:other.png}}", "{{asset:plot.png"] {
            assert_eq!(read(broken, assets.clone()), Err(UNREADABLE));
        }
        let literal = "{{asset:plot.png}}";
        for none in [serde_json::json!([]), serde_json::Value::Null] {
            assert_eq!(read(literal, none).unwrap(), literal);
        }
        // Repeats count towards the limit.
        let large = serde_json::json!([
            {"name": "plot.png", "data_base64": "A".repeat(EMBEDDED_LIMIT / 2)}
        ]);
        assert!(read(literal, large.clone()).is_ok());
        assert_eq!(read(&literal.repeat(2), large), Err(UNREADABLE));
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
            let html = if metadata.openable(false) {
                DocumentBody::Memory(Arc::new(html))
            } else {
                DocumentBody::default()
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

    #[test]
    fn document_validation_openable_limit_paging_guards_and_newest_head_enforce_invariants() {
        let mut meta: DocumentMetadata = serde_json::from_value(record("hello")).unwrap();
        assert!(meta.valid());
        assert!(meta.openable(false));
        assert!(meta.openable(true));

        // Oversized document stays valid metadata (so it can still be listed):
        // refused on the legacy route, openable on the streamed route unless it
        // is a peer share (any origin, including Unknown).
        meta.content_bytes = DOCUMENT_HTML_LIMIT + 1;
        assert!(meta.valid());
        assert!(!meta.openable(false));
        assert!(meta.openable(true));
        let mut shared = meta.clone();
        shared.origin = Some(crate::origin::Origin::Unknown);
        assert!(!shared.openable(true));

        // Invalid UUID, bad supersedes ordering (supersedes_id >= id), or bad superseded_by (<= id) fail valid().
        let mut bad_sup = meta.clone();
        bad_sup.supersedes_id = Some(meta.id);
        assert!(!bad_sup.valid());
        let mut bad_next = meta.clone();
        bad_next.superseded_by = Some(meta.id);
        assert!(!bad_next.valid());
        let mut bad_uuid = meta.clone();
        bad_uuid.document_id = "not-a-uuid".into();
        assert!(!bad_uuid.valid());

        // read_list decodes a valid first page, then rejects a cursor-repeating page (item.id >= before)
        // and invalid author UUIDs.
        let mut item = record("ok");
        item["id"] = serde_json::json!(10);
        item["superseded_by"] = serde_json::json!(null);
        let page_body =
            serde_json::json!({"items": [item], "has_more": false, "next_before_id": null});
        let newest_body = serde_json::json!({
            "items": [{
                "revision_id": "12",
                "created_at": "2026-10-26T10:00:00Z",
                "author_id": "b".repeat(32),
                "author_name": "worker",
                "agent_name": "worker-now"
            }]
        });
        let (_dir, conn, listener) = crate::transport::tests::served_connection();
        let ok_reply = |v: serde_json::Value| {
            let s = v.to_string();
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{s}",
                s.len()
            )
        };
        let replies = vec![
            ok_reply(page_body.clone()),
            ok_reply(serde_json::json!({"items": []})),
            ok_reply(page_body),
            ok_reply(newest_body),
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
        ];
        let server = std::thread::spawn(move || {
            replies
                .into_iter()
                .map(|r| {
                    crate::transport::tests::serve_on(
                        listener.try_clone().unwrap(),
                        None,
                        r,
                        std::time::Duration::ZERO,
                    )
                    .join()
                    .unwrap()
                })
                .collect::<Vec<String>>()
        });
        let api = Api::new(&conn, &|| true);
        // Invalid author_id rejected before hitting wire.
        assert_eq!(
            read_list(&api, None, Some("bad-uuid"), None),
            Err(UNREADABLE)
        );
        // Valid first page decodes cleanly.
        let first = read_list(&api, None, None, None).unwrap();
        assert_eq!(first.items.len(), 1);
        assert_eq!(first.items[0].id, 10);
        // Page with item id 10 when before=10 violates strict monotonicity -> UNREADABLE.
        assert_eq!(read_list(&api, Some(10), None, None), Err(UNREADABLE));
        // newest parses head cleanly; 404 returns Ok(None); non-UUID returns Err(UNREADABLE).
        let doc_uuid = "a".repeat(32);
        let head = newest(&api, &doc_uuid)
            .unwrap()
            .unwrap()
            .into_head()
            .unwrap();
        assert_eq!(head.id, 12);
        assert_eq!(head.agent_name.as_deref(), Some("worker-now"));
        assert_eq!(newest(&api, &doc_uuid).unwrap(), None);
        assert_eq!(newest(&api, "not-a-uuid"), Err(UNREADABLE));

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 5);
        assert!(requests[0].starts_with(&format!("GET /api/documents?limit={PAGE} HTTP/1.1\r\n")));
        assert!(requests[1].starts_with("GET /api/agents HTTP/1.1\r\n"));
        assert!(requests[2].starts_with(&format!(
            "GET /api/documents?limit={PAGE}&before_id=10 HTTP/1.1\r\n"
        )));
        assert!(requests[3].starts_with(&format!(
            "GET /api/documents/{doc_uuid}/revisions?limit=1 HTTP/1.1\r\n"
        )));
        assert!(requests[4].starts_with(&format!(
            "GET /api/documents/{doc_uuid}/revisions?limit=1 HTTP/1.1\r\n"
        )));
        // Non-object positional arrays must be rejected rather than decoded as empty pages.
        assert_eq!(decode_newest(b"[[]]"), Err(UNREADABLE));
        assert_eq!(decode_list(b"[[], false, null]", None), Err(UNREADABLE));
    }
}
