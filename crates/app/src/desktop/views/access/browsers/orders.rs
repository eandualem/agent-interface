//! How the pane sends the person's orders to the browsers, their sign-ins and
//! the agents' site requests: what waits for one under way, where the pane
//! says what one came to, and what an answer changes in it.

use super::*;
use crate::desktop::{
    browser_orders::{Order, Settled, not_known, replaced},
    views::selection,
};
use agent_interface_roster::profiles::access::Failure;
use gpui::App;

/// What an order pressed in this pane settles in it.
#[derive(Clone, Copy, Debug)]
pub(in crate::desktop::views::access) struct Pressed {
    /// The draft it was sent from: the new browser sheet's or, for a site
    /// added, that of its line.
    pub(super) draft: Option<u64>,
    /// [`Browsing::opened`] at the press.
    opened: u64,
}

impl Pane {
    /// The machine, by ID, that carries out an order about `about`: the key
    /// of the orders under way, as Core gives the browsers of one machine one
    /// order at a time, and those of two machines theirs side by side. A
    /// Decline alone goes by its request, as Core makes it without the machine.
    fn machine_of(&self, about: &About) -> String {
        let model = self.model.as_ref();
        let machine = match about {
            About::Browser(id) if id != THIS_MACHINE => {
                let listed = model.into_iter().flat_map(|m| &m.browsers.items);
                let shown = self.browsing.detail.iter().map(|d| &d.browser);
                let mut known = listed.chain(shown);
                known.find(|b| &b.id == id).map(|b| &b.machine)
            }
            About::Request(id) => {
                let mut asked = model.into_iter().flat_map(|m| m.requests.iter().flatten());
                asked.find(|r| &r.id == id).map(|r| &r.machine)
            }
            About::Browser(_) | About::New => Some(&self.connection.identity().installation_id),
        };
        machine.cloned().unwrap_or_default()
    }

    /// Whether an order about `about` would be sent now, other than a Decline.
    pub(super) fn is_free(&self, about: &About, cx: &App) -> bool {
        let orders = self.orders.read(cx);
        !orders.is_ordered(about) && orders.on(&self.machine_of(about)).is_none()
    }

    /// Whether an order to the browser `id` would be sent now.
    pub(super) fn browser_free(&self, id: &str, cx: &App) -> bool {
        self.is_free(&About::Browser(id.to_owned()), cx)
    }

    /// The listed browser that `change` changes, once it is known: that of a
    /// request once it shows the sign-in for it, and this machine's default
    /// once it is made.
    fn browser_of(&self, change: &BrowserChange) -> Option<&Browser> {
        let mut items = self.model.as_ref()?.browsers.items.iter();
        match (change.browser(), change.about()) {
            (Some(THIS_MACHINE), _) => {
                items.find(|b| b.is_default && self.on_this_machine(Some(&b.machine)))
            }
            (Some(id), _) => items.find(|b| b.id == id),
            (None, About::Request(id)) => {
                let detail = self.browsing.detail.as_ref()?;
                let request = detail.sign_in.as_ref()?.request_id.as_ref();
                items.find(|b| request == Some(&id) && b.id == detail.browser.id)
            }
            (None, _) => None,
        }
    }

    /// What others wait for while `change` is under way: the name of its
    /// browser or, before that is known, the site signed in to.
    fn name_of(&self, change: &BrowserChange) -> String {
        match (self.browser_of(change), change) {
            (Some(browser), _) => browser.name.clone(),
            (None, BrowserChange::Create(create)) => create.name.clone(),
            (None, BrowserChange::AddSite(_, SignInTo::Site { url, .. })) => {
                host(url).split('/').next().unwrap_or_default().to_owned()
            }
            (None, BrowserChange::SignIn(id)) => {
                let mut asked = self.model.iter().flat_map(|m| m.requests.iter().flatten());
                asked
                    .find(|r| &r.id == id)
                    .map(|r| r.host.clone())
                    .unwrap_or_default()
            }
            (None, _) => String::new(),
        }
    }

