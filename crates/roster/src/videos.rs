//! Videos agents made, read through Agent Interface Core's authenticated
//! local API: their metadata a page at a time, who made them, and each
//! one's still.
//!
//! Core orders and filters; the app never holds them all to do so itself. A
//! page follows the one before it only through [`Page::next_before_id`],
//! under the same [`Query`]. Reads run on I/O workers, never the UI thread,
//! and stop at once when cancelled.

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    StreamCancel, media,
    profiles::Connection,
    transport::local::{STALL_TIMEOUT, TransferError, TransferMethod},
    views::encode,
};

mod fake;
#[cfg(test)]
mod tests;
pub use fake::Fake;

/// The most videos one page holds.
pub const PAGE_LIMIT: usize = 200;
/// The most characters a search holds.
pub const SEARCH_LIMIT: usize = 200;
/// The largest still Core stores.
const STILL_LIMIT: usize = 10 * 1024 * 1024;
/// Far above a full page of the longest titles.
const METADATA_LIMIT: usize = 4 * 1024 * 1024;

/// The picture that stands for one version of a video.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Still {
    /// Its type, such as `image/jpeg`.
    pub media_type: String,
    /// Its length in bytes.
    pub bytes: u64,
    /// Its digest: a still with the same one is the same picture.
    pub sha256: String,
}

/// One version of a video.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// This version, numbered over all videos.
    pub id: u64,
    /// The video, the same through all its versions.
    pub video_id: String,
    /// Which version of the video this is, from 1.
    pub number: u64,
    /// Stable identity of the agent that made it.
    pub author_id: String,
    /// That agent's name when it published this.
    pub author_name: String,
    /// Its name now; absent once it is no longer registered.
    pub agent_name: Option<String>,
    /// Human-readable title.
    pub title: String,
    /// When this version was published.
    pub created_at: String,
    /// Length in milliseconds.
    pub duration_ms: u64,
    /// Width of the picture as shown, in pixels.
    pub width: u32,
    /// Height of the picture as shown, in pixels.
    pub height: u32,
    /// The file's type: `video/mp4` or `video/webm`.
    pub media_type: String,
    /// The file's length in bytes.
    pub bytes: u64,
    /// The file's digest.
    pub sha256: String,
    /// Its still; none when it was published without one.
    pub still: Option<Still>,
    /// The version this one corrects.
    pub supersedes_id: Option<u64>,
    /// The version that corrects this one.
    pub superseded_by: Option<u64>,
}

impl Record {
    /// The name its author goes by: the one it has now, else the one it had.
    pub fn author(&self) -> &str {
        self.agent_name.as_deref().unwrap_or(&self.author_name)
    }

    pub(crate) fn valid(&self) -> bool {
        self.id > 0
            && self.id <= i64::MAX as u64
            && crate::is_uuid(&self.video_id)
            && !self.author_id.is_empty()
            && self.duration_ms > 0
            && self.width > 0
            && self.height > 0
            && crate::is_lower_hex(&self.sha256, 64)
            && self
                .still
                .as_ref()
                .is_none_or(|still| crate::is_lower_hex(&still.sha256, 64))
    }
}

/// One page of videos, or of one video's versions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    /// At most the requested number.
    pub items: Vec<Record>,
    /// Whether another page follows.
    pub has_more: bool,
    /// What the next page starts after, while one follows.
    pub next_before_id: Option<u64>,
}

impl Page {
    /// Where the next page starts; none at the end. Never told by comparing
    /// numbers: oldest first or by title, they do not fall.
    pub fn next(&self) -> Option<u64> {
        self.next_before_id.filter(|_| self.has_more)
    }
}

/// An agent that made videos.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Author {
    /// Stable identity.
    pub author_id: String,
    /// Its name when it last published one.
    pub author_name: String,
    /// Its name now; absent once it is no longer registered.
    pub agent_name: Option<String>,
    /// How many videos are its own, by the author of each one's latest version.
    pub videos: u64,
    /// When it last published one.
    pub latest_at: String,
}

/// Everyone who made videos, the latest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Authors {
    /// Each author once.
    pub items: Vec<Author>,
    /// How many videos there are over all.
    pub total: u64,
}

/// The order videos come in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    /// By when the latest version was published, the newest first.
    #[default]
    Newest,
    /// The same, the oldest first.
    Oldest,
    /// By title.
    Title,
}

/// Which videos to list, and in which order. Every page of a list is read
/// with the same one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// One author's only.
    pub author_id: Option<String>,
    /// Those with each of these words somewhere in the title.
    pub search: String,
    /// Published at or after this moment, in RFC 3339.
    pub from: Option<String>,
    /// Published before this moment, in RFC 3339.
    pub until: Option<String>,
    /// The order.
    pub order: Order,
}

