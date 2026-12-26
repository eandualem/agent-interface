//! Starting this computer's Agent Interface Core service from setup or a workspace.
//! These requests block and run on a worker.

use super::own_tmux;
use crate::profiles::{Availability, Client, Error};
use agent_interface_roster::{
    joining::Machine,
    profiles::setup::service::{Action, Outcome},
};
use std::sync::Mutex;

mod notice;
mod recovery;
pub(super) use notice::Notice;
pub(super) use recovery::Watch;

// Setup runs independently of the workspace windows. Reserve the service
// before the last check, so an overlapping request cannot queue a stale start.
static STARTING: Mutex<Vec<Machine>> = Mutex::new(Vec::new());

struct Starting(Option<Machine>);

impl Starting {
    fn reserve(client: &Client) -> Result<Self, String> {
        let machine = client.machine();
        if let Some(here) = &machine {
            let mut active = STARTING.lock().unwrap();
            if active.contains(here) {
                return Err("Agent Interface Core is already starting.".into());
            }
            active.push(here.clone());
        }
        Ok(Self(machine))
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        if let Some(here) = &self.0 {
            STARTING.lock().unwrap().retain(|other| other != here);
        }
    }
}

/// The request Try again sends as it was, while Core says the same one may
/// follow. Its action stays with its ID, which is that request's alone.
pub(super) type Kept = Option<(Action, String)>;

fn fresh(action: Action) -> (Action, String) {
    (action, uuid::Uuid::now_v7().simple().to_string())
}

/// Setup already decided to start, including on a fresh computer.
pub(super) fn start(
    client: &Client,
    kept: &mut Kept,
    misses_tmux: impl Fn(&str, &str) -> bool,
) -> Result<(), String> {
    let _starting = Starting::reserve(client)?;
    send(client, kept, misses_tmux)
}

fn start_if_stopped(client: &Client, kept: &mut Kept) -> Result<Availability, String> {
    let _starting = Starting::reserve(client)?;
    let now = client.service_availability(&|| true);
    if now != Availability::Stopped {
        return Ok(now);
    }
    send(client, kept, |_, _| false)?;
    Ok(Availability::Listening)
}

/// A Core from before `start_service` is asked for `discover_profiles`
/// instead, which starts the service too. Nothing else it finds is used.
fn send(
    client: &Client,
    kept: &mut Kept,
    misses_tmux: impl Fn(&str, &str) -> bool,
) -> Result<(), String> {
    loop {
        let (action, id) = kept.get_or_insert_with(|| fresh(Action::Start));
        let event = client.service(*action, id).map_err(unanswered)?;
        match event.outcome {
            Some(Outcome::Answers) => {
                *kept = None;
                return Ok(());
            }
            // Kept before it is sent, so an answer that is lost is asked for
            // again too.
            Some(Outcome::OlderCore) => *kept = Some(fresh(Action::Discover)),
            Some(Outcome::Stopped) | None => {
                if event.retry.as_deref() != Some("same_request") {
                    *kept = None;
                }
                let (code, message) = (event.code.as_deref(), event.message.as_deref());
                if misses_tmux(code.unwrap_or_default(), message.unwrap_or_default()) {
                    return Err(own_tmux::CORE_TOO_OLD.into());
                }
                let reason = event.message.or(event.code).unwrap_or_default();
                return Err(format!("Agent Interface Core's setup stopped: {reason}"));
            }
        }
    }
}

/// Why a request came to nothing this app can read. What it did isn't known,
/// so it is kept.
fn unanswered(error: Error) -> String {
    match error {
        Error::TimedOut => "Agent Interface Core's setup took too long and was stopped.",
        Error::Unavailable => "Agent Interface Core's setup could not start.",
        _ => "Agent Interface Core's setup did not report a result.",
    }
    .into()
}
