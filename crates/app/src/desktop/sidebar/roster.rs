//! Which agents the navigation panel lists, and what its AGENTS heading says
//! of them.

use std::collections::HashSet;

use gpui::Rgba;

use super::super::{Browser, agent_groups, components::AgentState, design::colors};

impl Browser {
    /// The agents the panel lists, each with its state; none until the
    /// roster is read, or while it cannot be.
    pub(super) fn listed_agents(&self, cx: &gpui::App) -> Option<Vec<(String, AgentState)>> {
        self.agent_states().map(|states| {
            let mut entries: Vec<_> = states
                .iter()
                .map(|(name, state)| (name.clone(), *state))
                .collect();
            if let Some(agents) = self.active_agents() {
                // An offline agent whose reviews go on, or whose browser asks
                // for the person, keeps a row to carry them; other runs have
                // nothing to show under it.
                let active_count = entries.len();
                let asking = self
                    .asking_browsers(cx)
                    .map(|held| held.agent.clone())
                    .filter(|name| agents.get(name).state == AgentState::Offline);
                for name in agents.offline_with_reviews().into_iter().chain(asking) {
                    if !states.contains_key(&name)
                        && entries[active_count..]
                            .iter()
                            .all(|(listed, _)| *listed != name)
                    {
                        entries.push((name, AgentState::Offline));
                    }
                }
                // Last, so a swarm whose listed members are only the agents
                // added above still keeps the agent that started it.
                let leads = agent_groups::offline_leads(&entries, &agents.swarms(), |name| {
                    agents.get(name).state
                });
                entries.extend(leads.into_iter().map(|name| (name, AgentState::Offline)));
            }
            entries
        })
    }

    /// How many agents are offline, as Team calls them: one of which nobody knows
    /// whether it runs is not counted.
    pub(super) fn offline_count(&self) -> usize {
        let Some(agents) = self.active_agents() else {
            return 0;
        };
        let offline = agents.offline().unwrap_or_default();
        offline
            .iter()
            .filter(|name| agents.known(name).state == AgentState::Offline)
            .count()
    }

    /// The heading's summary, its colour and whether it counts agents needing you.
    pub(super) fn agents_summary(
        &self,
        entries: Option<&[(String, AgentState)]>,
        cx: &gpui::App,
    ) -> (String, Rgba, bool) {
        let c = colors();
        let observed = self.active_agents().is_some_and(|roster| roster.observed());
        let not_answering = self
            .active_agents()
            .is_some_and(|roster| roster.not_answering());
        let is_stale = |name: &str| {
            self.active_agents()
                .is_some_and(|agents| agents.get(name).stale)
        };
        // An agent also needs the person while a browser it holds asks for
        // them, whatever is known of its own state.
        let asking = self.asking_browsers(cx).map(|held| held.agent.as_str());
        let needing = entries.map_or(0, |entries| {
            entries
                .iter()
                .filter(|(name, state)| !is_stale(name) && state.needs_you())
                .map(|(name, _)| name.as_str())
                .chain(asking)
                .collect::<HashSet<_>>()
                .len()
        });
        let working = entries.map_or(0, |entries| {
            entries
                .iter()
                .filter(|(name, state)| !is_stale(name) && state.working())
                .count()
        });
        let stale_count = entries.map_or(0, |entries| {
            entries.iter().filter(|(name, _)| is_stale(name)).count()
        });
        let (label, color) = match entries {
            None if observed && not_answering => ("not answering".to_owned(), c.attention_text),
            None if observed => ("unavailable".to_owned(), c.attention_text),
            None => (String::new(), c.muted),
            Some(_) if needing > 0 => (format!("{needing} need you"), c.attention_text),
            Some(_) if working > 0 => (format!("{working} active"), c.accent_text),
            Some(_) if stale_count > 0 => (format!("{stale_count} stale"), c.attention_text),
            Some(entries)
                if entries
                    .iter()
                    .any(|(_, state)| *state == AgentState::Unknown) =>
            {
                ("status unknown".to_owned(), c.muted)
            }
            // Quiet agents can still have work running in the background.
            Some(_) => (
                self.active_agents()
                    .and_then(|agents| agents.background())
                    .map_or_else(|| "all quiet".to_owned(), |runs| runs.to_string()),
                c.muted,
            ),
        };
        (label, color, needing > 0)
    }
}
