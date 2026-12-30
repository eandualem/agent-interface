//! Streamed Document manifest paging, HTML/asset staging into an unnamed
//! private temporary file, and single-pass reference scanning.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Write},
    os::unix::fs::FileExt,
    path::Path,
    sync::Arc,
};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{
    AssetReference, DOCUMENT_ASSET_OFFLINE, DOCUMENT_ASSET_UNAVAILABLE, DOCUMENT_CORRUPT,
    DOCUMENT_DISK_FULL, DOCUMENT_INCOMPLETE, DOCUMENT_MISSING, DOCUMENT_NOT_FOUND,
    DOCUMENT_TEMP_FAILED, DocumentBody, DocumentMetadata, DocumentRevision, MediaReference,
    StagedAsset, StagedDocument, asset_media_type, sha256_matches_digest, valid_id,
};
use crate::{
    media::{Descriptor, error_reason, media_path, strong_etag},
    origin::Origin,
    profiles::{Error as ProfileError, binding_refusal_for},
    transport::local::{self, TransferError, TransferHead, TransferMethod},
    views::{Api, UNAVAILABLE, UNREADABLE, encode, is_json_object},
};

/// Maximum entries requested per manifest page.
const MANIFEST_PAGE_ITEMS: usize = 200;

/// Memory guard for one manifest page read, matching the paged Responses read
/// in `views/reports.rs`. At most 200 entries come in a page, which leaves
/// about 160 KiB for each; since media names have no length limit this guards
/// memory and is not derived exactly. It is not a limit on the Document or on
/// the number of entries. Over it is an error, never a cut list, and there is
/// no retry with smaller pages.
const MANIFEST_PAGE_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Deserialize)]
struct ManifestPage {
    record: ManifestRecord,
    media: Vec<ManifestEntry>,
    assets: Vec<ManifestEntry>,
    next_after: Option<String>,
}

#[derive(Deserialize)]
struct ManifestRecord {
    id: u64,
    document_id: String,
    author_id: String,
    author_name: String,
    agent_name: Option<String>,
    title: String,
    created_at: String,
    content_bytes: u64,
    content_sha256: String,
    #[serde(default)]
    assets_count: u64,
    #[serde(default)]
    assets_bytes: u64,
    supersedes_id: Option<u64>,
    superseded_by: Option<u64>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default, deserialize_with = "crate::origin::lenient")]
    origin: Option<Origin>,
}

#[derive(Deserialize)]
struct ManifestEntry {
    media_id: String,
    name: String,
    mime: String,
    size_bytes: u64,
    version: String,
    availability: String,
}

/// Fixed fields of a manifest's `record` that must remain identical across
/// every page of the same revision. Mutable fields (`superseded_by`,
/// `agent_name`, etc.) may advance between pages and keep their newest value.
#[derive(PartialEq, Eq)]
struct FixedRecord {
    id: u64,
    document_id: String,
    author_id: String,
    content_bytes: u64,
    content_sha256: String,
    assets_count: u64,
    assets_bytes: u64,
    origin: Option<Origin>,
}

impl ManifestRecord {
    fn fixed(&self) -> FixedRecord {
        FixedRecord {
            id: self.id,
            document_id: self.document_id.clone(),
            author_id: self.author_id.clone(),
            content_bytes: self.content_bytes,
            content_sha256: self.content_sha256.clone(),
            assets_count: self.assets_count,
            assets_bytes: self.assets_bytes,
            origin: self.origin.clone(),
        }
    }

    fn into_metadata(self) -> Result<DocumentMetadata, &'static str> {
        let content_bytes = usize::try_from(self.content_bytes).map_err(|_| UNREADABLE)?;
        let metadata = DocumentMetadata {
            id: self.id,
            document_id: self.document_id,
            author_id: self.author_id,
            author_name: self.author_name,
            agent_name: self.agent_name,
            title: self.title,
            created_at: self.created_at,
            content_bytes,
            content_sha256: self.content_sha256,
            supersedes_id: self.supersedes_id,
            superseded_by: self.superseded_by,
            summary: self.summary,
            origin: self.origin,
        };
        if metadata.valid() {
            Ok(metadata)
        } else {
            Err(UNREADABLE)
        }
    }
}

struct CompleteManifest {
    metadata: DocumentMetadata,
    content_bytes: u64,
    media: Vec<Descriptor>,
    assets: Vec<Descriptor>,
}

enum ManifestResult {
    Streamed(Box<CompleteManifest>),
    /// Any `origin` present on the revision (including `Origin::Unknown`)
    /// stays on today's route and limits with no media requests.
    ShareFallback,
}

fn is_disk_full(error: &io::Error) -> bool {
    matches!(
        rustix::io::Errno::from_io_error(error),
        Some(rustix::io::Errno::NOSPC | rustix::io::Errno::DQUOT)
    )
}

fn map_io_error(error: &io::Error) -> &'static str {
    if is_disk_full(error) {
        DOCUMENT_DISK_FULL
    } else {
        DOCUMENT_TEMP_FAILED
    }
}

fn classify_404(body: &[u8]) -> &'static str {
    if error_reason(body).as_deref() == Some("missing") {
        DOCUMENT_NOT_FOUND
    } else {
        DOCUMENT_MISSING
    }
}

/// Streaming UTF-8 validator across arbitrary transfer chunk boundaries.
#[derive(Default)]
struct Utf8Checker {
    pending: [u8; 4],
    pending_len: usize,
}

impl Utf8Checker {
    fn push(&mut self, mut chunk: &[u8]) -> Result<(), ()> {
        if self.pending_len > 0 {
            while self.pending_len < 4 && !chunk.is_empty() {
                self.pending[self.pending_len] = chunk[0];
                self.pending_len += 1;
                chunk = &chunk[1..];
                match std::str::from_utf8(&self.pending[..self.pending_len]) {
                    Ok(_) => {
                        self.pending_len = 0;
                        break;
                    }
                    Err(err) if err.valid_up_to() == 0 && err.error_len().is_none() => {}
                    Err(_) => return Err(()),
                }
            }
            if self.pending_len == 4 {
                return Err(());
            }
            if chunk.is_empty() {
                return Ok(());
            }
        }
        match std::str::from_utf8(chunk) {
            Ok(_) => Ok(()),
            Err(err) => {
                if err.error_len().is_some() {
                    return Err(());
                }
                let tail = &chunk[err.valid_up_to()..];
                debug_assert!(!tail.is_empty() && tail.len() < 4);
                self.pending[..tail.len()].copy_from_slice(tail);
                self.pending_len = tail.len();
                Ok(())
            }
        }
    }

    fn finish(&self) -> Result<(), ()> {
        if self.pending_len == 0 {
            Ok(())
        } else {
            Err(())
        }
    }
}

