//! Team-wide libraries: every skill and every policy an agent can receive,
//! and what each tag brings. Nothing here names an agent in its results; it
//! says how a thing is delivered and how many agents that reaches.
//!
//! Backbone serves skills and briefs per agent, so a library is gathered
//! from up to [`PREVIEW_LIMIT`] agents' reads within [`BUDGET`] and merged by
//! file path. A refresh where every such read fails is an error, so the view
//! keeps its last data and says it is stale.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use serde::Deserialize;

use super::{Api, Instructions, Member, Skill, Skills, Source, document, instructions, items};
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

/// The layers a brief is built from, gathered from the agents' briefs: base,
/// the global policies in order, each tag's policies, and swarm briefs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PolicyLibrary {
    /// Configured agents from the same library observation, for discussion recipients.
    pub members: Vec<String>,
    /// The base brief.
    pub base: Vec<Source>,
    /// Global policies, in the order every agent receives them.
    pub global: Vec<Source>,
    /// Each tag's policies in order, tags alphabetically.
    pub tags: Vec<(String, Vec<Source>)>,
    /// Swarm briefs, for agents in a swarm.
    pub swarm: Vec<Source>,
    /// How many agents carry each tag.
    pub carriers: BTreeMap<String, usize>,
    /// How many agents' briefs were read.
    pub read: usize,
    /// How many agents there are.
    pub agents: usize,
}

impl PolicyLibrary {
    /// Shared policy bodies are read only from the stable catalog identity's
    /// immutable snapshot. Instruction previews contribute grouping, not bodies
    /// or later path-based discussion authority. Base/swarm text stays read-only.
    pub(super) fn bind_shared(
        &mut self,
        connection: &crate::profiles::Connection,
        live: &dyn Fn() -> bool,
    ) -> Result<(), super::content::Error> {
        use crate::library_snapshots::{self, Kind};
        if self.global.is_empty() && self.tags.iter().all(|(_, sources)| sources.is_empty()) {
            return Ok(());
        }
        let catalog =
            library_snapshots::list(connection, Kind::Policy, live).map_err(
                |error| match error {
                    library_snapshots::Error::Connection(error) => {
                        super::content::Error::Connection(error)
                    }
                    library_snapshots::Error::Cancelled => super::content::Error::Cancelled,
                    _ => super::content::Error::Content(super::UNREADABLE),
                },
            )?;
        let mut index = BTreeMap::new();
        for entry in catalog {
            if index
                .insert(
                    (entry.name, entry.path),
                    entry.artifact.map(|artifact| artifact.id().to_owned()),
                )
                .is_some()
            {
                return Err(super::content::Error::Content(super::UNREADABLE));
            }
        }
        for source in self
            .global
            .iter_mut()
            .chain(self.tags.iter_mut().flat_map(|(_, sources)| sources))
        {
            source.artifact_id = index
                .get(&(source.name.to_string(), source.path.to_string()))
                .cloned()
                .flatten();
            // A later preview of a reused path must not become this artifact's body.
            source.text = None;
        }
        Ok(())
    }
    pub(super) fn read(api: &Api<'_>, agents: &[Member]) -> Result<Self, &'static str> {
        let mut briefs = Vec::new();
        let mut failure = None;
        for agent in sampled(api, agents) {
            match instructions(api, &agent.name) {
                Ok(brief) => {
                    // Check the cumulative budget before retaining this brief
                    // or starting another request in the sampling loop.
                    if !super::bounded_groups(
                        briefs
                            .iter()
                            .chain(std::iter::once(&brief))
                            .flat_map(|brief| &brief.sources)
                            .map(|source| {
                                (
                                    source.scope.split(", ").count(),
                                    source.name.len()
                                        + source.path.len()
                                        + source.scope.len()
                                        + source.text.as_ref().map_or(0, |text| text.len()),
                                )
                            }),
                    ) {
                        return Err(super::POLICY_LIMIT);
                    }
                    briefs.push(brief);
                }
                Err(error @ super::POLICY_LIMIT) => return Err(error),
                // One agent's brief failing, or an agent removed since the
                // roster was read, leaves the rest of the library.
                Err(error) => failure = Some(error),
            }
        }
        if let Some(error) = failure.filter(|_| briefs.is_empty()) {
            return Err(error);
        }
        let library = Self::gather(&briefs, agents);
        // Merging scopes across agents can enlarge each displayed copy too.
        let layers = library
            .base
            .iter()
            .chain(&library.global)
            .chain(library.tags.iter().flat_map(|(_, sources)| sources))
            .chain(&library.swarm);
        if !super::bounded_groups(layers.map(|source| {
            (
                1,
                source.name.len()
                    + source.path.len()
                    + source.scope.len()
                    + source.text.as_ref().map_or(0, |text| text.len()),
            )
        })) {
            return Err(super::UNREADABLE);
        }
        Ok(library)
    }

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
        let mut tags: BTreeMap<String, Vec<Source>> = BTreeMap::new();
        // The longest global sequence first, so its order wins.
        let mut ordered: Vec<&Instructions> = briefs.iter().collect();
        ordered.sort_by_key(|brief| std::cmp::Reverse(global_count(brief)));
        for brief in ordered {
            for source in &brief.sources {
                let parts: Vec<&str> = source.scope.split(", ").collect();
                if parts.contains(&"base") {
                    add(&mut library.base, source);
                } else if parts.contains(&"swarm") {
                    add(&mut library.swarm, source);
                } else if parts.contains(&"global") {
                    add(&mut library.global, source);
                } else {
                    for tag in parts.iter().filter_map(|part| part.strip_prefix("tag:")) {
                        add(tags.entry(tag.to_owned()).or_default(), source);
                    }
                }
            }
        }
        library.tags = tags.into_iter().collect();
        // A file can reach agents in several ways; every copy says all of them.
        let mut scopes: BTreeMap<std::sync::Arc<str>, (Vec<String>, BTreeSet<String>, bool)> =
            BTreeMap::new();
        for source in briefs.iter().flat_map(|brief| &brief.sources) {
            let (parts, seen, applied) = scopes.entry(source.path.clone()).or_default();
            for part in source.scope.split(", ") {
                if seen.insert(part.to_owned()) {
                    parts.push(part.to_owned());
                }
            }
            *applied |= source.applied;
        }
        let scopes: BTreeMap<_, (std::sync::Arc<str>, bool)> = scopes
            .into_iter()
            .map(|(path, (parts, _, applied))| (path, (parts.join(", ").into(), applied)))
            .collect();
        let layers = library
            .base
            .iter_mut()
            .chain(&mut library.global)
            .chain(library.tags.iter_mut().flat_map(|(_, sources)| sources))
            .chain(&mut library.swarm);
        for source in layers {
            if let Some((parts, applied)) = scopes.get(&source.path) {
                source.scope = parts.clone();
                source.applied = *applied;
            }
        }
        library
    }

