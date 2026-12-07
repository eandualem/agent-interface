//! Unit tests for Waiting on You decisions.

use super::history::event_text;
use super::*;
use agent_interface_roster::views::decisions::{Agent, Event};

fn decision(id: &str, to: &[&str]) -> Decision {
    let mut decision: Decision = serde_json::from_str(include_str!(
        "../../../../../roster/src/views/fixtures/decision.json"
    ))
    .unwrap();
    decision.decision_id = id.into();
    decision.deliver_to = to
        .iter()
        .map(|name| Agent {
            author_id: format!("id-{name}"),
            author_name: (*name).into(),
            agent_name: Some((*name).into()),
        })
        .collect();
    decision
}

#[test]
fn answers_go_to_each_agent_once_counted() {
    let a = decision("a", &["orchestrator", "builder"]);
    let b = decision("b", &["orchestrator"]);
    assert_eq!(routing(&[&a, &b]), "orchestrator (2) and builder (1)");
    let c = decision("c", &["writer"]);
    assert_eq!(
        routing(&[&a, &b, &c]),
        "orchestrator (2), builder (1) and writer (1)"
    );
}

#[test]
fn the_history_reads_from_its_cursor() {
    let mut state = State::default();
    assert_eq!(state.request(), DecisionQuery::Open);
    state.show_history(true);
    assert_eq!(state.request(), DecisionQuery::History(None));
    state.pages.push(Some("older".into()));
    assert_eq!(
        state.request(),
        DecisionQuery::History(Some("older".into()))
    );
    state.show_history(false);
    assert_eq!(state.request(), DecisionQuery::Open);
}

#[test]
fn a_closed_decision_drops_its_answer() {
    let mut state = State::default();
    state.picks.insert(
        "gone".into(),
        Pick {
            revision: 1,
            option: Some("x".into()),
        },
    );
    let page = DecisionPage {
        items: vec![decision("kept", &[])],
        older: None,
    };
    state.picks.insert("kept".into(), Pick::default());
    assert!(state.observe(&page));
    assert!(state.picks.contains_key("kept") && !state.picks.contains_key("gone"));
}

fn pick(revision: u32) -> Pick {
    Pick {
        revision,
        option: Some("a".into()),
    }
}

fn queue(items: Vec<Decision>) -> DecisionPage {
    DecisionPage { items, older: None }
}

#[test]
fn an_answer_on_an_earlier_wording_waits_to_be_taken_again() {
    let mut state = State::default();
    state.picks.insert("a".into(), pick(1));
    // The fixture is at its second wording.
    assert!(state.observe(&queue(vec![decision("a", &[])])));
    assert!(state.stale.contains("a"));
    // Its card is drawn on the new wording, and the person takes it up.
    state.rendered.insert("a".into(), 2);
    let taken = state.touch("a", 1).unwrap();
    assert_eq!(taken.revision, 2);
    assert!(!state.stale.contains("a"));
}

#[test]
fn an_answer_takes_the_wording_its_card_shows() {
    let mut state = State::default();
    state.observe(&queue(vec![decision("a", &[])]));
    // The card's field was made on the first wording; it now shows the second.
    state.rendered.insert("a".into(), 2);
    assert_eq!(state.touch("a", 1).unwrap().revision, 2);
    assert!(state.stale.is_empty());
    // A new wording read before the card is drawn again: a click on the
    // card still showing the second is not an answer to the third.
    let mut third = decision("a", &[]);
    third.revision = 3;
    state.observe(&queue(vec![third]));
    assert_eq!(state.touch("a", 2).unwrap().revision, 2);
    assert!(state.stale.contains("a"));
}

#[test]
fn a_refused_retry_keeps_the_unconfirmed_submission() {
    let mut state = State::default();
    state.in_flight.insert("a".into());
    judge(&mut state, batch(&["a"]), Err(SubmitError::Unknown));
    assert_eq!(state.unconfirmed, Some(batch(&["a"])));
    assert!(state.in_flight.contains("a"));
    judge(
        &mut state,
        batch(&["a"]),
        Err(SubmitError::Refused("Busy.".into())),
    );
    assert!(state.unconfirmed.is_some() && state.in_flight.contains("a"));
    // A first try refused took nothing.
    state.unconfirmed = None;
    judge(
        &mut state,
        batch(&["a"]),
        Err(SubmitError::Refused("Busy.".into())),
    );
    assert!(state.in_flight.is_empty());
}

#[test]
fn a_note_the_wording_no_longer_takes_holds_its_answer() {
    let mut state = State::default();
    let mut d = decision("a", &[]);
    d.note_accepted = false;
    state.observe(&queue(vec![d.clone()]));
    state.written.insert("a".into());
    assert!(unwanted_note(&state, &d));
    d.note_accepted = true;
    assert!(!unwanted_note(&state, &d));
}

#[test]
fn answers_being_sent_are_kept_and_locked() {
    let mut state = State::default();
    state.picks.insert("a".into(), pick(2));
    state.in_flight.insert("a".into());
    state.observe(&queue(Vec::new()));
    assert!(state.picks.contains_key("a"));
    assert!(state.touch("a", 2).is_none());
}