    /// The order under way on the machine of `about`, and whether it is one
    /// about `about` itself.
    fn order_at<'a>(&self, about: &About, cx: &'a App) -> Option<(&'a Order, bool)> {
        let order = self.orders.read(cx).on(&self.machine_of(about))?;
        let browser = self.browser_of(&order.change);
        let its_own = order.change.about() == *about
            || matches!(about, About::Browser(id) if browser.is_some_and(|b| &b.id == id));
        Some((order, its_own))
    }

    /// Says where the controls of `about` rest what they wait for, unless
    /// that is its own order, which says so itself.
    pub(super) fn waits(&self, about: &About, cx: &App) -> Option<Div> {
        let words = match self.order_at(about, cx)? {
            (_, true) => return None,
            (order, false) => order.waited_for(),
        };
        let selector = format!("access-waits-{}-{words}", about.id());
        Some(
            meta(words)
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .debug_selector(move || selector),
        )
    }

    /// What the card of the browser `id`, or of [`THIS_MACHINE`]'s before it
    /// is made, says of its own order, wherever that was pressed; none for one
    /// that a button in the card's head says.
    pub(super) fn carries_out(&self, id: &str, cx: &App) -> Option<Div> {
        let (order, true) = self.order_at(&About::Browser(id.to_owned()), cx)? else {
            return None;
        };
        let words = match order.change {
            BrowserChange::Delete(_) => "Removing…",
            BrowserChange::Save(..) | BrowserChange::Policies(..) | BrowserChange::Site(..) => {
                "Saving…"
            }
            BrowserChange::Check(_) => "Checking…",
            BrowserChange::SignIn(_) | BrowserChange::AddSite(..) => "Opening…",
            BrowserChange::Complete(..) | BrowserChange::CancelSignIn(_) => "Closing…",
            BrowserChange::Create(_)
            | BrowserChange::Show(_)
            | BrowserChange::TakeBack(..)
            | BrowserChange::Decline(_) => return None,
        };
        let selector = format!("access-browser-under-way-{id}");
        Some(meta(words.into()).debug_selector(move || selector))
    }

    /// What the last order about `about` came to, if it was refused or not
    /// confirmed, until the next one.
    pub(super) fn refused_line(&self, about: &About, cx: &Context<Self>) -> Option<Div> {
        let words = self.orders.read(cx).said(about)?;
        let selector = format!("access-refused-{}", about.id());
        Some(
            super::super::inline_error(selection::text(self, words, cx))
                .debug_selector(move || selector),
        )
    }

    /// Whether an order that `is` the one asked about, pressed in this pane,
    /// is under way.
    pub(super) fn pressed_here(&self, is: impl Fn(&BrowserChange) -> bool, cx: &App) -> bool {
        let mut orders = self.orders.read(cx).under_way();
        orders.any(|order| self.browsing.pressed.contains_key(&order.number) && is(&order.change))
    }

    /// Whether the new browser sheet's browser is being saved.
    pub(super) fn is_saving(&self, cx: &App) -> bool {
        self.pressed_here(|change| matches!(change, BrowserChange::Save(..)), cx)
    }

    /// Whether the sheet's browser is being made, saved or discarded.
    pub(super) fn browser_sheet_in_flight(&self, cx: &App) -> bool {
        self.orders.read(cx).under_way().any(|order| {
            let pressed = self.browsing.pressed.get(&order.number);
            pressed.is_some_and(|pressed| match order.change {
                BrowserChange::Create(_) | BrowserChange::Save(..) => true,
                BrowserChange::Delete(_) => pressed.draft.is_some(),
                _ => false,
            })
        })
    }

    /// Send `change` to Core, from the `draft` it was made in, if any, unless
    /// another about the same is under way or its machine is carrying one out;
    /// then show what Core returned and read again.
    pub(in crate::desktop::views::access) fn order(
        &mut self,
        change: BrowserChange,
        draft: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let machine = match change.browser() {
            Some(id) => self.machine_of(&About::Browser(id.to_owned())),
            None => self.machine_of(&change.about()),
        };
        let name = self.name_of(&change);
        let connection = self.connection.clone();
        let number = self.orders.update(cx, |orders, cx| {
            orders.order(connection, machine, name, change, cx)
        });
        let Some(number) = number else { return };
        self.cancelled_choices.clear();
        // A Watch being read would close Access over the change, and its
        // answer may be of what the change ends.
        self.browsing.watch_asked += 1;
        self.menu = None;
        let opened = self.browsing.opened;
        self.browsing
            .pressed
            .insert(number, Pressed { draft, opened });
        cx.notify();
    }

    /// Show what Core answered to an order, pressed here or in another view,
    /// and read again.
    pub(in crate::desktop::views::access) fn settled(
        &mut self,
        settled: &Settled,
        cx: &mut Context<Self>,
    ) {
        // Every change settled, made or not, outdates reads started before
        // it. The orders outdate the shared list, with or without a pane.
        self.settled_here();
        let pressed = self.browsing.pressed.remove(&settled.number);
        match &settled.result {
            Ok(detail) => {
                self.carried_out(&settled.change, pressed, cx);
                if let Some(detail) = detail {
                    let detail = (**detail).clone();
                    self.browsed(&settled.change, settled.asked, pressed, detail, cx);
                }
            }
            Err(failure) => self.refused(settled, failure, pressed, cx),
        }
        self.see(cx);
        self.poll_browsers(cx);
        if self.visible.get() {
            cx.notify();
        }
    }

    /// Whether an order `pressed` here was sent from the new browser sheet
    /// that is still open.
    fn is_of_sheet(&self, change: &BrowserChange, pressed: Option<Pressed>) -> bool {
        let draft = pressed.and_then(|pressed| pressed.draft);
        !matches!(change, BrowserChange::AddSite(..))
            && draft.is_some()
            && self.browsing.new.as_ref().map(|new| new.draft_id) == draft
    }

    /// Settle `change`, which Core carried out.
    fn carried_out(
        &mut self,
        change: &BrowserChange,
        pressed: Option<Pressed>,
        cx: &mut Context<Self>,
    ) {
        match change {
            BrowserChange::Delete(id) => {
                let sheet = self.is_of_sheet(change, pressed);
                self.deleted(id, sheet, cx);
            }
            BrowserChange::Decline(id) => self.request_ended(id),
            BrowserChange::Complete(sign_in, _) | BrowserChange::CancelSignIn(sign_in) => {
                self.browsing.done.remove(&sign_in.id);
                self.sign_in_ended(&sign_in.id);
                if let Some(request) = &sign_in.request_id {
                    self.request_ended(request);
                }
            }
            _ => {}
        }
    }

    /// Leave out the request `id`, ended as Core confirmed, even if the next
    /// read of the requests fails.
    fn request_ended(&mut self, id: &str) {
        if let Some(requests) = self.model.as_mut().and_then(|m| m.requests.as_mut()) {
            requests.retain(|r| r.id != id);
        }
    }

    /// Show the sign-in `id` as ended, as Core confirmed, even if the next
    /// read fails.
    fn sign_in_ended(&mut self, id: &str) {
        let Some(detail) = &mut self.browsing.detail else {
            return;
        };
        if detail.sign_in.as_ref().is_none_or(|s| s.id != id) {
            return;
        }
        detail.sign_in = None;
        // Its state after the sign-in is unknown until the next read; left as
        // signing in, a saved browser would read as unsaved, whose Discard
        // deletes it.
        detail.browser.state = State::Unknown;
        if let Some(model) = self.model.as_mut() {
            for browser in &mut model.browsers.items {
                if browser.id == detail.browser.id && browser.state == State::SigningIn {
                    browser.state = State::Unknown;
                }
            }
        }
    }

    /// Take what Core refused: what changed elsewhere since is shown as it is
    /// now, or waits for a read. Why is said in the form it was sent from while
    /// that is drawn here; else where it stands already: at the browser, on its
    /// card or in the new browser's sheet, or at the request it is about.
    fn refused(
        &mut self,
        settled: &Settled,
        failure: &Failure,
        pressed: Option<Pressed>,
        cx: &mut Context<Self>,
    ) {
        let (number, change) = (settled.number, &settled.change);
        match (change, failure) {
            (BrowserChange::Policies(id, ..), Failure::StalePolicies(now)) => {
                self.browsing.policies_now(id, now.as_deref());
            }
            // None of its sites is changed again before the read that follows
            // shows them as they are.
            (BrowserChange::Site(id, ..), Failure::StaleSites) => self.browsing.forget_detail(id),
            // The agents replaced are chosen anew, from a list that has them.
            (_, Failure::Refused(refused))
                if replaced(refused) || refused.code == "registration_missing" =>
            {
                let sheet = self.is_of_sheet(change, pressed);
                let browsing = &mut self.browsing;
                let choice = match change {
                    BrowserChange::Save(_, save) if sheet => {
                        let new = browsing.new.as_mut();
                        new.map(|new| (&mut new.chosen, &save.registrations))
                    }
                    BrowserChange::Complete(sign_in, complete) => {
                        let done = browsing.done.get_mut(&sign_in.id);
                        done.map(|done| (&mut done.agents, &complete.registrations))
                    }
                    _ => None,
                };
                if let Some((chosen, sent)) = choice {
                    let model = self.model.as_ref();
                    // Another window can have chosen the one listed since.
                    let anew = |agent: &String| {
                        let now = model.and_then(|model| model.agent(agent));
                        now.is_some_and(|now| now.registration_id.as_ref() != sent.get(agent))
                    };
                    chosen.retain(|agent| !refused.agents.contains(agent) || anew(agent));
                }
                self.request_listing();
            }
            _ => {}
        }
        // A first site's browser can be listed before its refusal comes, and
        // the card it was sent from is gone then.
        if let Some(model) = &self.model {
            let items = &model.browsers.items;
            self.orders
                .update(cx, |orders, cx| orders.listed(items, false, cx));
        }
        let Some(pressed) = pressed else { return };
        let about = match self.browser_of(change) {
            Some(made) if matches!(change, BrowserChange::AddSite(..)) => {
                About::Browser(made.id.clone())
            }
            _ => change.about(),
        };
        let sheet = self.is_of_sheet(change, Some(pressed));
        let card = match (change, &self.browsing.adding_site) {
            (BrowserChange::AddSite(..), adding) => adding.as_ref().map(|(id, _)| id.as_str()),
            _ => change.browser(),
        };
        let open = self.visible.get()
            && self.shown == Shown::Browsers
            && card.is_some_and(|id| self.browsing.is_open(id));
        let browsing = &mut self.browsing;
        let form = match change {
            // Nowhere else would say it: the browser is not made yet.
            BrowserChange::Create(_) if sheet => browsing.new.as_mut().map(|new| &mut new.error),
            // Not a first site's, whose words go to its browser's card once
            // that is made; until then they stand above the line. Nor words
            // that the sign-in may have begun: the line isn't drawn while one
            // is under way.
            BrowserChange::AddSite(..)
                if open && !not_known(failure) && pressed.draft == Some(browsing.site_draft) =>
            {
                browsing.adding_site.as_mut().map(|(_, error)| error)
            }
            BrowserChange::Complete(sign_in, _) if open => {
                let done = browsing.done.get_mut(&sign_in.id);
                done.map(|done| &mut done.error)
            }
            BrowserChange::Delete(id) if open => browsing.deleting.get_mut(id),
            _ => None,
        };
        if let Some(form) = form
            && let Some(words) = self
                .orders
                .update(cx, |orders, cx| orders.take(&about, number, cx))
        {
            *form = Some(words);
        }
    }

    /// What is said on the cards in sight, and in the new browser's sheet, has
    /// been seen. No card is in sight before the browsers were read.
    pub(in crate::desktop::views::access) fn see(&self, cx: &mut Context<Self>) {
        if !self.visible.get() || self.shown != Shown::Browsers {
            return;
        }
        let sheet = self.browsing.new.iter();
        let mut seen: Vec<&str> = sheet.filter_map(|new| new.id.as_deref()).collect();
        if let Some(model) = self.model.as_ref().filter(|model| model.browsers_read) {
            seen.extend(self.listed_cards(model).map(|b| b.id.as_str()));
            seen.extend(self.offers_first_site(model).then_some(THIS_MACHINE));
        }
        self.orders.update(cx, |orders, cx| orders.see(&seen, cx));
    }

    /// Tell the orders what Core lists now, if it could be read: the browsers,
    /// in `whole` or in part, and the requests.
    pub(in crate::desktop::views::access) fn listed_now(
        &self,
        whole: Option<bool>,
        requests: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = &self.model else { return };
        self.orders.update(cx, |orders, cx| {
            if let Some(whole) = whole {
                orders.listed(&model.browsers.items, whole, cx);
            }
            if let Some(open) = model.requests.as_ref().filter(|_| requests) {
                let open: Vec<&str> = open.iter().map(|r| r.id.as_str()).collect();
                orders.requested(&open, cx);
            }
        });
    }

    /// Show the browser Core returned for `change`.
    pub(in crate::desktop::views::access) fn browsed(
        &mut self,
        change: &BrowserChange,
        asked: u64,
        pressed: Option<Pressed>,
        mut detail: Detail,
        cx: &mut Context<Self>,
    ) {
        let id = detail.browser.id.clone();
        // An agent replaced since the order was sent has none of what the
        // reply says of its name: who may use the browser is read again.
        let doubted = self
            .model
            .as_ref()
            .is_none_or(|model| model.doubts(&detail, asked));
        // Only a read gives the DevTools endpoint, so a change's reply keeps
        // the one read before it, unless it names a holder and that is not the
        // hold it was read in: an endpoint is its hold's alone. Saving closes
        // the sign-in window's Chrome.
        if detail.devtools.is_none()
            && !matches!(change, BrowserChange::Save(..))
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
            if doubted {
                model.sites.remove(&id);
            } else if model::site_by_site(&detail.browser) {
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
        // What was pressed elsewhere opens and closes nothing here.
        let sheet = self.is_of_sheet(change, pressed);
        if let Some(pressed) = pressed {
            let adding = matches!(change, BrowserChange::AddSite(..));
            if adding && pressed.draft == Some(self.browsing.site_draft) {
                self.browsing.adding_site = None;
                self.site_field.update(cx, |field, cx| field.clear(cx));
            }
            // A sign-in begun shows its card in its browser's, opened, unless
            // the person opened another meanwhile.
            if (adding || matches!(change, BrowserChange::SignIn(_)))
                && self.browsing.new.is_none()
                && pressed.opened == self.browsing.opened
            {
                self.browsing.choose(Some(id.clone()));
                self.browsing.closed = false;
            }
        }
        if sheet {
            match (change, &mut self.browsing.new) {
                (BrowserChange::Create(_), Some(new)) => {
                    new.id = Some(id.clone());
                    new.renaming = false;
                    new.error = None;
                    self.browsing.choose(Some(id.clone()));
                }
                (BrowserChange::Show(_), Some(new)) => {
                    new.error = None;
                }
                (BrowserChange::Save(..), Some(_)) => {
                    self.browsing.new = None;
                    self.name_field.update(cx, |field, cx| field.clear(cx));
                    self.opens_field.update(cx, |field, cx| field.clear(cx));
                    self.browsing.choose(Some(id.clone()));
                    // The saved browser's card opens, even one closed before.
                    self.browsing.closed = false;
                }
                _ => {}
            }
        }
        if doubted {
            self.browsing.forget_detail(&id);
        } else {
            self.browsing.read(Some(detail));
        }
    }

    /// Leave out the browser `id`, which was deleted, with the new browser
    /// `sheet` if it was discarded there.
    fn deleted(&mut self, id: &str, sheet: bool, cx: &mut Context<Self>) {
        if let Some(model) = self.model.as_mut() {
            model.remove_browser(id);
        }
        self.browsers_changed += 1;
        self.browsing.deleting.remove(id);
        self.browsing.user_add_error.remove(id);
        self.browsing.giver_add_error.remove(id);
        if sheet {
            self.browsing.new = None;
            self.name_field.update(cx, |field, cx| field.clear(cx));
            self.opens_field.update(cx, |field, cx| field.clear(cx));
        }
        if self.browsing.chosen.as_deref() == Some(id) {
            self.browsing.choose(None);
        }
        self.keep_browser();
    }
}
