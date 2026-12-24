//! The person's orders to the named browsers, their sign-ins and the agents'
//! site requests: what waits for one under way, how each is sent to Core, and
//! what its answer settles.

use super::super::refusal;
use super::*;
use crate::desktop::views::selection;
use agent_interface_roster::profiles::{Connection, Error, access::Failure};

/// What the person reads of an order that may have been carried out: Core
/// gave no answer in time, or could not tell. Still true once a read shows
/// how it went.
const NOT_KNOWN: &str = "Agent Interface Core did not say in time whether this was done. \
                         Check what the browser shows here before you try again.";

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
    /// Open its machine's signed-in browser for the owner to sign in for an
    /// agent's request, by the request's ID.
    SignIn(String),
    /// Open the browser, or [`THIS_MACHINE`]'s default before it is made, for
    /// the owner to sign in to a site.
    AddSite(String, SignInTo),
    /// Done: approve the sign-in's site.
    Complete(SignIn, Complete),
    CancelSignIn(SignIn),
    /// Who may use one of its sites, as a change to the sites' revision.
    Site(String, Site, Option<u64>),
    /// Decline an agent's site request, by its ID.
    Decline(String),
}

/// What an order is about, where the person reads why it was refused.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::desktop::views::access) enum About {
    /// A browser, by its ID, or [`THIS_MACHINE`]'s default before it is made.
    Browser(String),
    /// An agent's site request, by its ID.
    Request(String),
    /// The browser of the new browser sheet before it is made.
    New,
}

impl About {
    /// The ID it goes by in selectors.
    fn id(&self) -> &str {
        match self {
            Self::Browser(id) | Self::Request(id) => id,
            Self::New => "new",
        }
    }
}

impl BrowserChange {
    fn about(&self) -> About {
        match self {
            Self::Create(_) => About::New,
            Self::SignIn(id) | Self::Decline(id) => About::Request(id.clone()),
            Self::Complete(sign_in, _) | Self::CancelSignIn(sign_in) => {
                About::Browser(sign_in.browser.clone())
            }
            Self::Show(id)
            | Self::Save(id, _)
            | Self::Check(id)
            | Self::Policies(id, ..)
            | Self::TakeBack(id, _)
            | Self::Delete(id)
            | Self::AddSite(id, _)
            | Self::Site(id, ..) => About::Browser(id.clone()),
        }
    }
}

/// An order Core has not answered yet, with what its answer settles.
pub(in crate::desktop::views::access) struct Order {
    pub change: BrowserChange,
    /// The draft it was sent from: the new browser sheet's or, for a site
    /// added, that of its line.
    pub draft: Option<u64>,
    /// [`Browsing::opened`] at the press.
    pub opened: u64,
}

/// What Core returned for a change to a browser.
enum Answer {
    /// A browser as Core returned it.
    Browser(Box<Detail>),
    /// A change whose reply carries nothing: what it changed is read again.
    Settled,
    /// The hold is over, but its machine has not confirmed that the holder's
    /// Chrome stopped.
    Unconfirmed,
}

/// Ask Core for `change`. Runs on an I/O worker.
fn send(connection: &Connection, change: BrowserChange) -> Result<Answer, Failure> {
    let browser = |detail: Detail| Answer::Browser(Box::new(detail));
    match change {
        BrowserChange::Create(create) => connection.create_browser(&create).map(browser),
        BrowserChange::Show(id) => connection.show_browser(&id).map(browser),
        BrowserChange::Save(id, save) => connection.save_browser(&id, &save).map(browser),
        BrowserChange::Check(id) => connection.check_browser(&id).map(browser),
        BrowserChange::Policies(id, policies, revision) => connection
            .set_browser_policies(&id, &policies, revision)
            .map(browser),
        BrowserChange::TakeBack(id, since) => {
            let confirmed = connection.take_back_browser(&id, &since)?;
            Ok(if confirmed {
                Answer::Settled
            } else {
                Answer::Unconfirmed
            })
        }
        BrowserChange::Delete(id) => connection.delete_browser(&id).map(|()| Answer::Settled),
        BrowserChange::SignIn(request_id) => connection
            .sign_in_browser(&SignInTo::Request { request_id })
            .map(browser),
        BrowserChange::AddSite(_, to) => connection.sign_in_browser(&to).map(browser),
        BrowserChange::Complete(sign_in, complete) => connection
            .complete_sign_in(&sign_in.id, &complete)
            .map(browser),
        BrowserChange::CancelSignIn(sign_in) => connection
            .cancel_sign_in(&sign_in.id)
            .map(|()| Answer::Settled),
        BrowserChange::Site(id, site, revision) => connection
            .set_browser_site(&id, &site, revision)
            .map(browser),
        BrowserChange::Decline(id) => connection
            .decline_browser_request(&id)
            .map(|()| Answer::Settled),
    }
}

