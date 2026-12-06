//! Read authored updates and answers in the same native pane as other views.

use agent_interface_roster::views::{
    DocumentMetadata, ReportContent, ReportItem, ReportPage, ReportQuery, epoch_seconds,
};
use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};

use super::{
    Shown, ViewPane,
    additions::{self, Kind},
    clock::Local,
    line, markdown, pins, seen, since,
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

#[derive(Default)]
pub(super) struct State {
    pub query: ReportQuery,
    pub agent: Option<String>,
    choosing_agent: bool,
    pub(super) agents: Vec<String>,
    /// The CLI each configured agent runs in, for the reader's badge.
    runtimes: std::collections::BTreeMap<String, String>,
    pub(super) previous: Vec<ReportQuery>,
    /// Records are immutable: keep the opened answer through list refreshes.
    pub open: Option<ReportItem>,
    /// The list the open record was chosen from, for moving to its
    /// neighbours; an open answer's own refresh reads only that answer.
    feed: Option<ReportPage>,
    /// A correction asked for from the open answer: that answer's number
    /// and the correction's. It lapses once another record is open.
    pub(super) opening: Option<(u64, u64)>,
    /// Waiting on You's answers and history.
    pub(super) waiting: super::decisions::State,
    /// Pinned documents not on the Documents list's first page, as last read.
    pub(super) pinned: Vec<agent_interface_roster::views::DocumentMetadata>,
    /// The check reading those, by number; a new list read drops it.
    pub(super) pin_check: Option<u64>,
    pub(super) pin_checks: u64,
    /// A pin check requested while one was in flight, replayed on completion
    /// while the visible Documents list is still shown.
    pub(super) pin_check_again: bool,
}

impl State {
    fn open_id(&self) -> u64 {
        self.open.as_ref().map_or(0, |open| open.id)
    }

    /// The correction to read in place of the open answer, while that answer
    /// is still the one open.
    pub(super) fn pending_correction(&self) -> Option<u64> {
        let (from, to) = self.opening?;
        (self.open.as_ref()?.id == from).then_some(to)
    }

    /// Close the agent filter's list; returns whether it was open.
    pub(super) fn dismiss_agents(&mut self) -> bool {
        std::mem::take(&mut self.choosing_agent)
    }

    fn select_agent(&mut self, agent: Option<String>) {
        self.agent = agent;
        self.query = match &self.query {
            ReportQuery::Documents(..) => ReportQuery::Documents(None, None),
            _ => first(&self.query),
        };
        self.previous.clear();
        self.open = None;
        self.choosing_agent = false;
    }

    /// Authored text is immutable; correction metadata can change after
    /// opening. Whether `page` changed anything the reader shows; each part
    /// is compared before it is copied, so an identical page copies nothing.
    pub fn observe(&mut self, page: &ReportPage) -> bool {
        let mut changed = false;
        if !page.agents.is_empty() && self.agents != page.agents {
            self.agents = page.agents.clone();
            changed = true;
        }
        let opening = self.pending_correction().map(|to| (self.open_id(), to));
        changed |= std::mem::replace(&mut self.opening, opening) != opening;
        if let Some(to) = self.pending_correction()
            && let Some(item) = page.items.iter().find(|item| item.id == to)
        {
            self.opening = None;
            self.open = Some(item.clone());
            return true;
        }
        // The open record's registration and the runtimes come from the same
        // read, so a name re-registered meanwhile cannot lend its runtime; a
        // read without the roster clears them rather than keep older ones.
        if self.open.is_none() {
            if self.runtimes != page.runtimes {
                self.runtimes = page.runtimes.clone();
                changed = true;
            }
            if self.feed.as_ref() != Some(page) {
                self.feed = Some(page.clone());
                changed = true;
            }
        }
        let Some(open) = &mut self.open else {
            return changed;
        };
        let Some(fresh) = page.items.iter().find(|item| item.id == open.id) else {
            return changed;
        };
        if let (
            ReportContent::Response { superseded_by, .. },
            ReportContent::Response {
                superseded_by: updated,
                ..
            },
        ) = (&mut open.content, &fresh.content)
        {
            changed |= std::mem::replace(superseded_by, *updated) != *updated;
        }
        changed
    }
}

fn first(query: &ReportQuery) -> ReportQuery {
    match query {
        ReportQuery::Latest(_) => ReportQuery::Latest(None),
        ReportQuery::Recent(_) => ReportQuery::Recent(None),
        ReportQuery::Responses(_) => ReportQuery::Responses(None),
        ReportQuery::Documents(_, author) => ReportQuery::Documents(None, author.clone()),
    }
}

/// A record feed's name and the first page it reads.
type Feed = (&'static str, fn() -> ReportQuery);

/// The record feeds among the workspace views, in the bar's order.
const FEEDS: [Feed; 3] = [
    ("Waiting on You", || ReportQuery::Latest(None)),
    ("Responses", || ReportQuery::Responses(None)),
    ("Documents", || ReportQuery::Documents(None, None)),
];

/// The name of the feed `query` reads.
fn section_name(query: &ReportQuery) -> &'static str {
    FEEDS
        .iter()
        .find(|(_, make)| std::mem::discriminant(&make()) == std::mem::discriminant(query))
        .map_or("Workspace", |(name, _)| name)
}

/// The bar every workspace view shares, without the view's own controls:
/// the button that leaves the view for the new-pane chooser, then the five
/// views as tabs. Interactions is not one of them and shows its name.
fn bar(pane: &ViewPane, cx: &mut Context<ViewPane>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let records = |make: fn() -> ReportQuery| {
        pane.shown == Shown::Records
            && std::mem::discriminant(&pane.reports.query) == std::mem::discriminant(&make())
    };
    let feed = |index: usize, cx: &mut Context<ViewPane>| {
        let (name, make) = FEEDS[index];
        ui::segment(
            SharedString::from(format!("reports-{name}")),
            name,
            records(make),
        )
        .on_click(cx.listener(move |pane, _, _, cx| pane.show_records(make(), cx)))
    };
    // A record opened from Interactions is still within it.
    let within = pane.from_interactions && pane.reports.open.is_some();
    let place = if pane.shown == Shown::Interactions || within {
        ui::text(div().text_color(c.text), &t.text.row_selected)
            .child("Interactions")
            .into_any_element()
    } else {
        ui::segments()
            .child(feed(0, cx))
            .child(feed(1, cx))
            .child(
                ui::segment("reports-Plans", "Plans", pane.shown == Shown::Plans)
                    .on_click(cx.listener(|pane, _, _, cx| pane.show_plans(cx))),
            )
            .child(feed(2, cx))
            .child(
                ui::segment("reports-Sheets", "Sheets", pane.shown == Shown::Sheets)
                    .on_click(cx.listener(|pane, _, window, cx| pane.show_sheets(window, cx))),
            )
            .into_any_element()
    };
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s8))
        .child(
            ui::icon_button("reports-leave", "layout-grid")
                .on_click(cx.listener(|pane, _, _, cx| pane.leave(cx))),
        )
        .child(
            div()
                .flex_shrink_0()
                .w(px(t.size.hairline))
                .h(px(t.size.chip))
                .bg(c.line),
        )
        .child(place)
}

