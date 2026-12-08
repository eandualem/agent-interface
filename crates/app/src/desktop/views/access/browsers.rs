//! Boards F and F2: the browsers the owner signed in to, a chosen one's
//! holder, who may use it and give it out, what it is signed in to, its
//! policies and recent use, and the sheet that makes a new one.
use super::{super::WatchBrowser, BrowserChange, Change, Menu, Pane, Shown, line, model, section};
use crate::desktop::{
    components::{self as ui, Button},
    design::{colors, tokens},
    views::connections::hinted,
};
use agent_interface_roster::profiles::{
    access::{Agent, Grant, Request},
    browsers::{Ask, Browser, Create, Detail, Policies, Save, Session, State},
};
use chrono::{DateTime, FixedOffset};
use gpui::{AnyElement, Context, Div, SharedString, Stateful, Window, div, prelude::*, px};
use std::collections::HashMap;

/// The browsers view's own state.
#[derive(Default)]
pub(super) struct Browsing {
    /// The chosen browser, by ID.
    pub chosen: Option<String>,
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
    /// The draft ID of the in-flight browser sheet operation, if any.
    pub pending_browser_draft: Option<u64>,
    /// Browsers waiting for deletion confirmation, mapped to any inline refusal.
    pub deleting: HashMap<String, Option<String>>,
    /// The browser ID of the in-flight deletion request, if any.
    pub pending_browser_delete: Option<String>,
    /// Inline refusal per browser for adding a browser user: `browser_id -> (agent_name, error)`.
    pub user_add_error: HashMap<String, (String, String)>,
    /// Inline refusal per browser for adding a browser giver: `browser_id -> (agent_name, error)`.
    pub giver_add_error: HashMap<String, (String, String)>,
    /// In-flight browser user add target: `(browser_id, agent_name)`.
    pub pending_browser_user: Option<(String, String)>,
    /// In-flight browser giver add target: `(browser_id, agent_name)`.
    pub pending_browser_giver: Option<(String, String)>,
}

/// The new browser sheet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct NewBrowser {
    /// Monotonic identifier for this sheet instance.
    pub draft_id: u64,
    /// Its ID once Backbone has made it; none while it is being named.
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
    /// Request-derived `(agent, request_id)` pairs that must positively verify
    /// against `model.pending` before saving.
    pub asking_requests: Vec<(String, i64)>,
    /// Keep agents on its sites.
    pub keep_on_sites: bool,
    /// Inline refusal from the last action on the sheet.
    pub error: Option<String>,
}