impl Browsing {
    /// Whether a change that `is` the one asked about is under way.
    pub(super) fn ordered(&self, is: impl Fn(&BrowserChange) -> bool) -> bool {
        self.orders.values().any(|order| is(&order.change))
    }

    /// Whether an order about `about` itself is under way.
    pub(super) fn is_ordered(&self, about: &About) -> bool {
        self.ordered(|change| change.about() == *about)
    }

    /// Whether the new browser sheet is still the one `order` was sent from.
    fn is_sheet_of(&self, order: &Order) -> bool {
        !matches!(order.change, BrowserChange::AddSite(..))
            && order.draft.is_some()
            && self.new.as_ref().map(|new| new.draft_id) == order.draft
    }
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
    pub(super) fn is_free(&self, about: &About) -> bool {
        !self.browsing.is_ordered(about)
            && !self.browsing.orders.contains_key(&self.machine_of(about))
    }

    /// Whether an order to the browser `id` would be sent now.
    pub(super) fn browser_free(&self, id: &str) -> bool {
        self.is_free(&About::Browser(id.to_owned()))
    }

    /// The listed browser that `order` is about, once it is known: that of a
    /// request once it shows the sign-in for it, and this machine's default
    /// once it is made.
    fn browser_of(&self, order: &Order) -> Option<&Browser> {
        let mut items = self.model.as_ref()?.browsers.items.iter();
        match order.change.about() {
            About::Browser(id) if id == THIS_MACHINE => {
                items.find(|b| b.is_default && self.on_this_machine(Some(&b.machine)))
            }
            About::Browser(id) => items.find(|b| b.id == id),
            About::Request(id) => {
                let detail = self.browsing.detail.as_ref()?;
                let request = detail.sign_in.as_ref()?.request_id.as_ref();
                items.find(|b| request == Some(&id) && b.id == detail.browser.id)
            }
            About::New => None,
        }
    }

    /// The words where the controls of `about` rest for another browser on
    /// its machine: its name or, before that is known, the site signed in to.
    fn waits_for(&self, about: &About) -> Option<String> {
        let order = self.browsing.orders.get(&self.machine_of(about))?;
        let browser = self.browser_of(order);
        let its_own = order.change.about() == *about
            || matches!(about, About::Browser(id) if browser.is_some_and(|b| &b.id == id));
        if its_own {
            return None;
        }
        let name = match (browser, &order.change) {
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
        };
        Some(if name.is_empty() {
            "Waits for another browser".to_owned()
        } else {
            format!("Waits for {name}")
        })
    }