/// The bar alone, over something opened from a view, such as a record or a
/// workbook; that thing's own toolbar follows as the second row.
fn top_bar(pane: &ViewPane, cx: &mut Context<ViewPane>) -> gpui::Div {
    let t = tokens();
    ui::view_toolbar()
        .h(px(t.size.view_bar))
        .child(bar(pane, cx))
}

/// A section with its own view, such as Sheets or Plans: the same bar
/// above it.
pub(super) fn section_frame(
    pane: &ViewPane,
    section: impl IntoElement,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(controls(pane, &pane.reports.agents, true, cx))
        .child(
            div()
                .w_full()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(section),
        )
        .into_any_element()
}

/// Something opened from a section, such as a plan or a workbook: the bar,
/// its own toolbar under it (or none when the content draws its own), and
/// the content.
pub(super) fn plain_frame(
    pane: &ViewPane,
    toolbar: Option<gpui::Div>,
    content: impl IntoElement,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(top_bar(pane, cx))
        .children(toolbar)
        .child(
            div()
                .w_full()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(content),
        )
        .into_any_element()
}

pub(super) fn refresh_toolbar(pane: &ViewPane, cx: &mut Context<ViewPane>) -> gpui::Div {
    controls(pane, &pane.reports.agents, false, cx)
}

/// The author's current runtime state, separate from the report's authored tag.
pub(super) fn mark(
    item: &ReportItem,
    agents: &crate::desktop::agent_status::LiveAgents,
) -> Option<gpui::Div> {
    let ReportContent::Progress { .. } = &item.content else {
        return None;
    };
    Some(ui::agent_symbol(current_state(item, agents)))
}

fn current_state(
    item: &ReportItem,
    agents: &crate::desktop::agent_status::LiveAgents,
) -> ui::AgentState {
    if item.registered {
        agents.get(&item.author).state
    } else {
        ui::AgentState::Unknown
    }
}

/// A report's authored state as a tag.
fn state_tag(item: &ReportItem, status: &str) -> gpui::Div {
    if item.needs_owner() {
        return ui::tag("report: blocked · you", ui::Tone::Attention);
    }
    let tone = match status {
        "active" => ui::Tone::Tag,
        "blocked" => ui::Tone::Attention,
        "complete" => ui::Tone::Done,
        _ => ui::Tone::Quiet,
    };
    ui::tag(format!("report: {status}"), tone)
}

/// "Today 14:32", "Mon 27 Oct 09:05".
pub(super) fn when(created_at: &str) -> String {
    let local = epoch_seconds(created_at).and_then(Local::at);
    match (local, Local::now()) {
        (Some(local), Some(now)) => format!("{} {}", local.day_name(&now), local.time()),
        _ => created_at.to_owned(),
    }
}

type DayGroup<'a> = (Option<Local>, Vec<(&'a ReportItem, bool)>);

/// Records grouped by their local day, newest first as the feed gives them.
fn by_day<'a>(items: impl Iterator<Item = (&'a ReportItem, bool)>) -> Vec<DayGroup<'a>> {
    let mut days: Vec<DayGroup<'a>> = Vec::new();
    for (item, seen) in items {
        let local = epoch_seconds(&item.created_at).and_then(Local::at);
        match days.last_mut() {
            Some((day, items))
                if match (&*day, &local) {
                    (Some(day), Some(local)) => day.same_day(local),
                    (None, None) => true,
                    _ => false,
                } =>
            {
                items.push((item, seen))
            }
            _ => days.push((local, vec![(item, seen)])),
        }
    }
    days
}

/// A day's label above its card: the day's name, then its date and a count.
fn day_label(day: Option<Local>, count: usize, noun: &str) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let now = Local::now();
    let (name, note) = match (day, now) {
        (Some(day), Some(now)) => {
            let name = day.day_name(&now);
            let note = if name == day.date() {
                format!("{count} {noun}")
            } else {
                format!("{} · {count} {noun}", day.date())
            };
            (name, note)
        }
        _ => ("Undated".to_owned(), format!("{count} {noun}")),
    };
    ui::group_label(
        div()
            .text_color(c.text_2)
            .font_weight(t.text.row_selected.weight())
            .child(name),
        note,
    )
}

