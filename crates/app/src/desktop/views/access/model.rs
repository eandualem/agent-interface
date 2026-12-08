//! What the Access pane shows, worked out from what Backbone served: agents
//! grouped by role and swarm, each row's words, the filters' counts and the
//! chain of agents above one. Replies to changes are applied here as
//! Backbone returned them.
use agent_interface_roster::{
    Machine,
    profiles::{
        access::{
            Access, Agent, AgentAccess, BulkResult, Capability, Grant, GrantEntry, GrantStatus,
            Mode, Overview, Placed, Reach, Refusal, RepositoryAccess, Role, ScopeKind, Source,
        },
        browsers::{Browser, Browsers, Session},
        github_identity::AgentGitHub,
    },
};
use chrono::{DateTime, FixedOffset};

/// The served records the pane draws.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Model {
    pub overview: Overview,
    /// Whether `overview` came from the latest read rather than cached rows
    /// kept after a failed read.
    pub overview_fresh: bool,
    /// The named browsers, as last read or changed.
    pub browsers: Browsers,
    /// Whether they have been read once, so an empty list means none.
    pub browsers_read: bool,
    /// Each browser's newest session, by its ID, read while an agent's
    /// detail shows the browsers; a browser never used has none.
    pub newest: std::collections::HashMap<String, Session>,
}

/// The agent list's groups, in the board's order.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Groups<'a> {
    pub orchestrators: Vec<&'a Agent>,
    pub coordinators: Vec<&'a Agent>,
    pub main: Vec<&'a Agent>,
    pub reviewers: Vec<&'a Agent>,
    pub swarms: Vec<SwarmGroup<'a>>,
}

/// One swarm's row, collapsed to its members.
#[derive(Debug, PartialEq)]
pub(super) struct SwarmGroup<'a> {
    pub name: String,
    /// The agent that started it, when the swarms read says.
    pub initiator: Option<String>,
    pub members: Vec<&'a Agent>,
}

impl Groups<'_> {
    /// How many agents the swarms hold.
    pub fn swarm_agents(&self) -> usize {
        self.swarms.iter().map(|swarm| swarm.members.len()).sum()
    }
}

/// The list's filters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Filter {
    #[default]
    All,
    /// Orchestrators and coordinators.
    AboveOthers,
    /// Agents granted the browser.
    Browser,
    Unsandboxed,
}

impl Filter {
    pub const ALL: [Self; 4] = [
        Self::All,
        Self::AboveOthers,
        Self::Browser,
        Self::Unsandboxed,
    ];

    pub fn matches(self, agent: &Agent) -> bool {
        match self {
            Self::All => true,
            Self::AboveOthers => matches!(agent.role, Some(Role::Orchestrator | Role::Coordinator)),
            Self::Browser => browsers(agent) > 0,
            Self::Unsandboxed => agent.access.mode == Mode::Unsandboxed,
        }
    }

    /// How many of `agents` it keeps.
    pub fn count(self, agents: &[Agent]) -> usize {
        agents.iter().filter(|agent| self.matches(agent)).count()
    }
}

/// The swarm `agent` works in: its `swarm:` tag, or the first swarm listing it.
fn swarm_of<'a>(
    agent: &'a Agent,
    member_to_swarm: &std::collections::HashMap<&'a str, &'a str>,
) -> Option<&'a str> {
    agent
        .tags
        .iter()
        .find_map(|tag| tag.strip_prefix("swarm:"))
        .filter(|name| !name.is_empty())
        .or_else(|| member_to_swarm.get(agent.name.as_str()).copied())
}

/// Group the agents `filter` keeps, by role; reviewers get their own group,
/// and swarm agents are grouped by their swarm in the order each swarm is
/// first met. A swarm agent whose swarm is not known, a role-less agent, or an
/// agent with a role this version does not know is listed with the main
/// agents, so no agent is hidden.
pub(super) fn groups(overview: &Overview, filter: Filter) -> Groups<'_> {
    matching(overview, filter, "")
}