    /// Says where the controls of `about` rest what they wait for, unless
    /// that is its own order, which says so itself.
    pub(super) fn waits(&self, about: &About) -> Option<Div> {
        let words = self.waits_for(about)?;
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

    /// What the last order about `about` came to, if it was refused or not
    /// confirmed, until the next one.
    pub(super) fn refused_line(&self, about: &About, cx: &Context<Self>) -> Option<Div> {
        let words = self.browsing.refused.get(about)?;
        let selector = format!("access-refused-{}", about.id());
        Some(
            super::super::inline_error(selection::text(self, words, cx))
                .debug_selector(move || selector),
        )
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
        let about = change.about();
        let turn = match &change {
            BrowserChange::Decline(id) => id.clone(),
            _ => self.machine_of(&about),
        };
        if self.browsing.is_ordered(&about) || self.browsing.orders.contains_key(&turn) {
            return;
        }
        // A Watch being read would close Access over the change, and its
        // answer may be of what the change ends.
        self.browsing.watch_asked += 1;
        self.browsing.refused.remove(&about);
        self.menu = None;
        let order = Order {
            change: change.clone(),
            draft,
            opened: self.browsing.opened,
        };
        self.browsing.orders.insert(turn.clone(), order);
        let connection = self.connection.clone();
        let sent = cx
            .background_executor()
            .spawn(async move { send(&connection, change) });
        cx.spawn(async move |this, cx| {
            let result = sent.await;
            let _ = this.update(cx, |pane, cx| {
                if let Some(order) = pane.browsing.orders.remove(&turn) {
                    pane.settle_order(&order, result, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Show what Core answered to `order`, and read again.
    fn settle_order(
        &mut self,
        order: &Order,
        result: Result<Answer, Failure>,
        cx: &mut Context<Self>,
    ) {
        // Every change settled, made or not, outdates reads started before
        // it.
        self.writes += 1;
        // A new browser discarded that is gone already is as good as deleted.
        let discards = matches!(order.change, BrowserChange::Delete(_)) && order.draft.is_some();
        match result {
            Ok(answer) => self.carried_out(order, answer, cx),
            Err(Failure::Refused(refused)) if discards && refused.code == "not_found" => {
                self.carried_out(order, Answer::Settled, cx);
            }
            Err(failure) => self.refused(order, failure),
        }
        self.read(cx);
        if self.visible.get() {
            cx.notify();
        }
    }

    /// Settle `order`, which Core carried out.
    fn carried_out(&mut self, order: &Order, answer: Answer, cx: &mut Context<Self>) {
        match &order.change {
            BrowserChange::TakeBack(id, since) => {
                self.browsing.taking_back.insert(id.clone(), since.clone());
                // The holder is gone from the list before its Chrome stops.
                if matches!(answer, Answer::Unconfirmed) {
                    let name = self.browser_of(order).map_or(id, |b| &b.name);
                    let words = format!(
                        "The hold on {name} is over, but its machine hasn't confirmed that its \
                         Chrome stopped. Agent Interface Core keeps trying."
                    );
                    self.browsing.refused.insert(order.change.about(), words);
                }
            }
            BrowserChange::Delete(id) => self.deleted(id, order, cx),
            BrowserChange::Decline(id) => self.request_ended(id),
            BrowserChange::Complete(sign_in, _) | BrowserChange::CancelSignIn(sign_in) => {
                self.browsing.done.remove(&sign_in.id);
                if let Some(request) = &sign_in.request_id {
                    self.request_ended(request);
                }
            }
            _ => {}
        }
        if let BrowserChange::CancelSignIn(sign_in) = &order.change {
            self.sign_in_cancelled(&sign_in.id);
        }
        if let Answer::Browser(detail) = answer {
            self.browsed(order, *detail, cx);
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
    fn sign_in_cancelled(&mut self, id: &str) {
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

    /// Say why Core refused `order`: in the form it was sent from while that
    /// is drawn, else at the browser or request it is about.
    fn refused(&mut self, order: &Order, failure: Failure) {
        let words = match (&order.change, failure) {
            // Changed elsewhere since: shown as they are now, and the person
            // decides again.
            (BrowserChange::Policies(id, ..), Failure::StalePolicies(now)) => {
                let shown = self.browsing.policies_now(id, now.as_deref());
                format!(
                    "The limits changed elsewhere, so the switch was not made.{}",
                    if shown {
                        " They are shown as they are now."
                    } else {
                        ""
                    }
                )
            }
            // Changed elsewhere since: none of its sites is changed again
            // before the read that follows shows them as they are.
            (BrowserChange::Site(id, ..), Failure::StaleSites) => {
                self.browsing.forget_detail(id);
                refusal(Failure::StaleSites)
            }
            (_, Failure::Connection(Error::Unavailable)) => NOT_KNOWN.to_owned(),
            (_, Failure::Refused(refused)) if refused.code == "outcome_unknown" => {
                NOT_KNOWN.to_owned()
            }
            (_, failure) => refusal(failure),
        };
        // A first site's browser can be listed before its refusal comes, and
        // the card it was sent from is gone then.
        let about = match self.browser_of(order) {
            Some(made) if matches!(order.change, BrowserChange::AddSite(..)) => {
                About::Browser(made.id.clone())
            }
            _ => order.change.about(),
        };
        let browsing = &mut self.browsing;
        let open = matches!(&about, About::Browser(id) if browsing.is_open(id));
        // Not a first site's, whose words go to its browser's card once that
        // is made; until then they stand above the line. Nor words that the
        // sign-in may have begun: the line isn't drawn while one is under way.
        let line = words != NOT_KNOWN
            && order.draft == Some(browsing.site_draft)
            && matches!(&browsing.adding_site, Some((id, _)) if browsing.is_open(id));
        let sheet = browsing.is_sheet_of(order);
        let form = match &order.change {
            BrowserChange::AddSite(..) if line => {
                browsing.adding_site.as_mut().map(|(_, error)| error)
            }
            BrowserChange::Complete(sign_in, _) if open => {
                let done = browsing.done.get_mut(&sign_in.id);
                done.map(|done| &mut done.error)
            }
            BrowserChange::Delete(id) if open => browsing.deleting.get_mut(id),
            _ if sheet => browsing.new.as_mut().map(|new| &mut new.error),
            _ => None,
        };
        match form {
            Some(error) => *error = Some(words),
            None => {
                browsing.refused.insert(about, words);
            }
        }
    }

    /// Show the browser Core returned for `order`.
    pub(in crate::desktop::views::access) fn browsed(
        &mut self,
        order: &Order,
        mut detail: Detail,
        cx: &mut Context<Self>,
    ) {
        let id = detail.browser.id.clone();
        // Only a read gives the DevTools endpoint, so a change's reply keeps
        // the one read before it, unless it names a holder and that is not the
        // hold it was read in: an endpoint is its hold's alone. Saving closes
        // the sign-in window's Chrome.
        if detail.devtools.is_none()
            && !matches!(order.change, BrowserChange::Save(..))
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
        let adding = matches!(order.change, BrowserChange::AddSite(..));
        if adding && order.draft == Some(self.browsing.site_draft) {
            self.browsing.adding_site = None;
            self.site_field.update(cx, |field, cx| field.clear(cx));
        }
        // A sign-in begun shows its card in its browser's, opened, unless
        // the person opened another meanwhile.
        if (adding || matches!(order.change, BrowserChange::SignIn(_)))
            && self.browsing.new.is_none()
            && order.opened == self.browsing.opened
        {
            self.browsing.choose(Some(id.clone()));
            self.browsing.closed = false;
        }
        if self.browsing.is_sheet_of(order) {
            match (&order.change, &mut self.browsing.new) {
                (BrowserChange::Create(_), Some(new)) => {
                    new.id = Some(id.clone());
                    new.renaming = false;
                    new.error = None;
                    self.browsing.choose(Some(id));
                }
                (BrowserChange::Show(_), Some(new)) => {
                    new.error = None;
                }
                (BrowserChange::Save(..), Some(_)) => {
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

    /// Leave out the browser `id`, which `order` deleted.
    fn deleted(&mut self, id: &str, order: &Order, cx: &mut Context<Self>) {
        if let Some(model) = self.model.as_mut() {
            model.remove_browser(id);
        }
        self.browsers_changed += 1;
        self.browsing.deleting.remove(id);
        self.browsing.user_add_error.remove(id);
        self.browsing.giver_add_error.remove(id);
        self.browsing.refused.remove(&About::Browser(id.to_owned()));
        if self.browsing.is_sheet_of(order) {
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
