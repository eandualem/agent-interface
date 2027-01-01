//! A pane whose agent the roster places on another machine, or lists running
//! again: the terminal goes on there, from its last screen.

use agent_interface_model::{Leaf, Workspace};
use gpui::Context;
use std::time::Instant;

use super::{Failures, LiveTerminal, Observation, Retry, Target};
use crate::{
    desktop::{
        agent_status::LiveAgents,
        follow_agent::{moved, placed},
    },
    view::TerminalView,
};

/// A registration that Core refused an open for: its name was another agent's then,
/// or nobody's.
#[derive(Debug)]
pub(super) struct Refused {
    registration: String,
    at: Instant,
    /// When the roster first answered since, to a read that may be older.
    answered: Option<Instant>,
}

impl Refused {
    /// Whether the roster that answered at `read`, and lists `listed` under the
    /// name, is newer than the refusal. One that no longer lists the agent refused
    /// is. One that lists it is only if it was begun since: reads come one after
    /// another, so that is the second one answered since.
    fn is_over(&mut self, read: Instant, listed: Option<&str>) -> bool {
        if listed != Some(self.registration.as_str()) {
            return true;
        }
        read > self.at && read > *self.answered.get_or_insert(read)
    }
}

/// A session that a person opened by the name alone, where the pane had known its
/// agent before. Once a roster names the agent, there is none any more.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Unnamed {
    #[default]
    None,
    Opened,
    /// It was lost: the name can be a third agent's by now.
    Lost,
}

/// Which agent a pane without a terminal is to open once it gets one.
#[derive(Debug)]
pub(in crate::desktop) enum Expected {
    /// The one registered so, and no other of its name.
    Registered(String),
    /// Whichever has the name, as a person asked. No roster has named it yet.
    Unnamed,
    /// None before a person asks: the session of an agent that no roster had named
    /// was lost, and this is what the pane says of it.
    Nobody(String),
}

impl Expected {
    /// Whether its pane may go where the roster places the agent `name` now, as
    /// [`LiveTerminal::may_move`] says of one with a terminal. There it opens by the
    /// name, so the roster has to name the agent.
    pub fn may_move(&self, agents: &LiveAgents, name: &str) -> bool {
        match self {
            Self::Registered(own) => agents.registration_id(name).as_ref() == Some(own),
            Self::Unnamed => true,
            Self::Nobody(_) => false,
        }
    }
}

impl Target {
    /// Whether `leaf` of `space` is this pane with the same agent of its
    /// profile, reached another way.
    pub fn moved_to(&self, space: &Workspace, leaf: &Leaf) -> bool {
        let (Some(connection), Some(from), Some(to)) =
            (&self.connection, &self.leaf.attachment, &leaf.attachment)
        else {
            return false;
        };
        self.profile_matches(space)
            && self.leaf.id == leaf.id
            && leaf.runs_terminal()
            && moved(from, to, connection)
    }
}

impl LiveTerminal {
    /// Open only `agent`: the one a person chose, or the one its pane went by before.
    /// For a terminal just made, whose first open has not begun.
    pub fn expect_agent(&mut self, agent: Expected) {
        match agent {
            Expected::Registered(registration) => self.registration = Some(registration),
            Expected::Unnamed => self.unnamed = Unnamed::Opened,
            Expected::Nobody(said) => {
                self.unnamed = Unnamed::Lost;
                self.connecting = false;
                self.error = Some(said);
                self.error_is_end = true;
            }
        }
    }

    /// Which agent the next terminal of its pane is to open, if this one knows. A
    /// session that it still shows is lost with it.
    pub fn expected_agent(&self, cx: &gpui::App) -> Option<Expected> {
        if let Some(registration) = &self.registration {
            return Some(Expected::Registered(registration.clone()));
        }
        match self.unnamed {
            Unnamed::None => None,
            Unnamed::Opened if !self.attached(cx) => Some(Expected::Unnamed),
            Unnamed::Opened | Unnamed::Lost => {
                let said = self.error.clone();
                let lost = || crate::view::remote::CONNECTION_LOST.into();
                Some(Expected::Nobody(said.unwrap_or_else(lost)))
            }
        }
    }

    /// Whether the session this pane attached is still there.
    pub(super) fn attached(&self, cx: &gpui::App) -> bool {
        self.view.is_some() && !self.client_gone(cx)
    }

    /// Whether the roster places the agent `name` where this pane reaches it.
    /// None while it names no machine for it.
    fn placed_here(&self, agents: &LiveAgents, name: &str) -> Option<bool> {
        let attachment = self.target.leaf.attachment.as_ref()?;
        let profile = placed(agents, name, self.target.connection.as_ref()?)?;
        Some(profile == attachment.remote_profile)
    }

