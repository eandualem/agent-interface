//! Build rows before drawing. The rows and rail consume the same geometry;
//! grouping never manufactures message relations or runtime observations.

use std::collections::{HashMap, HashSet};

use super::{
    layout::{self, Line, Rail, Time},
    window::TimeWindow,
};
use crate::desktop::{design::tokens, views::clock::Local};

pub(super) struct Event {
    pub index: usize,
    pub id: String,
    pub at: f64,
    pub peer: String,
    pub conversation: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) enum Row {
    Message(usize),
    Burst {
        key: String,
        members: Vec<usize>,
        expanded: bool,
    },
    Member(usize),
    Conversation {
        anchor: String,
        members: Vec<usize>,
    },
    Quiet {
        start: f64,
        end: f64,
    },
    Group {
        label: String,
        count: usize,
        same_second: Option<(f64, usize)>,
    },
    Gap {
        start: f64,
        end: f64,
        inside: bool,
    },
    Edge,
}

struct Unit {
    row: Row,
    top: f64,
    bottom: f64,
    members: Vec<usize>,
}

/// Only visible messages are supplied. Quiet rows require an unfiltered,
/// complete message page: hidden or unretained messages are not silence.
pub(super) fn build(
    events: &[Event],
    window: TimeWindow,
    history: Option<f64>,
    quiet_intervals: &[(f64, f64)],
    expanded: &HashSet<String>,
) -> Rail<Row> {
    let t = tokens();
    let lo = history
        .map_or(window.start, |at| at.max(window.start))
        .min(window.end);
    let gap = |seconds| {
        layout::gap_height(
            seconds,
            t.size.interaction_gap_unit,
            t.size.interaction_gap_max,
        )
    };
    let mut seconds = HashMap::<i64, usize>::new();
    for event in events {
        *seconds.entry(event.at.floor() as i64).or_default() += 1;
    }
    let mut ordered: Vec<_> = events.iter().collect();
    ordered.sort_by(|a, b| b.at.total_cmp(&a.at).then(a.index.cmp(&b.index)));
    let mut units = Vec::new();
    let by_index: HashMap<_, _> = events.iter().map(|event| (event.index, event)).collect();
    let mut cursor = 0;
    while cursor < ordered.len() {
        let first = ordered[cursor];
        let mut end = cursor + 1;
        if let Some(anchor) = &first.conversation {
            // Interleaved conversations form separate contiguous runs. A run
            // never absorbs an unrelated message or makes the rail go backwards.
            while end < ordered.len() && ordered[end].conversation.as_ref() == Some(anchor) {
                end += 1;
            }
            let members: Vec<_> = ordered[cursor..end]
                .iter()
                .map(|event| event.index)
                .collect();
            units.push(Unit {
                row: Row::Conversation {
                    anchor: anchor.clone(),
                    members: members.clone(),
                },
                top: first.at.max(lo),
                bottom: ordered[end - 1].at.max(lo),
                members,
            });
        } else {
            while end < ordered.len()
                && ordered[end].conversation.is_none()
                && ordered[end].peer == first.peer
                && ordered[end - 1].at - ordered[end].at <= 900.
                && ordered[end - 1].at - ordered[end].at < window.preset.quiet_threshold()
            {
                end += 1;
            }
            // A consecutive exchange is useful even when it contains only
            // two messages. Direction does not split the same counterparty.
            if end - cursor >= 2 {
                let members: Vec<_> = ordered[cursor..end]
                    .iter()
                    .map(|event| event.index)
                    .collect();
                let key = ordered[end - 1].id.clone();
                units.push(Unit {
                    row: Row::Burst {
                        key: key.clone(),
                        members: members.clone(),
                        expanded: expanded.contains(&key),
                    },
                    top: first.at.max(lo),
                    bottom: ordered[end - 1].at.max(lo),
                    members,
                });
            } else {
                for event in &ordered[cursor..end] {
                    units.push(Unit {
                        row: Row::Message(event.index),
                        top: event.at.max(lo),
                        bottom: event.at.max(lo),
                        members: vec![event.index],
                    });
                }
            }
        }
        cursor = end;
    }
    if !quiet_intervals.is_empty() && !ordered.is_empty() {
        let mut intervals: Vec<_> = quiet_intervals
            .iter()
            .copied()
            .filter(|(a, b)| a.is_finite() && b.is_finite() && a < b)
            .collect();
        intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut covered: Vec<(f64, f64)> = vec![];
        for (a, b) in intervals {
            if let Some(last) = covered.last_mut()
                && a <= last.1
            {
                last.1 = last.1.max(b);
            } else {
                covered.push((a, b));
            }
        }
        let mut points = vec![window.end];
        points.extend(ordered.iter().map(|event| event.at.clamp(lo, window.end)));
        points.push(lo);
        for pair in points.windows(2) {
            for &(a, b) in &covered {
                let start = pair[1].max(a);
                let end = pair[0].min(b);
                if end - start >= window.preset.quiet_threshold() {
                    units.push(Unit {
                        row: Row::Quiet { start, end },
                        top: end,
                        bottom: start,
                        members: vec![],
                    });
                }
            }
        }
    }
    units.sort_by(|a, b| {
        b.top
            .total_cmp(&a.top)
            .then(a.members.is_empty().cmp(&b.members.is_empty()))
    });
    let mut flat = Vec::new();
    let mut hour = None;
    for unit in units {
        let local = Local::at(unit.top);
        let next_hour = local.map(|local| local.hour_start() as i64);
        if next_hour != hour {
            hour = next_hour;
            let start = (next_hour.unwrap_or(0) as f64).max(lo);
            let end = ((next_hour.unwrap_or(0) as f64) + 3599.).min(window.end);
            let label = Local::at(start)
                .zip(Local::at(end))
                .map(|(a, b)| {
                    let today = Local::now().filter(|now| now.same_day(&a));
                    let date = if let Some(now) = today {
                        // Today's date is left out until midnight.
                        crate::desktop::views::rolls_in(now.until_midnight());
                        String::new()
                    } else {
                        format!("{} · ", a.date())
                    };
                    format!("{date}{} – {}", a.time(), b.time())
                })
                .unwrap_or_else(|| "Time not recorded".into());
            flat.push(Line::new(
                Row::Group {
                    label,
                    count: 0,
                    same_second: None,
                },
                Time::Label,
                t.size.interaction_group_label,
            ));
        }
        if let Some(label) = flat
            .iter_mut()
            .rev()
            .find(|line| matches!(line.value, Row::Group { .. }))
            && let Row::Group {
                count, same_second, ..
            } = &mut label.value
        {
            *count += unit.members.len();
            if same_second.is_none() {
                *same_second = unit.members.iter().find_map(|i| {
                    let at = by_index[i].at.floor() as i64;
                    seconds
                        .get(&at)
                        .filter(|n| **n > 1)
                        .map(|n| (at as f64, *n))
                });
            }
        }
        match &unit.row {
            Row::Burst {
                expanded: true,
                members,
                ..
            } => {
                flat.push(Line::new(
                    unit.row.clone(),
                    Time::Label,
                    t.size.interaction_burst_row,
                ));
                for index in members {
                    let at = by_index[index].at.max(lo);
                    flat.push(Line::new(
                        Row::Member(*index),
                        Time::Point(at),
                        t.size.interaction_member_row,
                    ));
                }
            }
            Row::Message(_) => {
                flat.push(Line::new(unit.row, Time::Point(unit.top), t.size.group_row))
            }
            _ => {
                let height = match unit.row {
                    Row::Burst { .. } => t.size.interaction_burst_row,
                    Row::Quiet { .. } => {
                        gap(unit.top - unit.bottom).max(t.size.interaction_quiet_row)
                    }
                    _ => t.size.group_row,
                };
                flat.push(Line::new(
                    unit.row,
                    Time::Span {
                        newest: unit.top,
                        oldest: unit.bottom,
                    },
                    height,
                ));
            }
        }
    }
    flat.push(Line::new(
        Row::Edge,
        Time::Point(lo),
        t.size.interaction_edge_row,
    ));
    let mut lines = Vec::new();
    let mut pending = Vec::new();
    let mut previous = window.end;
    for line in flat {
        let (top, bottom) = match line.time {
            Time::Label => {
                pending.push(line);
                continue;
            }
            Time::Point(at) => (at, at),
            Time::Span { newest, oldest } => (newest, oldest),
        };
        if previous - top >= window.preset.gap_threshold() {
            let group = pending
                .iter()
                .position(|line| matches!(line.value, Row::Group { .. }));
            let inside = group.is_none() && !matches!(line.value, Row::Edge);
            pending.insert(
                group.unwrap_or(0),
                Line::new(
                    Row::Gap {
                        start: top,
                        end: previous,
                        inside,
                    },
                    Time::Span {
                        newest: previous,
                        oldest: top,
                    },
                    gap(previous - top),
                ),
            );
        }
        lines.append(&mut pending);
        lines.push(line);
        previous = bottom;
    }
    Rail::new(lines, window.end)
}

