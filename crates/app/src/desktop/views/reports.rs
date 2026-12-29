//! Read authored answers and documents in the same native pane as other views.

#[cfg(test)]
mod idle;

use crate::desktop::components::Scrolling as _;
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
    /// Shared independently of the page, which can arrive first.
    pub(super) authors: Option<std::sync::Arc<agent_interface_roster::profiles::ResponseAuthors>>,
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
        self.waiting.drop_links();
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

    /// Responses offers configured agents even while loading, plus authors
    /// retained on the page. Documents has its own list of stable writer IDs.
    pub(super) fn choices(&mut self, page: Option<&ReportPage>) {
        self.agents.clear();
        if matches!(self.query, ReportQuery::Responses(_)) {
            if let Some(authors) = &self.authors {
                self.agents.extend_from_slice(&authors.names);
            }
            if let Some(page) = page {
                self.agents.extend_from_slice(&page.agents);
                self.agents.sort_unstable();
                self.agents.dedup();
            }
        }
    }

    /// Authored text is immutable; correction metadata can change after
    /// opening. Whether `page` changed anything the reader shows; each part
    /// is compared before it is copied, so an identical page copies nothing.
    pub fn observe(&mut self, page: &ReportPage) -> bool {
        let mut changed = false;
        let opening = self.pending_correction().map(|to| (self.open_id(), to));
        changed |= std::mem::replace(&mut self.opening, opening) != opening;
        if let Some(to) = self.pending_correction()
            && let Some(item) = page.items.iter().find(|item| item.id == to)
        {
            self.opening = None;
            self.open = Some(item.clone());
            return true;
        }
        // The roster may be newer than the page. Badges match the
        // registration that answered, independently of the filter names.
        if self.open.is_none() && self.feed.as_ref() != Some(page) {
            self.feed = Some(page.clone());
            changed = true;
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

/// A quick view's name, which its header leads with.
fn quick_title(pane: &ViewPane) -> &'static str {
    match (pane.shown, &pane.reports.query) {
        (Shown::Plans, _) => "Plans",
        (_, ReportQuery::Waiting) => "Decisions",
        _ => "Responses",
    }
}

/// The bar a workspace view shares, without the view's own controls: in a
/// pane, the button that leaves the view for the new-pane chooser, then the
/// documents and the sheets as tabs; a quick view, whose header names it,
/// says `about`, what waits there.
fn bar(pane: &ViewPane, about: Option<String>, cx: &mut Context<ViewPane>) -> gpui::Div {
    let t = tokens();
    if pane.quick {
        return div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .child(about.unwrap_or_default());
    }
    let documents =
        pane.shown == Shown::Records && matches!(pane.reports.query, ReportQuery::Documents(..));
    // One row, scrolled sideways in a narrow pane rather than wrapped.
    let place = div()
        .id("reports-views")
        .flex()
        .min_w_0()
        .overflow_x_scroll()
        .gap(px(t.space.s2))
        .child(
            tab("reports-Documents", "Documents", documents)
                .debug_selector(|| "reports-Documents".into())
                .on_click(cx.listener(|pane, _, _, cx| {
                    if pane.shown == Shown::Records
                        && matches!(pane.reports.query, ReportQuery::Documents(..))
                        && pane.reports.open.is_some()
                    {
                        pane.leave_reader(cx);
                    } else {
                        pane.show_records(ReportQuery::Documents(None, None), cx);
                    }
                })),
        )
        .child(
            tab("reports-Sheets", "Sheets", pane.shown == Shown::Sheets)
                .debug_selector(|| "reports-Sheets".into())
                .on_click(cx.listener(|pane, _, window, cx| {
                    if pane.shown == Shown::Sheets {
                        if let Some(sheets) = pane.sheets.clone()
                            && sheets.read(cx).is_open()
                        {
                            sheets.update(cx, |s, cx| {
                                s.focus(window, cx);
                                s.back(cx);
                            });
                        }
                    } else {
                        pane.show_sheets(window, cx);
                    }
                })),
        )
        .child(
            tab("reports-Code", "Code", pane.shown == Shown::Code)
                .debug_selector(|| "reports-Code".into())
                .on_click(cx.listener(|pane, _, window, cx| {
                    if pane.shown != Shown::Code {
                        pane.show_code(window, cx);
                    }
                })),
        )
        .child(
            tab("reports-Videos", "Videos", pane.shown == Shown::Videos)
                .debug_selector(|| "reports-Videos".into())
                .on_click(cx.listener(|pane, _, window, cx| {
                    if pane.shown != Shown::Videos {
                        pane.show_videos(window, cx);
                    }
                })),
        );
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
        .map(ui::keep_double_click)
}

/// Documents or Sheets in a pane's bar, `on` while it shows.
fn tab(id: &'static str, label: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.view_tab))
            .px(px(t.space.s10))
            .rounded(px(t.radius.tab))
            .whitespace_nowrap()
            .cursor_pointer(),
        if on {
            &t.text.row_selected
        } else {
            &t.text.row
        },
    )
    .text_color(if on { c.text } else { c.text_2 })
    .when(on, |el| el.bg(ui::wash(true)))
    // Registered when on too, so a tab turned off while unhovered keeps no
    // stale hover.
    .hover(move |el| el.bg(ui::wash(on)))
    .child(label)
}

