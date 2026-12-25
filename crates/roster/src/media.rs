//! Authenticated ranged reader for linked Document media objects and for the
//! files of videos.
//!
//! Provides a small transport-independent boundary (`Media::open`,
//! `Media::open_video`, `Media::read`, `StreamCancel`) over the local profile
//! socket with 64-bit byte ranges, strict `If-Match` / `ETag` /
//! `Content-Range` / `Content-Length` validation, independent per-read
//! cancellation, and typed refusal classification. [`Blocks`] answers a
//! player's many small ranges out of few such reads.

use std::{ops::Range, time::Duration};

use crate::{
    StreamCancel,
    profiles::Connection,
    transport::local::{self, TransferError, TransferHead, TransferMethod},
    videos,
};

mod blocks;
pub use blocks::Blocks;

/// One linked media or asset entry from a Document revision's manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Descriptor {
    /// Opaque Core media identifier (lowercase UUID).
    pub media_id: String,
    /// Authored file name, for display and lookup only (never sent as a path).
    pub name: String,
    /// Declared MIME type from the manifest.
    pub mime: String,
    /// Exact byte length of this immutable version.
    pub size_bytes: u64,
    /// Bare 64-character lowercase hexadecimal SHA-256 version tag.
    pub version: String,
    /// Reported availability token from the manifest.
    pub availability: String,
}

/// Failure opening or reading a media object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The media object or revision was not found (HTTP 404).
    Missing,
    /// The machine holding this media object is offline (HTTP 503 with reason `offline`).
    Offline,
    /// The media object no longer matches the expected version (HTTP 412, or 409 with reason `changed`).
    Changed,
    /// Access to this media object was revoked (HTTP 403 with reason `revoked`).
    Revoked,
    /// The media object cannot be served by this transport (HTTP 422 with reason `unsupported`).
    Unsupported,
    /// The requested byte range is empty or lies outside the object's size
    /// (checked locally or confirmed by HTTP 416 with matching `bytes */SIZE`).
    Unsatisfiable,
    /// The caller cancelled the open or range read.
    Cancelled,
    /// No byte arrived within the stall guard window.
    Stalled,
    /// The response body ended before delivering the expected byte count.
    Incomplete,
    /// The response broke the media wire contract (bad status, headers, ETag,
    /// `Content-Range`, `Content-Length`, encoding, redirect, or invalid descriptor).
    Invalid,
    /// Another HTTP refusal without a recognized media reason, carrying its status.
    Refused(u16),
    /// The local profile connection failed or its binding was refused.
    Connection(crate::profiles::Error),
}

/// An opened, version-pinned handle to a Document revision's media object or
/// to one version of a video.
///
/// Each [`Self::read`] runs on its own local socket connection so cancelling
/// one read closes its connection without disturbing any concurrent read.
#[derive(Clone)]
pub struct Media {
    connection: Connection,
    path: String,
    size: u64,
    etag: String,
    stall_timeout: Duration,
}

/// Wire path for a Document revision's media or asset object.
pub(crate) fn media_path(revision_id: u64, media_id: &str) -> String {
    format!("/api/documents/{revision_id}/media/{media_id}")
}

/// Strong quoted ETag for a bare 64-character lowercase hexadecimal version.
pub(crate) fn strong_etag(version: &str) -> String {
    format!("\"{version}\"")
}

/// Parse `detail.reason` from a Core JSON error body when it is a JSON string.
pub(crate) fn error_reason(body: &[u8]) -> Option<String> {
    if body.is_empty()
        || body.trim_ascii_start().first() != Some(&b'{')
        || !crate::within_depth(body)
    {
        return None;
    }
    #[derive(serde::Deserialize)]
    struct Detail {
        #[serde(default)]
        reason: Option<String>,
    }
    serde_json::from_slice::<crate::DetailBody<Detail>>(body)
        .ok()
        .and_then(|envelope| envelope.detail.reason)
}

fn valid_revision_id(id: u64) -> bool {
    id > 0 && id <= i64::MAX as u64
}

fn valid_descriptor(revision_id: u64, descriptor: &Descriptor) -> bool {
    valid_revision_id(revision_id)
        && crate::is_uuid(&descriptor.media_id)
        && crate::is_lower_hex(&descriptor.version, 64)
}

fn named_reason_for_status(status: u16, reason: Option<&str>) -> Option<Error> {
    match (status, reason) {
        (404, Some("missing")) => Some(Error::Missing),
        (409 | 412, Some("changed")) => Some(Error::Changed),
        (403, Some("revoked")) => Some(Error::Revoked),
        (422, Some("unsupported")) => Some(Error::Unsupported),
        (503, Some("offline")) => Some(Error::Offline),
        _ => None,
    }
}