/// Quiet assertions exclude the whole recorded message lifecycle, including a
/// pending message which began before the window. Coverage alone is not silence.
pub(super) fn unoccupied(covered: &[(f64, f64)], occupied: &[(f64, f64)]) -> Vec<(f64, f64)> {
    fn merged(values: &[(f64, f64)]) -> Vec<(f64, f64)> {
        let mut values: Vec<_> = values
            .iter()
            .copied()
            .filter(|(a, b)| a.is_finite() && b.is_finite() && a < b)
            .collect();
        values.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut result: Vec<(f64, f64)> = vec![];
        for (a, b) in values {
            if let Some(last) = result.last_mut()
                && a <= last.1
            {
                last.1 = last.1.max(b);
            } else {
                result.push((a, b));
            }
        }
        result
    }
    let occupied = merged(occupied);
    let mut result = vec![];
    let mut cursor = 0;
    for (start, end) in merged(covered) {
        let mut at = start;
        while cursor < occupied.len() && occupied[cursor].1 <= at {
            cursor += 1;
        }
        let mut next = cursor;
        while next < occupied.len() && occupied[next].0 < end {
            let (a, b) = occupied[next];
            if a > at {
                result.push((at, a.min(end)));
            }
            at = at.max(b);
            if at >= end {
                break;
            }
            next += 1;
        }
        if at < end {
            result.push((at, end));
        }
    }
    result
}
