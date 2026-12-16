//! What an agent's pane says while Core moves it off an account that runs
//! low, and what the window says once agents have moved.
use super::words;
use agent_interface_roster::profiles::runtime_accounts::{
    Failure, Phase, Reason, Snapshot, Transition, TransitionState,
};

/// The card over an agent's pane while it saves its place before a
/// restart on another account.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::desktop) struct LowCard {
    /// The move, by ID.
    pub transition: String,
    /// The agent's registration in it.
    pub registration_id: String,
    /// The machine, and the owner's choices' revision the card was drawn
    /// from, which an answer names.
    pub machine: String,
    pub expected: u64,
    /// "Restarting on Work Max".
    pub title: String,
    /// "Personal has 9% left this week. It is saving its place first."
    pub body: String,
    /// An answer is on its way to Core, or Core took one that a read does
    /// not show yet: the buttons wait.
    pub busy: bool,
    /// Why the last answer was not taken.
    pub error: Option<String>,
}

/// The card for the agent registered as `registration_id`, running
/// `runtime`, while a move lists it as told to save its place or saving it.
pub(in crate::desktop) fn low_card(
    snapshot: &Snapshot,
    registration_id: &str,
    runtime: &str,
) -> Option<LowCard> {
    snapshot.transitions.iter().find_map(|transition| {
        (answerable(transition, registration_id) && transition.runtime == runtime).then(|| {
            LowCard {
                transition: transition.id.clone(),
                registration_id: registration_id.to_owned(),
                machine: snapshot.machine.clone(),
                expected: snapshot.config_revision,
                title: format!(
                    "Restarting on {}",
                    words::label(snapshot, &transition.to_account_id)
                ),
                body: format!(
                    "{} It is saving its place first.",
                    left_on(snapshot, transition)
                ),
                busy: false,
                error: None,
            }
        })
    })
}

/// Whether `transition` is under way and lists the agent registered as
/// `registration_id` as told to save its place or saving it: what a card
/// shows for, and what an answer to it needs.
pub(in crate::desktop) fn answerable(transition: &Transition, registration_id: &str) -> bool {
    matches!(
        transition.state,
        TransitionState::Handoff | TransitionState::Restarting
    ) && saving(transition, registration_id)
}

/// Whether `transition` lists the agent registered as `registration_id` as
/// told to save its place or saving it.
fn saving(transition: &Transition, registration_id: &str) -> bool {
    transition.agents.iter().any(|moved| {
        moved.registration_id == registration_id
            && matches!(moved.phase, Phase::Notified | Phase::Saving)
    })
}

/// What is left on the account a move leaves, in the window that ran low:
/// "Personal has 9% left this week."
fn left_on(snapshot: &Snapshot, transition: &Transition) -> String {
    let from = words::label(snapshot, &transition.from_account_id);
    // A figure only for a window Core names.
    let account = snapshot
        .account(&transition.from_account_id)
        .filter(|account| account.quota.fresh);
    let (left, window) = match (transition.window.as_deref(), account) {
        (Some("session"), Some(account)) => {
            (Some(words::session_left(&account.quota)), "this session")
        }
        (Some("week"), Some(account)) => (Some(words::week_left(&account.quota)), "this week"),
        _ => (None, ""),
    };
    match left {
        Some(left) if left.text == "Used up" => format!("{from} is used up {window}."),
        Some(left) if left.fraction.is_some() => format!("{from} has {} {window}.", left.text),
        _ if transition.reason == Reason::Blocked => {
            format!("{from}'s provider stopped work on it.")
        }
        _ => format!("{from} is running low."),
    }
}

/// What the window says once a move it watched has restarted agents.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::desktop) struct Moved {
    /// The move, by ID, which names the notice's buttons.
    pub transition: String,
    /// The account they moved to, which See usage shows.
    pub to_account_id: String,
    /// "3 agents restarted on Work Max".
    pub title: String,
    /// "Personal has 8% left this week. It resets Mon 21 Dec, 00:00 UTC."
    pub body: String,
}

/// The newest move that restarted agents between the reads `before` and
/// `after`: one `before` showed under way that `after` shows past, with an
/// agent verified on its target. A move never seen under way says nothing.
pub(in crate::desktop) fn moved(before: &Snapshot, after: &Snapshot) -> Option<Moved> {
    after
        .transitions
        .iter()
        .filter(|transition| {
            transition.restarted_count > 0
                && matches!(
                    transition.state,
                    TransitionState::Covering | TransitionState::Partial | TransitionState::Done
                )
                && before.transitions.iter().any(|was| {
                    was.id == transition.id
                        && matches!(
                            was.state,
                            TransitionState::Handoff | TransitionState::Restarting
                        )
                })
        })
        // By time, not text: Core's times may carry other offsets.
        .max_by_key(|transition| {
            transition
                .updated_at
                .as_deref()
                .and_then(words::parse)
                .or_else(|| words::parse(&transition.started_at))
        })
        .map(|transition| {
            let count = transition.restarted_count;
            let agents = if count == 1 { "agent" } else { "agents" };
            let resets = words::reset_at(transition.resets_at.as_deref())
                .map(|at| format!(" It resets {at}."))
                .unwrap_or_default();
            Moved {
                transition: transition.id.clone(),
                to_account_id: transition.to_account_id.clone(),
                title: format!(
                    "{count} {agents} restarted on {}",
                    words::label(after, &transition.to_account_id)
                ),
                body: format!("{}{resets}", left_on(after, transition)),
            }
        })
}

/// What the card says when Core did not take an answer: its own words for
/// a refusal, such as a selection that moved on.
pub(in crate::desktop) fn answer_failed(failure: Failure) -> String {
    words::refusal(failure, None)
}
