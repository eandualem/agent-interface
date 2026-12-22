//! Build rows before drawing. The rows and rail consume the same geometry;
//! grouping never manufactures message relations or runtime observations.

use std::collections::{HashMap, HashSet};

use super::{
    layout::{self, Line, Rail, Time},
    window::TimeWindow,
};
use crate::desktop::{design::tokens, views::clock::Local};

/// Messages this close in time make one run; a longer silence between rows
/// takes a gap row of its own, whatever the window.
const RUN: f64 = 900.;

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
                && ordered[end - 1].at - ordered[end].at <= RUN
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
                let is_expanded = ordered[cursor..end]
                    .iter()
                    .any(|event| expanded.contains(&event.id));
                units.push(Unit {
                    row: Row::Burst {
                        key,
                        members: members.clone(),
                        expanded: is_expanded,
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
        let covered = merged(quiet_intervals);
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
                    let now = Local::now();
                    let date = if now.same_day(&a) {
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
        if previous - top >= RUN {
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

/// The finite, non-empty `intervals`, sorted by start, with overlapping and
/// touching ones joined.
fn merged(intervals: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut intervals: Vec<_> = intervals
        .iter()
        .copied()
        .filter(|(a, b)| a.is_finite() && b.is_finite() && a < b)
        .collect();
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = vec![];
    for (a, b) in intervals {
        if let Some(last) = merged.last_mut()
            && a <= last.1
        {
            last.1 = last.1.max(b);
        } else {
            merged.push((a, b));
        }
    }
    merged
}

/// Quiet assertions exclude the whole recorded message lifecycle, including a
/// pending message which began before the window. Coverage alone is not silence.
pub(super) fn unoccupied(covered: &[(f64, f64)], occupied: &[(f64, f64)]) -> Vec<(f64, f64)> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::views::interactions::window::Preset;

    fn event(index: usize, at: f64, peer: &str, conversation: Option<&str>) -> Event {
        Event {
            index,
            id: format!("ev-{index}"),
            at,
            peer: peer.into(),
            conversation: conversation.map(str::to_owned),
        }
    }

    #[test]
    fn ledger_keeps_interleaved_conversations_separate_bursts_same_peer_and_subtracts_occupied_silence()
     {
        // Window: 1 hour ending at t = 1_760_003_600.0 (start = 1_760_000_000.0).
        let base = 1_760_000_000.0;
        let window = TimeWindow::new(Preset::Hour, base + 3600.0);

        // Interleaved conversations: conv-A (at +3500, +3490), conv-B (+3480), conv-A (+3470).
        // conv-A must NOT absorb conv-B or merge across it.
        // Then two same-peer messages from "bob" (+2000, +1950, within 900s) form one burst.
        let events = vec![
            event(0, base + 3500.0, "alice", Some("conv-A")),
            event(1, base + 3490.0, "alice", Some("conv-A")),
            event(2, base + 3480.0, "carol", Some("conv-B")),
            event(3, base + 3470.0, "alice", Some("conv-A")),
            event(4, base + 2000.0, "bob", None),
            event(5, base + 1950.0, "bob", None),
        ];

        // Quiet coverage across the whole window minus an occupied interval [base+2000, base+2600],
        // leaving [base+2600, base+3470] (870s < 900s quiet threshold for Hour) vs [base, base+1950] (1950s >= 900s).
        let quiet = unoccupied(
            &[(base, base + 3600.0)],
            &[
                (base + 2000.0, base + 2600.0),
                (base + 3470.0, base + 3500.0),
            ],
        );
        assert_eq!(
            quiet,
            vec![
                (base, base + 2000.0),
                (base + 2600.0, base + 3470.0),
                (base + 3500.0, base + 3600.0),
            ]
        );

        let collapsed = build(&events, window, Some(base), &quiet, &HashSet::new());
        let conv_runs: Vec<(&str, &[usize])> = collapsed
            .lines
            .iter()
            .filter_map(|line| match &line.value {
                Row::Conversation { anchor, members } => {
                    Some((anchor.as_str(), members.as_slice()))
                }
                _ => None,
            })
            .collect();
        // Interleaved conversations stay three separate contiguous runs (conv-A never merges across conv-B).
        assert_eq!(
            conv_runs,
            vec![
                ("conv-A", &[0usize, 1][..]),
                ("conv-B", &[2usize][..]),
                ("conv-A", &[3usize][..]),
            ]
        );

        // Bob's two messages burst together; find the burst key and verify expansion emits Row::Member.
        let burst_key = collapsed
            .lines
            .iter()
            .find_map(|line| match &line.value {
                Row::Burst {
                    key,
                    members,
                    expanded: false,
                } => {
                    assert_eq!(members, &vec![4, 5]);
                    Some(key.clone())
                }
                _ => None,
            })
            .expect("bob burst");

        // Quiet row emitted for [base, base+1950] (>= 900s), NOT for [base+2600, base+3470] (870s < 900s).
        let quiets: Vec<(f64, f64)> = collapsed
            .lines
            .iter()
            .filter_map(|line| match line.value {
                Row::Quiet { start, end } => Some((start, end)),
                _ => None,
            })
            .collect();
        assert_eq!(quiets, vec![(base, base + 1950.0)]);

        // Gap row inserted for the 1470s gap between +3470 and +2000 (>= 900s gap threshold).
        assert!(collapsed.lines.iter().any(|line| matches!(
            line.value,
            Row::Gap { start, end, .. } if (start - (base + 2000.0)).abs() < 1e-6 && (end - (base + 3470.0)).abs() < 1e-6
        )));

        // Expanding the burst emits both members as Row::Member rows.
        let expanded = build(
            &events,
            window,
            Some(base),
            &quiet,
            &HashSet::from([burst_key]),
        );
        let member_rows: Vec<usize> = expanded
            .lines
            .iter()
            .filter_map(|line| match line.value {
                Row::Member(idx) => Some(idx),
                _ => None,
            })
            .collect();
        assert_eq!(member_rows, vec![4, 5]);
    }
}
