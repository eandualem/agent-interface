//! A profile removed from this computer: the workspaces that were on it, New
//! profile's screens and first run stand on nothing any more. The workspace
//! keeps its tabs, and the profile joined instead opens in it.

use crate::{desktop::Browser, profiles::selection::Selection};
use agent_interface_roster::profiles::{Connection, Item};
use gpui::{App, Context, Global, SharedString, Window};
use std::collections::HashMap;

/// The profiles being removed, by ID, with their names. Their service stops them
/// first and has them as failed meanwhile, which is no failure to show.
#[derive(Default)]
struct Removals(HashMap<String, SharedString>);

impl Global for Removals {}

/// The removal of the profile `id` was asked for.
pub(in crate::desktop) fn removal_began(id: &str, name: &str, cx: &mut App) {
    let removals = &mut cx.default_global::<Removals>().0;
    removals.insert(id.to_owned(), name.to_owned().into());
    cx.refresh_windows();
}

/// It has ended, either way. A workspace still on the profile looks for it again:
/// what it met meanwhile was the removal.
pub(in crate::desktop) fn removal_ended(id: &str, cx: &mut App) {
    cx.default_global::<Removals>().0.remove(id);
    for window in cx.windows() {
        let Some(window) = window.downcast::<Browser>() else {
            continue;
        };
        let _ = window.update(cx, |browser, _, cx| {
            let spaces = browser.layout.iter().flat_map(|l| &l.model().workspaces);
            let failed: Vec<_> = spaces
                .filter(|space| space.profile_id.as_deref() == Some(id))
                .filter(|space| browser.workspace_profiles.failure(space).is_some())
                .cloned()
                .collect();
            for space in &failed {
                browser.workspace_profiles.retry(space);
            }
            cx.notify();
        });
    }
}

/// The name of the profile `id` while it is being removed.
pub(in crate::desktop) fn being_removed(id: &str, cx: &App) -> Option<SharedString> {
    cx.try_global::<Removals>()?.0.get(id).cloned()
}

/// The profile `id` is gone: put every window right that knew it. Windows on one
/// library share what the first of them saves.
pub(in crate::desktop) fn profile_removed(id: &str, cx: &mut App) {
    let windows: Vec<_> = cx
        .windows()
        .into_iter()
        .filter_map(|window| window.downcast::<Browser>())
        .collect();
    // One window of the default library looks at the computer again: the one the
    // person is in, under Settings, once that closes. Another would ask at once,
    // over its terminals, while a profile is still being joined here.
    let default = |under_settings: bool| {
        windows.iter().copied().find(|window| {
            window.read(cx).is_ok_and(|browser| {
                browser.directory.is_none() && (!under_settings || browser.settings.is_some())
            })
        })
    };
    let looks = default(true).or_else(|| default(false));
    let mut libraries = Vec::new();
    for window in windows {
        let looks = looks.is_some_and(|looks| looks.window_id() == window.window_id());
        let _ = window.update(cx, |browser, _, cx| {
            let first = !libraries.contains(&browser.directory);
            if first {
                libraries.push(browser.directory.clone());
            }
            if looks {
                browser.deferred_upgrade_onboarding = Some(browser.library_generation);
            }
            browser.leave_removed_profile(id, first, cx);
        });
    }
}

impl Browser {
    /// The name of the selected workspace's profile while it is being removed, or
    /// gone and not yet off the workspace.
    pub(in crate::desktop) fn profile_going(&self, cx: &App) -> Option<SharedString> {
        let space = self.layout.as_ref()?.model().workspace()?;
        let id = space.profile_id.as_deref()?;
        being_removed(id, cx).or_else(|| {
            let left = self.removed_profile.as_deref() == Some(id);
            left.then(|| {
                self.workspace_profiles
                    .profile_name(space)
                    .unwrap_or("the profile")
            })
            .map(|name| name.to_owned().into())
        })
    }

    fn leave_removed_profile(&mut self, id: &str, saves: bool, cx: &mut Context<Self>) {
        let on_it = self
            .profile_flow
            .as_ref()
            .is_some_and(|(flow, _)| flow.read(cx).profile_id() == Some(id));
        if on_it {
            self.profile_flow = None;
        }
        if let Some((onboarding, _)) = &self.onboarding {
            onboarding
                .clone()
                .update(cx, |view, cx| view.profile_removed(id, cx));
        }
        self.first_bind.take_if(|bind| bind.item.profile_id == id);
        // Each window notes it, as the joined profile may open in any of them.
        self.unbound_workspace = self.layout.as_ref().and_then(|layout| {
            let spaces = &layout.model().workspaces;
            let left = spaces.iter().find(|s| s.profile_id.as_deref() == Some(id));
            left.map(|space| space.id.clone())
        });
        if saves {
            self.removed_profile = Some(id.to_owned());
            self.unbind_removed_profile(cx);
        }
        cx.notify();
    }

