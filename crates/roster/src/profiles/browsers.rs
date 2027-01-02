//! Agent Interface Core's named browsers: Chrome profiles of their own, one machine
//! each, that the owner signs in to once and gives to agents.
//!
//! The browsers are read with `GET /api/browsers` and `GET /api/browsers/{id}`
//! and changed with `POST /api/browsers`, `POST /api/browsers/{id}/window`,
//! `.../save` and `.../check`, `DELETE /api/browsers/{id}`,
//! `DELETE /api/browsers/{id}/hold` (taking it back) and
//! `PUT /api/browsers/{id}/policies`, which names the revision of the
//! policies it changes; older use is read with
//! `GET /api/browsers/{id}/sessions`. Who may use one is the agents' grants of
//! kind `browser` naming it, and who may give it out the agents with the
//! `named_browsers` capability, both changed on the access routes. Each
//! change is pushed on the stream as `browser.changed`, which the Access pane
//! follows together with `agent.access`.
//!
//! Core judges every change and replies with the browser as it is now, or
//! a refusal whose message is written for the person.
use super::{
    Connection, Error,
    access::{Chosen, Failure, Role},
    successful,
};
use crate::{RESPONSE_LIMIT, transport::local, views::encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use std::{collections::BTreeMap, time::Duration};

pub mod handover;
mod take_back;

// Core's own budgets for these routes are 185 s to start a sign-in (Chrome
// starts first), 125 s to finish one or keep a new browser, 110 s to open a
// browser's window, 80 s to change its policies, and 50 s to make or delete
// a browser, cancel a sign-in or change who may use a site; each wait here
// outlasts Core's so a slow success is not read as a failure.
const SIGN_IN_START: Duration = Duration::from_secs(190);
const SIGN_IN_FINISH: Duration = Duration::from_secs(135);
const WINDOW: Duration = Duration::from_secs(115);
const POLICIES: Duration = Duration::from_secs(85);
const ONE_ORDER: Duration = Duration::from_secs(60);
const CREATE: Duration = Duration::from_secs(55);
const DELETE: Duration = Duration::from_secs(55);

/// Where a browser stands, the first of these that holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Created and not saved yet: its sign-in window is open.
    SigningIn,
    /// The latest check found no sign-in.
    SignedOut,
    /// Someone holds it.
    InUse,
    /// At least one agent may use it.
    Given,
    /// None of the above.
    Nobody,
    /// A state this version does not know.
    #[default]
    #[serde(other)]
    Unknown,
}

/// Whether the window of a browser's Chrome shows on its machine. A word this
/// version does not know is read as not known, not as one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowState {
    /// It stands on that machine's screen.
    Shown,
    /// Chrome has a window, kept out of the person's sight.
    Hidden,
    /// There is no window.
    #[serde(rename = "none")]
    Absent,
}

/// Who holds a browser now.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Holder {
    /// The agent; none for the owner.
    #[serde(default)]
    pub agent: Option<String>,
    /// Since when, in RFC 3339.
    pub since: String,
    /// How many tabs are open.
    #[serde(default)]
    pub tabs: u32,
    /// The session; only a browser's detail gives it.
    #[serde(default)]
    pub session: Option<i64>,
    /// The agent-browser session the holder drives it with, when it named
    /// one; only a browser's detail gives it.
    #[serde(default)]
    pub agent_browser_session: Option<String>,
    /// When an idle agent loses the hold, in RFC 3339, when known; only a
    /// browser's detail gives it.
    #[serde(default)]
    pub idle_release_at: Option<String>,
    /// The browser's handover to the person, while there is one.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub handover: Option<handover::Handover>,
    /// Why the agent asks for the person, in its words; only a browser's
    /// detail gives it, for the owner only.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub handover_reason: Option<String>,
}

