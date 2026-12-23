//! What the measured comparison of players needs and the app does not: clips
//! whose pictures say which frame they are, and a file read at a set speed.

mod alone;
mod file;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod mac;
mod picture;
mod runs;
mod stage;
mod usage;

#[cfg(target_os = "linux")]
use linux as here;
#[cfg(target_os = "macos")]
use mac as here;

pub use file::{Read, SlowFile, Speed};
pub use picture::{Colour, Picture, RATE, RED, sound};
pub use stage::{Stage, Turned};
pub use usage::Usage;

/// Where the video lies in the trial's window: x, y, width and height in
/// points from the top left.
pub const PANE: (f64, f64, f64, f64) = (0.0, 40.0, 1280.0, 720.0);

/// What a picture in the window holds.
struct Told {
    /// The frame's number.
    number: u32,
    /// Its size, format and colours.
    told: String,
}
