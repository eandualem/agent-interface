//! Setting up the profile's GitHub App and signing the owner in to GitHub,
//! on the profile home's own service. `GET`, `POST /api/github/bot-setup`
//! and `DELETE /api/github/bot-setup/{id}` read, start and cancel the one
//! App setup attempt; `PUT /api/github/bot-setup/{id}/installation` confirms
//! the installation under the preview the person saw; `POST
//! /api/github/bot-setup/verify` checks what one agent can do in some
//! repositories. `POST /api/github/sign-in` and `GET
//! /api/github/sign-in/{id}` sign the owner in with GitHub's device flow.
//! `github.bot_setup.changed` on the push stream asks to read the attempt
//! again.
//!
//! All of it needs the owner's `secret.manage`, on the home machine only.
//! Core itself takes an existing App's key and every browser return:
//! no key, path, token or callback passes through this app.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, value::RawValue};

use super::{Connection, Error, github_identity::Identity, successful};
use crate::{RESPONSE_LIMIT, transport::local, views::encode};

const SETUP: &str = "/api/github/bot-setup";
const VERIFY: &str = "/api/github/bot-setup/verify";
const SIGN_IN: &str = "/api/github/sign-in";
/// Repositories one start or check may name.
const REPOSITORIES: usize = 32;

/// Why something went wrong, for the person: a code to map to the app's
/// words, and Core's own message for a code the app doesn't know.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Problem {
    /// Such as `app_suspended`.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub code: String,
    /// Core's own words.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub message: String,
}

/// Where one App setup attempt has got to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    /// Core's page waits to be opened, before `expires_at`.
    Registering,
    /// The App is registered and waits to be installed.
    AwaitingInstallation,
    /// An organization's admin has yet to approve the installation.
    PendingAdmin,
    /// Installations found: the person reviews them and confirms.
    ChoosingInstallation,
    /// The home is verifying the confirmed installation.
    Verifying,
    /// Verified and in use.
    Connected,
    /// The browser step ran out of time, or the home restarted during it.
    Expired,
    /// The person cancelled it.
    Cancelled,
    /// It failed; its problem says why.
    Failed,
    /// A state this version doesn't know.
    #[serde(other)]
    Unknown,
}

/// Where the App comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// A new private App, registered on GitHub from Core's page.
    Create,
    /// An App that exists, whose ID and key the person gives Core's own
    /// page.
    Existing,
    /// The App already configured, verified again in place.
    Configured,
    /// A source this version doesn't know; never sent.
    #[serde(other)]
    Unknown,
}

/// One permission the App asks for or was granted, and why.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Permission {
    /// Such as `contents`.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub name: String,
    /// What a new App asks for; none for an optional one left off.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub requested_level: Option<String>,
    /// What an installation was actually granted.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub granted_level: Option<String>,
    /// Why, or the warning to show before it is asked for.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub why: String,
    /// GitHub grants it to every App.
    #[serde(default, deserialize_with = "flag")]
    pub automatic: bool,
    /// Off unless the person turns it on.
    #[serde(default, deserialize_with = "flag")]
    pub optional: bool,
}

/// One installation of the App on an account.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Installation {
    /// GitHub's ID for it.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub id: Option<u64>,
    /// What confirming it sends back; opaque.
    #[serde(rename = "ref", deserialize_with = "non_empty_string")]
    pub reference: String,
    /// The account it is installed on.
    #[serde(deserialize_with = "non_empty_string")]
    pub account: String,
    /// `user` or `organization`.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub account_type: Option<String>,
    /// `all` or `selected`.
    #[serde(deserialize_with = "repository_selection")]
    pub repository_selection: String,
    /// How many repositories it covers, when known.
    #[serde(default)]
    pub repository_count: Option<u64>,
    /// Some of them, as `owner/name`.
    #[serde(default, deserialize_with = "optional_strings")]
    pub repositories: Vec<String>,
    /// `repositories` lists fewer than it covers.
    pub truncated: bool,
    /// GitHub suspended this installation.
    pub suspended: bool,
    /// Where it is configured on GitHub; see [`github_page`].
    #[serde(default, deserialize_with = "crate::lenient")]
    pub configure_url: Option<String>,
    /// The installation this attempt confirmed or verified. Agents are
    /// served by every eligible installation, by repository, not by this.
    #[serde(default, deserialize_with = "flag")]
    pub selected: bool,
    /// What it was actually granted.
    #[serde(default, deserialize_with = "items")]
    pub permissions: Vec<Permission>,
}

