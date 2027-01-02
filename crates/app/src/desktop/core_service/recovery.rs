//! One watcher and one outstanding request per local service, shared between
//! windows. A window leaving the outage drops its interest, never a sent write.

use super::Kept;
use crate::{
    desktop::{Browser, navigation_origin::Origin},
    profiles::{Availability, Client, Error},
};
use agent_interface_roster::joining::Machine;
use gpui::{App, AppContext as _, Context, Entity, Global, Subscription, Task};
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
    time::Duration,
};

const AGAIN: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Services(HashMap<Machine, Entity<Service>>);
impl Global for Services {}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) enum Phase {
    #[default]
    Checking,
    Updating,
    Ready,
    Starting,
    Failed(String),
    Returned,
}

#[derive(Default)]
struct Service {
    phase: Phase,
    /// The listener last seen ([`Machine::bound`]).
    seen: Option<(u64, i64, i64)>,
    kept: Kept,
    interested: Weak<()>,
    monitor: Option<Task<()>>,
}

impl Service {
    fn shared(machine: &Machine, cx: &mut App) -> Entity<Self> {
        if let Some(service) = cx.default_global::<Services>().0.get(machine) {
            return service.clone();
        }
        let service = cx.new(|_| Self::default());
        cx.default_global::<Services>()
            .0
            .insert(machine.clone(), service.clone());
        service
    }

    fn watch(&mut self, client: Client, cx: &mut Context<Self>) -> Arc<()> {
        if let Some(active) = self.interested.upgrade() {
            return active;
        }
        let active = Arc::new(());
        self.interested = Arc::downgrade(&active);
        if self.phase != Phase::Starting {
            // The listener may have returned and stopped again while nobody
            // was watching. Only a start still in flight spans that gap.
            self.kept = None;
            self.phase = Phase::Checking;
            self.poll(client, cx);
        }
        active
    }

    fn poll(&mut self, client: Client, cx: &mut Context<Self>) {
        let interested = self.interested.clone();
        let mut missed = self.phase == Phase::Updating;
        self.monitor = Some(cx.spawn(async move |this, cx| {
            if missed {
                cx.background_executor().timer(AGAIN).await;
            }
            while interested.strong_count() > 0 {
                let Ok(offered) = this.read_with(cx, |service, _| service.offered()) else {
                    break;
                };
                let check = client.clone();
                let watching = interested.clone();
                let (seen, result) = cx
                    .background_executor()
                    .spawn(async move {
                        // Read first: one that is replaced meanwhile is new next time.
                        let seen = check.machine().and_then(|machine| machine.bound());
                        // Once offered, only watch for the listener to return.
                        // A press checks the upgrade record again independently.
                        let result = if missed && !offered {
                            check.service_availability(&|| watching.strong_count() > 0)
                        } else {
                            match check.machine().and_then(|machine| machine.listening()) {
                                Some(true) => Availability::Listening,
                                Some(false) => Availability::Stopped,
                                None => Availability::Unknown,
                            }
                        };
                        (seen, result)
                    })
                    .await;
                if interested.strong_count() == 0 {
                    break;
                }
                let _ = this.update(cx, |service, cx| {
                    let next = match &result {
                        Availability::Listening => {
                            service.kept = None;
                            Phase::Returned
                        }
                        Availability::Stopped if offered => return,
                        Availability::Stopped if missed => Phase::Ready,
                        Availability::Updating => Phase::Updating,
                        // Try again looks at it anew, once it was updated.
                        Availability::TooOld(version) => Phase::Failed(
                            crate::desktop::profile_picker::core_too_old(version, client.program()),
                        ),
                        _ => Phase::Checking,
                    };
                    // Core can stop and return between two looks, after the lookup
                    // that the first return led to: another listener is a return too.
                    let another = next == Phase::Returned && service.seen != seen;
                    if next == Phase::Returned {
                        service.seen = seen;
                    }
                    if service.phase != next || another {
                        service.phase = next;
                        cx.notify();
                    }
                });
                missed = matches!(result, Availability::Stopped | Availability::Updating);
                cx.background_executor().timer(AGAIN).await;
            }
        }));
    }

    fn offered(&self) -> bool {
        matches!(self.phase, Phase::Ready | Phase::Failed(_))
    }

