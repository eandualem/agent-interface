//! The person's orders to the signed-in browsers, their sign-ins and the
//! agents' site requests, for one profile: which are under way, how each is
//! sent, and what Core said to those not done. Core can take minutes to
//! answer, so this outlives the view an order was pressed in, its window and
//! its connection. Access, in any window, and Waiting on You send through it.

use super::{
    agent_status::outdate_listings,
    views::{access_not_sent, access_refusal, apart},
};
use agent_interface_roster::profiles::{
    Connection, Error,
    access::{Chosen, Failure, Refusal},
    browsers::{Browser, Complete, Create, Detail, Policies, Save, SignIn, SignInTo, Site},
};
use gpui::{App, AppContext as _, BackgroundExecutor, Context, Entity, EventEmitter, Global, Task};
use std::collections::{HashMap, HashSet};

/// What the person reads of an order that may have been carried out: Core
/// gave no answer in time, or could not tell. Still true once a read shows
/// how it went.
const NOT_KNOWN: &str = "Agent Interface Core did not say in time whether this was done. \
                         Check what the browser shows before you try again.";

/// What "Add a site" names for this machine's default browser before it
/// is made, in place of a browser's ID.
pub(super) const THIS_MACHINE: &str = "";

/// A change to a named browser, by its ID.
#[derive(Clone, Debug)]
pub(super) enum BrowserChange {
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
    /// Who may use one of its sites, as a change to the sites' revision, and
    /// the agent it adds, if any, as it was chosen.
    Site(String, Site, Option<u64>, Option<Chosen>),
    /// Decline an agent's site request, by its ID.
    Decline(String),
}

/// What an order is about, where the person reads why it was refused.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum About {
    /// A browser, by its ID, or [`THIS_MACHINE`]'s default before it is made.
    Browser(String),
    /// An agent's site request, by its ID.
    Request(String),
    /// The browser of the new browser sheet before it is made.
    New,
}

impl About {
    /// The ID it goes by in selectors.
    pub fn id(&self) -> &str {
        match self {
            Self::Browser(id) | Self::Request(id) => id,
            Self::New => "new",
        }
    }
}

