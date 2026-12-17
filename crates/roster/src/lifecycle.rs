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
    /// The request may have started the agent. Check before trying again.
    Unknown,
}

impl Outcome {
    /// A short user-facing result for a terminal pane that connects automatically.
    pub fn message(&self) -> String {
        match self {
            Self::Accepted(message) | Self::Refused(message) => message.clone(),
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
            Self::Refused(message) => message.clone(),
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
    /// Refused locally or by the provider, carrying the provider's reason when available.
    Refused(String),
    /// Could not confirm whether the action took effect.
    Unknown,
}

impl ActionOutcome {
    /// A short user-facing result, without private response diagnostics.
    pub fn message(&self) -> String {
        match self {
            Self::Done(message) | Self::Refused(message) => message.clone(),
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

/// Extract a sanitized one-line reason from a Core error response body.
pub(crate) fn service_reason(body: &[u8]) -> Option<String> {
    if body.is_empty() || body.len() > crate::RESPONSE_LIMIT || !crate::within_depth(body) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    let raw = value
        .get("detail")
        .and_then(|detail| {
            detail
                .get("message")
                .and_then(serde_json::Value::as_str)
                .or_else(|| detail.as_str())
        })
        .or_else(|| value.get("reason").and_then(serde_json::Value::as_str));
    start_reason(raw)
}

/// Whether an HTTP status represents a definite refusal rather than an
/// ambiguous server/gateway error whose effect cannot be confirmed.
fn is_refusal_status(status: u16) -> bool {
    status < 500 || status == 503
}

/// What a start reply means when the provider answered with a status and body,
/// or failed to answer. Preserves the service's refusal reason on explicit
/// refusals including `503 machine_unreachable`, while keeping ambiguous 5xx
/// responses (`500`/`502`/`504`) as `Outcome::Unknown`.
pub(crate) fn start_response(
    name: &str,
    resume: bool,
    reply: Result<(u16, Vec<u8>), ()>,
) -> Outcome {
    match reply {
        Ok((status, body)) if (200..300).contains(&status) => start_outcome(name, resume, Ok(body)),
        Ok((status, body)) if is_refusal_status(status) => {
            if let Some(reason) = service_reason(&body) {
                return Outcome::Refused(reason);
            }
            start_outcome(name, resume, Err(Some(status)))
        }
        Ok(_) | Err(()) => Outcome::Unknown,
    }
}

/// The outcome of a stop or restart reply: decode 2xx, use the service's reason
/// or `fallback(status)` on an explicit refusal, otherwise `Unknown`.
fn action_response(
    reply: Result<(u16, Vec<u8>), ()>,
    success: impl FnOnce(&[u8]) -> ActionOutcome,
    fallback: impl FnOnce(u16) -> String,
) -> ActionOutcome {
    match reply {
        Ok((status, body)) if (200..300).contains(&status) => success(&body),
        Ok((status, body)) if is_refusal_status(status) => {
            if let Some(reason) = service_reason(&body) {
                return ActionOutcome::Refused(reason);
            }
            ActionOutcome::Refused(fallback(status))
        }
        Ok(_) | Err(()) => ActionOutcome::Unknown,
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
        |_| ActionOutcome::Done(format!("Restarting {name}…")),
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
        session: String,
        already_existed: bool,
        ready: String,
        reason: Option<String>,
    }
    let Ok(reply) = serde_json::from_slice::<Reply>(&reply) else {
        return Outcome::Unknown;
    };
    if reply.session != name {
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
    if reply.already_existed {
        return Outcome::AlreadyRunning;
    }
    match reply.ready.as_str() {
        "not_waited" | "ready" | "waiting_for_human" | "timeout" => {
            Outcome::Accepted("Starting. Connecting once its terminal is ready.".into())
        }
        "inbox_only" => refused("This agent has no terminal to open."),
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

        // Ambiguous 5xx and transport failures never look like refusals.
        for reply in [
            Ok((500, b"{\"detail\":\"boom\"}".to_vec())),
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
            ActionOutcome::Done(_)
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