fn is_matching_unsatisfiable_range(content_range: Option<&str>, expected_size: u64) -> bool {
    content_range.is_some_and(|raw| raw.trim() == format!("bytes */{expected_size}"))
}

fn classify_http_error(head: &TransferHead, body: &[u8], expected_size: u64) -> Error {
    // A profile binding refusal is also HTTP 409; check it before media reasons.
    if let Some(binding) = crate::profiles::binding_refusal_for(head.status, body) {
        return Error::Connection(binding);
    }
    let reason = error_reason(body);
    if let Some(named) = named_reason_for_status(head.status, reason.as_deref()) {
        return named;
    }
    match head.status {
        // Without a reason (always on HEAD), claim only what HTTP itself defines.
        404 if reason.is_none() => Error::Missing,
        412 if reason.is_none() => Error::Changed,
        416 => {
            if is_matching_unsatisfiable_range(head.content_range.as_deref(), expected_size) {
                Error::Unsatisfiable
            } else {
                Error::Invalid
            }
        }
        status => Error::Refused(status),
    }
}

fn map_transfer_error(error: TransferError<Error>, expected_size: u64) -> Error {
    match error {
        TransferError::Unavailable => Error::Connection(crate::profiles::Error::Unavailable),
        TransferError::Cancelled => Error::Cancelled,
        TransferError::Stalled => Error::Stalled,
        TransferError::Incomplete => Error::Incomplete,
        TransferError::Invalid => Error::Invalid,
        TransferError::Http { head, body } => classify_http_error(&head, &body, expected_size),
        TransferError::Callback(err) => err,
    }
}

/// After `HEAD` is refused with 403, 409, 422, or 503 (which carry no body on
/// `HEAD`), send one `GET` with `Range: bytes=0-0` and the same `If-Match` to
/// learn the structured reason. Only a reply with the same status and a
/// matching reason (or binding refusal on 409) upgrades the result; anything
/// else returns `Refused(head_status)`, while a cancel still returns `Cancelled`.
fn probe_head_refusal(
    connection: &Connection,
    path: &str,
    etag: &str,
    head_status: u16,
    cancel: &StreamCancel,
    live: &dyn Fn() -> bool,
    stall_timeout: Duration,
) -> Error {
    let headers = [("If-Match", etag), ("Range", "bytes=0-0")];
    let result = connection.transfer(
        TransferMethod::Get,
        path,
        &headers,
        stall_timeout,
        Some(cancel),
        live,
        // Never report the object as open from this probe, and never read a
        // stray success body.
        &mut |_| Err(Error::Refused(head_status)),
        &mut |_| Ok(()),
    );
    match result {
        Err(TransferError::Cancelled) => Error::Cancelled,
        Err(TransferError::Http { head, body }) if head.status == head_status => {
            if let Some(binding) = crate::profiles::binding_refusal_for(head.status, &body) {
                return Error::Connection(binding);
            }
            named_reason_for_status(head_status, error_reason(&body).as_deref())
                .unwrap_or(Error::Refused(head_status))
        }
        _ => Error::Refused(head_status),
    }
}

impl Media {
    /// Verify that `descriptor` on `revision_id` is reachable at its pinned
    /// version and supports byte ranges via `HEAD` with `If-Match`.
    pub fn open(
        connection: &Connection,
        revision_id: u64,
        descriptor: Descriptor,
        cancel: &StreamCancel,
    ) -> Result<Self, Error> {
        Self::open_with(
            connection,
            revision_id,
            descriptor,
            cancel,
            &|| true,
            local::STALL_TIMEOUT,
        )
    }

    fn open_with(
        connection: &Connection,
        revision_id: u64,
        descriptor: Descriptor,
        cancel: &StreamCancel,
        live: &dyn Fn() -> bool,
        stall_timeout: Duration,
    ) -> Result<Self, Error> {
        if !valid_descriptor(revision_id, &descriptor) {
            return Err(Error::Invalid);
        }
        Self::open_at(
            connection,
            media_path(revision_id, &descriptor.media_id),
            descriptor.size_bytes,
            strong_etag(&descriptor.version),
            cancel,
            live,
            stall_timeout,
        )
    }

    /// As [`Self::open`], for the file of the version of a video that
    /// `record` describes.
    pub fn open_video(
        connection: &Connection,
        record: &videos::Record,
        cancel: &StreamCancel,
    ) -> Result<Self, Error> {
        if !record.valid() || record.bytes == 0 {
            return Err(Error::Invalid);
        }
        Self::open_at(
            connection,
            format!(
                "/api/videos/{}/revisions/{}/file",
                record.video_id, record.id
            ),
            record.bytes,
            strong_etag(&record.sha256),
            cancel,
            &|| true,
            local::STALL_TIMEOUT,
        )
    }

