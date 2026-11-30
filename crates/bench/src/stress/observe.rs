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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn commands_go_out_and_receipts_come_back_stamped() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("observe.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        // A stand-in for the app: one receipt per command, and one line
        // that is not JSON.
        let app = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut writer = stream.try_clone().unwrap();
            for line in BufReader::new(stream).lines() {
                let line = line.unwrap();
                let sequence = line.split(' ').next().unwrap().to_owned();
                writeln!(
                    writer,
                    "{{\"mono\":1,\"event\":\"command\",\"seq\":{sequence}}}"
                )
                .unwrap();
            }
            let _ = writeln!(writer, "not json");
        });
        let stream = UnixStream::connect(&socket).unwrap();
        let sent = append(&directory.path().join("commands.jsonl")).unwrap();
        let receipts = append(&directory.path().join("receipts.jsonl")).unwrap();
        relay(
            stream,
            &b"1 state\n\n2 tab 0 1\n"[..],
            sent,
            receipts,
            Duration::from_millis(200),
        )
        .unwrap();
        app.join().unwrap();
        let read = |name: &str| -> Vec<Value> {
            std::fs::read_to_string(directory.path().join(name))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        };
        let sent = read("commands.jsonl");
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1]["command"], "2 tab 0 1");
        assert!(sent[1]["observer_ns"].as_u64() <= sent[1]["written_ns"].as_u64());
        let receipts = read("receipts.jsonl");
        assert_eq!(receipts[0]["seq"], 1);
        assert_eq!(receipts[1]["seq"], 2);
        assert!(
            receipts
                .iter()
                .all(|receipt| receipt["observer_ns"].as_u64().is_some())
        );
    }

    #[test]
    fn a_log_that_cannot_be_written_fails_the_observer() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("observe.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let app = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            for line in BufReader::new(stream).lines() {
                if line.is_err() {
                    break;
                }
            }
        });
        let path = directory.path().join("log");
        std::fs::write(&path, "").unwrap();
        // Opened for reading only, so every write to it fails.
        let read_only = || File::open(&path).unwrap();
        let stream = UnixStream::connect(&socket).unwrap();
        let result = relay(
            stream,
            &b"1 state\n"[..],
            read_only(),
            read_only(),
            Duration::ZERO,
        );
        assert!(result.unwrap_err().contains("not logged"));
        app.join().unwrap();
    }

    #[test]
    fn a_line_that_is_not_json_is_kept_raw() {
        assert_eq!(stamped("oops", 7), json!({"observer_ns": 7, "raw": "oops"}));
        assert_eq!(stamped("{\"a\":1}", 7), json!({"a": 1, "observer_ns": 7}));
    }
}