/// A browser as the list shows it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Browser {
    /// Its ID, which grants name.
    pub id: String,
    /// Its name for people.
    pub name: String,
    /// The machine its profile is on, by ID.
    pub machine: String,
    /// That machine's name, while the machine is in the profile.
    #[serde(default)]
    pub machine_name: Option<String>,
    /// The address it opens at.
    #[serde(default)]
    pub opens_at: String,
    /// Whether it is this profile's shared default on its machine.
    #[serde(default)]
    pub is_default: bool,
    /// The revision of its sites when it is managed site by site, the
    /// default or a named one; none where whole-browser grants apply or
    /// from a service before it.
    #[serde(default)]
    pub sites_revision: Option<u64>,
    /// How many agents wait to hold it; none where its machine keeps no
    /// queue.
    #[serde(default)]
    pub waiting: Option<u32>,
    /// The domains the latest check found it signed in to.
    #[serde(default)]
    pub signed_in_to: Vec<String>,
    /// Where it stands.
    #[serde(default)]
    pub state: State,
    /// How many agents may use it.
    #[serde(default)]
    pub agents: u32,
    /// Whether its window shows; none while that is not known, as from a
    /// service before it.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub window_state: Option<WindowState>,
    /// Who holds it; none when nobody does.
    #[serde(default)]
    pub holder: Option<Holder>,
    /// Since when it has been signed in, in RFC 3339; none while it is not.
    #[serde(default)]
    pub signed_in_since: Option<String>,
    /// When its sign-in was last checked, in RFC 3339; none before the
    /// first check.
    #[serde(default)]
    pub checked_at: Option<String>,
}

/// The browsers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Browsers {
    /// The browsers that could be read, in the order they were created.
    pub items: Vec<Browser>,
    /// Whether any browser entry in `items` could not be decoded.
    pub incomplete: bool,
}

/// A browser with who may use it, give it out and hold it, its sign-ins,
/// policies and recent use: the reply to `GET /api/browsers/{id}` and to the
/// routes that change a browser.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Detail {
    /// The browser, as the list shows it.
    pub browser: Browser,
    /// Who holds it, with the session; none when nobody does.
    #[serde(default)]
    pub holder: Option<Holder>,
    /// The DevTools endpoint of the Chrome that runs it, for the owner only
    /// and only while it runs.
    #[serde(default)]
    pub devtools: Option<String>,
    /// Its open pages, in Chrome's order, for the owner only and only while
    /// it runs: none while unknown, as from a service before them, empty
    /// when it has none. One that cannot be read is unknown: the record
    /// is read without it.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub pages: Option<Vec<super::agent_browser::BrowserPage>>,
    /// The DevTools target its holder last attached to: a hint for which
    /// page to show, which may have closed since.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub target: Option<String>,
    /// The agents that may use it anywhere; who may use each site is in
    /// `sites`.
    #[serde(default)]
    pub grants: Vec<Given>,
    /// The agents with the `named_browsers` capability, which may give it
    /// to the agents in their scope.
    #[serde(default)]
    pub givers: Vec<Giver>,
    /// What it is signed in to, and to which account.
    #[serde(default)]
    pub signed_in_to: Vec<SignedIn>,
    /// What its holder may do there.
    #[serde(default)]
    pub policies: Policies,
    /// The revision of `policies`, which a change to them names; none from
    /// a service before it.
    #[serde(default)]
    pub policies_revision: Option<u64>,
    /// Its latest sessions, the newest first.
    #[serde(default)]
    pub recent: Vec<Session>,
    /// Whether older sessions follow.
    #[serde(default)]
    pub has_more_recent: bool,
    /// How long an agent may hold it idle, in seconds, where that is
    /// enforced.
    #[serde(default)]
    pub idle_timeout_seconds: Option<u32>,
    /// The agents waiting to hold it, first to last.
    #[serde(default)]
    pub waiters: Vec<Waiter>,
    /// Who may use it on each site the owner approved, by exact host.
    #[serde(default)]
    pub sites: Vec<Site>,
    /// The revision of `sites`, which a change to one names; none from a
    /// service without sites.
    #[serde(default)]
    pub sites_revision: Option<u64>,
    /// The owner's sign-in in its own Chrome window, while it waits for
    /// Done or Cancel; for the owner only.
    #[serde(default)]
    pub sign_in: Option<SignIn>,
}

/// An agent waiting to hold a browser.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Waiter {
    /// The agent.
    pub agent: String,
    /// Since when, in RFC 3339.
    #[serde(default)]
    pub since: String,
}

