//! What the chosen agent's CLI brings along by itself, each with the saved
//! choice, how far the choice holds, and what is known of the running
//! session.
use super::{Change, Pane, agents::Summary, fold_card, fold_note, line, model};
use crate::desktop::{
    components::{self as ui, Tone},
    design::{colors, tokens},
    views::selection,
};
use agent_interface_roster::profiles::access::{
    Agent, AgentAccess, Extra, ExtraControl, ExtraState, LaunchState, PendingChange,
};
use gpui::{AnyElement, Context, Div, SharedString, div, prelude::*, px};

/// Whether a change to `extra` waits for the agent's next start, as Core
/// lists it.
fn pending(access: &AgentAccess, extra: Extra) -> bool {
    access.restart_context.as_deref().is_some_and(|context| {
        context
            .pending_changes
            .contains(&PendingChange::RuntimeExtra(extra))
    })
}

/// The badge for a choice that Core can't say holds.
fn limit(control: ExtraControl) -> Option<&'static str> {
    match control {
        ExtraControl::Partial => Some("Partly supported"),
        ExtraControl::Unsupported => Some("Not supported"),
        ExtraControl::Unverified => Some("Not verified"),
        ExtraControl::Enforced | ExtraControl::NotPresent | ExtraControl::Unknown => None,
    }
}

/// What is known of `extra` in the session that runs, and whether the saved
/// choice waits for the next start. Nothing is said to be missing from the
/// session unless Core holds it to the choice and knows that it runs. While
/// `refreshing`, the launch last read may be gone, so nothing is known.
fn session(
    access: &AgentAccess,
    extra: Extra,
    state: &ExtraState,
    refreshing: bool,
) -> Option<String> {
    const UNKNOWN: &str = "Whether the running session has them is not known.";
    let next = if state.control == ExtraControl::Enforced {
        "The saved choice applies at the next start."
    } else {
        "The next start uses the saved choice, but it may not hold."
    };
    match state.control {
        ExtraControl::NotPresent => return Some("This CLI has none of them.".into()),
        ExtraControl::Unknown => return None,
        _ if refreshing => return Some(UNKNOWN.into()),
        _ => {}
    }
    let launch = access
        .restart_context
        .as_deref()
        .map(|context| context.launch_state);
    if launch == Some(LaunchState::Stopped) {
        return Some(next.into());
    }
    let now = match (state.live, state.control, launch) {
        (Some(true), ..) => "The running session has them.",
        (Some(false), ExtraControl::Enforced, Some(LaunchState::Running)) => {
            "The running session does not have them."
        }
        (Some(false), control, _) if control != ExtraControl::Enforced => {
            "Not confirmed: the running session may still have them."
        }
        _ => UNKNOWN,
    };
    Some(if pending(access, extra) {
        format!("{now} {next}")
    } else {
        now.into()
    })
}

/// The closed row: what is allowed, and in short what limits that or waits
/// for the next start.
pub(super) fn summary(access: &AgentAccess, refreshing: bool) -> (String, Summary) {
    let known: Vec<(Extra, &ExtraState)> = access
        .extras
        .iter()
        .filter(|(_, state)| state.control != ExtraControl::Unknown)
        .map(|(extra, state)| (*extra, state))
        .collect();
    if known.is_empty() {
        return ("Not known".into(), Summary::Quiet);
    }
    let allowed: Vec<&str> = known
        .iter()
        .filter(|(_, state)| state.enabled)
        .map(|(extra, _)| model::extra_label(*extra))
        .collect();
    let has = |controls: &[ExtraControl]| {
        known
            .iter()
            .any(|(_, state)| controls.contains(&state.control))
    };
    let limited = if has(&[ExtraControl::Partial, ExtraControl::Unsupported]) {
        Some("not fully supported")
    } else if has(&[ExtraControl::Unverified]) {
        Some("not verified")
    } else {
        None
    };
    let partly = known.len() < Extra::ALL.len();
    let waits = (!refreshing && Extra::ALL.into_iter().any(|extra| pending(access, extra)))
        .then_some("a change waits for the next start");
    let tone = if partly || limited.or(waits).is_some() {
        Summary::Warm
    } else if allowed.is_empty() {
        Summary::Quiet
    } else {
        Summary::Plain
    };
    // What is not known may be allowed.
    let (held, partly) = if !allowed.is_empty() {
        (allowed.join(", "), partly.then_some("partly not known"))
    } else if partly {
        ("Partly not known".to_owned(), None)
    } else {
        ("None allowed".to_owned(), None)
    };
    let parts: Vec<String> = std::iter::once(held)
        .chain(
            [limited, partly, waits]
                .into_iter()
                .flatten()
                .map(str::to_owned),
        )
        .collect();
    (parts.join(" · "), tone)
}