/// Who an agent acts as on GitHub, before or after a change.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Acting {
    /// None when it had no credential to act with (`"mode": null`).
    #[serde(deserialize_with = "required_option")]
    pub mode: Option<super::github_identity::Mode>,
    /// Whether it was the profile's default or the agent's own.
    pub source: super::github_identity::Source,
    /// The account it acts as.
    #[serde(default)]
    pub login: Option<String>,
}

/// One agent a change would move, by registration.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Affected {
    /// The agent's name.
    #[serde(deserialize_with = "non_empty_string")]
    pub name: String,
    /// The registration it is matched by, 32 lowercase hex digits.
    #[serde(deserialize_with = "canonical_id_string")]
    pub registration_id: String,
    /// Who it acts as now.
    #[serde(deserialize_with = "strict_object")]
    pub before: Acting,
    /// Who it would act as.
    #[serde(deserialize_with = "strict_object")]
    pub after: Acting,
    /// Granted here but no installation covers them: known gaps.
    #[serde(default)]
    pub uncovered_repositories: Vec<String>,
    /// Couldn't be checked; neither a loss nor a grant.
    #[serde(default)]
    pub unknown_repositories: Vec<String>,
}

/// What confirming would change, at the revision the person confirms.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Preview {
    /// What confirming sends back, so a preview that moved is refused.
    pub revision: u64,
    /// The agents it moves.
    #[serde(deserialize_with = "strict_objects")]
    pub affected_agents: Vec<Affected>,
}

/// Whether the App reaches a repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Covered {
    /// An installation reaches it.
    Covered,
    /// No installation reaches it.
    Uncovered,
    /// Couldn't be told, or a value this version doesn't know.
    #[serde(other)]
    Unknown,
}

/// The App's reach in one repository the attempt was asked to check.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RepositoryCheck {
    /// As `owner/name`.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub repo: String,
    /// Whether the App reaches it.
    #[serde(default = "unknown", deserialize_with = "covered")]
    pub covered: Covered,
    /// The account whose installation reaches it.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub installation_account: Option<String>,
    /// `authenticated_read`, `unavailable` or `failed`.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub verification: Option<String>,
    /// Why it couldn't be told.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub problem: Option<Problem>,
}

/// The App setup attempt, as the home holds it now.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Setup {
    /// Its ID, 32 lowercase hex digits.
    #[serde(deserialize_with = "canonical_id_string")]
    pub id: String,
    /// Where it has got to.
    pub state: SetupState,
    /// Where the App comes from.
    #[serde(default = "unknown_source", deserialize_with = "source")]
    pub source: Source,
    /// The account that owns the App.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub app_owner: Option<String>,
    /// The account to install it on.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub target_account: Option<String>,
    /// The App's bot account.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub bot_login: Option<String>,
    /// The App's page on GitHub.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub app_url: Option<String>,
    /// The page to open next, on the home; see [`Setup::action_url`].
    #[serde(default, deserialize_with = "crate::lenient")]
    action_url: Option<String>,
    /// Until when the browser step can be taken, in RFC 3339.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub expires_at: Option<String>,
    /// The account an installation was found or verified on.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub installation_account: Option<String>,
    /// A GitHub page to send an organization's admin, while one has to
    /// approve; see [`Setup::approval_url`].
    #[serde(default, deserialize_with = "crate::lenient")]
    approval_url: Option<String>,
    /// When the connection was last verified, in RFC 3339.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub verified_at: Option<String>,
    /// What a new App asks for, and why.
    #[serde(default, deserialize_with = "items")]
    pub permissions: Vec<Permission>,
    /// Every installation found, or `None` when absent or incomplete/malformed.
    #[serde(default, deserialize_with = "lenient_strict_objects")]
    pub installations: Option<Vec<Installation>>,
    /// What confirming would change.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub preview: Option<Preview>,
    /// `all_eligible_installations`: every eligible installation serves
    /// agents, by repository.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub coverage: Option<String>,
    /// Its reach in the repositories it was asked to check.
    #[serde(default, deserialize_with = "items")]
    pub repository_checks: Vec<RepositoryCheck>,
    /// Why it is stuck or failed.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub problem: Option<Problem>,
}

impl Setup {
    /// The page to open next, only when it is Core's own page on this
    /// machine or a page on GitHub.
    pub fn action_url(&self) -> Option<&str> {
        self.action_url
            .as_deref()
            .filter(|url| local_page(url) || github_page(url))
    }

