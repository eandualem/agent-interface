//! Row catalog, search scoring, grouping, folding, and selection logic for the new-pane chooser.

use std::{collections::HashSet, rc::Rc, time::Duration};

use agent_interface_core::{View, ViewKind};
use agent_interface_roster::{
    Swarm, sheets,
    views::{
        Data, Member, ReportContent, ReportPage, Team,
        decisions::{Link, LinkState, Target},
        epoch_seconds,
    },
};
use gpui::{HighlightStyle, SharedString, StyledText};

use super::super::{
    agent_groups::{self, MachineHeader},
    agent_status::AgentState,
    chooser_source::Origin,
    design::colors,
    peer_inbox::Selection,
    views::{Section, peer_rows},
};
use super::NewPane;

/// A group the prompt searches inside, named by the chip in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scope {
    /// The configuration and monitoring views.
    More,
    /// Choosing the agent for an agent view.
    Agent,
    /// The profile's documents, newest first.
    Documents,
    /// The profile's sheets, newest first.
    Sheets,
}

impl Scope {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::More => MORE,
            Self::Agent => "Agent",
            Self::Documents => "Documents",
            Self::Sheets => "Sheets",
        }
    }

    pub(super) fn placeholder(self) -> &'static str {
        match self {
            Self::More => "Filter these views by name",
            Self::Agent => "Filter agents by name",
            Self::Documents => "Filter documents by name or author",
            Self::Sheets => "Filter sheets by name or author",
        }
    }

    /// For a shelf of documents or sheets: the heading over its items, the
    /// word that finds them all, and the workspace view listing them in full.
    pub(super) fn shelf(self) -> Option<(&'static str, &'static str, Section)> {
        match self {
            Self::Documents => Some(("DOCUMENTS", "documents", Section::Documents)),
            Self::Sheets => Some(("SHEETS", "sheets", Section::Sheets)),
            Self::More | Self::Agent => None,
        }
    }
}

/// The row that opens a terminal, and the one holding the other views.
pub(super) const TERMINAL: &str = "Open terminal";
/// The terminal's name in the listing.
pub(super) const TERMINAL_NAME: &str = "terminal";
pub(super) const TERMINAL_DESCRIPTION: &str = "a shell in this tab's folder";
pub(super) const MORE: &str = "Configure & monitor";
pub(super) const MORE_DESCRIPTION: &str =
    "Policies, Skills, Tags, Access, Settings, Interactions, Activity, Usage, Team, Agent";

/// How many rows a group shows under a search of everything, and how many
/// agents that neither need you nor work the first screen lists.
pub(super) const GROUP_ROWS: usize = 5;
pub(super) const QUIET_AGENTS: usize = 3;
/// How many documents or sheets a search inside their shelf lists; the
/// last row opens the whole table.
pub(super) const SHELF_ROWS: usize = 50;
/// How often the documents and sheets are read again while the chooser shows.
pub(super) const SHELF_EVERY: Duration = Duration::from_secs(15);

/// A document or sheet, as the list finds and shows it.
#[derive(Debug, PartialEq)]
pub(super) struct Item {
    /// The shelf it is on: [`Scope::Documents`] or [`Scope::Sheets`].
    pub(super) shelf: Scope,
    /// The document's stable ID, or the sheet's.
    pub(super) id: String,
    pub(super) title: String,
    pub(super) author: String,
    /// When it was published or last changed, in epoch seconds.
    pub(super) at: Option<f64>,
    /// Its title and author in lower case, as the prompt is searched, made
    /// once per read rather than at every key.
    pub(super) title_lower: String,
    pub(super) author_lower: String,
}

impl Item {
    pub(super) fn new(
        shelf: Scope,
        id: String,
        title: String,
        author: String,
        at: Option<f64>,
    ) -> Self {
        Self {
            shelf,
            id,
            title_lower: title.to_lowercase(),
            author_lower: author.to_lowercase(),
            title,
            author,
            at,
        }
    }

    /// The link that opens it in its section.
    pub(super) fn link(&self) -> Link {
        let target = match self.shelf {
            Scope::Sheets => Target::Sheet {
                sheet_id: self.id.clone(),
            },
            _ => Target::Document {
                document_id: self.id.clone(),
            },
        };
        Link {
            target,
            title: self.title.clone(),
            state: LinkState::default(),
        }
    }
}

/// What a workspace view's row counts, once its list is read: `count` of
/// `one`, or `many`, with a plus when the read left some out.
pub(super) fn counted(count: usize, more: bool, (one, many): (&str, &str)) -> String {
    match (count, more) {
        (1, false) => format!("1 {one}"),
        (count, false) => format!("{count} {many}"),
        (count, true) => format!("{count}+ {many}"),
    }
}