/// Who may use a browser on one site.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Site {
    /// The exact host the owner approved.
    pub host: String,
    /// The agents given it, kept while every agent may use it. Required, as
    /// is `allow_all_agents`: an edit sends both, so a record missing one is
    /// refused rather than read as empty.
    pub agents: Vec<String>,
    /// Every agent of the profile on the browser's machine may use it, also
    /// those registered later; only on the default browser.
    pub allow_all_agents: bool,
}

/// Where the owner's sign-in stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInState {
    /// Its Chrome window is open.
    SigningIn,
    /// Its Chrome window closed; Done and Cancel still decide it.
    WindowClosed,
    /// A state this version does not know.
    #[serde(other)]
    Unknown,
}

/// The owner signing in to one site in a browser's own Chrome window,
/// which no agent holds meanwhile.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SignIn {
    /// Its ID, which Done and Cancel name.
    pub id: String,
    /// The browser, by ID.
    pub browser: String,
    /// The only host Done approves.
    pub host: String,
    /// Where the window opened.
    pub url: String,
    /// When it began, in RFC 3339.
    #[serde(default)]
    pub started_at: String,
    /// Where it stands.
    pub state: SignInState,
    /// The agent's request it answers; none when the owner began it.
    #[serde(default)]
    pub request_id: Option<String>,
}

/// Where an agent's request for a site stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    /// It waits for the owner.
    Pending,
    /// The owner is signing in for it.
    SigningIn,
    /// The owner approved the site.
    Done,
    /// The owner declined it.
    Declined,
    /// The owner cancelled the sign-in begun for it.
    Cancelled,
    /// A state this version does not know.
    #[serde(other)]
    Unknown,
}

/// An agent asking the owner for a site, or to sign in to one again.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Request {
    /// Its ID.
    pub id: String,
    /// The agent that asked.
    pub agent: String,
    /// The agent's machine, by ID.
    pub machine: String,
    /// Where the owner would sign in.
    pub url: String,
    /// That address's exact host.
    pub host: String,
    /// Why the agent needs it.
    #[serde(default)]
    pub reason: String,
    /// When the agent first asked, in RFC 3339.
    #[serde(default)]
    pub created_at: String,
    /// Where it stands.
    pub state: RequestState,
    /// It renews a sign-in the agent may already use, adding no access.
    #[serde(default)]
    pub reauth: bool,
}

/// What a sign-in opens: an agent's request, or a site the owner names on
/// a machine, in its default browser or the browser named.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum SignInTo {
    /// The request with this ID.
    Request {
        /// The request.
        request_id: String,
    },
    /// The address `url` on `machine` (by ID).
    Site {
        /// The machine.
        machine: String,
        /// The address.
        url: String,
        /// The browser; the machine's default when none.
        #[serde(skip_serializing_if = "Option::is_none")]
        browser_id: Option<String>,
    },
}

/// Who Done gives the signed-in site to, besides a requesting agent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Complete {
    /// Agents the owner chose.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
    /// The registration each of `agents` was chosen as, by name. Sent apart,
    /// see [`Connection::complete_sign_in`].
    #[serde(skip)]
    pub registrations: BTreeMap<String, String>,
    /// Every agent of the profile on the machine, also later ones, or
    /// not; the site's setting stays when none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_all_agents: Option<bool>,
}

/// An agent that may use a browser.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Given {
    /// The agent.
    pub agent: String,
    /// The agent that gave it, by its name now; none for the owner, and for
    /// an agent forgotten since.
    #[serde(default)]
    pub given_by: Option<String>,
    /// That agent's registration ID; none for the owner.
    #[serde(default)]
    pub given_by_id: Option<String>,
    /// When it was given, in RFC 3339.
    #[serde(default)]
    pub given_at: String,
    /// How many sessions the agent has had of the browser.
    #[serde(default)]
    pub uses: u64,
}

/// An agent that may give a browser to the agents in its scope.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Giver {
    /// The agent.
    pub agent: String,
    /// Its role.
    pub role: Role,
    /// How many agents are in its scope.
    #[serde(default)]
    pub under: u32,
}

/// A domain a browser is signed in to.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SignedIn {
    /// The domain.
    pub domain: String,
    /// The domain of the account the sign-in belongs to.
    #[serde(default)]
    pub account: String,
    /// Said once for each account whose one sign-in also opens other
    /// services, such as a Google account's.
    #[serde(default)]
    pub note: Option<String>,
}