    /// Note whose session it shows, and on which machine, whatever state the
    /// roster gives the agent. The agent only once: a name that changes hands is
    /// not its agent's, and a person says when the pane goes on with the other.
    /// The machine once a session. One that opened over the last one's screen has
    /// that one's, until the first read since. While that screen is still there,
    /// only a read that names the same machine counts.
    pub(super) fn note_session(&mut self, agents: &LiveAgents, name: &str, cx: &gpui::App) {
        if !self.attached(cx) || self.placed_here(agents, name) != Some(true) {
            return;
        }
        if self.registration.is_none() {
            let listed = agents.registration_id(name);
            self.registration = listed.filter(|listed| !self.is_refused(listed));
            if self.registration.is_some() {
                self.unnamed = Unnamed::None;
            }
        }
        let listed = agents.machine(name).map(|machine| machine.id);
        let read = self.opened.zip(agents.observed_at());
        let read_since = read.is_some_and(|(opened, read)| read > opened);
        let own = |view: &gpui::Entity<TerminalView>| !view.read(cx).shows_last_screen();
        let placed = read_since && (listed == self.machine || self.view.as_ref().is_some_and(own));
        if placed {
            self.opened = None;
        }
        if placed || self.machine.is_none() {
            self.machine = listed;
        }
    }

    /// Whether the roster's agent `name` is the one this pane was attached to,
    /// not another registered under its name since. True while the pane does not
    /// know the registration; a roster that gives none changes nothing.
    fn is_own(&self, agents: &LiveAgents, name: &str) -> bool {
        self.registration.as_ref().is_none_or(|own| {
            agents
                .registration_id(name)
                .map_or(!self.renamed, |listed| listed == *own)
        })
    }

    /// Whether the roster lists another agent under the pane's name than the one that the
    /// last start was meant for. The pane itself may not know that one any more: a refused
    /// open takes it back.
    pub(super) fn start_lost_its_name(&self) -> bool {
        let listed = || {
            let name = &self.target.leaf.attachment.as_ref()?.session;
            self.roster.as_ref()?.registration_id(name)
        };
        let meant = self.launched.as_ref();
        meant.is_some_and(|meant| listed().is_some_and(|listed| listed != *meant))
    }

    /// The name of this pane's agent while the roster lists another agent under
    /// it, or did when it was last read, as the pane then says.
    pub(super) fn another_agent(&self) -> Option<&str> {
        let name = self.target.leaf.attachment.as_ref()?.session.as_str();
        let agents = self.roster.as_ref()?;
        (!self.is_own(agents, name)).then_some(name)
    }

    /// Whether an open by itself could show another agent: its own has the name no
    /// more, by the roster or by Core, which knows it first, or the pane lost a
    /// session whose agent no roster had named. Only a person opens the next then.
    pub(super) fn blocks_an_open(&self) -> bool {
        self.lost_its_name() || self.unnamed == Unnamed::Lost
    }

    fn lost_its_name(&self) -> bool {
        self.another_agent().is_some() || self.own_is_refused()
    }

    /// Whether Core refused the pane's agent, and no roster newer than that says
    /// who has the name.
    fn own_is_refused(&self) -> bool {
        self.registration
            .as_ref()
            .is_some_and(|own| self.is_refused(own))
    }

    fn is_refused(&self, registration: &str) -> bool {
        let refused = self.refused.as_ref();
        refused.is_some_and(|refused| refused.registration == registration)
    }

    /// Whether a roster names another agent under the pane's name, not nobody.
    pub(super) fn another_is_listed(&self) -> bool {
        self.another_agent().is_some() && !self.nobody_listed()
    }

    /// What the pane says of its agent's name once the agent has it no more.
    pub(super) fn said_of_its_name(&self) -> Option<String> {
        if self.another_is_listed() {
            let name = &self.target.leaf.attachment.as_ref()?.session;
            return Some(format!("Another agent is registered as {name} now."));
        }
        self.lost_its_name().then(|| self.no_longer_registered())
    }

    /// Also true when nobody has the name: Core does not tell which.
    fn no_longer_registered(&self) -> String {
        let attachment = self.target.leaf.attachment.as_ref();
        let name = attachment.map_or("", |attachment| attachment.session.as_str());
        format!("This pane's agent is no longer registered as {name}.")
    }

