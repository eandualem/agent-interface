//! Carrying on with the first profile made before the app last closed: this
//! computer's service is started if it doesn't answer, then that profile is
//! waited for by its ID.

use super::{
    super::{
        core_service::{self, StartError},
        own_tmux,
    },
    Service,
    probe::{self, Core, Probe},
    wait_failure, wait_for_profile,
};
pub(super) use crate::desktop::core_service::Kept;
use crate::profiles::Client;

/// What became of the profile made before.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Resume {
    Ready,
    Gone,
}

/// Resume this ID, even when another profile answers first. Else the service is
/// as the error says.
pub(super) fn resume_profile(probe: &Probe, kept: &mut Kept, id: &str) -> Result<Resume, Service> {
    let client = probe
        .client()
        .ok_or_else(|| Service::Failed("Agent Interface Core couldn't be reached.".into()))?;
    let mut state = probe::answers(Some(client.clone()), Some(id));
    if state == Core::ListUnavailable {
        if let Err(service) = start_service(probe, &client, kept) {
            return Err(match probe::saved_failure(Some(client), Some(id)) {
                Some(own) => Service::Unserved(own),
                None => service,
            });
        }
        state = probe::answers(Some(client), Some(id));
    }
    match wait_for_profile(probe, id, state, true) {
        Core::Running => Ok(Resume::Ready),
        Core::Gone => Ok(Resume::Gone),
        Core::Failed(reason) | Core::Outdated(reason) => Err(Service::Unserved(reason)),
        _ => Err(Service::Failed(wait_failure(probe, id, None))),
    }
}

/// This computer once Core has started its service, for a person who asked for
/// that. What it lists then decides, so a list that still can't be read is a
/// failure.
pub(super) fn started(probe: &Probe, kept: &mut Kept) -> Result<Probe, Service> {
    let client = probe
        .client()
        .ok_or_else(|| Service::Failed("Agent Interface Core couldn't be reached.".into()))?;
    start_service(probe, &client, kept)?;
    let mut now = probe.clone();
    now.ask();
    if now.core == Core::ListUnavailable {
        return Err(Service::Failed(
            "Agent Interface Core stopped answering after it was started.".into(),
        ));
    }
    Ok(now)
}

/// Setup also knows which tmux the app supplied.
pub(super) fn start_service(
    probe: &Probe,
    client: &Client,
    kept: &mut Kept,
) -> Result<(), Service> {
    core_service::start(client, kept, |code, message| {
        probe.path("agent-interface").is_some_and(|core| {
            own_tmux::core_misses_ours(core, &probe.path_env, code, message, probe.tmux.as_deref())
        })
    })
    .map_err(|error| match error {
        StartError::Updating(line) => Service::Unserved(line),
        StartError::Failed(reason) => Service::Failed(reason),
    })
}

#[cfg(test)]
mod tests;
