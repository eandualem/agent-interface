//! Moving the profile's home to another of its machines, on the profile's
//! socket: how a move stands, which every machine can read, and the check,
//! start, cancellation and deletion of a copy left behind, which Core takes
//! from the owner on the home's own machine only.
//!
//! Each of them goes out once, under a request ID that the caller made. That of
//! a start and a cancellation is kept: after [`ActionError::Unknown`] the same
//! call with the same ID brings the first result and does nothing twice. A
//! deletion names one very copy, so after [`Undeleted::Unknown`] the machines are
//! read again, and a copy still there is deleted under a new ID: the same one
//! can bring the same answer again.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, value::RawValue};

use super::{
    Connection, Error, Profile, binding_refusal_for,
    machines::{ActionError, classify_refusal, required_nullable},
    successful,
};
use crate::{Machine, RESPONSE_LIMIT, transport::local};

const MOVE: &str = "/api/profile/home/move";

/// How long Core may take to answer a check, a start or a deletion, for which it
/// asks the other machine for up to five minutes, or a cancellation.
const WAIT: Duration = Duration::from_secs(310);

/// How long Core may take to say more of a refusal that it gave already.
const ASK: Duration = Duration::from_secs(2);

/// What the profile's home says of moves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeMoves {
    /// It knows no moves: it is older than them.
    Unsupported,
    /// None has begun yet.
    NoneYet,
    /// The latest, which stays after it ended until the next one begins.
    Latest(Box<HomeMove>),
}

/// One move of the home.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct HomeMove {
    /// Its ID, the same on both machines.
    pub move_id: String,
    /// The home when it began.
    pub from: Machine,
    /// The home it is to have.
    pub to: Machine,
    /// Where it stands.
    pub phase: Phase,
    /// In the pause, the latest end of the copying, in RFC 3339 UTC. Not when
    /// the profile is back: a restart follows.
    pub pause_ends_at: Option<String>,
    /// Bytes copied over the whole move.
    pub bytes_done: u64,
    /// The size of the whole move; none until it is known.
    pub bytes_total: Option<u64>,
    /// Whether the owner can still cancel it, which nothing else says.
    pub can_cancel: bool,
    /// What became of it, once it failed.
    pub failure: Option<MoveFailure>,
    /// When it ended, in RFC 3339 UTC.
    pub ended_at: Option<String>,
}

impl HomeMove {
    /// Whether it still goes on, as in a phase this version does not know.
    pub fn under_way(&self) -> bool {
        !matches!(self.phase, Phase::Done | Phase::Failed)
    }
}

/// Where a move stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Checking that it can go on.
    Checking,
    /// Copying while everything works.
    Copying,
    /// Closing the profile.
    Pausing,
    /// Copying the rest while the profile is closed.
    CopyingRest,
    /// Handing the profile over to its new home.
    HandingOver,
    /// The new home has taken over.
    Done,
    /// It was given up.
    Failed,
    /// A phase this version does not know: the home is moving.
    #[serde(other)]
    Moving,
}

/// What became of a failed move.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct MoveFailure {
    /// Core's code, such as `cancelled`. More can be added.
    pub code: String,
    /// Why it ended, written for the owner.
    pub message: String,
    /// The machine that is the home now.
    pub home: Machine,
    /// Whether the profile runs again.
    pub running: bool,
}

/// As [`Finding`]'s: the message is for the owner's eyes alone.
impl std::fmt::Debug for MoveFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MoveFailure")
            .field("code", &self.code)
            .field("home", &self.home)
            .field("running", &self.running)
            .finish_non_exhaustive()
    }
}

/// What Core says beside [`Error::HomeMoving`] and [`Error::HomeMoved`], which
/// keep neither its sentence nor a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeAway {
    /// The home is moving, or this machine still follows it.
    Moving {
        /// Core's sentence; empty when it could not be read.
        message: String,
        /// The move, which Core gives in the pause only.
        movement: Option<Box<HomeMove>>,
    },
    /// The home moved, and this machine can't follow it by itself.
    Moved {
        /// The name of the machine that is the home now.
        home: Option<String>,
    },
}

impl HomeAway {
    fn read(status: u16, body: &[u8]) -> Option<Self> {
        #[derive(Deserialize)]
        struct Detail {
            #[serde(default, deserialize_with = "crate::lenient_string")]
            message: String,
            #[serde(default, rename = "move", deserialize_with = "crate::lenient")]
            movement: Option<Box<HomeMove>>,
            #[serde(default, deserialize_with = "crate::lenient")]
            home_name: Option<String>,
        }
        let error = binding_refusal_for(status, body)?;
        let crate::DetailBody { detail } =
            serde_json::from_slice::<crate::DetailBody<Detail>>(body).ok()?;
        Some(match Self::unread(error)? {
            Self::Moving { .. } => Self::Moving {
                message: detail.message,
                movement: detail.movement,
            },
            Self::Moved { .. } => Self::Moved {
                home: detail.home_name,
            },
        })
    }

