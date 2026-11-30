//! `stress guard`, and the status file through which it guards a run.
//!
//! Some places that run the load cannot read the host's terminal or memory
//! counts. The guard runs where it can: every quarter second it reads them,
//! checks them against the limits, and replaces `guard-status.json` in the
//! fixture directory. Whatever adds load first checks that file: it must be
//! under a second old, allow load, and leave room for what is added. A stale
//! file means stop.
//!
//! The guard also acts on its own. When a limit is crossed, it stops every
//! private tmux server registered under `servers/` in the fixture directory,
//! each on its exact socket, and the app `stress launch` started, by its
//! exact process ID, and records what it did in `guard-teardown.json`.

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent_interface_test_support::ServerRef;
use serde_json::{Value, json};

use super::guard::{Guards, Verdict};
use super::host::{self, Host};
use crate::options::Options;

/// The status file, in the fixture directory.
pub const FILE: &str = "guard-status.json";

/// How old a status may be and still count.
pub const FRESH: Duration = Duration::from_secs(1);

/// Where `stress run` registers each private tmux server, one JSON file per
/// server with its `tmpdir` and `socket_name`.
pub const SERVERS: &str = "servers";

/// The status for one reading.
fn status(host: &Host, guards: &Guards, verdict: &Verdict) -> Value {
    let (state, reason) = match verdict {
        Verdict::Room => ("ok", None),
        Verdict::Hold(reason) => ("hold", Some(reason)),
        Verdict::TearDown(reason) => ("violated", Some(reason)),
    };
    let utc = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |time| time.as_secs_f64());
    json!({
        "monotonic_ns": host.monotonic_ns,
        "unix_s": utc,
        "pty_limit": host.pty_limit,
        "ptys_used": host.ptys_used,
        "ptys_free": host.ptys_free(),
        "pty_reserve": guards.pty_reserve,
        "pty_room": guards.pty_room(host),
        "available_memory_bytes": host.available_memory_bytes,
        "free_memory_bytes": host.free_memory_bytes,
        "memory_floor_bytes": guards.memory_floor,
        "swap_used_bytes": host.swap_used_bytes,
        "swap_baseline_bytes": guards.swap_baseline,
        "swap_growth_bytes": guards.swap_growth,
        "state": state,
        "reason": reason,
    })
}

/// Replaces the status file in one step, so a reader never sees half of it.
fn write(root: &Path, status: &Value) -> Result<(), String> {
    let temporary = root.join(format!("{FILE}.new"));
    fs::write(&temporary, format!("{status}\n")).map_err(|error| error.to_string())?;
    fs::rename(&temporary, root.join(FILE)).map_err(|error| error.to_string())
}

/// The current status, if it is fresh at `now_ns` (`CLOCK_MONOTONIC`).
pub fn fresh(root: &Path, now_ns: u64) -> Result<Value, String> {
    let text = fs::read_to_string(root.join(FILE)).map_err(|_| "no guard status".to_owned())?;
    let status: Value =
        serde_json::from_str(&text).map_err(|_| "an unreadable guard status".to_owned())?;
    let at = status["monotonic_ns"].as_u64().unwrap_or(0);
    let age = now_ns.saturating_sub(at);
    if age > FRESH.as_nanos() as u64 {
        return Err(format!("a guard status {} ms old", age / 1_000_000));
    }
    Ok(status)
}

/// Whether the guard allows `adding` more pseudo-terminals now: an error
/// says why not. `Ok(false)` when it holds the load without stopping it.
pub fn allows(root: &Path, adding: u64, now_ns: u64) -> Result<bool, String> {
    let status = fresh(root, now_ns)?;
    match status["state"].as_str() {
        Some("ok") => Ok(status["pty_room"].as_u64().unwrap_or(0) >= adding),
        Some("hold") => Ok(false),
        _ => Err(format!(
            "the guard reports {}",
            status["reason"].as_str().unwrap_or("a violation")
        )),
    }
}

/// Registers `server` under `root` so the guard can stop it.
pub fn register(root: &Path, tmpdir: &Path, socket_name: &str) -> Result<(), String> {
    let directory = root.join(SERVERS);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)
        .map_err(|error| error.to_string())?;
    let entry = json!({"tmpdir": tmpdir, "socket_name": socket_name});
    fs::write(
        directory.join(format!("{socket_name}.json")),
        format!("{entry}\n"),
    )
    .map_err(|error| error.to_string())
}

