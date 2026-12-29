//! Agent Interface Core profiles: explicit discovery and a pinned local connection.

use std::{
    fmt,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

pub mod access;
pub mod agent_browser;
mod answers;
pub mod browsers;
pub mod commands;
pub mod conversations;
pub mod files;
pub mod github_identity;
pub mod github_setup;
pub mod home_move;
pub mod operations;

use serde::Deserialize;

pub mod join_requests;
mod lists;
pub mod machine_settings;
pub mod machines;
pub mod peers;
pub mod presence;
pub mod preview_browser;
pub mod reviews;
pub mod runs;
pub mod runtime_accounts;
pub mod runtime_catalog;
pub mod runtime_context;
pub mod sandbox;
pub mod secrets;
mod served;
pub mod setup;
pub mod sharing;
pub mod ssh;
pub(crate) mod stream;
pub mod swarm_preflight;
pub mod terminal;
pub mod unused;
mod videos;
pub mod workspace;

pub use lists::ListChange;
pub use stream::Change;

use crate::{RESPONSE_LIMIT, Snapshot, transport::local};

/// Allow omission, but require the declared type for a supplied field.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    json: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(json).map(Some)
}

/// A served profile. Display names are not identity.
/// The Rust service has no installation or generation of its own: for its profiles
/// both of those fields hold the machine's ID, which stays the same across restarts.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Identity {
    /// Stable profile.
    pub profile_id: String,
    /// The machine ID used in profile-scoped view keys.
    pub installation_id: String,
    /// The same machine ID in the lifecycle component of those keys.
    pub lifecycle_id: String,
}

/// A bounded failure category; provider prose and credentials are never retained.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Malformed, oversized or inconsistent discovery/identity data.
    Invalid,
    /// The service returned an unsupported version or profile state.
    Unsupported,
    /// Provisioning is incomplete or failed.
    NotReady,
    /// The local endpoint could not be reached safely.
    Unavailable,
    /// The authenticated provider requires a complete binding.
    BindingRequired,
    /// The expected instance or tmux source does not match.
    BindingMismatch,
    /// The agent's durable registration is no longer the expected one.
    RegistrationChanged,
    /// The profile's home is moving to another machine, or this machine still
    /// follows it there. Nothing was taken.
    HomeMoving {
        /// The whole seconds, at least one, after which to try again.
        retry_after: u64,
    },
    /// The profile's home moved, and this machine can't follow it by itself.
    /// Nothing was taken, and trying again here does not help.
    HomeMoved,
    /// Another HTTP refusal, retaining only its status.
    Refused(u16),
    /// The service is older than [`MINIMUM_CORE`]; it holds the version it reported.
    Outdated(ReportedVersion),
    /// The service reported no version this app can read.
    VersionUnknown,
    /// The earlier Agent Interface Core, which speaks protocol 1, listed the
    /// profiles. Its `agent-interface upgrade` doesn't reach protocol 2: it is
    /// replaced instead.
    Earlier,
}

impl Error {
    /// Whether this answer to a write says that Core took nothing of it. Of an
    /// earlier try of the same request it says nothing: that one stays unknown.
    pub fn nothing_was_taken(self) -> bool {
        self.refuses_any_request()
    }

    /// Whether any request can be refused so, whatever it asks for: it says
    /// nothing of the one thing asked for, so a read made of several fails whole
    /// and never takes that thing for missing.
    pub(crate) fn refuses_any_request(self) -> bool {
        matches!(self, Self::BindingRequired | Self::BindingMismatch) || self.home_is_away()
    }

    /// What to say of a refused write because the profile's home moves or has moved;
    /// none for any other error.
    pub fn home_refusal(self) -> Option<&'static str> {
        match self {
            Self::HomeMoving { .. } => Some(
                "The profile\u{2019}s home is moving to another machine, so this didn\u{2019}t go \
                 through. Try again once it has moved.",
            ),
            Self::HomeMoved => Some(
                "The profile\u{2019}s home is on another machine now, and this one can\u{2019}t \
                 follow it by itself. This didn\u{2019}t go through.",
            ),
            _ => None,
        }
    }

    /// As [`Self::home_refusal`], of a repeat after a try whose reply was lost.
    /// Nothing was taken of the repeat; of the try before it that isn't known.
    pub fn home_repeated(self) -> Option<&'static str> {
        match self {
            Self::HomeMoving { .. } => Some(
                "The profile\u{2019}s home is moving to another machine. It isn\u{2019}t known \
                 yet whether the earlier try went through. Try again once it has moved.",
            ),
            Self::HomeMoved => Some(
                "The profile\u{2019}s home is on another machine now, and this one can\u{2019}t \
                 follow it by itself. It isn\u{2019}t known whether the earlier try went through.",
            ),
            _ => None,
        }
    }

    /// As [`Self::home_refusal`], of something the person asked to see, which
    /// is not read again by itself.
    pub fn home_unread(self) -> Option<&'static str> {
        match self {
            Self::HomeMoving { .. } => Some(
                "The profile\u{2019}s home is moving to another machine, so this can\u{2019}t be \
                 shown now. Try again once it has moved.",
            ),
            Self::HomeMoved => Some(
                "The profile\u{2019}s home is on another machine now, and this one can\u{2019}t \
                 follow it by itself. This can\u{2019}t be shown here.",
            ),
            _ => None,
        }
    }

    /// Whether the profile's home moves or has moved. The profile's own line says
    /// that, so a read refused for it changes nothing in a view: what was read
    /// before stays, and no error is shown beside it.
    pub fn home_is_away(self) -> bool {
        self.home_refusal().is_some()
    }

    /// Core's code for a [`Self::home_refusal`].
    pub(crate) fn home_code(self) -> Option<&'static str> {
        match self {
            Self::HomeMoving { .. } => Some("home_moving"),
            Self::HomeMoved => Some("home_moved"),
            _ => None,
        }
    }
}

/// The lowest Agent Interface Core version this app works with, compared with the
/// `version` the service reports from `GET /health`: 0.5.6. Agent Interface Core
/// and Agent Interface release with matching versions, and each app works
/// with the Agent Interface Core of its own release or newer.
pub const MINIMUM_CORE: semver::Version = semver::Version::new(0, 5, 6);

