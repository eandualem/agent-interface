//! Usage: tokens by agent, model or CLI over a recent range, as each CLI
//! recorded them. An agent row opens into its sessions.

use std::collections::{HashMap, HashSet};

use agent_interface_roster::views::{Range, Tokens, Usage, epoch_seconds};
use gpui::{AnyElement, Context, Rgba, SharedString, div, prelude::*, px, relative, uniform_list};

use super::{UsageBy, ViewPane, accounts::Tab, count, mono, since};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

#[derive(Clone)]
struct CachedSession {
    short_id: String,
    agent: String,
    subagent: bool,
    current: bool,
    first_seen: Option<f64>,
    models: String,
    tokens: u64,
    usd: Option<f64>,
    coverage: String,
}

#[derive(Clone)]
struct CachedRow {
    key: String,
    runtimes: String,
    models: String,
    sessions: Vec<CachedSession>,
    tokens: Tokens,
    usd: f64,
    priced: bool,
    coverage: String,
}

#[derive(Clone, Copy)]
enum TableRow {
    Group(usize),
    Session(usize, usize),
    Unmeasured(usize),
}

pub(super) struct Cache {
    data_rev: u64,
    by: UsageBy,
    expanded_rev: u64,
    total_usd: Option<f64>,
    agents: usize,
    largest: u64,
    rows: Vec<CachedRow>,
    unmeasured: Vec<(String, String)>,
    visible: Vec<TableRow>,
}

impl Cache {
    fn build(
        data_rev: u64,
        usage: &Usage,
        by: UsageBy,
        expanded: &HashSet<String>,
        expanded_rev: u64,
    ) -> Self {
        let (rows, agents) = summarize_usage_owned(usage, by);
        let largest = rows.first().map_or(1, |row| row.tokens.total.max(1));
        let total_usd = usage
            .estimated_usd
            .as_deref()
            .and_then(|usd| usd.parse::<f64>().ok());
        let unmeasured: Vec<(String, String)> = if by == UsageBy::Agent {
            usage
                .unmeasured
                .iter()
                .map(|agent| (agent.agent.clone(), agent.runtime.clone()))
                .collect()
        } else {
            Vec::new()
        };
        let mut cache = Self {
            data_rev,
            by,
            expanded_rev,
            total_usd,
            agents,
            largest,
            rows,
            unmeasured,
            visible: Vec::new(),
        };
        cache.rebuild_visible(expanded, expanded_rev);
        cache
    }

    fn rebuild_visible(&mut self, expanded: &HashSet<String>, expanded_rev: u64) {
        self.expanded_rev = expanded_rev;
        self.visible.clear();
        for (group_idx, row) in self.rows.iter().enumerate() {
            self.visible.push(TableRow::Group(group_idx));
            if expanded.contains(&row.key) {
                for session_idx in 0..row.sessions.len() {
                    self.visible.push(TableRow::Session(group_idx, session_idx));
                }
            }
        }
        if self.by == UsageBy::Agent {
            for idx in 0..self.unmeasured.len() {
                self.visible.push(TableRow::Unmeasured(idx));
            }
        }
    }
}

