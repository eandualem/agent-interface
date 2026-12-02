//! Optional integration data from the swarms list.

use crate::{lenient, lenient_object, lenient_string};
use serde::Deserialize;

/// A known stage and the details reported for it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Integration {
    /// The current integration stage.
    pub stage: Stage,
    /// RFC 3339 time when the stage began.
    #[serde(default, deserialize_with = "lenient")]
    pub since: Option<String>,
    /// Expected duration, when the stage has a limit.
    #[serde(default, deserialize_with = "lenient")]
    pub limit_seconds: Option<u64>,
    /// One-based place in the merge queue.
    #[serde(default, deserialize_with = "lenient")]
    pub queue_position: Option<u64>,
    /// Current work under the merge lock.
    #[serde(default, deserialize_with = "lenient")]
    pub step: Option<MergeStep>,
    /// Reason and detail for a stalled swarm.
    #[serde(default, deserialize_with = "lenient_object")]
    pub stall: Option<Stall>,
}

/// Integration stages understood by the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Members are working on the task.
    Developing,
    /// Ready and waiting for the merge lock.
    Queued,
    /// Holding the merge lock.
    Merging,
    /// Pull request awaiting verification.
    PrOpen,
    /// Pull request merged.
    Merged,
    /// Waiting for a blocker to clear.
    Stalled,
}

/// Steps reported while a swarm holds the merge lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeStep {
    /// Merging the base branch into the swarm branch.
    MergingDevelop,
    /// Resolving a merge conflict.
    ResolvingConflict,
    /// Running tests on the integrated head.
    FinalTests,
}

/// The reason for a stall and the detail supplied for display.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Stall {
    /// Known category of the stall.
    #[serde(default, deserialize_with = "lenient")]
    pub code: Option<StallCode>,
    /// Provider detail for a person.
    #[serde(default, deserialize_with = "lenient_string")]
    pub detail: String,
}

/// Stall reasons understood by the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StallCode {
    /// The swarm exceeded its merge lock time limit.
    LockOverrun,
    /// An external dependency blocks progress.
    Blocked,
    /// Tests failed on the integrated head.
    TestsFailed,
}
