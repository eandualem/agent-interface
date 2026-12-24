//! Carrying on with the first profile made before the app last closed: this
//! computer's service is started if it doesn't answer, then that profile is
//! waited for by its ID.

use super::{
    probe::{self, Core, Probe},
    wait_failure, wait_for_profile,
};

/// What became of the profile made before.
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
            .map_err(|error| super::super::profile_picker::message(&error).to_string())?;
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