/// The documents of a list read, newest first as read.
pub(super) fn document_items(page: ReportPage) -> Vec<Rc<Item>> {
    page.items
        .into_iter()
        .filter_map(|item| match item.content {
            ReportContent::Document(metadata) => {
                let (author, at) = (
                    metadata.author().to_owned(),
                    epoch_seconds(&metadata.created_at),
                );
                Some(Rc::new(Item::new(
                    Scope::Documents,
                    metadata.document_id,
                    metadata.title,
                    author,
                    at,
                )))
            }
            _ => None,
        })
        .collect()
}

/// The sheets of a shelf read, the one changed last first.
pub(super) fn sheet_items(records: Vec<sheets::Record>) -> Vec<Rc<Item>> {
    let mut items: Vec<Rc<Item>> = records
        .into_iter()
        .map(|record| {
            Rc::new(Item::new(
                Scope::Sheets,
                record.sheet_id.to_string(),
                record.title,
                record.agent_name.unwrap_or(record.author_name),
                epoch_seconds(&record.updated_at),
            ))
        })
        .collect();
    items.sort_by(|a, b| {
        let at = |item: &Item| item.at.unwrap_or(f64::MIN);
        at(b).total_cmp(&at(a))
    });
    items
}

/// The items of a shelf that answer the prompt: by title, else by author or
/// the shelf's name, best first and newest first among equals.
pub(super) fn found_items(items: &[Rc<Item>], query: &str) -> Vec<(u8, Row)> {
    let mut found: Vec<(u8, Row)> = items
        .iter()
        .filter_map(|item| {
            // The shelf's name is in lower case already.
            let (_, group, _) = item.shelf.shelf()?;
            Some((
                lowered_score(&item.title_lower, &[group, &item.author_lower], query)?,
                Row::Item(item.clone()),
            ))
        })
        .collect();
    found.sort_by_key(|(score, _)| *score);
    found
}

/// Inside a shelf: its items newest first, or those that answer, then,
/// with text, the row that searches everything for it, and last the row
/// that opens the whole table.
pub(super) fn shelf_rows(shelf: Scope, items: &[Rc<Item>], query: &str, reading: bool) -> Vec<Row> {
    let Some((heading, ..)) = shelf.shelf() else {
        return Vec::new();
    };
    let found = if query.is_empty() {
        items
            .iter()
            .map(|item| (0, Row::Item(item.clone())))
            .collect()
    } else {
        found_items(items, query)
    };
    let note = match (query.is_empty(), found.len()) {
        _ if reading && items.is_empty() => "looking…".to_owned(),
        (true, 0) => "none yet".to_owned(),
        (true, all) if all <= SHELF_ROWS => format!("{all} · newest first"),
        (true, all) => format!("{SHELF_ROWS} of {all} · newest first"),
        (false, found) if found <= SHELF_ROWS => format!("{found} of {}", items.len()),
        (false, found) => format!("{SHELF_ROWS} of {found}"),
    };
    let mut rows = vec![Row::Heading(heading, note)];
    rows.extend(found.into_iter().take(SHELF_ROWS).map(|(_, row)| row));
    if !query.is_empty() {
        rows.push(Row::Everything);
    }
    rows.push(Row::Whole(shelf));
    rows
}

/// Whether `c` parts the words of a label.
pub(super) fn parts_words(c: char) -> bool {
    c.is_whitespace() || matches!(c, ':' | '&' | '-' | '/' | '_' | '.')
}

/// How well a row answers the prompt's `query`, lower is better: its label
/// starts with it, a word of its label does, its label holds it, or
/// something `also` said of it does, as its group's name. `query` is in
/// lower case; none answers every row.
pub(super) fn score(label: &str, also: &[&str], query: &str) -> Option<u8> {
    label_score(&label.to_lowercase(), query).or_else(|| {
        also.iter()
            .any(|text| text.to_lowercase().contains(query))
            .then_some(3)
    })
}

/// [`score`] of a label and what is said of it, all in lower case already.
pub(super) fn lowered_score(label: &str, also: &[&str], query: &str) -> Option<u8> {
    label_score(label, query).or_else(|| also.iter().any(|text| text.contains(query)).then_some(3))
}

/// How well a label in lower case answers by itself, as [`score`] ranks it.
pub(super) fn label_score(label: &str, query: &str) -> Option<u8> {
    if label.starts_with(query) {
        Some(0)
    } else if label.split(parts_words).any(|word| word.starts_with(query)) {
        Some(1)
    } else if label.contains(query) {
        Some(2)
    } else {
        None
    }
}

/// Where [`score`] finds `query` in `label`, as a range of the label's
/// bytes: at its start, else at a word's start, else anywhere. None when
/// only something said of the label answers. `query` is in lower case.
pub(super) fn matched(label: &str, query: &str) -> Option<std::ops::Range<usize>> {
    if query.is_empty() {
        return None;
    }
    // Where the query read from `start` ends, case ignored: each letter
    // lowered in turn must go on with it, and the last end with it.
    let end = |start: usize| {
        let mut rest = query;
        for (offset, ch) in label[start..].char_indices() {
            for lower in ch.to_lowercase() {
                rest = rest.strip_prefix(lower)?;
            }
            if rest.is_empty() {
                return Some(start + offset + ch.len_utf8());
            }
        }
        None
    };
    let words = label
        .char_indices()
        .filter(|(at, _)| *at == 0 || label[..*at].chars().next_back().is_some_and(parts_words))
        .map(|(at, _)| at);
    words
        .chain(label.char_indices().map(|(at, _)| at))
        .find_map(|start| Some(start..end(start)?))
}