impl Browsing {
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
            self.detail = None;
            self.detail_fresh = false;
            self.older.clear();
            self.older_before = None;
        }
    }

    /// Whether the chosen browser's detail asks to confirm its deletion.
    pub fn confirming(&self) -> bool {
        self.new.is_none()
            && self
                .chosen
                .as_deref()
                .is_some_and(|id| self.deleting.contains_key(id))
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
        if self.browsing.new.is_some() {
            return;
        }
        let Some(model) = &self.model else { return };
        let items = &model.browsers.items;
        let listed = |id: &String| items.iter().any(|b| &b.id == id);
        if self.browsing.chosen.as_ref().is_some_and(listed) {
            return;
        }
        let first = items.first().map(|b| b.id.clone());
        self.browsing.choose(first);
        // Its detail is read at once, after the read under way.
        self.again |= self.browsing.chosen.is_some();
    }

    /// Choose the browser `id` and read it.
    pub(super) fn choose_browser(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.browsing.chosen != id {
            self.browsing.choose(id);
            self.menu = None;
            self.notice = None;
        }
        self.read(cx);
        cx.notify();
    }

    fn browser_sheet_in_flight(&self) -> bool {
        matches!(
            self.sending.as_deref(),
            Some("access-browser-create" | "access-browser-save" | "access-browser-cancel")
        )
    }

    /// Open the new browser sheet, named for the browser `wanted` asks for
    /// with the agents that asked chosen. If an uncancelled draft already
    /// exists, switch to it instead of overwriting it.
    pub(super) fn start_new(
        &mut self,
        wanted: Option<(String, Vec<(String, i64)>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.browsing.new.is_some() {
            self.save_add_draft(cx);
            self.save_note_draft(cx);
            self.shown = Shown::Browsers;
            self.menu = None;
            self.adding = None;
            self.active_add_gen = 0;
            self.add_error = None;
            self.noting = None;
            self.leave_field(window, cx);
            cx.notify();
            return;
        }
        if self.browser_sheet_in_flight() {
            return;
        }
        self.save_add_draft(cx);
        self.save_note_draft(cx);
        let (name, asking, asking_requests) = match wanted {
            Some((id, requests)) => {
                let mut deduped: Vec<(String, i64)> = Vec::new();
                for pair in requests {
                    if !deduped.contains(&pair) {
                        deduped.push(pair);
                    }
                }
                let asking = unique(deduped.iter().map(|(agent, _)| agent.clone()).collect());
                (name_for(&id), asking, deduped)
            }
            None => (String::new(), Vec::new(), Vec::new()),
        };
        let agents = self
            .model
            .as_ref()
            .map(|model| model.overview.agents.as_slice())
            .unwrap_or_default();
        let draft_id = self.browsing.allocate_draft_id();
        self.browsing.new = Some(NewBrowser {
            draft_id,
            id: None,
            renaming: false,
            before_rename: None,
            opens_given: String::new(),
            offered: offered(&asking, agents),
            chosen: asking,
            asking_requests,
            keep_on_sites: true,
            error: None,
        });
        self.set_browser_name_field(&name, cx);
        self.opens_field.update(cx, |field, cx| field.clear(cx));
        self.shown = Shown::Browsers;
        self.menu = None;
        self.adding = None;
        self.active_add_gen = 0;
        self.add_error = None;
        self.noting = None;
        self.notice = None;
        let field = if name.is_empty() {
            self.name_field.read(cx).focus.clone()
        } else {
            self.opens_field.read(cx).focus.clone()
        };
        self.enter_field(field, window, cx);
    }

    /// Open the new browser sheet again for the chosen browser, which was
    /// made and not saved: its name and address as Backbone has them, and the
    /// agents that asked for it chosen. If an uncancelled draft already
    /// exists, switch to it instead of overwriting it.
    pub(super) fn resume_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.browsing.new.is_some() {
            self.shown = Shown::Browsers;
            self.menu = None;
            self.leave_field(window, cx);
            cx.notify();
            return;
        }
        if self.browser_sheet_in_flight() {
            return;
        }
        let Some(detail) = self.browsing.detail.clone() else {
            return;
        };
        let (asking, asking_requests, blocks_opt): (
            Vec<String>,
            Vec<(String, i64)>,
            Option<AskBlocks>,
        ) = match &self.model {
            Some(model) => {
                let blocks = ask_blocks(
                    None,
                    &detail.browser.id,
                    Some(&detail),
                    model,
                    self.browsing.detail_fresh,
                );
                let mut asking_requests: Vec<(String, i64)> = Vec::new();
                if !blocks.stale {
                    for ask in &detail.requests {
                        if verified_readable_ask(model, &detail.browser.id, ask).is_some()
                            && blocks.reason_for(&ask.agent).is_none()
                        {
                            let pair = (ask.agent.clone(), ask.id);
                            if !asking_requests.contains(&pair) {
                                asking_requests.push(pair);
                            }
                        }
                    }
                }
                let asking = unique(
                    asking_requests
                        .iter()
                        .map(|(agent, _)| agent.clone())
                        .collect(),
                );
                (asking, asking_requests, Some(blocks))
            }
            None => (Vec::new(), Vec::new(), None),
        };
        let agents = self
            .model
            .as_ref()
            .map(|model| model.overview.agents.as_slice())
            .unwrap_or_default();
        let mut offered_agents = offered(&asking, agents);
        if let Some(blocks) = &blocks_opt {
            offered_agents.retain(|agent| blocks.reason_for(agent) != Some(AskBlock::Unreadable));
        }
        let draft_id = self.browsing.allocate_draft_id();
        self.browsing.new = Some(NewBrowser {
            draft_id,
            id: Some(detail.browser.id.clone()),
            renaming: false,
            before_rename: None,
            opens_given: String::new(),
            offered: offered_agents,
            chosen: asking,
            asking_requests,
            keep_on_sites: true,
            error: None,
        });
        let (name, opens) = (
            detail.browser.name.clone(),
            host(&detail.browser.opens_at).to_owned(),
        );
        if let Some(new) = &mut self.browsing.new {
            new.opens_given = opens.clone();
        }
        self.set_browser_name_field(&name, cx);
        self.set_browser_opens_field(&opens, cx);
        self.menu = None;
        self.notice = None;
        self.leave_field(window, cx);
        cx.notify();
    }

    /// The new browser's name and address as the sheet shows them: what the
    /// fields hold, else what Backbone has, the address without its scheme.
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
        if new.error.is_some() || self.browser_sheet_in_flight() {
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
        if self.sending.is_some() {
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
        self.browsing.pending_browser_draft = draft_id;
        self.send(
            "access-browser-create".into(),
            Change::Browser(BrowserChange::Create(create)),
            cx,
        );
    }

    /// Keep the new browser with its name, address, agents and policy.
    pub(super) fn save_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending.is_some() {
            return;
        }
        let Some(new) = &self.browsing.new else {
            return;
        };
        let Some(id) = new.id.clone() else { return };
        let draft_id = new.draft_id;
        let detail = self.browsing.detail.as_ref().filter(|d| d.browser.id == id);
        let has_fresh_detail = self.browsing.detail_fresh && detail.is_some();
        let block_error: Option<&'static str> = match &self.model {
            Some(model) => {
                let blocks = ask_blocks(Some(new), &id, detail, model, has_fresh_detail);
                let has_unverified_chosen = new.chosen.iter().any(|agent| {
                    matches!(
                        blocks.reason_for(agent),
                        Some(AskBlock::Unreadable | AskBlock::Decided)
                    )
                });
                let has_stale_chosen = !new.chosen.is_empty()
                    && (!model.pending_fresh
                        || new
                            .chosen
                            .iter()
                            .any(|agent| blocks.reason_for(agent) == Some(AskBlock::StaleRead)));
                if has_unverified_chosen {
                    Some("Uncheck agents whose requests can't be verified before saving.")
                } else if !has_fresh_detail || has_stale_chosen {
                    Some("Waiting for a fresh read before saving.")
                } else {
                    None
                }
            }
            None if !has_fresh_detail
                || !new.chosen.is_empty()
                || !new.asking_requests.is_empty() =>
            {
                Some("Waiting for a fresh read before saving.")
            }
            None => None,
        };
        if let Some(message) = block_error {
            if let Some(new) = &mut self.browsing.new {
                new.error = Some(message.into());
            }
            cx.notify();
            return;
        }
        let Some(policies) = detail.map(|d| d.policies.clone()) else {
            if let Some(new) = &mut self.browsing.new {
                new.error = Some("Waiting for a fresh read before saving.".into());
            }
            cx.notify();
            return;
        };
        let save = Save {
            // An emptied field keeps what Backbone has.
            name: Some(self.name_field.read(cx).value().trim().to_owned())
                .filter(|name| !name.is_empty()),
            // Backbone keeps the address it was given in full; one the
            // person did not change is not sent again.
            opens_at: Some(self.opens_field.read(cx).value().trim().to_owned())
                .filter(|opens| !opens.is_empty() && *opens != new.opens_given),
            grants: new.chosen.clone(),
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
        self.browsing.pending_browser_draft = Some(draft_id);
        self.leave_field(window, cx);
        self.send(
            "access-browser-save".into(),
            Change::Browser(BrowserChange::Save(id, save)),
            cx,
        );
    }

    /// Close the new browser sheet; once Backbone has made the browser, this
    /// signs it out and deletes it.
    pub(super) fn cancel_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // While a browser sheet change is under way, wait for it to finish.
        if self.browser_sheet_in_flight() {
            return;
        }
        let made = self
            .browsing
            .new
            .as_ref()
            .and_then(|new| new.id.clone().map(|id| (id, new.draft_id)));
        self.leave_field(window, cx);
        match made {
            Some((id, draft_id)) => {
                if self.sending.is_some() {
                    return;
                }
                if let Some(new) = &mut self.browsing.new {
                    new.error = None;
                }
                self.browsing.pending_browser_draft = Some(draft_id);
                self.send(
                    "access-browser-cancel".into(),
                    Change::Browser(BrowserChange::Delete(id)),
                    cx,
                );
            }
            None => {
                self.browsing.new = None;
                self.name_field.update(cx, |field, cx| field.clear(cx));
                self.opens_field.update(cx, |field, cx| field.clear(cx));
                cx.notify();
            }
        }
    }

    /// Show a browser Backbone returned for the change `key`.
    pub(super) fn browsed(
        &mut self,
        key: &str,
        mut detail: Detail,
        pending_draft: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let id = detail.browser.id.clone();
        // Only a read gives the DevTools endpoint, so a change's reply keeps
        // the one read before it; saving closes the sign-in window's Chrome.
        if detail.devtools.is_none()
            && key != "access-browser-save"
            && let Some(read) = self.browsing.detail.as_ref().filter(|d| d.browser.id == id)
        {
            detail.devtools = read.devtools.clone();
        }
        if let Some(model) = self.model.as_mut() {
            model.apply_browser(detail.browser.clone());
        }
        let same_draft = pending_draft.is_some()
            && self.browsing.new.as_ref().map(|n| n.draft_id) == pending_draft;
        if same_draft {
            match (key, &mut self.browsing.new) {
                ("access-browser-create", Some(new)) => {
                    new.id = Some(id.clone());
                    new.renaming = false;
                    new.error = None;
                    // Only newly discovered asks that are fresh and verified
                    // actionable are preselected; existing chosen chips are
                    // never silently dropped.
                    if let Some(model) = &self.model {
                        let blocks =
                            ask_blocks(Some(new), &detail.browser.id, Some(&detail), model, true);
                        if !blocks.stale {
                            let mut asking: Vec<String> = Vec::new();
                            for ask in &detail.requests {
                                if verified_readable_ask(model, &detail.browser.id, ask).is_some()
                                    && blocks.reason_for(&ask.agent).is_none()
                                {
                                    let pair = (ask.agent.clone(), ask.id);
                                    if !new.asking_requests.contains(&pair) {
                                        new.asking_requests.push(pair);
                                    }
                                    if !asking.contains(&ask.agent) {
                                        asking.push(ask.agent.clone());
                                    }
                                }
                            }
                            for agent in asking.iter().rev() {
                                new.offered.retain(|offered| offered != agent);
                                new.offered.insert(0, agent.clone());
                                if !new.chosen.contains(agent) {
                                    new.chosen.push(agent.clone());
                                }
                            }
                        }
                    }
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
                }
                _ => {}
            }
        }
        self.browsing.read(Some(detail));
    }

    /// A browser was taken back or, when `deleted`, deleted.
    pub(super) fn released(
        &mut self,
        id: &str,
        deleted: bool,
        pending_draft: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if !deleted {
            return;
        }
        if let Some(model) = self.model.as_mut() {
            model.remove_browser(id);
        }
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
                    Err(error) => pane.error = Some(super::failure(error)),
                }
                if pane.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn browsers_view(&self, cx: &mut Context<Self>) -> Div {
        let Some(model) = &self.model else {
            return div();
        };
        let body = match &self.browsing.new {
            Some(new) => self.new_browser(new, model, cx),
            None => div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(self.browser_list(model, cx))
                .child(self.browser_detail(model, cx)),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.browsers_header(cx))
            .children(self.notice_band(cx))
            .child(body)
    }

    fn browsers_header(&self, cx: &mut Context<Self>) -> Div {
        let new = self.browsing.new.is_some();
        self.header(
            "globe",
            "Browsers",
            |profile| {
                if new {
                    "new browser".to_owned()
                } else {
                    format!(
                        "browsers you signed in to for {profile}, and which agents may use each"
                    )
                }
            },
            cx,
        )
    }

    fn browser_list(&self, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let mut list = div()
            .w(px(t.size.browser_list))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .p(px(t.space.s8))
            .border_r(px(t.size.hairline))
            .border_color(c.line);
        let mut rows = div()
            .id("access-browsers")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(t.size.hairline));
        for (at, (machine, browsers)) in machines(&model.browsers.items).into_iter().enumerate() {
            let name = browsers.first().and_then(|b| b.machine_name.clone());
            rows = rows.child(
                ui::text(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(t.space.s2))
                        .h(px(t.size.browser_heading))
                        .pl(px(t.space.s8))
                        .text_color(c.muted),
                    &t.text.label,
                )
                .child(div().flex_1().child("BROWSERS"))
                .children(
                    model::machine_label(Some(machine.as_str()), name.as_deref(), None)
                        .map(|label| ui::machine_chip(label).mr(px(t.space.s4))),
                )
                .when(at == 0, |el| {
                    el.child(ui::icon_button("access-browser-new-plus", "plus").on_click(
                        cx.listener(|pane, _, window, cx| pane.start_new(None, window, cx)),
                    ))
                }),
            );
            rows = rows.children(
                browsers
                    .into_iter()
                    .map(|browser| self.browser_row(browser, cx)),
            );
        }
        if model.browsers.items.is_empty() {
            rows = rows.child(
                ui::text(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .h(px(t.size.browser_heading))
                        .pl(px(t.space.s8))
                        .text_color(c.muted),
                    &t.text.label,
                )
                .child("BROWSERS"),
            );
        }
        rows = rows.child(
            ui::text(
                div()
                    .id("access-browser-new")
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s10))
                    .h(px(t.size.group_row))
                    .mt(px(t.space.s4))
                    .px(px(t.space.s8))
                    .rounded(px(t.radius.row))
                    .border(px(t.size.hairline))
                    .border_dashed()
                    .border_color(c.line_strong)
                    .text_color(c.muted)
                    .cursor_pointer()
                    .hover(|el| el.bg(colors().hover)),
                &t.text.row,
            )
            .child(
                div()
                    .w(px(t.size.browser_mark))
                    .flex()
                    .justify_center()
                    .child(ui::icon("plus", t.size.icon, c.muted)),
            )
            .child("New browser")
            .on_click(cx.listener(|pane, _, window, cx| pane.start_new(None, window, cx))),
        );
        list = list.child(rows).child(
            ui::text(
                div()
                    .flex_shrink_0()
                    .mx(px(-t.space.s8))
                    .pt(px(t.space.s10))
                    .px(px(t.space.s16))
                    .pb(px(t.space.s4))
                    .border_t(px(t.size.hairline))
                    .border_color(c.line)
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child(
                "Each named browser is a separate Chrome profile. Agents given access use its \
                 signed-in sessions.",
            ),
        );
        list
    }

    fn browser_row(&self, browser: &Browser, cx: &mut Context<Self>) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let selected = self.browsing.chosen.as_deref() == Some(browser.id.as_str());
        let id = browser.id.clone();
        let (label, tone) = state_label(browser);
        let color = match tone {
            Tone::Accent => c.accent_text,
            Tone::Attention => c.attention_text,
            Tone::Muted => c.muted,
        };
        ui::row(
            SharedString::from(format!("access-browser-{}", browser.id)),
            selected,
        )
        .h(px(t.size.browser_row))
        .px(px(t.space.s8))
        .gap(px(t.space.s10))
        .child(letter_mark(&browser.name, t.size.browser_mark, selected))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s4))
                .child(
                    ui::text(div(), &t.text.row)
                        .text_color(if selected { c.text } else { c.text_2 })
                        .when(selected, |el| el.font_weight(t.text.row_selected.weight()))
                        .child(browser.name.clone()),
                )
                .child(
                    ui::text(
                        ui::mono(sites(browser)).overflow_hidden().text_ellipsis(),
                        &t.text.key,
                    )
                    .text_color(c.muted),
                ),
        )
        .child(
            ui::text(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s4 + 1.0))
                    .text_color(color),
                &t.text.meta,
            )
            .when(browser.state == State::InUse, |el| {
                el.child(ui::sending_spinner(SharedString::from(format!(
                    "browser-in-use-{}",
                    browser.id
                ))))
            })
            .child(label),
        )
        .on_click(cx.listener(move |pane, _, _, cx| pane.choose_browser(Some(id.clone()), cx)))
    }

    fn browser_detail(&self, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let Some(browser) = self
            .browsing
            .chosen
            .as_deref()
            .and_then(|id| model.browsers.items.iter().find(|b| b.id == id))
        else {
            return div().flex_1().child(ui::empty_state(
                ui::empty_tile("globe", c.selected, c.muted),
                "No browser chosen",
                "Make a browser, sign in to a site once, and choose which agents may use it.",
            ));
        };
        let detail = self
            .browsing
            .detail
            .as_ref()
            .filter(|d| d.browser.id == browser.id);
        // Backbone serves its DevTools endpoint while its Chrome runs, which
        // can be reached only on its own machine.
        let endpoint = detail
            .and_then(|d| d.devtools.clone())
            .filter(|devtools| watchable(devtools))
            .filter(|_| self.on_this_machine(Some(&browser.machine)));
        let now = chrono::Local::now().fixed_offset();
        let signed_in = browser.state != State::SignedOut && browser.signed_in_since.is_some();
        let since = browser
            .signed_in_since
            .as_deref()
            .and_then(|at| model::time(at, &now))
            .map(|at| format!("since {}", at.format("%-d %b")));
        let id = browser.id.clone();
        let header = ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s10))
                .h(px(t.size.browser_header))
                .pl(px(t.space.s20))
                .pr(px(t.space.s14))
                .border_b(px(t.size.hairline))
                .border_color(c.line)
                .whitespace_nowrap(),
            &t.text.meta,
        )
        .child(letter_mark(&browser.name, t.size.access_mark, true))
        .child(ui::text(div().text_color(c.text), &t.text.empty_title).child(browser.name.clone()))
        .child(match browser.state {
            State::SigningIn => ui::tag("Signing in", ui::Tone::Quiet),
            _ if signed_in => ui::tag("Signed in", ui::Tone::Done),
            _ => ui::tag("Signed out", ui::Tone::Attention),
        })
        .children(
            since
                .filter(|_| signed_in)
                .map(|since| div().text_color(c.muted).child(since)),
        )
        .child(div().flex_1())
        // A browser left signing in is finished in the new browser sheet.
        .when(browser.state == State::SigningIn, |el| {
            el.child(
                ui::button(
                    "access-browser-resume",
                    "Finish signing in",
                    Button::Secondary,
                )
                .h(px(t.size.chip + t.space.s4))
                .on_click(cx.listener(|pane, _, window, cx| pane.resume_new(window, cx))),
            )
        })
        .children(endpoint.map(|endpoint| {
            let watch = WatchBrowser {
                id: browser.id.clone(),
                name: browser.name.clone(),
                endpoint,
                session: detail
                    .and_then(|d| d.holder.as_ref())
                    .and_then(|holder| holder.agent_browser_session.clone()),
            };
            ui::button("access-browser-watch", "Watch", Button::Secondary)
                .h(px(t.size.chip + t.space.s4))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(watch.clone())))
        }))
        .child(
            self.busy(
                "access-browser-window",
                ui::button(
                    "access-browser-window",
                    "Open it yourself",
                    Button::Secondary,
                )
                .h(px(t.size.chip + t.space.s4))
                .on_click(cx.listener({
                    let id = id.clone();
                    move |pane, _, _, cx| {
                        if pane.sending.is_some() {
                            return;
                        }
                        pane.browsing.pending_browser_draft = None;
                        pane.send(
                            "access-browser-window".into(),
                            Change::Browser(BrowserChange::Show(id.clone())),
                            cx,
                        );
                    }
                })),
            ),
        )
        .child(self.with_menu(
            Menu::BrowserMore,
            ui::icon_button("access-browser-more", "ellipsis"),
            true,
            |cx| {
                vec![
                    ui::menu_item("access-browser-delete", None, "Delete", None)
                        .text_color(c.attention_text)
                        .on_click(cx.listener({
                            let id = id.clone();
                            move |pane, _, _, cx| {
                                pane.menu = None;
                                pane.browsing.deleting.insert(id.clone(), None);
                                cx.notify();
                            }
                        })),
                ]
            },
            cx,
        ));
        let mut body = div()
            .id(SharedString::from(format!(
                "access-browser-detail-{}",
                browser.id
            )))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(t.space.s16))
            .px(px(t.space.s24))
            .pt(px(t.space.s16))
            .pb(px(t.space.s20));
        if let Some(detail) = detail {
            body = body
                .children(self.holder_band(detail, &now, cx))
                .child(self.who_may_use(detail, model, &now, cx))
                .child(self.who_may_give(detail, model, cx))
                .child(self.signed_in_to(detail, &now, cx))
                .child(self.recent_use(detail, &now, cx));
        }
        let given = model.browsers.items.iter().filter(|b| b.agents > 0).count();
        let total = model.browsers.items.len();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(header)
            .children(self.confirm_delete(browser, cx))
            .child(body)
            .child(
                ui::text(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(t.space.s16))
                        .h(px(t.size.view_footer))
                        .px(px(t.space.s20))
                        .border_t(px(t.size.hairline))
                        .border_color(c.line)
                        .text_color(c.muted)
                        .whitespace_nowrap(),
                    &t.text.meta,
                )
                .child(
                    div()
                        .flex_1()
                        .child("Taking a browser away closes the agent's tabs at once."),
                )
                .child(format!(
                    "{given} of {total} browser{} {} given to an agent",
                    if total == 1 { "" } else { "s" },
                    if given == 1 { "is" } else { "are" },
                )),
            )
    }

    /// "Delete <name> and its sign-ins?" with Keep, the default, and Delete,
    /// while the person decides: deleting loses every sign-in at once.
    fn confirm_delete(&self, browser: &Browser, cx: &mut Context<Self>) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        if self.browsing.new.is_some() || !self.browsing.deleting.contains_key(&browser.id) {
            return None;
        }
        let keep_id = browser.id.clone();
        let delete_id = browser.id.clone();
        let error = self
            .browsing
            .deleting
            .get(&browser.id)
            .and_then(|err| err.clone());
        Some(
            ui::text(
                div()
                    .flex()
                    .flex_shrink_0()
                    .flex_col()
                    .gap(px(t.space.s4))
                    .px(px(t.space.s20))
                    .py(px(t.space.s6))
                    .bg(c.attention_soft)
                    .border_b(px(t.size.hairline))
                    .border_color(c.line)
                    .text_color(c.text),
                &t.text.status,
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(div().flex_1().min_w_0().child(format!(
                        "Delete {} and its sign-ins? This can't be undone.",
                        browser.name
                    )))
                    .child(
                        ui::button("access-browser-keep-it", "Keep", Button::Secondary)
                            .h(px(t.size.chip + t.space.s4))
                            .on_click(cx.listener(move |pane, _, _, cx| {
                                pane.browsing.deleting.remove(&keep_id);
                                cx.notify();
                            })),
                    )
                    .child(
                        self.busy(
                            "access-browser-delete",
                            ui::button("access-browser-delete-it", "Delete", Button::Danger)
                                .h(px(t.size.chip + t.space.s4))
                                .on_click(cx.listener(move |pane, _, _, cx| {
                                    if pane.sending.is_some() {
                                        return;
                                    }
                                    if let Some(err) = pane.browsing.deleting.get_mut(&delete_id) {
                                        *err = None;
                                    }
                                    pane.browsing.pending_browser_delete = Some(delete_id.clone());
                                    pane.send(
                                        "access-browser-delete".into(),
                                        Change::Browser(BrowserChange::Delete(delete_id.clone())),
                                        cx,
                                    );
                                })),
                        ),
                    ),
            )
            .children(error.map(super::inline_error)),
        )
    }

    /// "<agent> is using it now · since 10:12 · 3 tabs", and Take it back.
    fn holder_band(
        &self,
        detail: &Detail,
        now: &DateTime<FixedOffset>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let holder = detail.holder.as_ref()?;
        let since = model::time(&holder.since, now)
            .map(|at| format!(" · since {}", at.format("%H:%M")))
            .unwrap_or_default();
        let tabs = format!(
            " · {} tab{}",
            holder.tabs,
            if holder.tabs == 1 { "" } else { "s" }
        );
        let who = match &holder.agent {
            Some(agent) => div()
                .flex()
                .gap(px(t.space.s4))
                .child(ui::text(ui::mono(agent.clone()), &t.text.status))
                .child("is using it now"),
            None => div().child("You are using it now"),
        };
        let id = detail.browser.id.clone();
        Some(
            ui::text(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s10))
                    .h(px(t.size.browser_band))
                    .px(px(t.space.s12))
                    .rounded(px(t.radius.card))
                    .bg(c.accent_soft)
                    .border(px(t.size.hairline))
                    .border_color(c.accent)
                    .whitespace_nowrap()
                    .text_color(c.text),
                &t.text.row,
            )
            .child(ui::sending_spinner(SharedString::from(format!(
                "browser-holder-{id}"
            ))))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(who)
                    .child(div().text_color(c.text_2).child(format!("{since}{tabs}"))),
            )
            .child(
                ui::text(div().text_color(c.text_2), &t.text.meta)
                    .child("One agent drives a browser at a time."),
            )
            .when(holder.agent.is_some(), |el| {
                el.child(
                    self.busy(
                        "access-browser-take-back",
                        ui::text_action("access-browser-take-back", "Take it back")
                            .text_color(c.accent_text)
                            .on_click(cx.listener(move |pane, _, _, cx| {
                                pane.send(
                                    "access-browser-take-back".into(),
                                    Change::Browser(BrowserChange::TakeBack(id.clone())),
                                    cx,
                                );
                            })),
                    ),
                )
            }),
        )
    }

    fn who_may_use(
        &self,
        detail: &Detail,
        model: &model::Model,
        now: &DateTime<FixedOffset>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let browser = &detail.browser;
        let mut card = ui::group_card();
        let mut first = true;
        for given in &detail.grants {
            let key = format!("access-browser-grant-{}", given.agent);
            // Backbone names no giver for the owner, nor for an agent since
            // forgotten, which keeps its ID.
            let by = match (&given.given_by, &given.given_by_id) {
                (Some(agent), _) => format!("given by {agent}"),
                (None, None) => "given by you".to_owned(),
                (None, Some(_)) => "given".to_owned(),
            };
            let at = model::time(&given.given_at, now)
                .map(|at| format!(" · {}", at.format("%-d %b")))
                .unwrap_or_default();
            let grant = browser_grant(model.agent(&given.agent), browser);
            let (agent, revoked) = (given.agent.clone(), grant.clone());
            card = card.child(
                line(first)
                    .h(px(t.size.browser_line))
                    .child(ui::agent_mark(&given.agent, t.space.s20))
                    .child(ui::text(
                        ui::mono(given.agent.clone()).text_color(c.text),
                        &t.text.status,
                    ))
                    .child(meta(format!("{by}{at}")))
                    .child(div().flex_1())
                    .child(meta(format!(
                        "used {} time{}",
                        given.uses,
                        if given.uses == 1 { "" } else { "s" }
                    )))
                    .child(self.busy(
                        &key,
                        ui::icon_button(SharedString::from(format!("{key}-remove")), "x").on_click(
                            cx.listener({
                                let key = key.clone();
                                move |pane, _, _, cx| {
                                    pane.send(
                                        key.clone(),
                                        Change::Revoke(agent.clone(), revoked.clone()),
                                        cx,
                                    );
                                }
                            }),
                        ),
                    )),
            );
            first = false;
        }
        for ask in &detail.requests {
            let key = format!("access-decide-{}", ask.id);
            let asked = model::time(&ask.requested_at, now)
                .map(|at| format!("asks · {} ago", model::age(&at, now)))
                .unwrap_or_else(|| "asks".into());
            let id = ask.id;
            let fresh = model.pending_fresh && self.browsing.detail_fresh;
            let verified = fresh
                .then(|| verified_readable_ask(model, &browser.id, ask))
                .flatten();
            let readable = verified.is_some();
            let ask_machine = verified
                .or_else(|| model.pending.iter().find(|r| r.id == ask.id))
                .and_then(|req| {
                    let (id, name) = model::machine(&req.grant)?;
                    let agent_machine = model.agent(&req.agent).and_then(|a| a.machine.as_ref());
                    model::machine_label(id, name, agent_machine)
                })
                .or_else(|| {
                    model::machine_label(
                        Some(browser.machine.as_str()),
                        browser.machine_name.as_deref(),
                        None,
                    )
                });
            let agent_display = if ask.agent.trim().is_empty() {
                "Unknown agent".to_owned()
            } else {
                ask.agent.clone()
            };
            let trailing: AnyElement = if !readable {
                let note = if !fresh
                    && model.pending.iter().any(|r| {
                        r.id == ask.id
                            && r.agent == ask.agent
                            && model::request_actionable(r)
                            && matches!(
                                &r.grant,
                                Grant::Browser { browser: Some(b), .. } if b == &browser.id
                            )
                    }) {
                    "Waiting for a fresh read."
                } else {
                    "This version can't change this."
                };
                meta(note.into()).into_any_element()
            } else {
                self.busy(
                    &key,
                    div()
                        .flex()
                        .gap(px(t.space.s4))
                        .child(
                            ui::text_action(SharedString::from(format!("{key}-refuse")), "Refuse")
                                .on_click(cx.listener(move |pane, _, _, cx| {
                                    pane.decide_with(vec![id], false, String::new(), None, cx);
                                })),
                        )
                        .child(
                            ui::text_action(
                                SharedString::from(format!("{key}-approve")),
                                "Approve",
                            )
                            .text_color(c.accent_text)
                            .on_click(cx.listener(
                                move |pane, _, _, cx| {
                                    pane.decide_with(vec![id], true, String::new(), None, cx);
                                },
                            )),
                        ),
                )
                .into_any_element()
            };
            card = card.child(
                line(first)
                    .h(px(t.size.browser_line))
                    .child(ui::agent_mark(&agent_display, t.space.s20))
                    .child(ui::text(
                        ui::mono(agent_display).text_color(c.text),
                        &t.text.status,
                    ))
                    .children(ask_machine.map(ui::machine_chip))
                    .child(ui::text(div().text_color(c.accent_text), &t.text.meta).child(asked))
                    .child(
                        meta(ask.reason.clone())
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis(),
                    )
                    .child(trailing),
            );
            first = false;
        }
        let given: std::collections::HashSet<&str> =
            detail.grants.iter().map(|g| g.agent.as_str()).collect();
        let has_choices = model
            .overview
            .agents
            .iter()
            .any(|agent| !given.contains(agent.name.as_str()));
        let browser_id = browser.id.clone();
        card = card.child(self.with_menu(
            Menu::BrowserUser,
            add_line(first, "access-browser-give", "Let another agent use it"),
            has_choices,
            |cx| {
                model
                    .overview
                    .agents
                    .iter()
                    .filter(|agent| !given.contains(agent.name.as_str()))
                    .map(|agent| {
                        let grant = browser_grant(None, browser);
                        let name = agent.name.clone();
                        let browser_id = browser_id.clone();
                        ui::menu_item(
                            SharedString::from(format!("access-browser-give-{name}")),
                            None,
                            name.clone(),
                            None,
                        )
                        .font_family(t.font.mono.clone())
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.menu = None;
                            if pane.sending.is_some() {
                                cx.notify();
                                return;
                            }
                            pane.browsing.user_add_error.remove(&browser_id);
                            pane.browsing.pending_browser_user =
                                Some((browser_id.clone(), name.clone()));
                            pane.send(
                                format!("access-browser-user-add-{name}"),
                                Change::Grant(name.clone(), grant.clone()),
                                cx,
                            );
                        }))
                    })
                    .collect()
            },
            cx,
        ));
        if let Some((agent_name, err)) = self.browsing.user_add_error.get(&browser.id) {
            let retry_agent = agent_name.clone();
            let retry_browser = browser.id.clone();
            let dismiss_browser = browser.id.clone();
            let retry_grant = browser_grant(None, browser);
            let retry_key = format!("access-browser-user-add-{retry_agent}");
            let busy_key = retry_key.clone();
            card = card.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(t.space.s8))
                    .px(px(t.space.s12))
                    .py(px(t.space.s8))
                    .border_t(px(t.size.hairline))
                    .border_color(c.line)
                    .child(super::inline_error(format!("{agent_name}: {err}")).flex_1())
                    .child(
                        self.busy(
                            &busy_key,
                            ui::text_action("access-browser-user-add-retry", "Retry")
                                .text_color(c.accent_text)
                                .on_click(cx.listener(move |pane, _, _, cx| {
                                    if pane.sending.is_some() {
                                        return;
                                    }
                                    pane.browsing.user_add_error.remove(&retry_browser);
                                    pane.browsing.pending_browser_user =
                                        Some((retry_browser.clone(), retry_agent.clone()));
                                    pane.send(
                                        retry_key.clone(),
                                        Change::Grant(retry_agent.clone(), retry_grant.clone()),
                                        cx,
                                    );
                                })),
                        ),
                    )
                    .child(
                        ui::text_action("access-browser-user-add-dismiss", "Dismiss").on_click(
                            cx.listener(move |pane, _, _, cx| {
                                pane.browsing.user_add_error.remove(&dismiss_browser);
                                cx.notify();
                            }),
                        ),
                    ),
            );
        }
        let n = detail.grants.len();
        section(
            "WHO MAY USE IT",
            Some(format!("{n} agent{}", if n == 1 { "" } else { "s" })),
            card,
        )
    }

    fn who_may_give(&self, detail: &Detail, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let browser = &detail.browser;
        let mut card = ui::group_card();
        let mut first = true;
        for giver in &detail.givers {
            let key = format!("access-browser-giver-{}", giver.agent);
            // Its ceiling is replaced whole, so without its record or when its
            // ceiling contains a grant this version cannot read, nothing is
            // sent.
            let agent_record = model.agent(&giver.agent);
            let unreadable_ceiling =
                agent_record.is_some_and(|agent| !model::ceiling_readable(&agent.ceiling));
            let ceiling = (model.overview_fresh && !unreadable_ceiling)
                .then(|| agent_record.map(|agent| without(&agent.ceiling, &browser.id)))
                .flatten();
            let agent = giver.agent.clone();
            let trailing: Option<AnyElement> = if unreadable_ceiling {
                Some(meta("This version can't change this.".into()).into_any_element())
            } else if !model.overview_fresh {
                Some(meta("Waiting for a fresh read.".into()).into_any_element())
            } else {
                ceiling.map(|ceiling| {
                    self.busy(
                        &key,
                        ui::icon_button(SharedString::from(format!("{key}-remove")), "x").on_click(
                            cx.listener({
                                let key = key.clone();
                                move |pane, _, _, cx| {
                                    if !pane.model.as_ref().is_some_and(|m| m.overview_fresh) {
                                        return;
                                    }
                                    pane.send(
                                        key.clone(),
                                        Change::Browser(BrowserChange::Ceiling(
                                            agent.clone(),
                                            ceiling.clone(),
                                        )),
                                        cx,
                                    );
                                }
                            }),
                        ),
                    )
                    .into_any_element()
                })
            };
            card = card.child(
                line(first)
                    .h(px(t.size.browser_line))
                    .child(ui::agent_mark(&giver.agent, t.space.s20))
                    .child(ui::text(
                        ui::mono(giver.agent.clone()).text_color(c.text),
                        &t.text.status,
                    ))
                    .child(ui::pill(model::role_label(giver.role)))
                    .child(meta(format!(
                        "to the {} agent{} under it",
                        giver.under,
                        if giver.under == 1 { "" } else { "s" }
                    )))
                    .child(div().flex_1())
                    .children(trailing),
            );
            first = false;
        }
        let givers: std::collections::HashSet<&str> =
            detail.givers.iter().map(|g| g.agent.as_str()).collect();
        let has_choices = model
            .overview
            .agents
            .iter()
            .any(|agent| !givers.contains(agent.name.as_str()));
        let browser_id = browser.id.clone();
        let add_row = add_line(
            first,
            "access-browser-add-giver",
            "Let an agent give it out",
        )
        .when(!model.overview_fresh, |el| {
            el.child(div().flex_1())
                .child(meta("Waiting for a fresh read.".into()))
        });
        card = card.child(self.with_menu(
            Menu::BrowserGiver,
            add_row,
            has_choices,
            |cx| {
                model
                    .overview
                    .agents
                    .iter()
                    .filter(|agent| !givers.contains(agent.name.as_str()))
                    .map(|agent| {
                        let name = agent.name.clone();
                        if !model::ceiling_readable(&agent.ceiling) {
                            return ui::menu_item(
                                SharedString::from(format!("access-browser-may-give-{name}")),
                                None,
                                name,
                                Some("This version can't change this.".to_owned()),
                            )
                            .font_family(t.font.mono.clone())
                            .opacity(c.pane_dim)
                            .cursor_default()
                            .hover(|el| el);
                        }
                        if !model.overview_fresh {
                            return ui::menu_item(
                                SharedString::from(format!("access-browser-may-give-{name}")),
                                None,
                                name,
                                Some("Waiting for a fresh read.".to_owned()),
                            )
                            .font_family(t.font.mono.clone())
                            .opacity(c.pane_dim)
                            .cursor_default()
                            .hover(|el| el);
                        }
                        let mut ceiling = agent.ceiling.clone();
                        ceiling.push(browser_grant(None, browser));
                        let browser_id = browser_id.clone();
                        ui::menu_item(
                            SharedString::from(format!("access-browser-may-give-{name}")),
                            None,
                            name.clone(),
                            agent.role.map(|role| model::role_label(role).to_owned()),
                        )
                        .font_family(t.font.mono.clone())
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.menu = None;
                            if pane.sending.is_some()
                                || !pane.model.as_ref().is_some_and(|m| m.overview_fresh)
                            {
                                cx.notify();
                                return;
                            }
                            pane.browsing.giver_add_error.remove(&browser_id);
                            pane.browsing.pending_browser_giver =
                                Some((browser_id.clone(), name.clone()));
                            pane.send(
                                format!("access-browser-giver-add-{name}"),
                                Change::Browser(BrowserChange::Ceiling(
                                    name.clone(),
                                    ceiling.clone(),
                                )),
                                cx,
                            );
                        }))
                    })
                    .collect()
            },
            cx,
        ));
        if let Some((agent_name, err)) = self.browsing.giver_add_error.get(&browser.id) {
            let retry_ceiling = model
                .overview_fresh
                .then(|| {
                    model
                        .agent(agent_name)
                        .filter(|agent| model::ceiling_readable(&agent.ceiling))
                        .map(|agent| {
                            let mut ceiling = agent.ceiling.clone();
                            ceiling.push(browser_grant(None, browser));
                            ceiling
                        })
                })
                .flatten();
            let retry_agent = agent_name.clone();
            let retry_browser = browser.id.clone();
            let dismiss_browser = browser.id.clone();
            let retry_key = format!("access-browser-giver-add-{retry_agent}");
            let busy_key = retry_key.clone();
            card = card.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(t.space.s8))
                    .px(px(t.space.s12))
                    .py(px(t.space.s8))
                    .border_t(px(t.size.hairline))
                    .border_color(c.line)
                    .child(super::inline_error(format!("{agent_name}: {err}")).flex_1())
                    .children(
                        (!model.overview_fresh).then(|| meta("Waiting for a fresh read.".into())),
                    )
                    .children(retry_ceiling.map(|ceiling| {
                        self.busy(
                            &busy_key,
                            ui::text_action("access-browser-giver-add-retry", "Retry")
                                .text_color(c.accent_text)
                                .on_click(cx.listener(move |pane, _, _, cx| {
                                    if pane.sending.is_some()
                                        || !pane.model.as_ref().is_some_and(|m| m.overview_fresh)
                                    {
                                        return;
                                    }
                                    pane.browsing.giver_add_error.remove(&retry_browser);
                                    pane.browsing.pending_browser_giver =
                                        Some((retry_browser.clone(), retry_agent.clone()));
                                    pane.send(
                                        retry_key.clone(),
                                        Change::Browser(BrowserChange::Ceiling(
                                            retry_agent.clone(),
                                            ceiling.clone(),
                                        )),
                                        cx,
                                    );
                                })),
                        )
                    }))
                    .child(
                        ui::text_action("access-browser-giver-add-dismiss", "Dismiss").on_click(
                            cx.listener(move |pane, _, _, cx| {
                                pane.browsing.giver_add_error.remove(&dismiss_browser);
                                cx.notify();
                            }),
                        ),
                    ),
            );
        }
        section(
            "WHO MAY GIVE IT OUT",
            Some("agents allowed to grant this browser".into()),
            card,
        )
    }

    fn signed_in_to(
        &self,
        detail: &Detail,
        now: &DateTime<FixedOffset>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let browser = &detail.browser;
        let id = browser.id.clone();
        let checked = browser
            .checked_at
            .as_deref()
            .and_then(|at| model::time(at, now))
            .map_or_else(
                || "check the session now".to_owned(),
                |at| format!("session checked {}", at.format("%H:%M")),
            );
        let mut card = ui::group_card();
        let mut first = true;
        for signed in &detail.signed_in_to {
            card = card.child(
                line(first)
                    .pr(px(t.space.s12))
                    .child(ui::icon("check", t.size.icon, c.ok))
                    .child(ui::text(
                        ui::mono(signed.domain.clone()).text_color(c.text),
                        &t.text.status,
                    ))
                    .child(div().flex_1())
                    // A check closes a sign-in window first, so none is
                    // offered while the browser is signing in.
                    .when(first && browser.state != State::SigningIn, |el| {
                        let id = id.clone();
                        el.child(self.busy(
                            "access-browser-check",
                            ui::text_action("access-browser-check", checked.clone()).on_click(
                                cx.listener(move |pane, _, _, cx| {
                                    pane.send(
                                        "access-browser-check".into(),
                                        Change::Browser(BrowserChange::Check(id.clone())),
                                        cx,
                                    );
                                }),
                            ),
                        ))
                    }),
            );
            first = false;
        }
        if first {
            card = card.child(
                line(true)
                    .pr(px(t.space.s12))
                    .child(ui::icon("x", t.size.icon, c.attention_text))
                    .child(
                        div()
                            .text_color(c.text_2)
                            .child("Not signed in to any site"),
                    )
                    .child(div().flex_1())
                    .child(self.busy(
                        "access-browser-check",
                        ui::text_action("access-browser-check", checked).on_click(cx.listener(
                            move |pane, _, _, cx| {
                                pane.send(
                                    "access-browser-check".into(),
                                    Change::Browser(BrowserChange::Check(id.clone())),
                                    cx,
                                );
                            },
                        )),
                    )),
            );
            first = false;
        }
        for note in detail.signed_in_to.iter().filter_map(|s| s.note.clone()) {
            card = card.child(note_line(note));
        }
        let policies = &detail.policies;
        let keep = Policies {
            keep_on_sites: !policies.keep_on_sites,
            ..policies.clone()
        };
        let stop = Policies {
            stop_before_last_button: !policies.stop_before_last_button,
            ..policies.clone()
        };
        let sites = if policies.sites.is_empty() {
            "Limits top-level navigation to this browser's signed-in sites.".to_owned()
        } else {
            format!(
                "Limits top-level navigation to these sites: {}.",
                policies.sites.join(" · ")
            )
        };
        card = card
            .child(self.policy(
                first,
                "access-browser-keep",
                "Keep agents on these sites",
                sites,
                policies.keep_on_sites,
                &browser.id,
                keep,
                cx,
            ))
            .child(self.policy(
                false,
                "access-browser-stop",
                "Stop before the last button",
                "Asks the agent's browser tool to wait for you before posting, sending or paying."
                    .into(),
                policies.stop_before_last_button,
                &browser.id,
                stop,
                cx,
            ));
        section(
            "SIGNED IN TO",
            Some("what an agent holding this browser can act on as you".into()),
            card,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn policy(
        &self,
        first: bool,
        key: &'static str,
        label: &'static str,
        note: String,
        on: bool,
        id: &str,
        changed: Policies,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let id = id.to_owned();
        line(first)
            .h(px(t.size.browser_band))
            .pr(px(t.space.s12))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s2 + 1.0))
                    .child(div().text_color(c.text).child(label))
                    .child(meta(note).overflow_hidden().text_ellipsis()),
            )
            .child(self.busy(
                key,
                ui::switch(key, on).on_click(cx.listener(move |pane, _, _, cx| {
                    pane.send(
                        key.into(),
                        Change::Browser(BrowserChange::Policies(id.clone(), changed.clone())),
                        cx,
                    );
                })),
            ))
    }

    fn recent_use(
        &self,
        detail: &Detail,
        now: &DateTime<FixedOffset>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let mut card = ui::group_card();
        let sessions: Vec<&Session> = detail.recent.iter().chain(&self.browsing.older).collect();
        for (at, session) in sessions.iter().enumerate() {
            card = card.child(
                line(at == 0)
                    .pr(px(t.space.s12))
                    .child(
                        meta(when(&session.started_at, now))
                            .w(px(t.size.browser_when))
                            .flex_shrink_0(),
                    )
                    .child(match &session.agent {
                        Some(agent) => {
                            ui::text(ui::mono(agent.clone()).text_color(c.text), &t.text.status)
                        }
                        None => div().text_color(c.text).child("You"),
                    })
                    .child(
                        meta(used(session, now))
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis(),
                    ),
            );
        }
        if sessions.is_empty() {
            card = card.child(line(true).child(meta("Nobody has used it yet.".into())));
        }
        let more = self.browsing.older_from();
        let id = detail.browser.id.clone();
        section("RECENT USE", None, card).children(more.map(|before| {
            ui::link(div().id("access-browser-older").child("Older use"))
                .on_click(cx.listener(move |pane, _, _, cx| pane.read_older(&id, before, cx)))
        }))
    }

    /// The new browser sheet: name it, sign in, choose who may use it.
    fn new_browser(&self, new: &NewBrowser, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let detail = new
            .id
            .as_deref()
            .and_then(|id| self.browsing.detail.as_ref().filter(|d| d.browser.id == id));
        let (name, opens) = self.new_name(detail, cx);
        let named = new.id.is_some() && !new.renaming;
        // A browser made already is on its reported machine; before creation,
        // look up this installation's machine name from Backbone's records,
        // falling back to its machine ID.
        let machine = |pane: &Self| -> Option<Div> {
            match detail {
                Some(d) => model::machine_label(
                    Some(d.browser.machine.as_str()),
                    d.browser.machine_name.as_deref(),
                    None,
                )
                .map(ui::machine_chip),
                None => {
                    let local_id = pane.connection.identity().installation_id.as_str();
                    model::machine_label(Some(local_id), pane.local_machine_name(model), None)
                        .map(ui::machine_chip)
                }
            }
        };
        let signed: Vec<&str> = detail
            .map(|d| d.signed_in_to.iter().map(|s| s.domain.as_str()).collect())
            .unwrap_or_default();
        let creating = self.sending.as_deref() == Some("access-browser-create");
        let saving = self.sending.as_deref() == Some("access-browser-save");
        let step_name = if named {
            let shown = name.clone();
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .whitespace_nowrap()
                .child(letter_mark(&shown, t.space.s20, true))
                .child(div().text_color(c.text).child(shown))
                .child(meta("opens at".into()))
                .child(ui::text(ui::mono(opens).text_color(c.text_2), &t.text.meta))
                .children(machine(self))
                .child(div().flex_1())
                .child(if saving {
                    ui::text_action("access-browser-rename", "Change")
                        .opacity(c.pane_dim)
                        .cursor_default()
                } else {
                    ui::text_action("access-browser-rename", "Change").on_click(cx.listener(
                        |pane, _, window, cx| {
                            if pane.sending.as_deref() == Some("access-browser-save") {
                                return;
                            }
                            let kept = (
                                pane.name_field.read(cx).value().to_owned(),
                                pane.opens_field.read(cx).value().to_owned(),
                            );
                            if let Some(new) = &mut pane.browsing.new {
                                new.renaming = true;
                                new.before_rename = Some(kept);
                                new.error = None;
                            }
                            let field = pane.name_field.read(cx).focus.clone();
                            pane.enter_field(field, window, cx);
                        },
                    ))
                })
        } else {
            // While it is named, two lines, so the address has the whole
            // width: the name, its machine and Open it, then where it
            // opens.
            let name_line = div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    ui::field_frame(false)
                        .flex_1()
                        .min_w(px(t.size.browser_name))
                        .h(px(t.size.chip + t.space.s4))
                        .child(hinted(&self.name_field, "Name", cx)),
                )
                .children(machine(self))
                .when(new.id.is_none(), |el| {
                    el.child(if creating {
                        ui::busy_button("access-browser-create", "Opening")
                    } else {
                        ui::button("access-browser-create", "Open it", Button::Secondary)
                            .h(px(t.size.chip + t.space.s4))
                            .on_click(cx.listener(|pane, _, window, cx| {
                                pane.leave_field(window, cx);
                                pane.create_browser(cx);
                            }))
                    })
                });
            let address_line = div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(meta("opens at".into()))
                .child(
                    ui::field_frame(false)
                        .flex_1()
                        .h(px(t.size.chip + t.space.s4))
                        .child(hinted(&self.opens_field, "site.com", cx)),
                );
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s8))
                .child(name_line)
                .child(address_line)
        };
        let mut steps = div().flex().flex_col().child(step(
            "browser-setup-create",
            Step::Done.or(new.id.is_none() || new.renaming),
            new.id.is_some(),
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s8))
                .child(
                    div()
                        .text_color(c.text)
                        .font_weight(t.text.row_selected.weight())
                        .child("Name it"),
                )
                .child(step_name),
        ));
        if let Some(browser_id) = new.id.as_deref() {
            let id = browser_id.to_owned();
            let mut signing = div().flex().flex_col().gap(px(t.space.s8)).child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(
                        div()
                            .flex_1()
                            .text_color(c.text)
                            .font_weight(t.text.row_selected.weight())
                            .child("Sign in in the window that opened, then Save browser"),
                    )
                    .child(
                        self.busy(
                            "access-browser-window",
                            ui::button("access-browser-show", "Show the window", Button::Secondary)
                                .h(px(t.size.chip))
                                .on_click(cx.listener(move |pane, _, _, cx| {
                                    if pane.sending.is_some() {
                                        return;
                                    }
                                    let mut draft_id = None;
                                    if let Some(new) = &mut pane.browsing.new {
                                        new.error = None;
                                        draft_id = Some(new.draft_id);
                                    }
                                    pane.browsing.pending_browser_draft = draft_id;
                                    pane.send(
                                        "access-browser-window".into(),
                                        Change::Browser(BrowserChange::Show(id.clone())),
                                        cx,
                                    );
                                })),
                        ),
                    ),
            );
            if !signed.is_empty() {
                signing = signing.child(
                    ui::text(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s8))
                            .text_color(c.text_2),
                        &t.text.status,
                    )
                    .child(ui::icon("check", t.size.icon - 1.0, c.ok))
                    .child("Signed in to")
                    .child(ui::text(
                        ui::mono(signed.join(" · ")).text_color(c.text),
                        &t.text.meta,
                    )),
                );
            }
            signing = signing
                .children(
                    detail
                        .into_iter()
                        .flat_map(|d| d.signed_in_to.iter())
                        .filter_map(|s| s.note.clone())
                        .map(warning_note),
                )
                .child(meta(
                    "Nothing you typed there passed through this app or any agent.".into(),
                ));
            steps = steps.child(step(
                "browser-setup-signin",
                if signed.is_empty() {
                    Step::Now
                } else {
                    Step::Done
                },
                true,
                signing,
            ));
            steps = steps.child(step(
                "browser-setup-finish",
                if signed.is_empty() {
                    Step::Later
                } else {
                    Step::Now
                },
                false,
                self.choose_users(new, browser_id, detail, &name, model, cx),
            ));
        }
        let buttons = div()
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .pt(px(t.space.s2))
            .whitespace_nowrap()
            .when(new.id.is_some(), |el| {
                el.child(if saving {
                    ui::busy_button("access-browser-save", "Saving")
                } else {
                    ui::button("access-browser-save", "Save browser", Button::Primary)
                        .on_click(cx.listener(|pane, _, window, cx| pane.save_new(window, cx)))
                })
            })
            // While the browser is being made there is nothing yet to cancel.
            .child(if creating {
                ui::text_action("access-browser-cancel", "Cancel")
                    .opacity(c.pane_dim)
                    .cursor_default()
            } else {
                ui::text_action("access-browser-cancel", "Cancel")
                    .on_click(cx.listener(|pane, _, window, cx| pane.cancel_new(window, cx)))
            })
            .child(div().flex_1())
            .when(new.id.is_some(), |el| {
                el.child(meta("Cancelling signs out and deletes this Chrome.".into()))
            });
        div().flex_1().min_h_0().flex().items_center().justify_center().p(px(t.space.s16)).child(
            div()
                .id("access-browser-new-sheet")
                .w(px(t.size.browser_sheet))
                .max_h_full()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(t.space.s16))
                .pt(px(t.space.s20 + t.space.s2))
                .px(px(t.space.s24))
                .pb(px(t.space.s20))
                .rounded(px(t.radius.card + t.space.s2))
                .bg(c.panel)
                .border(px(t.size.hairline))
                .border_color(c.line)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s6))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(t.space.s8))
                                .child(
                                    ui::text(div().flex_1().text_color(c.text), &t.text.empty_title)
                                        .child("New browser"),
                                )
                                .child(ui::keycap("esc")),
                        )
                        .child(meta(
                            "A separate Chrome that stays signed in. You sign in once, in its own \
                             window. The agents you choose then use that session."
                                .into(),
                        )),
                )
                .child(steps)
                .children(new.error.clone().map(super::inline_error))
                .child(buttons),
        )
    }

    /// The sheet's last step: the agents offered, a waiting request's line,
    /// and keeping agents on the browser's sites.
    fn choose_users(
        &self,
        new: &NewBrowser,
        browser_id: &str,
        detail: Option<&Detail>,
        name: &str,
        model: &model::Model,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let now = chrono::Local::now().fixed_offset();
        let blocks = ask_blocks(
            Some(new),
            browser_id,
            detail,
            model,
            self.browsing.detail_fresh,
        );
        let saving = self.sending.as_deref() == Some("access-browser-save");
        let mut chips = div().flex().flex_wrap().items_center().gap(px(t.space.s6));
        for agent in new.offered.iter().filter(|agent| {
            new.chosen.contains(agent) || blocks.reason_for(agent) != Some(AskBlock::Unreadable)
        }) {
            let on = new.chosen.contains(agent);
            let name = agent.clone();
            let chip = agent_chip(
                SharedString::from(format!("access-browser-choose-{agent}")),
                agent,
                on,
            );
            chips = chips.child(if saving {
                chip.opacity(c.pane_dim).cursor_default()
            } else {
                chip.on_click(cx.listener(move |pane, _, _, cx| {
                    if pane.sending.as_deref() == Some("access-browser-save") {
                        return;
                    }
                    if let Some(new) = &mut pane.browsing.new {
                        if new.chosen.contains(&name) {
                            new.chosen.retain(|chosen| chosen != &name);
                        } else {
                            new.chosen.push(name.clone());
                        }
                        new.error = None;
                    }
                    cx.notify();
                }))
            });
        }
        let offered: std::collections::HashSet<&str> =
            new.offered.iter().map(String::as_str).collect();
        let has_others = model.overview.agents.iter().any(|agent| {
            !offered.contains(agent.name.as_str())
                && blocks.reason_for(&agent.name) != Some(AskBlock::Unreadable)
        });
        chips = chips.child(
            self.with_menu(
                Menu::BrowserAnother,
                ui::text(
                    div()
                        .id("access-browser-another")
                        .flex()
                        .items_center()
                        .gap(px(t.space.s4 + 1.0))
                        .h(px(t.size.chip + t.space.s4))
                        .pl(px(t.space.s8))
                        .pr(px(t.space.s10))
                        .rounded(px(t.radius.pill))
                        .border(px(t.size.hairline))
                        .border_dashed()
                        .border_color(c.muted)
                        .text_color(c.muted)
                        .cursor_pointer(),
                    &t.text.meta,
                )
                .child(ui::icon("plus", t.size.icon - 2.0, c.muted))
                .child("another agent"),
                has_others && !saving,
                |cx| {
                    model
                        .overview
                        .agents
                        .iter()
                        .filter(|agent| {
                            !offered.contains(agent.name.as_str())
                                && blocks.reason_for(&agent.name) != Some(AskBlock::Unreadable)
                        })
                        .map(|agent| {
                            let name = agent.name.clone();
                            ui::menu_item(
                                SharedString::from(format!("access-browser-another-{name}")),
                                None,
                                name.clone(),
                                None,
                            )
                            .font_family(t.font.mono.clone())
                            .on_click(cx.listener(
                                move |pane, _, _, cx| {
                                    pane.menu = None;
                                    if pane.sending.as_deref() == Some("access-browser-save") {
                                        cx.notify();
                                        return;
                                    }
                                    if let Some(new) = &mut pane.browsing.new {
                                        new.offered.push(name.clone());
                                        new.chosen.push(name.clone());
                                        new.error = None;
                                    }
                                    cx.notify();
                                },
                            ))
                        })
                        .collect()
                },
                cx,
            ),
        );
        let detail_requests: &[Ask] = detail.map(|d| d.requests.as_slice()).unwrap_or(&[]);
        let asked = detail_requests
            .iter()
            .filter(|ask| {
                !blocks.stale
                    && verified_readable_ask(model, browser_id, ask).is_some()
                    && blocks.reason_for(&ask.agent).is_none()
                    && new.chosen.contains(&ask.agent)
            })
            .map(|ask| {
                let ago = model::time(&ask.requested_at, &now)
                    .map(|at| format!(" {} ago", model::age(&at, &now)))
                    .unwrap_or_default();
                ui::text(div().text_color(c.accent_text), &t.text.meta).child(format!(
                    "{} asked for this{ago}. Saving answers its request.",
                    ask.agent
                ))
            });
        let mut raw_notes: Vec<String> = Vec::new();
        if blocks.all_unreadable {
            raw_notes.push("An agent's request can't be changed by this version.".into());
        }
        let note_agents = detail_requests
            .iter()
            .map(|ask| ask.agent.as_str())
            .chain(new.asking_requests.iter().map(|(agent, _)| agent.as_str()))
            .chain(new.chosen.iter().map(String::as_str))
            .chain(
                model
                    .pending
                    .iter()
                    .filter(|r| grant_may_affect_browser(&r.grant, browser_id))
                    .map(|r| r.agent.as_str()),
            );
        for agent in note_agents {
            let Some(reason) = blocks.by_agent.get(agent) else {
                continue;
            };
            let who = if agent.trim().is_empty() {
                "An agent"
            } else {
                agent
            };
            let text = match reason {
                AskBlock::StaleRead => "Waiting for a fresh read before saving.".to_owned(),
                AskBlock::Unreadable => {
                    format!("{who}'s request can't be changed by this version.")
                }
                AskBlock::Decided => format!("{who}'s request was already decided."),
            };
            raw_notes.push(text);
        }
        if blocks.stale
            && (!new.chosen.is_empty()
                || !detail_requests.is_empty()
                || !new.asking_requests.is_empty())
        {
            raw_notes.push("Waiting for a fresh read before saving.".into());
        }
        let blocked_notes = unique(raw_notes).into_iter().map(meta);
        let sites = match detail {
            Some(detail) if !detail.policies.sites.is_empty() => detail.policies.sites.join(" · "),
            Some(detail) => detail.browser.signed_in_to.join(" · "),
            None => String::new(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s10))
            .child(
                div()
                    .text_color(c.text)
                    .font_weight(t.text.row_selected.weight())
                    .child("Choose who may use it"),
            )
            .child(chips)
            .children(asked)
            .children(blocked_notes)
            .child(
                ui::text(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s10))
                        .py(px(t.space.s8))
                        .px(px(t.space.s10))
                        .rounded(px(t.radius.row))
                        .bg(c.field)
                        .border(px(t.size.hairline))
                        .border_color(c.line_strong)
                        .whitespace_nowrap(),
                    &t.text.row,
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s2 + 1.0))
                        .child(
                            div()
                                .text_color(c.text)
                                .child(format!("Keep agents on {name}")),
                        )
                        .when(!sites.is_empty(), |el| {
                            el.child(ui::text(ui::mono(sites).text_color(c.muted), &t.text.key))
                        }),
                )
                .child({
                    let switch = ui::switch("access-browser-new-keep", new.keep_on_sites);
                    if saving {
                        switch.opacity(c.pane_dim).cursor_default()
                    } else {
                        switch.on_click(cx.listener(|pane, _, _, cx| {
                            if pane.sending.as_deref() == Some("access-browser-save") {
                                return;
                            }
                            if let Some(new) = &mut pane.browsing.new {
                                new.keep_on_sites = !new.keep_on_sites;
                                new.error = None;
                            }
                            cx.notify();
                        }))
                    }
                }),
            )
    }
}

