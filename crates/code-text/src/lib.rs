//! The text of one file of a person's checkout, for the app's code view.
//!
//! Nothing here knows how it is drawn, and this crate depends on no other
//! project crate (`ARCHITECTURE.md`).

#![forbid(unsafe_code)]

pub mod colour;
pub mod coloured;
pub mod columns;
pub mod diff;
pub mod indent;
pub mod lines;
pub mod motion;
pub mod open;
pub mod pairs;
pub mod place;
pub mod reading;
pub mod rows;
pub mod stops;
pub mod syntax;
pub mod text;
pub mod typing;
pub mod undo;
pub mod walk;
pub mod wraps;

#[cfg(test)]
mod marked;