fn plural(count: usize, one: &'static str, many: &'static str) -> &'static str {
    if count == 1 { one } else { many }
}

fn document(item: &ReportItem) -> Option<&DocumentMetadata> {
    match &item.content {
        ReportContent::Document(metadata) => Some(metadata),
        _ => None,
    }
}

fn open_record(pane: &mut ViewPane, item: ReportItem, cx: &mut Context<ViewPane>) {
    pane.reports.dismiss_agents();
    if let Some(connection) = &pane.connection {
        seen::mark(&item, connection.identity(), cx);
    }
    super::documents::select(&mut pane.documents, &mut pane.reports, item);
    pane.refetch(false, cx);
    super::documents::watch_unread(pane, cx);
}

/// The records of `page` a reader can step through, in list order.
pub(super) fn listed<'a>(pane: &ViewPane, page: &'a ReportPage) -> Vec<&'a ReportItem> {
    let waiting = matches!(pane.reports.query, ReportQuery::Latest(_));
    page.items
        .iter()
        .filter(|item| !waiting || item.needs_owner())
        .collect()
}

/// Open the newer (`by < 0`) or older record beside the open one.
pub(super) fn step(pane: &mut ViewPane, page: &ReportPage, by: isize, cx: &mut Context<ViewPane>) {
    let Some(open) = &pane.reports.open else {
        return;
    };
    let page = pane.reports.feed.clone().unwrap_or_else(|| page.clone());
    let listed = listed(pane, &page);
    let Some(at) = listed.iter().position(|item| item.id == open.id) else {
        return;
    };
    if let Some(item) = at.checked_add_signed(by).and_then(|next| listed.get(next)) {
        let item = (*item).clone();
        open_record(pane, item, cx);
    }
}

/// A reader's frame: the header and toolbar across the top, then the record
/// with its footer, and its conversation on the right. A closed
/// conversation is a pill at the toolbar's end, where it covers nothing.
pub(super) fn reader_frame(
    pane: &ViewPane,
    toolbar: gpui::Div,
    content: impl IntoElement,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let pill = pane
        .conversation
        .clone()
        .and_then(|conversation| conversation.update(cx, |c, cx| c.collapsed(cx)));
    let toolbar = toolbar.children(pill);
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(top_bar(pane, cx))
        .child(toolbar)
        .child(
            div()
                .w_full()
                .flex_1()
                .min_h_0()
                .flex()
                .child(div().flex_1().min_w_0().flex().flex_col().child(content))
                .children(pane.conversation.clone()),
        )
        .into_any_element()
}

/// The reader's toolbar: back to the section, the record's place in it, more
/// from its author and newer and older.
fn reader_toolbar(
    pane: &ViewPane,
    page: &ReportPage,
    item: &ReportItem,
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    let page = pane.reports.feed.as_ref().unwrap_or(page);
    let listed = listed(pane, page);
    let at = listed.iter().position(|listed| listed.id == item.id);
    let author = item.author.clone();
    let alone = alone(pane, at.is_some());
    ui::view_toolbar()
        .child(
            ui::back_button(
                "reports-back",
                if pane.from_interactions {
                    "Interactions"
                } else {
                    section_name(&pane.reports.query)
                },
            )
            .on_click(cx.listener(|pane, _, window, cx| pane.close_record(window, cx))),
        )
        .children(
            at.filter(|_| !alone)
                .map(|at| super::mono(format!("{} of {}", at + 1, listed.len()))),
        )
        .child(div().flex_1())
        .when(!alone, |toolbar| {
            toolbar
                .child(
                    ui::chip("reports-more", format!("More from {author}"), false).on_click(
                        cx.listener(move |pane, _, _, cx| {
                            pane.reports.open = None;
                            pane.reports.select_agent(Some(author.clone()));
                            pane.refetch(true, cx);
                        }),
                    ),
                )
                .child(
                    ui::icon_button("reports-newer", "chevron-up")
                        .on_click(cx.listener(|pane, _, _, cx| pane.step_record(-1, cx))),
                )
                .child(
                    ui::icon_button("reports-older", "chevron-down")
                        .on_click(cx.listener(|pane, _, _, cx| pane.step_record(1, cx))),
                )
        })
}

/// The CLI the record's author runs in, while the provider resolves the
/// author to a current agent: a retained name may since belong to another.
fn runtime(pane: &ViewPane, item: &ReportItem) -> Option<gpui::Div> {
    let runtime = pane
        .reports
        .runtimes
        .get(&item.author)
        .filter(|_| item.registered)?;
    (!runtime.is_empty()).then(|| ui::badge(runtime.clone()))
}

/// Where a link leads, short enough for the right of its row: the site and
/// the last part of the path, such as `github.com · issues/516`.
fn place(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.strip_prefix("www.").unwrap_or(host);
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match parts.len() {
        0 => host.to_owned(),
        1 => format!("{host} · {}", parts[0]),
        n => format!("{host} · {}/{}", parts[n - 2], parts[n - 1]),
    }
}

