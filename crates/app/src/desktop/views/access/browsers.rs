//! Boards F and F2: the browsers the owner signed in to, a chosen one's
//! holder, who may use it and give it out, what it is signed in to, its
//! policies and recent use, and the sheet that makes a new one.
use super::{
    super::WatchBrowser,
    Change, Menu, Pane, Shown,
    agents::{meta, resting_unless},
    model,
};
use crate::desktop::{
    components::{self as ui, Button},
    design::{colors, tokens},
    site_requests::moment,
    views::connections::hinted,
};
use agent_interface_roster::profiles::{
    access::{Agent, Capability, Chosen, Grant, GrantEntry},
    browsers::{
        Browser, Complete, Create, CurrentPolicies, Detail, Holder, Policies, Request,
        RequestState, Save, Session, SignIn, SignInTo, Site, State, handover::HandoverState,
    },
};
use chrono::{DateTime, FixedOffset};
use gpui::{AnyElement, Context, Div, SharedString, Stateful, Window, div, prelude::*, px};
use std::collections::{BTreeMap, HashMap};

mod orders;
mod render;
mod sites;

pub(super) use crate::desktop::browser_orders::{About, BrowserChange, THIS_MACHINE};
pub(super) use orders::Pressed;
#[cfg(test)]
pub(super) use render::{checked, why_unwatched};
pub(super) use render::{last_used, letter_mark, row_note, sites, when};

/// The browsers view's own state.
#[derive(Default)]
pub(super) struct Browsing {
    /// The chosen browser, by ID: its card is the one open.
    pub chosen: Option<String>,
    /// Whether the person closed the chosen browser's card.
    pub closed: bool,
    /// Counts the cards the person opened, the new browser's too: an answer
    /// opens its own over none opened since its press.
    pub opened: u64,
    /// The orders pressed in this pane that Core has not answered yet, by
    /// their number.
    pub pressed: HashMap<u64, Pressed>,
    /// Its detail as last read or returned; none before the first read.
    pub detail: Option<Detail>,
    /// Whether `detail` reflects the latest read or write reply for the shown
    /// browser rather than cached data kept after a failed read.
    pub detail_fresh: bool,
    /// Older use read so far, below the detail's recent use.
    pub older: Vec<Session>,
    /// The `before` that reads older use, when there is more.
    pub older_before: Option<i64>,
    /// The new browser being made.
    pub new: Option<NewBrowser>,
    /// Monotonic counter for binding sheet operations to their originating draft.
    pub next_draft_id: u64,
    /// Browsers waiting for deletion confirmation, mapped to any inline refusal.
    pub deleting: HashMap<String, Option<String>>,
    /// Inline refusal per browser for adding a browser user: `browser_id -> (agent_name, error)`.
    pub user_add_error: HashMap<String, (String, String)>,
    /// Inline refusal per browser for adding a browser giver: `browser_id -> (agent_name, error)`.
    pub giver_add_error: HashMap<String, (String, String)>,
    /// In-flight browser user add target: `(browser_id, agent_name)`.
    pub pending_browser_user: Option<(String, String)>,
    /// In-flight browser giver add target: `(browser_id, agent_name)`.
    pub pending_browser_giver: Option<(String, String)>,
    /// What Done gives each sign-in's site to, as chosen on its card, by
    /// sign-in ID.
    pub done: HashMap<String, Done>,
    /// The browser whose "Add a site" line is open, by ID, with why the
    /// last sign-in from it was refused.
    pub adding_site: Option<(String, Option<String>)>,
    /// What Watch found that opened nothing, with the hold it was pressed on,
    /// `(browser_id, since)`, until that hold is no longer shown.
    pub unwatched: Option<(String, String, Unwatched)>,
    /// The pane's reads begun when `unwatched` was said: one begun later
    /// that finds an endpoint for that hold takes it back.
    pub unwatched_at: u64,
    /// Counts the presses of Watch and everything an answer must not
    /// interrupt: any press of the pointer or key in Access, leaving
    /// Browsers, an edit to a draft, a change sent. Only the latest press
    /// is answered, and only while none of those came after it.
    pub watch_asked: u64,
    /// The hold the Watch being read is of, `(browser_id, since)`. Once a
    /// read or a pushed change shows that hold ended, the Watch is ended
    /// too, for good: an older answer showing the hold again, as a change's
    /// reply can, does not bring it back.
    pub watching: Option<(String, String)>,
    /// Counts the "Add a site" drafts: opening, closing or editing one
    /// makes a new one.
    pub site_draft: u64,
    /// [`Self::opened`] when the "Add a site" line was opened or last sent
    /// from: its browser's card opens over none opened since.
    pub site_opened: u64,
}

/// Who Done gives a sign-in's site to, besides the agent that asked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Done {
    /// The browser signing in, by ID.
    pub browser: String,
    /// The agents chosen.
    pub agents: Vec<String>,
    /// Every agent on the browser's machine, also later ones, once the
    /// owner switched it; until then, as the site has it.
    pub allow_all: Option<bool>,
    /// Why Core refused the last Done; the card stays.
    pub error: Option<String>,
}

