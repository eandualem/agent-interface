//! Starting or resuming a registered agent through Core, on request only.

use serde::Deserialize;

/// One request's result. An ambiguous reply must never cause automatic resubmission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Accepted by Core; the terminal connects once the session exists.
    Accepted(String),
    /// A running session was left untouched.
    AlreadyRunning,
    /// Refused locally or by the provider.
    Refused(String),
    /// Core refused because the name no longer identifies this registration.
    RegistrationChanged(String),
    /// The request may have started the agent. Check before trying again.
    Unknown,
}

impl Outcome {
    /// A short user-facing result for a terminal pane that connects automatically.
    pub fn message(&self) -> String {
        match self {
            Self::Accepted(message)
            | Self::Refused(message)
            | Self::RegistrationChanged(message) => message.clone(),
            Self::AlreadyRunning => "Already running. Connecting to its terminal.".into(),
            Self::Unknown => {
                "Could not confirm the launch. Check the agent's status before trying again.".into()
            }
        }
    }

    /// A short user-facing result for a roster control that does not open a terminal.
    pub fn roster_message(&self) -> String {
        match self {
            Self::Accepted(_) => "Starting…".into(),
            Self::AlreadyRunning => "Already running.".into(),
            Self::Refused(message) | Self::RegistrationChanged(message) => message.clone(),
            Self::Unknown => {
                "Could not confirm the launch. Check the agent's status before trying again.".into()
            }
        }
    }
}

/// One control action's result (stop or restart). An ambiguous reply must
/// never cause automatic resubmission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionOutcome {
    /// Accepted or completed by Core.
    Done(String),
    /// A restart that Core took.
    Restarting {
        /// What to say of it.
        message: String,
        /// Its number, if the answer says it, to ask how it ended.
        id: Option<i64>,
    },
    /// Refused locally or by the provider, carrying the provider's reason when available.
    Refused(String),
    /// Core refused because the name no longer identifies this registration.
    RegistrationChanged(String),
    /// Could not confirm whether the action took effect.
    Unknown,
}

impl ActionOutcome {
    /// A short user-facing result, without private response diagnostics.
    pub fn message(&self) -> String {
        match self {
            Self::Done(message)
            | Self::Restarting { message, .. }
            | Self::Refused(message)
            | Self::RegistrationChanged(message) => message.clone(),
            Self::Unknown => {
                "Could not confirm the request. Check the agent's status before trying again."
                    .into()
            }
        }
    }
}

/// A service-provided refusal reason suitable for display in lifecycle flows.
pub fn start_reason(reason: Option<&str>) -> Option<String> {
    reason
        .map(crate::profiles::setup::one_line)
        .filter(|line| !line.is_empty())
}

/// What a Core error body says: an explicit refusal reason, an explicit
/// `outcome_unknown` marker, or nothing readable.
enum ServiceDetail {
    Refused(String),
    RegistrationChanged(String),
    OutcomeUnknown,
    None,
}

/// Extract a sanitized one-line reason from a Core error response body,
/// including any failed `detail.checks[].message` entries.
#[cfg(test)]
pub(crate) fn service_reason(body: &[u8]) -> Option<String> {
    match service_detail(409, body) {
        ServiceDetail::Refused(reason) | ServiceDetail::RegistrationChanged(reason) => Some(reason),
        ServiceDetail::OutcomeUnknown | ServiceDetail::None => None,
    }
}

