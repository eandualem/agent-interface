//! How an agent's Swarm access stands in the swarms it runs now, below what is
//! set: a line for each, and a warning on the closed row. Only a Core that has
//! the setting hold for those too says so. What stays known when an answer
//! fails is `SwarmStates::after`'s to judge; the order and the words are here.
use super::{Pane, fold_note, line, state_row::state_row};
use crate::desktop::{
    command_requests::core_text,
    components::{self as ui, Tone},
    design::{colors, tokens},
    views::selection,
};
use agent_interface_roster::profiles::access::{
    Agent, Grant,
    swarm_states::{Known, State, SwarmState, SwarmStates},
};
use gpui::{Context, Div, div, prelude::*};

/// Said when it can't be told what every running swarm has.
const NOT_KNOWN: &str = "What its running swarms have isn't known.";
/// A swarm that still has something though it can't be told which it is.
const NAMELESS: &str = "One of its swarms";

/// Whether some of what the list should say can't be told: it is in doubt, or
/// has an entry whose swarm can't be told.
fn in_doubt(states: &SwarmStates) -> bool {
    match states.known {
        Known::NotReadYet => false,
        Known::InDoubt => true,
        Known::Read => states.swarms.iter().any(|swarm| swarm.swarm.is_none()),
    }
}

/// The swarms with a line, by name and in the order they are shown in. Of a
/// list not read since the agent was chosen, only what is still there is said.
fn shown(states: &SwarmStates, nothing_set: bool) -> Vec<(&str, &SwarmState)> {
    let mut shown: Vec<_> = states
        .swarms
        .iter()
        .filter(|swarm| states.known != Known::NotReadYet || swarm.state == State::Ending)
        // With nothing set there is nothing to have.
        .filter(|swarm| !nothing_set || swarm.state != State::HasIt || swarm.reason.is_some())
        .filter_map(|swarm| match swarm.swarm.as_deref() {
            None if swarm.state != State::Ending => None,
            name => Some((name.unwrap_or(NAMELESS), swarm)),
        })
        .collect();
    shown.sort_by_key(|(name, swarm)| (swarm.state, *name));
    shown
}

/// What the closed row warns of: the first that applies, as something that may
/// still be there comes before something that isn't there yet.
fn warning(states: &SwarmStates) -> Option<&'static str> {
    let shown = shown(states, false);
    let any = |state| shown.iter().any(|(_, swarm)| swarm.state == state);
    if any(State::Ending) {
        Some("Revocation pending")
    } else if in_doubt(states) || any(State::Unknown) {
        Some("Status unknown")
    } else if any(State::Refused) || any(State::Partly) {
        Some("Not in every swarm")
    } else if any(State::Waiting) {
        Some("Waiting for a start")
    } else {
        None
    }
}

