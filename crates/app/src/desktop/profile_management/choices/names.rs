//! What a new agent's name comes to where the profile has an agent of that name. A
//! start that names another machine moves that agent there, so it can't go. One on
//! this computer names none and moves nothing: Core gives the new agent a number, or
//! refuses it while the other's machine is off. That is only said, as the list of
//! agents may be old.

use super::*;

impl Form {
    /// Whether a start of `name` on the other machine chosen would move an agent
    /// there: one of that name is on another machine than it, or it isn't known on
    /// which.
    pub(super) fn taken(&self, name: &str) -> bool {
        let agent = self.agents.get(name);
        self.machine.is_some() && agent.is_some_and(|machine| *machine != self.machine)
    }

    /// What to say of a start of `name` on this computer while another machine has an
    /// agent of that name, and whether it asks for attention.
    pub(super) fn used_elsewhere(&self, name: &str) -> Option<(String, bool)> {
        if self.machine.is_some() {
            return None;
        }
        let id = self.agents.get(name)?.as_ref()?;
        // This computer is the first of them.
        let machine = self.machines.iter().skip(1).find(|one| &one.id == id)?;
        let there = crate::desktop::agent_groups::machine_display_name(&machine.name, &machine.id);
        Some(match machine.state {
            MachineState::Offline => (
                format!("{there} has an agent with this name and is offline. Choose another name."),
                true,
            ),
            MachineState::Online | MachineState::Unknown => (
                format!("{there} has an agent with this name, so this one may get a number."),
                false,
            ),
        })
    }
}
