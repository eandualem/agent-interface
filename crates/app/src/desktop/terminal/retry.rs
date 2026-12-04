//! Attachment retry backoff and agent-restart state machine.

use super::{PROFILE_CHANGED, PROFILE_UNAVAILABLE, RUN_VIEW_ENDED};
use agent_interface_roster::Restart;
use std::time::Instant;

/// Whether a remote stream that ended with this reason may be opened again
/// automatically: only when its connection was lost, not when its access
/// ended, its agent exited or the stream broke the protocol.
pub(super) fn retries_after_end(reason: &str) -> bool {
    reason == crate::view::remote::CONNECTION_LOST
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
/// or the agent's machine was unreachable (503), the profile service did not
/// answer or was restarting, or the connection closed or timed out during the
/// open. Refusals and protocol errors wait for a person, except that an agent
/// this pane `launched` has no session yet (`not_found`) while it starts.
pub(super) fn retries_after_open(error: &std::io::Error, launched: bool) -> bool {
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
    ) || (launched
        && agent_interface_roster::profiles::terminal::refusal_code(error) == Some("not_found"))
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
    /// while the roster cannot be read, or lists the agent in a state it
    /// cannot place, which leaves a restart as it was.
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
    pub(super) fn attach_failed(&mut self, switch: bool) {
        if switch {
            return;
        }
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
    sign_in: bool,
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
        (None, None, true) if sign_in => "This sign-in has ended.".into(),
        (None, None, true) if error == RUN_VIEW_ENDED => {
            "A run's view lasts about 30 minutes after its output ends.".into()
        }
        (None, None, true) => "Waiting for this session. Reconnecting automatically.".into(),
        (None, None, false) => "Could not start this terminal’s shell.".into(),
    };
    Ended {
        // A stopped agent is not an error, nor is a restart's old session ending.
        error: (agent.is_none() && !sign_in && !quiet).then(|| error.into()),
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
    sign_in: bool,
) -> Drawn {
    let restart = restarts.shown(attached);
    let quiet = restarts.quiet();
    // While a session is attached its errors print as today.
    let hide = !attached && restarts.hides(end);
    Drawn {
        ended: error.map(|error| ended(error, agent, saved, sign_in, restart.as_ref(), hide)),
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
        assert!(retries_after_end(crate::view::remote::CONNECTION_LOST));
        assert!(!retries_after_end("Invalid remote terminal response"));
        assert!(!retries_after_end(crate::view::remote::ACCESS_ENDED));
        assert!(!retries_after_end(crate::view::remote::PROCESS_EXITED));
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

    #[test]
    fn a_lost_attachment_is_retried_less_often_until_it_is_shown_again() {
        let mut retry = Retry::default();
        let attempts = |retry: &mut Retry, ticks: u32, shown: bool| {
            (0..ticks).filter(|_| retry.due(shown)).count()
        };
        // Ticks 0, 1, 3, 7 and 15, then every 15 ticks.
        assert_eq!(attempts(&mut retry, 16, true), 5);
        assert_eq!(attempts(&mut retry, 30, true), 2);
        // Hidden, the gap keeps growing to 60 ticks.
        assert_eq!(attempts(&mut retry, 200, false), 5);
        assert_eq!(attempts(&mut Retry::default(), 1, false), 1);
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

    fn restarting() -> Ended {
        Ended {
            error: None,
            message: "Restarting into a fresh session…".into(),
            reason: None,
            launch: false,
        }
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
    fn a_fresh_restart_reads_as_restarting_from_start_to_attach() {
        let frames = frames("stream-agent-restart-fresh");
        let mut restarts = Restarts::default();
        restarts.connected(false);
        // The old session is attached until the restart stops it.
        assert_eq!(
            restarts.list(&seen(0, false, listed(&frames[0])), false),
            RestartStep::Nothing
        );
        assert!(live(&restarts).pending);
        restarts.disconnected();
        // It ended: whether the roster still says online or already offline,
        // the pane says it restarts, with no error and no launch buttons.
        for (tick, frame) in (1..).zip(&frames[1..4]) {
            for offline in [false, true] {
                restarts.list(&seen(tick, offline, listed(frame)), true);
                assert_eq!(
                    stopped(&restarts, offline),
                    restarting(),
                    "{:?}",
                    frame.phase
                );
            }
        }
        // It leaves the list: the one inspection says how it ended, and the
        // pane keeps saying it restarts meanwhile.
        assert_eq!(
            restarts.list(&seen(5, false, listed(&frames[4])), true),
            RestartStep::Inspect(12)
        );
        assert_eq!(stopped(&restarts, false), restarting());
        // Ready: the pane tries its attachment at once, still restarting.
        assert_eq!(
            restarts.inspected(12, Some(&frames[4]), Some(at(5)), false),
            RestartStep::Attach
        );
        restarts.list(&seen(6, false, None), true);
        assert_eq!(stopped(&restarts, false), restarting());
        restarts.connected(false);
        assert_eq!(
            live(&restarts),
            Drawn {
                ended: None,
                pending: false,
                quiet_end: false,
            }
        );
    }

    #[test]
    fn a_remote_agent_s_restart_reads_as_restarting_and_reopens_its_stream() {
        use crate::view::remote::PROCESS_EXITED;
        let ended = |restarts: &Restarts, error: &str, end: bool| {
            drawn(
                restarts,
                Some(error),
                end,
                false,
                Some("builder"),
                true,
                false,
            )
            .ended
            .unwrap()
        };
        // With no restart, an exited process waits for a person, and a
        // remote pane that shows no stopped agent says what went wrong.
        assert!(!reopens_remote(false, true, &Restarts::default()));
        assert!(reopens_remote(true, false, &Restarts::default()));
        assert!(remote_failure(true, None, None));
        // A remote pane shows a restart only while its error, if any, is one
        // it opens again by itself; any other refusal shows as it is.
        assert!(follows_restart(false, true, false, false));
        assert!(follows_restart(true, false, false, false));
        assert!(follows_restart(true, true, true, false));
        assert!(follows_restart(true, true, false, true));
        assert!(!follows_restart(true, true, false, false));
        let fresh = frames("stream-agent-restart-fresh");
        let mut restarts = Restarts::default();
        // The remote stream opens, as every open of it does.
        restarts.attempting(false);
        restarts.connected(false);
        restarts.list(&seen(0, false, listed(&fresh[0])), false);
        assert!(live(&restarts).pending);
        // The old session ends: its stream says the process exited.
        restarts.disconnected();
        restarts.list(&seen(1, true, listed(&fresh[1])), true);
        assert_eq!(ended(&restarts, PROCESS_EXITED, true), restarting());
        assert!(reopens_remote(false, true, &restarts));
        // Any other refusal still waits for a person.
        assert!(!reopens_remote(false, false, &restarts));
        // It is shown as it is, with no start while the restart goes on;
        // a stopped agent that does not restart still offers its start.
        assert_eq!(startable(Some("builder"), false, &restarts), None);
        assert!(remote_failure(true, None, None));
        assert_eq!(startable(Some("builder"), true, &restarts), Some("builder"));
        assert_eq!(
            startable(Some("builder"), false, &Restarts::default()),
            Some("builder")
        );
        // It says it restarts, whether or not the roster says it stopped.
        let shown = restarts.shown(false);
        assert!(!remote_failure(true, None, shown.as_ref()));
        assert_eq!(
            drawn(
                &restarts,
                Some(PROCESS_EXITED),
                true,
                false,
                None,
                true,
                false
            )
            .ended,
            Some(restarting())
        );
        // An open before the new session is up fails and changes nothing.
        restarts.attempting(false);
        restarts.attach_failed(false);
        assert_eq!(
            ended(&restarts, "not_found: no session", false),
            restarting()
        );
        // Ready: the pane opens the new session's stream.
        assert_eq!(
            restarts.list(&seen(2, false, listed(&fresh[4])), true),
            RestartStep::Inspect(12)
        );
        assert_eq!(
            restarts.inspected(12, Some(&fresh[4]), Some(at(2)), true),
            RestartStep::Attach
        );
        assert!(reopens_remote(false, true, &restarts));
        restarts.attempting(false);
        restarts.connected(false);
        assert_eq!(
            live(&restarts),
            Drawn {
                ended: None,
                pending: false,
                quiet_end: false,
            }
        );
        // Once it is over, an exited process waits for a person again.
        assert!(!reopens_remote(false, true, &restarts));
        // A failed restart ends in the stopped pane with the service's reason.
        let failed = frames("stream-agent-restart-failed");
        let reason = failed[1].result.as_ref().unwrap().reason.clone();
        let mut restarts = Restarts::default();
        restarts.attempting(false);
        restarts.connected(false);
        restarts.list(&seen(0, false, listed(&failed[0])), false);
        restarts.disconnected();
        assert_eq!(
            restarts.list(&seen(1, true, None), true),
            RestartStep::Inspect(14)
        );
        restarts.inspected(14, Some(&failed[1]), None, true);
        assert!(!reopens_remote(false, true, &restarts));
        assert_eq!(ended(&restarts, PROCESS_EXITED, true), not_running(reason));
    }

    #[test]
    fn a_roster_that_cannot_say_keeps_a_pending_restart() {
        let frames = frames("stream-agent-restart-fresh");
        let agents = super::super::super::agent_status::LiveAgents::default();
        assert_eq!(
            Observation::of(&agents, "builder"),
            None,
            "nothing read yet"
        );
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update(br#"{"items":[{"name":"builder","state":"some future state"}]}"#);
        agents.update(snapshot.clone());
        // Listed in a state the pane cannot place: nothing either way.
        assert_eq!(Observation::of(&agents, "builder"), None);
        // A roster that can no longer be read says nothing of anyone.
        snapshot.unavailable();
        let past = || {
            Instant::now()
                .checked_sub(super::super::super::agent_status::TOLERANCE + Duration::from_secs(1))
                .expect("the host has run longer than the tolerance")
        };
        snapshot.observed_at = Some(past());
        agents.update(snapshot);
        for name in ["builder", "missing"] {
            assert_eq!(Observation::of(&agents, name), None, "{name}");
        }
        // A read that succeeded but is past its tolerance says no one left.
        let mut stale = agent_interface_roster::Snapshot::default();
        stale.update(br#"{"items":[]}"#);
        stale.observed_at = Some(past());
        agents.update(stale);
        assert!(!agents.absent("builder"));
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, false, listed(&frames[1])), true);
        // The pane is given no read, so the restart stays pending.
        assert_eq!(stopped(&restarts, false), restarting());
    }

    #[test]
    fn a_forgotten_agent_leaving_the_roster_is_read_once_and_shows_todays_pane() {
        use crate::roster::content::tests::{Reply, provider};
        let frames = frames("stream-agent-restart-failed");
        let agents = super::super::super::agent_status::LiveAgents::default();
        let mut restarts = Restarts::default();
        // Its restart is listed, then a fresh list no longer has the agent.
        read(&agents, &mut restarts, 0, "busy", &frames[0], false);
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update(br#"{"items":[]}"#);
        snapshot.observed_at = Some(at(1));
        agents.update(snapshot);
        let gone = Observation::of(&agents, "builder").unwrap();
        assert!(gone.offline && gone.restart.is_none());
        assert_eq!(restarts.list(&gone, true), RestartStep::Inspect(14));
        // Its inspection is not found: today's pane.
        let (_directory, connection, server) = provider(
            "forgotten",
            vec![Reply {
                status: 404,
                ..Reply::ok("/api/agents/builder/inspect", serde_json::json!({}))
            }],
        );
        let answer = latest_restart(connection, "builder");
        server.join().unwrap();
        restarts.inspected(14, answer.as_ref(), agents.observed_at(), false);
        assert!(!restarts.under_way());
        // The desktop names no stopped agent it does not list: the pane says
        // it waits for the session, with no error and no launch buttons, as
        // today for an agent the roster does not know.
        assert_eq!(
            stopped(&restarts, false),
            Ended {
                error: None,
                message: "Waiting for this session. Reconnecting automatically.".into(),
                reason: None,
                launch: false,
            }
        );
    }

    #[test]
    fn a_pending_restart_seen_late_still_reads_as_restarting() {
        let frames = frames("stream-agent-restart-fresh");
        let mut restarts = Restarts::default();
        // The session ended before any list showed the restart: today's pane.
        restarts.list(&seen(0, false, None), true);
        assert_eq!(stopped(&restarts, false).error.as_deref(), Some(PIPE));
        restarts.list(&seen(1, true, None), true);
        assert_eq!(stopped(&restarts, true), not_running(None));
        // The first list that shows it pending switches the pane.
        restarts.list(&seen(2, true, listed(&frames[2])), true);
        assert_eq!(stopped(&restarts, true), restarting());
        // Its end is read once and a ready answer reattaches.
        assert_eq!(
            restarts.list(&seen(3, false, None), true),
            RestartStep::Inspect(12)
        );
        assert_eq!(
            restarts.inspected(12, Some(&frames[4]), Some(at(3)), false),
            RestartStep::Attach
        );
    }

    #[test]
    fn a_ready_restart_never_leaves_the_pane_stuck() {
        let frames = frames("stream-agent-restart-fresh");
        let ready = |restarts: &mut Restarts| {
            assert_eq!(
                dropped(restarts, &[&frames[3]], true, false),
                RestartStep::Inspect(12)
            );
            restarts.disconnected();
            assert_eq!(stopped(restarts, true), restarting());
            assert_eq!(
                restarts.inspected(12, Some(&frames[4]), Some(at(1)), false),
                RestartStep::Attach
            );
            // The same read again, as every frame gives it, changes nothing.
            restarts.list(&seen(1, true, None), true);
            assert_eq!(stopped(restarts, true), restarting());
        };
        // A later read that says online: it keeps trying to attach.
        let mut restarts = Restarts::default();
        ready(&mut restarts);
        restarts.list(&seen(2, false, None), true);
        assert_eq!(stopped(&restarts, false), restarting());
        // A later read that says offline, as when the new session ended
        // before the pane reached it: today's stopped pane with its buttons.
        let mut restarts = Restarts::default();
        ready(&mut restarts);
        restarts.list(&seen(2, true, None), true);
        assert_eq!(stopped(&restarts, true), not_running(None));
        // An attempt to attach that begins after the answer and fails:
        // today's pane at once, without waiting for another read.
        let mut restarts = Restarts::default();
        ready(&mut restarts);
        restarts.attach_failed(false);
        assert_eq!(
            stopped(&restarts, true),
            restarting(),
            "no attempt has begun"
        );
        restarts.attempting(false);
        restarts.attach_failed(false);
        assert_eq!(stopped(&restarts, true), not_running(None));
    }

    #[test]
    fn a_read_given_while_the_inspection_is_asked_does_not_undo_its_ready_answer() {
        let frames = frames("stream-agent-restart-fresh");
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, true, listed(&frames[3])), true);
        assert_eq!(
            restarts.list(&seen(1, true, None), true),
            RestartStep::Inspect(12)
        );
        // A newer offline read lands while the inspection is read.
        restarts.list(&seen(2, true, None), true);
        // The roster the pane follows has read T2 by the time the answer comes.
        assert_eq!(
            restarts.inspected(12, Some(&frames[4]), Some(at(2)), false),
            RestartStep::Attach
        );
        // Every frame gives that read again: the pane still waits to attach.
        restarts.list(&seen(2, true, None), true);
        assert_eq!(stopped(&restarts, true), restarting());
        // Only a read after the ready answer says it ended: today's pane.
        restarts.list(&seen(3, true, None), true);
        assert_eq!(stopped(&restarts, true), not_running(None));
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
    fn a_failed_restart_whose_session_lives_on_is_an_ordinary_terminal() {
        let frames = frames("stream-agent-restart-failed");
        let reason = frames[1].result.as_ref().unwrap().reason.clone();
        // Nothing was stopped: the old session is still attached and shown.
        let mut restarts = Restarts::default();
        restarts.connected(false);
        assert_eq!(
            dropped(&mut restarts, &[&frames[0]], false, true),
            RestartStep::Inspect(14)
        );
        assert!(
            live(&restarts).pending,
            "the read keeps what the pane showed"
        );
        restarts.inspected(14, Some(&frames[1]), None, false);
        let shown = live(&restarts);
        assert!(!shown.pending && shown.ended.is_none());
        assert!(!restarts.under_way());
        // The answer came before the reader saw the session close: when it
        // then ends, the stopped pane carries the reason, with no pipe.
        restarts.disconnected();
        assert_eq!(stopped(&restarts, true), not_running(reason));
        assert_eq!(stopped(&restarts, false).error, None);
    }

    #[test]
    fn a_restart_that_left_the_list_is_read_however_far_it_got() {
        let fresh = frames("stream-agent-restart-fresh");
        // Never seen past waiting for its turn: the read decides, nothing is
        // assumed.
        let mut restarts = Restarts::default();
        restarts.connected(false);
        assert_eq!(
            dropped(&mut restarts, &[&fresh[0]], false, true),
            RestartStep::Inspect(12)
        );
        // Seen stopping, then dropped before the reader saw the session close.
        let mut restarts = Restarts::default();
        restarts.connected(false);
        assert_eq!(
            dropped(&mut restarts, &[&fresh[0], &fresh[1]], false, true),
            RestartStep::Inspect(12)
        );
        assert!(live(&restarts).quiet_end);
        restarts.disconnected();
        assert_eq!(stopped(&restarts, false), restarting());
    }

    #[test]
    fn every_restart_leaving_the_list_is_read_and_a_window_switch_changes_nothing() {
        let fresh = frames("stream-agent-restart-fresh");
        // A pane opened while the restart is listed, then its first attach.
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, false, listed(&fresh[1])), false);
        restarts.connected(false);
        assert_eq!(
            restarts.list(&seen(1, false, None), false),
            RestartStep::Inspect(12)
        );
        // Another restart listed in its place is read by its own number.
        let mut restarts = Restarts::default();
        restarts.connected(false);
        restarts.list(&seen(0, false, listed(&fresh[1])), false);
        restarts.disconnected();
        restarts.connected(false);
        let next = Restart {
            id: Some(13),
            ..fresh[1].clone()
        };
        restarts.list(&seen(1, false, listed(&next)), false);
        assert_eq!(
            restarts.list(&seen(2, false, None), false),
            RestartStep::Inspect(13)
        );
        // Showing another window of the same session changes nothing, even
        // after an end was seen.
        let mut restarts = Restarts::default();
        restarts.connected(false);
        restarts.list(&seen(0, false, listed(&fresh[1])), false);
        restarts.disconnected();
        let before = restarts.clone();
        restarts.attempting(true);
        restarts.connected(true);
        restarts.attach_failed(true);
        assert_eq!(restarts, before);
        assert_eq!(
            restarts.list(&seen(1, false, None), false),
            RestartStep::Inspect(12)
        );
    }

    #[test]
    fn a_first_attach_while_the_inspection_is_read_keeps_it() {
        let failed = frames("stream-agent-restart-failed");
        let fresh = frames("stream-agent-restart-fresh");
        let reason = failed[1].result.as_ref().unwrap().reason.clone();
        // The restart leaves the list before the pane's first attach, which
        // then reaches the old session: the read and its failed answer stay.
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, false, listed(&failed[0])), false);
        assert_eq!(
            restarts.list(&seen(1, false, None), false),
            RestartStep::Inspect(14)
        );
        restarts.connected(false);
        assert_eq!(
            restarts.inspected(14, Some(&failed[1]), None, false),
            RestartStep::Nothing
        );
        restarts.disconnected();
        assert_eq!(stopped(&restarts, true), not_running(reason));
        assert_eq!(stopped(&restarts, false).error, None);
        // A ready answer stays too, until a session attaches after an end.
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, false, listed(&fresh[3])), false);
        assert_eq!(
            restarts.list(&seen(1, false, None), false),
            RestartStep::Inspect(12)
        );
        restarts.connected(false);
        assert_eq!(
            restarts.inspected(12, Some(&fresh[4]), Some(at(1)), false),
            RestartStep::Attach
        );
        restarts.disconnected();
        assert_eq!(stopped(&restarts, false), restarting());
        restarts.connected(false);
        assert!(!restarts.under_way());
    }

    #[test]
    fn an_attach_that_fails_without_reaching_its_session_is_no_end() {
        let failed = frames("stream-agent-restart-failed");
        let reason = failed[1].result.as_ref().unwrap().reason.clone();
        // The first attach fails before it reaches tmux, as when the
        // workspace profile is unavailable; the same session then attaches.
        // The read under way and its failed answer stay.
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, false, listed(&failed[0])), false);
        assert_eq!(
            restarts.list(&seen(1, false, None), false),
            RestartStep::Inspect(14)
        );
        restarts.attempting(false);
        restarts.attach_failed(false);
        restarts.connected(false);
        restarts.inspected(14, Some(&failed[1]), None, false);
        restarts.disconnected();
        assert_eq!(stopped(&restarts, true), not_running(reason));
        // A pane that never attached: its attach error during the restart
        // latches nothing, so once the restart is over it shows as today.
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, false, listed(&failed[0])), false);
        restarts.attempting(false);
        restarts.attach_failed(false);
        let profile_error = drawn(
            &restarts,
            Some(PROFILE_UNAVAILABLE),
            false,
            false,
            None,
            true,
            false,
        );
        assert_eq!(
            profile_error.ended,
            Some(Ended {
                reason: Some(PROFILE_UNAVAILABLE.into()),
                ..restarting()
            })
        );
        restarts.list(&seen(1, false, None), false);
        restarts.inspected(14, None, None, false);
        assert_eq!(stopped(&restarts, false).error.as_deref(), Some(PIPE));
    }

    #[test]
    fn only_an_attach_after_the_ready_answer_or_after_an_end_ends_it() {
        let fresh = frames("stream-agent-restart-fresh");
        let ready = |restarts: &mut Restarts, before_answer: bool| {
            restarts.list(&seen(0, false, listed(&fresh[3])), false);
            assert_eq!(
                restarts.list(&seen(1, false, None), false),
                RestartStep::Inspect(12)
            );
            if before_answer {
                restarts.attempting(false);
            }
            restarts.inspected(12, Some(&fresh[4]), Some(at(1)), false);
        };
        // An attach begun before the answer completes after it: it may be
        // the old session, so the restart stays, and that session's close
        // reads as restarting, without the pipe.
        let mut restarts = Restarts::default();
        ready(&mut restarts, true);
        restarts.connected(false);
        assert!(restarts.under_way());
        restarts.disconnected();
        assert_eq!(stopped(&restarts, false), restarting());
        // One begun after the answer ends it.
        let mut restarts = Restarts::default();
        ready(&mut restarts, false);
        restarts.attempting(false);
        restarts.connected(false);
        assert!(!restarts.under_way());
        // As does one after an end.
        let mut restarts = Restarts::default();
        ready(&mut restarts, true);
        restarts.disconnected();
        restarts.connected(false);
        assert!(!restarts.under_way());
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

    #[test]
    fn an_answer_to_a_read_no_longer_asked_changes_nothing() {
        let failed = frames("stream-agent-restart-failed");
        let mut restarts = Restarts::default();
        restarts.connected(false);
        restarts.list(&seen(0, false, listed(&failed[0])), false);
        assert_eq!(
            restarts.list(&seen(1, false, None), false),
            RestartStep::Inspect(14)
        );
        // Another read's answer, even once the client closed, changes nothing.
        let before = restarts.clone();
        assert_eq!(
            restarts.inspected(13, Some(&failed[1]), None, true),
            RestartStep::Nothing
        );
        assert_eq!(restarts, before);
        // Once answered, the same answer again changes nothing either.
        restarts.inspected(14, Some(&failed[1]), None, false);
        let before = restarts.clone();
        assert_eq!(
            restarts.inspected(14, Some(&failed[1]), None, true),
            RestartStep::Nothing
        );
        assert_eq!(restarts, before);
    }

    #[test]
    fn a_kept_failure_never_hides_an_attach_or_window_switch_error() {
        let failed = frames("stream-agent-restart-failed");
        // The failed answer came while the old session was attached.
        let mut restarts = Restarts::default();
        restarts.connected(false);
        restarts.list(&seen(0, false, listed(&failed[0])), false);
        restarts.list(&seen(1, false, None), false);
        restarts.inspected(14, Some(&failed[1]), None, false);
        // A window switch that fails over it prints its error.
        let switch = drawn(
            &restarts,
            Some("window gone"),
            false,
            true,
            None,
            true,
            false,
        );
        assert_eq!(
            switch.ended.and_then(|ended| ended.error).as_deref(),
            Some("window gone")
        );
        // Its session ended, quietly; an attach that then fails prints its
        // error.
        restarts.disconnected();
        assert_eq!(stopped(&restarts, false).error, None);
        restarts.attempting(false);
        restarts.attach_failed(false);
        let attach = drawn(
            &restarts,
            Some("no such session"),
            false,
            false,
            None,
            true,
            false,
        );
        assert_eq!(
            attach.ended.and_then(|ended| ended.error).as_deref(),
            Some("no such session")
        );
    }

    #[test]
    fn a_kept_failure_ends_at_any_attach_that_is_not_a_window_switch() {
        let failed = frames("stream-agent-restart-failed");
        let reason = failed[1].result.as_ref().unwrap().reason.clone();
        // A pane that never attached: the failure shows on its stopped pane,
        // and with no client of its own ended nothing is quiet.
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, true, listed(&failed[0])), false);
        restarts.list(&seen(1, true, None), false);
        restarts.inspected(14, Some(&failed[1]), None, false);
        assert_eq!(stopped(&restarts, true), not_running(reason.clone()));
        assert!(!restarts.quiet());
        // Its attach error prints; an attach started elsewhere clears the
        // failure, and that session's crash shows as today.
        restarts.attempting(false);
        restarts.attach_failed(false);
        let attach = drawn(
            &restarts,
            Some("no such session"),
            false,
            false,
            None,
            true,
            false,
        );
        assert_eq!(
            attach.ended.and_then(|ended| ended.error).as_deref(),
            Some("no such session")
        );
        restarts.connected(false);
        assert_eq!(stopped(&restarts, true), not_running(None));
        restarts.disconnected();
        assert_eq!(stopped(&restarts, false).error.as_deref(), Some(PIPE));
        // Held by the attached session: a window switch keeps it and that
        // session's end is quiet.
        let mut restarts = Restarts::default();
        restarts.connected(false);
        restarts.list(&seen(0, false, listed(&failed[0])), false);
        restarts.list(&seen(1, false, None), false);
        restarts.inspected(14, Some(&failed[1]), None, false);
        restarts.connected(true);
        restarts.disconnected();
        assert_eq!(stopped(&restarts, true), not_running(reason));
        assert_eq!(stopped(&restarts, false).error, None);
        // The next attach clears it, and a crash of the session it attached
        // shows as today.
        restarts.connected(false);
        assert_eq!(stopped(&restarts, true), not_running(None));
        restarts.disconnected();
        assert_eq!(stopped(&restarts, false).error.as_deref(), Some(PIPE));
    }

    #[test]
    fn a_pending_restart_in_a_step_not_known_is_still_under_way() {
        let fresh = frames("stream-agent-restart-fresh");
        let answer = |status: &str| Restart {
            phase: Some("a later step".into()),
            status: Some(status.into()),
            ..fresh[2].clone()
        };
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, false, listed(&fresh[2])), true);
        restarts.list(&seen(1, false, None), true);
        restarts.inspected(12, Some(&answer("pending")), Some(at(1)), true);
        assert_eq!(stopped(&restarts, false), restarting());
        // It has the ready restart's ways out: a later offline read.
        restarts.list(&seen(2, true, None), true);
        assert!(!restarts.under_way());
        // Finished in a step not known: today's pane.
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, false, listed(&fresh[2])), true);
        restarts.list(&seen(1, true, None), true);
        restarts.inspected(12, Some(&answer("completed")), None, true);
        assert_eq!(stopped(&restarts, true), not_running(None));
    }

    #[test]
    fn a_ready_answers_attach_and_a_launch_end_what_the_restart_kept() {
        let fresh = frames("stream-agent-restart-fresh");
        let failed = frames("stream-agent-restart-failed");
        let today = Ended {
            error: Some(PIPE.into()),
            message: "Waiting for this session. Reconnecting automatically.".into(),
            reason: None,
            launch: false,
        };
        // Opened after the old session stopped: no end was seen, and the
        // attach begun after the ready answer reaches the replacement.
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, true, listed(&fresh[3])), false);
        assert_eq!(
            restarts.list(&seen(1, true, None), false),
            RestartStep::Inspect(12)
        );
        restarts.inspected(12, Some(&fresh[4]), Some(at(1)), false);
        restarts.attempting(false);
        restarts.connected(false);
        assert!(!restarts.under_way());
        restarts.disconnected();
        assert_eq!(stopped(&restarts, false), today);
        // After a failed restart the person starts the agent: its new
        // session's later end carries no old reason and shows as today.
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, false, listed(&failed[0])), false);
        restarts.list(&seen(1, true, None), false);
        restarts.connected(false);
        restarts.inspected(14, Some(&failed[1]), None, false);
        restarts.launched();
        restarts.connected(false);
        restarts.disconnected();
        assert_eq!(stopped(&restarts, false), today);
        assert_eq!(stopped(&restarts, true), not_running(None));
        // A launch from the stopped pane of a failed restart: until a session
        // attaches, the old session's end stays quiet and its reason is gone.
        let mut restarts = Restarts::default();
        restarts.connected(false);
        restarts.list(&seen(0, false, listed(&failed[0])), false);
        restarts.list(&seen(1, true, None), true);
        restarts.disconnected();
        restarts.inspected(14, Some(&failed[1]), None, false);
        restarts.launched();
        assert_eq!(stopped(&restarts, true), not_running(None));
        assert_eq!(stopped(&restarts, false).error, None);
        assert!(drawn(&restarts, Some(PIPE), true, false, None, true, false).quiet_end);
        restarts.connected(false);
        assert!(!live(&restarts).quiet_end);
    }

    #[test]
    fn a_restart_that_leaves_the_list_after_its_replacement_attached_is_still_read() {
        let fresh = frames("stream-agent-restart-fresh");
        let failed = frames("stream-agent-restart-failed");
        // The replacement attached while the list still said starting.
        let reattached = |frames: &[Restart]| {
            let mut restarts = Restarts::default();
            restarts.connected(false);
            restarts.list(&seen(0, false, listed(&frames[0])), false);
            restarts.disconnected();
            restarts.list(&seen(1, false, listed(&frames[0])), true);
            restarts.connected(false);
            restarts
        };
        // A ready answer: the attached session is the replacement, so the
        // restart is over and a later end shows as today.
        let mut restarts = reattached(&fresh);
        assert_eq!(
            restarts.list(&seen(2, false, None), false),
            RestartStep::Inspect(12)
        );
        assert_eq!(
            restarts.inspected(12, Some(&fresh[4]), Some(at(2)), false),
            RestartStep::Nothing
        );
        let shown = live(&restarts);
        assert!(!shown.pending && shown.ended.is_none() && !restarts.under_way());
        restarts.disconnected();
        assert_eq!(stopped(&restarts, false).error.as_deref(), Some(PIPE));
        // A failed answer after the replacement died: the stopped pane with
        // the service's reason, and no pipe.
        let mut restarts = reattached(&failed);
        assert_eq!(
            restarts.list(&seen(2, true, None), false),
            RestartStep::Inspect(14)
        );
        restarts.disconnected();
        restarts.inspected(14, Some(&failed[1]), None, false);
        let reason = failed[1].result.as_ref().unwrap().reason.clone();
        assert_eq!(stopped(&restarts, true), not_running(reason));
        assert_eq!(stopped(&restarts, false).error, None);
    }

    #[test]
    fn a_failed_restart_is_read_from_the_agents_inspection_once() {
        use crate::roster::content::tests::{Reply, provider};
        let reason = "the session ended before the agent reached its prompt";
        let (_directory, connection, server) = provider(
            "restart",
            vec![Reply::ok(
                "/api/agents/builder/inspect",
                serde_json::json!({
                    "name": "builder", "registration_id": "1234567890abcdef1234567890abcdef",
                    "runtime": "claude", "known": true, "online": false, "state": "offline",
                    "restart": {"id": 14, "status": "failed", "phase": "failed", "resume": false,
                        "completed_at": "2026-11-19T18:00:01Z", "result": {"reason": reason}}
                }),
            )],
        );
        let frames = frames("stream-agent-restart-failed");
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, false, listed(&frames[0])), true);
        let RestartStep::Inspect(id) = restarts.list(&seen(1, true, None), true) else {
            panic!("the inspection is read when the agent is offline");
        };
        let answer = latest_restart(connection, "builder");
        server.join().unwrap();
        assert_eq!(
            restarts.inspected(id, answer.as_ref(), None, false),
            RestartStep::Nothing
        );
        assert_eq!(stopped(&restarts, true), not_running(Some(reason.into())));
        // An inspection the service refuses, as when it fails or times out,
        // is today's pane, as is a forgotten agent's, which is not found.
        for status in [500, 404] {
            let (_directory, connection, server) = provider(
                "refused",
                vec![Reply {
                    status,
                    ..Reply::ok("/api/agents/builder/inspect", serde_json::json!({}))
                }],
            );
            let mut restarts = Restarts::default();
            restarts.list(&seen(0, false, listed(&frames[0])), true);
            restarts.list(&seen(1, true, None), true);
            let answer = latest_restart(connection, "builder");
            server.join().unwrap();
            assert_eq!(answer, None, "{status}");
            restarts.inspected(14, answer.as_ref(), None, false);
            assert_eq!(stopped(&restarts, true), not_running(None), "{status}");
        }
    }

    #[test]
    fn a_restart_that_ended_otherwise_is_todays_stopped_pane() {
        let frames = frames("stream-agent-restart-failed");
        // Stopped, unreadable, or a later restart than the one that left.
        for answer in [
            Some(Restart {
                phase: Some("stopped".into()),
                ..frames[1].clone()
            }),
            None,
            Some(Restart {
                id: Some(15),
                ..frames[1].clone()
            }),
        ] {
            let mut restarts = Restarts::default();
            restarts.list(&seen(0, false, listed(&frames[0])), true);
            restarts.list(&seen(1, true, None), true);
            restarts.inspected(14, answer.as_ref(), None, false);
            assert_eq!(stopped(&restarts, true), not_running(None), "{answer:?}");
        }
    }

    #[test]
    fn the_broken_pipe_is_shown_only_when_no_restart_is_under_way() {
        let fresh = frames("stream-agent-restart-fresh");
        let mut restarts = Restarts::default();
        // No restart: the roster still says online and the error shows as
        // today, in the pane and in the terminal.
        assert_eq!(
            drawn(&restarts, Some(PIPE), true, false, None, true, false),
            Drawn {
                ended: Some(Ended {
                    error: Some(PIPE.into()),
                    message: "Waiting for this session. Reconnecting automatically.".into(),
                    reason: None,
                    launch: false,
                }),
                pending: false,
                quiet_end: false,
            }
        );
        restarts.list(&seen(0, false, listed(&fresh[1])), true);
        let restarting = drawn(&restarts, Some(PIPE), true, false, None, true, false);
        assert_eq!(restarting.ended.unwrap().error, None);
        assert!(restarting.quiet_end && !restarting.pending);
        let resumed = frames("stream-agent-restart-resumed");
        let resuming = resumed
            .iter()
            .find(|frame| frame.phase.as_deref() == Some("stopping"))
            .unwrap();
        let mut restarts = Restarts::default();
        restarts.list(&seen(0, false, listed(resuming)), true);
        assert_eq!(
            stopped(&restarts, true).message,
            "Restarting and resuming its conversation…"
        );
    }

    /// One list from a stand-in service, applied to the pane's restart: the
    /// agent's state and, while under way, its restart as the list item
    /// carries it. Returns the pane's step and whether the list says offline.
    fn read(
        agents: &super::super::super::agent_status::LiveAgents,
        restarts: &mut Restarts,
        tick: u64,
        state: &str,
        frame: &Restart,
        attached: bool,
    ) -> (RestartStep, bool) {
        let restart = listed(frame).map(|restart| {
            serde_json::json!({"id": restart.id, "phase": restart.phase, "resume": restart.resume})
        });
        let body =
            serde_json::json!({"items": [{"name": "builder", "state": state, "restart": restart}]});
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update(body.to_string().as_bytes());
        snapshot.observed_at = Some(at(tick));
        agents.update(snapshot);
        let offline =
            agents.get("builder").state == super::super::super::components::AgentState::Offline;
        let seen = Observation::of(agents, "builder").unwrap();
        (restarts.list(&seen, !attached), offline)
    }

    #[test]
    fn a_stand_in_services_lists_drive_what_the_pane_draws_through_to_attach() {
        let frames = frames("stream-agent-restart-fresh");
        let agents = super::super::super::agent_status::LiveAgents::default();
        let mut restarts = Restarts::default();
        restarts.connected(false);
        let drawn_now = |restarts: &Restarts, error: Option<&str>, offline: bool| {
            drawn(
                restarts,
                error,
                true,
                error.is_none(),
                offline.then_some("builder"),
                true,
                false,
            )
        };
        // Asked for while it works: the attached terminal carries the mark.
        let (step, _) = read(&agents, &mut restarts, 0, "busy", &frames[0], true);
        assert_eq!(step, RestartStep::Nothing);
        let attached = drawn_now(&restarts, None, false);
        assert!(attached.pending && attached.quiet_end && attached.ended.is_none());
        // Stopping: the session ends while the list still says busy.
        read(&agents, &mut restarts, 1, "busy", &frames[1], true);
        restarts.disconnected();
        let ending = drawn_now(&restarts, Some(PIPE), false);
        assert_eq!(ending.ended, Some(restarting()));
        assert!(ending.quiet_end && !ending.pending);
        // Waiting and starting, offline: no error, no Resume or Start new.
        for tick in [2, 3] {
            let (_, offline) = read(
                &agents,
                &mut restarts,
                tick,
                "offline",
                &frames[tick as usize],
                false,
            );
            assert!(offline);
            assert_eq!(
                drawn_now(&restarts, Some(PIPE), true).ended,
                Some(restarting())
            );
        }
        // Ready: the list drops the restart and says the agent is busy again;
        // the one inspection answers ready.
        let (step, offline) = read(&agents, &mut restarts, 4, "busy", &frames[4], false);
        assert_eq!((step, offline), (RestartStep::Inspect(12), false));
        assert_eq!(
            drawn_now(&restarts, Some(PIPE), false).ended,
            Some(restarting())
        );
        let step = restarts.inspected(12, Some(&frames[4]), agents.observed_at(), false);
        assert_eq!(step, RestartStep::Attach);
        assert_eq!(
            drawn_now(&restarts, Some(PIPE), false).ended,
            Some(restarting())
        );
        // The pane attaches its new session.
        restarts.connected(false);
        assert_eq!(
            drawn_now(&restarts, None, false),
            Drawn {
                ended: None,
                pending: false,
                quiet_end: false,
            }
        );
    }
}