fn summarize_usage_owned(usage: &Usage, by: UsageBy) -> (Vec<CachedRow>, usize) {
    struct Acc<'a> {
        key: String,
        runtimes: Vec<&'a str>,
        runtime_set: HashSet<&'a str>,
        models: Vec<&'a str>,
        model_set: HashSet<&'a str>,
        sessions: Vec<CachedSession>,
        tokens: Tokens,
        usd: f64,
        priced: bool,
        coverage: &'a str,
    }
    let mut groups: HashMap<String, Acc<'_>> = HashMap::new();
    let mut agents: HashSet<&str> = HashSet::new();
    for session in &usage.sessions {
        agents.insert(session.agent.as_str());
        let key: String = match by {
            UsageBy::Agent => session.agent.clone(),
            UsageBy::Cli => session.runtime.clone(),
            UsageBy::Model if session.models.is_empty() => "unknown model".into(),
            UsageBy::Model if session.models.len() == 1 => session.models[0].clone(),
            // Core counts a session's tokens as a whole, so a session that
            // used several models is its own group rather than counted twice.
            UsageBy::Model => session.models.join(" + "),
        };
        let row = groups.entry(key.clone()).or_insert_with(|| Acc {
            key,
            runtimes: Vec::new(),
            runtime_set: HashSet::new(),
            models: Vec::new(),
            model_set: HashSet::new(),
            sessions: Vec::new(),
            tokens: Tokens::default(),
            usd: 0.0,
            priced: false,
            coverage: &session.coverage,
        });
        let usd = session
            .estimated_usd
            .as_deref()
            .and_then(|usd| usd.parse::<f64>().ok());
        row.sessions.push(CachedSession {
            short_id: session.id.chars().take(6).collect(),
            agent: session.agent.clone(),
            subagent: session.parent.is_some(),
            current: session.current,
            first_seen: epoch_seconds(&session.first_seen),
            models: session.models.join(", "),
            tokens: session.tokens.total,
            usd,
            coverage: session.coverage.clone(),
        });
        row.tokens += session.tokens;
        if let Some(usd) = usd {
            row.usd += usd;
            row.priced = true;
        }
        if row.runtime_set.insert(session.runtime.as_str()) {
            row.runtimes.push(session.runtime.as_str());
        }
        for model in &session.models {
            if row.model_set.insert(model.as_str()) {
                row.models.push(model.as_str());
            }
        }
        // The weakest coverage of a group's sessions is its coverage.
        if rank(&session.coverage) > rank(row.coverage) {
            row.coverage = &session.coverage;
        }
    }
    let mut rows: Vec<CachedRow> = groups
        .into_values()
        .map(|mut acc| {
            acc.sessions
                .sort_by_key(|session| std::cmp::Reverse(session.tokens));
            CachedRow {
                key: acc.key,
                runtimes: acc.runtimes.join(", "),
                models: acc.models.join(", "),
                sessions: acc.sessions,
                tokens: acc.tokens,
                usd: acc.usd,
                priced: acc.priced,
                coverage: acc.coverage.to_owned(),
            }
        })
        .collect();
    rows.sort_by(|a, b| b.tokens.total.cmp(&a.tokens.total).then(a.key.cmp(&b.key)));
    (rows, agents.len())
}

fn ensure_cache(pane: &ViewPane, usage: &Usage) {
    let mut slot = pane.usage_cache.borrow_mut();
    match slot.as_mut() {
        Some(cache) if cache.data_rev == pane.data_rev && cache.by == pane.usage_by => {
            if cache.expanded_rev != pane.expanded_rev {
                cache.rebuild_visible(&pane.expanded, pane.expanded_rev);
            }
        }
        _ => {
            *slot = Some(Cache::build(
                pane.data_rev,
                usage,
                pane.usage_by,
                &pane.expanded,
                pane.expanded_rev,
            ));
        }
    }
}

/// The range and grouping controls in the header, drawn with or without
/// data so a range that fails to load can be changed.
///
/// With a profile's accounts, the header holds the Accounts, Agents and
/// Tokens tabs, and the token controls go on a row of their own under it.
pub(super) fn toolbar(pane: &ViewPane, cx: &mut Context<ViewPane>) -> gpui::Div {
    if pane.accounts.is_none() {
        let (ranges, by, cost) = controls(pane, cx);
        return ui::quick_header("Usage")
            .child(div().flex_1())
            .child(ranges)
            .child(by)
            .child(cost.child("Cost").child(switch(pane.cost)));
    }
    let mut tabs = ui::segments();
    for tab in Tab::ALL {
        tabs = tabs.child(
            ui::segment(
                SharedString::from(format!("usage-tab-{}", tab.label())),
                tab.label(),
                tab == pane.usage_tab,
            )
            .on_click(cx.listener(move |pane, _, _, cx| pane.show_usage_tab(tab, cx))),
        );
    }
    let header = ui::quick_header("Usage")
        .child(pane.usage_tab.line())
        .child(div().flex_1())
        .child(tabs);
    if pane.usage_tab != Tab::Tokens {
        return header;
    }
    let (ranges, by, cost) = controls(pane, cx);
    div().flex().flex_col().flex_shrink_0().child(header).child(
        ui::view_toolbar()
            .child(ranges)
            .child(by)
            .child(div().flex_1())
            .child(cost.child("Cost").child(switch(pane.cost))),
    )
}