fn batch(ids: &[&str]) -> Batch {
    Batch {
        request_id: "r".into(),
        answers: ids
            .iter()
            .map(|id| AnswerDraft {
                decision_id: (*id).into(),
                revision: 1,
                option_id: Some("a".into()),
                note: None,
            })
            .collect(),
        questions: ids.iter().map(|id| format!("{id}?")).collect(),
    }
}

#[test]
fn each_answer_is_judged_on_its_own() {
    let mut state = State::default();
    for id in ["taken", "gone", "reworded", "refused"] {
        state.picks.insert(id.into(), pick(1));
    }
    let mut reworded = decision("reworded", &[]);
    reworded.revision = 3;
    let mut open = decision("refused", &[]);
    open.revision = 1;
    let current = judge(
        &mut state,
        batch(&["taken", "gone", "reworded", "refused"]),
        Ok(vec![
            Judged::Accepted(Box::new(decision("taken", &["builder"]))),
            Judged::Refused {
                reason: "withdrawn".into(),
                decision: None,
            },
            Judged::Refused {
                reason: "revised".into(),
                decision: Some(Box::new(reworded)),
            },
            Judged::Refused {
                reason: "unknown_option".into(),
                decision: Some(Box::new(open)),
            },
        ]),
    );
    assert!(!state.picks.contains_key("taken") && !state.picks.contains_key("gone"));
    assert_eq!(
        state.gone,
        vec![("gone?".to_owned(), decisions::refusal_text("withdrawn"))]
    );
    assert!(state.stale.contains("reworded") && state.picks.contains_key("reworded"));
    // The refusals bring the decisions as they stand, for their cards.
    let ids: Vec<(&str, bool)> = current
        .iter()
        .map(|(id, now)| (id.as_str(), now.is_some()))
        .collect();
    // Closed ones leave the queue; open ones are as the refusal brought them.
    assert_eq!(
        ids,
        [
            ("taken", false),
            ("gone", false),
            ("reworded", true),
            ("refused", true)
        ]
    );
    state.observe(&queue(current.into_iter().filter_map(|(_, d)| d).collect()));
    assert_eq!(state.revisions["reworded"], 3);
    assert!(state.stale.contains("reworded"));
    assert_eq!(
        state.refused["refused"],
        decisions::refusal_text("unknown_option")
    );
    assert_eq!(state.sent, Some("builder (1)".to_owned()));
    assert!(state.in_flight.is_empty() && state.unconfirmed.is_none());
}

#[test]
fn an_emptied_answer_is_no_answer() {
    let mut state = State::default();
    state.observe(&queue(vec![decision("a", &[])]));
    state.touch("a", 2).unwrap().option = Some("x".into());
    assert!(state.unsent());
    state.touch("a", 2).unwrap().option = None;
    state.settle("a");
    assert!(!state.picks.contains_key("a") && !state.unsent());
    // So a later wording holds nothing on its card.
    let mut reworded = decision("a", &[]);
    reworded.revision = 3;
    state.observe(&queue(vec![reworded.clone()]));
    assert!(state.stale.is_empty());
    // An answer held by a new wording, then emptied, holds nothing.
    state.touch("a", 3).unwrap().option = Some("x".into());
    reworded.revision = 4;
    state.observe(&queue(vec![reworded.clone()]));
    assert!(state.stale.contains("a"));
    state.touch("a", 3).unwrap().option = None;
    state.settle("a");
    assert!(state.stale.is_empty() && state.picks.is_empty());
}

#[test]
fn typing_keeps_a_changed_wording_waiting() {
    let mut state = State::default();
    state.observe(&queue(vec![decision("a", &[])]));
    state.touch("a", 2).unwrap().option = Some("x".into());
    let mut reworded = decision("a", &[]);
    reworded.revision = 3;
    state.observe(&queue(vec![reworded]));
    assert!(state.stale.contains("a"));
    state.write("a", 3, true);
    assert!(state.stale.contains("a"));
    assert_eq!(state.picks["a"].revision, 2);
}

#[test]
fn notes_refuse_what_turns_the_writing() {
    assert!(refused('\u{202E}') && refused('\u{2067}') && refused('\u{0007}'));
    assert!(!refused('\n') && !refused('\t') && !refused('é'));
}

#[test]
fn escape_closes_what_is_open_over_the_list() {
    let mut state = State::default();
    state.show_history(true);
    state.choosing_agent = true;
    state.shown = Some("a".into());
    assert!(state.escape() && !state.choosing_agent);
    assert!(state.escape() && state.shown.is_none());
    assert!(!state.escape());
}

#[test]
fn every_timeline_entry_reads_but_the_unknown() {
    let history: DecisionPage = serde_json::from_str(include_str!(
        "../../../../../roster/src/views/fixtures/decisions-history.json"
    ))
    .unwrap();
    for decision in &history.items {
        for entry in &decision.timeline {
            assert!(event_text(decision, &entry.event).is_some());
        }
    }
    assert!(event_text(&history.items[0], &Event::Unknown).is_none());
}
