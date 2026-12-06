//! Read authored answers and documents in the same native pane as other views.

use agent_interface_roster::views::{
    ReportContent, ReportItem, ReportPage, ReportQuery, epoch_seconds,
};
use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};

use super::{Shown, ViewPane, clock::Local, markdown, seen};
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
    /// The Responses inbox's tab, open response and Undo.
    pub(super) inbox: super::inbox::State,
    /// Pinned documents not on the Documents list's first page, as last read.
    pub(super) pinned: Vec<agent_interface_roster::views::DocumentMetadata>,
    /// The check reading those, by number; a new list read drops it.
    pub(super) pin_check: Option<u64>,
    pub(super) pin_checks: u64,
    /// A pin check requested while one was in flight, replayed on completion
    /// while the visible Documents list is still shown.
    pub(super) pin_check_again: bool,
    /// The Documents list's filters and sort; its search is the pane's.
    pub(super) list: super::listing::Filter,
    /// The width the Documents cards were last drawn at.
    pub(super) width: super::listing::Width,
    /// The document archived last, and its title, while Undo is offered.
    pub(super) undo: Option<(String, String)>,
    /// Counts archives, so each Undo offer ends on its own timer.
    pub(super) undo_serial: u64,
    /// Keeps the Documents item the keyboard is on in sight.
    pub(super) reveal: super::listing::Reveal,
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
        self.inbox.leave_page();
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
        ReportQuery::Waiting => ReportQuery::Waiting,
        ReportQuery::Responses(_) => ReportQuery::Responses(None),
        ReportQuery::Documents(_, author) => ReportQuery::Documents(None, author.clone()),
    }
}

/// A record feed's name and the first page it reads.
type Feed = (&'static str, fn() -> ReportQuery);

/// The record feeds among the workspace views, in the bar's order.
const FEEDS: [Feed; 3] = [
    ("Waiting on You", || ReportQuery::Waiting),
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
        ui::choice_pill(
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
        div()
            .flex()
            .flex_wrap()
            .min_w_0()
            .gap(px(t.space.s2))
            .child(feed(0, cx))
            .child(feed(1, cx))
            .child(
                ui::choice_pill("reports-Plans", "Plans", pane.shown == Shown::Plans)
                    .on_click(cx.listener(|pane, _, _, cx| pane.show_plans(cx))),
            )
            .child(feed(2, cx))
            .child(
                ui::choice_pill("reports-Sheets", "Sheets", pane.shown == Shown::Sheets)
                    .on_click(cx.listener(|pane, _, window, cx| pane.show_sheets(window, cx))),
            )
            .into_any_element()
    };
    div()
        .flex()
        .min_w_0()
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
                .h(px(t.size.chip - t.space.s4))
                .bg(ui::rule_strong()),
        )
        .child(place)
}

/// How far the bar reaches across its pane.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reach {
    /// The views' centred column, over a list or a plan drawn in it.
    Column,
    /// The pane's two edges, over something opened that fills the pane, such
    /// as a document or a workbook, whose own toolbar is the second row.
    Pane,
}

/// The frame of the bar: one row with a rule under it across the pane. The
/// leave button's glyph and the last control stand on the two edges of what
/// is under the bar: the views' centred column, or the second row's own
/// margins when what is open fills the pane.
fn bar_frame(row: gpui::Div, reach: Reach) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    // The leave button overhangs the edge by its own inset.
    let inset = (t.size.icon_button - t.size.icon) / 2.0;
    let (width, margin) = match reach {
        Reach::Column => (Some(t.size.list_width), t.space.s24),
        Reach::Pane => (None, t.space.s12),
    };
    div()
        .flex()
        .flex_shrink_0()
        .justify_center()
        .border_b(px(t.size.hairline))
        .border_color(ui::rule())
        .child(ui::text(
            row.flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(t.space.s8))
                .gap_y(px(t.space.s6))
                .w_full()
                .when_some(width, |row, width| row.max_w(px(width)))
                .min_h(px(t.size.view_bar))
                .py(px(t.space.s6))
                .pl(px(margin - inset))
                .pr(px(margin))
                .text_color(c.muted),
            &t.text.status,
        ))
}

/// The bar alone, over something opened from a view, such as a record or a
/// workbook; that thing's own toolbar follows as the second row.
fn top_bar(pane: &ViewPane, reach: Reach, cx: &mut Context<ViewPane>) -> gpui::Div {
    bar_frame(div().child(bar(pane, cx)), reach)
}

/// A section with its own view, such as Sheets: the same bar above it.
pub(super) fn section_frame(
    pane: &ViewPane,
    section: impl IntoElement,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(controls(pane, &pane.reports.agents, false, cx))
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

/// Something opened from a section, such as a plan or a workbook: the bar
/// reaching as far as what is under it, its own toolbar under it (or none
/// when the content draws its own), and the content.
pub(super) fn plain_frame(
    pane: &ViewPane,
    reach: Reach,
    toolbar: Option<gpui::Div>,
    content: impl IntoElement,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(top_bar(pane, reach, cx))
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
    controls(pane, &pane.reports.agents, true, cx)
}

/// "Today 14:32", "Mon 27 Oct 09:05".
pub(super) fn when(created_at: &str) -> String {
    let local = epoch_seconds(created_at).and_then(Local::at);
    match (local, Local::now()) {
        (Some(local), Some(now)) => format!("{} {}", local.day_name(&now), local.time()),
        _ => created_at.to_owned(),
    }
}

pub(super) fn open_record(pane: &mut ViewPane, item: ReportItem, cx: &mut Context<ViewPane>) {
    pane.reports.dismiss_agents();
    pane.reports.undo = None;
    if let Some(connection) = &pane.connection {
        seen::mark(&item, connection.identity(), cx);
    }
    super::documents::select(&mut pane.documents, &mut pane.reports, item);
    pane.refetch(false, cx);
    super::documents::watch_unread(pane, cx);
}

/// The records of `page` a reader can step through, in list order: none
/// over Waiting on You, which lists decisions rather than records.
pub(super) fn listed<'a>(pane: &ViewPane, page: &'a ReportPage) -> Vec<&'a ReportItem> {
    if pane.reports.query == ReportQuery::Waiting {
        return Vec::new();
    }
    page.items.iter().collect()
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
        // The record fills the pane, and so do the two rows over it.
        .child(top_bar(pane, Reach::Pane, cx))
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

