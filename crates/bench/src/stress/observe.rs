//! `stress observe`: a client of an observation build's receipts socket
//! (`BENCHMARKING.md`).
//!
//! It sends each line of standard input as a command and keeps every
//! receipt the app sends. Sent commands go to `commands.jsonl`, with
//! `observer_ns` just before the write and `written_ns` after it, and
//! receipts to `receipts.jsonl`, with `observer_ns` when received, all on
//! `CLOCK_MONOTONIC` beside the app's own `mono`. A failed log write ends
//! the observer with an error, so the logs it leaves are complete. Production builds have no such socket; their runs
//! record only what the fixture measures itself.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::host::monotonic_ns;
use crate::options::Options;

fn append(path: &Path) -> Result<File, String> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// `line` as a JSON object with `observer_ns` added; a line that is not a
/// JSON object is kept as `raw`.
fn stamped(line: &str, observer_ns: u64) -> Value {
    match serde_json::from_str::<Value>(line) {
        Ok(Value::Object(mut fields)) => {
            fields.insert("observer_ns".into(), json!(observer_ns));
            Value::Object(fields)
        }
        _ => json!({"observer_ns": observer_ns, "raw": line}),
    }
}

/// Sends each line of `commands` on `stream` and logs it to `sent`, while
/// a thread logs every line the app sends to `receipts`. Once `commands`
/// ends, receipts are kept for `linger` more.
fn relay(
    stream: UnixStream,
    commands: impl BufRead,
    mut sent: File,
    mut receipts: File,
    linger: Duration,
) -> Result<(), String> {
    let reader = stream.try_clone().map_err(|error| error.to_string())?;
    let listening = thread::spawn(move || -> Result<(), String> {
        for line in BufReader::new(reader).lines() {
            let Ok(line) = line else { break };
            writeln!(receipts, "{}", stamped(&line, monotonic_ns()))
                .map_err(|error| format!("a receipt was not logged: {error}"))?;
        }
        Ok(())
    });
    let mut writer = stream;
    let sending = (|| {
        for command in commands.lines() {
            let command = command.map_err(|error| error.to_string())?;
            if command.trim().is_empty() {
                continue;
            }
            let before = monotonic_ns();
            writer
                .write_all(format!("{command}\n").as_bytes())
                .map_err(|error| format!("the app closed the socket: {error}"))?;
            let after = monotonic_ns();
            writeln!(
                sent,
                "{}",
                json!({"observer_ns": before, "written_ns": after, "command": command})
            )
            .map_err(|error| format!("a command was not logged: {error}"))?;
        }
        thread::sleep(linger);
        Ok::<(), String>(())
    })();
    // Whatever happened, the connection closes and the logger finishes.
    let _ = writer.shutdown(std::net::Shutdown::Both);
    let logging = listening
        .join()
        .map_err(|_| "the receipt logger failed".to_owned())?;
    sending.and(logging)
}

/// `stress observe --root DIR`: see the module documentation.
pub fn observe(options: &Options) -> Result<(), String> {
    let root = PathBuf::from(options.required("root")?);
    let socket = options
        .required("socket")
        .map_or_else(|_| root.join("o/observe.sock"), PathBuf::from);
    let wait = Duration::from_secs_f64(options.get("wait-s", 60.0)?);
    let linger = Duration::from_secs_f64(options.get("linger-s", 2.0)?);
    let deadline = Instant::now() + wait;
    let stream = loop {
        match UnixStream::connect(&socket) {
            Ok(stream) => break stream,
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(200)),
            Err(error) => return Err(format!("{}: {error}", socket.display())),
        }
    };
    relay(
        stream,
        io::stdin().lock(),
        append(&root.join("commands.jsonl"))?,
        append(&root.join("receipts.jsonl"))?,
        linger,
    )
}
