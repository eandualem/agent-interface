//! A remote pane without its session that needs nobody: it opens again by
//! itself, or the roster is about to say what became of its agent. It keeps its
//! last screen and says nothing at first, then only that it reconnects.

use agent_interface_roster::profiles::terminal::Access;
use gpui::{App, Context, Entity, Task};
use std::time::Duration;

use super::{LiveTerminal, Observation};
use crate::view::TerminalView;

/// How long a pane is without its session before it says so.
const MOMENT: Duration = Duration::from_millis(1_500);

/// The mark over the last screen, once the pane has been calm for a moment.
#[derive(Default)]
pub(super) struct Mark {
    due: bool,
    wait: Option<Task<()>>,
}

impl LiveTerminal {
    /// Whether the pane may stay calm. What it says of a stopped or another
    /// agent, or of a restart, comes before this. An open that a person began
    /// is calm only over a last screen: without one it is like any first open.
    pub(super) fn calm(&self, cx: &App) -> bool {
        // Once open, the session still has to send its own screen.
        let opens = |view: &Entity<TerminalView>| {
            let view = view.read(cx);
            (self.connecting && view.has_screen())
                || (self.error.is_none() && view.shows_last_screen())
        };
        self.target.remote().is_some()
            && (self.maintenance().reconnect
                || self.unheard()
                || self.view.as_ref().is_some_and(opens))
    }

    /// Whether its session is gone, and the roster has not been read since: the
    /// next read says whether its agent stopped or runs again.
    pub(super) fn unheard(&self) -> bool {
        let read = || {
            let attachment = self.target.leaf.attachment.as_ref()?;
            Observation::of(self.roster.as_ref()?, &attachment.session)
        };
        self.remote_restarting && read().is_some_and(|read| !read.is_since(self.gone))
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
}