    fn open_at(
        connection: &Connection,
        path: String,
        expected_size: u64,
        etag: String,
        cancel: &StreamCancel,
        live: &dyn Fn() -> bool,
        stall_timeout: Duration,
    ) -> Result<Self, Error> {
        let headers = [("If-Match", etag.as_str())];
        let result = connection.transfer(
            TransferMethod::Head,
            &path,
            &headers,
            stall_timeout,
            Some(cancel),
            live,
            &mut |head| {
                let accept_ranges_ok = head
                    .accept_ranges
                    .as_deref()
                    .is_some_and(|value| value.trim().eq_ignore_ascii_case("bytes"));
                let etag_ok = head.etag.as_deref().map(str::trim) == Some(etag.as_str());
                if head.status == 200
                    && head.content_length == Some(expected_size)
                    && etag_ok
                    && accept_ranges_ok
                {
                    Ok(())
                } else {
                    Err(Error::Invalid)
                }
            },
            &mut |_| Ok(()),
        );
        match result {
            Ok(()) => Ok(Self {
                connection: connection.clone(),
                path,
                size: expected_size,
                etag,
                stall_timeout,
            }),
            Err(TransferError::Http { head, .. })
                if matches!(head.status, 403 | 409 | 422 | 503) =>
            {
                Err(probe_head_refusal(
                    connection,
                    &path,
                    &etag,
                    head.status,
                    cancel,
                    live,
                    stall_timeout,
                ))
            }
            Err(error) => Err(map_transfer_error(error, expected_size)),
        }
    }