/// Read one streamed Document revision, staging verified HTML and raw assets
/// into an unnamed private file inside `staging_dir`. Peer shares fall back
/// to the single-JSON route via [`super::read_share`].
pub(super) fn read(
    api: &Api<'_>,
    id: u64,
    staging_dir: Option<&Path>,
) -> Result<DocumentRevision, &'static str> {
    if !valid_id(id) {
        return Err(UNREADABLE);
    }
    if !api.live() || api.has_error() {
        return Err(UNAVAILABLE);
    }
    let manifest = match read_manifest(api, id)? {
        ManifestResult::ShareFallback => return super::read_share(api, id),
        ManifestResult::Streamed(manifest) => manifest,
    };
    if !api.live() || api.has_error() {
        return Err(UNAVAILABLE);
    }

    // Fail fast on an asset the manifest already reports unavailable before
    // creating any temporary file or downloading HTML.
    for asset in &manifest.assets {
        if asset.availability != "available" {
            return Err(if asset.availability == "offline" {
                DOCUMENT_ASSET_OFFLINE
            } else {
                DOCUMENT_ASSET_UNAVAILABLE
            });
        }
    }

    let dir = staging_dir.ok_or(DOCUMENT_TEMP_FAILED)?;
    let mut file = tempfile::tempfile_in(dir).map_err(|err| map_io_error(&err))?;

    let html_path = format!("/api/documents/{id}/html");
    download(
        api,
        &html_path,
        None,
        manifest.content_bytes,
        &manifest.metadata.content_sha256,
        true,
        &mut file,
        &html_http_error,
    )?;

    let mut staged_assets = Vec::with_capacity(manifest.assets.len());
    let mut offset = manifest.content_bytes;
    for asset in manifest.assets {
        if !api.live() || api.has_error() {
            return Err(UNAVAILABLE);
        }
        let path = media_path(id, &asset.media_id);
        let etag = strong_etag(&asset.version);
        download(
            api,
            &path,
            Some(&etag),
            asset.size_bytes,
            &asset.version,
            false,
            &mut file,
            &asset_http_error,
        )?;
        staged_assets.push(StagedAsset {
            name: asset.name,
            offset,
            len: asset.size_bytes,
        });
        offset = offset
            .checked_add(asset.size_bytes)
            .ok_or(DOCUMENT_TEMP_FAILED)?;
    }

    file.flush().map_err(|err| map_io_error(&err))?;
    if !api.live() || api.has_error() {
        return Err(UNAVAILABLE);
    }

    let staged = StagedDocument::from_file(
        file,
        manifest.content_bytes,
        staged_assets,
        manifest.media,
        api.live_fn(),
    )?;
    Ok(DocumentRevision {
        metadata: manifest.metadata,
        html: DocumentBody::Staged(Arc::new(staged)),
    })
}

fn read_manifest(api: &Api<'_>, id: u64) -> Result<ManifestResult, &'static str> {
    let mut after: Option<String> = None;
    let mut seen_cursors: HashSet<String> = HashSet::new();
    let mut first_fixed: Option<FixedRecord> = None;
    let mut media: Vec<Descriptor> = Vec::new();
    let mut assets: Vec<Descriptor> = Vec::new();
    let mut seen_media_ids: HashSet<String> = HashSet::new();
    let mut seen_asset_ids: HashSet<String> = HashSet::new();
    let mut seen_media_names: HashSet<String> = HashSet::new();
    let mut seen_asset_names: HashSet<String> = HashSet::new();

    let metadata = loop {
        if !api.live() || api.has_error() {
            return Err(UNAVAILABLE);
        }
        let path = match &after {
            None => format!("/api/documents/{id}/manifest?limit={MANIFEST_PAGE_ITEMS}"),
            Some(cursor) => {
                format!(
                    "/api/documents/{id}/manifest?limit={MANIFEST_PAGE_ITEMS}&after={}",
                    encode(cursor)
                )
            }
        };
        let body = fetch_manifest_page(api, &path)?;
        let page = decode_manifest_page(&body)?;
        if page.record.id != id {
            return Err(UNREADABLE);
        }
        // Page 1 decides peer-share fallback before reading further pages or
        // making any HTML or media request.
        if first_fixed.is_none() && page.record.origin.is_some() {
            return Ok(ManifestResult::ShareFallback);
        }
        let fixed = page.record.fixed();
        let metadata = page.record.into_metadata()?;
        match &first_fixed {
            None => first_fixed = Some(fixed),
            Some(expected) if expected == &fixed => {}
            Some(_) => return Err(UNREADABLE),
        }

        if page.next_after.is_some() && page.media.is_empty() && page.assets.is_empty() {
            return Err(UNREADABLE);
        }

        for entry in page.media {
            validate_entry(&entry, &mut seen_media_ids, &mut seen_media_names)?;
            media.push(Descriptor {
                media_id: entry.media_id,
                name: entry.name,
                mime: entry.mime,
                size_bytes: entry.size_bytes,
                version: entry.version,
                availability: entry.availability,
            });
        }
        for entry in page.assets {
            validate_entry(&entry, &mut seen_asset_ids, &mut seen_asset_names)?;
            assets.push(Descriptor {
                media_id: entry.media_id,
                name: entry.name,
                mime: entry.mime,
                size_bytes: entry.size_bytes,
                version: entry.version,
                availability: entry.availability,
            });
        }

        match page.next_after {
            // Keep the newest values of mutable fields (such as superseded_by and agent_name).
            None => break metadata,
            Some(cursor) => {
                if cursor.is_empty() || !seen_cursors.insert(cursor.clone()) {
                    return Err(UNREADABLE);
                }
                after = Some(cursor);
            }
        }
    };

    let fixed = first_fixed.ok_or(UNREADABLE)?;
    if assets.len() as u64 != fixed.assets_count {
        return Err(UNREADABLE);
    }
    let total_asset_bytes = assets
        .iter()
        .try_fold(0u64, |sum, asset| sum.checked_add(asset.size_bytes))
        .ok_or(UNREADABLE)?;
    if total_asset_bytes != fixed.assets_bytes {
        return Err(UNREADABLE);
    }
    Ok(ManifestResult::Streamed(Box::new(CompleteManifest {
        metadata,
        content_bytes: fixed.content_bytes,
        media,
        assets,
    })))
}

fn validate_entry(
    entry: &ManifestEntry,
    seen_ids: &mut HashSet<String>,
    seen_names: &mut HashSet<String>,
) -> Result<(), &'static str> {
    if !crate::is_uuid(&entry.media_id)
        || !crate::is_lower_hex(&entry.version, 64)
        || entry.name.is_empty()
        || !seen_ids.insert(entry.media_id.clone())
        || !seen_names.insert(entry.name.clone())
    {
        return Err(UNREADABLE);
    }
    Ok(())
}