impl BrowserChange {
    /// Finishing the sign-in for a request is about that request.
    pub fn about(&self) -> About {
        match self {
            Self::Create(_) => About::New,
            Self::SignIn(id) | Self::Decline(id) => About::Request(id.clone()),
            Self::Complete(sign_in, _) | Self::CancelSignIn(sign_in) => match &sign_in.request_id {
                Some(id) => About::Request(id.clone()),
                None => About::Browser(sign_in.browser.clone()),
            },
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

    /// The browser it changes, by ID or [`THIS_MACHINE`]; none where only
    /// Core's answer names it.
    pub fn browser(&self) -> Option<&str> {
        match self {
            Self::Create(_) | Self::SignIn(_) | Self::Decline(_) => None,
            Self::Complete(sign_in, _) | Self::CancelSignIn(sign_in) => Some(&sign_in.browser),
            Self::Show(id)
            | Self::Save(id, _)
            | Self::Check(id)
            | Self::Policies(id, ..)
            | Self::TakeBack(id, _)
            | Self::Delete(id)
            | Self::AddSite(id, _)
            | Self::Site(id, ..) => Some(id),
        }
    }
}

/// An order Core has not answered yet.
pub(super) struct Order {
    /// What the view that pressed it knows it by.
    pub number: u64,
    pub change: BrowserChange,
    /// What the others on its machine wait for: a browser's name or, before
    /// that is known, the site signed in to.
    name: String,
}

impl Order {
    /// Said where another order rests for this one.
    pub fn waited_for(&self) -> String {
        if self.name.is_empty() {
            "Waits for another browser".to_owned()
        } else {
            format!("Waits for {}", self.name)
        }
    }
}

/// An order Core answered, told to every view of the profile's browsers.
pub(super) struct Settled {
    pub number: u64,
    /// When it was sent, in the order of the reads.
    pub asked: u64,
    pub change: BrowserChange,
    /// The browser as Core returned it, where its reply has one.
    pub result: Result<Option<Box<Detail>>, Failure>,
}

/// What Core returned for a change to a browser.
enum Answer {
    /// A browser as Core returned it.
    Browser(Box<Detail>),
    /// A change whose reply carries nothing: what it changed is read again.
    Done,
    /// The hold is over, but its machine has not confirmed that the holder's
    /// Chrome stopped.
    Unconfirmed,
}

/// What an order came to that was refused or not confirmed.
struct Said {
    /// The order's own number.
    number: u64,
    words: String,
    /// Whether the person had it in sight, in Access.
    seen: bool,
}

/// The orders to the browsers of one profile, as reached from one machine.
pub(super) struct BrowserOrders {
    /// This machine, by ID.
    here: String,
    /// How many orders were sent.
    sent: u64,
    /// Those Core has not answered yet, each by the machine that carries it
    /// out, which takes one at a time, a Decline by its request: Core makes
    /// that without the machine.
    under_way: HashMap<String, Order>,
    /// The holds taken back, each by its browser and since when it began. One
    /// is over for good, however long a list read before shows it.
    pub(super) taken_back: HashSet<(String, String)>,
    /// What is left to say, until the next order there.
    said: HashMap<About, Said>,
}

impl EventEmitter<Settled> for BrowserOrders {}

/// The orders of each profile, by its ID and the machine's: kept while the
/// app runs, as no connection or window lasts as long as an order can take.
#[derive(Default)]
struct Stores(HashMap<(String, String), Entity<BrowserOrders>>);

impl Global for Stores {}

impl BrowserOrders {
    pub fn shared(connection: &Connection, cx: &mut App) -> Entity<Self> {
        let identity = connection.identity();
        let here = identity.installation_id.clone();
        let key = (identity.profile_id.clone(), here.clone());
        if let Some(orders) = cx.default_global::<Stores>().0.get(&key) {
            return orders.clone();
        }
        let orders = cx.new(|_| Self {
            here,
            sent: 0,
            under_way: HashMap::new(),
            taken_back: HashSet::new(),
            said: HashMap::new(),
        });
        cx.default_global::<Stores>().0.insert(key, orders.clone());
        orders
    }

    /// Send `change` over `connection` to be carried out on `machine`, unless
    /// that has another under way or one about the same is; the others there
    /// wait for `name`. Returns the number its [`Settled`] has.
    pub fn order(
        &mut self,
        connection: Connection,
        machine: String,
        name: String,
        change: BrowserChange,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let about = change.about();
        let turn = match &change {
            BrowserChange::Decline(id) => id.clone(),
            _ => machine,
        };
        if self.is_ordered(&about) || self.under_way.contains_key(&turn) {
            return None;
        }
        // What is said of the browser of a request's sign-in goes only once it
        // was seen: the order isn't about that.
        let browser = change.browser().map(|id| About::Browser(id.to_owned()));
        self.said
            .retain(|of, said| *of != about && !(said.seen && Some(of) == browser.as_ref()));
        self.sent += 1;
        let number = self.sent;
        let order = Order {
            number,
            change: change.clone(),
            name,
        };
        self.under_way.insert(turn.clone(), order);
        let asked = crate::roster::next_read_seq();
        let identity = connection.identity().clone();
        let answer = dispatch(connection, change, cx.background_executor());
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |orders, cx| {
                orders.answered(&turn, asked, answer, cx);
                // Its views hear of the answer first, so they stay current.
                outdate_listings(&identity, cx);
            });
        })
        .detach();
        cx.notify();
        Some(number)
    }

    /// Settle the order that had this `turn`, carried out or not.
    fn answered(
        &mut self,
        turn: &str,
        asked: u64,
        answer: Result<Answer, Failure>,
        cx: &mut Context<Self>,
    ) {
        let Some(order) = self.under_way.remove(turn) else {
            return;
        };
        let Order {
            number,
            change,
            name,
        } = order;
        let answer = match answer {
            // A browser that is gone already is as good as deleted.
            Err(Failure::Refused(refused))
                if matches!(change, BrowserChange::Delete(_)) && refused.code == "not_found" =>
            {
                Ok(Answer::Done)
            }
            answer => answer,
        };
        let words = match &answer {
            // The holder is gone from the list before its Chrome stops.
            Ok(Answer::Unconfirmed) => Some(format!(
                "The hold on {name} is over, but its machine hasn't confirmed that its Chrome \
                 stopped. Agent Interface Core keeps trying."
            )),
            Ok(_) => None,
            Err(failure) => Some(words(&change, failure)),
        };
        if let Some(words) = words {
            let said = Said {
                number,
                words,
                seen: false,
            };
            self.said.insert(change.about(), said);
        }
        if let (Ok(_), BrowserChange::TakeBack(id, since)) = (&answer, &change) {
            self.taken_back.insert((id.clone(), since.clone()));
        }
        cx.emit(Settled {
            number,
            asked,
            change,
            result: answer.map(|answer| match answer {
                Answer::Browser(detail) => Some(detail),
                Answer::Done | Answer::Unconfirmed => None,
            }),
        });
        cx.notify();
    }

    /// The order `machine` is carrying out.
    pub fn on(&self, machine: &str) -> Option<&Order> {
        self.under_way.get(machine)
    }

    /// The orders under way.
    pub fn under_way(&self) -> impl Iterator<Item = &Order> {
        self.under_way.values()
    }

    /// Whether a change that `is` the one asked about is under way.
    pub fn ordered(&self, is: impl Fn(&BrowserChange) -> bool) -> bool {
        self.under_way().any(|order| is(&order.change))
    }

    /// Whether an order about `about` itself is under way.
    pub fn is_ordered(&self, about: &About) -> bool {
        self.ordered(|change| change.about() == *about)
    }

    /// Whether the hold of the browser `id` begun at `since` is being taken
    /// back, or was: from the press on, unless it is refused.
    pub fn is_taking_back(&self, id: &str, since: &str) -> bool {
        self.ordered(|change| {
            matches!(change, BrowserChange::TakeBack(taken, held) if taken == id && held == since)
        }) || self
            .taken_back
            .contains(&(id.to_owned(), since.to_owned()))
    }

    /// Whether the window of the browser `id` is being opened.
    pub fn is_showing(&self, id: &str) -> bool {
        self.ordered(|change| matches!(change, BrowserChange::Show(shown) if shown == id))
    }

    /// Whether the browser `id` is being signed out and deleted.
    pub fn is_removing(&self, id: &str) -> bool {
        self.ordered(|change| matches!(change, BrowserChange::Delete(gone) if gone == id))
    }

    /// Whether Done or Cancel of the sign-in `id` is on its way.
    pub fn is_finishing(&self, id: &str) -> bool {
        self.ordered(|change| {
            matches!(
                change,
                BrowserChange::Complete(sign_in, _) | BrowserChange::CancelSignIn(sign_in)
                    if sign_in.id == id
            )
        })
    }

    /// What the last order about `about` came to, if it was refused or not
    /// confirmed, until the next one.
    pub fn said(&self, about: &About) -> Option<&str> {
        self.said.get(about).map(|said| said.words.as_str())
    }

    /// Hand out what is said of `about` to a form that says it from now on,
    /// if that is what the order `number` came to, sent from there.
    pub fn take(&mut self, about: &About, number: u64, cx: &mut Context<Self>) -> Option<String> {
        self.said.get(about).filter(|said| said.number == number)?;
        let said = self.said.remove(about)?;
        cx.notify();
        Some(said.words)
    }

    /// How many browsers have something said of them that nobody has seen. A
    /// request's is not counted: it is where the request waits to be answered.
    pub fn unseen(&self) -> usize {
        let unseen =
            |(about, said): &(&About, &Said)| matches!(about, About::Browser(_)) && !said.seen;
        self.said.iter().filter(unseen).count()
    }

    /// The cards of the browsers `ids` are in sight, with what they say.
    pub fn see(&mut self, ids: &[&str], cx: &mut Context<Self>) {
        let mut news = false;
        for (about, said) in &mut self.said {
            if let About::Browser(id) = about
                && ids.contains(&id.as_str())
            {
                news |= !std::mem::replace(&mut said.seen, true);
            }
        }
        if news {
            cx.notify();
        }
    }

    /// Access was closed: what was seen there is not said again.
    pub fn forget_seen(&mut self, cx: &mut Context<Self>) {
        let before = self.said.len();
        self.said.retain(|_, said| !said.seen);
        if self.said.len() != before {
            cx.notify();
        }
    }

    /// Take the `browsers` Core lists. A first site's refusal goes to the
    /// default browser it made. Once the `whole` list no longer has a browser
    /// there is nothing left to do about what is said of it.
    pub fn listed(&mut self, browsers: &[Browser], whole: bool, cx: &mut Context<Self>) {
        let before = self.said.len();
        let mut here = browsers.iter().filter(|b| b.machine == self.here);
        if let Some(made) = here.find(|b| b.is_default)
            && let Some(said) = self.said.remove(&About::Browser(THIS_MACHINE.to_owned()))
        {
            self.said.insert(About::Browser(made.id.clone()), said);
        }
        if whole {
            self.said.retain(|about, _| match about {
                About::Browser(id) => id == THIS_MACHINE || browsers.iter().any(|b| &b.id == id),
                About::Request(_) | About::New => true,
            });
        }
        if self.said.len() != before {
            cx.notify();
        }
    }

    /// Take the open requests Core lists, by ID: nothing is said of the others.
    pub fn requested(&mut self, open: &[&str], cx: &mut Context<Self>) {
        let before = self.said.len();
        self.said.retain(|about, _| match about {
            About::Request(id) => open.contains(&id.as_str()),
            About::Browser(_) | About::New => true,
        });
        if self.said.len() != before {
            cx.notify();
        }
    }
}