/// The range, the grouping and the cost switch, without its words.
fn controls(
    pane: &ViewPane,
    cx: &mut Context<ViewPane>,
) -> (gpui::Div, gpui::Div, gpui::Stateful<gpui::Div>) {
    let t = tokens();
    let mut ranges = ui::segments();
    for choice in Range::ALL {
        ranges = ranges.child(
            ui::segment(
                SharedString::from(format!("usage-range-{}", choice.label())),
                choice.label(),
                choice == pane.range,
            )
            .on_click(cx.listener(move |pane, _, _, cx| pane.set_range(choice, cx))),
        );
    }
    let mut by = ui::segments();
    for (choice, label) in [
        (UsageBy::Agent, "Agent"),
        (UsageBy::Model, "Model"),
        (UsageBy::Cli, "CLI"),
    ] {
        by = by.child(
            ui::segment(
                SharedString::from(format!("usage-by-{label}")),
                label,
                choice == pane.usage_by,
            )
            .on_click(cx.listener(move |pane, _, _, cx| {
                pane.usage_by = choice;
                pane.expanded.clear();
                pane.expanded_rev = pane.expanded_rev.wrapping_add(1);
                cx.notify();
            })),
        );
    }
    let cost = div()
        .id("usage-cost")
        .flex()
        .flex_shrink_0()
        .items_center()
        .whitespace_nowrap()
        .gap(px(t.space.s8))
        .cursor_pointer()
        .on_click(cx.listener(|pane, _, _, cx| {
            pane.cost = !pane.cost;
            cx.notify();
        }));
    (ranges, by, cost)
}

fn switch(on: bool) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let knob = t.size.chip - t.space.s8;
    div()
        .flex()
        .flex_shrink_0()
        .w(px(knob * 2.0 + t.space.s4))
        .h(px(knob + t.space.s4))
        .p(px(t.space.s2))
        .rounded(px(knob))
        .bg(if on { c.accent } else { c.line_strong })
        .when(on, |el| el.justify_end())
        .child(
            div()
                .size(px(knob))
                .rounded_full()
                .bg(if on { c.on_accent } else { c.muted }),
        )
}

fn rank(coverage: &str) -> u8 {
    match coverage {
        "measured" => 0,
        "catching_up" => 1,
        "partial" => 2,
        _ => 3,
    }
}

fn coverage_color(coverage: &str) -> Rgba {
    let c = colors();
    match rank(coverage) {
        0 => c.ok,
        1 => c.accent_text,
        2 => c.attention_text,
        _ => c.muted,
    }
}

fn dollars(usd: f64, priced: bool) -> String {
    if priced {
        format!("${usd:.2}")
    } else {
        "–".into()
    }
}

