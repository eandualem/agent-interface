//! Drawing the reviews: the list's rows, one review in full, and the words
//! for how each ended.

use agent_interface_roster::profiles::reviews::{
    Detail, Finding, Review, Severity, State, Usage, Verdict, Verification,
};
use gpui::{AnyElement, Context, Div, SharedString, Stateful, Window, div, prelude::*, px};

use super::{Open, Reviews, Stopping};
use crate::desktop::{
    components::{self as ui, Tone},
    design::{colors, tokens},
    views::{
        Clock,
        accounts::runtime_label,
        clock, count, listing, markdown,
        selection::{self, row_text, text as selectable},
        since,
    },
};

/// How a review stands, in words, and the colour they are drawn in.
pub(super) struct Outcome {
    pub words: String,
    pub tone: Tone,
}

/// The one place that decides how a review reads, in the list and in full.
/// Only a completed review with a readable result can approve.
pub(super) fn outcome(review: &Review) -> Outcome {
    if review.state == State::Completed && review.captured {
        return Outcome {
            words: "Completed, its answer could not be read".into(),
            tone: Tone::Attention,
        };
    }
    let findings = match review.finding_count {
        0 => None,
        1 => Some("1 finding".to_owned()),
        count => Some(format!("{count} findings")),
    };
    let (words, tone) = match (review.state, review.verdict) {
        (State::Completed, Some(Verdict::Approve)) => (
            findings.map_or_else(
                || "Approved".into(),
                |findings| format!("Approved with {findings}"),
            ),
            Tone::Done,
        ),
        (State::Completed, Some(Verdict::RequestChanges)) => (
            findings.map_or_else(
                || "Changes requested".into(),
                |findings| format!("Changes requested, {findings}"),
            ),
            Tone::Attention,
        ),
        (State::Completed, Some(Verdict::Unknown)) => (
            "Completed with a verdict this version doesn't know".into(),
            Tone::Attention,
        ),
        (State::Completed, None) => ("Completed, no verdict".into(), Tone::Attention),
        (State::Queued, _) => ("Queued".into(), Tone::Quiet),
        (State::Running, _) => ("Running".into(), Tone::Tag),
        (State::Failed, _) => ("Failed".into(), Tone::Attention),
        (State::Cancelled, _) => ("Stopped".into(), Tone::Plain),
        (State::Lost, _) => ("Lost, its end was not recorded".into(), Tone::Attention),
        (State::Unknown, _) => (
            "In a state this version doesn't know".into(),
            Tone::Attention,
        ),
    };
    Outcome { words, tone }
}

/// What was reviewed: the commits once resolved, else the names asked for.
fn commits(review: &Review) -> String {
    let short = |commit: &str| commit.chars().take(7).collect::<String>();
    match (&review.base, &review.head) {
        (Some(base), Some(head)) => {
            format!("{} ({}..{})", review.head_ref, short(base), short(head))
        }
        _ => format!("{} against {}", review.head_ref, review.base_ref),
    }
}

fn asker(review: &Review) -> &str {
    match review.requester.agent_id {
        Some(_) => &review.requester.name,
        None => "You",
    }
}

fn reviewer(review: &Review) -> String {
    format!(
        "{}, {}",
        runtime_label(&review.runtime),
        review.model.as_deref().unwrap_or("default model")
    )
}

fn usage(usage: Option<&Usage>) -> String {
    let Some(usage) = usage else {
        return "Not measured".into();
    };
    let reasoning = usage
        .reasoning_tokens
        .map(|tokens| format!(" ({} reasoning)", count(tokens)))
        .unwrap_or_default();
    format!(
        "{} tokens: {} uncached input, {} cache reads, {} cache writes, {} output{reasoning}",
        count(usage.total_tokens),
        count(usage.input_tokens),
        count(usage.cache_read_tokens),
        count(usage.cache_write_tokens),
        count(usage.output_tokens),
    )
}

