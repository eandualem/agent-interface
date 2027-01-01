//! Team and Plans show one line per agent. A card follows its own starts,
//! stops and restarts here too. A line that a start left also goes once
//! the roster says that the agent runs, however it was started, that of a stop once
//! it knows how the agent is, and that of a restart once Core says that it worked.
//! A refusal because the registration changed stays even when the agent is gone.

use std::time::Instant;

use agent_interface_roster::{
    lifecycle,
    profiles::runtime_accounts::{RestartStatus, Restarted},
};
use gpui::{Div, ScrollHandle, div, prelude::*, relative};

use super::{TeamAgentAction, slow_start::still_starting};
use crate::desktop::{
    agent_status::{AgentState, LiveAgents},
    components::{Scrolling as _, Scrolls},
};

/// How a [`TeamAgentAction`] went.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Went {
    Worked,
    AlreadyRunning,
    Refused,
    RegistrationChanged,
    /// Core's answer does not say whether it took effect, or none came.
    Unconfirmed,
}

/// How a [`TeamAgentAction`] went, with the words for a place that shows one
/// agent alone.
pub(super) struct Outcome {
    pub went: Went,
    pub text: String,
    /// The number of the restart that Core took.
    pub restart: Option<i64>,
}

impl From<lifecycle::Outcome> for Outcome {
    fn from(outcome: lifecycle::Outcome) -> Self {
        let went = match &outcome {
            lifecycle::Outcome::Accepted(_) => Went::Worked,
            lifecycle::Outcome::AlreadyRunning => Went::AlreadyRunning,
            lifecycle::Outcome::Refused(_) => Went::Refused,
            lifecycle::Outcome::RegistrationChanged(_) => Went::RegistrationChanged,
            lifecycle::Outcome::Unknown => Went::Unconfirmed,
        };
        let text = outcome.roster_message();
        Self {
            went,
            text,
            restart: None,
        }
    }
}

impl From<lifecycle::ActionOutcome> for Outcome {
    fn from(outcome: lifecycle::ActionOutcome) -> Self {
        let went = match &outcome {
            lifecycle::ActionOutcome::Done(_) | lifecycle::ActionOutcome::Restarting { .. } => {
                Went::Worked
            }
            lifecycle::ActionOutcome::Refused(_) => Went::Refused,
            lifecycle::ActionOutcome::RegistrationChanged(_) => Went::RegistrationChanged,
            lifecycle::ActionOutcome::Unknown => Went::Unconfirmed,
        };
        let restart = match &outcome {
            lifecycle::ActionOutcome::Restarting { id, .. } => *id,
            _ => None,
        };
        let text = outcome.message();
        Self {
            went,
            text,
            restart,
        }
    }
}

/// How `action` went for `name`, among the lines of other agents.
fn words(action: TeamAgentAction, name: &str, went: Went, text: String) -> String {
    match went {
        Went::Worked if matches!(action, TeamAgentAction::Start { .. }) => action.pending(name),
        Went::Worked => text,
        Went::AlreadyRunning => format!("{name} is already running."),
        Went::Refused | Went::RegistrationChanged | Went::Unconfirmed => named(name, text),
    }
}

/// `text` with the agent it is about, `name`, unless it begins with that.
fn named(name: &str, text: String) -> String {
    let rest = text.strip_prefix(name);
    if rest.is_some_and(|rest| rest.starts_with([' ', ':', '\'', '’'])) {
        text
    } else {
        format!("{name}: {text}")
    }
}

/// What takes a line away by itself while its agent is listed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Until {
    /// The agent runs.
    Runs,
    /// It is known how the agent is.
    Known,
    /// Core says that the restart `id` worked. `asked` while the question is out.
    Restarted { id: i64, asked: bool },
    /// Stays while the registration is listed.
    Closed,
    /// Only dismissal or another request for this name replaces the refusal.
    RegistrationChanged,
}

/// What a read of the roster makes of a line.
enum Reading {
    Stays,
    Goes,
    /// The restart of this number has ended, and Core is to be asked how.
    Ended(i64),
}

/// The line of one agent.
pub(super) struct Notice {
    pub name: String,
    registration: Option<String>,
    /// What was asked for.
    action: TeamAgentAction,
    pub text: String,
    until: Until,
    /// When the answer came; none while the request is out. For a restart, also
    /// when Core last didn't say how it ended.
    answered: Option<Instant>,
}

impl Notice {
    /// Whether it is about the agent `name`, registered as `registration`. Only
    /// where one of the two registrations is not known does the name say so.
    fn is_of(&self, name: &str, registration: Option<&str>) -> bool {
        match (self.registration.as_deref(), registration) {
            (Some(own), Some(other)) => own == other,
            _ => self.name == name,
        }
    }

    /// Whether it still waits for the answer to `action`.
    fn answers(&self, action: TeamAgentAction) -> bool {
        self.action == action && self.answered.is_none()
    }

    /// What tells it from the other lines.
    pub fn key(&self) -> &str {
        self.registration.as_deref().unwrap_or(&self.name)
    }

