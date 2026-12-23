//! What the measured comparison of players needs and the app does not: clips
//! whose pictures say which frame they are, and a file read at a set speed.

mod file;
mod picture;

pub use file::{Read, SlowFile, Speed};
pub use picture::{Colour, Picture, RATE, RED, sound};
