//! Explicitly started, read-only roster polling, independent of tmux discovery.

use agent_interface_roster::views;

mod bound;
pub(crate) use bound::{Listing, next_read_seq};
mod finished_runs;
pub use bound::{BoundRosterSource, BoundRosterUpdate};
pub(crate) mod content;
pub use content::{BoundContentSource, BoundContentUpdate};

/// The newest data for one Core view, or why there is none, with the
/// request it answers.
pub type ViewUpdate = (views::Request, Result<views::Data, &'static str>);