/// What a browser's holder may do there.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Policies {
    /// The holder may open no top-level address outside `sites`.
    pub keep_on_sites: bool,
    /// The sites it keeps to; the signed-in domains when `keep_on_sites` is
    /// set without them.
    pub sites: Vec<String>,
    /// Posting, sending and paying wait for the owner.
    pub stop_before_last_button: bool,
}

/// A browser's policies as Core holds them now, after a change drawn up
/// from an older revision of them was refused.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CurrentPolicies {
    /// Their revision now.
    #[serde(rename = "current_revision")]
    pub revision: u64,
    /// The policies.
    #[serde(rename = "current_policies")]
    pub policies: Policies,
}

/// Why a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    /// The holder let it go.
    Released,
    /// The owner took it back.
    TakenBack,
    /// The holder's grant was revoked.
    Revoked,
    /// Its window was closed, or Chrome ended.
    Closed,
    /// The browser was deleted.
    Deleted,
    /// A reason this version does not know.
    #[serde(other)]
    Unknown,
}

/// One hold of a browser.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Session {
    /// The session's ID.
    pub id: i64,
    /// The agent that held it; none for the owner.
    #[serde(default)]
    pub agent: Option<String>,
    /// When it began, in RFC 3339.
    #[serde(default)]
    pub started_at: String,
    /// When it ended, in RFC 3339; none while it is open.
    #[serde(default)]
    pub ended_at: Option<String>,
    /// Why it ended; none while it is open.
    #[serde(default)]
    pub ended_by: Option<End>,
    /// The most tabs open at once.
    #[serde(default)]
    pub tabs: u32,
    /// How many times it stopped for the owner.
    #[serde(default)]
    pub waited: u32,
    /// What the holder said it did; may be empty.
    #[serde(default)]
    pub summary: String,
}

/// A page of older sessions, the newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionPage {
    /// The sessions on this page that could be read.
    pub items: Vec<Session>,
    /// Whether older sessions follow.
    pub has_more: bool,
    /// The `before` that reads the next page, when older sessions follow.
    pub next_before: Option<i64>,
}

/// A new browser, as `POST /api/browsers` takes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Create {
    /// Its name; Core makes its ID from it.
    pub name: String,
    /// The address it opens at: a host or an https URL.
    pub opens_at: String,
    /// The machine its profile is to be on, by name or ID; this one when
    /// none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

/// Keeping a browser that is signing in, as `POST /api/browsers/{id}/save`
/// takes it. Every field may be left out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Save {
    /// A new name; the ID stays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A new address to open at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opens_at: Option<String>,
    /// The agents given the browser.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<String>,
    /// The registration each of `grants` was chosen as, by name. Sent apart,
    /// see [`Connection::save_browser`].
    #[serde(skip)]
    pub registrations: BTreeMap<String, String>,
    /// Its policies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policies: Option<Policies>,
}

/// What changed of a browser, from `browser.changed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// It was created.
    Created,
    /// What it is signed in to changed.
    SignedIn,
    /// It was saved.
    Saved,
    /// Its state changed.
    State,
    /// A grant or a giver of it changed.
    Grants,
    /// Who holds it changed.
    Holder,
    /// Its policies changed.
    Policies,
    /// It was deleted.
    Deleted,
    /// A change this version does not know.
    #[serde(other)]
    Unknown,
}

/// What one frame of the Access pane's stream changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Read the browsers again: the stream opened, events were missed, or a
    /// change could not be read.
    Read,
    /// A browser changed.
    Changed {
        /// Its ID.
        id: String,
        /// Its machine, by ID.
        machine: String,
        /// What changed.
        kind: Kind,
        /// The browser as the list shows it now; none once it is deleted.
        browser: Option<Box<Browser>>,
    },
    /// The agents' site requests on `machine` (by ID) changed:
    /// `browser.request.changed`. Read them again.
    Requests {
        /// The machine.
        machine: String,
    },
    /// An agent's access record changed: `agent.access`.
    Access {
        /// The agent.
        agent: String,
        /// The record's revision now.
        revision: u64,
    },
}