    /// The page for an organization's admin, only when it is on GitHub.
    pub fn approval_url(&self) -> Option<&str> {
        self.approval_url.as_deref().filter(|url| github_page(url))
    }
}

/// What starts an App setup attempt. Options that don't apply to the
/// source are left out, as Core refuses them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    /// Where the App comes from.
    pub source: Source,
    /// Replace the App already configured; the person confirms it first.
    pub replace: bool,
    /// The account to install on; none for a configured App.
    pub target_account: Option<String>,
    /// Up to 32 repositories, as `owner/name`, to check the App reaches.
    pub check_repositories: Vec<String>,
    /// A new App asks to write Actions.
    pub actions_write: bool,
    /// A new App asks to write workflow files.
    pub workflows_write: bool,
}

/// One agent's reach in the repositories it was checked in.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Verified {
    /// The agent checked.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub agent: String,
    /// The registration it was checked under.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub registration_id: String,
    /// Its mode on GitHub.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub mode: Option<super::github_identity::Mode>,
    /// The account it acts as.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub login: Option<String>,
    /// When it was checked, in RFC 3339.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub checked_at: Option<String>,
    /// Each repository checked.
    #[serde(default, deserialize_with = "items")]
    pub repositories: Vec<RepositoryReach>,
}

/// What GitHub and the gate say of one action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    /// Allowed.
    Granted,
    /// Refused.
    Denied,
    /// Couldn't be told, or a value this version doesn't know.
    #[serde(other)]
    Unknown,
}

/// What one agent can do in one repository.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RepositoryReach {
    /// As `owner/name`.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub repo: String,
    /// The grant here: `none`, `read`, `read_issues` or `write`.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub local_access: Option<String>,
    /// Whether the App reaches it.
    #[serde(default = "unknown", deserialize_with = "covered")]
    pub covered: Covered,
    /// The account whose installation reaches it.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub installation_account: Option<String>,
    /// `authenticated_read`, `unavailable`, `failed` or `no_local_grant`.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub verification: Option<String>,
    /// Each action, such as `push`; one whose evidence doesn't read is left
    /// out.
    #[serde(default, deserialize_with = "entries")]
    pub actions: BTreeMap<String, Evidence>,
    /// Why a denied action is denied: `local_grant`, `app_permission`,
    /// `installation` or `provider`.
    #[serde(default, deserialize_with = "entries")]
    pub denied_by: BTreeMap<String, String>,
    /// Why it couldn't be told.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub problem: Option<Problem>,
}

/// Where the owner's GitHub sign-in has got to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInState {
    /// The code waits to be entered on GitHub.
    Pending,
    /// Signed in and saved.
    Connected,
    /// Refused on GitHub; nothing saved.
    Refused,
    /// The code ran out; nothing saved.
    Expired,
    /// It failed; its problem says why, and nothing was saved.
    Failed,
    /// A state this version doesn't know.
    #[serde(other)]
    Unknown,
}

/// The account a sign-in saved.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Account {
    /// Its GitHub login.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub login: String,
    /// The scopes GitHub granted.
    #[serde(default, deserialize_with = "crate::lenient_strings")]
    pub scopes: Vec<String>,
}

/// Whether the saved account can read one repository.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Readable {
    /// As `owner/name`.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub repository: String,
    /// `readable`, `sso_required` or another the app doesn't know.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub state: String,
    /// GitHub's page to approve the organization's sign-in; see
    /// [`Readable::action_url`].
    #[serde(default, deserialize_with = "crate::lenient")]
    action_url: Option<String>,
}

impl Readable {
    /// The GitHub page that lets the account read it, only when it is on
    /// GitHub.
    pub fn action_url(&self) -> Option<&str> {
        self.action_url.as_deref().filter(|url| github_page(url))
    }
}