    /// The object's length in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Read the half-open byte range `range` (`start..end`), passing each
    /// arriving piece to `piece`. Returning `false` from `piece` or calling
    /// `cancel.stop()` aborts only this read and closes its connection.
    pub fn read(
        &self,
        range: Range<u64>,
        cancel: &StreamCancel,
        piece: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<(), Error> {
        let start = range.start;
        let end = range.end;
        let size = self.size;
        if start >= end || end > size {
            return Err(Error::Unsatisfiable);
        }
        let inclusive_end = end - 1;
        let expected_len = end - start;
        let range_header = format!("bytes={start}-{inclusive_end}");
        let expected_content_range = format!("bytes {start}-{inclusive_end}/{size}");
        let headers = [
            ("If-Match", self.etag.as_str()),
            ("Range", range_header.as_str()),
        ];

        let mut received: u64 = 0;
        let result = self.connection.transfer(
            TransferMethod::Get,
            &self.path,
            &headers,
            self.stall_timeout,
            Some(cancel),
            &|| true,
            &mut |head| {
                let content_range_ok = head.content_range.as_deref().map(str::trim)
                    == Some(expected_content_range.as_str());
                let etag_ok = head.etag.as_deref().map(str::trim) == Some(self.etag.as_str());
                let accept_ranges_ok = head
                    .accept_ranges
                    .as_deref()
                    .is_none_or(|value| value.trim().eq_ignore_ascii_case("bytes"));
                if head.status == 206
                    && head.content_length == Some(expected_len)
                    && content_range_ok
                    && etag_ok
                    && accept_ranges_ok
                {
                    Ok(())
                } else {
                    Err(Error::Invalid)
                }
            },
            &mut |chunk| {
                // Defense-in-depth: hyper caps HTTP/1.1 bodies at Content-Length,
                // so this cannot normally trigger over the wire.
                received = received.saturating_add(chunk.len() as u64);
                if received > expected_len {
                    return Err(Error::Invalid);
                }
                if !piece(chunk) {
                    return Err(Error::Cancelled);
                }
                Ok(())
            },
        );
        match result {
            Ok(()) if received < expected_len => Err(Error::Incomplete),
            Ok(()) => Ok(()),
            Err(error) => Err(map_transfer_error(error, size)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Write, os::unix::net::UnixListener, sync::mpsc, thread, time::Duration};

    use agent_interface_test_support::unix_http;

    use super::*;

    const MEDIA_ID: &str = "019a7b2d0a107c3e9a412f6b8c0d1f01";
    const VERSION: &str = "6b2e9f4a1c3d8e7b5a0f2c4d6e8a1b3c5d7e9f0a2b4c6d8e0f1a3b5c7d9e1f20";
    const TWENTY_GIB: u64 = 20 * 1024 * 1024 * 1024;
    const FOUR_GIB: u64 = 4 * 1024 * 1024 * 1024;

    fn descriptor(size_bytes: u64) -> Descriptor {
        Descriptor {
            media_id: MEDIA_ID.into(),
            name: "demo.mp4".into(),
            mime: "video/mp4".into(),
            size_bytes,
            version: VERSION.into(),
            availability: "available".into(),
        }
    }

    fn head_ok_reply(size_bytes: u64) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nETag: \"{VERSION}\"\r\nContent-Encoding: identity\r\nContent-Length: {size_bytes}\r\nConnection: close\r\n\r\n"
        )
    }

    fn partial_ok_reply(start: u64, end_inclusive: u64, total: u64, body: &str) -> String {
        format!(
            "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nETag: \"{VERSION}\"\r\nContent-Encoding: identity\r\nContent-Range: bytes {start}-{end_inclusive}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn json_error_reply(status: u16, body: &str) -> String {
        format!(
            "HTTP/1.1 {status} Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn serve_sequence(
        listener: UnixListener,
        replies: Vec<String>,
    ) -> thread::JoinHandle<Vec<String>> {
        thread::spawn(move || {
            let mut requests = Vec::new();
            for reply in replies {
                let mut stream =
                    unix_http::accept(&listener, Duration::from_secs(5), "media test").unwrap();
                let headers = unix_http::read_headers(&mut stream).unwrap();
                requests.push(headers.to_ascii_lowercase());
                let _ = stream.write_all(reply.as_bytes());
                let _ = stream.flush();
            }
            requests
        })
    }

    #[test]
    fn open_and_read_64bit_ranges_past_4gib_and_at_eof_and_local_unsatisfiable() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let replies = vec![
            head_ok_reply(TWENTY_GIB),
            partial_ok_reply(FOUR_GIB - 2, FOUR_GIB + 1, TWENTY_GIB, "abcd"),
            partial_ok_reply(TWENTY_GIB - 1, TWENTY_GIB - 1, TWENTY_GIB, "Z"),
        ];
        let server = serve_sequence(listener, replies);

        let cancel = StreamCancel::new();
        let media = Media::open(&connection, 44, descriptor(TWENTY_GIB), &cancel).unwrap();
        assert_eq!(media.size(), TWENTY_GIB);

        // Straddling the 4 GiB boundary (u32::MAX + 1).
        let mut crossed = Vec::new();
        media
            .read((FOUR_GIB - 2)..(FOUR_GIB + 2), &cancel, &mut |chunk| {
                crossed.extend_from_slice(chunk);
                true
            })
            .unwrap();
        assert_eq!(crossed, b"abcd");

        // Exact final byte of a 20 GiB object.
        let mut tail = Vec::new();
        media
            .read((TWENTY_GIB - 1)..TWENTY_GIB, &cancel, &mut |chunk| {
                tail.extend_from_slice(chunk);
                true
            })
            .unwrap();
        assert_eq!(tail, b"Z");

        // Local bounds checks refuse empty and past-EOF ranges without any request.
        for bad in [
            0..0,
            FOUR_GIB..FOUR_GIB,
            (TWENTY_GIB - 1)..(TWENTY_GIB + 1),
            TWENTY_GIB..(TWENTY_GIB + 1),
        ] {
            assert_eq!(
                media.read(bad.clone(), &cancel, &mut |_| true),
                Err(Error::Unsatisfiable),
                "range {bad:?}"
            );
        }

        // Invalid revision ID or descriptor fails locally without hitting the socket.
        assert_eq!(
            Media::open(&connection, 0, descriptor(10), &cancel).err(),
            Some(Error::Invalid)
        );
        let mut bad_id = descriptor(10);
        bad_id.media_id = "../escape".into();
        assert_eq!(
            Media::open(&connection, 44, bad_id, &cancel).err(),
            Some(Error::Invalid)
        );
        let mut bad_ver = descriptor(10);
        bad_ver.version = "ABCDEF".into();
        assert_eq!(
            Media::open(&connection, 44, bad_ver, &cancel).err(),
            Some(Error::Invalid)
        );

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests[0].starts_with(&format!("head /api/documents/44/media/{MEDIA_ID} ")));
        assert!(requests[0].contains(&format!("if-match: \"{VERSION}\"\r\n")));
        assert!(requests[1].starts_with(&format!("get /api/documents/44/media/{MEDIA_ID} ")));
        assert!(requests[1].contains(&format!(
            "range: bytes={}-{}\r\n",
            FOUR_GIB - 2,
            FOUR_GIB + 1
        )));
        assert!(requests[2].contains(&format!(
            "range: bytes={}-{}\r\n",
            TWENTY_GIB - 1,
            TWENTY_GIB - 1
        )));
    }

    #[test]
    fn a_videos_file_is_read_at_its_own_version_and_a_bad_record_asks_nothing() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let server = serve_sequence(
            listener,
            vec![head_ok_reply(9), partial_ok_reply(4, 6, 9, "abc")],
        );
        let record = videos::Record {
            id: 42,
            video_id: MEDIA_ID.into(),
            number: 2,
            author_id: MEDIA_ID.into(),
            author_name: "north".into(),
            agent_name: None,
            title: "Folding paper boats".into(),
            created_at: "2026-01-03T08:00:00Z".into(),
            duration_ms: 94_500,
            width: 1920,
            height: 1080,
            media_type: "video/mp4".into(),
            bytes: 9,
            sha256: VERSION.into(),
            still: None,
            supersedes_id: None,
            superseded_by: None,
        };
        let cancel = StreamCancel::new();
        // First, so that a request of theirs would take the replies.
        let bad: [fn(&mut videos::Record); 4] = [
            |record| record.id = 0,
            |record| record.video_id = "../escape".into(),
            |record| record.sha256 = "ABCDEF".into(),
            |record| record.bytes = 0,
        ];
        for spoil in bad {
            let mut record = record.clone();
            spoil(&mut record);
            assert_eq!(
                Media::open_video(&connection, &record, &cancel).err(),
                Some(Error::Invalid),
                "{record:?}"
            );
        }
        let media = Media::open_video(&connection, &record, &cancel).unwrap();
        assert_eq!(media.size(), 9);
        let mut got = Vec::new();
        media
            .read(4..7, &cancel, &mut |chunk| {
                got.extend_from_slice(chunk);
                true
            })
            .unwrap();
        assert_eq!(got, b"abc");
        let requests = server.join().unwrap();
        for (request, method) in requests.iter().zip(["head", "get"]) {
            assert!(request.starts_with(&format!(
                "{method} /api/videos/{MEDIA_ID}/revisions/42/file http/1.1\r\n"
            )));
            assert!(request.contains(&format!("if-match: \"{VERSION}\"\r\n")));
        }
        assert!(requests[1].contains("range: bytes=4-6\r\n"));
    }

