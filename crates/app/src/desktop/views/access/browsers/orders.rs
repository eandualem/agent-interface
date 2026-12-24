//! The person's orders to the named browsers, their sign-ins and the agents'
//! site requests: how each is sent to Core, and what its answer settles.

use super::super::refusal;
use super::*;
use agent_interface_roster::profiles::access::Failure;

/// A change to a named browser, by its ID.
#[derive(Clone, Debug)]
pub(in crate::desktop::views::access) enum BrowserChange {
    Create(Create),
    Show(String),
    Save(String, Save),
    Check(String),
    /// Its policies, as a change to the revision they were drawn from.
    Policies(String, Policies, Option<u64>),
    /// End the hold begun at this time, as Core gave it.
    TakeBack(String, String),
    Delete(String),
    /// Open a browser's Chrome for the owner to sign in to a site.
    SignIn(SignInTo),
    /// Done: approve the sign-in's site, by the sign-in's ID.
    Complete(String, Complete),
    /// Cancel the sign-in, by its ID.
    CancelSignIn(String),
    /// Who may use one of its sites, as a change to the sites' revision.
    Site(String, Site, Option<u64>),
    /// Decline an agent's site request, by its ID.
    Decline(String),
}

/// What Core returned for a change to a browser.
enum Answer {
    /// A browser as Core returned it.
    Browser(Box<Detail>),
    /// A browser taken back or deleted, by its ID and whether it was
    /// deleted, and whether its machine confirmed it.
    Released(String, bool, bool),
    /// A change whose reply carries nothing: what it changed is read again.
    Settled,
}

