//! Why nothing is known of an agent on another machine than the profile's home.
//! The home goes on listing what it last heard from a machine that is out of
//! reach. After a restart it lists every such agent as stopped until the agent's
//! machine has reported it, and one that did stop is listed no other way. Only a
//! machine heard from since tells the two apart. The home may also list such an
//! agent as not known and not online, and as stopped only once its machine has
//! reported it.

use agent_interface_roster::{
    Machine, MachineState, ProfileMachine, Snapshot, views::epoch_seconds,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use super::agent_groups::{machine_display_name, relative_seen};

/// How long a machine's report of its agents may take once the home has heard
/// from it: it connects, or has news of one of them, before it reports them all,
/// which it does every minute.
const REPORT: Duration = Duration::from_secs(65);

/// What is said of an agent of which the home itself does not know yet whether it
/// runs, where no machine is the reason.
pub(super) const UNHEARD: &str = "Not known yet whether it runs";

/// Why nothing is known of an agent, whatever state the home lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Silence {
    /// Its machine is out of reach: what it is called, and how long ago the home
    /// heard from it.
    Away {
        machine: String,
        seen: Option<String>,
    },
    /// Its machine has not reported it yet.
    Unreported,
}

impl Silence {
    /// What is said of the agent instead of a state, wherever one is shown.
    pub(super) fn words(&self) -> String {
        match self {
            Self::Away {
                machine,
                seen: Some(seen),
            } => format!("{machine} is out of reach, last seen {seen}"),
            Self::Away {
                machine,
                seen: None,
            } => format!("{machine} is out of reach"),
            Self::Unreported => "No report from its machine yet".into(),
        }
    }
}

/// An agent listed as stopped that waits for its machine's word.
#[derive(Debug)]
struct Wait {
    machine: String,
    /// When the home had last heard from the machine, in the first read that
    /// listed the agent so. Only compared: that clock is not this one's.
    last_seen: Option<String>,
    /// The first read in which that had changed.
    heard: Option<Instant>,
}

/// The silences of one profile's agents, from one roster read to the next.
#[derive(Debug, Default)]
pub(super) struct Silences {
    /// The machines as last listed. A read may come without them.
    machines: Vec<ProfileMachine>,
    /// The agents whose machine said that they stopped, or was heard from and
    /// said nothing else, and that machine's ID: it says nothing of another.
    stopped: HashMap<String, String>,
    waits: HashMap<String, Wait>,
    of: HashMap<String, Silence>,
}

impl Silences {
    pub(super) fn get(&self, agent: &str) -> Option<&Silence> {
        self.of.get(agent)
    }

    /// Whether the home lists `machine` as out of reach. An agent's old state
    /// alone does not say so.
    pub(super) fn out_of_reach(&self, machine: &str) -> bool {
        let mut machines = self.machines.iter();
        machines.any(|listed| listed.id == machine && listed.state == MachineState::Offline)
    }

    /// Whether the home is known to reach the machine `on` of an agent: its own,
    /// which it may not name, the one `local` here, or one it lists as online. One
    /// that was never listed may be out of reach.
    pub(super) fn connected(&self, on: Option<&Machine>, local: Option<&str>) -> bool {
        let Some(on) = on.filter(|on| local != Some(on.id.as_str())) else {
            return true;
        };
        let mut machines = self.machines.iter();
        machines.any(|listed| {
            let reached = listed.home == Some(true) || listed.state == MachineState::Online;
            listed.id == on.id && reached
        })
    }

