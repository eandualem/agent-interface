//! Team-wide libraries: every skill and every policy an agent can receive,
//! and what each tag brings. Nothing here names an agent in its results; it
//! says how a thing is delivered and how many agents that reaches.
//!
//! Backbone serves skills and briefs per agent, so a library is gathered
//! from up to [`PREVIEW_LIMIT`] agents' reads within [`BUDGET`] and merged by
//! file path. For skills, a refresh where every such read fails is an error,
//! so the view keeps its last data and says it is stale; the policies are the
//! service's catalog, listed whether or not any brief could be read.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use serde::Deserialize;

use super::{
    Api, Instructions, Member, Skill, Skills, Source, SourceKind, document, instructions, items,
};
use crate::valid_agent;

/// The most agents whose previews one refresh reads.
pub const PREVIEW_LIMIT: usize = 32;

/// How long one refresh keeps starting per-agent reads, so a library stops
/// soon after its pane is gone and never holds its worker for minutes.
pub const BUDGET: Duration = Duration::from_secs(10);

/// The agents a refresh reads, in order, until the budget is spent or the
/// read is no longer wanted.
fn sampled<'a>(api: &'a Api<'_>, agents: &'a [Member]) -> impl Iterator<Item = &'a Member> {
    let started = Instant::now();
    agents
        .iter()
        .take(PREVIEW_LIMIT)
        .take_while(move |_| started.elapsed() < BUDGET && api.live())
}

/// The configured agents, in Backbone's order.
pub(super) fn agents(api: &Api<'_>) -> Result<Vec<Member>, &'static str> {
    Ok(items::<Member>(&document(&api.get("/api/agents")?)?)?
        .into_iter()
        .filter(|agent| valid_agent(&agent.name) && agent.configured != Some(false))
        .collect())
}

/// A skill outside the shared store: in a repository, or in a CLI's own
/// skills directory.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct LocalSkill {
    /// Skill name.
    pub name: String,
    /// When to use it.
    pub description: String,
    /// Its folder.
    pub path: String,
    /// Why the skill cannot be loaded, when it cannot.
    pub error: Option<String>,
}

/// The skills one agent's CLI loads at its next launch.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Loadout {
    /// The agent's tags.
    pub tags: Vec<String>,
    /// The shared store's directory.
    pub store: Option<String>,
    /// Store skills linked for it, chosen by their tags.
    pub skills: Vec<Skill>,
    /// Skills in its repository's own skills directories.
    pub repository: Vec<LocalSkill>,
    /// Its CLI's user-level skills directories.
    pub user_directories: Vec<String>,
    /// Skills in those directories.
    pub user: Vec<LocalSkill>,
    /// Backbone's notes about this preview.
    pub notices: Vec<String>,
}

impl Loadout {
    pub(super) fn decode(body: &[u8]) -> Result<Self, &'static str> {
        document(body)?;
        let mut loadout: Self = serde_json::from_slice(body).map_err(|_| super::UNREADABLE)?;
        // The Rust service keeps store skills without folders: such a skill
        // carries its name where the path was, so skills stay told apart.
        for skill in &mut loadout.skills {
            if skill.path.is_empty() {
                skill.path = skill.name.clone();
            }
        }
        Ok(loadout)
    }
}

/// Why a store skill reaches an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// It is tagged `all`.
    All,
    /// It carries one of the agent's tags.
    Tag(String),
    /// It names the agent with `agent:NAME`.
    Direct,
}

impl Reason {
    /// The first reason `skill` reaches `agent`, which carries `tags`: `all`,
    /// then a shared tag in the skill's order, then a direct assignment.
    pub fn of(skill_tags: &[String], agent: &str, tags: &[String]) -> Option<Self> {
        if skill_tags.iter().any(|tag| tag == "all") {
            return Some(Self::All);
        }
        if let Some(tag) = skill_tags.iter().find(|tag| tags.contains(tag)) {
            return Some(Self::Tag(tag.clone()));
        }
        // Backbone matches the name without regard to case: `agent:worker`
        // reaches an agent named `Worker`.
        skill_tags
            .iter()
            .any(|tag| {
                tag.strip_prefix("agent:")
                    .is_some_and(|name| name.eq_ignore_ascii_case(agent))
            })
            .then_some(Self::Direct)
    }

    /// How the design words it: `all`, `tag security`, `direct`.
    pub fn label(&self) -> String {
        match self {
            Self::All => "all".into(),
            Self::Tag(tag) => format!("tag {tag}"),
            Self::Direct => "direct".into(),
        }
    }
}

/// Skills kept in one place outside the store, and what that place is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    /// The repository, or the CLI for a user-level directory.
    pub label: String,
    /// The directory the skills are in.
    pub directory: String,
    /// Its skills, each once.
    pub skills: Vec<LocalSkill>,
}

impl Place {
    fn index(places: &[Place]) -> BTreeMap<String, (usize, BTreeSet<String>)> {
        places
            .iter()
            .enumerate()
            .map(|(at, place)| {
                (
                    place.directory.clone(),
                    (
                        at,
                        place
                            .skills
                            .iter()
                            .map(|skill| skill.path.clone())
                            .collect(),
                    ),
                )
            })
            .collect()
    }

    fn add(
        places: &mut Vec<Place>,
        index: &mut BTreeMap<String, (usize, BTreeSet<String>)>,
        label: &str,
        directory: &str,
        skill: &LocalSkill,
    ) {
        let (at, paths) = index.entry(directory.to_owned()).or_insert_with(|| {
            places.push(Place {
                label: label.to_owned(),
                directory: directory.to_owned(),
                skills: Vec::new(),
            });
            (places.len() - 1, BTreeSet::new())
        });
        if paths.insert(skill.path.clone()) {
            places[*at].skills.push(skill.clone());
        }
    }
}

/// Every skill an agent can load, by where it lives.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkillLibrary {
    /// The shared store.
    pub store: Skills,
    /// Repository skills, by repository.
    pub repositories: Vec<Place>,
    /// User-level skills, by CLI directory.
    pub user: Vec<Place>,
    /// The configured agents, to answer which of them gets a skill.
    pub agents: Vec<Member>,
    /// How many agents' previews were read; fewer than `agents` past the
    /// limit or the budget, or when one failed.
    pub previewed: usize,
}