/// A row's label with the letters that answer the prompt in the accent.
pub(super) fn marked(label: impl Into<SharedString>, query: &str) -> StyledText {
    let label: SharedString = label.into();
    let found = matched(&label, query);
    let text = StyledText::new(label);
    match found {
        Some(range) => text.with_highlights([(
            range,
            HighlightStyle {
                color: Some(colors().accent_text.into()),
                ..HighlightStyle::default()
            },
        )]),
        None => text,
    }
}

/// The note of a group's heading when it shows fewer rows than it found.
pub(super) fn capped(found: usize) -> String {
    if found > GROUP_ROWS {
        format!("{GROUP_ROWS} of {found}")
    } else {
        String::new()
    }
}

/// The agents the first screen lists, from the tree in groups: every one
/// that needs you or works, in the tree's order, then [`QUIET_AGENTS`] of
/// the others: first those the tree lifts for what runs under them, then
/// those gone to last, as `recent` names them, the one gone to last first,
/// then the rest in the tree's order. A note counts them all.
pub(super) fn first_agents(groups: Vec<(u8, Vec<Row>)>, recent: &[String]) -> (Vec<Row>, String) {
    let (mut needs, mut working) = (0, 0);
    let mut shown = Vec::new();
    // The others, each by whether nothing under it lifts it, then by how
    // long ago it was gone to.
    let mut quiet: Vec<((bool, usize), Vec<Row>)> = Vec::new();
    for (_, rows) in groups {
        let agent = match rows.first() {
            Some(Row::Tree(row, ..)) => match row.as_ref() {
                agent_groups::Row::Agent {
                    name,
                    state,
                    counts,
                    ..
                } => Some((name.as_str(), *state, counts)),
                _ => None,
            },
            _ => None,
        };
        match agent {
            Some((_, state, _)) if state.needs_you() => needs += 1,
            Some((_, state, _)) if state.working() => working += 1,
            _ => {
                let lifted = agent.is_some_and(|(.., counts)| {
                    counts.members_need_you || counts.members_working || counts.reviews > 0
                });
                let ago = agent
                    .and_then(|(name, ..)| recent.iter().position(|gone| gone == name))
                    .unwrap_or(usize::MAX);
                quiet.push(((!lifted, ago), rows));
                continue;
            }
        }
        shown.extend(rows);
    }
    let others = quiet.len();
    quiet.sort_by_key(|(order, _)| *order);
    shown.extend(
        quiet
            .into_iter()
            .take(QUIET_AGENTS)
            .flat_map(|(_, rows)| rows),
    );
    let mut note = Vec::new();
    match needs {
        0 => {}
        1 => note.push("1 needs you".to_owned()),
        count => note.push(format!("{count} need you")),
    }
    if working > 0 {
        note.push(format!("{working} working"));
    }
    match others {
        0 => {}
        1 => note.push("1 other".to_owned()),
        count => note.push(format!("{count} others")),
    }
    if others > QUIET_AGENTS {
        note.push("type a name for the rest".to_owned());
    }
    (shown, note.join(" · "))
}

/// What a configuration or monitoring entry opens.
#[derive(Clone, Copy)]
pub(super) enum Opens {
    View(ViewKind),
    /// A section of the workspace pane that is not one of its tabs.
    Section(Section),
    /// Settings.
    Settings,
}

/// One entry of the configuration and monitoring list, in the design's order.
pub(super) struct ViewChoice {
    pub(super) glyph: &'static str,
    pub(super) label: &'static str,
    pub(super) description: &'static str,
    pub(super) opens: Opens,
    /// Listed under Monitoring rather than Configuration.
    pub(super) monitoring: bool,
}

impl ViewChoice {
    pub(super) fn group(&self) -> &'static str {
        if self.monitoring {
            "Monitoring"
        } else {
            "Configuration"
        }
    }

    /// Whether choosing it asks which agent first.
    pub(super) fn asks(&self) -> bool {
        matches!(self.opens, Opens::View(ViewKind::Agent))
    }
}

/// The heading over each group of [`VIEWS`].
pub(super) const CONFIGURATION: (&str, &str) = ("CONFIGURATION", "how your agents are set up");
pub(super) const MONITORING: (&str, &str) = ("MONITORING", "what happened, and what it cost");