/// The new browser sheet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct NewBrowser {
    /// Monotonic identifier for this sheet instance.
    pub draft_id: u64,
    /// Its ID once Core has made it; none while it is being named.
    pub id: Option<String>,
    /// Whether its name and address are being changed before saving, and
    /// what they were before, given back if the change is dropped.
    pub renaming: bool,
    pub before_rename: Option<(String, String)>,
    /// The address the sheet sent or was given, so saving sends one only
    /// when the person changed it.
    pub opens_given: String,
    /// The agents chosen to use it.
    pub chosen: Vec<String>,
    /// The agents offered as chips, in their order.
    pub offered: Vec<String>,
    /// Keep agents on its sites.
    pub keep_on_sites: bool,
    /// Why it was not made, or what Save waits for. What is said of a browser
    /// that is made stands with its orders, as for its card.
    pub error: Option<String>,
}

impl NewBrowser {
    /// Choose the agent of a chip, or no longer. A press can end on a chip that a
    /// read has just taken away: that chooses nobody, as nobody would see it.
    pub(super) fn toggle(&mut self, name: &str) {
        if self.chosen.iter().any(|chosen| chosen == name) {
            self.chosen.retain(|chosen| chosen != name);
        } else if self.offered.iter().any(|offered| offered == name) {
            self.chosen.push(name.to_owned());
        }
        self.error = None;
    }
}

/// Which of a browser's lists an agent is being added to.
#[derive(Clone, Copy)]
pub(super) enum AddTo {
    Users,
    Givers,
}

impl AddTo {
    pub(super) const ALL: [Self; 2] = [Self::Users, Self::Givers];

    /// What the keys and buttons of an add to this list begin with.
    pub(super) fn prefix(self) -> &'static str {
        match self {
            Self::Users => "access-browser-user-add-",
            Self::Givers => "access-browser-giver-add-",
        }
    }
}

impl Browsing {
    /// The refused adds to `list`: `browser_id -> (agent_name, error)`.
    pub(super) fn add_errors(&mut self, list: AddTo) -> &mut HashMap<String, (String, String)> {
        match list {
            AddTo::Users => &mut self.user_add_error,
            AddTo::Givers => &mut self.giver_add_error,
        }
    }

    /// The add to `list` in flight: `(browser_id, agent_name)`.
    pub(super) fn pending_add(&mut self, list: AddTo) -> &mut Option<(String, String)> {
        match list {
            AddTo::Users => &mut self.pending_browser_user,
            AddTo::Givers => &mut self.pending_browser_giver,
        }
    }

    fn allocate_draft_id(&mut self) -> u64 {
        self.next_draft_id = self.next_draft_id.wrapping_add(1);
        self.next_draft_id
    }

    /// The browser whose detail the pane reads: the new one being made, else
    /// the chosen one; none while the browsers are not shown.
    pub fn shown_id(&self, shown: bool) -> Option<String> {
        if !shown {
            return None;
        }
        match &self.new {
            Some(new) => new.id.clone(),
            None => self.chosen.clone(),
        }
    }

    /// Choose the browser `id`: what was read for another is dropped while
    /// preserving any open deletion confirmation or picker refusal state.
    pub fn choose(&mut self, id: Option<String>) {
        if self.chosen != id {
            self.chosen = id;
            self.closed = false;
            self.drop_detail();
        }
    }

    /// Show the open card as not read yet.
    pub fn drop_detail(&mut self) {
        self.detail = None;
        self.detail_fresh = false;
        self.older.clear();
        self.older_before = None;
    }

    /// Whether the browser `id`'s card is open: it is the chosen one, the
    /// person has not closed it, and no new browser is being made.
    pub fn is_open(&self, id: &str) -> bool {
        self.new.is_none() && !self.closed && self.chosen.as_deref() == Some(id)
    }

    /// Whether the open card asks to confirm its browser's deletion.
    pub fn confirming(&self) -> bool {
        self.chosen
            .as_deref()
            .is_some_and(|id| self.is_open(id) && self.deleting.contains_key(id))
    }

    /// The session older use is read from next, while more is there.
    pub fn older_from(&self) -> Option<i64> {
        let detail = self.detail.as_ref()?;
        if self.older.is_empty() {
            detail
                .has_more_recent
                .then(|| detail.recent.last().map(|s| s.id))?
        } else {
            self.older_before
        }
    }

    /// After a change to browser `id`'s policies was refused as stale, show
    /// them as Core holds them `now`, unless a newer read is shown
    /// already; without them, its limits wait for a fresh read. Says
    /// whether its card shows its policies as they are now.
    pub fn policies_now(&mut self, id: &str, now: Option<&CurrentPolicies>) -> bool {
        let Some(detail) = self.detail.as_mut().filter(|d| d.browser.id == id) else {
            return false;
        };
        let Some(now) = now else {
            self.detail_fresh = false;
            return false;
        };
        if detail
            .policies_revision
            .is_none_or(|shown| shown <= now.revision)
        {
            detail.policies = now.policies.clone();
            detail.policies_revision = Some(now.revision);
        }
        true
    }

    /// The choices on the card of the sign-in `id` in `browser`.
    pub fn done_for(&mut self, browser: &str, id: &str) -> &mut Done {
        self.done.entry(id.to_owned()).or_insert_with(|| Done {
            browser: browser.to_owned(),
            ..Done::default()
        })
    }

    /// Stop offering changes from the shown detail of the browser `id`, which
    /// may be gone or made again under its ID, until it is read again.
    pub fn forget_detail(&mut self, id: &str) {
        if self.detail.as_ref().is_some_and(|d| d.browser.id == id) {
            self.detail_fresh = false;
        }
    }