/// Why an agent on the new browser sheet cannot be verified for saving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AskBlock {
    StaleRead,
    Unreadable,
    Decided,
}

/// Per-agent block causes on a new browser sheet, plus whether an anonymous
/// unreadable pending request blocks all agents.
struct AskBlocks {
    by_agent: HashMap<String, AskBlock>,
    all_unreadable: bool,
    stale: bool,
}

impl AskBlocks {
    fn reason_for(&self, agent: &str) -> Option<AskBlock> {
        if self.all_unreadable {
            return Some(AskBlock::Unreadable);
        }
        self.by_agent.get(agent).copied()
    }
}

/// Whether `grant` is an unreadable/unnamed grant or names `browser_id`, so an
/// unreadable pending request carrying it may affect this browser.
fn grant_may_affect_browser(grant: &Grant, browser_id: &str) -> bool {
    matches!(grant, Grant::Unknown | Grant::Browser { browser: None, .. })
        || matches!(
            grant,
            Grant::Browser {
                browser: Some(b),
                ..
            } if b == browser_id
        )
}

/// Whether `ask` on `browser_id` matches a fresh, actionable pending request
/// for the same ID, agent, and browser.
fn verified_readable_ask<'a>(
    model: &'a model::Model,
    browser_id: &str,
    ask: &Ask,
) -> Option<&'a Request> {
    if !model.pending_fresh {
        return None;
    }
    model.pending.iter().find(|r| {
        r.id == ask.id
            && r.agent == ask.agent
            && model::request_actionable(r)
            && matches!(&r.grant, Grant::Browser { browser: Some(b), .. } if b == browser_id)
    })
}