/// A version a service reported, kept as its text so [`Error`] stays `Copy`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ReportedVersion {
    text: [u8; 64],
    len: u8,
}

impl ReportedVersion {
    /// `None` when its text does not fit, so it is reported as unknown.
    fn new(version: &semver::Version) -> Option<Self> {
        let version = version.to_string();
        let mut text = [0; 64];
        text.get_mut(..version.len())?
            .copy_from_slice(version.as_bytes());
        Some(Self {
            text,
            len: version.len() as u8,
        })
    }

    /// The version as the service reported it, such as `0.0.9`.
    pub(crate) fn as_str(&self) -> &str {
        // Only whole version text is stored, so it is always valid UTF-8.
        std::str::from_utf8(&self.text[..usize::from(self.len)]).unwrap_or_default()
    }
}

impl fmt::Display for ReportedVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for ReportedVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

/// Why a skill or document was not added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddError {
    /// The provider's reason, to show the person.
    Refused(String),
    /// The connection failed, or the provider gave no reason.
    Connection(Error),
    /// The provider refused it for want of Pro: on this feature.
    NeedsPro(crate::pro::Feature),
}

impl From<Error> for AddError {
    fn from(error: Error) -> Self {
        Self::Connection(error)
    }
}

/// A skill now in the profile's store.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AddedSkill {
    /// The name it has in the store.
    pub name: String,
    /// What did not happen although the skill was added.
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Whether the service serves the profile, independent of its agents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Served; still requires an authenticated identity handshake.
    Ready,
    /// The service could not start serving it.
    Failed,
    /// Kept but not served without Pro. Nothing in it is deleted.
    Locked,
}

/// Discovery metadata. `Ready` describes the listing, not a verified connection.
#[derive(Clone, Debug)]
pub struct Item {
    /// Stable profile identity, never inferred from its name.
    pub profile_id: String,
    /// Human-readable label, not request authority.
    pub display_name: String,
    /// Whether a connection binding is present.
    pub state: State,
    /// Why the service does not serve the profile: its own sentence for a
    /// person, shown as given. Its wording may change at any time.
    pub reason: Option<String>,
    /// The same, as the service's stable code, for logs.
    pub failure: Option<Failure>,
    /// Whose accounts the profile's agents use.
    pub accounts: Accounts,
    /// Whether this machine is the profile's home; none where the service
    /// doesn't say.
    pub home: Option<bool>,
    /// The service says that nobody used it: only then can it be removed
    /// ([`unused`]). False where it doesn't say, as in doubt.
    pub unused: bool,
    /// Nobody used it, but this stands in the way of removing it, and all of it
    /// passes by itself. Empty where the service doesn't say, or names anything
    /// this app doesn't know: the profile is used then.
    pub in_the_way: Vec<unused::InTheWay>,
    /// The agent CLIs signed in to in it, as the service names them; it names
    /// them for an unused profile only.
    pub signed_in: Vec<String>,
}

/// Whose CLI and GitHub accounts a profile's agents use, as the service
/// reports it. A value this app does not know, `null` or an absent field
/// is `Unknown`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accounts {
    /// The machine user's, in their home directory.
    MachineUser,
    /// The profile's own, kept in its directory.
    Own,
    /// Not known.
    #[default]
    #[serde(other)]
    Unknown,
}

/// Why the service does not serve a profile, by its stable code. A code this
/// app does not know is `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    /// The profile's settings can't be read.
    SettingsUnreadable,
    /// No database server answered.
    DatabaseUnreachable,
    /// The profile's database doesn't exist and can't be made.
    DatabaseNotCreated,
    /// The database is one this service can't work with.
    DatabaseIncompatible,
    /// Another service already serves the profile.
    AlreadyServed,
    /// Anything else that stopped the start.
    StartFailed,
    /// A code this app doesn't know.
    #[serde(other)]
    Other,
}

/// Decode a successful `profiles list`. A command error must not call this.
pub fn list(bytes: &[u8]) -> Result<Vec<Item>, Error> {
    if bytes.len() > RESPONSE_LIMIT {
        return Err(Error::Invalid);
    }
    served::list(bytes)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Tmux {
    socket_path: PathBuf,
}

#[derive(Clone, Debug)]
struct Binding {
    installation_id: String,
    lifecycle_id: String,
    /// The owner-only socket, which is the credential: no key is read or sent.
    socket: PathBuf,
    tmux: Tmux,
    /// The service's run, new at each of its starts. It is checked when
    /// connecting and never kept as identity.
    instance: String,
}

/// One entry of the service's profile list; only `connect` can turn it into a verified connection.
#[derive(Clone, Debug)]
pub struct Profile {
    item: Item,
    binding: Option<Binding>,
}

impl Profile {
    /// Decode a bounded `profiles show` reply and validate its binding.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > RESPONSE_LIMIT {
            return Err(Error::Invalid);
        }
        served::show(bytes)
    }

    /// Read metadata without probing or starting the provider.
    pub fn item(&self) -> &Item {
        &self.item
    }

    /// Capture the entry's identity without probing the provider. This
    /// expectation alone does not authorize a connection.
    pub fn expected_identity(&self) -> Result<Identity, Error> {
        let binding = self.binding.as_ref().ok_or(Error::NotReady)?;
        Ok(Identity {
            profile_id: self.item.profile_id.clone(),
            installation_id: binding.installation_id.clone(),
            lifecycle_id: binding.lifecycle_id.clone(),
        })
    }

    /// Authenticate and verify the exact service on the profile's socket.
    /// Runs on an I/O worker; does not discover or start a service.
    pub fn connect(&self) -> Result<Connection, Error> {
        let binding = self.binding.as_ref().ok_or(Error::NotReady)?;
        // Read before the answers it stands for: after a restart between the
        // two they are asked for once too often, never too seldom.
        let started = supported(&binding.socket)?;
        let mut connection = self.unverified()?;
        let said = connection.handshake(Some(&binding.instance))?;
        connection.answers.note(started);
        connection.machine_name = said.name.map(Arc::from);
        Ok(connection)
    }

    /// The connection that [`Self::connect`] verifies. No one may have it before.
    fn unverified(&self) -> Result<Connection, Error> {
        let binding = self.binding.as_ref().ok_or(Error::NotReady)?;
        Ok(Connection {
            identity: self.expected_identity()?,
            socket: binding.socket.clone(),
            tmux: binding.tmux.clone(),
            connection_key: ConnectionKey(Arc::new(())),
            profile_name: Arc::from(self.item.display_name.as_str()),
            machine_name: None,
            answers: Arc::default(),
        })
    }
}