    /// Take back why a hold could not be watched once `detail`, read by the
    /// pane's read begun as `started`, after that was said, has an endpoint
    /// for it.
    pub fn endpoint_read(&mut self, detail: &Detail, started: u64) {
        if started > self.unwatched_at
            && detail.devtools.as_deref().is_some_and(watchable)
            && let (Some((id, since, _)), Some(holder)) = (&self.unwatched, &detail.holder)
            && (id, since) == (&detail.browser.id, &holder.since)
        {
            self.unwatched = None;
        }
    }

    /// Keep a detail that was read, unless another browser is shown by now.
    /// Says whether it changed what is shown.
    pub fn read(&mut self, detail: Option<Detail>) -> bool {
        if let Some(detail) = detail
            && self.shown_id(true).as_deref() == Some(detail.browser.id.as_str())
        {
            // Newer use moves the recent rows past the older ones read, so
            // they are read again from the new end.
            let ids = |d: &Detail| d.recent.iter().map(|s| s.id).collect::<Vec<_>>();
            if self.detail.as_ref().is_some_and(|shown| {
                shown.browser.id == detail.browser.id && ids(shown) != ids(&detail)
            }) {
                self.older.clear();
                self.older_before = None;
            }
            // A sign-in of this browser that ended takes its choices along.
            let signing_in = detail.sign_in.as_ref().map(|s| s.id.as_str());
            self.done.retain(|id, done| {
                done.browser != detail.browser.id || Some(id.as_str()) == signing_in
            });
            let changed = self.detail.as_ref() != Some(&detail) || !self.detail_fresh;
            self.detail = Some(detail);
            self.detail_fresh = true;
            return changed;
        }
        false
    }
}

impl Pane {
    /// Keep the chosen browser while it is listed; otherwise choose the
    /// first. Never switches while a new-browser sheet is open so a partial
    /// browser list cannot clear the draft's detail.
    pub(super) fn keep_browser(&mut self) {
        self.end_watch_of_a_hold_ended();
        let Some(model) = &self.model else { return };
        let items = &model.browsers.items;
        if let Some((id, since, _)) = &self.browsing.unwatched
            && !items
                .iter()
                .any(|b| &b.id == id && held_since(b) == Some(since))
        {
            self.browsing.unwatched = None;
        }
        // A first site's draft belongs to the default browser once Core made
        // it.
        let made = items
            .iter()
            .find(|b| b.is_default && self.on_this_machine(Some(&b.machine)))
            .map(|b| b.id.clone());
        if let Some(made) = made
            && let Some((id, _)) = &mut self.browsing.adding_site
            && id.as_str() == THIS_MACHINE
        {
            id.clone_from(&made);
            if self.browsing.new.is_none() && self.browsing.site_opened == self.browsing.opened {
                self.browsing.choose(Some(made));
                self.browsing.closed = false;
            }
        }
        if self.browsing.new.is_some() {
            return;
        }
        let listed = |id: &String| items.iter().any(|b| &b.id == id);
        if self.browsing.chosen.as_ref().is_some_and(listed) {
            return;
        }
        let first = items.first().map(|b| b.id.clone());
        self.browsing.choose(first);
        // Its detail is read at once, after the read under way.
        self.again |= self.browsing.chosen.is_some();
    }

    /// A press on a browser card's head: open it, closing any other, or
    /// close it when it is the open one. While a new browser is being made
    /// its card stays the open one.
    pub(super) fn toggle_browser(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.browsing.new.is_some() {
            return;
        }
        if self.browsing.chosen.as_deref() == Some(id) {
            self.browsing.closed = !self.browsing.closed;
            self.browsing.opened += u64::from(!self.browsing.closed);
            cx.notify();
            return;
        }
        self.choose_browser(Some(id.to_owned()), cx);
    }

    /// Choose the browser `id` and read it.
    pub(super) fn choose_browser(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.browsing.chosen != id {
            self.browsing.choose(id);
            self.browsing.opened += 1;
            self.menu = None;
            self.notice = None;
        }
        self.poll_browsers(cx);
        cx.notify();
    }