/// As [`groups`], keeping only agents whose name holds `query`, ignoring
/// case.
pub(super) fn matching<'a>(overview: &'a Overview, filter: Filter, query: &str) -> Groups<'a> {
    let query = query.trim().to_lowercase();
    let mut member_to_swarm: std::collections::HashMap<&'a str, &'a str> =
        std::collections::HashMap::new();
    let mut swarm_initiator: std::collections::HashMap<&'a str, &'a str> =
        std::collections::HashMap::with_capacity(overview.swarms.len());
    for swarm in &overview.swarms {
        swarm_initiator
            .entry(swarm.name.as_str())
            .or_insert(swarm.initiator.as_str());
        for member in &swarm.members {
            member_to_swarm
                .entry(member.as_str())
                .or_insert(swarm.name.as_str());
        }
    }
    let mut groups = Groups::default();
    let mut group_index: std::collections::HashMap<&'a str, usize> =
        std::collections::HashMap::with_capacity(overview.swarms.len());
    for agent in overview.agents.iter().filter(|agent| {
        filter.matches(agent) && (query.is_empty() || agent.name.to_lowercase().contains(&query))
    }) {
        match agent.role {
            Some(Role::Orchestrator) => groups.orchestrators.push(agent),
            Some(Role::Coordinator) => groups.coordinators.push(agent),
            Some(Role::Reviewer) => groups.reviewers.push(agent),
            Some(Role::SwarmCoordinator | Role::SwarmMember) => {
                match swarm_of(agent, &member_to_swarm) {
                    Some(name) => {
                        if let Some(&idx) = group_index.get(name) {
                            groups.swarms[idx].members.push(agent);
                        } else {
                            let idx = groups.swarms.len();
                            group_index.insert(name, idx);
                            groups.swarms.push(SwarmGroup {
                                name: name.to_owned(),
                                initiator: swarm_initiator.get(name).copied().map(str::to_owned),
                                members: vec![agent],
                            });
                        }
                    }
                    None => groups.main.push(agent),
                }
            }
            _ => groups.main.push(agent),
        }
    }
    groups
}

/// Who a row says the agent answers to.
pub(super) fn answers_to(agent: &Agent) -> String {
    match &agent.superior {
        None => "answers to you".into(),
        Some(superior) => format!("under {superior}"),
    }
}

/// How many repositories a row says the agent reaches.
pub(super) fn reach_label(reach: &Reach) -> String {
    let items = match reach {
        Reach::Profile { .. } => return "every repository".into(),
        Reach::Repositories { items } => items.len(),
        Reach::Unknown => return "repositories not known".into(),
    };
    match items {
        0 => "no repository".into(),
        1 => "1 repository".into(),
        n => format!("{n} repositories"),
    }
}

/// Put `record` in place of `shown` unless `shown` has a newer revision. The
/// list leaves out the sentences only an agent's own read carries, so a
/// record of the same revision without them keeps those shown.
fn merge(shown: &mut AgentAccess, mut record: AgentAccess) {
    // An incomplete record's revision may not be read, so it always shows,
    // read-only, until a good read replaces it; it keeps the revision seen,
    // so an older reply arriving late is still older.
    if !record.complete() {
        record.revision = record.revision.max(shown.revision);
    } else if record.revision < shown.revision {
        return;
    }
    if record.revision == shown.revision && record.consequences.is_empty() {
        record.consequences = std::mem::take(&mut shown.consequences);
        record.warning = record.warning.or_else(|| shown.warning.take());
    }
    *shown = record;
}

/// Whether a refusal leaves unknown whether the change was made: Backbone
/// timed out after committing it, or failed inside.
pub(super) fn outcome_unknown(refusal: &Refusal) -> bool {
    matches!(refusal.code.as_str(), "outcome_unknown" | "internal")
}

/// The grants the agent holds.
pub(super) fn grants(agent: &Agent) -> &[GrantEntry] {
    &agent.access.execution_access.grants
}

/// How many browser grants the agent holds.
pub(super) fn browsers(agent: &Agent) -> usize {
    grants(agent)
        .iter()
        .filter(|entry| matches!(entry.grant, Grant::Browser { .. }))
        .count()
}

