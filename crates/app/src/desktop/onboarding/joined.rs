//! A profile this computer joined, opened by first run: its service is started
//! if need be, the profile is waited for, and first run ends once a workspace
//! is saved with it. It has its agents already, so it gets no guide.

use super::{
    Event, FirstBind, NeedsChoice, Onboarding, SERVICE_POLL, SERVICE_WAIT, Service, missing,
    probe::{self, Core, Probe},
    remember,
    resume::{Kept, Resume, resume_profile, start_service},
};
use crate::{
    desktop::{Browser, components as ui, design::tokens, profile_join, profile_picker::message},
    profiles::{Client, Error},
};
use agent_interface_roster::profiles::Error as ProfileError;
use gpui::{AnyElement, Context, SharedString, Task, Window, div, prelude::*, px};
use std::time::Instant;

const NOT_SERVED: &str = "Agent Interface Core doesn\u{2019}t serve it on this computer yet.";
const NO_ANSWER: &str =
    "It doesn\u{2019}t answer on this computer yet. Check that the profile\u{2019}s home is on.";

/// The joined profile first run goes on with.
#[derive(Default)]
pub(super) struct Joined {
    /// Its name, once known.
    name: Option<SharedString>,
    /// Its ID, while it waits for a workspace to be saved with it.
    waits: Option<String>,
    /// Ends that wait with a reason; dropping it stops that.
    late: Option<Task<()>>,
}

/// What became of the profile first run carries on with.
pub(super) enum Carried {
    /// This computer is its home, or Core doesn't say: its guide is next.
    Own,
    /// It is gone, with the computer as it is now.
    Gone(Box<Probe>),
    /// This computer joined it, and it answers.
    Joined(Box<FirstBind>),
}

/// How the service stands where it can't be carried on with yet, and whether it is
/// one that was joined.
pub(super) type Stopped = (Service, bool);

/// Carry on with the profile `saved`, or with the one just `joined`, whose ID
/// Core may not have said. Blocks for a while; runs off the UI thread.
pub(super) fn carry_on(
    probe: &Probe,
    kept: &mut Kept,
    saved: Option<&str>,
    joined: bool,
) -> Result<Carried, Stopped> {
    let client = probe.client().ok_or_else(|| {
        let reason = "Agent Interface Core couldn't be reached.";
        (Service::Failed(reason.into()), joined)
    })?;
    let elsewhere = |id: &str| {
        let shown = client.show(id, &|| true);
        shown.is_ok_and(|profile| profile.item().home == Some(false))
    };
    let open = |kept: &mut Kept| -> Result<Carried, Stopped> {
        let bind = reach(&client, kept, saved).map_err(|service| (service, true))?;
        Ok(Carried::Joined(Box::new(bind)))
    };
    let Some(id) = saved.filter(|&id| !joined && !elsewhere(id)) else {
        return open(kept);
    };
    match resume_profile(probe, kept, id) {
        // The service had to be started before it could say.
        Ok(Resume::Ready) if elsewhere(id) => open(kept),
        Ok(Resume::Ready) => Ok(Carried::Own),
        Ok(Resume::Gone) => {
            let mut now = probe.clone();
            now.ask();
            Ok(Carried::Gone(Box::new(now)))
        }
        Err(service) => Err((service, elsewhere(id))),
    }
}

/// Wait until the joined profile answers here, then connect to it. Without its
/// ID it is the one this computer isn't the home of.
fn reach(client: &Client, kept: &mut Kept, id: Option<&str>) -> Result<FirstBind, Service> {
    let deadline = Instant::now() + SERVICE_WAIT;
    let mut started = false;
    loop {
        let reason = match client.list(&|| true) {
            // Core answers, and neither a start nor waiting changes this.
            Err(error @ Error::Profile(ProfileError::Unsupported)) => {
                return Err(Service::Failed(message(&error).into()));
            }
            Err(_) if !started => {
                start_service(client, kept)?;
                started = true;
                continue;
            }
            Err(_) => NOT_SERVED,
            Ok(items) => {
                let found = items.iter().find(|item| match id {
                    Some(id) => item.profile_id == id,
                    None => item.home == Some(false),
                });
                match found.map(|item| item.profile_id.as_str()) {
                    None => NOT_SERVED,
                    Some(id) => match probe::answers(Some(client.clone()), Some(id)) {
                        Core::Running => {
                            return connect(client, id)
                                .map_err(|error| Service::Failed(message(&error).into()));
                        }
                        Core::Failed(reason) | Core::Outdated(reason) => {
                            return Err(Service::Failed(reason));
                        }
                        _ => NO_ANSWER,
                    },
                }
            }
        };
        if Instant::now() >= deadline {
            return Err(Service::Failed(reason.into()));
        }
        std::thread::sleep(SERVICE_POLL);
    }
}

fn connect(client: &Client, id: &str) -> Result<FirstBind, Error> {
    let profile = client.show(id, &|| true)?;
    Ok(FirstBind {
        item: profile.item().clone(),
        connection: profile.connect().map_err(Error::Profile)?,
        client: client.clone(),
    })
}

impl Onboarding {
    /// Carry on with the joined profile `id`, also after a restart.
    pub(super) fn keep_joined(&mut self, id: &str) {
        self.joined.get_or_insert_default();
        self.resume = Some(id.to_owned());
        self.found = false;
        self.resume_identity = None;
        if self.directory.is_none() {
            remember(|settings| {
                settings.setup_profile = Some(id.to_owned());
                settings.setup_identity = None;
            });
        }
    }