fn severity(severity: Severity) -> (&'static str, Tone) {
    match severity {
        Severity::Critical => ("Critical", Tone::Attention),
        Severity::High => ("High", Tone::Attention),
        Severity::Medium => ("Medium", Tone::Plain),
        Severity::Low => ("Low", Tone::Quiet),
        Severity::Info => ("Info", Tone::Quiet),
        Severity::Unknown => ("Unknown severity", Tone::Plain),
    }
}

/// Where a finding is, as far as the reviewer said.
fn place(finding: &Finding) -> Option<String> {
    let file = finding.file.as_ref()?;
    Some(match finding.line {
        Some(line) => format!("{file}:{line}"),
        None => file.clone(),
    })
}

impl Render for Reviews {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        Clock::begin();
        let view = &*self;
        let drawn = selection::blocks(view, cx, |cx| match &view.open {
            Some(open) => detail(view, open, cx),
            None => list(view, cx),
        });
        self.clock.end(self.visible.clone(), cx);
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(ui::quick_header("Reviews"))
            .child(drawn)
            .child(selection::events(cx))
    }
}

/// What a read that failed leaves: the words, and a way to read again.
fn failed(
    view: &Reviews,
    id: &'static str,
    words: &str,
    again: fn(&mut Reviews, &mut Context<Reviews>),
    cx: &mut Context<Reviews>,
) -> Div {
    ui::notice_with(
        "triangle-alert",
        selectable(view, words, cx),
        Some(
            div()
                .id(id)
                .child("Try again")
                .on_click(cx.listener(move |view, _, _, cx| again(view, cx))),
        ),
    )
}

fn list(view: &Reviews, cx: &mut Context<Reviews>) -> AnyElement {
    let t = tokens();
    let mut column = div().gap(px(t.space.s10)).pt(px(t.space.s10));
    let items = view.list.as_ref().map(|list| list.items.as_slice());
    if let Some(error) = view.list_error {
        let words = match items {
            Some([_, ..]) => format!("{error} These reviews may be out of date."),
            _ => format!("The reviews could not be read. {error}"),
        };
        column = column.child(failed(view, "reviews-again", &words, Reviews::read_all, cx));
    }
    match items {
        None if view.list_error.is_none() => {
            column = column.child(ui::group_note("Reading the reviews…"));
        }
        Some([]) if view.list_error.is_none() => {
            column = column.child(
                listing::empty(
                    "No reviews yet",
                    "Each independent review stays here with its verdict and findings.",
                )
                .debug_selector(|| "reviews-none".into()),
            );
        }
        None | Some([]) => {}
        Some(items) => {
            let mut card = ui::group_card();
            for (at, review) in items.iter().enumerate() {
                card = card.child(row(view, review, at == 0, cx));
            }
            column = column.child(card);
        }
    }
    if let Some(error) = view.older_error {
        let words = format!("The older reviews could not be read. {error}");
        column = column.child(failed(
            view,
            "reviews-older-again",
            &words,
            Reviews::read_older,
            cx,
        ));
    } else if view
        .list
        .as_ref()
        .is_some_and(|list| list.next_before.is_some())
    {
        column = column.child(
            div().flex().justify_center().child(
                ui::chip("reviews-older", "Show older", false)
                    .debug_selector(|| "reviews-older".into())
                    .on_click(cx.listener(|view, _, _, cx| view.read_older(cx))),
            ),
        );
    }
    ui::grouped_page("reviews-page", column).into_any_element()
}

/// How a review stands, as its row and its record draw it.
fn outcome_tag(view: &Reviews, review: &Review, cx: &Context<Reviews>) -> Div {
    let Outcome { words, tone } = outcome(review);
    ui::tag_with(row_text(view, &words, cx), tone)
}