pub(super) fn body(pane: &ViewPane, usage: &Usage, cx: &mut Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    ensure_cache(pane, usage);
    let (agents, total_usd, row_count) = {
        let guard = pane.usage_cache.borrow();
        let cache = guard.as_ref().expect("usage cache populated");
        // Register redraw deadlines for expanded session ages during render,
        // before ViewPane::render calls Clock::end (uniform_list runs later).
        for entry in &cache.visible {
            if let TableRow::Session(group_idx, session_idx) = *entry {
                let session = &cache.rows[group_idx].sessions[session_idx];
                if !session.subagent {
                    super::clock::track_since(session.first_seen);
                }
            }
        }
        (cache.agents, cache.total_usd, cache.visible.len())
    };

    let totals = usage.totals;
    let headline = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(t.space.s10))
        .px(px(t.space.s18))
        .py(px(t.space.s16))
        .border_b(px(t.size.hairline))
        .border_color(c.line)
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(t.space.s12))
                .child(ui::text(div(), &t.text.figure).child(if pane.cost {
                    dollars(total_usd.unwrap_or(0.0), total_usd.is_some())
                } else {
                    count(totals.total)
                }))
                .child(
                    ui::text(div().text_color(c.muted), &t.text.body).child(format!(
                        "{} in the last {}, {agents} agents, {} CLI sessions{}",
                        if pane.cost { "estimated" } else { "tokens" },
                        pane.range.label(),
                        usage.sessions.len(),
                        if usage.more { " (first 1000)" } else { "" }
                    )),
                ),
        )
        .child(breakdown(totals));

    let first = match pane.usage_by {
        UsageBy::Agent => "AGENT",
        UsageBy::Model => "MODEL",
        UsageBy::Cli => "CLI",
    };
    let header = div()
        .flex_shrink_0()
        .px(px(t.space.s10))
        .pt(px(t.space.s12))
        .child(columns(
            div().h(px(t.size.pane_header)).text_color(c.muted),
            [
                first,
                "CLI",
                "SESSIONS",
                "MODELS SEEN",
                if pane.cost { "COST" } else { "TOKENS" },
                "COVERAGE",
            ]
            .map(|text| {
                ui::text(div(), &t.text.label)
                    .child(text)
                    .into_any_element()
            }),
        ));

    let rows = uniform_list(
        "usage-rows",
        row_count,
        cx.processor(|pane, range: std::ops::Range<usize>, _, cx| {
            let (t, c) = (tokens(), colors());
            let guard = pane.usage_cache.borrow();
            let Some(cache) = guard.as_ref() else {
                return Vec::new();
            };
            let largest = cache.largest as f32;
            let mut out = Vec::with_capacity(range.len());
            for idx in range {
                let Some(&entry) = cache.visible.get(idx) else {
                    continue;
                };
                let element = match entry {
                    TableRow::Group(group_idx) => {
                        let row = &cache.rows[group_idx];
                        let open = pane.expanded.contains(&row.key);
                        let key = row.key.clone();
                        let fraction = row.tokens.total as f32 / largest;
                        let mark = if open { "▾ " } else { "▸ " };
                        columns(
                            div()
                                .h(px(t.size.row + t.space.s2))
                                .rounded(px(t.radius.icon_button))
                                .when(open, |el| el.bg(c.hover)),
                            [
                                mono(format!("{mark}{}", row.key))
                                    .text_color(c.text)
                                    .into_any_element(),
                                mono(row.runtimes.clone())
                                    .text_color(c.muted)
                                    .into_any_element(),
                                div()
                                    .text_color(c.muted)
                                    .child(row.sessions.len().to_string())
                                    .into_any_element(),
                                div()
                                    .text_color(c.muted)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(row.models.clone())
                                    .into_any_element(),
                                amount(
                                    fraction,
                                    if pane.cost {
                                        dollars(row.usd, row.priced)
                                    } else {
                                        count(row.tokens.total)
                                    },
                                    c.accent,
                                ),
                                coverage(&row.coverage),
                            ],
                        )
                        .id(SharedString::from(format!("usage-row-{key}")))
                        .cursor_pointer()
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            if !pane.expanded.remove(&key) {
                                pane.expanded.insert(key.clone());
                            }
                            pane.expanded_rev = pane.expanded_rev.wrapping_add(1);
                            cx.notify();
                        }))
                        .into_any_element()
                    }
                    TableRow::Session(group_idx, session_idx) => {
                        let session = &cache.rows[group_idx].sessions[session_idx];
                        let label = if session.subagent {
                            format!("   ↳ subagent {}", session.short_id)
                        } else {
                            format!(
                                "   {} · {}{}",
                                session.short_id,
                                since(session.first_seen),
                                if session.current { " · current" } else { "" }
                            )
                        };
                        columns(
                            div()
                                .h(px(t.size.row + t.space.s2))
                                .bg(c.panel)
                                .rounded(px(t.radius.icon_button)),
                            [
                                mono(label).text_color(c.muted).into_any_element(),
                                mono(session.agent.clone())
                                    .text_color(c.muted)
                                    .into_any_element(),
                                div().into_any_element(),
                                div()
                                    .text_color(c.muted)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(session.models.clone())
                                    .into_any_element(),
                                amount(
                                    session.tokens as f32 / largest,
                                    if pane.cost {
                                        dollars(session.usd.unwrap_or(0.0), session.usd.is_some())
                                    } else {
                                        count(session.tokens)
                                    },
                                    c.faint,
                                ),
                                coverage(&session.coverage),
                            ],
                        )
                        .into_any_element()
                    }
                    TableRow::Unmeasured(unmeasured_idx) => {
                        let (agent, runtime) = &cache.unmeasured[unmeasured_idx];
                        columns(
                            div().h(px(t.size.row + t.space.s2)).text_color(c.muted),
                            [
                                mono(format!("▸ {agent}")).into_any_element(),
                                mono(runtime.clone()).into_any_element(),
                                div().child("–").into_any_element(),
                                div().child("–").into_any_element(),
                                div().child("–").into_any_element(),
                                coverage("unavailable"),
                            ],
                        )
                        .into_any_element()
                    }
                };
                out.push(element);
            }
            out
        }),
    )
    .track_scroll(&pane.usage_scroll)
    .flex_1()
    .min_h_0()
    .px(px(t.space.s10))
    .pb(px(t.space.s12));

    div()
        .size_full()
        .flex()
        .flex_col()
        .child(toolbar(pane, cx))
        .child(headline)
        .child(header)
        .child(rows)
        .into_any_element()
}