impl Pane {
    /// Send `change` to Core from the control `key`, unless another
    /// change is under way, then show what Core returned and read again.
    pub(in crate::desktop::views::access) fn order(
        &mut self,
        key: String,
        change: BrowserChange,
        cx: &mut Context<Self>,
    ) {
        if self.sending.is_some() {
            return;
        }
        self.sending = Some(key);
        // A Watch being read would close Access over the change, and its
        // answer may be of what the change ends.
        self.browsing.watch_asked += 1;
        self.notice = None;
        self.swarm_error = None;
        self.menu = None;
        self.revoking = None;
        // The browser whose policies the change sets.
        let policies_for = match &change {
            BrowserChange::Policies(id, ..) => Some(id.clone()),
            _ => None,
        };
        let connection = self.connection.clone();
        let sent = cx.background_executor().spawn(async move {
            match change {
                BrowserChange::Create(create) => connection
                    .create_browser(&create)
                    .map(|detail| Answer::Browser(Box::new(detail))),
                BrowserChange::Show(id) => connection
                    .show_browser(&id)
                    .map(|detail| Answer::Browser(Box::new(detail))),
                BrowserChange::Save(id, save) => connection
                    .save_browser(&id, &save)
                    .map(|detail| Answer::Browser(Box::new(detail))),
                BrowserChange::Check(id) => connection
                    .check_browser(&id)
                    .map(|detail| Answer::Browser(Box::new(detail))),
                BrowserChange::Policies(id, policies, revision) => connection
                    .set_browser_policies(&id, &policies, revision)
                    .map(|detail| Answer::Browser(Box::new(detail))),
                BrowserChange::TakeBack(id, since) => connection
                    .take_back_browser(&id, &since)
                    .map(|confirmed| Answer::Released(id, false, confirmed)),
                BrowserChange::Delete(id) => connection
                    .delete_browser(&id)
                    .map(|()| Answer::Released(id, true, true)),
                BrowserChange::SignIn(to) => connection
                    .sign_in_browser(&to)
                    .map(|detail| Answer::Browser(Box::new(detail))),
                BrowserChange::Complete(id, complete) => connection
                    .complete_sign_in(&id, &complete)
                    .map(|detail| Answer::Browser(Box::new(detail))),
                BrowserChange::CancelSignIn(id) => {
                    connection.cancel_sign_in(&id).map(|()| Answer::Settled)
                }
                BrowserChange::Site(id, site, revision) => connection
                    .set_browser_site(&id, &site, revision)
                    .map(|detail| Answer::Browser(Box::new(detail))),
                BrowserChange::Decline(id) => connection
                    .decline_browser_request(&id)
                    .map(|()| Answer::Settled),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = sent.await;
            let _ = this.update(cx, |pane, cx| {
                let key = pane.sending.take().unwrap_or_default();
                let pending_draft = matches!(
                    key.as_str(),
                    "access-browser-create"
                        | "access-browser-save"
                        | "access-browser-cancel"
                        | "access-browser-window"
                )
                .then(|| pane.browsing.pending_browser_draft.take())
                .flatten()
                .or_else(|| {
                    (key == "access-browser-add-site")
                        .then(|| pane.browsing.pending_site_draft.take())
                        .flatten()
                });
                // A browser cancelled that is gone already is as good as
                // deleted.
                let result = match result {
                    Err(Failure::Refused(refused))
                        if key == "access-browser-cancel" && refused.code == "not_found" =>
                    {
                        let gone = pane
                            .browsing
                            .new
                            .as_ref()
                            .filter(|new| Some(new.draft_id) == pending_draft)
                            .and_then(|new| new.id.clone());
                        Ok(Answer::Released(gone.unwrap_or_default(), true, true))
                    }
                    other => other,
                };
                // Every change settled, made or not, outdates reads started
                // before it.
                pane.writes += 1;
                let mut stale_policies = None;
                // Done and Cancel settle the card of their own sign-in only.
                let done_id = matches!(
                    key.as_str(),
                    "access-browser-done" | "access-browser-cancel-sign-in"
                )
                .then(|| pane.browsing.pending_done.take())
                .flatten();
                let done_request = done_id
                    .is_some()
                    .then(|| pane.browsing.pending_done_request.take())
                    .flatten();
                let deleted_id = (key == "access-browser-delete")
                    .then(|| pane.browsing.pending_browser_delete.take())
                    .flatten();
                // A take-back that was refused, or whose reply was lost, is
                // sent no longer: the list says whether its hold still
                // stands, and that hold can be watched again.
                if key == "access-browser-take-back" && !matches!(result, Ok(Answer::Released(..)))
                {
                    pane.browsing.pending_take_back = None;
                }
                // Done or Cancel ended its request, as Core confirmed, even
                // if the next read of the requests fails.
                if matches!(result, Ok(Answer::Browser(_) | Answer::Settled))
                    && let Some(request) = &done_request
                    && let Some(requests) = pane.model.as_mut().and_then(|m| m.requests.as_mut())
                {
                    requests.retain(|r| &r.id != request);
                }
                // A browser's reply is shown in the browsers view itself.
                let mut released = None;
                let unsettled = match result {
                    Ok(Answer::Browser(detail)) => {
                        if let Some(id) = &done_id {
                            pane.browsing.done.remove(id);
                        }
                        pane.browsed(&key, *detail, pending_draft, cx);
                        None
                    }
                    Ok(Answer::Released(id, deleted, confirmed)) => {
                        released = pane.released(&id, deleted, confirmed, pending_draft, cx);
                        None
                    }
                    Ok(Answer::Settled) => {
                        if let Some(id) = &done_id {
                            pane.browsing.done.remove(id);
                        }
                        // Ended as Core confirmed, even if the next read fails.
                        if key == "access-browser-cancel-sign-in"
                            && let Some(detail) = &mut pane.browsing.detail
                            && detail.sign_in.as_ref().map(|s| &s.id) == done_id.as_ref()
                        {
                            detail.sign_in = None;
                            // Its state after the sign-in is unknown until the
                            // next read; left as signing in, a saved browser
                            // would read as unsaved, whose Discard deletes it.
                            let id = detail.browser.id.clone();
                            detail.browser.state = State::Unknown;
                            if let Some(model) = pane.model.as_mut() {
                                for browser in &mut model.browsers.items {
                                    if browser.id == id && browser.state == State::SigningIn {
                                        browser.state = State::Unknown;
                                    }
                                }
                            }
                        }
                        if let Some(id) = key.strip_prefix("access-request-decline-")
                            && let Some(requests) =
                                pane.model.as_mut().and_then(|m| m.requests.as_mut())
                        {
                            requests.retain(|r| r.id != id);
                        }
                        None
                    }
                    // Done refused, such as a sign-in Core can't confirm
                    // yet: its card stays, saying why.
                    Err(failure)
                        if key == "access-browser-done"
                            && done_id
                                .as_ref()
                                .is_some_and(|id| pane.browsing.done.contains_key(id)) =>
                    {
                        if let Some(done) = done_id
                            .as_ref()
                            .and_then(|id| pane.browsing.done.get_mut(id))
                        {
                            done.error = Some(refusal(failure));
                        }
                        None
                    }
                    Err(failure)
                        if key == "access-browser-add-site"
                            && pane.browsing.adding_site.is_some()
                            && pending_draft == Some(pane.browsing.site_draft) =>
                    {
                        if let Some((_, error)) = &mut pane.browsing.adding_site {
                            *error = Some(refusal(failure));
                        }
                        None
                    }
                    // Changed elsewhere since: no site is changed again
                    // before the read that follows shows them as they are.
                    Err(Failure::StaleSites) => {
                        pane.browsing.detail_fresh = false;
                        Some(Failure::StaleSites)
                    }
                    // Changed elsewhere since: shown as they are now, and
                    // the person decides again.
                    Err(Failure::StalePolicies(current)) => {
                        let id = policies_for.clone().unwrap_or_default();
                        let shown = pane.browsing.policies_now(&id, current.as_deref())
                            && pane.shown == Shown::Browsers
                            && pane.browsing.is_open(&id);
                        // By its name, with its ID when another shares it.
                        let items = pane.model.as_ref().map(|m| &m.browsers.items[..]);
                        let name = match items.and_then(|items| items.iter().find(|b| b.id == id)) {
                            Some(b)
                                if items.is_some_and(|items| {
                                    items.iter().any(|o| o.id != b.id && o.name == b.name)
                                }) =>
                            {
                                format!("{} ({id})", b.name)
                            }
                            Some(b) => b.name.clone(),
                            None => id,
                        };
                        stale_policies = Some(format!(
                            "The limits of {name} changed elsewhere, so the switch was not made.{}",
                            if shown {
                                " They are shown as they are now."
                            } else {
                                ""
                            }
                        ));
                        None
                    }
                    Err(failure) if key == "access-browser-delete" => {
                        let message = refusal(failure.clone());
                        if let Some(deleted_id) = deleted_id {
                            if let Some(slot) = pane.browsing.deleting.get_mut(&deleted_id) {
                                *slot = Some(message.clone());
                            }
                            let inline = pane.shown == Shown::Browsers
                                && pane.browsing.is_open(&deleted_id)
                                && pane.browsing.deleting.contains_key(&deleted_id);
                            (!inline).then_some(failure)
                        } else {
                            Some(failure)
                        }
                    }
                    Err(failure)
                        if matches!(
                            key.as_str(),
                            "access-browser-create"
                                | "access-browser-save"
                                | "access-browser-cancel"
                                | "access-browser-window"
                        ) && pending_draft.is_some()
                            && pane.browsing.new.as_ref().map(|n| n.draft_id) == pending_draft =>
                    {
                        if let Some(new) = &mut pane.browsing.new {
                            new.error = Some(refusal(failure));
                        }
                        None
                    }
                    Err(failure) => Some(failure),
                };
                pane.notice = match unsettled {
                    Some(failure) => Some(Notice {
                        text: refusal(failure),
                        refused: true,
                    }),
                    None => released,
                }
                .or(stale_policies.map(|text| Notice {
                    text,
                    refused: true,
                }));
                pane.revocation_notice_agent = None;
                pane.sync_restart_selected();
                pane.read_missing_settings(cx);
                pane.read(cx);
                if pane.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Show a browser Core returned for the change `key`.
    pub(in crate::desktop::views::access) fn browsed(
        &mut self,
        key: &str,
        mut detail: Detail,
        pending_draft: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let id = detail.browser.id.clone();
        // Only a read gives the DevTools endpoint, so a change's reply keeps
        // the one read before it, unless it names a holder and that is not the
        // hold it was read in: an endpoint is its hold's alone. Saving closes
        // the sign-in window's Chrome.
        if detail.devtools.is_none()
            && key != "access-browser-save"
            && let Some(read) = self.browsing.detail.as_ref().filter(|d| d.browser.id == id)
            && detail.holder.as_ref().is_none_or(|now| {
                let before = read.holder.as_ref();
                before.is_some_and(|before| before.since == now.since)
            })
        {
            detail.devtools = read.devtools.clone();
        }
        if let Some(model) = self.model.as_mut() {
            model.apply_browser(detail.browser.clone());
            // Who may use its sites now, as Core confirmed, for the agents'
            // rows, even if the next read fails.
            if model::site_by_site(&detail.browser) {
                model
                    .sites
                    .insert(id.clone(), (detail.sites_revision, detail.sites.clone()));
            }
            // The request a sign-in begun answers is signed in for now.
            if let Some(request) = detail.sign_in.as_ref().and_then(|s| s.request_id.as_ref())
                && let Some(requests) = model.requests.as_mut()
                && let Some(open) = requests.iter_mut().find(|r| &r.id == request)
            {
                open.state = RequestState::SigningIn;
            }
        }
        // A sign-in begun shows its card in its browser's, opened.
        if key.starts_with(SIGN_IN_REQUEST) || key == "access-browser-add-site" {
            if key == "access-browser-add-site" && pending_draft == Some(self.browsing.site_draft) {
                self.browsing.adding_site = None;
                self.site_field.update(cx, |field, cx| field.clear(cx));
            }
            if self.browsing.new.is_none() {
                self.browsing.choose(Some(id.clone()));
                self.browsing.closed = false;
            }
        }
        let same_draft = pending_draft.is_some()
            && key != "access-browser-add-site"
            && self.browsing.new.as_ref().map(|n| n.draft_id) == pending_draft;
        if same_draft {
            match (key, &mut self.browsing.new) {
                ("access-browser-create", Some(new)) => {
                    new.id = Some(id.clone());
                    new.renaming = false;
                    new.error = None;
                    self.browsing.choose(Some(id));
                }
                ("access-browser-window", Some(new)) => {
                    new.error = None;
                }
                ("access-browser-save", Some(_)) => {
                    self.browsing.new = None;
                    self.name_field.update(cx, |field, cx| field.clear(cx));
                    self.opens_field.update(cx, |field, cx| field.clear(cx));
                    self.browsing.choose(Some(id));
                    // The saved browser's card opens, even one closed before.
                    self.browsing.closed = false;
                }
                _ => {}
            }
        }
        self.browsing.read(Some(detail));
    }

    /// A browser was taken back or, when `deleted`, deleted; `confirmed`
    /// unless the holder's Chrome is not known to have stopped yet, when
    /// the notice saying so is returned.
    fn released(
        &mut self,
        id: &str,
        deleted: bool,
        confirmed: bool,
        pending_draft: Option<u64>,
        cx: &mut Context<Self>,
    ) -> Option<Notice> {
        if !deleted {
            if let Some((taken, since)) = self.browsing.pending_take_back.take()
                && taken == id
            {
                self.browsing.taking_back.insert(taken, since);
            }
            // The holder is gone from the list before its Chrome stops.
            if confirmed {
                return None;
            }
            let name = self
                .model
                .as_ref()
                .and_then(|m| m.browsers.items.iter().find(|b| b.id == id))
                .map_or_else(|| id.to_owned(), |b| b.name.clone());
            return Some(Notice {
                text: format!(
                    "The hold on {name} is over, but its machine hasn't confirmed that its \
                     Chrome stopped. Agent Interface Core keeps trying."
                ),
                refused: true,
            });
        }
        if let Some(model) = self.model.as_mut() {
            model.remove_browser(id);
        }
        self.browsers_changed += 1;
        self.browsing.deleting.remove(id);
        self.browsing.user_add_error.remove(id);
        self.browsing.giver_add_error.remove(id);
        let same_draft = pending_draft.is_some()
            && self.browsing.new.as_ref().map(|n| n.draft_id) == pending_draft;
        if same_draft && self.browsing.new.as_ref().and_then(|new| new.id.as_deref()) == Some(id) {
            self.browsing.new = None;
            self.name_field.update(cx, |field, cx| field.clear(cx));
            self.opens_field.update(cx, |field, cx| field.clear(cx));
        }
        if self.browsing.chosen.as_deref() == Some(id) {
            self.browsing.choose(None);
        }
        self.keep_browser();
        None
    }
}