/// Compute per-agent block reasons across fresh `model.pending`, `detail.requests`,
/// `new.asking_requests`, and read freshness (`model.pending_fresh` & `detail_fresh`).
fn ask_blocks(
    new: Option<&NewBrowser>,
    browser_id: &str,
    detail: Option<&Detail>,
    model: &model::Model,
    detail_fresh: bool,
) -> AskBlocks {
    let mut by_agent: HashMap<String, AskBlock> = HashMap::new();
    let mut all_unreadable = false;
    let detail_for_browser = detail.filter(|d| d.browser.id == browser_id);
    let has_fresh_detail = detail_fresh && detail_for_browser.is_some();
    let stale = !model.pending_fresh || !has_fresh_detail;
    if model.pending_fresh {
        for request in &model.pending {
            if !model::request_actionable(request)
                && grant_may_affect_browser(&request.grant, browser_id)
            {
                if request.agent.trim().is_empty() {
                    all_unreadable = true;
                } else {
                    by_agent.insert(request.agent.clone(), AskBlock::Unreadable);
                }
            }
        }
        if has_fresh_detail && let Some(detail) = detail_for_browser {
            for ask in &detail.requests {
                if verified_readable_ask(model, browser_id, ask).is_none() {
                    if ask.agent.trim().is_empty() {
                        all_unreadable = true;
                    } else {
                        by_agent.insert(ask.agent.clone(), AskBlock::Unreadable);
                    }
                }
            }
        }
        if let Some(new) = new {
            for (agent, req_id) in &new.asking_requests {
                match model.pending.iter().find(|r| r.id == *req_id) {
                    Some(r)
                        if r.agent == *agent
                            && model::request_actionable(r)
                            && matches!(
                                &r.grant,
                                Grant::Browser {
                                    browser: Some(b),
                                    ..
                                } if b == browser_id
                            ) =>
                    {
                        if has_fresh_detail
                            && let Some(detail) = detail_for_browser
                            && !detail
                                .requests
                                .iter()
                                .any(|ask| ask.id == *req_id && ask.agent == *agent)
                            && !all_unreadable
                        {
                            by_agent.entry(agent.clone()).or_insert(AskBlock::Decided);
                        }
                    }
                    Some(_) => {
                        by_agent
                            .entry(agent.clone())
                            .or_insert(AskBlock::Unreadable);
                    }
                    None => {
                        if !all_unreadable {
                            by_agent.entry(agent.clone()).or_insert(AskBlock::Decided);
                        }
                    }
                }
            }
        }
    }
    if stale {
        for agent in new
            .into_iter()
            .flat_map(|n| {
                n.chosen
                    .iter()
                    .chain(n.asking_requests.iter().map(|(a, _)| a))
            })
            .chain(
                detail_for_browser
                    .into_iter()
                    .flat_map(|d| d.requests.iter().map(|a| &a.agent)),
            )
        {
            by_agent.entry(agent.clone()).or_insert(AskBlock::StaleRead);
        }
    }
    AskBlocks {
        by_agent,
        all_unreadable,
        stale,
    }
}

