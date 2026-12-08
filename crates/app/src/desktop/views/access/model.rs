//! What the Access pane shows, worked out from what Backbone served: agents
//! grouped by role and swarm, each row's words, the filters' counts, the
//! chain of agents above one, and the requests split by who they wait on.
//! Replies to changes are applied here as Backbone returned them.
use agent_interface_roster::{
    Machine,
    profiles::{
        access::{
            Access, Agent, AgentAccess, Grant, Mode, Overview, Placed, Reach, Request,
            RequestState, Role, Source,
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
    /// Every waiting request, the newest first.
    pub pending: Vec<Request>,
    /// Whether `pending` came from the latest read rather than cached rows
    /// kept after a failed read.
    pub pending_fresh: bool,
    /// Decided requests read so far, the newest first; none until read.
    pub decided: Option<Vec<Request>>,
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
            Self::Unsandboxed => agent.mode == Mode::Unsandboxed,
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

/// How many browser grants the agent holds.
pub(super) fn browsers(agent: &Agent) -> usize {
    agent
        .grants
        .iter()
        .filter(|grant| matches!(grant, Grant::Browser { .. }))
        .count()
}

/// How many secrets, variables and files, the agent holds.
pub(super) fn secrets(agent: &Agent) -> usize {
    agent
        .grants
        .iter()
        .filter(|grant| {
            matches!(
                grant,
                Grant::SecretVariable { .. } | Grant::SecretFile { .. }
            )
        })
        .count()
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

/// Count waiting requests per agent in one pass.
pub(super) fn asks_by_agent(pending: &[Request]) -> std::collections::HashMap<&str, usize> {
    let mut counts = std::collections::HashMap::with_capacity(pending.len());
    for request in pending {
        *counts.entry(request.agent.as_str()).or_insert(0) += 1;
    }
    counts
}

fn is_waiting_state(state: RequestState) -> bool {
    matches!(state, RequestState::Pending | RequestState::Unknown)
}

/// `agents` in the order the list shows them: those with a waiting request
/// first, then those `running`, then the rest, each part in the served
/// order; with how many come before the rest, which the list never hides.
pub(super) fn by_attention<'a>(
    agents: &[&'a Agent],
    pending: &[Request],
    running: impl Fn(&str) -> bool,
) -> (Vec<&'a Agent>, usize) {
    let asking: std::collections::HashSet<&str> = pending
        .iter()
        .filter(|r| is_waiting_state(r.state))
        .map(|r| r.agent.as_str())
        .collect();
    // Each rank is worked out once, so the sort sees one order.
    let mut ranked: Vec<(u8, &'a Agent)> = agents
        .iter()
        .map(|agent| {
            let rank = match (asking.contains(agent.name.as_str()), running(&agent.name)) {
                (true, _) => 0,
                (false, true) => 1,
                (false, false) => 2,
            };
            (rank, *agent)
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    let first = ranked.iter().filter(|(rank, _)| *rank < 2).count();
    (ranked.into_iter().map(|(_, agent)| agent).collect(), first)
}

/// The waiting requests `name` made for a browser, in the served order.
pub(super) fn browser_asks<'a>(pending: &'a [Request], name: &str) -> Vec<&'a Request> {
    pending
        .iter()
        .filter(|request| {
            request.agent == name
                && is_waiting_state(request.state)
                && matches!(request.grant, Grant::Browser { .. })
        })
        .collect()
}

/// Waiting requests split into those on the owner and those on an agent,
/// each in the served order.
pub(super) fn waiting(pending: &[Request]) -> (Vec<&Request>, Vec<&Request>) {
    pending
        .iter()
        .filter(|request| is_waiting_state(request.state))
        .partition(|request| request.waits_on.is_none())
}

/// Borrowed counterpart of [`waiting`] avoiding intermediate `Request` clones.
pub(super) fn waiting_refs<'a>(pending: &[&'a Request]) -> (Vec<&'a Request>, Vec<&'a Request>) {
    pending
        .iter()
        .copied()
        .filter(|request| is_waiting_state(request.state))
        .partition(|request| request.waits_on.is_none())
}

/// "N requests from M agents".
pub(super) fn from_agents(requests: &[&Request]) -> String {
    let mut agents: Vec<&str> = requests.iter().map(|r| r.agent.as_str()).collect();
    agents.sort_unstable();
    agents.dedup();
    let (n, m) = (requests.len(), agents.len());
    format!(
        "{n} request{} from {m} agent{}",
        if n == 1 { "" } else { "s" },
        if m == 1 { "" } else { "s" }
    )
}

pub(super) fn time(at: &str, now: &DateTime<FixedOffset>) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|at| at.with_timezone(&now.timezone()))
}

/// A wait, in its largest whole unit.
pub(super) fn age(at: &DateTime<FixedOffset>, now: &DateTime<FixedOffset>) -> String {
    let minutes = (*now - *at).num_minutes().max(0);
    let (n, unit) = match minutes {
        0..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// "The oldest has waited 8 days.", from the oldest waiting request; none
/// when nothing waits or no time can be read.
pub(super) fn oldest_wait(pending: &[Request], now: &DateTime<FixedOffset>) -> Option<String> {
    let oldest = pending
        .iter()
        .filter(|request| is_waiting_state(request.state))
        .filter_map(|request| time(&request.requested_at, now))
        .min()?;
    Some(format!("The oldest has waited {}.", age(&oldest, now)))
}

/// When a request was made: "asked 12 minutes ago" within a day, then
/// "asked 18 Nov, 8 days ago"; with `date_only`, "asked 25 Nov".
pub(super) fn asked(request: &Request, now: &DateTime<FixedOffset>, date_only: bool) -> String {
    let Some(at) = time(&request.requested_at, now) else {
        return "asked at a time not known".into();
    };
    let date = at.format("%-d %b");
    if date_only {
        return format!("asked {date}");
    }
    if *now - at < chrono::Duration::days(1) {
        format!("asked {} ago", age(&at, now))
    } else {
        format!("asked {date}, {} ago", age(&at, now))
    }
}

/// How a decided request ended and who decided it: "approved by you",
/// "refused by planner".
pub(super) fn decided_label(request: &Request) -> String {
    let state = match request.state {
        RequestState::Approved => "approved",
        RequestState::Refused => "refused",
        RequestState::Pending => "waiting",
        RequestState::Unknown => "state not known",
    };
    match (&request.decided_by, request.state) {
        (_, RequestState::Pending | RequestState::Unknown) => state.into(),
        (None, _) => format!("{state} by you"),
        (Some(by), _) => format!("{state} by {by}"),
    }
}

/// When a decided request was decided: "21 Nov 16:02".
pub(super) fn decided_at(request: &Request, now: &DateTime<FixedOffset>) -> Option<String> {
    let at = time(request.decided_at.as_deref()?, now)?;
    Some(at.format("%-d %b %H:%M").to_string())
}

/// What makes requests alike: their kind, access and machine, and for a
/// browser which one.
type Kind<'a> = (
    std::mem::Discriminant<Grant>,
    Option<Access>,
    Option<(Option<&'a str>, Option<&'a str>)>,
    Option<&'a str>,
);

/// The kind of thing a grant is, with the access it asks for, the machine it
/// is on and the browser it names, so one card holds an agent's requests of
/// one kind and one access on one machine.
fn kind(grant: &Grant) -> Kind<'_> {
    let (access, browser) = match grant {
        Grant::Repository { access, .. } | Grant::Folder { access, .. } => (Some(*access), None),
        Grant::Browser { browser, .. } => (None, browser.as_deref()),
        _ => (None, None),
    };
    (
        std::mem::discriminant(grant),
        access,
        machine(grant),
        browser,
    )
}

/// Whether a grant can be fully understood and sent back safely by this
/// version.
pub(super) fn grant_readable(grant: &Grant) -> bool {
    !matches!(
        grant,
        Grant::Unknown
            | Grant::Browser { browser: None, .. }
            | Grant::Folder {
                access: Access::Unknown,
                ..
            }
            | Grant::Repository {
                access: Access::Unknown,
                ..
            }
    )
}

/// Whether every grant in an agent's ceiling can be read and sent back safely.
pub(super) fn ceiling_readable(ceiling: &[Grant]) -> bool {
    ceiling.iter().all(grant_readable)
}

/// Whether a request's identity, grant, and state can be read and acted on
/// by this version.
pub(super) fn request_readable(request: &Request) -> bool {
    request.id > 0
        && !request.agent.trim().is_empty()
        && grant_readable(&request.grant)
        && request.state != RequestState::Unknown
}

/// Whether a request is still waiting and readable enough for this version
/// to act on or preselect.
pub(super) fn request_actionable(request: &Request) -> bool {
    request.state == RequestState::Pending && request_readable(request)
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

/// The machine a grant is on, by ID and by the name the reply gives it,
/// when either is named; none for a repository, which is on no machine.
pub(super) fn machine(grant: &Grant) -> Option<(Option<&str>, Option<&str>)> {
    match grant {
        Grant::Folder {
            machine,
            machine_name,
            ..
        }
        | Grant::SecretFile {
            machine,
            machine_name,
            ..
        }
        | Grant::SecretVariable {
            machine,
            machine_name,
            ..
        }
        | Grant::Browser {
            machine,
            machine_name,
            ..
        }
        | Grant::Docker {
            machine,
            machine_name,
        } => Some((machine.as_deref(), machine_name.as_deref())),
        Grant::Repository { .. } | Grant::Unknown => None,
    }
}

/// Waiting requests as the board draws them: one card for an agent's
/// requests of the same kind and access that wait on the same decider, in
/// the order the first of them is met.
pub(super) fn cards<'a>(requests: &[&'a Request]) -> Vec<Vec<&'a Request>> {
    type CardKey<'a> = (&'a str, Option<&'a str>, Kind<'a>);
    let mut cards: Vec<Vec<&'a Request>> = Vec::new();
    let mut index: std::collections::HashMap<CardKey<'a>, usize> =
        std::collections::HashMap::with_capacity(requests.len());
    for &request in requests {
        if !request_readable(request) {
            cards.push(vec![request]);
            continue;
        }
        let key: CardKey<'a> = (
            request.agent.as_str(),
            request.waits_on.as_deref(),
            kind(&request.grant),
        );
        if let Some(&at) = index.get(&key) {
            cards[at].push(request);
        } else {
            index.insert(key, cards.len());
            cards.push(vec![request]);
        }
    }
    cards
}