/// How many secrets, variables and files, the agent holds.
pub(super) fn secrets(agent: &Agent) -> usize {
    grants(agent)
        .iter()
        .filter(|entry| {
            matches!(
                entry.grant,
                Grant::SecretVariable { .. } | Grant::SecretFile { .. }
            )
        })
        .count()
}

/// The secrets, variables and files, that other agents hold on a known
/// machine and `agent` does not, each once and by name: each a grant that
/// gives `agent` the same secret.
pub(super) fn existing_secrets(agents: &[Agent], agent: &Agent) -> Vec<Grant> {
    let held = |grant: &Grant| {
        grants(agent)
            .iter()
            .any(|entry| same_secret(&entry.grant, grant))
    };
    let mut found: Vec<Grant> = Vec::new();
    for entry in agents
        .iter()
        .filter(|other| other.name != agent.name)
        .flat_map(grants)
    {
        let known = match &entry.grant {
            Grant::SecretVariable { machine, .. } | Grant::SecretFile { machine, .. } => {
                non_empty(machine.as_deref()).is_some()
            }
            _ => false,
        };
        if known && !held(&entry.grant) && !found.iter().any(|g| same_secret(g, &entry.grant)) {
            found.push(entry.grant.clone());
        }
    }
    found.sort_by_key(|grant| secret_label(grant).to_owned());
    found
}

/// A secret grant's variable name or file path.
pub(super) fn secret_label(grant: &Grant) -> &str {
    match grant {
        Grant::SecretVariable { name, .. } => name,
        Grant::SecretFile { path, .. } => path,
        _ => "",
    }
}

/// Whether two grants give the same secret: of one kind, on one machine,
/// by one name or path.
fn same_secret(a: &Grant, b: &Grant) -> bool {
    match (a, b) {
        (
            Grant::SecretVariable {
                machine: m1,
                name: n1,
                ..
            },
            Grant::SecretVariable {
                machine: m2,
                name: n2,
                ..
            },
        )
        | (
            Grant::SecretFile {
                machine: m1,
                path: n1,
                ..
            },
            Grant::SecretFile {
                machine: m2,
                path: n2,
                ..
            },
        ) => m1 == m2 && n1 == n2,
        _ => false,
    }
}

/// What an agent's GitHub line says beside its choice: whom it acts as,
/// and whether that is the profile's default.
pub(super) fn acts_as_label(github: AgentGitHub) -> String {
    use agent_interface_roster::profiles::github_identity::{Mode as GitHubMode, Source as From};
    let whom = match github.mode {
        GitHubMode::Bot => "the profile's GitHub App",
        GitHubMode::Personal => "your account",
        GitHubMode::Unknown => "a way this version doesn't know",
    };
    match github.source {
        From::Default => format!("As {whom}, the profile's default."),
        From::Override | From::Unknown => format!("As {whom}."),
    }
}

/// The role's name as the pane writes it.
pub(super) fn role_label(role: Role) -> &'static str {
    match role {
        Role::Orchestrator => "Orchestrator",
        Role::Coordinator => "Coordinator",
        Role::Main => "Main agent",
        Role::Reviewer => "Reviewer",
        Role::SwarmCoordinator => "Swarm coordinator",
        Role::SwarmMember => "Swarm member",
        Role::Unknown => "Role not known",
    }
}

/// The capability Backbone names by `key`.
pub(super) fn capability(key: &str) -> Option<Capability> {
    Capability::ALL
        .into_iter()
        .find(|capability| capability.key() == key)
}

pub(super) fn capability_label(capability: Capability) -> &'static str {
    match capability {
        Capability::Folders => "Folders",
        Capability::Repos => "Repositories",
        Capability::Agents => "Agents",
        Capability::Revoke => "Revoke",
        Capability::ProfileSettings => "Profile settings",
        Capability::Secrets => "Secrets",
        Capability::NamedBrowsers => "Named browsers",
        Capability::Docker => "Docker",
        Capability::UnsandboxSubordinates => "Unsandbox agents",
        Capability::UnsandboxedPrompts => "Unsandboxed prompts",
        Capability::Machines => "Machines",
    }
}

