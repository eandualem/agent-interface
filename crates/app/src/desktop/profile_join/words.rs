//! What the page's title and line say of a join, in Settings and first run
//! alike.

use super::{Pane, Stage};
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
                "Paste a join code. On a machine of the profile, open Settings › Profiles, the profile, and choose Get a join code.".into(),
            ),
            Stage::Joining { name } => {
                // The note says why, in Core's words.
                let line = if self.unanswered {
                    "It isn\u{2019}t through yet. It is asked again by itself."
                } else {
                    "Asking its home."
                };
                (format!("Joining {name}").into(), line.into())
            }
            Stage::Waiting(pending) => {
                let name = &pending.profile_name;
                (
                    format!("Joining {name}").into(),
                    format!("Waiting for approval on a machine of {name}. Before approving, check that it shows this fingerprint for this machine.").into(),
                )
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
}
