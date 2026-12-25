//! What the page's title and line say of a join, in Settings and first run
//! alike.

use super::{Pane, Stage, own_tmux};
use agent_interface_roster::pro::Feature;
use gpui::SharedString;

/// The machine the profile's plan lives on.
pub(super) const HOME: &str = "the profile\u{2019}s home";

impl Pane {
    /// The page's title and line; none where its card has a title of its own.
    pub(in crate::desktop) fn words(&self) -> Option<(SharedString, SharedString)> {
        Some(match &self.stage {
            Stage::Asking => (
                "Join a profile".into(),
                "Paste a join code. To get one, open Settings › Profiles on the other machine, choose the profile, then Get a join code.".into(),
            ),
            Stage::Joining { name } => (
                format!("Joining {name}").into(),
                match self.standing() {
                    Some(line) => line.into(),
                    None => "Asking its home.".into(),
                },
            ),
            Stage::TooOld { .. } => ("Couldn't join".into(), own_tmux::CORE_TOO_OLD.into()),
            Stage::Waiting(pending) => {
                let name = &pending.profile_name;
                let line = match self.standing() {
                    Some(line) if self.cancelling => line.into(),
                    _ => format!("Waiting for approval on a machine of {name}. Before approving, check that it shows this fingerprint for this machine."),
                };
                (format!("Joining {name}").into(), line.into())
            }
            Stage::Ended {
                pro: Some(Feature::SecondProfile),
                ..
            } => return None,
            Stage::Ended { pro: Some(_), .. } => (
                format!("One step on {HOME}").into(),
                "Adding a machine to a profile is part of Pro, and the plan lives on its home."
                    .into(),
            ),
            Stage::Ended { title, note, .. } => (title.clone(), note.clone()),
            Stage::Joined {
                name,
                profile,
                already,
            } => {
                let (title, mut note) = if *already {
                    (
                        format!("Already joined {name}"),
                        format!("This machine was a machine of {name} before. Nothing changed."),
                    )
                } else {
                    (
                        format!("Joined {name}"),
                        format!("This machine is now a machine of {name}."),
                    )
                };
                if profile.is_some() {
                    note.push_str(" A workspace shows its agents.");
                }
                (title.into(), note.into())
            }
        })
    }
    /// Where a join stands that Core hasn't answered for, or that is being given
    /// up; none while it is on its way. The note says why.
    fn standing(&self) -> Option<&'static str> {
        if self.cancel_unanswered {
            Some("Not cancelled yet. The app keeps trying.")
        } else if self.cancelling {
            Some("Cancelling\u{2026}")
        } else if self.unanswered {
            Some("Not joined yet. The app keeps trying.")
        } else {
            None
        }
    }

    /// Whether the note is only Core's word that it can't take the join on yet:
    /// nothing went wrong, and nobody has to do anything.
    pub(super) fn note_is_quiet(&self) -> bool {
        self.not_yet && !self.cancelling
    }
}