impl Pane {
    /// Whether the agent's own record, which says what its CLI brings along,
    /// is being read and none of it is known yet. After a read that failed
    /// it stays not known until one succeeds, however often it is retried.
    pub(super) fn reading_extras(&self, agent: &Agent) -> bool {
        agent.access.extras.is_empty()
            && self.records_reading.contains(&agent.name)
            && !self
                .record_retry
                .as_ref()
                .is_some_and(|(name, reg)| agent.name == *name && agent.registration_id == *reg)
    }

    /// The CLI's extras, each with a switch that holds the saved choice. One
    /// that is not known has none.
    pub(super) fn extras(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let access = &agent.access;
        let refreshing = self.restart.is_refreshing(agent);
        let badge = |extra: Extra, label: &'static str, tone: Tone| {
            ui::tag(label, tone)
                .debug_selector(move || format!("access-extra-{}-{label}", extra.key()))
        };
        let mut card = fold_card();
        for (at, extra) in Extra::ALL.into_iter().enumerate() {
            let state = access.extras.get(&extra);
            let id = format!("access-extra-{}", extra.key());
            let switched = state.filter(|state| state.control != ExtraControl::Unknown);
            let control: AnyElement = match switched {
                Some(state) => {
                    let (on, selector) = (state.enabled, id.clone());
                    let switch = ui::switch(SharedString::from(id.clone()), on)
                        .debug_selector(move || selector);
                    let switch = if access.writable() {
                        let name = agent.name.clone();
                        self.busy(switch.on_click(cx.listener(move |pane, _, _, cx| {
                            pane.send(
                                id.clone(),
                                Change::RuntimeExtra(name.clone(), extra, !on),
                                cx,
                            );
                        })))
                    } else {
                        switch.opacity(c.pane_dim).cursor_default()
                    };
                    switch.into_any_element()
                }
                None if self.reading_extras(agent) => {
                    badge(extra, "Reading…", Tone::Quiet).into_any_element()
                }
                None => badge(extra, "Not known", Tone::Quiet).into_any_element(),
            };
            let lines: Vec<String> = state
                .into_iter()
                .flat_map(|state| {
                    session(access, extra, state, refreshing)
                        .into_iter()
                        .chain(state.note.clone())
                })
                .collect();
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .when(at > 0, |el| {
                        el.border_t(px(t.size.hairline)).border_color(c.line)
                    })
                    .child(
                        line(true)
                            .pr(px(t.space.s12))
                            .child(div().text_color(c.text).child(model::extra_label(extra)))
                            .children(
                                switched
                                    .and_then(|state| limit(state.control))
                                    .map(|label| badge(extra, label, Tone::Attention)),
                            )
                            .child(div().flex_1())
                            .child(control),
                    )
                    .children(lines.into_iter().map(|line| {
                        ui::text(div().text_color(c.muted), &t.text.meta)
                            .child(selection::text(self, &line, cx))
                            .px(px(t.space.s12))
                            .pb(px(t.space.s8))
                    })),
            );
        }
        card.child(fold_note(
            "What the agent's CLI brings along by itself. Each switch holds the saved choice, and the line under it says what is known of the running session.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn record(change: impl FnOnce(&mut Value)) -> AgentAccess {
        let mut record: Value = serde_json::from_str(include_str!(
            "../../../../../roster/src/profiles/access/fixtures/agent-access-extras-default.json"
        ))
        .unwrap();
        change(&mut record);
        serde_json::from_value(record).unwrap()
    }

    /// What the row says of hosted connectors with this control and live
    /// state, in a launch of this state.
    fn said(control: &str, live: Option<bool>, launch: &str, refreshing: bool) -> Option<String> {
        let extra = Extra::HostedConnectors;
        let access = record(|record| {
            record["restart_context"]["launch_state"] = json!(launch);
            record["extras"][extra.key()]["control"] = json!(control);
            record["extras"][extra.key()]["live"] = json!(live);
            // The saved choice differs from what runs, which alone says
            // nothing of the next start.
            record["extras"][extra.key()]["enabled"] = json!(true);
        });
        session(&access, extra, &access.extras[&extra], refreshing)
    }

    #[test]
    fn only_an_enforced_choice_in_a_known_launch_says_the_session_lacks_them() {
        let lacks = "The running session does not have them.";
        for control in ["enforced", "partial", "unsupported", "unverified"] {
            for launch in ["running", "unknown", "stopped"] {
                for live in [None, Some(true), Some(false)] {
                    for refreshing in [false, true] {
                        let said = said(control, live, launch, refreshing).unwrap();
                        assert_eq!(
                            said == lacks,
                            (control, launch, live, refreshing)
                                == ("enforced", "running", Some(false), false),
                            "{control} {launch} {live:?} {refreshing}: {said}"
                        );
                        let next = if control == "enforced" {
                            "The saved choice applies at the next start."
                        } else {
                            "The next start uses the saved choice, but it may not hold."
                        };
                        assert_eq!(said == next, launch == "stopped" && !refreshing);
                        assert_eq!(said.contains("next start"), said == next);
                    }
                }
            }
        }
        for control in ["partial", "unsupported", "unverified"] {
            assert_eq!(
                said(control, Some(false), "running", false).unwrap(),
                "Not confirmed: the running session may still have them."
            );
        }
        assert_eq!(
            said("enforced", Some(true), "running", false).unwrap(),
            "The running session has them."
        );
        assert_eq!(
            said("not_present", Some(false), "running", false).unwrap(),
            "This CLI has none of them."
        );
        assert_eq!(said("held_elsewhere", Some(false), "running", false), None);
    }

    #[test]
    fn the_closed_row_names_what_is_allowed_and_what_limits_it() {
        let said = |change: &dyn Fn(&mut Value)| summary(&record(change), false);
        assert_eq!(said(&|_| {}), ("None allowed".into(), Summary::Quiet));
        assert_eq!(
            said(&|record| {
                record["extras"]["hosted_connectors"]["enabled"] = json!(true);
                record["extras"]["plugin_tools"]["enabled"] = json!(true);
            }),
            ("Hosted connectors, Plugin tools".into(), Summary::Plain)
        );
        assert_eq!(
            said(&|record| record["extras"]["plugin_tools"]["control"] = json!("unverified")),
            ("None allowed · not verified".into(), Summary::Warm)
        );
        assert_eq!(
            said(&|record| record["extras"]["plugin_tools"] = json!("later")),
            ("Partly not known".into(), Summary::Warm)
        );
        let unknown_beside_partial = |record: &mut Value| {
            record["extras"]["hosted_connectors"]["enabled"] = json!(true);
            record["extras"]["hosted_connectors"]["control"] = json!("held_elsewhere");
            record["extras"]["synced_skills"]["control"] = json!("partial");
        };
        assert_eq!(
            said(&unknown_beside_partial),
            (
                "Partly not known · not fully supported".into(),
                Summary::Warm
            )
        );
        assert_eq!(
            said(&|record| {
                unknown_beside_partial(record);
                record["extras"]["plugin_tools"]["enabled"] = json!(true);
            }),
            (
                "Plugin tools · not fully supported · partly not known".into(),
                Summary::Warm
            )
        );
        assert_eq!(
            said(&|record| record["extras"] = Value::Null),
            ("Not known".into(), Summary::Quiet)
        );
        let limited = serde_json::from_str(include_str!(
            "../../../../../roster/src/profiles/access/fixtures/agent-access-extras-controls.json"
        ))
        .unwrap();
        assert_eq!(
            summary(&limited, false),
            (
                "Hosted connectors · not fully supported · a change waits for the next start"
                    .into(),
                Summary::Warm
            )
        );
        // The launch a change waited on may be gone.
        assert_eq!(
            summary(&limited, true).0,
            "Hosted connectors · not fully supported"
        );
    }
}