impl Connection {
    /// Read the browsers, those on the machine `machine` (by ID) when given.
    /// Runs on an I/O worker.
    pub fn browsers(&self, machine: Option<&str>) -> Result<Browsers, Error> {
        let path = match machine {
            Some(machine) => format!("/api/browsers?machine={}", encode(machine)),
            None => "/api/browsers".to_owned(),
        };
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        successful(&response)?;
        decode_browsers(&response.body).ok_or(Error::Invalid)
    }

    /// Read the browser `id`. Runs on an I/O worker.
    pub fn browser(&self, id: &str) -> Result<Detail, Failure> {
        let response = self.response(&browser_path(id, "")?, None, RESPONSE_LIMIT)?;
        detail(&response)
    }

    /// Read the sessions of the browser `id` older than `before`, at most
    /// `limit` of them when given. Runs on an I/O worker.
    pub fn browser_sessions(
        &self,
        id: &str,
        before: Option<i64>,
        limit: Option<u32>,
    ) -> Result<SessionPage, Error> {
        let mut path = browser_path(id, "/sessions")?;
        let query: Vec<String> = [
            before.map(|before| format!("before={before}")),
            limit.map(|limit| format!("limit={limit}")),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !query.is_empty() {
            path = format!("{path}?{}", query.join("&"));
        }
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        successful(&response)?;
        decode_sessions(&response.body).ok_or(Error::Invalid)
    }

    /// Create a browser and open its sign-in window on its machine. Runs on
    /// an I/O worker.
    pub fn create_browser(&self, create: &Create) -> Result<Detail, Failure> {
        let path = "/api/browsers".to_owned();
        self.browser_change_within("POST", path, Some(json(create)?), CREATE)
    }

    /// Show the browser `id`'s window to the owner. Runs on an I/O worker.
    pub fn show_browser(&self, id: &str) -> Result<Detail, Failure> {
        self.browser_change_within("POST", browser_path(id, "/window")?, None, WINDOW)
    }

    /// Keep the browser `id` that is signing in. A Core that takes the chosen
    /// agents' registrations refuses it once one was replaced. Runs on an I/O
    /// worker.
    pub fn save_browser(&self, id: &str, save: &Save) -> Result<Detail, Failure> {
        let body = self.for_registrations(
            json(save)?,
            "browser_grants_registration_v1",
            save.grants.iter().map(|name| {
                (
                    name.as_str(),
                    save.registrations.get(name).map(String::as_str),
                )
            }),
        )?;
        self.browser_change_within(
            "POST",
            browser_path(id, "/save")?,
            Some(body),
            SIGN_IN_FINISH,
        )
    }

    /// Check the browser `id`'s sign-in now. Runs on an I/O worker.
    pub fn check_browser(&self, id: &str) -> Result<Detail, Failure> {
        self.browser_change_within("POST", browser_path(id, "/check")?, None, SIGN_IN_FINISH)
    }

    /// Set what the browser `id`'s holder may do there, as a change to the
    /// policies at `revision`: Core refuses it once they have changed
    /// since. Runs on an I/O worker.
    pub fn set_browser_policies(
        &self,
        id: &str,
        policies: &Policies,
        revision: Option<u64>,
    ) -> Result<Detail, Failure> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(flatten)]
            policies: &'a Policies,
            #[serde(skip_serializing_if = "Option::is_none")]
            expected_revision: Option<u64>,
        }
        let path = browser_path(id, "/policies")?;
        let body = Body {
            policies,
            expected_revision: revision,
        };
        // A stale refusal here is always of the policies, even one that
        // carries no current policies.
        self.browser_change_within("PUT", path, Some(json(&body)?), POLICIES)
            .map_err(|failure| match failure {
                Failure::Stale(_) => Failure::StalePolicies(None),
                other => other,
            })
    }

    /// Set who may use the browser `id` on the site `host`, as a change to
    /// its sites at `revision`: Core refuses it once they have changed
    /// since. A home that takes the registration of the agent `added` with it
    /// refuses it too once that agent was replaced. Runs on an I/O worker.
    pub fn set_browser_site(
        &self,
        id: &str,
        site: &Site,
        revision: Option<u64>,
        added: Option<&Chosen>,
    ) -> Result<Detail, Failure> {
        #[derive(Serialize)]
        struct Body<'a> {
            agents: &'a [String],
            allow_all_agents: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            expected_revision: Option<u64>,
        }
        if site.host.is_empty() {
            return Err(Error::Invalid.into());
        }
        let path = browser_path(id, &format!("/sites/{}", encode(&site.host)))?;
        let body = Body {
            agents: &site.agents,
            allow_all_agents: site.allow_all_agents,
            expected_revision: revision,
        };
        // Only of the agent just chosen: the others had the site already, and
        // `revision` tells whether one of them lost it since.
        let body = self.for_registrations(
            json(&body)?,
            "browser_site_registration_v1",
            added
                .into_iter()
                .map(|agent| (agent.name.as_str(), agent.registration_id.as_deref())),
        )?;
        self.browser_change_within("PUT", path, Some(body), ONE_ORDER)
            .map_err(|failure| match failure {
                Failure::Stale(_) => Failure::StaleSites,
                other => other,
            })
    }

    /// Read the agents' site requests on `machine` (by ID), every machine's
    /// when none. Runs on an I/O worker.
    /// Only open requests (pending or signing in) are asked for; a service
    /// before that filter ignores it and sends them all.
    pub fn browser_requests(&self, machine: Option<&str>) -> Result<Vec<Request>, Error> {
        #[derive(Deserialize)]
        struct Document<'a> {
            #[serde(borrow)]
            items: Vec<&'a RawValue>,
        }
        let path = match machine {
            Some(machine) => format!(
                "/api/browser-requests?state=open&machine={}",
                encode(machine)
            ),
            None => "/api/browser-requests?state=open".to_owned(),
        };
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        successful(&response)?;
        let document: Document =
            serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        Ok(items(&document.items))
    }

    /// Decline the agent's site request `id`. Runs on an I/O worker.
    pub fn decline_browser_request(&self, id: &str) -> Result<(), Failure> {
        self.send_change("DELETE", &request_path("/api/browser-requests", id)?, None)
            .map(drop)
    }

    /// Open a browser's own Chrome window for the owner to sign in to
    /// `to`. Runs on an I/O worker.
    pub fn sign_in_browser(&self, to: &SignInTo) -> Result<Detail, Failure> {
        self.browser_change_within(
            "POST",
            "/api/browser-sign-ins".to_owned(),
            Some(json(to)?),
            SIGN_IN_START,
        )
    }

    /// Done: the owner signed in, so approve the sign-in `id`'s site for
    /// its requester and `complete`'s agents, whose registrations it checks as
    /// [`Self::save_browser`] does. Runs on an I/O worker.
    pub fn complete_sign_in(&self, id: &str, complete: &Complete) -> Result<Detail, Failure> {
        let path = request_path("/api/browser-sign-ins", id)? + "/complete";
        let body = self.for_registrations(
            json(complete)?,
            "browser_grants_registration_v1",
            complete.agents.iter().map(|name| {
                (
                    name.as_str(),
                    complete.registrations.get(name).map(String::as_str),
                )
            }),
        )?;
        self.browser_change_within("POST", path, Some(body), SIGN_IN_FINISH)
    }

    /// Cancel the sign-in `id`, approving nothing. Runs on an I/O worker.
    pub fn cancel_sign_in(&self, id: &str) -> Result<(), Failure> {
        self.send_change_within(
            "DELETE",
            &request_path("/api/browser-sign-ins", id)?,
            None,
            ONE_ORDER,
        )
        .map(drop)
    }

    /// Sign the browser `id` out and delete its Chrome profile. Runs on an
    /// I/O worker.
    pub fn delete_browser(&self, id: &str) -> Result<(), Failure> {
        self.send_change_within("DELETE", &browser_path(id, "")?, None, DELETE)
            .map(drop)
    }

    /// Follow the browsers' and the agents' access changes on the push
    /// stream until `cancel` is stopped, calling `changed` with each. No cursor is kept: a stream that
    /// is opened again starts with [`Change::Read`].
    ///
    /// A service without the stream is `Unsupported`. A stream that ends
    /// while live is an error. Blocks its caller, which is an I/O worker
    /// of its own, waking directly on `cancel` without idle polling.
    pub fn watch_access_with_cancel(
        &self,
        cancel: &crate::StreamCancel,
        changed: &mut dyn FnMut(Change),
    ) -> Result<(), Error> {
        self.watch_frames(
            "/api/stream?kinds=browser.changed,browser.request.changed,agent.access,resync",
            cancel,
            &mut |kind, data| {
                if let Some(change) = change(kind, data) {
                    changed(change);
                }
            },
        )
    }

    fn browser_change_within(
        &self,
        method: &'static str,
        path: String,
        body: Option<serde_json::Value>,
        wait: Duration,
    ) -> Result<Detail, Failure> {
        detail(&self.send_change_within(method, &path, body, wait)?)
    }
}

