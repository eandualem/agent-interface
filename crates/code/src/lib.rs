//! Local Git command execution, deadlines and cancellation, and repository
//! reads for Agent Interface.

#![forbid(unsafe_code)]

pub mod blob;
pub mod changes;
pub mod git;
pub mod known;
pub mod matcher;
pub mod place;
pub mod repository;
pub mod search;
pub mod tree;
pub mod turn;
pub mod until;
#[cfg(target_os = "linux")]
pub mod watch;

pub use until::Until;