fn fetch_manifest_page(api: &Api<'_>, path: &str) -> Result<Vec<u8>, &'static str> {
    let mut body = Vec::new();
    let result = api.connection().transfer(
        TransferMethod::Get,
        path,
        &[],
        local::STALL_TIMEOUT,
        None,
        api.live_fn(),
        &mut |head: &TransferHead| {
            if head.status != 200 {
                return Err(UNREADABLE);
            }
            match head.content_length {
                Some(len) if len <= MANIFEST_PAGE_LIMIT as u64 => Ok(()),
                _ => Err(UNREADABLE),
            }
        },
        &mut |chunk| {
            if body.len().saturating_add(chunk.len()) > MANIFEST_PAGE_LIMIT {
                return Err(UNREADABLE);
            }
            body.extend_from_slice(chunk);
            Ok(())
        },
    );
    match result {
        Ok(()) => Ok(body),
        Err(err) => Err(map_transfer_error(api, err, &manifest_http_error)),
    }
}

fn decode_manifest_page(body: &[u8]) -> Result<ManifestPage, &'static str> {
    if body.len() > MANIFEST_PAGE_LIMIT || !is_json_object(body) || !crate::within_depth(body) {
        return Err(UNREADABLE);
    }
    serde_json::from_slice(body).map_err(|_| UNREADABLE)
}

fn manifest_http_error(head: &TransferHead, body: &[u8]) -> &'static str {
    match head.status {
        404 => classify_404(body),
        _ => UNAVAILABLE,
    }
}

fn html_http_error(head: &TransferHead, body: &[u8]) -> &'static str {
    match head.status {
        404 => classify_404(body),
        412 => DOCUMENT_CORRUPT,
        409 if error_reason(body).as_deref() == Some("changed") => DOCUMENT_CORRUPT,
        _ => UNAVAILABLE,
    }
}

fn asset_http_error(head: &TransferHead, body: &[u8]) -> &'static str {
    if head.status == 503 && error_reason(body).as_deref() == Some("offline") {
        DOCUMENT_ASSET_OFFLINE
    } else {
        DOCUMENT_ASSET_UNAVAILABLE
    }
}

fn map_transfer_error(
    api: &Api<'_>,
    error: TransferError<&'static str>,
    on_http: &dyn Fn(&TransferHead, &[u8]) -> &'static str,
) -> &'static str {
    if !api.live() {
        return UNAVAILABLE;
    }
    match error {
        TransferError::Unavailable => {
            api.record_error(ProfileError::Unavailable);
            UNAVAILABLE
        }
        TransferError::Cancelled => UNAVAILABLE,
        TransferError::Stalled | TransferError::Incomplete => DOCUMENT_INCOMPLETE,
        TransferError::Invalid => UNREADABLE,
        TransferError::Http { head, body } => {
            if let Some(binding) = binding_refusal_for(head.status, &body) {
                api.record_error(binding);
                return UNAVAILABLE;
            }
            on_http(&head, &body)
        }
        TransferError::Callback(message) => message,
    }
}

#[allow(clippy::too_many_arguments)]
fn download<W: Write>(
    api: &Api<'_>,
    path: &str,
    if_match: Option<&str>,
    expected_len: u64,
    expected_sha256: &str,
    check_utf8: bool,
    writer: &mut W,
    on_http: &dyn Fn(&TransferHead, &[u8]) -> &'static str,
) -> Result<(), &'static str> {
    let expected_etag = strong_etag(expected_sha256);
    let if_match_header = if_match.map(|etag| [("If-Match", etag)]);
    let headers: &[(&str, &str)] = match &if_match_header {
        Some(pair) => pair.as_slice(),
        None => &[],
    };
    let mut received: u64 = 0;
    let mut hasher = Sha256::new();
    let mut utf8 = Utf8Checker::default();
    let mut utf8_ok = true;

    let result = api.connection().transfer(
        TransferMethod::Get,
        path,
        headers,
        local::STALL_TIMEOUT,
        None,
        api.live_fn(),
        &mut |head| {
            if head.status != 200 {
                return Err(UNREADABLE);
            }
            let Some(etag) = head.etag.as_deref().map(str::trim) else {
                return Err(UNREADABLE);
            };
            if head.content_length != Some(expected_len) || etag != expected_etag {
                return Err(DOCUMENT_CORRUPT);
            }
            Ok(())
        },
        &mut |chunk| {
            let next = received
                .checked_add(chunk.len() as u64)
                .ok_or(DOCUMENT_CORRUPT)?;
            if next > expected_len {
                return Err(DOCUMENT_CORRUPT);
            }
            received = next;
            hasher.update(chunk);
            if check_utf8 && utf8_ok && utf8.push(chunk).is_err() {
                utf8_ok = false;
            }
            writer.write_all(chunk).map_err(|err| map_io_error(&err))
        },
    );
    if let Err(err) = result {
        return Err(map_transfer_error(api, err, on_http));
    }
    if received < expected_len {
        return Err(DOCUMENT_INCOMPLETE);
    }
    if !sha256_matches_digest(&hasher.finalize(), expected_sha256) {
        return Err(DOCUMENT_CORRUPT);
    }
    if check_utf8 && (!utf8_ok || utf8.finish().is_err()) {
        return Err(UNREADABLE);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenerKind {
    Asset,
    Media,
}

const ASSET_OPEN: &[u8] = b"{{asset:";
const MEDIA_OPEN: &[u8] = b"{{media:";
const CLOSE: &[u8] = b"}}";

fn find_opener(haystack: &[u8], want_asset: bool, want_media: bool) -> Option<(usize, OpenerKind)> {
    let mut i = 0;
    while i + 8 <= haystack.len() {
        let rel = haystack[i..].iter().position(|&b| b == b'{')?;
        let at = i + rel;
        if at + 8 > haystack.len() {
            return None;
        }
        let slice = &haystack[at..at + 8];
        if want_asset && slice == ASSET_OPEN {
            return Some((at, OpenerKind::Asset));
        }
        if want_media && slice == MEDIA_OPEN {
            return Some((at, OpenerKind::Media));
        }
        i = at + 1;
    }
    None
}

fn find_close(haystack: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + 2 <= haystack.len() {
        let rel = haystack[i..].iter().position(|&b| b == b'}')?;
        let at = i + rel;
        if at + 2 <= haystack.len() && &haystack[at..at + 2] == CLOSE {
            return Some(at);
        }
        i = at + 1;
    }
    None
}

/// Scan the verified UTF-8 HTML (`0..html_len`) in `file` once left to right
/// for both `{{asset:...}}` and `{{media:...}}` openers using bounded chunks
/// read via [`FileExt::read_at`].
///
/// This pass has no time limit and stops only when `live()` returns false.
/// Empty lists leave their openers literal. When `assets` is non-empty, any
/// unclosed `{{asset:` opener, undeclared name, or unknown file extension
/// refuses the Document with [`UNREADABLE`].
pub(super) fn scan_references(
    file: &File,
    html_len: u64,
    assets: &[StagedAsset],
    media: &[Descriptor],
    live: &dyn Fn() -> bool,
) -> Result<(Vec<AssetReference>, Vec<MediaReference>), &'static str> {
    let want_asset = !assets.is_empty();
    let want_media = !media.is_empty();
    if !want_asset && !want_media {
        return Ok((Vec::new(), Vec::new()));
    }

    let asset_by_name: HashMap<&str, usize> = assets
        .iter()
        .enumerate()
        .map(|(idx, asset)| (asset.name.as_str(), idx))
        .collect();
    let media_by_name: HashMap<&str, usize> = media
        .iter()
        .enumerate()
        .map(|(idx, item)| (item.name.as_str(), idx))
        .collect();
    let max_asset_name = assets.iter().map(|a| a.name.len()).max().unwrap_or(0);
    let max_media_name = media.iter().map(|m| m.name.len()).max().unwrap_or(0);

    const CHUNK: usize = 256 * 1024;
    let min_window = CHUNK.max(8 + max_asset_name.max(max_media_name) + 2);
    let mut buf: Vec<u8> = Vec::new();
    let mut buf_offset: u64 = 0;
    let mut file_pos: u64 = 0;
    let mut cursor: usize = 0;
    let mut asset_refs = Vec::new();
    let mut media_refs = Vec::new();

    loop {
        if !live() {
            return Err(UNAVAILABLE);
        }
        if cursor > 0 {
            buf.drain(..cursor);
            buf_offset += cursor as u64;
            cursor = 0;
        }
        while file_pos < html_len && buf.len() < min_window {
            if !live() {
                return Err(UNAVAILABLE);
            }
            let want = (html_len - file_pos).min((min_window - buf.len()) as u64) as usize;
            let old_len = buf.len();
            buf.resize(old_len + want, 0);
            let n = loop {
                match file.read_at(&mut buf[old_len..old_len + want], file_pos) {
                    Ok(n) => break n,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return Err(DOCUMENT_TEMP_FAILED),
                }
            };
            buf.truncate(old_len + n);
            if n == 0 {
                return Err(DOCUMENT_TEMP_FAILED);
            }
            file_pos += n as u64;
        }
        let eof = file_pos >= html_len;

        let mut need_refill = false;
        while cursor < buf.len() {
            let Some((rel, kind)) = find_opener(&buf[cursor..], want_asset, want_media) else {
                if eof {
                    cursor = buf.len();
                } else {
                    cursor = buf.len().saturating_sub(7);
                    need_refill = true;
                }
                break;
            };
            let open_at = cursor + rel;
            let after_open = open_at + 8;
            let max_name = match kind {
                OpenerKind::Asset => max_asset_name,
                OpenerKind::Media => max_media_name,
            };
            let needed = max_name.saturating_add(2);
            if buf.len() - after_open < needed && !eof {
                cursor = open_at;
                need_refill = true;
                break;
            }
            let search_end = after_open.saturating_add(needed).min(buf.len());
            let close_rel = find_close(&buf[after_open..search_end]);
            match kind {
                OpenerKind::Asset => {
                    let close_rel = close_rel.ok_or(UNREADABLE)?;
                    let name = std::str::from_utf8(&buf[after_open..after_open + close_rel])
                        .map_err(|_| UNREADABLE)?;
                    let &asset_index = asset_by_name.get(name).ok_or(UNREADABLE)?;
                    let media_type = asset_media_type(name).ok_or(UNREADABLE)?;
                    let start = buf_offset + open_at as u64;
                    let end = buf_offset + (after_open + close_rel + 2) as u64;
                    asset_refs.push(AssetReference {
                        range: start..end,
                        asset_index,
                        media_type,
                    });
                    cursor = after_open + close_rel + 2;
                }
                OpenerKind::Media => {
                    if let Some(close_rel) = close_rel
                        && let Ok(name) =
                            std::str::from_utf8(&buf[after_open..after_open + close_rel])
                        && let Some(&media_index) = media_by_name.get(name)
                    {
                        let start = buf_offset + open_at as u64;
                        let end = buf_offset + (after_open + close_rel + 2) as u64;
                        media_refs.push(MediaReference {
                            range: start..end,
                            media_index,
                        });
                        cursor = after_open + close_rel + 2;
                    } else {
                        // Unknown or unclosed media reference stays literal.
                        cursor = after_open;
                    }
                }
            }
        }

        if eof && !need_refill {
            break;
        }
    }

    Ok((asset_refs, media_refs))
}