    /// What `error` alone says of it; none for any other error.
    fn unread(error: Error) -> Option<Self> {
        match error {
            Error::HomeMoving { .. } => Some(Self::Moving {
                message: String::new(),
                movement: None,
            }),
            Error::HomeMoved => Some(Self::Moved { home: None }),
            _ => None,
        }
    }

    /// Ask at `socket` again, after `error`, for what it left out.
    fn ask(socket: &std::path::Path, profile_id: &str, error: Error) -> Option<Self> {
        let unread = Self::unread(error)?;
        let read = socket.to_str().and_then(|socket| {
            let path = "/api/profile";
            local::profile_response(socket, path, profile_id, None, RESPONSE_LIMIT, ASK).ok()
        });
        read.and_then(|response| Self::read(response.status, &response.body))
            .or(Some(unread))
    }
}

impl Profile {
    /// What Core says of the home that made [`Self::connect`] fail with `error`;
    /// none for any other error. Runs on an I/O worker.
    pub fn home_away(&self, error: Error) -> Option<HomeAway> {
        let socket = &self.binding.as_ref()?.socket;
        HomeAway::ask(socket, &self.item.profile_id, error)
    }

    /// What can still be asked while the home moves, which made
    /// [`Self::connect`] fail with `error`; none for any other error.
    pub fn paused(&self, error: Error) -> Option<Paused> {
        let moving = matches!(error, Error::HomeMoving { .. });
        moving.then(|| self.unverified().ok().map(Paused)).flatten()
    }
}

/// A profile whose home moves, for a page opened in the pause: it answers how
/// the move stands and takes its cancellation, and refuses the check of who it
/// is with everything else. So this was never verified, and never becomes a
/// [`Connection`]. That is enough for this one write: it names the very move
/// that was read from the same socket of this user, for the profile named.
/// Offer it only where that move began on the machine the profile's entry
/// names. Once the pause is over, connect anew.
#[derive(Clone)]
pub struct Paused(Connection);

impl Paused {
    /// As [`Connection::home_move`].
    pub fn home_move(&self) -> Result<HomeMoves, Error> {
        self.0.home_move()
    }

    /// As [`Connection::cancel_home_move`].
    pub fn cancel_home_move(
        &self,
        move_id: &str,
        request_id: &str,
    ) -> Result<HomeMove, ActionError> {
        self.0.cancel_home_move(move_id, request_id)
    }
}

/// What a check of a move found. Each estimate is none where the check could
/// not make it, which is not 0.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct HomeCheck {
    /// Names this check when the move starts.
    pub check_id: String,
    /// The home now.
    pub from: Machine,
    /// The machine checked; none when the profile knows no such machine.
    pub to: Option<Machine>,
    /// All that it found, each in Core's words.
    pub findings: Vec<Finding>,
    /// How much is copied while the profile is open.
    pub ahead_bytes: Option<u64>,
    /// How much is copied while it is closed.
    pub pause_bytes: Option<u64>,
    /// How long the copying ahead takes.
    pub ahead_seconds: Option<u64>,
    /// How long the pause takes.
    pub pause_seconds: Option<u64>,
}

impl HomeCheck {
    /// Whether a finding rules the move out, whatever its code.
    pub fn blocked(&self) -> bool {
        self.findings.iter().any(|finding| finding.blocking)
    }
}

/// One thing a check found.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Finding {
    /// Core's code. More can be added; only `blocking` decides.
    pub code: String,
    /// A sentence for the owner, which can name a path on their machine.
    pub message: String,
    /// Whether it rules the move out.
    pub blocking: bool,
}

/// The message is for the owner's eyes alone, so no log or diagnostic holds it.
impl std::fmt::Debug for Finding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Finding")
            .field("code", &self.code)
            .field("blocking", &self.blocking)
            .finish_non_exhaustive()
    }
}

/// A copy that a move left on a machine.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct HomeCopy {
    /// The move that left it.
    pub move_id: String,
    /// What it holds.
    pub kind: CopyKind,
    /// The space it takes there.
    pub bytes: u64,
}

impl HomeCopy {
    /// The deletion of this very copy from `machine`, the full ID of the
    /// machine that lists it. None for a kind this version does not know,
    /// which is never deleted.
    pub fn deletion(&self, machine: &str) -> Option<CopyDeletion> {
        (!matches!(self.kind, CopyKind::Other(_))).then(|| CopyDeletion {
            machine: machine.to_owned(),
            kind: self.kind.clone(),
            move_id: self.move_id.clone(),
        })
    }
}