pub(super) const VIEWS: [ViewChoice; 10] = [
    ViewChoice {
        glyph: "≡",
        label: "Policies",
        description: "The base brief and every policy by whom it is given to, each readable in full",
        opens: Opens::View(ViewKind::Policies),
        monitoring: false,
    },
    ViewChoice {
        glyph: "◆",
        label: "Skills",
        description: "Every skill by layer: store, repositories, user-level, and its tags",
        opens: Opens::View(ViewKind::Skills),
        monitoring: false,
    },
    ViewChoice {
        glyph: "#",
        label: "Tags",
        description: "What each tag gives the agents that carry it",
        opens: Opens::View(ViewKind::Tags),
        monitoring: false,
    },
    ViewChoice {
        glyph: "⚷",
        label: "Access",
        description: "Sandboxing, what each agent may reach, and browsers",
        opens: Opens::View(ViewKind::Access),
        monitoring: false,
    },
    ViewChoice {
        glyph: "◐",
        label: "Settings",
        description: "Themes, keys and profiles",
        opens: Opens::Settings,
        monitoring: false,
    },
    ViewChoice {
        glyph: "⇄",
        label: "Interactions",
        description: "Recorded messages between agents and you, with delivery history",
        opens: Opens::Section(Section::Interactions),
        monitoring: true,
    },
    ViewChoice {
        glyph: "∿",
        label: "Activity",
        description: "State timeline, deliveries, held and expired messages",
        opens: Opens::View(ViewKind::Activity),
        monitoring: true,
    },
    ViewChoice {
        glyph: "Σ",
        label: "Usage",
        description: "Tokens by agent, CLI session and model",
        opens: Opens::View(ViewKind::Usage),
        monitoring: true,
    },
    ViewChoice {
        glyph: "⌥",
        label: "Team",
        description: "Agents by repository, tag or swarm",
        opens: Opens::View(ViewKind::Team),
        monitoring: true,
    },
    ViewChoice {
        glyph: "▣",
        label: "Agent",
        description: "One agent: overview and connections",
        opens: Opens::View(ViewKind::Agent),
        monitoring: true,
    },
];

/// One workspace view, in the order of the bar every view shares.
pub(super) struct SectionChoice {
    pub(super) glyph: &'static str,
    pub(super) label: &'static str,
    pub(super) description: &'static str,
    pub(super) section: Section,
}

pub(super) const SECTIONS: [SectionChoice; 5] = [
    SectionChoice {
        glyph: "!",
        label: "Waiting on You",
        description: "Decisions waiting for your answer",
        section: Section::Waiting,
    },
    SectionChoice {
        glyph: "↳",
        label: "Responses",
        description: "Answers to questions you asked an agent",
        section: Section::Responses,
    },
    SectionChoice {
        glyph: "⇢",
        label: "Plans",
        description: "Where each agent is heading, what it is on now, and what follows",
        section: Section::Plans,
    },
    SectionChoice {
        glyph: "¶",
        label: "Documents",
        description: "Authored documents with their revisions and a conversation beside each",
        section: Section::Documents,
    },
    SectionChoice {
        glyph: "▦",
        label: "Sheets",
        description: "Tables agents keep up to date, with a conversation about the cells",
        section: Section::Sheets,
    },
];