/// Stops every registered server, each on its own socket, and the app.
fn tear_down(root: &Path, reason: &str) -> Value {
    let mut servers = Vec::new();
    if let Ok(entries) = fs::read_dir(root.join(SERVERS)) {
        for entry in entries.filter_map(Result::ok) {
            let Ok(text) = fs::read_to_string(entry.path()) else {
                continue;
            };
            let Ok(server) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let tmpdir = PathBuf::from(server["tmpdir"].as_str().unwrap_or_default());
            let name = server["socket_name"].as_str().unwrap_or_default();
            // `ServerRef` accepts only a private server's own directory and
            // socket name, so this can never reach another server.
            let result =
                ServerRef::new(&tmpdir, name).and_then(|server| server.run(&["kill-server"]));
            servers.push(json!({"socket_name": name, "stopped": result.is_ok(), "error": result.err().map(|error| error.to_string())}));
        }
    }
    let app = super::launch::stop_app(root);
    json!({
        "monotonic_ns": host::monotonic_ns(),
        "reason": reason,
        "servers": servers,
        "app": match app {
            Ok(how) => json!(how),
            Err(error) => json!({"error": error}),
        },
    })
}

/// `stress guard --root DIR`: creates DIR and guards it until the run's
/// `stop.json` appears there, or a limit is crossed.
pub fn guard(options: &Options) -> Result<(), String> {
    let root = PathBuf::from(options.required("root")?);
    if !root.is_absolute() {
        return Err("--root must be an absolute path".into());
    }
    let every = Duration::from_millis(options.get("every-ms", 250)?);
    let mib = |name: &str, default: u64| options.get(name, default).map(|value: u64| value << 20);
    let start = host::host();
    let mut guards = Guards::new(
        options.get("pty-reserve", 100)?,
        mib("memory-floor-mib", 3_072)?,
        mib("swap-growth-mib", 0)?,
        &start,
    );
    if let Verdict::Hold(reason) | Verdict::TearDown(reason) = guards.check(&start) {
        return Err(format!("not guarding: {reason}"));
    }
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .map_err(|error| format!("--root {} must be new: {error}", root.display()))?;
    eprintln!("guarding {}", root.display());
    loop {
        let host = host::host();
        let verdict = guards.check(&host);
        write(&root, &status(&host, &guards, &verdict))?;
        if let Verdict::TearDown(reason) = &verdict {
            let record = tear_down(&root, reason);
            fs::write(root.join("guard-teardown.json"), format!("{record:#}\n"))
                .map_err(|error| error.to_string())?;
            return Err(format!("tore the run down: {reason}"));
        }
        if root.join("stop.json").exists() {
            return Ok(());
        }
        std::thread::sleep(every);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(used: u64) -> Host {
        Host {
            monotonic_ns: 5_000_000_000,
            pty_limit: Some(999),
            ptys_used: Some(used),
            available_memory_bytes: Some(8 << 30),
            free_memory_bytes: Some(1 << 30),
            swap_used_bytes: Some(1 << 30),
        }
    }

    #[test]
    fn a_fresh_ok_status_allows_what_fits_and_a_stale_one_stops() {
        let root = tempfile::tempdir().unwrap();
        let start = reading(300);
        let mut guards = Guards::new(100, 3 << 30, 0, &start);
        let verdict = guards.check(&start);
        write(root.path(), &status(&start, &guards, &verdict)).unwrap();
        let at = start.monotonic_ns;
        assert_eq!(allows(root.path(), 599, at + 1), Ok(true));
        assert_eq!(allows(root.path(), 600, at + 1), Ok(false));
        assert!(allows(root.path(), 1, at + 2_000_000_000).is_err());
        assert!(allows(&root.path().join("absent"), 1, at).is_err());
    }

    #[test]
    fn a_violation_refuses_load() {
        let root = tempfile::tempdir().unwrap();
        let start = reading(300);
        let mut guards = Guards::new(100, 3 << 30, 0, &start);
        let crossed = reading(950);
        let verdict = guards.check(&crossed);
        assert!(matches!(verdict, Verdict::TearDown(_)));
        write(root.path(), &status(&crossed, &guards, &verdict)).unwrap();
        let refusal = allows(root.path(), 1, crossed.monotonic_ns).unwrap_err();
        assert!(refusal.contains("below the reserve"), "{refusal}");
    }
}
