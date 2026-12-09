//! Requested time window. Relative windows advance only on an explicit refresh
//! acceptance; a poll must not move the ledger under the person reading it.

use super::super::clock::Local;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Preset {
    Hour,
    SevenHours,
    Day,
    Custom,
}

impl Preset {
    pub const ALL: [Self; 4] = [Self::Hour, Self::SevenHours, Self::Day, Self::Custom];

    pub fn label(self) -> &'static str {
        match self {
            Self::Hour => "Last hour",
            Self::SevenHours => "7 hours",
            Self::Day => "24 hours",
            Self::Custom => "Custom…",
        }
    }

    pub fn seconds(self) -> Option<f64> {
        match self {
            Self::Hour => Some(3600.),
            Self::SevenHours => Some(25200.),
            Self::Day => Some(86400.),
            Self::Custom => None,
        }
    }

    pub fn quiet_threshold(self) -> f64 {
        60. * match self {
            Self::Hour => 15.,
            Self::Day => 90.,
            _ => 45.,
        }
    }

    pub fn gap_threshold(self) -> f64 {
        60. * match self {
            Self::Hour => 2.,
            Self::Day => 10.,
            _ => 5.,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TimeWindow {
    pub preset: Preset,
    pub start: f64,
    pub end: f64,
}

impl TimeWindow {
    pub fn new(preset: Preset, end: f64) -> Self {
        Self {
            preset,
            start: end - preset.seconds().unwrap_or(25200.),
            end,
        }
    }

    pub fn at(self, end: f64) -> Self {
        if self.preset == Preset::Custom {
            self
        } else {
            Self::new(self.preset, end)
        }
    }

    pub fn custom(start: &str, end: &str, history: Option<f64>) -> Result<Self, &'static str> {
        let start = Local::parse_input(start)
            .ok_or("Enter a valid, unambiguous local start: YYYY-MM-DD HH:MM.")?;
        let end = Local::parse_input(end)
            .ok_or("Enter a valid, unambiguous local end: YYYY-MM-DD HH:MM.")?;
        let start = history.map_or(start, |history| start.max(history));
        if start >= end {
            return Err("The end must follow the start of retained history and the chosen start.");
        }
        Ok(Self {
            preset: Preset::Custom,
            start,
            end,
        })
    }

    pub fn label(self) -> String {
        match Local::at(self.start).zip(Local::at(self.end)) {
            Some((start, end)) => format!(
                "{}, {} – {}{} · {}{}",
                start.date(),
                start.time(),
                if start.same_day(&end) {
                    String::new()
                } else {
                    format!("{}, ", end.date())
                },
                end.time(),
                start.offset(),
                if start.offset() == end.offset() {
                    String::new()
                } else {
                    format!(" → {}", end.offset())
                }
            ),
            None => "Time window unavailable".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_windows_advance_on_explicit_at_while_custom_windows_stay_fixed_and_clamp_to_history()
     {
        let hour = TimeWindow::new(Preset::Hour, 10_000.0);
        assert_eq!(hour.start, 6_400.0);
        assert_eq!(hour.end, 10_000.0);

        let advanced = hour.at(12_000.0);
        assert_eq!(advanced.preset, Preset::Hour);
        assert_eq!(advanced.start, 8_400.0);
        assert_eq!(advanced.end, 12_000.0);

        // Build two unambiguous local timestamps via Local::at().input() so the test is timezone-independent.
        let t1 = 1_760_000_000.0;
        let t2 = t1 + 7_200.0;
        let t_mid = t1 + 3_600.0;
        let s1 = Local::at(t1).expect("t1").input();
        let s2 = Local::at(t2).expect("t2").input();

        let clamped = TimeWindow::custom(&s1, &s2, Some(t_mid)).expect("clamped custom window");
        assert_eq!(clamped.preset, Preset::Custom);
        assert_eq!(clamped.start, t_mid);
        assert_eq!(clamped.end, Local::parse_input(&s2).unwrap());

        // Custom windows never move when `at` is called on a refresh.
        assert_eq!(clamped.at(t2 + 9_999.0), clamped);

        // Invalid syntax, inverted bounds, or history past end are rejected.
        assert!(TimeWindow::custom("not-a-date", &s2, None).is_err());
        assert!(TimeWindow::custom(&s2, &s1, None).is_err());
        assert!(TimeWindow::custom(&s1, &s2, Some(t2 + 60.0)).is_err());
    }
}