/// How a state label is coloured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tone {
    Accent,
    Attention,
    Muted,
}

/// A browser's state as its row says it: "in use", "1 agent", "1 asks",
/// "nobody", "signed out".
pub(super) fn state_label(browser: &Browser) -> (String, Tone) {
    let plural = |n: u32, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    match browser.state {
        State::InUse => ("in use".into(), Tone::Accent),
        State::Asked => (format!("{} asks", browser.asks), Tone::Accent),
        State::Given => (plural(browser.agents, "agent"), Tone::Muted),
        State::Nobody => ("nobody".into(), Tone::Muted),
        State::SignedOut => ("signed out".into(), Tone::Attention),
        State::SigningIn => ("signing in".into(), Tone::Muted),
        State::Unknown => (String::new(), Tone::Muted),
    }
}

/// The sites a browser's row names: what it is signed in to, or where it
/// opens before it is.
pub(super) fn sites(browser: &Browser) -> String {
    if browser.signed_in_to.is_empty() {
        host(&browser.opens_at).to_owned()
    } else {
        browser.signed_in_to.join(" · ")
    }
}

pub(super) use crate::agent_browser::watchable;

/// An address without its scheme and trailing slash.
fn host(address: &str) -> &str {
    let address = address
        .strip_prefix("https://")
        .or_else(|| address.strip_prefix("http://"))
        .unwrap_or(address);
    address.strip_suffix('/').unwrap_or(address)
}