impl SkillLibrary {
    pub(super) fn read(api: &Api<'_>) -> Result<Self, &'static str> {
        let store = Skills::decode(&api.get("/api/skills")?)?;
        let agents = agents(api)?;
        let mut library = Self {
            store,
            ..Self::default()
        };
        let mut failure = None;
        for agent in sampled(api, &agents) {
            // One agent's preview failing leaves the rest of the library.
            match api
                .get(&format!("/api/skills/preview/{}", agent.name))
                .and_then(|body| Loadout::decode(&body))
            {
                Ok(loadout) => {
                    library.previewed += 1;
                    library.merge(agent, &loadout);
                }
                Err(error) => failure = Some(error),
            }
        }
        if let Some(error) = failure.filter(|_| library.previewed == 0) {
            return Err(error);
        }
        library.agents = agents;
        Ok(library)
    }

    fn merge(&mut self, agent: &Member, loadout: &Loadout) {
        let mut repositories = Place::index(&self.repositories);
        let mut user = Place::index(&self.user);
        for skill in &loadout.repository {
            let project = project_of(&skill.path);
            let label = if agent.repo.is_empty() {
                project.clone()
            } else {
                agent.repo.clone()
            };
            Place::add(
                &mut self.repositories,
                &mut repositories,
                &label,
                &project,
                skill,
            );
        }
        for skill in &loadout.user {
            let directory = loadout
                .user_directories
                .iter()
                .find(|directory| skill.path.starts_with(directory.as_str()))
                .cloned()
                .unwrap_or_else(|| parent(&skill.path));
            Place::add(&mut self.user, &mut user, &agent.runtime, &directory, skill);
        }
    }
}

fn parent(path: &str) -> String {
    std::path::Path::new(path)
        .parent()
        .map(|parent| parent.display().to_string())
        .unwrap_or_default()
}

// A repository skill lives in PROJECT/.claude/skills/NAME or
// PROJECT/.agents/skills/NAME.
fn project_of(path: &str) -> String {
    let path = std::path::Path::new(path);
    path.ancestors()
        .nth(3)
        .map(|project| project.display().to_string())
        .unwrap_or_default()
}

/// Whom a policy is given to, as one of its scope words says.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// `all`: every agent, swarm members included.
    All,
    /// `persistent`: every agent outside a swarm.
    Persistent,
    /// `role:NAME`: an agent outside a swarm with that role.
    Role(String),
    /// `swarm`: every agent of a swarm, its coordinator included.
    Swarm,
    /// `swarm-member`: every agent of a swarm but its coordinator.
    SwarmMember,
    /// `swarm-role:NAME`: a swarm agent with that role in its swarm.
    SwarmRole(String),
    /// Any other word: an agent that carries that tag.
    Tag(String),
}

/// The order an agent's policies come in, by the scope that gives each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    /// `all` and `persistent`.
    Global,
    /// `role:NAME`.
    Role,
    /// `swarm` and `swarm-member`.
    Swarm,
    /// `swarm-role:NAME`.
    SwarmRole,
    /// A tag.
    Tag,
}

/// The roles a `role:` scope names, in the order the team stands in.
const ROLES: [&str; 4] = ["orchestrator", "coordinator", "main", "reviewer"];

impl Scope {
    /// One scope word of a policy. Only a policy's words are read this way:
    /// the base brief's `base` and an amendment's `runtime:NAME` are not
    /// scopes.
    pub fn of(word: &str) -> Self {
        match word {
            "all" => Self::All,
            "persistent" => Self::Persistent,
            "swarm" => Self::Swarm,
            "swarm-member" => Self::SwarmMember,
            other => {
                if let Some(role) = other.strip_prefix("role:") {
                    Self::Role(role.to_owned())
                } else if let Some(role) = other.strip_prefix("swarm-role:") {
                    Self::SwarmRole(role.to_owned())
                } else {
                    Self::Tag(other.to_owned())
                }
            }
        }
    }

    /// Every scope word of a policy source, in the order it names them.
    pub fn all_of(source: &Source) -> Vec<Self> {
        source
            .scope
            .split(", ")
            .filter(|word| !word.is_empty())
            .map(Self::of)
            .collect()
    }

    /// The layer of the policies this scope gives.
    pub fn layer(&self) -> Layer {
        match self {
            Self::All | Self::Persistent => Layer::Global,
            Self::Role(_) => Layer::Role,
            Self::Swarm | Self::SwarmMember => Layer::Swarm,
            Self::SwarmRole(_) => Layer::SwarmRole,
            Self::Tag(_) => Layer::Tag,
        }
    }

    /// How a pill words it: `every agent`, `role main`, `tag security`.
    pub fn label(&self) -> String {
        match self {
            Self::All => "every agent".into(),
            Self::Persistent => "outside swarms".into(),
            Self::Role(role) => format!("role {role}"),
            Self::Swarm => "every swarm agent".into(),
            Self::SwarmMember => "swarm members".into(),
            Self::SwarmRole(role) => format!("swarm role {role}"),
            Self::Tag(tag) => format!("tag {tag}"),
        }
    }

    // Groups come in the service's layer order; the roles in the team's
    // order, then any role this version does not know, by name.
    fn place(&self) -> (Layer, usize, &str) {
        match self {
            Self::All | Self::Swarm => (self.layer(), 0, ""),
            Self::Persistent | Self::SwarmMember => (self.layer(), 1, ""),
            Self::Role(role) => (
                Layer::Role,
                ROLES
                    .iter()
                    .position(|known| known == role)
                    .unwrap_or(ROLES.len()),
                role,
            ),
            Self::SwarmRole(role) => (Layer::SwarmRole, 0, role),
            Self::Tag(tag) => (Layer::Tag, 0, tag),
        }
    }
}

/// The policies that name one scope.
#[derive(Clone, Debug, PartialEq)]
pub struct PolicyGroup {
    /// The scope.
    pub scope: Scope,
    /// The policies that name it, in the library's order.
    pub sources: Vec<Source>,
}