/// What a copy holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyKind {
    /// Records and files of before the move: the old home's, or what they
    /// took the place of on the new one.
    BeforeMove,
    /// A finished copy, set aside when its move was given up.
    SetAside,
    /// A kind this version does not know, as Core names it.
    #[serde(untagged)]
    Other(String),
}

/// The deletion of one copy, which only [`HomeCopy::deletion`] makes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CopyDeletion {
    machine: String,
    kind: CopyKind,
    move_id: String,
}

/// Why a copy was not deleted, or may not have been.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Undeleted {
    /// It was not.
    Refused(ActionError),
    /// Nobody knows, in Core's sentence; empty when it gave none.
    Unknown(String),
}

impl From<ActionError> for Undeleted {
    fn from(error: ActionError) -> Self {
        match error {
            ActionError::Unknown => Self::Unknown(String::new()),
            error => Self::Refused(error),
        }
    }
}

/// The copies in a machine's `home_copies`, without those that can't be read;
/// none when that is no list.
pub(super) fn copies<'de, D>(deserializer: D) -> Result<Option<Vec<HomeCopy>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = <Box<RawValue> as Deserialize>::deserialize(deserializer)?;
    let listed: Option<Vec<&RawValue>> = serde_json::from_str(raw.get()).ok();
    Ok(listed.map(|listed| {
        let copies = listed.into_iter();
        copies
            .filter_map(|copy| crate::object(copy.get()))
            .collect()
    }))
}

/// Why Core refused a start, a cancellation, a deletion, or to leave the
/// profile with a copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// No current check is the one named: the owner looks at a new one.
    StaleCheck,
    /// What the owner agreed to has changed: they look at a new check.
    CheckChanged,
    /// A move is under way already.
    MoveActive,
    /// The move to cancel is not the latest.
    NotLastMove,
    /// The home was handed over already.
    TooLate,
    /// The machine with the copy is offline. Nothing was deleted.
    MachineOffline,
    /// The copy there now is not the one that was named, or none was. Nothing
    /// was deleted, and leaving the profile has not begun.
    CopyChanged,
}

impl ActionError {
    /// Which refusal of a move this is. None for any other failure and for a
    /// reason this version does not know: [`ActionError::Refused`] holds that
    /// one with Core's sentence, as it holds these.
    pub fn home_move_conflict(&self) -> Option<Conflict> {
        let Self::Refused {
            status: 409,
            code: Some(code),
            reason: Some(reason),
            ..
        } = self
        else {
            return None;
        };
        if code != "conflict" {
            return None;
        }
        Some(match reason.as_str() {
            "stale_check" => Conflict::StaleCheck,
            "check_changed" => Conflict::CheckChanged,
            "move_active" => Conflict::MoveActive,
            "not_last_move" => Conflict::NotLastMove,
            "too_late" => Conflict::TooLate,
            "machine_offline" => Conflict::MachineOffline,
            "copy_changed" => Conflict::CopyChanged,
            _ => return None,
        })
    }
}

/// The body that carries a move, which must be given even where it is `null`.
#[derive(Deserialize)]
struct Status {
    #[serde(rename = "move", deserialize_with = "required_nullable")]
    movement: Option<HomeMove>,
}

/// Why a write brought no result. A reply that does not say what was refused
/// leaves it unknown, as a lost one does.
fn unwritten(response: &local::Response) -> ActionError {
    match classify_refusal(response.status, &response.body, true) {
        ActionError::Refused { code: None, .. } => ActionError::Unknown,
        ActionError::Forbidden(message) if message.is_empty() => ActionError::Unknown,
        error => error,
    }
}

impl Connection {
    /// Whether this machine is the profile's home. Core says so anew on each of
    /// its runs, as [`Self::document_streams_listed`] is kept.
    pub fn home(&self) -> bool {
        self.answers.said().home
    }

    /// What Core says of the home that made a request fail with `error`; none
    /// for any other error. Runs on an I/O worker.
    pub fn home_away(&self, error: Error) -> Option<HomeAway> {
        HomeAway::ask(&self.socket, &self.identity.profile_id, error)
    }

    /// How the latest move of the home stands. A joined machine asks its home,
    /// so one that is older than moves is [`HomeMoves::Unsupported`] even where
    /// [`Self::home_moves_listed`]. Any other failure says nothing of moves.
    /// Runs on an I/O worker.
    pub fn home_move(&self) -> Result<HomeMoves, Error> {
        #[derive(Deserialize)]
        struct Detail {
            code: String,
        }
        let response = self.response(MOVE, None, RESPONSE_LIMIT)?;
        if response.status == 404
            && serde_json::from_slice::<crate::DetailBody<Detail>>(&response.body)
                .is_ok_and(|refusal| refusal.detail.code == "not_found")
        {
            return Ok(HomeMoves::Unsupported);
        }
        successful(&response)?;
        let status: Status = serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        Ok(status.movement.map_or(HomeMoves::NoneYet, |movement| {
            HomeMoves::Latest(Box::new(movement))
        }))
    }

