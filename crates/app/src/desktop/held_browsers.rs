//! The signed-in browsers that agents hold, on every machine of the profile:
//! which there are, their rows in the agents panel, and opening one of this
//! machine in a Browser view for as long as its hold lasts. Only one on this
//! machine can be watched: Core gives the owner its Chrome's endpoint on that
//! machine's loopback.
use super::{
    Browser,
    agent_groups::{HeldRow, machine_display_name},
    browser_view::{Watched, asker, named_key, page_label},
    handover_requests::Hold,
    site_requests::SiteRequests,
    workspace_profiles::Route,
};
use crate::agent_browser;
use agent_interface_roster::profiles::{
    Connection, Error,
    browsers::{
        self,
        handover::{Handover, HandoverState},
    },
};
use gpui::{Context, Entity, Window};

pub(super) mod following;
pub(super) mod handover_view;

use following::Pause;
#[cfg(test)]
mod tests;

/// A signed-in browser that an agent holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Held {
    /// The browser, by ID.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The agent holding it.
    pub agent: String,
    /// Since when, as the service gives it: what tells one hold from the
    /// next.
    pub since: String,
    /// The machine it is on, by name, when that is not this one.
    pub elsewhere: Option<String>,
    /// Its handover to the person, while there is one; never one from a
    /// service that doesn't list them.
    pub handover: Option<Handover>,
}

impl Held {
    /// The hold: what the browser is watched and handed over under.
    pub(super) fn hold(&self) -> Hold {
        (self.id.clone(), self.since.clone())
    }

    /// Whether this is `hold`.
    pub(super) fn is(&self, (id, since): &Hold) -> bool {
        &self.id == id && &self.since == since
    }

    /// Whether the browser is on this machine.
    pub(super) fn here(&self) -> bool {
        self.elsewhere.is_none()
    }

    /// Whether the person has the browser's window.
    pub(super) fn with_person(&self) -> bool {
        let state = self.handover.as_ref().map(|handover| handover.state);
        state == Some(HandoverState::WithPerson)
    }

    /// The hold and since when its agent asks for the person, while it does.
    pub(super) fn asking(&self) -> Option<(Hold, String)> {
        let handover = self.handover.as_ref()?;
        (handover.state == HandoverState::Asked).then(|| (self.hold(), handover.since.clone()))
    }

    /// The hold `browser` is in, as the machine `local` sees it; none while
    /// no agent holds it.
    fn of(browser: browsers::Browser, local: &str) -> Option<Self> {
        let holder = browser.holder?;
        let elsewhere = (browser.machine != local).then(|| {
            machine_display_name(
                browser.machine_name.as_deref().unwrap_or_default(),
                &browser.machine,
            )
        });
        Some(Self {
            agent: holder.agent?,
            since: holder.since,
            id: browser.id,
            name: browser.name,
            elsewhere,
            handover: holder.handover,
        })
    }
}

/// The signed-in browsers that agents hold, by name, and all there are, unless
/// the service doesn't show them, read at once for every machine; none when they
/// cannot be read.
pub(super) fn held(c: &Connection) -> Option<(Vec<Held>, Option<Vec<browsers::Browser>>)> {
    let local = &c.identity().installation_id;
    let browsers = match c.browsers(None) {
        Ok(browsers) => browsers,
        // A service without browsers, or one that doesn't show them to this
        // app, has none held here.
        Err(Error::Unsupported | Error::Refused(403 | 404)) => return Some(Default::default()),
        Err(_) => return None,
    };
    // An entry that could not be read may be a hold: without it the list
    // does not say that one ended.
    if browsers.incomplete {
        return None;
    }
    let mut held: Vec<Held> = browsers
        .items
        .iter()
        .filter_map(|browser| Held::of(browser.clone(), local))
        .map(|held| Held {
            handover: held.handover.filter(|_| c.browser_handovers_listed()),
            ..held
        })
        .collect();
    held.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    Some((held, Some(browsers.items)))
}