fn service_detail(status: u16, body: &[u8]) -> ServiceDetail {
    if body.is_empty() || body.len() > crate::RESPONSE_LIMIT || !crate::within_depth(body) {
        return ServiceDetail::None;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return ServiceDetail::None;
    };
    let detail = value.get("detail");
    let code = detail
        .and_then(|d| d.get("code"))
        .and_then(serde_json::Value::as_str);
    if code == Some("outcome_unknown") {
        return ServiceDetail::OutcomeUnknown;
    }
    let raw = detail
        .and_then(|detail| {
            detail
                .get("message")
                .and_then(serde_json::Value::as_str)
                .or_else(|| detail.as_str())
        })
        .or_else(|| value.get("reason").and_then(serde_json::Value::as_str));
    let changed = status == 409 && code == Some("registration_changed");
    let mut message = match start_reason(raw) {
        Some(message) => message,
        None if changed => "This agent's registration changed. Refresh and try again.".into(),
        None => return ServiceDetail::None,
    };
    let checks: Vec<String> = detail
        .and_then(|detail| detail.get("checks"))
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|check| check.get("message").and_then(serde_json::Value::as_str))
        .filter_map(|line| start_reason(Some(line)))
        .collect();
    if !checks.is_empty() {
        message = format!("{message} ({})", checks.join("; "));
    }
    if changed {
        ServiceDetail::RegistrationChanged(message)
    } else {
        ServiceDetail::Refused(message)
    }
}

/// Whether an HTTP status represents a definite refusal even when its body
/// carries no structured Core reason.
fn is_refusal_status(status: u16) -> bool {
    status < 500 || status == 503
}

/// What a start reply means when the provider answered with a status and body,
/// or failed to answer. Preserves Core's structured refusal reason across all
/// non-2xx statuses (including 500/502/503), while keeping transport failures,
/// `outcome_unknown`, and empty/unstructured 5xx as `Outcome::Unknown`.
pub(crate) fn start_response(
    name: &str,
    resume: bool,
    reply: Result<(u16, Vec<u8>), ()>,
) -> Outcome {
    match reply {
        Ok((status, body)) if (200..300).contains(&status) => start_outcome(name, resume, Ok(body)),
        Ok((status, body)) => match service_detail(status, &body) {
            ServiceDetail::OutcomeUnknown => Outcome::Unknown,
            ServiceDetail::Refused(reason) => Outcome::Refused(reason),
            ServiceDetail::RegistrationChanged(reason) => Outcome::RegistrationChanged(reason),
            ServiceDetail::None if is_refusal_status(status) => {
                start_outcome(name, resume, Err(Some(status)))
            }
            ServiceDetail::None => Outcome::Unknown,
        },
        Err(()) => Outcome::Unknown,
    }
}

/// The outcome of a stop or restart reply: decode 2xx, surface any structured
/// Core refusal reason (except `outcome_unknown`), fall back on explicit
/// refusal statuses, otherwise `Unknown`.
fn action_response(
    reply: Result<(u16, Vec<u8>), ()>,
    success: impl FnOnce(&[u8]) -> ActionOutcome,
    fallback: impl FnOnce(u16) -> String,
) -> ActionOutcome {
    match reply {
        Ok((status, body)) if (200..300).contains(&status) => success(&body),
        Ok((status, body)) => match service_detail(status, &body) {
            ServiceDetail::OutcomeUnknown => ActionOutcome::Unknown,
            ServiceDetail::Refused(reason) => ActionOutcome::Refused(reason),
            ServiceDetail::RegistrationChanged(reason) => {
                ActionOutcome::RegistrationChanged(reason)
            }
            ServiceDetail::None if is_refusal_status(status) => {
                ActionOutcome::Refused(fallback(status))
            }
            ServiceDetail::None => ActionOutcome::Unknown,
        },
        Err(()) => ActionOutcome::Unknown,
    }
}

