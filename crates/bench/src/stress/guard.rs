//! The stress test's guards, which keep the host usable while it runs: a
//! reserve of free pseudo-terminals, a floor of available memory with no
//! growth in swap use and no memory pressure, and a floor of free disk.
//! They are checked before load is added and throughout the run. During a
//! run with the app, any build or test run on the machine also ends it.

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
    /// Free disk that must remain, in bytes (`--disk-floor-gib`).
    pub disk_floor: u64,
    /// The highest macOS memory pressure level allowed
    /// (`--memory-pressure-max`); 1 is normal.
    pub pressure_max: u32,
    /// Whether the app is running, which makes the guard yield to any
    /// build at once.
    pub app_run: bool,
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
            disk_floor: 15 << 30,
            pressure_max: 1,
            app_run: false,
            below_floor: None,
        }
    }

    /// How many more pseudo-terminals may be opened, keeping the reserve
    /// free; none when the counts cannot be read.
    pub fn pty_room(&self, host: &Host) -> u64 {
        host.ptys_free()
            .map_or(0, |free| free.saturating_sub(self.pty_reserve))
    }

    /// Checks `host` against every guard. Every hard limit is checked
    /// before anything that only holds the load, so a hold never hides a
    /// breach. Missing counts hold the load, as a guard that cannot be
    /// checked cannot allow more; during an app run a missing pressure or
    /// build count is itself a breach.
    pub fn check(&mut self, host: &Host) -> Verdict {
        if let Some(reason) = self.breach(host) {
            return Verdict::TearDown(reason);
        }
        let Some(free) = host.ptys_free() else {
            return Verdict::Hold("the pseudo-terminal counts cannot be read".into());
        };
        if host.memory_pressure.is_none() && cfg!(target_os = "macos") {
            return Verdict::Hold("memory pressure cannot be read".into());
        }
        if host.disk_free_bytes.is_none() {
            return Verdict::Hold("free disk cannot be read".into());
        }
        if host.swap_used_bytes.is_none() {
            return Verdict::Hold("swap use cannot be read".into());
        }
        let Some(available) = host.available_memory_bytes else {
            return Verdict::Hold("available memory cannot be read".into());
        };
        if available < self.memory_floor {
            return Verdict::Hold(format!(
                "{} MiB available, below the floor of {} MiB",
                available >> 20,
                self.memory_floor >> 20
            ));
        }
        if free == self.pty_reserve {
            return Verdict::Hold(format!("{free} pseudo-terminals free, at the reserve"));
        }
        Verdict::Room
    }

    /// The first hard limit `host` crosses, if any.
    fn breach(&mut self, host: &Host) -> Option<String> {
        if let Some(free) = host.ptys_free()
            && free < self.pty_reserve
        {
            return Some(format!(
                "{free} pseudo-terminals free, below the reserve of {}",
                self.pty_reserve
            ));
        }
        match host.memory_pressure {
            Some(level) if level > self.pressure_max => {
                return Some(format!(
                    "memory pressure level {level}, above {}",
                    self.pressure_max
                ));
            }
            None if self.app_run && cfg!(target_os = "macos") => {
                return Some("memory pressure cannot be read during an app run".into());
            }
            _ => {}
        }
        if let Some(disk) = host.disk_free_bytes
            && disk < self.disk_floor
        {
            return Some(format!(
                "{} GiB of disk free, below the floor of {} GiB",
                disk >> 30,
                self.disk_floor >> 30
            ));
        }
        if let Some(swap) = host.swap_used_bytes
            && swap > self.swap_baseline + self.swap_growth
        {
            return Some(format!(
                "swap use grew {} MiB since the run began",
                (swap - self.swap_baseline) >> 20
            ));
        }
        // An app under test sharing the installed app's shell registry is no
        // longer isolated.
        if self.app_run && host.shell_registry {
            return Some("the app's shell registry appeared during an app run".into());
        }
        // Builds and test runs on the machine come first: an app run yields
        // to them at once.
        if self.app_run && host.builds != Some(0) {
            return Some(match host.builds {
                Some(builds) => format!("{builds} build processes started during an app run"),
                None => "build processes cannot be counted during an app run".into(),
            });
        }
        let available = host.available_memory_bytes?;
        if available >= self.memory_floor {
            self.below_floor = None;
            return None;
        }
        let falling = self
            .below_floor
            .is_some_and(|previous| available < previous);
        self.below_floor = Some(available);
        falling.then(|| {
            format!(
                "{} MiB available, below the floor of {} MiB, and still falling",
                available >> 20,
                self.memory_floor >> 20
            )
        })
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
            memory_pressure: Some(1),
            disk_free_bytes: Some(100 * GIB),
            builds: Some(0),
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
    fn pressure_and_disk_below_their_floor_tear_down() {
        let start = host(300, 8 * GIB, GIB);
        let mut guards = Guards::new(100, 3 * GIB, 0, &start);
        let pressed = Host {
            memory_pressure: Some(2),
            ..start
        };
        assert!(matches!(guards.check(&pressed), Verdict::TearDown(_)));
        let full = Host {
            disk_free_bytes: Some(14 * GIB),
            ..start
        };
        assert!(matches!(guards.check(&full), Verdict::TearDown(_)));
        let unknown = Host {
            disk_free_bytes: None,
            ..start
        };
        assert!(matches!(guards.check(&unknown), Verdict::Hold(_)));
    }

    #[test]
    fn a_breach_is_found_even_while_memory_holds_the_load() {
        let start = host(300, 8 * GIB, GIB);
        let mut guards = Guards::new(100, 3 * GIB, 0, &start);
        // Below the floor and flat, which only holds, with swap grown.
        let short = host(300, 2 * GIB, GIB);
        assert!(matches!(guards.check(&short), Verdict::Hold(_)));
        let swapping = host(300, 2 * GIB, 2 * GIB);
        assert!(
            matches!(guards.check(&swapping), Verdict::TearDown(reason) if reason.contains("swap"))
        );
    }

    #[test]
    fn an_app_run_yields_to_builds_and_needs_the_pressure() {
        let start = host(300, 8 * GIB, GIB);
        let mut guards = Guards::new(100, 3 * GIB, 0, &start);
        let building = Host {
            builds: Some(1),
            ..start
        };
        // Without the app a build only matters before a run starts.
        assert_eq!(guards.check(&building), Verdict::Room);
        let registry = Host {
            shell_registry: true,
            ..start
        };
        assert_eq!(guards.check(&registry), Verdict::Room);
        guards.app_run = true;
        assert!(matches!(guards.check(&registry), Verdict::TearDown(_)));
        assert!(matches!(guards.check(&building), Verdict::TearDown(_)));
        let unknown = Host {
            builds: None,
            ..start
        };
        assert!(matches!(guards.check(&unknown), Verdict::TearDown(_)));
        let unpressured = Host {
            memory_pressure: None,
            ..start
        };
        assert_eq!(
            matches!(guards.check(&unpressured), Verdict::TearDown(_)),
            cfg!(target_os = "macos")
        );
    }

    #[test]
    fn swap_growth_beyond_the_allowance_tears_down() {
        let start = host(300, 8 * GIB, GIB);
        let mut guards = Guards::new(100, 3 * GIB, 64 << 20, &start);
        assert_eq!(
            guards.check(&host(300, 8 * GIB, GIB + (64 << 20))),
            Verdict::Room
        );
        assert!(matches!(
            guards.check(&host(300, 8 * GIB, GIB + (65 << 20))),
            Verdict::TearDown(_)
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
