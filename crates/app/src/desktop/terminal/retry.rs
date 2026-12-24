//! Attachment retry backoff and agent-restart state machine.

use super::{PROFILE_CHANGED, PROFILE_UNAVAILABLE, RUN_VIEW_ENDED, SIGN_IN_ENDED};
use agent_interface_roster::Restart;
use std::time::Instant;

/// Whether a remote stream that ended with this reason may be opened again
/// automatically: when its connection was lost, not when its agent exited or
/// the stream broke the protocol. Access also ends when a grant's renewal came
/// too late, and the service decides afresh at each open, so one it refuses
/// waits for a person. But a home that is stopping ends its terminals with this
/// reason too, and an open then could cost this machine its place in the
/// profile. So away from the home (`at_home`) a person decides.
pub(super) fn retries_after_end(reason: &str, at_home: bool) -> bool {
    use crate::view::remote::{ACCESS_ENDED, CONNECTION_LOST};
    reason == CONNECTION_LOST || (at_home && reason == ACCESS_ENDED)
}

/// Whether a remote stream that ended with this reason leaves its session
/// running: the pane lost its sight of it, whether or not it opens again by
/// itself.
pub(super) fn outlasts_end(reason: &str) -> bool {
    use crate::view::remote::{ACCESS_ENDED, CONNECTION_LOST};
    matches!(reason, CONNECTION_LOST | ACCESS_ENDED)
}

/// Whether a remote pane opens its stream again automatically: after a
/// transient loss, or after what a restart causes (`restarting`: its old
/// session's process exited, or its new session is not there yet) while
/// its agent restarts. Any other refusal waits for a person.
pub(super) fn reopens_remote(transient: bool, restarting: bool, restarts: &Restarts) -> bool {
    transient || (restarting && restarts.under_way())
}

/// Whether a pane shows its agent's restart. A remote pane shows it only
/// while its error, if any, is one it opens again by itself: any other
/// refusal is shown as it is, with Open again.
pub(super) fn follows_restart(
    remote: bool,
    error: bool,
    transient: bool,
    restarting: bool,
) -> bool {
    !remote || !error || transient || restarting
}

/// The stopped agent a pane offers to start: none while a refusal the pane
/// shows as it is interrupts its agent's restart, so the pane says what
/// went wrong instead of inviting a second start.
pub(super) fn startable<'a>(
    agent: Option<&'a str>,
    followed: bool,
    restarts: &Restarts,
) -> Option<&'a str> {
    agent.filter(|_| followed || !restarts.under_way())
}

/// Whether a remote pane says what went wrong instead of its pane's message:
/// a pane that shows no stopped agent and no restart.
pub(super) fn remote_failure(
    remote: bool,
    agent: Option<&str>,
    restart: Option<&RestartShown>,
) -> bool {
    remote && agent.is_none() && !matches!(restart, Some(RestartShown::Restarting { .. }))
}

/// How long a remote stream stays up before its loss retries at once again.
pub(super) const STABLE: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether a failed remote open may be tried again automatically: the home
/// or the agent's machine was unreachable or too slow (502, 503, 504), the
/// profile service did not answer or was restarting, or the connection closed or
/// timed out during the open. Refusals and protocol errors wait for a person,
/// except that an agent `awaited`, as one started here or listed running, has no
/// session yet (`not_found`) while it starts. One that the service failed at is
/// tried again too, and counted ([`Failures`]).
pub(super) fn retries_after_open(error: &std::io::Error, awaited: bool) -> bool {
    use std::io::ErrorKind::{
        BrokenPipe, ConnectionAborted, ConnectionRefused, ConnectionReset, HostUnreachable,
        NotConnected, NotFound, TimedOut, UnexpectedEof,
    };
    matches!(
        error.kind(),
        HostUnreachable
            | NotConnected
            | UnexpectedEof
            | ConnectionReset
            | ConnectionAborted
            | BrokenPipe
            | ConnectionRefused
            | NotFound
            | TimedOut
    ) || (awaited
        && agent_interface_roster::profiles::terminal::refusal_code(error) == Some("not_found"))
}

/// The remote opens in a row that the service itself failed at. It can be back
/// at any time, so each is tried again. Once may be chance; when one fails every
/// time, the pane also says why.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Failures(u8);