/// What a swarm still has, by name; empty when Core did not say.
fn still(swarm: &SwarmState) -> Vec<&str> {
    let Some(had) = &swarm.still_have else {
        return Vec::new();
    };
    let mut names = Vec::new();
    if had.development_access {
        names.push("Development Access");
    }
    for grant in &had.grants {
        let name: &str = match grant.grant() {
            Grant::Folder { path, .. } => path,
            Grant::Repository { repo, .. } => repo,
            _ => "something this version can't read",
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// How many of a swarm's members have it, of how many: none when Core did not
/// say, or says what can't be in this state.
fn count(swarm: &SwarmState) -> Option<(u64, u64)> {
    let (some, all) = (swarm.members_with_it?, swarm.members?);
    let can_be = match swarm.state {
        // Members are there that still have it.
        State::Ending => some > 0 && some <= all,
        // Members are there that don't.
        _ => some < all,
    };
    can_be.then_some((some, all))
}

/// The sentence on how `swarm` stands; none where its word or Core's reason
/// says it all.
pub(super) fn sentence(swarm: &SwarmState) -> Option<String> {
    let have = |some: u64| if some == 1 { "has" } else { "have" };
    let count = count(swarm);
    Some(match swarm.state {
        State::Ending => {
            let who = match count {
                None => "Some members".to_owned(),
                Some((_, 1)) => "Its one member".to_owned(),
                Some((some, all)) if some == all => format!("All {all} members"),
                Some((some, all)) => format!("{some} of {all} members"),
            };
            let one = matches!(count, Some((1, _)));
            let (have, their) = if one {
                ("has", "its")
            } else {
                ("have", "their")
            };
            let until = format!("until {their} next pause");
            match still(swarm)[..] {
                [] => format!("{who} still {have} access that was taken away, {until}."),
                [name] => format!("{who} still {have} {name}, {until}."),
                ref names => format!(
                    "{who} still {have} some of this, {until}: {}.",
                    names.join(", ")
                ),
            }
        }
        State::Partly => match count {
            None => "Some members don't have all of it.".to_owned(),
            Some((0, 1)) => "Its one member doesn't have all of it.".to_owned(),
            Some((0, _)) => "No member has all of it.".to_owned(),
            Some((some, all)) => format!("{some} of {all} members {} all of it.", have(some)),
        },
        State::Waiting => match count {
            None => "Some members get it by their next start.".to_owned(),
            Some((0, 1)) => "Its one member gets it by its next start.".to_owned(),
            Some((0, _)) => "No member has it yet, they get it by their next start.".to_owned(),
            Some((some, all)) => {
                let others = if all - some == 1 {
                    "the other one gets it by its next start"
                } else {
                    "the others get it by their next start"
                };
                format!("{some} of {all} members {} it, {others}.", have(some))
            }
        },
        State::Unknown | State::Refused | State::HasIt => return None,
    })
}

impl Pane {
    /// Whether it is shown how `agent`'s running swarms stand: from a Core that
    /// has the setting hold for them too. An older one never gives the list,
    /// and is not asked for it again and again.
    pub(super) fn follows_swarms(&self, agent: &Agent) -> bool {
        self.connection.swarm_access_live_listed() && self.swarm_access_shown(agent)
    }

    /// Whether `agent`'s record is to be read again with the list: what its
    /// running swarms have changes with their members' starts and pauses, or
    /// isn't known.
    pub(super) fn swarms_unsettled(&self, agent: &Agent) -> bool {
        let states = &agent.access.swarm_states;
        let settles = |swarm: &SwarmState| {
            matches!(swarm.state, State::Ending | State::Waiting | State::Unknown)
        };
        self.follows_swarms(agent)
            && (states.known != Known::Read || states.swarms.iter().any(settles))
    }

    /// What the closed row warns of, if anything.
    pub(super) fn swarm_warning(&self, agent: &Agent) -> Option<&'static str> {
        if !self.follows_swarms(agent) {
            return None;
        }
        warning(&agent.access.swarm_states)
    }

    /// The lines for `agent`'s running swarms; none when there is nothing to
    /// say of any. They don't hang on the setting, which may be unknown or
    /// empty while members still have what was taken away.
    pub(super) fn running_swarms(&self, agent: &Agent, cx: &Context<Self>) -> Option<Div> {
        if !self.follows_swarms(agent) {
            return None;
        }
        let setting = agent.access.swarm_access.as_deref();
        let nothing_set =
            setting.is_some_and(|set| !set.development_access && set.grants.is_empty());
        let states = &agent.access.swarm_states;
        let mut lines: Vec<Div> = shown(states, nothing_set)
            .into_iter()
            .map(|(name, swarm)| self.running_swarm(name, swarm, cx))
            .collect();
        if in_doubt(states) {
            let c = colors();
            let words = self.swarm_words(NOT_KNOWN, cx);
            lines.push(state_row("circle-help", c.muted, [words], None, []));
        }
        // While the setting is read too, that says it already.
        if states.known == Known::NotReadYet && setting.is_some() {
            lines.push(fold_note("Reading…"));
        }
        if lines.is_empty() {
            return None;
        }
        let head = line(false).child(div().text_color(colors().text).child("Running swarms"));
        Some(
            div()
                .flex()
                .flex_shrink_0()
                .flex_col()
                .child(head)
                .children(lines),
        )
    }

    fn swarm_words(&self, words: &str, cx: &Context<Self>) -> Div {
        ui::text(div(), &tokens().text.row)
            .min_w_0()
            .max_w_full()
            .whitespace_normal()
            .text_color(colors().text)
            .child(selection::text(self, words, cx))
    }

    /// The line of the running swarm `name`.
    fn running_swarm(&self, name: &str, swarm: &SwarmState, cx: &Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let (mark, tint, word, tone) = match swarm.state {
            State::Ending => (
                "triangle-alert",
                c.attention_text,
                "Revocation pending",
                Tone::Attention,
            ),
            State::Unknown => ("circle-help", c.muted, "Not known", Tone::Quiet),
            State::Refused => ("x", c.attention_text, "Refused", Tone::Attention),
            State::Partly => ("x", c.attention_text, "Partly", Tone::Attention),
            State::Waiting => ("clock", c.muted, "Waiting", Tone::Quiet),
            State::HasIt => ("check", c.muted, "Has it", Tone::Quiet),
        };
        // In the order they are read in, which is the order of a copy.
        let name = self.swarm_words(name, cx);
        let word = ui::tag_with(selection::text(self, word, cx), tone);
        let reason = swarm.reason.as_deref().map(core_text);
        let below = sentence(swarm).into_iter().chain(reason).map(|words| {
            ui::text(div().text_color(c.muted), &t.text.meta)
                .whitespace_normal()
                .child(selection::text(self, &words, cx))
        });
        let below: Vec<Div> = below.collect();
        state_row(mark, tint, [name], Some(word), below)
    }
}
