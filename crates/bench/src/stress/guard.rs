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