impl Failures {
    const SAID: u8 = 5;

    /// Count an open that ended with `error`, and say whether the service failed
    /// at it. Any other error begins the count anew. `seen` is whether this pane
    /// has shown this view of a run before: then its machine knows such views,
    /// and `unavailable` only means that the open took too long.
    pub(super) fn count(&mut self, error: &std::io::Error, seen: bool) -> bool {
        use agent_interface_roster::profiles::terminal::{failed, refusal_code};
        let failed = failed(error) || (seen && refusal_code(error) == Some("unavailable"));
        self.0 = if failed { self.0.saturating_add(1) } else { 0 };
        failed
    }

    /// Whether so many failed in a row that the pane says why.
    pub(super) fn said(self) -> bool {
        self.0 >= Self::SAID
    }
}

/// How often a lost attachment is tried again, in two-second refresh ticks:
/// at once, then half as often after each failure, up to a limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Retry {
    every: u32,
    left: u32,
}

impl Default for Retry {
    fn default() -> Self {
        Self { every: 1, left: 0 }
    }
}

impl Retry {
    /// Thirty seconds while shown, two minutes while hidden.
    const fn limit(shown: bool) -> u32 {
        if shown { 15 } else { 60 }
    }

    /// Count one tick; when an attempt is due, schedule the one after it.
    pub(super) fn due(&mut self, shown: bool) -> bool {
        if self.left > 0 {
            self.left -= 1;
            return false;
        }
        self.left = self.every - 1;
        self.every = (self.every * 2).min(Self::limit(shown));
        true
    }
}

/// What a pane shows of its agent's own restart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RestartShown {
    /// The old session is still attached: the terminal, with a small mark.
    Pending,
    /// The session ended: said in place of the stopped pane, without the
    /// launch buttons or the connection's error.
    Restarting { resume: bool },
    /// It failed: the stopped pane, with the service's reason.
    Failed(String),
}

/// What a pane does next for its agent's restart.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum RestartStep {
    Nothing,
    /// Try the saved attachment again at the next tick.
    Attach,
    /// Read the agent's inspection once to learn how this restart ended.
    Inspect(u64),
}

/// What became of a restart after it left the list. `at` is the roster read
/// it left in, or the newest one when it was answered ready.
#[derive(Clone, Debug, Default, PartialEq)]
enum Left {
    #[default]
    Nothing,
    /// The agent's inspection is being read.
    Asking { restart: Restart, at: Instant },
    /// It is ready: the pane tries its attachment. `tried` once an attempt
    /// has begun since.
    Ready {
        restart: Restart,
        at: Instant,
        tried: bool,
    },
}

/// One roster read that says whether the pane's agent is online.
#[derive(Clone, Debug, PartialEq)]
pub(in super::super) struct Observation {
    at: Instant,
    offline: bool,
    /// Its unfinished restart, which the list carries while it is under way.
    restart: Option<Restart>,
}

impl Observation {
    /// Agent `name` in the newest roster read. An agent the roster no longer
    /// lists, as once it is forgotten, is offline with no restart. None
    /// while the roster cannot be read, or cannot say what the agent's state
    /// is, which leaves a restart as it was.
    pub(in super::super) fn of(
        agents: &super::super::agent_status::LiveAgents,
        name: &str,
    ) -> Option<Self> {
        use super::super::components::AgentState;
        let at = agents.observed_at()?;
        if agents.absent(name) {
            return Some(Self {
                at,
                offline: true,
                restart: None,
            });
        }
        if agents.silence(name).is_some() {
            return None;
        }
        let status = agents.get(name);
        let offline = match status.state {
            AgentState::Unknown | AgentState::Unavailable => return None,
            state => state == AgentState::Offline,
        };
        Some(Self {
            at,
            offline,
            restart: status.restart.clone(),
        })
    }

    /// Whether this read is newer than `gone`.
    pub(super) fn is_since(&self, gone: Option<Instant>) -> bool {
        gone.is_none_or(|gone| self.at > gone)
    }

    /// Whether this read lists the agent running, and is newer than `gone`.
    pub(super) fn running_since(&self, gone: Option<Instant>) -> bool {
        !self.offline && self.is_since(gone)
    }
}

