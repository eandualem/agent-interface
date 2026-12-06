//! The new-pane chooser: what an empty pane offers before anything runs.
//!
//! One prompt over one list. Without text the list holds Open terminal and,
//! in a workspace with a profile, the workspace views, the agents that need
//! you or work, and a row holding the other views. Text searches everything
//! at once, documents and sheets among it, grouped by kind with the best
//! group first; Tab on a group's row searches inside it. Nothing is created
//! until a choice is made, and the owner makes it from the [`NewPaneEvent`]
//! this emits.

use std::{collections::HashSet, path::PathBuf, rc::Rc, time::Duration};

use agent_interface_core::{View, ViewKind};
use agent_interface_roster::{
    Swarm,
    profiles::{Connection, Error as ProfileError},
    sheets,
    views::{
        Data, Member, ReportContent, ReportPage, Team,
        decisions::{Link, LinkState, Target},
        epoch_seconds,
    },
};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, HighlightStyle, ScrollHandle, SharedString,
    StyledText, Subscription, Task, Window, div, prelude::*, px,
};

use super::{
    agent_groups::{self, MachineHeader},
    agent_status::AgentState,
    chooser_source::{Origin, Sessions},
    peer_inbox::Selection,
    views::{peer_rows, source::Source},
};
use super::{
    components as ui,
    design::{colors, tokens},
    name::{NameEvent, NameField},
    views::Section,
};

/// What the person chose.
pub(super) enum NewPaneEvent {
    OpenTerminal,
    Attach(String),
    Remote(String, String),
    OpenView(View),
    /// The workspace pane, opening on one section.
    OpenSection(Section),
    /// The settings window; the pane stays as it is.
    Settings,
    /// The Browser view of this agent's browser.
    Browser(String),
    /// This swarm's members together, as a tab.
    Swarm {
        initiator: String,
        name: String,
        members: Vec<String>,
    },
    /// Connections here, on this connection or request, or on none.
    Connections(Option<Selection>),
    /// The workspace pane, opening this document or sheet in its section.
    OpenLink(Link),
}

/// A group the prompt searches inside, named by the chip in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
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
    fn label(self) -> &'static str {
        match self {
            Self::More => MORE,
            Self::Agent => "Agent",
            Self::Documents => "Documents",
            Self::Sheets => "Sheets",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::More => "Filter these views by name",
            Self::Agent => "Filter agents by name",
            Self::Documents => "Filter documents by name or author",
            Self::Sheets => "Filter sheets by name or author",
        }
    }

    /// For a shelf of documents or sheets: the heading over its items, the
    /// word that finds them all, and the workspace view listing them in full.
    fn shelf(self) -> Option<(&'static str, &'static str, Section)> {
        match self {
            Self::Documents => Some(("DOCUMENTS", "documents", Section::Documents)),
            Self::Sheets => Some(("SHEETS", "sheets", Section::Sheets)),
            Self::More | Self::Agent => None,
        }
    }
}

/// The row that opens a terminal, and the one holding the other views.
const TERMINAL: &str = "Open terminal";
const TERMINAL_DESCRIPTION: &str = "a shell in this tab's folder";
const MORE: &str = "Configure & monitor";
const MORE_DESCRIPTION: &str =
    "Policies, Skills, Tags, Access, Settings, Interactions, Activity, Usage, Team, Agent";

/// How many rows a group shows under a search of everything, and how many
/// agents that neither need you nor work the first screen lists.
const GROUP_ROWS: usize = 5;
const QUIET_AGENTS: usize = 3;
/// How many documents or sheets a search inside their shelf lists; the
/// last row opens the whole table.
const SHELF_ROWS: usize = 50;
/// How often the documents and sheets are read again while the chooser shows.
const SHELF_EVERY: Duration = Duration::from_secs(15);

/// A document or sheet, as the list finds and shows it.
#[derive(Debug, PartialEq)]
struct Item {
    /// The shelf it is on: [`Scope::Documents`] or [`Scope::Sheets`].
    shelf: Scope,
    /// The document's stable ID, or the sheet's.
    id: String,
    title: String,
    author: String,
    /// When it was published or last changed, in epoch seconds.
    at: Option<f64>,
    /// Its title and author in lower case, as the prompt is searched, made
    /// once per read rather than at every key.
    title_lower: String,
    author_lower: String,
}

