//! Plays a video whose bytes arrive in ranges, as frames for the app to draw.

use std::ops::Range;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod mac;

/// Where a video's bytes come from. Every read is on a thread of its own, so
/// it may block.
pub trait Bytes: Send + Sync {
    /// The file's length.
    fn size(&self) -> u64;
    /// The file's type: `video/mp4` or `video/webm`.
    fn media_type(&self) -> &str;
    /// Pass the bytes of `range` to `piece` in order. It ends early once
    /// `piece` answers `false` or [`Self::cancel`] names `id`.
    fn read(
        &self,
        id: u64,
        range: Range<u64>,
        piece: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<(), String>;
    /// End the read `id`, also while it waits for bytes.
    fn cancel(&self, id: u64);
}

#[doc(hidden)]
pub mod trial;