/// Opaque process-local cache identity for a verified connection snapshot.
/// Clones share a key; a fresh handshake gets a distinct key even when the
/// provider identity is unchanged. This is not request authority or a wire ID.
#[derive(Clone)]
pub struct ConnectionKey(Arc<()>);

impl PartialEq for ConnectionKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for ConnectionKey {}
impl Hash for ConnectionKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

/// Views of the same verified agents response. Each keeps its own decoder
/// and can fail independently of the sidebar or the other view.
#[derive(Debug)]
pub struct RosterViews {
    /// Standing members, without the agents a swarm brought.
    pub team: Result<crate::views::Team, &'static str>,
    /// Access records with the overview's read-only defaults.
    pub access: Result<access::Overview, Error>,
    /// Filters and CLI badges for the Responses reader.
    pub authors: Arc<ResponseAuthors>,
}

/// Configured authors, including agents in swarms. A reused name never
/// gives a new registration's CLI to an older answer.
#[derive(Debug, Default, PartialEq)]
pub struct ResponseAuthors {
    /// Registered names in display order.
    pub names: Vec<String>,
    /// Current names by registration, including swarm members.
    pub registrations: std::collections::BTreeMap<String, String>,
    /// CLI by durable registration ID.
    pub runtimes: std::collections::BTreeMap<String, String>,
}

/// Immutable identity and endpoint snapshot for one connection's work. Only
/// what Core says it can do follows a restart, for all clones at once.
#[derive(Clone)]
pub struct Connection {
    identity: Identity,
    socket: PathBuf,
    tmux: Tmux,
    connection_key: ConnectionKey,
    profile_name: Arc<str>,
    machine_name: Option<Arc<str>>,
    answers: Arc<answers::Answers>,
}

/// How long an existing agent start, stop, or restart, or an access change
/// that may stop agents, may wait for Core to answer, matching Core's
/// `POST /api/agents/{name}/start` timeout and leaving headroom above Core's
/// stop/restart waits.
pub(super) const LIFECYCLE_WAIT: Duration = Duration::from_secs(180);

/// Why a refused binding let nothing of an agent's start, stop or restart through.
const RECONNECT: &str = "The original profile binding was refused. Reconnect to that profile.";

/// How long the roster's swarms and machines may each hold back the agents
/// read with them, well under the 30 seconds after which a window calls an
/// agent's state out of date.
const OPTIONAL_WAIT: Duration = Duration::from_secs(10);

impl Connection {
    /// Cache identity shared only by clones of this verified snapshot.
    /// Fresh connections must not reuse workers of an older connection.
    pub fn connection_key(&self) -> ConnectionKey {
        self.connection_key.clone()
    }

    /// Whether `other` verified the same identity and endpoints, so either can
    /// stand in for the other. The service may have restarted in between.
    pub fn same_snapshot(&self, other: &Self) -> bool {
        self.identity == other.identity && self.socket == other.socket && self.tmux == other.tmux
    }

    /// The authenticated identity retained by every operation on this connection.
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// Ask the service on this computer anew what it says of itself. If it
    /// started since, it is asked once what it can do now: a connection held
    /// across a restart learns of that here. Runs on an I/O worker.
    pub fn health(&self) -> Result<Health, Error> {
        self.health_within(HEALTH)
    }

    /// [`Self::health`], given up after `wait`: for one asked again and again,
    /// which must not hold up what comes after it.
    pub fn health_within(&self, wait: Duration) -> Result<Health, Error> {
        let asked = Instant::now();
        let health = Health::read(&self.socket, wait)?;
        if let Some(started) = &health.started
            && !self.answers.covers(started)
            // Without an answer the start is not noted, so the next call asks again.
            && self
                .handshake_within(None, wait.saturating_sub(asked.elapsed()))
                .is_ok()
        {
            self.answers.note(Some(started.clone()));
        }
        Ok(health)
    }

    /// The run of Core whose answers this connection goes by, new at each of
    /// its starts. Only to see that they may have changed, never an identity.
    pub fn core_run(&self) -> String {
        self.answers.said().instance.clone()
    }

    /// Display name from the profile entry used to establish this connection.
    /// Only the verified identity determines where requests go.
    pub fn profile_name(&self) -> &str {
        &self.profile_name
    }

    /// Display name of the connected machine from `GET /api/profile`, when
    /// reported, as [`Profile::connect`] read it.
    pub fn machine_name(&self) -> Option<&str> {
        self.machine_name.as_deref()
    }

    /// Whether the connected Core listed `document_streams_v1` in
    /// `GET /api/profile`'s `capabilities`. Set in [`Profile::connect`] from
    /// the reply whose `instance_id` matched, and shared by the clones alone,
    /// never with another connection. One run of Core never changes it: only
    /// the verified reply of another run does, for all of its answers at once,
    /// whichever check brings it. [`Self::health`] asks for that reply after a
    /// restart.
    pub fn document_streams_listed(&self) -> bool {
        self.answers.said().document_streams_listed
    }

    /// Whether the connected Core listed `review_runs_v1`, so that it keeps
    /// [`reviews`]; without it they are never asked for. Set and kept as
    /// [`Self::document_streams_listed`] is.
    pub fn reviews_listed(&self) -> bool {
        self.answers.said().reviews_listed
    }

    /// Whether the connected Core listed `conversations_changed_v1`, so that
    /// its stream says when a conversation changed. Set and kept as
    /// [`Self::document_streams_listed`] is. A joined machine's Core lists
    /// nothing and may announce changes all the same.
    pub fn conversations_changed_listed(&self) -> bool {
        self.answers.said().conversations_changed_listed
    }

    /// Whether the connected Core listed `runtime_extras_v1`, read and kept
    /// as [`Self::document_streams_listed`] is. Without it a record carries no
    /// [`access::AgentAccess::extras`] and none can be changed.
    pub fn runtime_extras_listed(&self) -> bool {
        self.answers.said().runtime_extras_listed
    }