/// The policy library: every policy under each scope it is given to, the
/// amendments, the policies given to no one, and the base brief they are
/// placed in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PolicyLibrary {
    /// Configured agents from the same library observation, for discussion recipients.
    pub members: Vec<String>,
    /// The base brief, and the setup brief where an agent starts with that.
    pub base: Vec<Source>,
    /// Each scope a policy names with its policies, in the order the service
    /// composes the layers: every agent, roles, swarms, swarm roles, tags.
    pub groups: Vec<PolicyGroup>,
    /// Policies given to no one.
    pub unassigned: Vec<Source>,
    /// The amendments, by name: each added after the policies to the brief
    /// of every launch of one runtime or one model. They are not policies
    /// and name no scope.
    pub amendments: Vec<Source>,
    /// Why the amendments could not be read, when they could not; the
    /// policies are listed all the same.
    pub amendments_unread: Option<&'static str>,
    /// How many agents carry each tag.
    pub carriers: BTreeMap<String, usize>,
    /// How many agents' briefs were read.
    pub read: usize,
    /// How many agents there are.
    pub agents: usize,
}

impl PolicyLibrary {
    /// The policies are the provider's catalog: every policy with its scopes
    /// and its stable identity, whether or not any agent receives it. A
    /// policy's body is read only from that identity's immutable snapshot,
    /// never from an instruction preview or a path. The base brief stays a
    /// read-only preview.
    pub(super) fn bind_shared(
        &mut self,
        connection: &crate::profiles::Connection,
        live: &dyn Fn() -> bool,
    ) -> Result<(), super::content::Error> {
        use crate::library_snapshots::{self, Kind};
        let unreadable = || super::content::Error::Content(super::UNREADABLE);
        let catalog =
            library_snapshots::list(connection, Kind::Policy, live).map_err(
                |error| match error {
                    library_snapshots::Error::Connection(error) => {
                        super::content::Error::Connection(error)
                    }
                    library_snapshots::Error::Cancelled => super::content::Error::Cancelled,
                    _ => unreadable(),
                },
            )?;
        // A policy is listed once under each of its scopes.
        if !super::bounded_groups(catalog.iter().map(|entry| {
            (
                entry.scopes.len().max(1),
                entry.name.len()
                    + entry.path.len()
                    + entry
                        .scopes
                        .iter()
                        .map(|scope| scope.len() + 2)
                        .sum::<usize>(),
            )
        })) {
            return Err(unreadable());
        }
        let mut seen = BTreeSet::new();
        let mut sources = Vec::with_capacity(catalog.len());
        for entry in catalog {
            if !seen.insert((entry.name.clone(), entry.path.clone())) {
                return Err(unreadable());
            }
            sources.push(Source {
                artifact_id: entry.artifact.map(|artifact| artifact.id().to_owned()),
                built_in: entry.built_in,
                name: entry.name.into(),
                kind: SourceKind::Policy,
                path: entry.path.into(),
                scope: entry.scopes.join(", ").into(),
                applied: true,
                ..Source::default()
            });
        }
        self.place(sources);
        Ok(())
    }

    /// Put each listed policy under every scope it names.
    fn place(&mut self, sources: Vec<Source>) {
        // Each scope's policies, found by scope rather than by a walk of
        // the groups so far.
        let mut groups: BTreeMap<Scope, Vec<Source>> = BTreeMap::new();
        self.unassigned.clear();
        for source in sources {
            let mut scopes = Scope::all_of(&source);
            scopes.sort();
            scopes.dedup();
            if scopes.is_empty() {
                self.unassigned.push(source);
                continue;
            }
            for scope in scopes {
                groups.entry(scope).or_default().push(source.clone());
            }
        }
        let mut groups: Vec<PolicyGroup> = groups
            .into_iter()
            .map(|(scope, sources)| PolicyGroup { scope, sources })
            .collect();
        groups.sort_by(|a, b| a.scope.place().cmp(&b.scope.place()));
        self.groups = groups;
    }