    /// What the roster makes of it. Only a read that began after the answer says
    /// anything.
    fn reading(&self, agents: &LiveAgents) -> Reading {
        if self.until == Until::RegistrationChanged {
            return Reading::Stays;
        }
        let since = self.answered.zip(agents.asked_at());
        if since.is_none_or(|(answered, asked)| asked <= answered) {
            return Reading::Stays;
        }
        match agents.registered(&self.name) {
            // The roster cannot be read.
            None => return Reading::Stays,
            Some(false) => return Reading::Goes,
            Some(true) => {}
        }
        if !self.is_of(&self.name, agents.registration_id(&self.name).as_deref()) {
            return Reading::Goes;
        }
        let status = agents.known(&self.name);
        let sure = !status.stale && status.silence.is_none();
        let state = !matches!(status.state, AgentState::Unknown | AgentState::Unavailable);
        match self.until {
            Until::Runs if sure && status.online => Reading::Goes,
            Until::Known if sure && state => Reading::Goes,
            Until::Restarted { id, asked: false } => match &status.restart {
                // The roster lists a restart while it is under way. One without
                // a number may be this one.
                Some(listed) if listed.id.is_none_or(|own| i64::try_from(own) == Ok(id)) => {
                    Reading::Stays
                }
                _ => Reading::Ended(id),
            },
            _ => Reading::Stays,
        }
    }
}

/// The lines of one pane, in the order in which their agents were first acted on.
#[derive(Default)]
pub(super) struct Notices {
    lines: Vec<Notice>,
    scroll: ScrollHandle,
}

impl Notices {
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Notice> {
        self.lines.iter()
    }

    /// This pane is following a numbered restart, including while it asks how
    /// that restart ended. A second request would replace the line and its number.
    pub fn restarting(&self, name: &str, registration: Option<&str>) -> bool {
        self.lines.iter().any(|line| {
            matches!(line.until, Until::Restarted { .. }) && line.is_of(name, registration)
        })
    }

    /// The lines as `drawn`, one for each, in a box of their own: many together
    /// scroll in it and leave the view's list its room.
    pub fn boxed(&self, drawn: Vec<Div>) -> Option<Scrolls> {
        (!drawn.is_empty()).then(|| {
            div()
                .id("team-notices")
                .flex()
                .flex_col()
                .flex_shrink_0()
                .max_h(relative(0.4))
                .scrolls_y()
                .track_scroll(&self.scroll)
                .children(drawn)
        })
    }

    /// `action` was asked for.
    pub fn ask(&mut self, name: &str, registration: Option<String>, action: TeamAgentAction) {
        let own = |line: &Notice| {
            line.is_of(name, registration.as_deref())
                || (line.until == Until::RegistrationChanged && line.name == name)
        };
        let at = self.lines.iter().position(own).unwrap_or(self.lines.len());
        self.lines.retain(|line| !own(line));
        let notice = Notice {
            name: name.to_owned(),
            registration,
            action,
            text: action.pending(name),
            until: Until::Closed,
            answered: None,
        };
        self.lines.insert(at, notice);
        self.scroll.scroll_to_item(at);
    }

    /// The start of `name` is still unanswered, and its line says that it goes on.
    pub fn slow(&mut self, name: &str, resume: bool) {
        let mut lines = self.lines.iter_mut();
        let start = TeamAgentAction::Start { resume };
        if let Some(line) = lines.find(|line| line.name == name && line.answers(start)) {
            line.text = still_starting(name, resume);
        }
    }

    /// Only one request per name has a line. Its answer updates the pending line in
    /// place, unless the person closed it while waiting, or asked for a stop after a
    /// start: then the start's answer says nothing.
    pub fn answer(&mut self, name: &str, action: TeamAgentAction, outcome: Outcome, at: Instant) {
        let Some((index, line)) = self
            .lines
            .iter_mut()
            .enumerate()
            .find(|(_, line)| line.name == name && line.answers(action))
        else {
            return;
        };
        let Outcome {
            went,
            text,
            restart,
        } = outcome;
        line.text = words(action, name, went, text);
        line.until = match action {
            _ if went == Went::RegistrationChanged => Until::RegistrationChanged,
            TeamAgentAction::Start { .. } => Until::Runs,
            TeamAgentAction::Stop if went == Went::Worked => Until::Known,
            TeamAgentAction::Stop => Until::Closed,
            TeamAgentAction::Restart { .. } => {
                restart.map_or(Until::Closed, |id| Until::Restarted { id, asked: false })
            }
        };
        line.answered = Some(at);
        self.scroll.scroll_to_item(index);
    }

    pub fn dismiss(&mut self, key: &str) {
        self.lines.retain(|notice| notice.key() != key);
    }