    #[test]
    fn refusal_classification_matches_fixtures_statuses_and_binding_precedence() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let f_missing = include_str!("views/fixtures/error-document-media-missing.json");
        let f_offline = include_str!("views/fixtures/error-document-media-offline.json");
        let f_changed = include_str!("views/fixtures/error-document-media-changed.json");
        let f_revoked = include_str!("views/fixtures/error-document-media-revoked.json");
        let f_unsupported = include_str!("views/fixtures/error-document-media-unsupported.json");
        let body_416 = r#"{"detail":{"code":"invalid_request","message":"requested byte range is not satisfiable"}}"#;

        let cases: Vec<(String, Error)> = vec![
            (json_error_reply(404, f_missing), Error::Missing),
            (
                json_error_reply(
                    404,
                    r#"{"detail":{"code":"not_found","message":"unknown revision"}}"#,
                ),
                Error::Missing,
            ),
            (json_error_reply(503, f_offline), Error::Offline),
            (json_error_reply(409, f_changed), Error::Changed),
            (json_error_reply(412, f_changed), Error::Changed),
            (
                "HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .into(),
                Error::Changed,
            ),
            (json_error_reply(403, f_revoked), Error::Revoked),
            (json_error_reply(422, f_unsupported), Error::Unsupported),
            // Binding refusals (HTTP 409) take precedence over media reasons.
            (
                json_error_reply(409, r#"{"detail":{"code":"binding_required"}}"#),
                Error::Connection(crate::profiles::Error::BindingRequired),
            ),
            (
                json_error_reply(409, r#"{"detail":{"code":"binding_mismatch"}}"#),
                Error::Connection(crate::profiles::Error::BindingMismatch),
            ),
            // Bare 403/409/422/503 without reason stay Refused(status).
            (
                "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                Error::Refused(403),
            ),
            (
                "HTTP/1.1 409 Conflict\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                Error::Refused(409),
            ),
            (
                "HTTP/1.1 422 Unprocessable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .into(),
                Error::Refused(422),
            ),
            (
                "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                Error::Refused(503),
            ),
            // 400 and 422 are never treated as Changed even if reason says "changed".
            (json_error_reply(400, f_changed), Error::Refused(400)),
            (json_error_reply(422, f_changed), Error::Refused(422)),
            // 416 with exact bytes */SIZE -> Unsatisfiable; wrong SIZE, wildcard, or absent -> Invalid.
            (
                format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */100\r\nAccept-Ranges: bytes\r\nETag: \"{VERSION}\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_416}",
                    body_416.len()
                ),
                Error::Unsatisfiable,
            ),
            (
                format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */99\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_416}",
                    body_416.len()
                ),
                Error::Invalid,
            ),
            (
                format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */*\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_416}",
                    body_416.len()
                ),
                Error::Invalid,
            ),
            (
                format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_416}",
                    body_416.len()
                ),
                Error::Invalid,
            ),
        ];

        let mut replies = Vec::with_capacity(cases.len() + 1);
        replies.push(head_ok_reply(100));
        for (reply, _) in &cases {
            replies.push(reply.clone());
        }
        let server = serve_sequence(listener, replies);

        let cancel = StreamCancel::new();
        let media = Media::open(&connection, 44, descriptor(100), &cancel).unwrap();
        for (index, (_, expected)) in cases.iter().enumerate() {
            assert_eq!(
                media.read(0..10, &cancel, &mut |_| true),
                Err(*expected),
                "case {index}"
            );
        }
        server.join().unwrap();
    }

    #[test]
    fn open_head_refusals_probe_once_and_preserve_head_status_on_mismatch() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let f_offline = include_str!("views/fixtures/error-document-media-offline.json");
        let f_revoked = include_str!("views/fixtures/error-document-media-revoked.json");
        let f_changed = include_str!("views/fixtures/error-document-media-changed.json");
        let f_unsupported = include_str!("views/fixtures/error-document-media-unsupported.json");

        let bare = |status: u16| {
            format!("HTTP/1.1 {status} Refused\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        };

        let replies = vec![
            // 1. HEAD 404 -> Missing immediately (no probe GET).
            bare(404),
            // 2. HEAD 412 -> Changed immediately (no probe GET).
            bare(412),
            // 3. HEAD 503 + GET 503 offline -> Offline.
            bare(503),
            json_error_reply(503, f_offline),
            // 4. HEAD 403 + GET 403 revoked -> Revoked.
            bare(403),
            json_error_reply(403, f_revoked),
            // 5. HEAD 409 + GET 409 changed -> Changed.
            bare(409),
            json_error_reply(409, f_changed),
            // 6. HEAD 409 + GET 409 binding_required -> Connection(BindingRequired).
            bare(409),
            json_error_reply(409, r#"{"detail":{"code":"binding_required"}}"#),
            // 7. HEAD 422 + GET 422 unsupported -> Unsupported.
            bare(422),
            json_error_reply(422, f_unsupported),
            // 8. HEAD 503 + GET 206 -> Refused(503) (never opens, never repeats HEAD).
            bare(503),
            partial_ok_reply(0, 0, 100, "x"),
            // 9. HEAD 503 + GET 404 (different failure) -> Refused(503).
            bare(503),
            bare(404),
            // 10. HEAD 503 + bare GET 503 (no reason) -> Refused(503).
            bare(503),
            bare(503),
        ];

        let (probe_accepted_tx, probe_accepted_rx) = mpsc::channel::<()>();
        let (hold_tx, hold_rx) = mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let mut requests = Vec::new();
            for reply in replies {
                let mut stream =
                    unix_http::accept(&listener, Duration::from_secs(5), "open probe").unwrap();
                let headers = unix_http::read_headers(&mut stream).unwrap();
                requests.push(headers.to_ascii_lowercase());
                let _ = stream.write_all(reply.as_bytes());
                let _ = stream.flush();
            }
            // 11. HEAD 503 followed by a stalled GET cancelled by the caller.
            {
                let mut stream =
                    unix_http::accept(&listener, Duration::from_secs(5), "head before cancel")
                        .unwrap();
                let headers = unix_http::read_headers(&mut stream).unwrap();
                requests.push(headers.to_ascii_lowercase());
                let _ = stream.write_all(bare(503).as_bytes());
                let _ = stream.flush();
            }
            {
                let mut stream =
                    unix_http::accept(&listener, Duration::from_secs(5), "get to cancel").unwrap();
                let headers = unix_http::read_headers(&mut stream).unwrap();
                requests.push(headers.to_ascii_lowercase());
                let _ = probe_accepted_tx.send(());
                let _ = hold_rx.recv_timeout(Duration::from_secs(5));
            }
            requests
        });

        let cancel = StreamCancel::new();
        assert_eq!(
            Media::open(&connection, 44, descriptor(100), &cancel).err(),
            Some(Error::Missing)
        );
        assert_eq!(
            Media::open(&connection, 44, descriptor(100), &cancel).err(),
            Some(Error::Changed)
        );
        assert_eq!(
            Media::open(&connection, 44, descriptor(100), &cancel).err(),
            Some(Error::Offline)
        );
        assert_eq!(
            Media::open(&connection, 44, descriptor(100), &cancel).err(),
            Some(Error::Revoked)
        );
        assert_eq!(
            Media::open(&connection, 44, descriptor(100), &cancel).err(),
            Some(Error::Changed)
        );
        assert_eq!(
            Media::open(&connection, 44, descriptor(100), &cancel).err(),
            Some(Error::Connection(crate::profiles::Error::BindingRequired))
        );
        assert_eq!(
            Media::open(&connection, 44, descriptor(100), &cancel).err(),
            Some(Error::Unsupported)
        );
        assert_eq!(
            Media::open(&connection, 44, descriptor(100), &cancel).err(),
            Some(Error::Refused(503))
        );
        assert_eq!(
            Media::open(&connection, 44, descriptor(100), &cancel).err(),
            Some(Error::Refused(503))
        );
        assert_eq!(
            Media::open(&connection, 44, descriptor(100), &cancel).err(),
            Some(Error::Refused(503))
        );

        // Cancel during the probe GET returns Cancelled.
        let probe_cancel = StreamCancel::new();
        let stopper = probe_cancel.clone();
        let cancel_thread = thread::spawn(move || {
            probe_accepted_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            stopper.stop();
        });
        assert_eq!(
            Media::open(&connection, 44, descriptor(100), &probe_cancel).err(),
            Some(Error::Cancelled)
        );
        let _ = hold_tx.send(());
        cancel_thread.join().unwrap();

        let requests = server.join().unwrap();
        // Verify exact request count (2 direct HEADs + 9 HEAD+GET pairs = 20 requests).
        assert_eq!(requests.len(), 20);
        // Probe GETs carry Range: bytes=0-0 and the same If-Match.
        assert!(requests[3].starts_with(&format!("get /api/documents/44/media/{MEDIA_ID} ")));
        assert!(requests[3].contains("range: bytes=0-0\r\n"));
        assert!(requests[3].contains(&format!("if-match: \"{VERSION}\"\r\n")));
    }

    #[test]
    fn contract_violations_on_head_and_get_are_refused() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let replies = vec![
            // HEAD contract violations -> Invalid.
            format!(
                "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nETag: \"{VERSION}\"\r\nContent-Length: 10\r\nConnection: close\r\n\r\n"
            ),
            format!(
                "HTTP/1.1 200 OK\r\nAccept-Ranges: none\r\nETag: \"{VERSION}\"\r\nContent-Length: 10\r\nConnection: close\r\n\r\n"
            ),
            format!(
                "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nETag: W/\"{VERSION}\"\r\nContent-Length: 10\r\nConnection: close\r\n\r\n"
            ),
            format!(
                "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nETag: \"{VERSION}\"\r\nContent-Length: 11\r\nConnection: close\r\n\r\n"
            ),
            // Valid HEAD to open.
            head_ok_reply(10),
            // GET contract violations -> Invalid.
            // 1. 200 OK to a ranged GET.
            format!(
                "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nETag: \"{VERSION}\"\r\nContent-Range: bytes 0-3/10\r\nContent-Length: 4\r\nConnection: close\r\n\r\nabcd"
            ),
            // 2. Wrong Content-Range.
            partial_ok_reply(0, 4, 10, "abcd"),
            // 3. Content-Length mismatch (larger than requested 4 bytes).
            format!(
                "HTTP/1.1 206 Partial Content\r\nETag: \"{VERSION}\"\r\nContent-Range: bytes 0-3/10\r\nContent-Length: 5\r\nConnection: close\r\n\r\nabcde"
            ),
            // 4. Weak ETag.
            format!(
                "HTTP/1.1 206 Partial Content\r\nETag: W/\"{VERSION}\"\r\nContent-Range: bytes 0-3/10\r\nContent-Length: 4\r\nConnection: close\r\n\r\nabcd"
            ),
            // 5. Short body (peer closes after 2 of 4 bytes) -> Incomplete.
            format!(
                "HTTP/1.1 206 Partial Content\r\nETag: \"{VERSION}\"\r\nContent-Range: bytes 0-3/10\r\nContent-Length: 4\r\nConnection: close\r\n\r\nab"
            ),
        ];
        let server = serve_sequence(listener, replies);

        let cancel = StreamCancel::new();
        for case in 0..4 {
            assert_eq!(
                Media::open(&connection, 44, descriptor(10), &cancel).err(),
                Some(Error::Invalid),
                "head case {case}"
            );
        }

        let media = Media::open(&connection, 44, descriptor(10), &cancel).unwrap();
        for case in 0..4 {
            let mut saw_bytes = false;
            assert_eq!(
                media.read(0..4, &cancel, &mut |_| {
                    saw_bytes = true;
                    true
                }),
                Err(Error::Invalid),
                "get invalid case {case}"
            );
            assert!(
                !saw_bytes,
                "get invalid case {case} should refuse before body"
            );
        }
        assert_eq!(
            media.read(0..4, &cancel, &mut |_| true),
            Err(Error::Incomplete)
        );
        server.join().unwrap();
    }

    #[test]
    fn cancelling_one_read_closes_its_socket_without_disturbing_concurrent_read() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let (a_first_chunk_tx, a_first_chunk_rx) = mpsc::channel::<()>();
        let (b_release_tx, b_release_rx) = mpsc::channel::<()>();
        let (a_disconnected_tx, a_disconnected_rx) = mpsc::channel::<bool>();
        let (stall_release_tx, stall_release_rx) = mpsc::channel::<()>();

        let server = thread::spawn(move || {
            // 1. Open HEAD.
            let mut head =
                unix_http::accept(&listener, Duration::from_secs(5), "concurrent head").unwrap();
            let _ = unix_http::read_headers(&mut head).unwrap();
            head.write_all(head_ok_reply(100).as_bytes()).unwrap();
            head.flush().unwrap();
            drop(head);

            // 2. Accept two concurrent ranged GETs (read A: 0-9, read B: 20-23).
            let mut stream_one =
                unix_http::accept(&listener, Duration::from_secs(5), "read 1").unwrap();
            let headers_one = unix_http::read_headers(&mut stream_one)
                .unwrap()
                .to_ascii_lowercase();
            let mut stream_two =
                unix_http::accept(&listener, Duration::from_secs(5), "read 2").unwrap();
            let headers_two = unix_http::read_headers(&mut stream_two)
                .unwrap()
                .to_ascii_lowercase();

            let (mut stream_a, mut stream_b) = if headers_one.contains("range: bytes=0-9\r\n") {
                assert!(headers_two.contains("range: bytes=20-23\r\n"));
                (stream_one, stream_two)
            } else {
                assert!(headers_one.contains("range: bytes=20-23\r\n"));
                assert!(headers_two.contains("range: bytes=0-9\r\n"));
                (stream_two, stream_one)
            };

            // Send partial data to A so it blocks waiting for the remaining bytes.
            let head_a = format!(
                "HTTP/1.1 206 Partial Content\r\nETag: \"{VERSION}\"\r\nContent-Range: bytes 0-9/100\r\nContent-Length: 10\r\nConnection: close\r\n\r\n1234"
            );
            stream_a.write_all(head_a.as_bytes()).unwrap();
            stream_a.flush().unwrap();

            // Wait until A has been cancelled, then verify A's socket closed and finish B cleanly.
            b_release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut disconnected = false;
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if stream_a.write_all(b"5").is_err() {
                    disconnected = true;
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            let _ = a_disconnected_tx.send(disconnected);

            stream_b
                .write_all(partial_ok_reply(20, 23, 100, "WXYZ").as_bytes())
                .unwrap();
            stream_b.flush().unwrap();

            // 3. Stalled GET returns Error::Stalled.
            let mut stalled =
                unix_http::accept(&listener, Duration::from_secs(5), "stalled read").unwrap();
            let _ = unix_http::read_headers(&mut stalled).unwrap();
            let _ = stall_release_rx.recv_timeout(Duration::from_secs(5));
        });

        let open_cancel = StreamCancel::new();
        let media = Media::open_with(
            &connection,
            44,
            descriptor(100),
            &open_cancel,
            &|| true,
            Duration::from_secs(5),
        )
        .unwrap();

        let cancel_a = StreamCancel::new();
        let cancel_b = StreamCancel::new();
        let media_a = media.clone();
        let media_b = media.clone();
        let cancel_a_worker = cancel_a.clone();

        let thread_a = thread::spawn(move || {
            let mut got = Vec::new();
            let mut notified = false;
            let res = media_a.read(0..10, &cancel_a_worker, &mut |chunk| {
                got.extend_from_slice(chunk);
                if !notified && !got.is_empty() {
                    notified = true;
                    let _ = a_first_chunk_tx.send(());
                }
                true
            });
            (res, got)
        });

        let thread_b = thread::spawn(move || {
            let mut got = Vec::new();
            let res = media_b.read(20..24, &cancel_b, &mut |chunk| {
                got.extend_from_slice(chunk);
                true
            });
            (res, got)
        });

        a_first_chunk_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        cancel_a.stop();
        let (res_a, got_a) = thread_a.join().unwrap();
        assert_eq!(res_a, Err(Error::Cancelled));
        assert_eq!(got_a, b"1234");

        // Release B now that A is cancelled; verify A's socket really closed and B completes.
        let _ = b_release_tx.send(());
        assert!(
            a_disconnected_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap(),
            "cancelled read did not close peer socket"
        );
        let (res_b, got_b) = thread_b.join().unwrap();
        assert_eq!(res_b, Ok(()));
        assert_eq!(got_b, b"WXYZ");

        // Stall guard test on a short stall timeout.
        let mut short_stall = media;
        short_stall.stall_timeout = Duration::from_millis(80);
        assert_eq!(
            short_stall.read(0..4, &StreamCancel::new(), &mut |_| true),
            Err(Error::Stalled)
        );
        let _ = stall_release_tx.send(());

        server.join().unwrap();
    }
}
