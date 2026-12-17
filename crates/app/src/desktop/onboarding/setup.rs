//! First-run setup, profile resume and what this computer is missing.

use super::*;

/// Set this computer up with a first profile named `name`, or keep the one
/// it has, and return that profile, not yet waited for ([`ready`]). Setup
/// decides what this computer is: it keeps a profile it has, or makes the
/// first one and starts this installation's service. `request` is this
/// run's setup request, kept for Try again while setup says it may follow.
/// On failure, the service's own failure of `saved`, the first profile made
/// before, is shown, or with nothing saved the first failed profile's.
/// Blocks; runs off the UI thread.
pub(super) fn set_up(
    probe: &Probe,
    request: &mut Option<String>,
    saved: Option<&str>,
    name: &str,
) -> Result<install::FirstProfile, String> {
    let Some(core) = probe.path("agent-interface") else {
        return Err("Agent Interface Core isn't installed on this computer.".into());
    };
    // A failed profile's own reason goes before setup's or the wait's.
    let failure =
        |otherwise: String| probe::saved_failure(probe.client(), saved).unwrap_or(otherwise);
    install::initialize_core(core, &probe.path_env, request, name)
        .map_err(failure)?
        .ok_or_else(|| {
            "Agent Interface Core's setup didn't say which profile it set up.".to_owned()
        })
}

/// Forget the saved identity only if it belongs to the removed profile.
pub(super) fn forget_profile(settings: &mut Settings, id: &str) {
    if settings.setup_profile.as_deref() == Some(id) {
        settings.setup_profile = None;
        settings.setup_identity = None;
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Resume {
    Ready,
    Gone,
}

/// Resume this ID, even when another profile answers first. Discovery starts
/// the login service without creating a profile. Its LAN list is never used.
pub(super) fn resume_profile(
    probe: &Probe,
    request: &mut Option<String>,
    id: &str,
) -> Result<Resume, String> {
    let client = probe
        .client()
        .ok_or("Agent Interface Core couldn't be reached.")?;
    let mut state = probe::answers(Some(client.clone()), Some(id));
    if state == Core::ListUnavailable {
        let key = request.get_or_insert_with(|| uuid::Uuid::now_v7().simple().to_string());
        let result = client
            .discover_result(key, &|| true)
            .map_err(|error| crate::desktop::profile_picker::message(&error).to_string())?;
        // A loopback-only service can be running without LAN discovery.
        if !matches!(
            result.code.as_deref(),
            Some("discovered" | "discovery_unavailable")
        ) {
            if result.retry.as_deref() != Some("same_request") {
                *request = None;
            }
            let reason = result.message.or(result.code).unwrap_or_default();
            return Err(probe::saved_failure(Some(client), Some(id))
                .unwrap_or_else(|| format!("Agent Interface Core's setup stopped: {reason}")));
        }
        *request = None;
        state = probe::answers(Some(client), Some(id));
    }
    match wait_for_profile(probe, id, state, true) {
        Core::Running => Ok(Resume::Ready),
        Core::Gone => Ok(Resume::Gone),
        Core::Failed(reason) | Core::Outdated(reason) => Err(reason),
        _ => Err(wait_failure(probe, id, None)),
    }
}

/// A newly initialized profile gets the full time to appear.
pub(super) fn ready(probe: &Probe, saved: Option<&str>, id: &str) -> Result<(), String> {
    let state = probe::answers(probe.client(), Some(id));
    match wait_for_profile(probe, id, state, false) {
        Core::Running => Ok(()),
        Core::Outdated(reason) => Err(reason),
        _ => Err(wait_failure(probe, id, saved)),
    }
}

/// The profile's own reason, then the saved one's when that is another.
pub(super) fn wait_failure(probe: &Probe, id: &str, saved: Option<&str>) -> String {
    probe::saved_failure(probe.client(), Some(id))
        .or_else(|| saved.filter(|saved| *saved != id)
            .and_then(|saved| probe::saved_failure(probe.client(), Some(saved))))
        .unwrap_or_else(|| format!(
            "Agent Interface Core was set up but did not answer (waited {} s). Its log is service.log in Agent Interface Core's directory.",
            SERVICE_WAIT.as_secs()
        ))
}

/// Check only this ID. On resume the profile existed before; a readable
/// listing can confirm its removal or failure as soon as it is available.
pub(super) fn wait_for_profile(probe: &Probe, id: &str, mut state: Core, resuming: bool) -> Core {
    let deadline = Instant::now() + SERVICE_WAIT;
    loop {
        match state {
            Core::Running | Core::Outdated(_) => return state,
            Core::Gone | Core::Failed(_) if resuming => return state,
            _ if Instant::now() >= deadline => return state,
            _ => std::thread::sleep(SERVICE_POLL),
        }
        state = probe::answers(probe.client(), Some(id));
    }
}

/// What this computer is missing for terminals and agents: tmux, Git.
pub(super) fn missing(probe: &Probe) -> Vec<&'static str> {
    let mut names = Vec::new();
    if probe.tmux.is_none() {
        names.push("tmux");
    }
    // Apple's /usr/bin/git without the developer tools only offers them.
    if !probe
        .path("git")
        .is_some_and(|git| crate::code_figures::git::is_git(git))
    {
        names.push("git");
    }
    names
}