/// Whether an order that came to `failure` may have been carried out.
pub(super) fn not_known(failure: &Failure) -> bool {
    match failure {
        Failure::Connection(Error::Unavailable) => true,
        Failure::Refused(refused) => refused.code == "outcome_unknown",
        _ => false,
    }
}

/// Whether Core refused an order because agents chosen in it were replaced by
/// others under their names. It changed nothing.
pub(super) fn replaced(refused: &Refusal) -> bool {
    refused.code == "registration_changed"
}

pub(super) fn were_replaced(agents: &[String]) -> String {
    match agents {
        [] => "A chosen agent was replaced.".to_owned(),
        [agent] => format!("{agent} was replaced."),
        agents => format!("{} were replaced.", agents.join(", ")),
    }
}

/// Why `change` was not made.
fn words(change: &BrowserChange, failure: &Failure) -> String {
    match (change, failure) {
        // Changed elsewhere since: the person decides again.
        (BrowserChange::Policies(..), Failure::StalePolicies(now)) => format!(
            "The limits changed elsewhere, so the switch was not made.{}",
            if now.is_some() {
                " They are shown as they are now."
            } else {
                ""
            }
        ),
        (BrowserChange::Save(..), Failure::Refused(refused)) if replaced(refused) => {
            format!("{} Choose again and save.", were_replaced(&refused.agents))
        }
        (BrowserChange::Complete(..), Failure::Refused(refused)) if replaced(refused) => {
            let who = were_replaced(&refused.agents);
            format!("{who} Choose again and press Done.")
        }
        // Core says the same of an agent that is gone without another.
        (BrowserChange::Site(.., Some(added)), Failure::Refused(refused)) if replaced(refused) => {
            let who = &added.name;
            format!("{who} was removed or replaced. The site was not given. Choose again.")
        }
        (_, failure) if not_known(failure) => NOT_KNOWN.to_owned(),
        (_, failure) => access_refusal(failure.clone()),
    }
}