#[cfg(test)]
mod tests {
    use std::{
        io::{self, Write},
        os::unix::net::UnixListener,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread,
        time::Duration,
    };

    use agent_interface_test_support::unix_http;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::views::{Request, content};

    fn sha256_hex(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn ok_json(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Encoding: identity\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn ok_raw(bytes: &[u8], etag: &str) -> Vec<u8> {
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Encoding: identity\r\nContent-Length: {}\r\nETag: \"{etag}\"\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        let mut out = head.into_bytes();
        out.extend_from_slice(bytes);
        out
    }

    fn error_json(status: u16, body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status} Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn serve_bytes(
        listener: UnixListener,
        replies: Vec<Vec<u8>>,
    ) -> thread::JoinHandle<Vec<String>> {
        thread::spawn(move || {
            let mut requests = Vec::new();
            for reply in replies {
                let mut stream =
                    unix_http::accept(&listener, Duration::from_secs(5), "streamed doc test")
                        .unwrap();
                let headers = unix_http::read_headers(&mut stream).unwrap();
                requests.push(headers);
                let _ = stream.write_all(&reply);
                let _ = stream.flush();
            }
            requests
        })
    }

    fn manifest_json(html: &[u8], media: Value, assets: Value, next_after: Value) -> Value {
        let assets_arr = assets.as_array().unwrap();
        let assets_count = assets_arr.len() as u64;
        let assets_bytes: u64 = assets_arr
            .iter()
            .map(|a| a["size_bytes"].as_u64().unwrap())
            .sum();
        json!({
            "record": {
                "id": 44,
                "document_id": "019a7b2c5d107c3e9a412f6b8c0d1e23",
                "author_id": "019a7b201f007a528b136c4d2e9f0a17",
                "author_name": "builder",
                "agent_name": "builder",
                "title": "Streamed test",
                "summary": null,
                "created_at": "2026-11-09T16:15:00Z",
                "content_bytes": html.len(),
                "content_sha256": sha256_hex(html),
                "assets_count": assets_count,
                "assets_bytes": assets_bytes,
                "supersedes_id": 41,
                "superseded_by": null,
                "origin": null
            },
            "media": media,
            "assets": assets,
            "next_after": next_after
        })
    }

    #[test]
    fn manifest_fixture_decodes_and_two_pages_join_with_url_encoded_cursor_and_updated_superseded_by()
     {
        // Core's contract fixture decodes byte-for-byte.
        let full_fixture = include_str!("../fixtures/document-manifest.json");
        let parsed_full = decode_manifest_page(full_fixture.as_bytes()).unwrap();
        assert_eq!(parsed_full.record.id, 44);
        assert_eq!(parsed_full.media.len(), 2);
        assert_eq!(parsed_full.assets.len(), 1);
        assert!(parsed_full.next_after.is_none());

        // Our own synthetic non-final page (not one of Core's own fixture files),
        // paired with a synthetic page 2 whose `superseded_by` changed between pages.
        let page1_fixture = include_str!("../fixtures/document-manifest-first-page.json");
        let mut page1: Value = serde_json::from_str(page1_fixture).unwrap();
        let html = b"<p>{{asset:chart.png}} {{media:demo.mp4}}</p>";
        let asset_bytes = b"\x89PNG\r\n\x1a\nchart";
        let html_sha = sha256_hex(html);
        let asset_sha = sha256_hex(asset_bytes);

        page1["record"]["content_bytes"] = json!(html.len());
        page1["record"]["content_sha256"] = json!(html_sha);
        page1["record"]["assets_bytes"] = json!(asset_bytes.len());

        let mut page2: Value = serde_json::from_str(full_fixture).unwrap();
        page2["record"]["content_bytes"] = json!(html.len());
        page2["record"]["content_sha256"] = json!(html_sha);
        page2["record"]["assets_bytes"] = json!(asset_bytes.len());
        page2["record"]["superseded_by"] = json!(45);
        page2["record"]["agent_name"] = json!("builder-renamed");
        page2["media"] = json!([page2["media"][1].clone()]);
        page2["assets"][0]["size_bytes"] = json!(asset_bytes.len());
        page2["assets"][0]["version"] = json!(asset_sha);

        let (_dir, conn, listener) = crate::transport::tests::served_connection();
        let staging = tempfile::tempdir().unwrap();
        let server = serve_bytes(
            listener,
            vec![
                ok_json(&page1.to_string()).into_bytes(),
                ok_json(&page2.to_string()).into_bytes(),
                ok_raw(html, &html_sha),
                ok_raw(asset_bytes, &asset_sha),
            ],
        );

        let read = content::read_knowing(
            &conn,
            &Request::Document(44),
            None,
            Some(staging.path()),
            &|| true,
        );
        let content::Data::Document(rev) = read.result.unwrap() else {
            panic!("expected streamed document");
        };
        assert_eq!(rev.metadata.id, 44);
        assert_eq!(rev.metadata.superseded_by, Some(45));
        assert_eq!(rev.metadata.agent_name.as_deref(), Some("builder-renamed"));

        let DocumentBody::Staged(staged) = &rev.html else {
            panic!("staged document body");
        };
        assert_eq!(
            staged.read_html_string().unwrap(),
            std::str::from_utf8(html).unwrap()
        );
        assert_eq!(staged.media().len(), 2);
        assert_eq!(staged.assets().len(), 1);
        assert_eq!(staged.asset_refs().len(), 1);
        assert_eq!(staged.asset_refs()[0].media_type, "image/png");
        assert_eq!(staged.media_refs().len(), 1);
        let mut encoded = Vec::new();
        assert!(
            !staged
                .read_asset_base64(0, &mut encoded, &|| false)
                .unwrap()
        );
        assert!(encoded.is_empty());
        assert!(staged.read_asset_base64(0, &mut encoded, &|| true).unwrap());
        use base64::Engine as _;
        assert_eq!(
            encoded,
            base64::engine::general_purpose::STANDARD
                .encode(asset_bytes)
                .as_bytes()
        );

        // Staging folder stays empty on disk because tempfile_in unlinks at creation.
        assert_eq!(std::fs::read_dir(staging.path()).unwrap().count(), 0);

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests[0].starts_with("GET /api/documents/44/manifest?limit=200 HTTP/1.1\r\n"));
        assert!(requests[1].starts_with(
            "GET /api/documents/44/manifest?limit=200&after=m%3A019a7b2d0a107c3e9a412f6b8c0d1f01 HTTP/1.1\r\n"
        ));
        assert!(requests[2].starts_with("GET /api/documents/44/html HTTP/1.1\r\n"));
        assert!(requests[3].starts_with(
            "GET /api/documents/44/media/019a7b2d0a107c3e9a412f6b8c0d1e99 HTTP/1.1\r\n"
        ));
        assert!(
            requests[3]
                .to_ascii_lowercase()
                .contains(&format!("if-match: \"{asset_sha}\"\r\n"))
        );
    }

    #[test]
    fn manifest_rejects_oversized_page_bad_paging_duplicates_totals_and_404_words() {
        let (_dir, conn, listener) = crate::transport::tests::served_connection();
        let staging = tempfile::tempdir().unwrap();
        let html = b"<p>ok</p>";
        let asset_sha = sha256_hex(b"png");
        let asset_entry = |id: &str, name: &str| {
            json!({
                "media_id": id,
                "name": name,
                "mime": "image/png",
                "size_bytes": 3,
                "version": asset_sha,
                "availability": "available"
            })
        };

        // 1. Over-32-MiB manifest page (synthetic Content-Length, no retry).
        let over_limit = format!(
            "HTTP/1.1 200 OK\r\nContent-Encoding: identity\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            MANIFEST_PAGE_LIMIT + 1
        )
        .into_bytes();

        // 2. Repeated cursor across pages.
        let p1_repeat = manifest_json(
            html,
            json!([asset_entry("019a7b2d0a107c3e9a412f6b8c0d1f01", "a.mp4")]),
            json!([]),
            json!("m:cursor1"),
        );
        let p2_repeat = manifest_json(
            html,
            json!([asset_entry("019a7b2d0a107c3e9a412f6b8c0d1f02", "b.mp4")]),
            json!([]),
            json!("m:cursor1"),
        );

        // 3. Fixed field (`content_sha256`) changes between page 1 and page 2.
        let p1_fixed = manifest_json(
            html,
            json!([asset_entry("019a7b2d0a107c3e9a412f6b8c0d1f01", "a.mp4")]),
            json!([]),
            json!("m:c1"),
        );
        let mut p2_fixed = manifest_json(html, json!([]), json!([]), Value::Null);
        p2_fixed["record"]["content_sha256"] = json!("0".repeat(64));

        // 4. Duplicate name inside media.
        let dup_media = manifest_json(
            html,
            json!([
                asset_entry("019a7b2d0a107c3e9a412f6b8c0d1f01", "same.mp4"),
                asset_entry("019a7b2d0a107c3e9a412f6b8c0d1f02", "same.mp4"),
            ]),
            json!([]),
            Value::Null,
        );

        // 5. Wrong assets_count.
        let mut bad_count = manifest_json(html, json!([]), json!([]), Value::Null);
        bad_count["record"]["assets_count"] = json!(1);

        // 6. Failed second page opens nothing.
        let p1_fail2 = manifest_json(
            html,
            json!([asset_entry("019a7b2d0a107c3e9a412f6b8c0d1f01", "a.mp4")]),
            json!([]),
            json!("m:c2"),
        );
        let p2_fail = error_json(500, r#"{"detail":{"code":"internal"}}"#);

        // 7. 404 with code not_found and NO reason -> DOCUMENT_MISSING.
        let not_found_no_reason = error_json(
            404,
            r#"{"detail":{"code":"not_found","message":"document revision not found"}}"#,
        );

        // 8. 404 with detail.reason == "missing" -> DOCUMENT_NOT_FOUND.
        let not_found_missing = error_json(
            404,
            include_str!("../fixtures/error-document-media-missing.json"),
        );

        let replies = vec![
            over_limit,
            ok_json(&p1_repeat.to_string()).into_bytes(),
            ok_json(&p2_repeat.to_string()).into_bytes(),
            ok_json(&p1_fixed.to_string()).into_bytes(),
            ok_json(&p2_fixed.to_string()).into_bytes(),
            ok_json(&dup_media.to_string()).into_bytes(),
            ok_json(&bad_count.to_string()).into_bytes(),
            ok_json(&p1_fail2.to_string()).into_bytes(),
            p2_fail,
            not_found_no_reason,
            not_found_missing,
        ];
        let server = serve_bytes(listener, replies);

        let run = || {
            content::read_knowing(
                &conn,
                &Request::Document(44),
                None,
                Some(staging.path()),
                &|| true,
            )
            .result
        };

        assert_eq!(run(), Err(content::Error::Content(UNREADABLE)));
        assert_eq!(run(), Err(content::Error::Content(UNREADABLE)));
        assert_eq!(run(), Err(content::Error::Content(UNREADABLE)));
        assert_eq!(run(), Err(content::Error::Content(UNREADABLE)));
        assert_eq!(run(), Err(content::Error::Content(UNREADABLE)));
        assert_eq!(run(), Err(content::Error::Content(UNAVAILABLE)));
        assert_eq!(run(), Err(content::Error::Content(DOCUMENT_MISSING)));
        assert_eq!(run(), Err(content::Error::Content(DOCUMENT_NOT_FOUND)));

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 11);
    }

    #[test]
    fn streamed_download_checks_utf8_integrity_assets_lists_and_write_errors() {
        let (_dir, conn, listener) = crate::transport::tests::served_connection();
        let staging = tempfile::tempdir().unwrap();

        // 1. Same name in BOTH media and assets + multi-byte UTF-8 split across chunks.
        let html_both = "<p>é€🚀 {{asset:shared.png}} {{media:shared.png}}</p>".as_bytes();
        let html_both_sha = sha256_hex(html_both);
        let png = b"\x89PNGdata";
        let png_sha = sha256_hex(png);
        let manifest_both = manifest_json(
            html_both,
            json!([{
                "media_id": "019a7b2d0a107c3e9a412f6b8c0d1f01",
                "name": "shared.png",
                "mime": "image/png",
                "size_bytes": png.len(),
                "version": png_sha,
                "availability": "available"
            }]),
            json!([{
                "media_id": "019a7b2d0a107c3e9a412f6b8c0d1e99",
                "name": "shared.png",
                "mime": "text/html",
                "size_bytes": png.len(),
                "version": png_sha,
                "availability": "available"
            }]),
            Value::Null,
        );

        // 2. Empty asset & media lists keep literal openers untouched.
        let html_lit = b"<p>{{asset:x.png}} {{media:y.mp4}}</p>";
        let html_lit_sha = sha256_hex(html_lit);
        let manifest_empty = manifest_json(html_lit, json!([]), json!([]), Value::Null);

        // 3. Undeclared asset reference when assets exist -> UNREADABLE.
        let html_undef = b"<p>{{asset:missing.png}}</p>";
        let html_undef_sha = sha256_hex(html_undef);
        let manifest_undef = manifest_json(
            html_undef,
            json!([]),
            json!([{
                "media_id": "019a7b2d0a107c3e9a412f6b8c0d1e99",
                "name": "chart.png",
                "mime": "image/png",
                "size_bytes": png.len(),
                "version": png_sha,
                "availability": "available"
            }]),
            Value::Null,
        );

        // 4. Wrong HTML SHA-256 -> DOCUMENT_CORRUPT.
        let html_ok = b"<p>hello</p>";
        let html_ok_sha = sha256_hex(html_ok);
        let manifest_ok = manifest_json(html_ok, json!([]), json!([]), Value::Null);

        // 5. Invalid UTF-8 whose SHA-256 DOES match -> UNREADABLE.
        let bad_utf8 = b"<p>\xff\xfe</p>";
        let bad_utf8_sha = sha256_hex(bad_utf8);
        let manifest_bad_utf8 = manifest_json(bad_utf8, json!([]), json!([]), Value::Null);

        // 6. Asset offline (503 offline fixture) & revoked (403 revoked fixture).
        let manifest_asset = manifest_json(
            b"<p>{{asset:chart.png}}</p>",
            json!([]),
            json!([{
                "media_id": "019a7b2d0a107c3e9a412f6b8c0d1e99",
                "name": "chart.png",
                "mime": "image/png",
                "size_bytes": png.len(),
                "version": png_sha,
                "availability": "available"
            }]),
            Value::Null,
        );
        let asset_html = b"<p>{{asset:chart.png}}</p>";
        let asset_html_sha = sha256_hex(asset_html);

        let f_offline = include_str!("../fixtures/error-document-media-offline.json");
        let f_revoked = include_str!("../fixtures/error-document-media-revoked.json");
        let server_html_ok_sha = html_ok_sha.clone();

        let server = thread::spawn(move || {
            let send = |reply: &[u8]| {
                let mut stream =
                    unix_http::accept(&listener, Duration::from_secs(5), "streamed").unwrap();
                let _ = unix_http::read_headers(&mut stream).unwrap();
                let _ = stream.write_all(reply);
                let _ = stream.flush();
            };

            // Case 1: send HTML 1 byte at a time to exercise split UTF-8 sequences.
            send(ok_json(&manifest_both.to_string()).as_bytes());
            {
                let mut stream =
                    unix_http::accept(&listener, Duration::from_secs(5), "split utf8").unwrap();
                let _ = unix_http::read_headers(&mut stream).unwrap();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Encoding: identity\r\nContent-Length: {}\r\nETag: \"{html_both_sha}\"\r\nConnection: close\r\n\r\n",
                    html_both.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                for byte in html_both {
                    stream.write_all(&[*byte]).unwrap();
                    stream.flush().unwrap();
                }
            }
            send(&ok_raw(png, &png_sha));

            // Case 2: empty lists.
            send(ok_json(&manifest_empty.to_string()).as_bytes());
            send(&ok_raw(html_lit, &html_lit_sha));

            // Case 3: undeclared asset.
            send(ok_json(&manifest_undef.to_string()).as_bytes());
            send(&ok_raw(html_undef, &html_undef_sha));
            send(&ok_raw(png, &png_sha));

            // Case 4: wrong hash.
            send(ok_json(&manifest_ok.to_string()).as_bytes());
            send(&ok_raw(b"<p>WRONG</p>", &server_html_ok_sha));

            // Case 5: truncated body (ends early) -> DOCUMENT_INCOMPLETE.
            send(ok_json(&manifest_ok.to_string()).as_bytes());
            send(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Encoding: identity\r\nContent-Length: {}\r\nETag: \"{server_html_ok_sha}\"\r\nConnection: close\r\n\r\n<p>",
                    html_ok.len()
                )
                .as_bytes(),
            );

            // Case 6: missing ETag -> UNREADABLE.
            send(ok_json(&manifest_ok.to_string()).as_bytes());
            send(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Encoding: identity\r\nContent-Length: {}\r\nConnection: close\r\n\r\n<p>hello</p>",
                    html_ok.len()
                )
                .as_bytes(),
            );

            // Case 7: invalid UTF-8 with matching hash -> UNREADABLE.
            send(ok_json(&manifest_bad_utf8.to_string()).as_bytes());
            send(&ok_raw(bad_utf8, &bad_utf8_sha));

            // Case 8: asset 503 offline -> DOCUMENT_ASSET_OFFLINE.
            send(ok_json(&manifest_asset.to_string()).as_bytes());
            send(&ok_raw(asset_html, &asset_html_sha));
            send(&error_json(503, f_offline));

            // Case 9: asset 403 revoked -> DOCUMENT_ASSET_UNAVAILABLE.
            send(ok_json(&manifest_asset.to_string()).as_bytes());
            send(&ok_raw(asset_html, &asset_html_sha));
            send(&error_json(403, f_revoked));

            // Case 10: missing staging_dir -> DOCUMENT_TEMP_FAILED.
            send(ok_json(&manifest_ok.to_string()).as_bytes());

            // Cases 11..13: disk-full (ENOSPC & EDQUOT) and generic file error via download.
            send(&ok_raw(html_ok, &server_html_ok_sha));
            send(&ok_raw(html_ok, &server_html_ok_sha));
            send(&ok_raw(html_ok, &server_html_ok_sha));
        });