/// The route of the browser `id`, followed by `rest`.
fn browser_path(id: &str, rest: &str) -> Result<String, Error> {
    if id.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(format!("/api/browsers/{}{rest}", encode(id)))
}

/// The route of the item `id` under `base`.
fn request_path(base: &str, id: &str) -> Result<String, Error> {
    if id.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(format!("{base}/{}", encode(id)))
}

fn json(body: &impl Serialize) -> Result<serde_json::Value, Error> {
    serde_json::to_value(body).map_err(|_| Error::Invalid)
}

/// A browser's detail from a reply, or Core's refusal.
fn detail(response: &local::Response) -> Result<Detail, Failure> {
    super::access::refusal(response)?;
    Ok(read(&response.body).ok_or(Error::Invalid)?)
}

fn read<T: DeserializeOwned>(body: &[u8]) -> Option<T> {
    serde_json::from_slice(body).ok()
}

/// Items of a list, each read on its own: one that cannot be read is left
/// out.
fn items<T: DeserializeOwned>(raw: &[&RawValue]) -> Vec<T> {
    raw.iter()
        .filter_map(|item| serde_json::from_str(item.get()).ok())
        .collect()
}

fn decode_browsers(body: &[u8]) -> Option<Browsers> {
    #[derive(Deserialize)]
    struct Document<'a> {
        #[serde(borrow)]
        items: Vec<&'a RawValue>,
    }
    let document: Document = serde_json::from_slice(body).ok()?;
    let decoded_items = items(&document.items);
    let incomplete = decoded_items.len() != document.items.len();
    Some(Browsers {
        items: decoded_items,
        incomplete,
    })
}