/// What a grant names: a repository, a path, a variable; none for the
/// browser, Docker or a kind this version does not know.
pub(super) fn thing(grant: &Grant) -> Option<String> {
    match grant {
        Grant::Repository { repo, .. } => Some(repo.clone()),
        Grant::Folder { path, .. } | Grant::SecretFile { path, .. } => Some(path.clone()),
        Grant::SecretVariable { name, .. } => Some(name.clone()),
        Grant::Browser { browser, .. } => browser.clone(),
        Grant::Docker { .. } | Grant::Unknown => None,
    }
}

/// What a card says the agent asks, and the thing it asks for when the card
/// holds one request: "asks to read" `example/app`, "asks to read 2
/// repositories", "asks to use" `browser`.
pub(super) fn phrase(card: &[&Request]) -> (String, Option<String>) {
    let Some(first) = card.first() else {
        return (String::new(), None);
    };
    let n = card.len();
    let plural = |one: &str, many: &str| {
        if n == 1 {
            one.to_owned()
        } else {
            format!("{n} {many}")
        }
    };
    let reads = |access: &Access| match access {
        Access::Read => "asks to read",
        Access::Write => "asks to write",
        Access::Unknown => "asks for access to",
    };
    let (verb, many) = match &first.grant {
        Grant::Repository { access, .. } => (reads(access), plural("", "repositories")),
        Grant::Folder { access, .. } => (reads(access), plural("", "folders")),
        Grant::SecretVariable { .. } => ("asks for the secret", plural("", "secrets")),
        Grant::SecretFile { .. } => ("asks for the secret file", plural("", "secret files")),
        Grant::Browser { browser, .. } => {
            let named = browser.clone().unwrap_or_else(|| "browser".into());
            return ("asks to use".into(), Some(named));
        }
        Grant::Docker { .. } => return ("asks to use".into(), Some("Docker".into())),
        Grant::Unknown => return ("asks for access this version cannot show".into(), None),
    };
    if n == 1 {
        (verb.into(), thing(&first.grant))
    } else {
        // "asks for the secret" reads "asks for 2 secrets" when there are more.
        let verb = verb
            .trim_end_matches(" the secret file")
            .trim_end_matches(" the secret");
        (format!("{verb} {many}"), None)
    }
}