    /// Whether the connected Core listed `setup_agent_mode_v1`, so that setup
    /// takes [`setup::Mode::Unsandboxed`]; without it that is never sent. Set
    /// and kept as [`Self::document_streams_listed`] is.
    pub fn setup_agent_mode_listed(&self) -> bool {
        self.answers.said().setup_agent_mode_listed
    }

    /// Whether the profile's Core keeps conversations about code, as the connected one
    /// says by `code_conversations_v1`. None where it cannot say it, on a joined
    /// machine: only asking the home tells there. Set and kept as
    /// [`Self::document_streams_listed`] is.
    pub fn keeps_code_conversations(&self) -> Option<bool> {
        self.answers.said().code_conversations
    }

    /// Whether the connected Core lists per-agent development access. Set and
    /// kept as [`Self::document_streams_listed`] is.
    pub fn development_access_listed(&self) -> bool {
        self.answers.said().development_access_listed
    }

    /// Whether the connected Core lists [`access::SwarmAccess`]. Set and kept
    /// as [`Self::document_streams_listed`] is.
    pub fn swarm_access_listed(&self) -> bool {
        self.answers.said().swarm_access_listed
    }

    /// Whether the connected Core lists that [`access::SwarmAccess`] counts for
    /// the swarms that run already too, with how it stands in each
    /// ([`access::swarm_states`]). Set and kept as
    /// [`Self::document_streams_listed`] is.
    pub fn swarm_access_running_listed(&self) -> bool {
        self.answers.said().swarm_access_running_listed
    }

    /// Whether the connected Core listed `home_moves_v1`, so that it can tell of
    /// a move of the profile's home ([`Self::home_move`]). A joined machine's
    /// Core lists it for itself: its home may still know no moves. Set and kept
    /// as [`Self::document_streams_listed`] is.
    pub fn home_moves_listed(&self) -> bool {
        self.answers.said().home_moves_listed
    }

    pub(crate) fn runtime_skills_listed(&self) -> bool {
        self.answers.said().runtime_skills_listed
    }

    /// The tmux socket the service's entry names for this profile.
    pub fn tmux_socket(&self) -> &Path {
        &self.tmux.socket_path
    }

    /// Read the roster on this verified binding without re-reading configuration.
    /// Runs on an I/O worker. Refusals retain their typed category; malformed
    /// roster data returns `Invalid` without exposing the response body.
    pub fn roster(&self) -> Result<Snapshot, Error> {
        self.roster_response().map(|(snapshot, _)| snapshot)
    }

    /// Read once for the sidebar and the views sharing its roster worker.
    pub fn roster_with_views(&self) -> Result<(Snapshot, RosterViews), Error> {
        let (snapshot, body) = self.roster_response()?;
        let members = crate::views::Team::members(&body);
        let mut authors = ResponseAuthors::default();
        if let Ok(members) = &members {
            for agent in members {
                authors.names.push(agent.name.clone());
                if let Some(id) = agent
                    .registration_id
                    .as_ref()
                    .filter(|id| crate::is_uuid(id))
                {
                    authors.registrations.insert(id.clone(), agent.name.clone());
                    authors.runtimes.insert(id.clone(), agent.runtime.clone());
                }
            }
            authors.names.sort_unstable();
            authors.names.dedup();
        }
        let views = RosterViews {
            team: members.map(crate::views::Team::standing_members),
            access: access::overview(&body),
            authors: Arc::new(authors),
        };
        Ok((snapshot, views))
    }