    /// Check whether the home can move to `machine`, a full machine ID. It
    /// changes nothing, and one that rules the move out is a result too. Runs
    /// on an I/O worker.
    pub fn check_home_move(&self, machine: &str) -> Result<HomeCheck, ActionError> {
        let body = json!({ "machine": machine }).to_string().into_bytes();
        let response = self.profile_post("/api/profile/home/check", body, None, false, WAIT)?;
        if response.status != 200 {
            return Err(classify_refusal(response.status, &response.body, false));
        }
        serde_json::from_slice::<HomeCheck>(&response.body)
            .ok()
            .filter(|check| check.to.as_ref().is_none_or(|to| to.id == machine))
            .ok_or(ActionError::Invalid)
    }

    /// Start the move to `machine` that the owner agreed to when they saw the
    /// check `check_id`. Runs on an I/O worker.
    pub fn start_home_move(
        &self,
        machine: &str,
        check_id: &str,
        request_id: &str,
    ) -> Result<HomeMove, ActionError> {
        let body = json!({ "machine": machine, "check_id": check_id });
        let response = self.home_write(MOVE, body.to_string(), request_id, 202)?;
        moved(&response, |movement| movement.to.id == machine)
    }

    /// Cancel the move `move_id`. Gives that move as it stands, also when it had
    /// failed before. While the home is handed over, Core answers only once that
    /// is settled. Runs on an I/O worker.
    pub fn cancel_home_move(
        &self,
        move_id: &str,
        request_id: &str,
    ) -> Result<HomeMove, ActionError> {
        let body = json!({ "move_id": move_id });
        let path = "/api/profile/home/move/cancel";
        let response = self.home_write(path, body.to_string(), request_id, 200)?;
        moved(&response, |movement| movement.move_id == move_id)
    }

    /// Delete one copy that a move left behind. One that is gone already, with
    /// no other of its kind there, counts as deleted. Runs on an I/O worker.
    pub fn delete_home_copy(&self, copy: &CopyDeletion, request_id: &str) -> Result<(), Undeleted> {
        #[derive(Deserialize)]
        struct Deleted {
            machine: String,
            kind: CopyKind,
        }
        #[derive(Deserialize)]
        struct Detail {
            code: String,
            message: String,
        }
        let body = serde_json::to_string(copy).map_err(|_| ActionError::Invalid)?;
        let path = "/api/profile/home/copies/delete";
        let response = self.home_post(path, body, request_id)?;
        if response.status != 200 {
            return Err(match unwritten(&response) {
                ActionError::Unknown => {
                    let said = serde_json::from_slice::<crate::DetailBody<Detail>>(&response.body);
                    let said = said.ok().map(|said| said.detail);
                    let said = said.filter(|said| said.code == "outcome_unknown");
                    Undeleted::Unknown(said.map(|said| said.message).unwrap_or_default())
                }
                error => Undeleted::Refused(error),
            });
        }
        serde_json::from_slice::<Deleted>(&response.body)
            .ok()
            .filter(|deleted| deleted.machine == copy.machine && deleted.kind == copy.kind)
            .map(|_| ())
            .ok_or_else(|| ActionError::Unknown.into())
    }

    /// Send `body` once under `request_id`, for a reply of `status`.
    fn home_write(
        &self,
        path: &str,
        body: String,
        request_id: &str,
        status: u16,
    ) -> Result<local::Response, ActionError> {
        let response = self.home_post(path, body, request_id)?;
        if response.status == status {
            Ok(response)
        } else {
            Err(unwritten(&response))
        }
    }

    /// Send `body` once under `request_id`, for whatever Core replies.
    fn home_post(
        &self,
        path: &str,
        body: String,
        request_id: &str,
    ) -> Result<local::Response, ActionError> {
        if !crate::is_uuid(request_id) {
            return Err(ActionError::Invalid);
        }
        self.profile_post(path, body.into_bytes(), Some(request_id), true, WAIT)
    }
}

/// The move that a write acted on, when it is the one `asked` for.
fn moved(
    response: &local::Response,
    asked: impl FnOnce(&HomeMove) -> bool,
) -> Result<HomeMove, ActionError> {
    serde_json::from_slice::<Status>(&response.body)
        .ok()
        .and_then(|status| status.movement)
        .filter(asked)
        .ok_or(ActionError::Unknown)
}

#[cfg(test)]
mod tests;