impl Query {
    fn path(&self, before: Option<u64>, limit: usize) -> Result<String, Error> {
        let search = self.search.trim();
        if !(1..=PAGE_LIMIT).contains(&limit) || search.chars().count() > SEARCH_LIMIT {
            return Err(Error::Invalid);
        }
        let mut path = format!("/api/videos?limit={limit}");
        let order = match self.order {
            Order::Newest => None,
            Order::Oldest => Some("oldest"),
            Order::Title => Some("title"),
        };
        for (name, value) in [
            ("author_id", self.author_id.as_deref()),
            ("q", (!search.is_empty()).then_some(search)),
            ("from", self.from.as_deref()),
            ("until", self.until.as_deref()),
            ("order", order),
        ] {
            if let Some(value) = value {
                path.push_str(&format!("&{name}={}", encode(value)));
            }
        }
        if let Some(before) = before {
            path.push_str(&format!("&before_id={before}"));
        }
        Ok(path)
    }
}

/// Why a read did not complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The request is not one Core takes; nothing was sent.
    Invalid,
    /// There is no such video, version or still, or this Core has no videos.
    Missing,
    /// The caller cancelled the read.
    Cancelled,
    /// Core could not be reached or did not finish its answer.
    Unavailable,
    /// The original profile binding was refused.
    BindingRefused,
    /// The profile's home moves or has moved
    /// ([`crate::profiles::Error::home_is_away`]).
    HomeAway(crate::profiles::Error),
    /// The answer broke the contract.
    Unreadable,
    /// Another refusal, with its status.
    Refused(u16),
}

/// Where videos are read from: a [`Client`], or a [`Fake`] in a benchmark.
pub trait Source: Send + Sync {
    /// The page of `query` after `before`, from its start without one, of at
    /// most `limit` videos.
    fn list(
        &self,
        query: &Query,
        before: Option<u64>,
        limit: usize,
        cancel: &StreamCancel,
    ) -> Result<Page, Error>;
    /// Who made videos.
    fn authors(&self, cancel: &StreamCancel) -> Result<Authors, Error>;
    /// The encoded still of the version `record`.
    fn still(&self, record: &Record, cancel: &StreamCancel) -> Result<Vec<u8>, Error>;
    /// The newest version of `video_id`, with its still if that could be read
    /// too; both reads stop once `live` says no.
    fn newest(&self, _: &str, _: &dyn Fn() -> bool) -> Result<(Record, Option<Vec<u8>>), Error> {
        Err(Error::Missing)
    }
    /// The version `revision_id` of `video_id`, or without one its latest.
    fn version(&self, _: &str, _: Option<u64>, _: &StreamCancel) -> Result<Record, Error> {
        Err(Error::Missing)
    }
    /// The versions of `video_id`, the newest first: the page after `before`.
    fn versions(&self, _: &str, _: Option<u64>, _: &StreamCancel) -> Result<Page, Error> {
        Err(Error::Missing)
    }
    /// The file of the version `record`, to be read by ranges. A source of
    /// invented videos has none.
    fn file(&self, _: &Record, _: &StreamCancel) -> Result<media::Blocks, media::Error> {
        Err(media::Error::Missing)
    }
}

/// A connection bound to the profile whose videos are shown.
#[derive(Clone)]
pub struct Client {
    connection: Connection,
}

impl Client {
    /// Keep a verified connection for every read.
    pub fn bound(connection: Connection) -> Self {
        Self { connection }
    }

    /// The latest version of `video_id`.
    pub fn video(
        &self,
        video_id: &str,
        cancel: &StreamCancel,
        live: &dyn Fn() -> bool,
    ) -> Result<Record, Error> {
        let record: Record = self.read(&video_path(video_id)?, cancel, live)?;
        if !record.valid() || record.video_id != video_id {
            return Err(Error::Unreadable);
        }
        Ok(record)
    }

    /// The versions of `video_id`, the newest first.
    pub fn revisions(
        &self,
        video_id: &str,
        before: Option<u64>,
        cancel: &StreamCancel,
    ) -> Result<Page, Error> {
        let mut path = format!("{}/revisions?limit={PAGE_LIMIT}", video_path(video_id)?);
        if let Some(before) = before {
            path.push_str(&format!("&before_id={before}"));
        }
        let page = checked(self.read(&path, cancel, &|| true)?, before, PAGE_LIMIT)?;
        if page.items.iter().any(|record| record.video_id != video_id) {
            return Err(Error::Unreadable);
        }
        Ok(page)
    }

    fn picture(
        &self,
        record: &Record,
        cancel: &StreamCancel,
        live: &dyn Fn() -> bool,
    ) -> Result<Vec<u8>, Error> {
        let still = record.still.as_ref().ok_or(Error::Missing)?;
        let path = format!(
            "{}/revisions/{}/still",
            video_path(&record.video_id)?,
            record.id
        );
        let etag = media::strong_etag(&still.sha256);
        self.body(&path, STILL_LIMIT, Some(&etag), cancel, live)
    }

    fn read<T: DeserializeOwned>(
        &self,
        path: &str,
        cancel: &StreamCancel,
        live: &dyn Fn() -> bool,
    ) -> Result<T, Error> {
        let body = self.body(path, METADATA_LIMIT, None, cancel, live)?;
        serde_json::from_slice(&body).map_err(|_| Error::Unreadable)
    }