/// The key the pages of the named browser `id` of `profile` are kept
/// under while it is held since `since`: the next hold's are its own.
pub(super) fn held_pages_key(profile: &str, id: &str, since: &str) -> String {
    format!("{}@{since}", named_key(profile, id))
}

impl Browser {
    /// The rows of the signed-in browser `held`: one for each page as last
    /// read, named with the browser, else one for the browser. The pages of
    /// one on another machine are never read, so it has the one, as has one
    /// whose window the person has. The first says where its handover stands.
    pub(super) fn held_browser_rows(&self, held: &Held) -> Vec<HeldRow> {
        let pages = self
            .active_agents()
            .and_then(|agents| agents.profile_id())
            .and_then(|profile| {
                self.browser_pages
                    .get(&held_pages_key(profile, &held.id, &held.since))
            })
            .and_then(Option::as_deref)
            .unwrap_or_default();
        let row = |label: String, page: Option<String>| HeldRow {
            label,
            hold: held.hold(),
            page,
            elsewhere: held.elsewhere.clone(),
            handover: None,
        };
        let mut rows: Vec<HeldRow> = if pages.is_empty() || held.with_person() {
            vec![row(held.name.clone(), None)]
        } else {
            pages
                .iter()
                .map(|page| {
                    let label = format!("{} · {}", page_label(page), held.name);
                    row(label, Some(page.id.clone()))
                })
                .collect()
        };
        rows[0].handover = held.handover.as_ref().map(|handover| handover.state);
        rows
    }

