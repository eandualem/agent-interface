//! One geometry for the ledger and its time rail. Labels hold time still;
//! message times land at row centres, and long gaps take compressed space.

/// The normal split also needs enough space for the actual sibling panels.
pub(super) fn split_fits(
    width: f32,
    threshold: f32,
    reader: f32,
    discussion: f32,
    ledger: f32,
) -> bool {
    width >= threshold && width - reader - discussion >= ledger
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Time {
    Label,
    Point(f64),
    Span { newest: f64, oldest: f64 },
}

impl Time {
    fn ends(self) -> Option<(f64, f64)> {
        match self {
            Self::Label => None,
            Self::Point(at) => Some((at, at)),
            Self::Span { newest, oldest } => Some((newest, oldest)),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Line<T> {
    pub value: T,
    pub time: Time,
    pub height: f32,
    pub y: f32,
    pub newest: f64,
    pub oldest: f64,
}

impl<T> Line<T> {
    pub fn new(value: T, time: Time, height: f32) -> Self {
        Self {
            value,
            time,
            height,
            y: 0.,
            newest: 0.,
            oldest: 0.,
        }
    }

    /// Several messages share a collapsed row. Keep each mark inside it.
    pub fn mark(&self, at: f64) -> f32 {
        if self.newest == self.oldest {
            return self.height / 2.;
        }
        3. + ((self.newest - at) / (self.newest - self.oldest)).clamp(0., 1.) as f32
            * (self.height - 6.).max(0.)
    }
}

pub(super) struct Rail<T> {
    pub lines: Vec<Line<T>>,
    anchors: Vec<(f32, f64)>,
    monotonic: bool,
    pub height: f32,
}

impl<T> Rail<T> {
    pub fn new(mut lines: Vec<Line<T>>, end: f64) -> Self {
        let timed: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter_map(|(i, line)| line.time.ends().map(|_| i))
            .collect();
        for (i, &index) in timed.iter().enumerate() {
            let (top, bottom) = lines[index].time.ends().expect("timed line");
            lines[index].oldest = bottom;
            if i == 0 {
                lines[index].newest = end;
            } else {
                let prev = timed[i - 1];
                let upper = lines[prev].time.ends().expect("timed line").1;
                let edge = if upper == top {
                    top
                } else if matches!(lines[prev].time, Time::Point(_))
                    && matches!(lines[index].time, Time::Point(_))
                {
                    (upper + top) / 2.
                } else if matches!(lines[prev].time, Time::Span { .. }) {
                    upper
                } else {
                    top
                };
                lines[prev].oldest = edge;
                lines[index].newest = edge;
            }
        }
        let mut anchors = Vec::new();
        let mut y = 0.;
        let mut at = end;
        for line in &mut lines {
            line.y = y;
            if line.time == Time::Label {
                line.newest = at;
                line.oldest = at;
            }
            anchors.push((y, line.newest));
            if let Time::Point(moment) = line.time {
                anchors.push((y + line.height / 2., moment));
            }
            y += line.height;
            anchors.push((y, line.oldest));
            at = line.oldest;
        }
        let monotonic = anchors.iter().all(|&(_, time)| !time.is_nan())
            && anchors.windows(2).all(|w| w[0].1 >= w[1].1);
        Self {
            lines,
            anchors,
            monotonic,
            height: y,
        }
    }

    /// Upper edge of a time, before any labels or same-second rows.
    pub fn upper(&self, at: f64) -> f32 {
        if !self.monotonic || at.is_nan() {
            return self.upper_linear(at);
        }
        let i = self.anchors.partition_point(|&(_, time)| time > at);
        if i == self.anchors.len() {
            self.height
        } else if i == 0 {
            self.anchors[0].0
        } else {
            interpolate(self.anchors[i - 1], self.anchors[i], at)
        }
    }

    fn upper_linear(&self, at: f64) -> f32 {
        for (i, &(y, time)) in self.anchors.iter().enumerate() {
            if time <= at {
                return if i == 0 {
                    y
                } else {
                    interpolate(self.anchors[i - 1], (y, time), at)
                };
            }
        }
        self.height
    }

    /// Lower edge includes stationary labels so adjacent bands stay continuous.
    pub fn lower(&self, at: f64) -> f32 {
        if !self.monotonic || at.is_nan() {
            return self.lower_linear(at);
        }
        let p = self.anchors.partition_point(|&(_, time)| time >= at);
        if p == 0 {
            0.
        } else {
            let i = p - 1;
            if i + 1 == self.anchors.len() {
                self.anchors[i].0
            } else {
                interpolate(self.anchors[i], self.anchors[i + 1], at)
            }
        }
    }

    fn lower_linear(&self, at: f64) -> f32 {
        for (i, &(y, time)) in self.anchors.iter().enumerate().rev() {
            if time >= at {
                return if i + 1 == self.anchors.len() {
                    y
                } else {
                    interpolate((y, time), self.anchors[i + 1], at)
                };
            }
        }
        0.
    }
}

fn interpolate(a: (f32, f64), b: (f32, f64), at: f64) -> f32 {
    if a.1 == b.1 {
        return a.0;
    }
    a.0 + ((a.1 - at) / (a.1 - b.1)).clamp(0., 1.) as f32 * (b.0 - a.0)
}

pub(super) fn gap_height(seconds: f64, unit: f32, max: f32) -> f32 {
    (unit * (seconds.max(0.) / 60.).sqrt() as f32)
        .round()
        .min(max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rail_interpolates_monotonically_holds_labels_still_and_compresses_gaps() {
        let lines = vec![
            Line::new("group", Time::Label, 20.0),
            Line::new("newest", Time::Point(1000.0), 40.0),
            Line::new(
                "gap",
                Time::Span {
                    newest: 1000.0,
                    oldest: 400.0,
                },
                60.0,
            ),
            Line::new("oldest", Time::Point(400.0), 40.0),
        ];
        let rail = Rail::new(lines, 1100.0);
        assert_eq!(rail.height, 160.0);

        // Moving backward in time (from newest to oldest) moves monotonically down the rail,
        // and lower(at) >= upper(at) for every timestamp (labels sit between upper and lower).
        let times = [1100.0, 1000.0, 700.0, 400.0, 200.0];
        let uppers: Vec<f32> = times.iter().map(|&t| rail.upper(t)).collect();
        let lowers: Vec<f32> = times.iter().map(|&t| rail.lower(t)).collect();
        for pair in uppers.windows(2) {
            assert!(pair[0] <= pair[1], "upper not monotonic: {uppers:?}");
        }
        for pair in lowers.windows(2) {
            assert!(pair[0] <= pair[1], "lower not monotonic: {lowers:?}");
        }
        for (&u, &l) in uppers.iter().zip(&lowers) {
            assert!(u <= l, "upper {u} exceeded lower {l}");
        }
        // Midpoint of the 60px gap [1000..400] at t=700 lands halfway through the gap row (y = 60 + 30 = 90).
        let mid = rail.upper(700.0);
        assert!((mid - 90.0).abs() < 1.0, "expected ~90.0, got {mid}");

        // Line::mark keeps marks inside a collapsed span and centres degenerate spans (newest == oldest).
        let span_line = &rail.lines[2];
        assert!(span_line.mark(1000.0) < span_line.mark(700.0));
        assert!(span_line.mark(700.0) < span_line.mark(400.0));
        assert!(span_line.mark(400.0) <= span_line.height);
        let mut degenerate = Line::new("same", Time::Point(1000.0), 40.0);
        degenerate.newest = 1000.0;
        degenerate.oldest = 1000.0;
        assert!((degenerate.mark(1000.0) - 20.0).abs() < 1e-3);

        // gap_height compresses sublinearly via sqrt, clamps negative seconds to 0, and respects max cap.
        assert_eq!(gap_height(-30.0, 10.0, 80.0), 0.0);
        assert_eq!(gap_height(60.0, 10.0, 80.0), 10.0);
        assert_eq!(gap_height(240.0, 10.0, 80.0), 20.0);
        assert_eq!(gap_height(360_000.0, 10.0, 80.0), 80.0);

        // split_fits requires both total threshold and leftover space for the ledger.
        assert!(split_fits(1200.0, 900.0, 400.0, 300.0, 500.0));
        assert!(!split_fits(1200.0, 900.0, 400.0, 350.0, 500.0));
        assert!(!split_fits(850.0, 900.0, 100.0, 100.0, 200.0));
    }
}
