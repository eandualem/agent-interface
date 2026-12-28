//! The bytes of a picture a decision shows: an image a Document's revision
//! keeps, or the still of a version of a Video.

use crate::{
    StreamCancel,
    media::{error_reason, media_path, strong_etag},
    profiles::{Connection, binding_refusal_for},
    transport::local::{STALL_TIMEOUT, TransferError, TransferMethod},
};

#[cfg(test)]
mod tests;

/// The largest picture read, in bytes.
pub const BYTES_LIMIT: u64 = 32 * 1024 * 1024;

/// Where a picture's bytes are. They never change: what is read once is
/// that picture for good.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// An image kept with a revision of a Document.
    Document {
        /// The revision.
        revision_id: u64,
        /// The image's ID there.
        media_id: String,
    },
    /// The still of a version of a Video.
    Still {
        /// The Video.
        video_id: String,
        /// The version, numbered over all Videos.
        revision_id: u64,
        /// The still's digest.
        sha256: String,
    },
}

/// Why a picture was not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    /// Its address holds it no longer, and will not again.
    Gone,
    /// It is larger than [`BYTES_LIMIT`].
    TooLarge,
    /// The caller cancelled the read.
    Cancelled,
    /// The profile's home is moving or has moved: it says nothing of the
    /// picture, which is read again once Core answers.
    HomeAway,
    /// Anything else, such as a machine that is offline: another try may
    /// read it.
    Failed,
}

/// The encoded picture at `source`, said to be `bytes` long. One too large
/// is refused before anything is sent. Runs on an I/O worker.
pub fn read(
    connection: &Connection,
    source: &Source,
    bytes: u64,
    cancel: &StreamCancel,
) -> Result<Vec<u8>, Unread> {
    if bytes > BYTES_LIMIT {
        return Err(Unread::TooLarge);
    }
    let (path, etag) = address(source).ok_or(Unread::Gone)?;
    let condition = etag.as_deref().map(|etag| ("If-Match", etag));
    let mut body = Vec::new();
    connection
        .transfer(
            TransferMethod::Get,
            &path,
            condition.as_slice(),
            STALL_TIMEOUT,
            Some(cancel),
            &|| true,
            &mut |head| {
                if head.content_length.is_some_and(|n| n > BYTES_LIMIT) {
                    Err(Unread::TooLarge)
                } else if head.status == 200 && (etag.is_none() || head.etag == etag) {
                    Ok(())
                } else {
                    Err(Unread::Failed)
                }
            },
            &mut |chunk| {
                if (body.len() + chunk.len()) as u64 > BYTES_LIMIT {
                    return Err(Unread::TooLarge);
                }
                body.extend_from_slice(chunk);
                Ok(())
            },
        )
        .map_err(|error| match error {
            TransferError::Callback(why) => why,
            TransferError::Cancelled => Unread::Cancelled,
            TransferError::Http { head, body } => refused(head.status, &body),
            TransferError::Unavailable
            | TransferError::Stalled
            | TransferError::Incomplete
            | TransferError::Invalid => Unread::Failed,
        })?;
    Ok(body)
}

/// The path of `source`, and the version to ask for where the path alone
/// does not name one. None for an ID that is none, which leads nowhere.
fn address(source: &Source) -> Option<(String, Option<String>)> {
    match source {
        Source::Document {
            revision_id,
            media_id,
        } => crate::is_uuid(media_id).then(|| (media_path(*revision_id, media_id), None)),
        Source::Still {
            video_id,
            revision_id,
            sha256,
        } => (crate::is_uuid(video_id) && crate::is_lower_hex(sha256, 64)).then(|| {
            (
                format!("/api/videos/{video_id}/revisions/{revision_id}/still"),
                Some(strong_etag(sha256)),
            )
        }),
    }
}

/// What a refusal with `status` means: gone when the picture is missing or
/// is another one now; anything else may pass. A refused profile binding
/// also answers 409, and says nothing about the picture.
fn refused(status: u16, body: &[u8]) -> Unread {
    let reason = error_reason(body);
    if let Some(error) = binding_refusal_for(status, body) {
        return if error.home_is_away() {
            Unread::HomeAway
        } else {
            Unread::Failed
        };
    }
    match (status, reason.as_deref()) {
        (404, None | Some("missing")) | (409, Some("changed")) | (412, _) => Unread::Gone,
        _ => Unread::Failed,
    }
}