    /// Core opened nothing, as the name is no longer that of the agent registered
    /// as `sent`. That is no answer to a person who chose whichever has the name
    /// while the open was under way: the pane goes on to that one.
    pub(super) fn lose_the_name(&mut self, sent: Option<String>, cx: &mut Context<Self>) {
        self.failures = Failures::default();
        let chosen = self.registration != sent;
        self.refused = sent.map(|registration| Refused {
            registration,
            at: Instant::now(),
            answered: None,
        });
        if chosen {
            self.session_over = true;
            self.start(cx);
            return;
        }
        self.error = Some(self.no_longer_registered());
        self.error_is_end = false;
        self.leave_the_name(cx);
    }

    /// The name is not its agent's now, so nothing opened. The pane goes on by
    /// itself only once a roster lists its agent under the name again.
    fn leave_the_name(&mut self, cx: &mut Context<Self>) {
        self.shut();
        self.awaits_name = self.target.remote().is_some();
        self.restarts.attach_failed();
        self.sync_reconnect_task(cx);
    }

    /// Open nothing by itself any more. The next session is another program's.
    fn shut(&mut self) {
        self.session_over = true;
        self.remote_retry = false;
        self.remote_restarting = false;
        self.awaited = false;
        self.lose_session();
    }

    /// Its session ended, whatever the reason. No later roster can name its agent.
    pub(super) fn lose_the_unnamed(&mut self) {
        if self.unnamed == Unnamed::Opened {
            self.unnamed = Unnamed::Lost;
            self.shut();
        }
    }

    /// Hear from a roster who has the name since Core refused the pane's agent. An
    /// agent can be given its earlier name again.
    pub(super) fn hear_who_has_the_name(
        &mut self,
        agents: &LiveAgents,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let (Some(refused), Some(read)) = (&mut self.refused, agents.observed_at()) else {
            return;
        };
        let listed = agents.registration_id(name);
        if (listed.is_some() || agents.absent(name)) && refused.is_over(read, listed.as_deref()) {
            self.refused = None;
            self.redraw(cx);
        }
    }

    /// Go on by itself once a roster that is newer than the refusal lists the pane's
    /// own agent under the name again, in whatever state: Core checks whose terminal
    /// it opens, and its answer says the rest.
    pub(super) fn take_the_name_back(
        &mut self,
        agents: &LiveAgents,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let listed = agents.registration_id(name);
        let own = listed.is_some() && listed == self.registration;
        if !self.awaits_name || !own || self.own_is_refused() {
            return;
        }
        self.awaits_name = false;
        if self.placed_here(agents, name) == Some(false) {
            // The pane moves there next. Until then it says how its session ended:
            // an agent is stopped before its name changes.
            self.error = Some(crate::view::remote::PROCESS_EXITED.into());
            self.error_is_end = true;
            self.remote_restarting = true;
        } else {
            self.error = None;
            self.error_is_end = false;
            self.retry = Retry::default();
            self.start(cx);
        }
        self.redraw(cx);
    }

    /// Whether a session opened by the name now may be another agent's: one is
    /// listed under it, or nobody is, as before a new one is. The pane then
    /// leaves it to a person.
    pub(super) fn may_be_another(&self) -> bool {
        self.another_agent().is_some() || (self.registration.is_some() && self.nobody_listed())
    }

    /// Whether the last roster that could be read lists nobody under the pane's
    /// name, also one that the pane was not told of yet.
    fn nobody_listed(&self) -> bool {
        let read = self
            .roster
            .as_ref()
            .zip(self.target.leaf.attachment.as_ref());
        self.unlisted || read.is_some_and(|(agents, attachment)| agents.absent(&attachment.session))
    }

    /// Whether the roster lists its agent on another machine now than its
    /// session ran on, as after a move between two others, which both are
    /// reached through the profile. A roster that names none says nothing.
    pub(super) fn runs_elsewhere(&self) -> bool {
        let listed = || {
            let attachment = self.target.leaf.attachment.as_ref()?;
            self.roster.as_ref()?.machine(&attachment.session)
        };
        let known = self.machine.as_ref().zip(listed());
        known.is_some_and(|(ran, listed)| listed.id != *ran)
    }

    /// A person opens whichever agent has the pane's name now.
    pub(super) fn choose_listed(&mut self, cx: &mut Context<Self>) {
        self.choose(self.listed_registration(), cx);
    }

    /// The same for the agent registered as `listed`, as it was shown to them.
    pub(super) fn choose(&mut self, listed: Option<String>, cx: &mut Context<Self>) {
        self.target.wait_no_more(cx);
        let knew = self.registration.is_some() || self.refused.is_some();
        self.registration = listed.filter(|listed| !self.is_refused(listed));
        self.unnamed = match self.registration {
            None if knew || self.unnamed != Unnamed::None => Unnamed::Opened,
            _ => Unnamed::None,
        };
        self.renamed = false;
        self.awaits_name = false;
    }

