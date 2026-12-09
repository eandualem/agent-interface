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

/// The section of the Policies page a policy is listed in, once, with every
/// scope it names on its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    /// Given to every agent, to every agent outside a swarm, or to more than
    /// one role: the base every persistent agent shares.
    Universal,
    /// Given to one role, and perhaps to swarm agents too.
    Roles,
    /// Given only to the agents of swarms.
    Swarm,
    /// Given to a tag, and not to every agent or every agent outside a
    /// swarm.
    Domain,
}

impl Category {
    /// The section of a policy that names `scopes`, none of them twice; a
    /// policy that names none is given to no one and has none.
    pub fn of(scopes: &[Scope]) -> Option<Self> {
        let any = |test: fn(&Scope) -> bool| scopes.iter().any(test);
        let every = |test: fn(&Scope) -> bool| scopes.iter().all(test);
        Some(if scopes.is_empty() {
            return None;
        } else if any(|scope| matches!(scope, Scope::All | Scope::Persistent)) {
            Self::Universal
        } else if any(|scope| matches!(scope, Scope::Tag(_))) {
            Self::Domain
        } else if every(|scope| {
            matches!(
                scope,
                Scope::Swarm | Scope::SwarmMember | Scope::SwarmRole(_)
            )
        }) {
            Self::Swarm
        } else {
            // One role, with or without swarm scopes, is that role's; more
            // than one is shared.
            match scopes
                .iter()
                .filter(|scope| matches!(scope, Scope::Role(_)))
                .count()
            {
                1 => Self::Roles,
                _ => Self::Universal,
            }
        })
    }
}

/// The policies of one section.
#[derive(Clone, Debug, PartialEq)]
pub struct PolicyCategory {
    /// The section.
    pub category: Category,
    /// Its policies, by the first layer that gives each, then in the
    /// library's order.
    pub sources: Vec<Source>,
}