/// How far the bar reaches across its pane.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reach {
    /// The pane's two edges at the lists' margins, over a list or an opened
    /// document or sheet.
    Column,
    /// The pane's two edges, over a reader whose own toolbar is the second row
    /// (such as a response reader).
    Pane,
}

/// The frame of the bar: one row with a rule under it across the pane. The
/// leave button and the last control stand at the lists' margins, or the
/// leave button's glyph on the second row's own margins when what is open
/// fills the pane. A quick view's bar is its header, led by its name: `quick`.
pub(super) fn bar_frame(row: gpui::Div, reach: Reach, quick: Option<&'static str>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    if let Some(title) = quick {
        return ui::quick_header(title).child(
            row.flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(t.space.s8)),
        );
    }
    // The leave button overhangs the edge by its own inset.
    let inset = (t.size.icon_button - t.size.icon) / 2.0;
    let (left, right) = match reach {
        Reach::Column => (t.space.s10, t.space.s14),
        Reach::Pane => (t.space.s12 - inset, t.space.s12),
    };
    div()
        .flex()
        .flex_shrink_0()
        .justify_center()
        .border_b(px(t.size.hairline))
        .border_color(ui::rule())
        .child(ui::text(
            row.debug_selector(|| "reports-bar".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(t.space.s8))
                .gap_y(px(t.space.s6))
                .w_full()
                .min_h(px(t.size.quick_header))
                .py(px(t.space.s6))
                .pl(px(left))
                .pr(px(right))
                .text_color(c.muted),
            &t.text.status,
        ))
}

