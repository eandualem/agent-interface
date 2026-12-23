//! Processor time by process.

use std::{collections::HashMap, time::Instant};

/// The system's processes that may work for a player: the window server, the
/// decoders and the sound.
#[cfg(target_os = "macos")]
const NAMED: [&str; 4] = [
    "WindowServer",
    "VTDecoderXPCService",
    "coreaudiod",
    "mediaplaybackd",
];
/// The thread of this process that draws the window, and the display's own
/// process.
#[cfg(target_os = "linux")]
const NAMED: [&str; 2] = [WINDOW, "Xvfb"];
#[cfg(target_os = "linux")]
const WINDOW: &str = "of that the window's thread";

/// The processor time every process has taken so far.
pub struct Usage {
    at: Instant,
    by: HashMap<u32, (String, f64)>,
}

impl Usage {
    /// Ask now. It takes some milliseconds.
    pub fn now() -> Self {
        let by = every();
        Self {
            at: Instant::now(),
            by,
        }
    }

    /// What was taken since `before`, in hundredths of one core.
    pub fn since(&self, before: &Self) -> String {
        let past = (self.at - before.at).as_secs_f64();
        let (mut own, mut named, mut others) = (0.0, [0.0; NAMED.len()], 0.0);
        for (id, (name, time)) in &self.by {
            let taken = time - before.by.get(id).map_or(0.0, |(_, time)| *time);
            let part = taken.max(0.0) / past * 100.0;
            if *id == std::process::id() {
                own += part;
            } else if let Some(place) = NAMED.iter().position(|known| known == name) {
                named[place] += part;
            } else {
                others += part;
            }
        }
        let named: Vec<String> = NAMED
            .iter()
            .zip(named)
            .map(|(name, part)| format!("{name} {part:.1}"))
            .collect();
        format!(
            "% of one core: own {own:.1}, {}; everything else on the machine {others:.0}",
            named.join(", ")
        )
    }
}

/// Every process's name and processor time, as `ps` tells it.
#[cfg(target_os = "macos")]
fn every() -> HashMap<u32, (String, f64)> {
    let told = std::process::Command::new("ps")
        .args(["-Ao", "pid=,time=,comm="])
        .output();
    let told = told.map(|told| told.stdout).unwrap_or_default();
    String::from_utf8_lossy(&told)
        .lines()
        .filter_map(|line| {
            let (id, rest) = line.trim_start().split_once(' ')?;
            let (time, name) = rest.trim_start().split_once(' ')?;
            let name = name.trim().rsplit('/').next()?.to_owned();
            Some((id.parse().ok()?, (name, seconds(time)?)))
        })
        .collect()
}

/// Every process's name and processor time; `ps` tells whole seconds here.
#[cfg(target_os = "linux")]
fn every() -> HashMap<u32, (String, f64)> {
    let folders = std::fs::read_dir("/proc").into_iter().flatten();
    let window = (0, (WINDOW.to_owned(), window_thread()));
    folders
        .filter_map(|folder| {
            let id: u32 = folder.ok()?.file_name().to_str()?.parse().ok()?;
            Some((id, stat(&format!("/proc/{id}/stat"))?))
        })
        // No process has the number 0.
        .chain([window])
        .collect()
}

/// A process's or a thread's name and processor time, from its `stat` file.
#[cfg(target_os = "linux")]
fn stat(file: &str) -> Option<(String, f64)> {
    let told = std::fs::read_to_string(file).ok()?;
    let (name, rest) = told.split_once('(')?.1.rsplit_once(')')?;
    let mut numbers = rest.split_whitespace().skip(11);
    let mut next = || numbers.next()?.parse::<f64>().ok();
    // Linux tells them in hundredths of a second on every machine.
    Some((name.to_owned(), (next()? + next()?) / 100.0))
}

/// The processor time this process's first thread, the window's, has taken.
#[cfg(target_os = "linux")]
pub fn window_thread() -> f64 {
    let id = std::process::id();
    stat(&format!("/proc/self/task/{id}/stat")).map_or(f64::NAN, |(_, time)| time)
}

/// `1:02.50` or `00:01:02` as seconds.
#[cfg(target_os = "macos")]
fn seconds(time: &str) -> Option<f64> {
    time.split(':').try_fold(0.0, |sum, part| {
        Some(sum * 60.0 + part.parse::<f64>().ok()?)
    })
}