fn decode_sessions(body: &[u8]) -> Option<SessionPage> {
    #[derive(Deserialize)]
    struct Document<'a> {
        #[serde(borrow)]
        items: Vec<&'a RawValue>,
        #[serde(default)]
        has_more: bool,
        #[serde(default)]
        next_before: Option<i64>,
    }
    let document: Document = serde_json::from_slice(body).ok()?;
    Some(SessionPage {
        items: items(&document.items),
        has_more: document.has_more,
        next_before: document.next_before,
    })
}

/// What a frame of `kind` with `data` changes; none for a kind that changes
/// nothing shown. A change that can't be read asks for a read instead.
pub(super) fn change(kind: &[u8], data: &[u8]) -> Option<Change> {
    #[derive(Deserialize)]
    struct Changed {
        id: String,
        machine: String,
        change: Kind,
        #[serde(default)]
        browser: Option<Browser>,
    }
    #[derive(Deserialize)]
    struct AccessChanged {
        agent: String,
        revision: u64,
    }
    Some(match kind {
        b"hello" | b"resync" => Change::Read,
        b"browser.changed" => {
            read::<Changed>(data).map_or(Change::Read, |changed| Change::Changed {
                id: changed.id,
                machine: changed.machine,
                kind: changed.change,
                browser: changed.browser.map(Box::new),
            })
        }
        b"browser.request.changed" => {
            #[derive(Deserialize)]
            struct RequestsChanged {
                machine: String,
            }
            read::<RequestsChanged>(data).map_or(Change::Read, |changed| Change::Requests {
                machine: changed.machine,
            })
        }
        b"agent.access" => {
            read::<AccessChanged>(data).map_or(Change::Read, |changed| Change::Access {
                agent: changed.agent,
                revision: changed.revision,
            })
        }
        _ => return None,
    })
}