/// A failed restart's answer, as the pane keeps it.
#[derive(Clone, Debug, PartialEq)]
struct Kept {
    /// The service's reason, when it gave one.
    pub(super) reason: Option<String>,
    /// Whether a live session of this pane held it, as when nothing was
    /// stopped: that session's later end is then no error.
    held: bool,
}

/// A pane's view of its agent's own restart: from the roster's list and,
/// when the restart leaves the list, one read of the agent's inspection,
/// which says how it ended. Nothing is decided from when the terminal's
/// reader notices its session ended, and no timer assumes anything.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Restarts {
    /// The unfinished restart the list carries now.
    listed: Option<Restart>,
    left: Left,
    /// A failed answer, kept until the pane's next attach.
    failed: Option<Kept>,
    /// Whether a session this pane attached is attached now.
    live: bool,
    /// Whether its session ended while a restart was under way or after it
    /// failed, so its end is no error until another session attaches.
    quiet: bool,
    /// Whether the pane saw its session end since it first saw the listed
    /// restart.
    ended: bool,
    /// Whether it attached a session after that end: the replacement.
    renewed: bool,
}

impl Restarts {
    /// Follow one roster read, which a pane reads again on every frame.
    /// `gone` is whether the client of a session this pane attached has
    /// closed, whatever the service says of the restart.
    pub(super) fn list(&mut self, seen: &Observation, gone: bool) -> RestartStep {
        let step = self.follow(seen, gone);
        if gone && self.under_way() {
            self.quiet = true;
        }
        step
    }

    fn follow(&mut self, seen: &Observation, gone: bool) -> RestartStep {
        match (seen.restart.clone(), self.listed.take()) {
            (Some(listed), before) => {
                // A restart not listed before, or another one, is a new
                // sighting; a session that has already ended counts as seen
                // ending.
                if before.is_none_or(|before| before.id != listed.id) {
                    self.ended = gone;
                    self.renewed = false;
                }
                self.listed = Some(listed);
                self.left = Left::Nothing;
                self.failed = None;
                RestartStep::Nothing
            }
            // Its own inspection says how it ended, whatever the roster says of
            // the agent and whatever the terminal has noticed. The answer only
            // decides what a pane whose session ended shows.
            (None, Some(restart)) => match restart.id {
                Some(id) => {
                    self.left = Left::Asking {
                        restart,
                        at: seen.at,
                    };
                    RestartStep::Inspect(id)
                }
                None => RestartStep::Nothing,
            },
            (None, None) => {
                // A read after the ready answer that says offline with
                // nothing pending is a stop: today's pane, with its buttons.
                if let Left::Ready { at, .. } = &self.left
                    && seen.at > *at
                    && seen.offline
                {
                    self.left = Left::Nothing;
                }
                RestartStep::Nothing
            }
        }
    }

    /// How restart `id` ended, from the agent's inspection; none when it
    /// could not be read. `newest` is when the roster the pane follows was
    /// last read, so only a later read can undo a ready answer, and `gone`
    /// whether the client of the session this pane attached has closed.
    pub(super) fn inspected(
        &mut self,
        id: u64,
        answer: Option<&Restart>,
        newest: Option<Instant>,
        gone: bool,
    ) -> RestartStep {
        // An answer for a read no longer asked changes nothing at all.
        if !matches!(&self.left, Left::Asking { restart, .. } if restart.id == Some(id)) {
            return RestartStep::Nothing;
        }
        let held = self.live && !gone;
        let step = self.answered(id, answer, newest, held);
        // An end that came while the restart was under way stays quiet, even
        // when the pane hears of it only after the answer.
        if gone && !self.under_way() {
            self.quiet = true;
        }
        step
    }

