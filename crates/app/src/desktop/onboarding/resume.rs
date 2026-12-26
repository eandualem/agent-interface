//! Carrying on with the first profile made before the app last closed: this
//! computer's service is started if it doesn't answer, then that profile is
//! waited for by its ID.

use super::{
    super::own_tmux,
    Service,
    probe::{self, Core, Probe},
    wait_failure, wait_for_profile,
};
use crate::profiles::{Client, Error};
use agent_interface_roster::profiles::setup::service::{Action, Outcome};

/// What became of the profile made before.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Resume {
    Ready,
    Gone,
}

/// The request Try again sends as it was, while Core says the same one may
/// follow. Its action stays with its ID, which is that request's alone.
pub(super) type Kept = Option<(Action, String)>;

fn fresh(action: Action) -> (Action, String) {
    (action, uuid::Uuid::now_v7().simple().to_string())
}

/// Resume this ID, even when another profile answers first. Else the service is
/// as the error says.
pub(super) fn resume_profile(probe: &Probe, kept: &mut Kept, id: &str) -> Result<Resume, Service> {
    let client = probe
        .client()
        .ok_or_else(|| Service::Failed("Agent Interface Core couldn't be reached.".into()))?;
    let mut state = probe::answers(Some(client.clone()), Some(id));
    if state == Core::ListUnavailable {
        if let Err(reason) = start_service(probe, &client, kept) {
            return Err(match probe::saved_failure(Some(client), Some(id)) {
                Some(own) => Service::Unserved(own),
                None => Service::Failed(reason),
            });
        }
        state = probe::answers(Some(client), Some(id));
    }
    match wait_for_profile(probe, id, state, true) {
        Core::Running => Ok(Resume::Ready),
        Core::Gone => Ok(Resume::Gone),
        Core::Failed(reason) => Err(Service::Unserved(reason)),
        Core::Outdated(reason) => Err(Service::Failed(reason)),
        _ => Err(Service::Failed(wait_failure(probe, id, None))),
    }
}

/// This computer once Core has started its service, for a person who asked for
/// that. What it lists then decides, so a list that still can't be read is a
/// failure.
pub(super) fn started(probe: &Probe, kept: &mut Kept) -> Result<Probe, String> {
    let client = probe
        .client()
        .ok_or("Agent Interface Core couldn't be reached.")?;
    start_service(probe, &client, kept)?;
    let mut now = probe.clone();
    now.ask();
    if now.core == Core::ListUnavailable {
        return Err("Agent Interface Core stopped answering after it was started.".into());
    }
    Ok(now)
}

/// Have Core start this computer's service, or say why it didn't. A Core from
/// before `start_service` is asked for `discover_profiles` instead, which
/// starts the service too; what else that finds is never used.
pub(super) fn start_service(probe: &Probe, client: &Client, kept: &mut Kept) -> Result<(), String> {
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
                let old = probe.path("agent-interface").is_some_and(|core| {
                    own_tmux::core_misses_ours(
                        core,
                        &probe.path_env,
                        code.unwrap_or_default(),
                        message.unwrap_or_default(),
                        probe.tmux.as_deref(),
                    )
                });
                if old {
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

#[cfg(test)]
mod tests;