    /// Take in one roster read on the machine `local` at `now`, in epoch seconds.
    /// Whether that changed why nothing is known of any agent.
    pub(super) fn read(&mut self, snapshot: &Snapshot, local: Option<&str>, now: f64) -> bool {
        let good = snapshot.observed_at.filter(|_| snapshot.error.is_none());
        let Some(at) = good else {
            // Reported unavailable: all begins anew.
            *self = Self::default();
            return false;
        };
        if snapshot.machines_read {
            self.machines.clone_from(&snapshot.machines);
        }
        let mut stopped = HashMap::new();
        let mut waits = HashMap::new();
        let mut of = HashMap::new();
        for (name, details) in &snapshot.details {
            // The home knows its own agents, and the tmux server of this machine
            // says of the ones here whether they run.
            let elsewhere = details.machine.as_ref().and_then(|on| {
                let machine = self.machines.iter().find(|machine| machine.id == on.id)?;
                let elsewhere = machine.home == Some(false) && local != Some(on.id.as_str());
                elsewhere.then_some((on, machine))
            });
            let source = details.state_source.as_deref();
            let state = snapshot.states.get(name).map(String::as_str);
            let offline = state == Some("offline");
            // The home says itself that it has no report. One that is online was
            // reported, by a machine that cannot tell its state.
            let unreported = state == Some("unknown") && details.online == Some(false);
            let Some((on, machine)) = elsewhere else {
                // The machines were never read, so nothing says that its own was
                // heard, or that it is the home. What it reported itself counts.
                let unread = self.machines.is_empty() && !snapshot.machines_read;
                let on = details.machine.as_ref().filter(|on| {
                    unread && (offline || unreported) && local != Some(on.id.as_str())
                });
                if let Some(on) = on {
                    match source {
                        _ if unreported => {
                            of.insert(name.clone(), Silence::Unreported);
                        }
                        // Out of reach, it can have started the agent since.
                        Some("stale") => {}
                        Some("default") if self.stopped.get(name) != Some(&on.id) => {
                            of.insert(name.clone(), Silence::Unreported);
                        }
                        _ => {
                            stopped.insert(name.clone(), on.id.clone());
                        }
                    }
                }
                continue;
            };
            if machine.state == MachineState::Offline || source == Some("stale") {
                let named = Some(&machine.name).filter(|name| !name.trim().is_empty());
                let seen = machine.last_seen.as_deref().and_then(epoch_seconds);
                let away = Silence::Away {
                    machine: machine_display_name(named.unwrap_or(&on.name), &on.id),
                    seen: seen.map(|seen| relative_seen(now - seen)),
                };
                of.insert(name.clone(), away);
                continue;
            }
            if unreported {
                of.insert(name.clone(), Silence::Unreported);
                continue;
            }
            // A machine that is never said to be seen could not prove anything.
            if !offline || (source == Some("default") && machine.last_seen.is_none()) {
                continue;
            }
            let mut wait = self.waits.remove(name);
            wait = wait.filter(|wait| wait.machine == machine.id);
            if let Some(wait) = &mut wait
                && wait.last_seen != machine.last_seen
            {
                wait.heard.get_or_insert(at);
            }
            let heard = wait.as_ref().and_then(|wait| wait.heard);
            if source != Some("default")
                || self.stopped.get(name) == Some(&machine.id)
                || heard.is_some_and(|heard| at.duration_since(heard) >= REPORT)
            {
                stopped.insert(name.clone(), machine.id.clone());
                continue;
            }
            of.insert(name.clone(), Silence::Unreported);
            // Only a read that lists the machines says what to compare with.
            if wait.is_none() && snapshot.machines_read {
                wait = Some(Wait {
                    machine: machine.id.clone(),
                    last_seen: machine.last_seen.clone(),
                    heard: None,
                });
            }
            waits.extend(wait.map(|wait| (name.clone(), wait)));
        }
        let changed = self.of != of;
        (self.stopped, self.waits, self.of) = (stopped, waits, of);
        changed
    }

    /// A read failed, so the home may have restarted since: whoever waits for
    /// its machine's word waits anew. One proven stopped stays so, or each slow
    /// read would take its card away.
    pub(super) fn missed(&mut self) {
        self.waits.clear();
    }
}

#[cfg(test)]
mod tests;