    /// Open the new browser sheet. If an uncancelled draft already exists,
    /// switch to it instead of overwriting it.
    pub(super) fn start_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.browsing.new.is_some() {
            self.save_add_draft(cx);
            self.shown = Shown::Browsers;
            self.menu = None;
            self.adding = None;
            self.active_add_gen = 0;
            self.add_error = None;
            self.leave_field(window, cx);
            self.see(cx);
            cx.notify();
            return;
        }
        if self.browser_sheet_in_flight(cx) {
            return;
        }
        self.save_add_draft(cx);
        let offered = self.model.as_ref().map(offered).unwrap_or_default();
        let draft_id = self.browsing.allocate_draft_id();
        self.browsing.watch_asked += 1;
        self.browsing.opened += 1;
        self.browsing.new = Some(NewBrowser {
            draft_id,
            id: None,
            renaming: false,
            before_rename: None,
            opens_given: String::new(),
            offered,
            chosen: Vec::new(),
            keep_on_sites: true,
            error: None,
        });
        self.set_browser_name_field("", cx);
        self.opens_field.update(cx, |field, cx| field.clear(cx));
        self.shown = Shown::Browsers;
        self.menu = None;
        self.adding = None;
        self.active_add_gen = 0;
        self.add_error = None;
        self.notice = None;
        let field = self.name_field.read(cx).focus.clone();
        self.enter_field(field, window, cx);
    }

    /// Open the new browser sheet again for `browser`, which was made and
    /// not saved: its name and address as Core has them. If an
    /// uncancelled draft already exists, switch to it instead of overwriting
    /// it.
    pub(super) fn resume_new(
        &mut self,
        browser: &Browser,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.browsing.new.is_some() {
            self.shown = Shown::Browsers;
            self.menu = None;
            self.leave_field(window, cx);
            cx.notify();
            return;
        }
        // Not while its machine carries out an order, such as removing it.
        if !self.browser_free(&browser.id, cx) {
            return;
        }
        // Its detail is read for the sheet, as for the new browser's.
        self.browsing.choose(Some(browser.id.clone()));
        let offered = self.model.as_ref().map(offered).unwrap_or_default();
        let draft_id = self.browsing.allocate_draft_id();
        self.browsing.watch_asked += 1;
        self.browsing.opened += 1;
        self.browsing.new = Some(NewBrowser {
            draft_id,
            id: Some(browser.id.clone()),
            renaming: false,
            before_rename: None,
            opens_given: String::new(),
            offered,
            chosen: Vec::new(),
            keep_on_sites: true,
            error: None,
        });
        let (name, opens) = (browser.name.clone(), host(&browser.opens_at).to_owned());
        if let Some(new) = &mut self.browsing.new {
            new.opens_given = opens.clone();
        }
        self.set_browser_name_field(&name, cx);
        self.set_browser_opens_field(&opens, cx);
        self.menu = None;
        self.notice = None;
        self.leave_field(window, cx);
        self.poll_browsers(cx);
        cx.notify();
    }

    /// The new browser's name and address as the sheet shows them: what the
    /// fields hold, else what Core has, the address without its scheme.
    fn new_name(&self, detail: Option<&Detail>, cx: &gpui::App) -> (String, String) {
        let typed = |field: &gpui::Entity<super::super::NameField>| {
            Some(field.read(cx).value().trim().to_owned()).filter(|value| !value.is_empty())
        };
        let name = typed(&self.name_field)
            .or_else(|| detail.map(|d| d.browser.name.clone()))
            .unwrap_or_default();
        let opens = typed(&self.opens_field)
            .or_else(|| detail.map(|d| d.browser.opens_at.clone()))
            .unwrap_or_default();
        (name, host(&opens).to_owned())
    }

    /// Escape in the new browser sheet: while its name is being changed, drop
    /// the change; otherwise cancel the sheet.
    pub(super) fn escape_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(new) = self
            .browsing
            .new
            .as_mut()
            .filter(|new| new.renaming && new.id.is_some())
        else {
            return self.cancel_new(window, cx);
        };
        new.renaming = false;
        new.error = None;
        if let Some((name, opens)) = new.before_rename.take() {
            self.set_browser_name_field(&name, cx);
            self.set_browser_opens_field(&opens, cx);
        }
        self.leave_field(window, cx);
    }

    /// Close the new browser sheet once its browser was deleted, or saved,
    /// elsewhere: what the sheet would send no longer applies. Never closes
    /// while the sheet holds an unresolved error, a create/save/cancel is in
    /// flight, the browser list is unread, or the browser's state is unknown.
    pub(super) fn keep_new(&mut self, cx: &mut Context<Self>) {
        let (Some(model), Some(new)) = (&self.model, &self.browsing.new) else {
            return;
        };
        if new.error.is_some() || self.browser_sheet_in_flight(cx) {
            return;
        }
        let Some(id) = new.id.as_deref() else {
            return;
        };
        if !model.browsers_read {
            return;
        }
        let should_close = match model.browsers.items.iter().find(|b| b.id == id) {
            Some(browser) => !matches!(browser.state, State::SigningIn | State::Unknown),
            None => true,
        };
        if should_close {
            self.browsing.new = None;
            self.name_field.update(cx, |field, cx| field.clear(cx));
            self.opens_field.update(cx, |field, cx| field.clear(cx));
        }
    }

    /// Make the new browser on this machine, which opens its sign-in window.
    pub(super) fn create_browser(&mut self, cx: &mut Context<Self>) {
        if !self.is_free(&About::New, cx) {
            return;
        }
        let create = Create {
            name: self.name_field.read(cx).value().trim().to_owned(),
            opens_at: self.opens_field.read(cx).value().trim().to_owned(),
            machine: None,
        };
        let mut draft_id = None;
        if let Some(new) = &mut self.browsing.new {
            new.opens_given = create.opens_at.clone();
            new.error = None;
            draft_id = Some(new.draft_id);
        }
        self.order(BrowserChange::Create(create), draft_id, cx);
    }

    /// Change browser `id`'s limits to `policies`, drawn from their
    /// `revision`. They are sent whole, so none is sent from a detail that
    /// is not freshly read, and Core refuses them once the limits have
    /// changed elsewhere since that revision.
    pub(super) fn set_policies(
        &mut self,
        id: String,
        policies: Policies,
        revision: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self.browsing.detail_fresh {
            self.order(BrowserChange::Policies(id, policies, revision), None, cx);
        }
    }

    /// Keep the new browser with its name, address, agents and policy.
    pub(super) fn save_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(new) = &self.browsing.new else {
            return;
        };
        let Some(id) = new.id.clone() else { return };
        if !self.browser_free(&id, cx) {
            return;
        }
        let draft_id = new.draft_id;
        let detail = self.browsing.detail.as_ref().filter(|d| d.browser.id == id);
        let Some(policies) = detail
            .filter(|_| self.browsing.detail_fresh)
            .map(|d| d.policies.clone())
        else {
            if let Some(new) = &mut self.browsing.new {
                new.error = Some("Waiting for a fresh read before saving.".into());
            }
            cx.notify();
            return;
        };
        // The overview clears a choice when its registration disappears or
        // changes. Name any remaining recipient whose record we can't write
        // so the person can decide whether to leave them out.
        let held: Vec<&str> = new
            .chosen
            .iter()
            .filter(|name| {
                !self
                    .model
                    .as_ref()
                    .and_then(|model| model.agent(name))
                    .is_some_and(|agent| agent.access.writable())
            })
            .map(String::as_str)
            .collect();
        if !held.is_empty() {
            let error = format!(
                "This version can't give it to {} now. Leave them out, or wait for a fresh read.",
                held.join(", ")
            );
            if let Some(new) = &mut self.browsing.new {
                new.error = Some(error);
            }
            cx.notify();
            return;
        }
        let save = Save {
            // An emptied field keeps what Core has.
            name: Some(self.name_field.read(cx).value().trim().to_owned())
                .filter(|name| !name.is_empty()),
            // Core keeps the address it was given in full; one the
            // person did not change is not sent again.
            opens_at: Some(self.opens_field.read(cx).value().trim().to_owned())
                .filter(|opens| !opens.is_empty() && *opens != new.opens_given),
            grants: new.chosen.clone(),
            registrations: self.registrations(&new.chosen),
            policies: Some(Policies {
                keep_on_sites: new.keep_on_sites,
                ..policies
            }),
        };
        if let Some(new) = &mut self.browsing.new {
            new.renaming = false;
            new.before_rename = None;
            new.error = None;
        }
        self.leave_field(window, cx);
        self.order(BrowserChange::Save(id, save), Some(draft_id), cx);
    }

    /// The registration each of the chosen `agents` is. A list that shows
    /// another under a name has taken that name out of the choice.
    fn registrations(&self, agents: &[String]) -> BTreeMap<String, String> {
        let model = self.model.as_ref();
        let id = |name: &String| model?.agent(name)?.registration_id.clone();
        agents
            .iter()
            .filter_map(|name| Some((name.clone(), id(name)?)))
            .collect()
    }

    /// Whether `name` is still the agent a menu showed as `registration`: the
    /// menu can be of before the last read.
    fn still_listed(&self, name: &str, registration: &Option<String>) -> bool {
        let listed = self.model.as_ref().and_then(|model| model.agent(name));
        listed.is_some_and(|agent| &agent.registration_id == registration)
    }

    /// Whether the sheet's browser may be one not saved yet, or a saved one
    /// signing in to a site: its detail, which alone tells, is not read, or not
    /// since it may have changed. Without its stream Access hears of no change,
    /// also for a moment once it is shown again.
    pub(super) fn sheet_unread(&self) -> bool {
        let Some(id) = self.browsing.new.as_ref().and_then(|new| new.id.as_ref()) else {
            return false;
        };
        let detail = self.browsing.detail.as_ref();
        let mut listed = self.model.iter().flat_map(|m| &m.browsers.items);
        let read = self.stream.borrow().is_some()
            && self.browsing.detail_fresh
            && detail.is_some_and(|d| &d.browser.id == id);
        !read && listed.any(|b| &b.id == id && b.state == State::SigningIn && !b.is_default)
    }

    /// Close the new browser sheet; once Core has made the browser, this
    /// signs it out and deletes it, but not one saved elsewhere since.
    pub(super) fn cancel_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // While a browser sheet change is under way, wait for it to finish; and
        // for the read that says whether there is a browser to delete.
        if self.browser_sheet_in_flight(cx) || self.sheet_unread() {
            return;
        }
        let made = self
            .browsing
            .new
            .as_ref()
            .and_then(|new| new.id.clone().map(|id| (id, new.draft_id)))
            .filter(|(id, _)| {
                let mut listed = self.model.iter().flat_map(|m| &m.browsers.items);
                let detail = self.browsing.detail.as_ref();
                listed.any(|browser| &browser.id == id && unsaved(browser, detail))
            });
        self.leave_field(window, cx);
        match made {
            Some((id, draft_id)) => {
                if !self.browser_free(&id, cx) {
                    return;
                }
                if let Some(new) = &mut self.browsing.new {
                    new.error = None;
                }
                self.order(BrowserChange::Delete(id), Some(draft_id), cx);
            }
            None => {
                self.browsing.new = None;
                self.name_field.update(cx, |field, cx| field.clear(cx));
                self.opens_field.update(cx, |field, cx| field.clear(cx));
                cx.notify();
            }
        }
    }

    /// Open the request `id`'s site in its machine's signed-in browser for
    /// the owner to sign in.
    pub(super) fn sign_in_request(&mut self, id: &str, cx: &mut Context<Self>) {
        // Its card would open behind the sheet, out of reach.
        if self.browsing.new.is_some() {
            return;
        }
        self.order(BrowserChange::SignIn(id.to_owned()), None, cx);
    }

    /// Decline the request `id`.
    pub(super) fn decline(&mut self, id: &str, cx: &mut Context<Self>) {
        self.order(BrowserChange::Decline(id.to_owned()), None, cx);
    }

    /// Open the "Add a site" line of the browser `id`.
    pub(super) fn open_add_site(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.browsing.adding_site = Some((id.to_owned(), None));
        self.browsing.site_draft += 1;
        self.browsing.site_opened = self.browsing.opened;
        // A Watch still being read would close Access over the address.
        self.browsing.watch_asked += 1;
        self.site_field.update(cx, |field, cx| field.clear(cx));
        let field = self.site_field.read(cx).focus.clone();
        self.enter_field(field, window, cx);
    }

    /// Close the "Add a site" line, dropping what was typed.
    pub(super) fn close_add_site(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.browsing.adding_site = None;
        self.browsing.site_draft += 1;
        self.site_field.update(cx, |field, cx| field.clear(cx));
        self.leave_field(window, cx);
    }

    /// Sign in to the address typed in the open "Add a site" line, in its
    /// browser: on the machine's default browser Core picks it, so only
    /// another browser is named.
    pub(super) fn add_site(&mut self, cx: &mut Context<Self>) {
        let Some((id, _)) = self.browsing.adding_site.clone() else {
            return;
        };
        if self.browsing.new.is_some() || !self.browser_free(&id, cx) {
            return;
        }
        let url = self.site_field.read(cx).value().trim().to_owned();
        let missing = url
            .is_empty()
            .then(|| "Type the address of the site to sign in to.".to_owned());
        let stays = missing.is_some();
        if let Some((_, error)) = &mut self.browsing.adding_site {
            *error = missing;
        }
        if stays {
            cx.notify();
            return;
        }
        let to = if id == THIS_MACHINE {
            // Core makes this machine's default browser for it.
            SignInTo::Site {
                machine: self.connection.identity().installation_id.clone(),
                url,
                browser_id: None,
            }
        } else {
            let browser = self
                .model
                .as_ref()
                .and_then(|model| model.browsers.items.iter().find(|b| b.id == id));
            let Some(browser) = browser else { return };
            SignInTo::Site {
                machine: browser.machine.clone(),
                url,
                browser_id: (!browser.is_default).then(|| browser.id.clone()),
            }
        };
        let draft = Some(self.browsing.site_draft);
        self.browsing.site_opened = self.browsing.opened;
        self.order(BrowserChange::AddSite(id, to), draft, cx);
    }

    /// Done on the sign-in `sign_in`: its site goes to the agent that asked
    /// and those chosen. `alone` gives it to the agent that asked only, as
    /// for renewing its sign-in, which gives nobody new.
    pub(super) fn complete(&mut self, sign_in: &SignIn, alone: bool, cx: &mut Context<Self>) {
        if !self.browser_free(&sign_in.browser, cx) {
            return;
        }
        // Core resolves the chosen agents by name when Done arrives, so
        // only names checked against a fresh read of who they are now.
        let stale = !alone
            && !self.model.as_ref().is_some_and(|m| m.overview_fresh)
            && self
                .browsing
                .done
                .get(&sign_in.id)
                .is_some_and(|d| !d.agents.is_empty());
        if stale {
            self.browsing.done_for(&sign_in.browser, &sign_in.id).error =
                Some("Waiting for a fresh read of the agents. Try again in a moment.".into());
            cx.notify();
            return;
        }
        let all_now = self.site_allows_all(&sign_in.host);
        let is_default = self
            .browsing
            .detail
            .as_ref()
            .is_some_and(|d| d.browser.id == sign_in.browser && d.browser.is_default);
        let chosen = self.browsing.done.get(&sign_in.id);
        let registrations = self.registrations(chosen.map_or(&[][..], |done| &done.agents));
        let done = self.browsing.done_for(&sign_in.browser, &sign_in.id);
        done.error = None;
        let complete = if alone {
            Complete::default()
        } else {
            Complete {
                agents: done.agents.clone(),
                registrations,
                // As shown on the card, which starts as the site has it.
                allow_all_agents: is_default.then(|| done.allow_all.unwrap_or(all_now)),
            }
        };
        let done = BrowserChange::Complete(sign_in.clone(), complete);
        self.order(done, None, cx);
    }

    /// Cancel the sign-in `id`, which gives nobody its site.
    pub(super) fn cancel_sign_in(&mut self, id: &str, cx: &mut Context<Self>) {
        let detail = self.browsing.detail.as_ref();
        let shown = detail.and_then(|d| d.sign_in.as_ref());
        if let Some(sign_in) = shown.filter(|s| s.id == id).cloned() {
            self.order(BrowserChange::CancelSignIn(sign_in), None, cx);
        }
    }

    /// Whether the shown browser lets every agent use the site `host`.
    pub(super) fn site_allows_all(&self, host: &str) -> bool {
        self.browsing
            .detail
            .iter()
            .flat_map(|d| &d.sites)
            .any(|site| site.host == host && site.allow_all_agents)
    }

    /// Set who may use the browser `id` on `site`, as drawn from the sites
    /// at `drawn`, and whom that adds. Only from a detail read freshly and
    /// still at `drawn`, as Core refuses a change to sites changed since.
    pub(super) fn set_site(
        &mut self,
        id: &str,
        site: Site,
        drawn: u64,
        added: Option<Chosen>,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = self.browsing.detail.as_ref().filter(|d| d.browser.id == id) else {
            return;
        };
        if !self.browsing.detail_fresh || detail.sites_revision != Some(drawn) {
            return;
        }
        let change = BrowserChange::Site(id.to_owned(), site, Some(drawn), added);
        self.order(change, None, cx);
    }

    /// Read the browser `id`'s use older than the session `before`, below
    /// what is shown.
    pub(super) fn read_older(&mut self, id: &str, before: i64, cx: &mut Context<Self>) {
        let (connection, id, asked) = (self.connection.clone(), id.to_owned(), id.to_owned());
        let read = cx
            .background_executor()
            .spawn(async move { connection.browser_sessions(&id, Some(before), None) });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |pane, cx| {
                // Another browser was chosen, or its use moved, while this
                // read was under way.
                if pane.browsing.chosen.as_deref() != Some(asked.as_str())
                    || pane.browsing.older_from() != Some(before)
                {
                    return;
                }
                match result {
                    Ok(page) => {
                        let shown: Vec<i64> = pane
                            .browsing
                            .detail
                            .iter()
                            .flat_map(|d| &d.recent)
                            .chain(&pane.browsing.older)
                            .map(|s| s.id)
                            .collect();
                        pane.browsing
                            .older
                            .extend(page.items.into_iter().filter(|s| !shown.contains(&s.id)));
                        pane.browsing.older_before = page.next_before.filter(|_| page.has_more);
                    }
                    Err(error) => pane.error = super::failure(error),
                }
                if pane.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

pub(super) use crate::agent_browser::watchable;

/// Said in place of Watch for an agent's hold on another machine.
pub(super) const WATCHED_ELSEWHERE: &str = "Watch it on its own machine";
/// Said in place of Watch while the service gives no endpoint for a hold.
pub(super) const NOTHING_TO_WATCH: &str = "Nothing to watch yet";
/// Said in place of Watch while the person has the browser's window.
pub(super) const WITH_THE_PERSON: &str = "You have its window";
/// Said in place of Watch when the service could not be asked for one.
pub(super) const WATCH_NOT_READ: &str = "Could not be read to watch";

/// What a press of Watch found that opened nothing. The words for it are
/// chosen as it is drawn, by where the hold stands then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unwatched {
    /// The service could not be asked for an endpoint.
    NotRead,
    /// The hold had none.
    NoEndpoint,
}

impl Pane {
    /// End the hold of the browser `id` begun at `since`, an agent's or the
    /// person's own, which closes its Chrome. Sending
    /// it ends a Watch of that hold still being read, as any change does.
    pub(super) fn take_back(&mut self, id: &str, since: &str, cx: &mut Context<Self>) {
        // An older Core is not told which hold is meant and ends whatever
        // hold the browser has by then, the next agent's too: nothing is sent
        // unless this one is still listed and not ended already.
        let listed = self.model.as_ref().is_some_and(|model| {
            let mut items = model.browsers.items.iter();
            items.any(|b| b.id == id && held_since(b).is_some_and(|held| held == since))
        });
        if !listed || self.orders.read(cx).is_taking_back(id, since) {
            return;
        }
        let change = BrowserChange::TakeBack(id.to_owned(), since.to_owned());
        self.order(change, None, cx);
    }

    /// End the Watch being read once the list, just read or pushed, no
    /// longer shows the hold it is of.
    pub(super) fn end_watch_of_a_hold_ended(&mut self) {
        let Some(model) = &self.model else { return };
        if let Some((id, since)) = &self.browsing.watching
            && !model
                .browsers
                .items
                .iter()
                .any(|b| &b.id == id && b.holder.as_ref().is_some_and(|h| &h.since == since))
        {
            self.browsing.watching = None;
            self.browsing.watch_asked += 1;
        }
    }

    /// End a Watch still being read, which then opens nothing: the person
    /// went on to something else, in Access or, told by the window, beside it.
    pub(in crate::desktop) fn end_watch(&mut self) {
        self.browsing.watch_asked += 1;
    }

    #[cfg(test)]
    pub(in crate::desktop) fn watch_for_test(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let held = self.model.as_ref().and_then(|model| {
            let browser = model.browsers.items.iter().find(|b| b.id == id)?;
            Some(browser.holder.as_ref()?.since.clone())
        });
        if let Some(since) = &held {
            self.watch_browser(id, since, cx);
        }
        held.is_some()
    }

    /// Whether the person has the window of the browser `holder` holds.
    pub(super) fn with_person(&self, holder: &Holder) -> bool {
        let state = holder.handover.as_ref().map(|handover| handover.state);
        state == Some(HandoverState::WithPerson) && self.connection.browser_handovers_listed()
    }

    /// Watch the browser `id`, held since `since`. Its endpoint is read at
    /// the press, as it changes with every hold; when there is none, the
    /// hold says why beside Watch. Nothing is watched of another hold, or of
    /// a browser that is not this one on this machine.
    pub(super) fn watch_browser(&mut self, id: &str, since: &str, cx: &mut Context<Self>) {
        let (id, since) = (id.to_owned(), since.to_owned());
        // Not of a hold being taken back, or taken back and still listed:
        // it is ended, whatever its endpoint still answers.
        if self.orders.read(cx).is_taking_back(&id, &since) {
            return;
        }
        let connection = self.connection.clone();
        self.browsing.watching = Some((id.clone(), since.clone()));
        self.browsing.watch_asked += 1;
        let press = self.browsing.watch_asked;
        let asked = id.clone();
        let read = cx
            .background_executor()
            .spawn(async move { connection.browser(&asked) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |pane, cx| {
                // While it was read, the person pressed Watch again or did
                // anything else in Access.
                if pane.browsing.watch_asked != press {
                    return;
                }
                pane.browsing.watching = None;
                // The list as it stands, pushed changes included, no longer
                // shows that hold, the owner's own or an agent's.
                let listed =
                    pane.model.as_ref().is_some_and(|model| {
                        model.browsers.items.iter().any(|b| {
                            b.id == id && b.holder.as_ref().is_some_and(|h| h.since == since)
                        })
                    });
                if !listed {
                    return;
                }
                let found = match read {
                    Ok(detail) => {
                        let ours = detail.browser.id == id
                            && pane.on_this_machine(Some(&detail.browser.machine));
                        let holder = detail.holder.filter(|holder| holder.since == since);
                        let (true, Some(holder)) = (ours, holder) else {
                            // Another hold by now, which the next read shows.
                            return;
                        };
                        match detail.devtools.filter(|devtools| watchable(devtools)) {
                            Some(endpoint) => {
                                pane.browsing.unwatched = None;
                                cx.emit(WatchBrowser {
                                    id,
                                    name: detail.browser.name,
                                    endpoint,
                                    session: holder.agent_browser_session,
                                    since: holder.agent.map(|_| since),
                                    pages: detail.pages,
                                    target: detail.target,
                                });
                                cx.notify();
                                return;
                            }
                            None => Unwatched::NoEndpoint,
                        }
                    }
                    Err(_) => Unwatched::NotRead,
                };
                pane.browsing.unwatched = Some((id, since, found));
                pane.browsing.unwatched_at = pane.fetch_seq;
                cx.notify();
            });
        })
        .detach();
    }
}