    /// The whole answer at `path`, up to `limit` bytes, while `live`; with
    /// `etag`, only of the bytes it names.
    fn body(
        &self,
        path: &str,
        limit: usize,
        etag: Option<&str>,
        cancel: &StreamCancel,
        live: &dyn Fn() -> bool,
    ) -> Result<Vec<u8>, Error> {
        let mut body = Vec::new();
        let condition = etag.map(|etag| ("If-Match", etag));
        self.connection
            .transfer(
                TransferMethod::Get,
                path,
                condition.as_slice(),
                STALL_TIMEOUT,
                Some(cancel),
                live,
                &mut |head| {
                    let same = etag.is_none_or(|etag| head.etag.as_deref() == Some(etag));
                    let fits = head.content_length.is_none_or(|n| n <= limit as u64);
                    if head.status == 200 && same && fits {
                        Ok(())
                    } else {
                        Err(Error::Unreadable)
                    }
                },
                &mut |chunk| {
                    if body.len() + chunk.len() > limit {
                        return Err(Error::Unreadable);
                    }
                    body.extend_from_slice(chunk);
                    Ok(())
                },
            )
            .map_err(|error| match error {
                TransferError::Cancelled => Error::Cancelled,
                TransferError::Unavailable | TransferError::Stalled | TransferError::Incomplete => {
                    Error::Unavailable
                }
                TransferError::Invalid => Error::Unreadable,
                TransferError::Callback(error) => error,
                TransferError::Http { head, body } => {
                    match crate::profiles::binding_refusal_for(head.status, &body) {
                        Some(error) if error.home_is_away() => Error::HomeAway(error),
                        Some(_) => Error::BindingRefused,
                        None if head.status == 404 => Error::Missing,
                        None => Error::Refused(head.status),
                    }
                }
            })?;
        Ok(body)
    }
}

impl Source for Client {
    fn list(
        &self,
        query: &Query,
        before: Option<u64>,
        limit: usize,
        cancel: &StreamCancel,
    ) -> Result<Page, Error> {
        checked(
            self.read(&query.path(before, limit)?, cancel, &|| true)?,
            before,
            limit,
        )
    }

    fn authors(&self, cancel: &StreamCancel) -> Result<Authors, Error> {
        self.read("/api/videos/authors", cancel, &|| true)
    }

    fn still(&self, record: &Record, cancel: &StreamCancel) -> Result<Vec<u8>, Error> {
        self.picture(record, cancel, &|| true)
    }

    fn newest(
        &self,
        video_id: &str,
        live: &dyn Fn() -> bool,
    ) -> Result<(Record, Option<Vec<u8>>), Error> {
        let cancel = StreamCancel::new();
        let record = self.video(video_id, &cancel, live)?;
        let still = self.picture(&record, &cancel, live).ok();
        Ok((record, still))
    }

    fn version(
        &self,
        video_id: &str,
        revision_id: Option<u64>,
        cancel: &StreamCancel,
    ) -> Result<Record, Error> {
        let Some(id) = revision_id else {
            return self.video(video_id, cancel, &|| true);
        };
        if !(1..i64::MAX as u64).contains(&id) {
            return Err(Error::Invalid);
        }
        // Core has no read of one version. It is the first of the video's
        // that come before the next number, if it is there at all.
        let next = id + 1;
        let path = format!(
            "{}/revisions?limit=1&before_id={next}",
            video_path(video_id)?
        );
        let page = checked(self.read(&path, cancel, &|| true)?, Some(next), 1)?;
        let first = page.items.into_iter().next();
        first
            .filter(|record| record.id == id && record.video_id == video_id)
            .ok_or(Error::Missing)
    }

    fn versions(
        &self,
        video_id: &str,
        before: Option<u64>,
        cancel: &StreamCancel,
    ) -> Result<Page, Error> {
        self.revisions(video_id, before, cancel)
    }

    fn file(&self, record: &Record, cancel: &StreamCancel) -> Result<media::Blocks, media::Error> {
        media::Media::open_video(&self.connection, record, cancel).map(media::Blocks::new)
    }
}

/// A video's path, or a refusal when `video_id` is not an identity: it never
/// leads anywhere else.
fn video_path(video_id: &str) -> Result<String, Error> {
    if crate::is_uuid(video_id) {
        Ok(format!("/api/videos/{video_id}"))
    } else {
        Err(Error::Invalid)
    }
}

/// The `page` after `before` when each record is sound and no more came than
/// was asked for. One that says another follows holds something and says
/// where to go on, further than it was asked from: else a list would ask for
/// the same without end.
fn checked(page: Page, before: Option<u64>, limit: usize) -> Result<Page, Error> {
    let sound = page.items.len() <= limit
        && page.items.iter().all(Record::valid)
        && (!page.has_more
            || !page.items.is_empty()
                && page.next_before_id.is_some()
                && page.next_before_id != before);
    if sound {
        Ok(page)
    } else {
        Err(Error::Unreadable)
    }
}