/// The four kinds of tokens as a stacked bar, with a legend under it.
pub(super) fn breakdown(totals: Tokens) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let parts = [
        (totals.cache_read, c.info, "cache reads"),
        (totals.input, c.accent, "uncached input"),
        (totals.cache_write, c.violet, "cache writes"),
        (totals.output, c.green, "output"),
    ];
    let mut legend = ui::text(
        div().flex().flex_wrap().gap(px(t.space.s20)),
        &t.text.status,
    );
    for (tokens, color, label) in parts {
        legend = legend.child(ui::legend(color, label, count(tokens)));
    }
    div()
        .flex()
        .flex_col()
        .gap(px(t.space.s10))
        .child(ui::stacked_meter(
            &parts.map(|(tokens, color, _)| (tokens as f32, color)),
        ))
        .child(legend)
}

fn amount(fraction: f32, label: String, color: Rgba) -> AnyElement {
    let t = tokens();
    div()
        .flex()
        .items_center()
        .gap(px(t.space.s10))
        .child(ui::meter(fraction, color))
        .child(
            mono(label)
                .flex_shrink_0()
                .w(px(t.size.view_tile * 2.0))
                .flex()
                .justify_end(),
        )
        .into_any_element()
}

pub(super) fn coverage(coverage: &str) -> AnyElement {
    let color = coverage_color(coverage);
    div()
        .flex()
        .items_center()
        .gap(px(tokens().space.s6))
        .text_color(color)
        .child(
            div()
                .flex_shrink_0()
                .size(px(tokens().size.dot))
                .rounded_full()
                .bg(color),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .child(coverage.replace('_', " ")),
        )
        .into_any_element()
}