pub(super) fn scope_label(kind: ScopeKind) -> &'static str {
    match kind {
        ScopeKind::None => "None",
        ScopeKind::Team => "Team",
        ScopeKind::Profile => "Profile",
        ScopeKind::Unknown => "Unknown",
    }
}

/// The agents a scope of `kind` reaches, in words.
pub(super) fn scope_note(kind: ScopeKind) -> &'static str {
    match kind {
        ScopeKind::None => "no other agent",
        ScopeKind::Team => "the agents of its team",
        ScopeKind::Profile => "every agent in the profile",
        ScopeKind::Unknown => "a scope this version doesn't know",
    }
}

/// A grant's status as its badge says it.
pub(super) fn status_label(status: GrantStatus) -> &'static str {
    match status {
        GrantStatus::ActiveInLaunch => "Active in launch",
        GrantStatus::Configured => "Configured (next launch)",
        GrantStatus::PathMissing => "Path missing",
        GrantStatus::RevocationPending => "Revocation pending",
        GrantStatus::RecordedOnly => "Recorded only (unsandboxed)",
        GrantStatus::Unknown => "Status unknown",
    }
}

/// Whether the grant `entry` of `agent` can be changed or taken away from
/// here: the record is one this version writes, the entry has an ID, and
/// its grant and status are known. One whose revocation is pending is
/// already on its way out.
pub(super) fn changeable(agent: &Agent, entry: &GrantEntry) -> bool {
    agent.access.writable()
        && !entry.id.is_empty()
        && grant_readable(&entry.grant)
        && !matches!(
            entry.status,
            GrantStatus::Unknown | GrantStatus::RevocationPending
        )
}

/// What differs between two records of one agent, in words.
pub(super) fn changed_parts(old: &AgentAccess, new: &AgentAccess) -> Vec<&'static str> {
    [
        (old.mode != new.mode, "its mode"),
        (
            old.unsandboxed_skip_prompts != new.unsandboxed_skip_prompts,
            "whether it skips prompts",
        ),
        (
            old.execution_access.grants != new.execution_access.grants,
            "its grants",
        ),
        (
            old.execution_access.reach != new.execution_access.reach,
            "its repositories",
        ),
        (old.target_scope != new.target_scope, "its scope"),
        (old.capabilities != new.capabilities, "its capabilities"),
    ]
    .into_iter()
    .filter_map(|(changed, part)| changed.then_some(part))
    .collect()
}

/// The agents above `name`, nearest first, up to the one directly under the
/// owner. It stops before an agent met twice, so a cycle in the records
/// ends, and at a superior that is not listed, which it still names.
pub(super) fn chain(agents: &[Agent], name: &str) -> Vec<String> {
    let mut chain: Vec<String> = Vec::new();
    let mut at = agents.iter().find(|agent| agent.name == name);
    while let Some(superior) = at.and_then(|agent| agent.superior.as_ref()) {
        if superior == name || chain.contains(superior) {
            break;
        }
        chain.push(superior.clone());
        at = agents.iter().find(|agent| &agent.name == superior);
    }
    chain
}

/// `agents` in the order the list shows them: those `running` first, then
/// the rest, each part in the served order; with how many run, which the
/// list never hides.
pub(super) fn by_attention<'a>(
    agents: &[&'a Agent],
    running: impl Fn(&str) -> bool,
) -> (Vec<&'a Agent>, usize) {
    let (mut first, rest): (Vec<&'a Agent>, Vec<&'a Agent>) =
        agents.iter().partition(|agent| running(&agent.name));
    let running = first.len();
    first.extend(rest);
    (first, running)
}

pub(super) fn time(at: &str, now: &DateTime<FixedOffset>) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|at| at.with_timezone(&now.timezone()))
}