/// Only web addresses open from a report.
fn web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// An open report or answer, read-only, with its conversation beside it.
/// Whether the open record stands alone, `listed` saying whether it is in
/// the list read for it: one opened from Interactions, or by link over
/// Waiting on You without being in it. It has no list to move through, and
/// none of its author's records to show.
fn alone(pane: &ViewPane, listed: bool) -> bool {
    pane.from_interactions || (!listed && matches!(pane.reports.query, ReportQuery::Latest(_)))
}

fn reader(
    pane: &ViewPane,
    page: &ReportPage,
    item: &ReportItem,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    // The board's reading styles: body text, the goal as a title, and the
    // person's question; each paragraph 8 px apart.
    let look = |style, line_height| markdown::Look {
        style,
        color: c.text,
        line_height,
        gap: t.space.s8,
        compact: false,
    };
    let body = look(&t.text.doc_body, 1.55);
    let authored = |text: &str, look: &markdown::Look, cx: &mut Context<ViewPane>| {
        markdown::render_in(&markdown::authored(text), look, pane, cx)
    };
    let mut column = ui::reader_column().gap(px(t.space.s16));
    match &item.content {
        ReportContent::Document(_) => unreachable!("document has an isolated reader"),
        ReportContent::Progress { status, sections } => {
            column = column.gap_0().child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .pb(px(t.space.s10))
                    .children(mark(item, &pane.agents))
                    .child(super::mono(item.author.clone()).text_color(c.text))
                    .children(runtime(pane, item))
                    .child(state_tag(item, status))
                    .child(div().flex_1())
                    .child(
                        ui::text(div().text_color(c.muted), &t.text.meta).child(format!(
                            "{} · #{}",
                            when(&item.created_at),
                            item.id
                        )),
                    ),
            );
            let mut links = Vec::new();
            for (name, value) in sections {
                links.extend(value.links.iter().cloned());
                if *name == "Goal" {
                    column = column.child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(t.space.s4))
                            .pb(px(t.space.s16))
                            .child(ui::reader_label("GOAL"))
                            .child(authored(&value.text, &look(&t.text.doc_title, 1.3), cx)),
                    );
                    continue;
                }
                let body = if *name == "Blocker" && value.kind == "owner" {
                    ui::callout(
                        ui::Callout::Attention,
                        Some("Waiting on you"),
                        authored(&value.text, &body, cx),
                    )
                    .into_any_element()
                } else if value.text.trim().is_empty() {
                    div().text_color(c.muted).child("None.").into_any_element()
                } else {
                    authored(&value.text, &body, cx).into_any_element()
                };
                column = column.child(ui::reader_section(name.to_uppercase(), body));
            }
            if !links.is_empty() {
                let mut list = div().flex().flex_col().gap(px(t.space.s6));
                for (index, link) in links.iter().enumerate() {
                    let url = link.url.clone();
                    list = list.child(
                        ui::reference(
                            SharedString::from(format!("report-link-{index}")),
                            link.title.clone(),
                            place(&link.url),
                        )
                        .when(web(&url), |row| {
                            row.on_click(move |_, _, cx| cx.open_url(&url))
                        }),
                    );
                }
                column = column.child(ui::reader_section("LINKS", list));
            }
        }
        ReportContent::Response {
            question,
            answer,
            action,
            superseded_by,
        } => {
            if let Some(id) = *superseded_by {
                column = column.child(ui::notice(
                    "history",
                    format!("{} published a correction to this answer.", item.author),
                    Some(
                        div()
                            .id("read-correction")
                            .child(format!("Read correction #{id} →"))
                            .on_click(cx.listener(move |pane, _, _, cx| {
                                pane.reports.opening = Some((pane.reports.open_id(), id));
                                pane.refetch(true, cx);
                            })),
                    ),
                ));
            }
            let labelled = |label: &'static str, body: AnyElement| {
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s6))
                    .child(ui::reader_label(label))
                    .child(body)
            };
            column =
                column
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s8))
                            .child(super::mono(item.author.clone()).text_color(c.text))
                            .children(runtime(pane, item))
                            .child(div().flex_1())
                            .child(ui::text(div().text_color(c.muted), &t.text.meta).child(
                                format!("answered {} · #{}", when(&item.created_at), item.id),
                            )),
                    )
                    .child(labelled(
                        "YOU ASKED",
                        div()
                            .w_full()
                            .px(px(t.space.s14))
                            .py(px(t.space.s12))
                            .rounded(px(t.radius.popover))
                            .bg(c.field)
                            .border(px(t.size.hairline))
                            .border_color(c.line)
                            .child(authored(question, &look(&t.text.quote, 1.45), cx))
                            .into_any_element(),
                    ))
                    .child(labelled(
                        "ANSWER",
                        authored(answer, &body, cx).into_any_element(),
                    ))
                    .child(labelled(
                        "WHAT FOLLOWS",
                        ui::callout(ui::Callout::Follows, None, authored(action, &body, cx))
                            .into_any_element(),
                    ));
        }
    }
    let note = match item.content {
        ReportContent::Response { .. } => "authored answer · read-only",
        _ => "authored record · read-only",
    };
    let feed = pane.reports.feed.as_ref().unwrap_or(page);
    let listed = listed(pane, feed).iter().any(|listed| listed.id == item.id);
    let mut hints = vec![("esc", "back")];
    if !alone(pane, listed) {
        hints.push(("[ ]", "newer · older"));
    }
    if pane.conversation.is_some() {
        hints.push(("C", "conversation"));
    }
    let content = div()
        .size_full()
        .flex()
        .flex_col()
        .child(
            div()
                .id("report-document")
                .w_full()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .justify_center()
                .items_start()
                .px(px(t.space.s24))
                .pt(px(t.space.s18))
                .pb(px(t.space.s24))
                .child(column),
        )
        .child(ui::view_footer(&hints, note));
    reader_frame(pane, reader_toolbar(pane, page, item, cx), content, cx)
}