    /// Take away the lines that the roster has gone past, and say whether any
    /// went, and of which restarts Core is to be asked how they ended, each by
    /// its agent and number. [`Self::ended`] takes the answer.
    pub fn read(&mut self, agents: &LiveAgents) -> (bool, Vec<(String, i64)>) {
        let before = self.lines.len();
        let mut ended = Vec::new();
        self.lines
            .retain_mut(|notice| match notice.reading(agents) {
                Reading::Stays => true,
                Reading::Goes => false,
                Reading::Ended(id) => {
                    notice.until = Until::Restarted { id, asked: true };
                    ended.push((notice.name.clone(), id));
                    true
                }
            });
        (self.lines.len() != before, ended)
    }

    /// Core was asked how the restart `id` of `name` ended, and `at` this time said
    /// `how`: none without an answer, and none in that where it no longer keeps the
    /// restart. A line closed or replaced meanwhile isn't touched.
    pub fn ended(
        &mut self,
        name: &str,
        id: i64,
        how: Option<Option<Restarted>>,
        at: Instant,
        agents: &LiveAgents,
    ) {
        let own = Until::Restarted { id, asked: true };
        let mut lines = self.lines.iter();
        let Some(line) = lines.position(|line| line.name == name && line.until == own) else {
            return;
        };
        let notice = &mut self.lines[line];
        let goes = match how {
            Some(Some(Restarted {
                status: RestartStatus::Completed,
                ..
            })) => true,
            Some(Some(Restarted {
                status: RestartStatus::Failed,
                result,
            })) => {
                let reason = lifecycle::start_reason(result.reason.as_deref());
                notice.until = Until::Closed;
                notice.text = match reason {
                    Some(reason) => named(name, reason),
                    None => format!("{name} couldn't be restarted."),
                };
                // A refusal that comes late, and in sight as any other.
                self.scroll.scroll_to_item(line);
                false
            }
            // How it ended isn't known. The line goes as that of a start does.
            Some(None) => {
                notice.until = Until::Runs;
                matches!(notice.reading(agents), Reading::Goes)
            }
            // The next read that begins after this asks again.
            Some(Some(Restarted {
                status: RestartStatus::Pending,
                ..
            }))
            | None => {
                notice.until = Until::Restarted { id, asked: false };
                notice.answered = Some(at);
                false
            }
        };
        if goes {
            self.lines.remove(line);
        }
    }
}