/// Whether a grant can be fully understood and sent back safely by this
/// version.
pub(super) fn grant_readable(grant: &Grant) -> bool {
    !matches!(
        grant,
        Grant::Unknown
            | Grant::Folder {
                access: Access::Unknown,
                ..
            }
            | Grant::Repository {
                access: RepositoryAccess::Unknown,
                ..
            }
    )
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// The machine label Backbone reported for `agent`: its trimmed non-empty
/// name, else its trimmed non-empty ID, else none.
pub(super) fn agent_machine_label(agent: &Agent) -> Option<String> {
    let machine = agent.machine.as_ref()?;
    non_empty(Some(&machine.name)).or_else(|| non_empty(Some(&machine.id)))
}

/// What a machine chip says from Backbone's fields: trimmed non-empty `name`;
/// else if `id` is non-empty, `fallback`'s non-empty name when `fallback.id`
/// matches `id`, else `id`; else `fallback`'s non-empty name or ID.
pub(super) fn machine_label(
    id: Option<&str>,
    name: Option<&str>,
    fallback: Option<&Machine>,
) -> Option<String> {
    if let Some(name) = non_empty(name) {
        return Some(name);
    }
    if let Some(id) = non_empty(id) {
        if let Some(fallback) = fallback
            && fallback.id.trim() == id
            && let Some(fallback_name) = non_empty(Some(&fallback.name))
        {
            return Some(fallback_name);
        }
        return Some(id);
    }
    fallback.and_then(|m| non_empty(Some(&m.name)).or_else(|| non_empty(Some(&m.id))))
}

/// Whether a grant's reported machine differs from `agent_machine`, or the
/// agent has no machine reported while the grant names one.
pub(super) fn differs_from_agent_machine(
    grant_id: Option<&str>,
    grant_name: Option<&str>,
    agent_machine: Option<&Machine>,
) -> bool {
    if let Some(id) = non_empty(grant_id) {
        return agent_machine.is_none_or(|m| m.id.trim() != id);
    }
    if let Some(name) = non_empty(grant_name) {
        return agent_machine.is_none_or(|m| m.name.trim() != name);
    }
    false
}

/// The machine chip label to show for a grant beside `agent`'s section:
/// shown whenever the grant names a machine that differs from `agent.machine`,
/// or when its resolved label differs from `agent_machine_label(agent)` (for
/// instance, when the agent only reports an ID while the grant names it).
pub(super) fn grant_machine_chip_label(
    grant_id: Option<&str>,
    grant_name: Option<&str>,
    agent: &Agent,
) -> Option<String> {
    if non_empty(grant_id).is_none() && non_empty(grant_name).is_none() {
        return None;
    }
    let label = machine_label(grant_id, grant_name, agent.machine.as_ref())?;
    let differs = differs_from_agent_machine(grant_id, grant_name, agent.machine.as_ref())
        || agent_machine_label(agent).as_deref() != Some(label.as_str());
    differs.then_some(label)
}

/// One line of an agent's GITHUB section.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct GithubRow {
    pub repo: String,
    /// What the agent reaches on it, and through what.
    pub access: RepositoryAccess,
    pub source: Source,
    /// The repository grant on it, which its segments set and its remove
    /// mark takes away.
    pub grant: Option<GrantEntry>,
    /// With a grant, what the agent reaches beyond the grant's own level,
    /// and through what, in words.
    pub beyond: Option<(RepositoryAccess, &'static str)>,
}

/// Where a repository access ranks, lowest first; none when unknown.
fn rank(access: RepositoryAccess) -> Option<u8> {
    match access {
        RepositoryAccess::Read => Some(0),
        RepositoryAccess::ReadIssues => Some(1),
        RepositoryAccess::Write => Some(2),
        RepositoryAccess::Unknown => None,
    }
}

/// The highest of what the grant `granted` gives, what the reach item gives
/// through `source`, and, under profile-wide reach, reading and writing
/// issues, when it is above the grant's own level.
fn beyond(
    granted: RepositoryAccess,
    reached: Option<(RepositoryAccess, Source)>,
    profile: bool,
) -> Option<(RepositoryAccess, &'static str)> {
    let mut best = (granted, "");
    let through = [
        reached.and_then(|(access, source)| match source {
            Source::OwnRepository => Some((access, "as its own repository")),
            Source::Role => Some((access, "through its role")),
            Source::Grant | Source::Unknown => None,
        }),
        profile.then_some((
            RepositoryAccess::ReadIssues,
            "through the profile-wide reach",
        )),
    ];
    for (access, words) in through.into_iter().flatten() {
        if rank(access)? > rank(best.0)? {
            best = (access, words);
        }
    }
    (best.0 != granted).then_some(best)
}

/// The agent's GITHUB lines: what it reaches, each with the repository grant
/// on it when it holds one, then the grants its reach leaves out, such as
/// profile-wide read reach. Backbone folds grants into reach and compares
/// names without case, so every grant appears once and can be taken away.
pub(super) fn github_rows(agent: &Agent) -> Vec<GithubRow> {
    let reach = &agent.access.execution_access.reach;
    let items = match reach {
        Reach::Profile { items } | Reach::Repositories { items } => &items[..],
        Reach::Unknown => &[],
    };
    let profile = matches!(reach, Reach::Profile { .. });
    let grants: Vec<(&String, RepositoryAccess, &GrantEntry)> = grants(agent)
        .iter()
        .filter_map(|entry| match &entry.grant {
            Grant::Repository { repo, access } => Some((repo, *access, entry)),
            _ => None,
        })
        .collect();
    let mut rows: Vec<GithubRow> = items
        .iter()
        .map(|item| {
            let grant = grants
                .iter()
                .find(|(repo, _, _)| repo.eq_ignore_ascii_case(&item.repo));
            GithubRow {
                repo: item.repo.clone(),
                access: item.access,
                source: item.source,
                beyond: grant.and_then(|(_, granted, _)| {
                    beyond(*granted, Some((item.access, item.source)), profile)
                }),
                grant: grant.map(|(_, _, entry)| (*entry).clone()),
            }
        })
        .collect();
    for (repo, access, entry) in &grants {
        if !items
            .iter()
            .any(|item| item.repo.eq_ignore_ascii_case(repo))
        {
            rows.push(GithubRow {
                repo: (*repo).clone(),
                access: *access,
                source: Source::Grant,
                grant: Some((*entry).clone()),
                beyond: beyond(*access, None, profile),
            });
        }
    }
    rows
}

impl Model {
    /// Why adding or revoking the repository, or else the folder, `value`
    /// for `agent` is held: it holds one there already at a level this
    /// version can't read, so the change would act on what it can't show,
    /// or, for a repository, what it reaches is not known. None when it may
    /// be sent.
    pub fn held(&self, agent: &Agent, repository: bool, value: &str) -> Option<&'static str> {
        let grants = grants(agent);
        if repository && agent.access.execution_access.reach == Reach::Unknown {
            return Some("This version can't change this.");
        }
        if repository {
            let readonly = grants.iter().any(|entry| {
                matches!(
                    &entry.grant,
                    Grant::Repository {
                        repo,
                        access: RepositoryAccess::Unknown,
                    } if repo.eq_ignore_ascii_case(value)
                )
            }) || github_rows(agent).iter().any(|row| {
                row.repo.eq_ignore_ascii_case(value)
                    && (row.access == RepositoryAccess::Unknown || row.source == Source::Unknown)
            });
            return readonly.then_some("This version can't change this.");
        }
        let agent_id = agent
            .machine
            .as_ref()
            .map(|m| m.id.trim())
            .filter(|s| !s.is_empty());
        let mut has_matching_unknown = false;
        let mut has_unproven_different = false;
        for entry in grants {
            let Grant::Folder {
                path,
                machine,
                access: Access::Unknown,
                ..
            } = &entry.grant
            else {
                continue;
            };
            if path != value {
                continue;
            }
            has_matching_unknown = true;
            let grant_id = machine.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let proven_different_machine =
                self.overview_fresh && matches!((grant_id, agent_id), (Some(g), Some(a)) if g != a);
            if !proven_different_machine {
                has_unproven_different = true;
            }
        }
        if has_matching_unknown && !self.overview_fresh {
            Some("Waiting for a fresh read.")
        } else if has_unproven_different {
            Some("This version can't change this.")
        } else {
            None
        }
    }

    /// The agent named `name`.
    pub fn agent(&self, name: &str) -> Option<&Agent> {
        self.overview.agents.iter().find(|agent| agent.name == name)
    }

    /// Apply an agent's record as Backbone holds it now, unless the one
    /// shown is newer. False, changing nothing, when no listed agent has its
    /// name.
    pub fn apply_access(&mut self, reply: AgentAccess) -> bool {
        let Some(agent) = self
            .overview
            .agents
            .iter_mut()
            .find(|a| a.name == reply.name)
        else {
            return false;
        };
        merge(&mut agent.access, reply);
        true
    }

    /// Apply `record`, a reply for the agent `target`. With no record, or
    /// one under another name, the reply could not be read, so the record
    /// shown for `target` stays shown and is no longer written. False when
    /// no listed agent has its name.
    pub fn apply_for(&mut self, target: &str, record: Option<AgentAccess>) -> bool {
        match record {
            Some(record) if record.name == target => self.apply_access(record),
            _ => {
                let Some(agent) = self.overview.agents.iter_mut().find(|a| a.name == target) else {
                    return false;
                };
                agent.access.mark_incomplete();
                true
            }
        }
    }

    /// Apply each agent's record from a bulk edit's results. A row that
    /// was refused changed nothing; any other without a readable record of
    /// its own agent, or one whose outcome is not known, leaves that agent
    /// shown and no longer written.
    pub fn apply_bulk(&mut self, results: &[BulkResult]) {
        for result in results {
            let refused = result
                .error
                .as_ref()
                .is_some_and(|error| !outcome_unknown(error));
            if result.access.is_some() || !refused {
                self.apply_for(&result.agent, result.access.clone());
            }
        }
    }

    /// Take a read of the agents list, keeping each record shown that is
    /// newer than the list's. A name now registered anew takes the list's
    /// record whole, as its revisions start again. Says whether anything
    /// changed, and which names are registered anew.
    pub fn read_overview(&mut self, mut overview: Overview) -> (bool, Vec<String>) {
        let mut anew = Vec::new();
        for agent in &mut overview.agents {
            let Some(shown) = self.agent(&agent.name) else {
                continue;
            };
            if shown.registration_id != agent.registration_id {
                anew.push(agent.name.clone());
                continue;
            }
            let mut access = shown.access.clone();
            merge(&mut access, std::mem::take(&mut agent.access));
            agent.access = access;
        }
        let changed = self.overview != overview;
        self.overview = overview;
        (changed, anew)
    }

    /// Show a browser as Backbone returned it, in its place or after the
    /// others.
    pub fn apply_browser(&mut self, browser: Browser) {
        let items = &mut self.browsers.items;
        match items.iter_mut().find(|b| b.id == browser.id) {
            Some(listed) => *listed = browser,
            None => items.push(browser),
        }
    }

    /// Leave out a browser that was deleted.
    pub fn remove_browser(&mut self, id: &str) {
        self.browsers.items.retain(|b| b.id != id);
    }

    /// Show who the agent `name` acts as on GitHub as Backbone returned it.
    /// False when no listed agent has its name.
    pub fn apply_github(&mut self, name: &str, reply: AgentGitHub) -> bool {
        let Some(agent) = self.overview.agents.iter_mut().find(|a| a.name == name) else {
            return false;
        };
        agent.github = Some(reply);
        true
    }

    /// Apply a placement's reply. False when no listed agent has its name.
    pub fn apply_placed(&mut self, reply: Placed) -> bool {
        let Some(agent) = self
            .overview
            .agents
            .iter_mut()
            .find(|a| a.name == reply.name)
        else {
            return false;
        };
        agent.role = Some(reply.role);
        agent.superior = reply.superior;
        true
    }
}