    fn roster_response(&self) -> Result<(Snapshot, Vec<u8>), Error> {
        let asked_at = Some(Instant::now());
        let response = self.response("/api/agents", None, crate::views::VIEW_LIMIT)?;
        successful(&response)?;
        let mut snapshot = Snapshot {
            asked_at,
            ..Snapshot::default()
        };
        snapshot.update(&response.body);
        if snapshot.error.is_some() {
            return Err(Error::Invalid);
        }
        if !self.preview_browsers_listed() {
            for details in snapshot.details.values_mut() {
                details.preview_browser = None;
            }
        }
        // The rest only adds to the agents, whose states age from the read above:
        // read at once and within `OPTIONAL_WAIT`, so a slow one can't publish
        // them already out of date. One that fails is left out without failing
        // the roster, as from an older service without it. A refused binding is
        // about the connection and is never hidden, nor is a home that is away:
        // the roster as last read stays then.
        let optional = |path| match self.response_within(path, None, RESPONSE_LIMIT, OPTIONAL_WAIT)
        {
            Err(error) if error.refuses_any_request() => Err(error),
            Err(_) => Ok(None),
            Ok(response) => Ok(successful(&response).is_ok().then_some(response.body)),
        };
        let (swarms, services, presence) = std::thread::scope(|scope| {
            let swarms = scope.spawn(|| optional("/api/swarms"));
            let services = scope.spawn(|| optional("/api/status/services"));
            let presence = match self.presence() {
                Err(error) if error.refuses_any_request() => Err(error),
                Err(_) => Ok(None),
                Ok(presence) => Ok(presence),
            };
            let read = |thread: std::thread::ScopedJoinHandle<'_, _>| {
                thread.join().unwrap_or(Err(Error::Unavailable))
            };
            (read(swarms), read(services), presence)
        });
        snapshot.update_swarms(swarms?.as_deref());
        snapshot.update_machines(services?.as_deref());
        snapshot.presence = presence?;
        Ok((snapshot, response.body))
    }

    /// Ask the provider to ensure this pane's shell and return its session name,
    /// which lives on this connection's tmux socket. The provider owns the shell's
    /// environment and tmux server; the name is opaque. Runs on an I/O worker.
    pub fn ensure_shell(&self, shell_id: &str, cwd: Option<&str>) -> Result<String, Error> {
        // The socket is pinned, so the profile alone tells a foreign reply.
        #[derive(Deserialize)]
        struct Reply {
            profile_id: String,
            shell_id: String,
            session: String,
        }
        let body = serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "shell_id": shell_id,
            "cwd": cwd,
        }))
        .map_err(|_| Error::Invalid)?;
        let response = self.response("/api/profile/shells", Some(body), RESPONSE_LIMIT)?;
        successful(&response)?;
        let reply: Reply = parse(&response.body)?;
        if reply.profile_id != self.identity.profile_id {
            return Err(Error::BindingMismatch);
        }
        if reply.shell_id != shell_id || reply.session.is_empty() {
            return Err(Error::Invalid);
        }
        Ok(reply.session)
    }

    /// End the shell [`Connection::ensure_shell`] opened as `shell_id`. The
    /// service answers alike whether it still ran or had ended already. Runs
    /// on an I/O worker.
    pub fn end_shell(&self, shell_id: &str) -> Result<(), Error> {
        if !is_shell(&format!("{SHELL}{shell_id}")) {
            return Err(Error::Invalid);
        }
        let path = format!("/api/profile/shells/{shell_id}");
        successful(&self.write("DELETE", &path, None, None)?)
    }

    /// Whether the connected Core lists that a start and a restart can name the
    /// registration they are meant for. Set and kept as
    /// [`Self::document_streams_listed`] is.
    pub fn start_registration_listed(&self) -> bool {
        self.answers.said().start_registration_listed
    }

    /// Put the registration that a start or restart is meant for into its `body`.
    /// A Core that can't check it is not told, and goes by the name. False for one
    /// that is no registration.
    fn name_registration(&self, body: &mut serde_json::Value, expected: Option<&str>) -> bool {
        let Some(expected) = expected.filter(|_| self.start_registration_listed()) else {
            return true;
        };
        body["expected_registration_id"] = expected.into();
        runtime_context::valid_registration(expected)
    }

    /// Start this stopped agent, continuing its saved conversation or opening a new
    /// one. When `expected_registration_id` is given, a service that can check it
    /// starts no other agent of that name. Set `wait` to hear about an early CLI
    /// exit in the launch reply. Runs on an I/O worker.
    pub fn start_agent(
        &self,
        name: &str,
        expected_registration_id: Option<&str>,
        resume: bool,
        wait: bool,
    ) -> crate::lifecycle::Outcome {
        self.start(
            name,
            expected_registration_id,
            serde_json::json!({ "resume": resume, "wait": wait }),
        )
    }

    /// Start this stopped agent in a new conversation in another CLI,
    /// `runtime`, as the agent's machine lists it. Core saves the CLI on the
    /// agent, so later starts and resumes use it too. The registration is as in
    /// [`Self::start_agent`]. Runs on an I/O worker.
    pub fn start_agent_in(
        &self,
        name: &str,
        expected_registration_id: Option<&str>,
        runtime: &str,
    ) -> crate::lifecycle::Outcome {
        self.start(
            name,
            expected_registration_id,
            serde_json::json!({ "resume": false, "wait": false, "runtime": runtime }),
        )
    }

    fn start(
        &self,
        name: &str,
        expected_registration_id: Option<&str>,
        mut body: serde_json::Value,
    ) -> crate::lifecycle::Outcome {
        use crate::lifecycle::{Outcome, start_response};
        if !crate::valid_agent(name) {
            return Outcome::Refused("This session is not a registered agent.".into());
        }
        if !self.name_registration(&mut body, expected_registration_id) {
            return Outcome::Refused("This agent's registration could not be verified.".into());
        }
        let resume = body["resume"] == true;
        let Ok(body) = serde_json::to_vec(&body) else {
            return Outcome::Unknown;
        };
        let reply = match self.response_within(
            &format!("/api/agents/{name}/start"),
            Some(body),
            RESPONSE_LIMIT,
            LIFECYCLE_WAIT,
        ) {
            Ok(response) => Ok((response.status, response.body)),
            Err(error) if error.nothing_was_taken() => {
                return Outcome::Refused(error.home_refusal().unwrap_or(RECONNECT).into());
            }
            Err(_) => Err(()),
        };
        start_response(name, resume, reply)
    }

    /// Stop this registered agent through the profile service, whether local or
    /// on another machine. When `expected_registration_id` is given, the service
    /// stops only that durable registration. Runs on an I/O worker.
    pub fn stop_agent(
        &self,
        name: &str,
        expected_registration_id: Option<&str>,
    ) -> crate::lifecycle::ActionOutcome {
        use crate::lifecycle::{ActionOutcome, stop_response};
        if !crate::valid_agent(name) {
            return ActionOutcome::Refused("This session is not a registered agent.".into());
        }
        let query = match expected_registration_id {
            Some(registration) if runtime_context::valid_registration(registration) => {
                format!("?expected_registration_id={registration}")
            }
            Some(_) => {
                return ActionOutcome::Refused(
                    "This agent's registration could not be verified.".into(),
                );
            }
            None => String::new(),
        };
        let reply = match self.response_within(
            &format!("/api/agents/{name}/stop{query}"),
            Some(Vec::new()),
            RESPONSE_LIMIT,
            LIFECYCLE_WAIT,
        ) {
            Ok(response) => Ok((response.status, response.body)),
            Err(error) if error.nothing_was_taken() => {
                return ActionOutcome::Refused(error.home_refusal().unwrap_or(RECONNECT).into());
            }
            Err(_) => Err(()),
        };
        stop_response(name, reply)
    }

    /// Ask the profile service to stop this registered agent and start its
    /// replacement, whether local or on another machine. The registration is as in
    /// [`Self::start_agent`]. Runs on an I/O worker.
    pub fn restart_agent(
        &self,
        name: &str,
        expected_registration_id: Option<&str>,
        resume: bool,
    ) -> crate::lifecycle::ActionOutcome {
        use crate::lifecycle::{ActionOutcome, restart_response};
        if !crate::valid_agent(name) {
            return ActionOutcome::Refused("This session is not a registered agent.".into());
        }
        let mut body = serde_json::json!({ "resume": resume, "start": true });
        if !self.name_registration(&mut body, expected_registration_id) {
            return ActionOutcome::Refused(
                "This agent's registration could not be verified.".into(),
            );
        }
        let Ok(body) = serde_json::to_vec(&body) else {
            return ActionOutcome::Unknown;
        };
        let reply = match self.response_within(
            &format!("/api/agents/{name}/restart"),
            Some(body),
            RESPONSE_LIMIT,
            LIFECYCLE_WAIT,
        ) {
            Ok(response) => Ok((response.status, response.body)),
            Err(error) if error.nothing_was_taken() => {
                return ActionOutcome::Refused(error.home_refusal().unwrap_or(RECONNECT).into());
            }
            Err(_) => Err(()),
        };
        restart_response(name, reply)
    }

    /// Stop this agent's session and remove it from this profile, only while
    /// `registration` is still its durable registration. The provider checks it
    /// under the agent's lifecycle lock and refuses to remove a running agent, so
    /// the stop comes first. A forgotten agent is refused as `RegistrationChanged`;
    /// a 404 counts as removed. Runs on an I/O worker.
    pub fn remove_agent(&self, name: &str, registration: &str) -> Result<(), Error> {
        if !crate::valid_agent(name) || !runtime_context::valid_registration(registration) {
            return Err(Error::Invalid);
        }
        let query = format!("expected_registration_id={registration}");
        // Stop can wait for an in-flight start and for the workspace to be sealed.
        let response = self.response_within(
            &format!("/api/agents/{name}/stop?{query}"),
            Some(Vec::new()),
            RESPONSE_LIMIT,
            LIFECYCLE_WAIT,
        )?;
        if response.status == 404 {
            return Ok(());
        }
        removal_step(&response)?;
        let response = local::profile_write(
            self.socket.to_str().ok_or(Error::Invalid)?,
            "DELETE",
            &format!("/api/agents/{name}?{query}"),
            &self.identity.profile_id,
            None,
            None,
            RESPONSE_LIMIT,
            Duration::from_secs(15),
        )
        .map_err(|_| Error::Unavailable)?;
        removal_step(&response)
    }

    /// Copy the skill folder at `path` into this profile's store for every agent
    /// in the profile, leaving the folder in place. Runs on an I/O worker.
    pub fn add_skill(&self, path: &Path) -> Result<AddedSkill, AddError> {
        let body = serde_json::to_vec(&served::skill(path)?).map_err(|_| Error::Invalid)?;
        let response = self.response("/api/skills", Some(body), RESPONSE_LIMIT)?;
        added(&response)?;
        Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?)
    }

    /// Publish a person's own document on this profile under `request_id` and
    /// return its revision. Runs on an I/O worker.
    pub fn add_document(&self, title: &str, html: &str, request_id: &str) -> Result<u64, AddError> {
        #[derive(Deserialize)]
        struct Reply {
            record: Record,
        }
        #[derive(Deserialize)]
        struct Record {
            id: u64,
        }
        let body = serde_json::to_vec(&serde_json::json!({
            "author": "operator",
            "title": title,
            "html": html,
            "supersedes_id": null,
        }))
        .map_err(|_| Error::Invalid)?;
        let response = self.write_within(
            "POST",
            "/api/documents",
            Some(body),
            Some(request_id),
            crate::views::DOCUMENT_WAIT,
        )?;
        // A server error leaves the outcome unknown, whatever its message says;
        // 503 and 507 refuse before anything is stored.
        if response.status >= 500 && !matches!(response.status, 503 | 507) {
            return Err(Error::Unavailable.into());
        }
        // The ID belongs to another request; this one changed nothing.
        if response.status == 409
            && serde_json::from_slice::<serde_json::Value>(&response.body)
                .is_ok_and(|refusal| refusal["detail"]["code"] == "request_conflict")
        {
            return Err(Error::Refused(409).into());
        }
        added(&response)?;
        let reply: Reply = serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        Ok(reply.record.id)
    }

    /// Verify again on the same binding, never by reading the profile list again.
    pub fn verify(&self) -> Result<(), Error> {
        self.handshake(None).map(|_| ())
    }

    fn handshake(&self, instance: Option<&str>) -> Result<served::LocalMachine, Error> {
        self.handshake_within(instance, Duration::from_secs(15))
    }

    /// Check who answers, within `wait`, and keep what a new run says it can
    /// do. Gives this reply, whatever is kept.
    fn handshake_within(
        &self,
        instance: Option<&str>,
        wait: Duration,
    ) -> Result<served::LocalMachine, Error> {
        let asked = self.answers.ask();
        let response = self.response_within("/api/profile", None, RESPONSE_LIMIT, wait)?;
        successful(&response)?;
        let said = served::verify(&response.body, &self.identity, instance)?;
        self.answers.keep(asked, &said);
        Ok(said)
    }

    // Every request names the profile, including requests after a successful
    // probe. Content adapters use this connection for every request.
    pub(crate) fn response(
        &self,
        path: &str,
        body: Option<Vec<u8>>,
        limit: usize,
    ) -> Result<local::Response, Error> {
        self.response_within(path, body, limit, Duration::from_secs(15))
    }

    /// As [`Self::response`], waiting at most `wait` for each attempt.
    pub(crate) fn response_within(
        &self,
        path: &str,
        body: Option<Vec<u8>>,
        limit: usize,
        wait: Duration,
    ) -> Result<local::Response, Error> {
        self.respond(path, body, limit, wait, &|| true)
    }

    /// As [`Self::response_within`] for a read, which stops waiting, as
    /// unavailable, once `live` is false.
    pub(crate) fn read_while(
        &self,
        path: &str,
        limit: usize,
        wait: Duration,
        live: &dyn Fn() -> bool,
    ) -> Result<local::Response, Error> {
        self.respond(path, None, limit, wait, live)
    }

    fn respond(
        &self,
        path: &str,
        body: Option<Vec<u8>>,
        limit: usize,
        wait: Duration,
        live: &dyn Fn() -> bool,
    ) -> Result<local::Response, Error> {
        // The agent list refuses a read until its next refresh after an agent is
        // removed. That is a moment to read again, not a failure to show anyone.
        // Callers are I/O workers, so waiting here holds no interface thread.
        let mut retries = if path == "/api/agents" { 40 } else { 0 };
        let socket = self.socket.to_str().ok_or(Error::Invalid)?;
        let profile_id = &self.identity.profile_id;
        let response = loop {
            let response = match &body {
                None => local::profile_read(socket, path, profile_id, limit, wait, live),
                Some(body) => local::profile_response(
                    socket,
                    path,
                    profile_id,
                    Some(body.clone()),
                    limit,
                    wait,
                ),
            }
            .map_err(|_| Error::Unavailable)?;
            if retries == 0 || !registrations_settling(&response) {
                break response;
            }
            // A read nobody wants any more stops, as unavailable.
            if !live() {
                return Err(Error::Unavailable);
            }
            retries -= 1;
            std::thread::sleep(Duration::from_millis(250));
            if !live() {
                return Err(Error::Unavailable);
            }
        };
        check_response(response, limit)
    }

    /// Change a record on this binding with `method`, under `request_id` when
    /// one is given so a repeat after a lost reply gets the first result.
    /// Refusals of the binding are typed as for reads. Runs on an I/O worker.
    pub(crate) fn write(
        &self,
        method: &'static str,
        path: &str,
        body: Option<Vec<u8>>,
        request_id: Option<&str>,
    ) -> Result<local::Response, Error> {
        self.write_within(method, path, body, request_id, Duration::from_secs(15))
    }

    /// Post `body` under `request_id`, reading a reply of at most `limit` bytes.
    pub(crate) fn post(
        &self,
        path: &str,
        body: Vec<u8>,
        request_id: &str,
        limit: usize,
    ) -> Result<local::Response, Error> {
        self.write_limited(
            "POST",
            path,
            Some(body),
            Some(request_id),
            limit,
            Duration::from_secs(15),
        )
    }

    /// Post a file of type `content_type`, waiting at most `wait`.
    pub(crate) fn upload(
        &self,
        path: &str,
        body: Vec<u8>,
        request_id: Option<&str>,
        content_type: &str,
        limit: usize,
        wait: Duration,
    ) -> Result<local::Response, Error> {
        let response = local::profile_upload(
            self.socket.to_str().ok_or(Error::Invalid)?,
            path,
            &self.identity.profile_id,
            body.into(),
            request_id,
            content_type,
            limit,
            wait,
        )
        .map_err(|_| Error::Unavailable)?;
        check_response(response, limit)
    }

    pub(crate) fn write_within(
        &self,
        method: &'static str,
        path: &str,
        body: Option<Vec<u8>>,
        request_id: Option<&str>,
        timeout: Duration,
    ) -> Result<local::Response, Error> {
        self.write_limited(method, path, body, request_id, RESPONSE_LIMIT, timeout)
    }

    fn write_limited(
        &self,
        method: &'static str,
        path: &str,
        body: Option<Vec<u8>>,
        request_id: Option<&str>,
        limit: usize,
        timeout: Duration,
    ) -> Result<local::Response, Error> {
        let response = local::profile_write(
            self.socket.to_str().ok_or(Error::Invalid)?,
            method,
            path,
            &self.identity.profile_id,
            body,
            request_id,
            limit,
            timeout,
        )
        .map_err(|_| Error::Unavailable)?;
        check_response(response, limit)
    }

    /// Stream one `GET` or `HEAD` transfer on this verified profile binding
    /// without a whole-transfer deadline. Stops on `cancel`, `live`, or when
    /// no byte arrives for `stall_timeout`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn transfer<E>(
        &self,
        method: local::TransferMethod,
        path: &str,
        headers: &[(&str, &str)],
        stall_timeout: Duration,
        cancel: Option<&local::Cancel>,
        live: &dyn Fn() -> bool,
        on_head: &mut dyn FnMut(&local::TransferHead) -> Result<(), E>,
        on_chunk: &mut dyn FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), local::TransferError<E>> {
        let Some(socket) = self.socket.to_str() else {
            return Err(local::TransferError::Invalid);
        };
        local::profile_transfer(
            socket,
            method,
            path,
            &self.identity.profile_id,
            headers,
            stall_timeout,
            cancel,
            live,
            on_head,
            on_chunk,
        )
    }
}

