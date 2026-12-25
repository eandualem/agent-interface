//! Which agents are a swarm's, told from an agent's own record.

/// Whether an agent with this role and these tags, as Core serves them, is
/// one a swarm brought: it has a swarm role and the tag Core gives a swarm's
/// agents, `swarm:NAME`. Either alone is a standing agent: a person may give
/// one a swarm role or such a tag, and it must not go from the views for it.
pub fn is_swarm_agent(role: Option<&str>, tags: &[String]) -> bool {
    swarm_of(role, tags).is_some()
}

/// The swarm that brought such an agent; none for a standing one.
pub(crate) fn swarm_of<'a>(role: Option<&str>, tags: &'a [String]) -> Option<&'a str> {
    if !matches!(role, Some("swarm_coordinator" | "swarm_member")) {
        return None;
    }
    let mut named = tags.iter().filter_map(|tag| tag.strip_prefix("swarm:"));
    named.find(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_swarm_agent_has_both_a_swarm_role_and_its_swarms_tag() {
        let is = |role, tags: &[&str]| {
            let tags: Vec<String> = tags.iter().map(|tag| (*tag).to_owned()).collect();
            is_swarm_agent(role, &tags)
        };
        assert!(is(Some("swarm_coordinator"), &["swarm:fix"]));
        assert!(is(Some("swarm_member"), &["rust", "swarm:fix"]));
        // Anything else stands on its own, so nothing hides it.
        assert!(!is(Some("swarm_member"), &["rust"]));
        assert!(!is(Some("swarm_member"), &["swarm:"]));
        assert!(!is(Some("main"), &["swarm:fix"]));
        assert!(!is(Some("a-role-of-tomorrow"), &["swarm:fix"]));
        assert!(!is(None, &["swarm:fix"]));
        assert!(!is(None, &[]));
    }
}