// The table's six columns, as in the design: name, CLI, sessions, models,
// a flexible tokens bar, coverage.
fn columns(row: gpui::Div, cells: [AnyElement; 6]) -> gpui::Div {
    let t = tokens();
    let widths = [0.22, 0.09, 0.09, 0.17, 0.0, 0.12];
    let mut row = ui::text(
        // Full width: a list row is laid out on its own and would otherwise
        // shrink to its cells, leaving the relative widths nothing to share.
        row.w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s14))
            .px(px(t.space.s8)),
        &t.text.status,
    );
    for (cell, width) in cells.into_iter().zip(widths) {
        // A narrow column cuts its text rather than breaking a word.
        let frame = div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis();
        row = row.child(if width == 0.0 {
            frame.flex_1().child(cell)
        } else {
            frame.flex_shrink_0().w(relative(width)).child(cell)
        });
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::views::{
        Data,
        test_core::{BoundViewHarness, FakeReply},
    };
    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::views::{Session, Tokens, Usage, epoch_seconds};
    use serde_json::json;

    fn usage_payload() -> serde_json::Value {
        json!({
            "totals": {
                "input": 1000,
                "output": 500,
                "cache_read": 200,
                "cache_write": 0,
                "total": 1700,
                "coverage": "measured",
                "estimated_usd": "1.25"
            },
            "items": [
                {
                    "agent_name": "builder",
                    "runtime": "claude",
                    "models": ["claude-opus"],
                    "input": 600,
                    "output": 300,
                    "cache_read": 100,
                    "cache_write": 0,
                    "total": 1000,
                    "coverage": "measured",
                    "estimated_usd": "0.80"
                }
            ],
            "unavailable": [],
            "has_more": false
        })
    }

    #[test]
    fn summarize_usage_merges_sessions_summing_tokens_cost_weakest_coverage_sorted() {
        let usage = Usage {
            sessions: vec![
                Session {
                    agent: "builder".into(),
                    runtime: "claude".into(),
                    models: vec!["claude-opus".into()],
                    coverage: "measured".into(),
                    estimated_usd: Some("0.80".into()),
                    tokens: Tokens {
                        input: 600,
                        cache_read: 100,
                        cache_write: 0,
                        output: 300,
                        total: 1000,
                    },
                    ..Session::default()
                },
                Session {
                    agent: "builder".into(),
                    runtime: "claude".into(),
                    models: vec!["claude-opus".into()],
                    coverage: "partial".into(),
                    estimated_usd: Some("0.20".into()),
                    tokens: Tokens {
                        input: 200,
                        cache_read: 50,
                        cache_write: 0,
                        output: 100,
                        total: 350,
                    },
                    ..Session::default()
                },
                Session {
                    agent: "researcher".into(),
                    runtime: "codex".into(),
                    models: vec!["gpt-a".into(), "gpt-b".into()],
                    coverage: "measured".into(),
                    estimated_usd: Some("1.50".into()),
                    tokens: Tokens {
                        input: 1200,
                        cache_read: 0,
                        cache_write: 0,
                        output: 400,
                        total: 1600,
                    },
                    ..Session::default()
                },
            ],
            ..Usage::default()
        };

        let (by_agent, _) = summarize_usage_owned(&usage, UsageBy::Agent);
        assert_eq!(by_agent.len(), 2);
        // Sorted descending by total tokens (researcher 1600 before builder 1350).
        assert_eq!(by_agent[0].key, "researcher");
        assert_eq!(by_agent[0].tokens.total, 1600);
        assert_eq!(by_agent[1].key, "builder");
        assert_eq!(by_agent[1].tokens.total, 1350);
        assert_eq!(by_agent[1].tokens.input, 800);
        assert_eq!(by_agent[1].coverage, "partial");
        assert!((by_agent[1].usd - 1.0).abs() < 1e-9);

        let (by_model, _) = summarize_usage_owned(&usage, UsageBy::Model);
        assert_eq!(
            by_model.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
            vec!["gpt-a + gpt-b", "claude-opus"]
        );

        let (by_cli, _) = summarize_usage_owned(&usage, UsageBy::Cli);
        assert_eq!(
            by_cli.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
            vec!["codex", "claude"]
        );
    }

    #[gpui::test]
    fn changing_usage_range_refetches_with_earlier_since_timestamp(cx: &mut gpui::TestAppContext) {
        let mut harness = BoundViewHarness::open(
            "usage-range-switch",
            View::of(ViewKind::Usage),
            |core| {
                core.route_prefix(
                    "GET",
                    "/api/usage?refresh=false&limit=1000&since=",
                    FakeReply::ok(usage_payload()),
                );
            },
            cx,
        );
        // Tokens are read once their tab shows.
        harness.update(|pane, _, cx| pane.show_usage_tab(Tab::Tokens, cx));
        let day_req = harness.drive_until_request_prefix(
            0,
            "GET",
            "/api/usage?refresh=false&limit=1000&since=",
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Usage(_))));
        harness.draw();

        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| pane.set_range(Range::Week, cx));
        let week_req = harness.drive_until_request_prefix(
            since,
            "GET",
            "/api/usage?refresh=false&limit=1000&since=",
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Usage(_))));
        harness.draw();

        let day_since = day_req
            .path
            .strip_prefix("/api/usage?refresh=false&limit=1000&since=")
            .expect("day request includes since=");
        let week_since = week_req
            .path
            .strip_prefix("/api/usage?refresh=false&limit=1000&since=")
            .expect("week request includes since=");
        let day_secs = epoch_seconds(day_since).expect("valid RFC3339 day since");
        let week_secs = epoch_seconds(week_since).expect("valid RFC3339 week since");
        let delta = day_secs - week_secs;
        assert!(
            (6.0 * 86_400.0 - 120.0..=6.0 * 86_400.0 + 120.0).contains(&delta),
            "expected ~6 day delta between Day and Week ranges, got {delta}s ({week_since} vs {day_since})"
        );
        assert_eq!(harness.read(|pane, _| pane.range), Range::Week);
        harness.finish();
    }
}