/// What a stop reply means. Preserves the service's refusal reason on explicit
/// refusals while keeping ambiguous 5xx (`500`/`502`/`504`) as `Unknown`.
pub(crate) fn stop_response(name: &str, reply: Result<(u16, Vec<u8>), ()>) -> ActionOutcome {
    #[derive(Deserialize)]
    struct Stopped {
        session: String,
        ok: bool,
        #[serde(default)]
        cleaned_up: bool,
    }
    action_response(
        reply,
        |body| {
            let Ok(stopped) = serde_json::from_slice::<Stopped>(body) else {
                return ActionOutcome::Unknown;
            };
            if stopped.session != name {
                return ActionOutcome::Unknown;
            }
            ActionOutcome::Done(match (stopped.ok, stopped.cleaned_up) {
                (true, false) => format!("Stopped {name}."),
                (true, true) => format!("Cleared the previous session record for {name}."),
                (false, false) => format!("No session was running for {name}."),
                (false, true) => return ActionOutcome::Unknown,
            })
        },
        |status| match status {
            401 | 403 => "Agent Interface Core refused access to stop this agent.".into(),
            404 => format!("{name} is not registered or not running."),
            409 => "This agent's registration changed. Refresh and try again.".into(),
            503 => "The agent's machine could not be reached.".into(),
            _ => format!("Agent Interface Core could not stop {name} ({status})."),
        },
    )
}

/// What a restart reply means. Preserves the service's refusal reason on explicit
/// refusals while keeping ambiguous 5xx (`500`/`502`/`504`) as `Unknown`.
pub(crate) fn restart_response(name: &str, reply: Result<(u16, Vec<u8>), ()>) -> ActionOutcome {
    action_response(
        reply,
        |body| ActionOutcome::Restarting {
            message: format!("Restarting {name}…"),
            id: serde_json::from_slice::<serde_json::Value>(body)
                .ok()
                .and_then(|taken| taken["id"].as_i64()),
        },
        |status| match status {
            401 | 403 => "Agent Interface Core refused access to restart this agent.".into(),
            404 => format!("{name} is not a registered agent."),
            409 => format!("{name} already has a restart in progress."),
            422 => "Agent Interface Core refused the restart request.".into(),
            503 => "The agent's machine could not be reached.".into(),
            _ => format!("Agent Interface Core could not restart {name} ({status})."),
        },
    )
}