/// Refuse a response over `limit` bytes or one the binding refused; otherwise
/// pass it through.
fn check_response(response: local::Response, limit: usize) -> Result<local::Response, Error> {
    if response.body.len() > limit {
        return Err(Error::Invalid);
    }
    if let Some(error) = binding_refusal(&response) {
        return Err(error);
    }
    Ok(response)
}

/// What the name of a pane's shell starts with, before its pane's ID.
const SHELL: &str = "shell-";

/// Whether `session` is named as a pane's shell is: `shell-` and 12
/// lowercase hexadecimal digits. Each belongs to the pane it was opened for,
/// so it is never a session to attach on its own.
pub fn is_shell(session: &str) -> bool {
    session
        .strip_prefix(SHELL)
        .is_some_and(|id| crate::is_lower_hex(id, 12))
}

/// How long a service may take to say what it is, where nothing else waits for it.
const HEALTH: Duration = Duration::from_secs(15);

/// What a service says of itself in `GET /health`, which names no profile.
/// What it leaves out, or doesn't give as text, is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Health {
    /// Its version, as it reports it.
    pub version: Option<String>,
    /// When it started, as it reports it: another one is another run.
    pub started: Option<String>,
    /// Why it starts no agent in a sandbox on its machine, as it found when it
    /// started. That holds until it starts again.
    pub cannot_confine: Option<String>,
    /// While the tmux server that runs on its machine and the tmux program there
    /// do not fit together: what it says of that, a whole sentence for the person.
    pub tmux_mismatch: Option<String>,
    /// The tools an agent's GitHub access needs that a sandboxed agent on its
    /// machine wouldn't find, whether or not GitHub is connected. Empty too
    /// where it doesn't say.
    pub tools_missing: Vec<ToolMissing>,
}

