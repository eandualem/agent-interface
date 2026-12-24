//! A remote pane without its session that needs nobody: it opens again by
//! itself, or the roster is about to say what became of its agent. It keeps its
//! last screen and says nothing at first, then only that it reconnects.

use agent_interface_roster::profiles::terminal::Access;
use gpui::{App, Context, Entity, Task};
use std::time::Duration;

use super::{LiveTerminal, Observation};
use crate::{desktop::silence::Silence, view::TerminalView};

/// How long a pane is without its session before it says so.
const MOMENT: Duration = Duration::from_millis(1_500);

/// The mark over the last screen, once the pane has been calm for a moment.
#[derive(Default)]
pub(super) struct Mark {
    due: bool,
    wait: Option<Task<()>>,
}

/// What the roster leaves open about the agent of a remote pane that shows no
/// session.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Doubt {
    /// Its session is over, and the roster has not been read since: the next
    /// read says whether its agent stopped or runs again.
    unheard: bool,
    /// Its session is over, and the roster cannot say what became of its agent,
    /// which may run again or never come back.
    pub(super) unknown: bool,
    /// What the pane says of its agent's machine, when nothing is known of the
    /// agent because of that.
    pub(super) silence: Option<String>,
}

impl LiveTerminal {
    pub(super) fn doubt(&self, cx: &App) -> Doubt {
        let read = || {
            let attachment = self.target.leaf.attachment.as_ref()?;
            let (agents, name) = (self.roster.as_ref()?, &attachment.session);
            Some((Observation::of(agents, name), agents.silence(name)))
        };
        let shows_none = self.target.remote().is_some() && !self.attached(cx);
        let Some((read, silence)) = shows_none.then(read).flatten() else {
            return Doubt::default();
        };
        let since = read.as_ref().map(|read| read.is_since(self.gone));
        Doubt {
            unheard: self.remote_restarting && since == Some(false),
            unknown: self.remote_restarting && since.is_none(),
            silence: silence.as_ref().map(words),
        }
    }

    /// Whether the pane may stay calm. What it says of a stopped or another
    /// agent, or of a restart, comes before this. An open that a person began
    /// is calm only over a last screen: without one it is like any first open.
    pub(super) fn calm(&self, doubt: &Doubt, cx: &App) -> bool {
        // Once open, the session still has to send its own screen.
        let opens = |view: &Entity<TerminalView>| {
            let view = view.read(cx);
            (self.connecting && view.has_screen())
                || (self.error.is_none() && view.shows_last_screen())
        };
        self.target.remote().is_some()
            && (self.maintenance().reconnect
                || doubt.unheard
                || self.view.as_ref().is_some_and(opens))
    }

    /// Whether the mark is due, asked at each draw with whether there is a last
    /// screen that stays `calm`. A loss that is over within a moment shows none.
    pub(super) fn marked(&mut self, calm: bool, cx: &mut Context<Self>) -> bool {
        if !calm {
            self.mark = Mark::default();
        } else if self.mark.wait.is_none() {
            self.mark.wait = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(MOMENT).await;
                let _ = this.update(cx, |terminal, cx| {
                    terminal.mark.due = true;
                    cx.notify();
                });
            }));
        }
        self.mark.due
    }
}

/// What a pane says of its agent's machine while nothing is known of the agent.
fn words(silence: &Silence) -> String {
    match silence {
        Silence::Away {
            machine,
            seen: Some(seen),
        } => format!("{machine} is out of reach, last seen {seen}"),
        Silence::Away {
            machine,
            seen: None,
        } => format!("{machine} is out of reach"),
        Silence::Unreported => "No report from its machine yet".into(),
    }
}

/// What the bar over a remote terminal says: also what one can do in it, while
/// its session is `attached`.
pub(super) fn bar(access: Access, attached: bool) -> &'static str {
    match access {
        _ if !attached => "Remote terminal",
        Access::Watch => "Remote terminal · Watch only",
        Access::Type => "Remote terminal · Can type",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_says_that_one_can_type_only_while_there_is_a_session() {
        assert_eq!(bar(Access::Type, true), "Remote terminal · Can type");
        assert_eq!(bar(Access::Type, false), "Remote terminal");
        assert_eq!(bar(Access::Watch, false), "Remote terminal");
    }

    #[test]
    fn a_machine_out_of_reach_is_named_with_when_it_was_last_seen() {
        let away = |seen: Option<&str>| Silence::Away {
            machine: "build-box".into(),
            seen: seen.map(Into::into),
        };
        assert_eq!(
            words(&away(Some("5m ago"))),
            "build-box is out of reach, last seen 5m ago"
        );
        assert_eq!(words(&away(None)), "build-box is out of reach");
    }
}