/// One sign-in of the owner to GitHub.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SignIn {
    /// Its ID.
    pub id: String,
    /// Where it has got to.
    pub state: SignInState,
    /// The code to enter on GitHub.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub user_code: Option<String>,
    /// Where to enter it; see [`SignIn::verification_uri`].
    #[serde(default, deserialize_with = "crate::lenient")]
    verification_uri: Option<String>,
    /// Until when the code can be entered, in RFC 3339.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub expires_at: Option<String>,
    /// The scopes it asks GitHub for.
    #[serde(default, deserialize_with = "crate::lenient_strings")]
    pub requested_scopes: Vec<String>,
    /// The agents saving it would move, to show before the code.
    #[serde(default, deserialize_with = "strict_objects")]
    pub affected_agents: Vec<Affected>,
    /// The account saved, once connected.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub account: Option<Account>,
    /// `in_use` once saved.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub activation: Option<String>,
    /// Whether the account can read the repositories it was asked to check.
    #[serde(default, deserialize_with = "items")]
    pub repository_access: Vec<Readable>,
    /// Why it was refused, expired or failed.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub problem: Option<Problem>,
    /// Who agents act as now, when the credentials changed while it waited.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub current_identity: Option<Identity>,
}

impl SignIn {
    /// Where to enter the code, only when it is on GitHub.
    pub fn verification_uri(&self) -> Option<&str> {
        self.verification_uri
            .as_deref()
            .filter(|url| github_page(url))
    }
}

/// The machine to go to for something only the profile's home does.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct HomeMachine {
    /// Its machine ID.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub id: String,
    /// Its name, as shown.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub name: Option<String>,
}

/// The App already configured, as far as Core knows it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Existing {
    /// Its bot account.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub bot_login: Option<String>,
    /// The account it is installed on.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub installation_account: Option<String>,
}

/// Core's refusal, with what the person can do next.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Refusal {
    /// Its HTTP status.
    #[serde(skip)]
    pub status: u16,
    /// Such as `forbidden`, `outside_authority`, `conflict` or
    /// `unavailable`.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub code: String,
    /// Written for the person.
    #[serde(default, deserialize_with = "crate::lenient_string")]
    pub message: String,
    /// Such as `home_only`, `credential_exists`, `attempt_conflict`,
    /// `preview_changed` or `sign_in_pending`.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub reason: Option<String>,
    /// Where to go instead, for `home_only`.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub home_machine: Option<HomeMachine>,
    /// The attempt as it is now, for an App setup conflict.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub current: Option<Box<Setup>>,
    /// The App that would be replaced.
    #[serde(default, deserialize_with = "crate::lenient_object")]
    pub existing: Option<Existing>,
    /// The option to leave out, for `invalid_request`.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub field: Option<String>,
    /// The setting Core needs, for `unavailable`.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub setting: Option<String>,
    /// The sign-in already pending.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub sign_in_id: Option<String>,
}

/// Why a setup or sign-in call didn't come through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Core refused it and said why.
    Refused(Box<Refusal>),
    /// The connection failed, or Core gave no reason.
    Connection(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Connection(error)
    }
}

/// Core's own page on this machine: plain HTTP on a loopback address
/// with a port named.
fn local_page(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let port = ["127.0.0.1:", "[::1]:"]
        .iter()
        .find_map(|host| authority.strip_prefix(host));
    port.is_some_and(|port| {
        !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
    })
}

/// A page on GitHub itself: HTTPS on `github.com`, with no user or port.
pub fn github_page(url: &str) -> bool {
    url.strip_prefix("https://github.com")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
}

impl Connection {
    /// The App setup attempt; none before the first. Runs on an I/O worker.
    pub fn bot_setup(&self) -> Result<Option<Setup>, Failure> {
        let response = self.response(SETUP, None, RESPONSE_LIMIT)?;
        if response.status == 404 {
            return Ok(None);
        }
        refusal(&response)?;
        Ok(decode(&response.body).map(Some)?)
    }

    /// Start an App setup attempt, or verify the configured App again.
    /// Runs on an I/O worker.
    pub fn start_bot_setup(&self, start: &Start) -> Result<Setup, Failure> {
        if start.source == Source::Unknown || start.check_repositories.len() > REPOSITORIES {
            return Err(Error::Invalid.into());
        }
        let mut body = json!({
            "source": start.source,
            "replace": start.replace,
            "check_repositories": start.check_repositories,
        });
        if start.source != Source::Configured
            && let Some(account) = &start.target_account
        {
            body["target_account"] = account.as_str().into();
        }
        if start.source == Source::Create {
            body["actions_write"] = start.actions_write.into();
            body["workflows_write"] = start.workflows_write.into();
        }
        let response = self.setup_change("POST", SETUP, Some(body))?;
        Ok(decode(&response.body)?)
    }