/// An address without its scheme and trailing slash.
fn host(address: &str) -> &str {
    let address = address
        .strip_prefix("https://")
        .or_else(|| address.strip_prefix("http://"))
        .unwrap_or(address);
    address.strip_suffix('/').unwrap_or(address)
}

/// The grant that names `browser`, on its machine.
pub(super) fn browser_grant(browser: &Browser) -> Grant {
    Grant::Browser {
        machine: Some(browser.machine.clone()),
        machine_name: None,
        browser: browser.id.clone(),
    }
}

/// The agent's grant of the browser `id`, if it holds one.
pub(super) fn browser_entry<'a>(agent: &'a Agent, id: &str) -> Option<&'a GrantEntry> {
    agent
        .access
        .execution_access
        .grants
        .iter()
        .find(|entry| matches!(&entry.grant, Grant::Browser { browser, .. } if browser == id))
}

/// The agents a new browser's sheet offers: those already given another
/// browser, whose records this version writes.
pub(super) fn offered(model: &model::Model) -> Vec<String> {
    model
        .listed()
        .filter(|agent| {
            agent.access.writable()
                && agent
                    .access
                    .execution_access
                    .grants
                    .iter()
                    .any(|entry| matches!(entry.grant, Grant::Browser { .. }))
        })
        .map(|agent| agent.name.clone())
        .collect()
}