/// The browsers by machine, in the order each machine is first met.
pub(super) fn machines(browsers: &[Browser]) -> Vec<(String, Vec<&Browser>)> {
    let mut machines: Vec<(String, Vec<&Browser>)> = Vec::new();
    for browser in browsers {
        match machines
            .iter_mut()
            .find(|(machine, _)| machine == &browser.machine)
        {
            Some((_, list)) => list.push(browser),
            None => machines.push((browser.machine.clone(), vec![browser])),
        }
    }
    machines
}

/// The grant that names `browser`: as the agent's record has it, or made
/// from the browser.
pub(super) fn browser_grant(agent: Option<&Agent>, browser: &Browser) -> Grant {
    agent
        .and_then(|agent| {
            agent
                .grants
                .iter()
                .find(|grant| names(grant, &browser.id))
                .cloned()
        })
        .unwrap_or_else(|| Grant::Browser {
            machine: Some(browser.machine.clone()),
            machine_name: None,
            browser: Some(browser.id.clone()),
        })
}

/// Whether `grant` names the browser `id`.
pub(super) fn names(grant: &Grant, id: &str) -> bool {
    matches!(grant, Grant::Browser { browser: Some(named), .. } if named == id)
}

/// A ceiling without the browser `id`.
pub(super) fn without(ceiling: &[Grant], id: &str) -> Vec<Grant> {
    ceiling
        .iter()
        .filter(|grant| !names(grant, id))
        .cloned()
        .collect()
}