pub(super) fn body(pane: &ViewPane, page: &ReportPage, cx: &mut Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    if let Some(item) = &pane.reports.open {
        return reader(pane, page, item, cx);
    }
    let listed = listed(pane, page);
    let origin_key = pane
        .connection
        .as_ref()
        .map(|connection| seen::origin_key(connection.identity()));
    let mut column = div();
    let rows = |items: &[(&ReportItem, bool)], cx: &mut Context<ViewPane>| {
        let mut card = ui::group_card();
        for (index, (item, seen_revision)) in items.iter().enumerate() {
            let open = (*item).clone();
            let ago = since(epoch_seconds(&item.created_at));
            let id = SharedString::from(format!("report-{}", item.id));
            let row = match &item.content {
                ReportContent::Progress { status, sections } => {
                    let summary = if item.needs_owner() {
                        sections
                            .iter()
                            .find(|(name, _)| *name == "Blocker")
                            .map_or(item.title(), |(_, value)| value.text.as_str())
                    } else {
                        item.title()
                    };
                    ui::record_row(
                        id,
                        index == 0,
                        !*seen_revision,
                        mark(item, &pane.agents).unwrap_or_else(|| div()),
                        item.author.clone(),
                        line(summary),
                        state_tag(item, status),
                        ago,
                    )
                }
                ReportContent::Response {
                    question,
                    answer,
                    superseded_by,
                    ..
                } => ui::question_row(
                    id,
                    index == 0,
                    !*seen_revision,
                    item.author.clone(),
                    line(question),
                    line(answer),
                    superseded_by.map(|id| ui::tag(format!("corrected · #{id}"), ui::Tone::Tag)),
                    ago,
                ),
                ReportContent::Document(_) => unreachable!("documents are on a shelf"),
            };
            card =
                card.child(row.on_click(
                    cx.listener(move |pane, _, _, cx| open_record(pane, open.clone(), cx)),
                ));
        }
        card
    };
    match pane.reports.query {
        ReportQuery::Latest(_) => {
            column = column.child(ui::group_label(
                div()
                    .text_color(c.text_2)
                    .font_weight(t.text.row_selected.weight())
                    .child("Waiting on you"),
                "owner blockers from each agent's latest report",
            ));
            if listed.is_empty() {
                column = column.child(ui::group_note("Nothing is waiting on you on this page."));
            } else {
                let seen_flags: Vec<bool> = match origin_key.as_deref() {
                    Some(origin) => seen::lookup(origin, |seen| {
                        listed.iter().map(|item| seen.item(item).0).collect()
                    }),
                    None => vec![false; listed.len()],
                };
                let items: Vec<_> = listed.iter().copied().zip(seen_flags).collect();
                column = column.child(rows(&items, cx));
            }
        }
        ReportQuery::Documents(ref before, ref author) => {
            let (listed_pinned, unlisted_pinned) = match origin_key.as_deref() {
                Some(origin) => pins::lookup(origin, |pins| {
                    let listed_pinned: Vec<bool> = listed
                        .iter()
                        .map(|item| document(item).is_some_and(|m| pins.document(&m.document_id)))
                        .collect();
                    let unlisted_pinned: Vec<bool> = if before.is_none() {
                        pane.reports
                            .pinned
                            .iter()
                            .map(|metadata| pins.document(&metadata.document_id))
                            .collect()
                    } else {
                        Vec::new()
                    };
                    (listed_pinned, unlisted_pinned)
                }),
                None => (vec![false; listed.len()], Vec::new()),
            };
            // Pinned documents lead the first page, wherever they are in
            // date order, and are left out of its date groups. Older pages
            // show them in place.
            let unlisted: Vec<ReportItem> = if before.is_none() {
                let listed_ids: std::collections::HashSet<&str> = listed
                    .iter()
                    .filter_map(|item| document(item).map(|m| m.document_id.as_str()))
                    .collect();
                pane.reports
                    .pinned
                    .iter()
                    .zip(unlisted_pinned)
                    .filter(|(_, is_pinned)| *is_pinned)
                    .map(|(metadata, _)| metadata)
                    .filter(|metadata| author.as_ref().is_none_or(|a| *a == metadata.author_id))
                    .filter(|metadata| {
                        pane.reports
                            .agent
                            .as_ref()
                            .is_none_or(|agent| metadata.agent_name.as_ref() == Some(agent))
                    })
                    .filter(|metadata| !listed_ids.contains(metadata.document_id.as_str()))
                    .map(|metadata| super::documents::item(metadata.clone()))
                    .collect()
            } else {
                Vec::new()
            };
            let (listed_seen, unlisted_seen) = match origin_key.as_deref() {
                Some(origin) => seen::lookup(origin, |seen| {
                    let listed_seen: Vec<(bool, bool)> =
                        listed.iter().map(|item| seen.item(item)).collect();
                    let unlisted_seen: Vec<(bool, bool)> =
                        unlisted.iter().map(|item| seen.item(item)).collect();
                    (listed_seen, unlisted_seen)
                }),
                None => (
                    vec![(false, false); listed.len()],
                    vec![(false, false); unlisted.len()],
                ),
            };
            let (mut top, dated): (Vec<(&ReportItem, bool, bool, bool)>, Vec<_>) = listed
                .iter()
                .copied()
                .zip(listed_pinned)
                .zip(listed_seen)
                .map(|((item, is_pinned), (seen_revision, known_thing))| {
                    (item, is_pinned, seen_revision, known_thing)
                })
                .partition(|(_, is_pinned, _, _)| before.is_none() && *is_pinned);
            top.extend(unlisted.iter().zip(unlisted_seen).map(
                |(item, (seen_revision, known_thing))| (item, true, seen_revision, known_thing),
            ));
            top.sort_by_key(|(item, ..)| std::cmp::Reverse(item.id));
            let now = agent_interface_roster::views::now() as f64;
            let (recent, earlier): (Vec<_>, Vec<_>) = dated.into_iter().partition(|(item, ..)| {
                epoch_seconds(&item.created_at).is_some_and(|at| now - at < 7.0 * 86_400.0)
            });
            for (name, note, items) in [
                ("Pinned", "kept at the top until you unpin them", top),
                ("This week", "latest revision of each document", recent),
                ("Earlier", "", earlier),
            ] {
                if items.is_empty() {
                    continue;
                }
                let count = items.len();
                let note = if note.is_empty() {
                    format!("{count} {}", plural(count, "document", "documents"))
                } else {
                    note.to_owned()
                };
                column = column.child(ui::group_label(
                    div()
                        .text_color(c.text_2)
                        .font_weight(t.text.row_selected.weight())
                        .child(name),
                    note,
                ));
                let mut shelf = ui::shelf();
                for (item, is_pinned, seen_revision, known_thing) in items {
                    let ReportContent::Document(metadata) = &item.content else {
                        continue;
                    };
                    let open = item.clone();
                    let mut tags = Vec::new();
                    if !seen_revision {
                        let label = if known_thing { "updated" } else { "new" };
                        tags.push(ui::tag(label, ui::Tone::Tag).into_any_element());
                    }
                    let pin = metadata.clone();
                    tags.push(
                        ui::pin_button(
                            SharedString::from(format!("document-pin-{}", item.id)),
                            is_pinned,
                        )
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(connection) = &pane.connection {
                                pins::toggle_document(connection.identity(), &pin, cx);
                            }
                        }))
                        .into_any_element(),
                    );
                    shelf = shelf.child(
                        ui::shelf_card(
                            SharedString::from(format!("document-{}", item.id)),
                            "file-text",
                            tags,
                            metadata.title.clone(),
                            metadata.author().to_owned(),
                            format!("{} ago", since(epoch_seconds(&item.created_at))),
                            format!("{} KB", metadata.content_bytes.div_ceil(1024)),
                        )
                        .on_click(
                            cx.listener(move |pane, _, _, cx| open_record(pane, open.clone(), cx)),
                        ),
                    );
                }
                column = column.child(shelf);
            }
            if listed.is_empty() && unlisted.is_empty() {
                column = column.child(ui::group_note("No documents on this page."));
            }
        }
        ReportQuery::Recent(_) | ReportQuery::Responses(_) => {
            let (one, many) = if matches!(pane.reports.query, ReportQuery::Responses(_)) {
                ("answer", "answers")
            } else {
                ("update", "updates")
            };
            let seen_flags: Vec<bool> = match origin_key.as_deref() {
                Some(origin) => seen::lookup(origin, |seen| {
                    listed.iter().map(|item| seen.item(item).0).collect()
                }),
                None => vec![false; listed.len()],
            };
            for (day, items) in by_day(listed.iter().copied().zip(seen_flags)) {
                column = column
                    .child(day_label(day, items.len(), plural(items.len(), one, many)))
                    .child(rows(&items, cx));
            }
            if listed.is_empty() {
                column = column.child(ui::group_note("No records on this page."));
            }
        }
    }
    let mut paging = div()
        .flex()
        .justify_center()
        .gap(px(t.space.s8))
        .pt(px(t.space.s14));
    if !pane.reports.previous.is_empty() {
        paging = paging.child(
            ui::chip("reports-previous", "Newer", false).on_click(cx.listener(|pane, _, _, cx| {
                if let Some(query) = pane.reports.previous.pop() {
                    pane.reports.query = query;
                    pane.refetch(true, cx);
                }
            })),
        );
    }
    if let Some(next) = page.next.clone() {
        paging = paging.child(
            ui::chip("reports-next", "Show older", false).on_click(cx.listener(
                move |pane, _, _, cx| {
                    pane.reports.previous.push(pane.reports.query.clone());
                    pane.reports.query = next.clone();
                    pane.refetch(true, cx);
                },
            )),
        );
    }
    let documents = matches!(pane.reports.query, ReportQuery::Documents(..));
    let note = match pane.reports.query {
        ReportQuery::Latest(_) => "latest authored owner blockers · age is not resolution",
        ReportQuery::Recent(_) => "authored progress reports · newest first · unread in bold",
        ReportQuery::Responses(_) => "your questions, newest answer first · unread in bold",
        ReportQuery::Documents(..) => "new and updated revisions are marked until you open them",
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(controls(pane, &page.agents, true, cx))
        .when(documents, |list| {
            list.children(additions::note(pane, Kind::Document))
        })
        .child(ui::grouped_page("reports-rows", column.child(paging)))
        .child(ui::view_footer(&[], note))
        .into_any_element()
}