    fn answered(
        &mut self,
        id: u64,
        answer: Option<&Restart>,
        newest: Option<Instant>,
        held: bool,
    ) -> RestartStep {
        let Left::Asking { restart, at } = &self.left else {
            return RestartStep::Nothing;
        };
        let (restart, at) = (restart.clone(), newest.unwrap_or(*at).max(*at));
        self.left = Left::Nothing;
        // A later restart than the one that left says nothing of it.
        let answer = answer.filter(|answer| answer.id == Some(id));
        let phase = answer.and_then(|answer| answer.phase.as_deref());
        // Any other step while it is pending, a step this version does not
        // know included, is still under way.
        let pending = !matches!(phase, Some("ready" | "failed"))
            && answer.and_then(|answer| answer.status.as_deref()) == Some("pending");
        match phase {
            // The pane already attached a session after the old one ended:
            // that is the replacement, so the restart is over.
            Some("ready") if self.renewed => RestartStep::Nothing,
            _ if pending && self.renewed => RestartStep::Nothing,
            Some("ready") => {
                self.left = Left::Ready {
                    restart,
                    at,
                    tried: false,
                };
                RestartStep::Attach
            }
            // Shown as restarting, with a ready restart's ways out.
            _ if pending => {
                self.left = Left::Ready {
                    restart,
                    at,
                    tried: false,
                };
                RestartStep::Nothing
            }
            Some("failed") => {
                self.failed = Some(Kept {
                    reason: answer
                        .and_then(|answer| answer.result.as_ref())
                        .and_then(|result| result.reason.clone())
                        .filter(|reason| !reason.trim().is_empty()),
                    held,
                });
                RestartStep::Nothing
            }
            _ => RestartStep::Nothing,
        }
    }

    /// Whether a restart is under way, so an ended session is no error.
    pub(super) fn under_way(&self) -> bool {
        self.listed.is_some() || self.left != Left::Nothing
    }

    /// Whether the session's end is no error: it ended, or may end, as part
    /// of a restart.
    pub(super) fn quiet(&self) -> bool {
        self.under_way() || self.quiet || self.held()
    }

    /// Whether a live session of this pane holds a failed answer.
    fn held(&self) -> bool {
        self.failed.as_ref().is_some_and(|kept| kept.held)
    }

    /// Whether the pane's printed error is no error: any while the restart
    /// is under way, and its old session's `end` once it is over. An error
    /// of an attach or a window switch shows once the restart is over.
    fn hides(&self, end: bool) -> bool {
        self.under_way() || (end && (self.quiet || self.held()))
    }

    /// The pane begins an attempt to attach. Showing another window of the
    /// session it shows (`switch`) is none.
    pub(super) fn attempting(&mut self, switch: bool) {
        if switch {
            return;
        }
        if let Left::Ready { tried, .. } = &mut self.left {
            *tried = true;
        }
    }

    /// An attempt to attach failed. A ready restart whose new session
    /// cannot be attached is today's pane, with its buttons.
    /// Its error says nothing typed of whether the session is there, so it
    /// is no sign that the session ended.
    pub(super) fn attach_failed(&mut self) {
        if matches!(self.left, Left::Ready { tried: true, .. }) {
            self.left = Left::Nothing;
        }
    }

    /// The pane attached a session. Another window of the session it shows
    /// (`switch`) is no new session and changes nothing.
    pub(super) fn connected(&mut self, switch: bool) {
        if switch {
            return;
        }
        // A session attached: no ended one is shown any more.
        self.quiet = false;
        // Finishing a replacement attach satisfies a ready answer. If the
        // inspection is still in flight, let its matching reply decide:
        // the service can report a failure even after a client attached.
        if let Left::Ready { tried, .. } = &self.left
            && (*tried || self.ended)
        {
            self.left = Left::Nothing;
        }
        self.renewed |= self.ended;
        // A failed answer belongs to the session attached when it came, or
        // to none: it never carries to another one.
        self.failed = None;
        self.live = true;
    }

    /// The person starts the agent: the reason kept from its restart is
    /// over. An ended session stays quiet until the next attach.
    pub(super) fn launched(&mut self) {
        self.failed = None;
    }

    /// The pane's session ended.
    pub(super) fn disconnected(&mut self) {
        self.ended = true;
        self.live = false;
        if self.under_way() || self.held() {
            self.quiet = true;
        }
    }

    /// What to show, given whether a session is attached and shown.
    pub(super) fn shown(&self, attached: bool) -> Option<RestartShown> {
        let asking = matches!(self.left, Left::Asking { .. });
        if attached {
            // While its inspection is read, the pane keeps what it showed.
            return (self.listed.is_some() || asking).then_some(RestartShown::Pending);
        }
        let left = match &self.left {
            Left::Asking { restart, .. } | Left::Ready { restart, .. } => Some(restart),
            Left::Nothing => None,
        };
        match self.listed.as_ref().or(left) {
            Some(restart) => Some(RestartShown::Restarting {
                resume: restart.resume == Some(true),
            }),
            None => self
                .failed
                .as_ref()
                .and_then(|kept| kept.reason.clone())
                .map(RestartShown::Failed),
        }
    }
}

