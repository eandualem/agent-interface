//! How an agent's Swarm access stands in the swarms it runs now, below what is
//! set: a line for each, and a warning on the closed row. Only a Core that has
//! the setting count for those too says so. What stays known when an answer
//! fails is `SwarmStates::after`'s to judge; the order and the words are here.
use super::{
    Pane,
    agents::repository_label,
    fold_note, line,
    state_row::state_row,
    swarms::{at_end, set},
};
use crate::desktop::{
    command_requests::core_text,
    components::{self as ui, Tone},
    design::{colors, tokens},
    views::selection,
};
use agent_interface_roster::profiles::access::{
    Agent, Grant,
    swarm_states::{Known, State, StillHas, SwarmState, SwarmStates},
};
use gpui::{Context, Div, div, prelude::*, px};

/// Said when it can't be told what every running swarm has.
const NOT_KNOWN: &str = "What its running swarms have isn't known.";
/// A swarm that still has something though it can't be told which it is.
const NAMELESS: &str = "One of its swarms";
/// Said of a swarm with access of its own from before the setting counted for
/// running swarms: what is taken away here is not taken away there.
const OLDER: &str =
    "What its members were given at their start or one by one stays, whatever is set here.";

const APPLY: &str = "access-swarm-apply";
/// What pressing it does, said wherever it can be pressed.
const AGAIN: &str = "Some swarms get this only once it is applied again. Their members then get \
                     it at their next pause, restarted with their conversation kept.";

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
/// list not read since the agent was chosen, only what may still be there is
/// said.
fn shown(states: &SwarmStates) -> Vec<(&str, &SwarmState)> {
    let mut shown: Vec<_> = states
        .swarms
        .iter()
        .filter(|swarm| states.known != Known::NotReadYet || swarm.may_still_have())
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
    let shown = shown(states);
    let any = |state| shown.iter().any(|(_, swarm)| swarm.state == state);
    if any(State::Ending) {
        Some("Revocation pending")
    } else if in_doubt(states) || any(State::Unknown) {
        Some("Status unknown")
    } else if any(State::Refused) || any(State::Partly) {
        Some("Not in every swarm")
    } else if any(State::Waiting) {
        Some("Waiting for members")
    } else {
        None
    }
}

