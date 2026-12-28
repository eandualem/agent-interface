//! Follows the held browsers that Browser views show through a handover: a
//! view rests while the person has the window and until the agent goes on, and
//! then goes on by itself, in its own pane, at the browser's new endpoint.
//!
//! The held list says when a handover begins and ends. Where a browser runs
//! after it only the browser's own record says, so that is read for a view
//! that rests or can't reach its browser, once for each read of the list. A
//! reading that found the view in reach again doesn't count, nor does one from
//! before the browser was opened anew. All of it only with a service that lists
//! handovers.

use std::collections::HashMap;

use agent_interface_roster::profiles::{
    access::Failure,
    browsers::{Detail, handover::HandoverState},
};
use gpui::{Context, Entity};

use super::super::{
    Browser,
    browser_view::{Watched, named_key},
    handover_requests::{Hold, Step},
    site_requests::SiteRequests,
};
use super::handover_view::HeldView;
use crate::agent_browser::watchable;

/// Why a view of a held browser rests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::desktop) enum Pause {
    /// The person takes the window here, and Chrome starts for them.
    Opening,
    /// The person has the window.
    WithPerson,
    /// The browser is the agent's again and does not run until it goes on.
    Waiting,
}

/// One watched hold.
#[derive(Default)]
struct Following {
    paused: Option<Pause>,
    /// The read of the held list its record was last read after; 0 while
    /// none counts.
    read: u64,
    /// The number of the last read of its record that counts.
    ask: u64,
}

/// The watched holds, by the key a Browser pane holds for each.
#[derive(Default)]
pub(in crate::desktop) struct Followed {
    holds: HashMap<String, Following>,
    /// Reads of a record, and pauses, so far: a later one of either makes
    /// what an earlier read finds count for nothing.
    asks: u64,
}

/// Why a view that rested for `paused` rests now that the list says whether
/// the browser is `with_person`, and this app whether it is `taking` it.
fn next(paused: Option<Pause>, with_person: bool, taking: bool) -> Option<Pause> {
    match paused {
        _ if with_person => Some(Pause::WithPerson),
        _ if taking => Some(Pause::Opening),
        Some(Pause::WithPerson) => Some(Pause::Waiting),
        // Only the browser's record ends these: a refused take-over goes on
        // where it was.
        paused => paused,
    }
}

impl Browser {
    /// Why the views of the browser watched as `key` rest, if they do.
    pub(in crate::desktop) fn paused(&self, key: &str) -> Option<Pause> {
        self.followed_browsers.holds.get(key)?.paused
    }

    /// Forget where the browser watched as `key` stood: it ended, or is
    /// watched anew.
    pub(in crate::desktop) fn unfollow(&mut self, key: &str) {
        self.followed_browsers.holds.remove(key);
    }

    /// The browser watched as `key` is opened anew. The opening reads its record
    /// too, and may be answered with an older one than is known here, so the
    /// record is read once more for a view that rests or can't reach its browser.
    pub(in crate::desktop) fn follow_anew(&mut self, key: &str) {
        if let Some(now) = self.followed_browsers.holds.get_mut(key) {
            now.read = 0;
        }
    }

    /// What a new view of `watched`, held as `key`, knows of its hold; none
    /// for a browser that is never handed over.
    pub(in crate::desktop) fn held_view(
        &self,
        key: &str,
        watched: &Watched,
        cx: &gpui::App,
    ) -> Option<HeldView> {
        let (profile, requests) = self.held_requests()?;
        let hold = watched.hold.clone()?;
        let handed = requests.read(cx).handovers_listed() && key == named_key(&profile, &hold.0);
        handed.then(|| HeldView::new(requests, hold, self.paused(key)))
    }

    /// Go by the held list as last read, and by what this app is doing: rest
    /// the views whose browser goes to the person, and read the record of
    /// each that rests, or can't reach its browser, once for this list.
    pub(in crate::desktop) fn follow_handovers(&mut self, cx: &mut Context<Self>) {
        let watched = &self.watched_browsers;
        self.followed_browsers
            .holds
            .retain(|key, _| watched.contains_key(key));
        let Some((profile, requests)) = self.held_requests() else {
            return;
        };
        let source = requests.read(cx);
        if !source.handovers_listed() {
            return;
        }
        let as_of = source.held_as_of;
        let (mut changed, mut unread, mut asking) = (Vec::new(), Vec::new(), Vec::new());
        for (key, watched) in &self.watched_browsers {
            let Some(hold) = watched.hold.as_ref().filter(|_| !watched.ended) else {
                continue;
            };
            let listed = source.held.iter().find(|held| held.is(hold) && held.here());
            let Some(held) = listed.filter(|_| *key == named_key(&profile, &hold.0)) else {
                continue;
            };
            asking.extend(held.asking());
            let taking = source.handovers.step(hold) == Some(&Step::Take);
            let followed = &mut self.followed_browsers;
            let now = followed.holds.entry(key.clone()).or_default();
            let paused = next(now.paused, held.with_person(), taking);
            if paused != now.paused {
                now.paused = paused;
                followed.asks += 1;
                now.ask = followed.asks;
                changed.push(key.clone());
            }
            // While Chrome starts, or is the person's, there is no endpoint.
            if held.with_person() || taking || as_of <= now.read {
                continue;
            }
            let lost = self.browser_views.values().any(|view| {
                let view = view.read(cx);
                &view.agent == key && view.unreachable()
            });
            if paused.is_some() || lost {
                now.read = as_of;
                followed.asks += 1;
                now.ask = followed.asks;
                unread.push((key.clone(), hold.clone(), now.ask));
            }
        }
        for key in changed {
            self.tell_views(&key, cx);
        }
        if !asking.is_empty() {
            requests.update(cx, |requests, cx| {
                for asking in &asking {
                    requests.read_reason(asking, cx);
                }
            });
        }
        for (key, hold, ask) in unread {
            let service = requests.read(cx).service.clone();
            let (requests, id) = (requests.clone(), hold.0.clone());
            let read =
                crate::desktop::profile_reads::owned(cx, &requests.read(cx).service, move || {
                    service.browser(&id)
                });
            cx.spawn(async move |this, cx| {
                let read = read.await.unwrap_or(Err(Failure::Connection(
                    agent_interface_roster::profiles::Error::Unavailable,
                )));
                let _ = this.update(cx, |browser, cx| {
                    browser.followed(&key, &hold, ask, read, &requests, cx);
                });
            })
            .detach();
        }
    }

