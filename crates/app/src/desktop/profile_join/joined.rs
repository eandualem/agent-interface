//! After the join: the folder it sent is made where Core did not make it, and
//! first run hears that this machine is in the profile. What the computer lacks
//! to sandbox the profile's agents is asked meanwhile.

use super::{Pane, Stage, home};
use crate::desktop::sandbox_help::{SandboxHelp, Step};
use gpui::{Context, EventEmitter, div, prelude::*};
use std::{
    io::ErrorKind,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

/// This machine is in the profile, for first run to go on with.
#[derive(Clone)]
pub(in crate::desktop) struct Joined {
    /// Its ID, when Core serves it here.
    pub profile: Option<String>,
    pub name: String,
    /// The page has something to say first; its button sends this again.
    pub stay: bool,
}

impl EventEmitter<Joined> for Pane {}

impl Pane {
    /// Whether first run shows this join as gone through, which nothing leaves.
    pub(super) fn stays_joined(&self) -> bool {
        self.first_run && matches!(self.stage, Stage::Joined { .. })
    }

    /// Ask Core whether this computer can sandbox an agent, beside the join just
    /// sent, which doesn't wait for it: the first answer can take a while.
    pub(super) fn ask_sandbox(&mut self, cx: &mut Context<Self>) {
        let (client, left) = (self.client.clone(), !self.first_run);
        let sandbox = cx.new(|cx| {
            let mut sandbox = SandboxHelp::new(client, None, None);
            sandbox.left = left;
            sandbox.check(cx);
            sandbox
        });
        let changed = cx.observe(&sandbox, |_, _, cx| cx.notify());
        self.sandbox = Some((sandbox, changed));
    }

    /// Whether Core said by now that this computer lacks something for it.
    fn lacks_sandbox(&self, cx: &gpui::App) -> bool {
        let sandbox = self.sandbox.as_ref();
        sandbox.is_some_and(|(sandbox, _)| sandbox.read(cx).step() == Some(Step::Missing))
    }

    /// Whether the way on is ready: whatever the computer lacks and whatever is
    /// asked, but not while the service restarts from this page. A workspace
    /// opened then can't reach its profile, and doesn't try again by itself.
    pub(super) fn opens(&self, cx: &gpui::App) -> bool {
        let sandbox = self.sandbox.as_ref();
        !sandbox.is_some_and(|(sandbox, _)| sandbox.read(cx).restarting())
    }

    /// What the computer lacks and how to add it, under the way on.
    pub(super) fn sandbox_place(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let (sandbox, _) = self.sandbox.as_ref()?;
        let help = sandbox.update(cx, |sandbox, cx| sandbox.help_and_button(cx))?;
        Some(div().debug_selector(|| "join-sandbox".into()).child(help))
    }

    /// The join ended with this machine in the profile. A Core from before it
    /// made the folder itself leaves that to the app; one joined before keeps
    /// what it has.
    pub(super) fn landed(&mut self, cx: &mut Context<Self>) {
        self.joined_after_removal();
        if matches!(self.stage, Stage::Joined { already: true, .. }) {
            return self.say_joined(cx);
        }
        let folder = self.folder.clone();
        let work = cx
            .background_executor()
            .spawn(async move { make(&folder).map_err(|why| (folder, why)) });
        cx.spawn(async move |this, cx| {
            let made = work.await;
            let _ = this.update(cx, |pane, cx| {
                if let (Err((folder, why)), Stage::Joined { name, .. }) = (made, &pane.stage) {
                    tracing::warn!(event = "joined_folder_not_made", "A joined profile's folder was not made");
                    pane.note = Some(
                        format!("This machine joined {name}, but the folder for its work, {folder}, couldn\u{2019}t be made: {why}. Make it yourself, so its agents can work here.")
                            .into(),
                    );
                }
                pane.say_joined(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Say so to first run, which waits where there is something to read: about
    /// the folder, what the computer lacks, where that is known by now, or that
    /// the join was through before it could be given up.
    fn say_joined(&mut self, cx: &mut Context<Self>) {
        let Stage::Joined { name, profile, .. } = &self.stage else {
            return;
        };
        let (name, profile) = (name.to_string(), profile.clone());
        self.waits = self.note.is_some() || self.cancelling || self.lacks_sandbox(cx);
        // Where first run goes on, the page is gone before the service answers.
        if let (Some(profile), Some((sandbox, _))) = (&profile, &self.sandbox)
            && (self.waits || !self.first_run)
        {
            sandbox.update(cx, |sandbox, cx| sandbox.serves(profile.clone(), cx));
        }
        let stay = self.waits;
        cx.emit(Joined {
            profile,
            name,
            stay,
        });
    }

    /// What there was to say was read: first run goes on.
    pub(super) fn go_on(&mut self, cx: &mut Context<Self>) {
        if let Stage::Joined { name, profile, .. } = &self.stage
            && self.opens(cx)
        {
            let (name, profile) = (name.to_string(), profile.clone());
            cx.emit(Joined {
                profile,
                name,
                stay: false,
            });
        }
    }
}

/// Make the folder `typed` and what is missing above it, for this user alone,
/// unless something is there.
fn make(typed: &str) -> Result<(), String> {
    let path = match (typed.strip_prefix("~/"), home()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(typed),
    };
    if !path.is_absolute() {
        return Err("it isn\u{2019}t a full path".into());
    }
    if exists(&path) {
        return Ok(());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&path)
        .map_err(|error| error.kind().to_string())
}

fn exists(path: &Path) -> bool {
    !std::fs::metadata(path)
        .is_err_and(|error| matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory))
}