/// The requests the owner still has to answer, or is signing in for, oldest
/// first.
pub(super) fn open_requests(requests: &[Request]) -> Vec<&Request> {
    let mut open: Vec<&Request> = requests
        .iter()
        .filter(|r| matches!(r.state, RequestState::Pending | RequestState::SigningIn))
        .collect();
    open.sort_by_cached_key(|r| crate::desktop::site_requests::asked_at(r));
    open
}

/// Since when an agent or the person holds the browser; none while nobody
/// does.
pub(super) fn held_since(browser: &Browser) -> Option<&String> {
    browser.holder.as_ref().map(|holder| &holder.since)
}

/// Whether the person is signing in in its window, as the list or its own
/// detail says: either can be the older one.
pub(super) fn signing_in(browser: &Browser, detail: Option<&Detail>) -> bool {
    browser.state == State::SigningIn || detail.is_some_and(|d| d.sign_in.is_some())
}

/// Whether agents are given the browser of `detail` site by site, as the
/// default browser and one signed in to a site are, so never whole.
pub(super) fn site_by_site(detail: &Detail) -> bool {
    detail.browser.is_default || detail.sites_revision.is_some()
}

/// Whether a browser in `SigningIn` is one made and not saved yet, rather
/// than a saved one the owner signs in to a site in.
///
/// Only its own detail tells: a saved browser signing in to a site is
/// `SigningIn` in the list too.
pub(super) fn unsaved(browser: &Browser, detail: Option<&Detail>) -> bool {
    browser.state == State::SigningIn
        && !browser.is_default
        && detail.is_some_and(|d| {
            d.browser.id == browser.id && d.browser.state == State::SigningIn && d.sign_in.is_none()
        })
}