/// A name for a browser asked for by `id`: the ID with its first letter in
/// upper case, which Backbone makes the same ID from.
pub(super) fn name_for(id: &str) -> String {
    let mut chars = id.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The agents a new browser's sheet offers: those that asked for it first,
/// then those already given another browser.
pub(super) fn offered(asking: &[String], agents: &[Agent]) -> Vec<String> {
    let mut offered = unique(asking.to_vec());
    for agent in agents {
        let has_browser = agent.grants.iter().any(|grant| {
            matches!(
                grant,
                Grant::Browser {
                    browser: Some(_),
                    ..
                }
            )
        });
        if has_browser && !offered.contains(&agent.name) {
            offered.push(agent.name.clone());
        }
    }
    offered
}

/// What an agent's row for a browser says, from the browser's newest
/// session: "in use now" or "last used 2 h ago" for the agent's own, "used by
/// <agent>" for another's, "no agent uses it" for a browser given to none.
pub(super) fn row_note(
    newest: Option<&Session>,
    agent: &str,
    browser: &Browser,
    now: &DateTime<FixedOffset>,
) -> String {
    match newest {
        Some(Session {
            agent: Some(other), ..
        }) if other != agent => format!("used by {other}"),
        Some(session) => last_used(session, now),
        None if browser.agents == 0 => "no agent uses it".into(),
        None => String::new(),
    }
}

/// When a browser was last used: "in use now" while its session is open,
/// else "last used 12 min ago", "2 h ago", "yesterday" or its date.
pub(super) fn last_used(session: &Session, now: &DateTime<FixedOffset>) -> String {
    let Some(ended) = session.ended_at.as_deref() else {
        return "in use now".into();
    };
    let Some(ended) = model::time(ended, now) else {
        return "last used".into();
    };
    let minutes = (*now - ended).num_minutes().max(0);
    match (now.date_naive() - ended.date_naive()).num_days() {
        _ if minutes < 60 => format!("last used {minutes} min ago"),
        0 => format!("last used {} h ago", minutes / 60),
        1 => "last used yesterday".into(),
        _ => format!("last used {}", ended.format("%-d %b")),
    }
}

/// `names` with each kept once, in their order: one agent may ask twice.
fn unique(names: Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for name in names {
        if !kept.contains(&name) {
            kept.push(name);
        }
    }
    kept
}

/// When a session began: "today 10:12", "yesterday", or its date.
pub(super) fn when(at: &str, now: &DateTime<FixedOffset>) -> String {
    let Some(at) = model::time(at, now) else {
        return String::new();
    };
    let days = (now.date_naive() - at.date_naive()).num_days();
    match days {
        0 => format!("today {}", at.format("%H:%M")),
        1 => "yesterday".into(),
        _ => at.format("%-d %b").to_string(),
    }
}

/// What a session's row says of it: "still open · 3 tabs", "6 minutes ·
/// drafted 1 post, waited for you", "opened it yourself for 2 minutes".
pub(super) fn used(session: &Session, now: &DateTime<FixedOffset>) -> String {
    let tabs = |n: u32| format!("{n} tab{}", if n == 1 { "" } else { "s" });
    let (Some(started), Some(ended)) = (
        model::time(&session.started_at, now),
        session
            .ended_at
            .as_deref()
            .and_then(|at| model::time(at, now)),
    ) else {
        return format!("still open · {}", tabs(session.tabs));
    };
    let minutes = (ended - started).num_minutes().max(1);
    let length = match minutes {
        1 => "1 minute".to_owned(),
        2..60 => format!("{minutes} minutes"),
        60..120 => "1 hour".to_owned(),
        _ => format!("{} hours", minutes / 60),
    };
    if session.agent.is_none() {
        return format!("opened it yourself for {length}");
    }
    let mut did: Vec<String> = Vec::new();
    if !session.summary.trim().is_empty() {
        did.push(session.summary.trim().to_owned());
    }
    match session.waited {
        0 => {}
        1 => did.push("waited for you".into()),
        n => did.push(format!("waited for you {n} times")),
    }
    if did.is_empty() {
        length
    } else {
        format!("{length} · {}", did.join(", "))
    }
}

/// A step of the new browser sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Done,
    Now,
    Later,
}