/// One of [`Health::tools_missing`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolMissing {
    /// Its program's name, such as `git`.
    pub name: String,
    /// The version found: none where there is no such tool, or it gives none
    /// that can be read.
    pub found: Option<String>,
    /// Whether to start the service again is all that is next.
    pub restart: bool,
    /// What to do on its machine, in whole sentences for the person.
    pub message: String,
}

impl ToolMissing {
    /// None for an entry that says nothing, not of which tool, or of its
    /// version what can't be read, which isn't the same as none found.
    fn parse(tool: &serde_json::Value) -> Option<Self> {
        let name = tool.get("name")?.as_str()?;
        let message = tool.get("message")?.as_str()?;
        let found = match tool.get("found") {
            None | Some(serde_json::Value::Null) => None,
            Some(found) => Some(found.as_str()?.to_owned()),
        };
        (!message.trim().is_empty()).then(|| Self {
            name: name.to_owned(),
            found,
            restart: tool.get("restart") == Some(&serde_json::Value::Bool(true)),
            message: message.to_owned(),
        })
    }
}

impl Health {
    fn read(socket: &Path, wait: Duration) -> Result<Self, Error> {
        let response = local::service_response(
            socket.to_str().ok_or(Error::Invalid)?,
            "/health",
            RESPONSE_LIMIT,
            wait,
        )
        .map_err(|_| Error::Unavailable)?;
        // A service without `/health` predates the version check.
        if response.status == 404 {
            return Err(Error::VersionUnknown);
        }
        if response.body.len() > RESPONSE_LIMIT {
            return Err(Error::Invalid);
        }
        successful(&response)?;
        Self::parse(&response.body)
    }