    /// The registration listed under the pane's name now, else the one the pane
    /// knows, unless another was listed last. None while nobody is listed: a
    /// person takes what is there.
    pub(super) fn listed_registration(&self) -> Option<String> {
        if self.nobody_listed() {
            return None;
        }
        let name = &self.target.leaf.attachment.as_ref()?.session;
        let listed = self.roster.as_ref()?.registration_id(name);
        listed.or_else(|| self.registration.clone().filter(|_| !self.renamed))
    }

    /// An open by the name brought another agent's session, which is dropped.
    /// The pane says so under what it said of its own agent's end, if it had a
    /// session of it.
    pub(super) fn refuse_another(&mut self, cx: &mut Context<Self>) {
        if self.error.is_none() {
            self.error = Some(self.no_longer_registered());
        }
        self.leave_the_name(cx);
    }

    /// Whether the pane may go where the roster places its agent `name` now. A
    /// session it still shows is never taken away; the first roster read after
    /// its end decides. An open under way holds none yet.
    pub fn may_move(&self, agents: &LiveAgents, name: &str, cx: &gpui::App) -> bool {
        !self.attached(cx) && self.is_own(agents, name) && !self.blocks_an_open()
    }

    /// Its remote session ended, or an open found none: only a later roster
    /// read says that its agent runs again.
    pub(super) fn lose_session(&mut self) {
        self.running = false;
        self.gone = Some(Instant::now());
    }

    /// Follow what the roster read `seen` says of the agent `name`, which a
    /// pane reads again on every frame. The first read since the pane's session
    /// ended that lists the agent running where this pane reaches it opens a
    /// remote pane again.
    pub(super) fn follow_agent(
        &mut self,
        agents: &LiveAgents,
        name: &str,
        seen: &Observation,
        cx: &mut Context<Self>,
    ) {
        if self.target.connection.is_none() || self.target.leaf.attachment.is_none() {
            return;
        }
        // Its own restart opens it again by itself, and is followed until then.
        if self.restarts.under_way() {
            return;
        }
        let running = seen.running_since(self.gone)
            && self.placed_here(agents, name) != Some(false)
            && self.is_own(agents, name)
            && !self.blocks_an_open()
            && !(self.launching && self.start_lost_its_name());
        // What was started here is up. Core answers the start only once the CLI is at
        // its prompt, and the pane does not wait for that.
        let came_up = running && self.launching && !self.came_up;
        self.came_up |= running;
        // From then on the roster says what became of the start, but for why it failed:
        // that it worked is news while the agent runs, that nobody knows is none.
        let worked = running && self.launch_worked();
        // So is either where another agent has the name by now.
        let over = (self.came_up && !worked) || self.start_lost_its_name();
        if over && !self.launch_refused() && self.launch_result.is_some() {
            self.launch_result = None;
            self.launch_result_agent = None;
            self.redraw(cx);
        }
        if running == self.running {
            return;
        }
        self.running = running;
        self.awaited = running;
        if running && (self.remote_restarting || came_up) {
            // The card of a start stands over the last end until the pane is open.
            if !self.launching && !self.launch_worked() {
                self.error = None;
                self.error_is_end = false;
            }
            self.retry = Retry::default();
            self.start(cx);
            self.redraw(cx);
        }
    }

    /// Go on with the same agent where `leaf`, this pane, reaches it now. The
    /// last screen and what was said of it stay until its next session opens.
    pub fn retarget(&mut self, leaf: &Leaf, cx: &mut Context<Self>) {
        // An open begun for the old place must not install its session.
        self.task = None;
        self.closed = None;
        self.connecting = false;
        self.switching = false;
        self.target.leaf = leaf.clone();
        // What belonged to the old session.
        self.windows.clear();
        self.selected_window = None;
        self.socket = None;
        self.access = None;
        self.default_size = None;
        self.launch_result = None;
        self.launch_result_agent = None;
        self.retry = Retry::default();
        self.running = false;
        self.gone = None;
        self.awaited = false;
        self.remote_retry = false;
        // Its session ended as an agent's process exits on another machine.
        self.remote_restarting = self.target.remote().is_some();
        self.session_over = true;
        if let Some(view) = &self.view {
            view.update(cx, |view, _| view.suspend_input());
        }
        if self.attached(cx) {
            self.restarts.disconnected();
        }
        // Drawn late, it may find the name another agent's by now.
        if !self.blocks_an_open() {
            self.start(cx);
        }
        self.sync_maintenance(cx);
        self.redraw(cx);
    }
}
