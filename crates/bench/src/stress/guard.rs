//! The stress test's guards, which keep the host usable while it runs: a
//! reserve of free pseudo-terminals, and a floor of available memory with no
//! growth in swap use. They are checked before load is added and throughout
//! the run.

use super::host::Host;

/// What a guard allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// More load may be added.
    Room,
    /// No more load may be added; the reason says which guard.
    Hold(String),
    /// The fixture must stop everything it started now.
    TearDown(String),
}

/// The guards' limits, and the swap use when the run began.
#[derive(Clone, Debug)]
pub struct Guards {
    /// Pseudo-terminals that must stay free (`--pty-reserve`).
    pub pty_reserve: u64,
    /// Available memory that must remain, in bytes (`--memory-floor`).
    pub memory_floor: u64,
    /// Swap growth over the baseline allowed, in bytes (`--swap-growth`).
    pub swap_growth: u64,
    /// Swap use at the start of the run.
    pub swap_baseline: u64,
    /// Available memory at the previous check below the floor, to tell
    /// whether it keeps falling.
    below_floor: Option<u64>,
}

impl Guards {
    pub fn new(pty_reserve: u64, memory_floor: u64, swap_growth: u64, start: &Host) -> Self {
        Self {
            pty_reserve,
            memory_floor,
            swap_growth,
            swap_baseline: start.swap_used_bytes.unwrap_or(0),
            below_floor: None,
        }
    }

    /// How many more pseudo-terminals may be opened, keeping the reserve
    /// free; none when the counts cannot be read.
    pub fn pty_room(&self, host: &Host) -> u64 {
        host.ptys_free()
            .map_or(0, |free| free.saturating_sub(self.pty_reserve))
    }

    /// Checks `host` against every guard. Missing counts hold the load, as
    /// a guard that cannot be checked cannot allow more.
    pub fn check(&mut self, host: &Host) -> Verdict {
        let Some(free) = host.ptys_free() else {
            return Verdict::Hold("the pseudo-terminal counts cannot be read".into());
        };
        if free < self.pty_reserve {
            return Verdict::TearDown(format!(
                "{free} pseudo-terminals free, below the reserve of {}",
                self.pty_reserve
            ));
        }
        let Some(available) = host.available_memory_bytes else {
            return Verdict::Hold("available memory cannot be read".into());
        };
        if available < self.memory_floor {
            let falling = self
                .below_floor
                .is_some_and(|previous| available < previous);
            self.below_floor = Some(available);
            let reason = format!(
                "{} MiB available, below the floor of {} MiB",
                available >> 20,
                self.memory_floor >> 20
            );
            return if falling {
                Verdict::TearDown(format!("{reason}, and still falling"))
            } else {
                Verdict::Hold(reason)
            };
        }
        self.below_floor = None;
        let Some(swap) = host.swap_used_bytes else {
            return Verdict::Hold("swap use cannot be read".into());
        };
        if swap > self.swap_baseline + self.swap_growth {
            return Verdict::Hold(format!(
                "swap use grew {} MiB since the run began",
                (swap - self.swap_baseline) >> 20
            ));
        }
        if free == self.pty_reserve {
            return Verdict::Hold(format!("{free} pseudo-terminals free, at the reserve"));
        }
        Verdict::Room
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    fn host(used: u64, available: u64, swap: u64) -> Host {
        Host {
            pty_limit: Some(999),
            ptys_used: Some(used),
            available_memory_bytes: Some(available),
            swap_used_bytes: Some(swap),
            ..Host::default()
        }
    }

    #[test]
    fn the_pty_reserve_bounds_the_room_and_tears_down_below_it() {
        let start = host(300, 8 * GIB, GIB);
        let mut guards = Guards::new(100, 3 * GIB, 0, &start);
        assert_eq!(guards.pty_room(&start), 599);
        assert_eq!(guards.check(&start), Verdict::Room);
        assert!(matches!(
            guards.check(&host(899, 8 * GIB, GIB)),
            Verdict::Hold(_)
        ));
        assert!(matches!(
            guards.check(&host(900, 8 * GIB, GIB)),
            Verdict::TearDown(_)
        ));
        assert_eq!(guards.pty_room(&host(950, 8 * GIB, GIB)), 0);
    }

    #[test]
    fn memory_below_the_floor_holds_and_tears_down_if_it_keeps_falling() {
        let start = host(300, 8 * GIB, GIB);
        let mut guards = Guards::new(100, 3 * GIB, 0, &start);
        assert!(matches!(
            guards.check(&host(300, 2 * GIB, GIB)),
            Verdict::Hold(_)
        ));
        assert!(matches!(
            guards.check(&host(300, 2 * GIB, GIB)),
            Verdict::Hold(_)
        ));
        assert!(matches!(
            guards.check(&host(300, GIB, GIB)),
            Verdict::TearDown(_)
        ));
        // Recovering above the floor clears it.
        assert_eq!(guards.check(&host(300, 4 * GIB, GIB)), Verdict::Room);
        assert!(matches!(
            guards.check(&host(300, 2 * GIB, GIB)),
            Verdict::Hold(_)
        ));
    }

    #[test]
    fn swap_growth_beyond_the_allowance_holds() {
        let start = host(300, 8 * GIB, GIB);
        let mut guards = Guards::new(100, 3 * GIB, 64 << 20, &start);
        assert_eq!(
            guards.check(&host(300, 8 * GIB, GIB + (64 << 20))),
            Verdict::Room
        );
        assert!(matches!(
            guards.check(&host(300, 8 * GIB, GIB + (65 << 20))),
            Verdict::Hold(_)
        ));
    }

    #[test]
    fn the_larger_pty_count_counts() {
        let start = Host {
            pty_nodes: Some(320),
            ..host(300, 8 * GIB, GIB)
        };
        let guards = Guards::new(100, 3 * GIB, 0, &start);
        assert_eq!(guards.pty_room(&start), 999 - 320 - 100);
    }

    #[test]
    fn unreadable_counts_hold() {
        let start = host(300, 8 * GIB, GIB);
        let mut guards = Guards::new(100, 3 * GIB, 0, &start);
        let unknown = Host {
            ptys_used: None,
            ..start
        };
        assert!(matches!(guards.check(&unknown), Verdict::Hold(_)));
        assert_eq!(guards.pty_room(&unknown), 0);
    }
}