/// Why approving a card changes nothing, when Backbone's records say so:
/// the agent's reach already covers what it asks for.
pub(super) fn not_needed(agent: &Agent, card: &[&Request]) -> Option<String> {
    if card.is_empty() {
        return None;
    }
    let mut asked = Vec::new();
    for request in card {
        let Grant::Repository { repo, access } = &request.grant else {
            return None;
        };
        if *access == Access::Unknown {
            return None;
        }
        asked.push((repo, *access));
    }
    let reaches = |repo: &str, access: Access| -> bool {
        if access == Access::Unknown {
            return false;
        }
        let items = match &agent.reach {
            Reach::Profile { .. } if access == Access::Read => return true,
            Reach::Profile { items } | Reach::Repositories { items } => items,
            Reach::Unknown => return false,
        };
        items.iter().any(|item| {
            if item.access == Access::Unknown {
                return false;
            }
            // Backbone compares repository names without case.
            item.repo.eq_ignore_ascii_case(repo)
                && (item.access == Access::Write || access == Access::Read)
        })
    };
    if !asked.iter().all(|(repo, access)| reaches(repo, *access)) {
        return None;
    }
    let name = &agent.name;
    Some(if asked.len() == 1 {
        format!("{name} already reaches this repository. Approving changes nothing.")
    } else {
        format!("{name} already reaches these repositories. Approving changes nothing.")
    })
}