    /// Take the removed profile off its workspaces, as soon as nothing else is
    /// being saved. Runs again with each draw until the layout has none on it: a
    /// save that met another window's change dropped this one. One that failed
    /// waits for Retry or Discard, as any other.
    pub(in crate::desktop) fn unbind_removed_profile(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        let (Some(layout), Some(id)) = (&self.layout, &self.removed_profile) else {
            return;
        };
        let (base, mut proposed) = layout.save_snapshot();
        let mut unbound = None;
        for space in &mut proposed.workspaces {
            if space.profile_id.as_ref() == Some(id) {
                crate::adoption::release(space);
                unbound.get_or_insert_with(|| space.id.clone());
            }
        }
        if unbound.is_none() {
            self.removed_profile = None;
            return;
        }
        self.unbound_workspace = unbound;
        self.pending_save = Some((base, proposed));
        self.save(cx);
    }

    /// The failed save is about to be discarded. Where it was the one that takes
    /// the removed profile off, that is given up with it, or it would come back
    /// and fail again. Another's leaves it to be done.
    pub(in crate::desktop) fn discard_removed_profile(&mut self) {
        let ours = self
            .pending_save
            .as_ref()
            .zip(self.removed_profile.as_ref())
            .is_some_and(|((_, proposed), id)| {
                let on_it = |space: &agent_interface_model::Workspace| {
                    space.profile_id.as_ref() == Some(id)
                };
                !proposed.workspaces.iter().any(on_it)
            });
        if ours {
            self.removed_profile = None;
        }
    }

    /// The workspace a removed profile left in this window, for `profile` to open
    /// in. None where that was deleted or given another profile meanwhile, or
    /// `profile` has one already.
    pub(super) fn left_workspace(&mut self, profile: &str) -> Option<String> {
        self.unbound_workspace.as_ref()?;
        // Another window may have been the one to save it.
        if let Some(update) = self
            .library
            .as_ref()
            .and_then(crate::library::Library::take_update)
        {
            self.apply(update);
        }
        let id = self.unbound_workspace.as_ref()?;
        let spaces = &self.layout.as_ref()?.model().workspaces;
        let free = spaces
            .iter()
            .any(|space| &space.id == id && space.profile_id.is_none());
        let taken = spaces
            .iter()
            .any(|space| space.profile_id.as_deref() == Some(profile));
        (free && !taken).then(|| id.clone())
    }

    /// Show the workspace `id`, which has no profile, and give it `profile`, as
    /// Choose profile does: its tabs stay. One that wasn't `reached` it gets all
    /// the same, and says itself why it can't be.
    pub(super) fn open_in_unbound(
        &mut self,
        id: &str,
        profile: &str,
        reached: Option<(&Item, &Connection)>,
        cx: &mut Context<Self>,
    ) {
        if let Some(layout) = &mut self.layout {
            layout.model_mut().choose_workspace(id);
        }
        self.change_profile(id, None, profile, reached, cx);
        cx.notify();
    }

    /// Show the workspace of the profile just joined. It opens in the one a
    /// removed profile left, with its tabs, unless that was deleted or given
    /// another profile meanwhile.
    pub(in crate::desktop) fn open_joined_workspace(
        &mut self,
        profile: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.left_workspace(profile).is_none() {
            return self.open_profile_workspace(profile, name, window, cx);
        }
        let mut selection = Selection::default();
        let attempt = match &self.profile_client {
            Some(Ok(client)) => selection.begin(client, profile).ok(),
            _ => None,
        };
        let work = cx
            .background_executor()
            .spawn(async move { attempt.map(|attempt| attempt.run()) });
        let (profile, name) = (profile.to_owned(), name.to_owned());
        let generation = self.library_generation;
        cx.spawn_in(window, async move |this, cx| {
            let completion = work.await;
            let _ = this.update_in(cx, |browser, window, cx| {
                if browser.library_generation != generation {
                    return;
                }
                // Another press, or another window, may have opened it meanwhile.
                let Some(id) = browser.left_workspace(&profile) else {
                    return browser.open_profile_workspace(&profile, &name, window, cx);
                };
                let selected = completion.and_then(|completion| selection.accept(completion));
                let selected = selected.and_then(Result::ok);
                let reached = selected
                    .as_ref()
                    .map(|selected| (selected.item(), selected.connection()));
                browser.open_in_unbound(&id, &profile, reached, cx);
                window.activate_window();
            });
        })
        .detach();
    }
}
