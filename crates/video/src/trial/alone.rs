//! Runs each measurement in a process of its own, so none leaves anything
//! behind for the next.

use std::{
    process::Command,
    time::{Duration, Instant},
};

/// Longer than any one measurement takes.
pub const LIMIT: Duration = Duration::from_secs(90);

/// Run the measurement `words` name, and end it if it hangs.
pub fn alone(words: &[String]) -> Result<(), String> {
    let program = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut child = Command::new(program)
        .arg("one")
        .args(words)
        .spawn()
        .map_err(|error| error.to_string())?;
    let began = Instant::now();
    loop {
        match child.try_wait().map_err(|error| error.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(format!("it ended with {status}")),
            None if began.elapsed() > LIMIT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("it did not end within {LIMIT:?}"));
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// The words without folders.
pub fn named(words: &[String]) -> String {
    let words: Vec<&str> = words
        .iter()
        .map(|word| word.rsplit('/').next().unwrap_or(word))
        .collect();
    words.join(" ")
}

/// Seconds as milliseconds, to read.
pub fn ms(seconds: f64) -> String {
    format!("{:.1} ms", seconds * 1e3)
}