fn row(view: &Reviews, review: &Review, first: bool, cx: &mut Context<Reviews>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let cut = || {
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
    };
    let opened = review.clone();
    div()
        .id(SharedString::from(format!("review-{}", review.review_id)))
        .debug_selector(|| format!("review-{}", review.review_id))
        .flex()
        .flex_col()
        .gap(px(t.space.s4))
        .px(px(t.space.s14))
        .py(px(t.space.s10))
        .when(!first, |el| {
            el.border_t(px(t.size.hairline)).border_color(c.line)
        })
        .cursor_pointer()
        .hover(|el| el.bg(colors().hover))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    ui::text(cut().flex_1().text_color(c.text), &t.text.row_selected)
                        .child(row_text(view, &review.repository, cx)),
                )
                .child(outcome_tag(view, review, cx))
                .child(
                    ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta)
                        .child(since(clock::epoch(&review.requested_at))),
                ),
        )
        .child(
            ui::text(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s12))
                    .text_color(c.muted),
                &t.text.status,
            )
            .child(cut().flex_1().child(row_text(view, &commits(review), cx)))
            .child(cut().child(row_text(view, &format!("Asked by {}", asker(review)), cx)))
            .child(cut().child(row_text(view, &reviewer(review), cx))),
        )
        .on_click(cx.listener(move |view, event, _, cx| {
            if !view.selection.borrow().dragged(event) {
                view.open(opened.clone(), cx);
            }
        }))
}

/// The review's Stop, which asks for a confirm in its place.
fn stop_control(view: &Reviews, cx: &mut Context<Reviews>) -> Div {
    let (t, c) = (tokens(), colors());
    let controls = div()
        .ml_auto()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s10));
    match view.stopping() {
        Some(Stopping::Confirming) => controls
            .child(
                ui::link(div().id("review-stop-confirm"))
                    .debug_selector(|| "review-stop-confirm".into())
                    .text_color(c.attention_text)
                    .child("Stop review")
                    .on_click(cx.listener(|view, _, _, cx| view.stop(cx))),
            )
            .child(
                ui::link(div().id("review-stop-keep"))
                    .debug_selector(|| "review-stop-keep".into())
                    .child("Keep")
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.keep_running();
                        cx.notify();
                    })),
            ),
        Some(Stopping::Sending) => controls.child("Stopping…"),
        _ => controls.child(
            ui::link(div().id("review-stop"))
                .debug_selector(|| "review-stop".into())
                .child("Stop")
                .on_click(cx.listener(|view, _, _, cx| view.ask_stop(cx))),
        ),
    }
}

/// What came of asking the review to stop.
fn stop_words(stopping: Option<&Stopping>) -> Option<String> {
    match stopping? {
        Stopping::Refused(message) => Some(format!("The review was not stopped. {message}")),
        Stopping::Asked => {
            Some("The review was asked to stop and is still reported as not ended.".into())
        }
        Stopping::Unconfirmed => Some(
            "Whether the review was stopped could not be confirmed. Its state here is as last read."
                .into(),
        ),
        Stopping::Confirming | Stopping::Sending => None,
    }
}

fn detail(view: &Reviews, open: &Open, cx: &mut Context<Reviews>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let review = open.review();
    let active = review.state.active();
    let bar = ui::view_toolbar()
        .child(
            ui::back_button("review-back", "Reviews")
                .on_click(cx.listener(|view, _, _, cx| view.close(cx))),
        )
        .when(active, |bar| bar.child(stop_control(view, cx)));
    let mut column = div().gap(px(t.space.s16)).pt(px(t.space.s10)).child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(t.space.s10))
            .child(
                ui::text(div().min_w_0().text_color(c.text), &t.text.group_title)
                    .child(selectable(view, &review.repository, cx)),
            )
            .child(outcome_tag(view, review, cx)),
    );
    if let Some(error) = open.error {
        let words = match open.detail {
            Some(_) => format!("{error} This review may be out of date."),
            None => format!("This review could not be read. {error}"),
        };
        column = column.child(failed(view, "review-again", &words, Reviews::read_open, cx));
    }
    if let Some(words) = stop_words(view.stopping()) {
        column = column.child(ui::notice_with("info", selectable(view, &words, cx), None));
    }
    if let Some(failure) = &review.failure {
        column = column.child(ui::callout(
            ui::Callout::Attention,
            Some("WHY IT FAILED"),
            selectable(view, failure, cx),
        ));
    }
    column = column.child(facts(view, review, cx));
    column = match &open.detail {
        Some(detail) => found(view, detail, column, cx),
        None if open.error.is_none() => {
            column.child(ui::group_note("Reading what the reviewer found…"))
        }
        None => column,
    };
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(bar)
        .child(ui::grouped_page("review-page", column))
        .into_any_element()
}

