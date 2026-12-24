//! The text of one file of a person's checkout, for the app's code view.
//!
//! Nothing here knows how it is drawn. This crate depends on no other project
//! crate but `native-fs`, on a Mac, for the access lists of the files it writes
//! (`ARCHITECTURE.md`).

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
pub mod unsaved;
pub mod walk;
pub mod wraps;
pub mod write;

#[cfg(test)]
mod marked;