/// The section bar, the agent filter and refresh.
pub(super) fn controls(
    pane: &ViewPane,
    agents: &[String],
    live: bool,
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let agent = pane.reports.agent.as_deref().unwrap_or(
        if matches!(pane.reports.query, ReportQuery::Documents(_, Some(_))) {
            "Selected author"
        } else if matches!(pane.reports.query, ReportQuery::Documents(..)) {
            "All authors"
        } else {
            "All agents"
        },
    );
    let records = pane.shown == Shown::Records;
    // Waiting on You has Open and History in place of the agent filter.
    let waiting = records
        && pane.reports.open.is_none()
        && matches!(pane.reports.query, ReportQuery::Latest(_));
    // Current plans filter by agent too; their list refreshes on its own.
    let by_agent = (records && !waiting) || pane.shown == Shown::Plans;
    let toolbar =
        ui::view_toolbar()
            .h_auto()
            .min_h(px(t.size.view_bar))
            .py(px(t.space.s6))
            .flex_wrap()
            .child(bar(pane, cx))
            .child(div().flex_1())
            .when(live && !waiting, |toolbar| toolbar.child(ui::live_note()))
            .when(waiting, |toolbar| {
                let history = pane.reports.waiting.history;
                toolbar.child(
                    ui::segments()
                        .child(
                            ui::segment("waiting-open", "Open", !history).on_click(cx.listener(
                                |pane, _, _, cx| {
                                    pane.reports.waiting.show_history(false);
                                    pane.refetch(true, cx);
                                },
                            )),
                        )
                        .child(ui::segment("waiting-history", "History", history).on_click(
                            cx.listener(|pane, _, _, cx| {
                                pane.reports.waiting.show_history(true);
                                pane.refetch(true, cx);
                            }),
                        )),
                )
            })
            .when(by_agent, |toolbar| {
                toolbar.child(
                    ui::chip("reports-agent", "", pane.reports.agent.is_some())
                        .gap(px(t.space.s6))
                        .child(ui::icon("user", t.size.icon - 2.0, c.muted))
                        .child(agent.to_owned())
                        .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted))
                        .on_click(cx.listener(|pane, _, _, cx| {
                            pane.reports.choosing_agent = !pane.reports.choosing_agent;
                            cx.notify();
                        })),
                )
            })
            .when(pane.shown == Shown::Sheets, |toolbar| {
                toolbar.child(ui::icon_button("sheets-refresh", "refresh-cw").on_click(
                    cx.listener(|pane, _, _, cx| {
                        if let Some(sheets) = &pane.sheets {
                            sheets.update(cx, |sheets, cx| sheets.refresh(cx));
                        }
                    }),
                ))
            })
            .when(
                records && matches!(pane.reports.query, ReportQuery::Documents(..)),
                |toolbar| toolbar.children(additions::button(pane, Kind::Document, cx)),
            )
            .when(records, |toolbar| {
                toolbar.child(ui::icon_button("reports-refresh", "refresh-cw").on_click(
                    cx.listener(|pane, _, _, cx| {
                        pane.reports.query = first(&pane.reports.query);
                        pane.reports.previous.clear();
                        pane.reports.waiting.newest_page();
                        pane.refetch(true, cx);
                    }),
                ))
            });
    let mut agent_choices = div().flex().flex_col().flex_shrink_0();
    if pane.reports.choosing_agent && by_agent {
        if let Some(search) = &pane.search {
            agent_choices = agent_choices.child(
                ui::view_toolbar()
                    .gap(px(t.space.s8))
                    .child(ui::text(div().text_color(c.muted), &t.text.meta).child("Find agent"))
                    .child(div().flex_1().min_w_0().child(search.clone())),
            );
        }
        let mut choices = div()
            .id("report-agents")
            .max_h(px(180.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .px(px(t.space.s12));
        let filter = pane.query.trim().to_lowercase();
        for agent in std::iter::once(None).chain(
            agents
                .iter()
                .filter(|name| name.to_lowercase().contains(&filter))
                .cloned()
                .map(Some),
        ) {
            let name = agent.as_deref().unwrap_or("All agents");
            choices = choices.child(
                ui::row(
                    SharedString::from(format!("reports-agent-{name}")),
                    pane.reports.agent == agent,
                )
                .flex_shrink_0()
                .child(name.to_owned())
                .on_click(cx.listener(move |pane, _, _, cx| {
                    pane.reports.select_agent(agent.clone());
                    pane.query.clear();
                    if let Some(search) = &pane.search {
                        search.update(cx, |field, cx| field.clear(cx));
                    }
                    pane.refetch(true, cx);
                })),
            );
        }
        agent_choices = agent_choices.child(choices);
    }
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .child(toolbar)
        .child(agent_choices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_pane_opens_on_waiting_and_closes_the_agent_list_once() {
        let mut state = State::default();
        assert_eq!(state.query, ReportQuery::Latest(None));
        assert!(!state.dismiss_agents());
        state.choosing_agent = true;
        assert!(state.dismiss_agents());
        assert!(!state.dismiss_agents());
    }

    #[test]
    fn active_report_uses_live_agent_state_even_while_the_record_stays_open() {
        let mut item = ReportItem {
            id: 1,
            author: "worker".into(),
            author_id: None,
            registered: true,
            created_at: String::new(),
            conversation_id: None,
            content: ReportContent::Progress {
                status: "active".into(),
                sections: vec![],
            },
        };
        let agents = crate::desktop::agent_status::LiveAgents::default();
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update(br#"{"items":[{"name":"worker","state":"busy"}]}"#);
        agents.update(snapshot.clone());
        assert_eq!(current_state(&item, &agents), ui::AgentState::Working);
        snapshot.update(br#"{"items":[{"name":"worker","state":"offline"}]}"#);
        agents.update(snapshot.clone());
        assert_eq!(current_state(&item, &agents), ui::AgentState::Offline);
        assert!(
            matches!(&item.content, ReportContent::Progress { status, .. } if status == "active")
        );
        snapshot.unavailable();
        snapshot.observed_at =
            std::time::Instant::now().checked_sub(crate::desktop::agent_status::TOLERANCE);
        agents.update(snapshot);
        assert_eq!(current_state(&item, &agents), ui::AgentState::Unavailable);
        item.registered = false;
        assert_eq!(current_state(&item, &agents), ui::AgentState::Unknown);
    }

    #[test]
    fn an_open_answer_keeps_its_text_but_observes_a_correction() {
        let item = |answer: &str, superseded_by| ReportItem {
            id: 7,
            author: "worker".into(),
            author_id: None,
            registered: false,
            created_at: "2026-10-24T10:00:00Z".into(),
            conversation_id: None,
            content: ReportContent::Response {
                question: "What happened?".into(),
                answer: answer.into(),
                action: "Read the result.".into(),
                superseded_by,
            },
        };
        let mut state = State {
            open: Some(item("Original answer", None)),
            ..State::default()
        };
        state.observe(&ReportPage {
            items: vec![item("A different body", Some(9))],
            next: None,
            agents: Vec::new(),
            runtimes: Default::default(),
        });
        let open = state.open.unwrap();
        assert!(matches!(
            open.content,
            ReportContent::Response {
                superseded_by: Some(9),
                ..
            }
        ));
        assert!(
            matches!(open.content, ReportContent::Response { answer, .. } if answer == "Original answer")
        );
    }

    #[test]
    fn an_open_answer_keeps_the_list_it_was_chosen_from() {
        let item = |id| ReportItem {
            id,
            author: "worker".into(),
            author_id: None,
            registered: false,
            created_at: "2026-10-24T10:00:00Z".into(),
            conversation_id: None,
            content: ReportContent::Response {
                question: "What happened?".into(),
                answer: "It worked.".into(),
                action: "Nothing.".into(),
                superseded_by: None,
            },
        };
        let page = |ids: &[u64]| ReportPage {
            items: ids.iter().map(|id| item(*id)).collect(),
            next: None,
            agents: Vec::new(),
            runtimes: Default::default(),
        };
        let mut state = State::default();
        state.observe(&page(&[3, 2, 1]));
        state.open = Some(item(2));
        state.observe(&page(&[2]));
        assert_eq!(state.feed.unwrap().items.len(), 3);
    }

    #[test]
    fn an_open_record_keeps_the_runtimes_its_feed_read() {
        let page = |runtime: &str| ReportPage {
            items: Vec::new(),
            next: None,
            agents: vec!["worker".into()],
            runtimes: [("worker".into(), runtime.into())].into(),
        };
        let mut state = State::default();
        state.observe(&page("codex"));
        state.open = Some(ReportItem {
            id: 1,
            author: "worker".into(),
            author_id: None,
            registered: true,
            created_at: String::new(),
            conversation_id: None,
            content: ReportContent::Response {
                question: String::new(),
                answer: String::new(),
                action: String::new(),
                superseded_by: None,
            },
        });
        // The name was re-registered to another agent while the record was open.
        state.observe(&page("claude"));
        assert_eq!(state.runtimes["worker"], "codex");
        // Closed again, a read whose roster failed leaves no runtime to show.
        state.open = None;
        state.observe(&ReportPage {
            runtimes: Default::default(),
            ..page("claude")
        });
        assert!(state.runtimes.is_empty());
    }

    #[test]
    fn a_correction_asked_for_by_number_opens_when_it_arrives() {
        let answer = |id| ReportItem {
            id,
            author: "worker".into(),
            author_id: None,
            registered: true,
            created_at: String::new(),
            conversation_id: None,
            content: ReportContent::Response {
                question: String::new(),
                answer: String::new(),
                action: String::new(),
                superseded_by: None,
            },
        };
        let page = |id| ReportPage {
            items: vec![answer(id)],
            next: None,
            agents: Vec::new(),
            runtimes: Default::default(),
        };
        let mut state = State {
            open: Some(answer(7)),
            opening: Some((7, 9)),
            ..State::default()
        };
        // A read of the answer still open does not end the wait.
        state.observe(&page(7));
        assert_eq!(state.pending_correction(), Some(9));
        state.observe(&page(9));
        assert_eq!((state.open.as_ref().unwrap().id, state.opening), (9, None));
        // Leaving the answer first lets the correction lapse.
        state.opening = Some((9, 11));
        state.open = None;
        assert_eq!(state.pending_correction(), None);
        state.observe(&page(11));
        assert!(state.open.is_none() && state.opening.is_none());
    }

    #[test]
    fn a_link_names_its_site_and_where_on_it() {
        assert_eq!(
            place("https://github.com/example/project/issues/516"),
            "github.com · issues/516"
        );
        assert_eq!(place("https://www.example.com/"), "example.com");
        assert_eq!(place("https://example.com/docs"), "example.com · docs");
        assert!(web("https://example.com") && !web("file:///etc/passwd"));
    }

    #[test]
    fn changing_agent_restarts_the_current_feed() {
        let mut state = State {
            query: ReportQuery::Responses(Some(7)),
            previous: vec![ReportQuery::Responses(None)],
            choosing_agent: true,
            ..State::default()
        };
        state.select_agent(Some("worker".into()));
        assert_eq!(state.query, ReportQuery::Responses(None));
        assert_eq!(state.agent.as_deref(), Some("worker"));
        assert!(state.previous.is_empty());
        assert!(!state.choosing_agent);
        state.select_agent(None);
        assert!(state.agent.is_none());
    }
}