/// One line of an agent's GITHUB section.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct GithubRow {
    pub repo: String,
    pub access: Access,
    pub source: Source,
    /// The repository grant on it, which its remove mark takes away.
    pub grant: Option<Grant>,
}

/// The agent's GITHUB lines: what it reaches, each with the repository grant
/// on it when it holds one, then the grants its reach leaves out, such as
/// profile-wide read reach. Backbone folds grants into reach and compares
/// names without case, so every grant appears once and can be taken away.
pub(super) fn github_rows(agent: &Agent) -> Vec<GithubRow> {
    let items = match &agent.reach {
        Reach::Profile { items } | Reach::Repositories { items } => &items[..],
        Reach::Unknown => &[],
    };
    let grants: Vec<(&String, Access)> = agent
        .grants
        .iter()
        .filter_map(|grant| match grant {
            Grant::Repository { repo, access } => Some((repo, *access)),
            _ => None,
        })
        .collect();
    let grant = |repo: &String, access: Access| Grant::Repository {
        repo: repo.clone(),
        access,
    };
    let mut rows: Vec<GithubRow> = items
        .iter()
        .map(|item| GithubRow {
            repo: item.repo.clone(),
            access: item.access,
            source: item.source,
            grant: grants
                .iter()
                .find(|(repo, _)| repo.eq_ignore_ascii_case(&item.repo))
                .map(|(repo, access)| grant(repo, *access)),
        })
        .collect();
    for (repo, access) in &grants {
        if !items
            .iter()
            .any(|item| item.repo.eq_ignore_ascii_case(repo))
        {
            rows.push(GithubRow {
                repo: (*repo).clone(),
                access: *access,
                source: Source::Grant,
                grant: Some(grant(repo, *access)),
            });
        }
    }
    rows
}

/// A card's key: its oldest request's ID. Requests come newest first, so a
/// newer request joining the card never changes it, and the card keeps its
/// open note and the keys' place.
pub(super) fn card_key(ids: &[i64]) -> i64 {
    ids.last().copied().unwrap_or_default()
}

/// The waiting cards the requests view draws for the requests `agent`
/// asked, or everyone's, in its order: those on the owner, then those on an
/// agent; each by its requests' IDs.
pub(super) fn card_order(pending: &[Request], agent: Option<&str>) -> Vec<Vec<i64>> {
    let listed: Vec<&Request> = pending
        .iter()
        .filter(|r| agent.is_none_or(|agent| r.agent == agent))
        .collect();
    let (on_you, on_agent) = waiting_refs(&listed);
    cards(&on_you)
        .into_iter()
        .chain(cards(&on_agent))
        .map(|card| card.iter().map(|r| r.id).collect())
        .collect()
}

impl Model {
    /// The agent named `name`.
    pub fn agent(&self, name: &str) -> Option<&Agent> {
        self.overview.agents.iter().find(|agent| agent.name == name)
    }

    /// Apply a change's reply: the agent's record as Backbone holds it now.
    /// False, changing nothing, when no listed agent has its name.
    pub fn apply_access(&mut self, reply: AgentAccess) -> bool {
        let Some(agent) = self
            .overview
            .agents
            .iter_mut()
            .find(|a| a.name == reply.name)
        else {
            return false;
        };
        agent.mode = reply.mode;
        agent.grants = reply.grants;
        agent.ceiling = reply.ceiling;
        agent.reach = reply.reach;
        true
    }

    /// Show a browser as Backbone returned it, in its place or after the
    /// others.
    pub fn apply_browser(&mut self, browser: Browser) {
        // A browser made for agents that asked for it is no longer wanted.
        self.browsers
            .wanted
            .retain(|wanted| wanted.browser != browser.id);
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

    /// Apply a decision's reply: the request leaves the waiting ones and,
    /// once decided requests are read, leads them.
    pub fn apply_decided(&mut self, reply: Request) {
        self.pending.retain(|request| request.id != reply.id);
        if reply.state == RequestState::Pending {
            self.pending.insert(0, reply);
            return;
        }
        if let Some(decided) = &mut self.decided {
            decided.retain(|request| request.id != reply.id);
            decided.insert(0, reply);
        }
    }
}