/// The agent's latest restart, from one read of its inspection; none when it
/// cannot be read.
pub(super) fn latest_restart(
    connection: agent_interface_roster::profiles::Connection,
    name: &str,
) -> Option<Restart> {
    agent_interface_roster::profiles::runtime_context::inspect(connection, name, None)
        .ok()
        .and_then(|inspection| inspection.agent.restart)
}

/// What a pane whose session is not shown says under its last output.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Ended {
    /// The connection's failure, in the attention colour.
    pub(super) error: Option<String>,
    pub(super) message: String,
    /// The restart failure or a separate profile verification problem.
    pub(super) reason: Option<String>,
    /// Whether it offers Resume and Start new.
    pub(super) launch: bool,
}

/// `agent` names the pane's stopped agent; `saved` is whether the pane has a
/// saved attachment.
/// `quiet` is whether `error` is no error, as while its agent restarts.
fn ended(
    error: &str,
    agent: Option<&str>,
    saved: bool,
    sign_in_ended: bool,
    restart: Option<&RestartShown>,
    quiet: bool,
) -> Ended {
    let restarting = match restart {
        Some(RestartShown::Restarting { resume }) => Some(*resume),
        _ => None,
    };
    let message = match (restarting, agent, saved) {
        (Some(false), ..) => "Restarting into a fresh session…".into(),
        (Some(true), ..) => "Restarting and resuming its conversation…".into(),
        (None, Some(name), _) => format!("{name} is not running."),
        (None, None, true) if sign_in_ended => SIGN_IN_ENDED.into(),
        (None, None, true) if error == RUN_VIEW_ENDED => {
            "A run's view lasts about 30 minutes after its output ends.".into()
        }
        (None, None, true) => "Waiting for this session. Reconnecting automatically.".into(),
        (None, None, false) => "Could not start this terminal’s shell.".into(),
    };
    Ended {
        // A stopped agent is not an error, nor is a restart's old session ending.
        error: (agent.is_none() && !sign_in_ended && !quiet).then(|| error.into()),
        message,
        reason: match restart {
            Some(RestartShown::Failed(reason)) if agent.is_some() => Some(reason.clone()),
            Some(RestartShown::Restarting { .. })
                if matches!(error, PROFILE_UNAVAILABLE | PROFILE_CHANGED) =>
            {
                Some(error.into())
            }
            _ => None,
        },
        launch: agent.is_some() && restarting.is_none(),
    }
}

/// What a pane draws of its session's end and its agent's restart.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Drawn {
    /// Under the last output, once the session is not shown.
    pub(super) ended: Option<Ended>,
    /// The "Restart pending" mark over the terminal.
    pub(super) pending: bool,
    /// Whether the terminal leaves its ended session's message unpainted.
    pub(super) quiet_end: bool,
}