/// The policy library: every policy once, in the section its scopes place it
/// in, the amendments, the policies given to no one, and the base brief they are
/// placed in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PolicyLibrary {
    /// Configured agents from the same library observation, for discussion recipients.
    pub members: Vec<String>,
    /// The base brief, and the setup brief where an agent starts with that.
    pub base: Vec<Source>,
    /// Each section that holds a policy, in the order of [`Category`].
    pub categories: Vec<PolicyCategory>,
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
        // A policy is listed once, with its scopes.
        if !super::bounded_groups(catalog.iter().map(|entry| {
            (
                1,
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
                has_default: entry.has_default,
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

    /// Put each listed policy in the one section its scopes place it in.
    fn place(&mut self, sources: Vec<Source>) {
        let mut categories: BTreeMap<Category, Vec<Source>> = BTreeMap::new();
        self.unassigned.clear();
        for source in sources {
            let mut scopes = Scope::all_of(&source);
            scopes.sort();
            scopes.dedup();
            match Category::of(&scopes) {
                Some(category) => categories.entry(category).or_default().push(source),
                None => self.unassigned.push(source),
            }
        }
        // Within a section, by the first layer that gives each policy:
        // roles in the team's order.
        let first = |source: &Source| {
            Scope::all_of(source)
                .iter()
                .map(|scope| {
                    let (layer, at, name) = scope.place();
                    (layer, at, name.to_owned())
                })
                .min()
        };
        self.categories = categories
            .into_iter()
            .map(|(category, mut sources)| {
                sources.sort_by_cached_key(first);
                PolicyCategory { category, sources }
            })
            .collect();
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
            .categories
            .iter()
            .flat_map(|category| &category.sources)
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

    /// Every source once, in the order the view lists them: each section's
    /// policies, the amendments, the policies given to no one, then the base
    /// brief they are placed in, unless it has no words of its own.
    pub fn all(&self) -> Vec<&Source> {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        self.categories
            .iter()
            .flat_map(|category| &category.sources)
            .chain(&self.amendments)
            .chain(&self.unassigned)
            .chain(self.base.iter().filter(|source| !source.bare()))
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
                    assert!(library.base.is_empty() && library.categories.is_empty());
                }
                Err(error) => {
                    assert!(!kept);
                    assert_eq!(error, super::super::POLICY_LIMIT);
                }
            }
        }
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

    fn agent(name: &str, tags: &[&str]) -> Member {
        Member {
            name: name.into(),
            tags: tags.iter().map(|tag| (*tag).into()).collect(),
            ..Member::default()
        }
    }

    #[test]
    fn scope_category_and_reason_classify_policies_and_skills_deterministically() {
        // Category rules: empty -> None; All/Persistent -> Universal; Tag (without All/Persistent) -> Domain;
        // swarm-only -> Swarm; single role (+ optional swarm) -> Roles; multiple roles -> Universal.
        assert_eq!(Category::of(&[]), None);
        assert_eq!(
            Category::of(&[Scope::of("all"), Scope::of("security")]),
            Some(Category::Universal)
        );
        assert_eq!(
            Category::of(&[Scope::of("security"), Scope::of("role:main")]),
            Some(Category::Domain)
        );
        assert_eq!(
            Category::of(&[Scope::of("swarm"), Scope::of("swarm-role:coder")]),
            Some(Category::Swarm)
        );
        assert_eq!(
            Category::of(&[Scope::of("role:reviewer"), Scope::of("swarm-member")]),
            Some(Category::Roles)
        );
        assert_eq!(
            Category::of(&[Scope::of("role:main"), Scope::of("role:reviewer")]),
            Some(Category::Universal)
        );

        // Reason::of precedence: `all` -> first matching tag in skill order -> case-insensitive `agent:NAME`.
        let tags = vec!["web".to_owned(), "rust".to_owned()];
        assert_eq!(
            Reason::of(&["rust".into(), "all".into()], "Worker", &tags),
            Some(Reason::All)
        );
        assert_eq!(
            Reason::of(&["rust".into(), "web".into()], "Worker", &tags),
            Some(Reason::Tag("rust".into()))
        );
        assert_eq!(
            Reason::of(&["agent:worker".into()], "Worker", &tags),
            Some(Reason::Direct)
        );
        assert_eq!(Reason::of(&["other".into()], "Worker", &tags), None);

        // Loadout::decode fills empty store skill path with skill name so skills stay distinguishable.
        let decoded = Loadout::decode(
            br#"{"skills":[{"name":"lint","path":""},{"name":"fmt","path":"/store/fmt"}]}"#,
        )
        .unwrap();
        assert_eq!(decoded.skills[0].path, "lint");
    }

    #[test]
    fn amendment_text_rejects_invalid_name_before_io() {
        let (_directory, connection, listener) = crate::transport::tests::served_connection();
        let too_long = "a".repeat(AMENDMENT_NAME + 1);
        for bad in ["../secret", "", &too_long] {
            assert_eq!(
                amendment_text(&connection, bad, &|| true),
                Err(AMENDMENT_UNREAD)
            );
        }
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn amendment_text_reads_named_amendment_from_api() {
        let body =
            r#"{"name":"claude-relayed","runtime":"claude","text":"Follow relay guidance."}"#;
        let (_directory, connection, server) = served(vec![format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )]);
        assert_eq!(
            amendment_text(&connection, "claude-relayed", &|| true),
            Ok("Follow relay guidance.".into())
        );
        let requests = server.join().unwrap();
        assert!(requests[0].starts_with("GET /api/amendments/claude-relayed HTTP/1.1\r\n"));
    }

    #[test]
    fn amendment_text_rejects_mismatched_response_name() {
        let body = r#"{"name":"other-amendment","runtime":"claude","text":"Wrong body."}"#;
        let (_directory, connection, server) = served(vec![format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )]);
        assert_eq!(
            amendment_text(&connection, "claude-relayed", &|| true),
            Err(AMENDMENT_UNREAD)
        );
        server.join().unwrap();
    }
}
