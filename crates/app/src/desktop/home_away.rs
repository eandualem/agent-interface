//! What a workspace says while its profile's home moves to another machine, or
//! has moved where this one can't follow: one line above the panes, or the page
//! in their place when the app was opened meanwhile.

use agent_interface_roster::profiles::home_move::{HomeAway, HomeMove, Phase};
use gpui::{Context, Div, div, prelude::*, px};

use super::{
    Browser, components as ui,
    design::{colors, tokens},
    views::{byte_size, local_clock},
};

/// The move while it goes on, which Core gives in the pause.
fn under_way(away: &HomeAway) -> Option<&HomeMove> {
    match away {
        HomeAway::Moving { movement, .. } => movement.as_deref().filter(|m| m.under_way()),
        HomeAway::Moved { .. } => None,
    }
}

/// What goes on, and what more is known of it.
pub(super) fn words(away: &HomeAway) -> (String, String) {
    match away {
        HomeAway::Moved { home } => (
            match home {
                Some(home) => format!("This profile\u{2019}s home is on {home} now."),
                None => "This profile\u{2019}s home is on another machine now.".into(),
            },
            "This computer can\u{2019}t follow it there by itself.".into(),
        ),
        HomeAway::Moving { message, .. } => match under_way(away) {
            Some(movement) => (
                format!(
                    "This profile\u{2019}s home is moving to {}.",
                    movement.to.name
                ),
                progress(movement),
            ),
            None => (
                "This profile\u{2019}s home is moving to another machine.".into(),
                sentence(message),
            ),
        },
    }
}

/// Core's own words, which may begin as the end of another sentence would.
fn sentence(message: &str) -> String {
    let mut rest = message.chars();
    match rest.next() {
        Some(first) => first.to_uppercase().chain(rest).collect(),
        None => String::new(),
    }
}

/// All of it on one line. Core's sentence says by itself that the home moves.
fn line(away: &HomeAway) -> String {
    let (title, note) = words(away);
    let own = matches!(away, HomeAway::Moving { .. }) && under_way(away).is_none();
    match (note.is_empty(), own) {
        (true, _) => title,
        (false, true) => note,
        (false, false) => format!("{title} {note}"),
    }
}

/// How far the copying is and when it ends at the latest, which is not when the
/// profile is back: that no one can say.
pub(super) fn progress(movement: &HomeMove) -> String {
    if movement.phase == Phase::HandingOver {
        return format!("{} is taking over.", movement.to.name);
    }
    // What is left is small beside the whole for most of the pause.
    let copied =
        movement
            .bytes_total
            .map(|total| match total.saturating_sub(movement.bytes_done) {
                0 => format!("{} copied.", byte_size(total)),
                left => format!("{} of {} left to copy.", byte_size(left), byte_size(total)),
            });
    let ends = movement
        .pause_ends_at
        .as_deref()
        .filter(|at| chrono::DateTime::parse_from_rfc3339(at).is_ok())
        .map(|at| format!("Copying ends by {} at the latest.", local_clock(at)));
    [copied, ends]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

impl Browser {
    /// The line above the selected workspace's panes, which stay as last read.
    pub(super) fn home_line(&self) -> Option<Div> {
        let away = self.active_agents()?.away()?;
        let (t, c) = (tokens(), colors());
        Some(
            ui::text(
                div()
                    .debug_selector(|| "home-away".into())
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .px(px(t.space.s12))
                    .py(px(t.space.s6))
                    .gap(px(t.space.s8))
                    .bg(c.accent_soft)
                    .border_b(px(t.size.hairline))
                    .border_color(c.line)
                    .text_color(c.text),
                &t.text.status,
            )
            .child(ui::icon("house", t.size.icon - 1.0, c.accent_text))
            .child(div().flex_1().min_w_0().child(line(&away))),
        )
    }

    /// Ask again for the profile of `workspace` when Core said so, while its home
    /// moves. A window in the background asks once it is drawn.
    pub(super) fn follow_home(&mut self, workspace: &str, cx: &mut Context<Self>) {
        let Some((profile, wait)) = self.workspace_profiles.ask_again_in(workspace) else {
            return;
        };
        let asked = profile.clone();
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |browser, cx| {
                browser.workspace_profiles.ask_again(&asked);
                cx.notify();
            });
        });
        self.home_timers.insert(profile, timer);
    }
}

#[cfg(test)]
mod tests;