    fn press(&mut self, client: Client, cx: &mut Context<Self>) {
        if !self.offered() {
            return;
        }
        self.monitor = None;
        self.phase = Phase::Starting;
        let mut kept = self.kept.take();
        let work = cx.background_executor().spawn(async move {
            let result = super::start_if_stopped(&client, &mut kept);
            (client, result, kept)
        });
        cx.spawn(async move |this, cx| {
            let (client, result, kept) = work.await;
            let _ = this.update(cx, |service, cx| {
                service.kept = kept;
                service.phase = match result {
                    Ok(Availability::Listening) => {
                        // The listener may have returned before we sent anything.
                        service.kept = None;
                        Phase::Returned
                    }
                    Ok(Availability::Updating) => Phase::Updating,
                    Ok(_) => Phase::Checking,
                    Err(reason) => Phase::Failed(reason),
                };
                service.poll(client, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

/// What Enter and Space press in the notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::desktop) enum Selected {
    Start,
    Copy,
}

/// Subscription for the selected workspace alone.
pub(in crate::desktop) struct Watch {
    pub(super) origin: Origin,
    machine: Machine,
    service: Entity<Service>,
    _changes: Subscription,
    _interest: Arc<()>,
    pub(super) panel_key: bool,
    pub(super) selected: Option<Selected>,
    /// The reason that was copied, until the service is tried again.
    pub(super) copied: Option<String>,
}

impl Watch {
    pub(in crate::desktop) fn focus_panel(&mut self, cx: &App) {
        self.panel_key = self.service.read(cx).offered();
    }

    pub(super) fn phase<'a>(&'a self, cx: &'a App) -> &'a Phase {
        &self.service.read(cx).phase
    }
}

impl Browser {
    fn cold(&self) -> bool {
        self.layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .and_then(|space| self.workspace_profiles.failure(space))
            == Some(&Error::NotRunning)
    }

    pub(in crate::desktop) fn panel_notice(&self) -> bool {
        !self.railed()
            && !self.agents_collapsed
            && self
                .layout
                .as_ref()
                .is_some_and(|layout| layout.model().show_agents)
    }

    /// With AGENTS out of sight the line belongs to just one visible finder,
    /// even when a terminal beside it has the keys.
    pub(in crate::desktop) fn service_pane(&self, cx: &App) -> Option<&String> {
        let selected = self.keyboard_pane().map(|pane| &pane.id);
        self.new_panes
            .iter()
            .filter(|(_, (pane, _))| pane.read(cx).shows_service_line())
            .map(|(id, _)| id)
            .min_by_key(|&id| (Some(id) != selected, id))
    }

    pub(super) fn outage(&self, cx: &App) -> Option<(&Client, Machine)> {
        if self.window_hidden || self.profile_flow_here(cx) || self.onboarding.is_some() {
            return None;
        }
        let bound = self
            .active_agents()
            .is_some_and(|agents| agents.not_answering())
            && (self.panel_notice() || self.service_pane(cx).is_some());
        if !self.cold() && !bound {
            return None;
        }
        let client = self.profile_client.as_ref()?.as_ref().ok()?;
        Some((client, client.machine()?))
    }

    pub(in crate::desktop) fn watch_service(&mut self, cx: &mut Context<Self>) {
        let Some((client, machine)) = self.outage(cx) else {
            // Keep the same watch through the lookup it triggered. If that
            // also says NotRunning, a steady listener must not start a loop.
            if let Some(watch) = &self.service_watch
                && watch.phase(cx) == &Phase::Returned
                && self.selected_origin_is_current(Some(&watch.origin))
                && self.profile_content_unavailable()
                && self.profile_failure().is_none()
            {
                return;
            }
            self.service_watch = None;
            return;
        };
        let Some(origin) = self.selected_navigation_origin() else {
            return;
        };
        if self
            .service_watch
            .as_ref()
            .is_some_and(|watch| watch.origin == origin && watch.machine == machine)
        {
            return;
        }
        let service = Service::shared(&machine, cx);
        let interest = service.update(cx, |service, cx| service.watch(client.clone(), cx));
        let changes = cx.observe(&service, |browser, service, cx| {
            let Some(watch) = &browser.service_watch else {
                return;
            };
            if watch.service != service || !browser.selected_origin_is_current(Some(&watch.origin))
            {
                return;
            }
            let origin = watch.origin.clone();
            if !matches!(service.read(cx).phase, Phase::Failed(_))
                && let Some(watch) = &mut browser.service_watch
            {
                watch.copied = None;
                // Copy is gone: the button beside it keeps the keys.
                watch.selected = watch.selected.map(|_| Selected::Start);
            }
            if service.read(cx).phase == Phase::Returned && browser.cold() {
                browser.retry_profile(Some(&origin), cx);
            }
            if matches!(
                service.read(cx).phase,
                Phase::Checking | Phase::Updating | Phase::Returned
            ) {
                browser.clear_service_keys(cx);
            }
            cx.notify();
        });
        // Another window may already have observed the return. There
        // will be no change notification for this new subscriber.
        if service.read(cx).phase == Phase::Returned && self.cold() {
            let browser = cx.entity().downgrade();
            let target = origin.clone();
            cx.defer(move |cx| {
                let _ = browser.update(cx, |browser, cx| browser.retry_profile(Some(&target), cx));
            });
        }
        self.service_watch = Some(Watch {
            origin,
            machine,
            service,
            _changes: changes,
            _interest: interest,
            panel_key: false,
            selected: None,
            copied: None,
        });
    }

    pub(super) fn press_start(&self, origin: &Origin, cx: &mut Context<Self>) {
        let Some(watch) = &self.service_watch else {
            return;
        };
        let Some((client, machine)) = self.outage(cx) else {
            return;
        };
        if &watch.origin == origin
            && self.selected_origin_is_current(Some(origin))
            && watch.machine == machine
        {
            watch
                .service
                .update(cx, |service, cx| service.press(client.clone(), cx));
        }
    }
}