    /// The join's page ended with this computer in the profile.
    pub(super) fn has_joined(&mut self, event: &profile_join::Joined, cx: &mut Context<Self>) {
        if self.leaving.is_some() {
            return;
        }
        self.joined.get_or_insert_default().name = Some(event.name.clone().into());
        if let Some(id) = &event.profile {
            self.keep_joined(id);
        }
        // The page has something to say first; its button comes here again.
        if event.stay {
            return;
        }
        self.way = None;
        self.repaired = false;
        self.service = Service::Checking;
        self.start_service(cx);
        cx.notify();
    }

    /// The joined profile answers: have a workspace bound to it. First run
    /// ends once that is saved, so closing before then carries on with it.
    pub(super) fn reached(&mut self, bind: FirstBind, cx: &mut Context<Self>) {
        self.keep_joined(&bind.item.profile_id);
        // The next check goes on, once nothing is missing.
        if self.probe.as_ref().is_none_or(|p| !missing(p).is_empty()) {
            self.repaired = false;
            self.service = Service::Checking;
            return;
        }
        let late = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(SERVICE_WAIT).await;
            let _ = view.update(cx, |view, cx| {
                view.not_bound(
                    "This window\u{2019}s library didn\u{2019}t open in time.",
                    cx,
                );
            });
        });
        let joined = self.joined.get_or_insert_default();
        joined.name = Some(bind.item.display_name.clone().into());
        joined.waits = Some(bind.item.profile_id.clone());
        joined.late = Some(late);
        self.service = Service::Ready;
        cx.emit(Event::Bind(Box::new(bind)));
    }

    /// The profile a workspace is still to be saved with.
    fn waits_for(&self) -> Option<&str> {
        let joined = self.joined.as_ref().filter(|_| self.leaving.is_none())?;
        joined.waits.as_deref()
    }

    /// No workspace was saved with the joined profile: say why.
    fn not_bound(&mut self, reason: &str, cx: &mut Context<Self>) {
        if self.waits_for().is_some() && self.service == Service::Ready {
            self.service = Service::Failed(reason.to_owned());
            cx.notify();
        }
    }

    /// The title and line while the joined profile is being opened.
    pub(super) fn opening_joined(&self) -> Option<(SharedString, SharedString, AnyElement)> {
        let name = self.joined.as_ref()?.name.as_ref()?;
        Some((
            format!("Joined {name}").into(),
            "Opening it on this computer\u{2026}".into(),
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(ui::sending_spinner("joined-opening"))
                .into_any_element(),
        ))
    }

    /// The screen for a joined profile that can't be opened, and why.
    pub(super) fn unreached(
        &self,
        reason: &str,
        main: Option<NeedsChoice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(SharedString, SharedString, AnyElement)> {
        let title = match &self.joined.as_ref()?.name {
            Some(name) => format!("Joined {name}"),
            None => "This computer joined a profile".into(),
        };
        let again = ui::setup_button("joined-again", "Try again", true, false)
            .debug_selector(|| "joined-again".into());
        let again = div()
            .w_full()
            .flex()
            .flex_col()
            .child(Self::main_button(again, main, cx))
            .child(Self::reason_copy("Copy the reason", reason, window, cx));
        let body = ui::setup_card(again).child(
            ui::setup_actions().gap(px(tokens().space.s20)).child(
                ui::text_action("joined-terminals", "Continue with terminals")
                    .debug_selector(|| "joined-terminals".into())
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.apply_choice(NeedsChoice::ContinueWithTerminals, cx)
                    })),
            ),
        );
        Some((
            title.into(),
            format!("It can\u{2019}t be opened yet. {reason}").into(),
            body.into_any_element(),
        ))
    }
}

impl Browser {
    /// End first run once the profile it joined has its workspace saved.
    pub(in crate::desktop) fn first_run_bound(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.save_failed || self.pending_profile.is_some() {
            return;
        }
        let Some((onboarding, _)) = &self.onboarding else {
            return;
        };
        let bound = onboarding.read(cx).waits_for().is_some_and(|id| {
            self.layout.as_ref().is_some_and(|layout| {
                let spaces = &layout.model().workspaces;
                spaces.iter().any(|s| s.profile_id.as_deref() == Some(id))
            })
        });
        if bound {
            onboarding.clone().update(cx, |view, cx| view.leave(cx));
        }
    }

    /// The save of that workspace failed. First run covers the window, so its
    /// own Try again repeats it; the failed one is dropped.
    pub(in crate::desktop) fn first_bind_unsaved(&mut self, cx: &mut Context<Self>) {
        let Some(onboarding) = self.onboarding.as_ref().map(|(view, _)| view.clone()) else {
            return;
        };
        if onboarding.read(cx).waits_for().is_none() {
            return;
        }
        tracing::warn!(
            event = "first_bind_save_failed",
            "The joined profile's workspace was not saved"
        );
        self.discard_save(cx);
        self.first_bind_dropped("Its workspace couldn\u{2019}t be saved.", cx);
    }

    /// The joined profile got no workspace, and nothing repeats that by itself.
    /// First run covers the window's own notice, so it says why.
    pub(in crate::desktop) fn first_bind_dropped(&mut self, reason: &str, cx: &mut Context<Self>) {
        if let Some((onboarding, _)) = &self.onboarding {
            onboarding
                .clone()
                .update(cx, |view, cx| view.not_bound(reason, cx));
        }
    }
}