        let run = |dir: Option<&Path>| {
            content::read_knowing(&conn, &Request::Document(44), None, dir, &|| true).result
        };

        // 1. Name in both lists opens, using extension MIME (image/png, not manifest's text/html).
        let content::Data::Document(rev) = run(Some(staging.path())).unwrap() else {
            panic!("expected doc");
        };
        let DocumentBody::Staged(staged) = &rev.html else {
            panic!("expected staged document");
        };
        assert_eq!(staged.asset_refs().len(), 1);
        assert_eq!(staged.asset_refs()[0].media_type, "image/png");
        assert_eq!(staged.media_refs().len(), 1);

        // 2. Empty lists leave openers literal.
        let content::Data::Document(rev) = run(Some(staging.path())).unwrap() else {
            panic!("expected doc");
        };
        let DocumentBody::Staged(staged) = &rev.html else {
            panic!("expected staged document");
        };
        assert!(staged.asset_refs().is_empty());
        assert!(staged.media_refs().is_empty());

        // 3..10. Error paths.
        assert_eq!(
            run(Some(staging.path())),
            Err(content::Error::Content(UNREADABLE))
        );
        assert_eq!(
            run(Some(staging.path())),
            Err(content::Error::Content(DOCUMENT_CORRUPT))
        );
        assert_eq!(
            run(Some(staging.path())),
            Err(content::Error::Content(DOCUMENT_INCOMPLETE))
        );
        assert_eq!(
            run(Some(staging.path())),
            Err(content::Error::Content(UNREADABLE))
        );
        assert_eq!(
            run(Some(staging.path())),
            Err(content::Error::Content(UNREADABLE))
        );
        assert_eq!(
            run(Some(staging.path())),
            Err(content::Error::Content(DOCUMENT_ASSET_OFFLINE))
        );
        assert_eq!(
            run(Some(staging.path())),
            Err(content::Error::Content(DOCUMENT_ASSET_UNAVAILABLE))
        );
        assert_eq!(
            run(None),
            Err(content::Error::Content(DOCUMENT_TEMP_FAILED))
        );