pub(super) enum Row {
    Heading(&'static str, String),
    /// A terminal in this pane.
    Terminal,
    /// The row holding the configuration and monitoring views.
    More,
    /// Inside a group: search everything for the text instead.
    Everything,
    /// A line of the agents tree; whether it can be chosen, as a review
    /// whose output this pane cannot show cannot; and the ID of the machine
    /// of the agent it names, so a same-name agent listed again on another
    /// machine never takes its place.
    Tree(Box<agent_groups::Row>, bool, String),
    /// A connection or request, or with none, all of them.
    Connection(Option<Selection>),
    Session(String),
    View(usize),
    Section(usize),
    Pick(View),
    /// A document or sheet, which opens in its section.
    Item(Rc<Item>),
    /// Inside a shelf: the workspace view with all of it.
    Whole(Scope),
}

/// The workspace view of this section.
pub(super) fn section_index(section: Section) -> usize {
    SECTIONS
        .iter()
        .position(|choice| choice.section == section)
        .unwrap_or_default()
}

/// A group of the search of everything: how well its best row answers, its
/// heading and note, and its rows.
pub(super) type Group = (u8, &'static str, String, Vec<Row>);

/// Add the group of `found`, best first, showing at most `cap` of them.
pub(super) fn group(
    groups: &mut Vec<Group>,
    heading: &'static str,
    found: Vec<(u8, Row)>,
    cap: usize,
) {
    let Some(best) = found.first().map(|(best, _)| *best) else {
        return;
    };
    let note = if found.len() > cap {
        capped(found.len())
    } else {
        String::new()
    };
    let rows: Vec<Row> = found.into_iter().take(cap).map(|(_, row)| row).collect();
    groups.push((best, heading, note, rows));
}

/// The groups as the list shows them: the group with the best answer
/// first, each under its heading; equals keep their order.
pub(super) fn grouped(mut groups: Vec<Group>) -> Vec<Row> {
    groups.sort_by_key(|(best, ..)| *best);
    let mut rows = Vec::new();
    for (_, heading, note, found) in groups {
        rows.push(Row::Heading(heading, note));
        rows.extend(found);
    }
    rows
}

/// The views that answer the prompt, best first: the workspace views, the
/// row holding the others, and the others.
pub(super) fn found_views(query: &str) -> Vec<(u8, Row)> {
    let mut found: Vec<(u8, Row)> = (0..SECTIONS.len())
        .map(Row::Section)
        .chain([Row::More])
        .chain((0..VIEWS.len()).map(Row::View))
        .filter_map(|row| Some((fixed_score(&row, query)?, row)))
        .collect();
    found.sort_by_key(|(score, _)| *score);
    found
}

/// How well a row no read changes answers the prompt, as the search of
/// everything ranks it: the terminal, a view or the row holding the
/// others. None for any other row.
pub(super) fn fixed_score(row: &Row, query: &str) -> Option<u8> {
    match row {
        Row::Terminal => score(TERMINAL, &["terminal", TERMINAL_DESCRIPTION], query),
        Row::More => score(MORE, &["more"], query),
        Row::View(index) => score(VIEWS[*index].label, &[VIEWS[*index].group()], query),
        Row::Section(index) => score(SECTIONS[*index].label, &["workspace"], query),
        _ => None,
    }
}

/// The agents tree as the list shows it. Under a filter, every row that
/// `matches` and the rows above it, whatever is folded; the folds are kept
/// for when the filter is cleared.
pub(super) fn agent_rows(
    entries: &[(String, AgentState)],
    swarms: &[Swarm],
    started: impl Fn(&str) -> agent_groups::Started,
    machine: impl Fn(&str) -> Option<MachineHeader>,
    (expanded, collapsed): (&HashSet<String>, &HashSet<String>),
    matches: Option<&dyn Fn(&agent_groups::Row) -> bool>,
) -> Vec<agent_groups::Row> {
    let Some(matches) = matches else {
        return agent_groups::tree(entries, swarms, started, machine, expanded, collapsed);
    };
    let every: HashSet<String> = entries.iter().map(|(name, _)| name.clone()).collect();
    let rows = agent_groups::tree(entries, swarms, started, machine, &every, &HashSet::new());
    let mut keep = vec![false; rows.len()];
    // The rows above the current one, one per level.
    let mut path: Vec<usize> = Vec::new();
    for (at, row) in rows.iter().enumerate() {
        path.truncate(row.depth());
        path.push(at);
        if matches(row) {
            for above in &path {
                keep[*above] = true;
            }
        }
    }
    let mut kept: Vec<agent_groups::Row> = rows
        .into_iter()
        .zip(keep)
        .filter_map(|(row, keep)| keep.then_some(row))
        .collect();
    // Open is what shows something under it.
    for at in 0..kept.len() {
        let deeper = kept
            .get(at + 1)
            .is_some_and(|next| next.depth() > kept[at].depth());
        if let agent_groups::Row::Agent { expanded, .. }
        | agent_groups::Row::Swarm { expanded, .. } = &mut kept[at]
        {
            *expanded = deeper;
        }
    }
    kept
}

/// How well a tree row answers the prompt: an agent by its name, else its
/// CLI, folder, tags or machine tag; what it started by what its row shows.
pub(super) fn tree_score<'a>(
    row: &agent_groups::Row,
    member: impl Fn(&str) -> Option<&'a Member>,
    query: &str,
) -> Option<u8> {
    match row {
        agent_groups::Row::Agent { name, machine, .. } => {
            let mut also = vec!["agents"];
            also.extend(machine.as_ref().map(|m| m.name.as_str()));
            if let Some(member) = member(name) {
                also.extend([member.repo.as_str(), member.runtime.as_str()]);
                also.extend(member.tags.iter().map(String::as_str));
            }
            score(name, &also, query)
        }
        // A member's whole name holds its short one; its machine, its tag.
        agent_groups::Row::Member { name, machine, .. } => {
            let also: Vec<&str> = machine
                .as_ref()
                .map(|m| m.name.as_str())
                .into_iter()
                .collect();
            score(name, &also, query)
        }
        agent_groups::Row::Swarm { name, .. } => score(name, &[], query),
        agent_groups::Row::Review { review, .. } => score(&review.reviewer, &[], query),
        agent_groups::Row::Browser { label, .. } => score(label, &[], query),
    }
}

/// Whether a tree row can be chosen: a review only when its output can be
/// watched here, from this profile's server, so its agent is `local`.
pub(super) fn choosable(row: &agent_groups::Row, local: impl Fn(&str) -> bool) -> bool {
    match row {
        agent_groups::Row::Review { agent, review, .. } => review.view.is_some() && local(agent),
        _ => true,
    }
}

/// The connections that answer the prompt and "All connections", best first.
pub(super) fn connection_rows(entries: &[peer_rows::Entry], query: &str) -> Vec<(u8, Row)> {
    let mut rows: Vec<(u8, Row)> = entries
        .iter()
        .filter_map(|entry| {
            let name = peer_rows::display_name(entry.name.as_deref());
            Some((
                score(name, &["connections"], query)?,
                Row::Connection(Some(entry.selection.clone())),
            ))
        })
        .collect();
    if let Some(score) = score(
        ALL_CONNECTIONS,
        &["connections", ALL_CONNECTIONS_DESCRIPTION],
        query,
    ) {
        rows.push((score, Row::Connection(None)));
    }
    rows.sort_by_key(|(score, _)| *score);
    rows
}

pub(super) const ALL_CONNECTIONS: &str = "All connections";
pub(super) const ALL_CONNECTIONS_DESCRIPTION: &str =
    "Requests, review gates and this profile's connection ID";

/// What a row's folder text shows: its repository, else its tags. Its
/// machine is a tag of its own.
pub(super) fn folder(member: &Member) -> String {
    if member.repo.is_empty() {
        member.tags.join(" · ")
    } else {
        member.repo.clone()
    }
}

/// What → or ← does on the selected row.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step {
    Open(String),
    Close(String),
    OpenSwarm(String),
    FoldSwarm(String),
    /// Select the row with this key.
    Select(String),
    Nothing,
}