    /// Cancel the attempt `id`; a connected App stays. Runs on an I/O
    /// worker.
    pub fn cancel_bot_setup(&self, id: &str) -> Result<Setup, Failure> {
        let response = self.setup_change("DELETE", &attempt(id)?, None)?;
        Ok(decode_setup(&response.body, Some(id))?)
    }

    /// Confirm the installation `reference` for the attempt `id`, under the
    /// preview at `revision` the person saw; a preview that moved since is
    /// refused with the attempt as it is now. Runs on an I/O worker.
    pub fn confirm_installation(
        &self,
        id: &str,
        reference: &str,
        revision: u64,
    ) -> Result<Setup, Failure> {
        let path = format!("{}/installation", attempt(id)?);
        let body = json!({ "ref": reference, "preview_revision": revision });
        let response = self.setup_change("PUT", &path, Some(body))?;
        Ok(decode_setup(&response.body, Some(id))?)
    }

    /// Check what the agent `name` can do in one to 32 repositories. Runs
    /// on an I/O worker.
    pub fn verify_github(&self, name: &str, repositories: &[String]) -> Result<Verified, Failure> {
        if !crate::valid_agent(name) || repositories.is_empty() || repositories.len() > REPOSITORIES
        {
            return Err(Error::Invalid.into());
        }
        let body = json!({ "agent": name, "repositories": repositories });
        let response = self.setup_change("POST", VERIFY, Some(body))?;
        Ok(decode(&response.body)?)
    }

    /// Start signing the owner in to GitHub, replacing a stored credential
    /// only with `replace`, and checking up to 32 repositories once signed
    /// in. Runs on an I/O worker.
    pub fn start_github_sign_in(
        &self,
        replace: bool,
        check_repositories: &[String],
    ) -> Result<SignIn, Failure> {
        if check_repositories.len() > REPOSITORIES {
            return Err(Error::Invalid.into());
        }
        let body = json!({ "replace": replace, "check_repositories": check_repositories });
        let response = self.setup_change("POST", SIGN_IN, Some(body))?;
        Ok(decode_sign_in(&response.body, None)?)
    }

    /// The sign-in `id` as it is now. Runs on an I/O worker.
    pub fn github_sign_in(&self, id: &str) -> Result<SignIn, Failure> {
        if !is_canonical_id(id) {
            return Err(Error::Invalid.into());
        }
        let response = self.response(&format!("{SIGN_IN}/{}", encode(id)), None, RESPONSE_LIMIT)?;
        refusal(&response)?;
        Ok(decode_sign_in(&response.body, Some(id))?)
    }

    pub(super) fn setup_change(
        &self,
        method: &'static str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<local::Response, Failure> {
        let body = body
            .map(|body| serde_json::to_vec(&body))
            .transpose()
            .map_err(|_| Error::Invalid)?;
        let response = self.write(method, path, body, None)?;
        refusal(&response)?;
        Ok(response)
    }
}

fn attempt(id: &str) -> Result<String, Error> {
    if !is_canonical_id(id) {
        return Err(Error::Invalid);
    }
    Ok(format!("{SETUP}/{}", encode(id)))
}

fn decode<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Error> {
    std::str::from_utf8(body)
        .ok()
        .filter(|_| crate::within_depth(body))
        .and_then(crate::object)
        .ok_or(Error::Invalid)
}

fn decode_setup(body: &[u8], expected_id: Option<&str>) -> Result<Setup, Error> {
    let setup: Setup = decode(body)?;
    if expected_id.is_some_and(|expected| setup.id != expected) {
        return Err(Error::Invalid);
    }
    Ok(setup)
}

fn is_canonical_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn decode_sign_in(body: &[u8], expected_id: Option<&str>) -> Result<SignIn, Error> {
    let sign_in: SignIn = decode(body)?;
    if !is_canonical_id(&sign_in.id) || expected_id.is_some_and(|expected| sign_in.id != expected) {
        return Err(Error::Invalid);
    }
    if sign_in.state == SignInState::Pending
        && (sign_in
            .user_code
            .as_deref()
            .is_none_or(|code| code.trim().is_empty())
            || sign_in.verification_uri().is_none())
    {
        return Err(Error::Invalid);
    }
    Ok(sign_in)
}

fn non_empty_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = String::deserialize(d)?;
    if value.trim().is_empty() {
        return Err(serde::de::Error::custom("empty string"));
    }
    Ok(value)
}

fn canonical_id_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = String::deserialize(d)?;
    if !is_canonical_id(&value) {
        return Err(serde::de::Error::custom("expected 32 lowercase hex digits"));
    }
    Ok(value)
}