#[cfg(all(test, not(feature = "skip-views-tests")))]
pub(super) mod tests {
    mod dismissal;
    mod profiles;
    #[cfg(debug_assertions)]
    mod repeat;
    mod start;

    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Instant,
    };

    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::Snapshot;
    use gpui::{BorrowAppContext, Context};
    use serde_json::{Value, json};

    use crate::desktop::{
        agent_status::{self, Sources},
        design::tokens,
        views::{
            Data, TeamAgentAction, ViewPane,
            test_core::{BoundViewHarness, FakeCore, FakeReply},
        },
    };

    const WORKER: &str = "019a7b201f007a528b136c4d2e9f0a18";
    const HELPER: &str = "019a7b201f007a528b136c4d2e9f0a19";
    const COORD: &str = "019a7b201f007a528b136c4d2e9f0a17";
    const START: TeamAgentAction = TeamAgentAction::Start { resume: false };
    const RESTART: TeamAgentAction = TeamAgentAction::Restart { resume: false };
    /// Core's history of the restarts of `coord`, as it is asked for how one ended.
    const HISTORY: &str = "/api/agents/coord/restarts?limit=10&cursor=start";
    /// What a quick view has of the smallest window.
    pub(in crate::desktop::views) const SMALLEST: gpui::Size<gpui::Pixels> =
        gpui::size(gpui::px(320.), gpui::px(301.));
    /// The longest sentence known, without the agent's name.
    pub(in crate::desktop::views) const LONGEST: &str = "The tmux server that runs on this computer is of another version than its tmux \
         program, so the two cannot talk to each other. Close all agents, then open them again.";
    /// Each read of the roster asks for this once, and nothing else in these
    /// tests does. The agents Team reads for itself too.
    const ONCE_A_READ: &str = "/api/status/services";

    /// The lines the pane shows.
    pub(in crate::desktop::views) fn lines(pane: &ViewPane) -> Vec<String> {
        let texts = pane.team_notices.iter().map(|notice| notice.text.clone());
        texts.collect()
    }

    /// An agent as the roster lists it.
    pub(in crate::desktop::views) fn listed(name: &str, registration: &str, state: &str) -> Value {
        json!({
            "name": name, "registration_id": registration, "runtime": "codex",
            "state": state, "online": state != "offline"
        })
    }

    /// A read of the roster that was asked for at `asked`.
    pub(in crate::desktop::views) fn roster(asked: Instant, agents: &[Value]) -> Snapshot {
        let mut snapshot = Snapshot::default();
        snapshot.update(json!({ "items": agents }).to_string().as_bytes());
        snapshot.asked_at = Some(asked);
        snapshot
    }

    /// Take `snapshot` in, as one that the roster's worker read.
    pub(in crate::desktop::views) fn take(
        pane: &ViewPane,
        snapshot: Snapshot,
        cx: &mut Context<ViewPane>,
    ) {
        pane.agents.update(snapshot);
        cx.update_global::<Sources, _>(|_, _| {});
    }

    fn agents() -> [Value; 3] {
        [
            listed("coord", COORD, "idle"),
            listed("helper", HELPER, "offline"),
            listed("worker", WORKER, "offline"),
        ]
    }

    fn started(name: &str, already: bool) -> FakeReply {
        FakeReply::ok(json!({
            "ok": true, "session": name, "already_existed": already, "ready": "ready"
        }))
    }

    fn open(
        label: &str,
        setup: impl FnOnce(&FakeCore),
        cx: &mut gpui::TestAppContext,
    ) -> BoundViewHarness {
        let mut harness = BoundViewHarness::open(
            label,
            View::of(ViewKind::Team),
            |core| {
                let list = json!({ "items": agents(), "agents": agents() });
                core.route("GET", "/api/agents", FakeReply::ok(list));
                setup(core);
            },
            cx,
        );
        harness.wait_until(|pane, _| {
            matches!(pane.data, Some(Data::Team(_)))
                && pane.agents.registration_id("worker").is_some()
        });
        harness.draw();
        harness
    }

    /// [`open`], with no more reads of the roster than those the test takes in.
    fn open_still(
        label: &str,
        setup: impl FnOnce(&FakeCore),
        cx: &mut gpui::TestAppContext,
    ) -> BoundViewHarness {
        let harness = open(label, setup, cx);
        harness.read(|pane, _| pane.agents.stop_updates());
        harness
    }

    fn ask(harness: &mut BoundViewHarness, name: &str, action: TeamAgentAction) {
        harness.update(|pane, _, cx| pane.run_team_action(name.into(), None, action, cx));
    }

    fn answered(harness: &mut BoundViewHarness, name: &str) {
        harness.wait_until(|pane, _| !pane.team_actions_in_flight.contains(name));
        harness.draw();
    }

    fn read(harness: &mut BoundViewHarness, asked: Instant, agents: &[Value]) {
        harness.update(|pane, _, cx| take(pane, roster(asked, agents), cx));
    }

    /// A read asked for now, and what comes of it: a question it leads to has its
    /// answer after this.
    fn read_on(harness: &mut BoundViewHarness, agents: &[Value]) {
        read(harness, Instant::now(), agents);
        harness.visual.run_until_parked();
    }

    /// A read asked for at `asked` that has `name`, whose machine is out of reach.
    pub(in crate::desktop::views) fn silent(
        name: &str,
        registration: &str,
        asked: Instant,
    ) -> Snapshot {
        let mut agent = listed(name, registration, "unknown");
        agent["machine"] = json!({ "id": "other-machine", "name": "laptop" });
        let mut snapshot = roster(asked, &[agent]);
        let machines = json!({ "machines": [{
            "id": "other-machine", "name": "laptop", "home": false, "state": "offline"
        }] });
        snapshot.update_machines(Some(machines.to_string().as_bytes()));
        snapshot
    }

    /// `coord`, which runs, or doesn't.
    fn coord(state: &str) -> [Value; 1] {
        [listed("coord", COORD, state)]
    }

    /// The same while its restart `id` is under way.
    fn restarts(id: u64) -> [Value; 1] {
        let mut agent = listed("coord", COORD, "idle");
        agent["restart"] = json!({ "id": id, "phase": "stopping", "status": "pending" });
        [agent]
    }

    /// How Core's history says that the restart 7 stands.
    fn ended(status: &str, reason: Option<&str>) -> FakeReply {
        let restart = json!({ "id": 7, "status": status, "result": { "reason": reason } });
        FakeReply::ok(json!({ "items": [restart], "next_cursor": null }))
    }

    /// Core took the restart 7 of `coord`, and nothing was read since.
    fn restarting(label: &str, cx: &mut gpui::TestAppContext) -> BoundViewHarness {
        let taken = FakeReply::json(202, json!({ "id": 7, "status": "pending" }));
        restart_taken(label, taken, cx)
    }

    fn restart_taken(
        label: &str,
        taken: FakeReply,
        cx: &mut gpui::TestAppContext,
    ) -> BoundViewHarness {
        let path = "/api/agents/coord/restart";
        let mut harness = open_still(label, |core| core.enqueue("POST", path, taken), cx);
        ask(&mut harness, "coord", RESTART);
        answered(&mut harness, "coord");
        says(&harness, &[RESTARTING], "answered");
        harness
    }

    const RESTARTING: &str = "Restarting coord\u{2026}";

    /// How often Core was asked how a restart of `coord` ended.
    fn questions(harness: &BoundViewHarness) -> usize {
        let requests = harness.core.requests();
        requests.iter().filter(|req| req.path == HISTORY).count()
    }

    #[track_caller]
    fn says(harness: &BoundViewHarness, expected: &[&str], when: &str) {
        assert_eq!(harness.read(|pane, _| lines(pane)), expected, "{when}");
    }

    #[gpui::test]
    fn a_start_and_a_restart_name_the_agent_listed(cx: &mut gpui::TestAppContext) {
        let listed = ["agent_start_restart_registration_v1"];
        let list = json!({ "items": agents(), "agents": agents() });
        let mut harness = BoundViewHarness::open_on(
            FakeCore::start_listing("team-names", &listed),
            View::of(ViewKind::Team),
            |core| core.route("GET", "/api/agents", FakeReply::ok(list)),
            |pane, _, cx| pane.make_quick(cx),
            cx,
        );
        harness.wait_until(|pane, _| pane.agents.registration_id("worker").is_some());
        let since = harness.core.request_cursor();
        harness.update(|pane, _, cx| {
            pane.run_team_action("worker".into(), Some(WORKER.into()), START, cx);
            pane.run_team_action("coord".into(), Some(COORD.into()), RESTART, cx);
        });
        let start = harness.drive_until_request(since, "POST", "/api/agents/worker/start");
        let restart = harness.drive_until_request(since, "POST", "/api/agents/coord/restart");
        assert_eq!(start.json()["expected_registration_id"], WORKER);
        assert_eq!(restart.json()["expected_registration_id"], COORD);
        answered(&mut harness, "worker");
        answered(&mut harness, "coord");
        harness.finish();
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn each_agent_has_a_line_of_its_own(cx: &mut gpui::TestAppContext) {
        const FIRST: &str = "Its folder is gone.";
        const AGAIN: &str = "worker has no saved conversation.";
        let mut harness = open_still(
            "team-notice-each",
            |core| {
                let path = "/api/agents/helper/start";
                core.route("POST", path, started("helper", false));
            },
            cx,
        );
        // While one launch waits for Core, another agent can start.
        let path = "/api/agents/worker/start";
        let refused = |reason| FakeReply::refused(409, "start_refused", reason);
        let held = harness.core.enqueue_held("POST", path, refused(FIRST));
        harness.core.enqueue("POST", path, refused(AGAIN));
        let since = harness.core.request_cursor();
        ask(&mut harness, "worker", START);
        held.wait_arrived();
        let resume = TeamAgentAction::Start { resume: true };
        ask(&mut harness, "worker", resume);
        ask(&mut harness, "helper", START);
        answered(&mut harness, "helper");
        let pending = ["Starting worker…", "Starting helper…"];
        says(&harness, &pending, "pending");
        held.release();
        answered(&mut harness, "worker");
        assert_eq!(harness.posts(since), 2);
        let first = format!("worker: {FIRST}");
        says(&harness, &[&first, "Starting helper…"], "both");

        ask(&mut harness, "worker", START);
        answered(&mut harness, "worker");
        says(&harness, &[AGAIN, "Starting helper…"], "in its place");

        harness.click("team-notice-dismiss-worker");
        says(&harness, &["Starting helper…"], "its x");
        harness.finish();
    }

    /// The answer to the start comes first, and is none to the stop.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn an_agent_that_still_starts_can_be_stopped_in_team(cx: &mut gpui::TestAppContext) {
        let mut harness = open_still("team-stop-starting", |_| {}, cx);
        let path = "/api/agents/worker/start";
        let start = harness
            .core
            .enqueue_held("POST", path, started("worker", false));
        let path = format!("/api/agents/worker/stop?expected_registration_id={WORKER}");
        let stopped = FakeReply::ok(json!({ "ok": true, "session": "worker" }));
        let stop = harness.core.enqueue_held("POST", &path, stopped);
        ask(&mut harness, "worker", START);
        start.wait_arrived();
        read_on(&mut harness, &[listed("worker", WORKER, "idle")]);
        harness.draw();
        let since = harness.core.request_cursor();
        harness.click("team--worker-more");
        harness.click("team--worker-stop");
        // The question stands, and can be answered either way, also when nobody knows
        // any more how the agent is.
        let mut stale = listed("worker", WORKER, "idle");
        stale["state_source"] = json!("stale");
        read_on(&mut harness, &[stale.clone()]);
        harness.draw();
        harness.click("team--worker-stop-keep");
        let question = harness.visual.debug_bounds("team--worker-stop-confirm");
        assert!(question.is_none(), "kept");
        harness.click("team--worker-stop");
        let question = harness.visual.debug_bounds("team--worker-stop-confirm");
        assert!(question.is_none(), "not known to run");
        read_on(&mut harness, &[listed("worker", WORKER, "idle")]);
        harness.draw();
        harness.click("team--worker-stop");
        read_on(&mut harness, &[stale]);
        harness.draw();
        harness.click("team--worker-stop-confirm");
        harness.drive_until_request(since, "POST", &path);
        stop.wait_arrived();
        says(&harness, &["Stopping worker…"], "asked for");
        // Neither that the start takes long nor its answer is about the stop.
        let clock = harness.visual.executor();
        clock.advance_clock(std::time::Duration::from_secs(11));
        harness.visual.run_until_parked();
        says(&harness, &["Stopping worker…"], "the start takes long");
        ask(&mut harness, "worker", TeamAgentAction::Stop);
        ask(&mut harness, "worker", START);
        assert_eq!(harness.posts(since), 1, "one stop, and no second start");
        start.release();
        harness.wait_until(|pane, _| !pane.team_actions_in_flight.of("worker").start_is_out());
        says(&harness, &["Stopping worker…"], "the start is answered");
        stop.release();
        answered(&mut harness, "worker");
        says(&harness, &["Stopped worker."], "stopped");
        harness.finish();
    }

    /// In the smallest window the lines of six agents, one of them the longest
    /// there is, leave the list half of the room under the header.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn many_lines_leave_the_list_its_room_and_the_last_one_is_in_sight(
        cx: &mut gpui::TestAppContext,
    ) {
        const NAMES: [(&str, &str); 6] = [
            ("worker", "team-notice-dismiss-worker"),
            ("carpet", "team-notice-dismiss-carpet"),
            ("garden", "team-notice-dismiss-garden"),
            ("harbor", "team-notice-dismiss-harbor"),
            ("market", "team-notice-dismiss-market"),
            ("parcel", "team-notice-dismiss-parcel"),
        ];
        let mut harness = open_still(
            "team-notice-room",
            |core| {
                let list = NAMES.iter().zip(0x20..).map(|((name, _), id)| {
                    listed(
                        name,
                        &format!("019a7b201f007a528b136c4d2e9f0a{id:x}"),
                        "offline",
                    )
                });
                let list = Value::from_iter(list);
                let list = json!({ "items": list, "agents": list });
                core.route("GET", "/api/agents", FakeReply::ok(list));
                for (name, _) in NAMES {
                    let long = name == "carpet";
                    let reason = if long { LONGEST } else { "Its folder is gone." };
                    let refused = FakeReply::refused(409, "start_refused", reason);
                    core.route("POST", &format!("/api/agents/{name}/start"), refused);
                }
            },
            cx,
        );
        harness.visual.simulate_resize(SMALLEST);
        let header = gpui::px(tokens().size.quick_header);
        for (name, dismiss) in NAMES {
            ask(&mut harness, name, START);
            answered(&mut harness, name);
            let list = harness.visual.debug_bounds("team-rows").unwrap();
            let room = (SMALLEST.height - header) / 2.;
            assert!(list.size.height >= room, "{name}: {list:?}");
            let x = harness.visual.debug_bounds(dismiss).unwrap();
            let seen = x.top() >= header && x.bottom() <= list.top();
            assert!(seen, "{name}: {x:?} over {list:?}");
        }
        harness.finish();
    }

    #[gpui::test]
    fn only_a_read_that_began_after_the_answer_takes_a_starts_line_away(
        cx: &mut gpui::TestAppContext,
    ) {
        const REFUSED: &str = "worker does not fit the tmux that runs.";
        for (label, reply, answer) in [
            (
                "team-notice-refused",
                FakeReply::refused(409, "start_refused", REFUSED),
                REFUSED,
            ),
            (
                "team-notice-running",
                started("worker", true),
                "worker is already running.",
            ),
        ] {
            let path = "/api/agents/worker/start";
            let mut harness = open_still(label, |_| {}, cx);
            let held = harness.core.enqueue_held("POST", path, reply);
            let runs = [listed("worker", WORKER, "idle")];
            let before = Instant::now();
            ask(&mut harness, "worker", START);
            held.wait_arrived();
            read(&mut harness, Instant::now(), &runs);
            says(&harness, &["Starting worker…"], "the request is out");

            held.release();
            answered(&mut harness, "worker");
            says(&harness, &[answer], "answered");
            read(&mut harness, before, &runs);
            says(&harness, &[answer], "asked before the answer");
            read(&mut harness, Instant::now(), &runs);
            says(&harness, &[], "asked after the answer");
            harness.finish();
        }
    }

    #[gpui::test]
    fn a_starts_line_stays_until_the_agent_is_known_to_run(cx: &mut gpui::TestAppContext) {
        const REFUSED: &str = "worker does not fit the tmux that runs.";
        let mut harness = open_still(
            "team-notice-unknown",
            |core| {
                let refused = FakeReply::refused(409, "start_refused", REFUSED);
                core.route("POST", "/api/agents/worker/start", refused);
            },
            cx,
        );
        ask(&mut harness, "worker", START);
        answered(&mut harness, "worker");
        let now = Instant::now();

        let mut stale = listed("worker", WORKER, "busy");
        stale["state_source"] = "stale".into();
        read(&mut harness, now, &[stale]);
        says(&harness, &[REFUSED], "stale");

        let silent = silent("worker", WORKER, now);
        harness.update(|pane, _, cx| take(pane, silent, cx));
        let known = harness.read(|pane, _| pane.agents.known("worker"));
        assert!(known.online && !known.stale && known.silence.is_some());
        says(&harness, &[REFUSED], "silent");

        let mut failed = roster(now, &[listed("worker", WORKER, "idle")]);
        failed.unavailable();
        // Too old by now to be shown in place of the failure.
        failed.observed_at = None;
        harness.update(|pane, _, cx| take(pane, failed, cx));
        says(&harness, &[REFUSED], "failed");

        read(&mut harness, now, &[listed("worker", WORKER, "idle")]);
        says(&harness, &[], "it runs");
        harness.finish();
    }

    #[gpui::test]
    fn a_start_that_has_its_answer_asks_for_one_read(cx: &mut gpui::TestAppContext) {
        let runs = Arc::new(AtomicBool::new(false));
        let (start, listing) = (Arc::clone(&runs), runs);
        let mut harness = open(
            "team-notice-asks",
            move |core| {
                core.route_fn("POST", "/api/agents/worker/start", move |_| {
                    start.store(true, Ordering::Release);
                    started("worker", false)
                });
                core.route_fn("GET", "/api/agents", move |_| {
                    let runs = listing.load(Ordering::Acquire);
                    let state = if runs { "idle" } else { "offline" };
                    let list = [listed("worker", WORKER, state)];
                    FakeReply::ok(json!({ "items": list, "agents": list }))
                });
            },
            cx,
        );
        // With every window hidden while a read is out, the next one would come
        // 15 seconds after it, which is longer than this test waits.
        let machines = FakeReply::ok(json!({ "machines": [] }));
        let held = harness.core.enqueue_held("GET", ONCE_A_READ, machines);
        held.wait_arrived();
        harness.draw();
        let read = harness.read(|pane, _| pane.agents.observed_seq());
        let window = harness.window.window_id();
        harness
            .visual
            .update(|_, cx| agent_status::window_shown(window, Some(false), cx));
        held.release();
        harness.wait_until(|pane, _| pane.agents.observed_seq() > read);

        let since = harness.core.requests().len();
        ask(&mut harness, "worker", START);
        answered(&mut harness, "worker");
        harness.wait_until(|pane, _| lines(pane).is_empty());
        let requests = harness.core.requests().split_off(since);
        let reads = requests.iter().filter(|req| req.path == ONCE_A_READ);
        assert_eq!(reads.count(), 1);
        harness.finish();
    }

    #[gpui::test]
    fn a_stops_line_goes_once_the_agents_state_is_known(cx: &mut gpui::TestAppContext) {
        const STOPPED: &str = "Stopped coord.";
        let mut harness = open_still(
            "team-notice-stop",
            |core| {
                let stopped = json!({ "ok": true, "session": "coord" });
                core.route("POST", "/api/agents/coord/stop", FakeReply::ok(stopped));
            },
            cx,
        );
        for (after, when) in [
            (vec![], "no longer listed"),
            (vec![listed("coord", HELPER, "unknown")], "another agent"),
            (coord("offline").into(), "it stopped"),
            (coord("idle").into(), "it runs again"),
        ] {
            let before = Instant::now();
            read(&mut harness, before, &coord("idle"));
            ask(&mut harness, "coord", TeamAgentAction::Stop);
            answered(&mut harness, "coord");
            read(&mut harness, before, &coord("offline"));
            says(&harness, &[STOPPED], "asked before the answer");
            read(&mut harness, Instant::now(), &coord("unknown"));
            says(&harness, &[STOPPED], "unknown");
            let mut stale = coord("busy");
            stale[0]["state_source"] = "stale".into();
            read(&mut harness, Instant::now(), &stale);
            says(&harness, &[STOPPED], "stale");
            let silent = silent("coord", COORD, Instant::now());
            harness.update(|pane, _, cx| take(pane, silent, cx));
            says(&harness, &[STOPPED], "silent");

            read(&mut harness, Instant::now(), &after);
            says(&harness, &[], when);
        }

        const REFUSED: &str = "coord could not be stopped.";
        let refused = FakeReply::refused(409, "stop_refused", REFUSED);
        let path = "/api/agents/coord/stop";
        harness.core.enqueue("POST", path, refused);
        read(&mut harness, Instant::now(), &coord("idle"));
        ask(&mut harness, "coord", TeamAgentAction::Stop);
        answered(&mut harness, "coord");
        for state in ["idle", "offline"] {
            read(&mut harness, Instant::now(), &coord(state));
            says(&harness, &[REFUSED], "a refusal");
        }
        read_on(&mut harness, &[]);
        says(&harness, &[], "no longer listed");
        harness.finish();
    }

    /// The old session of a restart that failed can still run, so that the agent
    /// runs doesn't say that it was restarted.
    #[gpui::test]
    fn a_restarts_line_goes_when_it_worked_and_else_says_why(cx: &mut gpui::TestAppContext) {
        for (label, status, reason, said) in [
            ("team-restart-worked", "completed", None, None),
            (
                "team-restart-failed",
                "failed",
                Some("Its machine runs an older version."),
                Some("coord: Its machine runs an older version."),
            ),
            (
                "team-restart-unsaid",
                "failed",
                None,
                Some("coord couldn't be restarted."),
            ),
        ] {
            let mut harness = restarting(label, cx);
            harness.core.route("GET", HISTORY, ended(status, reason));
            read_on(&mut harness, &restarts(7));
            says(&harness, &[RESTARTING], "under way");
            assert_eq!(questions(&harness), 0, "{status}: under way");

            // Whatever the agent's state, and also with the next one under way.
            read_on(&mut harness, &restarts(8));
            assert_eq!(questions(&harness), 1, "{status}: ended");
            says(&harness, said.as_slice(), status);
            for state in ["idle", "offline"] {
                read_on(&mut harness, &coord(state));
                says(&harness, said.as_slice(), state);
            }
            assert_eq!(questions(&harness), 1, "{status}: known");
            harness.finish();
        }
    }

    #[gpui::test]
    fn how_a_restart_ended_is_asked_again_until_core_says_it(cx: &mut gpui::TestAppContext) {
        let mut harness = restarting("team-restart-again", cx);
        for (asked, reply, expected) in [
            (1, FakeReply::raw(500, ""), Some(RESTARTING)),
            (2, ended("pending", None), Some(RESTARTING)),
            (3, ended("completed", None), None),
        ] {
            harness.core.enqueue("GET", HISTORY, reply);
            // The second comes while the question of the first is out.
            read(&mut harness, Instant::now(), &coord("offline"));
            read_on(&mut harness, &coord("idle"));
            assert_eq!(questions(&harness), asked);
            says(&harness, expected.as_slice(), "answered");
        }
        harness.finish();
    }

    /// How it ended isn't known then: the line goes as that of a start does.
    #[gpui::test]
    fn the_line_of_a_restart_core_no_longer_keeps_goes_once_the_agent_runs(
        cx: &mut gpui::TestAppContext,
    ) {
        for (label, runs) in [
            ("team-restart-lost-runs", true),
            ("team-restart-lost", false),
        ] {
            let mut harness = restarting(label, cx);
            let none = json!({ "items": [], "next_cursor": null });
            harness.core.route("GET", HISTORY, FakeReply::ok(none));
            if !runs {
                for _ in 0..2 {
                    read_on(&mut harness, &coord("offline"));
                    assert_eq!(questions(&harness), 1, "it doesn't run");
                    says(&harness, &[RESTARTING], "it doesn't run");
                }
            }
            read_on(&mut harness, &coord("idle"));
            assert_eq!(questions(&harness), 1, "it runs");
            says(&harness, &[], "it runs");
            harness.finish();
        }
    }

    #[gpui::test]
    fn a_restarts_line_closed_or_replaced_is_left_alone(cx: &mut gpui::TestAppContext) {
        let failed = || ended("failed", Some("Its machine runs an older version."));
        let mut harness = restarting("team-restart-closed", cx);
        harness.core.route("GET", HISTORY, failed());
        harness.update(|pane, _, _| pane.team_notices.dismiss(COORD));
        read_on(&mut harness, &coord("idle"));
        assert_eq!(questions(&harness), 0, "closed before");
        harness.finish();

        for (label, replaced) in [("team-restart-closing", false), ("team-restart-next", true)] {
            let mut harness = restarting(label, cx);
            harness.core.route("GET", HISTORY, failed());
            let next = FakeReply::json(202, json!({ "id": 8, "status": "pending" }));
            let path = "/api/agents/coord/restart";
            harness.core.enqueue("POST", path, next);
            read(&mut harness, Instant::now(), &coord("idle"));
            harness.update(|pane, _, _| pane.team_notices.dismiss(COORD));
            if replaced {
                ask(&mut harness, "coord", RESTART);
                answered(&mut harness, "coord");
            }
            harness.visual.run_until_parked();
            assert_eq!(questions(&harness), 1, "{label}: its question was out");
            let left: &[&str] = if replaced { &[RESTARTING] } else { &[] };
            says(&harness, left, label);
            read_on(&mut harness, &restarts(8));
            says(&harness, left, label);
            assert_eq!(questions(&harness), 1, "{label}");
            harness.finish();
        }
    }

    #[gpui::test]
    fn an_older_read_or_a_restart_without_an_id_asks_nothing(cx: &mut gpui::TestAppContext) {
        let before = Instant::now();
        let mut harness = restarting("team-restart-before", cx);
        harness.core.route("GET", HISTORY, ended("completed", None));
        read(&mut harness, before, &coord("idle"));
        harness.visual.run_until_parked();
        assert_eq!(questions(&harness), 0, "asked before the answer");
        says(&harness, &[RESTARTING], "asked before the answer");
        harness.finish();

        for (label, answer) in [
            ("team-restart-unnamed", json!({ "ok": true })),
            ("team-restart-unread", json!({ "id": "seven" })),
        ] {
            let mut harness = restart_taken(label, FakeReply::json(202, answer), cx);
            for state in ["offline", "idle"] {
                read_on(&mut harness, &coord(state));
                assert_eq!(questions(&harness), 0, "{label}");
                says(&harness, &[RESTARTING], label);
            }
            harness.finish();
        }
    }
}