/// What `had` names, a repository with its level, as another one may stay.
fn named(had: &StillHas) -> Vec<String> {
    let tools = had
        .development_access
        .then(|| "Development Access".to_owned());
    let mut names: Vec<String> = tools.into_iter().collect();
    for grant in &had.grants {
        let name = match grant.grant() {
            Grant::Folder { path, .. } => path.clone(),
            Grant::Repository { repo, access } => {
                format!("{repo} ({})", repository_label(*access).to_lowercase())
            }
            _ => "something this version can't read".to_owned(),
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// How many of a swarm's members it is about, of how many: none when Core did
/// not say, or says what can't be in this state.
fn count(swarm: &SwarmState) -> Option<(u64, u64)> {
    let all = swarm.members?;
    let (some, can_be) = if swarm.may_still_have() {
        // Members are there that have it.
        let some = swarm.still_has.as_ref()?.members?;
        (some, some > 0 && some <= all)
    } else {
        // Members are there that don't.
        let some = swarm.members_with_access?;
        (some, some < all)
    };
    can_be.then_some((some, all))
}

/// The sentence on how `swarm` stands; none where its word or Core's reason
/// says it all.
pub(super) fn sentence(swarm: &SwarmState) -> Option<String> {
    let have = |some: u64| if some == 1 { "has" } else { "have" };
    let count = count(swarm);
    // Those who have, or may have, what the setting doesn't give.
    let who = || match count {
        None => "Some members".to_owned(),
        Some((_, 1)) => "Its one member".to_owned(),
        Some((some, all)) if some == all => format!("All {all} members"),
        Some((some, all)) => format!("{some} of {all} members"),
    };
    let names = swarm.still_has.as_deref().map(named);
    // What it is, with `until` before a list of several things.
    let what = |until: &str| match names.as_deref() {
        None | Some([]) => format!("access that was taken away{until}."),
        Some([name]) => format!("{name}{until}."),
        Some(names) => format!("some of this{until}: {}.", names.join(", ")),
    };
    Some(match swarm.state {
        State::Ending if matches!(count, Some((1, _))) => {
            format!("{} still has {}", who(), what(", until its next pause"))
        }
        State::Ending => format!("{} still have {}", who(), what(", until their next pause")),
        State::Unknown if names.is_some() => format!("{} may still have {}", who(), what("")),
        State::Partly => match count {
            None => "Some members don't have all of it.".to_owned(),
            Some((0, 1)) => "Its one member doesn't have all of it.".to_owned(),
            Some((0, _)) => "No member has all of it.".to_owned(),
            Some((some, all)) => format!("{some} of {all} members {} all of it.", have(some)),
        },
        State::Waiting => match count {
            None => "Some members get it by their next pause or start.".to_owned(),
            Some((0, 1)) => "Its one member gets it by its next pause or start.".to_owned(),
            Some((0, _)) => {
                "No member has it yet, they get it by their next pause or start.".to_owned()
            }
            Some((some, all)) => {
                let others = if all - some == 1 {
                    "the other one gets it by its next pause or start"
                } else {
                    "the others get it by their next pause or start"
                };
                format!("{some} of {all} members {} it, {others}.", have(some))
            }
        },
        State::Unknown | State::Refused | State::HasIt => return None,
    })
}

impl Pane {
    /// Whether it is shown how `agent`'s running swarms stand: from a Core that
    /// has the setting count for them too. An older one never gives the list,
    /// and is not asked for it again and again.
    pub(super) fn follows_swarms(&self, agent: &Agent) -> bool {
        self.connection.swarm_access_running_listed() && self.swarm_access_shown(agent)
    }

    /// Whether `agent`'s record is to be read again with the list: what its
    /// running swarms have changes at their members' pauses and starts, or
    /// isn't known. That a swarm may keep older copies stays so for good.
    pub(super) fn swarms_unsettled(&self, agent: &Agent) -> bool {
        let states = &agent.access.swarm_states;
        let unsettled = |swarm: &SwarmState| match swarm.state {
            State::Ending | State::Waiting => true,
            State::Unknown => !swarm.older_copies,
            State::Refused | State::Partly | State::HasIt => false,
        };
        self.follows_swarms(agent)
            && (states.known != Known::Read || states.swarms.iter().any(unsettled))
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
        let states = &agent.access.swarm_states;
        // Saved again as it is, the setting reaches a swarm from before it
        // counted for running ones. Only Core knows whom that helps.
        let again = setting.filter(|_| {
            agent.access.writable()
                && states.known == Known::Read
                && states.swarms.iter().any(|swarm| swarm.save_again)
        });
        let (t, c) = (tokens(), colors());
        let head = line(false)
            .pr(px(t.space.s12))
            .child(div().text_color(c.text).child("Running swarms"))
            .children(again.map(|setting| {
                let button = ui::text_action_if(self.sending.is_none(), APPLY, "Apply again")
                    .debug_selector(|| APPLY.to_owned())
                    .on_click(set(APPLY.to_owned(), &agent.name, setting.clone(), cx));
                at_end().child(self.busy(button))
            }));
        let what = again.map(|_| {
            ui::text(div().text_color(c.muted), &t.text.meta)
                .px(px(t.space.s12))
                .pb(px(t.space.s4))
                .child(selection::text(self, AGAIN, cx))
        });
        let mut lines: Vec<Div> = shown(states)
            .into_iter()
            .map(|(name, swarm)| self.running_swarm(name, swarm, cx))
            .collect();
        if in_doubt(states) {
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
        Some(
            div()
                .flex()
                .flex_shrink_0()
                .flex_col()
                .child(head)
                .children(what)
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
            State::Refused => ("x", c.attention_text, "Doesn't have it", Tone::Attention),
            State::Partly => ("x", c.attention_text, "Has a part", Tone::Attention),
            State::Waiting => ("clock", c.muted, "Waiting", Tone::Quiet),
            State::HasIt => ("check", c.muted, "Has it", Tone::Quiet),
        };
        // In the order they are read in, which is the order of a copy.
        let name = self.swarm_words(name, cx);
        let word = ui::tag_with(selection::text(self, word, cx), tone);
        let reason = swarm.reason.as_deref().map(core_text);
        let older = swarm.older_copies.then(|| OLDER.to_owned());
        let said = sentence(swarm).into_iter().chain(reason).chain(older);
        let below = said.map(|words| {
            ui::text(div().text_color(c.muted), &t.text.meta)
                .whitespace_normal()
                .child(selection::text(self, &words, cx))
        });
        let below: Vec<Div> = below.collect();
        state_row(mark, tint, [name], Some(word), below)
    }
}