/// `attached` is whether the pane shows a session whose client has not
/// closed, whatever its error says; `error` is what the pane prints, and
/// `end` whether that is its session's end rather than an attach's error.
pub(super) fn drawn(
    restarts: &Restarts,
    error: Option<&str>,
    end: bool,
    attached: bool,
    agent: Option<&str>,
    saved: bool,
    sign_in_ended: bool,
) -> Drawn {
    let restart = restarts.shown(attached);
    let quiet = restarts.quiet();
    // While a session is attached its errors print as today.
    let hide = !attached && restarts.hides(end);
    Drawn {
        ended: error.map(|error| ended(error, agent, saved, sign_in_ended, restart.as_ref(), hide)),
        pending: restart == Some(RestartShown::Pending),
        quiet_end: quiet,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_remote_pane_retries_only_a_transient_loss() {
        use std::io::ErrorKind;
        for at_home in [true, false] {
            let retries = |reason| retries_after_end(reason, at_home);
            assert!(retries(crate::view::remote::CONNECTION_LOST));
            // Core also says so when a grant was renewed too late, and a home
            // that stops says so to every other machine.
            assert_eq!(retries(crate::view::remote::ACCESS_ENDED), at_home);
            assert!(!retries("Invalid remote terminal response"));
            assert!(!retries(crate::view::remote::PROCESS_EXITED));
        }
        let refused = |kind, code: &str| {
            std::io::Error::new(
                kind,
                agent_interface_roster::profiles::terminal::Refused {
                    code: code.into(),
                    reason: format!("Refused ({code})"),
                },
            )
        };
        for kind in [
            ErrorKind::HostUnreachable,
            ErrorKind::NotConnected,
            ErrorKind::UnexpectedEof,
            ErrorKind::ConnectionReset,
            ErrorKind::ConnectionRefused,
            ErrorKind::TimedOut,
        ] {
            assert!(retries_after_open(&kind.into(), false), "{kind:?}");
        }
        for kind in [
            ErrorKind::Other,
            ErrorKind::PermissionDenied,
            ErrorKind::AddrNotAvailable,
            ErrorKind::InvalidData,
        ] {
            assert!(!retries_after_open(&kind.into(), false), "{kind:?}");
        }
        // Only an agent this pane started, with no session yet, is waited for.
        assert!(!retries_after_open(
            &refused(ErrorKind::Other, "not_found"),
            false
        ));
        assert!(retries_after_open(
            &refused(ErrorKind::Other, "not_found"),
            true
        ));
        for code in ["forbidden", "invalid_request"] {
            assert!(
                !retries_after_open(&refused(ErrorKind::Other, code), true),
                "{code}"
            );
        }
        for kind in [
            ErrorKind::Other,
            ErrorKind::PermissionDenied,
            ErrorKind::AddrNotAvailable,
        ] {
            assert!(!retries_after_open(&kind.into(), true), "{kind:?}");
        }
    }

    /// The service's restart frames, in order, as its fixtures give them.
    fn frames(name: &str) -> Vec<Restart> {
        let path = format!(
            "{}/../roster/src/profiles/runs/fixtures/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let frames: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        frames
            .into_iter()
            .map(|frame| serde_json::from_value(frame["data"].clone()).unwrap())
            .collect()
    }

    /// The list's item for a frame: carried only while the restart is under way.
    fn listed(frame: &Restart) -> Option<Restart> {
        let under_way = !matches!(frame.phase.as_deref(), Some("ready" | "stopped" | "failed"));
        under_way.then(|| Restart {
            result: None,
            ..frame.clone()
        })
    }

    /// The roster read `tick` reads after the first.
    fn at(tick: u64) -> Instant {
        static FIRST: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *FIRST.get_or_init(Instant::now) + Duration::from_secs(tick)
    }

    fn seen(tick: u64, offline: bool, restart: Option<Restart>) -> Observation {
        Observation {
            at: at(tick),
            offline,
            restart,
        }
    }

    const PIPE: &str = "writing to control client: Broken pipe (os error 32)";

    /// What a bound agent's pane says once its session ended.
    fn stopped(restarts: &Restarts, offline: bool) -> Ended {
        let agent = offline.then_some("builder");
        drawn(restarts, Some(PIPE), true, false, agent, true, false)
            .ended
            .unwrap()
    }

    fn not_running(reason: Option<String>) -> Ended {
        Ended {
            error: None,
            message: "builder is not running.".into(),
            reason,
            launch: true,
        }
    }

    /// What the pane draws while its session is attached and shown.
    fn live(restarts: &Restarts) -> Drawn {
        drawn(restarts, None, false, true, None, true, false)
    }

    /// A restart listed as `frames` while the pane's session is attached,
    /// then dropped from a read that says `offline` while a session is
    /// still `attached` or not: the step it gives.
    fn dropped(
        restarts: &mut Restarts,
        frames: &[&Restart],
        offline: bool,
        attached: bool,
    ) -> RestartStep {
        for (tick, frame) in (0..).zip(frames) {
            restarts.list(&seen(tick, false, listed(frame)), false);
        }
        restarts.list(&seen(frames.len() as u64, offline, None), !attached)
    }

    #[test]
    fn a_failed_restart_ends_in_the_stopped_pane_with_its_reason() {
        let frames = frames("stream-agent-restart-failed");
        let reason = frames[1].result.as_ref().unwrap().reason.clone();
        // The session had already ended when the answer came.
        let mut restarts = Restarts::default();
        restarts.connected(false);
        assert_eq!(
            dropped(&mut restarts, &[&frames[0]], true, false),
            RestartStep::Inspect(14)
        );
        restarts.disconnected();
        assert_eq!(
            restarts.inspected(14, Some(&frames[1]), None, false),
            RestartStep::Nothing
        );
        assert_eq!(stopped(&restarts, true), not_running(reason.clone()));
        // The old session's end stays quiet under the stopped pane.
        assert!(
            drawn(
                &restarts,
                Some(PIPE),
                true,
                false,
                Some("builder"),
                true,
                false
            )
            .quiet_end
        );
        assert_eq!(stopped(&restarts, false).error, None);
        // Attaching a session again clears it.
        restarts.connected(false);
        assert_eq!(stopped(&restarts, true).reason, None);
        assert!(!live(&restarts).quiet_end);
        // A long reason is shown whole, as given; an empty one is none.
        for (given, shown) in [
            (Some("the runtime's own record: ".repeat(40)), true),
            (Some("  ".into()), false),
        ] {
            let mut failed = frames[1].clone();
            failed.result.as_mut().unwrap().reason = given.clone();
            let mut restarts = Restarts::default();
            dropped(&mut restarts, &[&frames[0]], true, false);
            restarts.disconnected();
            restarts.inspected(14, Some(&failed), None, false);
            assert_eq!(stopped(&restarts, true).reason, given.filter(|_| shown));
        }
    }

    #[test]
    fn the_old_clients_end_is_kept_apart_from_the_services_restart() {
        let fresh = frames("stream-agent-restart-fresh");
        let today = Ended {
            error: Some(PIPE.into()),
            message: "Waiting for this session. Reconnecting automatically.".into(),
            reason: None,
            launch: false,
        };
        // The session ended before the first list showed the restart: that
        // end counts, so a ready answer needs no further attach.
        let mut restarts = Restarts::default();
        restarts.connected(false);
        restarts.disconnected();
        restarts.list(&seen(0, false, listed(&fresh[3])), true);
        assert_eq!(
            restarts.list(&seen(1, false, None), true),
            RestartStep::Inspect(12)
        );
        restarts.attempting(false);
        restarts.connected(false);
        assert_eq!(
            restarts.inspected(12, Some(&fresh[4]), None, false),
            RestartStep::Nothing
        );
        assert!(!restarts.under_way());
        restarts.disconnected();
        assert_eq!(stopped(&restarts, false), today);
        // The inspection can instead fail after a short-lived replacement
        // attaches and dies. Show the reason for that restart.
        let failed = frames("stream-agent-restart-failed");
        let mut restarts = Restarts::default();
        restarts.connected(false);
        restarts.list(&seen(0, false, listed(&failed[0])), false);
        restarts.disconnected();
        assert_eq!(
            restarts.list(&seen(1, true, None), true),
            RestartStep::Inspect(14)
        );
        restarts.connected(false);
        restarts.disconnected();
        restarts.inspected(14, Some(&failed[1]), None, true);
        assert_eq!(
            stopped(&restarts, true),
            not_running(failed[1].result.as_ref().unwrap().reason.clone())
        );
        // An answer that ends the restart after the old client closed but
        // before the pane heard of it: that end stays quiet.
        let mut restarts = Restarts::default();
        restarts.connected(false);
        restarts.list(&seen(0, false, listed(&fresh[1])), false);
        assert_eq!(
            restarts.list(&seen(1, false, None), false),
            RestartStep::Inspect(12)
        );
        restarts.inspected(12, None, None, true);
        restarts.disconnected();
        assert_eq!(stopped(&restarts, false).error, None);
        // A failed window switch over a live window: still attached, so the
        // terminal keeps its mark, no restart is said over it and the
        // switch's error prints as today.
        let mut restarts = Restarts::default();
        restarts.connected(false);
        restarts.list(&seen(0, false, listed(&fresh[1])), false);
        let shown = drawn(
            &restarts,
            Some("window gone"),
            false,
            true,
            None,
            true,
            false,
        );
        assert!(shown.pending);
        assert_eq!(
            shown.ended.and_then(|ended| ended.error).as_deref(),
            Some("window gone")
        );
    }
}