/// Whether the open record stands alone, `listed` saying whether it is in
/// the list read for it: one opened from Interactions, or over Waiting on
/// You, which lists no records. It has no list to move through, and none of
/// its author's records to show.
fn alone(pane: &ViewPane, listed: bool) -> bool {
    pane.from_interactions || (!listed && pane.reports.query == ReportQuery::Waiting)
}

/// An open answer, read-only, with its conversation beside it.
fn reader(
    pane: &ViewPane,
    page: &ReportPage,
    item: &ReportItem,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    // The board's reading styles: body text and the person's question; each
    // paragraph 8 px apart.
    let look = |style, line_height| markdown::Look {
        style,
        color: c.text,
        line_height,
        gap: t.space.s8,
        compact: false,
        quiet_head: false,
    };
    let body = look(&t.text.doc_body, 1.55);
    let authored = |text: &str, look: &markdown::Look, cx: &mut Context<ViewPane>| {
        markdown::render_in(&markdown::authored(text), look, pane, cx)
    };
    let mut column = ui::reader_column().gap(px(t.space.s16));
    match &item.content {
        ReportContent::Document(_) => unreachable!("document has an isolated reader"),
        ReportContent::Response {
            question,
            answer,
            action,
            superseded_by,
            blocks,
            ..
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
                            .border_color(ui::rule())
                            .child(authored(question, &look(&t.text.quote, 1.45), cx))
                            .into_any_element(),
                    ))
                    .child(labelled(
                        "ANSWER",
                        // As the inbox draws it: its blocks when it has them.
                        super::inbox::answer(pane, answer, blocks, cx).into_any_element(),
                    ))
                    .child(labelled(
                        "WHAT FOLLOWS",
                        ui::callout(ui::Callout::Follows, None, authored(action, &body, cx))
                            .into_any_element(),
                    ));
        }
    }
    let note = "authored answer · read-only";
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

pub(super) fn body(
    pane: &ViewPane,
    page: &ReportPage,
    window: &gpui::Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    if let Some(item) = &pane.reports.open {
        return reader(pane, page, item, cx);
    }
    if matches!(pane.reports.query, ReportQuery::Documents(..)) {
        return super::document_list::body(pane, page, window, cx);
    }
    if matches!(pane.reports.query, ReportQuery::Responses(_)) {
        return super::inbox::body(pane, page, window, cx);
    }
    // Waiting on You reads decisions, not records: a page of records read
    // for it has nothing to list.
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(controls(pane, &page.agents, false, cx))
        .into_any_element()
}

/// The bar with a view's own controls at its right: Open and History for
/// Waiting on You, the agent filter for Responses. `retry` adds the button
/// that reads again, for a pane that has nothing to show yet.
pub(super) fn controls(
    pane: &ViewPane,
    agents: &[String],
    retry: bool,
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let agent = pane.reports.agent.as_deref().unwrap_or("All agents");
    let records = pane.shown == Shown::Records;
    // Waiting on You has Open and History in place of the agent filter.
    let waiting =
        records && pane.reports.open.is_none() && pane.reports.query == ReportQuery::Waiting;
    // Documents filter by agent in their own table.
    let documents = matches!(pane.reports.query, ReportQuery::Documents(..));
    let by_agent = records && !waiting && !documents;
    let toolbar = bar_frame(
        div()
            .child(bar(pane, cx))
            .child(div().flex_1())
            .when(waiting, |toolbar| {
                let history = pane.reports.waiting.history;
                toolbar.child(
                    ui::pill_group()
                        .child(ui::choice_pill("waiting-open", "Open", !history).on_click(
                            cx.listener(|pane, _, _, cx| {
                                pane.reports.waiting.show_history(false);
                                pane.refetch(true, cx);
                            }),
                        ))
                        .child(
                            ui::choice_pill("waiting-history", "History", history).on_click(
                                cx.listener(|pane, _, _, cx| {
                                    pane.reports.waiting.show_history(true);
                                    pane.refetch(true, cx);
                                }),
                            ),
                        ),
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
            .when(retry && records, |toolbar| {
                toolbar.child(ui::icon_button("reports-refresh", "refresh-cw").on_click(
                    cx.listener(|pane, _, _, cx| {
                        let newest = first(&pane.reports.query);
                        // Another page of responses: the one open is not on it.
                        if newest != pane.reports.query {
                            pane.reports.inbox.leave_page();
                        }
                        pane.reports.query = newest;
                        pane.reports.previous.clear();
                        pane.reports.waiting.newest_page();
                        pane.refetch(true, cx);
                    }),
                ))
            }),
        Reach::Column,
    );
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
        assert_eq!(state.query, ReportQuery::Waiting);
        assert!(!state.dismiss_agents());
        state.choosing_agent = true;
        assert!(state.dismiss_agents());
        assert!(!state.dismiss_agents());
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
                blocks: Vec::new(),
                part_of: None,
                began: None,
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
                blocks: Vec::new(),
                part_of: None,
                began: None,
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
                blocks: Vec::new(),
                part_of: None,
                began: None,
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
                blocks: Vec::new(),
                part_of: None,
                began: None,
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
