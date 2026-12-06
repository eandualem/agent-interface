//! The agents the person went to last, kept beside the settings in
//! `agent-interface/recent-agents.json`, so an empty pane can list the quiet
//! agents used most recently rather than the first in the tree. Each agent
//! is kept by its profile and name, and nothing of it leaves this machine.

use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};

/// The most agents remembered; the one gone to longest ago is forgotten first.
const LIMIT: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
struct Recent {
    /// Each agent by its profile's ID and its name, the newest last.
    agents: Vec<(String, String)>,
}

impl Recent {
    /// Note the person went to `agent` of `profile`; whether that changed
    /// anything.
    fn went_to(&mut self, profile: &str, agent: &str) -> bool {
        let latest = |(p, a): &(String, String)| p == profile && a == agent;
        if self.agents.last().is_some_and(latest) {
            return false;
        }
        self.agents.retain(|entry| !latest(entry));
        self.agents.push((profile.to_owned(), agent.to_owned()));
        self.bound();
        true
    }

    /// Keep the newest [`LIMIT`].
    fn bound(&mut self) {
        let over = self.agents.len().saturating_sub(LIMIT);
        self.agents.drain(..over);
    }

    /// The agents of `profile`, the one gone to last first.
    fn of(&self, profile: &str) -> Vec<String> {
        self.agents
            .iter()
            .rev()
            .filter(|(p, _)| p == profile)
            .map(|(_, agent)| agent.clone())
            .collect()
    }
}

const FILE: &str = "recent-agents.json";

static RECENT: LazyLock<Mutex<Recent>> = LazyLock::new(|| {
    let mut read: Recent = super::settings::path()
        .and_then(|path| std::fs::read(path.with_file_name(FILE)).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    read.bound();
    Mutex::new(read)
});

fn lock() -> std::sync::MutexGuard<'static, Recent> {
    RECENT.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Note that the person went to `agent` of `profile`, and save it.
pub(super) fn went_to(profile: &str, agent: &str) {
    if !lock().went_to(profile, agent) {
        return;
    }
    static WRITE: Mutex<()> = Mutex::new(());
    super::views::seen::save_beside_settings(FILE, &WRITE, || serde_json::to_vec(&*lock()));
}

/// The agents of `profile` the person went to, the one gone to last first.
pub(super) fn of(profile: &str) -> Vec<String> {
    lock().of(profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_gone_to_last_comes_first_and_each_profile_keeps_its_own() {
        let mut recent = Recent::default();
        assert!(recent.went_to("a", "leo"));
        assert!(recent.went_to("a", "carol"));
        assert!(recent.went_to("b", "leo"));
        assert_eq!(recent.of("a"), ["carol", "leo"]);
        assert_eq!(recent.of("b"), ["leo"]);
        // Going to it again moves it to the front, and only once.
        assert!(recent.went_to("a", "leo"));
        assert!(!recent.went_to("a", "leo"));
        assert_eq!(recent.of("a"), ["leo", "carol"]);
        assert!(recent.of("c").is_empty());
    }

    #[test]
    fn the_record_stays_small_forgetting_the_oldest() {
        let mut recent = Recent::default();
        for n in 0..LIMIT + 3 {
            recent.went_to("a", &format!("agent-{n}"));
        }
        let kept = recent.of("a");
        assert_eq!(kept.len(), LIMIT);
        assert_eq!(kept[0], format!("agent-{}", LIMIT + 2));
        assert!(!kept.contains(&"agent-2".to_owned()));
        assert!(kept.contains(&"agent-3".to_owned()));
        // A saved record reads back the same; a longer one is cut to size.
        let saved: Recent = serde_json::from_slice(&serde_json::to_vec(&recent).unwrap()).unwrap();
        assert_eq!(saved, recent);
        let mut long = Recent {
            agents: (0..LIMIT * 2)
                .map(|n| ("a".into(), n.to_string()))
                .collect(),
        };
        long.bound();
        assert_eq!(long.of("a").len(), LIMIT);
        assert_eq!(long.of("a")[0], (LIMIT * 2 - 1).to_string());
    }
}
