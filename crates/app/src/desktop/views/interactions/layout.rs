//! One geometry for the ledger and its time rail. Labels hold time still;
//! message times land at row centres, and long gaps take compressed space.

/// How far a mark keeps inside the row it shares.
const INSET: f32 = 3.;
/// Marks nearer than a tick and a pixel would read as one.
const STEP: f32 = 3.;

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

    /// Several messages share a collapsed row, newest first. Each mark sits
    /// at its time inside the row; marks of one moment stay apart, in order.
    pub fn marks(&self, times: &[f64]) -> Vec<f32> {
        let ys = times.iter().map(|&at| self.mark(at)).collect();
        spread(ys, INSET, self.height - INSET)
    }

    fn mark(&self, at: f64) -> f32 {
        if self.newest == self.oldest {
            return self.height / 2.;
        }
        let share = ((self.newest - at) / (self.newest - self.oldest)).clamp(0., 1.) as f32;
        INSET + share * (self.height - 2. * INSET).max(0.)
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

/// Pushes ordered marks a step apart within `top..=bottom`; a row too short
/// for that shares itself out by index.
fn spread(mut ys: Vec<f32>, top: f32, bottom: f32) -> Vec<f32> {
    let n = ys.len();
    if n < 2 {
        return ys;
    }
    let last = (n - 1) as f32;
    if last * STEP > bottom - top {
        let room = (bottom - top).max(0.);
        return (0..n).map(|i| top + i as f32 * room / last).collect();
    }
    let mut floor = top;
    for y in &mut ys {
        *y = y.max(floor);
        floor = *y + STEP;
    }
    let mut ceiling = bottom;
    for y in ys.iter_mut().rev() {
        *y = y.min(ceiling);
        ceiling = *y - STEP;
    }
    ys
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
    fn marks_of_one_moment_spread_in_order_inside_their_row() {
        let mut line = Line::new((), Time::Label, 40.);
        line.newest = 100.;
        line.oldest = 40.;
        // Two of three share a second; the third is at the row's oldest end.
        let ys = line.marks(&[70., 70., 40.]);
        assert_eq!(ys, vec![20., 23., 37.]);
        // Coincident marks at the row's end keep inside it.
        assert_eq!(line.marks(&[40., 40.]), vec![34., 37.]);
        // More marks than the row has steps for share it by index.
        let crowded = line.marks(&[70.; 20]);
        assert_eq!(crowded.first(), Some(&3.));
        assert_eq!(crowded.last(), Some(&37.));
        assert!(crowded.windows(2).all(|w| w[0] < w[1]));
    }
}