/// Send `change` on a thread of its own: Core can take minutes to answer.
fn dispatch(
    connection: Connection,
    change: BrowserChange,
    executor: &BackgroundExecutor,
) -> Task<Result<Answer, Failure>> {
    let Some(answer) = apart("browser-order", move || send(&connection, change)) else {
        return Task::ready(Err(access_not_sent()));
    };
    // Its thread ended without an answer: the order may have been carried out.
    executor.spawn(async move {
        answer
            .await
            .unwrap_or(Err(Failure::Connection(Error::Unavailable)))
    })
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
                Answer::Done
            } else {
                Answer::Unconfirmed
            })
        }
        BrowserChange::Delete(id) => connection.delete_browser(&id).map(|()| Answer::Done),
        BrowserChange::SignIn(request_id) => connection
            .sign_in_browser(&SignInTo::Request { request_id })
            .map(browser),
        BrowserChange::AddSite(_, to) => connection.sign_in_browser(&to).map(browser),
        BrowserChange::Complete(sign_in, complete) => connection
            .complete_sign_in(&sign_in.id, &complete)
            .map(browser),
        BrowserChange::CancelSignIn(sign_in) => connection
            .cancel_sign_in(&sign_in.id)
            .map(|()| Answer::Done),
        BrowserChange::Site(id, site, revision, added) => connection
            .set_browser_site(&id, &site, revision, added.as_ref())
            .map(browser),
        BrowserChange::Decline(id) => connection
            .decline_browser_request(&id)
            .map(|()| Answer::Done),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{BrowserChange, Failure, dispatch};
    use crate::desktop::views::dispatch_tests::two_slow_answers;

    #[test]
    fn two_slow_browser_orders_leave_linux_workers_available() {
        let answers = two_slow_answers(
            "POST",
            |name| format!("/api/browsers/{name}/check"),
            |executor, core, name| {
                let check = BrowserChange::Check(name.into());
                dispatch(core.connection(), check, executor)
            },
        );
        for answer in answers {
            assert!(matches!(answer, Err(Failure::Refused(_))));
        }
    }
}