fn facts(view: &Reviews, review: &Review, cx: &mut Context<Reviews>) -> Div {
    let mut reviewer = reviewer(review);
    if let Some(effort) = &review.effort {
        reviewer.push_str(&format!(", {effort} effort"));
    }
    let policy = review.policy.version_id.as_ref().map_or_else(
        || "Version not recorded".into(),
        |version| format!("Version {version}"),
    );
    let checks = match review.verification {
        Verification::Static => "Told not to run them",
        Verification::Development => "Allowed",
        Verification::Unknown => "Not known to this version",
    };
    let mut card = ui::info_card();
    for (label, value) in [
        ("Commits", commits(review).as_str()),
        ("Asked by", asker(review)),
        ("Reviewer", reviewer.as_str()),
        ("Review policy", policy.as_str()),
        ("Tests and types", checks),
        ("Usage", usage(review.usage.as_ref()).as_str()),
    ] {
        card = card.child(ui::fact(label, selectable(view, value, cx)));
    }
    card
}

/// What the reviewer was told and gave back.
fn found(view: &Reviews, detail: &Detail, mut column: Div, cx: &mut Context<Reviews>) -> Div {
    let (t, c) = (tokens(), colors());
    let section = |label: &'static str, body: AnyElement| {
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .child(ui::reader_label(label))
            .child(body)
    };
    let prose = |text: &str, cx: &mut Context<Reviews>| {
        markdown::render(&markdown::authored(text), view, cx).into_any_element()
    };
    let quiet = |words: &'static str, cx: &mut Context<Reviews>| {
        ui::text(div().text_color(c.muted), &t.text.row)
            .child(selectable(view, words, cx))
            .into_any_element()
    };
    if detail.review.captured {
        if let Some(error) = &detail.parse_error {
            column = column.child(ui::callout(
                ui::Callout::Attention,
                None,
                selectable(view, error, cx),
            ));
        }
        if let Some(answer) = &detail.summary {
            let text = ui::text(div().text_color(c.text), &t.text.doc_body)
                .child(selectable(view, answer, cx));
            column = column.child(section("ANSWER", text.into_any_element()));
        }
    } else {
        let summary = match &detail.summary {
            Some(summary) => prose(summary, cx),
            None => quiet("None recorded.", cx),
        };
        column = column.child(section("SUMMARY", summary));
        let findings =
            if detail.findings.is_empty() {
                quiet("None recorded.", cx)
            } else {
                let mut cards = div().flex().flex_col().gap(px(t.space.s10));
                for finding in &detail.findings {
                    let (label, tone) = severity(finding.severity);
                    cards =
                        cards.child(
                            ui::info_card()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(t.space.s8))
                                        .child(ui::tag_with(selectable(view, label, cx), tone))
                                        .child(
                                            ui::text(
                                                div().flex_1().min_w_0().text_color(c.text),
                                                &t.text.row_selected,
                                            )
                                            .child(selectable(view, &finding.title, cx)),
                                        ),
                                )
                                .children(place(finding).map(|place| {
                                    ui::mono_with(selectable(view, &place, cx)).text_color(c.muted)
                                }))
                                .child(prose(&finding.body, cx)),
                        );
                }
                cards.into_any_element()
            };
        column = column.child(section("FINDINGS", findings));
    }
    let instructions = match &detail.instructions {
        Some(instructions) => prose(instructions, cx),
        None => quiet("None besides the review policy.", cx),
    };
    column.child(section("INSTRUCTIONS", instructions))
}
