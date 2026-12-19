//! What the Access pane shows, worked out from what Core served: agents
//! grouped by role and swarm, each row's words, the filters' counts and the
//! chain of agents above one. Replies to changes are applied here as
//! Core returned them.
use agent_interface_roster::{
    Machine,
    profiles::{
        access::{
            Access, Agent, AgentAccess, BulkResult, Capability, Grant, GrantEntry, GrantStatus,
            Mode, Overview, Placed, Reach, Refusal, RepositoryAccess, Role, ScopeKind, Source,
        },
        browsers::{Browser, Browsers, Request, Session, Site},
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
    /// The agents' site requests as last read, oldest first; none before
    /// the first read, or from a Core that keeps none.
    pub requests: Option<Vec<Request>>,
    /// The sites of each browser given site by site, by its ID, as last
    /// read, with the sites revision they were read at; a browser whose
    /// sites were never read has none.
    pub sites: std::collections::HashMap<String, ReadSites>,
    /// The shown agent's machine, by ID, and the secrets kept there by name.
    pub saved: (String, Vec<String>),
    /// Per-agent request start sequence of the newest read or mutation applied,
    /// keeping same-revision overview and detail replies strictly ordered per
    /// agent regardless of selection.
    applied_seq: std::collections::HashMap<String, u64>,
    /// Agents where a detail read reported `restart_context.revocation_pending`,
    /// pinned to their registration ID. Held across overviews that omit
    /// `restart_context` and failed detail reads until a fresh detail read
    /// explicitly confirms `revocation_pending == Some(false)` with no
    /// `RevocationPending` grant.
    pending_revocations: std::collections::HashMap<String, Option<String>>,
    /// Agents whose detail read returned a newer registration while overview
    /// still held an obsolete one; keeps that obsolete registration read-only
    /// until overview delivers a different registration.
    mismatched_registrations: std::collections::HashMap<String, String>,
}

/// A browser's sites as read, with the sites revision they were read at.
pub type ReadSites = (Option<u64>, Vec<Site>);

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

    pub fn matches(self, model: &Model, agent: &Agent) -> bool {
        match self {
            Self::All => true,
            Self::AboveOthers => matches!(agent.role, Some(Role::Orchestrator | Role::Coordinator)),
            Self::Browser => browsers(model, agent) > 0,
            // Set so, or running so until it restarts.
            Self::Unsandboxed => {
                agent.access.mode == Mode::Unsandboxed
                    || agent.access.live_mode == Some(Mode::Unsandboxed)
            }
        }
    }

    /// How many of the agents it keeps.
    pub fn count(self, model: &Model) -> usize {
        let agents = &model.overview.agents;
        agents
            .iter()
            .filter(|agent| self.matches(model, agent))
            .count()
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
/// agents, so no agent is hidden. Only agents whose name holds `query`,
/// ignoring case, are kept.
pub(super) fn matching<'a>(model: &'a Model, filter: Filter, query: &str) -> Groups<'a> {
    let overview = &model.overview;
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
        filter.matches(model, agent)
            && (query.is_empty() || agent.name.to_lowercase().contains(&query))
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

/// Keep safer prior grant statuses (`Unknown` or `RevocationPending`) from
/// being replaced by `ActiveInLaunch` when merging an incomplete or overview
/// record. Returns `true` if any grant conflicted.
fn preserve_safer_statuses(
    shown: &AgentAccess,
    record: &mut AgentAccess,
    check_revoke: bool,
) -> bool {
    let mut conflicted = false;
    for grant in &mut record.execution_access.grants {
        if grant.id.is_empty() || grant.status != GrantStatus::ActiveInLaunch {
            continue;
        }
        if let Some(prev) = shown
            .execution_access
            .grants
            .iter()
            .find(|g| g.id == grant.id)
            && (prev.status == GrantStatus::Unknown
                || (check_revoke && prev.status == GrantStatus::RevocationPending))
        {
            grant.status = prev.status;
            if grant.status_detail.is_none() {
                grant.status_detail = prev.status_detail.clone();
            }
            conflicted = true;
        }
    }
    conflicted
}

/// Put an authoritative detail or mutation `record` in place of `shown` unless
/// `shown` has a newer revision or a newer per-agent request sequence at the
/// same revision. Incomplete records still fail closed (read-only) without
/// letting an older reply replace newer `Unknown` or `RevocationPending`
/// statuses with `ActiveInLaunch`. Returns whether `record` was accepted.
fn merge(shown: &mut AgentAccess, mut record: AgentAccess, newer_or_equal: bool) -> bool {
    let stale =
        record.revision < shown.revision || (record.revision == shown.revision && !newer_or_equal);
    if !record.complete() {
        if stale {
            shown.mark_incomplete();
            return false;
        }
        record.revision = record.revision.max(shown.revision);
        preserve_safer_statuses(shown, &mut record, true);
        if record.consequences.is_empty() {
            record.consequences = std::mem::take(&mut shown.consequences);
            record.warning = record.warning.or_else(|| shown.warning.take());
        }
        *shown = record;
        return true;
    }
    if stale {
        return false;
    }
    if record.revision == shown.revision && record.consequences.is_empty() {
        record.consequences = std::mem::take(&mut shown.consequences);
        record.warning = record.warning.or_else(|| shown.warning.take());
    }
    *shown = record;
    true
}

/// Put an overview (`GET /api/agents`) `record` in place of `shown`.
/// Same-revision overviews older than the last applied request for this agent
/// are ignored. When a fresh same-revision overview reports `ActiveInLaunch`
/// for a grant currently `Unknown` or `RevocationPending`, keeps the safer
/// status and returns `true` so the caller verifies via a fresh detail read
/// rather than blindly overwriting or permanently locking `Unknown`.
fn merge_overview(
    shown: &mut AgentAccess,
    mut record: AgentAccess,
    newer_or_equal: bool,
) -> (bool, bool) {
    let stale =
        record.revision < shown.revision || (record.revision == shown.revision && !newer_or_equal);
    if !record.complete() {
        if stale {
            shown.mark_incomplete();
            return (false, false);
        }
        record.revision = record.revision.max(shown.revision);
        let conflicted = preserve_safer_statuses(shown, &mut record, true);
        *shown = record;
        return (true, conflicted);
    }
    if stale {
        return (false, false);
    }
    let mut needs_verify = false;
    if record.revision == shown.revision {
        let omitted_context = record.restart_context.is_none();
        needs_verify = preserve_safer_statuses(shown, &mut record, omitted_context);
        if record.consequences.is_empty() {
            record.consequences = std::mem::take(&mut shown.consequences);
            record.warning = record.warning.or_else(|| shown.warning.take());
        }
        if omitted_context {
            record.restart_context = shown.restart_context.take();
            if record.live_unsandboxed_skip_prompts.is_none() {
                record.live_unsandboxed_skip_prompts = shown.live_unsandboxed_skip_prompts;
            }
            if record.skip_prompts_pending_until_restart.is_none() {
                record.skip_prompts_pending_until_restart =
                    shown.skip_prompts_pending_until_restart;
            }
        }
    }
    *shown = record;
    (true, needs_verify)
}

/// Whether a refusal leaves unknown whether the change was made: Core
/// timed out after committing it, or failed inside.
pub(super) fn outcome_unknown(refusal: &Refusal) -> bool {
    matches!(refusal.code.as_str(), "outcome_unknown" | "internal")
}

/// The grants the agent holds.
pub(super) fn grants(agent: &Agent) -> &[GrantEntry] {
    &agent.access.execution_access.grants
}

/// How many browsers the agent may use: those given to it whole, and those
/// given site by site where it may use a site, as last read.
pub(super) fn browsers(model: &Model, agent: &Agent) -> usize {
    let whole = grants(agent)
        .iter()
        .filter(|entry| matches!(entry.grant, Grant::Browser { .. }))
        .count();
    let by_site = model
        .browsers
        .items
        .iter()
        .filter(|browser| site_hosts(model, agent, browser).is_some_and(|h| !h.is_empty()))
        .count();
    whole + by_site
}

/// Whether agents are given `browser` site by site, never whole: the
/// default browser, and a named one once it has sites.
pub(super) fn site_by_site(browser: &Browser) -> bool {
    browser.is_default || browser.sites_revision.is_some()
}

/// The sites of `browser` that `agent` may use, by host: those given to it
/// and those every agent on its machine may use, while it runs on that
/// machine, as Core lets only an agent there hold it. None for a browser
/// given whole, or whose sites have not been read.
pub(super) fn site_hosts<'a>(
    model: &'a Model,
    agent: &Agent,
    browser: &Browser,
) -> Option<Vec<&'a str>> {
    if !site_by_site(browser) {
        return None;
    }
    // Core lets only an agent placed on the browser's machine hold it; one
    // with no placement holds none.
    let on_machine = agent
        .machine
        .as_ref()
        .is_some_and(|machine| machine.id == browser.machine);
    // Sites read at another revision than the browser now reports are not
    // current: none until a read at its revision arrives.
    let (read, sites) = model.sites.get(&browser.id)?;
    if browser.sites_revision.is_some() && *read != browser.sites_revision {
        return None;
    }
    Some(
        sites
            .iter()
            .filter(|site| {
                on_machine
                    && (site.allow_all_agents || site.agents.iter().any(|name| name == &agent.name))
            })
            .map(|site| site.host.as_str())
            .collect(),
    )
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
/// machine, or that `saved` has kept on the agent's own, and `agent` does
/// not hold, each once and by name: each a grant that gives `agent` the same
/// secret.
pub(super) fn existing_secrets(
    agents: &[Agent],
    saved: &(String, Vec<String>),
    agent: &Agent,
) -> Vec<Grant> {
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
    if let Some(machine) = agent.machine.as_ref().filter(|m| m.id == saved.0) {
        for name in &saved.1 {
            let grant = Grant::SecretVariable {
                machine: Some(machine.id.clone()),
                machine_name: Some(machine.name.clone()),
                name: name.clone(),
            };
            if !held(&grant) && !found.iter().any(|g| same_secret(g, &grant)) {
                found.push(grant);
            }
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

/// The capability Core names by `key`.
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
    agent.access.writable() && entry.grant.readable() && !unsettled(entry)
}

/// Whether a grant's row is read-only for what it is now: its outcome is
/// not known or its revocation is still under way.
fn unsettled(entry: &GrantEntry) -> bool {
    unsettled_why(entry).is_some()
}

/// Why a change to the grant `entry` is held while its row is read-only:
/// this version can't tell its ID or status, or its revocation is still
/// under way.
pub(super) fn unsettled_why(entry: &GrantEntry) -> Option<&'static str> {
    if entry.id.is_empty() || entry.status == GrantStatus::Unknown {
        Some("This version can't change this.")
    } else if entry.status == GrantStatus::RevocationPending {
        Some("Waiting for its revocation to finish.")
    } else {
        None
    }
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

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// The machine label Core reported for `agent`: its trimmed non-empty
/// name, else its trimmed non-empty ID, else none.
pub(super) fn agent_machine_label(agent: &Agent) -> Option<String> {
    let machine = agent.machine.as_ref()?;
    non_empty(Some(&machine.name)).or_else(|| non_empty(Some(&machine.id)))
}

/// What a machine chip says from Core's fields: trimmed non-empty `name`;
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

/// The name Core reports for the machine `id`, from its agents or browsers.
pub(super) fn machine_name<'a>(model: &'a Model, id: &str) -> Option<&'a str> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    model
        .overview
        .agents
        .iter()
        .filter_map(|a| a.machine.as_ref())
        .find(|m| m.id.trim() == id && !m.name.trim().is_empty())
        .map(|m| m.name.trim())
        .or_else(|| {
            model
                .browsers
                .items
                .iter()
                .find(|b| {
                    b.machine.trim() == id
                        && b.machine_name
                            .as_deref()
                            .is_some_and(|n| !n.trim().is_empty())
                })
                .and_then(|b| b.machine_name.as_deref().map(str::trim))
        })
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
/// profile-wide read reach. Core folds grants into reach and compares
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
    /// Keep the sites just `read` for each browser given site by site,
    /// keeping the last ones where a read failed, and forget those of any
    /// other browser. Whether anything changed.
    pub fn read_sites(&mut self, read: Vec<(String, Option<ReadSites>)>) -> bool {
        let before = self.sites.len();
        let by_site: std::collections::HashSet<&str> = self
            .browsers
            .items
            .iter()
            .filter(|browser| site_by_site(browser))
            .map(|browser| browser.id.as_str())
            .collect();
        self.sites.retain(|id, _| by_site.contains(id.as_str()));
        let mut changed = self.sites.len() != before;
        for (id, sites) in read {
            if let Some(sites) = sites
                && by_site.contains(id.as_str())
                && self.sites.get(&id) != Some(&sites)
            {
                self.sites.insert(id, sites);
                changed = true;
            }
        }
        changed
    }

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
            if readonly {
                return Some("This version can't change this.");
            }
            return grants.iter().find_map(|entry| {
                matches!(&entry.grant, Grant::Repository { repo, .. } if repo.eq_ignore_ascii_case(value))
                    .then(|| unsettled_why(entry))
                    .flatten()
            });
        }
        let agent_id = agent
            .machine
            .as_ref()
            .map(|m| m.id.trim())
            .filter(|s| !s.is_empty());
        let mut has_matching_unknown = false;
        let mut has_unproven_different = false;
        let mut unsettled = None;
        for entry in grants {
            let Grant::Folder {
                path,
                machine,
                access,
                ..
            } = &entry.grant
            else {
                continue;
            };
            if path != value {
                continue;
            }
            let grant_id = machine.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let proven_different_machine =
                self.overview_fresh && matches!((grant_id, agent_id), (Some(g), Some(a)) if g != a);
            if *access != Access::Unknown {
                if !proven_different_machine {
                    unsettled = unsettled.or(unsettled_why(entry));
                }
                continue;
            }
            has_matching_unknown = true;
            if !proven_different_machine {
                has_unproven_different = true;
            }
        }
        if has_matching_unknown && !self.overview_fresh {
            Some("Waiting for a fresh read.")
        } else if has_unproven_different {
            Some("This version can't change this.")
        } else {
            unsettled
        }
    }

    /// The agent named `name`.
    pub fn agent(&self, name: &str) -> Option<&Agent> {
        self.overview.agents.iter().find(|agent| agent.name == name)
    }

    /// Whether `agent` has a context-only `revocation_pending` retained across
    /// overviews that omit `restart_context` or failed detail reads.
    pub fn has_pending_revocation(&self, agent: &Agent) -> bool {
        self.pending_revocations
            .get(&agent.name)
            .is_some_and(|reg| *reg == agent.registration_id)
    }

    /// Lock `name`'s obsolete registration read-only and drop its cached
    /// `restart_context` after a detail read reported a different registration,
    /// so subsequent overviews still carrying `obsolete_reg` cannot restore it
    /// as writable until overview delivers the new registration.
    pub fn mark_registration_mismatched(&mut self, name: &str, obsolete_reg: String, seq: u64) {
        if let Some(agent) = self.overview.agents.iter_mut().find(|a| a.name == name) {
            agent.access.restart_context = None;
            agent.access.mark_incomplete();
            let entry = self.applied_seq.entry(name.to_owned()).or_insert(0);
            *entry = (*entry).max(seq);
            self.mismatched_registrations
                .insert(name.to_owned(), obsolete_reg);
        }
    }

    /// Clear `agent`'s cached `restart_context` when invalidated by a stale,
    /// lost, or terminal restart result so it cannot be acted on until a fresh
    /// detail read succeeds. Preserves a known `revocation_pending` context
    /// until a real refresh confirms it cleared.
    pub fn clear_restart_context(&mut self, name: &str, seq: u64) {
        if let Some(agent) = self.overview.agents.iter_mut().find(|a| a.name == name) {
            if !agent
                .access
                .restart_context
                .as_deref()
                .is_some_and(|ctx| ctx.is_revocation_pending())
            {
                agent.access.restart_context = None;
            }
            let entry = self.applied_seq.entry(name.to_owned()).or_insert(0);
            *entry = (*entry).max(seq);
        }
    }

    /// Apply an agent's record as Core holds it now, unless the one
    /// shown is newer. False, changing nothing, when no listed agent has its
    /// name.
    #[cfg(test)]
    pub fn apply_access(&mut self, reply: AgentAccess) -> bool {
        let name = reply.name.clone();
        if self.agent(&name).is_none() {
            return false;
        }
        let current_seq = self.applied_seq.get(&name).copied().unwrap_or(0);
        let _ = self.apply_access_seq(reply, current_seq);
        true
    }

    /// Apply a detail/mutation `reply` started at `started_seq`. Returns `true`
    /// only if the reply was actually accepted (not missing, not held for a
    /// mismatched obsolete registration, and not discarded as an older
    /// revision or older same-revision request).
    pub fn apply_access_seq(&mut self, reply: AgentAccess, started_seq: u64) -> bool {
        let name = reply.name.clone();
        let Some(agent) = self.overview.agents.iter_mut().find(|a| a.name == name) else {
            return false;
        };
        if self
            .mismatched_registrations
            .get(&name)
            .is_some_and(|obsolete| agent.registration_id.as_deref() == Some(obsolete.as_str()))
        {
            agent.access.restart_context = None;
            agent.access.mark_incomplete();
            return false;
        }
        let prev_seq = self.applied_seq.get(&name).copied().unwrap_or(0);
        let newer_or_equal = started_seq >= prev_seq;
        if !merge(&mut agent.access, reply, newer_or_equal) {
            return false;
        }
        self.applied_seq
            .insert(name.clone(), prev_seq.max(started_seq));
        // Only sticky-track explicit context-level revocation_pending; grant-level
        // RevocationPending is checked directly so legacy Cores clear normally.
        // Only a complete, valid fresh detail for this revision/registration may
        // clear an existing pending hold.
        let complete = agent.access.complete();
        match agent.access.restart_context.as_deref() {
            Some(ctx) if ctx.is_revocation_pending() => {
                self.pending_revocations
                    .insert(name, agent.registration_id.clone());
            }
            Some(ctx)
                if complete
                    && ctx.is_valid_for(&agent.access, agent.registration_id.as_deref())
                    && ctx.revocation_pending == Some(false) =>
            {
                self.pending_revocations.remove(&name);
            }
            _ => {}
        }
        true
    }

    /// Apply `record`, a reply for the agent `target`. With no record, or
    /// one under another name, the reply could not be read, so the record
    /// shown for `target` stays shown and is no longer written. False when
    /// no listed agent has its name.
    #[cfg(test)]
    pub fn apply_for(&mut self, target: &str, record: Option<AgentAccess>) -> bool {
        let current_seq = self.applied_seq.get(target).copied().unwrap_or(0);
        self.apply_for_seq(target, record, current_seq)
    }

    /// Like [`Self::apply_for`], ordered by per-agent `started_seq`.
    pub fn apply_for_seq(
        &mut self,
        target: &str,
        record: Option<AgentAccess>,
        started_seq: u64,
    ) -> bool {
        match record {
            Some(record) if record.name == target => self.apply_access_seq(record, started_seq),
            _ => {
                let Some(agent) = self.overview.agents.iter_mut().find(|a| a.name == target) else {
                    return false;
                };
                agent.access.mark_incomplete();
                let entry = self.applied_seq.entry(target.to_owned()).or_insert(0);
                *entry = (*entry).max(started_seq);
                true
            }
        }
    }

    /// Apply each agent's record from a bulk edit's results. A row that
    /// was refused changed nothing; any other without a readable record of
    /// its own agent, or one whose outcome is not known, leaves that agent
    /// shown and no longer written.
    #[cfg(test)]
    pub fn apply_bulk(&mut self, results: &[BulkResult]) {
        for result in results {
            let unknown = result.error.as_ref().is_some_and(outcome_unknown);
            let refused = result.error.is_some() && !unknown;
            // An outcome not known outweighs any record it carries.
            let record = result.access.clone().filter(|_| !unknown);
            if record.is_some() || !refused {
                self.apply_for(&result.agent, record);
            }
        }
    }

    /// Like [`Self::apply_bulk`], ordered per agent by `started_seq`.
    pub fn apply_bulk_seq(&mut self, results: &[BulkResult], started_seq: u64) {
        for result in results {
            let unknown = result.error.as_ref().is_some_and(outcome_unknown);
            let refused = result.error.is_some() && !unknown;
            // An outcome not known outweighs any record it carries.
            let record = result.access.clone().filter(|_| !unknown);
            if record.is_some() || !refused {
                self.apply_for_seq(&result.agent, record, started_seq);
            }
        }
    }

    /// Take a read of the agents list, keeping each record shown that is
    /// newer than the list's. A name now registered anew takes the list's
    /// record whole, as its revisions start again.
    #[cfg(test)]
    pub fn read_overview(&mut self, overview: Overview) -> (bool, Vec<String>) {
        let current_seq = self.applied_seq.values().copied().max().unwrap_or(0);
        let (changed, anew, _) = self.read_overview_seq(overview, current_seq);
        (changed, anew)
    }

    /// Like [`Self::read_overview`], ordered per agent by `started_seq`.
    /// Returns `(changed, anew_or_removed, verify_agents)` where
    /// `verify_agents` names agents whose fresh overview reported
    /// `ActiveInLaunch` conflicting with a prior `Unknown` or
    /// `RevocationPending` status so the pane verifies via a fresh detail read.
    pub fn read_overview_seq(
        &mut self,
        mut overview: Overview,
        started_seq: u64,
    ) -> (bool, Vec<String>, Vec<String>) {
        let mut anew: Vec<String> = self
            .overview
            .agents
            .iter()
            .filter(|shown| !overview.agents.iter().any(|a| a.name == shown.name))
            .map(|shown| shown.name.clone())
            .collect();
        for name in &anew {
            self.applied_seq.remove(name);
            self.pending_revocations.remove(name);
            self.mismatched_registrations.remove(name);
        }
        let mut verify = Vec::new();
        for agent in &mut overview.agents {
            let Some(shown) = self.agent(&agent.name) else {
                self.applied_seq.insert(agent.name.clone(), started_seq);
                continue;
            };
            if shown.registration_id != agent.registration_id {
                anew.push(agent.name.clone());
                self.applied_seq.insert(agent.name.clone(), started_seq);
                self.pending_revocations.remove(&agent.name);
                self.mismatched_registrations.remove(&agent.name);
                continue;
            }
            // Overview still carrying an obsolete registration after a detail
            // mismatch must keep the record read-only with no restart_context.
            if self
                .mismatched_registrations
                .get(&agent.name)
                .is_some_and(|obsolete| agent.registration_id.as_deref() == Some(obsolete.as_str()))
            {
                agent.access = shown.access.clone();
                agent.access.restart_context = None;
                agent.access.mark_incomplete();
                continue;
            }
            let prev_seq = self.applied_seq.get(&agent.name).copied().unwrap_or(0);
            let newer_or_equal = started_seq >= prev_seq;
            let mut access = shown.access.clone();
            let (accepted, needs_verify) = merge_overview(
                &mut access,
                std::mem::take(&mut agent.access),
                newer_or_equal,
            );
            if accepted {
                self.applied_seq
                    .insert(agent.name.clone(), prev_seq.max(started_seq));
            }
            if needs_verify {
                verify.push(agent.name.clone());
            }
            agent.access = access;
        }
        let changed = self.overview != overview;
        self.overview = overview;
        (changed, anew, verify)
    }

    /// Show a browser as Core returned it, in its place or after the
    /// others.
    pub fn apply_browser(&mut self, browser: Browser) {
        let items = &mut self.browsers.items;
        match items.iter_mut().find(|b| b.id == browser.id) {
            Some(listed) => *listed = browser,
            None => items.push(browser),
        }
    }

    /// Leave out a browser that was deleted, with its sites: another made
    /// later may take its ID.
    pub fn remove_browser(&mut self, id: &str) {
        self.browsers.items.retain(|b| b.id != id);
        self.sites.remove(id);
    }

    /// Show who the agent `name` acts as on GitHub as Core returned it.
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

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_roster::{
        Swarm,
        profiles::access::{ExecutionAccess, Reached},
    };
    use serde_json::json;

    fn complete_access(name: &str, revision: u64, mode: Mode) -> AgentAccess {
        let mode_str = match mode {
            Mode::Sandboxed => "sandboxed",
            Mode::Unsandboxed => "unsandboxed",
            Mode::Unknown => "mystery",
        };
        let mut caps = serde_json::Map::new();
        for cap in Capability::ALL {
            caps.insert(cap.key().into(), json!(false));
        }
        serde_json::from_value(json!({
            "schema_version": 1,
            "name": name,
            "revision": revision,
            "mode": mode_str,
            "unsandboxed_skip_prompts": false,
            "execution_access": {
                "grants": [],
                "reach": { "kind": "repositories", "items": [] }
            },
            "target_scope": { "kind": "none", "agents": [] },
            "capabilities": caps
        }))
        .expect("complete access")
    }

    fn agent(name: &str, role: Option<Role>, superior: Option<&str>, mode: Mode) -> Agent {
        Agent {
            name: name.into(),
            registration_id: Some(format!("reg-{name}")),
            role,
            superior: superior.map(str::to_owned),
            access: complete_access(name, 1, mode),
            ..Agent::default()
        }
    }

    fn grant_entry(id: &str, grant: Grant, status: GrantStatus) -> GrantEntry {
        GrantEntry {
            id: id.into(),
            grant,
            status,
            ..GrantEntry::default()
        }
    }

    fn swarm(name: &str, initiator: &str, members: &[&str]) -> Swarm {
        Swarm {
            name: name.into(),
            initiator: initiator.into(),
            members: members.iter().map(|m| (*m).into()).collect(),
            integration: None,
        }
    }

    #[test]
    fn matching_groups_swarms_filters_and_walks_chains_without_looping() {
        let mut orch = agent("chief", Some(Role::Orchestrator), None, Mode::Sandboxed);
        orch.access.execution_access.grants.push(grant_entry(
            "g-browser",
            Grant::Browser {
                machine: None,
                machine_name: None,
                browser: "br-1".into(),
            },
            GrantStatus::ActiveInLaunch,
        ));
        let coord = agent(
            "coord",
            Some(Role::Coordinator),
            Some("chief"),
            Mode::Unsandboxed,
        );
        let reviewer = agent("rev", Some(Role::Reviewer), Some("coord"), Mode::Sandboxed);

        // Swarm tag overrides membership list; member without tag uses membership list;
        // swarm member in no known swarm falls back to main so no agent is hidden.
        let mut tagged = agent(
            "s-tag",
            Some(Role::SwarmCoordinator),
            Some("coord"),
            Mode::Sandboxed,
        );
        tagged.tags = vec!["swarm:alpha".into()];
        let listed = agent(
            "s-list",
            Some(Role::SwarmMember),
            Some("s-tag"),
            Mode::Sandboxed,
        );
        let orphan = agent(
            "s-orphan",
            Some(Role::SwarmMember),
            Some("unlisted-lead"),
            Mode::Sandboxed,
        );
        let roleless = agent("plain", None, None, Mode::Sandboxed);

        let model = Model {
            overview: Overview {
                agents: vec![orch, coord, reviewer, tagged, listed, orphan, roleless],
                swarms: vec![
                    swarm("alpha", "chief", &["s-list"]),
                    swarm("beta", "coord", &["s-tag"]),
                ],
            },
            ..Default::default()
        };
        let overview = &model.overview;

        let all = matching(&model, Filter::All, "");
        assert_eq!(all.orchestrators.len(), 1);
        assert_eq!(all.coordinators.len(), 1);
        assert_eq!(all.reviewers.len(), 1);
        assert_eq!(
            all.main.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            vec!["s-orphan", "plain"]
        );
        assert_eq!(all.swarms.len(), 1);
        assert_eq!(all.swarms[0].name, "alpha");
        assert_eq!(all.swarms[0].initiator.as_deref(), Some("chief"));
        assert_eq!(
            all.swarms[0]
                .members
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>(),
            vec!["s-tag", "s-list"]
        );
        assert_eq!(all.swarm_agents(), 2);

        // Filters and case-insensitive query.
        assert_eq!(Filter::AboveOthers.count(&model), 2);
        assert_eq!(Filter::Browser.count(&model), 1);
        assert_eq!(Filter::Unsandboxed.count(&model), 1);
        // One still running unsandboxed until it restarts counts too.
        let mut running = model.overview.agents[0].clone();
        assert!(!Filter::Unsandboxed.matches(&model, &running));
        running.access.live_mode = Some(Mode::Unsandboxed);
        assert!(Filter::Unsandboxed.matches(&model, &running));
        let filtered = matching(&model, Filter::AboveOthers, "  COOR ");
        assert!(filtered.orchestrators.is_empty());
        assert_eq!(filtered.coordinators.len(), 1);
        assert_eq!(filtered.coordinators[0].name, "coord");

        // Reporting chain walks through unlisted superiors and stops on cycles.
        assert_eq!(
            chain(&overview.agents, "s-list"),
            vec!["s-tag", "coord", "chief"]
        );
        assert_eq!(chain(&overview.agents, "s-orphan"), vec!["unlisted-lead"]);

        let cyclic = vec![
            agent("a", Some(Role::Main), Some("b"), Mode::Sandboxed),
            agent("b", Some(Role::Main), Some("a"), Mode::Sandboxed),
        ];
        assert_eq!(chain(&cyclic, "a"), vec!["b"]);

        // by_attention keeps running agents first in served order, followed by the rest.
        let refs: Vec<&Agent> = overview.agents.iter().collect();
        let (ordered, running) = by_attention(&refs, |name| matches!(name, "rev" | "plain"));
        assert_eq!(running, 2);
        assert_eq!(
            ordered.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            vec![
                "rev", "plain", "chief", "coord", "s-tag", "s-list", "s-orphan"
            ]
        );
    }

    #[test]
    fn model_merges_revisions_preserves_consequences_and_tracks_unknown_bulk_outcomes() {
        let mut initial = agent("alpha", Some(Role::Main), None, Mode::Sandboxed);
        initial.access.revision = 3;
        initial
            .access
            .consequences
            .insert("folders".into(), "Can grant folders.".into());
        initial.access.warning = Some("Restart pending.".into());
        let beta = agent("beta", Some(Role::Main), None, Mode::Sandboxed);
        let gamma = agent("gamma", Some(Role::Main), None, Mode::Sandboxed);

        let mut model = Model {
            overview: Overview {
                agents: vec![initial, beta, gamma],
                swarms: Vec::new(),
            },
            overview_fresh: true,
            ..Model::default()
        };

        // Older revision is ignored; same revision without consequences preserves shown sentences.
        let older = complete_access("alpha", 2, Mode::Unsandboxed);
        assert!(model.apply_access(older));
        assert_eq!(model.agent("alpha").unwrap().access.revision, 3);
        assert_eq!(model.agent("alpha").unwrap().access.mode, Mode::Sandboxed);

        // A fresh same-revision "unknown" status is never overwritten by a
        // prior known status, on either a direct read or an overview merge,
        // and leaves the grant read-only.
        let folder = |path: &str, status| {
            let grant = Grant::Folder {
                machine: Some("m2".into()),
                machine_name: None,
                path: path.into(),
                access: Access::Read,
                external_read_only: false,
            };
            grant_entry(path, grant, status)
        };
        let read = |revision, status| {
            let mut record = complete_access("gamma", revision, Mode::Sandboxed);
            record.execution_access.grants = vec![folder("/srv", status)];
            record
        };
        let entry = |model: &Model| {
            let agent = model.agent("gamma").unwrap();
            let entry = &grants(agent)[0];
            (entry.status, changeable(agent, entry))
        };
        assert!(model.apply_access(read(4, GrantStatus::PathMissing)));
        assert_eq!(entry(&model), (GrantStatus::PathMissing, true));
        assert!(model.apply_access(read(4, GrantStatus::Unknown)));
        assert_eq!(entry(&model), (GrantStatus::Unknown, false));

        assert!(model.apply_access(read(5, GrantStatus::PathMissing)));
        assert_eq!(entry(&model), (GrantStatus::PathMissing, true));
        let mut overview = model.overview.clone();
        overview
            .agents
            .iter_mut()
            .find(|agent| agent.name == "gamma")
            .unwrap()
            .access = read(5, GrantStatus::Unknown);
        let (changed, _) = model.read_overview(overview);
        assert!(changed);
        assert_eq!(entry(&model), (GrantStatus::Unknown, false));

        let same_rev = complete_access("alpha", 3, Mode::Unsandboxed);
        assert!(model.apply_access(same_rev));
        let alpha_now = &model.agent("alpha").unwrap().access;
        assert_eq!(alpha_now.mode, Mode::Unsandboxed);
        assert_eq!(
            alpha_now.consequences.get("folders").map(String::as_str),
            Some("Can grant folders.")
        );
        assert_eq!(alpha_now.warning.as_deref(), Some("Restart pending."));

        // apply_for with mismatched agent name or None marks record incomplete (read-only) without replacing it.
        assert!(!model.apply_for("missing", None));
        assert!(model.apply_for(
            "beta",
            Some(complete_access("wrong-name", 5, Mode::Unsandboxed))
        ));
        assert!(!model.agent("beta").unwrap().access.writable());

        // Bulk results: succeeded updates, plain refusal leaves untouched, outcome_unknown marks read-only.
        let refusal = |code: &str| Refusal {
            code: code.into(),
            message: "msg".into(),
            reason: None,
            capability: None,
            reasons: Vec::new(),
        };
        assert!(outcome_unknown(&refusal("outcome_unknown")));
        assert!(outcome_unknown(&refusal("internal")));
        assert!(!outcome_unknown(&refusal("outside_authority")));

        model.apply_bulk(&[
            BulkResult {
                agent: "alpha".into(),
                ok: true,
                access: Some(complete_access("alpha", 4, Mode::Sandboxed)),
                revocation: None,
                error: None,
            },
            BulkResult {
                agent: "gamma".into(),
                ok: false,
                access: None,
                revocation: None,
                error: Some(refusal("outside_authority")),
            },
        ]);
        assert_eq!(model.agent("alpha").unwrap().access.revision, 4);
        assert!(model.agent("gamma").unwrap().access.writable());

        model.apply_bulk(&[BulkResult {
            agent: "gamma".into(),
            ok: false,
            access: None,
            revocation: None,
            error: Some(refusal("outcome_unknown")),
        }]);
        assert!(!model.agent("gamma").unwrap().access.writable());

        // An outcome not known outweighs a record carried with it.
        model.apply_bulk(&[BulkResult {
            agent: "alpha".into(),
            ok: false,
            access: Some(complete_access("alpha", 9, Mode::Sandboxed)),
            revocation: None,
            error: Some(refusal("internal")),
        }]);
        assert_eq!(model.agent("alpha").unwrap().access.revision, 4);
        assert!(!model.agent("alpha").unwrap().access.writable());

        // read_overview keeps newer shown revisions for the same registration_id,
        // but resets and reports `anew` when registration_id changes, and
        // reports a name no longer listed (gamma), which may come back as
        // another registration.
        let mut stale_alpha = agent("alpha", Some(Role::Main), None, Mode::Unsandboxed);
        stale_alpha.access.revision = 1;
        let mut fresh_beta = agent("beta", Some(Role::Main), None, Mode::Sandboxed);
        fresh_beta.registration_id = Some("reg-beta-2".into());
        fresh_beta.access.revision = 1;

        let (changed, anew) = model.read_overview(Overview {
            agents: vec![stale_alpha, fresh_beta],
            swarms: Vec::new(),
        });
        assert!(changed);
        assert_eq!(anew, vec!["gamma", "beta"]);
        assert_eq!(model.agent("alpha").unwrap().access.revision, 4);
        assert!(model.agent("beta").unwrap().access.writable());

        // Model::held checks unknown repository reach/access and unknown folder machine freshness.
        let mut folder_agent = agent("delta", Some(Role::Main), None, Mode::Sandboxed);
        folder_agent.machine = Some(Machine {
            id: "m-local".into(),
            name: "Local".into(),
        });
        folder_agent
            .access
            .execution_access
            .grants
            .push(grant_entry(
                "g-unk",
                Grant::Folder {
                    machine: Some("m-remote".into()),
                    machine_name: Some("Remote".into()),
                    path: "/srv/data".into(),
                    access: Access::Unknown,
                    external_read_only: false,
                },
                GrantStatus::ActiveInLaunch,
            ));
        model.overview_fresh = false;
        assert_eq!(
            model.held(&folder_agent, false, "/srv/data"),
            Some("Waiting for a fresh read.")
        );
        model.overview_fresh = true;
        // Proven on a different machine -> allowed when overview is fresh.
        assert_eq!(model.held(&folder_agent, false, "/srv/data"), None);
        // Same machine unknown folder -> held even when fresh.
        folder_agent.machine = Some(Machine {
            id: "m-remote".into(),
            name: "Remote".into(),
        });
        assert_eq!(
            model.held(&folder_agent, false, "/srv/data"),
            Some("This version can't change this.")
        );
        // Unknown reach holds any repository edit.
        folder_agent.access.execution_access.reach = Reach::Unknown;
        assert_eq!(
            model.held(&folder_agent, true, "org/repo"),
            Some("This version can't change this.")
        );
        // A read-only row of a known level holds the change too, saying why;
        // a fresh read alone won't settle it.
        folder_agent
            .access
            .execution_access
            .grants
            .push(grant_entry(
                "g-pend",
                Grant::Folder {
                    machine: Some("m-remote".into()),
                    machine_name: None,
                    path: "/srv/old".into(),
                    access: Access::Read,
                    external_read_only: false,
                },
                GrantStatus::RevocationPending,
            ));
        assert_eq!(
            model.held(&folder_agent, false, "/srv/old"),
            Some("Waiting for its revocation to finish.")
        );
        let grants = &mut folder_agent.access.execution_access.grants;
        grants.last_mut().unwrap().status = GrantStatus::Unknown;
        assert_eq!(
            model.held(&folder_agent, false, "/srv/old"),
            Some("This version can't change this.")
        );
    }

    #[test]
    fn existing_secrets_deduplicates_peer_secrets_and_changeable_rejects_unwritable_records() {
        // existing_secrets excludes target's own secrets, unknown-machine secrets,
        // deduplicates across peers, and sorts by label.
        let mut target = agent("target", Some(Role::Main), None, Mode::Sandboxed);
        target.machine = Some(Machine {
            id: "m1".into(),
            name: "Box".into(),
        });
        let held_var = Grant::SecretVariable {
            machine: Some("m1".into()),
            machine_name: Some("Box".into()),
            name: "ALREADY_HELD".into(),
        };
        target.access.execution_access.grants.push(grant_entry(
            "g1",
            held_var.clone(),
            GrantStatus::ActiveInLaunch,
        ));

        let mut peer_a = agent("peer-a", Some(Role::Main), None, Mode::Sandboxed);
        peer_a.access.execution_access.grants = vec![
            grant_entry("pa1", held_var, GrantStatus::ActiveInLaunch),
            grant_entry(
                "pa2",
                Grant::SecretVariable {
                    machine: Some("m1".into()),
                    machine_name: None,
                    name: "ZETA_TOKEN".into(),
                },
                GrantStatus::Configured,
            ),
            grant_entry(
                "pa3",
                Grant::SecretVariable {
                    machine: Some("   ".into()),
                    machine_name: None,
                    name: "NO_MACHINE".into(),
                },
                GrantStatus::Configured,
            ),
            grant_entry(
                "pa4",
                Grant::SecretFile {
                    machine: Some("m2".into()),
                    machine_name: Some("Remote".into()),
                    path: "/etc/key.pem".into(),
                    external_read_only: true,
                },
                GrantStatus::ActiveInLaunch,
            ),
        ];
        let mut peer_b = agent("peer-b", Some(Role::Main), None, Mode::Sandboxed);
        peer_b.access.execution_access.grants.push(grant_entry(
            "pb1",
            Grant::SecretVariable {
                machine: Some("m1".into()),
                machine_name: Some("Box".into()),
                name: "ZETA_TOKEN".into(),
            },
            GrantStatus::ActiveInLaunch,
        ));

        // A secret kept on the agent's machine needs no other holder; those
        // held or offered already are not offered again, nor another
        // machine's.
        let kept = |machine: &str| {
            let names = ["ALREADY_HELD", "ZETA_TOKEN", "FIRST_KEY"].map(str::to_owned);
            (machine.to_owned(), names.to_vec())
        };
        let alone = |saved| existing_secrets(std::slice::from_ref(&target), &saved, &target);
        assert_eq!(
            alone(kept("m1"))
                .iter()
                .map(secret_label)
                .collect::<Vec<_>>(),
            ["FIRST_KEY", "ZETA_TOKEN"]
        );
        assert!(alone(kept("m2")).is_empty());

        let offered = existing_secrets(
            &[target.clone(), peer_a, peer_b],
            &Default::default(),
            &target,
        );
        assert_eq!(
            offered.iter().map(secret_label).collect::<Vec<_>>(),
            vec!["/etc/key.pem", "ZETA_TOKEN"]
        );
        // Offered as the other agent holds it: outside the workspace root.
        assert!(matches!(
            &offered[0],
            Grant::SecretFile {
                external_read_only: true,
                ..
            }
        ));

        // changeable rejects empty IDs, unreadable grants, pending statuses, and unwritable records.
        let ok_entry = grant_entry(
            "g-ok",
            Grant::Docker {
                machine: None,
                machine_name: None,
            },
            GrantStatus::ActiveInLaunch,
        );
        let pending_entry = grant_entry(
            "g-pend",
            ok_entry.grant.clone(),
            GrantStatus::RevocationPending,
        );
        let empty_id = grant_entry("", ok_entry.grant.clone(), GrantStatus::ActiveInLaunch);
        let unreadable = grant_entry("g-unk", Grant::Unknown, GrantStatus::ActiveInLaunch);
        assert!(changeable(&target, &ok_entry));
        assert!(!changeable(&target, &pending_entry));
        assert!(!changeable(&target, &empty_id));
        assert!(!changeable(&target, &unreadable));

        target.access.mark_incomplete();
        assert!(!changeable(&target, &ok_entry));
    }

    #[test]
    fn github_rows_and_machine_chips_summarize_reach_beyond_grants() {
        let mut target = agent("target", Some(Role::Main), None, Mode::Sandboxed);
        target.machine = Some(Machine {
            id: "m1".into(),
            name: "Box".into(),
        });

        // grant_machine_chip_label hides matching machine and shows differing machine.
        assert_eq!(grant_machine_chip_label(None, None, &target), None);
        assert_eq!(
            grant_machine_chip_label(Some("m1"), Some("Box"), &target),
            None
        );
        assert_eq!(
            grant_machine_chip_label(Some("m2"), Some("Remote"), &target).as_deref(),
            Some("Remote")
        );

        // github_rows matches grants case-insensitively, reports `beyond` reach from own repo and profile reach,
        // and appends grants omitted from reach items.
        target.access.execution_access = ExecutionAccess {
            grants: vec![
                grant_entry(
                    "gr1",
                    Grant::Repository {
                        repo: "Org/Alpha".into(),
                        access: RepositoryAccess::Read,
                    },
                    GrantStatus::ActiveInLaunch,
                ),
                grant_entry(
                    "gr2",
                    Grant::Repository {
                        repo: "org/beta".into(),
                        access: RepositoryAccess::Read,
                    },
                    GrantStatus::ActiveInLaunch,
                ),
            ],
            reach: Reach::Profile {
                items: vec![Reached {
                    repo: "org/alpha".into(),
                    access: RepositoryAccess::Write,
                    source: Source::OwnRepository,
                }],
            },
        };
        let rows = github_rows(&target);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].repo, "org/alpha");
        assert_eq!(
            rows[0].beyond,
            Some((RepositoryAccess::Write, "as its own repository"))
        );
        assert_eq!(rows[1].repo, "org/beta");
        assert_eq!(
            rows[1].beyond,
            Some((
                RepositoryAccess::ReadIssues,
                "through the profile-wide reach"
            ))
        );
    }

    #[test]
    fn the_folders_row_claims_no_confinement_or_enforcement_it_lacks() {
        use super::super::agents::{Fold, fold_summary};
        let folder = |path: &str, access| Grant::Folder {
            machine: None,
            machine_name: None,
            path: path.into(),
            access,
            external_read_only: false,
        };
        let summary = |agent: &Agent| {
            fold_summary(Fold::Folders, agent, &Model::default(), false)
                .unwrap()
                .0
        };
        let sandboxed = agent("boxed", None, None, Mode::Sandboxed);
        assert_eq!(summary(&sandboxed), "Only its own folder");
        // Waiting to become sandboxed, with what runs now not named.
        let mut waiting = sandboxed.clone();
        waiting.access.mode_pending_until_restart = Some(true);
        assert_eq!(summary(&waiting), "No folder grants");
        let mut loose = agent("loose", None, None, Mode::Unsandboxed);
        assert_eq!(summary(&loose), "No folder grants");
        loose.access.execution_access.grants = vec![
            grant_entry(
                "g1",
                folder("/srv/a", Access::Read),
                GrantStatus::RecordedOnly,
            ),
            grant_entry(
                "g2",
                folder("/srv/b", Access::Write),
                GrantStatus::ActiveInLaunch,
            ),
            grant_entry(
                "g3",
                folder("/srv/c", Access::Unknown),
                GrantStatus::RevocationPending,
            ),
            grant_entry(
                "g4",
                folder("/srv/d", Access::Write),
                GrantStatus::Configured,
            ),
        ];
        assert_eq!(
            summary(&loose),
            "/srv/a (read · recorded only), /srv/b (write), /srv/c (revocation pending), \
             /srv/d (write · next launch)"
        );
    }

    #[test]
    fn site_access_counts_as_using_the_browser() {
        let on = |name: &str, machine: &str| Agent {
            machine: Some(Machine {
                id: machine.into(),
                name: String::new(),
            }),
            ..agent(name, None, None, Mode::Sandboxed)
        };
        let browser: Browser = serde_json::from_value(json!({
            "id": "signed-in-browser", "name": "Signed-in browser",
            "machine": "laptop", "is_default": true
        }))
        .unwrap();
        let site = |host: &str, agents: &[&str], all: bool| Site {
            host: host.into(),
            agents: agents.iter().map(|a| a.to_string()).collect(),
            allow_all_agents: all,
        };
        let mut model = Model {
            overview: Overview {
                agents: vec![
                    on("web", "laptop"),
                    on("docs", "laptop"),
                    on("api", "server"),
                ],
                ..Overview::default()
            },
            browsers: Browsers {
                items: vec![browser.clone()],
                incomplete: false,
            },
            ..Model::default()
        };
        // Before its sites are read, nobody is counted on them.
        assert_eq!(Filter::Browser.count(&model), 0);
        assert!(model.read_sites(vec![(
            browser.id.clone(),
            Some((
                Some(1),
                vec![
                    site("mail.example.org", &["web"], false),
                    site("video.example.org", &[], true),
                ],
            )),
        )]));
        let hosts = |name: &str| site_hosts(&model, model.agent(name).unwrap(), &browser);
        assert_eq!(
            hosts("web").unwrap(),
            ["mail.example.org", "video.example.org"]
        );
        // Every agent on the browser's machine, not one on another.
        assert_eq!(hosts("docs").unwrap(), ["video.example.org"]);
        assert_eq!(hosts("api").unwrap(), Vec::<&str>::new());
        assert_eq!(Filter::Browser.count(&model), 2);
        // A failed read keeps the sites last read.
        assert!(!model.read_sites(vec![(browser.id.clone(), None)]));
        assert_eq!(Filter::Browser.count(&model), 2);
        // A browser deleted takes its sites along.
        model.remove_browser(&browser.id);
        assert!(model.sites.is_empty());
    }

    #[test]
    fn overview_never_replaces_unknown_grant_status_with_older_active_and_preserves_restart_context()
     {
        let mut model = Model::default();
        let mut worker = agent("worker", Some(Role::Main), None, Mode::Sandboxed);
        worker.access = serde_json::from_str(include_str!(
            "../../../../../roster/src/profiles/access/fixtures/agent-access-restart-context.json"
        ))
        .unwrap();
        worker.access.name = "worker".into();
        worker.registration_id = Some("019c0000000070008000000000000101".into());
        worker.access.execution_access.grants[0].status = GrantStatus::Unknown;

        let (_, _, verify) = model.read_overview_seq(
            Overview {
                agents: vec![worker.clone()],
                ..Overview::default()
            },
            1,
        );
        assert!(verify.is_empty());
        assert!(model.apply_access_seq(worker.access.clone(), 2));

        // 1. Older overview (seq=1) carrying ActiveInLaunch and omitting restart_context
        // must NOT overwrite newer detail Unknown (seq=2) or drop restart_context.
        let mut overview_active = worker.clone();
        overview_active.access.restart_context = None;
        overview_active.access.execution_access.grants[0].status = GrantStatus::ActiveInLaunch;
        let (_, _, verify) = model.read_overview_seq(
            Overview {
                agents: vec![overview_active.clone()],
                ..Overview::default()
            },
            1,
        );
        assert!(verify.is_empty());
        let kept = model.agent("worker").unwrap();
        assert_eq!(
            kept.access.execution_access.grants[0].status,
            GrantStatus::Unknown
        );
        assert!(kept.access.restart_context.is_some());

        // 2. Fresh overview (seq=3) conflicting with prior Unknown keeps Unknown AND asks
        // for fresh detail verification (never permanently locks Unknown).
        let (_, _, verify) = model.read_overview_seq(
            Overview {
                agents: vec![overview_active.clone()],
                ..Overview::default()
            },
            3,
        );
        assert_eq!(verify, vec!["worker".to_owned()]);
        assert_eq!(
            model
                .agent("worker")
                .unwrap()
                .access
                .execution_access
                .grants[0]
                .status,
            GrantStatus::Unknown
        );
        assert!(
            model
                .agent("worker")
                .unwrap()
                .access
                .restart_context
                .is_some()
        );

        // 3. Slow pre-overview detail Active (seq=2) arriving after newer overview Unknown (seq=3)
        // is discarded and cannot revive Active.
        let mut stale_detail_active = worker.access.clone();
        stale_detail_active.execution_access.grants[0].status = GrantStatus::ActiveInLaunch;
        assert!(!model.apply_access_seq(stale_detail_active, 2));
        assert_eq!(
            model
                .agent("worker")
                .unwrap()
                .access
                .execution_access
                .grants[0]
                .status,
            GrantStatus::Unknown
        );

        // 4. A delayed mutation or bulk reply (started at seq=3) arriving after a
        // stream-triggered detail read at the same revision (seq=4, Unknown) cannot
        // overwrite Unknown with older ActiveInLaunch.
        let mut stream_unknown = worker.access.clone();
        stream_unknown.revision = 10;
        stream_unknown.execution_access.grants[0].status = GrantStatus::Unknown;
        assert!(model.apply_access_seq(stream_unknown, 4));
        let mut delayed_mutation_active = worker.access.clone();
        delayed_mutation_active.revision = 10;
        delayed_mutation_active.execution_access.grants[0].status = GrantStatus::ActiveInLaunch;
        assert!(!model.apply_access_seq(delayed_mutation_active.clone(), 3));
        model.apply_bulk_seq(
            &[BulkResult {
                agent: "worker".into(),
                ok: true,
                access: Some(delayed_mutation_active),
                revocation: None,
                error: None,
            }],
            3,
        );
        assert_eq!(
            model
                .agent("worker")
                .unwrap()
                .access
                .execution_access
                .grants[0]
                .status,
            GrantStatus::Unknown
        );

        // 5. Pending revocation clears only when restart_context is valid for the
        // agent's current revision and registration (a stale nested access_revision
        // cannot clear it).
        let mut revoking = worker.access.clone();
        revoking.revision = 11;
        if let Some(ctx) = revoking.restart_context.as_deref_mut() {
            ctx.access_revision = Some(11);
            ctx.revocation_pending = Some(true);
        }
        assert!(model.apply_access_seq(revoking, 5));
        assert!(model.has_pending_revocation(model.agent("worker").unwrap()));

        let mut stale_nested = worker.access.clone();
        stale_nested.revision = 12;
        if let Some(ctx) = stale_nested.restart_context.as_deref_mut() {
            ctx.access_revision = Some(11);
            ctx.revocation_pending = Some(false);
        }
        assert!(model.apply_access_seq(stale_nested, 6));
        assert!(model.has_pending_revocation(model.agent("worker").unwrap()));

        let mut valid_clear = worker.access.clone();
        valid_clear.revision = 12;
        if let Some(ctx) = valid_clear.restart_context.as_deref_mut() {
            ctx.access_revision = Some(12);
            ctx.revocation_pending = Some(false);
        }
        assert!(model.apply_access_seq(valid_clear.clone(), 7));
        assert!(!model.has_pending_revocation(model.agent("worker").unwrap()));

        // 6. Once marked registration-mismatched, mutation and bulk replies for the
        // obsolete registration cannot unlock it as writable.
        model.mark_registration_mismatched("worker", "019c0000000070008000000000000101".into(), 8);
        assert!(!model.apply_access_seq(valid_clear.clone(), 9));
        model.apply_bulk_seq(
            &[BulkResult {
                agent: "worker".into(),
                ok: true,
                access: Some(valid_clear),
                revocation: None,
                error: None,
            }],
            10,
        );
        let locked = model.agent("worker").unwrap();
        assert!(!locked.access.writable());
        assert!(locked.access.restart_context.is_none());
    }
}