    /// Every policy once, in layer order: base, global, tags, swarm.
    pub fn all(&self) -> Vec<&Source> {
        let mut all: Vec<&Source> = Vec::new();
        let layers = self
            .base
            .iter()
            .chain(&self.global)
            .chain(self.tags.iter().flat_map(|(_, sources)| sources))
            .chain(&self.swarm);
        for source in layers {
            if !all.iter().any(|known| known.path == source.path) {
                all.push(source);
            }
        }
        all
    }
}

fn global_count(brief: &Instructions) -> usize {
    brief
        .sources
        .iter()
        .filter(|source| source.scope.split(", ").any(|part| part == "global"))
        .count()
}

fn add(sources: &mut Vec<Source>, source: &Source) {
    if !sources.iter().any(|known| known.path == source.path) {
        sources.push(source.clone());
    }
}

/// What each tag brings, from the agents, the store and the configured
/// policy assignments.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TagLibrary {
    /// The configured agents.
    pub agents: Vec<Member>,
    /// The shared store.
    pub store: Skills,
    /// Global policies, in order.
    pub global: Vec<String>,
    /// Each tag's policies, in order.
    pub tag_policy: BTreeMap<String, Vec<String>>,
}

/// A configuration setting's value. An absent setting is empty; one that is
/// present but does not decode is unreadable, so the view keeps its last data.
fn setting_value<T: serde::de::DeserializeOwned + Default>(
    raw: Option<&str>,
) -> Result<T, &'static str> {
    #[derive(Deserialize)]
    struct Setting<T> {
        value: T,
    }
    raw.map_or(Ok(T::default()), |raw| {
        serde_json::from_str::<Setting<T>>(raw)
            .map(|setting| setting.value)
            .map_err(|_| super::UNREADABLE)
    })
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
        // Configuration is flat: each dotted key holds its value and help.
        let config = api.get("/api/config")?;
        let config = document(&config)?;
        let setting = |key: &str| config.get(key).map(|raw| raw.get());
        let global = setting_value(setting("agents.shared_policy"))?;
        let tag_policy = setting_value(setting("agents.tag_policy"))?;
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
    fn policy_collection_stops_requests_when_the_total_row_budget_is_exceeded() {
        use std::io::{BufRead, BufReader, Write};
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        for counts in [[2049, 2049, 1], [1, 4097, 1]] {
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
                    let rows = std::iter::repeat_n("{}", counts[requests - 1])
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
            assert_eq!(result.unwrap_err(), super::super::POLICY_LIMIT);
            assert_eq!(requests, 2);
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

    fn source(name: &str, scope: &str) -> Source {
        Source {
            artifact_id: None,
            name: name.into(),
            path: format!("/t/{name}.md").into(),
            scope: scope.into(),
            applied: true,
            text: Some(format!("# {name}").into()),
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
    fn policy_layers_merge_briefs_in_order_without_naming_agents() {
        let coder = Instructions {
            name: "worker".into(),
            sources: vec![
                source("base", "base"),
                source("collaboration", "global"),
                source("continuity", "global"),
                source("minimal-change", "tag:coder"),
                source("review", "tag:coder"),
            ],
            ..Instructions::default()
        };
        let auditor = Instructions {
            name: "auditor".into(),
            sources: vec![source("review", "tag:security")],
            ..Instructions::default()
        };
        let member = Instructions {
            name: "helper".into(),
            sources: vec![
                source("base", "base"),
                source("collaboration", "global"),
                source("swarm", "swarm"),
            ],
            ..Instructions::default()
        };
        let agents = [
            agent("worker", &["coder", "security"]),
            agent("helper", &[]),
        ];
        let library = PolicyLibrary::gather(&[member, coder, auditor], &agents);
        let names = |sources: &[Source]| -> Vec<String> {
            sources
                .iter()
                .map(|source| source.name.to_string())
                .collect()
        };
        assert_eq!(names(&library.base), ["base"]);
        assert_eq!(names(&library.global), ["collaboration", "continuity"]);
        assert_eq!(names(&library.swarm), ["swarm"]);
        assert_eq!(library.tags.len(), 2);
        assert_eq!(library.tags[0].0, "coder");
        assert_eq!(names(&library.tags[0].1), ["minimal-change", "review"]);
        assert_eq!(names(&library.tags[1].1), ["review"]);
        // A file that arrives by two tags says both wherever it is listed.
        assert_eq!(
            library.tags[0].1[1].scope.as_ref(),
            "tag:coder, tag:security"
        );
        assert_eq!(
            library.tags[1].1[0].scope.as_ref(),
            "tag:coder, tag:security"
        );
        assert_eq!(library.carriers.get("coder"), Some(&1));
        assert_eq!(library.all().len(), 6);
    }

    #[test]
    fn policy_content_and_merged_scopes_are_shared_across_tag_groups() {
        let brief = Instructions {
            sources: vec![source("policy", "tag:one, tag:two")],
            ..Instructions::default()
        };
        let library = PolicyLibrary::gather(&[brief], &[]);
        let first = &library.tags[0].1[0];
        let second = &library.tags[1].1[0];
        assert!(std::sync::Arc::ptr_eq(
            first.text.as_ref().unwrap(),
            second.text.as_ref().unwrap()
        ));
        assert!(std::sync::Arc::ptr_eq(&first.scope, &second.scope));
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
    fn settings_decode_strictly_and_reads_stop_when_unwanted() {
        let tags: Result<BTreeMap<String, Vec<String>>, _> =
            setting_value(Some(r#"{"value":{"coder":["review"]},"help":"h"}"#));
        assert_eq!(tags.unwrap()["coder"], ["review"]);
        assert_eq!(setting_value::<Vec<String>>(None), Ok(Vec::new()));
        assert_eq!(
            setting_value::<BTreeMap<String, Vec<String>>>(Some(r#"{"value":{"coder":"review"}}"#)),
            Err(super::super::UNREADABLE)
        );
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