        // 11..13. Write failure standing in for ENOSPC, EDQUOT, and generic file error.
        struct FailWriter(rustix::io::Errno);
        impl Write for FailWriter {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::from(self.0))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let api = Api::new(&conn, &|| true);
        assert_eq!(
            download(
                &api,
                "/api/documents/44/html",
                None,
                html_ok.len() as u64,
                &html_ok_sha,
                true,
                &mut FailWriter(rustix::io::Errno::NOSPC),
                &html_http_error,
            ),
            Err(DOCUMENT_DISK_FULL)
        );
        assert_eq!(
            download(
                &api,
                "/api/documents/44/html",
                None,
                html_ok.len() as u64,
                &html_ok_sha,
                true,
                &mut FailWriter(rustix::io::Errno::DQUOT),
                &html_http_error,
            ),
            Err(DOCUMENT_DISK_FULL)
        );
        assert_eq!(
            download(
                &api,
                "/api/documents/44/html",
                None,
                html_ok.len() as u64,
                &html_ok_sha,
                true,
                &mut FailWriter(rustix::io::Errno::IO),
                &html_http_error,
            ),
            Err(DOCUMENT_TEMP_FAILED)
        );

        server.join().unwrap();
    }

    #[test]
    fn peer_shares_with_known_or_unknown_origin_fall_back_to_legacy_route_without_media_requests() {
        let (_dir, conn, listener) = crate::transport::tests::served_connection();
        let staging = tempfile::tempdir().unwrap();
        let html = "<p>{{media:demo.mp4}}</p>";
        let html_sha = sha256_hex(html.as_bytes());
        let known_origin = json!({
            "kind": "share",
            "connection": {"peer_id": "peer-1", "generation": "1"},
            "share_id": "share-1",
            "peer_name": "Peer"
        });
        let unknown_origin = json!({"kind": "future_origin_kind"});

        let legacy_reply = |origin: &Value| {
            ok_json(
                &json!({
                    "id": 44,
                    "document_id": "019a7b2c5d107c3e9a412f6b8c0d1e23",
                    "author_id": "019a7b201f007a528b136c4d2e9f0a17",
                    "author_name": "builder",
                    "agent_name": "builder",
                    "title": "Shared doc",
                    "created_at": "2026-11-09T16:15:00Z",
                    "content_bytes": html.len(),
                    "content_sha256": html_sha,
                    "supersedes_id": null,
                    "superseded_by": null,
                    "origin": origin,
                    "html": html
                })
                .to_string(),
            )
            .into_bytes()
        };

        let mut replies = Vec::new();
        for origin in [&known_origin, &unknown_origin] {
            let mut m = manifest_json(html.as_bytes(), json!([]), json!([]), Value::Null);
            m["record"]["origin"] = origin.clone();
            replies.push(ok_json(&m.to_string()).into_bytes());
            replies.push(legacy_reply(origin));
        }
        let server = serve_bytes(listener, replies);

        for expected_unknown in [false, true] {
            let read = content::read_knowing(
                &conn,
                &Request::Document(44),
                None,
                Some(staging.path()),
                &|| true,
            );
            let content::Data::Document(rev) = read.result.unwrap() else {
                panic!("expected legacy fallback document");
            };
            let DocumentBody::Memory(body) = &rev.html else {
                panic!("expected in-memory document body");
            };
            assert_eq!(body.as_str(), html);
            assert_eq!(
                matches!(rev.metadata.origin, Some(Origin::Unknown)),
                expected_unknown
            );
        }

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests[0].starts_with("GET /api/documents/44/manifest?limit=200 HTTP/1.1\r\n"));
        assert!(requests[1].starts_with("GET /api/documents/44 HTTP/1.1\r\n"));
        assert!(requests[2].starts_with("GET /api/documents/44/manifest?limit=200 HTTP/1.1\r\n"));
        assert!(requests[3].starts_with("GET /api/documents/44 HTTP/1.1\r\n"));
    }

    #[test]
    fn peer_share_fallback_rejects_reply_without_origin() {
        let (_dir, conn, listener) = crate::transport::tests::served_connection();
        let staging = tempfile::tempdir().unwrap();
        let html = "<p>hello</p>";
        let html_sha = sha256_hex(html.as_bytes());
        let known_origin = json!({
            "kind": "share",
            "connection": {"peer_id": "peer-1", "generation": "1"},
            "share_id": "share-1",
            "peer_name": "Peer"
        });

        let mut manifest = manifest_json(html.as_bytes(), json!([]), json!([]), Value::Null);
        manifest["record"]["origin"] = known_origin;
        let legacy_reply = |include_null_origin: bool| {
            let mut body = json!({
                "id": 44,
                "document_id": "019a7b2c5d107c3e9a412f6b8c0d1e23",
                "author_id": "019a7b201f007a528b136c4d2e9f0a17",
                "author_name": "builder",
                "agent_name": "builder",
                "title": "Shared doc",
                "created_at": "2026-11-09T16:15:00Z",
                "content_bytes": html.len(),
                "content_sha256": html_sha,
                "supersedes_id": null,
                "superseded_by": null,
                "html": html
            });
            if include_null_origin {
                body["origin"] = Value::Null;
            }
            ok_json(&body.to_string()).into_bytes()
        };

        let mut replies = Vec::new();
        for include_null_origin in [true, false] {
            replies.push(ok_json(&manifest.to_string()).into_bytes());
            replies.push(legacy_reply(include_null_origin));
        }
        let server = serve_bytes(listener, replies);

        for _ in 0..2 {
            let read = content::read_knowing(
                &conn,
                &Request::Document(44),
                None,
                Some(staging.path()),
                &|| true,
            );
            assert_eq!(read.result, Err(content::Error::Content(UNREADABLE)));
        }

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests[0].starts_with("GET /api/documents/44/manifest?limit=200 HTTP/1.1\r\n"));
        assert!(requests[1].starts_with("GET /api/documents/44 HTTP/1.1\r\n"));
        assert!(requests[2].starts_with("GET /api/documents/44/manifest?limit=200 HTTP/1.1\r\n"));
        assert!(requests[3].starts_with("GET /api/documents/44 HTTP/1.1\r\n"));
    }

    #[test]
    fn cancelling_mid_body_closes_socket_and_leaves_no_temp_file() {
        let (_dir, conn, listener) = crate::transport::tests::served_connection();
        let staging = tempfile::tempdir().unwrap();
        let html_len = 1024u64;
        let html_sha = "a".repeat(64);
        let mut manifest = manifest_json(b"", json!([]), json!([]), Value::Null);
        manifest["record"]["content_bytes"] = json!(html_len);
        manifest["record"]["content_sha256"] = json!(html_sha);

        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (closed_tx, closed_rx) = mpsc::channel::<bool>();
        let server = thread::spawn(move || {
            let mut s1 = unix_http::accept(&listener, Duration::from_secs(5), "manifest").unwrap();
            let _ = unix_http::read_headers(&mut s1).unwrap();
            s1.write_all(ok_json(&manifest.to_string()).as_bytes())
                .unwrap();
            s1.flush().unwrap();

            let mut s2 = unix_http::accept(&listener, Duration::from_secs(5), "html").unwrap();
            let _ = unix_http::read_headers(&mut s2).unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Encoding: identity\r\nContent-Length: {html_len}\r\nETag: \"{html_sha}\"\r\nConnection: close\r\n\r\n<p>part"
            );
            s2.write_all(head.as_bytes()).unwrap();
            s2.flush().unwrap();
            let _ = started_tx.send(());
            // Keep writing until the peer closes the socket.
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut peer_closed = false;
            while std::time::Instant::now() < deadline {
                if s2.write_all(b"x").is_err() {
                    peer_closed = true;
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            let _ = closed_tx.send(peer_closed);
        });

        let live = Arc::new(AtomicBool::new(true));
        let stop = Arc::clone(&live);
        let killer = thread::spawn(move || {
            started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            stop.store(false, Ordering::Release);
        });

        let read = content::read_knowing(
            &conn,
            &Request::Document(44),
            None,
            Some(staging.path()),
            &|| live.load(Ordering::Acquire),
        );
        assert_eq!(read.result, Err(content::Error::Cancelled));
        assert!(closed_rx.recv_timeout(Duration::from_secs(5)).unwrap());
        assert_eq!(std::fs::read_dir(staging.path()).unwrap().count(), 0);

        killer.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn joined_core_without_document_streams_capability_still_opens_streamed_document() {
        let (_dir, conn, listener) = crate::transport::tests::served_connection_with(
            false,
            Some(&["terminal_registration_v1", "home_moves_v1"]),
        );
        let staging = tempfile::tempdir().unwrap();
        let html = b"<p>forwarded from home</p>";
        let html_sha = sha256_hex(html);
        let manifest = manifest_json(html, json!([]), json!([]), Value::Null);
        let server = serve_bytes(
            listener,
            vec![
                ok_json(&manifest.to_string()).into_bytes(),
                ok_raw(html, &html_sha),
            ],
        );

        let read = content::read_knowing(
            &conn,
            &Request::Document(44),
            None,
            Some(staging.path()),
            &|| true,
        );
        let content::Data::Document(rev) = read.result.unwrap() else {
            panic!("expected streamed document");
        };
        let DocumentBody::Staged(staged) = &rev.html else {
            panic!("expected staged body");
        };
        assert_eq!(
            staged.read_html_string().unwrap(),
            std::str::from_utf8(html).unwrap()
        );
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].starts_with("GET /api/documents/44/manifest?limit=200 HTTP/1.1\r\n"));
        assert!(requests[1].starts_with("GET /api/documents/44/html HTTP/1.1\r\n"));
    }

    #[test]
    fn decode_manifest_page_defaults_omitted_assets_count_and_bytes_to_zero() {
        let mut manifest = manifest_json(b"<p>hello</p>", json!([]), json!([]), Value::Null);
        let record = manifest["record"].as_object_mut().unwrap();
        record.remove("assets_count");
        record.remove("assets_bytes");
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let page = decode_manifest_page(&bytes)
            .expect("manifest omitting assets_count and assets_bytes should default both to 0");
        assert_eq!(page.record.assets_count, 0);
        assert_eq!(page.record.assets_bytes, 0);
    }
}