/// → opens the selected agent or swarm; ← closes it, or from a row under
/// another selects that one.
pub(super) fn step(rows: &[Row], selected: &str, open: bool) -> Step {
    let Some(at) = rows.iter().position(|row| row_key(row) == selected) else {
        return Step::Nothing;
    };
    let Row::Tree(row, ..) = &rows[at] else {
        return Step::Nothing;
    };
    match (row.as_ref(), open) {
        (
            agent_groups::Row::Agent {
                name,
                children: true,
                expanded,
                ..
            },
            _,
        ) if *expanded != open => {
            if open {
                Step::Open(name.clone())
            } else {
                Step::Close(name.clone())
            }
        }
        (
            agent_groups::Row::Swarm {
                initiator,
                name,
                listed,
                expanded,
                ..
            },
            _,
        ) if *listed > 0 && *expanded != open => {
            let key = agent_groups::swarm_key(initiator, name);
            if open {
                Step::OpenSwarm(key)
            } else {
                Step::FoldSwarm(key)
            }
        }
        (row, false) if row.depth() > 0 => rows[..at]
            .iter()
            .rev()
            .find(|above| matches!(above, Row::Tree(above, ..) if above.depth() < row.depth()))
            .map_or(Step::Nothing, |above| Step::Select(row_key(above))),
        _ => Step::Nothing,
    }
}

/// Apply `step` to the list's folds and selection; whether anything changed.
pub(super) fn apply(
    step: Step,
    expanded: &mut HashSet<String>,
    collapsed: &mut HashSet<String>,
    selected: &mut Option<String>,
) -> bool {
    match step {
        Step::Open(agent) => expanded.insert(agent),
        Step::Close(agent) => expanded.remove(&agent),
        Step::OpenSwarm(key) => collapsed.remove(&key),
        Step::FoldSwarm(key) => collapsed.insert(key),
        Step::Select(key) => {
            *selected = Some(key);
            true
        }
        Step::Nothing => false,
    }
}

/// Whether `key` folds the list, and which way: → and ← do while the prompt
/// is empty and searches no group; once it holds text, they move its caret.
pub(super) fn folding(scope: Option<Scope>, query: &str, key: &str) -> Option<bool> {
    match key {
        "right" | "left" if scope.is_none() && query.is_empty() => Some(key == "right"),
        _ => None,
    }
}

/// The keys of the rows number keys reach, as drawn: on the first screen
/// only, where the numbers show.
pub(super) fn presented(rows: &[Row], keys: &[String], plain: bool) -> Vec<String> {
    if !plain {
        return Vec::new();
    }
    rows.iter()
        .zip(keys)
        .filter(|(row, _)| NewPane::numbered(row))
        .map(|(_, key)| key.clone())
        .collect()
}

pub(super) fn numbered_row(presented: &[String], number: usize, choices: Vec<Row>) -> Option<Row> {
    let key = presented.get(number.checked_sub(1)?)?;
    choices.into_iter().find(|row| row_key(row) == *key)
}

/// [`reconcile_selection_keyed`] on the first screen, where every read
/// still out both waits and keeps.
#[cfg(test)]
pub(super) fn reconcile_selection(
    rows: &[Row],
    selected: &mut Option<String>,
    disarmed: &mut bool,
    reading: bool,
    own: impl Fn(&Row) -> bool,
) {
    let pending = Pending {
        wait: reading,
        keep: reading,
    };
    reconcile_in(rows, (None, ""), selected, disarmed, pending, own);
}

/// [`reconcile_selection_keyed`] in `scope` with the prompt holding `query`.
#[cfg(test)]
pub(super) fn reconcile_in(
    rows: &[Row],
    (scope, query): (Option<Scope>, &str),
    selected: &mut Option<String>,
    disarmed: &mut bool,
    pending: Pending,
    own: impl Fn(&Row) -> bool,
) {
    let keys: Vec<String> = rows.iter().map(row_key).collect();
    reconcile_selection_keyed(
        rows,
        &keys,
        selected,
        disarmed,
        pending,
        |_, row| own(row),
        |row| settled(row, scope, query),
    );
}