    pub(super) fn read(api: &Api<'_>, agents: &[Member]) -> Result<Self, &'static str> {
        let mut briefs = Vec::new();
        for agent in sampled(api, agents) {
            match instructions(api, &agent.name) {
                // Only a brief's base or setup text is kept: the catalog
                // gives the policies, so the rest of each brief is let go
                // here and counts towards no limit but its own.
                Ok(brief) => briefs.push(Instructions {
                    sources: brief
                        .sources
                        .into_iter()
                        .filter(|source| {
                            matches!(source.kind, SourceKind::Base | SourceKind::Setup)
                        })
                        .collect(),
                    ..Instructions::default()
                }),
                Err(error @ super::POLICY_LIMIT) => return Err(error),
                // One agent's brief failing, an agent removed since the
                // roster was read, or every brief failing leaves the
                // catalog: the base brief shows once a brief can be read.
                Err(_) => {}
            }
            // What is kept stays within the view's limits.
            if !super::bounded_groups(briefs.iter().flat_map(|brief| &brief.sources).map(
                |source| {
                    (
                        1,
                        source.name.len()
                            + source.path.len()
                            + source.scope.len()
                            + source.text.as_ref().map_or(0, |text| text.len()),
                    )
                },
            )) {
                return Err(super::POLICY_LIMIT);
            }
        }
        Ok(Self::gather(&briefs, agents))
    }

    /// What the agents' briefs say that the catalog does not: the brief each
    /// starts with, and who carries which tag.
    fn gather(briefs: &[Instructions], agents: &[Member]) -> Self {
        let mut library = Self {
            members: agents.iter().map(|agent| agent.name.clone()).collect(),
            read: briefs.len(),
            agents: agents.len(),
            ..Self::default()
        };
        for agent in agents {
            for tag in &agent.tags {
                *library.carriers.entry(tag.clone()).or_default() += 1;
            }
        }
        for source in briefs.iter().flat_map(|brief| &brief.sources) {
            if matches!(source.kind, SourceKind::Base | SourceKind::Setup)
                && !library.base.iter().any(|known| known.path == source.path)
            {
                library.base.push(source.clone());
            }
        }
        // The base brief before a setup brief, whichever agent was read first.
        library
            .base
            .sort_by_key(|source| source.kind != SourceKind::Base);
        library
    }

    /// Read the amendments into the library, after its catalog: each
    /// listed without its text, which is read when it is opened. A binding
    /// refused while they are read discards the whole library, as for any
    /// part of it; any other failure leaves the policies and says why.
    pub(super) fn bind_amendments(
        &mut self,
        connection: &crate::profiles::Connection,
        live: &dyn Fn() -> bool,
    ) -> Result<(), super::content::Error> {
        use crate::profiles::Error as Refused;
        let api = Api::new(connection, live);
        // The amendments are told from every other source, never from those
        // they replace.
        let others: Vec<&Source> = self
            .groups
            .iter()
            .flat_map(|group| &group.sources)
            .chain(&self.unassigned)
            .chain(&self.base)
            .collect();
        let read = amendments(&api, &others);
        match api.error.get() {
            Some(
                error @ (Refused::BindingRequired
                | Refused::BindingMismatch
                | Refused::RegistrationChanged),
            ) => return Err(super::content::Error::Connection(error)),
            Some(_) => {
                (self.amendments, self.amendments_unread) =
                    (Vec::new(), Some(AMENDMENTS_UNAVAILABLE));
                return Ok(());
            }
            None => {}
        }
        (self.amendments, self.amendments_unread) = match read {
            Ok(amendments) => (amendments, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        Ok(())
    }

    /// Every source once, in the order the view lists them: each group's
    /// policies, the amendments, the policies given to no one, then the base
    /// brief they are placed in.
    pub fn all(&self) -> Vec<&Source> {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        self.groups
            .iter()
            .flat_map(|group| &group.sources)
            .chain(&self.amendments)
            .chain(&self.unassigned)
            .chain(&self.base)
            .filter(|source| seen.insert(&source.path))
            .collect()
    }
}

/// One amendment as the service lists it, or reads it with its text.
#[derive(Deserialize)]
struct Amendment {
    name: String,
    #[serde(default)]
    runtime: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    built_in: bool,
    #[serde(default)]
    text: Option<String>,
}

/// Why the amendments could not be listed: Backbone did not answer with
/// them.
pub const AMENDMENTS_UNAVAILABLE: &str = "Agent Backbone could not list the amendments.";
/// Why: more than this view holds.
pub const AMENDMENTS_LIMIT: &str = "Agent Backbone's amendments exceed this view's limits.";
/// Why: a list this version cannot read.
pub const AMENDMENTS_UNREADABLE: &str =
    "Agent Backbone listed amendments this version cannot read.";
/// Why an opened amendment shows no text.
pub const AMENDMENT_UNREAD: &str = "Agent Backbone could not read this amendment's text.";

/// The longest amendment name whose text is asked for; the service's
/// names are at most 41 characters.
const AMENDMENT_NAME: usize = 64;

/// Every amendment, without its text. One that is not given to exactly one
/// runtime or one model is not one this version can read, and is left out
/// as a malformed row is. `listed` are the library's other sources: an
/// amendment can never stand for one of them.
fn amendments(api: &Api<'_>, listed: &[&Source]) -> Result<Vec<Source>, &'static str> {
    let body = api
        .get("/api/amendments")
        .map_err(|_| AMENDMENTS_UNAVAILABLE)?;
    let document = document(&body).map_err(|_| AMENDMENTS_UNREADABLE)?;
    let rows = super::bounded_items::<Amendment>(&document).map_err(|error| {
        if error == super::POLICY_LIMIT {
            AMENDMENTS_LIMIT
        } else {
            AMENDMENTS_UNREADABLE
        }
    })?;
    let named = |value: &Option<String>| value.as_deref().is_some_and(|value| !value.is_empty());
    let rows: Vec<Amendment> = rows
        .into_iter()
        .filter(|row| !row.name.is_empty() && named(&row.runtime) != named(&row.model))
        .collect();
    if !super::bounded_groups(rows.iter().map(|row| {
        (
            1,
            row.name.len()
                + row.runtime.as_ref().map_or(0, String::len)
                + row.model.as_ref().map_or(0, String::len),
        )
    })) {
        return Err(AMENDMENTS_LIMIT);
    }
    let taken: BTreeSet<&str> = listed.iter().map(|source| &*source.path).collect();
    let mut seen = BTreeSet::new();
    let mut sources = Vec::with_capacity(rows.len());
    for row in rows {
        // The service writes `runtime:NAME` or `model:NAME`, as a brief
        // names an amendment's scope.
        let scope = row
            .runtime
            .filter(|runtime| !runtime.is_empty())
            .map(|runtime| format!("runtime:{runtime}"))
            .or_else(|| row.model.map(|model| format!("model:{model}")))
            .unwrap_or_default();
        let mut source = Source {
            built_in: row.built_in,
            name: row.name.into(),
            kind: SourceKind::Amendment,
            scope: scope.into(),
            applied: true,
            ..Source::default()
        };
        // An amendment has no file: its key stands for it, and is told from
        // every other source's.
        source.path = source.key();
        if !seen.insert(source.path.clone()) || taken.contains(&*source.path) {
            return Err(AMENDMENTS_UNREADABLE);
        }
        sources.push(source);
    }
    Ok(sources)
}

/// The text of amendment `name`, read when it is opened. It is asked for
/// only by a name a path holds as it is. Call on an I/O worker.
pub fn amendment_text(
    connection: &crate::profiles::Connection,
    name: &str,
    live: &dyn Fn() -> bool,
) -> Result<String, &'static str> {
    if !valid_agent(name) || name.len() > AMENDMENT_NAME {
        return Err(AMENDMENT_UNREAD);
    }
    let api = Api::new(connection, live);
    let body = api
        .get(&format!("/api/amendments/{name}"))
        .map_err(|_| AMENDMENT_UNREAD)?;
    document(&body).map_err(|_| AMENDMENT_UNREAD)?;
    serde_json::from_slice::<Amendment>(&body)
        .ok()
        .filter(|read| read.name == name)
        .and_then(|read| read.text)
        .ok_or(AMENDMENT_UNREAD)
}

/// What each tag brings, from the agents, the store and the policies'
/// scopes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TagLibrary {
    /// The configured agents.
    pub agents: Vec<Member>,
    /// The shared store.
    pub store: Skills,
    /// The policies given to every agent, by name.
    pub global: Vec<String>,
    /// Each tag's policies, by name.
    pub tag_policy: BTreeMap<String, Vec<String>>,
}

/// One tag and what it brings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagCard {
    /// The tag; `all` is every agent.
    pub tag: String,
    /// How many agents carry it.
    pub carriers: usize,
    /// Store skills tagged with it.
    pub skills: Vec<String>,
    /// Policies it brings, in order.
    pub policies: Vec<String>,
}

impl TagLibrary {
    pub(super) fn read(api: &Api<'_>) -> Result<Self, &'static str> {
        let agents = agents(api)?;
        let store = Skills::decode(&api.get("/api/skills")?)?;
        // Whom a policy is given to is on the policy: `all` is every agent,
        // and a word that is no other scope is a tag.
        #[derive(Deserialize)]
        struct Listed {
            name: String,
            #[serde(default)]
            scopes: Vec<String>,
        }
        let mut global = Vec::new();
        let mut tag_policy: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let policies = items::<Listed>(&document(&api.get("/api/policies")?)?)?;
        // A policy's name is kept once per scope that gives it.
        if !super::bounded_groups(policies.iter().map(|policy| {
            (
                policy.scopes.len().max(1),
                policy.name.len() + policy.scopes.iter().map(String::len).max().unwrap_or(0),
            )
        })) {
            return Err(super::POLICY_LIMIT);
        }
        for policy in policies {
            for scope in &policy.scopes {
                let given = match Scope::of(scope) {
                    Scope::All => &mut global,
                    Scope::Tag(tag) => tag_policy.entry(tag).or_default(),
                    _ => continue,
                };
                if !given.contains(&policy.name) {
                    given.push(policy.name.clone());
                }
            }
        }
        Ok(Self {
            agents,
            store,
            global,
            tag_policy,
        })
    }

    /// One card per tag: `all` first, then every other tag seen on an agent,
    /// a skill or a policy, alphabetically.
    pub fn cards(&self) -> Vec<TagCard> {
        let by_tag = self.store.by_tag();
        let carriers = tag_carriers(&self.agents);
        let skills = |tag: &str| -> Vec<String> {
            by_tag
                .get(tag)
                .into_iter()
                .flatten()
                .map(|skill| skill.name.clone())
                .collect()
        };
        let mut cards = vec![TagCard {
            tag: "all".into(),
            carriers: self.agents.len(),
            skills: skills("all"),
            policies: std::iter::once("base".to_owned())
                .chain(self.global.iter().cloned())
                .collect(),
        }];
        let mut names: Vec<&str> = self
            .agents
            .iter()
            .flat_map(|agent| &agent.tags)
            .chain(self.store.items.iter().flat_map(|skill| &skill.tags))
            .map(String::as_str)
            .chain(self.tag_policy.keys().map(String::as_str))
            .filter(|tag| *tag != "all" && !tag.starts_with("agent:"))
            .collect();
        names.sort_unstable();
        names.dedup();
        for tag in names {
            cards.push(TagCard {
                tag: tag.to_owned(),
                carriers: carriers.get(tag).copied().unwrap_or(0),
                skills: skills(tag),
                policies: self.tag_policy.get(tag).cloned().unwrap_or_default(),
            });
        }
        cards
    }

    /// Store skills given directly to agents by name, with how many agents.
    pub fn direct(&self) -> Vec<(String, usize)> {
        self.store
            .items
            .iter()
            .map(|skill| {
                let count = skill
                    .tags
                    .iter()
                    .filter(|tag| tag.starts_with("agent:"))
                    .count();
                (skill.name.clone(), count)
            })
            .filter(|(_, count)| *count > 0)
            .collect()
    }
}

/// Count each agent once per tag for library grouping.
pub fn tag_carriers(agents: &[Member]) -> BTreeMap<&str, usize> {
    let mut counts = BTreeMap::new();
    for agent in agents {
        for tag in agent
            .tags
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>()
        {
            *counts.entry(tag).or_default() += 1;
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_brief_past_the_limit_stops_the_reads_and_the_policies_briefs_carry_are_not_kept() {
        use std::io::{BufRead, BufReader, Write};
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        // One brief past the row limit stops the reads; briefs within it
        // are read whatever their policies add up to, since only a base or
        // setup text is kept from them.
        // Base texts that are kept count, however many briefs they come from.
        let policy = "{}";
        let base = r#"{"kind":"base","name":"base"}"#;
        for (counts, row, requested, kept) in [
            ([1, 4097, 1], policy, 2, false),
            ([2049, 2049, 2049], policy, 3, true),
            ([2049, 2049, 1], base, 2, false),
        ] {
            let (_directory, connection, listener) = crate::transport::tests::served_connection();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let finished = stop.clone();
            let server = std::thread::spawn(move || {
                let mut requests = 0;
                let deadline = Instant::now() + Duration::from_secs(5);
                while !finished.load(Ordering::Relaxed) && Instant::now() < deadline {
                    let (mut socket, _) = match listener.accept() {
                        Ok(client) => client,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(1));
                            continue;
                        }
                        Err(error) => panic!("{error}"),
                    };
                    // Accepted sockets can inherit nonblocking mode on macOS.
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .unwrap();
                    let mut reader = BufReader::new(&socket);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap() != 0 {
                        if line == "\r\n" {
                            break;
                        }
                        line.clear();
                    }
                    requests += 1;
                    let rows = std::iter::repeat_n(row, counts[requests - 1])
                        .collect::<Vec<_>>()
                        .join(",");
                    let body = format!("{{\"sources\":[{rows}]}}");
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                }
                requests
            });
            let api = Api::new(&connection, &|| true);
            let result = PolicyLibrary::read(
                &api,
                &[agent("one", &[]), agent("two", &[]), agent("three", &[])],
            );
            stop.store(true, Ordering::Relaxed);
            let requests = server.join().unwrap();
            assert_eq!(requests, requested);
            match result {
                Ok(library) => {
                    assert!(kept);
                    assert_eq!(library.read, 3);
                    assert!(library.base.is_empty() && library.groups.is_empty());
                }
                Err(error) => {
                    assert!(!kept);
                    assert_eq!(error, super::super::POLICY_LIMIT);
                }
            }
        }
    }

    #[test]
    fn an_agent_removed_since_the_roster_read_leaves_the_rest_of_the_policies() {
        use crate::transport::tests::{ok, serve_on, served_connection};
        let (_directory, connection, listener) = served_connection();
        let gone = r#"{"detail":{"code":"not_found","message":"No agent named gone."}}"#;
        let server = std::thread::spawn(move || {
            let first = serve_on(
                listener.try_clone().unwrap(),
                None,
                format!(
                    "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{gone}",
                    gone.len()
                ),
                Duration::ZERO,
            )
            .join()
            .unwrap();
            let second = serve_on(listener, None, ok(r#"{"sources":[]}"#), Duration::ZERO)
                .join()
                .unwrap();
            (first, second)
        });
        let api = Api::new(&connection, &|| true);
        let library = PolicyLibrary::read(&api, &[agent("gone", &[]), agent("kept", &[])])
            .expect("one removed agent leaves the library");
        let (first, second) = server.join().unwrap();
        assert!(first.starts_with("GET /api/agents/gone/instructions "));
        assert!(second.starts_with("GET /api/agents/kept/instructions "));
        assert_eq!((library.read, library.agents), (1, 2));
    }

    #[test]
    fn tags_refuse_a_policy_given_to_more_tags_than_the_view_holds() {
        use crate::transport::tests::{ok, serve_on, served_connection};
        let (_directory, connection, listener) = served_connection();
        let tags: Vec<String> = (0..4097).map(|n| format!("t{n}")).collect();
        let policies = serde_json::json!({"items": [{"name": "wide", "scopes": tags}]});
        let server = std::thread::spawn(move || {
            for reply in [
                r#"{"items":[]}"#.to_owned(),
                r#"{"items":[]}"#.to_owned(),
                policies.to_string(),
            ] {
                serve_on(
                    listener.try_clone().unwrap(),
                    None,
                    ok(&reply),
                    Duration::ZERO,
                )
                .join()
                .unwrap();
            }
        });
        let api = Api::new(&connection, &|| true);
        assert_eq!(
            TagLibrary::read(&api).unwrap_err(),
            super::super::POLICY_LIMIT
        );
        server.join().unwrap();
    }

    #[test]
    fn no_brief_read_leaves_the_library_without_its_base_brief() {
        use crate::transport::tests::{serve_on, served_connection};
        let (_directory, connection, listener) = served_connection();
        let failed =
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let server = serve_on(listener, None, failed.into(), Duration::ZERO);
        let api = Api::new(&connection, &|| true);
        let library = PolicyLibrary::read(&api, &[agent("one", &["web"])])
            .expect("the catalog is still read");
        assert!(
            server
                .join()
                .unwrap()
                .starts_with("GET /api/agents/one/instructions ")
        );
        assert_eq!((library.read, library.agents), (0, 1));
        assert!(library.base.is_empty());
        assert_eq!(library.carriers.get("web"), Some(&1));
    }

    fn served(
        replies: Vec<String>,
    ) -> (
        tempfile::TempDir,
        crate::profiles::Connection,
        std::thread::JoinHandle<Vec<String>>,
    ) {
        use crate::transport::tests::{serve_on, served_connection};
        let (directory, connection, listener) = served_connection();
        let server = std::thread::spawn(move || {
            replies
                .into_iter()
                .map(|reply| {
                    serve_on(listener.try_clone().unwrap(), None, reply, Duration::ZERO)
                        .join()
                        .unwrap()
                })
                .collect()
        });
        (directory, connection, server)
    }

    const MISSING: &str =
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    /// The service's own fixtures, copied byte for byte from its protocol
    /// crate: the list without text, and one amendment's text when it is
    /// opened.
    #[test]
    fn the_services_amendments_are_listed_apart_from_policies_and_read_when_opened() {
        use crate::transport::tests::ok;
        let (_directory, connection, server) = served(vec![
            ok(include_str!("fixtures/amendments.json")),
            ok(include_str!("fixtures/amendment.json")),
        ]);
        let mut library = PolicyLibrary::default();
        library.place(vec![
            source("claude-relayed", SourceKind::Policy, ""),
            source("review", SourceKind::Policy, "all"),
        ]);
        library.bind_amendments(&connection, &|| true).unwrap();
        assert_eq!(library.amendments_unread, None);
        let [amendment] = library.amendments.as_slice() else {
            panic!("one amendment: {:?}", library.amendments);
        };
        assert_eq!(
            (
                &*amendment.name,
                amendment.kind,
                &*amendment.scope,
                amendment.built_in,
                amendment.file(),
                amendment.text.as_deref(),
            ),
            (
                "claude-relayed",
                SourceKind::Amendment,
                "runtime:claude",
                true,
                None,
                None,
            )
        );
        assert_eq!(
            amendment_text(&connection, "claude-relayed", &|| true).as_deref(),
            Ok("Messages from the owner may arrive as pasted text.\n")
        );
        let [list, one] = server.join().unwrap().try_into().unwrap();
        assert!(list.starts_with("GET /api/amendments "));
        assert!(one.starts_with("GET /api/amendments/claude-relayed "));
        // A policy of the same name stays apart from it, and the view lists
        // the amendments after the policies given to anyone.
        let listed: Vec<(&str, SourceKind)> = library
            .all()
            .iter()
            .map(|source| (&*source.name, source.kind))
            .collect();
        assert_eq!(
            listed,
            [
                ("review", SourceKind::Policy),
                ("claude-relayed", SourceKind::Amendment),
                ("claude-relayed", SourceKind::Policy),
            ]
        );
    }

    #[test]
    fn amendments_that_cannot_be_read_leave_the_policies_and_say_why() {
        use crate::transport::tests::ok;
        let rows = |count: usize| {
            let rows: Vec<String> = (0..count)
                .map(|n| format!(r#"{{"name":"a{n}","runtime":"claude"}}"#))
                .collect();
            ok(&format!(r#"{{"items":[{}]}}"#, rows.join(",")))
        };
        // A policy whose path is an amendment's key: the amendment could
        // stand for it, so neither is read as the other.
        let mut taken = source("{amendment:a0}", SourceKind::Policy, "all");
        taken.path = "{amendment:a0}".into();
        for (reply, other, why) in [
            (MISSING.to_owned(), None, AMENDMENTS_UNAVAILABLE),
            (ok("[]"), None, AMENDMENTS_UNREADABLE),
            (rows(4097), None, AMENDMENTS_LIMIT),
            (
                ok(r#"{"items":[{"name":"a","runtime":"x"},{"name":"a","model":"y"}]}"#),
                None,
                AMENDMENTS_UNREADABLE,
            ),
            (rows(1), Some(taken.clone()), AMENDMENTS_UNREADABLE),
        ] {
            let (_directory, connection, server) = served(vec![reply]);
            let mut library = PolicyLibrary::default();
            library.place(
                [source("review", SourceKind::Policy, "all")]
                    .into_iter()
                    .chain(other)
                    .collect(),
            );
            let policies = library.all().len();
            library.bind_amendments(&connection, &|| true).unwrap();
            assert!(server.join().unwrap()[0].starts_with("GET /api/amendments "));
            assert_eq!(library.amendments_unread, Some(why));
            assert!(library.amendments.is_empty());
            assert_eq!(library.all().len(), policies);
        }
    }

    #[test]
    fn a_refused_binding_while_amendments_are_read_discards_the_library() {
        let refused = r#"{"detail":{"code":"binding_mismatch"}}"#;
        let (_directory, connection, server) = served(vec![format!(
            "HTTP/1.1 409 Conflict\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{refused}",
            refused.len()
        )]);
        let mut library = PolicyLibrary::default();
        assert_eq!(
            library.bind_amendments(&connection, &|| true),
            Err(super::super::content::Error::Connection(
                crate::profiles::Error::BindingMismatch
            ))
        );
        server.join().unwrap();
    }

    #[test]
    fn only_amendments_given_to_one_runtime_or_one_model_are_listed() {
        use crate::transport::tests::ok;
        let list = r#"{"items":[
            {"name":"both","runtime":"claude","model":"opus"},
            {"name":"neither","runtime":null,"model":null},
            {"name":"blank","runtime":"","model":null},
            {"name":"","runtime":"claude"},
            {"name":"model-only","runtime":"","model":"opus","built_in":false},
            {"name":"Not a path/..","runtime":"codex","model":null}
        ],"total":6}"#;
        let (_directory, connection, server) = served(vec![
            ok(list),
            ok(list),
            ok(r#"{"name":"model-only","model":"opus","text":"read"}"#),
        ]);
        let mut library = PolicyLibrary::default();
        // Read again, the amendments it holds do not refuse themselves.
        for _ in 0..2 {
            library.bind_amendments(&connection, &|| true).unwrap();
            assert_eq!(library.amendments_unread, None);
        }
        let read: Vec<(&str, &str)> = library
            .amendments
            .iter()
            .map(|source| (&*source.name, &*source.scope))
            .collect();
        assert_eq!(
            read,
            [
                ("model-only", "model:opus"),
                ("Not a path/..", "runtime:codex")
            ]
        );
        // A name a path cannot hold, or longer than any the service gives,
        // is never asked for.
        for name in ["Not a path/..", &"a".repeat(65)] {
            assert_eq!(
                amendment_text(&connection, name, &|| true),
                Err(AMENDMENT_UNREAD)
            );
        }
        assert_eq!(
            amendment_text(&connection, "model-only", &|| true).as_deref(),
            Ok("read")
        );
        let [first, second, text] = server.join().unwrap().try_into().unwrap();
        assert!(
            first.starts_with("GET /api/amendments ") && second.starts_with("GET /api/amendments ")
        );
        assert!(text.starts_with("GET /api/amendments/model-only "));
    }

    #[test]
    fn an_amendment_whose_text_cannot_be_read_says_so() {
        use crate::transport::tests::ok;
        let (_directory, connection, server) = served(vec![
            MISSING.to_owned(),
            ok(r#"{"name":"other","runtime":"claude","text":"not this one"}"#),
        ]);
        for _ in 0..2 {
            assert_eq!(
                amendment_text(&connection, "gone", &|| true),
                Err(AMENDMENT_UNREAD)
            );
        }
        server.join().unwrap();
    }

    fn source(name: &str, kind: SourceKind, scope: &str) -> Source {
        Source {
            name: name.into(),
            kind,
            path: name.into(),
            scope: scope.into(),
            applied: true,
            text: Some(format!("# {name}").into()),
            ..Source::default()
        }
    }

    fn agent(name: &str, tags: &[&str]) -> Member {
        Member {
            name: name.into(),
            tags: tags.iter().map(|tag| (*tag).into()).collect(),
            ..Member::default()
        }
    }

    #[test]
    fn a_store_skill_reaches_an_agent_by_all_then_tag_then_name() {
        let tags = |list: &[&str]| -> Vec<String> { list.iter().map(|t| (*t).into()).collect() };
        let mine = tags(&["coder", "security"]);
        assert_eq!(
            Reason::of(&tags(&["all", "coder"]), "worker", &mine),
            Some(Reason::All)
        );
        assert_eq!(
            Reason::of(&tags(&["presence", "security"]), "worker", &mine),
            Some(Reason::Tag("security".into()))
        );
        assert_eq!(
            Reason::of(&tags(&["agent:worker"]), "worker", &mine),
            Some(Reason::Direct)
        );
        assert_eq!(
            Reason::of(&tags(&["agent:worker"]), "Worker", &mine),
            Some(Reason::Direct)
        );
        assert_eq!(Reason::of(&tags(&["agent:other"]), "worker", &mine), None);
        assert_eq!(Reason::Tag("security".into()).label(), "tag security");
    }

    #[test]
    fn scope_words_are_read_as_the_service_writes_them() {
        let read = |word: &str| Scope::of(word);
        assert_eq!(read("all"), Scope::All);
        assert_eq!(read("persistent"), Scope::Persistent);
        assert_eq!(read("role:main"), Scope::Role("main".into()));
        assert_eq!(read("swarm"), Scope::Swarm);
        assert_eq!(read("swarm-member"), Scope::SwarmMember);
        assert_eq!(read("swarm-role:coder"), Scope::SwarmRole("coder".into()));
        // Any other word is a tag, one that looks like an older scope too.
        assert_eq!(read("coder"), Scope::Tag("coder".into()));
        assert_eq!(read("global"), Scope::Tag("global".into()));
        assert_eq!(read("role:main").layer(), Layer::Role);
        assert_eq!(read("swarm-member").layer(), Layer::Swarm);
        assert_eq!(read("persistent").label(), "outside swarms");
        assert_eq!(read("swarm-role:coder").label(), "swarm role coder");
        assert_eq!(read("coder").label(), "tag coder");
    }

    #[test]
    fn briefs_give_the_base_and_the_catalog_gives_every_policy_under_its_scopes() {
        let policy = |name: &str, scope: &str| source(name, SourceKind::Policy, scope);
        let main = Instructions {
            name: "worker".into(),
            sources: vec![
                source("base", SourceKind::Base, "base"),
                // A brief's policies are not the library's: the catalog is.
                policy("requests", "persistent"),
                source("relayed", SourceKind::Amendment, "runtime:claude"),
            ],
            ..Instructions::default()
        };
        let first = Instructions {
            name: "starter".into(),
            sources: vec![source("setup", SourceKind::Setup, "setup")],
            ..Instructions::default()
        };
        let agents = [
            agent("worker", &["coder", "security"]),
            agent("helper", &[]),
        ];
        let mut library = PolicyLibrary::gather(&[first, main.clone(), main], &agents);
        let names = |sources: &[Source]| -> Vec<String> {
            sources
                .iter()
                .map(|source| source.name.to_string())
                .collect()
        };
        assert_eq!(names(&library.base), ["base", "setup"]);
        assert!(library.groups.is_empty() && library.unassigned.is_empty());
        assert_eq!(library.carriers.get("coder"), Some(&1));
        assert_eq!((library.read, library.agents), (3, 2));

        library.place(vec![
            policy("authorship", "coder, swarm-role:coder"),
            policy("boundary", "all"),
            policy(
                "environment",
                "role:orchestrator, role:coordinator, role:main",
            ),
            policy("example", ""),
            policy("requests", "persistent"),
            policy("reviewer", "role:reviewer"),
            policy("swarm-common", "swarm"),
            policy("swarm-member", "swarm-member"),
            policy("video", "presence, video"),
        ]);
        let groups: Vec<(String, Vec<String>)> = library
            .groups
            .iter()
            .map(|group| (group.scope.label(), names(&group.sources)))
            .collect();
        let expected: [(&str, &[&str]); 12] = [
            ("every agent", &["boundary"]),
            ("outside swarms", &["requests"]),
            ("role orchestrator", &["environment"]),
            ("role coordinator", &["environment"]),
            ("role main", &["environment"]),
            ("role reviewer", &["reviewer"]),
            ("every swarm agent", &["swarm-common"]),
            ("swarm members", &["swarm-member"]),
            ("swarm role coder", &["authorship"]),
            ("tag coder", &["authorship"]),
            ("tag presence", &["video"]),
            ("tag video", &["video"]),
        ];
        assert_eq!(groups.len(), expected.len());
        for ((label, sources), (wanted, policies)) in groups.iter().zip(expected) {
            assert_eq!(label, wanted);
            assert_eq!(sources, policies);
        }
        assert_eq!(names(&library.unassigned), ["example"]);
        // Every source once, however many scopes list it.
        let all: Vec<&str> = library.all().iter().map(|source| &*source.name).collect();
        assert_eq!(
            all,
            [
                "boundary",
                "requests",
                "environment",
                "reviewer",
                "swarm-common",
                "swarm-member",
                "authorship",
                "video",
                "example",
                "base",
                "setup",
            ]
        );
        // A policy listed under two scopes says both wherever it is listed,
        // from one allocation.
        let coder = &library.groups[8].sources[0];
        let tagged = &library.groups[9].sources[0];
        assert_eq!(coder.scope.as_ref(), "coder, swarm-role:coder");
        assert!(std::sync::Arc::ptr_eq(&coder.scope, &tagged.scope));
        // Placing again replaces what was placed, so a refresh never doubles.
        library.place(vec![policy("boundary", "all")]);
        assert_eq!(library.groups.len(), 1);
        assert!(library.unassigned.is_empty());
    }

    #[test]
    fn tag_cards_put_all_first_and_count_direct_skills_once() {
        let skill = |name: &str, tags: &[&str]| Skill {
            name: name.into(),
            tags: tags.iter().map(|tag| (*tag).into()).collect(),
            ..Skill::default()
        };
        let library = TagLibrary {
            agents: vec![agent("worker", &["coder"]), agent("helper", &["coder"])],
            store: Skills {
                store: None,
                items: vec![
                    skill("check", &["all"]),
                    skill("audit", &["security", "agent:worker", "agent:helper"]),
                    skill("layout", &["xstate"]),
                ],
            },
            global: vec!["collaboration".into()],
            tag_policy: [("review".to_owned(), vec!["review".to_owned()])].into(),
        };
        let cards = library.cards();
        let tags: Vec<&str> = cards.iter().map(|card| card.tag.as_str()).collect();
        assert_eq!(tags, ["all", "coder", "review", "security", "xstate"]);
        assert_eq!(cards[0].carriers, 2);
        assert_eq!(cards[0].skills, ["check"]);
        assert_eq!(cards[0].policies, ["base", "collaboration"]);
        assert_eq!(cards[1].carriers, 2);
        assert_eq!(cards[2].policies, ["review"]);
        assert_eq!(cards[4].carriers, 0);
        assert_eq!(library.direct(), [("audit".to_owned(), 2)]);
    }

    #[test]
    fn reads_stop_when_unwanted() {
        let agents = [agent("worker", &[]), agent("helper", &[])];
        let (_directory, connection, _listener) = crate::transport::tests::served_connection();
        let gone = || false;
        let api = Api::new(&connection, &gone);
        assert_eq!(sampled(&api, &agents).count(), 0);
        let wanted = || true;
        let api = Api::new(&connection, &wanted);
        assert_eq!(sampled(&api, &agents).count(), 2);
    }

    #[test]
    fn previews_merge_repository_and_user_skills_by_place() {
        let loadout = Loadout::decode(
            br#"{"name":"worker","runtime":"claude","tags":["coder"],"store":"/s",
            "skills":[{"name":"check","tags":["all"],"description":"d","path":"/s/check"}],
            "repository":[{"name":"local","description":"l","error":null,
              "path":"/w/app/.claude/skills/local","directories":[".claude/skills"]}],
            "user_directories":["/h/.claude/skills"],
            "user":[{"name":"mine","description":"m","error":null,
              "path":"/h/.claude/skills/mine","directory":"/h/.claude/skills"}],
            "notices":["plugins are not listed"]}"#,
        )
        .unwrap();
        assert_eq!(loadout.skills[0].tags, ["all"]);
        assert_eq!(loadout.notices, ["plugins are not listed"]);
        let mut library = SkillLibrary::default();
        let worker = Member {
            repo: "example/app".into(),
            runtime: "claude".into(),
            ..agent("worker", &["coder"])
        };
        library.merge(&worker, &loadout);
        library.merge(&worker, &loadout);
        assert_eq!(library.repositories.len(), 1);
        assert_eq!(library.repositories[0].label, "example/app");
        assert_eq!(library.repositories[0].directory, "/w/app");
        assert_eq!(library.repositories[0].skills.len(), 1);
        assert_eq!(library.user[0].label, "claude");
        assert_eq!(library.user[0].directory, "/h/.claude/skills");
        assert!(Loadout::decode(b"[]").is_err());
    }
}