impl Step {
    /// This step, or the one under way when `now` holds.
    fn or(self, now: bool) -> Self {
        if now { Self::Now } else { self }
    }
}

/// A step's mark and the line down to the next, beside its content.
fn step(spinner_id: &'static str, state: Step, more: bool, content: Div) -> Div {
    let (t, c) = (tokens(), colors());
    let mark: AnyElement = match state {
        Step::Done => ui::icon("circle-check", t.size.icon, c.ok).into_any_element(),
        Step::Now => ui::sending_spinner(spinner_id).into_any_element(),
        Step::Later => ui::icon("circle", t.size.icon, c.muted).into_any_element(),
    };
    div()
        .flex()
        .gap(px(t.space.s12))
        .child(
            div()
                .w(px(t.size.icon))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_center()
                .child(mark)
                .when(more, |el| {
                    el.child(
                        div()
                            .w(px(t.size.hairline))
                            .flex_1()
                            .mt(px(t.space.s4))
                            .bg(c.line_strong),
                    )
                }),
        )
        .child(
            content
                .flex_1()
                .min_w_0()
                .when(more, |el| el.pb(px(t.space.s16))),
        )
}

/// A browser's mark: the first letter of its name on a tile, filled when
/// chosen.
pub(super) fn letter_mark(name: &str, size: f32, filled: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let letter = name
        .trim()
        .chars()
        .next()
        .map_or_else(|| "?".to_owned(), |ch| ch.to_uppercase().collect());
    ui::text(
        div()
            .flex_shrink_0()
            .size(px(size))
            .rounded(px(size * 0.28))
            .flex()
            .items_center()
            .justify_center()
            .when(filled, |el| el.bg(c.line_strong).text_color(c.text))
            .when(!filled, |el| {
                el.bg(c.selected)
                    .border(px(t.size.hairline))
                    .border_color(c.line_strong)
                    .text_color(c.text_2)
            }),
        if size < t.size.browser_mark {
            &t.text.meta
        } else {
            &t.text.row
        },
    )
    .font_weight(t.text.label.weight())
    .child(letter)
}

/// A chip that chooses an agent, ticked while it is chosen.
fn agent_chip(id: SharedString, agent: &str, on: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.chip + t.space.s4))
            .px(px(t.space.s10))
            .rounded(px(t.radius.pill))
            .border(px(t.size.hairline))
            .font_family(t.font.mono.clone())
            .cursor_pointer(),
        &t.text.meta,
    )
    .when(on, |el| {
        el.pl(px(t.space.s8))
            .bg(c.accent_soft)
            .border_color(c.accent)
            .text_color(c.text)
            .child(ui::icon("check", t.size.icon - 2.0, c.accent_text))
    })
    .when(!on, |el| {
        el.border_color(c.line_strong).text_color(c.text_2)
    })
    .child(agent.to_owned())
}

/// A card's last line, which opens a menu of agents.
fn add_line(first: bool, id: &'static str, label: &'static str) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.group_row))
            .px(px(t.space.s12))
            .when(!first, |el| {
                el.border_t(px(t.size.hairline)).border_color(c.line)
            })
            .text_color(c.muted)
            .cursor_pointer()
            .hover(|el| el.bg(colors().hover)),
        &t.text.row,
    )
    .child(
        div()
            .w(px(t.space.s20))
            .flex()
            .justify_center()
            .child(ui::icon("plus", t.size.icon, c.muted)),
    )
    .child(label)
}

/// A note Backbone gives for a sign-in, on a card.
fn note_line(note: String) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .flex_shrink_0()
            .items_start()
            .gap(px(t.space.s8))
            .px(px(t.space.s12))
            .py(px(t.space.s8))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.text_2),
        &t.text.meta,
    )
    .child(ui::icon("info", t.size.icon - 1.0, c.muted).mt(px(t.space.s2)))
    .child(div().flex_1().min_w_0().child(note))
}

/// A note Backbone gives for a sign-in, in the new browser sheet.
fn warning_note(note: String) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .items_start()
            .gap(px(t.space.s8))
            .py(px(t.space.s8))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .bg(c.accent_soft)
            .text_color(c.text),
        &t.text.meta,
    )
    .child(ui::icon("triangle-alert", t.size.icon - 1.0, c.accent_text).mt(px(t.space.s2)))
    .child(div().flex_1().min_w_0().child(note))
}

fn meta(text: String) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(div().text_color(c.muted), &t.text.meta).child(text)
}