pub(super) fn reconcile_selection_keyed(
    rows: &[Row],
    keys: &[String],
    selected: &mut Option<String>,
    disarmed: &mut bool,
    pending: Pending,
    own: impl Fn(usize, &Row) -> bool,
    settled: impl Fn(&Row) -> bool,
) {
    if pending.keep && selected.is_some() {
        return;
    }
    let mut choices = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| NewPane::selectable(row));
    if let Some(key) = selected {
        if !choices.any(|(idx, _)| keys[idx] == *key) {
            *selected = None;
            *disarmed = true;
        }
    } else if !*disarmed {
        // Until every read has landed, rows change kind and place: a session
        // becomes an agent, a member listed alone folds under its agent,
        // a better answer arrives above the first. The first choice waits
        // unless it is a row nothing read can outrank; a person's own
        // choice never does. Under a search it takes the first row that
        // answers by itself, not one kept above another to show its place.
        let mut first = choices.clone().filter(|&(idx, row)| own(idx, row));
        *selected = first
            .next()
            .or_else(|| choices.next())
            .filter(|(_, row)| !pending.wait || settled(row))
            .map(|(idx, _)| keys[idx].clone());
    }
}

/// Whether no read still out can put a row above this one, the first: a
/// row of everything that no read changes and that answers as well as any
/// row can, at its label's start. Equals keep their order and these rows'
/// groups come first, so what a read brings goes below it. Inside a group
/// what is read comes above its fixed rows, so none is settled there.
pub(super) fn settled(row: &Row, scope: Option<Scope>, query: &str) -> bool {
    scope.is_none() && fixed_score(row, query) == Some(0)
}

/// What the reads still out mean for the selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Pending {
    /// A read may bring a row above the first: choose none for the person
    /// but one nothing can outrank.
    pub(super) wait: bool,
    /// A read may bring back a chosen row that is gone, as one shown again
    /// reads afresh: keep the choice.
    pub(super) keep: bool,
}

/// What the reads not landed once yet mean in `scope`: a search or a group
/// waits for those that list its rows ([`reading`]); the first screen
/// waits for none, as it opens on the terminal, but keeps a chosen agent or
/// session while those that list them are out.
pub(super) fn pending(scope: Option<Scope>, searching: bool, unread: Unread) -> Pending {
    let wait = reading(scope, searching, unread);
    let listing =
        scope.is_none() && !searching && (unread.sessions || unread.team || unread.roster);
    Pending {
        wait,
        keep: wait || listing,
    }
}

/// The reads that have not landed once yet. A read that failed has landed;
/// one the chooser does not make never waits.
#[derive(Clone, Copy, Default)]
pub(super) struct Unread {
    pub(super) sessions: bool,
    pub(super) team: bool,
    /// For a profile, its roster with the swarms.
    pub(super) roster: bool,
    pub(super) documents: bool,
    pub(super) sheets: bool,
}

/// Whether the list is still being read: under a search of everything,
/// until every read has landed once; choosing an agent, until its team
/// has; inside a shelf, until it has. The first screen opens on a row no
/// read changes.
pub(super) fn reading(scope: Option<Scope>, searching: bool, unread: Unread) -> bool {
    match scope {
        None => {
            searching
                && (unread.sessions
                    || unread.team
                    || unread.roster
                    || unread.documents
                    || unread.sheets)
        }
        Some(Scope::Agent) => unread.team,
        Some(Scope::More) => false,
        Some(Scope::Documents) => unread.documents,
        Some(Scope::Sheets) => unread.sheets,
    }
}

/// Keep `next` in `kept`; whether that changed it.
pub(super) fn keep<T: PartialEq>(kept: &mut T, next: T) -> bool {
    let changed = *kept != next;
    *kept = next;
    changed
}

/// A team read as the chooser draws it: without a current read, plain
/// sessions rather than old states, and of each member only what its rows
/// show and open. States and swarms come from the roster.
pub(super) fn drawn_team(update: Result<Data, &'static str>) -> Option<Team> {
    match update {
        Ok(Data::Team(team)) => Some(Team {
            members: team
                .members
                .into_iter()
                .map(|member| Member {
                    name: member.name,
                    registration_id: member.registration_id,
                    machine: member.machine,
                    repo: member.repo,
                    tags: member.tags,
                    runtime: member.runtime,
                    ..Default::default()
                })
                .collect(),
            swarms: Vec::new(),
        }),
        _ => None,
    }
}

pub(super) fn index_members<'a>(
    members: &'a [Member],
    sessions: &[String],
    origin: &Origin,
) -> (
    HashSet<&'a str>,
    std::collections::HashMap<&'a str, &'a Member>,
    Vec<&'a Member>,
) {
    let sessions: HashSet<&str> = sessions.iter().map(String::as_str).collect();
    let cap = members.len();
    let mut all_names = HashSet::with_capacity(cap);
    let mut listed_first = std::collections::HashMap::with_capacity(cap);
    let mut listed_order = Vec::with_capacity(cap);
    for member in members {
        let name = member.name.as_str();
        all_names.insert(name);
        if (origin.remote_profile(member).is_some() || sessions.contains(name))
            && !listed_first.contains_key(name)
        {
            listed_first.insert(name, member);
            listed_order.push(member);
        }
    }
    (all_names, listed_first, listed_order)
}