    /// The signed-in browsers that agents of the active workspace's profile
    /// hold, on this machine and on others.
    pub(super) fn held_browsers<'a>(&self, cx: &'a gpui::App) -> &'a [Held] {
        self.layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .and_then(|space| self.site_requests.get(&space.id))
            .map_or(&[], |(_, requests, _)| requests.read(cx).held.as_slice())
    }

    /// Those of them whose agent asks the person to take the browser over.
    pub(super) fn asking_browsers<'a>(&self, cx: &'a gpui::App) -> impl Iterator<Item = &'a Held> {
        let held = self.held_browsers(cx).iter();
        held.filter(|held| held.asking().is_some())
    }

    /// Show the signed-in browser `id` that an agent of the active
    /// workspace's profile holds, through the DevTools endpoint the service
    /// gives the owner while its Chrome runs: in the empty pane `pane` when
    /// its chooser asked, else as an agent's browser is shown. It shows
    /// `page` when a row chose one, and only that page; else the page the
    /// service says its holder is on. Nothing is shown once the workspace or
    /// the library changed, or the agent let it go, while the service was
    /// asked, nor of another hold than the one chosen, held since `since`,
    /// nor of a browser on another machine. One that does not run, as its
    /// window is the person's or its agent has yet to go on after that, is
    /// shown resting where the service lists handovers.
    pub(super) fn open_held_browser(
        &mut self,
        id: &str,
        since: &str,
        pane: Option<&str>,
        page: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(origin) = self.selected_navigation_origin() else {
            return;
        };
        if pane.is_some_and(|pane| !self.pane_origin_is_current(pane, Some(&origin))) {
            return;
        }
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return;
        };
        let Route::Bound(connection) = self.workspace_profiles.route(space) else {
            return;
        };
        if !self
            .held_browsers(cx)
            .iter()
            .any(|held| held.id == id && held.since == since && held.elsewhere.is_none())
        {
            return;
        }
        let since = since.to_owned();
        let connection = connection.clone();
        let identity = connection.identity();
        let (profile, machine) = (
            identity.profile_id.clone(),
            identity.installation_id.clone(),
        );
        let (id, pane, page) = (
            id.to_owned(),
            pane.map(str::to_owned),
            page.map(str::to_owned),
        );
        let key = named_key(&profile, &id);
        let generation = self.library_generation;
        // A chooser's pane, or the sidebar, asks on its own, for any
        // browser: only its latest ask is answered. The browser's own count
        // says which ask of any is the latest.
        let asker = asker(pane.as_deref());
        let [ask, latest] = [asker.clone(), key.clone()].map(|key| {
            let ask = self.clean_asks.entry(key).or_default();
            *ask += 1;
            *ask
        });
        cx.spawn_in(window, async move |this, cx| {
            let asked = id.clone();
            let read = cx
                .background_executor()
                .spawn(async move { connection.browser(&asked) })
                .await;
            let _ = this.update_in(cx, |browser, window, cx| {
                // The person moved on, or asked again, or the hold ended or
                // became another's, while it was read.
                let current = browser.library_generation == generation
                    && browser.clean_asks.get(&asker) == Some(&ask)
                    && browser.selected_origin_is_current(Some(&origin))
                    && pane
                        .as_deref()
                        .is_none_or(|pane| browser.pane_origin_is_current(pane, Some(&origin)))
                    && browser
                        .held_browsers(cx)
                        .iter()
                        .any(|held| held.id == id && held.since == since);
                if !current {
                    return;
                }
                let detail = match read {
                    Ok(detail) => detail,
                    Err(error) => {
                        tracing::warn!(event = "held_browser_read_failed", ?error);
                        return;
                    }
                };
                // Only this browser, on this machine, in the hold asked for:
                // an endpoint is its machine's loopback and its hold's alone.
                let holder = detail.holder.filter(|holder| holder.since == since);
                let (true, Some(holder)) = (
                    detail.browser.id == id && detail.browser.machine == machine,
                    holder,
                ) else {
                    tracing::warn!(event = "held_browser_is_another");
                    return;
                };
                let hold = (id, since);
                let rests = browser.rests(holder.handover.as_ref(), cx);
                let endpoint = detail
                    .devtools
                    .filter(|devtools| agent_browser::watchable(devtools))
                    .filter(|_| rests != Some(Pause::WithPerson));
                if endpoint.is_none() && rests.is_none() {
                    tracing::warn!(event = "held_browser_without_endpoint");
                    return;
                }
                // A chooser's answer read before a later ask changes no
                // choice: it shows the browser as it is now watched.
                let later = page.is_none() && browser.clean_asks.get(&key) != Some(&latest);
                let known = browser
                    .watched_browsers
                    .get(&key)
                    .filter(|watched| !watched.ended && watched.hold.as_ref() == Some(&hold))
                    .cloned();
                if later && let Some(watched) = known {
                    browser.watch(key, watched, pane.as_deref(), window, cx);
                    return;
                }
                let Some(endpoint) = endpoint else {
                    // Kept as it was watched, so a page chosen before stays
                    // chosen should the browser run on where it did.
                    let watched = known.unwrap_or_else(|| Watched {
                        name: detail.browser.name,
                        endpoint: String::new(),
                        session: holder.agent_browser_session,
                        strict: false,
                        target: None,
                        own: None,
                        ended: false,
                        hold: Some(hold),
                        listed_after: 0,
                    });
                    browser.watch(key.clone(), watched, pane.as_deref(), window, cx);
                    browser.pause(&key, rests.unwrap_or(Pause::Waiting), cx);
                    return;
                };
                // Shown without a page, as a chooser shows it, it keeps the
                // page another pane chose while that page is still open.
                let chosen = page
                    .or_else(|| browser.kept_page(&key, &endpoint, detail.pages.as_deref(), cx));
                let watched = Watched {
                    name: detail.browser.name,
                    endpoint,
                    session: holder.agent_browser_session,
                    strict: chosen.is_some(),
                    target: chosen.or(detail.target),
                    own: None,
                    ended: false,
                    hold: Some(hold),
                    listed_after: 0,
                };
                browser.watch(key, watched, pane.as_deref(), window, cx);
            });
        })
        .detach();
    }

    /// Why a view of a held browser rests while it does not run, its record
    /// just read with `handover`; none where the service lists no handovers.
    /// The view begins so. The held list, or a later read, may be newer than
    /// that record, so the list is left as it is, and
    /// [`Self::follow_handovers`] reads the record again while the view rests.
    fn rests(&self, handover: Option<&Handover>, cx: &gpui::App) -> Option<Pause> {
        let (_, requests) = self.held_requests()?;
        if !requests.read(cx).handovers_listed() {
            return None;
        }
        let with_person = handover.is_some_and(|now| now.state == HandoverState::WithPerson);
        Some(if with_person {
            Pause::WithPerson
        } else {
            Pause::Waiting
        })
    }

    /// Watch `watch`, one of `profile`'s named browsers: their IDs are only
    /// unique within a profile.
    pub(super) fn watch_browser(
        &mut self,
        profile: &str,
        watch: &super::views::WatchBrowser,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = named_key(profile, &watch.id);
        // The latest choice: a row pressed before it, and still being read,
        // does not take the person back, and an older answer of a chooser for
        // this same browser changes no choice.
        for asked in [asker(None), key.clone()] {
            *self.clean_asks.entry(asked).or_default() += 1;
        }
        // A hold the held browsers read here do not list yet is read for
        // again: only that read says whether it is still there.
        let listed_after = self
            .held_requests()
            .filter(|(of, _)| of == profile)
            .zip(watch.since.as_ref())
            .map_or(0, |((_, requests), since)| {
                requests.update(cx, |requests, cx| {
                    let listed = requests
                        .held
                        .iter()
                        .any(|held| held.id == watch.id && &held.since == since);
                    if listed {
                        return 0;
                    }
                    let asked = requests.asked;
                    requests.refresh(cx);
                    asked
                })
            });
        // It keeps the page a row chose while that page is still open, else
        // shows the page its holder is on.
        let chosen = self.kept_page(&key, &watch.endpoint, watch.pages.as_deref(), cx);
        let watched = Watched {
            name: watch.name.clone(),
            endpoint: watch.endpoint.clone(),
            session: watch.session.clone(),
            strict: chosen.is_some(),
            target: chosen.or_else(|| watch.target.clone()),
            own: None,
            ended: false,
            hold: watch.since.clone().map(|since| (watch.id.clone(), since)),
            listed_after,
        };
        self.watch(key, watched, None, window, cx);
    }

    /// The active workspace's profile and what reads its held browsers.
    pub(super) fn held_requests(&self) -> Option<(String, Entity<SiteRequests>)> {
        let space = self.layout.as_ref()?.model().workspace()?;
        let (_, requests, _) = self.site_requests.get(&space.id)?;
        let profile = self.active_agents()?.profile_id()?;
        Some((profile.to_owned(), requests.clone()))
    }

    /// End the signed-in browsers watched in a hold that the active
    /// workspace's profile, its held browsers read, no longer lists: the
    /// agent let it go, or it was taken back, and the endpoint watched was
    /// that hold's alone. Showing it anew reads the hold there is then.
    pub(super) fn end_let_go_browsers(&mut self, cx: &mut Context<Self>) {
        let Some((profile, requests)) = self.held_requests() else {
            return;
        };
        let requests = requests.read(cx);
        if !requests.held_read {
            return;
        }
        let gone: Vec<String> = self
            .watched_browsers
            .iter()
            .filter(|(key, watched)| {
                !watched.ended
                    && requests.held_as_of > watched.listed_after
                    && watched.hold.as_ref().is_some_and(|(id, since)| {
                        **key == named_key(&profile, id)
                            && !requests
                                .held
                                .iter()
                                .any(|held| &held.id == id && &held.since == since)
                    })
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in gone {
            self.end_clean_browser(&key, cx);
        }
    }
}
