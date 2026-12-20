//! The tool folders Core would add to this agent's next sandbox.
use super::{Change, Pane, agents::Summary, fold_card, line};
use crate::desktop::{
    command_requests::core_text,
    components as ui,
    design::{colors, tokens},
    views::selection,
};
use agent_interface_roster::profiles::access::{Agent, AgentAccess, LaunchState, PendingChange};
use gpui::{Context, Div, div, prelude::*, px};

pub(super) const SWITCH: &str = "access-development";

fn choice(enabled: bool) -> &'static str {
    if enabled { "on" } else { "off" }
}

pub(super) fn summary(access: &AgentAccess, refreshing: bool) -> (String, Summary) {
    let Some(state) = &access.development_access else {
        return ("Not known".into(), Summary::Quiet);
    };
    let context = access.restart_context.as_deref().filter(|_| !refreshing);
    let mut label = format!("Saved {}", choice(state.enabled));
    let mut tone = if state.enabled {
        Summary::Plain
    } else {
        Summary::Quiet
    };
    if !state.available {
        label.push_str(" · unavailable");
        tone = Summary::Warm;
    }
    if context.is_some_and(|ctx| {
        ctx.pending_changes
            .contains(&PendingChange::DevelopmentAccess)
    }) {
        label.push_str(" · restart pending");
        tone = Summary::Warm;
    }
    (label, tone)
}

impl Pane {
    pub(super) fn development_access(
        &self,
        agent: &Agent,
        reading: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let access = &agent.access;
        let Some(state) = &access.development_access else {
            return fold_card().child(super::fold_note(if reading {
                "Reading…"
            } else {
                "Development access is unknown. Reopen this row to check again."
            }));
        };
        let (t, c) = (tokens(), colors());
        let on = state.enabled;
        let switch = ui::switch(SWITCH, on).debug_selector(|| SWITCH.to_owned());
        let switch = if access.writable() && (state.available || on) {
            let name = agent.name.clone();
            self.busy(switch.on_click(cx.listener(move |pane, _, _, cx| {
                pane.send(
                    SWITCH.into(),
                    Change::DevelopmentAccess(name.clone(), !on),
                    cx,
                );
            })))
        } else {
            switch.opacity(c.pane_dim).cursor_default()
        };
        let refreshing = self.restart.is_refreshing(agent);
        let session = match access
            .restart_context
            .as_deref()
            .map(|ctx| ctx.launch_state)
        {
            Some(LaunchState::Stopped) if !refreshing => "Agent stopped.",
            _ => match state.live.filter(|_| !refreshing) {
                Some(true) => "On in the running session.",
                Some(false) => "Off in the running session.",
                None => "Current access unknown.",
            },
        };
        let mut card = fold_card().child(
            line(true)
                .pr(px(t.space.s12))
                .child(div().text_color(c.text).child(selection::row_text(
                    self,
                    &format!("Saved {}. {session}", choice(on)),
                    cx,
                )))
                .child(div().flex_1())
                .child(switch),
        );
        let note = |text: &str| {
            ui::text(div().text_color(c.muted), &t.text.meta)
                .px(px(t.space.s12))
                .pb(px(t.space.s8))
                .child(selection::text(self, text, cx))
        };
        if let Some(reason) = &state.note {
            card = card.child(note(&core_text(reason)));
        } else if !state.available {
            card = card.child(note("Unavailable at the next start. Core gave no reason."));
        }
        card = card.child(note(
            "When on, the agent can read and run installed tools inside its sandbox. \
             This grants no access to personal files, credentials or other agents’ folders \
             outside the listed paths.",
        ));
        if !state.read_only.is_empty() {
            card = card.child(note("Read-only folders at the next start if enabled"));
            for path in &state.read_only {
                card = card.child(note(&core_text(path)));
            }
        }
        if state.writable.is_empty() {
            card = card.child(note(
                "No extra writable folders. The agent keeps its existing access, \
                 including its workspace, private home and temporary folder.",
            ));
        } else {
            card = card.child(note(
                "Only these extra folders become writable at the next start if enabled",
            ));
            for path in &state.writable {
                card = card.child(note(&core_text(path)));
            }
        }
        card.child(note(
            "Tools that need credentials from your home folder or write to their installation \
             folder may fail.",
        ))
        .child(note(
            "Approved commands run outside the sandbox. Neither setting turns the other on.",
        ))
    }
}