pub(super) fn selection_key(selection: &Selection) -> (u8, &str, &str) {
    match selection {
        Selection::Request(id) => (0, id.as_str(), ""),
        Selection::Peer(peer) => (1, peer.peer_id.as_str(), peer.generation.as_str()),
    }
}

pub(super) fn row_key(row: &Row) -> String {
    match row {
        // tmux names hold no colon, so no session takes any of these.
        Row::Heading(label, _) => format!("heading:{label}"),
        Row::Terminal => "terminal:open".to_owned(),
        Row::More => "views:more".to_owned(),
        Row::Everything => "search:everything".to_owned(),
        Row::Tree(row, _, machine) => tree_key(row, machine),
        Row::Connection(None) => "connections:all".to_owned(),
        Row::Connection(Some(Selection::Peer(generation))) => {
            format!("connection:{}", generation.generation)
        }
        Row::Connection(Some(Selection::Request(request))) => format!("request:{request}"),
        Row::Session(name) => name.clone(),
        Row::Pick(view) => format!(
            "agent:{}:{}",
            view.agent.as_deref().unwrap_or_default(),
            view.registration_id.as_deref().unwrap_or_default()
        ),
        Row::View(index) => format!("view:{}", VIEWS[*index].label),
        Row::Section(index) => format!("view:{}", SECTIONS[*index].label),
        Row::Item(item) if item.shelf == Scope::Sheets => format!("sheet:{}", item.id),
        Row::Item(item) => format!("document:{}", item.id),
        Row::Whole(shelf) => format!("whole:{}", shelf.label()),
    }
}

/// A tree row's identity, with the ID of the machine of the agent it names.
/// Names never hold a slash or a colon, so these cannot collide.
pub(super) fn tree_key(row: &agent_groups::Row, machine: &str) -> String {
    match row {
        agent_groups::Row::Agent { name, .. } => format!("agent:{name}:{machine}"),
        agent_groups::Row::Member { swarm, name, .. } => {
            format!("member:{swarm}/{name}:{machine}")
        }
        // By its view, so a review ending above it never moves the selection.
        agent_groups::Row::Review {
            swarm,
            review: agent_groups::Review {
                view: Some(view), ..
            },
            ..
        } => format!("review:{}/{view}", swarm.as_deref().unwrap_or_default()),
        agent_groups::Row::Swarm {
            initiator, name, ..
        } => format!("swarm:{}", agent_groups::swarm_key(initiator, name)),
        agent_groups::Row::Review {
            agent,
            swarm,
            index,
            ..
        } => format!(
            "review:{}/{agent}/{index}",
            swarm.as_deref().unwrap_or_default()
        ),
        agent_groups::Row::Browser { agent, swarm, .. } => {
            format!("browser:{}/{agent}", swarm.as_deref().unwrap_or_default())
        }
    }
}

/// Each agent's direction now, by agent name: its first active direction,
/// else its first open one.
pub(super) fn directions_now(
    fleet: &agent_interface_roster::views::agent_plans::Fleet,
) -> std::collections::HashMap<String, String> {
    use agent_interface_roster::views::agent_plans::NodeState;
    fleet
        .plans
        .iter()
        .filter_map(|plan| {
            let now = plan
                .directions
                .iter()
                .find(|direction| direction.state == NodeState::Active)
                .or_else(|| plan.directions.first())?;
            Some((plan.name().to_owned(), now.title.clone()))
        })
        .collect()
}

/// A folder as the terminal's row shows it: under the home folder with
/// `~`, and with the branch checked out there when it is in a repository.
pub(in super::super) fn folder_line(folder: &str, home: Option<&std::path::Path>) -> String {
    let path = std::path::Path::new(folder);
    let shown = match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => folder.to_owned(),
    };
    match branch(path) {
        Some(branch) => format!("{shown} · {branch}"),
        None => shown,
    }
}

/// The branch checked out in the repository holding `folder`, read from
/// its `HEAD`; none when detached or not in one.
fn branch(folder: &std::path::Path) -> Option<String> {
    let git = folder
        .ancestors()
        .map(|dir| dir.join(".git"))
        .find(|git| git.exists())?;
    // A linked worktree's `.git` is a file naming its own git folder.
    let dir = if git.is_file() {
        let named = std::fs::read_to_string(&git).ok()?;
        std::path::PathBuf::from(named.strip_prefix("gitdir:")?.trim())
    } else {
        git
    };
    let head = std::fs::read_to_string(dir.join("HEAD")).ok()?;
    head.trim()
        .strip_prefix("ref: refs/heads/")
        .map(str::to_owned)
}