impl Item {
    fn new(shelf: Scope, id: String, title: String, author: String, at: Option<f64>) -> Self {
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
    fn link(&self) -> Link {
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
fn counted(count: usize, more: bool, (one, many): (&str, &str)) -> String {
    match (count, more) {
        (1, false) => format!("1 {one}"),
        (count, false) => format!("{count} {many}"),
        (count, true) => format!("{count}+ {many}"),
    }
}

/// The documents of a list read, newest first as read.
fn document_items(page: ReportPage) -> Vec<Rc<Item>> {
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
fn sheet_items(records: Vec<sheets::Record>) -> Vec<Rc<Item>> {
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
fn found_items(items: &[Rc<Item>], query: &str) -> Vec<(u8, Row)> {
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
fn shelf_rows(shelf: Scope, items: &[Rc<Item>], query: &str, reading: bool) -> Vec<Row> {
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
fn parts_words(c: char) -> bool {
    c.is_whitespace() || matches!(c, ':' | '&' | '-' | '/' | '_' | '.')
}

/// How well a row answers the prompt's `query`, lower is better: its label
/// starts with it, a word of its label does, its label holds it, or
/// something `also` said of it does, as its group's name. `query` is in
/// lower case; none answers every row.
fn score(label: &str, also: &[&str], query: &str) -> Option<u8> {
    label_score(&label.to_lowercase(), query).or_else(|| {
        also.iter()
            .any(|text| text.to_lowercase().contains(query))
            .then_some(3)
    })
}

/// [`score`] of a label and what is said of it, all in lower case already.
fn lowered_score(label: &str, also: &[&str], query: &str) -> Option<u8> {
    label_score(label, query).or_else(|| also.iter().any(|text| text.contains(query)).then_some(3))
}

/// How well a label in lower case answers by itself, as [`score`] ranks it.
fn label_score(label: &str, query: &str) -> Option<u8> {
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
fn matched(label: &str, query: &str) -> Option<std::ops::Range<usize>> {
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
fn marked(label: impl Into<SharedString>, query: &str) -> StyledText {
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
fn capped(found: usize) -> String {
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
fn first_agents(groups: Vec<(u8, Vec<Row>)>, recent: &[String]) -> (Vec<Row>, String) {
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
enum Opens {
    View(ViewKind),
    /// A section of the workspace pane that is not one of its tabs.
    Section(Section),
    /// The settings window.
    Settings,
}

/// One entry of the configuration and monitoring list, in the design's order.
struct ViewChoice {
    glyph: &'static str,
    label: &'static str,
    description: &'static str,
    opens: Opens,
    /// Listed under Monitoring rather than Configuration.
    monitoring: bool,
}

impl ViewChoice {
    fn group(&self) -> &'static str {
        if self.monitoring {
            "Monitoring"
        } else {
            "Configuration"
        }
    }

    /// Whether choosing it asks which agent first.
    fn asks(&self) -> bool {
        matches!(self.opens, Opens::View(ViewKind::Agent))
    }
}

/// The heading over each group of [`VIEWS`].
const CONFIGURATION: (&str, &str) = ("CONFIGURATION", "how your agents are set up");
const MONITORING: (&str, &str) = ("MONITORING", "what happened, and what it cost");

const VIEWS: [ViewChoice; 10] = [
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
        description: "Sandboxing, what each agent may reach, requests and browsers",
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
struct SectionChoice {
    glyph: &'static str,
    label: &'static str,
    description: &'static str,
    section: Section,
}

const SECTIONS: [SectionChoice; 5] = [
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

enum Row {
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
fn section_index(section: Section) -> usize {
    SECTIONS
        .iter()
        .position(|choice| choice.section == section)
        .unwrap_or_default()
}

/// A group of the search of everything: how well its best row answers, its
/// heading and note, and its rows.
type Group = (u8, &'static str, String, Vec<Row>);

/// Add the group of `found`, best first, showing at most `cap` of them.
fn group(groups: &mut Vec<Group>, heading: &'static str, found: Vec<(u8, Row)>, cap: usize) {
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
fn grouped(mut groups: Vec<Group>) -> Vec<Row> {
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
fn found_views(query: &str) -> Vec<(u8, Row)> {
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
fn fixed_score(row: &Row, query: &str) -> Option<u8> {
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
fn agent_rows(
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
fn tree_score<'a>(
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
fn choosable(row: &agent_groups::Row, local: impl Fn(&str) -> bool) -> bool {
    match row {
        agent_groups::Row::Review { agent, review, .. } => review.view.is_some() && local(agent),
        _ => true,
    }
}

/// The connections that answer the prompt and "All connections", best first.
fn connection_rows(entries: &[peer_rows::Entry], query: &str) -> Vec<(u8, Row)> {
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

const ALL_CONNECTIONS: &str = "All connections";
const ALL_CONNECTIONS_DESCRIPTION: &str = "Requests, review gates and this profile's connection ID";

/// What a row's folder text shows: its repository, else its tags. Its
/// machine is a tag of its own.
fn folder(member: &Member) -> String {
    if member.repo.is_empty() {
        member.tags.join(" · ")
    } else {
        member.repo.clone()
    }
}

/// What → or ← does on the selected row.
#[derive(Debug, PartialEq, Eq)]
enum Step {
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
fn step(rows: &[Row], selected: &str, open: bool) -> Step {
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
fn apply(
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
fn folding(scope: Option<Scope>, query: &str, key: &str) -> Option<bool> {
    match key {
        "right" | "left" if scope.is_none() && query.is_empty() => Some(key == "right"),
        _ => None,
    }
}

/// The keys of the rows number keys reach, as drawn: on the first screen
/// only, where the numbers show.
fn presented(rows: &[Row], keys: &[String], plain: bool) -> Vec<String> {
    if !plain {
        return Vec::new();
    }
    rows.iter()
        .zip(keys)
        .filter(|(row, _)| NewPane::numbered(row))
        .map(|(_, key)| key.clone())
        .collect()
}

fn numbered_row(presented: &[String], number: usize, choices: Vec<Row>) -> Option<Row> {
    let key = presented.get(number.checked_sub(1)?)?;
    choices.into_iter().find(|row| row_key(row) == *key)
}

/// [`reconcile_selection_keyed`] on the first screen, where every read
/// still out both waits and keeps.
#[cfg(test)]
fn reconcile_selection(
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
fn reconcile_in(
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

fn reconcile_selection_keyed(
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
fn settled(row: &Row, scope: Option<Scope>, query: &str) -> bool {
    scope.is_none() && fixed_score(row, query) == Some(0)
}

/// What the reads still out mean for the selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Pending {
    /// A read may bring a row above the first: choose none for the person
    /// but one nothing can outrank.
    wait: bool,
    /// A read may bring back a chosen row that is gone, as one shown again
    /// reads afresh: keep the choice.
    keep: bool,
}

/// What the reads not landed once yet mean in `scope`: a search or a group
/// waits for those that list its rows ([`reading`]); the first screen
/// waits for none, as it opens on the terminal, but keeps a chosen agent or
/// session while those that list them are out.
fn pending(scope: Option<Scope>, searching: bool, unread: Unread) -> Pending {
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
struct Unread {
    sessions: bool,
    team: bool,
    /// For a profile, its roster with the swarms.
    roster: bool,
    documents: bool,
    sheets: bool,
}

/// Whether the list is still being read: under a search of everything,
/// until every read has landed once; choosing an agent, until its team
/// has; inside a shelf, until it has. The first screen opens on a row no
/// read changes.
fn reading(scope: Option<Scope>, searching: bool, unread: Unread) -> bool {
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
fn keep<T: PartialEq>(kept: &mut T, next: T) -> bool {
    let changed = *kept != next;
    *kept = next;
    changed
}

/// A team read as the chooser draws it: without a current read, plain
/// sessions rather than old states, and of each member only what its rows
/// show and open. States and swarms come from the roster.
fn drawn_team(update: Result<Data, &'static str>) -> Option<Team> {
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

pub(super) fn sign_in_refusal(error: ProfileError) -> &'static str {
    match error {
        ProfileError::Refused(422) => "This CLI is not available in this profile.",
        ProfileError::Refused(503) => "The profile could not start the sign-in session.",
        ProfileError::Refused(_) => "The profile refused the sign-in.",
        _ => "The workspace profile connection is unavailable.",
    }
}

pub(super) struct NewPane {
    pub(super) placement: Option<(super::navigation_origin::Origin, String)>,
    agents: super::agent_status::LiveAgents,
    origin: Origin,
    /// The agent last chosen here, for the workspace to count as gone to
    /// once its attach is taken.
    chose_agent: Option<String>,
    pane: String,
    field: Entity<NameField>,
    query: String,
    query_lower: String,
    /// The group the prompt searches inside, if any.
    scope: Option<Scope>,
    /// The chosen row by identity, so refreshes that reorder or remove rows
    /// never move Enter onto another session.
    selected: Option<String>,
    /// Number keys resolve the last rendered list, never newly arrived numbering.
    presented: Vec<String>,
    /// The chosen row disappeared; nothing is chosen until the next move.
    disarmed: bool,
    /// Scroll the chosen row into view at the next frame.
    reveal: bool,
    sessions: Vec<String>,
    sessions_error: Option<String>,
    loading: bool,
    team: Option<Team>,
    team_loading: bool,
    /// Running agent-browser sessions by name, each with its page's host.
    browsers: Vec<(String, String)>,
    /// Agents opened in this list, by name: its own folds, apart from the panel's.
    expanded: HashSet<String>,
    /// Swarms folded in this list, by [`agent_groups::swarm_key`]; a swarm is
    /// open once its agent opens.
    collapsed_swarms: HashSet<String>,
    /// The connections of this pane's profile, as the panel lists them.
    connections: Vec<peer_rows::Entry>,
    /// The profile's documents and sheets, newest first, and whether each
    /// is still being read.
    documents: Vec<Rc<Item>>,
    documents_loading: bool,
    sheets: Vec<Rc<Item>>,
    sheets_loading: bool,
    /// What the Documents and Sheets rows count, once each list is read.
    documents_count: Option<String>,
    sheets_count: Option<String>,
    visible: bool,
    scroll: ScrollHandle,
    session_source: Option<Sessions>,
    team_source: Option<Source>,
    documents_source: Option<Source>,
    /// Reads the sheets while the chooser shows.
    _sheets: Option<Task<()>>,
    _updates: Task<()>,
    _input: Subscription,
}

impl EventEmitter<NewPaneEvent> for NewPane {}

impl NewPane {
    /// The chooser in a workspace without a profile, which has no agents.
    pub fn new(
        pane: String,
        socket: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with(
            pane,
            Origin::Standalone { socket },
            Default::default(),
            window,
            cx,
        )
    }

    /// The workspace owner must retain this connection when accepting events.
    pub fn new_bound(
        pane: String,
        connection: Connection,
        agents: super::agent_status::LiveAgents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Self> {
        if !agents.belongs_to(connection.identity()) {
            return None;
        }
        Some(Self::new_with(
            pane,
            Origin::Bound(connection),
            agents,
            window,
            cx,
        ))
    }

    pub fn connection(&self) -> Option<&Connection> {
        self.origin.connection()
    }

    /// The profile and agent to count as gone to once the attach of `name`
    /// is taken: only an agent chosen here, in a profile's workspace.
    pub(super) fn went_to(&self, name: &str) -> Option<(String, String)> {
        let agent = self.chose_agent.as_deref().filter(|agent| *agent == name)?;
        let profile = self.origin.connection()?.identity().profile_id.clone();
        Some((profile, agent.to_owned()))
    }

    fn new_with(
        pane: String,
        origin: Origin,
        agents: super::agent_status::LiveAgents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| NameField::bare_filter(window, cx));
        let input = cx.subscribe_in(&field, window, |chooser, _, event, _, cx| {
            match event {
                NameEvent::Changed(query) => {
                    chooser.query = query.clone();
                    chooser.query_lower = query.to_lowercase();
                    chooser.selected = None;
                    chooser.disarmed = false;
                    chooser.scroll.scroll_to_item(0);
                }
                NameEvent::Save => chooser.activate(cx),
                NameEvent::Cancel => {}
            }
            cx.notify();
        });
        let (wake, mut woken) = mpsc::unbounded::<()>();
        let session_wake = wake.clone();
        let (session_source, sessions_error) = match origin.sessions(move || {
            let _ = session_wake.unbounded_send(());
        }) {
            Ok(source) => (source, None),
            Err(_) => (None, Some("Session discovery is unavailable.".into())),
        };
        let documents_wake = wake.clone();
        let documents_source = origin
            .documents(SHELF_EVERY, move || {
                let _ = documents_wake.unbounded_send(());
            })
            .ok()
            .flatten();
        let team_source = origin
            .team(move || {
                let _ = wake.unbounded_send(());
            })
            .ok()
            .flatten();
        let updates = cx.spawn(async move |this, cx| {
            while woken.next().await.is_some() {
                if this.update(cx, |chooser, cx| chooser.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        let mut chooser = Self {
            placement: None,
            agents,
            pane,
            field,
            query: String::new(),
            query_lower: String::new(),
            scope: None,
            selected: None,
            presented: Vec::new(),
            disarmed: false,
            reveal: false,
            sessions: Vec::new(),
            sessions_error,
            loading: session_source.is_some(),
            team: None,
            team_loading: team_source.is_some(),
            browsers: Vec::new(),
            expanded: HashSet::new(),
            collapsed_swarms: HashSet::new(),
            connections: Vec::new(),
            documents: Vec::new(),
            documents_loading: documents_source.is_some(),
            sheets: Vec::new(),
            sheets_loading: origin.has_provider(),
            documents_count: None,
            sheets_count: None,
            visible: true,
            origin,
            chose_agent: None,
            scroll: ScrollHandle::new(),
            session_source,
            team_source,
            documents_source,
            _sheets: None,
            _updates: updates,
            _input: input,
        };
        chooser.watch_sheets(cx);
        chooser
    }

    /// Read the profile's sheets now and every [`SHELF_EVERY`] after, until
    /// the chooser is hidden. Reading them is no read of the pane's own.
    fn watch_sheets(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.origin.connection().cloned() else {
            return;
        };
        self._sheets = Some(cx.spawn(async move |this, cx| {
            loop {
                let client = sheets::Client::bound(connection.clone());
                let read = cx
                    .background_executor()
                    .spawn(async move { client.list_all() })
                    .await;
                if this
                    .update(cx, |chooser, cx| chooser.take_sheets(read, cx))
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(SHELF_EVERY).await;
            }
        }));
    }

    /// A sheets read: one that failed keeps what was read before.
    fn take_sheets(
        &mut self,
        read: Result<Vec<sheets::Record>, sheets::Error>,
        cx: &mut Context<Self>,
    ) {
        if !self.visible {
            return;
        }
        let mut changed = keep(&mut self.sheets_loading, false);
        if let Ok(records) = read {
            let count = counted(records.len(), false, ("sheet", "sheets"));
            changed |= keep(&mut self.sheets, sheet_items(records))
                | keep(&mut self.sheets_count, Some(count));
        }
        if changed {
            cx.notify();
        }
    }

    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if let Some(source) = &self.session_source {
            source.set_active(visible);
        }
        if let Some(source) = &self.team_source {
            source.set_active(visible);
        }
        if let Some(source) = &self.documents_source {
            source.set_active(visible);
        }
        self.sessions.clear();
        if self.session_source.is_some() {
            self.sessions_error = None;
        }
        self.team = None;
        self.documents.clear();
        self.sheets.clear();
        self.documents_count = None;
        self.sheets_count = None;
        self.loading = self.session_source.is_some();
        self.team_loading = self.team_source.is_some();
        self.documents_loading = self.documents_source.is_some();
        self.sheets_loading = self.origin.has_provider();
        self._sheets = None;
        if visible {
            self.watch_sheets(cx);
        }
        // Hidden, it is not drawn; shown again, it draws afresh.
        if visible {
            cx.notify();
        }
    }

    /// The running agent-browser sessions, by name with their pages' hosts.
    pub fn set_browsers(&mut self, browsers: Vec<(String, String)>, cx: &mut Context<Self>) {
        if self.browsers != browsers {
            self.browsers = browsers;
            cx.notify();
        }
    }

    /// The connections of this pane's profile.
    pub fn set_connections(&mut self, connections: Vec<peer_rows::Entry>, cx: &mut Context<Self>) {
        if self.connections != connections {
            self.connections = connections;
            cx.notify();
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        // A read that changes nothing drawn does not redraw the window.
        let mut changed = false;
        if let Some(observation) = self.session_source.as_ref().and_then(Sessions::take_update) {
            changed |= keep(&mut self.sessions, observation.sessions)
                | keep(&mut self.sessions_error, observation.error)
                | keep(&mut self.loading, false);
        }
        if let Some((_, update)) = self.team_source.as_ref().and_then(Source::take_update) {
            changed |=
                keep(&mut self.team_loading, false) | keep(&mut self.team, drawn_team(update));
        }
        // A documents read that failed keeps what was read before.
        if let Some((_, update)) = self.documents_source.as_ref().and_then(Source::take_update) {
            changed |= keep(&mut self.documents_loading, false);
            if let Ok(Data::Reports(page)) = update {
                // A list longer than one read holds says so.
                let more = page.next.is_some();
                let documents = document_items(page);
                let count = counted(documents.len(), more, ("document", "documents"));
                changed |= keep(&mut self.documents, documents)
                    | keep(&mut self.documents_count, Some(count));
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Build separate indexes for all team names (to exclude from "other tmux
    /// sessions") and the first listed member per name (preserving served order).
    fn index_team_members(
        &self,
    ) -> (
        HashSet<&str>,
        std::collections::HashMap<&str, &Member>,
        Vec<&Member>,
    ) {
        let members = self
            .team
            .as_ref()
            .map_or(&[][..], |team| team.members.as_slice());
        index_members(members, &self.sessions, &self.origin)
    }

    /// The agents tree in groups, one for each top-level agent with what
    /// shows under it, and how well each answers the prompt: the best of
    /// its rows. Without text, every agent as folded.
    fn agent_groups(&self) -> Vec<(u8, Vec<Row>)> {
        let (_, listed_first, listed_order) = self.index_team_members();
        let entries: Vec<(String, AgentState)> = listed_order
            .iter()
            .map(|member| (member.name.clone(), self.agents.get(&member.name).state))
            .collect();
        let mut browsers_by_agent: std::collections::HashMap<&str, &str> =
            std::collections::HashMap::with_capacity(self.browsers.len());
        for (agent, host) in &self.browsers {
            browsers_by_agent
                .entry(agent.as_str())
                .or_insert(host.as_str());
        }
        let local = |name: &str| {
            listed_first
                .get(name)
                .is_some_and(|member| self.origin.remote_profile(member).is_none())
        };
        let local_machine = self.agents.local_machine_id();
        let (machines, machines_read) = self.agents.machines();
        let rank = |row: &agent_groups::Row| {
            tree_score(
                row,
                |name| listed_first.get(name).copied(),
                &self.query_lower,
            )
        };
        let matches = |row: &agent_groups::Row| rank(row).is_some();
        let tree = agent_rows(
            &entries,
            &self.agents.swarms(),
            |name| agent_groups::Started {
                reviews: self
                    .agents
                    .activity(name)
                    .map(|activity| activity.reviews.clone())
                    .unwrap_or_default(),
                browser: if local(name) {
                    browsers_by_agent.get(name).map(|host| (*host).to_owned())
                } else {
                    None
                },
            },
            |name| {
                agent_groups::machine_tag(
                    local_machine.as_deref(),
                    &machines,
                    machines_read,
                    listed_first.get(name)?.machine.as_ref(),
                )
            },
            (&self.expanded, &self.collapsed_swarms),
            (!self.query_lower.is_empty())
                .then_some(&matches as &dyn Fn(&agent_groups::Row) -> bool),
        );
        let mut groups: Vec<(u8, Vec<Row>)> = Vec::new();
        for row in tree {
            let score = rank(&row).unwrap_or(u8::MAX);
            let top = row.depth() == 0;
            let choosable = choosable(&row, local);
            let machine = match &row {
                agent_groups::Row::Agent { name, .. } | agent_groups::Row::Member { name, .. } => {
                    listed_first
                        .get(name.as_str())
                        .and_then(|member| member.machine.as_ref())
                        .map(|machine| machine.id.clone())
                        .unwrap_or_default()
                }
                _ => String::new(),
            };
            let row = Row::Tree(Box::new(row), choosable, machine);
            match groups.last_mut() {
                Some((best, rows)) if !top => {
                    *best = (*best).min(score);
                    rows.push(row);
                }
                _ => groups.push((score, vec![row])),
            }
        }
        groups
    }

    /// The tmux sessions that are no agent's and answer the prompt, best first.
    fn other_sessions(&self) -> Vec<(u8, Row)> {
        let (team_names, ..) = self.index_team_members();
        let mut found: Vec<(u8, Row)> = self
            .sessions
            .iter()
            .filter(|name| !team_names.contains(name.as_str()))
            .filter_map(|name| {
                Some((
                    score(name, &["tmux sessions"], &self.query_lower)?,
                    Row::Session(name.clone()),
                ))
            })
            .collect();
        found.sort_by_key(|(score, _)| *score);
        found
    }

    fn sessions_heading(&self) -> &'static str {
        if self.team.is_some() {
            "OTHER TMUX SESSIONS"
        } else {
            "TMUX SESSIONS"
        }
    }

    /// The list: the first screen, a search of everything, or a group.
    fn rows(&self) -> Vec<Row> {
        match self.scope {
            Some(Scope::More) => self.more_rows(),
            Some(Scope::Agent) => self.pick_rows(),
            Some(Scope::Documents) => shelf_rows(
                Scope::Documents,
                &self.documents,
                &self.query_lower,
                self.documents_loading,
            ),
            Some(Scope::Sheets) => shelf_rows(
                Scope::Sheets,
                &self.sheets,
                &self.query_lower,
                self.sheets_loading,
            ),
            None if self.query_lower.is_empty() => self.first_rows(),
            None => self.found_rows(),
        }
    }

    /// Without text: a terminal first, so Enter alone opens one; then what
    /// is checked every day, the agents that need you or work, and the rest
    /// behind one row. Without a profile, the tmux sessions.
    fn first_rows(&self) -> Vec<Row> {
        let mut rows = vec![Row::Terminal];
        if !self.origin.has_provider() {
            let sessions = self.other_sessions();
            if !sessions.is_empty() {
                rows.push(Row::Heading(self.sessions_heading(), String::new()));
                rows.extend(sessions.into_iter().map(|(_, row)| row));
            }
            return rows;
        }
        rows.push(Row::Heading("WORKSPACE", "what you check every day".into()));
        rows.extend((0..SECTIONS.len()).map(Row::Section));
        let recent = self
            .origin
            .connection()
            .map(|connection| super::recent_agents::of(&connection.identity().profile_id))
            .unwrap_or_default();
        let (agents, note) = first_agents(self.agent_groups(), &recent);
        if !agents.is_empty() {
            rows.push(Row::Heading("AGENTS", note));
            rows.extend(agents);
        }
        rows.push(Row::Heading("MORE", String::new()));
        rows.push(Row::More);
        rows
    }

    /// Text searches everything at once: a group for each kind that holds
    /// an answer, the group with the best answer first.
    fn found_rows(&self) -> Vec<Row> {
        let query = &self.query_lower;
        let bound = self.origin.has_provider();
        let mut groups: Vec<Group> = Vec::new();
        group(
            &mut groups,
            "TERMINAL",
            fixed_score(&Row::Terminal, query)
                .map(|score| (score, Row::Terminal))
                .into_iter()
                .collect(),
            GROUP_ROWS,
        );
        if bound {
            group(&mut groups, "VIEWS", found_views(query), GROUP_ROWS);
            group(
                &mut groups,
                "DOCUMENTS",
                found_items(&self.documents, query),
                GROUP_ROWS,
            );
            group(
                &mut groups,
                "SHEETS",
                found_items(&self.sheets, query),
                GROUP_ROWS,
            );
        }
        let mut agents = self.agent_groups();
        agents.sort_by_key(|(score, _)| *score);
        if let Some((best, _)) = agents.first() {
            let (best, note) = (*best, capped(agents.len()));
            let rows = agents
                .into_iter()
                .take(GROUP_ROWS)
                .flat_map(|(_, rows)| rows)
                .collect();
            groups.push((best, "AGENTS", note, rows));
        }
        if bound {
            group(
                &mut groups,
                "CONNECTIONS",
                connection_rows(&self.connections, query),
                GROUP_ROWS,
            );
        }
        // The last group, so it lists every session that answers.
        group(
            &mut groups,
            self.sessions_heading(),
            self.other_sessions(),
            usize::MAX,
        );
        grouped(groups)
    }

    /// Inside Configure & monitor: its two groups, or those that answer.
    fn more_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        if self.query_lower.is_empty() {
            let mut group = None;
            for (index, view) in VIEWS.iter().enumerate() {
                if group != Some(view.monitoring) {
                    group = Some(view.monitoring);
                    let (label, note) = if view.monitoring {
                        MONITORING
                    } else {
                        CONFIGURATION
                    };
                    rows.push(Row::Heading(label, note.into()));
                }
                rows.push(Row::View(index));
            }
            return rows;
        }
        let mut found: Vec<(u8, Row)> = VIEWS
            .iter()
            .enumerate()
            .filter_map(|(index, view)| {
                Some((
                    score(view.label, &[view.group()], &self.query_lower)?,
                    Row::View(index),
                ))
            })
            .collect();
        found.sort_by_key(|(score, _)| *score);
        rows.push(Row::Heading(
            "CONFIGURE & MONITOR",
            format!("{} of {}", found.len(), VIEWS.len()),
        ));
        rows.extend(found.into_iter().map(|(_, row)| row));
        rows.push(Row::Everything);
        rows
    }
    /// Choosing the agent an agent view opens on: by name, best first.
    fn pick_rows(&self) -> Vec<Row> {
        let mut found: Vec<(u8, View)> = self
            .team
            .iter()
            .flat_map(|team| team.members.iter())
            .filter_map(|member| {
                Some((
                    score(&member.name, &[], &self.query_lower)?,
                    self.origin.agent_view(member)?,
                ))
            })
            .collect();
        found.sort_by_cached_key(|(score, view)| {
            (
                *score,
                view.agent
                    .as_deref()
                    .unwrap_or_default()
                    .to_ascii_lowercase(),
            )
        });
        let mut rows = vec![Row::Heading("AGENTS", "whose card opens here".into())];
        rows.extend(found.into_iter().map(|(_, view)| Row::Pick(view)));
        if !self.query_lower.is_empty() {
            rows.push(Row::Everything);
        }
        rows
    }

    fn selectable(row: &Row) -> bool {
        !matches!(row, Row::Heading(..) | Row::Tree(_, false, _))
    }

    /// Whether number keys reach the row: top-level rows after the terminal,
    /// which Enter alone opens.
    fn numbered(row: &Row) -> bool {
        Self::selectable(row)
            && !matches!(row, Row::Terminal | Row::Everything)
            && !matches!(row, Row::Tree(row, ..) if row.depth() > 0)
    }

    /// The group Tab searches inside from this row.
    fn inside(row: &Row) -> Option<Scope> {
        match row {
            Row::More => Some(Scope::More),
            Row::View(index) if VIEWS[*index].asks() => Some(Scope::Agent),
            Row::Section(index) => match SECTIONS[*index].section {
                Section::Documents => Some(Scope::Documents),
                Section::Sheets => Some(Scope::Sheets),
                _ => None,
            },
            _ => None,
        }
    }

    /// What Enter does on this row, as the prompt says at its end.
    fn enter_label(&self, row: &Row) -> SharedString {
        match row {
            Row::Heading(..) => "".into(),
            Row::Terminal => "open terminal".into(),
            Row::More => "look inside".into(),
            Row::Everything => "search everything".into(),
            Row::Tree(row, ..) => match row.as_ref() {
                agent_groups::Row::Agent { name, .. } | agent_groups::Row::Member { name, .. } => {
                    if self.remote(name).is_some() {
                        "open remote terminal".into()
                    } else {
                        format!("attach {name}").into()
                    }
                }
                agent_groups::Row::Browser { .. } => "open its browser".into(),
                agent_groups::Row::Swarm { .. } => "open all as a tab".into(),
                agent_groups::Row::Review { .. } => "watch it here".into(),
            },
            Row::Connection(_) => "open Connections".into(),
            Row::Session(name) => format!("attach {name}").into(),
            Row::View(index) if VIEWS[*index].asks() => "choose an agent".into(),
            Row::View(index) => VIEWS[*index].label.into(),
            Row::Section(index) => SECTIONS[*index].label.into(),
            Row::Pick(_) => "open its card".into(),
            Row::Item(item) if item.shelf == Scope::Sheets => "open sheet".into(),
            Row::Item(_) => "open document".into(),
            Row::Whole(_) => "open the list".into(),
        }
    }

    /// The listed team member of this name.
    fn member(&self, name: &str) -> Option<&Member> {
        self.team
            .iter()
            .flat_map(|team| team.members.iter())
            .find(|member| member.name == name && self.listed(member))
    }

    /// The profile a listed member's remote terminal opens on, when it is
    /// on another machine of the profile.
    fn remote(&self, name: &str) -> Option<String> {
        self.origin.remote_profile(self.member(name)?)
    }

    /// Whether a team member is listed: it has a session here, or it is
    /// opened from another machine of the profile.
    fn listed(&self, member: &Member) -> bool {
        self.origin.remote_profile(member).is_some() || self.sessions.contains(&member.name)
    }

    /// → or ← on the selected row.
    fn fold(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(selected) = self.selected.clone() else {
            return;
        };
        let step = step(&self.rows(), &selected, open);
        let select = matches!(step, Step::Select(_));
        if !apply(
            step,
            &mut self.expanded,
            &mut self.collapsed_swarms,
            &mut self.selected,
        ) {
            return;
        }
        if select {
            self.disarmed = false;
            self.reveal = true;
        }
        cx.notify();
    }

    fn choices(&self) -> Vec<Row> {
        self.rows().into_iter().filter(Self::selectable).collect()
    }

    /// What the reads still out mean for the selection now.
    fn pending(&self) -> Pending {
        pending(
            self.scope,
            !self.query_lower.is_empty(),
            Unread {
                sessions: self.loading,
                team: self.team_loading,
                roster: self.origin.has_provider() && !self.agents.observed(),
                documents: self.documents_loading,
                sheets: self.sheets_loading,
            },
        )
    }

    /// Bring the selection in line with `rows`, keyed as `keys`: keep it,
    /// drop it once its row is gone, or choose the first row once nothing
    /// better can arrive. What the reads still out mean for it.
    fn reconcile(&mut self, rows: &[Row], keys: &[String]) -> Pending {
        let pending = self.pending();
        // A row kept above another to show its place is not an answer.
        let own_flags: Vec<bool> = if self.query_lower.is_empty() {
            vec![true; rows.len()]
        } else {
            let (_, listed_first, _) = self.index_team_members();
            rows.iter()
                .map(|row| match row {
                    Row::Tree(line, ..) => tree_score(
                        line,
                        |name| listed_first.get(name).copied(),
                        &self.query_lower,
                    )
                    .is_some(),
                    _ => true,
                })
                .collect()
        };
        let (scope, query) = (self.scope, &self.query_lower);
        reconcile_selection_keyed(
            rows,
            keys,
            &mut self.selected,
            &mut self.disarmed,
            pending,
            |idx, _| own_flags[idx],
            |row| settled(row, scope, query),
        );
        pending
    }

    /// The rows that can be chosen, with the first chosen as the next frame
    /// would choose it, so a key pressed before that frame acts on it.
    fn current_choices(&mut self) -> Vec<Row> {
        let rows = self.rows();
        if self.selected.is_none() && !self.disarmed {
            let keys: Vec<String> = rows.iter().map(row_key).collect();
            self.reconcile(&rows, &keys);
        }
        rows.into_iter().filter(Self::selectable).collect()
    }

    fn selected_index(&self, choices: &[Row]) -> Option<usize> {
        let selected = self.selected.as_deref()?;
        choices.iter().position(|row| row_key(row) == selected)
    }

    /// Move the selection by `offset` choices, round the ends, and scroll it
    /// into view.
    pub fn move_by(&mut self, offset: isize, cx: &mut Context<Self>) {
        let choices = self.current_choices();
        if choices.is_empty() {
            return;
        }
        // Past either end it comes round to the other.
        let next = match self.selected_index(&choices) {
            Some(at) => (at as isize + offset).rem_euclid(choices.len() as isize) as usize,
            None => 0,
        };
        self.selected = Some(row_key(&choices[next]));
        self.disarmed = false;
        self.reveal = true;
        cx.notify();
    }

    /// Empty the prompt, with the first row chosen again.
    fn clear(&mut self, cx: &mut Context<Self>) {
        self.query.clear();
        self.query_lower.clear();
        self.field.update(cx, |field, cx| field.clear(cx));
        self.restart(cx);
    }

    /// Choose the first row of a list that just changed, at its top.
    fn restart(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.disarmed = false;
        // The numbers drawn were another list's.
        self.presented.clear();
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    /// Search inside `scope`: a text typed for everything means nothing there.
    fn enter(&mut self, scope: Scope, cx: &mut Context<Self>) {
        self.scope = Some(scope);
        self.clear(cx);
    }

    /// Back to everything, searching it for the text when `keep`.
    fn leave(&mut self, keep: bool, cx: &mut Context<Self>) {
        self.scope = None;
        if keep {
            self.restart(cx);
        } else {
            self.clear(cx);
        }
    }

    /// Tab: search inside the selected row's group, if it is one.
    fn look_inside(&mut self, cx: &mut Context<Self>) {
        let choices = self.current_choices();
        if let Some(scope) = self
            .selected_index(&choices)
            .and_then(|at| Self::inside(&choices[at]))
        {
            self.enter(scope, cx);
        }
    }

    /// Choose the selected row.
    pub fn activate(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
        let mut choices = self.current_choices();
        if let Some(at) = self.selected_index(&choices) {
            let row = choices.swap_remove(at);
            self.choose(row, cx);
        }
    }

    /// Choose the numbered row, 1 to 9: the first screen's rows have numbers.
    pub fn choose_number(&mut self, number: usize, cx: &mut Context<Self>) {
        if self.scope.is_some() || !self.query.is_empty() {
            return;
        }
        self.refresh(cx);
        if let Some(row) = numbered_row(&self.presented, number, self.choices()) {
            self.choose(row, cx);
        }
    }

    fn choose(&mut self, row: Row, cx: &mut Context<Self>) {
        match row {
            Row::Heading(..) | Row::Tree(_, false, _) => {}
            Row::Tree(row, true, _) => match *row {
                agent_groups::Row::Agent { name, .. } | agent_groups::Row::Member { name, .. } => {
                    // Counted as gone to only once the workspace takes the
                    // attach: see `chose_agent`.
                    self.chose_agent = Some(name.clone());
                    match self.remote(&name) {
                        Some(remote) => cx.emit(NewPaneEvent::Remote(name, remote)),
                        None => cx.emit(NewPaneEvent::Attach(name)),
                    }
                }
                agent_groups::Row::Browser { agent, .. } => cx.emit(NewPaneEvent::Browser(agent)),
                agent_groups::Row::Swarm {
                    initiator,
                    name,
                    members,
                    ..
                } => cx.emit(NewPaneEvent::Swarm {
                    initiator,
                    name,
                    members,
                }),
                // Its view on this profile's server, which opens read-only.
                agent_groups::Row::Review { review, .. } => {
                    if let Some(view) = review.view {
                        cx.emit(NewPaneEvent::Attach(view));
                    }
                }
            },
            Row::Connection(selection) => cx.emit(NewPaneEvent::Connections(selection)),
            Row::Session(name) => cx.emit(NewPaneEvent::Attach(name)),
            Row::Terminal => cx.emit(NewPaneEvent::OpenTerminal),
            Row::More => self.enter(Scope::More, cx),
            Row::Everything => self.leave(true, cx),
            Row::View(index) => match VIEWS[index].opens {
                Opens::View(ViewKind::Agent) => self.enter(Scope::Agent, cx),
                Opens::View(kind) => cx.emit(NewPaneEvent::OpenView(View::of(kind))),
                Opens::Section(section) => cx.emit(NewPaneEvent::OpenSection(section)),
                Opens::Settings => cx.emit(NewPaneEvent::Settings),
            },
            Row::Section(index) => cx.emit(NewPaneEvent::OpenSection(SECTIONS[index].section)),
            Row::Pick(view) => cx.emit(NewPaneEvent::OpenView(view)),
            Row::Item(item) => cx.emit(NewPaneEvent::OpenLink(item.link())),
            Row::Whole(shelf) => {
                if let Some((_, _, section)) = shelf.shelf() {
                    cx.emit(NewPaneEvent::OpenSection(section));
                }
            }
        }
    }

    pub fn pane(&self) -> &str {
        &self.pane
    }
}

impl Drop for NewPane {
    fn drop(&mut self) {
        // Each worker may be inside a bounded read; never wait on the UI thread.
        let sources = (
            self.session_source.take(),
            self.team_source.take(),
            self.documents_source.take(),
        );
        std::thread::spawn(move || drop(sources));
    }
}

impl Render for NewPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let rows = self.rows();
        let keys: Vec<String> = rows.iter().map(row_key).collect();
        let searching = !self.query_lower.is_empty();
        // The first screen: its rows have number keys, and only its do.
        let plain = self.scope.is_none() && !searching;
        self.presented = presented(&rows, &keys, plain);
        let count = rows.iter().filter(|row| Self::selectable(row)).count();
        let bound = self.origin.has_provider();
        let reading = self.reconcile(&rows, &keys).wait;
        // Each listed member by name, found once for every row that shows one.
        let (_, listed_first, _) = index_members(
            self.team
                .as_ref()
                .map_or(&[][..], |team| team.members.as_slice()),
            &self.sessions,
            &self.origin,
        );
        let mut list = div()
            .id(SharedString::from(format!("new-pane-rows-{}", self.pane)))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(t.space.s2))
            .pb(px(t.space.s12))
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        let connections_by_selection: std::collections::HashMap<
            (u8, &str, &str),
            &peer_rows::Entry,
        > = {
            let mut map = std::collections::HashMap::with_capacity(self.connections.len());
            for entry in &self.connections {
                map.entry(selection_key(&entry.selection)).or_insert(entry);
            }
            map
        };
        let mut number = 0;
        // What Enter does on the selected row, and the group Tab looks inside.
        let mut enter = SharedString::default();
        let mut inside = None;
        for ((child, row), chosen) in (0..).zip(rows).zip(keys) {
            let selectable = Self::selectable(&row);
            let selected = selectable && self.selected.as_deref() == Some(chosen.as_str());
            let numbered = plain && Self::numbered(&row);
            if numbered {
                number += 1;
            }
            let key = if selected {
                "↵".to_owned()
            } else if numbered && number <= 9 {
                number.to_string()
            } else {
                String::new()
            };
            if selected {
                if std::mem::take(&mut self.reveal) {
                    self.scroll.scroll_to_item(child);
                }
                enter = self.enter_label(&row);
                inside = Self::inside(&row);
            }
            let id = SharedString::from(format!("new-pane-{}-{number}-{chosen}", self.pane));
            // The button at a group row's end that searches inside it.
            let peek = |scope: Scope, cx: &mut Context<Self>| {
                ui::choice_peek_slot().child(
                    ui::icon_button(
                        format!("new-pane-peek-{}-{}", self.pane, scope.label()),
                        "chevron-right",
                    )
                    .on_click(cx.listener(move |chooser, _, window, cx| {
                        cx.stop_propagation();
                        let focus = chooser.field.read(cx).focus.clone();
                        window.focus(&focus, cx);
                        chooser.enter(scope, cx);
                    })),
                )
            };
            let element = match &row {
                Row::Heading(label, note) => {
                    ui::view_heading(*label, note.clone()).into_any_element()
                }
                Row::Terminal => ui::choice_frame(id, selected)
                    .child(ui::choice_tile(">_", selected, false))
                    .child(ui::choice_label(marked(TERMINAL, &self.query_lower)))
                    .child(ui::choice_description(TERMINAL_DESCRIPTION))
                    .child(ui::key_hint(if cfg!(target_os = "macos") {
                        "⌘↵"
                    } else {
                        "Ctrl+↵"
                    }))
                    .child(ui::choice_key(key))
                    .child(ui::choice_peek_slot())
                    .into_any_element(),
                Row::More => view_row(
                    id,
                    ("⋯", marked(MORE, &self.query_lower), MORE_DESCRIPTION),
                    "10 views",
                    key,
                    selected,
                )
                .child(peek(Scope::More, cx))
                .into_any_element(),
                Row::Everything => view_row(
                    id,
                    (
                        "↑",
                        StyledText::new(format!("Search everything for “{}”", self.query.trim())),
                        "",
                    ),
                    "",
                    key,
                    selected,
                )
                .child(ui::choice_peek_slot())
                .into_any_element(),
                Row::Tree(line, choosable, _) => {
                    let depth = line.depth();
                    // A top-level row's symbol sits in the middle of its tile's column.
                    ui::nested(
                        depth,
                        self.tree_row(
                            id,
                            line,
                            (key, chosen.clone(), *choosable),
                            (selected, &listed_first),
                            cx,
                        ),
                        (t.size.choice_tile - t.size.agent_symbol) / 2.0,
                        // Every level's line goes on through the gap above.
                        (t.space.s2, depth),
                    )
                }
                Row::Connection(selection) => {
                    let entry = selection
                        .as_ref()
                        .and_then(|s| connections_by_selection.get(&selection_key(s)).copied());
                    self.connection_row(id, entry, key, selected)
                        .into_any_element()
                }
                Row::Session(name) => ui::choice_frame(id, selected)
                    .child(tile_slot(ui::icon("terminal", t.size.icon, c.muted)))
                    .child(
                        ui::mono_with(marked(name.clone(), &self.query_lower))
                            .flex_1()
                            .text_color(c.text),
                    )
                    .child(ui::choice_key(key))
                    .child(ui::choice_peek_slot())
                    .into_any_element(),
                Row::View(view) => {
                    let view = &VIEWS[*view];
                    // Among everything, a view says which group it is from.
                    let note = if self.scope.is_none() {
                        view.group()
                    } else {
                        ""
                    };
                    let row = view_row(
                        id,
                        (
                            view.glyph,
                            marked(view.label, &self.query_lower),
                            view.description,
                        ),
                        note,
                        key,
                        selected,
                    );
                    if view.asks() {
                        row.child(peek(Scope::Agent, cx)).into_any_element()
                    } else {
                        row.child(ui::choice_peek_slot()).into_any_element()
                    }
                }
                Row::Section(index) => {
                    let section = &SECTIONS[*index];
                    // What it holds once read; among everything, else its group.
                    let count = match section.section {
                        Section::Documents => self.documents_count.clone(),
                        Section::Sheets => self.sheets_count.clone(),
                        _ => None,
                    };
                    let note = match count {
                        Some(count) => count.into(),
                        None if searching => SharedString::from("Workspace"),
                        None => SharedString::default(),
                    };
                    let row = view_row(
                        id,
                        (
                            section.glyph,
                            marked(section.label, &self.query_lower),
                            section.description,
                        ),
                        note,
                        key,
                        selected,
                    );
                    match Self::inside(&Row::Section(*index)) {
                        Some(shelf) => row.child(peek(shelf, cx)).into_any_element(),
                        None => row.child(ui::choice_peek_slot()).into_any_element(),
                    }
                }
                Row::Item(item) => {
                    let glyph = item
                        .shelf
                        .shelf()
                        .map_or("", |(.., section)| SECTIONS[section_index(section)].glyph);
                    let age = item
                        .at
                        .map(|at| {
                            super::views::ago(agent_interface_roster::views::now() as f64 - at)
                        })
                        .unwrap_or_default();
                    ui::choice_frame(id, selected)
                        .child(ui::choice_tile(glyph, selected, false))
                        .child(ui::choice_label(marked(
                            item.title.clone(),
                            &self.query_lower,
                        )))
                        .child(ui::choice_description(format!("by {}", item.author)))
                        .child(meta(age, c.muted))
                        .child(ui::choice_key(key))
                        .child(ui::choice_peek_slot())
                        .into_any_element()
                }
                Row::Whole(shelf) => {
                    let section = shelf
                        .shelf()
                        .map(|(.., section)| &SECTIONS[section_index(section)]);
                    let (glyph, label, description) = section.map_or(("", "", ""), |section| {
                        (section.glyph, section.label, section.description)
                    });
                    view_row(
                        id,
                        (
                            glyph,
                            StyledText::new(format!("Open the {label} view")),
                            description,
                        ),
                        "",
                        key,
                        selected,
                    )
                    .child(ui::choice_peek_slot())
                    .into_any_element()
                }
                Row::Pick(view) => ui::choice_frame(id, selected)
                    .child(tile_slot(ui::icon("user", t.size.icon, c.muted)))
                    .child(
                        ui::mono_with(marked(
                            view.agent.clone().unwrap_or_default(),
                            &self.query_lower,
                        ))
                        .flex_1()
                        .text_color(c.text),
                    )
                    .child(ui::choice_key(key))
                    .child(ui::choice_peek_slot())
                    .into_any_element(),
            };
            list = list.child(if selectable {
                div()
                    .id(SharedString::from(format!(
                        "new-pane-pick-{}-{chosen}",
                        self.pane
                    )))
                    .on_click(cx.listener(move |chooser, _, _, cx| {
                        cx.stop_propagation();
                        chooser.selected = Some(chosen.clone());
                        chooser.activate(cx);
                    }))
                    .child(element)
                    .into_any_element()
            } else {
                element
            });
        }
        let status = match (&self.sessions_error, self.scope) {
            (Some(error), None) => Some(error.clone()),
            _ if count == 0 && reading => Some("Looking…".to_owned()),
            _ if count == 0 && self.scope == Some(Scope::Agent) => {
                Some("No agent to choose. Agent Backbone may not have answered yet.".to_owned())
            }
            _ if count == 0 => Some("Nothing matches.".to_owned()),
            _ if self.loading && plain && !bound => Some("Looking for sessions…".to_owned()),
            _ => None,
        };
        if let Some(status) = status {
            list = list.child(
                ui::text(
                    div()
                        .px(px(t.space.s10))
                        .py(px(t.space.s8))
                        .text_color(c.muted),
                    &t.text.body,
                )
                .child(status),
            );
        }
        let placeholder = match self.scope {
            Some(scope) => scope.placeholder(),
            None if bound => "Type a view, an agent, a document or a sheet",
            None => "Type a session's name",
        };
        let prompt = ui::prompt_frame()
            .child(
                ui::text(
                    div()
                        .flex_shrink_0()
                        .font_family(t.font.mono.clone())
                        .text_color(c.accent_text),
                    &t.text.row_selected,
                )
                .child("›"),
            )
            .children(
                self.scope
                    .map(|scope| ui::tag(scope.label(), ui::Tone::Tag)),
            )
            .child(peer_rows::hinted(&self.field, placeholder, cx).font_family(t.font.mono.clone()))
            // Enter does nothing while no row is chosen.
            .when(!enter.is_empty(), |prompt| {
                prompt.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s6))
                        .child(ui::keycap("↵"))
                        .child(meta(enter, c.muted)),
                )
            });
        let mut hints: Vec<(&'static str, SharedString, bool)> = vec![
            ("↑↓", "move".into(), false),
            ("↵", "open here".into(), false),
        ];
        if bound {
            hints.push((
                "⇥",
                match inside {
                    Some(scope) => format!("search inside {}", scope.label()).into(),
                    None => "search inside a group".into(),
                },
                inside.is_some(),
            ));
        }
        // Escape clears the text, then leaves the group: with neither it
        // has nothing to do here.
        if searching {
            hints.push(("esc", "clear".into(), false));
        } else if self.scope.is_some() {
            hints.push(("esc", "back to everything".into(), false));
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(c.surface)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .justify_center()
                    .pt(px(t.space.s28))
                    .px(px(t.space.s24))
                    .child(
                        div()
                            .w_full()
                            .max_w(px(t.size.prompt_column))
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .gap(px(t.space.s10))
                            .child(prompt)
                            .child(list),
                    ),
            )
            .child(ui::hint_bar(&hints, "Nothing is created until you choose."))
            .capture_key_down(cx.listener(|chooser, event: &gpui::KeyDownEvent, _, cx| {
                if chooser.field.read(cx).composing() {
                    return;
                }
                if chooser.key(&event.keystroke, cx) {
                    cx.stop_propagation();
                }
            }))
    }
}

impl NewPane {
    /// Handle a chooser key; returns whether it was one. The window also sends
    /// these while navigation has focus and this pane is selected. Number
    /// keys choose a row of the first screen; once the prompt holds text or
    /// searches a group they are text.
    pub fn key(&mut self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let m = &key.modifiers;
        if opens_terminal(key) {
            cx.emit(NewPaneEvent::OpenTerminal);
            return true;
        }
        if m.modified() {
            return false;
        }
        if let Some(open) = folding(self.scope, &self.query, &key.key) {
            self.fold(open, cx);
            return true;
        }
        let empty = self.query.is_empty();
        match key.key.as_str() {
            "up" => self.move_by(-1, cx),
            "down" => self.move_by(1, cx),
            "tab" => self.look_inside(cx),
            "enter" => self.activate(cx),
            "escape" if !empty => self.clear(cx),
            "escape" | "backspace" if empty && self.scope.is_some() => self.leave(false, cx),
            digit if empty && self.scope.is_none() && digit.len() == 1 => {
                match digit.parse::<usize>() {
                    Ok(number) if number > 0 => self.choose_number(number, cx),
                    _ => return false,
                }
            }
            _ => return false,
        }
        true
    }
}

/// Whether `key` is Command-Enter, Control-Enter off macOS, as the
/// terminal's row says: with no other modifier, so Shift with it stays
/// another shortcut's.
fn opens_terminal(key: &gpui::Keystroke) -> bool {
    let m = &key.modifiers;
    let (command, other) = if cfg!(target_os = "macos") {
        (m.platform, m.control)
    } else {
        (m.control, m.platform)
    };
    key.key == "enter" && command && !other && !m.alt && !m.shift
}

fn index_members<'a>(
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

fn selection_key(selection: &Selection) -> (u8, &str, &str) {
    match selection {
        Selection::Request(id) => (0, id.as_str(), ""),
        Selection::Peer(peer) => (1, peer.peer_id.as_str(), peer.generation.as_str()),
    }
}

fn row_key(row: &Row) -> String {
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
fn tree_key(row: &agent_groups::Row, machine: &str) -> String {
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

/// An agent's runtime beside its name; none while it is not known.
fn runtime_badge(member: &Member) -> Option<Div> {
    (!member.runtime.is_empty()).then(|| ui::badge(member.runtime.clone()))
}

/// What Enter does on a selected row under an agent.
fn attach_hint(label: &'static str) -> Div {
    let t = tokens();
    ui::text(
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .text_color(colors().muted),
        &t.text.meta,
    )
    .child(ui::key_hint("↵"))
    .child(label)
}

/// Text in `meta` that gives way first.
fn meta(text: impl Into<SharedString>, color: gpui::Rgba) -> Div {
    ui::text(
        div().flex_shrink_0().whitespace_nowrap().text_color(color),
        &tokens().text.meta,
    )
    .child(text.into())
}

/// A child row's frame that cannot be chosen: a `choice_frame`'s layout,
/// without its pointer, hover or selection.
fn quiet_frame(id: SharedString) -> gpui::Stateful<Div> {
    let t = tokens();
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s10))
        .h(px(t.size.row))
        .px(px(t.space.s10))
        .rounded(px(t.radius.row))
        .relative()
}

/// The column a row's symbol sits in, as wide as a view's tile, so every
/// label starts on one line.
fn tile_slot(symbol: impl IntoElement) -> Div {
    div()
        .flex_shrink_0()
        .size(px(tokens().size.choice_tile))
        .flex()
        .items_center()
        .justify_center()
        .child(symbol)
}

/// The room at a row's end, holding its chevron when it folds.
fn fold_slot() -> Div {
    ui::choice_peek_slot().flex().justify_center()
}

/// A one-line row of a view: its glyph tile, label, a description that
/// gives way first, a note and its key.
fn view_row(
    id: SharedString,
    (glyph, label, description): (&'static str, StyledText, &'static str),
    note: impl Into<SharedString>,
    key: String,
    selected: bool,
) -> gpui::Stateful<Div> {
    ui::choice_frame(id, selected)
        .child(ui::choice_tile(glyph, selected, false))
        .child(ui::choice_label(label))
        .child(ui::choice_description(description))
        .child(meta(note, colors().muted))
        .child(ui::choice_key(key))
}

/// A fold's chevron as a button.
fn chevron(id: String, open: bool) -> gpui::Stateful<Div> {
    chevron_mark(open)
        .id(SharedString::from(id))
        .cursor_pointer()
        .hover(|el| el.bg(colors().selected))
}

/// A fold's chevron showing only its state, as under a filter.
fn chevron_mark(open: bool) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .size(px(t.space.s20))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.radius.icon_button))
        .child(ui::icon(
            if open {
                "chevron-down"
            } else {
                "chevron-right"
            },
            t.size.icon,
            c.muted,
        ))
}

impl NewPane {
    /// A line of the agents tree.
    fn tree_row(
        &self,
        id: SharedString,
        line: &agent_groups::Row,
        (key, chosen, choosable): (String, String, bool),
        (selected, listed): (bool, &std::collections::HashMap<&str, &Member>),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let member = |name: &str| listed.get(name).copied();
        let (t, c) = (tokens(), colors());
        let child = || ui::choice_frame(id.clone(), selected).h(px(t.size.row));
        let tag = |machine: &Option<MachineHeader>| {
            machine
                .as_ref()
                .map(|machine| ui::machine_tag(&machine.name, machine.presence.attention()))
        };
        let fill = || div().flex_1().min_w_0();
        // A review's, browser's or swarm's symbol and label, as the panel's.
        let (symbol, label) = ui::tree_line(line).unzip();
        // A label that takes the room left.
        let filling = |label: Div| {
            label
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
        };
        match line {
            agent_groups::Row::Agent {
                name,
                state,
                machine,
                counts,
                children,
                expanded,
            } => {
                let member = member(name);
                let status = self.agents.get(name);
                let toggled = name.clone();
                let open = *expanded;
                // A filter shows what matches and never folds: there the
                // chevron only shows the state.
                let filtered = !self.query.is_empty();
                let slot =
                    fold_slot().when(*children && filtered, |slot| slot.child(chevron_mark(open)));
                let slot = slot.when(*children && !filtered, |slot| {
                    slot.child(
                        chevron(format!("new-pane-fold-{}-{name}", self.pane), open).on_click(
                            cx.listener(move |chooser, _, _, cx| {
                                cx.stop_propagation();
                                if chooser.expanded.remove(&toggled) {
                                    // Closed, it keeps the selection, on itself.
                                    chooser.selected = Some(chosen.clone());
                                    chooser.disarmed = false;
                                } else {
                                    chooser.expanded.insert(toggled.clone());
                                }
                                cx.notify();
                            }),
                        ),
                    )
                });
                ui::choice_frame(id, selected)
                    .child(tile_slot(ui::agent_symbol(ui::shown_state(
                        *state,
                        status.stale,
                    ))))
                    .child(
                        ui::mono_with(marked(name.clone(), &self.query_lower))
                            .flex_shrink_0()
                            .text_color(c.text),
                    )
                    .children(member.and_then(runtime_badge))
                    .child(
                        ui::text(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(c.muted),
                            &t.text.meta,
                        )
                        .child(member.map(folder).unwrap_or_default()),
                    )
                    .children(tag(machine))
                    .children(ui::glance_counts(counts, None))
                    .child(ui::text(
                        ui::agent_status_text(&status).flex_shrink_0(),
                        &t.text.meta,
                    ))
                    .child(ui::choice_key(key))
                    .child(slot)
                    .into_any_element()
            }
            agent_groups::Row::Member {
                name,
                short,
                state,
                machine,
                ..
            } => child()
                // A stale state is not shown as current, as the panel does.
                .child(ui::agent_symbol(ui::shown_state(
                    *state,
                    self.agents.get(name).stale,
                )))
                .child(
                    ui::mono_with(marked(short.clone(), &self.query_lower))
                        .flex_shrink_0()
                        .text_color(c.text),
                )
                .children(member(name).and_then(runtime_badge))
                .children(tag(machine))
                .child(fill())
                // Only a member's row says what Enter does, as the board shows.
                // As the hint bar says it.
                .children(selected.then(|| {
                    let remote = member(name).and_then(|m| self.origin.remote_profile(m));
                    attach_hint(if remote.is_some() {
                        "open remote terminal"
                    } else {
                        "attach here"
                    })
                }))
                .into_any_element(),
            // One that cannot be chosen looks it: no pointer, no hover.
            agent_groups::Row::Review { review, .. } => (if choosable {
                child()
            } else {
                quiet_frame(id.clone())
            })
            .children(symbol)
            .children(label.map(filling))
            .child(meta(
                match (&review.effort, review.review) {
                    (_, false) => "run".to_owned(),
                    (Some(effort), true) => format!("review · {effort}"),
                    (None, true) => "review".to_owned(),
                },
                c.muted,
            ))
            .into_any_element(),
            agent_groups::Row::Browser { .. } => child()
                .children(symbol)
                .children(label.map(filling))
                .child(meta("browser", c.muted))
                .into_any_element(),
            agent_groups::Row::Swarm {
                initiator,
                name,
                members,
                listed,
                expanded,
            } => {
                let key = agent_groups::swarm_key(initiator, name);
                // A filter never folds, so it shows no chevron.
                let right = if *expanded || *listed == 0 || !self.query.is_empty() {
                    meta("open all as a tab", c.muted).into_any_element()
                } else {
                    chevron(format!("new-pane-swarm-{}-{key}", self.pane), false)
                        .on_click(cx.listener(move |chooser, _, _, cx| {
                            cx.stop_propagation();
                            if chooser.query.is_empty() {
                                chooser.collapsed_swarms.remove(&key);
                                cx.notify();
                            }
                        }))
                        .into_any_element()
                };
                child()
                    .children(symbol)
                    .children(label.map(|label| label.flex_shrink_0()))
                    .child(meta(
                        match members.len() {
                            1 => "swarm · 1 agent".to_owned(),
                            count => format!("swarm · {count} agents"),
                        },
                        c.muted,
                    ))
                    .child(fill())
                    .child(right)
                    .into_any_element()
            }
        }
    }

    /// A connection or request of this profile, or with none, all of them.
    fn connection_row(
        &self,
        id: SharedString,
        entry: Option<&peer_rows::Entry>,
        key: String,
        selected: bool,
    ) -> gpui::Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let row = ui::choice_frame(id, selected);
        let Some(entry) = entry else {
            return row
                .child(tile_slot(ui::icon_slot("link-2")))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(c.text)
                        .child(marked(ALL_CONNECTIONS, &self.query_lower)),
                )
                .child(
                    ui::text(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c.text_2),
                        &t.text.meta,
                    )
                    .child(ALL_CONNECTIONS_DESCRIPTION),
                )
                .child(ui::choice_key(key))
                .child(ui::choice_peek_slot());
        };
        row.child(tile_slot(peer_rows::peer_mark(
            entry.name.as_deref(),
            t.size.agent_symbol,
        )))
        .child(
            div()
                .flex_shrink_0()
                .text_color(peer_rows::name_color(entry.name.as_deref()))
                .child(marked(
                    peer_rows::display_name(entry.name.as_deref()).to_owned(),
                    &self.query_lower,
                )),
        )
        .children(entry.connected.then(|| meta("connected", c.ok)))
        .child(div().flex_1().min_w_0())
        .children(
            entry
                .badge
                .as_ref()
                .map(|(label, badge)| peer_rows::badge(label, *badge)),
        )
        .child(ui::choice_key(key))
        .child(ui::choice_peek_slot())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_identical_team_read_does_not_redraw() {
        let read = |since: f64, evidence: &str| {
            Ok(Data::Team(Team {
                members: vec![Member {
                    name: "worker".into(),
                    state_since: Some(since),
                    evidence: vec![evidence.into()],
                    ..Default::default()
                }],
                ..Default::default()
            }))
        };
        let mut team = None;
        assert!(keep(&mut team, drawn_team(read(10.0, "a"))));
        // Only the read time and evidence differ: nothing drawn changed.
        assert!(!keep(&mut team, drawn_team(read(20.0, "b"))));
        assert!(keep(&mut team, drawn_team(Err("unavailable"))));
    }

    fn listed(entries: &[(&str, AgentState)]) -> Vec<(String, AgentState)> {
        entries
            .iter()
            .map(|(name, state)| ((*name).to_owned(), *state))
            .collect()
    }

    fn fix_swarm() -> Swarm {
        Swarm {
            name: "fix".into(),
            initiator: "lead".into(),
            members: vec!["fix-coordinator".into(), "fix-coder".into()],
            ..Default::default()
        }
    }

    fn started(name: &str) -> agent_groups::Started {
        let review = |reviewer: &str, view: Option<&str>| agent_groups::Review {
            reviewer: reviewer.into(),
            effort: Some("high".into()),
            running: true,
            review: true,
            view: view.map(str::to_owned),
        };
        match name {
            "lead" => agent_groups::Started {
                reviews: vec![
                    review("unwatched", None),
                    review("watched", Some("run-0193a1b2c3d47e5f8a9b0c1d2e3f4a60")),
                ],
                browser: None,
            },
            "helper" => agent_groups::Started {
                reviews: Vec::new(),
                browser: Some("example.com".into()),
            },
            _ => agent_groups::Started::default(),
        }
    }

    fn entries() -> Vec<(String, AgentState)> {
        listed(&[
            ("lead", AgentState::Working),
            ("fix-coordinator", AgentState::Working),
            ("fix-coder", AgentState::Idle),
            ("helper", AgentState::Idle),
            ("solo-coder", AgentState::Idle),
        ])
    }

    /// The list's rows for these folds, every agent here.
    fn shown(expanded: &[&str], collapsed: &[&str]) -> Vec<Row> {
        let expanded = expanded.iter().map(|name| (*name).to_owned()).collect();
        let collapsed = collapsed.iter().map(|key| (*key).to_owned()).collect();
        agent_rows(
            &entries(),
            &[fix_swarm()],
            started,
            |_| None,
            (&expanded, &collapsed),
            None,
        )
        .into_iter()
        .map(|row| {
            let choosable = choosable(&row, |_| true);
            Row::Tree(Box::new(row), choosable, String::new())
        })
        .collect()
    }

    fn answers(found: Vec<(u8, Row)>) -> Vec<Row> {
        found.into_iter().map(|(_, row)| row).collect()
    }

    fn keys(rows: &[Row]) -> Vec<String> {
        rows.iter().map(row_key).collect()
    }

    #[test]
    fn right_opens_an_agent_down_to_its_swarm_members_and_left_climbs_back() {
        let folded = shown(&[], &[]);
        assert_eq!(
            keys(&folded),
            ["agent:lead:", "agent:helper:", "agent:solo-coder:"]
        );
        assert_eq!(
            step(&folded, "agent:lead:", true),
            Step::Open("lead".into())
        );
        assert_eq!(step(&folded, "agent:lead:", false), Step::Nothing);
        // Nothing under it: no chevron, and → does nothing.
        assert_eq!(step(&folded, "agent:solo-coder:", true), Step::Nothing);

        let open = shown(&["lead"], &[]);
        assert_eq!(
            keys(&open),
            [
                "agent:lead:",
                "review:/lead/0",
                "review:/run-0193a1b2c3d47e5f8a9b0c1d2e3f4a60",
                "swarm:lead/fix",
                "member:fix/fix-coordinator:",
                "member:fix/fix-coder:",
                "agent:helper:",
                "agent:solo-coder:",
            ]
        );
        // The member is a row Enter can reach.
        let choices: Vec<String> = open
            .iter()
            .filter(|row| NewPane::selectable(row))
            .map(row_key)
            .collect();
        assert!(choices.contains(&"member:fix/fix-coder:".to_owned()));
        assert_eq!(
            step(&open, "member:fix/fix-coder:", false),
            Step::Select("swarm:lead/fix".into())
        );
        assert_eq!(step(&open, "member:fix/fix-coder:", true), Step::Nothing);
        assert_eq!(
            step(&open, "swarm:lead/fix", false),
            Step::FoldSwarm(agent_groups::swarm_key("lead", "fix"))
        );
        assert_eq!(
            step(&open, "review:/run-0193a1b2c3d47e5f8a9b0c1d2e3f4a60", false),
            Step::Select("agent:lead:".into())
        );
        assert_eq!(
            step(&open, "agent:lead:", false),
            Step::Close("lead".into())
        );

        // A folded swarm opens with →; ← then goes up to its agent.
        let swarm_folded = shown(&["lead"], &["lead/fix"]);
        assert!(!keys(&swarm_folded).contains(&"member:fix/fix-coder:".to_owned()));
        assert_eq!(
            step(&swarm_folded, "swarm:lead/fix", true),
            Step::OpenSwarm("lead/fix".into())
        );
        assert_eq!(
            step(&swarm_folded, "swarm:lead/fix", false),
            Step::Select("agent:lead:".into())
        );
    }

    #[test]
    fn a_review_without_a_view_here_cannot_be_chosen() {
        let open = shown(&["lead"], &[]);
        let (unwatched, watched) = (&open[1], &open[2]);
        assert!(!NewPane::selectable(unwatched) && !NewPane::numbered(unwatched));
        assert!(NewPane::selectable(watched));
        // Nor one whose agent runs on another machine: its view is there.
        let Row::Tree(row, ..) = watched else {
            unreachable!()
        };
        assert!(matches!(row.as_ref(), agent_groups::Row::Review { .. }));
        assert!(choosable(row, |agent| agent == "lead"));
        assert!(!choosable(row, |_| false));
    }

    #[test]
    fn a_filter_shows_matching_rows_under_their_agents_and_keeps_the_folds() {
        let (expanded, collapsed) = (HashSet::new(), HashSet::new());
        let filtered = |query: &str| {
            let matches = |row: &agent_groups::Row| tree_score(row, |_| None, query).is_some();
            agent_rows(
                &entries(),
                &[fix_swarm()],
                started,
                |_| None,
                (&expanded, &collapsed),
                Some(&matches),
            )
        };
        let coder = filtered("coder");
        assert_eq!(
            coder
                .iter()
                .map(|row| tree_key(row, ""))
                .collect::<Vec<_>>(),
            [
                "agent:lead:",
                "swarm:lead/fix",
                "member:fix/fix-coder:",
                "agent:solo-coder:"
            ]
        );
        // Shown open while something under them shows; nothing under the
        // agent that matched by itself.
        assert!(matches!(
            &coder[0],
            agent_groups::Row::Agent { expanded: true, .. }
        ));
        assert!(matches!(
            &coder[1],
            agent_groups::Row::Swarm { expanded: true, .. }
        ));
        assert!(matches!(
            &coder[3],
            agent_groups::Row::Agent {
                expanded: false,
                ..
            }
        ));
        // A browser by its host, a review by its reviewer.
        let host = filtered("example");
        assert!(
            matches!(&host[..], [agent_groups::Row::Agent { name, .. }, agent_groups::Row::Browser { .. }] if name == "helper")
        );
        assert_eq!(filtered("watched").len(), 3);
        assert!(expanded.is_empty() && collapsed.is_empty());
    }

    #[test]
    fn a_connection_answers_by_the_name_it_shows() {
        let entry = |request: &str, name: Option<&str>| peer_rows::Entry {
            selection: Selection::Request(request.into()),
            name: name.map(str::to_owned),
            peer_id: "ab".repeat(32),
            connected: false,
            badge: None,
            needs: false,
        };
        let connections = [entry("r1", Some("Example")), entry("r2", None)];
        assert_eq!(
            keys(&answers(connection_rows(&connections, ""))),
            ["request:r1", "request:r2", "connections:all"]
        );
        // An unnamed connection matches by the name it shows.
        assert_eq!(
            keys(&answers(connection_rows(&connections, "unnamed"))),
            ["request:r2"]
        );
    }

    /// The first screen of a workspace with a profile: the terminal, the
    /// workspace views, the agents with `lead` open, and the row holding
    /// the other views.
    fn first_screen() -> Vec<Row> {
        let mut rows = vec![Row::Terminal, Row::Heading("WORKSPACE", String::new())];
        rows.extend((0..SECTIONS.len()).map(Row::Section));
        rows.push(Row::Heading("AGENTS", String::new()));
        rows.extend(shown(&["lead"], &[]));
        rows.push(Row::Heading("MORE", String::new()));
        rows.push(Row::More);
        rows
    }

    #[test]
    fn number_keys_reach_the_first_screens_top_level_rows_after_the_terminal() {
        let rows = first_screen();
        let presented = presented(&rows, &keys(&rows), true);
        // The workspace views, the top-level agents, then Configure & monitor;
        // never the terminal, which Enter alone opens, nor what an agent holds.
        assert_eq!(
            presented,
            [
                "view:Waiting on You",
                "view:Responses",
                "view:Plans",
                "view:Documents",
                "view:Sheets",
                "agent:lead:",
                "agent:helper:",
                "agent:solo-coder:",
                "views:more"
            ]
        );
        let choices = || {
            first_screen()
                .into_iter()
                .filter(NewPane::selectable)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            row_key(&numbered_row(&presented, 3, choices()).unwrap()),
            "view:Plans"
        );
        assert_eq!(
            row_key(&numbered_row(&presented, 6, choices()).unwrap()),
            "agent:lead:"
        );
        // A search or a group draws no numbers, so its rows take none: a
        // number pressed once the prompt is emptied, before the first
        // screen is drawn again, opens nothing rather than a searched row.
        let searched = [Row::Heading("VIEWS", String::new()), Row::Section(4)];
        let none = super::presented(&searched, &keys(&searched), false);
        assert!(none.is_empty());
        assert!(numbered_row(&none, 1, choices()).is_none());
    }

    #[test]
    fn the_folder_text_leaves_the_machine_to_its_tag() {
        let member = Member {
            name: "remote".into(),
            repo: "example/project".into(),
            machine: Some(agent_interface_roster::Machine {
                id: "b".repeat(64),
                name: "build-box".into(),
            }),
            ..Member::default()
        };
        assert_eq!(folder(&member), "example/project");
        let tagged = Member {
            repo: String::new(),
            tags: vec!["writer".into(), "research".into()],
            ..member.clone()
        };
        assert_eq!(folder(&tagged), "writer · research");
        // The tag shows only another machine, and members carry theirs.
        let tag = |name: &str| {
            (name == "fix-coder").then(|| MachineHeader {
                id: "b".repeat(64),
                name: "build-box".into(),
                presence: agent_groups::MachinePresence::Online,
            })
        };
        let rows = agent_rows(
            &entries(),
            &[fix_swarm()],
            started,
            tag,
            (&HashSet::from(["lead".to_owned()]), &HashSet::new()),
            None,
        );
        assert!(rows.iter().any(|row| matches!(row, agent_groups::Row::Member { name, machine: Some(m), .. } if name == "fix-coder" && m.name == "build-box")));
        assert!(matches!(
            &rows[0],
            agent_groups::Row::Agent { machine: None, .. }
        ));
        // The filter finds a member by its machine's tag.
        let on_box: Vec<_> = rows
            .iter()
            .filter(|row| tree_score(row, |_| None, "build-box").is_some())
            .collect();
        assert!(
            matches!(&on_box[..], [agent_groups::Row::Member { name, .. }] if name == "fix-coder")
        );
    }

    #[test]
    fn arrows_fold_only_the_agents_list_with_an_empty_filter() {
        assert_eq!(folding(None, "", "right"), Some(true));
        assert_eq!(folding(None, "", "left"), Some(false));
        // With text, the filter's caret moves; elsewhere they do nothing.
        assert_eq!(folding(None, "co", "right"), None);
        assert_eq!(folding(Some(Scope::More), "", "left"), None);
        assert_eq!(folding(None, "", "down"), None);
    }

    #[test]
    fn a_step_changes_the_list_folds_and_selection_it_names() {
        let (mut expanded, mut collapsed, mut selected) = (HashSet::new(), HashSet::new(), None);
        let mut run = |step| apply(step, &mut expanded, &mut collapsed, &mut selected);
        assert!(run(Step::Open("lead".into())));
        assert!(!run(Step::Open("lead".into())));
        assert!(run(Step::FoldSwarm("lead/fix".into())));
        assert!(run(Step::Select("swarm:lead/fix".into())));
        assert!(!run(Step::Nothing));
        assert_eq!(expanded, HashSet::from(["lead".to_owned()]));
        assert_eq!(collapsed, HashSet::from(["lead/fix".to_owned()]));
        assert_eq!(selected.as_deref(), Some("swarm:lead/fix"));
        let mut run = |step| apply(step, &mut expanded, &mut collapsed, &mut selected);
        assert!(run(Step::OpenSwarm("lead/fix".into())));
        assert!(run(Step::Close("lead".into())));
        assert!(expanded.is_empty() && collapsed.is_empty());
    }

    #[test]
    fn the_first_choice_waits_until_every_read_has_landed() {
        let unread = |sessions, team, roster| Unread {
            sessions,
            team,
            roster,
            ..Unread::default()
        };
        let all = Unread {
            sessions: true,
            team: true,
            roster: true,
            documents: true,
            sheets: true,
        };
        // (a) Sessions and team read, the roster with the swarms not yet:
        // a member is still listed alone and the connections are there.
        assert!(reading(None, true, unread(false, false, true)));
        // (b) The team and roster read, the sessions not yet: only remote
        // agents are listed, some of them members of a local initiator.
        assert!(reading(None, true, unread(true, false, false)));
        assert!(reading(None, true, unread(false, true, false)));
        // Without a profile no read is left: no roster, documents or sheets.
        assert!(!reading(None, true, Unread::default()));
        assert!(reading(
            Some(Scope::Agent),
            false,
            unread(false, true, false)
        ));
        assert!(!reading(Some(Scope::More), true, all));
        // The first screen opens on the terminal, which no read changes:
        // Enter alone opens one at once.
        assert!(!reading(None, false, all));
        let first = [Row::Terminal, Row::Session("scratch".into())];
        let (mut selected, mut disarmed) = (None, false);
        reconcile_selection(&first, &mut selected, &mut disarmed, true, |_| true);
        assert_eq!(selected.as_deref(), Some("terminal:open"));

        // While reading, no row of any kind is chosen for the person.
        let mut rows = shown(&[], &[]);
        rows.push(Row::Heading("CONNECTIONS", String::new()));
        rows.push(Row::Connection(None));
        rows.push(Row::Session("scratch".into()));
        let (mut selected, mut disarmed) = (None, false);
        reconcile_selection(&rows, &mut selected, &mut disarmed, true, |_| true);
        assert!(selected.is_none() && !disarmed);
        reconcile_selection(&rows[3..], &mut selected, &mut disarmed, true, |_| true);
        assert!(selected.is_none() && !disarmed);
        // Read, the first row is chosen: the agent most in need.
        reconcile_selection(&rows, &mut selected, &mut disarmed, false, |_| true);
        assert_eq!(selected.as_deref(), Some("agent:lead:"));
        // A list of connections alone still offers its first.
        let (mut selected, mut disarmed) = (None, false);
        reconcile_selection(&rows[4..6], &mut selected, &mut disarmed, false, |_| true);
        assert_eq!(selected.as_deref(), Some("connections:all"));
    }

    #[test]
    fn while_reading_a_fixed_row_is_chosen_only_when_nothing_read_can_outrank_it() {
        let waiting = Pending {
            wait: true,
            keep: true,
        };
        let search = |query: &str, documents: &[Rc<Item>]| {
            let mut groups = Vec::new();
            group(
                &mut groups,
                "TERMINAL",
                fixed_score(&Row::Terminal, query)
                    .map(|score| (score, Row::Terminal))
                    .into_iter()
                    .collect(),
                GROUP_ROWS,
            );
            group(&mut groups, "VIEWS", found_views(query), GROUP_ROWS);
            group(
                &mut groups,
                "DOCUMENTS",
                found_items(documents, query),
                GROUP_ROWS,
            );
            grouped(groups)
        };
        let choose = |rows: &[Row], scope, query, pending| {
            let (mut selected, mut disarmed) = (None, false);
            reconcile_in(
                rows,
                (scope, query),
                &mut selected,
                &mut disarmed,
                pending,
                |_| true,
            );
            selected
        };
        // "sh": the Sheets view starts so; what a read brings at best ties
        // it, and ties keep the views first. Enter works at once.
        let rows = search("sh", &[]);
        assert_eq!(
            choose(&rows, None, "sh", waiting).as_deref(),
            Some("view:Sheets")
        );
        // "fold": the terminal answers only by what is said of it, so a
        // document named so may still come above it. Nothing is chosen...
        let rows = search("fold", &[]);
        assert_eq!(keys(&rows), ["heading:TERMINAL", "terminal:open"]);
        assert_eq!(choose(&rows, None, "fold", waiting), None);
        // ...until the read lands with it on top.
        let folder = [item(Scope::Documents, "d9", "Folder layout", "leo", 0.0)];
        let rows = search("fold", &folder);
        assert_eq!(
            choose(&rows, None, "fold", Pending::default()).as_deref(),
            Some("document:d9")
        );
        // Inside a group, what is read comes above its fixed rows: the row
        // that searches everything waits for the documents...
        let rows = shelf_rows(Scope::Documents, &[], "release", true);
        assert_eq!(
            keys(&rows),
            ["heading:DOCUMENTS", "search:everything", "whole:Documents"]
        );
        assert_eq!(
            choose(&rows, Some(Scope::Documents), "release", waiting),
            None
        );
        // ...and the document that answers is chosen once they land.
        let rows = shelf_rows(Scope::Documents, &documents(), "release", false);
        assert_eq!(
            choose(&rows, Some(Scope::Documents), "release", Pending::default()).as_deref(),
            Some("document:d1")
        );
        // Choosing an agent waits for the team the same way.
        let rows = [Row::Heading("AGENTS", String::new()), Row::Everything];
        assert_eq!(choose(&rows, Some(Scope::Agent), "lead", waiting), None);
        assert!(!settled(&Row::Everything, Some(Scope::More), "x"));
        assert!(!settled(&Row::View(0), Some(Scope::More), "pol"));
        assert!(settled(&Row::View(0), None, "pol"));
        assert!(!settled(&Row::View(0), None, "config"));
        assert!(!settled(&Row::Session("scratch".into()), None, "scratch"));
        // With no text, the first screen still opens on the terminal.
        assert!(settled(&Row::Terminal, None, ""));
    }

    #[test]
    fn a_choice_on_the_first_screen_outlives_the_reads_of_a_reveal() {
        let unread = Unread {
            sessions: true,
            team: true,
            roster: false,
            documents: true,
            sheets: true,
        };
        // Shown again, the first screen reads its agents afresh: it waits
        // for none of them, but keeps what was chosen while they are out.
        let revealed = pending(None, false, unread);
        assert_eq!(
            revealed,
            Pending {
                wait: false,
                keep: true
            }
        );
        // Its documents and sheets only count: nothing chosen waits on them.
        let counting = Unread {
            documents: true,
            sheets: true,
            ..Unread::default()
        };
        assert_eq!(pending(None, false, counting), Pending::default());
        assert!(pending(None, true, counting).wait);
        // An agent chosen before the window hid stays chosen while the
        // reveal has no agents yet, and once they are back.
        let before = first_screen();
        let reveal: Vec<Row> = before
            .iter()
            .filter(|row| !matches!(row, Row::Tree(..)))
            .map(|row| match row {
                Row::Heading(label, note) => Row::Heading(label, note.clone()),
                Row::Terminal => Row::Terminal,
                Row::Section(index) => Row::Section(*index),
                Row::More => Row::More,
                _ => unreachable!(),
            })
            .collect();
        let (mut selected, mut disarmed) = (Some("agent:helper:".to_owned()), false);
        reconcile_in(
            &reveal,
            (None, ""),
            &mut selected,
            &mut disarmed,
            revealed,
            |_| true,
        );
        assert_eq!(selected.as_deref(), Some("agent:helper:"));
        assert!(!disarmed);
        reconcile_in(
            &before,
            (None, ""),
            &mut selected,
            &mut disarmed,
            Pending::default(),
            |_| true,
        );
        assert_eq!(selected.as_deref(), Some("agent:helper:"));
        // With nothing chosen, Enter opens the terminal at once.
        let (mut fresh, mut fresh_disarmed) = (None, false);
        reconcile_in(
            &reveal,
            (None, ""),
            &mut fresh,
            &mut fresh_disarmed,
            revealed,
            |_| true,
        );
        assert_eq!(fresh.as_deref(), Some("terminal:open"));
        // Once the reads land without it, the choice is gone.
        reconcile_in(
            &reveal,
            (None, ""),
            &mut selected,
            &mut disarmed,
            Pending::default(),
            |_| true,
        );
        assert!(selected.is_none() && disarmed);
    }

    #[test]
    fn only_command_enter_alone_opens_a_terminal() {
        let command = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        let key = |text: String| gpui::Keystroke::parse(&text).unwrap();
        assert!(opens_terminal(&key(format!("{command}-enter"))));
        // With Shift it is another shortcut's, bound or not.
        assert!(!opens_terminal(&key(format!("{command}-shift-enter"))));
        assert!(!opens_terminal(&key(format!("{command}-alt-enter"))));
        assert!(!opens_terminal(&key("enter".into())));
        assert!(!opens_terminal(&key(format!("{command}-t"))));
    }

    #[test]
    fn under_a_filter_the_first_choice_is_the_match_not_the_rows_above_it() {
        let (expanded, collapsed) = (HashSet::new(), HashSet::new());
        let matches = |row: &agent_groups::Row| tree_score(row, |_| None, "fix-coder").is_some();
        let rows: Vec<Row> = agent_rows(
            &entries(),
            &[fix_swarm()],
            started,
            |_| None,
            (&expanded, &collapsed),
            Some(&matches),
        )
        .into_iter()
        .map(|row| Row::Tree(Box::new(row), true, String::new()))
        .collect();
        assert_eq!(
            keys(&rows),
            ["agent:lead:", "swarm:lead/fix", "member:fix/fix-coder:"]
        );
        let own = |row: &Row| matches!(row, Row::Tree(line, ..) if matches(line));
        let (mut selected, mut disarmed) = (None, false);
        reconcile_selection(&rows, &mut selected, &mut disarmed, false, own);
        assert_eq!(selected.as_deref(), Some("member:fix/fix-coder:"));
    }

    #[test]
    fn a_same_name_agent_on_another_machine_is_another_row() {
        let agent = || {
            Box::new(agent_groups::Row::Agent {
                name: "worker".into(),
                state: AgentState::Idle,
                machine: None,
                counts: agent_groups::Counts::default(),
                children: false,
                expanded: false,
            })
        };
        let here = Row::Tree(agent(), true, "a".repeat(64));
        let there = Row::Tree(agent(), true, "b".repeat(64));
        assert_ne!(row_key(&here), row_key(&there));
        let presented = vec![row_key(&here)];
        assert!(numbered_row(&presented, 1, vec![there]).is_none());
    }

    #[test]
    fn same_name_replacement_cannot_inherit_displayed_agent_selection() {
        let (_dir, connection) = crate::roster::content::tests::provider_joined("a");
        let origin = Origin::Bound(connection);
        let mut member = Member {
            name: "worker".into(),
            registration_id: Some("1234567890abcdef1234567890abcdef".into()),
            ..Member::default()
        };
        let original = origin.agent_view(&member).unwrap();
        let key = row_key(&Row::Pick(original.clone()));
        member.registration_id = Some("abcdef1234567890abcdef1234567890".into());
        let replacement = origin.agent_view(&member).unwrap();
        assert!(
            numbered_row(
                std::slice::from_ref(&key),
                1,
                vec![Row::Pick(replacement.clone())]
            )
            .is_none()
        );
        let mut selected = Some(key);
        let mut disarmed = false;
        reconcile_selection(
            &[Row::Pick(replacement)],
            &mut selected,
            &mut disarmed,
            false,
            |_| true,
        );
        assert!(selected.is_none() && disarmed);
        member.registration_id = None;
        assert!(origin.agent_view(&member).is_none());
        member.registration_id = Some("invalid".into());
        assert!(origin.agent_view(&member).is_none());
        // A registration a profile accepts still opens no agent view without one.
        member.registration_id = Some("abcdef1234567890abcdef1234567890".into());
        assert!(origin.agent_view(&member).is_some());
        assert!(
            Origin::Standalone { socket: None }
                .agent_view(&member)
                .is_none()
        );
    }

    #[test]
    fn numbered_selection_keeps_displayed_identity_across_pending_refreshes() {
        let presented = vec!["alpha".into(), "beta".into()];
        assert!(numbered_row(&presented, 1, vec![Row::Session("beta".into())]).is_none());
        let reordered = vec![Row::Session("beta".into()), Row::Session("alpha".into())];
        assert_eq!(
            row_key(&numbered_row(&presented, 1, reordered).unwrap()),
            "alpha"
        );
        assert_eq!(
            row_key(&numbered_row(&presented, 2, vec![Row::Session("beta".into())]).unwrap()),
            "beta"
        );
        assert!(numbered_row(&presented, 0, vec![]).is_none());
        assert!(numbered_row(&presented, 3, vec![Row::Session("gamma".into())]).is_none());
    }

    #[test]
    fn text_ranks_a_row_by_where_its_label_holds_it() {
        assert_eq!(score("Sheets", &[], "sh"), Some(0));
        assert_eq!(score("Feynman", &[], "fey"), Some(0));
        // A word of the label, however the label joins its words.
        assert_eq!(score("Waiting on You", &[], "you"), Some(1));
        assert_eq!(score("agent-interface", &[], "inter"), Some(1));
        assert_eq!(score("Usage", &[], "sag"), Some(2));
        // Its group's name finds it last, so "config" lists that group.
        assert_eq!(score("Policies", &["Configuration"], "config"), Some(3));
        assert_eq!(score("Policies", &["Configuration"], "sheet"), None);
        // No text answers every row alike, so the list keeps its order.
        assert_eq!(score("Plans", &[], ""), Some(0));
        assert_eq!(capped(GROUP_ROWS), "");
        assert_eq!(capped(9), "5 of 9");
    }

    #[test]
    fn tab_looks_inside_a_group_row_and_no_other() {
        assert_eq!(NewPane::inside(&Row::More), Some(Scope::More));
        let agent = VIEWS.iter().position(ViewChoice::asks).unwrap();
        assert_eq!(NewPane::inside(&Row::View(agent)), Some(Scope::Agent));
        assert_eq!(NewPane::inside(&Row::View(0)), None);
        // Documents and Sheets hold their shelves; the other workspace views
        // hold nothing to search inside.
        let shelf = |section| NewPane::inside(&Row::Section(section_index(section)));
        assert_eq!(shelf(Section::Documents), Some(Scope::Documents));
        assert_eq!(shelf(Section::Sheets), Some(Scope::Sheets));
        assert_eq!(shelf(Section::Waiting), None);
        assert_eq!(NewPane::inside(&Row::Whole(Scope::Documents)), None);
        assert_eq!(NewPane::inside(&Row::Terminal), None);
        // Enter alone opens the terminal, so it takes no number; nor does
        // the row that leaves a group.
        assert!(NewPane::selectable(&Row::Terminal) && !NewPane::numbered(&Row::Terminal));
        assert!(!NewPane::numbered(&Row::Everything));
        assert!(NewPane::numbered(&Row::Section(0)) && NewPane::numbered(&Row::More));
        // A session named as a view is still another row.
        assert_ne!(
            row_key(&Row::Session("Plans".into())),
            row_key(&Row::Section(2))
        );
    }

    #[test]
    fn the_first_screen_lists_busy_agents_and_the_three_others_gone_to_last() {
        let agent = |name: &str, state| {
            (
                0,
                vec![Row::Tree(
                    Box::new(agent_groups::Row::Agent {
                        name: name.into(),
                        state,
                        machine: None,
                        counts: agent_groups::Counts::default(),
                        children: false,
                        expanded: false,
                    }),
                    true,
                    String::new(),
                )],
            )
        };
        let tree = || {
            vec![
                agent("asks", AgentState::NeedsYou),
                agent("a", AgentState::Idle),
                agent("b", AgentState::Idle),
                agent("c", AgentState::Offline),
                agent("d", AgentState::Idle),
                agent("busy", AgentState::Working),
            ]
        };
        // Never gone to: the busy ones, then the first three others in the
        // tree's order.
        let (shown, note) = first_agents(tree(), &[]);
        assert_eq!(
            keys(&shown),
            [
                "agent:asks:",
                "agent:busy:",
                "agent:a:",
                "agent:b:",
                "agent:c:"
            ]
        );
        assert_eq!(
            note,
            "1 needs you · 1 working · 4 others · type a name for the rest"
        );
        // The others gone to last come first, the one gone to last first;
        // a busy agent gone to stays among the busy ones.
        let recent = ["d", "busy", "b"].map(str::to_owned);
        let (shown, _) = first_agents(tree(), &recent);
        assert_eq!(
            keys(&shown),
            [
                "agent:asks:",
                "agent:busy:",
                "agent:d:",
                "agent:b:",
                "agent:a:"
            ]
        );
        let (shown, note) = first_agents(vec![agent("a", AgentState::Idle)], &recent);
        assert_eq!((shown.len(), note.as_str()), (1, "1 other"));
        // An idle agent whose swarm member needs you is never pushed out by
        // the ones gone to.
        let mut lifted = agent("lifted", AgentState::Idle);
        if let Row::Tree(row, ..) = &mut lifted.1[0]
            && let agent_groups::Row::Agent { counts, .. } = row.as_mut()
        {
            counts.members_need_you = true;
        }
        let mut groups = tree();
        groups.push(lifted);
        let (shown, _) = first_agents(groups, &recent);
        assert_eq!(
            keys(&shown),
            [
                "agent:asks:",
                "agent:busy:",
                "agent:lifted:",
                "agent:d:",
                "agent:b:"
            ]
        );
    }

    #[test]
    fn the_lists_follow_the_bar_and_group_once_each() {
        let workspace: Vec<_> = SECTIONS.iter().map(|section| section.label).collect();
        assert_eq!(
            workspace,
            [
                "Waiting on You",
                "Responses",
                "Plans",
                "Documents",
                "Sheets"
            ]
        );
        // Configuration first, then Monitoring, so each heading is drawn once.
        let split = VIEWS.iter().position(|view| view.monitoring).unwrap();
        assert!(VIEWS[..split].iter().all(|view| !view.monitoring));
        assert!(VIEWS[split..].iter().all(|view| view.monitoring));
        // Settings opens its window, and Interactions the workspace pane.
        let opens = |label| VIEWS.iter().find(|view| view.label == label).unwrap().opens;
        assert!(matches!(opens("Settings"), Opens::Settings));
        assert!(matches!(
            opens("Interactions"),
            Opens::Section(Section::Interactions)
        ));
        // Connections stays in the sessions list and is not listed again.
        assert!(
            !VIEWS
                .iter()
                .any(|view| matches!(view.opens, Opens::View(ViewKind::Connections)))
        );
    }

    #[test]
    fn row_reconciliation_keeps_a_choice_made_while_reading() {
        let rows = vec![
            Row::Heading("SESSIONS", String::new()),
            Row::Session("worker".into()),
        ];
        let (mut selected, mut disarmed) = (None, false);
        reconcile_selection(&rows, &mut selected, &mut disarmed, true, |_| true);
        assert!(selected.is_none());
        // The person's own choice, made while reading, stands.
        selected = Some("worker".into());
        // A reveal may briefly have no rows while fresh data is being read.
        reconcile_selection(&[], &mut selected, &mut disarmed, true, |_| true);
        assert_eq!(selected.as_deref(), Some("worker"));
        let reordered = vec![Row::Session("other".into()), Row::Session("worker".into())];
        reconcile_selection(&reordered, &mut selected, &mut disarmed, false, |_| true);
        assert_eq!(selected.as_deref(), Some("worker"));
        reconcile_selection(&reordered[..1], &mut selected, &mut disarmed, false, |_| {
            true
        });
        assert!(selected.is_none());
        assert!(disarmed);
        reconcile_selection(&rows, &mut selected, &mut disarmed, false, |_| true);
        assert!(selected.is_none());
    }

    #[test]
    fn index_team_members_preserves_first_occurrence_for_duplicates() {
        let make = |name: &str, runtime: &str| agent_interface_roster::views::Member {
            name: name.into(),
            runtime: runtime.into(),
            dir: "/tmp".into(),
            ..Default::default()
        };
        let members = vec![
            make("alpha", "first"),
            make("beta", "second"),
            make("alpha", "duplicate"),
        ];
        let sessions = vec!["alpha".to_owned(), "beta".to_owned()];
        let (all_names, listed_first, listed_order) =
            index_members(&members, &sessions, &Origin::Standalone { socket: None });
        assert!(all_names.contains("alpha"));
        assert!(all_names.contains("beta"));
        assert_eq!(listed_first["alpha"].runtime, "first");
        assert_eq!(listed_order.len(), 2);
        assert_eq!(listed_order[0].name, "alpha");
        assert_eq!(listed_order[1].name, "beta");
    }

    fn item(shelf: Scope, id: &str, title: &str, author: &str, at: f64) -> Rc<Item> {
        Rc::new(Item::new(
            shelf,
            id.into(),
            title.into(),
            author.into(),
            Some(at),
        ))
    }

    /// Three documents, newest first as the list is read.
    fn documents() -> Vec<Rc<Item>> {
        vec![
            item(Scope::Documents, "d1", "Release notes", "leo", 300.0),
            item(
                Scope::Documents,
                "d2",
                "Sheets migration plan",
                "carol",
                200.0,
            ),
            item(
                Scope::Documents,
                "d3",
                "Onboarding copy review",
                "leo",
                100.0,
            ),
        ]
    }

    #[test]
    fn a_document_answers_by_its_title_then_its_author_or_shelf_newest_first() {
        let items = documents();
        // Its title's start, then a word of it.
        assert_eq!(
            answers_scored(found_items(&items, "re")),
            [(0, "document:d1".to_owned()), (1, "document:d3".to_owned())]
        );
        // Its author's name: both of leo's, newest first.
        assert_eq!(
            keys(&answers(found_items(&items, "leo"))),
            ["document:d1", "document:d3"]
        );
        // The shelf's name finds every document, newest first.
        assert_eq!(
            keys(&answers(found_items(&items, "doc"))),
            ["document:d1", "document:d2", "document:d3"]
        );
        assert!(found_items(&items, "budget").is_empty());
        // Title and author are found whatever their case.
        let shouted = [item(Scope::Sheets, "s1", "ROADMAP Q1", "Carol", 0.0)];
        assert_eq!(
            answers_scored(found_items(&shouted, "q1")),
            [(1, "sheet:s1".to_owned())]
        );
        assert_eq!(
            answers_scored(found_items(&shouted, "carol")),
            [(3, "sheet:s1".to_owned())]
        );
        assert_eq!(found_items(&shouted, "sheets").len(), 1);
    }

    fn answers_scored(found: Vec<(u8, Row)>) -> Vec<(u8, String)> {
        found
            .into_iter()
            .map(|(score, row)| (score, row_key(&row)))
            .collect()
    }

    #[test]
    fn a_search_ranks_documents_and_sheets_among_the_other_groups() {
        let sheets = vec![
            item(Scope::Sheets, "s1", "Shipping tracker", "carol", 50.0),
            item(Scope::Sheets, "s2", "Budget", "dave", 40.0),
        ];
        let search = |query: &str, sessions: Vec<(u8, Row)>| {
            let mut groups = Vec::new();
            group(&mut groups, "VIEWS", found_views(query), GROUP_ROWS);
            group(
                &mut groups,
                "DOCUMENTS",
                found_items(&documents(), query),
                GROUP_ROWS,
            );
            group(
                &mut groups,
                "SHEETS",
                found_items(&sheets, query),
                GROUP_ROWS,
            );
            group(&mut groups, "TMUX SESSIONS", sessions, usize::MAX);
            keys(&grouped(groups))
        };
        // "sh": the Sheets view first, then what starts so, each under its
        // kind; a sheet by its author's name too.
        assert_eq!(
            search("sh", vec![(2, Row::Session("bash".into()))]),
            [
                "heading:VIEWS",
                "view:Sheets",
                "heading:DOCUMENTS",
                "document:d2",
                "heading:SHEETS",
                "sheet:s1",
                "sheet:s2",
                "heading:TMUX SESSIONS",
                "bash"
            ]
        );
        // A session whose name starts with the text comes before a
        // document that holds it as a word.
        assert_eq!(
            search("migr", vec![(0, Row::Session("migrate".into()))]),
            [
                "heading:TMUX SESSIONS",
                "migrate",
                "heading:DOCUMENTS",
                "document:d2"
            ]
        );
        // A kind shows five rows, and its heading says how many it found.
        let many: Vec<Rc<Item>> = (0..7)
            .map(|n| item(Scope::Documents, &format!("d{n}"), "Notes", "leo", 0.0))
            .collect();
        let mut groups = Vec::new();
        group(
            &mut groups,
            "DOCUMENTS",
            found_items(&many, "notes"),
            GROUP_ROWS,
        );
        let rows = grouped(groups);
        assert_eq!(rows.len(), 1 + GROUP_ROWS);
        assert!(matches!(&rows[0], Row::Heading("DOCUMENTS", note) if note == "5 of 7"));
    }

    #[test]
    fn inside_a_shelf_its_items_come_newest_first_and_the_last_row_opens_the_view() {
        let items = documents();
        let note = |rows: &[Row]| match &rows[0] {
            Row::Heading(_, note) => note.clone(),
            _ => panic!("no heading"),
        };
        let rows = shelf_rows(Scope::Documents, &items, "", false);
        assert_eq!(
            keys(&rows),
            [
                "heading:DOCUMENTS",
                "document:d1",
                "document:d2",
                "document:d3",
                "whole:Documents"
            ]
        );
        assert_eq!(note(&rows), "3 · newest first");
        // Text filters by name or author; the row that searches everything
        // for it comes before the one that opens the view.
        let rows = shelf_rows(Scope::Documents, &items, "leo", false);
        assert_eq!(
            keys(&rows),
            [
                "heading:DOCUMENTS",
                "document:d1",
                "document:d3",
                "search:everything",
                "whole:Documents"
            ]
        );
        assert_eq!(note(&rows), "2 of 3");
        // Being read, it says so; read and empty, it says that.
        let rows = shelf_rows(Scope::Sheets, &[], "", true);
        assert_eq!(keys(&rows), ["heading:SHEETS", "whole:Sheets"]);
        assert_eq!(note(&rows), "looking…");
        assert_eq!(note(&shelf_rows(Scope::Sheets, &[], "", false)), "none yet");
        // A long shelf lists its newest and counts the rest.
        let many: Vec<Rc<Item>> = (0..SHELF_ROWS + 2)
            .map(|n| item(Scope::Sheets, &format!("s{n}"), "Tracker", "leo", 0.0))
            .collect();
        let rows = shelf_rows(Scope::Sheets, &many, "", false);
        assert_eq!(rows.len(), SHELF_ROWS + 2);
        assert_eq!(note(&rows), "50 of 52 · newest first");
        assert_eq!(
            note(&shelf_rows(Scope::Sheets, &many, "track", false)),
            "50 of 52"
        );
        // Nothing but a shelf has rows of its own here.
        assert!(shelf_rows(Scope::More, &items, "", false).is_empty());
    }

    #[test]
    fn a_shelf_waits_for_its_own_read_and_a_search_for_every_read() {
        let documents = Unread {
            documents: true,
            ..Unread::default()
        };
        let sheets = Unread {
            sheets: true,
            ..Unread::default()
        };
        assert!(reading(None, true, documents) && reading(None, true, sheets));
        assert!(!reading(None, false, documents));
        assert!(reading(Some(Scope::Documents), false, documents));
        assert!(!reading(Some(Scope::Documents), true, sheets));
        assert!(reading(Some(Scope::Sheets), false, sheets));
        assert!(!reading(Some(Scope::Agent), true, sheets));
    }

    #[test]
    fn a_document_or_sheet_opens_by_its_link_in_its_section() {
        let [document, ..] = &documents()[..] else {
            unreachable!()
        };
        assert_eq!(
            document.link().target,
            Target::Document {
                document_id: "d1".into()
            }
        );
        assert_eq!(document.link().title, "Release notes");
        let sheet = item(Scope::Sheets, "s1", "Tracker", "leo", 0.0);
        assert_eq!(
            sheet.link().target,
            Target::Sheet {
                sheet_id: "s1".into()
            }
        );
        // A sheet and a document of one ID are two rows.
        let twin = item(Scope::Documents, "s1", "Tracker", "leo", 0.0);
        assert_ne!(
            row_key(&Row::Item(sheet.clone())),
            row_key(&Row::Item(twin))
        );
        assert!(NewPane::selectable(&Row::Item(sheet)));
        assert!(NewPane::selectable(&Row::Whole(Scope::Sheets)));
        assert!(!settled(
            &Row::Whole(Scope::Sheets),
            Some(Scope::Sheets),
            ""
        ));
    }

    #[test]
    fn sheets_list_the_one_changed_last_first_and_name_their_owner() {
        let record = |n: u8, title: &str, updated: &str, agent: Option<&str>| {
            let id = |n: u8| format!("{n:032x}");
            serde_json::from_value::<sheets::Record>(serde_json::json!({
                "sheet_id": id(n), "title": title, "author_id": id(100),
                "author_name": "first-name", "agent_name": agent,
                "revision_id": id(200 + n), "current_revision_id": id(200 + n),
                "parent_revision_id": null,
                "created_at": "2026-12-01T00:00:00Z", "updated_at": updated,
                "editor_kind": "agent", "editor_id": null, "editor_name": null,
                "calculation_engine": "ironcalc", "calculation_version": "0.9.1",
                "tabs": [], "content_sha256": "0".repeat(64)
            }))
            .unwrap()
        };
        let items = sheet_items(vec![
            record(1, "Older", "2026-12-02T00:00:00Z", Some("leo")),
            record(2, "Newer", "2026-12-05T00:00:00Z", None),
            record(3, "Unknown time", "not a time", Some("carol")),
        ]);
        let titles: Vec<&str> = items.iter().map(|item| item.title.as_str()).collect();
        assert_eq!(titles, ["Newer", "Older", "Unknown time"]);
        // An owner no longer registered keeps the name it published under.
        assert_eq!(items[0].author, "first-name");
        assert_eq!(items[1].author, "leo");
        assert_eq!(items[0].shelf, Scope::Sheets);
        assert_eq!(items[0].id, format!("{:032x}", 2));
    }

    #[test]
    fn a_workspace_view_counts_what_its_list_read_holds() {
        assert_eq!(counted(1, false, ("sheet", "sheets")), "1 sheet");
        assert_eq!(counted(0, false, ("sheet", "sheets")), "0 sheets");
        assert_eq!(
            counted(12, false, ("document", "documents")),
            "12 documents"
        );
        // A read that left some out says there are more.
        assert_eq!(
            counted(500, true, ("document", "documents")),
            "500+ documents"
        );
    }

    #[test]
    fn the_letters_that_answer_are_where_the_rank_finds_them() {
        fn at<'a>(label: &'a str, query: &str) -> Option<&'a str> {
            matched(label, query).map(|range| &label[range])
        }
        // Its start, then a word's start, then anywhere, case ignored.
        assert_eq!(matched("Sheets", "sh"), Some(0..2));
        assert_eq!(matched("Waiting on You", "you"), Some(11..14));
        assert_eq!(at("agent-interface", "inter"), Some("inter"));
        assert_eq!(matched("Usage", "sag"), Some(1..4));
        // A word's start before an earlier place inside a word.
        assert_eq!(matched("pushed shells", "sh"), Some(7..9));
        assert_eq!(at("Onboarding Copy", "copy"), Some("Copy"));
        // Letters that are more than one byte keep their bounds.
        assert_eq!(at("Café notes", "é n"), Some("é n"));
        assert_eq!(at("ÉCOLE plan", "éco"), Some("ÉCO"));
        // A letter lowered to two answers only as both.
        assert_eq!(at("İzmir", "i̇z"), Some("İz"));
        assert_eq!(matched("İzmir", "iz"), None);
        // Only its group answers, or nothing: no letters are marked.
        assert_eq!(matched("Policies", "config"), None);
        assert_eq!(matched("Plans", ""), None);
        // Marked wherever the rank says the label itself answers.
        for (label, query) in [
            ("Sheets", "sh"),
            ("Waiting on You", "you"),
            ("Usage", "sag"),
            ("Policies", "config"),
            ("Release notes", "zzz"),
        ] {
            let answers = score(label, &["Configuration"], query).is_some_and(|score| score < 3);
            assert_eq!(
                matched(label, query).is_some(),
                answers,
                "{label} / {query}"
            );
        }
    }
}
