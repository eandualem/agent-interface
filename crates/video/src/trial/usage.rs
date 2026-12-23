//! Processor time by process, as `ps` tells it.

use std::{collections::HashMap, process::Command, time::Instant};

/// The system's processes that may work for a player: the window server, the
/// decoders and the sound.
const NAMED: [&str; 4] = [
    "WindowServer",
    "VTDecoderXPCService",
    "coreaudiod",
    "mediaplaybackd",
];

/// The processor time every process has taken so far.
pub struct Usage {
    at: Instant,
    by: HashMap<u32, (String, f64)>,
}

impl Usage {
    /// Ask now. It takes some milliseconds.
    pub fn now() -> Self {
        let told = Command::new("ps")
            .args(["-Ao", "pid=,time=,comm="])
            .output();
        let told = told.map(|told| told.stdout).unwrap_or_default();
        let by = String::from_utf8_lossy(&told)
            .lines()
            .filter_map(|line| {
                let (id, rest) = line.trim_start().split_once(' ')?;
                let (time, name) = rest.trim_start().split_once(' ')?;
                let name = name.trim().rsplit('/').next()?.to_owned();
                Some((id.parse().ok()?, (name, seconds(time)?)))
            })
            .collect();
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

/// `1:02.50` or `00:01:02` as seconds.
fn seconds(time: &str) -> Option<f64> {
    time.split(':').try_fold(0.0, |sum, part| {
        Some(sum * 60.0 + part.parse::<f64>().ok()?)
    })
}