/// What a start reply means. `reply` is the body, or the refusing status if known.
pub(crate) fn start_outcome(
    name: &str,
    resume: bool,
    reply: Result<Vec<u8>, Option<u16>>,
) -> Outcome {
    let refused = |message: &str| Outcome::Refused(message.into());
    // Core reports a missing saved conversation like any other refusal.
    let not_resumed = "Agent Interface Core could not resume this agent. If it has no saved conversation, \
        Start new opens a new one; otherwise check its saved folder, runtime and model.";
    let reply = match reply {
        Ok(reply) => reply,
        Err(Some(401 | 403)) => {
            return refused("Agent Interface Core refused access to start this agent.");
        }
        Err(Some(400 | 404 | 409 | 422)) => {
            return refused(if resume {
                not_resumed
            } else {
                "Agent Interface Core refused the launch. Check the agent's saved folder, runtime and model."
            });
        }
        Err(Some(503)) => return refused("The agent's machine could not be reached."),
        Err(_) => return Outcome::Unknown,
    };
    #[derive(Deserialize)]
    struct Reply {
        ok: bool,
        #[serde(default)]
        session: Option<String>,
        #[serde(default)]
        already_existed: bool,
        #[serde(default)]
        ready: Option<String>,
        #[serde(default)]
        reason: Option<String>,
    }
    let Ok(reply) = serde_json::from_slice::<Reply>(&reply) else {
        return Outcome::Unknown;
    };
    if reply
        .session
        .as_deref()
        .is_some_and(|session| session != name)
    {
        return Outcome::Unknown;
    }
    if !reply.ok {
        if let Some(reason) = start_reason(reply.reason.as_deref()) {
            return Outcome::Refused(reason);
        }
        return refused(if resume {
            not_resumed
        } else {
            "The agent could not start. Check its saved configuration in Agent Interface Core."
        });
    }
    if reply.session.as_deref() != Some(name) {
        return Outcome::Unknown;
    }
    if reply.already_existed {
        return Outcome::AlreadyRunning;
    }
    match reply.ready.as_deref() {
        Some("not_waited" | "ready" | "waiting_for_human" | "timeout") => {
            Outcome::Accepted("Starting. Connecting once its terminal is ready.".into())
        }
        Some("inbox_only") => refused("This agent has no terminal to open."),
        Some("exited") => Outcome::Refused(
            start_reason(reply.reason.as_deref())
                .unwrap_or_else(|| "The agent exited before reaching its prompt.".into()),
        ),
        _ => Outcome::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_resume_never_reads_as_a_fresh_start() {
        assert!(matches!(
            start_outcome("worker", true, Err(Some(400))),
            Outcome::Refused(reason) if reason.contains("could not resume")
        ));
    }

    #[test]
    fn start_response_decodes_accepted_already_running_inbox_only_and_session_mismatch() {
        let accepted = start_response(
            "coder",
            false,
            Ok((
                200,
                serde_json::to_vec(&serde_json::json!({
                    "ok": true,
                    "session": "coder",
                    "already_existed": false,
                    "ready": "not_waited",
                    "reason": null,
                }))
                .unwrap(),
            )),
        );
        assert!(matches!(accepted, Outcome::Accepted(_)));

        let running = start_response(
            "coder",
            true,
            Ok((
                200,
                serde_json::to_vec(&serde_json::json!({
                    "ok": true,
                    "session": "coder",
                    "already_existed": true,
                    "ready": "ready",
                    "reason": null,
                }))
                .unwrap(),
            )),
        );
        assert_eq!(running, Outcome::AlreadyRunning);

        let inbox_only = start_response(
            "coder",
            false,
            Ok((
                200,
                serde_json::to_vec(&serde_json::json!({
                    "ok": true,
                    "session": "coder",
                    "already_existed": false,
                    "ready": "inbox_only",
                    "reason": null,
                }))
                .unwrap(),
            )),
        );
        assert!(matches!(inbox_only, Outcome::Refused(_)));

        let wrong_session = start_response(
            "coder",
            false,
            Ok((
                200,
                serde_json::to_vec(&serde_json::json!({
                    "ok": true,
                    "session": "other",
                    "already_existed": false,
                    "ready": "ready",
                    "reason": null,
                }))
                .unwrap(),
            )),
        );
        assert_eq!(wrong_session, Outcome::Unknown);
    }

    #[test]
    fn start_response_extracts_refusal_reasons_and_marks_ambiguous_5xx_unknown() {
        for (body, expected) in [
            (
                r#"{"detail":{"message":"Line one\nLine two"}}"#,
                "Line one Line two",
            ),
            (r#"{"detail":"Profile locked"}"#, "Profile locked"),
            (r#"{"reason":"Folder missing"}"#, "Folder missing"),
        ] {
            assert_eq!(
                start_response("coder", false, Ok((503, body.as_bytes().to_vec()))),
                Outcome::Refused(expected.into())
            );
        }

        // Empty refusal bodies fall back to Outcome::Refused rather than Unknown.
        assert!(matches!(
            start_response("coder", false, Ok((422, Vec::new()))),
            Outcome::Refused(_)
        ));
        assert!(matches!(
            start_response("coder", false, Ok((503, Vec::new()))),
            Outcome::Refused(_)
        ));

        // Structured 500/502 reasons from Core are surfaced as refusals.
        assert_eq!(
            start_response(
                "coder",
                false,
                Ok((
                    500,
                    br#"{"detail":{"code":"internal","message":"Account login expired"}}"#.to_vec()
                ))
            ),
            Outcome::Refused("Account login expired".into())
        );
        assert_eq!(
            start_response(
                "coder",
                false,
                Ok((
                    502,
                    br#"{"detail":{"code":"upstream_failed","message":"Clone failed"}}"#.to_vec()
                ))
            ),
            Outcome::Refused("Clone failed".into())
        );
        assert_eq!(
            start_response(
                "coder",
                false,
                Ok((
                    422,
                    br#"{"detail":{"code":"start_refused","message":"Checks failed","checks":[{"message":"login expired"},{"message":"folder missing"}]}}"#.to_vec()
                ))
            ),
            Outcome::Refused("Checks failed (login expired; folder missing)".into())
        );
        // Partial ok:false replies and exited readiness preserve Core's reason.
        assert_eq!(
            start_response(
                "coder",
                false,
                Ok((
                    200,
                    br#"{"ok":false,"reason":"No managed account configured"}"#.to_vec()
                ))
            ),
            Outcome::Refused("No managed account configured".into())
        );
        assert_eq!(
            start_response(
                "coder",
                false,
                Ok((
                    200,
                    br#"{"ok":true,"session":"coder","already_existed":false,"ready":"exited","reason":"CLI exited 1"}"#.to_vec()
                ))
            ),
            Outcome::Refused("CLI exited 1".into())
        );

        // Explicit outcome_unknown, unstructured 5xx, and transport failures stay Unknown.
        for reply in [
            Ok((
                504,
                br#"{"detail":{"code":"outcome_unknown","message":"timed out"}}"#.to_vec(),
            )),
            Ok((500, Vec::new())),
            Ok((500, b"plain text error".to_vec())),
            Ok((502, Vec::new())),
            Ok((504, Vec::new())),
            Err(()),
        ] {
            assert_eq!(start_response("coder", false, reply), Outcome::Unknown);
        }
    }

    #[test]
    fn stop_reports_only_what_core_confirmed_for_this_session() {
        let stop = |body: &str| stop_response("coder", Ok((200, body.as_bytes().to_vec())));
        assert_eq!(
            stop(r#"{"ok":true,"session":"coder"}"#),
            ActionOutcome::Done("Stopped coder.".into())
        );
        assert_eq!(
            stop(r#"{"ok":false,"session":"coder"}"#),
            ActionOutcome::Done("No session was running for coder.".into())
        );
        assert_eq!(
            stop(r#"{"ok":true,"session":"coder","cleaned_up":true}"#),
            ActionOutcome::Done("Cleared the previous session record for coder.".into())
        );
        for body in [
            "{}",
            r#"{"ok":true,"session":"other"}"#,
            r#"{"ok":false,"session":"coder","cleaned_up":true}"#,
        ] {
            assert_eq!(stop(body), ActionOutcome::Unknown);
        }
    }

    #[test]
    fn stop_and_restart_responses_distinguish_done_refusals_and_ambiguous_5xx() {
        assert!(matches!(
            restart_response("coder", Ok((202, b"{}".to_vec()))),
            ActionOutcome::Restarting { id: None, .. }
        ));

        let changed = br#"{"detail":{"code":"registration_changed"}}"#.to_vec();
        assert!(matches!(
            restart_response("coder", Ok((409, changed))),
            ActionOutcome::RegistrationChanged(reason) if !reason.is_empty()
        ));
        assert_eq!(
            stop_response(
                "coder",
                Ok((
                    409,
                    b"{\"detail\":{\"message\":\"Registration changed\"}}".to_vec()
                ))
            ),
            ActionOutcome::Refused("Registration changed".into())
        );
        assert!(matches!(
            stop_response("coder", Ok((404, Vec::new()))),
            ActionOutcome::Refused(_)
        ));
        assert!(matches!(
            restart_response("coder", Ok((409, Vec::new()))),
            ActionOutcome::Refused(_)
        ));

        for reply in [
            Ok((500, Vec::new())),
            Ok((502, Vec::new())),
            Ok((504, Vec::new())),
            Err(()),
        ] {
            assert_eq!(
                stop_response("coder", reply.clone()),
                ActionOutcome::Unknown
            );
            assert_eq!(restart_response("coder", reply), ActionOutcome::Unknown);
        }
    }

    #[test]
    fn service_reason_rejects_body_exceeding_response_limit() {
        let oversized = format!(
            "{{\"detail\":\"{}\"}}",
            "x".repeat(crate::RESPONSE_LIMIT + 1)
        );
        assert_eq!(service_reason(oversized.as_bytes()), None);
    }
}