    /// The record of the browser watched as `key`, in `hold`, was read as
    /// `ask`: rest its views, or let them go on where it runs. An answer that
    /// a later read or a pause overtook says nothing, as no event would
    /// correct what it says.
    pub(in crate::desktop) fn followed(
        &mut self,
        key: &str,
        hold: &Hold,
        ask: u64,
        read: Result<Detail, Failure>,
        requests: &Entity<SiteRequests>,
        cx: &mut Context<Self>,
    ) {
        let now = self.followed_browsers.holds.get_mut(key);
        let Some(now) = now.filter(|now| now.ask == ask) else {
            return;
        };
        // Its stream found the browser again by itself meanwhile.
        let lost = self.browser_views.values().any(|view| {
            let view = view.read(cx);
            view.agent == key && view.unreachable()
        });
        if now.paused.is_none() && !lost {
            // Or none is shown now: one that loses it later asks again.
            now.read = 0;
            return;
        }
        let detail = match read {
            Ok(detail) => detail,
            Err(error) => {
                tracing::warn!(event = "held_browser_read_failed", ?error);
                requests.update(cx, |requests, cx| requests.read_again(cx));
                return;
            }
        };
        let machine = &requests.read(cx).service.identity().installation_id;
        let ours = detail.browser.id == hold.0 && &detail.browser.machine == machine;
        // Of another hold by now, which the next list says.
        let Some(holder) = detail
            .holder
            .filter(|holder| ours && holder.since == hold.1)
        else {
            return;
        };
        requests.update(cx, |requests, cx| {
            requests.keep_handover(hold, holder.handover.clone(), cx);
        });
        let state = holder.handover.as_ref().map(|handover| handover.state);
        if state == Some(HandoverState::WithPerson) {
            return self.pause(key, Pause::WithPerson, cx);
        }
        let Some(endpoint) = detail.devtools.filter(|devtools| watchable(devtools)) else {
            return self.pause(key, Pause::Waiting, cx);
        };
        let paused = self
            .followed_browsers
            .holds
            .get_mut(key)
            .and_then(|now| now.paused.take());
        let Some(watched) = self.watched_browsers.get_mut(key) else {
            return;
        };
        let moved = watched.endpoint != endpoint;
        if moved {
            // Chrome started again without the pages of before, so the view
            // follows the agent's page, also when the person had chosen one.
            watched.endpoint = endpoint;
            watched.session = holder.agent_browser_session;
            watched.target = detail.target;
            watched.strict = false;
        }
        // A view that lost its browser tries the same endpoint by itself.
        if moved || paused.is_some() {
            self.tell_views(key, cx);
        }
    }

    /// Rest the views of the browser watched as `key`.
    pub(in crate::desktop) fn pause(&mut self, key: &str, why: Pause, cx: &mut Context<Self>) {
        if !self.watched_browsers.contains_key(key) {
            return;
        }
        let followed = &mut self.followed_browsers;
        let now = followed.holds.entry(key.to_owned()).or_default();
        if now.paused != Some(why) {
            now.paused = Some(why);
            followed.asks += 1;
            now.ask = followed.asks;
            self.tell_views(key, cx);
        }
    }

    /// Have the views of the browser watched as `key` begin again as it
    /// stands: resting, or live at its endpoint.
    fn tell_views(&self, key: &str, cx: &mut Context<Self>) {
        let Some(watched) = self.watched_browsers.get(key) else {
            return;
        };
        for view in self.browser_views.values() {
            if view.read(cx).agent == key {
                let held = self.held_view(key, watched, cx);
                let (endpoint, page) = (watched.endpoint.clone(), self.first_page(watched));
                view.update(cx, |view, cx| view.follow(held, endpoint, page, cx));
            }
        }
        cx.notify();
    }

    /// The number of the last read of a record, or pause, so far.
    #[cfg(test)]
    pub(in crate::desktop) fn last_ask(&self) -> u64 {
        self.followed_browsers.asks
    }
}