fn required_option<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d)
}

fn strict_object<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let raw = <Box<RawValue> as Deserialize>::deserialize(d)?;
    if !raw.get().trim_start().starts_with('{') {
        return Err(serde::de::Error::custom("expected JSON object"));
    }
    serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)
}

fn strict_objects<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let raw = <Box<RawValue> as Deserialize>::deserialize(d)?;
    let items =
        serde_json::from_str::<Vec<&RawValue>>(raw.get()).map_err(serde::de::Error::custom)?;
    items
        .into_iter()
        .map(|item| {
            if !item.get().trim_start().starts_with('{') {
                return Err(serde::de::Error::custom("expected JSON object"));
            }
            serde_json::from_str(item.get()).map_err(serde::de::Error::custom)
        })
        .collect()
}

fn refusal(response: &local::Response) -> Result<(), Failure> {
    if (200..300).contains(&response.status) {
        return Ok(());
    }
    #[derive(Deserialize)]
    struct Body<'a> {
        #[serde(borrow)]
        detail: &'a RawValue,
    }
    let refused = serde_json::from_slice::<Body>(&response.body)
        .ok()
        .and_then(|body| crate::object::<Refusal>(body.detail.get()));
    match refused {
        // One without a message still says where to go or which field: it
        // is kept for those, and worded by whoever shows it.
        Some(mut refusal)
            if !refusal.message.trim().is_empty()
                || refusal.reason.is_some()
                || refusal.field.is_some() =>
        {
            refusal.status = response.status;
            Err(Failure::Refused(Box::new(refusal)))
        }
        _ => Err(successful(response).unwrap_err().into()),
    }
}

/// For `deserialize_with`: a list whose items that don't decode are left
/// out, and a value that isn't a list reads as empty.
fn items<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let raw = <Box<RawValue> as Deserialize>::deserialize(deserializer)?;
    Ok(serde_json::from_str::<Vec<&RawValue>>(raw.get())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| crate::object(item.get()))
        .collect())
}

/// For `deserialize_with`: a list where every item must decode as a strict JSON
/// object, or `None` when the field is `null` or any entry is malformed.
fn lenient_strict_objects<'de, D, T>(d: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let raw = <Box<RawValue> as Deserialize>::deserialize(d)?;
    let trimmed = raw.get().trim_start();
    if trimmed == "null" {
        return Ok(None);
    }
    let Ok(items) = serde_json::from_str::<Vec<&RawValue>>(trimmed) else {
        return Ok(None);
    };
    let parsed = items
        .into_iter()
        .map(|item| {
            if !item.get().trim_start().starts_with('{') {
                return Err(());
            }
            serde_json::from_str::<T>(item.get()).map_err(|_| ())
        })
        .collect::<Result<Vec<T>, ()>>();
    Ok(parsed.ok())
}

/// For `deserialize_with`: a required `repository_selection` (`"all"` or
/// `"selected"`), failing on missing, null, unknown, or blank values.
fn repository_selection<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = String::deserialize(d)?;
    if matches!(value.as_str(), "all" | "selected") {
        Ok(value)
    } else {
        Err(serde::de::Error::custom("expected \"all\" or \"selected\""))
    }
}

/// For `deserialize_with`: an optional list of non-empty strings (`null` reads
/// as empty), failing on non-array values, non-string elements, or blank items.
fn optional_strings<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let values = Option::<Vec<String>>::deserialize(d)?.unwrap_or_default();
    if values.iter().any(|value| value.trim().is_empty()) {
        return Err(serde::de::Error::custom("empty repository name"));
    }
    Ok(values)
}

fn flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(crate::lenient(d)?.unwrap_or_default())
}

fn unknown() -> Covered {
    Covered::Unknown
}

fn covered<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Covered, D::Error> {
    Ok(crate::lenient(d)?.unwrap_or(Covered::Unknown))
}

fn unknown_source() -> Source {
    Source::Unknown
}

fn source<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Source, D::Error> {
    Ok(crate::lenient(d)?.unwrap_or(Source::Unknown))
}

/// For `deserialize_with`: an object whose values that don't decode are
/// left out, and a value that isn't an object reads as empty.
fn entries<'de, D, T>(d: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let raw: Option<BTreeMap<String, Box<RawValue>>> = crate::lenient(d)?;
    Ok(raw
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(key, value)| Some((key, serde_json::from_str(value.get()).ok()?)))
        .collect())
}

#[cfg(test)]
mod tests;