/// The bar alone, over a reader whose own toolbar follows as the second row.
fn top_bar(pane: &ViewPane, reach: Reach, cx: &mut Context<ViewPane>) -> gpui::Div {
    let quick = pane.quick.then(|| quick_title(pane));
    bar_frame(div().child(bar(pane, None, cx)), reach, quick)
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

/// The centred workspace bar with an opened Document's or Sheet's controls
/// elevated onto its right edge, over `content`.
pub(super) fn column_bar_frame(
    pane: &ViewPane,
    controls: gpui::Div,
    content: impl IntoElement,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let header = div()
        .child(bar(pane, None, cx))
        .child(ui::keep_double_click(controls));
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(bar_frame(
            header,
            Reach::Column,
            pane.quick.then(|| quick_title(pane)),
        ))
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

/// A quick view's header saying `about` beside its name, with `controls`
/// at its end; then `under` it, such as a path, and the content.
pub(super) fn quick_frame(
    pane: &ViewPane,
    about: &str,
    controls: gpui::Div,
    content: impl IntoElement,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let header = div()
        .child(bar(pane, Some(about.to_owned()), cx))
        .child(div().flex_1())
        .child(controls);
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(bar_frame(header, Reach::Column, Some(quick_title(pane))))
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

/// "Today 14:32", "Mon 27 Oct 09:05".
pub(super) fn when(created_at: &str) -> String {
    let local = epoch_seconds(created_at).and_then(Local::at);
    match local {
        Some(local) => format!("{} {}", local.day_name(&Local::now()), local.time()),
        None => created_at.to_owned(),
    }
}

pub(super) fn open_record(pane: &mut ViewPane, item: ReportItem, cx: &mut Context<ViewPane>) {
    pane.reports.waiting.drop_links();
    pane.reports.dismiss_agents();
    pane.reports.undo = None;
    match &item.content {
        ReportContent::Response { .. } => super::inbox::mark_seen(pane, &item, cx),
        ReportContent::Document(_) => {
            if let Some(connection) = &pane.connection {
                seen::mark(&item, connection.identity(), cx);
            }
        }
    }
    let streamed = pane
        .connection
        .as_ref()
        .is_some_and(agent_interface_roster::profiles::Connection::document_streams_listed);
    pane.leave_videos(cx);
    super::documents::select(&mut pane.documents, &mut pane.reports, item, streamed);
    pane.refetch(false, cx);
    super::documents::watch_unread(pane, cx);
}

/// Open the newer (`by < 0`) or older record beside the open one.
pub(super) fn step(pane: &mut ViewPane, page: &ReportPage, by: isize, cx: &mut Context<ViewPane>) {
    let Some(open) = &pane.reports.open else {
        return;
    };
    let page = pane.reports.feed.clone().unwrap_or_else(|| page.clone());
    let Some(at) = page.items.iter().position(|item| item.id == open.id) else {
        return;
    };
    if let Some(item) = at
        .checked_add_signed(by)
        .and_then(|next| page.items.get(next))
    {
        open_record(pane, item.clone(), cx);
    }
}

/// A reader's frame: the header and toolbar across the top, then the record
/// with its footer.
pub(super) fn reader_frame(
    pane: &ViewPane,
    toolbar: gpui::Div,
    content: impl IntoElement,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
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
                .child(div().flex_1().min_w_0().flex().flex_col().child(content)),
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
    let listed = &page.items;
    let at = listed.iter().position(|listed| listed.id == item.id);
    let author = item.author.clone();
    // One opened from Interactions has no list to move through, and none of
    // its author's records to show.
    let alone = pane.from_interactions;
    let newer = at.is_some_and(|at| at > 0);
    let older = at.is_some_and(|at| at + 1 < listed.len());
    ui::view_toolbar()
        .child(
            ui::back_button(
                "reports-back",
                if pane.from_interactions {
                    "Interactions"
                } else {
                    "Responses"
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
                    ui::icon_button_if(newer, "reports-newer", "chevron-up")
                        .when(!newer, |el| el.opacity(0.35))
                        .on_click(cx.listener(|pane, _, _, cx| pane.step_record(-1, cx))),
                )
                .child(
                    ui::icon_button_if(older, "reports-older", "chevron-down")
                        .when(!older, |el| el.opacity(0.35))
                        .on_click(cx.listener(|pane, _, _, cx| pane.step_record(1, cx))),
                )
        })
}

/// The CLI the record's author runs in, while the provider resolves the
/// author to a current agent: a retained name may since belong to another.
fn runtime(pane: &ViewPane, item: &ReportItem) -> Option<gpui::Div> {
    if !item.registered {
        return None;
    }
    let runtime = pane
        .reports
        .authors
        .as_ref()?
        .runtimes
        .get(item.author_id.as_ref()?)?;
    (!runtime.is_empty()).then(|| ui::badge(runtime.clone()))
}

/// An open answer, read-only.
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
    let mut column =
        ui::reader_column()
            .gap(px(t.space.s16))
            .children(pane.reports.waiting.link_failure().map(|failure| {
                ui::notice_with(
                    "triangle-alert",
                    super::selection::text(pane, failure, cx),
                    None,
                )
            }));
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
                column = column.child(ui::notice_with(
                    "history",
                    super::selection::text(
                        pane,
                        &format!("{} published a correction to this answer.", item.author),
                        cx,
                    ),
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
    let mut hints = vec![("esc", "back")];
    if !pane.from_interactions {
        hints.push(("[ ]", "newer · older"));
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
                .scrolls_y()
                .flex()
                .justify_center()
                .items_start()
                .px(px(t.space.s24))
                .pt(px(t.space.s18))
                .pb(px(t.space.s24))
                .child(column),
        )
        .child(ui::view_footer(&hints, ""));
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
    super::inbox::body(pane, page, window, cx)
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
    controls_saying(pane, agents, retry, None, cx)
}

/// [`controls`], a quick view saying `about` beside its name.
pub(super) fn controls_saying(
    pane: &ViewPane,
    agents: &[String],
    retry: bool,
    about: Option<String>,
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
            .child(bar(pane, about, cx))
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
                let chosen = pane.reports.agent.clone();
                let icon = |name: &str| ui::icon(name, t.size.icon - 2.0, c.muted).flex_shrink_0();
                // At the narrowest pane a long agent's name gives way to
                // Close: it is cut short, and said whole on hover.
                let name = div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(agent.to_owned());
                toolbar.child(
                    ui::chip("reports-agent", "", chosen.is_some())
                        .flex_shrink(1.)
                        .min_w_0()
                        .gap(px(t.space.s6))
                        .child(icon("user"))
                        .child(name)
                        .child(icon("chevron-down"))
                        .when_some(chosen, |chip, chosen| {
                            chip.tooltip(move |_, cx| {
                                cx.new(|_| ui::Tip::new(chosen.clone())).into()
                            })
                        })
                        .on_click(cx.listener(|pane, _, _, cx| {
                            pane.reports.choosing_agent = !pane.reports.choosing_agent;
                            cx.notify();
                        })),
                )
            })
            .when(retry && records, |toolbar| {
                toolbar.child(
                    ui::icon_button("reports-refresh", "refresh-cw")
                        .on_click(cx.listener(|pane, _, _, cx| {
                            let newest = first(&pane.reports.query);
                            // Another page of responses: the one open is not on it.
                            if newest != pane.reports.query {
                                pane.reports.inbox.leave_page();
                            }
                            pane.reports.query = newest;
                            pane.reports.previous.clear();
                            pane.reports.waiting.newest_page();
                            pane.refetch(true, cx);
                        }))
                        .map(ui::keep_double_click),
                )
            }),
        Reach::Column,
        pane.quick.then(|| quick_title(pane)),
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
            .scrolls_y()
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