    fn parse(body: &[u8]) -> Result<Self, Error> {
        let health: serde_json::Value =
            serde_json::from_slice(body).map_err(|_| Error::VersionUnknown)?;
        let text = |name: &str| Some(health.get(name)?.as_str()?.to_owned());
        Ok(Self {
            version: text("version"),
            started: text("started"),
            cannot_confine: text("cannot_confine"),
            tmux_mismatch: text("tmux_mismatch"),
            tools_missing: health
                .get("tools_missing")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(ToolMissing::parse)
                .collect(),
        })
    }
}

/// Refuse a service older than [`MINIMUM_CORE`], or one whose [`Health`] gives
/// no version this app can read. Gives when it started.
fn supported(socket: &Path) -> Result<Option<String>, Error> {
    let health = Health::read(socket, HEALTH)?;
    let version = health
        .version
        .and_then(|version| semver::Version::parse(&version).ok())
        .ok_or(Error::VersionUnknown)?;
    // Full semantic precedence: a pre-release of the minimum is older than it.
    if version < MINIMUM_CORE {
        tracing::debug!(event = "provider_version_outdated", %version, minimum = %MINIMUM_CORE, "Provider older than the supported minimum");
        return Err(ReportedVersion::new(&version).map_or(Error::VersionUnknown, Error::Outdated));
    }
    Ok(health.started)
}

fn successful(response: &local::Response) -> Result<(), Error> {
    if (200..300).contains(&response.status) {
        return Ok(());
    }
    Err(binding_refusal(response).unwrap_or(Error::Refused(response.status)))
}

/// Whether the service has no such route: one older than the route. Agent
/// Interface Core answers every unknown route with this refusal
/// (`Failure::no_such_route` in its daemon), while a route's own 404 says
/// what it doesn't know.
fn no_such_route(response: &local::Response) -> bool {
    response.status == 404
        && serde_json::from_slice::<serde_json::Value>(&response.body).is_ok_and(|refusal| {
            refusal["detail"]["code"] == "not_found"
                && refusal["detail"]["message"] == "the API has no such route"
        })
}

/// A refused addition keeps the provider's reason, written to be shown to the person.
fn added(response: &local::Response) -> Result<(), AddError> {
    if (200..300).contains(&response.status) {
        return Ok(());
    }
    // An action that needs Pro says which: the app offers Pro there.
    if let Some(feature) =
        crate::pro::Refusal::parse(&response.body).and_then(|refusal| refusal.pro_required())
    {
        return Err(AddError::NeedsPro(feature));
    }
    let refusal: serde_json::Value = serde_json::from_slice(&response.body).unwrap_or_default();
    // The service's reason is the message beside its code.
    let detail = refusal["detail"]["message"].as_str().unwrap_or_default();
    Err(if detail.is_empty() {
        AddError::Connection(Error::Refused(response.status))
    } else {
        AddError::Refused(detail.to_owned())
    })
}

fn registrations_settling(response: &local::Response) -> bool {
    response.status == 409
        && serde_json::from_slice::<serde_json::Value>(&response.body)
            .is_ok_and(|refusal| refusal["detail"]["code"] == "registration_changed")
}

/// A 404 counts as removed; a replaced or forgotten registration is refused.
fn removal_step(response: &local::Response) -> Result<(), Error> {
    if response.status == 404 {
        return Ok(());
    }
    if registrations_settling(response) {
        return Err(Error::RegistrationChanged);
    }
    successful(response)
}

/// The raw JSON `detail` field of a Core response, borrowed from its body.
pub(super) fn response_detail(response: &local::Response) -> Option<&str> {
    #[derive(Deserialize)]
    struct Body<'a> {
        #[serde(borrow)]
        detail: &'a serde_json::value::RawValue,
    }
    serde_json::from_slice::<Body>(&response.body)
        .ok()
        .map(|body| body.detail.get())
}

/// The refusals that any route can answer with, whatever it is asked for: of
/// the binding, and because the profile's home moves or has moved.
pub(crate) fn binding_refusal_for(status: u16, body: &[u8]) -> Option<Error> {
    #[derive(Deserialize)]
    struct Detail {
        code: String,
        #[serde(default, deserialize_with = "crate::lenient")]
        retry_after: Option<u64>,
    }
    if !matches!(status, 409 | 503) {
        return None;
    }
    let crate::DetailBody { detail } =
        serde_json::from_slice::<crate::DetailBody<Detail>>(body).ok()?;
    match (status, detail.code.as_str()) {
        (409, "binding_required") => Some(Error::BindingRequired),
        (409, "binding_mismatch") => Some(Error::BindingMismatch),
        (503, "home_moving") => Some(Error::HomeMoving {
            retry_after: detail.retry_after.unwrap_or_default().max(1),
        }),
        (409, "home_moved") => Some(Error::HomeMoved),
        _ => None,
    }
}

fn binding_refusal(response: &local::Response) -> Option<Error> {
    binding_refusal_for(response.status, &response.body)
}

fn schema(version: u32) -> Result<(), Error> {
    if version == 1 {
        Ok(())
    } else {
        Err(Error::Unsupported)
    }
}

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, Error> {
    if bytes.len() > RESPONSE_LIMIT {
        return Err(Error::Invalid);
    }
    #[derive(Deserialize)]
    struct Version {
        schema_version: u32,
    }
    // Inspect the envelope before decoding fields that a newer schema may change.
    let version: Version = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
    schema(version.schema_version)?;
    serde_json::from_slice(bytes).map_err(|_| Error::Invalid)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_graphic())
}

fn validate_item(item: &Item) -> Result<(), Error> {
    if !valid_id(&item.profile_id)
        || item.display_name.trim().is_empty()
        || item.display_name.chars().any(char::is_control)
    {
        Err(Error::Invalid)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
